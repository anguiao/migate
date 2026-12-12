use super::*;
use crate::configuration::{
    CommittedConfiguration,
    tests::support::{fixture, next, scope},
};

#[test]
fn composition_keeps_existing_endpoint_and_publishes_each_child_and_shared_battery() {
    let sensor = fixture(
        "composite",
        "xiaomi.sensor_ht.new3pr",
        include_str!("../../../tests/fixtures/miot/xiaomi-new3pr-v1.json"),
    );
    let initial = sensor.previously_recognized(&["temperature:7:1001"], true);
    let first = next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![initial],
    )
    .configuration;
    let key = DeviceKey::new("xiaomi", "composite");
    let old = first.device(&key).unwrap();
    let old_parent = old.endpoint;
    let old_temperature = old.functions[0].endpoint;
    let next = next(&first, scope("account", "home"), vec![sensor]);
    let saved = next.configuration.device(&key).unwrap();
    assert_eq!(saved.endpoint, old_parent);
    assert_eq!(
        saved
            .functions
            .iter()
            .find(|f| f.id == "temperature:7:1001")
            .unwrap()
            .endpoint,
        old_temperature
    );
    assert_eq!(saved.functions.len(), 3);
    let (physical, _receivers) = PhysicalDevice::new(next.derived.served[&key].description.clone());
    let endpoints = saved
        .functions
        .iter()
        .map(|f| (f.id.as_str(), f.endpoint))
        .collect::<Vec<_>>();
    let matter = crate::matter::tests::support::test_matter();
    let model = model_handler(&matter, vec![entry(&physical, saved.endpoint, &endpoints)]);
    model.access(|node| {
        let parent = node.endpoint(saved.endpoint).unwrap();
        assert!(parent.cluster(0x39).is_some());
        assert!(parent.cluster(0x2f).is_some());
        for (id, cluster) in [
            ("temperature:7:1001", 0x0402),
            ("humidity:7:1002", 0x0405),
            ("co2:8:1029", 0x040d),
        ] {
            assert!(parent.cluster(cluster).is_none());
            let child = saved.functions.iter().find(|f| f.id == id).unwrap();
            let endpoint = node.endpoint(child.endpoint).unwrap();
            assert!(endpoint.cluster(cluster).is_some());
            assert!(endpoint.cluster(0x2f).is_none());
        }
    });
}
