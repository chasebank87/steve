//! Files steve keeps: the per-shell state folder from the plugin (the last session for
//! ↑, the result for the widget), and steve's own folder for agent homes.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub fn base_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("STEVE_STATE_DIR") {
        return PathBuf::from(d);
    }
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
        });
    state.join("steve")
}

/// Make a folder only this user can open (transcripts and command output live under
/// it), and tighten one that already exists.
pub fn private_dir(d: &Path) {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let _ = std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(d);
    let _ = std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700));
}

/// steve's own folder for one agent (CODEX_HOME, workspaces, sessions), kept between runs.
pub fn agent_home(name: &str) -> PathBuf {
    base_dir().join("agents").join(name)
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Saved {
    pub agent: String,
    pub model: String,
    pub session: String,
    pub cwd: String,
}

pub fn load_session(dir: &Path) -> Option<Saved> {
    serde_json::from_str(&std::fs::read_to_string(dir.join("session.json")).ok()?).ok()
}

pub fn save_session(dir: &Path, s: &Saved) {
    let tmp = dir.join("session.json.tmp");
    if std::fs::write(&tmp, serde_json::to_string(s).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(tmp, dir.join("session.json"));
    }
}

/// Remove folders of shells that are gone. zshexit does not run on `exec zsh`, so
/// these would pile up. Names are shell-<pid>-<time>-<random> and run-<pid>.
pub fn gc(base: &Path) {
    let Ok(rd) = std::fs::read_dir(base) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let pid = name
            .strip_prefix("shell-")
            .or_else(|| name.strip_prefix("run-"))
            .and_then(|r| r.split('-').next())
            .and_then(|p| p.parse::<i32>().ok());
        let Some(pid) = pid else { continue };
        if pid <= 1 || pid == std::process::id() as i32 {
            continue;
        }
        let alive = !matches!(
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None),
            Err(nix::errno::Errno::ESRCH)
        );
        if !alive {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// What the widget reads back: placement, action, command.
pub fn write_result(path: &Path, placement: &str, action: &str, cmd: &str) {
    let _ = std::fs::write(path, format!("{placement}\n{action}\n{cmd}"));
}
