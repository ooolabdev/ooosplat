//! View-at-a-time, front-to-back Gaussian rasterizer. All records pass
//! through the same checked Brush layout as the geometry and export paths.
//! Only visible 2D ellipses, never the full SH payload, are kept for sorting.
use super::cameras::View;
use crate::{
    error::Result,
    reconstruction::geometry::{cancelled, invalid},
};
use image::RgbImage;
use ooo_splat_inference::geometry_core::{
    checked_layout, dot, mat_vec, mul, norm, quaternion_matrix, read_float, sub, transpose,
    PlyLayout, V3,
};
use sha2::{Digest, Sha256};
use std::{io::Read, path::Path};
use tokio_util::sync::CancellationToken;

const MIN_ALPHA: f32 = 1. / 255.;
const MIN_TRANSMITTANCE: f32 = 0.0001;
const PIXEL_VARIANCE: f64 = 0.3;

pub(super) struct Render {
    pub image: RgbImage,
    pub projected: usize,
    pub covered: usize,
}

struct Fields {
    position: [usize; 3],
    rotation: [usize; 4],
    scales: [usize; 3],
    opacity: usize,
    dc: [usize; 3],
    rest: Vec<usize>,
}

impl Fields {
    fn new(layout: &PlyLayout) -> Self {
        let offset = |name: &str| layout.offsets[name];
        Self {
            position: ["x", "y", "z"].map(offset),
            rotation: ["rot_0", "rot_1", "rot_2", "rot_3"].map(offset),
            scales: ["scale_0", "scale_1", "scale_2"].map(offset),
            opacity: layout.offsets["opacity"],
            dc: ["f_dc_0", "f_dc_1", "f_dc_2"].map(offset),
            rest: (0..layout.rest_count)
                .map(|i| layout.offsets[&format!("f_rest_{i}")])
                .collect(),
        }
    }

    fn rgb(&self, row: &[u8], direction: V3) -> [f32; 3] {
        let n = self.rest.len() / 3;
        let basis = if n == 0 {
            [0.; 15]
        } else {
            sh_basis(mul(direction, 1. / norm(direction)))
        };
        // PLY f_rest is channel-major, even when the properties are shuffled.
        std::array::from_fn(|channel| {
            let mut value = 0.5 + 0.28209479177387814 * read_float(row, self.dc[channel]);
            for (offset, weight) in self.rest[channel * n..(channel + 1) * n].iter().zip(&basis) {
                value += read_float(row, *offset) * weight;
            }
            value.max(0.) as f32
        })
    }
}

// Real 3DGS spherical harmonics, degrees 1..=3, with the camera-to-mean
// direction in world coordinates. Rotation of a splat affects its axes only.
fn sh_basis([x, y, z]: V3) -> [f64; 15] {
    let (xx, yy, zz) = (x * x, y * y, z * z);
    [
        -0.4886025119029199 * y,
        0.4886025119029199 * z,
        -0.4886025119029199 * x,
        1.0925484305920792 * x * y,
        -1.0925484305920792 * y * z,
        0.31539156525252005 * (2. * zz - xx - yy),
        -1.0925484305920792 * x * z,
        0.5462742152960396 * (xx - yy),
        -0.5900435899266435 * y * (3. * xx - yy),
        2.890611442640554 * x * y * z,
        -0.4570457994644658 * y * (4. * zz - xx - yy),
        0.3731763325901154 * z * (2. * zz - 3. * xx - 3. * yy),
        -0.4570457994644658 * x * (4. * zz - xx - yy),
        1.445305721320277 * z * (xx - yy),
        -0.5900435899266435 * x * (xx - 3. * yy),
    ]
}

struct Ellipse {
    depth: f64,
    index: u64,
    center: [f32; 2],
    // Factor the conic by scanline: dy² / yy + (dx - slope*dy)² / conditional.
    // This also bounds the work for thin diagonal splats to their true ellipse.
    yy: f32,
    slope: f32,
    conditional: f32,
    opacity: f32,
    color: [f32; 3],
}

fn project(view: &View, fields: &Fields, row: &[u8], index: u64) -> Result<Option<Ellipse>> {
    let read = |offset| read_float(row, offset);
    let opacity = (1. / (1. + (-read(fields.opacity)).exp())) as f32;
    if opacity < MIN_ALPHA {
        return Ok(None);
    }
    let position = fields.position.map(read);
    let p = view.pose.camera_point(position);
    let Some(([u, v], [jx, jy])) = view.project(p) else {
        return Ok(None);
    };
    // A = R(normalized wxyz) diag(exp(log_scale)). The 2D covariance is
    // (JA)(JA)^T plus the pixel footprint. J already includes camera rotation.
    // Decode the axes only after near-plane rejection. Like the shared
    // Gaussian::from_row, with the property offsets hoisted out of the loop.
    let axes = transpose(quaternion_matrix(fields.rotation.map(read))?);
    let scale = fields.scales.map(|offset| read(offset).exp());
    let transformed = |j| {
        let v = mat_vec(axes, j);
        std::array::from_fn(|i| v[i] * scale[i])
    };
    let dx = transformed(jx);
    let dy = transformed(jy);
    let xx = dot(dx, dx) + PIXEL_VARIANCE;
    let yy = dot(dy, dy) + PIXEL_VARIANCE;
    let cutoff = 2. * f64::from(opacity / MIN_ALPHA).ln();
    let rx = (cutoff * xx).sqrt();
    let ry = (cutoff * yy).sqrt();
    let camera = view.pose.camera;
    if u + rx < 0.5
        || u - rx > f64::from(camera.width) - 0.5
        || v + ry < 0.5
        || v - ry > f64::from(camera.height) - 0.5
    {
        return Ok(None);
    }
    let slope = dot(dx, dy) / yy;
    // Equivalent to xx - xy² / yy, without catastrophic cancellation for
    // very elongated Gaussians.
    let residual = sub(dx, mul(dy, slope));
    let conditional = dot(residual, residual) + PIXEL_VARIANCE * (1. + slope * slope);
    let color = fields.rgb(row, sub(position, view.pose.center));
    let center = [u as f32, v as f32];
    let (yy, slope, conditional) = (yy as f32, slope as f32, conditional as f32);
    if center
        .iter()
        .chain(&color)
        .chain(&[yy, slope, conditional, opacity])
        .any(|v| !v.is_finite())
    {
        return Err(invalid("Non-finite projected Gaussian"));
    }
    Ok(Some(Ellipse {
        depth: p[2],
        index,
        center,
        yy,
        slope,
        conditional,
        opacity,
        color,
    }))
}

pub(super) fn render(
    candidate: &Path,
    expected: &str,
    view: &View,
    cancel: &CancellationToken,
) -> Result<Option<Render>> {
    cancelled(cancel)?;
    let (mut reader, layout) = checked_layout(candidate)?;
    let fields = Fields::new(&layout);
    let mut splats = Vec::new();
    let mut digest = Sha256::new();
    digest.update(&layout.header);
    let mut buffer = vec![0; (1024 * 1024 / layout.stride).max(1) * layout.stride];
    let mut index = 0;
    while index < layout.count {
        cancelled(cancel)?;
        let rows = (layout.count - index).min((buffer.len() / layout.stride) as u64) as usize;
        let chunk = &mut buffer[..rows * layout.stride];
        reader.read_exact(chunk)?;
        digest.update(&*chunk);
        for row in chunk.chunks_exact(layout.stride) {
            if index.is_multiple_of(1024) {
                cancelled(cancel)?;
            }
            if let Some(splat) = project(view, &fields, row, index)? {
                if splats.len() == splats.capacity() {
                    // Keep large allocations close to the visible count.
                    // A doubling reallocation can be hundreds of MB here.
                    let remaining = (layout.count - splats.len() as u64) as usize;
                    let grow = (splats.len() / 4).max(16_384).min(remaining);
                    splats
                        .try_reserve_exact(grow)
                        .map_err(|_| invalid("Insufficient memory for review rendering"))?;
                }
                splats.push(splat);
            }
            index += 1;
        }
    }
    // Reopening a pathname after validation is not an identity guarantee.
    // Verify the exact header and payload used for this particular view.
    if reader.read(&mut [0; 1])? != 0 || format!("{:x}", digest.finalize()) != expected {
        return Err(invalid(super::BAD_PLY));
    }
    cancelled(cancel)?;
    if splats.is_empty() {
        return Ok(None);
    }
    splats.sort_unstable_by(|a, b| a.depth.total_cmp(&b.depth).then(a.index.cmp(&b.index)));
    let camera = view.pose.camera;
    rasterize(camera.width, camera.height, &splats, cancel)
}

// COLMAP's upper left pixel is centered at (0.5, 0.5).
fn span(center: f32, radius: f32, limit: usize) -> std::ops::Range<usize> {
    let start = (center - radius - 0.5).ceil().clamp(0., limit as f32) as usize;
    let end = ((center + radius - 0.5).floor() + 1.).clamp(0., limit as f32) as usize;
    start..end
}

fn rasterize(
    width: u32,
    height: u32,
    splats: &[Ellipse],
    cancel: &CancellationToken,
) -> Result<Option<Render>> {
    cancelled(cancel)?;
    let w = width as usize;
    let h = height as usize;
    let mut pixels = vec![[0_f32, 0., 0., 1.]; w * h];
    let mut pending = vec![w; h];
    for (i, s) in splats.iter().enumerate() {
        if i.is_multiple_of(512) {
            cancelled(cancel)?;
        }
        let [u, v] = s.center;
        let cutoff = 2. * (s.opacity / MIN_ALPHA).ln();
        for y in span(v, (cutoff * s.yy).sqrt(), h) {
            if y.is_multiple_of(64) {
                cancelled(cancel)?;
            }
            if pending[y] == 0 {
                continue;
            }
            let dy = y as f32 + 0.5 - v;
            let qy = dy * dy / s.yy;
            if qy > cutoff {
                continue;
            }
            let mid = u + dy * s.slope;
            let radius = ((cutoff - qy) * s.conditional).sqrt();
            for x in span(mid, radius, w) {
                let pixel = &mut pixels[y * w + x];
                if pixel[3] < MIN_TRANSMITTANCE {
                    continue;
                }
                let dx = x as f32 + 0.5 - mid;
                let alpha = (s.opacity * (-0.5 * (qy + dx * dx / s.conditional)).exp()).min(0.99);
                if alpha < MIN_ALPHA {
                    continue;
                }
                let weight = pixel[3] * alpha;
                for (component, color) in pixel[..3].iter_mut().zip(s.color) {
                    *component += weight * color;
                }
                pixel[3] *= 1. - alpha;
                if pixel[3] < MIN_TRANSMITTANCE {
                    pending[y] -= 1;
                }
            }
        }
    }
    let mut covered = 0;
    let mut image = RgbImage::new(width, height);
    for (target, [r, g, b, t]) in image.pixels_mut().zip(pixels) {
        covered += usize::from(t < 1.);
        target.0 = [r, g, b].map(|c| (255. * c.clamp(0., 1.)).round() as u8);
    }
    cancelled(cancel)?;
    Ok((covered > 0).then_some(Render {
        image,
        projected: splats.len(),
        covered,
    }))
}
