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
