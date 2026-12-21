//! The web build's side of the app: boards saved to Google Drive (or downloaded), files
//! picked, dropped and pasted in the browser, and PDF exports handed over as downloads.

use std::sync::mpsc::{channel, Receiver, Sender};

use eframe::egui::{self, Align2, Color32, Id, Order, Pos2, RichText, Vec2};

use super::{App, ExportSet, Pending, LAST_BOARD_KEY};
use crate::export;
use crate::loader::{self, LoadMsg};
use crate::pdf;
use crate::scene::{self, Location};
use crate::task;
use crate::web::{self, DriveFile, NamedBytes};

/// A board to open, once unsaved changes are dealt with.
pub(super) enum OpenReq {
    /// A board file dropped on the page.
    Bytes(NamedBytes),
    /// A board in Google Drive.
    Drive { id: String, name: String },
}

/// Replies from browser and Google Drive requests.
enum WebMsg {
    /// Files picked for import.
    Files {
        files: Vec<NamedBytes>,
        at: Pos2,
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
    Status(String),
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
    /// Boards found in Drive (None until listed).
    drive_files: Option<Vec<DriveFile>>,
    drive_error: Option<String>,
    /// Client ID being typed in the Drive setup field.
    client_id: String,
    /// The Drive board that was open last time, offered on an empty board.
    reopen: Option<(String, String)>,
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
            drive_files: None,
            drive_error: None,
            client_id: String::new(),
            reopen,
            doc_state: (String::new(), false),
        }
    }

    pub(super) fn busy(&self) -> Option<&'static str> {
        self.busy
    }
}

/// What eframe storage keeps for the board that was open: `drive\n<id>\n<name>`.
pub(super) fn last_board_value(location: Option<&Location>) -> String {
    match location {
        Some(Location::Drive { id, name }) => format!("drive\n{id}\n{name}"),
        _ => String::new(),
    }
}

fn parse_last_board(v: &str) -> Option<(String, String)> {
    let mut parts = v.splitn(3, '\n');
    match (parts.next(), parts.next(), parts.next()) {
        (Some("drive"), Some(id), Some(name)) if !id.is_empty() => Some((id.into(), name.into())),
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
        self.reopen_prompt(ctx);
        self.open_dialog(ctx);
        self.save_dialog(ctx);
    }

    fn handle_web_msg(&mut self, ctx: &egui::Context, msg: WebMsg) {
        match msg {
            WebMsg::Files { files, at } => self.load_named_files(ctx, files, at),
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
            WebMsg::Status(s) => self.set_status(ctx, s),
        }
    }

    // ------------------------------------------------------------- loading

    /// Route files by type: boards open, PDFs show the page picker, the rest are images.
    fn load_named_files(&mut self, ctx: &egui::Context, files: Vec<NamedBytes>, at: Pos2) {
        let mut images = Vec::new();
        let mut board = None;
        for f in files {
            if scene::is_scene_name(&f.name) {
                board.get_or_insert(f);
            } else if pdf::is_pdf_name(&f.name) {
                self.loading += 1;
                pdf::open_bytes(f.name, f.data, at, self.tx.clone(), ctx.clone());
            } else {
                images.push((f.name, Ok(f.data)));
            }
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

    pub(super) fn import_dialog(&mut self, ctx: &egui::Context) {
        let at = self.s2w(self.canvas_rect.center());
        let accept =
            "image/*,.png,.jpg,.jpeg,.gif,.webp,.bmp,.tif,.tiff,.ico,.tga,.pdf,application/pdf";
        spawn_request(ctx, &self.web.tx, async move {
            Some(match web::pick_files(accept, true).await {
                Ok(files) if files.is_empty() => return None,
                Ok(files) => WebMsg::Files { files, at },
                Err(e) => WebMsg::Status(format!("Could not read the files: {e}")),
            })
        });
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

    /// Ctrl+V images arrive by themselves (see `web_frame`); the menu's Paste reads the
    /// clipboard, which the browser may ask permission for.
    pub(super) fn paste(&mut self, ctx: &egui::Context, text: Option<String>) {
        if text.is_some() {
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

    /// Copies the first selected image (cropped) to the clipboard.
    pub(super) fn copy(&mut self, ctx: &egui::Context) -> bool {
        let png = match self.selected_image_pixels() {
            None => return false,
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
        }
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
            self.set_status(ctx, "Google Drive is busy; try again in a moment");
            return;
        }
        match (&self.location, save_as) {
            (Some(Location::Drive { id, name }), false) => {
                let (id, name) = (id.clone(), name.clone());
                self.save_to_drive(ctx, Some(id), name, then);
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

    fn download_board(&mut self, ctx: &egui::Context, name: String, then: Option<Pending>) {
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
        let Some((id, name)) = self.web.reopen.clone() else {
            return;
        };
        if !web::drive_configured() {
            return;
        }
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
                        open = ui.button("Reopen from Google Drive").clicked();
                        dismiss = ui.button("Start a new board").clicked();
                    });
                });
            });
        if open {
            self.web.reopen = None;
            self.request(ctx, Pending::Open(Some(OpenReq::Drive { id, name })));
        } else if dismiss {
            self.web.reopen = None;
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
        let resp = egui::Modal::new(Id::new("open-board")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Open board");
            ui.add_space(6.0);
            if ui.button("Open a file from this computer…").clicked() {
                pick_file = true;
            }
            ui.add_space(6.0);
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
            Drive,
            Download,
            Cancel,
        }
        let mut choice = None;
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
                if r.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    && web::drive_configured()
                {
                    choice = Some(Choice::Drive);
                }
            });
            ui.add_space(8.0);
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
            Some(Choice::Drive) => self.save_to_drive(ctx, None, name, dialog.then),
            Some(Choice::Download) => self.download_board(ctx, name, dialog.then),
            Some(Choice::Cancel) => {}
        }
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
            Some(("abc".into(), "My: board.rifref".into()))
        );
        assert_eq!(parse_last_board(""), None);
        assert_eq!(board_file_name(" case "), "case.rifref");
        assert_eq!(board_file_name("x.rifref"), "x.rifref");
    }
}
