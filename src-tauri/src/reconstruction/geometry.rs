//! Geometry supervision in COLMAP world units. The three loss switches are
//! independent; depth calibration is evidence, never an extra regression loss.
use crate::{
    error::{Result, SplatError},
    reconstruction::direct_input::Model,
};
#[cfg(test)]
use image::{ImageBuffer, Luma};
use ooo_splat_inference::{geometry_core as core, Pinhole};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};
use tokio_util::sync::CancellationToken;
pub(crate) mod erp;
mod panorama;
pub(crate) use panorama::calibrate_panorama;

pub use core::{calibration_valid, mat_vec, mul, transpose, Calibration, Depth, View};
impl From<core::Error> for SplatError {
    fn from(error: core::Error) -> Self {
        match error {
            core::Error::Io(error) => Self::Io(error),
            core::Error::Invalid(message) => Self::Process(message),
            core::Error::Cancelled => Self::Cancelled,
        }
    }
}
pub const ALGORITHM_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GeometryConfig {
    pub version: u32,
    pub orientation: bool,
    pub orientation_weight: f64,
    pub free_space: bool,
    pub free_space_weight: f64,
    pub depth_distortion: bool,
    pub depth_distortion_weight: f64,
    pub post_cull: bool,
    pub minimum_votes: u32,
}

impl Default for GeometryConfig {
    fn default() -> Self {
        Self {
            version: 1,
            orientation: true,
            orientation_weight: 0.05,
            free_space: true,
            free_space_weight: 0.02,
            depth_distortion: true,
            depth_distortion_weight: 0.01,
            post_cull: true,
            minimum_votes: 2,
        }
    }
}

impl GeometryConfig {
    pub fn validate(self) -> std::result::Result<(), String> {
        if self.version != 1
            || self.minimum_votes < 2
            || [
                self.orientation_weight,
                self.free_space_weight,
                self.depth_distortion_weight,
            ]
            .into_iter()
            .any(|w| !w.is_finite() || w < 0.0 || w > f32::MAX as f64)
        {
            return Err("Invalid saved geometry configuration".into());
        }
        Ok(())
    }
    pub fn effective(mut self) -> Self {
        self.orientation &= self.orientation_weight > 0.0;
        self.free_space &= self.free_space_weight > 0.0;
        self.depth_distortion &= self.depth_distortion_weight > 0.0;
        self
    }
    pub fn training_enabled(self) -> bool {
        self.orientation || self.free_space || self.depth_distortion
    }
    pub fn needs_depth(self) -> bool {
        self.orientation || self.free_space || self.post_cull
    }
    pub fn needs_calibration(self) -> bool {
        self.free_space || self.post_cull
    }
    pub fn disabled(mut self) -> Self {
        self.orientation = false;
        self.free_space = false;
        self.depth_distortion = false;
        self.post_cull = false;
        self
    }
    /// Alpha is an input property, not an estimate of scene occupancy.
    /// Normal assistance remains available without depth-based suppression.
    pub fn normals_only(mut self) -> Self {
        self.free_space = false;
        self.depth_distortion = false;
        self.post_cull = false;
        self.effective()
    }
    pub fn cli_args(self) -> Vec<std::ffi::OsString> {
        let c = self.effective();
        let mut args = vec![
            "--geometry-supervision".into(),
            if c.training_enabled() { "on" } else { "off" }.into(),
        ];
        if c.training_enabled() {
            for (key, value) in [
                ("--geometry-orientation", c.orientation.to_string()),
                ("--geometry-free-space", c.free_space.to_string()),
                (
                    "--geometry-depth-distortion",
                    c.depth_distortion.to_string(),
                ),
                (
                    "--geometry-orientation-weight",
                    c.orientation_weight.to_string(),
                ),
                (
                    "--geometry-free-space-weight",
                    c.free_space_weight.to_string(),
                ),
                (
                    "--geometry-depth-distortion-weight",
                    c.depth_distortion_weight.to_string(),
                ),
            ] {
                args.push(key.into());
                args.push(value.into());
            }
        }
        args
    }
}

pub fn cancelled(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(SplatError::Cancelled)
    } else {
        Ok(())
    }
}
pub fn invalid(message: &str) -> SplatError {
    SplatError::Process(message.into())
}
pub fn image_error(error: image::ImageError) -> SplatError {
    match error {
        image::ImageError::IoError(error) => SplatError::Io(error),
        other => invalid(&other.to_string()),
    }
}
pub fn quaternion_matrix(q: [f64; 4]) -> Result<core::M3> {
    Ok(core::quaternion_matrix(q)?)
}

pub fn views(model: &Model) -> Result<Vec<View>> {
    let mut result = Vec::new();
    let mut names = std::collections::HashSet::new();
    for image in &model.images {
        let c = model
            .cameras
            .iter()
            .find(|c| c.id == image.pose.camera_id)
            .ok_or_else(|| invalid("Missing geometry camera"))?;
        let [fx, fy, cx, cy] = match (c.model_id, c.params.as_slice()) {
            (0, [f, cx, cy]) => [*f, *f, *cx, *cy],
            (1, [fx, fy, cx, cy]) => [*fx, *fy, *cx, *cy],
            _ => return Err(invalid("Geometry requires undistorted pinhole cameras")),
        };
        let camera = Pinhole {
            width: u32::try_from(c.width).map_err(|_| invalid("Invalid camera width"))?,
            height: u32::try_from(c.height).map_err(|_| invalid("Invalid camera height"))?,
            fx,
            fy,
            cx,
            cy,
        };
        if !camera.valid() {
            return Err(invalid("Invalid geometry camera"));
        }
        let name = ooo_splat_inference::relative_name(&image.pose.name)
            .map_err(|_| invalid("Invalid geometry view name"))?;
        if !names.insert(name.with_extension("png")) {
            return Err(invalid("Geometry output name collision"));
        }
        let rotation = quaternion_matrix(image.pose.qvec)?;
        let center = mul(mat_vec(transpose(rotation), image.pose.tvec), -1.0);
        result.push(View {
            name: image.pose.name.clone(),
            camera,
            rotation,
            center,
        });
    }
    Ok(result)
}

pub fn read_depth(path: &Path) -> Result<Depth> {
    Ok(core::read_depth(path)?)
}

fn median(mut data: Vec<f64>) -> f64 {
    data.sort_unstable_by(f64::total_cmp);
    let n = data.len();
    (data[(n - 1) / 2] + data[n / 2]) * 0.5
}

fn confidence(points: usize, coverage: f64, error: f64) -> f64 {
    (points as f64 / 80.0).min(1.0) * coverage * ((0.12 - error) / 0.10).clamp(0.0, 1.0)
}

/// Spatial cross-validation follows OOOBrush/scripts/geometry/calibrate.py.
pub fn fit(depth: &Depth, camera: Pinhole, observations: &[(f64, f64, f64)]) -> Calibration {
    let mut folds = [Vec::new(), Vec::new()];
    let mut tiles = 0u16;
    for &(x, y, z) in observations {
        if !(x >= 0.0
            && x < camera.width as f64
            && y >= 0.0
            && y < camera.height as f64
            && z > 0.0
            && z.is_finite())
        {
            continue;
        }
        let raw = depth.get_pixel(
            (x * depth.width() as f64 / camera.width as f64) as u32,
            (y * depth.height() as f64 / camera.height as f64) as u32,
        )[0];
        if raw == 0 || raw == u16::MAX {
            continue;
        }
        let ratio = z * 65535.0 / raw as f64;
        if !ratio.is_finite() {
            continue;
        }
        let tile =
            (x * 4.0 / camera.width as f64) as u32 + 4 * (y * 4.0 / camera.height as f64) as u32;
        tiles |= 1 << tile;
        let fold = ((x as usize / 64) + (y as usize / 64)) % 2;
        folds[fold].push(ratio);
    }
    let points = folds[0].len() + folds[1].len();
    let coverage = tiles.count_ones() as f64 / 16.0;
    if folds.iter().any(|v| v.len() < 8) {
        return Calibration {
            erp_parent: None,
            scale: 1.0,
            confidence: 0.0,
            points,
            coverage,
            check_error: None,
        };
    }
    let med = [median(folds[0].clone()), median(folds[1].clone())];
    let errors = folds
        .iter()
        .enumerate()
        .flat_map(|(i, v)| v.iter().map(move |r| (med[1 - i] / r - 1.0).abs()))
        .collect();
    let error = median(errors);
    let scale = median(folds.into_iter().flatten().collect());
    Calibration {
        erp_parent: None,
        scale,
        confidence: confidence(points, coverage, error),
        points,
        coverage,
        check_error: Some(error),
    }
}

pub(crate) fn calibrate(
    model: &Model,
    views: &[View],
    dataset: &Path,
    erp: Option<&erp::FaceAnchors>,
    cancel: &CancellationToken,
) -> Result<BTreeMap<String, Calibration>> {
    let points = model
        .points
        .iter()
        .map(|p| (p.id, p.xyz))
        .collect::<HashMap<_, _>>();
    let mut result = BTreeMap::new();
    for (image, view) in model.images.iter().zip(views) {
        cancelled(cancel)?;
        let depth = read_depth(&dataset.join("depths").join(view.depth_name()))?;
        let parent = erp.and_then(|anchors| anchors.for_view(&view.name));
        let observations = if let Some((_, points)) = parent {
            points
                .iter()
                .filter_map(|xyz| {
                    let [x, y, z] = view.camera_point(*xyz);
                    if !z.is_finite() || z <= 0.0 {
                        return None;
                    }
                    Some((
                        view.camera.fx * x / z + view.camera.cx,
                        view.camera.fy * y / z + view.camera.cy,
                        z,
                    ))
                })
                .collect()
        } else {
            image
                .observations
                .iter()
                .filter_map(|o| Some((o.x, o.y, view.camera_point(*points.get(&o.point?)?)[2])))
                .collect::<Vec<_>>()
        };
        let mut calibration = fit(&depth, view.camera, &observations);
        calibration.erp_parent = parent.map(|(id, _)| id);
        result.insert(view.key(), calibration);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn combinations_only_require_their_own_data() {
        for i in 0..8 {
            let c = GeometryConfig {
                orientation: i & 1 != 0,
                free_space: i & 2 != 0,
                depth_distortion: i & 4 != 0,
                post_cull: false,
                ..Default::default()
            };
            assert_eq!(c.needs_depth(), i & 3 != 0);
            assert_eq!(c.needs_calibration(), i & 2 != 0);
            assert_eq!(c.training_enabled(), i != 0);
            assert_eq!(c.cli_args()[1], if i == 0 { "off" } else { "on" });
            let post = GeometryConfig {
                post_cull: true,
                ..c
            };
            assert!(post.needs_depth());
            assert!(post.needs_calibration());
            assert_eq!(post.cli_args(), c.cli_args());
        }
    }
    #[test]
    fn alpha_restriction_retains_only_normal_assistance_and_skips_calibration() {
        let config = GeometryConfig::default();
        let restricted = config.normals_only();
        assert!(restricted.orientation);
        assert_eq!(restricted.orientation_weight, config.orientation_weight);
        assert!(restricted.training_enabled());
        assert!(restricted.needs_depth()); // Internal normal validity maps.
        assert!(!restricted.needs_calibration());
        assert!(!restricted.free_space);
        assert!(!restricted.depth_distortion);
        assert!(!restricted.post_cull);
        assert_eq!(restricted.normals_only(), restricted);
        let disabled = restricted.disabled();
        assert!(!disabled.needs_depth());
        assert_eq!(
            disabled.cli_args(),
            vec![
                std::ffi::OsString::from("--geometry-supervision"),
                "off".into()
            ]
        );
    }
    #[test]
    fn calibration_rejects_single_spatial_fold_and_saturation() {
        let depth = ImageBuffer::from_pixel(128, 128, Luma([32768u16]));
        let camera = Pinhole {
            width: 128,
            height: 128,
            fx: 100.,
            fy: 100.,
            cx: 64.,
            cy: 64.,
        };
        let points = (0..80)
            .map(|i| {
                (
                    ((i % 10) * 12) as f64 + 1.0,
                    ((i / 10) * 16) as f64 + 1.0,
                    2.0,
                )
            })
            .collect::<Vec<_>>();
        let result = fit(&depth, camera, &points);
        assert!((result.scale - 2.0 * 65535. / 32768.).abs() < 1e-9);
        assert!(result.confidence > 0.4);
        assert_eq!(fit(&depth, camera, &points[..8]).confidence, 0.0);
    }
}
