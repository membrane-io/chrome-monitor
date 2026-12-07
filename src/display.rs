//! The position of the dropdown window below the menu bar icon, on each display.

use core_graphics::display::CGDisplay;
use egui::{Pos2, Rect, Vec2, pos2, vec2};

/// One display, in the global coordinates of macOS: points, with the origin at the top left
/// corner of the main display.
#[derive(Clone, Copy, Debug)]
pub struct Display {
    pub bounds: Rect,
    /// The number of pixels in one point.
    pub scale: f32,
}

/// Return the active displays.
pub fn displays() -> Vec<Display> {
    let Ok(ids) = CGDisplay::active_displays() else { return Vec::new() };
    ids.into_iter()
        .filter_map(|id| {
            let display = CGDisplay::new(id);
            let mode = display.display_mode()?;
            let bounds = display.bounds();
            let scale = if mode.width() == 0 { 1.0 } else { mode.pixel_width() as f32 / mode.width() as f32 };
            let min = pos2(bounds.origin.x as f32, bounds.origin.y as f32);
            Some(Display { bounds: Rect::from_min_size(min, vec2(bounds.size.width as f32, bounds.size.height as f32)), scale })
        })
        .collect()
}

/// The visible frame of the screen that has the keyboard focus, in the coordinates of
/// [`Display`]. The visible frame does not include the menu bar and the Dock. `None` when the
/// function does not run on the main thread.
pub fn active_visible_frame() -> Option<Rect> {
    use objc2_app_kit::NSScreen;
    let main_thread = objc2::MainThreadMarker::new()?;
    let screen = NSScreen::mainScreen(main_thread)?;
    // AppKit puts the origin at the bottom left corner of the first screen, with y up.
    let first_height = NSScreen::screens(main_thread).firstObject()?.frame().size.height;
    let frame = screen.visibleFrame();
    let top = first_height - (frame.origin.y + frame.size.height);
    Some(Rect::from_min_size(pos2(frame.origin.x as f32, top as f32), vec2(frame.size.width as f32, frame.size.height as f32)))
}

/// The space between the window and the icon, and between the window and the display edge.
const GAP: f32 = 6.0;
/// The menu bar of a display with a camera housing is 37 points high.
const MENU_BAR_MAX_HEIGHT: f32 = 60.0;

/// The top left corner of a window of `size` that is centered below the icon.
///
/// tray-icon gives the icon rect in the pixels of the display that shows the icon. Each display
/// can have a different scale, so the function finds the display that contains the icon at its
/// own scale.
pub fn dropdown_position(icon: tray_icon::Rect, displays: &[Display], size: Vec2) -> Option<Pos2> {
    displays.iter().find_map(|display| {
        let min = pos2(icon.position.x as f32 / display.scale, icon.position.y as f32 / display.scale);
        let icon_size = vec2(icon.size.width as f32, icon.size.height as f32) / display.scale;
        let icon_rect = Rect::from_min_size(min, icon_size);
        // The menu bar is at the top of a display. The check also removes a match at the wrong
        // scale.
        let in_menu_bar = icon_rect.center().y - display.bounds.min.y < MENU_BAR_MAX_HEIGHT;
        if !display.bounds.contains(icon_rect.center()) || !in_menu_bar {
            return None;
        }
        let bounds = display.bounds;
        let left = (icon_rect.center().x - size.x / 2.0).min(bounds.max.x - size.x - GAP).max(bounds.min.x + GAP);
        Some(pos2(left, icon_rect.max.y + GAP))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tray_icon::dpi::{PhysicalPosition, PhysicalSize};

    fn icon(x: f64, y: f64, scale: f64) -> tray_icon::Rect {
        tray_icon::Rect {
            position: PhysicalPosition::new(x * scale, y * scale),
            size: PhysicalSize::new((40.0 * scale) as u32, (24.0 * scale) as u32),
        }
    }

    /// A laptop display at 2x, and an external display at 1x above it.
    fn displays() -> Vec<Display> {
        vec![
            Display { bounds: Rect::from_min_size(pos2(0.0, 0.0), vec2(1512.0, 982.0)), scale: 2.0 },
            Display { bounds: Rect::from_min_size(pos2(-200.0, -1440.0), vec2(2560.0, 1440.0)), scale: 1.0 },
        ]
    }

    #[test]
    fn places_the_window_below_the_icon_on_each_display() {
        let size = vec2(560.0, 640.0);
        assert_eq!(dropdown_position(icon(1000.0, 0.0, 2.0), &displays(), size), Some(pos2(740.0, 30.0)));
        assert_eq!(dropdown_position(icon(1000.0, -1440.0, 1.0), &displays(), size), Some(pos2(740.0, -1410.0)));
    }

    #[test]
    fn keeps_the_window_inside_the_display_of_the_icon() {
        let size = vec2(560.0, 640.0);
        assert_eq!(dropdown_position(icon(1460.0, 0.0, 2.0), &displays(), size), Some(pos2(1512.0 - 560.0 - GAP, 30.0)));
    }
}
