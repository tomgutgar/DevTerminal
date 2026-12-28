use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::Frame;

use super::{Action, Module};
use crate::i18n;
use crate::runner::{has_bin, run_cmd, run_merged};
use crate::theme;
use crate::ui::ListView;

const VIEWS: [&str; 5] = ["Containers", "Images", "Volumes", "Networks", "Compose"];

pub struct Docker {
    view: usize,
    list: ListView,
}

impl Docker {
    pub fn new() -> Self {
        Self { view: 0, list: ListView::new() }
    }
}

fn d(args: &[&str]) -> Vec<String> {
    let mut v = vec!["docker".to_string()];
    v.extend(args.iter().map(|s| s.to_string()));
    v
}

/// `docker compose ls --all` line → (project, status, compose file). Its
/// `--format` only takes table or json, not templates; the table pads its
/// columns with at least 3 spaces, so single spaces in a path survive.
/// ponytail: if there are several files (comma-separated) the first one is used.
pub fn parse_compose_line(line: &str) -> Option<(String, String, String)> {
    let line = line.replace("   ", "\t");
    let cols: Vec<&str> = line.split('\t').map(str::trim).filter(|c| !c.is_empty()).collect();
    if cols.len() < 3 || cols[0] == "NAME" {
        return None;
    }
    let file = cols[2].split(',').next().unwrap_or("").trim().to_string();
    Some((cols[0].to_string(), cols[1].to_string(), file))
}

impl Module for Docker {
    fn list(&mut self) -> Option<&mut ListView> {
        Some(&mut self.list)
    }

    fn title(&self) -> &'static str {
        "Docker"
    }

    fn refresh(&mut self) {
        if !has_bin("docker") {
            self.list.set_items(vec![(i18n::text("docker is not installed", "docker no está instalado").into(), String::new())]);
            return;
        }
        if self.view == 4 {
            let rows: Vec<_> = run_cmd(&d(&["compose", "ls", "--all"]))
                .map(|o| {
                    o.lines()
                        .filter_map(parse_compose_line)
                        .map(|(name, status, file)| {
                            let color = if status.starts_with("running") {
                                theme::p().green
                            } else {
                                Color::DarkGray
                            };
                            // id = compose file: it's what up/down/logs need
                            (format!("{name:<24} {status:<14} {file}"), file, Some(color))
                        })
                        .collect()
                })
                .unwrap_or_else(|e| vec![(format!("Error: {e}"), String::new(), None)]);
            if rows.is_empty() {
                self.list.set_items(vec![(i18n::text("No compose projects", "No hay proyectos de Compose").into(), String::new())]);
            } else {
                self.list.set_items_styled(rows);
            }
            return;
        }
        let cmd = match self.view {
            0 => d(&["ps", "-a", "--format", "{{.ID}}\t{{.Names}}\t{{.Status}}\t{{.Image}}"]),
            1 => d(&["images", "--format", "{{.ID}}\t{{.Repository}}:{{.Tag}}\t{{.Size}}"]),
            2 => d(&["volume", "ls", "--format", "{{.Name}}\t{{.Driver}}"]),
            _ => d(&["network", "ls", "--format", "{{.ID}}\t{{.Name}}\t{{.Driver}}"]),
        };
        match run_cmd(&cmd) {
            Ok(o) => {
                let rows: Vec<_> = o
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(|l| {
                        let cols: Vec<&str> = l.split('\t').collect();
                        let id = cols.first().copied().unwrap_or("").to_string();
                        // State (containers view only): Up = green, anything else = red.
                        let color = (self.view == 0)
                            .then(|| cols.get(2).copied().unwrap_or(""))
                            .map(|status| {
                                if status.starts_with("Up") {
                                    theme::p().green
                                } else {
                                    theme::p().red
                                }
                            });
                        (l.replace('\t', "  "), id, color)
                    })
                    .collect();
                if rows.is_empty() {
                    self.list.set_items(vec![(i18n::text("(empty)", "(vacío)").into(), String::new())]);
                } else {
                    self.list.set_items_styled(rows);
                }
            }
            Err(e) => self.list.set_items(vec![(format!("Error: {e}"), String::new())]),
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect) {
        let view = match self.view {
            0 => i18n::text("Containers", "Contenedores"),
            1 => i18n::text("Images", "Imágenes"),
            2 => i18n::text("Volumes", "Volúmenes"),
            3 => i18n::text("Networks", "Redes"),
            _ => "Compose",
        };
        self.list.draw(f, area, &format!("Docker · [{view}]"), self.accent());
    }

    fn on_key(&mut self, key: KeyEvent) -> Action {
        if self.list.key(key) {
            return Action::Handled;
        }
        if key.code == KeyCode::Char('v') {
            self.view = (self.view + 1) % VIEWS.len();
            return Action::Refresh;
        }
        if key.code == KeyCode::Char('P') {
            return Action::Run {
                cmd: d(&["system", "prune", "-f"]),
                confirm: Some(i18n::text("Run docker system prune? Removes everything unused.", "¿Ejecutar docker system prune? Eliminará todo lo que no esté en uso.").into()),
                show: true,
            };
        }
        let Some(id) = self.list.selected_id().filter(|s| !s.is_empty()) else {
            return Action::Ignored;
        };
        match (self.view, key.code) {
            (0, KeyCode::Char('u')) => Action::Run { cmd: d(&["start", &id]), confirm: None, show: false },
            (0, KeyCode::Char('x')) => Action::Run { cmd: d(&["stop", &id]), confirm: None, show: false },
            (0, KeyCode::Char('t')) => Action::Run { cmd: d(&["restart", &id]), confirm: None, show: false },
            (0, KeyCode::Enter) => {
                let logs = run_merged(&d(&["logs", "--tail", "300", &id])).unwrap_or_else(|e| e.to_string());
                Action::Show { title: format!("logs {id}"), text: logs }
            }
            (0, KeyCode::Char('e')) => Action::Interactive(d(&["exec", "-it", &id, "sh"])),
            (0, KeyCode::Char('i')) => {
                let out = run_cmd(&d(&["inspect", &id])).unwrap_or_else(|e| e.to_string());
                Action::Show { title: format!("inspect {id}"), text: out }
            }
            (0, KeyCode::Char('k')) => Action::Run {
                cmd: d(&["rm", "-f", &id]),
                confirm: Some(if i18n::es() { format!("¿Eliminar el contenedor {id}?") } else { format!("Delete container {id}?") }),
                show: false,
            },
            (1, KeyCode::Char('k')) => Action::Run {
                cmd: d(&["rmi", &id]),
                confirm: Some(if i18n::es() { format!("¿Eliminar la imagen {id}?") } else { format!("Delete image {id}?") }),
                show: true,
            },
            (2, KeyCode::Char('k')) => Action::Run {
                cmd: d(&["volume", "rm", &id]),
                confirm: Some(if i18n::es() { format!("¿Eliminar el volumen {id}?") } else { format!("Delete volume {id}?") }),
                show: true,
            },
            (3, KeyCode::Char('k')) => Action::Run {
                cmd: d(&["network", "rm", &id]),
                confirm: Some(if i18n::es() { format!("¿Eliminar la red {id}?") } else { format!("Delete network {id}?") }),
                show: true,
            },
            // Compose: id = path of the project's compose file
            (4, KeyCode::Char('u')) => Action::Run {
                cmd: d(&["compose", "-f", &id, "up", "-d"]),
                confirm: None,
                show: true,
            },
            (4, KeyCode::Char('x')) => Action::Run {
                cmd: d(&["compose", "-f", &id, "down"]),
                confirm: Some(format!("docker compose down? ({id})")),
                show: true,
            },
            (4, KeyCode::Enter) => {
                let logs = run_cmd(&d(&["compose", "-f", &id, "logs", "--tail", "200"]))
                    .unwrap_or_else(|e| e.to_string());
                Action::Show { title: format!("compose logs · {id}"), text: logs }
            }
            _ => Action::Ignored,
        }
    }

    fn footer(&self) -> String {
        match self.view {
            0 => i18n::text("v view · u start · x stop · t restart · Enter logs · e shell · i inspect · k delete · P prune", "v vista · u iniciar · x detener · t reiniciar · Enter registros · e shell · i inspeccionar · k eliminar · P limpiar").into(),
            4 => i18n::text("v view · u up -d · x down · Enter logs", "v vista · u levantar -d · x bajar · Enter registros").into(),
            _ => i18n::text("v view · k delete · P prune", "v vista · k eliminar · P limpiar").into(),
        }
    }

    fn accent(&self) -> Color {
        theme::p().blue
    }

    fn clip(&self) -> Option<String> {
        self.list.clip()
    }
}

#[cfg(test)]
mod tests {
    use super::parse_compose_line;

    #[test]
    fn parses_compose_ls() {
        assert_eq!(parse_compose_line("NAME\tSTATUS\tCONFIG FILES"), None);
        assert_eq!(
            parse_compose_line("myapp\trunning(3)\t/home/x/compose.yaml"),
            Some(("myapp".into(), "running(3)".into(), "/home/x/compose.yaml".into()))
        );
        assert_eq!(parse_compose_line("NAME                STATUS              CONFIG FILES"), None);
        assert_eq!(
            parse_compose_line("web                 exited(1), running(2)   /srv/My App/compose.yaml"),
            Some(("web".into(), "exited(1), running(2)".into(), "/srv/My App/compose.yaml".into()))
        );
        assert_eq!(
            parse_compose_line("other\texited(1)\t/a/docker-compose.yml,/a/override.yml"),
            Some(("other".into(), "exited(1)".into(), "/a/docker-compose.yml".into()))
        );
        assert_eq!(
            parse_compose_line("win\trunning(1)\tC:\\Users\\My Name\\compose.yml"),
            Some(("win".into(), "running(1)".into(), "C:\\Users\\My Name\\compose.yml".into()))
        );
    }
}
