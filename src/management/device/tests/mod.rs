mod diagnostics;

use super::*;
use crate::storage::tests::{XiaomiTestFixture, xiaomi_credentials};
use crate::{
    storage::{Store, tests::fixtures},
    xiaomi::{adapter::tests::app_source::AppSource, capability::tests::source::SourceFixture},
};
use futures_lite::future::block_on;

fn target(device: &str) -> Target {
    Target {
        device: device.into(),
        function: None,
    }
}
fn show(app: &App, device: &str) -> Box<Details> {
    let result = block_on(execute(
        app,
        &Request::Show {
            device: device.into(),
            verbose: true,
        },
    ))
    .unwrap();
    let json = serde_json::to_string(&result).unwrap();
    assert!(!json.contains("access_token"));
    assert_eq!(serde_json::from_str::<DeviceResult>(&json).unwrap(), result);
    let DeviceResult::Show(details) = result else {
        panic!()
    };
    details
}
fn fixture(did: &str, model: &str, data: &str) -> SourceFixture {
    SourceFixture::new(did, model, serde_json::from_str(data).unwrap())
}

#[test]
fn binding_retains_last_reading_until_access_is_revoked() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    fixtures::planned(
        &store,
        vec![
            fixture(
                "ac",
                "lumi.acpartner.mcn04",
                include_str!("../../../../tests/fixtures/miot/lumi-mcn04-v1.json"),
            ),
            fixture(
                "sensor",
                "miaomiaoce.sensor_ht.t6",
                include_str!("../../../../tests/fixtures/miot/miaomiaoce-t6-v1.json"),
            ),
        ],
    );
    let source = AppSource::new(&store, None);
    source.confirm_all();
    let app = App::open(source.handle.clone(), store);
    let ac = target("ac");
    let bind = Request::Bind {
        target: ac.clone(),
        source: target("sensor"),
    };
    for expected in [Change::Changed, Change::Unchanged] {
        assert!(
            matches!(block_on(execute(&app,&bind)),Ok(DeviceResult::Configured{change,..}) if change==expected)
        );
    }
    let bad = Request::Bind {
        target: ac.clone(),
        source: Target {
            function: Some("humidity:3:1008".into()),
            ..target("sensor")
        },
    };
    assert!(matches!(
        block_on(execute(&app, &bad)),
        Err(DeviceError::Selection(SelectionError::Unsupported { .. }))
    ));
    let sensor = Catalog::new(&app)
        .select("sensor", None, Operation::SensorSource)
        .unwrap()
        .function;
    sensor.set_temperature_source_available(true);
    sensor.observe_measurement(23.5, Some(501), 502).unwrap();
    sensor.set_temperature_source_available(false);
    let info = show(&app, "ac");
    let reading = info.functions[0]
        .source
        .as_ref()
        .unwrap()
        .last_reading
        .unwrap();
    assert_eq!(
        (reading.value, reading.source_time, reading.received_at),
        (Some(23.5), Some(501), Some(502))
    );
    assert_eq!(
        info.functions[0].ambient,
        Some(crate::device::AmbientTemperature::SourceUnavailable)
    );
    let list = block_on(execute(
        &app,
        &Request::List {
            filter: crate::management::Filter {
                kind: Some("temperature".into()),
                ..Default::default()
            },
            expand: true,
        },
    ))
    .unwrap();
    let DeviceResult::List(list) = list else {
        panic!()
    };
    assert_eq!(list.counts.total, 1);
    assert!(list.devices[0].functions.iter().any(|f| matches!(
        f.state,
        crate::app::catalog::State::Measurement {
            last_known: true,
            ..
        }
    )));
    assert_eq!(info.model.as_deref(), Some("lumi.acpartner.mcn04"));
    assert_eq!(
        info.functions[0].source.as_ref().unwrap().key.id,
        "temperature:3:1001"
    );
    assert!(info.communication.is_some());
    sensor.set_temperature_source_available(true);
    sensor.observe_measurement(27.5, Some(503), 504).unwrap();
    let active = show(&app, "ac");
    let bound = active.functions[0].source.as_ref().unwrap();
    assert!(bound.last_reading.is_none());
    assert_eq!(bound.communication.as_ref().unwrap().function, bound.key.id);
    assert_eq!(
        active.functions[0].ambient,
        Some(crate::device::AmbientTemperature::Available(
            crate::device::MeasurementSnapshot {
                value: Some(27.5),
                source_time: Some(503),
                received_at: Some(504),
            }
        ))
    );
    source.forbid("sensor");
    let restricted = show(&app, "ac");
    assert!(restricted.functions[0].source.is_none());
    assert_eq!(
        restricted.functions[0].ambient,
        Some(crate::device::AmbientTemperature::SourceMissing)
    );
    assert!(matches!(
        block_on(execute(&app, &bind)),
        Err(DeviceError::Selection(_))
    ));
    assert!(matches!(
        block_on(execute(&app, &Request::Unbind { target: ac })),
        Ok(DeviceResult::Configured {
            change: Change::Changed,
            ..
        })
    ));
}

#[test]
fn split_alias_and_ambiguous_panel_do_not_change_relay_mapping() {
    use crate::device::RelayMode;
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let mut config = fixtures::planned(
        &store,
        vec![fixture(
            "panel",
            "zimi.switch.dhkg02",
            include_str!("../../../../tests/fixtures/miot/zimi-dhkg02-v2.json"),
        )],
    );
    config.split_devices.push(configuration::SplitDevice {
        did: "left".into(),
        parent_did: "panel".into(),
        name: Some("左键".into()),
        siid: 2,
    });
    config.relay_channels[0].mode = Some(RelayMode::Wired);
    store
        .xiaomi()
        .fixture_replace(&xiaomi_credentials("account"))
        .unwrap();
    fixtures::save(&store, &config);
    let source = AppSource::new(&store, None);
    source.confirm_all();
    let app = App::open(source.handle.clone(), store);
    let alias = block_on(execute(
        &app,
        &Request::Show {
            device: "left".into(),
            verbose: true,
        },
    ))
    .unwrap();
    assert!(
        matches!(alias,DeviceResult::Alias(a) if a.owner=="panel" && a.function.as_deref()==Some("relay:2"))
    );
    let map = |t| {
        block_on(execute(
            &app,
            &Request::MapRelay {
                target: t,
                kind: RelayType::Light,
            },
        ))
    };
    assert!(matches!(
        map(target("left")),
        Err(DeviceError::Selection(SelectionError::Alias(_)))
    ));
    assert!(
        matches!(map(target("panel")),Err(DeviceError::Selection(SelectionError::AmbiguousFunction(v))) if v.len()==2)
    );
    source.read_power(false);
    let before = show(&app, "panel");
    assert_eq!(
        before.communication.as_ref().unwrap().functions[0].observation_source,
        Some(crate::xiaomi::adapter::PathKind::Cloud)
    );
    assert_eq!(
        before.functions[0].relay.as_ref().unwrap().mapping,
        configuration::RelayType::Switch
    );
    let t = Target {
        function: Some("relay:2".into()),
        ..target("panel")
    };
    assert!(matches!(
        map(t.clone()),
        Ok(DeviceResult::Configured {
            change: Change::Pending,
            ..
        })
    ));
    assert!(matches!(
        map(t),
        Ok(DeviceResult::Configured {
            change: Change::Unchanged,
            ..
        })
    ));
    let after = show(&app, "panel");
    assert_eq!(after.root_version, before.root_version + 1);
    let relay = after.functions[0].relay.as_ref().unwrap();
    assert_eq!(relay.saved_mode, Some(RelayMode::Wired));
    assert_eq!(relay.mapping, configuration::RelayType::Light);
    assert_eq!(relay.identity.unique_id, config.relay_channels[0].unique_id);
    source.scope(configuration::Scope {
        home_id: "new".into(),
        ..fixtures::scope()
    });
    assert!(matches!(
        block_on(execute(
            &app,
            &Request::Show {
                device: "panel".into(),
                verbose: true
            }
        )),
        Err(DeviceError::Selection(SelectionError::UnknownDevice(_)))
    ));
}

#[test]
fn control_keeps_its_identity_and_reports_uncertain_receipts() {
    use crate::device::{Availability, DeviceRequest};
    use futures_lite::future::poll_once;
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    fixtures::planned(
        &store,
        vec![fixture(
            "light",
            "xiaomi.light.ceil04",
            include_str!("../../../../tests/fixtures/miot/xiaomi-ceil04-v1.json"),
        )],
    );
    let mut source = AppSource::new(&store, None);
    source.confirm_all();
    let app = App::open(source.handle.clone(), store);
    let physical = source.physical.as_ref().unwrap();
    physical.set_availability(Availability::Unavailable("offline".into()));
    let command = Request::SetPower {
        target: target("Bedroom 灯"),
        on: true,
    };
    app.rename(physical.key(), "Bedroom 灯").unwrap();
    assert!(matches!(
        block_on(execute(&app, &command)),
        Err(DeviceError::Control {
            error: CommandError::Unavailable(_),
            ..
        })
    ));
    physical.set_availability(Availability::Available);
    source.read_power(false);
    let details = show(&app, "light");
    assert!(matches!(
        details.functions[0].state,
        crate::device::FunctionState::Light {
            power: crate::device::Power::Off,
            ..
        }
    ));
    block_on(async {
        for timeout in [false, true] {
            app.rename(physical.key(), "Bedroom 灯").unwrap();
            let mut task = Box::pin(execute(&app, &command));
            assert!(poll_once(task.as_mut()).await.is_none());
            app.rename(physical.key(), "Renamed").unwrap();
            let DeviceRequest::Power(req) = source.receivers[0].next_operation().await.unwrap()
            else {
                panic!()
            };
            assert!(req.target);
            if timeout {
                req.reject(CommandError::Timeout);
                assert!(
                    matches!(task.await,Err(DeviceError::UnknownResult(k)) if k.device==*physical.key())
                );
            } else {
                req.accept().unwrap();
                assert!(
                    matches!(task.await,Ok(DeviceResult::Accepted(k)) if k.device==*physical.key())
                );
            }
        }
    });
}

#[test]
fn submitted_steps_retain_real_paths_and_receipts() {
    use crate::xiaomi::{
        adapter::{
            CommandProperty, CommandStatus, CommandStep, CommandTarget, PathKind, StepReceipt,
        },
        capability::PropertyBinding,
    };
    let binding = PropertyBinding { siid: 2, piid: 1 };
    let status = CommandStatus {
        id: 7,
        binding,
        target: CommandTarget::Power(true),
        properties: vec![CommandProperty {
            binding,
            value: true.into(),
            path: Some(PathKind::Direct),
            native: None,
        }],
        actual_path: Some(PathKind::Direct),
        result: Some(Err(CommandError::Timeout)),
        steps: vec![CommandStep {
            binding,
            path: PathKind::Direct,
            receipt: StepReceipt::Uncertain("timeout".into()),
            native: None,
        }],
    };
    let record = CommandRecord::from(&status);
    let record: CommandRecord =
        serde_json::from_slice(&serde_json::to_vec(&record).unwrap()).unwrap();
    assert_eq!(record.target, Intent::Power(true));
    assert_eq!(record.properties, status.properties);
    assert_eq!(record.steps, status.steps);
    assert_eq!(record.actual_path, Some(PathKind::Direct));
    assert_eq!(record.result, status.result);
}
