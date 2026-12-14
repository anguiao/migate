use super::{Terminal, clean, padded};
use crate::app::catalog::{Device, DeviceList, FunctionInfo, Hidden, Issue, State, Status, kind};
use unicode_width::UnicodeWidthStr;

pub(super) const UNSUPPORTED: &str = "Unsupported MIoT device type";

pub(super) fn availability(device: &Device) -> (&'static str, Option<&'static str>) {
    match device.status {
        Status::Available => ("Available", Some("32")),
        Status::Unavailable => ("Unavailable", Some("31")),
        Status::Initializing => ("Initializing", Some("33")),
        Status::Pending => ("Pending", Some("33")),
        Status::NotPublished => ("Not published", (!device.issues.is_empty()).then_some("31")),
    }
}
pub(super) fn reason(issue: &Issue) -> String {
    match issue {
        Issue::Unavailable(s) => s.clone(),
        Issue::Pending(s) => format!("Pending: {s}"),
        Issue::Recognition { target, reason } => match target {
            Some(target) => format!("Recognition: {target} · {reason}"),
            None => format!("Recognition: {reason}"),
        },
        Issue::Publication(s) => format!("Publication: {s}"),
        Issue::Read(s) => format!("Read: {s}"),
        Issue::Sync(s) => format!("Sync: {s}"),
        Issue::Mapping(s) => format!("Mapping: {s}"),
        Issue::Battery(s) => format!("Battery: {s}"),
    }
}
fn title(text: &str) -> String {
    let mut s = text.replace('-', " ");
    if let Some(first) = s.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    s
}
fn summary(d: &Device) -> String {
    let mut groups: Vec<(&str, usize)> = Vec::new();
    for f in &d.functions {
        if let Some((_, n)) = groups.iter_mut().find(|(k, _)| *k == f.kind) {
            *n += 1
        } else {
            groups.push((&f.kind, 1))
        }
    }
    title(
        &groups
            .into_iter()
            .map(|(kind, n)| {
                if n > 1 {
                    format!("{kind} ×{n}")
                } else {
                    kind.into()
                }
            })
            .collect::<Vec<_>>()
            .join(", "),
    )
}
pub(super) fn hidden(value: &Hidden) -> String {
    match value {
        Hidden::GroupMember(groups) => format!("Hidden in group {}", groups.join(", ")),
        Hidden::Wireless => "Hidden (wireless mode)".into(),
        Hidden::AwaitingMode => "Hidden (waiting for relay mode)".into(),
        Hidden::PublicationPending => "Hidden (publication pending)".into(),
    }
}
pub(super) fn power(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "On",
        Some(false) => "Off",
        None => "Unknown",
    }
}
pub(super) fn stale_suffix(last_known: bool) -> &'static str {
    if last_known { " (last known)" } else { "" }
}

pub(super) fn reading(f: &FunctionInfo) -> String {
    let mut parts = Vec::new();
    match &f.state {
        State::Power(v) => parts.push(power(*v).into()),
        State::Light {
            power: p,
            brightness_percent,
            temperature_kelvin,
            rgb,
            mode,
            supports_temperature,
            supports_rgb,
        } => {
            parts.push(power(*p).into());
            if let Some(v) = brightness_percent {
                parts.push(format!("{v}%"))
            }
            if *supports_temperature && mode.as_deref() != Some("rgb") {
                if let Some(v) = temperature_kelvin {
                    parts.push(format!("{v} K"))
                } else if p.is_some() {
                    parts.push("Temperature unknown".into())
                }
            }
            if *supports_rgb && mode.as_deref() != Some("temperature") {
                if let Some(v) = rgb {
                    parts.push(format!("#{v:06X}"))
                } else if p.is_some() {
                    parts.push("RGB unknown".into())
                }
            }
        }
        State::Curtain { position_percent } => {
            if let Some(v) = position_percent {
                parts.push(format!("{v}%"))
            }
        }
        State::Fan { power: p, speed } => {
            parts.push(power(*p).into());
            if let Some(v) = speed {
                parts.push(format!("Speed {v}"))
            }
        }
        State::AirConditioner {
            power: p,
            mode,
            setpoint_celsius,
        } => {
            parts.push(power(*p).into());
            parts.push(mode.as_deref().map_or_else(|| "Mode unknown".into(), title));
            parts.push(
                setpoint_celsius.map_or_else(|| "Setpoint unknown".into(), |v| format!("{v} °C")),
            );
        }
        State::Heater {
            power: p,
            setpoint_celsius,
        } => {
            parts.push(power(*p).into());
            if let Some(v) = setpoint_celsius {
                parts.push(format!("{v} °C"))
            }
        }
        State::Measurement {
            value,
            unit,
            last_known,
        } => {
            if let Some(v) = value {
                let space = if unit == "%" { "" } else { " " };
                let suffix = stale_suffix(*last_known);
                parts.push(format!("{v}{space}{unit}{suffix}"));
            }
        }
        State::Active { value, last_known } => {
            if let Some(v) = value {
                let (yes, no) = match f.kind.as_str() {
                    kind::CONTACT => ("Open", "Closed"),
                    kind::MOTION => ("Motion detected", "No motion"),
                    _ => ("Occupied", "Unoccupied"),
                };
                let label = if *v { yes } else { no };
                parts.push(format!("{label}{}", stale_suffix(*last_known)));
            }
        }
    }
    if parts.is_empty() {
        "Unknown".into()
    } else {
        parts.join(" · ")
    }
}

impl Terminal {
    pub(super) fn list(&self, list: &DeviceList, expand: bool) -> String {
        let devices = &list.devices;
        if devices.is_empty() {
            return "No matching devices\n0 devices".into();
        }
        let mut lines = Vec::new();
        let did = devices
            .iter()
            .map(|d| clean(&d.did).width())
            .max()
            .unwrap()
            .max(3)
            + 2;
        let name = devices
            .iter()
            .map(|d| clean(&d.name).width())
            .max()
            .unwrap()
            .max(4)
            + 2;
        let state = devices
            .iter()
            .map(|d| availability(d).0.len())
            .max()
            .unwrap()
            + 2;
        let inline = self.fits(did + name + state + 9);
        if !expand && inline {
            lines.push(format!(
                "{}{}{}FUNCTIONS",
                padded("DID", did),
                padded("NAME", name),
                padded("STATE", state)
            ));
        }
        let (id, function_name) =
            devices
                .iter()
                .flat_map(|d| &d.functions)
                .fold((0, 0), |(id, name), f| {
                    (
                        id.max(clean(&f.id).width() + 2),
                        name.max(clean(&f.name).width()),
                    )
                });
        for d in devices {
            let (label, color) = availability(d);
            let status = color.map_or_else(|| label.to_owned(), |c| self.paint(c, label));
            let (number, title) = (clean(&d.did), clean(&d.name));
            let mut visible = did + name + label.len();
            let mut row = if self.fits(visible) {
                format!("{}{}{status}", padded(&number, did), padded(&title, name))
            } else {
                format!("{number}  {title}\n  {status}")
            };
            let mut notes = Vec::new();
            if d.unsupported {
                notes.push(UNSUPPORTED.into());
            }
            if !expand {
                let functions = clean(summary(d));
                if !functions.is_empty() {
                    if inline && self.fits(did + name + state + functions.width()) {
                        row.push_str(&" ".repeat(state - label.len()));
                        visible = did + name + state + functions.width();
                        row.push_str(&functions)
                    } else {
                        row.push_str("\n  ");
                        row.push_str(&functions)
                    }
                }
                for f in &d.functions {
                    if let Some(h) = &f.hidden {
                        notes.push(format!("{}: {}", f.id, hidden(h)))
                    }
                }
            }
            if !d.published
                && d.status != Status::NotPublished
                && d.functions.iter().any(|f| f.hidden.is_none())
            {
                notes.push("Not published".into())
            }
            notes.extend(d.issues.iter().map(reason));
            if !notes.is_empty() {
                let notes = clean(notes.join(" · "));
                if !row.contains('\n') && self.fits(visible + 3 + notes.width()) {
                    row.push_str(&format!(" · {notes}"));
                } else {
                    row.push_str(&format!("\n  {notes}"));
                }
            }
            lines.push(row);
            if expand {
                for f in &d.functions {
                    let mut value = clean(reading(f));
                    if let Some(h) = &f.hidden {
                        value.push_str(&format!(" · {}", clean(hidden(h))))
                    }
                    let (fid, name) = (clean(&f.id), clean(&f.name));
                    let (prefix, column) = if self.fits(2 + id + name.width()) {
                        (format!("  {}", padded(&fid, id)), 2 + id)
                    } else {
                        (format!("  {fid}\n    "), 4)
                    };
                    if self.fits(column + function_name + 2 + value.width()) {
                        lines.push(format!("{prefix}{}  {value}", padded(&name, function_name)))
                    } else if self.fits(column + name.width() + 2 + value.width()) {
                        lines.push(format!("{prefix}{name}  {value}"))
                    } else {
                        lines.push(format!("{prefix}{name}\n    {value}"))
                    }
                }
            }
        }
        let c = &list.counts;
        let mut footer = format!("{} device{}", c.total, if c.total == 1 { "" } else { "s" });
        if !expand {
            for (count, label) in [
                (c.available, "available"),
                (c.unavailable, "unavailable"),
                (c.initializing, "initializing"),
                (c.pending, "pending"),
                (c.not_published, "not published"),
            ] {
                if count != 0 {
                    footer.push_str(&format!(" · {count} {label}"))
                }
            }
        }
        lines.push(footer);
        lines.join("\n")
    }
}
