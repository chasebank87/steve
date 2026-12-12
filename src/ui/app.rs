//! The conversation: the input box, agent turns, and steve's tools as cards in the
//! live area (suggestion, approval, question), with finished output in scrollback.

use crate::agent::{self, Ev, Handle, Kind, McpLaunch, SessionOpts};
use crate::config::Config;
use crate::edit::{self, Plan};
use crate::memory::{self, Memory};
use crate::readonly::classify;
use crate::run::{self, Outcome, RunOpts, Signals};
use crate::state::{self, Saved};
use crate::text::block::{
    ASK, BOX, BoxSpec, CARD, SPIN, approval_box, box_width, boxed, card_width, command_rows,
    fits_box, left_room, note_lines, plural, title, under_hook, wrap,
};
use crate::text::diff::{self, Diff, DiffSpec, Head, MAX_ROWS};
use crate::text::message::{ANSI_MSG, Message, PLAIN_MSG, msg_width};
use crate::tools::{ToolCall, ToolReply, ToolRx, ToolTx};
use crate::ui::input::{Act, InputBox};
use crate::ui::term::{Chrome, Screen, Section, dim, size};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::style::{Color, Style};
use regex::Regex;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

#[path = "setup_card.rs"]
mod setup_card;
use setup_card::{Origin as SetupFrom, SetupOut};

pub struct Args {
    pub zle: bool,
    pub result: Option<PathBuf>,
    pub context: Option<PathBuf>,
    pub state: Option<PathBuf>,
    pub request: Option<String>,
    pub agent: Option<String>,
    /// `steve setup`: run the setup cards, then leave.
    pub setup: bool,
}

const R: &str = "\x1b[0m";
const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const MAG: &str = "\x1b[35m";
const RED: &str = "\x1b[31m";
const YEL: &str = "\x1b[33m";
const GRN: &str = "\x1b[32m";

/// The reply to a skipped ask_user question.
const SKIPPED: &str = "The user skipped the question. Do not ask it again in any form, in prose or with ask_user; say in one line that nothing was changed, and stop.";

static DELETES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(^|[\s;|&/])(rm|rmdir|unlink|srm|trash|shred)(\s|$)|-delete\b|\bbrew\s+(cleanup|autoremove|uninstall|remove|rm)\b|\btmutil\s+delete|\bdiskutil\s+(erase|zero|secureErase|reformat|deleteVolume|apfs\s+delete)").unwrap()
});

/// What the box gave back.
enum BoxOut {
    Send(String),
    Resume,
    Leave,
}

/// What a tool call means for the turn.
#[derive(PartialEq, Eq)]
enum Flow {
    Go,
    /// Stop the turn (Ctrl-C at an approval).
    Interrupt,
    /// Leave steve (Tab on a suggestion, Esc).
    Quit,
}

/// The user's answer to a diff box.
enum EditDecision {
    Yes,
    No(String),
    Cancel,
    Gone,
}

enum Decision {
    Run(String),
    No(String),
    Cancel,
    /// The agent stopped waiting for the answer (its tool call timed out or was
    /// cancelled): nothing runs.
    Gone,
}

pub struct App {
    scr: Screen,
    sig: Signals,
    cfg: Config,
    kind: Kind,
    model: String,
    handle: Option<Handle>,
    session: Option<String>,
    tool_tx: ToolTx,
    tool_rx: ToolRx,
    mcp: McpLaunch,
    run_dir: PathBuf,
    own_run_dir: bool,
    extra_dir: Option<PathBuf>,
    state_dir: Option<PathBuf>,
    cwd: PathBuf,
    context: Option<JoinHandle<String>>,
    sent_first: bool,
    input: InputBox,
    auto: bool,
    /// Yes to all file edits in this conversation (separate from `auto`, which is for
    /// commands: one never implies the other).
    auto_edits: bool,
    /// The last command that finished in this turn, while the agent has not yet
    /// answered after it. An interrupt right then (Esc just as a box closes) can make
    /// the CLI drop the result, so it is carried into the next message.
    last_run: Option<String>,
    /// What the next message starts with (see last_run).
    carry: Option<String>,
    /// When the user last typed ahead while the agent worked.
    typed_at: Option<Instant>,
    /// A resumed session that has not answered yet: if it fails, start a new one.
    unconfirmed: bool,
    /// The resumed session failed: send the message again in a new conversation.
    retry: bool,
    /// The shell context, once read (it leads the first message of a conversation).
    ctx: Option<String>,
    /// Where the answer to the tool call being shown goes; closed when the agent
    /// gives up on it.
    waiting: Option<oneshot::Sender<ToolReply>>,
    action: (&'static str, String),
    notes: Vec<String>,
    args: Args,
    /// What steve remembers (Atuin KV), once loaded.
    memory: Option<Memory>,
    /// The memory still loading.
    mem_task: Option<JoinHandle<Memory>>,
    /// The tools the user runs most (cached Atuin summary).
    habits: Vec<String>,
    /// The name to greet in the first box after the name card ("Hi Sam. Ask steve…").
    hello: Option<String>,
    /// Atuin did not answer a long wait (now or within the last day): later waits for
    /// memory are short, so a hung Atuin never slows every launch.
    mem_slow: bool,
    /// First-launch setup waited for a typed request: say so after the first turn
    /// (a line pushed earlier would move the request out of the live area).
    setup_waits: bool,
    /// The running agent has the memory (in its system prompt or a message); if not,
    /// the next message carries it.
    mem_in_prompt: bool,
}

/// The user's answer to a memory card.
enum Confirm {
    Yes,
    No,
    Cancel,
    Gone,
    NoTty,
}

/// How the first-launch name card ended.
enum NameOut {
    Done,
    /// The user typed a request, not a name (or typed ahead of the card).
    Request(String),
    Quit,
}

fn note(s: &str) -> String {
    format!("{DIM}{s}{R}")
}

/// The first box's placeholder, to fit in `w` columns: a greeting with the first word
/// of the user's name (once they gave it on the name card), then the hint.
fn greeting(name: Option<&str>, w: usize) -> String {
    use unicode_width::UnicodeWidthStr;
    const HINT: &str = "Ask steve: a command, a question or a task";
    const SHORT: &str = "Ask steve anything";
    let mut v = vec![];
    if let Some(n) = name.and_then(|n| n.split_whitespace().next()) {
        let n: String = n.chars().take(20).collect();
        v.push(format!("Hi {n}. {HINT}"));
        v.push(format!("Hi {n}. {SHORT}"));
    }
    v.push(HINT.into());
    v.push(SHORT.into());
    v.iter()
        .find(|s| s.width() <= w)
        .cloned()
        .unwrap_or_else(|| SHORT.into())
}

/// Text typed on the name card that is a request, not a name.
fn looks_like_request(t: &str) -> bool {
    let t = t.trim();
    let first = t.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    t.contains('?')
        || t.split_whitespace().count() > 4
        || matches!(
            first.as_str(),
            "how" | "what" | "why" | "where" | "when" | "which" | "can" | "could" | "show"
                | "find" | "list" | "fix" | "help" | "is" | "are" | "do" | "does" | "clean"
                | "delete" | "remove" | "check" | "run" | "make" | "explain" | "who"
                | "whoami" | "whats" | "what's" | "tell" | "give" | "get" | "open" | "search"
                | "set" | "install" | "update"
        )
}

/// history_search's arguments.
fn history_query(a: &Value) -> crate::atuin::Query {
    let st = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let authors = match a.get("authors") {
        Some(Value::Array(v)) => v.iter().filter_map(Value::as_str).map(String::from).collect(),
        Some(Value::String(s)) => s.split([',', ' ']).filter(|x| !x.is_empty()).map(String::from).collect(),
        _ => vec![],
    };
    crate::atuin::Query {
        text: st("query"),
        limit: a.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize,
        oldest: st("order").eq_ignore_ascii_case("oldest"),
        after: st("after"),
        before: st("before"),
        offset: a.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize,
        filter_mode: st("filter_mode"),
        authors,
        all_runs: a.get("all_runs").and_then(Value::as_bool),
        only_failed: a.get("only_failed").and_then(Value::as_bool).unwrap_or(false),
        exit: a.get("exit").and_then(Value::as_i64),
    }
}

/// The scrollback line for a history search: the words and any filters.
fn history_label(q: &crate::atuin::Query) -> String {
    let mut v = vec![];
    if !q.text.trim().is_empty() {
        v.push(q.text.trim().to_string());
    }
    if q.oldest {
        v.push("(oldest)".into());
    }
    if !q.after.is_empty() {
        v.push(format!("after {}", q.after.trim()));
    }
    if !q.before.is_empty() {
        v.push(format!("before {}", q.before.trim()));
    }
    if !q.filter_mode.is_empty() && q.filter_mode != "global" {
        v.push(format!("({})", q.filter_mode));
    }
    if q.only_failed {
        v.push("(failed)".into());
    }
    v.join(" ")
}

/// A line the user typed (or answered), for scrollback: a marker, then bold text
/// wrapped under itself.
fn user_line(t: &str) -> Vec<String> {
    marked(
        &format!("{MAG}›{R}"),
        &format!("{BOLD}{}{R}", crate::text::message::sanitize(t)),
    )
}

fn marked(mark: &str, text: &str) -> Vec<String> {
    let w = (size().0 as usize).saturating_sub(3).max(10);
    let mut out = vec![];
    for (i, l) in text.lines().flat_map(|l| wrap(l, w, true)).enumerate() {
        out.push(format!(
            "{} {l}",
            if i == 0 { mark.to_string() } else { " ".into() }
        ));
    }
    out
}

/// Keys typed ahead must not answer a card that just appeared. A key counts only once
/// the user has paused since the card showed or since their previous key. Until then
/// keys are dropped, or, when the user was typing ahead, go on into the reply box.
struct Settle {
    since: Instant,
    wait: Duration,
    busy: bool,
}

impl Settle {
    fn new(typed_at: Option<Instant>) -> Settle {
        let busy = typed_at.is_some_and(|t| t.elapsed() < Duration::from_secs(2));
        Settle {
            since: Instant::now(),
            wait: Duration::from_millis(if busy { 600 } else { 250 }),
            busy,
        }
    }

    /// True when this key may answer the card.
    fn ok(&mut self) -> bool {
        if self.since.elapsed() >= self.wait {
            return true;
        }
        self.since = Instant::now();
        false
    }
}

impl App {
    pub async fn new(args: Args) -> std::io::Result<App> {
        let tty = crossterm::tty::IsTty::is_tty(&std::io::stdout())
            && crossterm::tty::IsTty::is_tty(&std::io::stdin());
        let sig = Signals::new()?;
        let cfg = Config::load();
        let mut kind = cfg.start;
        if let Some(a) = args.agent.as_deref().and_then(Kind::parse) {
            kind = a;
        }
        let model = cfg.model(kind);
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let base = state::base_dir();
        state::private_dir(&base);
        state::gc(&base);
        let pid = std::process::id();
        let (run_dir, own) = match &args.state {
            Some(s) => (s.join(format!("r{pid}")), true),
            None => (base.join(format!("run-{pid}")), true),
        };
        let (tool_tx, tool_rx) = mpsc::unbounded_channel::<ToolCall>();
        let relay = crate::relay::start(&run_dir, tool_tx.clone())?;
        let exe = std::env::current_exe()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| "steve".into());
        let mcp = McpLaunch {
            exe,
            sock: relay.sock.to_string_lossy().into(),
            token_file: relay.token_file.to_string_lossy().into(),
        };
        let ctx_path = args.context.clone();
        let context = Some(tokio::spawn(async move {
            let raw = ctx_path
                .and_then(|p| std::fs::read_to_string(p).ok())
                .unwrap_or_default();
            let recent = crate::context::parse(&raw);
            let out = match recent.last() {
                Some(l) => crate::context::atuin_output(&l.id).await,
                None => None,
            };
            crate::context::render(&recent, out.as_deref())
        }));
        let scr = Screen::new(tty, args.zle)?;
        let mut notes = vec![];
        if let Some(e) = &cfg.error {
            notes.push(format!("{YEL}steve: {e}{R}"));
        }
        let mut input = InputBox::new("");
        input.set_placeholder("Ask steve: a command, a question or a task");
        // Memory loads while the terminal is set up; the habits come from a cache.
        let mem_task = Some(tokio::task::spawn_blocking(memory::load_atuin));
        let habits = crate::atuin::habits(&base);
        Ok(App {
            scr,
            sig,
            cfg,
            kind,
            model,
            handle: None,
            session: None,
            tool_tx,
            tool_rx,
            mcp,
            run_dir,
            own_run_dir: own,
            extra_dir: relay.extra_dir.clone(),
            state_dir: args.state.clone(),
            cwd,
            context,
            sent_first: false,
            input,
            auto: false,
            auto_edits: false,
            last_run: None,
            carry: None,
            typed_at: None,
            unconfirmed: false,
            retry: false,
            ctx: None,
            waiting: None,
            action: ("none", String::new()),
            notes,
            args,
            memory: None,
            mem_task,
            habits,
            hello: None,
            mem_slow: false,
            setup_waits: false,
            mem_in_prompt: false,
        })
    }

    // ---------- memory ----------

    /// Wait at most `limit` for the memory to load. A load that takes longer goes on;
    /// the next call waits again.
    async fn load_memory(&mut self, limit: Duration) -> bool {
        if self.memory.is_some() {
            return true;
        }
        let Some(t) = self.mem_task.as_mut() else {
            return false;
        };
        let limit = if self.mem_slow { limit.min(Duration::from_millis(40)) } else { limit };
        match tokio::time::timeout(limit, t).await {
            Ok(r) => {
                self.mem_task = None;
                let m = r.unwrap_or_default();
                self.memory_notice(m.on);
                if m.on {
                    let _ = std::fs::remove_file(state::base_dir().join("memory-slow"));
                }
                self.memory = Some(m);
                true
            }
            Err(_) => false,
        }
    }

    /// One dim notice when memory is off (Atuin installed but its KV store failed);
    /// shown once, until memory works again.
    fn memory_notice(&mut self, on: bool) {
        let marker = state::base_dir().join("memory-off-noticed");
        if on {
            let _ = std::fs::remove_file(marker);
        } else if crate::atuin::exe().is_some() && !marker.exists() {
            let _ = std::fs::write(&marker, "");
            self.notes.push(note(
                "memory is off: Atuin's KV store did not answer (steve works without it)",
            ));
        }
    }

    fn about(&self) -> crate::prompt::About {
        let m = self.memory.clone().unwrap_or_default();
        crate::prompt::About {
            memory: m.prompt(memory::PROMPT_CAP),
            habits: self.habits.clone(),
            // The remember rules go with the tools, whether or not the memory has
            // loaded yet; only a memory known to be off drops them.
            memory_on: match &self.memory {
                Some(m) => m.on,
                None => crate::atuin::exe().is_some(),
            },
        }
    }

    /// Change the memory on a blocking thread (each change is an `atuin kv` call).
    async fn with_memory<T: Send + 'static>(
        &mut self,
        f: impl FnOnce(&mut Memory, &mut memory::Atuin) -> T + Send + 'static,
    ) -> T {
        self.load_memory(Duration::from_secs(3)).await;
        let mut m = self.memory.clone().unwrap_or_default();
        let (m, r) = tokio::task::spawn_blocking(move || {
            let r = f(&mut m, &mut memory::Atuin);
            (m, r)
        })
        .await
        .expect("memory task");
        self.memory = Some(m);
        r
    }

    /// The first launch: ask what to call the user, before the request box. A local
    /// card, no model call. Enter saves, Esc skips (and steve does not ask again),
    /// Ctrl-C or a hangup leaves steve (and asks again next time). Keys typed ahead of
    /// the card, or a request typed into it, are the user's request, not a name.
    async fn ask_name(&mut self) -> NameOut {
        // Typed before the card showed: that is the request; ask the name next time.
        let mut ahead = false;
        while let Ok(ev) = self.scr.keys.rx.try_recv() {
            match ev {
                Event::Key(k) if k.kind != KeyEventKind::Release => {
                    ahead = true;
                    if let Act::Submit(t) = self.input.key(k)
                        && !t.trim().is_empty()
                    {
                        self.input.clear();
                        return NameOut::Request(t.trim().to_string());
                    }
                }
                Event::Paste(p) => {
                    ahead = true;
                    self.input.paste(&p);
                }
                _ => {}
            }
        }
        if ahead {
            return NameOut::Done;
        }
        let mut ib = InputBox::new("your name");
        let ch = Chrome {
            title: "steve".into(),
            sub: String::new(),
            hint: "Enter saves · Esc skips".into(),
            border: Style::new().fg(Color::Magenta),
        };
        let hi = format!("  {MAG}{BOLD}Hi, I'm steve.{R} What should I call you?");
        let shown = Instant::now();
        let answer = loop {
            self.scr.draw(std::slice::from_ref(&hi), Some((&ib, &ch)), &[]);
            tokio::select! {
                ev = self.scr.keys.rx.recv() => match ev {
                    Some(Event::Key(k)) if k.kind == KeyEventKind::Release => {}
                    Some(Event::Key(k)) if k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) => return NameOut::Quit,
                    // Still typing from before the card: the request box gets it.
                    Some(Event::Key(k)) if ib.text().is_empty() && shown.elapsed() < Duration::from_millis(300) => {
                        if let Act::Submit(t) = self.input.key(k)
                            && !t.trim().is_empty()
                        {
                            self.input.clear();
                            return NameOut::Request(t.trim().to_string());
                        }
                        return NameOut::Done;
                    }
                    Some(Event::Key(k)) => match ib.key(k) {
                        Act::Submit(t) if !t.trim().is_empty() => break Some(t),
                        Act::Cancel => break None,
                        _ => {}
                    },
                    Some(Event::Paste(p)) => ib.paste(&p),
                    Some(Event::Resize(..)) => { let _ = self.scr.resized(); }
                    None => return NameOut::Quit,
                    _ => {}
                },
                _ = self.sig.winch.recv() => { let _ = self.scr.resized(); }
                _ = self.sig.term.recv() => return NameOut::Quit,
                _ = self.sig.hup.recv() => return NameOut::Quit,
                _ = self.sig.int.recv() => {}
            }
        };
        match answer {
            Some(t) if looks_like_request(&t) => NameOut::Request(t.trim().to_string()),
            Some(name) => {
                let r = self
                    .with_memory(move |m, s| m.set_name(s, &name))
                    .await;
                match r {
                    Ok(n) => self.hello = Some(n),
                    Err(e) => self.notes.push(note(&format!("steve: {e}"))),
                }
                NameOut::Done
            }
            None => {
                self.with_memory(|m, s| m.skip_name(s)).await;
                NameOut::Done
            }
        }
    }

    /// Keys typed before a card could show go into the request box (Enter makes them
    /// the request). True when there is a request now.
    fn typed_ahead(&mut self) -> bool {
        while let Ok(ev) = self.scr.keys.rx.try_recv() {
            self.type_ahead(ev);
        }
        self.args.request.is_some() || !self.input.text().trim().is_empty()
    }

    /// One key typed ahead of a card, into the request box. True when there is a
    /// request now (text in the box, or one sent with Enter); arrows, Tab or Enter on an
    /// empty box are not typing.
    fn type_ahead(&mut self, ev: Event) -> bool {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                if let Act::Submit(t) = self.input.key(k)
                    && !t.trim().is_empty()
                {
                    self.input.clear();
                    self.args.request = Some(t.trim().to_string());
                }
            }
            Event::Paste(p) => self.input.paste(&p),
            _ => {}
        }
        self.args.request.is_some() || !self.input.text().trim().is_empty()
    }

    /// /memory: what steve remembers.
    async fn show_memory(&mut self) {
        self.load_memory(Duration::from_secs(3)).await;
        let m = self.memory.clone().unwrap_or_default();
        let mut lines = vec![];
        if m.on {
            lines.push(format!("  {BOLD}steve remembers{R} {DIM}· synced through Atuin{R}"));
        }
        for l in m.listing() {
            lines.push(format!("    {DIM}{}{R}", crate::text::message::sanitize(&l)));
        }
        if m.on && !m.facts.is_empty() {
            lines.push(note("  /forget N removes one"));
        }
        self.scr.push(Section::Tool, lines);
    }

    /// /forget N
    async fn forget_cmd(&mut self, which: &str) {
        let w = which.to_string();
        let r = self.with_memory(move |m, s| m.forget(s, &w)).await;
        let line = match r {
            Ok(t) => note(&format!("  ✓ forgot: {}", one_line(&t))),
            Err(e) => format!("  {YEL}{}{R}", one_line(&e)),
        };
        self.scr.push(Section::Tool, vec![line]);
    }

    // ---------- backend ----------

    fn start_backend(&mut self, resume: Option<String>) {
        if let Some(h) = self.handle.take() {
            h.close();
        }
        if self.kind.path().is_none() {
            self.notes.push(format!(
                "{RED}steve: {} is not installed{R}",
                self.kind.binary()
            ));
            return;
        }
        let home = state::agent_home(self.kind.name());
        state::private_dir(&home);
        self.mem_in_prompt = self.memory.is_some();
        let o = SessionOpts {
            cwd: self.cwd.clone(),
            system: crate::prompt::system(
                &self.cwd.to_string_lossy(),
                self.kind == Kind::Claude,
                &self.about(),
            ),
            resume: resume.clone(),
            model: self.model.clone(),
            effort: self.cfg.effort(self.kind),
            extra_args: self.cfg.args(self.kind),
            home,
            run_dir: self.run_dir.clone(),
            mcp: self.mcp.clone(),
            tools: self.tool_tx.clone(),
        };
        self.unconfirmed = resume.is_some();
        self.session = resume;
        match agent::start(self.kind, o) {
            Ok(h) => self.handle = Some(h),
            Err(e) => self.notes.push(format!("{RED}steve: {e}{R}")),
        }
    }

    /// Remember the session for ↑, once a message went to it (agents that report an
    /// id at startup must not replace the last conversation with an empty one).
    fn save(&self) {
        if !self.sent_first || self.unconfirmed {
            return;
        }
        if let (Some(dir), Some(s)) = (&self.state_dir, &self.session) {
            state::save_session(
                dir,
                &Saved {
                    agent: self.kind.name().into(),
                    model: self.model.clone(),
                    session: s.clone(),
                    cwd: self.cwd.to_string_lossy().into(),
                },
            );
        }
    }

    fn chrome(&self, hint: &str) -> Chrome {
        let mut sub = short_model(&self.model);
        if self.kind.experimental().is_some() {
            sub.push_str(" · experimental");
        }
        Chrome {
            title: format!("steve · {}", self.kind.name()),
            sub,
            hint: hint.into(),
            border: dim(),
        }
    }

    fn note_setup_waits(&mut self) {
        if std::mem::take(&mut self.setup_waits) {
            self.notes
                .push(note("setup waits for the next launch · /setup opens it"));
        }
    }

    fn flush_notes(&mut self) {
        if !self.notes.is_empty() {
            let n = std::mem::take(&mut self.notes);
            self.scr.push(
                Section::Tool,
                n.into_iter().map(|s| format!("  {s}")).collect(),
            );
        }
    }

    fn switch(&mut self, k: Kind, model: Option<String>) {
        self.kind = k;
        self.model = model.unwrap_or_else(|| self.cfg.model(k));
        self.sent_first = false;
        self.auto = false;
        self.auto_edits = false;
        if let Some(why) = k.experimental() {
            self.notes
                .push(format!("{YEL}{} is experimental: {why}{R}", k.name()));
        }
        self.start_backend(None);
    }

    // ---------- main loop ----------

    pub async fn run(&mut self) -> i32 {
        if self.args.setup {
            if self.scr.tty {
                self.setup_flow(SetupFrom::Command).await;
            }
            return self.finish().await;
        }
        // Memory goes into the system prompt when it loads in time (a few ms with
        // Atuin on a local disk); otherwise the first message carries it, so a slow
        // Atuin never delays the agent. Until this Mac has seen a name (or a skip),
        // steve waits up to 3 s (Atuin's own timeout): the name card must come before
        // the box.
        // A wait that timed out within the last day (Atuin hung) is not repeated.
        let known = state::base_dir().join("name-known");
        let slow = state::base_dir().join("memory-slow");
        self.mem_slow = std::fs::metadata(&slow)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|e| e < Duration::from_secs(24 * 3600)));
        let wait = if known.exists() || self.mem_slow { 40 } else { 3000 };
        let t0 = Instant::now();
        let loaded = self.load_memory(Duration::from_millis(wait)).await;
        let off = !self.memory.as_ref().is_some_and(|m| m.on);
        if wait >= 3000 && (!loaded || off && t0.elapsed() > Duration::from_secs(1)) {
            self.mem_slow = true;
            let _ = std::fs::write(&slow, "");
        }
        if self.scr.tty
            && self.args.request.is_none()
            && self.memory.as_ref().is_some_and(Memory::should_ask_name)
        {
            match self.ask_name().await {
                NameOut::Quit => return self.finish().await,
                NameOut::Request(t) => self.args.request = Some(t),
                NameOut::Done => {}
            }
        }
        if self
            .memory
            .as_ref()
            .is_some_and(|m| m.name.is_some() || m.skipped)
        {
            let _ = std::fs::write(&known, "");
        }
        // No config file yet: pick the agent and model (once; Esc skips for good). A
        // request typed ahead goes first; setup waits for a launch without one.
        if self.scr.tty
            && self.args.request.is_none()
            && !crate::config::config_path().exists()
            && !state::base_dir().join("setup-skipped").exists()
        {
            if self.typed_ahead() {
                self.setup_waits = true;
            } else {
                match self.setup_flow(SetupFrom::First).await {
                    SetupOut::Quit => return self.finish().await,
                    SetupOut::Deferred => self.setup_waits = true,
                    _ => {}
                }
            }
        }
        self.start_backend(None);
        if !self.scr.tty {
            return self.run_plain().await;
        }
        let mut first = true;
        if let Some(r) = self.args.request.take() {
            self.flush_notes();
            if self.send(r, true).await {
                return self.finish().await;
            }
            first = false;
            self.note_setup_waits();
        }
        loop {
            self.flush_notes();
            match self.ask_box(first).await {
                BoxOut::Leave => break,
                BoxOut::Resume => {
                    if let Some(s) = self.state_dir.as_deref().and_then(state::load_session) {
                        if let Some(k) = Kind::parse(&s.agent) {
                            self.kind = k;
                            self.model = s.model.clone();
                        }
                        self.start_backend(Some(s.session.clone()));
                        self.scr.pending = vec![note(&format!(
                            "↺ continuing the last conversation ({} · {})",
                            self.kind.name(),
                            self.model
                        ))];
                    }
                    first = false;
                }
                BoxOut::Send(text) => {
                    if self.slash(&text).await {
                        continue;
                    }
                    if self.send(text, first).await {
                        break;
                    }
                    first = false;
                    self.note_setup_waits();
                }
            }
        }
        self.finish().await
    }

    /// /agent NAME, /model NAME, /setup, /memory, /forget N, /undo. True when the text
    /// was one of these.
    async fn slash(&mut self, text: &str) -> bool {
        let t = text.trim();
        let (cmd, arg) = t
            .split_once(' ')
            .map(|(a, b)| (a, b.trim()))
            .unwrap_or((t, ""));
        match cmd {
            "/agent" => {
                match Kind::parse(arg) {
                    Some(k) if k.path().is_some() => self.switch(k, None),
                    _ => {
                        let names: Vec<&str> =
                            agent::installed().iter().map(|k| k.name()).collect();
                        self.notes.push(format!("agents: {}", names.join(", ")));
                    }
                }
                true
            }
            "/model" if !arg.is_empty() => {
                let k = self.kind;
                self.switch(k, Some(arg.to_string()));
                true
            }
            "/setup" if arg.is_empty() => {
                if let SetupOut::Saved(k, m) = self.setup_flow(SetupFrom::Slash).await {
                    self.switch(k, Some(m));
                }
                true
            }
            "/memory" if arg.is_empty() => {
                self.show_memory().await;
                true
            }
            "/forget" if !arg.is_empty() => {
                self.forget_cmd(arg).await;
                true
            }
            "/forget" => {
                self.notes.push(note("usage: /forget N (the number /memory shows)"));
                true
            }
            "/undo" if arg.is_empty() => {
                self.undo_cmd().await;
                true
            }
            _ => false,
        }
    }

    /// Send a message and run the turn. True when steve should leave.
    async fn send(&mut self, text: String, first: bool) -> bool {
        let lines = user_line(&text);
        if first && !self.scr.pushed {
            // Stays in the live area: a quick Tab leaves the screen as it was.
            self.scr.pending.extend(lines);
        } else {
            self.scr.push(Section::User, lines);
        }
        self.input.remember(&text);
        self.input.clear();
        if self.handle.is_none() {
            let resume = self.session.clone();
            self.start_backend(resume);
        }
        let quit = self.deliver(&text).await;
        if !std::mem::take(&mut self.retry) {
            return quit;
        }
        // A resumed conversation that is gone (claude cleans up old transcripts):
        // forget it and start a new one with the same message.
        if let Some(h) = self.handle.take() {
            h.close();
        }
        self.unconfirmed = false;
        self.session = None;
        self.sent_first = false;
        if let Some(dir) = &self.state_dir {
            let _ = std::fs::remove_file(dir.join("session.json"));
        }
        self.scr.push(
            Section::Tool,
            vec![format!(
                "  {YEL}could not continue that conversation; starting a new one{R}"
            )],
        );
        self.start_backend(None);
        self.deliver(&text).await
    }

    /// The message to the agent (the shell context leads a conversation's first one),
    /// then the turn.
    async fn deliver(&mut self, text: &str) -> bool {
        // The agent started before the memory loaded: the memory leads this message.
        // Enter waits for it at most 250 ms; a later load goes with the next message.
        let mut mem = String::new();
        if !self.mem_in_prompt {
            let wait = Duration::from_millis(if self.sent_first { 0 } else { 250 });
            if self.load_memory(wait).await {
                self.mem_in_prompt = true;
                mem = self.about().memory;
            } else if !self.sent_first && self.mem_task.is_some() {
                // Still loading: the agent must not say there are no notes.
                mem = crate::prompt::MEMORY_LOADING.to_string();
            }
        }
        let msg = if self.sent_first {
            if mem.is_empty() {
                text.to_string()
            } else {
                format!("{mem}\n{text}")
            }
        } else {
            if self.ctx.is_none() {
                let c = match self.context.take() {
                    Some(j) => tokio::time::timeout(Duration::from_secs(3), j)
                        .await
                        .ok()
                        .and_then(|r| r.ok())
                        .unwrap_or_default(),
                    None => String::new(),
                };
                self.ctx = Some(c);
            }
            let mut ctx = self.ctx.clone().unwrap_or_default();
            if !mem.is_empty() {
                ctx = format!("{mem}\n{ctx}");
            }
            crate::prompt::first_message(&ctx, text)
        };
        let msg = match self.carry.take() {
            Some(c) => format!("{c}\n{msg}"),
            None => msg,
        };
        let Some(h) = &self.handle else {
            self.flush_notes();
            return false;
        };
        self.sent_first = true;
        h.send(msg);
        self.turn().await
    }

    async fn ask_box(&mut self, first: bool) -> BoxOut {
        let can_resume = first
            && self
                .state_dir
                .as_deref()
                .and_then(state::load_session)
                .is_some();
        let hint = if first {
            format!(
                "Enter send{} · ^T agent · Esc cancel",
                if can_resume {
                    " · ↑ last conversation"
                } else {
                    ""
                }
            )
        } else {
            "Enter send · empty Enter or Esc leaves".into()
        };
        loop {
            let ph = if first {
                greeting(self.hello.as_deref(), (size().0 as usize).saturating_sub(8))
            } else {
                "Reply, or press Enter to go back to the shell".into()
            };
            self.input.set_placeholder(&ph);
            let ch = self.chrome(&hint);
            self.scr.draw(&[], Some((&self.input, &ch)), &[]);
            tokio::select! {
                ev = self.scr.keys.rx.recv() => {
                    let Some(ev) = ev else { return BoxOut::Leave };
                    match ev {
                        Event::Key(k) => match self.input.key(k) {
                            Act::Submit(t) => {
                                if !t.trim().is_empty() {
                                    self.input.remember(t.trim());
                                    self.input.clear();
                                    return BoxOut::Send(t.trim().to_string());
                                }
                                if !first { return BoxOut::Leave; }
                            }
                            Act::Cancel => return BoxOut::Leave,
                            Act::UpEmpty if can_resume => return BoxOut::Resume,
                            Act::NextAgent => {
                                let list = agent::installed();
                                if let Some(i) = list.iter().position(|k| *k == self.kind) {
                                    let k = list[(i + 1) % list.len()];
                                    self.switch(k, None);
                                }
                            }
                            _ => {}
                        },
                        Event::Paste(s) => self.input.paste(&s),
                        Event::Resize(..) => { let _ = self.scr.resized(); }
                        _ => {}
                    }
                }
                ev = recv(&mut self.handle) => self.idle_event(ev),
                _ = self.sig.winch.recv() => { let _ = self.scr.resized(); }
                _ = self.sig.term.recv() => return BoxOut::Leave,
                _ = self.sig.hup.recv() => return BoxOut::Leave,
                // In raw mode Ctrl-C is a key; a SIGINT here is left over from a
                // command's Ctrl-C (or sent from outside), and must not close steve.
                _ = self.sig.int.recv() => {}
            }
            self.flush_notes();
        }
    }

    /// Events while nobody waits for a turn (a prewarmed CLI that failed, a session id).
    fn idle_event(&mut self, ev: Option<Ev>) {
        match ev {
            Some(Ev::Session(id)) => {
                self.session = Some(id);
                self.save();
            }
            Some(Ev::Notice(n)) => self.notes.push(format!("{YEL}{n}{R}")),
            Some(Ev::Exited(why)) => {
                self.handle = None;
                if std::mem::take(&mut self.unconfirmed) {
                    // The conversation to resume is gone: the next message starts anew.
                    self.session = None;
                    self.sent_first = false;
                    self.notes.push(format!(
                        "{YEL}could not continue that conversation; your next message starts a new one{R}"
                    ));
                    return;
                }
                self.notes.push(format!(
                    "{RED}steve: {} stopped: {}{R}",
                    self.kind.name(),
                    one_line(&why)
                ));
            }
            None => self.handle = None,
            _ => {}
        }
    }

    // ---------- a turn ----------

    async fn turn(&mut self) -> bool {
        let mut msg: Option<Message> = None;
        let mut label = "thinking".to_string();
        let mut interrupted = false;
        let mut stop_at: Option<Instant> = None;
        let mut n = 0usize;
        let mut tick = tokio::time::interval(Duration::from_millis(80));
        let cols = || msg_width(Some(size().0));
        self.last_run = None;
        self.input
            .set_placeholder("steve is working; you can type ahead");
        loop {
            if self.scr.tty {
                let spin = format!("{MAG}{}{R} {DIM}{label}{R}", SPIN[n % SPIN.len()]);
                let ch = self.chrome("Esc stops the agent");
                self.scr.draw(&[spin], Some((&self.input, &ch)), &[]);
            }
            tokio::select! {
                // Text before a tool call is shown before the tool's card.
                biased;
                ev = recv(&mut self.handle) => {
                    let Some(ev) = ev else {
                        self.end_msg(&mut msg);
                        self.notes.push(format!("{RED}steve: the agent went away{R}"));
                        self.handle = None;
                        self.flush_notes();
                        return false;
                    };
                    match ev {
                        Ev::Session(id) => { self.session = Some(id); self.save(); }
                        Ev::TextStart => { self.end_msg(&mut msg); if !interrupted { msg = Some(Message::new(if self.scr.tty { ANSI_MSG } else { PLAIN_MSG }, cols())); } }
                        Ev::Text(t) => {
                            if !interrupted { self.last_run = None; }
                            if msg.is_none() && !interrupted {
                                msg = Some(Message::new(if self.scr.tty { ANSI_MSG } else { PLAIN_MSG }, cols()));
                            }
                            if let Some(m) = msg.as_mut() {
                                self.unconfirmed = false;
                                let started = m.started();
                                m.cols = cols();
                                let rows = m.feed(&t);
                                if started { self.scr.push_more(rows) } else { self.scr.push(Section::Msg, rows) }
                            }
                        }
                        Ev::TextEnd => { self.end_msg(&mut msg); label = "working".into(); }
                        Ev::Thinking => label = "thinking".into(),
                        Ev::Tool(s) => { self.last_run = None; self.end_msg(&mut msg); self.scr.push(Section::Tool, vec![note(&format!("  · {}", one_line(&s)))]); label = "working".into(); }
                        Ev::ToolFailed(s) => self.scr.push(Section::Tool, vec![note(&format!("    ✗ {}", one_line(&s)))]),
                        Ev::Denied(s) => self.scr.push(Section::Tool, vec![format!("  {YEL}⊘ refused the agent's own tool:{R} {DIM}{}{R}", one_line(&s))]),
                        Ev::Retry(s) => label = format!("{s} · Esc stops"),
                        Ev::Notice(s) => self.scr.push(Section::Tool, vec![format!("  {YEL}{}{R}", one_line(&s))]),
                        Ev::TurnEnd { error, interrupted: was } => {
                            self.end_msg(&mut msg);
                            // claude: "No conversation found with session ID: …"
                            if self.unconfirmed && !interrupted && error.as_deref().is_some_and(|e| {
                                let e = e.to_ascii_lowercase();
                                e.contains("no conversation") || e.contains("session") && e.contains("not found")
                            }) {
                                self.retry = true;
                                return false;
                            }
                            if error.is_none() { self.unconfirmed = false; self.save(); }
                            if let Some(e) = error && !interrupted { self.scr.push(Section::Tool, vec![format!("  {RED}{}{R}", one_line(&e))]); }
                            if interrupted || was { self.scr.push(Section::Tool, vec![note("  interrupted")]); }
                            return false;
                        }
                        Ev::Exited(why) => {
                            self.end_msg(&mut msg);
                            self.handle = None;
                            if self.unconfirmed && !interrupted {
                                self.retry = true;
                                return false;
                            }
                            if !interrupted { self.scr.push(Section::Tool, vec![format!("  {RED}steve: the agent stopped: {}{R}", one_line(&why))]); }
                            return false;
                        }
                    }
                }
                call = self.tool_rx.recv() => {
                    let Some(call) = call else { continue };
                    if call.reply.is_closed() { continue; }
                    self.end_msg(&mut msg);
                    self.unconfirmed = false;
                    self.waiting = Some(call.reply);
                    let (reply, flow) = self.tool(&call.name, &call.args).await;
                    self.last_run = finished_run(&call.name, &call.args, &reply);
                    if let Some(tx) = self.waiting.take() { let _ = tx.send(reply); }
                    match flow {
                        Flow::Go => label = "thinking".into(),
                        Flow::Interrupt => {
                            self.carry = self.last_run.take();
                            interrupted = true;
                            stop_at = Some(Instant::now());
                            if let Some(h) = &self.handle { h.interrupt(); }
                        }
                        Flow::Quit => {
                            if let Some(h) = &self.handle { h.interrupt(); }
                            return true;
                        }
                    }
                }
                ev = self.scr.keys.rx.recv() => {
                    match ev {
                        Some(Event::Key(k)) if is_stop(&k) => {
                            if interrupted { return true; }
                            self.carry = self.last_run.take();
                            interrupted = true;
                            stop_at = Some(Instant::now());
                            self.end_msg(&mut msg);
                            label = "stopping".into();
                            if let Some(h) = &self.handle { h.interrupt(); }
                        }
                        Some(Event::Key(k)) if k.code != KeyCode::Enter && k.code != KeyCode::Tab => { self.typed_at = Some(Instant::now()); self.input.key(k); }
                        Some(Event::Paste(s)) => self.input.paste(&s),
                        Some(Event::Resize(..)) => { let _ = self.scr.resized(); }
                        _ => {}
                    }
                }
                _ = tick.tick() => {
                    n += 1;
                    // An agent that does not stop when asked: give up on this turn.
                    if let Some(t) = stop_at && t.elapsed() > Duration::from_secs(8) {
                        self.end_msg(&mut msg);
                        self.scr.push(Section::Tool, vec![note("  interrupted")]);
                        let resume = self.session.clone();
                        self.start_backend(resume);
                        return false;
                    }
                }
                _ = self.sig.winch.recv() => { let _ = self.scr.resized(); }
                _ = self.sig.term.recv() => return true,
                _ = self.sig.hup.recv() => return true,
                // On a terminal Ctrl-C arrives as a key; a SIGINT is left over from a
                // command's Ctrl-C. Without one, it stops the agent.
                _ = self.sig.int.recv(), if !self.scr.tty => {
                    if interrupted { return true; }
                    self.carry = self.last_run.take();
                    interrupted = true;
                    stop_at = Some(Instant::now());
                    if let Some(h) = &self.handle { h.interrupt(); }
                }
            }
        }
    }

    fn end_msg(&mut self, msg: &mut Option<Message>) {
        if let Some(mut m) = msg.take() {
            let started = m.started();
            let rows = m.end();
            if started {
                self.scr.push_more(rows)
            } else {
                self.scr.push(Section::Msg, rows)
            }
        }
    }

    // ---------- tools ----------

    async fn tool(&mut self, name: &str, args: &Value) -> (ToolReply, Flow) {
        let s = |k: &str| {
            args.get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        match name {
            "run" => {
                self.tool_run(s("command").trim().to_string(), s("why"))
                    .await
            }
            "remember" => self.tool_remember(&s("fact"), &s("kind")).await,
            "forget" => self.tool_forget(&s("fact")).await,
            "history_search" => (self.tool_history(history_query(args)).await, Flow::Go),
            "history_stats" => (self.tool_history_stats(history_query(args)).await, Flow::Go),
            "history_output" => (self.tool_history_output(&s("id")).await, Flow::Go),
            "suggest_command" => {
                self.tool_suggest(s("command").trim().to_string(), s("explanation"))
                    .await
            }
            "ask_user" => self.tool_ask(args).await,
            "edit_file" | "write_file" => self.tool_edit(name, args).await,
            _ => (ToolReply::err(format!("unknown tool {name}")), Flow::Go),
        }
    }

    /// The agent's remember: the user confirms each fact first (Enter saves), so text
    /// the agent read in command output or files cannot plant a lasting note.
    async fn tool_remember(&mut self, fact: &str, kind: &str) -> (ToolReply, Flow) {
        let name = kind == "name";
        let checked = if name {
            memory::check_name(fact)
        } else {
            memory::check_fact(fact)
        };
        let t = match checked {
            Ok(t) => t,
            Err(e) => return (ToolReply::err(e), Flow::Go),
        };
        self.load_memory(Duration::from_secs(3)).await;
        if !self.memory.as_ref().is_some_and(|m| m.on) {
            return (
                ToolReply::err("Memory is off: Atuin is missing or its KV store did not answer."),
                Flow::Go,
            );
        }
        let shown = if name { format!("name: {t}") } else { t.clone() };
        match self.confirm_memory("remember?", &shown, "Enter saves · Esc drops").await {
            Confirm::Yes => {}
            Confirm::No => return (ToolReply::ok("The user chose not to save it. Do not save it again in other words."), Flow::Go),
            Confirm::Cancel => return (ToolReply::ok("The user pressed Ctrl-C. Nothing was saved. Stop and wait for the user."), Flow::Interrupt),
            Confirm::Gone => return (ToolReply::ok("Cancelled; nothing was saved."), Flow::Go),
            Confirm::NoTty => return (ToolReply::ok("There is no terminal to confirm with the user, so nothing was saved."), Flow::Go),
        }
        let r = self
            .with_memory(move |m, s| {
                if name {
                    m.set_name(s, &t).map(|n| format!("name: {n}"))
                } else {
                    m.remember(s, &t)
                        .map(|i| format!("{i}. {}", m.facts[i - 1].text))
                }
            })
            .await;
        match r {
            Ok(saved) => {
                self.scr.push(
                    Section::Tool,
                    vec![note(&format!("  ✓ remembered: {}", one_line(&saved)))],
                );
                (
                    ToolReply::ok(format!("Saved ({saved}). The user can list it with /memory.")),
                    Flow::Go,
                )
            }
            Err(e) => (ToolReply::err(e), Flow::Go),
        }
    }

    /// The agent's forget, confirmed by the user like remember.
    async fn tool_forget(&mut self, which: &str) -> (ToolReply, Flow) {
        self.load_memory(Duration::from_secs(3)).await;
        let m = self.memory.clone().unwrap_or_default();
        let t = match m.preview_forget(which) {
            Ok(t) => t,
            Err(e) => return (ToolReply::err(e), Flow::Go),
        };
        match self.confirm_memory("forget?", &t, "Enter forgets · Esc keeps").await {
            Confirm::Yes => {}
            Confirm::No => return (ToolReply::ok("The user chose to keep it."), Flow::Go),
            Confirm::Cancel => return (ToolReply::ok("The user pressed Ctrl-C. Nothing was forgotten. Stop and wait for the user."), Flow::Interrupt),
            Confirm::Gone => return (ToolReply::ok("Cancelled; nothing was forgotten."), Flow::Go),
            Confirm::NoTty => return (ToolReply::ok("There is no terminal to confirm with the user, so nothing was forgotten."), Flow::Go),
        }
        let w = which.to_string();
        let r = self
            .with_memory(move |m, s| m.forget(s, &w).map(|t| (t, m.listing())))
            .await;
        match r {
            Ok((t, list)) => {
                self.scr.push(
                    Section::Tool,
                    vec![note(&format!("  ✓ forgot: {}", one_line(&t)))],
                );
                (
                    ToolReply::ok(format!(
                        "Forgot: {t}. What is left, renumbered:\n{}",
                        list.join("\n")
                    )),
                    Flow::Go,
                )
            }
            Err(e) => (ToolReply::err(e), Flow::Go),
        }
    }

    /// A one-key card for a change to memory: Enter (or y) yes, Esc (or n) no. Keys
    /// typed before it settles never answer it.
    async fn confirm_memory(&mut self, head: &str, text: &str, foot: &str) -> Confirm {
        if !self.scr.tty {
            return Confirm::NoTty;
        }
        self.scr.keys.drain();
        let mut settle = Settle::new(self.typed_at);
        let text = crate::text::message::sanitize(text);
        let card = |foot: &str| {
            let w = card_width(Some(size().0));
            boxed(BoxSpec {
                head: &format!("{MAG}{BOLD}{head}{R}"),
                right: "",
                rows: wrap(&text, w - 4, true),
                foot,
                foot_right: "",
                w,
                st: &CARD,
            })
        };
        let done = |mark: &str| {
            let w = card_width(Some(size().0));
            vec![format!("  {mark}{R} {DIM}{}{R}", crate::text::block::trunc(&one_line(&text), w as i64 - 4).s)]
        };
        loop {
            self.scr.draw(&card(&format!("{DIM}{foot}{R}")), None, &[]);
            let k = tokio::select! {
                ev = self.scr.keys.rx.recv() => match ev {
                    Some(Event::Key(k)) if k.kind != KeyEventKind::Release => k,
                    Some(Event::Resize(..)) => { let _ = self.scr.resized(); continue }
                    None => return Confirm::Cancel,
                    _ => continue,
                },
                _ = self.sig.winch.recv() => { let _ = self.scr.resized(); continue }
                _ = self.sig.term.recv() => return Confirm::Cancel,
                _ = self.sig.hup.recv() => return Confirm::Cancel,
                _ = gone(&mut self.waiting) => return Confirm::Gone,
            };
            let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
            let what = if head.starts_with("forget") { "kept" } else { "not saved" };
            if ctrl && k.code == KeyCode::Char('c') {
                self.scr.push(Section::Tool, done(&format!("{RED}✗{R}{DIM} {what}:")));
                return Confirm::Cancel;
            }
            if !settle.ok() {
                self.swallow(k, settle.busy, None);
                continue;
            }
            match k.code {
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => return Confirm::Yes,
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                    self.scr.push(Section::Tool, done(&format!("{RED}✗{R}{DIM} {what}:")));
                    return Confirm::No;
                }
                _ => {}
            }
        }
    }

    async fn tool_history(&mut self, q: crate::atuin::Query) -> ToolReply {
        self.scr.push(
            Section::Tool,
            vec![note(&format!("  · history search {}", one_line(&history_label(&q))))],
        );
        match tokio::task::spawn_blocking(move || crate::atuin::search(&q)).await {
            Ok(Ok(s)) => ToolReply::ok(s),
            Ok(Err(e)) => ToolReply::err(e),
            Err(_) => ToolReply::err("history search failed."),
        }
    }

    async fn tool_history_stats(&mut self, q: crate::atuin::Query) -> ToolReply {
        let counting = crate::atuin::counts_something(&q);
        let label = if counting {
            format!("  · history count {}", one_line(&history_label(&q)))
        } else {
            "  · history stats".to_string()
        };
        self.scr.push(Section::Tool, vec![note(label.trim_end())]);
        let job = move || {
            if counting {
                crate::atuin::count(&q)
            } else {
                crate::atuin::stats()
            }
        };
        match tokio::task::spawn_blocking(job).await {
            Ok(Ok(s)) => ToolReply::ok(s),
            Ok(Err(e)) => ToolReply::err(e),
            Err(_) => ToolReply::err("history stats failed."),
        }
    }

    async fn tool_history_output(&mut self, id: &str) -> ToolReply {
        self.scr.push(
            Section::Tool,
            vec![note(&format!("  · history output {}", one_line(id)))],
        );
        match crate::atuin::output_of(id.trim()).await {
            Ok(s) => ToolReply::ok(s),
            Err(e) => ToolReply::err(e),
        }
    }

    /// Run a command in a block, with the agent's note (`why`) on the line above it.
    async fn exec(
        &mut self,
        cmd: &str,
        why: &str,
        read_only: bool,
        whole: bool,
    ) -> (String, bool) {
        let hook = self.note_above(why);
        let o = RunOpts {
            read_only,
            whole,
            timeout: if read_only && self.cfg.timeout == 0 {
                run::READ_ONLY_LIMIT
            } else {
                self.cfg.timeout
            },
            cwd: self.cwd.clone(),
            intent: why.to_string(),
            hook,
        };
        let r = match run::run(&mut self.scr, &mut self.sig, cmd, o).await {
            Outcome::Done(s) => (s, false),
            Outcome::Quit(s) => (s, true),
        };
        self.take_typeahead();
        r
    }

    /// Keys typed while a read-only command ran: letters and edits go into the reply
    /// box (never Enter, Esc or Tab, so they cannot answer a card or stop the turn).
    fn take_typeahead(&mut self) {
        let evs = std::mem::take(&mut self.scr.typeahead);
        let mut any = false;
        for ev in evs {
            match ev {
                Event::Key(k)
                    if k.kind != KeyEventKind::Release
                        && matches!(k.code, KeyCode::Char(_) | KeyCode::Backspace)
                        && !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    self.input.key(k);
                    any = true;
                }
                Event::Paste(t) => {
                    self.input.paste(&t);
                    any = true;
                }
                _ => {}
            }
        }
        if any {
            self.typed_at = Some(Instant::now());
        }
    }

    /// The note line that goes right above a run block (one section with it). Without
    /// a terminal it is a plain line, never cut.
    /// The note above a run block, in its own section that the block joins. With a
    /// terminal wide enough for a box, the note ends in a `│` that the box's `╰─▶`
    /// picks up; true when it does. Without a terminal it is plain and never cut.
    fn note_above(&mut self, why: &str) -> bool {
        let (lines, hook) = self.note_rows(why);
        if lines.is_empty() {
            return false;
        }
        self.scr.push(Section::Note, lines);
        hook
    }

    /// The note's lines (see note_above), and whether they end in a hook.
    fn note_rows(&self, why: &str) -> (Vec<String>, bool) {
        let cols = size().0;
        let hook = self.scr.tty && fits_box(Some(cols));
        let w = if !self.scr.tty {
            usize::MAX / 4
        } else if hook {
            box_width(Some(cols))
        } else {
            (cols as usize).saturating_sub(3).max(8)
        };
        let lines = note_lines(why, w, &BOX, hook);
        let hook = hook && !lines.is_empty();
        (lines, hook)
    }

    async fn tool_run(&mut self, cmd: String, why: String) -> (ToolReply, Flow) {
        if cmd.is_empty() {
            return (ToolReply::err("Empty command."), Flow::Go);
        }
        let v = classify(&cmd);
        if v.ok() || self.auto {
            let (out, quit) = self.exec(&cmd, &why, v.ok(), !v.ok()).await;
            return (ToolReply::ok(out), if quit { Flow::Quit } else { Flow::Go });
        }
        let reason = ask_reason(&v);
        if !self.scr.tty {
            self.note_above(&why);
            self.scr.push(
                Section::Tool,
                vec![
                    format!("  ⏵ {cmd}"),
                    format!("    asks because: {reason} (no terminal: not run)"),
                ],
            );
            return (
                ToolReply::ok(
                    "There is no terminal to ask the user for approval. The command did not run.",
                ),
                Flow::Go,
            );
        }
        let d = self.approve(&cmd, &why, &reason).await;
        self.decided(&cmd, &why, d, "").await
    }

    /// Carry out what the user decided in the approval box. `lead` starts the reply
    /// when the command ran.
    /// The run block gets `why` as its note; the approval box that showed it is gone.
    async fn decided(
        &mut self,
        cmd: &str,
        why: &str,
        d: Decision,
        lead: &str,
    ) -> (ToolReply, Flow) {
        match d {
            Decision::Cancel => (
                ToolReply::ok(
                    "The user pressed Ctrl-C. The command did not run. Stop and wait for the user.",
                ),
                Flow::Interrupt,
            ),
            Decision::Gone => (ToolReply::ok("Cancelled; the command did not run."), Flow::Go),
            Decision::No(r) => (
                ToolReply::ok(format!(
                    "The user chose not to run this command. {}",
                    if r.is_empty() {
                        "They gave no reason. Do not retry it in another form; ask what they want instead.".to_string()
                    } else {
                        format!("Their reason: {r}")
                    }
                )),
                Flow::Go,
            ),
            Decision::Run(c) => {
                let prefix = if c != cmd {
                    format!("The user edited the command. It ran as: {c}\n")
                } else {
                    String::new()
                };
                let (out, quit) = self.exec(&c, why, false, true).await;
                (
                    ToolReply::ok(format!("{lead}{prefix}{out}")),
                    if quit { Flow::Quit } else { Flow::Go },
                )
            }
        }
    }

    /// A key that came while a card was settling: letters go on into the reply box,
    /// so typing ahead is kept but never answers the card.
    fn swallow(&mut self, k: KeyEvent, busy: bool, into: Option<&mut InputBox>) {
        self.typed_at = Some(Instant::now());
        let plain = busy
            && matches!(k.code, KeyCode::Char(_) | KeyCode::Backspace)
            && !k.modifiers.contains(KeyModifiers::CONTROL)
            && k.kind != KeyEventKind::Release;
        if plain {
            match into {
                Some(ib) => {
                    ib.key(k);
                }
                None => {
                    self.input.key(k);
                }
            }
        }
    }

    /// The approval box. Keys typed before it appeared are thrown away, and keys that
    /// follow typing too closely go to the reply box (see Settle).
    async fn approve(&mut self, cmd: &str, why: &str, reason: &str) -> Decision {
        self.scr.keys.drain();
        let mut settle = Settle::new(self.typed_at);
        let deletes = DELETES.is_match(cmd);
        let clean = |s: &str| crate::text::message::sanitize(s);
        let (why, reason) = (clean(why), clean(reason));
        let prompt = if size().0 >= 56 {
            format!(
                "  {DIM}run it?{R} {BOLD}y{R}{DIM}/Enter yes · {R}{BOLD}n{R}{DIM} no · {R}{BOLD}e{R}{DIM} edit · {R}{BOLD}a{R}{DIM} yes to all{R}"
            )
        } else {
            format!("  {DIM}run it?{R} {BOLD}y n e a{R}")
        };
        // A box taller than the live area goes to scrollback whole first; the live
        // area then shows its end and the keys, so no line that would run is hidden.
        let mut tall = false;
        loop {
            let w = card_width(Some(size().0));
            let full = approval_box(cmd, &why, &reason, deletes, w, &ASK, "");
            if !tall && !self.scr.fits(full.len(), None, 1) {
                tall = true;
                self.scr.push(Section::Tool, full.clone());
            }
            let lines = if tall {
                approval_tail(cmd, &reason, deletes, w)
            } else {
                full
            };
            self.scr.draw(&lines, None, std::slice::from_ref(&prompt));
            let record = |mark: &str, text: &str| -> Vec<String> {
                if tall {
                    vec![format!("  {mark}{R}{DIM} {text}{R}")]
                } else {
                    approval_box(
                        cmd,
                        &why,
                        &reason,
                        deletes,
                        w,
                        &BOX,
                        &format!("{mark}{R}{DIM} {text}{R}"),
                    )
                }
            };
            let k = tokio::select! {
                ev = self.scr.keys.rx.recv() => match ev { Some(Event::Key(k)) if k.kind != KeyEventKind::Release => k, Some(Event::Resize(..)) => { let _ = self.scr.resized(); continue } None => return Decision::Cancel, _ => continue },
                _ = self.sig.winch.recv() => { let _ = self.scr.resized(); continue }
                _ = self.sig.term.recv() => return Decision::Cancel,
                _ = self.sig.hup.recv() => return Decision::Cancel,
                _ = gone(&mut self.waiting) => {
                    self.scr.push(Section::Tool, record(&format!("{RED}✗"), "the agent stopped waiting; not run"));
                    return Decision::Gone;
                }
            };
            let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
            if ctrl && k.code == KeyCode::Char('c') {
                self.scr
                    .push(Section::Tool, record(&format!("{RED}✗"), "cancelled"));
                return Decision::Cancel;
            }
            if !settle.ok() {
                self.swallow(k, settle.busy, None);
                continue;
            }
            match k.code {
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    return Decision::Run(cmd.to_string());
                }
                KeyCode::Char('a') | KeyCode::Char('A') if !ctrl => {
                    self.auto = true;
                    self.scr.push(
                        Section::Tool,
                        vec![note(
                            "  yes to all: steve stops asking in this conversation",
                        )],
                    );
                    return Decision::Run(cmd.to_string());
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.scr
                        .push(Section::Tool, record(&format!("{RED}✗"), "not run"));
                    let r = self
                        .line("why not? (Enter to skip)", "")
                        .await
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    if !r.is_empty() {
                        self.scr
                            .push_more(vec![format!("  {DIM}why not:{R} {}", one_line(&r))]);
                    }
                    return Decision::No(r);
                }
                KeyCode::Char('d') if ctrl => {
                    self.scr
                        .push(Section::Tool, record(&format!("{RED}✗"), "not run"));
                    return Decision::No(String::new());
                }
                KeyCode::Char('e') | KeyCode::Char('E') if !ctrl => {
                    if let Some(r) = self.line("edit the command, Enter runs it", cmd).await
                        && !r.trim().is_empty()
                    {
                        self.scr.push(Section::Tool, record("✎", "edited"));
                        return Decision::Run(r.trim().to_string());
                    }
                    settle = Settle::new(None);
                }
                _ => {}
            }
        }
    }

    // ---------- file edits ----------

    /// Where this shell's edit backups go (for /undo): the plugin's per-shell folder,
    /// or steve's own folder without the plugin.
    fn backups(&self) -> PathBuf {
        self.state_dir
            .clone()
            .unwrap_or_else(state::base_dir)
            .join("edits")
    }

    /// A diff box, under the note's hook when `why` is given: note lines, then the box.
    #[allow(clippy::too_many_arguments)]
    fn edit_view(
        &self,
        p: &Plan,
        d: &Diff,
        why: &str,
        tag: &str,
        st: &crate::text::block::Style,
        foot: &str,
        foot_right: &str,
        max_rows: Option<usize>,
        gap_note: &str,
    ) -> Vec<String> {
        let (mut lines, hook) = self.note_rows(why);
        let w = self.edit_width(why);
        let lead = if p.link {
            // Cut in the middle, so the file name (where the write goes) stays.
            let pre = "↪ follows the link to ";
            let room = w.saturating_sub(4 + crate::text::block::width(pre)).max(8);
            vec![format!(
                "{DIM}{pre}{}{R}",
                crate::stall::mid_trunc(&diff::shown(&edit::tilde(&p.target)), room)
            )]
        } else {
            vec![]
        };
        let b = diff::diff_box(DiffSpec {
            head: Head {
                path: &p.shown,
                new_file: p.is_new(),
                delete: p.new.is_none(),
                tag,
            },
            diff: d,
            lead,
            max_rows,
            gap_note,
            foot,
            foot_right,
            w,
            st,
        });
        lines.extend(if hook { under_hook(b, &BOX) } else { b });
        lines
    }

    /// The diff box's width: the card's, 4 columns less under the note's hook.
    fn edit_width(&self, why: &str) -> usize {
        let w = card_width(Some(size().0));
        if self.note_rows(why).1 { w.saturating_sub(4).max(20) } else { w }
    }

    /// Put the finished diff box (or, when the whole diff is already above, one line)
    /// into scrollback with its footer. The box is whole: the user saw all of it live
    /// (a longer one went to scrollback whole first), and under yes to all edits it is
    /// the only place the change is shown.
    #[allow(clippy::too_many_arguments)]
    fn edit_record(&mut self, p: &Plan, d: &Diff, why: &str, tag: &str, tall: bool, mark: &str, right: &str) {
        if tall {
            let counts = format!("+{} −{}", d.added, d.removed);
            let room = card_width(Some(size().0))
                .saturating_sub(crate::text::block::width(mark) + counts.len() + 4)
                .max(12);
            let path = crate::stall::mid_trunc(&diff::shown(&p.shown), room);
            self.scr.push(
                Section::Tool,
                vec![format!("  {mark}{R}{DIM} {path} {counts}{R}")],
            );
            return;
        }
        let right = if right.is_empty() {
            String::new()
        } else {
            format!("{DIM}{right}{R}")
        };
        let lines = self.edit_view(p, d, why, tag, &BOX, mark, &right, None, "");
        let k = if self.note_rows(why).0.is_empty() {
            Section::Tool
        } else {
            Section::Note
        };
        self.scr.push(k, lines);
    }

    /// The diff box with its keys. A diff longer than MAX_ROWS (or taller than the live
    /// area) goes to scrollback whole first, so nothing the user approves is hidden;
    /// the live area then shows its start and the keys. Returns the answer and whether
    /// the whole diff went to scrollback.
    async fn approve_edit(&mut self, p: &Plan, d: &Diff, why: &str, undo: bool) -> (EditDecision, bool) {
        self.scr.keys.drain();
        let mut settle = Settle::new(self.typed_at);
        let tag = if undo { "undo" } else { "" };
        let wide = size().0 >= 56;
        let prompt = match (undo, wide) {
            (false, true) => format!(
                "  {DIM}apply it?{R} {BOLD}y{R}{DIM}/Enter yes · {R}{BOLD}n{R}{DIM} no · {R}{BOLD}a{R}{DIM} yes to all edits{R}"
            ),
            (false, false) => format!("  {DIM}apply it?{R} {BOLD}y n a{R}"),
            (true, true) => format!("  {DIM}undo it?{R} {BOLD}y{R}{DIM}/Enter yes · {R}{BOLD}n{R}{DIM} no{R}"),
            (true, false) => format!("  {DIM}undo it?{R} {BOLD}y n{R}"),
        };
        let mut tall = false;
        loop {
            let full = self.edit_view(p, d, why, tag, &ASK, "", "", None, "");
            // Rows as drawn: under the hook the box is narrower and lines wrap more.
            let long = diff::rows(d, self.edit_width(why).saturating_sub(4), &ASK).len() > MAX_ROWS;
            if !tall && (long || !self.scr.fits(full.len(), None, 1)) {
                tall = true;
                let whole = self.edit_view(p, d, why, tag, &BOX, "", "", None, "");
                let k = if self.note_rows(why).0.is_empty() { Section::Tool } else { Section::Note };
                self.scr.push(k, whole);
            }
            let lines = if tall {
                let mut v = vec![];
                for max in (1..=MAX_ROWS).rev() {
                    v = self.edit_view(p, d, "", tag, &ASK, "", "", Some(max), "(the whole diff is above)");
                    if self.scr.fits(v.len(), None, 1) {
                        break;
                    }
                }
                v
            } else {
                full
            };
            self.scr.draw(&lines, None, std::slice::from_ref(&prompt));
            let k = tokio::select! {
                ev = self.scr.keys.rx.recv() => match ev { Some(Event::Key(k)) if k.kind != KeyEventKind::Release => k, Some(Event::Resize(..)) => { let _ = self.scr.resized(); continue } None => return (EditDecision::Cancel, tall), _ => continue },
                _ = self.sig.winch.recv() => { let _ = self.scr.resized(); continue }
                _ = self.sig.term.recv() => return (EditDecision::Cancel, tall),
                _ = self.sig.hup.recv() => return (EditDecision::Cancel, tall),
                _ = gone(&mut self.waiting) => {
                    self.edit_record(p, d, why, tag, tall, &format!("{RED}✗"), "");
                    self.scr.push_more(vec![note("  the agent stopped waiting; not applied")]);
                    return (EditDecision::Gone, tall);
                }
            };
            let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
            let not = if undo { "kept as it is" } else { "not applied" };
            if ctrl && k.code == KeyCode::Char('c') {
                self.edit_record(p, d, why, tag, tall, &format!("{RED}✗ cancelled"), "");
                return (EditDecision::Cancel, tall);
            }
            if !settle.ok() {
                self.swallow(k, settle.busy, None);
                continue;
            }
            match k.code {
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    return (EditDecision::Yes, tall);
                }
                KeyCode::Char('a') | KeyCode::Char('A') if !ctrl && !undo => {
                    self.auto_edits = true;
                    self.scr.push(
                        Section::Tool,
                        vec![note(
                            "  yes to all edits: steve stops asking about file edits in this conversation (commands still ask)",
                        )],
                    );
                    return (EditDecision::Yes, tall);
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.edit_record(p, d, why, tag, tall, &format!("{RED}✗ {not}"), "");
                    if undo {
                        return (EditDecision::No(String::new()), tall);
                    }
                    let r = self
                        .line("why not? (Enter to skip)", "")
                        .await
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    if !r.is_empty() {
                        self.scr
                            .push_more(vec![format!("  {DIM}why not:{R} {}", one_line(&r))]);
                    }
                    return (EditDecision::No(r), tall);
                }
                KeyCode::Char('d') if ctrl => {
                    self.edit_record(p, d, why, tag, tall, &format!("{RED}✗ {not}"), "");
                    return (EditDecision::No(String::new()), tall);
                }
                _ => {}
            }
        }
    }

    /// edit_file and write_file: refuse what steve never edits, show the diff, apply
    /// only what the user approved.
    async fn tool_edit(&mut self, name: &str, args: &Value) -> (ToolReply, Flow) {
        let path = args.get("path").and_then(Value::as_str).unwrap_or("");
        let why = args
            .get("why")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let plan = if name == "edit_file" {
            let edits: Vec<edit::Replace> = args
                .get("edits")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|e| edit::Replace {
                    old: e.get("old").and_then(Value::as_str).unwrap_or("").to_string(),
                    new: e.get("new").and_then(Value::as_str).unwrap_or("").to_string(),
                })
                .collect();
            edit::prepare_edit(path, &edits, &self.cwd)
        } else {
            match args.get("content").and_then(Value::as_str) {
                Some(c) => edit::prepare_write(path, c, &self.cwd),
                None => Err("No content given.".to_string()),
            }
        };
        let p = match plan {
            Ok(p) => p,
            Err(e) => {
                // The reason names the file.
                self.scr.push(
                    Section::Tool,
                    vec![format!("  {YEL}⊘ not edited:{R} {DIM}{}{R}", one_line(&e))],
                );
                return (ToolReply::err(e), Flow::Go);
            }
        };
        let d = diff::diff(p.old.as_deref().unwrap_or(""), p.new.as_deref().unwrap_or(""));
        if !self.scr.tty {
            let lines = self.edit_view(&p, &d, &why, "", &BOX, "✗ not applied (no terminal to ask)", "", None, "");
            self.scr.push(Section::Tool, lines);
            return (
                ToolReply::ok("There is no terminal to ask the user for approval. The file was not changed."),
                Flow::Go,
            );
        }
        let (dec, tall) = if self.auto_edits {
            (EditDecision::Yes, false)
        } else {
            self.approve_edit(&p, &d, &why, false).await
        };
        match dec {
            EditDecision::Yes => {
                let started = Instant::now();
                match edit::apply(&p, Some(&self.backups())) {
                    Ok(()) => {
                        let mark = if self.auto_edits {
                            format!("{GRN}✓ applied{R}{DIM} · yes to all edits")
                        } else {
                            format!("{GRN}✓ applied")
                        };
                        self.edit_record(&p, &d, &why, "", tall, &mark, "/undo restores it");
                        if let Some(rec) = crate::atuin::Record::start(&format!("edit {}", p.shown), &self.cwd, &why) {
                            rec.end(0, started.elapsed());
                        }
                        let link = if p.link {
                            format!(" (through the link; {} was written)", edit::tilde(&p.target))
                        } else {
                            String::new()
                        };
                        (
                            ToolReply::ok(format!(
                                "Applied: {}{link}, {}. The user can undo it with /undo.",
                                p.shown,
                                diff::counts(&d)
                            )),
                            Flow::Go,
                        )
                    }
                    Err(e) => {
                        let changed = e == edit::CHANGED;
                        let mark = format!("{RED}✗ not applied: {}", one_line(&e));
                        self.edit_record(&p, &d, &why, "", tall, &mark, "");
                        let text = if changed {
                            format!("Not applied: {} {}. Read it again and redo the edit against its current contents.", p.shown, edit::CHANGED)
                        } else {
                            format!("Not applied: {e}")
                        };
                        (ToolReply::err(text), Flow::Go)
                    }
                }
            }
            EditDecision::No(r) => (
                ToolReply::ok(format!(
                    "The user chose not to apply this edit to {}; the file was not changed. {}",
                    p.shown,
                    if r.is_empty() {
                        "They gave no reason. Do not make the same change another way (a command, sed or a redirect); ask what they want instead.".to_string()
                    } else {
                        format!("Their reason: {r}")
                    }
                )),
                Flow::Go,
            ),
            EditDecision::Cancel => (
                ToolReply::ok("The user pressed Ctrl-C. The file was not changed. Stop and wait for the user."),
                Flow::Interrupt,
            ),
            EditDecision::Gone => (ToolReply::ok("Cancelled; the file was not changed."), Flow::Go),
        }
    }

    /// /undo: put back the file steve's last edit in this shell changed (a file it
    /// created is removed), after showing that change as a diff.
    async fn undo_cmd(&mut self) {
        let dir = self.backups();
        let Some((n, m)) = edit::last(&dir) else {
            self.scr.push(
                Section::Tool,
                vec![note("  nothing to undo: steve has not edited a file in this shell")],
            );
            return;
        };
        let p = match edit::undo_plan(&dir, n, &m) {
            Ok(p) => p,
            Err(e) => {
                if e.contains("already as it was") {
                    edit::drop_backup(&dir, n);
                }
                self.scr.push(
                    Section::Tool,
                    vec![format!("  {YEL}cannot undo:{R} {DIM}{}{R}", one_line(&e))],
                );
                return;
            }
        };
        let d = diff::diff(p.old.as_deref().unwrap_or(""), p.new.as_deref().unwrap_or(""));
        let why = "Restoring the file as it was before steve's edit";
        let (dec, tall) = self.approve_edit(&p, &d, why, true).await;
        if !matches!(dec, EditDecision::Yes) {
            return;
        }
        match edit::apply(&p, None) {
            Ok(()) => {
                edit::drop_backup(&dir, n);
                let mark = if p.new.is_none() {
                    format!("{GRN}✓ undone: removed")
                } else {
                    format!("{GRN}✓ undone")
                };
                self.edit_record(&p, &d, why, "undo", tall, &mark, "");
                let msg = format!(
                    "(The user undid your last edit of {} with /undo; the file is as it was before that edit.)",
                    p.shown
                );
                self.carry = Some(match self.carry.take() {
                    Some(c) => format!("{c}\n{msg}"),
                    None => msg,
                });
            }
            Err(e) => {
                let mark = format!("{RED}✗ not undone: {}", one_line(&e));
                self.edit_record(&p, &d, why, "undo", tall, &mark, "");
            }
        }
    }

    /// A one-off line of input in the box. None on Esc or Ctrl-C.
    async fn line(&mut self, title: &str, prefill: &str) -> Option<String> {
        let mut ib = InputBox::new("");
        ib.set_text(prefill);
        let ch = Chrome {
            title: title.into(),
            sub: String::new(),
            hint: "Enter ok · Esc back".into(),
            border: Style::new().fg(Color::Yellow),
        };
        loop {
            self.scr.draw(&[], Some((&ib, &ch)), &[]);
            tokio::select! {
                ev = self.scr.keys.rx.recv() => match ev {
                    Some(Event::Key(k)) => match ib.key(k) {
                        Act::Submit(t) => return Some(t),
                        Act::Cancel => return None,
                        _ => {}
                    },
                    Some(Event::Paste(s)) => ib.paste(&s),
                    Some(Event::Resize(..)) => { let _ = self.scr.resized(); }
                    None => return None,
                    _ => {}
                },
                _ = self.sig.winch.recv() => { let _ = self.scr.resized(); }
                _ = self.sig.term.recv() => return None,
                _ = self.sig.hup.recv() => return None,
                _ = gone(&mut self.waiting) => return None,
            }
        }
    }

    /// The suggestion card. `short` shows only a pointer to the whole card in
    /// scrollback (for a card taller than the live area).
    fn suggestion_card(&self, cmd: &str, expl: &str, verdict: &str, foot: &str, short: bool) -> Vec<String> {
        let w = card_width(Some(size().0));
        // Air inside the frame, like the input box under it: two more columns on each
        // side, a blank row above and below, and one between the command, what it
        // does and the warning. A narrow terminal keeps the plain layout.
        let roomy = w >= 40;
        let (pad, inner) = if roomy { ("  ", w - 8) } else { ("", w - 4) };
        let mut parts: Vec<Vec<String>> = vec![if short {
            vec![format!("{DIM}↑ the whole command is in the card above{R}")]
        } else {
            command_rows(cmd, inner, &CARD)
        }];
        let e = crate::text::message::sanitize(expl);
        if !short && !e.trim().is_empty() {
            parts.push(wrap(&format!("{DIM}{}{R}", e.trim()), inner, true));
        }
        if !verdict.is_empty() {
            parts.push(wrap(verdict, inner, true));
        }
        let mut rows = Vec::new();
        if roomy {
            rows.push(String::new());
        }
        for (i, p) in parts.into_iter().enumerate() {
            if i > 0 && roomy {
                rows.push(String::new());
            }
            rows.extend(p.into_iter().map(|r| format!("{pad}{r}")));
        }
        if roomy {
            rows.push(String::new());
        }
        let head = format!("{MAG}{BOLD}suggested command{R}");
        boxed(BoxSpec {
            head: &head,
            right: "",
            rows,
            foot,
            foot_right: "",
            w,
            st: &CARD,
        })
    }

    async fn tool_suggest(&mut self, cmd: String, expl: String) -> (ToolReply, Flow) {
        if cmd.is_empty() {
            return (ToolReply::err("Empty command."), Flow::Go);
        }
        if !self.scr.tty {
            self.scr.push(
                Section::Msg,
                vec![
                    format!("  $ {cmd}"),
                    format!("    {}", crate::text::message::sanitize(&expl)),
                ],
            );
            self.action = ("edit", cmd);
            return (
                ToolReply::ok(
                    "Shown to the user, who has no terminal here and will copy it. Stop now.",
                ),
                Flow::Go,
            );
        }
        self.scr.keys.drain();
        let mut settle = Settle::new(self.typed_at);
        let v = classify(&cmd);
        let ro = v.ok();
        let reason = ask_reason(&v);
        let deletes = DELETES.is_match(&cmd);
        // Enter runs a read-only command at once. Anything else (it may change
        // something: brew install, sudo, sed -i) gets the approval box first.
        let direct = ro;
        let verdict = if ro {
            String::new()
        } else if deletes {
            format!(
                "{RED}{BOLD}deletes files{R}{DIM} · {}{R}",
                crate::text::message::sanitize(&reason)
            )
        } else {
            format!(
                "{DIM}asks before running: {}{R}",
                crate::text::message::sanitize(&reason)
            )
        };
        let mut ib = InputBox::new("or type a reply");
        let ch = Chrome {
            // A short form when the long one would be cut (50 columns).
            title: match (direct, card_width(Some(size().0)) >= 56) {
                (true, true) => "Tab puts it on your prompt · Enter runs it".into(),
                (false, true) => "Tab puts it on your prompt · Enter asks to run it".into(),
                (true, false) => "Tab: prompt · Enter: run".into(),
                (false, false) => "Tab: prompt · Enter: ask".into(),
            },
            sub: String::new(),
            hint: "Esc dismisses".into(),
            border: dim(),
        };
        let mut tall = false;
        loop {
            let card = self.suggestion_card(&cmd, &expl, &verdict, "", false);
            let iw = (card_width(Some(size().0)) as u16).saturating_sub(4);
            if !tall && !self.scr.fits(card.len(), Some(ib.height(iw)), 0) {
                tall = true;
                self.scr.push(Section::Tool, card.clone());
            }
            let mut live = if tall {
                self.suggestion_card(&cmd, &expl, &verdict, "", true)
            } else {
                card
            };
            // A blank row between the card and the reply box, when there is room.
            if self.scr.fits(live.len() + 1, Some(ib.height(iw)), 0) {
                live.push(String::new());
            }
            self.scr.draw(&live, Some((&ib, &ch)), &[]);
            let ev = tokio::select! {
                ev = self.scr.keys.rx.recv() => ev,
                _ = self.sig.winch.recv() => { let _ = self.scr.resized(); continue }
                _ = self.sig.term.recv() => return (ToolReply::ok("steve was closed."), Flow::Quit),
                _ = self.sig.hup.recv() => return (ToolReply::ok("steve was closed."), Flow::Quit),
                _ = gone(&mut self.waiting) => {
                    let card = self.suggestion_card(&cmd, &expl, &verdict, &format!("{DIM}the agent stopped waiting{R}"), tall);
                    self.scr.push(Section::Tool, card);
                    return (ToolReply::ok("Cancelled."), Flow::Go);
                }
            };
            if let Some(Event::Key(k)) = &ev
                && k.kind != KeyEventKind::Release
                && !settle.ok()
            {
                self.swallow(*k, settle.busy, Some(&mut ib));
                continue;
            }
            let record = |me: &Self, foot: &str| {
                me.suggestion_card(&cmd, &expl, &verdict, &format!("{DIM}{foot}{R}"), tall)
            };
            match ev {
                Some(Event::Key(k)) => match ib.key(k) {
                    Act::Tab if ib.is_empty() => {
                        self.action = ("edit", cmd.clone());
                        return (
                            ToolReply::ok(
                                "The user put the command on their shell prompt to edit or run it themselves. The conversation ends here.",
                            ),
                            Flow::Quit,
                        );
                    }
                    Act::Submit(t) if t.trim().is_empty() => {
                        let lead = "The user ran the command from the card. Comment briefly on the result.\n";
                        if direct {
                            let card = record(self, "run");
                            self.scr.push(Section::Tool, card);
                            // The card above already explains it: no note line.
                            let (out, quit) = self.exec(&cmd, "", ro, false).await;
                            return (
                                ToolReply::ok(format!("{lead}{out}")),
                                if quit { Flow::Quit } else { Flow::Go },
                            );
                        }
                        let d = self.approve(&cmd, &expl, &reason).await;
                        return self.decided(&cmd, &expl, d, lead).await;
                    }
                    Act::Submit(t) => {
                        let card = record(self, "not run");
                        self.scr.push(Section::Tool, card);
                        self.scr.push(Section::User, user_line(t.trim()));
                        self.input.remember(t.trim());
                        return (
                            ToolReply::ok(format!(
                                "The user did not run it. They replied: {}",
                                t.trim()
                            )),
                            Flow::Go,
                        );
                    }
                    Act::Cancel => {
                        // The card stays in scrollback (only Tab erases it in place),
                        // so a resumed conversation can still refer to it.
                        let card = record(self, "dismissed");
                        self.scr.push(Section::Tool, card);
                        return (
                            ToolReply::ok("The user dismissed the suggestion."),
                            Flow::Quit,
                        );
                    }
                    _ => {}
                },
                Some(Event::Paste(s)) => ib.paste(&s),
                Some(Event::Resize(..)) => {
                    let _ = self.scr.resized();
                }
                None => return (ToolReply::ok("steve was closed."), Flow::Quit),
                _ => {}
            }
        }
    }

    async fn tool_ask(&mut self, args: &Value) -> (ToolReply, Flow) {
        let q = crate::text::message::sanitize(args["question"].as_str().unwrap_or(""))
            .trim()
            .to_string();
        let opts: Vec<(String, String)> = args["options"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|o| {
                let l = o["label"].as_str().or(o.as_str()).unwrap_or("");
                (
                    crate::text::message::sanitize(l),
                    crate::text::message::sanitize(o["description"].as_str().unwrap_or("")),
                )
            })
            .filter(|(l, _)| !l.trim().is_empty())
            .take(8)
            .collect();
        let multi = args["multi_select"].as_bool().unwrap_or(false);
        let custom = args["allow_custom"].as_bool().unwrap_or(true);
        if q.is_empty() || opts.is_empty() {
            return (
                ToolReply::err("ask_user needs a question and 2-6 options."),
                Flow::Go,
            );
        }
        if !self.scr.tty {
            return (
                ToolReply::ok(
                    "There is no terminal to ask the user. Decide yourself, or say what you need in your reply.",
                ),
                Flow::Go,
            );
        }
        self.scr.keys.drain();
        let mut settle = Settle::new(self.typed_at);
        // Multi-select: Enter with nothing picked first explains, then answers "none".
        let mut none_armed = false;
        // A card taller than the live area shows descriptions only on the current row.
        let mut brief = false;
        let n = opts.len() + usize::from(custom);
        let mut cur = 0usize;
        let mut picked = vec![false; opts.len()];
        let mut typing: Option<InputBox> = None;
        let summary = |ans: &str| {
            marked(
                &format!("{MAG}?{R}"),
                &format!("{q} {DIM}→{R} {BOLD}{ans}{R}"),
            )
        };
        loop {
            let w = card_width(Some(size().0));
            let inner = w - 4;
            let mut rows: Vec<String> = wrap(&format!("{BOLD}{q}{R}"), inner, true);
            rows.push(String::new());
            for (i, (l, d)) in opts.iter().enumerate() {
                let here = i == cur && typing.is_none();
                let ptr = if here {
                    format!("{MAG}❯{R} ")
                } else {
                    "  ".into()
                };
                let mark = if multi {
                    if picked[i] {
                        format!("{MAG}◉{R} ")
                    } else {
                        "○ ".into()
                    }
                } else {
                    format!("{}. ", i + 1)
                };
                let label = if here {
                    format!("{BOLD}{l}{R}")
                } else {
                    l.clone()
                };
                let text = if d.is_empty() || (brief && !here) {
                    label
                } else {
                    format!("{label}  {DIM}{d}{R}")
                };
                for (j, part) in wrap(&text, inner.saturating_sub(6), true)
                    .into_iter()
                    .enumerate()
                {
                    rows.push(if j == 0 {
                        format!("{ptr}{mark}{part}")
                    } else {
                        format!("      {part}")
                    });
                }
            }
            if custom {
                let here = cur == opts.len();
                let ptr = if here {
                    format!("{MAG}❯{R} ")
                } else {
                    "  ".into()
                };
                rows.push(format!("{ptr}{DIM}✎ Type something else…{R}"));
            }
            let foot = if multi && none_armed {
                format!("{YEL}nothing selected{R}{DIM} · Space selects · Enter again answers none{R}")
            } else if multi {
                format!("{DIM}↑↓ move · Space select · Enter confirm · Esc skip{R}")
            } else {
                format!("{DIM}↑↓ or 1-{} · Enter choose · Esc skip{R}", opts.len())
            };
            let head = format!("{MAG}{BOLD}question{R}");
            let card = boxed(BoxSpec {
                head: &head,
                right: "",
                rows,
                foot: &foot,
                foot_right: "",
                w,
                st: &CARD,
            });
            let ch = Chrome {
                title: "your answer".into(),
                sub: String::new(),
                hint: "Enter send · Esc back".into(),
                border: Style::new().fg(Color::Magenta),
            };
            let ih = typing.as_ref().map(|ib| ib.height((w as u16).saturating_sub(4)));
            if !brief && !self.scr.fits(card.len(), ih, 0) {
                brief = true;
                continue;
            }
            match &typing {
                Some(ib) => self.scr.draw(&card, Some((ib, &ch)), &[]),
                None => self.scr.draw(&card, None, &[]),
            }
            let ev = tokio::select! {
                ev = self.scr.keys.rx.recv() => ev,
                _ = self.sig.winch.recv() => { let _ = self.scr.resized(); continue }
                _ = self.sig.term.recv() => return (ToolReply::ok("steve was closed."), Flow::Quit),
                _ = self.sig.hup.recv() => return (ToolReply::ok("steve was closed."), Flow::Quit),
                _ = gone(&mut self.waiting) => {
                    self.scr.push(Section::User, marked(&format!("{MAG}?{R}"), &format!("{q} {DIM}→ the agent stopped waiting{R}")));
                    return (ToolReply::ok("Cancelled."), Flow::Go);
                }
            };
            let Some(ev) = ev else {
                return (ToolReply::ok("steve was closed."), Flow::Quit);
            };
            if let Event::Key(k) = &ev
                && k.kind != KeyEventKind::Release
                && !(k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL))
                && !settle.ok()
            {
                self.swallow(*k, settle.busy, None);
                continue;
            }
            if let Some(ib) = typing.as_mut() {
                match ev {
                    Event::Key(k) => match ib.key(k) {
                        Act::Submit(t) if !t.trim().is_empty() => {
                            let t = t.trim().to_string();
                            self.scr.push(Section::User, summary(&t));
                            return (
                                ToolReply::ok(format!("The user typed their own answer: {t}")),
                                Flow::Go,
                            );
                        }
                        Act::Cancel => typing = None,
                        _ => {}
                    },
                    Event::Paste(s) => ib.paste(&s),
                    _ => {}
                }
                continue;
            }
            let Event::Key(k) = ev else {
                if let Event::Resize(..) = ev {
                    let _ = self.scr.resized();
                }
                continue;
            };
            if k.kind == KeyEventKind::Release {
                continue;
            }
            let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
            let choose = |cur: usize| -> Option<Vec<usize>> {
                if multi {
                    let v: Vec<usize> = picked
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| **p)
                        .map(|(i, _)| i)
                        .collect();
                    Some(v)
                } else {
                    Some(vec![cur])
                }
            };
            let mut chosen: Option<Vec<usize>> = None;
            match k.code {
                KeyCode::Up | KeyCode::Char('k') => cur = (cur + n - 1) % n,
                KeyCode::Down | KeyCode::Char('j') => cur = (cur + 1) % n,
                KeyCode::Char('p') if ctrl => cur = (cur + n - 1) % n,
                KeyCode::Char('n') if ctrl => cur = (cur + 1) % n,
                KeyCode::Char(c) if c.is_ascii_digit() && c != '0' => {
                    let i = c as usize - '1' as usize;
                    if i < opts.len() {
                        cur = i;
                        if multi {
                            picked[i] = !picked[i];
                        } else {
                            chosen = choose(i);
                        }
                    }
                }
                KeyCode::Char(' ') if cur < opts.len() => {
                    if multi {
                        picked[cur] = !picked[cur];
                    } else {
                        chosen = choose(cur);
                    }
                }
                KeyCode::Enter => {
                    if cur == opts.len() {
                        typing = Some(InputBox::new("your answer"));
                    } else {
                        chosen = choose(cur);
                        if chosen.as_ref().is_some_and(Vec::is_empty) && !none_armed {
                            none_armed = true;
                            chosen = None;
                        }
                    }
                }
                KeyCode::Esc | KeyCode::Char('q') => {
                    // The options stay in scrollback (dimmed), so what was skipped is
                    // still readable.
                    let labels: Vec<&str> = opts.iter().map(|(l, _)| l.trim()).collect();
                    let mut lines =
                        marked(&format!("{MAG}?{R}"), &format!("{q} {DIM}→ skipped{R}"));
                    lines.extend(marked(" ", &format!("{DIM}{}{R}", labels.join(" · "))));
                    self.scr.push(Section::User, lines);
                    return (
                        ToolReply::ok(SKIPPED),
                        Flow::Go,
                    );
                }
                KeyCode::Char('c') if ctrl => {
                    self.scr.push(
                        Section::User,
                        marked(&format!("{MAG}?{R}"), &format!("{q} {DIM}→ cancelled{R}")),
                    );
                    return (
                        ToolReply::ok(
                            "The user pressed Ctrl-C instead of answering. Stop and wait for the user.",
                        ),
                        Flow::Interrupt,
                    );
                }
                _ => {}
            }
            if k.code != KeyCode::Enter {
                none_armed = false;
            }
            if let Some(v) = chosen {
                if v.is_empty() {
                    self.scr.push(Section::User, summary("none"));
                    return (
                        ToolReply::ok("The user selected none of the options."),
                        Flow::Go,
                    );
                }
                let labels: Vec<String> = v.iter().map(|i| opts[*i].0.clone()).collect();
                self.scr.push(Section::User, summary(&labels.join(", ")));
                return (
                    ToolReply::ok(format!("The user chose: {}", labels.join(", "))),
                    Flow::Go,
                );
            }
        }
    }

    // ---------- without a terminal ----------

    async fn run_plain(&mut self) -> i32 {
        let mut req = self.args.request.take().unwrap_or_default();
        if req.trim().is_empty() {
            use std::io::Read;
            let _ = std::io::stdin().read_to_string(&mut req);
        }
        let req = req.trim().to_string();
        if req.is_empty() {
            eprintln!("usage: steve [request]   (or pipe the request in)");
            return 2;
        }
        self.flush_notes();
        self.send(req, true).await;
        self.finish().await
    }

    async fn finish(&mut self) -> i32 {
        if let Some(h) = self.handle.take() {
            h.close();
        }
        self.save();
        let placement = self.scr.finish();
        if let Some(p) = &self.args.result {
            state::write_result(p, placement, self.action.0, &self.action.1);
        } else if self.action.0 == "edit" && self.scr.tty {
            use std::io::Write;
            let _ = writeln!(std::io::stdout().lock(), "{}", self.action.1);
        }
        if self.own_run_dir {
            let _ = std::fs::remove_dir_all(&self.run_dir);
        }
        // Atuin history records still being written (a command that just ended).
        let wait = Duration::from_millis(if self.mem_slow { 200 } else { 1000 });
        let _ = tokio::task::spawn_blocking(move || crate::atuin::flush(wait)).await;
        if let Some(d) = &self.extra_dir {
            let _ = std::fs::remove_dir_all(d);
        }
        // Give the CLI a moment to read the last messages (tool result, interrupt).
        tokio::time::sleep(Duration::from_millis(30)).await;
        0
    }
}

/// For a run (or a suggestion the user ran) that finished: what the next message
/// says about it if the agent is stopped before it answers.
fn finished_run(name: &str, args: &Value, reply: &ToolReply) -> Option<String> {
    if !reply.is_error && matches!(name, "edit_file" | "write_file") && reply.text.starts_with("Applied: ") {
        return Some(format!("(Before you were stopped, your {name} call had already finished: {})", reply.text.trim()));
    }
    if reply.is_error || !matches!(name, "run" | "suggest_command") {
        return None;
    }
    let last = reply.text.trim_end().lines().last().unwrap_or("");
    if !(last.starts_with("[exit ") || last.starts_with("[stopped by ")) {
        return None;
    }
    let cmd = one_line(args.get("command").and_then(Value::as_str).unwrap_or(""));
    let t = reply.text.trim_end();
    let n = t.chars().count();
    let body = if n > 2000 {
        let head: String = t.chars().take(600).collect();
        let tail: String = t.chars().skip(n - 1400).collect();
        format!("{head}\n[... cut ...]\n{tail}")
    } else {
        t.to_string()
    };
    Some(format!(
        "(Before you were stopped, `{cmd}` had already finished. Its result:\n{body}\n)"
    ))
}

/// Resolves when the agent no longer waits for the tool call's answer.
async fn gone(w: &mut Option<oneshot::Sender<ToolReply>>) {
    match w {
        Some(tx) => tx.closed().await,
        None => std::future::pending().await,
    }
}

async fn recv(h: &mut Option<Handle>) -> Option<Ev> {
    match h {
        Some(h) => h.rx.recv().await,
        None => std::future::pending().await,
    }
}

fn is_stop(k: &KeyEvent) -> bool {
    k.kind != KeyEventKind::Release
        && (k.code == KeyCode::Esc
            || (k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL)))
}

/// Why the classifier wants to ask.
fn ask_reason(v: &crate::readonly::Verdict) -> String {
    match v {
        crate::readonly::Verdict::Ask(r) => r.clone(),
        _ => String::new(),
    }
}

/// The end of an approval box whose whole is in scrollback right above it.
fn approval_tail(cmd: &str, reason: &str, deletes: bool, w: usize) -> Vec<String> {
    let st = &ASK;
    let t = title(cmd, left_room(w, ""), st);
    let n = cmd.split('\n').count();
    let mut rows = vec![format!(
        "{DIM}↑ the whole command{} is in the box above{R}",
        if n > 1 { format!(" ({})", plural(n, "line")) } else { String::new() }
    )];
    let tail = if deletes {
        format!("{RED}{BOLD}deletes files{R}{DIM} · asks because: {reason}{R}")
    } else {
        format!("{DIM}asks because: {reason}{R}")
    };
    rows.extend(wrap(&tail, w - 4, true));
    boxed(BoxSpec {
        head: &t.s,
        right: "",
        rows,
        foot: "",
        foot_right: "",
        w,
        st,
    })
}

fn one_line(s: &str) -> String {
    let s = crate::text::message::sanitize(s);
    let l = s
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    l.chars().take(300).collect()
}

/// A model id as people say it: `claude-haiku-5-5` is "haiku 5.5",
/// `claude-sonnet-5` is "sonnet 5". Anything else is shown as given.
pub fn short_model(m: &str) -> String {
    let Some(rest) = m.strip_prefix("claude-") else {
        return m.to_string();
    };
    let mut parts = rest.split('-');
    let Some(family) = parts.next() else {
        return m.to_string();
    };
    let nums: Vec<&str> = parts.collect();
    let numeric = |p: &&str| !p.is_empty() && p.len() <= 2 && p.bytes().all(|b| b.is_ascii_digit());
    if nums.is_empty() || nums.len() > 2 || !nums.iter().all(numeric) {
        return m.to_string();
    }
    format!("{family} {}", nums.join("."))
}

#[cfg(test)]
mod short_model_tests {
    use super::{finished_run, greeting, looks_like_request, short_model};
    use crate::tools::ToolReply;
    use serde_json::json;

    #[test]
    fn a_finished_run_is_carried() {
        let a = json!({"command": "ls -la build"});
        let r = ToolReply::ok("a.o\nb.o\n[exit 0, 0.1s]");
        let c = finished_run("run", &a, &r).unwrap();
        assert!(c.starts_with("(Before you were stopped, `ls -la build` had already finished."));
        assert!(c.contains("a.o\nb.o\n[exit 0, 0.1s]"));
        // Not run: nothing to carry.
        assert!(finished_run("run", &a, &ToolReply::ok("The user chose not to run this command.")).is_none());
        assert!(finished_run("ask_user", &a, &r).is_none());
        assert!(finished_run("run", &a, &ToolReply::err("[exit 0]")).is_none());
        // An applied edit is carried; a refused one is not.
        let e = finished_run("edit_file", &a, &ToolReply::ok("Applied: ~/x.txt, 1 line added, 0 removed.")).unwrap();
        assert!(e.contains("your edit_file call had already finished: Applied: ~/x.txt"), "{e}");
        assert!(finished_run("edit_file", &a, &ToolReply::ok("The user chose not to apply this edit")).is_none());
        let long = format!("{}\n[exit 1, 2.0s]", "x".repeat(5000));
        let c = finished_run("suggest_command", &a, &ToolReply::ok(long)).unwrap();
        assert!(c.len() < 2300 && c.contains("[... cut ...]") && c.contains("[exit 1, 2.0s]"));
    }

    #[test]
    fn skipping_a_question_ends_it() {
        assert!(super::SKIPPED.contains("Do not ask it again in any form"));
        assert!(super::SKIPPED.contains("nothing was changed"));
        assert!(!super::SKIPPED.contains("ask in a different way"));
    }

    #[test]
    fn names() {
        assert_eq!(short_model("claude-haiku-5-5"), "haiku 5.5");
        assert_eq!(short_model("claude-sonnet-5"), "sonnet 5");
        assert_eq!(short_model("claude-opus-4-8"), "opus 4.8");
        assert_eq!(short_model("sonnet"), "sonnet");
        assert_eq!(short_model("gpt-6-luna"), "gpt-6-luna");
        assert_eq!(short_model("claude-opus-4-5-20251101"), "claude-opus-4-5-20251101");
    }

    #[test]
    fn greeting_fits() {
        let full = "Hi Chase. Ask steve: a command, a question or a task";
        assert_eq!(greeting(Some("Chase"), 80), full);
        assert_eq!(greeting(Some("Chase"), 42), "Hi Chase. Ask steve anything");
        assert_eq!(greeting(None, 42), "Ask steve: a command, a question or a task");
        assert_eq!(greeting(None, 30), "Ask steve anything");
        let g = greeting(Some("Alexandria Ocasio-Cortez the Third of Many"), 80);
        assert_eq!(g, "Hi Alexandria. Ask steve: a command, a question or a task");
    }

    #[test]
    fn requests_are_not_names() {
        for t in ["how do I flush dns", "flush dns?", "find big files in downloads now", "Show disk",
                  "who am i", "whoami", "whats my ip", "what's my ip", "tell me a joke", "install jq",
                  "update brew", "open finder", "get my ip", "search logs", "set a timer", "give me space"] {
            assert!(looks_like_request(t), "{t}");
        }
        for t in ["Chase", "Sam", "Mary Ann", "Dr. Who", "Getty", "Opal", "Tellis"] {
            assert!(!looks_like_request(t), "{t}");
        }
    }
}
