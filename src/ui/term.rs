//! The terminal: a ratatui inline viewport at the bottom (the live area), lines pushed
//! into normal scrollback above it, and a key reader that can be paused.
//!
//! Hard-won rules (see the research notes in .scratch/steve):
//! - No crossterm EventStream: its thread holds the reader lock, so every cursor
//!   position query (Terminal::with_options) stalls. A thread polls with a timeout
//!   and is paused before any query and while a child owns the terminal.
//! - ratatui's own inline resize clears the whole screen on a horizontal shrink. On
//!   resize steve finds its parked cursor (the viewport's top-left), wipes from there
//!   down and builds a fresh viewport.
//! - Never ratatui::restore() for an inline viewport; leave by clearing the live area
//!   and putting the cursor where the shell prompt should go.

use crate::text::ansi;
use crate::text::block::card_width;
use crossterm::event::{self, Event};
use crossterm::{cursor, execute, queue, terminal};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Widget};
use ratatui::{Terminal, TerminalOptions, Viewport};
use std::io::{self, Stdout, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

use super::input::InputBox;

pub type Term = Terminal<CrosstermBackend<Stdout>>;

/// STEVE_DEBUG_LOG=<file>: a trace of viewport changes, for debugging layout.
pub fn debug(msg: impl FnOnce() -> String) {
    if let Some(p) = std::env::var_os("STEVE_DEBUG_LOG")
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
    {
        let _ = writeln!(f, "{}", msg());
    }
}

// ---------- key reader ----------

pub struct Keys {
    pub rx: mpsc::UnboundedReceiver<Event>,
    ctl: Arc<(Mutex<bool>, Condvar, AtomicBool)>,
    paused: bool,
}

impl Keys {
    pub fn start(paused: bool) -> Keys {
        let (tx, rx) = mpsc::unbounded_channel();
        // (paused-ack, condvar, want-pause)
        let ctl = Arc::new((Mutex::new(false), Condvar::new(), AtomicBool::new(paused)));
        let c = ctl.clone();
        std::thread::spawn(move || {
            loop {
                if c.2.load(Ordering::SeqCst) {
                    let mut p = c.0.lock().unwrap();
                    *p = true;
                    c.1.notify_all();
                    while c.2.load(Ordering::SeqCst) {
                        p = c.1.wait(p).unwrap();
                    }
                    *p = false;
                    continue;
                }
                match event::poll(Duration::from_millis(30)) {
                    Ok(true) => match event::read() {
                        Ok(ev) => {
                            if tx.send(ev).is_err() {
                                return;
                            }
                        }
                        Err(_) => return,
                    },
                    Ok(false) => {}
                    Err(_) => return,
                }
            }
        });
        let k = Keys { rx, ctl, paused };
        if paused {
            k.wait_paused();
        }
        k
    }

    fn wait_paused(&self) {
        let mut p = self.ctl.0.lock().unwrap();
        while !*p {
            p = self.ctl.1.wait(p).unwrap();
        }
    }

    /// Returns once the thread no longer touches the terminal.
    pub fn pause(&mut self) {
        if self.paused {
            return;
        }
        self.paused = true;
        self.ctl.2.store(true, Ordering::SeqCst);
        self.wait_paused();
    }

    pub fn resume(&mut self) {
        if !self.paused {
            return;
        }
        self.paused = false;
        let _g = self.ctl.0.lock().unwrap();
        self.ctl.2.store(false, Ordering::SeqCst);
        self.ctl.1.notify_all();
    }

    /// Throw away keys typed before a prompt appeared, so a stray Enter cannot answer it.
    pub fn drain(&mut self) {
        let was = self.paused;
        self.pause();
        while event::poll(Duration::from_millis(0)).unwrap_or(false) {
            if event::read().is_err() {
                break;
            }
        }
        while self.rx.try_recv().is_ok() {}
        if !was {
            self.resume();
        }
    }
}

// ---------- the screen ----------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    None,
    Tool,
    Msg,
    User,
    /// The one-line note above a run block: opens a section the block joins.
    Note,
}

/// Blank rows above and below the text in the input box.
const BOX_PAD: u16 = 1;

pub fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}
pub fn accent() -> Style {
    Style::new().fg(Color::Magenta)
}

/// The input box's frame: title (agent · model), hint at the bottom.
pub struct Chrome {
    pub title: String,
    pub sub: String,
    pub hint: String,
    pub border: Style,
}

pub struct Screen {
    pub tty: bool,
    term: Option<Term>,
    height: u16,
    pub keys: Keys,
    /// Something went to scrollback: the shell prompt goes below it on exit.
    pub pushed: bool,
    last: Section,
    /// Lines shown at the top of the live area until something goes to scrollback
    /// (the request, so a quick Tab leaves the screen as it was).
    pub pending: Vec<String>,
    /// The prompt's column when started from the widget (for an in-place exit).
    pub prompt_col: Option<u16>,
    /// Owned by a running command (raw mode off, no viewport).
    released: bool,
    /// Keys typed while a read-only command ran, for the reply box.
    pub typeahead: Vec<Event>,
}

fn new_term(h: u16) -> io::Result<Term> {
    Terminal::with_options(
        CrosstermBackend::new(io::stdout()),
        TerminalOptions {
            viewport: Viewport::Inline(h),
        },
    )
}

pub fn size() -> (u16, u16) {
    terminal::size().unwrap_or((80, 24))
}

impl Screen {
    pub fn new(tty: bool, zle: bool) -> io::Result<Screen> {
        if !tty {
            return Ok(Screen {
                tty,
                term: None,
                height: 0,
                keys: Keys {
                    rx: mpsc::unbounded_channel().1,
                    ctl: Arc::new((Mutex::new(true), Condvar::new(), AtomicBool::new(true))),
                    paused: true,
                },
                pushed: false,
                last: Section::None,
                pending: vec![],
                prompt_col: None,
                released: true,
                typeahead: vec![],
            });
        }
        terminal::enable_raw_mode()?;
        let mut out = io::stdout();
        execute!(out, crossterm::event::EnableBracketedPaste, cursor::Hide)?;
        let mut prompt_col = None;
        if zle {
            // Started from the ? widget: the cursor is at the end of the prompt line.
            // Remember the column, then start on the next line, so the prompt row is
            // always the row above the viewport.
            if let Ok((c, _)) = cursor::position() {
                prompt_col = Some(c);
            }
            out.write_all(b"\r\n")?;
            out.flush()?;
        }
        let height = 4;
        let term = new_term(height)?;
        let keys = Keys::start(false);
        Ok(Screen {
            tty,
            term: Some(term),
            height,
            keys,
            pushed: false,
            last: Section::None,
            pending: vec![],
            prompt_col,
            released: false,
            typeahead: vec![],
        })
    }

    pub fn cols(&self) -> u16 {
        size().0
    }

    fn top(&mut self) -> u16 {
        self.term
            .as_mut()
            .map(|t| t.get_frame().area().y)
            .unwrap_or(0)
    }

    /// Rebuild the viewport with height `h` at the same top row.
    fn rebuild(&mut self, h: u16) -> io::Result<()> {
        let paused = self.keys.paused;
        self.keys.pause();
        let top = self.top();
        self.term = None;
        execute!(
            io::stdout(),
            cursor::MoveTo(0, top),
            terminal::Clear(terminal::ClearType::FromCursorDown)
        )?;
        self.term = Some(new_term(h)?);
        debug(|| {
            format!(
                "rebuild h={h} top={top} -> {:?}",
                self.term.as_mut().map(|t| t.get_frame().area())
            )
        });
        self.height = h;
        if !paused {
            self.keys.resume();
        }
        Ok(())
    }

    /// After a resize: find the parked cursor (the viewport's top-left), wipe from
    /// there down and start a fresh viewport, keeping what is above.
    pub fn resized(&mut self) -> io::Result<()> {
        if !self.tty || self.released {
            return Ok(());
        }
        let paused = self.keys.paused;
        self.keys.pause();
        let y = cursor::position()
            .map(|p| p.1)
            .unwrap_or_else(|_| self.top());
        self.term = None;
        execute!(
            io::stdout(),
            cursor::MoveTo(0, y),
            terminal::Clear(terminal::ClearType::FromCursorDown)
        )?;
        self.term = Some(new_term(self.height)?);
        if !paused {
            self.keys.resume();
        }
        Ok(())
    }

    /// `boxed`: the section opens with a box top. Boxes always get a blank line
    /// before them, unless their note line sits right above.
    fn section_gap(&mut self, k: Section, boxed: bool) -> bool {
        let gap = self.last != Section::None
            && !(k == Section::Tool
                && (self.last == Section::Note || (self.last == Section::Tool && !boxed)));
        self.last = k;
        gap
    }

    /// Put lines into scrollback, opening a new section (one blank line between
    /// sections; tool activity that follows tool activity or a note touches it).
    pub fn push(&mut self, k: Section, lines: Vec<String>) {
        self.push_inner(Some(k), lines)
    }

    /// More rows of the section that is already open (a message still streaming).
    pub fn push_more(&mut self, lines: Vec<String>) {
        self.push_inner(None, lines)
    }

    fn push_inner(&mut self, k: Option<Section>, mut lines: Vec<String>) {
        if lines.is_empty() {
            return;
        }
        let mut all = std::mem::take(&mut self.pending);
        if !all.is_empty() {
            self.last = Section::User;
        }
        let boxed = lines
            .first()
            .is_some_and(|l| crate::text::message::sanitize(l).trim_start().starts_with('╭'));
        if let Some(k) = k
            && self.section_gap(k, boxed)
        {
            all.push(String::new());
        }
        all.append(&mut lines);
        self.pushed = true;
        // Nothing may be wider than the terminal: ratatui would cut it.
        if self.tty {
            let cols = size().0.max(10) as usize;
            all = all
                .into_iter()
                .flat_map(|l| {
                    if crate::text::block::width(&l) <= cols {
                        return vec![l];
                    }
                    crate::text::block::wrap(&l, cols.saturating_sub(4).max(8), true)
                        .into_iter()
                        .enumerate()
                        .map(|(i, x)| if i == 0 { x } else { format!("    {x}") })
                        .collect()
                })
                .collect();
        }
        if !self.tty || self.released {
            let mut out = io::stdout();
            for l in &all {
                let s = if self.tty { l.clone() } else { strip_sgr(l) };
                let _ = write!(out, "{s}{}", if self.tty { "\r\n" } else { "\n" });
            }
            let _ = out.flush();
            return;
        }
        debug(|| format!("push {:?} (last section {:?}, k {k:?})", all, self.last));
        let Some(t) = self.term.as_mut() else { return };
        let w = size().0;
        // Long pushes go in screen-sized pieces.
        for chunk in all.chunks(200) {
            let text: Vec<Line> = ansi::lines(chunk);
            let h = text.len() as u16;
            let _ = t.insert_before(h, |buf| {
                Paragraph::new(text).render(
                    Rect {
                        width: w.min(buf.area.width),
                        ..buf.area
                    },
                    buf,
                );
            });
        }
    }

    /// The rows the live area starts with: the pending request, and one blank row
    /// between the transcript (or the request) and what follows.
    fn lead(&self, more: bool) -> Vec<String> {
        let mut v = self.pending.clone();
        if (v.is_empty() && self.pushed) || (!v.is_empty() && more) {
            v.push(String::new());
        }
        v
    }

    /// Whether `above` rows, an input box of `input_rows` text rows and `below` rows
    /// fit in the live area whole.
    pub fn fits(&self, above: usize, input_rows: Option<u16>, below: usize) -> bool {
        let rows = size().1;
        let lead = self.lead(above > 0).len();
        let ih = input_rows.map(|r| r + 2 + 2 * BOX_PAD).unwrap_or(0) as usize;
        lead + above + ih + below <= rows.saturating_sub(1).max(1) as usize
    }

    /// Draw the live area: lines above the input box, the box, lines below.
    pub fn draw(
        &mut self,
        above: &[String],
        input: Option<(&InputBox, &Chrome)>,
        below: &[String],
    ) {
        if !self.tty || self.released {
            return;
        }
        let (cols, rows) = size();
        let mut above_all = self.lead(!above.is_empty());
        above_all.extend(above.iter().cloned());
        let bw = card_width(Some(cols)) as u16;
        let ih = input
            .map(|(i, _)| i.height(bw.saturating_sub(5)) + 2 + 2 * BOX_PAD)
            .unwrap_or(0);
        let max = rows.saturating_sub(1).max(1);
        // Too tall: drop rows from the top, so the end of a card and the keys to
        // answer it always show.
        let total = above_all.len() as u16 + ih + below.len() as u16;
        if total > max {
            let cut = ((total - max) as usize).min(above_all.len());
            above_all.drain(..cut);
        }
        let want = (above_all.len() as u16 + ih + below.len() as u16)
            .max(1)
            .min(max);
        if want != self.height {
            let _ = self.rebuild(want);
        }
        let Some(t) = self.term.as_mut() else { return };
        let _ = t.draw(|f| {
            let area = f.area();
            let mut y = area.y;
            let end = area.y + area.height;
            for l in &above_all {
                if y >= end {
                    break;
                }
                f.render_widget(
                    ansi::line(l),
                    Rect {
                        x: 0,
                        y,
                        width: area.width,
                        height: 1,
                    },
                );
                y += 1;
            }
            if let Some((inp, ch)) = input {
                let h = ih.min(end.saturating_sub(y));
                if h >= 3 {
                    let r = Rect {
                        x: 2.min(area.width),
                        y,
                        width: bw.min(area.width.saturating_sub(2)),
                        height: h,
                    };
                    let mut title = vec![
                        Span::styled("─ ", ch.border),
                        Span::styled(ch.title.clone(), accent()),
                    ];
                    if !ch.sub.is_empty() {
                        title.push(Span::styled(format!(" · {}", ch.sub), dim()));
                    }
                    title.push(Span::raw(" "));
                    let block = Block::bordered()
                        .border_type(BorderType::Rounded)
                        .border_style(ch.border)
                        .title(Line::from(title))
                        .title_bottom(Line::from(vec![
                            Span::styled("─ ", ch.border),
                            Span::styled(format!("{} ", ch.hint), dim()),
                        ]));
                    // Air inside the frame: two columns after the border, and a blank
                    // row above and below the text when there is room for them.
                    let mut inner = block.inner(r);
                    inner.x += 2;
                    inner.width = inner.width.saturating_sub(3);
                    if inner.height > 2 * BOX_PAD {
                        inner.y += BOX_PAD;
                        inner.height -= 2 * BOX_PAD;
                    }
                    f.render_widget(block, r);
                    f.render_widget(&inp.ta, inner);
                }
                y += h;
            }
            for l in below {
                if y >= end {
                    break;
                }
                f.render_widget(
                    ansi::line(l),
                    Rect {
                        x: 0,
                        y,
                        width: area.width,
                        height: 1,
                    },
                );
                y += 1;
            }
        });
        // Park the hidden cursor at the viewport's top-left: the box draws its own, and
        // after a resize this is how steve finds its viewport again.
        let top = self.top();
        let _ = t_set(self.term.as_mut(), top);
    }

    /// Hand the terminal to a command: wipe the live area, cursor at its top-left,
    /// key reader paused, raw mode off. Returns the row.
    pub fn release(&mut self) -> u16 {
        if !self.tty || self.released {
            return 0;
        }
        // The request line moves to scrollback first, so it stays above the command.
        if !self.pending.is_empty() {
            let p = std::mem::take(&mut self.pending);
            self.push_inner(None, p);
            self.last = Section::User;
        }
        self.keys.pause();
        let top = self.top();
        self.term = None;
        let _ = execute!(
            io::stdout(),
            cursor::MoveTo(0, top),
            terminal::Clear(terminal::ClearType::FromCursorDown)
        );
        let _ = terminal::disable_raw_mode();
        self.released = true;
        top
    }

    /// Print straight to the terminal while released (append-only output). Opens a
    /// section like push() does, without a viewport. Callers open a command box.
    pub fn direct_section(&mut self, k: Section) -> bool {
        let pending = std::mem::take(&mut self.pending);
        let mut out = io::stdout();
        if !pending.is_empty() {
            for l in &pending {
                let _ = write!(out, "{l}\r\n");
            }
            self.last = Section::User;
        }
        let gap = self.section_gap(k, true);
        if gap {
            let _ = write!(out, "\r\n");
        }
        let _ = out.flush();
        self.pushed = true;
        gap
    }

    /// Take the terminal back after a command: a new viewport at the cursor. Keys
    /// typed meanwhile are thrown away, or with `keep` (a read-only command, which had
    /// no terminal input) kept in `typeahead` for the reply box.
    pub fn reacquire(&mut self, keep: bool) {
        if !self.tty || !self.released {
            return;
        }
        let _ = terminal::enable_raw_mode();
        let _ = execute!(
            io::stdout(),
            cursor::Hide,
            crossterm::event::EnableBracketedPaste
        );
        self.height = 1;
        self.term = new_term(1).ok();
        debug(|| {
            format!(
                "reacquire -> {:?} cursor={:?}",
                self.term.as_mut().map(|t| t.get_frame().area()),
                cursor::position()
            )
        });
        self.released = false;
        if keep {
            // The key reader is still paused: read what is queued here.
            while event::poll(Duration::from_millis(0)).unwrap_or(false) {
                match event::read() {
                    Ok(ev) => self.typeahead.push(ev),
                    Err(_) => break,
                }
            }
        } else {
            self.keys.drain();
        }
        self.keys.resume();
    }

    /// Leave for good: wipe the live area and put the cursor where the shell prompt
    /// goes. Returns the placement for the widget.
    pub fn finish(&mut self) -> &'static str {
        if !self.tty {
            return "below";
        }
        self.keys.pause();
        let mut out = io::stdout();
        let top = if self.released {
            cursor::position().map(|p| p.1).unwrap_or(0)
        } else {
            self.top()
        };
        self.term = None;
        let _ = queue!(
            out,
            crossterm::event::DisableBracketedPaste,
            cursor::MoveTo(0, top),
            terminal::Clear(terminal::ClearType::FromCursorDown)
        );
        let placement = match self.prompt_col {
            // Nothing went to scrollback: back onto the prompt line, so the widget
            // redraws the prompt in place.
            Some(col) if !self.pushed && top > 0 => {
                let _ = queue!(out, cursor::MoveTo(col, top - 1));
                "inplace"
            }
            // The cursor sits at the start of the last scrollback line; zle -I moves
            // down one line and draws a fresh prompt.
            Some(_) if top > 0 => {
                let _ = queue!(out, cursor::MoveTo(0, top - 1));
                "below"
            }
            _ => "below",
        };
        let _ = queue!(out, cursor::Show);
        let _ = out.flush();
        let _ = terminal::disable_raw_mode();
        placement
    }

    pub fn is_released(&self) -> bool {
        self.released
    }
}

fn t_set(t: Option<&mut Term>, top: u16) -> io::Result<()> {
    if let Some(t) = t {
        t.set_cursor_position((0, top))?;
    }
    Ok(())
}

pub fn strip_sgr(s: &str) -> String {
    crate::text::block::ESC.replace_all(s, "").into_owned()
}

/// A terminal that draws a run box at a known row without asking the terminal for
/// the cursor position (a command may be reading the terminal).
pub struct Fixed {
    term: Option<Term>,
    pub top: u16,
    pub h: u16,
}

impl Fixed {
    pub fn new(top: u16) -> Fixed {
        Fixed {
            term: None,
            top,
            h: 0,
        }
    }

    /// Draw `lines` at the top row, scrolling the screen up first when they would not
    /// fit. The cursor is parked on the row under the box, where a prompt written
    /// straight to the terminal (sudo's Password:) would land.
    pub fn draw(&mut self, lines: &[String]) {
        let (cols, rows) = size();
        let h = (lines.len() as u16 + 1).min(rows);
        let mut out = io::stdout();
        if self.top + h > rows {
            let k = self.top + h - rows;
            let _ = queue!(out, cursor::MoveTo(0, rows - 1));
            for _ in 0..k {
                let _ = out.write_all(b"\n");
            }
            self.top = self.top.saturating_sub(k);
            self.term = None;
        }
        if self.term.is_none()
            || h != self.h
            || self
                .term
                .as_ref()
                .is_some_and(|t| t.size().map(|s| s.width != cols).unwrap_or(true))
        {
            let _ = queue!(
                out,
                cursor::MoveTo(0, self.top),
                terminal::Clear(terminal::ClearType::FromCursorDown)
            );
            let _ = out.flush();
            self.term = Terminal::with_options(
                CrosstermBackend::new(io::stdout()),
                TerminalOptions {
                    viewport: Viewport::Fixed(Rect::new(0, self.top, cols, h)),
                },
            )
            .ok();
            self.h = h;
        }
        let Some(t) = self.term.as_mut() else { return };
        let _ = t.draw(|f| {
            let a = f.area();
            for (i, l) in lines.iter().enumerate().take(a.height as usize) {
                f.render_widget(
                    ansi::line(l),
                    Rect {
                        x: 0,
                        y: a.y + i as u16,
                        width: a.width,
                        height: 1,
                    },
                );
            }
        });
        let _ = t.set_cursor_position((0, self.top + h - 1));
    }

    /// Wipe the box; the cursor ends at its top-left.
    pub fn clear(&mut self) {
        self.term = None;
        let _ = execute!(
            io::stdout(),
            cursor::MoveTo(0, self.top),
            terminal::Clear(terminal::ClearType::FromCursorDown)
        );
    }

    /// Stop drawing and leave everything as it is (a prompt may be on screen).
    pub fn freeze(&mut self) {
        if let Some(t) = self.term.take() {
            std::mem::forget(t);
        }
    }
}
