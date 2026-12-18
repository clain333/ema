//! Agent loop, prompt snapshot, compaction and sub-agents.

pub mod ai_approval;
pub mod compact;
pub mod compact_summarize;
pub mod convert;
pub mod exec;
pub mod inject;
pub mod llm_log;
pub mod prompt;
pub mod role;
pub mod run;
pub mod run_util;
pub mod tool_exec;

pub use run::{run_agent, Approver, DenyAll, EventFn, RunDeps, RunOptions, RunOutcome};
