//! Measurement eligibility across mixed controls, cloud access and online signals.

use super::*;
use crate::xiaomi::cloud::{CloudError, CloudErrorKind};

#[test]
fn cloud_access_applies_to_both_fan_controls_and_read_only_measurements() {
    const DID: &str = "100000001";
    let instance = serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/miot/dmaker-p28-v1.json"
    ))
    .unwrap();
    let (rig, listener, cloud) = with_cloud_rig(Rig::catalog(
        true,
        &[DID],
        &[(DID, "dmaker.fan.p28", instance)],
    ));
    {
        let mut state = rig.cloud.lock().unwrap();
        state.raw_values.insert((DID.into(), 9, 1), json!(21.0));
        state.raw_values.insert((DID.into(), 9, 2), json!(45.0));
    }
    block_on(rig.run(|c| async move {
        future::or(cloud.run(&listener), async {
            until(|| {
                measurement(&c.context, DID, "temperature:9:1").value == Some(21.0)
                    && measurement(&c.context, DID, "humidity:9:2").value == Some(45.0)
                    && c.context
                        .device_status(DID)
                        .communication
                        .functions
                        .iter()
                        .all(|function| function.notification_source == Some(PathKind::Cloud))
            })
            .await;
            let routes = c.context.device_routes(DID);
            assert_eq!(
                routes.functions["fan:2"].control.selected_kind(),
                Some(PathKind::Cloud)
            );
            for id in ["temperature:9:1", "humidity:9:2"] {
                assert!(routes.functions[id].control.selected.is_none());
                assert_eq!(
                    routes.functions[id].read.selected_kind(),
                    Some(PathKind::Cloud)
                );
            }

            cloud.online(DID, false);
            until(|| c.context.device_status(DID).communication.physical_online == Some(false))
                .await;
            let status = c.context.device_status(DID).communication;
            assert_eq!(status.selected_control, None);
            assert!(status.functions.iter().all(|function| {
                function.selected_read.is_none() && function.notification_source.is_none()
            }));
            assert_eq!(
                measurement(&c.context, DID, "temperature:9:1").value,
                Some(21.0)
            );
        })
        .await;
    }));
}

#[test]
fn ble_measurements_ignore_the_cloud_online_flag_but_require_permission() {
    const DID: &str = "blt.sensor";
    let rig = Rig::sensors(&[DID]);
    {
        let mut cloud = rig.cloud.lock().unwrap();
        cloud.raw_values.insert((DID.into(), 3, 1001), json!(18.0));
        cloud.raw_values.insert((DID.into(), 3, 1008), json!(38.0));
        cloud
            .update_times
            .insert((DID.into(), 3, 1001), 1_700_000_500);
    }
    block_on(rig.run(|c| async move {
        wait_cloud_values(&c, DID).await;
        let current = work(&c.context, DID);
        assert_eq!(current.physical().availability(), Availability::Available);
        let status = c.context.device_status(DID).communication;
        assert_eq!(status.selected_control, None);
        assert_eq!(status.selected_read, Some(PathKind::Cloud));
        assert_eq!(status.physical_online, None);
        assert_eq!(
            measurement(&c.context, DID, "temperature:3:1001").source_time,
            Some(1_700_000_500)
        );
        assert!(c.context.control_path_for(DID, "battery").is_none());

        c.context.cloud_property_read_error(
            &c.context.mijia_path().unwrap(),
            &current,
            &CloudError::new(
                "get properties",
                CloudErrorKind::PropertyRejected(-704_010_000),
            ),
        );
        assert_eq!(
            current.physical().availability(),
            Availability::Unavailable("no usable read or notification path".into())
        );
        assert_eq!(
            measurement(&c.context, DID, "temperature:3:1001").value,
            Some(18.0)
        );
        assert_eq!(
            measurement(&c.context, DID, "humidity:3:1008").value,
            Some(38.0)
        );
    }));
}

#[test]
fn a_reliable_offline_sensor_does_not_read_or_become_available() {
    const DID: &str = "100000002";
    let instance = serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/miot/linp-hb01-v3.json"
    ))
    .unwrap();
    let rig = Rig::catalog(true, &[DID], &[(DID, "linp.sensor_occupy.hb01", instance)]);
    block_on(rig.run(|c| async move {
        until(|| c.context.device_status(DID).communication.physical_online == Some(false)).await;
        assert!(c.cloud.lock().unwrap().property_reads.is_empty());
        assert_eq!(
            work(&c.context, DID).physical().availability(),
            Availability::Unavailable("no usable read or notification path".into())
        );
        let status = c.context.device_status(DID).communication;
        assert_eq!(status.selected_control, None);
        assert_eq!(status.selected_read, None);
        assert_eq!(measurement(&c.context, DID, "illuminance:2:5").value, None);
        assert_eq!(
            function(&c.context, DID, "occupancy:2:1")
                .snapshot()
                .state_sensor()
                .unwrap()
                .active,
            None
        );
    }));
}
