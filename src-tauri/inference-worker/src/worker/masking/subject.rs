//! Independent prompts vote on one SAM prediction. A click on a detail
//! must not force every proposal to include that detail or its background.
use super::{
    sam::{self, Prompt, EDGE},
    EmptyMask, Graphs, Runtime,
};
use crate::Result;
use image::{GrayImage, RgbImage};

const POINTS: [[f32; 2]; 5] = [
    [0.5, 0.5],
    [0.35, 0.5],
    [0.65, 0.5],
    [0.5, 0.35],
    [0.5, 0.65],
];

pub(super) fn segment(runtime: &Runtime, graphs: &Graphs, image: &RgbImage) -> Result<GrayImage> {
    let mut prompts: Vec<_> = POINTS
        .iter()
        .map(|p| Prompt::new(std::slice::from_ref(p), &[], None))
        .collect();
    for inset in [0.15, 0.27] {
        let bounds = [inset, inset, 1. - inset, 1. - inset];
        prompts.push(Prompt::new(&[], &[], Some(bounds)));
    }
    let mut proposals = Vec::new();
    sam::for_each_mask(runtime, graphs, image, &prompts, |i, scores, quality| {
        if let Some(proposal) = Proposal::new(scores, quality, POINTS.get(i).copied()) {
            proposals.push(proposal);
        }
    })?;
    let winner = choose(&proposals).ok_or(EmptyMask)?;
    let mut mask = GrayImage::new(image.width(), image.height());
    sam::union(&mut mask, &winner.logits);
    if !mask.as_raw().contains(&255) {
        return Err(EmptyMask.into());
    }
    Ok(mask)
}

struct Proposal {
    logits: Vec<f32>,
    area: usize,
    from_point: bool,
    score: f32,
}

impl Proposal {
    fn new(scores: &[f32], quality: f32, point: Option<[f32; 2]>) -> Option<Self> {
        if quality < 0.55 {
            return None;
        }
        let [cx, cy] = point.unwrap_or([0.5, 0.5]);
        let side = EDGE as f32;
        let mut nearest = if point.is_some() { 2. } else { 0.18 * side };
        let mut seed = None;
        let mut total = 0;
        for (i, &v) in scores.iter().enumerate() {
            if v > 0. {
                total += 1;
                let dx = (i % EDGE) as f32 + 0.5 - cx * side;
                let dy = (i / EDGE) as f32 + 0.5 - cy * side;
                let d2 = dx * dx + dy * dy;
                if d2 <= nearest * nearest {
                    nearest = d2.sqrt();
                    seed = Some(i);
                }
            }
        }
        let seed = seed?;
        let logits = sam::connected(scores, [0, 0, EDGE, EDGE], |x, y| y * EDGE + x == seed)?;
        let mut area = 0;
        let mut border = [0usize; 4];
        let (mut sx, mut sy) = (0usize, 0usize);
        for (i, &v) in logits.iter().enumerate() {
            if v <= 0. {
                continue;
            }
            let (x, y) = (i % EDGE, i / EDGE);
            area += 1;
            sx += x;
            sy += y;
            for (n, touch) in border
                .iter_mut()
                .zip([x == 0, y == 0, x + 1 == EDGE, y + 1 == EDGE])
            {
                *n += usize::from(touch);
            }
        }
        // Disconnected objects of similar size, frame-filling masks and
        // narrow strips along the frame are poor evidence of one subject.
        let fraction = area as f32 / (EDGE * EDGE) as f32;
        let contact = border.iter().sum::<usize>() as f32 / side;
        if area * 4 < total * 3
            || !(0.018..=0.76).contains(&fraction)
            || border.iter().filter(|&&n| n >= 3).count() >= 3
            || contact > 0.85
        {
            return None;
        }
        let dx = (sx as f32 / area as f32 + 0.5) / side - 0.5;
        let dy = (sy as f32 / area as f32 + 0.5) / side - 0.5;
        let distance = dx.hypot(dy);
        if distance > 0.3 {
            return None;
        }
        let size = (fraction / 0.24).min(1.) - (fraction - 0.48).max(0.) * 2.;
        Some(Self {
            logits,
            area,
            from_point: point.is_some(),
            score: quality.min(1.) + 0.45 * size - distance - 0.45 * contact,
        })
    }

    fn overlap(&self, other: &Self) -> f32 {
        let intersection = self
            .logits
            .iter()
            .zip(&other.logits)
            .filter(|(a, b)| **a > 0. && **b > 0.)
            .count();
        intersection as f32 / (self.area + other.area - intersection) as f32
    }
}

fn choose(proposals: &[Proposal]) -> Option<&Proposal> {
    let mut ranked = Vec::new();
    for (i, proposal) in proposals.iter().enumerate() {
        let mut votes = 0.;
        let mut cross_prompt = false;
        for (j, other) in proposals.iter().enumerate() {
            if i == j {
                continue;
            }
            let iou = proposal.overlap(other);
            if iou >= 0.60 {
                votes += iou;
                cross_prompt |= proposal.from_point != other.from_point;
            }
        }
        // Two similar center boxes alone can just reproduce their bounds.
        if votes > 0. && (proposal.from_point || cross_prompt) {
            let score = proposal.score + 0.25 * votes + if cross_prompt { 0.35 } else { 0. };
            ranked.push((score, proposal));
        }
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let &(score, best) = ranked.first()?;
    for &(other_score, other) in &ranked[1..] {
        if score - other_score < 0.20 && best.overlap(other) < 0.45 {
            return None;
        }
    }
    Some(best)
}
