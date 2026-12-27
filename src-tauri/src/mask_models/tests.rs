use super::*;
use sha2::{Digest, Sha256};

// Only the offline import branch is used. No app data directory, web client
// or real model is needed, and every destination belongs to the test.
fn fixture() -> &'static Model {
    static MODEL: OnceLock<Model> = OnceLock::new();
    MODEL.get_or_init(|| Model {
        id: "sample".into(),
        name: "Sample".into(),
        repo: String::new(),
        version: "1234".into(),
        license: String::new(),
        files: [("onnx/model.onnx", "graph"), ("vocab.txt", "words")]
            .into_iter()
            .map(|(path, data)| FileSpec {
                path: path.into(),
                bytes: data.len() as u64,
                sha256: format!("{:x}", Sha256::digest(data.as_bytes())),
            })
            .collect(),
    })
}

#[test]
fn catalog_status_does_not_create_or_change_local_storage() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("components");
    let statuses = list_at(&root).unwrap();
    assert!(!root.exists());
    assert_eq!(statuses.len(), 2);
    for (status, (id, revision, count)) in statuses.iter().zip([
        ("sam", "e0218acf80c8609ba2c7e53ef9666927653193fa", 4),
        ("dino", "ff690b0a8050566c290287545bd059350f3e9096", 2),
    ]) {
        assert_eq!(status.model.id, id);
        assert_eq!(status.model.version, revision);
        assert_eq!(status.model.files.len(), count);
        assert_eq!(status.state, "missing");
        assert!(status.bytes > 0);
        assert_eq!(status.partial, 0);
    }
    assert_eq!(model("other").unwrap_err(), "unknown");

    let sam = model("sam").unwrap();
    let partial = staging(sam, &root, false);
    fs::create_dir_all(&partial).unwrap();
    let file = partial.join(sam.files[0].name());
    fs::write(&file, b"abc").unwrap();
    let statuses = list_at(&root).unwrap();
    assert_eq!((statuses[0].state, statuses[0].partial), ("missing", 3));
    assert_eq!(fs::read(file).unwrap(), b"abc");
    assert!(!sam.dir(&root).exists());
}

#[tokio::test]
async fn import_verifies_flat_files_and_never_replaces_an_installation() {
    let dest = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let m = fixture();
    let root = dest.path();
    let dir = m.dir(root);
    let vocab = source.path().join("vocab.txt");
    let stop = CancellationToken::new();
    let import = || install(root, m, Some(source.path()), |_| {}, &stop);
    fs::write(source.path().join("model.onnx"), b"graph").unwrap();
    assert_eq!(import().await, Err("invalid"));
    assert!(!dir.exists());
    fs::write(&vocab, b"wrong").unwrap(); // correct length, wrong digest
    assert_eq!(import().await, Err("invalid"));
    assert!(!dir.exists());
    fs::write(&vocab, b"words").unwrap();
    import().await.unwrap();
    assert!(!staging(m, root, true).exists());
    m.check(&dir).unwrap();
    assert_eq!(fs::read(dir.join("model.onnx")).unwrap(), b"graph");
    fs::write(vocab, b"wrong").unwrap();
    assert_eq!(import().await, Err("exists"));
    m.check(&dir).unwrap();
    assert_eq!(fs::read(dir.join("vocab.txt")).unwrap(), b"words");
}

#[tokio::test]
async fn import_and_removal_preserve_unrelated_files_and_precheck_every_entry() {
    let source = tempfile::tempdir().unwrap();
    let dest = tempfile::tempdir().unwrap();
    fs::write(source.path().join("model.onnx"), b"graph").unwrap();
    fs::write(source.path().join("vocab.txt"), b"words").unwrap();
    let m = fixture();
    let root = dest.path();
    let dir = m.dir(root);
    let stage = staging(m, root, true);
    fs::create_dir(&stage).unwrap();
    let unrelated = stage.join("notes.txt");
    fs::write(&unrelated, b"staging").unwrap();
    let cancel = CancellationToken::new();
    let import = || install(root, m, Some(source.path()), |_| {}, &cancel);
    import().await.unwrap();
    m.check(&dir).unwrap();
    assert_eq!(fs::read(&unrelated).unwrap(), b"staging");
    assert!(!dir.join("notes.txt").exists());
    assert_eq!(dir.read_dir().unwrap().count(), 2);

    let vocab = dir.join("vocab.txt");
    fs::remove_file(&vocab).unwrap();
    fs::create_dir(&vocab).unwrap();
    assert_eq!(remove_at(m, root), Err("storage"));
    assert!(vocab.is_dir());
    assert_eq!(fs::read(dir.join("model.onnx")).unwrap(), b"graph");
    fs::remove_dir(&vocab).unwrap();
    fs::write(&vocab, b"words").unwrap();
    fs::write(dir.join("extra.txt"), b"preserve").unwrap();
    remove_at(m, root).unwrap();
    assert!(!dir.exists());
    let retired: Vec<_> = root
        .read_dir()
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.join("extra.txt").is_file())
        .collect();
    assert_eq!(retired.len(), 1);
    assert_eq!(retired[0].read_dir().unwrap().count(), 1);
    import().await.unwrap();
    m.check(&dir).unwrap();
    assert_eq!(fs::read(retired[0].join("extra.txt")).unwrap(), b"preserve");
    assert_eq!(fs::read(unrelated).unwrap(), b"staging");
}

#[tokio::test]
async fn cancelling_even_at_final_progress_leaves_only_a_resumable_stage() {
    let source = tempfile::tempdir().unwrap();
    fs::write(source.path().join("model.onnx"), b"graph").unwrap();
    fs::write(source.path().join("vocab.txt"), b"words").unwrap();
    let m = fixture();
    for cutoff in [5, 10] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let stop = CancellationToken::new();
        let progress = |p: Progress| {
            assert_eq!(p.total, 10);
            if p.received == cutoff {
                stop.cancel();
            }
        };
        assert_eq!(
            install(root, m, Some(source.path()), progress, &stop).await,
            Err("paused")
        );
        assert!(!m.dir(root).exists());
        let stage = staging(m, root, true);
        assert_eq!(stage.read_dir().unwrap().count(), cutoff as usize / 5);
        install(
            root,
            m,
            Some(source.path()),
            |_| {},
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        m.check(&m.dir(root)).unwrap();
    }
}

#[test]
fn paused_transfer_still_excludes_reentry_until_lease_is_released() {
    let transfers = Transfers::default();
    let (lease, cancel) = transfers.reserve("sam").unwrap();
    assert!(matches!(transfers.reserve("sam"), Err("busy")));
    transfers.0.lock().unwrap().as_ref().unwrap().1.cancel();
    assert!(cancel.is_cancelled());
    assert!(matches!(transfers.reserve("dino"), Err("busy")));
    drop(lease);
    let (_second, next) = transfers.reserve("dino").unwrap();
    assert!(!next.is_cancelled());
}

// Run alone with --exact in a fresh process. The shared app-data override is
// deliberately set before any host operation, including the first status read.
#[cfg(all(windows, debug_assertions, not(feature = "e2e")))]
#[tokio::test]
#[ignore = "requires private locked models, a CPU worker pack and a 2048x1024 RGB fixture"]
async fn native_offline_mask_import_and_cli_edits() {
    use crate::{engines::EnginePaths, pipeline::ai_mask, project::catalog};
    use ooo_splat_inference::sha256;
    use serde_json::json;

    let path = |key| PathBuf::from(std::env::var_os(key).unwrap());
    let src = path("OOOSPLAT_MASK_TEST_MODELS");
    let out = path("OOOSPLAT_MASK_TEST_OUTPUT");
    assert!(out.is_absolute() && src.is_absolute());
    assert!(path("OOOSPLAT_INFERENCE_RESOURCES").is_file());
    assert!(std::env::var_os("OOOSPLAT_BRUSH").is_none());
    fs::create_dir(&out).unwrap();
    let app = out.join("app-data");
    fs::create_dir(&app).unwrap();
    catalog::INSV_TEST_APP_DATA.set(app.clone()).unwrap();
    let installed = root().unwrap();
    assert_eq!(installed, app.join("mask-models"));
    assert!(mask_model_status()
        .await
        .unwrap()
        .iter()
        .all(|s| s.state == "missing"));
    create(&installed).unwrap();
    for id in ["sam", "dino"] {
        install(
            &installed,
            model(id).unwrap(),
            Some(&src.join(id)),
            |_| {},
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    }
    let status = mask_model_status().await.unwrap();
    assert_eq!(status.len(), 2);
    assert!(status
        .iter()
        .all(|s| s.state == "installed" && s.partial == 0));
    fs::write(
        out.join("status.json"),
        serde_json::to_vec_pretty(&status).unwrap(),
    )
    .unwrap();

    let input = out.join("image.png");
    let original = path("OOOSPLAT_MASK_TEST_IMAGE");
    fs::copy(&original, &input).unwrap();
    let rgb = image::open(&input).unwrap().into_rgb8();
    assert_eq!(rgb.dimensions(), (2048, 1024));
    let engines = EnginePaths::from_root(out.join("engines"));
    let base = out.join("base");
    let edited = out.join("edited");
    let mut recipe = json!({"version":1, "bounds":[2300,4000,3250,6900], "strokes":[]});
    let read_recipe = |name: &str, value: &serde_json::Value| {
        let file = out.join(name);
        fs::write(&file, serde_json::to_vec_pretty(value).unwrap()).unwrap();
        ai_mask::Recipe::from_cli(None, Some(&file), false).unwrap()
    };
    let first = read_recipe("base.json", &recipe);
    let receipt = ai_mask::export_view(&engines, &input, &base, 0, first, false)
        .await
        .unwrap();
    let hashes = || {
        ["mask.png", "preview.png", "receipt.json"].map(|name| sha256(&base.join(name)).unwrap())
    };
    let before = hashes();
    let mask = image::open(base.join("mask.png")).unwrap().into_luma8();
    // Place disjoint brushes on opposite sides of the selected object's left edge.
    let (x, y) = (420u32..700)
        .flat_map(|y| (470u32..665).map(move |x| (x, y)))
        .filter(|&(x, y)| mask.get_pixel(x - 12, y)[0] == 0 && mask.get_pixel(x + 12, y)[0] == 255)
        .min_by_key(|&(x, y)| x.abs_diff(510).pow(2) + y.abs_diff(550).pow(2))
        .expect("object edge");
    let stroke = |cx: u32, keep| {
        json!({"frame":0, "keep":keep, "radius":80,
        "points":[[(cx*10000+1023)/2047,(y*10000+511)/1023]]})
    };
    recipe["strokes"] = json!([stroke(x - 12, true), stroke(x + 12, false)]);
    let second = read_recipe("edited.json", &recipe);
    let changed = ai_mask::export_view(&engines, &input, &edited, 0, second, false)
        .await
        .unwrap();
    assert_eq!(before, hashes());
    assert_eq!(sha256(&original).unwrap(), sha256(&input).unwrap());
    assert_eq!(receipt["identity"], changed["identity"]);
    assert_eq!(changed["recipe"]["strokes"], recipe["strokes"]);
    let result = image::open(edited.join("mask.png")).unwrap().into_luma8();
    for (dir, data, record) in [(&base, &mask, &receipt), (&edited, &result, &changed)] {
        let disk: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("receipt.json")).unwrap()).unwrap();
        assert_eq!(&disk, record);
        assert_eq!(disk["maskSha256"], sha256(&dir.join("mask.png")).unwrap());
        assert_eq!(disk["models"], json!(revisions(false)));
        let preview = image::open(dir.join("preview.png")).unwrap().into_rgba8();
        assert_eq!(data.dimensions(), rgb.dimensions());
        assert_eq!(preview.dimensions(), rgb.dimensions());
        assert!(preview
            .pixels()
            .zip(rgb.pixels())
            .zip(data.pixels())
            .all(|((p, c), m)| p.0 == [c[0], c[1], c[2], m[0]]));
    }
    let (mut added, mut removed) = (0, 0);
    for (u, v, p) in mask.enumerate_pixels() {
        // 80/10000 of the short edge gives r=8.192, floor(r²)=67.
        let inside = |cx| u.abs_diff(cx).pow(2) + v.abs_diff(y).pow(2) <= 67;
        let expected = if inside(x - 12) {
            255
        } else if inside(x + 12) {
            0
        } else {
            p[0]
        };
        assert_eq!(result.get_pixel(u, v)[0], expected, "pixel {u},{v}");
        added += u32::from(expected > p[0]);
        removed += u32::from(expected < p[0]);
    }
    assert!(added > 0 && removed > 0);
    println!(
        "base={before:?} edited={} added={added} removed={removed} outside_edits=0",
        changed["maskSha256"]
    );

    // Only mutate the physical import copy. Restore it before asserting rejection.
    let vocab = model("dino").unwrap().dir(&installed).join("vocab.txt");
    let mut bytes = fs::read(&vocab).unwrap();
    bytes[0] ^= 1;
    fs::write(&vocab, &bytes).unwrap();
    let rejected = verify_installed(true).await;
    bytes[0] ^= 1;
    fs::write(&vocab, &bytes).unwrap();
    assert_eq!(rejected, Err("invalid"));
    verify_installed(true).await.unwrap();
}

#[cfg(windows)]
#[tokio::test]
#[ignore = "explicit network opt-in for the locked small vocabulary only"]
async fn native_recover_partial_vocabulary() {
    let dir = PathBuf::from(std::env::var_os("OOOSPLAT_MASK_TEST_VOCAB_DIR").unwrap());
    assert!(dir.is_absolute());
    let m = model("dino").unwrap();
    let spec = m.files.iter().find(|f| f.path == "vocab.txt").unwrap();
    assert_eq!(spec.bytes, 231508);
    let source = PathBuf::from(std::env::var_os("OOOSPLAT_MASK_TEST_MODELS").unwrap())
        .join("dino/vocab.txt");
    spec.verify(&source).unwrap();
    fs::create_dir(&dir).unwrap();
    let file = dir.join(spec.name());
    let pos = spec.bytes - 4096;
    fs::write(&file, &fs::read(source).unwrap()[..pos as usize]).unwrap();
    download::Download::new()
        .unwrap()
        .fetch_file(m, spec, &file, pos, |_| {})
        .await
        .unwrap();
    spec.verify(&file).unwrap();
    println!(
        "verified {} bytes from {pos}-byte partial (206 or 200)",
        spec.bytes
    );
}
