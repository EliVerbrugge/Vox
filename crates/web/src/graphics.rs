//! Graphics settings: how much the page asks of the GPU. Kept per device (local storage);
//! presentation only, so they never touch the simulation.

use vs_render::Quality;
use wasm_bindgen::JsCast;

const KEY: &str = "voxel-siege.graphics";

/// Device pixels per CSS pixel never go above this (a 3x phone screen at 3x costs nine times
/// the pixels of 1x for little to see).
const MAX_PIXEL_RATIO: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Graphics {
    /// Rendered pixels as a percentage of the screen's (up to [`MAX_PIXEL_RATIO`]).
    pub resolution: u32,
    /// Shadow map edge in texels; 0 is no sun shadows.
    pub shadows: u32,
    /// Point lights (torches, lamps) shaded at once.
    pub lights: u32,
    /// Frames per second at most; 0 is as many as the screen shows.
    pub fps: u32,
    /// 1: simple shading (no surface patterns, waves or colour variation), for computers
    /// without a graphics card; 0: full.
    pub shading: u32,
    /// 1: fine textures (grain, blades, cracks up close), for the highest setting; 0: standard.
    pub textures: u32,
}

impl Default for Graphics {
    fn default() -> Self {
        // Phones and tablets start a step down: small hot GPUs behind dense screens.
        if touch_device() { Self::MEDIUM } else { Self::HIGH }
    }
}

impl Graphics {
    /// For computers without a graphics card (drawn by the CPU) and weak GPUs: no frame cap, so
    /// a fast screen gets every frame it can.
    pub const LOW: Self = Self { resolution: 50, shadows: 0, lights: 8, fps: 0, shading: 1, textures: 0 };
    pub const MEDIUM: Self = Self { resolution: 75, shadows: 1024, lights: 16, fps: 60, shading: 0, textures: 0 };
    pub const HIGH: Self = Self { resolution: 100, shadows: 2048, lights: 48, fps: 0, shading: 0, textures: 1 };

    pub fn preset(name: &str) -> Option<Self> {
        match name {
            "low" => Some(Self::LOW),
            "medium" => Some(Self::MEDIUM),
            "high" => Some(Self::HIGH),
            _ => None,
        }
    }

    /// Which preset these are, if any.
    pub fn preset_name(&self) -> Option<&'static str> {
        [("low", Self::LOW), ("medium", Self::MEDIUM), ("high", Self::HIGH)].into_iter().find(|(_, p)| p == self).map(|(n, _)| n)
    }

    /// Saved on this device (not yet: the defaults).
    pub fn saved() -> bool {
        storage().and_then(|s| s.get_item(KEY).ok().flatten()).is_some()
    }

    /// Is `backend` (the renderer's adapter, see `Renderer::backend`) drawn by the CPU, with no
    /// graphics card? Those start on Low.
    pub fn software(backend: &str) -> bool {
        let b = backend.to_ascii_lowercase();
        ["swiftshader", "llvmpipe", "softpipe", "software", "microsoft basic render"].iter().any(|s| b.contains(s))
    }

    pub fn load() -> Self {
        let mut g = Self::default();
        let saved: Option<serde_json::Value> = storage().and_then(|s| s.get_item(KEY).ok().flatten()).and_then(|raw| serde_json::from_str(&raw).ok());
        if let Some(v) = saved {
            // (Saved before there were fine textures: they come with High only.)
            g.textures = 1;
            for field in ["resolution", "shadows", "lights", "fps", "shading", "textures"] {
                if let Some(n) = v[field].as_u64() {
                    g.set(field, n as u32);
                }
            }
            if v["textures"].is_null() && g != Self::HIGH {
                g.textures = 0;
            }
        }
        g
    }

    pub fn store(&self) {
        if let Some(s) = storage() {
            let raw = serde_json::json!({ "resolution": self.resolution, "shadows": self.shadows, "lights": self.lights, "fps": self.fps, "shading": self.shading, "textures": self.textures });
            let _ = s.set_item(KEY, &raw.to_string());
        }
    }

    fn sanitized(self) -> Self {
        Self {
            resolution: self.resolution.clamp(25, 100),
            shadows: if self.shadows == 0 { 0 } else { self.shadows.clamp(512, 4096).next_power_of_two() },
            lights: self.lights.min(vs_render::MAX_LIGHTS as u32),
            fps: if self.fps == 0 { 0 } else { self.fps.clamp(15, 240) },
            shading: self.shading.min(1),
            textures: self.textures.min(1),
        }
    }

    /// Set one setting by name (from the dialog's `data-gfx` fields).
    pub fn set(&mut self, field: &str, value: u32) {
        match field {
            "resolution" => self.resolution = value,
            "shadows" => self.shadows = value,
            "lights" => self.lights = value,
            "fps" => self.fps = value,
            "shading" => self.shading = value,
            "textures" => self.textures = value,
            _ => return,
        }
        *self = self.sanitized();
    }

    pub fn quality(&self) -> Quality {
        Quality { shadow_size: self.shadows, max_lights: self.lights as usize, simple: self.shading == 1, fine_textures: self.textures == 1 }
    }

    /// Device pixels per CSS pixel to render at.
    pub fn pixel_ratio(&self) -> f64 {
        let dpr = web_sys::window().map_or(1.0, |w| w.device_pixel_ratio()).min(MAX_PIXEL_RATIO);
        (dpr * self.resolution as f64 / 100.0).max(0.25)
    }

    /// Whether a frame due at `now` should be drawn, given the last one drew at `last` (ms).
    pub fn frame_due(&self, now: f64, last: f64) -> bool {
        // (A little slack, so a 60 cap on a 60 Hz screen never skips a frame for jitter.)
        self.fps == 0 || now - last >= 1000.0 / self.fps as f64 - 3.0
    }

    /// Show these settings in the dialog.
    pub fn show(&self, doc: &web_sys::Document) {
        for (field, value) in [("resolution", self.resolution), ("shadows", self.shadows), ("lights", self.lights), ("fps", self.fps), ("shading", self.shading), ("textures", self.textures)] {
            if let Some(sel) = doc.query_selector(&format!("select[data-gfx=\"{field}\"]")).ok().flatten().and_then(|e| e.dyn_into::<web_sys::HtmlSelectElement>().ok()) {
                sel.set_value(&value.to_string());
            }
        }
        let current = self.preset_name();
        if let Ok(list) = doc.query_selector_all("[data-ui^=\"gfx:\"]") {
            for i in 0..list.length() {
                let Some(b) = list.item(i).and_then(|n| n.dyn_into::<web_sys::Element>().ok()) else { continue };
                let on = b.get_attribute("data-ui").and_then(|a| a.strip_prefix("gfx:").map(str::to_owned)).as_deref() == current;
                let _ = b.class_list().toggle_with_force("active", on);
            }
        }
    }
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

fn touch_device() -> bool {
    web_sys::window().and_then(|w| w.match_media("(pointer: coarse)").ok().flatten()).is_some_and(|m| m.matches())
}
