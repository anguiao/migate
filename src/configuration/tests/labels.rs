use super::super::default_device_label;

#[test]
fn default_labels_are_bounded_utf8_and_include_model_and_device_id() {
    assert_eq!(
        default_device_label("cuco.plug.v3", "571329355"),
        "cuco.plug.v3 (571329355)"
    );
    assert_eq!(
        default_device_label(&"插座设备".repeat(20), &"设备标识".repeat(20)),
        "插座设备 (识设备标识)"
    );
    assert_eq!(
        default_device_label(&"x".repeat(100), &"1".repeat(128)),
        "xxxxxxxxxxxxx (1111111111111111)"
    );
}
