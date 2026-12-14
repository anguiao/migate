#[path = "support/pty.rs"]
mod pty;
mod support;

use migate::management::{Request, Target};
use pty::Terminal;
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::Shutdown,
    os::fd::OwnedFd,
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt, symlink},
        net::{SocketAddr, UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::Stdio,
    thread,
    time::Instant,
};
use support::{
    cli::{cli, execute, preparing_bridge, start},
    process::{POLL_INTERVAL, Stream, TIMEOUT, TestProcess},
};

const SOCKET: &str = "migate.sock";
const WAITING: &str = "Waiting for home confirmation";
const SIGNED_OUT: &str = "Waiting for login";

fn long_directory(root: &Path) -> PathBuf {
    let path = root.join(format!("data directory {}", "long".repeat(32)));
    assert!(SocketAddr::from_pathname(path.join(SOCKET)).is_err());
    path
}

#[test]
fn long_relative_directory_supports_single_and_piped_commands_and_duplicate_run() {
    let root = tempfile::tempdir().unwrap();
    let directory = long_directory(root.path());
    let relative = directory.strip_prefix(root.path()).unwrap();
    let bridge = start(&directory, cli(relative, &["run"]).current_dir(root.path()));
    let socket = directory.join(SOCKET);
    let metadata = fs::symlink_metadata(&socket).unwrap();
    assert!(metadata.file_type().is_socket());
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    assert_eq!(
        directory.metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
    let mut client = TestProcess::spawn(cli(relative, &[]).current_dir(root.path()));
    client.send("status\n");
    client.wait_for_output(Stream::Stdout, SIGNED_OUT);
    let (status, _, error) = execute(&mut cli(&directory, &["run"]), "");
    assert!(
        !status.success() && error.contains("Another MiGate process"),
        "{error}"
    );
    assert_eq!(fs::symlink_metadata(&socket).unwrap().ino(), metadata.ino());
    let (status, out, err) = execute(&mut cli(&directory, &["status"]), "");
    assert!(status.success() && out.contains(SIGNED_OUT), "{out}{err}");
    client.send("status\n");
    client.close_input();
    let (status, out, err) = client.wait_for_exit(TIMEOUT);
    assert!(
        status.success() && out.matches(SIGNED_OUT).count() == 2,
        "{out}{err}"
    );
    bridge.stop("-TERM");
    assert!(!socket.exists());
}

#[test]
fn offline_clients_never_create_storage_or_replace_stale_sockets() {
    let root = tempfile::tempdir().unwrap();
    for directory in [root.path().join("no server"), long_directory(root.path())] {
        let offline = || {
            for args in [
                &["status"][..],
                &[],
                &["auth", "login"],
                &["auth", "check"],
                &["auth", "logout"],
            ] {
                let (status, out, err) = execute(
                    &mut cli(&directory, args),
                    if args.is_empty() { "status\n" } else { "" },
                );
                assert!(!status.success() && out.is_empty(), "{args:?} {out}");
                assert!(
                    err.contains("Bridge not running")
                        && err.contains(directory.to_str().unwrap())
                        && err.contains("migate run"),
                    "{args:?} {err}"
                );
            }
        };
        offline();
        assert!(!directory.exists());
        fs::create_dir(&directory).unwrap();
        let alias = tempfile::tempdir_in("/tmp").unwrap();
        symlink(&directory, alias.path().join("data")).unwrap();
        drop(UnixListener::bind(alias.path().join("data").join(SOCKET)).unwrap());
        let socket = directory.join(SOCKET);
        let original = fs::symlink_metadata(&socket).unwrap();
        offline();
        assert_eq!(directory.read_dir().unwrap().count(), 1);
        assert_eq!(fs::symlink_metadata(&socket).unwrap().ino(), original.ino());
    }
}

#[test]
fn concurrent_sessions_remain_available_during_preparation_and_after_logout() {
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let (bridge, _proxy) = preparing_bridge(dir);
    let mut first = TestProcess::spawn(&mut cli(dir, &[]));
    let mut second = TestProcess::spawn(&mut cli(dir, &[]));
    for session in [&mut first, &mut second] {
        session.send("status\n");
        session.wait_for_output(Stream::Stdout, WAITING);
    }
    first.send("auth logout\n");
    first.wait_for_output(Stream::Stdout, "Signed out");
    for mut session in [first, second] {
        session.send("status\n");
        session.close_input();
        let (exit, out, err) = session.wait_for_exit(TIMEOUT);
        assert!(
            exit.success() && err.is_empty() && out.contains(SIGNED_OUT),
            "{out}{err}"
        );
        assert!(!out.contains("migate>") && !out.contains('\x1b'), "{out}");
    }
    assert!(!dir.join("history").exists());
    bridge.stop("-TERM");
}

#[test]
fn the_next_lock_owner_recovers_a_socket_left_by_a_crash() {
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let socket = dir.join(SOCKET);
    let mut owner = start(dir, &mut cli(dir, &["run"]));
    owner.child.kill().unwrap();
    assert!(!owner.wait_for_exit(TIMEOUT).0.success());
    let (status, _, err) = execute(&mut cli(dir, &["status"]), "");
    assert!(
        !status.success() && err.contains("Bridge not running"),
        "{err}"
    );
    assert!(socket.exists());
    let owner = start(dir, &mut cli(dir, &["run"]));
    owner.interrupt();
    assert!(!socket.exists());
}

#[test]
fn a_conflicting_socket_path_is_reported_and_preserved() {
    let root = tempfile::tempdir().unwrap();
    let long = long_directory(root.path());
    fs::create_dir(&long).unwrap();
    for directory in [root.path(), &long] {
        let socket = directory.join(SOCKET);
        fs::write(&socket, b"belongs to the user").unwrap();
        for args in [&["run"][..], &["status"], &["auth", "logout"]] {
            let (status, _, error) = execute(&mut cli(directory, args), "");
            assert!(
                !status.success() && error.contains("Management socket path conflict"),
                "{error}"
            );
            assert_eq!(fs::read(&socket).unwrap(), b"belongs to the user");
        }
    }
}

#[test]
fn inaccessible_socket_paths_report_permissions_errors() {
    let directory = tempfile::tempdir_in("/tmp").unwrap();
    let path = directory.path().join(SOCKET);
    let _socket = UnixListener::bind(&path).unwrap();
    let permissions = fs::metadata(directory.path()).unwrap().permissions();
    fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o000)).unwrap();
    if path.exists() {
        fs::set_permissions(directory.path(), permissions).unwrap();
        return;
    }
    let results = [&["status"][..], &["auth", "logout"]]
        .map(|args| execute(&mut cli(directory.path(), args), ""));
    fs::set_permissions(directory.path(), permissions).unwrap();
    for (status, _, error) in results {
        assert!(
            !status.success()
                && error.contains("Cannot access management socket")
                && error.contains("Permission denied"),
            "{error}"
        );
    }
    assert_eq!(directory.path().read_dir().unwrap().count(), 1);
}

struct Peer {
    directory: tempfile::TempDir,
    listener: UnixListener,
}
impl Peer {
    fn new() -> Self {
        let directory = tempfile::tempdir_in("/tmp").unwrap();
        let listener = UnixListener::bind(directory.path().join(SOCKET)).unwrap();
        listener.set_nonblocking(true).unwrap();
        Self {
            directory,
            listener,
        }
    }
    fn client(&self, args: &[&str], input: &str) -> TestProcess {
        let mut process = TestProcess::spawn(&mut cli(self.directory.path(), args));
        if !input.is_empty() {
            process.send(input)
        }
        process.close_input();
        process
    }
    fn greet(&self, greeting: &str) -> BufReader<UnixStream> {
        let deadline = Instant::now() + TIMEOUT;
        let mut socket = loop {
            match self.listener.accept() {
                Ok((socket, _)) => break socket,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    thread::sleep(POLL_INTERVAL)
                }
                Err(e) => panic!("waiting for client: {e}"),
            }
        };
        socket.set_nonblocking(false).unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        writeln!(socket, "{greeting}").unwrap();
        BufReader::new(socket)
    }
    fn receive(&self, expected: Request) -> BufReader<UnixStream> {
        let mut socket = self.greet("migate/2");
        expect_request(&mut socket, expected);
        socket
    }
    fn assert_no_retry(&self) {
        assert_eq!(
            self.listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(self.directory.path().read_dir().unwrap().count(), 1);
    }
}
fn expect_request(socket: &mut BufReader<UnixStream>, expected: Request) {
    let mut line = String::new();
    socket.read_line(&mut line).unwrap();
    assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), expected);
}
fn power() -> Request {
    Request::SetPower {
        on: true,
        target: Target {
            device: "outlet".into(),
            function: Some("outlet:2".into()),
        },
    }
}
const CHALLENGE: &str =
    r#"{"challenge":{"url":"https://example.invalid/login","remaining_seconds":60}}"#;
const LOGGED_OUT: &str = r#"{"success":{"Auth":"LoggedOut"}}"#;

#[test]
fn incompatible_greetings_close_without_submitting_a_request() {
    for args in [&["status"][..], &["auth", "logout"]] {
        let peer = Peer::new();
        let client = peer.client(args, "");
        let mut socket = peer.greet("migate/1");
        assert!(socket.fill_buf().unwrap().is_empty());
        let (exit, out, err) = client.wait_for_exit(TIMEOUT);
        assert!(
            !exit.success()
                && out.is_empty()
                && err.contains("Protocol mismatch")
                && err.contains("versions"),
            "{out}{err}"
        );
        peer.assert_no_retry();
    }
}

#[test]
fn submitted_commands_with_lost_replies_report_how_to_verify_without_retry() {
    for (args, expected, check) in [
        (
            &["on", "outlet", "outlet:2"][..],
            power(),
            "migate show outlet",
        ),
        (&["auth", "logout"], Request::Logout, "migate auth check"),
        (&["pairing", "open"], Request::OpenPairing, "migate pairing"),
    ] {
        let peer = Peer::new();
        let client = peer.client(args, "");
        drop(peer.receive(expected));
        let (exit, out, err) = client.wait_for_exit(TIMEOUT);
        assert!(
            !exit.success()
                && out.is_empty()
                && err.contains("Result unknown")
                && err.contains(check),
            "{out}{err}"
        );
        peer.assert_no_retry();
    }
}

#[test]
fn pipe_stops_at_syntax_service_or_protocol_error_and_reports_the_input_line() {
    for (line, reason) in [
        ("on", "Usage:"),
        ("auth check", "migate auth login"),
        ("pairing open", "Result unknown"),
    ] {
        let peer = Peer::new();
        let client = peer.client(&[], &format!("auth logout\n\n{line}\nstatus\n"));
        let mut socket = peer.receive(Request::Logout);
        writeln!(socket.get_mut(), "{LOGGED_OUT}").unwrap();
        match line {
            "auth check" => {
                expect_request(&mut socket, Request::Check);
                let failure = r#"{"failure":{"Waiting":"WaitingForLogin"}}"#;
                writeln!(socket.get_mut(), "{failure}").unwrap();
            }
            "pairing open" => {
                expect_request(&mut socket, Request::OpenPairing);
                writeln!(socket.get_mut(), "invalid frame").unwrap();
            }
            _ => {}
        }
        assert!(socket.fill_buf().unwrap().is_empty());
        let (exit, out, err) = client.wait_for_exit(TIMEOUT);
        assert!(
            !exit.success()
                && out.contains("Signed out")
                && err.contains("line 3:")
                && err.contains(reason),
            "{out}{err}"
        );
        assert!(!out.contains('\x1b') && !err.contains('\x1b'));
        peer.assert_no_retry();
    }
}

#[test]
fn pipe_waits_for_the_last_reply_even_without_a_trailing_newline() {
    let peer = Peer::new();
    let mut client = peer.client(&[], "auth logout\nauth logout");
    let mut socket = peer.receive(Request::Logout);
    writeln!(socket.get_mut(), "{LOGGED_OUT}").unwrap();
    expect_request(&mut socket, Request::Logout);
    assert!(client.child.try_wait().unwrap().is_none());
    writeln!(socket.get_mut(), "{LOGGED_OUT}").unwrap();
    let (exit, out, err) = client.wait_for_exit(TIMEOUT);
    assert!(
        exit.success() && err.is_empty() && out.matches("Signed out").count() == 2,
        "{out}{err}"
    );
    peer.assert_no_retry();
}

#[test]
fn login_challenge_is_streamed_and_interrupt_disconnects_without_retry() {
    let peer = Peer::new();
    let mut client = peer.client(&["auth", "login"], "");
    let mut socket = peer.receive(Request::Login);
    writeln!(socket.get_mut(), "{CHALLENGE}").unwrap();
    client.wait_for_output(Stream::Stdout, "https://example.invalid/login");
    let (out, err) = client.interrupt_failure();
    assert!(
        out.contains("Scan with Xiaomi Home") && !out.contains('\x1b'),
        "{out}"
    );
    assert!(
        err.contains("Result unknown") && err.contains("migate auth check"),
        "{err}"
    );
    assert!(socket.fill_buf().unwrap().is_empty());
    peer.assert_no_retry();
}

fn losing_output(args: &[&str], reader: impl Read + Send + 'static, writer: impl Into<Stdio>) {
    let peer = Peer::new();
    let mut client =
        TestProcess::spawn_with_stdout(&mut cli(peer.directory.path(), args), Some(writer.into()));
    if args.is_empty() {
        client.send("auth login\n")
    }
    client.close_input();
    let control = args.first() == Some(&"on");
    let mut socket = peer.receive(if control { power() } else { Request::Login });
    if !control {
        writeln!(socket.get_mut(), "{CHALLENGE}").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(reader).lines() {
                let line = line.unwrap();
                if line.contains("https://example.invalid/login") {
                    let _ = tx.send(());
                    break;
                }
            }
        });
        rx.recv_timeout(TIMEOUT).unwrap();
    } else {
        drop(reader);
    }
    assert!(socket.fill_buf().unwrap().is_empty());
    let (exit, _, err) = client.wait_for_exit(TIMEOUT);
    let check = if control {
        "migate show outlet"
    } else {
        "migate auth check"
    };
    assert!(
        !exit.success() && err.contains("Result unknown") && err.contains(check),
        "{err}"
    );
    peer.assert_no_retry();
}

#[test]
fn losing_stdout_disconnects_pending_logins_and_controls() {
    for args in [&["auth", "login"][..], &[], &["on", "outlet", "outlet:2"]] {
        let (reader, writer) = io::pipe().unwrap();
        losing_output(args, reader, writer);
    }
}

#[test]
fn socket_output_survives_a_write_half_close_and_detaches_on_close() {
    let (reader, writer) = UnixStream::pair().unwrap();
    reader.set_read_timeout(Some(TIMEOUT)).unwrap();
    reader.shutdown(Shutdown::Write).unwrap();
    losing_output(&[], reader, OwnedFd::from(writer));
}

#[test]
fn interrupting_a_pending_login_releases_authentication_and_keeps_other_sessions_live() {
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut command = cli(dir, &["run"]);
    support::cli::proxy(
        &mut command,
        &format!("http://{}", listener.local_addr().unwrap()),
    );
    let bridge = start(dir, &mut command);
    let login = TestProcess::spawn(&mut cli(dir, &["auth", "login"]));
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(listener.accept().unwrap().0);
    });
    let connection = rx.recv_timeout(TIMEOUT).unwrap();
    connection.set_read_timeout(Some(TIMEOUT)).unwrap();
    let mut proxy = BufReader::new(connection);
    let mut line = String::new();
    proxy.read_line(&mut line).unwrap();
    assert!(line.starts_with("CONNECT account.xiaomi.com:443"), "{line}");

    let mut session = TestProcess::spawn(&mut cli(dir, &[]));
    session.send("status\n");
    session.wait_for_output(Stream::Stdout, "Auth in progress");
    let (exit, _, err) = execute(&mut cli(dir, &["auth", "check"]), "");
    assert!(
        !exit.success() && err.contains("Authentication busy"),
        "{err}"
    );
    let (_, err) = login.interrupt_failure();
    assert!(
        err.contains("Result unknown") && err.contains("migate auth check"),
        "{err}"
    );

    let deadline = Instant::now() + TIMEOUT;
    loop {
        let (exit, out, err) = execute(&mut cli(dir, &["status"]), "");
        assert!(exit.success(), "{err}");
        if !out.contains("Auth in progress") {
            break;
        }
        assert!(Instant::now() < deadline, "{out}");
        thread::sleep(POLL_INTERVAL);
    }
    session.send("status\n");
    session.close_input();
    let (exit, out, err) = session.wait_for_exit(TIMEOUT);
    assert!(
        exit.success() && out.matches(SIGNED_OUT).count() == 2,
        "{out}{err}"
    );
    bridge.stop("-TERM");
    let store = migate::storage::Store::open(dir).unwrap();
    assert!(store.xiaomi().load().unwrap().is_none());
}

const ACCEPTED: &str = r#"{"success":{"Device":{"Accepted":{"device":{"source":"xiaomi","id":"123"},"id":"light:2"}}}}"#;
const STATUS: Request = Request::Status { verbose: false };

fn status_reply(socket: &mut BufReader<UnixStream>) {
    let status = serde_json::json!({"success": {"Status": {
        "version": "test", "uptime_seconds": 10, "data_dir": "/tmp/test",
        "configured_port": 5577, "phase": "WaitingForLogin", "issues": []
    }}});
    writeln!(socket.get_mut(), "{status}").unwrap();
}

fn session(peer: &Peer) -> (Terminal, BufReader<UnixStream>) {
    let mut terminal = Terminal::start(peer.directory.path());
    let mut socket = peer.receive(STATUS);
    status_reply(&mut socket);
    let welcome = terminal.prompt("Connected");
    assert!(
        welcome.contains("Waiting for login. Run auth login."),
        "{welcome}"
    );
    (terminal, socket)
}

fn menu(terminal: &mut Terminal, socket: &mut BufReader<UnixStream>) {
    use migate::app::catalog::{Candidate, Operation};
    terminal.send("on \t");
    expect_request(
        socket,
        Request::Candidates {
            operation_filter: Some(Operation::Power),
            device: None,
            target: None,
        },
    );
    let candidates = ["Room A", "Room B", "厨房"]
        .into_iter()
        .enumerate()
        .map(|(id, name)| Candidate {
            id: id.to_string(),
            name: name.into(),
            insert: name.into(),
            kinds: vec!["light".into()],
            state: None,
        })
        .collect::<Vec<_>>();
    let reply = serde_json::json!({"success": {"Candidates": candidates}});
    writeln!(socket.get_mut(), "{reply}").unwrap();
    terminal.expect("Room A", "↑↓ select");
}

fn expect_on(socket: &mut BufReader<UnixStream>, device: &str) {
    expect_request(
        socket,
        Request::SetPower {
            on: true,
            target: Target {
                device: device.into(),
                function: None,
            },
        },
    );
}

#[test]
fn interrupt_after_submission_discards_the_connection_and_resumes_input() {
    let peer = Peer::new();
    let (mut terminal, mut socket) = session(&peer);
    menu(&mut terminal, &mut socket);
    terminal.send("R\t\r");
    terminal.expect("migate> on \"Room B\"", "");
    // Editing the accepted text must change the first submitted request.
    terminal.send("\x7f!\r");
    expect_on(&mut socket, "Room B!");
    terminal.interrupt();
    let output = terminal.prompt("Result unknown");
    assert!(output.contains("Check with show 'Room B!'."), "{output}");
    assert!(socket.fill_buf().unwrap().is_empty());
    assert_eq!(
        peer.listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    terminal.send("status\r");
    let mut next = peer.receive(STATUS);
    // The old peer may already get a broken pipe when sending its late receipt.
    let _ = writeln!(socket.get_mut(), "{ACCEPTED}");
    status_reply(&mut next);
    let output = terminal.prompt(SIGNED_OUT);
    assert!(!output.contains("Command accepted"), "{output}");
    terminal.exit("exit\r", true);
    assert!(next.fill_buf().unwrap().is_empty());
}

#[test]
fn interactive_history_is_shared_live_and_cleared_only_in_its_directory() {
    let peer = Peer::new();
    let (mut a, mut first) = session(&peer);
    let (mut b, mut second) = session(&peer);
    let other = Peer::new();
    let (mut c, mut third) = session(&other);
    for (terminal, socket, keys) in [
        (&mut a, &mut first, "sta\t\r"),
        (&mut b, &mut second, "\x1b[A\r"),
        (&mut c, &mut third, "status\r"),
    ] {
        terminal.send(keys);
        expect_request(socket, STATUS);
        status_reply(socket);
        terminal.prompt(SIGNED_OUT);
    }
    a.send("auth logout\r");
    expect_request(&mut first, Request::Logout);
    writeln!(first.get_mut(), "{LOGGED_OUT}").unwrap();
    a.prompt("Signed out");
    b.send("history clear\r");
    b.expect("Clear all command history? [y/N]", "");
    b.send("\r");
    b.prompt("\r\n");
    b.send("\x12stat\r");
    expect_request(&mut second, STATUS);
    status_reply(&mut second);
    b.prompt(SIGNED_OUT);
    b.send("history\r");
    b.prompt("3  status");
    b.send("history clear\r");
    b.expect("Clear all command history? [y/N]", "");
    b.send("y\r");
    b.prompt("History cleared.");
    a.send("\x1b[A\r");
    a.prompt("\r\n");
    a.exit("\x04", true);
    b.exit("exit\r", true);
    c.exit("exit\r", true);
    assert_eq!(
        fs::read_to_string(peer.directory.path().join("history")).unwrap(),
        ""
    );
    assert_eq!(
        fs::read_to_string(other.directory.path().join("history")).unwrap(),
        "status\n"
    );
}

#[test]
fn menu_navigation_cancel_and_cursor_editing_submit_only_confirmed_lines() {
    let peer = Peer::new();
    let (mut terminal, mut socket) = session(&peer);
    for (keys, name) in [("\x1b[Z\r\r", "厨房"), ("\x1b[B\x1b[A\r\r", "Room A")] {
        menu(&mut terminal, &mut socket);
        terminal.send(keys);
        expect_on(&mut socket, name);
        writeln!(socket.get_mut(), "{ACCEPTED}").unwrap();
        terminal.prompt("Command accepted");
    }
    menu(&mut terminal, &mut socket);
    terminal.send("\x1b");
    terminal.expect("migate> on ", "");
    terminal.send("厨房\r");
    expect_on(&mut socket, "厨房");
    writeln!(socket.get_mut(), "{ACCEPTED}").unwrap();
    terminal.prompt("Command accepted");
    terminal.send("\t\x1b[Z");
    terminal.expect("› help", "");
    terminal.send("abc\x03");
    terminal.prompt("abc\r\n");
    terminal.send("sttus\x1b[D\x1b[D\x1b[Da\r");
    expect_request(&mut socket, STATUS);
    status_reply(&mut socket);
    terminal.prompt(SIGNED_OUT);
    terminal.exit("\x04", true);
    assert_eq!(
        fs::read_to_string(peer.directory.path().join("history")).unwrap(),
        "on 厨房 \non \"Room A\" \non 厨房\nstatus\n"
    );
}

#[test]
fn failed_interactive_connection_does_not_create_history() {
    let directory = tempfile::tempdir_in("/tmp").unwrap();
    let mut terminal = Terminal::start(directory.path());
    terminal.expect("Bridge not running", "migate run");
    terminal.exit("", false);
    assert!(!directory.path().join("history").exists());
}
