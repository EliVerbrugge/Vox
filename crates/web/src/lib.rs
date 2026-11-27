//! Browser entry point. Owns the canvas, DOM input events, the frame loop and the renderer, and
//! forwards everything to the platform-neutral game `App`.

#![cfg(target_arch = "wasm32")]

use std::cell::RefCell;
use std::rc::Rc;

use vs_core::{App, Input, Key, MouseButton};
use vs_game::hud::HudState;
use vs_render::{RenderQueue, Renderer};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{Document, HtmlCanvasElement, HtmlElement, KeyboardEvent, MouseEvent};

struct State {
    app: App,
    renderer: Renderer,
    canvas: HtmlCanvasElement,
    last_time: f64,
    fps: f32,
    hud_timer: f32,
}

#[wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
    let _ = console_log::init_with_level(log::Level::Info);
    wasm_bindgen_futures::spawn_local(async {
        if let Err(e) = run().await {
            log::error!("{e}");
            show_overlay(&format!("Could not start: {e}"));
        }
    });
}

async fn run() -> Result<(), String> {
    let window = web_sys::window().ok_or("no window")?;
    let document = window.document().ok_or("no document")?;
    let canvas: HtmlCanvasElement = document
        .get_element_by_id("game")
        .ok_or("missing <canvas id=game>")?
        .dyn_into()
        .map_err(|_| "#game is not a canvas")?;

    let (w, h) = canvas_pixel_size(&canvas);
    canvas.set_width(w);
    canvas.set_height(h);

    let renderer = Renderer::new(wgpu::SurfaceTarget::Canvas(canvas.clone()), w, h).await?;
    let app = vs_game::build_app();

    let state = Rc::new(RefCell::new(State {
        app,
        renderer,
        canvas: canvas.clone(),
        last_time: now(),
        fps: 60.0,
        hud_timer: 0.0,
    }));

    install_input(&document, &canvas, state.clone())?;
    show_overlay("Click to play — WASD move · Space jump · Shift sprint · LMB break/attack · RMB place · 1-4 select");
    start_frame_loop(state);
    Ok(())
}

fn canvas_pixel_size(canvas: &HtmlCanvasElement) -> (u32, u32) {
    let dpr = web_sys::window().map_or(1.0, |w| w.device_pixel_ratio());
    let w = (canvas.client_width() as f64 * dpr).round().max(1.0) as u32;
    let h = (canvas.client_height() as f64 * dpr).round().max(1.0) as u32;
    (w, h)
}

fn now() -> f64 {
    web_sys::window().and_then(|w| w.performance()).map_or(0.0, |p| p.now())
}

fn start_frame_loop(state: Rc<RefCell<State>>) {
    let callback: Rc<RefCell<Option<Closure<dyn FnMut()>>>> = Rc::new(RefCell::new(None));
    let cb = callback.clone();
    *callback.borrow_mut() = Some(Closure::new(move || {
        frame(&mut state.borrow_mut());
        request_frame(cb.borrow().as_ref().unwrap());
    }));
    request_frame(callback.borrow().as_ref().unwrap());
}

fn request_frame(f: &Closure<dyn FnMut()>) {
    if let Some(w) = web_sys::window() {
        let _ = w.request_animation_frame(f.as_ref().unchecked_ref());
    }
}

fn frame(s: &mut State) {
    let t = now();
    let dt = (((t - s.last_time) / 1000.0) as f32).clamp(0.0, 0.1);
    s.last_time = t;
    if dt > 0.0 {
        s.fps += (1.0 / dt - s.fps) * 0.05;
    }

    let (w, h) = canvas_pixel_size(&s.canvas);
    if w != s.canvas.width() || h != s.canvas.height() {
        s.canvas.set_width(w);
        s.canvas.set_height(h);
        s.renderer.resize(w, h);
    }

    s.app.update(dt);
    s.renderer.render(&mut s.app.world.resource_mut::<RenderQueue>());

    s.hud_timer -= dt;
    if s.hud_timer <= 0.0 {
        s.hud_timer = 0.1;
        let hud = s.app.world.resource::<HudState>();
        let st = s.renderer.stats;
        set_text("hud-status", &hud.status);
        set_text("hud-hotbar", &hud.hotbar);
        set_text("hud-banner", &hud.banner);
        set_text(
            "hud-perf",
            &format!(
                "{:.0} fps · {} draws · {} instances · {}k tris · {} meshes",
                s.fps,
                st.draw_calls,
                st.instances,
                st.triangles / 1000,
                st.meshes
            ),
        );
    }
}

fn doc() -> Option<Document> {
    web_sys::window()?.document()
}

fn set_text(id: &str, text: &str) {
    if let Some(el) = doc().and_then(|d| d.get_element_by_id(id)) {
        if el.text_content().as_deref() != Some(text) {
            el.set_text_content(Some(text));
        }
    }
}

fn show_overlay(text: &str) {
    if let Some(el) = doc().and_then(|d| d.get_element_by_id("overlay")).and_then(|e| e.dyn_into::<HtmlElement>().ok()) {
        el.set_text_content(Some(text));
        let _ = el.style().set_property("display", "flex");
    }
}

fn hide_overlay() {
    if let Some(el) = doc().and_then(|d| d.get_element_by_id("overlay")).and_then(|e| e.dyn_into::<HtmlElement>().ok()) {
        let _ = el.style().set_property("display", "none");
    }
}

fn map_key(code: &str) -> Option<Key> {
    Some(match code {
        "KeyW" => Key::W,
        "KeyA" => Key::A,
        "KeyS" => Key::S,
        "KeyD" => Key::D,
        "Space" => Key::Space,
        "ShiftLeft" | "ShiftRight" => Key::Shift,
        _ => {
            if let Some(d) = code.strip_prefix("Digit") {
                Key::Digit(d.parse().ok()?)
            } else if let Some(k) = code.strip_prefix("Key") {
                Key::Other(k.chars().next()? as u32)
            } else {
                return None;
            }
        }
    })
}

fn map_button(b: i16) -> Option<MouseButton> {
    match b {
        0 => Some(MouseButton::Left),
        1 => Some(MouseButton::Middle),
        2 => Some(MouseButton::Right),
        _ => None,
    }
}

fn with_input(state: &Rc<RefCell<State>>, f: impl FnOnce(&mut Input)) {
    if let Ok(mut s) = state.try_borrow_mut() {
        f(&mut s.app.world.resource_mut::<Input>());
    }
}

fn listen<E: JsCast + 'static>(target: &web_sys::EventTarget, name: &str, f: impl FnMut(E) + 'static) -> Result<(), String> {
    let mut f = f;
    let closure = Closure::<dyn FnMut(web_sys::Event)>::new(move |e: web_sys::Event| {
        if let Ok(e) = e.dyn_into::<E>() {
            f(e);
        }
    });
    target
        .add_event_listener_with_callback(name, closure.as_ref().unchecked_ref())
        .map_err(|_| format!("addEventListener({name}) failed"))?;
    closure.forget(); // listeners live for the whole page
    Ok(())
}

fn install_input(document: &Document, canvas: &HtmlCanvasElement, state: Rc<RefCell<State>>) -> Result<(), String> {
    let window: web_sys::EventTarget = web_sys::window().ok_or("no window")?.into();
    let doc_target: &web_sys::EventTarget = document.as_ref();
    let canvas_target: &web_sys::EventTarget = canvas.as_ref();

    let s = state.clone();
    listen(&window, "keydown", move |e: KeyboardEvent| {
        if let Some(k) = map_key(&e.code()) {
            if k == Key::Space {
                e.prevent_default();
            }
            if !e.repeat() {
                with_input(&s, |i| i.press_key(k));
            }
        }
    })?;
    let s = state.clone();
    listen(&window, "keyup", move |e: KeyboardEvent| {
        if let Some(k) = map_key(&e.code()) {
            with_input(&s, |i| i.release_key(k));
        }
    })?;
    let s = state.clone();
    listen(&window, "blur", move |_: web_sys::Event| with_input(&s, |i| i.release_all()))?;

    let s = state.clone();
    listen(doc_target, "mousemove", move |e: MouseEvent| {
        with_input(&s, |i| {
            if i.pointer_locked {
                i.mouse_delta.x += e.movement_x() as f32;
                i.mouse_delta.y += e.movement_y() as f32;
            }
        });
    })?;
    let s = state.clone();
    listen(canvas_target, "mousedown", move |e: MouseEvent| {
        if let Some(b) = map_button(e.button()) {
            with_input(&s, |i| i.press_button(b));
        }
    })?;
    let s = state.clone();
    listen(&window, "mouseup", move |e: MouseEvent| {
        if let Some(b) = map_button(e.button()) {
            with_input(&s, |i| i.release_button(b));
        }
    })?;
    listen(canvas_target, "contextmenu", |e: web_sys::Event| e.prevent_default())?;

    // Pointer lock: click the canvas or overlay to capture the mouse.
    let c = canvas.clone();
    let lock = move |_: web_sys::Event| {
        c.request_pointer_lock();
    };
    listen(canvas_target, "click", lock.clone())?;
    if let Some(overlay) = document.get_element_by_id("overlay") {
        let overlay_target: &web_sys::EventTarget = overlay.as_ref();
        listen(overlay_target, "click", lock)?;
    }

    let s = state;
    let d = document.clone();
    listen(doc_target, "pointerlockchange", move |_: web_sys::Event| {
        let locked = d.pointer_lock_element().is_some();
        with_input(&s, |i| {
            i.pointer_locked = locked;
            if !locked {
                i.release_all();
            }
        });
        if locked {
            hide_overlay();
        } else {
            show_overlay("Paused — click to resume");
        }
    })?;
    Ok(())
}
