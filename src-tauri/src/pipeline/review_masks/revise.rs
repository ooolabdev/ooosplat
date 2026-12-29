//! Publish by changing one state file. Before that commit, every writable
//! path is in a fresh UUID directory. Old generations remain recoverable.
use super::*;
use crate::pipeline::{
    camera_groups::collection_feature_groups, feature_input::complete_material_masks,
};
use crate::video::panorama::VideoProjection;
use image::GenericImageView;

pub(in crate::pipeline::runner) struct Draft {
    project: PathBuf,
    owned: Vec<PathBuf>,
}

impl Draft {
    fn new(project: &Path) -> Self {
        Self {
            project: project.to_owned(),
            owned: vec![],
        }
    }

    pub(in crate::pipeline::runner) fn create(&mut self, dir: &Path) -> Result<()> {
        let parent = dir.parent().ok_or_else(invalid)?;
        let work = self.project.join("work");
        if (parent != work.join("mask-revisions-v1") && parent != work.join("insv-rig-v1"))
            || dir
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|s| Uuid::parse_str(s).ok())
                .is_none()
        {
            return Err(invalid());
        }
        owned_path(&self.project, dir)?;
        fs::create_dir_all(parent)?;
        fs::create_dir(dir)?;
        self.owned.push(dir.to_owned());
        Ok(())
    }

    fn destination(&self, file: &Path) -> Result<()> {
        if !self.owned.iter().any(|dir| file.starts_with(dir)) {
            return Err(invalid());
        }
        owned_path(&self.project, file)?;
        fs::create_dir_all(file.parent().ok_or_else(invalid)?)?;
        Ok(())
    }

    pub(in crate::pipeline::runner) fn write(
        &self,
        file: &Path,
        bytes: &[u8],
        cancel: &CancellationToken,
    ) -> Result<()> {
        self.destination(file)?;
        let mut out = fs::File::create_new(file)?;
        for chunk in bytes.chunks(256 * 1024) {
            check(cancel)?;
            out.write_all(chunk)?;
        }
        out.flush()?;
        out.sync_all()?;
        if out.metadata()?.len() != bytes.len() as u64 {
            return Err(invalid());
        }
        check(cancel)
    }

    pub(in crate::pipeline::runner) fn link(
        &self,
        from: &Path,
        to: &Path,
        cancel: &CancellationToken,
    ) -> Result<()> {
        check(cancel)?;
        validate_recovery_path(&self.project, from)?;
        if !fs::symlink_metadata(from)?.is_file() {
            return Err(invalid());
        }
        self.destination(to)?;
        if fs::hard_link(from, to).is_err() {
            let mut input = fs::File::open(from)?;
            let mut output = fs::File::create_new(to)?;
            let mut bytes = vec![0u8; 256 * 1024];
            let mut hash = Sha256::new();
            loop {
                check(cancel)?;
                let len = input.read(&mut bytes)?;
                if len == 0 {
                    break;
                }
                output.write_all(&bytes[..len])?;
                hash.update(&bytes[..len]);
            }
            output.sync_all()?;
            drop(output);
            let sha = format!("{:x}", hash.finalize());
            verify_hash(from, &sha, cancel)?;
            verify_hash(to, &sha, cancel)?;
        }
        Ok(())
    }

    fn copy_others(
        &self,
        from: &ProjectPaths,
        to: &ProjectPaths,
        inputs: &InputCheckpoint,
        target: &View,
        cancel: &CancellationToken,
    ) -> Result<()> {
        for source in &inputs.sources {
            for name in &source.names {
                if source.id == target.source && *name == target.name {
                    continue;
                }
                for (old, new) in [
                    (&from.frames, &to.frames),
                    (&from.colmap_frames, &to.colmap_frames),
                ] {
                    self.link(&old.join(name), &new.join(name), cancel)?;
                }
                let mask = format!("{name}.png");
                let foreground = from.foreground_masks().join(&mask);
                if foreground.try_exists()? {
                    self.link(&foreground, &to.foreground_masks().join(&mask), cancel)?;
                }
                let feature = from.masks.join(&mask);
                // White padding belongs to a feature group, not to a view.
                // Recompute it if the group gains or loses its last mask.
                let padding =
                    source.id == target.source && prepared(source, name)?.feature_sha256.is_none();
                if !padding && feature.try_exists()? {
                    self.link(&feature, &to.masks.join(&mask), cancel)?;
                }
            }
        }
        Ok(())
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        for root in self.owned.iter().rev() {
            if owned_path(&self.project, root).is_ok() {
                if let Err(error) = fs::remove_dir_all(root) {
                    tracing::warn!(%error,"Could not clean uncommitted mask generation");
                }
            }
        }
    }
}

pub(super) struct Revision {
    review: Review,
    paths: ProjectPaths,
    corrected: Box<PipelineStateFile>,
    draft: Draft,
    generation: Uuid,
    view: View,
    changed: u64,
}

fn replace_preview(pixels: &mut masks::MaskedPixels, role: Role, preview: GrayImage) -> Result<()> {
    if pixels.training.dimensions() != preview.dimensions() {
        return Err(invalid());
    }
    let effective = preview.as_raw().iter().any(|&p| p != 255);
    match role {
        Role::Foreground => pixels.foreground = effective.then_some(preview),
        Role::Background => {
            // Both INSV source tracks are RGB. The compatibility panorama
            // may omit alpha when its principal-eye composite is opaque.
            if !matches!(
                pixels.training.color(),
                image::ColorType::Rgb8 | image::ColorType::Rgba8
            ) {
                return Err(invalid());
            }
            let image = std::mem::take(&mut pixels.training);
            pixels.training = if effective {
                let mut rgba = image.into_rgba8();
                for (pixel, &a) in rgba.pixels_mut().zip(preview.as_raw()) {
                    pixel[3] = a;
                }
                DynamicImage::ImageRgba8(rgba)
            } else {
                DynamicImage::ImageRgb8(image.into_rgb8())
            };
        }
    }
    Ok(())
}

impl Review {
    pub(super) fn revise(mut self, patch: Patch, cancel: &CancellationToken) -> Result<Revision> {
        check(cancel)?;
        let view = self
            .index
            .views
            .iter()
            .find(|v| v.id == patch.view && v.editable)
            .cloned()
            .ok_or_else(bad_request)?;
        let paint = patch.draw(view.size, cancel)?;
        let mut corrected = self.snapshot.clone();
        let generation = Uuid::new_v4();
        let root = stage_control::review::mask_root(&self.paths, generation);
        let mut draft = Draft::new(&self.paths.project);
        draft.create(&root)?;
        for dir in ["frames", "colmap_frames", "masks", "foreground_masks"] {
            fs::create_dir(root.join(dir))?;
        }
        let mut paths = self.paths.clone();
        corrected
            .inputs
            .as_mut()
            .and_then(|i| i.stage_control.as_deref_mut())
            .ok_or_else(invalid)?
            .mask_generation = Some(generation);
        stage_control::bind_prepared_paths(&mut paths, &corrected);
        if paths.frames != root.join("frames")
            || paths.masks != root.join("masks")
            || paths.colmap_frames != root.join("colmap_frames")
        {
            return Err(invalid());
        }
        let inputs = self.snapshot.inputs.as_ref().ok_or_else(invalid)?;
        let source = view.source(inputs)?;
        let before = prepared(source, &view.name)?;
        let mut receipt = before.review.clone().ok_or_else(invalid)?;
        let cap = receipt
            .plane(view.role)?
            .read(&paths.work, view.size, cancel)?;
        let mut pixels = prepared_pixels(&self.paths, &view.name, before, cancel)?;
        let (changed, lenses) = if let Some(rig) = self.rig.take() {
            let result = rig.revise(
                &self.paths,
                inputs,
                &view,
                receipt.native,
                &paint,
                cap,
                &mut draft,
                cancel,
            )?;
            replace_preview(&mut pixels, view.role, result.preview)?;
            corrected.inputs.as_mut().ok_or_else(invalid)?.insv_rig = Some(result.rig);
            (result.changed, Some(result.masks))
        } else {
            let changed = paint.apply(view.role, &mut pixels, cap, receipt.source_alpha, cancel)?;
            (changed, None)
        };
        if changed == 0 {
            return Err(bad_request());
        }
        let patch = serde_json::to_vec(&patch)?;
        draft.write(&root.join("before.json"), &self.before, cancel)?;
        draft.write(&root.join("patch.json"), &patch, cancel)?;
        receipt.edit = Some(freeze::Edit {
            generation,
            previous_identity: self.index.identity.clone(),
            before_sha256: digest(&self.before),
            patch_sha256: digest(&patch),
        });

        let metadata = self.paths.colmap_frames.join(&view.name);
        let keep_metadata =
            source.video.is_none() && source.projection != VideoProjection::Equirectangular;
        verify_hash(&metadata, &before.sfm_sha256, cancel)?;
        let mut revised = masks::write_prepared_pixels(
            &root,
            &view.name,
            pixels,
            keep_metadata.then_some(metadata.as_path()),
            true,
            Some(receipt),
            cancel,
        )?;
        if revised.dimensions != before.dimensions || revised.usable_pixels == 0 {
            return Err(invalid());
        }
        revised.lens_masks = lenses;
        draft.copy_others(&self.paths, &paths, inputs, &view, cancel)?;
        let groups = collection_feature_groups(&paths, inputs, source)?;
        let features = complete_material_masks(
            &paths.frames,
            &paths.colmap_frames,
            &paths.masks,
            &groups.groups,
            cancel,
            &mut Default::default(),
        )?;
        let target = corrected
            .inputs
            .as_mut()
            .and_then(|i| i.sources.iter_mut().find(|s| s.id == view.source))
            .ok_or_else(invalid)?;
        let set = target.mask_preparation.as_deref_mut().ok_or_else(invalid)?;
        if set.views.insert(view.name.clone(), revised).as_ref() != Some(before) {
            return Err(invalid());
        }
        target.feature_mask_names = Some(features);
        if let Some(frames) = target.frames.as_mut() {
            if frames.mask_count.is_some() {
                frames.mask_count = Some(
                    set.views
                        .values()
                        .filter(|v| v.feature_sha256.is_some())
                        .count() as u64,
                );
            }
            // Bridge keeps the initial extraction's channel contract.
            if !self.supplemental {
                frames.has_alpha = set.views.values().any(|v| v.background_alpha);
            }
        }
        self.unchanged(cancel)?;
        Ok(Revision {
            review: self,
            paths,
            corrected,
            draft,
            generation,
            view,
            changed,
        })
    }
}

impl Revision {
    pub(super) async fn seal(&mut self, cancel: &CancellationToken) -> Result<()> {
        // A new recorder is essential here. The previous manifest was an
        // expected value, never a shortcut to skipping disk validation.
        recapture(&self.paths, &mut self.corrected, false, cancel).await?;
        let waiting = WaitingCheckpoint::from_state(&self.corrected, CompletedStep::Masks)?;
        self.corrected
            .inputs
            .as_mut()
            .and_then(|i| i.stage_control.as_deref_mut())
            .ok_or_else(invalid)?
            .waiting = Some(waiting);
        stage_control::verify_waiting(&self.corrected)?;
        let old_run = waiting_run(&self.review.state);
        stage_control::store_review_masks(&mut self.review.state, (*self.corrected).clone())?;
        if old_run != waiting_run(&self.review.state) {
            return Err(invalid());
        }
        let mut rebound = self.review.paths.clone();
        *self.corrected = stage_control::review_mask_snapshot(&mut rebound, &self.review.state)?;
        if rebound.frames != self.paths.frames
            || rebound.colmap_frames != self.paths.colmap_frames
            || rebound.masks != self.paths.masks
            || waiting_run(&self.corrected) != old_run
        {
            return Err(invalid());
        }
        recapture(&self.paths, &mut self.corrected, true, cancel).await?;
        recapture(&self.review.paths, &mut self.review.snapshot, true, cancel).await?;
        Ok(())
    }

    pub(super) fn commit(mut self, cancel: &CancellationToken) -> Result<Value> {
        let (index, _) = Index::load(
            &self.paths,
            &self.corrected,
            &self.review.state,
            self.review.supplemental,
            cancel,
        )?;
        let previous = &self.review.index.identity;
        if index.identity == *previous
            || index.views.len() != self.review.index.views.len()
            || !index
                .views
                .iter()
                .any(|v| v.id == self.view.id && v.editable)
        {
            return Err(invalid());
        }
        let result = json!({
            "identity":index.identity,"previousIdentity":previous,"view":self.view.id,
            "generation":self.generation,"changedPixels":self.changed,
            "supplemental":self.review.supplemental,
        });
        let root = stage_control::review::mask_root(&self.paths, self.generation);
        let stage = root.join("next-state.json");
        let bytes = serde_json::to_vec_pretty(&self.review.state)?;
        self.draft.write(&stage, &bytes, cancel)?;
        verify_hash(&stage, &digest(&bytes), cancel)?;
        self.review.unchanged(cancel)?;
        // Same-volume replacement is the sole commit point. There are no
        // cancellable or fallible operations after changing the live state.
        fs::rename(stage, &self.paths.state)?;
        self.draft.owned.clear();
        Ok(result)
    }
}
