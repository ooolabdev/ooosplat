//! Keep only model selections inside the current project. Brush strokes remain
//! in the recipe and are replayed after a hit; they cannot poison the next view.
use super::{check, failed, inference, safe_file, Recipe, Result};
use crate::pipeline::runner::owned_path;
use crate::project::ProjectPaths;
use image::{DynamicImage, GenericImageView, GrayImage, ImageFormat};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf};
use tokio_util::sync::CancellationToken;

pub(super) struct Store {
    project: PathBuf,
    root: PathBuf,
    source: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    key: String,
    sha256: String,
    tracked: bool,
}

impl Store {
    pub(super) fn new(paths: &ProjectPaths, source: String) -> Self {
        Self {
            project: paths.project.clone(),
            root: paths.work.join("ai-masks-v1"),
            source,
        }
    }

    pub(super) fn key(
        &self,
        image: &DynamicImage,
        recipe: &Recipe,
        frame: u64,
        foreground: bool,
        context: Option<[u8; 32]>,
        cancel: &CancellationToken,
    ) -> Result<String> {
        let mut hash = Sha256::new();
        hash.update(serde_json::to_vec(&(
            "mask-selection-v1",
            &self.source,
            image.dimensions(),
            frame,
            foreground,
            recipe.revisions(),
            recipe.prompt(),
            context,
        ))?);
        for block in image.as_bytes().chunks(1024 * 1024) {
            check(cancel)?;
            hash.update(block);
        }
        Ok(format!("{:x}", hash.finalize()))
    }

    pub(super) fn read(
        &self,
        key: &str,
        dimensions: (u32, u32),
    ) -> Result<Option<(GrayImage, bool)>> {
        let dir = self.root.join(key);
        owned_path(&self.project, &dir)?;
        if !dir.try_exists()? {
            return Ok(None);
        }
        let receipt = dir.join("receipt.json");
        let file = dir.join("mask.png");
        owned_path(&self.project, &receipt)?;
        owned_path(&self.project, &file)?;
        safe_file(&receipt, 2048)?;
        safe_file(
            &file,
            u64::from(dimensions.0) * u64::from(dimensions.1) * 2 + 65536,
        )?;
        let entry: Receipt = serde_json::from_slice(&fs::read(receipt)?)?;
        if entry.key != key
            || inference::sha256(&file).map_err(|_| failed())? != entry.sha256
            || image::image_dimensions(&file).map_err(|_| failed())? != dimensions
        {
            return Err(failed());
        }
        let DynamicImage::ImageLuma8(mask) = image::open(file).map_err(|_| failed())? else {
            return Err(failed());
        };
        if mask.dimensions() != dimensions {
            return Err(failed());
        }
        Ok(Some((mask, entry.tracked)))
    }

    pub(super) fn save(
        &self,
        key: String,
        mask: &GrayImage,
        tracked: bool,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let dir = self.root.join(&key);
        owned_path(&self.project, &dir)?;
        fs::create_dir_all(&self.root)?;
        let stage = tempfile::Builder::new()
            .prefix(".new-")
            .tempdir_in(&self.root)?;
        let file = stage.path().join("mask.png");
        mask.save_with_format(&file, ImageFormat::Png)
            .map_err(|_| failed())?;
        let receipt = Receipt {
            key,
            tracked,
            sha256: inference::sha256(&file).map_err(|_| failed())?,
        };
        fs::write(
            stage.path().join("receipt.json"),
            serde_json::to_vec(&receipt)?,
        )?;
        check(cancel)?;
        if dir.try_exists()? {
            return Err(failed());
        }
        fs::rename(stage.path(), dir)?;
        Ok(())
    }
}
