//! The menu bar icon, the dropdown window, and the window of each instance.
//!
//! The icon shows the Chrome logo and the number of headless Chrome instances. The logo has color
//! while an instance is active, and gray tones at other times. A left click on the icon shows the
//! dropdown window below the icon. A right click shows a menu with the Quit command. The dropdown
//! shows a card with a live image for each instance, and it hides when it loses the focus. A click
//! on a card opens a separate window with a large live image of the instance. A second click
//! closes that window. While an instance is active, an activity card shows near a corner of the
//! screen (see [`crate::cards`]).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Align2, Color32, Rect, Sense, StrokeKind, TextureHandle, TextureOptions, ViewportCommand, ViewportId, pos2, vec2};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::activity::{self, Activity, ActivityLog, Target};
use crate::cards::{self, Cards};
use crate::cdp::{self, Page, ScreencastSize};
use crate::display;
use crate::icon::chrome_logo;
use crate::scan::{self, Instance, format_uptime};
use crate::settings::{CardMode, Corner, Settings};
use crate::style::{self, BACKGROUND, BRIGHT, CARD, EMPTY, LIME, LINE, LINE_HOVER, MUTED, ORANGE, SECONDARY, TEXT};
use crate::window_rects::{WindowRect, WindowRects};

pub const WINDOW_SIZE: egui::Vec2 = vec2(560.0, 640.0);
const SCAN_INTERVAL: Duration = Duration::from_secs(2);
const CARD_HEIGHT: f32 = 150.0;
/// The image of a card fills the height of the card, with the aspect of the thumbnail frame.
const THUMBNAIL_SIZE: egui::Vec2 = vec2(CARD_HEIGHT * 1.5, CARD_HEIGHT);
/// The space between the edges of a card and its text.
const CARD_PADDING: egui::Vec2 = vec2(14.0, 10.0);
/// The CPU bar has one line for each 10% of one core, up to two cores.
const CPU_BAR_LINES: usize = 20;
const CPU_PER_LINE: f32 = 10.0;
/// The maximum frame sizes of the screencast, in pixels: for the thumbnail and for the window.
const THUMBNAIL_FRAME: ScreencastSize = ScreencastSize { max_width: 480, max_height: 320 };
const WINDOW_FRAME: ScreencastSize = ScreencastSize { max_width: 1600, max_height: 1200 };
const DEFAULT_WINDOW_SIZE: egui::Vec2 = vec2(800.0, 560.0);
/// The STOP button of a card asks for a second click within this time.
const STOP_CONFIRM_TIME: Duration = Duration::from_secs(3);
/// The LED of an activity card blinks for this time after each activity.
const FLASH_TIME: Duration = Duration::from_millis(600);
/// The LED is on and off for this time each during a blink.
const FLASH_STEP: Duration = Duration::from_millis(100);
/// The width of the LED strip at the visible edge of an activity card.
const LED_STRIP: f32 = 18.0;

/// One instance and the result of its `/json/list` request.
#[derive(Clone)]
struct Row {
    instance: Instance,
    pages: Result<Vec<Page>, String>,
}

impl Row {
    fn ws_url(&self) -> Option<&str> {
        self.pages.as_ref().ok()?.first()?.ws_url.as_deref()
    }
}

/// The result of the last scan. `None` until the first scan ends.
type SharedScan = Arc<Mutex<Option<Result<Vec<Row>, String>>>>;

pub struct MonitorApp {
    scan: SharedScan,
    tray: TrayIcon,
    /// The title and the logo state that the tray icon shows now. The app changes them only when
    /// the value changes.
    tray_title: String,
    tray_in_use: bool,
    tray_events: Receiver<TrayIconEvent>,
    /// True while the dropdown shows. The screencast threads read it to repaint the dropdown.
    open: Arc<AtomicBool>,
    /// True after the dropdown got the focus. The dropdown hides when it loses the focus.
    had_focus: bool,
    /// The time when the dropdown hid. A click on the icon makes the dropdown lose the focus before
    /// the click event arrives, so a click shortly after the hide must not show it again.
    hidden_at: Option<Instant>,
    /// eframe shows the root window after the first frame. The app hides it in the first `ui` call.
    hid_first_window: bool,
    /// The screencast of each instance, by pid. A screencast runs while the dropdown shows or while
    /// the window of the instance is open.
    streams: HashMap<u32, Stream>,
    /// The open window of each instance, by pid.
    windows: HashMap<u32, InstanceWindow>,
    window_rects: WindowRects,
    activity: ActivityLog,
    settings: Settings,
    activity_cards: Cards,
    /// True while the dropdown shows the settings instead of the instances.
    settings_open: bool,
    /// The pid of the instance whose STOP button got one click, and the time of that click.
    stop_armed: Option<(u32, Instant)>,
    menu_events: Receiver<MenuId>,
    quit_item: MenuId,
}

impl MonitorApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Result<Self, String> {
        let ctx = cc.egui_ctx.clone();
        style::install_fonts(&ctx);
        style::install_visuals(&ctx);

        let (sender, tray_events) = channel();
        let handler_ctx = ctx.clone();
        TrayIconEvent::set_event_handler(Some(move |event| {
            let _ = sender.send(event);
            handler_ctx.request_repaint_of(ViewportId::ROOT);
        }));
        let (menu_sender, menu_events) = channel();
        let handler_ctx = ctx.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            let _ = menu_sender.send(event.id);
            handler_ctx.request_repaint_of(ViewportId::ROOT);
        })));
        // The menu shows only on a right click. A left click shows the dropdown.
        let quit = MenuItem::new("Quit Chrome Monitor", true, None);
        let menu = Menu::new();
        menu.append(&quit).map_err(|error| format!("Could not create the menu: {error}"))?;
        // macOS requires the status item to be made on the main thread while the event loop runs.
        // eframe calls this function from the event loop, on the main thread.
        let tray = TrayIconBuilder::new()
            .with_icon(chrome_logo(false))
            .with_tooltip("Headless Chrome instances")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .map_err(|error| format!("Could not create the menu bar icon: {error}"))?;

        let activity = ActivityLog::default();
        let change_ctx = ctx.clone();
        activity::start(activity.clone(), move |port| {
            // `App::logic` sets the tray icon and opens the activity cards.
            change_ctx.request_repaint_of(ViewportId::ROOT);
            change_ctx.request_repaint_of(cards::card_viewport_id(port));
        })?;

        let scan: SharedScan = Arc::default();
        let (scan_for_thread, log_for_thread) = (scan.clone(), activity.clone());
        std::thread::Builder::new()
            .name("scan".to_owned())
            .spawn(move || {
                loop {
                    let result = scan_rows(&log_for_thread);
                    *scan_for_thread.lock().unwrap() = Some(result);
                    // `App::logic` runs also while the dropdown is hidden. It sets the tray icon.
                    ctx.request_repaint_of(ViewportId::ROOT);
                    std::thread::sleep(SCAN_INTERVAL);
                }
            })
            .map_err(|error| format!("Could not start the scan thread: {error}"))?;

        Ok(Self {
            scan,
            tray,
            tray_title: String::new(),
            tray_in_use: false,
            tray_events,
            open: Arc::default(),
            had_focus: false,
            hidden_at: None,
            hid_first_window: false,
            streams: HashMap::new(),
            windows: HashMap::new(),
            window_rects: WindowRects::load(),
            activity,
            settings: Settings::load(),
            activity_cards: Cards::default(),
            settings_open: false,
            stop_armed: None,
            menu_events,
            quit_item: quit.id().clone(),
        })
    }

    fn activity_of(&self, row: &Row) -> Option<Activity> {
        self.activity.get(row.instance.port?)
    }

    fn is_active(&self, row: &Row) -> bool {
        self.activity_of(row).is_some_and(|activity| activity.active(self.settings.idle_after()))
    }

    /// The CDP ports of the active instances.
    fn active_ports(&self, rows: &[Row]) -> Vec<u16> {
        rows.iter().filter(|row| self.is_active(row)).filter_map(|row| row.instance.port).collect()
    }

    /// The time until the next active instance becomes idle, if no new activity comes.
    fn next_idle(&self, rows: &[Row]) -> Option<Duration> {
        rows.iter()
            .filter_map(|row| self.activity_of(row))
            .filter(|activity| activity.connected.is_empty())
            .filter_map(|activity| self.settings.idle_after().checked_sub(activity.last?.elapsed()))
            .min()
    }

    fn rows(&self) -> Option<Result<Vec<Row>, String>> {
        self.scan.lock().unwrap().clone()
    }

    fn is_open(&self) -> bool {
        self.open.load(Ordering::Relaxed)
    }

    fn update_tray(&mut self, rows: &Option<Result<Vec<Row>, String>>) {
        let title = match rows {
            Some(Ok(rows)) => rows.len().to_string(),
            Some(Err(_)) => "?".to_owned(),
            None => String::new(),
        };
        if title != self.tray_title {
            self.tray.set_title(Some(&title));
            self.tray_title = title;
        }
        let in_use = matches!(rows, Some(Ok(rows)) if rows.iter().any(|row| self.is_active(row)));
        if in_use != self.tray_in_use {
            if let Err(error) = self.tray.set_icon(Some(chrome_logo(in_use))) {
                eprintln!("Could not change the menu bar icon: {error}");
            }
            self.tray_in_use = in_use;
        }
    }

    fn show_dropdown(&mut self, ctx: &egui::Context, icon: tray_icon::Rect) {
        let position = display::dropdown_position(icon, &display::displays(), WINDOW_SIZE).unwrap_or_else(|| {
            // No display contains the icon. This is not expected, but the window must show.
            let scale = ctx.input(|input| input.viewport().native_pixels_per_point).unwrap_or(2.0);
            pos2(icon.position.x as f32 / scale, (icon.position.y as f32 + icon.size.height as f32) / scale)
        });
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(position));
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        self.open.store(true, Ordering::Relaxed);
        self.had_focus = false;
    }

    fn hide_dropdown(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        self.open.store(false, Ordering::Relaxed);
        self.hidden_at = Some(Instant::now());
    }

    fn open_window(&mut self, row: &Row) {
        let name = row.instance.name().to_owned();
        let initial = self.window_rects.get(&name);
        self.windows.insert(row.instance.pid, InstanceWindow { name, initial, state: Arc::default() });
    }

    fn close_window(&mut self, pid: u32) {
        if let Some(window) = self.windows.remove(&pid)
            && let Some(rect) = window.state.lock().unwrap().rect
        {
            self.window_rects.set(&window.name, rect);
        }
    }

    /// Close each window that the user closed, or whose instance stopped. Save the rect of each
    /// other window.
    fn sync_windows(&mut self, rows: &[Row]) {
        let closed: Vec<u32> = self
            .windows
            .iter()
            .filter(|(pid, window)| window.state.lock().unwrap().close_requested || !rows.iter().any(|row| row.instance.pid == **pid))
            .map(|(pid, _)| *pid)
            .collect();
        for pid in closed {
            self.close_window(pid);
        }
        for window in self.windows.values() {
            if let Some(rect) = window.state.lock().unwrap().rect {
                self.window_rects.set(&window.name, rect);
            }
        }
    }

    /// Start a screencast for each instance that the dropdown or a window shows, and stop each
    /// other screencast. A window needs larger frames than a thumbnail.
    fn sync_streams(&mut self, ctx: &egui::Context, rows: &[Row]) {
        let open = self.is_open();
        let mut wanted: HashMap<u32, (u16, &str, bool)> = HashMap::new();
        for row in rows {
            let large = self.windows.contains_key(&row.instance.pid);
            if let (Some(port), Some(ws_url)) = (row.instance.port, row.ws_url())
                && (open || large || self.activity_cards.has(port))
            {
                wanted.insert(row.instance.pid, (port, ws_url, large));
            }
        }
        self.streams.retain(|pid, stream| wanted.get(pid).is_some_and(|&(_, ws_url, large)| (ws_url, large) == (stream.ws_url.as_str(), stream.large)));
        for (pid, (port, ws_url, large)) in wanted {
            self.streams.entry(pid).or_insert_with(|| {
                let context = StreamContext {
                    ctx: ctx.clone(),
                    window: window_viewport_id(pid),
                    card: cards::card_viewport_id(port),
                    root: self.open.clone(),
                    activity: self.activity.clone(),
                    port,
                };
                Stream::start(context, ws_url, large)
            });
        }
    }

    fn header_ui(&mut self, ui: &mut egui::Ui, rows: &Option<Result<Vec<Row>, String>>) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(style::caption(ui.painter(), "HEADLESS CHROME", 12.0, BRIGHT));
                let summary = match rows {
                    Some(Ok(rows)) => {
                        let cpu: f32 = rows.iter().map(|row| row.instance.cpu_percent).sum();
                        let active = rows.iter().filter(|row| self.is_active(row)).count();
                        format!("{} INSTANCES · {active} ACTIVE · {cpu:.0}% CPU", rows.len())
                    }
                    _ => "SCAN NOT COMPLETE".to_owned(),
                };
                ui.label(style::caption(ui.painter(), &summary, 10.0, MUTED));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let text = if self.settings_open { "DONE" } else { "SETTINGS" };
                if style::button(ui, text).clicked() {
                    self.settings_open = !self.settings_open;
                }
            });
        });
    }

    fn card_ui(&mut self, ui: &mut egui::Ui, row: &Row) {
        let pid = row.instance.pid;
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), CARD_HEIGHT), Sense::click());
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_ui(|ui| card_tooltip_ui(ui, row));
        let window_open = self.windows.contains_key(&pid);

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, CARD);
        let thumbnail = Rect::from_min_size(rect.min, THUMBNAIL_SIZE);
        let stream = self.streams.get(&pid);
        paint_frame(&painter, thumbnail, stream, &row_reason(row, stream));
        painter.vline(thumbnail.right(), rect.y_range(), style::hairline(ui, LINE));
        let details = Rect::from_min_max(pos2(thumbnail.right(), rect.top()), rect.max).shrink2(CARD_PADDING);
        paint_details(ui, &painter, details, row, self.activity_of(row).as_ref(), self.settings.idle_after());
        let armed = self.stop_armed.is_some_and(|(armed_pid, time)| armed_pid == pid && time.elapsed() < STOP_CONFIRM_TIME);
        if armed || ui.rect_contains_pointer(rect) {
            self.stop_button_ui(ui, thumbnail, pid, armed);
        }
        // A bright border marks the card whose window is open.
        let line = match (window_open, response.hovered()) {
            (true, _) => BRIGHT,
            (false, true) => LINE_HOVER,
            (false, false) => LINE,
        };
        painter.rect_stroke(rect, 0.0, style::hairline(ui, line), StrokeKind::Inside);

        if response.clicked() {
            if window_open {
                self.close_window(pid);
            } else {
                self.open_window(row);
            }
        }
    }

    /// The STOP button at the top left corner of the image of a card. The first click arms the
    /// button, and a second click within `STOP_CONFIRM_TIME` sends SIGTERM to the instance.
    fn stop_button_ui(&mut self, ui: &egui::Ui, thumbnail: Rect, pid: u32, armed: bool) {
        let (text, color) = if armed { ("CLICK AGAIN TO STOP", ORANGE) } else { ("STOP", TEXT) };
        let galley = style::caption(ui.painter(), text, 9.0, color);
        let padding = vec2(8.0, 4.0);
        let rect = Rect::from_min_size(thumbnail.min + vec2(6.0, 6.0), galley.size() + padding * 2.0);
        let response = ui.interact(rect, ui.scope_id().with(("stop", pid)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let line = if response.hovered() || armed { color } else { LINE_HOVER };
        let painter = ui.painter();
        painter.rect(rect, 0.0, BACKGROUND, style::hairline(ui, line), StrokeKind::Inside);
        painter.galley(rect.min + padding, galley, color);
        if response.clicked() {
            if armed {
                self.stop_armed = None;
                stop_instance(pid);
            } else {
                self.stop_armed = Some((pid, Instant::now()));
                ui.ctx().request_repaint_after(STOP_CONFIRM_TIME);
            }
        }
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        let before = self.settings.clone();
        let settings = &mut self.settings;
        let label = |ui: &mut egui::Ui, text: &str| {
            ui.label(style::caption(ui.painter(), text, 10.0, MUTED));
        };
        ui.add_space(6.0);
        ui.checkbox(&mut settings.cards, "Show an activity card while an instance is active");
        ui.add_space(10.0);
        egui::Grid::new("settings").num_columns(2).spacing([18.0, 12.0]).show(ui, |ui| {
            let cards = settings.cards;
            label(ui, "CORNER");
            ui.add_enabled_ui(cards, |ui| {
                ui.horizontal(|ui| {
                    for (corner, text) in [(Corner::TopLeft, "Top left"), (Corner::TopRight, "Top right"), (Corner::BottomLeft, "Bottom left"), (Corner::BottomRight, "Bottom right")] {
                        ui.selectable_value(&mut settings.corner, corner, text);
                    }
                });
            });
            ui.end_row();

            label(ui, "CARD WIDTH");
            ui.add_enabled(cards, egui::Slider::new(&mut settings.card_width, 200.0..=480.0).step_by(10.0).suffix(" pt"));
            ui.end_row();

            label(ui, "WHILE ACTIVE");
            ui.add_enabled_ui(cards, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut settings.mode, CardMode::TuckAfterDelay, "Tuck after a delay");
                    ui.selectable_value(&mut settings.mode, CardMode::StayUntilIdle, "Stay until idle");
                });
            });
            ui.end_row();

            let tuck = cards && settings.mode == CardMode::TuckAfterDelay;
            label(ui, "TUCK DELAY");
            ui.add_enabled(tuck, egui::Slider::new(&mut settings.tuck_delay_secs, 1.0..=60.0).step_by(1.0).suffix(" s"));
            ui.end_row();

            label(ui, "TUCKED PART");
            let percent = egui::Slider::new(&mut settings.tuck_visible, 0.1..=0.5)
                .step_by(0.05)
                .custom_formatter(|value, _| format!("{:.0}% on the screen", value * 100.0))
                .custom_parser(|text| text.trim_end_matches(|c: char| !c.is_ascii_digit()).parse::<f64>().ok().map(|value| value / 100.0));
            ui.add_enabled(tuck, percent);
            ui.end_row();

            label(ui, "IDLE AFTER");
            ui.add(egui::Slider::new(&mut settings.idle_after_secs, 5.0..=600.0).step_by(5.0).suffix(" s"));
            ui.end_row();
        });
        ui.add_space(10.0);
        ui.label(style::caption(ui.painter(), "AN INSTANCE IS IDLE WHEN NO CLIENT IS CONNECTED AND NO", 9.0, MUTED));
        ui.label(style::caption(ui.painter(), "NEW CONNECTION CAME FOR THE IDLE TIME.", 9.0, MUTED));
        if self.settings != before {
            self.settings.save();
        }
    }

    /// Show the activity cards. A click on a card opens or closes the window of its instance.
    fn show_cards(&mut self, ctx: &egui::Context, rows: &[Row]) {
        for port in self.activity_cards.take_clicks() {
            if let Some(row) = rows.iter().find(|row| row.instance.port == Some(port)) {
                if self.windows.contains_key(&row.instance.pid) {
                    self.close_window(row.instance.pid);
                } else {
                    self.open_window(row);
                }
            }
        }
        let active = self.active_ports(rows);
        let led_on_left = self.settings.corner.is_right();
        let idle_after = self.settings.idle_after();
        let paint = |port: u16| -> cards::PaintCard {
            let row = rows.iter().find(|row| row.instance.port == Some(port));
            let name = row.map_or_else(|| format!("port {port}"), |row| row.instance.name().to_owned());
            let stream = row.and_then(|row| self.streams.get(&row.instance.pid)).map(|stream| stream.shared.clone());
            let log = self.activity.clone();
            Box::new(move |ui: &mut egui::Ui| {
                let activity = log.get(port);
                let (texture, last_frame) = match &stream {
                    Some(stream) => {
                        let stream = stream.lock().unwrap();
                        (stream.texture.clone(), stream.last_frame)
                    }
                    None => (None, None),
                };
                let card = ActivityCard { name: &name, activity: activity.as_ref(), idle_after, texture, last_frame, led_on_left };
                paint_activity_card(ui, &card);
            })
        };
        self.activity_cards.show(ctx, &self.settings, &active, paint);
    }

    /// Show the window of each open instance. egui closes a window when the app stops this call.
    fn show_windows(&self, ctx: &egui::Context, rows: &[Row]) {
        for (pid, window) in &self.windows {
            let Some(row) = rows.iter().find(|row| row.instance.pid == *pid) else { continue };
            let url = row.pages.as_ref().ok().and_then(|pages| pages.first()).map_or("", |page| page.url.as_str());
            let mut builder = egui::ViewportBuilder::default()
                .with_title(format!("{} · {url}", window.name))
                .with_min_inner_size([240.0, 160.0])
                // The window does not take the focus, so that the dropdown stays open.
                .with_active(false);
            builder = match window.initial {
                Some(rect) => builder.with_position([rect.x, rect.y]).with_inner_size([rect.width, rect.height]),
                None => builder.with_inner_size(DEFAULT_WINDOW_SIZE),
            };
            let stream = self.streams.get(pid).map(|stream| stream.shared.clone());
            let reason = row_reason(row, self.streams.get(pid));
            let state = window.state.clone();
            ctx.show_viewport_deferred(window_viewport_id(*pid), builder, move |ui, _class| {
                let ctx = ui.ctx().clone();
                let (outer, inner, close) = ui.input(|input| {
                    let viewport = input.viewport();
                    (viewport.outer_rect, viewport.inner_rect, viewport.close_requested())
                });
                {
                    let mut state = state.lock().unwrap();
                    if let (Some(outer), Some(inner)) = (outer, inner) {
                        state.rect = Some(WindowRect { x: outer.min.x, y: outer.min.y, width: inner.width(), height: inner.height() });
                    }
                    if close {
                        state.close_requested = true;
                        ctx.request_repaint_of(ViewportId::ROOT);
                    }
                }
                let rect = ui.max_rect();
                ui.painter().rect_filled(rect, 0.0, BACKGROUND);
                let shared = stream.as_ref().map(|shared| shared.lock().unwrap());
                let texture = shared.as_ref().and_then(|shared| shared.texture.as_ref());
                match texture {
                    Some(texture) => paint_texture(ui.painter(), rect, texture),
                    None => {
                        let text = shared.as_ref().and_then(|shared| shared.error.clone()).unwrap_or(reason.clone());
                        ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, style::mono(12.0), MUTED);
                    }
                }
            });
        }
    }
}

impl eframe::App for MonitorApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let rows = self.rows();
        self.update_tray(&rows);

        if self.menu_events.try_iter().any(|id| id == self.quit_item) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }

        for event in self.tray_events.try_iter().collect::<Vec<_>>() {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Down, rect, .. } = event {
                if self.is_open() {
                    self.hide_dropdown(ctx);
                } else if self.hidden_at.is_none_or(|hidden_at| hidden_at.elapsed() > Duration::from_millis(300)) {
                    self.show_dropdown(ctx, rect);
                }
            }
        }

        if self.is_open() {
            match ctx.input(|input| input.viewport().focused) {
                Some(true) => self.had_focus = true,
                Some(false) if self.had_focus => self.hide_dropdown(ctx),
                _ => {}
            }
            if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
                self.hide_dropdown(ctx);
            }
        }

        match &rows {
            Some(Ok(rows)) => {
                self.sync_windows(rows);
                self.sync_streams(ctx, rows);
                // An instance becomes idle when time passes, without an event.
                if let Some(next_idle) = self.next_idle(rows) {
                    ctx.request_repaint_after(next_idle);
                }
                // While the dropdown is hidden and no card shows, eframe runs only this function.
                // A card opens only in `ui`, so ask eframe for a full pass.
                if !self.is_open() && self.activity_cards.needs_new(&self.settings, &self.active_ports(rows)) {
                    ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
                    ctx.request_repaint();
                }
            }
            _ => self.streams.clear(),
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if !self.hid_first_window {
            ui.ctx().send_viewport_cmd(ViewportCommand::Visible(false));
            self.hid_first_window = true;
        }

        let rows = self.rows();
        // eframe calls `ui` while the dropdown is hidden too, if a window of an instance or an
        // activity card shows. The windows exist only while this call continues.
        let shown_rows = match &rows {
            Some(Ok(rows)) => rows.as_slice(),
            _ => &[],
        };
        self.show_windows(ui.ctx(), shown_rows);
        self.show_cards(ui.ctx(), shown_rows);

        let window_rect = ui.max_rect();
        ui.painter().rect(window_rect, 0.0, BACKGROUND, style::hairline(ui, LINE), StrokeKind::Inside);
        egui::Frame::new().inner_margin(16).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            self.header_ui(ui, &rows);
            ui.add_space(10.0);
            if self.settings_open {
                self.settings_ui(ui);
                return;
            }
            match rows {
                None => {}
                Some(Err(error)) => {
                    ui.label(error);
                }
                Some(Ok(rows)) if rows.is_empty() => {
                    ui.add_space(40.0);
                    ui.vertical_centered(|ui| ui.label(style::caption(ui.painter(), "NO HEADLESS CHROME RUNS", 11.0, MUTED)));
                }
                Some(Ok(rows)) => {
                    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                        for row in &rows {
                            self.card_ui(ui, row);
                            ui.add_space(4.0);
                        }
                    });
                }
            }
        });
    }
}

fn scan_rows(activity: &ActivityLog) -> Result<Vec<Row>, String> {
    let instances = scan::scan()?;
    activity.set_targets(instances.iter().filter_map(|instance| Some(Target { chrome_pid: instance.pid, port: instance.port? })).collect());
    Ok(instances
        .into_iter()
        .map(|instance| {
            let pages = match instance.port {
                Some(port) => cdp::pages(port),
                None => Err("No CDP port".to_owned()),
            };
            Row { instance, pages }
        })
        .collect())
}

/// Send SIGTERM to the browser process of an instance. Chrome closes its other processes. The
/// next scan removes the instance.
fn stop_instance(pid: u32) {
    match std::process::Command::new("/bin/kill").args(["-TERM", &pid.to_string()]).status() {
        Ok(status) if status.success() => {}
        Ok(status) => eprintln!("kill -TERM {pid} failed: {status}"),
        Err(error) => eprintln!("Could not run kill: {error}"),
    }
}

/// The text that tells who uses the instance: the connected clients, the last client, or none.
fn agent_text(activity: Option<&Activity>) -> String {
    match activity {
        Some(activity) if !activity.connected.is_empty() => activity.connected.join(", "),
        Some(Activity { last_client: Some(client), .. }) => format!("LAST · {client}"),
        _ => "NO AGENT SEEN".to_owned(),
    }
}

/// The idle time of an instance: "NOW" while a client is connected. "≥" marks a time that can be
/// longer, because the app saw no activity since it started to watch the instance.
fn idle_text(activity: Option<&Activity>) -> String {
    match activity {
        Some(activity) if !activity.connected.is_empty() => "NOW".to_owned(),
        Some(activity) => match activity.idle() {
            (idle, false) => format_uptime(idle).to_uppercase(),
            (idle, true) => format!("≥ {}", format_uptime(idle).to_uppercase()),
        },
        None => "—".to_owned(),
    }
}

/// Paint the text of a card in `rect`: the name and the status at the top corners, the agent below
/// the name, the first URL above a hairline at the middle, and three values at the bottom.
fn paint_details(ui: &egui::Ui, painter: &egui::Painter, rect: Rect, row: &Row, activity: Option<&Activity>, idle_after: Duration) {
    let instance = &row.instance;

    // The status at the top right corner: a filled circle while the instance is active.
    let active = activity.is_some_and(|activity| activity.active(idle_after));
    let (status, status_color) = if active { ("ACTIVE", LIME) } else { ("IDLE", MUTED) };
    let status = style::caption(painter, status, 10.0, status_color);
    let status_pos = pos2(rect.right() - status.size().x, rect.top() + 4.0);
    let dot = pos2(status_pos.x - 9.0, status_pos.y + status.size().y / 2.0);
    if active {
        painter.circle_filled(dot, 3.0, LIME);
    } else {
        painter.circle_stroke(dot, 3.0, style::hairline(ui, MUTED));
    }
    painter.galley(status_pos, status, status_color);

    // The name at the top left corner, and the agent below it.
    let name_width = dot.x - 12.0 - rect.left();
    let name = style::single_line(painter, instance.name(), style::sans(17.0), BRIGHT, name_width);
    let agent_top = rect.top() + name.size().y + 2.0;
    painter.galley(rect.left_top(), name, BRIGHT);
    let agent_color = if activity.is_some_and(|activity| !activity.connected.is_empty()) { TEXT } else { MUTED };
    let agent = style::single_line(painter, &agent_text(activity), style::mono(11.0), agent_color, rect.width());
    painter.galley(pos2(rect.left(), agent_top), agent, agent_color);

    // The first URL above the hairline at the middle.
    let middle = rect.center().y;
    painter.hline(rect.x_range(), middle, style::hairline(ui, LINE));
    let (url, more) = match &row.pages {
        Ok(pages) if pages.is_empty() => ("NO PAGE".to_owned(), None),
        Ok(pages) => (pages[0].url.clone(), (pages.len() > 1).then(|| format!("+{}", pages.len() - 1))),
        Err(error) => (error.clone(), None),
    };
    let more = more.map(|more| style::single_line(painter, &more, style::mono(11.0), MUTED, f32::INFINITY));
    let more_width = more.as_ref().map_or(0.0, |more| more.size().x + 8.0);
    let url = style::single_line(painter, &url, style::mono(11.0), SECONDARY, rect.width() - more_width);
    painter.galley(pos2(rect.left(), middle - 6.0 - url.size().y), url, SECONDARY);
    if let Some(more) = more {
        painter.galley(pos2(rect.right() - more.size().x, middle - 6.0 - more.size().y), more, MUTED);
    }

    // The values at the bottom: the pid and the port on the left, the CPU in the center, and the
    // idle time on the right.
    let value_top = |galley: &egui::Galley| rect.bottom() - galley.size().y;
    let caption_bottom = rect.bottom() - 20.0;
    let caption = |text: &str, x: f32, align: Align2| {
        let galley = style::caption(painter, text, 9.0, MUTED);
        let left = if align == Align2::RIGHT_BOTTOM { x - galley.size().x } else { x };
        painter.galley(pos2(left, caption_bottom - galley.size().y), galley, MUTED);
    };

    caption("PID · PORT", rect.left(), Align2::LEFT_BOTTOM);
    let port = instance.port.map_or("NONE".to_owned(), |port| port.to_string());
    let ids = style::single_line(painter, &format!("{} · {port}", instance.pid), style::mono(13.0), TEXT, f32::INFINITY);
    painter.galley(pos2(rect.left(), value_top(&ids)), ids, TEXT);

    let cpu_left = rect.left() + rect.width() * 0.48;
    caption("CPU", cpu_left, Align2::LEFT_BOTTOM);
    paint_cpu_bar(ui, painter, Rect::from_min_size(pos2(cpu_left, rect.bottom() - 14.0), vec2(0.0, 13.0)), instance.cpu_percent);

    caption("IDLE", rect.right(), Align2::RIGHT_BOTTOM);
    let idle = style::single_line(painter, &idle_text(activity), style::mono(15.0), BRIGHT, f32::INFINITY);
    painter.galley(pos2(rect.right() - idle.size().x, rect.bottom() - idle.size().y + 1.0), idle, BRIGHT);
}

/// The data of one activity card.
struct ActivityCard<'a> {
    name: &'a str,
    activity: Option<&'a Activity>,
    idle_after: Duration,
    texture: Option<TextureHandle>,
    /// The time of the last frame of the screencast. A new frame shows that the page changed.
    last_frame: Option<Instant>,
    /// True when the card is at a right corner. The LED is then on the left edge, which stays on
    /// the screen when the card is tucked.
    led_on_left: bool,
}

/// Paint an activity card: the LED strip at the edge that stays on the screen, the live image, and
/// the name, the agent and the status.
fn paint_activity_card(ui: &mut egui::Ui, card: &ActivityCard) {
    let rect = ui.max_rect();
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, CARD);

    let height = rect.height();
    let image_width = height * 1.5;
    let (strip, image, text) = if card.led_on_left {
        let strip = Rect::from_min_size(rect.min, vec2(LED_STRIP, height));
        let image = Rect::from_min_size(pos2(strip.right(), rect.top()), vec2(image_width, height));
        (strip, image, Rect::from_min_max(pos2(image.right(), rect.top()), rect.max))
    } else {
        let strip = Rect::from_min_max(pos2(rect.right() - LED_STRIP, rect.top()), rect.max);
        let image = Rect::from_min_size(pos2(strip.left() - image_width, rect.top()), vec2(image_width, height));
        (strip, image, Rect::from_min_max(rect.min, pos2(image.left(), rect.bottom())))
    };

    // The LED blinks after each new connection, attach and screencast frame. It is steady while
    // the instance is active, and hollow while it is idle.
    let active = card.activity.is_some_and(|activity| activity.active(card.idle_after));
    let flash = card.activity.and_then(|activity| activity.last).max(card.last_frame).map(|time| time.elapsed()).filter(|time| *time < FLASH_TIME);
    let center = strip.center();
    match flash {
        Some(time) => {
            let on = (time.as_millis() / FLASH_STEP.as_millis()).is_multiple_of(2);
            if on {
                painter.circle_filled(center, 9.0, LIME.gamma_multiply(0.18));
                painter.circle_filled(center, 4.0, LIME);
            } else {
                painter.circle_stroke(center, 4.0, style::hairline(ui, LIME));
            }
            ui.ctx().request_repaint_after(FLASH_STEP / 2);
        }
        None if active => {
            painter.circle_filled(center, 4.0, LIME.gamma_multiply(0.7));
        }
        None => {
            painter.circle_stroke(center, 4.0, style::hairline(ui, MUTED));
        }
    }
    let line = style::hairline(ui, LINE);
    painter.vline(if card.led_on_left { strip.right() } else { strip.left() }, rect.y_range(), line);

    painter.rect_filled(image, 0.0, EMPTY);
    match &card.texture {
        Some(texture) => paint_texture(painter, image, texture),
        None => {
            painter.text(image.center(), Align2::CENTER_CENTER, "CONNECTING", style::mono(9.0), MUTED);
        }
    }
    painter.vline(if card.led_on_left { image.right() } else { image.left() }, rect.y_range(), line);

    let text = text.shrink2(vec2(10.0, 8.0));
    let name = style::single_line(painter, card.name, style::sans(14.0), BRIGHT, text.width());
    let agent_top = text.top() + name.size().y + 2.0;
    painter.galley(text.left_top(), name, BRIGHT);
    let agent = style::single_line(painter, &agent_text(card.activity), style::mono(10.0), SECONDARY, text.width());
    painter.galley(pos2(text.left(), agent_top), agent, SECONDARY);
    let (status, color) = if active { ("ACTIVE", LIME) } else { ("IDLE", MUTED) };
    let status = style::caption(painter, status, 9.0, color);
    painter.galley(pos2(text.left(), text.bottom() - status.size().y), status, color);

    painter.rect_stroke(rect, 0.0, style::hairline(ui, LINE_HOVER), StrokeKind::Inside);
}

/// Paint the CPU as a row of vertical lines from the left edge of `rect`. Each line is 10% of one
/// core. The lines above one core are orange.
fn paint_cpu_bar(ui: &egui::Ui, painter: &egui::Painter, rect: Rect, cpu_percent: f32) {
    const STEP: f32 = 3.0;
    let lit = (cpu_percent / CPU_PER_LINE).ceil() as usize;
    let one_core = (100.0 / CPU_PER_LINE) as usize;
    // Each line is two physical pixels wide.
    let width = 2.0 / ui.ctx().pixels_per_point();
    for line in 0..CPU_BAR_LINES {
        let color = match line {
            line if line >= lit => LINE,
            line if line >= one_core => ORANGE,
            _ => TEXT,
        };
        let x = rect.left() + line as f32 * STEP + width / 2.0;
        painter.vline(x, rect.y_range(), egui::Stroke::new(width, color));
    }
}

/// The tooltip of a card: the exact CPU, and the URL and the title of each page.
fn card_tooltip_ui(ui: &mut egui::Ui, row: &Row) {
    let uptime = format_uptime(row.instance.uptime).to_uppercase();
    ui.label(egui::RichText::new(format!("CPU {:.0}% · UPTIME {uptime}", row.instance.cpu_percent)).font(style::mono(11.0)));
    if let Ok(pages) = &row.pages {
        for page in pages {
            ui.label(egui::RichText::new(&page.title).font(style::sans(13.0)).color(BRIGHT));
            ui.label(egui::RichText::new(&page.url).font(style::mono(11.0)).color(SECONDARY));
        }
    }
}

/// The text that an image box shows while it has no frame.
fn row_reason(row: &Row, stream: Option<&Stream>) -> String {
    match (&row.instance.port, &row.pages) {
        (None, _) => "NO CDP PORT".to_owned(),
        (_, Err(_)) => "NO ANSWER".to_owned(),
        (_, Ok(pages)) if pages.is_empty() => "NO PAGE".to_owned(),
        _ => stream.and_then(|stream| stream.shared.lock().unwrap().error.clone()).unwrap_or_else(|| "CONNECTING".to_owned()),
    }
}

/// Paint the last frame of the stream in `rect`, or `reason` when no frame exists.
fn paint_frame(painter: &egui::Painter, rect: Rect, stream: Option<&Stream>, reason: &str) {
    painter.rect_filled(rect, 0.0, EMPTY);
    let shared = stream.map(|stream| stream.shared.lock().unwrap());
    match shared.as_ref().and_then(|shared| shared.texture.as_ref()) {
        Some(texture) => paint_texture(painter, rect, texture),
        None => {
            painter.text(rect.center(), Align2::CENTER_CENTER, reason, style::mono(10.0), MUTED);
        }
    }
}

/// Paint the texture in the center of `rect`, with the aspect of the texture.
fn paint_texture(painter: &egui::Painter, rect: Rect, texture: &TextureHandle) {
    let image_size = texture.resolution_vec2();
    let scale = (rect.width() / image_size.x).min(rect.height() / image_size.y);
    let image_rect = Rect::from_center_size(rect.center(), image_size * scale);
    painter.image(texture.id(), image_rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
}

fn window_viewport_id(pid: u32) -> ViewportId {
    ViewportId::from_hash_of(("instance window", pid))
}

/// The window of one instance.
struct InstanceWindow {
    /// The instance name, which is the key of the saved rect.
    name: String,
    /// The saved rect when the window opened. The builder of the window uses this value on each
    /// frame, so that egui does not move the window while the user moves it.
    initial: Option<WindowRect>,
    state: Arc<Mutex<WindowState>>,
}

/// The data that the window gives to the app.
#[derive(Default)]
struct WindowState {
    rect: Option<WindowRect>,
    close_requested: bool,
}

/// A screencast thread for one page, and the texture of its last frame.
struct Stream {
    ws_url: String,
    /// True when the frames are for a window, false when they are for a thumbnail.
    large: bool,
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<StreamShared>>,
}

/// The data that the screencast thread gives to the UI.
#[derive(Default)]
struct StreamShared {
    /// The texture of the last frame. The screencast thread uploads each frame.
    texture: Option<TextureHandle>,
    /// The reason that the screencast ended.
    error: Option<String>,
    /// The time of the last frame.
    last_frame: Option<Instant>,
}

/// The values that a screencast thread needs to repaint the UI.
struct StreamContext {
    ctx: egui::Context,
    /// The viewport of the window of the instance.
    window: ViewportId,
    /// The viewport of the activity card of the instance.
    card: ViewportId,
    /// True while the dropdown shows.
    root: Arc<AtomicBool>,
    activity: ActivityLog,
    /// The CDP port of the instance.
    port: u16,
}

impl StreamContext {
    fn repaint(&self, large: bool) {
        if large {
            self.ctx.request_repaint_of(self.window);
        }
        // egui ignores the request when the card does not exist.
        self.ctx.request_repaint_of(self.card);
        if self.root.load(Ordering::Relaxed) {
            self.ctx.request_repaint_of(ViewportId::ROOT);
        }
    }
}

impl Stream {
    fn start(context: StreamContext, ws_url: &str, large: bool) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let shared: Arc<Mutex<StreamShared>> = Arc::default();
        let (thread_stop, thread_shared, thread_url) = (stop.clone(), shared.clone(), ws_url.to_owned());
        let spawned = std::thread::Builder::new().name("screencast".to_owned()).spawn(move || {
            let size = if large { WINDOW_FRAME } else { THUMBNAIL_FRAME };
            // The attach of this connection is not a use by another program.
            context.activity.own_connect(context.port);
            let result = cdp::screencast(&thread_url, size, &thread_stop, |image| {
                {
                    let mut shared = thread_shared.lock().unwrap();
                    shared.last_frame = Some(Instant::now());
                    match &mut shared.texture {
                        Some(texture) => texture.set(image, TextureOptions::LINEAR),
                        None => shared.texture = Some(context.ctx.load_texture(format!("screencast {thread_url}"), image, TextureOptions::LINEAR)),
                    }
                }
                context.repaint(large);
            });
            if let Err(error) = result {
                eprintln!("The screencast of {thread_url} ended: {error}");
                thread_shared.lock().unwrap().error = Some(error);
                context.repaint(large);
            }
        });
        if let Err(error) = spawned {
            eprintln!("Could not start the screencast thread: {error}");
        }
        Self { ws_url: ws_url.to_owned(), large, stop, shared }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
