//! Camera-major scheduling shared by the CPU reference and the GPU worker.
//! A new work order opts into bounded primary evidence. Absence is exact v1.
use crate::{geometry_core as c, geometry_job::Stats, Result};
use c::{Calibration, Depth, Gaussian, Grid, View, V3};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BinaryHeap},
    fs::File,
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

pub const LIMIT: usize = 64;
const GROUP: usize = 4096;
const MIB: usize = 1024 * 1024;
const DISK_LIMIT: u64 = 64 << 30;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Policy {
    Bounded64V2,
}
pub fn record_version(policy: Option<Policy>) -> u32 {
    if policy.is_some() {
        2
    } else {
        1
    }
}
pub type Activity<'a> = &'a dyn Fn(&str, usize, usize);
pub struct Scene<'a> {
    pub views: &'a [View],
    pub cal: &'a BTreeMap<String, Calibration>,
    pub dataset: &'a Path,
    pub policy: Option<Policy>,
    pub activity: Option<Activity<'a>>,
}
impl Scene<'_> {
    fn activity(&self, stage: &str, n: usize, total: usize) {
        if n == total || n.is_multiple_of(128) {
            if let Some(report) = self.activity {
                report(stage, n, total)
            }
        }
    }
    fn reliable(&self) -> Vec<usize> {
        self.views
            .iter()
            .enumerate()
            .filter_map(|(i, v)| {
                self.cal
                    .get(&v.key())
                    .filter(|c| c::calibration_valid(**c) && c.confidence >= c::RELIABLE_CONFIDENCE)
                    .map(|_| i)
            })
            .collect()
    }
    fn scales(&self) -> Result<Vec<Calibration>> {
        self.views
            .iter()
            .map(|v| {
                self.cal
                    .get(&v.key())
                    .copied()
                    .filter(|c| c::calibration_valid(*c))
                    .ok_or_else(|| c::invalid("Missing or invalid geometry calibration").into())
            })
            .collect()
    }
}
// Anonymous, operation-owned scratch in the project, never in OS TEMP. Spill
// sequential numeric data, not PNGs. Page sizes and offsets are checked.
struct Bytes {
    memory: Vec<u8>,
    file: File,
    end: u64,
    limit: usize,
}
#[derive(Clone, Copy, Default)]
struct Span {
    at: u64,
    n: usize,
    disk: bool,
}
impl Bytes {
    fn new(dir: &Path, limit: usize) -> Result<Self> {
        Ok(Self {
            memory: Vec::new(),
            file: tempfile::tempfile_in(dir)?,
            end: 0,
            limit,
        })
    }
    fn push(&mut self, data: &[u8]) -> Result<Span> {
        if data.len() <= self.limit.saturating_sub(self.memory.len()) {
            let at = self.memory.len();
            self.memory.extend_from_slice(data);
            Ok(Span {
                at: at as u64,
                n: data.len(),
                disk: false,
            })
        } else {
            let at = self.end;
            self.end = at
                .checked_add(data.len() as u64)
                .filter(|n| *n <= DISK_LIMIT)
                .ok_or_else(|| c::invalid("Geometry scratch size limit"))?;
            self.file.seek(SeekFrom::Start(at))?;
            self.file.write_all(data)?;
            Ok(Span {
                at,
                n: data.len(),
                disk: true,
            })
        }
    }
    fn get(&mut self, s: Span, data: &mut [u8]) -> Result<()> {
        if data.len() != s.n {
            return Err(c::invalid("Geometry scratch length mismatch").into());
        }
        if s.disk {
            self.file.seek(SeekFrom::Start(s.at))?;
            self.file.read_exact(data)?;
        } else {
            data.copy_from_slice(&self.memory[s.at as usize..s.at as usize + s.n]);
        }
        Ok(())
    }
    fn set(&mut self, s: Span, data: &[u8]) -> Result<()> {
        if data.len() != s.n {
            return Err(c::invalid("Geometry scratch length mismatch").into());
        }
        if s.disk {
            self.file.seek(SeekFrom::Start(s.at))?;
            self.file.write_all(data)?;
        } else {
            self.memory[s.at as usize..s.at as usize + s.n].copy_from_slice(data);
        }
        Ok(())
    }
}
trait Raster: Sized {
    fn size(&self) -> usize;
    fn freeze(&self) -> (Vec<u16>, (u32, u32));
    fn thaw(words: Vec<u16>, size: (u32, u32)) -> Self;
}
impl Raster for Grid {
    fn size(&self) -> usize {
        self.valid.len() * 3
    }
    fn freeze(&self) -> (Vec<u16>, (u32, u32)) {
        (
            self.raw
                .iter()
                .zip(&self.valid)
                .map(|(&v, &ok)| if ok { v } else { 0 })
                .collect(),
            self.raw.dimensions(),
        )
    }
    fn thaw(words: Vec<u16>, (w, h): (u32, u32)) -> Self {
        let valid = words.iter().map(|v| *v != 0).collect();
        Self {
            raw: Depth::from_raw(w, h, words).unwrap(),
            valid,
        }
    }
}
impl Raster for Depth {
    fn size(&self) -> usize {
        self.len() * 2
    }
    fn freeze(&self) -> (Vec<u16>, (u32, u32)) {
        (self.as_raw().clone(), self.dimensions())
    }
    fn thaw(words: Vec<u16>, (w, h): (u32, u32)) -> Self {
        Self::from_raw(w, h, words).unwrap()
    }
}
enum Image<T> {
    Ram(Arc<T>),
    Disk(Span, (u32, u32)),
}
struct Rasters<T> {
    entries: Vec<Option<Image<T>>>,
    bytes: Bytes,
    remaining: usize,
}
impl<T: Raster> Rasters<T> {
    fn new(dir: &Path, n: usize) -> Result<Self> {
        Ok(Self {
            entries: (0..n).map(|_| None).collect(),
            bytes: Bytes::new(dir, 0)?,
            remaining: 192 * MIB,
        })
    }
    fn add(&mut self, i: usize, value: T) -> Result<()> {
        self.entries[i] = Some(if value.size() <= self.remaining {
            self.remaining -= value.size();
            Image::Ram(Arc::new(value))
        } else {
            let (data, size) = value.freeze();
            Image::Disk(self.bytes.push(bytemuck::cast_slice(&data))?, size)
        });
        Ok(())
    }
    fn get(&mut self, i: usize) -> Result<Arc<T>> {
        match self.entries[i]
            .as_ref()
            .ok_or_else(|| c::invalid("Missing staged geometry view"))?
        {
            Image::Ram(t) => Ok(t.clone()),
            Image::Disk(s, size) => {
                let mut words = vec![0u16; s.n / 2];
                self.bytes.get(*s, bytemuck::cast_slice_mut(&mut words))?;
                Ok(Arc::new(T::thaw(words, *size)))
            }
        }
    }
}
#[derive(Clone)]
enum Choice {
    All,
    Ranked(Vec<usize>),
}
impl Choice {
    fn fingerprint(&self, sha: &mut Sha256) {
        match self {
            Self::All => sha.update([0]),
            Self::Ranked(ids) => {
                sha.update([1]);
                sha.update((ids.len() as u64).to_le_bytes());
                for &id in ids {
                    sha.update((id as u64).to_le_bytes());
                }
            }
        }
    }
    fn mask(&self, ids: &[usize], skip: Option<usize>) -> u32 {
        ids.iter().enumerate().fold(0, |m, (k, i)| {
            m | ((Some(*i) != skip && self.contains(*i)) as u32) << k
        })
    }
    fn contains(&self, id: usize) -> bool {
        match self {
            Self::All => true,
            Self::Ranked(v) => v.binary_search(&id).is_ok(),
        }
    }
    fn len(&self, all: usize) -> usize {
        match self {
            Self::All => all,
            Self::Ranked(v) => v.len(),
        }
    }
}
fn avg(samples: &[V3]) -> V3 {
    let mut p = [0.; 3];
    for x in samples {
        for d in 0..3 {
            p[d] += x[d] / samples.len() as f64
        }
    }
    p
}
fn distance(a: V3, b: V3) -> f64 {
    let d = c::sub(a, b);
    c::dot(d, d)
}
struct Tree {
    axis: usize,
    id: usize,
    left: Option<Box<Tree>>,
    right: Option<Box<Tree>>,
}
impl Tree {
    fn build(ids: &mut [usize], views: &[View], level: usize) -> Option<Box<Self>> {
        if ids.is_empty() {
            return None;
        }
        let axis = level % 3;
        let (l, &mut id, r) = ids.select_nth_unstable_by(ids.len() / 2, |&a, &b| {
            views[a].center[axis]
                .total_cmp(&views[b].center[axis])
                .then(a.cmp(&b))
        });
        Some(Box::new(Self {
            axis,
            id,
            left: Self::build(l, views, level + 1),
            right: Self::build(r, views, level + 1),
        }))
    }
    fn nearest(&self, q: V3, views: &[View], out: &mut BinaryHeap<(u64, usize)>) {
        let p = views[self.id].center;
        out.push((distance(q, p).to_bits(), self.id));
        if out.len() > 256 {
            out.pop();
        }
        let d = q[self.axis] - p[self.axis];
        let (first, second) = if d < 0. {
            (&self.left, &self.right)
        } else {
            (&self.right, &self.left)
        };
        if let Some(t) = first {
            t.nearest(q, views, out)
        }
        if out.len() < 256 || d * d <= f64::from_bits(out.peek().unwrap().0) {
            if let Some(t) = second {
                t.nearest(q, views, out)
            }
        }
    }
}
struct Selector<'a> {
    views: &'a [View],
    ids: &'a [usize],
    bounded: bool,
    tree: Option<Box<Tree>>,
}
// A compact planning-only depth sketch. It can nominate a camera likely to
// contain contrary evidence; it cannot set a single output pixel or vote.
const SAMPLE_SIDE: usize = 16;
const WORDS: usize = SAMPLE_SIDE * SAMPLE_SIDE / 64;
type Footprint = [u64; WORDS];
struct Sketch(usize, Vec<u16>);
impl Sketch {
    fn new(g: &Grid, side: usize) -> Self {
        let (w, h) = g.raw.dimensions();
        Self(
            side,
            (0..side * side)
                .map(|i| {
                    let x = (2 * (i % side) + 1) * w as usize / (2 * side);
                    let y = (2 * (i / side) + 1) * h as usize / (2 * side);
                    let k = y * w as usize + x;
                    if g.valid[k] {
                        g.raw.as_raw()[k]
                    } else {
                        0
                    }
                })
                .collect(),
        )
    }
    fn get(&self, uv: [f64; 2], view: &View) -> u16 {
        let side = self.0;
        let x = (uv[0] / view.camera.width as f64 * side as f64) as usize;
        let y = (uv[1] / view.camera.height as f64 * side as f64) as usize;
        self.1[y.min(side - 1) * side + x.min(side - 1)]
    }
}
struct RankedCamera {
    id: usize,
    coverage: Footprint,
    contrary: Footprint,
    sector: usize,
    gap: f64,
}
fn spread(mut candidates: Vec<RankedCamera>, views: &[View], scene_distance: f64) -> Choice {
    let unit = (scene_distance * 0.0004).max(1e-24);
    let mut chosen = vec![];
    let mut seen = [0u64; WORDS];
    // A second witness for a stratum makes planning less sensitive to a
    // single unrepresentative depth sketch sample.
    let mut contrary = [0u64; WORDS];
    let mut twice = [0u64; WORDS];
    let mut sectors = [0u32; 32];
    while chosen.len() < LIMIT && !candidates.is_empty() {
        let risk_slot = !chosen.len().is_multiple_of(4);
        let k = candidates
            .iter()
            .enumerate()
            .max_by_key(|(_, r)| {
                let separation = if r.gap.is_finite() {
                    (160. * (r.gap / (r.gap + unit))) as u32
                } else {
                    160
                };
                let priority: u32 = (0..WORDS)
                    .map(|k| {
                        let c = r.coverage[k];
                        let x = r.contrary[k];
                        if risk_slot {
                            x.count_ones() * 2
                                + (x & !contrary[k]).count_ones() * 48
                                + (x & !twice[k]).count_ones() * 12
                        } else {
                            c.count_ones() + (c & !seen[k]).count_ones() * 12
                        }
                    })
                    .sum();
                (
                    priority + separation + 70 / (1 + sectors[r.sector]),
                    std::cmp::Reverse(r.id),
                )
            })
            .unwrap()
            .0;
        let next = candidates.swap_remove(k);
        for k in 0..WORDS {
            seen[k] |= next.coverage[k];
            twice[k] |= contrary[k] & next.contrary[k];
            contrary[k] |= next.contrary[k];
        }
        sectors[next.sector] += 1;
        for other in &mut candidates {
            other.gap = other
                .gap
                .min(distance(views[next.id].center, views[other.id].center))
        }
        chosen.push(next.id);
    }
    chosen.sort_unstable();
    Choice::Ranked(chosen)
}
impl<'a> Selector<'a> {
    fn new(views: &'a [View], ids: &'a [usize], policy: Option<Policy>) -> Self {
        let bounded = policy.is_some() && ids.len() > LIMIT;
        Self {
            views,
            ids,
            bounded,
            tree: if bounded && ids.len() > 4096 {
                Tree::build(&mut ids.to_vec(), views, 0)
            } else {
                None
            },
        }
    }
    fn pick(&self, source: Option<usize>, samples: &[V3]) -> Choice {
        self.rank(source, samples, None)
    }
    fn rank(
        &self,
        source: Option<usize>,
        samples: &[V3],
        sketches: Option<(&[Option<Sketch>], &[Calibration])>,
    ) -> Choice {
        if !self.bounded {
            return Choice::All;
        }
        if samples.is_empty() {
            return Choice::Ranked(vec![]);
        }
        let center = avg(samples);
        let subset;
        let ids = if let Some(tree) = &self.tree {
            let mut heap = BinaryHeap::new();
            tree.nearest(
                source.map_or(center, |i| self.views[i].center),
                self.views,
                &mut heap,
            );
            subset = heap.into_iter().map(|v| v.1).collect::<Vec<_>>();
            &subset
        } else {
            self.ids
        };
        let (a, b) = c::free_cosines();
        let bands = [5f64, 10., 15.].map(|d| d.to_radians().cos());
        let mut spatial = vec![];
        let mut bins: [Vec<(usize, u64, usize)>; 8] = Default::default();
        for &i in ids {
            if Some(i) == source {
                continue;
            }
            let view = &self.views[i];
            let mut score = 0;
            let (mut cover, mut contrary, mut angle_sum) = ([0u64; WORDS], [0u64; WORDS], 0.);
            for (sample, &p) in samples.iter().enumerate() {
                let xyz = view.camera_point(p);
                if xyz[2] <= 0. {
                    continue;
                }
                let uv = view.project(xyz);
                if !(uv[0] >= 0.
                    && uv[1] >= 0.
                    && uv[0] < view.camera.width as f64
                    && uv[1] < view.camera.height as f64)
                {
                    continue;
                }
                if let Some(j) = source {
                    let x = c::sub(p, self.views[j].center);
                    let y = c::sub(p, view.center);
                    let cs = c::dot(x, y) / (c::norm(x) * c::norm(y)).max(c::MIN_DENOMINATOR);
                    if !(cs < a && cs > b) {
                        continue;
                    }
                    angle_sum += cs;
                    if let Some((maps, cal)) = sketches {
                        let raw = maps[i].as_ref().map_or(0, |s| s.get(uv, view));
                        let observed = raw as f64 * (cal[i].scale / 65535.);
                        if raw != 0 && (observed - xyz[2]).abs() > c::FREE_CONFLICT * xyz[2] {
                            contrary[sample / 64] |= 1 << (sample % 64);
                        }
                    }
                }
                cover[sample / 64] |= 1 << (sample % 64);
                score += 1;
            }
            if score > 0 {
                let ray = c::sub(view.center, source.map_or(center, |j| self.views[j].center));
                let bin = usize::from(ray[0] >= 0.)
                    + 2 * usize::from(ray[1] >= 0.)
                    + 4 * usize::from(ray[2] >= 0.);
                if sketches.is_some() {
                    let band = bands
                        .iter()
                        .filter(|&&cos| angle_sum / (score as f64) < cos)
                        .count();
                    spatial.push(RankedCamera {
                        id: i,
                        coverage: cover,
                        contrary,
                        sector: bin * 4 + band,
                        gap: f64::INFINITY,
                    });
                    continue;
                }
                bins[bin].push((
                    usize::MAX - score,
                    distance(view.center, source.map_or(center, |j| self.views[j].center))
                        .to_bits(),
                    i,
                ));
            }
        }
        if let Some(i) = source.filter(|_| sketches.is_some()) {
            return spread(spatial, self.views, distance(self.views[i].center, center));
        }
        // Keep strong overlaps from different viewing directions, then use stable
        // source index to break exact ties. Ranking never substitutes for a vote.
        for bin in &mut bins {
            bin.sort_unstable();
        }
        let mut chosen = Vec::new();
        for n in 0..LIMIT {
            let mut round = bins
                .iter()
                .filter_map(|b| b.get(n))
                .copied()
                .collect::<Vec<_>>();
            if round.is_empty() {
                break;
            }
            round.sort_unstable();
            chosen.extend(round.iter().take(LIMIT - chosen.len()).map(|v| v.2));
            if chosen.len() == LIMIT {
                break;
            }
        }
        chosen.sort_unstable();
        Choice::Ranked(chosen)
    }
}
fn samples(view: &View, grid: &Grid, scale: f64) -> Vec<V3> {
    let (w, h) = grid.raw.dimensions();
    let mut out = Vec::new();
    // One true surface in each stratum; holes never supply fake depths.
    let side = SAMPLE_SIDE as u32;
    for y in 0..side {
        for x in 0..side {
            let x0 = x * w / side;
            let x1 = (x + 1) * w / side;
            let y0 = y * h / side;
            let y1 = (y + 1) * h / side;
            let mut found = None;
            'sample: for yy in y0..y1 {
                let yy = y0 + (yy - y0 + (y1 - y0) / 2) % (y1 - y0);
                for xx in x0..x1 {
                    let xx = x0 + (xx - x0 + (x1 - x0) / 2) % (x1 - x0);
                    let k = (yy * w + xx) as usize;
                    if grid.valid[k] {
                        found = Some(view.world(
                            view.ray((4 * xx) as f64 + 0.5, (4 * yy) as f64 + 0.5),
                            grid.raw.as_raw()[k] as f64 * scale / 65535.,
                        ));
                        break 'sample;
                    }
                }
            }
            if let Some(p) = found {
                out.push(p)
            }
        }
    }
    out
}
pub struct FreeTarget<'a> {
    pub id: usize,
    pub grid: &'a Grid,
    pub mask: u32,
    pub state: &'a mut [u8],
}
pub trait Kernel {
    fn batches(
        &mut self,
        ids: &[usize],
        sizes: &[(u32, u32)],
        vote: bool,
    ) -> Result<Vec<Vec<usize>>>;
    fn upload_free(
        &mut self,
        ids: &[usize],
        grids: &[Arc<Grid>],
        views: &[View],
        cal: &[Calibration],
    ) -> Result<()>;
    fn free(
        &mut self,
        ids: &[usize],
        grids: &[Arc<Grid>],
        views: &[View],
        cal: &[Calibration],
        target: FreeTarget,
        cancel: &CancellationToken,
    ) -> Result<()>;
    fn upload_depth(
        &mut self,
        ids: &[usize],
        depths: &[Arc<Depth>],
        views: &[View],
        cal: &[Calibration],
    ) -> Result<()>;
    #[allow(clippy::too_many_arguments)]
    fn vote(
        &mut self,
        ids: &[usize],
        depths: &[Arc<Depth>],
        views: &[View],
        cal: &[Calibration],
        points: &[Gaussian],
        mask: u32,
        cancel: &CancellationToken,
    ) -> Result<Vec<[u32; 2]>>;
}
pub struct Cpu;
impl Kernel for Cpu {
    fn batches(
        &mut self,
        ids: &[usize],
        sizes: &[(u32, u32)],
        vote: bool,
    ) -> Result<Vec<Vec<usize>>> {
        let mut groups = vec![];
        let mut group = vec![];
        let mut bytes = 0u64;
        for &i in ids {
            let (w, h) = sizes[i];
            let b = u64::from(w) * u64::from(h) * if vote { 2 } else { 3 };
            if !group.is_empty() && (bytes + b > 64 << 20 || group.len() == 32) {
                groups.push(std::mem::take(&mut group));
                bytes = 0
            }
            group.push(i);
            bytes += b
        }
        if !group.is_empty() {
            groups.push(group)
        }
        Ok(groups)
    }
    fn upload_free(
        &mut self,
        _: &[usize],
        _: &[Arc<Grid>],
        _: &[View],
        _: &[Calibration],
    ) -> Result<()> {
        Ok(())
    }
    fn free(
        &mut self,
        ids: &[usize],
        grids: &[Arc<Grid>],
        v: &[View],
        cal: &[Calibration],
        t: FreeTarget,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let cos = c::free_cosines();
        let view = &v[t.id];
        let source_cal = cal[t.id];
        let view_t = c::transpose(view.rotation);
        let gw = t.grid.raw.width() as usize;
        let raw = t.grid.raw.as_raw();
        let mut neighbors = Vec::with_capacity(t.mask.count_ones() as usize);
        let mut mask = t.mask;
        while mask != 0 {
            let j = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let id = ids[j];
            if let Some(nb) = c::FreeNeighbor::new(view, source_cal, &v[id], &grids[j], cal[id]) {
                neighbors.push(nb);
            }
        }
        let (mut px, mut py) = (0usize, 0usize);
        for (k, s) in t.state.iter_mut().enumerate() {
            let (cx, cy) = (px, py);
            px += 1;
            if px == gw {
                px = 0;
                py += 1;
            }
            if k % 4096 == 0 {
                c::cancelled(cancel)?
            }
            if *s == 255 || !t.grid.valid[k] || neighbors.is_empty() {
                continue;
            }
            let mut src = c::FreeSource::new(view, view_t, raw[k], source_cal, cx, cy);
            for nb in &neighbors {
                match c::eval_free_pair(view, &mut src, nb, cos) {
                    c::FreeVote::Unknown => {}
                    c::FreeVote::Support => *s = (*s + 1).min(2),
                    c::FreeVote::Conflict => {
                        *s = 255;
                        break;
                    }
                }
            }
        }
        Ok(())
    }
    fn upload_depth(
        &mut self,
        _: &[usize],
        _: &[Arc<Depth>],
        _: &[View],
        _: &[Calibration],
    ) -> Result<()> {
        Ok(())
    }
    fn vote(
        &mut self,
        ids: &[usize],
        depths: &[Arc<Depth>],
        views: &[View],
        cal: &[Calibration],
        points: &[Gaussian],
        mask: u32,
        cancel: &CancellationToken,
    ) -> Result<Vec<[u32; 2]>> {
        let mut out = vec![];
        for (p, g) in points.iter().enumerate() {
            if p % 256 == 0 {
                c::cancelled(cancel)?
            }
            let mut bits = mask;
            let mut hits = [0; 2];
            while bits != 0 {
                let j = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let id = ids[j];
                match c::classify(g, &views[id], &depths[j], cal[id]) {
                    c::Vote::Empty => hits[0] |= 1 << j,
                    c::Vote::Surface => hits[1] |= 1 << j,
                    _ => {}
                }
            }
            out.push(hits)
        }
        Ok(out)
    }
}
pub fn free(
    scene: &Scene,
    dest: &Path,
    kernel: &mut impl Kernel,
    cancel: &CancellationToken,
    mut progress: impl FnMut(u64, u64),
    stats: &mut Stats,
) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    let v = scene.views;
    let ids = scene.reliable();
    let cal = scene.scales()?;
    let select = Selector::new(v, &ids, scene.policy);
    let mut grids = Rasters::new(dest, v.len())?;
    let mut states = Bytes::new(dest, 96 * MIB)?;
    let mut spans = vec![];
    let mut choices = vec![];
    let mut sketches = vec![];
    let sketch_side = (32 * MIB / ids.len().max(1)).isqrt().clamp(1, 96);
    let mut targets_xyz = vec![];
    let mut sizes = vec![];
    scene.activity("stage_free_space_views", 0, v.len());
    for (i, view) in v.iter().enumerate() {
        c::cancelled(cancel)?;
        let depth = c::read_depth(&scene.dataset.join("depths").join(view.depth_name()))?;
        stats.decoded_views += 1;
        let grid = Grid::new(view, &depth, cal[i]);
        sizes.push(grid.raw.dimensions());
        let active = cal[i].confidence >= c::RELIABLE_CONFIDENCE && grid.valid.iter().any(|b| *b);
        if select.bounded {
            sketches.push(active.then(|| Sketch::new(&grid, sketch_side)));
            targets_xyz.push(if active {
                samples(view, &grid, cal[i].scale)
            } else {
                vec![]
            });
        } else {
            choices.push(if active {
                Choice::All
            } else {
                Choice::Ranked(vec![])
            })
        }
        spans.push(states.push(&vec![0; grid.valid.len()])?);
        grids.add(i, grid)?;
        scene.activity("stage_free_space_views", i + 1, v.len());
    }
    if select.bounded {
        scene.activity("rank_free_space_candidates", 0, v.len());
        for (i, xyz) in targets_xyz.iter().enumerate() {
            c::cancelled(cancel)?;
            choices.push(select.rank(Some(i), xyz, Some((&sketches, &cal))));
            scene.activity("rank_free_space_candidates", i + 1, v.len());
        }
    }
    for choice in &choices {
        stats.observe(choice.len(ids.len().saturating_sub(1)));
    }
    let mut sha = Sha256::new();
    for c in &choices {
        c.fingerprint(&mut sha)
    }
    stats.plan_sha256 = Some(format!("{:x}", sha.finalize()));
    let groups = kernel.batches(&ids, &sizes, false)?;
    let mut last = vec![None; v.len()];
    let mut group_for = vec![0; v.len()];
    for (n, ids) in groups.iter().enumerate() {
        for &id in ids {
            group_for[id] = n
        }
    }
    let mut targets = vec![vec![]; groups.len()];
    // Do not materialise the quadratic complete graph for legacy jobs.
    let mut all_sources = vec![];
    for (i, ch) in choices.iter().enumerate() {
        match ch {
            Choice::All => {
                last[i] = groups.iter().rposition(|ids| ids.len() > 1 || ids[0] != i);
                if last[i].is_some() {
                    all_sources.push(i);
                }
            }
            Choice::Ranked(a) => {
                let mut previous = None;
                for &id in a {
                    let g = group_for[id];
                    if previous != Some(g) {
                        targets[g].push(i);
                        last[i] = Some(g);
                        previous = Some(g)
                    }
                }
            }
        }
    }
    let mut done = 0;
    let total = v.len() as u64;
    let finish = |i: usize, grid: &Grid, state: &[u8]| -> Result<()> {
        let conflict = state.iter().map(|&s| s == 255).collect::<Vec<_>>();
        Ok(c::write_free_map(
            grid,
            state,
            &conflict,
            &dest.join(v[i].depth_name()),
        )?)
    };
    for (i, group) in last.iter().enumerate() {
        if group.is_none() {
            c::cancelled(cancel)?;
            let grid = grids.get(i)?;
            finish(i, &grid, &vec![0; spans[i].n])?;
            done += 1;
            progress(done, total)
        }
    }
    eprintln!("geometry free-space plan sources={} reliable={} max_candidates={} candidate_links={} decoded={}",v.len(),ids.len(),stats.max_candidates,stats.candidate_links,stats.decoded_views);
    for (g, ids) in groups.iter().enumerate() {
        if targets[g].is_empty() && all_sources.is_empty() {
            continue;
        }
        c::cancelled(cancel)?;
        let neighbors = ids
            .iter()
            .map(|&i| grids.get(i))
            .collect::<Result<Vec<_>>>()?;
        kernel.upload_free(ids, &neighbors, v, &cal)?;
        for &i in all_sources.iter().chain(&targets[g]) {
            if ids.len() == 1 && ids[0] == i {
                continue;
            }
            c::cancelled(cancel)?;
            let grid = grids.get(i)?;
            let mut state = vec![0; spans[i].n];
            states.get(spans[i], &mut state)?;
            kernel.free(
                ids,
                &neighbors,
                v,
                &cal,
                FreeTarget {
                    id: i,
                    grid: &grid,
                    mask: choices[i].mask(ids, Some(i)),
                    state: &mut state,
                },
                cancel,
            )?;
            if last[i] == Some(g) {
                finish(i, &grid, &state)?;
                done += 1;
                progress(done, total)
            } else {
                states.set(spans[i], &state)?
            }
        }
    }
    Ok(())
}

// Only the fields used by the classifier are staged. Keep their original f32
// bit patterns and original u64 PLY row number, including in external sort.
type Row = [u32; 12];
fn ordinal(row: &Row) -> u64 {
    row[0] as u64 | ((row[1] as u64) << 32)
}
fn position(row: &Row) -> V3 {
    std::array::from_fn(|i| f32::from_bits(row[2 + i]) as f64)
}
fn gaussian(row: &Row) -> Result<Gaussian> {
    let f = |i: usize| f32::from_bits(row[i]) as f64;
    let rot = c::quaternion_matrix([f(8), f(9), f(10), f(11)])?;
    let scales = [f(5).exp(), f(6).exp(), f(7).exp()];
    let p = position(row);
    if scales.iter().chain(&p).any(|v| !v.is_finite()) {
        return Err(c::invalid("Non-finite Gaussian extent").into());
    }
    Ok(Gaussian {
        position: p,
        axes: rot.map(|r| std::array::from_fn(|i| r[i] * scales[i])),
    })
}
fn morton(p: V3, lo: V3, hi: V3) -> u64 {
    let mut key = 0;
    for d in 0..3 {
        let a = if hi[d] > lo[d] {
            ((p[d] - lo[d]) / (hi[d] - lo[d]) * 2097151.).clamp(0., 2097151.) as u64
        } else {
            0
        };
        for b in 0..21 {
            key |= ((a >> b) & 1) << (3 * b + d);
        }
    }
    key
}
// Merged bounded runs give globally spatial groups, not arbitrary consecutive
// slices of the PLY. No complete position array or re-ordered PLY is needed.
fn spatial_rows(
    source: &Path,
    dir: &Path,
    bounded: bool,
    cancel: &CancellationToken,
    mut emit: impl FnMut(Row) -> Result<()>,
) -> Result<u64> {
    use std::io::BufReader;
    let (mut input, l) = c::checked_layout(source)?;
    let count = l.count;
    if count.checked_mul(56).is_none_or(|n| n > DISK_LIMIT) {
        return Err(c::invalid("Geometry point scratch limit").into());
    }
    let offsets = [
        "x", "y", "z", "scale_0", "scale_1", "scale_2", "rot_0", "rot_1", "rot_2", "rot_3",
    ]
    .map(|s| l.offsets[s]);
    let mut raw = vec![0; l.stride];
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    if bounded {
        for i in 0..count {
            if i % 4096 == 0 {
                c::cancelled(cancel)?
            }
            input.read_exact(&mut raw)?;
            for d in 0..3 {
                let p = c::read_float(&raw, offsets[d]);
                if !p.is_finite() {
                    return Err(c::invalid("Non-finite Gaussian center").into());
                }
                lo[d] = lo[d].min(p);
                hi[d] = hi[d].max(p);
            }
        }
        input.seek(SeekFrom::Start(l.header.len() as u64))?;
    }
    let mut runs: Vec<BufReader<File>> = vec![];
    let mut chunk = vec![];
    for i in 0..count {
        if i % 4096 == 0 {
            c::cancelled(cancel)?
        }
        input.read_exact(&mut raw)?;
        let mut row = [0; 12];
        row[0] = i as u32;
        row[1] = (i >> 32) as u32;
        for (k, o) in offsets.iter().enumerate() {
            row[2 + k] = u32::from_le_bytes(raw[*o..*o + 4].try_into().unwrap());
        }
        if !bounded {
            emit(row)?;
            continue;
        }
        chunk.push((morton(position(&row), lo, hi), row));
        if chunk.len() == 65536 || i + 1 == count {
            chunk.sort_unstable_by_key(|(k, r)| (*k, ordinal(r)));
            if runs.is_empty() && i + 1 == count {
                for (_, row) in chunk.drain(..) {
                    emit(row)?
                }
                return Ok(count);
            }
            let mut file = BufWriter::new(tempfile::tempfile_in(dir)?);
            for (k, r) in chunk.drain(..) {
                file.write_all(&k.to_ne_bytes())?;
                file.write_all(bytemuck::bytes_of(&r))?
            }
            let mut file = file.into_inner().map_err(|e| e.into_error())?;
            file.seek(SeekFrom::Start(0))?;
            runs.push(BufReader::new(file));
        }
    }
    use std::cmp::Reverse;
    fn next(reader: &mut std::io::BufReader<File>) -> Result<Option<(u64, Row)>> {
        use std::io::BufRead;
        if reader.fill_buf()?.is_empty() {
            return Ok(None);
        }
        let mut k = [0; 8];
        let mut r = [0; 12];
        reader.read_exact(&mut k)?;
        reader.read_exact(bytemuck::bytes_of_mut(&mut r))?;
        Ok(Some((u64::from_ne_bytes(k), r)))
    }
    let mut heap = BinaryHeap::new();
    for (i, r) in runs.iter_mut().enumerate() {
        if let Some((k, row)) = next(r)? {
            heap.push(Reverse((k, ordinal(&row), i, row)));
        }
    }
    let mut n = 0;
    while let Some(Reverse((_, _, i, row))) = heap.pop() {
        if n % 4096 == 0 {
            c::cancelled(cancel)?
        }
        n += 1;
        emit(row)?;
        if let Some((k, row)) = next(&mut runs[i])? {
            heap.push(Reverse((k, ordinal(&row), i, row)));
        }
    }
    Ok(count)
}
struct PointGroup {
    rows: Span,
    counts: Span,
    choice: Choice,
    n: usize,
    stride: usize,
}
impl PointGroup {
    fn rows(&self, store: &mut Bytes) -> Result<Vec<Row>> {
        let mut out = vec![[0; 12]; self.n];
        store.get(self.rows, bytemuck::cast_slice_mut(&mut out))?;
        Ok(out)
    }
    fn counts(&self, store: &mut Bytes) -> Result<Vec<u32>> {
        let mut out = vec![0; self.n * self.stride];
        store.get(self.counts, bytemuck::cast_slice_mut(&mut out))?;
        Ok(out)
    }
}
fn independent(g: &Gaussian, bits: &[u32], ids: &[usize], v: &[View]) -> bool {
    let cosine = c::independent_cosine();
    for (n, &word) in bits.iter().enumerate() {
        let mut w = word;
        while w != 0 {
            let j = n * 32 + w.trailing_zeros() as usize;
            w &= w - 1;
            let a = c::sub(v[ids[j]].center, g.position);
            for (k, &prev) in bits[..=n].iter().enumerate() {
                let mut p = if k == n {
                    prev & ((1u32 << (j % 32)) - 1)
                } else {
                    prev
                };
                while p != 0 {
                    let i = k * 32 + p.trailing_zeros() as usize;
                    p &= p - 1;
                    if c::independent_pair(a, c::sub(v[ids[i]].center, g.position), cosine) {
                        return true;
                    }
                }
            }
        }
    }
    false
}
fn outside(center: V3, v: &View, size: (u32, u32)) -> bool {
    // The exact classifier requires the centre pixel as well as the ellipse
    // offsets. Use the same expression order, not an approximate AABB test.
    let p = v.camera_point(center);
    if p[2] <= c::CULL_NEAR_PLANE {
        return true;
    }
    let (w, h) = (size.0 as f64, size.1 as f64);
    let c = v.camera;
    let x = p[0] / p[2] * (c.fx * w / c.width as f64) + c.cx * w / c.width as f64;
    let y = p[1] / p[2] * (c.fy * h / c.height as f64) + c.cy * h / c.height as f64;
    !(x >= 0. && y >= 0. && x < w && y < h)
}
fn slice(s: Span, at: usize, n: usize) -> Span {
    debug_assert!(at + n <= s.n);
    Span {
        at: s.at + at as u64,
        n,
        disk: s.disk,
    }
}
// Fixed, original-index output. RAM up to 64 MiB, project-local scratch
// otherwise. Avoid an unbounded vector even for very large old models.
impl Bytes {
    fn zeros(&mut self, n: usize) -> Result<Span> {
        if n <= self.limit.saturating_sub(self.memory.len()) {
            return self.push(&vec![0; n]);
        }
        let at = self.end;
        self.end = at
            .checked_add(n as u64)
            .filter(|n| *n <= DISK_LIMIT)
            .ok_or_else(|| c::invalid("Geometry scratch size limit"))?;
        self.file.set_len(self.end)?;
        Ok(Span { at, n, disk: true })
    }
}
pub const GUARD_MAX: u64 = 256_000_000;
#[allow(clippy::too_many_arguments)]
pub fn votes(
    scene: &Scene,
    source: &Path,
    dest: &Path,
    kernel: &mut impl Kernel,
    cancel: &CancellationToken,
    mut progress: impl FnMut(u64, u64),
    stats: &mut Stats,
    guard_max: u64,
) -> Result<Option<u32>> {
    let v = scene.views;
    let ids = scene.reliable();
    if !c::multiple_reliable_sources(ids.iter().map(|&i| &scene.cal[&v[i].key()])) {
        return Ok(None);
    }
    let dir = dest
        .parent()
        .ok_or_else(|| c::invalid("Missing geometry output parent"))?;
    let cal = scene.scales()?;
    let selector = Selector::new(v, &ids, scene.policy);
    let mut positions = Bytes::new(dir, 64 * MIB)?;
    let mut counts = Bytes::new(dir, 64 * MIB)?;
    let mut groups = vec![];
    let mut chunk = vec![];
    let group_size = GROUP.min((8 * MIB / (4 + ids.len().div_ceil(8))).max(1));
    let mut sha = Sha256::new();
    let mut flush = |chunk: &mut Vec<Row>| -> Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        let n = chunk.len();
        let samples = (0..n.min(16))
            .map(|i| position(&chunk[i * (n - 1) / (n.min(16) - 1).max(1)]))
            .collect::<Vec<_>>();
        let choice = selector.pick(None, &samples);
        let width = choice.len(ids.len());
        stats.observe(width);
        choice.fingerprint(&mut sha);
        for r in chunk.iter() {
            sha.update(ordinal(r).to_le_bytes())
        }
        let stride = 1 + width.div_ceil(32);
        let group = PointGroup {
            rows: positions.push(bytemuck::cast_slice(chunk))?,
            counts: counts.zeros(n * stride * 4)?,
            choice,
            n,
            stride,
        };
        groups.push(group);
        chunk.clear();
        Ok(())
    };
    scene.activity("group_gaussians", 0, 1);
    let count = spatial_rows(source, dir, selector.bounded, cancel, |r| {
        chunk.push(r);
        if chunk.len() == group_size {
            flush(&mut chunk)?
        }
        Ok(())
    })?;
    flush(&mut chunk)?;
    scene.activity("group_gaussians", 1, 1);
    stats.plan_sha256 = Some(format!("{:x}", sha.finalize()));
    let mut sizes = vec![(0, 0); v.len()];
    let mut depths = Rasters::new(dir, v.len())?;
    scene.activity("stage_vote_views", 0, ids.len());
    for (ordinal, &i) in ids.iter().enumerate() {
        c::cancelled(cancel)?;
        let d = c::read_depth(&scene.dataset.join("depths").join(v[i].depth_name()))?;
        sizes[i] = d.dimensions();
        depths.add(i, d)?;
        stats.decoded_views += 1;
        scene.activity("stage_vote_views", ordinal + 1, ids.len());
    }
    let batches = kernel.batches(&ids, &sizes, true)?;
    let mut last = vec![None; groups.len()];
    let mut owners = vec![0; v.len()];
    for (n, ids) in batches.iter().enumerate() {
        for &id in ids {
            owners[id] = n
        }
    }
    let mut active = vec![vec![]; batches.len()];
    let mut all_groups = vec![];
    for (i, g) in groups.iter().enumerate() {
        match &g.choice {
            Choice::All => {
                all_groups.push(i);
                last[i] = batches.len().checked_sub(1);
            }
            Choice::Ranked(r) => {
                for &id in r {
                    let b = owners[id];
                    if last[i] != Some(b) {
                        active[b].push(i);
                        last[i] = Some(b)
                    }
                }
            }
        }
    }
    eprintln!(
        "geometry votes plan groups={} reliable={} max_candidates={} candidate_links={} decoded={}",
        groups.len(),
        ids.len(),
        stats.max_candidates,
        stats.candidate_links,
        stats.decoded_views
    );
    let mut done = groups
        .iter()
        .zip(&last)
        .filter(|(_, g)| g.is_none())
        .map(|(p, _)| p.n as u64)
        .sum::<u64>();
    for (k, batch) in batches.iter().enumerate() {
        if active[k].is_empty() && all_groups.is_empty() {
            continue;
        }
        c::cancelled(cancel)?;
        let maps = batch
            .iter()
            .map(|&id| depths.get(id))
            .collect::<Result<Vec<_>>>()?;
        kernel.upload_depth(batch, &maps, v, &cal)?;
        for &i in all_groups.iter().chain(&active[k]) {
            c::cancelled(cancel)?;
            let g = &groups[i];
            let mask = g.choice.mask(batch, None);
            let rows = g.rows(&mut positions)?;
            let points = rows.iter().map(gaussian).collect::<Result<Vec<_>>>()?;
            let mut state = g.counts(&mut counts)?;
            let hits = kernel.vote(batch, &maps, v, &cal, &points, mask, cancel)?;
            if hits.len() != g.n {
                return Err(c::invalid("Geometry vote result length mismatch").into());
            }
            let list = match &g.choice {
                Choice::All => &ids,
                Choice::Ranked(r) => r,
            };
            for ([mut empty, surface], rec) in
                hits.into_iter().zip(state.chunks_exact_mut(g.stride))
            {
                rec[0] += surface.count_ones();
                while empty != 0 {
                    let j = empty.trailing_zeros() as usize;
                    empty &= empty - 1;
                    let slot = list
                        .binary_search(&batch[j])
                        .map_err(|_| c::invalid("Vote outside primary candidates"))?;
                    rec[1 + slot / 32] |= 1 << (slot % 32)
                }
            }
            counts.set(g.counts, bytemuck::cast_slice(&state))?;
            if last[i] == Some(k) {
                done += g.n as u64;
                if done < count {
                    progress(done, count)
                }
            }
        }
    }
    // Put candidate priorities on the original PLY index domain. Sorting by
    // descending votes then ascending row must not depend on batch size.
    let n = usize::try_from(count)?;
    let mut records = Bytes::new(dir, 96 * MIB)?;
    let all = records.zeros(
        n.checked_mul(9)
            .ok_or_else(|| c::invalid("Geometry vote size overflow"))?,
    )?;
    let mut owner = Bytes::new(dir, 64 * MIB)?;
    let locations = owner.zeros(if selector.bounded {
        n.checked_mul(4)
            .ok_or_else(|| c::invalid("Geometry guard size overflow"))?
    } else {
        0
    })?;
    let mut bins = [0u64; LIMIT + 1];
    let mut max = 0;
    for (i, g) in groups.iter().enumerate() {
        c::cancelled(cancel)?;
        let state = g.counts(&mut counts)?;
        let list = match &g.choice {
            Choice::All => &ids,
            Choice::Ranked(r) => r,
        };
        for (row, rec) in g
            .rows(&mut positions)?
            .iter()
            .zip(state.chunks_exact(g.stride))
        {
            let bits = &rec[1..];
            let empty = bits.iter().map(|w| w.count_ones()).sum();
            let point = gaussian(row)?;
            let vote = c::Votes {
                empty,
                surface: rec[0],
                independent: empty >= 2 && independent(&point, bits, list, v),
            };
            let mut bytes = vote.encode();
            let idx = ordinal(row) as usize;
            if vote.eligible(2) {
                if selector.bounded {
                    bytes[8] |= 2;
                    bins[empty as usize] += 1;
                    owner.set(
                        slice(locations, idx * 4, 4),
                        &u32::try_from(i)?.to_ne_bytes(),
                    )?
                } else {
                    max = max.max(empty)
                }
            }
            records.set(slice(all, idx * 9, 9), &bytes)?;
        }
    }
    if selector.bounded {
        let mut remaining = count.saturating_mul(64).min(guard_max);
        // Reserve a complete omitted-camera sweep before admitting a point.
        // Unspent reservations (early veto) do not authorize partial certificates.
        let mut admitted = vec![false; groups.len()];
        let mut selected = Bytes::new(dir, 32 * MIB)?;
        let marks = selected.zeros(n)?;
        for score in (2..=LIMIT).rev() {
            if bins[score] == 0 {
                continue;
            }
            for first in (0..n).step_by(16384) {
                c::cancelled(cancel)?;
                if remaining < (ids.len() - LIMIT) as u64 {
                    break;
                }
                let m = (n - first).min(16384);
                let mut data = vec![0; m * 9];
                records.get(slice(all, first * 9, m * 9), &mut data)?;
                let mut flags = vec![0; m];
                selected.get(slice(marks, first, m), &mut flags)?;
                for (j, r) in data.as_chunks::<9>().0.iter().enumerate() {
                    if r[8] & 2 == 0
                        || u32::from_le_bytes(r[..4].try_into().unwrap()) as usize != score
                    {
                        continue;
                    }
                    let mut group = [0; 4];
                    owner.get(slice(locations, (first + j) * 4, 4), &mut group)?;
                    let i = u32::from_ne_bytes(group) as usize;
                    let cost = (ids.len() - groups[i].choice.len(ids.len())) as u64;
                    if cost <= remaining {
                        remaining -= cost;
                        admitted[i] = true;
                        flags[j] = 1
                    }
                }
                selected.set(slice(marks, first, m), &flags)?;
            }
        }
        // Only guard points are loaded here. Spool records in compact group
        // blocks rather than seeking through the full original PLY per camera.
        let mut guarded = Bytes::new(dir, 64 * MIB)?;
        let mut blocks = vec![];
        for (i, g) in groups.iter().enumerate() {
            if !admitted[i] {
                continue;
            }
            c::cancelled(cancel)?;
            let mut rows = vec![];
            for row in g.rows(&mut positions)? {
                let mut f = [0];
                selected.get(slice(marks, ordinal(&row) as usize, 1), &mut f)?;
                if f[0] != 0 {
                    rows.push(row)
                }
            }
            let s = guarded.push(bytemuck::cast_slice(&rows))?;
            blocks.push((i, s, rows.len()));
        }
        scene.activity("verify_omitted_surfaces", 0, ids.len());
        for (ordinal_in_phase, &id) in ids.iter().enumerate() {
            c::cancelled(cancel)?;
            let mut map = None;
            for (i, s, n) in &mut blocks {
                if *n == 0 || groups[*i].choice.contains(id) {
                    continue;
                }
                let mut rows = vec![[0u32; 12]; *n];
                guarded.get(slice(*s, 0, *n * 48), bytemuck::cast_slice_mut(&mut rows))?;
                let mut keep = 0;
                for k in 0..*n {
                    if k % 512 == 0 {
                        c::cancelled(cancel)?
                    }
                    stats.guard_pairs += 1;
                    let veto = if outside(position(&rows[k]), &v[id], sizes[id]) {
                        false
                    } else {
                        if map.is_none() {
                            map = Some(depths.get(id)?)
                        }
                        c::classify(&gaussian(&rows[k])?, &v[id], map.as_ref().unwrap(), cal[id])
                            == c::Vote::Surface
                    };
                    if veto {
                        stats.guard_vetoes += 1;
                        let idx = ordinal(&rows[k]) as usize;
                        let mut b = [0; 9];
                        records.get(slice(all, idx * 9, 9), &mut b)?;
                        b[4..8].copy_from_slice(&1u32.to_le_bytes());
                        b[8] &= !2;
                        records.set(slice(all, idx * 9, 9), &b)?
                    } else {
                        rows[keep] = rows[k];
                        keep += 1
                    }
                }
                if keep != *n {
                    *n = keep;
                    guarded.set(slice(*s, 0, keep * 48), bytemuck::cast_slice(&rows[..keep]))?
                }
            }
            scene.activity("verify_omitted_surfaces", ordinal_in_phase + 1, ids.len());
        }
        for (_, s, n) in blocks {
            let mut rows = vec![[0u32; 12]; n];
            guarded.get(slice(s, 0, n * 48), bytemuck::cast_slice_mut(&mut rows))?;
            for row in rows {
                let idx = ordinal(&row) as usize;
                let mut b = [0; 9];
                records.get(slice(all, idx * 9, 9), &mut b)?;
                b[8] &= !2;
                max = max.max(u32::from_le_bytes(b[..4].try_into().unwrap()));
                records.set(slice(all, idx * 9, 9), &b)?
            }
        }
    }
    let mut writer = BufWriter::new(File::options().write(true).create_new(true).open(dest)?);
    for first in (0..n).step_by(16384) {
        c::cancelled(cancel)?;
        let len = (n - first).min(16384) * 9;
        let mut buf = vec![0; len];
        records.get(slice(all, first * 9, len), &mut buf)?;
        stats.guard_unverified += buf
            .as_chunks::<9>()
            .0
            .iter()
            .filter(|r| r[8] & 2 != 0)
            .count() as u64;
        writer.write_all(&buf)?;
    }
    writer.flush()?;
    writer.get_ref().sync_all()?;
    progress(count, count);
    Ok(Some(max))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn view(i: usize) -> View {
        View {
            name: format!("v{i:04}.jpg"),
            camera: crate::Pinhole {
                width: 32,
                height: 32,
                fx: 24.,
                fy: 24.,
                cx: 16.,
                cy: 16.,
            },
            center: [(i as f64 - 35.) * 0.005, 0., 0.],
            rotation: [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
        }
    }
    fn fixture(dir: &Path, n: usize) -> (Vec<View>, BTreeMap<String, Calibration>) {
        std::fs::create_dir(dir.join("depths")).unwrap();
        let views = (0..n).map(view).collect::<Vec<_>>();
        let cal = views
            .iter()
            .map(|v| {
                Depth::from_pixel(32, 32, image::Luma([32768]))
                    .save(dir.join("depths").join(v.depth_name()))
                    .unwrap();
                (
                    v.key(),
                    Calibration {
                        erp_parent: None,
                        scale: 4.,
                        confidence: 1.,
                        points: 100,
                        coverage: 1.,
                        check_error: None,
                    },
                )
            })
            .collect();
        (views, cal)
    }
    fn ply(dir: &Path, n: usize) -> std::path::PathBuf {
        let path = dir.join("gaussians.ply");
        let mut file = std::io::BufWriter::new(File::create(&path).unwrap());
        write!(
            file,
            "ply\nformat binary_little_endian 1.0\nelement vertex {n}\n"
        )
        .unwrap();
        for name in [
            "x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1",
            "scale_2", "rot_0", "rot_1", "rot_2", "rot_3",
        ] {
            writeln!(file, "property float {name}").unwrap()
        }
        writeln!(file, "end_header").unwrap();
        for _ in 0..n {
            let fields: [f32; 14] = [0., 0., 1., 0., 0., 0., 0., -8., -8., -8., 1., 0., 0., 0.];
            for f in fields {
                file.write_all(&f.to_le_bytes()).unwrap()
            }
        }
        file.flush().unwrap();
        path
    }
    #[test]
    fn omitted_surface_veto_and_budget_exhaustion_preserve_genuine_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (v, cals) = fixture(root, 70);
        let raw = ply(root, 4);
        let ids = (0..70).collect::<Vec<_>>();
        let scene = Scene {
            activity: None,
            views: &v,
            cal: &cals,
            dataset: root,
            policy: Some(Policy::Bounded64V2),
        };
        let choice = Selector::new(&v, &ids, scene.policy).pick(None, &[[0., 0., 1.]]);
        assert_eq!(choice.len(70), 64);
        let omitted = ids.iter().find(|&&i| !choice.contains(i)).unwrap();
        let run = |name, limit| {
            let mut stats = Stats::default();
            let p = root.join(name);
            let max = votes(
                &scene,
                &raw,
                &p,
                &mut Cpu,
                &CancellationToken::new(),
                |_, _| {},
                &mut stats,
                limit,
            )
            .unwrap();
            let records = std::fs::read(p)
                .unwrap()
                .as_chunks::<9>()
                .0
                .iter()
                .map(|r| c::Votes::guarded(*r, 2).unwrap())
                .collect::<Vec<_>>();
            (max, records, stats)
        };
        let (max, records, stats) = run("limited", 6);
        assert_eq!(max, Some(64));
        assert_eq!(stats.guard_pairs, 6);
        assert_eq!(stats.guard_unverified, 3);
        assert_eq!(stats.decoded_views, 70);
        for (i, (v, cert)) in records.iter().enumerate() {
            assert_eq!(
                (v.empty, v.surface, v.independent, *cert),
                (64, 0, true, i == 0)
            )
        }
        Depth::from_pixel(32, 32, image::Luma([16384]))
            .save(root.join("depths").join(v[*omitted].depth_name()))
            .unwrap();
        let (max, records, stats) = run("veto", GUARD_MAX);
        assert_eq!(max, Some(0));
        assert_eq!(stats.guard_vetoes, 4);
        assert!(stats.guard_pairs <= 24);
        for (r, verified) in records {
            assert_eq!(r.empty, 64);
            assert_eq!(r.surface, 1);
            assert!(verified);
            assert!(!r.eligible(2))
        }
        let mut malformed = [0; 9];
        malformed[8] = 3;
        assert!(c::Votes::guarded(malformed, 1).is_err());
        malformed[8] = 4;
        assert!(c::Votes::guarded(malformed, 2).is_err());
    }
    #[test]
    fn small_and_legacy_jobs_are_bit_identical_to_exhaustive_reference() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (v, cal) = fixture(root, 70);
        let raw = ply(root, 6);
        let cancel = CancellationToken::new();
        for (n, policy) in [(32, Some(Policy::Bounded64V2)), (70, None)] {
            let dest = root.join(format!("new{n}"));
            let old = root.join(format!("old{n}"));
            let scene = Scene {
                activity: None,
                views: &v[..n],
                cal: &cal,
                dataset: root,
                policy,
            };
            let mut stats = Stats::default();
            free(&scene, &dest, &mut Cpu, &cancel, |_, _| {}, &mut stats).unwrap();
            assert_eq!(stats.decoded_views, n as u64);
            assert_eq!(stats.max_candidates, n - 1);
            c::free_space_maps(&v[..n], &cal, root, &old, &cancel, |_, _| {}).unwrap();
            for v in &v[..n] {
                assert_eq!(
                    std::fs::read(dest.join(v.depth_name())).unwrap(),
                    std::fs::read(old.join(v.depth_name())).unwrap()
                );
            }
            let p = dest.join("votes.bin");
            let old = old.join("votes.bin");
            let a = votes(
                &scene,
                &raw,
                &p,
                &mut Cpu,
                &cancel,
                |_, _| {},
                &mut Stats::default(),
                GUARD_MAX,
            )
            .unwrap();
            assert_eq!(
                a,
                c::compute_votes(&raw, root, &v[..n], &cal, &old, &cancel, |_, _| {}).unwrap()
            );
            assert_eq!(std::fs::read(p).unwrap(), std::fs::read(old).unwrap());
        }
    }
    #[test]
    fn camera_index_and_spill_are_deterministic() -> Result<()> {
        let views = (0..4500).map(view).collect::<Vec<_>>();
        let ids = (0..views.len()).collect::<Vec<_>>();
        let selector = Selector::new(&views, &ids, Some(Policy::Bounded64V2));
        let mut heap = BinaryHeap::new();
        selector
            .tree
            .as_ref()
            .unwrap()
            .nearest([1., 0., 0.], &views, &mut heap);
        assert_eq!(heap.len(), 256);
        let mut exact = ids.clone();
        exact.sort_by_key(|&i| (distance(views[i].center, [1., 0., 0.]).to_bits(), i));
        assert_eq!(
            heap.into_sorted_vec()
                .into_iter()
                .map(|v| v.1)
                .collect::<Vec<_>>(),
            exact[..256]
        );
        let dir = tempfile::tempdir().unwrap();
        let mut store = Bytes::new(dir.path(), 2)?;
        let a = store.push(&[1, 2])?;
        let b = store.push(&[3, 4, 5])?;
        let mut buf = [0; 2];
        assert!(!a.disk && b.disk);
        store.set(slice(b, 1, 2), &[11, 12])?;
        store.get(slice(b, 1, 2), &mut buf)?;
        assert_eq!(buf, [11, 12]);
        store.get(a, &mut buf)?;
        assert_eq!(buf, [1, 2]);
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    }
}
