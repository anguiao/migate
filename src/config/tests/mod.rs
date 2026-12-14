use super::*;

#[test]
fn matter_port_defaults_and_accepts_ephemeral_or_explicit_ports() {
    for (value, expected) in [
        (None, 5540),
        (Some("0"), 0),
        (Some("5541"), 5541),
        (Some("65535"), 65535),
    ] {
        assert_eq!(matter_port(value.map(OsString::from)).unwrap(), expected);
    }
}

#[test]
fn invalid_matter_ports_are_rejected() {
    use std::os::unix::ffi::OsStringExt;

    for value in [
        OsString::from(""),
        OsString::from("-1"),
        OsString::from("65536"),
        OsString::from("1.5"),
        OsString::from("port"),
        OsString::from_vec(vec![0xff]),
    ] {
        assert_eq!(
            matter_port(Some(value)).unwrap_err(),
            "MIGATE_MATTER_PORT must be an integer from 0 to 65535"
        );
    }
}

#[test]
fn data_directory_defaults_to_home_and_resolves_overrides_from_cwd() {
    let cwd = Path::new("/work");
    let home = PathBuf::from("/home/me");
    assert_eq!(
        data_dir(None, Some(home.clone()), cwd).unwrap(),
        home.join(".migate")
    );
    assert_eq!(
        data_dir(Some("env".into()), Some(home), cwd).unwrap(),
        cwd.join("env")
    );
    assert_eq!(
        data_dir(Some("/env".into()), None, cwd).unwrap(),
        Path::new("/env")
    );
}

#[test]
fn invalid_data_directory_reports_the_environment_variable() {
    for (value, home) in [
        (Some("".into()), Some("/home/me".into())),
        (None, None),
        (None, Some(PathBuf::new())),
    ] {
        let error = data_dir(value, home, Path::new("/work")).unwrap_err();
        assert!(error.contains("MIGATE_DATA_DIR"));
        assert!(!error.contains("--data-dir"));
        assert!(!error.contains("Usage:"));
    }
}

fn config(args: &[&str], env: Option<&str>, home: Option<&str>) -> Result<Config, ConfigError> {
    Config::parse(
        args.iter().map(OsString::from),
        env.map(OsString::from),
        None,
        home.map(OsString::from),
        Path::new("/work"),
    )
}

#[test]
fn cli_data_directory_takes_priority() {
    assert_eq!(
        config(&["--data-dir", "cli"], Some("env"), Some("/home/me"))
            .unwrap()
            .data_dir,
        Path::new("/work/cli")
    );
    assert_eq!(
        config(&["--data-dir", "/absolute"], Some(""), None)
            .unwrap()
            .data_dir,
        Path::new("/absolute")
    );
    assert_eq!(
        config(&["--data-dir", "cli", "auth", "check"], None, None)
            .unwrap()
            .command,
        Command::Auth(AuthCommand::Check)
    );
}

#[test]
fn commands_are_parsed_only_after_global_options() {
    assert_eq!(
        config(&[], None, Some("/home/me")).unwrap().command,
        Command::Bridge
    );
    for (name, command) in [
        ("login", AuthCommand::Login),
        ("check", AuthCommand::Check),
        ("logout", AuthCommand::Logout),
    ] {
        assert_eq!(
            config(&["auth", name], None, Some("/home/me"))
                .unwrap()
                .command,
            Command::Auth(command)
        );
    }
    for (words, expected) in [
        (vec!["attach"], Command::Attach),
        (
            vec!["status", "outlet"],
            Command::Online(vec!["status".into(), "outlet".into()]),
        ),
        (
            vec!["on", "panel", "relay:2"],
            Command::Online(vec!["on".into(), "panel".into(), "relay:2".into()]),
        ),
    ] {
        let mut prefixed = vec!["--data-dir", "cli"];
        prefixed.extend_from_slice(&words);
        for args in [words, prefixed] {
            assert_eq!(
                config(&args, None, Some("/home/me")).unwrap().command,
                expected
            );
        }
    }
}

#[test]
fn invalid_configuration_is_rejected() {
    for (args, reason) in [
        (vec!["--other"], "Invalid argument: --other"),
        (vec!["--data-dir"], "--data-dir requires a path"),
        (vec!["--data-dir", "--other"], "--data-dir requires a path"),
        (vec!["--data-dir", ""], "Data directory cannot be empty"),
        (vec!["--data-dir", "a", "extra"], "Invalid argument: extra"),
        (
            vec!["--data-dir", "a", "--data-dir", "b"],
            "Invalid argument: --data-dir",
        ),
        (vec!["auth"], "auth requires a command"),
        (vec!["auth", "other"], "Invalid auth command: other"),
        (vec!["auth", "check", "extra"], "Invalid argument: extra"),
        (
            vec!["auth", "check", "--data-dir", "late"],
            "Invalid argument: --data-dir",
        ),
        (
            vec!["--data-dir", "auth", "check"],
            "Invalid argument: check",
        ),
        (vec!["attach", "extra"], "Invalid argument: extra"),
        (
            vec!["status", "--data-dir", "late"],
            "--data-dir must precede the command",
        ),
    ] {
        let error = config(&args, Some("valid"), Some("/home/me")).unwrap_err();
        assert_eq!(error.to_string().lines().next(), Some(reason), "{args:?}");
    }
    use std::os::unix::ffi::OsStringExt;
    let error = Config::parse(
        [OsString::from("status"), OsString::from_vec(vec![0xff])],
        None,
        None,
        None,
        Path::new("/"),
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("Command arguments must be valid UTF-8")
    );
}
