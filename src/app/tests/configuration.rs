use super::{outlet, status};
use crate::storage::tests::database::open_database;
use crate::{
    app::App, storage::Store, terminal::bridge::Context,
    xiaomi::adapter::tests::app_source::AppSource,
};
use diesel::{connection::SimpleConnection, prelude::*, sql_query, sql_types::Text};
use futures_lite::future::block_on;
use std::rc::Rc;

#[test]
fn apply_shares_the_saved_configuration_and_graph_with_the_source() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let source = AppSource::new(&store, Some(outlet()));
    let app = App::open(source.handle.clone(), store.clone());
    let before = app.current();
    source.directory_name(outlet().key(), "Updated catalog name");
    let plan = app.plan().unwrap().unwrap();
    app.apply(app.prepare(plan)).unwrap();
    let current = app.current();
    assert!(!Rc::ptr_eq(&current, &before));
    assert!(Rc::ptr_eq(
        &source.handle.configuration(),
        &current.configuration
    ));
    assert!(Rc::ptr_eq(
        &source.handle.committed_graph(),
        &current.derived
    ));
    assert_eq!(
        *current.configuration,
        store.devices().load_configuration().unwrap()
    );
}

#[test]
fn directory_rename_writes_one_description_and_preserves_publication_versions() {
    #[derive(QueryableByName)]
    struct Written {
        #[diesel(sql_type = Text)]
        device_id: String,
    }

    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let source = AppSource::new(&store, Some(outlet()));
    let app = App::open(source.handle.clone(), store.clone());
    let before = app.current();
    let mut db = open_database(store.path());
    db.batch_execute(
        "CREATE TABLE writes (device_id TEXT NOT NULL) STRICT;
         CREATE TRIGGER audit_description AFTER UPDATE ON device_admission
           BEGIN INSERT INTO writes VALUES (NEW.device_id); END;
         CREATE TRIGGER reject_identity BEFORE UPDATE ON device_identity
           BEGIN SELECT RAISE(ABORT, 'identity rewrite'); END;
         CREATE TRIGGER reject_metadata BEFORE UPDATE ON configuration_metadata
           BEGIN SELECT RAISE(ABORT, 'metadata rewrite'); END;",
    )
    .unwrap();
    source.directory_name(outlet().key(), "Updated catalog name");
    let plan = app.plan().unwrap().unwrap();
    assert!(!plan.rebuild);
    app.apply(app.prepare(plan)).unwrap();
    let written = sql_query("SELECT device_id FROM writes")
        .load::<Written>(&mut db)
        .unwrap()
        .into_iter()
        .map(|row| row.device_id)
        .collect::<Vec<_>>();
    assert_eq!(written, [outlet().key().id.clone()]);
    let saved = store.devices().load_configuration().unwrap();
    assert_eq!(saved, *app.current().configuration);
    assert_eq!(saved.root_version, before.configuration.root_version);
    assert_eq!(
        saved.devices[0].configuration_version,
        before.configuration.devices[0].configuration_version
    );
    assert!(app.plan().unwrap().is_none());
}

#[test]
fn startup_restores_the_independently_committed_removal_and_versions() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let initial = AppSource::new(&store, Some(outlet()));
    let key = outlet().key().clone();
    let before = store.devices().load_configuration().unwrap();
    let subscription = crate::matter::subscription_keys().start;
    store
        .matter()
        .put(subscription, b"home subscription")
        .unwrap();
    initial.remove(&key.id).unwrap();
    drop(initial);

    let restored = AppSource::new(&store, None);
    assert!(restored.physical.is_none());
    let app = Rc::new(App::open(restored.handle.clone(), store.clone()));
    assert!(app.matter_configuration().entries.is_empty());
    assert!(app.plan().unwrap().is_none());
    let saved = store.devices().load_configuration().unwrap();
    assert_eq!(saved, *app.current().configuration);
    assert_eq!(saved.root_version, before.root_version + 1);
    assert_eq!(saved.max_endpoint, before.max_endpoint);
    assert!(!saved.admitted(&key));
    assert!(saved.device(&key).is_none());
    assert_eq!(
        store.matter().get(subscription).unwrap().unwrap(),
        b"home subscription"
    );
    let status = status(&store);
    let terminal = Context::committed(app, &status);
    let output = block_on(terminal.handle_line("status")).unwrap().unwrap();
    assert!(
        output.contains(&format!("root version {}", saved.root_version)),
        "{output}"
    );
    assert!(
        !block_on(terminal.handle_line("list"))
            .unwrap()
            .unwrap()
            .contains("Test Outlet")
    );
}

#[test]
fn failed_device_withdrawal_stops_live_reports_and_restores_the_last_commit_on_restart() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let source = AppSource::new(&store, Some(outlet()));
    let app = App::open(source.handle.clone(), store.clone());
    let subscription = crate::matter::subscription_keys().start;
    store.matter().put(subscription, b"same home").unwrap();
    assert_eq!(app.matter_configuration().entries.len(), 1);
    let saved = store.devices().load_configuration().unwrap();
    let mut db = open_database(store.path());
    db.batch_execute(
        "CREATE TRIGGER reject_removal BEFORE DELETE ON device_admission
         BEGIN SELECT RAISE(ABORT, 'injected'); END;",
    )
    .unwrap();
    let error = source.remove(&outlet().key().id).unwrap_err();
    assert!(error.to_string().contains("withdraw device sources"));
    assert!(app.is_stopped());
    assert!(app.matter_configuration().entries.is_empty());
    assert_eq!(store.devices().load_configuration().unwrap(), saved);
    assert_eq!(
        store.matter().get(subscription).unwrap().unwrap(),
        b"same home"
    );
    db.batch_execute("DROP TRIGGER reject_removal").unwrap();

    let restored = AppSource::new(&store, None);
    let reopened = App::open(restored.handle.clone(), store.clone());
    assert_eq!(reopened.matter_configuration().entries.len(), 1);
    restored.remove(&outlet().key().id).unwrap();
    assert!(reopened.matter_configuration().entries.is_empty());
    assert_eq!(
        store.matter().get(subscription).unwrap().unwrap(),
        b"same home"
    );
}

#[test]
fn confirmation_that_retires_a_source_rejects_an_older_candidate() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let source = AppSource::new(&store, Some(outlet()));
    let app = App::open(source.handle.clone(), store.clone());
    let outlet = outlet();
    source.confirm_all();
    source.directory_name(outlet.key(), "Earlier catalog name");
    let candidate = app.plan().unwrap().unwrap();
    let prepared = app.prepare(candidate.clone());
    source.remove(&outlet.key().id).unwrap();
    let committed = store.devices().load_configuration().unwrap();
    assert!(!committed.admitted(outlet.key()));
    assert!(committed.device(outlet.key()).is_none());
    assert_eq!(*app.current().configuration, committed);
    for old in [prepared, app.prepare(candidate)] {
        let error = app.apply(old).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Configuration changed since planning")
        );
        assert_eq!(store.devices().load_configuration().unwrap(), committed);
        assert!(app.matter_configuration().entries.is_empty());
    }
}

#[test]
fn descriptions_from_the_previous_home_are_not_visible_for_the_same_did() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let source = AppSource::new(&store, Some(outlet()));
    let app = Rc::new(App::open(source.handle.clone(), store.clone()));
    source.scope(crate::configuration::Scope {
        home_id: "other-home".into(),
        ..app.current().configuration.scope.clone().unwrap()
    });
    source.describe(outlet());
    assert!(
        app.configuration_access(&app.current())
            .descriptions
            .is_empty()
    );
    let status = status(&store);
    let terminal = Context::committed(app, &status);
    let list = block_on(terminal.handle_line("list")).unwrap().unwrap();
    assert!(!list.contains("Test Outlet"), "{list}");
    let detail = block_on(terminal.handle_line("status test-outlet"))
        .unwrap()
        .unwrap();
    assert!(detail.starts_with("Unknown device DID."), "{detail}");
}
