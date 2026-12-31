//! Ordered, transport-independent input admission. Metadata inspection never stages pixels.
use super::generation_policy::GenerationPolicy;
use super::material_masks::MaterialMasks;
use crate::{
    engines::EnginePaths,
    error::{Result, SplatError},
    presets::Quality,
    project::ImageMatchingStrategy,
    video::{
        panorama::{ProjectionDetection, VideoProjection},
        FramePlan, ImageSequenceInfo, VideoInfo,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub const DUPLICATE: &str = "素材存在重复输入，请移除重复项。";
pub const INVALID_COLMAP: &str = "COLMAP 数据不完整或与图片不匹配，无法直接训练。";
/// New sources share intrinsics within each EXIF-oriented pixel-size group.
/// Version 1 required one exact size for an entire source; version 2 also
/// accepts a landscape/portrait pair with the same unordered dimensions.
/// Missing on old work orders: their saved per-image grouping remains authoritative.
pub const CAMERA_GROUPING_POLICY_VERSION: u32 = 2;
pub(crate) const CAMERA_GROUPING_POLICY_SHARED_SOURCE: u32 = 1;
/// Ordinary photo SfM derivatives use precision-preserving premultiplied RGB
/// and the original soft Alpha mask. Training pixels remain unchanged.
/// v2 keeps v1 RGB/Alpha pixels, but only supplies opaque padding to masked feature groups.
pub const ORDINARY_IMAGE_PREPARATION_VERSION: u32 = 2;
pub(crate) fn supported_photo_preparation(version: u32) -> bool {
    matches!(version, 1 | ORDINARY_IMAGE_PREPARATION_VERSION)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InsvScale {
    /// The unmodified reconstruction plus the identities and frame names
    /// used to estimate scale. No persisted path is ever executed or opened.
    pub key: String,
    /// None means the decision to retain relative units was itself frozen.
    pub output: Option<String>,
}

/// An explicit opt-in on *new* recordings, not a default inferred during
/// recovery. The projection is fixed even if an auxiliary probe later fails.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InsvRig {
    pub version: u32,
    pub pinhole: bool,
    /// Rear optical centre in the front virtual sensor's body axes, metres.
    pub rear_center_m: [f64; 3],
    /// Relative to work/insv-rig-v1. Only typed random generation IDs are
    /// persisted; a path from a deserialised manifest is never followed.
    pub generation: uuid::Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputCheckpoint {
    pub version: u32,
    /// Present only for a controlled run. Old recipes and their hashes stay intact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) stage_control: Option<Box<super::stage_control::StageState>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_grouping_policy_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordinary_image_preparation_version: Option<u32>,
    pub request: GenerationInputs,
    /// Absence preserves the historical all-masks normals-only decision
    /// and the original depth calibration on interrupted projects.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) mask_aware_geometry: bool,
    /// Content-bound mask inputs are frozen before the first pixel write.
    /// Absent on legacy tasks; never reset when prepared artifacts are archived.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub mask_bindings: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_plan: Option<super::execution_plan::ExecutionPlan>,
    #[serde(default)]
    pub sources: Vec<SourceCheckpoint>,
    /// Frozen execution plans retained after prepared artifacts fail
    /// validation. These are recovery instructions, never trusted assets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery_sources: Vec<SourceCheckpoint>,
    #[serde(default)]
    pub prepared: bool,
    #[serde(default)]
    pub bridge_used: bool,
    /// Anonymous observations only; excluded from artifact and recipe identities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<super::effectiveness::CollectionTelemetry>,
    #[serde(default)]
    pub expanded_matching: bool,
    #[serde(default)]
    pub imported_reconstruction: bool,
    #[serde(default)]
    pub reshoot_eligible: bool,
    #[serde(default)]
    pub unused: Vec<String>,
    /// Durable per-source reconstruction outcome. Unlike the legacy `unused`
    /// list this records the real prepared/registered counts and survives a
    /// successful partial reshoot across restarts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_adoption: Vec<SourceAdoption>,
    /// Local summary only: no coordinates or geographic origin leave the backend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gps_assistance: Option<GpsAssistance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) insv_scale: Option<InsvScale>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) insv_rig: Option<InsvRig>,
    /// Generated stereo measurements keyed by the exact recording identity.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(crate) insv_stereo: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub reference_image: Option<String>,
    #[serde(default)]
    pub init_sh_degree: Option<u32>,
    /// Historical evidence only; never supplies parameters to a new camera.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) temporary_png_focal_records: Option<Vec<super::legacy_focal_cache::FocalRecord>>,
    /// Durable intent: archive and base-model restoration may be interrupted
    /// before the replacement initialization policy can be committed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) temporary_png_focal_pending_records:
        Option<Vec<super::legacy_focal_cache::FocalRecord>>,
}
impl InputCheckpoint {
    pub fn new(request: GenerationInputs) -> Self {
        Self {
            version: 1,
            stage_control: None,
            camera_grouping_policy_version: None,
            ordinary_image_preparation_version: None,
            request,
            mask_aware_geometry: false,
            mask_bindings: Default::default(),
            execution_plan: None,
            sources: vec![],
            recovery_sources: vec![],
            prepared: false,
            bridge_used: false,
            telemetry: None,
            expanded_matching: false,
            imported_reconstruction: false,
            reshoot_eligible: false,
            unused: vec![],
            source_adoption: vec![],
            gps_assistance: None,
            insv_scale: None,
            insv_rig: None,
            insv_stereo: Default::default(),
            reference_image: None,
            init_sh_degree: None,
            temporary_png_focal_records: None,
            temporary_png_focal_pending_records: None,
        }
    }

    pub(crate) fn single_requested_source(&self) -> Option<&SourceCheckpoint> {
        let GenerationInputs::Materials { items } = &self.request else {
            return None;
        };
        let [item] = items.as_slice() else {
            return None;
        };
        self.sources.iter().find(|source| {
            source.id != "__source"
                && source.id == item.id
                && item
                    .identity
                    .as_deref()
                    .is_some_and(|id| id == source.identity)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceAdoption {
    pub source_id: String,
    pub planned_frames: u64,
    pub prepared_frames: u64,
    pub registered_frames: u64,
    pub adopted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpsAssistance {
    pub detected_source_ids: Vec<String>,
    pub status: String,
}

impl GpsAssistance {
    pub(super) fn participating(
        checkpoint: &InputCheckpoint,
        records: &HashSet<String>,
        registered: &HashSet<String>,
        status: Option<&str>,
    ) -> Option<Self> {
        let detected_source_ids = checkpoint
            .sources
            .iter()
            .filter(|s| {
                s.id != "__source"
                    && s.names
                        .iter()
                        .any(|n| registered.contains(n) && records.contains(n))
            })
            .map(|s| s.id.clone())
            .collect::<Vec<_>>();
        (!detected_source_ids.is_empty()).then(|| Self {
            detected_source_ids,
            status: match status {
                Some("complete") => "enabled",
                Some("fallback") => "fallback",
                _ => "unavailable",
            }
            .into(),
        })
    }
}

fn source_label(checkpoint: &InputCheckpoint, id: &str) -> String {
    match &checkpoint.request {
        GenerationInputs::Materials { items } => items
            .iter()
            .find(|i| i.id == id)
            .map(|i| {
                i.source
                    .path()
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .unwrap_or_else(|| id.into()),
        GenerationInputs::Colmap { .. } => id.into(),
    }
}

fn new_registration_warnings(checkpoint: &InputCheckpoint) -> Vec<String> {
    let reshoot = checkpoint.sources.iter().any(|s| s.id == "__source")
        || checkpoint
            .execution_plan
            .as_ref()
            .is_some_and(|p| p.success.require_any_new_source);
    if !reshoot {
        return vec![];
    }
    let sources = checkpoint
        .source_adoption
        .iter()
        .filter(|s| s.source_id != "__source" && s.prepared_frames > 0)
        .collect::<Vec<_>>();
    let prepared = sources
        .iter()
        .map(|s| u128::from(s.prepared_frames))
        .sum::<u128>();
    let registered = sources
        .iter()
        .map(|s| u128::from(s.registered_frames))
        .sum::<u128>();
    if prepared == 0 || registered == 0 {
        return vec![];
    }
    let message = |registered, prepared| {
        format!("补拍画面已加入 {registered}/{prepared} 张，部分新增画面未能找到与原场景的联系，效果可能受影响。")
    };
    if registered as f64 / (prepared as f64) < crate::reconstruction::good_registered_ratio() {
        return vec![message(registered, prepared)];
    }
    sources
        .into_iter()
        .filter(|s| {
            s.registered_frames > 0
                && (s.registered_frames as f64 / s.prepared_frames as f64)
                    < crate::reconstruction::good_registered_ratio()
        })
        .map(|s| {
            format!(
                "{}：{}",
                source_label(checkpoint, &s.source_id),
                message(
                    u128::from(s.registered_frames),
                    u128::from(s.prepared_frames)
                )
            )
        })
        .collect()
}

/// Rebuild the existing partial-adoption warning from durable per-source
/// results. This is shared by live completion and crash recovery so the task
/// detail does not lose the warning after restart.
pub fn source_adoption_warning(checkpoint: &InputCheckpoint) -> Option<String> {
    let mut omitted = checkpoint
        .source_adoption
        .iter()
        .filter(|source| !source.adopted)
        .map(|source| &source.source_id)
        .collect::<Vec<_>>();
    // Historical input checkpoints predate per-source adoption records.
    if checkpoint.source_adoption.is_empty() {
        omitted.extend(&checkpoint.unused);
    }
    let mut warnings = new_registration_warnings(checkpoint);
    let labels = omitted
        .iter()
        .map(|&source_id| match &checkpoint.request {
            GenerationInputs::Materials { items } => items
                .iter()
                .find(|item| &item.id == source_id)
                .map(|item| {
                    item.source
                        .path()
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                })
                .unwrap_or_else(|| source_id.clone()),
            GenerationInputs::Colmap { .. } => source_id.clone(),
        })
        .collect::<Vec<_>>();
    if !omitted.is_empty() {
        warnings.insert(
            0,
            format!(
                "部分素材未能参与生成：{}。本次仅使用已连接到同一场景的素材。",
                labels.join("、")
            ),
        );
    }
    (!warnings.is_empty()).then(|| warnings.join("\n"))
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceCheckpoint {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_preparation: Option<Box<super::material_masks::PreparedMaskSet>>,
    /// Complete feature groups requiring masks. Absent on historical work orders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feature_mask_names: Option<std::collections::BTreeSet<String>>,
    pub identity: String,
    /// Frozen preparation semantics for this source, not the newest task's
    /// default. Historical source snapshots retain their original policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordinary_image_preparation_version: Option<u32>,
    #[serde(default)]
    pub camera_ids: Vec<u32>,
    #[serde(default)]
    pub camera_assignment: Option<super::reshoot::CameraAssignment>,
    pub projection: VideoProjection,
    pub names: Vec<String>,
    pub originals: Vec<PathBuf>,
    pub video: Option<VideoInfo>,
    #[serde(default)]
    pub image_sequence: Option<ImageSequenceInfo>,
    #[serde(default)]
    pub dimensions: Vec<[u32; 2]>,
    /// Actual prepared COLMAP pixel dimensions, distinct from source analysis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dimensions: Option<[u32; 2]>,
    pub frames: Option<crate::project::FrameState>,
    #[serde(default)]
    pub panorama_records: Vec<super::reshoot::PanoramaFrameRecord>,
    #[serde(default)]
    pub adopted: u64,
    #[serde(default)]
    pub bridge_frames: Vec<crate::video::PlannedFrame>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum InputSource {
    Video { path: PathBuf },
    ImageFolder { path: PathBuf },
    Images { paths: Vec<PathBuf> },
}
impl InputSource {
    /// Adapt the legacy single-path transport after its format admission.
    /// A loose still image is not a video or a directory.
    pub fn from_supported_path(path: PathBuf) -> Self {
        if path.is_dir() {
            Self::ImageFolder { path }
        } else if crate::video::image_sequence::is_image_file(&path) {
            Self::Images { paths: vec![path] }
        } else {
            Self::Video { path }
        }
    }

    pub fn path(&self) -> &Path {
        match self {
            Self::Video { path } | Self::ImageFolder { path } => path,
            Self::Images { paths } => paths.first().map(PathBuf::as_path).unwrap_or(Path::new("")),
        }
    }
    pub fn members(&self) -> Result<Vec<PathBuf>> {
        #[cfg(feature = "e2e")]
        if crate::testing::enabled() {
            let root = crate::testing::data_root()?.parent().unwrap().to_path_buf();
            match self {
                Self::Images { paths } => {
                    for path in paths {
                        crate::testing::validate_path(&root, path)?;
                    }
                }
                _ => {
                    crate::testing::validate_path(&root, self.path())?;
                }
            }
        }
        match self {
            Self::Video { path } if crate::video::insv::is_insv(path) => {
                crate::video::insv_source::members(path)
            }
            Self::Video { path } => Ok(vec![path.clone()]),
            Self::ImageFolder { path } => {
                let root = std::fs::canonicalize(path)?;
                let files = crate::video::list_images(path)?;
                for file in &files {
                    if !std::fs::canonicalize(file)?.starts_with(&root) {
                        return Err(SplatError::InvalidPath(file.clone()));
                    }
                }
                Ok(files)
            }
            Self::Images { paths } => {
                let mut paths = paths.clone();
                paths.sort_by(|a, b| {
                    crate::video::image_sequence::natural_cmp(
                        &a.file_name().unwrap_or_default().to_string_lossy(),
                        &b.file_name().unwrap_or_default().to_string_lossy(),
                    )
                    .then_with(|| a.cmp(b))
                });
                Ok(paths)
            }
        }
    }
    pub fn identity(&self) -> Result<String> {
        let mut hash = Sha256::new();
        if matches!(self, Self::Video { path } if crate::video::insv::is_insv(path)) {
            // New projection/calibration conventions invalidate any derived pixels.
            hash.update(b"insv-erp-v1\0");
        }
        hash.update(match self {
            Self::Video { .. } => "video",
            Self::ImageFolder { .. } => "folder",
            Self::Images { .. } => "images",
        });
        for path in self.members()? {
            let canonical = std::fs::canonicalize(&path)?;
            let metadata = std::fs::metadata(&canonical)?;
            if !metadata.is_file() {
                return Err(SplatError::InvalidPath(path));
            }
            if matches!(self, Self::Video { .. }) && crate::video::insv::is_insv(&canonical) {
                hash.update(crate::video::insv::calibration_identity(&canonical)?);
            }
            let bytes = canonical.as_os_str().as_encoded_bytes();
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
            hash.update(metadata.len().to_le_bytes());
            hash.update(
                metadata
                    .modified()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|e| SplatError::Process(e.to_string()))?
                    .as_nanos()
                    .to_le_bytes(),
            );
        }
        Ok(format!("{:x}", hash.finalize()))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaterialInput {
    pub id: String,
    pub source: InputSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub masks: Option<Box<MaterialMasks>>,
    #[serde(default)]
    pub identity: Option<String>,
    #[serde(default)]
    pub projection: VideoProjection,
    #[serde(default)]
    pub image_matching_strategy: ImageMatchingStrategy,
    #[serde(default)]
    pub camera_relation: Option<super::reshoot::CameraRelation>,
    #[serde(default)]
    pub confirmed_small_images: bool,
    #[serde(default)]
    pub confirmed_image_order: bool,
    /// Version 5+ video sampling: frames removed per second. Version 6 permits
    /// zero to retain every frame; older policies keep their saved validation.
    /// None uses the tier default.
    #[serde(default)]
    pub frame_removal_fps: Option<f64>,
}

/// Count original still images, never estimated video frames or derived ERP
/// faces. A one-image source is a valid material; the minimum is a property
/// of the entire new generation, not of each camera/source group.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GenerationInputCount {
    pub images: u64,
    pub has_video: bool,
}

impl GenerationInputCount {
    pub fn observe(&mut self, analysis: &MaterialAnalysis) {
        self.has_video |= analysis.video.is_some();
        if let Some(images) = &analysis.image_sequence {
            self.images = self.images.saturating_add(images.image_count);
        }
    }

    pub fn from_analyses(analyses: &[MaterialAnalysis]) -> Self {
        let mut count = Self::default();
        for analysis in analyses {
            count.observe(analysis);
        }
        count
    }

    pub fn require_minimum(self, reshoot: bool) -> Result<()> {
        if !self.has_video && self.images == 0 {
            return Err(super::input_admission::unsupported_input());
        }
        if !reshoot && !self.has_video && self.images == 1 {
            return Err(SplatError::InputAdmission(
                crate::error::InputAdmissionReason::InsufficientImages,
            ));
        }
        Ok(())
    }

    pub fn needs_small_warning(self, reshoot: bool) -> bool {
        !reshoot && !self.has_video && (2..30).contains(&self.images)
    }
}

/// Only suggest the component for a single ordinary photo folder. This
/// inexpensive input check never probes a GPU or implies it is installed.
pub(crate) fn vggt_candidate(items: &[MaterialInput], analyses: &[MaterialAnalysis]) -> bool {
    let ([item], [analysis]) = (items, analyses) else {
        return false;
    };
    matches!(item.source, InputSource::ImageFolder { .. })
        && item.masks.is_none()
        && analysis.masks.is_none()
        && matches!(projection(item, analysis), Ok(VideoProjection::Perspective))
        && !analysis.projection_detection.requires_choice
        && analysis
            .image_sequence
            .as_ref()
            .is_some_and(|s| !s.has_alpha && (2..=32).contains(&s.image_count))
        && analysis
            .dimensions
            .windows(2)
            .all(|pair| pair[0] == pair[1])
}

/// Admission is shared by GUI, MCP and CLI; transports cannot silently choose missing answers.
pub async fn validate(
    engines: &EnginePaths,
    inputs: &GenerationInputs,
    quality: Quality,
    policy: GenerationPolicy,
) -> Result<()> {
    validate_for_task(engines, inputs, quality, policy, false).await
}

pub async fn validate_for_task(
    engines: &EnginePaths,
    inputs: &GenerationInputs,
    quality: Quality,
    policy: GenerationPolicy,
    reshoot: bool,
) -> Result<()> {
    validate_for_camera_policy(
        engines,
        inputs,
        quality,
        policy,
        Some(CAMERA_GROUPING_POLICY_VERSION),
        reshoot,
    )
    .await
}

pub async fn validate_for_camera_policy(
    engines: &EnginePaths,
    inputs: &GenerationInputs,
    quality: Quality,
    policy: GenerationPolicy,
    camera_policy: Option<u32>,
    reshoot: bool,
) -> Result<()> {
    validate_camera_policy_version(camera_policy)?;
    if policy.frame_sampling_ratio.is_some()
        && !matches!(inputs,GenerationInputs::Materials{items} if items.len()==1&&matches!(items[0].source,InputSource::Video{..}))
    {
        return Err(SplatError::Process(
            "Legacy frame ratio is supported only for a single video".into(),
        ));
    }
    inputs.check_identities()?;
    if let GenerationInputs::Materials { items } = inputs {
        let mut analyses = Vec::with_capacity(items.len());
        for item in items {
            if item.frame_removal_fps.is_some()
                && !matches!(&item.source, InputSource::Video { .. })
            {
                return Err(SplatError::Process(
                    "Frame removal FPS is supported only for video inputs".into(),
                ));
            }
            let a = inspect_material(engines, item, quality, policy).await?;
            validate_camera_grouping_analysis(item, &a, camera_policy)?;
            analyses.push(a);
        }
        let count = GenerationInputCount::from_analyses(&analyses);
        count.require_minimum(reshoot)?;
        if count.needs_small_warning(reshoot)
            && items.iter().any(|item| !item.confirmed_small_images)
        {
            return Err(SplatError::SmallImageSet {
                images: count.images,
                vggt_candidate: vggt_candidate(items, &analyses),
            });
        }
        for (item, a) in items.iter().zip(&analyses) {
            projection(item, a)?;
            if let Some(images) = &a.image_sequence {
                if images.image_count > 100 && !item.confirmed_image_order {
                    return Err(SplatError::Process("CONFIRMATION_REQUIRED".into()));
                }
            }
        }
    } else if let GenerationInputs::Colmap { input } = inputs {
        if let Some(masks) = &input.masks {
            let views = super::material_masks::colmap_views(input)?;
            masks.pair_images(&views, true)?;
            if !masks.is_legacy_equivalent(views.iter().any(|v| v.has_alpha)) {
                return Err(SplatError::UnsupportedEngine("material masks".into()));
            }
        }
    }
    Ok(())
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ColmapInput {
    pub model: PathBuf,
    pub images: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub masks: Option<Box<MaterialMasks>>,
    #[serde(default)]
    pub database: Option<PathBuf>,
    #[serde(default)]
    pub identity: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase", deny_unknown_fields)]
pub enum GenerationInputs {
    Materials { items: Vec<MaterialInput> },
    Colmap { input: ColmapInput },
}
impl GenerationInputs {
    // An auxiliary preview is not a second camera. Only omit an unconfigured
    // preview next to its declared original, never a saved input or mask.
    pub(crate) fn insv_previews(items: &[MaterialInput]) -> HashSet<PathBuf> {
        crate::video::insv_source::selected_proxies(items.iter().filter_map(|item| {
            let InputSource::Video { path } = &item.source else {
                return None;
            };
            let original = crate::video::insv::is_insv(path)
                && path.file_stem().is_some_and(|s| {
                    s.as_encoded_bytes()
                        .get(..4)
                        .is_some_and(|p| p.eq_ignore_ascii_case(b"VID_"))
                });
            (original
                || (item.masks.is_none()
                    && item.identity.is_none()
                    && item.camera_relation.is_none()
                    && item.frame_removal_fps.is_none()
                    && !item.confirmed_image_order
                    && !item.confirmed_small_images
                    && item.projection == VideoProjection::Auto
                    && item.image_matching_strategy == ImageMatchingStrategy::default()))
            .then_some(path.as_path())
        }))
    }

    /// Structured CLI/MCP requests can list both lens files. Only two
    /// distinct members with equivalent settings denote a single material.
    /// Do this *after* checking all declared paths against the caller's roots.
    pub(crate) fn paired_authorized_paths(&self) -> Result<Vec<PathBuf>> {
        if matches!(self, Self::Materials {items} if items.len() > 1 && items.iter().any(|item|
            matches!(&item.source, InputSource::Video { path } if crate::video::insv::is_insv(path))
        )) {
            let mut recordings = self.clone();
            recordings.merge_insv_pairs()?;
            recordings.authorized_paths()
        } else {
            self.authorized_paths()
        }
    }

    fn merge_insv_pairs(&mut self) -> Result<()> {
        let Self::Materials { items } = self else {
            return Ok(());
        };
        if !items.iter().any(|item| matches!(&item.source, InputSource::Video {path} if crate::video::insv::is_insv(path))) {
            return Ok(());
        }
        let mut ids = HashSet::new();
        let mut pairs = std::collections::HashMap::<PathBuf, (usize, PathBuf, bool)>::new();
        let previews = Self::insv_previews(items);
        let mut keep = Vec::with_capacity(items.len());
        for mut item in std::mem::take(items) {
            if item.id.is_empty()
                || item.id.len() > 128
                || item.id == "__source"
                || !ids.insert(item.id.clone())
            {
                return Err(SplatError::Process(DUPLICATE.into()));
            }
            if let InputSource::Video { path } = &mut item.source {
                if previews.contains(path) {
                    continue;
                }
                if crate::video::insv::is_insv(path) {
                    let selected = std::fs::canonicalize(&*path)?;
                    let files = crate::video::insv_source::members(&selected)?;
                    if files.len() == 2 {
                        *path = files[0].clone();
                        if let Some((index, previous, complete)) = pairs.get_mut(path) {
                            let first: &MaterialInput = &keep[*index];
                            item.id.clone_from(&first.id);
                            if *complete || *previous == selected || *first != item {
                                return Err(SplatError::Process(DUPLICATE.into()));
                            }
                            *complete = true;
                            continue;
                        }
                        pairs.insert(path.clone(), (keep.len(), selected, false));
                    }
                }
            }
            keep.push(item);
        }
        *items = keep;
        Ok(())
    }

    pub fn canonicalized(&self) -> Result<Self> {
        let mut value = self.clone();
        value.merge_insv_pairs()?;
        match &mut value {
            Self::Materials { items } => {
                for item in items {
                    match &mut item.source {
                        InputSource::Video { path } | InputSource::ImageFolder { path } => {
                            *path = std::fs::canonicalize(&*path)?
                        }
                        InputSource::Images { paths } => {
                            for path in paths {
                                *path = std::fs::canonicalize(&*path)?;
                            }
                        }
                    }
                    if let Some(masks) = &item.masks {
                        item.masks = Some(Box::new(masks.frozen()?));
                    }
                }
            }
            Self::Colmap { input } => {
                input.model = std::fs::canonicalize(&input.model)?;
                input.images = std::fs::canonicalize(&input.images)?;
                if let Some(db) = &mut input.database {
                    *db = if db.exists() {
                        std::fs::canonicalize(&*db)?
                    } else {
                        std::path::absolute(&*db)?
                    };
                }
                if let Some(masks) = &input.masks {
                    input.masks = Some(Box::new(masks.frozen()?));
                }
            }
        }
        Ok(value)
    }
    pub fn primary_path(&self) -> &Path {
        match self {
            Self::Materials { items } => items
                .first()
                .map(|i| i.source.path())
                .unwrap_or(Path::new("")),
            Self::Colmap { input } => &input.model,
        }
    }
    pub fn declared_mask_paths(&self) -> Vec<PathBuf> {
        match self {
            Self::Materials { items } => items
                .iter()
                .filter_map(|item| item.masks.as_deref())
                .flat_map(MaterialMasks::declared_paths)
                .collect(),
            Self::Colmap { input } => input
                .masks
                .as_deref()
                .map(MaterialMasks::declared_paths)
                .unwrap_or_default(),
        }
    }
    pub fn authorized_paths(&self) -> Result<Vec<PathBuf>> {
        let mut paths = vec![];
        match self {
            Self::Materials { items } => {
                if items.is_empty() {
                    return Err(SplatError::Process("请输入视频文件或图片文件夹".into()));
                }
                let mut ids = HashSet::new();
                let mut members = HashSet::new();
                for item in items {
                    if item.id.is_empty()
                        || item.id.len() > 128
                        || item.id == "__source"
                        || !ids.insert(&item.id)
                    {
                        return Err(SplatError::Process(DUPLICATE.into()));
                    }
                    if let InputSource::Video { path } = &item.source {
                        if !crate::video::is_video_file(path) {
                            return Err(SplatError::InvalidPath(path.clone()));
                        }
                    }
                    paths.push(item.source.path().to_path_buf());
                    let files = item.source.members()?;
                    for file in files {
                        let canonical = std::fs::canonicalize(&file)?;
                        if !members.insert(canonical) {
                            return Err(SplatError::Process(DUPLICATE.into()));
                        }
                        paths.push(file);
                    }
                    if let Some(masks) = &item.masks {
                        paths.extend(masks.authorized_paths()?);
                    }
                }
            }
            Self::Colmap { input } => {
                paths.extend([input.model.clone(), input.images.clone()]);
                if let Some(db) = &input.database {
                    paths.push(if db.exists() {
                        db.clone()
                    } else {
                        db.parent().unwrap_or(db).to_path_buf()
                    });
                }
                // Referenced images (including symlinks) require independent authorization.
                for image in
                    crate::reconstruction::colmap_model::read_registered_images(&input.model)?
                {
                    paths.push(crate::reconstruction::direct_input::image_path(
                        &input.images,
                        &image.name,
                    )?);
                }
                if let Some(masks) = &input.masks {
                    paths.extend(masks.authorized_paths()?);
                }
            }
        }
        Ok(paths)
    }
    pub fn check_identities(&self) -> Result<()> {
        self.authorized_paths()?;
        match self {
            Self::Materials { items } => {
                for item in items {
                    if item
                        .identity
                        .as_ref()
                        .is_some_and(|i| item.source.identity().ok().as_ref() != Some(i))
                    {
                        return Err(SplatError::Process(
                            "INPUT_CHANGED: 素材文件已发生变化，请重新分析后再生成".into(),
                        ));
                    }
                    if let Some(masks) = &item.masks {
                        masks.check_identities()?;
                    }
                }
            }
            Self::Colmap { input } => {
                crate::reconstruction::direct_input::inspect(input)?;
                if let Some(masks) = &input.masks {
                    masks.check_identities()?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameSamplingRange {
    pub minimum_target_fps: f64,
    pub maximum_target_fps: f64,
    pub minimum: FramePlan,
    pub maximum: FramePlan,
}

fn frame_sampling_range(
    policy: GenerationPolicy,
    video: &VideoInfo,
    quality: Quality,
) -> Result<Option<FrameSamplingRange>> {
    if policy.frame_sampling_ratio.is_some() || policy.frame_sampling_fps.is_some() {
        return Ok(None);
    }
    let Some((minimum_target_fps, maximum_target_fps, minimum_removal, maximum_removal)) =
        (if let Some((minimum, maximum)) = policy.frame_sampling_bounds(video) {
            Some((minimum, maximum, (video.fps - minimum).max(0.0), 0.0))
        } else if policy.version == 5
            && video.fps.is_finite()
            && video.fps > 0.0
            && video.duration.is_finite()
            && video.duration > 0.0
        {
            let effective_maximum_removal = (video.fps - 0.1).max(0.0);
            let minimum_removal = (video.fps - 0.1).max(0.1);
            Some((
                (video.fps - minimum_removal.min(effective_maximum_removal))
                    .max(0.1)
                    .min(video.fps),
                (video.fps - 0.1_f64.min(effective_maximum_removal))
                    .max(0.1)
                    .min(video.fps),
                minimum_removal,
                0.1,
            ))
        } else {
            None
        })
    else {
        return Ok(None);
    };
    Ok(Some(FrameSamplingRange {
        minimum_target_fps,
        maximum_target_fps,
        minimum: policy.frame_plan_for_material(video, quality, Some(minimum_removal))?,
        maximum: policy.frame_plan_for_material(video, quality, Some(maximum_removal))?,
    }))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaterialAnalysis {
    pub id: String,
    pub identity: String,
    /// Verified explicit role bindings, never fabricated for old/default data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub masks: Option<Box<MaterialMasks>>,
    #[serde(default)]
    pub legacy_identity: Option<String>,
    pub video: Option<VideoInfo>,
    pub image_sequence: Option<ImageSequenceInfo>,
    #[serde(default)]
    pub dimensions: Vec<[u32; 2]>,
    pub projection_detection: ProjectionDetection,
    pub plan: Option<FramePlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_sampling_range: Option<FrameSamplingRange>,
}

impl MaterialAnalysis {
    /// Retain source indices, not ordinals in the filtered timeline. The
    /// general-purpose frame plan is intentionally omitted in agent replies.
    pub fn mask_frames(&self) -> Option<Vec<u64>> {
        if !self.masks.as_deref()?.uses_ai() || self.video.is_none() {
            return None;
        }
        Some(
            self.plan
                .as_ref()?
                .selected_frames
                .iter()
                .map(|f| f.source_frame_index)
                .collect(),
        )
    }

    /// Only background removal changes the scene into a transparent target.
    /// An ignored foreground still needs the full geometric compute route.
    pub fn geometry_restriction_hint(&self) -> Option<bool> {
        if let Some(masks) = &self.masks {
            return Some(masks.background.is_some());
        }
        if let Some(video) = &self.video {
            return if video.has_alpha {
                Some(true)
            } else if video.pixel_format.is_empty() {
                None
            } else {
                Some(false)
            };
        }
        self.image_sequence.as_ref().map(|images| images.has_alpha)
    }
}

pub(crate) fn camera_grouping_policy_supported(version: u32) -> bool {
    matches!(
        version,
        CAMERA_GROUPING_POLICY_SHARED_SOURCE | CAMERA_GROUPING_POLICY_VERSION
    )
}

pub(crate) fn orientation_compatible_dimensions(dimensions: &[[u32; 2]]) -> bool {
    let Some([first_width, first_height]) = dimensions.first().copied() else {
        return false;
    };
    let signature = [first_width.min(first_height), first_width.max(first_height)];
    dimensions
        .iter()
        .all(|[width, height]| [(*width).min(*height), (*width).max(*height)] == signature)
}

pub async fn inspect_material(
    engines: &EnginePaths,
    item: &MaterialInput,
    quality: Quality,
    policy: GenerationPolicy,
) -> Result<MaterialAnalysis> {
    static CACHE: OnceLock<
        tokio::sync::Mutex<std::collections::VecDeque<(String, MaterialAnalysis)>>,
    > = OnceLock::new();
    let identity = item.source.identity()?;
    let mut cache = CACHE.get_or_init(Default::default).lock().await;
    let mut value = if let Some((_, v)) = cache.iter().find(|(key, _)| key == &identity) {
        v.clone()
    } else {
        let value = match &item.source {
            InputSource::Video { path } => {
                let analysis =
                    crate::commands::analyze_media(engines, &std::fs::canonicalize(path)?).await?;
                MaterialAnalysis {
                    id: item.id.clone(),
                    identity: identity.clone(),
                    masks: None,
                    legacy_identity: Some(analysis.projection_detection.source_identity.clone()),
                    video: analysis.video,
                    image_sequence: None,
                    dimensions: vec![],
                    projection_detection: analysis.projection_detection,
                    plan: None,
                    frame_sampling_range: None,
                }
            }
            _ => {
                let files = item.source.members()?;
                let key = identity.clone();
                if files
                    .iter()
                    .any(|p| !crate::video::image_sequence::is_image_file(p))
                {
                    return Err(super::input_admission::unsupported_input());
                }
                let a = crate::presets::spawn_pipeline_blocking(move || {
                    if files.is_empty() {
                        return Err(super::input_admission::unsupported_input());
                    }
                    crate::video::image_projection::analyze_files(&files, key, true)
                })
                .await
                .map_err(|e| SplatError::Process(e.to_string()))??;
                if a.images.iter().any(|i| i.complete_erp)
                    && !a.images.iter().all(|i| i.complete_erp)
                {
                    return Err(SplatError::Process(
                        "同一图片集请使用相同的图片类型，普通图片与全景图片请分开添加。".into(),
                    ));
                }
                if a.images.iter().all(|i| i.complete_erp) && !a.detection.supported_erp {
                    return Err(SplatError::Process("不支持此图片集的全景格式。请使用同尺寸、已拼接、单目、完整 360°×180° 的 2:1 ERP 图片。".into()));
                }
                let mut dimensions = a
                    .images
                    .iter()
                    .map(|i| [i.width, i.height])
                    .collect::<Vec<_>>();
                dimensions.sort();
                dimensions.dedup();
                MaterialAnalysis {
                    id: item.id.clone(),
                    identity: identity.clone(),
                    masks: None,
                    legacy_identity: match &item.source {
                        InputSource::ImageFolder { path } => {
                            Some(crate::video::image_projection::source_identity(path)?)
                        }
                        InputSource::Images { paths } if paths.len() == 1 => {
                            Some(crate::video::panorama::source_identity(&paths[0])?)
                        }
                        _ => None,
                    },
                    video: None,
                    image_sequence: Some(a.info),
                    dimensions,
                    projection_detection: a.detection,
                    plan: None,
                    frame_sampling_range: None,
                }
            }
        };
        if item.source.identity()? != identity {
            return Err(SplatError::Process("INPUT_CHANGED".into()));
        }
        if cache.len() >= 64 {
            cache.pop_front();
        }
        cache.push_back((identity.clone(), value.clone()));
        value
    };
    drop(cache);
    value.id = item.id.clone();
    value.projection_detection.source_identity = identity;
    if let Some(video) = value.video.as_ref() {
        value.plan =
            Some(policy.frame_plan_for_material(video, quality, item.frame_removal_fps)?);
        value.frame_sampling_range = frame_sampling_range(policy, video, quality)?;
    } else {
        value.plan = None;
        value.frame_sampling_range = None;
    }
    if let Some(masks) = &item.masks {
        masks.check_ai_source(
            item.identity.as_deref(),
            &value.identity,
            value.plan.as_ref(),
        )?;
    }
    value.masks =
        super::material_masks::inspect_material_binding(engines, item, value.video.as_ref())
            .await?;
    Ok(value)
}

/// New-input admission only. Existing work orders may still contain the
/// earlier independent-camera image sets, including mixed pixel dimensions.
pub async fn inspect_new_material(
    engines: &EnginePaths,
    item: &MaterialInput,
    quality: Quality,
    policy: GenerationPolicy,
) -> Result<MaterialAnalysis> {
    let analysis = inspect_material(engines, item, quality, policy).await?;
    validate_camera_grouping_analysis(item, &analysis, Some(CAMERA_GROUPING_POLICY_VERSION))?;
    Ok(analysis)
}

pub fn validate_camera_grouping_analysis(
    item: &MaterialInput,
    analysis: &MaterialAnalysis,
    camera_policy: Option<u32>,
) -> Result<()> {
    validate_camera_policy_version(camera_policy)?;
    let Some(camera_policy) = camera_policy else {
        return Ok(());
    };
    if analysis.image_sequence.is_none() || analysis.dimensions.len() <= 1 {
        return Ok(());
    }
    if camera_policy == CAMERA_GROUPING_POLICY_VERSION
        && orientation_compatible_dimensions(&analysis.dimensions)
    {
        return Ok(());
    }
    // The cached bounded-header analysis already found a mismatch. Only this
    // rejected path rereads enough headers to use the existing precise error
    // (file and actual/expected dimensions), not a new generic UI message.
    let files = item.source.members()?;
    let first = files
        .first()
        .ok_or_else(|| SplatError::Process("INPUT_CHANGED".into()))?;
    let expected = crate::video::image_projection::inspect(first)?;
    let expected_signature = [
        expected.width.min(expected.height),
        expected.width.max(expected.height),
    ];
    for file in files.iter().skip(1) {
        let image = crate::video::image_projection::inspect(file)?;
        let same_group = if camera_policy == CAMERA_GROUPING_POLICY_VERSION {
            [image.width.min(image.height), image.width.max(image.height)] == expected_signature
        } else {
            (image.width, image.height) == (expected.width, expected.height)
        };
        if !same_group {
            return Err(SplatError::InvalidVideo(format!(
                "图片序列分辨率不一致：{} 为 {}×{}，预期 {}×{}",
                file.display(),
                image.width,
                image.height,
                expected.width,
                expected.height,
            )));
        }
    }
    Err(SplatError::Process("INPUT_CHANGED".into()))
}

/// Final creation guard for transports that did not perform GUI/MCP
/// inspection. Image analysis is cached; videos never launch FFprobe here.
pub async fn validate_camera_grouping_inputs(
    inputs: &GenerationInputs,
    quality: Quality,
    policy: GenerationPolicy,
    camera_policy: Option<u32>,
    reshoot: bool,
) -> Result<()> {
    validate_camera_policy_version(camera_policy)?;
    if let GenerationInputs::Materials { items } = inputs {
        let engines = crate::pipeline::runner::default_engine_paths(None);
        let mut count = GenerationInputCount::default();
        for item in items {
            if matches!(&item.source, InputSource::Video { .. }) {
                count.has_video = true;
                continue;
            }
            let analysis = inspect_material(&engines, item, quality, policy).await?;
            validate_camera_grouping_analysis(item, &analysis, camera_policy)?;
            count.observe(&analysis);
        }
        count.require_minimum(reshoot)?;
    }
    Ok(())
}

fn validate_camera_policy_version(version: Option<u32>) -> Result<()> {
    if let Some(version) = version {
        if !camera_grouping_policy_supported(version) {
            return Err(SplatError::Process(format!(
                "Unsupported camera grouping policy version: {version}"
            )));
        }
    }
    Ok(())
}

pub fn projection(item: &MaterialInput, analysis: &MaterialAnalysis) -> Result<VideoProjection> {
    use VideoProjection::*;
    let d = &analysis.projection_detection;
    if d.insv_model.is_some() && item.projection == Perspective {
        return Err(crate::video::insv::InsvError::Unsupported.into());
    }
    if d.confirmed_erp && item.projection == Perspective {
        return Err(SplatError::Process("INPUT_CHANGED".into()));
    }
    if item.projection == Perspective {
        return Ok(Perspective);
    }
    if item.projection == Equirectangular && !d.supported_erp {
        return Err(SplatError::Process("不支持此图片集的全景格式。请使用同尺寸、已拼接、单目、完整 360°×180° 的 2:1 ERP 图片。".into()));
    }
    if d.requires_choice && item.projection == Auto {
        return Err(SplatError::Process("CONFIRMATION_REQUIRED".into()));
    }
    Ok(if d.confirmed_erp || item.projection == Equirectangular {
        Equirectangular
    } else {
        Perspective
    })
}

/// Coarse aggregate estimate, never borrowing the first source's dimensions or
/// claiming a reconstruction-dependent Splat budget. No hardware probe occurs.
pub fn estimate(
    analyses: &[MaterialAnalysis],
    quality: Quality,
    samples: &[crate::pipeline::estimate::RuntimeSample],
) -> Option<crate::pipeline::estimate::RuntimeEstimate> {
    let count = analyses
        .iter()
        .map(|a| {
            a.plan.as_ref().map_or_else(
                || a.image_sequence.as_ref().map_or(0, |i| i.image_count),
                |p| p.estimated_frames,
            )
        })
        .sum::<u64>();
    if count == 0 {
        return None;
    }
    let edge = analyses
        .iter()
        .flat_map(|a| {
            a.dimensions
                .iter()
                .map(|d| d[0].max(d[1]))
                .chain(a.video.iter().map(|v| v.width.max(v.height)))
        })
        .max()
        .unwrap_or(1);
    let plan = FramePlan {
        estimated_frames: count,
        ..Default::default()
    };
    Some(
        super::estimate::estimate_runtime_for_images_with_brush_and_resolution(
            count, edge, &plan, quality, samples, None, None, edge,
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gps_summary_uses_final_adopted_model_and_never_claims_unrelated_sources() {
        let mut checkpoint = InputCheckpoint::new(GenerationInputs::Materials { items: vec![] });
        checkpoint.sources = serde_json::from_value(serde_json::json!([
            {"id":"__source","identity":"old","projection":"perspective","names":["old.png"],"originals":[]},
            {"id":"one","identity":"one","projection":"perspective","names":["a.png"],"originals":[]},
            {"id":"two","identity":"two","projection":"perspective","names":["b.png"],"originals":[]}
        ])).unwrap();
        let records = ["old.png", "a.png", "b.png"]
            .map(String::from)
            .into_iter()
            .collect();
        let final_names = ["old.png", "b.png"].map(String::from).into_iter().collect();
        let summary =
            GpsAssistance::participating(&checkpoint, &records, &final_names, Some("complete"))
                .unwrap();
        assert_eq!(summary.detected_source_ids, vec!["two"]);
        assert_eq!(summary.status, "enabled");
        assert_eq!(
            GpsAssistance::participating(&checkpoint, &records, &final_names, Some("fallback"))
                .unwrap()
                .status,
            "fallback"
        );
        assert!(GpsAssistance::participating(
            &checkpoint,
            &records,
            &HashSet::new(),
            Some("complete")
        )
        .is_none());
    }
    #[test]
    fn reshoot_low_registration_cannot_be_hidden_by_old_frames() {
        let mut c = InputCheckpoint::new(GenerationInputs::Materials {
            items: vec![item(Path::new("new"))],
        });
        let mut plan = super::super::execution_plan::ExecutionPlan::normal();
        plan.success.require_any_new_source = true;
        c.execution_plan = Some(plan);
        let source = |id: &str, n, r| SourceAdoption {
            source_id: id.into(),
            planned_frames: n,
            prepared_frames: n,
            registered_frames: r,
            adopted: r > 0,
            omitted_reason: None,
        };
        c.source_adoption = vec![source("__source", 10000, 10000), source("set-1", 1000, 1)];
        let warning = source_adoption_warning(&c).unwrap();
        assert!(warning.contains("1/1000"));
        assert!(!warning.contains("10001"));
        c.source_adoption = vec![source("set-1", 10, 1), source("second", 1000, 1000)];
        assert!(source_adoption_warning(&c)
            .unwrap()
            .starts_with("new：补拍画面已加入 1/10"));
        c.source_adoption = vec![source("set-1", 100, 80)];
        assert!(source_adoption_warning(&c).is_none());
        c.source_adoption = vec![source("set-1", 100, 0)];
        assert!(source_adoption_warning(&c)
            .unwrap()
            .contains("部分素材未能参与生成"));
        c.source_adoption.clear();
        assert!(source_adoption_warning(&c).is_none());
    }
    fn video(frames: u64, fps: f64) -> VideoInfo {
        VideoInfo {
            duration: frames as f64 / fps,
            fps,
            total_frames: frames,
            width: 1920,
            height: 1080,
            codec: "h264".into(),
            rotation: 0,
            pixel_format: "yuv420p".into(),
            has_alpha: false,
        }
    }
    fn item(path: &Path) -> MaterialInput {
        MaterialInput {
            masks: None,
            id: "set-1".into(),
            source: InputSource::ImageFolder { path: path.into() },
            identity: None,
            projection: VideoProjection::Auto,
            image_matching_strategy: Default::default(),
            camera_relation: None,
            confirmed_small_images: false,
            confirmed_image_order: false,
            frame_removal_fps: None,
        }
    }
    fn images(path: &Path, count: usize) {
        std::fs::create_dir_all(path).unwrap();
        for i in 0..count {
            image::RgbImage::new(32, 24)
                .save(path.join(format!("image{i}.png")))
                .unwrap();
        }
    }

    #[tokio::test]
    async fn still_image_admission_counts_all_sources_and_accepts_singleton_materials() {
        let root = tempfile::tempdir().unwrap();
        let engines = EnginePaths::from_root(root.path());
        let policy = GenerationPolicy::default();
        for (left, right) in [(15, 15), (20, 20), (14, 15), (1, 1)] {
            let a = root.path().join(format!("a-{left}-{right}"));
            let b = root.path().join(format!("b-{left}-{right}"));
            images(&a, left);
            images(&b, right);
            let mut first = item(&a);
            let mut second = item(&b);
            first.projection = VideoProjection::Perspective;
            second.id = "second".into();
            second.projection = VideoProjection::Perspective;
            let mut inputs = GenerationInputs::Materials {
                items: vec![first, second],
            };
            let result = validate_for_task(&engines, &inputs, Quality::Fast, policy, false).await;
            if left + right >= 30 {
                result.unwrap();
            } else {
                assert!(
                    matches!(result, Err(SplatError::SmallImageSet { images, vggt_candidate: false }) if images == (left + right) as u64)
                );
                let GenerationInputs::Materials { items } = &mut inputs else {
                    unreachable!()
                };
                for item in items {
                    item.confirmed_small_images = true;
                }
                validate_for_task(&engines, &inputs, Quality::Fast, policy, false)
                    .await
                    .unwrap();
            }
        }

        let path = root.path().join("singleton");
        images(&path, 1);
        let mut input = item(&path);
        input.projection = VideoProjection::Perspective;
        for source in [
            input.source.clone(),
            InputSource::Images {
                paths: vec![path.join("image0.png")],
            },
        ] {
            input.source = source;
            let analysis = inspect_material(&engines, &input, Quality::Fast, policy)
                .await
                .unwrap();
            assert_eq!(analysis.image_sequence.unwrap().image_count, 1);
            let inputs = GenerationInputs::Materials {
                items: vec![input.clone()],
            };
            assert!(matches!(
                validate_for_task(&engines, &inputs, Quality::Fast, policy, false).await,
                Err(SplatError::InputAdmission(
                    crate::error::InputAdmissionReason::InsufficientImages
                ))
            ));
            validate_for_task(&engines, &inputs, Quality::Fast, policy, true)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn explicit_material_masks_are_inspected_frozen_and_admitted() {
        use super::super::material_masks::{MaskSource, MaterialMasks};
        let root = tempfile::tempdir().unwrap();
        let photos = root.path().join("photos");
        let masks = root.path().join("masks");
        images(&photos, 2);
        images(&masks, 2);
        let mut input = item(&photos);
        input.confirmed_small_images = true;
        input.projection = VideoProjection::Perspective;
        let legacy = serde_json::to_value(&input).unwrap();
        assert!(legacy.get("masks").is_none());
        assert!(serde_json::from_value::<MaterialInput>(legacy)
            .unwrap()
            .masks
            .is_none());
        let engines = EnginePaths::from_root(root.path());
        let policy = GenerationPolicy::default();
        input.masks = Some(Box::new(MaterialMasks {
            background: Some(MaskSource::External {
                source: InputSource::ImageFolder {
                    path: masks.clone(),
                },
                identity: None,
            }),
            foreground: None,
        }));
        let analysis = inspect_new_material(&engines, &input, Quality::Fast, policy)
            .await
            .unwrap();
        let Some(MaskSource::External {
            identity: Some(_), ..
        }) = analysis.masks.unwrap().background
        else {
            panic!("preflight did not bind the external source");
        };
        let inputs = GenerationInputs::Materials {
            items: vec![input.clone()],
        }
        .canonicalized()
        .unwrap();
        inputs.check_identities().unwrap();
        validate_for_task(&engines, &inputs, Quality::Fast, policy, false)
            .await
            .unwrap();
        image::RgbImage::new(48, 32)
            .save(masks.join("image0.png"))
            .unwrap();
        assert!(inputs.check_identities().is_err());
        assert!(
            inspect_new_material(&engines, &input, Quality::Fast, policy)
                .await
                .is_err()
        );
        // Previously saved absent masks and explicit default/no-alpha do not
        // change the existing admission behaviour.
        input.masks = Some(Box::new(MaterialMasks::default()));
        validate_for_task(
            &engines,
            &GenerationInputs::Materials { items: vec![input] },
            Quality::Fast,
            policy,
            false,
        )
        .await
        .unwrap();
    }

    #[test]
    fn any_video_exempts_the_task_from_still_image_count_confirmation() {
        for images in [0, 1, 29, 30] {
            let count = GenerationInputCount {
                images,
                has_video: true,
            };
            count.require_minimum(false).unwrap();
            assert!(!count.needs_small_warning(false));
        }
        for images in [1, 2, 29, 30] {
            let count = GenerationInputCount {
                images,
                has_video: false,
            };
            count.require_minimum(true).unwrap();
            assert!(!count.needs_small_warning(true));
        }
    }
    #[test]
    fn version_five_inspection_range_keeps_legacy_limits() {
        let policy = GenerationPolicy {
            version: 5,
            ..GenerationPolicy::default()
        };
        let range = frame_sampling_range(policy, &video(1800, 30.), Quality::Balanced)
            .unwrap()
            .unwrap();
        assert!((range.minimum_target_fps - 0.1).abs() < 1e-9);
        assert!((range.maximum_target_fps - 29.9).abs() < 1e-9);
        assert_eq!(range.minimum.estimated_frames, 30);
        assert!((range.minimum.sampling_fps - 0.5).abs() < 1e-9);
        assert_eq!(range.maximum.estimated_frames, 1794);
        assert!((range.maximum.sampling_fps - 29.9).abs() < 1e-9);
    }
    #[test]
    fn version_six_inspection_range_keeps_the_exact_source_endpoint() {
        let mut clip = video(1800, 30.);
        clip.duration = 60.2;
        let range = frame_sampling_range(GenerationPolicy::default(), &clip, Quality::Balanced)
            .unwrap()
            .unwrap();
        assert_eq!(range.maximum_target_fps, 30.);
        assert_eq!(range.maximum.estimated_frames, 1800);
        assert_eq!(range.maximum.sampling_fps, 30.);
        assert_eq!(range.maximum.retention_ratio, 1.);
    }
    #[tokio::test]
    async fn legacy_image_preflight_accepts_mixed_sizes_and_replans_without_reading_headers() {
        let root = tempfile::tempdir().unwrap();
        images(root.path(), 3);
        image::RgbImage::new(48, 64)
            .save(root.path().join("image1.png"))
            .unwrap();
        let engines = crate::pipeline::runner::default_engine_paths(Some(
            root.path().join("missing-engines"),
        ));
        let input = item(root.path());
        let policy = GenerationPolicy::default();
        let first = inspect_material(&engines, &input, Quality::Balanced, policy)
            .await
            .unwrap();
        assert_eq!(first.image_sequence.unwrap().image_count, 3);
        let reads = crate::video::image_projection::header_reads_for_test(root.path());
        let second = inspect_material(
            &engines,
            &input,
            Quality::High,
            GenerationPolicy {
                frame_sampling_fps: Some(7.5),
                ..policy
            },
        )
        .await
        .unwrap();
        assert_eq!(second.identity, first.identity);
        assert_eq!(
            crate::video::image_projection::header_reads_for_test(root.path()),
            reads
        );
    }
    #[tokio::test]
    async fn new_image_admission_rejects_unrelated_dimensions_but_saved_legacy_policy_remains_valid(
    ) {
        let root = tempfile::tempdir().unwrap();
        images(root.path(), 3);
        image::RgbImage::new(48, 64)
            .save(root.path().join("image1.png"))
            .unwrap();
        let engines =
            crate::pipeline::runner::default_engine_paths(Some(root.path().join("missing")));
        let mut input = item(root.path());
        input.confirmed_small_images = true;
        let error =
            inspect_new_material(&engines, &input, Quality::Fast, GenerationPolicy::default())
                .await
                .err()
                .expect("mixed image dimensions must be rejected")
                .to_string();
        assert!(error.contains("图片序列分辨率不一致"), "{error}");
        assert!(error.contains("image1.png") && error.contains("48×64") && error.contains("32×24"));
        let request = GenerationInputs::Materials { items: vec![input] };
        assert!(validate(
            &engines,
            &request,
            Quality::High,
            GenerationPolicy::default()
        )
        .await
        .is_err());
        validate_for_camera_policy(
            &engines,
            &request,
            Quality::High,
            GenerationPolicy::default(),
            None,
            false,
        )
        .await
        .unwrap();
    }
    #[tokio::test]
    async fn new_image_admission_accepts_orientation_swapped_folder_and_loose_images() {
        let root = tempfile::tempdir().unwrap();
        image::RgbImage::new(32, 24)
            .save(root.path().join("landscape.png"))
            .unwrap();
        image::RgbImage::new(24, 32)
            .save(root.path().join("portrait.png"))
            .unwrap();
        let engines =
            crate::pipeline::runner::default_engine_paths(Some(root.path().join("missing")));
        for source in [
            InputSource::ImageFolder {
                path: root.path().into(),
            },
            InputSource::Images {
                paths: vec![
                    root.path().join("landscape.png"),
                    root.path().join("portrait.png"),
                ],
            },
        ] {
            let mut input = item(root.path());
            input.source = source;
            input.confirmed_small_images = true;
            let analysis =
                inspect_new_material(&engines, &input, Quality::Fast, GenerationPolicy::default())
                    .await
                    .unwrap();
            assert_eq!(analysis.dimensions, vec![[24, 32], [32, 24]]);
            validate(
                &engines,
                &GenerationInputs::Materials { items: vec![input] },
                Quality::Fast,
                GenerationPolicy::default(),
            )
            .await
            .unwrap();
        }
    }
    #[tokio::test]
    async fn separate_same_sized_sources_may_have_different_dimensions_without_extra_header_scans()
    {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("first");
        let second = root.path().join("second");
        images(&first, 2);
        images(&second, 2);
        for index in 0..2 {
            image::RgbImage::new(64, 48)
                .save(second.join(format!("image{index}.png")))
                .unwrap();
        }
        let engines =
            crate::pipeline::runner::default_engine_paths(Some(root.path().join("missing")));
        let mut one = item(&first);
        one.confirmed_small_images = true;
        let mut two = item(&second);
        two.id = "second".into();
        two.confirmed_small_images = true;
        for input in [&one, &two] {
            inspect_new_material(&engines, input, Quality::Fast, GenerationPolicy::default())
                .await
                .unwrap();
        }
        let reads = [first.as_path(), second.as_path()]
            .map(crate::video::image_projection::header_reads_for_test);
        let request = GenerationInputs::Materials {
            items: vec![one, two],
        };
        validate(
            &engines,
            &request,
            Quality::High,
            GenerationPolicy::default(),
        )
        .await
        .unwrap();
        assert_eq!(
            [first.as_path(), second.as_path()]
                .map(crate::video::image_projection::header_reads_for_test),
            reads
        );
    }
    #[test]
    fn absent_camera_policy_keeps_legacy_checkpoint_identity_and_unknown_versions_are_rejected() {
        let mut checkpoint = InputCheckpoint::new(GenerationInputs::Materials { items: vec![] });
        let old = serde_json::to_value(&checkpoint).unwrap();
        assert!(old.get("cameraGroupingPolicyVersion").is_none());
        assert_eq!(
            serde_json::from_value::<InputCheckpoint>(old)
                .unwrap()
                .camera_grouping_policy_version,
            None
        );
        checkpoint.camera_grouping_policy_version = Some(CAMERA_GROUPING_POLICY_VERSION);
        let new = serde_json::to_value(&checkpoint).unwrap();
        assert_eq!(
            new["cameraGroupingPolicyVersion"],
            CAMERA_GROUPING_POLICY_VERSION
        );
        assert!(validate_camera_policy_version(Some(CAMERA_GROUPING_POLICY_SHARED_SOURCE)).is_ok());
        assert!(validate_camera_policy_version(Some(3)).is_err());
    }
    #[test]
    fn image_members_are_natural_sorted_identity_bound_and_overlap_checked() {
        let root = tempfile::tempdir().unwrap();
        images(root.path(), 12);
        let mut input = item(root.path());
        let members = input.source.members().unwrap();
        assert_eq!(members[2].file_name().unwrap(), "image2.png");
        assert_eq!(members[10].file_name().unwrap(), "image10.png");
        input.identity = Some(input.source.identity().unwrap());
        let request = GenerationInputs::Materials {
            items: vec![input.clone()],
        };
        request.check_identities().unwrap();
        image::RgbImage::new(40, 30)
            .save(root.path().join("image0.png"))
            .unwrap();
        assert!(request
            .check_identities()
            .unwrap_err()
            .to_string()
            .contains("INPUT_CHANGED"));
        let mut overlap = input.clone();
        overlap.id = "loose".into();
        overlap.identity = None;
        overlap.source = InputSource::Images {
            paths: members[..2].to_vec(),
        };
        assert!(GenerationInputs::Materials {
            items: vec![input, overlap]
        }
        .authorized_paths()
        .unwrap_err()
        .to_string()
        .contains(DUPLICATE));
    }
    #[tokio::test]
    async fn image_order_is_required_per_set_above_one_hundred_and_small_sets_need_consent() {
        let root = tempfile::tempdir().unwrap();
        images(root.path(), 101);
        let engines =
            crate::pipeline::runner::default_engine_paths(Some(root.path().join("missing")));
        let input = item(root.path());
        let request = GenerationInputs::Materials {
            items: vec![input.clone()],
        };
        assert!(validate(
            &engines,
            &request,
            Quality::Fast,
            GenerationPolicy::default()
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("CONFIRMATION_REQUIRED"));
        let request = GenerationInputs::Materials {
            items: vec![MaterialInput {
                confirmed_image_order: true,
                image_matching_strategy: ImageMatchingStrategy::Sequential,
                ..input
            }],
        };
        validate(
            &engines,
            &request,
            Quality::Fast,
            GenerationPolicy::default(),
        )
        .await
        .unwrap();
        let small = root.path().join("small");
        images(&small, 2);
        let mut input = item(&small);
        assert!(validate(
            &engines,
            &GenerationInputs::Materials {
                items: vec![input.clone()]
            },
            Quality::Fast,
            GenerationPolicy::default()
        )
        .await
        .is_err());
        input.confirmed_small_images = true;
        let invalid_removal = MaterialInput {
            frame_removal_fps: Some(1.0),
            ..input.clone()
        };
        assert!(validate(
            &engines,
            &GenerationInputs::Materials {
                items: vec![invalid_removal]
            },
            Quality::Fast,
            GenerationPolicy::default(),
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("only for video"));
        validate(
            &engines,
            &GenerationInputs::Materials { items: vec![input] },
            Quality::Fast,
            GenerationPolicy::default(),
        )
        .await
        .unwrap();
    }
    #[tokio::test]
    async fn two_to_one_images_require_choice_without_claiming_metadata_and_cannot_bypass_dimensions(
    ) {
        let root = tempfile::tempdir().unwrap();
        images(root.path(), 2);
        for name in ["image0.png", "image1.png"] {
            image::RgbImage::new(128, 64)
                .save(root.path().join(name))
                .unwrap();
        }
        let engines =
            crate::pipeline::runner::default_engine_paths(Some(root.path().join("missing")));
        let mut input = item(root.path());
        let a = inspect_material(&engines, &input, Quality::Fast, GenerationPolicy::default())
            .await
            .unwrap();
        assert!(a.projection_detection.requires_choice);
        assert!(!a.projection_detection.confirmed_erp);
        assert!(projection(&input, &a).is_err());
        input.projection = VideoProjection::Perspective;
        assert_eq!(
            projection(&input, &a).unwrap(),
            VideoProjection::Perspective
        );
        image::RgbImage::new(256, 128)
            .save(root.path().join("image1.png"))
            .unwrap();
        let a = inspect_material(&engines, &input, Quality::Fast, GenerationPolicy::default())
            .await
            .unwrap();
        assert!(!a.projection_detection.supported_erp);
        input.projection = VideoProjection::Equirectangular;
        assert!(projection(&input, &a).is_err());
    }
}
