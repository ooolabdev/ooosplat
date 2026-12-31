//! Explicit offline end-to-end check. Run alone: the profile override lasts
//! until this libtest process exits. No desktop profile or registry is opened.
use super::*;
use crate::{desktop::steps, process::ProcessManager};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{fs, sync::Arc, time::Instant};
use tokio_util::sync::CancellationToken;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Requires pinned .ooc files, isolated scratch folder, prepared photos, and an idle validated NVIDIA adapter"]
async fn offline_generation() {
    assert!(std::env::args().any(|arg| arg == "--exact"));
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let base = PathBuf::from(std::env::var_os("OOOSPLAT_OPTIONAL_QA").unwrap());
    assert!(base
        .canonicalize()
        .unwrap()
        .starts_with(repo.join(".cache").canonicalize().unwrap()));
    let source = base.join("release-candidate");
    let images = base.join("baseline/images");
    assert_eq!(fs::read_dir(&images).unwrap().count(), 32);
    let profile = base.join("component-profile");
    fs::create_dir_all(&profile).unwrap();
    assert!(!profile.join("component-storage.json").exists());
    crate::project::catalog::INSV_TEST_APP_DATA
        .set(profile.clone())
        .unwrap();
    let installed = root().unwrap();
    assert_eq!(installed, profile.join("engine-components"));
    let engines = EnginePaths::from_root(repo.join("engines"));
    assert!(engines.brush.is_file() && engines.colmap.is_file());
    let hardware = hardware::inspect(&engines, true).await;
    let compat = hardware.check(catalog::RUNTIME, None);
    println!("Admission: {compat:?}");
    let gpu = Some(
        compat
            .compatible_gpus
            .first()
            .expect("no tested GPU")
            .clone(),
    );
    let packages = catalog::packages().unwrap();
    let cancel = CancellationToken::new();
    for &id in catalog::ENGINES {
        hardware
            .check(id, gpu.as_deref())
            .require_cuda_ordinal()
            .unwrap();
        let plan =
            maintenance::import_plan(&installed, &packages, &[id.to_owned()], true, &hardware)
                .unwrap();
        for p in plan {
            let start = Instant::now();
            let archive = source.join(format!("{}.ooc", p.id));
            store::install(&installed, p, Some(&archive), &cancel, |_| {})
                .await
                .unwrap();
            println!("Imported {} in {:?}", p.id, start.elapsed());
        }
        assert!(
            maintenance::import_plan(&installed, &packages, &[id.to_owned()], true, &hardware)
                .unwrap()
                .is_empty()
        );
    }
    let run = base.join(format!("proof-{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir(&run).unwrap();
    println!("Private outputs: {}", run.display());
    let process = ProcessManager::new();
    for engine in ["flashsfm", "vggt-mu", "colmap"] {
        let start = Instant::now();
        let output = run.join(engine);
        let args = steps::SfmArgs {
            engine: Some(engine.into()),
            engine_args: None,
            project: Default::default(),
            step: None,
            max_features: None,
            max_image_size: None,
            input: images.clone(),
            output: output.clone(),
            quality: None,
            matching: None,
            accept_small_image_warning: false,
            gpu: gpu.clone(),
        };
        steps::preflight_sfm(&engines, &args).await.unwrap();
        fs::create_dir(&output).unwrap();
        let reconstructed = Box::pin(steps::sfm(&engines, &process, args))
            .await
            .unwrap();
        if engine != "colmap" {
            assert_eq!(reconstructed["engine"], engine);
        }
        println!("Reconstructed {engine} in {:?}", start.elapsed());
        fs::write(
            run.join(format!("{engine}.json")),
            serde_json::to_vec_pretty(&reconstructed).unwrap(),
        )
        .unwrap();
        for trainer in ["instantgs", "brush"] {
            let train = run.join(format!("{engine}-{trainer}"));
            let start = Instant::now();
            let args = steps::TrainArgs {
                engine: Some(trainer.into()),
                engine_args: None,
                project: Default::default(),
                input: output.clone(),
                output: train.clone(),
                quality: None,
                max_splats: None,
                max_resolution: None,
                steps: if trainer == "brush" {
                    std::num::NonZeroU32::new(1000)
                } else {
                    None
                },
                gpu: gpu.clone(),
            };
            steps::preflight_train(&engines, &args).await.unwrap();
            fs::create_dir(&train).unwrap();
            let result = Box::pin(steps::train(&engines, &process, args, Arc::new(|_| {})))
                .await
                .unwrap();
            let delivered = train.join("final.ply");
            let bytes = fs::metadata(&delivered).unwrap().len();
            assert!(bytes > 1024);
            assert_eq!(result["actualParameters"]["steps"], 1000);
            assert_eq!(result["fileSize"], bytes);
            assert!(result["splatCount"].as_u64().unwrap() > 0);
            assert_eq!(result["finalPly"], json!(delivered));
            let mut digest = Sha256::new();
            std::io::copy(&mut fs::File::open(&delivered).unwrap(), &mut digest).unwrap();
            assert_eq!(result["sha256"], format!("{:x}", digest.finalize()));
            println!(
                "{engine} → {trainer} in {:?}, {bytes} bytes",
                start.elapsed()
            );
            let record =
                json!({"result":result,"bytes":bytes,"elapsed":start.elapsed().as_secs_f64()});
            fs::write(
                run.join(format!("{engine}-{trainer}.json")),
                serde_json::to_vec_pretty(&record).unwrap(),
            )
            .unwrap();
        }
    }
}
