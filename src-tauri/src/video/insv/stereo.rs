//! Sparse stereo in the *unblended* overlap. Rotate an epipolar plane about
//! the physical baseline. In each plane, rays are ordered by their signed
//! angle towards lens 0. A finite point must have theta_1 > theta_0.
use super::{
    check_cancel,
    render::{luminance, Frame},
    Result, StereoPoint,
};
use insta360_stitch::math::{apply, cross, dot, norm, normalize, transpose, Vec3};
use std::f64::consts::{PI, TAU};
use tokio_util::sync::CancellationToken;

const N: usize = 7;
const R: usize = N / 2;

struct Patch {
    values: [f32; N * N],
    strength: f32,
}

impl Patch {
    fn new(rows: &[f32], width: usize, x: usize) -> Option<Self> {
        let mut values = [0.0; N * N];
        for (dst, row) in values.chunks_mut(N).zip(rows.chunks_exact(width)) {
            dst.copy_from_slice(&row[x - R..=x + R]);
        }
        let mean = values.iter().sum::<f32>() / values.len() as f32;
        if !(12.0..=243.0).contains(&mean) {
            return None;
        }
        let mut power = 0.0;
        for v in &mut values {
            *v -= mean;
            power += *v * *v;
        }
        if power < (N * N * 36) as f32 {
            return None;
        }
        // Small eigenvalue of the gradient tensor rejects one-dimensional
        // edges even if they have a high normalized correlation.
        let (mut xx, mut xy, mut yy) = (0., 0., 0.);
        for r in 1..N - 1 {
            for c in 1..N - 1 {
                let i = r * N + c;
                let dx = values[i + 1] - values[i - 1];
                let dy = values[i + N] - values[i - N];
                xx += dx * dx;
                xy += dx * dy;
                yy += dy * dy;
            }
        }
        let strength = (xx + yy - (xx - yy).hypot(2.0 * xy)) * 0.5;
        if strength < 300.0 {
            return None;
        }
        let scale = power.sqrt().recip();
        Some(Self {
            values: values.map(|v| v * scale),
            strength,
        })
    }

    fn score(&self, other: &Self) -> f32 {
        self.values
            .iter()
            .zip(&other.values)
            .map(|(a, b)| a * b)
            .sum()
    }

    fn best(&self, strip: &[Option<Self>]) -> Option<(usize, f64)> {
        let score = |i: usize| strip[i].as_ref().map_or(-1.0, |p| self.score(p));
        let i = (0..strip.len())
            .map(|i| (i, score(i)))
            .max_by(|a, b| a.1.total_cmp(&b.1))?
            .0;
        let peak = score(i);
        if peak < 0.92
            || i == 0
            || i + 1 == strip.len()
            || (0..strip.len()).any(|j| j.abs_diff(i) > 2 && score(j) > peak - 0.07)
        {
            return None;
        }
        let (l, r) = (
            self.score(strip[i - 1].as_ref()?),
            self.score(strip[i + 1].as_ref()?),
        );
        let curvature = 2.0 * peak - l - r;
        if curvature < 0.035 {
            return None;
        }
        Some((i, f64::from(0.5 * (r - l) / curvature)))
    }
}

fn patches(strip: &[f32], width: usize) -> Vec<Option<Patch>> {
    (0..width)
        .map(|x| {
            if x < R || x + R >= width {
                None
            } else {
                Patch::new(strip, width, x)
            }
        })
        .collect()
}

fn reciprocal(a: &[Option<Patch>], b: &[Option<Patch>], x: usize) -> Option<f64> {
    let (y, sub) = a[x].as_ref()?.best(b)?;
    let (back, offset) = b[y].as_ref()?.best(a)?;
    (back == x && (offset + sub).abs() <= 0.35).then_some(y as f64 + sub - x as f64)
}

// Local registration for rendering only. Reject large parallax rather than
// clipping it to the limit. At least two textured patches must agree.
fn local_match(a: &[Option<Patch>], b: &[Option<Patch>]) -> Option<f64> {
    let centre = a.len() / 2;
    let mut votes = [centre - 2, centre, centre + 2]
        .into_iter()
        .filter_map(|x| reciprocal(a, b, x));
    let first = votes.next()?;
    let mut total = first;
    let mut n = 1;
    for v in votes {
        if (v - first).abs() > 0.5 || v.abs() > 4.0 {
            return None;
        }
        total += v;
        n += 1;
    }
    (first.abs() <= 4.0 && n >= 2).then_some(total / f64::from(n))
}

fn ray(axis: Vec3, radial: Vec3, theta: f64) -> Vec3 {
    let (s, c) = theta.sin_cos();
    std::array::from_fn(|i| axis[i] * s + radial[i] * c)
}

fn subtract(a: Vec3, b: Vec3) -> Vec3 {
    std::array::from_fn(|i| a[i] - b[i])
}

impl Frame<'_> {
    pub fn local_shift(&self, angle: f64, centre: f64) -> Option<f64> {
        if self.size < 256 {
            return None;
        }
        const WIDTH: usize = 23;
        let step = PI / self.size as f64;
        let sample = |lens| {
            let mut strip = [0.; WIDTH * N];
            for (i, row) in strip.as_chunks_mut::<WIDTH>().0.iter_mut().enumerate() {
                let (s, c) = (angle + (i as f64 - R as f64) * step).sin_cos();
                for (j, pixel) in row.iter_mut().enumerate() {
                    let theta = centre + (j as f64 - (WIDTH / 2) as f64) * step;
                    *pixel = self
                        .sample(lens, ray([0., 0., 1.], [c, s, 0.], theta))
                        .map_or(f32::NAN, luminance);
                }
            }
            patches(&strip, WIDTH)
        };
        let shift = local_match(&sample(0), &sample(1))? * step * 0.5;
        (shift.abs() <= 0.5_f64.to_radians()).then_some(shift)
    }

    pub fn stereo(&self, cancel: &CancellationToken) -> Result<Vec<StereoPoint>> {
        let Some([front, back]) = self.rig.centers else {
            return Ok(vec![]);
        };
        let delta = subtract(front, back);
        let axis = normalize(&delta);
        let right = normalize(&cross(&[0., 1., 0.], &axis));
        let down = cross(&axis, &right);
        let step = (PI / self.size as f64).max(0.0012);
        let radius = (0.095 / step).floor() as usize;
        if radius < N {
            return Ok(vec![]);
        }
        let width = 2 * radius + 1;
        let theta = |x: f64| (x - radius as f64) * step;
        let sectors = (self.size / 3).min(512);
        let mut points = Vec::new();
        let mut strip = vec![0.; N * width];
        for sector in 0..sectors {
            check_cancel(cancel)?;
            let angle = sector as f64 * TAU / sectors as f64;
            let radial = |a: f64| {
                let (s, c) = a.sin_cos();
                std::array::from_fn(|i| right[i] * c + down[i] * s)
            };
            let mut scan = |lens| {
                for (i, row) in strip.chunks_exact_mut(width).enumerate() {
                    let r = radial(angle + (i as f64 - R as f64) * step);
                    for (x, pixel) in row.iter_mut().enumerate() {
                        let d = ray(axis, r, theta(x as f64));
                        *pixel = self.sample(lens, d).map_or(f32::NAN, luminance);
                    }
                }
                patches(&strip, width)
            };
            let (a, b) = (scan(0), scan(1));
            let mut candidates: Vec<_> = a
                .iter()
                .enumerate()
                .filter_map(|(x, p)| Some((x, p.as_ref()?)))
                .collect();
            candidates.sort_unstable_by(|a, b| b.1.strength.total_cmp(&a.1.strength));
            let mut used = Vec::<usize>::new();
            for (x, _) in candidates.into_iter().take(12) {
                if used.iter().any(|&v| x.abs_diff(v) < N) {
                    continue;
                }
                let Some(disparity) = reciprocal(&a, &b, x) else {
                    continue;
                };
                if disparity < 2.0 || disparity * step > 0.15 {
                    continue;
                }
                let t0 = theta(x as f64);
                let t1 = t0 + disparity * step;
                // A point crossing the cut may be hidden in the ERP. Report
                // only features visible on their own side of the blend.
                let visible = if t0 > 0.025 {
                    0
                } else if t1 < -0.025 {
                    1
                } else {
                    continue;
                };
                let r = radial(angle);
                let rays = [ray(axis, r, t0), ray(axis, r, t1)];
                let Some(point) = triangulate(delta, rays) else {
                    continue;
                };
                let to_erp = transpose(&self.rotation.centre);
                points.push(StereoPoint {
                    direction: normalize(&apply(&to_erp, &rays[visible])),
                    point_m: apply(&to_erp, &point),
                });
                used.push(x);
                if used.len() == 3 {
                    break;
                }
            }
        }
        check_cancel(cancel)?;
        Ok(points)
    }
}

/// Closest points on two calibrated rays, in the midpoint frame. Reject
/// parallel, backwards or skew rays rather than clamping the range.
pub(super) fn triangulate(baseline: Vec3, [a, b]: [Vec3; 2]) -> Option<Vec3> {
    let c = dot(&a, &b);
    let det = 1.0 - c * c;
    if det < 1e-6 {
        return None;
    }
    let da = dot(&baseline, &a);
    let db = dot(&baseline, &b);
    let u = (c * db - da) / det;
    let v = (db - c * da) / det;
    if !(0.15..=60.0).contains(&u) || !(0.15..=60.0).contains(&v) {
        return None;
    }
    let p = std::array::from_fn(|i| baseline[i] * 0.5 + u * a[i]);
    let q = std::array::from_fn(|i| -baseline[i] * 0.5 + v * b[i]);
    if norm(&subtract(p, q)) > 0.05 * norm(&baseline) {
        return None;
    }
    Some(std::array::from_fn(|i| (p[i] + q[i]) * 0.5))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_alignment_rejects_foreground_jumps_flat_and_repeated_texture() {
        let strip = |shift: i32, period: i32| {
            let width = 31;
            let data = (0..width * N)
                .map(|i| {
                    let x = (i as i32 % width as i32 - shift).rem_euclid(period);
                    let y = i as i32 / width as i32;
                    32.0 + ((x * 109 + y * 13 + x * y * 41 + x * x * 7) % 191) as f32
                })
                .collect::<Vec<_>>();
            patches(&data, width)
        };
        let a = strip(0, 100);
        assert!((local_match(&a, &strip(2, 100)).unwrap() - 2.0).abs() < 0.25);
        assert!(local_match(&a, &strip(7, 100)).is_none());
        assert!(local_match(&a, &patches(&[50.0; 31 * N], 31)).is_none());
        assert!(local_match(&strip(0, 5), &strip(2, 5)).is_none());
    }
}
