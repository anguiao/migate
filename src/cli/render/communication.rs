use super::{Report, commands::binding, timestamp};
use crate::{
    management::device::Communication,
    xiaomi::{
        adapter::{
            DiagnosticObservation, FunctionStatus, LanProtocol, LanState, PathKind, PropertyRole,
            RecoveryStatus, SharedFeedbackStatus,
        },
        capability::SharedFanChannel,
    },
};

fn path(p: Option<PathKind>) -> String {
    p.map_or_else(|| "None".into(), |p| p.to_string())
}
fn observation_source(source: Option<PathKind>) -> String {
    source.map_or_else(|| "Unknown".into(), |s| s.to_string())
}
fn candidates(paths: &[PathKind]) -> String {
    if paths.is_empty() {
        "None".into()
    } else {
        paths
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    }
}
pub(super) fn time(t: Option<i64>) -> String {
    t.map_or_else(|| "Unknown".into(), timestamp)
}
pub(super) fn times(source: Option<i64>, received: Option<i64>) -> String {
    format!("upstream {} · received {}", time(source), time(received))
}
fn property_label(role: PropertyRole) -> &'static str {
    match role {
        PropertyRole::Power => "Power",
        PropertyRole::Mode => "Mode",
        PropertyRole::TargetTemperature => "Setpoint",
        PropertyRole::Speed => "Speed",
        PropertyRole::VerticalSwing => "Vertical swing",
        PropertyRole::ControlRange => "Control range",
        PropertyRole::NativeMode => "Native mode",
        PropertyRole::HorizontalSwing => "Horizontal swing",
        PropertyRole::CurrentPosition => "Current position",
        PropertyRole::TargetPosition => "Target position",
        PropertyRole::CurtainStatus => "Motion",
    }
}

impl Report<'_> {
    pub(super) fn connectivity(&mut self, c: &Communication, verbose: bool) {
        self.heading("Connectivity");
        self.field(
            "Control",
            if c.read_only {
                "Read-only".into()
            } else {
                path(c.selected_control)
            },
        );
        self.field("Read", path(c.selected_read));
        self.field("Notification", path(c.notification_source));
        if verbose {
            if let Some(problem) = &c.sync_limited_reason {
                self.field("Sync limited", problem)
            }
            if let Some(problem) = &c.battery_problem {
                self.field("Battery problem", problem)
            }
            self.field("Control options", candidates(&c.usable_control_paths));
            self.field("Read options", candidates(&c.usable_read_paths));
            self.field(
                "Physical device",
                match c.physical_online {
                    Some(true) => "Online",
                    Some(false) => "Offline",
                    None => "Unknown",
                },
            );
            if c.usable_control_paths.contains(&PathKind::Cloud)
                || c.usable_read_paths.contains(&PathKind::Cloud)
            {
                self.field("Cloud HTTP", "Mijia")
            }
            if let Some(reason) = &c.last_switch_reason {
                self.field("Last switch", reason)
            }
            if let Some(lan) = &c.lan {
                let protocol = match lan.protocol {
                    LanProtocol::Miot => "MIoT properties",
                    LanProtocol::MiotLegacyShared => "MIoT properties and legacy shared feedback",
                    LanProtocol::LegacyMcn02 => "Legacy miIO mapping lumi.acpartner.mcn02",
                };
                let state = match lan.state {
                    LanState::Ineligible => "Ineligible (not a direct IP device)",
                    LanState::MissingCredentials => "Credentials missing",
                    LanState::InvalidCredentials => "Credentials invalid",
                    LanState::Authenticating => "Authenticating",
                    LanState::Ready => "Ready",
                    LanState::Failed => "Failed",
                };
                self.field("Direct LAN", format!("{protocol} · {state}"));
                self.field(
                    "Address",
                    lan.address
                        .map_or_else(|| "Unknown".into(), |ip| ip.to_string()),
                );
                self.field(
                    "Identity",
                    if lan.state == LanState::Ready {
                        "Confirmed"
                    } else {
                        "Unconfirmed"
                    },
                );
                if let Some(msg) = &lan.problem {
                    self.field("LAN problem", msg)
                }
                match lan.recovery {
                    RecoveryStatus::None => {}
                    RecoveryStatus::Running => self.field("LAN recovery", "Running"),
                    RecoveryStatus::Scheduled(t) => {
                        self.field("LAN recovery", format!("Scheduled for {}", timestamp(t)))
                    }
                }
            } else if let Some(reason) = &c.direct_unavailable_reason {
                self.field("Direct LAN", reason)
            }
            if let Some(mode) = &c.standard_mode {
                self.raw("Standard 3.1 mode", mode)
            }
            if let Some(shared) = &c.shared_feedback {
                self.shared(shared)
            }
        }
        for f in &c.functions {
            self.function_path(f, verbose, c.sync_limited_reason.as_deref())
        }
        self.commands(&c.commands, verbose);
    }

    fn raw(&mut self, label: &str, v: &DiagnosticObservation) {
        self.field(
            label,
            format!(
                "{} · source {} · {}",
                v.value,
                observation_source(v.source),
                times(v.source_time, v.received_at)
            ),
        );
        if let Some(reason) = &v.reason {
            self.field("  Reason", reason)
        }
    }
    fn shared(&mut self, s: &SharedFeedbackStatus) {
        self.heading("Shared legacy feedback");
        self.field("Read options", candidates(&s.candidates));
        self.field("Selected read", path(s.selected_read));
        self.field("Last observation", observation_source(s.source));
        self.field("Readback", if s.pending { "Pending" } else { "Settled" });
        if let Some(problem) = &s.read_problem {
            self.field("Read problem", problem)
        }
        for (label, value) in [
            ("bh_mode", &s.native_mode),
            ("fan_speed_idx", &s.fan_speed_index),
            ("temperature", &s.temperature),
        ] {
            if let Some(v) = value {
                self.raw(label, v)
            }
        }
        for f in &s.fans {
            let channel = match f.channel {
                SharedFanChannel::Blow => "Blow",
                SharedFanChannel::Ventilation => "Ventilation",
            };
            let level = match f.level {
                Some(1) => "Low (50%)".into(),
                Some(2) => "High (100%)".into(),
                Some(v) => format!("Level {v}"),
                None => "Unknown".into(),
            };
            self.field(
                &f.function,
                format!("{channel} · {level} · received {}", time(f.received_at)),
            );
            if let Some(reason) = &f.reason {
                self.field("  Reason", reason)
            }
        }
    }
    pub(super) fn function_path(
        &mut self,
        f: &FunctionStatus,
        verbose: bool,
        device_sync: Option<&str>,
    ) {
        let mut summary = format!(
            "Read {} · notification {}",
            path(f.selected_read),
            path(f.notification_source)
        );
        if f.observation_source.is_some() || f.properties.is_empty() {
            summary.push_str(&format!(
                " · last observation source {}",
                observation_source(f.observation_source)
            ));
        } else if !verbose {
            let mut sources = Vec::new();
            for property in &f.properties {
                if !sources.contains(&property.observation_source) {
                    sources.push(property.observation_source);
                }
            }
            let names = sources
                .into_iter()
                .map(observation_source)
                .collect::<Vec<_>>();
            summary.push_str(&format!(" · last property sources {}", names.join(", ")));
        }
        self.field(&f.function, summary);
        if !verbose {
            return;
        }
        if let Some(low) = &f.low_speed {
            self.field(
                "  Low speed",
                format!(
                    "Options {} · selected {}",
                    candidates(&low.candidates),
                    path(low.selected)
                ),
            )
        }
        if let Some(problem) = &f.sync_limited_reason
            && Some(problem.as_str()) != device_sync
            && !f
                .subscriptions
                .iter()
                .chain(f.properties.iter().flat_map(|p| &p.subscriptions))
                .any(|s| s.problem.as_ref() == Some(problem))
        {
            self.field("  Sync limited", problem)
        }
        if let Some(problem) = &f.read_problem
            && !f
                .properties
                .iter()
                .any(|p| p.read_problem.as_ref() == Some(problem))
        {
            self.field("  Read problem", problem)
        }
        for sub in &f.subscriptions {
            self.field(
                "  Subscription",
                format!(
                    "{} {} · {}",
                    sub.source,
                    sub.binding,
                    if sub.ready { "Ready" } else { "Not ready" }
                ),
            );
            if let Some(problem) = &sub.problem {
                self.field("    Problem", problem)
            }
        }
        // A single native state property can drive several logical controls.
        for (index, p) in f.properties.iter().enumerate() {
            if f.properties[..index]
                .iter()
                .any(|other| other.binding == p.binding)
            {
                continue;
            }
            let roles = f.properties[index..]
                .iter()
                .filter(|other| other.binding == p.binding)
                .map(|other| property_label(other.role))
                .collect::<Vec<_>>()
                .join(", ");
            self.field(
                &roles,
                format!(
                    "Property {} · last observation source {} · read {}",
                    binding(p.binding),
                    observation_source(p.observation_source),
                    p.read_problem.as_deref().unwrap_or("no reported problem")
                ),
            );
            if let Some(mode) = p.native_mode {
                self.field(
                    "  Raw mode",
                    format!(
                        "{} · {}",
                        mode.value
                            .map_or_else(|| "Unknown".into(), |v| v.to_string()),
                        times(mode.source_time, mode.received_at)
                    ),
                )
            }
            if let Some(detail) = &p.source_detail {
                self.field("  Source details", detail)
            }
            for sub in &p.subscriptions {
                self.field(
                    "  Subscription",
                    format!(
                        "{} {} · {}",
                        sub.source,
                        sub.binding,
                        if sub.ready { "Ready" } else { "Not ready" }
                    ),
                );
                if let Some(problem) = &sub.problem {
                    self.field("    Problem", problem)
                }
            }
        }
    }
}
