use super::catalog::Decision;
use super::*;
use std::{fs, path::Path};

mod project_selection;

struct Case {
    _dir: tempfile::TempDir,
    root: PathBuf,
    project: ArtifactProject,
    store: Artifacts,
}

impl Case {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let input_path = root.join("素材 A.jpg");
        fs::write(&input_path, b"frame-one").unwrap();
        fs::write(root.join("state.json"), b"untouched project").unwrap();
        Self {
            _dir: dir,
            store: Artifacts::new(root.join("client")),
            root,
            project: ArtifactProject {
                project_id: Uuid::new_v4(),
                task_id: None,
                run_id: None,
                input_path,
            },
        }
    }

    fn reopen(&self) -> Artifacts {
        Artifacts::new(self.root.join("client"))
    }

    fn index(&self) -> PathBuf {
        self.store.root.join("index.json")
    }

    fn request(&self, stage: &str, dependencies: &[Uuid]) -> NewArtifact {
        NewArtifact {
            operation_id: Uuid::new_v4(),
            project: Some(self.project.clone()),
            stage: stage.to_owned(),
            inputs: if dependencies.is_empty() {
                vec![self.project.input_path.clone()]
            } else {
                vec![]
            },
            dependencies: dependencies.to_vec(),
            parameters: json!({"quality":"balanced", "steps": 8000}),
            engine: json!({"version":"1.0", "model":"model-v1", "device":"gpu-1"}),
        }
    }

    fn output(&self, bytes: &[u8]) -> PathBuf {
        let directory = self.root.join(Uuid::new_v4().to_string());
        fs::create_dir_all(directory.join("sparse/0")).unwrap();
        fs::write(directory.join("sparse/0/cameras.bin"), bytes).unwrap();
        fs::write(directory.join("images.bin"), b"images").unwrap();
        fs::write(directory.join("final.ply"), bytes).unwrap();
        directory
    }

    // Simulate a pre-project v1 catalog without allowing new unbound writes.
    fn make_legacy(&self) {
        let mut catalog = Catalog::load(&self.store.root).unwrap();
        for a in &mut catalog.artifacts {
            assert!(a.dependencies.is_empty());
            a.project = None;
            let sources: BTreeSet<_> = a.inputs.iter().map(|i| &i.path).collect();
            a.scope = digest(&sources).unwrap();
        }
        fs::write(
            self.index(),
            serde_json::to_vec_pretty(&catalog.seal().unwrap()).unwrap(),
        )
        .unwrap();
    }

    async fn create(&self, request: NewArtifact, bytes: &[u8]) -> Artifact {
        let pending = self.store.prepare(request).await.unwrap();
        self.store
            .register(pending, self.output(bytes))
            .await
            .unwrap()
    }

    async fn candidate(&self, stage: &str, dependencies: &[Uuid]) -> Artifact {
        self.create(self.request(stage, dependencies), stage.as_bytes())
            .await
    }

    async fn adopt(&self, a: &Artifact) -> Value {
        let current = self.store.lookup(a.id).await.unwrap();
        let revision = current.revision;
        let Some(project) = current.project else {
            return self.store.adopt(a.id, revision).await.unwrap();
        };
        if stage_key(&a.stage) == "training" {
            // Model publication itself belongs to project::steps. Use an
            // isolated publisher so these tests never touch the real registry.
            self.store
                .decide(
                    Some(project.project_id),
                    a.id,
                    revision,
                    Decision::Adopt,
                    async |owner, id, path, sha, token| {
                        assert_eq!((owner, id), (project.project_id, a.id));
                        assert_eq!(path, a.output.join("final.ply"));
                        assert_eq!(
                            sha,
                            crate::engines::colmap::sfm_identity::file_hash(path, token)?
                        );
                        Ok(())
                    },
                )
                .await
                .unwrap()
        } else {
            self.store
                .decide_project(project.project_id, a.id, revision, true)
                .await
                .unwrap()
        }
    }

    async fn chosen(&self, stage: &str) -> Option<Uuid> {
        self.reopen()
            .selected(self.project.project_id, stage)
            .await
            .unwrap()
            .map(|v| v.id)
    }
}

#[tokio::test]
async fn correction_only_reads_the_verified_mask_snapshot_of_the_waiting_project() {
    let c = Case::new();
    let project = c.project.project_id;
    let pending = c.store.prepare(c.request("mask", &[])).await.unwrap();
    let path = c.root.join("corrected");
    let mut output = Delivery::stage(path.clone()).unwrap();
    fs::create_dir(output.work()).unwrap();
    for name in ["receipt.json", "original.png", "mask.png"] {
        fs::write(output.work().join(name), name).unwrap();
    }
    let mut result = json!({"mask":output.work().join("mask.png")});
    output.map_result(&mut result).unwrap();
    let entry = c.store.publish(pending, output).await.unwrap();
    assert_eq!(result["mask"], json!(path.join("mask.png")));
    fs::write(path.join("mask.png"), "tampered").unwrap();
    let mask = c
        .reopen()
        .mask_correction(entry.id, "photo.png".into(), project)
        .await
        .unwrap();
    assert_eq!(mask.view, "photo.png");
    assert_eq!(mask.mask_png, b"mask.png");
    let other = c.candidate("train", &[]).await;
    assert_eq!(
        c.store
            .mask_correction(other.id, "photo.png".into(), project)
            .await
            .unwrap_err()
            .code,
        "INVALID_ARGUMENT"
    );
    assert!(fs::metadata(entry.output.join("mask.png"))
        .unwrap()
        .permissions()
        .readonly());
    fs::write(entry.output.join("mask.png.partial"), "tampered").unwrap();
    assert_eq!(
        c.reopen()
            .mask_correction(entry.id, "photo.png".into(), project)
            .await
            .unwrap_err()
            .code,
        "ARTIFACT_INVALID"
    );
    assert_eq!(
        c.store
            .mask_correction(entry.id, "photo.png".into(), Uuid::new_v4())
            .await
            .unwrap_err()
            .code,
        "PROJECT_MISMATCH"
    );
    c.make_legacy();
    assert_eq!(
        c.store
            .mask_correction(entry.id, "photo.png".into(), project)
            .await
            .unwrap_err()
            .code,
        "PROJECT_MISMATCH"
    );
}

#[tokio::test]
async fn project_snapshot_without_a_task_is_idempotent_and_recoverable_without_writes() {
    let c = Case::new();
    let mut request = c.request("extract", &[]);
    assert_eq!(c.store.list(None).await.unwrap(), json!({"artifacts":[]}));
    let pending = c.store.prepare(request.clone()).await.unwrap();
    assert!(!c.store.root.exists());

    let output = c.output(b"camera-a");
    let a = c.store.register(pending, output.clone()).await.unwrap();
    assert_eq!(a.project.as_ref(), Some(&c.project));
    assert_eq!(a.status, ArtifactStatus::Candidate);
    assert_ne!(a.output, output);
    let copied = a.output.join("sparse/0/cameras.bin");
    assert!(fs::metadata(&copied).unwrap().permissions().readonly());
    fs::write(output.join("sparse/0/cameras.bin"), b"camera-b").unwrap();
    assert_eq!(fs::read(&copied).unwrap(), b"camera-a");
    assert_eq!(
        c.store.find_output(&output).await.unwrap_err().code,
        "INPUT_CHANGED"
    );

    let index = fs::read(c.index()).unwrap();
    let orphan = c.store.root.join(Uuid::new_v4().to_string());
    fs::create_dir(&orphan).unwrap();
    fs::write(orphan.join("partial"), b"partial").unwrap();
    fs::write(c.store.root.join(".index.json.lost.tmp"), b"{").unwrap();
    let restored = c.reopen();
    assert_eq!(restored.resolve(a.id).await.unwrap(), a.output);
    assert_eq!(restored.inspect(a.id).await.unwrap()["valid"], true);
    assert_eq!(
        restored
            .registered(a.operation_id)
            .await
            .unwrap()
            .unwrap()
            .id,
        a.id
    );
    assert!(restored.registered(Uuid::new_v4()).await.unwrap().is_none());
    let again = restored.prepare(request.clone()).await.unwrap();
    assert_eq!(
        restored.register(again, output.clone()).await.unwrap().id,
        a.id
    );
    request.parameters["steps"] = json!(10000);
    let conflict = restored.prepare(request).await.unwrap();
    assert_eq!(
        restored.register(conflict, output).await.unwrap_err().code,
        "ARTIFACT_OPERATION_CONFLICT"
    );
    assert_eq!(
        restored.list(None).await.unwrap()["artifacts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(fs::read(c.index()).unwrap(), index);
}

#[tokio::test]
async fn explicit_choice_advances_both_revisions_and_reject_keeps_the_active_result() {
    let c = Case::new();
    let a = c.candidate("sfm", &[]).await;
    let b = c.candidate("map", &[]).await;
    assert_eq!(a.revision, b.revision);
    assert_eq!(c.chosen("sfm").await, None);
    assert_eq!(c.adopt(&b).await["status"], "adopted");
    assert_eq!(c.chosen("reconstruction").await, Some(b.id));
    let restarted = c.reopen();
    assert_eq!(
        restarted.resolve(a.id).await.unwrap_err().code,
        "ARTIFACT_NOT_SELECTED"
    );
    assert_eq!(restarted.resolve(b.id).await.unwrap(), b.output);
    for adopt in [true, false] {
        let error = restarted
            .decide_project(c.project.project_id, a.id, a.revision, adopt)
            .await
            .unwrap_err();
        assert_eq!(error.code, "ARTIFACT_REVISION_MISMATCH");
    }
    let current = restarted.lookup(a.id).await.unwrap();
    assert_eq!(current.revision, a.revision + 1);
    restarted
        .decide_project(c.project.project_id, a.id, current.revision, false)
        .await
        .unwrap();
    assert_eq!(c.chosen("sfm").await, Some(b.id));
    assert!(restarted.resolve(a.id).await.is_err());
    assert!(a.output.is_dir());
    let info = restarted.inspect(a.id).await.unwrap();
    assert_eq!(info["valid"], true);
    assert_eq!(info["usable"], false);
    assert_eq!(info["decisions"][0]["action"], "reject");
    assert_eq!(
        fs::read(c.root.join("state.json")).unwrap(),
        b"untouched project"
    );
}

#[tokio::test]
async fn legacy_decisions_survive_restart_but_unbound_results_are_read_only() {
    let c = Case::new();
    let mut request = c.request("sfm", &[]);
    let first = c.create(request.clone(), b"first").await;
    request.operation_id = Uuid::new_v4();
    let second = c.create(request.clone(), b"second").await;
    request.operation_id = Uuid::new_v4();
    request.inputs = vec![c.root.join("state.json")];
    request.project.as_mut().unwrap().input_path = request.inputs[0].clone();
    let unrelated = c.create(request, b"unrelated").await;
    c.make_legacy();

    // Build a v1 fixture with both a selection change and a rejection.
    c.adopt(&second).await;
    let back = c.adopt(&first).await;
    assert_eq!(back["previousId"], json!(second.id));
    c.store
        .reject(unrelated.id, unrelated.revision)
        .await
        .unwrap();
    let index = fs::read(c.index()).unwrap();
    let reopened = c.reopen();
    let info = reopened.inspect(first.id).await.unwrap();
    assert!(info["project"].is_null());
    assert_eq!(info["status"], "adopted");
    assert_eq!(info["valid"], true);
    assert_eq!(info["usable"], false);
    assert_eq!(info["decisions"][0]["previousId"], json!(second.id));
    assert_eq!(
        reopened.inspect(unrelated.id).await.unwrap()["status"],
        "rejected"
    );
    assert_eq!(
        reopened
            .registered(first.operation_id)
            .await
            .unwrap()
            .unwrap()
            .id,
        first.id
    );
    assert_eq!(
        reopened.resolve(first.id).await.unwrap_err().code,
        "PROJECT_MISMATCH"
    );
    for adopt in [true, false] {
        let error = reopened
            .decide_project(c.project.project_id, second.id, second.revision, adopt)
            .await
            .unwrap_err();
        assert_eq!(error.code, "PROJECT_MISMATCH");
    }
    assert_eq!(
        reopened
            .prepare(c.request("train", &[first.id]))
            .await
            .unwrap_err()
            .code,
        "ARTIFACT_PROJECT_MISMATCH"
    );
    assert_eq!(fs::read(c.index()).unwrap(), index);
}

#[tokio::test]
async fn old_results_only_lose_selection_along_real_edges_after_adoption() {
    let c = Case::new();
    let features = c.candidate("features", &[]).await;
    let matching = c.candidate("match", &[features.id]).await;
    let map = c.candidate("map", &[matching.id]).await;
    let geometry = c.candidate("geometry", &[map.id]).await;
    let masks = c.candidate("mask", &[]).await;
    let train = c.candidate("train", &[map.id, geometry.id, masks.id]).await;
    let export = c.candidate("export", &[train.id]).await;
    for a in [
        &features, &matching, &map, &geometry, &masks, &train, &export,
    ] {
        c.adopt(a).await;
    }
    let correction = c.candidate("masks", &[masks.id]).await;
    assert_eq!(c.chosen("training").await, Some(train.id));
    let edited = c.adopt(&correction).await;
    assert_eq!(edited["invalidated"], json!([train.id, export.id]));
    assert_eq!(c.chosen("training").await, None);
    assert_eq!(c.chosen("geometry").await, Some(geometry.id));
    assert_eq!(c.chosen("sfm").await, Some(map.id));
    assert_eq!(c.chosen("mask").await, Some(correction.id));
    assert!(c.store.resolve(train.id).await.is_err());
    assert_eq!(
        fs::read(export.output.join("images.bin")).unwrap(),
        b"images"
    );

    let alternate = c.candidate("matching", &[features.id]).await;
    assert_eq!(
        c.adopt(&alternate).await["invalidated"],
        json!([map.id, geometry.id])
    );
    assert_eq!(c.chosen("features").await, Some(features.id));
    assert_eq!(c.chosen("mask").await, Some(correction.id));
    assert_eq!(c.chosen("reconstruction").await, None);
    assert_eq!(c.chosen("geometry").await, None);
    assert_eq!(c.chosen("match").await, Some(alternate.id));
}

#[tokio::test]
async fn tuning_training_changes_only_consumers_of_the_old_model() {
    let c = Case::new();
    let map = c.candidate("sfm", &[]).await;
    c.adopt(&map).await;
    let train = c.candidate("training", &[map.id]).await;
    c.adopt(&train).await;
    let export = c.candidate("export", &[train.id]).await;
    c.adopt(&export).await;
    let mut retry = c.request("train", &[map.id]);
    retry.parameters["steps"] = json!(16000);
    let alternative = c.create(retry, b"new training").await;
    let before = fs::read(c.index()).unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let stopped = c.reopen().with_cancel(cancel);
    assert!(stopped
        .decide_project(
            c.project.project_id,
            alternative.id,
            alternative.revision,
            true
        )
        .await
        .is_err());
    assert_eq!(fs::read(c.index()).unwrap(), before);
    assert_eq!(c.chosen("export").await, Some(export.id));
    assert_eq!(
        c.adopt(&alternative).await["invalidated"],
        json!([export.id])
    );
    assert_eq!(c.chosen("export").await, None);
    assert_eq!(c.chosen("training").await, Some(alternative.id));
    assert_eq!(c.chosen("reconstruction").await, Some(map.id));
}

#[tokio::test]
async fn project_scope_and_dependency_provenance_are_checked_before_computation() {
    let mut c = Case::new();
    c.project.task_id = Some(Uuid::new_v4());
    c.project.run_id = Some(Uuid::new_v4());
    let first = c.candidate("sfm", &[]).await;
    let mut request = c.request("train", &[first.id]);
    request.project.as_mut().unwrap().run_id = Some(Uuid::new_v4());
    assert_eq!(
        c.store.prepare(request).await.unwrap_err().code,
        "ARTIFACT_PROJECT_MISMATCH"
    );
    let mut wrong = c.request("sfm", &[]);
    wrong.inputs = vec![c.root.join("state.json")];
    assert_eq!(
        c.store.prepare(wrong).await.unwrap_err().code,
        "ARTIFACT_PROJECT_MISMATCH"
    );
    let mut other = c.request("sfm", &[]);
    let project = other.project.as_mut().unwrap();
    project.project_id = Uuid::new_v4();
    project.task_id = Some(Uuid::new_v4());
    let second = c.create(other, b"project two").await;
    c.adopt(&first).await;
    c.adopt(&second).await;
    assert_eq!(c.chosen("sfm").await, Some(first.id));
    let list = c.store.list(Some(c.project.project_id)).await.unwrap();
    assert_eq!(list["artifacts"].as_array().unwrap().len(), 1);

    let mut declared = c.request("train", &[first.id]);
    declared.inputs = vec![first.output.clone()];
    let train = c.create(declared, b"train").await;
    assert_eq!(train.dependencies, [first.id]);
    assert!(train.inputs.is_empty());
    let mut hidden = c.request("train", &[]);
    hidden.inputs = vec![first.output.clone()];
    assert_eq!(
        c.store.prepare(hidden).await.unwrap_err().code,
        "ARTIFACT_UNSAFE_PATH"
    );
}

#[tokio::test]
async fn recipe_binds_effective_parameters_model_input_and_upstream_identity() {
    let c = Case::new();
    let request = c.request("train", &[]);
    let mut reordered = c.request("train", &[]);
    reordered.parameters = json!({"steps": 8000, "quality":"balanced"});
    let a = c.create(request, b"model").await;
    let b = c.create(reordered, b"model").await;
    assert_ne!(a.id, b.id);
    assert_eq!(a.identity, b.identity);
    let mut tuned = c.request("train", &[]);
    tuned.parameters["steps"] = json!(9000);
    let changed = c.create(tuned, b"model").await;
    assert_ne!(a.recipe_identity, changed.recipe_identity);
    let mut engine = c.request("train", &[]);
    engine.engine["model"] = json!("model-v2");
    let upgraded = c.create(engine, b"model").await;
    assert_ne!(a.identity, upgraded.identity);
    let export_a = c.candidate("export", &[a.id]).await;
    let export_b = c.candidate("export", &[upgraded.id]).await;
    assert_ne!(export_a.recipe_identity, export_b.recipe_identity);
    fs::write(&c.project.input_path, b"frame-two").unwrap();
    let new_source = c.create(c.request("train", &[]), b"model").await;
    assert_ne!(a.identity, new_source.identity);
}

#[tokio::test]
async fn effective_settings_replace_requested_defaults_without_rebasing_input() {
    let c = Case::new();
    let parameters = json!({"steps": 12500, "quality":"balanced"});
    let engine = json!({"version":"1.3.0", "device":"gpu-2", "model":"model-v3"});
    let mut pending = c.store.prepare(c.request("train", &[])).await.unwrap();
    pending.record_effective(parameters.clone(), engine.clone());
    let actual = c.store.register(pending, c.output(b"same")).await.unwrap();
    let mut direct = c.request("train", &[]);
    direct.engine = engine.clone();
    direct.parameters = parameters.clone();
    let baseline = c.create(direct, b"same").await;
    assert_eq!(actual.identity, baseline.identity);
    assert_eq!(actual.parameters, parameters);
    assert_eq!(actual.engine, engine);

    let mut cli = c.request("train", &[]);
    cli.parameters = json!({"actual":parameters, "requested":{"steps":12500,"output":"path-a"}});
    let previous = c.create(cli.clone(), b"same").await;
    cli.operation_id = Uuid::new_v4();
    cli.parameters["requested"]["output"] = json!("path-b");
    let moved = c.create(cli, b"same").await;
    assert_eq!(previous.identity, moved.identity);
    assert_ne!(previous.parameters, moved.parameters);

    let mut pending = c.store.prepare(c.request("train", &[])).await.unwrap();
    fs::write(&c.project.input_path, b"frame-two").unwrap();
    pending.record_effective(parameters, engine);
    let error = c
        .store
        .register(pending, c.output(b"new"))
        .await
        .unwrap_err();
    assert_eq!(error.code, "INPUT_CHANGED");
}

#[tokio::test]
async fn exact_path_lookup_resolves_both_roots_and_never_guesses_between_versions() {
    let c = Case::new();
    let output = c.output(b"original");
    let pending = c.store.prepare(c.request("sfm", &[])).await.unwrap();
    let first = c.store.register(pending, output.clone()).await.unwrap();
    let reopened = c.reopen();
    assert_eq!(reopened.find_output(Path::new("")).await.unwrap(), None);
    for path in [&output, &first.output, &first.source_output] {
        assert_eq!(reopened.find_output(path).await.unwrap(), Some(first.id));
    }
    for path in [
        c.root.clone(),
        output.join("sparse"),
        output.join("missing"),
    ] {
        assert_eq!(reopened.find_output(&path).await.unwrap(), None);
    }
    let pending = reopened.prepare(c.request("sfm", &[])).await.unwrap();
    let next = reopened.register(pending, output.clone()).await.unwrap();
    assert_eq!(
        reopened.find_output(&output).await.unwrap_err().code,
        "ARTIFACT_AMBIGUOUS"
    );
    assert_eq!(
        reopened.find_output(&next.output).await.unwrap(),
        Some(next.id)
    );
    assert_eq!(reopened.resolve(first.id).await.unwrap(), first.output);
}

#[tokio::test]
async fn single_file_output_preserves_name_and_real_content_hash() {
    let c = Case::new();
    let train = c.candidate("train", &[]).await;
    let path = c.root.join("model.sog");
    fs::write(&path, b"serialized model").unwrap();
    let pending = c
        .store
        .prepare(c.request("export", &[train.id]))
        .await
        .unwrap();
    let export = c.store.register(pending, path.clone()).await.unwrap();
    assert_eq!(export.output.file_name(), path.file_name());
    assert_eq!(
        export.content.sha256,
        crate::engines::colmap::sfm_identity::file_hash(&path, &CancellationToken::new()).unwrap()
    );
    assert_eq!(export.content.files, 1);
    assert!(!export.content.directory);
    assert_eq!(c.reopen().resolve(export.id).await.unwrap(), export.output);
}

#[tokio::test]
async fn changed_input_before_commit_or_after_restart_never_publishes_or_repairs() {
    let c = Case::new();
    let a = c.candidate("sfm", &[]).await;
    c.adopt(&a).await;
    let child = c.candidate("train", &[a.id]).await;
    let pending = c.store.prepare(c.request("sfm", &[])).await.unwrap();
    let saved = fs::read(c.index()).unwrap();
    fs::write(&c.project.input_path, b"frame-two").unwrap();
    let error = c
        .store
        .register(pending, c.output(b"new camera"))
        .await
        .unwrap_err();
    assert_eq!(error.code, "INPUT_CHANGED");
    let restored = c.reopen();
    assert_eq!(
        restored.resolve(child.id).await.unwrap_err().code,
        "INPUT_CHANGED"
    );
    let info = restored.inspect(a.id).await.unwrap();
    assert_eq!(info["valid"], false);
    assert_eq!(info["verificationError"]["code"], "INPUT_CHANGED");
    assert_eq!(fs::read(c.index()).unwrap(), saved);
    fs::write(&c.project.input_path, b"frame-one").unwrap();
    assert_eq!(c.chosen("map").await, Some(a.id));
}

#[tokio::test]
async fn directory_identity_includes_file_names_and_only_declared_sources() {
    let c = Case::new();
    let photos = c.root.join("photos");
    fs::create_dir(&photos).unwrap();
    fs::write(photos.join("image-a.jpg"), b"same pixels").unwrap();
    let mut request = c.request("features", &[]);
    request.project.as_mut().unwrap().input_path = photos.clone();
    request.inputs = vec![photos.clone()];
    let a = c.create(request, b"features").await;
    fs::write(&c.project.input_path, b"unrelated").unwrap();
    assert_eq!(c.store.resolve(a.id).await.unwrap(), a.output);
    fs::rename(photos.join("image-a.jpg"), photos.join("image-b.jpg")).unwrap();
    assert_eq!(
        c.store.resolve(a.id).await.unwrap_err().code,
        "INPUT_CHANGED"
    );
}

fn tamper_file(target: &Path, mutable_source: &Path) {
    fs::set_permissions(target, fs::metadata(mutable_source).unwrap().permissions()).unwrap();
    fs::write(target, b"bad").unwrap();
}

#[tokio::test]
async fn corrupt_candidate_or_ancestor_is_detected_without_displacing_the_good_selection() {
    let c = Case::new();
    let good = c.candidate("sfm", &[]).await;
    let bad = c.candidate("map", &[]).await;
    let child = c.candidate("geometry", &[bad.id]).await;
    tamper_file(
        &bad.output.join("sparse/0/cameras.bin"),
        &c.project.input_path,
    );
    let restored = c.reopen();
    assert_eq!(
        restored.resolve(child.id).await.unwrap_err().code,
        "ARTIFACT_INVALID"
    );
    c.adopt(&good).await;
    let revision = restored.lookup(bad.id).await.unwrap().revision;
    let original_index = fs::read(c.index()).unwrap();
    assert_eq!(
        restored
            .decide_project(c.project.project_id, bad.id, revision, true)
            .await
            .unwrap_err()
            .code,
        "ARTIFACT_INVALID"
    );
    assert!(restored.registered(bad.operation_id).await.is_err());
    assert_eq!(c.chosen("sfm").await, Some(good.id));
    assert_eq!(fs::read(c.index()).unwrap(), original_index);
}

#[tokio::test]
async fn damaged_index_is_never_replaced_or_reconstructed_from_directories() {
    let c = Case::new();
    let a = c.candidate("sfm", &[]).await;
    let mut saved: Value = serde_json::from_slice(&fs::read(c.index()).unwrap()).unwrap();
    saved["data"]["artifacts"][0]["status"] = json!("adopted");
    let damaged = serde_json::to_vec(&saved).unwrap();
    fs::write(c.index(), &damaged).unwrap();
    assert_eq!(
        c.reopen().list(None).await.unwrap_err().code,
        "ARTIFACT_INDEX_INVALID"
    );
    assert!(c
        .store
        .decide_project(c.project.project_id, a.id, a.revision, true)
        .await
        .is_err());
    assert_eq!(fs::read(c.index()).unwrap(), damaged);
}

#[tokio::test]
async fn never_recursively_import_store_sources_or_partial_outputs() {
    let c = Case::new();
    c.store.check_destination(&c.root.join("new")).unwrap();
    assert!(c.store.check_destination(&c.root.join("client")).is_err());
    assert!(c.store.check_destination(&c.project.input_path).is_err());
    let empty = c.root.join("empty");
    fs::create_dir(&empty).unwrap();
    for path in [c.root.clone(), c.project.input_path.clone(), empty] {
        let pending = c.store.prepare(c.request("mask", &[])).await.unwrap();
        assert!(c.store.register(pending, path).await.is_err());
    }
    assert!(!c.store.root.exists());
    let first = c.candidate("sfm", &[]).await;
    assert!(c
        .store
        .check_destination(&first.output.join("late-file"))
        .is_err());
    let pending = c.store.prepare(c.request("mask", &[])).await.unwrap();
    assert!(c.store.register(pending, first.output).await.is_err());
    let pending = c.store.prepare(c.request("mask", &[])).await.unwrap();
    let token = CancellationToken::new();
    token.cancel();
    let error = c
        .reopen()
        .with_cancel(token)
        .register(pending, c.output(b"partial"))
        .await
        .unwrap_err();
    assert_eq!(error.code, "CANCELLED");
    assert_eq!(
        c.store.list(None).await.unwrap()["artifacts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn excessive_depth_fails_before_copy_and_existing_destination_is_never_overwritten() {
    let c = Case::new();
    let folder = c.root.join("tree");
    let mut deep = folder.clone();
    for _ in 0..33 {
        deep.push("x");
    }
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("out.bin"), b"nested").unwrap();
    let pending = c.store.prepare(c.request("mask", &[])).await.unwrap();
    let error = c.store.register(pending, folder).await.unwrap_err();
    assert_eq!(error.code, "ARTIFACT_TOO_LARGE");
    assert!(!c.store.root.exists());

    let id = Uuid::new_v4();
    let occupied = c.store.root.join(id.to_string());
    fs::create_dir_all(&occupied).unwrap();
    let sentinel = occupied.join("keep.bin");
    fs::write(&sentinel, b"untouched").unwrap();
    let result = files::freeze(
        &c.store.root,
        id,
        &c.output(b"output"),
        &BTreeSet::new(),
        &CancellationToken::new(),
    );
    assert!(result.is_err());
    assert_eq!(fs::read(sentinel).unwrap(), b"untouched");
}

#[cfg(unix)]
#[tokio::test]
async fn links_in_ancestors_outputs_and_catalog_are_rejected_without_following_them() {
    use std::os::unix::fs::symlink;
    let c = Case::new();
    let output = c.output(b"bad");
    symlink(&c.project.input_path, output.join("linked")).unwrap();
    let pending = c.store.prepare(c.request("sfm", &[])).await.unwrap();
    assert_eq!(
        c.store.register(pending, output).await.unwrap_err().code,
        "ARTIFACT_UNSAFE_PATH"
    );
    let redirect = c.root.join("alias");
    symlink(&c.root, &redirect).unwrap();
    let mut request = c.request("train", &[]);
    request.inputs = vec![redirect.join("state.json")];
    assert_eq!(
        c.store.prepare(request).await.unwrap_err().code,
        "ARTIFACT_UNSAFE_PATH"
    );
    symlink(&c.root, c.root.join("client")).unwrap();
    assert_eq!(
        c.store.list(None).await.unwrap_err().code,
        "ARTIFACT_UNSAFE_PATH"
    );
    assert_eq!(fs::read(&c.project.input_path).unwrap(), b"frame-one");
}
