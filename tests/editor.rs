use migate::{
    app::catalog::Candidate,
    cli::editor::{Editor, Input},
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
};

#[test]
fn session() {
    let Some(path) = std::env::var_os("MIGATE_TEST_HISTORY") else {
        return;
    };
    let editor = Editor::new(path.into(), false);
    loop {
        match editor
            .read_line(|_, _, _| {
                Ok(["Room A", "Room B", "厨房"]
                    .into_iter()
                    .enumerate()
                    .map(|(id, name)| Candidate {
                        id: id.to_string(),
                        name: name.into(),
                        insert: name.into(),
                        kinds: vec!["light".into()],
                        state: None,
                    })
                    .collect())
            })
            .unwrap()
        {
            Input::Line(line) if line == "history clear" => {
                println!("CLEARED {}", editor.confirm_clear().unwrap())
            }
            Input::Line(line) => println!("SUBMITTED {line}."),
            Input::Interrupt => println!("INTERRUPTED"),
            Input::Eof => break,
        }
    }
}

struct Session(Child, File);
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.0.kill();
        self.0.wait().unwrap();
    }
}
impl Session {
    fn start(path: &Path) -> Self {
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
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "session", "--nocapture"])
            .env("MIGATE_TEST_HISTORY", path)
            .stdin(pty.slave.try_clone().unwrap())
            .stdout(pty.slave)
            .spawn()
            .unwrap();
        let mut s = Self(child, pty.master.into());
        s.expect("", "migate> ");
        s
    }
    fn expect(&mut self, keys: &str, expect: &str) {
        self.1.write_all(keys.as_bytes()).unwrap();
        let mut output = Vec::new();
        let submitted = expect.starts_with("SUBMITTED")
            || expect.starts_with("CLEARED")
            || expect == "INTERRUPTED";
        while !String::from_utf8_lossy(&output)
            .split_once(expect)
            .is_some_and(|(_, suffix)| !submitted || suffix.contains("migate> "))
        {
            let mut fds = [PollFd::new(self.1.as_fd(), PollFlags::POLLIN)];
            assert!(
                poll(&mut fds, 3000u16).unwrap() > 0,
                "expected {expect}, got {:?}",
                String::from_utf8_lossy(&output)
            );
            let mut buf = [0; 4096];
            let n = self.1.read(&mut buf).unwrap();
            assert_ne!(n, 0);
            output.extend_from_slice(&buf[..n]);
        }
    }
}

#[test]
fn editing_menu_and_shared_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history");
    let mut a = Session::start(&path);
    let mut b = Session::start(&path);
    a.expect("sta\t\r", "SUBMITTED status");
    b.expect("\x1b[A\r", "SUBMITTED status");
    a.expect("on \t", "↑↓ select");
    a.expect("R\t\r", "on \"Room B\"");
    a.expect("\x7f!\r", "SUBMITTED on \"Room B\"!.");
    b.expect("\x12stat\r", "SUBMITTED status");
    b.expect("history clear\r", "Clear all command history? [y/N]");
    b.expect("\r", "CLEARED false");
    b.expect("history clear\r", "Clear all command history? [y/N]");
    b.expect("y\r", "CLEARED true");
    a.expect("\x1b[A\r", "SUBMITTED .");
    a.expect("on \t\x1b[Z\r\r", "SUBMITTED on 厨房 .");
    a.expect("on \t\x1b[B\x1b[A\r\r", "SUBMITTED on \"Room A\" .");
    a.expect("on \t", "↑↓ select");
    a.expect("\x1b", "migate> on ");
    a.expect("厨房\r", "SUBMITTED on 厨房.");
    a.expect("\t\x1b[Z", "› help");
    a.expect("abc\x03", "INTERRUPTED");
    a.expect("sttus\x1b[D\x1b[D\x1b[Da\r", "SUBMITTED status.");
    a.expect("\x04", "test result: ok");
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "on 厨房 \non \"Room A\" \non 厨房\nstatus\n"
    );
}
