//! Pose-only COLMAP reader. panorama::read_poses rejects subdirectories
//! (including the rig's erp/front/0/...), while direct_input::read_model
//! retains every observation and point. A review only needs the pose headers.
use crate::{
    error::Result,
    reconstruction::{
        colmap_model::{read_cameras, ColmapCamera},
        geometry::{cancelled, invalid},
    },
    video::panorama::PosedImage,
};
use ooo_splat_inference::{
    geometry_core::{mat_vec, mul, quaternion_matrix, transpose, V3},
    Pinhole,
};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
};
use tokio_util::sync::CancellationToken;

const BAD_CAMERA: &str = "Invalid training camera or registered image pose";
const MAX_VIEWS: u64 = 1_000_000;

pub(super) struct View {
    pub id: u32,
    pub camera_id: u32,
    pub model: String,
    pub original: (u32, u32),
    pub pose: ooo_splat_inference::geometry_core::View,
    // k1, k2, p1, p2, k3, k4, k5, k6 in FULL_OPENCV order.
    distortion: [f64; 8],
}

impl View {
    pub(super) fn new(image: PosedImage, c: &ColmapCamera) -> Result<Self> {
        let p = &c.params;
        let (fx, fy, cx, cy, extra) = match (c.model_id, p.as_slice()) {
            (0 | 2 | 3, [f, cx, cy, rest @ ..]) => (*f, *f, *cx, *cy, rest),
            (1 | 4 | 6, [fx, fy, cx, cy, rest @ ..]) => (*fx, *fy, *cx, *cy, rest),
            _ => return Err(invalid("Unsupported Brush review camera model")),
        };
        let mut distortion = [0.; 8];
        if !matches!(
            (c.model_id, extra.len()),
            (0 | 1, 0) | (2, 1) | (3, 2) | (4, 4) | (6, 8)
        ) {
            return Err(invalid(BAD_CAMERA));
        }
        distortion[..extra.len()].copy_from_slice(extra);
        let width = u32::try_from(c.width).map_err(|_| invalid(BAD_CAMERA))?;
        let height = u32::try_from(c.height).map_err(|_| invalid(BAD_CAMERA))?;
        let scale = (f64::from(super::MAX_EDGE) / f64::from(width.max(height))).min(1.);
        let scaled = |size| (f64::from(size) * scale).round().max(1.) as u32;
        let (w, h) = (scaled(width), scaled(height));
        let (sx, sy) = (
            f64::from(w) / f64::from(width),
            f64::from(h) / f64::from(height),
        );
        let camera = Pinhole {
            width: w,
            height: h,
            fx: fx * sx,
            fy: fy * sy,
            cx: cx * sx,
            cy: cy * sy,
        };
        if !camera.valid()
            || image.id == 0
            || image.camera_id != c.id
            || (image.qvec.iter().map(|v| v * v).sum::<f64>() - 1.).abs() > 1e-5
            || image.name.contains(['\\', ':', '\0', '\r', '\n'])
            || image
                .name
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
        {
            return Err(invalid(BAD_CAMERA));
        }
        // COLMAP stores wxyz and world-to-camera t. Brush training PLY xyz
        // shares this world, with +Z forward and +Y down in camera space.
        let rotation = quaternion_matrix(image.qvec)?;
        let center = mul(mat_vec(transpose(rotation), image.tvec), -1.);
        if center.iter().chain(p).any(|v| !v.is_finite()) {
            return Err(invalid(BAD_CAMERA));
        }
        Ok(Self {
            id: image.id,
            camera_id: c.id,
            model: c.model.clone(),
            original: (width, height),
            pose: ooo_splat_inference::geometry_core::View {
                name: image.name,
                rotation,
                center,
                camera,
            },
            distortion,
        })
    }

    /// Return pixel coordinates and both rows of d(pixel)/d(world).
    /// Use the same Brown-Conrady mapping as input_dataset::project. Applying
    /// distortion only to the mean would rotate and stretch edge splats wrong.
    pub(super) fn project(&self, [x, y, z]: V3) -> Option<([f64; 2], [V3; 2])> {
        if z <= 1e-6 || !z.is_finite() {
            return None;
        }
        let (x, y) = (x / z, y / z);
        let [k1, k2, p1, p2, k3, k4, k5, k6] = self.distortion;
        let r = x * x + y * y;
        let denominator = 1. + r * (k4 + r * (k5 + r * k6));
        let k = (1. + r * (k1 + r * (k2 + r * k3))) / denominator;
        let dk = (k1 + r * (2. * k2 + 3. * r * k3) - k * (k4 + r * (2. * k5 + 3. * r * k6)))
            / denominator;
        let xy = 2. * (x * y * dk + p1 * x + p2 * y);
        let xx = k + 2. * x * x * dk + 2. * p1 * y + 6. * p2 * x;
        let yy = k + 2. * y * y * dk + 6. * p1 * y + 2. * p2 * x;
        let c = self.pose.camera;
        let u = c.fx * (x * k + 2. * p1 * x * y + p2 * (r + 2. * x * x)) + c.cx;
        let v = c.fy * (y * k + 2. * p2 * x * y + p1 * (r + 2. * y * y)) + c.cy;
        // Discard the folded, non-physical branch beyond a lens singularity.
        if !u.is_finite()
            || !v.is_finite()
            || denominator <= 0.
            || k <= 0.
            || xx <= 0.
            || xx * yy <= xy * xy
        {
            return None;
        }
        // Limit the depth derivatives outside an expanded frustum, as in
        // 3DGS. A mean far off the image near z=0 must not paint the whole
        // screen. Leave its actual projected center untouched for clipping.
        let limit = |value: f64, pixels: u32, principal: f64, focal: f64| {
            let extent = f64::from(pixels);
            value.clamp(
                (-0.15 * extent - principal) / focal,
                (1.15 * extent - principal) / focal,
            )
        };
        let x = limit(x, c.width, c.cx, c.fx);
        let y = limit(y, c.height, c.cy, c.fy);
        let rt = transpose(self.pose.rotation);
        let row = |a: f64, b: f64, f: f64| mul(mat_vec(rt, [a, b, -a * x - b * y]), f / z);
        Some(([u, v], [row(xx, xy, c.fx), row(xy, yy, c.fy)]))
    }
}

pub(super) fn read(model: &Path, poses: &Path, cancel: &CancellationToken) -> Result<Vec<View>> {
    let cameras = read_cameras(model)?
        .into_iter()
        .map(|c| (c.id, c))
        .collect::<HashMap<_, _>>();
    let file = File::open(poses)?;
    let length = file.metadata()?.len();
    let mut r = BufReader::new(file);
    let mut views = Vec::new();
    let mut ids = HashSet::new();
    let mut accept = |pose: PosedImage| -> Result<()> {
        let c = cameras
            .get(&pose.camera_id)
            .ok_or_else(|| invalid(BAD_CAMERA))?;
        if !ids.insert(pose.id) || views.len() as u64 >= MAX_VIEWS {
            return Err(invalid(BAD_CAMERA));
        }
        views.push(View::new(pose, c)?);
        Ok(())
    };
    if poses.extension().is_some_and(|s| s == "bin") {
        let count = u64::from_le_bytes(bytes(&mut r)?);
        if count > MAX_VIEWS || count > length / 73 {
            return Err(invalid(BAD_CAMERA));
        }
        for _ in 0..count {
            cancelled(cancel)?;
            let id = u32::from_le_bytes(bytes(&mut r)?);
            let mut qvec = [0.; 4];
            let mut tvec = [0.; 3];
            for v in qvec.iter_mut().chain(&mut tvec) {
                *v = f64::from_le_bytes(bytes(&mut r)?);
            }
            let camera_id = u32::from_le_bytes(bytes(&mut r)?);
            let mut name = Vec::new();
            r.by_ref().take(32 * 1024 + 1).read_until(0, &mut name)?;
            if name.pop() != Some(0) {
                return Err(invalid(BAD_CAMERA));
            }
            let name = String::from_utf8(name).map_err(|_| invalid(BAD_CAMERA))?;
            let observations = u64::from_le_bytes(bytes(&mut r)?);
            let start = r.stream_position()?;
            let end = observations
                .checked_mul(24)
                .and_then(|n| start.checked_add(n))
                .filter(|&n| n <= length)
                .ok_or_else(|| invalid(BAD_CAMERA))?;
            r.seek(SeekFrom::Start(end))?;
            accept(PosedImage {
                id,
                camera_id,
                name,
                qvec,
                tvec,
            })?;
        }
        if r.stream_position()? != length {
            return Err(invalid(BAD_CAMERA));
        }
    } else {
        loop {
            cancelled(cancel)?;
            let mut line = String::new();
            let n = r.by_ref().take(65537).read_line(&mut line)?;
            if n == 0 {
                break;
            }
            if n > 65536 {
                return Err(invalid(BAD_CAMERA));
            }
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut fields = line.split_whitespace();
            let mut next = || fields.next().ok_or_else(|| invalid(BAD_CAMERA));
            let id = next()?.parse().map_err(|_| invalid(BAD_CAMERA))?;
            let mut qvec = [0.; 4];
            let mut tvec = [0.; 3];
            for v in qvec.iter_mut().chain(&mut tvec) {
                *v = next()?.parse().map_err(|_| invalid(BAD_CAMERA))?;
            }
            let camera_id = next()?.parse().map_err(|_| invalid(BAD_CAMERA))?;
            let name = fields.collect::<Vec<_>>().join(" ");
            accept(PosedImage {
                id,
                camera_id,
                name,
                qvec,
                tvec,
            })?;
            // Observation lines can be much larger than the pose headers.
            if r.skip_until(b'\n')? == 0 {
                return Err(invalid(BAD_CAMERA));
            }
        }
    }
    views.sort_unstable_by(|a, b| a.pose.name.cmp(&b.pose.name));
    if views.windows(2).any(|p| p[0].pose.name == p[1].pose.name) {
        return Err(invalid(BAD_CAMERA));
    }
    Ok(views)
}

fn bytes<const N: usize>(r: &mut impl Read) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    r.read_exact(&mut bytes)?;
    Ok(bytes)
}
