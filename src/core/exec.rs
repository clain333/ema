//! Process execution shared by verification checks and compaction helpers.

use command_group::AsyncCommandGroup;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutcome {
    pub code: Option<i32>,
    pub output: String,
    pub timed_out: bool,
    pub canceled: bool,
}

/// How long to wait for stdout/stderr pipes after the process exits or is
/// killed. A descendant that escaped the process group (for example via
/// `setsid`) can keep the pipes open indefinitely; without a bound the tool
/// would hang even after cancel or timeout.
const DRAIN_GRACE: Duration = Duration::from_secs(1);

async fn drain_task(mut task: tokio::task::JoinHandle<Vec<u8>>) -> Vec<u8> {
    match tokio::time::timeout(DRAIN_GRACE, &mut task).await {
        Ok(Ok(buf)) => buf,
        Ok(Err(_)) => Vec::new(),
        Err(_) => {
            task.abort();
            Vec::new()
        }
    }
}

pub async fn exec_shell(
    cwd: &Path,
    command: &str,
    timeout: Duration,
    env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> ExecOutcome {
    let mut cmd = crate::platform::shell().command(command);
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear();
    crate::platform::apply_base_env(&mut cmd);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = match cmd.group_spawn() {
        Ok(c) => c,
        Err(e) => {
            return ExecOutcome {
                code: None,
                output: format!("failed to start: {e}"),
                timed_out: false,
                canceled: false,
            }
        }
    };
    let mut stdout = child.inner().stdout.take();
    let mut stderr = child.inner().stderr.take();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let out_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(s) = stdout.as_mut() {
            let _ = s.read_to_end(&mut buf).await;
        }
        buf
    });
    let err_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(s) = stderr.as_mut() {
            let _ = s.read_to_end(&mut buf).await;
        }
        buf
    });
    let mut timed_out = false;
    let mut canceled = false;
    tokio::select! {
        _ = child.wait() => {}
        _ = tokio::time::sleep(timeout) => {
            timed_out = true;
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        _ = cancel.cancelled() => {
            canceled = true;
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
    let (out_buf, err_buf) = tokio::join!(drain_task(out_task), drain_task(err_task));
    out.extend_from_slice(&out_buf);
    err.extend_from_slice(&err_buf);
    let mut text = String::from_utf8_lossy(&out).into_owned();
    text.push_str(&String::from_utf8_lossy(&err));
    let code = if timed_out || canceled { None } else { Some(0) };
    ExecOutcome {
        code,
        output: text,
        timed_out,
        canceled,
    }
}

/// Like [`exec_shell`] but reports the real exit code.
pub async fn exec_shell_code(
    cwd: &Path,
    command: &str,
    timeout: Duration,
    env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> ExecOutcome {
    let mut cmd = crate::platform::shell().command(command);
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear();
    crate::platform::apply_base_env(&mut cmd);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = match cmd.group_spawn() {
        Ok(c) => c,
        Err(e) => {
            return ExecOutcome {
                code: None,
                output: format!("failed to start: {e}"),
                timed_out: false,
                canceled: false,
            }
        }
    };
    let mut stdout = child.inner().stdout.take();
    let mut stderr = child.inner().stderr.take();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let out_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(s) = stdout.as_mut() {
            let _ = s.read_to_end(&mut buf).await;
        }
        buf
    });
    let err_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(s) = stderr.as_mut() {
            let _ = s.read_to_end(&mut buf).await;
        }
        buf
    });
    let mut timed_out = false;
    let mut canceled = false;
    let mut exit: Option<i32> = None;
    tokio::select! {
        status = child.wait() => {
            exit = status.ok().and_then(|s| s.code());
        }
        _ = tokio::time::sleep(timeout) => {
            timed_out = true;
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        _ = cancel.cancelled() => {
            canceled = true;
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
    let (out_buf, err_buf) = tokio::join!(drain_task(out_task), drain_task(err_task));
    out.extend_from_slice(&out_buf);
    err.extend_from_slice(&err_buf);
    let mut text = String::from_utf8_lossy(&out).into_owned();
    text.push_str(&String::from_utf8_lossy(&err));
    ExecOutcome {
        code: exit,
        output: text,
        timed_out,
        canceled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cwd() -> &'static Path {
        Path::new(".")
    }

    fn large_output_command() -> String {
        match crate::platform::shell().kind {
            crate::platform::ShellKind::Bash
            | crate::platform::ShellKind::Sh
            | crate::platform::ShellKind::Shell => "head -c 300000 /dev/zero | tr '\\0' x".into(),
            crate::platform::ShellKind::PowerShell => "[Console]::Out.Write('x' * 300000)".into(),
            crate::platform::ShellKind::Cmd => {
                "powershell -NoLogo -NoProfile -Command \"[Console]::Out.Write('x' * 300000)\""
                    .into()
            }
        }
    }

    fn sleep_command(seconds: u32) -> String {
        match crate::platform::shell().kind {
            crate::platform::ShellKind::Bash
            | crate::platform::ShellKind::Sh
            | crate::platform::ShellKind::Shell => format!("sleep {seconds}"),
            crate::platform::ShellKind::PowerShell => format!("Start-Sleep -Seconds {seconds}"),
            crate::platform::ShellKind::Cmd => {
                format!("ping -n {} 127.0.0.1 > nul", seconds + 1)
            }
        }
    }

    #[tokio::test]
    async fn drains_large_output_without_deadlock() {
        let cancel = CancellationToken::new();
        let out = exec_shell_code(
            cwd(),
            &large_output_command(),
            Duration::from_secs(10),
            &BTreeMap::new(),
            &cancel,
        )
        .await;
        assert_eq!(out.code, Some(0));
        assert_eq!(out.output.len(), 300_000);
    }

    #[tokio::test]
    async fn timeout_kills_process_group_and_reports_no_code() {
        let cancel = CancellationToken::new();
        let started = std::time::Instant::now();
        let out = exec_shell_code(
            cwd(),
            &sleep_command(30),
            Duration::from_millis(100),
            &BTreeMap::new(),
            &cancel,
        )
        .await;
        assert!(out.timed_out);
        assert_eq!(out.code, None);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn escaped_descendant_does_not_block_the_result() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let command = format!("setsid sleep 5 & echo $! > {}", pid_file.display());
        let cancel = CancellationToken::new();
        let started = std::time::Instant::now();
        let out = exec_shell_code(
            cwd(),
            &command,
            Duration::from_secs(10),
            &BTreeMap::new(),
            &cancel,
        )
        .await;
        assert_eq!(out.code, Some(0));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "detached descendant held the pipes open, took {:?}",
            started.elapsed()
        );
        if let Ok(pid) = std::fs::read_to_string(&pid_file) {
            let _ = std::process::Command::new("kill").arg(pid.trim()).status();
        }
    }

    #[tokio::test]
    async fn exec_shell_hides_nonzero_exit() {
        let cancel = CancellationToken::new();
        let out = exec_shell(
            cwd(),
            "exit 7",
            Duration::from_secs(5),
            &BTreeMap::new(),
            &cancel,
        )
        .await;
        assert_eq!(out.code, Some(0));
    }
}
