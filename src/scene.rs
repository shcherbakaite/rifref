//! Scene file format (`.rifref`): a JSON document with images and attached files embedded as
//! base64.

use std::collections::HashMap;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::export;

pub const EXTENSION: &str = "rifref";
/// Extensions also accepted when opening (boards saved before the rename).
pub const OPEN_EXTENSIONS: [&str; 2] = [EXTENSION, "refb"];
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
pub struct SceneFile {
    pub version: u32,
    pub background: [u8; 4],
    #[serde(default)]
    pub grid: bool,
    /// Grid spacing in board pixels.
    #[serde(default)]
    pub grid_size: Option<f32>,
    /// Camera: pan offset (relative to window center) and zoom.
    pub view: Option<([f32; 2], f32)>,
    #[serde(default)]
    pub images: Vec<String>,
    /// Pixel size of each picture in `images`, so a board can be laid out before its
    /// pictures are decoded; absent in older boards.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub image_sizes: Vec<[f32; 2]>,
    /// Original file name of each picture in `images` ("" when unknown); absent if none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub image_names: Vec<String>,
    /// Attached files (base64), referred to by `SavedKind::File::file`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    pub items: Vec<SavedItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<SavedLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<SavedGroup>,
    /// Named sets of PDF export pages; absent in older boards.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub export_sets: Vec<SavedExportSet>,
    /// Index of the export set that was being edited.
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub export_set: usize,
}

/// A named group of export pages (one page per region) with its own page options.
#[derive(Serialize, Deserialize)]
pub struct SavedExportSet {
    pub name: String,
    /// Regions on the board as [min_x, min_y, max_x, max_y], in page order.
    #[serde(default)]
    pub regions: Vec<[f32; 4]>,
    #[serde(default)]
    pub options: export::Options,
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

/// A border around the items whose `group` is its index.
#[derive(Serialize, Deserialize)]
pub struct SavedGroup {
    /// Stable id (absent in older boards), so concurrent edits can be merged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// The border as [min_x, min_y, max_x, max_y].
    pub rect: [f32; 4],
    /// Room kept between the items and the border, in board pixels.
    #[serde(default)]
    pub pad: f32,
}

/// A connection between `items[from]` and `items[to]`.
#[derive(Serialize, Deserialize)]
pub struct SavedLink {
    /// Stable id (absent in older boards).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    pub from: usize,
    pub to: usize,
    /// Pin positions in item content coordinates (image source pixels, or stroke-local);
    /// absent in older boards, where links attach to item centers.
    #[serde(default)]
    pub from_at: Option<[f32; 2]>,
    #[serde(default)]
    pub to_at: Option<[f32; 2]>,
    pub color: [u8; 4],
    #[serde(default = "yes")]
    pub arrow: bool,
}

fn is_zero(v: &u8) -> bool {
    *v == 0
}

fn yes() -> bool {
    true
}

fn default_font() -> f32 {
    24.0
}

#[derive(Serialize, Deserialize)]
pub struct SavedItem {
    /// Stable id (absent in older boards).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    pub center: [f32; 2],
    pub scale: f32,
    pub rotation: f32,
    #[serde(default)]
    pub flip_x: bool,
    #[serde(default)]
    pub flip_y: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// Local edge the title bar is on: 0 top, 1 right, 2 bottom, 3 left.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub title_edge: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<[u8; 4]>,
    /// Index into `groups`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<usize>,
    pub kind: SavedKind,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SavedKind {
    Image {
        image: usize,
        /// Visible region as normalized [min_x, min_y, max_x, max_y]; absent when uncropped.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        crop: Option<[f32; 4]>,
    },
    Stroke {
        points: Vec<[f32; 2]>,
        color: [u8; 4],
        width: f32,
        size: [f32; 2],
    },
    /// A text note. Every field is optional, so notes from older boards load too.
    Note {
        #[serde(default)]
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<[u8; 4]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<[f32; 2]>,
    },
    /// An attached file: its name and an index into `files`.
    File {
        file: usize,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<[f32; 2]>,
    },
    /// Free text with its markup; `font` is the font size, `size` the box.
    Text {
        #[serde(default)]
        text: String,
        #[serde(default = "default_font")]
        font: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<[u8; 4]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<[f32; 2]>,
        /// Background colour; absent for none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bg: Option<[u8; 4]>,
        /// Wrap width; absent when lines only break where typed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wrap: Option<f32>,
    },
    /// A 3D model (STL): the file's bytes are an index into `files`, plus the camera.
    Model {
        file: usize,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<[f32; 2]>,
        /// Camera as [yaw, pitch, zoom]; absent for the default view.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<[f32; 3]>,
        /// How it's drawn, by name (see `model::Display` etc.); absent for the defaults.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        look: Option<SavedLook>,
    },
    /// Any item type this version doesn't know; skipped on load.
    #[serde(other)]
    Unsupported,
}

impl SceneFile {
    pub fn new(background: [u8; 4], grid: bool, grid_size: f32, view: ([f32; 2], f32)) -> Self {
        Self {
            version: VERSION,
            background,
            grid,
            grid_size: Some(grid_size),
            view: Some(view),
            images: Vec::new(),
            image_sizes: Vec::new(),
            image_names: Vec::new(),
            files: Vec::new(),
            items: Vec::new(),
            links: Vec::new(),
            groups: Vec::new(),
            export_sets: Vec::new(),
            export_set: 0,
        }
    }

    pub fn add_image(&mut self, bytes: &[u8]) -> usize {
        self.images
            .push(base64::engine::general_purpose::STANDARD.encode(bytes));
        self.images.len() - 1
    }

    /// Record the pixel size of picture `idx` (kept in step with `images`).
    pub fn note_image_size(&mut self, idx: usize, size: eframe::egui::Vec2) {
        if self.image_sizes.len() < self.images.len() {
            self.image_sizes.resize(self.images.len(), [0.0, 0.0]);
        }
        if let Some(s) = self.image_sizes.get_mut(idx) {
            *s = [size.x, size.y];
        }
    }

    /// Record the original file name of picture `idx` (kept in step with `images`).
    pub fn note_image_name(&mut self, idx: usize, name: &str) {
        if name.is_empty() {
            return;
        }
        if self.image_names.len() < self.images.len() {
            self.image_names.resize(self.images.len(), String::new());
        }
        if let Some(n) = self.image_names.get_mut(idx) {
            *n = name.to_string();
        }
    }

    /// A picture stored on the server under `key` (see `ASSET_PREFIX`).
    pub fn add_image_ref(&mut self, key: &str) -> usize {
        self.images.push(format!("{ASSET_PREFIX}{key}"));
        self.images.len() - 1
    }

    pub fn add_file_ref(&mut self, key: &str) -> usize {
        self.files.push(format!("{ASSET_PREFIX}{key}"));
        self.files.len() - 1
    }

    pub fn add_file(&mut self, bytes: &[u8]) -> usize {
        self.files
            .push(base64::engine::general_purpose::STANDARD.encode(bytes));
        self.files.len() - 1
    }
}

/// Where an open board lives, i.e. where Save writes it back to.
#[derive(Clone, Debug, PartialEq)]
pub enum Location {
    /// A file on disk.
    #[cfg(not(target_arch = "wasm32"))]
    File(std::path::PathBuf),
    /// A file in the user's Google Drive (web build).
    #[cfg(target_arch = "wasm32")]
    Drive { id: String, name: String },
    /// A board stored on the server that hosts the web app (web build).
    #[cfg(target_arch = "wasm32")]
    Server { id: String, name: String },
    /// A file opened from the user's computer in the browser; it can't be written back, so
    /// saving asks where to save it.
    #[cfg(target_arch = "wasm32")]
    Upload { name: String },
}

impl Location {
    /// The file name, e.g. `board.rifref`.
    pub fn file_name(&self) -> String {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Location::File(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            #[cfg(target_arch = "wasm32")]
            Location::Drive { name, .. } | Location::Server { name, .. } | Location::Upload { name } => {
                name.clone()
            }
        }
    }

    /// The file name without its extension.
    pub fn stem(&self) -> String {
        let name = self.file_name();
        match name.rsplit_once('.') {
            Some((stem, _)) if !stem.is_empty() => stem.to_string(),
            _ => name,
        }
    }
}

/// Whether a file name has one of the board extensions.
pub fn is_scene_name(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| OPEN_EXTENSIONS.iter().any(|x| ext.eq_ignore_ascii_case(x)))
}

/// The board as the bytes of a `.rifref` file.
pub fn to_bytes(scene: &SceneFile) -> Result<Vec<u8>, String> {
    serde_json::to_vec(scene).map_err(|e| e.to_string())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn write(path: &Path, scene: &SceneFile) -> Result<(), String> {
    let json = to_bytes(scene)?;
    // Write to a temp file first so a crash never leaves a half-written scene.
    let tmp = path.with_extension(format!("{EXTENSION}.tmp"));
    std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// The decoded (binary) blobs of the scene, ready for use.
pub struct Blobs {
    pub images: Vec<Vec<u8>>,
    pub files: Vec<Vec<u8>>,
    /// For pictures stored as a reference (see `ASSET_PREFIX`), its key: such a picture
    /// may come without bytes (the board already has it, or it is fetched later).
    pub image_keys: Vec<Option<String>>,
}

/// In boards kept on the server, a picture or file can be `@<key>` instead of base64: a
/// reference to bytes stored once on the server, so saving a board doesn't send them again.
pub const ASSET_PREFIX: char = '@';

/// The key bytes are stored under: their `item::bytes_hash` and length.
pub fn asset_key(hash: u64, len: usize) -> String {
    format!("{hash:016x}-{len:x}")
}

/// The content hash in an asset key.
pub fn key_hash(key: &str) -> Option<u64> {
    u64::from_str_radix(key.split('-').next()?, 16).ok()
}

/// The byte length in an asset key.
pub fn key_len(key: &str) -> Option<usize> {
    usize::from_str_radix(key.split('-').nth(1)?, 16).ok()
}

/// The asset keys a board refers to: (pictures, files).
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub fn asset_refs(data: &[u8]) -> Result<(Vec<String>, Vec<String>), String> {
    #[derive(Deserialize)]
    struct Lists {
        #[serde(default)]
        images: Vec<String>,
        #[serde(default)]
        files: Vec<String>,
    }
    let l: Lists = serde_json::from_slice(data).map_err(|e| e.to_string())?;
    let keys = |list: &[String]| {
        list.iter()
            .filter_map(|s| s.strip_prefix(ASSET_PREFIX))
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    Ok((keys(&l.images), keys(&l.files)))
}

/// Parse the bytes of a `.rifref` file. Returns the scene plus the decoded image and file
/// blobs, with `scene.images` and `scene.files` emptied.
// Used by the tests; the app always goes through `from_bytes_with`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn from_bytes(data: &[u8]) -> Result<(SceneFile, Blobs), String> {
    from_bytes_with(data, &mut HashMap::new())
}

/// Like `from_bytes`, taking referenced pictures and files (`@<key>`) from `assets`. One
/// that isn't there comes back empty.
pub fn from_bytes_with(
    data: &[u8],
    assets: &mut HashMap<String, Vec<u8>>,
) -> Result<(SceneFile, Blobs), String> {
    let mut scene: SceneFile = serde_json::from_slice(data).map_err(|e| e.to_string())?;
    if scene.version > VERSION {
        return Err(format!("unsupported scene version {}", scene.version));
    }
    let mut decode = |list: Vec<String>| {
        list.iter()
            .map(|s| match s.strip_prefix(ASSET_PREFIX) {
                Some(key) => Ok(assets.remove(key).unwrap_or_default()),
                None => base64::engine::general_purpose::STANDARD
                    .decode(s)
                    .map_err(|e| e.to_string()),
            })
            .collect::<Result<Vec<_>, _>>()
    };
    let image_keys = scene
        .images
        .iter()
        .map(|s| s.strip_prefix(ASSET_PREFIX).map(str::to_string))
        .collect();
    let images = decode(std::mem::take(&mut scene.images))?;
    let files = decode(std::mem::take(&mut scene.files))?;
    Ok((scene, Blobs { images, files, image_keys }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_and_files_can_be_references_to_stored_assets() {
        let mut scene = SceneFile::new([0, 0, 0, 255], false, 32.0, ([0.0, 0.0], 1.0));
        let key = asset_key(0xabc, 3);
        scene.add_image_ref(&key);
        scene.add_image(&[9, 9]);
        scene.add_file_ref("ffff-10");
        let bytes = to_bytes(&scene).unwrap();
        assert_eq!(asset_refs(&bytes).unwrap(), (vec![key.clone()], vec!["ffff-10".to_string()]));
        let mut assets = HashMap::from([(key.clone(), vec![1, 2, 3])]);
        let (_, blobs) = from_bytes_with(&bytes, &mut assets).unwrap();
        assert_eq!(blobs.images, vec![vec![1, 2, 3], vec![9, 9]]);
        assert_eq!(blobs.image_keys, vec![Some(key.clone()), None]);
        assert_eq!((key_hash(&key), key_len(&key)), (Some(0xabc), Some(3)));
        // A file the server didn't send comes back empty rather than failing the board.
        assert_eq!(blobs.files, vec![Vec::<u8>::new()]);
    }

    #[test]
    fn titles_and_links_round_trip_and_stay_optional() {
        let mut scene = SceneFile::new([0, 0, 0, 255], false, 32.0, ([0.0, 0.0], 1.0));
        for title in ["Suspect", ""] {
            scene.items.push(SavedItem {
                id: None,
                center: [0.0, 0.0],
                scale: 1.0,
                rotation: 0.0,
                flip_x: false,
                flip_y: false,
                title: title.into(),
                title_edge: 0,
                tag: (!title.is_empty()).then_some([200, 80, 80, 255]),
                group: None,
                kind: SavedKind::Unsupported,
            });
        }
        scene.links.push(SavedLink {
            id: None,
            from: 0,
            to: 1,
            from_at: Some([5.0, 6.0]),
            to_at: None,
            color: [255; 4],
            arrow: false,
        });
        let json = serde_json::to_string(&scene).unwrap();
        let back: SceneFile = serde_json::from_str(&json).unwrap();
        assert_eq!(back.items[0].title, "Suspect");
        assert_eq!(back.items[0].tag, Some([200, 80, 80, 255]));
        assert!(back.items[1].title.is_empty() && back.items[1].tag.is_none());
        let l = &back.links[0];
        assert_eq!((l.from, l.to, l.arrow), (0, 1, false));
        assert_eq!((l.from_at, l.to_at), (Some([5.0, 6.0]), None));

        // Boards written before titles and links still load.
        let old = r#"{"version":1,"background":[0,0,0,255],"view":null,
            "items":[{"center":[0,0],"scale":1,"rotation":0,"kind":{"type":"note"}},
                     {"center":[0,0],"scale":1,"rotation":0,"kind":{"type":"widget"}}]}"#;
        let old: SceneFile = serde_json::from_str(old).unwrap();
        assert!(old.links.is_empty() && old.items[0].title.is_empty());
        assert!(matches!(&old.items[0].kind, SavedKind::Note { text, color: None, size: None } if text.is_empty()));
        assert!(matches!(old.items[1].kind, SavedKind::Unsupported));
        assert!(old.files.is_empty());
        assert!(old.export_sets.is_empty() && old.export_set == 0);
        assert!(old.groups.is_empty() && old.items[0].group.is_none());
    }

    #[test]
    fn notes_and_files_round_trip() {
        let mut scene = SceneFile::new([0, 0, 0, 255], false, 32.0, ([0.0, 0.0], 1.0));
        let file = scene.add_file(&[0, 1, 2, 255]);
        let item = |kind| SavedItem {
            id: None,
            center: [0.0, 0.0],
            scale: 1.0,
            rotation: 0.0,
            flip_x: false,
            flip_y: false,
            title: String::new(),
            title_edge: 0,
            tag: None,
            group: None,
            kind,
        };
        scene.items.push(item(SavedKind::Note {
            text: "Line one\nline two".into(),
            color: Some([250, 230, 140, 255]),
            size: Some([260.0, 120.0]),
        }));
        scene.items.push(item(SavedKind::File { file, name: "a.bin".into(), size: None }));
        let bytes = to_bytes(&scene).unwrap();
        let (back, blobs) = from_bytes(&bytes).unwrap();
        assert!(back.files.is_empty() && back.images.is_empty());
        assert_eq!(blobs.files, vec![vec![0, 1, 2, 255]]);
        match &back.items[0].kind {
            SavedKind::Note { text, color, size } => {
                assert_eq!(text, "Line one\nline two");
                assert_eq!(*color, Some([250, 230, 140, 255]));
                assert_eq!(*size, Some([260.0, 120.0]));
            }
            _ => panic!("expected a note"),
        }
        assert!(matches!(&back.items[1].kind, SavedKind::File { file: 0, name, size: None } if name == "a.bin"));
        // Boards without attachments don't get an empty "files" list.
        let empty = SceneFile::new([0, 0, 0, 255], false, 32.0, ([0.0, 0.0], 1.0));
        assert!(!String::from_utf8(to_bytes(&empty).unwrap()).unwrap().contains("files"));
    }

    #[test]
    fn scene_names_and_locations() {
        assert!(is_scene_name("Case board.rifref"));
        assert!(is_scene_name("old.REFB"));
        assert!(!is_scene_name("photo.png"));
        assert!(!is_scene_name("rifref"));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let l = Location::File("/tmp/my.board.rifref".into());
            assert_eq!(l.file_name(), "my.board.rifref");
            assert_eq!(l.stem(), "my.board");
        }
    }

    #[test]
    fn export_sets_round_trip() {
        let mut scene = SceneFile::new([0, 0, 0, 255], false, 32.0, ([0.0, 0.0], 1.0));
        scene.export_sets.push(SavedExportSet {
            name: "Handout".into(),
            regions: vec![[0.0, 0.0, 100.0, 50.0], [10.0, 20.0, 30.0, 40.0]],
            options: export::Options {
                paper: export::Paper::A4,
                margin_mm: 10.0,
                max_dpi: None,
                background: false,
                links: false,
                groups: true,
            },
        });
        scene.export_set = 0;
        let json = serde_json::to_string(&scene).unwrap();
        let back: SceneFile = serde_json::from_str(&json).unwrap();
        let set = &back.export_sets[0];
        assert_eq!(set.name, "Handout");
        assert_eq!(set.regions[1], [10.0, 20.0, 30.0, 40.0]);
        assert_eq!(set.options.paper, export::Paper::A4);
        assert_eq!(set.options.max_dpi, None);
        assert!(!set.options.links);

        // Missing options fall back to the defaults.
        let partial = r#"{"name":"A","regions":[[0,0,1,1]],"options":{"paper":"letter"}}"#;
        let set: SavedExportSet = serde_json::from_str(partial).unwrap();
        assert_eq!(set.options.paper, export::Paper::Letter);
        assert_eq!(set.options.max_dpi, export::Options::default().max_dpi);
        assert!(set.options.links);
    }
}

/// A 3D model's look, by name, so unknown names from newer versions fall back to defaults.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedLook {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lighting: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub material: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub projection: String,
}
