//! Touch controls on the game canvas.
//!
//! One finger acts like the mouse: a tap clicks, a drag drags (selecting, or marking out an
//! area for the active tool). Holding a finger still for a moment is a right-click (give a
//! command: move here, attack, cancel). Two fingers move the camera: dragging them together
//! pans, pinching zooms and twisting turns the view. The page's own scrolling and zooming are
//! switched off over the canvas (`touch-action: none` in the stylesheet).

use std::cell::RefCell;
use std::rc::Rc;

use vs_core::MouseButton;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::PointerEvent;

use crate::{State, with_input, with_state};

/// A finger held this long without moving is a right-click.
const LONG_PRESS_MS: i32 = 420;
/// A finger moving further than this (CSS pixels) is dragging, not tapping or holding.
const DRAG_PIXELS: f32 = 9.0;

#[derive(Default)]
struct Touches {
    /// Fingers down, in the order they landed: (pointer id, x, y).
    fingers: Vec<(i32, f32, f32)>,
    /// Where the first finger landed, while it may still be a tap or a hold.
    start: Option<(f32, f32)>,
    /// The left button is down (a drag began, or a tap is being delivered).
    left_down: bool,
    /// The long press already fired: lifting the finger does nothing more.
    consumed: bool,
    /// Last centroid, spread and angle of two fingers, to turn into camera movement.
    gesture: Option<(f32, f32, f32, f32)>,
    /// Bumped on every landing, so a stale long-press timer can tell it's out of date.
    generation: u32,
}

fn centroid_spread_angle(f: &[(i32, f32, f32)]) -> (f32, f32, f32, f32) {
    let (a, b) = (f[0], f[1]);
    let (dx, dy) = (b.1 - a.1, b.2 - a.2);
    ((a.1 + b.1) * 0.5, (a.2 + b.2) * 0.5, (dx * dx + dy * dy).sqrt().max(1.0), dy.atan2(dx))
}

pub fn install(canvas: &web_sys::EventTarget, state: Rc<RefCell<State>>) -> Result<(), String> {
    let touches = Rc::new(RefCell::new(Touches::default()));

    let (s, t) = (state.clone(), touches.clone());
    crate::listen(canvas, "pointerdown", move |e: PointerEvent| {
        if e.pointer_type() != "touch" {
            return;
        }
        e.prevent_default(); // no synthesized mouse events: this module does the mapping
        if let Some(target) = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
            let _ = target.set_pointer_capture(e.pointer_id());
        }
        let (x, y) = (e.client_x() as f32, e.client_y() as f32);
        let mut tt = t.borrow_mut();
        tt.fingers.push((e.pointer_id(), x, y));
        tt.generation = tt.generation.wrapping_add(1);
        match tt.fingers.len() {
            1 => {
                tt.start = Some((x, y));
                tt.left_down = false;
                tt.consumed = false;
                with_input(&s, |i| {
                    i.cursor.x = x;
                    i.cursor.y = y;
                });
                // Hold still: a right-click.
                let (gen_at, s2, t2) = (tt.generation, s.clone(), t.clone());
                let fire = Closure::once_into_js(move || {
                    let mut tt = t2.borrow_mut();
                    if tt.generation != gen_at || tt.fingers.len() != 1 || tt.start.is_none() || tt.left_down {
                        return;
                    }
                    let (x, y) = tt.start.unwrap_or((0.0, 0.0));
                    tt.start = None;
                    tt.consumed = true;
                    with_input(&s2, |i| {
                        i.cursor.x = x;
                        i.cursor.y = y;
                        i.press_button(MouseButton::Right);
                    });
                    // (Let go a moment later, so the game sees press and release apart.)
                    let s3 = s2.clone();
                    let rel = Closure::once_into_js(move || with_input(&s3, |i| i.release_button(MouseButton::Right)));
                    if let Some(w) = web_sys::window() {
                        let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(rel.unchecked_ref(), 30);
                    }
                });
                if let Some(w) = web_sys::window() {
                    let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(fire.unchecked_ref(), LONG_PRESS_MS);
                }
            }
            2 => {
                // A second finger: a camera gesture, not a click. Undo a drag in progress
                // without acting on it is not possible, so a drag that began is let go.
                if tt.left_down {
                    tt.left_down = false;
                    with_input(&s, |i| i.release_button(MouseButton::Left));
                }
                tt.start = None;
                tt.consumed = true;
                let g = centroid_spread_angle(&tt.fingers);
                tt.gesture = Some(g);
            }
            _ => {}
        }
    })?;

    let (s, t) = (state.clone(), touches.clone());
    crate::listen(canvas, "pointermove", move |e: PointerEvent| {
        if e.pointer_type() != "touch" {
            return;
        }
        e.prevent_default();
        let (x, y) = (e.client_x() as f32, e.client_y() as f32);
        let mut tt = t.borrow_mut();
        let Some(f) = tt.fingers.iter_mut().find(|f| f.0 == e.pointer_id()) else { return };
        f.1 = x;
        f.2 = y;
        if tt.fingers.len() >= 2 {
            let now = centroid_spread_angle(&tt.fingers);
            if let Some(prev) = tt.gesture {
                let mut turn = now.3 - prev.3;
                // (Across the ±π seam.)
                if turn > std::f32::consts::PI {
                    turn -= std::f32::consts::TAU;
                } else if turn < -std::f32::consts::PI {
                    turn += std::f32::consts::TAU;
                }
                with_input(&s, |i| {
                    i.touch_pan.x += now.0 - prev.0;
                    i.touch_pan.y += now.1 - prev.1;
                    i.pinch += (now.2 / prev.2).ln();
                    i.twist += turn;
                });
            }
            tt.gesture = Some(now);
        } else if tt.fingers.len() == 1 && !tt.consumed {
            let moved_far = tt.start.is_some_and(|(sx, sy)| (x - sx).hypot(y - sy) > DRAG_PIXELS);
            if moved_far && !tt.left_down {
                // A drag: the button went down where the finger landed. (The cursor catches up
                // on the next move, so the game sees the press at the start of the drag.)
                let (sx, sy) = tt.start.take().unwrap_or((x, y));
                tt.left_down = true;
                with_input(&s, |i| {
                    i.cursor.x = sx;
                    i.cursor.y = sy;
                    i.press_button(MouseButton::Left);
                });
            } else if tt.left_down {
                with_state(&s, |st| {
                    let mut i = st.app.world.resource_mut::<vs_core::Input>();
                    i.cursor.x = x;
                    i.cursor.y = y;
                });
            }
        }
    })?;

    for name in ["pointerup", "pointercancel"] {
        let (s, t) = (state.clone(), touches.clone());
        crate::listen(canvas, name, move |e: PointerEvent| {
            if e.pointer_type() != "touch" {
                return;
            }
            e.prevent_default();
            let (x, y) = (e.client_x() as f32, e.client_y() as f32);
            let mut tt = t.borrow_mut();
            let had = tt.fingers.len();
            tt.fingers.retain(|f| f.0 != e.pointer_id());
            tt.gesture = None;
            if had == 1 && tt.fingers.is_empty() {
                if tt.left_down {
                    // End of a drag.
                    tt.left_down = false;
                    with_input(&s, |i| {
                        i.cursor.x = x;
                        i.cursor.y = y;
                        i.release_button(MouseButton::Left);
                    });
                } else if let Some((sx, sy)) = tt.start.take() {
                    // A quick tap: a click where the finger landed.
                    if name == "pointerup" {
                        with_input(&s, |i| {
                            i.cursor.x = sx;
                            i.cursor.y = sy;
                            i.press_button(MouseButton::Left);
                        });
                        // (The release is a frame later so the game sees press and release
                        // as separate events.)
                        let s2 = s.clone();
                        let rel = Closure::once_into_js(move || with_input(&s2, |i| i.release_button(MouseButton::Left)));
                        if let Some(w) = web_sys::window() {
                            let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(rel.unchecked_ref(), 30);
                        }
                    }
                }
                tt.start = None;
            } else if tt.fingers.len() == 1 {
                // Down to one finger after a gesture: wait for it to lift before clicking again.
                tt.consumed = true;
                tt.start = None;
            }
        })?;
    }
    Ok(())
}
