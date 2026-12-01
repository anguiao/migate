//! Native measurement observations, timestamps and read ordering.

use super::*;

#[test]
fn committed_sensor_identities_restart_with_unknown_observations() {
    let samples = [
        (
            "co2",
            "xiaomi.sensor_ht.new3pr",
            include_str!("../../../../../tests/fixtures/miot/xiaomi-new3pr.json"),
        ),
        (
            "lux",
            "yeelink.light.nl1",
            include_str!("../../../../../tests/fixtures/miot/yeelink-nl1.json"),
        ),
        (
            "contact",
            "isa.magnet.dw2hl",
            include_str!("../../../../../tests/fixtures/miot/isa-dw2hl.json"),
        ),
    ]
    .map(|(did, model, text)| (did, model, serde_json::from_str(text).unwrap()));
    let rig = Rig::custom_lights(&samples);
    let stored_native = |store: &Store| {
        let json: String = rusqlite::Connection::open(store.path())
            .unwrap()
            .query_row(
                "SELECT json FROM bridge_configuration WHERE id=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let configuration: Value = serde_json::from_str(&json).unwrap();
        configuration["devices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|device| {
                (
                    device["device_id"].as_str().unwrap().to_owned(),
                    device["native"].clone(),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let before_observations = stored_native(&rig.store);
    assert_eq!(before_observations.len(), 3);
    let directory = rig.directory.clone();
    let cloud = rig.source.cloud.clone();
    let discovery = rig.discovery.clone();
    let clock = rig.clock.clone();
    block_on(rig.run(|c| async move {
        c.announce();
        let peer = Rc::new(Peer::default());
        let stamp = 1_700_000_100;
        for (did, siid, piid, value) in [
            ("co2", 8, 1029, json!(700)),
            ("lux", 4, 1, json!(0.125)),
            ("contact", 2, 2, json!(false)),
        ] {
            peer.value(did, PropertyBinding { siid, piid }, value);
            peer.state
                .borrow_mut()
                .update_times
                .insert((did.into(), siid, piid), stamp);
        }
        let control = &c;
        c.peer(peer, |_| async move {
            let contact = function(&control.context, "contact", "contact:2:2");
            until(|| {
                let co2 = measurement(&control.context, "co2", "co2:8:1029");
                let lux = measurement(&control.context, "lux", "illuminance:4:1");
                let contact = contact.snapshot().state_sensor().unwrap();
                co2.value == Some(700.0)
                    && lux.value == Some(0.125)
                    && contact.active == Some(true)
                    && [co2.source_time, lux.source_time, contact.source_time] == [Some(stamp); 3]
                    && [co2.received_at, lux.received_at, contact.received_at]
                        .iter()
                        .all(Option::is_some)
            })
            .await;
            control
                .publication
                .rename(&DeviceKey::new("xiaomi", "co2"), "Office air")
                .unwrap();
        })
        .await;
    }));
    let store = Store::open(directory.path()).unwrap();
    assert_eq!(stored_native(&store), before_observations);
    let (adapter, ready) = TestNetwork::new(None)
        .build(store, cloud, discovery, clock)
        .unwrap();
    block_on(ready.wait()).unwrap();
    assert_eq!(
        adapter
            .context
            .physical(&DeviceKey::new("xiaomi", "co2"))
            .unwrap()
            .label(),
        "Office air"
    );
    for (did, id) in [("co2", "co2:8:1029"), ("lux", "illuminance:4:1")] {
        let reading = measurement(&adapter.context, did, id);
        assert_eq!(reading.value, None);
        assert_eq!(reading.source_time, None);
        assert_eq!(reading.received_at, None);
    }
    let contact = function(&adapter.context, "contact", "contact:2:2")
        .snapshot()
        .state_sensor()
        .unwrap();
    assert_eq!(contact.active, None);
    assert_eq!(contact.source_time, None);
    assert_eq!(contact.received_at, None);
}

#[test]
fn cloud_measurement_read_started_before_notification_cannot_overwrite_it() {
    let (rig, listener, cloud) = with_cloud_sensors(&["sensor"]);
    {
        let mut values = rig.cloud.lock().unwrap();
        values
            .raw_values
            .insert(("sensor".into(), 3, 1001), json!(21.0));
        values
            .raw_values
            .insert(("sensor".into(), 3, 1008), json!(45.0));
        values
            .raw_values
            .insert(("sensor".into(), 2, 1003), json!(55));
    }
    let (release, gate) = flume::bounded(1);
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            let id = "temperature:3:1001";
            until(|| {
                cloud_active(&c, "sensor")
                    && measurement(&c.context, "sensor", id).value == Some(21.0)
                    && !work(&c.context, "sensor")
                        .refresh
                        .borrow()
                        .contains(id, TEMPERATURE)
            })
            .await;
            c.clock
                .automatic
                .store(false, std::sync::atomic::Ordering::Relaxed);
            c.cloud
                .lock()
                .unwrap()
                .read_gates
                .insert(("sensor".into(), TEMPERATURE.siid, TEMPERATURE.piid), gate);
            let count = || {
                c.cloud
                    .lock()
                    .unwrap()
                    .property_reads
                    .iter()
                    .filter(|(did, siid, piid)| {
                        did == "sensor" && *siid == TEMPERATURE.siid && *piid == TEMPERATURE.piid
                    })
                    .count()
            };
            let before = count();
            let work = work(&c.context, "sensor");
            work.refresh_property(id, TEMPERATURE);
            c.clock.advance(Duration::from_millis(201));
            until(|| count() > before).await;
            c.cloud
                .lock()
                .unwrap()
                .raw_values
                .insert(("sensor".into(), 3, 1001), json!(22.5));
            cloud.property_at("sensor", 3, 1001, json!(22.5));
            until(|| measurement(&c.context, "sensor", id).value == Some(22.5)).await;
            release.send(()).unwrap();
            until(|| !work.refresh.borrow().contains(id, TEMPERATURE)).await;
            assert_eq!(measurement(&c.context, "sensor", id).value, Some(22.5));
        })
        .await;
    }));
}

#[test]
fn initial_reads_keep_independent_values_and_upstream_update_times() {
    block_on(Rig::sensors(&["sensor"]).run(|c| async move {
        c.announce();
        let peer = sensor_peer(21.5, 45.0);
        {
            let mut state = peer.state.borrow_mut();
            state
                .update_times
                .insert(("sensor".into(), 3, 1001), 1_700_000_100);
            state
                .update_times
                .insert(("sensor".into(), 3, 1008), 1_700_000_200);
        }
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                measurement(&control.context, "sensor", "temperature:3:1001").value == Some(21.5)
                    && measurement(&control.context, "sensor", "humidity:3:1008").value
                        == Some(45.0)
            })
            .await;
            let temperature = measurement(&control.context, "sensor", "temperature:3:1001");
            assert_eq!(temperature.source_time, Some(1_700_000_100));
            assert!(temperature.received_at.is_some());
            let humidity = measurement(&control.context, "sensor", "humidity:3:1008");
            assert_eq!(humidity.source_time, Some(1_700_000_200));
            assert!(humidity.received_at.is_some());
            assert_eq!(
                control
                    .context
                    .physical(&DeviceKey::new("xiaomi", "sensor"))
                    .unwrap()
                    .availability(),
                Availability::Available
            );
            // Sensors never produce a native write.
            assert_eq!(peer.count("rpcReq", "sensor", 3), 0);
            assert_eq!(control.publication.current().configuration.root_version, 1);
            assert!(control.publication.plan().unwrap().is_none());
        })
        .await;
    }));
}

#[test]
fn native_silence_polls_measurements_and_battery_without_marking_unavailable() {
    block_on(Rig::sensors(&["sensor"]).run(|c| async move {
        c.announce();
        let peer = sensor_peer(21.5, 45.0);
        peer.value("sensor", BATTERY, json!(55));
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                measurement(&control.context, "sensor", "temperature:3:1001").value == Some(21.5)
                    && measurement(&control.context, "sensor", "humidity:3:1008").value
                        == Some(45.0)
                    && battery(&control.context, "sensor").and_then(|b| b.value) == Some(55.0)
                    && battery_status(&control.context, "sensor").notification_source
                        == Some(PathKind::Local)
            })
            .await;
            let current = work(&control.context, "sensor");
            until(|| {
                !current
                    .refresh
                    .borrow()
                    .contains("temperature:3:1001", TEMPERATURE)
                    && !current
                        .refresh
                        .borrow()
                        .contains("humidity:3:1008", HUMIDITY)
                    && !current.refresh.borrow().contains("battery", BATTERY)
            })
            .await;
            control
                .clock
                .automatic
                .store(false, std::sync::atomic::Ordering::Relaxed);
            let reads = (
                peer.count("get", "sensor", 3),
                peer.count("get", "sensor", 2),
            );
            peer.value("sensor", TEMPERATURE, json!(22.0));
            peer.value("sensor", HUMIDITY, json!(46.0));
            peer.value("sensor", BATTERY, json!(56));
            control.clock.advance(Duration::from_secs(61));
            control
                .clock
                .automatic
                .store(true, std::sync::atomic::Ordering::Relaxed);
            until(|| {
                measurement(&control.context, "sensor", "temperature:3:1001").value == Some(22.0)
                    && measurement(&control.context, "sensor", "humidity:3:1008").value
                        == Some(46.0)
                    && battery(&control.context, "sensor").and_then(|b| b.value) == Some(56.0)
                    && peer.count("get", "sensor", 3) >= reads.0 + 2
                    && peer.count("get", "sensor", 2) > reads.1
            })
            .await;

            control
                .clock
                .automatic
                .store(false, std::sync::atomic::Ordering::Relaxed);
            let reads = (
                peer.count("get", "sensor", 3),
                peer.count("get", "sensor", 2),
            );
            peer.value("sensor", TEMPERATURE, json!(23.0));
            peer.value("sensor", HUMIDITY, json!(47.0));
            peer.value("sensor", BATTERY, json!(57));
            control.clock.advance(Duration::from_secs(55));
            async_io::Timer::after(Duration::from_millis(30)).await;
            assert_eq!(
                (
                    peer.count("get", "sensor", 3),
                    peer.count("get", "sensor", 2)
                ),
                reads
            );
            control.clock.advance(Duration::from_secs(6));
            control
                .clock
                .automatic
                .store(true, std::sync::atomic::Ordering::Relaxed);
            until(|| {
                measurement(&control.context, "sensor", "temperature:3:1001").value == Some(23.0)
                    && measurement(&control.context, "sensor", "humidity:3:1008").value
                        == Some(47.0)
                    && battery(&control.context, "sensor").and_then(|b| b.value) == Some(57.0)
                    && peer.count("get", "sensor", 3) >= reads.0 + 2
                    && peer.count("get", "sensor", 2) > reads.1
            })
            .await;
            assert_eq!(current.physical().availability(), Availability::Available);
            assert_eq!(peer.count("rpcReq", "sensor", 0), 0);
        })
        .await;
    }));
}

#[test]
fn notifications_update_source_time_and_missing_time_stays_unknown() {
    block_on(Rig::sensors(&["sensor"]).run(|c| async move {
        c.announce();
        let peer = sensor_peer(20.0, 40.0);
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                measurement(&control.context, "sensor", "temperature:3:1001").value == Some(20.0)
                    && measurement(&control.context, "sensor", "humidity:3:1008").value
                        == Some(40.0)
            })
            .await;
            assert_eq!(
                measurement(&control.context, "sensor", "temperature:3:1001").source_time,
                None
            );
            peer.notify_value_at(
                "sensor",
                TEMPERATURE,
                json!(21.0),
                Some(1_700_000_300),
                false,
            );
            until(|| {
                let value = measurement(&control.context, "sensor", "temperature:3:1001");
                value.value == Some(21.0) && value.source_time == Some(1_700_000_300)
            })
            .await;
            peer.notify_value_at("sensor", TEMPERATURE, json!(21.5), None, false);
            until(|| {
                let value = measurement(&control.context, "sensor", "temperature:3:1001");
                value.value == Some(21.5) && value.source_time.is_none()
            })
            .await;
            // Humidity was not touched by the temperature notification.
            assert_eq!(
                measurement(&control.context, "sensor", "humidity:3:1008").value,
                Some(40.0)
            );
        })
        .await;
    }));
}

#[test]
fn a_cached_read_keeps_the_source_time_but_records_a_new_reception() {
    block_on(Rig::sensors(&["sensor"]).run(|c| async move {
        c.announce();
        let peer = sensor_peer(20.0, 40.0);
        peer.state
            .borrow_mut()
            .update_times
            .insert(("sensor".into(), 3, 1001), 1_700_000_400);
        let control = &c;
        c.peer(peer, |_| async move {
            until(|| {
                measurement(&control.context, "sensor", "temperature:3:1001").value == Some(20.0)
            })
            .await;
            let first = measurement(&control.context, "sensor", "temperature:3:1001");
            assert_eq!(first.source_time, Some(1_700_000_400));
            control.clock.advance(Duration::from_secs(5));
            assert!(first.received_at.is_some());
            work(&control.context, "sensor").refresh_property("temperature:3:1001", TEMPERATURE);
            until(|| {
                let value = measurement(&control.context, "sensor", "temperature:3:1001");
                value.value == Some(20.0)
                    && value.received_at > first.received_at
                    && value.source_time == first.source_time
            })
            .await;
        })
        .await;
    }));
}

#[test]
fn an_earlier_read_cannot_overwrite_a_later_notification() {
    block_on(Rig::sensors(&["sensor"]).run(|c| async move {
        c.announce();
        let peer = sensor_peer(20.0, 40.0);
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                measurement(&control.context, "sensor", "temperature:3:1001").value == Some(20.0)
            })
            .await;
            let current = work(&control.context, "sensor");
            let id = "temperature:3:1001";
            until(|| {
                current.function_observer(id).is_some()
                    && !current.refresh.borrow().contains(id, TEMPERATURE)
            })
            .await;
            peer.state.borrow_mut().read_timeout.insert((
                "sensor".into(),
                TEMPERATURE.siid,
                TEMPERATURE.piid,
            ));
            current.refresh_property(id, TEMPERATURE);
            until(|| peer.held_property_index("sensor", TEMPERATURE).is_some()).await;
            peer.notify_value_at("sensor", TEMPERATURE, json!(30.0), Some(300), false);
            until(|| {
                measurement(&control.context, "sensor", "temperature:3:1001").value == Some(30.0)
            })
            .await;
            peer.release_property(
                "sensor",
                TEMPERATURE,
                json!({"value":20.0, "updateTime":400}),
            )
            .await;
            until(|| !current.refresh.borrow().contains(id, TEMPERATURE)).await;
            let value = measurement(&control.context, "sensor", "temperature:3:1001");
            assert_eq!(value.value, Some(30.0));
            assert_eq!(value.source_time, Some(300));
        })
        .await;
    }));
}

#[test]
fn retained_measurement_and_battery_cannot_override_or_retire_fresh_reads() {
    block_on(Rig::sensors(&["sensor"]).run(|c| async move {
        c.announce();
        let peer = sensor_peer(20.0, 40.0);
        peer.value("sensor", BATTERY, json!(55));
        let control = &c;
        c.peer(peer, |peer| async move {
            let id = "temperature:3:1001";
            until(|| {
                measurement(&control.context, "sensor", id).value == Some(20.0)
                    && battery(&control.context, "sensor").and_then(|v| v.value) == Some(55.0)
                    && !work(&control.context, "sensor")
                        .refresh
                        .borrow()
                        .contains(id, TEMPERATURE)
                    && !work(&control.context, "sensor")
                        .refresh
                        .borrow()
                        .contains("battery", BATTERY)
            })
            .await;
            let current = work(&control.context, "sensor");
            let temperature = measurement(&control.context, "sensor", id);
            let battery_before = battery(&control.context, "sensor").unwrap();
            let inputs = [
                (id, TEMPERATURE, json!(21.0)),
                ("battery", BATTERY, json!(66)),
            ];
            for (channel, binding, _) in &inputs {
                peer.state.borrow_mut().read_timeout.insert((
                    "sensor".into(),
                    binding.siid,
                    binding.piid,
                ));
                current.refresh_property(channel, *binding);
            }
            for (channel, binding, value) in &inputs {
                until(|| peer.held_property_index("sensor", *binding).is_some()).await;
                peer.notify_value_at("sensor", *binding, json!(10), Some(100), true);
                // A live notification on the same connection confirms the retained frame was processed.
                peer.notify_value_at(
                    "sensor",
                    HUMIDITY,
                    json!(43.0),
                    Some(i64::from(binding.piid)),
                    false,
                );
                until(|| {
                    measurement(&control.context, "sensor", "humidity:3:1008").source_time
                        == Some(i64::from(binding.piid))
                })
                .await;
                if *binding == TEMPERATURE {
                    assert_eq!(measurement(&control.context, "sensor", id), temperature);
                } else {
                    assert_eq!(battery(&control.context, "sensor").unwrap(), battery_before);
                }
                peer.release_property("sensor", *binding, json!({"value":value, "updateTime":101}))
                    .await;
                until(|| !current.refresh.borrow().contains(channel, *binding)).await;
            }
            assert_eq!(
                measurement(&control.context, "sensor", id).value,
                Some(21.0)
            );
            assert_eq!(
                battery(&control.context, "sensor").unwrap().value,
                Some(66.0)
            );
        })
        .await;
    }));
}

#[test]
fn invalid_observations_and_read_failures_preserve_each_independent_value() {
    block_on(Rig::sensors(&["sensor"]).run(|c| async move {
        c.announce();
        let peer = sensor_peer(21.0, 45.0);
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                measurement(&control.context, "sensor", "temperature:3:1001").value == Some(21.0)
                    && measurement(&control.context, "sensor", "humidity:3:1008").value
                        == Some(45.0)
            })
            .await;
            let device = work(&control.context, "sensor");
            until(|| device.function_observer("temperature:3:1001").is_some()).await;
            let observer = device.function_observer("temperature:3:1001").unwrap();
            for invalid in [json!("broken"), json!(150.0), json!(true), json!(null)] {
                control.context.property_value_event(
                    &observer,
                    "sensor",
                    TEMPERATURE,
                    &invalid,
                    None,
                    false,
                );
                assert_eq!(
                    measurement(&control.context, "sensor", "temperature:3:1001").value,
                    Some(21.0)
                );
                assert_eq!(
                    measurement(&control.context, "sensor", "humidity:3:1008").value,
                    Some(45.0)
                );
            }
            peer.state
                .borrow_mut()
                .read_fail
                .insert(("sensor".into(), 3, 1008));
            work(&control.context, "sensor").refresh_property("humidity:3:1008", HUMIDITY);
            until(|| {
                device
                    .refresh
                    .borrow()
                    .property_problem("humidity:3:1008", HUMIDITY)
                    .is_some()
            })
            .await;
            assert_eq!(
                measurement(&control.context, "sensor", "temperature:3:1001").value,
                Some(21.0)
            );
            assert_eq!(
                measurement(&control.context, "sensor", "humidity:3:1008").value,
                Some(45.0)
            );
            assert!(
                control
                    .context
                    .physical(&DeviceKey::new("xiaomi", "sensor"))
                    .unwrap()
                    .availability()
                    == Availability::Available
            );
        })
        .await;
    }));
}

#[test]
fn battery_and_measurement_updates_stay_on_their_own_device() {
    block_on(Rig::sensors(&["one", "two"]).run(|c| async move {
        c.announce();
        let peer = Rc::new(Peer::default());
        peer.value("one", TEMPERATURE, json!(11.0));
        peer.value("one", HUMIDITY, json!(22.0));
        peer.value("two", TEMPERATURE, json!(33.0));
        peer.value("two", HUMIDITY, json!(44.0));
        peer.value("one", BATTERY, json!(11));
        peer.value("two", BATTERY, json!(88));
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                measurement(&control.context, "one", "temperature:3:1001").value == Some(11.0)
                    && measurement(&control.context, "one", "humidity:3:1008").value == Some(22.0)
                    && measurement(&control.context, "two", "temperature:3:1001").value
                        == Some(33.0)
                    && measurement(&control.context, "two", "humidity:3:1008").value == Some(44.0)
            })
            .await;
            until(|| {
                battery(&control.context, "one").and_then(|b| b.value) == Some(11.0)
                    && battery(&control.context, "two").and_then(|b| b.value) == Some(88.0)
            })
            .await;
            peer.notify_value("two", BATTERY, json!(77), false);
            peer.notify_value_at("two", TEMPERATURE, json!(35.0), Some(2), false);
            until(|| {
                measurement(&control.context, "two", "temperature:3:1001").value == Some(35.0)
            })
            .await;
            until(|| battery(&control.context, "two").and_then(|b| b.value) == Some(77.0)).await;
            assert_eq!(
                battery(&control.context, "one").and_then(|b| b.value),
                Some(11.0)
            );
            assert_eq!(
                measurement(&control.context, "one", "temperature:3:1001").value,
                Some(11.0)
            );
        })
        .await;
    }));
}

#[test]
fn co2_uses_independent_initial_reads_and_real_local_notifications() {
    let instance: Value = serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/miot/xiaomi-new3pr.json"
    ))
    .unwrap();
    let rig = Rig::custom_lights(&[("co2", "xiaomi.sensor_ht.new3pr", instance)]);
    let co2 = PropertyBinding {
        siid: 8,
        piid: 1029,
    };
    let temperature = PropertyBinding {
        siid: 7,
        piid: 1001,
    };
    let humidity = PropertyBinding {
        siid: 7,
        piid: 1002,
    };
    let battery = PropertyBinding {
        siid: 4,
        piid: 1003,
    };
    block_on(rig.run(|c| async move {
        assert_eq!(measurement(&c.context, "co2", "co2:8:1029").value, None);
        c.announce();
        let peer = Rc::new(Peer::default());
        for (binding, value) in [
            (co2, json!(650)),
            (temperature, json!(21.5)),
            (humidity, json!(45)),
            (battery, json!(55)),
        ] {
            peer.value("co2", binding, value);
        }
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                measurement(&control.context, "co2", "co2:8:1029").value == Some(650.0)
                    && measurement(&control.context, "co2", "temperature:7:1001").value
                        == Some(21.5)
                    && battery_status(&control.context, "co2")
                        .functions
                        .iter()
                        .all(|function| function.notification_source == Some(PathKind::Local))
            })
            .await;
            let before_temperature = measurement(&control.context, "co2", "temperature:7:1001");
            peer.notify_value_at("co2", co2, json!(700), Some(100), false);
            until(|| measurement(&control.context, "co2", "co2:8:1029").value == Some(700.0)).await;
            assert_eq!(
                measurement(&control.context, "co2", "co2:8:1029").source_time,
                Some(100)
            );
            assert_eq!(
                measurement(&control.context, "co2", "temperature:7:1001"),
                before_temperature
            );
            assert_eq!(
                measurement(&control.context, "co2", "humidity:7:1002").value,
                Some(45.0)
            );
            until(|| {
                work(&control.context, "co2")
                    .physical()
                    .battery_snapshot()
                    .unwrap()
                    .value
                    == Some(55.0)
            })
            .await;
            peer.notify_value_at("co2", temperature, json!(22.0), Some(101), false);
            until(|| {
                measurement(&control.context, "co2", "temperature:7:1001").value == Some(22.0)
            })
            .await;
            assert_eq!(
                measurement(&control.context, "co2", "co2:8:1029").value,
                Some(700.0)
            );
            assert!(control.cloud.lock().unwrap().property_writes.is_empty());
        })
        .await;
    }));
}

#[test]
fn illuminance_keeps_sub_lux_readings_and_updates_from_real_local_notifications() {
    let instance: Value = serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/miot/yeelink-nl1.json"
    ))
    .unwrap();
    let rig = Rig::custom_lights(&[("illuminance", "yeelink.light.nl1", instance)]);
    let illuminance = PropertyBinding { siid: 4, piid: 1 };
    let battery = PropertyBinding { siid: 3, piid: 1 };
    block_on(rig.run(|c| async move {
        assert_eq!(
            measurement(&c.context, "illuminance", "illuminance:4:1").value,
            None
        );
        c.announce();
        let peer = Rc::new(Peer::default());
        peer.value("illuminance", illuminance, json!(0.125));
        peer.value("illuminance", battery, json!(55));
        let control = &c;
        c.peer(peer, |peer| async move {
            until(|| {
                measurement(&control.context, "illuminance", "illuminance:4:1").value == Some(0.125)
                    && battery_status(&control.context, "illuminance")
                        .functions
                        .iter()
                        .all(|function| function.notification_source == Some(PathKind::Local))
            })
            .await;
            for (value, time) in [(0.5, 100), (10.0, 101)] {
                peer.notify_value_at("illuminance", illuminance, json!(value), Some(time), false);
                until(|| {
                    measurement(&control.context, "illuminance", "illuminance:4:1").value
                        == Some(value)
                })
                .await;
                assert_eq!(
                    measurement(&control.context, "illuminance", "illuminance:4:1").source_time,
                    Some(time)
                );
            }
            until(|| {
                work(&control.context, "illuminance")
                    .physical()
                    .battery_snapshot()
                    .unwrap()
                    .value
                    == Some(55.0)
            })
            .await;
            assert!(control.cloud.lock().unwrap().property_writes.is_empty());
        })
        .await;
    }));
}
