//! 3D models (STL) on the board: parsing, and a small software renderer that turns a mesh and
//! a camera into a picture. The board shows that picture like any image and renders it again
//! only when the camera moves, so a model costs nothing while it sits still.

/// File extensions loaded as 3D models.
pub const MODEL_EXTENSIONS: [&str; 1] = ["stl"];

/// Whether a file name has one of the `MODEL_EXTENSIONS`.
pub fn is_model_name(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| MODEL_EXTENSIONS.iter().any(|x| ext.eq_ignore_ascii_case(x)))
}

/// Largest triangle count accepted, to keep a hostile file from exhausting memory.
const MAX_TRIANGLES: usize = 20_000_000;

/// A triangle mesh, centered on the origin and scaled to fit the unit sphere.
pub struct Mesh {
    /// Three corners per triangle.
    pub positions: Vec<[f32; 3]>,
    /// One unit normal per triangle (computed from the corners, not taken from the file).
    pub normals: Vec<[f32; 3]>,
    /// Size of the model before it was scaled to fit, in file units (usually millimetres).
    pub extent: [f32; 3],
    /// Edges for the edge and wireframe displays, worked out the first time they're drawn.
    edges: std::sync::OnceLock<Edges>,
}

/// A mesh's edges, each once: all of them (wireframe), and the ones that show its shape
/// (outline and creases, for "shaded with edges").
struct Edges {
    all: Vec<[[f32; 3]; 2]>,
    feature: Vec<[[f32; 3]; 2]>,
}

impl Mesh {
    pub fn triangles(&self) -> usize {
        self.normals.len()
    }
}

/// Camera around a model: turned `yaw` around the vertical (Z) axis, tilted `pitch` towards
/// looking down from above, and moved in `zoom` times closer than the fitting distance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    /// How the model is drawn (kept with the camera, and saved with the board).
    pub look: Look,
}

impl Default for View {
    fn default() -> Self {
        Self {
            yaw: -35f32.to_radians(),
            pitch: 25f32.to_radians(),
            zoom: 1.0,
            look: Look::default(),
        }
    }
}

/// How a model's surface is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Display {
    #[default]
    Shaded,
    /// Shaded, with its outline and creases drawn as lines.
    Edges,
    /// Every triangle edge, no surface.
    Wireframe,
}

/// Where the light comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lighting {
    /// A key light from the upper left, with a soft rim.
    #[default]
    Studio,
    /// From the camera: faces turned towards you are brightest.
    Headlight,
    /// From the sky above the model, darker underneath.
    Top,
    /// No shading: one flat colour (a silhouette; with edges, a line drawing).
    Flat,
}

/// How depth shows: things further away smaller, or every part at the same scale (as in a
/// technical drawing, where parallel edges stay parallel).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Projection {
    #[default]
    Perspective,
    Orthographic,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Material {
    #[default]
    Grey,
    White,
    Clay,
    Blue,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Look {
    pub display: Display,
    pub lighting: Lighting,
    pub material: Material,
    pub projection: Projection,
}

impl Display {
    pub const ALL: [(Display, &'static str, &'static str); 3] = [
        (Display::Shaded, "Shaded", "shaded"),
        (Display::Edges, "Shaded with edges", "edges"),
        (Display::Wireframe, "Wireframe", "wireframe"),
    ];
}

impl Lighting {
    pub const ALL: [(Lighting, &'static str, &'static str); 4] = [
        (Lighting::Studio, "Studio", "studio"),
        (Lighting::Headlight, "Headlight", "headlight"),
        (Lighting::Top, "From above", "top"),
        (Lighting::Flat, "Flat (no shading)", "flat"),
    ];
}

impl Projection {
    pub const ALL: [(Projection, &'static str, &'static str); 2] = [
        (Projection::Perspective, "Perspective", "perspective"),
        (Projection::Orthographic, "Orthographic", "orthographic"),
    ];
}

impl Material {
    pub const ALL: [(Material, &'static str, &'static str); 5] = [
        (Material::Grey, "Grey", "grey"),
        (Material::White, "White", "white"),
        (Material::Clay, "Clay", "clay"),
        (Material::Blue, "Blue", "blue"),
        (Material::Dark, "Dark", "dark"),
    ];

    fn rgb(self) -> [f32; 3] {
        match self {
            Material::Grey => BASE,
            Material::White => [0.96, 0.96, 0.95],
            Material::Clay => [0.86, 0.60, 0.46],
            Material::Blue => [0.42, 0.60, 0.92],
            Material::Dark => [0.36, 0.38, 0.42],
        }
    }
}

/// The saved name of a look setting, and back (unknown names give the default).
pub fn look_name<T: Copy + PartialEq>(all: &[(T, &'static str, &'static str)], v: T) -> &'static str {
    all.iter().find(|x| x.0 == v).map_or("", |x| x.2)
}

pub fn look_from<T: Copy + Default>(all: &[(T, &'static str, &'static str)], name: &str) -> T {
    all.iter().find(|x| x.2 == name).map_or_else(T::default, |x| x.0)
}

/// Standard camera directions: name, yaw, pitch (degrees). Front looks along +Y, with Z up.
pub const STANDARD_VIEWS: [(&str, f32, f32); 7] = [
    ("Front", 0.0, 0.0),
    ("Back", 180.0, 0.0),
    ("Left", -90.0, 0.0),
    ("Right", 90.0, 0.0),
    ("Top", 0.0, 89.0),
    ("Bottom", 0.0, -89.0),
    ("Isometric", -45.0, 35.264),
];

impl View {
    /// Turn the camera by a drag of `dx`, `dy` (screen pixels).
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        const SPEED: f32 = 0.01;
        self.yaw = (self.yaw - dx * SPEED).rem_euclid(std::f32::consts::TAU);
        let limit = 89f32.to_radians();
        self.pitch = (self.pitch + dy * SPEED).clamp(-limit, limit);
    }

    pub fn zoom_by(&mut self, f: f32) {
        self.zoom = (self.zoom * f).clamp(0.2, 20.0);
    }

    /// Bit-exact identity, for knowing whether a picture shows this view.
    pub fn key(&self) -> [u32; 4] {
        let l = self.look;
        let look = l.display as u32 | (l.lighting as u32) << 4 | (l.material as u32) << 8 | (l.projection as u32) << 12;
        [self.yaw.to_bits(), self.pitch.to_bits(), self.zoom.to_bits(), look]
    }

    /// Look from one of `STANDARD_VIEWS`, keeping the zoom and the look.
    pub fn set_standard(&mut self, yaw_deg: f32, pitch_deg: f32) {
        self.yaw = yaw_deg.to_radians().rem_euclid(std::f32::consts::TAU);
        self.pitch = pitch_deg.to_radians();
        self.orbit(0.0, 0.0);
    }
}

// ------------------------------------------------------------------ parsing

/// Parse a binary or ASCII STL file.
pub fn parse_stl(bytes: &[u8]) -> Result<Mesh, String> {
    let tris = if is_binary_stl(bytes) {
        parse_binary(bytes)?
    } else if bytes.trim_ascii_start().starts_with(b"solid") {
        parse_ascii(bytes)?
    } else {
        return Err("not an STL file".into());
    };
    if tris.is_empty() {
        return Err("the model has no triangles".into());
    }
    Ok(normalize(tris))
}

/// Binary STL: an 80-byte header, a triangle count, then 50 bytes per triangle. Some binary
/// files start their header with "solid" too, so the size decides.
fn is_binary_stl(bytes: &[u8]) -> bool {
    if bytes.len() < 84 {
        return false;
    }
    let n = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as usize;
    n.checked_mul(50).and_then(|b| b.checked_add(84)) == Some(bytes.len())
}

fn parse_binary(bytes: &[u8]) -> Result<Vec<[[f32; 3]; 3]>, String> {
    let n = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as usize;
    if n > MAX_TRIANGLES {
        return Err(format!("too many triangles ({n})"));
    }
    let f = |o: usize| f32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
    Ok((0..n)
        .map(|t| {
            let base = 84 + t * 50 + 12; // skip the stored normal
            let v = |k: usize| {
                let o = base + k * 12;
                [f(o), f(o + 4), f(o + 8)]
            };
            [v(0), v(1), v(2)]
        })
        .collect())
}

fn parse_ascii(bytes: &[u8]) -> Result<Vec<[[f32; 3]; 3]>, String> {
    let text = String::from_utf8_lossy(bytes);
    let mut tris = Vec::new();
    let mut corners: Vec<[f32; 3]> = Vec::with_capacity(3);
    let mut words = text.split_ascii_whitespace();
    while let Some(w) = words.next() {
        if w.eq_ignore_ascii_case("vertex") {
            let mut v = [0.0; 3];
            for c in &mut v {
                *c = words
                    .next()
                    .and_then(|s| s.parse().ok())
                    .ok_or("bad vertex in ASCII STL")?;
            }
            corners.push(v);
        } else if w.eq_ignore_ascii_case("endfacet") {
            // Facets with more corners are fanned into triangles.
            for i in 1..corners.len().saturating_sub(1) {
                tris.push([corners[0], corners[i], corners[i + 1]]);
            }
            corners.clear();
            if tris.len() > MAX_TRIANGLES {
                return Err("too many triangles".into());
            }
        }
    }
    Ok(tris)
}

/// Drop broken triangles, center the model and scale it into the unit sphere.
fn normalize(tris: Vec<[[f32; 3]; 3]>) -> Mesh {
    let tris: Vec<_> = tris
        .into_iter()
        .filter(|t| t.iter().flatten().all(|c| c.is_finite()))
        .collect();
    let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for p in tris.iter().flatten() {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let center = [0, 1, 2].map(|k| (lo[k] + hi[k]) * 0.5);
    let radius = tris
        .iter()
        .flatten()
        .map(|p| len(sub(*p, center)))
        .fold(0.0f32, f32::max)
        .max(f32::MIN_POSITIVE);
    let mut positions = Vec::with_capacity(tris.len() * 3);
    let mut normals = Vec::with_capacity(tris.len());
    for t in &tris {
        let p = t.map(|c| scale(sub(c, center), 1.0 / radius));
        let n = cross(sub(p[1], p[0]), sub(p[2], p[0]));
        let l = len(n);
        normals.push(if l > 0.0 { scale(n, 1.0 / l) } else { [0.0, 0.0, 1.0] });
        positions.extend(p);
    }
    let extent = if tris.is_empty() { [0.0; 3] } else { [0, 1, 2].map(|k| hi[k] - lo[k]) };
    Mesh { positions, normals, extent, edges: Default::default() }
}

/// Faces meeting at more than this angle make a crease that "shaded with edges" draws.
const CREASE_COS: f32 = 0.87; // about 30 degrees

impl Mesh {
    fn edges(&self) -> &Edges {
        self.edges.get_or_init(|| {
            use std::collections::HashMap;
            // Corners are matched by position (STL stores each triangle separately).
            let q = |p: [f32; 3]| p.map(|c| (c * 1.0e5).round() as i64);
            // Per edge: its corners, the first face's normal, faces seen, and whether it's a crease.
            let mut map: HashMap<([i64; 3], [i64; 3]), ([[f32; 3]; 2], [f32; 3], u32, bool)> = HashMap::new();
            for (t, n) in self.normals.iter().enumerate() {
                for k in 0..3 {
                    let (a, b) = (self.positions[t * 3 + k], self.positions[t * 3 + (k + 1) % 3]);
                    let (qa, qb) = (q(a), q(b));
                    if qa == qb {
                        continue;
                    }
                    let key = if qa < qb { (qa, qb) } else { (qb, qa) };
                    let e = map.entry(key).or_insert(([a, b], *n, 0, false));
                    if e.2 > 0 && dot(e.1, *n).abs() < CREASE_COS {
                        e.3 = true;
                    }
                    e.2 += 1;
                }
            }
            let mut all = Vec::with_capacity(map.len());
            let mut feature = Vec::new();
            for (_, (ends, _, faces, crease)) in map {
                if crease || faces == 1 {
                    feature.push(ends);
                }
                all.push(ends);
            }
            Edges { all, feature }
        })
    }
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn len(a: [f32; 3]) -> f32 {
    dot(a, a).sqrt()
}

// ---------------------------------------------------------------- rendering

/// Vertical field of view of the camera.
const FOV: f32 = 30.0 * std::f32::consts::PI / 180.0;
/// Room left around the fitted model.
const MARGIN: f32 = 1.08;
const BASE: [f32; 3] = [0.80, 0.82, 0.86];

/// Render `mesh` from `view` into a square RGBA picture `side` pixels wide, with a transparent
/// background. `samples` > 1 supersamples (per axis) to smooth the edges.
pub fn render(mesh: &Mesh, view: View, side: u32, samples: u32) -> image::RgbaImage {
    let side = side.max(1);
    // Supersampling stops at 2048 pixels a side, to bound memory.
    let samples = samples.clamp(1, 4).min((2048 / side).max(1));
    let n = (side * samples) as usize;
    let (color, depth) = rasterize(mesh, view, n, samples as f32);
    let mut out = image::RgbaImage::new(side, side);
    let s = samples as usize;
    let k = 1.0 / (s * s) as f32;
    for (x, y, px) in out.enumerate_pixels_mut() {
        // Average premultiplied colour so the edges blend into the transparent background.
        let mut acc = [0.0f32; 4];
        for dy in 0..s {
            for dx in 0..s {
                let i = (y as usize * s + dy) * n + x as usize * s + dx;
                if depth[i] < f32::INFINITY {
                    let c = color[i];
                    acc[0] += c[0] as f32;
                    acc[1] += c[1] as f32;
                    acc[2] += c[2] as f32;
                    acc[3] += 1.0;
                }
            }
        }
        let a = acc[3] * k;
        *px = if acc[3] > 0.0 {
            let c = |v: f32| (v / acc[3]).round().clamp(0.0, 255.0) as u8;
            image::Rgba([c(acc[0]), c(acc[1]), c(acc[2]), (a * 255.0).round() as u8])
        } else {
            image::Rgba([0, 0, 0, 0])
        };
    }
    out
}

/// Shaded colour and depth of each pixel of an `n` x `n` picture (depth infinite where
/// nothing was drawn).
fn rasterize(mesh: &Mesh, view: View, n: usize, line_px: f32) -> (Vec<[u8; 3]>, Vec<f32>) {
    let mut color = vec![[0u8; 3]; n * n];
    let mut depth = vec![f32::INFINITY; n * n];
    let (sy, cy) = view.yaw.sin_cos();
    let (sp, cp) = view.pitch.sin_cos();
    // Model -> camera: turn around Z, then tilt around X. Camera space: x right, z up,
    // y away from the camera.
    let to_cam = |p: [f32; 3]| {
        let (x, y) = (p[0] * cy - p[1] * sy, p[0] * sy + p[1] * cy);
        [x, y * cp - p[2] * sp, y * sp + p[2] * cp]
    };
    let dist = MARGIN / (FOV * 0.5).sin() / view.zoom.max(0.01);
    let f = 1.0 / (FOV * 0.5).tan();
    let half = n as f32 * 0.5;
    let near = 0.02;
    // A key light from the upper left of the camera, and a soft fill from below.
    let light = {
        let l = [-0.45, -0.75, 0.55];
        scale(l, 1.0 / len(l))
    };
    let look = view.look;
    let base = look.material.rgb();
    // Orthographic: every point at the scale perspective gives the model's centre, so the
    // model keeps its size when switching. Nothing is too near the camera then.
    let ortho = look.projection == Projection::Orthographic;
    let project = |p: [f32; 3]| {
        let c = to_cam(p);
        let d = c[1] + dist;
        let k = f / if ortho { dist } else { d } * half;
        (ortho || d >= near).then(|| [half + c[0] * k, half - c[2] * k, d])
    };
    if look.display == Display::Wireframe {
        // Nearer lines brighter, so the front of the model reads.
        for [a, b] in &mesh.edges().all {
            let (Some(a), Some(b)) = (project(*a), project(*b)) else { continue };
            draw_line(&mut color, &mut depth, n, a, b, line_px, None, |d| {
                let t = ((d - dist + 1.0) * 0.5).clamp(0.0, 1.0);
                base.map(|c| ((c * (1.0 - 0.6 * t)).clamp(0.0, 1.0) * 255.0).round() as u8)
            });
        }
        return (color, depth);
    }
    for (t, normal) in mesh.normals.iter().enumerate() {
        let mut pts = [[0.0f32; 3]; 3];
        let mut clipped = false;
        for (k, pt) in pts.iter_mut().enumerate() {
            let Some(p) = project(mesh.positions[t * 3 + k]) else {
                clipped = true;
                break;
            };
            *pt = p;
        }
        if clipped {
            continue;
        }
        // Two-sided lighting: STL files often have inconsistent winding.
        let nc = to_cam(*normal);
        let shade = match look.lighting {
            Lighting::Studio => {
                let lambert = dot(nc, light).abs();
                let rim = (1.0 - nc[1].abs()).powi(3) * 0.15;
                0.22 + 0.7 * lambert + rim
            }
            Lighting::Headlight => 0.18 + 0.82 * nc[1].abs(),
            // A sky above and darker ground: uses the model's up (Z), in either winding.
            Lighting::Top => 0.3 + 0.7 * (0.5 + 0.5 * normal[2] * nc[1].signum() * -1.0).clamp(0.0, 1.0),
            Lighting::Flat => 0.92,
        };
        let rgb = base.map(|b| ((b * shade).clamp(0.0, 1.0) * 255.0).round() as u8);

        let [a, b, c] = pts;
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if area.abs() < 1e-12 {
            continue;
        }
        let x0 = a[0].min(b[0]).min(c[0]).floor().max(0.0) as usize;
        let x1 = (a[0].max(b[0]).max(c[0]).ceil() as isize).min(n as isize - 1);
        let y0 = a[1].min(b[1]).min(c[1]).floor().max(0.0) as usize;
        let y1 = (a[1].max(b[1]).max(c[1]).ceil() as isize).min(n as isize - 1);
        if x1 < x0 as isize || y1 < y0 as isize {
            continue;
        }
        let inv = 1.0 / area;
        for y in y0..=y1 as usize {
            let py = y as f32 + 0.5;
            for x in x0..=x1 as usize {
                let px = x as f32 + 0.5;
                let w0 = ((b[0] - px) * (c[1] - py) - (b[1] - py) * (c[0] - px)) * inv;
                let w1 = ((c[0] - px) * (a[1] - py) - (c[1] - py) * (a[0] - px)) * inv;
                let w2 = 1.0 - w0 - w1;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let d = w0 * a[2] + w1 * b[2] + w2 * c[2];
                let i = y * n + x;
                if d < depth[i] {
                    depth[i] = d;
                    color[i] = rgb;
                }
            }
        }
    }
    if look.display == Display::Edges {
        let ink = if look.material == Material::Dark { [200, 205, 215] } else { [34, 38, 46] };
        for [a, b] in &mesh.edges().feature {
            let (Some(a), Some(b)) = (project(*a), project(*b)) else { continue };
            draw_line(&mut color, &mut depth, n, a, b, line_px, Some(0.004), |_| ink);
        }
    }
    (color, depth)
}

/// Draw a line between screen points `a`, `b` (x, y, depth) about `width` pixels wide.
/// With `bias`, only where it isn't hidden behind the surface already drawn (the bias, a
/// fraction of the depth, lets lines on the surface show); without, nearer lines win.
#[allow(clippy::too_many_arguments)]
fn draw_line(
    color: &mut [[u8; 3]],
    depth: &mut [f32],
    n: usize,
    a: [f32; 3],
    b: [f32; 3],
    width: f32,
    bias: Option<f32>,
    rgb: impl Fn(f32) -> [u8; 3],
) {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let steps = dx.abs().max(dy.abs()).ceil().max(1.0);
    if !steps.is_finite() || steps > (n * 4) as f32 {
        return;
    }
    let r = ((width - 1.0) * 0.5).max(0.0).round() as isize;
    let steps = steps as usize;
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let (x, y, d) = (a[0] + dx * t, a[1] + dy * t, a[2] + (b[2] - a[2]) * t);
        let (cx, cy) = (x.floor() as isize, y.floor() as isize);
        for oy in -r..=r {
            for ox in -r..=r {
                let (px, py) = (cx + ox, cy + oy);
                if px < 0 || py < 0 || px >= n as isize || py >= n as isize {
                    continue;
                }
                let i = py as usize * n + px as usize;
                let shown = match bias {
                    Some(k) => d <= depth[i] * (1.0 + k) || depth[i] == f32::INFINITY,
                    None => d < depth[i],
                };
                if shown {
                    if bias.is_none() || depth[i] == f32::INFINITY {
                        depth[i] = d;
                    }
                    color[i] = rgb(d);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unit cube as a binary STL (12 triangles), offset and scaled to check normalizing.
    fn cube_stl() -> Vec<u8> {
        let v = |x: f32, y: f32, z: f32| [x * 10.0 + 100.0, y * 10.0, z * 10.0];
        let faces = [
            [[0, 0, 0], [1, 0, 0], [1, 1, 0], [0, 1, 0]],
            [[0, 0, 1], [1, 0, 1], [1, 1, 1], [0, 1, 1]],
            [[0, 0, 0], [1, 0, 0], [1, 0, 1], [0, 0, 1]],
            [[0, 1, 0], [1, 1, 0], [1, 1, 1], [0, 1, 1]],
            [[0, 0, 0], [0, 1, 0], [0, 1, 1], [0, 0, 1]],
            [[1, 0, 0], [1, 1, 0], [1, 1, 1], [1, 0, 1]],
        ];
        let mut out = vec![0u8; 80];
        out.extend(12u32.to_le_bytes());
        for f in faces {
            let p = f.map(|c| v(c[0] as f32, c[1] as f32, c[2] as f32));
            for t in [[p[0], p[1], p[2]], [p[0], p[2], p[3]]] {
                out.extend([0u8; 12]);
                for c in t {
                    for k in c {
                        out.extend(k.to_le_bytes());
                    }
                }
                out.extend([0u8; 2]);
            }
        }
        out
    }

    #[test]
    fn binary_and_ascii_stl_parse_and_fit_the_unit_sphere() {
        let mesh = parse_stl(&cube_stl()).unwrap();
        assert_eq!(mesh.triangles(), 12);
        assert_eq!(mesh.extent, [10.0, 10.0, 10.0]);
        let r = mesh.positions.iter().map(|p| len(*p)).fold(0.0, f32::max);
        assert!((r - 1.0).abs() < 1e-5);
        assert!(mesh.normals.iter().all(|n| (len(*n) - 1.0).abs() < 1e-5));

        let ascii = "solid t\n facet normal 0 0 1\n  outer loop\n   vertex 0 0 0\n   vertex 1 0 0\n   \
                     vertex 0 1 0\n  endloop\n endfacet\nendsolid t\n";
        let mesh = parse_stl(ascii.as_bytes()).unwrap();
        assert_eq!(mesh.triangles(), 1);
        assert!(parse_stl(b"hello").is_err());
        assert!(parse_stl(b"solid empty\nendsolid empty\n").is_err());
        // A binary file whose header starts with "solid" is still read as binary.
        let mut b = cube_stl();
        b[..5].copy_from_slice(b"solid");
        assert_eq!(parse_stl(&b).unwrap().triangles(), 12);
        assert!(is_model_name("Part.STL") && !is_model_name("part.obj"));
    }

    #[test]
    fn renders_the_model_in_the_middle_on_a_transparent_background() {
        let mesh = parse_stl(&cube_stl()).unwrap();
        let img = render(&mesh, View::default(), 64, 2);
        assert_eq!(img.dimensions(), (64, 64));
        assert_eq!(img.get_pixel(0, 0)[3], 0);
        let mid = img.get_pixel(32, 32);
        assert_eq!(mid[3], 255);
        assert!(mid[0] > 40);
        // Turning the camera changes the picture; the same view gives the same one.
        let mut v = View::default();
        assert_eq!(render(&mesh, v, 32, 1), render(&mesh, v, 32, 1));
        v.orbit(60.0, 0.0);
        assert_ne!(render(&mesh, v, 32, 1), render(&mesh, View::default(), 32, 1));
        // Zooming in fills more of the picture.
        let cover = |v: View| render(&mesh, v, 32, 1).pixels().filter(|p| p[3] > 0).count();
        let mut close = View::default();
        close.zoom_by(2.0);
        assert!(cover(close) > cover(View::default()));
    }

    #[test]
    fn display_modes_draw_surfaces_lines_and_edges() {
        let mesh = parse_stl(&cube_stl()).unwrap();
        let covered = |img: &image::RgbaImage| img.pixels().filter(|p| p[3] > 0).count();
        let dark = |img: &image::RgbaImage| img.pixels().filter(|p| p[3] > 0 && p[0] < 60).count();
        let mut v = View::default();
        let shaded = render(&mesh, v, 96, 1);
        v.look.display = Display::Wireframe;
        let wire = render(&mesh, v, 96, 1);
        v.look.display = Display::Edges;
        let edges = render(&mesh, v, 96, 1);
        assert!(covered(&wire) > 0 && covered(&wire) < covered(&shaded) / 2, "wireframe is lines only");
        // The outline may add a pixel around the silhouette, nothing more.
        assert!((covered(&shaded)..covered(&shaded) * 11 / 10).contains(&covered(&edges)));
        assert!(dark(&edges) > dark(&shaded) + 50, "edges are drawn dark");
        // A cube's 12 crease edges are features; its face diagonals are not.
        assert_eq!(mesh.edges().feature.len(), 12);
        assert_eq!(mesh.edges().all.len(), 18);
        for (l, _, _) in Lighting::ALL {
            v.look.lighting = l;
            assert!(covered(&render(&mesh, v, 48, 1)) > 0);
        }
    }

    #[test]
    fn orthographic_keeps_far_and_near_ends_the_same_size() {
        // A long bar seen end-on at an angle: in perspective its near end looks bigger.
        let tri = |a: [f32; 3], b: [f32; 3], c: [f32; 3]| [a, b, c];
        let mut positions = Vec::new();
        for y in [-1.0f32, 1.0] {
            // A small square at each end of the bar (two triangles).
            let (a, b, c, d) = ([-0.1, y, -0.1], [0.1, y, -0.1], [0.1, y, 0.1], [-0.1, y, 0.1]);
            positions.extend(tri(a, b, c));
            positions.extend(tri(a, c, d));
        }
        let mut stl = String::from("solid bar\n");
        for t in positions.chunks(3) {
            stl += "facet normal 0 0 0\nouter loop\n";
            for p in t {
                stl += &format!("vertex {} {} {}\n", p[0], p[1], p[2]);
            }
            stl += "endloop\nendfacet\n";
        }
        stl += "endsolid bar\n";
        let mesh = parse_stl(stl.as_bytes()).unwrap();
        let mut v = View::default();
        v.set_standard(0.0, 0.0); // looking along +Y: the ends straight behind each other
        v.look.lighting = Lighting::Flat;
        let width = |img: &image::RgbaImage| img.enumerate_pixels().filter(|p| p.2[3] > 0).map(|p| p.0).max().unwrap()
            - img.enumerate_pixels().filter(|p| p.2[3] > 0).map(|p| p.0).min().unwrap();
        let persp = render(&mesh, v, 200, 1);
        v.look.projection = Projection::Orthographic;
        let ortho = render(&mesh, v, 200, 1);
        // Perspective shows the near square (much) bigger than the far one would be;
        // orthographic shows both the same, between the two.
        assert!(width(&persp) > width(&ortho) + 5, "{} vs {}", width(&persp), width(&ortho));
        assert_ne!(v.key(), { let mut p = v; p.look.projection = Projection::Perspective; p.key() });
    }

    #[test]
    fn looks_save_by_name_and_unknown_names_fall_back() {
        assert_eq!(look_from(&Display::ALL, look_name(&Display::ALL, Display::Wireframe)), Display::Wireframe);
        assert_eq!(look_from(&Lighting::ALL, "neon"), Lighting::Studio);
    }

    #[test]
    fn orbit_keeps_the_camera_off_the_poles() {
        let mut v = View::default();
        v.orbit(0.0, 10_000.0);
        assert!(v.pitch < std::f32::consts::FRAC_PI_2);
        v.orbit(0.0, -20_000.0);
        assert!(v.pitch > -std::f32::consts::FRAC_PI_2);
        v.zoom_by(1000.0);
        assert_eq!(v.zoom, 20.0);
    }
}

