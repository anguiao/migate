use super::*;
use crate::{
    app::catalog::Issue,
    management::bridge::{AuthFailure, Configuration, DeviceIssues, PairingFailure},
};

#[test]
fn short_screen_keeps_global_failures_and_totals_before_issues() {
    let issues = (0..12)
        .map(|i| DeviceIssues {
            did: i.to_string(),
            name: format!("灯{i}"),
            reasons: vec![Issue::Read("timeout".into())],
        })
        .collect();
    let status = Status {
        version: "2".into(),
        uptime_seconds: 4000,
        data_dir: "/tmp/test".into(),
        configured_port: 5577,
        listening_port: Some(5577),
        phase: Phase::Running,
        pairing: Some(Window::Paired),
        auth: None,
        active_auth: None,
        adapter: None,
        configuration: Some(Configuration {
            root_version: 20,
            pending: true,
            failure: Some("configuration failed".into()),
        }),
        counts: Some(Counts {
            total: 12,
            available: 12,
            issues: 12,
            ..Counts::default()
        }),
        issues,
    };
    let mut t = Terminal {
        height: 15,
        color: false,
        ..terminal()
    };
    let short = t.status(&status, false);
    assert!(short.contains("configuration failed"));
    assert!(short.contains("12 total"));
    assert!(short.contains("migate list --issues"));
    assert!(!short.contains("灯11"));
    assert!(short.lines().count() <= 15);
    t.height = 0;
    let full = t.status(&status, true);
    assert!(full.contains("灯11"));
    assert!(full.contains("Pending changes"));
    assert!(!full.contains("list --issues"));
}
#[test]
fn waiting_and_auth_errors_give_mode_specific_help() {
    let mut t = terminal();
    assert!(
        t.auth_error(&AuthFailure::CorruptCredentials)
            .contains("migate auth logout")
    );
    t.mode = Mode::Interactive;
    let waiting = t.pairing_error(&PairingFailure::Waiting(Phase::WaitingForLogin));
    assert!(waiting.contains("Run auth login"));
    assert!(!waiting.contains("migate auth login"));
    assert!(
        t.pairing(&Pairing {
            window: Window::Closed,
            manual_code: None,
            qr_payload: None
        })
        .contains("Run pairing open")
    );
}

#[test]
fn logout_retains_pairing_and_points_to_login() {
    let msg = terminal().auth(&crate::management::bridge::AuthOutcome::LoggedOut);
    assert!(msg.contains("pairing retained"));
    assert!(msg.contains("migate auth login"));
}
