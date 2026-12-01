use super::{CapabilityError, key, parse_device};
use crate::{
    device::{FunctionKind, LightProfile, NumericRange, TemperatureInterval},
    xiaomi::capability::{PropertyBinding, TemperatureBinding, parse_device_for_model},
};
use serde_json::{Value, json};

fn description(model: &str) -> Value {
    // Unmodified public MIoT instance descriptions from miot-spec.org, released versions.
    let fixture = match model {
        "devcea.light.ls2307" => {
            include_str!("../../../../tests/fixtures/miot/devcea-light-ls2307.json")
        }
        "yeelink.light.light3" => {
            include_str!("../../../../tests/fixtures/miot/yeelink-light-light3.json")
        }
        "yeelink.light.ml9" => {
            include_str!("../../../../tests/fixtures/miot/yeelink-light-ml9.json")
        }
        "yeelink.light.spot2" => {
            include_str!("../../../../tests/fixtures/miot/yeelink-light-spot2.json")
        }
        "xiaomi.light.ceil04" => {
            include_str!("../../../../tests/fixtures/miot/xiaomi-light-ceil04.json")
        }
        "xiaomi.light.bar2" => {
            include_str!("../../../../tests/fixtures/miot/xiaomi-light-bar2.json")
        }
        "lemesh.light.wy0c15" => {
            include_str!("../../../../tests/fixtures/miot/lemesh-light-wy0c15.json")
        }
        _ => panic!("unknown model"),
    };
    serde_json::from_str(fixture).unwrap()
}

#[test]
fn standard_lights_are_admitted_as_one_main_function() {
    for (model, brightness_max, min_kelvin, max_kelvin) in [
        ("yeelink.light.light3", 65535, 2700, 6500),
        ("yeelink.light.ml9", 100, 3000, 6400),
        ("yeelink.light.spot2", 100, 2700, 6500),
        ("xiaomi.light.ceil04", 100, 2700, 5700),
        ("xiaomi.light.bar2", 100, 2700, 6500),
        ("lemesh.light.wy0c15", 100, 2700, 6500),
    ] {
        let parsed = parse_device(key(), &description(model))
            .unwrap_or_else(|error| panic!("{model}: {error}"));
        assert_eq!(parsed.functions().len(), 1);
        let function = &parsed.functions()[0];
        assert_eq!(function.id(), "light:2");
        assert!(function.label().len() <= 32, "{model}");
        assert!(function.kind().is_light());
        let lighting = function.lighting().unwrap();
        let brightness = lighting.brightness().unwrap();
        let temperature = lighting.temperature().unwrap();
        assert_eq!(
            brightness.range(),
            NumericRange::new(1, brightness_max, 1).unwrap()
        );
        assert_eq!(
            temperature.range(),
            NumericRange::new(min_kelvin, max_kelvin, 1).unwrap()
        );
        assert_eq!(
            function.kind(),
            FunctionKind::Light(LightProfile::ColorTemperature(temperature.interval()))
        );
        assert!(lighting.color().is_none());
        assert!(lighting.mode().is_none());
        assert_eq!(
            function.power().unwrap(),
            PropertyBinding { siid: 2, piid: 1 }
        );
        assert_eq!(brightness.property(), PropertyBinding { siid: 2, piid: 2 });
        assert_eq!(temperature.property(), PropertyBinding { siid: 2, piid: 3 });
    }
}

#[test]
fn standard_parser_uses_capabilities_instead_of_a_model_allowlist() {
    let mut instance = description("xiaomi.light.ceil04");
    let original = parse_device(key(), &instance).unwrap();
    instance["type"] = json!("urn:miot-spec-v2:device:light:0000A001:unknown-light:7");
    let other = parse_device_for_model(key(), "unknown.light.v7", &instance).unwrap();
    assert_eq!(other.functions(), original.functions());
    assert!(matches!(
        other.functions()[0].kind(),
        FunctionKind::Light(LightProfile::ColorTemperature(_))
    ));
}

#[test]
fn parser_and_cached_bindings_reject_unrepresentable_mired_ranges() {
    let original = description("xiaomi.light.ceil04");
    let parsed = parse_device(key(), &original).unwrap();
    let temperature = parsed.functions()[0]
        .lighting()
        .unwrap()
        .temperature()
        .unwrap();
    for (min, max) in [(4500, 4501), (1, 6500), (10, 6500)] {
        let mut instance = original.clone();
        instance["services"][1]["properties"][2]["value-range"] = json!([min, max, 1]);
        let parsed = parse_device(key(), &instance).unwrap();
        assert!(
            parsed.functions()[0]
                .lighting()
                .unwrap()
                .temperature()
                .is_none(),
            "{min}..{max}"
        );
        assert!(!parsed.recognition().diagnostics().is_empty());
        assert!(
            TemperatureBinding::new(
                temperature.property(),
                temperature.format(),
                NumericRange::new(min, max, 1).unwrap()
            )
            .is_err(),
            "{min}..{max}"
        );
    }
}

#[test]
fn ls2307_combines_exact_rgb_and_mode_binding_without_scene_inference() {
    let instance = description("devcea.light.ls2307");
    let parsed = parse_device_for_model(key(), "devcea.light.ls2307", &instance).unwrap();
    assert_eq!(parsed.functions().len(), 1);
    assert_eq!(parsed.functions()[0].id(), "light:2");
    let lighting = parsed.functions()[0].lighting().unwrap();
    assert_eq!(
        lighting.color().unwrap().property(),
        PropertyBinding { siid: 4, piid: 1 }
    );
    let mode = lighting.mode().unwrap();
    assert_eq!(mode.property(), PropertyBinding { siid: 4, piid: 2 });
    assert_eq!(mode.temperature_value(), 0);
    assert_eq!(mode.rgb_value(), 1);
    assert!(parsed.functions()[0].description().supports_rgb());
    let generic = parse_device_for_model(key(), "unknown.light.v1", &instance).unwrap();
    assert!(generic.functions()[0].lighting().unwrap().color().is_none());
    for mutation in [
        "missing-mode",
        "wrong-color-access",
        "wrong-mode-enum",
        "wrong-vendor",
        "wrong-device-type",
    ] {
        let mut invalid = instance.clone();
        match mutation {
            "missing-mode" => {
                invalid["services"][2]["properties"]
                    .as_array_mut()
                    .unwrap()
                    .pop();
            }
            "wrong-color-access" => {
                invalid["services"][2]["properties"][0]["access"] = json!(["write"])
            }
            "wrong-mode-enum" => {
                invalid["services"][2]["properties"][1]["value-list"][1]["value"] = json!(9)
            }
            "wrong-device-type" => {
                invalid["type"] =
                    json!("urn:miot-spec-v2:device:air-conditioner:0000A004:devcea-ls2307:1")
            }
            "wrong-vendor" => {
                invalid["type"] = json!("urn:miot-spec-v2:device:light:0000A001:other-model:1")
            }
            _ => unreachable!(),
        }
        let parsed = parse_device_for_model(key(), "devcea.light.ls2307", &invalid).unwrap();
        if mutation == "missing-mode" {
            assert_eq!(
                parsed.functions()[0].kind(),
                FunctionKind::Light(LightProfile::Dimmable)
            );
            assert!(
                parsed
                    .recognition()
                    .diagnostics()
                    .iter()
                    .any(|issue| issue.target() == "light:2" && issue.reason().contains("mode"))
            );
        }
        if mutation == "wrong-device-type" {
            assert!(parsed.recognition().patches().is_empty());
            super::super::NativeDescription::new(
                "devcea.light.ls2307".into(),
                invalid["type"].as_str().unwrap().into(),
                parsed.clone(),
            )
            .unwrap();
        }
        assert_eq!(
            parsed.functions()[0]
                .lighting()
                .unwrap()
                .temperature()
                .is_some(),
            matches!(mutation, "wrong-vendor" | "wrong-device-type"),
            "{mutation}"
        );
        assert!(
            parsed.functions()[0].lighting().unwrap().color().is_none(),
            "{mutation}"
        );
        assert!(
            parsed
                .recognition()
                .diagnostics()
                .iter()
                .any(|issue| issue.reason().contains("devcea.ls2307.rgb")),
            "{mutation}"
        );
    }
}

#[test]
fn ls2307_uses_required_mode_values_independently_of_labels_and_other_modes() {
    let model = "devcea.light.ls2307";
    let mut instance = description(model);
    let expected = parse_device_for_model(key(), model, &instance).unwrap();
    let values = instance["services"][2]["properties"][1]["value-list"]
        .as_array_mut()
        .unwrap();
    values[0]["description"] = json!("White");
    values[1]["description"] = json!("RGB");
    values.push(json!({"value": 2, "description": "Other"}));
    let parsed = parse_device_for_model(key(), model, &instance).unwrap();
    assert_eq!(parsed, expected);
    let mode = parsed.functions()[0].lighting().unwrap().mode().unwrap();
    assert_eq!(
        mode.read_mode(&json!(0)),
        Ok(crate::device::LightMode::Temperature)
    );
    assert_eq!(mode.read_mode(&json!(1)), Ok(crate::device::LightMode::Rgb));
    assert!(mode.read_mode(&json!(2)).is_err());
}

#[test]
fn invalid_or_missing_optional_light_properties_reduce_the_profile() {
    let original = description("xiaomi.light.ceil04");
    for (field, value) in [
        ("format", json!("string")),
        ("access", json!(["read", "write"])),
        ("unit", json!("seconds")),
        ("value-range", json!([1, 100, 0])),
        ("value-range", json!([1, 300, 1])),
        ("value-range", json!([100, 1, 1])),
        ("value-range", json!([1, 100, 0.5])),
        ("value-range", json!([0, 0, 1])),
    ] {
        let mut invalid = original.clone();
        invalid["services"][1]["properties"][1][field] = value;
        let parsed = parse_device(key(), &invalid).unwrap();
        assert_eq!(
            parsed.functions()[0].kind(),
            FunctionKind::Light(LightProfile::OnOff),
            "{field}"
        );
        assert!(!parsed.recognition().diagnostics().is_empty());
    }
    let mut optional = original.clone();
    optional["services"][1]["properties"]
        .as_array_mut()
        .unwrap()
        .retain(|property| {
            !property["type"]
                .as_str()
                .is_some_and(|kind| kind.contains(":color-temperature:"))
        });
    let parsed = parse_device(key(), &optional).unwrap();
    assert_eq!(
        parsed.functions()[0].kind(),
        FunctionKind::Light(LightProfile::Dimmable)
    );
    assert!(
        parsed.functions()[0]
            .lighting()
            .unwrap()
            .temperature()
            .is_none()
    );
}

fn profile_description(on: bool, brightness: bool, ct: bool, rgb: bool) -> Value {
    let mut instance = description("xiaomi.light.ceil04");
    let properties = instance["services"][1]["properties"]
        .as_array_mut()
        .unwrap();
    properties.retain(|property| {
        let kind = property["type"].as_str().unwrap_or_default();
        (on || !kind.contains(":on:"))
            && (brightness || !kind.contains(":brightness:"))
            && (ct || !kind.contains(":color-temperature:"))
    });
    if rgb {
        properties.push(json!({
            "iid": 100,
            "type": "urn:miot-spec-v2:property:color:0000000E:test-model:1",
            "description": "RGB",
            "format": "uint32",
            "access": ["read", "write", "notify"],
            "unit": "rgb",
            "value-range": [0, 16777215, 1]
        }));
    }
    instance
}

#[test]
fn four_standard_light_profiles_are_parsed_with_the_right_capabilities() {
    use crate::device::LightMode;
    let ct_interval = TemperatureInterval::new(2700, 5700).unwrap();
    for (on, brightness, ct, rgb, profile) in [
        (true, false, false, false, LightProfile::OnOff),
        (true, true, false, false, LightProfile::Dimmable),
        (
            true,
            true,
            true,
            false,
            LightProfile::ColorTemperature(ct_interval),
        ),
        (
            true,
            true,
            true,
            true,
            LightProfile::ExtendedColor(ct_interval),
        ),
    ] {
        let parsed = parse_device(key(), &profile_description(on, brightness, ct, rgb))
            .unwrap_or_else(|error| {
                panic!("on={on} brightness={brightness} ct={ct} rgb={rgb}: {error}")
            });
        let function = &parsed.functions()[0];
        assert_eq!(
            function.kind(),
            FunctionKind::Light(profile),
            "on={on} brightness={brightness} ct={ct} rgb={rgb}"
        );
        assert_eq!(
            function.power().unwrap(),
            PropertyBinding { siid: 2, piid: 1 }
        );
        let lighting = function.lighting().unwrap();
        assert_eq!(lighting.brightness().is_some(), brightness);
        assert_eq!(lighting.temperature().is_some(), ct);
        assert_eq!(lighting.color().is_some(), rgb);
        assert_eq!(
            function.description().inferred_color_mode(),
            profile.inferred_color_mode()
        );
        assert_eq!(
            function.description().inferred_color_mode(),
            if matches!(profile, LightProfile::ColorTemperature(_)) {
                Some(LightMode::Temperature)
            } else {
                None
            }
        );
    }
}

#[test]
fn light_recognition_requires_power_and_reports_unsupported_optional_combinations() {
    let mut instance = description("xiaomi.light.ceil04");
    instance["services"][1]["properties"] = json!([]);
    for missing_power in [
        instance.clone(),
        profile_description(false, false, false, false),
        profile_description(false, true, false, false),
        profile_description(false, true, true, false),
        profile_description(false, false, true, false),
    ] {
        assert!(matches!(
            parse_device(key(), &missing_power),
            Err(CapabilityError::NoCapabilities(issues))
                if issues.iter().any(|reason| reason.contains("require On/Off"))
        ));
    }
    instance["services"].as_array_mut().unwrap().remove(1);
    assert_eq!(
        parse_device(key(), &instance).unwrap_err(),
        CapabilityError::UnsupportedDevice
    );

    for (brightness, ct, rgb, profile, reason) in [
        (
            false,
            true,
            false,
            LightProfile::OnOff,
            "color temperature requires brightness",
        ),
        (
            false,
            false,
            true,
            LightProfile::OnOff,
            "RGB requires brightness and color temperature",
        ),
        (
            true,
            false,
            true,
            LightProfile::Dimmable,
            "RGB requires brightness and color temperature",
        ),
    ] {
        let parsed = parse_device(key(), &profile_description(true, brightness, ct, rgb)).unwrap();
        assert_eq!(parsed.functions()[0].kind(), FunctionKind::Light(profile));
        assert!(
            parsed
                .recognition()
                .diagnostics()
                .iter()
                .any(|issue| issue.reason == reason)
        );
    }
}

#[test]
fn present_invalid_optional_properties_are_rejected_and_scene_modes_are_ignored() {
    for (kind, field, value) in [
        (":color:", "access", json!(["read", "notify"])),
        (":color:", "unit", json!("kelvin")),
        (":color:", "format", json!("uint16")),
        (":color:", "value-range", json!([0, 65535, 1])),
    ] {
        let mut invalid = profile_description(true, true, true, true);
        let property = invalid["services"][1]["properties"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|property| {
                property["type"]
                    .as_str()
                    .is_some_and(|kind_value| kind_value.contains(kind))
            })
            .unwrap();
        property[field] = value;
        let parsed = parse_device(key(), &invalid).unwrap();
        assert!(
            parsed.functions()[0]
                .lighting()
                .unwrap()
                .temperature()
                .is_some(),
            "{kind} {field}"
        );
        assert!(parsed.functions()[0].lighting().unwrap().color().is_none());
        assert!(
            parsed
                .recognition()
                .diagnostics()
                .iter()
                .any(|issue| issue.target() == "light:2"
                    && issue.reason().contains("RGB")
                    && (field != "access" || issue.reason().contains("write")))
        );
    }
}

#[test]
fn scene_mode_names_do_not_supply_rgb_mode_feedback() {
    let mut mode_only = profile_description(true, true, true, false);
    mode_only["services"][1]["properties"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "iid": 100,
            "type": "urn:miot-spec-v2:property:mode:00000008:test-model:1",
            "description": "Mode",
            "format": "uint8",
            "access": ["read", "write", "notify"],
            "value-list": [
                {"value": 0, "description": "Warm"},
                {"value": 1, "description": "Color"}
            ]
        }));
    let parsed = parse_device(key(), &mode_only).unwrap();
    assert!(parsed.functions()[0].lighting().unwrap().mode().is_none());
}

#[test]
fn brightness_conversion_retains_precision_and_enforces_declared_steps() {
    let parsed = parse_device(key(), &description("yeelink.light.light3")).unwrap();
    let binding = parsed.functions()[0]
        .lighting()
        .unwrap()
        .brightness()
        .unwrap();
    assert_eq!(binding.brightness_to_raw(1.0), 1);
    assert_eq!(binding.brightness_to_raw(100.0), 65535);
    for raw in [1, 2, 371, 32768, 65534, 65535] {
        assert_eq!(
            binding.brightness_to_raw(binding.brightness_from_raw(&json!(raw)).unwrap()),
            raw
        );
    }
    assert!(binding.brightness_from_raw(&json!("50")).is_err());
    assert!(binding.brightness_from_raw(&json!(65536)).is_err());
    let mut stepped = description("xiaomi.light.ceil04");
    stepped["services"][1]["properties"][1]["value-range"] = json!([1, 100, 3]);
    let parsed = parse_device(key(), &stepped).unwrap();
    let binding = parsed.functions()[0]
        .lighting()
        .unwrap()
        .brightness()
        .unwrap();
    assert!(binding.brightness_from_raw(&json!(2)).is_err());
    assert_eq!(binding.brightness_to_raw(50.0), 49);
    assert_eq!(binding.brightness_to_raw(100.0), 100);
}

#[test]
fn temperature_and_rgb_protocol_values_are_validated_and_quantized() {
    let parsed = parse_device_for_model(
        key(),
        "devcea.light.ls2307",
        &description("devcea.light.ls2307"),
    )
    .unwrap();
    let lighting = parsed.functions()[0].lighting().unwrap();
    let temperature = lighting.temperature().unwrap();
    assert_eq!(temperature.temperature_to_raw(1000.0), 2700);
    assert_eq!(temperature.temperature_to_raw(10000.0), 6500);
    for value in [2700, 6500] {
        assert_eq!(temperature.read_raw(&json!(value)), Ok(value));
    }
    for value in [2699, 6501] {
        assert!(temperature.read_raw(&json!(value)).is_err());
    }
    for value in [0, 0xffffff] {
        assert_eq!(lighting.color().unwrap().read_raw(&json!(value)), Ok(value));
    }
    assert!(temperature.read_raw(&json!(2700.5)).is_err());
    assert!(temperature.read_raw(&json!(true)).is_err());
    assert!(
        lighting
            .color()
            .unwrap()
            .read_raw(&json!(16777216))
            .is_err()
    );
}

#[test]
fn zero_based_brightness_preserves_declared_range_and_maps_its_nonzero_grid() {
    for step in [1, 3] {
        let mut instance = description("xiaomi.light.ceil04");
        instance["services"][1]["properties"][1]["value-range"] = json!([0, 100, step]);
        let parsed = parse_device(key(), &instance).unwrap();
        let binding = parsed.functions()[0]
            .lighting()
            .unwrap()
            .brightness()
            .unwrap();
        assert_eq!(binding.range().min(), 0);
        assert_eq!(binding.brightness_to_raw(1.0), step);
        assert_eq!(binding.brightness_to_raw(100.0), 100 / step * step);
        assert_eq!(binding.brightness_from_raw(&json!(step)).unwrap(), 1.0);
        assert_eq!(
            binding
                .brightness_from_raw(&json!(100 / step * step))
                .unwrap(),
            100.0
        );
        assert_eq!(binding.brightness_from_raw(&json!(0)).unwrap(), 0.0);
        assert_eq!(binding.brightness_to_raw(0.0), 0);
    }
}
