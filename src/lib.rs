#![recursion_limit = "256"]
pub mod app;
pub mod cli;
pub mod config;
mod configuration;
mod device;
pub mod management;
pub mod matter;
pub mod storage;
pub mod terminal;
pub mod xiaomi;

pub type RuntimeError = Box<dyn std::error::Error>;
