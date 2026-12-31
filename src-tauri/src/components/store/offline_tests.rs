use super::*;
use crate::components::{
    catalog,
    maintenance::import_files,
    store::offline::{Folder, Issue},
};

fn write(base: &Path, id: &str) -> Package {
    let mut bundle = Bundle::new("1");
    bundle.package.id = id.into();
    bundle.index["id"] = json!(id);
    bundle.write(&base.join(format!("{id}.ooc")))
}

#[tokio::test]
async fn invalid_model_in_mixed_selection_cannot_partially_install_an_engine() {
    use crate::components::maintenance::{import_files_at, import_mask_archive};
    let f = Fixture::new();
    let models = f.base.join("models");
    let token = CancellationToken::new();
    let runtime = write(&f.base, catalog::RUNTIME);
    let packages = catalog::model_packages().unwrap();
    let sam = catalog::find(&packages, "sam").unwrap();
    assert!(
        !import_mask_archive(&models, "sam", &f.base, &token, |_, _| {})
            .await
            .unwrap()
    );
    fs::write(f.base.join("sam (2).ooc"), b"truncated").unwrap();
    assert_eq!(
        import_mask_archive(&models, "sam", &f.base, &token, |_, _| {}).await,
        Err("incompletePackage")
    );
    let error = import_files_at(
        &f.root,
        Some(&models),
        &f.base,
        &[&runtime, sam],
        &token,
        |_, _, _| {},
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.details.unwrap(),
        json!({"packageId":"sam", "issue":"incomplete"})
    );
    assert!(!f.root.exists() && !models.exists());
}

#[tokio::test]
#[ignore = "Requires five pinned local packages; uses a small inert runtime fixture to avoid installing a second 5 GB runtime"]
async fn mixed_six_package_import_keeps_models_out_of_engine_storage() {
    use crate::components::maintenance::import_files_at;
    let f = Fixture::new();
    let models = f.base.join("models");
    let source = PathBuf::from(std::env::var_os("OOOSPLAT_MASK_PACKAGES_QA").unwrap())
        .canonicalize()
        .unwrap();
    let mut packages = catalog::offline_packages().unwrap();
    assert_eq!(packages.len(), 6);
    for p in &mut packages {
        if p.id == catalog::RUNTIME {
            *p = write(&f.base, catalog::RUNTIME);
        } else {
            let name = format!("{}.ooc", p.id);
            let original = source.join(&name).canonicalize().unwrap();
            assert_eq!(original.parent(), Some(source.as_path()));
            assert_eq!(fs::copy(original, f.base.join(name)).unwrap(), p.bytes);
        }
    }
    let plan: Vec<_> = catalog::OPTIONAL
        .iter()
        .chain(catalog::MODELS)
        .map(|id| catalog::find(&packages, id).unwrap())
        .collect();
    let token = CancellationToken::new();
    let done = import_files_at(
        &f.root,
        Some(&models),
        &f.base,
        &plan,
        &token,
        |p, step, _| {
            if step == "done" {
                println!("installed: {}", p.id);
            }
        },
    )
    .await
    .unwrap();
    assert_eq!(
        done,
        plan.iter().map(|p| &p.id).cloned().collect::<Vec<_>>()
    );
    for &id in catalog::MODELS {
        assert!(crate::mask_models::installed_at(&models, id).await.unwrap());
        assert!(!f.root.join(id).exists());
    }
    for &id in catalog::OPTIONAL {
        verify(&f.root, catalog::find(&packages, id).unwrap(), &token)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn cancelling_between_activations_reports_only_committed_ids_and_keeps_source_files() {
    let f = Fixture::new();
    let runtime = write(&f.base, catalog::RUNTIME);
    let engine = write(&f.base, "instantgs");
    let cancel = CancellationToken::new();
    let error = import_files(
        &f.root,
        &f.base,
        &[&runtime, &engine],
        &cancel,
        |p, step, _| {
            if step == "done" && p.id == catalog::RUNTIME {
                cancel.cancel();
            }
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "CANCELLED");
    assert_eq!(
        error.details.unwrap(),
        json!({"completed":["gpu-runtime"],"packageId":"instantgs"})
    );
    assert!(state(&f.root, &runtime).installed);
    assert!(!state(&f.root, &engine).installed);
    assert!(f.base.join("gpu-runtime.ooc").exists());
    assert!(f.base.join("instantgs.ooc").exists());
    let token = CancellationToken::new();
    assert_eq!(
        import_files(&f.root, &f.base, &[&engine], &token, |_, _, _| {})
            .await
            .unwrap(),
        ["instantgs"]
    );
    for p in [&runtime, &engine] {
        verify(&f.root, p, &token).await.unwrap();
    }
}

#[tokio::test]
async fn scan_prefers_the_first_valid_copy_and_never_writes_or_trusts_the_directory_index() {
    let f = Fixture::new();
    let file = f.base.join("flashsfm.ooc");
    let p = write(&f.base, "flashsfm");
    let bytes = fs::read(&file).unwrap();
    fs::write(&file, vec![0; bytes.len()]).unwrap();
    fs::write(f.base.join("index.json"), b"malformed index").unwrap();
    let cancel = CancellationToken::new();
    let dir = Folder::open(&f.base).await.unwrap();
    assert_eq!(
        dir.find(&p, &cancel, |_| {}).await.unwrap().err(),
        Some(Issue::Invalid)
    );
    for suffix in [" (1)", "(2)", "（3）"] {
        let name = format!("FlashSFM{suffix}.OOC");
        let copy = f.base.join(&name);
        fs::write(&copy, &bytes).unwrap();
        let dir = Folder::open(&f.base).await.unwrap();
        let result = dir.find(&p, &cancel, |_| {}).await.unwrap().unwrap();
        assert_eq!(result.name, name);
        drop(result);
        fs::remove_file(copy).unwrap();
    }
    assert!(!f.root.exists());
    assert_eq!(fs::read(&file).unwrap(), vec![0; bytes.len()]);
}

#[tokio::test]
async fn changed_after_scan_or_missing_selection_cannot_leave_a_runtime_behind() {
    let f = Fixture::new();
    let runtime = write(&f.base, catalog::RUNTIME);
    let p = write(&f.base, "flashsfm");
    let cancel = CancellationToken::new();
    let dir = Folder::open(&f.base).await.unwrap();
    assert!(dir.find(&p, &cancel, |_| {}).await.unwrap().is_ok());
    let file = f.base.join("flashsfm.ooc");
    for (len, issue) in [
        (Some(p.bytes), "invalid"),
        (Some(3), "incomplete"),
        (None, "missing"),
    ] {
        if let Some(len) = len {
            fs::write(&file, vec![0; len as usize]).unwrap();
        } else {
            fs::remove_file(&file).unwrap();
        }
        let error = import_files(&f.root, &f.base, &[&runtime, &p], &cancel, |_, _, _| {})
            .await
            .unwrap_err();
        assert_eq!(
            error.details.unwrap(),
            json!({"packageId":"flashsfm","issue":issue})
        );
        assert!(!f.root.exists());
    }
}
