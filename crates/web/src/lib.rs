//! Browser entry point. Owns the canvas, DOM input events, the frame loop, the renderer and the
//! HTML HUD, and forwards everything to the platform-neutral game `App`.

#![cfg(target_arch = "wasm32")]

use std::cell::RefCell;
use std::rc::Rc;

use vs_core::{App, Input, Key, MouseButton, SimControl};
use vs_game::hud::HudState;
use vs_game::menu::MenuAction;
use vs_render::{RenderQueue, Renderer};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{Document, Element, HtmlCanvasElement, HtmlElement, KeyboardEvent, MouseEvent, WheelEvent};

struct State {
    app: App,
    renderer: Renderer,
    canvas: HtmlCanvasElement,
    last_time: f64,
    fps: f32,
    hud_timer: f32,
    tool_buttons: Vec<Element>,
    last_tool: Option<usize>,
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

    let mut tool_buttons = Vec::new();
    if let Ok(list) = document.query_selector_all("#toolbar button") {
        for i in 0..list.length() {
            if let Some(el) = list.item(i).and_then(|n| n.dyn_into::<Element>().ok()) {
                tool_buttons.push(el);
            }
        }
    }

    let state = Rc::new(RefCell::new(State {
        app,
        renderer,
        canvas: canvas.clone(),
        last_time: now(),
        fps: 60.0,
        hud_timer: 0.0,
        tool_buttons,
        last_tool: None,
    }));

    install_input(&document, &canvas, state.clone())?;
    hide_overlay();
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
    {
        let mut input = s.app.world.resource_mut::<Input>();
        input.viewport.x = s.canvas.client_width() as f32;
        input.viewport.y = s.canvas.client_height() as f32;
    }

    s.app.update(dt);
    s.renderer.render(&mut s.app.world.resource_mut::<RenderQueue>());

    if s.app.world.resource::<SimControl>().restart_requested {
        s.app = vs_game::build_app();
        s.renderer.clear_meshes();
        s.last_tool = None;
        return;
    }

    // Pause menu.
    let menu = s.app.world.resource::<HudState>().menu;
    if let Some(el) = element("menu") {
        let _ = el.style().set_property("display", if menu.is_some() { "flex" } else { "none" });
    }
    if let Some(m) = menu {
        let show = |id: &str, on: bool| {
            if let Some(e) = element(id) {
                let _ = e.style().set_property("display", if on { "flex" } else { "none" });
            }
        };
        show("menu-main", !m.confirm_restart);
        show("menu-confirm", m.confirm_restart);
    }

    // The selection box follows the mouse, so update it every frame.
    let rect = s.app.world.resource::<HudState>().select_rect;
    if let Some(el) = element("select-rect") {
        let style = el.style();
        match rect {
            Some([x0, y0, x1, y1]) => {
                let _ = style.set_property("display", "block");
                let _ = style.set_property("left", &format!("{x0}px"));
                let _ = style.set_property("top", &format!("{y0}px"));
                let _ = style.set_property("width", &format!("{}px", x1 - x0));
                let _ = style.set_property("height", &format!("{}px", y1 - y0));
            }
            None => {
                let _ = style.set_property("display", "none");
            }
        }
    }

    // The approval bubble follows its anchor in the world.
    let pending = s.app.world.resource::<HudState>().pending.clone();
    if let Some(el) = element("confirm") {
        let style = el.style();
        match pending.as_ref().and_then(|p| p.at.map(|at| (p, at))) {
            Some((p, [x, y])) => {
                let vw = s.canvas.client_width() as f32;
                let x = x.clamp(160.0_f32.min(vw * 0.5), (vw - 160.0).max(vw * 0.5));
                let _ = style.set_property("display", "block");
                let _ = style.set_property("left", &format!("{x}px"));
                let _ = style.set_property("top", &format!("{}px", y.max(90.0)));
                el.set_class_name(if p.allowed { "" } else { "blocked" });
                set_text("confirm-text", &p.text);
            }
            None => {
                let _ = style.set_property("display", "none");
            }
        }
    }

    s.hud_timer -= dt;
    if s.hud_timer <= 0.0 {
        s.hud_timer = 0.1;
        let hud = s.app.world.resource::<HudState>();
        let st = s.renderer.stats;
        set_text("hud-status", &hud.status);
        set_text("hud-resources", &hud.resources);
        set_text("hud-banner", &hud.banner);
        set_text("hud-hint", &hud.hint);
        set_text(
            "hud-perf",
            &format!(
                "{:.0} fps · {} draws · {} inst · {}k tris · {} meshes",
                s.fps,
                st.draw_calls,
                st.instances,
                st.triangles / 1000,
                st.meshes
            ),
        );
        let tool = hud.tool;
        if s.last_tool != Some(tool) {
            s.last_tool = Some(tool);
            for (i, b) in s.tool_buttons.iter().enumerate() {
                let is_tool = b.get_attribute("data-key").is_some_and(|k| k.parse::<u8>().is_ok());
                if is_tool {
                    b.set_class_name(if i == tool { "active" } else { "" });
                }
            }
        }
    }
}

fn doc() -> Option<Document> {
    web_sys::window()?.document()
}

fn element(id: &str) -> Option<HtmlElement> {
    doc()?.get_element_by_id(id)?.dyn_into::<HtmlElement>().ok()
}

fn set_text(id: &str, text: &str) {
    if let Some(el) = element(id) {
        if el.text_content().as_deref() != Some(text) {
            el.set_text_content(Some(text));
        }
    }
}

fn show_overlay(text: &str) {
    if let Some(el) = element("overlay") {
        el.set_text_content(Some(text));
        let _ = el.style().set_property("display", "flex");
    }
}

fn hide_overlay() {
    if let Some(el) = element("overlay") {
        let _ = el.style().set_property("display", "none");
    }
}

fn map_key(code: &str) -> Option<Key> {
    Some(match code {
        "Space" => Key::Space,
        "ShiftLeft" | "ShiftRight" => Key::Shift,
        "ControlLeft" | "ControlRight" => Key::Ctrl,
        "Escape" => Key::Escape,
        "Enter" | "NumpadEnter" => Key::Enter,
        _ => {
            if let Some(d) = code.strip_prefix("Digit") {
                Key::Digit(d.parse().ok()?)
            } else if let Some(k) = code.strip_prefix("Key") {
                Key::Char(k.chars().next()?.to_ascii_uppercase())
            } else {
                return None;
            }
        }
    })
}

/// Map a toolbar button's `data-key` to a key.
fn map_data_key(k: &str) -> Option<Key> {
    match k {
        "Enter" => return Some(Key::Enter),
        "Escape" => return Some(Key::Escape),
        _ => {}
    }
    match k.parse::<u8>() {
        Ok(d) => Some(Key::Digit(d)),
        Err(_) => k.chars().next().map(|c| Key::Char(c.to_ascii_uppercase())),
    }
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
    let canvas_target: &web_sys::EventTarget = canvas.as_ref();

    let s = state.clone();
    listen(&window, "keydown", move |e: KeyboardEvent| {
        if let Some(k) = map_key(&e.code()) {
            if matches!(k, Key::Space) {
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
    listen(&window, "mousemove", move |e: MouseEvent| {
        with_input(&s, |i| {
            i.cursor.x = e.client_x() as f32;
            i.cursor.y = e.client_y() as f32;
            i.mouse_delta.x += e.movement_x() as f32;
            i.mouse_delta.y += e.movement_y() as f32;
        });
    })?;
    let s = state.clone();
    listen(canvas_target, "mousedown", move |e: MouseEvent| {
        if e.button() == 1 {
            e.prevent_default(); // no auto-scroll on middle click
        }
        if let Some(b) = map_button(e.button()) {
            with_input(&s, |i| {
                i.cursor.x = e.client_x() as f32;
                i.cursor.y = e.client_y() as f32;
                i.press_button(b);
            });
        }
    })?;
    let s = state.clone();
    listen(&window, "mouseup", move |e: MouseEvent| {
        if let Some(b) = map_button(e.button()) {
            with_input(&s, |i| i.release_button(b));
        }
    })?;
    let s = state.clone();
    listen(canvas_target, "wheel", move |e: WheelEvent| {
        e.prevent_default();
        with_input(&s, |i| i.scroll += e.delta_y().signum() as f32);
    })?;
    listen(canvas_target, "contextmenu", |e: web_sys::Event| e.prevent_default())?;

    // Pause-menu buttons.
    if let Ok(list) = document.query_selector_all("#menu button") {
        for idx in 0..list.length() {
            let Some(node) = list.item(idx) else { continue };
            let Some(el) = node.dyn_ref::<Element>() else { continue };
            let Some(action) = el.get_attribute("data-menu").as_deref().and_then(MenuAction::parse) else { continue };
            let s = state.clone();
            let target: &web_sys::EventTarget = node.as_ref();
            listen(target, "click", move |_: MouseEvent| {
                if let Ok(mut st) = s.try_borrow_mut() {
                    vs_game::menu::apply(&mut st.app.world, action);
                }
            })?;
        }
    }

    // Toolbar buttons act like their hotkeys.
    if let Ok(list) = document.query_selector_all("#toolbar button, #confirm button") {
        for idx in 0..list.length() {
            let Some(node) = list.item(idx) else { continue };
            let Some(el) = node.dyn_ref::<Element>() else { continue };
            let Some(key) = el.get_attribute("data-key").as_deref().and_then(map_data_key) else { continue };
            let s = state.clone();
            let target: &web_sys::EventTarget = node.as_ref();
            listen(target, "click", move |_: MouseEvent| with_input(&s, |i| i.tap_key(key)))?;
        }
    }
    Ok(())
}
