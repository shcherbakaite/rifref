//! The web build's side of the app: boards saved to Google Drive, the hosting server (or
//! downloaded), files
//! picked, dropped and pasted in the browser, and PDF exports handed over as downloads.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Align2, Color32, Id, Order, Pos2, RichText, Vec2};

use super::{App, Drag, ExportSet, Pending, Snapshot, LAST_BOARD_KEY};
use crate::export;
use crate::item::{Content, FileAsset, Group, ImageAsset, Item, Link};
use crate::loader::{self, Decoded, LoadMsg, NamedFile};
use crate::merge;
use crate::pdf;
use crate::scene::{self, Location, SceneFile};
use crate::task;
use crate::web::{self, DriveFile, NamedBytes, ServerSaveError};


/// A board to open, once unsaved changes are dealt with.
pub(super) enum OpenReq {
    /// A board file dropped on the page.
    Bytes(NamedBytes),
    /// A board in Google Drive.
    Drive { id: String, name: String },
    /// A board stored on the hosting server.
    Server { id: String, name: String },
}

/// Replies from browser and Google Drive requests.
enum WebMsg {
    /// Files picked for import, or (`attach`) to attach as they are.
    Files {
        files: Vec<NamedBytes>,
        at: Pos2,
        attach: bool,
    },
    /// A board file picked in the Open dialog.
    BoardFile(NamedBytes),
    DriveList(Result<Vec<DriveFile>, String>),
    DriveLoaded {
        id: String,
        name: String,
        result: Result<Vec<u8>, String>,
    },
    DriveSaved {
        result: Result<(String, String), String>,
        /// What to do after a successful save (from the unsaved-changes prompt).
        then: Option<Pending>,
    },
    ServerList(Result<Vec<DriveFile>, String>),
    ServerLoaded {
        id: String,
        name: String,
        result: Result<ServerBoard, String>,
    },
    /// A new board saved to the server; `base` is what was saved.
    ServerSaved {
        name: String,
        base: SyncBase,
        result: Result<(String, String, u64), ServerSaveError>,
        then: Option<Pending>,
    },
    /// The open server board's revision and how many others have it open.
    SyncPolled { id: String, result: Result<(u64, usize), String> },
    /// Someone else's newer version of the open server board.
    SyncFetched { id: String, result: Result<ServerBoard, String> },
    /// An automatic save of the open server board; `base` is what was saved.
    SyncSaved { id: String, base: SyncBase, result: Result<(String, String, u64), ServerSaveError> },
    /// A picture from the background queue, decoded (or not).
    Picture { epoch: u64, hash: u64, result: Result<Decoded, String> },
    Status(String),
}

/// A board read from the server: its bytes, revision, name, and the pictures and files it
/// refers to (by asset key).
type ServerBoard = (Vec<u8>, u64, String, HashMap<String, Vec<u8>>);

/// Read a board and the stored pictures and files it refers to, except pictures whose hash
/// is in `known` (already on the board here).
async fn load_server_board(id: &str, known: HashSet<u64>) -> Result<ServerBoard, String> {
    let (bytes, rev, name) = web::server_load(id).await?;
    // Pictures are fetched later, while the board is already on screen; only
    // attachments and 3D models are needed to show it.
    let (_images, mut keys) = scene::asset_refs(&bytes)?;
    let _ = known;
    keys.sort();
    keys.dedup();
    let assets = web::server_get_assets(keys).await?;
    Ok((bytes, rev, name, assets))
}

/// The board as it was at a revision on the server: the common base for merging.
pub(super) struct SyncBase {
    snap: Snapshot,
    background: Color32,
    grid: bool,
    grid_size: f32,
}

enum SyncOp {
    Polling,
    Fetching,
    Saving,
}

/// Someone else's version of the open board, decoded and ready to merge.
pub(super) struct Remote {
    scene: SceneFile,
    pics: Pictures,
    files: Vec<Arc<Vec<u8>>>,
    rev: u64,
}

/// A board's pictures as the loader hands them over, not decoded yet: by index, their
/// hash, encoded length, and bytes (empty when they are to be fetched from the server, or
/// the board already has them).
pub(super) struct Pictures {
    pub(super) hashes: Vec<u64>,
    pub(super) lens: Vec<usize>,
    pub(super) raw: Vec<Vec<u8>>,
}

enum PicSource {
    Bytes(Arc<Vec<u8>>),
    /// Stored on the server under this key.
    Server(String),
}

/// A picture to fetch and decode while its placeholder is on the board.
struct PicJob {
    hash: u64,
    name: String,
    source: PicSource,
}

/// Pictures loading in the background (see `pump_pictures`).
#[derive(Default)]
struct PicLoad {
    queue: Vec<PicJob>,
    in_flight: usize,
    total: usize,
    done: usize,
    failed: usize,
    /// Bumped when another board opens, so late results for the old one are dropped.
    epoch: u64,
    /// The grey texture placeholders show.
    placeholder: Option<egui::TextureHandle>,
}

const OUTDATED: &str = "RifRef was updated: reload the page to keep saving";

/// Pictures fetched and decoded at once.
const PICTURES_IN_FLIGHT: usize = 4;

/// Live editing of the open server board: it saves itself shortly after each change, and
/// changes other people save are merged in as they arrive.
#[derive(Default)]
struct LiveSync {
    /// The board and the server revision `base` is.
    board: Option<(String, u64)>,
    base: Option<SyncBase>,
    op: Option<SyncOp>,
    /// A board being opened from the server, and its revision.
    opening: Option<(String, u64)>,
    /// `ctx` times: last check for others' saves, last change seen here, earliest retry.
    polled: f64,
    edits_seen: u64,
    edits_at: f64,
    retry_at: f64,
    /// Others with the board open.
    viewers: usize,
    error: Option<String>,
    /// Their version, held back until the current drag or text edit is finished.
    deferred: Option<Remote>,
    /// Save right away (Ctrl+S), then do `then`.
    save_now: bool,
    then: Option<Pending>,
    /// Renamed here and not saved yet: keep this name over the server's.
    renamed: bool,
}

/// A board that was open last time.
#[derive(Clone, Debug, PartialEq)]
enum LastBoard {
    Drive { id: String, name: String },
    Server { id: String, name: String },
}

struct SaveDialog {
    name: String,
    then: Option<Pending>,
}

pub(super) struct WebState {
    tx: Sender<WebMsg>,
    rx: Receiver<WebMsg>,
    /// The Google Drive request in progress, for the status line.
    busy: Option<&'static str>,
    open_dialog: bool,
    save_dialog: Option<SaveDialog>,
    /// The Rename dialog's text, while it's open.
    rename: Option<String>,
    /// Boards found in Drive (None until listed).
    drive_files: Option<Vec<DriveFile>>,
    drive_error: Option<String>,
    /// Client ID being typed in the Drive setup field.
    client_id: String,
    /// The board that was open last time, offered on an empty board.
    reopen: Option<LastBoard>,
    /// Boards on the hosting server (None until listed).
    server_files: Option<Vec<DriveFile>>,
    server_error: Option<String>,
    sync: LiveSync,
    pics: PicLoad,
    /// A board named in the page address (`#board=<id>`), to open once the server answers.
    linked: Option<String>,
    /// The address last written for the open board.
    hash: String,
    /// The start panel (shared boards) was closed, or a board was opened.
    start_closed: bool,
    /// Name typed for a new shared board.
    new_name: String,
    /// Title and dirty flag last given to the page.
    doc_state: (String, bool),
}

impl WebState {
    pub(super) fn new(cc: &eframe::CreationContext<'_>) -> Self {
        web::set_waker(cc.egui_ctx.clone());
        let storage = cc.storage;
        let (tx, rx) = channel();
        let reopen = storage
            .and_then(|s| s.get_string(LAST_BOARD_KEY))
            .and_then(|v| parse_last_board(&v));
        Self {
            tx,
            rx,
            busy: None,
            open_dialog: false,
            save_dialog: None,
            rename: None,
            drive_files: None,
            drive_error: None,
            client_id: String::new(),
            reopen,
            server_files: None,
            server_error: None,
            sync: LiveSync::default(),
            pics: PicLoad::default(),
            linked: web::linked_board(),
            hash: String::new(),
            start_closed: false,
            new_name: String::new(),
            doc_state: (String::new(), false),
        }
    }

    pub(super) fn busy(&self) -> Option<&'static str> {
        self.busy
    }
}

/// What eframe storage keeps for the board that was open: `drive\n<id>\n<name>` or
/// `server\n<id>\n<name>`.
pub(super) fn last_board_value(location: Option<&Location>) -> String {
    match location {
        Some(Location::Drive { id, name }) => format!("drive\n{id}\n{name}"),
        Some(Location::Server { id, name }) => format!("server\n{id}\n{name}"),
        _ => String::new(),
    }
}

fn parse_last_board(v: &str) -> Option<LastBoard> {
    let mut parts = v.splitn(3, '\n');
    match (parts.next(), parts.next(), parts.next()) {
        (Some("drive"), Some(id), Some(name)) if !id.is_empty() => {
            Some(LastBoard::Drive { id: id.into(), name: name.into() })
        }
        (Some("server"), Some(id), Some(name)) if !id.is_empty() => {
            Some(LastBoard::Server { id: id.into(), name: name.into() })
        }
        _ => None,
    }
}

/// `name` with the board extension added if it has none.
fn board_file_name(name: &str) -> String {
    let name = name.trim();
    let name = if name.is_empty() { "board" } else { name };
    if scene::is_scene_name(name) {
        name.to_string()
    } else {
        format!("{name}.{}", scene::EXTENSION)
    }
}

fn spawn_request<F>(ctx: &egui::Context, tx: &Sender<WebMsg>, fut: F)
where
    F: std::future::Future<Output = Option<WebMsg>> + 'static,
{
    let (ctx, tx) = (ctx.clone(), tx.clone());
    wasm_bindgen_futures::spawn_local(async move {
        if let Some(msg) = fut.await {
            let _ = tx.send(msg);
            ctx.request_repaint();
        }
    });
}

impl App {
    /// Per-frame web work: replies, pasted images, dialogs and the page title.
    pub(super) fn web_frame(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.web.rx.try_recv() {
            self.handle_web_msg(ctx, msg);
        }
        let pasted = web::take_pasted();
        if !pasted.is_empty() {
            let at = self.cursor_world(ctx);
            self.load_named_files(ctx, pasted, at);
        }
        self.open_linked(ctx);
        self.pump_pictures(ctx);
        self.sync_frame(ctx);
        self.reopen_prompt(ctx);
        self.open_dialog(ctx);
        self.save_dialog(ctx);
        self.rename_dialog(ctx);
    }

    fn handle_web_msg(&mut self, ctx: &egui::Context, msg: WebMsg) {
        match msg {
            WebMsg::Files { files, at, attach: false } => self.load_named_files(ctx, files, at),
            WebMsg::Files { files, at, attach: true } => self.attach_named(files, at),
            WebMsg::BoardFile(file) => self.open_board(ctx, Some(OpenReq::Bytes(file))),
            WebMsg::DriveList(result) => {
                self.web.busy = None;
                match result {
                    Ok(files) => {
                        self.web.drive_files = Some(files);
                        self.web.drive_error = None;
                    }
                    Err(e) => self.web.drive_error = Some(e),
                }
            }
            WebMsg::DriveLoaded { id, name, result } => {
                self.web.busy = None;
                match result {
                    Ok(bytes) => {
                        self.loading += 1;
                        loader::load_scene_bytes(
                            Location::Drive { id, name },
                            bytes,
                            Self::max_side(ctx),
                            self.tx.clone(),
                            ctx.clone(),
                        );
                    }
                    Err(e) => self.set_status(ctx, format!("Could not open {name}: {e}")),
                }
            }
            WebMsg::DriveSaved { result, then } => {
                self.web.busy = None;
                match result {
                    Ok((id, name)) => {
                        self.set_status(ctx, format!("Saved {name} to Google Drive"));
                        self.location = Some(Location::Drive { id, name });
                        self.web.drive_files = None;
                        if let Some(p) = then {
                            self.pending = Some(p);
                            self.proceed(ctx);
                        }
                    }
                    Err(e) => {
                        // The board was marked saved when the upload started.
                        self.dirty = true;
                        self.set_status(ctx, format!("Save failed: {e}"));
                    }
                }
            }
            WebMsg::ServerList(result) => {
                self.web.busy = None;
                match result {
                    Ok(files) => {
                        self.web.server_files = Some(files);
                        self.web.server_error = None;
                    }
                    Err(e) => self.web.server_error = Some(e),
                }
            }
            WebMsg::ServerLoaded { id, name, result } => {
                self.web.busy = None;
                match result {
                    Ok((bytes, rev, saved_name, assets)) => {
                        self.web.sync.opening = Some((id.clone(), rev));
                        let name = if saved_name.is_empty() { name } else { saved_name };
                        self.loading += 1;
                        loader::load_scene_with_assets(
                            Location::Server { id, name },
                            bytes,
                            assets,
                            Self::max_side(ctx),
                            self.tx.clone(),
                            ctx.clone(),
                        );
                    }
                    Err(e) => self.set_status(ctx, format!("Could not open {name}: {e}")),
                }
            }
            WebMsg::ServerSaved { name, result, then, base } => {
                self.web.busy = None;
                match result {
                    Ok((id, name, rev)) => {
                        self.set_status(ctx, format!("Saved {name} to the server · changes now save automatically"));
                        self.location = Some(Location::Server { id: id.clone(), name });
                        self.web.server_files = None;
                        self.sync_start(ctx, id, rev, base);
                        if let Some(p) = then {
                            self.pending = Some(p);
                            self.proceed(ctx);
                        }
                    }
                    Err(e) => {
                        self.touch();
                        let e = match e {
                            ServerSaveError::Conflict => "conflict".to_string(),
                            ServerSaveError::Outdated => OUTDATED.to_string(),
                            ServerSaveError::Other(e) => e,
                        };
                        self.set_status(ctx, format!("Save failed for {name}: {e}"));
                    }
                }
            }
            WebMsg::SyncPolled { id, result } => self.sync_polled(ctx, id, result),
            WebMsg::SyncFetched { id, result } => self.sync_fetched(ctx, id, result),
            WebMsg::SyncSaved { id, base, result } => self.sync_saved(ctx, id, base, result),
            WebMsg::Picture { epoch, hash, result } => self.picture_loaded(ctx, epoch, hash, result),
            WebMsg::Status(s) => self.set_status(ctx, s),
        }
    }

    // ------------------------------------------------------------- loading

    /// Route files by type: boards open, PDFs show the page picker, pictures are placed as
    /// images and anything else is attached.
    fn load_named_files(&mut self, ctx: &egui::Context, files: Vec<NamedBytes>, at: Pos2) {
        let mut images = Vec::new();
        let mut others = Vec::new();
        let mut models = Vec::new();
        let mut board = None;
        for f in files {
            if scene::is_scene_name(&f.name) {
                board.get_or_insert(f);
            } else if pdf::is_pdf_name(&f.name) {
                self.loading += 1;
                pdf::open_bytes(f.name, f.data, at, self.tx.clone(), ctx.clone());
            } else if crate::model::is_model_name(&f.name) {
                models.push(NamedFile { name: f.name, bytes: f.data });
            } else if loader::is_image_name(&f.name) {
                images.push((f.name, Ok(f.data)));
            } else {
                others.push(f);
            }
        }
        self.attach_named(others, at);
        if !models.is_empty() {
            let (models, errors) = loader::parse_models(models);
            if !errors.is_empty() {
                self.set_status(ctx, format!("Failed to load: {}", errors.join("; ")));
            }
            self.place_models(models, at);
        }
        if !images.is_empty() {
            self.loading += 1;
            loader::load_named(
                images,
                at,
                Self::max_side(ctx),
                self.tx.clone(),
                ctx.clone(),
            );
        }
        if let Some(b) = board {
            self.request(ctx, Pending::Open(Some(OpenReq::Bytes(b))));
        }
    }

    /// Attach files to the board as they are.
    fn attach_named(&mut self, files: Vec<NamedBytes>, at: Pos2) {
        let files = files
            .into_iter()
            .map(|f| NamedFile { name: f.name, bytes: f.data })
            .collect();
        self.place_files(files, at);
    }

    pub(super) fn import_dialog(&mut self, ctx: &egui::Context) {
        self.pick_files(ctx, false);
    }

    /// Pick files of any type to attach to the board as they are.
    pub(super) fn attach_dialog(&mut self, ctx: &egui::Context) {
        self.pick_files(ctx, true);
    }

    fn pick_files(&mut self, ctx: &egui::Context, attach: bool) {
        let at = self.s2w(self.canvas_rect.center());
        let accept = if attach {
            ""
        } else {
            "image/*,.png,.jpg,.jpeg,.gif,.webp,.bmp,.tif,.tiff,.ico,.tga,.pdf,application/pdf,.stl"
        };
        spawn_request(ctx, &self.web.tx, async move {
            Some(match web::pick_files(accept, true).await {
                Ok(files) if files.is_empty() => return None,
                Ok(files) => WebMsg::Files { files, at, attach },
                Err(e) => WebMsg::Status(format!("Could not read the files: {e}")),
            })
        });
    }

    /// Attachments can't be opened from a web page: download the file instead.
    pub(super) fn open_attachment(&mut self, ctx: &egui::Context, f: &FileAsset) {
        self.save_attachment(ctx, f);
    }

    pub(super) fn save_attachment(&mut self, ctx: &egui::Context, f: &FileAsset) {
        web::download(&f.name, "application/octet-stream", &f.bytes);
        self.set_status(ctx, format!("Downloaded {}", f.name));
    }

    pub(super) fn handle_dropped(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
        let files: Vec<NamedBytes> = dropped
            .into_iter()
            .filter_map(|f| {
                Some(NamedBytes {
                    data: f.bytes?.to_vec(),
                    name: f.name,
                })
            })
            .collect();
        if !files.is_empty() {
            let at = self.cursor_world(ctx);
            self.load_named_files(ctx, files, at);
        }
    }

    // ----------------------------------------------------------- clipboard

    /// Ctrl+V images and files arrive by themselves (see `web_frame`), and pasted text becomes
    /// a text box. The menu's Paste reads the clipboard, which the browser may ask permission for.
    pub(super) fn paste(&mut self, ctx: &egui::Context, text: Option<String>) {
        if let Some(text) = text {
            if !text.trim().is_empty() {
                let at = self.cursor_world(ctx);
                self.add_text_with(Some(ctx), at, text, None, Some(super::PASTE_WRAP));
            }
            return;
        }
        spawn_request(ctx, &self.web.tx, async {
            match web::read_clipboard().await {
                Ok(0) => Some(WebMsg::Status(
                    "Nothing to paste: the clipboard has no image".into(),
                )),
                Ok(_) => None,
                Err(e) => Some(WebMsg::Status(format!("Paste failed: {e}"))),
            }
        });
    }

    /// Copies the first selected image (cropped), or the selected note's text, to the clipboard.
    pub(super) fn copy(&mut self, ctx: &egui::Context) -> bool {
        let png = match self.selected_image_pixels() {
            None => return self.copy_note_text(ctx),
            Some(Err(e)) => Err(e),
            Some(Ok(rgba)) => {
                let mut png = std::io::Cursor::new(Vec::new());
                rgba.write_to(&mut png, image::ImageFormat::Png)
                    .map(|()| png.into_inner())
                    .map_err(|e| e.to_string())
            }
        };
        let png = match png {
            Ok(p) => p,
            Err(e) => {
                self.set_status(ctx, format!("Copy failed: {e}"));
                return false;
            }
        };
        spawn_request(ctx, &self.web.tx, async move {
            Some(WebMsg::Status(match web::copy_png(png).await {
                Ok(()) => "Copied to clipboard".into(),
                Err(e) => format!("Copy failed: {e}"),
            }))
        });
        true
    }

    // ------------------------------------------------------- open and save

    /// Open `req`, or show the Open dialog.
    pub(super) fn open_board(&mut self, ctx: &egui::Context, req: Option<OpenReq>) {
        match req {
            None => {
                self.web.open_dialog = true;
                if self.web.drive_files.is_none() && web::drive_signed_in() {
                    self.list_drive(ctx);
                } else if web::server_available() {
                    self.list_server(ctx);
                }
            }
            Some(OpenReq::Bytes(f)) => {
                self.loading += 1;
                loader::load_scene_bytes(
                    Location::Upload { name: f.name },
                    f.data,
                    Self::max_side(ctx),
                    self.tx.clone(),
                    ctx.clone(),
                );
            }
            Some(OpenReq::Drive { id, name }) => {
                self.web.busy = Some("opening from Google Drive…");
                let tx = self.web.tx.clone();
                spawn_request(ctx, &tx, async move {
                    let result = web::drive_load(&id).await;
                    Some(WebMsg::DriveLoaded { id, name, result })
                });
            }
            Some(OpenReq::Server { id, name }) => {
                self.web.busy = Some("opening from the server…");
                let tx = self.web.tx.clone();
                spawn_request(ctx, &tx, async move {
                    let result = load_server_board(&id, HashSet::new()).await;
                    Some(WebMsg::ServerLoaded { id, name, result })
                });
            }
        }
    }

    fn list_server(&mut self, ctx: &egui::Context) {
        self.web.busy = Some("listing boards on the server…");
        self.web.server_error = None;
        spawn_request(ctx, &self.web.tx, async {
            Some(WebMsg::ServerList(web::server_list().await))
        });
    }

    fn list_drive(&mut self, ctx: &egui::Context) {
        self.web.busy = Some("listing Google Drive…");
        self.web.drive_error = None;
        spawn_request(ctx, &self.web.tx, async {
            Some(WebMsg::DriveList(web::drive_list().await))
        });
    }

    /// Save: straight back to Drive when the board came from there, otherwise ask.
    pub(super) fn save_board(&mut self, ctx: &egui::Context, save_as: bool) {
        self.save_then(ctx, save_as, None);
    }

    /// Save, then carry on with `then` once the board is safely stored.
    pub(super) fn save_then(&mut self, ctx: &egui::Context, save_as: bool, then: Option<Pending>) {
        self.finish_crop();
        if self.web.busy.is_some() {
            self.set_status(ctx, "Still busy loading or saving; try again in a moment");
            return;
        }
        match (&self.location, save_as) {
            (Some(Location::Drive { id, name }), false) => {
                let (id, name) = (id.clone(), name.clone());
                self.save_to_drive(ctx, Some(id), name, then);
            }
            (Some(Location::Server { .. }), false) => {
                // Server boards save themselves; this just doesn't wait for the pause.
                self.web.sync.save_now = true;
                self.web.sync.then = then;
            }
            _ => {
                let name = self
                    .location
                    .as_ref()
                    .map(Location::stem)
                    .unwrap_or_else(|| "board".into());
                self.web.save_dialog = Some(SaveDialog { name, then });
            }
        }
    }

    fn save_to_drive(
        &mut self,
        ctx: &egui::Context,
        id: Option<String>,
        name: String,
        then: Option<Pending>,
    ) {
        if self.pictures_loading(ctx) {
            return;
        }
        let bytes = match scene::to_bytes(&self.build_scene()) {
            Ok(b) => b,
            Err(e) => {
                self.set_status(ctx, format!("Save failed: {e}"));
                return;
            }
        };
        // Edits made while the upload runs mark the board unsaved again.
        self.dirty = false;
        self.web.busy = Some("saving to Google Drive…");
        spawn_request(ctx, &self.web.tx, async move {
            let result = web::drive_save(id, &name, &bytes).await;
            Some(WebMsg::DriveSaved { result, then })
        });
    }

    /// Save the board to the server as a new shared board. From then on it saves itself.
    fn save_to_server(&mut self, ctx: &egui::Context, name: String, then: Option<Pending>) {
        let mut assets = Vec::new();
        let bytes = match scene::to_bytes(&self.build_scene_with(Some(&mut assets))) {
            Ok(b) => b,
            Err(e) => {
                self.set_status(ctx, format!("Save failed: {e}"));
                return;
            }
        };
        let base = self.sync_base_now();
        self.dirty = false;
        self.web.busy = Some("saving to the server…");
        spawn_request(ctx, &self.web.tx, async move {
            let result = match web::server_upload_assets(&assets).await {
                Ok(_) => web::server_save(None, &name, &bytes, None).await,
                Err(e) => Err(ServerSaveError::Other(e)),
            };
            Some(WebMsg::ServerSaved { name, base, result, then })
        });
    }

    fn download_board(&mut self, ctx: &egui::Context, name: String, then: Option<Pending>) {
        if self.pictures_loading(ctx) {
            return;
        }
        match scene::to_bytes(&self.build_scene()) {
            Ok(bytes) => {
                web::download(&name, "application/json", &bytes);
                self.set_status(ctx, format!("Downloaded {name}"));
                self.location = Some(Location::Upload { name });
                self.dirty = false;
                if let Some(p) = then {
                    self.pending = Some(p);
                    self.proceed(ctx);
                }
            }
            Err(e) => self.set_status(ctx, format!("Save failed: {e}")),
        }
    }

    // ---------------------------------------------------------------- export

    /// Render the active set as a PDF and download it.
    pub(super) fn start_export(&mut self, ctx: &egui::Context) {
        if self.pictures_loading(ctx) {
            return;
        }
        if self.active_set().regions.is_empty() {
            self.set_status(ctx, "Drag on the board to choose what to export");
            return;
        }
        let set = self.active_set().clone();
        let name = self.export_file_name(&set);
        self.export_mode = false;
        self.download_pdfs(ctx, vec![(name, set)]);
    }

    /// Download every set that has pages as its own PDF.
    pub(super) fn start_export_all(&mut self, ctx: &egui::Context) {
        if self.pictures_loading(ctx) {
            return;
        }
        let sets: Vec<ExportSet> = self
            .export_sets
            .iter()
            .filter(|s| !s.regions.is_empty())
            .cloned()
            .collect();
        if sets.is_empty() {
            self.set_status(ctx, "No set has any pages yet");
            return;
        }
        let names = self.export_all_file_names(&sets);
        self.export_mode = false;
        self.download_pdfs(ctx, names.into_iter().zip(sets).collect());
    }

    fn download_pdfs(&mut self, ctx: &egui::Context, jobs: Vec<(String, ExportSet)>) {
        let board = std::sync::Arc::new(self.export_board());
        for (name, set) in jobs {
            self.exporting += 1;
            let (board, tx, ctx) = (board.clone(), self.tx.clone(), ctx.clone());
            task::spawn(move || {
                let pages = set.regions.len();
                let pdf = export::render(&board, &set.regions, &set.opts);
                let file = format!("{name}.pdf");
                web::download(&file, "application/pdf", &pdf);
                let s = if pages == 1 { "" } else { "s" };
                let _ = tx.send(LoadMsg::Exported(Ok(format!(
                    "Exported {pages} page{s} to {file}"
                ))));
                ctx.request_repaint();
            });
        }
    }

    // --------------------------------------------------------------- title

    pub(super) fn update_title(&mut self, _ctx: &egui::Context) {
        let name = self
            .location
            .as_ref()
            .map(Location::file_name)
            .unwrap_or_else(|| "Untitled".into());
        let title = format!("{name}{} — RifRef", if self.dirty { "*" } else { "" });
        // Leaving mid-upload would lose the save too.
        let guard = self.dirty || self.web.busy.is_some();
        if self.web.doc_state != (title.clone(), guard) {
            web::set_doc_state(&title, guard);
            self.web.doc_state = (title, guard);
        }
    }

    // ------------------------------------------------------------- dialogs

    /// On an empty board, offer the Drive board that was open last time.
    fn reopen_prompt(&mut self, ctx: &egui::Context) {
        if !self.items.is_empty() || self.location.is_some() || self.loading > 0 {
            self.web.reopen = None;
        }
        // Served by rifref-server: the start panel lists the shared boards instead.
        if web::server_available() {
            self.start_panel(ctx);
            return;
        }
        let Some(last) = self.web.reopen.clone() else {
            return;
        };
        let (name, from, req) = match last {
            LastBoard::Drive { id, name } => {
                if !web::drive_configured() {
                    return;
                }
                (name.clone(), "Google Drive", OpenReq::Drive { id, name })
            }
            LastBoard::Server { id, name } => {
                if !web::server_available() {
                    return;
                }
                (name.clone(), "the server", OpenReq::Server { id, name })
            }
        };
        let mut open = false;
        let mut dismiss = false;
        egui::Area::new(Id::new("reopen"))
            // Below the empty-board hint.
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, ctx.content_rect().center().y + 70.0))
            .order(Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label(format!("Last time you had “{name}” open."));
                    ui.horizontal(|ui| {
                        open = ui.button(format!("Reopen from {from}")).clicked();
                        dismiss = ui.button("Start a new board").clicked();
                    });
                });
            });
        if open {
            self.web.reopen = None;
            self.request(ctx, Pending::Open(Some(req)));
        } else if dismiss {
            self.web.reopen = None;
        }
    }

    /// On an empty board served by rifref-server: the shared boards, and a new one.
    fn start_panel(&mut self, ctx: &egui::Context) {
        if self.web.start_closed
            || self.web.linked.is_some()
            || !self.items.is_empty()
            || self.location.is_some()
            || self.loading > 0
            || self.web.open_dialog
            || self.web.save_dialog.is_some()
        {
            return;
        }
        if self.web.server_files.is_none() && self.web.server_error.is_none() && self.web.busy.is_none() {
            self.list_server(ctx);
        }
        let mut open: Option<OpenReq> = None;
        let mut create = false;
        let mut close = false;
        let mut more = false;
        egui::Area::new(Id::new("start-panel"))
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .order(Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).inner_margin(14.0).show(ui, |ui| {
                    ui.set_width(380.0);
                    ui.heading("Shared boards");
                    ui.label(
                        RichText::new("Boards here are shared with everyone who uses this site, and changes appear for everyone as they're made.")
                            .small()
                            .weak(),
                    );
                    ui.add_space(6.0);
                    if let Some(LastBoard::Server { id, name }) = &self.web.reopen {
                        if ui.button(format!("Reopen “{name}”")).clicked() {
                            open = Some(OpenReq::Server { id: id.clone(), name: name.clone() });
                        }
                        ui.add_space(4.0);
                    }
                    if let Some(e) = &self.web.server_error {
                        ui.colored_label(Color32::from_rgb(235, 100, 90), e);
                    }
                    match &self.web.server_files {
                        None => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Loading…");
                            });
                        }
                        Some(files) if files.is_empty() => {
                            ui.label("No shared boards yet: create the first one.");
                        }
                        Some(files) => {
                            egui::ScrollArea::vertical().id_salt("start-files").max_height(300.0).show(ui, |ui| {
                                ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                                    for f in files.iter().take(30) {
                                        let when = f.modified_time.get(..16).unwrap_or("").replace('T', " ");
                                        let stem = f.name.rsplit_once('.').map_or(f.name.as_str(), |(s, _)| s);
                                        if ui.add(egui::Button::selectable(false, format!("{stem}\n{when}"))).clicked() {
                                            open = Some(OpenReq::Server { id: f.id.clone(), name: f.name.clone() });
                                        }
                                    }
                                });
                            });
                            if files.len() > 30 && ui.small_button("All boards…").clicked() {
                                more = true;
                            }
                        }
                    }
                    ui.add_space(8.0);
                    ui.separator();
                    ui.horizontal(|ui| {
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut self.web.new_name)
                                .hint_text("New board name")
                                .desired_width(220.0),
                        );
                        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if ui.button("Create").clicked() || enter {
                            create = true;
                        }
                    });
                    ui.add_space(4.0);
                    if ui
                        .small_button("Work without saving")
                        .on_hover_text("Start on an empty board; save it later with Ctrl+S")
                        .clicked()
                    {
                        close = true;
                    }
                });
            });
        if let Some(req) = open {
            self.web.start_closed = true;
            self.web.reopen = None;
            self.request(ctx, Pending::Open(Some(req)));
        } else if more {
            self.open_board(ctx, None);
        } else if create {
            let name = board_file_name(&std::mem::take(&mut self.web.new_name));
            self.web.start_closed = true;
            self.save_to_server(ctx, name, None);
        } else if close {
            self.web.start_closed = true;
        }
    }

    /// Entering a Google OAuth client ID, when the site doesn't come with one.
    fn drive_setup(&mut self, ui: &mut egui::Ui) {
        ui.label("Google Drive isn't set up for this site yet.");
        ui.label(
            RichText::new(
                "Paste an OAuth client ID (type “Web application”, with this site as an \
                 authorized JavaScript origin). See the README for the steps.",
            )
            .small()
            .weak(),
        );
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.web.client_id)
                    .hint_text("…apps.googleusercontent.com")
                    .desired_width(260.0),
            );
            let id = self.web.client_id.trim().to_string();
            if ui
                .add_enabled(!id.is_empty(), egui::Button::new("Use"))
                .clicked()
            {
                web::drive_set_client_id(&id);
                self.web.client_id.clear();
            }
        });
    }

    fn open_dialog(&mut self, ctx: &egui::Context) {
        if !self.web.open_dialog {
            return;
        }
        let mut close = false;
        let mut chosen: Option<DriveFile> = None;
        let mut pick_file = false;
        let mut list = false;
        let mut sign_out = false;
        let mut forget_id = false;
        let mut chosen_server: Option<DriveFile> = None;
        let mut list_server = false;
        let resp = egui::Modal::new(Id::new("open-board")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Open board");
            ui.add_space(6.0);
            if ui.button("Open a file from this computer…").clicked() {
                pick_file = true;
            }
            ui.add_space(6.0);
            if web::server_available() {
                ui.separator();
                ui.strong("This server");
                if let Some(e) = &self.web.server_error {
                    ui.colored_label(Color32::from_rgb(235, 100, 90), e);
                }
                match &self.web.server_files {
                    None if self.web.busy.is_some() => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(self.web.busy.unwrap_or_default());
                        });
                    }
                    None => {
                        if ui.button("Show boards").clicked() {
                            list_server = true;
                        }
                    }
                    Some(files) if files.is_empty() => {
                        ui.label("No boards saved on this server yet.");
                    }
                    Some(files) => {
                        egui::ScrollArea::vertical().id_salt("server-files").max_height(260.0).show(ui, |ui| {
                            ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                                for f in files {
                                    let when = f.modified_time.get(..16).unwrap_or("").replace('T', " ");
                                    let size = f
                                        .size
                                        .as_deref()
                                        .and_then(|s| s.parse::<f64>().ok())
                                        .map(|b| format!(" · {:.1} MB", b / 1_048_576.0))
                                        .unwrap_or_default();
                                    let current = matches!(&self.location, Some(Location::Server { id, .. }) if *id == f.id);
                                    let text = format!("{}\n{when}{size}", f.name);
                                    if ui.add(egui::Button::selectable(current, text)).clicked() {
                                        chosen_server = Some(f.clone());
                                    }
                                }
                            });
                        });
                    }
                }
                if self.web.server_files.is_some() && ui.small_button("Refresh").clicked() {
                    list_server = true;
                }
                ui.label(
                    RichText::new("Shared with everyone who uses this site.")
                        .small()
                        .weak(),
                );
                ui.add_space(6.0);
            }
            ui.separator();
            ui.strong("Google Drive");
            if !web::drive_configured() {
                self.drive_setup(ui);
            } else if let Some(b) = self.web.busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(b);
                });
            } else {
                if let Some(e) = &self.web.drive_error {
                    ui.colored_label(Color32::from_rgb(235, 100, 90), e);
                }
                match &self.web.drive_files {
                    None => {
                        if ui.button("Show my boards").on_hover_text("Signs in to Google if needed").clicked() {
                            list = true;
                        }
                    }
                    Some(files) if files.is_empty() => {
                        ui.label("No boards saved from RifRef yet.");
                    }
                    Some(files) => {
                        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                            ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                            for f in files {
                                let when = f.modified_time.get(..16).unwrap_or("").replace('T', " ");
                                let size = f
                                    .size
                                    .as_deref()
                                    .and_then(|s| s.parse::<f64>().ok())
                                    .map(|b| format!(" · {:.1} MB", b / 1_048_576.0))
                                    .unwrap_or_default();
                                let current = matches!(&self.location, Some(Location::Drive { id, .. }) if *id == f.id);
                                let text = format!("{}\n{when}{size}", f.name);
                                if ui.add(egui::Button::selectable(current, text)).clicked() {
                                    chosen = Some(f.clone());
                                }
                            }
                            });
                        });
                    }
                }
                ui.horizontal(|ui| {
                    if self.web.drive_files.is_some() && ui.small_button("Refresh").clicked() {
                        list = true;
                    }
                    if web::drive_signed_in() && ui.small_button("Sign out").clicked() {
                        sign_out = true;
                    }
                    if !web::drive_built_in() && ui.small_button("Change client ID").clicked() {
                        forget_id = true;
                    }
                });
                ui.label(
                    RichText::new("Boards are kept in the “RifRef” folder of your Drive. RifRef can only see files it saved itself.")
                        .small()
                        .weak(),
                );
            }
            ui.add_space(8.0);
            if ui.button("Cancel").clicked() {
                close = true;
            }
        });
        if resp.should_close() {
            close = true;
        }
        if pick_file {
            close = true;
            spawn_request(ctx, &self.web.tx, async {
                match web::pick_files(".rifref,.refb,application/json", false).await {
                    Ok(mut files) if !files.is_empty() => Some(WebMsg::BoardFile(files.remove(0))),
                    Ok(_) => None,
                    Err(e) => Some(WebMsg::Status(format!("Could not read the file: {e}"))),
                }
            });
        }
        if list {
            self.list_drive(ctx);
        }
        if list_server {
            self.list_server(ctx);
        }
        if let Some(f) = chosen_server {
            close = true;
            self.open_board(ctx, Some(OpenReq::Server { id: f.id, name: f.name }));
        }
        if sign_out {
            web::drive_sign_out();
            self.web.drive_files = None;
        }
        if forget_id {
            web::drive_set_client_id("");
            web::drive_sign_out();
            self.web.drive_files = None;
        }
        if let Some(f) = chosen {
            close = true;
            self.open_board(
                ctx,
                Some(OpenReq::Drive {
                    id: f.id,
                    name: f.name,
                }),
            );
        }
        if close {
            self.web.open_dialog = false;
        }
    }

    fn save_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.web.save_dialog.take() else {
            return;
        };
        enum Choice {
            Server,
            Drive,
            Download,
            Cancel,
        }
        let mut choice = None;
        let server = web::server_available();
        let resp = egui::Modal::new(Id::new("save-board")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Save board");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Name");
                let r = ui
                    .add(egui::TextEdit::singleline(&mut dialog.name).desired_width(f32::INFINITY));
                if !r.has_focus() && !r.lost_focus() && ui.memory(|m| m.focused().is_none()) {
                    r.request_focus();
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    if server {
                        choice = Some(Choice::Server);
                    } else if web::drive_configured() {
                        choice = Some(Choice::Drive);
                    }
                }
            });
            ui.add_space(8.0);
            if server {
                if ui.button("Save to this server").on_hover_text("Shared with everyone who uses this site").clicked() {
                    choice = Some(Choice::Server);
                }
                if matches!(self.location, Some(Location::Server { .. })) {
                    ui.label(RichText::new("This saves a new copy on the server.").small().weak());
                }
                ui.add_space(6.0);
            }
            if web::drive_configured() {
                ui.horizontal(|ui| {
                    if ui.button("Save to Google Drive").clicked() {
                        choice = Some(Choice::Drive);
                    }
                    if ui.button("Download file").clicked() {
                        choice = Some(Choice::Download);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(Choice::Cancel);
                    }
                });
                if matches!(self.location, Some(Location::Drive { .. })) {
                    ui.label(
                        RichText::new("Saving to Drive here makes a new copy.")
                            .small()
                            .weak(),
                    );
                }
            } else {
                self.drive_setup(ui);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Download file").clicked() {
                        choice = Some(Choice::Download);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(Choice::Cancel);
                    }
                });
            }
        });
        if resp.should_close() && choice.is_none() {
            choice = Some(Choice::Cancel);
        }
        let name = board_file_name(&dialog.name);
        match choice {
            None => self.web.save_dialog = Some(dialog),
            Some(Choice::Server) => self.save_to_server(ctx, name, dialog.then),
            Some(Choice::Drive) => self.save_to_drive(ctx, None, name, dialog.then),
            Some(Choice::Download) => self.download_board(ctx, name, dialog.then),
            Some(Choice::Cancel) => {}
        }
    }
}


// ------------------------------------------------------------------ renaming

impl App {
    /// The open board is on the server, so it can be renamed in place.
    pub(super) fn can_rename(&self) -> bool {
        matches!(self.location, Some(Location::Server { .. }))
    }

    pub(super) fn start_rename(&mut self) {
        if let Some(l) = &self.location {
            self.web.rename = Some(l.stem());
        }
    }

    fn rename_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut text) = self.web.rename.take() else {
            return;
        };
        let (mut ok, mut cancel) = (false, false);
        let resp = egui::Modal::new(Id::new("rename-board")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.heading("Rename board");
            ui.add_space(6.0);
            let out = egui::TextEdit::singleline(&mut text).desired_width(f32::INFINITY).show(ui);
            let r = out.response;
            if !r.has_focus() && !r.lost_focus() && ui.memory(|m| m.focused().is_none()) {
                // Opening: focus the name, all selected, so typing replaces it.
                r.request_focus();
                let mut state = out.state;
                let all = egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(text.chars().count()),
                );
                state.cursor.set_char_range(Some(all));
                state.store(ui.ctx(), r.id);
            }
            ok |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ok |= ui.add_enabled(!text.trim().is_empty(), egui::Button::new("Rename")).clicked();
                cancel |= ui.button("Cancel").clicked();
            });
        });
        if ok && !text.trim().is_empty() {
            let new = board_file_name(&text);
            if let Some(Location::Server { name, .. }) = self.location.as_mut() {
                if *name != new {
                    *name = new.clone();
                    self.web.sync.renamed = true;
                    self.touch();
                    self.web.sync.save_now = true;
                    if let Some(LastBoard::Server { name: n, .. }) = self.web.reopen.as_mut() {
                        *n = new;
                    }
                }
            }
        } else if !(cancel || resp.should_close()) {
            self.web.rename = Some(text);
        }
    }
}

// ------------------------------------------------------- pictures in the background

/// Decode a picture with the browser's own decoder (fast, and off the page's thread), or
/// the app's when the browser can't read the format (TIFF, TGA…).
async fn decode_picture(bytes: Vec<u8>, hash: u64, name: String, max_side: usize) -> Result<Decoded, String> {
    match web::decode_image(&bytes, max_side).await {
        Ok(d) => Ok(Decoded {
            hash,
            name,
            image: eframe::egui::ColorImage::from_rgba_unmultiplied([d.width, d.height], &d.rgba),
            orig_size: [d.orig_width, d.orig_height],
            bytes: Arc::new(bytes),
        }),
        Err(_) => loader::decode(bytes, max_side).map(|mut d| {
            d.hash = hash;
            d.name = name;
            d
        }),
    }
}

/// Swap the placeholder for picture `hash` in `items` for the decoded one.
fn swap_in(items: &mut [Item], hash: u64, asset: &Arc<ImageAsset>) {
    for it in items {
        if let Content::Image(a) = &it.content {
            if a.hash == hash && a.pending {
                // Older boards don't store picture sizes: the placeholder's was a guess.
                it.size = asset.size * it.crop.size();
                it.content = Content::Image(asset.clone());
            }
        }
    }
}

impl App {
    /// Open a loaded board right away, with placeholders for its pictures, which then
    /// load in the background.
    pub(super) fn open_progressive(
        &mut self,
        ctx: &egui::Context,
        location: Location,
        mut scene: SceneFile,
        pics: Pictures,
        files: Vec<Arc<Vec<u8>>>,
    ) {
        let placeholder = self.web.pics.placeholder.take();
        self.web.pics = PicLoad { epoch: self.web.pics.epoch + 1, placeholder, ..Default::default() };
        let sizes = std::mem::take(&mut scene.image_sizes);
        let names = std::mem::take(&mut scene.image_names);
        let assets = self.placeholders(ctx, Some(&location), &sizes, &names, pics, HashMap::new());
        self.apply_scene(ctx, location, scene, assets, files);
    }

    /// The assets for a board's pictures: ones in `have` are reused, the others become
    /// placeholders of the right size and are queued to load.
    fn placeholders(
        &mut self,
        ctx: &egui::Context,
        location: Option<&Location>,
        sizes: &[[f32; 2]],
        names: &[String],
        pics: Pictures,
        mut have: HashMap<u64, Arc<ImageAsset>>,
    ) -> Vec<Option<Arc<ImageAsset>>> {
        let server = matches!(location, Some(Location::Server { .. }));
        let texture = self
            .web
            .pics
            .placeholder
            .get_or_insert_with(|| {
                ctx.load_texture(
                    "picture-placeholder",
                    eframe::egui::ColorImage::from_rgba_unmultiplied([1, 1], &[58, 58, 62, 255]),
                    eframe::egui::TextureOptions::LINEAR,
                )
            })
            .clone();
        let mut out = Vec::with_capacity(pics.hashes.len());
        for (i, ((hash, len), raw)) in pics.hashes.into_iter().zip(pics.lens).zip(pics.raw).enumerate() {
            if let Some(a) = have.get(&hash) {
                out.push(Some(a.clone()));
                continue;
            }
            let raw = Arc::new(raw);
            let source = if !raw.is_empty() {
                PicSource::Bytes(raw.clone())
            } else if server {
                PicSource::Server(scene::asset_key(hash, len))
            } else {
                out.push(None);
                continue;
            };
            let size = match sizes.get(i) {
                Some(&[w, h]) if w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite() => Vec2::new(w, h),
                _ => crate::item::GUESSED_PICTURE_SIZE,
            };
            let name = names.get(i).cloned().unwrap_or_default();
            let asset = Arc::new(ImageAsset {
                name: name.clone(),
                bytes: raw,
                texture: texture.clone(),
                size,
                hash,
                len,
                pending: true,
            });
            have.insert(hash, asset.clone());
            self.web.pics.queue.push(PicJob { hash, name, source });
            self.web.pics.total += 1;
            out.push(Some(asset));
        }
        out
    }

    /// Start fetching and decoding pictures, nearest to the middle of the view first.
    fn pump_pictures(&mut self, ctx: &egui::Context) {
        if self.web.pics.queue.is_empty() {
            return;
        }
        let center = self.s2w(self.canvas_rect.center());
        let mut distance: HashMap<u64, f32> = HashMap::new();
        for it in &self.items {
            if let Content::Image(a) = &it.content {
                if a.pending {
                    let d = (it.center - center).length();
                    distance.entry(a.hash).and_modify(|x| *x = x.min(d)).or_insert(d);
                }
            }
        }
        while self.web.pics.in_flight < PICTURES_IN_FLIGHT && !self.web.pics.queue.is_empty() {
            let q = &self.web.pics.queue;
            let next = (0..q.len())
                .min_by(|&a, &b| {
                    let da = distance.get(&q[a].hash).copied().unwrap_or(f32::INFINITY);
                    let db = distance.get(&q[b].hash).copied().unwrap_or(f32::INFINITY);
                    da.total_cmp(&db)
                })
                .unwrap_or(0);
            let job = self.web.pics.queue.swap_remove(next);
            self.web.pics.in_flight += 1;
            let (epoch, max_side) = (self.web.pics.epoch, Self::max_side(ctx));
            spawn_request(ctx, &self.web.tx, async move {
                let bytes = match job.source {
                    PicSource::Bytes(b) => Ok(Arc::try_unwrap(b).unwrap_or_else(|b| (*b).clone())),
                    PicSource::Server(key) => web::server_get_assets(vec![key.clone()])
                        .await
                        .and_then(|mut m| m.remove(&key).ok_or_else(|| "missing on the server".to_string())),
                };
                let result = match bytes {
                    Ok(b) => decode_picture(b, job.hash, job.name, max_side).await,
                    Err(e) => Err(e),
                };
                Some(WebMsg::Picture { epoch, hash: job.hash, result })
            });
        }
    }

    fn picture_loaded(&mut self, ctx: &egui::Context, epoch: u64, hash: u64, result: Result<Decoded, String>) {
        if epoch != self.web.pics.epoch {
            return;
        }
        self.web.pics.in_flight = self.web.pics.in_flight.saturating_sub(1);
        self.web.pics.done += 1;
        match result {
            Ok(d) => {
                let asset = self.make_asset(ctx, d);
                swap_in(&mut self.items, hash, &asset);
                for s in self.undo.iter_mut().chain(self.redo.iter_mut()) {
                    swap_in(&mut s.items, hash, &asset);
                }
                if let Some(b) = self.web.sync.base.as_mut() {
                    swap_in(&mut b.snap.items, hash, &asset);
                }
                self.tidy_groups();
            }
            Err(e) => {
                self.web.pics.failed += 1;
                log::warn!("picture {hash:016x} could not be loaded: {e}");
            }
        }
        let p = &self.web.pics;
        if p.queue.is_empty() && p.in_flight == 0 && p.failed > 0 {
            let n = p.failed;
            self.set_status(ctx, format!("{n} picture(s) could not be loaded"));
        }
    }

    /// Pictures are still loading: say so and return true (for actions that need their bytes).
    fn pictures_loading(&mut self, ctx: &egui::Context) -> bool {
        let p = &self.web.pics;
        let busy = !p.queue.is_empty() || p.in_flight > 0;
        if busy {
            self.set_status(ctx, "Pictures are still loading; try again in a moment");
        }
        busy
    }

    /// For the status line, while pictures load: "pictures 12/40".
    pub(super) fn pictures_label(&self) -> Option<String> {
        let p = &self.web.pics;
        (!p.queue.is_empty() || p.in_flight > 0).then(|| format!("pictures {}/{}", p.done, p.total))
    }
}


// ------------------------------------------------------------------- live sync

/// A server board saves itself this long after the last change (seconds); others' saves
/// are checked for this often; after an error, wait this long.
const SYNC_SAVE_DELAY: f64 = 1.2;
const SYNC_POLL_SECS: f64 = 3.0;
const SYNC_RETRY_SECS: f64 = 5.0;

/// Three-way merge of a whole board: `mine` with the changes from `base` to `theirs`.
fn merge_snapshot(base: &Snapshot, mine: &Snapshot, theirs: &Snapshot) -> Snapshot {
    let groups = merge::merge_lists(&base.groups, &mine.groups, &theirs.groups, |g| g.id, Group::same_saved, |_, m, _| {
        m.clone()
    });
    let group_ids: HashSet<u64> = groups.iter().map(|g| g.id).collect();
    let mut items = merge::merge_lists(&base.items, &mine.items, &theirs.items, |i| i.id, Item::same_saved, |b, m, t| {
        m.merged(b, t)
    });
    for it in &mut items {
        if it.group.is_some_and(|g| !group_ids.contains(&g)) {
            it.group = None;
        }
    }
    let item_ids: HashSet<u64> = items.iter().map(|i| i.id).collect();
    let mut links = merge::merge_lists(&base.links, &mine.links, &theirs.links, |l| l.id, Link::same_saved, |_, m, _| {
        m.clone()
    });
    links.retain(|l| item_ids.contains(&l.from) && item_ids.contains(&l.to));
    Snapshot {
        items,
        links,
        groups,
        export_sets: merge::pick(&base.export_sets, &mine.export_sets, &theirs.export_sets),
    }
}

fn same_snapshot(a: &Snapshot, b: &Snapshot) -> bool {
    merge::lists_same(&a.items, &b.items, |i| i.id, Item::same_saved)
        && merge::lists_same(&a.links, &b.links, |l| l.id, Link::same_saved)
        && merge::lists_same(&a.groups, &b.groups, |g| g.id, Group::same_saved)
        && a.export_sets == b.export_sets
}

impl App {
    fn sync_base_now(&self) -> SyncBase {
        SyncBase {
            snap: self.snapshot(),
            background: self.background,
            grid: self.grid,
            grid_size: self.grid_size,
        }
    }

    /// A board finished opening (see `apply_scene`): go live if it came from the server.
    pub(super) fn web_board_opened(&mut self) {
        let opening = self.web.sync.opening.take();
        self.web.start_closed = true;
        self.web.sync = LiveSync::default();
        if let (Some(Location::Server { id, .. }), Some((oid, rev))) = (&self.location, opening) {
            if *id == oid {
                self.web.sync.board = Some((oid, rev));
                self.web.sync.base = Some(self.sync_base_now());
                self.web.sync.edits_seen = self.edits;
            }
        }
    }

    /// File → New: offer the shared boards again.
    pub(super) fn web_new_board(&mut self) {
        let placeholder = self.web.pics.placeholder.take();
        self.web.pics = PicLoad { epoch: self.web.pics.epoch + 1, placeholder, ..Default::default() };
        self.web.start_closed = false;
        self.web.server_files = None;
    }

    /// A board was just saved to the server for the first time: go live.
    fn sync_start(&mut self, _ctx: &egui::Context, id: String, rev: u64, base: SyncBase) {
        self.web.start_closed = true;
        self.web.sync = LiveSync {
            board: Some((id, rev)),
            base: Some(base),
            edits_seen: self.edits,
            ..Default::default()
        };
    }

    /// Nothing is being dragged or typed, so the board can change under the pointer.
    fn sync_idle(&self, ctx: &egui::Context) -> bool {
        matches!(self.drag, Drag::None)
            && self.cropping.is_none()
            && self.title_edit.is_none()
            && self.textbox_edit.is_none()
            && !ctx.input(|i| i.pointer.any_down())
    }

    /// For the status line: "live · saved · 2 others here".
    pub(super) fn sync_label(&self) -> Option<String> {
        let s = &self.web.sync;
        s.board.as_ref()?;
        let state = if s.error.as_deref() == Some(OUTDATED) {
            "not saving: RifRef was updated, reload the page"
        } else if s.error.is_some() {
            "offline, retrying"
        } else if matches!(s.op, Some(SyncOp::Saving)) {
            "saving…"
        } else if self.dirty {
            "editing"
        } else {
            "saved"
        };
        let mut out = format!("live · {state}");
        if s.viewers > 0 {
            out += &format!(" · {} other{} here", s.viewers, if s.viewers == 1 { "" } else { "s" });
        }
        Some(out)
    }

    /// Open the board named in the page address, once the server has answered.
    fn open_linked(&mut self, ctx: &egui::Context) {
        if self.web.linked.is_none() || !web::server_available() {
            return;
        }
        let id = self.web.linked.take().unwrap_or_default();
        self.web.reopen = None;
        self.web.start_closed = true;
        let already = matches!(&self.location, Some(Location::Server { id: cur, .. }) if *cur == id);
        if !already {
            self.request(ctx, Pending::Open(Some(OpenReq::Server { id, name: String::new() })));
        }
    }

    /// Per frame: keep the page address in step, save after a pause, look for others' saves.
    fn sync_frame(&mut self, ctx: &egui::Context) {
        let open_id = match &self.location {
            Some(Location::Server { id, .. }) => Some(id.clone()),
            _ => None,
        };
        let hash = open_id.clone().unwrap_or_default();
        if hash != self.web.hash {
            web::set_linked_board(&hash);
            self.web.hash = hash;
        }
        if self.web.sync.board.as_ref().map(|(i, _)| i) != open_id.as_ref() {
            if self.web.sync.board.is_some() {
                let opening = self.web.sync.opening.take();
                self.web.sync = LiveSync { opening, ..Default::default() };
            }
            return;
        }
        let Some((id, rev)) = self.web.sync.board.clone() else {
            return;
        };
        let now = ctx.input(|i| i.time);
        ctx.request_repaint_after(Duration::from_millis(500));
        if self.edits != self.web.sync.edits_seen {
            self.web.sync.edits_seen = self.edits;
            self.web.sync.edits_at = now;
        }
        let idle = self.sync_idle(ctx);
        if idle {
            if let Some(r) = self.web.sync.deferred.take() {
                self.apply_remote(ctx, r);
            }
        }
        let s = &self.web.sync;
        if s.op.is_some() || s.deferred.is_some() || now < s.retry_at {
            return;
        }
        if self.dirty && (s.save_now || (idle && now - s.edits_at >= SYNC_SAVE_DELAY)) {
            self.sync_save(ctx, id, rev);
        } else if !self.dirty && s.save_now {
            self.web.sync.save_now = false;
            if let Some(p) = self.web.sync.then.take() {
                self.pending = Some(p);
                self.proceed(ctx);
            }
        } else if now - s.polled >= SYNC_POLL_SECS {
            self.web.sync.polled = now;
            self.web.sync.op = Some(SyncOp::Polling);
            spawn_request(ctx, &self.web.tx, async move {
                let result = web::server_rev(&id).await;
                Some(WebMsg::SyncPolled { id, result })
            });
        }
    }

    fn sync_save(&mut self, ctx: &egui::Context, id: String, rev: u64) {
        let name = self.location.as_ref().map(Location::file_name).unwrap_or_default();
        let mut assets = Vec::new();
        let bytes = match scene::to_bytes(&self.build_scene_with(Some(&mut assets))) {
            Ok(b) => b,
            Err(e) => {
                self.web.sync.error = Some(e);
                self.web.sync.retry_at = ctx.input(|i| i.time) + SYNC_RETRY_SECS;
                return;
            }
        };
        let base = self.sync_base_now();
        // Edits made while this uploads mark the board changed again.
        self.dirty = false;
        self.web.sync.save_now = false;
        self.web.sync.op = Some(SyncOp::Saving);
        spawn_request(ctx, &self.web.tx, async move {
            // New pictures and files first (usually none), then the board itself.
            let result = match web::server_upload_assets(&assets).await {
                Ok(_) => web::server_save(Some(id.clone()), &name, &bytes, Some(rev)).await,
                Err(e) => Err(ServerSaveError::Other(e)),
            };
            Some(WebMsg::SyncSaved { id, base, result })
        });
    }

    fn sync_saved(
        &mut self,
        ctx: &egui::Context,
        id: String,
        base: SyncBase,
        result: Result<(String, String, u64), ServerSaveError>,
    ) {
        self.web.sync.op = None;
        if self.web.sync.board.as_ref().map(|(i, _)| i) != Some(&id) {
            return;
        }
        match result {
            Ok((_, _, rev)) => {
                self.web.sync.renamed = false;
                self.web.sync.board = Some((id, rev));
                self.web.sync.base = Some(base);
                self.web.sync.error = None;
                if self.web.sync.then.is_some() {
                    if self.dirty {
                        self.web.sync.save_now = true;
                    } else if let Some(p) = self.web.sync.then.take() {
                        self.pending = Some(p);
                        self.proceed(ctx);
                    }
                }
            }
            // Someone else saved first: fetch their version, merge, then save again.
            Err(ServerSaveError::Conflict) => {
                self.dirty = true;
                if self.web.sync.then.is_some() {
                    self.web.sync.save_now = true;
                }
                self.sync_fetch(ctx, id);
            }
            // The app was updated since this page loaded: saving from it could drop what it
            // doesn't know about, so it stops until reloaded.
            Err(ServerSaveError::Outdated) => {
                self.dirty = true;
                self.web.sync.error = Some(OUTDATED.into());
                self.web.sync.retry_at = f64::INFINITY;
            }
            Err(ServerSaveError::Other(e)) => {
                self.dirty = true;
                self.web.sync.error = Some(e);
                self.web.sync.retry_at = ctx.input(|i| i.time) + SYNC_RETRY_SECS;
            }
        }
    }

    fn sync_polled(&mut self, ctx: &egui::Context, id: String, result: Result<(u64, usize), String>) {
        if matches!(self.web.sync.op, Some(SyncOp::Polling)) {
            self.web.sync.op = None;
        }
        let Some((open, rev)) = self.web.sync.board.clone() else {
            return;
        };
        if open != id {
            return;
        }
        match result {
            Ok((latest, viewers)) => {
                self.web.sync.viewers = viewers;
                self.web.sync.error = None;
                if latest > rev && self.web.sync.op.is_none() && self.web.sync.deferred.is_none() {
                    self.sync_fetch(ctx, id);
                }
            }
            Err(e) => {
                self.web.sync.error = Some(e);
                self.web.sync.retry_at = ctx.input(|i| i.time) + SYNC_RETRY_SECS;
            }
        }
    }

    /// Hashes of the pictures on the board here (and in the sync base).
    fn known_pictures(&self) -> HashSet<u64> {
        let base_items = self.web.sync.base.iter().flat_map(|b| b.snap.items.iter());
        self.items
            .iter()
            .chain(base_items)
            .filter_map(|it| match &it.content {
                Content::Image(a) => Some(a.hash),
                _ => None,
            })
            .collect()
    }

    fn sync_fetch(&mut self, ctx: &egui::Context, id: String) {
        self.web.sync.op = Some(SyncOp::Fetching);
        // Pictures already here aren't downloaded or decoded again.
        let known = self.known_pictures();
        spawn_request(ctx, &self.web.tx, async move {
            let result = load_server_board(&id, known).await;
            Some(WebMsg::SyncFetched { id, result })
        });
    }

    fn sync_fetched(&mut self, ctx: &egui::Context, id: String, result: Result<ServerBoard, String>) {
        let open = self.web.sync.board.as_ref().is_some_and(|(i, _)| *i == id);
        match result {
            Ok((bytes, rev, name, assets)) if open => {
                // Someone may have renamed it (unless it was renamed here too).
                if !self.web.sync.renamed && !name.is_empty() {
                    if let Some(Location::Server { name: n, .. }) = self.location.as_mut() {
                        *n = name;
                    }
                }
                let known = self.known_pictures();
                let location = self.location.clone().expect("server board is open");
                // Stays `Fetching` until the decoded version comes back to `merge_remote`.
                loader::load_scene_for_merge(
                    location,
                    bytes,
                    assets,
                    rev,
                    known,
                    Self::max_side(ctx),
                    self.tx.clone(),
                    ctx.clone(),
                );
            }
            Ok(_) => self.web.sync.op = None,
            Err(e) => {
                self.web.sync.op = None;
                self.web.sync.error = Some(e);
                self.web.sync.retry_at = ctx.input(|i| i.time) + SYNC_RETRY_SECS;
            }
        }
    }

    /// Someone else's version arrived, decoded: merge it now, or once the current gesture ends.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn merge_remote(
        &mut self,
        ctx: &egui::Context,
        location: Location,
        scene: SceneFile,
        pics: Pictures,
        files: Vec<Arc<Vec<u8>>>,
        rev: u64,
    ) {
        self.web.sync.op = None;
        if self.location.as_ref() != Some(&location) {
            return;
        }
        let remote = Remote { scene, pics, files, rev };
        if self.sync_idle(ctx) {
            self.apply_remote(ctx, remote);
        } else {
            self.web.sync.deferred = Some(remote);
        }
    }

    fn apply_remote(&mut self, ctx: &egui::Context, mut r: Remote) {
        let Some((id, cur)) = self.web.sync.board.clone() else {
            return;
        };
        if r.rev <= cur {
            return;
        }
        // Reuse the pictures already here; new ones load in the background.
        let mut have: HashMap<u64, Arc<ImageAsset>> = HashMap::new();
        let base_items = self.web.sync.base.iter().flat_map(|b| b.snap.items.iter());
        for it in self.items.iter().chain(base_items) {
            if let Content::Image(a) = &it.content {
                have.entry(a.hash).or_insert_with(|| a.clone());
            }
        }
        let sizes = std::mem::take(&mut r.scene.image_sizes);
        let names = std::mem::take(&mut r.scene.image_names);
        let location = self.location.clone();
        let assets = self.placeholders(ctx, location.as_ref(), &sizes, &names, r.pics, have);
        let built = self.build_from_scene(r.scene, assets, r.files);
        let theirs = SyncBase {
            snap: built.snap,
            background: built.background,
            grid: built.grid,
            grid_size: built.grid_size,
        };
        let base = self.web.sync.base.take().unwrap_or_else(|| self.sync_base_now());

        let selected: HashSet<u64> = self.items.iter().filter(|i| i.selected).map(|i| i.id).collect();
        let selected_links: HashSet<u64> = self.links.iter().filter(|l| l.selected).map(|l| l.id).collect();
        let selected_groups: HashSet<u64> = self.groups.iter().filter(|g| g.selected).map(|g| g.id).collect();
        let mut merged = merge_snapshot(&base.snap, &self.snapshot(), &theirs.snap);
        for it in &mut merged.items {
            it.selected = selected.contains(&it.id);
        }
        for l in &mut merged.links {
            l.selected = selected_links.contains(&l.id);
        }
        for g in &mut merged.groups {
            g.selected = selected_groups.contains(&g.id);
        }
        // Undo steps get their changes too, so undoing only takes back what was done here.
        for s in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            *s = merge_snapshot(&base.snap, s, &theirs.snap);
        }
        self.restore(merged);
        self.tidy_groups();
        self.background = merge::pick(&base.background, &self.background, &theirs.background);
        self.grid = merge::pick(&base.grid, &self.grid, &theirs.grid);
        self.grid_size = merge::pick(&base.grid_size, &self.grid_size, &theirs.grid_size);
        self.tag_picker = self.tag_picker.take().filter(|t| self.items.iter().any(|i| i.id == t.id));
        // Whatever of mine isn't in their version still has to be saved.
        self.dirty = !(same_snapshot(&self.snapshot(), &theirs.snap)
            && self.background == theirs.background
            && self.grid == theirs.grid
            && self.grid_size == theirs.grid_size);
        self.web.sync.base = Some(theirs);
        self.web.sync.board = Some((id, r.rev));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_board_round_trip() {
        let l = Location::Drive {
            id: "abc".into(),
            name: "My: board.rifref".into(),
        };
        let v = last_board_value(Some(&l));
        assert_eq!(
            parse_last_board(&v),
            Some(LastBoard::Drive { id: "abc".into(), name: "My: board.rifref".into() })
        );
        let s = Location::Server { id: "b1".into(), name: "x.rifref".into() };
        assert_eq!(
            parse_last_board(&last_board_value(Some(&s))),
            Some(LastBoard::Server { id: "b1".into(), name: "x.rifref".into() })
        );
        assert_eq!(parse_last_board(""), None);
        assert_eq!(board_file_name(" case "), "case.rifref");
        assert_eq!(board_file_name("x.rifref"), "x.rifref");
    }
}
