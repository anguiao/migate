mod bridge;
mod commands;
mod communication;
mod details;
mod list;
mod qr;
#[cfg(test)]
mod tests;

use super::Mode;
use crate::{
    app::catalog::{Alias, Operation, SelectionError},
    device::FunctionKey,
    management::{
        RelayType, Request,
        device::{Change, DeviceError, DeviceResult, Setting},
    },
};
use std::fmt::Display;
use unicode_width::UnicodeWidthStr;

pub(crate) struct Terminal {
    pub width: usize,
    pub height: usize,
    pub color: bool,
    pub mode: Mode,
}

fn clean(value: impl Display) -> String {
    let mut out = String::new();
    for c in value.to_string().chars() {
        if c.is_control() || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}') {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

fn timestamp(value: i64) -> String {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    OffsetDateTime::from_unix_timestamp(value)
        .ok()
        .and_then(|t| t.format(&Rfc3339).ok())
        .unwrap_or_else(|| value.to_string())
}

fn show_command(name: &str, verbose: bool) -> String {
    let arg = if !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "._:-".contains(c))
    {
        name.to_owned()
    } else {
        format!("'{}'", name.replace('\'', "'\"'\"'"))
    };
    let flag = if verbose { " -v" } else { "" };
    if name.starts_with('-') {
        format!("show{flag} -- {arg}")
    } else {
        format!("show {arg}{flag}")
    }
}

fn key(k: &FunctionKey) -> String {
    format!("{} {}", k.device.id, k.id)
}
fn alias(a: &Alias) -> String {
    match &a.function {
        Some(f) => format!(
            "{} belongs to panel {}. Use {} {f}.",
            a.did, a.owner, a.owner
        ),
        None => format!("{} is a group record. Use group DID {}.", a.did, a.owner),
    }
}
fn padded(text: &str, width: usize) -> String {
    format!("{text}{}", " ".repeat(width.saturating_sub(text.width())))
}

impl Terminal {
    fn fits(&self, n: usize) -> bool {
        self.width == 0 || n <= self.width
    }
    fn paint(&self, code: &str, text: &str) -> String {
        if self.color && self.mode != Mode::Pipe {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.into()
        }
    }
    fn command(&self, cmd: &str) -> String {
        if self.mode == Mode::Interactive {
            cmd.into()
        } else {
            format!("migate {cmd}")
        }
    }
    pub(crate) fn error(&self, message: &str) -> String {
        self.paint("31", &clean(message))
    }
    pub(crate) fn unknown(&self, request: &Request) -> String {
        let check = match request {
            Request::SetPower { target, .. }
            | Request::MapRelay { target, .. }
            | Request::Bind { target, .. }
            | Request::Unbind { target } => show_command(&target.device, false),
            Request::Pairing | Request::OpenPairing => "pairing".into(),
            Request::Login | Request::Check | Request::Logout => "auth check".into(),
            _ => "status".into(),
        };
        self.error(&format!(
            "Result unknown. Check with {}.",
            self.command(&check)
        ))
    }
    pub(crate) fn device(&self, request: &Request, result: &DeviceResult) -> String {
        match result {
            DeviceResult::List(list) => {
                self.list(list, matches!(request, Request::List { expand: true, .. }))
            }
            DeviceResult::Show(d) => {
                self.show(d, matches!(request, Request::Show { verbose: true, .. }))
            }
            DeviceResult::Alias(a) => clean(alias(a)),
            DeviceResult::Accepted(k) => clean(format!("Command accepted for {}", key(k))),
            DeviceResult::Configured {
                target,
                setting,
                change,
            } => {
                let value = match setting {
                    Setting::Relay(RelayType::Light) => "Home mapping: light".into(),
                    Setting::Relay(RelayType::Switch) => "Home mapping: switch".into(),
                    Setting::Sensor(Some(k)) => format!("Temperature source: {}", key(k)),
                    Setting::Sensor(None) => "Temperature source: unbound".into(),
                };
                let (label, color) = match change {
                    Change::Changed => ("Changed", "32"),
                    Change::Unchanged => ("Unchanged", "32"),
                    Change::Pending => ("Saved, pending application", "33"),
                };
                format!(
                    "{} · {}",
                    self.paint(color, label),
                    clean(format!("{} · {value}", key(target)))
                )
            }
        }
    }
    pub(crate) fn device_error(&self, e: &DeviceError) -> String {
        use SelectionError::*;
        self.error(&match e {
            DeviceError::Stopped => {
                "Device service stopped. Check ".to_owned() + &self.command("status")
            }
            DeviceError::Configuration { target, reason } => {
                format!("Cannot configure {}: {reason}", key(target))
            }
            DeviceError::Control { target, error } => {
                format!("Cannot control {}: {error}", key(target))
            }
            DeviceError::UnknownResult(k) => format!(
                "Result unknown. Check with {}.",
                self.command(&show_command(&k.device.id, false))
            ),
            DeviceError::Selection(s) => match s {
                UnknownDevice(name) => format!("Unknown device: {name}"),
                UnknownFunction { did, function } => {
                    format!("Unknown function on {did}: {function}")
                }
                AccessDenied { did } => format!("Access denied for {did}"),
                Alias(a) => alias(a),
                AmbiguousDevice(options) | AmbiguousFunction(options) => {
                    let label = if matches!(s, AmbiguousDevice(_)) {
                        "device. Specify a DID"
                    } else {
                        "function. Specify a function ID"
                    };
                    let mut rows = vec![self.error(&format!("Ambiguous {label}:"))];
                    rows.extend(
                        options
                            .iter()
                            .map(|c| format!("  {}  {}", clean(&c.id), clean(&c.name))),
                    );
                    return rows.join("\n");
                }
                Unsupported {
                    did,
                    function,
                    operation,
                } => {
                    let reason = match operation {
                        Operation::Power => "does not support on/off",
                        Operation::Relay => "is not a mappable relay",
                        Operation::SensorTarget => "does not support a temperature binding",
                        Operation::SensorSource => {
                            "is incompatible with this target. Choose a temperature sensor"
                        }
                    };
                    format!(
                        "{} {reason}",
                        function
                            .as_ref()
                            .map_or_else(|| did.clone(), |f| format!("{did} {f}"))
                    )
                }
            },
        })
    }
}

// Keep external values separate from terminal markup until the last step.
struct Report<'a> {
    term: &'a Terminal,
    lines: Vec<String>,
    rows: usize,
}
impl<'a> Report<'a> {
    fn new(term: &'a Terminal) -> Self {
        Self {
            term,
            lines: Vec::new(),
            rows: 0,
        }
    }
    fn heading(&mut self, text: impl Display) {
        let text = clean(text);
        self.rows += self.height(&text);
        self.lines.push(self.term.paint("1", &text))
    }
    fn height(&self, value: &str) -> usize {
        if self.term.width == 0 {
            1
        } else {
            value.width().div_ceil(self.term.width).max(1)
        }
    }
    fn field(&mut self, label: &str, value: impl Display) {
        self.colored(label, value, None)
    }
    fn colored(&mut self, label: &str, value: impl Display, color: Option<&str>) {
        let value = clean(value);
        let label = clean(label);
        let column = 18.max(label.width() + 2);
        let prefix = if self.term.fits(column + value.width()) {
            padded(&label, column)
        } else {
            format!("{label}\n  ")
        };
        self.rows += format!("{prefix}{value}")
            .lines()
            .map(|s| self.height(s))
            .sum::<usize>();
        let value = color.map_or_else(|| value.clone(), |c| self.term.paint(c, &value));
        self.lines.push(prefix + &value)
    }
    fn finish(self) -> String {
        self.lines.join("\n")
    }
}
