use super::kind;
use crate::device::{
    AirConditionerMode, FunctionDescription, FunctionSnapshot, FunctionState, LightMode,
    TemperatureSourceState,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum State {
    Power(Option<bool>),
    Light {
        power: Option<bool>,
        brightness_percent: Option<f64>,
        temperature_kelvin: Option<u32>,
        rgb: Option<u32>,
        mode: Option<String>,
        supports_temperature: bool,
        supports_rgb: bool,
    },
    Curtain {
        position_percent: Option<u32>,
    },
    Fan {
        power: Option<bool>,
        speed: Option<u8>,
    },
    AirConditioner {
        power: Option<bool>,
        mode: Option<String>,
        setpoint_celsius: Option<i16>,
    },
    Heater {
        power: Option<bool>,
        setpoint_celsius: Option<i16>,
    },
    Measurement {
        value: Option<f64>,
        unit: String,
        last_known: bool,
    },
    Active {
        value: Option<bool>,
        last_known: bool,
    },
}

pub(super) fn capture(
    description: &FunctionDescription,
    snapshot: &FunctionSnapshot,
    unavailable: bool,
) -> (&'static str, State) {
    use FunctionState::*;
    let temperature_stale = !matches!(
        snapshot.temperature_source(),
        Some(TemperatureSourceState::Available(_))
    );
    let reading = |value: Option<f64>, unit: &str, stale: bool| State::Measurement {
        value,
        unit: unit.to_owned(),
        last_known: value.is_some() && (unavailable || stale),
    };
    let active = |value: Option<bool>| State::Active {
        value,
        last_known: value.is_some() && unavailable,
    };
    match &snapshot.state {
        Outlet { power } => (kind::OUTLET, State::Power(power.value())),
        Relay { power, .. } => (kind::RELAY, State::Power(power.value())),
        Light { power, lighting } => (
            kind::LIGHT,
            State::Light {
                power: power.value(),
                brightness_percent: lighting.brightness_percent,
                temperature_kelvin: lighting.temperature_kelvin,
                rgb: lighting.color.map(|color| color.packed()),
                mode: lighting.mode.map(|m| {
                    match m {
                        LightMode::Rgb => "rgb",
                        LightMode::Temperature => "temperature",
                    }
                    .into()
                }),
                supports_temperature: description.temperature_interval().is_some(),
                supports_rgb: description.supports_rgb(),
            },
        ),
        Curtain { curtain } => (
            kind::CURTAIN,
            State::Curtain {
                position_percent: curtain.current_position.value,
            },
        ),
        Fan { fan } => (
            kind::FAN,
            State::Fan {
                power: fan.power.value,
                speed: fan.speed.value,
            },
        ),
        AirConditioner {
            air_conditioner: ac,
        } => (
            kind::AIR_CONDITIONER,
            State::AirConditioner {
                power: ac.power.value,
                mode: ac.mode.value.map(|mode| {
                    match mode {
                        AirConditionerMode::Cool => "cool",
                        AirConditionerMode::Heat => "heat",
                        AirConditionerMode::Auto => "auto",
                        AirConditionerMode::Fan => "fan",
                        AirConditionerMode::Dry => "dry",
                    }
                    .into()
                }),
                setpoint_celsius: ac.temperature.value,
            },
        ),
        Heater { heater } => (
            kind::HEATER,
            State::Heater {
                power: heater.power.value,
                setpoint_celsius: heater.temperature.value,
            },
        ),
        Temperature { measurement } => (
            kind::TEMPERATURE,
            reading(measurement.value, "°C", temperature_stale),
        ),
        Humidity { measurement } => (kind::HUMIDITY, reading(measurement.value, "%", false)),
        CarbonDioxide { measurement } => (
            kind::CARBON_DIOXIDE,
            reading(measurement.value, "ppm", false),
        ),
        Illuminance { measurement } => {
            (kind::ILLUMINANCE, reading(measurement.value, "lux", false))
        }
        Contact { state } => (kind::CONTACT, active(state.active)),
        Motion { state } => (kind::MOTION, active(state.active)),
        Occupancy { state } => (kind::OCCUPANCY, active(state.active)),
    }
}
