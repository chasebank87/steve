//! What a command that has gone quiet is doing. After a stretch with no new output the
//! live box's footer says "still running · reading <dir>", found by sampling the open
//! files of the command's processes with lsof every few seconds, on a thread. When
//! that folder is in a File Provider domain (iCloud Drive, Desktop & Documents) the
//! box adds "iCloud folder, slow".

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Output quiet this long before the footer changes and sampling starts.
pub fn threshold() -> Duration {
    let s = std::env::var("STEVE_STALL_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|s| *s > 0)
        .unwrap_or(30);
    Duration::from_secs(s)
}

const EVERY: Duration = Duration::from_secs(3);

/// One open file from `lsof -F pftn`.
#[derive(Debug, Clone, PartialEq)]
pub struct Open {
    pub pid: u32,
    pub fd: String,
    pub kind: String,
    pub name: String,
}

/// Parse `lsof -Fpftn` output: a `p` line starts a process, then `f`, `t`, `n` for
/// each file.
pub fn parse_lsof(raw: &str) -> Vec<Open> {
    let mut v = vec![];
    let mut pid = 0u32;
    let mut cur: Option<Open> = None;
    for l in raw.lines() {
        let (tag, val) = match l.chars().next() {
            Some(c) => (c, &l[c.len_utf8()..]),
            None => continue,
        };
        match tag {
            'p' => {
                v.extend(cur.take());
                pid = val.parse().unwrap_or(0);
            }
            'f' => {
                v.extend(cur.take());
                cur = Some(Open {
                    pid,
                    fd: val.to_string(),
                    kind: String::new(),
                    name: String::new(),
                });
            }
            't' => {
                if let Some(o) = cur.as_mut() {
                    o.kind = val.to_string();
                }
            }
            'n' => {
                if let Some(o) = cur.as_mut() {
                    o.name = val.to_string();
                }
            }
            _ => {}
        }
    }
    v.extend(cur);
    v
}

/// The folder or file the command is busy with: the last directory it holds open
/// (lsof lists processes by pid and files by fd, so the last is the newest), else the
/// last regular file, else a working directory other than steve's own. Skips the
/// processes in `skip` (steve, lsof), /dev, pipes, sockets and program images.
pub fn pick(files: &[Open], skip: &[u32], own_cwd: &Path) -> Option<String> {
    let numeric = |o: &Open| {
        o.fd.trim_end_matches(|c: char| c.is_ascii_alphabetic())
            .parse::<u32>()
            .is_ok()
    };
    let open: Vec<&Open> = files
        .iter()
        .filter(|o| {
            !skip.contains(&o.pid) && o.name.starts_with('/') && !o.name.starts_with("/dev/")
        })
        .collect();
    for kind in ["DIR", "REG"] {
        if let Some(o) = open.iter().rev().find(|o| numeric(o) && o.kind == kind) {
            return Some(o.name.clone());
        }
    }
    open.iter()
        .rev()
        .find(|o| o.fd == "cwd" && o.kind == "DIR" && Path::new(&o.name) != own_cwd)
        .map(|o| o.name.clone())
}

/// A path for one line: `~` for the home folder, cut in the middle to `w` columns.
pub fn short_path(p: &str, home: &str, w: usize) -> String {
    let s = crate::atuin::tilde(p, home);
    mid_trunc(&s, w)
}

/// Cut in the middle with … so the text is at most `w` columns, keeping the end (the
/// folder's own name) longer than the start.
pub fn mid_trunc(s: &str, w: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    let cw = |c: char| c.width().unwrap_or(0);
    let total: usize = s.chars().map(cw).sum();
    if total <= w {
        return s.to_string();
    }
    if w == 0 {
        return String::new();
    }
    if w == 1 {
        return "…".into();
    }
    let room = w - 1;
    let tail_w = room - room / 3;
    let head_w = room - tail_w;
    let mut head = String::new();
    let mut used = 0;
    for c in s.chars() {
        if used + cw(c) > head_w {
            break;
        }
        used += cw(c);
        head.push(c);
    }
    let mut tail: Vec<char> = vec![];
    let mut used = 0;
    for c in s.chars().rev() {
        if used + cw(c) > tail_w {
            break;
        }
        used += cw(c);
        tail.push(c);
    }
    tail.reverse();
    format!("{head}…{}", tail.into_iter().collect::<String>())
}

/// The File Provider domain of a path, from the xattr on it or the nearest ancestor
/// that has one. Answers are cached per folder.
pub struct Provider {
    cache: HashMap<PathBuf, Option<String>>,
}

pub const DOMAIN_XATTR: &str = "com.apple.file-provider-domain-id";

impl Default for Provider {
    fn default() -> Self {
        Self::new()
    }
}

impl Provider {
    pub fn new() -> Provider {
        Provider {
            cache: HashMap::new(),
        }
    }

    pub fn domain(&mut self, p: &Path) -> Option<String> {
        let mut chain = vec![];
        let mut found = None;
        for a in p.ancestors() {
            if let Some(hit) = self.cache.get(a) {
                found = hit.clone();
                break;
            }
            chain.push(a.to_path_buf());
            if let Some(d) = xattr(a, DOMAIN_XATTR) {
                found = Some(d);
                break;
            }
        }
        for a in chain {
            self.cache.insert(a, found.clone());
        }
        found
    }
}

/// A short note for a cloud folder: iCloud by its domain id, else any provider.
pub fn cloud_note(domain: &str) -> &'static str {
    if domain.contains("CloudDocs") || domain.to_ascii_lowercase().contains("icloud") {
        "iCloud folder, slow"
    } else {
        "cloud folder, slow"
    }
}

#[cfg(target_os = "macos")]
pub fn xattr(p: &Path, name: &str) -> Option<String> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let path = CString::new(p.as_os_str().as_bytes()).ok()?;
    let name = CString::new(name).ok()?;
    let mut buf = vec![0u8; 512];
    // SAFETY: both strings are NUL-terminated and buf is valid for buf.len() bytes.
    let n = unsafe {
        libc::getxattr(
            path.as_ptr(),
            name.as_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    if n < 0 {
        return None;
    }
    buf.truncate(n as usize);
    Some(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(not(target_os = "macos"))]
pub fn xattr(_p: &Path, _name: &str) -> Option<String> {
    None
}

/// What the footer shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    pub path: Option<String>,
    pub cloud: Option<&'static str>,
}

/// Samples on a thread until dropped. `latest` is None until the first sample.
pub struct Sampler {
    stop: Arc<AtomicBool>,
    latest: Arc<Mutex<Option<Reading>>>,
}

impl Sampler {
    /// Start sampling the processes of the running command: `child` and the processes
    /// under it.
    pub fn start(child: u32, own_cwd: PathBuf) -> Sampler {
        let stop = Arc::new(AtomicBool::new(false));
        let latest = Arc::new(Mutex::new(None));
        let (s, l) = (stop.clone(), latest.clone());
        std::thread::spawn(move || {
            let me = std::process::id();
            let mut prov = Provider::new();
            while !s.load(Ordering::SeqCst) {
                let r = sample(me, child, &own_cwd, &mut prov);
                if s.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(mut g) = l.lock() {
                    *g = Some(r);
                }
                let mut waited = Duration::ZERO;
                while waited < EVERY && !s.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(100));
                    waited += Duration::from_millis(100);
                }
            }
        });
        Sampler { stop, latest }
    }

    pub fn latest(&self) -> Option<Reading> {
        self.latest.lock().ok().and_then(|g| g.clone())
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn sample(me: u32, child: u32, own_cwd: &Path, prov: &mut Provider) -> Reading {
    let lsof = ["/usr/sbin/lsof", "/usr/bin/lsof"]
        .into_iter()
        .find(|p| Path::new(p).exists())
        .unwrap_or("lsof");
    let mut c = std::process::Command::new(lsof);
    c.args(["-nP", "-w", "-Fpftn"]);
    // Only the command's own processes: steve's process group also holds the agent CLI
    // and steve's Atuin helpers, whose open files say nothing about the command.
    let mut pids = crate::run::descendants(child);
    pids.push(child);
    let list: Vec<String> = pids.iter().map(u32::to_string).collect();
    c.args(["-a", "-p", &list.join(",")]);
    c.stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped());
    let Ok(ch) = crate::atuin::spawn(&mut c) else {
        return Reading::default();
    };
    let lsof_pid = ch.id();
    let out = ch
        .wait_with_output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let files = parse_lsof(&out);
    let path = pick(&files, &[me, lsof_pid], own_cwd);
    let cloud = path
        .as_deref()
        .and_then(|p| prov.domain(Path::new(p)))
        .map(|d| cloud_note(&d));
    Reading { path, cloud }
}

/// "45s", "2m", "1h 5m": coarse, for "no new output for …".
pub fn coarse(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LSOF: &str = "p100\nfcwd\ntDIR\nn/Users/me/proj\nftxt\ntREG\nn/bin/zsh\nf0\ntCHR\nn/dev/ttys003\nf1\ntPIPE\nn->0x1234\n\
p200\nfcwd\ntDIR\nn/Users/me/Documents\nftxt\ntREG\nn/usr/bin/du\nf3\ntDIR\nn/Users/me/Documents\nf4\ntDIR\nn/Users/me/Documents/work/node_modules\nf5\ntREG\nn/Users/me/Documents/x.bin\nf6u\ntunix\nn->0xabc\n\
p300\nfcwd\ntDIR\nn/Users/me/proj\nf3r\ntREG\nn/Users/me/.local/share/lsof-sees-itself\n";

    #[test]
    fn parses_lsof_fields() {
        let v = parse_lsof(LSOF);
        assert_eq!(v.len(), 12);
        assert_eq!(
            v[0],
            Open { pid: 100, fd: "cwd".into(), kind: "DIR".into(), name: "/Users/me/proj".into() }
        );
        assert_eq!(v[3].kind, "PIPE");
        assert!(parse_lsof("").is_empty());
    }

    #[test]
    fn picks_newest_dir_then_file_then_cwd() {
        let v = parse_lsof(LSOF);
        let own = Path::new("/Users/me/proj");
        assert_eq!(pick(&v, &[100, 300], own).as_deref(), Some("/Users/me/Documents/work/node_modules"));
        // No open folders: the newest regular file (not a program image).
        let files: Vec<Open> = v.iter().filter(|o| !(o.kind == "DIR" && o.fd != "cwd")).cloned().collect();
        assert_eq!(pick(&files, &[100, 300], own).as_deref(), Some("/Users/me/Documents/x.bin"));
        // Only working folders: one that is not steve's own.
        let cwds: Vec<Open> = v.iter().filter(|o| o.fd == "cwd").cloned().collect();
        assert_eq!(pick(&cwds, &[300], own).as_deref(), Some("/Users/me/Documents"));
        let mine: Vec<Open> = v.iter().filter(|o| o.pid != 200).cloned().collect();
        assert_eq!(pick(&mine, &[300], own), None, "nothing useful: steve's cwd, /dev, pipes");
    }

    #[test]
    fn short_paths() {
        assert_eq!(short_path("/Users/me/Documents", "/Users/me", 40), "~/Documents");
        let p = "/Users/me/Documents/projects/very/deep/folder/node_modules";
        let s = short_path(p, "/Users/me", 30);
        assert_eq!(unicode_width::UnicodeWidthStr::width(s.as_str()), 30);
        assert!(s.starts_with("~/Doc") && s.ends_with("node_modules") && s.contains('…'), "{s}");
        assert_eq!(mid_trunc("abc", 3), "abc");
        assert_eq!(mid_trunc("abcdef", 1), "…");
        assert_eq!(mid_trunc("abcdef", 0), "");
        let w = mid_trunc("日本語のフォルダ/とても長い名前", 11);
        assert!(unicode_width::UnicodeWidthStr::width(w.as_str()) <= 11, "{w}");
    }

    #[test]
    fn coarse_times() {
        assert_eq!(coarse(45), "45s");
        assert_eq!(coarse(130), "2m");
        assert_eq!(coarse(3900), "1h 5m");
    }

    #[test]
    fn cloud_names() {
        assert_eq!(cloud_note("com.apple.CloudDocs.iCloudDriveFileProvider/ABC"), "iCloud folder, slow");
        assert_eq!(cloud_note("com.getdropbox.dropbox.fileprovider/x"), "cloud folder, slow");
    }

    #[test]
    fn icloud_xattr_on_an_ancestor() {
        // A lease folder (TMPDIR in the test run), never /tmp itself.
        let base = std::env::temp_dir().join(format!("steve-xattr-{}", std::process::id()));
        let sync = base.join("synced");
        let deep = sync.join("a/b");
        let plain = base.join("plain");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir_all(&plain).unwrap();
        let st = std::process::Command::new("/usr/bin/xattr")
            .args(["-w", DOMAIN_XATTR, "com.apple.CloudDocs.iCloudDriveFileProvider/TEST"])
            .arg(&sync)
            .status();
        if !st.map(|s| s.success()).unwrap_or(false) {
            eprintln!("xattr not settable here; skipping");
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        let mut p = Provider::new();
        let d = p.domain(&deep).expect("found on an ancestor");
        assert_eq!(cloud_note(&d), "iCloud folder, slow");
        assert!(p.cache.contains_key(&sync.join("a")), "ancestors are cached");
        assert_eq!(p.domain(&plain), None);
        // Cached: removing the xattr does not change the answer for the same folder.
        let _ = std::process::Command::new("/usr/bin/xattr").args(["-d", DOMAIN_XATTR]).arg(&sync).status();
        assert!(p.domain(&deep).is_some());
        assert!(Provider::new().domain(&deep).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }
}
