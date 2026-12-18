//! Project DTO. Project state lives in the project's `AGENTS.md`, not in the
//! database: the store only tracks roots and their session counts.

use crate::model::ids::ProjectId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub root: String,
    pub created_at: i64,
    pub session_count: u32,
}
