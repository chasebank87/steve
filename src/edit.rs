//! File edits for the edit_file and write_file tools: what would change (a Plan the UI
//! shows as a diff), the refusals (secret, binary, large and special files), the
//! atomic write, the changed-on-disk check, and backups for /undo.
//!
//! Nothing here asks the user; the UI shows the plan and calls `apply` only after
//! the user said yes.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

/// Files larger than this are refused (and so is new content this large).
pub const MAX_BYTES: u64 = 1_000_000;
/// Backups kept per shell.
pub const KEEP: usize = 20;

/// One replacement of edit_file.
#[derive(Clone, Debug, PartialEq)]
pub struct Replace {
    pub old: String,
    pub new: String,
}

/// A change the user is asked about.
#[derive(Clone, Debug)]
pub struct Plan {
    /// The path as shown: ~ for the home folder.
    pub shown: String,
    /// The path the agent named, made absolute.
    pub path: PathBuf,
    /// The file that is written: `path` with symlinks followed.
    pub target: PathBuf,
    /// `path` is a symlink (the header says where it leads).
    pub link: bool,
    /// The contents now; None when the file does not exist yet.
    pub old: Option<String>,
    /// The contents after; None when the file is removed (undo of a new file).
    pub new: Option<String>,
}

impl Plan {
    pub fn is_new(&self) -> bool {
        self.old.is_none()
    }
}

fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

/// `~`, `~/x` and relative paths made absolute (relative to `cwd`). `.` and `..` are
/// folded without touching the disk.
pub fn absolute(p: &str, cwd: &Path) -> PathBuf {
    let h = home();
    let raw = if p == "~" {
        PathBuf::from(&h)
    } else if let Some(r) = p.strip_prefix("~/") {
        PathBuf::from(&h).join(r)
    } else {
        cwd.join(p)
    };
    let mut out = PathBuf::new();
    for c in raw.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

/// The path with ~ for the home folder.
pub fn tilde(p: &Path) -> String {
    crate::atuin::tilde(&p.to_string_lossy(), &home())
}

/// Why a path is a file steve never edits, or None: a secret file (the list claude
/// may not read either, readonly::secret_place), or steve's own settings and state
/// (backups for /undo, sessions), which an edit could use to widen what the agent may
/// do or to plant a backup.
pub fn secret_path(p: &Path) -> Option<&'static str> {
    if let Some(why) = crate::readonly::secret_place(&p.to_string_lossy()) {
        return Some(why);
    }
    let own = [
        crate::config::config_path().parent().map(Path::to_path_buf),
        Some(crate::state::base_dir()),
    ];
    let real = |x: &Path| fs::canonicalize(x).unwrap_or_else(|_| x.to_path_buf());
    let pr = real(p);
    for d in own.into_iter().flatten() {
        if d.as_os_str().is_empty() {
            continue;
        }
        let dr = real(&d);
        if p.starts_with(&d) || pr.starts_with(&dr) || p.starts_with(&dr) || pr.starts_with(&d) {
            return Some("steve's own settings or state");
        }
    }
    None
}

/// The checks every path gets, before anything is read.
fn check_path(path: &Path) -> Result<(PathBuf, bool), String> {
    if let Some(why) = secret_path(path) {
        return Err(format!(
            "{} is {why}: steve never edits secret files. Tell the user what to change and let them do it.",
            tilde(path)
        ));
    }
    let link = fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);
    // The real file, with every link on the way followed (a linked folder too), so a
    // path through a link into ~/.ssh is caught. A new file: its folder, resolved.
    let target = match fs::canonicalize(path) {
        Ok(t) => t,
        Err(_) if link => {
            return Err(format!("{} is a symlink to a file that does not exist.", tilde(path)));
        }
        Err(_) => match (path.parent().map(fs::canonicalize), path.file_name()) {
            (Some(Ok(dir)), Some(name)) => dir.join(name),
            _ => path.to_path_buf(),
        },
    };
    if let Some(why) = secret_path(&target) {
        return Err(format!(
            "{} leads to {}, which is {why}: steve never edits secret files.",
            tilde(path),
            tilde(&target)
        ));
    }
    // A linked folder on the way counts as a link too (the box shows the real file),
    // but not macOS's own /tmp, /var and /etc links into /private.
    let redirected = target != path && Path::new("/private").join(path.strip_prefix("/").unwrap_or(path)) != target;
    Ok((target, link || redirected))
}

/// The file's current text, or None when it does not exist. Refuses what steve does
/// not edit: folders, devices and other special files, files over 1 MB, binary files.
fn read_current(target: &Path) -> Result<Option<String>, String> {
    let t = tilde(target);
    let m = match fs::metadata(target) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot open {t}: {e}")),
    };
    if m.is_dir() {
        return Err(format!("{t} is a folder, not a file."));
    }
    if !m.is_file() {
        return Err(format!("{t} is not a regular file (a device, pipe or socket); steve edits only regular files."));
    }
    if m.len() > MAX_BYTES {
        return Err(format!(
            "{t} is {} bytes; steve edits files up to 1 MB. Tell the user what to change instead.",
            m.len()
        ));
    }
    let bytes = fs::read(target).map_err(|e| format!("cannot read {t}: {e}"))?;
    text_of(bytes).map(Some).map_err(|why| format!("{t} {why}; steve edits only text files."))
}

fn text_of(bytes: Vec<u8>) -> Result<String, &'static str> {
    if bytes.contains(&0) {
        return Err("is a binary file");
    }
    String::from_utf8(bytes).map_err(|_| "is not UTF-8 text")
}

fn check_new(t: &str, content: &str) -> Result<(), String> {
    if content.len() as u64 > MAX_BYTES {
        return Err(format!("The new contents of {t} are over 1 MB; steve writes files up to 1 MB."));
    }
    if content.contains('\0') {
        return Err("The new contents hold a NUL byte; steve writes only text files.".into());
    }
    Ok(())
}

fn plan_for(path: &str, cwd: &Path) -> Result<(PathBuf, PathBuf, bool), String> {
    if path.trim().is_empty() {
        return Err("No path given.".into());
    }
    let abs = absolute(path.trim(), cwd);
    let (target, link) = check_path(&abs)?;
    Ok((abs, target, link))
}

/// edit_file: each `old` must match exactly once, in order (each replacement sees
/// the text after the ones before it).
pub fn prepare_edit(path: &str, edits: &[Replace], cwd: &Path) -> Result<Plan, String> {
    let (abs, target, link) = plan_for(path, cwd)?;
    let t = tilde(&abs);
    if edits.is_empty() {
        return Err("No edits given.".into());
    }
    let Some(old) = read_current(&target)? else {
        return Err(format!(
            "{t} does not exist. Use write_file to create a new file."
        ));
    };
    // A file whose every line ends in CRLF: match and replace on LF text and write
    // CRLF back, so an edit never leaves a mix of line endings.
    let crlf = all_crlf(&old);
    let lf = |x: &str| if crlf { x.replace("\r\n", "\n") } else { x.to_string() };
    let mut cur = lf(&old);
    for (i, e) in edits.iter().enumerate() {
        let n = i + 1;
        let e = Replace { old: lf(&e.old), new: lf(&e.new) };
        if e.old.is_empty() {
            return Err(format!("Edit {n}: old is empty. Give the exact text to replace."));
        }
        if e.old == e.new {
            return Err(format!("Edit {n}: old and new are the same."));
        }
        match cur.matches(e.old.as_str()).count() {
            0 => {
                return Err(format!(
                    "Edit {n}: old was not found in {t}. Read the file again and copy the text exactly, whitespace and indentation included."
                ));
            }
            1 => cur = cur.replacen(e.old.as_str(), &e.new, 1),
            k => {
                return Err(format!(
                    "Edit {n}: old matches {k} places in {t}. Include more of the surrounding lines so it matches once."
                ));
            }
        }
    }
    if crlf {
        cur = cur.replace('\n', "\r\n");
    }
    check_new(&t, &cur)?;
    if cur == old {
        return Err(format!("The edits leave {t} unchanged."));
    }
    Ok(Plan {
        shown: t,
        path: abs,
        target,
        link,
        old: Some(old),
        new: Some(cur),
    })
}

/// write_file: a new file, or the whole contents of an existing one.
pub fn prepare_write(path: &str, content: &str, cwd: &Path) -> Result<Plan, String> {
    let (abs, target, link) = plan_for(path, cwd)?;
    let t = tilde(&abs);
    check_new(&t, content)?;
    let old = read_current(&target)?;
    if old.is_none() {
        let parent = target.parent().unwrap_or(Path::new("/"));
        if !parent.is_dir() {
            return Err(format!(
                "The folder {} does not exist. Create it first (mkdir -p), then write the file.",
                tilde(parent)
            ));
        }
    }
    // Whole new contents for a CRLF file get CRLF too, unless they bring their own.
    let content = match &old {
        Some(o) if all_crlf(o) && !content.contains('\r') => content.replace('\n', "\r\n"),
        _ => content.to_string(),
    };
    check_new(&t, &content)?;
    if old.as_deref() == Some(content.as_str()) {
        return Err(format!("{t} already has exactly this content."));
    }
    Ok(Plan {
        shown: t,
        path: abs,
        target,
        link,
        old,
        new: Some(content),
    })
}

/// Every line ends in CRLF (and there is at least one).
fn all_crlf(s: &str) -> bool {
    s.contains("\r\n") && s.matches('\n').count() == s.matches("\r\n").count()
}

/// What `apply` says when the file is no longer what the user saw.
pub const CHANGED: &str = "changed on disk since steve showed the diff";

/// Check the file is still what the plan saw (same bytes, or still absent).
pub fn unchanged(p: &Plan) -> Result<(), String> {
    let now = match fs::symlink_metadata(&p.target) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("cannot open {}: {e}", p.shown)),
        Ok(m) if !m.is_file() => return Err(format!("{} is no longer a regular file", p.shown)),
        Ok(_) => Some(fs::read(&p.target).map_err(|e| format!("cannot read {}: {e}", p.shown))?),
    };
    let same = match (&now, &p.old) {
        (None, None) => true,
        (Some(b), Some(o)) => b.as_slice() == o.as_bytes(),
        _ => false,
    };
    if same { Ok(()) } else { Err(CHANGED.into()) }
}

/// A random suffix for temp files.
fn rand_hex() -> String {
    crate::relay::random_hex(6)
}

fn fsync_dir(d: &Path) {
    if let Ok(f) = fs::File::open(d) {
        let _ = f.sync_all();
    }
}

/// Write `data` to `target` atomically: a temp file in the same folder, fsync, rename.
/// An existing file keeps its mode and owner; a file with other hard links, or one
/// whose owner steve cannot keep, is written in place instead (so the links and owner
/// stay).
pub fn write_atomic(target: &Path, data: &[u8]) -> io::Result<()> {
    let dir = target.parent().unwrap_or(Path::new("/"));
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".into());
    let old = fs::metadata(target).ok();
    if let Some(m) = &old
        && m.nlink() > 1
    {
        return write_in_place(target, data);
    }
    let tmp = dir.join(format!(".{name}.steve-{}.tmp", rand_hex()));
    let mode = old.as_ref().map(|m| m.mode() & 0o7777).unwrap_or(0o666);
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(if old.is_some() { 0o600 } else { mode })
        .open(&tmp)?;
    let done = (|| -> io::Result<bool> {
        f.write_all(data)?;
        if let Some(m) = &old {
            let me = nix::unistd::geteuid().as_raw();
            if m.uid() != me || m.gid() != nix::unistd::getegid().as_raw() {
                let fd = std::os::fd::AsRawFd::as_raw_fd(&f);
                // SAFETY: fchown on a file descriptor this function owns.
                if unsafe { libc::fchown(fd, m.uid(), m.gid()) } != 0 {
                    return Ok(false);
                }
            }
            f.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        f.sync_all()?;
        Ok(true)
    })();
    drop(f);
    match done {
        Ok(true) => {}
        Ok(false) => {
            let _ = fs::remove_file(&tmp);
            return write_in_place(target, data);
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    }
    if let Err(e) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fsync_dir(dir);
    Ok(())
}

fn write_in_place(target: &Path, data: &[u8]) -> io::Result<()> {
    let mut f = fs::OpenOptions::new().write(true).truncate(true).open(target)?;
    f.write_all(data)?;
    f.sync_all()
}

// ---------- backups ----------

/// One backup: the file's contents before steve's edit.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Meta {
    pub path: PathBuf,
    pub target: PathBuf,
    /// The file existed before the edit (else undo removes it).
    pub existed: bool,
    pub time: u64,
    /// The edit went through a link (the box showed where it leads).
    #[serde(default)]
    pub link: bool,
}

fn private_file(p: &Path, data: &[u8]) -> io::Result<()> {
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(p)?;
    f.set_permissions(fs::Permissions::from_mode(0o600))?;
    f.write_all(data)?;
    f.sync_all()
}

fn numbers(dir: &Path) -> Vec<u64> {
    let mut v: Vec<u64> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_string_lossy()
                .strip_suffix(".json")
                .and_then(|n| n.parse().ok())
        })
        .collect();
    v.sort_unstable();
    v
}

fn remove_backup(dir: &Path, n: u64) {
    let _ = fs::remove_file(dir.join(format!("{n:06}.json")));
    let _ = fs::remove_file(dir.join(format!("{n:06}.old")));
}

/// Keep the old contents of `p` in `dir` (a private folder), keeping the last KEEP.
/// Returns the backup's number.
fn backup(dir: &Path, p: &Plan) -> io::Result<u64> {
    crate::state::private_dir(dir);
    let n = numbers(dir).last().copied().unwrap_or(0) + 1;
    if let Some(old) = &p.old {
        private_file(&dir.join(format!("{n:06}.old")), old.as_bytes())?;
    }
    let meta = Meta {
        path: p.path.clone(),
        target: p.target.clone(),
        existed: p.old.is_some(),
        link: p.link,
        time: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    };
    private_file(
        &dir.join(format!("{n:06}.json")),
        serde_json::to_string(&meta).unwrap_or_default().as_bytes(),
    )?;
    let all = numbers(dir);
    if all.len() > KEEP {
        for old in &all[..all.len() - KEEP] {
            remove_backup(dir, *old);
        }
    }
    Ok(n)
}

/// Apply a plan the user approved: check the file did not change since the plan was
/// made, keep a backup in `backups`, then write (or remove, for an undo of a new file).
pub fn apply(p: &Plan, backups: Option<&Path>) -> Result<(), String> {
    // The path again, in case a folder on the way was swapped for a link while the
    // box was open: it must still lead to the file the user saw, and not a secret.
    let (target, _) = check_path(&p.path)?;
    if target != p.target {
        return Err(format!(
            "{} now leads to {}, not the file shown; nothing was changed",
            p.shown,
            tilde(&target)
        ));
    }
    unchanged(p)?;
    let n = match backups {
        Some(dir) => Some(backup(dir, p).map_err(|e| format!("could not save a backup ({e}), so nothing was changed"))?),
        None => None,
    };
    let done = match &p.new {
        Some(s) => write_atomic(&p.target, s.as_bytes()).map_err(|e| format!("{}; could not write {}", os_reason(&e), p.shown)),
        None => fs::remove_file(&p.target).map_err(|e| format!("{}; could not remove {}", os_reason(&e), p.shown)),
    };
    // A write that failed leaves no backup behind, so /undo goes to the edit before.
    if done.is_err()
        && let (Some(dir), Some(n)) = (backups, n)
    {
        remove_backup(dir, n);
    }
    done
}

/// An I/O error as a short phrase: `permission denied`, not `Permission denied (os error 13)`.
fn os_reason(e: &io::Error) -> String {
    let s = e.to_string();
    let s = s.split(" (os error").next().unwrap_or(&s).to_string();
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().chain(c).collect(),
        None => "error".into(),
    }
}

/// The last backup in `dir`: its number and what it says.
pub fn last(dir: &Path) -> Option<(u64, Meta)> {
    let n = *numbers(dir).last()?;
    let m: Meta = serde_json::from_str(&fs::read_to_string(dir.join(format!("{n:06}.json"))).ok()?).ok()?;
    Some((n, m))
}

/// The plan that puts back backup `n`: from what the file is now to what it was
/// before steve's edit (a file steve created is removed).
pub fn undo_plan(dir: &Path, n: u64, m: &Meta) -> Result<Plan, String> {
    // The backup's record is a file on disk: check its paths as if the agent had named
    // them, so a planted record cannot write a secret file.
    let (target, _) = check_path(&m.path)?;
    if target != m.target {
        return Err(format!(
            "{} now leads to {}, not the file steve edited",
            tilde(&m.path),
            tilde(&target)
        ));
    }
    let now = read_current(&m.target)?;
    let before = if m.existed {
        let b = fs::read(dir.join(format!("{n:06}.old"))).map_err(|e| format!("the backup is gone ({e})"))?;
        Some(text_of(b).map_err(|w| format!("the backup {w}"))?)
    } else {
        None
    };
    if now == before {
        return Err(format!("{} is already as it was before steve's edit.", tilde(&m.path)));
    }
    if now.is_none() && before.is_some() {
        let parent = m.target.parent().unwrap_or(Path::new("/"));
        if !parent.is_dir() {
            return Err(format!("the folder {} is gone", tilde(parent)));
        }
    }
    Ok(Plan {
        shown: tilde(&m.path),
        path: m.path.clone(),
        target: m.target.clone(),
        link: m.link,
        old: now,
        new: before,
    })
}

/// Undo done (or not wanted any more): forget backup `n`.
pub fn drop_backup(dir: &Path, n: u64) {
    remove_backup(dir, n);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("steve-edit-{name}-{}", rand_hex()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn r(old: &str, new: &str) -> Replace {
        Replace {
            old: old.into(),
            new: new.into(),
        }
    }

    #[test]
    fn edits_match_exactly_once() {
        let d = scratch("match");
        let f = d.join("a.txt");
        fs::write(&f, "one\ntwo\ntwo\nthree\n").unwrap();
        let e = prepare_edit("a.txt", &[r("four", "4")], &d).unwrap_err();
        assert!(e.contains("Edit 1: old was not found"), "{e}");
        let e = prepare_edit("a.txt", &[r("two", "2")], &d).unwrap_err();
        assert!(e.contains("matches 2 places"), "{e}");
        let e = prepare_edit("a.txt", &[r("", "x")], &d).unwrap_err();
        assert!(e.contains("old is empty"), "{e}");
        let p = prepare_edit("a.txt", &[r("one\n", "uno\n"), r("two\nthree", "two\nthree\nfour")], &d).unwrap();
        assert_eq!(p.new.as_deref(), Some("uno\ntwo\ntwo\nthree\nfour\n"));
        // Each edit sees the one before it.
        let e = prepare_edit("a.txt", &[r("one", "uno"), r("one", "x")], &d).unwrap_err();
        assert!(e.contains("Edit 2"), "{e}");
        let e = prepare_edit("missing.txt", &[r("a", "b")], &d).unwrap_err();
        assert!(e.contains("Use write_file"), "{e}");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn refusals() {
        let d = scratch("refuse");
        let h = home();
        for p in [
            format!("{h}/.ssh/config"),
            format!("{h}/.aws/credentials"),
            format!("{h}/.netrc"),
            format!("{h}/.git-credentials"),
            format!("{h}/.config/gh/hosts.yml"),
            format!("{h}/.zsh_history"),
            format!("{h}/.local/share/atuin/history.db"),
            "/tmp/x/.env".into(),
            "/tmp/x/.env.local".into(),
            "/tmp/x/server.pem".into(),
            "/tmp/x/tls.key".into(),
            "/tmp/x/id_ed25519.pub".into(),
            "/tmp/x/.kube/config".into(),
            "/tmp/x/.gnupg/gpg.conf".into(),
            "/tmp/x/app-credentials.json".into(),
        ] {
            let e = prepare_write(&p, "x", &d).unwrap_err();
            assert!(e.contains("never edits secret files"), "{p}: {e}");
        }
        // A link to a secret file is refused too.
        fs::create_dir_all(d.join(".ssh")).unwrap();
        fs::write(d.join(".ssh/config"), "Host x\n").unwrap();
        std::os::unix::fs::symlink(d.join(".ssh/config"), d.join("innocent.txt")).unwrap();
        let e = prepare_edit("innocent.txt", &[r("x", "y")], &d).unwrap_err();
        assert!(e.contains("leads to") && e.contains("never edits secret files"), "{e}");
        // So is a path through a linked folder, for an existing file and a new one.
        std::os::unix::fs::symlink(d.join(".ssh"), d.join("plain")).unwrap();
        let e = prepare_edit("plain/config", &[r("x", "y")], &d).unwrap_err();
        assert!(e.contains("never edits secret files"), "{e}");
        let e = prepare_write("plain/authorized_keys", "k", &d).unwrap_err();
        assert!(e.contains("never edits secret files"), "{e}");
        // Folders, devices, binary and large files.
        let e = prepare_write(".", "x", &d).unwrap_err();
        assert!(e.contains("is a folder"), "{e}");
        let e = prepare_write("/dev/null", "x", &d).unwrap_err();
        assert!(e.contains("not a regular file"), "{e}");
        fs::write(d.join("bin"), b"ab\0cd").unwrap();
        let e = prepare_write("bin", "x", &d).unwrap_err();
        assert!(e.contains("binary"), "{e}");
        fs::write(d.join("latin1"), b"caf\xe9\n").unwrap();
        let e = prepare_edit("latin1", &[r("caf", "x")], &d).unwrap_err();
        assert!(e.contains("not UTF-8"), "{e}");
        fs::write(d.join("big"), vec![b'a'; MAX_BYTES as usize + 1]).unwrap();
        let e = prepare_edit("big", &[r("a", "b")], &d).unwrap_err();
        assert!(e.contains("up to 1 MB"), "{e}");
        let e = prepare_write("new", &"a".repeat(MAX_BYTES as usize + 1), &d).unwrap_err();
        assert!(e.contains("over 1 MB"), "{e}");
        let e = prepare_write("no/such/dir/f.txt", "x", &d).unwrap_err();
        assert!(e.contains("does not exist"), "{e}");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn atomic_write_keeps_mode_and_follows_links() {
        let d = scratch("atomic");
        let f = d.join("script.sh");
        fs::write(&f, "echo one\n").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o750)).unwrap();
        let p = prepare_edit("script.sh", &[r("one", "two")], &d).unwrap();
        apply(&p, None).unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "echo two\n");
        assert_eq!(fs::metadata(&f).unwrap().mode() & 0o7777, 0o750);
        // No temp file is left behind.
        let left: Vec<_> = fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left.len(), 1, "{left:?}");
        // A symlink stays a symlink; its target changes.
        std::os::unix::fs::symlink(&f, d.join("link.sh")).unwrap();
        let p = prepare_edit("link.sh", &[r("two", "three")], &d).unwrap();
        assert!(p.link && p.target == fs::canonicalize(&f).unwrap());
        assert!(!prepare_edit("script.sh", &[r("two", "x")], &d).unwrap().link);
        apply(&p, None).unwrap();
        assert!(fs::symlink_metadata(d.join("link.sh")).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(&f).unwrap(), "echo three\n");
        // A hard-linked file is written in place, so both names see the change.
        fs::hard_link(&f, d.join("hard.sh")).unwrap();
        let p = prepare_edit("hard.sh", &[r("three", "four")], &d).unwrap();
        apply(&p, None).unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "echo four\n");
        // A new file.
        let p = prepare_write("new.txt", "hello\n", &d).unwrap();
        assert!(p.is_new());
        apply(&p, None).unwrap();
        assert_eq!(fs::read_to_string(d.join("new.txt")).unwrap(), "hello\n");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn changed_on_disk_is_refused() {
        let d = scratch("changed");
        let f = d.join("a.txt");
        fs::write(&f, "a\n").unwrap();
        let p = prepare_edit("a.txt", &[r("a", "b")], &d).unwrap();
        fs::write(&f, "a\nmore\n").unwrap();
        assert_eq!(apply(&p, None).unwrap_err(), CHANGED);
        assert_eq!(fs::read_to_string(&f).unwrap(), "a\nmore\n");
        // A new file that appeared meanwhile.
        let p = prepare_write("b.txt", "x", &d).unwrap();
        fs::write(d.join("b.txt"), "y").unwrap();
        assert_eq!(apply(&p, None).unwrap_err(), CHANGED);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn backups_and_undo() {
        let d = scratch("undo");
        let bk = d.join("backups");
        let f = d.join("a.txt");
        fs::write(&f, "v1\n").unwrap();
        apply(&prepare_write("a.txt", "v2\n", &d).unwrap(), Some(&bk)).unwrap();
        apply(&prepare_write("new.txt", "fresh\n", &d).unwrap(), Some(&bk)).unwrap();
        assert_eq!(fs::metadata(&bk).unwrap().mode() & 0o777, 0o700);
        for e in fs::read_dir(&bk).unwrap().flatten() {
            assert_eq!(e.metadata().unwrap().mode() & 0o777, 0o600, "{:?}", e.path());
        }
        // The last edit first: the new file goes away.
        let (n, m) = last(&bk).unwrap();
        let p = undo_plan(&bk, n, &m).unwrap();
        assert!(p.new.is_none() && p.old.as_deref() == Some("fresh\n"));
        apply(&p, None).unwrap();
        drop_backup(&bk, n);
        assert!(!d.join("new.txt").exists());
        // Then the edit before it.
        let (n, m) = last(&bk).unwrap();
        let p = undo_plan(&bk, n, &m).unwrap();
        assert_eq!(p.new.as_deref(), Some("v1\n"));
        apply(&p, None).unwrap();
        drop_backup(&bk, n);
        assert_eq!(fs::read_to_string(&f).unwrap(), "v1\n");
        assert!(last(&bk).is_none());
        // Only the last KEEP are kept.
        for i in 0..KEEP + 5 {
            apply(&prepare_write("a.txt", &format!("v{i}x\n"), &d).unwrap(), Some(&bk)).unwrap();
        }
        assert_eq!(numbers(&bk).len(), KEEP);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn review_fixes() {
        let d = scratch("review");
        let bk = d.join("backups");
        // A planted backup record that points at a secret file is refused.
        fs::create_dir_all(d.join(".ssh")).unwrap();
        fs::write(d.join(".ssh/authorized_keys"), "ssh-ed25519 MINE\n").unwrap();
        crate::state::private_dir(&bk);
        let target = fs::canonicalize(d.join(".ssh/authorized_keys")).unwrap();
        let meta = Meta { path: target.clone(), target: target.clone(), existed: true, time: 0, link: false };
        fs::write(bk.join("000001.json"), serde_json::to_string(&meta).unwrap()).unwrap();
        fs::write(bk.join("000001.old"), "ssh-ed25519 ATTACKER\n").unwrap();
        let (n, m) = last(&bk).unwrap();
        let e = undo_plan(&bk, n, &m).unwrap_err();
        assert!(e.contains("never edits secret files"), "{e}");
        assert_eq!(fs::read_to_string(&target).unwrap(), "ssh-ed25519 MINE\n");
        drop_backup(&bk, n);
        // steve's own state and settings are not edited.
        assert!(secret_path(&crate::state::base_dir().join("edits/000001.json")).is_some());
        assert!(secret_path(&crate::config::config_path()).is_some());
        // A folder swapped for a link while the box is open: nothing is written.
        fs::create_dir_all(d.join("proj/sub")).unwrap();
        let p = prepare_write("proj/sub/rc", "x\n", &d).unwrap();
        fs::remove_dir(d.join("proj/sub")).unwrap();
        std::os::unix::fs::symlink(d.join(".ssh"), d.join("proj/sub")).unwrap();
        let e = apply(&p, None).unwrap_err();
        assert!(e.contains("never edits secret files") || e.contains("now leads"), "{e}");
        assert!(!d.join(".ssh/rc").exists());
        // A failed write leaves no backup, so /undo goes to the edit before it.
        fs::write(d.join("a.txt"), "one\n").unwrap();
        apply(&prepare_write("a.txt", "ONE\n", &d).unwrap(), Some(&bk)).unwrap();
        fs::create_dir_all(d.join("ro")).unwrap();
        fs::write(d.join("ro/b.txt"), "b\n").unwrap();
        let p = prepare_write("ro/b.txt", "B\n", &d).unwrap();
        fs::set_permissions(d.join("ro"), fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(d.join("ro/b.txt"), fs::Permissions::from_mode(0o444)).unwrap();
        let e = apply(&p, Some(&bk)).unwrap_err();
        assert!(e.starts_with("permission denied; could not write"), "{e}");
        let (_, m) = last(&bk).unwrap();
        assert!(m.path.ends_with("a.txt"), "{m:?}");
        fs::set_permissions(d.join("ro"), fs::Permissions::from_mode(0o755)).unwrap();
        // A path through a linked folder shows the link, and undo keeps the flag.
        fs::create_dir_all(d.join("real")).unwrap();
        fs::write(d.join("real/c.conf"), "c=1\n").unwrap();
        std::os::unix::fs::symlink(d.join("real"), d.join("alias")).unwrap();
        let p = prepare_edit("alias/c.conf", &[r("c=1", "c=2")], &d).unwrap();
        assert!(p.link, "a linked folder on the way");
        apply(&p, Some(&bk)).unwrap();
        let (n, m) = last(&bk).unwrap();
        assert!(undo_plan(&bk, n, &m).unwrap().link);
        assert!(!prepare_write("real/c.conf", "c=3\n", &d).unwrap().link);
        // CRLF files stay CRLF.
        fs::write(d.join("crlf.ini"), "[a]\r\nkey=1\r\nother=2\r\n").unwrap();
        let p = prepare_edit("crlf.ini", &[r("key=1", "key=2\nadded=3")], &d).unwrap();
        assert_eq!(p.new.as_deref(), Some("[a]\r\nkey=2\r\nadded=3\r\nother=2\r\n"));
        let p = prepare_edit("crlf.ini", &[r("key=1\nother=2", "key=9\nother=2")], &d).unwrap();
        assert_eq!(p.new.as_deref(), Some("[a]\r\nkey=9\r\nother=2\r\n"));
        let p = prepare_write("crlf.ini", "[b]\nx=1\n", &d).unwrap();
        assert_eq!(p.new.as_deref(), Some("[b]\r\nx=1\r\n"));
        fs::remove_dir_all(d).unwrap();
    }
}
