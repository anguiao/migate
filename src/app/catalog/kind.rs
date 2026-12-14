//! Stable function identifiers shared by the catalog, selectors and command line.

pub const OUTLET: &str = "outlet";
pub const RELAY: &str = "relay";
pub const LIGHT: &str = "light";
pub const CURTAIN: &str = "curtain";
pub const FAN: &str = "fan";
pub const AIR_CONDITIONER: &str = "air-conditioner";
pub const HEATER: &str = "heater";
pub const TEMPERATURE: &str = "temperature";
pub const HUMIDITY: &str = "humidity";
pub const CARBON_DIOXIDE: &str = "co2";
pub const ILLUMINANCE: &str = "illuminance";
pub const CONTACT: &str = "contact";
pub const MOTION: &str = "motion";
pub const OCCUPANCY: &str = "occupancy";

pub const ALL: [&str; 14] = [
    OUTLET,
    RELAY,
    LIGHT,
    CURTAIN,
    FAN,
    AIR_CONDITIONER,
    HEATER,
    TEMPERATURE,
    HUMIDITY,
    CARBON_DIOXIDE,
    ILLUMINANCE,
    CONTACT,
    MOTION,
    OCCUPANCY,
];
