//! The input box: ratatui-textarea with readline keys and history.

use crate::text::block::wrap;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::style::Style;
use ratatui_textarea::{CursorMove, TextArea, WrapMode};

pub struct InputBox {
    pub ta: TextArea<'static>,
    history: Vec<String>,
    pos: Option<usize>,
    draft: String,
    placeholder: String,
}

/// What a key meant for the caller.
#[derive(Debug, PartialEq, Eq)]
pub enum Act {
    None,
    Submit(String),
    /// Esc, or Ctrl-C / Ctrl-D on an empty box.
    Cancel,
    /// ↑ on an empty box with no history.
    UpEmpty,
    Tab,
    /// Ctrl-T: next agent.
    NextAgent,
}

fn fresh(placeholder: &str) -> TextArea<'static> {
    let mut ta = TextArea::default();
    ta.set_cursor_line_style(Style::default());
    ta.set_wrap_mode(WrapMode::WordOrGlyph);
    ta.set_placeholder_text(placeholder.to_string());
    ta.set_placeholder_style(Style::new().add_modifier(ratatui::style::Modifier::DIM));
    ta
}

impl InputBox {
    pub fn new(placeholder: &str) -> Self {
        InputBox {
            ta: fresh(placeholder),
            history: vec![],
            pos: None,
            draft: String::new(),
            placeholder: placeholder.into(),
        }
    }

    pub fn text(&self) -> String {
        self.ta.lines().join("\n")
    }

    pub fn is_empty(&self) -> bool {
        self.ta.is_empty()
    }

    pub fn set_text(&mut self, s: &str) {
        self.ta = fresh(&self.placeholder);
        self.ta.insert_str(s);
    }

    pub fn set_placeholder(&mut self, p: &str) {
        self.placeholder = p.into();
        self.ta.set_placeholder_text(p.to_string());
    }

    pub fn clear(&mut self) {
        self.set_text("");
        self.pos = None;
    }

    pub fn remember(&mut self, s: &str) {
        if !s.trim().is_empty() && self.history.last().map(String::as_str) != Some(s) {
            self.history.push(s.to_string());
        }
        self.pos = None;
    }

    /// Rows of text at this inner width (1 to 6).
    pub fn height(&self, inner: u16) -> u16 {
        let w = (inner.max(2) - 1) as usize;
        let n: usize = self
            .ta
            .lines()
            .iter()
            .map(|l| wrap(l, w, true).len().max(1))
            .sum();
        n.clamp(1, 6) as u16
    }

    pub fn paste(&mut self, s: &str) {
        let s = s
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\t', "    ");
        self.ta.insert_str(s);
    }

    fn history_move(&mut self, up: bool) -> bool {
        if self.history.is_empty() {
            return false;
        }
        let next = match (self.pos, up) {
            (None, true) => {
                self.draft = self.text();
                Some(self.history.len() - 1)
            }
            (None, false) => return false,
            (Some(0), true) => Some(0),
            (Some(i), true) => Some(i - 1),
            (Some(i), false) if i + 1 < self.history.len() => Some(i + 1),
            (Some(_), false) => None,
        };
        self.pos = next;
        let t = match next {
            Some(i) => self.history[i].clone(),
            None => self.draft.clone(),
        };
        self.ta = fresh(&self.placeholder);
        self.ta.insert_str(t);
        true
    }

    pub fn key(&mut self, k: KeyEvent) -> Act {
        if k.kind == KeyEventKind::Release {
            return Act::None;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let ta = &mut self.ta;
        match k.code {
            KeyCode::Enter if alt || k.modifiers.contains(KeyModifiers::SHIFT) => {
                ta.insert_newline()
            }
            KeyCode::Char('j') if ctrl => ta.insert_newline(),
            KeyCode::Enter => return Act::Submit(self.text()),
            KeyCode::Esc => return Act::Cancel,
            KeyCode::Char('c') if ctrl => {
                if ta.is_empty() {
                    return Act::Cancel;
                }
                self.clear();
            }
            KeyCode::Char('d') if ctrl => {
                if ta.is_empty() {
                    return Act::Cancel;
                }
                ta.delete_next_char();
            }
            KeyCode::Char('t') if ctrl => return Act::NextAgent,
            KeyCode::Tab | KeyCode::BackTab => return Act::Tab,
            KeyCode::Char('a') if ctrl => ta.move_cursor(CursorMove::Head),
            KeyCode::Char('e') if ctrl => ta.move_cursor(CursorMove::End),
            KeyCode::Char('b') if ctrl => ta.move_cursor(CursorMove::Back),
            KeyCode::Char('f') if ctrl => ta.move_cursor(CursorMove::Forward),
            KeyCode::Char('b') if alt => ta.move_cursor(CursorMove::WordBack),
            KeyCode::Char('f') if alt => ta.move_cursor(CursorMove::WordForward),
            KeyCode::Char('u') if ctrl => {
                ta.delete_line_by_head();
            }
            KeyCode::Char('k') if ctrl => {
                ta.delete_line_by_end();
            }
            KeyCode::Char('w') if ctrl => {
                ta.delete_word();
            }
            KeyCode::Backspace if alt => {
                ta.delete_word();
            }
            KeyCode::Char('d') if alt => {
                ta.delete_next_word();
            }
            KeyCode::Char('h') if ctrl => {
                ta.delete_char();
            }
            KeyCode::Char('y') if ctrl => {
                ta.paste();
            }
            KeyCode::Char('p') if ctrl => return self.up(),
            KeyCode::Char('n') if ctrl => {
                self.history_move(false);
            }
            KeyCode::Char(_) if ctrl => {}
            KeyCode::Char(c) => ta.insert_char(c),
            KeyCode::Backspace => {
                ta.delete_char();
            }
            KeyCode::Delete => {
                ta.delete_next_char();
            }
            KeyCode::Left if ctrl || alt => ta.move_cursor(CursorMove::WordBack),
            KeyCode::Right if ctrl || alt => ta.move_cursor(CursorMove::WordForward),
            KeyCode::Left => ta.move_cursor(CursorMove::Back),
            KeyCode::Right => ta.move_cursor(CursorMove::Forward),
            KeyCode::Home => ta.move_cursor(CursorMove::Head),
            KeyCode::End => ta.move_cursor(CursorMove::End),
            KeyCode::Up => return self.up(),
            KeyCode::Down => {
                if ta.cursor().0 + 1 < ta.lines().len() {
                    ta.move_cursor(CursorMove::Down);
                } else {
                    self.history_move(false);
                }
            }
            _ => {}
        }
        Act::None
    }

    fn up(&mut self) -> Act {
        if self.ta.cursor().0 > 0 {
            self.ta.move_cursor(CursorMove::Up);
            return Act::None;
        }
        if self.ta.is_empty() && self.pos.is_none() && self.history.is_empty() {
            return Act::UpEmpty;
        }
        self.history_move(true);
        Act::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEvent;

    fn k(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }
    fn c(ch: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
    }

    #[test]
    fn readline_keys_and_history() {
        let mut b = InputBox::new("");
        assert_eq!(b.key(k(KeyCode::Up)), Act::UpEmpty);
        for ch in "hello world".chars() {
            b.key(k(KeyCode::Char(ch)));
        }
        b.key(c('w'));
        assert_eq!(b.text(), "hello ");
        b.key(c('a'));
        b.key(k(KeyCode::Char('>')));
        assert_eq!(b.text(), ">hello ");
        b.key(c('k'));
        assert_eq!(b.text(), ">");
        assert_eq!(b.key(k(KeyCode::Enter)), Act::Submit(">".into()));
        b.remember(">");
        b.clear();
        assert_eq!(b.key(k(KeyCode::Up)), Act::None);
        assert_eq!(b.text(), ">");
        b.key(k(KeyCode::Down));
        assert_eq!(b.text(), "");
        assert_eq!(b.key(c('c')), Act::Cancel);
        b.paste("a\r\nb");
        assert_eq!(b.text(), "a\nb");
        assert_eq!(b.height(20), 2);
    }
}
