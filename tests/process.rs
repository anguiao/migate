mod support;
use diesel::{connection::SimpleConnection, prelude::*, sql_query, sql_types::BigInt};
use std::{process::Command, thread};
use support::database::open_database;
use support::{
    process::{Stream, TIMEOUT, TestProcess},
    xiaomi_fixture,
};

#[test]
fn invalid_arguments_exit_without_starting_services() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("unused");
    let result = Command::new(env!("CARGO_BIN_EXE_migate"))
        .env("MIGATE_DATA_DIR", &data)
        .arg("--unknown")
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("Usage:"));
    assert!(result.stdout.is_empty());
    assert!(!data.exists());
}

#[test]
fn every_auth_mode_requires_the_stored_bridge_identity() {
    for auth_command in ["login", "check", "logout"] {
        let directory = tempfile::tempdir().unwrap();
        let store = migate::storage::Store::open(directory.path()).unwrap();
        open_database(store.path())
            .batch_execute("DELETE FROM identity")
            .unwrap();
        drop(store);
        let result = Command::new(env!("CARGO_BIN_EXE_migate"))
            .env("https_proxy", "http://127.0.0.1:9")
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .env("no_proxy", "")
            .env("NO_PROXY", "")
            .arg("--data-dir")
            .arg(directory.path())
            .args(["auth", auth_command])
            .output()
            .unwrap();
        assert!(!result.status.success(), "{auth_command}");
        assert!(result.stdout.is_empty(), "{auth_command}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("Failed to load identity"),
            "{auth_command}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[test]
fn auth_check_without_credentials_reports_both_states_and_quoted_login_command() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("data dir's");
    let result = Command::new(env!("CARGO_BIN_EXE_migate"))
        .env("DBUS_SYSTEM_BUS_ADDRESS", "invalid")
        .arg("--data-dir")
        .arg(&directory)
        .args(["auth", "check"])
        .output()
        .unwrap();
    let stdout = String::from_utf8(result.stdout).unwrap();
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert!(!result.status.success());
    assert!(
        stdout.contains("Xiaomi account: not signed in (cn).\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("Gateway certificate: not prepared.\n"),
        "{stdout}"
    );
    assert!(stdout.contains("'\"'\"'"), "shell quote missing: {stdout}");
    assert!(stdout.contains(" auth login"), "{stdout}");
    assert!(!stdout.contains("Manual pairing code"), "{stdout}");
    assert!(!stderr.contains("bridge_id="), "{stderr}");
    assert!(!stderr.contains("endpoint 0="), "{stderr}");
    assert!(!stderr.contains("Xiaomi:"), "{stderr}");
    assert!(!stderr.contains("Gateway certificate:"), "{stderr}");
}

#[test]
fn logout_clears_corrupt_credentials_and_preserves_identity_and_matter_data() {
    #[derive(QueryableByName)]
    struct Waiting {
        #[diesel(sql_type = BigInt)]
        waiting_for_home: i64,
    }

    let directory = tempfile::tempdir().unwrap();
    let store = migate::storage::Store::open(directory.path()).unwrap();
    let identity = store.load_identity().unwrap();
    store.matter().put(7, b"paired").unwrap();
    open_database(store.path())
        .batch_execute(
            "UPDATE home_configuration SET uid = 'uid', home_id = 'home';
             INSERT INTO xiaomi_account (id, uid, region) VALUES (1, 'uid', 'us');
             INSERT INTO xiaomi_hub (id, virtual_did, private_key_pem, certificate_pem)
             VALUES (1, '1', 'broken-key', 'broken-certificate');
             INSERT INTO xiaomi_lan (did, uid, home_id, model, address, token)
             VALUES ('42', 'uid', 'home', 'model', '192.0.2.42', zeroblob(16));",
        )
        .unwrap();
    drop(store);

    for _ in 0..2 {
        let result = Command::new(env!("CARGO_BIN_EXE_migate"))
            .env("DBUS_SYSTEM_BUS_ADDRESS", "invalid")
            .arg("--data-dir")
            .arg(directory.path())
            .args(["auth", "logout"])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&result.stdout),
            "Xiaomi credentials removed.\n"
        );
        assert!(!String::from_utf8_lossy(&result.stderr).contains("bridge_id="));

        let store = migate::storage::Store::open(directory.path()).unwrap();
        assert!(store.xiaomi().load().unwrap().is_none());
        assert_eq!(store.load_identity().unwrap(), identity);
        assert_eq!(
            sql_query(
                "SELECT waiting_for_home FROM home_configuration
                       WHERE uid = 'uid' AND home_id = 'home'
                       AND NOT EXISTS (SELECT 1 FROM xiaomi_lan)"
            )
            .get_result::<Waiting>(&mut open_database(store.path()))
            .unwrap()
            .waiting_for_home,
            1
        );
        assert_eq!(
            store.matter().get(7).unwrap().as_deref(),
            Some(b"paired".as_slice())
        );
    }
}

fn blocked_login(directory: &std::path::Path) -> TestProcess {
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::mpsc;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0; 4096];
        let size = stream.read(&mut buffer).unwrap();
        sender
            .send(String::from_utf8_lossy(&buffer[..size]).into_owned())
            .unwrap();
        while stream.read(&mut buffer).unwrap_or(0) > 0 {}
    });
    let proxy = format!("http://{address}");
    let mut command = Command::new(env!("CARGO_BIN_EXE_migate"));
    command
        .arg("--data-dir")
        .arg(directory)
        .args(["auth", "login"])
        .env("DBUS_SYSTEM_BUS_ADDRESS", "invalid")
        .env("https_proxy", &proxy)
        .env("HTTPS_PROXY", &proxy)
        .env("all_proxy", &proxy)
        .env("ALL_PROXY", &proxy)
        .env("no_proxy", "")
        .env("NO_PROXY", "");
    let mut process = TestProcess::spawn(&mut command);
    process.wait_for_output(Stream::Stdout, "Mijia session for device HTTP");
    let request = receiver.recv_timeout(TIMEOUT).unwrap();
    assert!(
        request.starts_with("CONNECT account.xiaomi.com:443"),
        "{request}"
    );
    process
}

#[test]
fn login_signals_cancel_the_isolated_pending_request_without_matter() {
    for signal in ["-INT", "-TERM"] {
        let directory = tempfile::tempdir().unwrap();
        let process = blocked_login(directory.path());
        let (status, stdout, stderr) = process.signal_failure(signal);
        assert!(!status.success());
        assert!(stderr.contains("Login cancelled by"), "{stderr}");
        assert!(
            stdout.contains("Xiaomi account: not signed in (cn)."),
            "{stdout}"
        );
        assert!(stdout.contains("Mijia session: not signed in."), "{stdout}");
        assert!(stdout.contains("HA OAuth: not signed in."), "{stdout}");
        assert!(
            stdout.contains("Gateway certificate: not prepared."),
            "{stdout}"
        );
        assert!(stdout.contains("auth login"), "{stdout}");
        assert!(!stdout.contains("Manual pairing code"));
        assert!(!stderr.contains("bridge_id="));
    }
}

#[test]
fn login_signal_reports_and_preserves_existing_credential_groups() {
    let directory = tempfile::tempdir().unwrap();
    let store = migate::storage::Store::open(directory.path()).unwrap();
    let previous = xiaomi_fixture::record();
    xiaomi_fixture::seed(&store.xiaomi(), &previous);
    drop(store);
    let process = blocked_login(directory.path());
    let (status, stdout, stderr) = process.signal_failure("-TERM");
    assert!(!status.success());
    assert!(stderr.contains("Login cancelled by SIGTERM"), "{stderr}");
    assert!(stdout.contains("Xiaomi account: uid (cn)."), "{stdout}");
    assert!(stdout.contains("Mijia session: checking."), "{stdout}");
    assert!(stdout.contains("HA OAuth: sign-in required."), "{stdout}");
    assert!(
        stdout.contains("Gateway certificate: not prepared."),
        "{stdout}"
    );
    assert!(stdout.contains("Account recovery: stopped."), "{stdout}");
    assert!(
        stdout.contains("auth check") && stdout.contains("auth login"),
        "{stdout}"
    );
    assert!(
        !stdout.contains("Mijia session: available.") && !stdout.contains("HA OAuth: available.")
    );
    for secret in [
        "cuser-secret",
        "pass-secret",
        "service-secret",
        "access-secret",
        "refresh-secret",
    ] {
        assert!(!stdout.contains(secret) && !stderr.contains(secret));
    }
    let reopened = migate::storage::Store::open(directory.path()).unwrap();
    assert_eq!(reopened.xiaomi().load().unwrap(), Some(previous));
}

#[test]
fn a_data_directory_cannot_be_used_by_two_processes_and_exit_releases_it() {
    let directory = tempfile::tempdir().unwrap();
    let mut owner = blocked_login(directory.path());
    for arguments in [vec![], vec!["auth", "check"], vec!["auth", "logout"]] {
        let result = Command::new(env!("CARGO_BIN_EXE_migate"))
            .arg("--data-dir")
            .arg(directory.path())
            .args(arguments)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&result.stderr)
                .contains("Another MiGate process is using this data directory")
        );
    }
    // Even an ungraceful exit releases the OS lock; its file can remain in place.
    owner.child.kill().unwrap();
    owner.child.wait().unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_migate"))
        .arg("--data-dir")
        .arg(directory.path())
        .args(["auth", "logout"])
        .output()
        .unwrap();
    assert!(result.status.success());
    assert!(directory.path().join("instance.lock").is_file());
}

#[test]
fn log_filter_controls_diagnostics_without_changing_command_output() {
    let directory = tempfile::tempdir().unwrap();
    for filter in ["off", "info"] {
        let result = Command::new(env!("CARGO_BIN_EXE_migate"))
            .env("RUST_LOG", filter)
            .arg("--data-dir")
            .arg(directory.path())
            .args(["auth", "logout"])
            .output()
            .unwrap();
        assert!(result.status.success());
        assert_eq!(result.stdout, b"Xiaomi credentials removed.\n");
        let stderr = String::from_utf8(result.stderr).unwrap();
        if filter == "off" {
            assert!(stderr.is_empty(), "{stderr}");
        } else {
            assert!(stderr.contains("Data directory:"), "{stderr}");
        }
    }
}

#[test]
fn production_without_credentials_keeps_its_management_sessions_available() {
    let directory = tempfile::tempdir().unwrap();
    let cli = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_migate"));
        command
            .env("RUST_LOG", "info")
            .arg("--data-dir")
            .arg(directory.path())
            .args(args);
        command
    };
    let mut bridge = TestProcess::spawn(&mut cli(&[]));
    bridge.send("help\nstatus\npairing\npairing open\n");
    let waiting = "Waiting for Xiaomi sign-in.";
    let stdout = bridge.wait_for_output_matching(Stream::Stdout, waiting, TIMEOUT, |output| {
        output.matches(waiting).count() == 4
    });
    assert!(stdout.contains("auth login"), "{stdout}");
    assert!(stdout.contains("pairing [open]"), "{stdout}");

    for (words, success) in [
        (&["status", "old-outlet"][..], true),
        (&["list"][..], false),
        (&["pairing", "open"][..], false),
    ] {
        let result = cli(words).output().unwrap();
        let stdout = String::from_utf8(result.stdout).unwrap();
        assert_eq!(result.status.success(), success, "{words:?}: {stdout}");
        assert!(stdout.contains(waiting), "{words:?}: {stdout}");
        assert!(!stdout.contains("Manual pairing code"), "{stdout}");
    }

    let mut attached = TestProcess::spawn(&mut cli(&["attach"]));
    attached.send("pairing\npairing open\nstatus\n");
    attached.wait_for_output_matching(Stream::Stdout, waiting, TIMEOUT, |output| {
        output.matches(waiting).count() == 3
    });
    attached.interrupt();

    bridge.close_input();
    bridge.wait_for_output(
        Stream::Stderr,
        "Terminal input ended; bridge is still running",
    );
    assert!(cli(&["status"]).output().unwrap().status.success());
    let (_, stderr) = bridge.stop("-TERM");
    assert!(!stderr.contains("Gateway: discovering hub"), "{stderr}");
    assert!(!stderr.contains("Matter UDP listening"), "{stderr}");
    assert!(!directory.path().join("migate.sock").exists());
}

#[test]
fn bridge_retains_corrupt_credentials_until_online_logout() {
    let directory = tempfile::tempdir_in("/tmp").unwrap();
    let store = migate::storage::Store::open(directory.path()).unwrap();
    let identity = store.load_identity().unwrap();
    store.matter().put(7, b"paired").unwrap();
    open_database(store.path())
        .batch_execute("INSERT INTO xiaomi_account (id, uid, region) VALUES (1, 'uid', 'us')")
        .unwrap();
    drop(store);

    let cli = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_migate"));
        command.arg("--data-dir").arg(directory.path()).args(args);
        command
    };
    let mut bridge = TestProcess::spawn(&mut cli(&[]));
    bridge.send("status\n");
    bridge.wait_for_output(Stream::Stdout, "auth logout");
    for command in ["check", "login"] {
        let result = cli(&["auth", command]).output().unwrap();
        assert!(!result.status.success());
        assert!(
            String::from_utf8(result.stdout)
                .unwrap()
                .contains("auth logout")
        );
    }
    let (_, stderr) = bridge.stop("-TERM");
    assert!(!stderr.contains("Gateway: discovering hub"));
    assert!(!stderr.contains("Matter UDP listening"));
    let store = migate::storage::Store::open(directory.path()).unwrap();
    assert!(store.xiaomi().load().is_err());
    drop(store);

    let mut bridge = TestProcess::spawn(&mut cli(&[]));
    bridge.send("status\nauth logout\nstatus\n");
    bridge.wait_for_output(Stream::Stdout, "Waiting for Xiaomi sign-in.");
    bridge.stop("-TERM");
    let store = migate::storage::Store::open(directory.path()).unwrap();
    assert!(store.xiaomi().load().unwrap().is_none());
    assert_eq!(store.load_identity().unwrap(), identity);
    assert_eq!(store.matter().get(7).unwrap().unwrap(), b"paired");
}
