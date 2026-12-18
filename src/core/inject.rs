//! Per-turn context: the project's `AGENTS.md`.
//!
//! It used to be a prompt segment inside the frozen system prefix. It changes
//! far more often than the rules do — the agent rewrites `AGENTS.md` all the
//! time — so keeping it in the prefix invalidated the whole prompt cache on
//! every edit. It is now an extra `system` message placed right after the user
//! message of the current turn: the prefix stays byte-stable and only the tail
//! is re-billed.

/// One `system` message per non-empty block. Empty blocks are dropped so no
/// empty system message is ever sent.
pub fn turn_context(agents_md: &str) -> Vec<String> {
    let text = agents_md.trim();
    if text.is_empty() {
        Vec::new()
    } else {
        vec![text.to_string()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_context_is_omitted() {
        assert!(turn_context("").is_empty());
        assert!(turn_context("  \n").is_empty());
    }

    #[test]
    fn project_state_is_a_single_trimmed_block() {
        let ctx = turn_context("  <project_instructions>\nx\n</project_instructions>  ");
        assert_eq!(
            ctx,
            vec!["<project_instructions>\nx\n</project_instructions>".to_string()]
        );
    }
}
