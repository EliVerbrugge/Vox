use std::collections::HashSet;

use bevy_ecs::prelude::*;
use glam::Vec2;

/// Platform-neutral key names. The platform layer (e.g. `web`) maps its events onto these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    W,
    A,
    S,
    D,
    Space,
    Shift,
    Digit(u8),
    Other(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// Input state for the current frame, written by the platform layer.
///
/// "Pressed" sets are edge-triggered and cleared at the end of every frame; because fixed ticks
/// may run zero times in a frame, gameplay that acts on presses should read them in the
/// `frame` schedule or latch them.
#[derive(Resource, Debug, Default)]
pub struct Input {
    keys_down: HashSet<Key>,
    keys_pressed: HashSet<Key>,
    buttons_down: HashSet<MouseButton>,
    buttons_pressed: HashSet<MouseButton>,
    pub mouse_delta: Vec2,
    pub pointer_locked: bool,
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

    pub fn press_key(&mut self, k: Key) {
        if self.keys_down.insert(k) {
            self.keys_pressed.insert(k);
        }
    }
    pub fn release_key(&mut self, k: Key) {
        self.keys_down.remove(&k);
    }
    pub fn press_button(&mut self, b: MouseButton) {
        if self.buttons_down.insert(b) {
            self.buttons_pressed.insert(b);
        }
    }
    pub fn release_button(&mut self, b: MouseButton) {
        self.buttons_down.remove(&b);
    }
    pub fn release_all(&mut self) {
        self.keys_down.clear();
        self.buttons_down.clear();
    }

    pub(crate) fn end_frame(&mut self) {
        self.keys_pressed.clear();
        self.buttons_pressed.clear();
        self.mouse_delta = Vec2::ZERO;
    }
}
