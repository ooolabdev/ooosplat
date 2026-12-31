//! Integrate the geometry preparation and publication boundaries with the
//! existing shared generation work order.
use super::*;
use crate::pipeline::geometry_supervision as supervision;
use crate::pipeline::run_observation::{Fact, GeometryMode};
use crate::reconstruction::{
    geometry,
    splat_transform::geometry_culling::{self, GeometryPublication},
};

#[derive(Serialize, Deserialize)]
struct VoteReceipt {
    version: u32,
    raw_sha256: String,
    prepared_identity: String,
    votes: Option<PathBuf>,
    votes_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    candidate_identity: Option<String>,
    maximum: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skipped_failure: Option<supervision::MogeFailure>,
}

type FinishedGeometry = (
    PathBuf,
    ProjectOutput,
    Option<GeometryPublication>,
    Option<String>,
);

fn load_vote_receipt(
    root: &Path,
    path: &Path,
    raw: &supervision::FrozenRaw,
    prepared: &str,
    version: u32,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Option<VoteReceipt>> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| geometry::invalid("Vote receipt outside project"))?;
    supervision::owned(root, relative)?;
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if let Ok(saved) = serde_json::from_slice::<VoteReceipt>(&bytes) {
        if saved.version == version
            && saved.raw_sha256 == raw.sha256
            && saved.prepared_identity == prepared
        {
            match (&saved.votes, &saved.votes_sha256) {
                (None, None)
                    if saved.maximum == 0
                        && saved.skipped_failure.as_ref().is_none_or(|f| {
                            f.kind == supervision::MogeFailureKind::GeometryComputeFailed
                                && !f.detail.is_empty()
                                && saved.candidate_identity.is_none()
                        }) =>
                {
                    return Ok(Some(saved))
                }
                (Some(relative), Some(expected))
                    if saved.skipped_failure.is_none()
                        && (version == 1
                            || saved.candidate_identity.as_ref().is_some_and(|s| {
                                s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit())
                            })) =>
                {
                    let votes = supervision::owned(root, relative)?;
                    match votes.metadata() {
                        Ok(meta)
                            if meta.is_file()
                                && raw
                                    .output
                                    .splat_count
                                    .checked_mul(geometry_culling::RECORD_BYTES as u64)
                                    == Some(meta.len()) =>
                        {
                            if crate::video::panorama::fingerprint_cancellable(&votes, cancel)?
                                == *expected
                            {
                                return Ok(Some(saved));
                            }
                        }
                        Ok(_) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e.into()),
                    }
                }
                _ => {}
            }
        }
    }
    // The raw receipt is already durable and there is no publication yet.
    // A stale vote cache is disposable, but preserve its files and receipt.
    geometry::cancelled(cancel)?;
    std::fs::rename(
        path,
        path.with_extension(format!("invalid-{}.json", uuid::Uuid::new_v4())),
    )?;
    Ok(None)
}

impl PipelineRunner {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn select_geometry_training_dataset(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        state: &mut PipelineStateFile,
        base: &super::input_dataset::Dataset,
        model: &Path,
        quality: Quality,
        records: &[crate::pipeline::reshoot::PanoramaFrameRecord],
        names: &[String],
    ) -> Result<Option<super::input_dataset::Dataset>> {
        let choice = state
            .generation_policy
            .and_then(|policy| policy.geometry_assistance_enabled);
        if choice == Some(false) {
            self.process_manager
                .observe_fact(Fact::Mode(GeometryMode::Off, None));
            // Nothing from MoGe is needed to choose the regular dataset. The
            // shared Brush startup will bind an explicit off flag if supported.
            return Ok(None);
        }
        if state
            .brush_training
            .geometry
            .as_ref()
            .is_some_and(|g| g.rgb_fallback.is_some())
        {
            Box::pin(self.resume_rgb_fallback(manager, paths, state, base)).await?;
            return Ok(None);
        }
        if state.brush_training.geometry.is_none() {
            let requested = state.configuration.as_ref().and_then(|c| c.geometry);
            let alpha = if choice == Some(true) {
                let paths = paths.clone();
                let state = state.clone();
                let cancel = self.process_manager.child_token();
                Some(
                    supervision::blocking(move || {
                        super::inputs_runner::collection_has_alpha_channel(&paths, &state, &cancel)
                    })
                    .await?,
                )
            } else {
                None
            };
            state.brush_training.geometry = {
                let requested = if let Some(alpha) = alpha {
                    let config = supervision::assistance_config(requested)?;
                    // Admission already verified resources. Resolve and prepare
                    // revalidate the actual runtime with this run's cancellation
                    // token; do not start a separate, uncancellable probe here.
                    Some(if alpha { config.normals_only() } else { config })
                } else {
                    requested
                };
                let (mut resolved, failure) = supervision::resolve(
                    requested,
                    &self.engines,
                    self.resolved_hardware()
                        .as_ref()
                        .or(state.resolved_hardware.as_ref()),
                    &self.process_manager,
                    &paths.logs,
                    state
                        .brush_training
                        .capability_route
                        .as_ref()
                        .or(self.geometry_admission.as_ref()),
                    &self.geometry_probe,
                )
                .await?;
                if let Some(alpha) = alpha {
                    let geometry = resolved.as_mut().filter(|g| g.active()).ok_or_else(|| {
                        SplatError::GeometryUnavailable {
                            detail: "Saved geometry assistance is unavailable".into(),
                        }
                    })?;
                    geometry.alpha_channel_restricted = Some(alpha);
                    if alpha {
                        supervision::log(
                            &paths.logs.join("geometry.log"),
                            "geometry mode=normals_only reason=alpha_channel",
                        );
                    }
                }
                if let Some(failure) = failure {
                    let recipe =
                        resolved.ok_or_else(|| geometry::invalid("Missing probe recipe"))?;
                    state.brush_training.geometry = Some(recipe);
                    state.brush_training.capability_route = None;
                    Box::pin(self.disable_moge(manager, paths, state, base, None, failure)).await?;
                    return Ok(None);
                }
                resolved
            };
            state.brush_training.capability_route = None;
            manager
                .write_state_for_training(&paths.state, state)
                .await?;
        }
        let Some(mut checkpoint) = state.brush_training.geometry.clone() else {
            self.process_manager
                .observe_fact(Fact::Mode(GeometryMode::Off, None));
            return Ok(None);
        };
        self.process_manager.observe_fact(Fact::Mode(
            checkpoint.effective.into(),
            checkpoint.alpha_channel_restricted,
        ));
        if !checkpoint.active() {
            return Ok(None);
        }
        let frozen_recipe = checkpoint.prepared.is_some()
            || (state
                .generation_policy
                .is_some_and(|p| p.uses_registered_training_resolution())
                && (state.brush_training.resolved.is_some()
                    || state.brush_training.initial_resolved.is_some()));
        let base_path = base.path.join("sparse/0");
        let base_model = supervision::blocking(move || {
            crate::reconstruction::direct_input::read_model(&base_path)
        })
        .await?;
        if base_model
            .cameras
            .iter()
            .any(|c| !matches!(c.model_id, 0 | 1 | 2 | 3 | 4 | 6))
        {
            if frozen_recipe || choice == Some(true) {
                return Err(SplatError::Process(
                    "Saved geometry camera mapping changed".into(),
                ));
            }
            checkpoint.effective = checkpoint.effective.disabled();
            checkpoint.reason = Some("unsupported_training_camera".into());
            self.process_manager.observe_fact(Fact::Mode(
                GeometryMode::Off,
                checkpoint.alpha_channel_restricted,
            ));
            state.brush_training.geometry = Some(checkpoint);
            manager
                .write_state_for_training(&paths.state, state)
                .await?;
            supervision::log(
                &paths.logs.join("geometry.log"),
                "geometry disabled: unsupported training camera",
            );
            return Ok(None);
        }
        // Retain the base artifact identity. Select the actual pinhole views
        // before resolving a new training recipe; no depth/free-space work is
        // allowed to guess the eventual Brush load resolution.
        let mut derived_paths = paths.clone();
        derived_paths.brush = paths.brush.join("geometry");
        derived_paths.work = paths.work.join("geometry-training-preparation");
        tokio::fs::create_dir_all(&derived_paths.work).await?;
        let native = base_model
            .cameras
            .iter()
            .all(|c| matches!(c.model_id, 0 | 1));
        let derived = Box::pin(self.prepare_input_dataset(
            &derived_paths,
            model,
            quality,
            records,
            names,
            Some(native),
            if frozen_recipe && super::moge_fallback::protects_base(state) {
                super::input_dataset::DatasetReuse::Frozen
            } else {
                super::input_dataset::DatasetReuse::Normal
            },
            super::input_dataset::UndistortionScope::Geometry,
        ))
        .await?;
        let converted_path = derived.path.join("sparse/0");
        let converted = supervision::blocking(move || {
            crate::reconstruction::direct_input::read_model(&converted_path)
        })
        .await?;
        if converted
            .cameras
            .iter()
            .any(|c| !matches!(c.model_id, 0 | 1))
        {
            if frozen_recipe || choice == Some(true) {
                return Err(SplatError::Process(
                    "Saved geometry camera mapping changed".into(),
                ));
            }
            checkpoint.effective = checkpoint.effective.disabled();
            checkpoint.reason = Some("unsupported_derived_camera".into());
            self.process_manager.observe_fact(Fact::Mode(
                GeometryMode::Off,
                checkpoint.alpha_channel_restricted,
            ));
            state.brush_training.geometry = Some(checkpoint);
            manager
                .write_state_for_training(&paths.state, state)
                .await?;
            return Ok(None);
        }
        // A proven projection repair can remove every ordinary observation
        // while retaining the authoritative initialization points. Only when
        // the separately validated ordinary dataset still has usable tracks
        // is this an auxiliary-only preparation failure.
        if !derived.has_erp
            && derived
                .undistortion_repair
                .as_ref()
                .is_some_and(|receipt| receipt.repair.remaining_tracked_points == 0)
            && converted.points.iter().all(|point| point.track.is_empty())
            && base_model
                .points
                .iter()
                .any(|point| !point.track.is_empty())
        {
            Box::pin(self.disable_moge(
                manager,
                paths,
                state,
                base,
                None,
                supervision::MogeFailure {
                    kind: supervision::MogeFailureKind::DerivedGeometryUnavailable,
                    detail: "No usable auxiliary tracks after verified projection repair".into(),
                },
            ))
            .await?;
            return Ok(None);
        }
        Ok(Some(derived))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn prepare_geometry_training(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        state: &mut PipelineStateFile,
        base: &super::input_dataset::Dataset,
        derived: &super::input_dataset::Dataset,
        authority: &Path,
        max_resolution: u32,
        verify_saved_budget: bool,
    ) -> Result<Option<supervision::MogeFailure>> {
        let strict_raster = state
            .generation_policy
            .is_some_and(|policy| policy.uses_registered_training_resolution());
        let base_identity = read_training_dataset_identity(&base.path).await?;
        let mut checkpoint = state
            .brush_training
            .geometry
            .clone()
            .filter(|checkpoint| checkpoint.active())
            .ok_or_else(|| geometry::invalid("Missing selected geometry training recipe"))?;
        let mut compute = crate::pipeline::geometry_compute::Context::resolve(
            &self.engines,
            self.resolved_hardware()
                .or_else(|| state.resolved_hardware.clone()),
            &paths.project,
            &checkpoint,
        )
        .await;
        checkpoint
            .relocate_manifest(
                compute.resource_manifest.as_deref(),
                &self.process_manager.child_token(),
            )
            .await?;
        compute.policy = state.generation_policy.and_then(|p| p.geometry_view_policy);
        self.events.training_substage("trainingPreparation");
        let prepared = match Box::pin(supervision::prepare(
            &checkpoint,
            &paths.project,
            &derived.path,
            base_identity.clone(),
            // Rig views already carry directly transferred, per-eye measured
            // tracks. The legacy six-face anchor table does not describe them.
            (derived.has_erp
                && checkpoint.effective.needs_calibration()
                && state.inputs.as_ref().is_none_or(|c| c.insv_rig.is_none()))
            .then(|| geometry::erp::Source {
                model: authority.to_owned(),
                manifest: paths
                    .work
                    .join("geometry-training-preparation/panorama-training/manifest.json"),
            }),
            supervision::CalibrationPolicy::for_inputs(state.inputs.as_ref(), checkpoint.effective),
            max_resolution,
            &paths.logs,
            &self.process_manager,
            Some(&self.events),
            strict_raster,
            &compute,
            &self.geometry_probe,
        ))
        .await?
        {
            supervision::Preparation::Ready(value) => value,
            supervision::Preparation::Isolated(failure) => return Ok(Some(failure)),
            supervision::Preparation::CpuRequired { reason, detail } => {
                // GPU->CPU selection belongs to the preflight, not to
                // a potentially expensive reconstruction/training run.
                if let Some(hardware) = state.resolved_hardware.as_ref() {
                    supervision::capability::invalidate(&hardware.selection);
                }
                return Ok(Some(supervision::MogeFailure {
                    kind: supervision::MogeFailureKind::InferenceFailed,
                    detail: format!("WebGPU runtime computation failed: {reason}\n{detail}"),
                }));
            }
        };
        // A resumed v8 recipe may have been frozen before its first inference
        // receipt, or a disposable geometry cache may have been rebuilt. A
        // different raster/Alpha/track measurement cannot inherit the frozen
        // pixel ceiling. Only rescan in that case, not on normal cache hits or
        // the first invocation (which just measured the selected dataset).
        if strict_raster
            && verify_saved_budget
            && (!derived.has_erp
                || state
                    .brush_training
                    .fine_splat_budget
                    .is_some_and(|b| b.current.is_some()))
            && checkpoint.prepared.as_ref() != Some(&prepared)
        {
            let saved = state
                .brush_training
                .fine_splat_budget
                .ok_or_else(|| geometry::invalid("Missing saved geometry Splat budget"))?;
            let root = derived.path.clone();
            let quality = state.preset;
            let cancel = self.process_manager.child_token();
            let input = crate::pipeline::splat_budget::BudgetInput {
                project: paths.project.clone(),
                authority: authority.to_owned(),
                dataset: root.clone(),
                has_erp: derived.has_erp,
                quality,
                max_resolution,
                proven_opaque: state.actual_transparency == Some(false),
                external_input: state
                    .inputs
                    .as_ref()
                    .is_some_and(|i| i.imported_reconstruction),
                memory_mib: saved
                    .current
                    .and_then(|d| d.protection)
                    .and_then(|p| p.memory_mib),
            };
            let actual = supervision::blocking(move || {
                if saved.current.is_some() {
                    crate::pipeline::splat_budget::calculate_current(&input, &cancel)
                } else {
                    crate::pipeline::splat_budget::calculate_for_quality(
                        &root.join("sparse/0"),
                        &root.join("images"),
                        quality,
                        max_resolution,
                        &cancel,
                    )
                }
            })
            .await?;
            if !saved.matches_measurement(actual, quality, max_resolution)? {
                return Err(geometry::invalid(
                    "Saved Splat budget no longer matches the geometry training dataset",
                ));
            }
        }
        checkpoint.prepared = Some(prepared);
        state.brush_training.geometry = Some(checkpoint);
        manager
            .write_state_for_training(&paths.state, state)
            .await?;
        self.events.send(
            PipelineStage::TrainingSplats,
            Some(PipelineEngine::System),
            EventKind::Log,
            EventLevel::Info,
            None,
            true,
            "几何训练数据准备完成",
            None,
            None,
            None,
        );
        Ok(None)
    }

    /// Checkpoint the validated Brush output before any postprocessing or
    /// downstream manifest collection. This also protects against a failure
    /// while saving the later publication inputs.
    pub(super) async fn freeze_geometry_raw(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        state: &mut PipelineStateFile,
        candidate: &Path,
        output: &ProjectOutput,
    ) -> Result<Option<supervision::FrozenRaw>> {
        let Some(checkpoint) = state
            .brush_training
            .geometry
            .as_ref()
            .filter(|g| g.effective.post_cull)
        else {
            return Ok(None);
        };
        if let Some(raw) = checkpoint.raw.clone() {
            return Ok(Some(raw));
        }
        let cancel = self.process_manager.child_token();
        let log_path = paths.logs.join("geometry.log");
        let raw = {
            let (info, _, sha) = super::reshoot_runner::validate_ply(candidate, &cancel).await?;
            if info.splat_count != output.splat_count || info.file_size != output.file_size {
                return Err(SplatError::Process(
                    "Geometry raw candidate output changed".into(),
                ));
            }
            let relative = PathBuf::from("work/geometry-results")
                .join(&sha)
                .join("original.ply");
            let path = supervision::owned(&paths.project, &relative)?;
            tokio::fs::create_dir_all(path.parent().unwrap()).await?;
            if !tokio::fs::try_exists(&path).await? {
                let temp = path.with_extension(format!("partial-{}", uuid::Uuid::new_v4()));
                tokio::fs::copy(candidate, &temp).await?;
                tokio::fs::OpenOptions::new()
                    .write(true)
                    .open(&temp)
                    .await?
                    .sync_all()
                    .await?;
                if supervision::hash(&temp, &cancel).await? != sha {
                    return Err(SplatError::Process("Geometry raw copy mismatch".into()));
                }
                // These are same-directory immutable artifacts. The standard
                // rename supports Windows verbatim/long paths and never uses
                // the large-file encrypted-directory copy-overwrite fallback.
                tokio::fs::rename(&temp, &path).await?;
            }
            if supervision::hash(&path, &cancel).await? != sha {
                return Err(SplatError::Process(
                    "Geometry frozen source mismatch".into(),
                ));
            }
            self.ensure_reshoot_candidate_connection(paths, state, sha.clone())
                .await?;
            let raw = supervision::FrozenRaw {
                relative_path: relative,
                sha256: sha,
                recipe_identity: crate::pipeline::artifacts::candidate_recipe_identity(state)?,
                output: output.clone(),
                connection_proof: state
                    .reshoot
                    .as_ref()
                    .and_then(|r| r.connection_proof.clone()),
            };
            state.brush_training.geometry.as_mut().unwrap().raw = Some(raw.clone());
            state.validated_output = Some(output.clone());
            // The raw receipt is durable before any expensive voting or filtering.
            manager
                .write_state_for_training(&paths.state, state)
                .await?;
            supervision::log(
                &log_path,
                format!("raw_frozen splats={}", output.splat_count),
            );
            #[cfg(feature = "e2e")]
            crate::testing::lifecycle::at(
                &paths.project,
                None,
                "geometryRaw",
                "checkpoint",
                serde_json::json!({"sha256":raw.sha256,"splats":output.splat_count}),
            )
            .await?;
            raw
        };
        Ok(Some(raw))
    }

    pub(super) async fn finish_geometry(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        state: &mut PipelineStateFile,
        candidate: &Path,
        output: ProjectOutput,
    ) -> Result<FinishedGeometry> {
        if !state
            .brush_training
            .geometry
            .as_ref()
            .is_some_and(|g| g.effective.post_cull)
        {
            return Ok((candidate.to_owned(), output, None, None));
        }
        let cancel = self.process_manager.child_token();
        let checking = super::application_activity::ApplicationActivity::begin_logged(
            &self.events,
            PipelineStage::Exporting,
            &cancel,
            "正在检查可复用结果",
            None,
        );
        let Some(raw) = self
            .freeze_geometry_raw(manager, paths, state, candidate, &output)
            .await?
        else {
            return Ok((candidate.to_owned(), output, None, None));
        };
        let checkpoint = state
            .brush_training
            .geometry
            .clone()
            .expect("geometry raw receipt belongs to checkpoint");
        let log_path = paths.logs.join("geometry.log");
        let original = supervision::owned(&paths.project, &raw.relative_path)?;
        if raw.recipe_identity != crate::pipeline::artifacts::candidate_recipe_identity(state)?
            || supervision::hash(&original, &cancel).await? != raw.sha256
        {
            return Err(SplatError::Process(
                "Geometry raw provenance mismatch".into(),
            ));
        }
        let prepared = checkpoint.prepared.as_ref().ok_or_else(|| {
            SplatError::Process("Missing geometry evidence for completed training".into())
        })?;
        if prepared.view_policy != state.generation_policy.and_then(|p| p.geometry_view_policy) {
            return Err(geometry::invalid(
                "Geometry scheduling policy differs from saved training evidence",
            ));
        }
        let dataset = prepared
            .verify_async(
                &paths.project,
                checkpoint.effective,
                &cancel,
                state
                    .generation_policy
                    .is_some_and(|p| p.uses_registered_training_resolution()),
            )
            .await?;
        let version = ooo_splat_inference::geometry_schedule::record_version(prepared.view_policy);
        let prep_identity = ooo_splat_inference::identity(prepared)
            .map_err(|e| SplatError::Process(e.to_string()))?;
        let result_dir = original.parent().unwrap();
        let receipt_path = result_dir.join("vote-receipt.json");
        let saved = {
            let (root, path, raw, prepared, token) = (
                paths.project.clone(),
                receipt_path.clone(),
                raw.clone(),
                prep_identity.clone(),
                cancel.clone(),
            );
            supervision::blocking(move || {
                load_vote_receipt(&root, &path, &raw, &prepared, version, &token)
            })
            .await?
        };
        let receipt = if let Some(saved) = saved {
            checking.log("复用已完成的空域投票".into());
            drop(checking);
            saved
        } else {
            drop(checking);
            let activity = Arc::new(
                super::application_activity::ApplicationActivity::begin_logged(
                    &self.events,
                    PipelineStage::Exporting,
                    &cancel,
                    "正在计算多视角空域投票",
                    Some(raw.output.splat_count),
                ),
            );
            let relative = raw
                .relative_path
                .parent()
                .unwrap()
                .join(format!("votes-{}.bin", uuid::Uuid::new_v4()));
            let votes = supervision::owned(&paths.project, &relative)?;
            let started = Instant::now();
            let mut compute = crate::pipeline::geometry_compute::Context::resolve(
                &self.engines,
                self.resolved_hardware()
                    .or_else(|| state.resolved_hardware.clone()),
                &paths.project,
                &checkpoint,
            )
            .await;
            compute.policy = prepared.view_policy;
            let result = crate::pipeline::geometry_compute::votes(
                &compute,
                &paths.project,
                &dataset,
                &original,
                &raw.sha256,
                raw.output.splat_count,
                raw.output.file_size,
                &votes,
                &paths.logs,
                &self.process_manager,
                activity.clone(),
            )
            .await?;
            let (result, skipped_failure) = match result {
                Ok(value) => (value, None),
                Err(failure) => {
                    supervision::log(&log_path, format!("post_cull skipped: {}", failure.detail));
                    ((None, None, None), Some(failure))
                }
            };
            supervision::log(
                &log_path,
                format!(
                    "votes complete elapsed_ms={} maximum={:?}",
                    started.elapsed().as_millis(),
                    result.0
                ),
            );
            let saved = VoteReceipt {
                version,
                raw_sha256: raw.sha256.clone(),
                prepared_identity: prep_identity,
                votes: result.0.map(|_| relative),
                votes_sha256: result.1,
                candidate_identity: result.2,
                maximum: result.0.unwrap_or(0),
                skipped_failure,
            };
            crate::project::manager::atomic_write_json(&receipt_path, &saved).await?;
            if saved.votes.is_some() {
                activity.finish();
            }
            saved
        };
        if receipt.skipped_failure.is_some() {
            // Receipt already binds the failure to the exact prepared data
            // and raw training output. Neither recipe nor candidate changes.
            let marker = ooo_splat_inference::identity(&receipt)
                .map_err(|e| SplatError::Process(e.to_string()))?;
            return Ok((original, raw.output, None, Some(marker)));
        }
        let (Some(votes_path), Some(votes_sha256)) = (receipt.votes, receipt.votes_sha256) else {
            supervision::log(
                &log_path,
                "post_cull skipped: fewer than two reliable calibrated views",
            );
            self.events.send(
                PipelineStage::Exporting,
                Some(PipelineEngine::System),
                EventKind::Log,
                EventLevel::Info,
                None,
                true,
                "有效深度视角不足，跳过空域剔除",
                None,
                None,
                None,
            );
            return Ok((original, raw.output, None, None));
        };
        let filtering = super::application_activity::ApplicationActivity::begin_logged(
            &self.events,
            PipelineStage::Exporting,
            &cancel,
            "正在进行多视角空域剔除",
            None,
        );
        let threshold = checkpoint.effective.minimum_votes;
        let mut descriptor = GeometryPublication {
            version,
            raw_path: raw.relative_path,
            raw_sha256: raw.sha256,
            raw_count: raw.output.splat_count,
            raw_size: raw.output.file_size,
            votes_path,
            votes_sha256,
            default_threshold: threshold,
            maximum_threshold: receipt.maximum.saturating_add(1).max(threshold),
            filtered_sha256: String::new(),
        };
        let root = paths.project.clone();
        let desc = descriptor.clone();
        let source = original.clone();
        let filtered = original.with_file_name(format!("filtered-{}.ply", uuid::Uuid::new_v4()));
        let filtered_copy = filtered.clone();
        let token = cancel.clone();
        let started = Instant::now();
        let (info, filtered_sha256) = crate::presets::spawn_pipeline_blocking(move || {
            let mask = desc.mask(&root, threshold, &token)?;
            let info = geometry_culling::filter_records(&source, &filtered_copy, &mask, &token)?;
            let sha = crate::video::panorama::fingerprint_cancellable(&filtered_copy, &token)?;
            Ok::<_, SplatError>((info, sha))
        })
        .await
        .map_err(|e| SplatError::Process(e.to_string()))??;
        descriptor.filtered_sha256 = filtered_sha256;
        supervision::log(
            &log_path,
            format!(
                "post_cull complete input={} removed={} retained={} elapsed_ms={}",
                raw.output.splat_count,
                raw.output.splat_count - info.splat_count,
                info.splat_count,
                started.elapsed().as_millis()
            ),
        );
        filtering.log(format!(
            "空域剔除完成：已剔除 {} 个 Splat，保留 {} 个 Splat",
            raw.output.splat_count - info.splat_count,
            info.splat_count
        ));
        let mut output = raw.output;
        output.file_size = info.file_size;
        output.splat_count = info.splat_count;
        Ok((filtered, output, Some(descriptor), None))
    }
}

#[cfg(test)]
mod real_smoke {
    use super::*;
    #[tokio::test]
    #[ignore = "requires local MoGe/Brush resources, idle GPU, and reference stone dataset"]
    async fn real_geometry_training_and_filtering() {
        // This is a dedicated validation fixture, not a second production runner.
        // It reuses the actual data preparer and training recipe, with the same
        // registered reconstruction and held-out views as the reference experiment.
        let failed_project =
            std::env::var_os("OOOSPLAT_GEOMETRY_VALIDATION_PROJECT").map(PathBuf::from);
        let reference = failed_project.is_none().then(|| {
            PathBuf::from(
                std::env::var_os("OOOSPLAT_GEOMETRY_REFERENCE_ROOT").expect("reference experiment"),
            )
        });
        let root = PathBuf::from(
            std::env::var_os("OOOSPLAT_GEOMETRY_VALIDATION_DIR")
                .expect("fresh validation directory"),
        );
        let lock_path = crate::project::catalog::app_data_root()
            .unwrap()
            .join("generation.lock");
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(lock_path)
            .expect("existing shared generation lock");
        lock.try_lock()
            .expect("another generation is running; do not start a GPU experiment");
        std::fs::create_dir(&root).unwrap();
        let logs = root.join("logs");
        std::fs::create_dir(&logs).unwrap();
        let token = tokio_util::sync::CancellationToken::new();
        // Reuse the exact registered/undistorted views of a failed project
        // read-only, instead of preparing different photos or modifying its
        // historical recipe. The new isolated run starts with v8 defaults.
        let frozen = if let Some(project) = failed_project.as_ref() {
            let state_path = project.join("state.json");
            let bytes = std::fs::read(&state_path).unwrap();
            let state: PipelineStateFile = serde_json::from_slice(&bytes).unwrap();
            assert!(state.reconstruction_complete && !state.brush_complete);
            let checkpoint = state.brush_training.geometry.unwrap();
            let prepared = checkpoint.prepared.as_ref().unwrap();
            let dataset = prepared
                .verify_async(project, checkpoint.effective, &token, false)
                .await
                .unwrap();
            Some((dataset, checkpoint, bytes, state.resolved_hardware))
        } else {
            None
        };
        let original = frozen
            .as_ref()
            .map(|(dataset, _, _, _)| dataset.clone())
            .unwrap_or_else(|| reference.as_ref().unwrap().join("dataset"));
        let sparse = if original.join("sparse/cameras.bin").is_file() {
            original.join("sparse")
        } else {
            original.join("sparse/0")
        };
        let mut model = crate::reconstruction::direct_input::read_model(&sparse).unwrap();
        if let Some(reference) = &reference {
            let names = std::fs::read_to_string(reference.join("train-views.txt")).unwrap();
            let names = names.lines().collect::<HashSet<_>>();
            model
                .images
                .retain(|i| names.contains(i.pose.name.as_str()));
            let ids = model
                .images
                .iter()
                .map(|i| i.pose.id)
                .collect::<HashSet<_>>();
            for p in &mut model.points {
                p.track.retain(|(id, _)| ids.contains(id));
            }
        }
        let dataset = root.join("work/brush/geometry/dataset");
        std::fs::create_dir_all(dataset.join("images")).unwrap();
        for image in &model.images {
            let name = &image.pose.name;
            let dest = dataset.join("images").join(name);
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::copy(original.join("images").join(name), dest).unwrap();
        }
        model.write(&dataset.join("sparse/0")).unwrap();
        let engines = crate::engines::EnginePaths::discover(None);
        let acceleration = crate::engines::health::check_colmap_acceleration(&engines).await;
        let process = crate::process::ProcessManager::new();
        let token = process.child_token();
        let hardware = frozen
            .as_ref()
            .and_then(|(_, _, _, hardware)| hardware.as_ref());
        let geometry_config = frozen.as_ref().map_or_else(
            geometry::GeometryConfig::default,
            |(_, checkpoint, _, _)| checkpoint.effective,
        );
        let probe = supervision::RunProbe::default();
        let (checkpoint, failure) = supervision::resolve(
            Some(geometry_config),
            &engines,
            hardware,
            &process,
            &logs,
            None,
            &probe,
        )
        .await
        .unwrap();
        assert!(failure.is_none());
        let mut checkpoint = checkpoint.unwrap();
        assert!(checkpoint.active());
        assert!(checkpoint.effective.post_cull);
        if let Some((_, saved, _, _)) = &frozen {
            assert_eq!(
                checkpoint.device, saved.device,
                "validation must use the same inference device"
            );
            assert_eq!(checkpoint.effective, saved.effective);
            assert_eq!(checkpoint.resource_sha256, saved.resource_sha256);
            assert_eq!(checkpoint.brush_sha256, saved.brush_sha256);
        }
        let quality = Quality::Fast;
        let policy = crate::pipeline::generation_policy::GenerationPolicy::default();
        let max_edge = model
            .cameras
            .iter()
            .map(|c| c.width.max(c.height))
            .max()
            .unwrap() as u32;
        let memory = acceleration.usable_gpu_total_memory_mb();
        let resolution = policy.resolution(quality, memory, max_edge, max_edge, false);
        let registered =
            super::super::input_dataset::registered_training_dimensions(&model, &model).unwrap();
        let max_resolution = policy
            .collection_training_max_resolution(quality, &resolution, registered)
            .unwrap();
        let budget = crate::pipeline::splat_budget::calculate_for_quality(
            &dataset.join("sparse/0"),
            &dataset.join("images"),
            quality,
            max_resolution,
            &token,
        )
        .unwrap();
        let preset = policy
            .training_with_max_resolution(
                quality,
                memory,
                &resolution,
                model.points.len() as u64,
                model.points.len() as u64,
                Some(&budget),
                max_resolution,
            )
            .unwrap();
        std::fs::write(
            root.join("recipe.json"),
            serde_json::to_vec_pretty(&preset).unwrap(),
        )
        .unwrap();
        let started = Instant::now();
        checkpoint.prepared = Some(
            match supervision::prepare(
                &checkpoint,
                &root,
                &dataset,
                "reference-training-views".into(),
                None,
                supervision::CalibrationPolicy::Original,
                preset.preset.max_resolution,
                &logs,
                &process,
                None,
                true,
                &crate::pipeline::geometry_compute::Context::default(),
                &probe,
            )
            .await
            .unwrap()
            {
                supervision::Preparation::Ready(p) => p,
                supervision::Preparation::Isolated(failure) => {
                    panic!("Unexpected inference failure: {failure:?}")
                }
                supervision::Preparation::CpuRequired { reason, detail } => {
                    panic!("Unexpected reference backend: {reason}: {detail}")
                }
            },
        );
        let preparation_ms = started.elapsed().as_millis();
        let gpu_policy = brush::BrushGpuLaunchPolicy::from_hardware_plan(&acceleration, hardware);
        let raw_dir = root.join("raw");
        let started = Instant::now();
        let raw_candidate = brush::train(
            &engines.brush,
            &dataset,
            &raw_dir,
            brush::BrushTrainingOptions {
                storage: brush::BrushStorage::Fp32,
                oom_retry: false,
                geometry: checkpoint.cli(),
                init_sh_degree: None,
                alpha_mode: None,
                expected_mask_signature: None,
                warm: None,
                preset: preset.preset,
                panorama: false,
                log_path: logs.join("brush.log"),
                gpu_launch_policy: &gpu_policy,
            },
            &process,
            None,
        )
        .await
        .unwrap();
        let (info, _, _) = super::super::reshoot_runner::validate_ply(&raw_candidate, &token)
            .await
            .unwrap();
        let training_ms = started.elapsed().as_millis();
        let raw = raw_dir.join("final.ply");
        std::fs::copy(raw_candidate, &raw).unwrap();
        let views = geometry::views(&model).unwrap();
        let calibration: std::collections::BTreeMap<String, geometry::Calibration> =
            serde_json::from_slice(&std::fs::read(dataset.join("depth-calibration.json")).unwrap())
                .unwrap();
        let votes = root.join("votes.bin");
        let started = Instant::now();
        let maximum = geometry_culling::compute_votes(
            &raw,
            &dataset,
            &views,
            &calibration,
            &votes,
            &token,
            |a, b| eprintln!("vote {a}/{b}"),
        )
        .unwrap()
        .unwrap();
        let vote_ms = started.elapsed().as_millis();
        let mut results = vec![];
        let thresholds: &[u32] = if failed_project.is_some() {
            &[2]
        } else {
            &[2, 3, 4]
        };
        for &threshold in thresholds {
            let dir = root.join(format!("threshold-{threshold}"));
            std::fs::create_dir(&dir).unwrap();
            let mask =
                geometry_culling::mask_from_votes(&votes, info.splat_count, threshold, &token)
                    .unwrap();
            let started = Instant::now();
            let filtered =
                geometry_culling::filter_records(&raw, &dir.join("final.ply"), &mask, &token)
                    .unwrap();
            results.push(serde_json::json!({"threshold":threshold,"splats":filtered.splat_count,"filterMs":started.elapsed().as_millis()}));
        }
        std::fs::write(root.join("summary.json"),serde_json::to_vec_pretty(&serde_json::json!({"policyVersion":policy.version,"maxResolution":max_resolution,"budget":budget,"views":views.len(),"raw":info.splat_count,"preparationMs":preparation_ms,"trainingMs":training_ms,"voteMs":vote_ms,"maximumVotes":maximum,"results":results})).unwrap()).unwrap();
        if let (Some(project), Some((_, checkpoint, bytes, _))) = (failed_project, frozen) {
            assert_eq!(std::fs::read(project.join("state.json")).unwrap(), bytes);
            checkpoint
                .prepared
                .as_ref()
                .unwrap()
                .verify_async(&project, checkpoint.effective, &token, false)
                .await
                .unwrap();
        }
        drop(lock);
    }
}
