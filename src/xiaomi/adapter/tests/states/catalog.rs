//! Catalog upgrades and current-model restart restoration.
use super::*;

#[test]
fn native_state_directory_upgrade_preserves_existing_endpoints_and_restores_current_identity() {
    let rig = Rig::light("xiaomi.light.ceil04");
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.online.insert("one".into());
        cloud.raw_values.insert(("one".into(), 2, 1), json!(false));
        cloud.raw_values.insert(("one".into(), 2, 2), json!(50));
        cloud.raw_values.insert(("one".into(), 2, 3), json!(4000));
    }
    block_on(rig.run(|c| async move {
        let key = DeviceKey::new("xiaomi", "one");
        until(|| {
            function(&c.context, "one", "light:2")
                .snapshot()
                .lighting()
                .unwrap()
                .temperature_kelvin
                == Some(4000)
        })
        .await;
        c.publication.rename(&key, "Saved state device").unwrap();
        let before = c.publication.current().configuration.clone();
        let old = before.device(&key).unwrap().clone();
        let new_urn = "urn:miot-spec-v2:device:light:0000A001:state-upgrade:2";
        let mut instance: Value = serde_json::from_str(include_str!(
            "../../../../../tests/fixtures/miot/xiaomi-light-ceil04.json"
        ))
        .unwrap();
        let contact: Value = serde_json::from_str(include_str!(
            "../../../../../tests/fixtures/miot/isa-dw2hl.json"
        ))
        .unwrap();
        let mut service = contact["services"]
            .as_array()
            .unwrap()
            .iter()
            .find(|service| {
                service["type"]
                    .as_str()
                    .unwrap()
                    .contains(":magnet-sensor:")
            })
            .unwrap()
            .clone();
        service["iid"] = json!(42);
        instance["type"] = json!(new_urn);
        instance["services"].as_array_mut().unwrap().push(service);
        {
            let mut cloud = c.cloud.lock().unwrap();
            cloud.instance_types.insert("one".into(), new_urn.into());
            cloud.catalog_instances.insert(new_urn.into(), instance);
            cloud.raw_values.insert(("one".into(), 42, 2), json!(true));
        }
        c.context.request_sync();
        until(|| {
            c.publication
                .current()
                .configuration
                .device(&key)
                .and_then(|device| device.native.as_ref())
                .is_some_and(|native| native.instance_type() == new_urn)
        })
        .await;
        until(|| {
            c.context
                .physical(&key)
                .and_then(|physical| physical.function("contact:42:2"))
                .is_some_and(|function| {
                    function.snapshot().state_sensor().unwrap().active == Some(false)
                })
        })
        .await;

        let current = c.publication.current().configuration.clone();
        let saved = current.device(&key).unwrap();
        assert_eq!(saved.unique_id, old.unique_id);
        assert_eq!(saved.endpoint, old.endpoint);
        assert_eq!(saved.label, old.label);
        assert_eq!(saved.configuration_version, old.configuration_version + 1);
        assert_eq!(current.root_version, before.root_version + 1);
        assert_eq!(
            saved
                .functions
                .iter()
                .map(|function| function.id.as_str())
                .collect::<Vec<_>>(),
            ["light:2", "contact:42:2"]
        );
        assert!(
            saved
                .functions
                .iter()
                .all(|function| function.endpoint != saved.endpoint)
        );
        let previous_light = old
            .functions
            .iter()
            .find(|f| f.id == "light:2")
            .unwrap()
            .endpoint;
        let light = saved
            .functions
            .iter()
            .find(|f| f.id == "light:2")
            .unwrap()
            .endpoint;
        assert_eq!(light, previous_light);
        assert_ne!(
            light,
            saved
                .functions
                .iter()
                .find(|f| f.id == "contact:42:2")
                .unwrap()
                .endpoint
        );

        let (_events, receiver) = flume::unbounded();
        let (discovery, _driver) = Discovery::with_events(receiver);
        let (restored, _) =
            XiaomiAdapter::new(c.store.clone(), c.cloud_client.clone(), discovery).unwrap();
        let app = Rc::new(crate::app::App::open(
            restored.source_handle(),
            c.store.clone(),
        ));
        assert_eq!(app.current().configuration, current);
        let restored_physical = restored.context.physical(&key).unwrap();
        assert_eq!(
            restored_physical
                .function("contact:42:2")
                .unwrap()
                .snapshot()
                .state_sensor()
                .unwrap()
                .active,
            None
        );
        assert_eq!(
            restored.context.diagnostics().devices[0]
                .functions
                .iter()
                .find(|function| function.function == "contact:42:2")
                .unwrap()
                .observation_source,
            None
        );
    }));
}
