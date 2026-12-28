mod config;
mod i18n;
mod modules;
mod platform;
mod runner;
mod theme;
mod ui;

use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

/// Auto-refresh cadence for the active module (dashboard, ports, docker...).
const AUTO_REFRESH: Duration = Duration::from_secs(3);

use anyhow::{bail, Result};
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Tabs, Wrap};
use ratatui::{DefaultTerminal, Frame};

use modules::{Action, Module};
use ui::{block, block_c, centered, max_scroll, wrap};

/// Two clicks on the same row within this time = Enter.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// Clickable area recorded while drawing.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Hit {
    Tab(usize),
    /// Does the same as that key.
    Key(KeyCode),
}

enum Overlay {
    Confirm { msg: String, cmd: Vec<String>, show: bool },
    Prompt {
        label: String,
        template: Vec<String>,
        interactive: bool,
        show: bool,
        validate: Option<fn(&str) -> bool>,
        input: String,
    },
    Pane { title: String, text: String, scroll: u16 },
}

struct App {
    modules: Vec<Box<dyn Module>>,
    active: usize,
    overlay: Option<Overlay>,
    last_refresh: Instant,
    /// Refresh after drawing the frame: the key responds instantly and the
    /// command (docker, gh, kubectl...) runs with the ⟳ already on screen.
    pending_refresh: bool,
    /// Ephemeral notice in the footer (e.g. "Copied"); cleared on the next key press.
    notice: Option<String>,
    /// Commits the repo it was built from is behind its upstream (see `check_updates`).
    updates: Receiver<usize>,
    behind: usize,
    /// Ctrl+U: quit, pull, reinstall and relaunch.
    update: bool,
    /// Tabs and dialog buttons of the last frame.
    hits: Vec<(Rect, Hit)>,
    /// A click outside the open overlay closes it.
    overlay_area: Rect,
    /// Time and row of the last click, to detect a double click.
    last_click: Option<(Instant, u16)>,
}

fn mouse_capture(on: bool) {
    let _ = if on {
        execute!(std::io::stdout(), EnableMouseCapture)
    } else {
        execute!(std::io::stdout(), DisableMouseCapture)
    };
}

fn main() -> Result<()> {
    let cfg = config::load()?;
    i18n::init(&cfg.language);
    theme::init(&cfg.theme);
    // ratatui doesn't enable the mouse, nor disable it on a panic: without
    // this hook the terminal would keep spewing escape codes on mouse moves.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        mouse_capture(false);
        hook(info);
    }));
    platform::survive_ctrl_c();
    let mut terminal = ratatui::init();
    mouse_capture(true);
    let mut app = App::new(&cfg);
    let res = app.run(&mut terminal);
    mouse_capture(false);
    ratatui::restore();
    res?;
    if app.update {
        self_update()?;
    }
    Ok(())
}

/// Source checkout this binary was built from (`cargo install --path .`).
/// A prebuilt binary points at a path that doesn't exist, so git just fails.
const REPO: &str = env!("CARGO_MANIFEST_DIR");

fn git(args: &[&str]) -> Command {
    let mut c = Command::new("git");
    // No credential prompt drawing over the TUI.
    c.arg("-C").arg(REPO).args(args).env("GIT_TERMINAL_PROMPT", "0");
    c
}

/// `git fetch` in the background on launch; sends how many commits behind it is.
fn check_updates() -> Receiver<usize> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let quiet = |c: &mut Command| c.stdin(Stdio::null()).stderr(Stdio::null()).output().ok();
        // First launch after `cargo install`: enable hooks/post-merge, unless the
        // user already set their own hooks path.
        if quiet(&mut git(&["config", "core.hooksPath"])).is_some_and(|o| o.status.code() == Some(1)) {
            quiet(&mut git(&["config", "core.hooksPath", "hooks"]));
        }
        if !quiet(&mut git(&["fetch", "--quiet"])).is_some_and(|o| o.status.success()) {
            return;
        }
        let n = quiet(&mut git(&["rev-list", "--count", "HEAD..@{u}"]))
            .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
            .unwrap_or(0);
        let _ = tx.send(n);
    });
    rx
}

/// Pull, reinstall and relaunch, in the plain terminal so git/cargo output is visible.
fn self_update() -> Result<()> {
    // DEVC_UPDATING: the post-merge hook (hooks/post-merge) would install twice.
    if !git(&["pull", "--ff-only"]).env("DEVC_UPDATING", "1").status()?.success() {
        bail!("{} {REPO}", i18n::text("git pull failed in", "git pull falló en"));
    }
    let exe = std::env::current_exe()?;
    // Windows won't overwrite a running .exe, but it will rename it.
    let old = exe.with_extension("old");
    if platform::WIN {
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&exe, &old)?;
    }
    let ok = Command::new("cargo").args(["install", "--locked", "--path", REPO]).status()?.success();
    if !ok {
        if platform::WIN {
            std::fs::rename(&old, &exe)?;
        }
        bail!("{}", i18n::text("cargo install failed; devc was not updated", "cargo install falló; devc no se actualizó"));
    }
    Command::new(&exe).status()?;
    Ok(())
}

impl App {
    fn new(cfg: &config::Config) -> Self {
        let modules = modules::all(cfg);
        Self {
            modules,
            active: 0,
            overlay: None,
            last_refresh: Instant::now(),
            pending_refresh: true,
            notice: None,
            updates: check_updates(),
            behind: 0,
            update: false,
            hits: Vec::new(),
            overlay_area: Rect::default(),
            last_click: None,
        }
    }

    /// Refreshes the active module and restarts the auto-refresh clock.
    fn refresh_active(&mut self) {
        self.modules[self.active].refresh();
        self.last_refresh = Instant::now();
    }

    fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        // Draw only when something may have changed: an idle tick costs no CPU.
        let mut dirty = true;
        loop {
            if std::mem::replace(&mut dirty, false) {
                terminal.draw(|f| self.draw(f))?;
            }
            // Deferred refresh: the frame with the new view is already painted.
            if self.pending_refresh {
                self.pending_refresh = false;
                self.refresh_active();
                dirty = true;
                continue;
            }
            if !event::poll(Duration::from_millis(250))? {
                if let Ok(n) = self.updates.try_recv() {
                    self.behind = n;
                    dirty = true;
                }
                if self.overlay.is_none() && self.last_refresh.elapsed() >= AUTO_REFRESH {
                    self.refresh_active();
                    dirty = true;
                }
                continue;
            }
            let event = event::read()?;
            dirty = needs_redraw(&event);
            let quit = match event {
                Event::Key(key) if key.kind == KeyEventKind::Press => self.handle_key(key, terminal),
                Event::Mouse(m) => self.mouse(m, terminal),
                _ => false,
            };
            if quit {
                return Ok(());
            }
        }
    }

    /// true = quit the application.
    fn handle_key(&mut self, key: KeyEvent, terminal: &mut DefaultTerminal) -> bool {
        self.notice = None;
        if self.overlay.is_some() {
            self.last_click = None;
            self.overlay_key(key, terminal);
            return false;
        }
        match self.modules[self.active].on_key(key) {
            Action::Ignored => return self.global_key(key),
            Action::Handled => {}
            Action::Refresh => {
                self.last_click = None;
                self.pending_refresh = true;
            }
            Action::Run { cmd, confirm: Some(msg), show } => {
                self.last_click = None;
                self.overlay = Some(Overlay::Confirm { msg, cmd, show });
            }
            Action::Run { cmd, confirm: None, show } => self.exec(&cmd, show),
            Action::Interactive(cmd) => self.run_interactive(terminal, &cmd),
            Action::InteractivePipe { producer, consumer } => {
                self.run_interactive_pipe(terminal, &producer, &consumer);
            }
            Action::Prompt { label, template, interactive, show, validate } => {
                self.last_click = None;
                self.overlay = Some(Overlay::Prompt {
                    label,
                    template,
                    interactive,
                    show,
                    validate,
                    input: String::new(),
                });
            }
            Action::Show { title, text } => {
                self.last_click = None;
                self.overlay = Some(Overlay::Pane { title, text, scroll: 0 });
            }
        }
        false
    }

    /// The mouse does what the keys do: each gesture is mapped to a key.
    /// true = quit the application.
    fn mouse(&mut self, m: MouseEvent, terminal: &mut DefaultTerminal) -> bool {
        let key = KeyEvent::from;
        let (x, y) = (m.column, m.row);
        match m.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let code = if m.kind == MouseEventKind::ScrollUp { KeyCode::Up } else { KeyCode::Down };
                // In the text pane, 3 lines per wheel step.
                let n = if matches!(self.overlay, Some(Overlay::Pane { .. })) { 3 } else { 1 };
                (0..n).any(|_| self.handle_key(key(code), terminal))
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let has_overlay = self.overlay.is_some();
                if let Some(hit) = click_hit(&self.hits, has_overlay, x, y) {
                    return match hit {
                        Hit::Tab(t) => {
                            if t != self.active {
                                self.active = t;
                                self.last_click = None;
                                self.pending_refresh = true;
                            }
                            false
                        }
                        Hit::Key(code) => self.handle_key(key(code), terminal),
                    };
                }
                if has_overlay {
                    self.last_click = None;
                    if !point_in_rect(self.overlay_area, x, y) {
                        self.handle_key(key(KeyCode::Esc), terminal);
                    }
                    return false;
                }
                if !self.modules[self.active].click(x, y) {
                    return false;
                }
                let double = self
                    .last_click
                    .is_some_and(|(t, row)| row == y && t.elapsed() < DOUBLE_CLICK);
                self.last_click = (!double).then(|| (Instant::now(), y));
                double && self.handle_key(key(KeyCode::Enter), terminal)
            }
            _ => false,
        }
    }

    /// true = quit the application.
    fn global_key(&mut self, key: KeyEvent) -> bool {
        let n = self.modules.len();
        let prev = self.active;
        match key.code {
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) && self.behind > 0 => {
                self.update = true;
                return true;
            }
            KeyCode::Char('q') | KeyCode::Char('Q') => return true,
            KeyCode::Tab | KeyCode::Char('d') | KeyCode::Char('D') => {
                self.active = (self.active + 1) % n;
            }
            KeyCode::BackTab | KeyCode::Char('a') | KeyCode::Char('A') => {
                self.active = (self.active + n - 1) % n;
            }
            KeyCode::Char('r') | KeyCode::Char('R') => self.pending_refresh = true,
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                if let Some(text) = self.modules[self.active].clip() {
                    self.notice = Some(match runner::copy_clip(&text) {
                        Ok(()) => format!("{}: {text}", i18n::text("Copied", "Copiado")),
                        Err(e) => format!("{}: {e}", i18n::text("Clipboard", "Portapapeles")),
                    });
                }
            }
            KeyCode::Char(c @ '1'..='9') => {
                let i = c as usize - '1' as usize;
                if i < n {
                    self.active = i;
                }
            }
            _ => {}
        }
        if self.active != prev {
            // New module on screen instantly; its data arrives right after.
            self.last_click = None;
            self.pending_refresh = true;
        }
        false
    }

    fn overlay_key(&mut self, key: KeyEvent, terminal: &mut DefaultTerminal) {
        let Some(ov) = self.overlay.take() else { return };
        match ov {
            Overlay::Pane { title, text, scroll } => {
                let s = match key.code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('a') | KeyCode::Enter => return,
                    KeyCode::Char('w') | KeyCode::Up => scroll.saturating_sub(1),
                    KeyCode::Char('s') | KeyCode::Down => scroll.saturating_add(1),
                    KeyCode::PageUp => scroll.saturating_sub(20),
                    KeyCode::PageDown => scroll.saturating_add(20),
                    _ => scroll,
                };
                self.overlay = Some(Overlay::Pane { title, text, scroll: s });
            }
            Overlay::Confirm { msg, cmd, show } => match key.code {
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => self.exec(&cmd, show),
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {}
                _ => self.overlay = Some(Overlay::Confirm { msg, cmd, show }),
            },
            Overlay::Prompt { label, template, interactive, show, validate, mut input } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let trimmed = input.trim();
                    if trimmed.is_empty() {
                        return;
                    }
                    if let Some(check) = validate {
                        if !check(trimmed) {
                            self.overlay = Some(Overlay::Pane {
                                title: i18n::text("Invalid input", "Entrada no válida").into(),
                                text: format!("{label}: {trimmed}"),
                                scroll: 0,
                            });
                            return;
                        }
                    }
                    let cmd: Vec<String> =
                        template.iter().map(|a| a.replace("{}", trimmed)).collect();
                    if interactive {
                        self.run_interactive(terminal, &cmd);
                    } else {
                        self.exec(&cmd, show);
                    }
                }
                KeyCode::Backspace => {
                    input.pop();
                    self.overlay = Some(Overlay::Prompt { label, template, interactive, show, validate, input });
                }
                KeyCode::Char(c) => {
                    input.push(c);
                    self.overlay = Some(Overlay::Prompt { label, template, interactive, show, validate, input });
                }
                _ => self.overlay = Some(Overlay::Prompt { label, template, interactive, show, validate, input }),
            },
        }
    }

    /// Runs capturing output; shows a pane if `show` or on failure. Refreshes the module.
    /// If it took long enough for the user to have switched windows, notify.
    fn exec(&mut self, cmd: &[String], show: bool) {
        let start = Instant::now();
        match runner::run_cmd(cmd) {
            Ok(out) => {
                if show {
                    let text = if out.trim().is_empty() { "OK ✓".into() } else { out };
                    self.overlay = Some(Overlay::Pane { title: cmd.join(" "), text, scroll: 0 });
                }
            }
            Err(e) => {
                self.overlay = Some(Overlay::Pane {
                    title: format!("{} · {}", i18n::text("Error", "Error"), cmd.join(" ")),
                    text: e.to_string(),
                    scroll: 0,
                });
            }
        }
        if start.elapsed() > Duration::from_secs(10) {
            runner::notify(i18n::text("Command finished", "Comando finalizado"), &cmd.join(" "));
        }
        self.refresh_active();
    }

    /// Suspends the TUI and hands the full terminal over to the command (ssh, yazi, btop...).
    fn run_interactive(&mut self, terminal: &mut DefaultTerminal, cmd: &[String]) {
        if cmd.is_empty() {
            return;
        }
        mouse_capture(false);
        ratatui::restore();
        let status = std::process::Command::new(runner::program(&cmd[0]))
            .args(&cmd[1..])
            .status();
        *terminal = ratatui::init();
        mouse_capture(true);
        let _ = terminal.clear();
        match status {
            Ok(s) if s.success() => {}
            // Its output is already off screen: at least say that it failed.
            Ok(s) => self.notice = Some(format!("{}: {s}", cmd.join(" "))),
            Err(e) => {
                self.overlay = Some(Overlay::Pane {
                    title: i18n::text("Error", "Error").into(),
                    text: format!("{}: {e}", cmd[0]),
                    scroll: 0,
                });
            }
        }
        self.refresh_active();
    }

    /// Suspends the TUI and pipes `producer` stdout directly into `consumer` stdin without a shell.
    fn run_interactive_pipe(
        &mut self,
        terminal: &mut DefaultTerminal,
        producer: &[String],
        consumer: &[String],
    ) {
        if producer.is_empty() || consumer.is_empty() {
            return;
        }
        mouse_capture(false);
        ratatui::restore();
        let res: Result<()> = (|| {
            let mut prod = Command::new(runner::program(&producer[0]))
                .args(&producer[1..])
                .stdout(Stdio::piped())
                .spawn()?;
            let stdout = prod.stdout.take().expect("piped stdout");
            let mut cons = Command::new(runner::program(&consumer[0]))
                .args(&consumer[1..])
                .stdin(Stdio::from(stdout))
                .spawn()?;
            let _ = cons.wait()?;
            let _ = prod.wait()?;
            Ok(())
        })();
        *terminal = ratatui::init();
        mouse_capture(true);
        let _ = terminal.clear();
        if let Err(e) = res {
            self.overlay = Some(Overlay::Pane {
                title: i18n::text("Error", "Error").into(),
                text: format!("{} | {}: {e}", producer[0], consumer[0]),
                scroll: 0,
            });
        }
        self.refresh_active();
    }

    fn draw(&mut self, f: &mut Frame) {
        let [header, body, footer] =
            Layout::vertical([Constraint::Length(3), Constraint::Min(0), Constraint::Length(1)])
                .areas(f.area());

        let active_accent = self.modules[self.active].accent();
        let titles: Vec<Line> = self
            .modules
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let label = format!("{} {}", (i + 1) % 10, m.title());
                let style = if i == self.active {
                    Style::default().fg(m.accent()).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(m.accent())
                };
                Line::from(Span::styled(label, style))
            })
            .collect();
        let mut brand = String::from(if self.pending_refresh { "DevTerminal ⟳" } else { "DevTerminal" });
        if self.behind > 0 {
            brand += &format!(
                " · ⬆ {} {}",
                self.behind,
                i18n::text("new commits, Ctrl+U to update", "commits nuevos, Ctrl+U para actualizar")
            );
        }
        self.hits = tab_rects(header, &titles)
            .into_iter()
            .enumerate()
            .map(|(i, r)| (r, Hit::Tab(i)))
            .collect();
        f.render_widget(
            Tabs::new(titles)
                .select(self.active)
                .block(block_c(&brand, active_accent)),
            header,
        );

        self.modules[self.active].draw(f, body);

        let text = match &self.notice {
            Some(n) => format!(" {n}"),
            None => {
                let hints = self.modules[self.active].footer();
                let sep = if hints.is_empty() { "" } else { " · " };
                format!(
                    " {hints}{sep}{}",
                    i18n::text(
                        "y copy · Tab/A/D module · 1-9 jump · R refresh · Q quit",
                        "y copiar · Tab/A/D módulo · 1-9 ir a módulo · R actualizar · Q salir",
                    )
                )
            }
        };
        f.render_widget(
            Paragraph::new(text).style(Style::default().fg(active_accent)),
            footer,
        );

        self.overlay_area = match self.overlay {
            Some(Overlay::Pane { .. }) => centered(f.area(), 90, 85),
            Some(_) => centered(f.area(), 60, 25),
            None => Rect::default(),
        };
        let area = self.overlay_area;
        match &mut self.overlay {
            Some(Overlay::Pane { title, text, scroll }) => {
                let rows = wrap(text, area.width.saturating_sub(2));
                *scroll = (*scroll).min(max_scroll(rows.len(), area));
                f.render_widget(Clear, area);
                f.render_widget(
                    Paragraph::new(rows)
                        .block(block(&format!(
                            "{title} — {}",
                            i18n::text("w/s scroll · Esc closes", "w/s desplazar · Esc cerrar")
                        )))
                        .scroll((*scroll, 0)),
                    area,
                );
            }
            Some(Overlay::Confirm { msg, .. }) => {
                // Dedicated bottom row for clickable buttons so wrapping never shifts hitboxes.
                let (yes, no) = (
                    i18n::text("[ Enter/y confirm ]", "[ Enter/y confirmar ]"),
                    i18n::text("[ Esc/n cancel ]", "[ Esc/n cancelar ]"),
                );
                f.render_widget(Clear, area);
                f.render_widget(block(i18n::text("Confirm", "Confirmar")), area);
                let inner = area.inner(Margin::new(1, 1));
                let [msg_area, btn_area] =
                    Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
                f.render_widget(
                    Paragraph::new(msg.as_str()).wrap(Wrap { trim: false }),
                    msg_area,
                );
                f.render_widget(Paragraph::new(format!("{yes}  {no}")), btn_area);
                if btn_area.height > 0 {
                    let w_yes = Line::from(yes).width() as u16;
                    let w_no = Line::from(no).width() as u16;
                    self.hits.push((
                        Rect::new(btn_area.x, btn_area.y, w_yes.min(btn_area.width), 1),
                        Hit::Key(KeyCode::Enter),
                    ));
                    let no_x = btn_area.x.saturating_add(w_yes).saturating_add(2);
                    if no_x < btn_area.x.saturating_add(btn_area.width) {
                        let avail = btn_area.x.saturating_add(btn_area.width) - no_x;
                        self.hits.push((
                            Rect::new(no_x, btn_area.y, w_no.min(avail), 1),
                            Hit::Key(KeyCode::Esc),
                        ));
                    }
                }
            }
            Some(Overlay::Prompt { label, input, .. }) => {
                f.render_widget(Clear, area);
                f.render_widget(
                    Paragraph::new(format!(
                        "{label}\n\n> {input}▏\n\n{}",
                        i18n::text("Enter accept · Esc cancel", "Enter aceptar · Esc cancelar")
                    ))
                    .block(block(i18n::text("Input", "Entrada")))
                    .wrap(Wrap { trim: false }),
                    area,
                );
            }
            None => {}
        }
    }
}

/// Events that can change the screen. Mouse moves arrive by the hundreds with
/// capture on and must not trigger a frame each.
fn needs_redraw(event: &Event) -> bool {
    match event {
        Event::Key(k) => k.kind == KeyEventKind::Press,
        Event::Mouse(m) => matches!(
            m.kind,
            MouseEventKind::Down(MouseButton::Left) | MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ),
        Event::Resize(..) => true,
        _ => false,
    }
}

fn point_in_rect(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x.saturating_add(r.width) && y >= r.y && y < r.y.saturating_add(r.height)
}

/// Resolves a click against recorded hits. Tab hits are ignored while an overlay is open.
fn click_hit(hits: &[(Rect, Hit)], has_overlay: bool, x: u16, y: u16) -> Option<Hit> {
    hits.iter()
        .find(|(r, h)| (!has_overlay || !matches!(h, Hit::Tab(_))) && point_in_rect(*r, x, y))
        .map(|(_, h)| *h)
}

/// Where `Tabs` draws each title inside a bordered header: " title " plus a 1-wide divider.
fn tab_rects(area: Rect, titles: &[Line]) -> Vec<Rect> {
    let mut x = area.x + 1;
    titles
        .iter()
        .map(|t| {
            let w = t.width() as u16 + 2;
            x += w + 1;
            Rect::new(x - w - 1, area.y + 1, w, 1)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ratatui::buffer::Buffer;
    use ratatui::crossterm::event::{Event, KeyCode, KeyModifiers, MouseEvent, MouseEventKind};
    use ratatui::layout::Rect;
    use ratatui::text::Line;
    use ratatui::widgets::{Block, Borders, Tabs, Widget};

    use super::{click_hit, Hit};

    /// The clickable areas land exactly on what Tabs draws.
    #[test]
    fn tab_hits_match_render() {
        let titles: Vec<Line> = ["1 Dashboard", "2 Git", "3 GitHub", "4 Docker"].map(Line::from).to_vec();
        let area = Rect::new(0, 0, 80, 3);
        let mut buf = Buffer::empty(area);
        Tabs::new(titles.clone()).block(Block::default().borders(Borders::ALL)).render(area, &mut buf);
        for (r, t) in super::tab_rects(area, &titles).iter().zip(&titles) {
            let shown: String = (r.x..r.x + r.width).map(|x| buf[(x, r.y)].symbol().to_string()).collect();
            assert_eq!(shown, format!(" {} ", t));
        }
    }

    #[test]
    fn mouse_moves_do_not_redraw() {
        let mouse = |kind| Event::Mouse(MouseEvent { kind, column: 0, row: 0, modifiers: KeyModifiers::NONE });
        assert!(!super::needs_redraw(&mouse(MouseEventKind::Moved)));
        assert!(super::needs_redraw(&mouse(MouseEventKind::ScrollUp)));
        assert!(super::needs_redraw(&Event::Key(KeyCode::Enter.into())));
        assert!(super::needs_redraw(&Event::Resize(80, 24)));
    }

    #[test]
    fn overlay_blocks_tab_clicks_but_allows_buttons() {
        let hits = vec![
            (Rect::new(1, 1, 10, 1), Hit::Tab(1)),
            (Rect::new(10, 10, 15, 1), Hit::Key(KeyCode::Enter)),
        ];
        assert_eq!(click_hit(&hits, false, 3, 1), Some(Hit::Tab(1)));
        assert_eq!(click_hit(&hits, true, 3, 1), None);
        assert_eq!(click_hit(&hits, true, 12, 10), Some(Hit::Key(KeyCode::Enter)));
    }
}
