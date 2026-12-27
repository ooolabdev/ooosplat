//! Full-range RGB throughout. Remap a small lattice per frame, then sample
//! the original lens planes once. No full-video buffers or hidden GPU context.
use super::{check_cancel, motion::Rotation, InsvError, Result, Rig, Stitcher};
use image::RgbImage;
use insta360_stitch::math::{apply, normalize, transpose, Mat3, Vec3};
use std::f64::consts::{PI, TAU};
use tokio_util::sync::CancellationToken;

#[cfg(feature = "insv-gpu")]
pub(super) mod gpu;
mod preview;

fn grid_step(size: usize) -> usize {
    (size / 480).clamp(2, 8)
}

pub(super) type Pixel = [f32; 3];
type Uv = [f32; 2];

pub(super) fn luminance(rgb: Pixel) -> f32 {
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

pub(super) struct Frame<'a> {
    pub rig: &'a Rig,
    pub size: usize,
    pub rotation: Rotation,
    lenses: [&'a RgbImage; 2],
    inverse: Mat3,
}

#[derive(Clone, Copy)]
struct Node {
    uv: [Option<Uv>; 2],
    seam: f32,
}

const SECTORS: usize = 128;

struct Seam {
    gain: [f32; 2],
    shifts: [f32; SECTORS],
    alignment: [Option<f64>; SECTORS],
}

impl Seam {
    fn new(frame: &Frame<'_>, cancel: &CancellationToken) -> Result<Self> {
        // Match luminance robustly in the overlap only. Neither a clipped
        // highlight nor a black lens rim should drive the correction.
        let mut ratios = Vec::new();
        let mut belt = [[[0.0; 2]; 7]; SECTORS];
        for (i, row) in belt.iter_mut().enumerate() {
            check_cancel(cancel)?;
            let (s, c) = (TAU * i as f64 / SECTORS as f64).sin_cos();
            for (j, pair) in row.iter_mut().enumerate() {
                let (z, r) = (j as f64 - 3.0).to_radians().sin_cos();
                for (l, pixel) in pair.iter_mut().enumerate() {
                    *pixel = frame.sample(l, [r * c, r * s, z]).map_or(0.0, luminance);
                }
                if pair.iter().all(|x| (16.0..235.0).contains(x)) {
                    ratios.push(pair[1] / pair[0]);
                }
            }
        }
        let gain = if ratios.len() >= SECTORS {
            let mid = ratios.len() / 2;
            let value = *ratios.select_nth_unstable_by(mid, f32::total_cmp).1;
            value.sqrt().clamp(0.90, 1.11)
        } else {
            1.0
        };
        // Prefer a short, low-contrast cut close to the nominal equator.
        // Circular smoothing keeps the two ends of the seam continuous.
        let raw = belt.map(|row| {
            let mut best = (f32::INFINITY, 0.0);
            for (i, pair) in row.iter().enumerate() {
                let shift = i as f32 - 3.0;
                let error = (pair[0] * gain - pair[1] / gain).abs() + 3.0 * shift.abs();
                if error < best.0 && pair.iter().all(|v| *v > 5.0) {
                    best = (error, shift.to_radians().sin());
                }
            }
            best.1
        });
        let shifts = std::array::from_fn(|i| {
            (0..5)
                .map(|k| raw[(i + SECTORS + k - 2) % SECTORS])
                .sum::<f32>()
                / 5.0
        });
        let mut alignment = [None; SECTORS];
        for (i, item) in alignment.iter_mut().enumerate() {
            check_cancel(cancel)?;
            *item = frame.local_shift(TAU * i as f64 / SECTORS as f64, f64::from(shifts[i]).asin());
        }
        Ok(Self {
            gain: [gain, 1.0 / gain],
            shifts,
            alignment,
        })
    }

    fn adjustment(&self, [x, y, z]: Vec3) -> (f32, f64) {
        if z.abs() > 0.2 {
            return (z as f32, 0.);
        }
        let pos = y.atan2(x).rem_euclid(TAU) * SECTORS as f64 / TAU;
        let i = pos as usize % SECTORS;
        let f = pos.fract() as f32;
        let j = (i + 1) % SECTORS;
        let distance = z as f32 - (1.0 - f) * self.shifts[i] - f * self.shifts[j];
        let shift = match (self.alignment[i], self.alignment[j]) {
            (Some(a), Some(b)) if (a - b).abs() < 0.003 => a + (b - a) * f64::from(f),
            (Some(a), None) => a * f64::from((1.0 - 2.0 * f).max(0.)),
            (None, Some(b)) => b * f64::from((2.0 * f - 1.0).max(0.)),
            _ => 0.,
        };
        (
            distance,
            shift * f64::from((1.0 - distance.abs() / 0.055).clamp(0., 1.)),
        )
    }
}

impl<'a> Frame<'a> {
    pub fn new(stitcher: &'a Stitcher, index: usize, lenses: [&'a RgbImage; 2]) -> Self {
        let rotation = Rotation::new(stitcher.timeline.as_ref(), index);
        Self {
            rig: &stitcher.rig,
            size: stitcher.side as usize,
            inverse: transpose(&rotation.centre),
            rotation,
            lenses,
        }
    }

    /// The first projection estimates the sensor row. Reproject for its
    /// readout time, using this lens's exposure, not its track's container PTS.
    fn project(&self, lens: usize, ray: Vec3) -> Option<Uv> {
        let eye = &self.rig.eyes[lens];
        let [_, y] = eye.project(ray)?;
        let row = self.rotation.at(lens, y);
        let direction = normalize(&apply(&row, &apply(&self.inverse, &ray)));
        Some(
            eye.project(direction)?
                .map(|v| (v * (self.size - 1) as f64) as f32),
        )
    }

    pub fn sample(&self, lens: usize, ray: Vec3) -> Option<Pixel> {
        self.project(lens, ray).map(|uv| self.rgb(lens, uv))
    }

    fn rgb(&self, lens: usize, [u, v]: Uv) -> Pixel {
        let data = self.lenses[lens].as_raw();
        let last = self.size - 1;
        let (x, y) = ((u as usize).min(last), (v as usize).min(last));
        let (x1, y1) = ((x + 1).min(last), (y + 1).min(last));
        let (dx, dy) = (u - x as f32, v - y as f32);
        std::array::from_fn(|k| {
            let pixel = |i, j| f32::from(data[(j * self.size + i) * 3 + k]);
            let line = |j| (1.0 - dx) * pixel(x, j) + dx * pixel(x1, j);
            (1.0 - dy) * line(y) + dy * line(y1)
        })
    }

    fn node(&self, x: usize, y: usize, seam: &Seam) -> Node {
        let (s, c) = (PI * ((x as f64 + 0.5) / self.size as f64 - 1.0)).sin_cos();
        let (down, h) = (PI * ((y as f64 + 0.5) / self.size as f64 - 0.5)).sin_cos();
        let d = apply(&self.rotation.centre, &[s * h, down, c * h]);
        self.project_node(d, seam)
    }

    fn project_node(&self, d: Vec3, seam: &Seam) -> Node {
        let (distance, shift) = seam.adjustment(d);
        let mut uv = std::array::from_fn(|l| self.project(l, d));
        if shift != 0.0 && uv.iter().all(Option::is_some) {
            let moved: [Option<Uv>; 2] = std::array::from_fn(|l| {
                let mut ray = d;
                ray[2] += if l == 0 { -shift } else { shift };
                let p = self.project(l, normalize(&ray))?;
                let old = uv[l]?;
                // Limit per-lens reprojection even for unusually steep maps.
                ((p[0] - old[0]).hypot(p[1] - old[1]) <= 2.).then_some(p)
            });
            if moved.iter().all(Option::is_some) {
                uv = moved;
            }
        }
        Node { uv, seam: distance }
    }

    fn blend(&self, node: Node, seam: &Seam) -> Result<[u8; 3]> {
        let z = node.seam;
        let correction = (1.0 - z.abs() / 0.30).clamp(0., 1.);
        let colour = |i: usize, uv| {
            let gain = 1.0 + correction * (seam.gain[i] - 1.0);
            self.rgb(i, uv).map(|v| v * gain)
        };
        let rgb = match node.uv {
            [Some(a), Some(b)] => {
                let (a, b) = (colour(0, a), colour(1, b));
                // A narrow cut on disagreement limits double edges from
                // parallax. Similar colours get a wider smooth transition.
                let contrast = (luminance(a) - luminance(b)).abs();
                let half = 0.010 + 0.042 / (1.0 + contrast / 16.0);
                let w = (0.5 + 0.5 * z / half).clamp(0., 1.);
                let w = w * w * (3.0 - 2.0 * w);
                std::array::from_fn(|k| a[k] * w + b[k] * (1. - w))
            }
            [Some(a), None] => colour(0, a),
            [None, Some(b)] => colour(1, b),
            _ => return Err(InsvError::Invalid),
        };
        Ok(rgb.map(|v| (v + 0.5) as u8))
    }

    pub fn render(&self, cancel: &CancellationToken) -> Result<RgbImage> {
        let seam = Seam::new(self, cancel)?;
        let width = 2 * self.size;
        let step = grid_step(self.size);
        let grid_width = width.div_ceil(step) + 1;
        let grid = |y| {
            (0..grid_width)
                .map(|i| self.node(i * step, y, &seam))
                .collect::<Vec<_>>()
        };
        let mut top = grid(0);
        let mut out = RgbImage::new(width as u32, self.size as u32);
        for y in (0..self.size).step_by(step) {
            check_cancel(cancel)?;
            let bottom = grid(y + step);
            for j in y..(y + step).min(self.size) {
                let row = &mut out.as_mut()[j * width * 3..(j + 1) * width * 3];
                let v = (j - y) as f32 / step as f32;
                for (i, cell) in row.chunks_mut(step * 3).enumerate() {
                    let left = top[i].interpolate(bottom[i], v);
                    let right = top[i + 1].interpolate(bottom[i + 1], v);
                    for (x, pixel) in cell.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                        let mut n = left.interpolate(right, x as f32 / step as f32);
                        if n.uv == [None, None] {
                            n = self.node(i * step + x, j, &seam);
                        }
                        *pixel = self.blend(n, &seam)?;
                    }
                }
            }
            top = bottom;
        }
        check_cancel(cancel)?;
        Ok(out)
    }
}

impl Node {
    fn interpolate(self, other: Self, t: f32) -> Self {
        let mix = |a, b| a + (b - a) * t;
        let uv = std::array::from_fn(|l| {
            let (a, b) = (self.uv[l]?, other.uv[l]?);
            Some([mix(a[0], b[0]), mix(a[1], b[1])])
        });
        Self {
            uv,
            seam: mix(self.seam, other.seam),
        }
    }
}
