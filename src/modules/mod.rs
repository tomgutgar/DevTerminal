pub mod dashboard;
pub mod docker;
pub mod git;
pub mod github;
pub mod k8s;
pub mod logs;
pub mod packages;
pub mod procs;
pub mod servers;

use std::time::Duration;

use ratatui::crossterm::event::KeyEvent;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::Frame;

use crate::config::Config;

/// What a module asks the main loop to do after a key press.
pub enum Action {
    /// The key is not the module's: try the global shortcuts.
    Ignored,
    /// Consumed, nothing to do.
    Handled,
    /// Consumed; refresh the module *after* drawing the frame
    /// (view changes respond instantly even if the command is slow).
    Refresh,
    /// Run a command capturing output. `confirm` opens a dialog first
    /// (destructive actions); `show` displays the output in a pane when done.
    Run {
        cmd: Vec<String>,
        confirm: Option<String>,
        show: bool,
    },
    /// Suspend the TUI and run full-screen (ssh, yazi, btop...).
    Interactive(Vec<String>),
    /// Suspend the TUI and pipe `producer` stdout directly into `consumer` stdin without a shell.
    InteractivePipe {
        producer: Vec<String>,
        consumer: Vec<String>,
    },
    /// Ask the user for text; "{}" in the template is replaced with the input.
    Prompt {
        label: String,
        template: Vec<String>,
        interactive: bool,
        show: bool,
        validate: Option<fn(&str) -> bool>,
    },
    /// Display text in a scrollable pane.
    Show { title: String, text: String },
}

/// Opens something outside the TUI (the browser) without freezing it.
fn launch(cmd: Vec<String>) -> Action {
    match crate::runner::launch(&cmd) {
        Ok(()) => Action::Handled,
        Err(e) => Action::Show { title: "Error".into(), text: e.to_string() },
    }
}

pub trait Module {
    fn title(&self) -> &'static str;
    fn refresh(&mut self);
    /// Auto-refresh cadence while on screen. Refreshing blocks the UI, so
    /// modules with a slow or network-bound command raise it (R is immediate).
    fn refresh_every(&self) -> Duration {
        Duration::from_secs(3)
    }
    fn draw(&mut self, f: &mut Frame, area: Rect);
    fn on_key(&mut self, key: KeyEvent) -> Action;
    /// The module's own shortcuts for the bottom bar.
    fn footer(&self) -> String;
    /// Module identity color (border, text, tab).
    fn accent(&self) -> Color {
        Color::Gray
    }
    /// Text copied by the global `y` key (id or selected line).
    fn clip(&self) -> Option<String> {
        None
    }
    /// The list on screen, if any (for mouse selection).
    fn list(&mut self) -> Option<&mut crate::ui::ListView> {
        None
    }
    /// A left click: true if it selected something (a second one = Enter).
    fn click(&mut self, x: u16, y: u16) -> bool {
        self.list().is_some_and(|l| l.click(x, y))
    }
}

pub fn all(cfg: &Config) -> Vec<Box<dyn Module>> {
    vec![
        Box::new(dashboard::Dashboard::new()),
        Box::new(git::GitMod::new(cfg.workspaces.clone())),
        Box::new(github::GitHub::new()),
        Box::new(docker::Docker::new()),
        Box::new(k8s::K8s::new()),
        Box::new(servers::Servers::new(cfg.servers.clone())),
        Box::new(procs::Procs::new()),
        Box::new(packages::Packages::new()),
        Box::new(logs::Logs::new()),
    ]
}
