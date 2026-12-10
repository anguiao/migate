use crate::{
    device::{DeviceKey, FunctionDescription, FunctionKind, PhysicalDeviceDescription},
    storage::Store,
    terminal::AuthStatus,
    xiaomi::{auth::AuthService, cloud::CloudClient},
};

/// Observe the write from a normal application setting, including any admission writes.
pub(super) fn assert_one_settings_write(store: &Store, change: impl FnOnce()) {
    use diesel::{connection::SimpleConnection, prelude::*, sql_query, sql_types::BigInt};
    #[derive(QueryableByName)]
    struct Writes {
        #[diesel(sql_type = BigInt)]
        count: i64,
    }

    let mut db = crate::storage::tests::database::open_database(store.path());
    db.batch_execute(
        "CREATE TABLE home_writes (id INTEGER NOT NULL) STRICT;
         CREATE TRIGGER audit_home AFTER UPDATE ON home_configuration BEGIN INSERT INTO home_writes VALUES (NEW.id); END;
         CREATE TRIGGER reject_update BEFORE UPDATE ON device_admission BEGIN SELECT RAISE(ABORT, 'description update'); END;
         CREATE TRIGGER reject_insert BEFORE INSERT ON device_admission BEGIN SELECT RAISE(ABORT, 'description insert'); END;
         CREATE TRIGGER reject_delete BEFORE DELETE ON device_admission BEGIN SELECT RAISE(ABORT, 'description delete'); END;",
    ).unwrap();
    change();
    let writes = sql_query("SELECT count(*) AS count FROM home_writes")
        .get_result::<Writes>(&mut db)
        .unwrap();
    assert_eq!(writes.count, 1);
}

pub(in crate::app) fn outlet() -> PhysicalDeviceDescription {
    PhysicalDeviceDescription::new(
        DeviceKey::new("xiaomi", "test-outlet"),
        "Test Outlet",
        vec![FunctionDescription {
            id: "outlet:2".into(),
            label: "Main power".into(),
            kind: FunctionKind::Outlet,
        }],
    )
    .unwrap()
}

pub(in crate::app) fn status(store: &Store) -> AuthStatus {
    AuthStatus::new(
        AuthService::new(store.xiaomi(), CloudClient::new().unwrap())
            .unwrap()
            .local_status()
            .unwrap(),
        "/bin/migate".into(),
        "/data".into(),
    )
}

impl crate::app::EffectiveConfiguration {
    pub(crate) fn published_device(
        &self,
        key: &DeviceKey,
    ) -> Option<crate::device::PhysicalDevice> {
        if !self.derived.published.contains(key) {
            return None;
        }
        self.entries
            .iter()
            .find(|entry| entry.physical.key() == key)
            .map(|entry| entry.physical.clone())
    }

    pub(crate) fn published_devices(&self) -> Vec<crate::device::PhysicalDevice> {
        self.entries
            .iter()
            .filter(|entry| self.derived.published.contains(entry.physical.key()))
            .map(|entry| entry.physical.clone())
            .collect()
    }
}

pub(in crate::app) fn saved_relay(
    store: &Store,
    mode: crate::device::RelayMode,
) -> crate::configuration::CommittedConfiguration {
    let fixture = crate::xiaomi::capability::tests::source::SourceFixture::new(
        "panel",
        "zimi.switch.dhkg01",
        serde_json::from_str(include_str!(
            "../../../tests/fixtures/miot/zimi-dhkg01.json"
        ))
        .unwrap(),
    );
    let mut configuration = crate::storage::tests::fixtures::planned(store, vec![fixture]);
    configuration.relay_channels[0].mode = Some(mode);
    configuration.relay_channels[0].label = "Saved relay".into();
    crate::storage::tests::fixtures::save(store, &configuration);
    configuration
}
