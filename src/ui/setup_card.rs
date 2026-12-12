//! The setup cards: which agent steve starts with (installed and logged in, checked
//! in parallel), then its model; the choice goes to config.toml. Shown on the first
//! launch with no config file, for `steve setup` and for /setup.

use super::*;
use crate::config::config_path;
use crate::setup::{self, Found, Login, Model};

const GRN: &str = "\x1b[32m";

/// Where the setup cards were opened from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Origin {
    /// The first launch with no config file: Esc skips (and steve does not ask again).
    First,
    /// `steve setup`.
    Command,
    /// /setup in the box: Ctrl-C only closes the cards.
    Slash,
}

pub(super) enum SetupOut {
    Saved(Kind, String),
    /// Esc: nothing written.
    Cancelled,
    /// The choice could not be written (the error is on screen).
    Failed,
    /// A request was typed while the agents were checked: it goes first, and setup
    /// waits for the next launch.
    Deferred,
    Quit,
}

/// What a card's key loop gave back.
enum Pick<T> {
    Chose(T),
    Cancel,
    Quit,
    /// The user started typing a request while the agents were checked (first launch).
    Typed,
}

/// The note on an agent's row: the model it would use, or what to do first.
fn row_note(f: &Found, configured: Option<&str>) -> String {
    let exp = if f.kind.experimental().is_some() {
        " · experimental"
    } else {
        ""
    };
    match &f.login {
        None => format!("{DIM}{}{R}", setup::install_hint(f.kind)),
        Some(Login::No) if f.kind == Kind::Opencode => {
            format!("{DIM}optional: {}{exp}{R}", f.login_cmd())
        }
        Some(Login::No) => format!("{DIM}run: {}{exp}{R}", f.login_cmd()),
        Some(Login::Unknown(why)) => format!("{DIM}{}{exp}{R}", one_line(why)),
        Some(Login::Yes | Login::Probably(_)) => {
            let c = setup::curated(f.kind);
            let m = match configured {
                Some(id) => c
                    .iter()
                    .find(|m| m.id == id)
                    .cloned()
                    .unwrap_or_else(|| Model {
                        id: id.into(),
                        label: short_model(id),
                        note: String::new(),
                    }),
                None => c[0].clone(),
            };
            let note = if m.note.is_empty() || m.note == "steve's default" {
                String::new()
            } else {
                format!(" · {}", m.note)
            };
            let slow = if matches!(f.login, Some(Login::Probably(_))) {
                " · slow check"
            } else {
                ""
            };
            format!("{}{DIM}{note}{slow}{exp}{R}", m.label)
        }
    }
}

fn agent_rows(found: &[Found], cur: usize, configured: &dyn Fn(Kind) -> Option<String>, inner: usize) -> Vec<String> {
    let mut rows = vec![];
    let w = found.iter().map(|f| f.status().len()).max().unwrap_or(0).max(15);
    for (i, f) in found.iter().enumerate() {
        let here = i == cur;
        let ptr = if here { format!("{MAG}❯{R} ") } else { "  ".into() };
        let (mark, status) = match &f.login {
            None => (format!("{DIM}–{R}"), format!("{DIM}{:<w$}{R}", f.status())),
            Some(Login::Yes) => (format!("{GRN}●{R}"), format!("{:<w$}", f.status())),
            Some(Login::Probably(_)) => (format!("{GRN}●{R}"), format!("{YEL}{:<w$}{R}", f.status())),
            Some(Login::No) => (format!("{YEL}○{R}"), format!("{YEL}{:<w$}{R}", f.status())),
            Some(Login::Unknown(_)) => (format!("{YEL}?{R}"), format!("{YEL}{:<w$}{R}", f.status())),
        };
        let name = if !f.installed() {
            format!("{DIM}{:<9}{R}", f.kind.name())
        } else if here {
            format!("{BOLD}{:<9}{R}", f.kind.name())
        } else {
            format!("{:<9}", f.kind.name())
        };
        let note = row_note(f, configured(f.kind).as_deref());
        let line = format!("{ptr}{mark} {name} {status} {note}");
        rows.push(crate::text::block::trunc(&line, inner as i64).s);
    }
    rows
}

impl App {
    /// The model configured for an agent in config.toml (not the environment).
    fn configured_model(&self, k: Kind) -> Option<String> {
        self.cfg
            .file
            .agents
            .get(k.name())
            .and_then(|a| a.model.clone())
    }

    pub(super) async fn setup_flow(&mut self, from: Origin) -> SetupOut {
        let out = self.setup_cards(from).await;
        // Only Esc counts as a skip; Ctrl-C (or a hangup) asks again next time.
        if let SetupOut::Cancelled = out {
            let text = if from == Origin::First {
                let _ = std::fs::write(state::base_dir().join("setup-skipped"), "");
                "setup skipped · steve setup or /setup opens it again"
            } else {
                "setup closed · nothing changed"
            };
            self.scr.push(Section::Tool, vec![format!("  {}", note(text))]);
        }
        out
    }

    async fn setup_cards(&mut self, from: Origin) -> SetupOut {
        let quit = || if from == Origin::Slash { SetupOut::Cancelled } else { SetupOut::Quit };
        // 1. Check every agent at once, with one dim line while it runs.
        let cfg = self.cfg.clone();
        let mut task = tokio::spawn(async move { setup::detect(&cfg).await });
        let t0 = Instant::now();
        let found = match self
            .spin("checking agents…", t0, &mut task, from)
            .await
        {
            Pick::Chose(r) => r.unwrap_or_default(),
            Pick::Cancel => {
                task.abort();
                return SetupOut::Cancelled;
            }
            Pick::Quit => {
                task.abort();
                return quit();
            }
            Pick::Typed => {
                task.abort();
                return SetupOut::Deferred;
            }
        };
        crate::ui::term::debug(|| {
            let each: Vec<String> = found
                .iter()
                .map(|f| format!("{} {} {}ms", f.kind.name(), f.status(), f.took.as_millis()))
                .collect();
            format!("setup: checked in {}ms: {}", t0.elapsed().as_millis(), each.join(", "))
        });
        if found.is_empty() {
            self.scr.push(
                Section::Tool,
                vec![format!("  {YEL}steve: the agent check failed{R}")],
            );
            return SetupOut::Failed;
        }
        // 2. The agent.
        let start = setup::default_pick(&found, self.kind);
        let i = match self.agent_card(&found, start, from).await {
            Pick::Chose(i) => i,
            Pick::Cancel | Pick::Typed => return SetupOut::Cancelled,
            Pick::Quit => return quit(),
        };
        let f = found[i].clone();
        // 3. Its model: the CLI's listing (at most setup::LIMIT), with the curated ones.
        let configured = self.configured_model(f.kind);
        let (k, c) = (f.kind, configured.clone());
        let mut mt = tokio::spawn(async move { setup::models(k, c).await });
        let models = match self
            .spin(&format!("loading models for {}…", f.kind.name()), Instant::now(), &mut mt, Origin::Slash)
            .await
        {
            Pick::Chose(r) => r.unwrap_or_else(|_| setup::assemble(f.kind, configured.as_deref(), &[])),
            Pick::Cancel => {
                mt.abort();
                return SetupOut::Cancelled;
            }
            Pick::Quit => {
                mt.abort();
                return quit();
            }
            // Only the first check takes typing; treat anything else as Esc.
            Pick::Typed => return SetupOut::Cancelled,
        };
        let model = match self.model_card(&f, &models, configured.as_deref(), from).await {
            Pick::Chose(m) => m,
            Pick::Cancel | Pick::Typed => return SetupOut::Cancelled,
            Pick::Quit => return quit(),
        };
        // 4. Write it, keeping everything else in the file.
        let path = config_path();
        if let Err(e) = setup::save(&path, f.kind, &model.id) {
            self.scr.push(
                Section::Tool,
                vec![format!("  {YEL}steve: setup not saved: {}{R}", one_line(&e))],
            );
            return SetupOut::Failed;
        }
        self.cfg = Config::load();
        let label = if model.id.is_empty() {
            model.label.clone()
        } else {
            short_model(&model.id)
        };
        let mut lines = vec![format!(
            "  {GRN}✓{R} saved: {BOLD}{}{R} · {label} {DIM}→ {}{R}",
            f.kind.name(),
            setup::tilde(&path)
        )];
        if let Some(w) = setup::warning(&f) {
            lines.push(format!("  {YEL}{w}{R}"));
        }
        if let Some(e) = setup::env_note() {
            lines.push(format!("  {DIM}{e}{R}"));
        }
        self.scr.push(Section::Tool, lines);
        let m = if model.id.is_empty() {
            self.cfg.model(f.kind)
        } else {
            model.id
        };
        self.kind = f.kind;
        self.model = m.clone();
        SetupOut::Saved(f.kind, m)
    }

    /// One dim spinner line until the task ends. Esc cancels, Ctrl-C leaves.
    async fn spin<T>(
        &mut self,
        what: &str,
        t0: Instant,
        task: &mut JoinHandle<T>,
        from: Origin,
    ) -> Pick<Result<T, tokio::task::JoinError>> {
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        loop {
            let n = (t0.elapsed().as_millis() / 100) as usize % SPIN.len();
            // A slow check (a busy Mac) shows its seconds, so it does not look frozen.
            let secs = t0.elapsed().as_secs();
            let slow = if secs >= 2 {
                format!(" {secs}s · waiting up to {} s", setup::LIMIT.as_secs())
            } else {
                String::new()
            };
            let line = format!("  {DIM}{} {what}{slow}{R}", SPIN[n]);
            // Short checks never flash a line.
            if t0.elapsed() > Duration::from_millis(150) {
                self.scr.draw(std::slice::from_ref(&line), None, &[]);
            }
            tokio::select! {
                r = &mut *task => return Pick::Chose(r),
                _ = tick.tick() => {}
                ev = self.scr.keys.rx.recv() => match ev {
                    Some(Event::Key(k)) if k.kind == KeyEventKind::Release => {}
                    Some(Event::Key(k)) if k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) => return Pick::Quit,
                    Some(Event::Key(k)) if k.code == KeyCode::Esc => return Pick::Cancel,
                    Some(Event::Resize(..)) => { let _ = self.scr.resized(); }
                    None => return Pick::Quit,
                    Some(ev) if from == Origin::First => {
                        if self.type_ahead(ev) {
                            return Pick::Typed;
                        }
                    }
                    _ => {}
                },
                _ = self.sig.winch.recv() => { let _ = self.scr.resized(); }
                _ = self.sig.term.recv() => return Pick::Quit,
                _ = self.sig.hup.recv() => return Pick::Quit,
                _ = self.sig.int.recv() => {}
            }
        }
    }

    /// The next key for a card, or how the card ends without one.
    async fn card_key(&mut self, card: &[String], typing: Option<(&InputBox, &Chrome)>) -> Result<Event, Pick<()>> {
        loop {
            self.scr.draw(card, typing, &[]);
            tokio::select! {
                ev = self.scr.keys.rx.recv() => match ev {
                    Some(Event::Resize(..)) => { let _ = self.scr.resized(); }
                    Some(ev) => return Ok(ev),
                    None => return Err(Pick::Quit),
                },
                _ = self.sig.winch.recv() => { let _ = self.scr.resized(); }
                _ = self.sig.term.recv() => return Err(Pick::Quit),
                _ = self.sig.hup.recv() => return Err(Pick::Quit),
                _ = self.sig.int.recv() => {}
            }
        }
    }

    async fn agent_card(&mut self, found: &[Found], start: Option<usize>, from: Origin) -> Pick<usize> {
        self.scr.keys.drain();
        let mut settle = Settle::new(None);
        let ok: Vec<usize> = (0..found.len()).filter(|i| found[*i].installed()).collect();
        let mut cur = start.unwrap_or(0);
        let configured: Vec<Option<String>> =
            found.iter().map(|f| self.configured_model(f.kind)).collect();
        let lookup = |k: Kind| -> Option<String> {
            found
                .iter()
                .position(|f| f.kind == k)
                .and_then(|i| configured[i].clone())
        };
        loop {
            let w = card_width(Some(size().0));
            let inner = w - 4;
            let mut rows = wrap(
                &format!("{BOLD}Which agent should steve use?{R}"),
                inner,
                true,
            );
            rows.push(String::new());
            rows.extend(agent_rows(found, if ok.is_empty() { usize::MAX } else { cur }, &lookup, inner));
            let f = &found[cur.min(found.len() - 1)];
            let mut extra = vec![];
            if !ok.is_empty()
                && let Some(w) = setup::warning(f)
            {
                extra.push(format!("{YEL}{w}{R}"));
            }
            if let Some(e) = setup::env_note() {
                extra.push(format!("{DIM}{e}{R}"));
            }
            if !extra.is_empty() {
                rows.push(String::new());
                for x in extra {
                    rows.extend(wrap(&x, inner, true));
                }
            }
            let esc = if from == Origin::First { "Esc skip" } else { "Esc cancel" };
            let foot = if ok.is_empty() {
                format!("{YEL}no agent CLI is installed{R}{DIM} · {esc}{R}")
            } else {
                format!("{DIM}↑↓ move · Enter choose · {esc}{R}")
            };
            let head = format!("{MAG}{BOLD}set up steve{R}");
            let card = boxed(BoxSpec {
                head: &head,
                right: "",
                rows,
                foot: &foot,
                foot_right: "",
                w,
                st: &CARD,
            });
            let ev = match self.card_key(&card, None).await {
                Ok(ev) => ev,
                Err(Pick::Quit) => return Pick::Quit,
                Err(_) => return Pick::Cancel,
            };
            let Event::Key(k) = ev else { continue };
            if k.kind == KeyEventKind::Release {
                continue;
            }
            let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
            if k.code == KeyCode::Char('c') && ctrl {
                return Pick::Quit;
            }
            if !settle.ok() {
                continue;
            }
            let step = |cur: usize, down: bool| -> usize {
                if ok.is_empty() {
                    return cur;
                }
                let p = ok.iter().position(|i| *i == cur).unwrap_or(0);
                let n = ok.len();
                ok[if down { (p + 1) % n } else { (p + n - 1) % n }]
            };
            match k.code {
                KeyCode::Up | KeyCode::Char('k') => cur = step(cur, false),
                KeyCode::Down | KeyCode::Char('j') => cur = step(cur, true),
                KeyCode::Char('p') if ctrl => cur = step(cur, false),
                KeyCode::Char('n') if ctrl => cur = step(cur, true),
                KeyCode::Enter if ok.contains(&cur) => return Pick::Chose(cur),
                KeyCode::Esc | KeyCode::Char('q') => return Pick::Cancel,
                _ => {}
            }
        }
    }

    async fn model_card(
        &mut self,
        f: &Found,
        models: &[Model],
        configured: Option<&str>,
        from: Origin,
    ) -> Pick<Model> {
        self.scr.keys.drain();
        let mut settle = Settle::new(None);
        let n = models.len() + 1;
        let mut cur = configured
            .and_then(|c| models.iter().position(|m| m.id == c))
            .unwrap_or(0);
        let mut typing: Option<InputBox> = None;
        let lw = models
            .iter()
            .map(|m| crate::text::block::width(&m.label))
            .max()
            .unwrap_or(0)
            .min(28);
        loop {
            let w = card_width(Some(size().0));
            let inner = w - 4;
            let mut rows = wrap(
                &format!("{BOLD}Which model should {} use?{R}", f.kind.name()),
                inner,
                true,
            );
            if let Some(w) = setup::warning(f) {
                rows.extend(wrap(&format!("{YEL}{w}{R}"), inner, true));
            }
            rows.push(String::new());
            for (i, m) in models.iter().enumerate() {
                let here = i == cur && typing.is_none();
                let ptr = if here { format!("{MAG}❯{R} ") } else { "  ".into() };
                let label = crate::text::block::fit(&m.label, lw as i64);
                let label = if here { format!("{BOLD}{label}{R}") } else { label };
                let line = if m.note.is_empty() {
                    format!("{ptr}{}. {label}", i + 1)
                } else {
                    format!("{ptr}{}. {label}  {DIM}{}{R}", i + 1, m.note)
                };
                rows.push(crate::text::block::trunc(&line, inner as i64).s);
            }
            let here = cur == models.len() && typing.is_none();
            let ptr = if here { format!("{MAG}❯{R} ") } else { "  ".into() };
            rows.push(format!("{ptr}{DIM}✎ Type a model id…{R}"));
            let esc = if from == Origin::First { "Esc skip" } else { "Esc cancel" };
            let nums = match models.len() {
                1 => "1".to_string(),
                n => format!("1-{n}"),
            };
            let foot = format!("{DIM}↑↓ or {nums} · Enter choose · {esc}{R}");
            let head = format!("{MAG}{BOLD}set up steve{R}{DIM} · {}{R}", f.kind.name());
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
                title: "model id".into(),
                sub: String::new(),
                hint: "Enter save · Esc back".into(),
                border: Style::new().fg(Color::Magenta),
            };
            let ev = match self.card_key(&card, typing.as_ref().map(|ib| (ib, &ch))).await {
                Ok(ev) => ev,
                Err(Pick::Quit) => return Pick::Quit,
                Err(_) => return Pick::Cancel,
            };
            if let Event::Key(k) = &ev
                && k.code == KeyCode::Char('c')
                && k.modifiers.contains(KeyModifiers::CONTROL)
                && k.kind != KeyEventKind::Release
            {
                return Pick::Quit;
            }
            if let Some(ib) = typing.as_mut() {
                match ev {
                    Event::Key(k) => match ib.key(k) {
                        Act::Submit(t) if !t.trim().is_empty() => {
                            let id = t.trim().to_string();
                            return Pick::Chose(Model {
                                label: id.clone(),
                                id,
                                note: String::new(),
                            });
                        }
                        Act::Cancel => typing = None,
                        _ => {}
                    },
                    Event::Paste(s) => ib.paste(&s),
                    _ => {}
                }
                continue;
            }
            let Event::Key(k) = ev else { continue };
            if k.kind == KeyEventKind::Release || !settle.ok() {
                continue;
            }
            let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
            match k.code {
                KeyCode::Up | KeyCode::Char('k') => cur = (cur + n - 1) % n,
                KeyCode::Down | KeyCode::Char('j') => cur = (cur + 1) % n,
                KeyCode::Char('p') if ctrl => cur = (cur + n - 1) % n,
                KeyCode::Char('n') if ctrl => cur = (cur + 1) % n,
                KeyCode::Char(c) if c.is_ascii_digit() && c != '0' => {
                    let i = c as usize - '1' as usize;
                    if i < models.len() {
                        return Pick::Chose(models[i].clone());
                    }
                }
                KeyCode::Enter if cur == models.len() => typing = Some(InputBox::new("")),
                KeyCode::Enter => return Pick::Chose(models[cur].clone()),
                KeyCode::Esc | KeyCode::Char('q') => return Pick::Cancel,
                _ => {}
            }
        }
    }
}
