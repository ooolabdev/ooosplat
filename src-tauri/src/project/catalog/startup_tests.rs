//! Keep every registry, preview and project under the individual test's
//! temporary directory. No app settings, process environment or global roots.
use std::fs;

use super::*;

fn metadata(root: &Path, sequence: i64) -> ProjectMetadata {
    ProjectMetadata {
        id: Uuid::new_v4(),
        app_id: PROJECT_APP_ID.into(),
        name: format!("project-{sequence}"),
        status: ProjectStatus::Failed,
        project_path: root.join(sequence.to_string()),
        source_path: root.join("source.mp4"),
        created_at: DateTime::from_timestamp(1_700_000_000 + sequence, 0).unwrap(),
        ..Default::default()
    }
}

fn write_project(project: &ProjectMetadata) {
    fs::create_dir_all(&project.project_path).unwrap();
    fs::write(
        project.project_path.join("project.json"),
        serde_json::to_vec(project).unwrap(),
    )
    .unwrap();
}

fn write_index(path: &Path, projects: &[&ProjectMetadata]) {
    let mut index = empty_index();
    index.projects = projects
        .iter()
        .map(|project| IndexedProject {
            id: project.id,
            path: project.project_path.clone(),
        })
        .collect();
    fs::write(path, serde_json::to_vec(&index).unwrap()).unwrap();
}

async fn preview_at(index: &Path, selected: Option<Uuid>) -> Result<Vec<ProjectSummary>> {
    preview::startup_at(index, selected, async { Ok(Vec::new()) }).await
}

#[test]
fn first_page_sorts_a_thousand_projects_includes_selection_and_deduplicates() {
    let rows = (0..1000)
        .map(|n| {
            let project = metadata(Path::new("library"), n);
            metadata_summary(&project.project_path.clone(), project)
        })
        .collect::<Vec<_>>();
    let selected = rows[0].id;
    let mut input = rows.clone();
    input.push(rows[999].clone());
    input[1].completed_at = Some(rows[999].created_at + chrono::Duration::seconds(1));
    let page = preview::first_page(input, Some(selected));
    assert_eq!(page.len(), 41);
    assert_eq!(page[0].id, rows[1].id);
    assert_eq!(page[1].id, rows[999].id);
    assert_eq!(page[39].id, rows[961].id);
    assert_eq!(page[40].id, selected);
    let recent = rows[998].id;
    assert_eq!(preview::first_page(rows, Some(recent)).len(), 40);
}

#[tokio::test]
async fn cold_index_reads_the_selected_project_outside_the_first_batch_without_writing() {
    let directory = tempfile::tempdir().unwrap();
    let index = directory.path().join("registry.json");
    let projects = (0..1000)
        .map(|n| metadata(directory.path(), n))
        .collect::<Vec<_>>();
    let first = &projects[0];
    let last = &projects[999];
    write_project(first);
    write_project(last);
    write_index(&index, &projects.iter().collect::<Vec<_>>());
    let before = fs::read(&index).unwrap();
    let rows = preview::startup_at(&index, Some(first.id), async {
        Err(SplatError::Process(
            "an indexed preview must not load settings".into(),
        ))
    })
    .await
    .unwrap();
    assert_eq!(
        rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![last.id, first.id]
    );
    assert_eq!(fs::read(&index).unwrap(), before);
    assert!(!preview::cache_path(&index).exists());
}

#[tokio::test]
async fn warm_page_includes_an_old_selection_without_access_to_any_project_directory() {
    let directory = tempfile::tempdir().unwrap();
    let index = directory.path().join("registry.json");
    let projects = (0..1000)
        .map(|n| metadata(directory.path(), n))
        .collect::<Vec<_>>();
    write_index(&index, &projects.iter().collect::<Vec<_>>());
    let selected = projects[0].id;
    let newest = projects[999].id;
    let view = scan::View {
        projects: projects
            .into_iter()
            .map(|project| metadata_summary(&project.project_path.clone(), project))
            .collect(),
        pending_projects: Vec::new(),
    };
    preview::Cache::default()
        .update(&index, &view)
        .await
        .unwrap();
    let before = fs::read(preview::cache_path(&index)).unwrap();
    let rows = preview::startup_at(&index, Some(selected), async { Err(SplatError::Cancelled) })
        .await
        .unwrap();
    assert_eq!(rows.len(), 41);
    assert_eq!(rows[0].id, newest);
    assert_eq!(rows[40].id, selected);
    assert_eq!(fs::read(preview::cache_path(&index)).unwrap(), before);
}

#[tokio::test]
async fn missing_or_broken_index_allows_read_only_discovery_and_safe_reconstruction() {
    let directory = tempfile::tempdir().unwrap();
    let index = directory.path().join("registry.json");
    let roots = [directory.path().join("library")];
    let mut project = metadata(&roots[0], 1);
    project.project_path = roots[0].join(project.id.to_string());
    write_project(&project);
    assert!(preview_at(&index, None).await.unwrap().is_empty());
    let rows = preview::startup_at(&index, Some(project.id), async { Ok(roots.to_vec()) })
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, project.id);
    assert!(!index.exists());
    let broken: &[u8] = b"{ invalid";
    fs::write(&index, broken).unwrap();
    let rows = preview::startup_at(&index, None, async { Ok(roots.to_vec()) })
        .await
        .unwrap();
    assert_eq!(rows[0].id, project.id);
    assert_eq!(fs::read(&index).unwrap(), broken);
    assert!(
        register_project_at(&index, project.id, &project.project_path)
            .await
            .is_err()
    );
    assert_eq!(fs::read(&index).unwrap(), broken);
    let view = scan::rebuild_index_at(&index, &roots).await.unwrap();
    assert_eq!(view.projects.len(), 1);
    assert!(read_index_strict(&index)
        .await
        .unwrap()
        .registered(project.id)
        .is_ok());
    assert!(fs::read_dir(directory.path())
        .unwrap()
        .flatten()
        .any(
            |entry| entry.file_name().to_string_lossy().contains(".damaged-")
                && fs::read(entry.path()).unwrap() == broken
        ));
}

#[tokio::test]
async fn offline_rows_stay_bound_but_bad_ownership_and_corrupt_metadata_are_isolated() {
    let directory = tempfile::tempdir().unwrap();
    let index = directory.path().join("registry.json");
    let roots = [directory.path().join("library")];
    let projects = (0..4).map(|n| metadata(&roots[0], n)).collect::<Vec<_>>();
    for project in &projects {
        write_project(project);
    }
    write_index(&index, &projects.iter().collect::<Vec<_>>());
    let before = fs::read(&index).unwrap();
    let view = scan::rebuild_index_at(&index, &roots).await.unwrap();
    assert_eq!(view.projects.len(), projects.len());
    let detached = directory.path().join("detached");
    fs::rename(&projects[0].project_path, &detached).unwrap();
    fs::write(projects[1].project_path.join("project.json"), b"{").unwrap();
    let mut impostor = projects[2].clone();
    impostor.id = Uuid::new_v4();
    write_project(&impostor);
    // A new folder claiming an offline ID cannot take over the registration.
    let mut duplicate = projects[0].clone();
    duplicate.project_path = roots[0].join("duplicate");
    write_project(&duplicate);
    let view = scan::rebuild_index_at(&index, &roots).await.unwrap();
    assert_eq!(view.projects.len(), 1);
    assert_eq!(view.projects[0].id, projects[3].id);
    assert_eq!(view.pending_projects.len(), 1);
    let pending = &view.pending_projects[0];
    assert_eq!(pending.id, projects[0].id);
    assert_eq!(pending.project_path, projects[0].project_path);
    assert!(pending.final_ply.is_none() && pending.reshoot_eligible.is_none());
    assert_eq!(fs::read(&index).unwrap(), before);
    let preview = preview_at(&index, None).await.unwrap();
    assert_eq!(preview.len(), 2);
    assert!(preview.iter().any(|row| row.id == pending.id));
    fs::rename(detached, &projects[0].project_path).unwrap();
    let view = scan::rebuild_index_at(&index, &roots).await.unwrap();
    assert!(view.pending_projects.is_empty());
    assert_eq!(view.projects.len(), 2);
    assert_eq!(view.projects[1].project_path, projects[0].project_path);
}

#[tokio::test]
async fn removal_rebinding_and_ambiguous_ids_never_resurrect_preview_rows() {
    let directory = tempfile::tempdir().unwrap();
    let index = directory.path().join("registry.json");
    let old = metadata(directory.path(), 1);
    write_project(&old);
    write_index(&index, &[&old]);
    scan::rebuild_index_at(&index, &[]).await.unwrap();
    let cache = preview::cache_path(&index);
    let before = fs::read(&cache).unwrap();
    write_index(&index, &[]);
    assert!(preview_at(&index, Some(old.id)).await.unwrap().is_empty());
    let mut new = metadata(directory.path(), 2);
    new.id = old.id;
    write_index(&index, &[&new]);
    assert!(preview_at(&index, Some(old.id)).await.unwrap().is_empty());
    write_project(&new);
    let rows = preview_at(&index, Some(old.id)).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, new.name);
    write_index(&index, &[&old, &new]);
    assert!(preview::startup_at(&index, Some(old.id), async {
        Ok(vec![directory.path().to_owned()])
    })
    .await
    .unwrap()
    .is_empty());
    assert_eq!(fs::read(&cache).unwrap(), before);
    let view = scan::rebuild_index_at(&index, &[]).await.unwrap();
    assert!(view.projects.is_empty() && view.pending_projects.is_empty());
    assert_eq!(read_index_strict(&index).await.unwrap().projects.len(), 2);
}

#[tokio::test]
async fn warm_preview_is_display_only_and_never_proves_model_or_project_availability() {
    let directory = tempfile::tempdir().unwrap();
    let index = directory.path().join("registry.json");
    let mut project = metadata(directory.path(), 1);
    project.status = ProjectStatus::Completed;
    write_project(&project);
    write_index(&index, &[&project]);
    let model = project.project_path.join("final.ply");
    super::tests::write_valid_ply(&model);
    let view = scan::rebuild_index_at(&index, &[]).await.unwrap();
    assert_eq!(view.projects[0].final_ply.as_deref(), Some(model.as_path()));
    let path = preview::cache_path(&index);
    let mut cache: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let row = &mut cache["projects"][0];
    assert!(row.get("finalPly").is_none());
    row["finalPly"] = serde_json::json!(model);
    row["reshootEligible"] = true.into();
    row["sourceAvailable"] = true.into();
    row["name"] = "cached".into();
    fs::write(&path, serde_json::to_vec(&cache).unwrap()).unwrap();
    fs::remove_file(&model).unwrap();
    let rows = preview_at(&index, None).await.unwrap();
    assert_eq!(rows[0].name, "cached");
    assert!(rows[0].final_ply.is_none());
    assert!(rows[0].source_available.is_none() && rows[0].reshoot_eligible.is_none());
    let view = scan::rebuild_index_at(&index, &[]).await.unwrap();
    assert_eq!(view.projects[0].name, project.name);
    assert_eq!(view.projects[0].status, ProjectStatus::Interrupted);
    assert!(view.projects[0].final_ply.is_none());
    assert!(view.pending_projects.is_empty());
    cache["schemaVersion"] = 99.into();
    for bytes in [serde_json::to_vec(&cache).unwrap(), b"{".to_vec()] {
        fs::write(&path, &bytes).unwrap();
        let rows = preview_at(&index, None).await.unwrap();
        assert_eq!(rows[0].name, project.name);
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[tokio::test]
async fn a_failed_cache_write_does_not_fail_the_verified_overview() {
    let directory = tempfile::tempdir().unwrap();
    let index = directory.path().join("registry.json");
    let project = metadata(directory.path(), 1);
    write_project(&project);
    write_index(&index, &[&project]);
    let before = fs::read(&index).unwrap();
    let path = preview::cache_path(&index);
    fs::create_dir(&path).unwrap();
    let view = scan::rebuild_index_at(&index, &[]).await.unwrap();
    assert_eq!(view.projects[0].id, project.id);
    assert!(path.is_dir());
    assert_eq!(fs::read(&index).unwrap(), before);
}

#[tokio::test]
async fn malformed_index_rows_do_not_discard_other_bindings_or_downgrade_a_newer_schema() {
    let directory = tempfile::tempdir().unwrap();
    let index = directory.path().join("registry.json");
    let online = metadata(directory.path(), 1);
    let offline = metadata(directory.path(), 2);
    write_project(&online);
    write_index(&index, &[&online, &offline]);
    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&index).unwrap()).unwrap();
    value["projects"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"id": "invalid"}));
    fs::write(&index, serde_json::to_vec(&value).unwrap()).unwrap();
    let view = scan::rebuild_index_at(&index, &[]).await.unwrap();
    assert_eq!(view.projects.len(), 1);
    assert_eq!(view.projects[0].id, online.id);
    assert!(view.pending_projects.is_empty());
    let repaired = read_index_strict(&index).await.unwrap();
    assert_eq!(repaired.projects.len(), 2);
    assert_eq!(
        repaired.registered(offline.id).unwrap().path,
        offline.project_path
    );
    value["schemaVersion"] = 99.into();
    let future = serde_json::to_vec(&value).unwrap();
    fs::write(&index, &future).unwrap();
    assert!(scan::rebuild_index_at(&index, &[]).await.is_err());
    assert_eq!(fs::read(&index).unwrap(), future);
}

#[tokio::test]
async fn a_detached_root_does_not_hide_other_roots_or_create_pending_rows_after_deletion() {
    let directory = tempfile::tempdir().unwrap();
    let index = directory.path().join("registry.json");
    let roots = [
        directory.path().join("first"),
        directory.path().join("second"),
    ];
    let first = metadata(&roots[0], 1);
    let second = metadata(&roots[1], 2);
    write_project(&first);
    write_project(&second);
    let (one, two) = tokio::join!(
        scan::rebuild_index_at(&index, &roots),
        scan::rebuild_index_at(&index, &roots)
    );
    for result in [one, two] {
        let rows = result.unwrap().projects;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, second.id);
    }
    fs::rename(&roots[0], directory.path().join("detached")).unwrap();
    let view = scan::rebuild_index_at(&index, &roots).await.unwrap();
    assert_eq!(view.projects.len(), 1);
    assert_eq!(view.projects[0].id, second.id);
    assert_eq!(view.pending_projects.len(), 1);
    assert_eq!(view.pending_projects[0].id, first.id);
    // Simulate a completed explicit deletion, leaving a stale sidecar.
    write_index(&index, &[&second]);
    let view = scan::rebuild_index_at(&index, &roots).await.unwrap();
    assert!(view.pending_projects.is_empty());
    assert_eq!(view.projects.len(), 1);
    assert_eq!(view.projects[0].id, second.id);
}

#[tokio::test]
async fn same_size_checkpoint_replacements_and_unfinished_creation_are_checked_again() {
    use crate::project::creation::{ProjectCreationIntent, ProjectCreationState};
    let directory = tempfile::tempdir().unwrap();
    let index = directory.path().join("registry.json");
    let roots = [directory.path().join("projects")];
    let mut project = metadata(&roots[0], 7);
    let task_id = Uuid::new_v4();
    project.workspace_task_id = Some(task_id);
    write_project(&project);
    let model = project.project_path.join("final.ply");
    super::tests::write_valid_ply(&model);
    let mut state = PipelineStateFile::created(project.quality);
    state.stage = PipelineStage::Completed;
    state.creation = Some(ProjectCreationState {
        intent: ProjectCreationIntent {
            ordinary_image_preparation_version: None,
            camera_grouping_policy_version: None,
            ba_policy_version: None,
            brush_execution_options: None,
            intent_id: Uuid::new_v4(),
            project_id: project.id,
            task_id,
            creating_run_id: Uuid::new_v4(),
            project_path: project.project_path.clone(),
            request_identity: "test".into(),
        },
        ready: false,
    });
    let save = |state: &PipelineStateFile| {
        let mut bytes = serde_json::to_vec(state).unwrap();
        bytes.resize(32 * 1024, b' ');
        fs::write(project.project_path.join("state.json"), bytes).unwrap();
    };
    save(&state);
    assert!(
        preview::startup_at(&index, None, async { Ok(roots.to_vec()) })
            .await
            .unwrap()
            .is_empty()
    );
    let view = scan::rebuild_index_at(&index, &roots).await.unwrap();
    assert!(view.projects.is_empty() && view.pending_projects.is_empty());
    assert!(!index.exists());
    state.creation.as_mut().unwrap().ready = true;
    save(&state);
    let view = scan::rebuild_index_at(&index, &roots).await.unwrap();
    assert_eq!(view.projects[0].status, ProjectStatus::Completed);
    state.stage = PipelineStage::Created;
    save(&state);
    let view = scan::rebuild_index_at(&index, &roots).await.unwrap();
    assert_eq!(view.projects[0].status, ProjectStatus::Failed);
    state.stage = PipelineStage::Completed;
    save(&state);
    let original_size = fs::metadata(&model).unwrap().len() as usize;
    fs::write(model, vec![b'!'; original_size]).unwrap();
    let view = scan::rebuild_index_at(&index, &roots).await.unwrap();
    assert_eq!(view.projects[0].status, ProjectStatus::Interrupted);
    assert!(view.projects[0].final_ply.is_none());
}
