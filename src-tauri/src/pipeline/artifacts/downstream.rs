//! A final model or a self-contained training set may outlive the working DB.
//! These proofs live for one invocation. Persist only existing manifests.
use super::*;
use crate::pipeline::runner::input_dataset::{self, Dataset};
use crate::reconstruction::validator::{ReconstructionReport, ReconstructionValidator};

const PIXELS: &str = "registered-pixels-v1:";

pub(super) struct RegisteredPixels {
    files: Vec<(String, PathBuf)>,
    stamps: Vec<FileStamp>,
    digest: String,
}

pub(in crate::pipeline) struct TrainingResume {
    pub model: PathBuf,
    pub report: ReconstructionReport,
    pub dataset: Option<Dataset>,
    stale_dataset: bool,
}

impl TrainingResume {
    pub(in crate::pipeline) fn retain_validated(&self, state: &mut PipelineStateFile) -> bool {
        let mut changed = state.brush_complete || state.validated_output.is_some();
        state.brush_complete = false;
        state.validated_output = None;
        changed |= state
            .artifact_manifests
            .entries
            .remove(BRUSH_CANDIDATE)
            .is_some();
        if self.stale_dataset {
            let inputs = state.inputs.as_mut().expect("verified input checkpoint");
            if inputs.reference_image.take().is_some()
                || state
                    .artifact_manifests
                    .entries
                    .contains_key(TRAINING_DATASET)
            {
                state.artifact_manifests.entries.remove(TRAINING_DATASET);
                mark_training_cache_invalid(state);
                changed = true;
            }
        }
        changed
    }
}

fn changed() -> SplatError {
    SplatError::Process(
        "Saved training recipe is incompatible with the regenerated training dataset".into(),
    )
}

impl ArtifactRecorder {
    pub(in crate::pipeline) fn registered_pixel_proof(state: &PipelineStateFile) -> Option<&str> {
        state
            .artifact_manifests
            .entries
            .get(RECONSTRUCTION)?
            .semantic_identity
            .as_deref()?
            .strip_prefix(PIXELS)
    }

    /// Candidate inspection is valid before either the RGB or geometry
    /// training route has been selected. Check the same provenance chain as
    /// training and, when present, the actual registered pixel receipt.
    pub(in crate::pipeline) fn verify_reviewed_model(
        &self,
        paths: &ProjectPaths,
        state: &PipelineStateFile,
        names: impl Iterator<Item = String>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let model = verified_chain(state)?.ok_or_else(untrusted_artifact)?;
        Self::verify_corrected_inputs(paths, state, cancel)?;
        if let Some(semantic) = model.semantic_identity.as_deref() {
            let expected = semantic
                .strip_prefix(PIXELS)
                .ok_or_else(untrusted_artifact)?;
            let files = names
                .map(|name| {
                    let path =
                        crate::reconstruction::direct_input::image_path(&paths.frames, &name)?;
                    Ok((name, path))
                })
                .collect::<Result<Vec<_>>>()?;
            if self.registered_pixels(files, cancel, None)? != expected {
                return Err(untrusted_artifact());
            }
        }
        Ok(())
    }

    pub(in crate::pipeline) fn registered_pixels(
        &self,
        mut files: Vec<(String, PathBuf)>,
        cancel: &CancellationToken,
        observer: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
    ) -> Result<String> {
        files.sort_by(|a, b| a.0.cmp(&b.0));
        if files.is_empty() || files.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err(changed());
        }
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        let roots = files.iter().map(|(_, p)| p.clone()).collect::<Vec<_>>();
        let stamps = file_stamps(&roots, cancel)?;
        if let Some(saved) = &cache.registered_pixels {
            if saved.files == files && reliable_stamps(&stamps) && saved.stamps == stamps {
                return Ok(saved.digest.clone());
            }
        }
        let digest =
            input_dataset::registered_pixel_identity_observed(files.clone(), cancel, observer)?;
        if file_stamps(&roots, cancel)? != stamps
            || (cache.resume_model.is_some()
                && cache
                    .registered_pixels
                    .as_ref()
                    .is_some_and(|saved| saved.digest != digest))
        {
            return Err(changed());
        }
        cache.registered_pixels = Some(RegisteredPixels {
            files,
            stamps,
            digest: digest.clone(),
        });
        Ok(digest)
    }

    /// Freeze exactly the registered input views once Bridge and GPS decisions
    /// are final. Dataset preparation consumes this same digest.
    pub(in crate::pipeline) async fn seal_registered_views(
        &self,
        paths: &ProjectPaths,
        state: &mut PipelineStateFile,
        names: Vec<String>,
        cancel: CancellationToken,
    ) -> Result<()> {
        if !eligible(state)
            || state
                .artifact_manifests
                .entries
                .contains_key(TRAINING_DATASET)
        {
            return Ok(());
        }
        let Some(model) = state.artifact_manifests.entries.get(RECONSTRUCTION) else {
            return Ok(());
        };
        let recorder = self.clone();
        let root = paths.frames.clone();
        let digest = crate::presets::spawn_pipeline_blocking(move || {
            let files = names
                .into_iter()
                .map(|name| {
                    let path = crate::reconstruction::direct_input::image_path(&root, &name)?;
                    Ok((name, path))
                })
                .collect::<Result<Vec<_>>>()?;
            recorder.registered_pixels(files, &cancel, None)
        })
        .await
        .map_err(|e| SplatError::Process(e.to_string()))??;
        let semantic = format!("{PIXELS}{digest}");
        if model
            .semantic_identity
            .as_ref()
            .is_some_and(|old| old != &semantic)
        {
            return Err(changed());
        }
        let sealed = make_manifest(
            &model.attempt_id,
            &model.upstream_identity,
            model.expected_count,
            Some(semantic),
            model.files.clone(),
        )?;
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        cache.resume_model = Some(sealed.artifact_identity.clone());
        state
            .artifact_manifests
            .entries
            .insert(RECONSTRUCTION.into(), sealed);
        Ok(())
    }

    pub(in crate::pipeline) async fn resume_training(
        &self,
        paths: &ProjectPaths,
        state: &PipelineStateFile,
        run_id: Option<Uuid>,
        cancel: CancellationToken,
    ) -> Result<Option<TrainingResume>> {
        if !eligible(state) {
            return Ok(None);
        }
        // A verified candidate already returned at the publication gate.
        // Only a failed artifact with an intact recipe can be retrained here.
        if state.brush_complete {
            let entries = &state.artifact_manifests.entries;
            let Some(candidate) = entries
                .get(BRUSH_CANDIDATE)
                .filter(|c| c.semantic_identity.is_some())
            else {
                return Ok(None);
            };
            if !intact(candidate)?
                || candidate.semantic_identity.as_ref() != Some(&candidate_recipe_identity(state)?)
                || entries
                    .get(TRAINING_DATASET)
                    .is_none_or(|d| d.artifact_identity != candidate.upstream_identity)
            {
                return Err(changed());
            }
        }
        let paths = paths.clone();
        let state = Box::new(state.clone());
        let recorder = self.clone();
        crate::presets::spawn_pipeline_blocking(move || {
            recorder
                .cache
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .bind(&paths, run_id);
            let Some(model) = verified_chain(&state)? else {
                return Ok(None);
            };
            let result = recorder.prove_training_inputs(&paths, &state, model, &cancel)?;
            check_cancel(&cancel)?;
            if result.is_some() {
                recorder
                    .cache
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .resume_model = Some(model.artifact_identity.clone());
            }
            Ok(result)
        })
        .await
        .map_err(|e| SplatError::Process(e.to_string()))?
    }

    pub(super) fn verify_corrected_inputs(
        paths: &ProjectPaths,
        state: &PipelineStateFile,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let inputs = state.inputs.as_ref().ok_or_else(untrusted_artifact)?;
        let revised_masks = inputs
            .stage_control
            .as_deref()
            .is_some_and(|c| c.mask_generation.is_some());
        if revised_masks
            || (super::super::stage_control::correction_binding(state).is_some()
                && super::super::stage_control::waiting_step(state)
                    == Some(super::super::work_order::CompletedStep::Reconstruction))
        {
            if revised_masks && inputs.insv_rig.is_some() {
                crate::pipeline::runner::insv_rig::verify_mask_handoff(paths, inputs, cancel)
                    .map_err(|error| match error {
                        SplatError::Cancelled => SplatError::Cancelled,
                        _ => super::super::stage_control::invalid_artifact(),
                    })?;
            }
            // The registered RGB digest alone cannot detect a replaced
            // foreground sidecar. Reject it before clearing the handoff.
            let saved = state
                .artifact_manifests
                .entries
                .get(PREPARED)
                .ok_or_else(untrusted_artifact)?;
            if revised_masks && source_identity(state, inputs)? != saved.upstream_identity {
                return Err(super::super::stage_control::invalid_artifact());
            }
            let current = capture_prepared_cancellable(
                paths,
                state,
                inputs,
                &saved.attempt_id,
                &saved.upstream_identity,
                cancel,
            )
            .map_err(|error| match error {
                SplatError::Cancelled => SplatError::Cancelled,
                _ => super::super::stage_control::invalid_artifact(),
            })?;
            if !exact_manifest_match(saved, &current) {
                return Err(super::super::stage_control::invalid_artifact());
            }
        }
        Ok(())
    }

    fn prove_training_inputs(
        &self,
        paths: &ProjectPaths,
        state: &PipelineStateFile,
        model: &ArtifactManifest,
        cancel: &CancellationToken,
    ) -> Result<Option<TrainingResume>> {
        let inputs = state.inputs.as_ref().ok_or_else(untrusted_artifact)?;
        Self::verify_corrected_inputs(paths, state, cancel)?;
        let count = inputs.sources.iter().map(|s| s.names.len() as u64).sum();
        let pixels = model
            .semantic_identity
            .as_deref()
            .and_then(|s| s.strip_prefix(PIXELS));
        let signature = state.artifact_manifests.entries.get(TRAINING_DATASET);
        let mut stale_dataset = inputs.reference_image.is_some() || signature.is_some();
        if let Some(saved) = signature.filter(|_| inputs.reference_image.is_some()) {
            if saved.upstream_identity != model.artifact_identity || !intact(saved)? {
                return Err(changed());
            }
            let root = paths.brush.join("dataset");
            let mut ready = None;
            // Bind verification and capture to the same file generation. A
            // later candidate write can reuse it only while those stamps hold.
            let actual = self.cache.lock().unwrap_or_else(|p| p.into_inner()).stage(
                TRAINING_DATASET,
                serde_json::to_vec(&saved.upstream_identity)?,
                &training_roots(paths),
                cancel,
                || {
                    let actual = capture_training_dataset_cancellable(
                        paths,
                        &saved.attempt_id,
                        &saved.upstream_identity,
                        cancel,
                    )?;
                    if actual == *saved && actual.expected_count == model.expected_count {
                        if let Ok(identity) = binary_identity(model) {
                            ready = Some(input_dataset::verified_training_views(
                                &root, state, &identity, pixels, cancel,
                            ));
                        }
                    }
                    Ok(actual)
                },
            );
            let actual = usable_validation(actual.map(Some), cancel)
                .map_err(|e| e.with_io_diagnostic("artifact_validation_operation=validate_training_dataset\npath_role=training_dataset"))?;
            stale_dataset = actual.as_ref() != Some(saved);
            if !stale_dataset {
                if let Some(dataset) = ready.transpose()
                    .map_err(|e| e.with_io_diagnostic("artifact_validation_operation=verify_pixels\npath_role=training_images"))?
                    .flatten() {
                    let derived = root.join("sparse/0");
                    let report = ReconstructionValidator::validate_with_input_images(count, &derived)?;
                    if report.registered_images == model.expected_count
                        && state.brush_training.fine_splat_budget.is_none_or(|b| b.sparse_points == report.points_3d)
                    {
                        return Ok(Some(TrainingResume { model: derived, report, dataset: Some(dataset), stale_dataset: false }));
                    }
                }
            }
        }
        // A model alone cannot attest to its input rasters. Historical jobs
        // may already have the registered pixel digest in the bound key.
        let key = state
            .brush_training
            .dataset_identity
            .as_deref()
            .and_then(|key| serde_json::from_str::<serde_json::Value>(key).ok());
        let historical = key
            .as_ref()
            .filter(|key| {
                key[0] == "content-bound-dataset-v1"
                    && binary_identity(model).is_ok_and(|digest| key[2] == digest)
            })
            .and_then(|key| key[3].as_str());
        let Some(expected) = pixels.or(historical) else {
            return Ok(None);
        };
        let Some(actual) = usable_validation(
            capture_reconstruction_cancellable(paths, &model.attempt_id, &model.upstream_identity, None, cancel)
                .map(Some), cancel
        ).map_err(|e| e.with_io_diagnostic("artifact_validation_operation=validate_reconstruction\npath_role=authoritative_model"))? else {
            return Ok(None);
        };
        if actual.expected_count != model.expected_count
            || actual.files.len() != model.files.len()
            || !actual
                .files
                .iter()
                .zip(&model.files)
                .all(|(a, b)| same_file_content(a, b))
        {
            return Err(changed());
        }
        let authority =
            crate::pipeline::runner::insv_scale::recorded_model(&paths.project, inputs)?;
        let registered = read_model(&authority)?;
        let names = inputs
            .sources
            .iter()
            .flat_map(|s| &s.names)
            .collect::<BTreeSet<_>>();
        let logical = crate::pipeline::runner::insv_rig::logical_names(
            &registered,
            inputs.insv_rig.is_some(),
        )?;
        let files = logical
            .iter()
            .map(|name| {
                if !names.contains(name) {
                    return Err(changed());
                }
                let path = crate::reconstruction::direct_input::image_path(&paths.frames, name)?;
                Ok((name.clone(), path))
            })
            .collect::<Result<Vec<_>>>();
        let Some(files) = usable_validation(files.map(Some), cancel)? else {
            return Ok(None);
        };
        let digest = self.registered_pixels(files, cancel, None).map_err(|e| {
            e.with_io_diagnostic(
                "artifact_validation_operation=verify_pixels\npath_role=registered_images",
            )
        })?;
        if digest != expected {
            return Err(changed());
        }
        let report = crate::pipeline::runner::insv_rig::report(
            &authority,
            count,
            inputs.insv_rig.is_some(),
        )?;
        Ok(Some(TrainingResume {
            model: authority,
            report,
            dataset: None,
            stale_dataset,
        }))
    }
}

fn eligible(state: &PipelineStateFile) -> bool {
    let Some(inputs) = &state.inputs else {
        return false;
    };
    state.reconstruction_complete
        && inputs.prepared
        && (inputs.imported_reconstruction || (state.features_complete && state.matching_complete))
        && state.retry_cache_pending.is_empty()
        && state.database_recovery_pending.is_none()
        && state.reshoot.is_none()
        && state
            .generation_policy
            .is_some_and(|p| p.geometry_assistance_enabled != Some(true))
        && !super::super::runner::moge_fallback::protects_base(state)
        && !state
            .brush_training
            .geometry
            .as_ref()
            .is_some_and(|g| g.active())
        && state
            .gps
            .as_ref()
            .is_none_or(|g| matches!(g.status.as_str(), "absent" | "fallback"))
        && !super::super::legacy_focal_cache::pending_archive(state)
        && inputs
            .temporary_png_focal_records
            .as_ref()
            .is_none_or(|records| records.is_empty())
        && state.bridge_backfill.status != crate::planner::BridgeBackfillStatus::Running
        && !inputs.source_adoption.is_empty()
        && inputs.execution_plan.is_some()
        && state.artifact_manifests.version == ARTIFACT_MANIFEST_VERSION
}

pub(super) fn intact(manifest: &ArtifactManifest) -> Result<bool> {
    Ok(&make_manifest(
        &manifest.attempt_id,
        &manifest.upstream_identity,
        manifest.expected_count,
        manifest.semantic_identity.clone(),
        manifest.files.clone(),
    )? == manifest)
}

pub(super) fn same_model(saved: &ArtifactManifest, actual: &ArtifactManifest) -> Result<bool> {
    // Expansion compares the authoritative model, independently of its
    // optional post-reconciliation registered image receipt.
    Ok(saved.upstream_identity == actual.upstream_identity
        && saved.expected_count == actual.expected_count
        && saved.files == actual.files
        && saved
            .semantic_identity
            .as_ref()
            .is_none_or(|s| s.starts_with(PIXELS))
        && intact(saved)?)
}

pub(super) fn verified_manifest_chain(
    state: &PipelineStateFile,
) -> Result<Option<&ArtifactManifest>> {
    let inputs = state.inputs.as_ref().ok_or_else(untrusted_artifact)?;
    let mut upstream = source_identity(state, inputs)?;
    for key in [PREPARED, FEATURES, MATCHING, RECONSTRUCTION] {
        if inputs.imported_reconstruction && matches!(key, FEATURES | MATCHING) {
            continue;
        }
        let Some(entry) = state.artifact_manifests.entries.get(key) else {
            return Ok(None);
        };
        if entry.upstream_identity != upstream || !intact(entry)? {
            return Err(changed());
        }
        upstream.clone_from(&entry.artifact_identity);
    }
    Ok(state.artifact_manifests.entries.get(RECONSTRUCTION))
}

pub(super) fn verified_chain(state: &PipelineStateFile) -> Result<Option<&ArtifactManifest>> {
    let Some(model) = verified_manifest_chain(state)? else {
        return Ok(None);
    };
    let inputs = state.inputs.as_ref().ok_or_else(untrusted_artifact)?;
    if model.expected_count == 0
        || model.expected_count
            != inputs
                .sources
                .iter()
                .map(|s| s.adopted)
                .sum::<u64>()
                .saturating_mul(if inputs.insv_rig.is_some() { 2 } else { 1 })
        || inputs.source_adoption.len() != inputs.sources.len()
        || inputs
            .source_adoption
            .iter()
            .zip(&inputs.sources)
            .any(|(adoption, source)| {
                adoption.source_id != source.id
                    || adoption.prepared_frames != source.names.len() as u64
                    || adoption.registered_frames != source.adopted
                    || adoption.adopted != (source.adopted > 0)
            })
    {
        return Err(changed());
    }
    Ok(Some(model))
}

pub(super) fn binary_identity(model: &ArtifactManifest) -> Result<String> {
    let mut sha = Sha256::new();
    for name in ["cameras.bin", "images.bin", "points3D.bin"] {
        let suffix = format!("/authoritative/{name}");
        let digest = model
            .files
            .iter()
            .find(|f| f.relative_path.ends_with(&suffix))
            .and_then(|f| f.sha256.as_ref())
            .ok_or_else(changed)?;
        sha.update(digest);
    }
    Ok(format!("{:x}", sha.finalize()))
}
