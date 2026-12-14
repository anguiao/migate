use crate::{
    app::catalog::{Candidate, Operation, State},
    cli::{Mode, command, words},
    management::Target,
};
use reedline::LineBuffer;
use std::{io, ops::Range, rc::Rc};

pub(super) struct Menu {
    span: Range<usize>,
    all: Vec<Rc<Row>>,
    pub rows: Vec<Rc<Row>>,
    pub selected: usize,
}

impl Menu {
    pub fn filter(&mut self, buffer: &LineBuffer) {
        let (_, span, prefix) = words::at_cursor(buffer.get_buffer(), buffer.insertion_point());
        if span.start != self.span.start {
            self.rows.clear();
            return;
        }
        self.span = span;
        self.retain(&prefix);
    }

    fn retain(&mut self, prefix: &str) {
        self.selected = 0;
        self.rows.clear();
        self.rows.extend(
            self.all
                .iter()
                .filter(|row| {
                    if row.id.is_empty() {
                        row.insert.starts_with(prefix)
                    } else {
                        row.name.contains(prefix) || row.id.contains(prefix)
                    }
                })
                .cloned(),
        );
    }

    pub fn step(&mut self, forward: bool) {
        let len = self.rows.len();
        self.selected = (self.selected + if forward { 1 } else { len - 1 }) % len;
    }

    pub fn accept(self, buffer: &mut LineBuffer) {
        let mut insert = self.rows[self.selected].insert.clone();
        if self.span.end == buffer.len() {
            insert.push(' ')
        }
        let cursor = self.span.start + insert.len();
        buffer.replace_range(self.span, &insert);
        buffer.set_insertion_point(cursor);
    }
}

pub(super) struct Row {
    pub insert: String,
    pub name: String,
    pub id: String,
    pub detail: String,
}

impl Row {
    fn literal(value: &str) -> Self {
        Self {
            insert: value.into(),
            name: value.into(),
            id: String::new(),
            detail: String::new(),
        }
    }

    fn candidate(c: Candidate) -> Self {
        let insert = if c.insert.chars().any(char::is_control) || c.insert.starts_with('-') {
            c.id.clone()
        } else if c.insert.contains(['"', '\'', '\\']) || c.insert.contains(char::is_whitespace) {
            format!(
                "\"{}\"",
                c.insert.replace('\\', "\\\\").replace('"', "\\\"")
            )
        } else {
            c.insert
        };
        let detail = match c.state {
            None => c.kinds.join(", "),
            Some(State::Measurement {
                value: Some(v),
                unit,
                last_known,
            }) => format!("{v}{unit}{}", if last_known { " (last known)" } else { "" }),
            Some(
                State::Power(power)
                | State::Fan { power, .. }
                | State::Light { power, .. }
                | State::Heater { power, .. }
                | State::AirConditioner { power, .. },
            ) => match power {
                Some(true) => "On",
                Some(false) => "Off",
                None => "Unknown",
            }
            .into(),
            Some(_) => "Unknown".into(),
        };
        Self {
            insert: visible(&insert),
            name: visible(&c.name),
            id: visible(&c.id),
            detail: visible(&detail),
        }
    }
}

fn visible(s: &str) -> String {
    let mut text = String::new();
    for ch in s.chars() {
        if ch.is_control() {
            text.extend(ch.escape_default())
        } else {
            text.push(ch)
        }
    }
    text
}

pub(super) fn complete(
    line: &str,
    cursor: usize,
    provider: &mut super::Provider<'_>,
) -> io::Result<Menu> {
    let (before, span, prefix) = words::at_cursor(line, cursor);
    let all = choices(&before, &prefix, provider)?
        .into_iter()
        .map(Rc::new)
        .collect();
    let mut menu = Menu {
        span,
        all,
        rows: Vec::new(),
        selected: 0,
    };
    menu.retain(&prefix);
    Ok(menu)
}

fn choices(
    before: &[String],
    prefix: &str,
    provider: &mut super::Provider<'_>,
) -> io::Result<Vec<Row>> {
    let mut root = command(Mode::Interactive);
    root.build();
    let mut cmd = &root;
    let help = before.first().is_some_and(|name| name == "help");
    let mut args = &before[usize::from(help)..];
    while let Some((name, rest)) = args.split_first()
        && let Some(sub) = cmd.find_subcommand(name)
    {
        cmd = sub;
        args = rest;
    }
    let mut rows = Vec::new();
    if args.is_empty() {
        rows.extend(cmd.get_subcommands().map(|c| Row::literal(c.get_name())));
    }
    if help {
        return Ok(rows);
    }
    let mut positional = Vec::new();
    let mut used = Vec::new();
    let mut rest = args.iter();
    let mut target = None;
    let mut options = true;
    while let Some(value) = rest.next() {
        if options && value == "--" {
            options = false;
            continue;
        }
        if options && value.starts_with('-') {
            let (flag, inline) = value
                .split_once('=')
                .map_or((value.as_str(), None), |(flag, v)| (flag, Some(v)));
            let Some(arg) = cmd.get_arguments().find(|a| {
                a.get_long() == flag.strip_prefix("--") && flag.starts_with("--")
                    || a.get_short().is_some_and(|s| flag == format!("-{s}"))
            }) else {
                return Ok(vec![]);
            };
            used.push(arg.get_id());
            match arg.get_id().as_str() {
                "from" if (1..=2).contains(&positional.len()) => {
                    target = Some(Target {
                        device: positional.remove(0),
                        function: positional.pop(),
                    });
                    if let Some(v) = inline {
                        positional.push(v.into())
                    }
                }
                "type" => {
                    if inline.is_none() && rest.next().is_none() {
                        return Ok(values(arg, ""));
                    }
                }
                "help" | "from" => return Ok(vec![]),
                _ => {}
            }
        } else {
            positional.push(value.clone())
        }
    }
    if options && prefix.starts_with('-') {
        for arg in cmd.get_arguments().filter(|a| !used.contains(&a.get_id())) {
            if arg.get_id() == "from" && positional.is_empty() {
                continue;
            }
            if let Some(name) = arg.get_long() {
                let flag = format!("--{name}");
                if prefix.starts_with(&format!("{flag}=")) {
                    return Ok(values(arg, &format!("{flag}=")));
                }
                rows.push(Row::literal(&flag));
            }
            if let Some(short) = arg.get_short() {
                rows.push(Row::literal(&format!("-{short}")))
            }
        }
        return Ok(rows);
    }
    let count = positional.len();
    let op = match cmd.get_name() {
        "show" | "list" if count == 0 => None,
        "on" | "off" if count <= 1 => Some(Operation::Power),
        "bind" if count <= 1 && target.is_some() => Some(Operation::SensorSource),
        "bind" | "unbind" if count <= 1 => Some(Operation::SensorTarget),
        "map" if count <= 2 => {
            if count > 0 {
                let arg = cmd
                    .get_positionals()
                    .find(|a| a.get_id() == "TYPE")
                    .unwrap();
                rows.extend(values(arg, ""));
                if count == 2 {
                    return Ok(rows);
                }
            }
            Some(Operation::Relay)
        }
        _ => return Ok(rows),
    };
    rows.extend(
        provider(op, positional.pop(), target)?
            .into_iter()
            .map(Row::candidate),
    );
    Ok(rows)
}

fn values(arg: &clap::Arg, base: &str) -> Vec<Row> {
    arg.get_possible_values()
        .iter()
        .map(|v| Row::literal(&format!("{base}{}", v.get_name())))
        .collect()
}
