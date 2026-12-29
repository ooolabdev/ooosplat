//! Expose an *in-memory* source snapshot for a future reshoot. The completed
//! project's checkpoint, adoption counts, and initial source stay logical.
//! The snapshot is physical because COLMAP reuses the two original camera IDs
//! and feature indices. Never substitute a stitched ERP for one of the eyes.
use super::super::{insv_scale, reshoot_runner::SourceAssets, ReshootColmapInputMode};
use super::{project::Manifest, *};
use crate::{
    pipeline::material_masks::{PreparedMaskSet, PreparedMaskView},
    project::{PipelineStateFile, ProjectMetadata},
    reconstruction::direct_input,
};

pub(in crate::pipeline::runner) fn reshoot_seed(
    project: PathBuf,
    metadata: ProjectMetadata,
    mut state: PipelineStateFile,
) -> Result<SourceAssets> {
    let paths = ProjectPaths::existing(metadata.id, project.clone());
    let input = state.inputs.as_mut().ok_or_else(changed)?;
    let rig = input.insv_rig.as_ref().ok_or_else(changed)?;
    let dir = root(&paths, rig)?;
    let manifest = Manifest::open(&paths, rig)?;
    let model = insv_scale::recorded_model(&project, input)?;
    let reconstruction = direct_input::read_model(&model)?;
    validate_model(&reconstruction, input)?;
    let source = &mut input.sources[0];
    manifest.check_source(source)?;
    if state.frames.as_ref().and_then(|f| f.extracted_frames) != Some(source.names.len() as u64) {
        return Err(changed());
    }
    let database = paths.colmap.join("database.db");
    owned_path(&project, &database)?;
    let db = direct_input::open_immutable_database(&database)?;
    let names = physical_names(&source.names);
    if camera_ids(&db, &names)? != source.camera_ids {
        return Err(changed());
    }
    let mut receipt = PreparedMaskSet {
        binding: rig.manifest_sha256.clone().ok_or_else(changed)?,
        ..Default::default()
    };
    let mut records = Vec::with_capacity(names.len());
    let separate = manifest
        .files
        .keys()
        .any(|k| k.starts_with("foreground_masks/"));
    for logical in &source.panorama_records {
        for eye in EYES {
            let name = format!("{eye}/{}", logical.prepared_name);
            split(&name)?;
            let get = |key: String| {
                let path = dir.join(&key);
                owned_path(&project, &path)?;
                manifest.files.get(&key).cloned().ok_or_else(changed)
            };
            let rgb = get(format!("images/{name}"))?;
            let valid = get(format!("masks/{name}.png"))?;
            let fg = if separate {
                get(format!("foreground_masks/{name}.png"))?
            } else {
                valid.clone()
            };
            let usable = *manifest.usable.get(&name).ok_or_else(changed)?;
            receipt.views.insert(
                name.clone(),
                PreparedMaskView {
                    dimensions: [2 * manifest.side, manifest.side],
                    usable_pixels: usable,
                    background_alpha: separate,
                    background_transparent: separate,
                    frame_sha256: rgb.clone(),
                    sfm_sha256: rgb,
                    feature_sha256: Some(valid),
                    foreground_sha256: Some(fg),
                    lens_masks: None,
                    review: None,
                },
            );
            let mut recorded = logical.clone();
            recorded.prepared_name = name;
            records.push(recorded);
        }
    }
    if names.len() != receipt.views.len() {
        return Err(changed());
    }
    source.panorama_records = records;
    source.names = names.clone();
    source.feature_mask_names = Some(names.iter().cloned().collect());
    source.mask_preparation = Some(Box::new(receipt));
    let images = dir.join("images");
    Ok(SourceAssets {
        root: project,
        metadata,
        state: Some(state),
        names,
        colmap_images: images.clone(),
        images,
        masks: dir.join("masks"),
        database,
        model,
        colmap_input_mode: ReshootColmapInputMode::CurrentV2,
        legacy_content_identity: None,
    })
}
