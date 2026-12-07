//! Find the headless Chrome processes on this machine with `ps`.

use std::collections::HashMap;
use std::process::Command;
use std::time::Duration;

/// One headless Chrome: the browser process and all its child processes.
#[derive(Clone, Debug)]
pub struct Instance {
    /// The pid of the browser process. The child processes have `--type=` in their arguments.
    pub pid: u32,
    /// The CDP port. `None` when Chrome uses `--remote-debugging-pipe`, or when the port is 0 and
    /// the profile has no `DevToolsActivePort` file.
    pub port: Option<u16>,
    /// The value of `--user-data-dir`.
    pub profile: Option<String>,
    /// The path of the executable.
    pub exe: String,
    pub uptime: Duration,
    /// The sum of the `%CPU` values of the browser process and of all its descendants.
    pub cpu_percent: f32,
}

impl Instance {
    /// The last component of the profile path, or of the executable path.
    pub fn name(&self) -> &str {
        let path = self.profile.as_deref().unwrap_or(&self.exe);
        path.trim_end_matches('/').rsplit('/').next().unwrap_or(path)
    }
}

struct Process {
    pid: u32,
    ppid: u32,
    cpu_percent: f32,
    elapsed: Duration,
    args: String,
}

/// Run `ps` and return each headless Chrome, sorted by pid.
pub fn scan() -> Result<Vec<Instance>, String> {
    // `ww` stops the truncation of `args`. `etime` is the time since the process started.
    let output = Command::new("/bin/ps")
        .args(["-Axww", "-o", "pid=,ppid=,pcpu=,etime=,args="])
        .output()
        .map_err(|error| format!("Could not run ps: {error}"))?;
    if !output.status.success() {
        return Err(format!("ps failed with {}", output.status));
    }
    let processes: Vec<Process> = String::from_utf8_lossy(&output.stdout).lines().filter_map(parse_ps_line).collect();

    let mut children: HashMap<u32, Vec<usize>> = HashMap::new();
    for (index, process) in processes.iter().enumerate() {
        children.entry(process.ppid).or_default().push(index);
    }

    let mut instances: Vec<Instance> = processes
        .iter()
        .filter(|process| is_headless_browser(&process.args))
        .map(|process| {
            let profile = flag_value(&process.args, "--user-data-dir=").map(existing_dir);
            let port = flag_value(&process.args, "--remote-debugging-port=")
                .and_then(|value| leading_digits(value).parse::<u16>().ok())
                .and_then(|port| match port {
                    // With port 0, Chrome selects a free port and writes it to the first line of
                    // DevToolsActivePort in the profile. Puppeteer starts Chrome in this way.
                    0 => profile.as_deref().and_then(active_port),
                    port => Some(port),
                });
            Instance {
                pid: process.pid,
                port,
                profile,
                exe: executable(&process.args).to_owned(),
                uptime: process.elapsed,
                cpu_percent: tree_cpu(&processes, &children, process.pid),
            }
        })
        .collect();
    instances.sort_by_key(|instance| instance.pid);
    Ok(instances)
}

fn parse_ps_line(line: &str) -> Option<Process> {
    let mut fields = line.split_whitespace();
    let pid = fields.next()?.parse().ok()?;
    let ppid = fields.next()?.parse().ok()?;
    let cpu_percent = fields.next()?.parse().ok()?;
    let elapsed = parse_etime(fields.next()?)?;
    // `args` is the remainder of the line. It can contain spaces.
    let args = fields.collect::<Vec<_>>().join(" ");
    Some(Process { pid, ppid, cpu_percent, elapsed, args })
}

/// Parse the `etime` format of ps: `[[dd-]hh:]mm:ss`.
fn parse_etime(text: &str) -> Option<Duration> {
    let (days, clock) = match text.split_once('-') {
        Some((days, clock)) => (days.parse::<u64>().ok()?, clock),
        None => (0, text),
    };
    let mut seconds = 0;
    for part in clock.split(':') {
        seconds = seconds * 60 + part.parse::<u64>().ok()?;
    }
    Some(Duration::from_secs(days * 86_400 + seconds))
}

/// A browser process of Chrome, Chromium or chrome-headless-shell that runs headless.
fn is_headless_browser(args: &str) -> bool {
    let exe = executable(args);
    let exe_name = exe.rsplit('/').next().unwrap_or(exe).to_ascii_lowercase();
    if !exe_name.contains("chrom") {
        return false;
    }
    // Each child process (renderer, GPU, utility) has `--type=`. The browser process has none.
    if args.contains(" --type=") {
        return false;
    }
    // The browser process of chrome-headless-shell has no `--headless` flag.
    exe_name == "chrome-headless-shell" || args.contains(" --headless")
}

/// The executable path: the arguments before the first flag. The path can contain spaces.
fn executable(args: &str) -> &str {
    match args.find(" --") {
        Some(end) => &args[..end],
        None => args,
    }
}

/// The value of a `--name=value` flag. The value ends at the next flag, so it can contain spaces.
fn flag_value<'a>(args: &'a str, flag: &str) -> Option<&'a str> {
    let start = args.find(flag)? + flag.len();
    let rest = &args[start..];
    let end = rest.find(" --").unwrap_or(rest.len());
    Some(rest[..end].trim())
}

/// `ps` joins all arguments with spaces, so the value of the last flag also contains the URL
/// arguments after it. A profile path can contain spaces too. The function returns the longest
/// prefix at a space that is a directory, or the whole value when no prefix is a directory.
fn existing_dir(value: &str) -> String {
    let value = value.trim_matches('"');
    let mut ends: Vec<usize> = value.match_indices(' ').map(|(index, _)| index).collect();
    ends.push(value.len());
    ends.iter()
        .rev()
        .map(|&end| &value[..end])
        .find(|prefix| std::path::Path::new(prefix).is_dir())
        .unwrap_or(value)
        .to_owned()
}

fn leading_digits(value: &str) -> &str {
    let end = value.find(|c: char| !c.is_ascii_digit()).unwrap_or(value.len());
    &value[..end]
}

fn active_port(profile: &str) -> Option<u16> {
    let text = std::fs::read_to_string(format!("{profile}/DevToolsActivePort")).ok()?;
    text.lines().next()?.trim().parse().ok()
}

fn tree_cpu(processes: &[Process], children: &HashMap<u32, Vec<usize>>, root: u32) -> f32 {
    let mut total = 0.0;
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        if let Some(process) = processes.iter().find(|process| process.pid == pid) {
            total += process.cpu_percent;
        }
        for &index in children.get(&pid).into_iter().flatten() {
            stack.push(processes[index].pid);
        }
    }
    total
}

/// Format a duration as the two largest units, for example `3d 10h`, `2h 05m` or `4m 12s`.
pub fn format_uptime(uptime: Duration) -> String {
    let seconds = uptime.as_secs();
    let (days, hours, minutes, seconds) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60, seconds % 60);
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes:02}m")
    } else {
        format!("{minutes}m {seconds:02}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_each_etime_format() {
        assert_eq!(parse_etime("00:05"), Some(Duration::from_secs(5)));
        assert_eq!(parse_etime("11:28:02"), Some(Duration::from_secs(11 * 3600 + 28 * 60 + 2)));
        assert_eq!(parse_etime("03-10:06:39"), Some(Duration::from_secs(3 * 86_400 + 10 * 3600 + 6 * 60 + 39)));
        assert_eq!(parse_etime("x"), None);
    }

    #[test]
    fn finds_the_browser_process_of_the_agent_chrome() {
        let browser = "/Users/a/.cache/gaze-agent-chrome/chrome-headless-shell/mac_arm-158/chrome-headless-shell-mac-arm64/chrome-headless-shell --enable-unsafe-swiftshader --remote-debugging-port=9300 --user-data-dir=/Users/a/.chrome-gaze-agent.d/mnode --no-first-run http://localhost:3000/";
        let gpu = "/Users/a/.cache/gaze-agent-chrome/chrome-headless-shell/mac_arm-158/chrome-headless-shell-mac-arm64/chrome-headless-shell --type=gpu-process --headless=old";
        assert!(is_headless_browser(browser));
        assert!(!is_headless_browser(gpu));
        assert_eq!(flag_value(browser, "--remote-debugging-port="), Some("9300"));
        assert_eq!(flag_value(browser, "--user-data-dir="), Some("/Users/a/.chrome-gaze-agent.d/mnode"));
    }

    #[test]
    fn keeps_spaces_in_paths() {
        let args = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome --headless=new --user-data-dir=/Users/a/Library/Application Support/x --remote-debugging-port=0";
        assert!(is_headless_browser(args));
        assert_eq!(executable(args), "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome");
        assert_eq!(flag_value(args, "--user-data-dir="), Some("/Users/a/Library/Application Support/x"));
    }

    #[test]
    fn removes_the_url_arguments_from_the_profile_path() {
        let root = std::env::temp_dir().join(format!("chrome-monitor-test-{}", std::process::id()));
        let profile = root.join("Application Support/x");
        std::fs::create_dir_all(&profile).unwrap();
        let value = format!("{} data:text/html,<h1 style='font:64px sans-serif'>page</h1>", profile.display());
        assert_eq!(existing_dir(&value), profile.display().to_string());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn ignores_a_chrome_with_a_window() {
        assert!(!is_headless_browser("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome --remote-debugging-port=9222"));
        assert!(!is_headless_browser("/Applications/LibreOffice.app/Contents/MacOS/soffice --headless"));
    }
}
