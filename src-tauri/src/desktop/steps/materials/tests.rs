use super::*;
#[test]
fn unknown_sensor_is_not_proof_for_mixed_materials() {
    let mut camera = Camera::default();
    assert!(camera.merge(Camera::default(), true).is_err());
    camera.merge(Camera::default(), false).unwrap();
}

#[test]
fn opaque_is_an_actual_native_precision_property() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("input.png");
    let target = temp.path().join("output.png");
    let token = CancellationToken::new();
    for a in [0u16, 65534, 65535] {
        image::ImageBuffer::from_pixel(6, 4, image::Rgba([123, 345, 567, a]))
            .save(&source)
            .unwrap();
        let data = fs::read(&source).unwrap();
        let out = stage_photo(&source, &target, &token);
        assert_eq!(out.is_ok(), a == 65535);
        assert_eq!(target.exists(), a == 65535);
        assert_eq!(fs::read(&source).unwrap(), data);
    }
    assert_eq!(
        image::open(&target).unwrap().color(),
        image::ColorType::Rgb16
    );
    assert_eq!(
        image::open(target).unwrap().to_rgb16().get_pixel(1, 1).0,
        [123, 345, 567]
    );
}

#[tokio::test]
#[ignore = "Requires bundled FFmpeg and FFprobe binaries"]
async fn real_ffmpeg_batch_checks_camera_and_tracks_each_original_frame() {
    let engines = EnginePaths::from_root(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("engines"),
    );
    let dir = tempfile::tempdir().unwrap();
    let make_clip = |name: &str, focal: &str| {
        let path = dir.path().join(name);
        let result = std::process::Command::new(&engines.ffmpeg)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x192:rate=12:duration=9",
                "-threads",
                "1",
                "-c:v",
                "mpeg4",
                "-movflags",
                "use_metadata_tags",
                "-metadata",
                "model=Fixture Camera",
                "-metadata",
                focal,
            ])
            .arg(&path)
            .status()
            .unwrap();
        assert!(result.success());
        path
    };
    let left = make_clip("clip one.mp4", "focal_length=35 mm");
    let right = make_clip("clip two.mov", "focal_length=35 mm");
    let other = make_clip("different.mp4", "focal_length=50 mm");
    let process = ProcessManager::new();
    let shots = [Some(8.0), Some(6.0)];
    let policy = GenerationPolicy::default().for_new_task();
    let err = Batch::inspect(
        &[left.clone(), other],
        &engines,
        &process,
        Quality::Balanced,
        policy.clone(),
        &shots,
    )
    .await
    .err()
    .expect("different focal lengths must fail before extraction");
    assert_eq!(
        err.details.as_ref().map(|details| &details["reason"]),
        Some(&json!("camera")),
        "{err:?}"
    );
    let batch = Batch::inspect(
        &[left.clone(), right.clone()],
        &engines,
        &process,
        Quality::Balanced,
        policy,
        &shots,
    )
    .await
    .unwrap();
    let planned = batch
        .parts
        .iter()
        .flat_map(|(index, part)| {
            let Part::Video(_, plan) = part else { panic!() };
            plan.selected_frames
                .iter()
                .map(move |v| (*index, v.source_frame_index))
        })
        .collect::<Vec<_>>();
    assert!(planned.iter().any(|v| v.0 == 0) && planned.iter().any(|v| v.0 == 1));
    let output = dir.path().join("merged");
    let receipt = batch
        .stage(&engines, &process, output.clone())
        .await
        .unwrap();
    assert_eq!(receipt["frameCount"], planned.len());
    let source_map: Value =
        serde_json::from_slice(&fs::read(output.join("source-map.json")).unwrap()).unwrap();
    let views = source_map["views"].as_array().unwrap();
    assert_eq!(views.len(), planned.len());
    for ((i, frame), view) in planned.iter().zip(views) {
        assert_eq!(view["sourceIndex"], *i);
        assert_eq!(view["sourceFrameIndex"], *frame);
        assert_eq!(
            image::image_dimensions(
                output
                    .join("images")
                    .join(view["preparedName"].as_str().unwrap())
            )
            .unwrap(),
            (320, 192)
        );
    }
    assert!(left.is_file() && right.is_file());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Requires OOOSPLAT_MATERIALS_QA: 32 overlapping test photos and the bundled COLMAP"]
async fn real_colmap_cpu_reconstructs_prepared_loose_photos() {
    use crate::engines::colmap;
    let engines = EnginePaths::from_root(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("engines"),
    );
    let sample = PathBuf::from(std::env::var_os("OOOSPLAT_MATERIALS_QA").unwrap());
    let photos = video::list_images(&sample).unwrap();
    assert_eq!(photos.len(), 32);
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let process = ProcessManager::new();
    let batch = Batch::inspect(
        &photos,
        &engines,
        &process,
        Quality::Balanced,
        GenerationPolicy::default().for_new_task(),
        &[],
    )
    .await
    .unwrap();
    let output = root.join("extract");
    let result = batch
        .stage(&engines, &process, output.clone())
        .await
        .unwrap();
    assert_eq!(result["frameCount"], photos.len());
    let images = output.join("images");
    let database = root.join("database.db");
    let list = root.join("feature-images.txt");
    let names: Vec<_> = video::list_images(&images)
        .unwrap()
        .iter()
        .map(|p| dataset::image_name(p).unwrap())
        .collect();
    assert_eq!(names.len(), photos.len());
    write_new(&list, names.join("\n").as_bytes()).unwrap();

    colmap::require_verified_cli(&engines.colmap).unwrap();
    colmap::extract_group(
        &engines.colmap,
        &database,
        colmap::ReshootFeatureOptions {
            images: &images,
            list: &list,
            masks: None,
            panorama_dimensions: None,
            existing_camera_id: None,
            camera_params: None,
            max_size: 1280,
            max_features: 4096,
        },
        root.join("features.log"),
        &process,
        None,
        None,
        false,
    )
    .await
    .unwrap();
    colmap::match_exhaustive(
        &engines.colmap,
        &database,
        root.join("match.log"),
        &process,
        None,
        None,
    )
    .await
    .unwrap();
    let sparse = root.join("sparse");
    colmap::map_visual(
        &engines.colmap,
        &database,
        &images,
        None,
        &sparse,
        true,
        colmap::MapperBaPolicy::for_mapper(None, false, None),
        colmap::MapperScope::OrdinaryVisual,
        root.join("map.log"),
        &process,
        None,
    )
    .await
    .unwrap();
    let (_, report) = colmap::select_reconstruction_model(&sparse, photos.len() as u64)
        .unwrap()
        .expect("a valid sparse model");
    println!(
        "Registered {}/{} views, {} sparse points",
        report.registered_images, report.input_images, report.points_3d
    );
    assert!(report.registered_images >= 2 && report.points_3d > 0);
}

#[test]
fn conflicting_stream_and_movie_tags_are_never_a_camera_proof() {
    let mut data = json!({
        "streams":[{"tags":{"com.apple.quicktime.model":"Fixture Camera","FOCAL_LENGTH":"35 mm"}}],
        "format":{"tags":{"model":"fixture camera","FocalLength":"35.0"}}
    });
    let compatible = Camera::video(&data).unwrap();
    Camera::default().merge(compatible, true).unwrap();
    data["format"]["tags"]["FocalLength"] = json!("50");
    assert!(Camera::video(&data).is_err());
    data["format"]["tags"] = json!({"camera_model":"Other camera"});
    assert!(Camera::video(&data).is_err());
}
