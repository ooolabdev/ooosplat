use std::fs;

use super::*;
use crate::{
    pipeline::publication::{self, PublicationIdentity, PublicationPhase, PublicationTransaction},
    project::{
        steps::{
            adopt_at, create_at, preview_history_artifact_ids, registered_history_ply_from,
            validate_name,
        },
        GaussianEditing, ProjectOutput,
    },
    reconstruction::{
        edit_mask::{mask_path, write_mask_atomic},
        splat_transform::geometry_culling::GeometryPublication,
    },
};
use tokio_util::sync::CancellationToken;

fn training_ply(directory: &Path, x: f32) -> (PathBuf, String) {
    fs::create_dir_all(directory).unwrap();
    let path = directory.join("final.ply");
    let mut bytes = b"ply\nformat binary_little_endian 1.0\nelement vertex 1\n".to_vec();
    for name in [
        "x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1", "scale_2",
        "rot_0", "rot_1", "rot_2", "rot_3",
    ] {
        bytes.extend_from_slice(format!("property float {name}\n").as_bytes());
    }
    bytes.extend_from_slice(b"end_header\n");
    for value in [x, 0., 0., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0.] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    fs::write(&path, bytes).unwrap();
    let digest = crate::video::panorama::fingerprint(&path).unwrap();
    (path, digest)
}

async fn standalone(base: &Path) -> (PathBuf, ProjectMetadata) {
    let index = base.join("registry/index.json");
    let metadata = create_at(
        &index,
        &base.join("projects"),
        Uuid::new_v4(),
        " 分步项目 ",
        Path::new(""),
    )
    .await
    .unwrap();
    (index, metadata)
}

#[tokio::test]
async fn standalone_is_registered_without_inventing_inputs_checkpoints_or_results() {
    let dir = crate::project::test_workspace();
    let (index, project) = standalone(dir.path()).await;
    let root = &project.project_path;
    assert!(project.is_steps_project());
    assert_eq!(project.name, "分步项目");
    assert!(project.source_path.as_os_str().is_empty());
    assert!(project.workspace_task_id.is_none() && project.output.is_none());
    assert!(!root.join("state.json").exists());
    assert!(!root.join("source").exists());
    let (_, saved, summary) = load_registered_project_summary_from(&index, project.id)
        .await
        .unwrap();
    assert!(saved.is_steps_project());
    assert_eq!(summary.task_kind, "steps");
    assert_eq!(summary.status, ProjectStatus::Interrupted);
    assert!(summary.quality.is_none() && summary.failure_message.is_none());
    assert!(summary.source_name.is_empty());
    assert!(summary.registered_ratio.is_none() && summary.points_3d.is_none());
    assert!(serde_json::to_value(&summary)
        .unwrap()
        .get("adoptedArtifactId")
        .is_none());

    // Neither an unselected candidate nor a stray generation checkpoint may
    // promote the project, even during index reconstruction after a restart.
    training_ply(root, 1.);
    let mut state = PipelineStateFile::created(Default::default());
    state.stage = PipelineStage::Completed;
    atomic_write_json(&root.join("state.json"), &state)
        .await
        .unwrap();
    fs::remove_file(&index).unwrap();
    let list = rebuild_index_at(&index, &[dir.path().join("projects")])
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, project.id);
    assert_eq!(list[0].status, ProjectStatus::Interrupted);
    assert!(list[0].completed_at.is_none() && list[0].final_ply.is_none());
    assert!(registered_final_ply_from(&index, project.id).await.is_err());
    assert!(
        validate_registered_final_ply_from(&index, &root.join("final.ply"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn names_are_display_only_and_create_never_rebinds_an_id_or_reuses_a_directory() {
    for invalid in ["", "  ", "bad\nname", "\0", &"长".repeat(129)] {
        assert!(validate_name(invalid).is_err());
    }
    let dir = crate::project::test_workspace();
    let index = dir.path().join("index.json");
    let root = dir.path().join("projects");
    let source = dir.path().join("input.mov");
    fs::write(&source, b"external").unwrap();
    let id = Uuid::new_v4();
    let project = create_at(&index, &root, id, "../外部", &source)
        .await
        .unwrap();
    assert_eq!(project.project_path.parent(), Some(root.as_path()));
    assert_eq!(project.source_path, source);
    assert_eq!(project.input_type, crate::project::ProjectInputType::Video);
    let before = fs::read(&index).unwrap();
    assert!(
        create_at(&index, &dir.path().join("new-root"), id, "另一个", &source)
            .await
            .is_err()
    );
    let occupied_id = Uuid::new_v4();
    let occupied = root.join(format!("steps-{occupied_id}"));
    fs::create_dir(&occupied).unwrap();
    fs::write(occupied.join("owner"), b"foreign").unwrap();
    assert!(create_at(&index, &root, occupied_id, "冲突", &source)
        .await
        .is_err());
    assert_eq!(fs::read(occupied.join("owner")).unwrap(), b"foreign");
    assert_eq!(fs::read(&index).unwrap(), before);

    let item = IndexedProject {
        id,
        path: project.project_path.clone(),
    };
    assert_eq!(
        deletion_targets(&item, &project).unwrap(),
        vec![project.project_path.clone()]
    );
    let mut copied = item.clone();
    copied.path = occupied.clone();
    fs::copy(
        item.path.join("project.json"),
        occupied.join("project.json"),
    )
    .unwrap();
    assert!(deletion_targets(&copied, &project).is_err());
    assert!(read_project_metadata_at(&occupied, id).await.is_err());
    assert_eq!(fs::read(&source).unwrap(), b"external");
}

#[tokio::test]
async fn registered_listing_neither_discovers_nor_prunes_or_rewrites() {
    let dir = crate::project::test_workspace();
    let absent = dir.path().join("missing/index.json");
    assert!(list_registered_projects_from(&absent)
        .await
        .unwrap()
        .is_empty());
    assert!(!absent.parent().unwrap().exists());
    let (index, project) = standalone(dir.path()).await;
    register_project_at(&index, Uuid::new_v4(), &dir.path().join("offline"))
        .await
        .unwrap();
    let other = dir.path().join("projects/unregistered");
    fs::create_dir(&other).unwrap();
    let metadata = ProjectMetadata {
        app_id: PROJECT_APP_ID.into(),
        id: Uuid::new_v4(),
        project_path: other.clone(),
        ..Default::default()
    };
    atomic_write_json(&other.join("project.json"), &metadata)
        .await
        .unwrap();
    let before = fs::read(&index).unwrap();
    let list = list_registered_projects_from(&index).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, project.id);
    assert_eq!(fs::read(&index).unwrap(), before);
    fs::write(&index, b"{").unwrap();
    assert!(list_registered_projects_from(&index).await.is_err());
    assert!(create_at(
        &index,
        &dir.path().join("projects"),
        Uuid::new_v4(),
        "test",
        Path::new("")
    )
    .await
    .is_err());
    assert_eq!(fs::read(&index).unwrap(), b"{");
}

#[tokio::test]
async fn selection_survives_reopen_and_reselection_and_only_the_current_copy_can_be_exported() {
    let dir = crate::project::test_workspace();
    let (index, project) = standalone(dir.path()).await;
    let (a, sha_a) = training_ply(&dir.path().join("a"), 1.);
    let (b, sha_b) = training_ply(&dir.path().join("b"), 2.);
    let (id, a_id, b_id) = (project.id, Uuid::new_v4(), Uuid::new_v4());
    let token = CancellationToken::new();
    adopt_at(&index, id, a_id, &a, &sha_a, &token)
        .await
        .unwrap();
    let (root, mut saved, summary) = load_registered_project_summary_from(&index, id)
        .await
        .unwrap();
    assert_eq!(summary.status, ProjectStatus::Completed);
    assert_eq!(summary.task_kind, "steps");
    assert_eq!(summary.adopted_artifact_id, Some(a_id));
    assert_eq!(
        serde_json::to_value(&summary).unwrap()["adoptedArtifactId"],
        a_id.to_string()
    );
    assert!(summary.completed_at.is_some());
    let first = summary.final_ply.unwrap();
    assert!(first.starts_with(&root));
    assert_eq!(first, saved.output.as_ref().unwrap().final_ply);
    assert_eq!(first, root.join(&saved.model));
    assert_eq!(
        first.canonicalize().unwrap(),
        registered_editable_ply_from(&index, id).await.unwrap().1
    );
    assert_eq!(
        first.canonicalize().unwrap(),
        validate_registered_final_ply_from(&index, &first)
            .await
            .unwrap()
    );
    assert!(!root.join("final.ply").exists() && !root.join("state.json").exists());
    saved.transform.scale = 2.;
    let path = root.join("project.json");
    atomic_write_json(&path, &saved).await.unwrap();
    let before = fs::read(&path).unwrap();
    adopt_at(&index, id, a_id, &a, &sha_a, &token)
        .await
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);
    adopt_at(&index, id, b_id, &b, &sha_b, &token)
        .await
        .unwrap();
    let (_, second, current) = registered_final_ply_from(&index, id).await.unwrap();
    assert_eq!(current.adopted_artifact_id(), Some(b_id));
    assert_eq!(current.completed_at, summary.completed_at);
    assert_eq!(current.transform.scale, 1.);
    assert_ne!(second, first.canonicalize().unwrap());
    assert!(validate_registered_final_ply_from(&index, &first)
        .await
        .is_err());
    fs::write(&b, b"external file changed").unwrap();
    assert_eq!(crate::video::panorama::fingerprint(&second).unwrap(), sha_b);
    assert_eq!(fs::read(&first).unwrap(), fs::read(&a).unwrap());
    adopt_at(&index, id, a_id, &a, &sha_a, &token)
        .await
        .unwrap();
    let (_, third, current) = registered_final_ply_from(&index, id).await.unwrap();
    assert_eq!(current.adopted_artifact_id(), Some(a_id));
    assert_eq!(fs::read(&third).unwrap(), fs::read(&first).unwrap());
    assert_eq!(current.completed_at, summary.completed_at);
}

#[tokio::test]
async fn preview_history_follows_publications_once_and_verifies_only_the_requested_copy() {
    let dir = crate::project::test_workspace();
    let (index, project) = standalone(dir.path()).await;
    let root = &project.project_path;
    let token = CancellationToken::new();
    let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (first, hash_a) = training_ply(&dir.path().join("a"), 1.);
    let (second, hash_b) = training_ply(&dir.path().join("b"), 2.);
    let (third, hash_c) = training_ply(&dir.path().join("c"), 3.);
    let mut latest_a = PathBuf::new();
    for (id, path, hash) in [
        (a, &first, &hash_a),
        (b, &second, &hash_b),
        (a, &first, &hash_a),
        (c, &third, &hash_c),
    ] {
        adopt_at(&index, project.id, id, path, hash, &token)
            .await
            .unwrap();
        if id == a {
            let saved = read_project_metadata_at(root, project.id).await.unwrap();
            latest_a = root.join(&saved.model);
            assert!(!preview_history_artifact_ids(root, &saved)
                .await
                .contains(&a.to_string()));
        }
    }
    let current = read_project_metadata_at(root, project.id).await.unwrap();
    let before = fs::read(root.join("project.json")).unwrap();
    // Neither an orphan version directory nor a stray generation file is
    // evidence of publication, even if both contain valid Gaussian models.
    let orphan = Uuid::new_v4();
    training_ply(&root.join(format!("model-{orphan}")), 4.);
    training_ply(root, 5.);
    assert_eq!(
        preview_history_artifact_ids(root, &current).await,
        [a.to_string(), b.to_string()]
    );
    for invalid in [
        "original".to_owned(),
        format!("pinned:{orphan}"),
        "pinned:../final.ply".to_owned(),
        "pinned:original".to_owned(),
        c.to_string(),
        orphan.to_string(),
        Uuid::nil().to_string(),
        "../final.ply".to_owned(),
        first.display().to_string(),
        String::new(),
    ] {
        assert!(registered_history_ply_from(&index, project.id, &invalid)
            .await
            .is_err());
    }
    let pinned = registered_history_ply_from(&index, project.id, &format!("pinned:{c}"))
        .await
        .unwrap();
    assert_eq!(pinned.path, root.join(&current.model));
    drop(pinned);
    let model = registered_history_ply_from(&index, project.id, &a.to_string())
        .await
        .unwrap();
    assert_eq!(model.path, latest_a);
    assert_eq!(model.info.splat_count, 1);
    drop(model);
    // A valid replacement of the same size is not the published artifact.
    fs::copy(&second, &latest_a).unwrap();
    assert!(
        registered_history_ply_from(&index, project.id, &a.to_string())
            .await
            .is_err()
    );
    assert!(
        registered_history_ply_from(&index, project.id, &b.to_string())
            .await
            .is_ok()
    );
    assert_eq!(fs::read(root.join("project.json")).unwrap(), before);
    assert!(validate_registered_final_ply_from(&index, &latest_a)
        .await
        .is_err());
}

#[tokio::test]
async fn preview_history_stops_at_foreign_corrupt_cyclic_or_redirected_snapshots() {
    let dir = crate::project::test_workspace();
    let (index, project) = standalone(dir.path()).await;
    let root = &project.project_path;
    let token = CancellationToken::new();
    let (source, hash) = training_ply(&dir.path().join("source"), 4.);
    let first = Uuid::new_v4();
    for id in [first, Uuid::new_v4()] {
        adopt_at(&index, project.id, id, &source, &hash, &token)
            .await
            .unwrap();
    }
    let current = read_project_metadata_at(root, project.id).await.unwrap();
    let backup = root
        .join(&current.model)
        .with_file_name("previous-project.json");
    let saved = fs::read(&backup).unwrap();
    let previous: ProjectMetadata = serde_json::from_slice(&saved).unwrap();
    let mut foreign = previous.clone();
    foreign.id = Uuid::new_v4();
    let mut moved = previous.clone();
    moved.project_path = dir.path().join("other");
    for invalid in [
        serde_json::to_vec(&foreign).unwrap(),
        serde_json::to_vec(&moved).unwrap(),
        serde_json::to_vec(&current).unwrap(),
        b"{".to_vec(),
    ] {
        fs::write(&backup, invalid).unwrap();
        assert!(preview_history_artifact_ids(root, &current)
            .await
            .is_empty());
        assert!(
            registered_history_ply_from(&index, project.id, &first.to_string())
                .await
                .is_err()
        );
    }
    let target = dir.path().join("foreign.json");
    fs::write(&target, &saved).unwrap();
    fs::remove_file(&backup).unwrap();
    #[cfg(windows)]
    if let Err(error) = std::os::windows::fs::symlink_file(&target, &backup) {
        if error.raw_os_error() == Some(1314) {
            return;
        }
        panic!("{error}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &backup).unwrap();
    assert!(
        registered_history_ply_from(&index, project.id, &first.to_string())
            .await
            .is_err()
    );
    fs::remove_file(&backup).unwrap();
    fs::write(&backup, saved).unwrap();
    let ply = root.join(&previous.model);
    fs::remove_file(&ply).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&source, &ply).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&source, &ply).unwrap();
    assert!(preview_history_artifact_ids(root, &current)
        .await
        .is_empty());
    assert!(
        registered_history_ply_from(&index, project.id, &first.to_string())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn preview_history_original_requires_the_committed_output_and_rejects_substitution() {
    let dir = crate::project::test_workspace();
    let index = dir.path().join("index.json");
    let root = dir.path().join("generation");
    let (candidate, _) = training_ply(&root.join("work/brush"), 7.);
    let original = root.join("final.ply");
    let transaction = root.join("work").join(publication::TRANSACTION_FILE_NAME);
    let token = CancellationToken::new();
    let published = publication::publish_candidate(
        &root,
        &transaction,
        &candidate,
        &original,
        ProjectOutput::default(),
        PublicationIdentity {
            attempt_id: "brush-0".into(),
            ..Default::default()
        },
        &token,
    )
    .await
    .unwrap();
    let project = ProjectMetadata {
        id: Uuid::new_v4(),
        app_id: PROJECT_APP_ID.into(),
        project_path: root.clone(),
        status: ProjectStatus::Completed,
        model: "final.ply".into(),
        output: Some(published.output),
        ..Default::default()
    };
    atomic_write_json(&root.join("project.json"), &project)
        .await
        .unwrap();
    register_project_at(&index, project.id, &root)
        .await
        .unwrap();
    let pinned = registered_history_ply_from(&index, project.id, "pinned:original")
        .await
        .unwrap();
    assert_eq!(pinned.path, original);
    let (other, hash) = training_ply(&dir.path().join("new"), 8.);
    adopt_at(&index, project.id, Uuid::new_v4(), &other, &hash, &token)
        .await
        .unwrap();
    let selected = read_project_metadata_at(&root, project.id).await.unwrap();
    let delayed = registered_history_ply_from(&index, project.id, "pinned:original")
        .await
        .unwrap();
    assert_eq!(delayed.path, pinned.path);
    drop((pinned, delayed));
    assert!(registered_history_ply_from(&index, project.id, "original")
        .await
        .is_ok());
    let mut uncommitted = published.transaction.clone();
    uncommitted.phase = PublicationPhase::OutputInstalled;
    let mut redirected = published.transaction.clone();
    // Identical bytes in a valid project-owned file still aren't the destination.
    redirected.destination_relative_path = redirected.candidate_relative_path.clone();
    for invalid in [uncommitted, redirected] {
        atomic_write_json(&transaction, &invalid).await.unwrap();
        assert!(preview_history_artifact_ids(&root, &selected)
            .await
            .is_empty());
        assert!(registered_history_ply_from(&index, project.id, "original")
            .await
            .is_err());
    }
    atomic_write_json(&transaction, &published.transaction)
        .await
        .unwrap();
    fs::copy(&other, &original).unwrap();
    assert!(registered_history_ply_from(&index, project.id, "original")
        .await
        .is_err());
    assert!(registered_final_ply_from(&index, project.id).await.is_ok());
}

#[tokio::test]
async fn adopting_over_a_generation_keeps_dates_recipe_publication_and_recoverable_old_edits() {
    let dir = crate::project::test_workspace();
    let index = dir.path().join("index.json");
    let root = dir.path().join("generation");
    let (original, old_hash) = training_ply(&root, 11.);
    let (candidate, hash) = training_ply(&dir.path().join("candidate"), 12.);
    let id = Uuid::new_v4();
    let artifact = Uuid::new_v4();
    let date = Utc::now() - chrono::Duration::days(42);
    let output = ProjectOutput {
        final_ply: original.clone(),
        splat_count: 1,
        file_size: original.metadata().unwrap().len(),
        input_images: 37,
        ..Default::default()
    };
    let mut project = ProjectMetadata {
        id,
        app_id: PROJECT_APP_ID.into(),
        name: "已完成".into(),
        created_at: date,
        project_path: root.clone(),
        status: ProjectStatus::Completed,
        duration_ms: Some(33_000),
        completed_at: Some(date),
        model: "final.ply".into(),
        output: Some(output.clone()),
        editing: GaussianEditing {
            revision: 1,
            source_splat_count: 1,
            deleted_count: 1,
            culling_threshold: Some(2),
            ..Default::default()
        },
        ..Default::default()
    };
    project.transform.scale = 7.;
    write_mask_atomic(&root, 1, 1, &[1]).unwrap();
    let mask = fs::read(mask_path(&root, 1)).unwrap();
    let path = root.join("project.json");
    atomic_write_json(&path, &project).await.unwrap();
    let old_project = fs::read(&path).unwrap();
    let recipe = br#"{"stage":"completed","recipe":{"steps":32768}}"#;
    fs::write(root.join("state.json"), recipe).unwrap();
    fs::create_dir(root.join("work")).unwrap();
    let transaction_path = root.join("work").join(publication::TRANSACTION_FILE_NAME);
    let transaction = PublicationTransaction {
        version: publication::PUBLICATION_VERSION,
        transaction_id: Uuid::new_v4(),
        identity: PublicationIdentity {
            attempt_id: "brush-0".into(),
            geometry: Some(GeometryPublication {
                version: 1,
                raw_path: "work/raw.ply".into(),
                raw_sha256: old_hash.clone(),
                raw_count: 1,
                raw_size: output.file_size,
                votes_path: "work/votes".into(),
                votes_sha256: "a".repeat(64),
                default_threshold: 2,
                maximum_threshold: 3,
                filtered_sha256: old_hash.clone(),
            }),
            ..Default::default()
        },
        candidate_sha256: old_hash.clone(),
        output_sha256: Some(old_hash.clone()),
        candidate_relative_path: "work/candidate.ply".into(),
        destination_relative_path: "final.ply".into(),
        phase: PublicationPhase::Reconciled,
        output: output.clone(),
        started_at: date,
        committed_at: Some(date),
        project_views_reconciled_at: Some(date),
        reconciled_at: Some(date),
    };
    atomic_write_json(&transaction_path, &transaction)
        .await
        .unwrap();
    let old_transaction = fs::read(&transaction_path).unwrap();
    assert!(geometry_publication(&root).unwrap().is_some());
    register_project_at(&index, id, &root).await.unwrap();
    adopt_at(
        &index,
        id,
        artifact,
        &candidate,
        &hash,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    let (_, model, mut loaded) = registered_editable_ply_from(&index, id).await.unwrap();
    assert_eq!(fs::read(&model).unwrap(), fs::read(&candidate).unwrap());
    assert_eq!(loaded.transform.scale, 1.);
    assert_eq!(loaded.editing.revision, 0);
    assert_eq!(effective_edit_mask(&root, loaded.editing).unwrap(), [0]);
    let mut stale = project.editing;
    stale.culling_threshold = None;
    assert!(effective_edit_mask(&root, stale).is_err());
    assert!(geometry_publication(&root).unwrap().is_none());
    assert!(culling_threshold(&root, Some(2)).is_err());
    assert_eq!(loaded.created_at, date);
    assert_eq!(loaded.completed_at, Some(date));
    assert_eq!(loaded.duration_ms, Some(33_000));
    assert_eq!(loaded.output.as_ref().unwrap().input_images, 37);
    assert!(!loaded.is_steps_project());
    assert_eq!(fs::read(root.join("state.json")).unwrap(), recipe);
    assert_eq!(fs::read(&transaction_path).unwrap(), old_transaction);
    assert_eq!(
        crate::video::panorama::fingerprint(&original).unwrap(),
        old_hash
    );
    assert!(validate_registered_final_ply_from(&index, &original)
        .await
        .is_err());
    assert_eq!(
        preview_history_artifact_ids(&root, &loaded).await,
        ["original"]
    );
    let history = registered_history_ply_from(&index, id, "original")
        .await
        .unwrap();
    assert_eq!(history.path, original);
    drop(history);
    assert_eq!(fs::read(&transaction_path).unwrap(), old_transaction);
    // Current edit cleanup cannot destroy the archived edit bitmap.
    crate::reconstruction::edit_mask::remove_edit_files(&root).unwrap();
    let version = model.parent().unwrap();
    assert_eq!(fs::read(version.join("previous.mask")).unwrap(), mask);
    assert_eq!(
        fs::read(version.join("previous-project.json")).unwrap(),
        old_project
    );

    // Simulate reconciliation of the *generation's* task after a crash.
    loaded.model = "final.ply".into();
    loaded.status = ProjectStatus::Failed;
    loaded.completed_at = Some(Utc::now());
    loaded.output = Some(output);
    loaded.output_path = Some(original);
    atomic_write_json(&path, &loaded).await.unwrap();
    let (_, restored, summary) = load_registered_project_summary_from(&index, id)
        .await
        .unwrap();
    assert_eq!(summary.task_kind, "generation");
    assert_eq!(summary.status, ProjectStatus::Completed);
    assert_eq!(summary.completed_at, Some(date));
    assert_eq!(summary.adopted_artifact_id, Some(artifact));
    assert_eq!(summary.final_ply.unwrap().canonicalize().unwrap(), model);
    assert_eq!(restored.output_path.unwrap().canonicalize().unwrap(), model);
    assert_eq!(
        restored.output.unwrap().final_ply.canonicalize().unwrap(),
        model
    );
}

#[tokio::test]
async fn cancellation_invalid_payload_and_late_metadata_changes_do_not_replace_the_last_selection()
{
    let dir = crate::project::test_workspace();
    let (index, project) = standalone(dir.path()).await;
    let id = project.id;
    let root = &project.project_path;
    let path = root.join("project.json");
    let (valid, digest) = training_ply(&dir.path().join("valid"), 1.);
    let token = CancellationToken::new();
    let first = Uuid::new_v4();
    adopt_at(&index, id, first, &valid, &digest, &token)
        .await
        .unwrap();
    let before = fs::read(&path).unwrap();
    let entries = fs::read_dir(root).unwrap().count();
    let aborted = CancellationToken::new();
    aborted.cancel();
    let second = Uuid::new_v4();
    assert!(matches!(
        adopt_at(&index, id, second, &valid, &digest, &aborted).await,
        Err(SplatError::Cancelled)
    ));
    assert!(
        adopt_at(&index, id, second, &valid, &"a".repeat(64), &token)
            .await
            .is_err()
    );
    let (bad, sha) = training_ply(&dir.path().join("bad"), f32::NAN);
    assert!(adopt_at(&index, id, second, &bad, &sha, &token)
        .await
        .is_err());
    let mut bytes = fs::read(&valid).unwrap();
    bytes.pop();
    fs::write(&bad, bytes).unwrap();
    let sha = crate::video::panorama::fingerprint(&bad).unwrap();
    assert!(adopt_at(&index, id, second, &bad, &sha, &token)
        .await
        .is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read_dir(root).unwrap().count(), entries);
    let (_, active, mut current) = registered_final_ply_from(&index, id).await.unwrap();
    assert_eq!(current.adopted_artifact_id(), Some(first));
    assert!(matches!(
        commit_step_selection(&index, &current, &before, &aborted).await,
        Err(SplatError::Cancelled)
    ));
    assert!(matches!(
        crate::project::manager::atomic_write_selection(&path, &project, &aborted).await,
        Err(SplatError::Cancelled)
    ));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read_dir(root).unwrap().count(), entries);
    current.transform.scale = 2.;
    atomic_write_json(&path, &current).await.unwrap();
    let after_edit = fs::read(&path).unwrap();
    assert!(commit_step_selection(&index, &current, &before, &token)
        .await
        .is_err());
    assert_eq!(fs::read(&path).unwrap(), after_edit);
    // A same-size, otherwise valid replacement cannot borrow the old digest.
    let (other, _) = training_ply(&dir.path().join("other"), 99.);
    fs::copy(&other, &active).unwrap();
    assert!(registered_editable_ply_from(&index, id).await.is_err());
    assert!(validate_registered_final_ply_from(&index, &active)
        .await
        .is_err());
    adopt_at(&index, id, first, &valid, &digest, &token)
        .await
        .unwrap();
    let (_, repaired, _) = registered_final_ply_from(&index, id).await.unwrap();
    assert_ne!(repaired, active);
    assert_eq!(fs::read(repaired).unwrap(), fs::read(&valid).unwrap());
}

#[tokio::test]
async fn redirected_project_or_snapshot_is_not_adoptable() {
    let dir = crate::project::test_workspace();
    let (index, project) = standalone(dir.path()).await;
    let (source, digest) = training_ply(&dir.path().join("source"), 1.);
    let redirected = dir.path().join("redirected");
    #[cfg(windows)]
    if let Err(error) = std::os::windows::fs::symlink_dir(source.parent().unwrap(), &redirected) {
        if error.raw_os_error() == Some(1314) {
            return; // Creating a link requires developer mode or a local privilege.
        }
        panic!("{error}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(source.parent().unwrap(), &redirected).unwrap();
    let result = adopt_at(
        &index,
        project.id,
        Uuid::new_v4(),
        &redirected.join("final.ply"),
        &digest,
        &CancellationToken::new(),
    )
    .await;
    assert!(result.is_err());
    assert!(read_project_metadata_at(&project.project_path, project.id)
        .await
        .unwrap()
        .adopted_artifact_id()
        .is_none());
    let alias = dir.path().join("alias");
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(project.project_path.parent().unwrap(), &alias).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(project.project_path.parent().unwrap(), &alias).unwrap();
    let mut copied = project.clone();
    copied.project_path = alias.join(project.project_path.file_name().unwrap());
    assert!(!has_project_ownership(
        &copied,
        &copied.project_path,
        copied.id
    ));
    let edits = project.project_path.join("edits");
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(source.parent().unwrap(), &edits).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(source.parent().unwrap(), &edits).unwrap();
    assert!(adopt_at(
        &index,
        project.id,
        Uuid::new_v4(),
        &source,
        &digest,
        &CancellationToken::new(),
    )
    .await
    .is_err());
    assert_eq!(
        crate::video::panorama::fingerprint(&source).unwrap(),
        digest
    );
}

#[tokio::test]
async fn an_older_generation_keeps_its_inferred_date_and_position_after_adoption() {
    let dir = crate::project::test_workspace();
    let index = dir.path().join("index.json");
    let root = dir.path().join("older");
    let (published, _) = training_ply(&root.join("output"), 1.);
    let old_date = std::time::SystemTime::now() - std::time::Duration::from_secs(7 * 86_400);
    fs::File::options()
        .write(true)
        .open(&published)
        .unwrap()
        .set_modified(old_date)
        .unwrap();
    let old = ProjectMetadata {
        id: Uuid::new_v4(),
        project_path: root.clone(),
        app_id: PROJECT_APP_ID.into(),
        created_at: Utc::now() - chrono::Duration::days(8),
        model: "final.ply".into(),
        status: ProjectStatus::Completed,
        ..Default::default()
    };
    atomic_write_json(&root.join("project.json"), &old)
        .await
        .unwrap();
    register_project_at(&index, old.id, &root).await.unwrap();
    let new = create_at(
        &index,
        dir.path(),
        Uuid::new_v4(),
        "新的分步项目",
        Path::new(""),
    )
    .await
    .unwrap();
    let before = list_registered_projects_from(&index).await.unwrap();
    assert_eq!(before[0].id, new.id);
    assert_eq!(before[1].id, old.id);
    let (candidate, sha) = training_ply(&dir.path().join("candidate"), 3.);
    adopt_at(
        &index,
        old.id,
        Uuid::new_v4(),
        &candidate,
        &sha,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    let after = list_registered_projects_from(&index).await.unwrap();
    assert_eq!(after[0].id, new.id);
    assert_eq!(after[1].id, old.id);
    assert_eq!(after[1].completed_at, before[1].completed_at);
    assert_eq!(after[1].created_at, before[1].created_at);
    assert!(published.is_file());
    let saved = read_project_metadata_at(&root, old.id).await.unwrap();
    assert_eq!(
        preview_history_artifact_ids(&root, &saved).await,
        ["original"]
    );
    assert_eq!(
        registered_history_ply_from(&index, old.id, "original")
            .await
            .unwrap()
            .path,
        published
    );

    // Without a transaction, an ambiguous pair must not let a stray file
    // replace the generation. Only a known local layout can resolve it.
    training_ply(&root, 9.);
    assert!(registered_history_ply_from(&index, old.id, "original")
        .await
        .is_err());
    let backup = root
        .join(&saved.model)
        .with_file_name("previous-project.json");
    let mut archived = old.clone();
    archived.output_path = Some(published.clone());
    atomic_write_json(&backup, &archived).await.unwrap();
    assert_eq!(
        registered_history_ply_from(&index, old.id, "original")
            .await
            .unwrap()
            .path,
        published
    );
    archived.output_path = Some(candidate);
    atomic_write_json(&backup, &archived).await.unwrap();
    assert!(registered_history_ply_from(&index, old.id, "original")
        .await
        .is_err());
}

#[tokio::test]
async fn adopting_never_rewrites_external_imports_or_a_running_generation() {
    let dir = crate::project::test_workspace();
    let index = dir.path().join("index.json");
    let root = dir.path().join("external-project");
    fs::create_dir(&root).unwrap();
    let (candidate, sha) = training_ply(&dir.path().join("candidate"), 2.);
    let (external, fingerprint) = training_ply(&dir.path().join("external"), 1.);
    let mut project = ProjectMetadata {
        id: Uuid::new_v4(),
        project_path: root.clone(),
        app_id: PROJECT_APP_ID.into(),
        status: ProjectStatus::Completed,
        imported: Some(crate::project::ImportedProjectProvenance {
            source_model_path: external.clone(),
            source_format: crate::project::ImportedGaussianFormat::Ply,
            source_fingerprint: crate::project::ExternalFileFingerprint {
                sha256: fingerprint.clone(),
                file_size: external.metadata().unwrap().len(),
                modified_ms: None,
            },
            canonical_model_path: None,
            colmap: None,
        }),
        ..Default::default()
    };
    register_project_at(&index, project.id, &root)
        .await
        .unwrap();
    for _ in 0..2 {
        let path = root.join("project.json");
        atomic_write_json(&path, &project).await.unwrap();
        let before = fs::read(&path).unwrap();
        assert!(adopt_at(
            &index,
            project.id,
            Uuid::new_v4(),
            &candidate,
            &sha,
            &CancellationToken::new()
        )
        .await
        .is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        assert_eq!(
            crate::video::panorama::fingerprint(&external).unwrap(),
            fingerprint
        );
        project.imported = None;
        project.status = ProjectStatus::Running;
    }
}
