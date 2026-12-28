use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{bail, Result};

use crate::platform;

/// Runs a command capturing its output. Errors if the exit code isn't 0.
pub fn run_cmd(cmd: &[String]) -> Result<String> {
    let out = output(cmd)?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        Ok(stdout)
    } else {
        bail!(
            "{}\n{}",
            stdout.trim_end(),
            String::from_utf8_lossy(&out.stderr).trim_end()
        )
    }
}

/// Like `run_cmd`, but returns the output even when the exit code isn't 0:
/// `pacman -Qu` exits 1 with no updates and `dnf check-update` exits 100
/// precisely when there *are* some. A failure that only wrote to stderr is
/// still an error, not "no updates".
pub fn run_out(cmd: &[String]) -> Result<String> {
    let out = output(cmd)?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() && stdout.trim().is_empty() && !stderr.trim().is_empty() {
        bail!("{}", stderr.trim_end());
    }
    Ok(stdout)
}

fn output(cmd: &[String]) -> Result<std::process::Output> {
    if cmd.is_empty() {
        bail!("empty command");
    }
    // No git credential prompt behind the TUI: it would look like a hang.
    Ok(Command::new(program(&cmd[0]))
        .args(&cmd[1..])
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?)
}

/// Like `run_cmd`, but stdout and stderr share one pipe, in the order they were
/// written: `docker logs` replays the container's stderr on its own stderr.
pub fn run_merged(cmd: &[String]) -> Result<String> {
    if cmd.is_empty() {
        bail!("empty command");
    }
    let (mut rx, tx) = std::io::pipe()?;
    let mut child = Command::new(program(&cmd[0]))
        .args(&cmd[1..])
        .stdin(Stdio::null())
        .stdout(tx.try_clone()?)
        .stderr(tx)
        .spawn()?;
    // The Command (and its copies of `tx`) is already dropped: EOF when the child ends.
    let mut out = Vec::new();
    rx.read_to_end(&mut out)?;
    let out = String::from_utf8_lossy(&out).into_owned();
    if child.wait()?.success() {
        Ok(out)
    } else {
        bail!("{}", out.trim_end())
    }
}

/// Starts a command that may stay in the foreground (`xdg-open` with no browser
/// running yet *is* the browser) without waiting for it to end. Only an early
/// failure is reported.
pub fn launch(cmd: &[String]) -> Result<()> {
    if cmd.is_empty() {
        bail!("empty command");
    }
    let mut c = Command::new(program(&cmd[0]));
    c.args(&cmd[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // Its own group: a Ctrl+C in a later interactive command must not reach it.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut c, 0);
    let mut child = c.spawn()?;
    for _ in 0..20 {
        if let Some(status) = child.try_wait()? {
            if status.success() {
                return Ok(());
            }
            bail!("{}: {status}", cmd.join(" "));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::spawn(move || child.wait()); // reap it
    Ok(())
}

/// Full path of the binary if it is in PATH, else its bare name (so the spawn
/// fails with the system's own error). It matters on Windows: `CreateProcess`
/// only tries `.exe`, so `scoop.cmd` or `pnpm.cmd` would never start.
pub fn program(name: &str) -> OsString {
    find_bin(name)
        .map(PathBuf::into_os_string)
        .unwrap_or_else(|| name.into())
}

/// Is the binary in PATH? Pure Rust scan (no `which` subprocess) and cached:
/// modules ask on every refresh (every 3 s).
pub fn has_bin(name: &str) -> bool {
    find_bin(name).is_some()
}

fn find_bin(name: &str) -> Option<PathBuf> {
    static CACHE: Mutex<Option<HashMap<String, Option<PathBuf>>>> = Mutex::new(None);
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let cache = guard.get_or_insert_with(HashMap::new);
    if let Some(hit) = cache.get(name) {
        return hit.clone();
    }
    let found = lookup(name);
    cache.insert(name.to_string(), found.clone());
    found
}

#[cfg(unix)]
fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &std::path::Path) -> bool {
    path.is_file()
}

fn lookup(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    // On Windows a "binary" can be .exe, .cmd, .bat or .ps1, per PATHEXT.
    let exts: Vec<String> = if platform::WIN {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
            .split(';')
            .filter(|e| !e.is_empty())
            .map(str::to_lowercase)
            .collect()
    } else {
        Vec::new()
    };
    for dir in std::env::split_paths(&paths) {
        // On Windows an extensionless file isn't executable: Git for Windows
        // ships shell scripts (ssh-copy-id, notepad) in usr/bin that
        // CreateProcess cannot launch.
        let base = dir.join(name);
        if !platform::WIN && is_executable(&base) {
            return Some(base);
        }
        for e in &exts {
            let p = dir.join(format!("{name}{e}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Copies text to the clipboard: clip.exe (Windows) or wl-copy/xclip/xsel (Linux).
pub fn copy_clip(text: &str) -> Result<()> {
    // ponytail: clip.exe reads its input in the console code page; plenty for
    // pids, URLs and ASCII paths. Set-Clipboard if UTF-8 is ever needed.
    let cmd: &[&str] = if platform::WIN {
        &["clip"]
    } else if std::env::var_os("WAYLAND_DISPLAY").is_some() && has_bin("wl-copy") {
        &["wl-copy"]
    } else if has_bin("xclip") {
        &["xclip", "-selection", "clipboard"]
    } else if has_bin("xsel") {
        &["xsel", "-ib"]
    } else if has_bin("wl-copy") {
        &["wl-copy"]
    } else {
        bail!("{}", crate::i18n::text(
            "no clipboard tool (install wl-clipboard or xclip)",
            "no hay herramienta de portapapeles (instala wl-clipboard o xclip)",
        ));
    };
    let mut child = Command::new(program(cmd[0]))
        .args(&cmd[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    child.stdin.take().unwrap().write_all(text.as_bytes())?;
    let status = child.wait()?;
    if !status.success() {
        bail!("{}: {status}", cmd[0]);
    }
    Ok(())
}

/// Desktop notification (fire-and-forget); silent if there's nothing to use.
pub fn notify(summary: &str, body: &str) {
    let cmd = if platform::WIN {
        // Tray balloon: needs nothing installed (BurntToast and friends don't
        // ship with Windows).
        let msg = format!("{summary}: {body}").replace('\'', "''");
        platform::ps(&format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             Add-Type -AssemblyName System.Drawing; \
             $n = New-Object System.Windows.Forms.NotifyIcon; \
             $n.Icon = [System.Drawing.SystemIcons]::Information; \
             $n.Visible = $true; \
             $n.ShowBalloonTip(5000, 'DevTerminal', '{msg}', 'Info'); \
             Start-Sleep -Seconds 6; $n.Dispose()"
        ))
    } else if has_bin("notify-send") {
        vec![
            "notify-send".into(),
            "-a".into(),
            "DevTerminal".into(),
            summary.into(),
            body.into(),
        ]
    } else {
        return;
    };
    let _ = Command::new(program(&cmd[0]))
        .args(&cmd[1..])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Vec<String> {
        ["sh", "-c", script].map(String::from).to_vec()
    }

    #[test]
    fn merged_output_keeps_stderr_in_order() {
        assert_eq!(run_merged(&sh("echo a; echo b >&2; echo c")).unwrap(), "a\nb\nc\n");
        assert_eq!(run_merged(&sh("echo bad >&2; exit 3")).unwrap_err().to_string(), "bad");
    }

    #[test]
    fn run_out_tells_failure_from_no_updates() {
        assert_eq!(run_out(&sh("echo pkg; exit 100")).unwrap(), "pkg\n"); // dnf: updates
        assert_eq!(run_out(&sh("exit 1")).unwrap(), ""); // pacman -Qu: none
        assert!(run_out(&sh("echo 'no network' >&2; exit 1")).is_err());
    }

    #[test]
    fn launch_does_not_wait_but_reports_early_failure() {
        let start = std::time::Instant::now();
        assert!(launch(&sh("sleep 4")).is_ok());
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(launch(&sh("exit 3")).is_err());
    }
}
