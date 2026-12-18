//! EMA: a local-first coding agent.
//!
//! The binary has no flags and no configuration files: everything lives in
//! SQLite next to the executable.

#![forbid(unsafe_code)]

pub mod config;
pub mod core;
pub mod http;
pub mod llm;
pub mod mcp;
pub mod model;
pub mod net;
pub mod platform;
pub mod policy;
pub mod prompt;
pub mod store;
pub mod tools;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
