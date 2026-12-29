use super::cameras::{self, View};
use crate::{
    error::Result,
    pipeline::{artifacts::ArtifactManifestSet, geometry_supervision::owned},
    project::{manager::open_durable_json_file, metadata::BrushTrainingCheckpoint},
    reconstruction::{
        direct_input::image_path,
        geometry::{cancelled, image_error, invalid},
    },
    video::panorama::{fingerprint_cancellable, MAX_DECODE_BYTES},
};
use image::{imageops::FilterType, DynamicImage, ImageDecoder, ImageReader, RgbImage};
use ooo_splat_inference::geometry_core::{dot, norm, sub};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    io::{BufReader, Cursor, Read},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use tokio_util::sync::CancellationToken;

const CHANGED: &str = "ARTIFACT_INVALID The saved Brush training cameras or images have changed";

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    #[serde(default)]
    brush_training: BrushTrainingCheckpoint,
    #[serde(default)]
    artifact_manifests: ArtifactManifestSet,
    inputs: Option<Inputs>,
    video_projection: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Inputs {
    reference_image: Option<String>,
}

struct Receipt {
    size: Option<u64>,
    modified: Option<u128>,
    hash: Option<String>,
}

pub(super) struct Dataset {
    project: PathBuf,
    relative: PathBuf,
    receipts: Option<HashMap<PathBuf, Receipt>>,
    reference: Option<String>,
    pub views: VecDeque<View>,
    ranked_for: Option<usize>,
    extent: f64,
}

impl Dataset {
    pub fn load(project: &Path, cancel: &CancellationToken) -> Result<Self> {
        cancelled(cancel)?;
        let state = owned(project, Path::new("state.json"))?;
        let mut snapshot: Snapshot = if state.try_exists()? {
            let file = open_durable_json_file(&state)?;
            if file.metadata()?.len() > 128 * 1024 * 1024 {
                return Err(invalid(CHANGED));
            }
            serde_json::from_reader(BufReader::new(file))?
        } else {
            Snapshot::default()
        };
        let reference = snapshot.inputs.and_then(|i| i.reference_image);
        // A geometry run may use different intrinsics and pixels from the
        // base collection. Never fall back to it if the prepared set is lost.
        let (relative, receipts) =
            if let Some(g) = snapshot.brush_training.geometry.filter(|g| g.active()) {
                let p = g.prepared.ok_or_else(|| invalid(CHANGED))?;
                if p.dataset_relative != Path::new("work/brush/geometry/dataset") {
                    return Err(invalid(CHANGED));
                }
                let files = p
                    .files
                    .into_iter()
                    .map(|(path, hash)| {
                        (
                            path,
                            Receipt {
                                size: None,
                                modified: None,
                                hash: Some(hash),
                            },
                        )
                    })
                    .collect();
                (p.dataset_relative, Some(files))
            } else if reference.is_none()
                && snapshot.video_projection.as_deref() == Some("equirectangular")
            {
                (PathBuf::from("work/panorama-training"), None)
            } else {
                let files = snapshot
                    .artifact_manifests
                    .entries
                    .remove("trainingDataset")
                    .map(|manifest| {
                        manifest
                            .files
                            .into_iter()
                            .map(|file| {
                                (
                                    PathBuf::from(file.relative_path),
                                    Receipt {
                                        size: Some(file.file_size),
                                        modified: file.modified_nanos,
                                        hash: file.sha256,
                                    },
                                )
                            })
                            .collect()
                    });
                (PathBuf::from("work/brush/dataset"), files)
            };
        let mut dataset = Self {
            project: project.to_owned(),
            relative,
            receipts,
            reference,
            views: VecDeque::new(),
            ranked_for: None,
            extent: 0.,
        };
        let model = dataset.relative.join("sparse/0");
        let file = |stem: &str| -> Result<PathBuf> {
            let binary = model.join(format!("{stem}.bin"));
            let path = if owned(project, &binary)?.try_exists()? {
                binary
            } else {
                model.join(format!("{stem}.txt"))
            };
            dataset.checked(&path, cancel)
        };
        let camera_file = file("cameras")?;
        if camera_file.metadata()?.len() > 16 * 1024 * 1024 {
            return Err(invalid(CHANGED));
        }
        let poses = file("images")?;
        dataset.views = cameras::read(&project.join(model), &poses, cancel)?.into();
        if dataset.views.len() < super::VIEW_COUNT {
            return Err(invalid(super::TOO_FEW));
        }
        let mut lo = dataset.views[0].pose.center;
        let mut hi = lo;
        for v in &dataset.views {
            for i in 0..3 {
                lo[i] = lo[i].min(v.pose.center[i]);
                hi[i] = hi[i].max(v.pose.center[i]);
            }
        }
        dataset.extent = norm(sub(hi, lo));
        if !dataset.extent.is_finite() {
            return Err(invalid(CHANGED));
        }
        Ok(dataset)
    }

    fn expected_hash(&self, relative: &Path, meta: &fs::Metadata) -> Result<Option<&str>> {
        if !meta.is_file() {
            return Err(invalid(CHANGED));
        }
        if let Some(receipts) = &self.receipts {
            let receipt = receipts.get(relative).ok_or_else(|| invalid(CHANGED))?;
            if receipt.size.is_some_and(|size| size != meta.len())
                || receipt.modified.is_some_and(|n| {
                    meta.modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos())
                        != Some(n)
                })
            {
                return Err(invalid(CHANGED));
            }
            return Ok(receipt.hash.as_deref());
        }
        Ok(None)
    }

    fn checked(&self, relative: &Path, cancel: &CancellationToken) -> Result<PathBuf> {
        cancelled(cancel)?;
        let path = owned(&self.project, relative)?;
        if let Some(expected) = self.expected_hash(relative, &fs::metadata(&path)?)? {
            if fingerprint_cancellable(&path, cancel)? != expected {
                return Err(invalid(CHANGED));
            }
        }
        Ok(path)
    }

    pub fn source(&self, view: &View, cancel: &CancellationToken) -> Result<(RgbImage, String)> {
        cancelled(cancel)?;
        let images = self.relative.join("images");
        let relative = images.join(&view.pose.name);
        owned(&self.project, &relative)?;
        let path = image_path(&self.project.join(images), &view.pose.name)?;
        let mut file = fs::File::open(path)?;
        let meta = file.metadata()?;
        let expected = self.expected_hash(&relative, &meta)?;
        let (width, height) = view.original;
        if meta.len() > MAX_DECODE_BYTES
            || u64::from(width) * u64::from(height) > MAX_DECODE_BYTES / 4
        {
            return Err(invalid("Review image exceeds the training decode limit"));
        }
        let mut bytes = vec![0; meta.len() as usize];
        let mut digest = Sha256::new();
        for chunk in bytes.chunks_mut(256 * 1024) {
            cancelled(cancel)?;
            file.read_exact(chunk)?;
            digest.update(&*chunk);
        }
        let hash = format!("{:x}", digest.finalize());
        if file.read(&mut [0])? != 0 || expected.is_some_and(|s| s != hash) {
            return Err(invalid(CHANGED));
        }
        // Use the exact bytes verified above. COLMAP dimensions and poses
        // refer to the prepared raster, not a second EXIF orientation pass.
        cancelled(cancel)?;
        let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(MAX_DECODE_BYTES);
        reader.limits(limits);
        let decoder = reader.into_decoder().map_err(image_error)?;
        if decoder.dimensions() != view.original || decoder.total_bytes() > MAX_DECODE_BYTES {
            return Err(invalid("Training image dimensions differ from its camera"));
        }
        let source = DynamicImage::from_decoder(decoder).map_err(image_error)?;
        cancelled(cancel)?;
        let source = if source.color().has_alpha() {
            // Composite before filtering so hidden RGB cannot leak into edges.
            let rgba = source.into_rgba8();
            RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
                let [r, g, b, a] = rgba.get_pixel(x, y).0;
                image::Rgb([r, g, b].map(|v| ((u16::from(v) * u16::from(a) + 127) / 255) as u8))
            })
        } else {
            source.into_rgb8()
        };
        let c = view.pose.camera;
        let rgb = if source.dimensions() == (c.width, c.height) {
            source
        } else {
            image::imageops::resize(&source, c.width, c.height, FilterType::Lanczos3)
        };
        cancelled(cancel)?;
        Ok((rgb, hash))
    }

    /// Start at the frozen training reference. Farthest-point selection uses
    /// normalized baseline and viewing direction, including cameras that share
    /// an optical center but face different directions on the same rig.
    pub fn next_view(
        &mut self,
        chosen: &[View],
        misses: u32,
        cancel: &CancellationToken,
    ) -> Result<Option<View>> {
        if self.ranked_for != Some(chosen.len()) {
            let reference = self.reference.as_deref();
            let extent = self.extent.max(1e-12);
            // Nonnegative finite scores have the same integer and floating
            // point ordering. Cache the key once, keeping lexical ties stable.
            self.views.make_contiguous().sort_by_cached_key(|v| {
                let score = if chosen.is_empty() {
                    if Some(v.pose.name.as_str()) == reference {
                        2.
                    } else {
                        1.
                    }
                } else {
                    separation(v, chosen, extent)
                };
                std::cmp::Reverse(score.to_bits())
            });
            if !chosen.is_empty() {
                while self
                    .views
                    .back()
                    .is_some_and(|v| separation(v, chosen, extent) == 0.)
                {
                    self.views.pop_back();
                }
            }
            self.ranked_for = Some(chosen.len());
        }
        cancelled(cancel)?;
        // When the most distant view misses the model, probe halfway back
        // toward the accepted views before retrying the rest of that cluster.
        let last = self.views.len().saturating_sub(1);
        let index = last - last.checked_shr(misses).unwrap_or(0);
        Ok(self.views.remove(index))
    }
}

fn separation(v: &View, chosen: &[View], extent: f64) -> f64 {
    let mut score = f64::INFINITY;
    let mut opposite_eye = false;
    let mut repeated_sample = false;
    for used in chosen {
        let distance = norm(sub(v.pose.center, used.pose.center)) / extent;
        let angle = (1. - dot(v.pose.rotation[2], used.pose.rotation[2])).clamp(0., 2.);
        if distance < 1e-7 && angle < 1e-8 {
            return 0.;
        }
        score = score.min(distance + angle * 0.5);
        if let (Some((eye, frame)), Some((other, sample))) = (rig(v), rig(used)) {
            opposite_eye |= eye != other;
            repeated_sample |= frame == sample;
        }
    }
    if opposite_eye && chosen.len() == 1 {
        score += 1.;
    }
    if repeated_sample {
        score *= 0.5;
    }
    score
}

fn rig(view: &View) -> Option<(&str, &str)> {
    let path = view.pose.name.strip_prefix("erp/")?;
    let (eye, rest) = path.split_once('/')?;
    let (face, frame) = rest.split_once('/')?;
    (matches!(eye, "front" | "back") && matches!(face, "0" | "1" | "2" | "3" | "4"))
        .then_some((eye, frame))
}
