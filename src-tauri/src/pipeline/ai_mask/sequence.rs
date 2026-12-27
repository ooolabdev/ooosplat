//! A short-lived track is an additional prompt, not a propagated mask.
//! Only a current-frame SAM result supported by reciprocal image matches
//! may fill a missed detection. A recovered person cannot seed another hop.
use super::{check, Recipe, Result, SplatError, EMPTY};
use image::{imageops, DynamicImage, GrayImage, RgbImage};
use tokio_util::sync::CancellationToken;

type Point = (i32, i32);
const R: i32 = 2;
const MAX_TRACKS: usize = 3;

pub(super) struct Tracker {
    previous: Option<Sample>,
    gap: u64,
}

struct Sample {
    frame: u64,
    rgb: RgbImage,
    people: GrayImage,
}

impl Sample {
    fn new(frame: u64, image: &DynamicImage, mask: &GrayImage) -> Self {
        let rgb = image.thumbnail(384, 288).into_rgb8();
        let people = imageops::resize(
            mask,
            rgb.width(),
            rgb.height(),
            imageops::FilterType::Nearest,
        );
        Self { frame, rgb, people }
    }
}

impl Tracker {
    pub(super) fn new(fps: f64) -> Option<Self> {
        (fps.is_finite() && fps > 0.).then(|| Self {
            gap: (fps * 1.1).ceil() as u64,
            previous: None,
        })
    }

    pub(super) fn reset(&mut self) {
        self.previous = None;
    }

    // A frame reached through a different sampling plan or after a prompt
    // override must not inherit a supplement from a different neighbour.
    pub(super) fn context(&self, frame: u64) -> Option<[u8; 32]> {
        use sha2::{Digest, Sha256};
        let prior = self.previous.as_ref()?;
        if frame <= prior.frame || frame - prior.frame > self.gap {
            return None;
        }
        let mut key = Sha256::new();
        key.update(prior.frame.to_le_bytes());
        key.update(prior.rgb.as_raw());
        key.update(prior.people.as_raw());
        Some(key.finalize().into())
    }

    pub(super) fn remember(&mut self, frame: u64, image: &DynamicImage, mask: &GrayImage) {
        self.previous = Some(Sample::new(frame, image, mask));
    }

    pub(super) fn supplement(
        &mut self,
        frame: u64,
        image: &DynamicImage,
        mask: &mut GrayImage,
        panorama: bool,
        cancel: &CancellationToken,
        mut segment: impl FnMut(&Recipe) -> Result<GrayImage>,
    ) -> Result<bool> {
        let now = Sample::new(frame, image, mask);
        let prior = self.previous.replace(now);
        let Some(prior) = prior else { return Ok(false) };
        let now = self.previous.as_ref().expect("current frame");
        if frame <= prior.frame
            || frame - prior.frame > self.gap
            || now.rgb.dimensions() != prior.rgb.dimensions()
            || now.rgb.width().min(now.rgb.height()) < 24
        {
            return Ok(false);
        }
        let mut tracked = false;
        let mut attempts = 0;
        for person in components(&prior.people, panorama).into_iter().take(10) {
            check(cancel)?;
            let Some(hint) = follow(&prior, now, &person, panorama, cancel)? else {
                continue;
            };
            attempts += 1;
            match segment(&hint.prompt) {
                Ok(recovered) if hint.agrees(&recovered) => {
                    let w = mask.width() as usize;
                    let h = mask.height() as usize;
                    let [left, top, right, bottom] = hint.prompt.bounds.expect("tracking box");
                    let scale = |v: u16, edge: usize| (v as usize * edge / 10000).min(edge);
                    for y in scale(top, h)..scale(bottom, h) {
                        check(cancel)?;
                        for x in scale(left, w)..scale(right, w) {
                            let i = y * w + x;
                            if recovered.as_raw()[i] > 0 && mask.as_raw()[i] == 0 {
                                mask.as_mut()[i] = 255;
                                tracked = true;
                            }
                        }
                    }
                }
                Ok(_) => {}
                Err(SplatError::Process(reason)) if reason == EMPTY => {}
                Err(e) => return Err(e),
            }
            if attempts == MAX_TRACKS {
                break;
            }
        }
        if tracked {
            self.reset();
        }
        Ok(tracked)
    }
}

fn components(mask: &GrayImage, panorama: bool) -> Vec<Vec<Point>> {
    let (w, h) = (mask.width() as i32, mask.height() as i32);
    let mut occupied = mask.as_raw().clone();
    let mut people = Vec::new();
    for start in 0..occupied.len() {
        if occupied[start] == 0 {
            continue;
        }
        occupied[start] = 0;
        let mut points = Vec::new();
        let mut pending = vec![(start as i32 % w, start as i32 / w)];
        while let Some((x, y)) = pending.pop() {
            points.push((x, y));
            for (mut u, v) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
                if panorama {
                    u = u.rem_euclid(w);
                }
                if (0..w).contains(&u) && (0..h).contains(&v) {
                    let i = (v * w + u) as usize;
                    if occupied[i] != 0 {
                        occupied[i] = 0;
                        pending.push((u, v));
                    }
                }
            }
        }
        if (48..=occupied.len() / 2).contains(&points.len()) {
            people.push(points);
        }
    }
    people.sort_by_key(|p| std::cmp::Reverse(p.len()));
    people
}

fn patch(rgb: &RgbImage, (x, y): Point, wrap: bool) -> Option<[u8; 25]> {
    let (w, h) = (rgb.width() as i32, rgb.height() as i32);
    if y < R || y >= h - R || (!wrap && (x < R || x >= w - R)) {
        return None;
    }
    let mut out = [0; 25];
    for (i, v) in out.iter_mut().enumerate() {
        let u = (x + i as i32 % 5 - R).rem_euclid(w);
        let row = y + i as i32 / 5 - R;
        let [r, g, b] = rgb.get_pixel(u as u32, row as u32).0;
        *v = ((u16::from(r) + 2 * u16::from(g) + u16::from(b)) / 4) as u8;
    }
    Some(out)
}

fn offset(x: i32, origin: i32, w: i32, wrap: bool) -> i32 {
    if wrap {
        (x - origin + w / 2).rem_euclid(w) - w / 2
    } else {
        x - origin
    }
}

// A small local, coarse-to-fine match. Repetitive texture, flat interiors
// and ties between spatially distinct candidates do not vote.
fn best(from: &RgbImage, to: &RgbImage, at: Point, wrap: bool, radius: i32) -> Option<Point> {
    let template = patch(from, at, wrap)?;
    if *template.iter().max()? - *template.iter().min()? < 28 {
        return None;
    }
    let width = to.width() as i32;
    let cost = |p| {
        let value = patch(to, p, wrap)?;
        Some(
            value
                .iter()
                .zip(template)
                .map(|(v, t)| u32::from(v.abs_diff(t)))
                .sum::<u32>(),
        )
    };
    let mut coarse = Vec::new();
    for dy in (-radius..=radius).step_by(2) {
        for dx in (-radius..=radius).step_by(2) {
            let p = (at.0 + dx, at.1 + dy);
            if let Some(score) = cost(p) {
                coarse.push((score, p));
            }
        }
    }
    let &(_, seed) = coarse.iter().min()?;
    let mut winner = (u32::MAX, seed);
    for y in seed.1 - 1..=seed.1 + 1 {
        for x in seed.0 - 1..=seed.0 + 1 {
            if let Some(c) = cost((x, y)) {
                winner = winner.min((c, (x, y)));
            }
        }
    }
    let (score, (x, y)) = winner;
    if score > 25 * 18
        || coarse.iter().any(|&(v, (u, t))| {
            (offset(u, x, width, wrap).abs() > 3 || (y - t).abs() > 3)
                && v <= score + score / 4 + 50
        })
    {
        return None;
    }
    Some((x.rem_euclid(width), y))
}

struct Hint {
    prompt: Recipe,
    predicted: Vec<Point>,
    anchors: Vec<Point>,
    width: u32,
    height: u32,
}

impl Hint {
    fn agrees(&self, recovered: &GrayImage) -> bool {
        let small = imageops::resize(
            recovered,
            self.width,
            self.height,
            imageops::FilterType::Nearest,
        );
        let hit = |&&(x, y): &&Point| small.get_pixel(x as u32, y as u32)[0] != 0;
        let matched = self.predicted.iter().filter(hit).count();
        let area = small.as_raw().iter().filter(|v| **v > 0).count();
        matched * 2 >= self.predicted.len()
            && matched * 2 >= area
            && self.anchors.iter().filter(hit).count() * 4 >= self.anchors.len() * 3
    }
}

fn follow(
    old: &Sample,
    now: &Sample,
    person: &[Point],
    wrap: bool,
    cancel: &CancellationToken,
) -> Result<Option<Hint>> {
    let w = old.rgb.width() as i32;
    let h = old.rgb.height() as i32;
    let radius = (w.min(h) / 10).clamp(6, 24) & !1;
    let mut matches = vec![];
    let step = person.len().div_ceil(48);
    for &(x, y) in person.iter().step_by(step) {
        check(cancel)?;
        // Background at the silhouette's edge can be easier to match
        // than clothing; prefer texture inside the detected region.
        if x < 1
            || x + 1 >= w
            || y < 1
            || y + 1 >= h
            || [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)]
                .iter()
                .any(|&(a, b)| old.people.get_pixel(a as u32, b as u32)[0] == 0)
        {
            continue;
        }
        let Some(to) = best(&old.rgb, &now.rgb, (x, y), wrap, radius) else {
            continue;
        };
        let Some(back) = best(&now.rgb, &old.rgb, to, wrap, radius) else {
            continue;
        };
        if offset(back.0, x, w, wrap).abs() <= 1 && (back.1 - y).abs() <= 1 {
            matches.push((to, (offset(to.0, x, w, wrap), to.1 - y)));
        }
    }
    if matches.len() < 5 {
        return Ok(None);
    }
    let median = |mut v: Vec<i32>| {
        v.sort_unstable();
        v[v.len() / 2]
    };
    let dx = median(matches.iter().map(|p| p.1 .0).collect());
    let dy = median(matches.iter().map(|p| p.1 .1).collect());
    let anchors: Vec<_> = matches
        .iter()
        .filter_map(|&(point, (u, v))| {
            ((u - dx).abs() <= 2 && (v - dy).abs() <= 2).then_some(point)
        })
        .collect();
    if anchors.len() < 5 || anchors.len() * 3 < matches.len() * 2 {
        return Ok(None);
    }
    let predicted: Vec<_> = person
        .iter()
        .filter_map(|&(x, y)| {
            let u = if wrap { (x + dx).rem_euclid(w) } else { x + dx };
            let v = y + dy;
            ((0..w).contains(&u) && (0..h).contains(&v)).then_some((u, v))
        })
        .collect();
    let already = predicted
        .iter()
        .filter(|&&(x, y)| now.people.get_pixel(x as u32, y as u32)[0] > 0)
        .count();
    if predicted.len() * 4 < person.len() * 3 || already * 4 >= predicted.len() {
        return Ok(None);
    }

    let [l, t, r, b] = predicted
        .iter()
        .fold([w, h, 0, 0], |[l, t, r, b], &(x, y)| {
            [l.min(x), t.min(y), r.max(x), b.max(y)]
        });
    // A single SAM box must not stretch across both sides of the panorama.
    // Wraparound here is handled by the worker's rolled panorama pass.
    if r - l > w * 2 / 3 || r - l < 4 || b - t < 6 {
        return Ok(None);
    }
    let coord = |x: i32, n: i32| (x.clamp(0, n) * 10000 / n) as u16;
    let pad = ((r - l).min(b - t) / 8).max(2);
    let positive = anchors
        .iter()
        .step_by(anchors.len().div_ceil(5))
        .map(|&(x, y)| [coord(x, w), coord(y, h)])
        .collect();
    let prompt = Recipe {
        version: 1,
        inverted: false,
        automatic: false,
        target: None,
        panorama: false,
        shadows: false,
        positive,
        negative: vec![],
        bounds: Some([
            coord(l - pad, w),
            coord(t - pad, h),
            coord(r + pad + 1, w),
            coord(b + pad + 1, h),
        ]),
        strokes: vec![],
        overrides: vec![],
    };
    Ok(Some(Hint {
        prompt,
        predicted,
        anchors,
        width: w as u32,
        height: h as u32,
    }))
}
