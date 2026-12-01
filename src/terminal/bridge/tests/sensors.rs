//! Terminal presentation and command boundary for read-only sensors.

use super::*;
use crate::device::{
    Availability, DeviceKey, FunctionDescription, FunctionKind, MeasurementRange, PhysicalDevice,
    PhysicalDeviceDescription,
};
use crate::terminal::bridge::tests::support::{add_device, handle_line, terminal_command};
use crate::xiaomi::auth::AuthService;
use crate::xiaomi::cloud::CloudClient;
use futures_lite::future::block_on;

fn sensor() -> PhysicalDevice {
    sensor_with_battery(false)
}

fn sensor_with_battery(battery: bool) -> PhysicalDevice {
    let description = PhysicalDeviceDescription::new(
        DeviceKey::new("xiaomi", "sensor"),
        "Bedroom sensor".to_string(),
        vec![
            FunctionDescription {
                id: "temperature".into(),
                label: "Temperature".into(),
                kind: FunctionKind::Temperature(MeasurementRange::new(-30.0, 100.0).unwrap()),
            },
            FunctionDescription {
                id: "humidity".into(),
                label: "Humidity".into(),
                kind: FunctionKind::Humidity(MeasurementRange::new(0.0, 100.0).unwrap()),
            },
        ],
    )
    .unwrap();
    let description = if battery {
        description.with_battery()
    } else {
        description
    };
    let (physical, receivers) = PhysicalDevice::new(description);
    assert!(receivers.is_empty());
    physical
}

#[test]
fn status_shows_independent_values_and_cannot_control_a_sensor() {
    block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let report = AuthService::new(store.xiaomi(), CloudClient::new().unwrap())
            .unwrap()
            .local_status()
            .unwrap();
        let status = AuthStatus::new(report, "/bin/migate".into(), directory.path().into());
        let mut devices = Vec::new();
        let physical = sensor();
        physical.set_availability(Availability::Available);
        add_device(&store, &physical.description());
        devices.push(physical.clone());
        physical.functions()[0]
            .observe_measurement(21.5, Some(1_700_000_100), 1_700_000_110)
            .unwrap();
        physical.functions()[1]
            .observe_measurement(45.0, None, 1_700_000_120)
            .unwrap();

        let list = handle_line(&devices, &store.devices(), &status, "status sensor")
            .await
            .unwrap()
            .unwrap();
        assert!(
            list.contains("temperature (Temperature): 21.50 °C"),
            "{list}"
        );
        assert!(list.contains("humidity (Humidity): 45.00 %"), "{list}");
        assert!(list.contains("upstream time 1700000100"), "{list}");
        assert!(list.contains("upstream time unknown"), "{list}");
        assert!(list.contains("received at"), "{list}");
        assert!(!list.contains("power"), "{list}");
        assert!(!list.contains("unknown\n  humidity"), "{list}");

        let result = terminal_command(&physical, "on").await.unwrap();
        assert!(result.contains("does not support"), "{result}");
        for line in ["off sensor temperature", "off sensor humidity"] {
            let result = handle_line(&devices, &store.devices(), &status, line)
                .await
                .unwrap()
                .unwrap();
            assert!(result.contains("does not support"), "{line}: {result}");
        }
    });
}

#[test]
fn a_supplied_source_time_is_displayed_without_rfc3339_assumptions() {
    let physical = sensor();
    physical.functions()[0]
        .observe_measurement(21.5, Some(i64::MAX), 1_700_000_000)
        .unwrap();
    let output = block_on(terminal_command(&physical, "status sensor")).unwrap();
    assert!(
        output.contains(
            "21.50 °C; upstream time 9223372036854775807; received at 2023-11-14T22:13:20Z"
        ),
        "{output}"
    );
}

#[test]
fn status_shows_shared_battery_value_and_separate_times() {
    block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let report = AuthService::new(store.xiaomi(), CloudClient::new().unwrap())
            .unwrap()
            .local_status()
            .unwrap();
        let status = AuthStatus::new(report, "/bin/migate".into(), directory.path().into());
        let mut devices = Vec::new();
        let physical = sensor_with_battery(true);
        physical.set_availability(Availability::Available);
        add_device(&store, &physical.description());
        devices.push(physical.clone());
        physical
            .observe_battery(55.0, Some(1_700_000_600), 1_700_000_610)
            .unwrap();
        physical.functions()[0]
            .observe_measurement(21.5, Some(1_700_000_100), 1_700_000_110)
            .unwrap();

        let list = handle_line(&devices, &store.devices(), &status, "status sensor")
            .await
            .unwrap()
            .unwrap();
        for expected in [
            "battery (shared): 55.00 %; upstream time 1700000600; received at 2023-11-14T22:23:30Z",
            "temperature (Temperature): 21.50 °C; upstream time 1700000100; received at 2023-11-14T22:15:10Z",
        ] {
            assert!(list.lines().any(|line| line.contains(expected)), "{list}");
        }
        assert!(!list.contains("battery (Battery)"), "{list}");
    });
}

#[test]
fn measurement_status_shows_native_ppm_and_lux_with_independent_times() {
    block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let report = AuthService::new(store.xiaomi(), CloudClient::new().unwrap())
            .unwrap()
            .local_status()
            .unwrap();
        let status = AuthStatus::new(report, "/bin/migate".into(), directory.path().into());
        let (physical, _) = PhysicalDevice::new(
            PhysicalDeviceDescription::new(
                DeviceKey::new("xiaomi", "air"),
                "Air sensor",
                vec![
                    FunctionDescription {
                        id: "co2".into(),
                        label: "CO₂".into(),
                        kind: FunctionKind::CarbonDioxide(
                            MeasurementRange::new(400.0, 5000.0).unwrap(),
                        ),
                    },
                    FunctionDescription {
                        id: "illuminance".into(),
                        label: "Illuminance".into(),
                        kind: FunctionKind::Illuminance(
                            MeasurementRange::new(0.0, 10000.0).unwrap(),
                        ),
                    },
                ],
            )
            .unwrap(),
        );
        add_device(&store, &physical.description());
        physical
            .function("co2")
            .unwrap()
            .observe_measurement(650.125, Some(100), 200)
            .unwrap();
        physical
            .function("illuminance")
            .unwrap()
            .observe_measurement(0.125, Some(300), 400)
            .unwrap();
        let devices = [physical];
        let output = handle_line(&devices, &store.devices(), &status, "status air")
            .await
            .unwrap()
            .unwrap();
        for expected in [
            "co2 (CO₂): 650.12 ppm; upstream time 100; received at 1970-01-01T00:03:20Z",
            "illuminance (Illuminance): 0.12 lux; upstream time 300; received at 1970-01-01T00:06:40Z",
        ] {
            assert!(
                output.lines().any(|line| line.trim() == expected),
                "{output}"
            );
        }
        for line in ["on air co2", "on air illuminance"] {
            let reply = handle_line(&devices, &store.devices(), &status, line)
                .await
                .unwrap()
                .unwrap();
            assert!(reply.contains("does not support"), "{reply}");
        }
    });
}

#[test]
fn contact_and_occupancy_status_use_the_native_state_meaning() {
    for (kind, active, inactive) in [
        (FunctionKind::Contact, "open", "closed"),
        (FunctionKind::Occupancy, "occupied", "unoccupied"),
    ] {
        let description = PhysicalDeviceDescription::new(
            DeviceKey::new("xiaomi", "sensor"),
            "Sensor",
            vec![FunctionDescription {
                id: "state".into(),
                label: "State".into(),
                kind,
            }],
        )
        .unwrap();
        let (device, _) = PhysicalDevice::new(description);
        for (value, raw, expected) in [
            (Some(true), 1, active),
            (Some(false), 0, inactive),
            (None, 2, "unknown"),
        ] {
            device.functions()[0]
                .observe_state(
                    value,
                    crate::device::StateInput::Property(serde_json::json!(raw)),
                    Some(100),
                    200,
                )
                .unwrap();
            let output = block_on(terminal_command(&device, "status sensor")).unwrap();
            let line = format!(
                "state (State): {expected}; native property {raw}; upstream time 100; received at 1970-01-01T00:03:20Z"
            );
            assert!(
                output.lines().any(|actual| actual.trim() == line),
                "{output}"
            );
        }
    }
}

#[test]
fn ambient_status_resolves_source_diagnostics_and_reports_values_outside_matter_range() {
    block_on(async {
        let (_directory, store, status, mut devices, _receivers) = fixture();
        let make_device = |did: &str, id: &str, kind: FunctionKind| {
            let (device, _) = PhysicalDevice::new(
                PhysicalDeviceDescription::new(
                    DeviceKey::new("xiaomi", did),
                    did,
                    vec![FunctionDescription {
                        id: id.into(),
                        label: id.into(),
                        kind,
                    }],
                )
                .unwrap(),
            );
            add_device(&store, &device.description());
            device
        };
        let ac = make_device(
            "ac",
            "air-conditioner:3",
            FunctionKind::AirConditioner {
                temperature: crate::device::TemperatureGrid::new(16, 30, 1).unwrap(),
                vertical_swing: true,
            },
        );
        let source = make_device(
            "sensor",
            "temperature:3:1001",
            FunctionKind::Temperature(MeasurementRange::new(-30.0, 400.0).unwrap()),
        );
        let target = &ac.functions()[0];
        let sensor = &source.functions()[0];
        let mut configuration = store.devices().load_configuration().unwrap();
        configuration
            .temperature_bindings
            .insert(target.function_key().clone(), sensor.function_key().clone());
        store
            .devices()
            .commit_configuration(&configuration, &[])
            .unwrap();
        target.set_ambient_temperature_source(Some((
            sensor.function_key().clone(),
            Some(sensor.clone()),
        )));
        sensor.set_temperature_source_available(true);
        sensor.observe_measurement(400.0, Some(101), 201).unwrap();
        devices.extend([ac, source]);
        let mut diagnostics = support::diagnostics();
        diagnostics
            .devices
            .push(crate::xiaomi::adapter::DeviceStatus {
                lan: None,
                direct_unavailable_reason: Some("device model not supported".into()),
                did: "sensor".into(),
                read_only: true,
                usable_control_paths: Vec::new(),
                selected_control: None,
                usable_read_paths: vec![crate::xiaomi::adapter::PathKind::Local],
                selected_read: Some(crate::xiaomi::adapter::PathKind::Local),
                physical_online: None,
                notification_source: None,
                unavailable_reason: None,
                sync_limited_reason: None,
                battery_problem: None,
                last_switch_reason: None,
                standard_mode: None,
                shared_feedback: None,
                commands: Vec::new(),
                functions: vec![crate::xiaomi::adapter::FunctionStatus {
                    function: "temperature:3:1001".into(),
                    selected_read: Some(crate::xiaomi::adapter::PathKind::Local),
                    low_speed: None,
                    notification_source: None,
                    sync_limited_reason: Some("subscription rejected".into()),
                    read_problem: Some("temporary read failure".into()),
                    observation_source: Some(crate::xiaomi::adapter::PathKind::Local),
                    subscriptions: Vec::new(),
                    properties: Vec::new(),
                }],
            });
        let formatted = support::handle_line_with_diagnostics(
            &devices,
            &store.devices(),
            &status,
            diagnostics,
            "status ac",
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            formatted.contains("selected read hub; notification source none"),
            "{formatted}"
        );
        assert!(
            formatted.contains("read: temporary read failure"),
            "{formatted}"
        );
        assert!(
            formatted.contains("synchronization limited: subscription rejected"),
            "{formatted}"
        );
        assert!(
            formatted.contains("Ambient temperature: 400.00 °C"),
            "{formatted}"
        );
        assert!(
            formatted.contains(
                "Matter mapping unsupported: native ambient temperature cannot be represented"
            ),
            "{formatted}"
        );
    });
}
