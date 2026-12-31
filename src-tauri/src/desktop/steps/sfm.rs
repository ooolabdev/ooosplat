use super::{
    dataset, materials,
    workspace::{
        self, blocking, check_cancel, child, copy_new, invalid, missing, required_file,
        unsupported, write_new, Device,
    },
    Matching, SfmArgs, SfmStep,
};
use crate::{
    engines::{colmap, EnginePaths},
    pipeline::{
        ba_policy, generation_policy::GenerationPolicy, input_admission,
        inputs::GenerationInputCount, sqlite_recovery, standalone_geometry,
    },
    process::ProcessManager,
    reconstruction::{direct_input, geometry},
    tasks::{Result, ServiceError},
    video::{self, image_projection},
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

mod component;

impl SfmArgs {
    pub(crate) fn validate_options(&self) -> Result<()> {
        if Component::requested(self)?.is_some() {
            crate::components::validate_options(
                self.engine.as_deref().expect("component engine"),
                self.engine_args.as_deref(),
            )?;
        }
        Ok(())
    }
}
mod selection;
#[cfg(test)]
mod tests;

use component::Component;

const DATABASE: &str = "database.db";
const PINHOLE: i32 = 1;
const SIMPLE_RADIAL: i32 = 2;

#[derive(Debug)]
struct Photos {
    directory: PathBuf,
    names: Vec<String>,
    width: u32,
    height: u32,
}

impl Photos {
    fn inspect(
        args: &SfmArgs,
        component: Option<Component>,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        use SfmStep::*;
        let new_input = matches!(args.step, None | Some(Features));
        let matching = matches!(args.step, None | Some(Match));
        if !matching && args.matching.is_some() {
            return Err(invalid("--matching 只适用于 sfm 或 sfm match"));
        }
        if !new_input && args.accept_small_image_warning {
            return Err(invalid("小图片集确认只适用于 sfm 或 sfm features"));
        }
        workspace::check_gpu_id(args.gpu.as_deref())?;
        dataset::reject_sidecars(&args.input)?;
        let images = child(&args.input, "images")?;
        let directory = if images.is_dir() {
            images
        } else if new_input {
            args.input.clone()
        } else {
            return Err(missing("images/"));
        };
        if new_input {
            // A features request may use prepared ordinary photos. It must
            // never be a back door for importing a disabled COLMAP project.
            if child(&args.input, "sparse")?.try_exists()?
                || input_admission::path_contains_colmap_input(&args.input)?
            {
                input_admission::ensure_colmap_import_enabled()?;
            }
        } else {
            closed_database(&args.input)?;
        }
        for entry in fs::read_dir(&directory)? {
            check_cancel(cancel)?;
            let entry = entry?;
            let path = child(&directory, entry.file_name())?;
            if !entry.file_type()?.is_file()
                || (!video::is_image_file(&path)
                    && !path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("log")))
            {
                return Err(unsupported(
                    "SfM 只接受同一目录下的普通 JPG、JPEG、PNG 照片",
                ));
            }
        }
        if new_input {
            input_admission::ensure_new_paths_supported(std::slice::from_ref(&directory))?;
        }
        let files = video::list_images(&directory)?;
        let count = GenerationInputCount {
            images: files.len() as u64,
            has_video: false,
        };
        count.require_minimum(false)?;
        if component == Some(Component::Flash) && count.images < 3 {
            return Err(ServiceError::new(
                "INSUFFICIENT_IMAGES",
                "FlashSfM 至少需要 3 张照片",
            ));
        }
        if component == Some(Component::VggtMu) && count.images > 32 {
            return Err(unsupported("当前 VGGT-μ 配方最多支持 32 张照片"));
        }
        let analysis = image_projection::analyze_files(&files, String::new(), false)?;
        if !dataset::within_decode_limit(analysis.info.width, analysis.info.height)
            || analysis.detection.requires_choice
            || analysis
                .images
                .iter()
                .any(|image| image.orientation != 1 || image.complete_erp || image.unsupported)
        {
            return Err(unsupported(
                "自定义档只接受已校正方向的普通透视照片，全景或未确认的 2:1 投影请使用预设档位",
            ));
        }
        materials::verify_photos(&analysis, false, cancel)?;
        if component.is_some() {
            component::require_rgb(&files, cancel)?;
        }
        if new_input && count.needs_small_warning(false) && !args.accept_small_image_warning {
            return Err(crate::error::SplatError::SmallImageSet {
                images: count.images,
                vggt_candidate: component != Some(Component::VggtMu)
                    && component::require_rgb(&files, cancel).is_ok(),
            }
            .into());
        }
        if component.is_none() && matching && count.images > 100 && args.matching.is_none() {
            return Err(ServiceError::new(
                "CONFIRMATION_REQUIRED",
                "超过 100 张照片，请指定 --matching sequential 或 exhaustive",
            ));
        }
        let names = files
            .iter()
            .map(|path| dataset::image_name(path))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            directory,
            names,
            width: analysis.info.width,
            height: analysis.info.height,
        })
    }

    fn copy_images(&self, root: &Path, cancel: &CancellationToken) -> Result<()> {
        let images = root.join("images");
        fs::create_dir(&images)?;
        for name in &self.names {
            let source = required_file(&self.directory, name)?;
            materials::stage_photo(&source, &images.join(name), cancel)?;
        }
        Ok(())
    }

    fn stage(&self, args: &SfmArgs, scratch: &Path, cancel: &CancellationToken) -> Result<()> {
        self.copy_images(&args.output, cancel)?;
        if matches!(args.step, Some(SfmStep::Match | SfmStep::Map)) {
            let source = closed_database(&args.input)?;
            copy_new(&source, &scratch.join(DATABASE), cancel)?;
            closed_database(&args.input)?;
        }
        Ok(())
    }
}

fn closed_database(root: &Path) -> Result<PathBuf> {
    let path = required_file(root, DATABASE)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        if child(root, format!("{DATABASE}{suffix}"))?.try_exists()? {
            return Err(ServiceError::new(
                "INPUT_CHANGED",
                "COLMAP 数据库尚未收尾，不能只复制主文件",
            ));
        }
    }
    Ok(path)
}

pub(super) fn publish_database(
    output: &Path,
    scratch: tempfile::TempDir,
    cancel: &CancellationToken,
) -> Result<()> {
    // SQLite can keep even an idle rollback journal under exclusive locking.
    // Backup verifies both databases, checkpoints and closes them, then syncs
    // the standalone snapshot. Never publish its transient file family.
    let snapshot = scratch.path().join("sealed.db");
    if snapshot.try_exists()? {
        return Err(invalid("Unexpected SfM snapshot"));
    }
    sqlite_recovery::copy_owned_database(
        output,
        &scratch.path().join(DATABASE),
        &snapshot,
        cancel,
    )?;
    tempfile::TempPath::try_from_path(snapshot)?
        .persist_noclobber(output.join(DATABASE))
        .map_err(|failure| failure.error)?;
    {
        let db = direct_input::open_immutable_database(&closed_database(output)?)?;
        standalone_geometry::validate_sfm_database(&db, cancel)?;
    }
    scratch.close()?;
    check_cancel(cancel)
}

struct Database {
    features: BTreeMap<String, (u32, u32)>,
    camera_id: u32,
    connected: BTreeSet<u32>,
    verified_pairs: u64,
}

impl Database {
    fn inspect(
        root: &Path,
        photos: &Photos,
        matched: bool,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        let db = direct_input::open_immutable_database(&closed_database(root)?)?;
        Self::read(db, photos, matched, SIMPLE_RADIAL, cancel)
    }

    fn read(
        db: rusqlite::Connection,
        photos: &Photos,
        matched: bool,
        camera_model: i32,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        use direct_input::database_read_error as sql;
        // The pipeline verifies SQLite integrity, both feature matrices,
        // image IDs, raw pair lengths and the two-view observation indices.
        standalone_geometry::validate_sfm_database(&db, cancel)?;
        // The default extractor uses SIMPLE_RADIAL, the VGGT-μ recipe PINHOLE.
        // Both request a single camera and four parameters. Only PINHOLE
        // has two focal lengths. The shared validator just hashes the blob.
        let mut cameras = db
            .prepare("SELECT camera_id,model,width,height,params FROM cameras LIMIT 2")
            .map_err(sql)?;
        let mut camera_rows = cameras.query([]).map_err(sql)?;
        let camera = camera_rows
            .next()
            .map_err(sql)?
            .ok_or_else(direct_input::invalid)?;
        let camera_id: u32 = camera.get(0).map_err(sql)?;
        let params: Vec<u8> = camera.get(4).map_err(sql)?;
        if camera_id == 0
            || camera.get::<_, i32>(1).map_err(sql)? != camera_model
            || camera.get::<_, u32>(2).map_err(sql)? != photos.width
            || camera.get::<_, u32>(3).map_err(sql)? != photos.height
            || params.len() != 4 * std::mem::size_of::<f64>()
            || params
                .as_chunks::<8>()
                .0
                .iter()
                .enumerate()
                .any(|(index, bytes)| {
                    let value = f64::from_le_bytes(*bytes);
                    let focal = index == 0 || (camera_model == PINHOLE && index == 1);
                    !value.is_finite() || (focal && value <= 0.)
                })
            || camera_rows.next().map_err(sql)?.is_some()
        {
            return Err(unsupported("特征库相机与普通图片尺寸、模型或内参不一致"));
        }
        let mut stmt = db
            .prepare(
                "SELECT i.name, i.image_id, k.rows FROM images i JOIN keypoints k USING(image_id)",
            )
            .map_err(sql)?;
        let mut features = BTreeMap::new();
        let mut rows = stmt.query([]).map_err(sql)?;
        while let Some(row) = rows.next().map_err(sql)? {
            check_cancel(cancel)?;
            features.insert(
                row.get(0).map_err(sql)?,
                (row.get(1).map_err(sql)?, row.get(2).map_err(sql)?),
            );
        }
        if features.len() != photos.names.len()
            || photos.names.iter().any(|name| !features.contains_key(name))
        {
            return Err(ServiceError::new("INPUT_CHANGED", "图片列表与特征库不一致"));
        }
        let mut connected = BTreeSet::new();
        let mut verified_pairs = 0;
        if matched {
            let mut pairs = db.prepare("SELECT pair_id FROM two_view_geometries WHERE rows > 0 AND config NOT IN (0, 1)").map_err(sql)?;
            for pair in pairs
                .query_map([], |row| row.get::<_, u64>(0))
                .map_err(sql)?
            {
                check_cancel(cancel)?;
                let pair = pair.map_err(sql)?;
                const MAX_IMAGE_ID: u64 = 2_147_483_647;
                connected.insert((pair / MAX_IMAGE_ID) as u32);
                connected.insert((pair % MAX_IMAGE_ID) as u32);
                verified_pairs += 1;
            }
            if verified_pairs == 0 {
                return Err(missing("sfm match（没有通过几何验证的匹配对）"));
            }
        } else if db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM matches) OR EXISTS(SELECT 1 FROM two_view_geometries)",
                [],
                |row| row.get::<_, bool>(0),
            )
            .map_err(sql)?
        {
            return Err(unsupported(
                "请用 sfm features 的未匹配特征库，不能混用旧匹配结果",
            ));
        }
        Ok(Self {
            features,
            camera_id,
            connected,
            verified_pairs,
        })
    }

    fn rejection_reason(&self, id: u32, rows: u32, fallback: &'static str) -> &'static str {
        if rows == 0 {
            "noFeatures"
        } else if !self.connected.contains(&id) {
            "noVerifiedMatches"
        } else {
            fallback
        }
    }

    fn publish_model(&self, root: &Path, cancel: &CancellationToken) -> Result<Value> {
        let (selected, report) =
            colmap::select_reconstruction_model(&root.join("mapper"), self.features.len() as u64)?
                .ok_or_else(|| {
                    ServiceError::new("RECONSTRUCTION_FAILED", "没有可用的注册相机与稀疏点")
                })?;
        let model_path = root.join("sparse/0");
        dataset::copy_model(&selected, &model_path, cancel)?;
        let model = direct_input::read_model(&model_path)?;
        let mut registered = Vec::new();
        let mut seen = BTreeSet::new();
        for image in &model.images {
            check_cancel(cancel)?;
            let pose = &image.pose;
            if self.camera_id != pose.camera_id
                || self.features.get(&pose.name).map(|entry| entry.0) != Some(pose.id)
                || !seen.insert(&pose.name)
            {
                return Err(unsupported("注册图像与特征库不一致"));
            }
            registered.push(registered_image(image)?);
        }
        let unregistered = self
            .features
            .iter()
            .filter(|(name, _)| !seen.contains(name))
            .map(|(name, &(id, rows))| {
                let reason = self.rejection_reason(id, rows, "notRegisteredByMapper");
                json!({ "name": name, "imageId": id, "reason": reason })
            })
            .collect::<Vec<_>>();
        drop(seen);
        drop(model);
        dataset::inspect(root, cancel)?;
        let registration = root.join("registration.json");
        write_new(
            &registration,
            &serde_json::to_vec(&json!({
                "report": report, "registered": registered, "unregistered": unregistered
            }))?,
        )?;
        Ok(json!({ "model": model_path, "registration": registration, "report": report }))
    }
}

fn registered_image(image: &direct_input::ModelImage) -> Result<Value> {
    let pose = &image.pose;
    let rotation = geometry::quaternion_matrix(pose.qvec)?;
    let center = geometry::mul(
        geometry::mat_vec(geometry::transpose(rotation), pose.tvec),
        -1.0,
    );
    Ok(
        json!({ "name": pose.name, "imageId": pose.id, "cameraId": pose.camera_id, "center": center }),
    )
}

pub(crate) async fn preflight_sfm(engines: &EnginePaths, args: &SfmArgs) -> Result<Value> {
    let component = Component::requested(args)?;
    let request = args.clone();
    let count = blocking(move || {
        let cancel = CancellationToken::new();
        workspace::check_paths(&request.input, &request.output, true)?;
        let photos = Photos::inspect(&request, component, &cancel)?;
        if matches!(request.step, Some(SfmStep::Match | SfmStep::Map)) {
            Database::inspect(
                &request.input,
                &photos,
                request.step == Some(SfmStep::Map),
                &cancel,
            )?;
        }
        Ok(photos.names.len())
    })
    .await?;
    if let Some(engine) = component {
        return Box::pin(engine.preflight(engines, args, count)).await;
    }
    colmap::require_verified_cli(&engines.colmap)?;
    let (reuse, compute, affected) = match args.step {
        None => (
            vec![],
            vec!["features", "match", "map"],
            vec!["geometry", "train"],
        ),
        Some(SfmStep::Features) => (
            vec![],
            vec!["features"],
            vec!["match", "map", "geometry", "train"],
        ),
        Some(SfmStep::Match) => (
            vec!["features"],
            vec!["match"],
            vec!["map", "geometry", "train"],
        ),
        Some(SfmStep::Map) => (
            vec!["features", "match"],
            vec!["map"],
            vec!["geometry", "train"],
        ),
    };
    Ok(
        json!({ "step": args.stage(), "input": args.input, "output": args.output, "inputImages": count,
        "maxFeatures":args.max_features, "maxImageSize":args.max_image_size, "matching":args.matching,
        "reuse": reuse, "compute": compute, "affected": affected, "missing": [] }),
    )
}

pub(crate) async fn sfm(
    engines: &EnginePaths,
    process: &ProcessManager,
    args: SfmArgs,
) -> Result<Value> {
    let token = process.child_token();
    check_cancel(&token)?;
    let component = Component::requested(&args)?;
    let request = args.clone();
    let cancel = token.clone();
    let (photos, scratch) = blocking(move || {
        workspace::check_paths(&request.input, &request.output, false)?;
        let photos = Photos::inspect(&request, component, &cancel)?;
        // COLMAP can leave a persistent journal or committed pages in the
        // WAL. Keep that mutable family separate from the public snapshot.
        let scratch = tempfile::Builder::new()
            .prefix(".sfm-")
            .tempdir_in(&request.output)?;
        if component.is_some() {
            photos.copy_images(scratch.path(), &cancel)?;
        } else {
            photos.stage(&request, scratch.path(), &cancel)?;
        }
        Ok((photos, scratch))
    })
    .await?;
    if let Some(engine) = component {
        return Box::pin(engine.run(engines, process, &args, photos, scratch)).await;
    }
    let root = &args.output;
    let images = root.join("images");
    let database = scratch.path().join(DATABASE);
    let logs = root.join("logs");
    let features = matches!(args.step, None | Some(SfmStep::Features));
    let matching = matches!(args.step, None | Some(SfmStep::Match));
    let mapping = matches!(args.step, None | Some(SfmStep::Map));
    let photos = std::sync::Arc::new(photos);
    let inspect_db = |matched| {
        let (root, path, photos, cancel) = (
            root.clone(),
            database.clone(),
            photos.clone(),
            token.clone(),
        );
        blocking(move || {
            let db = sqlite_recovery::settle_owned(&root, &path, &cancel)?;
            Database::read(db, &photos, matched, SIMPLE_RADIAL, &cancel)
        })
    };
    let mut state = if features {
        None
    } else {
        Some(inspect_db(mapping).await?)
    };
    colmap::require_verified_cli(&engines.colmap)?;
    let device = Device::resolve(engines, args.gpu.as_deref()).await?;
    let gpu = device.acceleration.gpu_index();
    // Standalone runs use the current new-task policy, never the planner
    // switch retained for resuming historical projects.
    let automatic = true;
    let quality = args.quality.unwrap_or_default();
    let preset = quality.preset();
    let mut actual = json!({ "quality": quality, "plannerEnabled": automatic, "gpuIndex": gpu });
    fs::create_dir(&logs)?;
    if features {
        check_cancel(&token)?;
        let list = root.join("feature-images.txt");
        write_new(&list, photos.names.join("\n").as_bytes())?;
        let resolution = GenerationPolicy::default().for_new_task().resolution(
            quality,
            device.acceleration.usable_gpu_total_memory_mb(),
            photos.width,
            photos.height,
            false,
        );
        let max_size = args.max_image_size.unwrap_or(resolution.sfm_max_image_size);
        let max_features = args.max_features.unwrap_or(preset.planned_sfm_max_features);
        actual["maxImageSize"] = json!(max_size);
        actual["maxFeatures"] = json!(max_features);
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
                max_size,
                max_features,
            },
            logs.join("features.log"),
            process,
            None,
            gpu,
            false,
        )
        .await?;
        state = Some(inspect_db(false).await?);
    }
    if matching {
        check_cancel(&token)?;
        let strategy = args.matching.unwrap_or(Matching::Exhaustive);
        let log = logs.join("match.log");
        actual["matching"] = json!(strategy);
        match strategy {
            Matching::Exhaustive => {
                colmap::match_exhaustive(&engines.colmap, &database, log, process, None, gpu)
                    .await?
            }
            Matching::Sequential => {
                let loops = quality.loop_detection_enabled(automatic);
                actual["loopDetection"] = json!(loops);
                colmap::match_sequential(
                    &engines.colmap,
                    &database,
                    log,
                    process,
                    None,
                    gpu,
                    loops,
                )
                .await?;
            }
        }
        state = Some(inspect_db(true).await?);
    }
    let state = state.ok_or_else(|| missing(DATABASE))?;
    let mut result = json!({ "step": args.stage(), "input": args.input, "output": root,
        "images": images, "database": root.join(DATABASE), "inputImages": photos.names.len(),
        "verifiedPairs": state.verified_pairs, "device": device.receipt() });
    if actual["loopDetection"] == true {
        result["models"] =
            json!([{ "id": "colmap-vocabulary", "sha256": colmap::retrieval_vocabulary_sha256() }]);
    }
    if mapping {
        check_cancel(&token)?;
        let two_view = preset.sfm_allow_two_view_tracks;
        actual["allowTwoViewTracks"] = json!(two_view);
        actual["baPolicy"] = json!(ba_policy::VERSION);
        colmap::map_visual(
            &engines.colmap,
            &database,
            &images,
            None,
            &root.join("mapper"),
            two_view,
            colmap::MapperBaPolicy::for_mapper(Some(ba_policy::VERSION), automatic, gpu),
            colmap::MapperScope::OrdinaryVisual,
            logs.join("map.log"),
            process,
            None,
        )
        .await?;
        let (output, cancel) = (root.clone(), token.clone());
        result["reconstruction"] = blocking(move || state.publish_model(&output, &cancel)).await?;
    }
    check_cancel(&token)?;
    let (output, cancel) = (root.clone(), token.clone());
    blocking(move || publish_database(&output, scratch, &cancel)).await?;
    result["actualParameters"] = actual;
    Ok(result)
}

#[cfg(test)]
#[test]
fn publishes_readable_cameras_and_explains_every_unregistered_image() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let fixture = direct_input::tests::fixture(root, false);
    let mut model = direct_input::read_model(&fixture.model).unwrap();
    model.images[0].pose.tvec = [1., 2., 3.];
    model.write(&root.join("mapper/0")).unwrap();
    let db = Database {
        camera_id: 7,
        features: BTreeMap::from([
            ("normal.png".into(), (42, 1)),
            ("second.png".into(), (5, 1)),
            ("a.png".into(), (1, 0)),
            ("b.png".into(), (2, 1)),
            ("c.png".into(), (3, 1)),
        ]),
        connected: BTreeSet::from([42, 5, 3]),
        verified_pairs: 2,
    };
    db.publish_model(root, &CancellationToken::new()).unwrap();
    let selected = direct_input::read_model(&root.join("sparse/0")).unwrap();
    assert_eq!(selected.images.len(), 2);
    let receipt: Value =
        serde_json::from_slice(&fs::read(root.join("registration.json")).unwrap()).unwrap();
    assert_eq!(receipt["registered"][0]["center"], json!([-1., -2., -3.]));
    let rejected = &receipt["unregistered"];
    assert_eq!(rejected[0]["reason"], "noFeatures");
    assert_eq!(rejected[1]["reason"], "noVerifiedMatches");
    assert_eq!(rejected[2]["reason"], "notRegisteredByMapper");
}
