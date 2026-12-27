//! Extra person passes are opt-in. Associations use individual SAM predictions
//! on their native grid, before resizing or combining unrelated instances.
use super::{
    detector,
    sam::{self, connected, Prompt, EDGE},
    EmptyMask, Graphs, Runtime,
};
use crate::Result;
use image::{GrayImage, RgbImage};

mod ground;
mod polar;

type Bounds = [f32; 4];

#[derive(Clone, Copy)]
enum View {
    Primary,
    Seam(usize),
    Pole(polar::Pole),
}

impl View {
    fn ground_visible(self, person: Bounds) -> bool {
        match self {
            Self::Primary | Self::Seam(_) => true,
            Self::Pole(pole) => pole.feet_down(person),
        }
    }
}

pub(super) fn segment(
    runtime: &Runtime,
    graphs: &Graphs,
    image: &RgbImage,
    panorama: bool,
    shadows: bool,
) -> Result<GrayImage> {
    let mut mask = GrayImage::new(image.width(), image.height());
    let detected = view(runtime, graphs, image, &mut mask, View::Primary, shadows)?;
    let width = image.width() as usize;
    if panorama && width >= 2 {
        // Rotate both rasters by the same integer offset. The original wrap
        // now lies between offset-1 and offset, also for odd image widths.
        let offset = width / 2;
        let mut rolled = image.clone();
        for row in rolled.as_mut().chunks_exact_mut(width * 3) {
            row.rotate_right(offset * 3);
        }
        for row in mask.as_mut().chunks_exact_mut(width) {
            row.rotate_right(offset);
        }
        view(
            runtime,
            graphs,
            &rolled,
            &mut mask,
            View::Seam(offset),
            shadows,
        )?;
        for row in mask.as_mut().chunks_exact_mut(width) {
            row.rotate_left(offset);
        }
        drop(rolled);
        for pole in [polar::Pole::North, polar::Pole::South] {
            let patch = pole.project(image);
            let mut extra = GrayImage::new(patch.width(), patch.height());
            view(
                runtime,
                graphs,
                &patch,
                &mut extra,
                View::Pole(pole),
                shadows,
            )?;
            if extra.as_raw().contains(&255) {
                pole.supplement(&extra, &mut mask);
            }
        }
    }
    // Preserve a failed primary detection unless another view recovered it.
    if detected && !mask.as_raw().contains(&255) {
        return Err(EmptyMask.into());
    }
    Ok(mask)
}

fn view(
    runtime: &Runtime,
    graphs: &Graphs,
    image: &RgbImage,
    mask: &mut GrayImage,
    view: View,
    shadows: bool,
) -> Result<bool> {
    let (people, candidates) = detector::with_image(runtime, graphs, image, |detector| {
        let mut people = detector.detect("person")?;
        match view {
            View::Primary => {}
            View::Seam(offset) => {
                let seam = offset as f32 / image.width() as f32;
                people.retain(|b| b[0] < seam && seam < b[2]);
            }
            View::Pole(_) => {
                people.retain(|&b| polar::interior(b));
                // DINO returns confidence order. Bound supplemental decodes.
                people.truncate(8);
            }
        }
        let mut candidates = Vec::new();
        if shadows && people.iter().any(|&p| view.ground_visible(p)) {
            candidates = detector.detect("shadow")?;
            candidates.retain(|s| {
                people
                    .iter()
                    .any(|&p| view.ground_visible(p) && near_feet(p, *s))
            });
            if matches!(view, View::Pole(_)) {
                candidates.truncate(8);
            }
        }
        Ok((people, candidates))
    })?;
    if people.is_empty() {
        return Ok(false);
    }
    let prompts: Vec<_> = people
        .iter()
        .chain(&candidates)
        .map(|&b| Prompt::new(&[], &[], Some(b)))
        .collect();
    let mut feet = Vec::new();
    let mut ground = None;
    sam::for_each_mask(runtime, graphs, image, &prompts, |i, logits, quality| {
        if let Some(&person) = people.get(i) {
            let part = match view {
                View::Primary => None,
                View::Seam(offset) => crossing(logits, person, mask, offset),
                View::Pole(_) => polar::silhouette(logits, person, quality),
            };
            if !matches!(view, View::Primary) && part.is_none() {
                return;
            }
            let scores = part.as_deref().unwrap_or(logits);
            sam::union(mask, scores);
            if !candidates.is_empty() && view.ground_visible(person) {
                feet.extend(Feet::from_person(person, scores));
            }
        } else if quality >= 0.55 {
            let shadow = candidates[i - people.len()];
            // All people have been rendered before any shadow prompt.
            if let Some(part) = feet.iter().find_map(|foot| {
                let part = foot.shadow(shadow, logits)?;
                let ground = ground.get_or_insert_with(|| ground::Ground::new(image, mask));
                ground.confirm(foot, shadow, logits, part)
            }) {
                sam::union(mask, &part);
            }
        }
    })?;
    Ok(true)
}

// Reject distant, tall or very wide proposals even if a corner happens to
// overlap a person. This only admits candidates to SAM, never to the output.
fn near_feet([l, t, r, b]: Bounds, [x, y, u, v]: Bounds) -> bool {
    let h = b - t;
    x < r
        && u > l
        && u - x <= 3. * (r - l)
        && y >= b - 0.12 * h
        && y <= b + 0.05 * h
        && v >= b
        && v <= b + 0.4 * h
}

fn grid([l, t, r, b]: Bounds) -> [usize; 4] {
    let edge = EDGE as f32;
    [
        (l * edge).floor() as usize,
        (t * edge).floor() as usize,
        (r * edge).ceil() as usize,
        (b * edge).ceil() as usize,
    ]
}

fn crossing(logits: &[f32], person: Bounds, mask: &GrayImage, offset: usize) -> Option<Vec<f32>> {
    let bounds = grid(person);
    let line = (offset as f32 * EDGE as f32 / mask.width() as f32).round() as usize;
    connected(logits, bounds, |x, y| {
        if x != line || x <= bounds[0] || logits[y * EDGE + x - 1] <= 0. {
            return false;
        }
        let row = ((2 * y + 1) * mask.height() as usize / (2 * EDGE)) as u32;
        mask.get_pixel(offset as u32 - 1, row)[0] == 0 || mask.get_pixel(offset as u32, row)[0] == 0
    })
}

struct Feet {
    person: Bounds,
    bottom: usize,
    columns: [bool; EDGE],
}

impl Feet {
    fn from_person(person: Bounds, logits: &[f32]) -> Option<Self> {
        let [l, t, r, b] = grid(person);
        // A detached speck at the bottom of a box is not a foot. Require
        // support connected to the central part of the person's silhouette.
        if b == EDGE || b - t < 8 {
            return None;
        }
        let body = connected(logits, [l, t, r, b], |x, y| {
            y == (t + b) / 2 && (l + (r - l) / 4..r - (r - l) / 4).contains(&x)
        })?;
        let bottom = (t..b)
            .rev()
            .find(|y| (l..r).any(|x| body[y * EDGE + x] > 0.))?;
        // Truncated or very small people have no reliable ground contact.
        if b - 1 - bottom > (b - t) / 10 {
            return None;
        }
        let mut columns = [false; EDGE];
        for x in l..r {
            if body[bottom * EDGE + x] > 0. {
                columns[x.saturating_sub(1)..=(x + 1).min(EDGE - 1)].fill(true);
            }
        }
        Some(Self {
            person,
            bottom,
            columns,
        })
    }

    fn shadow(&self, bounds: Bounds, logits: &[f32]) -> Option<Vec<f32>> {
        if !near_feet(self.person, bounds) {
            return None;
        }
        let mut area = grid(bounds);
        area[1] = area[1].max(self.bottom);
        connected(logits, area, |x, y| y <= self.bottom + 1 && self.columns[x])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(rect: [usize; 4]) -> Bounds {
        rect.map(|v| v as f32 / EDGE as f32)
    }
    fn paint(scores: &mut [f32], [l, t, r, b]: [usize; 4]) {
        for y in t..b {
            scores[y * EDGE + l..y * EDGE + r].fill(1.);
        }
    }

    #[test]
    fn only_the_missing_connected_seam_component_can_wrap() {
        let mut mask = GrayImage::new(256, 256);
        let person = bounds([96, 56, 160, 184]);
        let mut scores = vec![-1.; EDGE * EDGE];
        paint(&mut scores, [99, 60, 110, 180]);
        // A detector box spanning the seam does not suffice.
        assert!(crossing(&scores, person, &mask, 128).is_none());
        paint(&mut scores, [121, 60, 140, 180]);
        let part = crossing(&scores, person, &mask, 128).unwrap();
        sam::union(&mut mask, &part);
        assert_eq!(mask.get_pixel(100, 80)[0], 0);
        assert!(crossing(&scores, person, &mask, 128).is_none());
        let mut row = mask.as_raw()[80 * EDGE..81 * EDGE].to_vec();
        row.rotate_left(128);
        assert_eq!(row[0], 255);
        assert_eq!(row[255], 255);
        assert_eq!(row[128], 0);
        assert_eq!(row.iter().filter(|&&v| v == 255).count(), 19);
    }

    #[test]
    fn shadows_require_a_nearby_box_and_connected_support_at_the_feet() {
        let person = bounds([96, 56, 160, 184]);
        let shadow = bounds([100, 180, 171, 216]);
        let mut body = vec![-1.; EDGE * EDGE];
        paint(&mut body, [120, 56, 136, 145]);
        paint(&mut body, [154, 182, 157, 184]);
        assert!(Feet::from_person(person, &body).is_none());
        paint(&mut body, [122, 145, 133, 184]);
        let foot = Feet::from_person(person, &body).unwrap();
        let mut logits = vec![-1.; EDGE * EDGE];
        paint(&mut logits, [154, 184, 166, 200]);
        assert!(foot.shadow(shadow, &logits).is_none());
        paint(&mut logits, [125, 184, 151, 201]);
        let part = foot.shadow(shadow, &logits).unwrap();
        assert!(part[195 * EDGE + 145] > 0.);
        assert!(part[195 * EDGE + 160] < 0.);
        assert!(foot.shadow(bounds([100, 60, 171, 216]), &logits).is_none());
        assert!(foot.shadow(bounds([100, 180, 171, 250]), &logits).is_none());
        assert!(foot.shadow(bounds([162, 180, 196, 216]), &logits).is_none());
    }
}
