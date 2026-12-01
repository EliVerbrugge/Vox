use std::collections::HashSet;

use bevy_ecs::prelude::*;
use glam::Vec2;

/// Platform-neutral key names. The platform layer (e.g. `web`) maps its events onto these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// A letter key, always uppercase (`'W'`, `'Q'`, …).
    Char(char),
    Digit(u8),
    Space,
    Shift,
    Ctrl,
    Escape,
    Enter,
    Up,
    Down,
    /// A UI-generated action without a physical key (e.g. "pick tool #n" from a menu).
    Ui(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// Input state for the current frame, written by the platform layer.
///
/// "Pressed"/"released" sets are edge-triggered and cleared at the end of every frame. Read them
/// in the `frame` schedule (fixed ticks may run zero times in a frame). Gameplay reacts to input
/// by queueing commands, never by mutating simulation state directly.
#[derive(Resource, Debug, Default)]
pub struct Input {
    keys_down: HashSet<Key>,
    keys_pressed: HashSet<Key>,
    buttons_down: HashSet<MouseButton>,
    buttons_pressed: HashSet<MouseButton>,
    buttons_released: HashSet<MouseButton>,
    /// Mouse movement since last frame, in CSS pixels.
    pub mouse_delta: Vec2,
    /// Cursor position in CSS pixels from the top-left of the viewport.
    pub cursor: Vec2,
    /// Viewport size in CSS pixels.
    pub viewport: Vec2,
    /// Wheel movement since last frame; positive = scroll down / zoom out.
    pub scroll: f32,
    /// True while the cursor is over UI that should swallow world clicks.
    pub over_ui: bool,
    /// Touch: how far two fingers moved together this frame (CSS pixels): pans the camera.
    pub touch_pan: Vec2,
    /// Touch: the change in the distance between two fingers this frame, as a natural log of
    /// the ratio (positive: spreading, zoom in).
    pub pinch: f32,
    /// Touch: how far two fingers turned about each other this frame, in radians (clockwise on
    /// screen is positive).
    pub twist: f32,
}

impl Input {
    pub fn key_down(&self, k: Key) -> bool {
        self.keys_down.contains(&k)
    }
    pub fn key_pressed(&self, k: Key) -> bool {
        self.keys_pressed.contains(&k)
    }
    pub fn button_down(&self, b: MouseButton) -> bool {
        self.buttons_down.contains(&b)
    }
    pub fn button_pressed(&self, b: MouseButton) -> bool {
        self.buttons_pressed.contains(&b)
    }
    pub fn button_released(&self, b: MouseButton) -> bool {
        self.buttons_released.contains(&b)
    }

    /// Cursor in normalized device coordinates (x right, y up, both -1..1).
    pub fn cursor_ndc(&self) -> Vec2 {
        let v = self.viewport.max(Vec2::ONE);
        Vec2::new(self.cursor.x / v.x * 2.0 - 1.0, 1.0 - self.cursor.y / v.y * 2.0)
    }

    /// A key went down. Always counts as a press, even if we think it was already down: a
    /// key-up can get lost (focus change, sleep), and a stuck key must not swallow new presses.
    /// The platform layer filters out auto-repeat.
    pub fn press_key(&mut self, k: Key) {
        self.keys_down.insert(k);
        self.keys_pressed.insert(k);
    }
    pub fn release_key(&mut self, k: Key) {
        self.keys_down.remove(&k);
    }
    /// A one-frame press, e.g. from a UI button.
    pub fn tap_key(&mut self, k: Key) {
        self.keys_pressed.insert(k);
    }
    /// A button went down. Like [`Input::press_key`], always counts (a mouse-up outside the
    /// window can get lost).
    pub fn press_button(&mut self, b: MouseButton) {
        self.buttons_down.insert(b);
        self.buttons_pressed.insert(b);
    }
    pub fn release_button(&mut self, b: MouseButton) {
        if self.buttons_down.remove(&b) {
            self.buttons_released.insert(b);
        }
    }
    pub fn release_all(&mut self) {
        self.keys_down.clear();
        for b in self.buttons_down.drain() {
            self.buttons_released.insert(b);
        }
    }

    pub(crate) fn end_frame(&mut self) {
        self.keys_pressed.clear();
        self.buttons_pressed.clear();
        self.buttons_released.clear();
        self.mouse_delta = Vec2::ZERO;
        self.scroll = 0.0;
        self.touch_pan = Vec2::ZERO;
        self.pinch = 0.0;
        self.twist = 0.0;
    }
}
