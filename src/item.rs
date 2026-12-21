use std::sync::Arc;

use eframe::egui::{pos2, vec2, Color32, Pos2, Rect, TextureHandle, Vec2};

/// Uncropped image, in normalized texture coordinates.
pub const FULL_CROP: Rect = Rect {
    min: Pos2 { x: 0.0, y: 0.0 },
    max: Pos2 { x: 1.0, y: 1.0 },
};

/// A decoded image living on the GPU, plus its original encoded bytes for saving / copying.
pub struct ImageAsset {
    pub bytes: Arc<Vec<u8>>,
    pub texture: TextureHandle,
    /// Original pixel size (the texture may be downscaled).
    pub size: Vec2,
    /// Hash of `bytes`, to recognise the same picture in another copy of the board.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    pub hash: u64,
    /// The original file name (`photo.jpg`), for saving it back out; empty if unknown.
    pub name: String,
    /// Length of the encoded picture (also known before `bytes` arrive).
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    pub len: usize,
    /// A placeholder while the picture loads (web build): `texture` is plain grey, and
    /// `bytes` is empty if the picture is to be fetched from the server. Swapped for the real picture when it's decoded.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    pub pending: bool,
}

/// A content hash of some bytes (stable within one run of the app).
/// The size a picture's placeholder gets when the board doesn't say (older boards).
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub const GUESSED_PICTURE_SIZE: Vec2 = Vec2::new(800.0, 600.0);

pub fn bytes_hash(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

#[derive(Clone)]
pub struct StrokeData {
    /// Points in local unscaled coordinates, relative to the item center.
    pub points: Arc<Vec<Pos2>>,
    pub color: Color32,
    pub width: f32,
}

/// A text note: a coloured card with wrapped text.
#[derive(Clone)]
/// An arbitrary file attached to the board, stored with it byte for byte.
pub struct FileAsset {
    /// The original file name, e.g. `report.docx`.
    pub name: String,
    pub bytes: Arc<Vec<u8>>,
}

impl FileAsset {
    /// The upper-cased extension, e.g. `DOCX`; empty when there is none.
    pub fn extension(&self) -> String {
        match self.name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 5 => ext.to_uppercase(),
            _ => String::new(),
        }
    }
}

/// Local size of a new note and of a file card, in board pixels.
pub const NOTE_SIZE: Vec2 = vec2(260.0, 180.0);
pub const FILE_CARD_SIZE: Vec2 = vec2(300.0, 84.0);
/// Text size and margin on notes, in local board pixels.
pub const NOTE_FONT: f32 = 16.0;
pub const NOTE_PAD: f32 = 14.0;

/// A human-readable byte count: `512 B`, `14.2 KB`, `3.1 MB`.
pub fn format_bytes(n: usize) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64 / 1024.0;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if v < 10.0 {
        format!("{v:.1} {}", UNITS[u])
    } else {
        format!("{v:.0} {}", UNITS[u])
    }
}

/// Black or white, whichever reads better on `bg`.
pub fn ink_on(bg: Color32) -> Color32 {
    let lum = bg.r() as u32 * 3 + bg.g() as u32 * 6 + bg.b() as u32;
    if lum > 1500 {
        Color32::BLACK
    } else {
        Color32::WHITE
    }
}

/// A 3D model: the original file (kept for saving and opening), its mesh and the camera.
/// The board shows a rendered picture of it (see `App::model_renders`).
#[derive(Clone)]
pub struct ModelData {
    pub file: Arc<FileAsset>,
    pub mesh: Arc<crate::model::Mesh>,
    pub view: crate::model::View,
}

/// Text on the board, with light formatting (see `crate::rich`), optionally on a coloured
/// background (what used to be a separate "note").
#[derive(Clone)]
pub struct TextData {
    /// The text with its markup, as typed.
    pub text: String,
    /// Font size in local board pixels.
    pub size: f32,
    pub color: Color32,
    /// A coloured box behind the text.
    pub bg: Option<Color32>,
    /// Lines wrap at this width (local board pixels); otherwise only at line breaks.
    pub wrap: Option<f32>,
}

impl TextData {
    pub fn new(text: String, size: f32, color: Color32) -> Self {
        Self { text, size, color, bg: None, wrap: None }
    }

    /// Room around the text inside its box, in local board pixels.
    pub fn pad(&self) -> f32 {
        if self.bg.is_some() {
            TEXT_BG_PAD
        } else {
            TEXT_PAD
        }
    }
}

/// Room around free text inside its box, in local board pixels.
pub const TEXT_PAD: f32 = 4.0;
/// The same, for text on a background.
pub const TEXT_BG_PAD: f32 = 14.0;

/// Local size of a new 3D model card, in board pixels.
pub const MODEL_SIZE: Vec2 = vec2(400.0, 400.0);

#[derive(Clone)]
pub enum Content {
    Image(Arc<ImageAsset>),
    Stroke(StrokeData),
    File(Arc<FileAsset>),
    Model(ModelData),
    Text(TextData),
}

#[derive(Clone)]
pub struct Item {
    pub id: u64,
    pub content: Content,
    pub center: Pos2,
    /// Local, unscaled size.
    pub size: Vec2,
    pub scale: f32,
    pub rotation: f32,
    pub flip_x: bool,
    pub flip_y: bool,
    pub selected: bool,
    /// Visible part of an image, in normalized texture coordinates. Unused by other content.
    pub crop: Rect,
    /// Caption shown in a bar above the item; empty means no bar.
    pub title: String,
    /// Label colour of the title bar and card border (investigation-board style grouping).
    pub tag: Option<Color32>,
    /// Which edge of the item the title bar is attached to, in local coordinates (see
    /// `EDGE_NORMALS`). Chosen when the title is first set: the edge that was on top then.
    pub title_edge: u8,
    /// The group this item belongs to (a `Group::id`), if any.
    pub group: Option<u64>,
}

/// A set of items that share a border on the board. Members point to it with `Item::group`.
#[derive(Clone, Debug)]
pub struct Group {
    pub id: u64,
    /// The border (world). It grows to stay around its members but never shrinks on its own.
    pub rect: Rect,
    /// Room kept between the members and the border, in board pixels.
    pub pad: f32,
    /// Picked by its border: the group moves as a whole.
    pub selected: bool,
}

impl Group {
    /// Grow the border to fit content with bounds `content`.
    pub fn grow(&mut self, content: Rect) {
        self.rect = self.rect.union(content.expand(self.pad));
    }

    /// Whether `w` is on the border, give or take `tol` (world units).
    pub fn hit_border(&self, w: Pos2, tol: f32) -> bool {
        self.rect.expand(tol).contains(w) && !self.rect.shrink(tol).contains(w)
    }
}

/// Outward normals of the local edges: top, right, bottom, left.
const EDGE_NORMALS: [Vec2; 4] = [vec2(0.0, -1.0), vec2(1.0, 0.0), vec2(0.0, 1.0), vec2(-1.0, 0.0)];

/// A title bar in world space. `origin` is the outer corner where the text starts; the text runs
/// along `along` and its "up" is `up`, which points away from the item.
#[derive(Clone, Copy, Debug)]
pub struct TitleBar {
    pub origin: Pos2,
    pub along: Vec2,
    pub up: Vec2,
    pub length: f32,
    pub height: f32,
}

impl TitleBar {
    /// Outer edge first (where the text starts, where it ends), then the inner edge.
    pub fn corners(&self) -> [Pos2; 4] {
        let end = self.along * self.length;
        let inner = -self.up * self.height;
        [self.origin, self.origin + end, self.origin + end + inner, self.origin + inner]
    }

    /// The colour square at the end of the bar: center and half side. `None` when the bar is
    /// too short to fit it next to some text.
    pub fn swatch(&self) -> Option<(Pos2, f32)> {
        (self.length >= self.height * 3.0).then(|| {
            let c = self.origin + self.along * (self.length - self.height * 0.5)
                - self.up * (self.height * 0.5);
            (c, self.height * 0.3)
        })
    }

    pub fn hit_swatch(&self, w: Pos2) -> bool {
        self.swatch().is_some_and(|(c, q)| {
            let r = w - c;
            // A little extra margin: the square is small.
            let q = q * 1.4;
            r.dot(self.along).abs() <= q && r.dot(self.up).abs() <= q
        })
    }

    /// Room the text may use, leaving space for the colour square.
    pub fn text_length(&self, pad: f32) -> f32 {
        let swatch = if self.swatch().is_some() { self.height } else { 0.0 };
        self.length - pad * 2.0 - swatch
    }

    pub fn contains(&self, w: Pos2) -> bool {
        let r = w - self.origin;
        let (a, u) = (r.dot(self.along), r.dot(self.up));
        (0.0..=self.length).contains(&a) && (-self.height..=0.0).contains(&u)
    }
}

/// A connection between two items (by id): a line between two pins stuck to the items.
#[derive(Clone)]
pub struct Link {
    /// Stable across saves, so people editing the same board can merge their changes.
    pub id: u64,
    pub from: u64,
    pub to: u64,
    /// Pin positions in each item's content coordinates (see `Item::world_to_content`).
    pub from_at: Pos2,
    pub to_at: Pos2,
    pub color: Color32,
    /// Draw an arrowhead at the `to` end.
    pub arrow: bool,
    pub selected: bool,
}

/// Title bar height relative to the card size (sqrt of its area), and its minimum in board pixels.
const TITLE_FRAC: f32 = 0.08;
const MIN_TITLE: f32 = 16.0;

pub fn rotate(v: Vec2, angle: f32) -> Vec2 {
    let (s, c) = angle.sin_cos();
    vec2(v.x * c - v.y * s, v.x * s + v.y * c)
}

impl Item {
    pub fn new(id: u64, content: Content, center: Pos2, size: Vec2) -> Self {
        Self {
            id,
            content,
            center,
            size,
            scale: 1.0,
            rotation: 0.0,
            flip_x: false,
            flip_y: false,
            selected: false,
            crop: FULL_CROP,
            title: String::new(),
            tag: None,
            title_edge: 0,
            group: None,
        }
    }

    /// World direction of a local direction (applies flips and rotation, not scale).
    fn local_dir_to_world(&self, d: Vec2) -> Vec2 {
        let d = vec2(
            if self.flip_x { -d.x } else { d.x },
            if self.flip_y { -d.y } else { d.y },
        );
        rotate(d, self.rotation)
    }

    /// The local edge that currently faces up on the board.
    pub fn upward_edge(&self) -> u8 {
        (0..4u8)
            .max_by(|&a, &b| {
                let up = |e: u8| -self.local_dir_to_world(EDGE_NORMALS[e as usize]).y;
                up(a).total_cmp(&up(b))
            })
            .unwrap()
    }

    /// The title bar on local edge `edge`, whether or not the item has a title.
    pub fn title_bar_on(&self, edge: u8) -> TitleBar {
        let n_local = EDGE_NORMALS[edge as usize % 4];
        let h = self.half();
        let (depth, length) = if n_local.x == 0.0 { (h.y, h.x * 2.0) } else { (h.x, h.y * 2.0) };
        let height = self.title_bar_height();
        let up = self.local_dir_to_world(n_local);
        // Text reads left to right when `up` points up the screen, and is never mirrored.
        let along = vec2(-up.y, up.x);
        TitleBar {
            origin: self.center + up * (depth + height) - along * (length * 0.5),
            along,
            up,
            length,
            height,
        }
    }

    /// The title bar, if the item has a title.
    pub fn title_bar(&self) -> Option<TitleBar> {
        (!self.title.is_empty()).then(|| self.title_bar_on(self.title_edge))
    }

    /// Height (world units) the title bar has, or would have once a title is set.
    pub fn title_bar_height(&self) -> f32 {
        let s = self.size * self.scale;
        ((s.x * s.y).abs().sqrt() * TITLE_FRAC).max(MIN_TITLE)
    }

    /// Whether `w` lies on the title bar.
    pub fn hit_title(&self, w: Pos2) -> bool {
        self.title_bar().is_some_and(|b| b.contains(w))
    }

    /// A world point in content coordinates: source pixels for images (so it stays on the same
    /// spot of the picture through cropping), local unscaled coordinates for everything else.
    pub fn world_to_content(&self, w: Pos2) -> Pos2 {
        match &self.content {
            Content::Image(a) => self.world_to_px(a.size, w),
            _ => self.world_to_local(w).to_pos2(),
        }
    }

    pub fn content_to_world(&self, p: Pos2) -> Pos2 {
        match &self.content {
            Content::Image(a) => self.px_to_world(a.size, p),
            _ => self.local_to_world(p.to_vec2()),
        }
    }

    /// The nearest content point that is visible (inside the crop / the stroke's box).
    pub fn clamp_content(&self, p: Pos2) -> Pos2 {
        match &self.content {
            Content::Image(a) => self.crop_px(a.size).clamp(p),
            _ => Rect::from_center_size(Pos2::ZERO, self.size).clamp(p),
        }
    }

    /// Where a pin at content point `p` sits on the board; kept on the visible part of the item.
    pub fn pin_world(&self, p: Pos2) -> Pos2 {
        self.content_to_world(self.clamp_content(p))
    }

    /// Whether at least half of the item lies inside `r`: of a stroke's line, or of an image's
    /// bounds. So a loop drawn around `r` isn't inside it, however centered.
    pub fn mostly_inside(&self, r: Rect) -> bool {
        let b = self.world_aabb();
        if !b.intersects(r) {
            return false;
        }
        let Content::Stroke(s) = &self.content else {
            return b.intersect(r).area() >= b.area() * 0.5;
        };
        let pts: Vec<Pos2> = s.points.iter().map(|p| self.local_to_world(p.to_vec2())).collect();
        let (mut total, mut inside) = (0.0, 0.0);
        for w in pts.windows(2) {
            let len = w[0].distance(w[1]);
            total += len;
            inside += len * clipped_fraction(w[0], w[1], r);
        }
        if total > 0.0 {
            inside >= total * 0.5
        } else {
            r.contains(b.center())
        }
    }

    pub fn is_stroke(&self) -> bool {
        matches!(self.content, Content::Stroke(_))
    }

    pub fn is_model(&self) -> bool {
        matches!(self.content, Content::Model(_))
    }

    pub fn is_text(&self) -> bool {
        matches!(self.content, Content::Text(_))
    }

    /// Visible part of an image of source size `full`, in source pixels.
    pub fn crop_px(&self, full: Vec2) -> Rect {
        Rect::from_min_max(
            pos2(self.crop.min.x * full.x, self.crop.min.y * full.y),
            pos2(self.crop.max.x * full.x, self.crop.max.y * full.y),
        )
    }

    /// Source pixel -> world position.
    pub fn px_to_world(&self, full: Vec2, px: Pos2) -> Pos2 {
        self.local_to_world(px - self.crop_px(full).center())
    }

    /// World position -> source pixel.
    pub fn world_to_px(&self, full: Vec2, w: Pos2) -> Pos2 {
        self.crop_px(full).center() + self.world_to_local(w)
    }

    /// Show region `px` (source pixels) of the image, starting from the state in `from`.
    /// With `pin_content` the picture stays put on the board and the frame changes (dragging crop
    /// edges); otherwise the frame stays put and the picture slides inside it.
    pub fn set_crop_px(&mut self, from: &Item, full: Vec2, px: Rect, pin_content: bool) {
        let old = from.crop_px(full);
        self.center = if pin_content {
            from.local_to_world(px.center() - old.center())
        } else {
            from.center
        };
        self.size = px.size();
        self.crop = Rect::from_min_max(
            pos2(px.min.x / full.x, px.min.y / full.y),
            pos2(px.max.x / full.x, px.max.y / full.y),
        );
    }

    /// Half extents in world units.
    pub fn half(&self) -> Vec2 {
        self.size * self.scale * 0.5
    }

    /// Local unscaled offset (relative to center) -> world position. Applies flip, scale, rotation.
    pub fn local_to_world(&self, p: Vec2) -> Pos2 {
        let p = vec2(
            if self.flip_x { -p.x } else { p.x },
            if self.flip_y { -p.y } else { p.y },
        ) * self.scale;
        self.center + rotate(p, self.rotation)
    }

    /// World position -> local unscaled offset relative to center.
    pub fn world_to_local(&self, w: Pos2) -> Vec2 {
        let p = rotate(w - self.center, -self.rotation) / self.scale;
        vec2(
            if self.flip_x { -p.x } else { p.x },
            if self.flip_y { -p.y } else { p.y },
        )
    }

    /// World-space corners of the oriented bounding box (TL, TR, BR, BL), ignoring flips.
    pub fn corners(&self) -> [Pos2; 4] {
        let h = self.half();
        [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
            .map(|(sx, sy)| self.center + rotate(vec2(sx * h.x, sy * h.y), self.rotation))
    }

    /// Bounds including the title bar.
    pub fn world_aabb(&self) -> Rect {
        let r = Rect::from_points(&self.corners());
        match self.title_bar() {
            Some(b) => r.union(Rect::from_points(&b.corners())),
            None => r,
        }
    }

    /// Hit test in world space. `tol` is a world-space tolerance used for thin strokes.
    pub fn hit(&self, w: Pos2, tol: f32) -> bool {
        if self.hit_title(w) {
            return true;
        }
        let l = self.world_to_local(w);
        let h = self.size * 0.5;
        match &self.content {
            Content::Stroke(s) => {
                let tol_local = tol / self.scale;
                if l.x.abs() > h.x + tol_local || l.y.abs() > h.y + tol_local {
                    return false;
                }
                let r = s.width * 0.5 + tol_local;
                polyline_distance(&s.points, l.to_pos2()) <= r
            }
            _ => l.x.abs() <= h.x && l.y.abs() <= h.y,
        }
    }
}

/// How much of the segment `a`-`b` lies inside `r`, 0..=1.
fn clipped_fraction(a: Pos2, b: Pos2, r: Rect) -> f32 {
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for (p, d, lo, hi) in [(a.x, b.x - a.x, r.min.x, r.max.x), (a.y, b.y - a.y, r.min.y, r.max.y)] {
        if d == 0.0 {
            if p < lo || p > hi {
                return 0.0;
            }
        } else {
            let (u, v) = ((lo - p) / d, (hi - p) / d);
            t0 = t0.max(u.min(v));
            t1 = t1.min(u.max(v));
        }
    }
    (t1 - t0).max(0.0)
}

pub fn segment_distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 <= f32::EPSILON {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

pub fn polyline_distance(points: &[Pos2], p: Pos2) -> f32 {
    match points {
        [] => f32::INFINITY,
        [a] => p.distance(*a),
        _ => points
            .windows(2)
            .map(|w| segment_distance(p, w[0], w[1]))
            .fold(f32::INFINITY, f32::min),
    }
}

/// Build a stroke item from world-space points. Returns `(center, size, local_points)`.
pub fn stroke_geometry(world_points: &[Pos2], width: f32) -> (Pos2, Vec2, Vec<Pos2>) {
    let bbox = Rect::from_points(world_points).expand(width * 0.5);
    let center = bbox.center();
    let local = world_points
        .iter()
        .map(|p| pos2(p.x - center.x, p.y - center.y))
        .collect();
    (center, bbox.size(), local)
}

/// An oriented rectangle used for the selection frame.
#[derive(Clone, Copy)]
pub struct Frame {
    pub center: Pos2,
    pub half: Vec2,
    pub rotation: f32,
}

impl Frame {
    pub fn corners(&self) -> [Pos2; 4] {
        [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(sx, sy)| {
            self.center + rotate(vec2(sx * self.half.x, sy * self.half.y), self.rotation)
        })
    }

    pub fn contains(&self, w: Pos2) -> bool {
        let l = rotate(w - self.center, -self.rotation);
        l.x.abs() <= self.half.x && l.y.abs() <= self.half.y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image_item() -> Item {
        let mut it = Item::new(1, Content::Stroke(StrokeData {
            points: Arc::new(vec![]),
            color: Color32::WHITE,
            width: 1.0,
        }), pos2(100.0, 50.0), vec2(400.0, 200.0));
        it.scale = 2.0;
        it.rotation = 0.7;
        it.flip_x = true;
        it
    }

    #[test]
    fn cropping_keeps_content_in_place() {
        let full = vec2(400.0, 200.0);
        let orig = image_item();
        // A source pixel's world position must not change when the crop edges move.
        let probe = pos2(250.0, 120.0);
        let before = orig.px_to_world(full, probe);
        let mut it = orig.clone();
        it.set_crop_px(&orig, full, Rect::from_min_max(pos2(200.0, 100.0), pos2(380.0, 190.0)), true);
        assert_eq!(it.size, vec2(180.0, 90.0));
        assert!(it.px_to_world(full, probe).distance(before) < 1e-3);
        assert!(it.world_to_px(full, before).distance(probe) < 1e-3);
        // Uncropping again restores the original geometry.
        let cropped = it.clone();
        it.set_crop_px(&cropped, full, Rect::from_min_size(Pos2::ZERO, full), true);
        assert!(it.center.distance(orig.center) < 1e-3);
        assert_eq!(it.crop, FULL_CROP);
    }

    #[test]
    fn group_border_grows_and_is_hit_only_near_its_edge() {
        let mut g = Group { id: 1, rect: Rect::NOTHING, pad: 10.0, selected: false };
        g.grow(Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 50.0)));
        assert_eq!(g.rect, Rect::from_min_max(pos2(-10.0, -10.0), pos2(110.0, 60.0)));
        let before = g.rect;
        g.grow(Rect::from_min_max(pos2(40.0, 20.0), pos2(60.0, 30.0)));
        assert_eq!(g.rect, before);
        assert!(g.hit_border(pos2(112.0, 30.0), 5.0) && g.hit_border(pos2(50.0, -7.0), 5.0));
        assert!(!g.hit_border(pos2(50.0, 25.0), 5.0) && !g.hit_border(pos2(120.0, 30.0), 5.0));
    }

    #[test]
    fn strokes_are_inside_by_length() {
        let r = Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 100.0));
        let inside = |pts: &[Pos2]| {
            let (center, size, local) = stroke_geometry(pts, 2.0);
            let s = StrokeData { points: Arc::new(local), color: Color32::WHITE, width: 2.0 };
            Item::new(1, Content::Stroke(s), center, size).mostly_inside(r)
        };
        assert!(inside(&[pos2(50.0, 50.0)]) && !inside(&[pos2(150.0, 50.0)]));
        assert!(inside(&[pos2(20.0, 50.0), pos2(150.0, 50.0)]));
        assert!(!inside(&[pos2(80.0, 50.0), pos2(150.0, 50.0)]));
        // A box around the whole area is centered on it but not inside.
        let (a, b) = (-10.0, 110.0);
        assert!(!inside(&[pos2(a, a), pos2(b, a), pos2(b, b), pos2(a, b), pos2(a, a)]));
    }

    #[test]
    fn title_bar_extends_hit_area_and_bounds() {
        let mut it = Item::new(1, image_item().content, pos2(0.0, 0.0), vec2(200.0, 100.0));
        let above = pos2(0.0, -55.0);
        assert!(!it.hit(above, 0.0));
        let plain = it.world_aabb();
        it.title = "Suspect".into();
        let tb = it.title_bar_height();
        assert!(tb >= MIN_TITLE);
        assert!(it.hit_title(above) && it.hit(above, 0.0));
        assert!(!it.hit_title(pos2(0.0, 0.0)));
        assert!((it.world_aabb().min.y - (plain.min.y - tb)).abs() < 1e-3);
        assert!(it.world_aabb().max.distance(plain.max) < 1e-3);
    }

    #[test]
    fn title_goes_on_the_edge_that_was_on_top_and_stays_there() {
        let mut it = Item::new(1, image_item().content, pos2(0.0, 0.0), vec2(200.0, 100.0));
        let quarter = std::f32::consts::FRAC_PI_2;
        // Rotated a quarter turn clockwise, the local left edge faces up.
        it.rotation = quarter;
        it.title_edge = it.upward_edge();
        assert_eq!(it.title_edge, 3);
        it.title = "x".into();
        let bar = it.title_bar().unwrap();
        // Upright, readable text along the top of the rotated image (now 100 wide, 200 tall).
        assert!((bar.up - vec2(0.0, -1.0)).length() < 1e-5);
        assert!((bar.along - vec2(1.0, 0.0)).length() < 1e-5);
        assert!(bar.origin.distance(pos2(-50.0, -100.0 - bar.height)) < 1e-3);
        assert!((bar.length - 100.0).abs() < 1e-3);
        // Rotating back carries the bar to the image's left side, reading bottom to top.
        it.rotation = 0.0;
        let bar = it.title_bar().unwrap();
        assert!((bar.up - vec2(-1.0, 0.0)).length() < 1e-5);
        assert!((bar.along - vec2(0.0, -1.0)).length() < 1e-5);
        // A horizontal flip moves it to the right side, with the text still not mirrored.
        it.flip_x = true;
        let bar = it.title_bar().unwrap();
        assert!((bar.up - vec2(1.0, 0.0)).length() < 1e-5);
        assert!((bar.along - vec2(0.0, 1.0)).length() < 1e-5);
        assert!(it.hit_title(pos2(100.0 + bar.height * 0.5, 0.0)));
        // The colour square sits at the end of the bar, here its bottom.
        let (c, _) = bar.swatch().unwrap();
        assert!(c.distance(pos2(100.0 + bar.height * 0.5, 50.0 - bar.height * 0.5)) < 1e-3);
        assert!(bar.hit_swatch(c) && !bar.hit_swatch(pos2(100.0 + bar.height * 0.5, 0.0)));
    }

    #[test]
    fn pins_stay_on_the_same_spot_of_the_picture() {
        let ctx = eframe::egui::Context::default();
        let texture = ctx.load_texture(
            "t",
            eframe::egui::ColorImage::filled([4, 2], Color32::WHITE),
            Default::default(),
        );
        let full = vec2(400.0, 200.0);
        let asset = Arc::new(ImageAsset { bytes: Arc::new(vec![]), texture, size: full, hash: 0, len: 0, pending: false, name: String::new() });
        let mut it = Item::new(1, Content::Image(asset), pos2(100.0, 50.0), full);
        it.scale = 0.5;
        it.rotation = 0.4;
        it.flip_y = true;
        let spot = pos2(300.0, 40.0); // source pixel
        let w = it.content_to_world(spot);
        assert!(it.world_to_content(w).distance(spot) < 1e-3);
        // Cropping (edges pinned to the board) leaves the pin on the same world spot.
        let orig = it.clone();
        it.set_crop_px(&orig, full, Rect::from_min_max(pos2(200.0, 0.0), pos2(400.0, 100.0)), true);
        assert!(it.pin_world(spot).distance(w) < 1e-3);
        // A pin on a cropped-away part is shown on the nearest visible edge.
        assert!((it.clamp_content(pos2(50.0, 40.0)) - pos2(200.0, 40.0)).length() < 1e-3);
    }

    #[test]
    fn sliding_keeps_frame_in_place() {
        let full = vec2(400.0, 200.0);
        let mut orig = image_item();
        orig.set_crop_px(&orig.clone(), full, Rect::from_min_max(pos2(0.0, 0.0), pos2(200.0, 100.0)), true);
        let mut it = orig.clone();
        it.set_crop_px(&orig, full, Rect::from_min_max(pos2(100.0, 50.0), pos2(300.0, 150.0)), false);
        assert_eq!(it.center, orig.center);
        assert_eq!(it.size, orig.size);
    }
}

// ------------------------------------------------------------------ merging

/// The parts of an item that merge independently when two people edit the same board: one
/// person can move a card while another retitles it.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// Position, scale, rotation and flips.
    Placement,
    /// What it shows, with its local size and crop (they change together).
    Content,
    /// Title, title edge and label colour.
    Label,
    /// The group it belongs to.
    Group,
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub const PARTS: [Part; 4] = [Part::Placement, Part::Content, Part::Label, Part::Group];

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn same_content(a: &Content, b: &Content) -> bool {
    match (a, b) {
        (Content::Image(x), Content::Image(y)) => Arc::ptr_eq(x, y) || x.hash == y.hash,
        (Content::Stroke(x), Content::Stroke(y)) => {
            (Arc::ptr_eq(&x.points, &y.points) || x.points == y.points) && x.color == y.color && x.width == y.width
        }
        (Content::Text(x), Content::Text(y)) => {
            x.text == y.text && x.size == y.size && x.color == y.color && x.bg == y.bg && x.wrap == y.wrap
        }
        (Content::File(x), Content::File(y)) => {
            Arc::ptr_eq(x, y) || (x.name == y.name && (Arc::ptr_eq(&x.bytes, &y.bytes) || x.bytes == y.bytes))
        }
        (Content::Model(x), Content::Model(y)) => {
            x.view == y.view
                && (Arc::ptr_eq(&x.file, &y.file)
                    || (x.file.name == y.file.name
                        && (Arc::ptr_eq(&x.file.bytes, &y.file.bytes) || x.file.bytes == y.file.bytes)))
        }
        _ => false,
    }
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
impl Item {
    /// Whether `part` is the same in both (selection doesn't count).
    pub fn same_part(&self, o: &Item, part: Part) -> bool {
        match part {
            Part::Placement => {
                self.center == o.center
                    && self.scale == o.scale
                    && self.rotation == o.rotation
                    && self.flip_x == o.flip_x
                    && self.flip_y == o.flip_y
            }
            Part::Content => self.size == o.size && self.crop == o.crop && same_content(&self.content, &o.content),
            Part::Label => self.title == o.title && self.title_edge == o.title_edge && self.tag == o.tag,
            Part::Group => self.group == o.group,
        }
    }

    /// Whether everything that is saved is the same.
    pub fn same_saved(&self, o: &Item) -> bool {
        PARTS.iter().all(|&p| self.same_part(o, p))
    }

    pub fn copy_part(&mut self, from: &Item, part: Part) {
        match part {
            Part::Placement => {
                self.center = from.center;
                self.scale = from.scale;
                self.rotation = from.rotation;
                self.flip_x = from.flip_x;
                self.flip_y = from.flip_y;
            }
            Part::Content => {
                self.content = from.content.clone();
                self.size = from.size;
                self.crop = from.crop;
            }
            Part::Label => {
                self.title = from.title.clone();
                self.title_edge = from.title_edge;
                self.tag = from.tag;
            }
            Part::Group => self.group = from.group,
        }
    }

    /// Three-way merge of one item, part by part: a part changed only by them is theirs,
    /// anything else stays as it is here (`self` is mine).
    pub fn merged(&self, base: &Item, theirs: &Item) -> Item {
        let mut out = self.clone();
        for p in PARTS {
            if self.same_part(base, p) {
                out.copy_part(theirs, p);
            }
        }
        out
    }
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
impl Link {
    pub fn same_saved(&self, o: &Link) -> bool {
        self.from == o.from
            && self.to == o.to
            && self.from_at == o.from_at
            && self.to_at == o.to_at
            && self.color == o.color
            && self.arrow == o.arrow
    }
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
impl Group {
    pub fn same_saved(&self, o: &Group) -> bool {
        self.rect == o.rect && self.pad == o.pad
    }
}
