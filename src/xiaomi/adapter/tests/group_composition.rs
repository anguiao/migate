//! Group composition with standard RGB and model-specific color bindings.
use super::*;
use crate::device::{Capability, LightMode, LightTarget, Rgb};

fn generic_rgb() -> Value {
    serde_json::from_str(include_str!(
        "../../../../tests/fixtures/miot/oeco-rgbcw-v1.json"
    ))
    .unwrap()
}

fn group_rig(lights: &[(&str, &str, Value)], physical: bool) -> Rig {
    let rig = Rig::custom_lights(lights).with_group(
        "group-record",
        "group-1",
        &["member-a", "member-b"],
        physical,
    );
    let mut cloud = rig.cloud.lock().unwrap();
    for did in lights.iter().map(|(did, _, _)| *did).chain(["group-1"]) {
        cloud.online.insert(did.into());
        for (siid, piid, value) in [(2, 1, json!(true)), (2, 2, json!(50)), (2, 3, json!(3000))] {
            cloud.raw_values.insert((did.into(), siid, piid), value);
        }
    }
    drop(cloud);
    rig
}

#[test]
fn group_install_uses_the_latest_confirmed_name_after_a_held_description_load() {
    let rig = group_rig(
        &[
            ("member-a", "oeco.light.rgbcw", generic_rgb()),
            ("member-b", "oeco.light.rgbcw", generic_rgb()),
        ],
        false,
    );
    let (release, held) = flume::unbounded();
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.catalog_groups[0]["name"] = json!("Original group");
        cloud
            .instance_gates
            .insert(group_instance()["type"].as_str().unwrap().into(), held);
    }
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| {
            c.context
                .directory
                .borrow()
                .devices
                .get("group-1")
                .is_some_and(|slot| slot.loading.is_some())
        })
        .await;
        c.cloud.lock().unwrap().catalog_groups[0]["name"] = json!("Current group");
        c.context.request_sync();
        until(|| {
            c.context
                .directory
                .borrow()
                .group("group-1")
                .is_some_and(|group| group.name.as_deref() == Some("Current group"))
        })
        .await;
        release.send(()).unwrap();
        let key = DeviceKey::new("xiaomi", "group-1");
        until(|| {
            c.publication
                .current()
                .configuration
                .device(&key)
                .is_some_and(|device| device.native.is_some())
        })
        .await;
        assert_eq!(
            c.publication
                .current()
                .configuration
                .device(&key)
                .unwrap()
                .label,
            "Current group"
        );
    }));
}

#[test]
fn incomplete_member_or_group_description_holds_the_batch_until_both_recover() {
    let [before_upgrade, after_upgrade] = SourceFixture::strip6("member-c");
    let rig = group_rig(
        &[
            ("member-a", "oeco.light.rgbcw", generic_rgb()),
            ("member-b", "oeco.light.rgbcw", generic_rgb()),
            (
                "member-c",
                "yeelink.light.strip6",
                before_upgrade.raw.instance,
            ),
            ("member-d", "oeco.light.rgbcw", generic_rgb()),
        ],
        false,
    );
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| c.context.group_repair("group-1").is_some()).await;
        let before = c.store.devices().load_configuration().unwrap();
        let rules = c.context.graph.borrow().rules.clone();
        let old_member = c.context.directory.borrow().devices["member-c"]
            .work
            .clone()
            .unwrap();
        // C joins A while its new strip6 description is temporarily unreadable.
        let revised = after_upgrade.raw.instance;
        let urn = revised["type"].as_str().unwrap();
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.instance_types.insert("member-c".into(), urn.into());
            cloud
                .catalog_instances
                .insert(urn.into(), json!({"type": urn, "services": [{}]}));
            cloud.members.push("two".into());
            cloud.catalog_groups = vec![
                group_record("group-record", "group-1", &["member-a", "member-c"], false),
                group_record("new-record", "new-group", &["member-b", "member-d"], false),
            ];
        }
        c.context.request_sync();
        until(|| {
            c.context.directory.borrow().devices["member-c"]
                .description_problem()
                .is_some()
        })
        .await;
        until(|| {
            c.context
                .directory
                .borrow()
                .confirmed_groups()
                .iter()
                .any(|group| {
                    group.membership.group_did == "group-1"
                        && group.membership.members == ["member-a", "member-c"]
                })
        })
        .await;
        until(|| {
            let directory = c.context.directory.borrow();
            ["two", "new-group"].iter().all(|did| {
                directory
                    .devices
                    .get(*did)
                    .is_some_and(|slot| slot.latest_description.is_some())
            })
        })
        .await;
        // The new group and the unrelated outlet wait for C to recover.
        assert_eq!(c.store.devices().load_configuration().unwrap(), before);
        assert!(
            !c.publication
                .current()
                .derived
                .published
                .contains(&DeviceKey::new("xiaomi", "two"))
        );
        assert!(
            !c.publication
                .current()
                .derived
                .groups
                .contains_key("new-group")
        );
        assert_eq!(c.context.graph.borrow().rules, rules);
        assert!(Rc::ptr_eq(
            &old_member,
            c.context.directory.borrow().devices["member-c"]
                .work
                .as_ref()
                .unwrap()
        ));
        c.cloud.lock().unwrap().catalog_groups[0]["spec_type"] = Value::Null;
        c.context.request_sync();
        until(|| {
            c.context
                .directory
                .borrow()
                .group("group-1")
                .is_some_and(|group| group.instance_type.is_none())
        })
        .await;
        c.cloud
            .lock()
            .unwrap()
            .catalog_instances
            .insert(urn.into(), revised.clone());
        c.context.request_sync();
        until(|| {
            let directory = c.context.directory.borrow();
            directory.devices["member-c"]
                .latest_description
                .as_ref()
                .is_some_and(|description| description.raw.instance_type == urn)
                && directory
                    .group("group-1")
                    .is_some_and(|group| group.instance_type.is_none())
        })
        .await;
        assert_eq!(c.store.devices().load_configuration().unwrap(), before);
        assert_eq!(c.context.graph.borrow().rules, rules);
        assert!(c.context.group_repair("group-1").is_some());
        c.cloud.lock().unwrap().catalog_groups[0] =
            group_record("group-record", "group-1", &["member-a", "member-c"], false);
        c.context.request_sync();
        until(|| {
            c.publication
                .current()
                .configuration
                .descriptions
                .iter()
                .any(|raw| raw.key.id == "member-c" && raw.instance_type == urn)
                && c.context.graph.borrow().rules["group-1"].members.len() == 2
                && c.publication
                    .current()
                    .derived
                    .published
                    .contains(&DeviceKey::new("xiaomi", "two"))
                && c.publication
                    .current()
                    .derived
                    .groups
                    .contains_key("new-group")
        })
        .await;
        assert!(c.context.group_repair("new-group").is_some());
        let after = c.store.devices().load_configuration().unwrap();
        assert_eq!(
            after
                .descriptions
                .iter()
                .find(|raw| raw.key.id == "member-c")
                .unwrap()
                .instance,
            revised
        );
        for (did, members) in [
            ("group-1", ["member-a", "member-c"]),
            ("new-group", ["member-b", "member-d"]),
        ] {
            let group = after
                .groups
                .iter()
                .find(|group| group.group_did == did)
                .unwrap();
            assert_eq!(group.members, members);
        }
        assert_eq!(
            after
                .device(&DeviceKey::new("xiaomi", "member-c"))
                .unwrap()
                .endpoint,
            before
                .device(&DeviceKey::new("xiaomi", "member-c"))
                .unwrap()
                .endpoint
        );
        assert!(c.context.diagnostics().pending.iter().all(|pending| {
            pending.did != "member-c" || !pending.reason.contains("invalid MIoT description")
        }));
    }));
}

#[test]
fn mixed_group_dispatches_standard_and_model_specific_color_bindings() {
    let rig = group_rig(
        &[
            ("member-a", "devcea.light.ls2307", ls2307_instance()),
            ("member-b", "oeco.light.rgbcw", generic_rgb()),
        ],
        true,
    );
    {
        let mut cloud = rig.cloud.lock().unwrap();
        for (did, siid, piid, value) in [
            ("member-a", 4, 1, json!(0x112233)),
            ("member-a", 4, 2, json!(0)),
            ("member-b", 2, 4, json!(0x334455)),
        ] {
            cloud.raw_values.insert((did.into(), siid, piid), value);
        }
    }
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| c.context.group_repair("group-1").is_some()).await;
        let group = function(&c.context, "group-1", "light:2");
        let member = function(&c.context, "member-a", "light:2");
        let generic = function(&c.context, "member-b", "light:2");
        until(|| {
            group.snapshot().power() == Some(Power::On)
                && member.snapshot().power() == Some(Power::On)
                && generic.snapshot().power() == Some(Power::On)
                && member.snapshot().lighting().unwrap().mode == Some(LightMode::Temperature)
        })
        .await;
        let current = c.publication.current();
        let member_key = DeviceKey::new("xiaomi", "member-a");
        assert!(!current.derived.published.contains(&member_key));
        assert!(
            !current
                .derived
                .published
                .contains(&DeviceKey::new("xiaomi", "member-b"))
        );
        assert!(
            group
                .description()
                .capabilities()
                .contains(&Capability::ColorRgb)
        );
        let plan = current.derived.served[&DeviceKey::new("xiaomi", "group-1")]
            .repair
            .as_ref()
            .unwrap();
        assert_eq!(
            plan.members
                .iter()
                .map(|member| (member.device.id.as_str(), member.id.as_str()))
                .collect::<Vec<_>>(),
            [("member-a", "light:2"), ("member-b", "light:2")]
        );
        let action = group
            .begin_light_action(
                LightTarget::rgb(None, Rgb::from_packed(0xaabbcc).unwrap()),
                false,
            )
            .unwrap();
        action.accepted().await.unwrap();
        until(|| {
            let cloud = c.cloud.lock().unwrap();
            let writes = cloud.numeric_writes.iter().flat_map(|(items, _)| items);
            let writes = writes.collect::<Vec<_>>();
            [
                ("member-a", 4, 1, 0xaabbcc),
                ("member-a", 4, 2, 1),
                ("member-b", 2, 4, 0xaabbcc),
            ]
            .iter()
            .all(|(did, siid, piid, value)| {
                writes.iter().any(|item| {
                    item["did"] == *did
                        && item["siid"] == *siid
                        && item["piid"] == *piid
                        && item["value"] == *value
                })
            })
        })
        .await;
        let work = c.context.directory.borrow().devices["member-a"]
            .work
            .clone()
            .unwrap();
        work.notify_value(MEMBER_COLOR, &json!(0x00ff00), false, false);
        work.notify_value(MEMBER_MODE, &json!(1), false, false);
        c.context.refresh_group_states("member-a");
        let snapshot = group.snapshot();
        assert_eq!(snapshot.power(), Some(Power::On));
        let lighting = snapshot.lighting().unwrap();
        assert_eq!(lighting.brightness_percent, Some(50.0));
        assert_eq!(lighting.color, Rgb::from_packed(0x00ff00));
        assert_eq!(lighting.mode, Some(LightMode::Rgb));
        let writes = c.cloud.lock().unwrap();
        assert!(
            !writes
                .numeric_writes
                .iter()
                .flat_map(|(items, _)| items)
                .any(|item| item["did"] == "group-1" && item["siid"] == 4 && item["piid"] == 1)
        );
    }));
}

#[test]
fn native_rgb_uses_its_own_interface_even_with_an_unresolved_member() {
    let rig = Rig::light_catalog(
        false,
        &[
            ("one", "devcea.light.ls2307"),
            ("two", "yeelink.light.strip6"),
        ],
        &[],
    );
    let missing_urn = rig
        .data
        .iter()
        .find(|native| native.device().key().id == "one")
        .unwrap()
        .instance_type()
        .to_owned();
    let native: Value = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/miot/mijia-group4-v3.json"
    ))
    .unwrap();
    {
        let mut cloud = rig.cloud.lock().unwrap();
        let mut group = group_record("record", "group-1", &["one", "two"], true);
        group["model"] = json!("mijia.light.group4");
        group["spec_type"] = native["type"].clone();
        cloud.catalog_groups = vec![group];
        cloud
            .catalog_instances
            .insert(native["type"].as_str().unwrap().into(), native);
        cloud.instance_status.insert(missing_urn, 500);
        cloud.online.insert("group-1".into());
        for (siid, piid, value) in [
            (2, 1, json!(true)),
            (2, 2, json!(50)),
            (2, 3, json!(3000)),
            (2, 4, json!(0x112233)),
        ] {
            cloud
                .raw_values
                .insert(("group-1".into(), siid, piid), value);
        }
    }
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| {
            c.context
                .graph
                .borrow()
                .rules
                .get("group-1")
                .is_some_and(|rule| rule.members.iter().any(|member| member.device.id == "two"))
        })
        .await;
        let group = function(&c.context, "group-1", "light:2");
        until(|| group.snapshot().power() == Some(Power::On)).await;
        let current = c.publication.current();
        let served = &current.derived.served[&DeviceKey::new("xiaomi", "group-1")];
        assert!(group.description().supports_rgb());
        assert!(served.repair.is_none());
        assert!(served.repair_reason.is_none());
        let rule = &current.derived.rules["group-1"];
        assert_eq!(rule.confirmed_members, 2);
        assert_eq!(rule.members.len(), 1);
        assert!(
            current.derived.member_issues["group-1"][0]
                .contains("member one description is missing")
        );
        group
            .begin_light_action(
                LightTarget::rgb(None, Rgb::from_packed(0xaabbcc).unwrap()),
                true,
            )
            .unwrap()
            .accepted()
            .await
            .unwrap();
        let cloud = c.cloud.lock().unwrap();
        let writes = cloud
            .numeric_writes
            .iter()
            .flat_map(|(items, _)| items)
            .collect::<Vec<_>>();
        assert!(writes.iter().any(|item| item["did"] == "group-1"
            && item["siid"] == 2
            && item["piid"] == 4
            && item["value"] == 0xaabbcc));
        assert!(writes.iter().all(|item| item["did"] == "group-1"));
    }));
}
