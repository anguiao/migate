use super::{
    Action, Mode,
    editor::{self, Editor, Input},
    parse_line,
    render::Terminal,
};
use crate::{
    RuntimeError,
    management::{
        Failure, Request, Response,
        local::{Client, ClientError, ConnectError},
    },
};
use async_io::Async;
use async_signal::{Signal, Signals};
use futures_lite::{StreamExt, future};
use mio::{Events, Interest, Poll, Token, unix::SourceFd};
use std::{
    env,
    fs::File,
    io::{self, BufRead, IsTerminal, Write},
    os::{
        fd::{AsFd, AsRawFd},
        unix::fs::FileTypeExt,
    },
    path::Path,
    time::Duration,
};

pub fn run_client(data_dir: &Path, request: Option<Request>) -> Result<(), RuntimeError> {
    let mode = if request.is_some() {
        Mode::Shell
    } else if io::stdin().is_terminal() && io::stdout().is_terminal() {
        Mode::Interactive
    } else {
        Mode::Pipe
    };
    let mut session = Session::new(data_dir, mode, io::stdout());
    match request {
        Some(request) => session.command(request),
        None if mode == Mode::Interactive => session.interactive(),
        None => session.pipe(io::BufReader::new(io::stdin())),
    }
}

struct Session<'a, W> {
    data_dir: &'a Path,
    mode: Mode,
    client: Option<Client>,
    output: W,
}

fn terminal(mode: Mode, tty: bool) -> Terminal {
    let tty = tty && mode != Mode::Pipe;
    let (width, height) = if tty {
        crossterm::terminal::size().unwrap_or_default()
    } else {
        (0, 0)
    };
    Terminal {
        mode,
        width: width.into(),
        height: height.into(),
        color: tty && env::var_os("NO_COLOR").is_none(),
    }
}

fn print_line(mut output: impl Write, text: &str) -> io::Result<()> {
    writeln!(output, "{}", text.trim_end_matches('\n'))?;
    output.flush()
}

impl<'a, W: Write> Session<'a, W> {
    fn new(data_dir: &'a Path, mode: Mode, output: W) -> Self {
        Self {
            data_dir,
            mode,
            client: None,
            output,
        }
    }
    fn stdout(&self) -> Terminal {
        terminal(self.mode, io::stdout().is_terminal())
    }
    fn stderr(&self) -> Terminal {
        terminal(self.mode, io::stderr().is_terminal())
    }

    fn pipe(&mut self, input: impl BufRead + Send + 'static) -> Result<(), RuntimeError> {
        let mut lines = input.lines();
        let mut number = 1;
        loop {
            let read = blocking::unblock(move || (lines.next().transpose(), lines));
            let context = |e: RuntimeError| format!("line {number}: {e}");
            let (line, remaining) = wait(read).map_err(|e| context(e.into()))?;
            let Some(line) = line.map_err(|e| context(e.into()))? else {
                return Ok(());
            };
            self.execute(&line, None).map_err(context)?;
            lines = remaining;
            number += 1;
        }
    }

    fn interactive(&mut self) -> Result<(), RuntimeError> {
        let Response::Status(status) = self.request(&Request::Status { verbose: false })? else {
            return Err("Expected bridge status".into());
        };
        let welcome = self.stdout().welcome(&status);
        print_line(&mut self.output, &welcome)?;
        let editor = Editor::new(self.data_dir.join("history"), self.stdout().color);
        loop {
            let input = editor.read_line(|operation_filter, device, target| {
                // Incomplete targets and startup phases can have no candidates.
                let request = Request::Candidates {
                    operation_filter,
                    device,
                    target,
                };
                Ok(match self.request(&request) {
                    Ok(Response::Candidates(rows)) => rows,
                    _ => Vec::new(),
                })
            })?;
            match input {
                Input::Interrupt => continue,
                Input::Eof => return Ok(()),
                Input::Line(line) => match self.execute(&line, Some(&editor)) {
                    Ok(true) => return Ok(()),
                    Ok(false) => {}
                    Err(error) => writeln!(io::stderr(), "{}", error.to_string().trim_end())?,
                },
            }
        }
    }

    fn execute(&mut self, line: &str, editor: Option<&Editor>) -> Result<bool, RuntimeError> {
        match parse_line(line, self.mode)? {
            Action::Request(req) => self.command(req)?,
            Action::Print(text) => print_line(&mut self.output, &text)?,
            Action::Empty => {}
            Action::Exit => return Ok(true),
            Action::Clear => editor::clear_screen()?,
            Action::History => {
                for (i, line) in editor.unwrap().history()?.iter().enumerate() {
                    writeln!(self.output, "{:>4}  {line}", i + 1)?;
                }
                self.output.flush()?;
            }
            Action::ClearHistory => {
                if editor.unwrap().confirm_clear()? {
                    print_line(&mut self.output, "History cleared.")?;
                }
            }
            Action::Run | Action::Session => unreachable!("shell-only action"),
        }
        Ok(false)
    }

    fn command(&mut self, request: Request) -> Result<(), RuntimeError> {
        let response = self.request(&request)?;
        let term = self.stdout();
        let text = match response {
            Response::Status(s) => {
                term.status(&s, matches!(request, Request::Status { verbose: true }))
            }
            Response::Device(d) => term.device(&request, &d),
            Response::Auth(a) => term.auth(&a),
            Response::Pairing(p) => term.pairing(&p),
            Response::Candidates(_) => return Err("Unexpected completion reply".into()),
        };
        print_line(&mut self.output, &text)?;
        Ok(())
    }

    fn request(&mut self, request: &Request) -> Result<Response, RuntimeError> {
        // Raw input cannot produce SIGINT while the editor awaits Tab.
        let result = if matches!(request, Request::Candidates { .. }) {
            wait(future::or(self.exchange(request), async {
                async_io::Timer::after(Duration::from_secs(1)).await;
                Err("Completion timed out".into())
            }))
        } else {
            wait(self.exchange(request))
        };
        let submitted = self.client.as_ref().is_some_and(Client::submitted);
        // An interrupted exchange may leave a late reply on the old stream.
        if self
            .client
            .as_ref()
            .is_some_and(|client| !client.connected())
        {
            self.client = None;
        }
        match result {
            Ok(reply) => reply,
            Err(error) => Err(self.transport_error(request, error, submitted)),
        }
    }

    fn transport_error(
        &self,
        request: &Request,
        error: io::Error,
        submitted: bool,
    ) -> RuntimeError {
        let term = self.stderr();
        if submitted {
            format!(
                "{} {}",
                term.error(&error.to_string()),
                term.unknown(request)
            )
            .into()
        } else {
            term.error(&format!("Request not submitted: {error}"))
                .into()
        }
    }

    fn connection_error(&self, error: ConnectError) -> String {
        let path = self.data_dir.display();
        let reason = match error {
            ConnectError::NotRunning => format!(
                "Bridge not running in {path}. Start the system service or run migate run."
            ),
            ConnectError::Inaccessible(error) => {
                format!("Cannot access management socket in {path}: {error}")
            }
            ConnectError::Protocol => "Protocol mismatch. Check the client and running bridge versions. Request not submitted.".to_owned(),
        };
        self.stderr().error(&reason)
    }

    async fn exchange(&mut self, request: &Request) -> Result<Response, RuntimeError> {
        if self.client.is_none() {
            let client = Client::connect(self.data_dir)
                .await
                .map_err(|error| self.connection_error(error))?;
            self.client = Some(client);
        }
        let mode = self.mode;
        let output = &mut self.output;
        let client = self.client.as_mut().unwrap();
        let result = client
            .execute(request, async |challenge| {
                let term = terminal(mode, io::stdout().is_terminal());
                print_line(&mut *output, &term.login(&challenge))
            })
            .await;
        match result {
            Ok(response) => Ok(response),
            Err(ClientError::BeforeSubmission(error)) => {
                Err(self.transport_error(request, error, false))
            }
            Err(ClientError::Unknown(error)) => Err(self.transport_error(request, error, true)),
            Err(ClientError::Service(failure)) => {
                let term = self.stderr();
                let reason = match failure {
                    Failure::InvalidRequest => term.error("Invalid management request"),
                    Failure::Waiting(p) => term.error(&term.phase(p)),
                    Failure::Device(e) => term.device_error(&e),
                    Failure::Auth(e) => term.auth_error(&e),
                    Failure::Pairing(e) => term.pairing_error(&e),
                };
                Err(reason.into())
            }
        }
    }
}

fn wait<T>(work: impl Future<Output = T>) -> io::Result<T> {
    let mut signals = Signals::new([Signal::Int])?;
    let interrupted = async {
        signals
            .next()
            .await
            .ok_or_else(|| io::Error::other("Signal stream ended"))??;
        Err(io::Error::new(io::ErrorKind::Interrupted, "Interrupted"))
    };
    let closed = async {
        stdout_closed().await?;
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "Standard output closed",
        ))
    };
    future::block_on(future::or(
        interrupted,
        future::or(closed, async { Ok(work.await) }),
    ))
}

async fn stdout_closed() -> io::Result<()> {
    let output = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    let kind = output.metadata()?.file_type();
    if !kind.is_fifo() && !kind.is_socket() {
        return future::pending().await;
    }

    // Without a PTY, SSH can close its output reader while the client is
    // waiting for the bridge. Only a write-side failure ends the session.
    let mut poll = Poll::new()?;
    poll.registry().register(
        &mut SourceFd(&output.as_raw_fd()),
        Token(0),
        Interest::WRITABLE,
    )?;
    let ready = Async::new_nonblocking(poll.registry().try_clone()?)?;
    let mut events = Events::with_capacity(1);
    loop {
        ready.readable().await?;
        match poll.poll(&mut events, Some(Duration::ZERO)) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        }
        if events
            .iter()
            .any(|event| event.is_write_closed() || event.is_error())
        {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests;
