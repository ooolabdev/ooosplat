//! MoGe-2 model-specific preprocessing, affine point-map recovery and encoding.
use crate::*;
use image::{imageops::FilterType, ImageBuffer, Luma, RgbImage};
use ort::{session::Session, value::Tensor};

pub struct Maps {
    pub depth: ImageBuffer<Luma<u16>, Vec<u16>>,
    pub normal: Option<RgbImage>,
}

pub struct Moge2 {
    pub(super) session: Session,
}

impl Moge2 {
    pub fn new(runtime: &super::Runtime, graph: &Path) -> Result<Self> {
        Ok(Self {
            session: runtime.session(graph)?,
        })
    }

    pub fn predict(
        &mut self,
        source: &Path,
        camera: Pinhole,
        normals: bool,
        trace: &super::NativeTrace,
    ) -> Result<Maps> {
        let image = image::ImageReader::open(source)?
            .with_guessed_format()?
            .decode()?;
        if (image.width(), image.height()) != (camera.width, camera.height) {
            return Err(error("Inference image/camera size mismatch"));
        }
        trace.call(NativeStage::Prediction, || {
            self.predict_image(image, camera, normals)
        })
    }

    fn predict_image(
        &mut self,
        image: image::DynamicImage,
        camera: Pinhole,
        normals: bool,
    ) -> Result<Maps> {
        let scale = (MOGE2_MAX_EDGE as f64 / camera.width.max(camera.height) as f64).min(1.0);
        let w = (camera.width as f64 * scale).round().max(1.0) as u32;
        let h = (camera.height as f64 * scale).round().max(1.0) as u32;
        let rgba = image::imageops::resize(&image.to_rgba8(), w, h, FilterType::Triangle);
        let n = (w as usize) * (h as usize);
        let mut rgb = vec![0.0f32; n * 3];
        for (i, p) in rgba.pixels().enumerate() {
            for c in 0..3 {
                rgb[c * n + i] = p[c] as f32 / 255.0;
            }
        }
        let image = Tensor::from_array(([1usize, 3, h as usize, w as usize], rgb))?;
        let tokens = Tensor::from_array(((), vec![MOGE2_TOKENS]))?;
        let outputs = self
            .session
            .run(ort::inputs!["image" => image, "num_tokens" => tokens])?;
        let (ps, points) = outputs
            .get("points")
            .ok_or_else(|| error("Missing MoGe points"))?
            .try_extract_tensor::<f32>()?;
        let (ms, mask) = outputs
            .get("mask")
            .ok_or_else(|| error("Missing MoGe mask"))?
            .try_extract_tensor::<f32>()?;
        if ps.as_ref() != [1, i64::from(h), i64::from(w), 3]
            || ms.as_ref() != [1, i64::from(h), i64::from(w)]
        {
            return Err(error("Unexpected MoGe output dimensions"));
        }
        let normal = if normals {
            let (shape, values) = outputs
                .get("normal")
                .ok_or_else(|| error("Missing MoGe normals"))?
                .try_extract_tensor::<f32>()?;
            if shape.as_ref() != [1, i64::from(h), i64::from(w), 3] {
                return Err(error("Unexpected MoGe normal dimensions"));
            }
            Some(values)
        } else {
            None
        };
        let valid = mask
            .iter()
            .zip(rgba.pixels())
            .enumerate()
            .map(|(i, (&mask, p))| {
                mask.is_finite()
                    && mask > 0.5
                    && p[3] != 0
                    && points[i * 3..i * 3 + 3].iter().all(|v| v.is_finite())
            })
            .collect::<Vec<_>>();
        let sx = w as f64 / camera.width as f64;
        let sy = h as f64 / camera.height as f64;
        let camera = Pinhole {
            width: w,
            height: h,
            fx: camera.fx * sx,
            fy: camera.fy * sy,
            cx: camera.cx * sx,
            cy: camera.cy * sy,
        };
        encode_maps(camera, points, &valid, normal)
    }
}

/// Fit the unknown translation of the affine point map with fixed intrinsics.
/// The objective is pixel reprojection, not an independent focal calibration.
/// Depth remains relative; subsequent SfM calibration determines world scale.
fn recover_shift(camera: Pinhole, points: &[f32], valid: &[bool]) -> Option<f64> {
    let w = camera.width as usize;
    let h = camera.height as usize;
    let mut samples = Vec::new();
    let mut a = 0.0;
    let mut b = 0.0;
    let mut min_z = f64::INFINITY;
    for y in (0..h).step_by(h.div_ceil(64).max(1)) {
        for x in (0..w).step_by(w.div_ceil(64).max(1)) {
            let i = y * w + x;
            if !valid[i] {
                continue;
            }
            let p = &points[i * 3..i * 3 + 3];
            let z = f64::from(p[2]);
            let u = (x as f64 + 0.5 - camera.cx) / camera.fx;
            let v = (y as f64 + 0.5 - camera.cy) / camera.fy;
            let (px, py) = (f64::from(p[0]), f64::from(p[1]));
            a += u * u + v * v;
            b += u * (px - u * z) + v * (py - v * z);
            min_z = min_z.min(z);
            samples.push((px, py, z, u, v));
        }
    }
    if samples.len() < 2 || a <= f64::EPSILON {
        return None;
    }
    let bound = -min_z + 1e-6;
    let mut shift = (b / a).max(bound);
    let evaluate = |s: f64| -> (f64, f64, f64) {
        samples
            .iter()
            .fold((0.0, 0.0, 0.0), |(cost, grad, hess), &(px, py, z, u, v)| {
                let inv = 1.0 / (z + s);
                let (rx, ry) = (px * inv - u, py * inv - v);
                let (jx, jy) = (-px * inv * inv, -py * inv * inv);
                (
                    cost + rx * rx + ry * ry,
                    grad + rx * jx + ry * jy,
                    hess + jx * jx + jy * jy,
                )
            })
    };
    for _ in 0..64 {
        let (cost, grad, hess) = evaluate(shift);
        if !cost.is_finite() || !grad.is_finite() || hess <= f64::EPSILON {
            break;
        }
        let mut step = -grad / hess;
        let mut accepted = false;
        for _ in 0..24 {
            let trial = (shift + step).max(bound);
            if evaluate(trial).0 < cost {
                shift = trial;
                accepted = true;
                break;
            }
            step *= 0.5;
        }
        if !accepted || step.abs() < 1e-9 * (shift.abs() + 1.0) {
            break;
        }
    }
    shift.is_finite().then_some(shift)
}

fn percentile_999(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable_by(f64::total_cmp);
    let at = (values.len() - 1) as f64 * 0.999;
    let lo = at.floor() as usize;
    let hi = at.ceil() as usize;
    Some(values[lo] + (values[hi] - values[lo]) * (at - lo as f64))
}

fn encode_maps(
    camera: Pinhole,
    points: &[f32],
    valid: &[bool],
    normals: Option<&[f32]>,
) -> Result<Maps> {
    let n = camera.width as usize * camera.height as usize;
    if points.len() != n * 3 || valid.len() != n || normals.is_some_and(|nrm| nrm.len() != n * 3) {
        return Err(error("Invalid MoGe map payload"));
    }
    let shift = recover_shift(camera, points, valid);
    let depth = |i: usize| {
        shift
            .map(|s| f64::from(points[i * 3 + 2]) + s)
            .filter(|d| valid[i] && d.is_finite() && *d > 0.0)
    };
    let mut positive = (0..n).filter_map(depth).collect::<Vec<_>>();
    let range = percentile_999(&mut positive).unwrap_or(1.0);
    let depths = (0..n)
        .map(|i| {
            depth(i).map_or(0, |d| {
                (d / range * 65535.0).round().clamp(1.0, 65535.0) as u16
            })
        })
        .collect::<Vec<_>>();
    let normal = if let Some(normals) = normals {
        let mut rgb = vec![0u8; n * 3];
        for i in 0..n {
            if depths[i] == 0 {
                continue;
            }
            let [x, y, z] = [normals[i * 3], normals[i * 3 + 1], normals[i * 3 + 2]];
            let length = (x * x + y * y + z * z).sqrt();
            if !length.is_finite() || length <= 0.0 {
                continue;
            }
            for (c, v) in [x, y, z].into_iter().enumerate() {
                rgb[i * 3 + c] = ((v / length + 1.0) * 127.5).round().clamp(0.0, 255.0) as u8;
            }
        }
        Some(
            RgbImage::from_raw(camera.width, camera.height, rgb)
                .ok_or_else(|| error("Invalid RGB normal size"))?,
        )
    } else {
        None
    };
    Ok(Maps {
        depth: ImageBuffer::from_raw(camera.width, camera.height, depths)
            .ok_or_else(|| error("Invalid depth map size"))?,
        normal,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn affine_depth_shift_is_recovered_in_camera_coordinates() {
        let camera = Pinhole {
            width: 8,
            height: 8,
            fx: 8.0,
            fy: 9.0,
            cx: 4.0,
            cy: 4.0,
        };
        let mut points = vec![];
        for y in 0..8 {
            for x in 0..8 {
                let z = 2.0 + x as f64 / 8.0;
                points.extend([
                    ((x as f64 + 0.5 - camera.cx) / camera.fx * z) as f32,
                    ((y as f64 + 0.5 - camera.cy) / camera.fy * z) as f32,
                    (z - 1.5) as f32,
                ]);
            }
        }
        let valid = vec![true; 64];
        assert!((recover_shift(camera, &points, &valid).unwrap() - 1.5).abs() < 1e-6);
        let maps = encode_maps(camera, &points, &valid, None).unwrap();
        assert!(maps.depth.get_pixel(0, 0)[0] > 0);
        assert_eq!(maps.depth.get_pixel(7, 0)[0], 65535);
    }
}
