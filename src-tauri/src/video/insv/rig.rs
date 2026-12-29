//! Per-eye virtual cameras. A rig ray originates at that eye's measured
//! centre. No translation, seam shift, exposure gain, or other-eye sample
//! belongs in a reconstruction view. The caller writes the centre into the
//! poses. Only the separate AI prompt canvases fill unseen context.
use super::{
    calibration::Eye, check_cancel, motion::Rotation, InsvError, Result, RigImage, RigView,
    Stitcher,
};
use image::{GrayImage, RgbImage};
use insta360_stitch::math::{apply, mul, normalize, transpose, Mat3, Vec3, IDENTITY};
use std::f64::consts::{PI, TAU};
use tokio_util::sync::CancellationToken;

const REAR: Mat3 = [[-1., 0., 0.], [0., 1., 0.], [0., 0., -1.]];
const HALF_FOV: f64 = 100. * PI / 180.;

impl RigView {
    /// Columns are the view's right, down and forward axes in the rig.
    pub(crate) fn to_rig(self, lens: usize) -> Result<Mat3> {
        let mount = match lens {
            0 => IDENTITY,
            1 => REAR,
            _ => return Err(InsvError::Invalid),
        };
        let face = match self {
            Self::Spherical | Self::Fisheye | Self::Pinhole(0) => IDENTITY,
            Self::Pinhole(1) => [[1., 0., 0.], [0., 0., -1.], [0., 1., 0.]],
            Self::Pinhole(2) => [[1., 0., 0.], [0., 0., 1.], [0., -1., 0.]],
            Self::Pinhole(3) => [[0., 0., -1.], [0., 1., 0.], [1., 0., 0.]],
            Self::Pinhole(4) => [[0., 0., 1.], [0., 1., 0.], [-1., 0., 0.]],
            Self::Pinhole(_) => return Err(InsvError::Invalid),
        };
        Ok(mul(&mount, &face))
    }

    /// fx, fy, cx, cy at half-pixel centres. EQUIRECTANGULAR takes only
    /// width and height (first two components). Fisheye has four zero K's.
    pub(crate) fn intrinsics(self, side: u32) -> Result<[f64; 4]> {
        if !(16..=8192).contains(&side) {
            return Err(InsvError::Invalid);
        }
        let h = f64::from(side);
        let f = match self {
            Self::Spherical => return Ok([2. * h, h, h, h * 0.5]),
            Self::Fisheye => h / (2. * HALF_FOV),
            Self::Pinhole(0..=4) => h * 0.5,
            Self::Pinhole(_) => return Err(InsvError::Invalid),
        };
        Ok([f, f, h * 0.5, h * 0.5])
    }

    fn ray(self, x: usize, y: usize, [fx, fy, cx, cy]: [f64; 4]) -> Option<Vec3> {
        let x = (x as f64 + 0.5 - cx) / fx;
        let y = (y as f64 + 0.5 - cy) / fy;
        Some(match self {
            Self::Spherical => {
                let (s, c) = (x * TAU).sin_cos();
                let (down, radius) = (y * PI).sin_cos();
                [s * radius, down, c * radius]
            }
            Self::Fisheye => {
                let theta = x.hypot(y);
                if theta > HALF_FOV {
                    return None;
                }
                let (s, c) = theta.sin_cos();
                let scale = if theta == 0. { 1. } else { s / theta };
                [scale * x, scale * y, c]
            }
            Self::Pinhole(_) => normalize(&[x, y, 1.]),
        })
    }
}

type Uv = [f64; 2];

fn delta(a: Uv, b: Uv) -> Uv {
    [a[0] - b[0], a[1] - b[1]]
}

fn cross(a: Uv, b: Uv) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

// The factory polynomial can turn back inside the square near the rim.
// Walk outwards from the optical axis. Beyond a fold, a second positive
// Jacobian does not make that part of the lens usable again.
const SECTORS: usize = 256;
pub(super) struct Field {
    edge_z: [f64; SECTORS],
    min_z: f64,
    max_z: f64,
    winding: f64,
    rear: bool,
}

impl Field {
    fn build(eye: &Eye, lens: usize, cancel: &CancellationToken) -> Result<Self> {
        let mount = RigView::Spherical.to_rig(lens)?;
        let project = |local: Vec3| eye.project(apply(&mount, &local));
        let axis = project([0., 0., 1.]).ok_or(InsvError::Invalid)?;
        let right = project(normalize(&[0.01, 0., 1.])).ok_or(InsvError::Invalid)?;
        let down = project(normalize(&[0., 0.01, 1.])).ok_or(InsvError::Invalid)?;
        let area = cross(delta(right, axis), delta(down, axis));
        if !area.is_finite() || area.abs() < 1e-12 {
            return Err(InsvError::Invalid);
        }
        let winding = area.signum(); // front sensor metadata may specify mirroring
        let angles: [_; SECTORS] =
            std::array::from_fn(|i| (TAU * i as f64 / SECTORS as f64).sin_cos());
        let mut last = [axis; SECTORS];
        let mut edge_z = [1.; SECTORS];
        let mut stopped = [false; SECTORS];
        // 100° calibrated radius plus the maximum mount deviation admitted
        // by Rig::checked. Eye::project still enforces the actual cone/crop.
        for step in 1..=224 {
            check_cancel(cancel)?;
            let (r, z) = (f64::from(step) * PI / 360.).sin_cos();
            let ring = angles.map(|(s, c)| project([r * c, r * s, z]));
            for i in 0..SECTORS {
                if stopped[i] {
                    continue;
                }
                let Some(p) = ring[i] else {
                    stopped[i] = true;
                    continue;
                };
                let radial = delta(p, last[i]);
                let outward = delta(p, axis);
                let next = ring[(i + 1) % SECTORS].unwrap_or(p);
                let previous = ring[(i + SECTORS - 1) % SECTORS].unwrap_or(p);
                if radial[0] * outward[0] + radial[1] * outward[1] <= 0.
                    || winding * cross(radial, delta(next, previous)) <= 1e-13
                {
                    stopped[i] = true;
                    continue;
                }
                last[i] = p;
                edge_z[i] = z;
            }
        }
        Ok(Self {
            min_z: edge_z.iter().copied().fold(1., f64::min),
            max_z: edge_z.iter().copied().fold(-1., f64::max),
            edge_z,
            winding,
            rear: lens == 1,
        })
    }

    fn accepts(&self, [x, y, z]: Vec3) -> bool {
        let (x, z) = if self.rear { (-x, -z) } else { (x, z) };
        let z = z + 1e-12;
        // Only the rim depends on azimuth. These bounds come from the same
        // measured first-fold limits as the sector test below.
        if z >= self.max_z {
            return true;
        }
        if z < self.min_z {
            return false;
        }
        let pos = y.atan2(x).rem_euclid(TAU) * (SECTORS as f64 / TAU);
        let i = pos as usize % SECTORS;
        let j = (i + 1) % SECTORS;
        z >= self.edge_z[i].max(self.edge_z[j])
    }
}

#[derive(Clone, Copy)]
struct Node {
    pixel: [f32; 2],
    // Interpolate a direction, never longitudes on opposite sides of the cut.
    erp: [f32; 3],
}

impl Node {
    fn lerp<const ERP: bool>(self, other: Self, t: f32) -> Self {
        let mix = |a, b| a + (b - a) * t;
        Self {
            pixel: [
                mix(self.pixel[0], other.pixel[0]),
                mix(self.pixel[1], other.pixel[1]),
            ],
            erp: if ERP {
                std::array::from_fn(|i| mix(self.erp[i], other.erp[i]))
            } else {
                [0.; 3]
            },
        }
    }
}

struct Projection<'a> {
    lens: usize,
    view: RigView,
    intrinsics: [f64; 4],
    to_rig: Mat3,
    inverse: Mat3,
    rotation: &'a Rotation,
    eye: &'a Eye,
    field: &'a Field,
    last: f64,
}

impl Projection<'_> {
    fn node<const ERP: bool>(&self, x: usize, y: usize) -> Option<Node> {
        let local = self.view.ray(x, y, self.intrinsics)?;
        let body = apply(&self.to_rig, &local);
        if !self.field.accepts(body) {
            return None;
        }
        let erp = apply(&self.inverse, &body);
        // Only the relative rotation from the rig's exposure centre to this
        // sensor row affects RGB. A common attitude cancels exactly as in
        // Frame::project, but there is no stabilization of the rig poses.
        let [_, row] = self.eye.project(body)?;
        let at_readout = normalize(&apply(&self.rotation.at(self.lens, row), &erp));
        if !self.field.accepts(at_readout) {
            return None;
        }
        let uv = self.eye.project(at_readout)?;
        Some(Node {
            pixel: uv.map(|v| (v * self.last) as f32),
            erp: if ERP { erp.map(|v| v as f32) } else { [0.; 3] },
        })
    }

    fn oriented(&self, [a, b, c, d]: [Node; 4]) -> bool {
        let uv = |n: Node| [f64::from(n.pixel[0]), f64::from(n.pixel[1])];
        let (a, b, c, d) = (uv(a), uv(b), uv(c), uv(d));
        let top = delta(b, a);
        let bottom = delta(d, c);
        let left = delta(c, a);
        let right = delta(d, b);
        let winding = self.field.winding;
        winding * cross(top, left) > 0.
            && winding * cross(top, right) > 0.
            && winding * cross(bottom, left) > 0.
            && winding * cross(bottom, right) > 0.
    }

    fn render<const ERP: bool>(
        &self,
        width: usize,
        height: usize,
        mut write: impl FnMut(usize, Node),
        cancel: &CancellationToken,
    ) -> Result<()> {
        // Two rows of calibrated nodes, independent of the number of frames
        // or cameras. Never interpolate across a clipped lens or a fold.
        let step = (height / 480).clamp(1, 8);
        let cols = (width - 1).div_ceil(step) + 1;
        let row = |nodes: &mut [Option<Node>], y| {
            for (i, node) in nodes.iter_mut().enumerate() {
                *node = self.node::<ERP>((i * step).min(width - 1), y);
            }
        };
        let mut top = vec![None; cols];
        let mut bottom = vec![None; cols];
        row(&mut top, 0);
        for y in (0..height - 1).step_by(step) {
            check_cancel(cancel)?;
            let bottom_y = (y + step).min(height - 1);
            row(&mut bottom, bottom_y);
            let end_y = if bottom_y == height - 1 {
                height
            } else {
                bottom_y
            };
            for j in 0..cols - 1 {
                let x = j * step;
                let right_x = (x + step).min(width - 1);
                let end_x = if right_x == width - 1 { width } else { right_x };
                match [top[j], top[j + 1], bottom[j], bottom[j + 1]] {
                    [None, None, None, None] => {}
                    [Some(a), Some(b), Some(c), Some(d)] => {
                        if !self.oriented([a, b, c, d]) {
                            continue;
                        }
                        // An interior unit cell emits its top-left node only.
                        // Keep the original arithmetic for t=1 on the final
                        // row/column, and for signed zeros at ERP poles.
                        if step == 1
                            && end_x == right_x
                            && end_y == bottom_y
                            && (!ERP || !a.erp.contains(&0.))
                        {
                            write(y * width + x, a);
                            continue;
                        }
                        for py in y..end_y {
                            let t = (py - y) as f32 / (bottom_y - y) as f32;
                            let l = a.lerp::<ERP>(c, t);
                            let r = b.lerp::<ERP>(d, t);
                            for px in x..end_x {
                                let s = (px - x) as f32 / (right_x - x) as f32;
                                write(py * width + px, l.lerp::<ERP>(r, s));
                            }
                        }
                    }
                    _ => {
                        for py in y..end_y {
                            for px in x..end_x {
                                if let Some(node) = self.node::<ERP>(px, py) {
                                    write(py * width + px, node);
                                }
                            }
                        }
                    }
                }
            }
            std::mem::swap(&mut top, &mut bottom);
        }
        check_cancel(cancel)
    }
}

fn sample_rgb(src: &RgbImage, [x, y]: [f32; 2]) -> [u8; 3] {
    let width = src.width() as usize;
    let (l, t) = (x as usize, y as usize);
    let (r, b) = ((l + 1).min(width - 1), (t + 1).min(width - 1));
    let data = src.as_raw();
    let (u, v) = (x.fract(), y.fract());
    let (tl, tr) = ((t * width + l) * 3, (t * width + r) * 3);
    let (bl, br) = ((b * width + l) * 3, (b * width + r) * 3);
    let channel = |k: usize| {
        let top = f32::from(data[tl + k]) * (1. - u) + f32::from(data[tr + k]) * u;
        let bottom = f32::from(data[bl + k]) * (1. - u) + f32::from(data[br + k]) * u;
        (top * (1. - v) + bottom * v + 0.5) as u8
    };
    [channel(0), channel(1), channel(2)]
}

pub(crate) struct Taps {
    indices: [usize; 4],
    weights: [f64; 4],
}

impl Taps {
    fn new(plane: &GrayImage, direction: [f32; 3]) -> Self {
        let [x, y, z] = direction.map(f64::from);
        let (w, h) = (plane.width() as usize, plane.height() as usize);
        let u = (x.atan2(z) / TAU + 0.5) * w as f64 - 0.5;
        let v = ((y.atan2(x.hypot(z)) / PI + 0.5) * h as f64 - 0.5).clamp(0., (h - 1) as f64);
        let a = (u.floor() as i64).rem_euclid(w as i64) as usize;
        let b = (a + 1) % w;
        let c = v as usize * w;
        let d = (c + w).min((h - 1) * w);
        let (s, t) = (u - u.floor(), v.fract());
        Self {
            indices: [c + a, c + b, d + a, d + b],
            weights: [(1. - s) * (1. - t), s * (1. - t), (1. - s) * t, s * t],
        }
    }

    pub(crate) fn contributing_pixels(&self) -> impl Iterator<Item = usize> + '_ {
        self.indices
            .iter()
            .zip(self.weights)
            .filter_map(|(&i, weight)| (weight > 0.).then_some(i))
    }

    pub(crate) fn alpha(&self, plane: &GrayImage) -> u8 {
        let data = plane.as_raw();
        self.indices
            .iter()
            .zip(self.weights)
            .map(|(&i, w)| f64::from(data[i]) * w)
            .sum::<f64>()
            .round() as u8
    }

    pub(crate) fn keep(&self, plane: &GrayImage) -> u8 {
        // A potentially ignored person must not reappear through a small
        // positive interpolation weight. Keep soft background alpha separate.
        self.contributing_pixels()
            .map(|i| plane.as_raw()[i])
            .min()
            .unwrap_or(0)
    }
}

impl Stitcher {
    #[cfg(test)]
    pub(crate) fn review_test_recording(root: &std::path::Path) -> [std::path::PathBuf; 2] {
        super::tests::split_fixture(root)
    }

    /// Rotation from a stabilized ERP bearing to the common rig exposure.
    pub(crate) fn erp_to_rig(&self, frame: usize) -> Result<Mat3> {
        if frame >= self.frame_count {
            return Err(InsvError::Mismatch);
        }
        Ok(Rotation::new(self.timeline.as_ref(), frame).centre)
    }

    fn field(&self, lens: usize, cancel: &CancellationToken) -> Result<&Field> {
        let cell = &self.fields[lens];
        if cell.get().is_none() {
            let field = Field::build(&self.rig.eyes[lens], lens, cancel)?;
            // A concurrent projection may already have set the same field.
            let _ = cell.set(Box::new(field));
        }
        cell.get().map(Box::as_ref).ok_or(InsvError::Invalid)
    }

    /// AI prompts only. Both images use the stabilized ERP bearings of the
    /// editor. In the overlap each retains its own eye's unblended sample.
    /// Borrowed context is never a valid pixel for the receiving rig camera.
    pub(crate) fn prompt_views(
        &self,
        frame: usize,
        lenses: [&RgbImage; 2],
        side: u32,
        cancel: &CancellationToken,
    ) -> Result<[RgbImage; 2]> {
        let frame = self.frame(frame, lenses, cancel)?;
        if side > self.side {
            return Err(InsvError::Mismatch);
        }
        let view = RigView::Spherical;
        let intrinsics = view.intrinsics(side)?;
        let (width, height) = (2 * side, side);
        let mut images = std::array::from_fn(|_| RgbImage::new(width, height));
        let [front, back] = &mut images;
        let front: &mut [u8] = front.as_mut();
        let back: &mut [u8] = back.as_mut();
        let mut front_visible = vec![false; width as usize * height as usize];
        for (lens, raw) in lenses.into_iter().enumerate() {
            let projection = Projection {
                lens,
                view,
                intrinsics,
                // Both canvas centres look forward in the same stabilized
                // frame, regardless of the physical mount or stream order.
                to_rig: frame.rotation.centre,
                inverse: transpose(&frame.rotation.centre),
                rotation: &frame.rotation,
                eye: &self.rig.eyes[lens],
                field: self.field(lens, cancel)?,
                last: f64::from(self.side - 1),
            };
            projection.render::<false>(
                width as usize,
                height as usize,
                |i, node| {
                    let color = sample_rgb(raw, node.pixel);
                    // Seed both from the front, then replace every visible
                    // rear pixel in its own image and only holes in front.
                    // A valid black pixel is never considered a hole.
                    back[3 * i..3 * i + 3].copy_from_slice(&color);
                    if lens == 0 || !front_visible[i] {
                        front[3 * i..3 * i + 3].copy_from_slice(&color);
                    }
                    if lens == 0 {
                        front_visible[i] = true;
                    }
                },
                cancel,
            )?;
        }
        Ok(images)
    }

    /// Visit exactly the visible samples used by rig_view, without a second
    /// RGB decode. A review brush can only reach taps of the selected eye.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn visit_rig_mask(
        &self,
        frame: usize,
        lens: usize,
        view: RigView,
        side: u32,
        plane: &GrayImage,
        cancel: &CancellationToken,
        mut visit: impl FnMut(usize, &Taps),
    ) -> Result<()> {
        check_cancel(cancel)?;
        let to_rig = view.to_rig(lens)?;
        let intrinsics = view.intrinsics(side)?;
        if frame >= self.frame_count
            || self.rig.centers.is_none()
            || plane.dimensions() != (2 * self.side, self.side)
        {
            return Err(InsvError::Mismatch);
        }
        let rotation = Rotation::new(self.timeline.as_ref(), frame);
        let projection = Projection {
            lens,
            view,
            intrinsics,
            to_rig,
            inverse: transpose(&rotation.centre),
            rotation: &rotation,
            eye: &self.rig.eyes[lens],
            field: self.field(lens, cancel)?,
            last: f64::from(self.side - 1),
        };
        let width = if view == RigView::Spherical {
            2 * side
        } else {
            side
        };
        projection.render::<true>(
            width as usize,
            side as usize,
            |i, node| visit(i, &Taps::new(plane, node.erp)),
            cancel,
        )
    }

    /// raw is this calibrated eye's decoded square, in Clip::tracks order.
    /// Input masks are on the stabilized ERP canvas. Output masks share the
    /// virtual camera's orientation, with zero beyond the valid optical field.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn rig_view(
        &self,
        frame: usize,
        lens: usize,
        raw: &RgbImage,
        view: RigView,
        side: u32,
        valid: Option<&GrayImage>,
        foreground: Option<&GrayImage>,
        cancel: &CancellationToken,
    ) -> Result<RigImage> {
        check_cancel(cancel)?;
        let to_rig = view.to_rig(lens)?;
        let intrinsics = view.intrinsics(side)?;
        let plane = valid.or(foreground);
        if frame >= self.frame_count
            || raw.dimensions() != (self.side, self.side)
            || plane
                .is_some_and(|p| p.height() == 0 || p.height().checked_mul(2) != Some(p.width()))
            || valid
                .zip(foreground)
                .is_some_and(|(a, b)| a.dimensions() != b.dimensions())
        {
            return Err(InsvError::Mismatch);
        }
        if self.rig.centers.is_none() {
            return Err(InsvError::Unsupported);
        }
        let rotation = Rotation::new(self.timeline.as_ref(), frame);
        let projection = Projection {
            lens,
            view,
            intrinsics,
            to_rig,
            inverse: transpose(&rotation.centre),
            rotation: &rotation,
            eye: &self.rig.eyes[lens],
            field: self.field(lens, cancel)?,
            last: f64::from(self.side - 1),
        };
        let width = if view == RigView::Spherical {
            side * 2
        } else {
            side
        };
        let mut output = RigImage {
            rgb: RgbImage::new(width, side),
            mask: GrayImage::new(width, side),
            foreground: foreground.map(|_| GrayImage::new(width, side)),
        };
        let rgb: &mut [u8] = output.rgb.as_mut();
        let mask: &mut [u8] = output.mask.as_mut();
        let mut write = |i: usize, node: Node| {
            rgb[3 * i..3 * i + 3].copy_from_slice(&sample_rgb(raw, node.pixel));
        };
        let (w, h) = (width as usize, side as usize);
        if let Some(plane) = plane {
            let mut keep: Option<&mut [u8]> = output.foreground.as_deref_mut();
            projection.render::<true>(
                w,
                h,
                |i, node| {
                    write(i, node);
                    let taps = Taps::new(plane, node.erp);
                    mask[i] = valid.map_or(255, |v| taps.alpha(v));
                    if let (Some(input), Some(out)) = (foreground, keep.as_mut()) {
                        out[i] = taps.keep(input);
                    }
                },
                cancel,
            )?;
        } else {
            projection.render::<false>(
                w,
                h,
                |i, node| {
                    write(i, node);
                    mask[i] = 255;
                },
                cancel,
            )?;
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::insv;

    #[test]
    fn review_taps_match_spherical_fisheye_and_pinhole_output_in_both_eyes() {
        let tmp = tempfile::tempdir().unwrap();
        let [a, b] = Stitcher::review_test_recording(tmp.path());
        let s = insv::open(&a, Some(&b))
            .unwrap()
            .prepare(4, 30., 64)
            .unwrap();
        let cancel = CancellationToken::new();
        let raw = RgbImage::from_pixel(64, 64, image::Rgb([42; 3]));
        let bg = GrayImage::from_fn(128, 64, |x, y| image::Luma([((x + 13 * y) % 256) as u8]));
        let fg = GrayImage::from_fn(128, 64, |x, y| {
            image::Luma([if (3 * x + y) % 7 == 0 { 0 } else { 255 }])
        });
        for eye in 0..2 {
            for view in [
                RigView::Spherical,
                RigView::Fisheye,
                RigView::Pinhole(0),
                RigView::Pinhole(4),
            ] {
                let projected = s
                    .rig_view(3, eye, &raw, view, 64, Some(&bg), Some(&fg), &cancel)
                    .unwrap();
                let size = projected.mask.dimensions();
                let mut alpha = GrayImage::new(size.0, size.1);
                let mut keep = GrayImage::new(size.0, size.1);
                s.visit_rig_mask(3, eye, view, 64, &bg, &cancel, |i, taps| {
                    alpha.as_mut()[i] = taps.alpha(&bg);
                    keep.as_mut()[i] = taps.keep(&fg);
                    assert_eq!(
                        taps.contributing_pixels().map(|p| fg.as_raw()[p]).min(),
                        Some(taps.keep(&fg))
                    );
                })
                .unwrap();
                assert_eq!(projected.mask, alpha);
                assert_eq!(projected.foreground.unwrap(), keep);
            }
        }
        cancel.cancel();
        assert!(s
            .visit_rig_mask(3, 0, RigView::Spherical, 64, &bg, &cancel, |_, _| panic!())
            .is_err());
    }

    #[test]
    fn prompt_context_stays_black_where_both_fields_are_clipped() {
        let tmp = tempfile::tempdir().unwrap();
        let [a, b] = insv::tests::split_fixture(tmp.path());
        let s = insv::open(&a, Some(&b))
            .unwrap()
            .prepare(1, 30., 32)
            .unwrap();
        let cancel = CancellationToken::new();
        // Simulate first-fold cutoffs on both sides of the seam. Nonblack
        // inputs make a clamped sample or a fallback outside the field visible.
        for lens in 0..2 {
            let mut field = Field::build(&s.rig.eyes[lens], lens, &cancel).unwrap();
            field.edge_z.fill(0.2);
            field.min_z = 0.2;
            field.max_z = 0.2;
            assert!(s.fields[lens].set(Box::new(field)).is_ok());
        }
        let front = RgbImage::from_pixel(32, 32, image::Rgb([211, 0, 0]));
        let back = RgbImage::from_pixel(32, 32, image::Rgb([0, 217, 0]));
        for prompt in s.prompt_views(0, [&front, &back], 32, &cancel).unwrap() {
            assert_eq!(prompt.get_pixel(32, 16).0, [211, 0, 0]);
            assert_eq!(prompt.get_pixel(0, 16).0, [0, 217, 0]);
            assert_eq!(prompt.get_pixel(16, 16).0, [0; 3]);
            assert_eq!(prompt.get_pixel(48, 16).0, [0; 3]);
        }
    }
}
