//! Shared, bit-preserving CPU reference for both geometry backends.
//! Keep the f64 operation order and the integer output contracts unchanged.
use crate::Pinhole;
use image::{ImageBuffer, Luma};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Invalid(String),
    Cancelled,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::Invalid(message) => f.write_str(message),
            Self::Cancelled => f.write_str("Cancelled"),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
pub type Result<T> = std::result::Result<T, Error>;
pub fn invalid(message: &str) -> Error {
    Error::Invalid(message.into())
}
fn unsupported(message: impl Into<String>) -> Error {
    Error::Invalid(message.into())
}
pub fn cancelled(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}
pub fn image_error(error: image::ImageError) -> Error {
    match error {
        image::ImageError::IoError(error) => Error::Io(error),
        other => invalid(&other.to_string()),
    }
}
pub type V3 = [f64; 3];
pub type M3 = [V3; 3];
pub type Depth = ImageBuffer<Luma<u16>, Vec<u16>>;
pub const RECORD_BYTES: usize = 9;
pub const MAX_HEADER_BYTES: usize = 1024 * 1024;
pub const RELIABLE_CONFIDENCE: f64 = 0.4;
pub const SMOOTHNESS: f64 = 1.05;
pub const FREE_CONFLICT: f64 = 0.08;
pub const FREE_AGREEMENT: f64 = 0.05;
pub const FREE_BACK_PROJECTION: f64 = 2.5;
pub const MIN_DENOMINATOR: f64 = 1e-9;
pub const CULL_NEAR_PLANE: f64 = 1e-6;
pub const CULL_EMPTY: f64 = 0.90;
pub const CULL_SURFACE: f64 = 1.10;
pub fn free_cosines() -> (f64, f64) {
    (1.5_f64.to_radians().cos(), 20_f64.to_radians().cos())
}
pub fn independent_cosine() -> f64 {
    5.0_f64.to_radians().cos()
}
pub fn independent_pair(a: V3, b: V3, cosine: f64) -> bool {
    let denom = norm(a) * norm(b);
    denom > 0.0 && dot(a, b) <= cosine * denom
}

pub fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn norm(a: V3) -> f64 {
    dot(a, a).sqrt()
}
pub fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}
fn add(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] + b[i])
}
pub fn mul(a: V3, k: f64) -> V3 {
    a.map(|v| v * k)
}
pub fn mat_vec(m: M3, v: V3) -> V3 {
    m.map(|r| dot(r, v))
}
pub fn transpose(m: M3) -> M3 {
    std::array::from_fn(|i| std::array::from_fn(|j| m[j][i]))
}
pub fn quaternion_matrix([w, x, y, z]: [f64; 4]) -> Result<M3> {
    let n = (w * w + x * x + y * y + z * z).sqrt();
    if n <= 0.0 || !n.is_finite() {
        return Err(invalid("Invalid Gaussian or camera rotation"));
    }
    let (w, x, y, z) = (w / n, x / n, y / n, z / n);
    Ok([
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - z * w),
            2.0 * (x * z + y * w),
        ],
        [
            2.0 * (x * y + z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - x * w),
        ],
        [
            2.0 * (x * z - y * w),
            2.0 * (y * z + x * w),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ])
}

#[derive(Debug, Clone)]
pub struct View {
    pub name: String,
    pub camera: Pinhole,
    pub rotation: M3,
    pub center: V3,
}

impl View {
    pub fn depth_name(&self) -> PathBuf {
        Path::new(&self.name).with_extension("png")
    }
    pub fn key(&self) -> String {
        format!("images/{}", self.name)
    }
    pub(crate) fn world(&self, ray: V3, z: f64) -> V3 {
        add(self.center, mul(mat_vec(transpose(self.rotation), ray), z))
    }
    pub(crate) fn ray(&self, x: f64, y: f64) -> V3 {
        [
            (x - self.camera.cx) / self.camera.fx,
            (y - self.camera.cy) / self.camera.fy,
            1.0,
        ]
    }
    pub(crate) fn project(&self, xyz: V3) -> [f64; 2] {
        [
            xyz[0] / xyz[2] * self.camera.fx + self.camera.cx,
            xyz[1] / xyz[2] * self.camera.fy + self.camera.cy,
        ]
    }
    pub fn camera_point(&self, point: V3) -> V3 {
        mat_vec(self.rotation, sub(point, self.center))
    }
}

pub fn read_depth(path: &Path) -> Result<Depth> {
    match image::ImageReader::open(path)?
        .with_guessed_format()?
        .decode()
        .map_err(image_error)?
    {
        image::DynamicImage::ImageLuma16(depth) if depth.width() > 0 && depth.height() > 0 => {
            Ok(depth)
        }
        _ => Err(invalid("Expected 16-bit geometry depth PNG")),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Calibration {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erp_parent: Option<u32>,
    pub scale: f64,
    pub confidence: f64,
    pub points: usize,
    pub coverage: f64,
    pub check_error: Option<f64>,
}

pub fn calibration_valid(c: Calibration) -> bool {
    c.scale.is_finite()
        && c.scale > 0.0
        && c.confidence.is_finite()
        && (0.0..=1.0).contains(&c.confidence)
}

/// Face count is not viewpoint count. The per-point parallax check still
/// decides independence between different (possibly co-located) exposures.
pub fn multiple_reliable_sources<'a>(cal: impl IntoIterator<Item = &'a Calibration>) -> bool {
    let mut entries = cal
        .into_iter()
        .filter(|c| calibration_valid(**c) && c.confidence >= RELIABLE_CONFIDENCE);
    let Some(first) = entries.next() else {
        return false;
    };
    entries.any(|other| first.erp_parent.is_none() || other.erp_parent != first.erp_parent)
}

pub fn neighborhood(raw: &Depth, p: [f64; 2]) -> Option<(u16, u16)> {
    if !p[0].is_finite()
        || !p[1].is_finite()
        || p[0] < 0.0
        || p[1] < 0.0
        || p[0] >= raw.width() as f64
        || p[1] >= raw.height() as f64
    {
        return None;
    }
    let (x, y) = (p[0] as u32, p[1] as u32);
    let mut lo = u16::MAX;
    let mut hi = 0;
    for yy in y.saturating_sub(1)..=(y + 1).min(raw.height() - 1) {
        for xx in x.saturating_sub(1)..=(x + 1).min(raw.width() - 1) {
            let v = raw.get_pixel(xx, yy)[0];
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    Some((lo, hi))
}

pub struct Grid {
    pub raw: Depth,
    pub valid: Vec<bool>,
}
impl Grid {
    pub fn new(view: &View, depth: &Depth, cal: Calibration) -> Self {
        let (w, h) = (
            view.camera.width.div_ceil(4),
            view.camera.height.div_ceil(4),
        );
        let raw = ImageBuffer::from_fn(w, h, |x, y| {
            *depth.get_pixel(
                ((4.0 * x as f64 + 0.5) * depth.width() as f64 / view.camera.width as f64) as u32,
                ((4.0 * y as f64 + 0.5) * depth.height() as f64 / view.camera.height as f64) as u32,
            )
        });
        let valid = raw
            .enumerate_pixels()
            .map(|(x, y, _)| {
                let (lo, hi) = neighborhood(&raw, [x as f64, y as f64]).unwrap();
                cal.confidence >= RELIABLE_CONFIDENCE
                    && lo > 0
                    && hi < u16::MAX
                    && hi as f64 <= SMOOTHNESS * lo as f64
            })
            .collect();
        Self { raw, valid }
    }
    fn bytes(&self) -> usize {
        self.raw.as_raw().len() * 3
    }
}

/// Bounded decoded-map cache, to keep the all-view consistency test exact.
pub struct GridCache {
    entries: VecDeque<(usize, Arc<Grid>)>,
    bytes: usize,
    limit: usize,
}
impl Default for GridCache {
    fn default() -> Self {
        Self::with_limit(128 * 1024 * 1024)
    }
}
impl GridCache {
    pub fn with_limit(limit: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
            limit,
        }
    }
    pub fn get(
        &mut self,
        i: usize,
        views: &[View],
        cal: &BTreeMap<String, Calibration>,
        dataset: &Path,
    ) -> Result<Arc<Grid>> {
        if let Some(index) = self.entries.iter().position(|(id, _)| *id == i) {
            let entry = self.entries.remove(index).unwrap();
            let grid = entry.1.clone();
            self.entries.push_back(entry);
            return Ok(grid);
        }
        let depth = read_depth(&dataset.join("depths").join(views[i].depth_name()))?;
        let grid = Arc::new(Grid::new(&views[i], &depth, cal[&views[i].key()]));
        while self.bytes.saturating_add(grid.bytes()) > self.limit {
            if let Some((_, old)) = self.entries.pop_front() {
                self.bytes -= old.bytes();
            } else {
                break;
            }
        }
        self.bytes += grid.bytes();
        self.entries.push_back((i, grid.clone()));
        Ok(grid)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FreeVote {
    Unknown,
    Support,
    Conflict,
}

// Fast path for `dx.hypot(dy) <= FREE_BACK_PROJECTION` (2.5; 2.5^2 = 6.25).
// The [6.24, 6.26] band leaves >1e12 f64 ULPs of slack on both sides of 6.25,
// so overflow/underflow cannot misclassify; boundary and NaN values fall back
// to libm `hypot`.
#[inline]
fn within_back_projection(dx: f64, dy: f64) -> bool {
    let d2 = dx * dx + dy * dy;
    if d2 < 6.24 {
        true
    } else if d2 > 6.26 {
        false
    } else {
        dx.hypot(dy) <= FREE_BACK_PROJECTION
    }
}

/// Source-pixel values shared across all neighbor views in `free_pair`.
pub(crate) struct FreeSource {
    x: f64,
    y: f64,
    ray_world: V3,
    world: V3,
    ray_norm: f64,
}

impl FreeSource {
    #[inline]
    pub(crate) fn new(
        view: &View,
        view_t: M3,
        raw_depth: u16,
        source_cal: Calibration,
        px: usize,
        py: usize,
    ) -> Self {
        let (x, y) = (4.0 * px as f64 + 0.5, 4.0 * py as f64 + 0.5);
        let ray = view.ray(x, y);
        let z = raw_depth as f64 * source_cal.scale / 65535.0;
        let ray_world = mat_vec(view_t, ray);
        let world = add(view.center, mul(ray_world, z));
        Self {
            x,
            y,
            ray_world,
            world,
            ray_norm: -1.0,
        }
    }

    #[inline]
    fn ray_norm(&mut self) -> f64 {
        if self.ray_norm < 0.0 {
            self.ray_norm = norm(self.ray_world);
        }
        self.ray_norm
    }
}

/// View-pair invariants shared across all source pixels in `free_pair`.
pub(crate) struct FreeNeighbor<'a> {
    other: &'a View,
    neighbor: &'a Grid,
    other_cal: Calibration,
    other_scale: f64,
    center_delta: V3,
    width: usize,
    width_f: f64,
    height_f: f64,
}

impl<'a> FreeNeighbor<'a> {
    #[inline]
    pub(crate) fn new(
        view: &View,
        source_cal: Calibration,
        other: &'a View,
        neighbor: &'a Grid,
        other_cal: Calibration,
    ) -> Option<Self> {
        if (source_cal.erp_parent.is_some() && source_cal.erp_parent == other_cal.erp_parent)
            || other_cal.confidence < RELIABLE_CONFIDENCE
        {
            return None;
        }
        let (w, h) = (neighbor.raw.width(), neighbor.raw.height());
        Some(Self {
            other,
            neighbor,
            other_cal,
            other_scale: other_cal.scale / 65535.0,
            center_delta: sub(other.center, view.center),
            width: w as usize,
            width_f: w as f64,
            height_f: h as f64,
        })
    }
}

#[inline]
pub(crate) fn eval_free_pair(
    view: &View,
    src: &mut FreeSource,
    nb: &FreeNeighbor<'_>,
    (cos_min, cos_max): (f64, f64),
) -> FreeVote {
    let vec = sub(src.world, nb.other.center);
    let cam_z = dot(nb.other.rotation[2], vec);
    if cam_z <= 0.0 {
        return FreeVote::Unknown;
    }
    let camera = [
        dot(nb.other.rotation[0], vec),
        dot(nb.other.rotation[1], vec),
        cam_z,
    ];
    let uv = nb.other.project(camera);
    let xx = ((uv[0] - 0.5) / 4.0).round_ties_even();
    let yy = ((uv[1] - 0.5) / 4.0).round_ties_even();
    if !(xx >= 0.0 && yy >= 0.0 && xx < nb.width_f && yy < nb.height_f) {
        return FreeVote::Unknown;
    }
    let index = yy as usize * nb.width + xx as usize;
    if !nb.neighbor.valid[index] {
        return FreeVote::Unknown;
    }
    let cosine = dot(src.ray_world, vec) / (src.ray_norm() * norm(vec)).max(MIN_DENOMINATOR);
    if !(cosine < cos_min && cosine > cos_max) {
        return FreeVote::Unknown;
    }
    let observed = nb.neighbor.raw.as_raw()[index] as f64 * nb.other_scale;
    let err = (observed - cam_z).abs() / cam_z.max(MIN_DENOMINATOR);
    if err > FREE_CONFLICT {
        return FreeVote::Conflict;
    }
    if err <= FREE_AGREEMENT && owns_positive(nb.other_cal, camera) {
        let back_world = add(mul(vec, observed / cam_z), nb.center_delta);
        let back_z = dot(view.rotation[2], back_world);
        if back_z > 0.0 {
            let back = [
                dot(view.rotation[0], back_world),
                dot(view.rotation[1], back_world),
                back_z,
            ];
            let p = view.project(back);
            if within_back_projection(p[0] - src.x, p[1] - src.y) {
                return FreeVote::Support;
            }
        }
    }
    FreeVote::Unknown
}

/// Exact reference for one view pair, also used for GPU boundary correction.
#[allow(clippy::too_many_arguments)]
pub fn free_pair(
    view: &View,
    grid: &Grid,
    source_cal: Calibration,
    other: &View,
    neighbor: &Grid,
    other_cal: Calibration,
    idx: usize,
    cosines: (f64, f64),
) -> FreeVote {
    if !grid.valid[idx] {
        return FreeVote::Unknown;
    }
    let Some(nb) = FreeNeighbor::new(view, source_cal, other, neighbor, other_cal) else {
        return FreeVote::Unknown;
    };
    let w = grid.raw.width() as usize;
    let mut src = FreeSource::new(
        view,
        transpose(view.rotation),
        grid.raw.as_raw()[idx],
        source_cal,
        idx % w,
        idx / w,
    );
    eval_free_pair(view, &mut src, &nb, cosines)
}

pub fn write_free_map(grid: &Grid, votes: &[u8], conflict: &[bool], path: &Path) -> Result<()> {
    let mask = ImageBuffer::<Luma<u16>, Vec<u16>>::from_vec(
        grid.raw.width(),
        grid.raw.height(),
        grid.raw
            .as_raw()
            .iter()
            .enumerate()
            .map(|(i, v)| {
                if grid.valid[i] && votes[i] >= 2 && !conflict[i] {
                    *v
                } else {
                    0
                }
            })
            .collect(),
    )
    .ok_or_else(|| invalid("Invalid free-space map"))?;
    std::fs::create_dir_all(
        path.parent()
            .ok_or_else(|| invalid("Missing free-space parent"))?,
    )?;
    mask.save(path).map_err(image_error)?;
    OpenOptions::new().write(true).open(path)?.sync_all()?;
    Ok(())
}

pub fn free_space_maps(
    views: &[View],
    cal: &BTreeMap<String, Calibration>,
    dataset: &Path,
    destination: &Path,
    cancel: &CancellationToken,
    mut report: impl FnMut(usize, usize),
) -> Result<()> {
    std::fs::create_dir_all(destination)?;
    let mut cache = GridCache::default();
    let cosines = free_cosines();
    for (i, view) in views.iter().enumerate() {
        cancelled(cancel)?;
        let grid = cache.get(i, views, cal, dataset)?;
        let source_cal = cal[&view.key()];
        let n = grid.valid.len();
        let mut votes = vec![0u8; n];
        let mut conflict = vec![false; n];
        if source_cal.confidence >= RELIABLE_CONFIDENCE && grid.valid.iter().any(|v| *v) {
            let view_t = transpose(view.rotation);
            let gw = grid.raw.width() as usize;
            let raw = grid.raw.as_raw();
            for (j, other) in views.iter().enumerate() {
                if i == j || cal[&other.key()].confidence < RELIABLE_CONFIDENCE {
                    continue;
                }
                cancelled(cancel)?;
                let neighbor = cache.get(j, views, cal, dataset)?;
                let other_cal = cal[&other.key()];
                let Some(nb) = FreeNeighbor::new(view, source_cal, other, &neighbor, other_cal)
                else {
                    continue;
                };
                let (mut px, mut py) = (0usize, 0usize);
                for idx in 0..n {
                    let (cx, cy) = (px, py);
                    px += 1;
                    if px == gw {
                        px = 0;
                        py += 1;
                    }
                    if idx % 4096 == 0 {
                        cancelled(cancel)?;
                    }
                    if !grid.valid[idx] || conflict[idx] {
                        continue;
                    }
                    let mut src = FreeSource::new(view, view_t, raw[idx], source_cal, cx, cy);
                    match eval_free_pair(view, &mut src, &nb, cosines) {
                        FreeVote::Unknown => {}
                        FreeVote::Support => votes[idx] = votes[idx].saturating_add(1),
                        FreeVote::Conflict => conflict[idx] = true,
                    }
                }
            }
        }
        write_free_map(
            &grid,
            &votes,
            &conflict,
            &destination.join(view.depth_name()),
        )?;
        report(i + 1, views.len());
    }
    Ok(())
}

#[derive(Debug)]
pub struct PlyLayout {
    pub header: Vec<u8>,
    pub count: u64,
    pub stride: usize,
    pub offsets: HashMap<String, usize>,
    pub rest_count: usize,
}

pub fn parse_layout(reader: &mut impl BufRead) -> Result<PlyLayout> {
    parse_layout_with_empty(reader, false)
}

pub fn parse_layout_with_empty(reader: &mut impl BufRead, allow_empty: bool) -> Result<PlyLayout> {
    let mut header = Vec::new();
    let mut line = Vec::new();
    let mut format_ok = false;
    let mut vertex_seen = false;
    let mut in_vertex = false;
    let mut count = 0_u64;
    let mut stride = 0_usize;
    let mut offsets = HashMap::new();

    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Err(unsupported("PLY header 未完整结束"));
        }
        header.extend_from_slice(&line);
        if header.len() > MAX_HEADER_BYTES {
            return Err(unsupported("PLY header 超过 1 MB"));
        }
        let text = String::from_utf8_lossy(&line);
        let trimmed = text.trim();
        if header.len() == line.len() && trimmed != "ply" {
            return Err(unsupported("缺少 ply 文件标识"));
        }
        if trimmed == "format binary_little_endian 1.0" {
            format_ok = true;
        } else if let Some(rest) = trimmed.strip_prefix("element ") {
            let mut parts = rest.split_whitespace();
            let name = parts.next().unwrap_or_default();
            let element_count = parts
                .next()
                .and_then(|value| value.parse::<u64>().ok())
                .ok_or_else(|| unsupported("element 数量无效"))?;
            in_vertex = name == "vertex";
            if in_vertex {
                if vertex_seen {
                    return Err(unsupported("vertex 包含重复声明"));
                }
                vertex_seen = true;
                count = element_count;
            } else if element_count > 0 {
                // Gaussian validation only reads vertex payloads. In
                // particular, a zero-vertex file with an absent face payload
                // is structurally incomplete, not a complete zero-point
                // training result that may authorize an algorithm fallback.
                return Err(unsupported("仅支持 vertex 数据元素"));
            }
        } else if trimmed.starts_with("property ") && in_vertex {
            let parts = trimmed.split_whitespace().collect::<Vec<_>>();
            if parts.len() != 3 || !matches!(parts[1], "float" | "float32") {
                return Err(unsupported("vertex 只支持标量 float32 属性"));
            }
            if offsets.insert(parts[2].to_string(), stride).is_some() {
                return Err(unsupported("vertex 包含重复属性"));
            }
            stride += 4;
        }
        if trimmed == "end_header" {
            break;
        }
    }

    if !format_ok || !vertex_seen || (!allow_empty && count == 0) || stride == 0 {
        return Err(unsupported("格式、vertex 数量或属性布局无效"));
    }
    for name in [
        "x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1", "scale_2",
        "rot_0", "rot_1", "rot_2", "rot_3",
    ] {
        if !offsets.contains_key(name) {
            return Err(unsupported(format!("缺少 {name} 属性")));
        }
    }
    let rest_count = (0..)
        .take_while(|index| offsets.contains_key(&format!("f_rest_{index}")))
        .count();
    if !matches!(rest_count, 0 | 9 | 24 | 45) {
        return Err(unsupported("f_rest 属性必须完整对应 SH degree 0–3"));
    }
    if offsets.keys().any(|name| {
        name.strip_prefix("f_rest_")
            .and_then(|value| value.parse::<usize>().ok())
            .is_some_and(|index| index >= rest_count)
    }) {
        return Err(unsupported("f_rest 属性编号不连续"));
    }

    Ok(PlyLayout {
        header,
        count,
        stride,
        offsets,
        rest_count,
    })
}

pub fn read_float(row: &[u8], offset: usize) -> f64 {
    f32::from_le_bytes(row[offset..offset + 4].try_into().expect("float slice")) as f64
}

#[derive(Debug, Copy, Clone, Default, PartialEq, Eq)]
pub struct Votes {
    pub empty: u32,
    pub surface: u32,
    pub independent: bool,
}
impl Votes {
    pub fn encode(self) -> [u8; RECORD_BYTES] {
        let mut out = [0; RECORD_BYTES];
        out[..4].copy_from_slice(&self.empty.to_le_bytes());
        out[4..8].copy_from_slice(&self.surface.to_le_bytes());
        out[8] = u8::from(self.independent);
        out
    }
    pub fn decode(bytes: [u8; RECORD_BYTES]) -> Result<Self> {
        if bytes[8] > 1 {
            return Err(invalid("Invalid vote record"));
        }
        Ok(Self {
            empty: u32::from_le_bytes(bytes[..4].try_into().unwrap()),
            surface: u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
            independent: bytes[8] != 0,
        })
    }
    pub fn eligible(self, threshold: u32) -> bool {
        self.empty >= threshold && self.independent && self.surface == 0
    }
    /// In v2 bit 1 means an omitted surface veto has not been ruled out.
    /// A clear bit preserves the exact v1 encoding on small jobs.
    pub fn guarded(bytes: [u8; RECORD_BYTES], version: u32) -> Result<(Self, bool)> {
        let mut value = bytes;
        match version {
            1 => Ok((Self::decode(value)?, true)),
            2 => {
                value[8] &= !2;
                Ok((Self::decode(value)?, bytes[8] & 2 == 0))
            }
            _ => Err(invalid("Unknown geometry vote format")),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Gaussian {
    pub position: V3,
    pub axes: M3,
}
impl Gaussian {
    pub fn from_row(row: &[u8], layout: &PlyLayout) -> Result<Self> {
        let field = |name: &str| read_float(row, layout.offsets[name]);
        let position = [field("x"), field("y"), field("z")];
        let rot = quaternion_matrix([
            field("rot_0"),
            field("rot_1"),
            field("rot_2"),
            field("rot_3"),
        ])?;
        let scales = [
            field("scale_0").exp(),
            field("scale_1").exp(),
            field("scale_2").exp(),
        ];
        let axes = rot.map(|r| std::array::from_fn(|i| r[i] * scales[i]));
        if position.iter().chain(scales.iter()).any(|v| !v.is_finite()) {
            return Err(invalid("Non-finite Gaussian extent"));
        }
        Ok(Self { position, axes })
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Vote {
    Unknown,
    Empty,
    Surface,
}

// 92-degree cube faces overlap. A direction has at most one positive owner
// among the six sibling faces. The overlap still supplies surface/conflict
// vetoes. Leave exact seams undecided rather than count duplicate evidence.
fn owns_positive(cal: Calibration, p: V3) -> bool {
    cal.erp_parent.is_none() || p[0].abs().max(p[1].abs()) < p[2] * (1.0 - 1e-9)
}

pub fn classify(g: &Gaussian, view: &View, depth: &Depth, cal: Calibration) -> Vote {
    let scale = cal.scale;
    let p = view.camera_point(g.position);
    let transposed = transpose(g.axes);
    let rows = view.rotation.map(|r| transposed.map(|a| dot(r, a)));
    let half_z = 2.0 * norm(rows[2]);
    if !p.iter().all(|v| v.is_finite()) || !half_z.is_finite() || p[2] - half_z <= CULL_NEAR_PLANE {
        return Vote::Unknown;
    }
    let uv = [p[0] / p[2], p[1] / p[2]];
    let fx = view.camera.fx * depth.width() as f64 / view.camera.width as f64;
    let fy = view.camera.fy * depth.height() as f64 / view.camera.height as f64;
    let dx = mul(sub(rows[0], mul(rows[2], uv[0])), fx / p[2]);
    let dy = mul(sub(rows[1], mul(rows[2], uv[1])), fy / p[2]);
    let (xx, xy, yy) = (dot(dx, dx), dot(dx, dy), dot(dy, dy));
    let gap = (xx - yy).hypot(2.0 * xy);
    let angle = 0.5 * (2.0 * xy).atan2(xx - yy);
    let (sin, cos) = angle.sin_cos();
    let major = 2.0 * ((xx + yy + gap) * 0.5).max(0.0).sqrt();
    let minor = 2.0 * ((xx + yy - gap) * 0.5).max(0.0).sqrt();
    let middle = [
        uv[0] * fx + view.camera.cx * depth.width() as f64 / view.camera.width as f64,
        uv[1] * fy + view.camera.cy * depth.height() as f64 / view.camera.height as f64,
    ];
    let mut near = u16::MAX;
    let mut far = 0;
    for offset in [
        [0., 0.],
        [cos * major, sin * major],
        [-cos * major, -sin * major],
        [-sin * minor, cos * minor],
        [sin * minor, -cos * minor],
    ] {
        let Some((lo, hi)) = neighborhood(depth, [middle[0] + offset[0], middle[1] + offset[1]])
        else {
            return Vote::Unknown;
        };
        near = near.min(lo);
        far = far.max(hi);
    }
    if near == 0 || far == u16::MAX || far as f64 > SMOOTHNESS * near as f64 {
        return Vote::Unknown;
    }
    let near = near as f64 * scale / 65535.0;
    let far = far as f64 * scale / 65535.0;
    if p[2] + half_z < CULL_EMPTY * near {
        if owns_positive(cal, p) {
            Vote::Empty
        } else {
            Vote::Unknown
        }
    } else if p[2] - half_z <= CULL_SURFACE * far {
        Vote::Surface
    } else {
        Vote::Unknown
    }
}

#[derive(Default)]
pub struct DepthCache {
    entries: VecDeque<(usize, Arc<Depth>)>,
    bytes: usize,
}
impl DepthCache {
    pub fn get(&mut self, index: usize, path: &Path) -> Result<Arc<Depth>> {
        if let Some(i) = self.entries.iter().position(|(key, _)| *key == index) {
            let entry = self.entries.remove(i).unwrap();
            let depth = entry.1.clone();
            self.entries.push_back(entry);
            return Ok(depth);
        }
        let depth = Arc::new(read_depth(path)?);
        let bytes = depth.as_raw().len() * 2;
        while self.bytes.saturating_add(bytes) > 256 * 1024 * 1024 {
            if let Some((_, v)) = self.entries.pop_front() {
                self.bytes -= v.as_raw().len() * 2;
            } else {
                break;
            }
        }
        self.entries.push_back((index, depth.clone()));
        self.bytes += bytes;
        Ok(depth)
    }
}

pub fn checked_layout(path: &Path) -> Result<(BufReader<File>, PlyLayout)> {
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut reader = BufReader::with_capacity(1024 * 1024, file);
    let layout = parse_layout(&mut reader)?;
    if layout
        .count
        .checked_mul(layout.stride as u64)
        .and_then(|n| n.checked_add(layout.header.len() as u64))
        != Some(size)
    {
        return Err(invalid("Invalid Gaussian payload length"));
    }
    Ok((reader, layout))
}

/// Returns None only when there are too few reliable views. The bitset for
/// previous empty cameras is bounded by adjusting the block size, not by
/// dropping views or using an approximate baseline heuristic.
pub fn compute_votes(
    source: &Path,
    dataset: &Path,
    views: &[View],
    cal: &BTreeMap<String, Calibration>,
    destination: &Path,
    cancel: &CancellationToken,
    mut progress: impl FnMut(u64, u64),
) -> Result<Option<u32>> {
    let reliable = views
        .iter()
        .filter_map(|view| {
            cal.get(&view.key())
                .filter(|c| calibration_valid(**c) && c.confidence >= RELIABLE_CONFIDENCE)
                .map(|c| (view, *c))
        })
        .collect::<Vec<_>>();
    if !multiple_reliable_sources(reliable.iter().map(|(_, c)| c)) {
        return Ok(None);
    }
    let (mut reader, layout) = checked_layout(source)?;
    let bit_stride = reliable.len().div_ceil(8);
    let block_size = (16 * 1024 * 1024 / bit_stride).clamp(1, 65536);
    let mut cache = DepthCache {
        entries: VecDeque::new(),
        bytes: 0,
    };
    let mut writer = BufWriter::new(
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(destination)?,
    );
    let mut row = vec![0; layout.stride];
    let mut done = 0u64;
    let mut max_eligible = 0u32;
    let cos_limit = independent_cosine();
    while done < layout.count {
        cancelled(cancel)?;
        let n = (layout.count - done).min(block_size as u64) as usize;
        let mut points = Vec::with_capacity(n);
        for _ in 0..n {
            reader.read_exact(&mut row)?;
            points.push(Gaussian::from_row(&row, &layout)?);
        }
        let mut votes = vec![Votes::default(); n];
        let mut bitset = vec![0u8; bit_stride * n];
        for (j, (view, scale)) in reliable.iter().enumerate() {
            cancelled(cancel)?;
            let depth = cache.get(j, &dataset.join("depths").join(view.depth_name()))?;
            for (i, g) in points.iter().enumerate() {
                if i % 4096 == 0 {
                    cancelled(cancel)?;
                }
                let record = &mut votes[i];
                match classify(g, view, &depth, *scale) {
                    Vote::Unknown => {}
                    Vote::Surface => {
                        record.surface = record
                            .surface
                            .checked_add(1)
                            .ok_or_else(|| invalid("Vote count overflow"))?
                    }
                    Vote::Empty => {
                        record.empty = record
                            .empty
                            .checked_add(1)
                            .ok_or_else(|| invalid("Vote count overflow"))?;
                        if !record.independent {
                            let ray = sub(view.center, g.position);
                            let bits = &mut bitset[i * bit_stride..(i + 1) * bit_stride];
                            // Iterate only set bits; identical/nearby cameras never fake an independent vote.
                            'pairs: for (byte_i, &byte) in bits[..=j / 8].iter().enumerate() {
                                let mut active = byte;
                                while active != 0 {
                                    let other = byte_i * 8 + active.trailing_zeros() as usize;
                                    active &= active - 1;
                                    let b = sub(reliable[other].0.center, g.position);
                                    if independent_pair(ray, b, cos_limit) {
                                        record.independent = true;
                                        break 'pairs;
                                    }
                                }
                            }
                            bits[j / 8] |= 1 << (j % 8);
                        }
                    }
                }
            }
        }
        for record in votes {
            if record.eligible(2) {
                max_eligible = max_eligible.max(record.empty);
            }
            writer.write_all(&record.encode())?;
        }
        done += n as u64;
        progress(done, layout.count);
    }
    writer.flush()?;
    writer.get_ref().sync_all()?;
    Ok(Some(max_eligible))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn free_pair_reference(
        view: &View,
        grid: &Grid,
        source_cal: Calibration,
        other: &View,
        neighbor: &Grid,
        other_cal: Calibration,
        idx: usize,
        (cos_min, cos_max): (f64, f64),
    ) -> FreeVote {
        if (source_cal.erp_parent.is_some() && source_cal.erp_parent == other_cal.erp_parent)
            || !grid.valid[idx]
            || other_cal.confidence < RELIABLE_CONFIDENCE
        {
            return FreeVote::Unknown;
        }
        let w = grid.raw.width() as usize;
        let (x, y) = (4.0 * (idx % w) as f64 + 0.5, 4.0 * (idx / w) as f64 + 0.5);
        let ray = view.ray(x, y);
        let z = grid.raw.as_raw()[idx] as f64 * source_cal.scale / 65535.0;
        let world = view.world(ray, z);
        let vec = sub(world, other.center);
        let camera = mat_vec(other.rotation, vec);
        if camera[2] <= 0.0 {
            return FreeVote::Unknown;
        }
        let uv = other.project(camera);
        let xx = ((uv[0] - 0.5) / 4.0).round_ties_even();
        let yy = ((uv[1] - 0.5) / 4.0).round_ties_even();
        if !(xx >= 0.0
            && yy >= 0.0
            && xx < neighbor.raw.width() as f64
            && yy < neighbor.raw.height() as f64)
        {
            return FreeVote::Unknown;
        }
        let index = yy as usize * neighbor.raw.width() as usize + xx as usize;
        if !neighbor.valid[index] {
            return FreeVote::Unknown;
        }
        let ray_world = mat_vec(transpose(view.rotation), ray);
        let cosine = dot(ray_world, vec) / (norm(ray_world) * norm(vec)).max(MIN_DENOMINATOR);
        if !(cosine < cos_min && cosine > cos_max) {
            return FreeVote::Unknown;
        }
        let observed = neighbor.raw.as_raw()[index] as f64 * (other_cal.scale / 65535.0);
        let err = (observed - camera[2]).abs() / camera[2].max(MIN_DENOMINATOR);
        if err > FREE_CONFLICT {
            return FreeVote::Conflict;
        }
        if err <= FREE_AGREEMENT && owns_positive(other_cal, camera) {
            let back = mat_vec(
                view.rotation,
                add(
                    mul(vec, observed / camera[2]),
                    sub(other.center, view.center),
                ),
            );
            if back[2] > 0.0 {
                let p = view.project(back);
                if (p[0] - x).hypot(p[1] - y) <= FREE_BACK_PROJECTION {
                    return FreeVote::Support;
                }
            }
        }
        FreeVote::Unknown
    }

    #[test]
    fn within_back_projection_matches_hypot_including_boundaries_and_specials() {
        let cases = [
            (0.0, 0.0),
            (-0.0, -0.0),
            (1.5, 2.0),
            (-1.5, -2.0),
            (2.5, 0.0),
            (-2.5, 0.0),
            (0.0, 2.5),
            (2.5_f64.next_down(), 0.0),
            (2.5_f64.next_up(), 0.0),
            (6.24_f64.sqrt(), 0.0),
            (6.26_f64.sqrt(), 0.0),
            (2.49, 0.0),
            (2.51, 0.0),
            (3.0, 0.0),
            (1e-300, 1e-300),
            (1e200, 0.0),
            (f64::INFINITY, 0.0),
            (f64::NEG_INFINITY, 0.0),
            (f64::INFINITY, f64::NAN),
            (f64::NAN, 0.0),
            (0.0, f64::NAN),
            (1.5, f64::NAN),
        ];
        for (dx, dy) in cases {
            assert_eq!(
                within_back_projection(dx, dy),
                dx.hypot(dy) <= FREE_BACK_PROJECTION,
                "mismatch for ({dx}, {dy})"
            );
        }
    }

    #[test]
    fn hoisted_free_pair_matches_reference_across_outcomes_and_guards() {
        let make_view = |name: &str, cx: f64, yaw: f64| -> View {
            let (s, c) = yaw.sin_cos();
            View {
                name: name.to_string(),
                camera: Pinhole {
                    width: 64,
                    height: 64,
                    fx: 48.0,
                    fy: 48.0,
                    cx: 32.0,
                    cy: 32.0,
                },
                rotation: [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]],
                center: [cx, 0.0, 0.0],
            }
        };
        let make_cal = |scale: f64, confidence: f64, erp_parent: Option<u32>| Calibration {
            erp_parent,
            scale,
            confidence,
            points: 100,
            coverage: 1.0,
            check_error: None,
        };
        let v0 = make_view("a.png", 0.0, 0.0);
        let v1 = make_view("b.png", 0.15, 0.02);
        let v2 = make_view("c.png", 0.15, 0.02);
        let depth_ok = Depth::from_pixel(64, 64, Luma([32768]));
        let depth_conflict = Depth::from_pixel(64, 64, Luma([50000]));
        let cal_ok = make_cal(4.0, 0.9, None);
        let cal_low = make_cal(4.0, 0.1, None);
        let cal_erp_a = make_cal(4.0, 0.9, Some(7));
        let cal_erp_b = make_cal(4.0, 0.9, Some(7));
        let g0 = Grid::new(&v0, &depth_ok, cal_ok);
        let g1 = Grid::new(&v1, &depth_ok, cal_ok);
        let g2 = Grid::new(&v2, &depth_conflict, cal_ok);
        let cos = free_cosines();

        let (mut saw_support, mut saw_conflict, mut saw_unknown) = (false, false, false);
        for (other, neighbor, sc, oc) in [
            (&v1, &g1, cal_ok, cal_ok),
            (&v2, &g2, cal_ok, cal_ok),
            (&v1, &g1, cal_ok, cal_low),
            (&v1, &g1, cal_erp_a, cal_erp_b),
            (&v1, &g1, cal_erp_a, cal_ok),
        ] {
            for idx in 0..g0.valid.len() {
                let got = free_pair(&v0, &g0, sc, other, neighbor, oc, idx, cos);
                let want = free_pair_reference(&v0, &g0, sc, other, neighbor, oc, idx, cos);
                assert_eq!(got, want, "mismatch at idx={idx}");
                match got {
                    FreeVote::Support => saw_support = true,
                    FreeVote::Conflict => saw_conflict = true,
                    FreeVote::Unknown => saw_unknown = true,
                }
            }
        }
        assert!(saw_support && saw_conflict && saw_unknown);
    }
}
