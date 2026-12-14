//! Local command grammar, output and interactive input.
mod client;
mod definition;
mod editor;
mod parse;
mod render;
mod words;

pub use client::run_client;
pub use parse::parse_shell;

use definition::command;
use parse::parse_line;

use crate::management::Request;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Shell,
    Interactive,
    Pipe,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum View {
    Standard,
    Verbose,
    Expanded,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Command {
    request: Request,
    view: View,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    Run,
    Session,
    Request(Command),
    Print(String),
    Empty,
    History,
    ClearHistory,
    Clear,
    Exit,
}

fn is_terminal_control(c: char) -> bool {
    c.is_control() || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
}

fn clean(value: impl std::fmt::Display) -> String {
    let mut out = String::new();
    for c in value.to_string().chars() {
        if is_terminal_control(c) {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests;
