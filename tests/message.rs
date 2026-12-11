//! Port of message.test.ts.
use steve::text::block::width;
use steve::text::message::*;

fn strip(s: &str) -> String {
    regex::Regex::new(r"\x1b\[[0-9;:]*m")
        .unwrap()
        .replace_all(s, "")
        .into_owned()
}
/// Feed `pieces` one by one; every row given out, in order.
fn run(pieces: &[&str], cols: usize, st: MsgStyle) -> Vec<String> {
    let mut m = Message::new(st, cols);
    let mut out = vec![];
    for p in pieces {
        out.extend(m.feed(p));
    }
    out.extend(m.end());
    out
}
fn whole(s: &str, cols: usize, st: MsgStyle) -> Vec<String> {
    run(&[s], cols, st)
}
/// Every split point, and every piece one character long, must give the same rows.
fn same_any_split(s: &str, cols: usize, st: MsgStyle) -> Vec<String> {
    let want = whole(s, cols, st);
    for (i, _) in s.char_indices().skip(1) {
        assert_eq!(
            run(&[&s[..i], &s[i..]], cols, st),
            want,
            "split at {i} of {s:?}"
        );
    }
    let chars: Vec<String> = s.chars().map(String::from).collect();
    let refs: Vec<&str> = chars.iter().map(String::as_str).collect();
    assert_eq!(run(&refs, cols, st), want, "char by char: {s:?}");
    want
}
const P: MsgStyle = PLAIN_MSG;
const A: MsgStyle = ANSI_MSG;

#[test]
fn marker_and_hanging_indent() {
    assert_eq!(
        whole(
            "Your disk has plenty of room, so nothing is urgent at all.",
            30,
            P
        ),
        [
            " ● Your disk has plenty of",
            "   room, so nothing is urgent",
            "   at all."
        ]
    );
}
#[test]
fn bullets_and_numbers_hang() {
    assert_eq!(
        whole(
            "Items:\n\n- first item that wraps around here\n- second\n1. one that also wraps around\n10. ten",
            30,
            P
        ),
        [
            " ● Items:",
            "",
            "   • first item that wraps",
            "     around here",
            "   • second",
            "   1. one that also wraps",
            "      around",
            "   10. ten",
        ]
    );
}
#[test]
fn nested_bullets() {
    assert_eq!(
        whole("- top\n  - nested one\n  Safe to delete.", 40, P),
        [" ● • top", "     ◦ nested one", "     Safe to delete."]
    );
}
#[test]
fn headings_bold() {
    let r = whole("## Summary\ntext", 40, A);
    assert!(r[0].contains("\x1b[1mSummary"));
    assert_eq!(strip(&r[0]), " ● Summary");
}
#[test]
fn blank_lines_single() {
    assert_eq!(whole("\n\na\n\n\n\nb\n\n\n", 40, P), [" ● a", "", "   b"]);
}
#[test]
fn fenced_code() {
    let r = whole(
        "Run:\n```bash\nxcrun simctl delete unavailable\n```\nDone.",
        40,
        A,
    );
    let s: Vec<String> = r.iter().map(|x| strip(x)).collect();
    assert_eq!(
        s,
        [
            " ● Run:",
            "     xcrun simctl delete unavailable",
            "   Done."
        ]
    );
    assert!(r[1].contains("\x1b[35mxcrun"));
}
#[test]
fn long_fenced_code_cut() {
    assert_eq!(
        whole(&format!("```\n{}\n```", "x".repeat(50)), 30, P),
        [
            format!(" ●   {}", "x".repeat(25)),
            format!("     {}", "x".repeat(25))
        ]
    );
}
#[test]
fn long_url_cut_not_lost() {
    let url = format!("https://example.com/{}", "a".repeat(60));
    let r = whole(&format!("See {url} now"), 40, P);
    let joined: String = r
        .iter()
        .map(|l| l.chars().skip(3).collect::<String>())
        .collect::<String>()
        .replace(' ', "");
    assert_eq!(joined, format!("See{url}now"));
    for l in &r {
        assert!(width(l) <= 40);
    }
}
#[test]
fn wide_chars_wrap() {
    let r = whole("日本語のテキストはとても長いのでここで折り返します", 20, P);
    for l in &r {
        assert!(width(l) <= 20);
    }
    assert_eq!(
        r.iter()
            .map(|l| l.chars().skip(3).collect::<String>())
            .collect::<String>(),
        "日本語のテキストはとても長いのでここで折り返します"
    );
}
#[test]
fn rows_never_pass_width() {
    let text = "**Bold** start, then `code span here` and 🎉 emoji, 日本 wide, and - more words to wrap around a lot.\n- bullet with `a/very/long/path/that/goes/on/and/on/forever.txt` in it";
    for cols in [20, 30, 41, 80] {
        for l in whole(text, cols, A) {
            assert!(width(&l) <= cols, "{cols}: {l:?}");
        }
    }
}
#[test]
fn width_cap() {
    assert_eq!(msg_width(Some(80)), 79);
    assert_eq!(msg_width(Some(200)), 100);
    assert!(msg_width(None) > 10_000);
}

fn txt(s: &str) -> String {
    inline(s, false, false)
        .0
        .iter()
        .map(|c| c.s.as_str())
        .collect()
}
#[test]
fn inline_bold_and_code() {
    let (cells, _) = inline("a **b** `c`", false, false);
    assert_eq!(
        cells.iter().map(|c| c.s.as_str()).collect::<String>(),
        "a b c"
    );
    assert!(cells[2].b);
    assert!(cells[4].c);
}
#[test]
fn inline_unclosed_literal() {
    assert_eq!(txt("2 ** 3 and `x"), "2 ** 3 and `x");
}
#[test]
fn inline_double_backticks() {
    assert_eq!(txt("``a ` b``"), "a ` b");
}
#[test]
fn inline_no_bold_in_code() {
    assert_eq!(txt("`**x**`"), "**x**");
}
#[test]
fn inline_partial_stable() {
    assert_eq!(inline("ab **cd ef", true, false).1, 3);
    assert_eq!(inline("ab `cd ef", true, false).1, 3);
    assert_eq!(inline("ab cd", true, false).1, 4);
}
#[test]
fn inline_ansi() {
    assert_eq!(
        whole("a **b** `c`", 40, A)[0],
        " \x1b[35m●\x1b[0m a \x1b[1mb\x1b[22m \x1b[35mc\x1b[0m"
    );
}

#[test]
fn streaming_any_split() {
    let cases = [
        "Remove **the big restore image** first, then the simulator runtimes you no longer use.",
        "Run `xcrun simctl delete unavailable` to drop old simulators and `brew cleanup -s` too.",
        "Done 🎉 family 👨‍👩‍👧 flags 🇯🇵 and more text so it wraps at least once or twice here.",
        "日本語のテキストはとても長いのでここで折り返します。ほかにも文字があります。",
        "Docs: https://developer.apple.com/documentation/xcode/managing-simulators-and-their-runtimes ok",
        "- one **two** three four five six\n  - nested `code` item with words\n  continuation text here\n2. numbered item that wraps around",
        "Try:\n```sh\ndu -sh ~/Library/Developer/CoreSimulator/Devices | sort -rh | head -20\n```\nThen tell me.",
        "This ** never closes and the line is long enough to wrap a few times over.",
        "Use ``a ` b`` and `c` and ``` inline and more words to wrap around a bit.",
    ];
    for s in cases {
        same_any_split(s, 30, A);
        same_any_split(s, 80, A);
    }
}
#[test]
fn long_paragraph_rows_before_line_ends() {
    let mut m = Message::new(P, 30);
    let rows = m.feed("one two three four five six seven eight nine ten eleven twelve");
    assert!(rows.len() >= 2);
    assert_eq!(rows[0], " ● one two three four five six");
}
#[test]
fn open_bold_holds_rows() {
    let mut m = Message::new(P, 30);
    assert!(
        m.feed("x **one two three four five six seven eight nine")
            .is_empty()
    );
    let rows = m.feed("** ten eleven twelve thirteen fourteen");
    assert!(!rows.is_empty());
    assert_eq!(strip(&rows[0]), " ● x one two three four five");
}
#[test]
fn short_lines_at_newline() {
    let mut m = Message::new(P, 80);
    assert!(m.feed("Hello").is_empty());
    assert_eq!(m.feed(" there\nNext"), [" ● Hello there"]);
    assert_eq!(m.end(), ["   Next"]);
}

#[test]
fn sanitize_drops_escapes() {
    assert_eq!(
        sanitize("a\x1b[2Jb\x1b]0;x\x07c\x07\nd\u{202e}e\tf"),
        "abc\nde    f"
    );
}
#[test]
fn sanitize_split_escape() {
    let r = run(&["hi \x1b", "[2J there"], 40, P).join("\n");
    assert!(!r.contains('\x1b'));
}
#[test]
fn sanitize_keeps_zwj() {
    assert_eq!(sanitize("👨\u{200d}👩\u{200d}👧"), "👨\u{200d}👩\u{200d}👧");
    assert_eq!(sanitize("می\u{200c}خواهم"), "می\u{200c}خواهم");
    assert_eq!(sanitize("a\u{200e}b\u{200f}c\u{2067}d"), "abcd");
    assert_eq!(
        whole("family 👨\u{200d}👩\u{200d}👧 here", 40, P),
        [" ● family 👨\u{200d}👩\u{200d}👧 here"]
    );
}
#[test]
fn fuzz_repros() {
    let cases: [(&[&str], usize); 3] = [
        (&["w", "ord1. *👨\u{200d}👩\u{200d}👧longeré ` `", "a"], 24),
        (&[" ", "😀😀rdlonger         ** *", "*d"], 24),
        (&["中", "文字符`é中文字符|**|` `` `", "`\n"], 24),
    ];
    for (pieces, cols) in cases {
        assert_eq!(
            run(pieces, cols, P),
            whole(&pieces.concat(), cols, P),
            "{pieces:?}"
        );
    }
}
#[test]
fn wrap_cells_breaks_at_spaces() {
    let cells: Vec<Cell> = "aa bb cc"
        .chars()
        .map(|c| Cell {
            s: c.to_string(),
            w: 1,
            b: false,
            c: false,
        })
        .collect();
    let r = wrap_cells(&cells, 0, 5, 5, true);
    assert_eq!(
        r.iter().map(|x| (x.from, x.to)).collect::<Vec<_>>(),
        [(0, 5), (6, 8)]
    );
}

#[test]
fn ansi_lines_keep_only_sgr() {
    let l = steve::text::ansi::line("\x1b[31mred\x1b[0m \x1b[2Jplain\x07");
    let text: String = l.spans.iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(text, "red plain");
    assert_eq!(l.spans[0].style.fg, Some(ratatui::style::Color::Red));
}
