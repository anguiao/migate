use super::*;
use crate::device::{
    Availability, DeviceRequest, FunctionState, HeaterValue, LightDimension::Brightness,
    LightTarget, TemperatureSourceState,
};

#[test]
fn group_diagnostics_exclude_departed_members_before_the_catalog_refreshes() {
    let (_dir, source, app) = apps::light_group();
    assert!(
        show(&app, "group")
            .group
            .unwrap()
            .relation
            .members
            .iter()
            .any(|m| m == "other")
    );
    source.remove("other").unwrap();
    let details = show(&app, "group");
    let group = details.group.as_ref().unwrap();
    assert_eq!(group.relation.members, ["member"]);
    assert!(group.member_issues.is_empty(), "{group:?}");
    assert!(group.repair_reason.is_none());
    assert!(!details.device.issues.iter().any(|issue| matches!(issue,
        crate::app::catalog::Issue::Publication(reason) if reason == "unresolved group members"
    )));
    assert!(!serde_json::to_string(&details).unwrap().contains("other"));
}

#[test]
fn communication_serializes_status_fields_alongside_command_summaries() {
    let (_directory, _source, app) = apps::confirmed(vec![apps::light("light")]);
    let communication = show(&app, "light").communication.unwrap();
    let mut wire = serde_json::to_value(&communication).unwrap();
    let commands = wire.as_object_mut().unwrap().remove("commands").unwrap();
    assert_eq!(commands[0]["channel"], "light:2");
    assert_eq!(commands[0]["light_actions"]["brightness"], false);
    assert_eq!(wire, serde_json::to_value(&communication.status).unwrap());
}

#[test]
fn lighting_actions_distinguish_queued_replacements_from_startup_receipts() {
    let (_directory, mut source, app) = apps::confirmed(vec![apps::light("light")]);
    let physical = source.physical.as_ref().unwrap();
    physical.set_availability(Availability::Available);
    let light = physical.function("light:2").unwrap();
    let start = |level| {
        light
            .begin_light_action(LightTarget::brightness(None, level).unwrap(), false)
            .unwrap();
    };
    let actions = || {
        let communication = show(&app, "light").communication.unwrap();
        let channel = &communication.commands[0];
        assert_eq!(channel.channel, "light:2");
        channel.light_actions.clone().unwrap()
    };

    start(25.0);
    start(50.0);
    let queued = actions();
    assert!(queued.brightness && !queued.color);
    assert_eq!(queued.awaiting_startup, None);
    assert_eq!(
        queued.last,
        Some((Brightness, Err(CommandError::Superseded)))
    );

    let receiver = &mut source.receivers[0];
    let DeviceRequest::Light(original) = block_on(receiver.next_operation()).unwrap() else {
        panic!("expected startup frame")
    };
    original.mark_sent().unwrap();
    let sent = actions();
    assert_eq!(sent.awaiting_startup, Some(Brightness));
    assert!(!sent.awaiting_previous);

    light.stop_light(Brightness).unwrap();
    start(75.0);
    let waiting = actions();
    assert!(waiting.brightness && waiting.awaiting_previous);
    assert_eq!(waiting.awaiting_startup, Some(Brightness));
    assert_eq!(waiting.last, Some((Brightness, Err(CommandError::Stopped))));
    original.accept().unwrap();
    let resumed = actions();
    assert_eq!(resumed.awaiting_startup, None);
    assert!(!resumed.awaiting_previous);
    assert_eq!(resumed.last, waiting.last);

    let DeviceRequest::Light(next) = block_on(receiver.next_operation()).unwrap() else {
        panic!("expected replacement frame")
    };
    next.mark_sent().unwrap();
    next.accept().unwrap();
    let accepted = actions();
    assert!(accepted.brightness);
    assert_eq!(accepted.last, Some((Brightness, Ok(()))));

    light.stop_light(Brightness).unwrap();
    light
        .begin_light_action(LightTarget::temperature(None, 4000.0).unwrap(), false)
        .unwrap();
    let color = actions();
    assert!(!color.brightness && color.color);
    let DeviceRequest::Light(failed) = block_on(receiver.next_operation()).unwrap() else {
        panic!("expected color frame")
    };
    let reason = CommandError::Rejected("denied".into());
    failed.reject(reason.clone());
    let rejected = actions();
    assert!(!rejected.color);
    assert_eq!(
        rejected.last,
        Some((crate::device::LightDimension::Color, Err(reason)))
    );
}

#[test]
fn mcn02_recognition_identifies_the_direct_transport_patch() {
    let (_directory, _source, app) = apps::confirmed(vec![apps::fixture(
        "ac",
        "lumi.acpartner.mcn02",
        include_str!("../../../../tests/fixtures/miot/lumi-mcn02-v1-synthetic.json"),
    )]);
    let recognition = show(&app, "ac").recognition.unwrap();
    assert_eq!(recognition.core, ["air-conditioner:2"]);
    let patch = recognition
        .patches
        .iter()
        .find(|p| p.id == "lumi.mcn02.legacy-miio")
        .unwrap();
    assert_eq!(patch.target, "air-conditioner:2");
    assert_eq!(patch.stage, "direct transport");
}

#[test]
fn measurements_and_shared_battery_keep_independent_timestamps() {
    let (_directory, source, app) = apps::confirmed(vec![apps::thermometer()]);
    let physical = source.physical.as_ref().unwrap();
    physical
        .function("temperature:3:1001")
        .unwrap()
        .observe_measurement(21.5, Some(101), 102)
        .unwrap();
    physical
        .function("humidity:3:1008")
        .unwrap()
        .observe_measurement(45.0, None, 103)
        .unwrap();
    physical.observe_battery(55.0, Some(104), 105).unwrap();

    let catalog = Catalog::for_details(&app);
    let (device, _) = catalog.lookup("sensor").unwrap();
    physical
        .function("temperature:3:1001")
        .unwrap()
        .observe_measurement(23.0, Some(106), 107)
        .unwrap();
    let details = Details::capture(&catalog, device);
    assert!(matches!(
        details.device.functions[0].state,
        crate::app::catalog::State::Measurement {
            value: Some(21.5),
            ..
        }
    ));
    assert!(matches!(
        show(&app, "sensor").functions[0].state,
        FunctionState::Temperature { measurement } if measurement.value == Some(23.0)
    ));
    let FunctionState::Temperature {
        measurement: temperature,
    } = details.functions[0].state
    else {
        panic!()
    };
    let FunctionState::Humidity {
        measurement: humidity,
    } = details.functions[1].state
    else {
        panic!()
    };
    let battery = details.battery.unwrap();
    assert_eq!(
        (
            temperature.value,
            temperature.source_time,
            temperature.received_at
        ),
        (Some(21.5), Some(101), Some(102))
    );
    assert_eq!(
        (humidity.value, humidity.source_time, humidity.received_at),
        (Some(45.0), None, Some(103))
    );
    assert_eq!(
        (battery.value, battery.source_time, battery.received_at),
        (Some(55.0), Some(104), Some(105))
    );
}

#[test]
fn heater_feedback_separates_setpoint_and_built_in_temperature() {
    let (_directory, source, app) = apps::confirmed(vec![apps::fixture(
        "bath",
        "yeelink.bhf_light.v13",
        include_str!("../../../../tests/fixtures/miot/yeelink-v13-v1.json"),
    )]);
    let function = source
        .physical
        .as_ref()
        .unwrap()
        .function("heater:3")
        .unwrap();
    function.observe_heater(HeaterValue::Power(true), Some(1), 2);
    function.observe_heater(HeaterValue::Temperature(25), Some(3), 4);
    function.set_heater_temperature_source_available(true);
    function
        .observe_heater_temperature(22.5, Some(5), 6)
        .unwrap();

    let details = show(&app, "bath");
    let heating = details
        .functions
        .iter()
        .find(|f| f.id == "heater:3")
        .unwrap();
    let FunctionState::Heater { heater } = heating.state else {
        panic!()
    };
    assert_eq!(heater.power.value, Some(true));
    assert_eq!(heater.temperature.value, Some(25));
    let current = heater.current_temperature;
    assert_eq!(
        (current.value, current.source_time, current.received_at),
        (Some(22.5), Some(5), Some(6))
    );
    assert_eq!(
        heater.temperature_source,
        TemperatureSourceState::Available(current)
    );
}
