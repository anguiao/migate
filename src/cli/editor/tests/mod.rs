use super::*;
use crate::app::catalog::{Candidate, Operation, State};
use crate::management::Target;

#[test]
fn shared_history_serializes_trims_and_forgets() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history");
    let a = Editor::new(path.clone(), false);
    let b = Editor::new(path.clone(), false);
    std::fs::write(
        &path,
        (0..1000).map(|i| format!("show {i}\n")).collect::<String>(),
    )
    .unwrap();
    for cmd in [
        "status",
        "status",
        "  ",
        " history ",
        "history  clear",
        "exit",
    ] {
        a.record(cmd).unwrap();
    }
    let lines = b.history().unwrap();
    assert_eq!(lines.len(), 1000);
    assert_eq!(lines[0], "show 1");
    assert_eq!(lines[999], "status");
    b.clear_history().unwrap();
    a.record("list").unwrap();
    drop(a);
    assert_eq!(b.history().unwrap(), ["list"]);
}

#[test]
fn completion_uses_clap_context() {
    for (input, expected) in [
        ("help sensor b", "bind"),
        ("list --type hum", "humidity"),
        ("list --type=hum", "--type=humidity"),
        ("show 12 --v", "--verbose"),
        ("relay map 开关 左 l", "light"),
        ("sensor bind 空调 --f", "--from"),
    ] {
        let menu = complete(input, input.len(), &mut |_, _, _| panic!()).unwrap();
        assert_eq!(menu.rows.len(), 1, "{input}");
        assert_eq!(menu.rows[0].insert, expected);
    }
}

#[test]
fn quoted_sensor_completion_replaces_full_token_and_preserves_suffix() {
    let input = r#"sensor bind "主卧 AC" air:2 --from 室\ 温 "温度""#;
    let menu = complete(
        input,
        input.find("度").unwrap(),
        &mut |op, device, target| {
            assert_eq!(op, Some(Operation::SensorSource));
            assert_eq!(device.as_deref(), Some("室 温"));
            assert_eq!(
                target,
                Some(Target {
                    device: "主卧 AC".into(),
                    function: Some("air:2".into())
                })
            );
            Ok(vec![Candidate {
                id: "temp:2".into(),
                name: "温度\x1b".into(),
                insert: "temp:2".into(),
                kinds: vec![],
                state: Some(State::Measurement {
                    value: Some(23.),
                    unit: "°C".into(),
                    last_known: false,
                }),
            }])
        },
    )
    .unwrap();
    assert!(!menu.rows[0].name.contains('\x1b'));
    assert!(menu.rows[0].detail.contains("23"));
    let mut buffer = reedline::LineBuffer::new();
    buffer.set_buffer(input.to_string());
    menu.accept(&mut buffer);
    assert!(buffer.get_buffer().trim_end().ends_with(" temp:2"));
}

#[test]
fn completion_quotes_names_and_uses_provider_disambiguation() {
    for name in ["Bedroom Fan", r#"门 "左"\室"#, "A'B", "厨房"] {
        let mut line = reedline::LineBuffer::new();
        line.set_buffer("show ".into());
        let mut provider =
            |op: Option<Operation>, device: Option<String>, target: Option<Target>| {
                assert_eq!((op, device, target), (None, None, None));
                Ok(vec![Candidate {
                    id: "42".into(),
                    name: name.into(),
                    insert: name.into(),
                    kinds: vec!["fan".into()],
                    state: None,
                }])
            };
        let menu = complete(line.get_buffer(), line.len(), &mut provider).unwrap();
        menu.accept(&mut line);
        assert_eq!(
            crate::cli::words::split(line.get_buffer()).unwrap(),
            ["show", name]
        );
    }
}

#[test]
fn simultaneous_writers_keep_each_entry_once() {
    let dir = tempfile::tempdir().unwrap();
    let editor = Editor::new(dir.path().join("history"), false);
    std::thread::scope(|scope| {
        for i in 0..4 {
            let editor = &editor;
            scope.spawn(move || {
                for j in 0..20 {
                    editor.record(&format!("show {i}-{j}")).unwrap();
                }
            });
        }
    });
    let mut entries = editor.history().unwrap();
    entries.sort();
    entries.dedup();
    assert_eq!(entries.len(), 80);
}

#[test]
fn function_completion_uses_stable_id_and_state() {
    let line = "on 浴霸 fan:";
    let menu = complete(line, line.len(), &mut |op, device, target| {
        assert_eq!(op, Some(Operation::Power));
        assert_eq!(device.as_deref(), Some("浴霸"));
        assert_eq!(target, None);
        Ok(vec![Candidate {
            id: "fan:3:2".into(),
            name: "吹风".into(),
            insert: "fan:3:2".into(),
            kinds: vec!["fan".into()],
            state: Some(State::Fan {
                power: Some(true),
                speed: None,
            }),
        }])
    })
    .unwrap();
    assert_eq!(menu.rows[0].insert, "fan:3:2");
    assert_eq!(menu.rows[0].detail, "On");
}

#[test]
fn completion_escapes_terminal_controls_and_inserts_id() {
    for ch in ('\u{2028}'..='\u{202e}').chain('\u{2066}'..='\u{2069}') {
        let name = format!("厨房{ch}灯");
        let menu = complete("show ", 5, &mut |_, _, _| {
            Ok(vec![
                Candidate {
                    id: "42".into(),
                    name: name.clone(),
                    insert: name.clone(),
                    kinds: vec![format!("light{ch}")],
                    state: None,
                },
                Candidate {
                    id: format!("12{ch}"),
                    name: "客厅".into(),
                    insert: "客厅".into(),
                    kinds: vec![],
                    state: None,
                },
            ])
        })
        .unwrap();
        let escaped = ch.escape_default();
        assert_eq!(menu.rows[0].name, format!("厨房{escaped}灯"));
        assert_eq!(menu.rows[0].detail, format!("light{escaped}"));
        assert_eq!(menu.rows[0].insert, "42");
        assert_eq!(menu.rows[1].id, format!("12{escaped}"));
        assert_eq!(menu.rows[1].insert, "客厅");
    }
}
