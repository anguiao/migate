//! Local command grammar and offline output. No socket or filesystem access.
mod definition;
mod parse;
mod words;

pub use definition::command;
pub use parse::{parse_line, parse_shell};

use crate::management::Request;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Shell,
    Interactive,
    Pipe,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    Run,
    Session,
    Request(Request),
    Print(String),
    Empty,
    History,
    ClearHistory,
    Clear,
    Exit,
}

#[cfg(test)]
mod tests;
