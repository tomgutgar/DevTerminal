use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::Frame;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, ThreadKind};

use super::{Action, Module};
use crate::i18n;
use crate::platform;
use crate::theme;
use crate::ui::ListView;


pub struct Procs {
    sys: System,
    list: ListView,
}

impl Procs {
    pub fn new() -> Self {
        Self { sys: System::new().expect("sysinfo supports Linux and Windows"), list: ListView::new() }
    }
}

impl Module for Procs {
    fn list(&mut self) -> Option<&mut ListView> {
        Some(&mut self.list)
    }

    fn title(&self) -> &'static str {
        i18n::text("Processes", "Procesos")
    }

    fn refresh(&mut self) {
        // Only what the list shows: the default also reads every thread, exe and disk I/O.
        let what = ProcessRefreshKind::nothing().with_cpu().with_memory().without_tasks();
        self.sys.refresh_processes_specifics(ProcessesToUpdate::All, true, what);
        // On Linux threads count as processes to sysinfo.
        let mut procs: Vec<_> =
            self.sys.processes().values().filter(|p| p.thread_kind() != Some(ThreadKind::Userland)).collect();
        procs.sort_by(|a, b| b.cpu_usage().total_cmp(&a.cpu_usage()));
        let rows: Vec<_> = procs
            .iter()
            .map(|p| {
                (
                    format!(
                        "{:>7}  {:>5.1}%  {:>8.1} MiB  {}",
                        p.pid(),
                        p.cpu_usage(),
                        p.memory() as f64 / 1024.0 / 1024.0,
                        p.name().to_string_lossy()
                    ),
                    p.pid().to_string(),
                )
            })
            .collect();
        // The selection follows its process, except on the first row: that one
        // means "whatever uses the most CPU".
        let top = self.list.state.selected() == Some(0);
        self.list.set_items(rows);
        if top {
            self.list.state.select(Some(0));
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect) {
        self.list.draw(f, area, i18n::text("Processes · by CPU (/ filters)", "Procesos · por CPU (/ filtrar)"), self.accent());
    }

    fn on_key(&mut self, key: KeyEvent) -> Action {
        if self.list.key(key) {
            return Action::Handled;
        }
        let Some(pid) = self.list.selected_id().filter(|s| !s.is_empty()) else {
            return Action::Ignored;
        };
        let name = pid
            .parse()
            .ok()
            .and_then(|n| self.sys.process(Pid::from_u32(n)))
            .map(|p| p.name().to_string_lossy().into_owned())
            .unwrap_or_default();
        match key.code {
            KeyCode::Char('k') => Action::Run {
                cmd: platform::kill(&pid, false),
                confirm: Some(if i18n::es() { format!("¿Finalizar el proceso {pid} ({name})?") } else { format!("Kill process {pid} ({name})?") }),
                show: false,
            },
            KeyCode::Char('K') => Action::Run {
                cmd: platform::kill(&pid, true),
                confirm: Some(if i18n::es() { format!("¿Forzar la finalización del proceso {pid} ({name})?") } else { format!("Force-kill process {pid} ({name})?") }),
                show: false,
            },
            KeyCode::Char('n') => {
                let (label, template) = platform::renice(&pid);
                Action::Prompt {
                    label,
                    template,
                    interactive: false,
                    show: true,
                    validate: platform::WIN.then_some(platform::is_valid_win_priority),
                }
            }
            _ => Action::Ignored,
        }
    }

    fn footer(&self) -> String {
        if platform::WIN {
            i18n::text("k kill · K force · n priority", "k finalizar · K forzar · n prioridad")
        } else {
            i18n::text("k kill · K SIGKILL · n renice", "k finalizar · K SIGKILL · n renice")
        }.into()
    }

    fn accent(&self) -> Color {
        theme::p().red
    }

    fn clip(&self) -> Option<String> {
        self.list.clip()
    }
}
