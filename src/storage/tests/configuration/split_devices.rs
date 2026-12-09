use super::{load, open_database, scope};
use crate::{
    configuration::{self, CommittedConfiguration, PlanInput, SourceFacts, SplitDevice},
    matter,
    storage::{StorageError, Store},
};
use diesel::connection::SimpleConnection;
use std::error::Error as _;

fn split(did: &str, parent_did: &str, siid: u32, name: Option<&str>) -> SplitDevice {
    SplitDevice {
        did: did.into(),
        parent_did: parent_did.into(),
        siid,
        name: name.map(str::to_owned),
    }
}

fn apply_directory(
    store: &Store,
    split_devices: Vec<SplitDevice>,
) -> Result<CommittedConfiguration, StorageError> {
    let current = load(store);
    let plan = configuration::plan(
        PlanInput {
            current: &current,
            current_derived: &current.derive(),
            facts: SourceFacts {
                scope: Some(scope("account", "home")),
                split_devices,
                ..Default::default()
            },
            revoked: Default::default(),
            new_identities: Default::default(),
        },
        |functions, battery| matter::fixed_shape_with_battery(functions.iter().copied(), battery),
    )
    .unwrap();
    store.devices().commit_configuration(
        &current,
        &plan.configuration,
        &plan.confirmed_admissions,
        &plan.clear_revocations,
        None,
    )?;
    Ok(plan.configuration)
}

#[test]
fn moving_a_split_releases_its_old_channel_before_a_new_alias_uses_it() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let stable = split("stable", "panel", 3, Some("Original"));
    let initial =
        apply_directory(&store, vec![split("b", "panel", 2, None), stable.clone()]).unwrap();
    let replacement = vec![
        split("a", "panel", 2, Some("Left")),
        split("b", "other", 2, Some("Right")),
        stable.clone(),
    ];

    let mut db = open_database(store.path());
    db.batch_execute(
        "CREATE TRIGGER reject_moved_split BEFORE INSERT ON split_device WHEN NEW.did = 'b'
         BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;",
    )
    .unwrap();
    let error = apply_directory(&store, replacement.clone()).unwrap_err();
    assert_eq!(
        error.source().unwrap().to_string(),
        "SQLite statement failed"
    );
    assert_eq!(load(&store), initial);

    db.batch_execute("DROP TRIGGER reject_moved_split").unwrap();
    apply_directory(&store, replacement.clone()).unwrap();
    assert_eq!(load(&store).split_devices, replacement);

    let swapped = vec![
        split("a", "other", 2, Some("Left")),
        split("b", "panel", 2, Some("Right")),
        stable,
    ];
    apply_directory(&store, swapped.clone()).unwrap();
    assert_eq!(load(&store).split_devices, swapped);
}

#[test]
fn renaming_a_split_updates_only_its_name_column_and_keeps_other_rows() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let unchanged = split("b", "panel", 3, Some("Other"));
    apply_directory(
        &store,
        vec![split("a", "panel", 2, Some("Original")), unchanged.clone()],
    )
    .unwrap();
    open_database(store.path())
        .batch_execute(
            "CREATE TRIGGER reject_relation_update BEFORE UPDATE OF did, parent_did, siid ON split_device
               BEGIN SELECT RAISE(ABORT, 'relation rewrite'); END;
             CREATE TRIGGER reject_other_update BEFORE UPDATE ON split_device WHEN NEW.did <> 'a'
               BEGIN SELECT RAISE(ABORT, 'unrelated rewrite'); END;
             CREATE TRIGGER reject_insert BEFORE INSERT ON split_device
               BEGIN SELECT RAISE(ABORT, 'relation insert'); END;
             CREATE TRIGGER reject_delete BEFORE DELETE ON split_device
               BEGIN SELECT RAISE(ABORT, 'relation delete'); END;",
        )
        .unwrap();

    for name in [Some("Changed"), None] {
        let renamed = split("a", "panel", 2, name);
        let records = vec![renamed, unchanged.clone()];
        assert_eq!(
            apply_directory(&store, records.clone())
                .unwrap()
                .split_devices,
            records,
        );
        assert_eq!(load(&store).split_devices, records);
    }
}
