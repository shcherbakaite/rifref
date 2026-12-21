//! Background image decoding (and file reading) so the UI never freezes on large files.

use std::io::Cursor;
#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::Arc;

use eframe::egui::{self, ColorImage, Pos2};
use image::{DynamicImage, ImageDecoder, ImageReader};

use crate::scene::{Location, SceneFile};
use crate::task;

/// File extensions that are loaded as pictures; other files dropped or pasted on the board
/// (except PDFs and boards) become attachments.
pub const IMAGE_EXTENSIONS: [&str; 11] =
    ["png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "ico", "tga", "jfif"];

/// Whether a file name has one of the `IMAGE_EXTENSIONS`.
pub fn is_image_name(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| IMAGE_EXTENSIONS.iter().any(|x| ext.eq_ignore_ascii_case(x)))
}

/// What a picture of a model shows: which mesh, from which view.
pub type ModelKey = (usize, [u32; 4]);

/// Parse STL files; failures are reported by name.
pub fn parse_models(
    files: Vec<NamedFile>,
) -> (Vec<(crate::item::FileAsset, crate::model::Mesh)>, Vec<String>) {
    let mut models = Vec::new();
    let mut errors = Vec::new();
    for f in files {
        match crate::model::parse_stl(&f.bytes) {
            Ok(mesh) => models.push((
                crate::item::FileAsset { name: f.name, bytes: Arc::new(f.bytes) },
                mesh,
            )),
            Err(e) => errors.push(format!("{}: {e}", f.name)),
        }
    }
    (models, errors)
}

/// Read and parse 3D models in the background.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_models(paths: Vec<PathBuf>, at: Pos2, tx: Sender<LoadMsg>, ctx: egui::Context) {
    task::spawn(move || {
        let mut files = Vec::new();
        let mut errors = Vec::new();
        for p in paths {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            match std::fs::read(&p) {
                Ok(bytes) => files.push(NamedFile { name, bytes }),
                Err(e) => errors.push(format!("{}: {e}", p.display())),
            }
        }
        let (models, mut parse_errors) = parse_models(files);
        errors.append(&mut parse_errors);
        let _ = tx.send(LoadMsg::Models { models, at, errors });
        ctx.request_repaint();
    });
}

/// Render a model picture in the background and send it back.
pub fn render_model(
    id: u64,
    key: ModelKey,
    mesh: Arc<crate::model::Mesh>,
    view: crate::model::View,
    side: u32,
    tx: Sender<LoadMsg>,
    ctx: egui::Context,
) {
    task::spawn(move || {
        let img = crate::model::render(&mesh, view, side, 2);
        let image = ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img);
        let _ = tx.send(LoadMsg::ModelRendered { id, key, image });
        ctx.request_repaint();
    });
}

/// A file to attach to the board as it is.
pub struct NamedFile {
    pub name: String,
    pub bytes: Vec<u8>,
}

pub struct Decoded {
    pub bytes: Arc<Vec<u8>>,
    /// `item::bytes_hash` of `bytes`.
    pub hash: u64,
    pub image: ColorImage,
    pub orig_size: [usize; 2],
    /// The picture's original file name, e.g. `photo.jpg`; empty when it had none (pasted).
    pub name: String,
}

/// How a batch of new images is placed around the drop point.
#[derive(Clone, Copy)]
pub enum Layout {
    Row,
    Grid,
}

pub enum LoadMsg {
    Images {
        images: Vec<Decoded>,
        at: Pos2,
        errors: Vec<String>,
        layout: Layout,
    },
    PdfOpened {
        /// File name, for the dialog title and error messages.
        name: String,
        data: Arc<Vec<u8>>,
        /// Page sizes in points.
        pages: Vec<egui::Vec2>,
        at: Pos2,
    },
    PdfThumb {
        doc: u64,
        page: usize,
        image: ColorImage,
    },
    /// 3D models read and parsed: the file and its mesh.
    Models {
        models: Vec<(crate::item::FileAsset, crate::model::Mesh)>,
        at: Pos2,
        errors: Vec<String>,
    },
    /// A finished picture of model item `id` from the view with `key`.
    ModelRendered {
        id: u64,
        key: ModelKey,
        image: ColorImage,
    },
    /// Files read for attaching.
    Files {
        files: Vec<NamedFile>,
        at: Pos2,
        errors: Vec<String>,
    },
    Scene {
        location: Location,
        scene: SceneFile,
        /// Decoded pictures; `None` for one that failed, or that was skipped because the
        /// board already has it (see `image_hashes`).
        images: Vec<Option<Decoded>>,
        /// `item::bytes_hash` of every picture, in the same order.
        image_hashes: Vec<u64>,
        /// The pictures' encoded lengths, in the same order.
        image_lens: Vec<usize>,
        /// Web build: the pictures' encoded bytes, not decoded yet (the app decodes them in
        /// the background after showing the board). Empty for a picture that is to be
        /// fetched from the server, or that the board already has. Empty on the desktop.
        raw_images: Vec<Vec<u8>>,
        /// Attached files, by index (see `SceneFile::files`).
        files: Vec<Arc<Vec<u8>>>,
        /// Set when this is someone else's newer revision (`rev`) of the open server board,
        /// to merge into it rather than replace it.
        merge: Option<u64>,
    },
    /// A PDF export finished: the status message, or the error.
    Exported(Result<String, String>),
    Error(String),
}

/// Decode an encoded image at full resolution, honouring EXIF orientation.
pub fn decode_dynamic(bytes: &[u8]) -> Result<DynamicImage, String> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    Ok(img)
}

pub fn decode(bytes: Vec<u8>, max_side: usize) -> Result<Decoded, String> {
    let mut img = decode_dynamic(&bytes)?;
    let orig_size = [img.width() as usize, img.height() as usize];
    let max_side = max_side.max(256) as u32;
    if img.width() > max_side || img.height() > max_side {
        img = img.resize(max_side, max_side, image::imageops::FilterType::Triangle);
    }
    let rgba = img.to_rgba8();
    let image =
        ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], &rgba);
    Ok(Decoded {
        hash: crate::item::bytes_hash(&bytes),
        bytes: Arc::new(bytes),
        image,
        orig_size,
        name: String::new(),
})
}

/// Wrap raw RGBA pixels: PNG-encode them (so they can be saved) and build the texture image.
pub fn from_rgba(width: usize, height: usize, rgba: Vec<u8>, max_side: usize) -> Result<Decoded, String> {
    let img = image::RgbaImage::from_raw(width as u32, height as u32, rgba)
        .ok_or_else(|| "bad image buffer".to_string())?;
    let mut png = Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    let max_side = max_side.max(256) as u32;
    let img = if img.width() > max_side || img.height() > max_side {
        DynamicImage::ImageRgba8(img)
            .resize(max_side, max_side, image::imageops::FilterType::Triangle)
            .to_rgba8()
    } else {
        img
    };
    let image =
        ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img);
    let png = png.into_inner();
    Ok(Decoded {
        hash: crate::item::bytes_hash(&png),
        bytes: Arc::new(png),
        image,
        orig_size: [width, height],
        name: String::new(),
    })
}

/// Decode named byte buffers in the background (in parallel on the desktop) and send the
/// results to the board as one batch.
pub fn load_named(
    inputs: Vec<(String, Result<Vec<u8>, String>)>,
    at: Pos2,
    max_side: usize,
    tx: Sender<LoadMsg>,
    ctx: egui::Context,
) {
    let (labels, inputs): (Vec<String>, Vec<_>) = inputs.into_iter().unzip();
    let jobs: Vec<task::Job<Result<Decoded, String>>> = inputs
        .into_iter()
        .map(|input| -> task::Job<_> { Box::new(move || input.and_then(|b| decode(b, max_side))) })
        .collect();
    task::run_jobs(
        jobs,
        || Err("decoder panicked".into()),
        move |results| {
            let mut images = Vec::new();
            let mut errors = Vec::new();
            for (label, r) in labels.into_iter().zip(results) {
                match r {
                    Ok(mut d) => {
                        d.name = base_name(&label).to_string();
                        images.push(d);
                    }
                    Err(e) => errors.push(format!("{label}: {e}")),
                }
            }
            let _ = tx.send(LoadMsg::Images {
                images,
                at,
                errors,
                layout: Layout::Row,
            });
            ctx.request_repaint();
        },
    );
}

#[cfg(not(target_arch = "wasm32"))]
pub fn load_files(
    paths: Vec<PathBuf>,
    at: Pos2,
    max_side: usize,
    tx: Sender<LoadMsg>,
    ctx: egui::Context,
) {
    task::spawn(move || {
        let inputs = paths
            .iter()
            .map(|p| {
                (
                    p.display().to_string(),
                    std::fs::read(p).map_err(|e| e.to_string()),
                )
            })
            .collect();
        load_named(inputs, at, max_side, tx, ctx);
    });
}

/// A raw RGBA clipboard image.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_rgba(
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    at: Pos2,
    max_side: usize,
    tx: Sender<LoadMsg>,
    ctx: egui::Context,
) {
    task::spawn(move || {
        let (images, errors) = match from_rgba(width, height, rgba, max_side) {
            Ok(d) => (vec![d], vec![]),
            Err(e) => (vec![], vec![format!("clipboard: {e}")]),
        };
        let _ = tx.send(LoadMsg::Images {
            images,
            at,
            errors,
            layout: Layout::Row,
        });
        ctx.request_repaint();
    });
}

/// Read files to attach, in the background.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_attachments(paths: Vec<PathBuf>, at: Pos2, tx: Sender<LoadMsg>, ctx: egui::Context) {
    task::spawn(move || {
        let mut files = Vec::new();
        let mut errors = Vec::new();
        for p in paths {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".into());
            match std::fs::read(&p) {
                Ok(bytes) => files.push(NamedFile { name, bytes }),
                Err(e) => errors.push(format!("{}: {e}", p.display())),
            }
        }
        let _ = tx.send(LoadMsg::Files { files, at, errors });
        ctx.request_repaint();
    });
}

#[cfg(not(target_arch = "wasm32"))]
pub fn load_scene(path: PathBuf, max_side: usize, tx: Sender<LoadMsg>, ctx: egui::Context) {
    task::spawn(move || match std::fs::read(&path) {
        Ok(bytes) => load_scene_bytes(Location::File(path), bytes, max_side, tx, ctx),
        Err(e) => {
            let _ = tx.send(LoadMsg::Error(format!(
                "Could not open {}: {e}",
                path.display()
            )));
            ctx.request_repaint();
        }
    });
}

/// Parse a board file and decode its images in the background.
pub fn load_scene_bytes(
    location: Location,
    bytes: Vec<u8>,
    max_side: usize,
    tx: Sender<LoadMsg>,
    ctx: egui::Context,
) {
    load_scene_inner(location, bytes, Default::default(), max_side, Default::default(), None, tx, ctx);
}

/// Load a board from the server: `assets` holds the pictures and files it refers to.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub fn load_scene_with_assets(
    location: Location,
    bytes: Vec<u8>,
    assets: std::collections::HashMap<String, Vec<u8>>,
    max_side: usize,
    tx: Sender<LoadMsg>,
    ctx: egui::Context,
) {
    load_scene_inner(location, bytes, assets, max_side, Default::default(), None, tx, ctx);
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
/// Load someone else's revision `rev` of the open board, to merge into it. Pictures whose
/// hash is in `known` are already on the board and aren't decoded again.
#[allow(clippy::too_many_arguments)]
pub fn load_scene_for_merge(
    location: Location,
    bytes: Vec<u8>,
    assets: std::collections::HashMap<String, Vec<u8>>,
    rev: u64,
    known: std::collections::HashSet<u64>,
    max_side: usize,
    tx: Sender<LoadMsg>,
    ctx: egui::Context,
) {
    load_scene_inner(location, bytes, assets, max_side, known, Some(rev), tx, ctx);
}

#[allow(clippy::too_many_arguments)]
fn load_scene_inner(
    location: Location,
    bytes: Vec<u8>,
    mut assets: std::collections::HashMap<String, Vec<u8>>,
    max_side: usize,
    known: std::collections::HashSet<u64>,
    merge: Option<u64>,
    tx: Sender<LoadMsg>,
    ctx: egui::Context,
) {
    task::spawn(move || {
        let (scene, blobs) = match crate::scene::from_bytes_with(&bytes, &mut assets) {
            Ok(r) => r,
            Err(e) => {
                let _ = tx.send(LoadMsg::Error(format!(
                    "Could not open {}: {e}",
                    location.file_name()
                )));
                ctx.request_repaint();
                return;
            }
        };
        drop(bytes);
        let files: Vec<Arc<Vec<u8>>> = blobs.files.into_iter().map(Arc::new).collect();
        let image_hashes: Vec<u64> = blobs
            .images
            .iter()
            .zip(&blobs.image_keys)
            .map(|(b, key)| key.as_deref().and_then(crate::scene::key_hash).unwrap_or_else(|| crate::item::bytes_hash(b)))
            .collect();
        let image_lens: Vec<usize> = blobs
            .images
            .iter()
            .zip(&blobs.image_keys)
            .map(|(b, key)| key.as_deref().and_then(crate::scene::key_len).unwrap_or(b.len()))
            .collect();
        // In the browser, pictures are decoded later, one by one, while the board is shown.
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (&known, max_side);
            let images = blobs.images.iter().map(|_| None).collect();
            let _ = tx.send(LoadMsg::Scene {
                location,
                scene,
                images,
                image_hashes,
                image_lens,
                raw_images: blobs.images,
                files,
                merge,
            });
            ctx.request_repaint();
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
        let jobs: Vec<task::Job<Option<Decoded>>> = blobs
            .images
            .into_iter()
            .zip(&image_hashes)
            .map(|(b, h)| -> task::Job<_> {
                if known.contains(h) {
                    Box::new(|| None)
                } else {
                    Box::new(move || decode(b, max_side).ok())
                }
            })
            .collect();
        task::run_jobs(
            jobs,
            || None,
            move |images| {
                let _ = tx.send(LoadMsg::Scene {
                    location,
                    scene,
                    images,
                    image_hashes,
                    image_lens,
                    raw_images: Vec::new(),
                    files,
                    merge,
                });
                ctx.request_repaint();
            },
        );
        }
    });
}

/// The file name at the end of a path or label (`C:\\pics\\a.png`, `pics/a.png` → `a.png`).
pub fn base_name(label: &str) -> &str {
    label.rsplit(['/', '\\']).next().unwrap_or(label).trim()
}
