//! Platform-specific process, shell and path helpers.
//!
//! EMA runs on Unix (Linux/macOS) and Windows. Everything that depends on the
//! host OS is kept here so the rest of the code stays portable:
//!
//! * the shell used by the `bash` tool and internal `exec_shell` helpers
//!   (`bash`/`sh` on Unix, Git Bash/PowerShell/cmd on Windows);
//! * the small environment whitelist passed to child processes;
//! * resolving bare program names on Windows (`npx` -> `npx.cmd`);
//! * canonicalizing paths without the `\\?\` verbatim prefix on Windows;
//! * locating the user's home directory and the Windows command interpreter.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Which shell dialect the current platform shell understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Bash,
    Sh,
    PowerShell,
    Cmd,
    Shell,
}

impl ShellKind {
    /// Short name used in error messages and diagnostics.
    pub fn label(self) -> &'static str {
        match self {
            ShellKind::Bash => "bash",
            ShellKind::Sh => "sh",
            ShellKind::PowerShell => "powershell",
            ShellKind::Cmd => "cmd",
            ShellKind::Shell => "shell",
        }
    }

    /// Tool description shown to the model.
    pub fn description(self) -> &'static str {
        match self {
            ShellKind::Bash => "Run a shell command in the session working directory. Use it for ls, rg, find, tests and builds. Non-zero exit codes are reported, not treated as tool failures.",
            ShellKind::Sh => "Run a POSIX shell command in the session working directory. Use it for ls, rg, find, tests and builds. Non-zero exit codes are reported, not treated as tool failures.",
            ShellKind::PowerShell => "Run a PowerShell command in the session working directory. Use it for directory listings, search, tests and builds. Non-zero exit codes are reported, not treated as tool failures.",
            ShellKind::Cmd => "Run a Windows cmd command in the session working directory. Use it for directory listings, search, tests and builds. Non-zero exit codes are reported, not treated as tool failures.",
            ShellKind::Shell => "Run a shell command in the session working directory. Use it for listings, search, tests and builds. Non-zero exit codes are reported, not treated as tool failures.",
        }
    }

    /// One-line prompt snippet for the tools section.
    pub fn prompt_snippet(self) -> &'static str {
        match self {
            ShellKind::Bash | ShellKind::Sh => "运行 shell 命令（ls、rg、find、测试）",
            ShellKind::PowerShell => "运行 shell 命令（当前为 PowerShell，使用 PowerShell 语法）",
            ShellKind::Cmd => "运行 shell 命令（当前为 cmd，使用 cmd 语法）",
            ShellKind::Shell => "运行 shell 命令（ls、rg、find、测试）",
        }
    }
}

/// A concrete shell command builder: program + argument prefix + dialect.
#[derive(Debug, Clone)]
pub struct ShellSpec {
    pub program: PathBuf,
    pub prefix_args: Vec<String>,
    pub kind: ShellKind,
}

impl ShellSpec {
    /// Build a `tokio::process::Command` that runs `command` in this shell.
    pub fn command(&self, command: &str) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(&self.program);
        cmd.args(&self.prefix_args);
        match self.kind {
            ShellKind::Cmd => {
                #[cfg(windows)]
                {
                    // `cmd /C` parses a single command line string; using
                    // Rust's ordinary argument quoting would escape the inner
                    // quotes and break commands containing quotes or pipes.
                    cmd.raw_arg(format!(" \"{command}\""));
                    return cmd;
                }
                #[cfg(not(windows))]
                {
                    cmd.arg(command);
                }
            }
            _ => {
                cmd.arg(command);
            }
        }
        cmd
    }
}

/// The shell used for the `bash` tool, `exec_shell` and verification commands.
pub fn shell() -> &'static ShellSpec {
    static SHELL: OnceLock<ShellSpec> = OnceLock::new();
    SHELL.get_or_init(detect_shell)
}

fn shell_spec(program: PathBuf, kind: ShellKind) -> ShellSpec {
    let prefix_args = match kind {
        ShellKind::Bash | ShellKind::Sh | ShellKind::Shell => vec!["-c".to_string()],
        ShellKind::PowerShell => vec![
            "-NoLogo".to_string(),
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-Command".to_string(),
        ],
        ShellKind::Cmd => vec!["/D".to_string(), "/S".to_string(), "/C".to_string()],
    };
    ShellSpec {
        program,
        prefix_args,
        kind,
    }
}

fn override_shell(raw: &str) -> ShellSpec {
    let program = resolve_program(raw);
    let stem = Path::new(raw)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let kind = if cfg!(windows) {
        match stem.as_str() {
            "cmd" => ShellKind::Cmd,
            "powershell" | "pwsh" => ShellKind::PowerShell,
            "bash" => ShellKind::Bash,
            "sh" | "zsh" | "dash" | "ksh" | "fish" => ShellKind::Sh,
            _ => ShellKind::Shell,
        }
    } else if stem.contains("bash") {
        ShellKind::Bash
    } else if stem == "sh" || stem.ends_with("sh") {
        ShellKind::Sh
    } else {
        ShellKind::Shell
    };
    shell_spec(program, kind)
}

#[cfg(not(windows))]
fn detect_shell() -> ShellSpec {
    if let Some(raw) = nonempty_env("EMA_SHELL") {
        if let Some(raw) = raw.to_str() {
            return override_shell(raw);
        }
    }
    if let Some(bash) = find_in_path("bash") {
        return shell_spec(bash, ShellKind::Bash);
    }
    if Path::new("/bin/bash").is_file() {
        return shell_spec(PathBuf::from("/bin/bash"), ShellKind::Bash);
    }
    let sh = if Path::new("/bin/sh").is_file() {
        PathBuf::from("/bin/sh")
    } else {
        PathBuf::from("sh")
    };
    shell_spec(sh, ShellKind::Sh)
}

#[cfg(windows)]
fn detect_shell() -> ShellSpec {
    if let Some(raw) = nonempty_env("EMA_SHELL") {
        if let Some(raw) = raw.to_str() {
            return override_shell(raw);
        }
    }
    if let Some(bash) = find_git_bash() {
        return shell_spec(bash, ShellKind::Bash);
    }
    if let Some(powershell) = find_powershell() {
        return shell_spec(powershell, ShellKind::PowerShell);
    }
    shell_spec(comspec_program(), ShellKind::Cmd)
}

#[cfg(windows)]
fn find_git_bash() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for key in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        if let Some(dir) = nonempty_env(key) {
            let dir = PathBuf::from(dir);
            candidates.push(dir.join("Git").join("bin").join("bash.exe"));
            candidates.push(dir.join("Git").join("usr").join("bin").join("bash.exe"));
        }
    }
    if let Some(local) = nonempty_env("LOCALAPPDATA") {
        let dir = PathBuf::from(local);
        candidates.push(
            dir.join("Programs")
                .join("Git")
                .join("bin")
                .join("bash.exe"),
        );
        candidates.push(
            dir.join("Programs")
                .join("Git")
                .join("usr")
                .join("bin")
                .join("bash.exe"),
        );
    }
    if let Some(home) = home_dir() {
        candidates.push(
            home.join("scoop")
                .join("apps")
                .join("git")
                .join("current")
                .join("bin")
                .join("bash.exe"),
        );
    }
    for candidate in candidates {
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(path) = find_in_path("bash.exe") {
        let text = path
            .to_string_lossy()
            .to_ascii_lowercase()
            .replace('/', "\\");
        if !text.contains("\\windows\\system32")
            && !text.contains("\\windows\\syswow64")
            && !text.contains("\\microsoft\\windowsapps")
        {
            return Some(path);
        }
    }
    None
}

#[cfg(windows)]
fn find_powershell() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(root) = nonempty_env("SystemRoot") {
        candidates.push(
            PathBuf::from(root)
                .join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe"),
        );
    }
    if let Some(path) = find_in_path("pwsh.exe") {
        candidates.insert(0, path);
    }
    if let Some(path) = find_in_path("powershell.exe") {
        candidates.push(path);
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Windows command interpreter path, falling back to `cmd.exe` elsewhere.
pub fn comspec_program() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(raw) = nonempty_env("ComSpec") {
            let path = PathBuf::from(raw);
            if path.is_file() {
                return path;
            }
        }
        if let Some(root) = nonempty_env("SystemRoot") {
            let path = PathBuf::from(root).join("System32").join("cmd.exe");
            if path.is_file() {
                return path;
            }
        }
        PathBuf::from("cmd.exe")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("cmd.exe")
    }
}

/// Resolve a bare program name against `PATH` (and `PATHEXT` on Windows).
pub fn resolve_program(program: &str) -> PathBuf {
    let trimmed = program.trim();
    if trimmed.is_empty() {
        return PathBuf::from(program);
    }
    let path = Path::new(trimmed);
    #[cfg(windows)]
    {
        let has_separator = trimmed.contains('\\') || trimmed.contains('/');
        if has_separator || path.is_absolute() {
            if path.is_file() {
                return path.to_path_buf();
            }
            if path.extension().is_none() {
                for ext in pathext() {
                    let candidate = append_ext(path, &ext);
                    if candidate.is_file() {
                        return candidate;
                    }
                }
            }
            return path.to_path_buf();
        }
        find_in_path_with_ext(trimmed).unwrap_or_else(|| path.to_path_buf())
    }
    #[cfg(not(windows))]
    {
        if trimmed.contains('/') {
            path.to_path_buf()
        } else {
            find_in_path(trimmed).unwrap_or_else(|| path.to_path_buf())
        }
    }
}

fn nonempty_env(key: &str) -> Option<OsString> {
    std::env::var_os(key).filter(|v| !v.is_empty())
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_env = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_env) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(windows)]
fn pathext() -> Vec<String> {
    std::env::var("PATHEXT")
        .ok()
        .map(|value| {
            value
                .split(';')
                .filter(|ext| !ext.is_empty())
                .map(|ext| ext.to_ascii_lowercase())
                .collect::<Vec<_>>()
        })
        .filter(|exts| !exts.is_empty())
        .unwrap_or_else(|| vec![".com".into(), ".exe".into(), ".bat".into(), ".cmd".into()])
}

#[cfg(windows)]
fn append_ext(path: &Path, ext: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(ext);
    PathBuf::from(os)
}

#[cfg(windows)]
fn find_in_path_with_ext(name: &str) -> Option<PathBuf> {
    let path_env = std::env::var_os("PATH")?;
    let has_ext = Path::new(name).extension().is_some();
    let exts = pathext();
    for dir in std::env::split_paths(&path_env) {
        if has_ext {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
            continue;
        }
        for ext in &exts {
            let candidate = append_ext(&dir.join(name), ext);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(windows)]
fn is_batch_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
        .unwrap_or(false)
}

/// A resolved command invocation, including the `cmd /C` wrapper needed for
/// Windows `.cmd`/`.bat` shims such as `npx.cmd`.
#[derive(Debug, Clone)]
pub struct Invocation {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    #[cfg(windows)]
    raw_tail: Option<String>,
}

impl Invocation {
    /// Create a `tokio::process::Command` for this invocation. Callers still
    /// configure stdio, cwd, environment and process-group spawning.
    pub fn command(&self) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(&self.program);
        cmd.args(&self.args);
        #[cfg(windows)]
        if let Some(raw) = &self.raw_tail {
            cmd.raw_arg(raw);
        }
        cmd
    }
}

/// Resolve a program and its arguments for spawning.
pub fn invocation(program: &str, args: &[String]) -> Invocation {
    let resolved = resolve_program(program);
    #[cfg(windows)]
    {
        if is_batch_file(&resolved) {
            let line = cmd_line(&resolved, args);
            return Invocation {
                program: comspec_program(),
                args: vec!["/D".into(), "/S".into(), "/C".into()],
                raw_tail: Some(format!(" \"{line}\"")),
            };
        }
        Invocation {
            program: resolved,
            args: args.iter().map(OsString::from).collect(),
            raw_tail: None,
        }
    }
    #[cfg(not(windows))]
    {
        Invocation {
            program: resolved,
            args: args.iter().map(OsString::from).collect(),
        }
    }
}

#[cfg(windows)]
fn cmd_line(program: &Path, args: &[String]) -> String {
    let mut out = String::new();
    push_cmd_quoted(&mut out, &program.to_string_lossy());
    for arg in args {
        out.push(' ');
        push_cmd_quoted(&mut out, arg);
    }
    out
}

#[cfg(windows)]
fn push_cmd_quoted(out: &mut String, value: &str) {
    let needs_quotes = value.is_empty()
        || value.chars().any(|c| {
            c.is_whitespace() || matches!(c, '"' | '&' | '|' | '<' | '>' | '^' | '(' | ')')
        });
    if !needs_quotes {
        out.push_str(value);
        return;
    }
    out.push('"');
    for ch in value.chars() {
        if ch == '"' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
}

/// Environment variables inherited by shell and stdio-MCP child processes.
pub fn base_env_keys() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &[
            "PATH",
            "HOME",
            "USERPROFILE",
            "USERNAME",
            "HOMEDRIVE",
            "HOMEPATH",
            "SystemRoot",
            "SystemDrive",
            "windir",
            "ComSpec",
            "PATHEXT",
            "TEMP",
            "TMP",
            "APPDATA",
            "LOCALAPPDATA",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramData",
            "PSModulePath",
            "LANG",
            "TZ",
        ]
    }
    #[cfg(not(windows))]
    {
        &["PATH", "HOME", "LANG", "TZ", "TMPDIR"]
    }
}

/// Copy the minimal safe environment into a cleared command.
pub fn apply_base_env(cmd: &mut tokio::process::Command) {
    for key in base_env_keys() {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    #[cfg(windows)]
    {
        if std::env::var_os("HOME").is_none() {
            if let Some(home) = home_dir() {
                cmd.env("HOME", home);
            }
        }
    }
}

/// The current user's home directory.
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(raw) = nonempty_env("USERPROFILE") {
            return Some(PathBuf::from(raw));
        }
        if let (Some(drive), Some(path)) = (nonempty_env("HOMEDRIVE"), nonempty_env("HOMEPATH")) {
            let mut home = PathBuf::from(drive);
            home.push(path);
            return Some(home);
        }
        nonempty_env("HOME").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        nonempty_env("HOME").map(PathBuf::from)
    }
}

/// Strip a Windows `\\?\` verbatim prefix when present.
pub fn simplify(path: &Path) -> PathBuf {
    dunce::simplified(path).to_path_buf()
}

/// Canonicalize a path, stripping the Windows `\\?\` verbatim prefix.
pub fn canonicalize(path: &Path) -> std::io::Result<PathBuf> {
    dunce::canonicalize(path)
}

/// Async version of [`canonicalize`].
pub async fn canonicalize_async(path: &Path) -> std::io::Result<PathBuf> {
    let resolved = tokio::fs::canonicalize(path).await?;
    Ok(dunce::simplified(&resolved).to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_spec_runs_a_command() {
        let spec = shell();
        assert!(!spec.program.as_os_str().is_empty());
        assert!(!spec.prefix_args.is_empty());
    }

    #[test]
    fn home_dir_is_absolute_when_available() {
        if let Some(home) = home_dir() {
            assert!(home.is_absolute(), "home should be absolute: {home:?}");
        }
    }

    #[test]
    fn canonicalize_resolves_existing_directories() {
        let dir = tempfile::tempdir().unwrap();
        let resolved = canonicalize(dir.path()).unwrap();
        assert!(resolved.is_dir());
        let text = resolved.to_string_lossy();
        assert!(!text.starts_with(r"\\?\"), "verbatim prefix leaked: {text}");
    }
}
