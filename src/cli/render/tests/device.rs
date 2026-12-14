use super::*;
use crate::{
    app::{
        App,
        catalog::{Catalog, Operation},
    },
    management::{Target, device::execute},
    storage::{Store, tests::fixtures},
    xiaomi::{adapter::tests::app_source::AppSource, capability::tests::source::SourceFixture},
};
use futures_lite::future::block_on;

#[test]
fn unsupported_device_stays_visible_without_an_error_color() {
    let device = Device {
        did: "42".into(),
        name: "客厅网关".into(),
        status: Availability::NotPublished,
        unsupported: true,
        published: false,
        issues: vec![],
        functions: vec![],
    };
    let list = DeviceList {
        devices: vec![device.clone()],
        counts: Counts {
            total: 1,
            not_published: 1,
            ..Counts::default()
        },
    };
    let details = crate::management::device::Details {
        device,
        model: Some("lumi.gateway.mgl03".into()),
        instance_type: None,
        root_version: 1,
        identity: None,
        recognition: None,
        battery: None,
        battery_binding: None,
        battery_service_missing: false,
        refresh_trigger: None,
        functions: vec![],
        communication: None,
        group: None,
        memberships: vec![],
        configurable: false,
    };
    for expanded in [false, true] {
        let t = terminal();
        for text in [t.list(&list, expanded), t.show(&details, expanded)] {
            assert!(text.contains("客厅网关") && text.contains("42"), "{text}");
            assert!(text.contains("Not published"), "{text}");
            assert!(text.contains("Unsupported MIoT device type"), "{text}");
            assert!(!text.contains("\x1b[31m"), "{text}");
        }
    }
}

#[test]
fn relay_publication_distinguishes_parent_and_channel_endpoints() {
    use crate::device::RelayMode;

    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let mut config = fixtures::planned(
        &store,
        vec![SourceFixture::new(
            "panel",
            "zimi.switch.dhkg02",
            serde_json::from_str(include_str!(
                "../../../../tests/fixtures/miot/zimi-dhkg02-v2.json"
            ))
            .unwrap(),
        )],
    );
    config.relay_channels[0].mode = Some(RelayMode::Wired);
    config.relay_channels[1].mode = Some(RelayMode::Wireless);
    fixtures::save(&store, &config);
    let source = AppSource::new(&store, None);
    source.confirm_all();
    let app = App::open(source.handle.clone(), store);
    for verbose in [false, true] {
        let request = Request::Show {
            device: "panel".into(),
            verbose,
        };
        let details = block_on(execute(&app, &request)).unwrap();
        let text = terminal().device(&request, &details);
        assert!(text.contains("Relay endpoints published 1/2"), "{text}");
        assert_eq!(text.contains("Parent identity"), verbose);
        if verbose {
            assert_eq!(text.matches("Relay identity").count(), 2, "{text}");
            assert_eq!(text.matches("Endpoint").count(), 3, "{text}");
            for channel in &config.relay_channels {
                assert!(
                    text.contains(&format!("Endpoint {} ·", channel.endpoint)),
                    "{text}"
                );
            }
        }
    }
}

fn sensor_app(model: &str, description: &str) -> (tempfile::TempDir, AppSource, App) {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    fixtures::planned(
        &store,
        vec![SourceFixture::new(
            "sensor",
            model,
            serde_json::from_str(description).unwrap(),
        )],
    );
    let source = AppSource::new(&store, None);
    source.confirm_all();
    let app = App::open(source.handle.clone(), store);
    (directory, source, app)
}

fn contact_app() -> (tempfile::TempDir, AppSource, App) {
    sensor_app(
        "isa.magnet.dw2hl",
        include_str!("../../../../tests/fixtures/miot/isa-dw2hl-v1.json"),
    )
}

#[test]
fn absent_optional_battery_service_is_only_reported_in_verbose_details() {
    let (_directory, _source, app) = sensor_app(
        "lumi.sensor_ht.gl02",
        include_str!("../../../../tests/fixtures/miot/lumi-gl02-v1.json"),
    );
    app.current().entries[0]
        .physical
        .set_availability(crate::device::Availability::Available);
    let catalog = Catalog::new(&app);
    // The offline fixture still has a real notification sync problem.
    let affected = catalog.list(None, None, true);
    assert_eq!(affected.counts.issues, 1);
    assert!(matches!(
        affected.devices[0].issues.as_slice(),
        [crate::app::catalog::Issue::Sync(_)]
    ));
    for verbose in [false, true] {
        let request = Request::Show {
            device: "sensor".into(),
            verbose,
        };
        let data = block_on(execute(&app, &request)).unwrap();
        let text = terminal().device(&request, &data);
        assert_eq!(text.contains("No battery service"), verbose, "{text}");
        assert!(!text.contains("Battery problem"), "{text}");
    }
}

#[test]
fn retained_contact_and_battery_values_are_marked_only_after_disconnect() {
    use crate::device::{Availability, StateInput};

    let (_directory, _source, app) = contact_app();
    let current = app.current();
    let physical = &current.entries[0].physical;
    let contact = physical.function("contact:2:2").unwrap();
    let t = Terminal {
        color: false,
        ..terminal()
    };
    let check = |expected: &str, battery: &str, stale: bool| {
        let list = Catalog::new(&app).list(None, None, false);
        let expanded = t.list(&list, true);
        assert!(expanded.contains(expected), "{expanded}");
        assert_eq!(expanded.contains("(last known)"), stale, "{expanded}");
        for verbose in [false, true] {
            let request = Request::Show {
                device: "sensor".into(),
                verbose,
            };
            let data = block_on(execute(&app, &request)).unwrap();
            let text = t.device(&request, &data);
            assert!(text.contains(expected), "{text}");
            assert!(text.contains(battery), "{text}");
            assert_eq!(text.contains("(last known)"), stale, "{text}");
        }
    };
    physical.set_availability(Availability::Unavailable("disconnected".into()));
    check("Unknown", "Unknown", false);
    physical.set_availability(Availability::Available);
    contact
        .observe_state(
            Some(true),
            StateInput::Property(serde_json::json!(false)),
            Some(501),
            502,
        )
        .unwrap();
    physical.observe_battery(72.0, Some(501), 502).unwrap();
    check("Open", "72%", false);
    physical.set_availability(Availability::Unavailable("disconnected".into()));
    check("Open (last known)", "72% (last known)", true);
}

#[test]
fn recognition_issues_identify_the_affected_function_once_in_each_view() {
    let (_directory, _source, app) = contact_app();
    let request = Request::Show {
        device: "sensor".into(),
        verbose: false,
    };
    let details = block_on(execute(&app, &request)).unwrap();
    let list = Catalog::new(&app).list(None, None, true);
    let t = terminal();
    for text in [
        t.list(&list, false),
        t.list(&list, true),
        t.device(&request, &details),
        t.device(
            &Request::Show {
                device: "sensor".into(),
                verbose: true,
            },
            &details,
        ),
    ] {
        assert_eq!(
            text.matches("illuminance:2:1 · invalid MIoT description: unit")
                .count(),
            1,
            "{text}"
        );
    }
}

#[test]
fn stale_sensor_measurement_and_diagnostics_use_the_same_snapshot() {
    let (_directory, _source, app) = sensor_app(
        "miaomiaoce.sensor_ht.t6",
        include_str!("../../../../tests/fixtures/miot/miaomiaoce-t6-v1.json"),
    );
    let sensor = Catalog::new(&app)
        .select("sensor", None, Operation::SensorSource)
        .unwrap()
        .function;
    sensor.set_temperature_source_available(true);
    sensor.observe_measurement(23.5, Some(501), 502).unwrap();
    sensor.set_temperature_source_available(false);
    let request = |verbose| Request::Show {
        device: "sensor".into(),
        verbose,
    };
    let data = block_on(execute(&app, &request(false))).unwrap();
    let t = Terminal {
        mode: Mode::Interactive,
        color: false,
        ..terminal()
    };
    let brief = t.device(&request(false), &data);
    let full = t.device(&request(true), &data);
    for report in [&brief, &full] {
        assert!(report.contains("23.5 °C (last known)"), "{report}");
        assert!(report.contains("miaomiaoce.sensor_ht.t6"));
        assert!(
            report.contains("last observation source Unknown"),
            "{report}"
        );
        assert!(!report.contains('\x1b'));
    }
    assert!(brief.contains("run show sensor -v"));
    for field in ["Core", "Bindings", "Root version", "1970-01-01T00:08:21Z"] {
        assert!(!brief.contains(field));
        assert!(full.contains(field), "{full}");
    }
}

#[test]
fn unknown_result_uses_binding_target_and_quotes_names() {
    let req = Request::Bind {
        target: Target {
            device: "Bedroom AC".into(),
            function: None,
        },
        source: Target {
            device: "sensor".into(),
            function: None,
        },
    };
    let t = terminal();
    assert!(t.unknown(&req).contains("migate show 'Bedroom AC'"));
    assert!(!t.unknown(&req).contains("sensor"));
    assert!(t.unknown(&Request::Login).contains("migate auth check"));
    assert!(t.unknown(&Request::OpenPairing).contains("migate pairing"));
}

#[test]
fn selection_and_catalog_escape_names_without_altering_insert_identity() {
    use crate::app::catalog::Candidate;
    let t = Terminal {
        mode: Mode::Pipe,
        ..terminal()
    };
    let name = "卧室\x1b[2J\nFake";
    let result = DeviceResult::List(DeviceList {
        devices: vec![lamp(name)],
        counts: Counts {
            total: 1,
            available: 1,
            ..Default::default()
        },
    });
    let row = t.device(
        &Request::List {
            filter: Filter::default(),
            expand: false,
        },
        &result,
    );
    let options = ["12345", "67890"].map(|id| Candidate {
        id: id.into(),
        name: name.into(),
        insert: id.into(),
        kinds: vec!["light".into()],
        state: None,
    });
    let message = t.device_error(&DeviceError::Selection(SelectionError::AmbiguousDevice(
        options.into(),
    )));
    for text in [row, message] {
        assert!(text.contains("12345"));
        assert!(text.contains("卧室\\u{1b}[2J\\nFake"));
        assert!(!text.contains('\x1b'));
    }
}

#[test]
fn command_steps_distinguish_actual_route_and_uncertain_receipts() {
    use crate::{
        management::device::{Channel, CommandRecord, Intent},
        xiaomi::{
            adapter::{CommandStep, PathKind, StepReceipt},
            capability::PropertyBinding,
        },
    };
    let t = Terminal {
        color: false,
        ..terminal()
    };
    let binding = PropertyBinding { siid: 2, piid: 1 };
    let channel = Channel {
        channel: "relay:2".into(),
        light_actions: None,
        inflight: None,
        last: Some(CommandRecord {
            id: 41,
            binding,
            target: Intent::Power(true),
            actual_path: Some(PathKind::Direct),
            properties: vec![(binding, serde_json::Value::Bool(true)).into()],
            result: Some(Err(crate::device::CommandError::Timeout)),
            steps: vec![CommandStep {
                binding,
                path: PathKind::Direct,
                native: None,
                receipt: StepReceipt::Uncertain("lost\x1b[2J".into()),
            }],
        }),
    };
    for verbose in [false, true] {
        let mut report = Report::new(&t);
        report.commands(std::slice::from_ref(&channel), verbose);
        let output = report.finish();
        assert!(output.contains("#41 · On · actual path direct"));
        assert!(output.contains("result unknown"));
        assert_eq!(output.contains("lost\\u{1b}[2J"), verbose);
        assert_eq!(output.contains("Step 1"), verbose);
    }
}

#[test]
fn shared_native_property_has_one_subscription_per_path_and_one_read_problem() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    fixtures::planned(
        &store,
        vec![SourceFixture::new(
            "ac",
            "lumi.acpartner.mcn04",
            serde_json::from_str(include_str!(
                "../../../../tests/fixtures/miot/lumi-mcn04-v1.json"
            ))
            .unwrap(),
        )],
    );
    let source = AppSource::new(&store, None);
    source.confirm_all();
    let app = App::open(source.handle.clone(), store);
    let request = Request::Show {
        device: "ac".into(),
        verbose: true,
    };
    let DeviceResult::Show(mut details) = block_on(execute(&app, &request)).unwrap() else {
        panic!()
    };
    let c = details.communication.as_mut().unwrap();
    let f = &mut c.functions[0];
    use crate::xiaomi::adapter::PathKind;
    let binding = f.properties[0].binding;
    f.selected_read = Some(PathKind::Cloud);
    for property in &mut f.properties {
        property.observation_source = Some(if property.binding == binding {
            PathKind::Local
        } else {
            PathKind::Direct
        });
    }
    let t = terminal();
    let mut brief = Report::new(&t);
    brief.function_path(f, false, None);
    let text = brief.finish();
    assert!(text.contains("Read cloud"), "{text}");
    assert!(
        text.ends_with("last property sources hub, direct"),
        "{text}"
    );
    let sub = &f.properties[0].subscriptions[0];
    let subscription = format!("{} {}", sub.source, sub.binding);
    f.read_problem = Some("state timed out".into());
    for p in &mut f.properties {
        if p.binding == binding {
            p.read_problem = f.read_problem.clone()
        }
    }
    c.sync_limited_reason = Some("notifications paused".into());
    f.sync_limited_reason = c.sync_limited_reason.clone();
    let text = terminal().device(&request, &DeviceResult::Show(details));
    for needle in [
        "Published",
        &subscription,
        "state timed out",
        "last observation source hub",
        "last observation source direct",
        "notifications paused",
    ] {
        assert_eq!(text.matches(needle).count(), 1, "{needle} in {text}");
    }
    for role in ["Power", "Mode", "Setpoint", "Speed"] {
        assert!(text.contains(role))
    }
}
