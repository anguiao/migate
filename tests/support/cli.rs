use super::process::{POLL_INTERVAL, TIMEOUT, TestProcess};
use std::{
    path::Path,
    process::{Command, ExitStatus},
    thread,
    time::Instant,
};

pub(crate) fn cli(directory: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_migate"));
    command
        .env("MIGATE_DATA_DIR", directory)
        .env_remove("MIGATE_MATTER_PORT")
        .env("RUST_LOG", "info")
        .env("DBUS_SYSTEM_BUS_ADDRESS", "invalid")
        .args(args);
    proxy(&mut command, "http://127.0.0.1:9");
    command
}

pub(crate) fn proxy(command: &mut Command, address: &str) {
    for name in [
        "https_proxy",
        "HTTPS_PROXY",
        "http_proxy",
        "HTTP_PROXY",
        "all_proxy",
        "ALL_PROXY",
    ] {
        command.env(name, address);
    }
    command.env("no_proxy", "").env("NO_PROXY", "");
}

pub(crate) fn execute(command: &mut Command, input: &str) -> (ExitStatus, String, String) {
    let mut process = TestProcess::spawn(command);
    if !input.is_empty() {
        process.send(input)
    }
    process.close_input();
    process.wait_for_exit(TIMEOUT)
}

pub(crate) fn start(directory: &Path, command: &mut Command) -> TestProcess {
    start_until(directory, command, |_| true)
}

fn start_until(
    directory: &Path,
    command: &mut Command,
    ready: impl Fn(&str) -> bool,
) -> TestProcess {
    let mut service = TestProcess::spawn(command);
    let deadline = Instant::now() + TIMEOUT;
    loop {
        assert!(
            service.child.try_wait().unwrap().is_none(),
            "{}",
            service.output().1
        );
        let (status, output, error) = execute(&mut cli(directory, &["status"]), "");
        if status.success() && ready(&output) {
            return service;
        }
        assert!(
            Instant::now() < deadline,
            "bridge startup timed out
service log: {}
status ({status}): {output}{error}",
            service.output().1
        );
        thread::sleep(POLL_INTERVAL);
    }
}

pub(crate) fn preparing_bridge(directory: &Path) -> (TestProcess, std::net::TcpListener) {
    let store = migate::storage::Store::open(directory).unwrap();
    super::xiaomi_fixture::seed(&store.xiaomi(), &super::xiaomi_fixture::record());
    drop(store);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut command = cli(directory, &["run"]);
    // Leave home discovery pending at a local proxy.
    proxy(
        &mut command,
        &format!("http://{}", listener.local_addr().unwrap()),
    );
    let service = start_until(directory, &mut command, |output| {
        output.contains("Waiting for home confirmation")
    });
    (service, listener)
}
