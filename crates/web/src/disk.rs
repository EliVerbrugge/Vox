//! Save games as files in a folder the player picks (File System Access API, `js/saves.js`).
//! Browsers without it (Firefox, Safari) download and upload save files instead.

use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/js/saves.js")]
extern "C" {
    #[wasm_bindgen(js_name = savesSupported)]
    fn saves_supported() -> bool;
    #[wasm_bindgen(js_name = savesFolderName)]
    async fn saves_folder_name() -> JsValue;
    #[wasm_bindgen(js_name = savesPickFolder, catch)]
    async fn saves_pick_folder() -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = savesWrite, catch)]
    async fn saves_write(name: &str, text: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = savesList, catch)]
    async fn saves_list() -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = savesRead, catch)]
    async fn saves_read(name: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = savesDelete, catch)]
    async fn saves_delete(name: &str) -> Result<JsValue, JsValue>;
}

/// A save file in the folder.
#[derive(Debug, Clone)]
pub struct SaveFile {
    pub name: String,
    /// Last written, milliseconds since 1970.
    pub modified: f64,
    pub size: f64,
}

fn message(e: JsValue) -> String {
    js_sys::Reflect::get(&e, &"message".into()).ok().and_then(|m| m.as_string()).or_else(|| e.as_string()).unwrap_or_else(|| "unknown error".into())
}

/// Can saves go straight to a folder in this browser?
pub fn supported() -> bool {
    saves_supported()
}

/// The save folder's name, if one was picked.
pub async fn folder() -> Option<String> {
    saves_folder_name().await.as_string().filter(|n| !n.is_empty())
}

/// Ask for a (new) save folder. Call from a click.
pub async fn pick_folder() -> Result<String, String> {
    saves_pick_folder().await.map(|v| v.as_string().unwrap_or_default()).map_err(message)
}

/// Write a save; the first time this asks for the folder. Returns the folder's name.
pub async fn write(name: &str, text: &str) -> Result<String, String> {
    saves_write(name, text).await.map(|v| v.as_string().unwrap_or_default()).map_err(message)
}

/// Save files in the folder, newest first (none if no folder was picked yet).
pub async fn list() -> Result<Vec<SaveFile>, String> {
    let arr: js_sys::Array = saves_list().await.map_err(message)?.into();
    let get = |o: &JsValue, k: &str| js_sys::Reflect::get(o, &k.into()).ok();
    Ok(arr
        .iter()
        .filter_map(|o| {
            Some(SaveFile {
                name: get(&o, "name")?.as_string()?,
                modified: get(&o, "modified")?.as_f64().unwrap_or(0.0),
                size: get(&o, "size")?.as_f64().unwrap_or(0.0),
            })
        })
        .collect())
}

pub async fn read(name: &str) -> Result<String, String> {
    saves_read(name).await.map_err(message)?.as_string().ok_or_else(|| "not a text file".into())
}

pub async fn delete(name: &str) -> Result<(), String> {
    saves_delete(name).await.map(|_| ()).map_err(message)
}

/// A file name for a save: `Wave 3 - 12 min - 2026-11-28 19.42.05.json` (local time).
pub fn file_name(wave: u32, minutes: u64) -> String {
    let d = js_sys::Date::new_0();
    format!(
        "Wave {wave} - {minutes} min - {:04}-{:02}-{:02} {:02}.{:02}.{:02}.json",
        d.get_full_year(),
        d.get_month() + 1,
        d.get_date(),
        d.get_hours(),
        d.get_minutes(),
        d.get_seconds()
    )
}

/// "28 Nov 19:42" for a file's modified time.
pub fn when(ms: f64) -> String {
    let d = js_sys::Date::new(&JsValue::from_f64(ms));
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!("{} {} {}, {:02}:{:02}", d.get_date(), MONTHS[d.get_month() as usize % 12], d.get_full_year(), d.get_hours(), d.get_minutes())
}
