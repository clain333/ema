//! Effective configuration assembly. Values are read from the store by `store`,
//! merged here, and every key keeps its provenance.

pub mod resolve;
pub mod schema;

pub use resolve::{resolve, view, ConfigRow, Resolved};
pub use schema::{
    default_config, is_known_key, known_paths, set_known_path, suggest, validate_pair, ConfigError,
};
