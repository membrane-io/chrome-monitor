//! The activity cards: one small window near a corner of the screen for each active Chrome.
//!
//! A card moves onto the screen from the side of its corner when its Chrome becomes active. In the
//! `TuckAfterDelay` mode, the card moves back after the tuck delay until only a part of it stays on
//! the screen. The pointer over the card moves it fully onto the screen again. The card moves off
//! the screen when its Chrome becomes idle, and the window closes after that motion.
//!
//! The root viewport calls [`Cards::show`] on each pass. The position of each card is a function of
//! time: the app sends a new `OuterPosition` command on each pass while a card moves. The builder of
//! a card window does not change, because egui turns each change of the builder into a command.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Pos2, Rect, ViewportBuilder, ViewportCommand, ViewportId, pos2, vec2};

use crate::display;
use crate::settings::{CardMode, Settings};

/// The space between two cards, and between a card and the edge of the visible frame.
const GAP: f32 = 10.0;
/// The time of one motion of a card.
const MOTION_TIME: f32 = 0.25;

pub fn card_viewport_id(port: u16) -> ViewportId {
    ViewportId::from_hash_of(("activity card", port))
}

/// The function that paints the content of a card. The app makes a new function on each pass.
pub type PaintCard = Box<dyn Fn(&mut egui::Ui) + Send + Sync>;

/// The data that a card window gives to the app.
#[derive(Default)]
struct CardInput {
    hovered: bool,
    clicked: bool,
}

struct Card {
    /// The time when the card started to show. The order of the cards in the stack is the order
    /// of this time.
    shown_at: Instant,
    /// True after the Chrome became idle. The card moves off the screen and then closes.
    leaving: bool,
    /// The position of the window when it opened. The builder uses this value on each pass.
    initial: Pos2,
    motion: Motion,
    /// The last position that the app sent to the window.
    sent: Option<Pos2>,
    input: Arc<Mutex<CardInput>>,
}

/// A motion from one position to another, with an ease at each end.
#[derive(Clone, Copy)]
struct Motion {
    from: Pos2,
    to: Pos2,
    start: Instant,
}

impl Motion {
    fn at(&self, now: Instant) -> Pos2 {
        let t = (now.duration_since(self.start).as_secs_f32() / MOTION_TIME).min(1.0);
        let eased = t * t * (3.0 - 2.0 * t);
        self.from + (self.to - self.from) * eased
    }

    fn done(&self, now: Instant) -> bool {
        now.duration_since(self.start).as_secs_f32() >= MOTION_TIME
    }
}

/// The three positions of a card in its slot of the stack.
struct Slot {
    shown: Pos2,
    tucked: Pos2,
    hidden: Pos2,
}

#[derive(Default)]
pub struct Cards {
    cards: HashMap<u16, Card>,
}

impl Cards {
    pub fn has(&self, port: u16) -> bool {
        self.cards.contains_key(&port)
    }

    /// True when a card must open for one of `active`. The root viewport must run its ui for that.
    pub fn needs_new(&self, settings: &Settings, active: &[u16]) -> bool {
        settings.cards && active.iter().any(|port| !self.cards.contains_key(port))
    }

    /// The ports of the cards that the user clicked since the last call.
    pub fn take_clicks(&self) -> Vec<u16> {
        self.cards
            .iter()
            .filter(|(_, card)| std::mem::take(&mut card.input.lock().unwrap().clicked))
            .map(|(port, _)| *port)
            .collect()
    }

    /// Open a card for each port in `active`, move each card, and show the card windows.
    /// `paint` gives the paint function of the card of a port.
    pub fn show(&mut self, ctx: &egui::Context, settings: &Settings, active: &[u16], paint: impl Fn(u16) -> PaintCard) {
        let now = Instant::now();
        let Some(frame) = display::active_visible_frame() else { return };
        let size = vec2(settings.card_width, settings.card_height());

        for card in self.cards.values_mut() {
            card.leaving = true;
        }
        if settings.cards {
            let first_slot = slot(settings, frame, size, self.cards.len());
            for &port in active {
                let card = self.cards.entry(port).or_insert_with(|| Card {
                    shown_at: now,
                    leaving: false,
                    initial: first_slot.hidden,
                    motion: Motion { from: first_slot.hidden, to: first_slot.hidden, start: now },
                    sent: None,
                    input: Arc::default(),
                });
                card.leaving = false;
            }
        }

        let mut order: Vec<u16> = self.cards.keys().copied().collect();
        order.sort_by_key(|port| self.cards[port].shown_at);
        let mut next_deadline: Option<Duration> = None;
        let mut moving = false;
        let mut closed = Vec::new();
        for (index, port) in order.into_iter().enumerate() {
            let card = self.cards.get_mut(&port).expect("the order has only known ports");
            let slot = slot(settings, frame, size, index);
            let hovered = card.input.lock().unwrap().hovered;
            let target = if card.leaving {
                slot.hidden
            } else if settings.mode == CardMode::TuckAfterDelay && !hovered {
                let shown_for = now.duration_since(card.shown_at);
                match settings.tuck_delay().checked_sub(shown_for) {
                    Some(left) if !left.is_zero() => {
                        next_deadline = Some(next_deadline.map_or(left, |deadline| deadline.min(left)));
                        slot.shown
                    }
                    _ => slot.tucked,
                }
            } else {
                slot.shown
            };
            if target != card.motion.to {
                card.motion = Motion { from: card.motion.at(now), to: target, start: now };
            }
            if card.leaving && card.motion.done(now) && card.sent == Some(card.motion.to) {
                closed.push(port);
                continue;
            }
            moving |= !card.motion.done(now);
            let position = card.motion.at(now);
            if card.sent != Some(position) {
                ctx.send_viewport_cmd_to(card_viewport_id(port), ViewportCommand::OuterPosition(position));
                card.sent = Some(position);
            }
        }
        for port in closed {
            self.cards.remove(&port);
        }
        if moving {
            ctx.request_repaint();
        } else if let Some(deadline) = next_deadline {
            ctx.request_repaint_after(deadline);
        }

        for (&port, card) in &self.cards {
            let builder = ViewportBuilder::default()
                .with_title("Chrome activity")
                .with_decorations(false)
                .with_resizable(false)
                .with_window_level(egui::WindowLevel::AlwaysOnTop)
                .with_taskbar(false)
                // The card does not take the focus from the app that the user works in.
                .with_active(false)
                .with_position(card.initial)
                .with_inner_size(size);
            let input = card.input.clone();
            let paint = paint(port);
            ctx.show_viewport_deferred(card_viewport_id(port), builder, move |ui, _class| {
                let response = ui.interact(ui.max_rect(), ui.scope_id().with("activity card"), egui::Sense::click());
                let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                {
                    let mut input = input.lock().unwrap();
                    let hovered = response.contains_pointer();
                    if hovered != input.hovered || response.clicked() {
                        input.hovered = hovered;
                        input.clicked |= response.clicked();
                        ui.ctx().request_repaint_of(ViewportId::ROOT);
                    }
                }
                paint(ui);
            });
        }
    }
}

/// The positions of the card at `index` in the stack. The first card is nearest to the corner.
fn slot(settings: &Settings, frame: Rect, size: egui::Vec2, index: usize) -> Slot {
    let offset = index as f32 * (size.y + GAP);
    let y = if settings.corner.is_bottom() { frame.bottom() - GAP - size.y - offset } else { frame.top() + GAP + offset };
    let tucked_width = size.x * settings.tuck_visible;
    let (shown, tucked, hidden) = if settings.corner.is_right() {
        (frame.right() - GAP - size.x, frame.right() - tucked_width, frame.right())
    } else {
        (frame.left() + GAP, frame.left() - size.x + tucked_width, frame.left() - size.x)
    };
    Slot { shown: pos2(shown, y), tucked: pos2(tucked, y), hidden: pos2(hidden, y) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Corner;

    #[test]
    fn stacks_the_cards_up_from_the_bottom_right_corner() {
        let settings = Settings { corner: Corner::BottomRight, tuck_visible: 0.25, ..Settings::default() };
        let frame = Rect::from_min_size(pos2(0.0, 25.0), vec2(1000.0, 700.0));
        let size = vec2(300.0, 90.0);
        let second = slot(&settings, frame, size, 1);
        assert_eq!(second.shown, pos2(1000.0 - 10.0 - 300.0, 725.0 - 10.0 - 90.0 - 100.0));
        assert_eq!(second.tucked.x, 1000.0 - 75.0);
        assert_eq!(second.hidden.x, 1000.0);
    }

    #[test]
    fn keeps_the_right_side_of_a_tucked_card_at_a_left_corner() {
        let settings = Settings { corner: Corner::TopLeft, tuck_visible: 0.25, ..Settings::default() };
        let frame = Rect::from_min_size(pos2(0.0, 25.0), vec2(1000.0, 700.0));
        let first = slot(&settings, frame, vec2(300.0, 90.0), 0);
        assert_eq!(first.shown, pos2(10.0, 35.0));
        assert_eq!(first.tucked.x + 300.0, 75.0);
        assert_eq!(first.hidden.x, -300.0);
    }
}
