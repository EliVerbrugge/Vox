//! Radial build menu (HTML). Opens around the cursor with Space (or the right button held); pick an entry by clicking it,
//! or hold Space, point and release. The top level holds everyday tools plus groups
//! (Construction, Shapes, Economy, Defense, Units) that open a sub-ring. Choosing a tool taps its
//! `Key::Ui` code, so the game sees the same input as a keyboard user.

use crate::{escape, icons};
use vs_game::hud::ToolView;
use wasm_bindgen::JsCast;
use web_sys::{Document, HtmlElement};

/// The ring's radius with few entries; more push it out, so they never crowd each other.
const RADIUS: f32 = 132.0;
/// Room for one entry along the ring.
const SPACING: f32 = 88.0;
/// Pointer this close to the centre selects nothing.
const DEAD_ZONE: f32 = 36.0;
/// Releasing Space after holding at least this long picks the pointed-at entry.
const HOLD_MS: f64 = 220.0;

/// Groups that get their own sub-ring, with their icon. Other groups sit on the top level.
const GROUPS: [(&str, &str); 5] = [("Construction", "construction"), ("Shapes", "shapes"), ("Economy", "economy"), ("Defense", "defense"), ("Units", "units")];

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Tap `Key::Ui(code)`.
    Pick(u8),
    Open(&'static str),
    Back,
}

#[derive(Debug, Clone)]
struct Item {
    icon: String,
    name: String,
    detail: String,
    hotkey: Option<u8>,
    available: bool,
    active: bool,
    action: Action,
}

#[derive(Default)]
pub struct Radial {
    pub open: bool,
    /// Where it was opened, and where it's drawn (far enough in that the whole ring shows).
    asked: (f32, f32),
    center: (f32, f32),
    viewport: (f32, f32),
    radius: f32,
    opened_at: f64,
    hovered: Option<usize>,
    items: Vec<Item>,
    tools: Vec<ToolView>,
    active: usize,
    group: Option<&'static str>,
}

fn el(doc: &Document, id: &str) -> Option<HtmlElement> {
    doc.get_element_by_id(id)?.dyn_into::<HtmlElement>().ok()
}

impl Radial {
    pub fn open_at(&mut self, doc: &Document, tools: &[ToolView], active: usize, x: f32, y: f32, viewport: (f32, f32), now: f64) {
        self.open = true;
        self.asked = (x, y);
        self.viewport = viewport;
        self.opened_at = now;
        self.tools = tools.to_vec();
        self.active = active;
        self.show_group(doc, None);
        if let Some(r) = el(doc, "radial") {
            let _ = r.style().set_property("display", "block");
        }
    }

    /// Tools changed while the menu is open (goods arrived, so something became affordable):
    /// redraw the ring with the new state, keeping the group and the hovered entry.
    pub fn refresh(&mut self, doc: &Document, tools: &[ToolView]) {
        if !self.open || self.tools.as_slice() == tools {
            return;
        }
        self.tools = tools.to_vec();
        let hovered = self.hovered;
        self.show_group(doc, self.group);
        // (Redrawing cleared the hover: point at the same entry again.)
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

    /// Switch the ring to the top level (`None`) or a group's entries.
    pub fn show_group(&mut self, doc: &Document, group: Option<&'static str>) {
        self.group = group;
        self.hovered = None;
        let tool_item = |t: &ToolView| Item {
            icon: t.icon.to_string(),
            name: t.name.to_string(),
            detail: if t.available { t.detail.clone() } else { format!("{} (can't afford)", t.detail) },
            hotkey: t.hotkey,
            available: t.available,
            active: t.index as usize == self.active,
            action: Action::Pick(t.index),
        };
        self.items = match group {
            None => {
                let mut items: Vec<Item> =
                    self.tools.iter().filter(|t| !GROUPS.iter().any(|(g, _)| *g == t.group)).map(tool_item).collect();
                for (g, icon) in GROUPS {
                    let members: Vec<&ToolView> = self.tools.iter().filter(|t| t.group == g).collect();
                    if members.is_empty() {
                        continue;
                    }
                    items.push(Item {
                        icon: icon.to_string(),
                        name: g.to_string(),
                        detail: members.iter().map(|t| t.name).collect::<Vec<_>>().join(", "),
                        hotkey: None,
                        available: true,
                        active: members.iter().any(|t| t.index as usize == self.active),
                        action: Action::Open(g),
                    });
                }
                items
            }
            Some(g) => {
                let mut items = vec![Item {
                    icon: "back".into(),
                    name: "Back".into(),
                    detail: "All tools".into(),
                    hotkey: None,
                    available: true,
                    active: false,
                    action: Action::Back,
                }];
                items.extend(self.tools.iter().filter(|t| t.group == g).map(tool_item));
                items
            }
        };
        self.render(doc);
    }

    fn render(&mut self, doc: &Document) {
        let n = self.items.len().max(1) as f32;
        // As big as its entries need, within what the screen has.
        let (vw, vh) = self.viewport;
        self.radius = (n * SPACING / std::f32::consts::TAU).max(RADIUS).min((vw.min(vh) * 0.5 - 44.0).max(96.0));
        let margin = self.radius + 48.0;
        let keep_in = |v: f32, size: f32| v.clamp(margin.min(size * 0.5), (size - margin).max(size * 0.5));
        self.center = (keep_in(self.asked.0, vw), keep_in(self.asked.1, vh));
        let ((cx, cy), radius) = (self.center, self.radius);
        let mut html = format!(r#"<div class="radial-track" style="left:{cx}px;top:{cy}px;width:{0}px;height:{0}px"></div>"#, radius * 2.0);
        for (i, it) in self.items.iter().enumerate() {
            let a = (-90.0 + i as f32 * 360.0 / n).to_radians();
            let (px, py) = (cx + a.cos() * radius, cy + a.sin() * radius);
            let mut class = String::from("radial-item");
            if !it.available {
                class.push_str(" unavailable");
            }
            if it.active {
                class.push_str(" active");
            }
            if matches!(it.action, Action::Open(_) | Action::Back) {
                class.push_str(" group");
            }
            let key = it.hotkey.map_or(String::new(), |k| format!("<kbd>{k}</kbd>"));
            html.push_str(&format!(
                r#"<div class="{class}" style="left:{px}px;top:{py}px"><span class="icon">{}</span><span class="label">{}</span>{key}</div>"#,
                icons::icon(&it.icon),
                escape(&it.name),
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
    }

    pub fn close(&mut self, doc: &Document) {
        self.open = false;
        self.hovered = None;
        self.group = None;
        if let Some(r) = el(doc, "radial") {
            let _ = r.style().set_property("display", "none");
        }
    }

    /// Update which entry the pointer at (x, y) points at.
    pub fn point(&mut self, doc: &Document, x: f32, y: f32) {
        if !self.open || self.items.is_empty() {
            return;
        }
        let (dx, dy) = (x - self.center.0, y - self.center.1);
        let dist = (dx * dx + dy * dy).sqrt();
        let hovered = if !(DEAD_ZONE..=self.radius + 60.0).contains(&dist) {
            // Centre, or well outside the ring: points at nothing (a click just closes).
            None
        } else {
            let n = self.items.len() as f32;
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
        let (name, detail) = match i.and_then(|i| self.items.get(i)) {
            Some(it) => (it.name.clone(), it.detail.clone()),
            None => (self.group.unwrap_or("Build").to_string(), "Point at an entry".to_string()),
        };
        if let Some(e) = el(doc, "radial-name") {
            e.set_text_content(Some(&name));
        }
        if let Some(e) = el(doc, "radial-detail") {
            e.set_inner_html(&icons::rich(&detail));
        }
    }

    /// What the entry under the pointer does.
    pub fn hovered_action(&self) -> Option<Action> {
        self.hovered.and_then(|i| self.items.get(i)).map(|it| it.action.clone())
    }

    /// Releasing the open key after a hold picks the pointed-at entry.
    pub fn held_long_enough(&self, now: f64) -> bool {
        now - self.opened_at >= HOLD_MS
    }
}
