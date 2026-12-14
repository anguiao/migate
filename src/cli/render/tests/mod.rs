use super::*;
use crate::app::catalog::{
    Counts, Device, DeviceList, FunctionInfo, State, Status as Availability,
};
use crate::management::{
    Filter,
    bridge::{LoginChallenge, Pairing, Phase, Status, Window},
    device::DeviceResult,
};

fn terminal() -> Terminal {
    Terminal {
        width: 100,
        height: 24,
        color: true,
        mode: Mode::Shell,
    }
}
fn lamp(name: &str) -> Device {
    Device {
        did: "12345".into(),
        name: name.into(),
        published: true,
        unsupported: false,
        issues: vec![],
        status: Availability::Available,
        functions: vec![FunctionInfo {
            id: "light:2".into(),
            name: "照明".into(),
            kind: "light".into(),
            on_off: true,
            hidden: None,
            state: State::Light {
                power: Some(true),
                brightness_percent: Some(80.),
                temperature_kelvin: Some(4000),
                rgb: None,
                mode: Some("temperature".into()),
                supports_temperature: true,
                supports_rgb: false,
            },
        }],
    }
}
#[test]
fn list_aligns_by_cells_and_reflows_full_fields() {
    use unicode_width::UnicodeWidthStr;
    let mut t = terminal();
    let list = DeviceResult::List(DeviceList {
        devices: vec![
            lamp("客厅"),
            Device {
                did: "23456".into(),
                ..lamp("Room")
            },
        ],
        counts: Counts {
            total: 2,
            available: 2,
            ..Default::default()
        },
    });
    let render = |t: &Terminal, expand| {
        t.device(
            &Request::List {
                filter: Filter::default(),
                expand,
            },
            &list,
        )
    };
    assert!(render(&t, false).contains("\x1b[32mAvailable"));
    t.mode = Mode::Pipe;
    let plain = render(&t, false);
    assert!(!plain.contains('\x1b'));
    let cells = plain
        .lines()
        .filter_map(|s| s.split_once("Available").map(|(prefix, _)| prefix.width()))
        .collect::<Vec<_>>();
    assert_eq!(cells.len(), 2);
    assert_eq!(cells[0], cells[1]);
    assert!(plain.ends_with("2 devices · 2 available"));
    assert!(!plain.contains("4000 K"));
    t.width = 22;
    let expanded = render(&t, true);
    assert!(expanded.contains("\n  light:2"));
    assert!(expanded.contains("照明"));
    assert!(expanded.contains("On · 80% · 4000 K"));
}
#[test]
fn plain_text_escapes_external_control_characters() {
    let t = Terminal {
        color: false,
        ..terminal()
    };
    let output = t.error("broken\x1b[2J\r\n\u{9b}灯");
    assert!(!output.chars().any(char::is_control));
    assert!(output.contains("\\r\\n"));
}
#[test]
fn credentials_and_qrs_are_request_local() {
    let t = Terminal {
        mode: Mode::Pipe,
        ..terminal()
    };
    let login = t.login(&LoginChallenge {
        url: "https://example.org/scan".into(),
        remaining_seconds: 60,
    });
    let window = Window::Basic {
        remaining_seconds: 45,
    };
    let pairing = t.pairing(&Pairing {
        window,
        manual_code: Some("37519990001".into()),
        qr_payload: Some("MT:TEST".into()),
    });
    let status = Status {
        version: "1".into(),
        uptime_seconds: 12,
        data_dir: "/test".into(),
        configured_port: 5540,
        listening_port: Some(5540),
        phase: Phase::Running,
        pairing: Some(window),
        auth: None,
        active_auth: None,
        adapter: None,
        configuration: None,
        counts: Some(Counts::default()),
        issues: vec![],
    };
    assert!(login.contains("https://example.org/scan"));
    assert!(pairing.contains("37519990001"));
    for text in [&login, &pairing] {
        assert!(text.contains('█'));
        assert!(!text.contains('\x1b'));
    }
    for text in [t.status(&status, true), t.welcome(&status)] {
        assert!(text.contains("MiGate"));
        for secret in ["37519990001", "MT:TEST", "/scan", "█"] {
            assert!(!text.contains(secret));
        }
    }
}

mod bridge;
mod device;
mod list;
