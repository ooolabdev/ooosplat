//! Calibration of faces whose valid area can be much smaller than the raster.
//! Keep the first pass immutable: a repaired face is never a reference.
use super::core::{RELIABLE_CONFIDENCE, V3};
use super::{
    cancelled, confidence, core, erp, fit, image_error, invalid, median, read_depth, Calibration,
    Depth, Model, Result, View,
};
use crate::reconstruction::direct_input::image_path;
use image::ImageDecoder;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};
use tokio_util::sync::CancellationToken;

#[path = "panorama_support.rs"]
mod support;
#[cfg(test)]
#[path = "panorama_tests.rs"]
mod tests;

// The calibration grid is in the training camera, independent of the dimensions
// of the sanitized input or depth map. Alpha alone defines the denominator.
struct Area {
    alpha: Option<image::GrayImage>,
    weights: [f64; 16],
}

impl Area {
    fn load(root: Option<&Path>, view: &View, cancel: &CancellationToken) -> Result<Self> {
        let full = Self {
            alpha: None,
            weights: [1. / 16.; 16],
        };
        let Some(root) = root else { return Ok(full) };
        let input = image_path(root, &view.name)?;
        let mut decoder = image::ImageReader::open(input)?
            .with_guessed_format()?
            .into_decoder()
            .map_err(image_error)?;
        // An untouched RGB source can still be much larger than the depth map.
        if !decoder.color_type().has_alpha() {
            return Ok(full);
        }
        cancelled(cancel)?;
        let mut limits = image::Limits::default();
        limits.reserve(decoder.total_bytes()).map_err(image_error)?;
        decoder.set_limits(limits).map_err(image_error)?;
        let rgba = image::DynamicImage::from_decoder(decoder)
            .map_err(image_error)?
            .into_rgba8();
        let (w, h) = rgba.dimensions();
        let mut alpha = image::GrayImage::new(w, h);
        let mut weights = [0.; 16];
        for (y, row) in rgba.rows().enumerate() {
            if y % 64 == 0 {
                cancelled(cancel)?;
            }
            for (x, pixel) in row.enumerate() {
                if pixel[3] != 0 {
                    alpha.as_mut()[y * w as usize + x] = 255;
                    weights[4 * x / w as usize + 4 * (4 * y / h as usize)] += 1.;
                }
            }
        }
        let pixels = f64::from(w) * f64::from(h);
        Ok(Self {
            alpha: Some(alpha),
            weights: weights.map(|n| n / pixels),
        })
    }

    fn visible(&self, [u, v]: [f64; 2]) -> bool {
        self.alpha.as_ref().is_none_or(|a| {
            a.get_pixel(
                (u * f64::from(a.width())) as u32,
                (v * f64::from(a.height())) as u32,
            )[0] != 0
        })
    }

    fn coverage(&self, samples: &[Sample]) -> f64 {
        let area = self.weights.iter().sum::<f64>();
        if area < 0.25 || samples.is_empty() {
            return 0.;
        }
        let mut tiles = [false; 16];
        let (mut x, mut y, mut xx, mut yy, mut xy) = (0., 0., 0., 0., 0.);
        for s in samples {
            let [u, v] = s.uv;
            tiles[(4. * u) as usize + 4 * (4. * v) as usize] = true;
            x += u;
            y += v;
            xx += u * u;
            yy += v * v;
            xy += u * v;
        }
        let n = samples.len() as f64;
        // A diagonal line can cross many cells. Require standard deviation of
        // at least a quarter tile along the minor principal axis too.
        let a = (xx - x * x / n) / n;
        let b = (yy - y * y / n) / n;
        let c = (xy - x * y / n) / n;
        if a + b - (a - b).hypot(2. * c) < 2. / 256. || tiles.iter().filter(|&&v| v).count() < 4 {
            return 0.;
        }
        self.weights
            .iter()
            .zip(tiles)
            .filter_map(|(&w, valid)| valid.then_some(w))
            .sum::<f64>()
            / area
    }
}

#[derive(Clone, Copy)]
struct Sample {
    world: V3,
    xy: [f64; 2],
    uv: [f64; 2],
    z: f64,
    raw: u16,
}

impl Sample {
    fn ratio(self) -> f64 {
        self.z * 65535. / f64::from(self.raw)
    }
    fn fold(self) -> usize {
        (self.xy[0] as usize / 64 + self.xy[1] as usize / 64) % 2
    }
    fn cell(self) -> [u32; 2] {
        self.xy.map(|v| v as u32 / 4)
    }
}

struct Raster<'a> {
    view: &'a View,
    depth: Depth,
    area: Area,
}

impl Raster<'_> {
    fn sample(&self, world: V3, measured: Option<[f64; 2]>) -> Option<Sample> {
        let view = self.view;
        let [x, y, z] = view.camera_point(world);
        if !z.is_finite() || z <= 0. {
            return None;
        }
        let c = view.camera;
        let xy = measured.unwrap_or_else(|| [c.fx * x / z + c.cx, c.fy * y / z + c.cy]);
        let uv = [xy[0] / f64::from(c.width), xy[1] / f64::from(c.height)];
        if !uv.into_iter().all(|v| (0.0..1.0).contains(&v)) || !self.area.visible(uv) {
            return None;
        }
        let [i, j] = self.pixel(xy);
        let raw = self.depth.get_pixel(i, j)[0];
        let s = Sample {
            world,
            xy,
            uv,
            z,
            raw,
        };
        (raw > 0 && raw < u16::MAX && s.ratio().is_finite()).then_some(s)
    }

    fn pixel(&self, [x, y]: [f64; 2]) -> [u32; 2] {
        let c = self.view.camera;
        [
            (x * f64::from(self.depth.width()) / f64::from(c.width)) as u32,
            (y * f64::from(self.depth.height()) / f64::from(c.height)) as u32,
        ]
    }

    fn score(&self, samples: &[Sample], parent: Option<u32>) -> Calibration {
        let obs: Vec<_> = samples.iter().map(|s| (s.xy[0], s.xy[1], s.z)).collect();
        let mut cal = fit(&self.depth, self.view.camera, &obs);
        cal.erp_parent = parent;
        cal.coverage = self.area.coverage(samples);
        cal.confidence = cal
            .check_error
            .map_or(0., |e| confidence(cal.points, cal.coverage, e));
        cal
    }
}

struct Scene<'a> {
    model: &'a Model,
    views: &'a [View],
    dataset: &'a Path,
    erp: Option<&'a erp::FaceAnchors>,
    rig: &'a BTreeMap<String, u32>,
    validity: Option<&'a Path>,
    points: HashMap<u64, V3>,
    cancel: &'a CancellationToken,
}

struct Face {
    group: u32,
    first: Calibration,
    references: Vec<V3>,
    range: f64,
}

impl Scene<'_> {
    fn raster(&self, index: usize) -> Result<Raster<'_>> {
        cancelled(self.cancel)?;
        let view = &self.views[index];
        let depth = read_depth(&self.dataset.join("depths").join(view.depth_name()))?;
        let area = Area::load(self.validity, view, self.cancel)?;
        Ok(Raster { view, depth, area })
    }

    fn measured(&self, i: usize, raster: &Raster<'_>) -> Result<Vec<Sample>> {
        let mut seen = HashSet::new();
        let mut pixels = HashSet::new();
        let mut samples = Vec::new();
        let mut add = |xyz: V3, xy| {
            if let Some(s) = raster.sample(xyz, xy) {
                if seen.insert(xyz.map(f64::to_bits)) && pixels.insert(raster.pixel(s.xy)) {
                    samples.push(s);
                }
            }
        };
        if let Some((_, points)) = self.erp.and_then(|erp| erp.for_view(&raster.view.name)) {
            for (j, &world) in points.iter().enumerate() {
                if j % 1024 == 0 {
                    cancelled(self.cancel)?;
                }
                add(world, None);
            }
        } else {
            for (j, o) in self.model.images[i].observations.iter().enumerate() {
                if j % 1024 == 0 {
                    cancelled(self.cancel)?;
                }
                if let Some(world) = o.point.and_then(|id| self.points.get(&id)) {
                    add(*world, Some([o.x, o.y]));
                }
            }
        }
        Ok(samples)
    }

    fn first_pass(&self) -> Result<(BTreeMap<String, Calibration>, BTreeMap<usize, Face>)> {
        let mut output = BTreeMap::new();
        let mut faces = BTreeMap::new();
        // At most 24 MiB of frozen world coordinates, even on long captures.
        let limit = (1_048_576 / self.views.len().max(1)).min(2048);
        for (i, view) in self.views.iter().enumerate() {
            cancelled(self.cancel)?;
            let parent = self
                .erp
                .and_then(|e| e.for_view(&view.name))
                .map(|(id, _)| id);
            let Some(group) = parent.or_else(|| self.rig.get(&view.name).copied()) else {
                // Ordinary photos in a mixed panorama session keep the exact old fit.
                let depth = read_depth(&self.dataset.join("depths").join(view.depth_name()))?;
                let obs = self.model.images[i]
                    .observations
                    .iter()
                    .filter_map(|o| {
                        Some((o.x, o.y, view.camera_point(*self.points.get(&o.point?)?)[2]))
                    })
                    .collect::<Vec<_>>();
                output.insert(view.key(), fit(&depth, view.camera, &obs));
                continue;
            };
            let raster = self.raster(i)?;
            let samples = self.measured(i, &raster)?;
            let first = raster.score(&samples, parent);
            output.insert(view.key(), first);
            let mut face = Face {
                group,
                first,
                references: Vec::new(),
                range: 0.,
            };
            if first.confidence >= RELIABLE_CONFIDENCE && limit > 0 {
                face.range = median(samples.iter().map(|s| s.z).collect());
                face.references = samples
                    .iter()
                    .step_by(samples.len().div_ceil(limit))
                    .filter(|s| raster.trusted(s, first.scale))
                    .map(|s| s.world)
                    .collect();
            }
            faces.insert(i, face);
        }
        Ok((output, faces))
    }
}

pub(crate) fn calibrate_panorama(
    model: &Model,
    views: &[View],
    dataset: &Path,
    erp: Option<&erp::FaceAnchors>,
    rig_frames: &BTreeMap<String, u32>,
    validity_root: Option<&Path>,
    cancel: &CancellationToken,
) -> Result<BTreeMap<String, Calibration>> {
    cancelled(cancel)?;
    if model.images.len() != views.len()
        || model
            .images
            .iter()
            .zip(views)
            .any(|(im, v)| im.pose.name != v.name)
        || (erp.is_some() && !rig_frames.is_empty())
    {
        return Err(invalid("Inconsistent panorama calibration views"));
    }
    let mut points = HashMap::with_capacity(model.points.len());
    for (i, p) in model.points.iter().enumerate() {
        if i % 4096 == 0 {
            cancelled(cancel)?;
        }
        points.insert(p.id, p.xyz);
    }
    let scene = Scene {
        model,
        views,
        dataset,
        erp,
        rig: rig_frames,
        validity: validity_root,
        points,
        cancel,
    };
    let (mut output, faces) = scene.first_pass()?;
    scene.complete(&faces, &mut output)?;
    cancelled(cancel)?;
    Ok(output)
}
