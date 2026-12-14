use super::{Report, list::power};
use crate::{
    device::{
        AirConditionerCommand as Ac, AirConditionerFanSpeed as Speed, AirConditionerMode as Mode,
        CommandError, HeaterCommand, HeaterMode, LightColorTarget, LightDimension,
    },
    management::device::{Channel, CommandRecord, Intent},
    xiaomi::{
        adapter::{CommandTarget, StepReceipt},
        capability::PropertyBinding,
    },
};

pub(super) fn mode(m: Mode) -> &'static str {
    match m {
        Mode::Cool => "Cool",
        Mode::Heat => "Heat",
        Mode::Dry => "Dry",
        Mode::Auto => "Auto",
        Mode::Fan => "Fan",
    }
}
pub(super) fn speed(s: Speed) -> &'static str {
    match s {
        Speed::Auto => "Auto",
        Speed::Low => "Low",
        Speed::Medium => "Medium",
        Speed::High => "High",
    }
}
pub(super) fn binding(b: PropertyBinding) -> String {
    format!("{}.{}", b.siid, b.piid)
}

fn ac(command: Ac) -> String {
    match command {
        Ac::Power(v) => power(Some(v)).into(),
        Ac::Mode(v) => format!("Mode {}", mode(v)),
        Ac::Speed(v) => format!("Speed {}", speed(v)),
        Ac::Temperature(v) => format!("{v} °C"),
        Ac::Swing(v) => format!("Swing {}", power(Some(v))),
        Ac::Combined(t) => [
            t.mode.map(Ac::Mode),
            t.temperature.map(Ac::Temperature),
            t.speed.map(Ac::Speed),
            t.swing.map(Ac::Swing),
        ]
        .into_iter()
        .flatten()
        .map(ac)
        .collect::<Vec<_>>()
        .join(", "),
    }
}
pub(super) fn intent(i: &Intent) -> String {
    match i {
        Intent::Power(v) => power(Some(*v)).into(),
        Intent::Light {
            power: p,
            brightness_percent,
            color,
        } => {
            let mut fields = Vec::new();
            if let Some(v) = p {
                fields.push(power(Some(*v)).into())
            }
            if let Some(v) = brightness_percent {
                fields.push(format!("{v}%"))
            }
            if let Some(c) = color {
                fields.push(match c {
                    LightColorTarget::Temperature(v) => format!("{v} K"),
                    LightColorTarget::Rgb(v) => format!("#{:06X}", v.packed()),
                })
            }
            fields.join(", ")
        }
        Intent::Fan(v) => CommandTarget::Fan(*v).to_string(),
        Intent::Curtain(v) => CommandTarget::Curtain(*v).to_string(),
        Intent::AirConditioner(v) => ac(*v),
        Intent::Heater(v) => match v {
            HeaterCommand::Power(b) => power(Some(*b)).into(),
            HeaterCommand::Mode(HeaterMode::Off) => "Mode off".into(),
            HeaterCommand::Mode(HeaterMode::Heat) => "Mode heat".into(),
            HeaterCommand::Temperature(v) => format!("{v} °C"),
        },
    }
}
fn dimension(d: LightDimension) -> &'static str {
    match d {
        LightDimension::Brightness => "brightness",
        LightDimension::Color => "color",
    }
}
fn result(value: &Result<(), CommandError>) -> String {
    match value {
        Ok(()) => "Accepted".into(),
        Err(CommandError::Timeout) => "Timed out (result unknown)".into(),
        Err(e) => e.to_string(),
    }
}
impl Report<'_> {
    pub(super) fn commands(&mut self, channels: &[Channel], verbose: bool) {
        if !channels
            .iter()
            .any(|c| c.last.is_some() || c.inflight.is_some())
        {
            self.field("Last command", "None")
        }
        for c in channels {
            for (label, cmd) in [("In flight", &c.inflight), ("Last command", &c.last)] {
                if let Some(cmd) = cmd {
                    self.record(label, &c.channel, cmd, verbose)
                }
            }
            if verbose && let Some(a) = &c.light_actions {
                let awaiting = a.awaiting_startup.map_or("none", dimension);
                let last = a.last.as_ref().map_or_else(
                    || "None".into(),
                    |(d, r)| format!("{} · {}", dimension(*d), result(r)),
                );
                self.field(
                    "Light actions",
                    format!(
                        "{} · revision {} · brightness active {} · color active {}",
                        c.channel, a.revision, a.brightness, a.color
                    ),
                );
                self.field(
                    "Awaiting startup",
                    format!(
                        "{awaiting}{}",
                        if a.awaiting_previous {
                            " (previous action)"
                        } else {
                            ""
                        }
                    ),
                );
                self.field("Last action", last);
            }
        }
    }
    fn record(&mut self, label: &str, channel: &str, c: &CommandRecord, verbose: bool) {
        let state = match &c.result {
            None => "Awaiting receipt".into(),
            Some(Ok(())) if c.properties.is_empty() => "Unchanged (no write)".into(),
            Some(r) => result(r),
        };
        let actual = c
            .actual_path
            .map_or_else(|| "not sent".into(), |p| p.to_string());
        self.field(
            label,
            format!(
                "{channel} #{} · {} · actual path {actual} · {state}",
                c.id,
                intent(&c.target)
            ),
        );
        if !verbose {
            return;
        }
        if !c.properties.iter().any(|p| p.binding == c.binding) {
            self.field("  Binding", binding(c.binding))
        }
        for p in &c.properties {
            let write = p
                .native
                .clone()
                .unwrap_or_else(|| format!("{} = {}", binding(p.binding), p.value));
            let route = p.path.map(|p| format!(" via {p}")).unwrap_or_default();
            self.field("  Write", format!("{write}{route}"));
        }
        for (n, step) in c.steps.iter().enumerate() {
            let receipt = match &step.receipt {
                StepReceipt::Awaiting => "Awaiting receipt".into(),
                StepReceipt::Accepted => "Accepted".into(),
                StepReceipt::Rejected(reason) => format!("Rejected: {reason}"),
                StepReceipt::Uncertain(reason) => format!("Result uncertain: {reason}"),
            };
            let name = step.native.clone().unwrap_or_else(|| binding(step.binding));
            self.field(
                &format!("  Step {}", n + 1),
                format!("{name} via {} · {receipt}", step.path),
            );
        }
    }
}
