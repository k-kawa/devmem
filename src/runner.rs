//! `devmem run <agent>`: launches the agent CLI transparently (inherited
//! stdio) with OTLP pointed at an in-process receiver, and records the run.
//!
//! devmem's own messages go to stderr so the agent's stdout stays clean for
//! pipes (`devmem run claude -- -p ...`).

use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, ExitCode, ExitStatus, Stdio};
use std::time::Duration;

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

use crate::db::{self, Agent, FinishRun, Mode, NewRun, RunStatus};
use crate::otel::Receiver;

/// Time to wait after the agent exits for its final OTLP flush.
const FLUSH_GRACE: Duration = Duration::from_millis(300);

/// Rule files whose content is hashed into `runs.rules_hash`.
const RULE_FILES: &[&str] = &["CLAUDE.md", "AGENTS.md"];

/// git's well-known empty tree, used as the diff base when the repository had
/// no commits at start.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// Environment variables removed from the agent's environment so that global
/// settings cannot redirect telemetry elsewhere or start logging prompt text.
const ENV_REMOVE: &[&str] = &[
    "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT",
    "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
    "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
    "OTEL_EXPORTER_OTLP_LOGS_PROTOCOL",
    "OTEL_EXPORTER_OTLP_METRICS_PROTOCOL",
    "OTEL_EXPORTER_OTLP_TRACES_PROTOCOL",
    "OTEL_LOG_USER_PROMPTS",
];

pub struct RunOptions {
    pub agent: Agent,
    pub mode: Option<Mode>,
    pub title: Option<String>,
    pub agent_args: Vec<String>,
}

// ---------------------------------------------------------------------------
// Launch adapters (add new agents here)
// ---------------------------------------------------------------------------

/// How to start an agent so that it exports OTLP to `127.0.0.1:<port>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

pub fn launch_spec(agent: Agent, port: u16, agent_args: &[String]) -> LaunchSpec {
    let endpoint = format!("http://127.0.0.1:{port}");
    let env = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<Vec<_>>()
    };
    match agent {
        Agent::Claude => LaunchSpec {
            program: "claude".into(),
            args: agent_args.to_vec(),
            env: env(&[
                ("CLAUDE_CODE_ENABLE_TELEMETRY", "1"),
                ("OTEL_LOGS_EXPORTER", "otlp"),
                ("OTEL_METRICS_EXPORTER", "otlp"),
                ("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json"),
                ("OTEL_EXPORTER_OTLP_ENDPOINT", &endpoint),
                ("OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE", "delta"),
                ("OTEL_METRIC_EXPORT_INTERVAL", "5000"),
                ("OTEL_LOG_TOOL_DETAILS", "1"),
            ]),
        },
        Agent::Codex => {
            let exporter = format!(
                r#"otel.exporter={{otlp-http={{endpoint="{endpoint}/v1/logs",protocol="json"}}}}"#
            );
            let mut args = vec!["-c".to_owned(), exporter];
            args.extend_from_slice(agent_args);
            LaunchSpec {
                program: "codex".into(),
                args,
                env: env(&[("OTEL_EXPORTER_OTLP_ENDPOINT", &endpoint)]),
            }
        }
        Agent::Other => LaunchSpec {
            program: agent_args.first().cloned().unwrap_or_default(),
            args: agent_args.iter().skip(1).cloned().collect(),
            env: env(&[
                ("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json"),
                ("OTEL_EXPORTER_OTLP_ENDPOINT", &endpoint),
            ]),
        },
    }
}

// ---------------------------------------------------------------------------
// Git and rule-file context
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitContext {
    pub root: Option<PathBuf>,
    pub project: String,
    pub branch: Option<String>,
    pub head: Option<String>,
}

fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let out = StdCommand::new("git")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

fn dir_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

pub fn git_context(cwd: &Path) -> GitContext {
    match git(cwd, &["rev-parse", "--show-toplevel"]) {
        Some(root) => {
            let root = PathBuf::from(root);
            GitContext {
                project: dir_name(&root),
                // Fails (or says "HEAD") before the first commit.
                branch: git(cwd, &["rev-parse", "--abbrev-ref", "HEAD"])
                    .or_else(|| git(cwd, &["symbolic-ref", "--short", "HEAD"])),
                head: git(cwd, &["rev-parse", "--verify", "--quiet", "HEAD"]),
                root: Some(root),
            }
        }
        None => GitContext {
            root: None,
            project: dir_name(cwd),
            branch: None,
            head: None,
        },
    }
}

/// `+added/-deleted` from `git diff --shortstat <base>` (includes uncommitted
/// changes to tracked files).
pub fn diff_stat(cwd: &Path, base: Option<&str>) -> (i64, i64) {
    let base = base.unwrap_or(EMPTY_TREE);
    git(cwd, &["diff", "--shortstat", base])
        .map(|s| parse_shortstat(&s))
        .unwrap_or((0, 0))
}

/// Parses ` 3 files changed, 42 insertions(+), 11 deletions(-)`.
pub fn parse_shortstat(s: &str) -> (i64, i64) {
    let mut added = 0;
    let mut deleted = 0;
    for part in s.split(',') {
        let mut words = part.split_whitespace();
        let (Some(n), Some(kind)) = (words.next(), words.next()) else {
            continue;
        };
        let Ok(n) = n.parse::<i64>() else { continue };
        if kind.starts_with("insertion") {
            added = n;
        } else if kind.starts_with("deletion") {
            deleted = n;
        }
    }
    (added, deleted)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RulesInfo {
    /// First 12 hex chars of SHA-256 over the concatenated files; None when no file exists.
    pub hash: Option<String>,
    pub bytes: i64,
}

/// Reads `CLAUDE.md` / `AGENTS.md` at the repository root and in `cwd`
/// (each file once), in that order.
pub fn rules_info(root: Option<&Path>, cwd: &Path) -> RulesInfo {
    let mut seen = Vec::new();
    let mut hasher = Sha256::new();
    let mut bytes = 0i64;
    for dir in root.into_iter().chain(std::iter::once(cwd)) {
        for name in RULE_FILES {
            let path = dir.join(name);
            let Ok(canonical) = path.canonicalize() else {
                continue;
            };
            if seen.contains(&canonical) {
                continue;
            }
            let Ok(content) = std::fs::read(&canonical) else {
                continue;
            };
            seen.push(canonical);
            bytes += content.len() as i64;
            hasher.update(&content);
        }
    }
    if seen.is_empty() {
        return RulesInfo {
            hash: None,
            bytes: 0,
        };
    }
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    RulesInfo {
        hash: Some(hex[..12].to_owned()),
        bytes,
    }
}

pub fn format_bytes(bytes: i64) -> String {
    match bytes {
        b if b < 1024 => format!("{b}B"),
        b if b < 1024 * 1024 => format!("{:.1}KB", b as f64 / 1024.0),
        b => format!("{:.1}MB", b as f64 / (1024.0 * 1024.0)),
    }
}

// ---------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------

pub fn run(opts: RunOptions) -> Result<ExitCode> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run_async(opts))
}

async fn run_async(opts: RunOptions) -> Result<ExitCode> {
    let db_path = db::default_path()?;
    let conn = db::open(&db_path)?;
    let cwd = std::env::current_dir()?;
    let git = git_context(&cwd);
    let rules = rules_info(git.root.as_deref(), &cwd);
    let run_id = uuid::Uuid::new_v4().to_string();

    db::insert_run(
        &conn,
        &NewRun {
            id: &run_id,
            agent: opts.agent,
            project: &git.project,
            branch: git.branch.as_deref(),
            start_commit: git.head.as_deref(),
            title: opts.title.as_deref(),
            mode: opts.mode.unwrap_or(Mode::Edit),
            rules_hash: rules.hash.as_deref(),
            rules_bytes: rules.bytes,
        },
    )?;

    let receiver = match Receiver::start(&db_path, &run_id, opts.agent).await {
        Ok(r) => r,
        Err(e) => {
            db::delete_run(&conn, &run_id)?;
            return Err(e);
        }
    };
    let spec = launch_spec(opts.agent, receiver.addr.port(), &opts.agent_args);

    eprintln!(
        "[devmem] ● Recording (run: {} | {} | {} | rules: {} | otel: :{})",
        &run_id[..6],
        opts.agent,
        git.branch.as_deref().unwrap_or("-"),
        match &rules.hash {
            Some(h) => format!("{} · {}", &h[..6], format_bytes(rules.bytes)),
            None => "none".into(),
        },
        receiver.addr.port(),
    );

    let mut cmd = tokio::process::Command::new(&spec.program);
    cmd.args(&spec.args)
        .envs(spec.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    for key in ENV_REMOVE {
        cmd.env_remove(key);
    }
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            // Nothing ran; do not leave an empty run behind.
            let _ = receiver.stop().await;
            db::delete_run(&conn, &run_id)?;
            return Err(e).with_context(|| format!("failed to launch `{}`", spec.program));
        }
    };
    let status = wait_forwarding_signals(child).await?;

    tokio::time::sleep(FLUSH_GRACE).await;
    receiver.stop().await?;

    let end = git_context(&cwd);
    let (added, deleted) = if git.root.is_some() {
        diff_stat(&cwd, git.head.as_deref())
    } else {
        (0, 0)
    };
    // Without git we cannot tell whether anything changed, so keep the default.
    let auto_plan = opts.mode.is_none() && git.root.is_some() && added + deleted == 0;
    let run_status = if exit_signal(&status).is_some() {
        RunStatus::Aborted
    } else {
        RunStatus::Completed
    };
    db::finish_run(
        &conn,
        &run_id,
        &FinishRun {
            status: run_status,
            end_commit: end.head.as_deref(),
            lines_added: added,
            lines_deleted: deleted,
            mode: auto_plan.then_some(Mode::Plan),
        },
    )?;

    eprintln!("{}", summary_line(&conn, &run_id, added, deleted)?);
    Ok(exit_code(&status))
}

/// Waits for the child. The terminal sends Ctrl-C/Ctrl-\ to the whole
/// foreground process group, so devmem ignores them and lets the agent decide;
/// SIGTERM/SIGHUP sent to devmem alone are forwarded to the agent.
#[cfg(unix)]
async fn wait_forwarding_signals(mut child: tokio::process::Child) -> Result<ExitStatus> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut int = signal(SignalKind::interrupt())?;
    let mut quit = signal(SignalKind::quit())?;
    let mut term = signal(SignalKind::terminate())?;
    let mut hup = signal(SignalKind::hangup())?;
    let pid = child.id();
    let forward = |sig: libc::c_int| {
        if let Some(pid) = pid.and_then(|p| libc::pid_t::try_from(p).ok()) {
            // SAFETY: kill(2) has no memory-safety preconditions.
            unsafe {
                libc::kill(pid, sig);
            }
        }
    };
    loop {
        tokio::select! {
            status = child.wait() => return Ok(status?),
            _ = int.recv() => {}
            _ = quit.recv() => {}
            _ = term.recv() => forward(libc::SIGTERM),
            _ = hup.recv() => forward(libc::SIGHUP),
        }
    }
}

#[cfg(not(unix))]
async fn wait_forwarding_signals(mut child: tokio::process::Child) -> Result<ExitStatus> {
    loop {
        tokio::select! {
            status = child.wait() => return Ok(status?),
            _ = tokio::signal::ctrl_c() => {}
        }
    }
}

#[cfg(unix)]
fn exit_signal(status: &ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.signal()
}

#[cfg(not(unix))]
fn exit_signal(_status: &ExitStatus) -> Option<i32> {
    None
}

/// Mirrors the agent's exit status (128 + signal when killed by a signal).
fn exit_code(status: &ExitStatus) -> ExitCode {
    let code = status
        .code()
        .or_else(|| exit_signal(status).map(|s| 128 + s))
        .unwrap_or(1);
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

fn summary_line(
    conn: &rusqlite::Connection,
    run_id: &str,
    added: i64,
    deleted: i64,
) -> Result<String> {
    let events = db::events_for_runs(conn, &[run_id])?;
    Ok(format!(
        "[devmem] ■ Saved: {} events · +{added}/-{deleted} lines",
        events.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_launch_injects_otel_env() {
        let spec = launch_spec(Agent::Claude, 54321, &["-p".into(), "hi".into()]);
        assert_eq!(spec.program, "claude");
        assert_eq!(spec.args, ["-p", "hi"]);
        let get = |k: &str| {
            spec.env
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(
            get("OTEL_EXPORTER_OTLP_ENDPOINT"),
            Some("http://127.0.0.1:54321")
        );
        assert_eq!(get("OTEL_EXPORTER_OTLP_PROTOCOL"), Some("http/json"));
        assert_eq!(get("CLAUDE_CODE_ENABLE_TELEMETRY"), Some("1"));
        assert_eq!(get("OTEL_LOGS_EXPORTER"), Some("otlp"));
        assert_eq!(
            get("OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE"),
            Some("delta")
        );
        assert_eq!(get("OTEL_LOG_USER_PROMPTS"), None);
    }

    #[test]
    fn codex_launch_overrides_exporter_with_c_flag() {
        let spec = launch_spec(Agent::Codex, 4000, &["exec".into(), "fix it".into()]);
        assert_eq!(spec.program, "codex");
        assert_eq!(
            spec.args,
            [
                "-c",
                r#"otel.exporter={otlp-http={endpoint="http://127.0.0.1:4000/v1/logs",protocol="json"}}"#,
                "exec",
                "fix it"
            ]
        );
        assert_eq!(
            spec.env,
            [(
                "OTEL_EXPORTER_OTLP_ENDPOINT".to_owned(),
                "http://127.0.0.1:4000".to_owned()
            )]
        );
    }

    #[test]
    fn shortstat_parsing() {
        assert_eq!(
            parse_shortstat(" 3 files changed, 42 insertions(+), 11 deletions(-)"),
            (42, 11)
        );
        assert_eq!(parse_shortstat(" 1 file changed, 1 insertion(+)"), (1, 0));
        assert_eq!(parse_shortstat(" 1 file changed, 2 deletions(-)"), (0, 2));
        assert_eq!(parse_shortstat(""), (0, 0));
    }

    #[test]
    fn rules_info_hashes_root_and_cwd_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let sub = root.join("sub");
        std::fs::create_dir(&sub).unwrap();

        assert_eq!(
            rules_info(Some(root), &sub),
            RulesInfo {
                hash: None,
                bytes: 0
            }
        );

        std::fs::write(root.join("CLAUDE.md"), "rule A\n").unwrap();
        std::fs::write(sub.join("AGENTS.md"), "rule B\n").unwrap();
        let info = rules_info(Some(root), &sub);
        assert_eq!(info.bytes, 14);
        let hash = info.hash.clone().unwrap();
        assert_eq!(hash.len(), 12);

        // Running from the root itself must not count files twice.
        assert_eq!(rules_info(Some(root), root).bytes, 7);

        std::fs::write(root.join("CLAUDE.md"), "rule A changed\n").unwrap();
        assert_ne!(rules_info(Some(root), &sub).hash.unwrap(), hash);
    }

    #[test]
    fn git_context_outside_repo_uses_dir_name() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = git_context(dir.path());
        if ctx.root.is_none() {
            assert_eq!(ctx.project, dir_name(dir.path()));
            assert!(ctx.branch.is_none() && ctx.head.is_none());
        }
    }

    #[test]
    fn git_context_and_diff_in_repo() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("my-app");
        std::fs::create_dir(&repo).unwrap();
        let run = |args: &[&str]| {
            let ok = StdCommand::new("git")
                .args(args)
                .current_dir(&repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            assert!(ok, "git {args:?} failed");
        };
        if StdCommand::new("git").arg("--version").output().is_err() {
            return; // git not installed
        }
        run(&["init", "-q", "-b", "main"]);

        // No commits yet: branch name is known, HEAD is not.
        let ctx = git_context(&repo);
        assert_eq!(ctx.project, "my-app");
        assert_eq!(ctx.branch.as_deref(), Some("main"));
        assert!(ctx.head.is_none());

        std::fs::write(repo.join("a.txt"), "1\n2\n").unwrap();
        run(&["add", "a.txt"]);
        assert_eq!(diff_stat(&repo, None), (2, 0));
        run(&["commit", "-q", "-m", "init"]);

        let ctx = git_context(&repo);
        let head = ctx.head.clone().unwrap();
        assert_eq!(diff_stat(&repo, Some(&head)), (0, 0));

        std::fs::write(repo.join("a.txt"), "1\nchanged\n3\n").unwrap();
        assert_eq!(diff_stat(&repo, Some(&head)), (2, 1));
    }

    #[test]
    fn bytes_formatting() {
        assert_eq!(format_bytes(512), "512B");
        assert_eq!(format_bytes(4300), "4.2KB");
        assert_eq!(format_bytes(3 * 1024 * 1024), "3.0MB");
    }
}
