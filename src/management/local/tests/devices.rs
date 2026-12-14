use super::*;
use crate::{
    app::{App, catalog::Operation},
    device::{Availability, DeviceRequest},
    management::{
        Target,
        device::{Change, DeviceError, DeviceResult},
    },
    storage::tests::fixtures,
    xiaomi::{adapter::tests::app_source::AppSource, capability::tests::source::SourceFixture},
};
use std::rc::Rc;

fn target(device: &str) -> Target {
    Target {
        device: device.into(),
        function: None,
    }
}

fn serve(devices: Vec<SourceFixture>, task: impl AsyncFnOnce(&Path, &mut AppSource)) {
    let dir = tempfile::tempdir().unwrap();
    let lock = InstanceLock::acquire(dir.path()).unwrap();
    let listener = Listener::bind(&lock).unwrap();
    let store = Store::open(dir.path()).unwrap();
    let peers = make_peers(&store, PeerFailure::None);
    fixtures::planned(&store, devices);
    let mut source = AppSource::new(&store, None);
    source.confirm_all();
    let management = Management::new(peers.auth.bridge_status().unwrap(), dir.path().into(), 5540);
    management.publish(Rc::new(App::open(source.handle.clone(), store)));
    run(future::or(
        async {
            listener
                .serve(&management, &peers.auth, || panic!(), async || panic!())
                .await
                .unwrap()
        },
        task(dir.path(), &mut source),
    ));
}

#[test]
fn completion_and_binding_recheck_both_ends() {
    serve(
        vec![
            SourceFixture::new(
                "ac",
                "lumi.acpartner.mcn04",
                serde_json::from_str(include_str!(
                    "../../../../tests/fixtures/miot/lumi-mcn04-v1.json"
                ))
                .unwrap(),
            ),
            SourceFixture::new(
                "sensor",
                "miaomiaoce.sensor_ht.t6",
                serde_json::from_str(include_str!(
                    "../../../../tests/fixtures/miot/miaomiaoce-t6-v1.json"
                ))
                .unwrap(),
            ),
        ],
        async |path, source| {
            let mut client = Client::connect(path).await.unwrap();
            let candidates = |name, device| Request::Candidates {
                operation_filter: Some(Operation::SensorSource),
                target: Some(target(name)),
                device,
            };
            let functions = candidates("ac", Some("sensor".into()));
            let Response::Candidates(list) = client
                .execute(&functions, async |_| panic!())
                .await
                .unwrap()
            else {
                panic!()
            };
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].id, "temperature:3:1001");
            assert!(matches!(
                client
                    .execute(&candidates("sensor", None), async |_| panic!())
                    .await,
                Err(ClientError::Service(Failure::Device(
                    DeviceError::Selection(_)
                )))
            ));
            let bind = Request::Bind {
                target: target("ac"),
                source: target("sensor"),
            };
            assert!(matches!(
                client.execute(&bind, async |_| panic!()).await,
                Ok(Response::Device(DeviceResult::Configured {
                    change: Change::Changed,
                    ..
                }))
            ));
            let mut observer = Client::connect(path).await.unwrap();
            let Response::Device(DeviceResult::Show(details)) = observer
                .execute(
                    &Request::Show {
                        device: "ac".into(),
                        verbose: true,
                    },
                    async |_| panic!(),
                )
                .await
                .unwrap()
            else {
                panic!()
            };
            assert_eq!(
                details.functions[0].source.as_ref().unwrap().key.id,
                list[0].id
            );
            source.forbid("sensor");
            let Response::Candidates(list) = client
                .execute(&candidates("ac", None), async |_| panic!())
                .await
                .unwrap()
            else {
                panic!()
            };
            assert!(list.is_empty());
            assert!(matches!(
                client.execute(&bind, async |_| panic!()).await,
                Err(ClientError::Service(Failure::Device(
                    DeviceError::Selection(_)
                )))
            ));
        },
    );
}

#[test]
fn control_outlives_the_client_and_does_not_block_another_session() {
    serve(
        vec![SourceFixture::new(
            "light",
            "xiaomi.light.ceil04",
            serde_json::from_str(include_str!(
                "../../../../tests/fixtures/miot/xiaomi-ceil04-v1.json"
            ))
            .unwrap(),
        )],
        async |path, source| {
            source
                .physical
                .as_ref()
                .unwrap()
                .set_availability(Availability::Available);
            source.read_power(false);
            let mut client = Client::connect(path).await.unwrap();
            let command = Request::SetPower {
                target: target("light"),
                on: true,
            };
            let DeviceRequest::Power(receipt) = future::or(
                async {
                    let _ = client.execute(&command, async |_| panic!()).await;
                    panic!("finished before receipt")
                },
                async { source.receivers[0].next_operation().await.unwrap() },
            )
            .await
            else {
                panic!()
            };
            assert!(client.submitted() && !client.connected());
            let mut next = Client::connect(path).await.unwrap();
            let query = Request::Status { verbose: false };
            assert!(matches!(
                next.execute(&query, async |_| panic!()).await,
                Ok(Response::Status(_))
            ));
            receipt.accept().unwrap();
            assert!(matches!(
                next.execute(&query, async |_| panic!()).await,
                Ok(Response::Status(_))
            ));
        },
    );
}
