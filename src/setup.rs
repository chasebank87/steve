//! Setup: which agent CLIs are installed and logged in, the models to offer, and
//! writing the choice back to config.toml.
//!
//! Each login check is the CLI's own non-interactive status command (see "Login
//! checks" in .scratch/steve/spec.md), run in parallel with an 8 s limit, stdin closed,
//! NO_OPEN_BROWSER set and BROWSER pointing at /usr/bin/false. Only the verdict is
//! kept: the output (which can hold an account email) is parsed and dropped, never
//! printed or stored. No check sends a model request.
//!
//! On a busy Mac a Node CLI can take longer than that. When a check times out or
//! cannot start, steve looks for the CLI's login without reading it: whether its
//! credentials file exists, or whether its keychain item exists
//! (`security find-generic-password -s <service>`, without -w or -g, so no secret is
//! printed). Found: "probably logged in".

use crate::agent::{ALL, Kind, clean_env};
use crate::config::Config;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// How long one status command or model listing may take. Normally well under a
/// second; a heavily loaded Mac (load average 40+) has taken more than 3 s.
pub const LIMIT: Duration = Duration::from_secs(8);

/// How long the existence check behind a slow status check may take.
pub const FALLBACK_LIMIT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Login {
    Yes,
    No,
    /// The check could not tell (no answer in time, an output steve does not know).
    Unknown(String),
    /// The status check did not answer, but the CLI's login exists (a credentials file
    /// or keychain item; never read). The text says what was found.
    Probably(String),
}

#[derive(Clone, Debug)]
pub struct Found {
    pub kind: Kind,
    pub path: Option<PathBuf>,
    /// None when the CLI is not installed.
    pub login: Option<Login>,
    /// The model steve would use (from the config, else steve's default).
    pub model: String,
    pub took: Duration,
}

impl Found {
    pub fn installed(&self) -> bool {
        self.path.is_some()
    }
    pub fn logged_in(&self) -> bool {
        matches!(self.login, Some(Login::Yes | Login::Probably(_)))
    }
    pub fn status(&self) -> &'static str {
        match &self.login {
            None => "not installed",
            Some(Login::Yes) => "logged in",
            Some(Login::No) if self.kind == Kind::Opencode => "free tier only",
            Some(Login::No) => "not logged in",
            Some(Login::Unknown(_)) => "status unknown",
            Some(Login::Probably(_)) => "probably logged in",
        }
    }
    pub fn login_cmd(&self) -> String {
        login_cmd(self.kind, &self.model)
    }
}

/// The command that logs the user in (run it yourself; steve never starts it).
pub fn login_cmd(k: Kind, model: &str) -> String {
    match k {
        Kind::Claude => "claude auth login".into(),
        Kind::Codex => "codex login".into(),
        Kind::Cursor => "cursor-agent login".into(),
        Kind::Agy => "agy login".into(),
        Kind::Pi => format!(
            "pi auth login {}",
            model.split_once('/').map(|(p, _)| p).unwrap_or("<provider>")
        ),
        Kind::Opencode => "opencode auth login".into(),
        Kind::Muse => "muse login".into(),
    }
}

/// How to install a CLI that is missing.
pub fn install_hint(k: Kind) -> &'static str {
    match k {
        Kind::Claude => "brew install --cask claude-code",
        Kind::Codex => "brew install --cask codex",
        Kind::Cursor => "curl https://cursor.com/install -fsS | bash",
        Kind::Agy => "brew install --cask antigravity-cli",
        Kind::Pi => "brew install pi-coding-agent",
        Kind::Opencode => "brew install opencode",
        Kind::Muse => "brew install --cask muse-code",
    }
}

/// The status command for an agent (arguments after the binary).
pub fn status_args(k: Kind, model: &str) -> Vec<String> {
    let v: &[&str] = match k {
        Kind::Claude => &["auth", "status", "--json"],
        Kind::Codex => &["login", "status"],
        Kind::Cursor => &["status", "--format", "json"],
        Kind::Agy => &["login", "--status"],
        Kind::Pi => &["auth", "check", "--json", "--no-refresh"],
        // --standalone: a private server that ends with the command; without it,
        // opencode starts its background service when none runs.
        Kind::Opencode => &["auth", "list", "--standalone"],
        Kind::Muse => &["usage", "--json"],
    };
    let mut v: Vec<String> = v.iter().map(|s| s.to_string()).collect();
    if k == Kind::Pi {
        if model.is_empty() {
            v.extend(["--provider".into(), "openrouter".into()]);
        } else {
            v.extend(["--model".into(), model.into()]);
        }
    }
    v
}

fn json_bool(out: &str, key: &str) -> Option<bool> {
    serde_json::from_str::<Value>(out.trim()).ok()?.get(key)?.as_bool()
}

/// Read a status command's result. `code` is None when the command was killed.
pub fn parse_login(k: Kind, code: Option<i32>, out: &str, err: &str) -> Login {
    let all = format!("{out}\n{err}");
    let lower = all.to_ascii_lowercase();
    let unknown = || {
        let line = all
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("")
            .chars()
            .take(80)
            .collect::<String>();
        Login::Unknown(match code {
            Some(c) => format!("exit {c}{}", if line.is_empty() { String::new() } else { format!(": {}", redact(&line)) }),
            None => "killed".into(),
        })
    };
    let by_code = |yes: i32, no: &[i32]| match code {
        Some(c) if c == yes => Login::Yes,
        Some(c) if no.contains(&c) => Login::No,
        _ => unknown(),
    };
    match k {
        // {"loggedIn": true, ...}; exit 0 logged in, 1 not.
        Kind::Claude => match json_bool(out, "loggedIn") {
            Some(true) => Login::Yes,
            Some(false) => Login::No,
            None => by_code(0, &[1]),
        },
        // "Logged in using ChatGPT" (exit 0) or "Not logged in" (exit 1).
        Kind::Codex => {
            if lower.contains("not logged in") {
                Login::No
            } else if code == Some(0) && lower.contains("logged in") {
                Login::Yes
            } else {
                by_code(0, &[1])
            }
        }
        // {"isAuthenticated": bool, ...}; exits 0 either way.
        Kind::Cursor => match json_bool(out, "isAuthenticated") {
            Some(true) => Login::Yes,
            Some(false) => Login::No,
            None if lower.contains("not logged in") => Login::No,
            None if code == Some(0) && lower.contains("logged in") => Login::Yes,
            None => unknown(),
        },
        // "Signed in as …" exit 0; "Error: not signed in" exit 1.
        Kind::Agy => {
            if lower.contains("not signed in") {
                Login::No
            } else {
                by_code(0, &[1])
            }
        }
        // {"status":"ready"|"not_ready"|"invalid", ...}; exit 0, 1 or 2.
        Kind::Pi => {
            let st = serde_json::from_str::<Value>(out.trim())
                .ok()
                .and_then(|v| v.get("status").and_then(Value::as_str).map(String::from));
            match st.as_deref() {
                Some("ready") => Login::Yes,
                Some("not_ready" | "invalid") => Login::No,
                _ => by_code(0, &[1, 2]),
            }
        }
        // "No authenticated integrations", or one line per integration.
        Kind::Opencode => {
            if code != Some(0) {
                unknown()
            } else if lower.contains("no authenticated integrations") {
                Login::No
            } else if out.trim().is_empty() {
                unknown()
            } else {
                Login::Yes
            }
        }
        // Exit 0 with the allowance; "not logged in: run `muse login` first", exit 1.
        Kind::Muse => {
            if lower.contains("not logged in") {
                Login::No
            } else if code == Some(0) {
                Login::Yes
            } else {
                unknown()
            }
        }
    }
}

/// Drop anything that looks like an email address from a line shown to the user.
pub fn redact(s: &str) -> String {
    s.split(' ')
        .map(|w| {
            if w.contains('@') && w.contains('.') {
                "<account>"
            } else {
                w
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub struct Out {
    pub code: Option<i32>,
    pub out: String,
    pub err: String,
}

/// Run one CLI command quietly: no stdin, its own process group (killed when it ends
/// or runs out of time), no browser.
pub async fn run(exe: &Path, args: &[String], limit: Duration) -> Result<Out, String> {
    let mut c = tokio::process::Command::new(exe);
    c.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear()
        .envs(clean_env())
        .env("NO_OPEN_BROWSER", "1")
        .env("BROWSER", "/usr/bin/false")
        .current_dir(std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into()))
        .process_group(0)
        .kill_on_drop(true);
    let child = c.spawn().map_err(|e| e.to_string())?;
    // Kills anything the command left behind in its group (a helper server) when the
    // command ends, runs out of time, or the check is dropped (Esc, Ctrl-C, exit).
    let _group = Group(child.id());
    let r = tokio::time::timeout(limit, child.wait_with_output()).await;
    match r {
        Ok(Ok(o)) => Ok(Out {
            code: o.status.code(),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        }),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(format!("no answer in {} s", limit.as_secs())),
    }
}

/// A command's process group, killed on drop.
struct Group(Option<u32>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(p) = self.0 {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(p as i32),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
    }
}

/// Spawned tasks aborted together on drop, so a cancelled detect() stops its checks.
struct Tasks<T>(Vec<tokio::task::JoinHandle<T>>);

impl<T> Drop for Tasks<T> {
    fn drop(&mut self) {
        for t in &self.0 {
            t.abort();
        }
    }
}

async fn check(k: Kind, model: String) -> Found {
    let t0 = Instant::now();
    let path = k.path();
    let login = match &path {
        None => None,
        Some(p) => Some(match run(p, &status_args(k, &model), LIMIT).await {
            Ok(o) => parse_login(k, o.code, &o.out, &o.err),
            Err(e) => match login_exists(k).await {
                Some(found) => Login::Probably(format!("slow check ({e}); {found}")),
                None => Login::Unknown(e),
            },
        }),
    };
    Found {
        kind: k,
        path,
        login,
        model,
        took: t0.elapsed(),
    }
}

/// Where a CLI keeps its login: credentials files and a macOS keychain service. Only
/// existence is checked; nothing is read. Service names as observed on macOS,
/// 2026-12-11: Claude Code stores "Claude Code-credentials", cursor-agent
/// "cursor-access-token". CLIs without a known place return nothing.
pub fn login_places(k: Kind, home: &Path) -> (Vec<PathBuf>, Option<&'static str>) {
    match k {
        Kind::Claude => {
            let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".claude"));
            (vec![dir.join(".credentials.json")], Some("Claude Code-credentials"))
        }
        Kind::Cursor => (vec![], Some("cursor-access-token")),
        Kind::Codex => {
            let dir = std::env::var_os("CODEX_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".codex"));
            (vec![dir.join("auth.json")], None)
        }
        _ => (vec![], None),
    }
}

/// The `security` binary for the keychain check: STEVE_SECURITY (a path, or `off`),
/// else /usr/bin/security. Tests point it at a fake so they never touch a keychain.
fn security_exe() -> Option<PathBuf> {
    match std::env::var("STEVE_SECURITY") {
        Ok(v) if v.trim().is_empty() || v.trim() == "off" => None,
        Ok(v) => Some(PathBuf::from(v.trim())),
        Err(_) => Some(PathBuf::from("/usr/bin/security")),
    }
    .filter(|p| p.is_file())
}

/// Whether the CLI's login exists, without reading it: what was found, or None.
pub async fn login_exists(k: Kind) -> Option<String> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let (files, service) = login_places(k, &home);
    if let Some(f) = files.iter().find(|f| f.is_file()) {
        return Some(format!("{} exists", tilde(f)));
    }
    let service = service?;
    // No -w or -g: security prints only the item's attributes, which are dropped.
    let args: Vec<String> = ["find-generic-password", "-s", service].map(String::from).to_vec();
    let o = run(&security_exe()?, &args, FALLBACK_LIMIT).await.ok()?;
    (o.code == Some(0)).then(|| "its login is in the keychain".to_string())
}

/// Check every agent at once.
pub async fn detect(cfg: &Config) -> Vec<Found> {
    let mut tasks = Tasks(
        ALL.into_iter()
            .map(|k| tokio::spawn(check(k, cfg.model(k))))
            .collect(),
    );
    let mut v = vec![];
    for (k, t) in ALL.into_iter().zip(tasks.0.iter_mut()) {
        v.push(t.await.unwrap_or_else(|e| Found {
            kind: k,
            path: k.path(),
            login: Some(Login::Unknown(e.to_string())),
            model: cfg.model(k),
            took: Duration::ZERO,
        }));
    }
    v
}

/// The row the agent card starts on. A logged-in agent comes first: the current one,
/// else claude, else the first logged-in one. With none logged in: the current one,
/// else claude, else the first installed one.
pub fn default_pick(found: &[Found], current: Kind) -> Option<usize> {
    let pick = |ok: &dyn Fn(&Found) -> bool| {
        found
            .iter()
            .position(|f| f.kind == current && ok(f))
            .or_else(|| found.iter().position(|f| f.kind == Kind::Claude && ok(f)))
            .or_else(|| found.iter().position(ok))
    };
    pick(&Found::logged_in).or_else(|| pick(&Found::installed))
}

/// What the user should know about an agent that is not logged in, or None.
pub fn warning(f: &Found) -> Option<String> {
    let name = f.kind.name();
    match &f.login {
        Some(Login::No) if f.kind == Kind::Opencode => Some(format!(
            "the free tier works; log in with {} for your own provider",
            f.login_cmd()
        )),
        Some(Login::No) => Some(format!("{name} is not logged in: log in with {} first", f.login_cmd())),
        Some(Login::Unknown(why)) => Some(format!(
            "steve could not check {name} ({}); if it fails, try {}",
            redact(why),
            f.login_cmd()
        )),
        Some(Login::Probably(why)) => Some(format!(
            "{name} is probably logged in: {}; if it fails, try {}",
            redact(why),
            f.login_cmd()
        )),
        _ => None,
    }
}

/// STEVE_AGENT / STEVE_MODEL set in the environment override config.toml.
pub fn env_note() -> Option<String> {
    let set: Vec<String> = ["STEVE_AGENT", "STEVE_MODEL"]
        .iter()
        .filter_map(|k| {
            let v = std::env::var(k).ok()?;
            let v = v.trim();
            (!v.is_empty()).then(|| format!("{k}={v}"))
        })
        .collect();
    (!set.is_empty()).then(|| {
        format!(
            "{} in your environment {} config.toml",
            set.join(" and "),
            if set.len() == 1 { "overrides" } else { "override" }
        )
    })
}

/// The detection table for `steve setup` without a terminal.
pub fn table(found: &[Found]) -> String {
    let mut s = format!(
        "{:<10}{:<11}{:<16}{:<8}{}\n",
        "agent", "installed", "logged in", "check", "next step"
    );
    for f in found {
        let li = match &f.login {
            None => "-".to_string(),
            Some(Login::Yes) => "yes".into(),
            Some(Login::No) if f.kind == Kind::Opencode => "no (free tier)".into(),
            Some(Login::No) => "no".into(),
            Some(Login::Unknown(_)) => "unknown".into(),
            Some(Login::Probably(_)) => "probably".into(),
        };
        let next = match &f.login {
            None => format!("install: {}", install_hint(f.kind)),
            Some(Login::Yes) => String::new(),
            Some(Login::No) if f.kind == Kind::Opencode => {
                format!("free tier works; optional: {}", f.login_cmd())
            }
            Some(Login::No) => format!("run: {}", f.login_cmd()),
            Some(Login::Unknown(why)) => format!("{why}; try: {}", f.login_cmd()),
            Some(Login::Probably(why)) => format!("{why}; if it fails: {}", f.login_cmd()),
        };
        let took = if f.installed() {
            format!("{:.2}s", f.took.as_secs_f64())
        } else {
            "-".into()
        };
        s.push_str(
            format!(
                "{:<10}{:<11}{:<16}{:<8}{}",
                f.kind.name(),
                if f.installed() { "yes" } else { "no" },
                li,
                took,
                next
            )
            .trim_end(),
        );
        s.push('\n');
    }
    s
}

// ---------- models ----------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    /// What goes in config.toml ("" means the CLI's own default).
    pub id: String,
    pub label: String,
    pub note: String,
}

fn m(id: &str, label: &str, note: &str) -> Model {
    Model {
        id: id.into(),
        label: label.into(),
        note: note.into(),
    }
}

/// The models steve suggests before asking the CLI.
pub fn curated(k: Kind) -> Vec<Model> {
    match k {
        Kind::Claude => vec![
            m("claude-haiku-5-5", "haiku 5.5", "fastest for quick commands"),
            m("claude-sonnet-5-5", "sonnet 5.5", "balanced"),
            m("claude-opus-5-5", "opus 5.5", "strongest, slowest"),
        ],
        Kind::Opencode => vec![m("", "opencode's default", "the model opencode picks")],
        k => vec![m(k.default_model(), k.default_model(), "steve's default")],
    }
}

/// The CLI's own model listing, when it has a cheap one.
pub fn list_args(k: Kind) -> Option<&'static [&'static str]> {
    match k {
        Kind::Codex => Some(&["debug", "models"]),
        Kind::Cursor => Some(&["models"]),
        Kind::Agy => Some(&["models"]),
        // --standalone, as for the status check: no background service left running.
        Kind::Opencode => Some(&["models", "--standalone"]),
        _ => None,
    }
}

/// Model ids and names from a listing, in the CLI's order.
pub fn parse_models(k: Kind, out: &str) -> Vec<(String, String)> {
    match k {
        // {"models": [{"slug", "display_name", "visibility", "priority"}, ...]}
        Kind::Codex => {
            let Ok(v) = serde_json::from_str::<Value>(out) else {
                return vec![];
            };
            let mut ms: Vec<(i64, String, String)> = v["models"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|m| m["visibility"].as_str() == Some("list"))
                .filter_map(|m| {
                    Some((
                        m["priority"].as_i64().unwrap_or(i64::MAX),
                        m["slug"].as_str()?.to_string(),
                        m["display_name"].as_str().unwrap_or("").to_string(),
                    ))
                })
                .collect();
            ms.sort_by_key(|m| m.0);
            ms.into_iter().map(|(_, s, d)| (s, d)).collect()
        }
        // "id - Name" under a heading.
        Kind::Cursor => out
            .lines()
            .filter_map(|l| l.split_once(" - "))
            .map(|(id, n)| (id.trim().to_string(), n.trim().trim_matches('\u{200b}').to_string()))
            .filter(|(id, _)| !id.is_empty() && !id.contains(' '))
            .collect(),
        // "id\tName"
        Kind::Agy => out
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(id, n)| (id.trim().to_string(), n.trim().to_string()))
            .filter(|(id, _)| !id.is_empty())
            .collect(),
        // "provider/model", one per line.
        Kind::Opencode => out
            .lines()
            .map(str::trim)
            .filter(|l| l.contains('/') && !l.contains(' '))
            .map(|l| (l.to_string(), String::new()))
            .collect(),
        _ => vec![],
    }
}

/// The model card's rows: the curated ones, a few from the CLI's listing, and the
/// configured model when it is none of those. At most 5.
pub fn assemble(k: Kind, configured: Option<&str>, live: &[(String, String)]) -> Vec<Model> {
    let mut v = curated(k);
    for (id, name) in live {
        if v.len() >= 4 {
            break;
        }
        if v.iter().any(|m| &m.id == id) {
            continue;
        }
        v.push(m(id, id, name));
    }
    if let Some(c) = configured
        && !v.iter().any(|m| m.id == c)
    {
        v.insert(0, m(c, c, "current"));
    }
    v.truncate(5);
    v
}

/// The models to offer for an agent (asks the CLI for at most LIMIT).
pub async fn models(k: Kind, configured: Option<String>) -> Vec<Model> {
    let mut live = vec![];
    if let (Some(a), Some(p)) = (list_args(k), k.path()) {
        let args: Vec<String> = a.iter().map(|s| s.to_string()).collect();
        if let Ok(o) = run(&p, &args, LIMIT).await
            && o.code == Some(0)
        {
            live = parse_models(k, &o.out);
        }
    }
    assemble(k, configured.as_deref(), &live)
}

// ---------- writing the choice ----------

/// Set `agent` and `[agents.<name>].model` in config.toml, keeping every other key,
/// table and comment. An empty model removes the key (the CLI's default). A file that
/// is not valid TOML is left alone.
pub fn save(path: &Path, k: Kind, model: &str) -> Result<(), String> {
    use toml_edit::{DocumentMut, Item, Table};
    // Write through a symlink (a dotfiles repo), not over it.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    // Two shells saving at once: the second reads what the first wrote. The lock is on
    // the folder, so no lock file is left behind; it ends when `_lock` is dropped.
    let _lock = path.parent().and_then(|d| {
        let f = std::fs::File::open(d).ok()?;
        f.lock().ok()?;
        Some(f)
    });
    let old_perm = std::fs::metadata(&path).ok().map(|m| m.permissions());
    let text = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| format!("{} is not valid TOML: {}", path.display(), e.message()))?;
    set_str(doc.entry("agent").or_insert(Item::None), k.name());
    let agents = doc.entry("agents").or_insert_with(|| {
        let mut t = Table::new();
        t.set_implicit(true);
        Item::Table(t)
    });
    let agents = agents
        .as_table_like_mut()
        .ok_or("config.toml: agents is not a table")?;
    let a = agents
        .entry(k.name())
        .or_insert(Item::Table(Table::new()));
    let a = a
        .as_table_like_mut()
        .ok_or_else(|| format!("config.toml: agents.{} is not a table", k.name()))?;
    if model.is_empty() {
        a.remove("model");
    } else {
        match a.get_mut("model") {
            Some(item) => set_str(item, model),
            None => {
                a.insert("model", toml_edit::value(model));
            }
        }
    }
    let mut out = doc.to_string();
    // Keep CRLF line endings when the file had them.
    if text.contains("\r\n") {
        out = out.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    let tmp = path.with_extension(format!("toml.tmp{}", std::process::id()));
    std::fs::write(&tmp, out).map_err(|e| format!("{}: {e}", tmp.display()))?;
    // Keep the file's mode (a private 0600 config stays private).
    if let Some(p) = old_perm {
        let _ = std::fs::set_permissions(&tmp, p);
    }
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", path.display())
    })
}

/// Replace a string value, keeping the comment and spacing around it.
fn set_str(item: &mut toml_edit::Item, s: &str) {
    let mut v = toml_edit::Value::from(s);
    if let Some(old) = item.as_value() {
        *v.decor_mut() = old.decor().clone();
    }
    *item = toml_edit::Item::Value(v);
}

/// A path with $HOME shown as ~.
pub fn tilde(p: &Path) -> String {
    let s = p.to_string_lossy().into_owned();
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() && s.starts_with(&h) => format!("~{}", &s[h.len()..]),
        _ => s,
    }
}
