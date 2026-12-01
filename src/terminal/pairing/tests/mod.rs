use super::*;
use rs_matter::utils::timers::Duration;

const MANUAL: &str = "34970112332";
const QR: &str = "MT:Y.K9042C00KA0648G00";

#[test]
fn opened_event_prints_the_window_codes_and_scannable_qr() {
    let (manual_code, qr_payload) = (MANUAL, QR);
    let event = PairingEvent::Opened {
        window_seconds: 900,
        manual_code: MANUAL.into(),
        qr_payload: QR.into(),
    };
    let expected_codes = format!("Manual pairing code: {manual_code}\n{qr_payload}\n");
    let mut output = Vec::new();
    crate::terminal::pairing::write_event(
        &mut output,
        event,
        Path::new("migate"),
        Path::new("/tmp/migate"),
    )
    .unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("Add MiGate in the Home app."), "{output}");
    assert!(output.contains("open for 15 minutes."), "{output}");
    assert!(output.contains(&expected_codes), "{output}");
    assert!(output.contains("\x1b[97;40m"), "{output}");
    assert!(output.ends_with("\x1b[0m"), "{output}");
}

#[test]
fn closed_and_expired_windows_point_to_the_current_session_and_shell_instance() {
    let executable = Path::new("/opt/Mi Gate/migate");
    let data_dir = Path::new("/tmp/second bridge");
    let mut expired = Vec::new();
    crate::terminal::pairing::write_event(
        &mut expired,
        PairingEvent::Expired,
        executable,
        data_dir,
    )
    .unwrap();
    let mut closed = Vec::new();
    crate::terminal::pairing::write_status(
        &mut closed,
        PairingStatus::Closed,
        executable,
        data_dir,
    )
    .unwrap();

    for (message, output) in [
        ("Pairing window expired.", expired),
        ("Pairing window is closed.", closed),
    ] {
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains(message), "{output}");
        assert!(output.contains("enter 'pairing open'"), "{output}");
        assert!(
            output.contains("'/opt/Mi Gate/migate' --data-dir '/tmp/second bridge' pairing open"),
            "{output}"
        );
    }
}

#[test]
fn the_shell_pairing_hint_preserves_the_exact_unix_instance_paths() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, process::Command};

    let executable = OsStr::from_bytes(b"/opt/mi\xffgate");
    let data_dir = OsStr::from_bytes(b"/tmp/bridge'\xfe$(printf changed)\\\x80\n\n");
    let mut output = Vec::new();
    crate::terminal::pairing::write_event(
        &mut output,
        PairingEvent::Expired,
        Path::new(executable),
        Path::new(data_dir),
    )
    .unwrap();
    let output = String::from_utf8(output).unwrap();
    let (_, shell_command) = output.split_once("From the shell, run\n  ").unwrap();

    let parsed = Command::new("/bin/sh")
        .args(["-c", &format!("printf '%s\\000' {shell_command}")])
        .output()
        .unwrap();
    assert!(
        parsed.status.success(),
        "{}",
        String::from_utf8_lossy(&parsed.stderr)
    );
    let words: Vec<_> = parsed.stdout.split(|byte| *byte == 0).collect();
    assert_eq!(
        words,
        [
            executable.as_bytes(),
            b"--data-dir",
            data_dir.as_bytes(),
            b"pairing",
            b"open",
            b""
        ]
    );
}

#[test]
fn status_output_uses_the_current_deadline_and_only_shows_codes_while_open() {
    let (manual_code, qr_payload) = (MANUAL.to_owned(), QR.to_owned());
    let expected_codes = format!("Manual pairing code: {manual_code}\n{qr_payload}\n");
    let mut output = Vec::new();
    write_status(
        &mut output,
        PairingStatus::Open {
            expires_at: Instant::now() + Duration::from_secs(65),
            manual_code,
            qr_payload,
        },
        Path::new("migate"),
        Path::new("/tmp/migate"),
    )
    .unwrap();
    let output = String::from_utf8(output).unwrap();
    let first_line = output.lines().next().unwrap();
    assert!(
        first_line.contains("The pairing window has 1m "),
        "{output}"
    );
    assert!(first_line.ends_with("s remaining."), "{output}");
    assert!(output.contains(&expected_codes), "{output}");

    let mut expired = Vec::new();
    write_status(
        &mut expired,
        PairingStatus::OpenWithAdministratorCode {
            expires_at: Instant::now(),
        },
        Path::new("migate"),
        Path::new("/tmp/migate"),
    )
    .unwrap();
    assert!(
        String::from_utf8(expired)
            .unwrap()
            .contains("0m 0s remaining.")
    );

    for (status, description) in [
        (PairingStatus::Paired, "MiGate is already paired."),
        (PairingStatus::Closed, "Pairing window is closed."),
        (
            PairingStatus::OpenWithAdministratorCode {
                expires_at: Instant::now() + Duration::from_secs(65),
            },
            "s remaining. Use the code from the Matter administrator.",
        ),
    ] {
        let mut output = Vec::new();
        write_status(
            &mut output,
            status,
            Path::new("migate"),
            Path::new("/tmp/migate"),
        )
        .unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains(description), "{output}");
        assert!(!output.contains("Manual pairing code"), "{output}");
        assert!(!output.contains("MT:"), "{output}");
    }
}
