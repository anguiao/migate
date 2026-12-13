use super::super::relations::Relations;
use crate::configuration::Scope;
use crate::xiaomi::mijia::{
    CloudCatalogDevice, CloudDeviceCatalog, CloudGroupMembership, CloudGroupStatus,
};

const LIGHTS: [&str; 2] = ["member-1", "member-2"];

fn scope() -> Scope {
    Scope {
        uid: "account".into(),
        home_id: "home".into(),
    }
}

fn membership(group_did: &str, members: &[&str], physical: bool) -> CloudGroupMembership {
    CloudGroupMembership {
        group_did: group_did.into(),
        is_physical: physical,
        members: members.iter().map(|did| (*did).to_string()).collect(),
    }
}

fn device(did: &str, group: CloudGroupStatus) -> CloudCatalogDevice {
    CloudCatalogDevice {
        did: did.into(),
        name: Some(did.into()),
        model: "mijia.light.group3".into(),
        instance_type: Some(
            "urn:miot-spec-v2:device:light:0000A001:mijia-group3:3:0000C802".into(),
        ),
        online: true,
        group,
        split: None,
    }
}

fn catalog(devices: Vec<CloudCatalogDevice>) -> CloudDeviceCatalog {
    CloudDeviceCatalog { devices }
}

#[test]
fn present_record_with_missing_membership_keeps_the_last_relation() {
    for status in [CloudGroupStatus::NotGroup, CloudGroupStatus::Failed] {
        let mut relations = Relations::default();
        relations.apply(
            &catalog(vec![device(
                "outer-1",
                CloudGroupStatus::Confirmed(membership("group-1", &LIGHTS, true)),
            )]),
            &scope(),
        );
        let update = relations.apply(&catalog(vec![device("outer-1", status)]), &scope());
        assert_eq!(update.active.len(), 1, "last relation must be preserved");
        assert!(update.deactivated.is_empty());
        assert_eq!(update.errors.len(), 1);
        assert_eq!(update.active[0].membership.group_did, "group-1");
        assert!(update.active[0].error.is_some());
    }
}

#[test]
fn confirmed_empty_withdraws_while_the_record_remains_reserved() {
    let mut relations = Relations::default();
    relations.apply(
        &catalog(vec![device(
            "group-1",
            CloudGroupStatus::Confirmed(membership("group-1", &LIGHTS, false)),
        )]),
        &scope(),
    );
    let update = relations.apply(
        &catalog(vec![device(
            "group-1",
            CloudGroupStatus::Confirmed(membership("group-1", &[], false)),
        )]),
        &scope(),
    );
    assert!(update.active.is_empty());
    assert_eq!(
        update
            .deactivated
            .iter()
            .map(|group| group.membership.group_did.as_str())
            .collect::<Vec<_>>(),
        ["group-1"]
    );
    assert!(update.errors.is_empty(), "empty is not a parse failure");
    // The reserved record is still associated with its outer DID, so a later
    // present-but-invalid record is not mistaken for an absent group.
    let update = relations.apply(
        &catalog(vec![device("group-1", CloudGroupStatus::Failed)]),
        &scope(),
    );
    assert!(relations.get("group-1").is_some());
    assert!(!update.errors.is_empty());
    assert!(update.deactivated.is_empty());
    assert!(update.active.is_empty());
}

#[test]
fn a_listed_group_keeps_its_members_until_its_record_leaves_the_home() {
    let mut relations = Relations::default();
    relations.apply(
        &catalog(vec![device(
            "record",
            CloudGroupStatus::Confirmed(membership("group", &LIGHTS, true)),
        )]),
        &scope(),
    );
    assert!(
        relations
            .remove_departed(
                &scope(),
                &["record".into(), "member-1".into(), "member-2".into()].into()
            )
            .is_empty()
    );
    let missing = relations.apply(&catalog(vec![]), &scope());
    assert_eq!(missing.active[0].membership.members, LIGHTS);
    assert_eq!(missing.errors.len(), 1);
    assert_eq!(
        relations.remove_departed(&scope(), &LIGHTS.map(String::from).into()),
        ["group"]
    );
    assert!(relations.get("group").is_none());
}

#[test]
fn first_time_empty_group_waits_for_confirmed_members() {
    let mut relations = Relations::default();
    let update = relations.apply(
        &catalog(vec![device(
            "group-1",
            CloudGroupStatus::Confirmed(membership("group-1", &[], false)),
        )]),
        &scope(),
    );
    assert!(update.active.is_empty());
    assert!(update.deactivated.is_empty());
    assert!(update.errors.is_empty());
    // A later read failure still has no confirmed membership to restore.
    let update = relations.apply(
        &catalog(vec![device("group-1", CloudGroupStatus::Failed)]),
        &scope(),
    );
    assert!(update.active.is_empty());
    assert!(update.errors.is_empty());
}

#[test]
fn nested_group_members_produce_a_diagnostic_without_hiding() {
    let mut relations = Relations::default();
    let outer = device(
        "outer",
        CloudGroupStatus::Confirmed(membership("outer", &["inner", "member-3"], false)),
    );
    // A failed read must still identify the retained relation as a group.
    for inner in [
        CloudGroupStatus::Confirmed(membership("inner", &LIGHTS, false)),
        CloudGroupStatus::Failed,
    ] {
        let update = relations.apply(
            &catalog(vec![outer.clone(), device("inner-record", inner)]),
            &scope(),
        );
        assert_eq!(update.active.len(), 1);
        assert_eq!(update.active[0].membership.group_did, "inner");
        assert!(update.errors.iter().any(|(did, reason)| {
            did == "outer" && reason == "nested group members are not supported"
        }));
    }
    // Once the complete directory removes the inner group, its old identity
    // must not keep rejecting an otherwise valid relation with an unknown member.
    assert_eq!(
        relations.remove_departed(&scope(), &["outer".into()].into()),
        ["inner"]
    );
    let update = relations.apply(&catalog(vec![outer]), &scope());
    assert_eq!(update.active.len(), 1);
    assert_eq!(update.active[0].membership.group_did, "outer");
    assert!(update.errors.is_empty());
}

#[test]
fn home_switch_scopes_successful_confirmation_and_drops_old_home_retention() {
    let mut relations = Relations::default();
    relations.apply(
        &catalog(vec![device(
            "record-1",
            CloudGroupStatus::Confirmed(membership("group-1", &LIGHTS, false)),
        )]),
        &scope(),
    );
    let other = Scope {
        uid: "account".into(),
        home_id: "other".into(),
    };
    // A present record without a confirmable member list cannot keep an
    // old-home relation alive in the new home.
    let update = relations.apply(
        &catalog(vec![device("record-1", CloudGroupStatus::Failed)]),
        &other,
    );
    assert!(update.active.is_empty());
    assert!(update.deactivated.is_empty());
    // A successful confirmation in the new home uses the current scope, so a
    // later native fetch is not discarded by a stale scope guard.
    let update = relations.apply(
        &catalog(vec![device(
            "record-1",
            CloudGroupStatus::Confirmed(membership("group-1", &LIGHTS, false)),
        )]),
        &other,
    );
    assert_eq!(update.active.len(), 1);
    assert_eq!(update.active[0].scope.home_id, "other");
}
