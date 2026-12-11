//! Lines of terminal text (SGR codes only) to ratatui lines. block.rs and message.rs
//! already dropped every other escape and control character; anything that is not an
//! SGR code is skipped here too, so nothing can move the cursor.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

fn color16(n: u16) -> Color {
    match n {
        0 => Color::Black,
        1 => Color::Red,
        2 => Color::Green,
        3 => Color::Yellow,
        4 => Color::Blue,
        5 => Color::Magenta,
        6 => Color::Cyan,
        7 => Color::Gray,
        8 => Color::DarkGray,
        9 => Color::LightRed,
        10 => Color::LightGreen,
        11 => Color::LightYellow,
        12 => Color::LightBlue,
        13 => Color::LightMagenta,
        14 => Color::LightCyan,
        _ => Color::White,
    }
}

/// Apply one SGR parameter list to a style.
pub fn apply_sgr(mut st: Style, params: &str) -> Style {
    let p: Vec<u16> = params
        .split([';', ':'])
        .map(|x| {
            if x.is_empty() {
                0
            } else {
                x.parse().unwrap_or(u16::MAX)
            }
        })
        .collect();
    let mut i = 0;
    while i < p.len() {
        let n = p[i];
        match n {
            0 => st = Style::default(),
            1 => st = st.add_modifier(Modifier::BOLD),
            2 => st = st.add_modifier(Modifier::DIM),
            3 => st = st.add_modifier(Modifier::ITALIC),
            4 => st = st.add_modifier(Modifier::UNDERLINED),
            5 | 6 => st = st.add_modifier(Modifier::SLOW_BLINK),
            7 => st = st.add_modifier(Modifier::REVERSED),
            9 => st = st.add_modifier(Modifier::CROSSED_OUT),
            22 => st = st.remove_modifier(Modifier::BOLD | Modifier::DIM),
            23 => st = st.remove_modifier(Modifier::ITALIC),
            24 => st = st.remove_modifier(Modifier::UNDERLINED),
            25 => st = st.remove_modifier(Modifier::SLOW_BLINK),
            27 => st = st.remove_modifier(Modifier::REVERSED),
            29 => st = st.remove_modifier(Modifier::CROSSED_OUT),
            30..=37 => st = st.fg(color16(n - 30)),
            39 => st.fg = Some(Color::Reset),
            40..=47 => st = st.bg(color16(n - 40)),
            49 => st.bg = Some(Color::Reset),
            90..=97 => st = st.fg(color16(n - 90 + 8)),
            100..=107 => st = st.bg(color16(n - 100 + 8)),
            38 | 48 => {
                let c = match p.get(i + 1) {
                    Some(5) => {
                        let c = p.get(i + 2).map(|v| Color::Indexed(*v as u8));
                        i += 2;
                        c
                    }
                    Some(2) => {
                        let g = |k: usize| p.get(i + k).copied().unwrap_or(0).min(255) as u8;
                        let c = Some(Color::Rgb(g(2), g(3), g(4)));
                        i += 4;
                        c
                    }
                    _ => None,
                };
                if let Some(c) = c {
                    st = if n == 38 { st.fg(c) } else { st.bg(c) };
                }
            }
            _ => {}
        }
        i += 1;
    }
    st
}

/// One line with SGR codes to a ratatui line.
pub fn line(s: &str) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut st = Style::default();
    let mut text = String::new();
    let b = s.as_bytes();
    let mut i = 0;
    let mut start = 0;
    while i < b.len() {
        if b[i] == 0x1b {
            text.push_str(&s[start..i]);
            // ESC [ params final
            let mut j = i + 1;
            if j < b.len() && b[j] == b'[' {
                j += 1;
                let ps = j;
                while j < b.len() && (0x30..=0x3f).contains(&b[j]) {
                    j += 1;
                }
                while j < b.len() && (0x20..=0x2f).contains(&b[j]) {
                    j += 1;
                }
                if j < b.len() {
                    if b[j] == b'm' {
                        if !text.is_empty() {
                            spans.push(Span::styled(std::mem::take(&mut text), st));
                        }
                        st = apply_sgr(st, &s[ps..j]);
                    }
                    j += 1;
                }
            } else if j < b.len() {
                j += 1;
            }
            i = j;
            start = i;
            continue;
        }
        if b[i] < 0x20 || b[i] == 0x7f {
            text.push_str(&s[start..i]);
            i += 1;
            start = i;
            continue;
        }
        i += 1;
    }
    text.push_str(&s[start..]);
    if !text.is_empty() {
        spans.push(Span::styled(text, st));
    }
    Line::from(spans)
}

pub fn lines(v: &[String]) -> Vec<Line<'static>> {
    v.iter().map(|s| line(s)).collect()
}
