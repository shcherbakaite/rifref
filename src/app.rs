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
    polyline_distance, rotate, segment_distance, stroke_geometry, Content,
    Frame as SelFrame, Group, ImageAsset, Item, Link, StrokeData, TitleBar, FULL_CROP,
};
use crate::export;
use crate::loader::{self, Decoded, Layout, LoadMsg};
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
    /// Dragging a new link out of item `from`, pinned at `from_at` (content coordinates);
    /// `at` is the pointer (world).
    Link {
        from: u64,
        from_at: Pos2,
        at: Pos2,
    },
    /// Moving one pin of link `link` (its `to` end if `to_end`); `at` is the pointer (world).
    Pin {
        link: usize,
        to_end: bool,
        at: Pos2,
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
struct Snapshot {
    items: Vec<Item>,
    links: Vec<Link>,
    groups: Vec<Group>,
    export_sets: Vec<ExportSet>,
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
            next_id: 1,
            pan: Vec2::ZERO,
            zoom: 1.0,
            view_init: false,
            canvas_rect: Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0)),
            tool: Tool::Select,
            drag: Drag::None,
            undo: Vec::new(),
            redo: Vec::new(),
            location: None,
            dirty: false,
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
        let new_zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        let f = new_zoom / self.zoom;
        self.pan = screen.to_vec2() - (screen.to_vec2() - self.pan) * f;
        self.zoom = new_zoom;
    }

    fn fit_rect(&mut self, r: Rect) {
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
        self.link_lines().into_iter().rev().find_map(|(i, a, b)| {
            if self.w2s(b).distance(s) <= r {
                Some((i, true))
            } else if self.w2s(a).distance(s) <= r {
                Some((i, false))
            } else {
                None
            }
        })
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
        if self.cropping.is_some() {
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
        self.dirty = true;
    }

    fn undo(&mut self) {
        self.finish_crop();
        if let Some(prev) = self.undo.pop() {
            let cur = self.restore(prev);
            self.redo.push(cur);
            self.dirty = true;
        }
    }

    fn redo(&mut self) {
        self.finish_crop();
        if let Some(next) = self.redo.pop() {
            let cur = self.restore(next);
            self.undo.push(cur);
            self.dirty = true;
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

    #[cfg(not(target_arch = "wasm32"))]
    fn start_file_load(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, at: Pos2) {
        let (pdfs, images): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| pdf::is_pdf_path(p));
        for p in pdfs {
            self.loading += 1;
            pdf::open(p, at, self.tx.clone(), ctx.clone());
        }
        if !images.is_empty() {
            self.loading += 1;
            loader::load_files(images, at, Self::max_side(ctx), self.tx.clone(), ctx.clone());
        }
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
            bytes: d.bytes,
            texture,
            size: vec2(d.orig_size[0] as f32, d.orig_size[1] as f32),
        })
    }

    fn handle_msg(&mut self, ctx: &egui::Context, msg: LoadMsg) {
        if !matches!(msg, LoadMsg::PdfThumb { .. } | LoadMsg::Exported(_)) {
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
            LoadMsg::Scene {
                location,
                scene,
                images,
            } => self.apply_scene(ctx, location, scene, images),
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
        let gap = 10.0;
        let cols = match layout {
            Layout::Row => assets.len(),
            Layout::Grid => (assets.len() as f32).sqrt().ceil() as usize,
        }
        .max(1);
        let rows: Vec<&[Arc<ImageAsset>]> = assets.chunks(cols).collect();
        let row_w = |r: &[Arc<ImageAsset>]| {
            r.iter().map(|a| a.size.x).sum::<f32>() + gap * (r.len() - 1) as f32
        };
        let row_h = |r: &[Arc<ImageAsset>]| r.iter().map(|a| a.size.y).fold(0.0, f32::max);
        let total_w = rows.iter().map(|r| row_w(r)).fold(0.0, f32::max);
        let total_h = rows.iter().map(|r| row_h(r)).sum::<f32>() + gap * (rows.len() - 1) as f32;
        let mut y = at.y - total_h * 0.5;
        let mut new_items = Vec::new();
        for r in &rows {
            let h = row_h(r);
            let mut x = at.x - total_w * 0.5;
            for asset in r.iter() {
                let size = asset.size;
                let center = pos2(x + size.x * 0.5, y + h * 0.5);
                new_items.push((asset.clone(), center, size));
                x += size.x + gap;
            }
            y += h + gap;
        }
        let group = self.groups.iter().rfind(|g| g.rect.contains(at)).map(|g| g.id);
        for (asset, center, size) in new_items {
            let id = self.alloc_id();
            let mut it = Item::new(id, Content::Image(asset), center, size);
            it.selected = true;
            it.group = group;
            self.items.push(it);
        }
        self.tidy_groups();
    }

    // ----------------------------------------------------------------- scenes

    fn clear_scene(&mut self) {
        self.cropping = None;
        self.title_edit = None;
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
        let offset = self.pan - self.canvas_rect.center().to_vec2();
        let mut scene = SceneFile::new(
            self.background.to_array(),
            self.grid,
            self.grid_size,
            ([offset.x, offset.y], self.zoom),
        );
        let mut image_index: HashMap<*const ImageAsset, usize> = HashMap::new();
        let mut item_index: HashMap<u64, usize> = HashMap::new();
        let group_index: HashMap<u64, usize> =
            self.groups.iter().enumerate().map(|(i, g)| (g.id, i)).collect();
        scene.groups = self
            .groups
            .iter()
            .map(|g| SavedGroup {
                rect: [g.rect.min.x, g.rect.min.y, g.rect.max.x, g.rect.max.y],
                pad: g.pad,
            })
            .collect();
        for it in &self.items {
            let kind = match &it.content {
                Content::Image(a) => {
                    let idx = *image_index
                        .entry(Arc::as_ptr(a))
                        .or_insert_with(|| scene.add_image(&a.bytes));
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
            };
            item_index.insert(it.id, scene.items.len());
            scene.items.push(SavedItem {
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

    fn apply_scene(
        &mut self,
        ctx: &egui::Context,
        location: Location,
        scene: SceneFile,
        images: Vec<Option<Decoded>>,
    ) {
        self.clear_scene();
        let assets: Vec<Option<Arc<ImageAsset>>> = images
            .into_iter()
            .map(|d| d.map(|d| self.make_asset(ctx, d)))
            .collect();
        for g in &scene.groups {
            let id = self.alloc_id();
            let [x0, y0, x1, y1] = g.rect;
            let rect = Rect::from_two_pos(pos2(x0, y0), pos2(x1, y1));
            self.groups.push(Group {
                id,
                // A broken border is rebuilt around its items.
                rect: if rect.is_finite() { rect } else { Rect::NOTHING },
                pad: if g.pad.is_finite() { g.pad.max(0.0) } else { 0.0 },
                selected: false,
            });
        }
        let mut missing = 0;
        // Items this version no longer supports (e.g. text notes from older boards).
        let mut skipped = 0;
        // New item id for each saved item index, for reconnecting links.
        let mut ids: Vec<Option<u64>> = Vec::with_capacity(scene.items.len());
        for s in scene.items {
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
            let id = self.alloc_id();
            let mut it = Item::new(id, content, center, size);
            it.scale = s.scale;
            it.rotation = s.rotation;
            it.flip_x = s.flip_x;
            it.flip_y = s.flip_y;
            it.crop = crop_rect;
            it.title = s.title;
            it.title_edge = s.title_edge % 4;
            it.tag = s.tag.map(color);
            it.group = s.group.and_then(|g| self.groups.get(g)).map(|g| g.id);
            *ids.last_mut().unwrap() = Some(id);
            self.items.push(it);
        }
        self.tidy_groups();
        let id_at = |i: usize| ids.get(i).copied().flatten();
        let items = &self.items;
        // Older boards have no pin positions: pin to the item's center.
        let spot = |id: u64, at: Option<[f32; 2]>| {
            let it = items.iter().find(|it| it.id == id)?;
            Some(match at {
                Some([x, y]) => pos2(x, y),
                None => it.world_to_content(it.center),
            })
        };
        self.links = scene
            .links
            .iter()
            .filter_map(|l| {
                let (from, to) = (id_at(l.from)?, id_at(l.to)?);
                Some(Link {
                    from,
                    to,
                    from_at: spot(from, l.from_at)?,
                    to_at: spot(to, l.to_at)?,
                    color: color(l.color),
                    arrow: l.arrow,
                    selected: false,
                })
            })
            .collect();
        let sets: Vec<ExportSet> = scene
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
        if !sets.is_empty() {
            self.export_set = scene.export_set.min(sets.len() - 1);
            self.export_sets = sets;
        }
        self.background = color(scene.background);
        self.grid = scene.grid;
        self.grid_size = scene.grid_size.unwrap_or(DEFAULT_GRID).clamp(1.0, 2000.0);
        match scene.view {
            Some((offset, zoom)) => {
                self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
                self.pan = self.canvas_rect.center().to_vec2() + vec2(offset[0], offset[1]);
            }
            None => self.fit(),
        }
        let mut msg = format!("Opened {}", location.file_name());
        if missing > 0 {
            msg += &format!(" · {missing} image(s) could not be decoded");
        }
        if skipped > 0 {
            msg += &format!(" · {skipped} unsupported item(s) skipped (e.g. text notes)");
        }
        self.set_status(ctx, msg);
        self.location = Some(location);
        self.dirty = false;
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
        if let Some(paths) = rfd::FileDialog::new()
            .add_filter(
                "Images & PDFs",
                &["png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "ico", "tga", "pdf"],
            )
            .pick_files()
        {
            let at = self.s2w(self.canvas_rect.center());
            self.start_file_load(ctx, paths, at);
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
            Some(Pending::New) => self.clear_scene(),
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
        self.links.extend(copied);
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

    /// Title the single selected image (T / F2 / menu).
    fn title_selected(&mut self, ctx: &egui::Context) {
        match self.single_selected_image() {
            Some(i) => self.start_title_edit(i),
            None => self.set_status(ctx, "Select a single image to give it a title"),
        }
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
        self.links.push(Link {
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
            self.dirty = true;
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
            self.set_status(ctx, "Nothing to paste: the clipboard has no image or image file");
        }
    }

    /// The first selected image, cropped, as RGBA pixels.
    fn selected_image_pixels(&self) -> Option<Result<image::RgbaImage, String>> {
        let it = self
            .selected()
            .find(|i| matches!(i.content, Content::Image(_)))?;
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

    /// Copies the first selected image (cropped) to the system clipboard.
    #[cfg(not(target_arch = "wasm32"))]
    fn copy(&mut self, ctx: &egui::Context) -> bool {
        let Some(pixels) = self.selected_image_pixels() else {
            return false;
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
                    self.drag = Drag::Pin { link, to_end, at: w };
                } else if let Some(i) = self.hit_item(w) {
                    self.drag = Drag::Link {
                        from: self.items[i].id,
                        from_at: self.pin_spot(i, w),
                        at: w,
                    };
                }
            }
            Tool::Select => {
                let handle = self.hit_handle(origin, mods);
                let pin = self.hit_pin(origin);
                if let (None, Some((link, to_end))) = (handle, pin) {
                    self.drag = Drag::Pin { link, to_end, at: w };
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
            Drag::None | Drag::Crop { .. } | Drag::RegionEdit { .. } => {}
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
            Drag::Pin { link, to_end, at } => {
                let Some(l) = self.links.get(link) else {
                    return;
                };
                let other = if to_end { l.from } else { l.to };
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
            Tool::Eraser => {
                self.push_undo();
                if !self.erase_at(w, self.eraser_radius / self.zoom) {
                    self.undo.pop();
                }
            }
        }
    }

    fn double_click(&mut self, w: Pos2) {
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

        // Zoom towards the cursor.
        if resp.hovered() {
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
            if resp.double_clicked() && self.tool == Tool::Select {
                self.double_click(w);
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
        resp.context_menu(|ui| self.context_menu(ui, &ctx));

        // Cursor.
        if resp.hovered() {
            let on_pin = self.tool != Tool::Pen
                && self.tool != Tool::Eraser
                && hover.is_some_and(|p| self.hit_pin(p).is_some());
            let icon = if matches!(self.drag, Drag::Pan { .. } | Drag::Pin { .. }) {
                CursorIcon::Grabbing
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
        // Font sizes are stepped so zooming doesn't fill the font atlas with every size.
        let size = bar.height * 0.6 * self.zoom;
        let size = (2f32.powf((size.log2() * 6.0).round() / 6.0)).min(96.0);
        if size < 5.0 {
            return;
        }
        let lum = tag.r() as u32 * 3 + tag.g() as u32 * 6 + tag.b() as u32;
        let ink = if lum > 1500 { Color32::BLACK } else { Color32::WHITE };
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
            Drag::Pin { link, to_end, at } => Some((link, to_end, at)),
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
        let mut mesh = Mesh::with_texture(asset.texture.id());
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
        if ui.button("Import images / PDF…\tCtrl+I").clicked() {
            ui.close();
            self.import_dialog(ctx);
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
                    self.single_selected_image().is_some(),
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
                    self.dirty = true;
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
            ("Title an image", "T or F2, or double-click its title bar"),
            ("Label colour", "Click the colour square on a title bar (or right-click → Label colour)"),
            ("Link items", "L, then drag from a spot on one item to a spot on another"),
            ("Move a pin", "Drag a link's pin to another spot, or onto another item · Del removes a selected link"),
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
        let asset = Arc::new(ImageAsset { bytes: Arc::new(vec![]), texture, size: vec2(900.0, 700.0) });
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
        app.apply_scene(&ctx, Location::File("a.rifref".into()), scene, Vec::new());
        assert_eq!(app.groups.len(), 1);
        assert!(near(app.groups[0].rect, r) && app.groups[0].pad == GROUP_PAD_PX);
        let id = Some(app.groups[0].id);
        assert!(app.items[0].group == id && app.items[1].group == id && app.items[2].group.is_none());
    }
}
