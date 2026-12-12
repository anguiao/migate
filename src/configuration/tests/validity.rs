use super::support::{fixture, next, scope};
use crate::configuration::CommittedConfiguration;

fn outlet_configuration() -> CommittedConfiguration {
    let outlet = fixture(
        "outlet",
        "cuco.plug.v3",
        include_str!("../../../tests/fixtures/miot/cuco-v3-v2.json"),
    );
    next(
        &CommittedConfiguration::empty(),
        scope("account", "home"),
        vec![outlet],
    )
    .configuration
}

#[test]
fn a_native_function_without_a_reserved_identity_is_rejected() {
    let mut configuration = outlet_configuration();
    assert_eq!(configuration.validate(), Ok(()));
    configuration.devices[0].functions[0].id = "outlet:99".into();
    assert_eq!(
        configuration.validate(),
        Err("Committed native function has no reserved identity")
    );
}

#[test]
fn native_facts_without_a_home_scope_are_rejected() {
    let mut configuration = outlet_configuration();
    assert_eq!(configuration.validate(), Ok(()));
    configuration.scope = None;
    assert_eq!(
        configuration.validate(),
        Err("Committed configuration has facts without a home scope")
    );
}

#[test]
fn in_memory_native_key_mismatch_is_rejected() {
    let mut configuration = outlet_configuration();
    assert_eq!(configuration.validate(), Ok(()));
    configuration.devices[0].native = Some(
        fixture(
            "other",
            "cuco.plug.v3",
            include_str!("../../../tests/fixtures/miot/cuco-v3-v2.json"),
        )
        .native,
    );
    assert_eq!(
        configuration.validate(),
        Err("Committed native facts belong to another device")
    );
}
