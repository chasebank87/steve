//! Port of block.test.ts.
use steve::text::block::*;

fn strip(s: &str) -> String {
    regex::Regex::new(r"\x1b\[[0-9;:]*m")
        .unwrap()
        .replace_all(s, "")
        .into_owned()
}
const P: Style = PLAIN;
const A: Style = BOX;
/// Every line of a box is 2 spaces + exactly w columns, whatever the style.
fn same_width(lines: &[String], w: usize) {
    for l in lines {
        assert_eq!(width(l), w + 2, "{l:?}");
    }
}
fn ok_exit(secs: f64) -> Exit {
    Exit {
        code: Some(0),
        secs,
        ..Default::default()
    }
}

#[test]
fn width_ascii_wide_emoji() {
    assert_eq!(width("abc"), 3);
    assert_eq!(width("日本語"), 6);
    assert_eq!(width("🎉"), 2);
    assert_eq!(width("👨‍👩‍👧"), 2);
}
#[test]
fn width_sgr_has_none() {
    assert_eq!(width("\x1b[31mred\x1b[0m"), 3);
}
#[test]
fn width_tabs_to_stops() {
    assert_eq!(width("\t"), 8);
    assert_eq!(width("ab\tc"), 9);
    assert_eq!(width("12345678\tx"), 17);
}
#[test]
fn width_other_escapes_vanish() {
    assert_eq!(width("a\x1b[2K\x1b[1Ab\x07\x08c\x1b]0;title\x07d"), 4);
    assert_eq!(width("x\u{202e}y"), 2);
}

#[test]
fn tokens_keep_sgr_drop_movement() {
    let k: Vec<_> = tokens("\x1b[32mok\x1b[3A\x1b[0m")
        .iter()
        .map(|t| t.kind())
        .collect();
    assert_eq!(k, ["sgr", "g", "g", "sgr"]);
}
#[test]
fn tokens_crlf() {
    let k: Vec<_> = tokens("a\r\nb").iter().map(|t| t.kind()).collect();
    assert_eq!(k, ["g", "cr", "nl", "g"]);
}
#[test]
fn tokens_odd_sgr_not_kept() {
    assert!(
        tokens("\x1b[?25l\x1b[>1m")
            .iter()
            .all(|t| t.kind() != "sgr")
    );
}

fn h(s: &str) -> (String, String) {
    hold(s)
}
fn pair(a: &str, b: &str) -> (String, String) {
    (a.into(), b.into())
}
#[test]
fn hold_cut_escape() {
    assert_eq!(h("abc\x1b[3"), pair("abc", "\x1b[3"));
    assert_eq!(h("abc\x1b"), pair("abc", "\x1b"));
    assert_eq!(h("abc\x1b]0;tit"), pair("abc", "\x1b]0;tit"));
}
#[test]
fn hold_complete() {
    assert_eq!(h("abc\x1b[31m"), pair("abc\x1b[31m", ""));
    assert_eq!(h("plain"), pair("plain", ""));
}
#[test]
fn hold_two_byte_and_charset() {
    for e in ["\x1b7", "\x1b8", "\x1b=", "\x1b>", "\x1b(B", "\x1bM"] {
        let s = format!("a{e}b");
        assert_eq!(h(&s), pair(&s, ""));
    }
    assert_eq!(h("a\x1b("), pair("a", "\x1b("));
    assert_eq!(h("a\x1b]0;t\x1b\\b"), pair("a\x1b]0;t\x1b\\b", ""));
}

#[test]
fn fit_pads() {
    assert_eq!(fit("ab", 5), "ab   ");
}
#[test]
fn fit_cuts() {
    assert_eq!(fit("abcdefgh", 5), "abcd…");
    assert!(trunc("abcdefgh", 5).cut);
}
#[test]
fn fit_exact() {
    assert_eq!(fit("abcde", 5), "abcde");
}
#[test]
fn fit_wide_pad() {
    let f = fit("ab日本語", 5);
    assert_eq!(f, "ab日…");
    assert_eq!(width(&f), 5);
    assert_eq!(width(&fit("a日本語", 5)), 5);
}
#[test]
fn fit_emoji() {
    assert_eq!(width(&fit("🎉🎉🎉🎉", 5)), 5);
    assert_eq!(fit("🎉🎉🎉🎉", 5), "🎉🎉…");
}
#[test]
fn fit_tabs() {
    assert_eq!(fit("a\tb", 12), "a       b   ");
}
#[test]
fn fit_sgr_kept_and_reset() {
    let f = fit("\x1b[31mred text here\x1b[0m", 6);
    assert_eq!(strip(&f), "red t…");
    assert!(f.starts_with("\x1b[31m"));
    assert!(f.contains("\x1b[0m"));
    assert_eq!(width(&f), 6);
}
#[test]
fn fit_no_cursor_escape() {
    let f = fit("ok\x1b[2J\x1b[H\x1b[10;10Hboom", 20);
    assert!(!f.contains("\x1b[2J"));
    assert!(!f.contains("\x1b[H"));
    assert_eq!(strip(&f).trim_end(), "okboom");
}
#[test]
fn fit_zero() {
    assert_eq!(fit("abc", 0), "");
}

#[test]
fn wrap_spaces() {
    assert_eq!(
        wrap("one two three four", 9, true),
        ["one two", "three", "four"]
    );
}
#[test]
fn wrap_long_words() {
    assert_eq!(wrap("abcdefghij", 4, true), ["abcd", "efgh", "ij"]);
}
#[test]
fn wrap_without_words() {
    assert_eq!(wrap("ab cd ef", 3, false), ["ab ", "cd ", "ef"]);
}
#[test]
fn wrap_wide() {
    for l in wrap("日本語日本語", 5, true) {
        assert!(width(&l) <= 5);
    }
}
#[test]
fn wrap_carries_color() {
    let w = wrap("\x1b[2mdim words that wrap\x1b[0m", 9, true);
    assert!(w[1].starts_with("\x1b[2m"));
}

#[test]
fn rule_fills_width() {
    for w in [24, 40, 77, 117] {
        assert_eq!(width(&rule(true, "$ ls", "⠹ 1.2s", w, &P)), w);
        assert_eq!(width(&rule(false, "", "", w, &P)), w);
        assert_eq!(
            width(&rule(
                true,
                &format!("$ {}", "x".repeat(300)),
                "⠹ 1.2s",
                w,
                &P
            )),
            w
        );
    }
}
#[test]
fn rule_layout() {
    assert_eq!(rule(true, "$ ls", "", 20, &P), "╭─ $ ls ───────────╮");
    assert_eq!(rule(true, "$ ls", "1s", 20, &P), "╭─ $ ls ────── 1s ─╮");
    assert_eq!(rule(false, "", "", 10, &P), "╰────────╯");
}
#[test]
fn rule_long_command_cut() {
    let r = rule(
        true,
        &title(
            "du -sh ~/Library/* | sort -rh | head -20",
            left_room(30, ""),
            &P,
        )
        .s,
        "",
        30,
        &P,
    );
    assert_eq!(r, "╭─ $ du -sh ~/Library/* |… ──╮");
    assert_eq!(width(&r), 30);
}
#[test]
fn rule_right_dropped() {
    let r = rule(true, "$ something", "⠹ 100.0s", 24, &P);
    assert!(!r.contains("100.0s"));
    assert_eq!(width(&r), 24);
}
#[test]
fn title_multi_line() {
    let t = title("echo a\necho b\necho c", 40, &P);
    assert_eq!(t.s, "$ echo a (+2 lines)");
    assert!(t.cut);
}
#[test]
fn title_controls_visible() {
    assert_eq!(title("echo \x1b[2Jhi", 40, &P).s, "$ echo ^[[2Jhi");
}
#[test]
fn title_wide() {
    let t = title(&"echo 日本語 🎉".repeat(10), left_room(40, ""), &P);
    assert_eq!(width(&rule(true, &t.s, "", 40, &P)), 40);
}

#[test]
fn output_lines_and_partial() {
    let mut o = Output::default();
    o.feed("a\nb\nc");
    assert_eq!(o.count, 2);
    assert_eq!(o.recent(10), ["a", "b", "c"]);
    o.end();
    assert_eq!(o.count, 3);
}
#[test]
fn output_cr_latest_state() {
    let mut o = Output::default();
    o.feed("progress 1\rprogress 2");
    o.feed("\rprogress 3");
    assert_eq!(o.recent(5), ["progress 3"]);
    o.feed("\n");
    o.feed("done\n");
    assert_eq!(o.head, ["progress 3", "done"]);
}
#[test]
fn output_crlf_split() {
    let mut o = Output::default();
    o.feed("a\r");
    o.feed("\nb\r\n");
    assert_eq!(o.head, ["a", "b"]);
}
#[test]
fn output_curl_bar() {
    let mut o = Output::default();
    for i in (0..=100).step_by(25) {
        o.feed(&format!("\r##### {i}%"));
    }
    o.feed("\n");
    assert_eq!(o.head, ["##### 100%"]);
}
#[test]
fn output_split_escape() {
    let mut o = Output::default();
    o.feed("x\x1b[3");
    o.feed("1mred\x1b[0m\n");
    assert_eq!(o.head, ["x\x1b[31mred\x1b[0m"]);
}
#[test]
fn output_color_spans_lines() {
    let mut o = Output::default();
    o.feed("\x1b[32mgreen\nstill\x1b[0m\nplain\n");
    assert!(o.head[1].starts_with("\x1b[32m"));
    assert_eq!(o.head[2], "plain");
}
#[test]
fn output_save_restore_dropped() {
    let mut o = Output::default();
    o.feed("start\n\x1b7saved\x1b8\nline after\nlast line\n");
    o.feed("x\x1b(Bdone\n\x1b[31mred\x1b(B\x1b[m\nplain\n");
    o.end();
    assert_eq!(
        o.head,
        [
            "start",
            "saved",
            "line after",
            "last line",
            "xdone",
            "\x1b[31mred\x1b[m",
            "plain"
        ]
    );
}
#[test]
fn output_cut_escape_at_end() {
    let mut o = Output::default();
    o.feed("tail\x1b[");
    o.end();
    assert_eq!(o.head, ["tail"]);
}
#[test]
fn output_big_one_chunk() {
    let mut o = Output::default();
    let s: Vec<String> = (0..100000)
        .map(|i| format!("\x1b[3{}mrow {}", i % 2, i + 1))
        .collect();
    o.feed(&format!("{}\x1b[0m\n", s.join("\n")));
    o.end();
    assert_eq!(o.count, 100000);
    assert_eq!(strip(&o.head[0]), "row 1");
    let tail: Vec<String> = o.tail.iter().map(|x| strip(x)).collect();
    let want: Vec<String> = (0..10).map(|i| format!("row {}", 99991 + i)).collect();
    assert_eq!(tail, want);
}
#[test]
fn output_huge_cr_line() {
    let mut o = Output::default();
    let s: String = (0..5000).map(|i| format!("\rstep {i}")).collect();
    o.feed(&format!("{s}\n"));
    assert_eq!(o.head, ["step 4999"]);
}
#[test]
fn output_cursor_movement_dropped() {
    let mut o = Output::default();
    o.feed("a\x1b[1A\x1b[2Kb\n");
    assert_eq!(o.head, ["ab"]);
}
#[test]
fn output_head_and_tail() {
    let mut o = Output::default();
    for i in 1..=100 {
        o.feed(&format!("line {i}\n"));
    }
    o.end();
    assert_eq!(o.count, 100);
    assert_eq!(o.recent(3), ["line 98", "line 99", "line 100"]);
    let p = o.pick(30, 15, 3);
    assert_eq!(p.top.len(), 15);
    assert_eq!(p.top[0], "line 1");
    assert_eq!(p.hidden, 82);
    assert_eq!(p.bottom, ["line 98", "line 99", "line 100"]);
}
#[test]
fn output_30_lines_full() {
    let mut o = Output::default();
    for i in 1..=30 {
        o.feed(&format!("l{i}\n"));
    }
    o.end();
    let p = o.pick(30, 15, 3);
    assert_eq!(p.top.len(), 30);
    assert_eq!(p.hidden, 0);
}
#[test]
fn output_31_to_40() {
    let mut o = Output::default();
    for i in 1..=35 {
        o.feed(&format!("l{i}\n"));
    }
    assert_eq!(o.recent(3), ["l33", "l34", "l35"]);
    o.end();
    assert_eq!(o.pick(30, 15, 3).hidden, 35 - 15 - 3);
}
#[test]
fn output_long_lines_capped() {
    let mut o = Output::new(30, 10, 100);
    o.feed(&format!("{}\n", "x".repeat(10000)));
    assert_eq!(o.head[0].len(), 100);
}
#[test]
fn output_empty() {
    let mut o = Output::default();
    o.end();
    assert_eq!(o.count, 0);
}

#[test]
fn stream_border_and_trunc() {
    let mut s = Stream::new(200);
    let out = s.feed(&format!("short\n{}\n\n", "y".repeat(50)), 10, "│ ");
    assert_eq!(out, "│ short\n│ yyyyyyyyy…\n│ \n│ ");
    assert_eq!(s.lines, 3);
}
#[test]
fn stream_partial_line_at_once() {
    let mut s = Stream::new(200);
    assert_eq!(s.feed("Password: ", 20, "│ "), "│ Password: ");
    assert_eq!(s.end(), "\n");
}
#[test]
fn stream_cr_redraw() {
    let mut s = Stream::new(200);
    assert_eq!(s.feed("a\rb\r\nc\n", 10, "> "), "> a\r> \x1b[Kb\n> c\n> ");
    assert_eq!(s.lines, 2);
}
#[test]
fn stream_tqdm_one_row() {
    let mut s = Stream::new(200);
    let mut out = String::new();
    for i in (0..=100).step_by(5) {
        out += &s.feed(&format!("\r{:>3}%|{}|", i, "#".repeat(i / 10)), 30, "│ ");
    }
    out += &s.feed("\n", 30, "│ ");
    assert_eq!(out.split('\n').count(), 2);
    assert!(out.starts_with("│ "));
    assert_eq!(s.lines, 1);
}
#[test]
fn stream_start_opens_row() {
    let mut s = Stream::new(200);
    assert_eq!(s.start("│ "), "│ ");
    assert_eq!(s.feed("out\n", 20, "│ "), "out\n│ ");
    assert_eq!(s.lines, 1);
}
#[test]
fn stream_border_only_parked() {
    let mut s = Stream::new(200);
    s.start("│ ");
    assert_eq!(s.idle(), "");
    assert_eq!(s.feed("after\n", 20, "│ "), "\r│ after\n│ ");
    assert_eq!(s.lines, 1);
}
#[test]
fn stream_border_only_end_wiped() {
    let mut s = Stream::new(200);
    s.start("│ ");
    assert_eq!(s.end(), "\r\x1b[K");
    assert_eq!(s.lines, 0);
}
#[test]
fn stream_unfinished_escape_dropped() {
    let mut s = Stream::new(200);
    s.start("│ ");
    assert_eq!(s.feed("x\x1b(", 20, "│ "), "x");
    assert_eq!(s.end(), "\n");
    assert_eq!(s.lines, 1);
}
#[test]
fn stream_max_lines() {
    let mut s = Stream::new(2);
    s.feed("1\n2\n3\n4\n5", 10, "");
    s.end();
    assert_eq!(s.lines, 2);
    assert_eq!(s.hidden, 3);
}
#[test]
fn stream_parked_prompt() {
    let mut s = Stream::new(200);
    assert_eq!(s.feed("your name? ", 20, "│ "), "│ your name? ");
    assert_eq!(s.idle(), "");
    assert_eq!(s.feed("hello bob\n", 20, "│ "), "│ hello bob\n│ ");
    assert_eq!(s.lines, 2);
    assert_eq!(s.end(), "\r\x1b[K");
}
#[test]
fn stream_parked_progress() {
    let mut s = Stream::new(200);
    s.feed("10%", 20, "│ ");
    s.idle();
    assert_eq!(s.feed("\r20%", 20, "│ "), "\r│ \x1b[K20%");
    assert_eq!(s.feed("\n", 20, "│ "), "\n│ ");
    assert_eq!(s.lines, 1);
}
#[test]
fn stream_parked_then_newline() {
    let mut s = Stream::new(200);
    s.feed("slow", 20, "│ ");
    s.idle();
    assert_eq!(s.feed("\nnext\n", 20, "│ "), "\n│ next\n│ ");
}
#[test]
fn stream_resume() {
    let mut s = Stream::new(200);
    s.start("│ ");
    assert_eq!(s.resume(), "");
    assert_eq!(s.feed("done\n", 20, "│ "), "\r│ done\n│ ");
}
#[test]
fn stream_color_reset() {
    let mut s = Stream::new(200);
    assert_eq!(s.feed("\x1b[31mred\n", 10, ""), "\x1b[31mred\x1b[0m\n");
}

#[test]
fn boxes_same_width() {
    for w in [24, 77, 117] {
        let mut o = Output::default();
        o.feed(&format!(
            "日本語 🎉\n\tTab\n\x1b[1;34mblue\x1b[0m\n{}\n",
            "z".repeat(500)
        ));
        same_width(&live_box(&o, "echo hi", w, &A, 3.2, 1, 10), w);
        o.end();
        same_width(
            &final_box(&o, "echo hi", w, &A, &ok_exit(1.0), true, false),
            w,
        );
        same_width(
            &approval_box(
                "rm -rf ~/x\nrm -rf ~/y",
                &"Remove the folders. ".repeat(10),
                "rm is not read-only",
                true,
                w,
                &ASK,
                "",
            ),
            w,
        );
    }
}
#[test]
fn final_box_collapses() {
    let mut o = Output::default();
    for i in 1..=50 {
        o.feed(&format!("row {i}\n"));
    }
    o.end();
    let b: Vec<String> = final_box(&o, "seq 50", 70, &P, &ok_exit(54.1), true, false)
        .iter()
        .map(|l| l.trim_end().to_string())
        .collect();
    assert_eq!(b.len(), 1 + 15 + 1 + 3 + 1);
    assert!(b[16].contains("┄ 32 more lines (the agent saw all of them) ┄"));
    assert!(b[17].contains("row 48"));
    assert!(b.last().unwrap().contains("✓ exit 0 · 50 lines · 54.1s"));
}
#[test]
fn empty_output_box() {
    let mut o = Output::default();
    o.end();
    let b = final_box(&o, "true", 40, &P, &ok_exit(0.1), true, false);
    assert_eq!(b.len(), 2);
    assert!(b[1].contains("no output"));
}
#[test]
fn footer_failures() {
    assert_eq!(
        exit_text(
            &Exit {
                code: Some(1),
                secs: 2.0,
                lines: 1,
                ..Default::default()
            },
            &P
        ),
        "✗ exit 1 · 1 line · 2.0s"
    );
    assert_eq!(
        exit_text(
            &Exit {
                code: None,
                sig: Some("SIGINT".into()),
                secs: 75.5,
                lines: 0,
                left: true,
                ..Default::default()
            },
            &P
        ),
        "✗ stopped by SIGINT · no output · 1m 15s · a background process is still running"
    );
    // `diff a b; echo done`: exit 0, but a part failed.
    assert_eq!(
        exit_text(
            &Exit {
                code: Some(0),
                secs: 0.2,
                lines: 3,
                warn: true,
                ..Default::default()
            },
            &P
        ),
        "⚠ exit 0 · a part failed · 3 lines · 0.2s"
    );
}
fn body_of(b: &[String]) -> Vec<String> {
    b[1..b.len() - 1]
        .iter()
        .map(|l| {
            let c: Vec<char> = l.chars().collect();
            c[4..c.len() - 2].iter().collect::<String>()
        })
        .collect()
}
#[test]
fn approval_whole_command() {
    let long = format!(
        "/usr/bin/trash -v {}",
        "/Users/me/Downloads/UniversalMac_15.0_Restore.ipsw "
            .repeat(3)
            .trim()
    );
    let b: Vec<String> = approval_box(
        &long,
        "Move the 24G restore image to the Trash.",
        "trash is not on the read-only list",
        true,
        60,
        &P,
        "",
    )
    .iter()
    .map(|x| strip(x))
    .collect();
    let body = body_of(&b);
    let joined: String = body
        .iter()
        .map(|l| l.trim_end())
        .collect::<String>()
        .split_whitespace()
        .collect();
    assert!(joined.contains(&long.split_whitespace().collect::<String>()));
    let words = body.iter().map(|l| l.trim()).collect::<Vec<_>>().join(" ");
    assert!(words.contains("deletes files · asks because: trash is not on the read-only list"));
}
#[test]
fn final_box_whole_when_asked() {
    let long = format!(
        "/usr/bin/trash -v {}",
        "/Users/me/Downloads/a-very-long-file-name.ipsw "
            .repeat(3)
            .trim()
    );
    let mut o = Output::default();
    o.feed("moved\n");
    o.end();
    let e = ok_exit(1.0);
    let b: Vec<String> = final_box(&o, &long, 60, &P, &e, true, true)
        .iter()
        .map(|x| strip(x))
        .collect();
    same_width(&b, 60);
    let joined: String = body_of(&b)
        .iter()
        .map(|l| l.trim_end())
        .collect::<String>()
        .split_whitespace()
        .collect();
    assert!(joined.contains(&(long.split_whitespace().collect::<String>() + "┄")));
    assert!(b[b.len() - 2].contains("moved"));
    assert_eq!(final_box(&o, &long, 60, &P, &e, true, false).len(), 3);
    assert_eq!(final_box(&o, "ls", 60, &P, &e, true, true).len(), 3);
}
#[test]
fn approval_numbers_lines() {
    let b = approval_box("echo a\necho b", "", "two lines", false, 40, &P, "");
    assert!(b[1].contains("  1 │ echo a"));
    assert!(b[2].contains("  2 │ echo b"));
}
#[test]
fn box_with_nothing() {
    let b = boxed(BoxSpec {
        head: "",
        right: "",
        rows: vec![],
        foot: "",
        foot_right: "",
        w: 10,
        st: &P,
    });
    assert_eq!(b, ["  ╭────────╮", "  ╰────────╯"]);
}
#[test]
fn box_width_rules() {
    assert_eq!(box_width(Some(80)), 77);
    assert_eq!(box_width(Some(200)), 120);
    assert_eq!(box_width(Some(10)), 24);
    assert_eq!(box_width(None), 77);
    assert!(!fits_box(Some(29)));
    assert!(fits_box(Some(30)));
    // Cards and the input box never get wider than a narrow terminal (drawn 2 in).
    assert_eq!(card_width(Some(80)), 77);
    assert_eq!(card_width(Some(24)), 21);
    assert_eq!(card_width(Some(10)), 12);
    for c in 15..200u16 {
        assert!(card_width(Some(c)) + 2 <= c as usize, "{c}");
    }
}

#[test]
fn may_prompt_yes() {
    for c in [
        "sudo rm -rf /x",
        "ls && sudo du -sh /",
        "ssh host uptime",
        "read x",
        "git push",
        "rm -i a",
        "rm -rf -i a",
        "passwd",
        "(sudo ls)",
        "echo hi | sudo tee x",
        "time sudo ls",
        "/usr/bin/sudo du -sh /private/var",
        "LANG=C sudo ls",
        "if true; then sudo ls; fi",
        "for f in a b; do sudo rm $f; done",
        "/usr/bin/ssh host",
        "env FOO=1 sudo ls",
        "echo a\nsudo ls",
        "git -C repo fetch",
        "! sudo true",
        "cd /x && /bin/rm -i y",
    ] {
        assert!(may_prompt(c), "{c}");
    }
}
#[test]
fn may_prompt_no() {
    for c in [
        "ls -la",
        "du -sh ~/Library/*",
        "echo read",
        "grep sudo file",
        "brew list",
        "git status",
        "rm -rf a",
        "pseudo x",
        "find . -iname x",
        "brew upgrade",
        "rsync -a --progress a b",
        "cat f.json | python3 -m json.tool",
        "softwareupdate -l",
        "ls ~/.ssh",
        "sqlite3 db 'select 1 where x in (select 1)'",
        "python3 -c 'print(1)'",
        "curl -fsSL x | sh",
        "git status --short",
        "echo --time",
    ] {
        assert!(!may_prompt(c), "not: {c}");
    }
}

// ---------- the note above a run box ----------

fn one(why: &str, w: usize, st: &Style) -> String {
    let v = note_lines(why, w, st, false);
    assert_eq!(v.len(), 1, "{v:?}");
    v[0].clone()
}

#[test]
fn note_plain() {
    assert_eq!(
        one("Checking free space and sizing your biggest folders", 77, &P),
        "  ◆ Checking free space and sizing your biggest folders"
    );
}

#[test]
fn note_styled_all_cyan() {
    let l = one("Checking free space", 77, &A);
    assert_eq!(l, "  \x1b[36m◆ Checking free space\x1b[0m");
    assert_eq!(strip(&l), "  ◆ Checking free space");
}

#[test]
fn note_empty_is_nothing() {
    for w in ["", "   ", "\n\t ", "\x1b[31m\x1b[0m", "\u{200b}"] {
        assert!(note_lines(w, 77, &A, true).is_empty(), "{w:?}");
    }
}

#[test]
fn note_wraps_to_two_lines_then_cuts() {
    let why = "Checking which folders in your home directory use the most space right now, starting with Library and then Developer and Caches";
    for w in [24usize, 30, 40, 60] {
        for st in [P, A] {
            let v = note_lines(why, w, &st, false);
            assert_eq!(v.len(), 2, "w={w} {v:?}");
            for l in &v {
                assert!(width(l) <= w + 2, "w={w} {l:?}");
            }
        }
        let v = note_lines(why, w, &P, false);
        assert!(v[1].ends_with('…'), "{v:?}");
        assert!(v[1].starts_with("    "), "the second line sits under the text: {v:?}");
    }
    // Two lines' worth fits without a cut.
    let v = note_lines("Checking which folders use the most space right now", 40, &P, false);
    assert_eq!(v.len(), 2);
    assert!(!v[1].ends_with('…'), "{v:?}");
    let short = note_lines("Listing caches", 24, &P, false);
    assert_eq!(short, vec!["  ◆ Listing caches".to_string()]);
}

#[test]
fn note_hook_rows() {
    let v = note_lines("Listing caches", 77, &P, true);
    assert_eq!(v, vec!["  ◆ Listing caches".to_string(), "  │".to_string()]);
    let v = note_lines("Checking which folders use the most space right now", 40, &P, true);
    assert_eq!(v.len(), 3);
    assert!(v[1].starts_with("  │ "), "{v:?}");
    assert_eq!(v[2], "  │");
    let v = note_lines("Checking free space", 77, &A, true);
    assert_eq!(v[1], "  \x1b[36m│\x1b[0m");
}

#[test]
fn under_hook_moves_the_box() {
    let lines = vec!["  ╭─ $ ls ──╮".to_string(), "  │ a      │".to_string(), "  ╰─ ✓ ───╯".to_string()];
    let v = under_hook(lines, &P);
    assert_eq!(v[0], "  ╰─▶ ╭─ $ ls ──╮");
    assert_eq!(v[1], "      │ a      │");
    assert_eq!(v[2], "      ╰─ ✓ ───╯");
}

#[test]
fn note_wide_chars() {
    let why = "日本語のフォルダを確認しています、とても長い説明です。さらに長い説明を続けます、もっと長く";
    for w in [24usize, 25, 31] {
        for l in note_lines(why, w, &A, true) {
            assert!(width(&l) <= w + 2, "w={w} {l:?}");
        }
    }
    assert_eq!(one("Sizing 🎉 folders", 77, &P), "  ◆ Sizing 🎉 folders");
}

#[test]
fn note_sanitized() {
    let l = one("Checking\x1b[2J\x1b]0;pwn\x07 the\ndisk\r\n  now\x07\u{202e}.", 77, &P);
    assert_eq!(l, "  ◆ Checking the disk now");
    assert!(!l.contains('\x1b'));
    // An ellipsis stays; one trailing period goes.
    assert_eq!(one("Waiting...", 77, &P), "  ◆ Waiting...");
    assert_eq!(one("Listing caches.", 77, &P), "  ◆ Listing caches");
}

#[test]
fn note_exact_fit_not_wrapped() {
    // 4 columns of lead and marker, then the text: exactly 2 + w columns on one line.
    let why = "x".repeat(40);
    let v = note_lines(&why, 42, &P, false);
    assert_eq!(v.len(), 1);
    assert_eq!(width(&v[0]), 44);
    let v = note_lines(&why, 41, &P, false);
    assert_eq!(v.len(), 2, "one column short: it wraps");
}

#[test]
fn quiet_footer() {
    let home = std::env::var("HOME").unwrap_or_default();
    let (l, r, u) = still_running(Some(&format!("{home}/Documents/work")), None, 40, 77, &P);
    assert_eq!(l, "still running · reading ~/Documents/work");
    assert!(r.is_empty() && u.is_none());
    let (l, _, _) = still_running(None, None, 130, 77, &P);
    assert_eq!(l, "still running · no new output for 2m");
    // A cloud note on the right when there is room, else under the box.
    let (l, r, u) = still_running(Some("/Users/x/Documents"), Some("iCloud folder, slow"), 40, 77, &P);
    assert_eq!(r, "iCloud folder, slow");
    assert!(u.is_none());
    assert!(l.ends_with("/Users/x/Documents"));
    let deep = format!("/{}", ["very", "deep", "folder", "names", "here"].repeat(6).join("/"));
    for w in [30usize, 40, 60, 77] {
        let (l, r, u) = still_running(Some(&deep), Some("iCloud folder, slow"), 40, w, &P);
        let line = rule(false, &l, &r, w, &P);
        assert_eq!(width(&line), w, "w={w} {line:?}");
        assert!(l.contains('…'), "the path is cut in the middle: {l:?}");
        assert!(l.ends_with("here"), "{l:?}");
        assert!(r.is_empty() != u.is_none(), "the note is in one place");
        assert!(strip(&line).contains("iCloud") || u.is_some());
    }
    let o = Output::default();
    let foot = still_running(Some(&deep), Some("iCloud folder, slow"), 40, 30, &A);
    let b = live_box_foot(&o, "du -sh ~/Documents", 30, &A, 41.0, 3, 10, &foot);
    assert!(strip(b.last().unwrap()).trim() == "iCloud folder, slow" || strip(&b[b.len() - 1]).contains("iCloud"));
    let foot = still_running(Some("/a/b"), None, 40, 60, &A);
    let b = live_box_foot(&o, "du -sh ~/Documents", 60, &A, 41.0, 3, 10, &foot);
    assert!(strip(b.last().unwrap()).contains("still running · reading /a/b"));
    assert!(!strip(&b.join("\n")).contains("Ctrl-C stops"));
}

