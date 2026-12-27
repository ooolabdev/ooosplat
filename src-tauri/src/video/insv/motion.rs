//! Rotations only. Integrate the recording once, independent of the selected
//! frames. No inertial translation is used anywhere in stereo or stitching.
use super::{
    check_cancel,
    metadata::{Fields, Recording},
    Result,
};
use insta360_stitch::{
    box_gravity_quats,
    math::{mul, qmatrix, qnormalize, transpose, Mat3, Vec3, IDENTITY},
    GravityQuats,
};
use std::io::Read;
use tokio_util::sync::CancellationToken;

pub(super) struct Clock {
    first_us: f64,
    readout_us: f64,
    delay_us: f64,
    acceleration: f64,
    rate: f64,
}

impl Clock {
    pub fn parse(fields: &Fields<'_>) -> Option<Self> {
        // Only the 20-byte raw IMU format has this encoding and these units.
        if fields.int(62).ok()? != 1 {
            return None;
        }
        let ranges = Fields::parse(fields.bytes(65).ok()?, &[1, 2]).ok()?;
        let first_us = fields.int(24).ok()? as f64;
        let acceleration = ranges.int(1).ok()? as f64;
        let rate = ranges.int(2).ok()? as f64;
        let delay_us = fields.double(28)? * 1000.0;
        // Unavailable readout timing removes only the per-row adjustment.
        // The two exposure centres and absolute IMU clock remain usable.
        let readout_us = fields
            .double(25)
            .filter(|ms| (0.0..=100.0).contains(ms))
            .unwrap_or_default()
            * 1000.0;
        if !(1.0..=9e15).contains(&first_us)
            || !(1.0..=64.0).contains(&acceleration)
            || !(1.0..=8000.0).contains(&rate)
            || delay_us.abs() > 100_000.0
        {
            return None;
        }
        Some(Self {
            first_us,
            readout_us,
            delay_us,
            acceleration: acceleration / 32768.0,
            rate: rate.to_radians() / 32768.0,
        })
    }

    fn exposures(
        &self,
        file: &Recording,
        id: usize,
        frames: usize,
        fps: f64,
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<f64>>> {
        file.samples(id, 16, 1_050_000, |mut input, count| {
            if count < frames {
                return Ok(None);
            }
            let mut times = Vec::with_capacity(frames);
            let mut previous = 0.0;
            let mut row = [0; 16];
            for i in 0..count {
                if i % 4096 == 0 {
                    check_cancel(cancel)?;
                }
                input.read_exact(&mut row)?;
                let end = u64::from_le_bytes(row[..8].try_into().unwrap()) as f64;
                let duration = f64::from_le_bytes(row[8..].try_into().unwrap());
                if end <= previous
                    || !duration.is_finite()
                    || duration <= 0.0
                    || duration > 1.5 / fps
                {
                    return Ok(None);
                }
                previous = end;
                if end < self.first_us - 1000.0 {
                    continue;
                }
                let expected = self.first_us + times.len() as f64 * 1e6 / fps;
                if (times.is_empty() && (end - expected).abs() > 1000.0)
                    || (end - expected).abs() > (0.5e6 / fps + 0.002 * (expected - self.first_us))
                {
                    return Ok(None);
                }
                let centre = end - 500_000.0 * duration + self.delay_us;
                if times.last().is_some_and(|last| *last >= centre) {
                    return Ok(None);
                }
                times.push(centre);
                if times.len() == frames {
                    return Ok(Some(times));
                }
            }
            Ok(None)
        })
    }

    fn attitudes(
        &self,
        file: &Recording,
        first: f64,
        last: f64,
        cancel: &CancellationToken,
    ) -> Result<Option<GravityQuats>> {
        // Accumulate in short time buckets before integrating. This bounds
        // memory independently of raw sample rate. Reject broken clocks,
        // saturation and long gaps rather than extrapolating through them.
        file.samples(3, 20, 8_000_000, |mut reader, count| {
            let mut ts = Vec::new();
            let mut acc = Vec::new();
            let mut gyro = Vec::new();
            let mut sum = [0.0; 6];
            let mut start = 0.0;
            let mut previous = 0.0;
            let mut n = 0;
            let mut sample = [0; 20];
            for i in 0..count {
                if i % 4096 == 0 {
                    check_cancel(cancel)?;
                }
                reader.read_exact(&mut sample)?;
                let t = u64::from_le_bytes(sample[..8].try_into().unwrap()) as f64;
                if i > 0 && (t <= previous || t - previous > 25_000.0) {
                    return Ok(None);
                }
                previous = t;
                if n == 0 {
                    start = t;
                }
                for (slot, &bytes) in sum.iter_mut().zip(sample[8..].as_chunks::<2>().0) {
                    let raw = u16::from_le_bytes(bytes);
                    if raw == 0 || raw == u16::MAX {
                        return Ok(None);
                    }
                    *slot += f64::from(raw) - 32768.0;
                }
                n += 1;
                if t - start >= 3000.0 || i + 1 == count {
                    if ts.len() >= 1_000_000 {
                        return Ok(None);
                    }
                    ts.push((start + t) * 0.5e-6);
                    // Gravity solver uses +z up. Transform the sensor axes
                    // before integration (same body convention as X5).
                    let axes = |j: usize, scale: f64| -> Vec3 {
                        [sum[j + 2], -sum[j + 1], sum[j]].map(|v| v * scale / f64::from(n))
                    };
                    acc.push(axes(0, self.acceleration));
                    gyro.push(axes(3, self.rate));
                    sum = [0.0; 6];
                    n = 0;
                }
            }
            if ts.len() < 2
                || ts[0] * 1e6 > first + 5000.0
                || ts[ts.len() - 1] * 1e6 < last - 5000.0
            {
                return Ok(None);
            }
            check_cancel(cancel)?;
            let Some(sequence) = box_gravity_quats(&ts, &acc, &gyro) else {
                return Ok(None);
            };
            check_cancel(cancel)?;
            if sequence.quats.iter().flatten().any(|v| !v.is_finite())
                || sequence.times.windows(2).any(|t| t[0] >= t[1])
            {
                return Ok(None);
            }
            Ok(Some(sequence))
        })
    }
}

pub(super) struct Timeline {
    poses: GravityQuats,
    times: [Vec<f64>; 2],
    readout_us: f64,
}

impl Timeline {
    pub fn build(
        first: &Recording,
        second: Option<&Recording>,
        frames: usize,
        fps: f64,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>> {
        let Some(clock) = &first.clock else {
            return Ok(None);
        };
        let front = if first.has(4) {
            let Some(times) = clock.exposures(first, 4, frames, fps, cancel)? else {
                return Ok(None);
            };
            times
        } else {
            (0..frames)
                .map(|i| clock.first_us + clock.delay_us + i as f64 * 1e6 / fps)
                .collect()
        };
        let back = if first.has(12) {
            clock.exposures(first, 12, frames, fps, cancel)?
        } else if let Some(other) = second.filter(|s| s.has(4)) {
            clock.exposures(other, 4, frames, fps, cancel)?
        } else {
            Some(front.clone())
        };
        let Some(back) = back else { return Ok(None) };
        if front
            .iter()
            .zip(&back)
            .any(|(a, b)| (a - b).abs() > 0.5e6 / fps)
        {
            return Ok(None);
        }
        let start = front[0].min(back[0]) - clock.readout_us * 0.5;
        let end = front[frames - 1].max(back[frames - 1]) + clock.readout_us * 0.5;
        Ok(clock
            .attitudes(first, start, end, cancel)?
            .map(|poses| Self {
                poses,
                times: [front, back],
                readout_us: clock.readout_us,
            }))
    }

    fn at(&self, us: f64) -> Mat3 {
        let t = us * 1e-6;
        let times = &self.poses.times;
        let high = times.partition_point(|&s| s <= t).clamp(1, times.len() - 1);
        let w = ((t - times[high - 1]) / (times[high] - times[high - 1])).clamp(0.0, 1.0);
        let a = self.poses.quats[high - 1];
        let b = self.poses.quats[high];
        let same = (0..4).map(|i| a[i] * b[i]).sum::<f64>() >= 0.0;
        let q = qnormalize(&std::array::from_fn(|i| {
            a[i] * (1.0 - w) + (if same { b[i] } else { -b[i] }) * w
        }));
        // Conjugate from the gravity solver's basis into our ERP basis.
        let axes = [[-1., 0., 0.], [0., 0., 1.], [0., 1., 0.]];
        mul(&mul(&axes, &qmatrix(&q)), &transpose(&axes))
    }
}

/// Five attitude samples per lens, including its own exposure centre. These
/// map a stabilized output direction into the rig at sensor readout time.
pub(super) struct Rotation {
    pub centre: Mat3,
    rows: Option<[[Mat3; 5]; 2]>,
}

impl Rotation {
    pub fn new(timeline: Option<&Timeline>, index: usize) -> Self {
        let Some(t) = timeline else {
            return Self {
                centre: IDENTITY,
                rows: None,
            };
        };
        let rows: [[Mat3; 5]; 2] = std::array::from_fn(|i| {
            std::array::from_fn(|y| t.at(t.times[i][index] + (y as f64 / 4.0 - 0.5) * t.readout_us))
        });
        Self {
            centre: rows[0][2],
            rows: Some(rows),
        }
    }

    pub fn at(&self, lens: usize, y: f64) -> Mat3 {
        let Some(rows) = &self.rows else {
            return self.centre;
        };
        let t = y.clamp(0.0, 1.0) * 4.0;
        let i = (t as usize).min(3);
        let w = t - i as f64;
        let pair = &rows[lens][i..=i + 1];
        std::array::from_fn(|r| {
            std::array::from_fn(|c| pair[0][r][c] * (1.0 - w) + pair[1][r][c] * w)
        })
    }
}
