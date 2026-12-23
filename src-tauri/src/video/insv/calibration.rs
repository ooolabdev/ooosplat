//! Calibration coordinates are pixel centres in a side-by-side sensor frame.
//! Convert them once to fractions of the actual decoded square. The rig axes
//! coincide with nominal lens 0, independent of the recorded track order.
use super::{metadata::Fields, InsvError, Result};
use insta360_stitch::{
    math::{apply, axis_rotation, mul, norm, rotate_matrix, transpose, Mat3, Vec3, IDENTITY},
    LensModel, Mei,
};

#[derive(Clone, PartialEq)]
pub(super) struct Rig {
    pub eyes: [Eye; 2],
    pub centers: Option<[Vec3; 2]>,
}

#[derive(Clone, PartialEq)]
pub(super) struct Eye {
    rotation: Mat3,
    centre: [f64; 2],
    projection: Projection,
    mirrored: bool,
    min_z: f64,
}

#[derive(Clone, PartialEq)]
enum Projection {
    Unified(Mei),
    // Radius as a polynomial of the angle from the optical axis, in radians.
    Radial([f64; 4]),
}

fn polynomial(p: [f64; 4], theta: f64) -> f64 {
    theta * (p[0] + theta * (p[1] + theta * (p[2] + theta * p[3])))
}

impl Eye {
    fn offset(&self, [x, y, z]: Vec3) -> [f64; 2] {
        match &self.projection {
            Projection::Unified(mei) => {
                let w = 1.0 / (z + mei.xi);
                let (u, v) = mei.distort(x * w, y * w);
                [u * mei.fx, v * mei.fy]
            }
            Projection::Radial(p) => {
                let r = x.hypot(y);
                let k = polynomial(*p, r.atan2(z)) / r.max(1e-12);
                [x * k, y * k]
            }
        }
    }

    pub fn project(&self, direction: Vec3) -> Option<[f64; 2]> {
        let ray = apply(&self.rotation, &direction);
        if ray[2] < self.min_z {
            return None;
        }
        let [u, v] = self.offset(ray);
        let x = self.centre[0] + if self.mirrored { -u } else { u };
        let y = self.centre[1] + v;
        ((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)).then_some([x, y])
    }

    fn check(&self) -> Result<()> {
        if self.centre.iter().any(|v| !(0.3..=0.7).contains(v)) {
            return Err(InsvError::Invalid);
        }
        // Finite coefficients alone do not guarantee an invertible lens.
        // Reject folds or degenerate maps before processing an image.
        for [x, y] in [[1., 0.], [-1., 0.], [0., 1.], [0., -1.]] {
            let mut last = 0.0;
            for angle in (10..=90).step_by(10) {
                let (s, c) = f64::from(angle).to_radians().sin_cos();
                let [u, v] = self.offset([x * s, y * s, c]);
                let radius = u * x + v * y;
                if !radius.is_finite() || radius <= last || radius > 0.6 {
                    return Err(InsvError::Invalid);
                }
                last = radius;
            }
            if last < 0.25 {
                return Err(InsvError::Invalid);
            }
        }
        Ok(())
    }
}

fn values(data: &[u8], version: u32, count: usize) -> Result<(Vec<f64>, bool)> {
    if data.len() > 8192 {
        return Err(InsvError::Invalid);
    }
    let mut parts = std::str::from_utf8(data)
        .map_err(|_| InsvError::Invalid)?
        .split('_');
    let flags = parts
        .next_back()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .ok_or(InsvError::Invalid)?;
    if parts.next() != Some("2") || flags >> 16 != version {
        return Err(InsvError::Unsupported);
    }
    let numbers = parts
        .take(count + 1)
        .map(|s| s.trim().parse::<f64>().map_err(|_| InsvError::Invalid))
        .collect::<Result<Vec<_>>>()?;
    if numbers.len() != count || !numbers.iter().all(|v| v.is_finite()) {
        return Err(InsvError::Invalid);
    }
    Ok((numbers, (flags >> 8) & 255 == 5))
}

struct Crop {
    scale: f64,
    size: f64,
    offset: [f64; 2],
}

impl Crop {
    fn parse(data: &[u8], width: f64, height: f64) -> Result<Self> {
        if !(32.0..=65536.0).contains(&width) || !(32.0..=65536.0).contains(&height) {
            return Err(InsvError::Invalid);
        }
        if data.is_empty() && width == height {
            return Ok(Self {
                scale: 1.0,
                size: width,
                offset: [0.; 2],
            });
        }
        let crop = Fields::parse(data, &[1, 2, 3, 4, 5, 6])?;
        let [w, h, size] = [
            crop.int(1)? as f64,
            crop.int(2)? as f64,
            crop.int(3)? as f64,
        ];
        if !(32.0..=65536.0).contains(&size)
            || size != crop.int(4)? as f64
            || w.max(h) > 65536.0
            || w * height != h * width
            || size > w.min(h)
        {
            return Err(InsvError::Unsupported);
        }
        let mut offset = [(w - size) * 0.5, (h - size) * 0.5];
        for (i, origin) in offset.iter_mut().enumerate() {
            let shift = (crop.int(5 + i as u64)? as i64) as f64;
            if shift.abs() > *origin {
                return Err(InsvError::Invalid);
            }
            *origin += shift;
        }
        Ok(Self {
            scale: w / width,
            size,
            offset,
        })
    }

    fn point(&self, x: f64, y: f64) -> [f64; 2] {
        std::array::from_fn(|i| {
            (([x, y][i] + 0.5) * self.scale - 0.5 - self.offset[i]) / (self.size - 1.0)
        })
    }
}

fn rotation(ypr: &[f64], index: usize) -> Result<Mat3> {
    if ypr.iter().any(|n| n.abs() > 360.0) {
        return Err(InsvError::Invalid);
    }
    let pose = rotate_matrix(ypr[0], ypr[1], ypr[2]);
    let mount = axis_rotation('z', 180.0 * index as f64);
    let nominal = rotate_matrix(0.0, 0.0, 90.0);
    Ok(mul(&mul(&pose, &mount), &transpose(&nominal)))
}

fn centers(a: &[f64], b: &[f64]) -> Option<[Vec3; 2]> {
    // Calibration translations are camera origins in metres. Never supply a
    // model-default baseline or infer scale from the motion sensors.
    let pair: [Vec3; 2] = [a.try_into().ok()?, b.try_into().ok()?];
    let delta = std::array::from_fn(|i| pair[0][i] - pair[1][i]);
    let length = norm(&delta);
    ((0.005..=0.12).contains(&length)
        && delta[2] > 0.95 * length
        && pair.iter().all(|p| norm(p) < 0.2))
    .then_some(pair)
}

impl Rig {
    pub fn parse(model: &str, fields: &Fields<'_>, message: &[u8]) -> Result<Self> {
        let guard = fields.int(68)?;
        let crop_data = fields.bytes(27)?;
        let version = if !fields.bytes(111)?.is_empty() {
            6
        } else if !fields.bytes(54)?.is_empty() {
            3
        } else if !fields.bytes(53)?.is_empty() {
            2
        } else {
            1
        };
        if model == "Insta360 X6" && (version != 6 || crop_data.is_empty() || !fields.has(68)) {
            return Err(InsvError::Unsupported);
        }
        if guard != 0 && !(model == "Insta360 X5" && guard == 5 && version == 6) {
            return Err(InsvError::Unsupported);
        }
        if version == 1 {
            return Self::x5(model, fields, message, None)?.checked();
        }
        let (field, stride, rotation_at) = match version {
            6 => (111, 27, 5),
            3 => (54, 19, 5),
            _ => (53, 16, 3),
        };
        let (v, mirror) = values(fields.bytes(field)?, version, 2 * stride)?;
        let (a, b) = v.split_at(stride);
        if a[stride - 3..] != b[stride - 3..] {
            return Err(InsvError::Invalid);
        }
        let (w, h, kind) = (a[stride - 3] / 2.0, a[stride - 2], a[stride - 1]);
        let half_fov: f64 = match kind {
            193.0 if model == "Insta360 X6" => 100.0,
            113.0 if model == "Insta360 X5" => 100.0,
            _ if matches!(model, "Insta360 X5" | "Insta360 X6") => {
                return Err(InsvError::Unsupported)
            }
            19.0 | 33.0 | 38.0 | 40.0 | 41.0 | 44.0 | 70.0 | 71.0 | 85.0 | 131.0 | 142.0
            | 149.0 | 150.0 => 100.0,
            140.0 | 141.0 | 156.0 => 97.5,
            _ => return Err(InsvError::Unsupported),
        };
        let crop = Crop::parse(crop_data, w, h)?;
        let scale = crop.scale / (crop.size - 1.0);
        let eye = |i: usize, data: &[f64]| -> Result<Eye> {
            let projection = if version == 2 {
                let p: [f64; 4] = data[9..13].try_into().unwrap();
                let k = data[0] * scale / polynomial(p, half_fov.to_radians());
                if data[0] <= 0.0 || !k.is_finite() || k <= 0.0 {
                    return Err(InsvError::Invalid);
                }
                Projection::Radial(p.map(|a| a * k))
            } else {
                if data[0] <= 0.5 || data[1] <= 0.0 || data[2] <= 0.0 {
                    return Err(InsvError::Invalid);
                }
                let mut distortion = [0.; 13];
                if version == 6 {
                    distortion.copy_from_slice(&data[11..24]);
                } else {
                    // Brown k1..k3,p1,p2. Mei::distort puts the tangential
                    // coefficients in x-first order, after five radial terms.
                    distortion[..3].copy_from_slice(&data[11..14]);
                    distortion[5] = data[15];
                    distortion[6] = data[14];
                }
                Projection::Unified(Mei {
                    xi: data[0],
                    fx: data[1] * scale,
                    fy: data[2] * scale,
                    distortion,
                    calibration_size: crop.size,
                })
            };
            Ok(Eye {
                projection,
                rotation: rotation(&data[rotation_at..rotation_at + 3], i)?,
                centre: crop.point(data[rotation_at - 2] - i as f64 * w, data[rotation_at - 1]),
                mirrored: i == 0 && mirror,
                min_z: half_fov.to_radians().cos(),
            })
        };
        let t = rotation_at + 3;
        let rig = Self {
            eyes: [eye(0, a)?, eye(1, b)?],
            centers: centers(&a[t..t + 3], &b[t..t + 3]),
        }
        .checked()?;
        if guard == 5 {
            if mirror {
                return Err(InsvError::Unsupported);
            }
            Self::x5(model, fields, message, rig.centers)?.checked()
        } else {
            Ok(rig)
        }
    }

    // Let the upstream library supply its calibrated polynomial / premium
    // guard conversion only for a genuine X5 with a real type-113 field 5.
    fn x5(
        model: &str,
        fields: &Fields<'_>,
        message: &[u8],
        centers: Option<[Vec3; 2]>,
    ) -> Result<Self> {
        if model != "Insta360 X5" || fields.bytes(5)?.is_empty() {
            return Err(InsvError::Unsupported);
        }
        let (old, mirror) = values(fields.bytes(5)?, 0, 14)?;
        if mirror || old[12] != 2.0 * old[13] || old[13] < 32.0 || old[13] > 65536.0 {
            return Err(InsvError::Unsupported);
        }
        // Reframe only the verified metadata record. No manufacturing a
        // missing offset and no reading unrelated GPS or preview records.
        let mut bytes = message.to_vec();
        let mut tail = [0u8; insta360_stitch::TAIL_LENGTH];
        tail[..2].copy_from_slice(&[1, 1]);
        tail[2..6].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        let length = (bytes.len() + tail.len()) as u32;
        tail[38..42].copy_from_slice(&length.to_le_bytes());
        tail[46..].copy_from_slice(b"8db42d694ccc418790edff439fe026bf");
        bytes.extend(tail);
        let trailer = insta360_stitch::parse_trailer(&bytes).map_err(|_| InsvError::Invalid)?;
        let guard = fields.int(68)? == 5;
        if (trailer.offset[15] as u32 & 255) != 113 || trailer.offset_v6.is_some() != guard {
            return Err(InsvError::Unsupported);
        }
        let model = LensModel::new(&trailer, 1025, IDENTITY).map_err(|_| InsvError::Unsupported)?;
        let eyes = model.lenses.map(|lens| {
            let projection = if let Some(mut mei) = lens.mei {
                mei.fx /= 1024.0;
                mei.fy /= 1024.0;
                Projection::Unified(mei)
            } else {
                let p = std::array::from_fn(|i| {
                    model.coefficients[i + 1] * (180.0 / std::f64::consts::PI).powi(i as i32 + 1)
                });
                let k = lens.radius / (1024.0 * polynomial(p, model.half_fov.to_radians()));
                Projection::Radial(p.map(|a| a * k))
            };
            Eye {
                centre: [lens.cx / 1024.0, lens.cy / 1024.0],
                rotation: mul(&lens.rotation, &axis_rotation('x', 180.0)),
                projection,
                mirrored: false,
                min_z: if guard { 97.5_f64 } else { 100.0_f64 }.to_radians().cos(),
            }
        });
        Ok(Self { eyes, centers })
    }

    fn checked(self) -> Result<Self> {
        for (i, eye) in self.eyes.iter().enumerate() {
            eye.check()?;
            if eye.rotation[2][2] * (1.0 - 2.0 * i as f64) < 0.98 {
                return Err(InsvError::Unsupported);
            }
        }
        // Fail closed on crops or coefficients which leave a hole in the
        // panorama. Never fill an uncovered seam with a clamped edge.
        for k in 0..72 {
            let (s, c) = (k as f64 * 5.0).to_radians().sin_cos();
            if self
                .eyes
                .iter()
                .all(|eye| eye.project([c, s, 0.0]).is_none())
            {
                return Err(InsvError::Invalid);
            }
        }
        Ok(self)
    }
}
