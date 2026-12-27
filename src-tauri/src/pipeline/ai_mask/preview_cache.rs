//! Only desktop previews publish raw, full-resolution worker selections.
//! This cache sits below the project store, tracking and brush edits. A miss,
//! including an unverifiable file identity, just runs the normal worker.
use super::{check, device, inference, MaskPrompt, Result};
use crate::pipeline::artifacts::{file_change_identity, FileChangeIdentity};
use image::{
    codecs::png::{CompressionType, FilterType, PngEncoder},
    ColorType, DynamicImage, ExtendedColorType, GenericImageView, GrayImage, ImageEncoder,
    ImageFormat,
};
use inference::mask::MaskModels;
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    path::Path,
    sync::{Arc, Mutex},
    time::SystemTime,
};
use tokio_util::sync::CancellationToken;

static CACHE: Mutex<Cache> = Mutex::new(Cache::new(96 * 1024 * 1024, 1024));

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Off,
    ReadOnly,
    Preview,
}

pub(super) struct Resources<'a> {
    pub(super) manifest: &'a Path,
    pub(super) sha256: &'a str,
    pub(super) models: &'a MaskModels,
}

#[derive(Debug, PartialEq, Eq)]
struct Revision {
    len: u64,
    modified: SystemTime,
    change: FileChangeIdentity,
}

impl Resources<'_> {
    // The host verifies the worker, runtime and provider against this manifest
    // on every invocation. The worker verifies the model digests. Reuse its
    // verification only while all files retain reliable change identities.
    fn revisions(&self) -> Option<Vec<Revision>> {
        if inference::sha256(self.manifest).ok()? != self.sha256 {
            return None;
        }
        let models = self.models;
        [
            &models.encoder,
            &models.encoder_data,
            &models.decoder,
            &models.decoder_data,
        ]
        .into_iter()
        .chain(&models.detector)
        .chain(&models.vocabulary)
        .map(|asset| {
            let meta = asset.path.symlink_metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            Some(Revision {
                len: meta.len(),
                modified: meta.modified().ok()?,
                change: file_change_identity(&asset.path, &meta).ok()??,
            })
        })
        .collect()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Key {
    dimensions: (u32, u32),
    color: ColorType,
    digest: [u8; 32],
    revisions: Vec<Revision>,
}

impl Mode {
    pub(super) fn key(
        self,
        image: &DynamicImage,
        prompt: &MaskPrompt,
        resources: &Resources<'_>,
        gpu: Option<&device::Target>,
        cancel: &CancellationToken,
    ) -> Result<Option<Key>> {
        if self == Self::Off
            || (self == Self::ReadOnly && CACHE.lock().map_or(true, |c| c.entries.is_empty()))
        {
            return Ok(None);
        }
        check(cancel)?;
        let Some(revisions) = resources.revisions() else {
            return Ok(None);
        };
        Key::for_selection(image, prompt, resources, gpu, revisions, cancel)
    }
}

impl Key {
    fn for_selection(
        image: &DynamicImage,
        prompt: &MaskPrompt,
        resources: &Resources<'_>,
        gpu: Option<&device::Target>,
        revisions: Vec<Revision>,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>> {
        // Bind physical identity as well as the execution slot. The manifest
        // digest covers the worker, runtime libraries and provider plugin.
        let route = gpu.map(|t| {
            (
                t.device,
                &t.expected_adapter,
                &t.binding,
                &t.local_device_id,
                t.luid,
                &t.driver,
            )
        });
        let Ok(identity) = serde_json::to_vec(&(
            resources.manifest,
            resources.sha256,
            resources.models,
            route,
            prompt,
        )) else {
            return Ok(None);
        };
        let mut digest = Sha256::new();
        digest.update(identity);
        for block in image.as_bytes().chunks(1024 * 1024) {
            check(cancel)?;
            digest.update(block);
        }
        check(cancel)?;
        Ok(Some(Self {
            dimensions: image.dimensions(),
            color: image.color(),
            digest: digest.finalize().into(),
            revisions,
        }))
    }

    pub(super) fn read(&self, resources: &Resources<'_>) -> Option<GrayImage> {
        // Hold the lock only while updating recency. Each caller decodes an
        // independent buffer that it can freely track, invert and paint.
        let bytes = CACHE.lock().ok()?.get(self)?;
        let DynamicImage::ImageLuma8(mask) =
            image::load_from_memory_with_format(&bytes, ImageFormat::Png).ok()?
        else {
            return None;
        };
        (mask.dimensions() == self.dimensions && resources.revisions()? == self.revisions)
            .then_some(mask)
    }

    pub(super) fn save(
        self,
        resources: &Resources<'_>,
        mask: &GrayImage,
        cancel: &CancellationToken,
    ) -> Result<()> {
        check(cancel)?;
        let mut bytes = Vec::new();
        if mask.dimensions() != self.dimensions
            || PngEncoder::new_with_quality(&mut bytes, CompressionType::Fast, FilterType::NoFilter)
                .write_image(
                    mask.as_raw(),
                    mask.width(),
                    mask.height(),
                    ExtendedColorType::L8,
                )
                .is_err()
            || resources.revisions().as_ref() != Some(&self.revisions)
        {
            return Ok(());
        }
        let bytes = Arc::from(bytes);
        if let Ok(mut cache) = CACHE.lock() {
            check(cancel)?;
            cache.insert(self, bytes);
        }
        Ok(())
    }
}

struct Cache {
    entries: VecDeque<(Key, Arc<[u8]>)>,
    bytes: usize,
    max_bytes: usize,
    max_entries: usize,
}

impl Cache {
    const fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
            max_bytes,
            max_entries,
        }
    }

    fn get(&mut self, key: &Key) -> Option<Arc<[u8]>> {
        let index = self.entries.iter().position(|(k, _)| k == key)?;
        let entry = self.entries.remove(index)?;
        let bytes = entry.1.clone();
        self.entries.push_back(entry);
        Some(bytes)
    }

    fn insert(&mut self, key: Key, bytes: Arc<[u8]>) {
        if bytes.len() > self.max_bytes || self.max_entries == 0 {
            return;
        }
        if let Some(index) = self.entries.iter().position(|(k, _)| *k == key) {
            let (_, old) = self.entries.remove(index).expect("existing selection");
            self.bytes -= old.len();
        }
        while self.entries.len() >= self.max_entries || self.bytes > self.max_bytes - bytes.len() {
            let (_, old) = self.entries.pop_front().expect("nonempty selection cache");
            self.bytes -= old.len();
        }
        self.bytes += bytes.len();
        self.entries.push_back((key, bytes));
    }
}

#[cfg(test)]
mod tests;
