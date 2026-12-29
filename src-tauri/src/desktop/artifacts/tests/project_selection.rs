use super::*;

#[tokio::test]
async fn project_binding_accepts_v1_task_ids_or_neither_and_rejects_partial_ids() {
    let c = Case::new();
    let task = Uuid::new_v4();
    let run = Uuid::new_v4();
    let old = json!({
        "projectId": c.project.project_id,
        "taskId": task, "runId": run, "inputPath": c.project.input_path,
    });
    let binding: ArtifactProject = serde_json::from_value(old.clone()).unwrap();
    assert_eq!(binding.task_id, Some(task));
    assert_eq!(binding.run_id, Some(run));
    assert_eq!(serde_json::to_value(&binding).unwrap(), old);
    let standalone = serde_json::to_value(&c.project).unwrap();
    assert!(standalone["taskId"].is_null() && standalone["runId"].is_null());
    assert_eq!(
        serde_json::from_value::<ArtifactProject>(standalone).unwrap(),
        c.project
    );

    for (task_id, run_id) in [
        (None, Some(run)),
        (Some(task), None),
        (Some(Uuid::nil()), Some(run)),
        (Some(task), Some(Uuid::nil())),
    ] {
        let mut request = c.request("extract", &[]);
        request.project = Some(ArtifactProject {
            task_id,
            run_id,
            ..c.project.clone()
        });
        assert_eq!(
            c.store.prepare(request).await.unwrap_err().code,
            "ARTIFACT_PROJECT_MISMATCH"
        );
    }
    for project in [
        None,
        Some(ArtifactProject {
            project_id: Uuid::nil(),
            ..c.project.clone()
        }),
    ] {
        let mut request = c.request("mask", &[]);
        request.project = project;
        assert_eq!(
            c.store.prepare(request).await.unwrap_err().code,
            "ARTIFACT_PROJECT_MISMATCH"
        );
    }
    assert!(!c.store.root.exists());

    let mut request = c.request("sfm", &[]);
    request.project = Some(binding.clone());
    let a = c.create(request, b"registered").await;
    assert_eq!(
        c.reopen().lookup(a.id).await.unwrap().project,
        Some(binding)
    );
    assert_eq!(
        c.store
            .prepare(c.request("train", &[a.id]))
            .await
            .unwrap_err()
            .code,
        "ARTIFACT_PROJECT_MISMATCH"
    );
    // Even a correctly checksummed record with half a binding is invalid.
    let mut catalog = Catalog::load(&c.store.root).unwrap();
    catalog.artifacts[0].project.as_mut().unwrap().run_id = None;
    atomic_write_json(&c.index(), &catalog.seal().unwrap())
        .await
        .unwrap();
    assert_eq!(
        c.reopen().list(None).await.unwrap_err().code,
        "ARTIFACT_INDEX_INVALID"
    );
}

#[tokio::test]
async fn wrong_project_fails_before_revision_availability_or_payload_checks() {
    let c = Case::new();
    let other = Uuid::new_v4();
    let a = c.candidate("training", &[]).await;
    tamper_file(&a.output.join("final.ply"), &c.project.input_path);
    let saved = fs::read(c.index()).unwrap();
    for adopt in [false, true] {
        for revision in [a.revision, 0] {
            let error = c
                .store
                .decide_project(other, a.id, revision, adopt)
                .await
                .unwrap_err();
            assert_eq!(error.code, "PROJECT_MISMATCH");
        }
    }
    assert_eq!(
        c.store.adopt(a.id, a.revision).await.unwrap_err().code,
        "PROJECT_MISMATCH"
    );
    assert_eq!(
        c.store.reject(a.id, a.revision).await.unwrap_err().code,
        "PROJECT_MISMATCH"
    );
    let mut child = c.request("export", &[a.id]);
    child.project.as_mut().unwrap().project_id = other;
    assert_eq!(
        c.store.prepare(child.clone()).await.unwrap_err().code,
        "ARTIFACT_PROJECT_MISMATCH"
    );
    assert_eq!(
        c.store
            .decide_project(c.project.project_id, a.id, a.revision, true)
            .await
            .unwrap_err()
            .code,
        "ARTIFACT_INVALID"
    );
    assert_eq!(fs::read(c.index()).unwrap(), saved);

    // Reject does not require reading or installing a corrupt model.
    let rejected = c
        .store
        .decide_project(c.project.project_id, a.id, a.revision, false)
        .await
        .unwrap();
    assert_eq!(rejected["status"], "rejected");
    assert_eq!(
        c.store.prepare(child).await.unwrap_err().code,
        "ARTIFACT_PROJECT_MISMATCH"
    );
    assert_eq!(
        c.store
            .decide_project(other, a.id, a.revision, true)
            .await
            .unwrap_err()
            .code,
        "PROJECT_MISMATCH"
    );
}

#[tokio::test]
async fn foreign_or_legacy_deliveries_cannot_be_rebound_as_raw_inputs() {
    let c = Case::new();
    let frames = c.candidate("extract", &[]).await;
    let output = c.root.join("new-mask");
    assert_eq!(
        c.store
            .check_step_paths(
                &frames.source_output.join("images.bin"),
                &output,
                Some(c.project.project_id)
            )
            .await
            .unwrap(),
        None
    );
    for legacy in [false, true] {
        if legacy {
            c.make_legacy();
        }
        for path in [
            frames.source_output.clone(),
            frames.source_output.join("images.bin"),
        ] {
            let mut request = c.request("mask", &[]);
            request.project = Some(ArtifactProject {
                project_id: if legacy {
                    c.project.project_id
                } else {
                    Uuid::new_v4()
                },
                input_path: path.clone(),
                ..c.project.clone()
            });
            for owner in [None, Some(request.project.as_ref().unwrap().project_id)] {
                assert_eq!(
                    c.store
                        .check_step_paths(&path, &output, owner)
                        .await
                        .unwrap_err()
                        .code,
                    "PROJECT_MISMATCH"
                );
            }
            request.inputs = vec![path];
            assert_eq!(
                c.store.prepare(request).await.unwrap_err().code,
                "ARTIFACT_PROJECT_MISMATCH"
            );
        }
    }
}

#[tokio::test]
async fn new_output_cannot_modify_a_registered_delivery_even_with_an_explicit_dependency() {
    let c = Case::new();
    let frames = c.candidate("extract", &[]).await;
    let nested = frames.source_output.join("sparse/0/new");
    for owner in [None, Some(c.project.project_id), Some(Uuid::new_v4())] {
        assert_eq!(
            c.store
                .check_step_paths(Path::new(""), &nested, owner)
                .await
                .unwrap_err()
                .code,
            "INVALID_OUTPUT"
        );
    }
    let pending = c
        .store
        .prepare(c.request("features", &[frames.id]))
        .await
        .unwrap();
    let staged = Delivery::stage(nested.clone()).unwrap();
    fs::create_dir(staged.work()).unwrap();
    fs::write(staged.work().join("result"), b"nested result").unwrap();
    assert_eq!(
        c.store.publish(pending, staged).await.unwrap_err().code,
        "INVALID_OUTPUT"
    );
    assert!(!nested.exists());
    assert_eq!(
        c.store.find_output(&frames.source_output).await.unwrap(),
        Some(frames.id)
    );
}

#[tokio::test]
async fn training_requires_its_own_nonempty_root_final_ply() {
    let c = Case::new();
    let upstream = c.candidate("map", &[]).await;
    assert!(upstream.output.join("final.ply").is_file());
    for empty in [false, true] {
        let output = c.root.join(format!("missing-{empty}"));
        fs::create_dir_all(output.join("nested")).unwrap();
        fs::write(output.join("nested/final.ply"), "wrong model").unwrap();
        if empty {
            fs::write(output.join("final.ply"), b"").unwrap();
        }
        let pending = c
            .store
            .prepare(c.request("train", &[upstream.id]))
            .await
            .unwrap();
        let train = c.store.register(pending, output).await.unwrap();
        let before = fs::read(c.index()).unwrap();
        let error = c
            .store
            .decide_project(c.project.project_id, train.id, train.revision, true)
            .await
            .unwrap_err();
        assert_eq!(error.code, "ARTIFACT_INVALID");
        assert_eq!(fs::read(c.index()).unwrap(), before);
    }
    assert_eq!(c.chosen("train").await, None);
}

#[tokio::test]
async fn training_adoption_pins_the_snapshot_digest_and_recovers_both_commit_boundaries() {
    let c = Case::new();
    let project = c.project.project_id;
    let old = c.candidate("training", &[]).await;
    c.adopt(&old).await;
    let export = c.candidate("export", &[old.id]).await;
    c.adopt(&export).await;
    let next = c
        .create(c.request("train", &[]), b"replacement model")
        .await;
    fs::write(next.source_output.join("final.ply"), "changed delivery").unwrap();
    let before = fs::read(c.index()).unwrap();
    let mut intent = Vec::new();
    let cancel = CancellationToken::new();
    let result = c
        .reopen()
        .with_cancel(cancel.clone())
        .decide(
            Some(project),
            next.id,
            next.revision,
            Decision::Adopt,
            async |owner, id, path, sha, token| {
                assert_eq!((owner, id), (project, next.id));
                assert_eq!(path, next.output.join("final.ply"));
                assert_eq!(sha, format!("{:x}", Sha256::digest(b"replacement model")));
                assert_ne!(sha, next.content.sha256);
                // The intent is already durable while the previous choice is
                // still active. Save exactly what a restarted process would see.
                intent = fs::read(c.index())?;
                let staged = Catalog::load(&c.store.root).unwrap();
                assert_eq!(staged.pending_project().unwrap(), Some(project));
                assert_eq!(staged.get(old.id).unwrap().status, ArtifactStatus::Adopted);
                assert_eq!(
                    staged.get(export.id).unwrap().status,
                    ArtifactStatus::Adopted
                );
                assert_eq!(
                    staged.get(next.id).unwrap().status,
                    ArtifactStatus::Candidate
                );
                // Simulate control loss just after the metadata replacement.
                token.cancel();
                Ok(())
            },
        )
        .await
        .unwrap();
    assert!(cancel.is_cancelled());
    assert_eq!(result["previousId"], json!(old.id));
    assert_eq!(result["invalidated"], json!([export.id]));
    assert_eq!(c.chosen("training").await, Some(next.id));
    assert_eq!(fs::read(old.output.join("final.ply")).unwrap(), b"training");
    let after = fs::read(c.index()).unwrap();
    assert_ne!(before, after);
    assert_ne!(intent, before);
    assert_ne!(intent, after);

    // A crash may leave exactly the same index before or after project.json
    // was replaced. Replaying the marker must reproduce even revision,
    // timestamp, invalidations and checksum byte for byte, without writes.
    fs::write(c.index(), &intent).unwrap();
    for (marker, expected) in [
        (None, &before),
        (Some(old.id), &before),
        (Some(next.id), &after),
    ] {
        let mut recovered = Catalog::load(&c.store.root).unwrap();
        assert_eq!(recovered.pending_project().unwrap(), Some(project));
        recovered.settle_model(marker).unwrap();
        assert_eq!(recovered.pending_project().unwrap(), None);
        recovered.settle_model(marker).unwrap();
        assert_eq!(
            serde_json::to_vec_pretty(&recovered.seal().unwrap()).unwrap(),
            *expected
        );
        assert_eq!(fs::read(c.index()).unwrap(), intent);
    }
    // An unauthorized caller must be refused before even looking up the
    // pending project's registry entry.
    let error = c
        .reopen()
        .decide_project(Uuid::new_v4(), next.id, next.revision, true)
        .await
        .unwrap_err();
    assert_eq!(error.code, "PROJECT_MISMATCH");
}

#[tokio::test]
async fn failed_or_cancelled_model_publication_preserves_the_previous_choice() {
    let c = Case::new();
    let project = c.project.project_id;
    let old = c.candidate("train", &[]).await;
    c.adopt(&old).await;
    let next = c.candidate("training", &[]).await;
    let saved = fs::read(c.index()).unwrap();
    for cancel in [true, false] {
        let error = c
            .reopen()
            .decide(
                Some(project),
                next.id,
                next.revision,
                Decision::Adopt,
                async |_, _, _, _, token| {
                    let staged = Catalog::load(&c.store.root).unwrap();
                    assert_eq!(staged.pending_project().unwrap(), Some(project));
                    if cancel {
                        token.cancel();
                        Err(crate::error::SplatError::Cancelled)
                    } else {
                        Err(crate::error::SplatError::Process(
                            "model copy failed".into(),
                        ))
                    }
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, if cancel { "CANCELLED" } else { "TASK_ERROR" });
        assert_eq!(fs::read(c.index()).unwrap(), saved);
        assert_eq!(c.chosen("training").await, Some(old.id));
        assert_eq!(
            c.reopen().lookup(next.id).await.unwrap().status,
            ArtifactStatus::Candidate
        );
        assert_eq!(
            fs::read(c.root.join("state.json")).unwrap(),
            b"untouched project"
        );
    }
}

#[tokio::test]
async fn unavailable_index_after_model_publication_keeps_the_metadata_commit_authoritative() {
    for committed in [false, true] {
        let c = Case::new();
        let project = c.project.project_id;
        let old = c.candidate("train", &[]).await;
        c.adopt(&old).await;
        let next = c.candidate("training", &[]).await;
        let saved_intent = c.root.join("durable-intent.json");
        let result = c
            .store
            .decide(
                Some(project),
                next.id,
                next.revision,
                Decision::Adopt,
                async |_, _, _, _, _| {
                    // Make just the last index replacement fail, independently
                    // of the host OS and the test user's file permissions.
                    fs::rename(c.index(), &saved_intent)?;
                    fs::create_dir(c.index())?;
                    if committed {
                        Ok(())
                    } else {
                        Err(crate::error::SplatError::Cancelled)
                    }
                },
            )
            .await;
        let active = if committed {
            assert_eq!(result.unwrap()["status"], "adopted");
            next.id
        } else {
            assert_eq!(result.unwrap_err().code, "CANCELLED");
            old.id
        };
        fs::rename(c.index(), c.root.join("unavailable")).unwrap();
        fs::rename(&saved_intent, c.index()).unwrap();
        let mut recovered = Catalog::load(&c.store.root).unwrap();
        assert_eq!(recovered.pending_project().unwrap(), Some(project));
        recovered.settle_model(Some(active)).unwrap();
        assert_eq!(
            recovered.get(active).unwrap().status,
            ArtifactStatus::Adopted
        );
        assert_eq!(
            recovered.get(next.id).unwrap().revision,
            next.revision + u64::from(committed)
        );
    }
}
