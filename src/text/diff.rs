//! The diff box for file edits: pure functions from old and new text, width and style
//! to lines of terminal text, like block.rs for command runs.
//!
//! ```text
//!   ╭─ ✎ ~/project/config.toml ───────────────────── +2 −1 ─╮
//!   │ @@ -3,4 +3,5 @@                                        │
//!   │ 3   [server]                                           │
//!   │ 4 - port = 8080                                        │
//!   │ 4 + port = 9090                                        │
//!   │ 5 + host = "0.0.0.0"                                   │
//!   │ 5   workers = 4                                        │
//!   ╰─ ✓ applied ─────────────────────────── /undo restores ─╯
//! ```
//!
//! Unified hunks with 3 lines of context, a gutter with the line number (the old
//! file's for a removed line, the new file's otherwise), removed lines red with `-`,
//! added lines green with `+`, context dim. In a changed line pair the words that
//! differ are shown in reverse video. File contents are made safe for display only:
//! every control character (escape included) is shown as ^X, invisible marks as
//! <U+XXXX>, and a tab as 4 spaces.

use super::block::{BoxSpec, Style, boxed, gap_row, plural, width, wrap};
use regex::Regex;
use similar::{ChangeTag, DiffOp, TextDiff};
use std::sync::LazyLock;
use std::time::Duration;

/// Context lines around each change.
pub const CONTEXT: usize = 3;
/// Rows of a collapsed diff before the `┄ N more lines ┄` row.
pub const MAX_ROWS: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Ctx,
    Del,
    Add,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub kind: Kind,
    /// The line number shown in the gutter.
    pub no: usize,
    /// The text without its line ending.
    pub text: String,
    /// Byte ranges of `text` that differ from the paired line (word level).
    pub marks: Marks,
    /// The file's last line, without a newline at its end.
    pub no_eol: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hunk {
    pub old_start: usize,
    pub old_len: usize,
    pub new_start: usize,
    pub new_len: usize,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Diff {
    pub added: usize,
    pub removed: usize,
    pub hunks: Vec<Hunk>,
}

impl Diff {
    pub fn is_empty(&self) -> bool {
        self.hunks.is_empty()
    }
}

fn strip_eol(s: &str) -> (&str, bool) {
    if let Some(t) = s.strip_suffix('\n') {
        (t.strip_suffix('\r').unwrap_or(t), false)
    } else {
        (s, true)
    }
}

/// Word-level marks for a removed/added line pair; empty when the lines share too
/// little for the marks to help.
/// Byte ranges of a line.
type Marks = Vec<(usize, usize)>;

fn word_marks(a: &str, b: &str) -> (Marks, Marks) {
    if a.len() > 2000 || b.len() > 2000 {
        return (vec![], vec![]);
    }
    let d = TextDiff::configure()
        .timeout(Duration::from_millis(50))
        .diff_words(a, b);
    // A pair that differs only in whitespace (a tab for spaces, a trailing space)
    // keeps its whitespace marks, or the two lines would look the same.
    let ws_only = a != b && a.split_whitespace().eq(b.split_whitespace());
    if d.ratio() < 0.5 && !ws_only {
        return (vec![], vec![]);
    }
    let (mut ma, mut mb) = (vec![], vec![]);
    let (mut ia, mut ib) = (0usize, 0usize);
    for c in d.iter_all_changes() {
        let n = c.value().len();
        match c.tag() {
            ChangeTag::Equal => {
                ia += n;
                ib += n;
            }
            ChangeTag::Delete => {
                if ws_only || !c.value().trim().is_empty() {
                    ma.push((ia, ia + n));
                }
                ia += n;
            }
            ChangeTag::Insert => {
                if ws_only || !c.value().trim().is_empty() {
                    mb.push((ib, ib + n));
                }
                ib += n;
            }
        }
    }
    (ma, mb)
}

/// The line diff of `old` and `new` (old is "" for a new file), with `CONTEXT` lines
/// of context. Large inputs get a deadline, so a huge rewrite never hangs the UI.
pub fn diff(old: &str, new: &str) -> Diff {
    let td = TextDiff::configure()
        .timeout(Duration::from_millis(500))
        .diff_lines(old, new);
    let ol: Vec<&str> = td.old_slices().to_vec();
    let nl: Vec<&str> = td.new_slices().to_vec();
    let mut out = Diff::default();
    for group in td.grouped_ops(CONTEXT) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
        let o = first.old_range().start..last.old_range().end;
        let n = first.new_range().start..last.new_range().end;
        let mut h = Hunk {
            old_start: if o.is_empty() { o.start } else { o.start + 1 },
            old_len: o.len(),
            new_start: if n.is_empty() { n.start } else { n.start + 1 },
            new_len: n.len(),
            lines: vec![],
        };
        let line = |kind: Kind, no: usize, raw: &str| {
            let (t, no_eol) = strip_eol(raw);
            Line {
                kind,
                no,
                text: t.to_string(),
                marks: vec![],
                no_eol,
            }
        };
        for op in &group {
            match *op {
                DiffOp::Equal {
                    old_index,
                    new_index,
                    len,
                } => {
                    for i in 0..len {
                        let mut l = line(Kind::Ctx, new_index + i + 1, ol[old_index + i]);
                        // A context line keeps its own ending; only a changed last
                        // line needs the marker.
                        l.no_eol = false;
                        h.lines.push(l);
                    }
                }
                DiffOp::Delete {
                    old_index, old_len, ..
                } => {
                    out.removed += old_len;
                    for i in 0..old_len {
                        h.lines.push(line(Kind::Del, old_index + i + 1, ol[old_index + i]));
                    }
                }
                DiffOp::Insert {
                    new_index, new_len, ..
                } => {
                    out.added += new_len;
                    for i in 0..new_len {
                        h.lines.push(line(Kind::Add, new_index + i + 1, nl[new_index + i]));
                    }
                }
                DiffOp::Replace {
                    old_index,
                    old_len,
                    new_index,
                    new_len,
                } => {
                    out.removed += old_len;
                    out.added += new_len;
                    let mut dels: Vec<Line> = (0..old_len)
                        .map(|i| line(Kind::Del, old_index + i + 1, ol[old_index + i]))
                        .collect();
                    let mut adds: Vec<Line> = (0..new_len)
                        .map(|i| line(Kind::Add, new_index + i + 1, nl[new_index + i]))
                        .collect();
                    if old_len == new_len && old_len <= 8 {
                        for (d, a) in dels.iter_mut().zip(adds.iter_mut()) {
                            let (md, ma) = word_marks(&d.text, &a.text);
                            d.marks = md;
                            a.marks = ma;
                        }
                    }
                    h.lines.append(&mut dels);
                    h.lines.append(&mut adds);
                }
            }
        }
        out.hunks.push(h);
    }
    out
}

static HIDDEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\x00-\x08\x0a-\x1f\x7f-\x9f\u{00ad}\u{200b}-\u{200f}\u{2028}-\u{202e}\u{2060}-\u{2064}\u{2066}-\u{2069}\u{feff}\u{034f}\u{061c}\u{115f}\u{1160}\u{17b4}\u{17b5}\u{180b}-\u{180f}\u{3164}\u{fe00}-\u{fe0f}\u{ffa0}\u{e0000}-\u{e007f}\u{e0100}-\u{e01ef}\u{00a0}\u{2000}-\u{200a}\u{202f}\u{205f}\u{3000}]").unwrap()
});

/// File text made safe to show: controls as ^X (so no escape sequence reaches the
/// terminal), invisible marks and unusual spaces as <U+XXXX>, tabs as 4 spaces.
pub fn shown(s: &str) -> String {
    shown_tab(s, "    ")
}

fn shown_tab(s: &str, tab: &str) -> String {
    HIDDEN
        .replace_all(s, |c: &regex::Captures| {
            super::block::caret(c[0].chars().next().unwrap())
        })
        .replace('\t', tab)
}

/// A tab in a changed line: an arrow, 4 columns like a tab elsewhere.
pub const TAB: &str = "→   ";

/// Bytes `a..b` of a diff line as shown. In a changed line a tab is `→` and trailing
/// spaces are `·`, so a whitespace-only change never shows as two identical lines.
fn piece(l: &Line, a: usize, b: usize) -> String {
    if l.kind == Kind::Ctx {
        return shown(&l.text[a..b]);
    }
    let trail = l.text.trim_end_matches([' ', '\t']).len();
    let m = trail.clamp(a, b);
    format!(
        "{}{}",
        shown_tab(&l.text[a..m], TAB),
        shown_tab(&l.text[m..b].replace(' ', "·"), "→···")
    )
}

const REV: &str = "\x1b[7m";
const NOREV: &str = "\x1b[27m";

/// One diff line's text with its word marks in reverse video (when styled).
fn painted(l: &Line, st: &Style) -> String {
    if l.marks.is_empty() || st.reset.is_empty() {
        return piece(l, 0, l.text.len());
    }
    let mut out = String::new();
    let mut at = 0;
    for &(a, b) in &l.marks {
        let (a, b) = (a.min(l.text.len()), b.min(l.text.len()));
        if a < at || !l.text.is_char_boundary(a) || !l.text.is_char_boundary(b) {
            continue;
        }
        out.push_str(&piece(l, at, a));
        out.push_str(REV);
        out.push_str(&piece(l, a, b));
        out.push_str(NOREV);
        at = b;
    }
    out.push_str(&piece(l, at, l.text.len()));
    out
}

fn digits(n: usize) -> usize {
    n.max(1).to_string().len()
}

/// The `@@ -a,b +c,d @@` header of a hunk.
pub fn hunk_header(h: &Hunk) -> String {
    format!(
        "@@ -{},{} +{},{} @@",
        h.old_start, h.old_len, h.new_start, h.new_len
    )
}

/// Every body row of the diff for a box whose inside is `inner` columns: per hunk its
/// header, then the lines, long ones wrapped under the gutter.
pub fn rows(d: &Diff, inner: usize, st: &Style) -> Vec<String> {
    let nw = d
        .hunks
        .iter()
        .flat_map(|h| h.lines.iter().map(|l| l.no))
        .max()
        .map(digits)
        .unwrap_or(1);
    let gutter = nw + 3;
    let cw = inner.saturating_sub(gutter).max(4);
    let mut out = Vec::new();
    for h in &d.hunks {
        out.push(format!("{}{}{}", st.dim, hunk_header(h), st.reset));
        for l in &h.lines {
            let (color, sign) = match l.kind {
                Kind::Ctx => (st.dim, ' '),
                Kind::Del => (st.red, '-'),
                Kind::Add => (st.green, '+'),
            };
            let text = painted(l, st);
            for (i, part) in wrap(&text, cw, false).into_iter().enumerate() {
                let lead = if i == 0 {
                    format!("{:>nw$} {sign} ", l.no)
                } else {
                    " ".repeat(gutter)
                };
                out.push(format!("{color}{lead}{part}{}", st.reset));
            }
            if l.no_eol {
                out.push(format!(
                    "{}{}\\ no newline at end of file{}",
                    st.dim,
                    " ".repeat(gutter),
                    st.reset
                ));
            }
        }
    }
    out
}

/// The first hunks up to `max` rows (a hunk longer than that is cut), and how many
/// rows were left out.
pub fn collapse(all: &[String], d: &Diff, inner: usize, st: &Style, max: usize) -> (Vec<String>, usize) {
    if all.len() <= max {
        return (all.to_vec(), 0);
    }
    // Whole hunks while they fit; the first one always shows (cut if need be).
    let mut keep = 0;
    for i in 0..d.hunks.len() {
        let one = Diff {
            hunks: d.hunks[..=i].to_vec(),
            ..Default::default()
        };
        let n = rows(&one, inner, st).len();
        if n > max {
            break;
        }
        keep = n;
    }
    if keep == 0 {
        keep = max;
    }
    (all[..keep].to_vec(), all.len() - keep)
}

/// What the header says about the file.
#[derive(Clone, Debug, Default)]
pub struct Head<'a> {
    /// The path, already shortened (~ for the home folder).
    pub path: &'a str,
    pub new_file: bool,
    /// The file is removed (an undo of a new file).
    pub delete: bool,
    /// What the box is for, after the path (e.g. "undo").
    pub tag: &'a str,
}

/// The header's two sides for a box `w` wide: `✎ path (new file)` and `+N −M`. A
/// long path is cut in the middle, so its start and its file name both stay.
pub fn header(h: &Head, d: &Diff, w: usize, st: &Style) -> (String, String) {
    let mut what = vec![];
    if h.new_file {
        what.push("new file");
    }
    if h.delete {
        what.push("deletes the file");
    }
    if !h.tag.is_empty() {
        what.push(h.tag);
    }
    let tail = if what.is_empty() {
        String::new()
    } else {
        format!(" {}({}){}", st.dim, what.join(", "), st.reset)
    };
    let right = format!(
        "{}+{}{} {}−{}{}",
        st.green, d.added, st.reset, st.red, d.removed, st.reset
    );
    let room = super::block::left_room(w, &right) - 2 - width(&tail) as i64;
    let path = crate::stall::mid_trunc(&shown(h.path), room.max(8) as usize);
    let left = format!("{}✎ {}{path}{}{tail}", st.bold, st.nobold, st.reset);
    (left, right)
}

pub struct DiffSpec<'a> {
    pub head: Head<'a>,
    pub diff: &'a Diff,
    /// Rows above the diff (e.g. "↪ follows the link to …"), already styled.
    pub lead: Vec<String>,
    /// Show at most `MAX_ROWS` rows (or this many when smaller), then a gap row.
    pub max_rows: Option<usize>,
    /// What the gap row adds, e.g. "(the whole diff is above)".
    pub gap_note: &'a str,
    pub foot: &'a str,
    pub foot_right: &'a str,
    pub w: usize,
    pub st: &'a Style,
}

/// The whole diff box, each line indented by 2 like every box.
pub fn diff_box(o: DiffSpec) -> Vec<String> {
    let inner = o.w.saturating_sub(4);
    let (left, right) = header(&o.head, o.diff, o.w, o.st);
    let all = rows(o.diff, inner, o.st);
    let mut body = o.lead.clone();
    match o.max_rows {
        Some(max) => {
            let (shown_rows, hidden) = collapse(&all, o.diff, inner, o.st, max);
            body.extend(shown_rows);
            if hidden > 0 {
                let g = gap_row(hidden, false, o.st);
                body.push(if o.gap_note.is_empty() {
                    g
                } else {
                    format!("{g} {}{}{}", o.st.dim, o.gap_note, o.st.reset)
                });
            }
        }
        None => body.extend(all),
    }
    if o.diff.is_empty() {
        body.push(format!("{}(no changes){}", o.st.dim, o.st.reset));
    }
    boxed(BoxSpec {
        head: &left,
        right: &right,
        rows: body,
        foot: o.foot,
        foot_right: o.foot_right,
        w: o.w,
        st: o.st,
    })
}

/// "+2 −1" in words, for the agent: "2 lines added, 1 removed".
pub fn counts(d: &Diff) -> String {
    format!("{} added, {} removed", plural(d.added, "line"), d.removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::block::PLAIN;

    fn bx(old: &str, new: &str, w: usize, max: Option<usize>) -> Vec<String> {
        let d = diff(old, new);
        diff_box(DiffSpec {
            head: Head {
                path: "~/x.txt",
                new_file: old.is_empty(),
                ..Default::default()
            },
            diff: &d,
            lead: vec![],
            max_rows: max,
            gap_note: "",
            foot: "",
            foot_right: "",
            w,
            st: &PLAIN,
        })
    }

    fn numbered(n: usize) -> String {
        (1..=n).map(|i| format!("line {i}\n")).collect()
    }

    #[test]
    fn one_hunk_with_context_and_gutter() {
        let old = numbered(10);
        let new = old.replace("line 5\n", "line five\n");
        let d = diff(&old, &new);
        assert_eq!((d.added, d.removed, d.hunks.len()), (1, 1, 1));
        let h = &d.hunks[0];
        assert_eq!(hunk_header(h), "@@ -2,7 +2,7 @@");
        let r = rows(&d, 40, &PLAIN);
        assert_eq!(r[0], "@@ -2,7 +2,7 @@");
        assert_eq!(r[1], "2   line 2");
        assert_eq!(r[4], "5 - line 5");
        assert_eq!(r[5], "5 + line five");
        assert_eq!(r.last().unwrap(), "8   line 8");
    }

    #[test]
    fn far_apart_changes_are_separate_hunks() {
        let old = numbered(40);
        let new = old
            .replace("line 3\n", "line three\n")
            .replace("line 30\n", "line thirty\nline thirty-one\n");
        let d = diff(&old, &new);
        assert_eq!(d.hunks.len(), 2);
        assert_eq!(hunk_header(&d.hunks[1]), "@@ -27,7 +27,8 @@");
        let r = rows(&d, 60, &PLAIN);
        assert_eq!(r.iter().filter(|l| l.starts_with("@@")).count(), 2);
        // The gutter is as wide as the largest number shown.
        assert!(r.contains(&" 3 - line 3".to_string()), "{r:?}");
        assert!(r.contains(&"31 + line thirty-one".to_string()), "{r:?}");
    }

    #[test]
    fn a_new_file_is_all_added() {
        let d = diff("", "a\nb\n");
        assert_eq!((d.added, d.removed), (2, 0));
        assert_eq!(hunk_header(&d.hunks[0]), "@@ -0,0 +1,2 @@");
        let b = bx("", "a\nb\n", 40, None);
        assert!(b[0].contains("✎ ~/x.txt (new file)"), "{}", b[0]);
        assert!(b[0].contains("+2 −0"), "{}", b[0]);
        assert!(b.iter().any(|l| l.contains("1 + a")));
    }

    #[test]
    fn every_row_is_the_box_width() {
        let old = "short\n\tindented with a tab\n";
        let new = "short\n\tindented with a tab, now much longer than the box is wide, so it wraps\n日本語のテキストもここにあります。幅の広い文字です。\n";
        for w in [24, 40, 77, 120] {
            for l in bx(old, new, w, None) {
                assert_eq!(width(&l), w + 2, "w={w}: {l:?}");
            }
        }
    }

    #[test]
    fn wide_chars_wrap_under_the_gutter() {
        let d = diff("a\n", "日本語日本語日本語日本語\n");
        let r = rows(&d, 16, &PLAIN);
        // Gutter "1 + " is 4 columns; 12 columns of text hold 6 wide chars.
        assert!(r.contains(&"1 + 日本語日本語".to_string()), "{r:?}");
        assert!(r.contains(&"    日本語日本語".to_string()), "{r:?}");
        for l in &r {
            assert!(width(l) <= 16, "{l:?}");
        }
    }

    #[test]
    fn controls_and_escapes_are_shown_not_sent() {
        let d = diff("x\n", "\x1b[2J\x1b]0;title\x07evil\u{202e}rtl\n");
        let r = rows(&d, 80, &crate::text::block::BOX);
        let all = r.join("\n");
        assert!(!all.contains("\x1b[2J") && !all.contains("\x1b]0"), "{all:?}");
        assert!(all.contains("^[[2J") && all.contains("^G") && all.contains("<U+202E>"));
        assert_eq!(shown("\ta"), "    a");
    }

    #[test]
    fn long_diffs_collapse() {
        let old = numbered(200);
        let new: String = (1..=200)
            .map(|i| if i % 10 == 0 { format!("changed {i}\n") } else { format!("line {i}\n") })
            .collect();
        let d = diff(&old, &new);
        let all = rows(&d, 60, &PLAIN);
        assert!(all.len() > MAX_ROWS);
        let b = bx(&old, &new, 64, Some(MAX_ROWS));
        let gap = b.iter().find(|l| l.contains("more lines")).expect("a gap row");
        let body = b.len() - 3;
        assert!(body <= MAX_ROWS, "{body}");
        // Whole hunks only: the row before the gap is not a hunk header.
        assert!(!b[b.len() - 3].contains("@@"));
        let n: usize = gap
            .split_whitespace()
            .find_map(|w| w.replace(',', "").parse().ok())
            .unwrap();
        assert_eq!(n + body, all.len(), "{gap}");
        // One hunk longer than the limit is cut.
        let big = diff("", &numbered(100));
        let r = rows(&big, 60, &PLAIN);
        let (keep, hidden) = collapse(&r, &big, 60, &PLAIN, MAX_ROWS);
        assert_eq!((keep.len(), hidden), (MAX_ROWS, 101 - MAX_ROWS));
    }

    #[test]
    fn missing_newline_is_marked() {
        let r = rows(&diff("a\nb", "a\nc"), 40, &PLAIN);
        assert!(r.iter().filter(|l| l.contains("no newline at end of file")).count() == 2, "{r:?}");
        let r = rows(&diff("a\nb\n", "a\nb\nc\n"), 40, &PLAIN);
        assert!(!r.iter().any(|l| l.contains("no newline")), "{r:?}");
    }

    #[test]
    fn changed_words_are_marked() {
        let d = diff("let port = 8080;\n", "let port = 9090;\n");
        let l = &d.hunks[0].lines;
        assert_eq!(&l[0].text[l[0].marks[0].0..l[0].marks[0].1], "8080;");
        assert_eq!(&l[1].text[l[1].marks[0].0..l[1].marks[0].1], "9090;");
        let r = rows(&d, 40, &crate::text::block::BOX);
        assert!(r[2].contains("\x1b[7m9090;\x1b[27m"), "{:?}", r[2]);
        // Lines with nothing in common get no marks.
        let d = diff("alpha beta\n", "gamma delta\n");
        assert!(d.hunks[0].lines.iter().all(|l| l.marks.is_empty()));
    }

    #[test]
    fn whitespace_only_changes_are_visible() {
        // A tab for spaces (a Makefile recipe), trailing spaces, a tab at the end and
        // a no-break space: the two lines of each pair must look different.
        for (old, new) in [
            ("all:\n\tcc -o x x.c\n", "all:\n    cc -o x x.c\n"),
            ("keep  \n", "keep\n"),
            ("name = x\t\n", "name = x\n"),
            ("a b\n", "a\u{a0}b\n"),
        ] {
            let d = diff(old, new);
            let r = rows(&d, 60, &PLAIN);
            let del = r.iter().find(|l| l.contains(" - ")).unwrap();
            let add = r.iter().find(|l| l.contains(" + ")).unwrap();
            assert_ne!(del.replace(" - ", ""), add.replace(" + ", ""), "{old:?} -> {new:?}: {r:?}");
        }
        let r = rows(&diff("all:\n\tcc\n", "all:\n    cc\n"), 40, &PLAIN);
        assert!(r.contains(&"2 - →   cc".to_string()), "{r:?}");
        let r = rows(&diff("keep  \n", "keep\n"), 40, &PLAIN);
        assert!(r.contains(&"1 - keep··".to_string()), "{r:?}");
        // Styled, the changed whitespace is in reverse video too.
        let r = rows(&diff("a\tb\n", "a b\n"), 40, &crate::text::block::BOX);
        assert!(r.iter().any(|l| l.contains("\x1b[7m")), "{r:?}");
    }

    #[test]
    fn hidden_text_is_shown() {
        // Unicode tag characters (hidden "AB"), a Hangul filler, a bidi mark.
        let d = diff("x\n", "say hi\u{e0041}\u{e0042}\u{3164}\u{061c}\n");
        let all = rows(&d, 80, &PLAIN).join("\n");
        for want in ["<U+E0041>", "<U+E0042>", "<U+3164>", "<U+061C>"] {
            assert!(all.contains(want), "{want}: {all}");
        }
    }

    #[test]
    fn a_long_path_keeps_the_counts() {
        let d = diff("a\n", "b\n");
        let p = "~/a/very/long/path/that/goes/on/and/on/and/on/forever/file.txt";
        let b = diff_box(DiffSpec {
            head: Head {
                path: p,
                ..Default::default()
            },
            diff: &d,
            lead: vec![],
            max_rows: None,
            gap_note: "",
            foot: "",
            foot_right: "",
            w: 40,
            st: &PLAIN,
        });
        assert!(b[0].contains("+1 −1"), "{}", b[0]);
        assert!(b[0].contains("file.txt") && b[0].contains("~/a/"), "{}", b[0]);
        assert_eq!(width(&b[0]), 42);
    }
}
