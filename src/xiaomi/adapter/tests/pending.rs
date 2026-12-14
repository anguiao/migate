use super::super::model::PendingDevice;
use super::*;
use crate::xiaomi::capability::PropertyBinding;

const POWER: PropertyBinding = PropertyBinding { siid: 2, piid: 1 };
const BRIGHTNESS: PropertyBinding = PropertyBinding { siid: 2, piid: 2 };
const TEMPERATURE: PropertyBinding = PropertyBinding { siid: 2, piid: 4 };

fn pending<'a>(status: &'a AdapterStatus, did: &str) -> &'a PendingDevice {
    let entries = status
        .pending
        .iter()
        .filter(|entry| entry.did == did)
        .collect::<Vec<_>>();
    assert_eq!(entries.len(), 1, "{status:?}");
    entries[0]
}

async fn detail_with_pending(control: &Control, did: &str) -> Box<Details> {
    let details = control.show(did).await;
    assert!(
        details
            .device
            .issues
            .iter()
            .any(|i| matches!(i, Issue::Pending(_)))
    );
    let list = Catalog::new(&control.publication).list(None, None, true);
    assert_eq!(
        list.devices.iter().find(|d| d.did == did),
        Some(&details.device)
    );
    details
}

fn assert_reasons(status: &AdapterStatus, did: &str, reasons: &[&str]) {
    let entry = pending(status, did);
    let actual = entry.preparation.iter().chain(&entry.communication);
    assert_eq!(actual.clone().count(), reasons.len(), "{entry:?}");
    for (message, expected) in actual.zip(reasons) {
        assert!(
            message.contains(expected),
            "expected {expected:?} in {message:?}"
        );
    }
}

fn version_exhausted_rig() -> Rig {
    let mut rig = Rig::new(true, &["one"]);
    let mut configuration = rig.store.devices().load_configuration().unwrap();
    configuration.devices[0].configuration_version = u32::MAX;
    configuration.devices[0].label = "Saved outlet name".into();
    crate::storage::tests::fixtures::save(&rig.store, &configuration);
    let (source, ready) = rig.reopen_adapter();
    rig.source = source;
    rig.ready = ready;
    rig
}

#[test]
fn pending_description_subscriptions_and_reads_recover_independently() {
    let rig = Rig::light("yeelink.light.strip6");
    let statuses = Rc::new(RefCell::new(Vec::<AdapterStatus>::new()));
    let reported = statuses.clone();
    block_on(rig.run_with_status(
        move |status| reported.borrow_mut().push(status),
        |c| async move {
            c.announce();
            let peer = Rc::new(Peer::default());
            peer.value("one", POWER, json!(true));
            peer.value("one", BRIGHTNESS, json!(50));
            {
                let mut state = peer.state.borrow_mut();
                for binding in [POWER, BRIGHTNESS] {
                    state
                        .sub_reject
                        .insert(("one".into(), binding.siid, binding.piid));
                    state
                        .read_fail
                        .insert(("one".into(), binding.siid, binding.piid));
                }
            }
            let control = &c;
            c.peer(peer, |peer| async move {
                let current_work = || {
                    control.context.directory.borrow().devices["one"]
                        .work
                        .clone()
                        .unwrap()
                };
                let work = current_work();
                for binding in [POWER, BRIGHTNESS] {
                    exhaust_read_retries(&control.clock, &work, "light:2", binding).await;
                }
                until(|| work.local_exhausted()).await;
                assert!(peer.count("subscribe", "one", 2) >= 8);
                assert!(peer.count("get", "one", 2) >= 8);

                let initial = control.show("one").await;
                assert!(!initial.device.issues.iter().any(|issue| matches!(issue, Issue::Pending(_))));
                assert!(initial.device.issues.iter().any(|issue| matches!(issue, Issue::Read(_))));
                // The strip now supports color temperature, but its v2 spec is unavailable.
                let urn = "urn:miot-spec-v2:device:light:0000A001:yeelink-strip6:2";
                peer.value("one", TEMPERATURE, json!(4000));
                control
                    .cloud
                    .lock()
                    .unwrap()
                    .instance_status
                    .insert(urn.into(), 503);
                control.upgrade_strip6();
                until(|| {
                    control.context.directory.borrow().devices["one"]
                        .description_problem()
                        .as_ref()
                        .is_some_and(|reason| reason.contains("503"))
                })
                .await;
                assert_reasons(
                    &control.context.diagnostics(),
                    "one",
                    &[
                        "503",
                        "one subscribe property 2.1",
                        "one subscribe property 2.2",
                        "one read 2.1",
                        "one read 2.2",
                    ],
                );
                let status_changed = control.context.status_changed.listen();
                let changed = control.context.changed.listen();
                let before = control.context.pending_devices();
                assert_eq!(control.context.pending_devices(), before);
                assert_eq!(control.context.pending_devices(), before);
                assert!(poll_once(status_changed).await.is_none());
                assert!(poll_once(changed).await.is_none());
                until(|| {
                    statuses.borrow().last().is_some_and(|status| {
                        status.pending.iter().any(|entry| {
                            entry.did == "one"
                                && entry.preparation.iter().any(|reason| reason.contains("503"))
                                && entry.communication.iter().any(|reason| reason.contains("one read 2.2"))
                        })
                    })
                })
                .await;

                let detail = detail_with_pending(control, "one").await;
                assert!(detail.device.issues.iter().any(|issue| {
                    let Issue::Pending(reason) = issue else {
                        return false;
                    };
                    reason.contains("503") && !reason.contains("one read") && !reason.contains("subscribe")
                }));
                assert!(detail.device.issues.iter().any(|i| matches!(i, Issue::Read(reason) if reason.contains("one read 2.2"))));
                assert!(detail.device.issues.iter().any(|i| matches!(i, Issue::Sync(reason) if reason.contains("subscribe property 2.2"))));
                assert!(detail.functions.iter().any(|f| f.id == "light:2"));
                let check_recovery = async |cleared: &str, remaining: &[&str]| {
                    until(|| {
                        statuses.borrow().last().is_some_and(|status| {
                            status
                                .pending
                                .iter()
                                .any(|entry| entry.did == "one" && !entry.communication.iter().any(|reason| reason.contains(cleared)))
                        })
                    })
                    .await;
                    assert_reasons(statuses.borrow().last().unwrap(), "one", remaining);
                };

                peer.state
                    .borrow_mut()
                    .sub_reject
                    .remove(&("one".into(), 2, 1));
                peer.list_changed(&["one"]);
                check_recovery(
                    "subscribe property 2.1",
                    &[
                        "503",
                        "one subscribe property 2.2",
                        "one read 2.1",
                        "one read 2.2",
                    ],
                )
                .await;

                peer.state
                    .borrow_mut()
                    .read_fail
                    .remove(&("one".into(), 2, 1));
                work.refresh_property("light:2", POWER);
                check_recovery(
                    "one read 2.1",
                    &["503", "one subscribe property 2.2", "one read 2.2"],
                )
                .await;

                peer.state
                    .borrow_mut()
                    .read_fail
                    .remove(&("one".into(), 2, 2));
                work.refresh_property("light:2", BRIGHTNESS);
                check_recovery("one read 2.2", &["503", "one subscribe property 2.2"]).await;

                peer.state.borrow_mut().sub_reject.clear();
                peer.list_changed(&["one"]);
                check_recovery("subscribe", &["503"]).await;

                let reads = || control.cloud.lock().unwrap().instance_reads[urn];
                let attempts = reads();
                control.context.request_sync();
                until(|| {
                    reads() > attempts
                        && control.context.directory.borrow().devices["one"]
                            .loading
                            .is_none()
                })
                .await;
                assert_reasons(&control.context.diagnostics(), "one", &["503"]);
                assert!(Rc::ptr_eq(&work, &current_work()));
                let light = function(&control.context, "one", "light:2");
                peer.value("one", BRIGHTNESS, json!(65));
                peer.notify_value("one", BRIGHTNESS, json!(65), false);
                until(|| light.snapshot().lighting().unwrap().brightness_percent == Some(65.0))
                    .await;
                assert_eq!(light.snapshot().power(), Some(Power::On));

                // Retry the same v2 URN once the description service recovers.
                let attempts = reads();
                control.cloud.lock().unwrap().instance_status.remove(urn);
                control.context.request_sync();
                until(|| {
                    work.life.is_closed()
                        && statuses.borrow().last().is_some_and(|status| {
                            status.pending.iter().all(|entry| entry.did != "one")
                        })
                })
                .await;
                assert!(reads() > attempts);
                let upgraded = function(&control.context, "one", "light:2");
                until(|| upgraded.snapshot().lighting().unwrap().temperature_kelvin == Some(4000))
                    .await;
            })
            .await;
        },
    ));
}

#[test]
fn pending_first_description_keeps_the_confirmed_home_catalog_name() {
    let rig = Rig::virtual_ceiling_group(false);
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.names.insert("one".into(), "Living room light".into());
        cloud.detail_status = 503;
        cloud.extra_home = Some(vec!["foreign".into()]);
        cloud.catalog_groups.push(json!({
            "did":"foreign", "name":"Other home's light", "model":"xiaomi.light.ceil04",
            "spec_type":rig.data[0].instance_type(), "isOnline":true
        }));
    }
    block_on(rig.run(|c| async move {
        c.announce();
        until(|| {
            c.context
                .directory
                .borrow()
                .devices
                .get("one")
                .is_some_and(|slot| {
                    slot.description_problem()
                        .as_ref()
                        .is_some_and(|reason| reason.contains("503"))
                })
        })
        .await;
        until(|| {
            c.context
                .physical(&DeviceKey::new("xiaomi", "group-1"))
                .is_some()
        })
        .await;
        assert!(
            c.publication
                .current()
                .configuration
                .descriptions
                .iter()
                .all(|raw| raw.key.id != "one")
        );
        let status = c.context.diagnostics();
        assert_eq!(pending(&status, "one").name, "Living room light");
        assert_eq!(pending(&status, "two").name, "name two");
        assert_eq!(status.pending.len(), 2);
        assert!(!c.context.directory.borrow().devices.contains_key("foreign"));
        let detail = detail_with_pending(&c, "one").await;
        assert_eq!(detail.device.status, DeviceStatusKind::Pending);
        assert_eq!(detail.device.name, "Living room light");
        assert!(detail.functions.is_empty());
        assert!(
            detail
                .device
                .issues
                .iter()
                .any(|i| matches!(i,Issue::Pending(reason) if reason.contains("503")))
        );
    }));
}

#[test]
fn pending_successful_unchanged_planning_clears_only_its_previous_failure() {
    let rig = Rig::new(true, &["one"]);
    let source = rig.source.source_handle();
    let app = crate::app::App::open(source.clone(), rig.store.clone());
    rig.source
        .context
        .pending_description("one", "description read failed".into());
    source.pending(
        &DeviceKey::new("xiaomi", "one"),
        &app.current().configuration,
        "configuration planning failed".into(),
    );
    assert_reasons(
        &rig.source.context.diagnostics(),
        "one",
        &["description read failed", "configuration planning failed"],
    );
    assert!(app.plan().unwrap().is_none());
    assert_reasons(
        &rig.source.context.diagnostics(),
        "one",
        &["description read failed"],
    );
    let description = rig.source.context.directory.borrow().devices["one"]
        .latest_description
        .clone()
        .unwrap();
    rig.source
        .context
        .directory
        .borrow_mut()
        .accept_description("one", description);
    assert!(rig.source.context.diagnostics().pending.is_empty());
}

#[test]
fn confirmed_removal_clears_pending_description_and_resets_exhausted_identity_on_readmission() {
    let rig = version_exhausted_rig();
    rig.source
        .context
        .pending_description("one", "old description failure".into());
    rig.cloud.lock().unwrap().members.clear();
    block_on(rig.run_result_without_publication(|c| async move {
        let key = DeviceKey::new("xiaomi", "one");
        until(|| !c.context.directory.borrow().devices.contains_key("one")).await;
        let removed = c.store.devices().load_configuration().unwrap();
        assert!(removed.device(&key).is_none());
        assert!(c.context.diagnostics().pending.is_empty());
        assert!(c.context.physical(&key).is_none());

        c.cloud.lock().unwrap().members.push("one".into());
        c.context.request_sync();
        until(|| {
            c.context
                .directory
                .borrow()
                .devices
                .get("one")
                .is_some_and(|slot| slot.confirmed && slot.latest_description.is_some())
        })
        .await;
        let plan = c.publication.plan().unwrap().unwrap();
        c.publication.apply(c.publication.prepare(plan)).unwrap();
        assert!(c.context.diagnostics().pending.is_empty());
        assert!(c.context.physical(&key).is_some());
        let current = c.publication.current();
        assert_eq!(
            current
                .configuration
                .device(&key)
                .unwrap()
                .configuration_version,
            1
        );
        assert!(current.configuration.device(&key).unwrap().endpoint > removed.max_endpoint);
    }))
    .unwrap();
}

#[test]
fn a_new_home_scope_ignores_the_previous_homes_exhausted_device_version() {
    let rig = version_exhausted_rig();
    let source = rig.source.source_handle();
    let app = crate::app::App::open(source, rig.store.clone());
    rig.source.context.remove_source_slot("one");
    assert!(app.plan().is_err());
    assert_eq!(
        pending(&rig.source.context.diagnostics(), "one").name,
        "Saved outlet name"
    );
    rig.source.context.directory.borrow_mut().select_home(
        Scope {
            uid: rig.uid.clone(),
            home_id: "other".into(),
        },
        Vec::new(),
        &BTreeSet::new(),
    );
    assert!(rig.source.context.diagnostics().pending.is_empty());
    let plan = app.plan().unwrap().unwrap();
    assert!(plan.configuration.devices.is_empty());
    app.apply(app.prepare(plan)).unwrap();
    let status = rig.source.context.diagnostics();
    assert!(status.pending.is_empty());
    assert!(status.devices.is_empty());
    assert!(rig.source.context.directory.borrow().devices.is_empty());
}
