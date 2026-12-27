//! SAM 2.1 Small, onnx-community e0218acf. The exported prompt graph
//! takes all three prompt tensors, including axes of length zero.
use super::{graph, pixels, EmptyMask, Graphs};
use crate::worker::Runtime;
use crate::{error, Result};
use image::{GrayImage, RgbImage};
use ort::{
    memory::Allocator,
    session::SessionOutputs,
    value::{DynValue, Tensor},
};

const SIDE: u32 = 1024;
pub(super) const EDGE: usize = 256;
const EMBEDDINGS: [(&str, [i64; 4]); 3] = [
    ("image_embeddings.0", [1, 32, 256, 256]),
    ("image_embeddings.1", [1, 64, 128, 128]),
    ("image_embeddings.2", [1, 256, 64, 64]),
];

pub(super) struct Prompt {
    points: Vec<f32>,
    labels: Vec<i64>,
    bounds: Option<[f32; 4]>,
}

impl Prompt {
    pub(super) fn new(
        positive: &[[f32; 2]],
        negative: &[[f32; 2]],
        bounds: Option<[f32; 4]>,
    ) -> Self {
        let points = positive
            .iter()
            .chain(negative)
            .flatten()
            .map(|v| v * SIDE as f32)
            .collect();
        let mut labels = vec![1; positive.len()];
        labels.resize(positive.len() + negative.len(), 0);
        Self {
            points,
            labels,
            bounds: bounds.map(|b| b.map(|v| v * SIDE as f32)),
        }
    }

    fn tensors(&self) -> Result<(Tensor<f32>, Tensor<i64>, Tensor<f32>)> {
        let n = self.labels.len();
        let (points, labels) = if n == 0 {
            // from_array rejects zero dimensions. Allocating a real empty
            // OrtValue preserves box-only semantics without a dummy click.
            let allocator = Allocator::default();
            (
                Tensor::new(&allocator, [1usize, 1, 0, 2])?,
                Tensor::new(&allocator, [1usize, 1, 0])?,
            )
        } else {
            (
                Tensor::from_array(([1, 1, n, 2], self.points.clone()))?,
                Tensor::from_array(([1, 1, n], self.labels.clone()))?,
            )
        };
        let boxes = match self.bounds {
            Some(xyxy) => Tensor::from_array(([1usize, 1, 4], xyxy.to_vec()))?,
            None => Tensor::new(&Allocator::default(), [1usize, 0, 4])?,
        };
        Ok((points, labels, boxes))
    }
}

fn embedding(outputs: &mut SessionOutputs<'_>, (name, dims): (&str, [i64; 4])) -> Result<DynValue> {
    let tensor = outputs
        .remove(name)
        .ok_or_else(|| error("Missing SAM embedding"))?;
    let (shape, values) = tensor.try_extract_tensor::<f32>()?;
    if shape.as_ref() != dims || values.iter().any(|v| !v.is_finite()) {
        return Err(error("Invalid SAM embedding"));
    }
    Ok(tensor)
}

fn output<'a>(outputs: &'a SessionOutputs<'_>, name: &str, dims: &[i64]) -> Result<&'a [f32]> {
    let (shape, data) = outputs
        .get(name)
        .ok_or_else(|| error("Missing SAM output"))?
        .try_extract_tensor::<f32>()?;
    if shape.as_ref() != dims || data.iter().any(|v| !v.is_finite()) {
        return Err(error("Invalid SAM output"));
    }
    Ok(data)
}

pub(super) fn segment(
    runtime: &Runtime,
    graphs: &Graphs,
    image: &RgbImage,
    prompts: &[Prompt],
) -> Result<GrayImage> {
    let mut mask = GrayImage::new(image.width(), image.height());
    for_each_mask(runtime, graphs, image, prompts, |_, scores, _| {
        union(&mut mask, scores)
    })?;
    if !mask.as_raw().contains(&255) {
        return Err(EmptyMask.into());
    }
    Ok(mask)
}

// Keep one encoder run and decoder session per view. Visit the best mask
// separately for each prompt before merging, so associations remain local.
pub(super) fn for_each_mask(
    runtime: &Runtime,
    graphs: &Graphs,
    image: &RgbImage,
    prompts: &[Prompt],
    mut visit: impl FnMut(usize, &[f32], f32),
) -> Result<()> {
    let embeddings = graph(runtime, &graphs.encoder, |session| {
        let mut outputs = session.run(ort::inputs!["pixel_values"=>pixels(image,SIDE)?])?;
        let [a, b, c] = EMBEDDINGS;
        Ok([
            embedding(&mut outputs, a)?,
            embedding(&mut outputs, b)?,
            embedding(&mut outputs, c)?,
        ])
    })?;
    graph(runtime, &graphs.decoder, |session| {
        for (index, prompt) in prompts.iter().enumerate() {
            let (points, labels, boxes) = prompt.tensors()?;
            let outputs = session.run(ort::inputs![
                "input_points"=>points,"input_labels"=>labels,"input_boxes"=>boxes,
                "image_embeddings.0"=>&embeddings[0],
                "image_embeddings.1"=>&embeddings[1],
                "image_embeddings.2"=>&embeddings[2]
            ])?;
            let iou = output(&outputs, "iou_scores", &[1, 1, 3])?;
            let object = output(&outputs, "object_score_logits", &[1, 1, 1])?;
            let masks = output(&outputs, "pred_masks", &[1, 1, 3, EDGE as i64, EDGE as i64])?;
            if object[0] <= 0. {
                continue;
            }
            let best = if iou[1] > iou[0] { 1 } else { 0 };
            let best = if iou[2] > iou[best] { 2 } else { best };
            let scores = &masks[best * EDGE * EDGE..(best + 1) * EDGE * EDGE];
            visit(index, scores, iou[best]);
        }
        Ok(())
    })
}

// Keep only positive four-connected components with direct seed evidence.
// The stack and the temporary scores are bounded by the 256² SAM raster.
pub(super) fn connected(
    logits: &[f32],
    [l, t, r, b]: [usize; 4],
    seed: impl Fn(usize, usize) -> bool,
) -> Option<Vec<f32>> {
    let mut pending = Vec::new();
    for y in t..b {
        for x in l..r {
            if logits[y * EDGE + x] > 0. && seed(x, y) {
                pending.push(y * EDGE + x);
            }
        }
    }
    if pending.is_empty() {
        return None;
    }
    let mut kept: Vec<_> = logits.iter().map(|v| -v.abs()).collect();
    while let Some(i) = pending.pop() {
        if kept[i] > 0. || logits[i] <= 0. {
            continue;
        }
        kept[i] = logits[i];
        let (x, y) = (i % EDGE, i / EDGE);
        if x > l {
            pending.push(i - 1);
        }
        if x + 1 < r {
            pending.push(i + 1);
        }
        if y > t {
            pending.push(i - EDGE);
        }
        if y + 1 < b {
            pending.push(i + EDGE);
        }
    }
    Some(kept)
}

// Resize signed logits with align_corners=false, then threshold at zero.
// Resizing a binary mask first would systematically change thin boundaries.
pub(super) fn union(dest: &mut GrayImage, logits: &[f32]) {
    let coord = |i: u32, size: u32| {
        let pos = ((i as f32 + 0.5) * EDGE as f32 / size as f32 - 0.5).clamp(0., (EDGE - 1) as f32);
        let p = pos as usize;
        (p, (p + 1).min(EDGE - 1), pos - p as f32)
    };
    let width = dest.width();
    let height = dest.height();
    let columns: Vec<_> = (0..width).map(|x| coord(x, width)).collect();
    for (y, row) in dest.rows_mut().enumerate() {
        let (a, b, dy) = coord(y as u32, height);
        for (pixel, &(l, r, dx)) in row.zip(&columns) {
            let sample = |v: usize| logits[v * EDGE + l] * (1. - dx) + logits[v * EDGE + r] * dx;
            if sample(a) * (1. - dy) + sample(b) * dy > 0. {
                pixel[0] = 255;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_sign_of_bilinear_logits_and_unions_instances() {
        let mut mask = GrayImage::new(3, 1);
        let mut scores = vec![-4.; EDGE * EDGE];
        for row in scores.as_chunks_mut::<EDGE>().0 {
            row[..EDGE / 2].fill(1.);
        }
        union(&mut mask, &scores);
        assert_eq!(mask.as_raw(), &[255, 0, 0]);
        scores.reverse();
        union(&mut mask, &scores);
        assert_eq!(mask.as_raw(), &[255, 0, 255]);
    }

    #[test]
    fn sam_coords_and_labels_are_in_pixel_space_in_positive_negative_order() {
        let p = Prompt::new(&[[0.75, 0.25]], &[[0.5, 0.]], Some([0., 0., 0.5, 1.]));
        assert_eq!(p.points, [768., 256., 512., 0.]);
        assert_eq!(p.labels, [1, 0]);
        assert_eq!(p.bounds, Some([0., 0., 512., 1024.]));
    }
}
