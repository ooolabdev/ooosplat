//! Two bounded pinhole views recover silhouettes stretched across the ERP
//! poles. Project pixel centers both ways and wrap only the source longitude.
use super::{connected, grid, Bounds, EDGE};
use image::{GrayImage, Rgb, RgbImage};
use std::f32::consts::{FRAC_PI_4, PI, TAU};

const SIDE: u32 = 800;
const CENTER: f32 = (SIDE - 1) as f32 * 0.5;
const FOCAL: f32 = SIDE as f32 / (2. * 1.28); // ~104 degrees, with margin around the cap

#[derive(Clone, Copy)]
pub(super) enum Pole {
    North,
    South,
}

impl Pole {
    fn sign(self) -> f32 {
        match self {
            Self::North => 1.,
            Self::South => -1.,
        }
    }

    fn row(self, offset: u32, height: u32) -> u32 {
        match self {
            Self::North => offset,
            Self::South => height - 1 - offset,
        }
    }

    pub(super) fn project(self, image: &RgbImage) -> RgbImage {
        let (w, h) = image.dimensions();
        RgbImage::from_fn(SIDE, SIDE, |x, y| {
            let dx = x as f32 - CENTER;
            let dz = (y as f32 - CENTER) * self.sign();
            let u = (dx.atan2(dz) / TAU + 0.5) * w as f32 - 0.5;
            let angle = dx.hypot(dz).atan2(FOCAL);
            let v = (angle / PI * h as f32 - 0.5).clamp(0., (h - 1) as f32);
            let left = (u.floor() as i32).rem_euclid(w as i32) as u32;
            let right = (left + 1) % w;
            let top = self.row(v as u32, h);
            let bottom = self.row((v as u32 + 1).min(h - 1), h);
            let (fx, fy) = (u - u.floor(), v.fract());
            Rgb(std::array::from_fn(|c| {
                let sample = |row| {
                    f32::from(image.get_pixel(left, row)[c]) * (1. - fx)
                        + f32::from(image.get_pixel(right, row)[c]) * fx
                };
                (sample(top) * (1. - fy) + sample(bottom) * fy).round() as u8
            }))
        })
    }

    pub(super) fn supplement(self, extra: &GrayImage, mask: &mut GrayImage) {
        let (w, h) = mask.dimensions();
        let columns: Vec<_> = (0..w)
            .map(|x| (((x as f32 + 0.5) / w as f32 - 0.5) * TAU).sin_cos())
            .collect();
        for offset in 0..h {
            let angle = (offset as f32 + 0.5) * PI / h as f32;
            if angle > FRAC_PI_4 {
                break;
            }
            let radius = angle.tan() * FOCAL;
            let row = self.row(offset, h) as usize * w as usize;
            let dest = &mut mask.as_mut()[row..row + w as usize];
            for (pixel, &(sin, cos)) in dest.iter_mut().zip(&columns) {
                if *pixel != 0 {
                    continue;
                }
                // Inside this cap the four taps are strictly inside the lens.
                let x = CENTER + radius * sin;
                let y = CENTER + radius * cos * self.sign();
                let (l, t) = (x as u32, y as u32);
                let sample = |r| {
                    f32::from(extra.get_pixel(l, r)[0]) * (1. - x.fract())
                        + f32::from(extra.get_pixel(l + 1, r)[0]) * x.fract()
                };
                if sample(t) * (1. - y.fract()) + sample(t + 1) * y.fract() >= 0.75 * 255. {
                    *pixel = 255;
                }
            }
        }
    }

    // At the nadir gravity projects towards the optical axis. Only trust
    // the vertical foot-contact test where that direction is unambiguous.
    pub(super) fn feet_down(self, [l, _, r, b]: Bounds) -> bool {
        matches!(self, Self::South) && 0.5 - b > 1.5 * ((l + r) * 0.5 - 0.5).abs()
    }
}

pub(super) fn interior([l, t, r, b]: Bounds) -> bool {
    let x = (l + r) * 0.5 - 0.5;
    let y = (t + b) * 0.5 - 0.5;
    x.hypot(y) < 0.34 && r - l >= 0.02 && b - t >= 0.02 && (r - l) * (b - t) < 0.60
}

pub(super) fn silhouette(logits: &[f32], person: Bounds, quality: f32) -> Option<Vec<f32>> {
    if quality < 0.65 {
        return None;
    }
    let bounds @ [l, t, r, b] = grid(person);
    let part = connected(logits, bounds, |x, y| {
        y == (t + b) / 2 && (l + (r - l) / 4..r - (r - l) / 4).contains(&x)
    })?;
    let area = part.iter().filter(|&&v| v > 0.).count();
    let total = logits.iter().filter(|&&v| v > 0.).count();
    let rect = (r - l) * (b - t);
    // A box alone, a detached speck, or a prediction mostly outside the
    // person is insufficient. Never fill holes behind an occluder.
    (area >= EDGE / 8 && area * 8 >= rect && area * 20 < rect * 19 && area * 4 >= total * 3)
        .then_some(part)
}
