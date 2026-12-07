//! The settings of the app, kept in `~/Library/Application Support/chrome-monitor/settings.json`.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The path of a file in the settings directory of the app.
pub fn config_file(name: &str) -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support/chrome-monitor").join(name))
}

/// The corner of the screen where the activity cards show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub fn is_right(self) -> bool {
        matches!(self, Corner::TopRight | Corner::BottomRight)
    }

    pub fn is_bottom(self) -> bool {
        matches!(self, Corner::BottomLeft | Corner::BottomRight)
    }
}

/// What an activity card does while its Chrome is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CardMode {
    /// The card stays fully on the screen until the Chrome becomes idle.
    StayUntilIdle,
    /// The card moves off the screen after `tuck_delay_secs`, until only `tuck_visible` of its
    /// width stays on the screen.
    TuckAfterDelay,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Show an activity card while a Chrome is active.
    pub cards: bool,
    /// The width of an activity card, in points.
    pub card_width: f32,
    pub corner: Corner,
    pub mode: CardMode,
    pub tuck_delay_secs: f32,
    /// The part of the width of a tucked card that stays on the screen, from 0 to 1.
    pub tuck_visible: f32,
    /// A Chrome is idle when no client is connected and no new connection came for this time.
    pub idle_after_secs: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            cards: true,
            card_width: 300.0,
            corner: Corner::BottomRight,
            mode: CardMode::TuckAfterDelay,
            tuck_delay_secs: 5.0,
            tuck_visible: 0.25,
            idle_after_secs: 30.0,
        }
    }
}

impl Settings {
    pub const FILE: &str = "settings.json";

    /// Read the file. A missing or bad file gives the default settings.
    pub fn load() -> Self {
        config_file(Self::FILE)
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = config_file(Self::FILE) else { return };
        let result = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, serde_json::to_vec_pretty(self).expect("The settings serialize")));
        if let Err(error) = result {
            eprintln!("Could not save the settings to {}: {error}", path.display());
        }
    }

    pub fn idle_after(&self) -> Duration {
        Duration::from_secs_f32(self.idle_after_secs)
    }

    pub fn tuck_delay(&self) -> Duration {
        Duration::from_secs_f32(self.tuck_delay_secs)
    }

    /// The height of an activity card. The image of the card fills the height with an aspect of
    /// 3:2.
    pub fn card_height(&self) -> f32 {
        (self.card_width * 0.3).round()
    }
}
