//! Everything that differs between Windows and Linux, in one place.
//!
//! The choice is made at run time with `cfg!(windows)` rather than `#[cfg]`:
//! that way both branches always compile and get type-checked, and touching one
//! platform can't silently break the other. The cost is a few bytes of dead
//! code in the binary.

use std::env;

use chrono::{Datelike, Local};

pub const WIN: bool = cfg!(windows);

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

/// Opens a URL in the system browser.
pub fn open_url(url: &str) -> Vec<String> {
    // The "" after `start` is the window title: without it, start treats the
    // quoted URL as the title and opens nothing.
    if WIN {
        s(&["cmd", "/c", "start", "", url])
    } else {
        s(&["xdg-open", url])
    }
}

/// Terminates a process. `force` = SIGKILL / `taskkill /F`.
pub fn kill(pid: &str, force: bool) -> Vec<String> {
    match (WIN, force) {
        (true, false) => s(&["taskkill", "/PID", pid]),
        (true, true) => s(&["taskkill", "/F", "/T", "/PID", pid]),
        (false, false) => s(&["kill", pid]),
        (false, true) => s(&["kill", "-9", pid]),
    }
}

/// Valid Windows `ProcessPriorityClass` values accepted by `renice`.
const WIN_PRIORITIES: [&str; 5] = ["Idle", "BelowNormal", "Normal", "AboveNormal", "High"];

/// Validates a Windows process priority class (case-insensitive) to prevent
/// PowerShell injection when substituting user input into `renice`.
pub fn is_valid_win_priority(input: &str) -> bool {
    let s = input.trim();
    WIN_PRIORITIES.iter().any(|p| p.eq_ignore_ascii_case(s))
}

/// Change a process priority: `renice` on Unix, `PriorityClass` on Windows.
/// Returns (prompt label, template with `{}`).
pub fn renice(pid: &str) -> (String, Vec<String>) {
    if WIN {
        let safe_pid: String = pid.chars().filter(char::is_ascii_digit).collect();
        (
            if crate::i18n::es() {
                format!("Prioridad de {safe_pid} (Idle · BelowNormal · Normal · AboveNormal · High)")
            } else {
                format!("Priority for {safe_pid} (Idle · BelowNormal · Normal · AboveNormal · High)")
            },
            s(&[
                "powershell",
                "-NoProfile",
                "-Command",
                &format!("(Get-Process -Id {safe_pid}).PriorityClass='{{}}'"),
            ]),
        )
    } else {
        (
            if crate::i18n::es() { format!("Prioridad (nice) de {pid}") } else { format!("Priority (nice) for {pid}") },
            s(&["renice", "{}", "-p", pid]),
        )
    }
}

/// Quotes a single PowerShell argument safely unless it is a pure ASCII `-Flag`.
fn ps_arg(arg: &str) -> String {
    if let Some(rest) = arg.strip_prefix('-') {
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return arg.to_string();
        }
    }
    format!("'{}'", arg.replace('\'', "''"))
}

/// Runs a command with elevated privileges: `sudo` on Unix, UAC on Windows.
pub fn elevate(cmd: &[&str]) -> Vec<String> {
    if WIN {
        let inner = match cmd.split_first() {
            Some((prog, args)) => {
                let mut parts = vec![format!("& {}", ps_arg(prog))];
                parts.extend(args.iter().map(|a| ps_arg(a)));
                parts.join(" ")
            }
            None => String::new(),
        };
        let outer = inner.replace('\'', "''");
        s(&[
            "powershell",
            "-NoProfile",
            "-Command",
            &format!("Start-Process powershell -Verb RunAs -ArgumentList '-NoProfile','-Command','{outer}'"),
        ])
    } else {
        let mut v = s(&["sudo"]);
        v.extend(s(cmd));
        v
    }
}

/// A one-shot PowerShell command, standing in for what `ss`, `ip` or
/// `journalctl` do on Linux. `-NoProfile` skips the user profile (faster start).
pub fn ps(script: &str) -> Vec<String> {
    // Without pinning the encoding, PowerShell writes in the console code page
    // (CP850 on a Spanish Windows) and non-ASCII text arrives mangled.
    s(&[
        "powershell",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        &format!("[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; {script}"),
    ])
}

/// The user's text editor, as a command: `EDITOR` may carry arguments ("code --wait").
pub fn editor() -> Vec<String> {
    let set = |k| env::var(k).ok().filter(|v| !v.trim().is_empty());
    match set("EDITOR").or_else(|| set("VISUAL")) {
        // A path with spaces to an existing program is not split.
        Some(e) if crate::runner::has_bin(&e) => vec![e],
        Some(e) => e.split_whitespace().map(String::from).collect(),
        None => s(&[if WIN { "notepad" } else { "nano" }]),
    }
}

/// Ctrl+C in an interactive command (ping, logs...) reaches the whole console
/// group: without a handler it would kill devc along with the command. A handler
/// and not SIG_IGN, because children inherit "ignored" but not handlers.
/// `signal` is in both libc and the Windows CRT, with SIGINT = 2.
pub fn survive_ctrl_c() {
    extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }
    extern "C" fn on_sigint(_: i32) {
        survive_ctrl_c(); // the Windows CRT resets the handler on each signal
    }
    let handler: extern "C" fn(i32) = on_sigint;
    // SAFETY: `signal` is async-signal-safe and the handler touches nothing else.
    unsafe { signal(2, handler as usize) };
}

/// Full-screen `git diff` of one file piped directly into `delta` without a shell.
/// Returns `(producer, consumer)` commands to connect via `Stdio::piped()`.
pub fn diff_delta(repo: &str, path: &str) -> (Vec<String>, Vec<String>) {
    (
        vec![
            "git".into(),
            "-C".into(),
            repo.into(),
            "diff".into(),
            "HEAD".into(),
            "--".into(),
            path.into(),
        ],
        s(&["delta", "--paging=always"]),
    )
}

/// Local date, replacing the Unix `date +%A ...` call.
pub fn now() -> String {
    const DAYS_EN: [&str; 7] = [
        "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday",
    ];
    const DAYS_ES: [&str; 7] = [
        "lunes", "martes", "miércoles", "jueves", "viernes", "sábado", "domingo",
    ];
    let t = Local::now();
    let days = if crate::i18n::es() { DAYS_ES } else { DAYS_EN };
    format!(
        "{} {}",
        days[t.weekday().num_days_from_monday() as usize],
        t.format("%d/%m/%Y  %H:%M")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_win_priority() {
        for ok in ["Idle", "BelowNormal", "Normal", "AboveNormal", "High", "high", " normal "] {
            assert!(is_valid_win_priority(ok), "{ok} should be valid");
        }
        for bad in ["", "Realtime", "Normal'; calc.exe; '", "Normal; ls", "$(whoami)"] {
            assert!(!is_valid_win_priority(bad), "{bad} should be rejected");
        }
    }

    #[test]
    fn quotes_ps_args_safely() {
        assert_eq!(ps_arg("-Name"), "-Name");
        assert_eq!(ps_arg("Spooler"), "'Spooler'");
        assert_eq!(ps_arg("a'b; calc"), "'a''b; calc'");
        assert_eq!(ps_arg("$(whoami)"), "'$(whoami)'");
    }

    #[test]
    fn diff_delta_avoids_shell() {
        let (prod, cons) = diff_delta("/tmp/repo", r#"weird" & calc & ".txt"#);
        assert_eq!(prod[0], "git");
        assert_eq!(prod.last().unwrap(), r#"weird" & calc & ".txt"#);
        assert_eq!(cons, vec!["delta", "--paging=always"]);
    }
}
