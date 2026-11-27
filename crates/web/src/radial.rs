//! Radial build menu (HTML). Opens around the cursor with Space; pick a tool by clicking it,
//! or hold Space, point at a tool and release. Choosing a tool taps its number key, so the
//! game sees exactly what a keyboard user would do.

use vs_game::hud::ToolView;
use wasm_bindgen::JsCast;
use web_sys::{Document, HtmlElement};

const RADIUS: f32 = 150.0;
/// Pointer this close to the centre selects nothing.
const DEAD_ZONE: f32 = 36.0;
/// Releasing Space after holding at least this long picks the pointed-at tool.
const HOLD_MS: f64 = 220.0;

#[derive(Default)]
pub struct Radial {
    pub open: bool,
    center: (f32, f32),
    opened_at: f64,
    hovered: Option<usize>,
    tools: Vec<ToolView>,
}

fn el(doc: &Document, id: &str) -> Option<HtmlElement> {
    doc.get_element_by_id(id)?.dyn_into::<HtmlElement>().ok()
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

impl Radial {
    pub fn open_at(&mut self, doc: &Document, tools: &[ToolView], active: usize, x: f32, y: f32, viewport: (f32, f32), now: f64) {
        let margin = RADIUS + 52.0;
        let cx = x.clamp(margin.min(viewport.0 * 0.5), (viewport.0 - margin).max(viewport.0 * 0.5));
        let cy = y.clamp(margin.min(viewport.1 * 0.5), (viewport.1 - margin).max(viewport.1 * 0.5));
        self.open = true;
        self.center = (cx, cy);
        self.opened_at = now;
        self.hovered = None;
        self.tools = tools.to_vec();

        let n = tools.len().max(1) as f32;
        let mut html = String::new();
        for (i, t) in tools.iter().enumerate() {
            let a = (-90.0 + i as f32 * 360.0 / n).to_radians();
            let (px, py) = (cx + a.cos() * RADIUS, cy + a.sin() * RADIUS);
            let mut class = String::from("radial-item");
            if !t.available {
                class.push_str(" unavailable");
            }
            if i == active {
                class.push_str(" active");
            }
            let key = t.hotkey.map_or(String::new(), |k| format!("<kbd>{k}</kbd>"));
            html.push_str(&format!(
                r#"<div class="{class}" data-index="{i}" style="left:{px}px;top:{py}px"><span class="icon">{}</span><span class="label">{}</span>{key}</div>"#,
                t.icon,
                escape(t.name),
            ));
        }
        if let Some(ring) = el(doc, "radial-ring") {
            ring.set_inner_html(&html);
        }
        if let Some(c) = el(doc, "radial-center") {
            let _ = c.style().set_property("left", &format!("{cx}px"));
            let _ = c.style().set_property("top", &format!("{cy}px"));
        }
        self.show_info(doc, None);
        if let Some(r) = el(doc, "radial") {
            let _ = r.style().set_property("display", "block");
        }
    }

    pub fn close(&mut self, doc: &Document) {
        self.open = false;
        self.hovered = None;
        if let Some(r) = el(doc, "radial") {
            let _ = r.style().set_property("display", "none");
        }
    }

    /// Update which item the pointer at (x, y) points at.
    pub fn point(&mut self, doc: &Document, x: f32, y: f32) {
        if !self.open || self.tools.is_empty() {
            return;
        }
        let (dx, dy) = (x - self.center.0, y - self.center.1);
        let dist = (dx * dx + dy * dy).sqrt();
        let hovered = if !(DEAD_ZONE..=RADIUS + 60.0).contains(&dist) {
            // Centre, or well outside the ring: points at nothing (a click just closes).
            None
        } else {
            let n = self.tools.len() as f32;
            let step = 360.0 / n;
            let deg = dy.atan2(dx).to_degrees() + 90.0;
            Some(((deg / step).round().rem_euclid(n)) as usize)
        };
        if hovered == self.hovered {
            return;
        }
        self.hovered = hovered;
        if let Ok(items) = doc.query_selector_all("#radial-ring .radial-item") {
            for i in 0..items.length() {
                if let Some(e) = items.item(i).and_then(|n| n.dyn_into::<HtmlElement>().ok()) {
                    let _ = e.class_list().toggle_with_force("hover", Some(i as usize) == hovered);
                }
            }
        }
        self.show_info(doc, hovered);
    }

    fn show_info(&self, doc: &Document, i: Option<usize>) {
        let (name, detail) = match i.and_then(|i| self.tools.get(i)) {
            Some(t) => (t.name.to_string(), if t.available { t.detail.clone() } else { format!("{} (can't afford)", t.detail) }),
            None => ("Build".to_string(), "Point at a tool".to_string()),
        };
        if let Some(e) = el(doc, "radial-name") {
            e.set_text_content(Some(&name));
        }
        if let Some(e) = el(doc, "radial-detail") {
            e.set_text_content(Some(&detail));
        }
    }

    /// Tool index of the item under the pointer.
    pub fn hovered_tool(&self) -> Option<u8> {
        self.hovered.and_then(|i| self.tools.get(i)).map(|t| t.index)
    }

    /// Releasing the open key after a hold picks the pointed-at item.
    pub fn held_long_enough(&self, now: f64) -> bool {
        now - self.opened_at >= HOLD_MS
    }
}
