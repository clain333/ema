//! Prompt assembly (pure) and the per-run frozen variables.

pub mod assemble;

pub use assemble::{
    assemble, assemble_sections, build_tools_list, validate_variables, PromptError, PromptVars,
    MAX_PROMPT_BYTES,
};
