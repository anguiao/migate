use super::*;

#[test]
fn global_lists_and_access_match_each_fan_shape() {
    for swing in [false, true] {
        let (device, mut receiver) = fan_device("fan", swing);
        fan_model!(&device, handler, im);
        let mut ctx = Context::new(&im, 0x202, 0);
        block_on(async {
            let mut attributes = (0..=6).collect::<Vec<_>>();
            if swing {
                attributes.extend([7, 8]);
            }
            attributes.extend([0xfff8, 0xfff9, 0xfffb, 0xfffc, 0xfffd]);
            for (id, expected) in [(0xfff8, vec![]), (0xfff9, vec![]), (0xfffb, attributes)] {
                ctx.attribute = attr(0x202, id);
                let bytes = read_bytes(&handler, &ctx).await.unwrap();
                let actual = report_value(&bytes)
                    .array()
                    .unwrap()
                    .iter()
                    .map(|value| value.unwrap().u32().unwrap())
                    .collect::<Vec<_>>();
                assert_eq!(actual, expected);
            }
            ctx.attribute = attr(0x202, 0xfffc);
            assert_eq!(
                report_value(&read_bytes(&handler, &ctx).await.unwrap())
                    .u32()
                    .unwrap(),
                if swing { 5 } else { 1 }
            );
            ctx.attribute = attr(0x202, 0xfffd);
            assert_eq!(
                report_value(&read_bytes(&handler, &ctx).await.unwrap())
                    .u16()
                    .unwrap(),
                6
            );
            assert_unpublished_surface(
                &handler,
                &im,
                0x202,
                if swing {
                    &[9, 10, 11]
                } else {
                    &[7, 8, 9, 10, 11]
                },
                &[0, 1, 255],
            )
            .await;
            observe_fan_state(&device.functions()[0], true, 40, 1, false);
            assert_fan_mode_constraints(
                &handler,
                &im,
                &mut receiver,
                &device.functions()[0],
                &[5, 7, 255],
            )
            .await;
        });
    }
}

#[test]
fn two_independent_fan_endpoints_keep_speed_max_two_and_off_low_high() {
    use crate::{matter::storage::StoreAdapter, storage::Store};
    use rs_matter::{
        MATTER_PORT, Matter,
        crypto::default_crypto,
        dm::devices::test::{DAC_PRIVKEY, TEST_DEV_ATT, TEST_DEV_COMM},
        im::{InteractionModel, InteractionModelState},
        transport::exchange::MatterBuffers,
    };

    let (physical, _) = crate::device::PhysicalDevice::new(
        crate::device::PhysicalDeviceDescription::new(
            crate::device::DeviceKey::new("xiaomi", "bath"),
            "Bath",
            ["fan:3:2", "fan:3:4"]
                .map(|id| crate::device::FunctionDescription {
                    id: id.into(),
                    label: id.into(),
                    kind: crate::device::FunctionKind::Fan {
                        horizontal_swing: false,
                        speed_count: 2,
                    },
                })
                .to_vec(),
        )
        .unwrap(),
    );
    for (id, speed) in [("fan:3:2", 2), ("fan:3:4", 1)] {
        let function = physical.function(id).unwrap();
        function.observe_fan(FanValue::Power(true), Some(1), 1);
        function.observe_fan(FanValue::Speed(speed), Some(1), 1);
    }
    let frozen =
        crate::matter::tests::support::entry(&physical, 10, &[("fan:3:2", 11), ("fan:3:4", 12)]);

    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let identity = store.load_identity().unwrap();
    let info = crate::matter::model::basic_info(&identity);
    let matter = Matter::new(&info, TEST_DEV_COMM, &TEST_DEV_ATT, MATTER_PORT);
    let buffers: MatterBuffers = MatterBuffers::new();
    let state: InteractionModelState = InteractionModelState::new();
    let crypto = default_crypto(rand::rng(), DAC_PRIVKEY);
    let kv = matter.kv(StoreAdapter::new(store.matter()));
    let handler = model_handler(&matter, vec![frozen]);
    let im = InteractionModel::new(&matter, &crypto, &buffers, &handler, &kv, &state);

    block_on(async {
        let high = Context::at(&im, 11, 0x202, 2);
        assert_eq!(
            report_value(&read_bytes(&handler, &high).await.unwrap())
                .u8()
                .unwrap(),
            100
        );
    });
    physical
        .function("fan:3:2")
        .unwrap()
        .observe_fan(FanValue::Power(false), Some(2), 2);
    for (endpoint, expected_mode) in [(11, 1), (12, 1)] {
        block_on(async {
            let speed_max = Context::at(&im, endpoint, 0x202, 4);
            assert_eq!(
                report_value(&read_bytes(&handler, &speed_max).await.unwrap())
                    .u8()
                    .unwrap(),
                2
            );
            let sequence = Context::at(&im, endpoint, 0x202, 1);
            assert_eq!(
                report_value(&read_bytes(&handler, &sequence).await.unwrap())
                    .u8()
                    .unwrap(),
                expected_mode
            );
            let setting = Context::at(&im, endpoint, 0x202, 2);
            let percent = report_value(&read_bytes(&handler, &setting).await.unwrap())
                .u8()
                .unwrap();
            if endpoint == 11 {
                // Closed is 0% even though the remembered high level remains.
                assert_eq!(percent, 0);
                assert_eq!(
                    physical
                        .function("fan:3:2")
                        .unwrap()
                        .snapshot()
                        .fan()
                        .unwrap()
                        .speed
                        .value,
                    Some(2)
                );
            } else {
                assert_eq!(percent, 50);
            }
        });
    }
}

#[test]
fn fan_endpoint_publishes_confirmed_device_type_cluster_and_shape() {
    for swing in [false, true] {
        let device = fan_device("fan", swing).0;
        let matter = crate::matter::tests::support::test_matter();
        let model = model_handler(&matter, vec![single_entry(&device)]);
        model.access(|node| {
            let endpoint = node.endpoint(2).unwrap();
            assert!(
                endpoint
                    .device_types
                    .iter()
                    .any(|device| device.dtype == 0x2b && device.drev == 4)
            );
            let parent = node.endpoint(3).unwrap();
            assert!(
                parent
                    .device_types
                    .iter()
                    .any(|device| device.dtype == 0x13)
            );
            assert!(parent.cluster(0x39).is_some());
            assert!(parent.cluster(0x202).is_none());
            assert_eq!(
                endpoint
                    .clusters
                    .iter()
                    .map(|cluster| cluster.id)
                    .collect::<Vec<_>>(),
                [0x1d, 4, 3, 6, 0x202]
            );
            let cluster = endpoint.cluster(0x202).unwrap();
            assert_eq!(cluster.revision, 6);
            assert_eq!(cluster.feature_map, if swing { 5 } else { 1 });
            for id in 0..=6 {
                assert!(cluster.attribute(id).is_some());
            }
            for id in [7, 8] {
                assert_eq!(cluster.attribute(id).is_some(), swing);
            }
            for id in [9, 10, 11] {
                assert!(cluster.attribute(id).is_none());
            }
            assert!(cluster.command(0).is_none());
        });
    }
}
