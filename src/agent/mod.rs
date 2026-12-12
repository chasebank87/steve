//! Agent backends. Every coding-agent CLI is driven the same way: `start` returns a
//! handle that takes commands (send a message, interrupt, close) and gives normalized
//! events. steve's own tools reach every backend as MCP tools: claude through its SDK
//! control channel, the others through `steve mcp`, which relays to the TUI.

pub mod acp;
pub mod claude;
pub mod codex;
pub mod pi;
pub mod turns;

use crate::tools::ToolTx;
use serde_json::Value;
use std::path::PathBuf;
use tokio::sync::mpsc;

/// What a backend reports, normalized across CLIs.
#[derive(Debug, Clone)]
pub enum Ev {
    /// The CLI's session or thread id, for resuming later.
    Session(String),
    TextStart,
    Text(String),
    TextEnd,
    Thinking,
    /// The agent used one of its own (read-only) tools.
    Tool(String),
    ToolFailed(String),
    /// The agent tried a tool steve does not allow; it was refused.
    Denied(String),
    /// The CLI is retrying a request (rate limit, no connection).
    Retry(String),
    Notice(String),
    TurnEnd {
        error: Option<String>,
        interrupted: bool,
    },
    /// The CLI process went away.
    Exited(String),
}

#[derive(Debug)]
pub enum Cmd {
    Send(String),
    Interrupt,
    Close,
}

pub struct Handle {
    pub tx: mpsc::UnboundedSender<Cmd>,
    pub rx: mpsc::UnboundedReceiver<Ev>,
}

impl Handle {
    pub fn send(&self, text: String) {
        let _ = self.tx.send(Cmd::Send(text));
    }
    pub fn interrupt(&self) {
        let _ = self.tx.send(Cmd::Interrupt);
    }
    pub fn close(&self) {
        let _ = self.tx.send(Cmd::Close);
    }
}

/// How the agent CLI starts `steve mcp`.
#[derive(Clone, Debug)]
pub struct McpLaunch {
    pub exe: String,
    pub sock: String,
    pub token_file: String,
}

impl McpLaunch {
    pub fn args(&self) -> Vec<String> {
        vec![
            "mcp".into(),
            "--sock".into(),
            self.sock.clone(),
            "--token-file".into(),
            self.token_file.clone(),
        ]
    }
}

pub struct SessionOpts {
    /// Where the user is: commands run here, and the prompt says so.
    pub cwd: PathBuf,
    pub system: String,
    pub resume: Option<String>,
    pub model: String,
    pub effort: String,
    pub extra_args: Vec<String>,
    /// steve's own folder for this agent (configs, a workspace), kept between runs.
    pub home: PathBuf,
    /// This session's private folder (per-run configs).
    pub run_dir: PathBuf,
    pub mcp: McpLaunch,
    pub tools: ToolTx,
    pub atuin: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Claude,
    Codex,
    Cursor,
    Agy,
    Pi,
    Opencode,
    Muse,
}

pub const ALL: [Kind; 7] = [
    Kind::Claude,
    Kind::Codex,
    Kind::Cursor,
    Kind::Agy,
    Kind::Pi,
    Kind::Opencode,
    Kind::Muse,
];

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Claude => "claude",
            Kind::Codex => "codex",
            Kind::Cursor => "cursor",
            Kind::Agy => "agy",
            Kind::Pi => "pi",
            Kind::Opencode => "opencode",
            Kind::Muse => "muse",
        }
    }
    pub fn parse(s: &str) -> Option<Kind> {
        let s = s.trim().to_ascii_lowercase();
        ALL.into_iter().find(|k| {
            k.name() == s
                || (s == "cursor-agent" && *k == Kind::Cursor)
                || (s == "antigravity" && *k == Kind::Agy)
        })
    }
    pub fn binary(self) -> &'static str {
        match self {
            Kind::Cursor => "cursor-agent",
            k => k.name(),
        }
    }
    pub fn default_model(self) -> &'static str {
        match self {
            Kind::Claude => "sonnet",
            Kind::Codex => "gpt-6-luna",
            Kind::Cursor => "composer-2.5[fast=true]",
            Kind::Agy => "gemini-4-hydrogen-low",
            Kind::Pi => "openrouter/google/gemini-2.5-flash-lite",
            Kind::Opencode => "",
            Kind::Muse => "muse-spark-1.3",
        }
    }
    /// None for first-class backends; otherwise why it is experimental.
    pub fn experimental(self) -> Option<&'static str> {
        match self {
            Kind::Opencode => Some("no provider logged in; the free tier runs out fast"),
            Kind::Muse => Some(
                "slow; MCP loads only from steve's trusted workspace; its own read tool can open any file",
            ),
            _ => None,
        }
    }
    pub fn path(self) -> Option<PathBuf> {
        which(self.binary())
    }
}

pub fn which(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        let p = PathBuf::from(name);
        return p.is_file().then_some(p);
    }
    let path = std::env::var_os("PATH")?;
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    // A widget may run with a trimmed PATH; these are where the CLIs live on this Mac.
    // STEVE_STRICT_PATH=1 turns this off (tests with fake CLIs on PATH).
    if std::env::var_os("STEVE_STRICT_PATH").is_none_or(|v| v.is_empty() || v == "0") {
        if let Some(h) = std::env::var_os("HOME") {
            dirs.push(PathBuf::from(h).join(".local/bin"));
        }
        dirs.push("/opt/homebrew/bin".into());
        dirs.push("/usr/local/bin".into());
    }
    dirs.into_iter().map(|d| d.join(name)).find(|p| {
        use std::os::unix::fs::PermissionsExt;
        p.metadata()
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    })
}

pub fn installed() -> Vec<Kind> {
    ALL.into_iter().filter(|k| k.path().is_some()).collect()
}

/// An agent CLI's process group (each CLI starts in its own). Dropping it sends
/// SIGTERM to the whole group: cursor-agent forks a worker that outlives its parent,
/// and kill_on_drop reaches only the leader. A small watchdog process (`steve reap`)
/// does the same, then SIGKILL, if steve itself dies without dropping it.
pub struct Group {
    pgid: i32,
}

impl Group {
    pub fn new(pid: Option<u32>) -> Option<Group> {
        let pgid = pid? as i32;
        if let Ok(exe) = std::env::current_exe() {
            use std::os::unix::process::CommandExt;
            let child = std::process::Command::new(exe)
                .args([
                    "reap",
                    &std::process::id().to_string(),
                    &pgid.to_string(),
                ])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .process_group(0)
                .spawn();
            if let Ok(mut c) = child {
                std::thread::spawn(move || {
                    let _ = c.wait();
                });
            }
        }
        Some(Group { pgid })
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(self.pgid),
            nix::sys::signal::Signal::SIGTERM,
        );
    }
}

/// `steve reap PARENT PGID`: wait until steve (PARENT) is gone, then stop the agent's
/// processes: SIGTERM, and SIGKILL 1.5 s later. Exits early once the leader is gone.
/// Each process (the group's members and the tree under the leader) is signalled by
/// pid, so a worker that left the group still stops.
pub fn reap(parent: i32, pgid: i32) -> i32 {
    use nix::sys::signal::{SigHandler, Signal, kill, signal};
    use nix::unistd::{Pid, getppid};
    for s in [Signal::SIGHUP, Signal::SIGINT, Signal::SIGTERM] {
        // SAFETY: setting a signal to SIG_IGN installs no handler code.
        let _ = unsafe { signal(s, SigHandler::SigIgn) };
    }
    if parent <= 1 || pgid <= 1 {
        return 2;
    }
    let alive = |p: i32| !matches!(kill(Pid::from_raw(p), None), Err(nix::errno::Errno::ESRCH));
    loop {
        std::thread::sleep(std::time::Duration::from_millis(300));
        if !alive(pgid) {
            return 0;
        }
        if getppid().as_raw() != parent {
            break;
        }
    }
    let mut pids: Vec<i32> = crate::run::descendants(pgid as u32)
        .into_iter()
        .map(|p| p as i32)
        .collect();
    if let Ok(o) = std::process::Command::new("/usr/bin/pgrep")
        .args(["-g", &pgid.to_string()])
        .output()
    {
        pids.extend(
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| l.trim().parse::<i32>().ok()),
        );
    }
    pids.push(pgid);
    pids.sort_unstable();
    pids.dedup();
    pids.retain(|p| *p > 1 && *p != std::process::id() as i32);
    for p in &pids {
        let _ = kill(Pid::from_raw(*p), Signal::SIGTERM);
    }
    for _ in 0..15 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if !pids.iter().any(|p| alive(*p)) {
            return 0;
        }
    }
    for p in &pids {
        let _ = kill(Pid::from_raw(*p), Signal::SIGKILL);
    }
    0
}

/// Start a session with the given backend.
pub fn start(kind: Kind, o: SessionOpts) -> Result<Handle, String> {
    match kind {
        Kind::Claude => claude::start(o),
        Kind::Codex => codex::start(o),
        Kind::Pi => pi::start(o),
        Kind::Cursor | Kind::Agy | Kind::Opencode | Kind::Muse => acp::start(kind, o),
    }
}

/// Environment for agent CLIs: drop the markers that make a CLI think it runs inside
/// another agent session, and anything that would load the user's plugins.
pub fn clean_env() -> Vec<(String, String)> {
    let drop_exact = [
        "CLAUDECODE",
        "CLAUDE_CODE_ENTRYPOINT",
        "CLAUDE_CODE_SESSION_ID",
        "CLAUDE_CODE_SSE_PORT",
        "CLAUDE_PID",
        "CLAUDE_AGENT_SDK_VERSION",
        "AI_AGENT",
        "CLAUDE_EFFORT",
        "CLAUDE_CODE_EXECPATH",
        "CLAUDE_CODE_SESSION_ATTENDED",
        "CLAUDE_CODE_PLUGIN_DIRS",
        "CLAUDE_CODE_PLUGIN_DIR_WATCH",
        "NODE_OPTIONS",
        "CODEX_SANDBOX",
        "CODEX_THREAD_ID",
    ];
    std::env::vars()
        .filter(|(k, _)| {
            !drop_exact.contains(&k.as_str())
                && !k.starts_with("CLAUDE_CODE_CHILD_")
                && !k.starts_with("CLAUDE_CODE_MESSAGING_")
        })
        .collect()
}

/// A word joiner after each @ stops Claude attaching the file named there.
pub fn no_at(s: &str) -> String {
    s.replace('@', "@\u{2060}")
}

/// One line describing a tool the agent used on its own, for a dim note.
pub fn describe(name: &str, input: &Value) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let p = |v: &Value| -> String {
        let s = v.as_str().unwrap_or("");
        if !home.is_empty() && s.starts_with(&home) {
            format!("~{}", &s[home.len()..])
        } else {
            s.to_string()
        }
    };
    match name {
        "Read" => format!("read {}", p(&input["file_path"])),
        "Grep" => {
            let path = p(&input["path"]);
            format!(
                "grep {} {}",
                input["pattern"],
                if path.is_empty() { ".".into() } else { path }
            )
        }
        "Glob" => {
            let path = p(&input["path"]);
            format!(
                "glob {}{}",
                input["pattern"].as_str().unwrap_or(""),
                if path.is_empty() {
                    String::new()
                } else {
                    format!(" in {path}")
                }
            )
        }
        _ => {
            let short = name
                .replace("mcp__atuin__atuin_", "atuin ")
                .replace("mcp__", "");
            let a = input.to_string();
            let a = if a.chars().count() > 90 {
                format!("{}…", a.chars().take(89).collect::<String>())
            } else {
                a
            };
            format!("{short} {a}")
        }
    }
}

/// The last `n` characters of a growing stderr log, for error messages.
pub fn tail_push(buf: &mut String, s: &str, n: usize) {
    buf.push_str(s);
    if buf.len() > n {
        let mut cut = buf.len() - n;
        while !buf.is_char_boundary(cut) {
            cut += 1;
        }
        buf.drain(..cut);
    }
}

/// The last non-empty line of a stderr tail, cleaned for display.
pub fn last_line(s: &str) -> String {
    s.lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(crate::text::message::sanitize)
        .unwrap_or_default()
}
