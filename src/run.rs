//! Running a command for the agent. stdin stays the real terminal so sudo, ssh and
//! read prompts work; Ctrl-C reaches the command and steve together (same process
//! group, cooked mode), and steve only counts: a second Ctrl-C kills the tree.
//!
//! On a terminal the output shows in a box redrawn in place (newest 10 lines). For
//! commands that may prompt (mayPrompt), or once the command changes the terminal's
//! settings (a password prompt), output goes append-only below instead, so a redraw
//! never overwrites a prompt. A background job holding the pipes is let go 0.5 s
//! after the shell exits.
//!
//! Every command runs after a one-line prelude (PRELUDE): zsh's `log` builtin is
//! disabled so `log show` is /usr/bin/log, pipefail is on, and a ZERR trap notes each
//! failing part in a status file, so a `;` chain or pipeline whose last part succeeds
//! still reports the part that failed. Read-only commands get no terminal input
//! (stdin is /dev/null); keys typed meanwhile stay queued for the reply box.

use crate::text::block::{
    self, BOX, Exit, Output, Stream, box_width, command_rows, divider, exit_text, final_box,
    fits_box, gap_row, left_room, live_box, may_prompt, rule, title,
};
use crate::ui::term::{Fixed, Screen, Section, size};
use crate::{atuin, stall};
use nix::sys::signal::{Signal, kill};
use nix::sys::termios::{self, LocalFlags, SetArg, Termios};
use nix::unistd::Pid;
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::os::unix::process::ExitStatusExt;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::signal::unix::{Signal as Sig, SignalKind, signal};

const MAX_LINES: usize = 200;
const HEAD: usize = 8000;
const TAIL: usize = 16000;

pub struct Signals {
    pub int: Sig,
    pub winch: Sig,
    pub term: Sig,
    pub hup: Sig,
    pub tstp: Sig,
}

impl Signals {
    pub fn new() -> io::Result<Signals> {
        Ok(Signals {
            int: signal(SignalKind::interrupt())?,
            winch: signal(SignalKind::window_change())?,
            term: signal(SignalKind::terminate())?,
            hup: signal(SignalKind::hangup())?,
            tstp: signal(SignalKind::from_raw(libc::SIGTSTP))?,
        })
    }
}

/// Keep the start and the end of long output, for the agent.
#[derive(Default)]
struct Capture {
    head: String,
    tail: String,
    total: usize,
}

impl Capture {
    fn add(&mut self, s: &str) {
        self.total += s.chars().count();
        let mut s = s;
        let have = self.head.chars().count();
        if have < HEAD {
            let n = HEAD - have;
            let cut = s.char_indices().nth(n).map(|(i, _)| i).unwrap_or(s.len());
            self.head.push_str(&s[..cut]);
            s = &s[cut..];
        }
        if !s.is_empty() {
            self.tail.push_str(s);
            let n = self.tail.chars().count();
            if n > TAIL {
                let cut = self
                    .tail
                    .char_indices()
                    .nth(n - TAIL)
                    .map(|(i, _)| i)
                    .unwrap_or(0);
                self.tail.drain(..cut);
            }
        }
    }
    fn text(&self) -> String {
        let cut = self
            .total
            .saturating_sub(self.head.chars().count() + self.tail.chars().count());
        if cut > 0 {
            format!(
                "{}\n[... {cut} characters cut ...]\n{}",
                self.head, self.tail
            )
        } else {
            format!("{}{}", self.head, self.tail)
        }
    }
    fn saw_all(&self) -> bool {
        self.total <= HEAD + TAIL
    }
}

/// Strip escape sequences and control characters (keeps newline and tab).
pub fn clean(s: &str) -> String {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"\x1b\[[0-9;:?<=>]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(\x07|\x1b\\)|\x1b[@-Z\\-_]",
        )
        .unwrap()
    });
    static BAD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"[\x00-\x08\x0b-\x1f\x7f-\x9f\u{2060}\u{202a}-\u{202e}\u{2066}-\u{2069}]",
        )
        .unwrap()
    });
    let s = RE.replace_all(s, "");
    BAD.replace_all(&s, "").into_owned()
}

/// Lone \r (a progress redraw) becomes a newline for the agent's copy.
fn cr_to_nl(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\r' {
            if it.peek() != Some(&'\n') {
                out.push('\n');
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// UTF-8 decoding across chunk boundaries.
#[derive(Default)]
struct Utf8 {
    buf: Vec<u8>,
}
impl Utf8 {
    fn feed(&mut self, b: &[u8]) -> String {
        self.buf.extend_from_slice(b);
        match std::str::from_utf8(&self.buf) {
            Ok(s) => {
                let s = s.to_string();
                self.buf.clear();
                s
            }
            Err(e) if e.error_len().is_none() => {
                let n = e.valid_up_to();
                let s = String::from_utf8_lossy(&self.buf[..n]).into_owned();
                self.buf.drain(..n);
                s
            }
            Err(_) => {
                let s = String::from_utf8_lossy(&self.buf).into_owned();
                self.buf.clear();
                s
            }
        }
    }
}

/// Every process under `pid` (children first found, deepest first).
pub fn descendants(pid: u32) -> Vec<u32> {
    let mut v = vec![];
    let mut c = std::process::Command::new("/usr/bin/pgrep");
    c.args(["-P", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped());
    if let Ok(o) = crate::atuin::spawn(&mut c).and_then(|ch| ch.wait_with_output()) {
        for l in String::from_utf8_lossy(&o.stdout).lines() {
            if let Ok(k) = l.trim().parse::<u32>() {
                v.extend(descendants(k));
                v.push(k);
            }
        }
    }
    v
}

pub fn kill_tree(pid: u32, sig: Signal) {
    for p in descendants(pid).into_iter().chain([pid]) {
        let _ = kill(Pid::from_raw(p as i32), sig);
    }
}

/// Settings for read-only commands that run without asking: a repo's own config could
/// otherwise run programs from git (fsmonitor, hooks, signature checks).
fn git_safe_env() -> Vec<(String, String)> {
    let pairs = [
        ("core.fsmonitor", "false"),
        ("core.hooksPath", "/dev/null"),
        ("core.pager", "cat"),
        ("log.showSignature", "false"),
        ("gpg.program", "false"),
        ("gpg.ssh.program", "false"),
        ("gpg.x509.program", "false"),
        ("diff.external", ""),
    ];
    let mut v = vec![("GIT_CONFIG_COUNT".to_string(), pairs.len().to_string())];
    for (i, (k, val)) in pairs.iter().enumerate() {
        v.push((format!("GIT_CONFIG_KEY_{i}"), k.to_string()));
        v.push((format!("GIT_CONFIG_VALUE_{i}"), val.to_string()));
    }
    v
}

fn tty_attrs() -> Option<Termios> {
    termios::tcgetattr(io::stdin().as_fd()).ok()
}

/// Two settings are the same, ignoring PENDIN and FLUSHO, which the kernel flips on
/// its own (zsh's widget run showed a false change without this).
fn same(a: &Termios, b: &Termios) -> bool {
    let mask = |l: LocalFlags| l & !(LocalFlags::PENDIN | LocalFlags::FLUSHO);
    a.input_flags == b.input_flags
        && a.output_flags == b.output_flags
        && a.control_flags == b.control_flags
        && mask(a.local_flags) == mask(b.local_flags)
}

/// A cooked terminal: line editing, signals, CR→NL on input, NL→CRNL on output;
/// echo only when asked (append-only output, where a prompt may need it).
pub fn cooked(t: &Termios, echo: bool) -> Termios {
    use nix::sys::termios::{InputFlags, OutputFlags};
    let mut c = t.clone();
    c.local_flags.insert(
        LocalFlags::ICANON
            | LocalFlags::ISIG
            | LocalFlags::IEXTEN
            | LocalFlags::ECHOE
            | LocalFlags::ECHOK
            | LocalFlags::ECHOKE
            | LocalFlags::ECHOCTL,
    );
    if echo {
        c.local_flags.insert(LocalFlags::ECHO);
    } else {
        c.local_flags.remove(LocalFlags::ECHO);
    }
    c.input_flags.insert(InputFlags::ICRNL | InputFlags::BRKINT);
    c.input_flags.remove(InputFlags::INLCR | InputFlags::IGNCR);
    c.output_flags
        .insert(OutputFlags::OPOST | OutputFlags::ONLCR);
    c
}

fn sig_name(n: i32) -> String {
    Signal::try_from(n)
        .map(|s| s.as_str().to_string())
        .unwrap_or_else(|_| format!("signal {n}"))
}

/// Runs before every command, on the same line so zsh's error line numbers stay the
/// command's own. `log` is otherwise zsh's builtin (`log show …` would print "too many
/// arguments" or nothing). pipefail makes a pipeline fail when any part does; the ZERR
/// trap writes "<status> <pipestatus…>" for each failing part (at most 16) to the
/// status file, which run() reads afterwards.
const PRELUDE: &str = "disable log 2>/dev/null; setopt pipefail; __steve_n=0; TRAPZERR() { local s=$? p=\"${pipestatus[*]}\"; (( __steve_n++ < 16 )) && print -r -- \"$s $p\" 2>/dev/null >>\"$STEVE_RUN_STATUS\"; return 0 }; ";

/// What the command line passed to zsh is.
pub fn script(cmd: &str) -> String {
    format!("{PRELUDE}{cmd}")
}

/// A new, empty status file only this user can read (O_EXCL, so nothing planted at the
/// name is followed).
fn status_file() -> Option<std::path::PathBuf> {
    use std::os::unix::fs::OpenOptionsExt;
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let p = std::env::temp_dir().join(format!("steve-status-{}-{n}-{nanos}", std::process::id()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&p)
        .ok()?;
    Some(p)
}

/// One failing part, as the ZERR trap saw it: its status and the pipeline's statuses.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub status: i32,
    pub pipe: Vec<i32>,
}

impl Part {
    /// `yes | head -1`: an earlier stage stopped by SIGPIPE (141) once the last one
    /// had what it needed. pipefail calls that a failure; it is not.
    fn benign(&self) -> bool {
        self.status == 141
            && self.pipe.last() == Some(&0)
            && self.pipe.iter().all(|s| *s == 0 || *s == 141)
    }
    fn text(&self) -> String {
        if self.pipe.len() > 1 {
            let p: Vec<String> = self.pipe.iter().map(|s| s.to_string()).collect();
            format!("exit {} (pipeline statuses {})", self.status, p.join(" "))
        } else {
            format!("exit {}", self.status)
        }
    }
}

pub fn parse_parts(s: &str) -> Vec<Part> {
    s.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace().map(|w| w.parse::<i32>());
            let status = it.next()?.ok()?;
            let pipe: Vec<i32> = it.filter_map(Result::ok).collect();
            Some(Part { status, pipe })
        })
        .collect()
}

/// What the parts change: the exit code (a benign SIGPIPE at the end counts as 0),
/// a note for the agent, and whether a part failed though the command exited 0.
pub fn judge(code: Option<i32>, parts: &[Part]) -> (Option<i32>, Option<String>, bool) {
    let mut code = code;
    if code == Some(141) && parts.last().is_some_and(Part::benign) {
        code = Some(0);
    }
    let failing: Vec<&Part> = parts.iter().filter(|p| !p.benign()).collect();
    let mut notes = vec![];
    let earlier: &[&Part] = match code {
        Some(c) if c != 0 => match failing.split_last() {
            Some((last, rest)) if last.status == c => {
                if last.pipe.len() > 1 {
                    let p: Vec<String> = last.pipe.iter().map(|s| s.to_string()).collect();
                    notes.push(format!("pipeline statuses: {}", p.join(" ")));
                }
                rest
            }
            _ => &failing,
        },
        _ => &failing,
    };
    let warn = code == Some(0) && !earlier.is_empty();
    if !earlier.is_empty() {
        let mut v: Vec<String> = earlier.iter().take(4).map(|p| p.text()).collect();
        if earlier.len() > 4 {
            v.push(format!("{} more", earlier.len() - 4));
        }
        notes.push(format!(
            "{} failed: {}",
            if earlier.len() == 1 { "an earlier part" } else { "earlier parts" },
            v.join(", ")
        ));
    }
    let note = (!notes.is_empty()).then(|| notes.join("; "));
    (code, note, warn)
}

/// The last line of the agent's copy: status, time and what else it should know.
pub struct Status<'a> {
    pub code: Option<i32>,
    pub sig: Option<&'a str>,
    pub secs: f64,
    /// Ctrl-C presses while it ran (sudo catches SIGINT and exits 1).
    pub ints: u32,
    /// The limit that stopped it, in seconds.
    pub limit: Option<u64>,
    pub left: bool,
    pub parts: Option<String>,
}

pub fn status_line(s: &Status) -> String {
    let mut r = match s.sig {
        Some(sg) => format!("stopped by {sg}"),
        None => format!("exit {}", s.code.unwrap_or(-1)),
    };
    r.push_str(&format!(", {:.1}s", s.secs));
    if let Some(p) = &s.parts {
        r.push_str(&format!("; {p}"));
    }
    if s.ints > 0 || s.sig == Some("SIGINT") {
        r.push_str("; the user pressed Ctrl-C to stop it: do not run or suggest this command again unless they ask");
    }
    if let Some(n) = s.limit {
        r.push_str(&format!("; stopped after the {n} s limit"));
    }
    if s.left {
        r.push_str("; output after the shell exited was not read, a background process still holds it");
    }
    format!("[{r}]")
}

/// The terminal while a read-only command runs: output as in cooked mode, Ctrl-C a
/// signal, but no echo and no line editing, so typed keys wait unread in the queue
/// (the command's stdin is /dev/null) and reach the reply box afterwards.
fn typeahead(t: &Termios) -> Termios {
    let mut c = cooked(t, false);
    c.local_flags.remove(LocalFlags::ICANON);
    c.control_chars[libc::VMIN] = 1;
    c.control_chars[libc::VTIME] = 0;
    c
}

/// How long a read-only command may run when STEVE_TIMEOUT sets no limit.
pub const READ_ONLY_LIMIT: u64 = 300;

pub struct RunOpts {
    pub read_only: bool,
    /// Show a command the header cuts in full in the finished box.
    pub whole: bool,
    /// Seconds before the command is stopped (0: no limit).
    pub timeout: u64,
    /// Where the command runs (steve's own folder), for Atuin's record of it.
    pub cwd: std::path::PathBuf,
    /// Why it runs, in the agent's words: Atuin's --intent.
    pub intent: String,
    /// A note with a hook sits right above: draw the box under its `╰─▶`.
    pub hook: bool,
}

/// Where the box goes: at the usual margin, or 4 columns in, under a note's hook.
struct Lay {
    hook: bool,
    /// The left edge of a streamed output row.
    lead: String,
}

impl Lay {
    fn new(hook: bool) -> Self {
        let pad = if hook { "      " } else { "  " };
        Lay {
            hook,
            lead: format!("{pad}\x1b[2m│\x1b[0m "),
        }
    }
    fn w(&self, cols: u16) -> usize {
        let w = box_width(Some(cols));
        if self.hook { w.saturating_sub(4).max(20) } else { w }
    }
    /// The margin before a box row other than the top one.
    fn pad(&self) -> &'static str {
        if self.hook { "      " } else { "  " }
    }
    /// The margin before the top row.
    fn top(&self) -> String {
        if self.hook { block::hook_lead(&BOX) } else { "  ".into() }
    }
    fn place(&self, lines: Vec<String>) -> Vec<String> {
        if self.hook { block::under_hook(lines, &BOX) } else { lines }
    }
}

pub enum Outcome {
    Done(String),
    /// steve was told to quit (SIGTERM/SIGHUP) while the command ran.
    Quit(String),
}

/// What the view does with output: a redrawn box, an append-only stream, or plain lines.
enum View {
    Box {
        out: Output,
        fixed: Fixed,
        last: Instant,
        n: usize,
        /// When output last came.
        fed: Instant,
        /// Samples what a quiet command is reading (from the stall threshold on).
        sampler: Option<stall::Sampler>,
    },
    Stream {
        stream: Stream,
        out_count: Output,
        fed: Instant,
        frozen_box: bool,
    },
    Plain {
        shown: usize,
        hidden: usize,
        open: bool,
    },
}

pub async fn run(scr: &mut Screen, sig: &mut Signals, cmd: &str, o: RunOpts) -> Outcome {
    // A SIGINT left over from an earlier Ctrl-C must not count as this command's first.
    while let Ok(Some(())) = tokio::time::timeout(Duration::ZERO, sig.int.recv()).await {}
    let start = Instant::now();
    let mut cap = Capture::default();
    let cols = size().0;
    let boxed = scr.tty && fits_box(Some(cols));
    let append = may_prompt(cmd);
    let mut full = o.whole;
    let lay = Lay::new(o.hook && boxed);

    // Hand the terminal over: no raw mode, no key reader.
    let mut saved: Option<Termios> = None;
    let mut view;
    if boxed {
        let top = scr.release();
        saved = tty_attrs();
        // The widget may hand over the terminal in zle's mode (no ICANON, no ECHO).
        // Commands get a normal cooked terminal, so sudo, ssh and read prompts work;
        // the plugin restores the shell's own settings afterwards.
        if let Some(t) = &saved {
            let mode = if o.read_only { typeahead(t) } else { cooked(t, append) };
            let _ = termios::tcsetattr(io::stdin().as_fd(), SetArg::TCSANOW, &mode);
        }
        if append {
            scr.direct_section(Section::Tool);
            let w = lay.w(cols);
            let right = format!("{}Ctrl-C stops{}", BOX.dim, BOX.reset);
            let mut s = format!(
                "{}{}\n",
                lay.top(),
                rule(
                    true,
                    &title(cmd, left_room(w, &right), &BOX).s,
                    &right,
                    w,
                    &BOX
                )
            );
            // Show a cut command whole now; nothing can be added above the output later.
            if full && title(cmd, left_room(w, ""), &BOX).cut {
                for r in command_rows(cmd, w - 4, &BOX)
                    .into_iter()
                    .chain([divider(w - 4, &BOX)])
                {
                    s.push_str(&format!("{}{}\n", lay.pad(), block::row(&r, w, &BOX)));
                }
                full = false;
            }
            let mut stream = Stream::new(MAX_LINES);
            s.push_str(&stream.start(&lay.lead));
            let _ = io::stdout().write_all(s.as_bytes());
            let _ = io::stdout().flush();
            view = View::Stream {
                stream,
                out_count: Output::default(),
                fed: Instant::now(),
                frozen_box: false,
            };
        } else {
            // While the box redraws, keys must not echo (cooked(…, false)): an echoed
            // Enter would move the cursor. Ctrl-C still works (ISIG stays on).
            // The request line (if any) went to scrollback at release; the box opens a
            // section below it.
            let rows = size().1;
            let top = if scr.direct_section(Section::Tool) {
                (top + 1).min(rows.saturating_sub(1))
            } else {
                top
            };
            view = View::Box {
                out: Output::default(),
                fixed: Fixed::new(top),
                last: Instant::now(),
                n: 0,
                fed: Instant::now(),
                sampler: None,
            };
        }
    } else {
        if scr.tty {
            scr.release();
        }
        scr.push(Section::Tool, vec![format!("  $ {cmd}")]);
        view = View::Plain {
            shown: 0,
            hidden: 0,
            open: false,
        };
    }
    let baseline = tty_attrs();
    let watch = !o.read_only;

    let sfile = status_file();
    let mut c = Command::new("/bin/zsh");
    // -f skips ~/.zshenv. stdin is the terminal, so sudo and other prompts work; a
    // read-only command gets none (a stray `cat` ends at once, typed keys are kept).
    c.args(["-f", "-c", &script(cmd)])
        .stdin(if scr.tty && !o.read_only {
            Stdio::inherit()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("PAGER", "cat")
        .env("GIT_PAGER", "cat")
        .env("MANPAGER", "cat")
        .env("HOMEBREW_NO_AUTO_UPDATE", "1")
        .env("STEVE_RUN_STATUS", sfile.as_deref().unwrap_or(std::path::Path::new("/dev/null")));
    if o.read_only {
        c.envs(git_safe_env());
    }
    // Atuin's history gets the command too (on a thread; never waited for).
    let record = atuin::Record::start(cmd, &o.cwd, &o.intent);
    let spawned = atuin::spawn_async(&mut c);
    let mut child = match spawned {
        Ok(ch) => ch,
        Err(e) => {
            if let Some(p) = &sfile {
                let _ = std::fs::remove_file(p);
            }
            if let Some(r) = record {
                r.end(127, start.elapsed());
            }
            let e = Exit {
                err: Some(e.to_string()),
                ..Default::default()
            };
            finish(scr, &mut view, &lay, cmd, &e, true, full, saved.as_ref(), o.read_only);
            return Outcome::Done(format!("[could not start: {}]", e.err.unwrap()));
        }
    };
    let pid = child.id().unwrap_or(0);
    let quiet = stall::threshold();
    let mut so = child.stdout.take().unwrap();
    let mut se = child.stderr.take().unwrap();
    let (mut b1, mut b2) = (vec![0u8; 16384], vec![0u8; 16384]);
    let (mut d1, mut d2) = (Utf8::default(), Utf8::default());
    let (mut eo, mut ee) = (false, false);
    let mut status: Option<std::process::ExitStatus> = None;
    let mut grace: Option<(Instant, Duration)> = None;
    let mut ints = 0u32;
    let mut left = false;
    let mut quit = false;
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let deadline = (o.timeout > 0).then(|| start + Duration::from_secs(o.timeout));
    let mut timed_out = false;

    draw(&mut view, &lay, cmd, start, quiet);
    loop {
        let mut chunk: Option<String> = None;
        tokio::select! {
            r = so.read(&mut b1), if !eo => match r { Ok(0) | Err(_) => eo = true, Ok(k) => chunk = Some(d1.feed(&b1[..k])) },
            r = se.read(&mut b2), if !ee => match r { Ok(0) | Err(_) => ee = true, Ok(k) => chunk = Some(d2.feed(&b2[..k])) },
            st = child.wait(), if status.is_none() => {
                status = st.ok();
                if status.is_none() { status = Some(std::process::ExitStatus::from_raw(1 << 8)); }
                grace.get_or_insert((Instant::now(), Duration::from_millis(500)));
            }
            _ = sig.int.recv() => {
                // The command got the same Ctrl-C. A second one forces it.
                ints += 1;
                if ints >= 2 {
                    kill_tree(pid, Signal::SIGKILL);
                    grace.get_or_insert((Instant::now(), Duration::from_secs(1)));
                }
            }
            _ = sig.tstp.recv() => {
                // Ctrl-Z stopped the command too; steve cannot be suspended mid-run, so
                // let it go on.
                kill_tree(pid, Signal::SIGCONT);
            }
            _ = sig.term.recv() => { quit = true; kill_tree(pid, Signal::SIGTERM); grace.get_or_insert((Instant::now(), Duration::from_secs(2))); }
            _ = sig.hup.recv() => { quit = true; kill_tree(pid, Signal::SIGHUP); grace.get_or_insert((Instant::now(), Duration::from_secs(2))); }
            _ = sig.winch.recv() => {
                if let View::Box { fixed, .. } = &mut view { fixed.clear(); }
                draw(&mut view, &lay, cmd, start, quiet);
            }
            _ = tick.tick() => {
                if let Some(d) = deadline && !timed_out && Instant::now() >= d {
                    timed_out = true;
                    kill_tree(pid, Signal::SIGTERM);
                    grace.get_or_insert((Instant::now(), Duration::from_secs(3)));
                }
                // A password prompt changes the terminal's settings: stop redrawing.
                let freeze = watch && matches!(view, View::Box { .. })
                    && matches!((&baseline, tty_attrs()), (Some(b), Some(now)) if !same(b, &now));
                if freeze && let View::Box { out, fixed, .. } = &mut view {
                    fixed.freeze();
                    let out = std::mem::take(out);
                    let mut stream = Stream::new(MAX_LINES);
                    let _ = stream.resume();
                    view = View::Stream { stream, out_count: out, fed: Instant::now(), frozen_box: true };
                    scr.pushed = true;
                }
                if let View::Stream { stream, fed, .. } = &mut view && fed.elapsed() > Duration::from_millis(250) {
                    let s = stream.idle();
                    if !s.is_empty() { let _ = io::stdout().write_all(s.as_bytes()); let _ = io::stdout().flush(); }
                }
                // Quiet for a while: find out what it is reading (off this thread).
                if let View::Box { fed, sampler, .. } = &mut view {
                    let stalled = fed.elapsed() >= quiet && status.is_none();
                    if stalled && sampler.is_none() && pid > 0 {
                        *sampler = Some(stall::Sampler::start(pid, o.cwd.clone()));
                    } else if !stalled {
                        *sampler = None;
                    }
                }
                draw(&mut view, &lay, cmd, start, quiet);
            }
        }
        if let Some(raw) = chunk {
            cap.add(&clean(&cr_to_nl(&raw)));
            data(&mut view, &lay, &raw, cols);
            if let View::Box { last, .. } = &view
                && last.elapsed() >= Duration::from_millis(66)
            {
                draw(&mut view, &lay, cmd, start, quiet);
            }
        }
        if eo && ee && status.is_some() {
            break;
        }
        if let Some((t, d)) = grace
            && t.elapsed() >= d
        {
            // Stop reading: a background job may hold the pipes long after the shell exits.
            left = status.is_some() && !(eo && ee);
            if status.is_none() {
                kill_tree(pid, Signal::SIGKILL);
                status = tokio::time::timeout(Duration::from_millis(500), child.wait())
                    .await
                    .ok()
                    .and_then(|r| r.ok());
            }
            break;
        }
    }
    if let View::Box { sampler, .. } = &mut view {
        *sampler = None;
    }
    let secs = start.elapsed().as_secs_f64();
    let (code, sg) = match status {
        Some(s) => (s.code(), s.signal().map(sig_name)),
        None => (None, Some("SIGKILL".into())),
    };
    let parts = sfile
        .as_ref()
        .and_then(|p| {
            let t = std::fs::read_to_string(p).ok();
            let _ = std::fs::remove_file(p);
            t
        })
        .map(|t| parse_parts(&t))
        .unwrap_or_default();
    let (code, parts_note, warn) = if sg.is_none() {
        judge(code, &parts)
    } else {
        (code, None, false)
    };
    if let Some(r) = record {
        let c = match status {
            Some(s) => s.code().unwrap_or_else(|| 128 + s.signal().unwrap_or(9)),
            None => 128 + 9,
        };
        r.end(c, start.elapsed());
    }
    let e = Exit {
        code,
        sig: sg.clone(),
        err: None,
        secs,
        lines: 0,
        left,
        warn,
    };
    finish(scr, &mut view, &lay, cmd, &e, cap.saw_all(), full, saved.as_ref(), o.read_only);
    let out = cap.text();
    let mut r = format!(
        "{}{}",
        if out.is_empty() { "(no output)" } else { &out },
        if out.ends_with('\n') { "" } else { "\n" }
    );
    r.push_str(&status_line(&Status {
        code,
        sig: sg.as_deref(),
        secs,
        ints,
        limit: timed_out.then_some(o.timeout),
        left,
        parts: parts_note,
    }));
    if quit {
        Outcome::Quit(r)
    } else {
        Outcome::Done(r)
    }
}

/// Plain output; a closed pipe (`steve … | head`) is not an error worth a panic.
fn out_plain(s: &str) {
    let mut o = io::stdout().lock();
    let _ = o.write_all(s.as_bytes());
    let _ = o.flush();
}

fn data(view: &mut View, lay: &Lay, raw: &str, cols: u16) {
    match view {
        View::Box { out, fed, .. } => {
            out.feed(raw);
            *fed = Instant::now();
        }
        View::Stream {
            stream,
            out_count,
            fed,
            ..
        } => {
            out_count.feed(raw);
            *fed = Instant::now();
            let w = lay.w(cols);
            let s = stream.feed(raw, w - 4, &lay.lead);
            let _ = io::stdout().write_all(s.as_bytes());
            let _ = io::stdout().flush();
        }
        View::Plain {
            shown,
            hidden,
            open,
        } => {
            let mut out = String::new();
            for piece in clean(&cr_to_nl(raw)).split_inclusive('\n') {
                if *shown >= MAX_LINES {
                    if piece.ends_with('\n') {
                        *hidden += 1;
                    }
                    continue;
                }
                if !*open {
                    out.push_str("  │ ");
                }
                out.push_str(piece);
                *open = !piece.ends_with('\n');
                if !*open {
                    *shown += 1;
                }
            }
            out_plain(&out);
        }
    }
}

fn draw(view: &mut View, lay: &Lay, cmd: &str, start: Instant, quiet: Duration) {
    if let View::Box {
        out,
        fixed,
        last,
        n,
        fed,
        sampler,
    } = view
    {
        let (cols, rows) = size();
        if !fits_box(Some(cols)) {
            return;
        }
        let r = (rows.saturating_sub(5) as usize).clamp(1, 10);
        let w = lay.w(cols);
        let secs = start.elapsed().as_secs_f64();
        let lines = if fed.elapsed() >= quiet {
            let reading = sampler.as_ref().and_then(|s| s.latest()).unwrap_or_default();
            let foot = block::still_running(
                reading.path.as_deref(),
                reading.cloud,
                fed.elapsed().as_secs(),
                w,
                &BOX,
            );
            block::live_box_foot(out, cmd, w, &BOX, secs, *n, r, &foot)
        } else {
            live_box(out, cmd, w, &BOX, secs, *n, r)
        };
        *n += 1;
        *last = Instant::now();
        fixed.draw(&lay.place(lines));
    }
}

#[allow(clippy::too_many_arguments)]
fn finish(
    scr: &mut Screen,
    view: &mut View,
    lay: &Lay,
    cmd: &str,
    e: &Exit,
    saw_all: bool,
    full: bool,
    saved: Option<&Termios>,
    keep_keys: bool,
) {
    if let Some(s) = saved {
        let _ = termios::tcsetattr(io::stdin().as_fd(), SetArg::TCSANOW, s);
    }
    let w = lay.w(size().0);
    match view {
        View::Box { out, fixed, .. } => {
            out.end();
            fixed.clear();
            scr.reacquire_at(keep_keys, Some(fixed.top));
            let lines = final_box(out, cmd, w, &BOX, e, saw_all, full);
            // The live box already opened this section (direct_section).
            scr.push_more(lay.place(lines));
        }
        View::Stream {
            stream,
            out_count,
            frozen_box,
            ..
        } => {
            out_count.end();
            let mut s = stream.end();
            if stream.hidden > 0 {
                s.push_str(&format!(
                    "{}{}\n",
                    lay.lead,
                    gap_row(stream.hidden, saw_all, &BOX)
                ));
            }
            let lines = if *frozen_box {
                out_count.count
            } else {
                stream.lines + stream.hidden
            };
            s.push_str(&format!(
                "{}{}\n",
                lay.pad(),
                rule(
                    false,
                    &exit_text(&Exit { lines, ..e.clone() }, &BOX),
                    "",
                    w,
                    &BOX
                )
            ));
            let _ = io::stdout().write_all(s.as_bytes());
            let _ = io::stdout().flush();
            scr.reacquire(keep_keys);
        }
        View::Plain { open, hidden, .. } => {
            let mut s = String::new();
            if *open {
                s.push('\n');
            }
            if *hidden > 0 {
                s.push_str(&format!("  │ … {hidden} more lines\n"));
            }
            let ok = e.err.is_none() && e.sig.is_none() && e.code == Some(0);
            if !ok || e.secs >= 5.0 || e.left {
                let st = exit_text(e, &block::PLAIN);
                s.push_str(&format!("  └ {st}\n"));
            }
            out_plain(&s);
            scr.reacquire(keep_keys);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `cmd` the way run() does (prelude, status file) without a screen.
    fn real(cmd: &str) -> (Option<i32>, Option<String>, bool, String) {
        let f = status_file().expect("status file");
        let o = std::process::Command::new("/bin/zsh")
            .args(["-f", "-c", &script(cmd)])
            .env("STEVE_RUN_STATUS", &f)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let parts = parse_parts(&std::fs::read_to_string(&f).unwrap());
        let _ = std::fs::remove_file(&f);
        let (c, n, w) = judge(o.status.code(), &parts);
        (c, n, w, String::from_utf8_lossy(&o.stdout).into_owned())
    }

    #[test]
    fn pipelines_and_chains_report_failed_parts() {
        // A failing first stage fails the pipeline.
        let (c, n, w, _) = real("false | cat");
        assert_eq!(c, Some(1));
        assert_eq!(n.as_deref(), Some("pipeline statuses: 1 0"));
        assert!(!w);
        // `cat -A` is a usage error on macOS; head still exits 0.
        let (c, _, _, _) = real("cat -A /etc/hosts | head -1");
        assert_eq!(c, Some(1));
        // SIGPIPE in an earlier stage is how head stops it: success.
        let (c, n, w, out) = real("yes | head -1");
        assert_eq!((c, n, w), (Some(0), None, false));
        assert_eq!(out, "y\n");
        // A `;` chain whose last part succeeds still says what failed.
        let (c, n, w, _) = real("false; echo done");
        assert_eq!(c, Some(0));
        assert_eq!(n.as_deref(), Some("an earlier part failed: exit 1"));
        assert!(w);
        // Conditions are not failures.
        let (c, n, w, _) = real("if false; then :; fi; false || echo x; true");
        assert_eq!((c, n, w), (Some(0), None, false));
        // The command's own line numbers are kept.
        let o = std::process::Command::new("/bin/zsh")
            .args(["-f", "-c", &script("no-such-cmd-xyz")])
            .env("STEVE_RUN_STATUS", "/dev/null")
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&o.stderr).contains("zsh:1: command not found"));
    }

    #[test]
    fn log_is_the_program_not_the_builtin() {
        let (c, _, _, out) = real("whence -w log");
        assert_eq!(c, Some(0));
        assert_eq!(out.trim(), "log: command");
    }

    #[test]
    fn judging_parts() {
        let p = |s: &str| parse_parts(s);
        assert_eq!(p("1 1 0\n141 141 0\n"), vec![
            Part { status: 1, pipe: vec![1, 0] },
            Part { status: 141, pipe: vec![141, 0] },
        ]);
        // Ends in a benign SIGPIPE.
        assert_eq!(judge(Some(141), &p("141 141 0")), (Some(0), None, false));
        // A real SIGPIPE at the end is not hidden.
        assert_eq!(judge(Some(141), &p("141 0 141")).0, Some(141));
        // Many earlier failures are summed up.
        let many = "1 1\n2 2\n3 3\n4 4\n5 5\n";
        let (c, n, w) = judge(Some(0), &p(many));
        assert_eq!(c, Some(0));
        assert!(w);
        assert_eq!(n.unwrap(), "earlier parts failed: exit 1, exit 2, exit 3, exit 4, 1 more");
        // The last part failed and so did an earlier one.
        let (c, n, w) = judge(Some(2), &p("1 1 0\n2 2"));
        assert_eq!((c, w), (Some(2), false));
        assert_eq!(n.unwrap(), "an earlier part failed: exit 1 (pipeline statuses 1 0)");
        // Nothing recorded (no status file): unchanged.
        assert_eq!(judge(Some(3), &[]), (Some(3), None, false));
    }

    #[test]
    fn ctrl_c_is_reported_even_when_the_command_exits_1() {
        // sudo at its password prompt catches SIGINT and exits 1.
        let s = status_line(&Status {
            code: Some(1),
            sig: None,
            secs: 28.7,
            ints: 1,
            limit: None,
            left: false,
            parts: None,
        });
        assert!(s.starts_with("[exit 1, 28.7s; the user pressed Ctrl-C"), "{s}");
        assert!(s.contains("do not run or suggest this command again"));
        let s = status_line(&Status {
            code: None,
            sig: Some("SIGINT"),
            secs: 1.0,
            ints: 1,
            limit: None,
            left: false,
            parts: None,
        });
        assert_eq!(s.matches("pressed Ctrl-C").count(), 1, "{s}");
        let s = status_line(&Status {
            code: Some(0),
            sig: None,
            secs: 0.1,
            ints: 0,
            limit: Some(300),
            left: true,
            parts: Some("an earlier part failed: exit 1".into()),
        });
        assert_eq!(
            s,
            "[exit 0, 0.1s; an earlier part failed: exit 1; stopped after the 300 s limit; output after the shell exited was not read, a background process still holds it]"
        );
        assert!(!s.contains("Ctrl-C"));
    }

    #[test]
    fn typeahead_mode_keeps_signals_and_output() {
        let t = termios::Termios::from(unsafe { std::mem::zeroed::<libc::termios>() });
        let c = typeahead(&t);
        assert!(c.local_flags.contains(LocalFlags::ISIG));
        assert!(!c.local_flags.contains(LocalFlags::ICANON));
        assert!(!c.local_flags.contains(LocalFlags::ECHO));
        assert!(c.output_flags.contains(nix::sys::termios::OutputFlags::ONLCR));
    }
}
