mod support;
use diesel::{connection::SimpleConnection, prelude::*, sql_query, sql_types::BigInt};
use support::{
    cli::{cli, execute, preparing_bridge, start},
    database::open_database,
};

#[test]
fn help_and_version_are_local_even_with_invalid_service_port() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("unused");
    for (args, expected) in [
        (&["help", "sensor", "bind"][..], "--from"),
        (&["sensor", "bind", "--help"], "--from"),
        (&["run", "--help"], "run"),
        (&["-h"], "status"),
        (&["--version"], env!("CARGO_PKG_VERSION")),
    ] {
        for (key, value) in [("MIGATE_MATTER_PORT", "invalid"), ("MIGATE_DATA_DIR", "")] {
            let (status, out, err) = execute(
                cli(&data, args)
                    .current_dir(root.path())
                    .env("HOME", root.path())
                    .env(key, value),
                "",
            );
            assert!(
                status.success() && out.contains(expected),
                "{args:?} {key}={value} {out}{err}"
            );
            assert!(err.is_empty(), "{err}");
        }
        assert!(root.path().read_dir().unwrap().next().is_none());
    }
}

#[test]
fn syntax_errors_and_piped_help_do_not_need_a_service() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("absent");
    for args in [
        &["show"][..],
        &["status", "bad"],
        &["list", "--unknown"],
        &["attach"],
        &["--data-dir", "other"],
    ] {
        let (status, out, err) = execute(&mut cli(&data, args), "");
        assert!(!status.success() && out.is_empty(), "{args:?} {out}");
        assert!(
            err.contains("Usage:") && !err.contains("not running"),
            "{args:?} {err}"
        );
    }
    let (status, out, err) = execute(&mut cli(&data, &[]), "help sensor bind\n\non\nstatus\n");
    assert!(!status.success() && out.contains("--from"), "{out}{err}");
    assert!(err.contains("line 3:") && err.contains("Usage:"), "{err}");
    assert!(!data.exists());
}

#[test]
fn default_home_and_override_select_independent_bridges() {
    let home = tempfile::tempdir().unwrap();
    let default = home.path().join(".migate");
    let custom = home.path().join("custom");
    let from_home = |args: &[&str]| {
        let mut command = cli(&custom, args);
        command
            .env_remove("MIGATE_DATA_DIR")
            .env("HOME", home.path());
        command
    };
    let first = start(
        &default,
        from_home(&["run"]).env("MIGATE_MATTER_PORT", "5143"),
    );
    let second = start(
        &custom,
        cli(&custom, &["run"]).env("MIGATE_MATTER_PORT", "5144"),
    );
    for (mut command, path, port) in [
        (from_home(&["status"]), &default, "5143"),
        (cli(&custom, &["status"]), &custom, "5144"),
    ] {
        let (status, out, err) = execute(command.env("MIGATE_MATTER_PORT", "invalid"), "");
        assert!(status.success() && err.is_empty(), "{err}");
        assert!(
            out.contains(path.to_str().unwrap()) && out.contains(port),
            "{out}"
        );
    }
    first.interrupt();
    assert!(!execute(&mut from_home(&["status"]), "").0.success());
    assert!(execute(&mut cli(&custom, &["status"]), "").0.success());
    second.stop("-TERM");
}

#[test]
fn invalid_service_settings_do_not_start_a_bridge() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("unused");
    let (status, _, err) = execute(
        cli(&data, &["run"]).env("MIGATE_MATTER_PORT", "invalid"),
        "",
    );
    assert!(
        !status.success() && err.contains("MIGATE_MATTER_PORT"),
        "{err}"
    );
    for args in [&["run"][..], &["status"]] {
        let (status, _, err) = execute(
            cli(&data, args)
                .current_dir(root.path())
                .env("MIGATE_DATA_DIR", ""),
            "",
        );
        assert!(
            !status.success() && err.to_lowercase().contains("empty"),
            "{err}"
        );
    }
    assert!(root.path().read_dir().unwrap().next().is_none());
}

#[test]
fn run_ignores_stdin_and_eof_and_only_writes_service_logs() {
    let dir = tempfile::tempdir().unwrap();
    for filter in ["info", "off"] {
        let mut bridge = start(
            dir.path(),
            cli(dir.path(), &["run"]).env("RUST_LOG", filter),
        );
        bridge.send("help\nstatus\nauth logout\nexit\n");
        bridge.close_input();
        let (status, out, err) = execute(&mut cli(dir.path(), &["status"]), "");
        assert!(
            status.success() && out.contains("migate auth login") && err.is_empty(),
            "{out}{err}"
        );
        let (output, log) = bridge.stop("-TERM");
        assert!(output.is_empty(), "{output}");
        if filter == "off" {
            assert!(log.is_empty(), "{log}");
        } else {
            assert!(log.contains(dir.path().to_str().unwrap()), "{log}");
        }
        assert!(
            !log.contains("migate>") && !log.contains("Manual pairing code"),
            "{log}"
        );
        assert!(!dir.path().join("migate.sock").exists());
    }
}

#[test]
fn service_logs_and_status_omit_stored_secrets_and_pairing_material() {
    let dir = tempfile::tempdir().unwrap();
    let (bridge, _proxy) = preparing_bridge(dir.path());
    let (status, out, err) = execute(&mut cli(dir.path(), &["status", "-v"]), "");
    assert!(
        status.success() && out.contains("Waiting for home confirmation"),
        "{out}{err}"
    );
    let (stdout, log) = bridge.stop("-TERM");
    assert!(stdout.is_empty());
    for secret in [
        "cuser-secret",
        "pass-secret",
        "service-secret",
        "access-secret",
        "refresh-secret",
        "Manual pairing code",
        "MT:",
    ] {
        assert!(!format!("{out}{err}{log}").contains(secret));
    }
}

#[test]
fn failed_identity_load_leaves_no_listener_and_releases_the_lock() {
    let directory = tempfile::tempdir().unwrap();
    let store = migate::storage::Store::open(directory.path()).unwrap();
    open_database(store.path())
        .batch_execute("DELETE FROM identity")
        .unwrap();
    drop(store);
    let (status, _, err) = execute(&mut cli(directory.path(), &["run"]), "");
    assert!(!status.success() && err.contains("identity"), "{err}");
    assert!(!directory.path().join("migate.sock").exists());
    migate::storage::InstanceLock::acquire(directory.path()).unwrap();
}

#[test]
fn only_online_logout_clears_corrupt_credentials_and_retains_pairing() {
    #[derive(QueryableByName)]
    struct Waiting {
        #[diesel(sql_type = BigInt)]
        waiting_for_home: i64,
    }
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let store = migate::storage::Store::open(dir).unwrap();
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

    let bridge = start(dir, &mut cli(dir, &["run"]));
    let (status, out, err) = execute(&mut cli(dir, &["status"]), "");
    assert!(
        status.success()
            && out.contains("corrupt")
            && out.contains("migate auth logout")
            && out.contains("Not listening"),
        "{out}{err}"
    );
    for command in ["login", "check"] {
        let (status, out, err) = execute(&mut cli(dir, &["auth", command]), "");
        assert!(
            !status.success() && out.is_empty() && err.contains("migate auth logout"),
            "{out}{err}"
        );
    }
    let (_, log) = bridge.stop("-TERM");
    assert!(!log.contains("broken-key") && !log.contains("broken-certificate"));
    assert!(!execute(&mut cli(dir, &["auth", "logout"]), "").0.success());
    let store = migate::storage::Store::open(dir).unwrap();
    assert!(store.xiaomi().load().is_err());
    drop(store);

    let bridge = start(dir, &mut cli(dir, &["run"]));
    let (status, out, err) = execute(&mut cli(dir, &[]), "status\nauth logout\nstatus\n");
    assert!(
        status.success() && out.contains("Signed out") && out.contains("Waiting for login"),
        "{out}{err}"
    );
    bridge.stop("-TERM");
    let store = migate::storage::Store::open(dir).unwrap();
    assert!(store.xiaomi().load().unwrap().is_none());
    assert_eq!(store.load_identity().unwrap(), identity);
    assert_eq!(store.matter().get(7).unwrap().unwrap(), b"paired");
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
}
