//! Opt-in native SfM replays only. No training entry point, network, catalog
//! registration or mutable original project path is passed to the runner.
use super::*;
use std::{collections::BTreeSet, fs, time::Instant};

fn env_path(s: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(s).unwrap())
}

fn fresh_fixture(original: &Path, name: &str) -> PathBuf {
    let root = env_path("OOOSPLAT_SFM_OUT").canonicalize().unwrap();
    assert!(!root.starts_with(original.canonicalize().unwrap()));
    let output = root.join(name);
    fs::create_dir(&output).unwrap();
    output
}

/// Automatic initialization through the production ERP collection executor.
/// It must send the shipping v5 schedule, but omit it for a v4 ERP resume.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the real 86-frame ERP fixture, private output and bundled COLMAP"]
async fn sfm_speed_native_panorama_policy() {
    use crate::engines::colmap::sfm_identity::file_hash;
    let original = env_path("OOOSPLAT_SFM_PANORAMA");
    let output = fresh_fixture(&original, "erp-production-auto");
    let runner = PipelineRunner::new(
        EnginePaths::from_root(env_path("OOOSPLAT_SFM_ENGINES")),
        |_| {},
    );
    let token = runner.process_manager.child_token();
    let src_db = original.join("work/colmap/database.db");
    for suffix in ["-wal", "-journal"] {
        let sidecar = src_db.with_file_name(format!("database.db{suffix}"));
        assert!(!sidecar.exists() || fs::metadata(sidecar).unwrap().len() == 0);
    }
    let sha = file_hash(&src_db, &token).unwrap();
    assert_eq!(
        sha,
        "44a0117a06acca05f508861fd1587568c9ac63553af40092bb4f30d1ab15d0e9"
    );
    let state_bytes = fs::read(original.join("state.json")).unwrap();
    let mut state: PipelineStateFile = serde_json::from_slice(&state_bytes).unwrap();
    let request = serde_json::from_value(serde_json::json!({"mode":"materials","items":[
        {"id":"erp","source":{"kind":"video","path":"panorama.mp4"},"projection":"equirectangular"}
    ]}))
    .unwrap();
    let mut c = InputCheckpoint::new(request);
    let frames = output.join("frames");
    let images = output.join("colmap_frames");
    let mut names = vec![];
    for (dir, dest) in [("frames", &frames), ("colmap_frames", &images)] {
        fs::create_dir(dest).unwrap();
        for entry in fs::read_dir(original.join("work").join(dir)).unwrap() {
            let entry = entry.unwrap();
            assert!(entry.file_type().unwrap().is_file());
            if dir == "colmap_frames" {
                names.push(entry.file_name().into_string().unwrap());
            }
            fs::copy(entry.path(), dest.join(entry.file_name())).unwrap();
        }
    }
    names.sort();
    assert_eq!(names.len(), 86);
    c.sources.push(serde_json::from_value(serde_json::json!({
        "id":"erp","identity":"erp-native","projection":"equirectangular","names":names,"originals":[]
    })).unwrap());
    let accel: crate::engines::ColmapAccelerationStatus = serde_json::from_value(serde_json::json!({
        "backend":"cpu","detectionState":"unavailable","reasonCode":"noNvidiaGpu","reason":"fixture: Ceres",
        "requirements":{"minimumDriverVersion":"","minimumComputeCapability":""}
    })).unwrap();
    state.inputs = Some(c.clone());
    let shipping = crate::pipeline::ba_policy::VERSION;
    assert_eq!(shipping, 5);
    let mut results = vec![];
    for version in [4, shipping] {
        let mut paths =
            ProjectPaths::existing(uuid::Uuid::new_v4(), output.join(format!("v{version}")));
        fs::create_dir_all(&paths.logs).unwrap();
        fs::create_dir_all(&paths.colmap).unwrap();
        paths.frames = frames.clone();
        paths.colmap_frames = images.clone();
        let db = paths.colmap.join("database.db");
        fs::copy(&src_db, &db).unwrap();
        assert_eq!(file_hash(&db, &token).unwrap(), sha);
        state.ba_policy_version = Some(version);
        let start = Instant::now();
        runner
            .collection_mapper(&paths, &c, &state, None, &accel)
            .await
            .unwrap();
        let seconds = start.elapsed().as_secs_f64();
        let (model, report) = best_model(&sparse_attempt(&paths, &state), 86).unwrap();
        assert!(crate::reconstruction::colmap_model::read_cameras(&model)
            .unwrap()
            .iter()
            .all(|cam| cam.model_id == 17));
        let log = fs::read_to_string(paths.logs.join("colmap.log")).unwrap();
        let lines: Vec<_> = log.lines().map(str::trim).collect();
        for key in [
            "--Mapper.ba_global_frames_ratio",
            "--Mapper.ba_global_points_ratio",
        ] {
            assert_eq!(
                lines.iter().filter(|v| **v == key).count(),
                usize::from(version == shipping)
            );
            assert_eq!(
                lines.windows(2).any(|p| p == [key, "1.30"]),
                version == shipping
            );
        }
        for pair in [
            ["--Mapper.ba_local_backend", "CERES"],
            ["--Mapper.ba_global_backend", "CERES"],
            ["--Mapper.init_min_tri_angle", "1"],
            ["--Mapper.init_max_forward_motion", "1"],
        ] {
            assert!(lines.windows(2).any(|p| p == pair));
        }
        assert!(!lines.contains(&"--Mapper.init_image_id1"));
        assert_eq!(report.registered_images, 86);
        results.push(serde_json::json!({"version":version,"registered":report.registered_images,"points":report.points_3d,
            "seconds":seconds,"model":model.strip_prefix(&output).unwrap()}));
    }
    assert_eq!(file_hash(&src_db, &token).unwrap(), sha);
    assert_eq!(fs::read(original.join("state.json")).unwrap(), state_bytes);
    crate::project::manager::atomic_write_json(&output.join("result.json"), &results)
        .await
        .unwrap();
}

/// Replay only the two changed Mapper invocations using prepared images and
/// verified matches. Derive the Bridge selection again; never force a seed or
/// pass a BA flag from the test. Each writable DB is a fresh private copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the 002cut real weak-link fixture and its verified pre-Bridge DB"]
async fn sfm_speed_native_002cut() {
    use crate::engines::colmap::sfm_identity::file_hash;
    let original = env_path("OOOSPLAT_SFM_002CUT");
    let output = fresh_fixture(&original, "ordinary-bridge-002cut");
    let initial_db = env_path("OOOSPLAT_SFM_002CUT_INITIAL_DB");
    let full_db = original.join("work/colmap/database.db");
    let state_bytes = fs::read(original.join("state.json")).unwrap();
    let mut state: PipelineStateFile = serde_json::from_slice(&state_bytes).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&state_bytes).unwrap();
    let historical = state.bridge_backfill.plan.as_ref().unwrap().clone();
    let mut plan: crate::video::FramePlan =
        serde_json::from_value(saved["frames"].clone()).unwrap();
    plan.selected_frames.retain(|f| {
        !historical
            .selected_frame_indices
            .contains(&f.source_frame_index)
    });
    plan.estimated_frames = plan.selected_frames.len() as u64;
    assert_eq!(plan.estimated_frames, 45);
    let runner = PipelineRunner::new(
        EnginePaths::from_root(env_path("OOOSPLAT_SFM_ENGINES")),
        |_| {},
    );
    let token = runner.process_manager.child_token();
    let accel: crate::engines::ColmapAccelerationStatus = serde_json::from_value(serde_json::json!({
        "backend":"cpu","detectionState":"unavailable","reasonCode":"noNvidiaGpu","reason":"fixture: ordinary Ceres",
        "requirements":{"minimumDriverVersion":"","minimumComputeCapability":""}
    })).unwrap();
    assert_eq!(
        crate::pipeline::ba_policy::VERSION,
        5,
        "run with the shipping defaults"
    );
    state.ba_policy_version = Some(crate::pipeline::ba_policy::VERSION);
    let request = serde_json::from_value(serde_json::json!({"mode":"materials","items":[
        {"id":"clip","source":{"kind":"video","path":"002cut.mp4"},"projection":"perspective"}
    ]}))
    .unwrap();
    let mut checkpoint = InputCheckpoint::new(request);
    checkpoint.sources.push(
        serde_json::from_value(serde_json::json!({
            "id":"clip","identity":"002cut","projection":"perspective","names":[],"originals":[]
        }))
        .unwrap(),
    );
    let mut expected_frames: BTreeSet<_> = plan
        .selected_frames
        .iter()
        .map(|f| f.source_frame_index)
        .collect();
    let mut previous = None;
    let mut results = vec![];
    for (stage, source_db, expected_sha, expected_registered) in [
        (
            "initial",
            initial_db.as_path(),
            "8868c9de68237b23c6f532c260c21fe52ad8043513f78912912af52fcf16a7d6",
            24,
        ),
        (
            "bridge",
            full_db.as_path(),
            "2470fc8b128527c2d9069ef971929e2df92318fab0e350ee69f800664c6f097a",
            56,
        ),
    ] {
        let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), output.join(stage));
        for dir in [
            &paths.logs,
            &paths.colmap,
            &paths.frames,
            &paths.colmap_frames,
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        for suffix in ["-wal", "-journal"] {
            let sidecar = source_db.with_file_name(format!(
                "{}{suffix}",
                source_db.file_name().unwrap().to_str().unwrap()
            ));
            assert!(!sidecar.exists() || fs::metadata(sidecar).unwrap().len() == 0);
        }
        assert_eq!(file_hash(source_db, &token).unwrap(), expected_sha);
        let db = paths.colmap.join("database.db");
        fs::copy(source_db, &db).unwrap();
        let names = {
            let conn = rusqlite::Connection::open_with_flags(
                &db,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let mut stmt = conn
                .prepare("SELECT name FROM images ORDER BY image_id")
                .unwrap();
            stmt.query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        let expected_names = expected_frames
            .iter()
            .map(|index| format!("frame_{index:010}.png"))
            .collect::<BTreeSet<_>>();
        assert_eq!(
            names.iter().cloned().collect::<BTreeSet<_>>(),
            expected_names
        );
        for (subdir, dest) in [
            ("frames", &paths.frames),
            ("colmap_frames", &paths.colmap_frames),
        ] {
            for name in &names {
                fs::copy(
                    original.join("work").join(subdir).join(name),
                    dest.join(name),
                )
                .unwrap();
            }
        }
        checkpoint.sources[0].names = names;
        state.inputs = Some(checkpoint.clone());
        let start = Instant::now();
        runner
            .collection_mapper(&paths, &checkpoint, &state, previous.as_deref(), &accel)
            .await
            .unwrap();
        let elapsed = start.elapsed().as_secs_f64();
        let (model, report) = best_model(
            &sparse_attempt(&paths, &state),
            expected_frames.len() as u64,
        )
        .unwrap();
        let registered = crate::planner::read_registered_source_indices(&model).unwrap();
        let native = fs::read_to_string(paths.logs.join("colmap.log")).unwrap();
        let command: Vec<_> = native.lines().map(str::trim).collect();
        for key in [
            "--Mapper.ba_global_frames_ratio",
            "--Mapper.ba_global_points_ratio",
        ] {
            assert!(command.windows(2).any(|pair| pair == [key, "1.30"]));
        }
        assert!(command
            .windows(2)
            .any(|pair| pair == ["--Mapper.ba_global_backend", "CERES"]));
        assert_eq!(registered.len() as u64, report.registered_images);
        assert_eq!(report.registered_images, expected_registered);
        results.push(serde_json::json!({"stage":stage,"input":report.input_images,"registered":report.registered_images,"points":report.points_3d,"mapperSeconds":elapsed}));
        if previous.is_none() {
            let bridge =
                crate::planner::plan_bridge_backfill(&plan, &registered, report.registered_images);
            assert_eq!(
                bridge.selected_frame_indices,
                historical.selected_frame_indices
            );
            assert_eq!(bridge.selected_frame_indices.len(), 11);
            expected_frames.extend(bridge.selected_frame_indices);
        } else {
            assert_eq!(registered, expected_frames);
        }
        previous = Some(model);
        assert_eq!(file_hash(source_db, &token).unwrap(), expected_sha);
    }
    assert_eq!(state_bytes, fs::read(original.join("state.json")).unwrap());
    crate::project::manager::atomic_write_json(&output.join("result.json"),&serde_json::json!({"baPolicyVersion":state.ba_policy_version,"bridgeIndices":historical.selected_frame_indices,"stages":results})).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires historical 201-image fixture, private output, and its CUDA device"]
async fn sfm_speed_native_201() {
    let original = env_path("OOOSPLAT_SFM_201");
    let output = fresh_fixture(
        &original,
        if cfg!(feature = "sfm-match-delta") {
            "combined-201"
        } else {
            "baseline-201"
        },
    );
    let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), output.clone());
    for dir in [
        &paths.logs,
        &paths.colmap,
        &paths.frames,
        &paths.masks,
        &paths.colmap_frames,
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    let state_bytes = fs::read(original.join("state.json")).unwrap();
    let mut state: PipelineStateFile = serde_json::from_slice(&state_bytes).unwrap();
    let mut c = state.inputs.take().unwrap();
    assert_eq!(
        c.sources.iter().map(|s| s.names.len()).collect::<Vec<_>>(),
        [78, 123]
    );
    let mut expected = BTreeSet::new();
    let old = read_model(&original.join("work/colmap/authoritative")).unwrap();
    for image in old.images {
        expected.insert(image.pose.name);
    }
    for (dir, dest) in [
        ("frames", &paths.frames),
        ("colmap_frames", &paths.colmap_frames),
        ("masks", &paths.masks),
    ] {
        for entry in fs::read_dir(original.join("work").join(dir)).unwrap() {
            let entry = entry.unwrap();
            assert!(entry.file_type().unwrap().is_file());
            fs::copy(entry.path(), dest.join(entry.file_name())).unwrap();
        }
    }
    let eng = env_path("OOOSPLAT_SFM_ENGINES");
    let runner = PipelineRunner::new(EnginePaths::from_root(eng), |_| {});
    let manager = ProjectManager::for_diagnostics(output.clone());
    let accel:crate::engines::ColmapAccelerationStatus=serde_json::from_value(serde_json::json!({
        "backend":"gpu","detectionState":"ready","reasonCode":"gpuReady","reason":"historical fixture: GPU 0",
        "device":{"index":0,"name":"fixture GPU 0","driverVersion":"","computeCapability":""},
        "requirements":{"minimumDriverVersion":"","minimumComputeCapability":""}
    })).unwrap();
    state.features_complete = false;
    state.matching_complete = false;
    state.reconstruction_complete = false;
    state.brush_complete = false;
    state.validated_output = None;
    state.brush_training = Default::default();
    state.gps = None;
    state.artifact_manifests = Default::default();
    state.ba_policy_version = Some(crate::pipeline::ba_policy::VERSION);
    c.expanded_matching = false;
    c.bridge_used = false;
    c.reference_image = None;
    c.source_adoption.clear();
    c.unused.clear();
    for s in &mut c.sources {
        s.adopted = 0;
    }
    state.inputs = Some(c.clone());
    let start = Instant::now();
    runner
        .apply_collection_focal_preflight(&manager, &paths, &mut state)
        .await
        .unwrap();
    c = state.inputs.clone().unwrap();
    runner
        .collection_features(&manager, &paths, &mut state, &mut c, &accel)
        .await
        .unwrap();
    let features = start.elapsed().as_secs_f64();
    let begin = Instant::now();
    runner
        .collection_matches(&paths, &c, state.preset, &accel, false, None)
        .await
        .unwrap();
    state.matching_complete = true;
    runner
        .record_collection_artifacts(&paths, &mut state)
        .await
        .unwrap();
    manager.write_state(&paths.state, &state).await.unwrap();
    let matching = begin.elapsed().as_secs_f64();
    let begin = Instant::now();
    state.actual_transparency = Some(
        runner
            .collection_mapper(&paths, &c, &state, None, &accel)
            .await
            .unwrap(),
    );
    let (seed, _) = best_model(&sparse_attempt(&paths, &state), 201).unwrap();
    let authority = paths.colmap.join("authoritative");
    read_model(&seed).unwrap().write(&authority).unwrap();
    state.reconstruction_complete = true;
    runner
        .record_collection_artifacts(&paths, &mut state)
        .await
        .unwrap();
    manager.write_state(&paths.state, &state).await.unwrap();
    let mapper = begin.elapsed().as_secs_f64();
    let log = paths.logs.join("colmap.log");
    let before = fs::metadata(&log).unwrap().len();
    let quality = state.preset;
    let begin = Instant::now();
    runner
        .collection_reconcile_after_bridge(&manager, &paths, &mut state, &mut c, quality, &accel)
        .await
        .unwrap();
    let expanded = begin.elapsed().as_secs_f64();
    let total = start.elapsed().as_secs_f64();
    let native_log = fs::read(&log).unwrap();
    let extra = String::from_utf8_lossy(&native_log[before as usize..]);
    let extra_mapper = extra.lines().filter(|l| l.trim() == "mapper").count();
    let names = read_model(&authority)
        .unwrap()
        .images
        .into_iter()
        .map(|i| i.pose.name)
        .collect::<BTreeSet<_>>();
    let lost = expected.difference(&names).collect::<Vec<_>>();
    let adopted = c
        .sources
        .iter()
        .map(|s| s.names.iter().filter(|n| names.contains(*n)).count())
        .collect::<Vec<_>>();
    let result = serde_json::json!({"ba_policy":state.ba_policy_version,"features_seconds":features,
        "matching_seconds":matching,"mapper_seconds":mapper,"reconcile_seconds":expanded,"sfm_seconds":total,
        "additional_mapper":extra_mapper,"additional_engine_log_bytes":extra.len(),"registered_by_source":adopted,
        "lost_vs_historical":lost,"registered_names":names});
    crate::project::manager::atomic_write_json(&output.join("result.json"), &result)
        .await
        .unwrap();
    assert_eq!(state_bytes, fs::read(original.join("state.json")).unwrap());
    assert!(c.expanded_matching && state.reconstruction_complete);
    if cfg!(feature = "sfm-match-delta") {
        assert_eq!(extra_mapper, 0);
        assert!(!extra.lines().any(|l| matches!(
            l.trim(),
            "matches_importer" | "vocab_tree_retriever" | "pose_prior_mapper"
        )))
    }
    assert_eq!(adopted, [78, 0]);
    assert!(lost.is_empty());
}

// Controlled positive counterexample. Restrict the old model to cameras outside
// the native first 30 hits, so that geometry at rank 31..60, not a pre-existing
// correspondence or random reinitialization, must connect the held-out frame.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires real features and images from the 349-image fixture"]
async fn sfm_speed_native_rank31() {
    use crate::engines::colmap::sfm_identity::{check, file_hash};
    let original = env_path("OOOSPLAT_SFM_349");
    let output = fresh_fixture(&original, "rank31-positive");
    let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), output.clone());
    fs::create_dir_all(&paths.colmap).unwrap();
    fs::create_dir_all(&paths.logs).unwrap();
    let runner = PipelineRunner::new(
        EnginePaths::from_root(env_path("OOOSPLAT_SFM_ENGINES")),
        |_| {},
    );
    let token = runner.process_manager.child_token();
    let original_db = original.join("work/colmap/database.db");
    for suffix in ["-wal", "-journal"] {
        let p = original_db.with_file_name(format!("database.db{suffix}"));
        assert!(!p.exists() || fs::metadata(p).unwrap().len() == 0);
    }
    let sha = file_hash(&original_db, &token).unwrap();
    let db = paths.colmap.join("database.db");
    fs::copy(&original_db, &db).unwrap();
    assert_eq!(file_hash(&db, &token).unwrap(), sha);
    let state: PipelineStateFile =
        serde_json::from_slice(&fs::read(original.join("state.json")).unwrap()).unwrap();
    let names = &state.inputs.as_ref().unwrap().sources[0].names;
    let target = &names[40];
    let bank: Vec<_> = names.iter().filter(|s| *s != target).cloned().collect();
    let manager = &runner.process_manager;
    let exe = &runner.engines.colmap;
    let log = paths.logs.join("colmap.log");
    let ranked = colmap::retrieve_reshoot_pairs(
        exe,
        &db,
        &bank,
        std::slice::from_ref(target),
        60,
        log.clone(),
        manager,
        None,
    )
    .await
    .unwrap();
    assert_eq!(ranked.len(), 60);
    assert!(ranked.iter().all(|(a, b)| a != target && b == target));
    let first = paths.colmap.join("input-pairs.txt");
    fs::write(
        &first,
        ranked[..30]
            .iter()
            .map(|(a, b)| format!("{a} {b}\n"))
            .collect::<String>(),
    )
    .unwrap();
    let first_names: BTreeSet<_> = ranked[..30].iter().map(|(n, _)| n).collect();
    let mut included: Vec<_> = names[15..67]
        .iter()
        .filter(|s| *s != target && !first_names.contains(*s))
        .cloned()
        .collect();
    included.push(target.clone());
    let views = paths.colmap.join("view-list.txt");
    fs::write(&views, included.join("\n")).unwrap();
    // Only this private copy is writable. Keep all old-old geometry unchanged.
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        let id: i64 = conn
            .query_row("SELECT image_id FROM images WHERE name=?1", [target], |r| {
                r.get(0)
            })
            .unwrap();
        for table in ["matches", "two_view_geometries"] {
            conn.execute(
                &format!(
                    "DELETE FROM {table} WHERE pair_id/2147483647=?1 OR pair_id%2147483647=?1"
                ),
                [id],
            )
            .unwrap();
        }
    }
    colmap::match_pairs(exe, &db, &first, log.clone(), manager, None, None)
        .await
        .unwrap();
    let images = original.join("work/colmap_frames"); // native Mapper only reads RGB here
    let reconstruct = |phase: &'static str| {
        let out = paths.colmap.join(phase);
        let views = &views;
        let db = &db;
        let images = &images;
        let log = log.clone();
        async move {
            colmap::map_reshoot(
                exe,
                db,
                colmap::ReshootMapperOptions {
                    allow_two_view_tracks: false,
                    images,
                    input: None,
                    output: &out,
                    image_list: views,
                    fixed_cameras: None,
                    panorama: false,
                },
                colmap::MapperBaPolicy {
                    policy_version: None,
                    automatic_optimization: false,
                    gpu_index: None,
                    allow_legacy: false,
                    panorama: false,
                    pose_priors: false,
                },
                log,
                manager,
                None,
            )
            .await
            .unwrap();
            let (model, _) = best_model(&out, 100).unwrap();
            read_model(&model)
                .unwrap()
                .images
                .into_iter()
                .map(|im| im.pose.name)
                .collect::<BTreeSet<_>>()
        }
    };
    let old = reconstruct("before").await;
    assert!(!old.contains(target));
    let before = expansion::graph(db.clone(), token.clone()).await.unwrap();
    let novel = expansion::without_stored(
        &db,
        expansion::unattempted(&first, ranked.clone(), &token).unwrap(),
        &token,
    )
    .unwrap();
    assert_eq!(novel, ranked[30..]);
    let accel=serde_json::from_value(serde_json::json!({
        "backend":"cpu","detectionState":"unavailable","reasonCode":"noNvidiaGpu","reason":"controlled positive",
        "requirements":{"minimumDriverVersion":"","minimumComputeCapability":""}
    })).unwrap();
    let change = runner
        .collection_matches(
            &paths,
            state.inputs.as_ref().unwrap(),
            state.preset,
            &accel,
            true,
            Some((novel, before)),
        )
        .await
        .unwrap();
    let expansion::Change::Verified(ref changed) = change else {
        panic!("non-geometric DB input changed")
    };
    assert!(change.needs_mapper() && !changed.is_empty());
    check(&token).unwrap();
    let new = reconstruct("after").await;
    crate::project::manager::atomic_write_json(&output.join("result.json"),&serde_json::json!({
        "first_k":30,"expanded_k":60,"submitted_novel":30,"changed_verified":changed.len(),
        "before":old.len(),"after":new.len(),"held_out_registered":new.contains(target),"lost_old":old.difference(&new).count()
    })).await.unwrap();
    assert!(old.is_subset(&new) && new.contains(target));
    assert_eq!(file_hash(&original_db, &token).unwrap(), sha);
}
