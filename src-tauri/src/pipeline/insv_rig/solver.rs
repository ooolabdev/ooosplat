use super::super::inputs_runner::collection_feature_limits;
use super::project::Manifest;
use super::*;
use crate::{
    engines::{colmap, ColmapAccelerationStatus},
    pipeline::runner::{ObserverMode, PipelineEngine, PipelineStage},
    presets::Quality,
};

pub(in crate::pipeline::runner) fn camera_ids(
    db: &rusqlite::Connection,
    names: &[String],
) -> Result<Vec<u32>> {
    let mut cameras = [None, None];
    let mut statement = db
        .prepare("SELECT camera_id FROM images WHERE name=?1")
        .map_err(crate::reconstruction::direct_input::database_read_error)?;
    for name in names {
        let (eye, _) = split(name)?;
        let id = statement
            .query_row([name], |r| r.get::<_, u32>(0))
            .map_err(crate::reconstruction::direct_input::database_read_error)?;
        if cameras[eye].replace(id).is_some_and(|prev| prev != id) {
            return Err(changed());
        }
    }
    if cameras[0] == cameras[1] || cameras.contains(&None) {
        return Err(changed());
    }
    Ok(cameras.into_iter().flatten().collect())
}

pub(super) fn configurator(rear_center_m: [f64; 3]) -> serde_json::Value {
    // COLMAP wants the translation of the world-to-camera transform:
    // t = -R C, not the second optical centre itself.
    let [x, y, z] = rear_center_m;
    serde_json::json!([{"cameras":[
        {"image_prefix":"front/","ref_sensor":true},
        {"image_prefix":"back/","cam_from_rig_rotation":[0,0,1,0],
            "cam_from_rig_translation":[x,-y,z]}
    ]}])
}

impl PipelineRunner {
    pub(in crate::pipeline::runner) async fn extract_rig_features(
        &self,
        paths: &ProjectPaths,
        c: &mut InputCheckpoint,
        quality: Quality,
        accel: &ColmapAccelerationStatus,
    ) -> Result<()> {
        Box::pin(self.render_rig(paths, c)).await?;
        let rig = c.insv_rig.as_ref().ok_or_else(changed)?;
        let dir = root(paths, rig)?;
        let manifest = Manifest::open(paths, rig)?;
        let source = c.single_requested_source().ok_or_else(changed)?;
        let names = physical_names(&source.names);
        let list = paths.colmap.join("paired-images.txt");
        tokio::fs::write(&list, format!("{}\n", names.join("\n"))).await?;
        let config = paths.colmap.join("recording-rig.json");
        crate::project::manager::atomic_write_json(&config, &configurator(rig.rear_center_m))
            .await?;
        let log = paths.logs.join("colmap.log");
        let database = paths.colmap.join("database.db");
        let (max_size, max_features) = collection_feature_limits(quality, Some(2 * manifest.side));
        let executable = &self.engines.colmap;
        let images = dir.join("images");
        let masks = dir.join("masks");
        Box::pin(colmap::extract_group(
            executable,
            &database,
            colmap::ReshootFeatureOptions {
                images: &images,
                list: &list,
                masks: Some(&masks),
                panorama_dimensions: Some((2 * manifest.side, manifest.side)),
                existing_camera_id: None,
                camera_params: None,
                max_size,
                max_features,
            },
            log.clone(),
            &self.process_manager,
            Some(self.process_observer(
                PipelineStage::ExtractingFeatures,
                PipelineEngine::Colmap,
                Some(names.len() as u64),
                ObserverMode::BracketProgress,
            )),
            accel.gpu_index(),
            true,
        ))
        .await?;
        Box::pin(colmap::run_colmap(
            executable,
            vec![
                "rig_configurator".into(),
                "--database_path".into(),
                database.as_os_str().into(),
                "--rig_config_path".into(),
                config.as_os_str().into(),
            ],
            &paths.colmap,
            log,
            &self.process_manager,
            None,
        ))
        .await?;
        let db = crate::reconstruction::direct_input::open_immutable_database(&database)?;
        c.sources[0].camera_ids = camera_ids(&db, &names)?;
        Ok(())
    }
}
