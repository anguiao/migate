use super::super::*;
use crate::{
    device::{DeviceKey, FunctionKey, RelayMode},
    xiaomi::capability::tests::source::SourceFixture,
};
use std::collections::BTreeMap;

fn fixture(id: &str, single: bool, name: &str) -> SourceFixture {
    let (model, json) = if single {
        (
            "zimi.switch.dhkg01",
            include_str!("../../../tests/fixtures/miot/zimi-dhkg01-v2.json"),
        )
    } else {
        (
            "zimi.switch.dhkg05",
            include_str!("../../../tests/fixtures/miot/zimi-dhkg05-v1.json"),
        )
    };
    let mut fixture = SourceFixture::new(id, model, serde_json::from_str(json).unwrap());
    fixture.raw.name = Some(name.into());
    fixture
}

fn make_plan(
    current: &CommittedConfiguration,
    fixture: SourceFixture,
    home: &str,
    modes: &[(u32, RelayMode)],
    splits: Vec<SplitDevice>,
) -> Plan {
    let key = fixture.raw.key.clone();
    let facts = SourceFacts {
        scope: Some(Scope {
            uid: "account".into(),
            home_id: home.into(),
        }),
        devices: vec![SourceDevice {
            description: fixture.into(),
            fresh: true,
        }],
        relations: vec![],
        split_devices: splits,
        relay_modes: modes
            .iter()
            .map(|(siid, mode)| {
                (
                    FunctionKey::new(key.clone(), format!("relay:{siid}")),
                    *mode,
                )
            })
            .collect(),
    };
    let identities = if current.scope != facts.scope || current.device(&key).is_none() {
        BTreeMap::from([(key, uuid::Uuid::new_v4().simple().to_string())])
    } else {
        BTreeMap::new()
    };
    plan(
        PlanInput {
            current: std::rc::Rc::new(current.clone()),
            current_derived: &current.derive(),
            facts,
            new_identities: identities,
        },
        |functions, battery| {
            crate::matter::fixed_shape_with_battery(functions.iter().copied(), battery)
        },
    )
    .unwrap()
}

#[test]
fn relay_settings_survive_same_home_refresh_but_reset_on_home_changes() {
    let name = "很长的客厅墙壁开关名称继续延长";
    let multi = fixture("panel", false, name);
    let splits = vec![SplitDevice {
        did: "split-left".into(),
        parent_did: "panel".into(),
        siid: 2,
        name: Some("Left light".into()),
    }];
    let first = make_plan(
        &CommittedConfiguration::empty(),
        multi.clone(),
        "home-a",
        &[],
        splits.clone(),
    );
    assert!(first.derived.published_relays.is_empty());
    assert!(
        !first
            .derived
            .published
            .contains(&DeviceKey::new("xiaomi", "panel"))
    );
    assert_eq!(first.configuration.relay_channels.len(), 3);
    let get = |configuration: &CommittedConfiguration, siid: u32| {
        configuration
            .relay_channels
            .iter()
            .find(|channel| {
                channel.scope.home_id == "home-a" && channel.key.id == format!("relay:{siid}")
            })
            .unwrap()
            .clone()
    };
    assert_eq!(get(&first.configuration, 2).label, "Left light");
    let middle = get(&first.configuration, 3);
    let right = get(&first.configuration, 4);
    assert!(middle.label.len() <= 32 && middle.label.ends_with(" (3)"));
    assert!(right.label.len() <= 32 && right.label.ends_with(" (4)"));
    assert_ne!(middle.label, right.label);
    let wired = [
        (2, RelayMode::Wired),
        (3, RelayMode::Wired),
        (4, RelayMode::Wired),
    ];
    let second = make_plan(
        &first.configuration,
        multi.clone(),
        "home-a",
        &wired,
        splits.clone(),
    );
    assert_eq!(second.derived.published_relays.len(), 3);
    assert!(second.rebuild);
    assert_eq!(
        second.configuration.root_version,
        first.configuration.root_version + 1
    );
    let stored = second.configuration;
    let refresh = make_plan(
        &stored,
        fixture("panel", false, "New panel name"),
        "home-a",
        &[],
        vec![],
    );
    assert_eq!(refresh.derived.published_relays.len(), 3);
    assert_eq!(get(&refresh.configuration, 3), get(&stored, 3));
    let hidden = make_plan(
        &refresh.configuration,
        multi.clone(),
        "home-a",
        &[(3, RelayMode::Wireless)],
        splits.clone(),
    );
    assert_eq!(hidden.derived.published_relays.len(), 2);
    assert_eq!(get(&hidden.configuration, 3).endpoint, middle.endpoint);
    let all_hidden = make_plan(
        &hidden.configuration,
        multi.clone(),
        "home-a",
        &[(2, RelayMode::Wireless), (4, RelayMode::Wireless)],
        splits.clone(),
    );
    assert!(all_hidden.derived.published_relays.is_empty());
    assert!(all_hidden.derived.published.is_empty());
    let restored = make_plan(
        &all_hidden.configuration,
        multi.clone(),
        "home-a",
        &wired,
        splits.clone(),
    );
    assert_eq!(restored.derived.published_relays.len(), 3);
    assert_eq!(get(&restored.configuration, 3).unique_id, middle.unique_id);
    assert_eq!(get(&restored.configuration, 3).label, middle.label);
    let home_b = make_plan(
        &restored.configuration,
        multi.clone(),
        "home-b",
        &wired,
        splits.clone(),
    );
    let b = home_b
        .configuration
        .relay_channels
        .iter()
        .find(|channel| channel.scope.home_id == "home-b" && channel.key.id == "relay:3")
        .unwrap();
    assert_ne!(b.endpoint, middle.endpoint);
    assert_ne!(b.unique_id, middle.unique_id);
    let back = make_plan(&home_b.configuration, multi, "home-a", &wired, splits);
    assert!(get(&back.configuration, 3).endpoint > home_b.configuration.max_endpoint);
    assert_ne!(get(&back.configuration, 3).unique_id, middle.unique_id);
    assert_eq!(
        back.derived.published_relays,
        restored.derived.published_relays
    );
    assert!(get(&restored.configuration, 3).configuration_version > middle.configuration_version);
}

#[test]
fn single_relay_uses_panel_name_even_when_a_split_name_exists() {
    let split = SplitDevice {
        did: "alias".into(),
        parent_did: "single".into(),
        siid: 2,
        name: Some("Other name".into()),
    };
    let plan = make_plan(
        &CommittedConfiguration::empty(),
        fixture("single", true, "Entrance"),
        "home-a",
        &[(2, RelayMode::Wired)],
        vec![split],
    );
    assert_eq!(plan.configuration.relay_channels[0].label, "Entrance");
    assert_eq!(plan.derived.published_relays.len(), 1);
}

#[test]
fn multi_key_panel_with_only_one_valid_relay_keeps_split_or_numbered_name() {
    let mut instance = fixture("panel", false, "Panel").raw.instance;
    for service in instance["services"].as_array_mut().unwrap() {
        if [3, 4].contains(&service["iid"].as_u64().unwrap()) {
            service["properties"][1]["access"] = serde_json::json!(["write", "notify"]);
        }
    }
    let mut multi = SourceFixture::new("panel", "zimi.switch.dhkg05", instance);
    multi.raw.name = Some("Panel".into());
    assert_eq!(multi.device().functions().len(), 1);
    assert_eq!(
        multi
            .device()
            .recognition()
            .diagnostics()
            .iter()
            .filter(|issue| issue.target().starts_with("relay:"))
            .count(),
        2
    );
    let split = SplitDevice {
        did: "left".into(),
        parent_did: "panel".into(),
        siid: 2,
        name: Some("Left load".into()),
    };
    let named = make_plan(
        &CommittedConfiguration::empty(),
        multi.clone(),
        "home-a",
        &[],
        vec![split],
    );
    assert_eq!(named.configuration.relay_channels[0].label, "Left load");
    let unnamed = make_plan(
        &CommittedConfiguration::empty(),
        multi,
        "home-a",
        &[],
        vec![],
    );
    assert_eq!(unnamed.configuration.relay_channels[0].label, "Panel (2)");
}
