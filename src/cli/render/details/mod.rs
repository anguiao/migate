mod observations;
use super::{
    Report, Terminal,
    commands::{binding, intent, mode, speed},
    communication::times,
    key,
    list::{UNSUPPORTED, availability, hidden, reading, reason, stale_suffix},
};
use crate::{
    app::catalog::{FunctionInfo, Issue, Status},
    device::{AmbientTemperature, FunctionState, MeasurementSnapshot, RelayMode},
    management::device::{Capabilities, Details, FunctionDetails, GroupSource, Identity},
};

fn capabilities(c: &Capabilities) -> String {
    match c {
        Capabilities::Outlet | Capabilities::Relay => "On/off".into(),
        Capabilities::Curtain => "Curtain position and stop".into(),
        Capabilities::Contact => "Contact".into(),
        Capabilities::Motion => "Motion".into(),
        Capabilities::Occupancy => "Occupancy".into(),
        Capabilities::Light {
            brightness,
            temperature_kelvin,
            rgb,
        } => {
            let mut values = vec!["On/off".into()];
            if *brightness {
                values.push("brightness".into())
            }
            if let Some((min, max)) = temperature_kelvin {
                values.push(format!("{min}–{max} K"))
            }
            if *rgb {
                values.push("RGB".into())
            }
            values.join(", ")
        }
        Capabilities::Thermostat {
            min,
            max,
            step,
            vertical_swing,
        } => {
            let swing = if *vertical_swing == Some(true) {
                " · vertical swing"
            } else {
                ""
            };
            format!("On/off · {min}–{max} °C · step {step} °C{swing}")
        }
        Capabilities::Fan {
            horizontal_swing,
            speed_count,
        } => format!(
            "On/off · {speed_count} speeds{}",
            if *horizontal_swing {
                " · horizontal swing"
            } else {
                ""
            }
        ),
        Capabilities::Measurement { min, max } => format!("Measurement range {min}–{max}"),
    }
}
fn publication(published: bool) -> &'static str {
    if published {
        "Published"
    } else {
        "Not published"
    }
}
fn group_type(physical: bool) -> &'static str {
    if physical { "Physical" } else { "Virtual" }
}
fn relay_mode(value: Option<RelayMode>) -> &'static str {
    match value {
        Some(RelayMode::Wired) => "Wired",
        Some(RelayMode::Wireless) => "Wireless",
        None => "Unknown",
    }
}
fn measurement(m: MeasurementSnapshot, verbose: bool) -> String {
    let mut value = m
        .value
        .map_or_else(|| "Unknown".into(), |v| format!("{v} °C"));
    if verbose {
        value.push_str(&format!(" · {}", times(m.source_time, m.received_at)))
    }
    value
}

impl Terminal {
    pub(super) fn show(&self, d: &Details, verbose: bool) -> String {
        let mut r = Report::new(self);
        let dev = &d.device;
        r.heading(format!("{}  {}", dev.name, dev.did));
        r.field("Model", d.model.as_deref().unwrap_or("Unknown"));
        let (label, color) = availability(dev);
        r.colored("Availability", label, color);
        if dev.unsupported {
            r.field("Reason", UNSUPPORTED);
        }
        for issue in &dev.issues {
            if verbose
                && match issue {
                    Issue::Recognition {
                        target: Some(target),
                        reason,
                    } => d.recognition.as_ref().is_some_and(|rec| {
                        rec.diagnostics
                            .iter()
                            .any(|v| &v.target == target && &v.reason == reason)
                    }),
                    Issue::Mapping(s) => d
                        .functions
                        .iter()
                        .any(|f| f.mapping_issue.as_ref() == Some(s)),
                    Issue::Read(_) | Issue::Sync(_) | Issue::Battery(_) => {
                        d.communication.is_some()
                    }
                    _ => false,
                }
            {
                continue;
            }
            r.field("Reason", reason(issue));
        }
        if let Some(c) = &d.communication
            && let Some(msg) = &c.status.unavailable_reason
            && !dev
                .issues
                .iter()
                .any(|i| matches!(i,Issue::Unavailable(s) if s==msg))
        {
            r.field(
                if c.status.read_only {
                    "Read unavailable"
                } else {
                    "Control unavailable"
                },
                msg,
            );
        }
        let relay_count = d
            .functions
            .iter()
            .filter(|f| matches!(f.state, FunctionState::Relay { .. }))
            .count();
        if relay_count > 0 {
            let published = d
                .functions
                .iter()
                .filter_map(|f| f.relay.as_ref())
                .filter(|r| r.identity.published)
                .count();
            r.field(
                "Matter",
                format!("Relay endpoints published {published}/{relay_count}"),
            );
        } else if !verbose || d.identity.is_none() {
            r.field("Matter", publication(dev.published));
        }
        if verbose {
            r.configuration(d, relay_count > 0)
        }
        if !dev.functions.is_empty() {
            r.heading("Functions")
        }
        for info in &dev.functions {
            let f = d
                .functions
                .iter()
                .find(|f| f.id == info.id)
                .expect("catalog and details share a snapshot");
            r.field(&info.id, format!("{} · {}", info.name, reading(info)));
            if let Some(h) = &info.hidden {
                r.field("  Matter", hidden(h))
            }
            r.settings(f, verbose);
            if verbose {
                r.function_details(f, info, d)
            }
            r.observations(f, verbose);
        }
        if let Some(b) = d.battery {
            let value = b.value.map_or_else(
                || "Unknown".into(),
                |v| format!("{v}%{}", stale_suffix(dev.status == Status::Unavailable)),
            );
            r.field(
                "Shared battery",
                if verbose {
                    format!("{value} · {}", times(b.source_time, b.received_at))
                } else {
                    value
                },
            );
        }
        if let Some(c) = &d.communication {
            r.connectivity(&c.status, verbose);
            r.commands(&c.commands, verbose);
        }
        if !verbose {
            r.heading(format!(
                "For diagnostics, run {}",
                self.command(&super::show_command(&dev.did, true))
            ))
        }
        r.finish()
    }
}
impl Report<'_> {
    fn identity(&mut self, label: &str, id: &Identity) {
        self.field(
            label,
            format!(
                "Endpoint {} · unique ID {} · configuration version {} · {}",
                id.endpoint,
                id.unique_id,
                id.configuration_version,
                publication(id.published)
            ),
        )
    }
    fn configuration(&mut self, d: &Details, has_relays: bool) {
        self.heading("Recognition and publication");
        self.field("Root version", d.root_version);
        self.field("Configurable", if d.configurable { "Yes" } else { "No" });
        if let Some(instance) = &d.instance_type {
            self.field("Instance type", instance)
        }
        if let Some(id) = &d.identity {
            self.identity(
                if has_relays {
                    "Parent identity"
                } else {
                    "Matter identity"
                },
                id,
            )
        }
        if let Some(rec) = &d.recognition {
            self.field("Category", rec.category());
            for patch in &rec.patches {
                self.field(
                    "Patch",
                    format!("{} · {} ({})", patch.id, patch.target, patch.stage),
                )
            }
            for problem in &rec.diagnostics {
                self.field(
                    "Recognition",
                    format!("{} · {}", problem.target(), problem.reason()),
                )
            }
        }
        if let Some(b) = d.battery_binding {
            self.field("Battery property", binding(b))
        } else if d.battery_service_missing {
            self.field("Battery", "No battery service")
        }
        if let Some(b) = d.refresh_trigger {
            self.field("Refresh trigger", binding(b))
        }
        for m in &d.memberships {
            self.field(
                "Group membership",
                format!(
                    "{} {} · {} · {}",
                    group_type(m.physical),
                    m.did,
                    publication(m.published),
                    if m.active { "Active" } else { "Inactive" }
                ),
            );
            if let Some(e) = &m.error {
                self.field("  Relation error", e)
            } else if !m.has_description {
                self.field("  Description", "Missing group instance type")
            }
        }
        if let Some(g) = &d.group {
            let rel = &g.relation;
            self.field(
                "Light group",
                format!(
                    "{} · record {} · {}",
                    group_type(rel.is_physical),
                    rel.record_did,
                    if rel.active { "Active" } else { "Inactive" }
                ),
            );
            self.field("Members", rel.members.join(", "));
            self.field(
                "State source",
                match g.state_source {
                    GroupSource::Members => {
                        "Members · any on, mean brightness, representative color"
                    }
                    GroupSource::Native => "Native group",
                    GroupSource::NativeWithMemberColor => {
                        "Native group · RGB and mode from representative member"
                    }
                    GroupSource::Unpublished => "Not published",
                },
            );
            if let Some(reason) = &g.repair_reason {
                self.field("RGB repair", reason)
            }
            for issue in &g.member_issues {
                self.field("Member issue", issue)
            }
        }
    }
    fn settings(&mut self, f: &FunctionDetails, verbose: bool) {
        if let FunctionState::Relay { mode, .. } = f.state {
            self.field("  Relay mode", relay_mode(mode));
            if let Some(r) = &f.relay {
                if mode.is_none() {
                    self.field("  Saved mode", relay_mode(r.saved_mode))
                }
                self.field("  Home mapping", r.mapping.as_str());
                if mode.or(r.saved_mode) == Some(RelayMode::Wireless) {
                    self.field("  On/off", "Operates the physical load in wireless mode")
                }
                if verbose {
                    self.identity("  Relay identity", &r.identity);
                    self.field(
                        "  Power property",
                        format!("{} (read/write/notify)", binding(r.power)),
                    );
                    self.field(
                        "  Mode property",
                        format!(
                            "{} (read{})",
                            binding(r.mode),
                            if r.mode_notify { "/notify" } else { "" }
                        ),
                    );
                }
            } else {
                self.field("  Home mapping", "Awaiting relay configuration")
            }
        }
        if let Some(s) = &f.source {
            self.field("  Sensor", format!("{} · {}", s.name, key(&s.key)));
            if let Some(m) = s.last_reading
                && m.value.is_some()
            {
                self.field("  Last known", measurement(m, verbose))
            }
            if verbose && let Some(c) = &s.communication {
                self.function_path(c, true, None)
            }
        }
        if let Some(a) = f.ambient {
            self.field(
                "  Ambient",
                match a {
                    AmbientTemperature::Unbound => "Unknown (unbound)".into(),
                    AmbientTemperature::SourceMissing => {
                        "Unknown (source missing or access revoked)".into()
                    }
                    AmbientTemperature::SourceUnavailable => "Unknown (source unavailable)".into(),
                    AmbientTemperature::AwaitingReading => "Unknown (awaiting reading)".into(),
                    AmbientTemperature::Available(m) => measurement(m, verbose),
                },
            );
        }
    }
    fn function_details(&mut self, f: &FunctionDetails, info: &FunctionInfo, d: &Details) {
        if let Some(rec) = &d.recognition {
            self.field(
                "  Role",
                if rec.core().contains(&f.id) {
                    "Core"
                } else {
                    "Additional"
                },
            );
        }
        if let Some(id) = f.endpoint
            && f.relay.as_ref().is_none_or(|r| r.identity.endpoint != id)
        {
            self.field("  Endpoint", id)
        }
        self.field("  Capabilities", capabilities(&f.capabilities));
        if f.capabilities != f.native_capabilities {
            self.field("  Native", capabilities(&f.native_capabilities))
        }
        if f.relay.is_none() && !f.properties.is_empty() {
            self.field(
                "  Bindings",
                f.properties
                    .iter()
                    .copied()
                    .map(binding)
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        if let Some(event) = &f.event {
            self.field("  Event", format!("{}.{}", event.siid, event.eiid))
        }
        for b in &f.arguments {
            self.field("  Event argument", binding(*b))
        }
        if let Some(msg) = &f.mapping_issue {
            self.field("  Mapping issue", msg)
        }
        if let Some(ready) = f.constraints_ready {
            self.field(
                "  Control range",
                if !ready {
                    "Awaiting source confirmation"
                } else if f.constraints.is_empty() {
                    "Unknown"
                } else {
                    "Confirmed"
                },
            );
        }
        for c in &f.constraints {
            self.field(
                mode(c.mode),
                format!(
                    "{} °C · speeds {}",
                    c.temperatures
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", "),
                    c.speeds
                        .iter()
                        .copied()
                        .map(speed)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            );
        }
        for i in &f.pending {
            self.field("  Queued", intent(i))
        }
        if !info.on_off {
            self.field("  On/off", "Unsupported")
        }
    }
}
