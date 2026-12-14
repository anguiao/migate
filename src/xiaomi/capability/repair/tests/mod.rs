use super::{compose_group_light, effective_temperature_range};
use crate::device::{DeviceKey, FunctionKey, LightProfileKind, NumericRange, TemperatureInterval};
use crate::xiaomi::capability::{
    NativeDescription, ParsedDevice, parse_device_for_model, parse_group,
};
use serde_json::{Value, json};

fn fixture(path: &str) -> Value {
    serde_json::from_str(path).unwrap()
}

fn group3() -> Value {
    fixture(include_str!(
        "../../../../../tests/fixtures/miot/mijia-group3-v3.json"
    ))
}

fn ls2307() -> Value {
    fixture(include_str!(
        "../../../../../tests/fixtures/miot/devcea-ls2307-v1.json"
    ))
}

fn light3() -> Value {
    fixture(include_str!(
        "../../../../../tests/fixtures/miot/yeelink-light3-v1.json"
    ))
}

fn parse_group3() -> ParsedDevice {
    parse_group(
        DeviceKey::new("xiaomi", "group-1"),
        "mijia.light.group3",
        &group3(),
    )
    .unwrap()
}

fn parse_model(did: &str, model: &str, instance: &Value) -> NativeDescription {
    NativeDescription::new(
        model.into(),
        instance["type"].as_str().unwrap().into(),
        parse_device_for_model(DeviceKey::new("xiaomi", did), model, instance).unwrap(),
    )
    .unwrap()
}

fn test_plan<'a>(
    group: &ParsedDevice,
    members: impl IntoIterator<Item = &'a NativeDescription>,
) -> Result<Option<super::super::RepairPlan>, String> {
    let mut resolved = Vec::new();
    for member in members {
        let function = member
            .device()
            .unique_light()
            .expect("fixture has one light");
        resolved.push((
            FunctionKey::new(member.device().key().clone(), function.id()),
            function,
        ));
    }
    let members = resolved
        .iter()
        .map(|(key, function)| (key, *function))
        .collect::<Vec<_>>();
    let composed = compose_group_light(group.unique_light().unwrap(), &members, None);
    match composed.reason {
        Some(reason) => Err(reason.to_string()),
        None => Ok(composed.repair),
    }
}

fn member_temperature(device: &ParsedDevice) -> TemperatureInterval {
    device.functions()[0]
        .lighting()
        .unwrap()
        .temperature()
        .unwrap()
        .interval()
}

#[test]
fn ls2307_members_extend_group_profile_and_narrow_temperature() {
    let group = parse_group3();
    let a = parse_model("member-a", "devcea.light.ls2307", &ls2307());
    let b = parse_model("member-b", "devcea.light.ls2307", &ls2307());
    let plan = test_plan(&group, [&a, &b])
        .unwrap()
        .expect("repair applies");
    assert_eq!(
        plan.members,
        [
            FunctionKey::new(DeviceKey::new("xiaomi", "member-a"), "light:2"),
            FunctionKey::new(DeviceKey::new("xiaomi", "member-b"), "light:2"),
        ]
    );
    let logical = effective_temperature_range(
        member_temperature(&group),
        &[
            member_temperature(a.device()),
            member_temperature(b.device()),
        ],
    );
    assert_eq!(logical, TemperatureInterval::new(2700, 6500).unwrap());
    let a_key = FunctionKey::new(a.device().key().clone(), "light:2");
    let b_key = FunctionKey::new(b.device().key().clone(), "light:2");
    let profile = compose_group_light(
        group.unique_light().unwrap(),
        &[
            (&a_key, a.device().unique_light().unwrap()),
            (&b_key, b.device().unique_light().unwrap()),
        ],
        None,
    )
    .profile;
    assert!(profile.has_rgb());
    assert_eq!(profile.temperature_interval(), Some(logical));
    assert_eq!(profile.kind(), LightProfileKind::ExtendedColor);
}

#[test]
fn repair_requires_every_member_to_have_an_rgb_contract() {
    let group = parse_group3();
    let ls = parse_model("member-a", "devcea.light.ls2307", &ls2307());
    assert!(
        test_plan(&group, []).is_err(),
        "a group without members cannot be repaired"
    );
    let obct = parse_model("member-b", "yeelink.light.light3", &light3());
    let reason = test_plan(&group, [&ls, &obct]).unwrap_err();
    assert!(
        reason.contains("member-b") && reason.contains("RGB light contract"),
        "{reason}"
    );
}

#[test]
fn native_rgb_is_not_repaired_and_scene_mode_is_not_rgb() {
    let a = parse_model("member-a", "devcea.light.ls2307", &ls2307());
    let b = parse_model("member-b", "devcea.light.ls2307", &ls2307());
    // A native instance that already exposes real RGB is used as-is.
    let native = parse_group(
        DeviceKey::new("xiaomi", "group-1"),
        "mijia.light.group4",
        &serde_json::from_str(include_str!(
            "../../../../../tests/fixtures/miot/mijia-group4-v3.json"
        ))
        .unwrap(),
    )
    .unwrap();
    assert!(
        matches!(test_plan(&native, [&a, &b]), Ok(None)),
        "native RGB needs no repair"
    );
    // group3 carries a scene mode property; it is not an RGB binding, so
    // repair planning still applies.
    let group = parse_group3();
    assert!(test_plan(&group, [&a, &b]).unwrap().is_some());
}

#[test]
fn generic_rgb_and_patched_lights_can_extend_one_group() {
    let group = parse_group3();
    let patched = parse_model("patched", "devcea.light.ls2307", &ls2307());
    let generic = parse_model(
        "generic",
        "oeco.light.rgbcw",
        &serde_json::from_str(include_str!(
            "../../../../../tests/fixtures/miot/oeco-rgbcw-v1.json"
        ))
        .unwrap(),
    );
    assert!(
        generic
            .device()
            .unique_light()
            .unwrap()
            .lighting()
            .unwrap()
            .color()
            .is_some()
    );
    assert!(test_plan(&group, [&patched, &generic]).unwrap().is_some());
}

#[test]
fn effective_range_falls_back_and_keeps_the_genuine_native_grid() {
    let native_grid = NumericRange::new(1700, 7000, 100).unwrap();
    let native = TemperatureInterval::from_grid(native_grid).unwrap();
    // A member bound that is off the native grid still yields a continuous
    // logical interval bounded by the explicit member interval.
    assert_eq!(
        effective_temperature_range(native, &[TemperatureInterval::new(2750, 6450).unwrap()]),
        TemperatureInterval::new(2750, 6450).unwrap()
    );
    // A disjoint member range keeps the native declaration.
    assert_eq!(
        effective_temperature_range(native, &[TemperatureInterval::new(1000, 1600).unwrap()]),
        native
    );
    // The genuine native binding stays on its own grid after parsing.
    let mut mutated = group3();
    mutated["services"][1]["properties"][2]["value-range"] = json!([1700, 7000, 100]);
    let group = parse_group(
        DeviceKey::new("xiaomi", "group-1"),
        "mijia.light.group3",
        &mutated,
    )
    .unwrap();
    assert_eq!(member_temperature(&group), native);
    assert_eq!(
        group.functions()[0]
            .lighting()
            .unwrap()
            .temperature()
            .unwrap()
            .range(),
        native_grid
    );
}
