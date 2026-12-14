//! Local command grammar, output and interactive input.
mod client;
mod definition;
pub mod editor;
mod parse;
pub(crate) mod render;
mod words;

pub use client::run_client;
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
