use super::*;
use std::{io::BufReader, os::unix::net::UnixListener, thread};

#[test]
fn offline_pipe_checks_syntax_before_connecting() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("absent");
    let mut session = Session::new(&path, Mode::Pipe, Vec::new());
    let err = session
        .pipe(&b"help sensor bind\n\non\nstatus"[..])
        .unwrap_err()
        .to_string();
    assert!(
        err.starts_with("line 3:") && err.contains("Usage:"),
        "{err}"
    );
    let output = String::from_utf8(session.output).unwrap();
    assert!(output.contains("--from") && !output.contains('\x1b'));
    let err = run_client(
        &path,
        Some(Command {
            request: Request::Login,
            view: View::Standard,
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains(&path.display().to_string()) && err.contains("migate run"));
    assert!(!path.exists());
}

#[test]
fn pipe_waits_for_each_reply_and_stops_at_first_failure() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let listener = UnixListener::bind(dir.path().join("migate.sock")).unwrap();
    let peer = thread::spawn(move || {
        let mut stream = BufReader::new(listener.accept().unwrap().0);
        writeln!(stream.get_mut(), "migate/2").unwrap();
        for (expected, response) in [
            (Request::Logout, r#"{"success":{"Auth":"LoggedOut"}}"#),
            (
                Request::Check,
                r#"{"failure":{"Waiting":"WaitingForLogin"}}"#,
            ),
        ] {
            let mut line = String::new();
            stream.read_line(&mut line).unwrap();
            assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), expected);
            writeln!(stream.get_mut(), "{response}").unwrap();
        }
        assert!(stream.fill_buf().unwrap().is_empty());
    });
    let mut session = Session::new(dir.path(), Mode::Pipe, Vec::new());
    let err = session
        .pipe(&b"auth logout\n\nauth check\nstatus"[..])
        .unwrap_err()
        .to_string();
    assert!(
        err.starts_with("line 3:") && err.contains("migate auth login"),
        "{err}"
    );
    assert!(String::from_utf8_lossy(&session.output).contains("Signed out"));
    drop(session);
    peer.join().unwrap();
    assert!(!dir.path().join("history").exists());
}

#[test]
fn lost_reply_requires_explicit_next_command_on_new_connection() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let listener = UnixListener::bind(dir.path().join("migate.sock")).unwrap();
    let peer = thread::spawn(move || {
        for expected in [Request::OpenPairing, Request::Logout] {
            let mut stream = BufReader::new(listener.accept().unwrap().0);
            writeln!(stream.get_mut(), "migate/2").unwrap();
            let mut line = String::new();
            stream.read_line(&mut line).unwrap();
            assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), expected);
            if expected == Request::Logout {
                stream
                    .get_mut()
                    .write_all(b"{\"success\":{\"Auth\":\"LoggedOut\"}}\n")
                    .unwrap();
            }
        }
    });
    let mut session = Session::new(dir.path(), Mode::Interactive, Vec::new());
    let err = session
        .execute("pairing open", None)
        .unwrap_err()
        .to_string();
    assert!(err.contains("Result unknown. Check with pairing."), "{err}");
    session.execute("auth logout", None).unwrap();
    peer.join().unwrap();
}

#[test]
fn failed_challenge_output_closes_login_even_after_input_eof() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let listener = UnixListener::bind(dir.path().join("migate.sock")).unwrap();
    let peer = thread::spawn(move || {
        let mut stream = BufReader::new(listener.accept().unwrap().0);
        writeln!(stream.get_mut(), "migate/2").unwrap();
        let mut line = String::new();
        stream.read_line(&mut line).unwrap();
        assert_eq!(
            serde_json::from_str::<Request>(&line).unwrap(),
            Request::Login
        );
        let challenge =
            r#"{"challenge":{"url":"https://example.invalid/login","remaining_seconds":60}}"#;
        writeln!(stream.get_mut(), "{challenge}").unwrap();
        stream
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        assert!(stream.fill_buf().unwrap().is_empty());
    });
    let (output, reader) = std::os::unix::net::UnixStream::pair().unwrap();
    drop(reader);
    let mut session = Session::new(dir.path(), Mode::Pipe, output);
    let err = session.pipe(&b"auth login"[..]).unwrap_err().to_string();
    assert!(
        err.starts_with("line 1:") && err.contains("migate auth check"),
        "{err}"
    );
    assert!(!err.contains("example.invalid"));
    peer.join().unwrap();
}
