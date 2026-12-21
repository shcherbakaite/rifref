use std::collections::{HashMap, HashSet, VecDeque};
use std::f32::consts::{FRAC_PI_2, PI, TAU};
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use eframe::egui::epaint::TextShape;
use eframe::egui::text::{LayoutJob, TextFormat, TextWrapping};
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CursorIcon, Event, FontId, Id, Key, Mesh, Modifiers, Order,
    PointerButton, Pos2, Rect, Sense, Shape, Stroke, StrokeKind,
    TextureFilter, TextureOptions, Vec2, ViewportCommand,
};

use crate::item::{
    format_bytes, ink_on, polyline_distance, rotate, segment_distance, stroke_geometry, Content,
    FileAsset, Frame as SelFrame, Group, ImageAsset, Item, Link, ModelData, StrokeData,
    TextData, TitleBar, FILE_CARD_SIZE, FULL_CROP, MODEL_SIZE, NOTE_FONT, NOTE_SIZE,
    TEXT_BG_PAD,
};
use crate::rich;
use crate::model;
use crate::export;
use crate::loader::{self, Decoded, Layout, LoadMsg, ModelKey, NamedFile};
use crate::pdf;
use crate::scene::{self, Location, SavedGroup, SavedItem, SavedKind, SavedLink, SceneFile};
use crate::smooth;

#[cfg(target_arch = "wasm32")]
#[path = "app_web.rs"]
mod web_ui;


/// A board to open: a file on the desktop, a file or Google Drive board on the web.
#[cfg(not(target_arch = "wasm32"))]
type OpenReq = PathBuf;
#[cfg(target_arch = "wasm32")]
use web_ui::OpenReq;

const HANDLE_PX: f32 = 9.0;
const ROTATE_PX: f32 = 28.0;
const MIN_ZOOM: f32 = 0.005;
const MAX_ZOOM: f32 = 100.0;
const UNDO_LIMIT: usize = 200;
/// Grid sizes (board pixels) that N / Shift+N step through.
const GRID_PRESETS: [f32; 16] = [
    2.0, 4.0, 5.0, 8.0, 10.0, 16.0, 20.0, 25.0, 32.0, 50.0, 64.0, 100.0, 128.0, 200.0, 256.0, 500.0,
];
const DEFAULT_GRID: f32 = 32.0;
/// Dots closer than this on screen are thinned out (snapping still uses the real spacing).
const MIN_DOT_SPACING_PX: f32 = 14.0;
/// Smallest crop, in source pixels.
const MIN_CROP_PX: f32 = 4.0;
const ACCENT: Color32 = Color32::from_rgb(80, 160, 255);
/// eframe storage key holding where the board that was open on exit lives.
const LAST_BOARD_KEY: &str = "last_board";
const ROTATE_SNAP: f32 = std::f32::consts::PI / 12.0; // 15°

const INK_COLORS: [Color32; 9] = [
    Color32::from_rgb(245, 245, 245),
    Color32::from_rgb(20, 20, 20),
    Color32::from_rgb(140, 140, 140),
    Color32::from_rgb(235, 64, 52),
    Color32::from_rgb(255, 150, 30),
    Color32::from_rgb(250, 215, 50),
    Color32::from_rgb(70, 200, 90),
    Color32::from_rgb(60, 140, 255),
    Color32::from_rgb(170, 90, 230),
];

/// Title bar / label colours, muted so white text stays readable.
pub(crate) const TAG_COLORS: [Color32; 8] = [
    Color32::from_rgb(72, 72, 76),
    Color32::from_rgb(196, 64, 64),
    Color32::from_rgb(222, 132, 52),
    Color32::from_rgb(196, 168, 48),
    Color32::from_rgb(56, 156, 96),
    Color32::from_rgb(48, 150, 160),
    Color32::from_rgb(64, 110, 200),
    Color32::from_rgb(120, 86, 196),
];
/// Note paper colours; the first is the default for new notes.
pub(crate) const NOTE_COLORS: [Color32; 7] = [
    Color32::from_rgb(250, 228, 130),
    Color32::from_rgb(250, 190, 200),
    Color32::from_rgb(170, 215, 250),
    Color32::from_rgb(180, 230, 170),
    Color32::from_rgb(245, 245, 240),
    Color32::from_rgb(210, 190, 245),
    Color32::from_rgb(52, 52, 58),
];
/// Background of file cards.
pub(crate) const FILE_CARD_COLOR: Color32 = Color32::from_rgb(46, 48, 54);
/// Shortest a note gets when it is fitted to its text, in local board pixels.
/// Line height of note text, relative to the font size.
pub(crate) const NOTE_LINE: f32 = 1.25;

/// Side of the picture of a model shown while its camera is moving, and of the sharp one
/// rendered (in the background) once it stops, in pixels.
const MODEL_LIVE_PX: u32 = 320;
const MODEL_STILL_PX: u32 = 768;

/// Font sizes offered for free text (board pixels), and the size of new text.
const TEXT_SIZES: [f32; 15] = [
    10.0, 12.0, 14.0, 16.0, 20.0, 24.0, 32.0, 40.0, 48.0, 64.0, 80.0, 96.0, 128.0, 160.0, 200.0,
];
const DEFAULT_TEXT_SIZE: f32 = 24.0;
/// Text on a background (M) starts smaller and wraps, like a sticky note.
const DEFAULT_NOTE_TEXT_SIZE: f32 = NOTE_FONT;
const NOTE_WRAP: f32 = NOTE_SIZE.x - TEXT_BG_PAD * 2.0;
/// A press and release on a pin closer than this (screen pixels) is a click: follow the link.
const PIN_CLICK_PX: f32 = 4.0;
/// How long the view takes to glide to the other end of a link.
const FLIGHT_SECS: f64 = 0.45;

#[derive(Clone, Copy)]
struct Flight {
    /// (pan, zoom) at the start and the end.
    from: (Vec2, f32),
    to: (Vec2, f32),
    /// Set on the first frame of the flight.
    start: Option<f64>,
}

/// Pasted text wraps at this width.
pub(crate) const PASTE_WRAP: f32 = 480.0;
/// How far the second pass of bold text is offset, relative to the font size.
pub(crate) const BOLD_OFFSET: f32 = 0.055;
/// Colour of link text.
pub(crate) const LINK_COLOR: Color32 = Color32::from_rgb(90, 160, 255);

/// Link line width and arrowhead length, in screen pixels.
pub(crate) const LINK_PX: f32 = 2.0;
pub(crate) const ARROW_PX: f32 = 11.0;
/// Pin head radius, in screen pixels.
pub(crate) const PIN_PX: f32 = 6.0;
/// Group border width, grab distance, and the room a new group leaves around its items, in
/// screen pixels.
pub(crate) const GROUP_PX: f32 = 1.5;
const GROUP_GRAB_PX: f32 = 6.0;
const GROUP_PAD_PX: f32 = 16.0;

const BACKGROUNDS: [(&str, Color32); 4] = [
    ("Dark", Color32::from_rgb(34, 34, 36)),
    ("Grey", Color32::from_rgb(70, 70, 74)),
    ("Light", Color32::from_rgb(228, 228, 222)),
    ("White", Color32::WHITE),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Select,
    Pen,
    Eraser,
    Link,
    Text,
}

#[derive(Clone, Copy)]
enum Handle {
    Scale(usize),
    Rotate,
}

/// A crop handle: which image edges it moves, or `Slide` to move the picture inside the frame.
#[derive(Clone, Copy)]
enum CropGrip {
    Edges {
        left: bool,
        top: bool,
        right: bool,
        bottom: bool,
    },
    Slide,
}

/// An image being cropped, with its state before cropping started (for cancel).
struct CropState {
    id: u64,
    orig: Item,
}

enum Drag {
    None,
    Crop {
        grip: CropGrip,
        orig: Item,
        start_px: Pos2,
    },
    Pan {
        last: Pos2,
    },
    /// `orig`: (index, center, group) of each moved item; `anchor` is the point that lands on the grid
    /// when snapping (see `snap_anchor`).
    Move {
        start: Pos2,
        anchor: Pos2,
        orig: Vec<(usize, Pos2, Option<u64>)>,
        groups: GroupsAtStart,
    },
    /// `orig`: (index, center, scale)
    Scale {
        anchor: Pos2,
        start: Pos2,
        orig: Vec<(usize, Pos2, f32)>,
        groups: GroupsAtStart,
    },
    /// `orig`: (index, center, rotation)
    Rotate {
        pivot: Pos2,
        a0: f32,
        base_rot: f32,
        orig: Vec<(usize, Pos2, f32)>,
        groups: GroupsAtStart,
    },
    Rubber {
        start: Pos2,
        base: Vec<u64>,
    },
    Draw {
        /// Pointer samples (world).
        points: Vec<Pos2>,
        /// Per sample: snapped to the grid (Shift held) rather than freehand.
        snapped: Vec<bool>,
        grid_pen: smooth::GridPen,
    },
    Erase {
        changed: bool,
    },
    /// Turning the camera of model item `id` (Alt+drag); `last` is the pointer (screen).
    Orbit {
        id: u64,
        last: Pos2,
    },
    /// Dragging a new link out of item `from`, pinned at `from_at` (content coordinates);
    /// `at` is the pointer (world).
    Link {
        from: u64,
        from_at: Pos2,
        at: Pos2,
    },
    /// Moving one pin of link `link` (its `to` end if `to_end`); `at` is the pointer (world),
    /// `start` where it was pressed. Let go where it was pressed, it follows the link instead.
    Pin {
        link: usize,
        to_end: bool,
        at: Pos2,
        start: Pos2,
    },
    /// Dragging out a PDF export region (world).
    Region {
        start: Pos2,
        at: Pos2,
    },
    /// Moving or resizing page `index` of the active export set; `orig` is its rect when the
    /// drag started and `start` the pointer then (world).
    RegionEdit {
        index: usize,
        grip: CropGrip,
        orig: Rect,
        start: Pos2,
    },
}

/// Every group as it was when a drag started, and whether all of it is being dragged.
type GroupsAtStart = Vec<(Group, bool)>;

/// A named set of PDF pages (one per region, in order) with its own page options.
#[derive(Clone, PartialEq)]
struct ExportSet {
    name: String,
    /// Regions on the board (world).
    regions: Vec<Rect>,
    opts: export::Options,
}

impl ExportSet {
    fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            regions: Vec::new(),
            opts: export::Options::default(),
        }
    }
}

/// Grab distance (screen px) for the edges of export regions.
const REGION_EDGE_PX: f32 = 6.0;

/// Undo state: everything the user edits on the board.
#[derive(Clone)]
struct Snapshot {
    items: Vec<Item>,
    links: Vec<Link>,
    groups: Vec<Group>,
    export_sets: Vec<ExportSet>,
}

/// A board's contents made from a saved scene (see `App::build_from_scene`).
struct Built {
    snap: Snapshot,
    export_set: usize,
    background: Color32,
    grid: bool,
    grid_size: f32,
    view: Option<([f32; 2], f32)>,
    /// Pictures or files that couldn't be loaded, and items of unknown kinds.
    missing: usize,
    skipped: usize,
}

/// Ids for boards saved before ids were: from the position, so every copy agrees. Ids made
/// while editing start above these (see `session_id_base`).
const LEGACY_ITEM_IDS: u64 = 1;
const LEGACY_GROUP_IDS: u64 = 1 << 18;
const LEGACY_LINK_IDS: u64 = 2 << 18;

/// Add an attached file's bytes to a scene being saved, or (with `refs`) a reference to them.
fn add_file(scene: &mut SceneFile, refs: Option<&mut Vec<(String, Arc<Vec<u8>>)>>, bytes: &Arc<Vec<u8>>) -> usize {
    match refs {
        Some(r) => {
            let key = scene::asset_key(crate::item::bytes_hash(bytes), bytes.len());
            r.push((key.clone(), bytes.clone()));
            scene.add_file_ref(&key)
        }
        None => scene.add_file(bytes),
    }
}

/// Where this session's ids start: a random multiple of 2^20, so items made by different
/// people at the same time don't collide. Stays below 2^53, which JSON readers keep exact.
fn session_id_base() -> u64 {
    #[cfg(target_arch = "wasm32")]
    let r = (js_sys::Math::random() * 4_294_967_295.0) as u64;
    #[cfg(not(target_arch = "wasm32"))]
    let r = {
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        h.finish() & 0xffff_ffff
    };
    (r.max(1)) << 20
}

/// The label colour palette opened from a title bar's colour square.
struct TagPicker {
    /// The card whose square was clicked.
    id: u64,
    /// Where the palette opens (screen).
    at: Pos2,
}

/// An item title being typed in the inline editor.
struct TitleEdit {
    id: u64,
    text: String,
    /// Focus the text field on the next frame (just opened).
    focus: bool,
}

/// A note's text being typed in the editor.
/// Free text being typed in the editor.
struct TextBoxEdit {
    id: u64,
    text: String,
    size: f32,
    color: Color32,
    /// Focus the text field on the next frame (just opened, or a button was clicked).
    focus: bool,
    /// The text box was just made for this edit: an empty result removes it again.
    fresh: bool,
    /// Wrap width (local board pixels), changed by dragging the editor's side handle.
    wrap: Option<f32>,
}

/// The picture shown for a model item.
struct ModelRender {
    /// What `texture` shows.
    key: ModelKey,
    texture: egui::TextureHandle,
    /// Rendered at full quality (not the quick picture shown while orbiting).
    sharp: bool,
    /// A sharp picture being rendered in the background, for this key.
    pending: Option<ModelKey>,
}

enum Pending {
    Close,
    New,
    Open(Option<OpenReq>),
}

pub struct App {
    items: Vec<Item>,
    links: Vec<Link>,
    groups: Vec<Group>,
    next_id: u64,

    pan: Vec2,
    /// The view gliding to somewhere else (following a link).
    flight: Option<Flight>,
    zoom: f32,
    view_init: bool,
    canvas_rect: Rect,

    tool: Tool,
    drag: Drag,

    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,

    /// Where the board is saved (None for a new board).
    location: Option<Location>,
    dirty: bool,
    /// Counts edits, so the web build can save a shared board once editing pauses.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    edits: u64,
    pending: Option<Pending>,
    allow_close: bool,
    #[cfg(not(target_arch = "wasm32"))]
    last_title: String,

    tx: Sender<LoadMsg>,
    rx: Receiver<LoadMsg>,
    loading: usize,

    #[cfg(not(target_arch = "wasm32"))]
    clipboard: Option<arboard::Clipboard>,
    paste_via_event: bool,
    #[cfg(target_arch = "wasm32")]
    web: web_ui::WebState,

    pen_color: Color32,
    /// Pen width in board pixels: strokes keep their size relative to the board at any zoom.
    pen_width: f32,
    /// Stroke smoothing strength, 0..=1.
    smoothing: f32,
    eraser_radius: f32,


    cropping: Option<CropState>,
    title_edit: Option<TitleEdit>,
    textbox_edit: Option<TextBoxEdit>,
    /// Pictures of the model items, by item id.
    model_renders: HashMap<u64, ModelRender>,
    tag_picker: Option<TagPicker>,
    /// Item under the pointer this frame (shows its title bar's colour square).
    hovered: Option<u64>,

    background: Color32,
    grid: bool,
    /// Grid spacing in board pixels.
    grid_size: f32,
    #[cfg(not(target_arch = "wasm32"))]
    always_on_top: bool,
    show_toolbar: bool,
    show_help: bool,
    status: Option<(String, f64)>,

    pdf_dialogs: VecDeque<pdf::ImportDialog>,
    pdf_dpi: u32,

    /// Picking regions to export: dragging on the board adds a page.
    export_mode: bool,
    /// Sets of pages to export; never empty. Saved with the board.
    export_sets: Vec<ExportSet>,
    /// The set being shown and edited.
    export_set: usize,
    /// The selected page of the active set.
    export_sel: Option<usize>,
    /// An undo step already covers the export panel edit in progress (a drag or typing).
    export_undo_open: bool,
    /// Exports still being written.
    exporting: usize,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, startup: Option<std::path::PathBuf>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        // Browsers report their light/dark preference; the board is always dark.
        #[cfg(target_arch = "wasm32")]
        cc.egui_ctx.set_theme(egui::ThemePreference::Dark);
        // Ctrl +/-/0 should drive the canvas, not the UI scale.
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);

        let (tx, rx) = channel();
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut app = Self {
            items: Vec::new(),
            links: Vec::new(),
            groups: Vec::new(),
            next_id: session_id_base(),
            pan: Vec2::ZERO,
            flight: None,
            zoom: 1.0,
            view_init: false,
            canvas_rect: Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0)),
            tool: Tool::Select,
            drag: Drag::None,
            undo: Vec::new(),
            redo: Vec::new(),
            location: None,
            dirty: false,
            edits: 0,
            pending: None,
            allow_close: false,
            #[cfg(not(target_arch = "wasm32"))]
            last_title: String::new(),
            tx,
            rx,
            loading: 0,
            #[cfg(not(target_arch = "wasm32"))]
            clipboard: arboard::Clipboard::new().ok(),
            paste_via_event: false,
            #[cfg(target_arch = "wasm32")]
            web: web_ui::WebState::new(cc),
            pen_color: INK_COLORS[0],
            pen_width: 4.0,
            smoothing: 0.5,
            eraser_radius: 16.0,
            cropping: None,
            title_edit: None,
            textbox_edit: None,
            model_renders: HashMap::new(),
            tag_picker: None,
            hovered: None,
            background: BACKGROUNDS[0].1,
            grid: false,
            grid_size: DEFAULT_GRID,
            #[cfg(not(target_arch = "wasm32"))]
            always_on_top: false,
            show_toolbar: true,
            show_help: false,
            status: None,
            pdf_dialogs: VecDeque::new(),
            pdf_dpi: 150,
            export_mode: false,
            export_sets: vec![ExportSet::new("Pages")],
            export_set: 0,
            export_sel: None,
            export_undo_open: false,
            exporting: 0,
        };
        // On the web the last Drive board is offered instead (opening it may need a sign-in).
        #[cfg(target_arch = "wasm32")]
        let _ = startup;
        // Without a file argument, reopen whatever board was open last time.
        #[cfg(not(target_arch = "wasm32"))]
        let startup = startup.or_else(|| {
            cc.storage
                .and_then(|s| s.get_string(LAST_BOARD_KEY))
                .map(PathBuf::from)
                .filter(|p| p.is_file())
        });
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = startup {
            if is_scene_path(&path) {
                app.start_scene_load(&cc.egui_ctx, path);
            } else {
                app.start_file_load(&cc.egui_ctx, vec![path], Pos2::ZERO);
            }
        }
        app
    }

    // ---------------------------------------------------------------- camera

    fn w2s(&self, p: Pos2) -> Pos2 {
        pos2(p.x * self.zoom + self.pan.x, p.y * self.zoom + self.pan.y)
    }

    fn s2w(&self, s: Pos2) -> Pos2 {
        ((s.to_vec2() - self.pan) / self.zoom).to_pos2()
    }

    fn zoom_at(&mut self, screen: Pos2, factor: f32) {
        self.flight = None;
        let new_zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        let f = new_zoom / self.zoom;
        self.pan = screen.to_vec2() - (screen.to_vec2() - self.pan) * f;
        self.zoom = new_zoom;
    }

    /// Follow link `link` from the pin that was clicked (its `to` end if `from_to_end`): the
    /// view glides to the other end, zooming out if that item doesn't fit, and selects it.
    fn follow_link(&mut self, link: usize, from_to_end: bool) {
        let Some(l) = self.links.get(link) else {
            return;
        };
        let (target, spot) = if from_to_end { (l.from, l.from_at) } else { (l.to, l.to_at) };
        let Some(i) = self.items.iter().position(|it| it.id == target) else {
            return;
        };
        let pin = self.items[i].pin_world(spot);
        let item = self.items[i].world_aabb();
        let view = self.canvas_rect.shrink(40.0);
        let mut zoom = self.zoom;
        if view.is_positive() && item.is_positive() {
            let fits = (view.width() / item.width()).min(view.height() / item.height());
            zoom = zoom.min(fits).clamp(MIN_ZOOM, MAX_ZOOM);
        }
        // Show the whole item when it fits, else the pin.
        let focus = if zoom * item.width() <= view.width() && zoom * item.height() <= view.height() {
            item.center()
        } else {
            pin
        };
        let pan = self.canvas_rect.center().to_vec2() - focus.to_vec2() * zoom;
        self.flight = Some(Flight {
            from: (self.pan, self.zoom),
            to: (pan, zoom),
            start: None,
        });
        self.deselect_all();
        self.items[i].selected = true;
    }

    /// Per frame: move the view along a flight.
    fn fly(&mut self, ctx: &egui::Context) {
        let Some(f) = self.flight.as_mut() else {
            return;
        };
        let now = ctx.input(|i| i.time);
        let start = *f.start.get_or_insert(now);
        let f = *f;
        let t = ((now - start) / FLIGHT_SECS).clamp(0.0, 1.0) as f32;
        // Ease in and out; zoom moves in log space so it feels even.
        let e = t * t * (3.0 - 2.0 * t);
        let (z0, z1) = (f.from.1.ln(), f.to.1.ln());
        let zoom = (z0 + (z1 - z0) * e).exp();
        // Keep the world point at the screen centre moving in a straight line.
        let c = self.canvas_rect.center().to_vec2();
        let w0 = (c - f.from.0) / f.from.1;
        let w1 = (c - f.to.0) / f.to.1;
        let w = w0 + (w1 - w0) * e;
        self.zoom = zoom;
        self.pan = c - w * zoom;
        if t >= 1.0 {
            self.flight = None;
        } else {
            ctx.request_repaint();
        }
    }

    fn fit_rect(&mut self, r: Rect) {
        self.flight = None;
        let view = self.canvas_rect.shrink(40.0);
        if !r.is_positive() || !view.is_positive() {
            return;
        }
        self.zoom = (view.width() / r.width())
            .min(view.height() / r.height())
            .clamp(MIN_ZOOM, MAX_ZOOM);
        self.pan = view.center().to_vec2() - r.center().to_vec2() * self.zoom;
    }

    fn fit(&mut self) {
        let sel = self.union_aabb(true);
        if let Some(r) = sel.or_else(|| self.union_aabb(false)) {
            self.fit_rect(r);
        } else {
            self.zoom = 1.0;
            self.pan = self.canvas_rect.center().to_vec2();
        }
    }

    fn cursor_world(&self, ctx: &egui::Context) -> Pos2 {
        let p = ctx
            .input(|i| i.pointer.latest_pos())
            .filter(|p| self.canvas_rect.contains(*p))
            .unwrap_or(self.canvas_rect.center());
        self.s2w(p)
    }

    fn max_side(ctx: &egui::Context) -> usize {
        ctx.input(|i| i.max_texture_side).min(8192)
    }

    // ------------------------------------------------------------- selection

    fn selected(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|i| i.selected)
    }

    fn any_selected(&self) -> bool {
        self.items.iter().any(|i| i.selected)
    }

    fn deselect_all(&mut self) {
        for it in &mut self.items {
            it.selected = false;
        }
        for l in &mut self.links {
            l.selected = false;
        }
        for g in &mut self.groups {
            g.selected = false;
        }
    }

    fn any_link_selected(&self) -> bool {
        self.links.iter().any(|l| l.selected)
    }

    fn item_by_id(&self, id: u64) -> Option<&Item> {
        self.items.iter().find(|it| it.id == id)
    }

    /// World positions of both pins of each link whose items exist, by link index.
    fn link_lines(&self) -> Vec<(usize, Pos2, Pos2)> {
        let by_id: HashMap<u64, &Item> = self.items.iter().map(|it| (it.id, it)).collect();
        self.links
            .iter()
            .enumerate()
            .filter_map(|(i, l)| {
                let (a, b) = (by_id.get(&l.from)?, by_id.get(&l.to)?);
                Some((i, a.pin_world(l.from_at), b.pin_world(l.to_at)))
            })
            .collect()
    }

    /// The pin (link index, is its `to` end) under screen point `s`, topmost first.
    fn hit_pin(&self, s: Pos2) -> Option<(usize, bool)> {
        let r = PIN_PX + 3.0;
        // The nearest pin wins: pins of different links often sit close together.
        let mut best: Option<(f32, usize, bool)> = None;
        for (i, a, b) in self.link_lines().into_iter().rev() {
            for (end, to_end) in [(b, true), (a, false)] {
                let d = self.w2s(end).distance(s);
                if d <= r && best.is_none_or(|(bd, ..)| d < bd) {
                    best = Some((d, i, to_end));
                }
            }
        }
        best.map(|(_, i, to_end)| (i, to_end))
    }

    /// Where a pin dropped at `w` on item `idx` goes, in that item's content coordinates.
    fn pin_spot(&self, idx: usize, w: Pos2) -> Pos2 {
        let it = &self.items[idx];
        it.clamp_content(it.world_to_content(w))
    }

    /// Topmost link passing near `w`.
    fn hit_link(&self, w: Pos2) -> Option<usize> {
        let tol = 6.0 / self.zoom;
        self.link_lines()
            .into_iter()
            .rev()
            .find(|&(_, a, b)| segment_distance(w, a, b) <= tol)
            .map(|(i, ..)| i)
    }

    /// Link under `w` unless a stroke (drawn above links) is in the way.
    fn hit_link_on_top(&self, w: Pos2) -> Option<usize> {
        match self.hit_item(w) {
            Some(i) if self.items[i].is_stroke() => None,
            _ => self.hit_link(w),
        }
    }

    /// Drop links whose items no longer exist.
    fn prune_links(&mut self) {
        let ids: HashSet<u64> = self.items.iter().map(|it| it.id).collect();
        self.links.retain(|l| ids.contains(&l.from) && ids.contains(&l.to));
    }

    /// Bounds of the items (or the selected ones) and of the groups shown (or selected) whole.
    fn union_aabb(&self, selected_only: bool) -> Option<Rect> {
        let whole = self.whole_groups();
        let groups = self
            .groups
            .iter()
            .filter(|g| !selected_only || whole.contains(&g.id))
            .map(|g| g.rect);
        self.items
            .iter()
            .filter(|i| !selected_only || i.selected)
            .map(Item::world_aabb)
            .chain(groups)
            .reduce(|a, b| a.union(b))
    }

    // ---------------------------------------------------------------- groups

    /// Groups that are selected as a whole, so they move, scale and copy with their border.
    /// A lone selected item isn't its whole group (it moves within the border) unless the group
    /// was picked by its border.
    fn whole_groups(&self) -> HashSet<u64> {
        let several = self.selected().nth(1).is_some();
        let partial: HashSet<u64> =
            self.items.iter().filter(|it| !it.selected).filter_map(|it| it.group).collect();
        self.groups
            .iter()
            .filter(|g| (several || g.selected) && !partial.contains(&g.id))
            .filter(|g| self.items.iter().any(|it| it.group == Some(g.id)))
            .map(|g| g.id)
            .collect()
    }

    fn groups_at_start(&self) -> GroupsAtStart {
        let whole = self.whole_groups();
        self.groups.iter().map(|g| (g.clone(), whole.contains(&g.id))).collect()
    }

    /// Drop empty groups and grow borders that their items stick out of.
    fn tidy_groups(&mut self) {
        if self.groups.is_empty() {
            return;
        }
        let mut bounds: HashMap<u64, Rect> = HashMap::new();
        for it in &self.items {
            if let Some(g) = it.group {
                let r = it.world_aabb();
                bounds.entry(g).and_modify(|b| *b = b.union(r)).or_insert(r);
            }
        }
        self.groups.retain_mut(|g| match bounds.get(&g.id) {
            Some(b) => {
                g.grow(*b);
                true
            }
            None => false,
        });
    }

    /// Shrink the borders of `ids` to their items (or drop them if they have none).
    fn refit_groups(&mut self, ids: &HashSet<u64>) {
        for g in self.groups.iter_mut().filter(|g| ids.contains(&g.id)) {
            g.rect = Rect::NOTHING;
        }
        self.tidy_groups();
    }

    /// Topmost group whose border passes under `w`, unless an item covers it there.
    fn hit_group(&self, w: Pos2) -> Option<usize> {
        let tol = GROUP_GRAB_PX / self.zoom;
        let i = self.groups.iter().rposition(|g| g.hit_border(w, tol))?;
        self.hit_item(w).is_none().then_some(i)
    }

    fn set_group_selected(&mut self, idx: usize, selected: bool) {
        let g = &mut self.groups[idx];
        g.selected = selected;
        let id = Some(g.id);
        for it in self.items.iter_mut().filter(|it| it.group == id) {
            it.selected = selected;
        }
    }

    /// Groups that have a selected item.
    fn touched_groups(&self) -> HashSet<u64> {
        self.selected().filter_map(|it| it.group).collect()
    }

    /// Put the selected items in one new group. Groups selected whole merge into it, border
    /// included; items of other groups leave them.
    fn group_selected(&mut self, ctx: &egui::Context) {
        self.finish_crop();
        if self.selected().nth(1).is_none() {
            self.set_status(ctx, "Select two or more items to group");
            return;
        }
        let whole = self.whole_groups();
        let touched = self.touched_groups();
        if touched.len() == 1 && whole == touched && self.selected().all(|it| it.group.is_some()) {
            self.set_status(ctx, "These items are already a group");
            return;
        }
        self.push_undo();
        let merged = self.groups.iter().filter(|g| whole.contains(&g.id));
        let rect = merged.map(|g| g.rect).fold(Rect::NOTHING, |a, b| a.union(b));
        let id = self.alloc_id();
        for it in self.items.iter_mut().filter(|it| it.selected) {
            it.group = Some(id);
        }
        self.groups.push(Group { id, rect, pad: GROUP_PAD_PX / self.zoom, selected: true });
        self.refit_groups(&touched);
    }

    /// Dissolve every group that has a selected item.
    fn ungroup_selected(&mut self) {
        let touched = self.touched_groups();
        if touched.is_empty() {
            return;
        }
        self.push_undo();
        for it in self.items.iter_mut().filter(|it| it.group.is_some_and(|g| touched.contains(&g))) {
            it.group = None;
        }
        self.tidy_groups();
    }

    /// Take just the selected items out of their groups.
    fn leave_groups(&mut self) {
        let touched = self.touched_groups();
        if touched.is_empty() {
            return;
        }
        self.push_undo();
        for it in self.items.iter_mut().filter(|it| it.selected) {
            it.group = None;
        }
        self.refit_groups(&touched);
    }

    fn fit_group_borders(&mut self) {
        let touched = self.touched_groups();
        if !touched.is_empty() {
            self.push_undo();
            self.refit_groups(&touched);
        }
    }

    fn selection_frame(&self) -> Option<SelFrame> {
        let mut sel = self.selected();
        let first = sel.next()?;
        if sel.next().is_none() && self.whole_groups().is_empty() {
            return Some(SelFrame {
                center: first.center,
                half: first.half(),
                rotation: first.rotation,
            });
        }
        let r = self.union_aabb(true)?;
        Some(SelFrame {
            center: r.center(),
            half: r.size() * 0.5,
            rotation: 0.0,
        })
    }

    /// Topmost item under `w`. Strokes form the top layer, so they are tested first.
    /// The point of the selection that Shift-moving puts on the grid: the first point of a selected
    /// stroke (so strokes drawn on the grid stay on it), otherwise an image's top-left corner.
    fn snap_anchor(&self) -> Option<Pos2> {
        let stroke_point = self.selected().find_map(|it| match &it.content {
            Content::Stroke(s) => s.points.first().map(|p| it.local_to_world(p.to_vec2())),
            _ => None,
        });
        stroke_point.or_else(|| {
            self.selected().next().map(|it| {
                let h = it.size * 0.5;
                it.local_to_world(vec2(-h.x, -h.y))
            })
        })
    }

    fn hit_item(&self, w: Pos2) -> Option<usize> {
        let tol = 5.0 / self.zoom;
        let hit = |strokes: bool| {
            self.items
                .iter()
                .rposition(|it| it.is_stroke() == strokes && it.hit(w, tol))
        };
        hit(true).or_else(|| hit(false))
    }

    fn hit_handle(&self, screen: Pos2, mods: Modifiers) -> Option<Handle> {
        if self.cropping.is_some() || self.textbox_edit.is_some() {
            return None;
        }
        let f = self.selection_frame()?;
        let corners = f.corners().map(|c| self.w2s(c));
        for (i, c) in corners.iter().enumerate() {
            if c.distance(screen) <= HANDLE_PX {
                return Some(if mods.command {
                    Handle::Rotate
                } else {
                    Handle::Scale(i)
                });
            }
        }
        // A group's border next to a corner is for moving the group.
        if !f.contains(self.s2w(screen)) && self.hit_group(self.s2w(screen)).is_none() {
            for c in corners.iter() {
                if c.distance(screen) <= ROTATE_PX {
                    return Some(Handle::Rotate);
                }
            }
        }
        None
    }

    // ------------------------------------------------------------------ undo

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            items: self.items.clone(),
            links: self.links.clone(),
            groups: self.groups.clone(),
            export_sets: self.export_sets.clone(),
        }
    }

    fn restore(&mut self, s: Snapshot) -> Snapshot {
        let cur = Snapshot {
            items: std::mem::replace(&mut self.items, s.items),
            links: std::mem::replace(&mut self.links, s.links),
            groups: std::mem::replace(&mut self.groups, s.groups),
            export_sets: std::mem::replace(&mut self.export_sets, s.export_sets),
        };
        if self.export_sets.is_empty() {
            self.export_sets.push(ExportSet::new("Pages"));
        }
        self.export_set = self.export_set.min(self.export_sets.len() - 1);
        let n = self.export_sets[self.export_set].regions.len();
        self.export_sel = self.export_sel.filter(|&i| i < n);
        cur
    }

    fn push_undo(&mut self) {
        self.undo.push(self.snapshot());
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.touch();
    }

    /// Mark the board changed.
    fn touch(&mut self) {
        self.dirty = true;
        self.edits += 1;
    }

    fn undo(&mut self) {
        self.finish_crop();
        if let Some(prev) = self.undo.pop() {
            let cur = self.restore(prev);
            self.redo.push(cur);
            self.touch();
        }
    }

    fn redo(&mut self) {
        self.finish_crop();
        if let Some(next) = self.redo.pop() {
            let cur = self.restore(next);
            self.undo.push(cur);
            self.touch();
        }
    }

    fn set_status(&mut self, ctx: &egui::Context, msg: impl Into<String>) {
        let t = ctx.input(|i| i.time);
        self.status = Some((msg.into(), t + 4.0));
    }

    fn alloc_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    // ---------------------------------------------------------------- loading

    /// Load files by type: PDFs show the page picker, pictures are placed as images and
    /// anything else is attached as a file.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_file_load(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, at: Pos2) {
        let (pdfs, rest): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| pdf::is_pdf_path(p));
        let (models, rest): (Vec<_>, Vec<_>) =
            rest.into_iter().partition(|p| model::is_model_name(&p.to_string_lossy()));
        let (images, others): (Vec<_>, Vec<_>) =
            rest.into_iter().partition(|p| loader::is_image_name(&p.to_string_lossy()));
        if !models.is_empty() {
            self.loading += 1;
            loader::load_models(models, at, self.tx.clone(), ctx.clone());
        }
        for p in pdfs {
            self.loading += 1;
            pdf::open(p, at, self.tx.clone(), ctx.clone());
        }
        if !images.is_empty() {
            self.loading += 1;
            loader::load_files(images, at, Self::max_side(ctx), self.tx.clone(), ctx.clone());
        }
        if !others.is_empty() {
            self.start_attach(ctx, others, at);
        }
    }

    /// Attach files as they are, whatever their type.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_attach(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, at: Pos2) {
        self.loading += 1;
        loader::load_attachments(paths, at, self.tx.clone(), ctx.clone());
    }

    fn start_pdf_import(&mut self, ctx: &egui::Context, d: &pdf::ImportDialog, pages: Vec<usize>, dpi: u32) {
        self.loading += 1;
        pdf::import(
            d.name.clone(),
            d.data.clone(),
            pages,
            dpi,
            d.at,
            Self::max_side(ctx),
            self.tx.clone(),
            ctx.clone(),
        );
    }

    fn pdf_dialog(&mut self, ctx: &egui::Context) {
        let mut dpi = self.pdf_dpi;
        let Some(result) = self.pdf_dialogs.front_mut().and_then(|d| d.show(ctx, &mut dpi)) else {
            self.pdf_dpi = dpi;
            return;
        };
        self.pdf_dpi = dpi;
        let d = self.pdf_dialogs.pop_front().expect("dialog was shown");
        if let pdf::DialogResult::Import { pages, dpi } = result {
            self.start_pdf_import(ctx, &d, pages, dpi);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn start_scene_load(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.loading += 1;
        loader::load_scene(path, Self::max_side(ctx), self.tx.clone(), ctx.clone());
    }

    fn make_asset(&mut self, ctx: &egui::Context, d: Decoded) -> Arc<ImageAsset> {
        let opts = TextureOptions {
            mipmap_mode: Some(TextureFilter::Linear),
            ..TextureOptions::LINEAR
        };
        let id = self.alloc_id();
        let texture = ctx.load_texture(format!("img-{id}"), d.image, opts);
        Arc::new(ImageAsset {
            hash: d.hash,
            len: d.bytes.len(),
            pending: false,
            name: d.name,
            bytes: d.bytes,
            texture,
            size: vec2(d.orig_size[0] as f32, d.orig_size[1] as f32),
        })
    }

    fn handle_msg(&mut self, ctx: &egui::Context, msg: LoadMsg) {
        if !matches!(
            msg,
            LoadMsg::PdfThumb { .. }
                | LoadMsg::Exported(_)
                | LoadMsg::ModelRendered { .. }
                | LoadMsg::Scene { merge: Some(_), .. }
        ) {
            self.loading = self.loading.saturating_sub(1);
        }
        match msg {
            LoadMsg::PdfOpened {
                name,
                data,
                pages,
                at,
            } => {
                let doc = self.alloc_id();
                let count = pages.len();
                let (dialog, cancel) = pdf::ImportDialog::new(doc, name, data.clone(), pages, at);
                if count == 1 {
                    // Nothing to choose: import the only page straight away.
                    self.start_pdf_import(ctx, &dialog, vec![0], self.pdf_dpi);
                } else {
                    pdf::thumbnails(doc, data, count, cancel, self.tx.clone(), ctx.clone());
                    self.pdf_dialogs.push_back(dialog);
                }
            }
            LoadMsg::PdfThumb { doc, page, image } => {
                if let Some(d) = self.pdf_dialogs.iter_mut().find(|d| d.doc == doc) {
                    d.set_thumb(ctx, page, image);
                }
            }
            LoadMsg::Images {
                images,
                at,
                errors,
                layout,
            } => {
                if !errors.is_empty() {
                    self.set_status(ctx, format!("Failed to load: {}", errors.join("; ")));
                }
                if images.is_empty() {
                    return;
                }
                self.push_undo();
                self.deselect_all();
                let assets: Vec<_> = images.into_iter().map(|d| self.make_asset(ctx, d)).collect();
                self.place_batch(assets, at, layout);
            }
            LoadMsg::Models { models, at, errors } => {
                if !errors.is_empty() {
                    self.set_status(ctx, format!("Failed to load: {}", errors.join("; ")));
                }
                self.place_models(models, at);
            }
            LoadMsg::ModelRendered { id, key, image } => {
                let current = self.item_by_id(id).and_then(model_key);
                if let Some(r) = self.model_renders.get_mut(&id) {
                    if r.pending == Some(key) {
                        r.pending = None;
                    }
                    // A picture of a view the camera has already left is of no use.
                    if current == Some(key) {
                        r.texture.set(image, model_texture_options());
                        r.key = key;
                        r.sharp = true;
                    }
                }
            }
            LoadMsg::Files { files, at, errors } => {
                if !errors.is_empty() {
                    self.set_status(ctx, format!("Failed to read: {}", errors.join("; ")));
                }
                self.place_files(files, at);
            }
            LoadMsg::Scene {
                location,
                scene,
                images,
                image_hashes,
                image_lens,
                raw_images,
                files,
                merge,
            } => {
                #[cfg(target_arch = "wasm32")]
                {
                    let _ = images;
                    let pics = web_ui::Pictures { hashes: image_hashes, lens: image_lens, raw: raw_images };
                    match merge {
                        Some(rev) => self.merge_remote(ctx, location, scene, pics, files, rev),
                        None => self.open_progressive(ctx, location, scene, pics, files),
                    }
                }
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let _ = (image_hashes, image_lens, raw_images, merge);
                    let names = scene.image_names.clone();
                    let assets = images
                        .into_iter()
                        .enumerate()
                        .map(|(i, d)| {
                            d.map(|mut d| {
                                d.name = names.get(i).cloned().unwrap_or_default();
                                self.make_asset(ctx, d)
                            })
                        })
                        .collect();
                    self.apply_scene(ctx, location, scene, assets, files)
                }
            }
            LoadMsg::Exported(result) => {
                self.exporting = self.exporting.saturating_sub(1);
                self.set_status(ctx, result.unwrap_or_else(|e| e));
            }
            LoadMsg::Error(e) => self.set_status(ctx, e),
        }
    }

    /// Add new images as rows (one row, or a roughly square grid) centered on `at`. Placed in a
    /// group, they join it.
    fn place_batch(&mut self, assets: Vec<Arc<ImageAsset>>, at: Pos2, layout: Layout) {
        let contents = assets.into_iter().map(|a| (a.size, Content::Image(a))).collect();
        self.place_contents(contents, at, layout);
    }

    /// Attach files to the board as file cards around `at`, selected.
    fn place_files(&mut self, files: Vec<NamedFile>, at: Pos2) {
        if files.is_empty() {
            return;
        }
        self.push_undo();
        self.deselect_all();
        let contents = files
            .into_iter()
            .map(|f| {
                let asset = FileAsset { name: f.name, bytes: Arc::new(f.bytes) };
                (FILE_CARD_SIZE, Content::File(Arc::new(asset)))
            })
            .collect();
        self.place_contents(contents, at, Layout::Grid);
    }

    /// Put 3D models on the board around `at`, selected.
    fn place_models(&mut self, models: Vec<(FileAsset, model::Mesh)>, at: Pos2) {
        if models.is_empty() {
            return;
        }
        self.push_undo();
        self.deselect_all();
        let contents = models
            .into_iter()
            .map(|(file, mesh)| {
                let data = ModelData { file: Arc::new(file), mesh: Arc::new(mesh), view: model::View::default() };
                (MODEL_SIZE, Content::Model(data))
            })
            .collect();
        self.place_contents(contents, at, Layout::Grid);
    }

    /// Keep a picture of every visible model up to date: a quick one rendered right away when
    /// there is none for its current view, and a sharp one rendered in the background once
    /// its camera rests.
    fn update_model_renders(&mut self, ctx: &egui::Context) {
        let orbiting = match self.drag {
            Drag::Orbit { id, .. } => Some(id),
            _ => None,
        };
        let live: HashSet<u64> = self.items.iter().filter(|it| it.is_model()).map(|it| it.id).collect();
        self.model_renders.retain(|id, _| live.contains(id));
        let view_rect = self.canvas_rect;
        for it in &self.items {
            let Content::Model(m) = &it.content else {
                continue;
            };
            let aabb = it.world_aabb();
            if !Rect::from_two_pos(self.w2s(aabb.min), self.w2s(aabb.max)).intersects(view_rect) {
                continue;
            }
            let key = (Arc::as_ptr(&m.mesh) as usize, m.view.key());
            let entry = self.model_renders.get(&it.id);
            let shows = entry.is_some_and(|r| r.key == key);
            if !shows {
                let img = model::render(&m.mesh, m.view, MODEL_LIVE_PX, 1);
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [img.width() as usize, img.height() as usize],
                    &img,
                );
                match self.model_renders.get_mut(&it.id) {
                    Some(r) => {
                        r.texture.set(image, model_texture_options());
                        r.key = key;
                        r.sharp = false;
                    }
                    None => {
                        let texture = ctx.load_texture(format!("model-{}", it.id), image, model_texture_options());
                        self.model_renders.insert(it.id, ModelRender { key, texture, sharp: false, pending: None });
                    }
                }
            }
            let r = self.model_renders.get_mut(&it.id).expect("just made");
            if !r.sharp && orbiting != Some(it.id) && r.pending != Some(key) {
                r.pending = Some(key);
                let side = MODEL_STILL_PX.min(Self::max_side(ctx) as u32);
                loader::render_model(it.id, key, m.mesh.clone(), m.view, side, self.tx.clone(), ctx.clone());
            }
        }
    }

    /// The "3D view" submenu, for the selected models.
    fn model_view_menu(&mut self, ui: &mut egui::Ui) {
        // Shown ticked: the first selected model's settings.
        let Some(cur) = self.selected().find_map(|it| match &it.content {
            Content::Model(m) => Some(m.view),
            _ => None,
        }) else {
            return;
        };
        if ui.button("Reset view").clicked() {
            ui.close();
            self.reset_model_views();
        }
        ui.separator();
        for (name, yaw, pitch) in model::STANDARD_VIEWS {
            if ui.button(name).clicked() {
                ui.close();
                self.change_model_views(|v| v.set_standard(yaw, pitch));
            }
        }
        ui.separator();
        ui.label(egui::RichText::new("Display").small().weak());
        for (d, label, _) in model::Display::ALL {
            if ui.radio(cur.look.display == d, label).clicked() {
                self.change_model_views(|v| v.look.display = d);
            }
        }
        ui.menu_button("Lighting", |ui| {
            for (l, label, _) in model::Lighting::ALL {
                if ui.radio(cur.look.lighting == l, label).clicked() {
                    self.change_model_views(|v| v.look.lighting = l);
                }
            }
        });
        ui.menu_button("Colour", |ui| {
            for (m, label, _) in model::Material::ALL {
                if ui.radio(cur.look.material == m, label).clicked() {
                    self.change_model_views(|v| v.look.material = m);
                }
            }
        });
    }

    /// Change the camera or look of every selected model (one undo step).
    fn change_model_views(&mut self, change: impl Fn(&mut model::View)) {
        let changes = |it: &Item| {
            it.selected
                && matches!(&it.content, Content::Model(m) if {
                    let mut v = m.view;
                    change(&mut v);
                    v != m.view
                })
        };
        if !self.items.iter().any(changes) {
            return;
        }
        self.push_undo();
        for it in self.items.iter_mut().filter(|it| it.selected) {
            if let Content::Model(m) = &mut it.content {
                change(&mut m.view);
            }
        }
    }

    /// Put the selected models' cameras back to the starting view (keeping how they're drawn).
    fn reset_model_views(&mut self) {
        self.change_model_views(|v| *v = model::View { look: v.look, ..Default::default() });
    }


    /// The model item under `w`, if it is the topmost item there.
    fn hit_model(&self, w: Pos2) -> Option<usize> {
        self.hit_item(w).filter(|&i| self.items[i].is_model() && !self.items[i].hit_title(w))
    }

    /// Place new items of the given local sizes, like `place_batch`.
    fn place_contents(&mut self, contents: Vec<(Vec2, Content)>, at: Pos2, layout: Layout) {
        let gap = 10.0;
        let cols = match layout {
            Layout::Row => contents.len(),
            Layout::Grid => (contents.len() as f32).sqrt().ceil() as usize,
        }
        .max(1);
        let rows: Vec<&[(Vec2, Content)]> = contents.chunks(cols).collect();
        let row_w = |r: &[(Vec2, Content)]| {
            r.iter().map(|a| a.0.x).sum::<f32>() + gap * (r.len() - 1) as f32
        };
        let row_h = |r: &[(Vec2, Content)]| r.iter().map(|a| a.0.y).fold(0.0, f32::max);
        let total_w = rows.iter().map(|r| row_w(r)).fold(0.0, f32::max);
        let total_h = rows.iter().map(|r| row_h(r)).sum::<f32>() + gap * (rows.len() - 1) as f32;
        let mut y = at.y - total_h * 0.5;
        let mut new_items = Vec::new();
        for r in &rows {
            let h = row_h(r);
            let mut x = at.x - total_w * 0.5;
            for (size, content) in r.iter() {
                let center = pos2(x + size.x * 0.5, y + h * 0.5);
                new_items.push((content.clone(), center, *size));
                x += size.x + gap;
            }
            y += h + gap;
        }
        let group = self.groups.iter().rfind(|g| g.rect.contains(at)).map(|g| g.id);
        for (content, center, size) in new_items {
            let id = self.alloc_id();
            let mut it = Item::new(id, content, center, size);
            it.selected = true;
            it.group = group;
            self.items.push(it);
        }
        self.tidy_groups();
    }

    // ----------------------------------------------------------------- scenes

    fn clear_scene(&mut self) {
        self.cropping = None;
        self.model_renders.clear();
        self.title_edit = None;
        self.textbox_edit = None;
        self.export_mode = false;
        self.export_sets = vec![ExportSet::new("Pages")];
        self.export_set = 0;
        self.export_sel = None;
        self.items.clear();
        self.links.clear();
        self.groups.clear();
        self.undo.clear();
        self.redo.clear();
        self.location = None;
        self.dirty = false;
        self.zoom = 1.0;
        self.pan = self.canvas_rect.center().to_vec2();
    }

    fn build_scene(&self) -> SceneFile {
        self.build_scene_with(None)
    }

    /// With `refs`, pictures and files are saved as references (`@<key>`, for the server)
    /// and their bytes are listed in `refs` instead, once each.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    fn build_scene_with(&self, mut refs: Option<&mut Vec<(String, Arc<Vec<u8>>)>>) -> SceneFile {
        let offset = self.pan - self.canvas_rect.center().to_vec2();
        let mut scene = SceneFile::new(
            self.background.to_array(),
            self.grid,
            self.grid_size,
            ([offset.x, offset.y], self.zoom),
        );
        let mut image_index: HashMap<*const ImageAsset, usize> = HashMap::new();
        let mut file_index: HashMap<*const FileAsset, usize> = HashMap::new();
        let mut item_index: HashMap<u64, usize> = HashMap::new();
        let group_index: HashMap<u64, usize> =
            self.groups.iter().enumerate().map(|(i, g)| (g.id, i)).collect();
        scene.groups = self
            .groups
            .iter()
            .map(|g| SavedGroup {
                id: Some(g.id),
                rect: [g.rect.min.x, g.rect.min.y, g.rect.max.x, g.rect.max.y],
                pad: g.pad,
            })
            .collect();
        for it in &self.items {
            let kind = match &it.content {
                Content::Image(a) => {
                    let idx = *image_index
                        .entry(Arc::as_ptr(a))
                        .or_insert_with(|| match refs.as_deref_mut() {
                            Some(r) => {
                                let key = scene::asset_key(a.hash, a.len);
                                // A placeholder without bytes came from the server, which has them.
                                if !a.bytes.is_empty() {
                                    r.push((key.clone(), a.bytes.clone()));
                                }
                                scene.add_image_ref(&key)
                            }
                            None => scene.add_image(&a.bytes),
                        });
                    if !(a.pending && a.size == crate::item::GUESSED_PICTURE_SIZE) {
                        scene.note_image_size(idx, a.size);
                    }
                    scene.note_image_name(idx, &a.name);
                    let c = it.crop;
                    SavedKind::Image {
                        image: idx,
                        crop: (c != FULL_CROP).then_some([c.min.x, c.min.y, c.max.x, c.max.y]),
                    }
                }
                Content::Stroke(s) => SavedKind::Stroke {
                    points: s.points.iter().map(|p| [p.x, p.y]).collect(),
                    color: s.color.to_array(),
                    width: s.width,
                    size: [it.size.x, it.size.y],
                },
                Content::Text(t) => SavedKind::Text {
                    text: t.text.clone(),
                    font: t.size,
                    color: Some(t.color.to_array()),
                    size: Some([it.size.x, it.size.y]),
                    bg: t.bg.map(|c| c.to_array()),
                    wrap: t.wrap,
                },
                Content::Model(m) => SavedKind::Model {
                    file: *file_index
                        .entry(Arc::as_ptr(&m.file))
                        .or_insert_with(|| add_file(&mut scene, refs.as_deref_mut(), &m.file.bytes)),
                    name: m.file.name.clone(),
                    size: (it.size != MODEL_SIZE).then_some([it.size.x, it.size.y]),
                    view: {
                        let mut camera = m.view;
                        camera.look = model::Look::default();
                        (camera != model::View::default()).then_some([m.view.yaw, m.view.pitch, m.view.zoom])
                    },
                    look: (m.view.look != model::Look::default()).then(|| {
                        let l = m.view.look;
                        scene::SavedLook {
                            display: model::look_name(&model::Display::ALL, l.display).into(),
                            lighting: model::look_name(&model::Lighting::ALL, l.lighting).into(),
                            material: model::look_name(&model::Material::ALL, l.material).into(),
                        }
                    }),
                },
                Content::File(f) => SavedKind::File {
                    file: *file_index
                        .entry(Arc::as_ptr(f))
                        .or_insert_with(|| add_file(&mut scene, refs.as_deref_mut(), &f.bytes)),
                    name: f.name.clone(),
                    size: (it.size != FILE_CARD_SIZE).then_some([it.size.x, it.size.y]),
                },
            };
            item_index.insert(it.id, scene.items.len());
            scene.items.push(SavedItem {
                id: Some(it.id),
                center: [it.center.x, it.center.y],
                scale: it.scale,
                rotation: it.rotation,
                flip_x: it.flip_x,
                flip_y: it.flip_y,
                title: it.title.clone(),
                title_edge: it.title_edge,
                tag: it.tag.map(|c| c.to_array()),
                group: it.group.and_then(|g| group_index.get(&g).copied()),
                kind,
            });
        }
        scene.links = self
            .links
            .iter()
            .filter_map(|l| {
                Some(SavedLink {
                    id: Some(l.id),
                    from: *item_index.get(&l.from)?,
                    to: *item_index.get(&l.to)?,
                    from_at: Some([l.from_at.x, l.from_at.y]),
                    to_at: Some([l.to_at.x, l.to_at.y]),
                    color: l.color.to_array(),
                    arrow: l.arrow,
                })
            })
            .collect();
        // A single empty, untouched set is the default: leave it out of the file.
        let default_only = self.export_sets.len() == 1 && self.export_sets[0] == ExportSet::new("Pages");
        if !default_only {
            scene.export_sets = self
                .export_sets
                .iter()
                .map(|set| scene::SavedExportSet {
                    name: set.name.clone(),
                    regions: set.regions.iter().map(|r| [r.min.x, r.min.y, r.max.x, r.max.y]).collect(),
                    options: set.opts.clone(),
                })
                .collect();
            scene.export_set = self.export_set;
        }
        scene
    }

    /// Make a board's contents from a saved scene, without touching the open board.
    /// `assets` are the scene's pictures, by index (`None` for one that couldn't be loaded).
    fn build_from_scene(
        &mut self,
        scene: SceneFile,
        assets: Vec<Option<Arc<ImageAsset>>>,
        files: Vec<Arc<Vec<u8>>>,
    ) -> Built {
        // Copies of an attachment share its bytes, as they did when saved.
        let mut file_assets: HashMap<(usize, String), Arc<FileAsset>> = HashMap::new();
        // Each model file is parsed once, however many copies of it the board has.
        let mut meshes: HashMap<*const Vec<u8>, Result<Arc<model::Mesh>, ()>> = HashMap::new();
        // Saved ids are kept, so copies of the board in other browsers agree on them; boards
        // from before ids were saved get ones from their position, for the same reason.
        let mut used: HashSet<u64> = HashSet::new();
        let mut take_id = |saved: Option<u64>, legacy: u64, this: &mut Self| match saved {
            Some(id) if id != 0 && used.insert(id) => id,
            None if used.insert(legacy) => legacy,
            _ => {
                let id = this.alloc_id();
                used.insert(id);
                id
            }
        };
        let mut groups = Vec::new();
        for (i, g) in scene.groups.iter().enumerate() {
            let id = take_id(g.id, LEGACY_GROUP_IDS + i as u64, self);
            let [x0, y0, x1, y1] = g.rect;
            let rect = Rect::from_two_pos(pos2(x0, y0), pos2(x1, y1));
            groups.push(Group {
                id,
                // A broken border is rebuilt around its items.
                rect: if rect.is_finite() { rect } else { Rect::NOTHING },
                pad: if g.pad.is_finite() { g.pad.max(0.0) } else { 0.0 },
                selected: false,
            });
        }
        let mut missing = 0;
        // Items of kinds this version doesn't know.
        let mut skipped = 0;
        let size_or = |s: Option<[f32; 2]>, d: Vec2| match s {
            Some([w, h]) if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 => vec2(w, h),
            _ => d,
        };
        // Item id for each saved item index, for reconnecting links.
        let mut ids: Vec<Option<u64>> = Vec::with_capacity(scene.items.len());
        let mut items: Vec<Item> = Vec::with_capacity(scene.items.len());
        for (index, s) in scene.items.into_iter().enumerate() {
            ids.push(None);
            let center = pos2(s.center[0], s.center[1]);
            let mut crop_rect = FULL_CROP;
            let (content, size) = match s.kind {
                SavedKind::Image { image, crop } => match assets.get(image).cloned().flatten() {
                    Some(a) => {
                        if let Some([x0, y0, x1, y1]) = crop {
                            crop_rect = Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
                                .intersect(FULL_CROP);
                        }
                        let size = a.size * crop_rect.size();
                        (Content::Image(a), size)
                    }
                    None => {
                        missing += 1;
                        continue;
                    }
                },
                SavedKind::Unsupported => {
                    skipped += 1;
                    continue;
                }
                // Notes from older boards: text on their paper colour, wrapped to the note.
                SavedKind::Note { text, color: c, size } => {
                    let bg = c.map(color).unwrap_or(NOTE_COLORS[0]);
                    let size = size_or(size, NOTE_SIZE);
                    let mut t = TextData::new(text, NOTE_FONT, ink_on(bg));
                    t.bg = Some(bg);
                    t.wrap = Some((size.x - TEXT_BG_PAD * 2.0).max(NOTE_FONT));
                    (Content::Text(t), size)
                }
                SavedKind::Text { text, font, color: c, size, bg, wrap } => {
                    let font = if font.is_finite() && font > 0.0 { font.min(2000.0) } else { DEFAULT_TEXT_SIZE };
                    let mut t = TextData::new(text, font, c.map(color).unwrap_or(INK_COLORS[0]));
                    t.bg = bg.map(color);
                    t.wrap = wrap.filter(|w| w.is_finite() && *w > 0.0);
                    let default = vec2(font * 4.0, font * 1.3) + Vec2::splat(t.pad() * 2.0);
                    (Content::Text(t), size_or(size, default))
                }
                SavedKind::Model { file, name, size, view, look } => {
                    let parsed = files.get(file).map(|bytes| {
                        let mesh = meshes
                            .entry(Arc::as_ptr(bytes))
                            .or_insert_with(|| model::parse_stl(bytes).map(Arc::new).map_err(|_| ()))
                            .clone();
                        (bytes, mesh)
                    });
                    match parsed {
                        Some((bytes, Ok(mesh))) => {
                            let asset = file_assets
                                .entry((file, name.clone()))
                                .or_insert_with(|| Arc::new(FileAsset { name, bytes: bytes.clone() }))
                                .clone();
                            let mut v = model::View::default();
                            if let Some([yaw, pitch, zoom]) = view.filter(|v| v.iter().all(|x| x.is_finite())) {
                                v = model::View { yaw, pitch, zoom: 1.0, look: model::Look::default() };
                                v.orbit(0.0, 0.0);
                                v.zoom_by(zoom);
                            }
                            if let Some(l) = look {
                                v.look = model::Look {
                                    display: model::look_from(&model::Display::ALL, &l.display),
                                    lighting: model::look_from(&model::Lighting::ALL, &l.lighting),
                                    material: model::look_from(&model::Material::ALL, &l.material),
                                };
                            }
                            (
                                Content::Model(ModelData { file: asset, mesh, view: v }),
                                size_or(size, MODEL_SIZE),
                            )
                        }
                        _ => {
                            missing += 1;
                            continue;
                        }
                    }
                }
                SavedKind::File { file, name, size } => match files.get(file) {
                    Some(bytes) => {
                        let asset = file_assets
                            .entry((file, name.clone()))
                            .or_insert_with(|| Arc::new(FileAsset { name, bytes: bytes.clone() }))
                            .clone();
                        (Content::File(asset), size_or(size, FILE_CARD_SIZE))
                    }
                    None => {
                        missing += 1;
                        continue;
                    }
                },
                SavedKind::Stroke {
                    points,
                    color: c,
                    width,
                    size,
                } => (
                    Content::Stroke(StrokeData {
                        points: Arc::new(points.into_iter().map(|p| pos2(p[0], p[1])).collect()),
                        color: color(c),
                        width,
                    }),
                    vec2(size[0], size[1]),
                ),
            };
            let id = take_id(s.id, LEGACY_ITEM_IDS + index as u64, self);
            let mut it = Item::new(id, content, center, size);
            it.scale = s.scale;
            it.rotation = s.rotation;
            it.flip_x = s.flip_x;
            it.flip_y = s.flip_y;
            it.crop = crop_rect;
            it.title = s.title;
            it.title_edge = s.title_edge % 4;
            it.tag = s.tag.map(color);
            it.group = s.group.and_then(|g| groups.get(g)).map(|g| g.id);
            *ids.last_mut().unwrap() = Some(id);
            items.push(it);
        }
        let id_at = |i: usize| ids.get(i).copied().flatten();
        // Older boards have no pin positions: pin to the item's center.
        let spot = |id: u64, at: Option<[f32; 2]>| {
            let it = items.iter().find(|it| it.id == id)?;
            Some(match at {
                Some([x, y]) => pos2(x, y),
                None => it.world_to_content(it.center),
            })
        };
        let mut links = Vec::new();
        for (i, l) in scene.links.iter().enumerate() {
            let (Some(from), Some(to)) = (id_at(l.from), id_at(l.to)) else {
                continue;
            };
            let (Some(from_at), Some(to_at)) = (spot(from, l.from_at), spot(to, l.to_at)) else {
                continue;
            };
            links.push(Link {
                id: take_id(l.id, LEGACY_LINK_IDS + i as u64, self),
                from,
                to,
                from_at,
                to_at,
                color: color(l.color),
                arrow: l.arrow,
                selected: false,
            });
        }
        let export_sets: Vec<ExportSet> = scene
            .export_sets
            .into_iter()
            .map(|s| ExportSet {
                name: s.name,
                regions: s
                    .regions
                    .into_iter()
                    .map(|[x0, y0, x1, y1]| Rect::from_two_pos(pos2(x0, y0), pos2(x1, y1)))
                    .filter(|r| r.is_finite() && r.width() > 0.0 && r.height() > 0.0)
                    .collect(),
                opts: s.options,
            })
            .collect();
        let export_sets = if export_sets.is_empty() { vec![ExportSet::new("Pages")] } else { export_sets };
        Built {
            export_set: scene.export_set.min(export_sets.len() - 1),
            snap: Snapshot { items, links, groups, export_sets },
            background: color(scene.background),
            grid: scene.grid,
            grid_size: scene.grid_size.unwrap_or(DEFAULT_GRID).clamp(1.0, 2000.0),
            view: scene.view,
            missing,
            skipped,
        }
    }

    fn apply_scene(
        &mut self,
        ctx: &egui::Context,
        location: Location,
        scene: SceneFile,
        assets: Vec<Option<Arc<ImageAsset>>>,
        files: Vec<Arc<Vec<u8>>>,
    ) {
        self.clear_scene();
        let built = self.build_from_scene(scene, assets, files);
        let (missing, skipped) = (built.missing, built.skipped);
        self.items = built.snap.items;
        self.links = built.snap.links;
        self.groups = built.snap.groups;
        self.export_sets = built.snap.export_sets;
        self.export_set = built.export_set;
        self.tidy_groups();
        self.background = built.background;
        self.grid = built.grid;
        self.grid_size = built.grid_size;
        match built.view {
            Some((offset, zoom)) => {
                self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
                self.pan = self.canvas_rect.center().to_vec2() + vec2(offset[0], offset[1]);
            }
            None => self.fit(),
        }
        let mut msg = format!("Opened {}", location.file_name());
        if missing > 0 {
            msg += &format!(" · {missing} image(s) or file(s) could not be loaded");
        }
        if skipped > 0 {
            msg += &format!(" · {skipped} unsupported item(s) skipped");
        }
        self.set_status(ctx, msg);
        self.location = Some(location);
        self.dirty = false;
        #[cfg(target_arch = "wasm32")]
        self.web_board_opened();
    }

    /// Returns true if the board was saved.
    #[cfg(not(target_arch = "wasm32"))]
    fn save_board(&mut self, ctx: &egui::Context, save_as: bool) -> bool {
        self.finish_crop();
        let current = match &self.location {
            Some(Location::File(p)) => Some(p.clone()),
            None => None,
        };
        let path = if save_as || current.is_none() {
            rfd::FileDialog::new()
                .add_filter("RifRef board", &[scene::EXTENSION])
                .set_file_name(format!("board.{}", scene::EXTENSION))
                .save_file()
        } else {
            current
        };
        let Some(mut path) = path else {
            return false;
        };
        if path.extension().is_none() {
            path.set_extension(scene::EXTENSION);
        }
        match scene::write(&path, &self.build_scene()) {
            Ok(()) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.set_status(ctx, format!("Saved {name}"));
                self.location = Some(Location::File(path));
                self.dirty = false;
                true
            }
            Err(e) => {
                self.set_status(ctx, format!("Save failed: {e}"));
                false
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn import_dialog(&mut self, ctx: &egui::Context) {
        let mut exts: Vec<&str> = loader::IMAGE_EXTENSIONS.to_vec();
        exts.push("pdf");
        exts.extend(model::MODEL_EXTENSIONS);
        if let Some(paths) = rfd::FileDialog::new()
            .add_filter("Images, PDFs & 3D models", &exts)
            .add_filter("All files (others are attached)", &["*"])
            .pick_files()
        {
            let at = self.s2w(self.canvas_rect.center());
            self.start_file_load(ctx, paths, at);
        }
    }

    /// Pick files of any type to attach to the board as they are.
    #[cfg(not(target_arch = "wasm32"))]
    fn attach_dialog(&mut self, ctx: &egui::Context) {
        if let Some(paths) = rfd::FileDialog::new().set_title("Attach files").pick_files() {
            let at = self.s2w(self.canvas_rect.center());
            self.start_attach(ctx, paths, at);
        }
    }

    /// Open an attached file with the program the system uses for its type. The file is
    /// written to a temporary folder first.
    #[cfg(not(target_arch = "wasm32"))]
    fn open_attachment(&mut self, ctx: &egui::Context, f: &FileAsset) {
        let dir = std::env::temp_dir().join("rifref-attachments").join(format!(
            "{:016x}",
            Arc::as_ptr(&f.bytes) as usize as u64 ^ std::process::id() as u64
        ));
        let path = dir.join(safe_file_name(&f.name));
        let result = std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(&path, f.bytes.as_slice()))
            .map_err(|e| e.to_string())
            .and_then(|()| open_with_system(&path));
        match result {
            Ok(()) => self.set_status(ctx, format!("Opened {}", f.name)),
            Err(e) => self.set_status(ctx, format!("Could not open {}: {e}", f.name)),
        }
    }

    /// Save a copy of an attached file where the user chooses.
    #[cfg(not(target_arch = "wasm32"))]
    fn save_attachment(&mut self, ctx: &egui::Context, f: &FileAsset) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Save attachment")
            .set_file_name(safe_file_name(&f.name))
            .save_file()
        else {
            return;
        };
        match std::fs::write(&path, f.bytes.as_slice()) {
            Ok(()) => self.set_status(ctx, format!("Saved {}", path.display())),
            Err(e) => self.set_status(ctx, format!("Save failed: {e}")),
        }
    }

    /// Run `p` now, or after asking about unsaved changes.
    fn request(&mut self, ctx: &egui::Context, p: Pending) {
        self.pending = Some(p);
        if !self.dirty {
            self.proceed(ctx);
        }
    }

    fn proceed(&mut self, ctx: &egui::Context) {
        match self.pending.take() {
            Some(Pending::Close) => {
                self.allow_close = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            Some(Pending::New) => {
                self.clear_scene();
                #[cfg(target_arch = "wasm32")]
                self.web_new_board();
            }
            Some(Pending::Open(req)) => self.open_board(ctx, req),
            None => {}
        }
    }

    /// Open the board at `path`, or ask which one.
    #[cfg(not(target_arch = "wasm32"))]
    fn open_board(&mut self, ctx: &egui::Context, path: Option<PathBuf>) {
        let path = path.or_else(|| {
            rfd::FileDialog::new()
                .add_filter("RifRef board", &scene::OPEN_EXTENSIONS)
                .pick_file()
        });
        if let Some(p) = path {
            self.start_scene_load(ctx, p);
        }
    }

    // --------------------------------------------------------------- commands

    fn delete_selected(&mut self) {
        if self.any_selected() || self.any_link_selected() {
            self.push_undo();
            self.items.retain(|i| !i.selected);
            self.links.retain(|l| !l.selected);
            self.prune_links();
            self.tidy_groups();
        }
    }

    fn select_all(&mut self) {
        for it in &mut self.items {
            it.selected = true;
        }
    }

    fn duplicate(&mut self) {
        if !self.any_selected() {
            return;
        }
        self.push_undo();
        let offset = Vec2::splat(24.0 / self.zoom);
        // Groups duplicated whole become new groups; other copies stay in the group they're in.
        let whole = self.whole_groups();
        let mut new_groups = HashMap::new();
        for i in 0..self.groups.len() {
            if whole.contains(&self.groups[i].id) {
                let id = self.alloc_id();
                let g = &mut self.groups[i];
                let copy = Group { id, rect: g.rect.translate(offset), ..g.clone() };
                g.selected = false;
                new_groups.insert(g.id, id);
                self.groups.push(copy);
            }
        }
        let mut copies = Vec::new();
        for it in &mut self.items {
            if it.selected {
                it.selected = false;
                let mut c = it.clone();
                c.center += offset;
                c.selected = true;
                copies.push(c);
            }
        }
        let mut new_ids = HashMap::new();
        for mut c in copies {
            let id = self.alloc_id();
            new_ids.insert(c.id, id);
            c.id = id;
            c.group = c.group.map(|g| new_groups.get(&g).copied().unwrap_or(g));
            self.items.push(c);
        }
        self.tidy_groups();
        // Links inside the duplicated group come along.
        let copied: Vec<Link> = self
            .links
            .iter()
            .filter_map(|l| {
                Some(Link {
                    from: *new_ids.get(&l.from)?,
                    to: *new_ids.get(&l.to)?,
                    selected: false,
                    ..l.clone()
                })
            })
            .collect();
        for mut l in copied {
            l.id = self.alloc_id();
            self.links.push(l);
        }
    }

    fn flip(&mut self, horizontal: bool) {
        if !self.any_selected() {
            return;
        }
        self.push_undo();
        for it in self.items.iter_mut().filter(|i| i.selected) {
            if horizontal {
                it.flip_x = !it.flip_x;
            } else {
                it.flip_y = !it.flip_y;
            }
        }
    }

    /// Turn the selection a quarter turn around its center. Groups selected whole take their
    /// border along.
    fn rotate_quarter(&mut self, clockwise: bool) {
        if !matches!(self.drag, Drag::None) {
            return;
        }
        self.finish_crop();
        let Some(frame) = self.selection_frame() else {
            return;
        };
        self.push_undo();
        let pivot = frame.center;
        let turn = |p: Pos2| {
            let d = p - pivot;
            pivot + if clockwise { vec2(-d.y, d.x) } else { vec2(d.y, -d.x) }
        };
        let angle = if clockwise { FRAC_PI_2 } else { -FRAC_PI_2 };
        let whole = self.whole_groups();
        for it in self.items.iter_mut().filter(|i| i.selected) {
            it.center = turn(it.center);
            // Kept within half a turn either way, so repeated turns don't pile up.
            it.rotation = (it.rotation + angle + PI).rem_euclid(TAU) - PI;
        }
        for g in self.groups.iter_mut().filter(|g| whole.contains(&g.id)) {
            g.rect = Rect::from_two_pos(turn(g.rect.min), turn(g.rect.max));
        }
        self.tidy_groups();
    }

    fn reset_transform(&mut self) {
        if !self.any_selected() {
            return;
        }
        self.push_undo();
        for it in self.items.iter_mut().filter(|i| i.selected) {
            it.scale = 1.0;
            it.rotation = 0.0;
            it.flip_x = false;
            it.flip_y = false;
        }
    }

    fn reorder(&mut self, to_front: bool) {
        if !self.any_selected() {
            return;
        }
        self.push_undo();
        let (sel, rest): (Vec<Item>, Vec<Item>) =
            std::mem::take(&mut self.items).into_iter().partition(|i| i.selected);
        self.items = if to_front {
            rest.into_iter().chain(sel).collect()
        } else {
            sel.into_iter().chain(rest).collect()
        };
    }

    fn target_indices(&self) -> Vec<usize> {
        let sel: Vec<usize> = (0..self.items.len()).filter(|&i| self.items[i].selected).collect();
        if sel.is_empty() {
            (0..self.items.len()).collect()
        } else {
            sel
        }
    }

    /// Shelf-pack the selection (or everything) into a compact block. Whole groups are packed as
    /// one piece each; a single group on its own has its items packed inside it.
    fn arrange(&mut self) {
        let idxs = self.target_indices();
        let targets: HashSet<usize> = idxs.iter().copied().collect();
        let mut whole: HashMap<u64, Rect> = self.groups.iter().map(|g| (g.id, g.rect)).collect();
        for (i, it) in self.items.iter().enumerate() {
            if let Some(g) = it.group.filter(|_| !targets.contains(&i)) {
                whole.remove(&g);
            }
        }
        let first = idxs.first().and_then(|&i| self.items[i].group);
        let inside = first.filter(|g| {
            whole.contains_key(g) && idxs.iter().all(|&i| self.items[i].group == Some(*g))
        });
        if let Some(g) = inside {
            whole.remove(&g);
        }
        // What moves together: bounds, items and the group whose border comes along.
        let mut pieces: Vec<(Rect, Vec<usize>, Option<u64>)> = Vec::new();
        for i in idxs {
            let it = &self.items[i];
            match it.group.and_then(|g| Some((g, *whole.get(&g)?))) {
                Some((g, r)) => match pieces.iter_mut().find(|p| p.2 == Some(g)) {
                    Some(p) => p.1.push(i),
                    None => pieces.push((r, vec![i], Some(g))),
                },
                None => pieces.push((it.world_aabb(), vec![i], None)),
            }
        }
        if pieces.len() < 2 {
            return;
        }
        self.push_undo();
        let origin = pieces.iter().map(|p| p.0).reduce(|a, b| a.union(b)).unwrap().min;
        let gap = 8.0;
        let area: f32 = pieces
            .iter()
            .map(|(r, ..)| (r.width() + gap) * (r.height() + gap))
            .sum();
        let max_w = pieces.iter().map(|(r, ..)| r.width()).fold(0.0, f32::max);
        let row_w = (area.sqrt() * 1.25).max(max_w);
        pieces.sort_by(|a, b| b.0.height().total_cmp(&a.0.height()));
        let (mut x, mut y, mut row_h) = (0.0f32, 0.0f32, 0.0f32);
        for (r, members, group) in pieces {
            if x > 0.0 && x + r.width() > row_w {
                x = 0.0;
                y += row_h + gap;
                row_h = 0.0;
            }
            let d = (origin + vec2(x, y)) - r.min;
            for i in members {
                self.items[i].center += d;
            }
            if let Some(g) = self.groups.iter_mut().find(|g| Some(g.id) == group) {
                g.rect = g.rect.translate(d);
            }
            x += r.width() + gap;
            row_h = row_h.max(r.height());
        }
        self.refit_groups(&inside.into_iter().collect());
    }

    /// Give every selected item the same height.
    fn normalize(&mut self) {
        let idxs: Vec<usize> = (0..self.items.len()).filter(|&i| self.items[i].selected).collect();
        if idxs.len() < 2 {
            return;
        }
        self.push_undo();
        let avg = idxs
            .iter()
            .map(|&i| self.items[i].size.y * self.items[i].scale)
            .sum::<f32>()
            / idxs.len() as f32;
        for i in idxs {
            let it = &mut self.items[i];
            it.scale = avg / it.size.y.max(1.0);
        }
    }

    fn recolor_ink(&mut self, c: Color32) {
        if !self.selected().any(Item::is_stroke) && !self.any_link_selected() {
            return;
        }
        self.push_undo();
        for l in self.links.iter_mut().filter(|l| l.selected) {
            l.color = c;
        }
        for it in self.items.iter_mut().filter(|i| i.selected) {
            if let Content::Stroke(s) = &mut it.content {
                s.color = c;
            }
        }
    }

    // ----------------------------------------------------------- titles, links

    /// Open the inline title editor on image `idx`.
    fn start_title_edit(&mut self, idx: usize) {
        self.finish_crop();
        let it = &self.items[idx];
        self.title_edit = Some(TitleEdit {
            id: it.id,
            text: it.title.clone(),
            focus: true,
        });
    }

    /// Title the single selected card: an image, text or file (T / F2 / menu).
    fn title_selected(&mut self, ctx: &egui::Context) {
        match self.single_selected_card() {
            Some(i) => self.start_title_edit(i),
            None => self.set_status(ctx, "Select a single image, text or file to give it a title"),
        }
    }

    /// The only selected item, if it is anything but a stroke.
    fn single_selected_card(&self) -> Option<usize> {
        let mut sel = (0..self.items.len()).filter(|&i| self.items[i].selected);
        let i = sel.next()?;
        (sel.next().is_none() && !self.items[i].is_stroke()).then_some(i)
    }

    /// The attached file of the only selected item, if it is a file card.
    fn single_selected_file(&self) -> Option<Arc<FileAsset>> {
        match &self.items[self.single_selected_card()?].content {
            Content::File(f) => Some(f.clone()),
            Content::Model(m) => Some(m.file.clone()),
            _ => None,
        }
    }

    /// The only selected item, if it is a picture: its original file, named after its title.
    /// `Err` while the picture is still loading.
    fn single_selected_picture(&self) -> Option<Result<FileAsset, ()>> {
        let it = &self.items[self.single_selected_card()?];
        let Content::Image(a) = &it.content else {
            return None;
        };
        if a.bytes.is_empty() {
            return Some(Err(()));
        }
        Some(Ok(FileAsset { name: picture_file_name(&a.name, &it.title, &a.bytes), bytes: a.bytes.clone() }))
    }

    /// Copy the text of the only selected text box (without its markup).
    fn copy_note_text(&mut self, ctx: &egui::Context) -> bool {
        let Some(i) = self.single_selected_card() else {
            return false;
        };
        let text = match &self.items[i].content {
            Content::Text(t) => plain_text(&t.text),
            _ => return false,
        };
        ctx.copy_text(text);
        self.set_status(ctx, "Copied the text");
        true
    }

    // ------------------------------------------------------------- free text

    /// Ink for new text: light on a dark board, dark on a light one.
    fn default_text_color(&self) -> Color32 {
        let b = self.background;
        if b.r() as u32 + b.g() as u32 + b.b() as u32 > 382 {
            INK_COLORS[1]
        } else {
            INK_COLORS[0]
        }
    }

    /// Start a text box whose text begins at `at` (world), and open the editor on it.
    fn add_text(&mut self, at: Pos2) {
        self.add_text_with(None, at, String::new(), None, None);
    }

    /// Text on a background, wrapping like a sticky note (M).
    fn add_text_on_background(&mut self, at: Pos2) {
        self.add_text_with(None, at, String::new(), Some(NOTE_COLORS[0]), Some(NOTE_WRAP));
    }

    /// Add text at `at` (world, its top-left), selected. With no text the editor opens on it;
    /// with text (pasted) it is sized to fit, which needs `ctx`.
    pub(crate) fn add_text_with(&mut self, ctx: Option<&egui::Context>, at: Pos2, text: String, bg: Option<Color32>, wrap: Option<f32>) {
        self.finish_crop();
        self.commit_title();
        self.push_undo();
        self.deselect_all();
        let id = self.alloc_id();
        let scale = (1.0 / self.zoom).clamp(0.05, 20.0);
        let color = match bg {
            Some(b) => ink_on(b),
            None => self.default_text_color(),
        };
        let size = if bg.is_some() { DEFAULT_NOTE_TEXT_SIZE } else { DEFAULT_TEXT_SIZE };
        let mut data = TextData::new(text.clone(), size, color);
        data.bg = bg;
        data.wrap = wrap;
        let pad = data.pad();
        let width = wrap.unwrap_or(size * 4.0);
        let box_size = vec2(width, size * 1.3) + Vec2::splat(pad * 2.0);
        let mut it = Item::new(id, Content::Text(data), at + box_size * scale * 0.5 - Vec2::splat(pad * scale), box_size);
        it.scale = scale;
        it.selected = true;
        it.group = self.groups.iter().rfind(|g| g.rect.contains(at)).map(|g| g.id);
        if let Some(ctx) = ctx {
            fit_text_box(ctx, &mut it);
        }
        self.items.push(it);
        self.tidy_groups();
        if text.trim().is_empty() {
            self.textbox_edit = Some(TextBoxEdit { id, text: String::new(), size, color, focus: true, fresh: true, wrap });
        }
    }

    /// Give the selected text a background (or take it away).
    fn set_text_bg(&mut self, bg: Option<Color32>) {
        let hit = |it: &Item| it.selected && matches!(&it.content, Content::Text(t) if t.bg != bg);
        if !self.items.iter().any(hit) {
            return;
        }
        self.push_undo();
        for it in self.items.iter_mut().filter(|it| it.selected) {
            let Content::Text(t) = &mut it.content else {
                continue;
            };
            let old_pad = t.pad();
            t.bg = bg;
            // Keep the text readable on its new background.
            if let Some(b) = bg {
                if !readable(t.color, b) {
                    t.color = ink_on(b);
                }
            }
            // The box grows or shrinks by the change in padding, keeping the text in place.
            let d = t.pad() - old_pad;
            it.size += Vec2::splat(d * 2.0);
        }
    }

    fn start_text_edit(&mut self, idx: usize) {
        self.finish_crop();
        self.commit_title();
        let it = &self.items[idx];
        if let Content::Text(t) = &it.content {
            self.textbox_edit = Some(TextBoxEdit {
                id: it.id,
                text: t.text.clone(),
                size: t.size,
                color: t.color,
                focus: true,
                fresh: false,
                wrap: t.wrap,
            });
        }
    }

    /// Apply the text being edited. An emptied text box is removed.
    fn commit_textbox(&mut self, ctx: &egui::Context) {
        let Some(edit) = self.textbox_edit.take() else {
            return;
        };
        let Some(i) = self.items.iter().position(|it| it.id == edit.id) else {
            return;
        };
        let text = edit.text.trim_end().to_string();
        if text.trim().is_empty() {
            if edit.fresh {
                self.undo.pop();
            } else {
                self.push_undo();
            }
            self.items.remove(i);
            self.prune_links();
            self.tidy_groups();
            return;
        }
        let Content::Text(t) = &self.items[i].content else {
            return;
        };
        if !edit.fresh && t.text == text && t.size == edit.size && t.color == edit.color && t.wrap == edit.wrap {
            return;
        }
        if !edit.fresh {
            self.push_undo();
        }
        if let Content::Text(t) = &mut self.items[i].content {
            t.text = text;
            t.size = edit.size;
            t.color = edit.color;
            t.wrap = edit.wrap;
        }
        fit_text_box(ctx, &mut self.items[i]);
    }

    fn cancel_textbox(&mut self) {
        if let Some(edit) = self.textbox_edit.take() {
            if edit.fresh {
                if let Some(i) = self.items.iter().position(|it| it.id == edit.id) {
                    self.items.remove(i);
                    self.undo.pop();
                    self.tidy_groups();
                }
            }
        }
    }

    /// The link under `w` on free text: its address.
    fn link_at(&self, ctx: &egui::Context, w: Pos2) -> Option<String> {
        let i = self.hit_item(w).filter(|&i| self.items[i].is_text())?;
        let it = &self.items[i];
        let Content::Text(t) = &it.content else {
            return None;
        };
        if !t.text.contains("](") {
            return None;
        }
        // In the text's own frame: upright, from its top-left corner, in local board units.
        let p = rotate(w - it.center, -it.rotation) / it.scale + it.size * 0.5 - Vec2::splat(t.pad());
        let (mut job, links) = rich_job_links(&t.text, t.size, t.color, false);
        if let Some(wrap) = t.wrap {
            job.wrap.max_width = wrap;
        }
        let g = ctx.fonts_mut(|f| f.layout_job(job));
        links.into_iter().find_map(|(range, url)| {
            let a = g.pos_from_cursor(egui::text::CCursor::new(range.start));
            let b = g.pos_from_cursor(egui::text::CCursor::new(range.end));
            Rect::from_min_max(pos2(a.min.x, a.min.y), pos2(b.max.x, a.max.y.max(b.max.y)))
                .contains(p.to_pos2())
                .then_some(url)
        })
    }

    /// Open a link from a board, if it is a web or mail address.
    fn open_link(&mut self, ctx: &egui::Context, url: &str) {
        if rich::is_safe_url(url) {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        } else {
            self.set_status(ctx, format!("Not opened: only web and mail links open ({url})"));
        }
    }

    /// Make the selection of the text field a link and select its address to type over.
    fn insert_link(ctx: &egui::Context, id: Id, text: &mut String) {
        let mut state = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
        let chars = text.chars().count();
        let (a, b) = match state.cursor.char_range() {
            Some(r) => {
                let (x, y) = (r.primary.index.min(chars), r.secondary.index.min(chars));
                (x.min(y), x.max(y))
            }
            None => (chars, chars),
        };
        let byte = |c: usize| text.char_indices().nth(c).map(|(i, _)| i).unwrap_or(text.len());
        let (new, sel) = rich::make_link(text, byte(a)..byte(b));
        let char_at = |i: usize| new[..i].chars().count();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(char_at(sel.start)),
            egui::text::CCursor::new(char_at(sel.end)),
        )));
        *text = new;
        state.store(ctx, id);
    }

    /// The only selected item, if it is free text.
    fn single_selected_text(&self) -> Option<usize> {
        self.single_selected_card().filter(|&i| self.items[i].is_text())
    }

    fn commit_title(&mut self) {
        let Some(edit) = self.title_edit.take() else {
            return;
        };
        let text = edit.text.trim().to_string();
        let Some(i) = self.items.iter().position(|it| it.id == edit.id) else {
            return;
        };
        let it = &self.items[i];
        if it.title != text {
            // A new title goes on whichever edge is on top now; renaming keeps it in place.
            let edge = if it.title.is_empty() { it.upward_edge() } else { it.title_edge };
            self.push_undo();
            self.items[i].title = text;
            self.items[i].title_edge = edge;
        }
    }

    fn has_selected_image(&self) -> bool {
        self.selected().any(|it| !it.is_stroke())
    }

    /// Set the label colour of the selected images (`None`: default).
    fn set_tag(&mut self, tag: Option<Color32>) {
        let ids: Vec<u64> = self.selected().filter(|it| !it.is_stroke()).map(|it| it.id).collect();
        self.set_tag_of(&ids, tag);
    }

    fn set_tag_of(&mut self, ids: &[u64], tag: Option<Color32>) {
        let hit = |it: &Item| ids.contains(&it.id) && !it.is_stroke();
        if !self.items.iter().any(|it| hit(it) && it.tag != tag) {
            return;
        }
        self.push_undo();
        for it in self.items.iter_mut().filter(|it| hit(it)) {
            it.tag = tag;
        }
    }

    /// Image whose title bar colour square is under `w`.
    fn hit_swatch(&self, w: Pos2) -> Option<usize> {
        let i = self.hit_item(w)?;
        let it = &self.items[i];
        (!it.is_stroke() && it.title_bar()?.hit_swatch(w)).then_some(i)
    }

    /// The label palette for the card whose colour square was clicked. Colours every selected
    /// image when that card is part of the selection, otherwise just the card.
    fn tag_picker(&mut self, ctx: &egui::Context) {
        let Some(picker) = &self.tag_picker else {
            return;
        };
        let (id, at) = (picker.id, picker.at);
        let Some(card) = self.item_by_id(id) else {
            self.tag_picker = None;
            return;
        };
        let ids: Vec<u64> = if card.selected {
            self.selected().filter(|it| !it.is_stroke()).map(|it| it.id).collect()
        } else {
            vec![id]
        };
        let current = card.tag;
        let mut chosen = None;
        let resp = egui::Area::new(Id::new("tag-picker"))
            .fixed_pos(at)
            .order(Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for c in TAG_COLORS {
                            if swatch(ui, c, current == Some(c)).on_hover_text("Label colour").clicked() {
                                chosen = Some(Some(c));
                            }
                        }
                        if swatch(ui, Color32::TRANSPARENT, current.is_none())
                            .on_hover_text("No label colour")
                            .clicked()
                        {
                            chosen = Some(None);
                        }
                    });
                });
            });
        let pressed_outside = ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer.interact_pos().is_some_and(|p| !resp.response.rect.contains(p))
        });
        if let Some(tag) = chosen {
            self.set_tag_of(&ids, tag);
            self.tag_picker = None;
        } else if pressed_outside || ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.tag_picker = None;
        }
    }

    /// Connect a spot on one item to a spot on another (content coordinates).
    fn add_link(&mut self, from: u64, from_at: Pos2, to: u64, to_at: Pos2) {
        self.push_undo();
        self.deselect_all();
        let id = self.alloc_id();
        self.links.push(Link {
            id,
            from,
            to,
            from_at,
            to_at,
            color: self.pen_color,
            arrow: true,
            selected: true,
        });
    }

    fn reverse_links(&mut self) {
        if !self.any_link_selected() {
            return;
        }
        self.push_undo();
        for l in self.links.iter_mut().filter(|l| l.selected) {
            std::mem::swap(&mut l.from, &mut l.to);
        }
    }

    fn set_link_arrows(&mut self, arrow: bool) {
        if !self.links.iter().any(|l| l.selected && l.arrow != arrow) {
            return;
        }
        self.push_undo();
        for l in self.links.iter_mut().filter(|l| l.selected) {
            l.arrow = arrow;
        }
    }

    /// Move to the next larger (`dir` > 0) or smaller preset grid size, KiCad style.
    fn step_grid(&mut self, dir: i32) {
        let next = if dir > 0 {
            GRID_PRESETS.iter().find(|&&g| g > self.grid_size + 1e-3)
        } else {
            GRID_PRESETS.iter().rev().find(|&&g| g < self.grid_size - 1e-3)
        };
        if let Some(&g) = next {
            self.set_grid_size(g);
        }
        self.grid = true;
    }

    fn set_grid_size(&mut self, g: f32) {
        let g = g.clamp(1.0, 2000.0);
        if g != self.grid_size {
            self.grid_size = g;
            self.touch();
        }
    }

    fn set_tool(&mut self, tool: Tool) {
        self.finish_crop();
        self.export_mode = false;
        self.tool = tool;
    }

    // ------------------------------------------------------------------ export

    fn toggle_export_mode(&mut self) {
        self.finish_crop();
        self.export_mode = !self.export_mode;
        self.tool = Tool::Select;
    }

    fn active_set(&self) -> &ExportSet {
        &self.export_sets[self.export_set]
    }

    fn active_set_mut(&mut self) -> &mut ExportSet {
        &mut self.export_sets[self.export_set]
    }

    fn select_export_set(&mut self, i: usize) {
        if i < self.export_sets.len() && i != self.export_set {
            self.export_set = i;
            self.export_sel = None;
        }
    }

    /// A set name not used yet, like "Pages 2".
    fn unused_set_name(&self, base: &str) -> String {
        let taken = |n: &str| self.export_sets.iter().any(|s| s.name == n);
        if !taken(base) {
            return base.to_string();
        }
        (2..).map(|i| format!("{base} {i}")).find(|n| !taken(n)).unwrap()
    }

    /// Too small to be a page at the current zoom.
    fn region_too_small(&self, r: Rect) -> bool {
        r.width() * self.zoom < 4.0 || r.height() * self.zoom < 4.0
    }

    /// Add a page showing `r` (world) to the active set, unless it is too small to see.
    fn add_export_region(&mut self, ctx: &egui::Context, r: Rect) {
        if self.region_too_small(r) {
            self.set_status(ctx, "Drag a larger region to add a page");
        } else {
            self.push_undo();
            let set = self.active_set_mut();
            set.regions.push(r);
            self.export_sel = Some(set.regions.len() - 1);
        }
    }

    /// Remove the selected page, or the last one when none is selected.
    fn remove_export_region(&mut self) {
        let n = self.active_set().regions.len();
        let Some(i) = self.export_sel.filter(|&i| i < n).or(n.checked_sub(1)) else {
            return;
        };
        self.push_undo();
        self.active_set_mut().regions.remove(i);
        let n = n - 1;
        // Keep a selection so repeated Del works through the pages.
        self.export_sel = self.export_sel.map(|_| i.min(n.saturating_sub(1))).filter(|_| n > 0);
    }

    /// Move the selected page by `d` (world).
    fn nudge_export_region(&mut self, d: Vec2) {
        let Some(i) = self.export_sel else {
            return;
        };
        if i >= self.active_set().regions.len() {
            return;
        }
        self.push_undo();
        let r = &mut self.active_set_mut().regions[i];
        *r = r.translate(d);
    }

    /// The page of the active set under `screen`, and which part of it: an edge or corner
    /// (resize) or the inside (move). The selected page wins, then the topmost (last).
    fn hit_region(&self, screen: Pos2) -> Option<(usize, CropGrip)> {
        let regions = &self.active_set().regions;
        let order = self
            .export_sel
            .filter(|&i| i < regions.len())
            .into_iter()
            .chain((0..regions.len()).rev().filter(|&i| Some(i) != self.export_sel));
        let tol = REGION_EDGE_PX;
        for i in order {
            let r = regions[i];
            let s = Rect::from_two_pos(self.w2s(r.min), self.w2s(r.max));
            if !s.expand(tol).contains(screen) {
                continue;
            }
            // Corner handles reach a little further than the edges.
            let near = |a: f32, b: f32, t: f32| (a - b).abs() <= t;
            let ct = tol + 3.0;
            let corner = |x: f32, y: f32| near(screen.x, x, ct) && near(screen.y, y, ct);
            let (l, t, rr, b) = if corner(s.left(), s.top()) {
                (true, true, false, false)
            } else if corner(s.right(), s.top()) {
                (false, true, true, false)
            } else if corner(s.right(), s.bottom()) {
                (false, false, true, true)
            } else if corner(s.left(), s.bottom()) {
                (true, false, false, true)
            } else {
                // Small pages on screen keep a middle to move them by.
                let tol = tol.min(s.width() / 4.0).min(s.height() / 4.0).max(2.0);
                (
                    near(screen.x, s.left(), tol),
                    near(screen.y, s.top(), tol),
                    near(screen.x, s.right(), tol),
                    near(screen.y, s.bottom(), tol),
                )
            };
            if l || t || rr || b {
                return Some((i, CropGrip::Edges { left: l, top: t, right: rr, bottom: b }));
            }
            if s.contains(screen) {
                return Some((i, CropGrip::Slide));
            }
        }
        None
    }

    /// The page being moved or resized, from its rect at the start of the drag.
    fn drag_region(&mut self, index: usize, grip: CropGrip, orig: Rect, start: Pos2, w: Pos2, shift: bool) {
        let g = self.grid_size;
        let r = match grip {
            CropGrip::Slide => {
                let mut d = w - start;
                if shift {
                    d = snap(orig.min + d, g) - orig.min;
                }
                orig.translate(d)
            }
            CropGrip::Edges {
                left,
                top,
                right,
                bottom,
            } => {
                let w = if shift { snap(w, g) } else { w };
                let mut r = orig;
                if left {
                    r.min.x = w.x;
                }
                if right {
                    r.max.x = w.x;
                }
                if top {
                    r.min.y = w.y;
                }
                if bottom {
                    r.max.y = w.y;
                }
                // Dragging an edge past the opposite one flips the page over it.
                Rect::from_two_pos(r.min, r.max)
            }
        };
        if let Some(slot) = self.active_set_mut().regions.get_mut(index) {
            *slot = r;
        }
    }

    fn file_stem(&self) -> String {
        self.location.as_ref().map(Location::stem).unwrap_or_else(|| "board".into())
    }

    /// The PDF file name (without extension) for exporting `set` on its own.
    fn export_file_name(&self, set: &ExportSet) -> String {
        if self.export_sets.len() == 1 {
            self.file_stem()
        } else {
            format!("{} - {}", self.file_stem(), safe_file_name(&set.name))
        }
    }

    /// Distinct PDF file names (without extension) for exporting each of `sets`.
    fn export_all_file_names(&self, sets: &[ExportSet]) -> Vec<String> {
        let stem = self.file_stem();
        let mut used = HashSet::new();
        sets.iter()
            .map(|set| {
                // Sets with the same (or an unusable) name still get their own file.
                let base = format!("{stem} - {}", safe_file_name(&set.name));
                let mut name = base.clone();
                let mut n = 2;
                while !used.insert(name.to_lowercase()) {
                    name = format!("{base} ({n})");
                    n += 1;
                }
                name
            })
            .collect()
    }

    /// What every export draws: the items and links as they are now.
    fn export_board(&self) -> export::Board {
        let links = self
            .link_lines()
            .into_iter()
            .map(|(i, a, b)| export::LinkLine {
                a,
                b,
                color: self.links[i].color,
                arrow: self.links[i].arrow,
            })
            .collect();
        export::Board {
            items: self.items.clone(),
            links,
            groups: self.groups.iter().map(|g| g.rect).collect(),
            background: self.background,
        }
    }

    /// Ask where to save, then write the active set as a PDF in the background.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_export(&mut self, ctx: &egui::Context) {
        if self.active_set().regions.is_empty() {
            self.set_status(ctx, "Drag on the board to choose what to export");
            return;
        }
        let name = self.export_file_name(self.active_set());
        let Some(mut path) = rfd::FileDialog::new()
            .add_filter("PDF", &["pdf"])
            .set_file_name(format!("{name}.pdf"))
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("pdf");
        }
        let set = self.active_set().clone();
        self.exporting += 1;
        self.export_mode = false;
        export::spawn(path, self.export_board(), set.regions, set.opts, self.tx.clone(), ctx.clone());
    }

    /// Ask for a folder, then write every set that has pages as its own PDF there.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_export_all(&mut self, ctx: &egui::Context) {
        let sets: Vec<ExportSet> = self.export_sets.iter().filter(|s| !s.regions.is_empty()).cloned().collect();
        if sets.is_empty() {
            self.set_status(ctx, "No set has any pages yet");
            return;
        }
        let mut dialog = rfd::FileDialog::new();
        if let Some(dir) = self.location.as_ref().and_then(|Location::File(p)| p.parent()) {
            dialog = dialog.set_directory(dir);
        }
        let Some(dir) = dialog.pick_folder() else {
            return;
        };
        let board = Arc::new(self.export_board());
        let names = self.export_all_file_names(&sets);
        for (set, name) in sets.into_iter().zip(names) {
            self.exporting += 1;
            export::spawn_shared(
                dir.join(format!("{name}.pdf")),
                board.clone(),
                set.regions,
                set.opts,
                self.tx.clone(),
                ctx.clone(),
            );
        }
        self.export_mode = false;
    }

    // ------------------------------------------------------------------- crop

    fn single_selected_image(&self) -> Option<usize> {
        let mut sel = (0..self.items.len()).filter(|&i| self.items[i].selected);
        let i = sel.next()?;
        (sel.next().is_none() && matches!(self.items[i].content, Content::Image(_))).then_some(i)
    }

    /// Index and source size of the image being cropped.
    fn crop_target(&self) -> Option<(usize, Vec2)> {
        let id = self.cropping.as_ref()?.id;
        let idx = self.items.iter().position(|i| i.id == id)?;
        match &self.items[idx].content {
            Content::Image(a) => Some((idx, a.size)),
            _ => None,
        }
    }

    fn start_crop(&mut self, ctx: &egui::Context) {
        let Some(idx) = self.single_selected_image() else {
            self.set_status(ctx, "Select a single image to crop");
            return;
        };
        self.tool = Tool::Select;
        self.export_mode = false;
        self.push_undo();
        self.cropping = Some(CropState {
            id: self.items[idx].id,
            orig: self.items[idx].clone(),
        });
    }

    fn finish_crop(&mut self) {
        let Some(state) = self.cropping.take() else {
            return;
        };
        let unchanged = self
            .items
            .iter()
            .find(|i| i.id == state.id)
            .is_none_or(|i| i.crop == state.orig.crop && i.center == state.orig.center);
        if unchanged {
            self.drop_crop_undo();
        }
    }

    /// Forget the undo step of a crop that changed nothing, and any border growth along the way.
    fn drop_crop_undo(&mut self) {
        if let Some(before) = self.undo.pop() {
            self.groups = before.groups;
        }
    }

    fn cancel_crop(&mut self) {
        let Some(state) = self.cropping.take() else {
            return;
        };
        if let Some(it) = self.items.iter_mut().find(|i| i.id == state.id) {
            it.center = state.orig.center;
            it.size = state.orig.size;
            it.crop = state.orig.crop;
        }
        self.drop_crop_undo();
    }

    fn toggle_crop(&mut self, ctx: &egui::Context) {
        if self.cropping.is_some() {
            self.finish_crop();
        } else {
            self.start_crop(ctx);
        }
    }

    fn reset_crop(&mut self) {
        self.finish_crop();
        let targets: Vec<usize> = (0..self.items.len())
            .filter(|&i| {
                let it = &self.items[i];
                it.selected && it.crop != FULL_CROP && matches!(it.content, Content::Image(_))
            })
            .collect();
        if targets.is_empty() {
            return;
        }
        self.push_undo();
        for i in targets {
            if let Content::Image(a) = &self.items[i].content {
                let full = a.size;
                let orig = self.items[i].clone();
                self.items[i].set_crop_px(&orig, full, Rect::from_min_size(Pos2::ZERO, full), true);
            }
        }
    }

    /// Screen positions of the eight crop handles.
    fn crop_grips(&self) -> Vec<(Pos2, CropGrip)> {
        let Some((idx, full)) = self.crop_target() else {
            return Vec::new();
        };
        let it = &self.items[idx];
        let r = it.crop_px(full);
        [
            (0.0, 0.0),
            (0.5, 0.0),
            (1.0, 0.0),
            (1.0, 0.5),
            (1.0, 1.0),
            (0.5, 1.0),
            (0.0, 1.0),
            (0.0, 0.5),
        ]
        .into_iter()
        .map(|(fx, fy): (f32, f32)| {
            let px = pos2(
                r.min.x + r.width() * fx,
                r.min.y + r.height() * fy,
            );
            let grip = CropGrip::Edges {
                left: fx == 0.0,
                top: fy == 0.0,
                right: fx == 1.0,
                bottom: fy == 1.0,
            };
            (self.w2s(it.px_to_world(full, px)), grip)
        })
        .collect()
    }

    fn hit_crop(&self, screen: Pos2) -> Option<CropGrip> {
        if let Some((_, grip)) = self
            .crop_grips()
            .into_iter()
            .find(|(p, _)| p.distance(screen) <= HANDLE_PX + 2.0)
        {
            return Some(grip);
        }
        let (idx, full) = self.crop_target()?;
        let px = self.items[idx].world_to_px(full, self.s2w(screen));
        Rect::from_min_size(Pos2::ZERO, full)
            .contains(px)
            .then_some(CropGrip::Slide)
    }

    fn drag_crop(&mut self, grip: CropGrip, orig: &Item, start_px: Pos2, w: Pos2) {
        let Some((idx, full)) = self.crop_target() else {
            return;
        };
        let px = orig.world_to_px(full, w);
        let r0 = orig.crop_px(full);
        let min = MIN_CROP_PX.min(full.x).min(full.y);
        match grip {
            CropGrip::Edges {
                left,
                top,
                right,
                bottom,
            } => {
                let mut r = r0;
                if left {
                    r.min.x = px.x.clamp(0.0, r.max.x - min);
                }
                if right {
                    r.max.x = px.x.clamp(r.min.x + min, full.x);
                }
                if top {
                    r.min.y = px.y.clamp(0.0, r.max.y - min);
                }
                if bottom {
                    r.max.y = px.y.clamp(r.min.y + min, full.y);
                }
                self.items[idx].set_crop_px(orig, full, r, true);
            }
            CropGrip::Slide => {
                // Move the picture with the pointer: the visible window moves the other way.
                let r = r0.translate(start_px - px);
                let shift = |lo: f32, hi: f32, max: f32| {
                    if lo < 0.0 {
                        -lo
                    } else if hi > max {
                        max - hi
                    } else {
                        0.0
                    }
                };
                let r = r.translate(vec2(
                    shift(r.min.x, r.max.x, full.x),
                    shift(r.min.y, r.max.y, full.y),
                ));
                self.items[idx].set_crop_px(orig, full, r, false);
            }
        }
    }

    // ---------------------------------------------------------------- sketching

    fn commit_stroke(&mut self, points: Vec<Pos2>) {
        if points.is_empty() {
            return;
        }
        let width = self.pen_width;
        let (center, size, local) = stroke_geometry(&points, width);
        self.push_undo();
        let id = self.alloc_id();
        let mut it = Item::new(
            id,
            Content::Stroke(StrokeData {
                points: Arc::new(local),
                color: self.pen_color,
                width,
            }),
            center,
            size,
        );
        // Drawn in a group, it joins it.
        it.group = self.groups.iter().rfind(|g| it.mostly_inside(g.rect)).map(|g| g.id);
        self.items.push(it);
        self.tidy_groups();
    }

    /// Erase stroke parts within `radius` (world units) of `w`, splitting strokes as needed.
    fn erase_at(&mut self, w: Pos2, radius: f32) -> bool {
        // Links the eraser touches go away whole.
        let doomed: HashSet<usize> = self
            .link_lines()
            .into_iter()
            .filter(|&(_, a, b)| segment_distance(w, a, b) <= radius)
            .map(|(i, ..)| i)
            .collect();
        let mut changed = !doomed.is_empty();
        if changed {
            let mut i = 0;
            self.links.retain(|_| {
                i += 1;
                !doomed.contains(&(i - 1))
            });
        }
        let mut i = 0;
        while i < self.items.len() {
            let it = &self.items[i];
            let Content::Stroke(s) = &it.content else {
                i += 1;
                continue;
            };
            if !it.world_aabb().expand(radius).contains(w) {
                i += 1;
                continue;
            }
            let local = it.world_to_local(w).to_pos2();
            let r = radius / it.scale + s.width * 0.5;
            if polyline_distance(&s.points, local) > r {
                i += 1;
                continue;
            }
            let mut runs: Vec<Vec<Pos2>> = Vec::new();
            let mut cur: Vec<Pos2> = Vec::new();
            for p in s.points.iter() {
                if p.distance(local) <= r {
                    if !cur.is_empty() {
                        runs.push(std::mem::take(&mut cur));
                    }
                    continue;
                }
                if let Some(prev) = cur.last() {
                    if segment_distance(local, *prev, *p) <= r {
                        runs.push(std::mem::take(&mut cur));
                    }
                }
                cur.push(*p);
            }
            if !cur.is_empty() {
                runs.push(cur);
            }
            let width = s.width * it.scale;
            let color = s.color;
            let group = it.group;
            let pieces: Vec<Item> = runs
                .into_iter()
                .map(|run| {
                    let world: Vec<Pos2> =
                        run.iter().map(|p| it.local_to_world(p.to_vec2())).collect();
                    let (center, size, local) = stroke_geometry(&world, width);
                    let mut piece = Item::new(
                        0,
                        Content::Stroke(StrokeData {
                            points: Arc::new(local),
                            color,
                            width,
                        }),
                        center,
                        size,
                    );
                    piece.group = group;
                    piece
                })
                .collect();
            let n = pieces.len();
            self.items.splice(i..i + 1, pieces);
            for k in i..i + n {
                self.items[k].id = self.alloc_id();
            }
            i += n;
            changed = true;
        }
        // Erasing a linked stroke replaces it with new pieces.
        self.prune_links();
        self.tidy_groups();
        changed
    }

    // -------------------------------------------------------------- clipboard

    #[cfg(not(target_arch = "wasm32"))]
    fn paste(&mut self, ctx: &egui::Context, text: Option<String>) {
        let at = self.cursor_world(ctx);
        if let Some(cb) = self.clipboard.as_mut() {
            if let Ok(img) = cb.get_image() {
                self.loading += 1;
                loader::load_rgba(
                    img.width,
                    img.height,
                    img.bytes.into_owned(),
                    at,
                    Self::max_side(ctx),
                    self.tx.clone(),
                    ctx.clone(),
                );
                return;
            }
        }
        let text = text.or_else(|| self.clipboard.as_mut().and_then(|cb| cb.get_text().ok()));
        let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
            return;
        };
        let paths: Vec<PathBuf> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| PathBuf::from(l.strip_prefix("file://").map(percent_decode).unwrap_or(l.into())))
            .collect();
        if paths.iter().all(|p| p.is_file()) {
            let (scenes, images): (Vec<_>, Vec<_>) =
                paths.into_iter().partition(|p| is_scene_path(p));
            if !images.is_empty() {
                self.start_file_load(ctx, images, at);
            }
            if let Some(s) = scenes.into_iter().next() {
                self.request(ctx, Pending::Open(Some(s)));
            }
        } else {
            // Plain text becomes a text box, wrapped to a readable width.
            self.add_text_with(Some(ctx), at, text, None, Some(PASTE_WRAP));
        }
    }

    /// The first selected image, cropped, as RGBA pixels.
    fn selected_image_pixels(&self) -> Option<Result<image::RgbaImage, String>> {
        let it = self
            .selected()
            .find(|i| matches!(i.content, Content::Image(_) | Content::Model(_)))?;
        if let Content::Model(m) = &it.content {
            return Some(Ok(model::render(&m.mesh, m.view, MODEL_STILL_PX, 2)));
        }
        let Content::Image(a) = &it.content else {
            return None;
        };
        let crop = it.crop;
        Some(loader::decode_dynamic(&a.bytes).map(|img| {
            let (w, h) = (img.width() as f32, img.height() as f32);
            let px = Rect::from_min_max(
                pos2(crop.min.x * w, crop.min.y * h),
                pos2(crop.max.x * w, crop.max.y * h),
            );
            img.crop_imm(
                px.min.x.round() as u32,
                px.min.y.round() as u32,
                (px.width().round() as u32).max(1),
                (px.height().round() as u32).max(1),
            )
            .to_rgba8()
        }))
    }

    /// Copies the first selected image (cropped), or the selected text, to the system
    /// clipboard.
    #[cfg(not(target_arch = "wasm32"))]
    fn copy(&mut self, ctx: &egui::Context) -> bool {
        let Some(pixels) = self.selected_image_pixels() else {
            return self.copy_note_text(ctx);
        };
        let result = pixels.and_then(|rgba| {
            let data = arboard::ImageData {
                width: rgba.width() as usize,
                height: rgba.height() as usize,
                bytes: rgba.into_raw().into(),
            };
            self.clipboard
                .as_mut()
                .ok_or("no clipboard".to_string())?
                .set_image(data)
                .map_err(|e| e.to_string())
        });
        match result {
            Ok(()) => {
                self.set_status(ctx, "Copied to clipboard");
                true
            }
            Err(e) => {
                self.set_status(ctx, format!("Copy failed: {e}"));
                false
            }
        }
    }

    // ------------------------------------------------------------------ input

    #[cfg(not(target_arch = "wasm32"))]
    fn handle_dropped(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if dropped.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = dropped.into_iter().filter_map(|f| f.path).collect();
        let (scenes, images): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| is_scene_path(p));
        if !images.is_empty() {
            let at = self.cursor_world(ctx);
            self.start_file_load(ctx, images, at);
        }
        if let Some(s) = scenes.into_iter().next() {
            self.request(ctx, Pending::Open(Some(s)));
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() || self.pending.is_some() || !self.pdf_dialogs.is_empty() {
            return;
        }
        let events = ctx.input(|i| i.events.clone());
        for ev in events {
            match ev {
                Event::Paste(text) => {
                    self.paste_via_event = true;
                    self.paste(ctx, Some(text));
                }
                Event::Copy => {
                    self.copy(ctx);
                }
                Event::Cut => {
                    if self.copy(ctx) {
                        self.delete_selected();
                    }
                }
                // egui-winit swallows the Ctrl+V press when the clipboard holds no text
                // (e.g. an image), but still reports the release. (In the browser, pasted
                // images arrive through the page's paste event instead.)
                #[cfg(not(target_arch = "wasm32"))]
                Event::Key {
                    key: Key::V,
                    pressed: false,
                    modifiers,
                    ..
                } if modifiers.command => {
                    if !std::mem::take(&mut self.paste_via_event) {
                        self.paste(ctx, None);
                    }
                }
                _ => {}
            }
        }

        let k = |m: Modifiers, key: Key| ctx.input_mut(|i| i.consume_key(m, key));
        let cmd = Modifiers::COMMAND;
        let cmd_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        let none = Modifiers::NONE;

        if k(cmd, Key::E) {
            self.toggle_export_mode();
        }
        if self.export_mode {
            if k(none, Key::Escape) {
                // First drop the page selection, then leave.
                if self.export_sel.take().is_none() {
                    self.export_mode = false;
                }
            } else if k(none, Key::Enter) {
                self.start_export(ctx);
            } else if k(none, Key::Delete) || k(none, Key::Backspace) {
                self.remove_export_region();
            }
            // Arrows nudge the selected page by a board pixel, or a grid step with Shift.
            for (key, d) in [
                (Key::ArrowLeft, vec2(-1.0, 0.0)),
                (Key::ArrowRight, vec2(1.0, 0.0)),
                (Key::ArrowUp, vec2(0.0, -1.0)),
                (Key::ArrowDown, vec2(0.0, 1.0)),
            ] {
                if self.export_sel.is_some() {
                    if k(none, key) {
                        self.nudge_export_region(d);
                    } else if k(Modifiers::SHIFT, key) {
                        self.nudge_export_region(d * self.grid_size);
                    }
                }
            }
        }

        if self.cropping.is_some() {
            if k(none, Key::Escape) {
                self.cancel_crop();
            } else if k(none, Key::Enter) || k(none, Key::C) {
                self.finish_crop();
            }
        } else if k(none, Key::C) {
            self.start_crop(ctx);
        } else if !self.export_mode {
            if let Some(i) = self.single_selected_text() {
                if k(none, Key::Enter) {
                    self.start_text_edit(i);
                }
            } else if let Some(f) = self.single_selected_file() {
                if k(none, Key::Enter) {
                    self.open_attachment(ctx, &f);
                }
            }
        }
        if k(none, Key::M) && !self.export_mode {
            let at = self.cursor_world(ctx);
            self.add_text_on_background(at);
            // The M keypress also arrives as typed text; keep it out of the text.
            ctx.input_mut(|i| i.events.retain(|e| !matches!(e, Event::Text(_))));
        }
        if k(none, Key::U) {
            self.attach_dialog(ctx);
        }

        if k(cmd_shift, Key::Z) || k(cmd, Key::Y) {
            self.redo();
        } else if k(cmd, Key::Z) {
            self.undo();
        }
        if k(cmd_shift, Key::S) {
            self.save_board(ctx, true);
        } else if k(cmd, Key::S) {
            self.save_board(ctx, false);
        }
        if k(cmd_shift, Key::T) {
            #[cfg(not(target_arch = "wasm32"))]
            self.toggle_on_top(ctx);
        } else if k(cmd, Key::T) {
            self.reset_transform();
        }
        if k(cmd, Key::O) {
            self.request(ctx, Pending::Open(None));
        }
        if k(cmd, Key::N) {
            self.request(ctx, Pending::New);
        }
        if k(cmd, Key::I) {
            self.import_dialog(ctx);
        }
        if k(cmd, Key::A) {
            self.select_all();
        }
        if k(cmd, Key::D) {
            self.duplicate();
        }
        if k(cmd, Key::P) {
            self.arrange();
        }
        if k(cmd_shift, Key::G) {
            self.ungroup_selected();
        } else if k(cmd, Key::G) {
            self.group_selected(ctx);
        }
        if k(cmd, Key::Num0) {
            let c = self.canvas_rect.center();
            self.zoom_at(c, 1.0 / self.zoom);
        }
        if k(cmd, Key::Equals) || k(cmd, Key::Plus) {
            self.zoom_at(self.canvas_rect.center(), 1.25);
        }
        if k(cmd, Key::Minus) {
            self.zoom_at(self.canvas_rect.center(), 0.8);
        }
        if k(none, Key::Delete) || k(none, Key::Backspace) {
            self.delete_selected();
        }
        if k(none, Key::Escape) {
            if self.tool != Tool::Select {
                self.tool = Tool::Select;
            } else {
                self.deselect_all();
            }
        }
        if k(Modifiers::SHIFT, Key::H) {
            self.flip(false);
        } else if k(none, Key::H) {
            self.flip(true);
        }
        if k(Modifiers::SHIFT, Key::R) {
            self.rotate_quarter(false);
        } else if k(none, Key::R) {
            self.rotate_quarter(true);
        }
        if k(none, Key::F) {
            self.fit();
        }
        if k(none, Key::S) || k(none, Key::V) {
            self.set_tool(Tool::Select);
        }
        if k(none, Key::B) || k(none, Key::P) {
            self.set_tool(Tool::Pen);
        }
        if k(none, Key::E) {
            self.set_tool(Tool::Eraser);
        }
        if k(none, Key::L) {
            self.set_tool(Tool::Link);
        }
        if k(Modifiers::SHIFT, Key::T) {
            self.set_tool(Tool::Text);
        }
        if k(none, Key::T) || k(none, Key::F2) {
            self.title_selected(ctx);
            // The T keypress also arrives as typed text; keep it out of the new title.
            ctx.input_mut(|i| i.events.retain(|e| !matches!(e, Event::Text(_))));
        }
        if k(none, Key::G) {
            self.grid = !self.grid;
        }
        if k(Modifiers::SHIFT, Key::N) {
            self.step_grid(-1);
        } else if k(none, Key::N) {
            self.step_grid(1);
        }
        if k(none, Key::Tab) {
            self.show_toolbar = !self.show_toolbar;
        }
        if k(none, Key::F1) {
            self.show_help = !self.show_help;
        }
        if k(none, Key::PageUp) {
            self.reorder(true);
        }
        if k(none, Key::PageDown) {
            self.reorder(false);
        }
        if k(none, Key::OpenBracket) {
            self.resize_brush(1.0 / 1.25);
        }
        if k(none, Key::CloseBracket) {
            self.resize_brush(1.25);
        }
    }

    fn resize_brush(&mut self, f: f32) {
        if self.tool == Tool::Eraser {
            self.eraser_radius = (self.eraser_radius * f).clamp(2.0, 200.0);
        } else {
            self.pen_width = (self.pen_width * f).clamp(0.5, 200.0);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn toggle_on_top(&mut self, ctx: &egui::Context) {
        self.always_on_top = !self.always_on_top;
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(if self.always_on_top {
            egui::WindowLevel::AlwaysOnTop
        } else {
            egui::WindowLevel::Normal
        }));
    }

    fn begin_primary_drag(&mut self, origin: Pos2, mods: Modifiers) {
        let w = self.s2w(origin);
        if self.export_mode {
            // Alt always draws a new page, even on top of an existing one.
            if let Some((index, grip)) = self.hit_region(origin).filter(|_| !mods.alt) {
                self.push_undo();
                self.export_sel = Some(index);
                self.drag = Drag::RegionEdit {
                    index,
                    grip,
                    orig: self.active_set().regions[index],
                    start: w,
                };
                return;
            }
            let w = if mods.shift { snap(w, self.grid_size) } else { w };
            self.drag = Drag::Region { start: w, at: w };
            return;
        }
        if self.cropping.is_some() {
            if let (Some(grip), Some((idx, full))) = (self.hit_crop(origin), self.crop_target()) {
                let orig = self.items[idx].clone();
                let start_px = orig.world_to_px(full, w);
                self.drag = Drag::Crop {
                    grip,
                    orig,
                    start_px,
                };
                return;
            }
            // Dragging anywhere else applies the crop and behaves as usual.
            self.finish_crop();
        }
        match self.tool {
            Tool::Pen => {
                let (w, snapped) = if mods.shift {
                    (snap(w, self.grid_size), true)
                } else {
                    (w, false)
                };
                self.drag = Drag::Draw {
                    points: vec![w],
                    snapped: vec![snapped],
                    grid_pen: smooth::GridPen::default(),
                }
            }
            Tool::Eraser => {
                self.push_undo();
                let changed = self.erase_at(w, self.eraser_radius / self.zoom);
                self.drag = Drag::Erase { changed };
            }
            Tool::Link => {
                if let Some((link, to_end)) = self.hit_pin(origin) {
                    self.drag = Drag::Pin { link, to_end, at: w, start: w };
                } else if let Some(i) = self.hit_item(w) {
                    self.drag = Drag::Link {
                        from: self.items[i].id,
                        from_at: self.pin_spot(i, w),
                        at: w,
                    };
                }
            }
            Tool::Text => {}
            Tool::Select if mods.alt && self.hit_model(w).is_some() => {
                let i = self.hit_model(w).unwrap();
                self.push_undo();
                if !self.items[i].selected {
                    self.deselect_all();
                    self.items[i].selected = true;
                }
                self.drag = Drag::Orbit { id: self.items[i].id, last: origin };
            }
            Tool::Select => {
                let handle = self.hit_handle(origin, mods);
                let pin = self.hit_pin(origin);
                if let (None, Some((link, to_end))) = (handle, pin) {
                    self.drag = Drag::Pin { link, to_end, at: w, start: w };
                } else if let Some(h) = handle {
                    let frame = self.selection_frame().expect("handle implies selection");
                    let corners = frame.corners();
                    self.push_undo();
                    let groups = self.groups_at_start();
                    let sel = || (0..self.items.len()).filter(|&i| self.items[i].selected);
                    self.drag = match h {
                        Handle::Scale(i) => Drag::Scale {
                            anchor: corners[(i + 2) % 4],
                            start: corners[i],
                            orig: sel()
                                .map(|i| (i, self.items[i].center, self.items[i].scale))
                                .collect(),
                            groups,
                        },
                        Handle::Rotate => {
                            let orig: Vec<_> = sel()
                                .map(|i| (i, self.items[i].center, self.items[i].rotation))
                                .collect();
                            Drag::Rotate {
                                pivot: frame.center,
                                a0: (w - frame.center).angle(),
                                base_rot: if orig.len() == 1 { orig[0].2 } else { 0.0 },
                                orig,
                                groups,
                            }
                        }
                    };
                } else if let Some(i) = self.hit_item(w) {
                    let group = self.items[i].group;
                    if self.groups.iter().any(|g| g.selected && Some(g.id) == group) {
                        // The border moves the group; its items move on their own within it.
                        self.deselect_all();
                        self.items[i].selected = true;
                    } else if !self.items[i].selected {
                        if !mods.shift && !mods.command {
                            self.deselect_all();
                        }
                        self.items[i].selected = true;
                    }
                    self.begin_move(w);
                } else if let Some(g) = self.hit_group(w) {
                    let whole = self.whole_groups().contains(&self.groups[g].id);
                    if !whole && !mods.shift && !mods.command {
                        self.deselect_all();
                    }
                    self.set_group_selected(g, true);
                    self.begin_move(w);
                } else {
                    let base = if mods.shift || mods.command {
                        self.selected().map(|i| i.id).collect()
                    } else {
                        self.deselect_all();
                        Vec::new()
                    };
                    self.drag = Drag::Rubber { start: w, base };
                }
            }
        }
    }

    /// Start dragging the selection from `w`.
    fn begin_move(&mut self, w: Pos2) {
        self.push_undo();
        self.drag = Drag::Move {
            start: w,
            anchor: self.snap_anchor().unwrap_or(w),
            orig: (0..self.items.len())
                .filter(|&i| self.items[i].selected)
                .map(|i| (i, self.items[i].center, self.items[i].group))
                .collect(),
            groups: self.groups_at_start(),
        };
    }

    fn continue_drag(&mut self, pos: Pos2, mods: Modifiers) {
        if let Drag::Orbit { id, last } = &mut self.drag {
            let d = pos - *last;
            *last = pos;
            let id = *id;
            if let Some(it) = self.items.iter_mut().find(|it| it.id == id) {
                // Undo the item's rotation and flips, so dragging right turns the model right.
                let mut d = rotate(d, -it.rotation);
                if it.flip_x {
                    d.x = -d.x;
                }
                if it.flip_y {
                    d.y = -d.y;
                }
                if let Content::Model(m) = &mut it.content {
                    m.view.orbit(d.x, d.y);
                }
            }
            return;
        }
        let w = self.s2w(pos);
        let zoom = self.zoom;
        let grid = self.grid_size;
        if let Drag::RegionEdit {
            index,
            grip,
            orig,
            start,
        } = self.drag
        {
            self.drag_region(index, grip, orig, start, w, mods.shift);
            return;
        }
        if let Drag::Crop {
            grip,
            orig,
            start_px,
        } = &self.drag
        {
            let (grip, orig, start_px) = (*grip, orig.clone(), *start_px);
            // With Shift, dragged crop edges land on grid lines.
            let w = if mods.shift && matches!(grip, CropGrip::Edges { .. }) {
                snap(w, self.grid_size)
            } else {
                w
            };
            self.drag_crop(grip, &orig, start_px, w);
            return;
        }
        match &mut self.drag {
            Drag::None | Drag::Crop { .. } | Drag::RegionEdit { .. } | Drag::Orbit { .. } => {}
            Drag::Pan { last } => {
                self.pan += pos - *last;
                *last = pos;
            }
            Drag::Move {
                start,
                anchor,
                orig,
                groups,
            } => {
                let mut d = w - *start;
                if mods.shift {
                    d = snap(*anchor + d, grid) - *anchor;
                }
                // A single item also goes where the pointer is, so big ones can join too.
                let at = (orig.len() == 1).then_some(w);
                for &(i, c, group) in orig.iter() {
                    if let Some(it) = self.items.get_mut(i) {
                        it.center = c + d;
                        it.group = group_after_move(it, at, group, groups);
                    }
                }
                place_groups(&mut self.groups, groups, |g| g.rect = g.rect.translate(d));
            }
            Drag::Scale {
                anchor,
                start,
                orig,
                groups,
            } => {
                // With Shift, the dragged corner lands on a grid point.
                let w = if mods.shift { snap(w, grid) } else { w };
                let d = *start - *anchor;
                let s = ((w - *anchor).dot(d) / d.length_sq().max(1e-6)).max(0.02);
                for &(i, c, sc) in orig.iter() {
                    if let Some(it) = self.items.get_mut(i) {
                        it.center = *anchor + (c - *anchor) * s;
                        it.scale = sc * s;
                    }
                }
                place_groups(&mut self.groups, groups, |g| {
                    let at = |p: Pos2| *anchor + (p - *anchor) * s;
                    g.rect = Rect::from_min_max(at(g.rect.min), at(g.rect.max));
                    g.pad *= s;
                });
            }
            Drag::Rotate {
                pivot,
                a0,
                base_rot,
                orig,
                groups,
            } => {
                let mut delta = (w - *pivot).angle() - *a0;
                if mods.shift {
                    delta = ((*base_rot + delta) / ROTATE_SNAP).round() * ROTATE_SNAP - *base_rot;
                }
                for &(i, c, r) in orig.iter() {
                    if let Some(it) = self.items.get_mut(i) {
                        it.center = *pivot + rotate(c - *pivot, delta);
                        it.rotation = r + delta;
                    }
                }
                // Borders stay upright, so they are fitted to the turned items again.
                place_groups(&mut self.groups, groups, |g| g.rect = Rect::NOTHING);
            }
            Drag::Rubber { start, base } => {
                let r = Rect::from_two_pos(*start, w);
                for it in &mut self.items {
                    it.selected = base.contains(&it.id) || r.intersects(it.world_aabb());
                }
            }
            Drag::Draw {
                points,
                snapped,
                grid_pen,
            } => {
                if mods.shift {
                    // 0/45/90° segments between grid points, KiCad style.
                    // Leaving a line takes half a grid step, or 6px on screen if that's more,
                    // so hand jitter on a fine grid doesn't add corners.
                    grid_pen.add(points, snapped, w, grid, (grid * 0.5).max(6.0 / zoom));
                } else if points.last().is_none_or(|l| l.distance(w) * zoom >= 1.0) {
                    grid_pen.release();
                    points.push(w);
                    snapped.push(false);
                }
            }
            Drag::Erase { changed } => {
                let c = *changed;
                let now = self.erase_at(w, self.eraser_radius / zoom);
                self.drag = Drag::Erase { changed: c || now };
            }
            Drag::Link { at, .. } | Drag::Pin { at, .. } => *at = w,
            Drag::Region { at, .. } => *at = if mods.shift { snap(w, grid) } else { w },
        }
        self.tidy_groups();
    }

    fn end_drag(&mut self, ctx: &egui::Context) {
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::Draw {
                points, snapped, ..
            } => {
                let points =
                    smooth::finish_mixed(&points, &snapped, self.smoothing, 1.0 / self.zoom);
                self.commit_stroke(points);
            }
            Drag::Erase { changed: false } => {
                self.undo.pop();
            }
            Drag::Link { from, from_at, at } => match self.hit_item(at) {
                Some(i) if self.items[i].id != from => {
                    let to_at = self.pin_spot(i, at);
                    self.add_link(from, from_at, self.items[i].id, to_at);
                }
                Some(_) => self.set_status(ctx, "Drop the link on a different item"),
                None => {}
            },
            Drag::Pin { link, to_end, at, start } => {
                let Some(l) = self.links.get(link) else {
                    return;
                };
                let other = if to_end { l.from } else { l.to };
                // A click on a pin (no drag): go to the other end.
                if (at - start).length() * self.zoom < PIN_CLICK_PX {
                    self.follow_link(link, to_end);
                    return;
                }
                match self.hit_item(at) {
                    Some(i) if self.items[i].id != other => {
                        let (id, spot) = (self.items[i].id, self.pin_spot(i, at));
                        self.push_undo();
                        let l = &mut self.links[link];
                        if to_end {
                            (l.to, l.to_at) = (id, spot);
                        } else {
                            (l.from, l.from_at) = (id, spot);
                        }
                    }
                    Some(_) => self.set_status(ctx, "Both ends of a link can't be on the same item"),
                    None => self.set_status(ctx, "Drop a pin on an item to move it"),
                }
            }
            Drag::Region { start, at } => self.add_export_region(ctx, Rect::from_two_pos(start, at)),
            Drag::RegionEdit { index, orig, .. } => {
                let now = self.active_set().regions.get(index).copied();
                if now == Some(orig) {
                    // Just a press: no change to undo.
                    self.undo.pop();
                } else if now.is_some_and(|r| self.region_too_small(r)) {
                    self.active_set_mut().regions[index] = orig;
                    self.undo.pop();
                    self.set_status(ctx, "A page can't be that small");
                }
            }
            _ => {}
        }
    }

    fn click(&mut self, w: Pos2, mods: Modifiers) {
        if self.export_mode {
            // Clicking a page selects it; clicking elsewhere drops the selection.
            self.export_sel = self.hit_region(self.w2s(w)).map(|(i, _)| i);
            return;
        }
        if self.cropping.is_some() {
            if self.hit_crop(self.w2s(w)).is_some() {
                return;
            }
            self.finish_crop();
        }
        if self.tool == Tool::Select {
            if let Some(i) = self.hit_swatch(w) {
                let (c, q) = self.items[i].title_bar().and_then(|b| b.swatch()).unwrap();
                let at = self.w2s(c) + vec2(-q * self.zoom, q * self.zoom + 4.0);
                self.tag_picker = Some(TagPicker { id: self.items[i].id, at });
                return;
            }
        }
        // A click on a pin follows its link to the other end.
        if matches!(self.tool, Tool::Select | Tool::Link) && !mods.shift && !mods.command {
            if let Some((link, to_end)) = self.hit_pin(self.w2s(w)) {
                self.follow_link(link, to_end);
                return;
            }
        }
        match self.tool {
            // Links are selected by clicking them, with the Select or the Link tool.
            Tool::Select | Tool::Link if self.hit_link_on_top(w).is_some() => {
                let l = self.hit_link_on_top(w).unwrap();
                if mods.shift || mods.command {
                    self.links[l].selected = !self.links[l].selected;
                } else {
                    self.deselect_all();
                    self.links[l].selected = true;
                }
            }
            Tool::Select | Tool::Link => match self.hit_item(w) {
                Some(i) if mods.shift || mods.command => {
                    self.items[i].selected = !self.items[i].selected;
                }
                Some(i) => {
                    self.deselect_all();
                    self.items[i].selected = true;
                }
                None => {
                    let group = self.hit_group(w);
                    let add = mods.shift || mods.command;
                    let whole = group.is_some_and(|g| self.whole_groups().contains(&self.groups[g].id));
                    if !add {
                        self.deselect_all();
                    }
                    if let Some(g) = group {
                        self.set_group_selected(g, !(add && whole));
                    }
                }
            },
            Tool::Pen => {
                let w = if mods.shift { snap(w, self.grid_size) } else { w };
                self.commit_stroke(vec![w]);
            }
            Tool::Text => {
                match self.hit_item(w).filter(|&i| self.items[i].is_text()) {
                    Some(i) => {
                        self.deselect_all();
                        self.items[i].selected = true;
                        self.start_text_edit(i);
                    }
                    None => {
                        let w = if mods.shift { snap(w, self.grid_size) } else { w };
                        self.add_text(w);
                    }
                }
                // One click, one text box: back to selecting.
                self.tool = Tool::Select;
            }
            Tool::Eraser => {
                self.push_undo();
                if !self.erase_at(w, self.eraser_radius / self.zoom) {
                    self.undo.pop();
                }
            }
        }
    }

    fn double_click(&mut self, ctx: &egui::Context, w: Pos2) {
        if self.export_mode {
            return;
        }
        if self.cropping.is_some() {
            self.finish_crop();
            return;
        }
        if self.hit_swatch(w).is_some() {
            return;
        }
        match self.hit_item(w) {
            Some(i) if self.items[i].hit_title(w) => self.start_title_edit(i),
            Some(i) if self.items[i].is_text() => self.start_text_edit(i),
            Some(i) if matches!(self.items[i].content, Content::File(_)) => {
                if let Content::File(f) = &self.items[i].content {
                    let f = f.clone();
                    self.open_attachment(ctx, &f);
                }
            }
            Some(i) => {
                let r = self.items[i].world_aabb();
                self.fit_rect(r);
            }
            None => match self.hit_group(w) {
                Some(g) => self.fit_rect(self.groups[g].rect),
                None => self.fit(),
            },
        }
    }

    // ----------------------------------------------------------------- canvas

    fn canvas(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let rect = ui.max_rect();
        self.canvas_rect = rect;
        if !self.view_init {
            self.pan = rect.center().to_vec2();
            self.view_init = true;
        }

        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        let (mods, hover, scroll, zoom_delta, space, press_origin) = ctx.input(|i| {
            (
                i.modifiers,
                i.pointer.hover_pos(),
                i.raw_scroll_delta,
                i.zoom_delta(),
                i.key_down(Key::Space),
                i.pointer.press_origin(),
            )
        });
        let space = space && !ctx.wants_keyboard_input();

        // Alt+scroll over a model moves its camera closer or further.
        let model_under = hover
            .filter(|_| mods.alt && self.tool == Tool::Select && !self.export_mode)
            .and_then(|p| self.hit_model(self.s2w(p)));
        if let Some(i) = model_under.filter(|_| resp.hovered()) {
            let factor = if zoom_delta != 1.0 { zoom_delta } else { (scroll.y * 0.0025).exp() };
            if factor != 1.0 {
                if let Content::Model(m) = &mut self.items[i].content {
                    m.view.zoom_by(factor);
                    self.touch();
                }
            }
        } else if resp.hovered() {
            let factor = if zoom_delta != 1.0 {
                zoom_delta
            } else {
                (scroll.y * 0.0025).exp()
            };
            if factor != 1.0 {
                if let Some(p) = hover {
                    self.zoom_at(p, factor);
                }
            }
        }

        // Pointer interaction.
        let pointer = resp.interact_pointer_pos().or(hover);
        if resp.drag_started() {
            let origin = press_origin.or(pointer).unwrap_or(rect.center());
            if resp.dragged_by(PointerButton::Middle)
                || resp.dragged_by(PointerButton::Secondary)
                || (space && resp.dragged_by(PointerButton::Primary))
            {
                self.flight = None;
                self.drag = Drag::Pan { last: origin };
            } else if resp.dragged_by(PointerButton::Primary) {
                self.begin_primary_drag(origin, mods);
            }
        }
        if resp.dragged() {
            if matches!(self.drag, Drag::Draw { .. }) {
                // Use every pointer sample, not just one per frame, so fast strokes keep their shape.
                let mut samples: Vec<Pos2> = ctx.input(|i| {
                    i.events
                        .iter()
                        .filter_map(|e| match e {
                            Event::PointerMoved(p) => Some(*p),
                            _ => None,
                        })
                        .collect()
                });
                if samples.is_empty() {
                    samples.extend(pointer);
                }
                for p in samples {
                    self.continue_drag(p, mods);
                }
            } else if let Some(p) = pointer {
                self.continue_drag(p, mods);
            }
        }
        if resp.drag_stopped() {
            self.end_drag(&ctx);
        }
        if let Some(p) = pointer {
            let w = self.s2w(p);
            let link = (self.tool == Tool::Select && !self.export_mode)
                .then(|| self.link_at(&ctx, w))
                .flatten();
            if resp.double_clicked() && self.tool == Tool::Select {
                self.double_click(&ctx, w);
            } else if resp.clicked() && mods.command && link.is_some() {
                self.open_link(&ctx, &link.unwrap());
            } else if resp.clicked() {
                self.click(w, mods);
            }
            if resp.secondary_clicked() {
                if let Some(l) = self.hit_link_on_top(w) {
                    if !self.links[l].selected {
                        self.deselect_all();
                        self.links[l].selected = true;
                    }
                } else if let Some(i) = self.hit_item(w) {
                    if !self.items[i].selected {
                        self.deselect_all();
                        self.items[i].selected = true;
                    }
                } else if let Some(g) = self.hit_group(w) {
                    if !self.whole_groups().contains(&self.groups[g].id) {
                        self.deselect_all();
                        self.set_group_selected(g, true);
                    }
                }
            }
        }
        let hover_link = hover
            .filter(|_| self.tool == Tool::Select && !self.export_mode && matches!(self.drag, Drag::None))
            .and_then(|p| self.link_at(&ctx, self.s2w(p)));
        let resp = match &hover_link {
            Some(url) => resp.on_hover_text_at_pointer(format!("{url}\nCtrl+click to open")),
            None => resp,
        };
        resp.context_menu(|ui| self.context_menu(ui, &ctx));

        // Cursor.
        if resp.hovered() {
            let on_pin = self.tool != Tool::Pen
                && self.tool != Tool::Eraser
                && hover.is_some_and(|p| self.hit_pin(p).is_some());
            let icon = if matches!(self.drag, Drag::Pan { .. } | Drag::Pin { .. } | Drag::Orbit { .. }) {
                CursorIcon::Grabbing
            } else if model_under.is_some() {
                CursorIcon::Grab
            } else if hover_link.is_some() && mods.command {
                CursorIcon::PointingHand
            } else if on_pin && self.cropping.is_none() {
                CursorIcon::Grab
            } else if space {
                CursorIcon::Grab
            } else if self.export_mode {
                let grip = match self.drag {
                    Drag::RegionEdit { grip, .. } => Some(grip),
                    Drag::Region { .. } => None,
                    _ if mods.alt => None,
                    _ => hover.and_then(|p| self.hit_region(p)).map(|(_, g)| g),
                };
                match grip {
                    Some(g) => crop_grip_cursor(g),
                    None => CursorIcon::Crosshair,
                }
            } else {
                match self.tool {
                    Tool::Pen => CursorIcon::Crosshair,
                    Tool::Text => CursorIcon::Text,
                    Tool::Link => match hover.map(|p| self.s2w(p)) {
                        Some(w) if self.hit_item(w).is_some() => CursorIcon::Crosshair,
                        Some(w) if self.hit_link(w).is_some() => CursorIcon::PointingHand,
                        _ => CursorIcon::Default,
                    },
                    Tool::Eraser => CursorIcon::None,
                    Tool::Select if self.cropping.is_some() => {
                        match hover.and_then(|p| self.hit_crop(p)) {
                            Some(g) => crop_grip_cursor(g),
                            None => CursorIcon::Default,
                        }
                    }
                    Tool::Select => match hover.and_then(|p| self.hit_handle(p, mods)) {
                        Some(Handle::Scale(i)) => {
                            if i % 2 == 0 {
                                CursorIcon::ResizeNwSe
                            } else {
                                CursorIcon::ResizeNeSw
                            }
                        }
                        Some(Handle::Rotate) => CursorIcon::Alias,
                        None if hover.is_some_and(|p| self.hit_swatch(self.s2w(p)).is_some()) => {
                            CursorIcon::PointingHand
                        }
                        None => match hover.and_then(|p| self.hit_item(self.s2w(p))) {
                            Some(i) if self.items[i].selected => CursorIcon::Move,
                            Some(_) => CursorIcon::PointingHand,
                            None if hover.is_some_and(|p| self.hit_group(self.s2w(p)).is_some()) => {
                                CursorIcon::Move
                            }
                            None => CursorIcon::Default,
                        },
                    },
                }
            };
            ctx.set_cursor_icon(icon);
        }

        // Paint.
        self.update_model_renders(&ctx);
        if self.grid {
            self.draw_grid(&painter, rect);
        }
        self.hovered = hover
            .filter(|p| rect.contains(*p))
            .and_then(|p| self.hit_item(self.s2w(p)))
            .map(|i| self.items[i].id);
        self.tidy_groups();
        self.draw_groups(&painter, hover.filter(|p| rect.contains(*p)));
        // Layers: images, then links between them, then pen strokes on top.
        let (strokes, others): (Vec<&Item>, Vec<&Item>) =
            self.items.iter().partition(|it| it.is_stroke());
        let visible = |it: &&&Item| {
            let aabb = it.world_aabb();
            Rect::from_two_pos(self.w2s(aabb.min), self.w2s(aabb.max)).intersects(rect)
        };
        for it in others.iter().filter(visible) {
            self.draw_item(&painter, it);
        }
        self.draw_links(&painter);
        for it in strokes.iter().filter(visible) {
            self.draw_item(&painter, it);
        }
        self.draw_selection(&painter);
        self.draw_export_regions(&painter);
        self.draw_overlays(&ctx, &painter, rect, hover);
    }

    fn draw_grid(&self, painter: &egui::Painter, rect: Rect) {
        // Draw every 1st/2nd/5th/10th/20th... grid point so dots never crowd together.
        let mut step = self.grid_size;
        let mut multiples = [2.0, 2.5, 2.0].iter().cycle();
        while step * self.zoom < MIN_DOT_SPACING_PX {
            step *= multiples.next().unwrap();
        }
        let tl = self.s2w(rect.min);
        let br = self.s2w(rect.max);
        let lum = self.background.r() as u32 + self.background.g() as u32 + self.background.b() as u32;
        let c = if lum > 382 {
            Color32::from_black_alpha(50)
        } else {
            Color32::from_white_alpha(28)
        };
        let mut x = (tl.x / step).floor() * step;
        while x <= br.x {
            let mut y = (tl.y / step).floor() * step;
            while y <= br.y {
                painter.rect_filled(Rect::from_center_size(self.w2s(pos2(x, y)), Vec2::splat(2.0)), 0.0, c);
                y += step;
            }
            x += step;
        }
    }

    /// Group borders, under everything else. The one a press would grab is highlighted, and so
    /// are those that items being moved are about to join.
    fn draw_groups(&self, painter: &egui::Painter, hover: Option<Pos2>) {
        let whole = self.whole_groups();
        let hovered = hover
            .filter(|_| self.tool == Tool::Select && !self.export_mode && matches!(self.drag, Drag::None))
            .and_then(|p| self.hit_group(self.s2w(p)));
        let joining: HashSet<u64> = match &self.drag {
            Drag::Move { orig, .. } => orig
                .iter()
                .filter_map(|&(i, _, from)| self.items.get(i)?.group.filter(|g| Some(*g) != from))
                .collect(),
            _ => HashSet::new(),
        };
        let c = group_color(self.background);
        for (i, g) in self.groups.iter().enumerate() {
            let r = Rect::from_min_max(self.w2s(g.rect.min), self.w2s(g.rect.max));
            painter.rect_filled(r, 0.0, c.gamma_multiply(0.06));
            let stroke = if whole.contains(&g.id) || joining.contains(&g.id) || hovered == Some(i) {
                Stroke::new(GROUP_PX + 1.0, ACCENT)
            } else {
                Stroke::new(GROUP_PX, c)
            };
            painter.rect_stroke(r, 0.0, stroke, StrokeKind::Middle);
        }
    }

    fn draw_item(&self, painter: &egui::Painter, it: &Item) {
        match &it.content {
            Content::Image(a) => {
                if self.cropping.as_ref().is_some_and(|c| c.id == it.id) {
                    // Show the whole picture faded so the cropped-away parts stay visible.
                    let c = it.crop_px(a.size).center();
                    let full = Rect::from_min_size(Pos2::ZERO, a.size).translate(-c.to_vec2());
                    self.paint_image(painter, it, a, FULL_CROP, full, Color32::WHITE.gamma_multiply(0.3));
                }
                let visible = Rect::from_center_size(Pos2::ZERO, it.size);
                self.paint_image(painter, it, a, it.crop, visible, Color32::WHITE);
                self.draw_card(painter, it);
            }
            Content::Stroke(s) => {
                let pts: Vec<Pos2> = s
                    .points
                    .iter()
                    .map(|p| self.w2s(it.local_to_world(p.to_vec2())))
                    .collect();
                let w = (s.width * it.scale * self.zoom).max(0.75);
                draw_polyline(painter, pts, w, s.color);
            }
            Content::File(f) => {
                self.draw_file(painter, it, f);
                self.draw_card(painter, it);
            }
            Content::Text(t) => {
                self.draw_text(painter, it, t);
                self.draw_card(painter, it);
            }
            Content::Model(m) => {
                if let Some(r) = self.model_renders.get(&it.id) {
                    let local = Rect::from_center_size(Pos2::ZERO, it.size);
                    self.paint_texture(painter, it, r.texture.id(), FULL_CROP, local, Color32::WHITE);
                }
                self.draw_model_hint(painter, it, m);
                self.draw_card(painter, it);
            }
        }
    }

    /// Text: its background if it has one, the formatted text, and a faint box around plain
    /// text while hovered.
    fn draw_text(&self, painter: &egui::Painter, it: &Item, t: &TextData) {
        // The editor draws it (background included) while it's being edited.
        if self.textbox_edit.as_ref().is_some_and(|e| e.id == it.id) {
            return;
        }
        if let Some(bg) = t.bg {
            let h = it.size * 0.5;
            let corners: Vec<Pos2> = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
                .iter()
                .map(|&(x, y)| self.upright(it, vec2(x * h.x, y * h.y)))
                .collect();
            // A soft shadow lifts it off the board.
            let shadow: Vec<Pos2> = corners.iter().map(|p| *p + vec2(2.0, 3.0)).collect();
            painter.add(Shape::convex_polygon(shadow, Color32::from_black_alpha(60), Stroke::NONE));
            painter.add(Shape::convex_polygon(corners, bg, Stroke::new(1.0_f32, bg.gamma_multiply(0.7))));
        }
        if t.bg.is_none() && !it.selected && self.hovered == Some(it.id) && self.tool == Tool::Select {
            let h = it.size * 0.5;
            let corners: Vec<Pos2> = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
                .iter()
                .map(|&(x, y)| self.upright(it, vec2(x * h.x, y * h.y)))
                .collect();
            painter.add(Shape::closed_line(corners, Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.5))));
        }
        let px = stepped_font(t.size * it.scale * self.zoom);
        if px < 3.0 {
            return;
        }
        let h = it.size * 0.5;
        let pad = t.pad();
        let start = self.upright(it, vec2(pad - h.x, pad - h.y));
        if t.text.is_empty() && t.bg.is_some() {
            let hint = text_job(&TextData::new("Double-click to write".into(), t.size, t.color.gamma_multiply(0.45)), px, false);
            painter.add(TextShape::new(start, painter.layout_job(hint), t.color).with_angle(it.rotation));
            return;
        }
        let galley = painter.layout_job(text_job(t, px, false));
        painter.add(TextShape::new(start, galley, t.color).with_angle(it.rotation));
        // Bold: the bold runs once more, a little to the right.
        let bold = painter.layout_job(text_job(t, px, true));
        let off = rotate(vec2((px * BOLD_OFFSET).max(0.6), 0.0), it.rotation);
        painter.add(TextShape::new(start + off, bold, t.color).with_angle(it.rotation));
    }

    /// How to turn a model, on the selected or hovered model card.
    fn draw_model_hint(&self, painter: &egui::Painter, it: &Item, m: &ModelData) {
        let show = (it.selected || self.hovered == Some(it.id))
            && self.tool == Tool::Select
            && !self.export_mode
            && !matches!(self.drag, Drag::Orbit { .. });
        if !show {
            return;
        }
        let h = it.size * 0.5;
        let [x, y, z] = m.mesh.extent;
        let text = format!(
            "{} · {}×{}×{} · Alt+drag to turn, Alt+scroll to zoom",
            m.file.name,
            fmt_extent(x),
            fmt_extent(y),
            fmt_extent(z)
        );
        let ink = Color32::from_gray(200);
        let Some(g) = self.board_text(painter, it, text, (it.size.x * 0.032).max(9.0), it.size.x - 16.0, 1, ink) else {
            return;
        };
        let at = vec2(-h.x + 8.0, h.y - 8.0) - vec2(0.0, g.size().y / (it.scale * self.zoom));
        let tl = self.upright(it, at);
        let bg = Rect::from_min_size(tl, g.size()).expand(3.0);
        if it.rotation == 0.0 {
            painter.rect_filled(bg, 3.0, Color32::from_black_alpha(150));
        }
        painter.add(TextShape::new(tl, g, ink).with_angle(it.rotation));
    }

    /// A point of an item's box in local unscaled coordinates, rotated with the item but not
    /// flipped: notes and file cards look the same flipped, and their text is never mirrored.
    fn upright(&self, it: &Item, local: Vec2) -> Pos2 {
        self.w2s(it.center + rotate(local * it.scale, it.rotation))
    }

    /// Text laid out for the board at the current zoom: `size` and `width` in board units.
    /// `None` when it would be too small to read.
    fn board_text(
        &self,
        painter: &egui::Painter,
        it: &Item,
        text: String,
        size: f32,
        width: f32,
        max_rows: usize,
        color: Color32,
    ) -> Option<Arc<egui::Galley>> {
        let px = stepped_font(size * it.scale * self.zoom);
        if px < 4.0 || text.is_empty() {
            return None;
        }
        let mut job = LayoutJob::single_section(text, TextFormat::simple(FontId::proportional(px), color));
        job.wrap = TextWrapping {
            max_width: (width * it.scale * self.zoom).max(1.0),
            max_rows,
            break_anywhere: max_rows == 1,
            overflow_character: Some('…'),
        };
        Some(painter.layout_job(job))
    }


    fn draw_file(&self, painter: &egui::Painter, it: &Item, f: &FileAsset) {
        let h = it.size * 0.5;
        let quad = |x0: f32, y0: f32, x1: f32, y1: f32| -> Vec<Pos2> {
            [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
                .iter()
                .map(|&(x, y)| self.upright(it, vec2(x, y)))
                .collect()
        };
        painter.add(Shape::convex_polygon(
            quad(-h.x, -h.y, h.x, h.y),
            FILE_CARD_COLOR,
            Stroke::new(1.0_f32, Color32::from_gray(90)),
        ));
        // A page icon with a folded corner, coloured by file type, with the extension on it.
        let pad = (h.y * 0.2).min(h.x * 0.2);
        let ih = h.y * 2.0 - pad * 2.0;
        let iw = (ih * 0.78).min(h.x);
        let (x0, y0) = (-h.x + pad, -h.y + pad);
        let fold = iw * 0.3;
        let page: Vec<Pos2> = [
            (x0, y0),
            (x0 + iw - fold, y0),
            (x0 + iw, y0 + fold),
            (x0 + iw, y0 + ih),
            (x0, y0 + ih),
        ]
        .iter()
        .map(|&(x, y)| self.upright(it, vec2(x, y)))
        .collect();
        let ext = f.extension();
        let icon = file_type_color(&ext);
        painter.add(Shape::convex_polygon(page, icon, Stroke::NONE));
        let flap: Vec<Pos2> = [(x0 + iw - fold, y0), (x0 + iw, y0 + fold), (x0 + iw - fold, y0 + fold)]
            .iter()
            .map(|&(x, y)| self.upright(it, vec2(x, y)))
            .collect();
        painter.add(Shape::convex_polygon(flap, icon.gamma_multiply(0.6), Stroke::NONE));
        let place = |painter: &egui::Painter, g: Arc<egui::Galley>, at: Vec2, ink: Color32| {
            painter.add(TextShape::new(self.upright(it, at), g, ink).with_angle(it.rotation));
        };
        if let Some(g) = self.board_text(painter, it, ext, ih * 0.24, iw * 0.9, 1, Color32::WHITE) {
            let gw = g.size().x / (it.scale * self.zoom);
            place(painter, g, vec2(x0 + (iw - gw) * 0.5, y0 + ih * 0.55), Color32::WHITE);
        }
        // Name and size beside the icon.
        let tx = x0 + iw + pad;
        let tw = h.x - pad - tx;
        if tw <= 0.0 {
            return;
        }
        let name_size = (ih * 0.3).min(22.0);
        let name_ink = Color32::from_gray(235);
        if let Some(g) = self.board_text(painter, it, f.name.clone(), name_size, tw, 1, name_ink) {
            place(painter, g, vec2(tx, y0 + ih * 0.08), name_ink);
        }
        let info_ink = Color32::from_gray(150);
        let info = format!("{} · double-click to open", format_bytes(f.bytes.len()));
        if let Some(g) = self.board_text(painter, it, info, name_size * 0.72, tw, 1, info_ink) {
            place(painter, g, vec2(tx, y0 + ih * 0.58), info_ink);
        }
    }

    /// Title bar and coloured border of a titled or labelled image.
    fn draw_card(&self, painter: &egui::Painter, it: &Item) {
        if it.title.is_empty() && it.tag.is_none() {
            return;
        }
        let tag = it.tag.unwrap_or(TAG_COLORS[0]);
        let outline = Stroke::new(1.5, tag);
        let image: Vec<Pos2> = it.corners().iter().map(|p| self.w2s(*p)).collect();
        painter.add(Shape::closed_line(image, outline));
        let Some(bar) = it.title_bar() else {
            return;
        };
        let corners: Vec<Pos2> = bar.corners().iter().map(|p| self.w2s(*p)).collect();
        painter.add(Shape::convex_polygon(corners, tag, outline));
        let size = stepped_font(bar.height * 0.6 * self.zoom);
        if size < 5.0 {
            return;
        }
        let ink = ink_on(tag);
        let pad = bar.height * 0.3;
        let mut job = LayoutJob::single_section(
            it.title.clone(),
            TextFormat::simple(FontId::proportional(size), ink),
        );
        job.wrap = TextWrapping {
            max_width: (bar.text_length(pad) * self.zoom).max(1.0),
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        let galley = painter.layout_job(job);
        let text_h = galley.size().y / self.zoom;
        let top_left = bar.origin + bar.along * pad - bar.up * ((bar.height - text_h) * 0.5);
        painter.add(TextShape::new(self.w2s(top_left), galley, ink).with_angle(bar.along.angle()));
        self.draw_swatch(painter, it, &bar);
    }

    /// The colour square on a selected or hovered card's title bar.
    fn draw_swatch(&self, painter: &egui::Painter, it: &Item, bar: &TitleBar) {
        let show = it.selected
            || self.hovered == Some(it.id)
            || self.tag_picker.as_ref().is_some_and(|p| p.id == it.id);
        let Some((c, q)) = bar.swatch().filter(|_| show && self.tool == Tool::Select) else {
            return;
        };
        // A tiny four-colour palette, so it reads as "pick a colour" on any bar colour.
        let corner = |a: f32, u: f32| self.w2s(c + bar.along * (a * q) + bar.up * (u * q));
        let quads = [(-1.0, 1.0, 1), (0.0, 1.0, 3), (-1.0, 0.0, 4), (0.0, 0.0, 6)];
        for (a, u, k) in quads {
            let cell = vec![corner(a, u), corner(a + 1.0, u), corner(a + 1.0, u - 1.0), corner(a, u - 1.0)];
            painter.add(Shape::convex_polygon(cell, TAG_COLORS[k], Stroke::NONE));
        }
        let square = vec![corner(-1.0, 1.0), corner(1.0, 1.0), corner(1.0, -1.0), corner(-1.0, -1.0)];
        painter.add(Shape::closed_line(square, Stroke::new(1.5, Color32::WHITE)));
    }

    fn draw_links(&self, painter: &egui::Painter) {
        let moving = match self.drag {
            Drag::Pin { link, to_end, at, .. } => Some((link, to_end, at)),
            _ => None,
        };
        for (i, a, b) in self.link_lines() {
            let l = &self.links[i];
            let (mut a, mut b) = (self.w2s(a), self.w2s(b));
            // A pin being dragged follows the pointer.
            match moving {
                Some((m, true, at)) if m == i => b = self.w2s(at),
                Some((m, false, at)) if m == i => a = self.w2s(at),
                _ => {}
            }
            if l.selected {
                let halo = ACCENT.gamma_multiply(0.6);
                draw_link(painter, a, b, l.arrow, false, LINK_PX + 4.0, halo);
                painter.circle_filled(a, PIN_PX + 3.0, halo);
                painter.circle_filled(b, PIN_PX + 3.0, halo);
            }
            draw_link(painter, a, b, l.arrow, true, LINK_PX, l.color);
        }
    }

    /// Paint part of an image: `uv` of the texture onto the `local` rect (unscaled, relative to
    /// the item center).
    fn paint_image(
        &self,
        painter: &egui::Painter,
        it: &Item,
        asset: &ImageAsset,
        uv: Rect,
        local: Rect,
        tint: Color32,
    ) {
        self.paint_texture(painter, it, asset.texture.id(), uv, local, tint);
    }

    /// Paint `uv` of a texture onto the `local` rect of an item (see `paint_image`).
    fn paint_texture(
        &self,
        painter: &egui::Painter,
        it: &Item,
        texture: egui::TextureId,
        uv: Rect,
        local: Rect,
        tint: Color32,
    ) {
        let mut mesh = Mesh::with_texture(texture);
        for (l, uv) in [
            (local.left_top(), uv.left_top()),
            (local.right_top(), uv.right_top()),
            (local.right_bottom(), uv.right_bottom()),
            (local.left_bottom(), uv.left_bottom()),
        ] {
            mesh.vertices.push(egui::epaint::Vertex {
                pos: self.w2s(it.local_to_world(l.to_vec2())),
                uv,
                color: tint,
            });
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.add(Shape::mesh(mesh));
    }

    fn draw_crop_frame(&self, painter: &egui::Painter) {
        let Some((idx, full)) = self.crop_target() else {
            return;
        };
        let it = &self.items[idx];
        let r = it.crop_px(full);
        let frame: Vec<Pos2> = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()]
            .iter()
            .map(|p| self.w2s(it.px_to_world(full, *p)))
            .collect();
        painter.add(Shape::closed_line(frame, Stroke::new(1.5, Color32::WHITE)));
        for (p, grip) in self.crop_grips() {
            let corner = matches!(
                grip,
                CropGrip::Edges { left, top, right, bottom } if (left || right) && (top || bottom)
            );
            let size = if corner { vec2(11.0, 11.0) } else { vec2(9.0, 9.0) };
            let r = Rect::from_center_size(p, size);
            painter.rect_filled(r, 0.0, Color32::from_gray(20));
            painter.rect_stroke(r, 0.0, Stroke::new(1.5, Color32::WHITE), StrokeKind::Middle);
        }
    }

    fn draw_selection(&self, painter: &egui::Painter) {
        if self.cropping.is_some() {
            self.draw_crop_frame(painter);
            return;
        }
        // Text being edited shows the editor's own outline and width handle instead.
        if self.textbox_edit.is_some() {
            return;
        }
        let outline = Stroke::new(1.0, ACCENT);
        let mut count = 0;
        for it in self.selected() {
            count += 1;
            let c: Vec<Pos2> = it.corners().iter().map(|c| self.w2s(*c)).collect();
            painter.add(Shape::closed_line(c, outline));
        }
        if count == 0 || self.tool != Tool::Select {
            return;
        }
        let Some(frame) = self.selection_frame() else {
            return;
        };
        let corners = frame.corners().map(|c| self.w2s(c));
        if count > 1 {
            painter.add(Shape::closed_line(
                corners.to_vec(),
                Stroke::new(1.5, ACCENT.gamma_multiply(0.8)),
            ));
        }
        for c in corners {
            let r = Rect::from_center_size(c, Vec2::splat(9.0));
            painter.rect_filled(r, 1.0, Color32::WHITE);
            painter.rect_stroke(r, 1.0, Stroke::new(1.5, ACCENT), StrokeKind::Middle);
        }
    }

    /// The pages of the active export set, numbered, plus the one being dragged out. The
    /// selected page gets resize handles and its size.
    fn draw_export_regions(&self, painter: &egui::Painter) {
        if !self.export_mode {
            return;
        }
        let regions = &self.active_set().regions;
        let live = match self.drag {
            Drag::Region { start, at } => Some(Rect::from_two_pos(start, at)),
            _ => None,
        };
        let sel = self.export_sel.filter(|&i| i < regions.len());
        // The selected page draws last so it stays on top of overlapping ones.
        let order = (0..regions.len()).filter(|&i| Some(i) != sel).chain(sel);
        let pages = order.map(|i| (i, regions[i], Some(i) == sel)).chain(live.map(|r| (regions.len(), r, true)));
        for (i, r, active) in pages {
            let s = Rect::from_two_pos(self.w2s(r.min), self.w2s(r.max));
            let (fill, width) = if active { (0.14, 2.0) } else { (0.06, 1.25) };
            painter.rect_filled(s, 0.0, ACCENT.gamma_multiply(fill));
            painter.rect_stroke(s, 0.0, Stroke::new(width, ACCENT), StrokeKind::Outside);
            let label = if active {
                format!("{}  ·  {:.0} × {:.0} px", i + 1, r.width(), r.height())
            } else {
                format!("{}", i + 1)
            };
            let galley = painter.layout_no_wrap(label, FontId::proportional(13.0), Color32::WHITE);
            let tag = Rect::from_min_size(s.left_top(), galley.size() + vec2(10.0, 4.0));
            painter.rect_filled(tag, 0.0, ACCENT);
            painter.galley(tag.min + vec2(5.0, 2.0), galley, Color32::WHITE);
            if active && i < regions.len() {
                let c = s.center();
                for p in [
                    s.left_top(),
                    s.right_top(),
                    s.right_bottom(),
                    s.left_bottom(),
                    pos2(c.x, s.top()),
                    pos2(s.right(), c.y),
                    pos2(c.x, s.bottom()),
                    pos2(s.left(), c.y),
                ] {
                    let h = Rect::from_center_size(p, Vec2::splat(8.0));
                    painter.rect_filled(h, 1.0, Color32::WHITE);
                    painter.rect_stroke(h, 1.0, Stroke::new(1.5, ACCENT), StrokeKind::Middle);
                }
            }
        }
    }

    fn draw_overlays(
        &self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        rect: Rect,
        hover: Option<Pos2>,
    ) {
        match &self.drag {
            Drag::Rubber { start, .. } => {
                if let Some(p) = hover {
                    let r = Rect::from_two_pos(self.w2s(*start), p);
                    painter.rect_filled(r, 0.0, ACCENT.gamma_multiply(0.12));
                    painter.rect_stroke(r, 0.0, Stroke::new(1.0, ACCENT), StrokeKind::Inside);
                }
            }
            Drag::Link { from, from_at, at } => {
                // String from the first pin to the pointer, with a pin where it would land.
                if let Some(src) = self.item_by_id(*from) {
                    let a = self.w2s(src.pin_world(*from_at));
                    match self.hit_item(*at).filter(|&i| self.items[i].id != *from) {
                        Some(i) => {
                            let t = &self.items[i];
                            let c: Vec<Pos2> = t.corners().iter().map(|p| self.w2s(*p)).collect();
                            painter.add(Shape::closed_line(c, Stroke::new(2.0, ACCENT)));
                            let b = self.w2s(t.pin_world(self.pin_spot(i, *at)));
                            draw_link(painter, a, b, true, true, LINK_PX, self.pen_color);
                        }
                        None => draw_link(painter, a, self.w2s(*at), true, false, LINK_PX, self.pen_color),
                    }
                }
            }
            Drag::Draw {
                points, snapped, ..
            } => {
                // Preview freehand parts through the gap-filling spline so the live line is
                // already smooth; grid-snapped parts stay straight.
                let pts = smooth::finish_mixed(points, snapped, 0.0, 1.0 / self.zoom)
                    .into_iter()
                    .map(|p| self.w2s(p))
                    .collect();
                draw_polyline(painter, pts, (self.pen_width * self.zoom).max(0.75), self.pen_color);
            }
            _ => {}
        }
        if let Some(p) = hover.filter(|p| rect.contains(*p)) {
            match self.tool {
                Tool::Eraser => {
                    painter.circle_stroke(p, self.eraser_radius, Stroke::new(1.5, Color32::WHITE));
                    painter.circle_stroke(
                        p,
                        self.eraser_radius + 1.5,
                        Stroke::new(1.0, Color32::from_black_alpha(160)),
                    );
                }
                Tool::Pen if matches!(self.drag, Drag::None) => {
                    painter.circle_stroke(
                        p,
                        self.pen_width * self.zoom * 0.5 + 1.0,
                        Stroke::new(1.0, self.pen_color.gamma_multiply(0.8)),
                    );
                }
                _ => {}
            }
        }

        let dim = Color32::from_gray(130);
        if self.items.is_empty() && self.loading == 0 {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Drop images or PDFs here, or paste with Ctrl+V\n\
                 B: pen   E: eraser   C: crop   F1: all shortcuts\n\
                 Right-click for menu",
                FontId::proportional(18.0),
                dim,
            );
        }
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            painter.rect_filled(rect.shrink(8.0), 12.0, ACCENT.gamma_multiply(0.15));
            painter.rect_stroke(rect.shrink(8.0), 12.0, Stroke::new(2.0, ACCENT), StrokeKind::Inside);
        }
    }

    fn context_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.set_min_width(200.0);
        let has_sel = self.any_selected() || self.any_link_selected();

        if ui.button("Paste\tCtrl+V").clicked() {
            self.paste(ctx, None);
            ui.close();
        }
        if ui.button("Import images / PDF / STL…\tCtrl+I").clicked() {
            ui.close();
            self.import_dialog(ctx);
        }
        if ui.button("Attach files…\tU").clicked() {
            ui.close();
            self.attach_dialog(ctx);
        }
        if ui.button("Add text\tShift+T").clicked() {
            ui.close();
            let at = self.cursor_world(ctx);
            self.add_text(at);
        }
        if ui.button("Add text with background\tM").clicked() {
            ui.close();
            let at = self.cursor_world(ctx);
            self.add_text_on_background(at);
        }
        if let Some(f) = self.single_selected_file() {
            ui.separator();
            let open_label = if self.selected().any(Item::is_model) { "Open STL file\tEnter" } else { "Open attachment\tEnter" };
            if ui
                .button(open_label)
                .on_hover_text(format!("{} · {}", f.name, format_bytes(f.bytes.len())))
                .clicked()
            {
                ui.close();
                self.open_attachment(ctx, &f);
            }
            if ui.button("Save attachment as…").clicked() {
                ui.close();
                self.save_attachment(ctx, &f);
            }
        }
        match self.single_selected_picture() {
            Some(Ok(p)) => {
                ui.separator();
                if ui
                    .button("Save picture as…")
                    .on_hover_text(format!("The original file · {}", format_bytes(p.bytes.len())))
                    .clicked()
                {
                    ui.close();
                    self.save_attachment(ctx, &p);
                }
            }
            Some(Err(())) => {
                ui.separator();
                ui.add_enabled(false, egui::Button::new("Save picture as… (loading)"));
            }
            None => {}
        }
        if self.selected().any(Item::is_model) {
            ui.menu_button("3D view", |ui| self.model_view_menu(ui));
        }
        if self.selected().any(Item::is_text) {
            ui.menu_button("Background", |ui| {
                let current = self.selected().find_map(|it| match &it.content {
                    Content::Text(t) => Some(t.bg),
                    _ => None,
                });
                if ui.radio(current == Some(None), "None").clicked() {
                    self.set_text_bg(None);
                    ui.close();
                }
                ui.horizontal(|ui| {
                    for c in NOTE_COLORS {
                        if swatch(ui, c, current == Some(Some(c))).clicked() {
                            self.set_text_bg(Some(c));
                            ui.close();
                        }
                    }
                });
            });
        }
        ui.separator();
        ui.add_enabled_ui(has_sel, |ui| {
            if ui.button("Copy\tCtrl+C").clicked() {
                self.copy(ctx);
                ui.close();
            }
            if ui.button("Duplicate\tCtrl+D").clicked() {
                self.duplicate();
                ui.close();
            }
            if ui.button("Delete\tDel").clicked() {
                self.delete_selected();
                ui.close();
            }
            if self.cropping.is_some() {
                if ui.button("Finish crop\tEnter").clicked() {
                    self.finish_crop();
                    ui.close();
                }
            } else if ui
                .add_enabled(
                    self.single_selected_image().is_some(),
                    egui::Button::new("Crop\tC"),
                )
                .clicked()
            {
                self.start_crop(ctx);
                ui.close();
            }
            if ui
                .add_enabled(
                    self.single_selected_card().is_some(),
                    egui::Button::new("Title…\tT"),
                )
                .clicked()
            {
                self.title_selected(ctx);
                ui.close();
            }
            ui.add_enabled_ui(self.has_selected_image(), |ui| {
                ui.menu_button("Label colour", |ui| {
                    ui.horizontal(|ui| {
                        for c in TAG_COLORS {
                            let on = self.selected().all(|it| it.is_stroke() || it.tag == Some(c));
                            if swatch(ui, c, on).clicked() {
                                self.set_tag(Some(c));
                                ui.close();
                            }
                        }
                    });
                    if ui.button("No label").clicked() {
                        self.set_tag(None);
                        ui.close();
                    }
                });
            });
            let can_group = self.selected().nth(1).is_some();
            if ui.add_enabled(can_group, egui::Button::new("Group\tCtrl+G")).clicked() {
                self.group_selected(ctx);
                ui.close();
            }
            if self.selected().any(|it| it.group.is_some()) {
                if ui.button("Ungroup\tCtrl+Shift+G").clicked() {
                    self.ungroup_selected();
                    ui.close();
                }
                if ui.button("Remove from group").clicked() {
                    self.leave_groups();
                    ui.close();
                }
                if ui.button("Fit group border").clicked() {
                    self.fit_group_borders();
                    ui.close();
                }
            }
            if self.any_link_selected() {
                ui.separator();
                if ui.button("Reverse link direction").clicked() {
                    self.reverse_links();
                    ui.close();
                }
                let mut arrow = self.links.iter().filter(|l| l.selected).all(|l| l.arrow);
                if ui.checkbox(&mut arrow, "Arrowhead").clicked() {
                    self.set_link_arrows(arrow);
                }
                ui.separator();
            }
            ui.menu_button("Transform", |ui| {
                if ui.button("Rotate 90° right\tR").clicked() {
                    self.rotate_quarter(true);
                    ui.close();
                }
                if ui.button("Rotate 90° left\tShift+R").clicked() {
                    self.rotate_quarter(false);
                    ui.close();
                }
                if ui.button("Flip horizontal\tH").clicked() {
                    self.flip(true);
                    ui.close();
                }
                if ui.button("Flip vertical\tShift+H").clicked() {
                    self.flip(false);
                    ui.close();
                }
                if ui.button("Reset crop").clicked() {
                    self.reset_crop();
                    ui.close();
                }
                if ui.button("Reset transform\tCtrl+T").clicked() {
                    self.reset_transform();
                    ui.close();
                }
                if ui.button("Normalize sizes").clicked() {
                    self.normalize();
                    ui.close();
                }
            });
            ui.menu_button("Order", |ui| {
                if ui.button("Bring to front\tPgUp").clicked() {
                    self.reorder(true);
                    ui.close();
                }
                if ui.button("Send to back\tPgDn").clicked() {
                    self.reorder(false);
                    ui.close();
                }
            });
        });
        if ui.button("Arrange\tCtrl+P").clicked() {
            self.arrange();
            ui.close();
        }
        if ui.button("Fit view\tF").clicked() {
            self.fit();
            ui.close();
        }
        if ui.button("Export PDF…\tCtrl+E").clicked() {
            if !self.export_mode {
                self.toggle_export_mode();
            }
            ui.close();
        }
        ui.separator();
        ui.menu_button("View", |ui| {
            for (name, c) in BACKGROUNDS {
                if ui.radio(self.background == c, name).clicked() {
                    self.background = c;
                    self.touch();
                    ui.close();
                }
            }
            ui.separator();
            ui.checkbox(&mut self.grid, "Dot grid\tG");
            ui.checkbox(&mut self.show_toolbar, "Toolbar\tTab");
            #[cfg(not(target_arch = "wasm32"))]
            {
                let mut on_top = self.always_on_top;
                if ui.checkbox(&mut on_top, "Always on top\tCtrl+Shift+T").clicked() {
                    self.toggle_on_top(ctx);
                }
            }
        });
        ui.menu_button("File", |ui| {
            // Browsers keep Ctrl+N for a new window.
            let new_label = if cfg!(target_arch = "wasm32") { "New" } else { "New\tCtrl+N" };
            if ui.button(new_label).clicked() {
                ui.close();
                self.request(ctx, Pending::New);
            }
            if ui.button("Open…\tCtrl+O").clicked() {
                ui.close();
                self.request(ctx, Pending::Open(None));
            }
            if ui.button("Save\tCtrl+S").clicked() {
                ui.close();
                self.save_board(ctx, false);
            }
            if ui.button("Save as…\tCtrl+Shift+S").clicked() {
                ui.close();
                self.save_board(ctx, true);
            }
            #[cfg(target_arch = "wasm32")]
            if self.can_rename() && ui.button("Rename…").clicked() {
                ui.close();
                self.start_rename();
            }
            if ui.button("Export PDF…\tCtrl+E").clicked() {
                ui.close();
                if !self.export_mode {
                    self.toggle_export_mode();
                }
            }
        });
        if ui.button("Shortcuts\tF1").clicked() {
            self.show_help = true;
            ui.close();
        }
    }

    // ------------------------------------------------------------------ panels

    fn toolbar(&mut self, ctx: &egui::Context) {
        egui::Area::new(Id::new("toolbar"))
            .anchor(Align2::LEFT_TOP, vec2(10.0, 10.0))
            .order(Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (tool, label, tip) in [
                            (Tool::Select, "Select", "Select / move / scale / rotate  (S)"),
                            (Tool::Pen, "Pen", "Freehand sketching  (B)"),
                            (Tool::Eraser, "Eraser", "Erase strokes and links  (E)"),
                            (Tool::Link, "Link", "Connect items: drag from one to another  (L)"),
                            (Tool::Text, "Text", "Click anywhere and type; Ctrl+B bold, Ctrl+I italic  (Shift+T)"),
                        ] {
                            if ui
                                .selectable_label(
                                    self.tool == tool && self.cropping.is_none() && !self.export_mode,
                                    label,
                                )
                                .on_hover_text(tip)
                                .clicked()
                            {
                                self.set_tool(tool);
                            }
                        }
                        let can_crop =
                            self.cropping.is_some() || self.single_selected_image().is_some();
                        if ui
                            .add_enabled(
                                can_crop,
                                egui::Button::selectable(self.cropping.is_some(), "Crop"),
                            )
                            .on_hover_text("Crop the selected image  (C)")
                            .on_disabled_hover_text("Select a single image to crop it")
                            .clicked()
                        {
                            self.toggle_crop(ctx);
                        }
                        if ui
                            .selectable_label(self.export_mode, "PDF")
                            .on_hover_text("Export regions of the board as PDF pages  (Ctrl+E)")
                            .clicked()
                        {
                            self.toggle_export_mode();
                        }
                        ui.separator();
                        self.grid_controls(ui);
                        ui.separator();
                        for c in INK_COLORS {
                            if swatch(ui, c, c == self.pen_color)
                                .on_hover_text("Ink colour (recolours selected strokes and links)")
                                .clicked()
                            {
                                self.pen_color = c;
                                self.recolor_ink(c);
                            }
                        }
                        ui.separator();
                        if self.tool == Tool::Eraser {
                            ui.add(
                                egui::Slider::new(&mut self.eraser_radius, 2.0..=200.0)
                                    .logarithmic(true)
                                    .text("size"),
                            );
                        } else {
                            ui.add(
                                egui::Slider::new(&mut self.pen_width, 0.5..=200.0)
                                    .logarithmic(true)
                                    .text("width"),
                            )
                            .on_hover_text(
                                "Pen width in board pixels (equal to screen pixels at 100% zoom).\n\
                                 Strokes keep this size relative to images at any zoom.",
                            );
                            if self.tool == Tool::Pen {
                                ui.add(
                                    egui::Slider::new(&mut self.smoothing, 0.0..=1.0)
                                        .text("smooth")
                                        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                                        .custom_parser(|s| {
                                            s.trim_end_matches('%').trim().parse::<f64>().ok().map(|v| v / 100.0)
                                        }),
                                )
                                .on_hover_text(
                                    "Jitter smoothing applied when you lift the pen.\n\
                                     Strokes are always drawn as smooth curves through the mouse \
                                     samples; 0% keeps every sample exactly.",
                                );
                            }
                        }
                    });
                });
            });
    }

    fn grid_controls(&mut self, ui: &mut egui::Ui) {
        ui.toggle_value(&mut self.grid, "Grid")
            .on_hover_text("Show dot grid  (G)\nHold Shift while dragging to snap");
        let mut size = self.grid_size;
        egui::ComboBox::from_id_salt("grid-size")
            .selected_text(format!("{} px", fmt_grid(size)))
            .width(70.0)
            .show_ui(ui, |ui| {
                for g in GRID_PRESETS {
                    ui.selectable_value(&mut size, g, format!("{} px", fmt_grid(g)));
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Custom:");
                    ui.add(
                        egui::DragValue::new(&mut size)
                            .range(1.0..=2000.0)
                            .speed(0.5)
                            .suffix(" px"),
                    );
                });
            })
            .response
            .on_hover_text("Grid spacing  (N / Shift+N)");
        self.set_grid_size(size);
    }

    /// Page sets, their pages and options while picking export regions.
    fn export_panel(&mut self, ctx: &egui::Context) {
        enum Act {
            Export,
            ExportAll,
            Close,
            NewSet,
            DuplicateSet,
            DeleteSet,
            Add(Rect),
            Remove(usize),
            Swap(usize, usize),
        }
        let mut act = None;
        // Panel edits are compared against this to record undo steps.
        let before = self.export_sets.clone();
        let mut select_set = None;
        let mut select_page = None;
        let pad = PIN_PX * 2.0 / self.zoom;
        let sel_aabb = self.union_aabb(true).map(|r| r.expand(pad));
        let board_aabb = self.union_aabb(false).map(|r| r.expand(pad));
        let any_sel = self.any_selected();
        let grid = self.grid_size;
        let n_sets = self.export_sets.len();
        let n_with_pages = self.export_sets.iter().filter(|s| !s.regions.is_empty()).count();

        egui::Window::new("Export PDF")
            .anchor(Align2::RIGHT_TOP, vec2(-10.0, 10.0))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                // ---- sets
                ui.horizontal(|ui| {
                    ui.label("Set");
                    let current = self.export_set;
                    egui::ComboBox::from_id_salt("export-set")
                        .selected_text(self.export_sets[current].name.clone())
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for (i, set) in self.export_sets.iter().enumerate() {
                                let n = set.regions.len();
                                let text = format!("{}  ({n} page{})", set.name, if n == 1 { "" } else { "s" });
                                if ui.selectable_label(i == current, text).clicked() {
                                    select_set = Some(i);
                                }
                            }
                        })
                        .response
                        .on_hover_text("Each set exports as its own PDF, with its own pages and options");
                    if ui.small_button("➕").on_hover_text("New empty set").clicked() {
                        act = Some(Act::NewSet);
                    }
                    if ui.small_button("⧉").on_hover_text("Duplicate this set").clicked() {
                        act = Some(Act::DuplicateSet);
                    }
                    if ui
                        .add_enabled(n_sets > 1, egui::Button::new("🗑").small())
                        .on_hover_text("Delete this set")
                        .clicked()
                    {
                        act = Some(Act::DeleteSet);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Name");
                    ui.add(egui::TextEdit::singleline(&mut self.export_sets[self.export_set].name).desired_width(190.0));
                });
                ui.separator();

                // ---- pages
                ui.label(
                    "Drag on the board to add a page; drag a page or its edges to move or resize it.\n\
                     Shift snaps to the grid, Alt draws a new page over an existing one.",
                );
                ui.add_space(4.0);
                let set = &mut self.export_sets[self.export_set];
                let n = set.regions.len();
                if n == 0 {
                    ui.weak("No pages in this set yet.");
                }
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    for (i, r) in set.regions.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let text = format!("Page {}: {:.0} × {:.0} px", i + 1, r.width(), r.height());
                            if ui.selectable_label(self.export_sel == Some(i), text).clicked() {
                                select_page = Some(if self.export_sel == Some(i) { None } else { Some(i) });
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("🗙").on_hover_text("Remove this page").clicked() {
                                    act = Some(Act::Remove(i));
                                }
                                if ui.add_enabled(i + 1 < n, egui::Button::new("⏷").small()).on_hover_text("Move later").clicked() {
                                    act = Some(Act::Swap(i, i + 1));
                                }
                                if ui.add_enabled(i > 0, egui::Button::new("⏶").small()).on_hover_text("Move earlier").clicked() {
                                    act = Some(Act::Swap(i, i - 1));
                                }
                            });
                        });
                    }
                });

                // The selected page's position and size, to type exact values.
                if let Some(i) = self.export_sel.filter(|&i| i < n) {
                    let r = &mut set.regions[i];
                    let (mut x, mut y, mut w, mut h) = (r.min.x, r.min.y, r.width(), r.height());
                    ui.add_space(2.0);
                    egui::Grid::new("export-page").num_columns(4).show(ui, |ui| {
                        let speed = (1.0 / self.zoom).max(0.1);
                        ui.label("X");
                        ui.add(egui::DragValue::new(&mut x).speed(speed).max_decimals(1));
                        ui.label("Y");
                        ui.add(egui::DragValue::new(&mut y).speed(speed).max_decimals(1));
                        ui.end_row();
                        ui.label("Width");
                        ui.add(egui::DragValue::new(&mut w).speed(speed).range(1.0..=1.0e6).max_decimals(1));
                        ui.label("Height");
                        ui.add(egui::DragValue::new(&mut h).speed(speed).range(1.0..=1.0e6).max_decimals(1));
                        ui.end_row();
                    });
                    // Only rebuild the rect when a value changed, so rounding never edits it.
                    if (x, y, w, h) != (r.min.x, r.min.y, r.width(), r.height()) {
                        *r = Rect::from_min_size(pos2(x, y), vec2(w, h));
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(any_sel, egui::Button::new("Fit to selection"))
                            .on_hover_text("Make this page cover the selected items")
                            .clicked()
                        {
                            if let Some(a) = sel_aabb {
                                *r = a;
                            }
                        }
                        if ui.button("Snap to grid").on_hover_text("Move the corners to the nearest grid points").clicked() {
                            let (a, b) = (snap(r.min, grid), snap(r.max, grid));
                            if a.x < b.x && a.y < b.y {
                                *r = Rect::from_min_max(a, b);
                            }
                        }
                    });
                }

                ui.horizontal(|ui| {
                    if ui.add_enabled(any_sel, egui::Button::new("Add selection")).clicked() {
                        act = sel_aabb.map(Act::Add);
                    }
                    if ui.add_enabled(board_aabb.is_some(), egui::Button::new("Add whole board")).clicked() {
                        act = board_aabb.map(Act::Add);
                    }
                    if ui.add_enabled(n > 0, egui::Button::new("Clear")).on_hover_text("Remove every page of this set").clicked() {
                        set.regions.clear();
                    }
                });
                ui.separator();

                // ---- options of this set
                let opts = &mut set.opts;
                egui::Grid::new("export-opts").num_columns(2).show(ui, |ui| {
                    ui.label("Paper");
                    egui::ComboBox::from_id_salt("export-paper")
                        .selected_text(opts.paper.label())
                        .show_ui(ui, |ui| {
                            for p in export::Paper::ALL {
                                ui.selectable_value(&mut opts.paper, p, p.label());
                            }
                        })
                        .response
                        .on_hover_text(
                            "Fit to region: one board pixel prints at 1/96 inch.\n\
                             Paper sizes turn to match each region.",
                        );
                    ui.end_row();
                    ui.label("Margin");
                    ui.add(
                        egui::DragValue::new(&mut opts.margin_mm)
                            .range(0.0..=100.0)
                            .speed(0.5)
                            .suffix(" mm"),
                    );
                    ui.end_row();
                    ui.label("Images");
                    let dpi_label =
                        |d: Option<u32>| d.map_or("Full resolution".to_string(), |d| format!("Up to {d} dpi"));
                    egui::ComboBox::from_id_salt("export-dpi")
                        .selected_text(dpi_label(opts.max_dpi))
                        .show_ui(ui, |ui| {
                            for d in [Some(150), Some(300), Some(600), None] {
                                ui.selectable_value(&mut opts.max_dpi, d, dpi_label(d));
                            }
                        })
                        .response
                        .on_hover_text("Images sharper than this on the page are downscaled to keep the file small.");
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut opts.background, "Background colour");
                    ui.checkbox(&mut opts.links, "Links")
                        .on_hover_text("Include the links between items, with their pins");
                    ui.checkbox(&mut opts.groups, "Group borders");
                });
                ui.separator();
                ui.horizontal(|ui| {
                    let label = if n > 1 { format!("Export {n} pages…") } else { "Export…".into() };
                    if ui
                        .add_enabled(n > 0, egui::Button::new(label))
                        .on_hover_text("Export this set  (Enter)")
                        .clicked()
                    {
                        act = Some(Act::Export);
                    }
                    if n_sets > 1
                        && ui
                            .add_enabled(n_with_pages > 0, egui::Button::new("Export all sets…"))
                            .on_hover_text("One PDF per set, into a folder you choose")
                            .clicked()
                    {
                        act = Some(Act::ExportAll);
                    }
                    if ui.button("Close").on_hover_text("Esc").clicked() {
                        act = Some(Act::Close);
                    }
                });
            });

        // Typing a name or dragging a value is one undo step, recorded when it starts.
        let busy = ctx.input(|i| i.pointer.any_down()) || ctx.memory(|m| m.focused().is_some());
        if self.export_sets != before && !self.export_undo_open {
            let now = std::mem::replace(&mut self.export_sets, before);
            self.push_undo();
            self.export_sets = now;
            self.export_undo_open = busy;
        } else if !busy {
            self.export_undo_open = false;
        }

        if let Some(i) = select_set {
            self.select_export_set(i);
        }
        if let Some(p) = select_page {
            self.export_sel = p;
        }
        match act {
            None => {}
            Some(Act::Export) => self.start_export(ctx),
            Some(Act::ExportAll) => self.start_export_all(ctx),
            Some(Act::Close) => self.export_mode = false,
            Some(Act::NewSet) => {
                self.push_undo();
                let name = self.unused_set_name("Pages");
                let mut set = ExportSet::new(name);
                set.opts = self.active_set().opts.clone();
                self.export_sets.push(set);
                self.select_export_set(self.export_sets.len() - 1);
            }
            Some(Act::DuplicateSet) => {
                self.push_undo();
                let mut set = self.active_set().clone();
                set.name = self.unused_set_name(&format!("{} copy", set.name));
                self.export_sets.insert(self.export_set + 1, set);
                self.select_export_set(self.export_set + 1);
            }
            Some(Act::DeleteSet) => {
                if self.export_sets.len() > 1 {
                    self.push_undo();
                    self.export_sets.remove(self.export_set);
                    self.export_set = self.export_set.min(self.export_sets.len() - 1);
                    self.export_sel = None;
                }
            }
            Some(Act::Add(r)) => self.add_export_region(ctx, r),
            Some(Act::Remove(i)) => {
                self.export_sel = Some(i);
                self.remove_export_region();
                self.export_sel = None;
            }
            Some(Act::Swap(a, b)) => {
                self.push_undo();
                self.active_set_mut().regions.swap(a, b);
                if self.export_sel == Some(a) {
                    self.export_sel = Some(b);
                } else if self.export_sel == Some(b) {
                    self.export_sel = Some(a);
                }
            }
        }
    }

    fn hud(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if self.status.as_ref().is_some_and(|(_, until)| *until < now) {
            self.status = None;
        }
        let mut parts = vec![format!("{:.0}%", self.zoom * 100.0)];
        let snapping = ctx.input(|i| i.modifiers.shift) && !matches!(self.drag, Drag::None);
        if self.grid || snapping {
            let snap_note = if snapping { " (snapping)" } else { "" };
            parts.push(format!("grid {} px{snap_note}", fmt_grid(self.grid_size)));
        }
        if !self.items.is_empty() {
            parts.push(format!("{} items", self.items.len()));
        }
        if !self.links.is_empty() {
            parts.push(format!("{} links", self.links.len()));
        }
        if self.loading > 0 {
            parts.push("loading…".into());
        }
        if self.exporting > 0 {
            parts.push("exporting PDF…".into());
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(b) = self.web.busy() {
            parts.push(b.into());
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(p) = self.pictures_label() {
            parts.push(p);
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(live) = self.sync_label() {
            parts.push(live);
        }
        if let Some((s, until)) = &self.status {
            parts.push(s.clone());
            ctx.request_repaint_after(std::time::Duration::from_secs_f64((until - now).max(0.05)));
        }
        let lum = self.background.r() as u32 + self.background.g() as u32 + self.background.b() as u32;
        let color = if lum > 382 {
            Color32::from_gray(70)
        } else {
            Color32::from_gray(150)
        };
        egui::Area::new(Id::new("hud"))
            .anchor(Align2::RIGHT_BOTTOM, vec2(-10.0, -8.0))
            .order(Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(parts.join("  ·  ")).color(color).size(12.0))
                        .extend(),
                );
            });
    }

    /// Inline text field over the title bar of the image being titled.
    fn title_editor(&mut self, ctx: &egui::Context) {
        let Some(id) = self.title_edit.as_ref().map(|e| e.id) else {
            return;
        };
        let Some(it) = self.item_by_id(id) else {
            self.title_edit = None;
            return;
        };
        // Over the bar, or where it will appear: the edge that is on top right now.
        let edge = if it.title.is_empty() { it.upward_edge() } else { it.title_edge };
        let bar = it.title_bar_on(edge);
        let r = Rect::from_points(&bar.corners());
        let top_left = self.w2s(r.min);
        let width = (bar.length * self.zoom).clamp(160.0, 520.0);
        let font = (bar.height * 0.6 * self.zoom).clamp(13.0, 28.0);
        let edit = self.title_edit.as_mut().unwrap();
        // Some(true): apply, Some(false): cancel.
        let mut done = None;
        egui::Area::new(Id::new("title-edit"))
            .fixed_pos(top_left)
            .order(Order::Foreground)
            .show(ctx, |ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut edit.text)
                        .desired_width(width)
                        .font(FontId::proportional(font))
                        .hint_text("Title (Enter to apply, Esc to cancel)"),
                );
                if std::mem::take(&mut edit.focus) {
                    r.request_focus();
                } else if r.lost_focus() {
                    done = Some(!ui.input(|i| i.key_pressed(Key::Escape)));
                }
            });
        match done {
            Some(true) => self.commit_title(),
            Some(false) => self.title_edit = None,
            None => {}
        }
    }

    /// Text field over the note being written. Clicking elsewhere or Ctrl+Enter applies,
    /// Esc cancels.

    /// Free text is typed right where it shows on the board, in its own size and colour, with
    /// a thin outline; a bar above it has bold, italic, size and colour. Clicking elsewhere or
    /// Ctrl+Enter applies, Esc cancels. (A rotated text box is edited upright.)
    fn textbox_editor(&mut self, ctx: &egui::Context) {
        let Some(id) = self.textbox_edit.as_ref().map(|e| e.id) else {
            return;
        };
        let Some(it) = self.item_by_id(id) else {
            self.textbox_edit = None;
            return;
        };
        let k = it.scale * self.zoom;
        let (text_pad, bg) = match &it.content {
            Content::Text(t) => (t.pad(), t.bg),
            _ => (crate::item::TEXT_PAD, None),
        };
        // The text's top-left corner on screen, upright.
        let start = self.w2s(it.center) - (it.size * 0.5 - Vec2::splat(text_pad)) * k;
        let pad = text_pad * k;
        let field_id = Id::new("textbox-field");
        let edit = self.textbox_edit.as_mut().unwrap();
        let px = stepped_font(edit.size * k).clamp(4.0, 400.0);
        // Wrapped text wraps while typing too (its width scales with the font size).
        let to_px = px / edit.size.max(0.01);
        let wrap_px = edit.wrap.map(|w| w * to_px);
        let mut handle_rect = Rect::NOTHING;
        let color = edit.color;
        let opening = edit.focus;
        // Ctrl+B / Ctrl+I wrap the selection in markup.
        if ctx.memory(|m| m.has_focus(field_id)) {
            if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::B)) {
                toggle_marker(ctx, field_id, &mut edit.text, "**");
            } else if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::I)) {
                toggle_marker(ctx, field_id, &mut edit.text, "*");
            } else if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::K)) {
                Self::insert_link(ctx, field_id, &mut edit.text);
            }
        }
        let mut done = None;
        let field = egui::Area::new(Id::new("textbox-edit"))
            .fixed_pos(start)
            .order(Order::Foreground)
            .show(ctx, |ui| {
                // The background goes under the text; its size is known once the text is laid out.
                let bg_slot = ui.painter().add(Shape::Noop);
                let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, _wrap: f32| {
                    let mut job = editor_job(buf.as_str(), px, color, false);
                    if let Some(w) = wrap_px {
                        job.wrap.max_width = w;
                    }
                    ui.ctx().fonts_mut(|f| f.layout_job(job))
                };
                let out = egui::TextEdit::multiline(&mut edit.text)
                    .id(field_id)
                    .frame(false)
                    .margin(egui::Margin::ZERO)
                    .desired_rows(1)
                    .desired_width(wrap_px.unwrap_or(px))
                    .clip_text(false)
                    .hint_text(egui::RichText::new("Type here…").size(px).color(color.gamma_multiply(0.4)))
                    .layouter(&mut layouter)
                    .show(ui);
                // The bold runs once more, as on the board.
                let mut bold_job = editor_job(&edit.text, px, color, true);
                if let Some(w) = wrap_px {
                    bold_job.wrap.max_width = w;
                }
                let bold = ui.painter().layout_job(bold_job);
                ui.painter().galley(out.galley_pos + vec2((px * BOLD_OFFSET).max(0.6), 0.0), bold, color);
                let mut inner = out.galley.size().max(vec2(px * 3.0, px));
                if let Some(w) = wrap_px {
                    inner.x = w;
                }
                let outline = Rect::from_min_size(out.galley_pos, inner).expand(pad.max(2.0));
                if let Some(bg) = bg {
                    ui.painter().set(bg_slot, Shape::rect_filled(outline, 0.0, bg));
                }
                ui.painter().rect_stroke(outline, 2.0, Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.7)), StrokeKind::Outside);
                // The right edge's handle sets the width the text wraps at; the text size stays.
                handle_rect = Rect::from_center_size(
                    pos2(outline.right(), outline.center().y),
                    vec2(10.0, (outline.height() * 0.5).clamp(14.0, 40.0)),
                );
                let handle = ui
                    .interact(handle_rect, Id::new("textbox-wrap-handle"), Sense::drag())
                    .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
                    .on_hover_text("Drag to change where the text wraps");
                let active = handle.hovered() || handle.dragged();
                ui.painter().rect_filled(
                    Rect::from_center_size(handle_rect.center(), vec2(5.0, handle_rect.height())),
                    2.5,
                    if active { ACCENT } else { ACCENT.gamma_multiply(0.7) },
                );
                if handle.dragged() {
                    let w = (inner.x + handle.drag_delta().x).max(px * 2.0);
                    edit.wrap = Some(w / to_px);
                }
                if handle.drag_stopped() {
                    edit.focus = true;
                }
                let r = out.response;
                if std::mem::take(&mut edit.focus) {
                    r.request_focus();
                } else if r.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) && i.modifiers.command) {
                    done = Some(true);
                } else if r.lost_focus() {
                    done = Some(!ui.input(|i| i.key_pressed(Key::Escape)));
                }
            });
        let bar = egui::Area::new(Id::new("textbox-bar"))
            .fixed_pos(start - vec2(pad.max(2.0), pad.max(2.0) + 6.0))
            .pivot(Align2::LEFT_BOTTOM)
            .order(Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).inner_margin(4.0).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if ui.add(egui::Button::new(egui::RichText::new("B").strong()).small())
                            .on_hover_text("Bold (Ctrl+B)")
                            .clicked()
                        {
                            toggle_marker(ui.ctx(), field_id, &mut edit.text, "**");
                        }
                        if ui.add(egui::Button::new(egui::RichText::new("I").italics()).small())
                            .on_hover_text("Italic (Ctrl+I)")
                            .clicked()
                        {
                            toggle_marker(ui.ctx(), field_id, &mut edit.text, "*");
                        }
                        if ui.add(egui::Button::new(egui::RichText::new("Link").underline()).small())
                            .on_hover_text("Make the selection a link (Ctrl+K), then type its address")
                            .clicked()
                        {
                            Self::insert_link(ui.ctx(), field_id, &mut edit.text);
                        }
                        ui.separator();
                        let at = TEXT_SIZES.iter().position(|&s| s >= edit.size).unwrap_or(TEXT_SIZES.len() - 1);
                        if ui.small_button("A−").on_hover_text("Smaller text").clicked() {
                            edit.size = TEXT_SIZES[at.saturating_sub(1)];
                        }
                        ui.label(format!("{:.0}", edit.size));
                        if ui.small_button("A+").on_hover_text("Bigger text").clicked() {
                            edit.size = TEXT_SIZES[(at + 1).min(TEXT_SIZES.len() - 1)];
                        }
                        ui.separator();
                        for c in INK_COLORS {
                            if swatch(ui, c, c == edit.color).on_hover_text("Text colour").clicked() {
                                edit.color = c;
                            }
                        }
                        ui.separator();
                        ui.weak("?").on_hover_text(
                            "**bold**, *italic*, [text](https://address) for a link,\n\
                             # / ## / ### at the start of a line for a heading\n\
                             Ctrl+Enter or click outside to apply · Esc cancels",
                        );
                    });
                });
            });
        if opening && !on_editor_click(ctx) {
            self.set_status(ctx, "Ctrl+B bold · Ctrl+I italic · Ctrl+Enter or click outside to apply · Esc cancels");
        }
        // A click on the bar (or in the text) takes the focus from the field: give it back
        // instead of applying.
        let on_editor = ctx.input(|i| i.pointer.interact_pos()).is_some_and(|p| {
            bar.response.rect.contains(p)
                || field.response.rect.expand(pad.max(2.0)).contains(p)
                || handle_rect.expand(4.0).contains(p)
        });
        if done == Some(true) && on_editor && ctx.input(|i| i.pointer.any_pressed() || i.pointer.any_released()) {
            done = None;
            if let Some(e) = self.textbox_edit.as_mut() {
                e.focus = true;
            }
        }
        match done {
            Some(true) => {
                self.commit_textbox(ctx);
                ctx.memory_mut(|m| m.surrender_focus(field_id));
            }
            Some(false) => self.cancel_textbox(),
            None => {}
        }
    }

    fn help_window(&mut self, ctx: &egui::Context) {
        const ROWS: &[(&str, &str)] = &[
            ("Pan", "Middle / right drag, or Space + drag"),
            ("Zoom", "Scroll wheel, Ctrl +/-, Ctrl+0 = 100%"),
            ("Fit all / selection", "F, or double-click empty space"),
            ("Select tool", "S or V"),
            ("Pen / Eraser", "B / E   ( [ and ] change size; Shift: 0/45/90° lines on the grid )"),
            ("Select", "Click, Shift+click, drag a box"),
            ("Scale", "Drag a corner handle"),
            ("Rotate", "Drag just outside a corner (Shift snaps 15°)"),
            ("Rotate by 90°", "R right, Shift+R left"),
            ("Paste / Copy / Cut", "Ctrl+V / Ctrl+C / Ctrl+X"),
            ("Duplicate / Delete", "Ctrl+D / Del"),
            ("Crop image", "C, drag the handles; Enter applies, Esc cancels"),
            ("Flip", "H horizontal, Shift+H vertical"),
            ("Reset transform", "Ctrl+T"),
            ("Arrange", "Ctrl+P"),
            ("Group / Ungroup", "Ctrl+G / Ctrl+Shift+G"),
            ("Move a group", "Drag its border · dragging an item inside moves just that item, and the border grows to fit"),
            ("Add to a group", "Move, paste or draw inside its border"),
            ("Bring front / back", "PgUp / PgDn"),
            ("Undo / Redo", "Ctrl+Z / Ctrl+Shift+Z"),
            #[cfg(not(target_arch = "wasm32"))]
            ("New / Open / Save", "Ctrl+N / Ctrl+O / Ctrl+S"),
            #[cfg(target_arch = "wasm32")]
            ("Open / Save", "Ctrl+O / Ctrl+S (Google Drive or a file) · New: right-click → File"),
            ("Import images / PDF pages", "Ctrl+I (or drag & drop)"),
            ("Export PDF", "Ctrl+E, drag regions (one page each; Shift snaps) · Enter saves, Esc leaves"),
            ("Edit export pages", "Drag a page to move it, its edges or corners to resize · Alt+drag draws over it · arrows nudge · Del removes"),
            #[cfg(not(target_arch = "wasm32"))]
            ("Always on top", "Ctrl+Shift+T"),
            ("Grid", "G show · N / Shift+N spacing · hold Shift while dragging to snap"),
            ("Title an image, text or file", "T or F2, or double-click its title bar"),
            ("Free text", "Shift+T (or the Text tool), click anywhere and type · Ctrl+B bold, Ctrl+I italic, Ctrl+K link, A−/A+ size, # / ## / ### heading lines · double-click or Enter edits"),
            ("Open a link", "Ctrl+click it (web and mail links only)"),
            ("Text with background", "M (or right-click → Add text with background) · right-click → Background colours any text or takes it away · pasted text wraps"),
            ("Apply / cancel text", "Ctrl+Enter or click outside / Esc"),
            ("Attach files", "U (or right-click → Attach files…) · any file that isn't a picture, PDF or board is attached when dropped"),
            ("Open an attachment", "Double-click it, or Enter · right-click → Save attachment as…"),
            ("3D models (STL)", "Drop or import .stl files · Alt+drag turns the model, Alt+scroll zooms · right-click → 3D view: standard views, wireframe, lighting, colour"),
            ("Label colour", "Click the colour square on a title bar (or right-click → Label colour)"),
            ("Link items", "L, then drag from a spot on one item to a spot on another"),
            ("Move a pin", "Drag a link's pin to another spot, or onto another item · Del removes a selected link"),
            ("Follow a link", "Click a pin (either end) to jump to the item at the other end"),
            ("Snap while moving", "Shift: a stroke's points (or an image's corner) land on the grid"),
            ("Toolbar", "Tab"),
        ];
        egui::Window::new("Shortcuts")
            .open(&mut self.show_help)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Grid::new("help").striped(true).show(ui, |ui| {
                    for (a, b) in ROWS {
                        ui.strong(*a);
                        ui.label(*b);
                        ui.end_row();
                    }
                });
            });
    }

    fn unsaved_modal(&mut self, ctx: &egui::Context) {
        if self.pending.is_none() {
            return;
        }
        let mut choice = None;
        let resp = egui::Modal::new(Id::new("unsaved")).show(ctx, |ui| {
            ui.heading("Unsaved changes");
            ui.label("Save the current board before continuing?");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    choice = Some(0);
                }
                if ui.button("Don't save").clicked() {
                    choice = Some(1);
                }
                if ui.button("Cancel").clicked() {
                    choice = Some(2);
                }
            });
        });
        if resp.should_close() && choice.is_none() {
            choice = Some(2);
        }
        match choice {
            #[cfg(not(target_arch = "wasm32"))]
            Some(0) => {
                if self.save_board(ctx, false) {
                    self.proceed(ctx);
                }
            }
            // Saving may take a moment (or ask where to save); carry on once it's done.
            #[cfg(target_arch = "wasm32")]
            Some(0) => {
                let then = self.pending.take();
                self.save_then(ctx, false, then);
            }
            Some(1) => self.proceed(ctx),
            Some(_) => self.pending = None,
            None => {}
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn update_title(&mut self, ctx: &egui::Context) {
        let name = self.location.as_ref().map(Location::file_name).unwrap_or_else(|| "Untitled".into());
        let title = format!("{name}{} — RifRef", if self.dirty { "*" } else { "" });
        if title != self.last_title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }
}

impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        #[cfg(not(target_arch = "wasm32"))]
        let last = match &self.location {
            Some(Location::File(p)) => p.to_string_lossy().into_owned(),
            None => String::new(),
        };
        #[cfg(target_arch = "wasm32")]
        let last = web_ui::last_board_value(self.location.as_ref());
        storage.set_string(LAST_BOARD_KEY, last);
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(msg) = self.rx.try_recv() {
            self.handle_msg(ctx, msg);
        }
        self.fly(ctx);
        if self.cropping.is_some() && self.crop_target().is_none() {
            // The image went away (deleted, undone) while it was being cropped.
            self.cropping = None;
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.dirty && !self.allow_close {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.pending = Some(Pending::Close);
        }
        // Only text fields may hold keyboard focus. Tab otherwise moves focus to a button or the
        // canvas, and egui then reports the keyboard as busy, which disables every shortcut.
        if let Some(id) = ctx.memory(|m| m.focused()) {
            if egui::TextEdit::load_state(ctx, id).is_none() {
                ctx.memory_mut(|m| m.surrender_focus(id));
            }
        }
        self.handle_dropped(ctx);
        self.handle_shortcuts(ctx);
        #[cfg(target_arch = "wasm32")]
        self.web_frame(ctx);

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(self.background))
            .show(ctx, |ui| self.canvas(ui));

        if self.show_toolbar {
            self.toolbar(ctx);
        }
        self.pdf_dialog(ctx);
        if self.export_mode {
            self.export_panel(ctx);
        }
        self.hud(ctx);
        self.title_editor(ctx);
        self.textbox_editor(ctx);
        self.tag_picker(ctx);
        if self.show_help {
            self.help_window(ctx);
        }
        self.unsaved_modal(ctx);
        self.update_title(ctx);
    }
}

// ------------------------------------------------------------------- helpers

fn draw_polyline(painter: &egui::Painter, pts: Vec<Pos2>, width: f32, color: Color32) {
    let Some(&first) = pts.first() else {
        return;
    };
    if pts.len() == 1 || pts.iter().all(|p| p.distance(first) < 0.5) {
        painter.circle_filled(first, width * 0.5, color);
        return;
    }
    // egui joins thick line segments with miters, which stick out as square or chopped-off
    // points at sharp turns. So split the stroke at sharp corners, draw each smooth run as its
    // own line (gentle turns make invisible miters), and put a round dot on each corner and end.
    const SHARP_COS: f32 = 0.9; // turns sharper than ~25°
    let round = width > 2.0;
    let stroke = Stroke::new(width, color);
    let mut start = 0;
    for i in 1..pts.len() - 1 {
        let (d1, d2) = (pts[i] - pts[i - 1], pts[i + 1] - pts[i]);
        if d1.length_sq() == 0.0 || d2.length_sq() == 0.0 {
            continue;
        }
        if d1.normalized().dot(d2.normalized()) < SHARP_COS {
            painter.add(Shape::line(pts[start..=i].to_vec(), stroke));
            if round {
                painter.circle_filled(pts[i], width * 0.5, color);
            }
            start = i;
        }
    }
    let last = *pts.last().unwrap();
    painter.add(Shape::line(pts[start..].to_vec(), stroke));
    if round {
        painter.circle_filled(first, width * 0.5, color);
        painter.circle_filled(last, width * 0.5, color);
    }
}

/// A link from pin `a` to pin `b` (screen): the string, an optional arrowhead stopping at `b`'s
/// pin head, and (with `pin_b`) a pin head at `b`. `a` always gets a pin head.
fn draw_link(
    painter: &egui::Painter,
    a: Pos2,
    b: Pos2,
    arrow: bool,
    pin_b: bool,
    width: f32,
    color: Color32,
) {
    let d = b - a;
    let len = d.length();
    if len > 1.0 {
        let dir = d / len;
        // The arrow points at the pin head's rim, not under it.
        let tip = if pin_b { b - dir * PIN_PX } else { b };
        let head = (ARROW_PX + width * 0.5).min(len * 0.4);
        if arrow && len > PIN_PX * 2.0 + head {
            let back = tip - dir * head;
            painter.line_segment([a, tip - dir * head * 0.8], Stroke::new(width, color));
            let side = dir.rot90() * head * 0.45;
            painter.add(Shape::convex_polygon(vec![tip, back + side, back - side], color, Stroke::NONE));
        } else {
            painter.line_segment([a, b], Stroke::new(width, color));
        }
    }
    draw_pin(painter, a, color);
    if pin_b {
        draw_pin(painter, b, color);
    }
}

/// A push-pin head: a coloured disc with a dark rim and a highlight.
fn draw_pin(painter: &egui::Painter, p: Pos2, color: Color32) {
    painter.circle_filled(p + vec2(1.0, 1.5), PIN_PX, Color32::from_black_alpha(90));
    painter.circle_filled(p, PIN_PX, color);
    painter.circle_stroke(p, PIN_PX, Stroke::new(1.0, Color32::from_black_alpha(150)));
    painter.circle_filled(p + vec2(-PIN_PX * 0.3, -PIN_PX * 0.3), PIN_PX * 0.3, Color32::from_white_alpha(170));
}

/// Put `groups` back as they were when a drag started, changing the ones being dragged whole.
fn place_groups(groups: &mut Vec<Group>, orig: &GroupsAtStart, change: impl Fn(&mut Group)) {
    // Rebuilt rather than updated: a group whose last item is dragged into another one is gone
    // for now, but comes back if the item does.
    groups.clear();
    for (start, whole) in orig {
        let mut g = start.clone();
        if *whole {
            change(&mut g);
        }
        groups.push(g);
    }
}

/// The group `it` is in at its current place in a move, having started in `from`: the group it
/// was moved into, if any, else still `from`. It is in a group when it's mostly inside or when
/// the pointer (`at`) is. Judged by the borders at the start of the move, as
/// they grow along with the items. Groups moved whole stay as they are.
fn group_after_move(
    it: &Item,
    at: Option<Pos2>,
    from: Option<u64>,
    groups: &GroupsAtStart,
) -> Option<u64> {
    let own = groups.iter().find(|(g, _)| Some(g.id) == from);
    if own.is_some_and(|(g, whole)| *whole || it.mostly_inside(g.rect)) {
        return from;
    }
    groups
        .iter()
        .rev()
        .find(|(g, whole)| !whole && (at.is_some_and(|p| g.rect.contains(p)) || it.mostly_inside(g.rect)))
        .map(|(g, _)| g.id)
        .or(from)
}

/// Group border colour that shows on `background`.
pub(crate) fn group_color(background: Color32) -> Color32 {
    let lum = background.r() as u32 + background.g() as u32 + background.b() as u32;
    Color32::from_gray(if lum > 382 { 110 } else { 150 })
}

fn swatch(ui: &mut egui::Ui, c: Color32, selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
    let p = ui.painter();
    let r = rect.shrink(2.0);
    if c.a() == 0 {
        p.rect_stroke(r, 3.0, Stroke::new(1.0, Color32::from_gray(160)), StrokeKind::Inside);
        p.line_segment([r.left_bottom(), r.right_top()], Stroke::new(1.0, Color32::from_rgb(220, 80, 80)));
    } else {
        p.rect_filled(r, 3.0, c);
    }
    if selected {
        p.rect_stroke(rect, 4.0, Stroke::new(2.0, ACCENT), StrokeKind::Inside);
    } else if resp.hovered() {
        p.rect_stroke(rect, 4.0, Stroke::new(1.0, Color32::from_gray(200)), StrokeKind::Inside);
    }
    resp
}

/// Nearest grid point.
/// The resize (or move) cursor for an edge, corner or the inside of a frame.
fn crop_grip_cursor(grip: CropGrip) -> CursorIcon {
    match grip {
        CropGrip::Edges {
            left,
            top,
            right,
            bottom,
        } => match (left || right, top || bottom) {
            (true, true) if (left && top) || (right && bottom) => CursorIcon::ResizeNwSe,
            (true, true) => CursorIcon::ResizeNeSw,
            (true, false) => CursorIcon::ResizeHorizontal,
            _ => CursorIcon::ResizeVertical,
        },
        CropGrip::Slide => CursorIcon::Move,
    }
}

/// `name` with the characters file systems reject replaced, for use in a file name.
fn safe_file_name(name: &str) -> String {
    let s: String = name
        .trim()
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .collect();
    let s = s.trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() {
        "pages".into()
    } else {
        s
    }
}

/// Whether the pointer was pressed or released this frame.
fn on_editor_click(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.pointer.any_pressed() || i.pointer.any_released())
}

/// Free text without its markup.
fn plain_text(src: &str) -> String {
    rich::lines(src)
        .iter()
        .map(|l| l.iter().map(|r| r.text.as_str()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn text_format(px: f32, style: rich::Style, color: Color32) -> TextFormat {
    let mut f = TextFormat::simple(FontId::proportional(px * style.scale), color);
    f.italics = style.italic;
    f
}

/// The look of link text: the link colour, underlined (`color` transparent for the bold pass).
fn link_format(px: f32, style: rich::Style, color: Color32) -> TextFormat {
    let mut f = text_format(px, style, color);
    f.underline = Stroke::new((px * style.scale * 0.06).max(1.0), color);
    f
}

/// Free text laid out as on the board, without wrapping. With `bold_only`, everything but the
/// bold runs is invisible, for the second pass that makes them bold.
pub(crate) fn rich_job(src: &str, px: f32, color: Color32, bold_only: bool) -> LayoutJob {
    rich_job_links(src, px, color, bold_only).0
}

/// Like `rich_job`, plus each link's character range in the laid-out text and its address.
fn rich_job_links(src: &str, px: f32, color: Color32, bold_only: bool) -> (LayoutJob, Vec<(std::ops::Range<usize>, String)>) {
    let mut job = LayoutJob::default();
    let mut links = Vec::new();
    let mut chars = 0;
    let lines = rich::lines(src);
    let n = lines.len();
    for (i, (line, raw)) in lines.into_iter().zip(src.split('\n')).enumerate() {
        let line_style = rich::Style { scale: rich::line_scale(raw), ..Default::default() };
        for run in line {
            let len = run.text.chars().count();
            let visible = !bold_only || run.style.bold;
            let format = match &run.url {
                Some(url) => {
                    links.push((chars..chars + len, url.clone()));
                    link_format(px, run.style, if visible { LINK_COLOR } else { Color32::TRANSPARENT })
                }
                None => text_format(px, run.style, if visible { color } else { Color32::TRANSPARENT }),
            };
            job.append(&run.text, 0.0, format);
            chars += len;
        }
        if i + 1 < n {
            job.append("\n", 0.0, text_format(px, line_style, Color32::TRANSPARENT));
            chars += 1;
        }
    }
    job.wrap.max_width = f32::INFINITY;
    (job, links)
}

/// Free text with its markup, for the editor: the markers are shown dimmed.
fn editor_job(src: &str, px: f32, color: Color32, bold_only: bool) -> LayoutJob {
    let mut job = LayoutJob::default();
    let dim = color.gamma_multiply(0.35);
    for t in rich::tokens(src) {
        match t {
            rich::Token::Text { range, style, url, .. } => {
                let visible = !bold_only || style.bold;
                let format = match url {
                    Some(_) => link_format(px, style, if visible { LINK_COLOR } else { Color32::TRANSPARENT }),
                    None => text_format(px, style, if visible { color } else { Color32::TRANSPARENT }),
                };
                job.append(&src[range], 0.0, format);
            }
            rich::Token::Marker { range, style } => {
                let c = if bold_only { Color32::TRANSPARENT } else { dim };
                job.append(&src[range], 0.0, text_format(px, rich::Style { bold: false, ..style }, c));
            }
            rich::Token::Newline { range } => {
                job.append(&src[range], 0.0, text_format(px, rich::Style::default(), Color32::TRANSPARENT));
            }
        }
    }
    // An empty last line (or empty text) gets the box's line height, so the cursor is full
    // size before anything is typed.
    job.append("", 0.0, text_format(px, rich::Style::default(), Color32::TRANSPARENT));
    job.wrap.max_width = f32::INFINITY;
    job
}

/// Wrap the selection of text field `id` in `marker` (or unwrap it).
fn toggle_marker(ctx: &egui::Context, id: Id, text: &mut String, marker: &str) {
    let mut state = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    let chars = text.chars().count();
    let (a, b) = match state.cursor.char_range() {
        Some(r) => {
            let (x, y) = (r.primary.index.min(chars), r.secondary.index.min(chars));
            (x.min(y), x.max(y))
        }
        None => (chars, chars),
    };
    let byte = |c: usize| text.char_indices().nth(c).map(|(i, _)| i).unwrap_or(text.len());
    let (new, sel) = rich::toggle(text, byte(a)..byte(b), marker);
    let char_at = |i: usize| new[..i].chars().count();
    let range = egui::text::CCursorRange::two(
        egui::text::CCursor::new(char_at(sel.start)),
        egui::text::CCursor::new(char_at(sel.end)),
    );
    *text = new;
    state.cursor.set_char_range(Some(range));
    state.store(ctx, id);
}

/// Size a text box to its text, keeping its top-left corner in place.
fn fit_text_box(ctx: &egui::Context, it: &mut Item) {
    let Content::Text(t) = &it.content else {
        return;
    };
    let g = ctx.fonts_mut(|f| f.layout_job(text_job(t, t.size, false)));
    let mut inner = g.size().max(vec2(t.size * 0.5, t.size));
    if let Some(w) = t.wrap {
        // Wrapped text keeps its width, like a sheet of paper.
        inner.x = w;
    }
    let size = inner + Vec2::splat(t.pad() * 2.0);
    let d = (size - it.size) * 0.5;
    it.center += rotate(d * it.scale, it.rotation);
    it.size = size;
}

/// The picture key of a model item's current view.
fn model_key(it: &Item) -> Option<ModelKey> {
    match &it.content {
        Content::Model(m) => Some((Arc::as_ptr(&m.mesh) as usize, m.view.key())),
        _ => None,
    }
}

fn model_texture_options() -> TextureOptions {
    TextureOptions::LINEAR
}

/// A model dimension in file units, briefly.
fn fmt_extent(v: f32) -> String {
    if v >= 100.0 {
        format!("{v:.0}")
    } else if v >= 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.2}")
    }
}

/// Font sizes are stepped so zooming doesn't fill the font atlas with every size.
fn stepped_font(px: f32) -> f32 {
    (2f32.powf((px.max(0.01).log2() * 6.0).round() / 6.0)).min(96.0)
}


/// Icon colour of a file card, by extension.
pub(crate) fn file_type_color(ext: &str) -> Color32 {
    let family: &[(&[&str], Color32)] = &[
        (&["DOC", "DOCX", "ODT", "RTF", "TXT", "MD", "PAGES"], Color32::from_rgb(60, 110, 210)),
        (&["XLS", "XLSX", "ODS", "CSV", "TSV", "NUMBERS"], Color32::from_rgb(40, 150, 80)),
        (&["PPT", "PPTX", "ODP", "KEY"], Color32::from_rgb(220, 100, 50)),
        (&["PDF"], Color32::from_rgb(200, 50, 50)),
        (&["ZIP", "7Z", "RAR", "TAR", "GZ", "XZ", "BZ2"], Color32::from_rgb(150, 120, 60)),
        (&["MP3", "WAV", "FLAC", "OGG", "M4A", "AAC"], Color32::from_rgb(170, 70, 190)),
        (&["MP4", "MOV", "MKV", "AVI", "WEBM"], Color32::from_rgb(200, 60, 130)),
    ];
    family
        .iter()
        .find(|(exts, _)| exts.contains(&ext))
        .map(|(_, c)| *c)
        .unwrap_or(Color32::from_rgb(100, 110, 125))
}

/// Open `path` with the program the system associates with it.
#[cfg(not(target_arch = "wasm32"))]
fn open_with_system(path: &Path) -> Result<(), String> {
    use std::process::Command;
    #[cfg(target_os = "windows")]
    let mut cmd = {
        // Not `cmd /C start`: cmd would interpret characters like `&` in the file name.
        let mut c = Command::new("explorer");
        c.arg(path);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(path);
        c
    };
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

fn snap(p: Pos2, grid: f32) -> Pos2 {
    pos2((p.x / grid).round() * grid, (p.y / grid).round() * grid)
}

fn fmt_grid(g: f32) -> String {
    if g.fract() == 0.0 {
        format!("{g:.0}")
    } else {
        format!("{g:.1}")
    }
}

fn color(c: [u8; 4]) -> Color32 {
    Color32::from_rgba_premultiplied(c[0], c[1], c[2], c[3])
}

#[cfg(not(target_arch = "wasm32"))]
fn is_scene_path(p: &Path) -> bool {
    p.file_name().is_some_and(|n| scene::is_scene_name(&n.to_string_lossy()))
}

#[cfg(not(target_arch = "wasm32"))]
fn percent_decode(s: &str) -> String {
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snaps_to_nearest_grid_point() {
        assert_eq!(snap(pos2(14.0, -17.0), 10.0), pos2(10.0, -20.0));
        assert_eq!(snap(pos2(33.0, 47.0), 32.0), pos2(32.0, 32.0));
        assert_eq!(snap(pos2(2.5, 7.4), 2.5), pos2(2.5, 7.5));
    }

    #[test]
    fn set_names_make_safe_file_names() {
        assert_eq!(safe_file_name("Handout"), "Handout");
        assert_eq!(safe_file_name(" A/B: c? "), "A_B_ c_");
        assert_eq!(safe_file_name("notes..."), "notes");
        assert_eq!(safe_file_name("  "), "pages");
    }

    #[test]
    fn grid_labels() {
        assert_eq!(fmt_grid(32.0), "32");
        assert_eq!(fmt_grid(2.5), "2.5");
    }

    #[test]
    fn presets_are_sorted_and_include_default() {
        assert!(GRID_PRESETS.windows(2).all(|w| w[0] < w[1]));
        assert!(GRID_PRESETS.contains(&DEFAULT_GRID));
    }

    /// An app with no window, 100% zoom, holding a dot-like stroke around each point.
    fn board(centers: &[Pos2]) -> (App, egui::Context) {
        let ctx = egui::Context::default();
        let mut app = App::new(&eframe::CreationContext::_new_kittest(ctx.clone()), None);
        app.smoothing = 0.0;
        for c in centers {
            app.commit_stroke(vec![*c - vec2(10.0, 0.0), *c + vec2(10.0, 0.0)]);
        }
        (app, ctx)
    }

    fn drag(app: &mut App, ctx: &egui::Context, path: &[Pos2]) {
        app.begin_primary_drag(app.w2s(path[0]), Modifiers::NONE);
        for p in path {
            app.continue_drag(app.w2s(*p), Modifiers::NONE);
        }
        app.end_drag(ctx);
    }

    fn near(a: Rect, b: Rect) -> bool {
        a.min.distance(b.min) < 0.01 && a.max.distance(b.max) < 0.01
    }

    /// Two grouped items at (0, 0) and (200, 100), and a loose one at (600, 0).
    fn grouped() -> (App, egui::Context, Rect) {
        let (mut app, ctx) = board(&[pos2(0.0, 0.0), pos2(200.0, 100.0), pos2(600.0, 0.0)]);
        app.items[0].selected = true;
        app.items[1].selected = true;
        app.group_selected(&ctx);
        app.deselect_all();
        let r = app.groups[0].rect;
        (app, ctx, r)
    }

    #[test]
    fn dragging_the_border_moves_the_whole_group() {
        let (mut app, ctx, r) = grouped();
        let grab = pos2(r.center().x, r.min.y);
        drag(&mut app, &ctx, &[grab, grab + vec2(30.0, 40.0)]);
        assert!(near(app.groups[0].rect, r.translate(vec2(30.0, 40.0))));
        assert!(app.items[0].center.distance(pos2(30.0, 40.0)) < 0.01);
        assert!(app.items[1].center.distance(pos2(230.0, 140.0)) < 0.01);
        assert_eq!(app.items[2].center, pos2(600.0, 0.0));
        app.undo();
        assert!(near(app.groups[0].rect, r));
        assert_eq!(app.items[0].center, pos2(0.0, 0.0));
    }

    #[test]
    fn moving_an_item_inside_grows_the_border() {
        let (mut app, ctx, r) = grouped();
        // Within the border nothing else changes, also right after the group was picked whole.
        app.click(pos2(r.center().x, r.min.y), Modifiers::NONE);
        assert!(app.items[0].selected && app.items[1].selected);
        drag(&mut app, &ctx, &[pos2(0.0, 0.0), pos2(50.0, 20.0)]);
        assert!(near(app.groups[0].rect, r));
        assert_eq!(app.items[1].center, pos2(200.0, 100.0));
        // Past the border it follows the item, but a detour on the way leaves no trace.
        drag(&mut app, &ctx, &[pos2(50.0, 20.0), pos2(50.0, 900.0), pos2(-300.0, 20.0)]);
        let grown = app.groups[0].rect;
        let bounds = app.items[0].world_aabb();
        assert!((grown.min.x - (bounds.min.x - app.groups[0].pad)).abs() < 0.01);
        assert!((grown.max.y - r.max.y).abs() < 0.01);
        assert_eq!(app.items[1].center, pos2(200.0, 100.0));
        // Coming back doesn't shrink it, until asked to.
        drag(&mut app, &ctx, &[pos2(-300.0, 20.0), pos2(0.0, 0.0)]);
        assert!(near(app.groups[0].rect, grown));
        app.fit_group_borders();
        assert!(near(app.groups[0].rect, r));
    }

    #[test]
    fn items_moved_into_a_group_join_it() {
        let (mut app, ctx, r) = grouped();
        let a = Some(app.groups[0].id);
        // Passing over the group doesn't count, only where the item is dropped.
        drag(&mut app, &ctx, &[pos2(600.0, 0.0), pos2(100.0, 50.0), pos2(600.0, 300.0)]);
        assert!(app.items[2].group.is_none() && near(app.groups[0].rect, r));
        // Dropped across the border, the border grows around it.
        let edge = pos2(r.max.x - 2.0, 50.0);
        drag(&mut app, &ctx, &[pos2(600.0, 300.0), edge]);
        assert_eq!(app.items[2].group, a);
        assert!(app.groups[0].rect.max.x > r.max.x);
        app.undo();
        assert!(app.items[2].group.is_none() && near(app.groups[0].rect, r));
    }

    #[test]
    fn items_can_move_from_one_group_to_another() {
        let (mut app, ctx, r) = grouped();
        let a = Some(app.groups[0].id);
        app.commit_stroke(vec![pos2(590.0, 80.0), pos2(610.0, 80.0)]);
        app.items[2].selected = true;
        app.items[3].selected = true;
        app.group_selected(&ctx);
        app.deselect_all();
        let (b, rb) = (Some(app.groups[1].id), app.groups[1].rect);
        // Trying the other group and coming back changes nothing.
        drag(&mut app, &ctx, &[pos2(600.0, 0.0), pos2(100.0, 50.0), pos2(600.0, 0.0)]);
        assert!(app.items[2].group == b && near(app.groups[0].rect, r) && near(app.groups[1].rect, rb));
        drag(&mut app, &ctx, &[pos2(600.0, 0.0), pos2(100.0, 50.0)]);
        assert!(app.items[2].group == a && near(app.groups[1].rect, rb));
        // The last item can visit too, though its own group is empty meanwhile.
        drag(&mut app, &ctx, &[pos2(600.0, 80.0), pos2(100.0, 20.0), pos2(600.0, 80.0)]);
        assert!(app.items[3].group == b && app.groups.len() == 2);
        drag(&mut app, &ctx, &[pos2(600.0, 80.0), pos2(100.0, 20.0)]);
        assert!(app.items[3].group == a && app.groups.len() == 1);
    }

    #[test]
    fn a_group_dropped_on_another_stays_itself() {
        let (mut app, ctx, _) = grouped();
        app.commit_stroke(vec![pos2(590.0, 40.0), pos2(610.0, 40.0)]);
        app.items[2].selected = true;
        app.items[3].selected = true;
        app.group_selected(&ctx);
        app.deselect_all();
        let (b, rb) = (Some(app.groups[1].id), app.groups[1].rect);
        let grab = pos2(rb.center().x, rb.min.y);
        drag(&mut app, &ctx, &[grab, grab - vec2(500.0, -20.0)]);
        assert!(app.items[2].group == b && app.items[3].group == b);
        assert_eq!(app.groups.len(), 2);
    }

    #[test]
    fn drawing_and_pasting_in_a_group_joins_it() {
        let (mut app, ctx, r) = grouped();
        let a = Some(app.groups[0].id);
        app.commit_stroke(vec![pos2(50.0, 50.0), pos2(80.0, 60.0)]);
        app.commit_stroke(vec![pos2(500.0, 500.0), pos2(520.0, 500.0)]);
        assert!(app.items[3].group == a && app.items[4].group.is_none());
        assert!(near(app.groups[0].rect, r));
        let texture = ctx.load_texture("t", egui::ColorImage::filled([2, 2], Color32::WHITE), Default::default());
        let asset = Arc::new(ImageAsset { bytes: Arc::new(vec![]), texture, size: vec2(900.0, 700.0), hash: 0, len: 0, pending: false, name: String::new() });
        // Even an image much bigger than the group.
        app.place_batch(vec![asset.clone()], pos2(100.0, 50.0), Layout::Row);
        assert_eq!(app.items[5].group, a);
        assert!(app.groups[0].rect.contains_rect(app.items[5].world_aabb()));
        app.place_batch(vec![asset], pos2(3000.0, 50.0), Layout::Row);
        assert!(app.items[6].group.is_none());
        // The same image dragged in: the pointer decides.
        app.items[5].group = None;
        app.items[5].center = pos2(1500.0, 50.0);
        app.groups[0].rect = r;
        app.deselect_all();
        drag(&mut app, &ctx, &[pos2(1100.0, 50.0), pos2(150.0, 50.0)]);
        assert_eq!(app.items[5].group, a);
    }

    #[test]
    fn a_lone_item_still_moves_within_its_border() {
        let (mut app, ctx, r) = grouped();
        app.items[1].selected = true;
        app.delete_selected();
        drag(&mut app, &ctx, &[pos2(0.0, 0.0), pos2(100.0, 50.0)]);
        assert!(near(app.groups[0].rect, r));
        app.items[0].selected = true;
        app.delete_selected();
        assert!(app.groups.is_empty());
    }

    #[test]
    fn scaling_and_rotating_a_group_takes_its_border_along() {
        let (mut app, ctx, r) = grouped();
        app.click(pos2(r.center().x, r.min.y), Modifiers::NONE);
        drag(&mut app, &ctx, &[r.max, r.min + r.size() * 2.0]);
        assert!(near(app.groups[0].rect, Rect::from_min_size(r.min, r.size() * 2.0)));
        app.undo();
        let g = app.groups[0].clone();
        assert!(near(g.rect, r) && g.pad == GROUP_PAD_PX);
        app.select_all();
        app.flip(true);
        app.tidy_groups();
        assert!(near(app.groups[0].rect, r));
    }

    #[test]
    fn quarter_turns_go_around_the_selection_center() {
        let (mut app, _ctx, r) = grouped();
        // One item turns in place.
        app.items[2].selected = true;
        app.rotate_quarter(true);
        assert!(app.items[2].center.distance(pos2(600.0, 0.0)) < 0.01);
        assert!((app.items[2].rotation - FRAC_PI_2).abs() < 1e-5);
        app.rotate_quarter(false);
        assert!(app.items[2].rotation.abs() < 1e-5);
        // A whole group turns with its border: the item at the top left ends up at the top right.
        app.deselect_all();
        app.set_group_selected(0, true);
        app.rotate_quarter(true);
        let g = app.groups[0].rect;
        assert!(g.center().distance(r.center()) < 0.01);
        assert!((g.size() - vec2(r.height(), r.width())).length() < 0.01);
        assert!(app.items[0].center.distance(r.center() + vec2(50.0, -100.0)) < 0.01);
        // Four turns are back at the start, and each one can be undone.
        for _ in 0..3 {
            app.rotate_quarter(true);
        }
        assert!(near(app.groups[0].rect, r) && app.items[0].center.distance(Pos2::ZERO) < 0.01);
        assert!(app.items[0].rotation.abs() < 1e-5);
        app.undo();
        assert!((app.groups[0].rect.width() - r.height()).abs() < 0.01);
        // Nothing selected: nothing to undo either.
        app.deselect_all();
        let n = app.undo.len();
        app.rotate_quarter(true);
        assert_eq!(app.undo.len(), n);
    }

    #[test]
    fn grouping_merges_and_splits() {
        let (mut app, ctx, r) = grouped();
        // The whole group plus a loose item: one bigger group.
        app.select_all();
        app.group_selected(&ctx);
        assert_eq!(app.groups.len(), 1);
        assert!(app.groups[0].rect.contains_rect(r));
        assert!(app.items.iter().all(|it| it.group == Some(app.groups[0].id)));
        // A copy gets a group of its own.
        app.duplicate();
        app.tidy_groups();
        assert_eq!(app.groups.len(), 2);
        assert_eq!(app.items.iter().filter(|it| it.group == Some(app.groups[1].id)).count(), 3);
        // Taking an item out shrinks the border to the rest.
        app.deselect_all();
        app.items[2].selected = true;
        app.leave_groups();
        assert!(app.items[2].group.is_none() && near(app.groups[0].rect, r));
        app.select_all();
        app.ungroup_selected();
        assert!(app.groups.is_empty() && app.items.iter().all(|it| it.group.is_none()));
    }

    #[test]
    fn arranging_keeps_groups_together() {
        let (mut app, _ctx, r) = grouped();
        let gap = app.items[1].center - app.items[0].center;
        app.arrange();
        app.tidy_groups();
        assert!((app.items[1].center - app.items[0].center - gap).length() < 0.01);
        assert!((app.groups[0].rect.size() - r.size()).length() < 0.01);
        assert!(!app.groups[0].rect.intersects(app.items[2].world_aabb()));
    }

    #[test]
    fn erased_strokes_stay_in_their_group() {
        let (mut app, _ctx, _) = grouped();
        app.commit_stroke((0..20).map(|i| pos2(i as f32 * 10.0, 50.0)).collect());
        app.items[3].group = app.items[0].group;
        assert!(app.erase_at(pos2(100.0, 50.0), 8.0));
        assert_eq!(app.items.len(), 5);
        assert!(app.items[3].group == app.items[0].group && app.items[4].group == app.items[0].group);
    }

    #[test]
    fn groups_are_saved_with_the_board() {
        let (mut app, ctx, _) = grouped();
        app.groups[0].rect = app.groups[0].rect.expand(40.0);
        let r = app.groups[0].rect;
        let bytes = scene::to_bytes(&app.build_scene()).unwrap();
        let (scene, _) = scene::from_bytes(&bytes).unwrap();
        app.apply_scene(&ctx, Location::File("a.rifref".into()), scene, Vec::new(), Vec::new());
        assert_eq!(app.groups.len(), 1);
        assert!(near(app.groups[0].rect, r) && app.groups[0].pad == GROUP_PAD_PX);
        let id = Some(app.groups[0].id);
        assert!(app.items[0].group == id && app.items[1].group == id && app.items[2].group.is_none());
    }
    #[test]
    fn ids_survive_saving_so_copies_can_be_merged() {
        let (mut app, ctx, _) = grouped();
        app.add_text_with(None, pos2(0.0, 0.0), "Lead".into(), Some(NOTE_COLORS[0]), Some(NOTE_WRAP));
        let (a, b) = (app.items[0].id, app.items[3].id);
        app.add_link(a, pos2(0.0, 0.0), b, pos2(1.0, 1.0));
        let ids = |app: &App| {
            (
                app.items.iter().map(|i| i.id).collect::<Vec<_>>(),
                app.groups.iter().map(|g| g.id).collect::<Vec<_>>(),
                app.links.iter().map(|l| l.id).collect::<Vec<_>>(),
            )
        };
        let before = ids(&app);
        reload(&mut app, &ctx);
        assert_eq!(ids(&app), before);
        // Something changed in one copy and saved is recognised as the same item.
        let mut other = app.snapshot();
        other.items[3].center += vec2(50.0, 0.0);
        assert!(!other.items[3].same_saved(&app.items[3]));
        assert!(other.items[3].same_part(&app.items[3], crate::item::Part::Content));
    }

    #[test]
    fn boards_saved_without_ids_get_the_same_ones_everywhere() {
        let (mut app, ctx, _) = grouped();
        let mut scene = app.build_scene();
        for it in &mut scene.items {
            it.id = None;
        }
        for g in &mut scene.groups {
            g.id = None;
        }
        let bytes = scene::to_bytes(&scene).unwrap();
        let (s1, _) = scene::from_bytes(&bytes).unwrap();
        app.apply_scene(&ctx, Location::File("a.rifref".into()), s1, Vec::new(), Vec::new());
        let first: Vec<u64> = app.items.iter().map(|i| i.id).collect();
        let (s2, _) = scene::from_bytes(&bytes).unwrap();
        app.apply_scene(&ctx, Location::File("a.rifref".into()), s2, Vec::new(), Vec::new());
        assert_eq!(app.items.iter().map(|i| i.id).collect::<Vec<_>>(), first);
    }

    /// Save the board and open it again, as a file round trip would.
    fn reload(app: &mut App, ctx: &egui::Context) {
        let bytes = scene::to_bytes(&app.build_scene()).unwrap();
        let (scene, blobs) = scene::from_bytes(&bytes).unwrap();
        let files = blobs.files.into_iter().map(Arc::new).collect();
        app.apply_scene(ctx, Location::File("a.rifref".into()), scene, Vec::new(), files);
    }

    #[test]
    fn notes_and_attachments_are_saved_with_the_board() {
        let (mut app, ctx) = board(&[]);
        app.add_text_with(None, pos2(0.0, 0.0), "Alibi checks out\nsee receipt".into(), Some(NOTE_COLORS[0]), Some(NOTE_WRAP));
        app.set_text_bg(Some(NOTE_COLORS[2]));
        app.place_files(
            vec![
                NamedFile { name: "receipt.docx".into(), bytes: vec![1, 2, 3] },
                NamedFile { name: "data.bin".into(), bytes: vec![0; 5000] },
            ],
            pos2(500.0, 0.0),
        );
        assert_eq!(app.items.len(), 3);
        assert!(app.items[1].selected && app.items[2].selected && !app.items[0].selected);
        app.items[1].title = "Evidence".into();
        // A copy shares its attachment's bytes, so they are saved once.
        app.deselect_all();
        app.items[1].selected = true;
        app.duplicate();
        let saved = app.build_scene();
        assert_eq!(saved.files.len(), 2);
        let (n0, n1) = (app.items[0].id, app.items[1].id);
        app.add_link(n0, Pos2::ZERO, n1, Pos2::ZERO);

        reload(&mut app, &ctx);
        assert_eq!(app.items.len(), 4);
        let Content::Text(n) = &app.items[0].content else { panic!("expected text") };
        assert_eq!(n.text, "Alibi checks out\nsee receipt");
        assert_eq!((n.bg, n.wrap), (Some(NOTE_COLORS[2]), Some(NOTE_WRAP)));
        let file = |i: usize| match &app.items[i].content {
            Content::File(f) => f.clone(),
            _ => panic!("expected a file"),
        };
        assert_eq!((file(1).name.as_str(), file(1).bytes.as_slice()), ("receipt.docx", &[1u8, 2, 3][..]));
        assert_eq!(app.items[1].title, "Evidence");
        assert_eq!(file(2).bytes.len(), 5000);
        assert!(Arc::ptr_eq(&file(1).bytes, &file(3).bytes));
        assert_eq!(app.links.len(), 1);
    }

    #[test]
    fn text_on_a_background_that_stays_empty_goes_away_again() {
        let (mut app, ctx) = board(&[pos2(0.0, 0.0)]);
        // Fonts (for fitting text) exist from the first frame on.
        let _ = ctx.run(Default::default(), |_| {});
        let undo_depth = app.undo.len();
        app.add_text_on_background(pos2(300.0, 0.0));
        assert!(app.textbox_edit.as_ref().is_some_and(|e| e.fresh));
        app.commit_textbox(&ctx);
        assert_eq!((app.items.len(), app.undo.len()), (1, undo_depth));

        // Written into, it stays, in one undo step; editing it again is another.
        app.add_text_on_background(pos2(300.0, 0.0));
        app.textbox_edit.as_mut().unwrap().text = "Suspect".into();
        app.commit_textbox(&ctx);
        assert_eq!((app.items.len(), app.undo.len()), (2, undo_depth + 1));
        app.start_text_edit(1);
        app.textbox_edit.as_mut().unwrap().text = "Main suspect".into();
        app.cancel_textbox();
        assert!(matches!(&app.items[1].content, Content::Text(t) if t.text == "Suspect" && t.bg.is_some()));
        app.undo();
        assert_eq!(app.items.len(), 1);
    }

    #[test]
    fn wrapped_text_keeps_its_width_and_grows_down() {
        let (mut app, ctx) = board(&[]);
        let _ = ctx.run(Default::default(), |_| {});
        app.zoom = 1.0;
        app.add_text_on_background(pos2(0.0, 0.0));
        let top = app.items[0].center.y - app.items[0].size.y * 0.5;
        app.textbox_edit.as_mut().unwrap().text = "a long line of words that will need to wrap ".repeat(8);
        app.commit_textbox(&ctx);
        let it = &app.items[0];
        assert!((it.size.x - (NOTE_WRAP + TEXT_BG_PAD * 2.0)).abs() < 1e-3, "{}", it.size.x);
        assert!(it.size.y > NOTE_FONT * 6.0, "{}", it.size.y);
        assert!((it.center.y - it.size.y * 0.5 - top).abs() < 1e-3);
    }

    #[test]
    fn dragging_the_editor_edge_rewraps_without_changing_the_text_size() {
        let (mut app, ctx) = board(&[]);
        let _ = ctx.run(Default::default(), |_| {});
        app.zoom = 1.0;
        app.add_text_with(None, pos2(0.0, 0.0), String::new(), None, None);
        app.textbox_edit.as_mut().unwrap().text = "words ".repeat(20);
        app.commit_textbox(&ctx);
        let one_line = app.items[0].size;
        let undo_depth = app.undo.len();
        app.start_text_edit(0);
        app.textbox_edit.as_mut().unwrap().wrap = Some(150.0);
        app.commit_textbox(&ctx);
        let it = &app.items[0];
        let Content::Text(t) = &it.content else { panic!() };
        assert_eq!((t.size, t.wrap), (DEFAULT_TEXT_SIZE, Some(150.0)));
        assert!((it.size.x - (150.0 + crate::item::TEXT_PAD * 2.0)).abs() < 1e-3);
        assert!(it.size.y > one_line.y * 2.0, "{:?} vs {:?}", it.size, one_line);
        assert_eq!(app.undo.len(), undo_depth + 1);
        app.undo();
        assert_eq!(app.items[0].size, one_line);
    }

    #[test]
    fn notes_from_older_boards_open_as_text_on_their_colour() {
        let (mut app, ctx) = board(&[]);
        let mut v = serde_json::to_value(app.build_scene()).unwrap();
        v["items"] = serde_json::json!([{"center": [0, 0], "scale": 1, "rotation": 0,
            "kind": {"type": "note", "text": "Old note", "color": [250, 228, 130, 255], "size": [260, 180]}}]);
        let scene: scene::SceneFile = serde_json::from_value(v).unwrap();
        app.apply_scene(&ctx, Location::File("a.rifref".into()), scene, Vec::new(), Vec::new());
        let it = &app.items[0];
        let Content::Text(t) = &it.content else { panic!("expected text") };
        assert_eq!(t.text, "Old note");
        assert_eq!(t.bg, Some(Color32::from_rgb(250, 228, 130)));
        assert_eq!(it.size, NOTE_SIZE);
        assert_eq!(t.wrap, Some(NOTE_SIZE.x - TEXT_BG_PAD * 2.0));
        assert!(readable(t.color, t.bg.unwrap()));
        // Saved again, it is text with a background.
        let json = serde_json::to_string(&app.build_scene()).unwrap();
        assert!(json.contains("\"type\":\"text\"") && json.contains("\"bg\""), "{json}");
    }

    #[test]
    fn a_background_keeps_text_readable() {
        let (mut app, _ctx) = board(&[]);
        app.add_text_with(None, pos2(0.0, 0.0), "Hi".into(), None, None);
        if let Content::Text(t) = &mut app.items[0].content {
            t.color = Color32::from_rgb(250, 240, 200);
        }
        let size = app.items[0].size;
        app.set_text_bg(Some(NOTE_COLORS[0]));
        let Content::Text(t) = &app.items[0].content else { panic!() };
        assert!(readable(t.color, NOTE_COLORS[0]));
        assert_eq!(app.items[0].size, size + Vec2::splat((TEXT_BG_PAD - crate::item::TEXT_PAD) * 2.0));
        app.set_text_bg(None);
        assert_eq!(app.items[0].size, size);
    }

    /// A tetrahedron as an ASCII STL file.
    fn tetra_stl() -> Vec<u8> {
        let v = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0], [0.0, 0.0, 10.0]];
        let mut s = String::from("solid t\n");
        for f in [[0, 1, 2], [0, 1, 3], [0, 2, 3], [1, 2, 3]] {
            s += "facet normal 0 0 0\nouter loop\n";
            for i in f {
                let [x, y, z] = v[i];
                s += &format!("vertex {x} {y} {z}\n");
            }
            s += "endloop\nendfacet\n";
        }
        (s + "endsolid t\n").into_bytes()
    }

    #[test]
    fn models_turn_with_alt_drag_and_keep_their_view_when_saved() {
        let (mut app, ctx) = board(&[]);
        let (models, errors) = loader::parse_models(vec![NamedFile { name: "part.stl".into(), bytes: tetra_stl() }]);
        assert!(errors.is_empty());
        app.place_models(models, pos2(0.0, 0.0));
        app.update_model_renders(&ctx);
        let key = model_key(&app.items[0]).unwrap();
        assert!(app.model_renders[&app.items[0].id].key == key && !app.model_renders[&app.items[0].id].sharp);

        // Alt+drag on the model turns its camera, in one undo step, without moving it.
        let undo_depth = app.undo.len();
        let start = app.w2s(pos2(0.0, 0.0));
        app.begin_primary_drag(start, Modifiers::ALT);
        assert!(matches!(app.drag, Drag::Orbit { .. }));
        app.continue_drag(start + vec2(80.0, 20.0), Modifiers::ALT);
        app.end_drag(&ctx);
        assert_eq!(app.undo.len(), undo_depth + 1);
        assert_eq!(app.items[0].center, pos2(0.0, 0.0));
        let Content::Model(m) = &app.items[0].content else { panic!("expected a model") };
        let view = m.view;
        assert_ne!(view, model::View::default());
        // The picture follows the new view.
        app.update_model_renders(&ctx);
        assert_eq!(app.model_renders[&app.items[0].id].key, model_key(&app.items[0]).unwrap());

        // A plain drag still moves it.
        app.begin_primary_drag(start, Modifiers::NONE);
        assert!(matches!(app.drag, Drag::Move { .. }));
        app.end_drag(&ctx);

        app.duplicate();
        reload(&mut app, &ctx);
        assert_eq!(app.items.len(), 2);
        let Content::Model(m) = &app.items[0].content else { panic!("expected a model") };
        assert!((m.view.yaw - view.yaw).abs() < 1e-6 && (m.view.pitch - view.pitch).abs() < 1e-6);
        assert_eq!((m.file.name.as_str(), m.mesh.triangles()), ("part.stl", 4));
        let Content::Model(copy) = &app.items[1].content else { panic!("expected a model") };
        assert!(Arc::ptr_eq(&m.mesh, &copy.mesh));
        assert_eq!(app.build_scene().files.len(), 1);

        app.undo();
        app.select_all();
        app.reset_model_views();
        assert!(app.items.iter().all(|it| matches!(&it.content, Content::Model(m) if m.view == model::View::default())));

        // How it's drawn is saved too, with the default camera and with a turned one.
        app.change_model_views(|v| {
            v.look = model::Look {
                display: model::Display::Wireframe,
                lighting: model::Lighting::Headlight,
                material: model::Material::Clay,
            }
        });
        app.deselect_all();
        app.items[1].selected = true;
        app.change_model_views(|v| v.orbit(30.0, 10.0));
        let looks = |app: &App| -> Vec<model::View> {
            app.items.iter().filter_map(|it| match &it.content { Content::Model(m) => Some(m.view), _ => None }).collect()
        };
        let before = looks(&app);
        assert!(before.iter().all(|v| v.look.display == model::Display::Wireframe));
        let json = serde_json::to_string(&app.build_scene()).unwrap();
        assert!(json.contains("wireframe"), "{json}");
        reload(&mut app, &ctx);
        let after = looks(&app);
        assert_eq!(after.iter().map(|v| v.look).collect::<Vec<_>>(), before.iter().map(|v| v.look).collect::<Vec<_>>());
    }

    #[test]
    fn free_text_is_placed_formatted_fitted_and_saved() {
        let (mut app, ctx) = board(&[]);
        let _ = ctx.run(Default::default(), |_| {});
        app.zoom = 1.0;
        let undo_depth = app.undo.len();
        // Clicking with the Text tool starts a box whose text begins there.
        app.set_tool(Tool::Text);
        app.click(pos2(100.0, 50.0), Modifiers::NONE);
        assert!(app.tool == Tool::Select);
        let edit = app.textbox_edit.as_mut().expect("editor open");
        edit.text = "# Case notes\nThe **red** car, *probably*".into();
        edit.size = 32.0;
        app.commit_textbox(&ctx);
        assert_eq!((app.items.len(), app.undo.len()), (1, undo_depth + 1));
        let it = &app.items[0];
        let tl = it.center - it.size * 0.5;
        assert!((tl - (pos2(100.0, 50.0) - Vec2::splat(crate::item::TEXT_PAD))).length() < 1e-3, "{tl:?}");
        // Two lines, the heading twice as big: taller than two plain rows.
        assert!(it.size.y > 32.0 * 3.0 && it.size.x > 100.0, "{:?}", it.size);
        assert_eq!(plain_text(match &it.content {
            Content::Text(t) => &t.text,
            _ => panic!("expected text"),
        }), "Case notes\nThe red car, probably");

        // Ctrl+B on a selection wraps it in markup.
        let id = Id::new("t");
        let mut text = String::from("make this bold");
        let mut state = egui::text_edit::TextEditState::default();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(5),
            egui::text::CCursor::new(9),
        )));
        state.store(&ctx, id);
        toggle_marker(&ctx, id, &mut text, "**");
        assert_eq!(text, "make **this** bold");

        reload(&mut app, &ctx);
        let Content::Text(t) = &app.items[0].content else { panic!("expected text") };
        assert_eq!((t.size, t.text.lines().count()), (32.0, 2));

        // Emptying the text removes the box, as one undo step.
        app.start_text_edit(0);
        app.textbox_edit.as_mut().unwrap().text = "   ".into();
        app.commit_textbox(&ctx);
        assert!(app.items.is_empty());
        app.undo();
        assert_eq!(app.items.len(), 1);
        // A new box left empty goes away without a trace.
        let depth = app.undo.len();
        app.add_text(pos2(0.0, 0.0));
        app.commit_textbox(&ctx);
        assert_eq!((app.items.len(), app.undo.len()), (1, depth));
    }

    #[test]
    fn links_in_text_are_found_under_the_pointer() {
        let (mut app, ctx) = board(&[]);
        let _ = ctx.run(Default::default(), |_| {});
        app.add_text(pos2(0.0, 0.0));
        app.textbox_edit.as_mut().unwrap().text = "See [the map](https://example.com/map) here".into();
        app.commit_textbox(&ctx);
        let it = &app.items[0];
        let tl = it.center - it.size * 0.5 + Vec2::splat(crate::item::TEXT_PAD) * it.scale;
        let k = it.scale;
        let row = DEFAULT_TEXT_SIZE * 0.6 * k;
        // "See " is not a link; a bit further along, "the map" is; past it, " here" is not.
        assert_eq!(app.link_at(&ctx, tl + vec2(5.0 * k, row)), None);
        let on = (5..400).map(|x| tl + vec2(x as f32 * k, row)).find(|&p| app.link_at(&ctx, p).is_some());
        let on = on.expect("the link is somewhere on the line");
        assert_eq!(app.link_at(&ctx, on).as_deref(), Some("https://example.com/map"));
        assert_eq!(app.link_at(&ctx, tl + vec2(it.size.x * k - 12.0 * k, row)), None);
        // Below the text there is no link.
        assert_eq!(app.link_at(&ctx, on + vec2(0.0, 3.0 * row)), None);
        // Only web and mail links are opened.
        app.open_link(&ctx, "javascript:alert(1)");
        assert!(app.status.as_ref().is_some_and(|(s, _)| s.starts_with("Not opened")));
    }

    #[test]
    fn the_cursor_is_full_height_in_empty_text() {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |_| {});
        let h = |src: &str| ctx.fonts_mut(|f| f.layout_job(editor_job(src, 48.0, Color32::WHITE, false))).size().y;
        let one = h("x");
        assert!(one > 40.0, "{one}");
        assert!((h("") - one).abs() < 1.0, "{} vs {one}", h(""));
        // A new empty line is a full line too.
        assert!((h("x\n") - one * 2.0).abs() < 2.0, "{}", h("x\n"));
    }

    #[test]
    fn file_types_and_sizes_read_well() {
        let f = |name: &str| FileAsset { name: name.into(), bytes: Arc::new(Vec::new()) }.extension();
        assert_eq!(f("Report.final.DOCX"), "DOCX");
        assert_eq!((f("Makefile"), f(".bashrc"), f("x.verylongext")), (String::new(), String::new(), String::new()));
        assert_ne!(file_type_color("PDF"), file_type_color("XYZ"));
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(30 * 1024 * 1024), "30 MB");
        assert!(loader::is_image_name("a.JPG") && !loader::is_image_name("a.docx"));
    }
}

/// A file name for a picture's original bytes: the name it was added with, or else its
/// title (or "picture") with the extension of its format.
fn picture_file_name(original: &str, title: &str, bytes: &[u8]) -> String {
    if !original.trim().is_empty() {
        return original.trim().to_string();
    }
    let ext = image::guess_format(bytes)
        .ok()
        .and_then(|f| f.extensions_str().first().copied())
        .unwrap_or("png");
    let stem = title.trim();
    let stem = if stem.is_empty() { "picture" } else { stem };
    // Drop an extension the title already has, e.g. "photo.jpg".
    let stem = match stem.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && e.eq_ignore_ascii_case(ext) => s,
        _ => stem,
    };
    format!("{stem}.{ext}")
}

#[cfg(test)]
mod picture_name_tests {
    use super::picture_file_name;

    #[test]
    fn pictures_are_named_after_their_title_and_format() {
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
        let jpg = [0xFF, 0xD8, 0xFF, 0xE0, 0, 0, 0, 0];
        assert_eq!(picture_file_name("", "", &png), "picture.png");
        assert_eq!(picture_file_name("", "  Front view ", &jpg), "Front view.jpg");
        assert_eq!(picture_file_name("", "photo.JPG", &jpg), "photo.jpg");
        assert_eq!(picture_file_name("", "v1.2", &png), "v1.2.png");
        assert_eq!(picture_file_name("IMG_0042.jpeg", "Front view", &jpg), "IMG_0042.jpeg");
    }
}

/// Whether `ink` reads well enough on `bg` (by relative luminance).
fn readable(ink: Color32, bg: Color32) -> bool {
    let lum = |c: Color32| (0.2126 * c.r() as f32 + 0.7152 * c.g() as f32 + 0.0722 * c.b() as f32) / 255.0;
    (lum(ink) - lum(bg)).abs() > 0.4
}

/// The layout of text `t` at font size `px` (screen), wrapped at its width if it has one.
fn text_job(t: &TextData, px: f32, bold: bool) -> LayoutJob {
    let mut job = rich_job(&t.text, px, t.color, bold);
    if let Some(w) = t.wrap {
        job.wrap.max_width = (w * px / t.size.max(0.01)).max(1.0);
    }
    job
}
