//! Pure data and pure functions shared by every layer.

pub mod audit;
pub mod auth;
pub mod config;
pub mod cron;
pub mod event;
pub mod file;
pub mod ids;
pub mod mcp;
pub mod message;
pub mod project;
pub mod prompt;
pub mod proxy;
pub mod schedule;
pub mod session;
pub mod skill;
pub mod time;
pub mod tool;
pub mod ws;

pub use ids::*;

/// Deserialize a field that distinguishes "absent" from JSON `null`.
///
/// With a plain `Option<Option<T>>`, serde maps both a missing field and
/// `null` to `None`, which makes it impossible to clear a nullable setting
/// through a PATCH request.
pub fn deserialize_present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}
