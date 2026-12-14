use super::*;
use crate::management::{Filter, RelayType, Target};

fn standard(request: Request) -> Action {
    Action::Request(Command {
        request,
        view: View::Standard,
    })
}

#[test]
fn binding_preserves_both_selectors() {
    let request = Request::Bind {
        target: Target {
            device: "Bedroom AC".into(),
            function: Some("air-conditioner:3".into()),
        },
        source: Target {
            device: "主卧 温度".into(),
            function: Some("temperature:3:7".into()),
        },
    };
    let encoded = serde_json::to_string(&request).unwrap();
    assert_eq!(request, serde_json::from_str(&encoded).unwrap());
    let expected = standard(request);
    assert_eq!(
        parse_shell([
            "sensor",
            "bind",
            "Bedroom AC",
            "air-conditioner:3",
            "--from",
            "主卧 温度",
            "temperature:3:7"
        ])
        .unwrap(),
        expected
    );
    for mode in [Mode::Interactive, Mode::Pipe] {
        assert_eq!(
            parse_line(
                r#"sensor bind "Bedroom AC" air-conditioner:3 --from 主卧\ 温度 temperature:3:7"#,
                mode
            )
            .unwrap(),
            expected
        );
    }
}

fn pipe(input: &str) -> Action {
    parse_line(input, Mode::Pipe).unwrap()
}

#[test]
fn entry_points_and_local_commands() {
    assert_eq!(parse_shell(Vec::<String>::new()).unwrap(), Action::Session);
    assert_eq!(parse_shell(["run"]).unwrap(), Action::Run);
    assert!(parse_line("run", Mode::Interactive).is_err());
    assert!(parse_line("run", Mode::Pipe).is_err());
    assert_eq!(pipe("   "), Action::Empty);
    for (line, result) in [
        ("history", Action::History),
        ("history clear", Action::ClearHistory),
        ("clear", Action::Clear),
        ("exit", Action::Exit),
    ] {
        assert_eq!(parse_line(line, Mode::Interactive).unwrap(), result);
        assert!(parse_line(line, Mode::Pipe).is_err());
        assert!(parse_shell(line.split_whitespace()).is_err());
    }
}

#[test]
fn display_options_change_only_the_local_view() {
    use serde_json::json;

    for (query, [short, long], view, expected) in [
        (
            "status",
            ["-v", "--verbose"],
            View::Verbose,
            json!({"operation":"status"}),
        ),
        (
            "show 0001",
            ["-v", "--verbose"],
            View::Verbose,
            json!({"operation":"show","device":"0001"}),
        ),
        (
            "list --issues 客厅 --type air-conditioner",
            ["-e", "--expand"],
            View::Expanded,
            json!({"operation":"list","filter":{"query":"客厅","kind":"air-conditioner","issues":true}}),
        ),
    ] {
        for (flag, expected_view) in [("", View::Standard), (short, view), (long, view)] {
            let input = format!("{query} {flag}");
            let action = parse_shell(input.split_whitespace()).unwrap();
            for mode in [Mode::Interactive, Mode::Pipe] {
                assert_eq!(parse_line(&input, mode).unwrap(), action, "{input}");
            }
            let Action::Request(command) = action else {
                panic!("{input}")
            };
            assert_eq!(command.view, expected_view, "{input}");
            assert_eq!(
                serde_json::to_value(&command.request).unwrap(),
                expected,
                "{input}"
            );
        }
    }
}

#[test]
fn actions() {
    for (line, request) in [
        (
            "on 'Bedroom Fan'",
            Request::SetPower {
                target: target("Bedroom Fan", None),
                on: true,
            },
        ),
        (
            r#"off "Room \"A\"" fan:3:4"#,
            Request::SetPower {
                target: target("Room \"A\"", Some("fan:3:4")),
                on: false,
            },
        ),
        (
            "relay map 开关 light",
            Request::MapRelay {
                target: target("开关", None),
                kind: RelayType::Light,
            },
        ),
        (
            "relay map 开关 light switch",
            Request::MapRelay {
                target: target("开关", Some("light")),
                kind: RelayType::Switch,
            },
        ),
        (
            "sensor bind 空调 --from 温度计",
            Request::Bind {
                target: target("空调", None),
                source: target("温度计", None),
            },
        ),
        (
            "sensor bind a b --from c",
            Request::Bind {
                target: target("a", Some("b")),
                source: target("c", None),
            },
        ),
        (
            "sensor bind a --from c d",
            Request::Bind {
                target: target("a", None),
                source: target("c", Some("d")),
            },
        ),
        (
            "sensor unbind a b",
            Request::Unbind {
                target: target("a", Some("b")),
            },
        ),
        ("auth login", Request::Login),
        ("auth check", Request::Check),
        ("auth logout", Request::Logout),
        ("pairing", Request::Pairing),
        ("pairing open", Request::OpenPairing),
    ] {
        assert_eq!(pipe(line), standard(request), "{line}");
    }
}

fn target(device: &str, function: Option<&str>) -> Target {
    Target {
        device: device.into(),
        function: function.map(String::from),
    }
}

#[test]
fn rejects_bad_syntax() {
    for line in [
        "auth",
        "auth reset",
        "switch",
        "watch",
        "pairing close",
        "status -e",
        "status -vv",
        "show",
        "show 0001 -e",
        "list -v",
        "list --type ac",
        "list --type Light",
        "on ''",
        "off a b c",
        "show 'room",
        "on foo\\",
        "relay map a",
        "relay map a outlet",
        "sensor bind --from a b c",
        "sensor bind a --from",
        "sensor bind a b c --from d",
        "sensor bind a --from b c d",
        "sensor bind a --from b --from c",
        "sensor bind a b",
        "help sensor nope",
    ] {
        assert!(parse_line(line, Mode::Pipe).is_err(), "{line}");
    }
    let error = parse_shell(["relay", "map", "a", "outlet"]).unwrap_err();
    assert!(error.contains("Usage: migate relay map"), "{error}");
    assert!(!error.contains("pairing"));
}

#[test]
fn help_and_version_are_local() {
    for flag in ["-V", "--version"] {
        let Action::Print(text) = parse_shell([flag]).unwrap() else {
            panic!()
        };
        assert!(text.contains(env!("CARGO_PKG_VERSION")));
    }
    for flag in ["help", "-h", "--help"] {
        let Action::Print(text) = parse_line(flag, Mode::Interactive).unwrap() else {
            panic!()
        };
        for group in [
            "Queries",
            "Control",
            "Configuration",
            "Authentication and pairing",
            "Session",
        ] {
            assert!(text.contains(group), "{text}");
        }
        assert!(!text.contains('\x1b'));
    }
    for args in [
        ["sensor", "bind", "-h"],
        ["sensor", "bind", "--help"],
        ["help", "sensor", "bind"],
    ] {
        let Action::Print(text) = parse_shell(args).unwrap() else {
            panic!()
        };
        assert!(
            text.contains("migate sensor bind <TARGET> [FUNCTION] --from <SENSOR> [FUNCTION]"),
            "{text}"
        );
        assert!(
            text.contains("temperature") && text.contains("Examples"),
            "{text}"
        );
    }
    let Action::Print(text) = pipe("on -h") else {
        panic!()
    };
    assert!(text.contains("wireless") && text.contains("load"));
}

#[test]
fn every_command_has_local_examples() {
    for mode in [Mode::Shell, Mode::Interactive, Mode::Pipe] {
        let mut root = command(mode);
        root.build();
        for cmd in root.get_subcommands().filter(|c| c.get_name() != "help") {
            for path in std::iter::once(cmd.get_name().to_string()).chain(
                cmd.get_subcommands()
                    .filter(|c| c.get_name() != "help")
                    .map(|c| format!("{} {}", cmd.get_name(), c.get_name())),
            ) {
                for input in [
                    format!("help {path}"),
                    format!("{path} -h"),
                    format!("{path} --help"),
                ] {
                    let result = if mode == Mode::Shell {
                        parse_shell(input.split_whitespace())
                    } else {
                        parse_line(&input, mode)
                    };
                    let Ok(Action::Print(text)) = result else {
                        panic!("{input}: {result:?}")
                    };
                    assert!(text.contains("Examples"), "{input}: {text}");
                    assert!(!text.contains('\x1b'));
                }
            }
        }
    }
}

#[test]
fn all_feature_types_are_accepted() {
    for kind in [
        "outlet",
        "relay",
        "light",
        "curtain",
        "fan",
        "air-conditioner",
        "heater",
        "temperature",
        "humidity",
        "co2",
        "illuminance",
        "contact",
        "motion",
        "occupancy",
    ] {
        assert_eq!(
            parse_shell(["list", "--type", kind]).unwrap(),
            standard(Request::List {
                filter: Filter {
                    kind: Some(kind.into()),
                    ..Default::default()
                },
            })
        );
    }
}

#[test]
fn syntax_output_is_plain_text() {
    let Action::Print(text) = pipe("help show") else {
        panic!()
    };
    assert!(text.contains("Usage: show"));
    let err = parse_shell(["help", "\x1b[2J"]).unwrap_err();
    assert!(!err.contains('\x1b'));
    assert!(err.contains("Usage: migate help"));
    assert!(parse_line("sensor bind a --from=b c", Mode::Pipe).is_err());
}
