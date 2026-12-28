use std::collections::HashSet;

use ratatui::crossterm::event::KeyEvent;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Gauge, Paragraph};
use ratatui::Frame;
use sysinfo::{CpuRefreshKind, Disks, MemoryRefreshKind, RefreshKind, System};

use super::{Action, Module};
use crate::i18n;
use crate::platform;
use crate::runner;
use crate::theme;
use crate::ui::block_c;

pub struct Dashboard {
    sys: System,
    cpu: f32,
    mem: (u64, u64),  // used, total (bytes)
    swap: (u64, u64),
    gpu: Option<Gpu>,
    disks: Vec<(String, f64, f64)>, // mount point, used GiB, total GiB
    info: Vec<(&'static str, String)>,
    primed: bool, // a previous CPU sample exists (the % is real without sleeping)
}

impl Dashboard {
    pub fn new() -> Self {
        Self {
            sys: System::new_with_specifics(
                RefreshKind::nothing()
                    .with_cpu(CpuRefreshKind::everything())
                    .with_memory(MemoryRefreshKind::everything()),
            )
            .expect("sysinfo supports Linux and Windows"),
            cpu: 0.0,
            mem: (0, 1),
            swap: (0, 1),
            gpu: None,
            disks: Vec::new(),
            info: Vec::new(),
            primed: false,
        }
    }
}

fn gib(bytes: u64) -> f64 {
    bytes as f64 / 1024.0 / 1024.0 / 1024.0
}

#[derive(Debug, PartialEq)]
struct Gpu {
    util: f64,       // %
    mem: (u64, u64), // used, total (MiB)
    temp: u32,       // °C
}

/// First line of `nvidia-smi --query-gpu=utilization.gpu,memory.used,
/// memory.total,temperature.gpu --format=csv,noheader,nounits`.
// ponytail: first GPU only, NVIDIA only; loop over lines / add rocm-smi when someone has them
fn parse_gpu(out: &str) -> Option<Gpu> {
    let f: Vec<&str> = out.lines().next()?.split(',').map(str::trim).collect();
    let [util, used, total, temp] = f[..] else {
        return None;
    };
    Some(Gpu {
        util: util.parse().ok()?,
        mem: (used.parse().ok()?, total.parse::<u64>().ok()?.max(1)),
        temp: temp.parse().ok()?,
    })
}

impl Module for Dashboard {
    fn title(&self) -> &'static str {
        i18n::text("Dashboard", "Panel")
    }

    fn refresh(&mut self) {
        // The CPU % is computed between two samples. Only the first time do we
        // have to wait the minimum interval; afterwards the sample from the
        // previous refresh already serves as the baseline and nothing sleeps.
        self.sys.refresh_cpu_usage();
        if !self.primed {
            std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
            self.sys.refresh_cpu_usage();
            self.primed = true;
        }
        self.sys.refresh_memory();
        self.cpu = self.sys.global_cpu_usage();
        self.mem = (self.sys.used_memory(), self.sys.total_memory().max(1));
        self.swap = (self.sys.used_swap(), self.sys.total_swap().max(1));
        self.gpu = runner::has_bin("nvidia-smi")
            .then(|| {
                runner::run_cmd(&[
                    "nvidia-smi".into(),
                    "--query-gpu=utilization.gpu,memory.used,memory.total,temperature.gpu"
                        .into(),
                    "--format=csv,noheader,nounits".into(),
                ])
                .ok()
            })
            .flatten()
            .and_then(|o| parse_gpu(&o));

        // btrfs mounts the same partition on several subvolumes (/, /home...):
        // deduplicate by device+size and show the first mount point.
        let mut seen = HashSet::new();
        self.disks = Disks::new_with_refreshed_list()
            .iter()
            .flat_map(|disks| disks.iter())
            .filter(|d| seen.insert((d.name().to_owned(), d.total_space())))
            .map(|d| {
                let total = d.total_space();
                let used = total.saturating_sub(d.available_space());
                (d.mount_point().display().to_string(), gib(used), gib(total))
            })
            .collect();

        // load_average doesn't exist on Windows.
        let load_txt = match System::load_average() {
            Ok(load) if !platform::WIN => {
                format!("{:.2} {:.2} {:.2}", load.one, load.five, load.fifteen)
            }
            _ => i18n::text("n/a", "no disponible").to_string(),
        };
        // ponytail: docker is queried on refresh, not live; async refresh when it hurts
        let docker = if runner::has_bin("docker") {
            runner::run_cmd(&["docker".into(), "ps".into(), "-q".into()])
                .map(|o| {
                    let count = o.lines().count();
                    if i18n::es() {
                        if count == 1 {
                            "1 contenedor en ejecución".to_string()
                        } else {
                            format!("{count} contenedores en ejecución")
                        }
                    } else {
                        if count == 1 {
                            "1 container running".to_string()
                        } else {
                            format!("{count} containers running")
                        }
                    }
                })
                .unwrap_or_else(|_| i18n::text("daemon stopped", "servicio detenido").into())
        } else {
            i18n::text("not installed", "no instalado").into()
        };
        let up = System::uptime().unwrap_or_default();
        self.info = vec![
            (
                i18n::text("Host", "Equipo"),
                format!(
                    "{} ({} {})",
                    System::host_name().unwrap_or_default(),
                    System::name().unwrap_or_default(),
                    System::os_version().unwrap_or_default()
                ),
            ),
            (i18n::text("Kernel", "Kernel"), System::kernel_version().unwrap_or_default()),
            (
                i18n::text("Uptime", "Tiempo activo"),
                format!("{} h {} min", up / 3600, up % 3600 / 60),
            ),
            (i18n::text("Load", "Carga"), load_txt),
            ("Docker", docker),
            (i18n::text("Date", "Fecha"), platform::now()),
        ];
    }

    fn draw(&mut self, f: &mut Frame, area: Rect) {
        let p = theme::p();
        let [left, right] =
            Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)])
                .areas(area);

        let [g_cpu, g_mem, g_swap, g_gpu, disks] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(if self.gpu.is_some() { 3 } else { 0 }),
            Constraint::Min(0),
        ])
        .areas(left);

        // Gauge label in bold white: readable both over the filled part of
        // the bar and over the empty part (it used to be the bar's color).
        let gauge = |title: String, ratio: f64, color: Color| {
            let ratio = ratio.clamp(0.0, 1.0);
            Gauge::default()
                .block(block_c(&title, color))
                .gauge_style(Style::default().fg(color))
                .label(Span::styled(
                    format!("{:.0}%", ratio * 100.0),
                    Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
                ))
                .ratio(ratio)
        };
        f.render_widget(gauge("CPU".into(), self.cpu as f64 / 100.0, p.cyan), g_cpu);
        f.render_widget(
            gauge(
                format!("RAM {:.1}/{:.1} GiB", gib(self.mem.0), gib(self.mem.1)),
                self.mem.0 as f64 / self.mem.1 as f64,
                p.green,
            ),
            g_mem,
        );
        f.render_widget(
            gauge(
                format!("{} {:.1}/{:.1} GiB", i18n::text("Swap", "Intercambio"), gib(self.swap.0), gib(self.swap.1)),
                self.swap.0 as f64 / self.swap.1 as f64,
                p.yellow,
            ),
            g_swap,
        );
        if let Some(g) = &self.gpu {
            f.render_widget(
                gauge(
                    format!(
                        "GPU · VRAM {:.1}/{:.1} GiB · {}°C",
                        g.mem.0 as f64 / 1024.0,
                        g.mem.1 as f64 / 1024.0,
                        g.temp
                    ),
                    g.util / 100.0,
                    p.magenta,
                ),
                g_gpu,
            );
        }

        // Title/value composition: mount point in the accent color, figures
        // in white, usage % colored by threshold.
        let val = Style::default().fg(Color::White);
        let disk_lines: Vec<Line> = self
            .disks
            .iter()
            .map(|(mount, used, total)| {
                let pct = if *total > 0.0 { used / total * 100.0 } else { 0.0 };
                let pct_color = if pct < 70.0 {
                    p.green
                } else if pct < 90.0 {
                    p.yellow
                } else {
                    p.red
                };
                Line::from(vec![
                    Span::styled(format!("{mount:<18}"), Style::default().fg(self.accent())),
                    Span::styled(format!("{used:>7.1} / {total:>7.1} GiB"), val),
                    Span::styled(format!("  {pct:>3.0}%"), Style::default().fg(pct_color)),
                ])
            })
            .collect();
        f.render_widget(
            Paragraph::new(disk_lines).block(block_c(i18n::text("Disks", "Discos"), self.accent())),
            disks,
        );

        let info_lines: Vec<Line> = self
            .info
            .iter()
            .flat_map(|(label, value)| {
                [
                    Line::from(vec![
                        Span::styled(
                            format!("{label:<10}"),
                            Style::default().fg(self.accent()).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(value.clone(), val),
                    ]),
                    Line::raw(""),
                ]
            })
            .collect();
        f.render_widget(
            Paragraph::new(info_lines).block(block_c(i18n::text("System", "Sistema"), self.accent())),
            right,
        );
    }

    fn on_key(&mut self, _key: KeyEvent) -> Action {
        Action::Ignored
    }

    fn footer(&self) -> String {
        String::new()
    }

    fn accent(&self) -> Color {
        theme::p().cyan
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_gpu, Gpu};

    #[test]
    fn parses_nvidia_smi() {
        assert_eq!(
            parse_gpu("9, 1057, 8192, 48\n"),
            Some(Gpu {
                util: 9.0,
                mem: (1057, 8192),
                temp: 48,
            })
        );
        assert_eq!(parse_gpu("[N/A], 1057, 8192, 48"), None);
        assert_eq!(parse_gpu(""), None);
    }
}
