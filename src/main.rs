//! A macOS menu bar app that lists the headless Chrome instances on this machine.
//!
//! Usage:
//!   chrome-monitor                    Show the menu bar icon.
//!   chrome-monitor list               Print the instances and exit.
//!   chrome-monitor service <command>  Run the app as a launchd agent. The commands are install,
//!                                     uninstall, restart and status.

mod activity;
mod app;
mod cards;
mod cdp;
mod display;
mod icon;
mod scan;
mod service;
mod settings;
mod style;
mod window_rects;

use std::process::ExitCode;

fn main() -> ExitCode {
    let command = std::env::args().nth(1);
    let result = match command.as_deref() {
        None => run_app(),
        Some("list") => list(),
        Some("service") => service::run(std::env::args().nth(2).as_deref()),
        Some(_) => Err("Usage: chrome-monitor [list | service install | service uninstall | service restart | service status]".to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run_app() -> Result<(), String> {
    use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Chrome Monitor")
            .with_inner_size(app::WINDOW_SIZE)
            .with_resizable(false)
            .with_decorations(false)
            .with_window_level(egui::WindowLevel::AlwaysOnTop)
            // eframe shows the window after the first frame, and the app then hides it. The
            // position off the screen keeps that first frame out of sight.
            .with_position([-10_000.0, -10_000.0]),
        // An accessory app has no Dock icon and no menu bar of its own.
        event_loop_builder: Some(Box::new(|builder| {
            builder.with_activation_policy(ActivationPolicy::Accessory);
        })),
        ..Default::default()
    };
    eframe::run_native(
        "chrome-monitor",
        options,
        Box::new(|cc| Ok(Box::new(app::MonitorApp::new(cc)?))),
    )
    .map_err(|error| format!("eframe failed: {error}"))
}

fn list() -> Result<(), String> {
    let instances = scan::scan()?;
    // This command polls the sockets once. It shows only the clients that are connected now.
    let log = activity::ActivityLog::default();
    log.set_targets(instances.iter().filter_map(|instance| Some(activity::Target { chrome_pid: instance.pid, port: instance.port? })).collect());
    activity::Poller::new().poll(&log);
    for instance in instances {
        let clients = match instance.port.and_then(|port| log.get(port)) {
            Some(activity) if !activity.connected.is_empty() => format!("used by: {}", activity.connected.join(", ")),
            _ => "not connected".to_owned(),
        };
        let port = instance.port.map_or("-".to_owned(), |port| port.to_string());
        let pages = match instance.port.map(cdp::pages) {
            Some(Ok(pages)) => pages.into_iter().map(|page| page.url).collect::<Vec<_>>().join(" "),
            Some(Err(error)) => error,
            None => String::new(),
        };
        println!(
            "{:<20} pid {:<7} port {:<6} up {:<8} cpu {:>5.0}%  {clients:<22} {pages}",
            instance.name(),
            instance.pid,
            port,
            scan::format_uptime(instance.uptime),
            instance.cpu_percent
        );
    }
    Ok(())
}
