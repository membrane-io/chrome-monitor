//! The dark style: flat surfaces, hairlines, and one accent color for an instance in use.

use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Galley, Painter, Response, Sense, Stroke, StrokeKind, Ui, vec2};

/// The fill of the windows.
pub const BACKGROUND: Color32 = Color32::from_rgb(0x0A, 0x0A, 0x0B);
/// The fill of a card.
pub const CARD: Color32 = Color32::from_rgb(0x12, 0x12, 0x14);
/// The fill of an image box that has no frame.
pub const EMPTY: Color32 = Color32::from_rgb(0x1B, 0x1B, 0x1F);
pub const LINE: Color32 = Color32::from_rgb(0x2A, 0x2A, 0x2F);
/// The line of a hovered card or button.
pub const LINE_HOVER: Color32 = Color32::from_rgb(0x4A, 0x4A, 0x52);
pub const TEXT: Color32 = Color32::from_rgb(0xE6, 0xE6, 0xE8);
pub const BRIGHT: Color32 = Color32::from_rgb(0xF2, 0xF2, 0xF4);
pub const SECONDARY: Color32 = Color32::from_rgb(0x9A, 0x9A, 0xA2);
pub const MUTED: Color32 = Color32::from_rgb(0x6E, 0x6E, 0x75);
/// The color of an instance in use.
pub const LIME: Color32 = Color32::from_rgb(0xC8, 0xFF, 0x3C);
/// The color of the CPU above one core.
pub const ORANGE: Color32 = Color32::from_rgb(0xFF, 0x8A, 0x3D);

/// The extra space between the letters of a caption.
const CAPTION_LETTER_SPACING: f32 = 1.5;

pub fn sans(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// A line that is one physical pixel wide.
pub fn hairline(ui: &Ui, color: Color32) -> Stroke {
    Stroke::new(1.0 / ui.ctx().pixels_per_point(), color)
}

/// Karla for the names, and JetBrains Mono NL for the values. Both fonts use the SIL Open Font
/// License (see `fonts/`).
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let files: [(&str, &'static [u8]); 2] = [
        ("karla", include_bytes!("../fonts/Karla-Regular.ttf")),
        ("jetbrains-mono", include_bytes!("../fonts/JetBrainsMonoNL-Regular.ttf")),
    ];
    for (name, bytes) in files {
        fonts.font_data.insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }
    fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "karla".to_owned());
    fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "jetbrains-mono".to_owned());
    ctx.set_fonts(fonts);
}

pub fn install_visuals(ctx: &egui::Context) {
    ctx.set_visuals(egui::Visuals::dark());
    ctx.all_styles_mut(|style| {
        style.interaction.selectable_labels = false;
        style.visuals.override_text_color = Some(TEXT);
        style.visuals.panel_fill = BACKGROUND;
        style.visuals.window_fill = CARD;
        style.visuals.window_stroke = Stroke::new(1.0, LINE);
        // A selected value and the filled part of a slider are gray, with lime text.
        style.visuals.selection.bg_fill = LINE;
        style.visuals.selection.stroke = Stroke::new(1.0, LIME);
        style.spacing.item_spacing = vec2(6.0, 6.0);
    });
}

/// Lay out `text` on one line. If the text is wider than `max_width`, cut it and end it with "…".
pub fn single_line(painter: &Painter, text: &str, font: FontId, color: Color32, max_width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat::simple(font, color));
    job.wrap = TextWrapping::truncate_at_width(max_width.max(0.0));
    painter.layout_job(job)
}

/// Lay out a small caption in capitals with extra space between the letters.
pub fn caption(painter: &Painter, text: &str, size: f32, color: Color32) -> Arc<Galley> {
    let format = TextFormat { font_id: mono(size), color, extra_letter_spacing: CAPTION_LETTER_SPACING, ..Default::default() };
    painter.layout_job(LayoutJob::single_section(text.to_owned(), format))
}

/// A text button with a hairline border. The border and the text become brighter on hover.
pub fn button(ui: &mut Ui, text: &str) -> Response {
    let galley = caption(ui.painter(), text, 10.0, TEXT);
    let padding = vec2(10.0, 5.0);
    let (rect, response) = ui.allocate_exact_size(galley.size() + padding * 2.0, Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let line = if response.hovered() { SECONDARY } else { LINE_HOVER };
    ui.painter().rect_stroke(rect, 0.0, hairline(ui, line), StrokeKind::Inside);
    ui.painter().galley(rect.min + padding, galley, TEXT);
    response
}
