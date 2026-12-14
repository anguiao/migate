use crate::support::{
    cli::cli,
    process::{POLL_INTERVAL, TIMEOUT},
};
use nix::{
    poll::{PollFd, PollFlags, poll},
    pty::{Winsize, openpty},
};
use std::{
    fs::File,
    io::{Read, Write},
    os::fd::AsFd,
    path::Path,
    process::{Child, Command},
    thread,
    time::Instant,
};

pub struct Terminal(Child, File);

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.0.kill();
        self.0.wait().unwrap();
    }
}

impl Terminal {
    pub fn start(directory: &Path) -> Self {
        let pty = openpty(
            Some(&Winsize {
                ws_row: 10,
                ws_col: 70,
                ws_xpixel: 0,
                ws_ypixel: 0,
            }),
            None,
        )
        .unwrap();
        let child = cli(directory, &[])
            .env("NO_COLOR", "1")
            .stdin(pty.slave.try_clone().unwrap())
            .stderr(pty.slave.try_clone().unwrap())
            .stdout(pty.slave)
            .spawn()
            .unwrap();
        Self(child, pty.master.into())
    }

    pub fn send(&mut self, keys: &str) {
        self.1.write_all(keys.as_bytes()).unwrap();
    }

    pub fn interrupt(&self) {
        assert!(
            Command::new("kill")
                .args(["-INT", &self.0.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
    }

    pub fn expect(&mut self, expected: &str, then: &str) -> String {
        let mut output = Vec::new();
        loop {
            let text = String::from_utf8_lossy(&output);
            if text
                .split_once(expected)
                .is_some_and(|(_, rest)| rest.contains(then))
            {
                return text.into_owned();
            }
            let mut fds = [PollFd::new(self.1.as_fd(), PollFlags::POLLIN)];
            assert!(
                poll(&mut fds, 5000u16).unwrap() > 0,
                "expected {expected:?} then {then:?}, got {text:?}"
            );
            let mut buf = [0; 4096];
            let n = self.1.read(&mut buf).unwrap();
            assert_ne!(n, 0);
            output.extend_from_slice(&buf[..n]);
        }
    }

    pub fn prompt(&mut self, after: &str) -> String {
        self.expect(after, "migate> ")
    }

    pub fn exit(mut self, keys: &str, success: bool) {
        self.send(keys);
        let deadline = Instant::now() + TIMEOUT;
        while self.0.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "client did not exit");
            thread::sleep(POLL_INTERVAL);
        }
        assert_eq!(self.0.wait().unwrap().success(), success);
    }
}
