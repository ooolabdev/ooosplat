//! Grounding DINO Tiny (onnx-community ff690b0a). Its processor uses an
//! 800-square RGB image and the uncased BERT vocabulary from the same pack.
use super::{graph, pixels, Graphs};
use crate::{error, worker::Runtime, Result};
use icu_normalizer::DecomposingNormalizer;
use icu_properties::{
    props::{GeneralCategory, GeneralCategoryGroup},
    CodePointMapData,
};
use image::RgbImage;
use ort::value::{Tensor, TensorElementType, ValueType};
use std::collections::HashMap;

const SIDE: usize = 800;
const QUERIES: usize = 900;
const LENGTH: usize = 256;

fn cjk(c: char) -> bool {
    matches!(c as u32,0x4e00..=0x9fff|0x3400..=0x4dbf|0x20000..=0x2a6df|0x2a700..=0x2b73f|
        0x2b740..=0x2b81f|0x2b820..=0x2ceaf|0xf900..=0xfaff|0x2f800..=0x2fa1f)
}

fn wordpieces(word: &str, vocab: &HashMap<&str, i64>, ids: &mut Vec<i64>) {
    let start = ids.len();
    let mut rest = word;
    if word.chars().count() > 100 {
        ids.push(100);
        return;
    }
    while !rest.is_empty() {
        let Some((id, next)) = rest.char_indices().rev().find_map(|(i, c)| {
            let (piece, tail) = rest.split_at(i + c.len_utf8());
            let id = if rest.len() == word.len() {
                vocab.get(piece)
            } else {
                vocab.get(format!("##{piece}").as_str())
            }?;
            Some((*id, tail))
        }) else {
            ids.truncate(start);
            ids.push(100);
            return;
        };
        ids.push(id);
        rest = next;
    }
}

fn tokens(vocabulary: &str, caption: &str) -> Result<Vec<i64>> {
    let vocab: HashMap<_, _> = vocabulary
        .lines()
        .enumerate()
        .map(|(i, s)| (s, i as i64))
        .collect();
    if vocab.get("[CLS]") != Some(&101)
        || vocab.get("[SEP]") != Some(&102)
        || vocab.get("[UNK]") != Some(&100)
        || vocab.get(".") != Some(&1012)
    {
        return Err(error("Invalid BERT vocabulary"));
    }
    let categories = CodePointMapData::<GeneralCategory>::new();
    let mut split = String::new();
    for c in DecomposingNormalizer::new_nfd()
        .normalize_iter(caption.trim().chars().flat_map(char::to_lowercase))
    {
        let category = categories.get(c);
        if category == GeneralCategory::NonspacingMark
            || GeneralCategoryGroup::Other.contains(category)
            || c == '\u{fffd}'
        {
            continue;
        }
        if cjk(c)
            || c.is_ascii_punctuation()
            || GeneralCategoryGroup::Punctuation.contains(category)
        {
            split.extend([' ', c, ' ']);
        } else {
            split.push(c);
        }
    }
    let mut ids = vec![101];
    for word in split.split_whitespace() {
        wordpieces(word, &vocab, &mut ids);
    }
    if ids.last() != Some(&1012) {
        ids.push(1012);
    }
    ids.push(102);
    if ids.len() > LENGTH || !ids.iter().any(|id| content(*id)) {
        return Err(error("Invalid detector caption"));
    }
    Ok(ids)
}

fn content(id: i64) -> bool {
    !matches!(id, 0 | 100..=103 | 1012 | 1029)
}

pub(super) struct Detector<'a> {
    session: &'a mut ort::session::Session,
    vocabulary: String,
    image: Tensor<f32>,
}

// Reuse a single detector session and normalized image when the optional
// second query is needed. Release it before opening SAM.
pub(super) fn with_image<T>(
    runtime: &Runtime,
    graphs: &Graphs,
    image: &RgbImage,
    run: impl FnOnce(&mut Detector<'_>) -> Result<T>,
) -> Result<T> {
    let (model, vocab) = graphs
        .detection
        .as_ref()
        .ok_or_else(|| error("Missing detector"))?;
    graph(runtime, model, |session| {
        run(&mut Detector {
            session,
            vocabulary: std::fs::read_to_string(vocab)?,
            image: pixels(image, SIDE as u32)?,
        })
    })
}

impl Detector<'_> {
    pub(super) fn detect(&mut self, text: &str) -> Result<Vec<[f32; 4]>> {
        let ids = tokens(&self.vocabulary, text)?;
        let n = ids.len();
        let mut inputs = ort::inputs![
            "input_ids"=>Tensor::from_array(([1,n],ids.clone()))?,
            "pixel_values"=>&self.image,
            "token_type_ids"=>Tensor::from_array(([1,n],vec![0i64;n]))?,
        ];
        for (name, shape) in [
            ("pixel_mask", vec![1, SIDE, SIDE]),
            ("attention_mask", vec![1, n]),
        ] {
            let count: usize = shape.iter().product();
            let ty = self
                .session
                .inputs()
                .iter()
                .find(|x| x.name() == name)
                .map(|x| x.dtype());
            let mask = match ty {
                Some(ValueType::Tensor {
                    ty: TensorElementType::Int64,
                    ..
                }) => Tensor::from_array((shape, vec![1i64; count]))?.into_dyn(),
                Some(ValueType::Tensor {
                    ty: TensorElementType::Bool,
                    ..
                }) => Tensor::from_array((shape, vec![true; count]))?.into_dyn(),
                _ => return Err(error("Invalid detector inputs")),
            };
            inputs.push((name.into(), mask.into()));
        }
        let out = self.session.run(inputs)?;
        let (ls, logits) = out
            .get("logits")
            .ok_or_else(|| error("Missing detector scores"))?
            .try_extract_tensor::<f32>()?;
        let (bs, boxes) = out
            .get("pred_boxes")
            .ok_or_else(|| error("Missing detector boxes"))?
            .try_extract_tensor::<f32>()?;
        if ls.as_ref() != [1, QUERIES as i64, LENGTH as i64]
            || bs.as_ref() != [1, QUERIES as i64, 4]
        {
            return Err(error("Invalid detector output size"));
        }
        regions(&ids, logits, boxes)
    }
}

fn iou(a: [f32; 4], b: [f32; 4]) -> f32 {
    let area = |r: [f32; 4]| (r[2] - r[0]) * (r[3] - r[1]);
    let overlap =
        (a[2].min(b[2]) - a[0].max(b[0])).max(0.) * (a[3].min(b[3]) - a[1].max(b[1])).max(0.);
    overlap / (area(a) + area(b) - overlap)
}

fn regions(ids: &[i64], logits: &[f32], boxes: &[f32]) -> Result<Vec<[f32; 4]>> {
    let mut ranked = Vec::new();
    for (scores, rect) in logits
        .as_chunks::<LENGTH>()
        .0
        .iter()
        .zip(boxes.as_chunks::<4>().0)
    {
        // Unused positions are padded with negative infinity by the export.
        if !scores[..ids.len()].iter().all(|v| v.is_finite())
            || scores[ids.len()..]
                .iter()
                .any(|s| s.is_nan() || *s == f32::INFINITY)
            || !rect.iter().all(|v| v.is_finite())
        {
            return Err(error("Invalid detector prediction"));
        }
        let logit = ids
            .iter()
            .zip(scores)
            .filter_map(|(&id, &score)| content(id).then_some(score))
            .fold(f32::NEG_INFINITY, f32::max);
        if 1. / (1. + (-logit).exp()) <= 0.30 {
            continue;
        }
        let (x, y, w, h) = (rect[0], rect[1], rect[2] * 0.5, rect[3] * 0.5);
        let bounds = [x - w, y - h, x + w, y + h].map(|v| v.clamp(0., 1.));
        if bounds[0] >= bounds[2] || bounds[1] >= bounds[3] {
            return Err(error("Invalid detector bounds"));
        }
        ranked.push((logit, bounds));
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut keep = Vec::new();
    for (_, b) in ranked {
        if keep.iter().all(|other| iou(*other, b) < 0.5) {
            if keep.len() == 64 {
                return Err(error("Too many mask regions"));
            }
            keep.push(b);
        }
    }
    Ok(keep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uncased_bert_wordpieces_normalize_accents_split_cjk_and_preserve_caption_boundary() {
        let mut vocab = vec!["unused"; 1032];
        for (i, s) in [
            (100, "[UNK]"),
            (101, "[CLS]"),
            (102, "[SEP]"),
            (1012, "."),
            (1030, "cafe"),
            (1031, "##s"),
            (104, "人"),
            (105, "person"),
        ] {
            vocab[i] = s;
        }
        let vocab = vocab.join("\n");
        assert_eq!(
            tokens(&vocab, " CAFÉS人. ").unwrap(),
            [101, 1030, 1031, 104, 1012, 102]
        );
        assert_eq!(tokens(&vocab, "Person").unwrap(), [101, 105, 1012, 102]);
        assert!(tokens(&vocab, "...").is_err());
        assert!(tokens(&vocab, &"person ".repeat(254)).is_err());
    }

    #[test]
    fn suppresses_duplicate_boxes_and_ignores_special_token_and_padding_scores() {
        let ids = [101, 1200, 1012, 102];
        let boxes = [0.2, 0.2, 0.2, 0.2, 0.22, 0.22, 0.2, 0.2, 0.9, 0.8, 0.4, 0.2];
        let mut scores = vec![f32::NEG_INFINITY; LENGTH * 3];
        for q in scores.as_chunks_mut::<LENGTH>().0 {
            q[..4].copy_from_slice(&[4., -4., 4., 4.]);
        }
        assert!(regions(&ids, &scores, &boxes).unwrap().is_empty());
        for i in 0..3 {
            scores[i * LENGTH + 1] = 4. - i as f32;
        }
        let keep = regions(&ids, &scores, &boxes).unwrap();
        assert_eq!(keep.len(), 2);
        assert_eq!(keep[0][0], 0.1);
        assert_eq!(keep[1][2], 1.);
        scores[1] = f32::NAN;
        assert!(regions(&ids, &scores, &boxes).is_err());
    }
}
