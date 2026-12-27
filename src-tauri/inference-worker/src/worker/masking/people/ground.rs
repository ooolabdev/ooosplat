//! A shadow proposal needs visible, mutually consistent lit ground on both
//! sides. Compare the same scanline to avoid extrapolating across surfaces.
use super::{grid, Bounds, Feet, EDGE};
use image::{imageops, GrayImage, RgbImage};

type Color = [f32; 3];

pub(super) struct Ground {
    rgb: RgbImage,
    people: GrayImage,
}

impl Ground {
    pub(super) fn new(image: &RgbImage, mask: &GrayImage) -> Self {
        let n = EDGE as u32;
        Self {
            rgb: imageops::resize(image, n, n, imageops::FilterType::Triangle),
            people: imageops::resize(mask, n, n, imageops::FilterType::Nearest),
        }
    }

    fn color(&self, x: usize, y: usize) -> Color {
        self.rgb.get_pixel(x as u32, y as u32).0.map(f32::from)
    }

    fn lit(&self, x: usize, y: usize, logits: &[f32]) -> Option<Color> {
        if x + 3 > EDGE {
            return None;
        }
        let center = self.color(x + 1, y);
        for i in x..x + 3 {
            if logits[y * EDGE + i] > 0.
                || self.people.as_raw()[y * EDGE + i] != 0
                || !similar(center, self.color(i, y))
            {
                return None;
            }
        }
        Some(center)
    }

    pub(super) fn confirm(
        &self,
        foot: &Feet,
        bounds: Bounds,
        logits: &[f32],
        mut part: Vec<f32>,
    ) -> Option<Vec<f32>> {
        let [l, t, r, b] = grid(bounds);
        let mut count = 0;
        for y in t..b {
            let row = &mut part[y * EDGE..(y + 1) * EDGE];
            let mut x = l;
            while x < r {
                if row[x] <= 0. {
                    x += 1;
                    continue;
                }
                let start = x;
                while x < r && row[x] > 0. {
                    x += 1;
                }
                count += x - start;
                // Leave a one-cell margin around the uncertain SAM boundary.
                let light = start
                    .checked_sub(4)
                    .and_then(|i| self.lit(i, y, logits))
                    .zip(self.lit(x + 1, y, logits))
                    .filter(|&(a, b)| similar(a, b))
                    .map(|(a, b)| std::array::from_fn(|i| (a[i] + b[i]) * 0.5));
                for (dx, score) in row[start..x].iter_mut().enumerate() {
                    let col = start + dx;
                    if self.people.as_raw()[y * EDGE + col] != 0
                        || !light.is_some_and(|lit| darkened(self.color(col, y), lit))
                    {
                        *score = -*score;
                    }
                }
            }
        }
        // Color rejection can split off an unrelated dark patch. Repeat
        // the actual foot-contact flood on the remaining positive pixels.
        let confirmed = foot.shadow(bounds, &part)?;
        let kept = confirmed.iter().filter(|&&v| v > 0.).count();
        (kept >= 6 && kept * 2 >= count).then_some(confirmed)
    }
}

fn similar(a: Color, b: Color) -> bool {
    a.into_iter().zip(b).all(|(x, y)| (x - y).abs() <= 18.)
}

fn darkened(pixel: Color, ground: Color) -> bool {
    let luma = |[r, g, b]: Color| 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let (dark, light) = (luma(pixel), luma(ground));
    if light < 45. || light - dark < 12. || ground.iter().any(|&v| v >= 250.) {
        return false;
    }
    let ratio = dark / light;
    (0.42..=0.89).contains(&ratio)
        && pixel
            .into_iter()
            .zip(ground)
            .all(|(v, reference)| (v - ratio * reference).abs() <= 5. + 0.05 * dark)
}
