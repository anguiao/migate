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
            current: std::rc::Rc::new(current.clone()),
            current_derived: &current.derive(),
            facts: SourceFacts {
                scope: Some(scope("account", "home")),
                split_devices,
                ..Default::default()
            },
            new_identities: Default::default(),
        },
        |functions, battery| matter::fixed_shape_with_battery(functions.iter().copied(), battery),
    )
    .unwrap();
    store.devices().commit_topology(
        &current,
        &plan.configuration,
        &plan.confirmed_admissions,
        None,
    )?;
    Ok(plan.configuration)
}

#[test]
fn replacing_the_home_split_directory_rolls_back_as_one_change() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let study = split("study-left", "study-panel", 2, Some("Study"));
    let initial = apply_directory(
        &store,
        vec![split("hall-left", "hall-panel", 2, None), study.clone()],
    )
    .unwrap();
    let replacement = vec![
        split("kitchen-left", "kitchen-panel", 2, Some("Kitchen")),
        study,
    ];

    let mut db = open_database(store.path());
    db.batch_execute(
        "CREATE TRIGGER reject_replacement AFTER UPDATE OF settings_json ON home_configuration
         BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;",
    )
    .unwrap();
    let error = apply_directory(&store, replacement.clone()).unwrap_err();
    assert_eq!(
        error.source().unwrap().to_string(),
        "SQLite statement failed"
    );
    assert_eq!(load(&store), initial);

    db.batch_execute("DROP TRIGGER reject_replacement").unwrap();
    apply_directory(&store, replacement.clone()).unwrap();
    assert_eq!(load(&store).split_devices, replacement);

    apply_directory(&store, Vec::new()).unwrap();
    assert!(load(&store).split_devices.is_empty());
}

#[test]
fn equivalent_split_directories_skip_writes_regardless_of_catalog_order() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let mut splits = vec![
        split("a", "panel", 2, Some("Left")),
        split("b", "panel", 3, None),
    ];
    let initial = apply_directory(&store, splits.clone()).unwrap();
    open_database(store.path())
        .batch_execute(
            "CREATE TRIGGER reject_update BEFORE UPDATE ON home_configuration
               BEGIN SELECT RAISE(ABORT, 'unexpected directory write'); END;",
        )
        .unwrap();

    splits.reverse();
    apply_directory(&store, splits).unwrap();
    assert_eq!(load(&store), initial);
}
