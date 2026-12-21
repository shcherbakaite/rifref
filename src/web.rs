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

    #[wasm_bindgen(js_namespace = rifref, js_name = decodeImage)]
    fn js_decode_image(data: &[u8], max_side: u32) -> Promise;
    #[wasm_bindgen(js_namespace = rifref, js_name = linkedBoard)]
    fn js_linked_board() -> String;
    #[wasm_bindgen(js_namespace = rifref, js_name = setLinkedBoard)]
    fn js_set_linked_board(id: &str);

    #[wasm_bindgen(js_namespace = ["rifref", "server"], js_name = isAvailable)]
    fn js_server_available() -> bool;
    #[wasm_bindgen(js_namespace = ["rifref", "server"], js_name = list)]
    fn js_server_list() -> Promise;
    #[wasm_bindgen(js_namespace = ["rifref", "server"], js_name = load)]
    fn js_server_load(id: &str) -> Promise;
    #[wasm_bindgen(js_namespace = ["rifref", "server"], js_name = rev)]
    fn js_server_rev(id: &str) -> Promise;
    #[wasm_bindgen(js_namespace = ["rifref", "server"], js_name = missing)]
    fn js_server_missing(keys_json: &str) -> Promise;
    #[wasm_bindgen(js_namespace = ["rifref", "server"], js_name = putAsset)]
    fn js_server_put_asset(key: &str, data: &[u8]) -> Promise;
    #[wasm_bindgen(js_namespace = ["rifref", "server"], js_name = getAssets)]
    fn js_server_get_assets(keys: Array) -> Promise;
    #[wasm_bindgen(js_namespace = ["rifref", "server"], js_name = save)]
    fn js_server_save(id: Option<String>, name: &str, data: &[u8], rev: Option<f64>) -> Promise;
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

// ------------------------------------------------------------- the hosting server

/// Why a save to the server failed.
pub enum ServerSaveError {
    /// Someone else saved the board since it was loaded (or last saved) here.
    Conflict,
    /// The server runs a newer version of the app: this page must be reloaded to save.
    Outdated,
    Other(String),
}

#[derive(Deserialize)]
struct ServerSaved {
    id: String,
    name: String,
    rev: u64,
}

/// Whether the page is served by rifref-server, which can store boards.
pub fn server_available() -> bool {
    js_server_available()
}

/// The boards stored on the server, newest first (same shape as Drive's list).
pub async fn server_list() -> Result<Vec<DriveFile>, String> {
    let v = await_promise(js_server_list()).await?;
    serde_json::from_str(&v.as_string().unwrap_or_default()).map_err(|e| e.to_string())
}

/// A board's bytes, its revision and its name.
pub async fn server_load(id: &str) -> Result<(Vec<u8>, u64, String), String> {
    let v = await_promise(js_server_load(id)).await?;
    let data = Reflect::get(&v, &"data".into())
        .ok()
        .and_then(|d| d.dyn_into::<Uint8Array>().ok())
        .ok_or_else(|| "unexpected reply from the server".to_string())?;
    let rev = Reflect::get(&v, &"rev".into()).ok().and_then(|r| r.as_f64()).unwrap_or(0.0);
    let name = Reflect::get(&v, &"name".into()).ok().and_then(|n| n.as_string()).unwrap_or_default();
    Ok((data.to_vec(), rev as u64, name))
}

#[derive(Deserialize)]
struct RevReply {
    rev: u64,
    #[serde(default)]
    viewers: usize,
}

/// The board's current revision on the server, and how many others have it open.
pub async fn server_rev(id: &str) -> Result<(u64, usize), String> {
    let v = await_promise(js_server_rev(id)).await?;
    let r: RevReply = serde_json::from_str(&v.as_string().unwrap_or_default()).map_err(|e| e.to_string())?;
    Ok((r.rev, r.viewers))
}

/// The server board named in the page address (`#board=<id>`), if any.
pub fn linked_board() -> Option<String> {
    Some(js_linked_board()).filter(|s| !s.is_empty())
}

/// Put the open server board in the page address (empty clears it), so it can be shared.
pub fn set_linked_board(id: &str) {
    js_set_linked_board(id);
}

/// Create (`id` = None) or overwrite a board. With `rev`, the save is refused if the board
/// changed on the server since that revision. Returns its id, name and new revision.
pub async fn server_save(
    id: Option<String>,
    name: &str,
    data: &[u8],
    rev: Option<u64>,
) -> Result<(String, String, u64), ServerSaveError> {
    let v = JsFuture::from(js_server_save(id, name, data, rev.map(|r| r as f64)))
        .await
        .map_err(|e| match error_text(e) {
            m if m == "conflict" => ServerSaveError::Conflict,
            m if m == "outdated" => ServerSaveError::Outdated,
            m => ServerSaveError::Other(m),
        })?;
    let saved: ServerSaved = serde_json::from_str(&v.as_string().unwrap_or_default())
        .map_err(|e| ServerSaveError::Other(e.to_string()))?;
    Ok((saved.id, saved.name, saved.rev))
}

/// Upload the pictures and files a board refers to that the server doesn't have yet.
/// Returns how many bytes were sent.
pub async fn server_upload_assets(assets: &[(String, std::sync::Arc<Vec<u8>>)]) -> Result<usize, String> {
    if assets.is_empty() {
        return Ok(0);
    }
    let keys: Vec<&str> = assets.iter().map(|(k, _)| k.as_str()).collect();
    let json = serde_json::to_string(&keys).map_err(|e| e.to_string())?;
    let v = await_promise(js_server_missing(&json)).await?;
    let missing: std::collections::HashSet<String> =
        serde_json::from_str(&v.as_string().unwrap_or_default()).map_err(|e| e.to_string())?;
    let mut sent = 0;
    for (key, bytes) in assets.iter().filter(|(k, _)| missing.contains(k)) {
        await_promise(js_server_put_asset(key, bytes)).await?;
        sent += bytes.len();
    }
    Ok(sent)
}

/// The bytes the server stores under each of `keys`.
pub async fn server_get_assets(keys: Vec<String>) -> Result<std::collections::HashMap<String, Vec<u8>>, String> {
    if keys.is_empty() {
        return Ok(Default::default());
    }
    let arr = Array::new();
    for k in &keys {
        arr.push(&JsValue::from_str(k));
    }
    let v = await_promise(js_server_get_assets(arr)).await?;
    let list = v.dyn_into::<Array>().map_err(|_| "unexpected reply from the server".to_string())?;
    let mut out = std::collections::HashMap::new();
    for (k, d) in keys.into_iter().zip(list.iter()) {
        let d = d.dyn_into::<Uint8Array>().map_err(|_| "unexpected reply from the server".to_string())?;
        out.insert(k, d.to_vec());
    }
    Ok(out)
}

/// A picture decoded by the browser: RGBA pixels (scaled to fit), and its full size.
pub struct BrowserImage {
    pub width: usize,
    pub height: usize,
    pub orig_width: usize,
    pub orig_height: usize,
    pub rgba: Vec<u8>,
}

/// Decode an encoded picture with the browser (`createImageBitmap`), scaled to fit in
/// `max_side`, honouring its EXIF orientation. Fails for formats the browser doesn't read.
pub async fn decode_image(data: &[u8], max_side: usize) -> Result<BrowserImage, String> {
    let v = await_promise(js_decode_image(data, max_side as u32)).await?;
    let num = |k: &str| Reflect::get(&v, &k.into()).ok().and_then(|x| x.as_f64()).unwrap_or(0.0) as usize;
    let rgba = Reflect::get(&v, &"rgba".into())
        .ok()
        .and_then(|d| d.dyn_into::<Uint8Array>().ok())
        .ok_or_else(|| "unexpected reply from the decoder".to_string())?
        .to_vec();
    let img = BrowserImage {
        width: num("width"),
        height: num("height"),
        orig_width: num("origWidth"),
        orig_height: num("origHeight"),
        rgba,
    };
    if img.width == 0 || img.height == 0 || img.rgba.len() != img.width * img.height * 4 {
        return Err("the browser could not decode this picture".into());
    }
    Ok(img)
}
