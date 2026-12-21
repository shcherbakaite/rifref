//! Scene file format (`.rifref`): a JSON document with images embedded as base64.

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
    /// The border as [min_x, min_y, max_x, max_y].
    pub rect: [f32; 4],
    /// Room kept between the items and the border, in board pixels.
    #[serde(default)]
    pub pad: f32,
}

/// A connection between `items[from]` and `items[to]`.
#[derive(Serialize, Deserialize)]
pub struct SavedLink {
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

#[derive(Serialize, Deserialize)]
pub struct SavedItem {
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
    /// Any item type this version doesn't know (e.g. text notes from older boards);
    /// skipped on load.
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
            Location::Drive { name, .. } | Location::Upload { name } => name.clone(),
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

/// Parse the bytes of a `.rifref` file. Returns the scene plus the decoded (binary) image
/// blobs, with `scene.images` emptied.
pub fn from_bytes(data: &[u8]) -> Result<(SceneFile, Vec<Vec<u8>>), String> {
    let mut scene: SceneFile = serde_json::from_slice(data).map_err(|e| e.to_string())?;
    if scene.version > VERSION {
        return Err(format!("unsupported scene version {}", scene.version));
    }
    let blobs = std::mem::take(&mut scene.images)
        .iter()
        .map(|s| {
            base64::engine::general_purpose::STANDARD
                .decode(s)
                .map_err(|e| e.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((scene, blobs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_and_links_round_trip_and_stay_optional() {
        let mut scene = SceneFile::new([0, 0, 0, 255], false, 32.0, ([0.0, 0.0], 1.0));
        for title in ["Suspect", ""] {
            scene.items.push(SavedItem {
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
            "items":[{"center":[0,0],"scale":1,"rotation":0,"kind":{"type":"note"}}]}"#;
        let old: SceneFile = serde_json::from_str(old).unwrap();
        assert!(old.links.is_empty() && old.items[0].title.is_empty());
        assert!(old.export_sets.is_empty() && old.export_set == 0);
        assert!(old.groups.is_empty() && old.items[0].group.is_none());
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
