use super::{Stream, TestProcess, process_support::TIMEOUT};
use crate::{
    app::catalog::State,
    management::{
        Failure, Request, Response, Target,
        bridge::{Pairing, PairingFailure, Phase, Window},
        device::{DeviceError, DeviceResult},
    },
};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::Path,
};

pub(super) struct Session(BufReader<UnixStream>);

pub(super) fn power(on: bool) -> Request {
    Request::SetPower {
        target: Target {
            device: "test-outlet".into(),
            function: Some("outlet:2".into()),
        },
        on,
    }
}

impl Session {
    pub(super) fn connect(directory: &Path) -> Self {
        let stream = UnixStream::connect(directory.join("migate.sock")).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut reader = BufReader::new(stream);
        let mut greeting = String::new();
        reader.read_line(&mut greeting).unwrap();
        assert_eq!(greeting, "migate/2\n");
        Self(reader)
    }

    fn send(&mut self, request: Request) {
        let writer = self.0.get_mut();
        serde_json::to_writer(&mut *writer, &request).unwrap();
        writer.write_all(b"\n").unwrap();
    }

    fn result(&mut self) -> Result<Response, Failure> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum Frame {
            Success(Response),
            Failure(Failure),
        }
        let mut line = String::new();
        self.0.read_line(&mut line).unwrap();
        match serde_json::from_str(&line).unwrap() {
            Frame::Success(value) => Ok(value),
            Frame::Failure(error) => Err(error),
        }
    }

    pub(super) fn request(&mut self, request: Request) -> Response {
        self.send(request);
        self.result().unwrap()
    }

    pub(super) fn assert_power(&mut self, expected: Option<bool>) {
        let Response::Device(DeviceResult::Show(details)) = self.request(Request::Show {
            device: "test-outlet".into(),
            verbose: false,
        }) else {
            panic!("expected outlet")
        };
        assert_eq!(details.device.functions[0].state, State::Power(expected));
    }

    pub(super) fn turn_on(&mut self) {
        assert!(matches!(
            self.request(power(true)),
            Response::Device(DeviceResult::Accepted(_))
        ));
    }

    fn pairing(&mut self, request: Request) -> Pairing {
        let Response::Pairing(pairing) = self.request(request) else {
            panic!("expected pairing status")
        };
        assert!(matches!(
            pairing.window,
            Window::Basic {
                remaining_seconds: 1..=900
            }
        ));
        pairing
    }
}

#[test]
fn management_query_and_accepted_control_have_independent_lifetimes() {
    let directory = tempfile::tempdir().unwrap();
    let mut bridge = TestProcess::start_gated(directory.path(), 0, false);
    let mut first = Session::connect(directory.path());
    let mut second = Session::connect(directory.path());
    first.send(power(true));
    assert!(matches!(
        first.result(),
        Err(Failure::Device(DeviceError::Control { .. }))
    ));

    let hold = directory.path().join("source-hold-command");
    fs::write(&hold, b"hold").unwrap();
    fs::write(directory.path().join("source-ready"), b"ready").unwrap();
    bridge.wait_for_output(Stream::Stderr, "Fake source initial read: off");
    first.send(power(true));
    bridge.wait_for_output(Stream::Stderr, "Fake source control received: true");

    second.assert_power(Some(false));
    second.send(power(false));
    drop(second);

    let mut incomplete = Session::connect(directory.path());
    serde_json::to_writer(incomplete.0.get_mut(), &power(true)).unwrap();
    drop(incomplete);
    fs::remove_file(&hold).unwrap();
    assert!(matches!(
        first.result(),
        Ok(Response::Device(DeviceResult::Accepted(_)))
    ));
    bridge.wait_for_output(Stream::Stderr, "Fake source control applied: false");
    Session::connect(directory.path()).assert_power(Some(false));
    let (_, log) = bridge.interrupt();
    for value in [true, false] {
        assert_eq!(
            log.matches(&format!("Fake source control received: {value}"))
                .count(),
            1,
            "{log}"
        );
    }
}

#[test]
fn pairing_on_the_same_management_socket_uses_the_current_matter_window() {
    let directory = tempfile::tempdir().unwrap();
    let mut bridge = TestProcess::start_gated(directory.path(), 0, false);
    let mut session = Session::connect(directory.path());
    for command in [Request::Pairing, Request::OpenPairing] {
        session.send(command);
        assert!(matches!(
            session.result(),
            Err(Failure::Pairing(PairingFailure::Waiting(
                Phase::InitialReads
            )))
        ));
    }

    fs::write(directory.path().join("source-ready"), b"ready").unwrap();
    for run in 1..=2 {
        bridge.wait_for_advertisement(run);
        let current = session.pairing(Request::Pairing);
        let reopened = session.pairing(Request::OpenPairing);
        let payload = current.qr_payload.unwrap();
        let code = current.manual_code.unwrap();
        assert_eq!(payload, reopened.qr_payload.unwrap());
        assert_eq!(code, reopened.manual_code.unwrap());
        let (stdout, stderr) = bridge.output();
        for output in [stdout, stderr] {
            assert!(!output.contains(&payload));
            assert!(!output.contains(&code));
        }
        if run == 1 {
            fs::write(directory.path().join("source-remove"), b"remove").unwrap();
        }
    }
    bridge.stop("-TERM");
}
