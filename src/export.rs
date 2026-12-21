//! PDF export: every region of the board becomes a page. Strokes, links, card outlines and titles
//! are written as vectors (title text as glyph outlines, so any script egui can show prints);
//! images are embedded at their source resolution, optionally capped to a print resolution.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::Sender;
use std::sync::Arc;

use ab_glyph::{Font as _, FontRef, GlyphId, OutlineCurve};
#[cfg(not(target_arch = "wasm32"))]
use eframe::egui;
use eframe::egui::{vec2, Color32, FontDefinitions, FontFamily, Pos2, Rect, Vec2};
use image::{DynamicImage, ExtendedColorType, ImageFormat};
use serde::{Deserialize, Serialize};

use crate::app::{group_color, ARROW_PX, GROUP_PX, LINK_PX, PIN_PX, TAG_COLORS};
use crate::item::{Content, ImageAsset, Item, TitleBar};
use crate::loader;
#[cfg(not(target_arch = "wasm32"))]
use crate::loader::LoadMsg;

/// Points per board pixel on pages sized to their region (a board pixel is 1/96 inch).
const PT_PER_PX: f32 = 0.75;
/// Largest page side PDF readers handle reliably (200 inches).
const MAX_PAGE_PT: f32 = 14400.0;
const PT_PER_MM: f32 = 72.0 / 25.4;
const JPEG_QUALITY: u8 = 90;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Paper {
    /// The page is the region itself, at 96 board pixels per inch.
    Fit,
    A4,
    A3,
    Letter,
}

impl Paper {
    pub const ALL: [Paper; 4] = [Paper::Fit, Paper::A4, Paper::A3, Paper::Letter];

    pub fn label(self) -> &'static str {
        match self {
            Paper::Fit => "Fit to region",
            Paper::A4 => "A4",
            Paper::A3 => "A3",
            Paper::Letter => "US Letter",
        }
    }

    /// Portrait size in points.
    fn size(self) -> Option<Vec2> {
        match self {
            Paper::Fit => None,
            Paper::A4 => Some(vec2(595.28, 841.89)),
            Paper::A3 => Some(vec2(841.89, 1190.55)),
            Paper::Letter => Some(vec2(612.0, 792.0)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub paper: Paper,
    pub margin_mm: f32,
    /// Highest image resolution on the page, in dots per inch; `None` keeps every source pixel.
    pub max_dpi: Option<u32>,
    /// Fill the page with the board's background colour.
    pub background: bool,
    /// Draw the links between items, with their pins.
    pub links: bool,
    /// Draw the borders of groups.
    pub groups: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            paper: Paper::Fit,
            margin_mm: 0.0,
            max_dpi: Some(300),
            background: true,
            links: true,
            groups: true,
        }
    }
}

/// A link as drawn: both pin positions on the board.
pub struct LinkLine {
    pub a: Pos2,
    pub b: Pos2,
    pub color: Color32,
    pub arrow: bool,
}

/// What the pages show. `items` are in stacking order, as on the board.
pub struct Board {
    pub items: Vec<Item>,
    pub links: Vec<LinkLine>,
    /// Borders of the groups.
    pub groups: Vec<Rect>,
    pub background: Color32,
}

#[cfg(not(target_arch = "wasm32"))]
/// Export in the background; replies with `LoadMsg::Exported`.
pub fn spawn(
    path: PathBuf,
    board: Board,
    regions: Vec<Rect>,
    opts: Options,
    tx: Sender<LoadMsg>,
    ctx: egui::Context,
) {
    spawn_shared(path, Arc::new(board), regions, opts, tx, ctx);
}

#[cfg(not(target_arch = "wasm32"))]
/// Like [`spawn`], for several exports of the same board.
pub fn spawn_shared(
    path: PathBuf,
    board: Arc<Board>,
    regions: Vec<Rect>,
    opts: Options,
    tx: Sender<LoadMsg>,
    ctx: egui::Context,
) {
    crate::task::spawn(move || {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let pages = regions.len();
        let result = write(&path, &board, &regions, &opts)
            .map(|()| format!("Exported {pages} page{} to {name}", if pages == 1 { "" } else { "s" }))
            .map_err(|e| format!("Export failed: {e}"));
        let _ = tx.send(LoadMsg::Exported(result));
        ctx.request_repaint();
    });
}

#[cfg(not(target_arch = "wasm32"))]
pub fn write(path: &Path, board: &Board, regions: &[Rect], opts: &Options) -> Result<(), String> {
    if regions.is_empty() {
        return Err("nothing to export".into());
    }
    let pdf = render(board, regions, opts);
    // Write to a temp file first so a failed export never leaves a half-written PDF behind.
    let tmp = path.with_extension("pdf.tmp");
    std::fs::write(&tmp, pdf).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// The PDF document, one page per region.
pub fn render(board: &Board, regions: &[Rect], opts: &Options) -> Vec<u8> {
    let mut ex = Exporter {
        pdf: PdfWriter::new(),
        decoded: HashMap::new(),
        images: HashMap::new(),
        fonts: Fonts::load(),
        opts: opts.clone(),
    };
    let catalog = ex.pdf.reserve();
    let pages = ex.pdf.reserve();
    let mut kids = Vec::new();
    for &region in regions {
        let layout = PageLayout::new(region, opts);
        let mut page = Page::new(layout.scale);
        ex.draw_page(&mut page, board, region, &layout);
        let content = ex.pdf.reserve();
        ex.pdf.stream(content, "/Filter/FlateDecode", &deflate(page.ops.as_bytes()));
        let id = ex.pdf.reserve();
        let body = format!(
            "<</Type/Page/Parent {pages} 0 R/MediaBox[0 0 {} {}]/Resources {}/Contents {content} 0 R>>",
            num(layout.size.x),
            num(layout.size.y),
            page.resources(),
        );
        ex.pdf.obj(id, &body);
        kids.push(format!("{id} 0 R"));
    }
    let body = format!("<</Type/Pages/Kids[{}]/Count {}>>", kids.join(" "), kids.len());
    ex.pdf.obj(pages, &body);
    ex.pdf.obj(catalog, &format!("<</Type/Catalog/Pages {pages} 0 R>>"));
    let info = ex.pdf.reserve();
    ex.pdf.obj(info, "<</Producer(RifRef)>>");
    ex.pdf.finish(catalog, info)
}

/// Where a region lands on its page.
struct PageLayout {
    /// Page size in points.
    size: Vec2,
    /// Points per board pixel.
    scale: f32,
    /// Offset of the region's top-left corner from the page's top-left corner, in points.
    offset: Vec2,
}

impl PageLayout {
    fn new(region: Rect, opts: &Options) -> Self {
        let margin = opts.margin_mm.max(0.0) * PT_PER_MM;
        let r = region.size().max(Vec2::splat(1e-3));
        match opts.paper.size() {
            None => {
                let scale = PT_PER_PX.min((MAX_PAGE_PT - margin * 2.0).max(1.0) / r.max_elem());
                Self {
                    size: r * scale + Vec2::splat(margin * 2.0),
                    scale,
                    offset: Vec2::splat(margin),
                }
            }
            Some(paper) => {
                // Turn the paper to match the region.
                let size = if r.x > r.y { vec2(paper.y, paper.x) } else { paper };
                let room = (size - Vec2::splat(margin * 2.0)).max(Vec2::splat(1.0));
                let scale = (room.x / r.x).min(room.y / r.y);
                Self {
                    size,
                    scale,
                    offset: (size - r * scale) * 0.5,
                }
            }
        }
    }
}

struct Exporter {
    pdf: PdfWriter,
    /// Full-resolution decodes, by asset. `None` when the image could not be decoded.
    decoded: HashMap<*const ImageAsset, Option<DynamicImage>>,
    /// Image XObjects already written, by asset, source rectangle and output size.
    images: HashMap<(*const ImageAsset, [u32; 6]), usize>,
    fonts: Fonts,
    opts: Options,
}

impl Exporter {
    fn draw_page(&mut self, page: &mut Page, board: &Board, region: Rect, layout: &PageLayout) {
        if self.opts.background {
            page.fill_color(board.background);
            page.op(&[0.0, 0.0, layout.size.x, layout.size.y], "re f");
        }
        // Everything below is drawn in board coordinates: y points down, as on screen.
        let s = layout.scale;
        page.op(
            &[s, 0.0, 0.0, -s, layout.offset.x - region.min.x * s, layout.size.y - layout.offset.y + region.min.y * s],
            "cm",
        );
        page.op(&[region.min.x, region.min.y, region.width(), region.height()], "re W n");
        // Layers as on the board: group borders, images, then links, then pen strokes on top.
        let groups = if self.opts.groups { &board.groups[..] } else { &[] };
        for r in groups.iter().filter(|r| r.intersects(region)) {
            let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()];
            page.stroke_path(&corners, true, page.px(GROUP_PX), group_color(board.background), false);
        }
        let visible = |it: &&Item| it.world_aabb().intersects(region);
        for it in board.items.iter().filter(|it| !it.is_stroke()).filter(visible) {
            self.draw_image(page, it);
            self.draw_card(page, it);
        }
        let reach = page.px(PIN_PX * 2.0);
        let links = if self.opts.links { &board.links[..] } else { &[] };
        for l in links {
            if Rect::from_two_pos(l.a, l.b).expand(reach).intersects(region) {
                draw_link(page, l);
            }
        }
        for it in board.items.iter().filter(|it| it.is_stroke()).filter(visible) {
            draw_stroke(page, it);
        }
    }

    fn draw_image(&mut self, page: &mut Page, it: &Item) {
        let Content::Image(asset) = &it.content else {
            return;
        };
        let shown_pt = it.size * it.scale.abs() * page.scale;
        let Some(id) = self.image(asset, it.crop, shown_pt) else {
            return;
        };
        // The image space unit square: (0, 1) is the top-left pixel, (1, 0) the bottom-right.
        let h = it.size * 0.5;
        let tl = it.local_to_world(vec2(-h.x, -h.y));
        let tr = it.local_to_world(vec2(h.x, -h.y));
        let bl = it.local_to_world(vec2(-h.x, h.y));
        let (u, v) = (tr - tl, tl - bl);
        page.ops.push_str("q\n");
        page.op(&[u.x, u.y, v.x, v.y, bl.x, bl.y], "cm");
        let _ = writeln!(page.ops, "/Im{id} Do\nQ");
        page.images.insert(id);
    }

    /// The image XObject showing `crop` of `asset`, no sharper than the resolution cap allows
    /// at `shown_pt` (its size on the page, in points).
    fn image(&mut self, asset: &Arc<ImageAsset>, crop: Rect, shown_pt: Vec2) -> Option<usize> {
        let key = Arc::as_ptr(asset);
        let img = self
            .decoded
            .entry(key)
            .or_insert_with(|| loader::decode_dynamic(&asset.bytes).ok())
            .as_ref()?;
        let (w, h) = (img.width(), img.height());
        let x0 = ((crop.min.x * w as f32).round() as u32).min(w - 1);
        let y0 = ((crop.min.y * h as f32).round() as u32).min(h - 1);
        let cw = ((crop.width() * w as f32).round() as u32).clamp(1, w - x0);
        let ch = ((crop.height() * h as f32).round() as u32).clamp(1, h - y0);
        let (mut tw, mut th) = (cw, ch);
        if let Some(dpi) = self.opts.max_dpi {
            let want = shown_pt * dpi as f32 / 72.0;
            let f = (want.x / cw as f32).max(want.y / ch as f32);
            if f < 1.0 {
                tw = ((cw as f32 * f).ceil() as u32).max(1);
                th = ((ch as f32 * f).ceil() as u32).max(1);
            }
        }
        if let Some(&id) = self.images.get(&(key, [x0, y0, cw, ch, tw, th])) {
            return Some(id);
        }
        let mut sub = img.crop_imm(x0, y0, cw, ch);
        if (tw, th) != (cw, ch) {
            sub = sub.resize_exact(tw, th, image::imageops::FilterType::CatmullRom);
        }
        let photo = image::guess_format(&asset.bytes).is_ok_and(|f| f == ImageFormat::Jpeg);
        let id = self.write_image(&sub, photo);
        self.images.insert((key, [x0, y0, cw, ch, tw, th]), id);
        Some(id)
    }

    /// Write an image XObject (with a soft mask when it has transparency). Photos are stored as
    /// JPEG, everything else losslessly.
    fn write_image(&mut self, img: &DynamicImage, photo: bool) -> usize {
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        let translucent = img.color().has_alpha() && rgba.pixels().any(|p| p[3] < 255);
        let rgb: Vec<u8> = rgba.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect();
        let base = format!("/Type/XObject/Subtype/Image/Width {w}/Height {h}/BitsPerComponent 8");
        let mut dict = format!("{base}/ColorSpace/DeviceRGB");
        if translucent {
            let alpha: Vec<u8> = rgba.pixels().map(|p| p[3]).collect();
            let mask = self.pdf.reserve();
            self.pdf.stream(mask, &format!("{base}/ColorSpace/DeviceGray/Filter/FlateDecode"), &deflate(&alpha));
            let _ = write!(dict, "/SMask {mask} 0 R");
        }
        let mut jpeg = Vec::new();
        let encoded = photo
            && image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
                .encode(&rgb, w, h, ExtendedColorType::Rgb8)
                .is_ok();
        let id = self.pdf.reserve();
        if encoded {
            self.pdf.stream(id, &format!("{dict}/Filter/DCTDecode"), &jpeg);
        } else {
            self.pdf.stream(id, &format!("{dict}/Filter/FlateDecode"), &deflate(&rgb));
        }
        id
    }

    /// Title bar and coloured border of a titled or labelled image (see `App::draw_card`).
    fn draw_card(&self, page: &mut Page, it: &Item) {
        if it.title.is_empty() && it.tag.is_none() {
            return;
        }
        let tag = it.tag.unwrap_or(TAG_COLORS[0]);
        let outline = page.px(1.5);
        page.stroke_path(&it.corners(), true, outline, tag, false);
        let Some(bar) = it.title_bar() else {
            return;
        };
        let corners = bar.corners();
        page.fill_path(&corners, tag);
        page.stroke_path(&corners, true, outline, tag, false);
        let lum = tag.r() as u32 * 3 + tag.g() as u32 * 6 + tag.b() as u32;
        let ink = if lum > 1500 { Color32::BLACK } else { Color32::WHITE };
        self.fonts.draw_title(page, &it.title, &bar, ink);
    }
}

fn draw_stroke(page: &mut Page, it: &Item) {
    let Content::Stroke(s) = &it.content else {
        return;
    };
    let pts: Vec<Pos2> = s.points.iter().map(|p| it.local_to_world(p.to_vec2())).collect();
    let Some(&first) = pts.first() else {
        return;
    };
    let width = (s.width * it.scale).max(page.px(0.75));
    if pts.iter().all(|p| p.distance(first) < page.px(0.5)) {
        page.fill_circle(first, width * 0.5, s.color);
    } else {
        page.stroke_path(&pts, false, width, s.color, true);
    }
}

/// A link and its pins, at the size they have on screen (see `app::draw_link`).
fn draw_link(page: &mut Page, l: &LinkLine) {
    let (a, b) = (l.a, l.b);
    let (pin, width) = (page.px(PIN_PX), page.px(LINK_PX));
    let d = b - a;
    let len = d.length();
    if len > page.px(1.0) {
        let dir = d / len;
        let tip = b - dir * pin;
        let head = (page.px(ARROW_PX) + width * 0.5).min(len * 0.4);
        if l.arrow && len > pin * 2.0 + head {
            let back = tip - dir * head;
            page.stroke_path(&[a, tip - dir * head * 0.8], false, width, l.color, false);
            let side = dir.rot90() * head * 0.45;
            page.fill_path(&[tip, back + side, back - side], l.color);
        } else {
            page.stroke_path(&[a, b], false, width, l.color, false);
        }
    }
    draw_pin(page, a, l.color);
    draw_pin(page, b, l.color);
}

/// A push-pin head: a coloured disc with a dark rim and a highlight (see `app::draw_pin`).
fn draw_pin(page: &mut Page, p: Pos2, color: Color32) {
    let r = page.px(PIN_PX);
    page.fill_circle(p + vec2(page.px(1.0), page.px(1.5)), r, Color32::from_black_alpha(90));
    page.fill_circle(p, r, color);
    page.circle_path(p, r);
    page.stroke_now(page.px(1.0), Color32::from_black_alpha(150), false);
    page.fill_circle(p - Vec2::splat(r * 0.3), r * 0.3, Color32::from_white_alpha(170));
}

// ----------------------------------------------------------------- page content

/// A page's content stream and the resources it uses.
struct Page {
    ops: String,
    /// Points per board pixel.
    scale: f32,
    images: BTreeSet<usize>,
    /// Opacities used, each a graphics state `/GA<alpha>`.
    alphas: BTreeSet<u8>,
    alpha: u8,
}

impl Page {
    fn new(scale: f32) -> Self {
        Self {
            ops: String::new(),
            scale,
            images: BTreeSet::new(),
            alphas: BTreeSet::new(),
            alpha: 255,
        }
    }

    /// Board length of something drawn `v` screen pixels big (a screen pixel prints at 1/96").
    fn px(&self, v: f32) -> f32 {
        v * PT_PER_PX / self.scale
    }

    fn op(&mut self, vals: &[f32], op: &str) {
        for v in vals {
            self.ops.push_str(&num(*v));
            self.ops.push(' ');
        }
        self.ops.push_str(op);
        self.ops.push('\n');
    }

    fn set_alpha(&mut self, a: u8) {
        if a != self.alpha {
            self.alpha = a;
            self.alphas.insert(a);
            let _ = writeln!(self.ops, "/GA{a} gs");
        }
    }

    fn rgb(&mut self, c: Color32) -> [f32; 3] {
        let [r, g, b, a] = c.to_srgba_unmultiplied();
        self.set_alpha(a);
        [r, g, b].map(|v| v as f32 / 255.0)
    }

    fn fill_color(&mut self, c: Color32) {
        let rgb = self.rgb(c);
        self.op(&rgb, "rg");
    }

    fn path(&mut self, pts: &[Pos2], close: bool) {
        for (i, p) in pts.iter().enumerate() {
            self.op(&[p.x, p.y], if i == 0 { "m" } else { "l" });
        }
        if close {
            self.ops.push_str("h\n");
        }
    }

    /// A circle as four Bézier arcs.
    fn circle_path(&mut self, c: Pos2, r: f32) {
        const K: f32 = 0.552_284_8;
        let k = r * K;
        self.op(&[c.x + r, c.y], "m");
        self.op(&[c.x + r, c.y + k, c.x + k, c.y + r, c.x, c.y + r], "c");
        self.op(&[c.x - k, c.y + r, c.x - r, c.y + k, c.x - r, c.y], "c");
        self.op(&[c.x - r, c.y - k, c.x - k, c.y - r, c.x, c.y - r], "c");
        self.op(&[c.x + k, c.y - r, c.x + r, c.y - k, c.x + r, c.y], "c");
        self.ops.push_str("h\n");
    }

    fn fill_path(&mut self, pts: &[Pos2], c: Color32) {
        self.fill_color(c);
        self.path(pts, true);
        self.ops.push_str("f\n");
    }

    fn fill_circle(&mut self, p: Pos2, r: f32, c: Color32) {
        self.fill_color(c);
        self.circle_path(p, r);
        self.ops.push_str("f\n");
    }

    fn stroke_path(&mut self, pts: &[Pos2], close: bool, width: f32, c: Color32, round: bool) {
        self.path(pts, close);
        self.stroke_now(width, c, round);
    }

    /// Stroke the path built so far.
    fn stroke_now(&mut self, width: f32, c: Color32, round: bool) {
        let rgb = self.rgb(c);
        self.op(&rgb, "RG");
        let style = if round { 1.0 } else { 0.0 };
        self.op(&[width], "w");
        self.op(&[style], "J");
        self.op(&[style], "j S");
    }

    fn resources(&self) -> String {
        let mut r = String::from("<<");
        if !self.images.is_empty() {
            r.push_str("/XObject<<");
            for id in &self.images {
                let _ = write!(r, "/Im{id} {id} 0 R");
            }
            r.push_str(">>");
        }
        if !self.alphas.is_empty() {
            r.push_str("/ExtGState<<");
            for a in &self.alphas {
                let v = num(*a as f32 / 255.0);
                let _ = write!(r, "/GA{a}<</Type/ExtGState/ca {v}/CA {v}>>");
            }
            r.push_str(">>");
        }
        r.push_str(">>");
        r
    }
}

// ------------------------------------------------------------------------ text

/// egui's proportional fonts, in fallback order, with their size tweaks.
struct Fonts {
    faces: Vec<(FontRef<'static>, f32)>,
}

impl Fonts {
    fn load() -> Self {
        let defs = FontDefinitions::default();
        let names = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
        let faces = names
            .iter()
            .filter_map(|name| {
                let data = defs.font_data.get(name)?;
                let Cow::Borrowed(bytes) = data.font else {
                    return None;
                };
                let font = FontRef::try_from_slice_and_index(bytes, data.index).ok()?;
                Some((font, data.tweak.scale))
            })
            .collect();
        Self { faces }
    }

    /// The face that has `c` (the first one if none does) and its glyph.
    fn glyph(&self, c: char) -> (usize, GlyphId) {
        self.faces
            .iter()
            .enumerate()
            .map(|(i, (f, _))| (i, f.glyph_id(c)))
            .find(|(_, g)| g.0 != 0)
            .unwrap_or((0, self.faces[0].0.glyph_id(c)))
    }

    /// Board units per font unit of face `i` for text of `size` board units.
    fn units(&self, i: usize, size: f32) -> f32 {
        let (f, tweak) = &self.faces[i];
        size * tweak / (f.ascent_unscaled() - f.descent_unscaled()).max(1.0)
    }

    /// Glyphs of `text` with their pen positions (board units from the start), shortened with
    /// an ellipsis to fit `max_len`.
    fn layout(&self, text: &str, size: f32, max_len: f32) -> Vec<(usize, GlyphId, f32)> {
        let shape = |chars: &mut dyn Iterator<Item = char>| {
            let mut out = Vec::new();
            let mut pen = 0.0;
            let mut prev: Option<(usize, GlyphId)> = None;
            for c in chars {
                let (i, g) = self.glyph(c);
                let k = self.units(i, size);
                if let Some((pi, pg)) = prev.filter(|(pi, _)| *pi == i) {
                    pen += self.faces[pi].0.kern_unscaled(pg, g) * k;
                }
                out.push((i, g, pen));
                pen += self.faces[i].0.h_advance_unscaled(g) * k;
                prev = Some((i, g));
            }
            (out, pen)
        };
        let (glyphs, len) = shape(&mut text.chars());
        if len <= max_len {
            return glyphs;
        }
        let chars: Vec<char> = text.chars().collect();
        for n in (0..chars.len()).rev() {
            let (glyphs, len) = shape(&mut chars[..n].iter().copied().chain(['…']));
            if len <= max_len || n == 0 {
                return glyphs;
            }
        }
        Vec::new()
    }

    /// A card's title on its bar, as filled glyph outlines.
    fn draw_title(&self, page: &mut Page, title: &str, bar: &TitleBar, ink: Color32) {
        if self.faces.is_empty() {
            return;
        }
        let size = bar.height * 0.6;
        let pad = bar.height * 0.3;
        // Center the primary font's ascent..descent band on the bar, as egui does.
        let (f, _) = &self.faces[0];
        let k = self.units(0, size);
        let baseline = -bar.height * 0.5 - (f.ascent_unscaled() + f.descent_unscaled()) * k * 0.5;
        let start = bar.origin + bar.along * pad + bar.up * baseline;
        let glyphs = self.layout(title, size, bar.text_length(pad).max(0.0));
        if glyphs.is_empty() {
            return;
        }
        page.fill_color(ink);
        for (i, g, pen) in glyphs {
            let Some(outline) = self.faces[i].0.outline(g) else {
                continue;
            };
            let k = self.units(i, size);
            let at = |p: ab_glyph::Point| start + bar.along * (pen + p.x * k) + bar.up * (p.y * k);
            let mut last: Option<ab_glyph::Point> = None;
            for curve in &outline.curves {
                let (p0, end) = match curve {
                    OutlineCurve::Line(a, b) | OutlineCurve::Quad(a, _, b) | OutlineCurve::Cubic(a, _, _, b) => (*a, *b),
                };
                if last != Some(p0) {
                    let p = at(p0);
                    page.op(&[p.x, p.y], "m");
                }
                match curve {
                    OutlineCurve::Line(_, b) => {
                        let p = at(*b);
                        page.op(&[p.x, p.y], "l");
                    }
                    OutlineCurve::Quad(a, c, b) => {
                        let (a, c, b) = (at(*a), at(*c), at(*b));
                        let (c1, c2) = (a + (c - a) * (2.0 / 3.0), b + (c - b) * (2.0 / 3.0));
                        page.op(&[c1.x, c1.y, c2.x, c2.y, b.x, b.y], "c");
                    }
                    OutlineCurve::Cubic(_, c1, c2, b) => {
                        let (c1, c2, b) = (at(*c1), at(*c2), at(*b));
                        page.op(&[c1.x, c1.y, c2.x, c2.y, b.x, b.y], "c");
                    }
                }
                last = Some(end);
            }
        }
        page.ops.push_str("f\n");
    }
}

// ------------------------------------------------------------------ PDF file

/// A minimal PDF file writer: numbered objects and a cross-reference table.
struct PdfWriter {
    buf: Vec<u8>,
    /// Byte offset of each object (object `n` at index `n - 1`).
    offsets: Vec<usize>,
}

impl PdfWriter {
    fn new() -> Self {
        Self {
            buf: b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec(),
            offsets: Vec::new(),
        }
    }

    /// A number for an object written later.
    fn reserve(&mut self) -> usize {
        self.offsets.push(0);
        self.offsets.len()
    }

    fn begin(&mut self, id: usize) {
        self.offsets[id - 1] = self.buf.len();
        self.buf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
    }

    fn obj(&mut self, id: usize, body: &str) {
        self.begin(id);
        self.buf.extend_from_slice(body.as_bytes());
        self.buf.extend_from_slice(b"\nendobj\n");
    }

    /// A stream object; `dict` holds the dictionary entries other than `/Length`.
    fn stream(&mut self, id: usize, dict: &str, data: &[u8]) {
        self.begin(id);
        self.buf.extend_from_slice(format!("<<{dict}/Length {}>>\nstream\n", data.len()).as_bytes());
        self.buf.extend_from_slice(data);
        self.buf.extend_from_slice(b"\nendstream\nendobj\n");
    }

    fn finish(mut self, root: usize, info: usize) -> Vec<u8> {
        let xref = self.buf.len();
        let n = self.offsets.len() + 1;
        let mut table = format!("xref\n0 {n}\n0000000000 65535 f \n");
        for off in &self.offsets {
            let _ = write!(table, "{off:010} 00000 n \n");
        }
        let _ = write!(table, "trailer\n<</Size {n}/Root {root} 0 R/Info {info} 0 R>>\nstartxref\n{xref}\n%%EOF\n");
        self.buf.extend_from_slice(table.as_bytes());
        self.buf
    }
}

fn deflate(data: &[u8]) -> Vec<u8> {
    miniz_oxide::deflate::compress_to_vec_zlib(data, 6)
}

/// A number as PDF content: plain decimal, at most four decimals.
fn num(v: f32) -> String {
    if !v.is_finite() {
        return "0".into();
    }
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" || s.is_empty() {
        "0".into()
    } else {
        s.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::{stroke_geometry, StrokeData};
    use eframe::egui::pos2;

    #[test]
    fn numbers_are_plain_decimals() {
        assert_eq!(num(1.0), "1");
        assert_eq!(num(-0.00001), "0");
        assert_eq!(num(2.5), "2.5");
        assert_eq!(num(1e7), "10000000");
        assert_eq!(num(f32::NAN), "0");
    }

    #[test]
    fn pages_fit_the_region_or_the_paper() {
        let region = Rect::from_min_size(pos2(-100.0, 50.0), vec2(400.0, 200.0));
        let fit = PageLayout::new(region, &Options::default());
        assert_eq!(fit.size, vec2(300.0, 150.0));
        // Landscape regions turn the paper; the region is centred inside the margins.
        let opts = Options { paper: Paper::A4, margin_mm: 10.0, ..Options::default() };
        let a4 = PageLayout::new(region, &opts);
        assert_eq!(a4.size, vec2(841.89, 595.28));
        let room = 841.89 - 20.0 * PT_PER_MM;
        assert!((a4.scale - room / 400.0).abs() < 1e-4);
        assert!((a4.offset.x - 10.0 * PT_PER_MM).abs() < 1e-3);
        assert!((a4.offset.y * 2.0 + 200.0 * a4.scale - 595.28).abs() < 1e-3);
        // Huge regions are scaled down to a size readers accept.
        let huge = PageLayout::new(Rect::from_min_size(Pos2::ZERO, vec2(1e6, 10.0)), &Options::default());
        assert!(huge.size.x <= MAX_PAGE_PT + 0.01);
    }

    fn png(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba(f(x, y)));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// Exports a board and renders the PDF back with hayro (via the importer).
    #[test]
    fn exported_pages_render_back() {
        let ctx = egui::Context::default();
        let texture = ctx.load_texture("t", egui::ColorImage::filled([2, 2], Color32::WHITE), Default::default());
        // Left half red, right half blue; the right half is cropped away.
        let bytes = png(200, 100, |x, _| if x < 100 { [255, 0, 0, 255] } else { [0, 0, 255, 255] });
        let size = vec2(200.0, 100.0);
        let asset = Arc::new(ImageAsset { bytes: Arc::new(bytes), texture, size });
        let mut img = Item::new(1, Content::Image(asset), pos2(50.0, 50.0), size);
        let orig = img.clone();
        img.set_crop_px(&orig, size, Rect::from_min_size(Pos2::ZERO, vec2(100.0, 100.0)), true);
        img.title = "Exhibit A — ünïcode".into();
        img.tag = Some(TAG_COLORS[4]);
        let (center, ssize, local) = stroke_geometry(&[pos2(0.0, 150.0), pos2(200.0, 150.0)], 10.0);
        let stroke = Item::new(
            2,
            Content::Stroke(StrokeData { points: Arc::new(local), color: Color32::from_rgb(0, 255, 0), width: 10.0 }),
            center,
            ssize,
        );
        let board = Board {
            items: vec![img, stroke],
            links: vec![LinkLine { a: pos2(20.0, 80.0), b: pos2(150.0, 190.0), color: Color32::YELLOW, arrow: true }],
            groups: vec![Rect::from_min_max(pos2(160.0, 10.0), pos2(390.0, 90.0))],
            background: Color32::from_rgb(10, 20, 30),
        };
        let regions = [
            Rect::from_min_max(pos2(0.0, -20.0), pos2(200.0, 200.0)),
            Rect::from_min_max(pos2(150.0, 0.0), pos2(400.0, 100.0)),
        ];
        let pdf = render(&board, &regions, &Options::default());
        assert!(pdf.starts_with(b"%PDF-"));

        let (tx, rx) = std::sync::mpsc::channel();
        crate::pdf::import("t.pdf".into(), Arc::new(pdf), vec![0, 1], 96, Pos2::ZERO, 4096, tx, ctx);
        let msg = rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
        let loader::LoadMsg::Images { images, errors, .. } = msg else {
            panic!("unexpected message");
        };
        assert!(errors.is_empty(), "{errors:?}");
        // At 96 dpi a page pixel is a board pixel.
        assert_eq!(images[0].orig_size, [200, 220]);
        assert_eq!(images[1].orig_size, [250, 100]);
        let at = |i: usize, x: usize, y: usize| {
            let im = &images[i].image;
            im.pixels[y * im.size[0] + x]
        };
        let near = |c: Color32, r: u8, g: u8, b: u8| {
            c.r().abs_diff(r) < 40 && c.g().abs_diff(g) < 40 && c.b().abs_diff(b) < 40
        };
        // Region y starts at -20, so board y = page y - 20.
        // The cropped image spans board x -50..50, y 0..100.
        assert!(near(at(0, 20, 70), 255, 0, 0), "image: {:?}", at(0, 20, 70));
        assert!(near(at(0, 100, 170), 0, 255, 0), "stroke: {:?}", at(0, 100, 170));
        assert!(near(at(0, 190, 120), 10, 20, 30), "background: {:?}", at(0, 190, 120));
        // The title bar sits above the image, in the label colour.
        assert!(near(at(0, 2, 12), 56, 156, 96), "title bar: {:?}", at(0, 2, 12));
        // The cropped-away blue half is not shown.
        assert!(near(at(0, 100, 70), 10, 20, 30), "crop: {:?}", at(0, 100, 70));
        // The link runs through board (85, 135).
        assert!(!near(at(0, 85, 155), 10, 20, 30), "link: {:?}", at(0, 85, 155));

        // With links turned off, that spot is plain background.
        let opts = Options { links: false, ..Options::default() };
        let pdf = render(&board, &regions[..1], &opts);
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        crate::pdf::import("t.pdf".into(), Arc::new(pdf), vec![0], 96, Pos2::ZERO, 4096, tx, ctx);
        let msg = rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
        let loader::LoadMsg::Images { images, .. } = msg else {
            panic!("unexpected message");
        };
        let im = &images[0].image;
        let px = im.pixels[155 * im.size[0] + 85];
        assert!(near(px, 10, 20, 30), "hidden link: {px:?}");
    }
}
