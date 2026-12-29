//! A drawing is always defined in full-resolution view pixels. Rasterize
//! stroke order first so overlap and self-intersection are deterministic.
use super::*;
use image::GenericImageView;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Patch {
    pub view: String,
    strokes: Vec<Stroke>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Stroke {
    mode: Mode,
    radius: u32,
    points: Vec<[u32; 2]>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum Mode {
    Restore,
    Exclude,
}

pub(in crate::pipeline::runner) struct Paint {
    pub(in crate::pipeline::runner) marks: GrayImage,
    modes: Vec<Mode>,
}

impl Patch {
    pub(super) fn parse(value: Value) -> Result<Self> {
        let patch: Self = serde_json::from_value(value).map_err(|_| bad_request())?;
        if !is_digest(&patch.view)
            || !(1..=64).contains(&patch.strokes.len())
            || patch
                .strokes
                .iter()
                .any(|s| s.points.is_empty() || !(1..=1024).contains(&s.radius))
            || patch.strokes.iter().map(|s| s.points.len()).sum::<usize>() > 4096
        {
            return Err(bad_request());
        }
        Ok(patch)
    }

    pub(super) fn validate_size(&self, size: (u32, u32)) -> Result<()> {
        let (w, h) = size;
        if w == 0
            || h == 0
            || u64::from(w) * u64::from(h) > MAX_DECODE_BYTES / 4
            || self
                .strokes
                .iter()
                .flat_map(|s| &s.points)
                .any(|&[x, y]| x >= w || y >= h)
        {
            return Err(bad_request());
        }
        Ok(())
    }

    pub(super) fn draw(&self, size: (u32, u32), cancel: &CancellationToken) -> Result<Paint> {
        check(cancel)?;
        self.validate_size(size)?;
        let (w, h) = size;
        let mut marks = GrayImage::new(w, h);
        // Bound adversarial repeated long strokes, independently of the
        // number of unique covered pixels. Clipping is per scan line.
        let mut budget = 128 * 1024 * 1024u64;
        for (i, stroke) in self.strokes.iter().enumerate() {
            let mut last = stroke.points[0];
            for &end in &stroke.points[usize::from(stroke.points.len() > 1)..] {
                capsule(
                    &mut marks,
                    last,
                    end,
                    stroke.radius,
                    (i + 1) as u8,
                    &mut budget,
                    cancel,
                )?;
                last = end;
            }
        }
        Ok(Paint {
            marks,
            modes: self.strokes.iter().map(|s| s.mode).collect(),
        })
    }
}

fn capsule(
    marks: &mut GrayImage,
    a: [u32; 2],
    b: [u32; 2],
    radius: u32,
    stamp: u8,
    budget: &mut u64,
    cancel: &CancellationToken,
) -> Result<()> {
    let [ax, ay] = a.map(f64::from);
    let (dx, dy) = (f64::from(b[0]) - ax, f64::from(b[1]) - ay);
    let length2 = dx * dx + dy * dy;
    let r = f64::from(radius);
    let w = marks.width() as usize;
    let first = a[1].min(b[1]).saturating_sub(radius);
    let last = a[1]
        .max(b[1])
        .saturating_add(radius)
        .min(marks.height() - 1);
    for y in first..=last {
        check(cancel)?;
        let v = f64::from(y) - ay;
        let (x0, x1) = if dy == 0. {
            (ax, ax + dx)
        } else {
            let edge = |offset: f64| ax + dx * ((v + offset) / dy).clamp(0., 1.);
            (edge(-r), edge(r))
        };
        let left = ((x0.min(x1) - r).floor() as usize).min(w - 1);
        let right = ((x0.max(x1) + r).ceil() as usize).min(w - 1);
        *budget = budget
            .checked_sub((right - left + 1) as u64)
            .ok_or_else(bad_request)?;
        let start = y as usize * w;
        let row = &mut marks.as_mut()[start..start + w];
        for (offset, pixel) in row[left..=right].iter_mut().enumerate() {
            let u = (offset + left) as f64 - ax;
            let t = if length2 == 0. {
                0.
            } else {
                ((u * dx + v * dy) / length2).clamp(0., 1.)
            };
            if (u - t * dx).powi(2) + (v - t * dy).powi(2) <= r * r {
                *pixel = stamp;
            }
        }
    }
    Ok(())
}

impl Paint {
    fn mode(&self, stamp: u8) -> Result<Option<Mode>> {
        if stamp == 0 {
            return Ok(None);
        }
        self.modes
            .get(usize::from(stamp) - 1)
            .copied()
            .map(Some)
            .ok_or_else(invalid)
    }

    /// The optical projection supplies marks in the AI canvas for a lens.
    /// Other inputs use the same pixels for evidence and correction.
    pub(in crate::pipeline::runner) fn apply_gray(
        &self,
        marks: &GrayImage,
        pixels: &mut GrayImage,
        limit: Option<&GrayImage>,
        cancel: &CancellationToken,
    ) -> Result<u64> {
        if pixels.dimensions() != marks.dimensions()
            || limit.is_some_and(|p| p.dimensions() != marks.dimensions())
        {
            return Err(invalid());
        }
        let mut changed = 0u64;
        for (i, (pixel, &stamp)) in pixels.as_mut().iter_mut().zip(marks.as_raw()).enumerate() {
            if i % 65536 == 0 {
                check(cancel)?;
            }
            let next = match self.mode(stamp)? {
                None => continue,
                Some(Mode::Exclude) => 0,
                Some(Mode::Restore) => limit.map_or(255, |p| p.as_raw()[i]),
            };
            if *pixel != next {
                changed += 1;
                *pixel = next;
            }
        }
        Ok(changed)
    }

    pub(super) fn apply(
        &self,
        role: Role,
        pixels: &mut masks::MaskedPixels,
        limit: Option<DynamicImage>,
        source_alpha: bool,
        cancel: &CancellationToken,
    ) -> Result<u64> {
        let size = self.marks.dimensions();
        if size != pixels.training.dimensions()
            || limit.as_ref().is_some_and(|p| p.dimensions() != size)
        {
            return Err(invalid());
        }
        if role == Role::Foreground {
            let limit = match limit {
                None => None,
                Some(DynamicImage::ImageLuma8(gray)) if binary(&gray) => Some(gray),
                _ => return Err(invalid()),
            };
            let keep = pixels
                .foreground
                .get_or_insert_with(|| GrayImage::from_pixel(size.0, size.1, Luma([255])));
            let changed = self.apply_gray(&self.marks, keep, limit.as_ref(), cancel)?;
            if keep.as_raw().iter().all(|&v| v == 255) {
                pixels.foreground = None;
            }
            return Ok(changed);
        }
        let mut changed = 0;
        let training = std::mem::take(&mut pixels.training);
        macro_rules! paint_alpha {
            ($convert:ident, $channel:ident, $rgba:ident, $rgb:ident, $convert_rgb:ident, $max:expr) => {{
                let cap = match limit {
                    None => None,
                    Some(DynamicImage::$channel(plane)) => Some(plane),
                    _ => return Err(invalid()),
                };
                let mut rgba = training.$convert();
                let mut transparent = false;
                for (i, (pixel, &stamp)) in rgba.pixels_mut().zip(self.marks.as_raw()).enumerate() {
                    if i % 65536 == 0 {
                        check(cancel)?;
                    }
                    let next = match self.mode(stamp)? {
                        None => pixel[3],
                        Some(Mode::Exclude) => 0,
                        Some(Mode::Restore) => cap.as_ref().map_or($max, |p| p.as_raw()[i]),
                    };
                    changed += u64::from(next != pixel[3]);
                    pixel[3] = next;
                    transparent |= next < $max;
                }
                let image = DynamicImage::$rgba(rgba);
                if source_alpha || transparent {
                    image
                } else {
                    DynamicImage::$rgb(image.$convert_rgb())
                }
            }};
        }
        // Do not quantize unaffected pixels or turn a 16-bit source cap
        // into a larger rounded 8-bit alpha.
        pixels.training = match training.color() {
            image::ColorType::Rgb16 | image::ColorType::Rgba16 => {
                paint_alpha!(
                    into_rgba16,
                    ImageLuma16,
                    ImageRgba16,
                    ImageRgb16,
                    into_rgb16,
                    u16::MAX
                )
            }
            image::ColorType::Rgb8 | image::ColorType::Rgba8 => {
                paint_alpha!(
                    into_rgba8,
                    ImageLuma8,
                    ImageRgba8,
                    ImageRgb8,
                    into_rgb8,
                    u8::MAX
                )
            }
            _ => return Err(invalid()),
        };
        Ok(changed)
    }
}

fn binary(mask: &GrayImage) -> bool {
    mask.as_raw().iter().all(|p| matches!(*p, 0 | 255))
}
