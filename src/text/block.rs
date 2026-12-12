//! Box layout for command runs: pure functions from output text, width and state to
//! lines of terminal text. The UI does the drawing; this file never writes.
//! A port of block.ts.
//!
//! ```text
//!   ╭─ $ du -sh ~/Library/* | sort -rh ───────────── ⠹ 12.4s ─╮
//!   │  74G  Library/Application Support                        │
//!   ╰─ ✓ exit 0 · 25 lines · 54.1s ────────────────────────────╯
//! ```
//!
//! Command output keeps its SGR colors (ESC [ … m) and loses every other escape
//! sequence and control character, so it can never move the cursor or break a border.

use regex::Regex;
use std::sync::LazyLock;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub border: &'static str,
    pub reset: &'static str,
    pub dim: &'static str,
    pub bold: &'static str,
    pub nobold: &'static str,
    pub red: &'static str,
    pub green: &'static str,
    pub yellow: &'static str,
    pub cyan: &'static str,
    pub nocolor: &'static str,
}

pub const PLAIN: Style = Style {
    border: "",
    reset: "",
    dim: "",
    bold: "",
    nobold: "",
    red: "",
    green: "",
    yellow: "",
    cyan: "",
    nocolor: "",
};

pub const fn ansi_style(border: &'static str) -> Style {
    Style {
        border,
        reset: "\x1b[0m",
        dim: "\x1b[2m",
        bold: "\x1b[1m",
        nobold: "\x1b[22m",
        red: "\x1b[31m",
        green: "\x1b[32m",
        yellow: "\x1b[33m",
        cyan: "\x1b[36m",
        nocolor: "\x1b[39m",
    }
}

/// Dim borders for command boxes.
pub const BOX: Style = ansi_style("\x1b[2m");
/// Yellow borders for approvals.
pub const ASK: Style = ansi_style("\x1b[33m");
/// Magenta borders for steve's own cards (suggestions, questions).
pub const CARD: Style = ansi_style("\x1b[35m");

// ---------- tokens ----------

/// CSI, then OSC/DCS/SOS/PM/APC strings, then nF (ESC ( B and the like), then any
/// other two-byte escape (ESC 7, ESC 8, ESC =, ESC M, …).
pub static ESC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b[\]PX^_][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[ -/]+[0-~]|\x1b[0-~]").unwrap()
});
static SGR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\x1b\[[0-9;:]*m$").unwrap());
/// Controls other than tab, newline and CR, plus bidi overrides and other invisible marks.
static BAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f\u{200e}\u{200f}\u{202a}-\u{202e}\u{2060}\u{2066}-\u{2069}\u{feff}\u{034f}\u{061c}\u{115f}\u{1160}\u{17b4}\u{17b5}\u{180b}-\u{180e}\u{3164}\u{ffa0}\u{e0000}-\u{e007f}\u{e0100}-\u{e01ef}]")
        .unwrap()
});

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Sgr(String),
    Nl,
    Cr,
    Tab,
    G(String, usize),
}

impl Tok {
    pub fn kind(&self) -> &'static str {
        match self {
            Tok::Sgr(_) => "sgr",
            Tok::Nl => "nl",
            Tok::Cr => "cr",
            Tok::Tab => "tab",
            Tok::G(..) => "g",
        }
    }
}

/// Display width of one grapheme (wide CJK and emoji are 2).
pub fn gw(g: &str) -> usize {
    UnicodeWidthStr::width(g)
}

/// Display width of a string with SGR codes, tabs expanded to 8-column stops.
pub fn width(s: &str) -> usize {
    let mut col = 0;
    for t in tokens(s) {
        match t {
            Tok::G(_, w) => col += w,
            Tok::Tab => col += 8 - (col % 8),
            _ => {}
        }
    }
    col
}

fn text_toks(x: &str, out: &mut Vec<Tok>) {
    let clean = BAD.replace_all(x, "");
    for g in clean.graphemes(true) {
        match g {
            "\n" => out.push(Tok::Nl),
            "\r" => out.push(Tok::Cr),
            "\r\n" => {
                out.push(Tok::Cr);
                out.push(Tok::Nl)
            }
            "\t" => out.push(Tok::Tab),
            _ => out.push(Tok::G(g.to_string(), gw(g))),
        }
    }
}

pub fn tokens(s: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut i = 0;
    for m in ESC.find_iter(s) {
        text_toks(&s[i..m.start()], &mut out);
        if SGR.is_match(m.as_str()) {
            out.push(Tok::Sgr(m.as_str().to_string()));
        }
        i = m.end();
    }
    text_toks(&s[i..], &mut out);
    out
}

/// The start of an escape sequence that more bytes could still complete.
static ESC_OPEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\x1b(?:\[[0-?]*[ -/]*|[\]PX^_][^\x07]*|[ -/]+)?$").unwrap());

/// Split off an escape sequence cut in half at the end of a chunk: (ready, held).
pub fn hold(s: &str) -> (String, String) {
    let Some(i) = s.rfind('\x1b') else {
        return (s.to_string(), String::new());
    };
    if s.len() - i > 256 {
        return (s.to_string(), String::new());
    }
    // Hold back only what more bytes could still complete; a finished sequence, or an
    // ESC followed by an impossible byte (dropped as a control character), passes on.
    if ESC_OPEN.is_match(&s[i..]) {
        (s[..i].to_string(), s[i..].to_string())
    } else {
        (s.to_string(), String::new())
    }
}

/// The SGR state after `code`, so a color that spans lines survives a line break.
fn track(state: &str, code: &str) -> String {
    let p = &code[2..code.len() - 1];
    let first = p.split([';', ':']).next().unwrap_or("");
    if first.is_empty() || first.chars().all(|c| c == '0') {
        return if p.chars().all(|c| c == '0' || c == ';' || c == ':') {
            String::new()
        } else {
            code.to_string()
        };
    }
    if state.len() + code.len() > 256 {
        code.to_string()
    } else {
        format!("{state}{code}")
    }
}

// ---------- fitting text into a width ----------

#[derive(Debug, Clone, PartialEq)]
pub struct Trunc {
    pub s: String,
    pub w: usize,
    pub cut: bool,
}

/// Cut styled text to at most `w` columns, ending in … when cut.
pub fn trunc(s: &str, w: i64) -> Trunc {
    if w <= 0 {
        return Trunc {
            s: String::new(),
            w: 0,
            cut: width(s) > 0,
        };
    }
    let w = w as usize;
    let ts = tokens(s);
    let mut total = 0;
    for t in &ts {
        match t {
            Tok::G(_, gw) => total += gw,
            Tok::Tab => total += 8 - (total % 8),
            _ => {}
        }
    }
    let limit = if total <= w { w } else { w - 1 };
    let mut out = String::new();
    let mut col = 0;
    let mut color = false;
    for t in &ts {
        let tw = match t {
            Tok::Sgr(s) => {
                out.push_str(s);
                color = true;
                continue;
            }
            Tok::G(_, gw) => *gw,
            Tok::Tab => 8 - (col % 8),
            _ => continue,
        };
        if col + tw > limit {
            break;
        }
        match t {
            Tok::Tab => out.push_str(&" ".repeat(tw)),
            Tok::G(g, _) => out.push_str(g),
            _ => {}
        }
        col += tw;
    }
    if color {
        out.push_str("\x1b[0m");
    }
    if total > w {
        out.push('…');
        col += 1;
    }
    Trunc {
        s: out,
        w: col,
        cut: total > w,
    }
}

/// Cut or pad styled text to exactly `w` columns.
pub fn fit(s: &str, w: i64) -> String {
    let t = trunc(s, w);
    let pad = (w.max(0) as usize).saturating_sub(t.w);
    format!("{}{}", t.s, " ".repeat(pad))
}

/// Wrap styled text to lines of at most `w` columns, at spaces when `words`.
pub fn wrap(s: &str, w: usize, words: bool) -> Vec<String> {
    let w = w.max(1);
    let mut lines = Vec::new();
    for para in s.split('\n') {
        let mut cur: Vec<Tok> = Vec::new();
        let mut col = 0usize;
        let mut carry = String::new();
        let flush = |ts: &[Tok], carry: &mut String, lines: &mut Vec<String>| {
            let mut l = carry.clone();
            for t in ts {
                match t {
                    Tok::Sgr(s) | Tok::G(s, _) => l.push_str(s),
                    _ => {}
                }
            }
            lines.push(l);
            for t in ts {
                if let Tok::Sgr(s) = t {
                    *carry = track(carry, s);
                }
            }
        };
        for t in tokens(para) {
            if let Tok::Sgr(_) = t {
                cur.push(t);
                continue;
            }
            let g = match t {
                Tok::Tab => Tok::G(" ".into(), 1),
                Tok::G(..) => t,
                _ => continue,
            };
            let (gs, gwid) = match &g {
                Tok::G(s, w) => (s.clone(), *w),
                _ => unreachable!(),
            };
            if col + gwid > w && col > 0 {
                let mut at: Option<usize> = None;
                if words {
                    for i in (1..cur.len()).rev() {
                        if matches!(&cur[i], Tok::G(s, _) if s == " ") {
                            at = Some(i);
                            break;
                        }
                    }
                }
                match at {
                    Some(a) if gs != " " => {
                        flush(&cur[..a], &mut carry, &mut lines);
                        cur = cur[a + 1..].to_vec();
                    }
                    _ => {
                        flush(&cur, &mut carry, &mut lines);
                        cur.clear();
                        if words && gs == " " {
                            col = 0;
                            continue;
                        }
                    }
                }
                col = cur
                    .iter()
                    .map(|x| if let Tok::G(_, w) = x { *w } else { 0 })
                    .sum();
            }
            cur.push(g);
            col += gwid;
        }
        flush(&cur, &mut carry, &mut lines);
    }
    lines
}

static HIDDEN_CMD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\x00-\x08\x0b-\x1f\x7f-\x9f\u{00ad}\u{200b}-\u{200f}\u{2028}-\u{202e}\u{2060}-\u{2064}\u{2066}-\u{2069}\u{feff}\u{034f}\u{061c}\u{115f}\u{1160}\u{17b4}\u{17b5}\u{180b}-\u{180f}\u{3164}\u{fe00}-\u{fe0f}\u{ffa0}\u{e0000}-\u{e007f}\u{e0100}-\u{e01ef}\u{00a0}\u{2000}-\u{200a}\u{202f}\u{205f}\u{3000}]").unwrap()
});

/// One hidden character made visible: ^C, ^?, <U+200B>.
pub fn caret(c: char) -> String {
    let n = c as u32;
    if n < 32 {
        format!("^{}", char::from_u32(n + 64).unwrap_or('?'))
    } else if n == 127 {
        "^?".into()
    } else {
        format!("<U+{n:04X}>")
    }
}

/// A command with control and invisible characters made visible (^C, <U+200B>).
pub fn visible(s: &str, st: &Style) -> String {
    HIDDEN_CMD
        .replace_all(s, |c: &regex::Captures| {
            let ch = c[0].chars().next().unwrap();
            format!("{}{}{}", st.red, caret(ch), st.nocolor)
        })
        .into_owned()
}

// ---------- box parts ----------

/// Total box width for a terminal: one spare column so a width guess never wraps.
pub fn box_width(cols: Option<u16>) -> usize {
    let c = match cols {
        Some(0) | None => 80,
        Some(c) => c as i64,
    };
    (c - 3).clamp(24, 120) as usize
}

/// Width for cards and the input box (drawn 2 columns in): box_width, but never wider
/// than a narrow terminal.
pub fn card_width(cols: Option<u16>) -> usize {
    match cols {
        Some(c) if c > 0 && c < 27 => (c as usize).saturating_sub(3).max(12),
        _ => box_width(cols),
    }
}

/// Below this many columns there is no room for a box: plain output instead.
pub const MIN_COLS: u16 = 30;
pub fn fits_box(cols: Option<u16>) -> bool {
    cols.filter(|c| *c > 0).unwrap_or(80) >= MIN_COLS
}

/// Room for the left text of a border line of width `w` with `right` on it.
pub fn left_room(w: usize, right: &str) -> i64 {
    w as i64
        - 7
        - if right.is_empty() {
            0
        } else {
            width(right) as i64 + 2
        }
}

/// A border line: ╭─ left ───── right ─╮. `left` is cut to fit; `right` is dropped when there is no room.
pub fn rule(top: bool, left: &str, right: &str, w: usize, st: &Style) -> String {
    let (a, b) = if top { ("╭", "╮") } else { ("╰", "╯") };
    let right = if !right.is_empty() && left_room(w, right) < 8 {
        ""
    } else {
        right
    };
    let rw = if right.is_empty() {
        0
    } else {
        width(right) as i64 + 2
    };
    let l = if left.is_empty() {
        Trunc {
            s: String::new(),
            w: 0,
            cut: false,
        }
    } else {
        trunc(left, left_room(w, right))
    };
    let fill = w as i64 - 4 - if left.is_empty() { 0 } else { l.w as i64 + 2 } - rw;
    let mut out = format!("{}{a}─{}", st.border, st.reset);
    if !left.is_empty() {
        out.push_str(&format!(" {}{} ", l.s, st.reset));
    }
    out.push_str(&format!(
        "{}{}{}",
        st.border,
        "─".repeat(fill.max(0) as usize),
        st.reset
    ));
    if !right.is_empty() {
        out.push_str(&format!(" {right}{} ", st.reset));
    }
    out.push_str(&format!("{}─{b}{}", st.border, st.reset));
    out
}

/// One body row: │ text │, the text cut or padded to w - 4 columns.
pub fn row(s: &str, w: usize, st: &Style) -> String {
    format!(
        "{b}│{r} {}{r} {b}│{r}",
        fit(s, w as i64 - 4),
        b = st.border,
        r = st.reset
    )
}

pub struct Title {
    pub s: String,
    pub cut: bool,
}

/// The command for a header in `room` columns: first line, bold, "(+N lines)" when there are more.
pub fn title(cmd: &str, room: i64, st: &Style) -> Title {
    let lines: Vec<&str> = cmd.split('\n').collect();
    let more = if lines.len() > 1 {
        format!(
            " (+{} line{})",
            lines.len() - 1,
            if lines.len() > 2 { "s" } else { "" }
        )
    } else {
        String::new()
    };
    let room = room - 2; // "$ "
    let mw = if !more.is_empty() && room - more.len() as i64 >= 12 {
        more.len() as i64
    } else {
        0
    };
    let body = trunc(&visible(lines[0], st), room - mw);
    let tail = if mw > 0 {
        format!("{}{more}{}", st.dim, st.reset)
    } else {
        String::new()
    };
    Title {
        s: format!(
            "{}${} {}{}{}{tail}",
            st.dim, st.reset, st.bold, body.s, st.reset
        ),
        cut: body.cut || lines.len() > 1,
    }
}

pub fn ago(secs: f64) -> String {
    if secs < 60.0 {
        format!("{secs:.1}s")
    } else {
        format!(
            "{}m {:02}s",
            (secs / 60.0).floor() as u64,
            (secs % 60.0).floor() as u64
        )
    }
}

/// 1234567 → "1,234,567".
pub fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn plural(n: usize, one: &str) -> String {
    format!("{} {one}{}", thousands(n), if n == 1 { "" } else { "s" })
}

pub struct BoxSpec<'a> {
    pub head: &'a str,
    pub right: &'a str,
    pub rows: Vec<String>,
    pub foot: &'a str,
    pub foot_right: &'a str,
    pub w: usize,
    pub st: &'a Style,
}

/// A whole box: header, rows, footer. Each element is one terminal line, indented by 2.
pub fn boxed(o: BoxSpec) -> Vec<String> {
    let mut v = vec![rule(true, o.head, o.right, o.w, o.st)];
    v.extend(o.rows.iter().map(|r| row(r, o.w, o.st)));
    v.push(rule(false, o.foot, o.foot_right, o.w, o.st));
    v.into_iter().map(|l| format!("  {l}")).collect()
}

// ---------- output buffer ----------

/// The visible state of a command's output, as a terminal would show it line by line.
/// A lone \r starts the line over (progress bars show their latest state). Keeps the
/// first `head_keep` lines and the last `tail_keep`; `count` is every finished line.
pub struct Output {
    pub head: Vec<String>,
    pub tail: std::collections::VecDeque<String>,
    pub count: usize,
    pub cur: String,
    cr: bool,
    sgr: String,
    pend: String,
    head_keep: usize,
    tail_keep: usize,
    max_chars: usize,
}

impl Default for Output {
    fn default() -> Self {
        Self::new(30, 10, 2000)
    }
}

fn floor_char(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

impl Output {
    pub fn new(head_keep: usize, tail_keep: usize, max_chars: usize) -> Self {
        Output {
            head: vec![],
            tail: Default::default(),
            count: 0,
            cur: String::new(),
            cr: false,
            sgr: String::new(),
            pend: String::new(),
            head_keep,
            tail_keep,
            max_chars,
        }
    }

    pub fn feed(&mut self, raw: &str) {
        let (s, p) = hold(&format!("{}{raw}", self.pend));
        self.pend = p;
        // An OSC string may hold a newline; rare enough to take the slow path.
        if s.contains("\x1b]") {
            return self.take(&s);
        }
        let parts: Vec<&str> = s.split('\n').collect();
        let done = parts.len() - 1; // parts followed by a newline
        for (i, part) in parts.iter().enumerate() {
            // A whole line that falls out of both the head and the tail window: count it and
            // follow its colors, without the cost of splitting it into graphemes.
            if i > 0 && i < done && self.head.len() >= self.head_keep && done - i > self.tail_keep {
                if part.contains('\x1b') {
                    for m in ESC.find_iter(part) {
                        if SGR.is_match(m.as_str()) {
                            self.sgr = track(&self.sgr, m.as_str());
                        }
                    }
                }
                self.count += 1;
                self.cur = self.sgr.clone();
                self.cr = false;
                continue;
            }
            let l = self.latest(part);
            self.take(&l);
            if i < done {
                self.push();
            }
        }
    }

    /// Only the text after the last \r that is followed by more text can show, and only
    /// the first max_chars of a line are kept.
    fn latest(&self, part: &str) -> String {
        let cap = 4 * self.max_chars;
        if part.len() <= cap {
            return part.to_string();
        }
        let k = part.trim_end_matches('\r').rfind('\r').unwrap_or(0);
        let end = floor_char(part, k + cap);
        format!(
            "{}{}",
            &part[k..end],
            if part.ends_with('\r') { "\r" } else { "" }
        )
    }

    fn take(&mut self, s: &str) {
        for t in tokens(s) {
            match t {
                Tok::Nl => {
                    self.push();
                    continue;
                }
                Tok::Cr => {
                    self.cr = true;
                    continue;
                }
                _ => {}
            }
            if self.cr {
                self.cur = self.sgr.clone();
                self.cr = false;
            }
            match t {
                Tok::Sgr(s) => {
                    self.sgr = track(&self.sgr, &s);
                    if self.cur.len() < self.max_chars {
                        self.cur.push_str(&s);
                    }
                }
                Tok::Tab => {
                    if self.cur.len() < self.max_chars {
                        self.cur.push('\t')
                    }
                }
                Tok::G(g, _) if self.cur.len() < self.max_chars => self.cur.push_str(&g),
                _ => {}
            }
        }
    }

    fn push(&mut self) {
        self.count += 1;
        let line = std::mem::replace(&mut self.cur, self.sgr.clone());
        if self.head.len() < self.head_keep {
            self.head.push(line);
        } else {
            self.tail.push_back(line);
            if self.tail.len() > self.tail_keep {
                self.tail.pop_front();
            }
        }
        self.cr = false;
    }

    fn open(&self) -> bool {
        width(&self.cur) > 0
    }

    /// The command finished: a last line without a newline still counts.
    pub fn end(&mut self) {
        self.pend.clear(); // only ever an unfinished escape sequence
        if self.open() {
            self.push();
        }
        self.cur.clear();
    }

    /// Lines in the order shown, plus the unfinished line; the newest `n`.
    pub fn recent(&self, n: usize) -> Vec<String> {
        let gap = self.count > self.head.len() + self.tail.len();
        let mut all: Vec<String> = if gap {
            self.tail.iter().cloned().collect()
        } else {
            self.head.iter().chain(self.tail.iter()).cloned().collect()
        };
        if self.open() {
            all.push(self.cur.clone());
        }
        if n == 0 {
            return vec![];
        }
        let skip = all.len().saturating_sub(n);
        all.split_off(skip)
    }

    /// Every finished line when there are at most `all`, else the first `first` and last `last` with the gap between.
    pub fn pick(&self, all: usize, first: usize, last: usize) -> Pick {
        if self.count <= all && self.count <= self.head.len() {
            return Pick {
                top: self.head.clone(),
                hidden: 0,
                bottom: vec![],
            };
        }
        let bottom = self.recent(last);
        let top: Vec<String> = self.head.iter().take(first).cloned().collect();
        Pick {
            hidden: self.count.saturating_sub(first + bottom.len()),
            top,
            bottom,
        }
    }
}

pub struct Pick {
    pub top: Vec<String>,
    pub hidden: usize,
    pub bottom: Vec<String>,
}

// ---------- append-only streaming ----------

/// Output written line by line with only a left border, for commands that may prompt on
/// the terminal (sudo, ssh, read). Never moves the cursor up. A \r redraw (a progress
/// bar) rewrites the current row in place. Stops printing after `max` lines and counts
/// the rest in `hidden`.
///
/// start() writes the border of the first row at once, so a prompt that a program writes
/// straight to the terminal (sudo's "Password:") lands inside the box.
///
/// A line left unfinished for a while is most likely a prompt ("your name? "), which the
/// user answers with Enter on the terminal itself: idle() parks it, and the next text
/// starts a new bordered line without writing a newline of its own. A parked row that
/// held only the border is restarted with \r, which is right whether or not a terminal
/// prompt and its Enter came in between.
pub struct Stream {
    pub lines: usize,
    pub hidden: usize,
    pub parked: bool,
    blank: bool,
    open: bool,
    col: usize,
    cut: bool,
    color: bool,
    cr: bool,
    pend: String,
    max: usize,
}

impl Stream {
    pub fn new(max: usize) -> Self {
        Stream {
            lines: 0,
            hidden: 0,
            parked: false,
            blank: false,
            open: false,
            col: 0,
            cut: false,
            color: false,
            cr: false,
            pend: String::new(),
            max,
        }
    }

    /// Open the first row right away.
    pub fn start(&mut self, lead: &str) -> String {
        self.open = true;
        self.blank = true;
        self.col = 0;
        self.cut = false;
        self.color = false;
        lead.to_string()
    }

    /// Go on below a row someone else wrote (a terminal prompt): the next text starts with \r.
    pub fn resume(&mut self) -> String {
        self.open = false;
        self.parked = true;
        self.blank = true;
        String::new()
    }

    pub fn feed(&mut self, raw: &str, w: usize, lead: &str) -> String {
        let (s, p) = hold(&format!("{}{raw}", self.pend));
        self.pend = p;
        self.take(&s, w, lead)
    }

    fn take(&mut self, s: &str, w: usize, lead: &str) -> String {
        let mut out = String::new();
        for t in tokens(s) {
            if self.parked {
                if self.blank {
                    // Back to the start of the row: either still the border row, or the fresh row
                    // after a terminal prompt's Enter.
                    out.push('\r');
                    self.parked = false;
                    self.blank = false;
                } else {
                    if t == Tok::Cr {
                        self.cr = true;
                        continue;
                    }
                    self.parked = false;
                    if t == Tok::Nl {
                        self.cr = false;
                        out.push('\n');
                        out.push_str(&self.start(lead));
                        continue;
                    }
                    if self.cr {
                        // A slow progress bar redrawing itself: rewrite the row (or, after an
                        // answered prompt, the fresh row below it) from the border.
                        self.cr = false;
                        self.lines = self.lines.saturating_sub(1);
                        out.push_str(&format!("\r{lead}\x1b[K"));
                        self.open = true;
                        self.blank = true;
                        self.col = 0;
                        self.cut = false;
                        self.color = false;
                    }
                }
            }
            if t == Tok::Cr {
                self.cr = true;
                continue;
            }
            if t == Tok::Nl {
                self.cr = false;
                out.push_str(&self.newline(lead));
                continue;
            }
            if self.cr {
                self.cr = false;
                // Redraw the row in place: it never wraps, so \r is back at its border.
                if self.open && !self.blank && self.lines < self.max {
                    if self.color {
                        out.push_str("\x1b[0m");
                    }
                    out.push_str(&format!("\r{lead}\x1b[K"));
                    self.col = 0;
                    self.cut = false;
                    self.color = false;
                    self.blank = true;
                }
            }
            if self.lines >= self.max {
                self.open = true;
                continue;
            }
            if !self.open {
                out.push_str(lead);
                self.open = true;
                self.blank = true;
                self.col = 0;
                self.cut = false;
                self.color = false;
            }
            if let Tok::Sgr(s) = &t {
                if !self.cut {
                    out.push_str(s);
                    self.color = true;
                }
                continue;
            }
            self.blank = false;
            if self.cut {
                continue;
            }
            let tw = match &t {
                Tok::G(_, w) => *w,
                _ => 8 - (self.col % 8),
            };
            if self.col + tw > w.saturating_sub(1) {
                if self.color {
                    out.push_str("\x1b[0m");
                }
                out.push('…');
                self.cut = true;
                self.color = false;
                continue;
            }
            match &t {
                Tok::Tab => out.push_str(&" ".repeat(tw)),
                Tok::G(g, _) => out.push_str(g),
                _ => {}
            }
            self.col += tw;
        }
        out
    }

    /// End the row and open the next one, so the border is already there for a prompt.
    fn newline(&mut self, lead: &str) -> String {
        if self.lines >= self.max {
            self.hidden += 1;
            self.open = false;
            return String::new();
        }
        let mut out = String::new();
        if !self.open {
            out.push_str(lead);
        }
        if self.color {
            out.push_str("\x1b[0m");
        }
        out.push('\n');
        self.open = false;
        self.blank = false;
        self.color = false;
        self.lines += 1;
        if self.lines < self.max {
            out.push_str(&self.start(lead));
        }
        out
    }

    /// The unfinished line has sat still: treat it as a prompt the terminal will end.
    pub fn idle(&mut self) -> String {
        if !self.open || self.lines >= self.max || self.cr {
            return String::new();
        }
        self.open = false;
        self.parked = true;
        if self.blank {
            return String::new(); // only the border so far: nothing to count
        }
        let out = if self.color { "\x1b[0m" } else { "" };
        self.color = false;
        self.lines += 1;
        out.to_string()
    }

    /// Close an unfinished last line. Returns what to write (maybe "").
    pub fn end(&mut self) -> String {
        self.pend.clear(); // only ever an unfinished escape sequence
        // A row that holds only the border: wipe it (and a ^C the terminal echoed there).
        if self.blank && (self.open || self.parked) {
            self.open = false;
            self.parked = false;
            self.blank = false;
            return "\r\x1b[K".into();
        }
        if !self.open {
            return String::new();
        }
        if self.lines >= self.max {
            self.hidden += 1;
            self.open = false;
            return String::new();
        }
        let out = format!("{}\n", if self.color { "\x1b[0m" } else { "" });
        self.open = false;
        self.lines += 1;
        out
    }
}

// ---------- which commands may prompt on the terminal ----------

/// Where a command name can stand: the start, after a separator or a shell keyword,
/// then any VAR=value assignments, wrappers such as env or time, and a directory path.
const AT: &str = concat!(
    r"(?:^|[\n;|&({`!]|\$\(|\b(?:then|do|else|elif|time|nohup|command|exec|builtin|noglob)\s)",
    r"(?:\s*\w+=\S*)*\s*(?:(?:env|xargs|nice|caffeinate)(?:\s+(?:-\S+|\w+=\S*))*\s+)*(?:[\w.~/+-]*/)?"
);

static PROMPTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        &[
            format!(r"{AT}(?:sudo|su|doas|ssh|scp|sftp|mosh|passwd|login|read|vared|ftp|telnet|expect|security|gpg|op|ssh-add|ssh-keygen)(?:$|[\s;|&)])"),
            format!(r"{AT}git\s+(?:-[Cc]\s+\S+\s+|-\S+\s+)*(?:push|pull|fetch|clone)\b"),
            format!(r"{AT}(?:npm|pnpm|yarn|bun)\s+(?:login|init|create|publish)\b"),
            format!(r"{AT}gh\s+auth\b"),
            format!(r"{AT}(?:rm|mv|cp|ln)\s+(?:-\S+\s+)*-[a-zA-Z]*i"),
            r"--interactive\b".to_string(),
        ]
        .join("|"),
    )
    .unwrap()
});

/// Commands that may write a prompt straight to the terminal (password, passphrase,
/// host key, confirmation) or read their answer from it. Their output is streamed
/// append-only, because redrawing the box in place would overwrite the prompt.
pub fn may_prompt(cmd: &str) -> bool {
    PROMPTS.is_match(cmd)
}

// ---------- whole frames ----------

pub const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// The box while a command runs: the newest `rows` lines, spinner and time in the header.
pub fn live_box(
    o: &Output,
    cmd: &str,
    w: usize,
    st: &Style,
    secs: f64,
    n: usize,
    rows: usize,
) -> Vec<String> {
    let right = format!(
        "{}{} {}{}",
        st.dim,
        SPIN[n % SPIN.len()],
        ago(secs),
        st.reset
    );
    let foot = format!("{}Ctrl-C stops{}", st.dim, st.reset);
    let head = title(cmd, left_room(w, &right), st).s;
    boxed(BoxSpec {
        head: &head,
        right: &right,
        rows: o.recent(rows),
        foot: &foot,
        foot_right: "",
        w,
        st,
    })
}

/// The live box with another footer (a command that has gone quiet), and an optional
/// line under the box.
#[allow(clippy::too_many_arguments)]
pub fn live_box_foot(
    o: &Output,
    cmd: &str,
    w: usize,
    st: &Style,
    secs: f64,
    n: usize,
    rows: usize,
    foot: &(String, String, Option<String>),
) -> Vec<String> {
    let mut v = live_box(o, cmd, w, st, secs, n, rows);
    if let Some(last) = v.last_mut() {
        *last = format!("  {}", rule(false, &foot.0, &foot.1, w, st));
    }
    if let Some(u) = &foot.2 {
        v.push(format!("    {u}"));
    }
    v
}

/// The footer of a command with no new output for `quiet` seconds: "still running ·
/// reading <path>" (path cut in the middle to fit), or "still running · no new output
/// for 2m"; just "reading <path>" in a narrow box. A cloud note goes on the right of the footer when the path keeps at least
/// 16 columns, else on a line under the box. Returns (left, right, line under).
pub fn still_running(
    path: Option<&str>,
    cloud: Option<&str>,
    quiet: u64,
    w: usize,
    st: &Style,
) -> (String, String, Option<String>) {
    let home = std::env::var("HOME").unwrap_or_default();
    let note = cloud.map(|c| format!("{}{}{c}{}", st.dim, st.yellow, st.reset));
    let Some(p) = path else {
        let left = format!(
            "{}still running · no new output for {}{}",
            st.dim,
            crate::stall::coarse(quiet),
            st.reset
        );
        return (left, String::new(), None);
    };
    // Narrow boxes drop "still running · " so the path keeps some room.
    let lead = if left_room(w, "") - 24 >= 12 {
        "still running · reading "
    } else {
        "reading "
    };
    let fits = |right: &str| left_room(w, right) - width(lead) as i64;
    let (right, under) = match &note {
        Some(n) if fits(n) >= 16 => (n.clone(), None),
        Some(n) => (String::new(), Some(n.clone())),
        None => (String::new(), None),
    };
    let room = fits(&right).max(4) as usize;
    let shown = crate::stall::short_path(path_clean(p).as_str(), &home, room);
    (
        format!("{}{lead}{shown}{}", st.dim, st.reset),
        right,
        under,
    )
}

fn path_clean(p: &str) -> String {
    crate::text::message::sanitize(p)
}

#[derive(Clone, Debug, Default)]
pub struct Exit {
    pub code: Option<i32>,
    pub sig: Option<String>,
    pub err: Option<String>,
    pub secs: f64,
    pub lines: usize,
    pub left: bool,
    /// Exit 0, but a part of the pipeline or `;` chain failed.
    pub warn: bool,
}

/// The footer: ✓ exit 0 · 25 lines · 54.1s, ✗ in red, or ⚠ in yellow when the command
/// exited 0 but a part of it failed.
pub fn exit_text(e: &Exit, st: &Style) -> String {
    let ok = e.err.is_none() && e.sig.is_none() && e.code == Some(0);
    let status = if let Some(err) = &e.err {
        format!("error: {err}")
    } else if let Some(sig) = &e.sig {
        format!("stopped by {sig}")
    } else {
        format!(
            "exit {}",
            e.code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "null".into())
        )
    };
    let mark = if ok && e.warn {
        format!("{}⚠", st.yellow)
    } else if ok {
        format!("{}✓", st.green)
    } else {
        format!("{}✗", st.red)
    };
    let lines = if e.lines > 0 {
        plural(e.lines, "line")
    } else {
        "no output".into()
    };
    let left = if e.left {
        " · a background process is still running"
    } else {
        ""
    };
    let status = if ok && e.warn {
        format!("{status} · a part failed")
    } else {
        status
    };
    format!(
        "{mark} {status}{}{} · {lines} · {}{left}{}",
        st.reset,
        st.dim,
        ago(e.secs),
        st.reset
    )
}

/// The row that stands for lines left out.
pub fn gap_row(n: usize, saw_all: bool, st: &Style) -> String {
    format!(
        "{}┄ {}{} ┄{}",
        st.dim,
        plural(n, "more line"),
        if saw_all {
            " (the agent saw all of them)"
        } else {
            ""
        },
        st.reset
    )
}

/// The whole command as box rows: wrapped, bold, numbered when it has several lines.
pub fn command_rows(cmd: &str, inner: usize, st: &Style) -> Vec<String> {
    let mut rows = Vec::new();
    let lines: Vec<&str> = cmd.split('\n').collect();
    let multi = lines.len() > 1;
    let lw = if multi { 6 } else { 0 };
    for (i, l) in lines.iter().enumerate() {
        let lead = if multi {
            format!("{}{:>3} │{} ", st.dim, i + 1, st.reset)
        } else {
            String::new()
        };
        for (j, c) in wrap(&visible(l, st), inner.saturating_sub(lw), false)
            .into_iter()
            .enumerate()
        {
            let pre = if j > 0 { " ".repeat(lw) } else { lead.clone() };
            rows.push(format!("{pre}{}{c}{}", st.bold, st.reset));
        }
    }
    rows
}

/// A thin rule between the command and its output.
pub fn divider(inner: usize, st: &Style) -> String {
    format!("{}{}{}", st.dim, "┄".repeat(inner), st.reset)
}

/// The finished box: all lines when few, else head, a gap row and tail. Call o.end() first.
/// With `full`, a command the header had to cut is shown whole above the output.
pub fn final_box(
    o: &Output,
    cmd: &str,
    w: usize,
    st: &Style,
    e: &Exit,
    saw_all: bool,
    full: bool,
) -> Vec<String> {
    let p = o.pick(30, 15, 3);
    let mut out = p.top.clone();
    if p.hidden > 0 {
        out.push(gap_row(p.hidden, saw_all, st));
    }
    out.extend(p.bottom.iter().cloned());
    let t = title(cmd, left_room(w, ""), st);
    let mut rows = Vec::new();
    if full && t.cut {
        rows.extend(command_rows(cmd, w - 4, st));
        if !out.is_empty() {
            rows.push(divider(w - 4, st));
        }
    }
    rows.extend(out);
    let foot = exit_text(
        &Exit {
            lines: o.count,
            ..e.clone()
        },
        st,
    );
    boxed(BoxSpec {
        head: &t.s,
        right: "",
        rows,
        foot: &foot,
        foot_right: "",
        w,
        st,
    })
}

/// The marker of the note line above a run box.
pub const NOTE_MARK: &str = "◆";

/// The note above a run box: what the command is for, in the agent's words, in cyan.
/// Escapes and controls are dropped, whitespace (newlines too) is folded into single
/// spaces and a lone trailing period goes. The text wraps to at most two lines (cut
/// with … after that); no line is wider than 2 + `w` (the box under it). With `hook`,
/// the second line and a last spacer row carry a `│` that the box's `╰─▶` continues,
/// so the note visibly belongs to its box. Empty when there is nothing to say.
pub fn note_lines(why: &str, w: usize, st: &Style, hook: bool) -> Vec<String> {
    let s = crate::text::message::sanitize(why);
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = match s.strip_suffix('.') {
        Some(t) if !t.ends_with('.') => t.trim_end().to_string(),
        _ => s,
    };
    if s.is_empty() {
        return Vec::new();
    }
    let room = w.saturating_sub(2).max(4);
    let mut rows = wrap(&s, room, true);
    if rows.len() > 2 {
        let rest = rows[1..].join(" ");
        rows.truncate(1);
        rows.push(trunc(&rest, room as i64).s);
    }
    let (c, r) = (st.cyan, st.reset);
    let mut out: Vec<String> = rows
        .iter()
        .enumerate()
        .map(|(i, t)| match (i, hook) {
            (0, _) => format!("  {c}{NOTE_MARK} {t}{r}"),
            (_, true) => format!("  {c}│ {t}{r}"),
            (_, false) => format!("  {c}  {t}{r}"),
        })
        .collect();
    if hook {
        out.push(format!("  {c}│{r}"));
    }
    out
}

/// The hook from a note into its box: the first box row's margin.
pub fn hook_lead(st: &Style) -> String {
    format!("  {}╰─▶{} ", st.cyan, st.reset)
}

/// Box rows built with the usual two-column margin, moved under a note's hook: the
/// top row starts with `╰─▶`, the others are indented to match.
pub fn under_hook(lines: Vec<String>, st: &Style) -> Vec<String> {
    lines
        .into_iter()
        .enumerate()
        .map(|(i, l)| {
            let rest = l.strip_prefix("  ").unwrap_or(&l);
            if i == 0 {
                format!("{}{rest}", hook_lead(st))
            } else {
                format!("      {rest}")
            }
        })
        .collect()
}

/// The approval box: the command in the header, the full command inside when the header
/// had to cut it, then why it runs and why it asks.
pub fn approval_box(
    cmd: &str,
    why: &str,
    reason: &str,
    deletes: bool,
    w: usize,
    st: &Style,
    foot: &str,
) -> Vec<String> {
    let inner = w - 4;
    let t = title(cmd, left_room(w, ""), st);
    let mut rows: Vec<String> = Vec::new();
    if t.cut {
        rows.extend(command_rows(cmd, inner, st));
        rows.push(String::new());
    }
    if !why.trim().is_empty() {
        rows.extend(wrap(why.trim(), inner, true));
    }
    let tail = if deletes {
        format!(
            "{}{}deletes files{}{} · asks because: {reason}{}",
            st.red, st.bold, st.reset, st.dim, st.reset
        )
    } else {
        format!("{}asks because: {reason}{}", st.dim, st.reset)
    };
    rows.extend(wrap(&tail, inner, true));
    boxed(BoxSpec {
        head: &t.s,
        right: "",
        rows,
        foot,
        foot_right: "",
        w,
        st,
    })
}
