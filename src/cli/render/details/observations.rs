use super::super::{commands::speed, communication::time, list::power};
use super::{Report, measurement, times};
use crate::{
    device::{
        AirConditionerFanSpeed, CurtainMotion, FunctionState::*, LightMode, PropertyObservation,
        StateInput, TemperatureSourceState,
    },
    management::device::{Capabilities, FunctionDetails},
};

impl Report<'_> {
    fn observed<T>(&mut self, name: &str, v: &PropertyObservation<T>) {
        self.field(name, times(v.source_time, v.received_at))
    }
    pub(super) fn observations(&mut self, f: &FunctionDetails, verbose: bool) {
        if verbose && let Some(state) = f.temperature_source {
            self.field(
                "  Temperature source",
                match state {
                    TemperatureSourceState::Available(_) => "Available",
                    TemperatureSourceState::AwaitingReading => "Awaiting reading",
                    TemperatureSourceState::Unavailable => "Unavailable",
                },
            );
        }
        match &f.state {
            Outlet { .. } | Relay { .. } => {}
            Light { lighting: l, .. } => {
                if !verbose {
                    return;
                }
                if matches!(
                    f.capabilities,
                    Capabilities::Light {
                        brightness: true,
                        ..
                    }
                ) && l.brightness_percent.is_none()
                {
                    self.field("  Brightness", "Unknown")
                }
                if let Capabilities::Light {
                    temperature_kelvin,
                    rgb,
                    ..
                } = f.capabilities
                    && (temperature_kelvin.is_some() || rgb)
                {
                    self.field(
                        "  Color mode",
                        match l.mode {
                            Some(LightMode::Temperature) => "Temperature",
                            Some(LightMode::Rgb) => "RGB",
                            None => "Unknown",
                        },
                    );
                }
                if l.mode == Some(LightMode::Rgb)
                    && let Some(v) = l.temperature_kelvin
                {
                    self.field("  Stored white", format!("{v} K"))
                }
                if l.mode == Some(LightMode::Temperature)
                    && let Some(v) = l.color
                {
                    self.field("  Stored RGB", format!("#{:06X}", v.packed()))
                }
            }
            Curtain { curtain: c } => {
                self.field(
                    "  Target",
                    c.target_position
                        .value
                        .map_or_else(|| "Unknown".into(), |v| format!("{v}%")),
                );
                self.field(
                    "  Motion",
                    match c.status.value {
                        None => "Unknown",
                        Some(CurtainMotion::Opening) => "Opening",
                        Some(CurtainMotion::Closing) => "Closing",
                        Some(CurtainMotion::Stopped) => "Stopped",
                    },
                );
                if verbose {
                    self.observed("  Position time", &c.current_position);
                    self.observed("  Target time", &c.target_position);
                    self.observed("  Motion time", &c.status)
                }
            }
            Fan { fan } => {
                if matches!(
                    f.capabilities,
                    Capabilities::Fan {
                        horizontal_swing: true,
                        ..
                    }
                ) {
                    self.field("  Horizontal swing", power(fan.swing.value));
                    if verbose {
                        self.observed("  Swing time", &fan.swing)
                    }
                }
                if verbose {
                    self.observed("  Power time", &fan.power);
                    self.observed("  Speed time", &fan.speed)
                }
            }
            AirConditioner { air_conditioner: a } => {
                self.field("  Fan speed", a.speed.value.map_or("Unknown", speed));
                if matches!(
                    f.capabilities,
                    Capabilities::Thermostat {
                        vertical_swing: Some(true),
                        ..
                    }
                ) {
                    self.field("  Vertical swing", power(a.swing.value));
                    if verbose {
                        self.observed("  Swing time", &a.swing)
                    }
                }
                if verbose {
                    if a.power.value == Some(true)
                        && a.speed.value == Some(AirConditionerFanSpeed::Auto)
                    {
                        self.field("  Current level", "Unknown (automatic speed)")
                    }
                    self.observed("  Power time", &a.power);
                    self.observed("  Mode time", &a.mode);
                    self.observed("  Setpoint time", &a.temperature);
                    self.observed("  Speed time", &a.speed)
                }
            }
            Heater { heater: h } => {
                self.field(
                    "  Mode",
                    match h.power.value {
                        None => "Unknown",
                        Some(false) => "Off",
                        Some(true) => "Heat",
                    },
                );
                if let TemperatureSourceState::Available(m) = h.temperature_source {
                    self.field("  Built-in", measurement(m, verbose))
                } else {
                    self.field("  Built-in", "Unknown");
                    if h.current_temperature.value.is_some() {
                        self.field("  Last known", measurement(h.current_temperature, verbose))
                    }
                }
                if verbose {
                    self.observed("  Power time", &h.power);
                    self.observed("  Setpoint time", &h.temperature)
                }
            }
            Temperature { measurement: m }
            | Humidity { measurement: m }
            | CarbonDioxide { measurement: m }
            | Illuminance { measurement: m } => {
                if verbose {
                    self.field("  Reading time", times(m.source_time, m.received_at))
                } else if m.received_at.is_some() {
                    self.field("  Received", time(m.received_at))
                }
            }
            Contact { state: s } | Motion { state: s } | Occupancy { state: s } => {
                if verbose {
                    self.field(
                        "  Last input",
                        match &s.input {
                            None => "Unknown".into(),
                            Some(StateInput::Property(v)) => format!("Property {v}"),
                            Some(StateInput::Event { siid, eiid }) => {
                                format!("Event {siid}.{eiid}")
                            }
                        },
                    );
                    self.field("  Input time", times(s.source_time, s.received_at));
                }
            }
        }
    }
}
