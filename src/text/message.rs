//! The agent's own messages on the terminal: light Markdown, word-wrapped, after a
//! colored marker. Pure: text in, terminal lines out. A port of message.ts.
//!
//! ```text
//!    ● Your disk has plenty of room (2.3 TiB free), so nothing is urgent.
//!      These are the biggest items you could reclaim:
//!
//!      • ~/Downloads/UniversalMac…ipsw (24G): a macOS restore image.
//!        Safe to delete. Risk: low.
//! ```
//!
//! Text arrives in streamed pieces that may split anything (a **, a `, a character).
//! A source line is laid out once it is complete; while it is still arriving, only the
//! rows that more text can no longer change are given out, so a long paragraph still
//! appears as it grows.
//!
//! Handled: **bold**, `code` (and ``code``), ``` fenced blocks, - * + bullets, numbered
//! lists, # headings, > quotes. Everything else shows as written.

use super::block::gw;
use regex::Regex;
use std::sync::LazyLock;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Debug)]
pub struct MsgStyle {
    pub accent: &'static str,
    pub noaccent: &'static str,
    pub bold: &'static str,
    pub nobold: &'static str,
    pub dim: &'static str,
    pub reset: &'static str,
}

pub const PLAIN_MSG: MsgStyle = MsgStyle {
    accent: "",
    noaccent: "",
    bold: "",
    nobold: "",
    dim: "",
    reset: "",
};
/// Magenta: apart from the dim boxes, yellow approvals and green/red status, and readable on dark and light.
pub const ANSI_MSG: MsgStyle = MsgStyle {
    accent: "\x1b[35m",
    noaccent: "\x1b[39m",
    bold: "\x1b[1m",
    nobold: "\x1b[22m",
    dim: "\x1b[2m",
    reset: "\x1b[0m",
};

pub const MARK: &str = "●";
/// Columns before the text: " ● ".
pub const GUTTER: usize = 3;
/// Width for messages on a terminal of `cols` columns: one spare column, at most 100.
pub fn msg_width(cols: Option<u16>) -> usize {
    match cols {
        Some(c) if c > 0 => (c as usize).saturating_sub(1).clamp(20, 100),
        _ => usize::MAX / 4,
    }
}

// Escape sequences, controls (tab becomes spaces later) and bidi/invisible marks.
// ZWJ and ZWNJ (U+200C-D) stay: emoji sequences and Persian/Indic text need them, and
// so do the emoji variation selectors (U+FE00-FE0F). Tag characters (U+E0000-E007F),
// which can smuggle hidden text, go.
static ESC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b[\]PX^_][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[ -/]*[0-~]?")
        .unwrap()
});
static BAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\x00-\x08\x0b-\x1f\x7f-\x9f\u{200b}\u{200e}\u{200f}\u{202a}-\u{202e}\u{2060}-\u{2064}\u{2066}-\u{2069}\u{feff}\u{034f}\u{061c}\u{115f}\u{1160}\u{17b4}\u{17b5}\u{180b}-\u{180e}\u{3164}\u{ffa0}\u{e0000}-\u{e007f}\u{e0100}-\u{e01ef}]")
        .unwrap()
});

pub fn sanitize(s: &str) -> String {
    let s = s.replace('\t', "    ");
    let s = ESC.replace_all(&s, "");
    BAD.replace_all(&s, "").into_owned()
}

fn graphemes(s: &str) -> Vec<String> {
    s.graphemes(true).map(str::to_string).collect()
}

#[derive(Clone, Debug)]
pub struct Cell {
    pub s: String,
    pub w: usize,
    pub b: bool,
    pub c: bool,
}

/// Inline Markdown of one line to styled cells. With `partial` (the line is still
/// arriving), `stable` is how many leading cells more text can no longer change:
/// everything before the first marker still waiting for its partner, and never the
/// last character (it may be half of one).
pub fn inline(src: &str, partial: bool, bold0: bool) -> (Vec<Cell>, usize) {
    // A trailing run of * or ` means nothing yet: the next piece may lengthen it.
    let src = if partial {
        src.trim_end_matches(['*', '`'])
    } else {
        src
    };
    let g = graphemes(src);
    let n = g.len();
    let mut cells: Vec<Cell> = Vec::new();
    let mut stable = if partial { usize::MAX } else { n * 2 };
    let put = |cells: &mut Vec<Cell>, s: &str, b: bool, c: bool| {
        cells.push(Cell {
            s: s.to_string(),
            w: gw(s),
            b,
            c,
        })
    };
    let mut bold = bold0;
    let mut i = 0;
    while i < n {
        let ch = g[i].as_str();
        if ch == "`" {
            let mut k = 1;
            while i + k < n && g[i + k] == "`" {
                k += 1;
            }
            // The first later run of exactly k backticks closes it.
            let mut j = i + k;
            let mut close: Option<usize> = None;
            while j < n {
                if g[j] != "`" {
                    j += 1;
                    continue;
                }
                let mut r = 1;
                while j + r < n && g[j + r] == "`" {
                    r += 1;
                }
                if r == k {
                    close = Some(j);
                    break;
                }
                j += r;
            }
            let Some(close) = close else {
                if partial {
                    stable = stable.min(cells.len());
                }
                for _ in 0..k {
                    put(&mut cells, "`", bold, false);
                }
                i += k;
                continue;
            };
            let mut body = &g[i + k..close];
            // `` `x` `` style: one space of padding on both sides is dropped.
            if body.len() >= 2
                && body[0] == " "
                && body[body.len() - 1] == " "
                && body.iter().any(|x| x != " ")
            {
                body = &body[1..body.len() - 1];
            }
            for x in body {
                put(&mut cells, x, bold, true);
            }
            i = close + k;
            continue;
        }
        if ch == "*" && g.get(i + 1).map(String::as_str) == Some("*") {
            if bold {
                bold = false;
                i += 2;
                continue;
            }
            if g[i + 2..].concat().contains("**") {
                bold = true;
                i += 2;
                continue;
            }
            if partial {
                stable = stable.min(cells.len());
            }
            put(&mut cells, "*", bold, false);
            put(&mut cells, "*", bold, false);
            i += 2;
            continue;
        }
        put(&mut cells, ch, bold, false);
        i += 1;
    }
    if partial {
        stable = stable.min(cells.len().saturating_sub(1));
    }
    let len = cells.len();
    (cells, stable.min(len))
}

/// A line of a fenced block: every character as written.
fn code_cells(src: &str, partial: bool) -> (Vec<Cell>, usize) {
    let cells: Vec<Cell> = graphemes(src)
        .into_iter()
        .map(|s| Cell {
            w: gw(&s),
            s,
            b: false,
            c: true,
        })
        .collect();
    let stable = if partial {
        cells.len().saturating_sub(1)
    } else {
        cells.len()
    };
    (cells, stable)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Row {
    pub from: usize,
    pub to: usize,
    pub over: usize,
    pub next: usize,
}

/// Greedy word wrap of cells[start..]: the first row `first` wide, the rest `rest`. A word too long for a row is cut.
pub fn wrap_cells(
    cells: &[Cell],
    start: usize,
    first: usize,
    rest: usize,
    words: bool,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let n = cells.len();
    let mut i = start;
    while i < n {
        let w = (if rows.is_empty() { first } else { rest }).max(1);
        let (mut col, mut j, mut space) = (0usize, i, None::<usize>);
        while j < n && col + cells[j].w <= w {
            if words && cells[j].s == " " {
                space = Some(j);
            }
            col += cells[j].w;
            j += 1;
        }
        if j == n {
            rows.push(Row {
                from: i,
                to: n,
                over: n,
                next: n,
            });
            break;
        }
        let (to, mut next);
        if words && cells[j].s == " " {
            to = j;
            next = j;
        } else if let Some(sp) = space.filter(|&sp| sp > i) {
            to = sp;
            next = sp;
        } else {
            to = j.max(i + 1);
            next = to;
        }
        if words {
            while next < n && cells[next].s == " " {
                next += 1;
            }
        }
        rows.push(Row {
            from: i,
            to,
            over: j,
            next,
        });
        i = next;
    }
    rows
}

/// How a source line is laid out: its lead (bullet, number, indent) and its text.
struct Layout {
    lead: String,
    lead_w: usize,
    hang: usize,
    text: String,
    bold: bool,
    code: bool,
    words: bool,
}

static BULLET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^( *)[-*+] +(.*)$").unwrap());
static NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^( *)(\d{1,3}[.)]) +(.*)$").unwrap());
static HEAD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^ {0,3}#{1,6} +(.*?)(?: +#+)? *$").unwrap());
static QUOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ {0,3}> ?(.*)$").unwrap());
static FENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ {0,3}```").unwrap());
static FENCE_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*```\s*$").unwrap());

fn layout(src: &str, fence: bool, st: &MsgStyle) -> Layout {
    if fence {
        return Layout {
            lead: "  ".into(),
            lead_w: 2,
            hang: 2,
            text: src.into(),
            bold: false,
            code: true,
            words: false,
        };
    }
    if let Some(m) = BULLET.captures(src) {
        let lvl = (m[1].len() / 2).min(4);
        let lead = format!("{}{}", "  ".repeat(lvl), if lvl > 0 { "◦ " } else { "• " });
        let lw = lead.chars().count();
        return Layout {
            lead,
            lead_w: lw,
            hang: lw,
            text: m[2].into(),
            bold: false,
            code: false,
            words: true,
        };
    }
    if let Some(m) = NUMBER.captures(src) {
        let lead = format!("{}{} ", "  ".repeat((m[1].len() / 2).min(4)), &m[2]);
        let lw = lead.chars().count();
        return Layout {
            lead,
            lead_w: lw,
            hang: lw,
            text: m[3].into(),
            bold: false,
            code: false,
            words: true,
        };
    }
    if let Some(m) = HEAD.captures(src) {
        return Layout {
            lead: String::new(),
            lead_w: 0,
            hang: 0,
            text: m[1].into(),
            bold: true,
            code: false,
            words: true,
        };
    }
    if let Some(m) = QUOTE.captures(src) {
        return Layout {
            lead: format!("{}│{} ", st.dim, st.reset),
            lead_w: 2,
            hang: 2,
            text: m[1].into(),
            bold: false,
            code: false,
            words: true,
        };
    }
    // Indented text (a bullet's second paragraph) keeps its indent, up to a point.
    let trimmed = src.trim_start();
    let ind = (src.chars().count() - trimmed.chars().count()).min(8);
    Layout {
        lead: " ".repeat(ind),
        lead_w: ind,
        hang: ind,
        text: trimmed.into(),
        bold: false,
        code: false,
        words: true,
    }
}

fn paint(cells: &[Cell], from: usize, mut to: usize, st: &MsgStyle) -> String {
    while to > from && cells[to - 1].s == " " && !cells[to - 1].c {
        to -= 1;
    }
    let mut out = String::new();
    let (mut b, mut c) = (false, false);
    for x in &cells[from..to] {
        if x.b != b {
            out.push_str(if x.b { st.bold } else { st.nobold });
            b = x.b;
        }
        if x.c != c {
            out.push_str(if x.c { st.accent } else { st.noaccent });
            c = x.c;
        }
        out.push_str(&x.s);
    }
    if b || c {
        out.push_str(st.reset);
    }
    out
}

/// One message, fed as it streams. feed() and end() return finished terminal rows (no
/// newlines). Blank lines are kept single, and dropped at the start and the end.
pub struct Message {
    buf: String,
    done: usize,
    line_rows: usize,
    fence: bool,
    rows: usize,
    blank: bool,
    st: MsgStyle,
    /// Width of the terminal area for messages (see msg_width).
    pub cols: usize,
}

impl Message {
    pub fn new(st: MsgStyle, cols: usize) -> Self {
        Message {
            buf: String::new(),
            done: 0,
            line_rows: 0,
            fence: false,
            rows: 0,
            blank: false,
            st,
            cols,
        }
    }

    /// True once any row has been given out.
    pub fn started(&self) -> bool {
        self.rows > 0
    }

    pub fn feed(&mut self, t: &str) -> Vec<String> {
        let mut out = Vec::new();
        self.buf
            .push_str(&sanitize(&t.replace("\r\n", "\n").replace('\r', "\n")));
        while let Some(k) = self.buf.find('\n') {
            let line = self.buf[..k].to_string();
            self.buf.drain(..=k);
            self.line(&line, false, &mut out);
            self.done = 0;
            self.line_rows = 0;
        }
        if !self.buf.is_empty() {
            let b = self.buf.clone();
            self.line(&b, true, &mut out);
        }
        out
    }

    pub fn end(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.buf.is_empty() {
            let b = std::mem::take(&mut self.buf);
            self.line(&b, false, &mut out);
        }
        self.buf.clear();
        self.done = 0;
        self.line_rows = 0;
        self.fence = false;
        self.blank = false;
        out
    }

    fn line(&mut self, src: &str, partial: bool, out: &mut Vec<String>) {
        let raw = src.trim_end();
        if FENCE.is_match(raw) || (self.fence && FENCE_END.is_match(raw)) {
            if partial {
                return; // a fence line is only acted on once complete
            }
            self.fence = !self.fence;
            return;
        }
        if raw.trim().is_empty() {
            if !partial && self.rows > 0 {
                self.blank = true;
            }
            return;
        }
        // Too little of the line to know what it is yet.
        if partial
            && (raw.encode_utf16().count() < 8 || (self.fence && raw.trim_start().starts_with('`')))
        {
            return;
        }
        let l = layout(raw, self.fence, &self.st);
        let (cells, stable) = if l.code {
            code_cells(&l.text, partial)
        } else {
            inline(&l.text, partial, l.bold)
        };
        let total = self.cols.saturating_sub(GUTTER);
        let first = total.saturating_sub(if self.line_rows > 0 { l.hang } else { l.lead_w });
        let rows = wrap_cells(
            &cells,
            self.done,
            first,
            total.saturating_sub(l.hang),
            l.words,
        );
        for (r, row) in rows.iter().enumerate() {
            // The next row's first cell must be stable too: a space there is skipped at the wrap.
            if partial && (r == rows.len() - 1 || row.over >= stable || row.next >= stable) {
                break;
            }
            let lead = if self.line_rows > 0 {
                " ".repeat(l.hang)
            } else {
                l.lead.clone()
            };
            let body = format!("{lead}{}", paint(&cells, row.from, row.to, &self.st));
            self.emit(body, out);
            self.line_rows += 1;
            self.done = row.next;
        }
    }

    fn emit(&mut self, body: String, out: &mut Vec<String>) {
        if self.blank {
            out.push(String::new());
            self.blank = false;
        }
        let pre = if self.rows > 0 {
            " ".repeat(GUTTER)
        } else {
            format!(" {}{MARK}{} ", self.st.accent, self.st.reset)
        };
        out.push(format!("{pre}{body}"));
        self.rows += 1;
    }
}
