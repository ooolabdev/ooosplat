//! MCP projections of the shared geometry recipe, resource health and saved
//! publication. These are advisory/read-only; TaskService and the export
//! executor continue to own admission, validation and edits.
use super::*;
use crate::{
    pipeline::{
        generation_policy::{GenerationPolicy, DEFAULT_GEOMETRY_ASSISTANCE_ENABLED},
        geometry_supervision::{self, GeometryModelState},
        publication::{self, PublicationPhase, PublicationTransaction},
        run_observation::GeometryMode,
        runner::ReshootSourceInfo,
    },
    project::{catalog, ProjectMetadata, ProjectStatus},
    reconstruction::geometry::GeometryConfig,
    tasks::{TaskRecord, TaskStatus},
    video::{ImageSequenceInfo, VideoInfo},
};

pub(super) async fn resource_status(brush: &Path) -> Value {
    let health = geometry_supervision::poll_model_health(brush).await;
    public_resource_status(
        health.map(|health| health.state),
        geometry_supervision::bundled_resources(brush),
    )
}

fn public_resource_status(state: Option<GeometryModelState>, bundled: bool) -> Value {
    let (state, ready, detail) = match state {
        None => ("checking", None, "Verifying local geometry resources"),
        Some(GeometryModelState::NotConfigured) => (
            "not_configured",
            Some(false),
            "MoGe-2 resources are not configured for this build",
        ),
        Some(GeometryModelState::Ready) => (
            "ready",
            Some(true),
            "Static resources verified; runtime admission and actual inference are checked separately",
        ),
        Some(GeometryModelState::Invalid) => (
            "invalid",
            Some(false),
            "Local geometry resource verification failed",
        ),
    };
    // No manifest paths, fingerprints, raw resource errors or device IDs.
    json!({"default_enabled":DEFAULT_GEOMETRY_ASSISTANCE_ENABLED,"development_only":!bundled,"resources_bundled":bundled,
        "resource_state":state,"resource_ready":ready,"detail":detail})
}

pub(super) fn input_alpha(
    video: Option<&VideoInfo>,
    images: Option<&ImageSequenceInfo>,
) -> Option<bool> {
    if let Some(video) = video {
        return if video.has_alpha {
            Some(true)
        } else if video.pixel_format.is_empty() {
            None
        } else {
            Some(false)
        };
    }
    images.map(|images| images.has_alpha)
}

fn collection_alpha(values: impl IntoIterator<Item = Option<bool>>) -> Option<bool> {
    let mut result = None;
    let mut unknown = false;
    for alpha in values {
        match alpha {
            Some(true) => return Some(true),
            Some(false) => result = Some(false),
            None => unknown = true,
        }
    }
    if unknown {
        None
    } else {
        result
    }
}

fn estimated_plan(
    policy: GenerationPolicy,
    alpha: Option<bool>,
    config: Option<GeometryConfig>,
) -> (Option<GeometryMode>, Option<bool>) {
    if !policy
        .geometry_assistance_enabled
        .unwrap_or(DEFAULT_GEOMETRY_ASSISTANCE_ENABLED)
    {
        return (Some(GeometryMode::Off), None);
    }
    let mode = geometry_supervision::assistance_config(config)
        .ok()
        .and_then(|config| {
            alpha
                .map(|alpha| if alpha { config.normals_only() } else { config })
                .map(GeometryMode::from)
        });
    (mode, alpha)
}

pub(super) async fn preflight(
    brush: &Path,
    policy: GenerationPolicy,
    alphas: impl IntoIterator<Item = Option<bool>>,
    source: Option<&ReshootSourceInfo>,
) -> Value {
    let alpha = collection_alpha(
        alphas
            .into_iter()
            .chain(source.map(|s| s.source_alpha_channel)),
    );
    let requested = policy
        .geometry_assistance_enabled
        .unwrap_or(DEFAULT_GEOMETRY_ASSISTANCE_ENABLED);
    let (mode, restriction) = estimated_plan(
        policy,
        alpha,
        crate::presets::pipeline_optimization_config().geometry,
    );
    let mut status = resource_status(brush).await;
    let requires_choice = requested && status["resource_ready"] == false;
    status["requested"] = json!(requested);
    status["planned_mode"] = json!(mode);
    status["alpha_restricted"] = json!(restriction);
    status["view_policy"] = json!(policy.geometry_view_policy);
    status["plan_is_estimate"] = json!(true);
    status["requires_confirmation_to_disable"] = json!(requires_choice);
    status
}

pub(super) async fn describe_unavailable(brush: &Path, creating: bool, error: &mut ServiceError) {
    if error.code != "GEOMETRY_UNAVAILABLE" {
        return;
    }
    let details = error.details.get_or_insert_with(|| json!({}));
    if let Some(details) = details.as_object_mut() {
        details.insert("geometry_assistance".into(), json!({
            "resources": resource_status(brush).await,
            "requires_user_confirmation": creating,
            "requires_new_preflight": creating,
            "saved_policy_unchanged": true,
            "suggested_generation_policy": if creating { json!({"geometryAssistanceEnabled":false}) } else { Value::Null },
            "detail": if creating {
                "Ask the user whether to disable geometry assistance. Only after explicit consent, set geometryAssistanceEnabled to false and inspect again."
            } else {
                "The saved task policy is unchanged. Restore compatible resources before continuing work that requires them."
            }
        }));
    }
}

/// Explicit allowlist for the externally returned checkpoint. The local
/// checkpoint contains large per-view dependency maps and resource identities.
pub(super) fn public_checkpoint(raw: &Value) -> Value {
    let config = serde_json::from_value::<GeometryConfig>(raw["effective"].clone())
        .ok()
        .filter(|config| config.validate().is_ok());
    let prepared = raw["prepared"].as_object().map(|_| {
        let p = &raw["prepared"];
        json!({"version":p["version"].as_u64(),"maxResolution":p["maxResolution"].as_u64(),
            "viewPolicy":serde_json::from_value::<ooo_splat_inference::geometry_schedule::Policy>(p["viewPolicy"].clone()).ok()})
    });
    let candidate = raw["raw"]["output"].as_object().map(|_| {
        let out = &raw["raw"]["output"];
        json!({"output":{"splatCount":out["splatCount"].as_u64(),"fileSize":out["fileSize"].as_u64()}})
    });
    let reason = raw["reason"].as_str().filter(|code| {
        matches!(
            *code,
            "legacy_or_unverified_runtime"
                | "webgpu_adapter_unconfirmed"
                | "webgpu_adapter_unavailable"
                | "webgpu_unsupported_operator"
                | "webgpu_no_gpu_compute"
                | "webgpu_dxc_compile_failed"
                | "webgpu_device_factory_unavailable"
                | "webgpu_probe_fail_fast"
                | "webgpu_preflight_timeout"
                | "webgpu_probe_timeout"
                | "webgpu_preflight_start"
                | "webgpu_preflight_output"
                | "webgpu_preflight_capacity"
                | "moge_probe_failed"
                | "moge_probe_resource_exhausted"
                | "moge_inference_failed"
                | "geometry_compute_failed"
                | "derived_geometry_unavailable"
        )
    });
    json!({"effective":config,"mode":config.map(GeometryMode::from),
        "alphaChannelRestricted":raw["alphaChannelRestricted"].as_bool(),"reason":reason,
        "prepared":prepared,"raw":candidate})
}

fn culling_summary(
    transaction: &PublicationTransaction,
    metadata: &ProjectMetadata,
    result: &Value,
) -> Option<Value> {
    let g = transaction.identity.geometry.as_ref()?;
    let output = metadata.output.as_ref()?;
    if metadata.status != ProjectStatus::Completed
        || metadata.imported.is_some()
        || metadata.model != "final.ply"
        || !matches!(
            transaction.phase,
            PublicationPhase::Committed
                | PublicationPhase::ProjectViewsReconciled
                | PublicationPhase::Reconciled
        )
        || !matches!(g.version, 1 | 2)
        || transaction.output_sha256.as_deref() != Some(transaction.candidate_sha256.as_str())
        || g.filtered_sha256 != transaction.candidate_sha256
        || g.raw_count == 0
        || g.default_threshold < 2
        || !g.allows_edit_threshold(g.default_threshold)
        || output.splat_count != transaction.output.splat_count
        || output.file_size != transaction.output.file_size
        || result["splatCount"].as_u64() != Some(output.splat_count)
        || result["fileSize"].as_u64() != Some(output.file_size)
        || (metadata.editing.source_splat_count != 0
            && metadata.editing.source_splat_count != g.raw_count)
    {
        return None;
    }
    let threshold = metadata
        .editing
        .culling_threshold
        .unwrap_or(g.default_threshold);
    if !g.allows_edit_threshold(threshold) {
        return None;
    }
    // This is a recorded publication, not a fresh verification of the raw
    // Gaussian/vote files, nor an estimate of the edited/exported point count.
    Some(
        json!({"raw_splat_count":g.raw_count,"published_splat_count":output.splat_count,
        "published_removed_splats":g.raw_count.checked_sub(output.splat_count)?,
        "default_strength":g.maximum_threshold.checked_sub(g.default_threshold)?,
        "saved_strength":g.maximum_threshold.checked_sub(threshold)?,
        "maximum_strength":g.maximum_threshold.checked_sub(1)?,
        "edit_revision":metadata.editing.revision}),
    )
}

pub(super) async fn recorded_culling(task: &TaskRecord) -> Option<Value> {
    if task.status != TaskStatus::Completed || task.project_deleted {
        return None;
    }
    let project = task.project_id?;
    let root = catalog::registered_project_path(project).await.ok()?;
    let bound = task.project_path.as_ref()?;
    if root.canonicalize().ok()? != bound.canonicalize().ok()? {
        return None;
    }
    geometry_supervision::owned(&root, Path::new("project.json")).ok()?;
    let metadata = catalog::read_project_metadata_at(&root, project)
        .await
        .ok()?;
    let transaction = geometry_supervision::owned(
        &root,
        &Path::new("work").join(publication::TRANSACTION_FILE_NAME),
    )
    .ok()?;
    let transaction = publication::load_transaction(&root, &transaction)
        .await
        .ok()??;
    culling_summary(&transaction, &metadata, task.result.as_ref()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_and_estimated_recipe_distinguish_unknown_from_off() {
        for (state, label, ready) in [
            (None, "checking", Value::Null),
            (Some(GeometryModelState::Ready), "ready", json!(true)),
            (
                Some(GeometryModelState::NotConfigured),
                "not_configured",
                json!(false),
            ),
            (Some(GeometryModelState::Invalid), "invalid", json!(false)),
        ] {
            let status = public_resource_status(state, false);
            assert_eq!(status["resource_state"], label);
            assert_eq!(status["resource_ready"], ready);
            assert_eq!(status["resources_bundled"], false);
            assert_eq!(status["default_enabled"], false);
            let installed = public_resource_status(state, true);
            assert_eq!(installed["development_only"], false);
            assert_eq!(installed["resources_bundled"], true);
            assert_eq!(installed["resource_ready"], ready);
        }
        let default_policy = GenerationPolicy::default().for_new_task();
        let config = Some(GeometryConfig::default());
        for alpha in [None, Some(false), Some(true)] {
            assert_eq!(
                estimated_plan(default_policy, alpha, config),
                (Some(GeometryMode::Off), None)
            );
        }
        let policy = GenerationPolicy {
            geometry_assistance_enabled: Some(true),
            ..Default::default()
        }
        .for_new_task();
        for (inputs, mode, restricted) in [
            (vec![Some(false)], Some(GeometryMode::Full), Some(false)),
            (
                vec![Some(false), Some(true)],
                Some(GeometryMode::NormalsOnly),
                Some(true),
            ),
            (vec![Some(false), None], None, None),
            (
                vec![None, Some(true)],
                Some(GeometryMode::NormalsOnly),
                Some(true),
            ),
        ] {
            assert_eq!(
                estimated_plan(policy, collection_alpha(inputs), config),
                (mode, restricted)
            );
        }
        assert_eq!(
            estimated_plan(
                GenerationPolicy {
                    geometry_assistance_enabled: Some(false),
                    ..policy
                },
                Some(true),
                config
            ),
            (Some(GeometryMode::Off), None)
        );
        assert_eq!(
            estimated_plan(policy, Some(false), None),
            (None, Some(false))
        );
    }

    #[test]
    fn public_checkpoint_reports_only_exact_probe_codes() {
        for reason in [
            "webgpu_preflight_timeout",
            "webgpu_probe_timeout",
            "webgpu_preflight_start",
            "webgpu_preflight_output",
            "webgpu_preflight_capacity",
            "moge_probe_resource_exhausted",
        ] {
            assert_eq!(
                public_checkpoint(&json!({"reason":reason}))["reason"],
                reason
            );
            assert!(
                public_checkpoint(&json!({"reason":format!("{reason}: PRIVATE")}))["reason"]
                    .is_null()
            );
        }
        for reason in [
            "webgpu_preflight_timeout: PRIVATE",
            "preflight_timeout",
            "webgpu_preflight_unknown",
            "webgpu_preflight_device",
            "webgpu_preflight_unconfirmed",
        ] {
            assert!(public_checkpoint(&json!({"reason":reason}))["reason"].is_null());
        }
    }

    #[test]
    fn public_checkpoint_keeps_recipe_without_resource_or_per_view_identities() {
        let raw = json!({"effective":GeometryConfig::default().normals_only(),"alphaChannelRestricted":true,
            "resourceManifest":"PRIVATE_MANIFEST","resourceSha256":"PRIVATE_RESOURCE_HASH","brushSha256":"PRIVATE_BRUSH_HASH",
            "device":{"kind":"webgpu","index":3},"reason":"PRIVATE_REASON",
            "prepared":{"version":3,"viewPolicy":"bounded64V2","maxResolution":1200,"datasetRelative":"PRIVATE_DATASET","baseIdentity":"PRIVATE_BASE","files":{"PRIVATE_FRAME":"PRIVATE_FILE_HASH"}},
            "raw":{"relativePath":"PRIVATE_RAW","sha256":"PRIVATE_RAW_HASH","recipeIdentity":"PRIVATE_RECIPE","output":{"finalPly":"PRIVATE_PLY","splatCount":120,"fileSize":256},"connectionProof":{"sourceIdentity":"PRIVATE_SOURCE"}}
        });
        let public = snake(public_checkpoint(&raw));
        assert!(!public.to_string().contains("PRIVATE"));
        assert_eq!(public["mode"], "normals_only");
        assert_eq!(public["alpha_channel_restricted"], true);
        assert_eq!(public["effective"]["orientation"], true);
        assert_eq!(public["effective"]["free_space"], false);
        assert_eq!(public["prepared"]["view_policy"], "bounded64V2");
        assert_eq!(public["raw"]["output"]["splat_count"], 120);
    }

    #[test]
    fn saved_culling_summary_uses_committed_defaults_and_saved_strength() {
        use crate::pipeline::publication::PublicationIdentity;
        use crate::project::{GaussianEditing, ProjectOutput};
        use crate::reconstruction::splat_transform::geometry_culling::GeometryPublication;
        let output = ProjectOutput {
            splat_count: 90,
            file_size: 2048,
            ..Default::default()
        };
        let digest = "a".repeat(64);
        let mut tx = PublicationTransaction {
            version: publication::PUBLICATION_VERSION,
            transaction_id: Uuid::new_v4(),
            identity: PublicationIdentity {
                attempt_id: "fixture".into(),
                geometry: Some(GeometryPublication {
                    version: 2,
                    raw_path: "work/PRIVATE_RAW".into(),
                    raw_sha256: "PRIVATE_HASH".into(),
                    raw_count: 100,
                    raw_size: 4096,
                    votes_path: "work/PRIVATE_VOTES".into(),
                    votes_sha256: "PRIVATE_VOTE_HASH".into(),
                    default_threshold: 3,
                    maximum_threshold: 6,
                    filtered_sha256: digest.clone(),
                }),
                ..Default::default()
            },
            phase: PublicationPhase::Reconciled,
            candidate_relative_path: "work/candidate.ply".into(),
            destination_relative_path: "final.ply".into(),
            candidate_sha256: digest.clone(),
            output_sha256: Some(digest),
            output: output.clone(),
            started_at: chrono::Utc::now(),
            committed_at: Some(chrono::Utc::now()),
            project_views_reconciled_at: None,
            reconciled_at: None,
        };
        let mut metadata = ProjectMetadata {
            status: ProjectStatus::Completed,
            model: "final.ply".into(),
            output: Some(output.clone()),
            editing: GaussianEditing {
                source_splat_count: 100,
                revision: 4,
                ..Default::default()
            },
            ..Default::default()
        };
        let result = serde_json::to_value(&output).unwrap();
        let info = culling_summary(&tx, &metadata, &result).unwrap();
        assert_eq!(
            info,
            json!({"raw_splat_count":100,"published_splat_count":90,"published_removed_splats":10,"default_strength":3,"saved_strength":3,"maximum_strength":5,"edit_revision":4})
        );
        metadata.editing.culling_threshold = Some(1);
        assert_eq!(
            culling_summary(&tx, &metadata, &result).unwrap()["saved_strength"],
            5
        );
        metadata.editing.culling_threshold = Some(6);
        assert_eq!(
            culling_summary(&tx, &metadata, &result).unwrap()["saved_strength"],
            0
        );
        metadata.editing.culling_threshold = Some(7);
        assert!(culling_summary(&tx, &metadata, &result).is_none());
        metadata.editing.culling_threshold = None;
        assert!(
            culling_summary(&tx, &metadata, &json!({"splatCount":91,"fileSize":2048})).is_none()
        );
        tx.phase = PublicationPhase::Prepared;
        assert!(culling_summary(&tx, &metadata, &result).is_none());
        tx.phase = PublicationPhase::Reconciled;
        tx.identity.geometry = None;
        assert!(culling_summary(&tx, &metadata, &result).is_none());
    }

    #[test]
    fn saved_culling_and_manual_deletions_share_the_export_view_without_mutating_models() {
        use crate::{
            pipeline::publication::PublicationIdentity,
            project::{GaussianEditing, GaussianTransform, ProjectOutput},
            reconstruction::{
                edit_mask,
                splat_transform::{
                    self, export_view::EditedPlyView, geometry_culling, GaussianExportEdits,
                },
            },
        };
        use ooo_splat_inference::geometry_core::Votes;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir(root.join("work")).unwrap();
        let raw = root.join("work/raw.ply");
        let votes = root.join("work/votes.bin");
        let final_ply = root.join("final.ply");
        let mut bytes = b"ply\nformat binary_little_endian 1.0\nelement vertex 4\n".to_vec();
        for name in [
            "x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1",
            "scale_2", "rot_0", "rot_1", "rot_2", "rot_3",
        ] {
            bytes.extend_from_slice(format!("property float {name}\n").as_bytes());
        }
        bytes.extend_from_slice(b"end_header\n");
        for n in 0..4 {
            for value in [
                n as f32, 0.1, 2., 0.25, 0.3, 0.1, 0., -4., -4., -4., 1., 0., 0., 0.,
            ] {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        std::fs::write(&raw, &bytes).unwrap();
        let records = [
            Votes {
                empty: 3,
                surface: 0,
                independent: true,
            },
            Votes {
                empty: 0,
                surface: 0,
                independent: false,
            },
            Votes {
                empty: 1,
                surface: 0,
                independent: false,
            },
            Votes {
                empty: 3,
                surface: 1,
                independent: true,
            },
        ];
        std::fs::write(&votes, records.map(Votes::encode).concat()).unwrap();
        let token = CancellationToken::new();
        let published = geometry_culling::filter_records(&raw, &final_ply, &[1], &token).unwrap();
        assert_eq!(published.splat_count, 3);
        let sha = |path: &Path| crate::video::panorama::fingerprint(path).unwrap();
        let final_sha = sha(&final_ply);
        let raw_sha = sha(&raw);
        let descriptor = geometry_culling::GeometryPublication {
            version: 2,
            raw_path: "work/raw.ply".into(),
            raw_sha256: raw_sha.clone(),
            raw_count: 4,
            raw_size: bytes.len() as u64,
            votes_path: "work/votes.bin".into(),
            votes_sha256: sha(&votes),
            default_threshold: 2,
            maximum_threshold: 4,
            filtered_sha256: final_sha.clone(),
        };
        let tx = PublicationTransaction {
            version: publication::PUBLICATION_VERSION,
            transaction_id: Uuid::new_v4(),
            identity: PublicationIdentity {
                attempt_id: "test".into(),
                geometry: Some(descriptor),
                ..Default::default()
            },
            phase: PublicationPhase::Reconciled,
            candidate_relative_path: "work/candidate.ply".into(),
            destination_relative_path: "final.ply".into(),
            candidate_sha256: final_sha.clone(),
            output_sha256: Some(final_sha.clone()),
            output: ProjectOutput {
                final_ply: final_ply.clone(),
                file_size: published.file_size,
                splat_count: published.splat_count,
                ..Default::default()
            },
            started_at: chrono::Utc::now(),
            committed_at: Some(chrono::Utc::now()),
            project_views_reconciled_at: None,
            reconciled_at: None,
        };
        std::fs::write(
            root.join("work").join(publication::TRANSACTION_FILE_NAME),
            serde_json::to_vec(&tx).unwrap(),
        )
        .unwrap();
        let manual = edit_mask::write_mask_atomic(root, 1, 4, &[2]).unwrap();
        let manual_hash = sha(&manual);
        for (threshold, expected_mask, expected_count) in
            [(None, 3, 2), (Some(1), 7, 1), (Some(4), 2, 3)]
        {
            let editing = GaussianEditing {
                revision: 1,
                source_splat_count: 4,
                deleted_count: 1,
                culling_threshold: threshold,
                ..Default::default()
            };
            let mask = catalog::effective_edit_mask(root, editing).unwrap();
            assert_eq!(mask, [expected_mask]);
            // All four encoders consume this same already-edited virtual PLY,
            // so automatic culling is not applied again by an individual format.
            let view = EditedPlyView::open(
                &raw,
                GaussianTransform::default(),
                GaussianExportEdits {
                    crop: None,
                    deleted_mask: Some(&mask),
                },
                |_, _| {},
                || Ok(()),
            )
            .unwrap();
            assert_eq!(view.info().splat_count, expected_count);
        }
        assert_eq!(sha(&raw), raw_sha);
        assert_eq!(sha(&final_ply), final_sha);
        assert_eq!(sha(&manual), manual_hash);
        assert_eq!(
            splat_transform::geometry_culling::mask_from_versioned_votes(&votes, 4, 4, 2, &token)
                .unwrap(),
            [0]
        );
    }
}
