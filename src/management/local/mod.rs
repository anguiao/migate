use super::{
    Failure, Request, Response, Service,
    bridge::{LoginChallenge, Management},
};
mod protocol;

use self::protocol::{Frame, GREETING, REQUEST_LIMIT, read_frame, write_frame};
use crate::{
    RuntimeError,
    storage::{InstanceLock, SOCKET_FILE_NAME},
    xiaomi::auth::AuthService,
};
use async_io::{Async, Timer};
use futures_lite::{
    StreamExt, future,
    io::{AsyncReadExt, AsyncWriteExt, BufReader, Cursor},
};
use futures_util::stream::FuturesUnordered;
use std::{
    fs::{self, Metadata},
    io::{self, ErrorKind},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt, symlink},
        net::{SocketAddr, UnixListener, UnixStream},
    },
    path::{Path, PathBuf, absolute},
    time::Duration,
};

pub(crate) struct Listener<'a> {
    listener: Async<UnixListener>,
    socket: SocketFile,
    _instance: &'a InstanceLock,
}

struct SocketFile {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Listener<'_> {
    pub fn bind(instance: &InstanceLock) -> Result<Listener<'_>, RuntimeError> {
        let directory = instance.directory();
        let path = directory.join(SOCKET_FILE_NAME);
        let setup = || {
            if socket_metadata(&path)?.is_some() {
                fs::remove_file(&path)?;
            }
            let listener = SocketAddress::new(directory)?.bind()?;
            let metadata = fs::symlink_metadata(&path)?;
            let socket = SocketFile {
                path: path.clone(),
                device: metadata.dev(),
                inode: metadata.ino(),
            };
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            Ok::<_, io::Error>(Listener {
                listener: Async::new(listener)?,
                socket,
                _instance: instance,
            })
        };
        setup().map_err(|error| {
            format!(
                "Failed to set up management socket ({}): {error}",
                path.display()
            )
            .into()
        })
    }

    pub(crate) async fn serve(
        &self,
        management: &Management,
        auth: &AuthService,
        credentials_changed: impl Fn(),
        wait_for_logout: impl AsyncFn(),
    ) -> Result<(), RuntimeError> {
        let service = Service {
            management,
            auth,
            credentials_changed,
            wait_for_logout,
        };
        let service = &service;
        let mut sessions = FuturesUnordered::new();
        loop {
            let completed = async {
                while sessions.next().await.is_some() {}
                future::pending().await
            };
            let (stream, _) = future::or(completed, self.listener.accept())
                .await
                .map_err(|error| {
                    format!(
                        "Failed to accept a management connection ({}): {error}",
                        self.socket.path.display(),
                    )
                })?;
            sessions.push(async move {
                if let Err(error) = serve_session(&stream, service).await {
                    log::debug!("Management session ended: {:?}", error.kind());
                }
            });
        }
    }
}

impl Drop for SocketFile {
    fn drop(&mut self) {
        if let Ok(metadata) = fs::symlink_metadata(&self.path)
            && metadata.file_type().is_socket()
            && (metadata.dev(), metadata.ino()) == (self.device, self.inode)
            && let Err(error) = fs::remove_file(&self.path)
        {
            log::warn!(
                "Failed to remove management socket ({}): {error}",
                self.path.display()
            );
        }
    }
}

fn socket_metadata(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_socket() => Ok(Some(metadata)),
        Ok(_) => Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "Management socket path conflict",
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

struct SocketAddress {
    address: SocketAddr,
    _alias: Option<tempfile::TempDir>,
}

impl SocketAddress {
    fn new(directory: &Path) -> io::Result<Self> {
        if let Ok(address) = SocketAddr::from_pathname(directory.join(SOCKET_FILE_NAME)) {
            return Ok(Self {
                address,
                _alias: None,
            });
        }

        // The filesystem path has been checked already. A short private alias
        // fits in sockaddr_un while the socket file stays in the data directory.
        let alias = tempfile::Builder::new()
            .prefix("migate-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let link = alias.path().join("data");
        symlink(absolute(directory)?, &link)?;
        Ok(Self {
            address: SocketAddr::from_pathname(link.join(SOCKET_FILE_NAME))?,
            _alias: Some(alias),
        })
    }

    fn bind(self) -> io::Result<UnixListener> {
        UnixListener::bind_addr(&self.address)
    }

    fn connect(self) -> io::Result<UnixStream> {
        UnixStream::connect_addr(&self.address)
    }
}

async fn serve_session(
    stream: &Async<UnixStream>,
    service: &Service<'_, impl Fn(), impl AsyncFn()>,
) -> io::Result<()> {
    let mut input = BufReader::new(stream);
    let mut writer = stream;
    writer.write_all(GREETING).await?;
    let mut queued = Cursor::new(Vec::new());
    while let Some(request) =
        read_frame::<Request>(&mut (&mut queued).chain(&mut input), REQUEST_LIMIT).await?
    {
        // Login must observe EOF even behind a queued request. Retain the
        // bytes, including partial frames, until this command has finished.
        let disconnected = async {
            let consumed = queued.position() as usize;
            queued.get_mut().drain(..consumed);
            queued.set_position(0);
            let space = REQUEST_LIMIT - queued.get_ref().len() as u64;
            let read = (&mut input).take(space).read_to_end(queued.get_mut()).await;
            if matches!(read, Ok(n) if n as u64 == space) {
                // Apply backpressure at the read-ahead limit, not cancellation.
                future::pending().await
            }
        };
        let result = service
            .execute(&request, disconnected, async |challenge| {
                write_frame(&mut writer, &Frame::Challenge(challenge))
                    .await
                    .is_ok()
            })
            .await;
        let frame = match result {
            Ok(response) => Frame::Success(response),
            Err(error) => Frame::Failure(error),
        };
        write_frame(&mut writer, &frame).await?;
        future::yield_now().await;
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) enum ConnectError {
    NotRunning,
    Inaccessible(io::Error),
    Protocol,
}

#[derive(Debug)]
pub(crate) enum ClientError {
    BeforeSubmission(io::Error),
    Unknown(io::Error),
    Service(Failure),
}

pub(crate) struct Client {
    stream: Option<BufReader<Async<UnixStream>>>,
    submitted: bool,
}

impl Client {
    pub(crate) async fn connect(directory: &Path) -> Result<Self, ConnectError> {
        use ConnectError::*;
        if socket_metadata(&directory.join(SOCKET_FILE_NAME))
            .map_err(Inaccessible)?
            .is_none()
        {
            return Err(NotRunning);
        }
        let address = SocketAddress::new(directory).map_err(Inaccessible)?;
        let stream =
            blocking::unblock(move || address.connect())
                .await
                .map_err(|error| match error.kind() {
                    ErrorKind::ConnectionRefused | ErrorKind::NotFound => NotRunning,
                    _ => Inaccessible(error),
                })?;
        let mut stream = BufReader::new(Async::new(stream).map_err(Inaccessible)?);
        let greeting = async {
            let mut header = [0; GREETING.len()];
            stream.read_exact(&mut header).await.map_err(|_| Protocol)?;
            if header != GREETING {
                return Err(Protocol);
            }
            Ok(())
        };
        future::or(greeting, async {
            Timer::after(Duration::from_secs(3)).await;
            Err(Protocol)
        })
        .await?;
        Ok(Self {
            stream: Some(stream),
            submitted: false,
        })
    }

    pub(crate) fn submitted(&self) -> bool {
        self.submitted
    }
    pub(crate) fn connected(&self) -> bool {
        self.stream.is_some()
    }

    pub(crate) async fn execute(
        &mut self,
        request: &Request,
        mut challenge: impl AsyncFnMut(LoginChallenge) -> io::Result<()>,
    ) -> Result<Response, ClientError> {
        use ClientError::*;
        self.submitted = false;
        let bytes = protocol::encode(request).map_err(BeforeSubmission)?;
        if bytes.len() as u64 > REQUEST_LIMIT {
            return Err(BeforeSubmission(io::Error::new(
                ErrorKind::InvalidInput,
                "Management request is too long",
            )));
        }
        // Only a final frame puts this connection back. Dropping the future
        // during a write or a wait closes it, discarding any late response.
        let mut stream = self
            .stream
            .take()
            .ok_or_else(|| BeforeSubmission(ErrorKind::NotConnected.into()))?;
        stream
            .get_mut()
            .write_all(&bytes)
            .await
            .map_err(BeforeSubmission)?;
        self.submitted = true;
        let result = loop {
            match read_frame::<Frame>(&mut stream, u64::MAX)
                .await
                .map_err(Unknown)?
            {
                Some(Frame::Challenge(qr)) if matches!(request, Request::Login) => {
                    challenge(qr).await.map_err(Unknown)?
                }
                Some(Frame::Challenge(_)) => return Err(Unknown(ErrorKind::InvalidData.into())),
                Some(Frame::Success(response)) => break Ok(response),
                Some(Frame::Failure(error)) => break Err(Service(error)),
                None => return Err(Unknown(ErrorKind::UnexpectedEof.into())),
            }
        };
        self.submitted = false;
        self.stream = Some(stream);
        result
    }
}

#[cfg(test)]
mod tests;
