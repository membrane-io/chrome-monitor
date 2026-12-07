//! `chrome-monitor service install | uninstall | restart | status`: run the app as a macOS launchd
//! agent.
//!
//! `install` copies the current binary to `~/.local/share/chrome-monitor/bin/chrome-monitor`, so
//! that a later `cargo build` does not change the installed app. It writes the agent file
//! `~/Library/LaunchAgents/io.membrane.chrome-monitor.plist` and loads it. launchd starts the app
//! at login, and starts it again after a crash. launchd does not start it again after the Quit
//! command, because Quit exits with status 0. To upgrade the installed app, run
//! `chrome-monitor service install` again from the new build.

use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// The launchd label of the agent.
const LABEL: &str = "io.membrane.chrome-monitor";
/// The longest time that `stop` waits for launchd to remove the agent.
const STOP_WAIT: Duration = Duration::from_secs(15);

fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| "HOME is not set".to_owned())
}

/// The copy of the binary that launchd runs.
fn installed_binary() -> Result<PathBuf, String> {
    Ok(home()?.join(".local/share/chrome-monitor/bin/chrome-monitor"))
}

fn plist_path() -> Result<PathBuf, String> {
    Ok(home()?.join(format!("Library/LaunchAgents/{LABEL}.plist")))
}

/// The file that launchd writes the stdout and the stderr of the app to.
fn log_file() -> Result<PathBuf, String> {
    Ok(home()?.join("Library/Logs/chrome-monitor.log"))
}

/// The launchd domain of the GUI session of the user, for example `gui/501`.
fn domain() -> Result<String, String> {
    let output = Command::new("/usr/bin/id").arg("-u").output().map_err(|error| format!("Could not run id: {error}"))?;
    Ok(format!("gui/{}", String::from_utf8_lossy(&output.stdout).trim()))
}

fn launchctl(args: &[&str]) -> Result<Output, String> {
    Command::new("/bin/launchctl").args(args).output().map_err(|error| format!("Could not run launchctl: {error}"))
}

/// Escape the XML special characters of `text`.
fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The agent file. `KeepAlive` with `SuccessfulExit` false starts the app again after a crash, but
/// not after the Quit command.
fn plist(binary: &str, log: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{binary}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <dict>
        <key>SuccessfulExit</key>
        <false/>
    </dict>
    <key>ThrottleInterval</key>
    <integer>5</integer>
    <key>ProcessType</key>
    <string>Interactive</string>
    <key>StandardOutPath</key>
    <string>{log}</string>
    <key>StandardErrorPath</key>
    <string>{log}</string>
</dict>
</plist>
"#,
        binary = xml(binary),
        log = xml(log),
    )
}

fn install() -> Result<(), String> {
    let binary = installed_binary()?;
    let dir = binary.parent().expect("the path has a parent");
    std::fs::create_dir_all(dir).map_err(|error| format!("Could not create {}: {error}", dir.display()))?;
    // Copy to a temporary file, then rename it. The running app keeps the old file open, and the
    // rename does not change that file.
    let current = std::env::current_exe().map_err(|error| format!("Could not find the current binary: {error}"))?;
    let temporary = dir.join("chrome-monitor.new");
    std::fs::copy(&current, &temporary).map_err(|error| format!("Could not copy {} to {}: {error}", current.display(), temporary.display()))?;
    std::fs::rename(&temporary, &binary).map_err(|error| format!("Could not rename {}: {error}", temporary.display()))?;

    let log = log_file()?;
    let plist_file = plist_path()?;
    if let Some(dir) = plist_file.parent() {
        std::fs::create_dir_all(dir).map_err(|error| format!("Could not create {}: {error}", dir.display()))?;
    }
    std::fs::write(&plist_file, plist(&binary.to_string_lossy(), &log.to_string_lossy()))
        .map_err(|error| format!("Could not write {}: {error}", plist_file.display()))?;

    // Stop the old app first. A bootstrap of a loaded agent fails.
    let domain = domain()?;
    stop(&domain)?;
    let output = launchctl(&["bootstrap", &domain, &plist_file.to_string_lossy()])?;
    if !output.status.success() {
        return Err(format!("launchctl bootstrap failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    println!("installed {}", binary.display());
    println!("agent file {}", plist_file.display());
    println!("log {}", log.display());
    Ok(())
}

/// Remove the agent from launchd, and wait until launchd removed it. `launchctl bootout` returns
/// before the app stops, and a `bootstrap` before that fails with "Input/output error".
fn stop(domain: &str) -> Result<(), String> {
    let service = format!("{domain}/{LABEL}");
    // The command fails when the agent is not loaded.
    let _ = launchctl(&["bootout", &service]);
    let start = Instant::now();
    while launchctl(&["print", &service])?.status.success() {
        if start.elapsed() > STOP_WAIT {
            return Err(format!("launchd did not remove {LABEL} after {} s", STOP_WAIT.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

fn uninstall() -> Result<(), String> {
    stop(&domain()?)?;
    let plist_file = plist_path()?;
    if plist_file.exists() {
        std::fs::remove_file(&plist_file).map_err(|error| format!("Could not remove {}: {error}", plist_file.display()))?;
    }
    println!("removed the agent {LABEL}. The binary stays at {}", installed_binary()?.display());
    Ok(())
}

fn restart() -> Result<(), String> {
    let output = launchctl(&["kickstart", "-k", &format!("{}/{LABEL}", domain()?)])?;
    if !output.status.success() {
        return Err(format!(
            "launchctl kickstart failed: {}. Run `chrome-monitor service install` first.",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    println!("restarted {LABEL}");
    Ok(())
}

fn status() -> Result<(), String> {
    let output = launchctl(&["print", &format!("{}/{LABEL}", domain()?)])?;
    if output.status.success() {
        let text = String::from_utf8_lossy(&output.stdout);
        // `launchctl print` also has nested sections with these keys. Print the first line of each key.
        for key in ["state =", "pid =", "runs =", "last exit code ="] {
            if let Some(line) = text.lines().map(str::trim).find(|line| line.starts_with(key)) {
                println!("{line}");
            }
        }
    } else {
        println!("the agent {LABEL} is not loaded");
    }
    println!("log {}", log_file()?.display());
    Ok(())
}

/// Run `chrome-monitor service <command>`.
pub fn run(command: Option<&str>) -> Result<(), String> {
    match command {
        Some("install") => install(),
        Some("uninstall") => uninstall(),
        Some("restart") => restart(),
        Some("status") => status(),
        _ => Err("Usage: chrome-monitor service install | uninstall | restart | status".to_owned()),
    }
}
