//! The position and the size of the window of each instance, kept in a file between runs.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The outer position and the inner size of a window, in points.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// The window rect of each instance, by the instance name. The name is the last component of the
/// profile path, so a rect applies again after a restart of the same Chrome.
pub struct WindowRects {
    path: Option<PathBuf>,
    rects: HashMap<String, WindowRect>,
}

impl WindowRects {
    /// Read the file. A missing or bad file gives an empty set.
    pub fn load() -> Self {
        let path = crate::settings::config_file("windows.json");
        let rects = path
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self { path, rects }
    }

    pub fn get(&self, name: &str) -> Option<WindowRect> {
        self.rects.get(name).copied()
    }

    /// Record the rect, and write the file when the rect changed.
    pub fn set(&mut self, name: &str, rect: WindowRect) {
        if self.rects.get(name) == Some(&rect) {
            return;
        }
        self.rects.insert(name.to_owned(), rect);
        if let Err(error) = self.write() {
            eprintln!("Could not save the window rects: {error}");
        }
    }

    fn write(&self) -> Result<(), String> {
        let Some(path) = &self.path else { return Err("HOME is not set".to_owned()) };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        }
        let json = serde_json::to_vec_pretty(&self.rects).map_err(|error| error.to_string())?;
        std::fs::write(path, json).map_err(|error| format!("{}: {error}", path.display()))
    }
}
