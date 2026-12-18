//! Front-end screens: main menu, single-player setup, lobbies, saved games, and the map maker (paint biomes on a
//! grid; the game generates terrain from it). Custom maps live in `localStorage`.

use vs_game::maps::{self, MAP_CELLS};
use vs_voxel::biomes::{Biome, BiomeMap};
use wasm_bindgen::JsCast;
use web_sys::{CanvasRenderingContext2d, Document, HtmlCanvasElement, HtmlElement, HtmlInputElement};

const STORAGE_KEY: &str = "voxel-siege.maps";
const NAME_KEY: &str = "voxel-siege.player-name";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// In game.
    None,
    Main,
    /// Setting up a single-player game: map, survival or creative, enemies, fog of war.
    Single,
    /// Multiplayer: the open lobbies, to join one or open your own.
    LobbyBrowser,
    /// Multiplayer: the lobby you're in, until its host starts the match.
    LobbyRoom,
    Editor,
    /// Saved games in the save folder.
    Saves,
}

pub struct Editor {
    pub map: BiomeMap,
    pub brush: Biome,
    pub painting: bool,
    /// Last painted cell in the current stroke, so fast strokes leave no gaps.
    pub last_cell: Option<(i32, i32)>,
    /// Index into the saved maps when editing an existing one.
    pub editing: Option<usize>,
}

impl Editor {
    pub fn new(map: BiomeMap, editing: Option<usize>) -> Self {
        Self { map, brush: Biome::Forest, painting: false, last_cell: None, editing }
    }
}

/// A map the player drew: (name, digits).
pub type SavedMap = (String, String);

fn el(doc: &Document, id: &str) -> Option<HtmlElement> {
    doc.get_element_by_id(id)?.dyn_into::<HtmlElement>().ok()
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn show(doc: &Document, screen: Screen) {
    for (id, s) in [("main-menu", Screen::Main), ("single-menu", Screen::Single), ("editor", Screen::Editor), ("saves-menu", Screen::Saves), ("lobby-browser", Screen::LobbyBrowser), ("lobby-room", Screen::LobbyRoom)] {
        if let Some(e) = el(doc, id) {
            let _ = e.style().set_property("display", if screen == s { "flex" } else { "none" });
        }
    }
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

/// Saved maps, one per line: `name<TAB>digits`.
pub fn load_saved() -> Vec<SavedMap> {
    let Some(raw) = storage().and_then(|s| s.get_item(STORAGE_KEY).ok().flatten()) else { return Vec::new() };
    raw.lines()
        .filter_map(|l| l.split_once('\t'))
        .filter(|(_, d)| maps::painted_from_digits(d).is_some())
        .map(|(n, d)| (n.to_string(), d.to_string()))
        .collect()
}

pub fn store_saved(saved: &[SavedMap]) {
    let raw: String = saved.iter().map(|(n, d)| format!("{}\t{d}\n", n.replace(['\t', '\n'], " "))).collect();
    if let Some(s) = storage() {
        let _ = s.set_item(STORAGE_KEY, &raw);
    }
}

/// Draw a biome map onto a canvas, scaled to fill it, with the keep site marked.
pub fn draw_map(canvas: &HtmlCanvasElement, map: &BiomeMap) {
    let Ok(Some(ctx)) = canvas.get_context("2d") else { return };
    let Ok(ctx) = ctx.dyn_into::<CanvasRenderingContext2d>() else { return };
    let (w, h) = (canvas.width() as f64, canvas.height() as f64);
    let (cw, ch) = (w / map.width as f64, h / map.height as f64);
    for z in 0..map.height as i32 {
        for x in 0..map.width as i32 {
            let [r, g, b] = map.get(x, z).color();
            ctx.set_fill_style_str(&format!("rgb({r},{g},{b})"));
            ctx.fill_rect(x as f64 * cw, z as f64 * ch, cw.ceil(), ch.ceil());
        }
    }
    // Keep site (always the map centre).
    let s = (w / map.width as f64 * 3.0).max(4.0);
    ctx.set_fill_style_str("#f4f1ff");
    ctx.fill_rect(w / 2.0 - s / 2.0, h / 2.0 - s / 2.0, s, s);
    ctx.set_stroke_style_str("#1a1a24");
    ctx.set_line_width(1.5);
    ctx.stroke_rect(w / 2.0 - s / 2.0, h / 2.0 - s / 2.0, s, s);
}

/// Thumbnail for the procedural map (no painted cells): a stylised river valley.
fn river_valley_preview() -> BiomeMap {
    let mut m = maps::blank_map();
    for z in 0..MAP_CELLS as i32 {
        let x = 42 + ((z as f32 / 10.0).sin() * 4.0) as i32;
        m.paint(x, z, 1, Biome::Water);
    }
    for (x, z) in [(12, 14), (20, 50), (50, 10)] {
        m.paint(x, z, 5, Biome::Forest);
    }
    m.paint(14, 32, 5, Biome::Mountains);
    m
}

/// The map picked for a single-player game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapPick {
    Preset(usize),
    /// One of the player's own.
    Saved(usize),
}

/// Fill the single-player screen's maps (presets, then the player's own), the picked one marked.
pub fn render_maps(doc: &Document, saved: &[SavedMap], pick: MapPick) {
    let mut html = String::new();
    let tile = |id: String, picked: bool, name: &str, about: &str| {
        let (active, pressed) = if picked { (" active", "true") } else { ("", "false") };
        format!(
            r#"<button class="map-pick{active}" data-ui="pick:{id}" aria-pressed="{pressed}" title="{}"><canvas width="128" height="128" data-thumb="{id}"></canvas><b>{}</b></button>"#,
            escape(about),
            escape(name)
        )
    };
    for (i, p) in maps::presets().iter().enumerate() {
        html.push_str(&format!(r#"<div class="map-tile">{}</div>"#, tile(format!("preset:{i}"), pick == MapPick::Preset(i), p.name, p.description)));
    }
    for (i, (name, _)) in saved.iter().enumerate() {
        html.push_str(&format!(
            r#"<div class="map-tile">{}<div class="map-edit"><button data-ui="edit:saved:{i}">Edit</button><button data-ui="delete:saved:{i}">Delete</button></div></div>"#,
            tile(format!("saved:{i}"), pick == MapPick::Saved(i), name, "Your map")
        ));
    }
    if let Some(list) = el(doc, "map-list") {
        list.set_inner_html(&html);
    }
    let presets = maps::presets();
    set_text(
        doc,
        "map-about",
        match pick {
            MapPick::Preset(i) => presets.get(i).map_or("", |p| p.description),
            MapPick::Saved(_) => "Your own map.",
        },
    );
    // Thumbnails.
    if let Ok(canvases) = doc.query_selector_all("#map-list canvas[data-thumb]") {
        for i in 0..canvases.length() {
            let Some(c) = canvases.item(i).and_then(|n| n.dyn_into::<HtmlCanvasElement>().ok()) else { continue };
            let Some(tag) = c.get_attribute("data-thumb") else { continue };
            let map = match tag.split_once(':') {
                Some(("preset", n)) => n.parse::<usize>().ok().and_then(|n| presets.get(n)).map(|p| match &p.map {
                    maps::MapChoice::RiverValley => river_valley_preview(),
                    maps::MapChoice::Painted(m) => m.clone(),
                }),
                Some(("saved", n)) => n.parse::<usize>().ok().and_then(|n| saved.get(n)).and_then(|(_, d)| maps::painted_from_digits(d)),
                _ => None,
            };
            if let Some(m) = map {
                draw_map(&c, &m);
            }
        }
    }
}

/// Fill the map maker: brush buttons and the canvas.
pub fn render_editor(doc: &Document, ed: &Editor) {
    let mut html = String::new();
    for b in Biome::ALL {
        let [r, g, bl] = b.color();
        let active = if b == ed.brush { " active" } else { "" };
        html.push_str(&format!(
            r#"<button class="brush{active}" data-ui="brush:{}"><span class="swatch" style="background:rgb({r},{g},{bl})"></span>{}</button>"#,
            b as u8,
            b.name()
        ));
    }
    if let Some(b) = el(doc, "brushes") {
        b.set_inner_html(&html);
    }
    redraw_editor(doc, ed);
}

pub fn redraw_editor(doc: &Document, ed: &Editor) {
    if let Some(c) = doc.get_element_by_id("editor-canvas").and_then(|e| e.dyn_into::<HtmlCanvasElement>().ok()) {
        draw_map(&c, &ed.map);
    }
}

/// Paint at a pointer position over the editor canvas (offset in CSS pixels).
pub fn paint_at(doc: &Document, ed: &mut Editor, offset_x: f64, offset_y: f64) {
    let Some(c) = doc.get_element_by_id("editor-canvas").and_then(|e| e.dyn_into::<HtmlElement>().ok()) else { return };
    let (cw, ch) = (c.client_width().max(1) as f64, c.client_height().max(1) as f64);
    let cx = (offset_x / cw * MAP_CELLS as f64).floor() as i32;
    let cz = (offset_y / ch * MAP_CELLS as f64).floor() as i32;
    let r = brush_radius(doc);
    let (fx, fz) = ed.last_cell.unwrap_or((cx, cz));
    let steps = (cx - fx).abs().max((cz - fz).abs()).max(1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let x = fx + ((cx - fx) as f32 * t).round() as i32;
        let z = fz + ((cz - fz) as f32 * t).round() as i32;
        ed.map.paint(x, z, r, ed.brush);
    }
    ed.last_cell = Some((cx, cz));
    redraw_editor(doc, ed);
}

fn brush_radius(doc: &Document) -> i32 {
    doc.get_element_by_id("brush-size")
        .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
        .and_then(|i| i.value().parse().ok())
        .unwrap_or(2)
}

pub fn map_name(doc: &Document) -> String {
    doc.get_element_by_id("map-name")
        .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
        .map(|i| i.value().trim().to_string())
        .unwrap_or_default()
}

pub fn set_map_name(doc: &Document, name: &str) {
    if let Some(i) = doc.get_element_by_id("map-name").and_then(|e| e.dyn_into::<HtmlInputElement>().ok()) {
        i.set_value(name);
    }
}

/// `?mode=hashcheck`: run the scripted determinism session instead of the game.
pub fn hashcheck_requested() -> bool {
    web_sys::window()
        .and_then(|w| w.location().search().ok())
        .and_then(|s| web_sys::UrlSearchParams::new_with_str(&s).ok())
        .is_some_and(|p| p.get("mode").as_deref() == Some("hashcheck"))
}

/// A query parameter of the page URL (`?name=value`).
pub fn url_flag(name: &str) -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    web_sys::UrlSearchParams::new_with_str(&search).ok()?.get(name)
}

/// `?mode=survival` or `?mode=creative` (optionally `&map=<preset index>`) skips the menus.
pub fn url_shortcut() -> Option<usize> {
    let search = web_sys::window()?.location().search().ok()?;
    let params = web_sys::UrlSearchParams::new_with_str(&search).ok()?;
    matches!(params.get("mode").as_deref(), Some("survival" | "creative")).then(|| params.get("map").and_then(|m| m.parse().ok()).unwrap_or(0))
}


// ---------------------------------------------------------------------------------------------
// Enemy settings (single-player screen)
// ---------------------------------------------------------------------------------------------

/// (Renamed when the defaults change a lot, so a browser doesn't keep starting games with the
/// old ones: `.v2` with enemies a fifth faster.)
const ENEMY_KEY: &str = "voxel-siege.enemies.v2";

/// Input ids of the enemy settings fields.
const ENEMY_FIELDS: [&str; 10] = ["es-health", "es-health-wave", "es-speed", "es-first", "es-per-wave", "es-damage", "es-structure", "es-archers", "es-brutes", "es-brute-health"];

/// The last enemy settings the player chose (defaults if none or unreadable).
pub fn load_enemy_settings() -> maps::EnemySettings {
    storage()
        .and_then(|s| s.get_item(ENEMY_KEY).ok().flatten())
        .and_then(|raw| serde_json::from_str::<maps::EnemySettings>(&raw).ok())
        .map(maps::EnemySettings::sanitized)
        .unwrap_or_default()
}

pub fn store_enemy_settings(s: &maps::EnemySettings) {
    if let (Some(st), Ok(raw)) = (storage(), serde_json::to_string(s)) {
        let _ = st.set_item(ENEMY_KEY, &raw);
    }
}

fn input(doc: &Document, id: &str) -> Option<HtmlInputElement> {
    doc.get_element_by_id(id)?.dyn_into::<HtmlInputElement>().ok()
}

/// Mark survival or creative as chosen; creative has no enemies to set up.
pub fn render_mode(doc: &Document, creative: bool) {
    for (mode, on) in [("survival", !creative), ("creative", creative)] {
        if let Some(b) = doc.query_selector(&format!("[data-ui=\"mode:{mode}\"]")).ok().flatten() {
            let _ = b.class_list().toggle_with_force("active", on);
        }
    }
    set_text(doc, "mode-hint", if creative { "No enemies: just build." } else { "Hold the keep against waves of enemies." });
    if let Some(e) = el(doc, "enemy-settings") {
        let _ = e.style().set_property("display", if creative { "none" } else { "" });
    }
}

/// Fill the settings form, and highlight the matching difficulty preset (if any).
pub fn render_enemy_settings(doc: &Document, s: &maps::EnemySettings) {
    let values = [
        s.health.to_string(),
        s.health_per_wave.to_string(),
        s.speed.to_string(),
        s.first_wave.to_string(),
        s.per_wave.to_string(),
        s.damage.to_string(),
        s.structure_damage.to_string(),
        s.archers_from.to_string(),
        s.brutes_from.to_string(),
        s.brute_health.to_string(),
    ];
    for (id, v) in ENEMY_FIELDS.iter().zip(values) {
        if let Some(i) = input(doc, id) {
            i.set_value(&v);
        }
    }
    highlight_enemy_preset(doc, s);
}

/// Mark the difficulty preset button matching `s`, if any.
pub fn highlight_enemy_preset(doc: &Document, s: &maps::EnemySettings) {
    for (i, (_, p)) in maps::EnemySettings::presets().iter().enumerate() {
        if let Some(b) = doc.query_selector(&format!("[data-ui=\"enemies:{i}\"]")).ok().flatten() {
            let _ = b.class_list().toggle_with_force("active", p == s);
        }
    }
}

/// The settings as currently typed into the form (blank or invalid fields keep `fallback`).
pub fn read_enemy_settings(doc: &Document, fallback: maps::EnemySettings) -> maps::EnemySettings {
    let num = |id: &str| input(doc, id).and_then(|i| i.value().trim().parse::<f32>().ok());
    let f = fallback;
    maps::EnemySettings {
        health: num("es-health").unwrap_or(f.health),
        health_per_wave: num("es-health-wave").unwrap_or(f.health_per_wave),
        speed: num("es-speed").unwrap_or(f.speed),
        first_wave: num("es-first").map_or(f.first_wave, |v| v.max(0.0).round() as u32),
        per_wave: num("es-per-wave").map_or(f.per_wave, |v| v.max(0.0).round() as u32),
        damage: num("es-damage").unwrap_or(f.damage),
        structure_damage: num("es-structure").map_or(f.structure_damage, |v| v.clamp(0.0, 255.0).round() as u8),
        archers_from: num("es-archers").map_or(f.archers_from, |v| v.max(0.0).round() as u32),
        brutes_from: num("es-brutes").map_or(f.brutes_from, |v| v.max(0.0).round() as u32),
        brute_health: num("es-brute-health").unwrap_or(f.brute_health),
    }
    .sanitized()
}

/// Fill the saved-games screen: the folder, its save files (newest first) and a note.
pub fn render_saves(files: &[crate::disk::SaveFile], folder: Option<&str>, note: &str) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else { return };
    if let Some(e) = el(&doc, "saves-folder") {
        e.set_inner_html(&match folder {
            Some(f) => format!("Folder: <b>{}</b>", escape(f)),
            None => "No save folder chosen yet".to_string(),
        });
    }
    let mut html = String::new();
    for (i, f) in files.iter().enumerate() {
        let name = f.name.strip_suffix(".json").unwrap_or(&f.name);
        html.push_str(&format!(
            r#"<div class="save-row"><button class="save-load" data-ui="saves:load:{i}" title="Load this game"><b>{}</b><span>{} · {:.0} KB</span></button><button class="x" data-ui="saves:delete:{i}" title="Delete this save" aria-label="Delete this save">{}</button></div>"#,
            escape(name),
            crate::disk::when(f.modified),
            f.size / 1024.0,
            crate::icons::icon("close"),
        ));
    }
    if !note.is_empty() {
        html.push_str(&format!(r#"<p class="saves-note">{}</p>"#, escape(note)));
    }
    if let Some(e) = el(&doc, "saves-list") {
        e.set_inner_html(&html);
    }
}

// ---------------------------------------------------------------------------------------------
// Multiplayer lobbies
// ---------------------------------------------------------------------------------------------

fn set_text(doc: &Document, id: &str, text: &str) {
    if let Some(e) = el(doc, id) {
        e.set_text_content(Some(text));
    }
}

fn input_value(doc: &Document, id: &str) -> String {
    doc.get_element_by_id(id).and_then(|e| e.dyn_into::<HtmlInputElement>().ok()).map(|i| i.value()).unwrap_or_default()
}

/// What the player filled in on the lobby screen.
pub struct LobbyForm {
    pub player: String,
    pub lobby_name: String,
    pub mode: maps::MatchMode,
    pub max_players: u8,
    pub private: bool,
    /// A lobby code typed in to join.
    pub code: String,
}

/// Read the lobby form (and remember the player's name for next time).
pub fn read_lobby_form(doc: &Document) -> LobbyForm {
    let player = input_value(doc, "mp-name");
    if let Some(st) = storage() {
        let _ = st.set_item(NAME_KEY, &player);
    }
    let checked = doc.get_element_by_id("mp-private").and_then(|e| e.dyn_into::<HtmlInputElement>().ok()).is_some_and(|i| i.checked());
    LobbyForm {
        player,
        lobby_name: input_value(doc, "mp-lobby-name"),
        mode: maps::MatchMode::parse(&input_value(doc, "mp-mode")).unwrap_or(maps::MatchMode::LastKeepStanding),
        max_players: input_value(doc, "mp-max").parse().unwrap_or(4),
        private: checked,
        code: input_value(doc, "mp-code"),
    }
}

/// Fill the lobby screens from what the server last said.
pub fn render_lobby(doc: &Document, ui: &vs_net_protocol::LobbyUi, saved: &[(String, String)]) {
    // The player's name from last time, until they type their own.
    if let Some(input) = doc.get_element_by_id("mp-name").and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
        && input.value().is_empty()
        && let Some(name) = storage().and_then(|s| s.get_item(NAME_KEY).ok().flatten())
    {
        input.set_value(&name);
    }
    set_text(doc, "lobby-notice", &ui.notice);
    set_text(doc, "room-notice", &ui.notice);

    let mut html = String::new();
    for l in &ui.lobbies {
        html.push_str(&format!(
            r#"<div class="lobby-row"><div class="lobby-info"><b>{}</b><span>{} · {}</span></div><span class="lobby-count">{}/{}</span><button data-ui="lobby:join:{}">Join</button></div>"#,
            escape(&l.name),
            escape(&l.host),
            escape(&l.mode.label()),
            l.players,
            l.max_players,
            escape(&l.code)
        ));
    }
    if ui.lobbies.is_empty() {
        html.push_str(r#"<p class="hint">No open lobbies yet. Open your own, or join a friend's with its code.</p>"#);
    }
    if let Some(list) = el(doc, "lobby-list") {
        list.set_inner_html(&html);
    }

    let Some(lobby) = &ui.lobby else { return };
    set_text(doc, "room-name", &lobby.name);
    set_text(doc, "room-code", &lobby.code);
    set_text(
        doc,
        "room-meta",
        &format!("{} · {}/{} players{}", lobby.mode.label(), lobby.players.len(), lobby.max_players, if lobby.private { " · private: only joinable by code" } else { "" }),
    );
    let members: String = lobby
        .players
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let tags = format!("{}{}", if i == 0 { " host" } else { "" }, if i == lobby.you as usize { " (you)" } else { "" });
            // Last keep standing: who's allied with whom (each picks their own team).
            let team = lobby.teams.get(i).copied().unwrap_or(0);
            let side = if lobby.mode != vs_game::maps::MatchMode::LastKeepStanding {
                String::new()
            } else if i == lobby.you as usize {
                let options: String = (0..=vs_net_protocol::MAX_TEAMS)
                    .map(|t| format!(r#"<option value="{t}"{}>{}</option>"#, if t == team { " selected" } else { "" }, if t == 0 { "Alone".to_string() } else { format!("Team {t}") }))
                    .collect();
                format!(r#"<select id="mp-team" title="Allies don't fight each other and win together">{options}</select>"#)
            } else {
                format!(r#"<span class="lobby-team">{}</span>"#, if team == 0 { "Alone".to_string() } else { format!("Team {team}") })
            };
            format!(r#"<div class="lobby-row"><div class="lobby-info"><b>{}</b><span>{}</span></div>{side}</div>"#, escape(name), escape(tags.trim()))
        })
        .collect();
    if let Some(list) = el(doc, "room-members") {
        list.set_inner_html(&members);
    }
    let host = lobby.you == 0;
    // The host picks the map, difficulty and whether enemies come; the others see the choice.
    let maps = vs_game::maps::presets();
    let levels = vs_game::maps::EnemySettings::presets();
    let (map, level) = (lobby.map.unwrap_or(0) as usize, lobby.difficulty.unwrap_or(1) as usize);
    let start = lobby.start;
    let goods_name = vs_game::maps::StartSettings::GOODS.iter().find(|(t, _)| *t == start.goods_times).map_or("Normal goods", |(_, n)| n);
    let settings = if host {
        // Presets, then the host's own maps (the one in use: by name).
        let custom = lobby.custom_map.as_deref();
        let mut map_options: String =
            maps.iter().enumerate().map(|(i, p)| format!(r#"<option value="p{i}"{}>{}</option>"#, if custom.is_none() && i == map { " selected" } else { "" }, escape(p.name))).collect();
        for (i, (name, _)) in saved.iter().enumerate() {
            map_options.push_str(&format!(r#"<option value="c{i}"{}>{} (yours)</option>"#, if custom == Some(name.as_str()) { " selected" } else { "" }, escape(name)));
        }
        let level_options: String = levels.iter().enumerate().map(|(i, (name, _))| format!(r#"<option value="{i}"{}>{}</option>"#, if i == level { " selected" } else { "" }, escape(name))).collect();
        let pick = |id: &str, title: &str, options: Vec<(u16, String)>, now: u16| {
            let opts: String = options.into_iter().map(|(v, label)| format!(r#"<option value="{v}"{}>{}</option>"#, if v == now { " selected" } else { "" }, escape(&label))).collect();
            format!(r#"<select id="{id}" title="{title}">{opts}</select>"#)
        };
        let workers = pick("room-workers", "Workers each player starts with", vs_game::maps::StartSettings::WORKERS.iter().map(|&n| (n, format!("{n} workers"))).collect(), start.workers);
        let soldiers = pick("room-soldiers", "Soldiers each player starts with", vs_game::maps::StartSettings::SOLDIERS.iter().map(|&n| (n.into(), if n == 0 { "No soldiers".into() } else { format!("{n} soldiers") })).collect(), start.soldiers.into());
        let goods = pick("room-goods", "Goods each player starts with", vs_game::maps::StartSettings::GOODS.iter().map(|&(t, n)| (t.into(), n.to_string())).collect(), start.goods_times.into());
        format!(
            r#"<select id="room-map" title="Map (yours come from the map maker)">{map_options}</select><select id="room-difficulty" title="How tough the waves are">{level_options}</select>{workers}{soldiers}{goods}<label class="check"><input type="checkbox" id="room-creative"{}> No enemies</label><label class="check" title="Before the match, everyone has 60 seconds to pick where they start (otherwise starts are dealt at random)"><input type="checkbox" id="room-pick"{}> Pick starts</label><label class="check" title="Players only see round their own units and buildings (and their allies')"><input type="checkbox" id="room-fog"{}> Fog of war</label>"#,
            if lobby.creative { " checked" } else { "" },
            if lobby.pick_starts { " checked" } else { "" },
            if lobby.fog { " checked" } else { "" }
        )
    } else {
        format!(
            r#"<span class="hint">{} · {}{}{} · {} workers{} · {}</span>"#,
            escape(lobby.custom_map.as_deref().unwrap_or(maps.get(map).map_or("", |p| p.name))),
            escape(levels.get(level).map_or("", |l| l.0)),
            if lobby.creative { " · no enemies" } else { "" },
            if lobby.fog { " · fog of war" } else { "" },
            start.workers,
            if start.soldiers > 0 { format!(", {} soldiers", start.soldiers) } else { String::new() },
            escape(&goods_name.to_lowercase())
        ) + if lobby.pick_starts { r#"<span class="hint"> · pick your start</span>"# } else { r#"<span class="hint"> · random starts</span>"# }
    };
    if let Some(el) = el(doc, "room-settings")
        && el.inner_html() != settings
    {
        el.set_inner_html(&settings);
    }
    let enough = lobby.players.len() >= lobby.min_to_start as usize;
    if let Some(b) = el(doc, "room-start") {
        let _ = b.style().set_property("display", if host { "" } else { "none" });
        if enough {
            let _ = b.remove_attribute("disabled");
        } else {
            let _ = b.set_attribute("disabled", "");
        }
        b.set_text_content(Some(&if enough { "Start the game".to_string() } else { format!("Waiting for players ({} needed)", lobby.min_to_start) }));
    }
    set_text(doc, "room-wait", if host { "Share the code with your friends, then start when everyone is here." } else { "Waiting for the host to start the game…" });
}
