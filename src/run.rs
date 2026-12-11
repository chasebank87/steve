//! Running a command for the agent. stdin stays the real terminal so sudo, ssh and
//! read prompts work; Ctrl-C reaches the command and steve together (same process
//! group, cooked mode), and steve only counts: a second Ctrl-C kills the tree.
//!
//! On a terminal the output shows in a box redrawn in place (newest 10 lines). For
//! commands that may prompt (mayPrompt), or once the command changes the terminal's
//! settings (a password prompt), output goes append-only below instead, so a redraw
//! never overwrites a prompt. A background job holding the pipes is let go 0.5 s
//! after the shell exits.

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

pub struct RunOpts {
    pub read_only: bool,
    /// Show a command the header cuts in full in the finished box.
    pub whole: bool,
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
            let _ = termios::tcsetattr(io::stdin().as_fd(), SetArg::TCSANOW, &cooked(t, append));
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

    let mut c = Command::new("/bin/zsh");
    // -f skips ~/.zshenv. stdin is the terminal, so sudo and other prompts work.
    c.args(["-f", "-c", cmd])
        .stdin(if scr.tty {
            Stdio::inherit()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("PAGER", "cat")
        .env("GIT_PAGER", "cat")
        .env("MANPAGER", "cat")
        .env("HOMEBREW_NO_AUTO_UPDATE", "1");
    if o.read_only {
        c.envs(git_safe_env());
    }
    // Atuin's history gets the command too (on a thread; never waited for).
    let record = atuin::Record::start(cmd, &o.cwd, &o.intent);
    let spawned = atuin::spawn_async(&mut c);
    let mut child = match spawned {
        Ok(ch) => ch,
        Err(e) => {
            if let Some(r) = record {
                r.end(127, start.elapsed());
            }
            let e = Exit {
                err: Some(e.to_string()),
                ..Default::default()
            };
            finish(scr, &mut view, &lay, cmd, &e, true, full, saved.as_ref());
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
    let mut ints = 0;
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
    };
    finish(scr, &mut view, &lay, cmd, &e, cap.saw_all(), full, saved.as_ref());
    let status = match &sg {
        Some(s) => format!(
            "stopped by {s}{}",
            if s == "SIGINT" {
                " (the user pressed Ctrl-C)"
            } else {
                ""
            }
        ),
        None => format!("exit {}", code.unwrap_or(-1)),
    };
    let out = cap.text();
    let mut r = format!(
        "{}{}",
        if out.is_empty() { "(no output)" } else { &out },
        if out.ends_with('\n') { "" } else { "\n" }
    );
    r.push_str(&format!(
        "[{status}, {secs:.1}s{}{}]",
        if timed_out {
            "; stopped after STEVE_TIMEOUT"
        } else {
            ""
        },
        if left {
            "; output after the shell exited was not read, a background process still holds it"
        } else {
            ""
        }
    ));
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
) {
    if let Some(s) = saved {
        let _ = termios::tcsetattr(io::stdin().as_fd(), SetArg::TCSANOW, s);
    }
    let w = lay.w(size().0);
    match view {
        View::Box { out, fixed, .. } => {
            out.end();
            fixed.clear();
            scr.reacquire();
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
            scr.reacquire();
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
            scr.reacquire();
        }
    }
}
