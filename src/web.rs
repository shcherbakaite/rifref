//! Bindings to the browser glue in `web/bridge.js` (web build only).

use js_sys::{Array, Promise, Reflect, Uint8Array};
use serde::Deserialize;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = rifref, js_name = setWaker)]
    fn js_set_waker(f: &Closure<dyn Fn()>);
    #[wasm_bindgen(js_namespace = rifref, js_name = pickFiles)]
    fn js_pick_files(accept: &str, multiple: bool) -> Promise;
    #[wasm_bindgen(js_namespace = rifref, js_name = download)]
    fn js_download(name: &str, mime: &str, data: &[u8]);
    #[wasm_bindgen(js_namespace = rifref, js_name = takePasted)]
    fn js_take_pasted() -> JsValue;
    #[wasm_bindgen(js_namespace = rifref, js_name = readClipboard)]
    fn js_read_clipboard() -> Promise;
    #[wasm_bindgen(js_namespace = rifref, js_name = copyPng)]
    fn js_copy_png(data: &[u8]) -> Promise;
    #[wasm_bindgen(js_namespace = rifref, js_name = setDocState)]
    fn js_set_doc_state(title: &str, dirty: bool);

    #[wasm_bindgen(js_namespace = ["rifref", "drive"], js_name = isConfigured)]
    fn js_drive_configured() -> bool;
    #[wasm_bindgen(js_namespace = ["rifref", "drive"], js_name = isBuiltIn)]
    fn js_drive_built_in() -> bool;
    #[wasm_bindgen(js_namespace = ["rifref", "drive"], js_name = setClientId)]
    fn js_drive_set_client_id(id: &str);
    #[wasm_bindgen(js_namespace = ["rifref", "drive"], js_name = isSignedIn)]
    fn js_drive_signed_in() -> bool;
    #[wasm_bindgen(js_namespace = ["rifref", "drive"], js_name = list)]
    fn js_drive_list() -> Promise;
    #[wasm_bindgen(js_namespace = ["rifref", "drive"], js_name = load)]
    fn js_drive_load(id: &str) -> Promise;
    #[wasm_bindgen(js_namespace = ["rifref", "drive"], js_name = save)]
    fn js_drive_save(id: Option<String>, name: &str, data: &[u8]) -> Promise;
    #[wasm_bindgen(js_namespace = ["rifref", "drive"], js_name = signOut)]
    fn js_drive_sign_out();
}

/// A file the user picked, dropped or pasted.
pub struct NamedBytes {
    pub name: String,
    pub data: Vec<u8>,
}

fn error_text(e: JsValue) -> String {
    if let Some(s) = e.as_string() {
        return s;
    }
    if let Some(err) = e.dyn_ref::<js_sys::Error>() {
        return String::from(err.message());
    }
    format!("{e:?}")
}

async fn await_promise(p: Promise) -> Result<JsValue, String> {
    JsFuture::from(p).await.map_err(error_text)
}

/// Read `[{name, data: Uint8Array}]`.
fn named_bytes(v: &JsValue) -> Vec<NamedBytes> {
    let Some(arr) = v.dyn_ref::<Array>() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|f| {
            let name = Reflect::get(&f, &"name".into()).ok()?.as_string()?;
            let data = Reflect::get(&f, &"data".into())
                .ok()?
                .dyn_into::<Uint8Array>()
                .ok()?;
            Some(NamedBytes {
                name,
                data: data.to_vec(),
            })
        })
        .collect()
}

/// Let the page wake the app up (repaint) when something arrives outside egui's own events,
/// such as pasted images.
pub fn set_waker(ctx: eframe::egui::Context) {
    let f = Closure::<dyn Fn()>::new(move || ctx.request_repaint());
    js_set_waker(&f);
    // Lives as long as the page.
    f.forget();
}

/// Show the browser's file picker. An empty list means the user cancelled.
pub async fn pick_files(accept: &str, multiple: bool) -> Result<Vec<NamedBytes>, String> {
    let v = await_promise(js_pick_files(accept, multiple)).await?;
    Ok(named_bytes(&v))
}

/// Hand `data` to the browser as a download called `name`.
pub fn download(name: &str, mime: &str, data: &[u8]) {
    js_download(name, mime, data);
}

/// Images pasted with Ctrl+V or read by [`read_clipboard`] since the last call.
pub fn take_pasted() -> Vec<NamedBytes> {
    named_bytes(&js_take_pasted())
}

/// Read images from the clipboard; they arrive through [`take_pasted`]. Returns how many.
pub async fn read_clipboard() -> Result<usize, String> {
    let v = await_promise(js_read_clipboard()).await?;
    Ok(v.as_f64().unwrap_or(0.0) as usize)
}

pub async fn copy_png(png: Vec<u8>) -> Result<(), String> {
    await_promise(js_copy_png(&png)).await.map(|_| ())
}

/// The tab title, and whether leaving the page should warn about unsaved changes.
pub fn set_doc_state(title: &str, dirty: bool) {
    js_set_doc_state(title, dirty);
}

// ------------------------------------------------------------------ Google Drive

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveFile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub modified_time: String,
    /// Bytes, as a decimal string (that's how Drive reports it).
    #[serde(default)]
    pub size: Option<String>,
}

#[derive(Deserialize)]
struct Saved {
    id: String,
    name: String,
}

/// Whether a Google OAuth client ID is set (in the page, or entered by the user).
pub fn drive_configured() -> bool {
    js_drive_configured()
}

/// Whether the client ID comes with the page (rather than being entered in the app).
pub fn drive_built_in() -> bool {
    js_drive_built_in()
}

/// Remember a client ID in this browser (empty clears it).
pub fn drive_set_client_id(id: &str) {
    js_drive_set_client_id(id);
}

pub fn drive_signed_in() -> bool {
    js_drive_signed_in()
}

pub fn drive_sign_out() {
    js_drive_sign_out();
}

/// The boards RifRef saved to Drive, newest first. Signs in if needed.
pub async fn drive_list() -> Result<Vec<DriveFile>, String> {
    let v = await_promise(js_drive_list()).await?;
    let json = v.as_string().unwrap_or_default();
    serde_json::from_str(&json).map_err(|e| e.to_string())
}

pub async fn drive_load(id: &str) -> Result<Vec<u8>, String> {
    let v = await_promise(js_drive_load(id)).await?;
    v.dyn_into::<Uint8Array>()
        .map(|a| a.to_vec())
        .map_err(|_| "unexpected reply from Google Drive".to_string())
}

/// Create (`id` = None) or overwrite a board file. Returns its id and name.
pub async fn drive_save(
    id: Option<String>,
    name: &str,
    data: &[u8],
) -> Result<(String, String), String> {
    let v = await_promise(js_drive_save(id, name, data)).await?;
    let saved: Saved =
        serde_json::from_str(&v.as_string().unwrap_or_default()).map_err(|e| e.to_string())?;
    Ok((saved.id, saved.name))
}
