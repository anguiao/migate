use super::*;

pub(in super::super) fn group_record(
    record_did: &str,
    group_did: &str,
    members: &[&str],
    physical: bool,
) -> Value {
    let member_ship = members
        .iter()
        .map(|did| ((*did).to_string(), serde_json::json!("1")))
        .collect::<serde_json::Map<_, _>>();
    serde_json::json!({
        "did": record_did,
        "name": "Native group",
        "model": "mijia.light.group3",
        "spec_type": "urn:miot-spec-v2:device:light:0000A001:mijia-group3:3:0000C802",
        "isOnline": true,
        "extra": {
            "member_list": {
                "group_did": group_did,
                "status": "1",
                "display_member_switch": 0,
                "member_ship": member_ship,
                "is_physical": physical
            }
        }
    })
}

pub(in super::super) fn group_instance() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/miot/mijia-group3-v3.json"
    ))
    .unwrap()
}

impl Rig {
    pub(in super::super) fn mesh_pair(restore: bool) -> Self {
        Self::light_catalog(
            restore,
            &["one", "two"].map(|did| (did, "yeelink.light.ml9")),
            &[],
        )
    }

    pub(in super::super) fn mesh_group_with_spares() -> Self {
        Self::lights(&[
            ("member-a", "yeelink.light.spot2"),
            ("member-b", "yeelink.light.spot2"),
            ("member-c", "yeelink.light.ml9"),
            ("member-d", "xiaomi.light.ceil04"),
        ])
        .with_group("group-record", "group-1", &["member-a", "member-b"], true)
    }

    pub(in super::super) fn add_hub_group(&mut self, did: &str) {
        self.data
            .push(SourceFixture::new(did, "mijia.light.group3", group_instance()).native);
    }

    pub(in super::super) fn ceiling_pair(restore: bool) -> Self {
        Self::light_catalog(
            restore,
            &[
                ("one", "xiaomi.light.ceil04"),
                ("two", "xiaomi.light.ceil04"),
            ],
            &[],
        )
    }

    pub(in super::super) fn with_group(
        self,
        record_did: &str,
        group_did: &str,
        members: &[&str],
        physical: bool,
    ) -> Self {
        let instance = group_instance();
        {
            let mut cloud = self.cloud.lock().unwrap();
            cloud
                .catalog_groups
                .push(group_record(record_did, group_did, members, physical));
            cloud
                .catalog_instances
                .insert(instance["type"].as_str().unwrap().into(), instance);
        }
        self
    }

    pub(in super::super) fn virtual_ceiling_group(restore: bool) -> Self {
        Self::ceiling_pair(restore).with_group("record-1", "group-1", &["one", "two"], false)
    }
}

pub(in super::super) fn ls2307_instance() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/miot/devcea-ls2307-v1.json"
    ))
    .unwrap()
}

pub(in super::super) const MEMBER_COLOR: crate::xiaomi::capability::PropertyBinding =
    crate::xiaomi::capability::PropertyBinding { siid: 4, piid: 1 };
pub(in super::super) const MEMBER_MODE: crate::xiaomi::capability::PropertyBinding =
    crate::xiaomi::capability::PropertyBinding { siid: 4, piid: 2 };

/// Two ls2307 members plus one native group3 relation. `member_mode` and
/// `member_power` seed the confirmed member observations.
pub(in super::super) fn repair_rig(member_mode: u64, member_power: bool) -> Rig {
    color_group_rig(&["member-a", "member-b"], member_mode, member_power)
}

pub(in super::super) fn color_group_rig(
    members: &[&str],
    member_mode: u64,
    member_power: bool,
) -> Rig {
    let lights = members
        .iter()
        .map(|did| (*did, "devcea.light.ls2307"))
        .collect::<Vec<_>>();
    lamp_rig(&lights, member_mode, member_power)
}

pub(in super::super) fn mixed_lamp_rig() -> Rig {
    lamp_rig(
        &[
            ("member-a", "devcea.light.ls2307"),
            ("member-b", "devcea.light.ls2307"),
            ("member-c", "yeelink.light.ml9"),
            ("member-d", "xiaomi.light.ceil04"),
        ],
        0,
        true,
    )
}

fn lamp_rig(lights: &[(&str, &str)], member_mode: u64, member_power: bool) -> Rig {
    let rig = Rig::lights(lights);
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.catalog_groups = vec![group_record(
            "group-record",
            "group-1",
            &["member-a", "member-b"],
            false,
        )];
        cloud.catalog_instances.insert(
            group_instance()["type"].as_str().unwrap().into(),
            group_instance(),
        );
        for did in std::iter::once("group-1").chain(lights.iter().map(|(did, _)| *did)) {
            cloud.online.insert(did.to_owned());
            for (siid, piid, value) in [
                (2, 1, json!(member_power)),
                (2, 2, json!(50)),
                (2, 3, json!(2700)),
            ] {
                cloud.raw_values.insert((did.into(), siid, piid), value);
            }
        }
        for &(did, model) in lights {
            if model == "yeelink.light.ml9" {
                cloud.raw_values.insert((did.into(), 2, 3), json!(3000));
            }
            if model != "devcea.light.ls2307" {
                continue;
            }
            cloud.raw_values.insert(
                (did.into(), MEMBER_COLOR.siid, MEMBER_COLOR.piid),
                json!(0x112233),
            );
            cloud.raw_values.insert(
                (did.into(), MEMBER_MODE.siid, MEMBER_MODE.piid),
                json!(member_mode),
            );
        }
    }
    rig
}

pub(in super::super) async fn repair_ready(c: &Control) {
    c.announce();
    until(|| {
        c.context
            .directory
            .borrow()
            .devices
            .get("group-1")
            .is_some_and(|slot| slot.work.is_some())
    })
    .await;
    until(|| {
        ["member-a", "member-b"].iter().all(|did| {
            c.context
                .directory
                .borrow()
                .devices
                .get(*did)
                .is_some_and(|slot| slot.work.is_some())
        })
    })
    .await;
    until(|| {
        c.context
            .physical(&DeviceKey::new("xiaomi", "group-1"))
            .is_some_and(|physical| physical.availability() == Availability::Available)
    })
    .await;
    until(|| {
        ["member-a", "member-b"].iter().all(|did| {
            function(&c.context, did, "light:2")
                .snapshot()
                .lighting()
                .is_some_and(|state| state.mode.is_some() && state.color.is_some())
        })
    })
    .await;
    until(|| {
        let state = function(&c.context, "group-1", "light:2").snapshot();
        state.power() != Some(Power::Unknown)
            && state.lighting().is_some_and(|light| {
                light.brightness_percent.is_some() && light.temperature_kelvin.is_some()
            })
    })
    .await;
}

pub(in super::super) fn confirm_group_members(c: &Control, members: &[&str]) {
    use crate::xiaomi::mijia::{
        CloudCatalogDevice, CloudDeviceCatalog, CloudGroupMembership, CloudGroupStatus,
    };

    let mut directory = c.context.directory.borrow_mut();
    let group = directory
        .confirmed_groups()
        .into_iter()
        .find(|group| group.membership.group_did == "group-1")
        .unwrap();
    let catalog = CloudDeviceCatalog {
        devices: vec![CloudCatalogDevice {
            did: group.record_did,
            name: group.name,
            model: group.model,
            instance_type: group.instance_type,
            online: group.online,
            group: CloudGroupStatus::Confirmed(CloudGroupMembership {
                group_did: group.membership.group_did,
                is_physical: group.membership.is_physical,
                members: members.iter().map(|did| (*did).to_owned()).collect(),
            }),
            split: None,
        }],
    };
    let scope = directory.scope.clone().unwrap();
    directory.confirm_catalog(&catalog, &scope);
}
