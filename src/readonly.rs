//! Decides whether a command the agent wants to run is safe to run without asking.
//! Conservative: anything it does not understand needs approval, and it never
//! auto-runs a write or a delete. A port of readonly.ts.

use regex::Regex;
use std::sync::LazyLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    Ask(String),
}

impl Verdict {
    pub fn ok(&self) -> bool {
        matches!(self, Verdict::Ok)
    }
}

fn no(reason: impl Into<String>) -> Verdict {
    Verdict::Ask(reason.into())
}

/// Redirections allowed as whole words: they only discard or merge output.
const SAFE_REDIRECTS: [&str; 5] = [
    "2>/dev/null",
    ">/dev/null",
    "1>/dev/null",
    "&>/dev/null",
    "2>&1",
];

fn safe_redirect(w: &str) -> bool {
    SAFE_REDIRECTS.contains(&w)
}

/// Dotfiles and dot-folders under home that hold credentials. The classifier asks
/// before a command reads them, and claude's and cursor's own Read tools are denied
/// them (agent::claude::secret_reads() is built from this list).
pub const SECRET_DOTFILES: &[&str] = &[
    "env", "ssh", "aws", "gnupg", "netrc", "npmrc", "pypirc", "docker", "kube", "azure", "pgpass",
    "my.cnf", "git-credentials",
];

/// Shell history files: they hold whatever the user once typed, secrets included.
/// The agent reads history through history_search, which hides them.
pub const HISTORY_FILES: &[&str] = &[".zsh_history", ".bash_history", ".histfile", ".local/share/atuin"];

/// Other places under home that hold logins: credential folders, and the agent CLIs'
/// own login files (codex, pi, gemini, claude). Relative to home.
pub const SECRET_PLACES: &[&str] = &[
    ".config/gh",
    ".config/hub",
    ".config/gcloud",
    ".config/atuin",
    ".config/op",
    ".codex/auth.json",
    ".pi/agent/auth.json",
    ".gemini",
    ".claude.json",
    ".claude/.credentials.json",
    "Library/Keychains",
    "Library/Cookies",
];

/// File names that hold credentials wherever they are, with or without the leading
/// dot (a dotfiles folder keeps `netrc` behind a ~/.netrc link).
pub const SECRET_NAMES: &[&str] = &[
    "netrc",
    "npmrc",
    "pypirc",
    "pgpass",
    "git-credentials",
    "my.cnf",
    "auth.json",
    "oauth_creds.json",
];

/// The home folder as given and with its links followed, lower case, no trailing /.
fn homes() -> Vec<String> {
    let h = home_dir();
    if h.is_empty() {
        return vec![];
    }
    let mut v = vec![h.to_lowercase()];
    if let Ok(c) = std::fs::canonicalize(&h) {
        let c = c.to_string_lossy().trim_end_matches('/').to_lowercase();
        if c != v[0] {
            v.push(c);
        }
    }
    v
}

/// Why an absolute path is a secret file or folder (credentials, keys, logins, shell
/// history), or None. Judged on the path's text only; see `path_secret` for links.
/// The one list behind the classifier, claude's and cursor's Read deny list and the
/// files steve never edits.
pub fn secret_place(path: &str) -> Option<&'static str> {
    let s = path.to_lowercase();
    let mut rel = s.as_str();
    for h in homes() {
        if let Some(r) = s.strip_prefix(&format!("{h}/")) {
            rel = r;
            break;
        }
        if s == h {
            rel = "";
            break;
        }
    }
    let rel = rel.to_string();
    let parts: Vec<&str> = s.split('/').filter(|x| !x.is_empty()).collect();
    let name = parts.last().copied().unwrap_or("");
    for part in &parts {
        if part.starts_with(".env") {
            return Some("an .env file (credentials)");
        }
        if let Some(d) = part.strip_prefix('.')
            && SECRET_DOTFILES.contains(&d)
        {
            return Some("a credentials file or folder");
        }
    }
    let under = |p: &str| {
        let p = p.to_lowercase();
        rel == p || rel.starts_with(&format!("{p}/"))
    };
    if HISTORY_FILES.iter().any(|h| under(h)) || name.ends_with("_history") || name == ".histfile" {
        return Some("shell history");
    }
    if name == "history.db" && parts.iter().any(|p| p.contains("atuin")) {
        return Some("shell history");
    }
    if SECRET_PLACES.iter().any(|p| under(p)) {
        return Some("a login or credentials file");
    }
    let bare = name.strip_prefix('.').unwrap_or(name);
    if SECRET_NAMES.contains(&bare) || name.starts_with("oauth_creds") {
        return Some("a credentials file");
    }
    if name == "hosts.yml" && parts.len() >= 2 && parts[parts.len() - 2] == "gh" {
        return Some("a login file");
    }
    for ext in [".pem", ".key", ".p12", ".pfx"] {
        if name.ends_with(ext) {
            return Some("a key or certificate");
        }
    }
    for k in ["id_rsa", "id_ed25519", "id_ecdsa", "id_dsa"] {
        if name.starts_with(k) {
            return Some("an SSH key");
        }
    }
    if name.contains("credentials") || name.contains("kubeconfig") {
        return Some("a credentials file");
    }
    None
}

/// An absolute path with every link on the way followed (a new file: its folder's).
pub fn real_path(p: &str) -> Option<String> {
    let path = std::path::Path::new(p);
    match std::fs::canonicalize(path) {
        Ok(c) => Some(c.to_string_lossy().into_owned()),
        Err(_) => {
            let dir = std::fs::canonicalize(path.parent()?).ok()?;
            Some(dir.join(path.file_name()?).to_string_lossy().into_owned())
        }
    }
}

/// A secret place by its text or by where its links lead.
pub fn path_secret(p: &str) -> bool {
    secret_place(p).is_some() || real_path(p).is_some_and(|r| secret_place(&r).is_some())
}

/// Every path an absolute glob matches, the way zsh expands it (hidden names only
/// when the pattern part starts with a dot). Err: why it cannot be checked, or that
/// a `**` covers credentials.
fn expand_glob(pat: &str, cap: usize) -> Result<Vec<String>, &'static str> {
    let mut cur: Vec<String> = vec![String::new()];
    for part in pat.split('/').filter(|x| !x.is_empty()) {
        let mut next = vec![];
        if !GLOB.is_match(part) {
            for c in &cur {
                next.push(format!("{c}/{part}"));
            }
        } else if part.contains("**") {
            // Recursive: every folder below, checked by walking.
            for c in &cur {
                let base = if c.is_empty() { "/".to_string() } else { c.clone() };
                if secret_inside(&base, false) {
                    return Err("may read secrets");
                }
                next.push(c.clone());
            }
        } else {
            let re = glob_re(part).ok_or("a glob steve cannot check")?;
            for c in &cur {
                let base = if c.is_empty() { "/".to_string() } else { c.clone() };
                let Ok(rd) = std::fs::read_dir(&base) else { continue };
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().into_owned();
                    if n.starts_with('.') && !part.starts_with('.') {
                        continue;
                    }
                    if re.is_match(&n) {
                        next.push(format!("{c}/{n}"));
                        if next.len() > cap {
                            return Err("glob matches too many files to check");
                        }
                    }
                }
            }
        }
        cur = next;
    }
    Ok(cur)
}

/// A zsh glob part (*, ? and [...]) as an anchored regex.
fn glob_re(part: &str) -> Option<Regex> {
    let mut r = String::from("^");
    let cs: Vec<char> = part.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        match cs[i] {
            '*' => r.push_str(".*"),
            '?' => r.push('.'),
            '[' => {
                let end = cs[i + 1..].iter().position(|c| *c == ']').map(|p| p + i + 1);
                match end {
                    Some(e) if e > i + 1 => {
                        let mut body: String = cs[i + 1..e].iter().collect();
                        if let Some(b) = body.strip_prefix('!') {
                            body = format!("^{b}");
                        }
                        r.push('[');
                        r.push_str(&body.replace('\\', "\\\\").replace('[', "\\["));
                        r.push(']');
                        i = e;
                    }
                    _ => r.push_str("\\["),
                }
            }
            c => r.push_str(&regex::escape(&c.to_string())),
        }
        i += 1;
    }
    r.push('$');
    Regex::new(&r).ok()
}

/// Folders a recursive search skips over in `secret_inside` (no credentials there,
/// and they can be huge).
const SKIP_DIRS: &[&str] = &[".git", "node_modules", "target", ".build", "DerivedData"];

/// A folder holds secrets somewhere below it: one of the home folder's secret places,
/// or a file a bounded walk finds (links are judged by where they lead). Over the
/// bound, it does not know and says no.
pub fn secret_inside(dir: &str, skip_hidden: bool) -> bool {
    let Some(real) = real_path(dir) else { return false };
    let real_l = real.trim_end_matches('/').to_lowercase();
    let pre = format!("{real_l}/");
    let h = home_dir();
    if !h.is_empty() {
        let places = SECRET_DOTFILES
            .iter()
            .map(|d| format!(".{d}"))
            .chain(SECRET_PLACES.iter().map(|s| s.to_string()))
            .chain(HISTORY_FILES.iter().map(|s| s.to_string()));
        for p in places {
            let full = format!("{h}/{p}");
            if !std::path::Path::new(&full).exists() {
                continue;
            }
            let fr = real_path(&full).unwrap_or(full).to_lowercase();
            if fr.starts_with(&pre) || fr == real_l {
                return true;
            }
        }
    }
    let mut stack = vec![(std::path::PathBuf::from(&real), 0usize)];
    let mut seen = 0usize;
    while let Some((d, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            seen += 1;
            if seen > 3000 {
                return false;
            }
            let n = e.file_name().to_string_lossy().into_owned();
            if skip_hidden && n.starts_with('.') {
                continue;
            }
            let p = e.path();
            let ps = p.to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                if path_secret(&ps) {
                    return true;
                }
                continue;
            }
            if secret_place(&ps).is_some() {
                return true;
            }
            if ft.is_dir() && depth < 8 && !SKIP_DIRS.contains(&n.as_str()) {
                stack.push((p, depth + 1));
            }
        }
    }
    false
}

/// A word that may reach secrets needs approval when the command reads file contents.
static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    let dots = SECRET_DOTFILES
        .iter()
        .map(|d| regex::escape(d))
        .collect::<Vec<_>>()
        .join("|");
    Regex::new(
        &[
            format!(r"\.({dots})").as_str(),
            r"_history\b|\.histfile|atuin/history\.db|history\.db",
            r"\.(pem|key|p12|pfx)\b",
            r"id_(rsa|ed25519|ecdsa|dsa)",
            r"\.config/(gh|hub|gcloud|op)\b",
            r"\.(codex|pi/agent)(/auth\.json|/?$)|\.gemini\b|\.claude(\.json|/\.credentials)",
            r"(^|/)\.?(netrc|npmrc|pypirc|pgpass|git-credentials)$",
            r"\bauth\.json\b|oauth_creds",
            r"atuin/(key|session)",
            "kubeconfig",
            "cookies",
            "login data",
            "keychain",
            "credential",
            "token",
            "secret",
            "passw",
            r"api[_-]?key",
            "bearer",
            "authorization",
            r"private[ _-]?key",
            r"BEGIN[ A-Z]*PRIVATE",
        ]
        .join("|")
        .replacen("", "(?i)", 1),
    )
    .unwrap()
});

/// Control characters, and invisible or direction-changing ones that could make the
/// command shown to the user differ from the one that runs.
pub static HIDDEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\x00-\x08\x0b-\x1f\x7f-\x9f\u{00ad}\u{200b}-\u{200f}\u{2028}-\u{202e}\u{2060}-\u{2064}\u{2066}-\u{2069}\u{feff}\u{034f}\u{061c}\u{115f}\u{1160}\u{17b4}\u{17b5}\u{180b}-\u{180f}\u{3164}\u{fe00}-\u{fe0f}\u{ffa0}\u{e0000}-\u{e007f}\u{e0100}-\u{e01ef}\u{00a0}\u{2000}-\u{200a}\u{202f}\u{205f}\u{3000}]").unwrap()
});

struct Tok {
    text: String,
    op: bool,
}

fn home_env() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "~".into())
}

fn home_dir() -> String {
    std::env::var("HOME")
        .unwrap_or_default()
        .trim_end_matches('/')
        .to_string()
}

/// Length in chars of a `$HOME` / `${HOME}` at the start of `s`, if any.
fn home_len(s: &[char]) -> Option<usize> {
    let st: String = s.iter().take(7).collect();
    if st.starts_with("${HOME}") {
        return Some(7);
    }
    if st.starts_with("$HOME") {
        let next = s.get(5);
        if next.is_none_or(|c| !(c.is_ascii_alphanumeric() || *c == '_')) {
            return Some(5);
        }
    }
    None
}

static BRACE_LIST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^\{[^\s{}()$`'"\\;|&<>]*\}"#).unwrap());

/// Split a command line into words and the operators | || && ;.
/// Returns a reason string for syntax it refuses to judge.
#[allow(unused_assignments)] // the push! macro resets state that the last use never reads
fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let s: Vec<char> = src.chars().collect();
    let mut out: Vec<Tok> = Vec::new();
    let mut cur = String::new();
    let mut raw = String::new();
    let mut has = false;
    let mut i = 0;
    macro_rules! push {
        () => {{
            if has {
                out.push(Tok {
                    text: std::mem::take(&mut cur),
                    op: false,
                });
            }
            cur.clear();
            raw.clear();
            has = false;
        }};
    }
    let rest = |i: usize| -> String { s[i..].iter().collect() };
    while i < s.len() {
        let c = s[i];
        if c == '\n' || c == '\r' {
            return Err("more than one line".into());
        }
        if c == ' ' || c == '\t' {
            push!();
            i += 1;
            continue;
        }
        if c == '\\' {
            if i + 1 >= s.len() {
                return Err("trailing backslash".into());
            }
            if s[i + 1] == '\n' {
                return Err("line continuation".into());
            }
            cur.push(s[i + 1]);
            raw.push(c);
            raw.push(s[i + 1]);
            has = true;
            i += 2;
            continue;
        }
        if c == '\'' {
            let Some(off) = s[i + 1..].iter().position(|&x| x == '\'') else {
                return Err("unclosed quote".into());
            };
            let end = i + 1 + off;
            cur.extend(&s[i + 1..end]);
            raw.push('\'');
            has = true;
            i = end + 1;
            continue;
        }
        if c == '"' {
            let mut j = i + 1;
            loop {
                if j >= s.len() {
                    return Err("unclosed quote".into());
                }
                let d = s[j];
                if d == '"' {
                    break;
                }
                if d == '`' {
                    return Err("backticks".into());
                }
                if d == '$' {
                    let Some(h) = home_len(&s[j..]) else {
                        return Err("$ expansion".into());
                    };
                    cur.push_str(&home_env());
                    j += h;
                    continue;
                }
                if d == '\\' && j + 1 < s.len() {
                    cur.push(s[j + 1]);
                    j += 2;
                    continue;
                }
                if d == '\n' {
                    return Err("more than one line".into());
                }
                cur.push(d);
                j += 1;
            }
            raw.push('"');
            has = true;
            i = j + 1;
            continue;
        }
        if c == '`' {
            return Err("backticks".into());
        }
        if c == '$' {
            let Some(h) = home_len(&s[i..]) else {
                return Err("$ expansion".into());
            };
            cur.push_str(&home_env());
            raw.extend(&s[i..i + h]);
            has = true;
            i += h;
            continue;
        }
        if c == '{' {
            // A bare {} word (find -exec … {} +) is literal in zsh.
            if s.get(i + 1) == Some(&'}')
                && !has
                && s.get(i + 2).is_none_or(|x| x.is_whitespace() || ";|&".contains(*x))
            {
                cur.push_str("{}");
                raw.push_str("{}");
                has = true;
                i += 2;
                continue;
            }
            // A plain {a,b} list is allowed; classify() checks every expansion.
            let r = rest(i);
            let Some(m) = BRACE_LIST.find(&r) else {
                return Err("subshell, group or glob qualifier".into());
            };
            let m = m.as_str();
            if !m.contains(',') || m.contains("..") {
                return Err("subshell, group or glob qualifier".into());
            }
            cur.push_str(m);
            raw.push_str(m);
            has = true;
            i += m.chars().count();
            continue;
        }
        if "()}".contains(c) {
            return Err("subshell, group or glob qualifier".into());
        }
        if c == '<' || c == '>' || (c == '&' && s.get(i + 1) != Some(&'&')) {
            // Only a whole-word redirect from SAFE_REDIRECTS is allowed.
            let tail: String = s[i..]
                .iter()
                .take_while(|x| !x.is_whitespace() && **x != ';' && **x != '|')
                .collect();
            let word = format!("{raw}{tail}");
            if !safe_redirect(&word) {
                return Err(if c == '&' && !tail.contains('>') {
                    "background job"
                } else {
                    "redirection"
                }
                .into());
            }
            cur = word;
            has = true;
            i += tail.chars().count();
            push!();
            continue;
        }
        if c == '|' || c == '&' || c == ';' {
            let two: String = s[i..(i + 2).min(s.len())].iter().collect();
            if two == "||" || two == "&&" {
                push!();
                out.push(Tok {
                    text: two,
                    op: true,
                });
                i += 2;
                continue;
            }
            if two == "|&" || two == ";;" || two == ";&" || two == ";|" {
                return Err(two);
            }
            push!();
            out.push(Tok {
                text: c.to_string(),
                op: true,
            });
            i += 1;
            continue;
        }
        cur.push(c);
        raw.push(c);
        has = true;
        i += 1;
    }
    push!();
    Ok(out)
}

const COMMANDS: &[&str] = &[
    "ls",
    "du",
    "df",
    "stat",
    "file",
    "wc",
    "head",
    "tail",
    "cat",
    "grep",
    "egrep",
    "fgrep",
    "rg",
    "mdls",
    "mdfind",
    "sw_vers",
    "uname",
    "which",
    "whereis",
    "echo",
    "printf",
    "cut",
    "tr",
    "basename",
    "dirname",
    "realpath",
    "readlink",
    "id",
    "whoami",
    "groups",
    "pwd",
    "true",
    "false",
    "ps",
    "pgrep",
    "lsof",
    "vm_stat",
    "sort",
    "uniq",
    "nl",
    "column",
    "jq",
    "md5",
    "shasum",
    "cksum",
    "strings",
    "uptime",
    "w",
    "who",
    "last",
    "test",
    "[",
    "type",
    "otool",
    "ioreg",
    "kextstat",
    "system_profiler",
    "netstat",
    "arch",
    "locale",
    "comm",
    "diff",
    "cd",
    "cmp",
    "fold",
    "rev",
    "seq",
    "getconf",
    "sysctl",
    "tree",
    "fd",
    "find",
    "date",
    "hostname",
    "ifconfig",
    "mount",
    "pmset",
    "scutil",
    "networksetup",
    "csrutil",
    "diskutil",
    "tmutil",
    "brew",
    "defaults",
    "launchctl",
    "command",
    "xattr",
    "codesign",
    "pkgutil",
    "mdutil",
    "log",
    "git",
    "zprint",
    "atuin",
];

/// Commands that only print names, sizes or metadata, never file contents. The
/// secret and hidden-file checks do not apply to them.
const METADATA: &[&str] = &[
    "ls", "du", "df", "stat", "find", "fd", "tree", "wc", "mdls", "mdfind", "file", "basename",
    "dirname", "realpath", "readlink", "test", "[", "cd", "pwd", "echo", "printf",
];

const BIN_DIRS: &[&str] = &[
    "/bin/",
    "/usr/bin/",
    "/usr/sbin/",
    "/sbin/",
    "/opt/homebrew/bin/",
];

fn operands(a: &[String]) -> Vec<&String> {
    a.iter().filter(|x| !x.starts_with('-')).collect()
}
fn any(a: &[String], re: &Regex) -> bool {
    a.iter().any(|x| re.is_match(x))
}
fn dashes(a: &[String]) -> Vec<&String> {
    a.iter().filter(|x| x.starts_with('-')).collect()
}
fn re(s: &str) -> Regex {
    Regex::new(s).unwrap()
}

/// Check options against an exact allowlist. getopt_long accepts any unique prefix
/// of a long option (--out for --output), so long options must match in full.
fn only(a: &[String], flags: &str, with_arg: &str, long: &[&str]) -> Option<String> {
    let mut k = 0;
    while k < a.len() {
        let w = &a[k];
        if w == "--" {
            return None;
        }
        if let Some(body) = w.strip_prefix("--") {
            let (n, v) = match body.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (body, None),
            };
            if long.contains(&n) {
                if v.is_some() {
                    return Some(format!("option {w}"));
                }
                k += 1;
                continue;
            }
            if long.contains(&format!("{n}=").as_str()) {
                if v.is_none() {
                    k += 1;
                }
                k += 1;
                continue;
            }
            return Some(format!("option {w}"));
        }
        if !w.starts_with('-') || w == "-" {
            k += 1;
            continue;
        }
        let cs: Vec<char> = w.chars().collect();
        let mut j = 1;
        while j < cs.len() {
            if flags.contains(cs[j]) {
                j += 1;
                continue;
            }
            if with_arg.contains(cs[j]) {
                if j == cs.len() - 1 {
                    k += 1;
                }
                break;
            }
            return Some(format!("option -{}", cs[j]));
        }
        k += 1;
    }
    None
}

/// Resolve `w` against `dir` like node's path.resolve: absolute wins, then normalize.
fn resolve(dir: &str, w: &str) -> String {
    let joined = if w.starts_with('/') {
        w.to_string()
    } else {
        format!("{dir}/{w}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for p in joined.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            x => parts.push(x),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Where a word points, from each directory the command may be in (a cd can fail).
fn at(dirs: &[String], w: &str) -> Vec<String> {
    let h = home_dir();
    let hd = if h.is_empty() { "~".to_string() } else { h };
    let w = if w == "~" || w.starts_with("~/") {
        format!("{hd}{}", &w[1..])
    } else {
        w.to_string()
    };
    dirs.iter().map(|d| resolve(d, &w)).collect()
}

/// True when a recursive search from this word would cover the home folder.
fn covers_home(w: &str, dirs: &[String]) -> bool {
    let home = home_dir();
    if home.is_empty() {
        return true;
    }
    at(dirs, w).iter().any(|p| {
        let pre = if p.ends_with('/') {
            p.clone()
        } else {
            format!("{p}/")
        };
        *p == home || home.starts_with(&pre)
    })
}

/// grep takes unique prefixes of long options, so --rec means --recursive.
fn is_long(w: &str, names: &[&str]) -> bool {
    let Some(body) = w.strip_prefix("--") else {
        return false;
    };
    let n = body.split('=').next().unwrap_or("");
    n.chars().count() > 1 && names.iter().any(|x| x.starts_with(n))
}

static RG_PRE: LazyLock<Regex> = LazyLock::new(|| re(r"^--pre(-glob)?(=|$)"));
static RG_HIDDEN: LazyLock<Regex> = LazyLock::new(|| re(r"^--(hidden|no-ignore)|^-[a-zA-Z]*[u.]"));
static RECURSIVE: LazyLock<Regex> = LazyLock::new(|| re(r"^-[a-zA-Z]*[rR]|recurse"));

fn search(name: &str, a: &[String], dirs: &[String]) -> Option<String> {
    if name == "rg" && any(a, &RG_PRE) {
        return Some("rg --pre runs a program".into());
    }
    if name == "rg" && any(a, &RG_HIDDEN) {
        return Some("rg over hidden or ignored files".into());
    }
    let recursive = name == "rg"
        || any(a, &RECURSIVE)
        || a.iter()
            .any(|w| is_long(w, &["recursive", "dereference-recursive", "directories"]));
    if !recursive {
        return None;
    }
    // Paths and the pattern cannot be told apart, so test every operand.
    let ops = operands(a);
    if ops.iter().any(|w| covers_home(w, dirs)) || (ops.len() <= 1 && covers_home(".", dirs)) {
        return Some("recursive search over the home folder".into());
    }
    // A folder it searches holds credentials (rg skips hidden files by default).
    let mut places: Vec<String> = ops.iter().flat_map(|w| at(dirs, w)).collect();
    if ops.len() <= 1 {
        places.extend(at(dirs, "."));
    }
    if places
        .iter()
        .any(|p| std::path::Path::new(p).is_dir() && secret_inside(p, name == "rg"))
    {
        return Some("recursive search over a folder that holds credentials".into());
    }
    None
}

macro_rules! rx {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| re($pat));
    };
}
rx!(
    FIND_ACTION,
    r"^-(delete|exec|execdir|ok|okdir|fprint|fprint0|fprintf|fls)$"
);
rx!(FD_EXEC, r"^(--exec|--exec-batch)(=|$)|^-[a-zA-Z]*[xX]");
rx!(FILE_C, r"^-[a-zA-Z]*C|^--c");
rx!(TREE_O, r"^-o|^--o");
rx!(TAIL_F, r"^-[a-zA-Z]*[fF]");
rx!(PS_E, r"^-?[a-zA-Z]*[eE]");
rx!(JQ_ENV, r"\benv\b|\$ENV");
rx!(IFACE, r"^[a-z]+\d+$");
rx!(IFC_AL, r"^-[al]$");
rx!(SYSCTL_W, r"^-[a-zA-Z]*w|=");
rx!(SCUTIL, r"^--(dns|proxy|nwi|get)$");
rx!(NETSETUP, r"(?i)^-(list|get|show)");
rx!(DISKUTIL, r"^(list|info|activity)$");
rx!(APFS, r"^(list|listSnapshots|listVolumeGroups)$");
rx!(
    TMUTIL,
    r"^(listlocalsnapshots|listlocalsnapshotdates|listbackups|destinationinfo|status|currentphase|latestbackup|machinedirectory|isexcluded|version|uniquesize|compare)$"
);
rx!(
    BREW_GLOBAL,
    r"^--(cache|prefix|cellar|repository|repo|version|env)$"
);
rx!(
    BREW_RO,
    r"^(list|ls|info|abv|--cache|--prefix|--cellar|--repository|--repo|--version|--env|config|deps|uses|leaves|outdated|search|desc|doctor|missing|tap-info)$"
);
rx!(BREW_CLEAN, r"^(cleanup|autoremove)$");
rx!(DRY, r"^(-n|--dry-run)$");
rx!(DEFAULTS, r"^(read|read-type|domains|find)$");
rx!(COMMAND_V, r"^-[vV]$");
rx!(XATTR_W, r"[wdcr]");
rx!(
    CODESIGN_OK,
    r"^-[dv]+$|^--(display|verify|deep|strict(=.*)?|verbose(=\d+)?)$|^-r-$"
);
rx!(CODESIGN_MODE, r"^-[dv]+$|^--(display|verify)$");
rx!(
    PKG_VERBS,
    r"^--(pkgs|pkg-info|files|pkg-info-plist|file-info|file-info-plist|groups|group-pkgs|pkg-groups|packages|pkgs-plist|payload-files|check-signature|export-plist)(=.*)?$"
);
rx!(PKG_MODS, r"^--(volume|only-files|only-dirs|regexp)$");
rx!(GIT_SIG, r"%G");

/// Per-command rules. A reason to ask, or None when the call is read-only.
fn check(name: &str, a: &[String], dirs: &[String]) -> Option<String> {
    let sub = a.first().map(String::as_str).unwrap_or("");
    let s = |x: &str| Some(x.to_string());
    match name {
        "find" => any(a, &FIND_ACTION).then(|| "find with an action".into()),
        "fd" => any(a, &FD_EXEC).then(|| "fd --exec".into()),
        "rg" | "grep" | "egrep" | "fgrep" => search(name, a, dirs),
        // Not -o/--output (writes a file) or --compress-program (runs one).
        "sort" => only(
            a,
            "bcdfghiMmnRrsuVz",
            "ktST",
            &[
                "numeric-sort",
                "human-numeric-sort",
                "general-numeric-sort",
                "month-sort",
                "version-sort",
                "random-sort",
                "reverse",
                "unique",
                "ignore-case",
                "ignore-leading-blanks",
                "dictionary-order",
                "ignore-nonprinting",
                "stable",
                "check",
                "merge",
                "zero-terminated",
                "key=",
                "field-separator=",
                "buffer-size=",
                "temporary-directory=",
            ],
        ),
        "arch" => (!a.is_empty()).then(|| "arch runs another command".into()),
        "file" => any(a, &FILE_C).then(|| "file -C writes a file".into()),
        "uniq" => (operands(a).len() > 1).then(|| "uniq with an output file".into()),
        "tree" => any(a, &TREE_O).then(|| "tree -o writes a file".into()),
        "tail" => any(a, &TAIL_F).then(|| "tail -f does not end".into()),
        "ps" => any(a, &PS_E).then(|| "ps can print environments".into()),
        "jq" => any(a, &JQ_ENV).then(|| "jq can print the environment".into()),
        "date" => (operands(a).iter().any(|x| !x.starts_with('+')) && !a.iter().any(|x| x == "-j"))
            .then(|| "date can set the clock".into()),
        "hostname" | "mount" => (!a.is_empty()).then(|| format!("{name} with arguments")),
        "ifconfig" => {
            if a.is_empty() || (a.len() == 1 && (IFC_AL.is_match(sub) || IFACE.is_match(sub))) {
                None
            } else {
                s("ifconfig with options")
            }
        }
        "sysctl" => any(a, &SYSCTL_W).then(|| "sysctl write".into()),
        // For these, a later option can do the writing, so every option is checked.
        "pmset" => {
            if sub == "-g" && dashes(a).len() == 1 {
                None
            } else {
                s("pmset changes settings")
            }
        }
        "scutil" => {
            let d = dashes(a);
            let max = if sub == "--get" { 1 } else { 0 };
            if d.len() == 1 && SCUTIL.is_match(sub) && operands(a).len() <= max {
                None
            } else {
                s("scutil")
            }
        }
        "networksetup" => {
            if dashes(a).len() == 1 && NETSETUP.is_match(sub) {
                None
            } else {
                s("networksetup")
            }
        }
        "csrutil" => (sub != "status").then(|| "csrutil".into()),
        "diskutil" => {
            if DISKUTIL.is_match(sub) {
                return None;
            }
            if sub == "apfs" && APFS.is_match(a.get(1).map(String::as_str).unwrap_or("")) {
                return None;
            }
            Some(format!("diskutil {} is not on the read-only list", word(sub)))
        }
        "tmutil" => (!TMUTIL.is_match(sub)).then(|| format!("tmutil {} is not on the read-only list", word(sub))),
        "brew" => {
            let verb = a
                .iter()
                .find(|x| !x.starts_with('-') || BREW_GLOBAL.is_match(x));
            let Some(verb) = verb else {
                return if a.is_empty() { None } else { s("brew") };
            };
            if BREW_RO.is_match(verb) {
                return None;
            }
            if BREW_CLEAN.is_match(verb) && any(a, &DRY) {
                return None;
            }
            if verb == "services" {
                // brew services [list|info …]; start, stop, restart, run, kill and
                // cleanup change services.
                let rest: Vec<&String> = a.iter().skip_while(|x| *x != "services").skip(1).filter(|x| !x.starts_with('-')).collect();
                if rest.first().is_none_or(|x| *x == "list" || *x == "info") {
                    return None;
                }
                return Some(format!("brew services {} changes services", word(rest[0])));
            }
            Some(format!("brew {} is not on the read-only list", word(verb)))
        }
        "defaults" => {
            let v = if sub == "-currentHost" {
                a.get(1).map(String::as_str).unwrap_or("")
            } else {
                sub
            };
            (!DEFAULTS.is_match(v)).then(|| "defaults write".into())
        }
        "launchctl" => (sub != "list").then(|| format!("launchctl {} is not on the read-only list", word(sub))),
        "command" => (!COMMAND_V.is_match(sub)).then(|| "command runs another command".into()),
        "xattr" => a
            .iter()
            .any(|x| x.starts_with('-') && XATTR_W.is_match(&x[1..]))
            .then(|| "xattr changes attributes".into()),
        "codesign" => {
            // Only display and verify. -r takes a file to write unless it is "-".
            if let Some(bad) = a
                .iter()
                .find(|x| x.starts_with('-') && !CODESIGN_OK.is_match(x))
            {
                return Some(format!("codesign {bad}"));
            }
            (!any(a, &CODESIGN_MODE)).then(|| "codesign".into())
        }
        "pkgutil" => {
            let d = dashes(a);
            let verbs: Vec<&&String> = d.iter().filter(|x| PKG_VERBS.is_match(x)).collect();
            let rest = d
                .iter()
                .filter(|x| !verbs.contains(x) && !PKG_MODS.is_match(x))
                .count();
            if verbs.len() == 1 && rest == 0 {
                None
            } else {
                s("pkgutil changes receipts")
            }
        }
        "mdutil" => {
            if dashes(a).iter().all(|x| *x == "-s") && sub == "-s" {
                None
            } else {
                s("mdutil changes indexing")
            }
        }
        // steve disables zsh's `log` builtin (run::PRELUDE), so this is /usr/bin/log.
        "log" if sub != "show" => Some(format!("log {} is not on the read-only list", word(sub))),
        "log" => {
            let bounded = a
                .iter()
                .any(|x| ["--last", "--start"].contains(&x.split('=').next().unwrap_or("")));
            (!bounded).then(|| "log show without --last reads the whole log".into())
        }
        "git" => git(a),
        "atuin" => atuin(a),
        _ => None,
    }
}

/// A word for a reason line: at most 24 characters.
fn word(w: &str) -> String {
    if w.is_empty() {
        return "with no command".into();
    }
    let t: String = w.chars().take(24).collect();
    if t.len() < w.len() { format!("{t}…") } else { t }
}

/// `<tool> --help` and, for tools with subcommands, `<tool> <sub> --help` or `-h`:
/// they only print usage. For other tools -h means something else (ls -h, du -h).
fn help_only(name: &str, a: &[String]) -> bool {
    match a {
        [h] if h == "--help" => true,
        [sub, h] if SUBCOMMAND_TOOLS.contains(&name)
            && (h == "--help" || h == "-h")
            && !sub.starts_with('-') =>
        {
            true
        }
        [h] if h == "-h" && SUBCOMMAND_TOOLS.contains(&name) => true,
        _ => false,
    }
}

/// Tools whose `<sub> --help` prints that subcommand's usage and does nothing else.
const SUBCOMMAND_TOOLS: &[&str] = &["git", "brew", "atuin"];

static ATUIN_WRITE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(--delete|--delete-it-all|--interactive|--keymap-mode)(=|$)|^-[a-zA-Z]*i"));

/// Atuin: stats and the history listing commands only print. `atuin search` prints
/// the history unmasked, so it asks: history_search shows the same with secrets hidden.
fn atuin(a: &[String]) -> Option<String> {
    let sub = a.first().map(String::as_str).unwrap_or("");
    match sub {
        "--version" | "-V" if a.len() == 1 => None,
        "stats" => None,
        "search" => Some(if any(a, &ATUIN_WRITE) {
            "atuin search can delete history".into()
        } else {
            "atuin search shows history unmasked; history_search hides secrets".into()
        }),
        "history" => match a.get(1).map(String::as_str) {
            Some("list" | "last") => Some("atuin history shows history unmasked; history_search hides secrets".into()),
            _ => Some(format!("atuin history {} asks first", word(a.get(1).map(String::as_str).unwrap_or("")))),
        },
        _ => Some(format!("atuin {} asks first", word(sub))),
    }
}

/// Repo config can run programs (fsmonitor, filters, textconv, diff.external), and a
/// repo from a download carries its own config. Only commands that use none of these
/// run without asking; run.rs also turns off fsmonitor, hooks and signatures.
fn git(a: &[String]) -> Option<String> {
    let mut k = 0;
    while k < a.len() && a[k].starts_with('-') {
        if a[k] == "-C" {
            k += 2;
        } else if a[k] == "--no-pager" {
            k += 1;
        } else {
            return Some("git option".into());
        }
    }
    let v = a.get(k).map(String::as_str).unwrap_or("");
    let rest: &[String] = if k < a.len() { &a[k + 1..] } else { &[] };
    match v {
        "rev-parse" => None,
        "ls-files" => only(
            rest,
            "cotiz",
            "x",
            &[
                "cached",
                "others",
                "ignored",
                "directory",
                "exclude-standard",
                "full-name",
                "exclude=",
            ],
        ),
        "count-objects" => only(rest, "vH", "", &["verbose", "human-readable"]),
        "describe" => only(
            rest,
            "",
            "",
            &["tags", "all", "long", "always", "abbrev=", "contains"],
        ),
        "remote" => {
            if rest.is_empty() || (rest.len() == 1 && rest[0] == "-v") {
                None
            } else {
                Some("git remote".into())
            }
        }
        "branch" => {
            if !operands(rest).is_empty() {
                Some("git branch change".into())
            } else {
                only(
                    rest,
                    "avr",
                    "",
                    &["all", "remotes", "verbose", "list", "no-color"],
                )
            }
        }
        "log" => git_log(rest),
        // reflog [show|list|exists] [log options] [ref]; expire, delete, drop and
        // write change the reflog.
        "reflog" => match rest.iter().find(|x| !x.starts_with('-')).map(String::as_str) {
            Some(w @ ("expire" | "delete" | "drop" | "write")) => Some(format!("git reflog {w}")),
            _ => git_log(rest.iter().filter(|x| !matches!(x.as_str(), "show" | "list" | "exists")).cloned().collect::<Vec<_>>().as_slice()),
        },
        "worktree" => {
            if rest.first().map(String::as_str) == Some("list") {
                only(&rest[1..], "vz", "", &["porcelain", "verbose", "expire="])
                    .or_else(|| (!operands(&rest[1..]).is_empty()).then(|| "git worktree list with arguments".into()))
            } else {
                Some("git worktree changes worktrees".into())
            }
        }
        "stash" => {
            if rest.first().map(String::as_str) == Some("list") {
                git_log(&rest[1..])
            } else {
                Some("git stash changes the working tree".into())
            }
        }
        _ => Some(format!(
            "git {} asks first",
            if v.is_empty() { "with no command" } else { v }
        )),
    }
}

/// git log's options: only ones that print, never run a program or check signatures.
fn git_log(rest: &[String]) -> Option<String> {
    if any(rest, &GIT_SIG) {
        return Some("git log signature check".into());
    }
    only(
                rest,
                "n0123456789",
                "",
                &[
                    "oneline",
                    "graph",
                    "decorate",
                    "all",
                    "reverse",
                    "first-parent",
                    "no-merges",
                    "merges",
                    "name-only",
                    "name-status",
                    "abbrev-commit",
                    "no-color",
                    "max-count=",
                    "since=",
                    "until=",
                    "after=",
                    "before=",
                    "author=",
                    "format=",
                    "pretty=",
                    "date=",
                    "skip=",
                ],
    )
}

static BRACE: LazyLock<Regex> = LazyLock::new(|| re(r"\{([^{}]*,[^{}]*)\}"));

/// Expand {a,b} lists the way zsh does, so every resulting word is checked.
fn braces(w: &str) -> Option<Vec<String>> {
    fn go(s: &str, out: &mut Vec<String>) -> bool {
        let Some(c) = BRACE.captures(s) else {
            out.push(s.to_string());
            return out.len() <= 64;
        };
        let m = c.get(0).unwrap();
        let (pre, post) = (&s[..m.start()], &s[m.end()..]);
        c[1].split(',').all(|p| go(&format!("{pre}{p}{post}"), out))
    }
    let mut out = Vec::new();
    go(w, &mut out).then_some(out)
}

static VAR_ASSIGN: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z_][A-Za-z0-9_]*="));
static GLOB: LazyLock<Regex> = LazyLock::new(|| re(r"[*?\[]"));

/// Decide whether `command` may run without asking, judged from `cwd`.
pub fn classify(command: &str) -> Verdict {
    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "/".into());
    classify_in(command, &cwd)
}

pub fn classify_in(command: &str, cwd: &str) -> Verdict {
    let src = command.trim();
    if src.is_empty() {
        return no("empty");
    }
    if HIDDEN.is_match(&src.replace('\n', " ")) {
        return no("control or invisible characters");
    }
    let toks = match lex(src) {
        Ok(t) => t,
        Err(e) => return no(e),
    };
    let mut segs: Vec<Vec<String>> = vec![vec![]];
    for t in &toks {
        if !t.op {
            segs.last_mut().unwrap().push(t.text.clone());
            continue;
        }
        if segs.last().unwrap().is_empty() {
            return no("empty command");
        }
        segs.push(vec![]);
    }
    if segs.last().unwrap().is_empty() {
        // A trailing ; is fine; a trailing | && || is not.
        if toks.last().map(|t| t.text.as_str()) == Some(";") {
            segs.pop();
        } else {
            return no("incomplete command");
        }
    }
    // Directories the command may be in: the current one, plus each cd target.
    let mut dirs: Vec<String> = vec![cwd.to_string()];
    let home = home_dir();
    for seg in &segs {
        let words: Vec<&String> = seg.iter().filter(|w| !safe_redirect(w)).collect();
        if words.is_empty() {
            return no("redirect without a command");
        }
        let mut name = words[0].clone();
        if VAR_ASSIGN.is_match(&name) {
            return no("environment assignment");
        }
        if name.contains('/') {
            let dir = BIN_DIRS.iter().find(|d| name.starts_with(*d));
            match dir {
                Some(d) if !name[d.len()..].contains('/') => name = name[d.len()..].to_string(),
                _ => return no(format!("runs {name}")),
            }
        }
        if !COMMANDS.contains(&name.as_str()) {
            return no(format!("{name} is not on the read-only list"));
        }
        let mut args: Vec<String> = Vec::new();
        for w in &words[1..] {
            match braces(w) {
                Some(x) => args.extend(x),
                None => return no("brace list too large"),
            }
        }
        if name == "cd" {
            let t: Vec<&String> = args.iter().filter(|x| *x != "-q").collect();
            if t.len() > 1 || t.iter().any(|x| x.starts_with('-') || GLOB.is_match(x)) {
                return no("cd with options or a glob");
            }
            let target = t.first().map(|s| s.to_string()).unwrap_or_else(|| {
                if home.is_empty() {
                    "~".into()
                } else {
                    home.clone()
                }
            });
            let last = vec![dirs.last().unwrap().clone()];
            dirs.extend(at(&last, &target));
        }
        if !METADATA.contains(&name.as_str()) {
            for w in &args {
                if SECRET.is_match(w)
                    || (!w.starts_with('-') && at(&dirs[1..], w).iter().any(|p| SECRET.is_match(p)))
                {
                    return no("may read secrets");
                }
                // A glob that can match hidden files or folders, like ~/.s*/*.
                if GLOB.is_match(w) && w.split('/').any(|p| p.starts_with('.') && GLOB.is_match(p))
                {
                    return no("glob over hidden files");
                }
                // Where the word leads, links followed: a link to ~/.netrc, a linked
                // folder, a glob such as ~/.config/g?/hosts.yml.
                let val = match w.strip_prefix('-') {
                    Some(_) => match w.split_once('=') {
                        Some((_, v)) => v,
                        None => continue,
                    },
                    None => w.as_str(),
                };
                if val.is_empty() {
                    continue;
                }
                for p in at(&dirs, val) {
                    if GLOB.is_match(&p) {
                        match expand_glob(&p, 5000) {
                            Err(why) => return no(why),
                            Ok(v) if v.iter().any(|x| path_secret(x)) => return no("may read secrets"),
                            Ok(_) => {}
                        }
                    } else if path_secret(&p) {
                        return no("may read secrets");
                    }
                }
            }
        }
        if help_only(&name, &args) {
            continue;
        }
        if let Some(why) = check(&name, &args, &dirs) {
            return no(why);
        }
    }
    Verdict::Ok
}
