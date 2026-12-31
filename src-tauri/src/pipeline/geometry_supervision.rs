//! Durable geometry recipe and its independently validated inference assets.
use super::run_observation::{Backend, Fact, FallbackReason, Work, WorkTimer};
use crate::{
    engines::gpu_selection::NativePlatform,
    error::{Result, SplatError},
    pipeline::{
        runner::{application_activity::ApplicationActivity, EventSink},
        PipelineStage,
    },
    process::{ProcessManager, ProcessObserver, ProcessSpec, ProcessStream, ProcessUpdate},
    project::ProjectOutput,
    reconstruction::geometry::{self, GeometryConfig},
};
use ooo_splat_inference as inference;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime},
};
use tokio_util::sync::CancellationToken;

pub(crate) mod capability;
mod native_failure;
pub(super) mod preflight;
pub(crate) mod preview;
use native_failure::Evidence;
pub(super) use native_failure::ProbeResult;
pub use native_failure::{MogeFailure, MogeFailureKind};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeometryCheckpoint {
    pub effective: GeometryConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpha_channel_restricted: Option<bool>,
    pub reason: Option<String>,
    pub resource_manifest: Option<PathBuf>,
    pub resource_sha256: Option<String>,
    pub brush_sha256: Option<String>,
    pub device: inference::Device,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_adapter: Option<String>,
    /// The session preflight chooses the compute route before actual work.
    /// Absent in historical recipes, whose candidate identity is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compute_backend: Option<capability::ComputeBackend>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rgb_fallback: Option<RgbFallback>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_upgrade: Option<BundleUpgrade>,
    pub prepared: Option<PreparedGeometry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<FrozenRaw>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GeometryIsolation {
    pub archive_id: uuid::Uuid,
    pub base_identity: String,
    pub dataset_manifest_identity: String,
    pub pending_recipe_identity: String,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RgbFallback {
    pub previous_reason: Option<String>,
    pub failure: MogeFailure,
    pub isolation: GeometryIsolation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BundleUpgrade {
    pub from: String,
    pub to: String,
    pub isolation: GeometryIsolation,
    /// Persist the outcome before moving any cache. A resumed rename must
    /// not retry either an already qualified or an already failed adapter.
    pub(super) qualification: Option<ProbeResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedGeometry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_policy: Option<inference::geometry_schedule::Policy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_identity: Option<String>,
    pub version: u32,
    pub dataset_relative: PathBuf,
    pub base_identity: String,
    pub max_resolution: u32,
    pub files: BTreeMap<PathBuf, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrozenRaw {
    pub relative_path: PathBuf,
    pub sha256: String,
    pub recipe_identity: String,
    pub output: ProjectOutput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_proof: Option<crate::pipeline::reshoot_connection::ConnectionProof>,
}
impl PartialEq for FrozenRaw {
    fn eq(&self, other: &Self) -> bool {
        self.relative_path == other.relative_path
            && self.sha256 == other.sha256
            && self.recipe_identity == other.recipe_identity
            && self.output.splat_count == other.output.splat_count
            && self.output.file_size == other.output.file_size
            && self.connection_proof == other.connection_proof
    }
}

const BUNDLED_MANIFEST: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/bundled-inference-manifest.json"));

#[cfg(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
const NATIVE_BUILD_INFO: &[u8] = include_bytes!(concat!(
    env!("OUT_DIR"),
    "/native-inference-build-info.json"
));
#[cfg(not(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
)))]
const NATIVE_BUILD_INFO: &[u8] = &[];

// A diagnostic pack may have the exact same autoBind resources.
// Never infer release provenance from the mutable installation alone.
fn native_release_info(
    platform: NativePlatform,
    manifest: &Path,
    sha: &str,
    embedded: &[u8],
) -> bool {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    if embedded.is_empty() || embedded.len() > 64 * 1024 {
        return false;
    }
    let Ok(info) = serde_json::from_slice::<serde_json::Value>(embedded) else {
        return false;
    };
    let lock = include_bytes!("../../../engines/inference-runtime.json");
    if info["schemaVersion"] != 1
        || info["platform"] != platform.bundle_target()
        || info["lockSha256"] != format!("{:x}", Sha256::digest(lock))
        || info["nativeWebgpuReleaseSha256"] != sha
        || info.get("nativeWebgpuCandidateSha256").is_some()
    {
        return false;
    }
    let path = manifest.with_file_name("BUILD-INFO.json");
    if !path
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() == embedded.len() as u64)
    {
        return false;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(embedded.len() as u64 + 1).read_to_end(&mut bytes))
        .is_ok()
        && bytes == embedded
}

pub(super) fn native_gpu_locked(
    manifest: &Path,
    resources: &inference::Resources,
    sha: &str,
) -> bool {
    locked_pack(sha)
        && NativePlatform::current().is_none_or(|platform| {
            development_manifest().is_none()
                && !(platform == NativePlatform::Apple
                    && cfg!(debug_assertions)
                    && std::env::var_os("OOOSPLAT_BRUSH").is_some())
                && native_pack(platform, resources)
                && crate::engines::brush::pinned_release_sha256(&resources.brush_sha256)
                && native_release_info(platform, manifest, sha, NATIVE_BUILD_INFO)
        })
}

pub(super) fn native_pack(platform: NativePlatform, resources: &inference::Resources) -> bool {
    let (os, arch) = match platform {
        NativePlatform::Linux => ("linux", "x86_64"),
        NativePlatform::Apple => ("macos", "aarch64"),
    };
    resources.bundled && resources.platform == os && resources.architecture == arch
}

pub(super) fn native_provider(platform: NativePlatform, resources: &inference::Resources) -> bool {
    native_pack(platform, resources)
        && resources.webgpu.as_ref().is_some_and(|pack| {
            pack.auto_bind
                && pack.adapters.is_empty()
                && pack.dawn_backend.as_deref() == Some(platform.backend())
        })
}

pub(super) fn locked_pack(sha: &str) -> bool {
    use sha2::{Digest, Sha256};
    !BUNDLED_MANIFEST.is_empty() && sha == format!("{:x}", Sha256::digest(BUNDLED_MANIFEST))
}

fn bundled_manifest_path(brush: &Path) -> Option<PathBuf> {
    // All three platform layouts place inference alongside the engines
    // directory, not relative to the current directory or project.
    let suffix = if cfg!(windows) {
        Path::new("brush/brush_app.exe")
    } else if cfg!(target_os = "macos") {
        Path::new("macos/arm64/bin/brush_app")
    } else {
        Path::new("linux/brush/brush_app")
    };
    if !brush.ends_with(suffix) {
        return None;
    }
    let root = brush.ancestors().nth(suffix.components().count())?;
    Some(root.join("inference/bundle/resources.json"))
}

fn development_manifest() -> Option<PathBuf> {
    if cfg!(debug_assertions) {
        std::env::var_os("OOOSPLAT_INFERENCE_RESOURCES").map(PathBuf::from)
    } else {
        None
    }
}

pub(super) fn release_manifest_matches(bytes: &[u8]) -> bool {
    !BUNDLED_MANIFEST.is_empty() && bytes == BUNDLED_MANIFEST
}

pub fn bundled_resources(brush: &Path) -> bool {
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        return crate::testing::bundled_geometry();
    }
    !cfg!(test)
        && !BUNDLED_MANIFEST.is_empty()
        && development_manifest().is_none()
        && bundled_manifest_path(brush).is_some()
}

pub fn local_manifest(brush: &Path) -> Option<PathBuf> {
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        return crate::testing::geometry_manifest();
    }
    #[cfg(test)]
    if let Ok(path) = NATIVE_TEST_ROOT.try_with(|root| private_test_manifest(root, brush)) {
        return path;
    }
    development_manifest().or_else(|| {
        bundled_resources(brush)
            .then(|| bundled_manifest_path(brush))
            .flatten()
    })
}

/// A production executable accepts only its build-time manifest. Merely
/// marking a relocated or developer-supplied JSON as bundled is not enough.
pub(super) fn read_resource_manifest(manifest: &Path) -> inference::Result<inference::Resources> {
    let resources = inference::Resources::read(manifest)?;
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        if resources.bundled && !release_manifest_matches(&std::fs::read(manifest)?) {
            return Err(inference::error(
                "Installed inference manifest does not match this application",
            ));
        }
        return Ok(resources);
    }
    let explicit_development = development_manifest()
        .and_then(|p| p.canonicalize().ok())
        .is_some_and(|p| manifest.canonicalize().is_ok_and(|m| m == p));
    if resources.bundled {
        if !explicit_development
            && (BUNDLED_MANIFEST.is_empty() || std::fs::read(manifest)? != BUNDLED_MANIFEST)
        {
            return Err(inference::error(
                "Installed inference manifest does not match this application",
            ));
        }
    } else if !cfg!(debug_assertions) {
        return Err(inference::error(
            "Development inference resources are unavailable in release builds",
        ));
    }
    Ok(resources)
}

fn wrap(e: impl std::fmt::Display) -> SplatError {
    SplatError::Process(format!("Geometry inference: {e}"))
}

pub(super) fn inference_error(e: Box<dyn std::error::Error + Send + Sync>) -> SplatError {
    match e.downcast::<std::io::Error>() {
        Ok(io) => SplatError::Io(*io),
        Err(other) => wrap(other),
    }
}

pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    crate::presets::spawn_pipeline_blocking(work)
        .await
        .map_err(wrap)?
}

pub async fn hash(path: &Path, cancel: &CancellationToken) -> Result<String> {
    let (path, cancel) = (path.to_owned(), cancel.clone());
    blocking(move || crate::video::panorama::fingerprint_cancellable(&path, &cancel)).await
}

pub fn local_brush_support(executable: &Path) -> bool {
    local_manifest(executable)
        .and_then(|path| read_resource_manifest(&path).ok())
        .is_some_and(|resources| {
            inference::sha256(executable).is_ok_and(|sha| sha == resources.brush_sha256)
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GeometryModelState {
    NotConfigured,
    Ready,
    Invalid,
}

/// A display-only resource check. A verified model is not proof that an
/// inference session or a particular GPU can execute it successfully.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeometryModelHealth {
    pub state: GeometryModelState,
    pub path: Option<PathBuf>,
    pub detail: String,
}

fn model_health_for_manifest(manifest: &Path, brush: &Path) -> GeometryModelHealth {
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() && !crate::testing::bundled_geometry() {
        return GeometryModelHealth {
            state: GeometryModelState::Ready,
            path: Some(manifest.to_owned()),
            detail: "Simulated model; real inference forbidden".into(),
        };
    }
    let mut display_path = manifest.to_owned();
    let result = (|| -> inference::Result<()> {
        let manifest = manifest.canonicalize()?;
        let root = manifest
            .parent()
            .ok_or_else(|| inference::error("Missing resource root"))?;
        let resources = read_resource_manifest(&manifest)?;
        if let Some(graph) = resources
            .models
            .get(inference::MOGE2_MODEL_ID)
            .and_then(|model| model.graphs.get("geometry"))
        {
            display_path = root.join(&graph.path);
        }
        let graphs = resources.verify_model(root, inference::MOGE2_MODEL_ID)?;
        display_path = graphs
            .get("geometry")
            .ok_or_else(|| inference::error("Missing MoGe-2 graph"))?
            .clone();
        resources.verify_asset(root, &resources.worker)?;
        resources.verify_asset(root, &resources.runtime)?;
        if let Some(pack) = &resources.webgpu {
            resources.verify_asset(root, &pack.plugin)?;
        }
        for asset in &resources.runtime_libraries {
            resources.verify_asset(root, asset)?;
        }
        if inference::sha256(brush)? != resources.brush_sha256 {
            return Err(inference::error(
                "Geometry runtime manifest does not match Brush",
            ));
        }
        Ok(())
    })();
    let (state, detail) = match result {
        Ok(()) => (
            GeometryModelState::Ready,
            "模型资源校验通过；实际推理将在任务中验证".into(),
        ),
        Err(error) => (
            GeometryModelState::Invalid,
            format!("MoGe-2 模型资源校验失败：{error}"),
        ),
    };
    GeometryModelHealth {
        state,
        path: Some(display_path),
        detail,
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ResourceStamp {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
    proof: ResourceProof,
}

#[derive(Debug, PartialEq, Eq)]
enum ResourceProof {
    Change(super::artifacts::FileChangeIdentity),
    Digest(String),
}

#[cfg(windows)]
mod content;

fn resource_stamps(
    paths: Vec<PathBuf>,
    change: impl Fn(&Path, &std::fs::Metadata) -> Result<Option<super::artifacts::FileChangeIdentity>>,
) -> Result<Vec<ResourceStamp>> {
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let path = path.canonicalize()?;
        let metadata = path.metadata()?;
        if !metadata.is_file() {
            return Err(geometry::invalid("Missing geometry resource file"));
        }
        let proof = change(&path, &metadata)?;
        files.push((path, metadata.len(), metadata.modified()?, proof));
    }
    // Compute all missing proofs as one bounded batch. No entry can reach
    // either cache with just a file name, size and modification time.
    let weak = files
        .iter()
        .filter(|f| f.3.is_none())
        .map(|f| (f.0.as_path(), f.1, f.2))
        .collect::<Vec<_>>();
    #[cfg(windows)]
    let mut digests = content::digests(&weak)?.into_iter();
    #[cfg(not(windows))]
    let mut digests = weak
        .iter()
        .map(|f| inference::sha256(f.0).map_err(inference_error))
        .collect::<Result<Vec<_>>>()?
        .into_iter();
    files
        .into_iter()
        .map(|(path, size, modified, proof)| {
            let proof = match proof {
                Some(change) => ResourceProof::Change(change),
                None => ResourceProof::Digest(
                    digests
                        .next()
                        .ok_or_else(|| geometry::invalid("Missing resource digest"))?,
                ),
            };
            Ok(ResourceStamp {
                path,
                size,
                modified,
                proof,
            })
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
struct AdmissionIdentity {
    manifest: PathBuf,
    sha: String,
    // Part of the cache identity. Losing or restoring release evidence must
    // invalidate previous GPU decisions without invalidating the CPU model.
    gpu_locked: bool,
    resources: inference::Resources,
    files: Vec<ResourceStamp>,
}

// The three snapshot sites share one permit. Waiting can be cancelled by
// dropping this future. Once started, the blocking reader owns the permit
// until all its scoped workers are joined, even if its caller went away.
async fn sample_identity(manifest: &Path, brush: &Path) -> Result<AdmissionIdentity> {
    static READS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let permit = READS.acquire().await.map_err(wrap)?;
    let (manifest, brush) = (manifest.to_owned(), brush.to_owned());
    blocking(move || {
        let _permit = permit;
        admission_identity(&manifest, &brush)
    })
    .await
}

fn admission_identity(manifest: &Path, brush: &Path) -> Result<AdmissionIdentity> {
    let manifest = manifest.canonicalize()?;
    let resources = read_resource_manifest(&manifest).map_err(inference_error)?;
    let sha = inference::sha256(&manifest).map_err(inference_error)?;
    let root = manifest
        .parent()
        .ok_or_else(|| geometry::invalid("Missing resource directory"))?;
    let mut paths = vec![manifest.clone(), brush.to_owned()];
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() && !crate::testing::bundled_geometry() {
        // The simulator deliberately supplies no real model weights. Its
        // exact manifest and executable identities still scope the receipt.
        return Ok(AdmissionIdentity {
            manifest,
            sha,
            gpu_locked: false,
            resources,
            files: resource_stamps(paths, super::artifacts::file_change_identity)?,
        });
    }
    let model = resources
        .models
        .get(inference::MOGE2_MODEL_ID)
        .ok_or_else(|| geometry::invalid("Missing MoGe-2 resources"))?;
    for asset in std::iter::once(&resources.worker)
        .chain(std::iter::once(&resources.runtime))
        .chain(resources.runtime_libraries.iter())
        .chain(resources.webgpu.iter().map(|provider| &provider.plugin))
        .chain(model.graphs.values())
        .chain(model.auxiliary.iter())
    {
        paths.push(root.join(&asset.path));
    }
    Ok(AdmissionIdentity {
        gpu_locked: native_gpu_locked(&manifest, &resources, &sha),
        manifest,
        sha,
        resources,
        files: resource_stamps(paths, super::artifacts::file_change_identity)?,
    })
}

const MODEL_HEALTH_TTL: Duration = Duration::from_secs(600);
const MODEL_FAILURE_TTL: Duration = Duration::from_secs(5);
static MODEL_HEALTH_CACHE: OnceLock<Mutex<ModelHealthCache>> = OnceLock::new();
type HealthReceipt = Option<(Instant, GeometryModelHealth)>;

enum ModelHealthPoll {
    Checked(GeometryModelHealth),
    Checking(tokio::sync::watch::Receiver<HealthReceipt>),
}

struct ModelHealthCheck {
    identity: Arc<AdmissionIdentity>,
    receipt: tokio::sync::watch::Receiver<HealthReceipt>,
}

/// One expensive resource verification at a time, shared by GUI and MCP.
/// A changed identity never sees the previous result, even while the previous
/// verification is still in flight. A cancelled polling client owns no work.
#[derive(Default)]
struct ModelHealthCache {
    current: Option<ModelHealthCheck>,
}

impl ModelHealthCache {
    fn refresh_failure(&mut self, identity: &AdmissionIdentity) {
        if self.current.as_ref().is_some_and(|check| {
            check.identity.as_ref() == identity
                && check
                    .receipt
                    .borrow()
                    .as_ref()
                    .is_some_and(|(_, health)| health.state == GeometryModelState::Invalid)
        }) {
            self.current = None;
        }
    }

    fn request(
        &mut self,
        identity: Arc<AdmissionIdentity>,
        verify: impl std::future::Future<Output = GeometryModelHealth> + Send + 'static,
    ) -> ModelHealthPoll {
        if let Some(current) = &self.current {
            if let Some((at, health)) = current.receipt.borrow().as_ref() {
                // Separate requests can share a transient failure briefly.
                let ttl = if health.state == GeometryModelState::Ready {
                    MODEL_HEALTH_TTL
                } else {
                    MODEL_FAILURE_TTL
                };
                if current.identity == identity && at.elapsed() < ttl {
                    return ModelHealthPoll::Checked(health.clone());
                }
            } else if current.receipt.has_changed().is_ok() {
                // Also serialize a change of resource identity. The caller will
                // request the new identity after this unrelated check finishes.
                return ModelHealthPoll::Checking(current.receipt.clone());
            }
        }
        let (send, receipt) = tokio::sync::watch::channel(None);
        self.current = Some(ModelHealthCheck {
            identity,
            receipt: receipt.clone(),
        });
        tokio::spawn(async move {
            let health = verify.await;
            send.send_replace(Some((Instant::now(), health)));
        });
        ModelHealthPoll::Checking(receipt)
    }
}

fn invalid_health(path: Option<PathBuf>, error: impl std::fmt::Display) -> GeometryModelHealth {
    GeometryModelHealth {
        state: GeometryModelState::Invalid,
        path,
        detail: format!("MoGe-2 模型资源校验失败：{error}"),
    }
}

async fn request_model_health(
    brush: &Path,
    refresh: bool,
) -> (ModelHealthPoll, Option<Arc<AdmissionIdentity>>) {
    let Some(manifest) = local_manifest(brush) else {
        return (
            ModelHealthPoll::Checked(GeometryModelHealth {
                state: GeometryModelState::NotConfigured,
                path: None,
                detail: "未配置 MoGe-2 模型".into(),
            }),
            None,
        );
    };
    // Normally just stamps and the small manifest. A file without a
    // reliable change stamp needs a digest even for a cache lookup.
    let identity = match sample_identity(&manifest, brush).await {
        Ok(identity) => Arc::new(identity),
        Err(error) => {
            return (
                ModelHealthPoll::Checked(invalid_health(Some(manifest), error)),
                None,
            )
        }
    };
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        return (
            ModelHealthPoll::Checked(GeometryModelHealth {
                state: GeometryModelState::Ready,
                path: Some(manifest),
                detail: "Simulated model; real inference forbidden".into(),
            }),
            Some(identity),
        );
    }
    let brush = brush.to_owned();
    let before = identity.clone();
    let mut cache = MODEL_HEALTH_CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if refresh {
        cache.refresh_failure(&identity);
    }
    let poll = cache.request(identity.clone(), async move {
        let (source, executable) = (manifest.clone(), brush.clone());
        let health =
            tokio::task::spawn_blocking(move || model_health_for_manifest(&source, &executable))
                .await
                .unwrap_or_else(|error| invalid_health(None, error));
        match sample_identity(&manifest, &brush).await {
            Ok(after) if after == *before => health,
            _ => invalid_health(
                Some(manifest),
                "Geometry resources changed during verification",
            ),
        }
    });
    // A different identity may already be hashing. Its completion only
    // wakes us to request our own check, never to adopt its result.
    let matching = cache
        .current
        .as_ref()
        .is_some_and(|c| c.identity == identity);
    (poll, matching.then_some(identity))
}

/// Non-blocking display snapshot for MCP status and material inspection.
/// None means a verification is in flight, not that assistance is unavailable.
pub(crate) async fn poll_model_health(brush: &Path) -> Option<GeometryModelHealth> {
    match request_model_health(brush, false).await.0 {
        ModelHealthPoll::Checked(health) => Some(health),
        ModelHealthPoll::Checking(_) => None,
    }
}

pub async fn check_model_health(brush: &Path) -> GeometryModelHealth {
    check_display_model_health(brush, false).await
}

pub(crate) async fn check_display_model_health(brush: &Path, refresh: bool) -> GeometryModelHealth {
    verified_model_health(brush, refresh).await.0
}

async fn verified_model_health(
    brush: &Path,
    refresh: bool,
) -> (GeometryModelHealth, Option<Arc<AdmissionIdentity>>) {
    loop {
        let (poll, identity) = request_model_health(brush, refresh).await;
        match poll {
            ModelHealthPoll::Checked(health) => return (health, identity),
            ModelHealthPoll::Checking(mut receipt) => {
                let pending = receipt.borrow().is_none();
                if pending && receipt.changed().await.is_err() {
                    return (
                        invalid_health(None, "Geometry resource check interrupted"),
                        None,
                    );
                }
                // The verifier checked this identity again after hashing.
                // Consume that exact receipt, even if hashing itself took
                // longer than the failure TTL. Do not poll or refresh it.
                if identity.is_some() {
                    if let Some((_, health)) = receipt.borrow().as_ref() {
                        return (health.clone(), identity);
                    }
                }
            }
        }
    }
}

fn unavailable(detail: impl std::fmt::Display) -> SplatError {
    SplatError::GeometryUnavailable {
        detail: detail.to_string(),
    }
}

pub(crate) fn assistance_config(config: Option<GeometryConfig>) -> Result<GeometryConfig> {
    let config = config
        .ok_or_else(|| unavailable("Geometry recipe missing"))?
        .effective();
    config.validate().map_err(unavailable)?;
    if !config.orientation {
        return Err(unavailable("Normal assistance is not configured"));
    }
    Ok(config)
}

/// Shared enabled-new-task admission. A real capability receipt is reused
/// across the desktop, task creation and task start; static resource presence
/// is not sufficient.
pub(crate) async fn require_admission(
    policy: Option<crate::pipeline::generation_policy::GenerationPolicy>,
    config: Option<GeometryConfig>,
    engines: &crate::engines::EnginePaths,
    selection: Option<&crate::engines::gpu_selection::GpuSelection>,
    normals_only: bool,
    execution_lock: &Path,
    caller_cancel: Option<&CancellationToken>,
) -> Result<Option<capability::Route>> {
    if let Some(caller) = caller_cancel {
        geometry::cancelled(caller)?;
    }
    if !policy.is_some_and(|p| p.geometry_assistance_enabled == Some(true)) {
        return Ok(None);
    }
    assistance_config(config)?;
    local_manifest(&engines.brush).ok_or_else(|| unavailable("MoGe-2 resources not configured"))?;
    let selected = match selection {
        Some(value) => value.clone(),
        None => {
            let selection = Box::pin(async {
                let inventory = crate::engines::gpu_selection::inventory(engines, false).await?;
                inventory
                    .configured_selection()
                    .await?
                    .ok_or_else(|| unavailable("GPU_SELECTION_REQUIRED"))
            });
            if let Some(caller) = caller_cancel {
                tokio::select! {
                    biased;
                    _ = caller.cancelled() => return Err(SplatError::Cancelled),
                    result = selection => result?,
                }
            } else {
                selection.await?
            }
        }
    };
    let result = capability::check_selection(
        engines,
        &selected,
        normals_only,
        false,
        Some(execution_lock),
        false,
        caller_cancel,
    )
    .await;
    if let Some(caller) = caller_cancel {
        geometry::cancelled(caller)?;
    }
    result
        .map(Some)
        .map_err(|reason| unavailable(reason.detail()))
}

async fn geometry_cli_supported(
    brush: &Path,
    process: &ProcessManager,
    log_path: Option<PathBuf>,
) -> Result<bool> {
    Ok(crate::engines::health::brush_cli(brush, process, log_path)
        .await?
        .geometry)
}

fn unsupported_geometry_cli() -> SplatError {
    geometry::invalid("Verified Brush does not support the geometry CLI contract")
}

async fn verify_geometry_cli(
    brush: &Path,
    process: &ProcessManager,
    log_path: Option<PathBuf>,
) -> Result<()> {
    if !geometry_cli_supported(brush, process, log_path).await? {
        return Err(unsupported_geometry_cli());
    }
    Ok(())
}

pub fn log(path: &Path, message: impl AsRef<str>) {
    // Technical activity is deliberately not a new UI message or failure cause.
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(
            file,
            "{} {}",
            chrono::Utc::now().to_rfc3339(),
            message.as_ref()
        );
    }
}

fn begin_preparation_activity(
    events: Option<&EventSink>,
    cancel: &CancellationToken,
    label: &'static str,
    total: Option<u64>,
) -> Option<Arc<ApplicationActivity>> {
    events.map(|events| {
        Arc::new(ApplicationActivity::begin_logged(
            events,
            PipelineStage::TrainingSplats,
            cancel,
            label,
            total,
        ))
    })
}

fn inference_label(normals: bool, device: inference::Device) -> &'static str {
    match (normals, device) {
        (true, inference::Device::Cpu) => "正在生成深度图与法线图（CPU）",
        // Device attribution is logged separately, only after verified dispatch.
        (true, inference::Device::WebGpu { .. }) => "正在生成深度图与法线图",
        (false, inference::Device::WebGpu { .. }) => "正在生成深度图",
        (true, inference::Device::Cuda { .. }) => "正在生成深度图与法线图（CUDA）",
        (true, inference::Device::DirectMl { .. }) => "正在生成深度图与法线图（DirectML）",
        (false, inference::Device::Cpu) => "正在生成深度图（CPU）",
        (false, inference::Device::Cuda { .. }) => "正在生成深度图（CUDA）",
        (false, inference::Device::DirectMl { .. }) => "正在生成深度图（DirectML）",
    }
}

#[derive(Deserialize)]
struct CompatibilityEvent {
    event: String,
    reason: inference::GpuCompatibility,
}
fn compatibility_exit(
    device: inference::Device,
    output: &crate::process::ProcessOutput,
) -> Option<inference::GpuCompatibility> {
    if !matches!(device, inference::Device::WebGpu { .. })
        || output.success
        || output.termination.abnormal()
        || output.exit_code != Some(inference::GPU_INCOMPATIBLE_EXIT)
    {
        return None;
    }
    let line = output.stderr.lines().last()?;
    let msg = serde_json::from_str::<CompatibilityEvent>(line).ok()?;
    (msg.event == "webgpuIncompatible").then_some(msg.reason)
}

pub(super) enum Preparation {
    Ready(PreparedGeometry),
    CpuRequired {
        reason: inference::GpuCompatibility,
        detail: String,
    },
    Isolated(MogeFailure),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InferenceImageProgress {
    version: u32,
    event: String,
    job_id: String,
    current: u64,
    total: u64,
}

fn inference_image_progress(line: &str, job_id: &str, total: u64) -> Option<u64> {
    if line.len() > 4096 {
        return None;
    }
    let progress: InferenceImageProgress = serde_json::from_str(line).ok()?;
    (progress.version == inference::PROTOCOL_VERSION
        && progress.event == "imageComplete"
        && progress.job_id == job_id
        && progress.total == total
        && (1..=total).contains(&progress.current))
    .then_some(progress.current)
}

fn inference_observer(
    job: String,
    total: u64,
    activity: Option<Arc<ApplicationActivity>>,
    expected_adapter: Option<String>,
    cpu_first_missing: Option<u64>,
    process: ProcessManager,
) -> ProcessObserver {
    let last = Mutex::new(0);
    let verified = std::sync::atomic::AtomicBool::new(false);
    Arc::new(move |update| {
        if let ProcessUpdate::Line {
            stream: ProcessStream::Stdout,
            line,
        } = update
        {
            if let Some(expected) = expected_adapter.as_deref() {
                if line.len() <= 1024 && line.contains("backendVerified") {
                    if let Ok(msg) = serde_json::from_str::<serde_json::Value>(&line) {
                        if msg["event"] == "backendVerified"
                            && msg["provider"] == "WebGPU"
                            && msg["version"] == inference::PROTOCOL_VERSION
                            && msg["jobId"] == job
                            && msg["adapter"].as_str().is_some_and(|a| {
                                crate::engines::gpu_selection::same_model(a, expected)
                            })
                            && msg["gpuComputeNodes"].as_u64().is_some_and(|n| n > 0)
                            && !verified.swap(true, std::sync::atomic::Ordering::Relaxed)
                        {
                            process.observe_fact(Fact::Verified(Work::Inference, Backend::WebGpu));
                            if let Some(activity) = &activity {
                                activity.log(format!("MoGe-2：WebGPU · {expected}"));
                            }
                        }
                    }
                }
            }
            if let Some(current) = inference_image_progress(&line, &job, total) {
                if cpu_first_missing == Some(current)
                    && !verified.swap(true, std::sync::atomic::Ordering::Relaxed)
                {
                    process.observe_fact(Fact::Verified(Work::Inference, Backend::Cpu));
                }
                let mut last = last.lock().unwrap_or_else(|p| p.into_inner());
                if current > *last {
                    *last = current;
                    if let Some(activity) = &activity {
                        activity.update(current, total);
                    }
                }
            }
        }
    })
}

fn rel(root: &Path, path: &Path) -> Result<PathBuf> {
    path.strip_prefix(root)
        .map(Path::to_owned)
        .map_err(|_| geometry::invalid("Geometry artifact outside project"))
}
pub fn owned(root: &Path, relative: &Path) -> Result<PathBuf> {
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(geometry::invalid("Invalid geometry artifact path"));
    }
    // Keep the caller's project-path spelling for the existing publication
    // transaction and its relative-path checks (notably Windows verbatim paths).
    let path = root.join(relative);
    let mut cur = root.canonicalize()?;
    for c in relative.components() {
        cur.push(c);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) => {
                #[cfg(windows)]
                let redirected = {
                    use std::os::windows::fs::MetadataExt;
                    meta.file_attributes() & 0x400 != 0 || meta.file_type().is_symlink()
                };
                #[cfg(not(windows))]
                let redirected = meta.file_type().is_symlink();
                if redirected {
                    return Err(geometry::invalid("Redirected geometry artifact"));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(path)
}

impl GeometryCheckpoint {
    /// A moved installation changes only the location, never the recipe or
    /// per-image receipt identity. A different pack is not interchangeable.
    pub(super) async fn relocate_manifest(
        &mut self,
        current: Option<&Path>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let (Some(current), Some(expected)) = (current, self.resource_sha256.as_deref()) else {
            return Ok(());
        };
        if self.resource_manifest.as_deref() == Some(current) {
            return Ok(());
        }
        match hash(current, cancel).await {
            Ok(actual) if actual == expected => {
                self.resource_manifest = Some(current.canonicalize()?)
            }
            Ok(_) => {}
            // Cache-only recovery must not depend on an installed model.
            // If inference is actually required, prepare() validates the
            // configured manifest again and preserves any real I/O error.
            Err(SplatError::Io(_)) => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }
    pub fn cli(&self) -> Option<GeometryConfig> {
        self.brush_sha256.as_ref().map(|_| self.effective)
    }
    pub fn active(&self) -> bool {
        self.effective.training_enabled() || self.effective.post_cull
    }
    pub async fn verify_same_retry_engine(
        &self,
        exe: &Path,
        cancel: &CancellationToken,
    ) -> Result<()> {
        if let Some(expected) = &self.brush_sha256 {
            if !hash(exe, cancel).await?.eq_ignore_ascii_case(expected) {
                return Err(geometry::invalid(
                    "Brush runtime changed between training attempts",
                ));
            }
        }
        Ok(())
    }
    /// Only the launch path calls this, after dataset/seed validation. Keep
    /// inference and recipe identities unchanged; never relabel existing output.
    pub async fn bind_engine_for_launch(
        &mut self,
        exe: &Path,
        process: &ProcessManager,
        logs: &Path,
    ) -> Result<bool> {
        let cancel = process.child_token();
        self.effective.validate().map_err(SplatError::Process)?;
        if (self.active() || self.rgb_fallback.is_some())
            && (self.brush_sha256.is_none()
                || self.resource_sha256.is_none()
                || self.resource_manifest.is_none())
        {
            return Err(geometry::invalid(
                "Saved active geometry recipe is missing its resource identity",
            ));
        }
        let actual = hash(exe, &cancel).await?;
        if let Some(expected) = &self.brush_sha256 {
            if actual.eq_ignore_ascii_case(expected) {
                return Ok(false);
            }
            if self.raw.is_some()
                || expected.len() != 64
                || !expected.bytes().all(|b| b.is_ascii_hexdigit())
                || !crate::engines::brush::pinned_sha256(&actual)
            {
                return Err(geometry::invalid("Saved geometry Brush identity changed"));
            }
            if self.active() || self.rgb_fallback.is_some() {
                // Prepared maps have been independently verified by the
                // continuation and launch paths. Their *old* resource digest
                // remains authoritative even when installation overwrote its
                // manifest. Incomplete maps must first complete the durable
                // bundle transaction; no output identity may be rebound.
                if !super::runner::moge_fallback::complete_release_cache(self)
                    || super::runner::moge_fallback::verified_upgrade_target(self, exe, &actual)
                        .await?
                        .is_none()
                {
                    return Err(geometry::invalid("Saved geometry Brush identity changed"));
                }
            } else if !self.plain_rgb() {
                return Err(geometry::invalid("Saved geometry Brush identity changed"));
            }
        } else if self.raw.is_some() {
            return Err(geometry::invalid("Cannot rebind an existing Brush output"));
        } else if !crate::engines::brush::pinned_sha256(&actual)
            && !local_manifest(exe)
                .and_then(|path| read_resource_manifest(&path).ok())
                .is_some_and(|r| r.brush_sha256 == actual)
        {
            // Unverified legacy CLI has no qualified geometry switches.
            return Ok(false);
        }
        if !geometry_cli_supported(exe, process, Some(logs.join("geometry-capabilities.log")))
            .await?
        {
            // Only a fresh RGB launch can use the legacy switch-free CLI.
            // A successful help query cannot invalidate any frozen identity.
            if self.can_use_rgb_cli() {
                return Ok(false);
            }
            return Err(unsupported_geometry_cli());
        }
        self.brush_sha256 = Some(actual);
        Ok(true)
    }

    fn can_use_rgb_cli(&self) -> bool {
        self.brush_sha256.is_none() && self.plain_rgb()
    }

    fn plain_rgb(&self) -> bool {
        !self.active()
            && self.resource_sha256.is_none()
            && self.resource_manifest.is_none()
            && self.prepared.is_none()
            && self.raw.is_none()
            && self.bundle_upgrade.is_none()
            && self.rgb_fallback.is_none()
            && self.device == inference::Device::Cpu
            && self.compute_backend.is_none()
            && self.expected_adapter.is_none()
    }
}

/// Explicit RGB-only work must not depend on model weights or the inference
/// runtime. Only a manifest-bound Brush is allowed to receive geometry flags;
/// the locked historical executable continues to receive its original CLI.
pub(super) fn rgb_checkpoint(
    requested: Option<GeometryConfig>,
    explicitly_disabled: bool,
) -> Box<GeometryCheckpoint> {
    Box::new(GeometryCheckpoint {
        effective: requested.unwrap_or_default().disabled(),
        alpha_channel_restricted: None,
        reason: explicitly_disabled.then(|| "user_disabled".into()),
        resource_manifest: None,
        resource_sha256: None,
        brush_sha256: None,
        device: inference::Device::Cpu,
        expected_adapter: None,
        compute_backend: None,
        prepared: None,
        raw: None,
        rgb_fallback: None,
        bundle_upgrade: None,
    })
}

/// A successful probe for a legacy recipe is not a general capability check.
/// Reuse it only within this run, never from a serialized adapter ordinal.
#[derive(Default)]
pub(super) struct RunProbe(OnceLock<(String, inference::PhysicalAdapter, u32)>);

impl RunProbe {
    pub(super) fn remember(
        &self,
        sha: &str,
        target: Option<inference::PhysicalAdapter>,
        result: &ProbeResult,
    ) {
        if let (Some(target), ProbeResult::Qualified(index)) = (target, result) {
            let _ = self.0.set((sha.to_owned(), target, *index));
        }
    }

    fn matches(&self, sha: &str, target: &inference::PhysicalAdapter, index: u32) -> bool {
        self.0.get().is_some_and(|(hash, device, slot)| {
            hash == sha && device == target && *slot == index && index < PROBE_ADAPTER_LIMIT
        })
    }
}

pub(super) async fn resolve(
    requested: Option<GeometryConfig>,
    engines: &crate::engines::EnginePaths,
    hardware: Option<&crate::engines::gpu_selection::ResolvedHardwarePlan>,
    process: &ProcessManager,
    logs: &Path,
    admission: Option<&capability::Route>,
    run_probe: &RunProbe,
) -> Result<(Option<Box<GeometryCheckpoint>>, Option<MogeFailure>)> {
    let brush = engines.brush.as_path();
    if requested.is_none() {
        return Ok((None, None));
    }
    let effective = requested
        .unwrap_or_else(|| GeometryConfig::default().disabled())
        .effective();
    effective.validate().map_err(SplatError::Process)?;
    let mut result = GeometryCheckpoint {
        effective,
        alpha_channel_restricted: None,
        reason: None,
        resource_manifest: None,
        resource_sha256: None,
        brush_sha256: None,
        device: inference::Device::Cpu,
        expected_adapter: None,
        compute_backend: None,
        prepared: None,
        raw: None,
        rgb_fallback: None,
        bundle_upgrade: None,
    };
    if !result.active() {
        return Ok((Some(Box::new(result)), None));
    }
    let Some(manifest) = local_manifest(brush) else {
        result.effective = effective.disabled();
        result.reason = Some("legacy_or_unverified_runtime".into());
        log(
            &logs.join("geometry.log"),
            "geometry disabled: legacy or unverified runtime",
        );
        return Ok((Some(Box::new(result)), None));
    };
    let manifest = manifest.canonicalize()?;
    let resources = read_resource_manifest(&manifest).map_err(inference_error)?;
    let actual = hash(brush, &process.child_token()).await?;
    if actual != resources.brush_sha256 {
        return Err(geometry::invalid(
            "Geometry runtime manifest does not match Brush",
        ));
    }
    if admission.is_none() {
        verify_geometry_cli(brush, process, Some(logs.join("geometry-capabilities.log"))).await?;
    }
    result.brush_sha256 = Some(actual);
    result.resource_sha256 = Some(hash(&manifest, &process.child_token()).await?);
    result.resource_manifest = Some(manifest.clone());
    if let Some(route) = admission {
        let current = result.resource_sha256.as_deref().unwrap_or_default();
        let changed = || geometry::invalid("Admitted geometry resource or device identity changed");
        let plan = hardware
            .filter(|plan| plan.selection == route.selection)
            .ok_or_else(changed)?;
        if current != route.resource_sha256 {
            if !super::runner::moge_fallback::verified_early_route(
                route,
                plan,
                brush,
                &resources.brush_sha256,
                current,
                &process.child_token(),
            )
            .await?
            {
                return Err(changed());
            }
            verify_geometry_cli(brush, process, Some(logs.join("geometry-capabilities.log")))
                .await?;
        }
        if !cfg!(windows) {
            validate_native_route(
                route.device,
                route.expected_adapter.as_deref(),
                &manifest,
                &resources,
                current,
            )?;
        }
        result.device = route.device;
        result.expected_adapter = route.expected_adapter.clone();
        result.reason = route.reason.clone();
        result.compute_backend = route.compute;
        if result.effective.needs_calibration() && route.compute.is_none() {
            return Ok((
                Some(Box::new(result)),
                Some(MogeFailure {
                    kind: MogeFailureKind::InferenceFailed,
                    detail: "Auxiliary computation was not admitted for these inputs".into(),
                }),
            ));
        }
        return Ok((Some(Box::new(result)), None));
    }
    // Only a newly admitted task may opt into a native GPU. An old recipe
    // without a route must keep the original CPU path even in a trial build.
    if !cfg!(windows) && (resources.bundled || resources.webgpu.is_some()) {
        if resources.bundled
            && resources
                .webgpu
                .as_ref()
                .is_some_and(|pack| !pack.auto_bind)
        {
            result.reason = Some("platform_gpu_not_validated".into());
        }
        return Ok((Some(Box::new(result)), None));
    }
    // CUDA ordinals come from the existing selected-device mapping, never a
    // guessed WGPU/DXGI order. DirectML is supported in the worker but only
    // admitted by a proven adapter binding (not available in the current plan).
    if let Some(pack) = resources.webgpu.as_ref() {
        if resources.bundled {
            if pack.auto_bind {
                if let Some(hardware) = hardware.filter(|h| {
                    h.selection_confidence
                        != crate::engines::gpu_selection::SelectionConfidence::Ordered
                }) {
                    let physical =
                        crate::engines::gpu_selection::selected_device(engines, hardware)
                            .await
                            .and_then(|d| d.physical);
                    let probe = qualify_bundled_adapter(
                        &manifest,
                        &resources,
                        &hardware.device_name,
                        physical.as_ref(),
                        None,
                        process,
                        logs,
                    )
                    .await?;
                    if let Some(hash) = result.resource_sha256.as_deref() {
                        run_probe.remember(hash, physical, &probe);
                    }
                    match probe {
                        ProbeResult::Qualified(index) => {
                            result.device = inference::Device::WebGpu { index };
                            result.expected_adapter = Some(hardware.device_name.clone());
                        }
                        ProbeResult::Cpu(reason) => result.reason = Some(reason),
                        ProbeResult::Isolated(failure) => {
                            return Ok((Some(Box::new(result)), Some(failure)))
                        }
                    }
                } else {
                    result.reason = Some("webgpu_adapter_unconfirmed".into());
                }
            } else {
                // This is a deliberately CPU-only platform policy, not a
                // failed or silently downgraded GPU execution.
                result.reason = Some("platform_gpu_not_validated".into());
            }
            return Ok((Some(Box::new(result)), None));
        }
        let binding = hardware
            .filter(|h| {
                h.selection_confidence
                    != crate::engines::gpu_selection::SelectionConfidence::Ordered
            })
            .and_then(|h| {
                let mut known = pack
                    .adapters
                    .iter()
                    .filter(|(_, name)| name.eq_ignore_ascii_case(&h.device_name));
                let first = known.next()?;
                known.next().is_none().then_some(*first.0)
            });
        if let Some(index) = binding {
            result.device = inference::Device::WebGpu { index };
        } else {
            result.reason = Some("webgpu_adapter_unconfirmed".into());
        }
    } else if resources.cuda {
        if let Some(index) = hardware
            .filter(|h| {
                h.selection.selection_confidence
                    != crate::engines::gpu_selection::SelectionConfidence::Ordered
            })
            .and_then(|h| h.colmap_gpu_index)
        {
            result.device = inference::Device::Cuda { index };
        }
    }
    Ok((Some(Box::new(result)), None))
}

fn validate_native_route(
    device: inference::Device,
    expected: Option<&str>,
    manifest: &Path,
    resources: &inference::Resources,
    sha: &str,
) -> Result<()> {
    let valid = match device {
        inference::Device::Cpu => expected.is_none(),
        inference::Device::WebGpu { index } => {
            index < PROBE_ADAPTER_LIMIT
                && expected.is_some_and(|n| {
                    !n.trim().is_empty() && n.len() <= 160 && !n.chars().any(char::is_control)
                })
                && NativePlatform::current().is_some_and(|p| native_provider(p, resources))
                && native_gpu_locked(manifest, resources, sha)
        }
        _ => !resources.bundled && expected.is_none(),
    };
    if !valid {
        return Err(geometry::invalid(
            "Saved native inference binding is unavailable",
        ));
    }
    Ok(())
}

/// An abnormal exit can occur before the child returned its own resource
/// checks. Re-establish the full locked pack before treating it as isolated.
pub(super) async fn verify_pack(
    manifest: &Path,
    expected: &str,
    cancel: &CancellationToken,
) -> Result<()> {
    if hash(manifest, cancel).await? != expected {
        return Err(geometry::invalid("Geometry resource manifest changed"));
    }
    let path = manifest.to_owned();
    let token = cancel.clone();
    blocking(move || {
        let resources = read_resource_manifest(&path).map_err(inference_error)?;
        let root = path
            .parent()
            .ok_or_else(|| geometry::invalid("Missing resource directory"))?;
        verify_pack_model(root, &resources)?;
        for asset in std::iter::once(&resources.worker)
            .chain(std::iter::once(&resources.runtime))
            .chain(&resources.runtime_libraries)
            .chain(resources.webgpu.iter().map(|p| &p.plugin))
        {
            geometry::cancelled(&token)?;
            resources
                .verify_asset(root, asset)
                .map_err(inference_error)?;
        }
        geometry::cancelled(&token)
    })
    .await
}

fn verify_pack_model(root: &Path, resources: &inference::Resources) -> Result<()> {
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() && !resources.bundled {
        return crate::testing::verify_geometry_model_fixture(root, resources);
    }
    resources
        .verify_model(root, inference::MOGE2_MODEL_ID)
        .map_err(inference_error)?;
    Ok(())
}

fn inference_environment(
    runtime: &Path,
    plugin: Option<PathBuf>,
    bundled: bool,
) -> Result<[(std::ffi::OsString, std::ffi::OsString); 1]> {
    let mut entries = vec![runtime
        .parent()
        .ok_or_else(|| geometry::invalid("Missing inference runtime directory"))?
        .to_owned()];
    entries.extend(plugin);
    let loader = if cfg!(target_os = "macos") {
        "DYLD_LIBRARY_PATH"
    } else if cfg!(target_os = "linux") {
        "LD_LIBRARY_PATH"
    } else {
        "PATH"
    };
    if !bundled {
        if let Some(paths) = std::env::var_os(loader) {
            entries.extend(std::env::split_paths(&paths));
        }
    } else if cfg!(windows) {
        // Do not resolve an installed provider's dependencies from arbitrary
        // user PATH entries. Only the packaged native libraries and system
        // directories are needed.
        if let Some(root) = std::env::var_os("SystemRoot") {
            let root = PathBuf::from(root);
            entries.push(root.join("System32"));
            entries.push(root);
        }
    }
    Ok([(loader.into(), std::env::join_paths(entries).map_err(wrap)?)])
}

// Dawn and CubeCL enumerate independently. A small isolated session can
// identify a secondary GPU without loading the full model on the wrong card.
// Each candidate owns a process, and only explicit incompatibility may move
// to another candidate or to CPU. No probing occurs during UI status polling.
pub(super) const PROBE_ADAPTER_LIMIT: u32 = 16;

pub(super) async fn qualify_bundled_adapter(
    manifest: &Path,
    resources: &inference::Resources,
    name: &str,
    physical: Option<&inference::PhysicalAdapter>,
    previous: Option<u32>,
    process: &ProcessManager,
    logs: &Path,
) -> Result<ProbeResult> {
    let (result, recheck) = probe_adapters(
        manifest, resources, None, name, physical, previous, process, logs,
    )
    .await?;
    if let Some(sha) = recheck {
        verify_pack(manifest, &sha, &process.child_token()).await?;
    }
    Ok(result)
}

// Admission has already verified the worker and runtime. Return the recheck
// obligation to the caller so it can release both native execution locks.
#[allow(clippy::too_many_arguments)]
async fn probe_adapters(
    manifest: &Path,
    resources: &inference::Resources,
    admitted: Option<&AdmissionIdentity>,
    name: &str,
    physical: Option<&inference::PhysicalAdapter>,
    previous: Option<u32>,
    process: &ProcessManager,
    logs: &Path,
) -> Result<(ProbeResult, Option<String>)> {
    let saved = previous.is_some();
    if previous.is_some_and(|index| index >= PROBE_ADAPTER_LIMIT) {
        return Err(geometry::invalid(
            "Saved WebGPU adapter index is out of range",
        ));
    }
    let native = NativePlatform::current();
    if physical.is_none()
        || (!cfg!(windows)
            && !native.is_some_and(|platform| {
                native_provider(platform, resources)
                    && physical
                        .is_some_and(|gpu| platform.matches_physical(gpu) && gpu.name == name)
            }))
    {
        return Ok((ProbeResult::Cpu("webgpu_adapter_unconfirmed".into()), None));
    }
    let preferred = physical.map(|gpu| gpu.preferred_index);
    let indices = previous
        .into_iter()
        .chain(preferred.filter(|hint| Some(*hint) != previous))
        .chain((0..PROBE_ADAPTER_LIMIT).filter(|n| {
            Some(*n) != preferred && Some(*n) != previous && (!saved || physical.is_some())
        }));
    if name.trim().is_empty() || name.len() > 160 || name.chars().any(char::is_control) {
        if saved {
            return Err(geometry::invalid("Invalid saved WebGPU adapter"));
        }
        return Ok((ProbeResult::Cpu("webgpu_adapter_unconfirmed".into()), None));
    }
    let d3d12 = cfg!(windows)
        && resources.bundled
        && resources
            .webgpu
            .as_ref()
            .is_some_and(|p| p.auto_bind && p.dawn_backend.as_deref() == Some("D3D12"));
    let root = manifest
        .parent()
        .ok_or_else(|| geometry::invalid("Missing resource root"))?;
    geometry::cancelled(&process.child_token())?;
    let (worker, runtime, resource_sha256) = if let Some(identity) = admitted {
        (
            root.join(&resources.worker.path),
            root.join(&resources.runtime.path),
            identity.sha.clone(),
        )
    } else {
        // A historical job has no live admission receipt. Keep the original
        // identity and executable checks after validating the saved target.
        let (copy, assets) = (manifest.to_owned(), resources.clone());
        blocking(move || {
            let root = copy
                .parent()
                .ok_or_else(|| geometry::invalid("Missing resource root"))?;
            Ok((
                assets
                    .verify_asset(root, &assets.worker)
                    .map_err(inference_error)?,
                assets
                    .verify_asset(root, &assets.runtime)
                    .map_err(inference_error)?,
                inference::sha256(&copy).map_err(inference_error)?,
            ))
        })
        .await?
    };
    let provider = resources
        .webgpu
        .as_ref()
        .ok_or_else(|| geometry::invalid("Missing WebGPU provider"))?;
    let plugin = root
        .join(&provider.plugin.path)
        .parent()
        .map(Path::to_owned);
    let environment = inference_environment(&runtime, plugin, true)?;
    // The admission snapshot was verified outside the native execution locks.
    if native.is_some()
        && !admitted.map_or_else(
            || native_gpu_locked(manifest, resources, &resource_sha256),
            |identity| identity.gpu_locked,
        )
    {
        return Err(geometry::invalid("Unverified native WebGPU resources"));
    }
    let bounded_probe = d3d12 || native.is_some();
    let cancel = process.child_token();
    let probe_root = logs.join("geometry-adapter-probe");
    tokio::fs::create_dir_all(&probe_root).await?;
    let probe_root = probe_root.canonicalize()?;
    let mut bound = PROBE_ADAPTER_LIMIT;
    let mut unobserved_crashes = 0;
    let mut failure = None;
    let mut recheck = false;
    for index in indices {
        geometry::cancelled(&cancel)?;
        if index >= bound {
            continue;
        }
        let started = Instant::now();
        let request = inference::Request {
            version: inference::PROTOCOL_VERSION,
            job_id: uuid::Uuid::new_v4().to_string(),
            resource_manifest: manifest.to_owned(),
            resource_sha256: resource_sha256.to_owned(),
            model_id: inference::MOGE2_MODEL_ID.into(),
            device: inference::Device::WebGpu { index },
            expected_adapter: Some(name.into()),
            webgpu_binding: physical.map(|p| p.binding(index)),
            input_root: probe_root.clone(),
            output_root: probe_root.join("sessions"),
            model: inference::ModelRequest::Moge2 {
                images: Vec::new(),
                normals: true,
            },
        };
        let job = probe_root.join(format!("{}.json", request.job_id));
        crate::project::manager::atomic_write_json(&job, &request).await?;
        let progress = preflight::Progress::new("adapter_probe");
        let mut facts = Evidence::for_probe(bounded_probe);
        facts.progress = Some(progress.clone());
        let evidence = Arc::new(Mutex::new(facts));
        let child = process.short_probe().with_output_capture_limit(64 * 1024);
        let run = child.run_with_environment(
            ProcessSpec {
                executable: worker.clone(),
                args: vec!["--probe-webgpu".into(), job.into_os_string()],
                working_directory: worker.parent().map(Path::to_owned),
                log_path: Some(logs.join("geometry-adapter-probe.log")),
                observer: Some(Evidence::observer(&evidence, &request, true, None)),
            },
            &environment,
        );
        let output = match progress.run(&child, run).await {
            Ok(result) => result,
            Err(preflight::Stop::Cancelled) => return Err(SplatError::Cancelled),
            Err(preflight::Stop::Stalled) => {
                geometry::cancelled(&cancel)?;
                if evidence
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .operational_error()
                {
                    return Err(geometry::invalid(
                        "WebGPU probe reported a resource or I/O failure",
                    ));
                }
                tracing::warn!(index, "WebGPU candidate timed out");
                // A stalled driver is not a negative ordinal lookup. Do not
                // consume another full inactivity interval on every slot.
                return Ok((
                    ProbeResult::Cpu("webgpu_probe_timeout".into()),
                    Some(resource_sha256),
                ));
            }
        };
        geometry::cancelled(&cancel)?;
        let output = output?;
        let count = evidence.lock().unwrap_or_else(|e| e.into_inner()).count;
        if let Some(n) = count {
            bound = bound.min(n);
        }
        if count.is_none() && output.termination.abnormal() {
            unobserved_crashes += 1;
        }
        tracing::debug!(
            index,
            ?count,
            elapsed_ms = started.elapsed().as_millis() as u64,
            success = output.success,
            "WebGPU candidate finished"
        );
        if output.success {
            if evidence
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .operational_error()
            {
                return Err(geometry::invalid(
                    "WebGPU probe reported a resource or I/O failure",
                ));
            }
            if evidence
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .qualified(name)
            {
                tracing::info!(adapter = name, index, "Confirmed WebGPU adapter");
                crate::auxiliary_log::record("adapter_probe", "verified", started.elapsed());
                return Ok((
                    ProbeResult::Qualified(index),
                    recheck.then_some(resource_sha256),
                ));
            }
            if bounded_probe {
                failure = Some(ProbeResult::Cpu("webgpu_adapter_unconfirmed".into()));
                recheck = true;
                continue;
            }
            return Err(geometry::invalid(
                "WebGPU adapter probe did not confirm its device",
            ));
        }
        crate::auxiliary_log::record("adapter_probe", "failed", started.elapsed());
        let decision = evidence
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .probe_failure(&output, request.device, d3d12)?;
        if let Some(decision) = decision {
            log(
                &logs.join("geometry.log"),
                format!(
                    "WebGPU probe job={} index={} failed ({}): {}",
                    request.job_id,
                    index,
                    output.termination,
                    output.failure_detail()
                ),
            );
            recheck |= bounded_probe || matches!(&decision, ProbeResult::Isolated(_));
            failure = Some(decision);
            if !bounded_probe
                || unobserved_crashes >= 3
                || (d3d12
                    && index == 0
                    && count.is_none()
                    && matches!(&failure,Some(ProbeResult::Cpu(reason)) if reason=="webgpu_adapter_unavailable"))
            {
                break;
            }
        }
    }
    if let Some(decision) = failure {
        return Ok((decision, recheck.then_some(resource_sha256)));
    }
    if saved && !cfg!(windows) {
        return Err(geometry::invalid(
            "Saved WebGPU adapter no longer matches its physical index",
        ));
    }
    Ok((
        ProbeResult::Cpu("webgpu_adapter_unconfirmed".into()),
        recheck.then_some(resource_sha256),
    ))
}

impl PreparedGeometry {
    fn verify(
        &self,
        root: &Path,
        effective: GeometryConfig,
        cancel: &CancellationToken,
        strict_raster: bool,
    ) -> Result<PathBuf> {
        if self.version != geometry::ALGORITHM_VERSION
            || self.files.is_empty()
            || (self.view_policy.is_some()
                && effective.free_space
                && !self
                    .candidate_identity
                    .as_ref()
                    .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit())))
        {
            return Err(geometry::invalid("Unsupported geometry cache"));
        }
        for (relative, sha) in &self.files {
            geometry::cancelled(cancel)?;
            let path = owned(root, relative)?;
            if crate::video::panorama::fingerprint_cancellable(&path, cancel)? != *sha {
                return Err(geometry::invalid("Geometry cache content changed"));
            }
        }
        let dataset = owned(root, &self.dataset_relative)?;
        let model = crate::reconstruction::direct_input::read_model(&dataset.join("sparse/0"))?;
        let views = geometry::views(&model)?;
        let mut expected = std::collections::BTreeSet::new();
        if let Some(masks) = super::training_masks::verified_manifest(&dataset, cancel)? {
            expected.insert(self.dataset_relative.join("inputs-dataset.json"));
            for path in masks.sidecars(&dataset) {
                expected.insert(rel(root, &path)?);
            }
        }
        for view in &views {
            geometry::cancelled(cancel)?;
            expected.insert(self.dataset_relative.join("images").join(&view.name));
            for (required, folder) in [
                (effective.needs_depth(), "depths"),
                (effective.orientation, "normals"),
                (effective.free_space, "free-space"),
            ] {
                if required {
                    expected.insert(self.dataset_relative.join(folder).join(view.depth_name()));
                }
            }
            if strict_raster && effective.free_space {
                let dimensions = crate::pipeline::splat_budget::training_raster_dimensions(
                    &dataset.join("images").join(&view.name),
                    (view.camera.width, view.camera.height),
                    self.max_resolution,
                    cancel,
                )?;
                let actual =
                    image::image_dimensions(dataset.join("free-space").join(view.depth_name()))
                        .map_err(|error| match error {
                            image::ImageError::IoError(error) => SplatError::Io(error),
                            other => wrap(other),
                        })?;
                // Free-space is a stride-four grid, not a full-size depth map.
                if actual != (dimensions.0.div_ceil(4), dimensions.1.div_ceil(4)) {
                    return Err(geometry::invalid(
                        "Free-space raster does not match Brush resolution",
                    ));
                }
            }
        }
        if effective.needs_calibration() {
            expected.insert(self.dataset_relative.join("depth-calibration.json"));
        }
        for name in ["cameras.bin", "images.bin", "points3D.bin"] {
            expected.insert(self.dataset_relative.join("sparse/0").join(name));
        }
        if self
            .files
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
            != expected
        {
            return Err(geometry::invalid("Geometry cache dependency set mismatch"));
        }
        Ok(dataset.canonicalize()?)
    }

    pub async fn verify_async(
        &self,
        root: &Path,
        effective: GeometryConfig,
        cancel: &CancellationToken,
        strict_raster: bool,
    ) -> Result<PathBuf> {
        let (prepared, root, cancel) = (self.clone(), root.to_owned(), cancel.clone());
        blocking(move || prepared.verify(&root, effective, &cancel, strict_raster)).await
    }
}

// Only an owned, uncommitted per-image inference entry may be regenerated.
// Keep malformed/partial entries for diagnosis instead of removing files.
async fn check_cached_map(
    root: &Path,
    request: &std::sync::Arc<inference::Request>,
    image: &inference::ImageInput,
    normals: bool,
) -> Result<bool> {
    let (root, request, image) = (root.to_owned(), request.clone(), image.clone());
    blocking(move || {
        let dir = inference::receipt_dir(&request, &image, normals).map_err(inference_error)?;
        owned(&root, &rel(&root, &dir)?)?;
        for name in ["receipt.json", "depth.png", "normal.png"] {
            owned(&root, &rel(&root, &dir.join(name))?)?;
        }
        let invalid = match inference::read_receipt(&request, &image, normals) {
            Ok(Some(_)) => return Ok(true),
            Ok(None) => true,
            Err(e) => match e.downcast_ref::<std::io::Error>() {
                Some(io)
                    if matches!(
                        io.kind(),
                        std::io::ErrorKind::InvalidData
                            | std::io::ErrorKind::NotFound
                            | std::io::ErrorKind::UnexpectedEof
                    ) =>
                {
                    true
                }
                Some(_) => return Err(inference_error(e)),
                None if e.downcast_ref::<serde_json::Error>().is_some() => true,
                None => return Err(inference_error(e)),
            },
        };
        if invalid && dir.try_exists()? {
            let archive = dir.with_extension(format!("invalid-{}", uuid::Uuid::new_v4()));
            std::fs::rename(&dir, archive)?;
        }
        Ok(false)
    })
    .await
}

// A child may stop before checking its inputs. Re-establish the frozen
// identities before allowing isolation of the optional Metal operation.
async fn verify_metal_failure(
    compute: &super::geometry_compute::Context,
    request: &Arc<inference::Request>,
    cancel: &CancellationToken,
) -> Result<()> {
    compute
        .recheck_metal(&request.resource_manifest, &request.resource_sha256, cancel)
        .await?;
    let request = request.clone();
    let token = cancel.clone();
    blocking(move || {
        let root = request.input_root.canonicalize()?;
        let inference::ModelRequest::Moge2 { images, .. } = &request.model;
        for image in images {
            geometry::cancelled(&token)?;
            let path = root
                .join(inference::relative_name(&image.name).map_err(inference_error)?)
                .canonicalize()?;
            if !path.starts_with(&root)
                || crate::video::panorama::fingerprint_cancellable(&path, &token)? != image.sha256
            {
                return Err(geometry::invalid("Metal inference source changed"));
            }
        }
        geometry::cancelled(&token)
    })
    .await?;
    if let Some(selected) = &compute.selected {
        capability::invalidate(&selected.selection());
    }
    Ok(())
}

async fn install_map(source: &Path, target: &Path) -> Result<()> {
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let temp = target.with_extension(format!("partial-{}", uuid::Uuid::new_v4()));
    tokio::fs::copy(source, &temp).await?;
    tokio::fs::OpenOptions::new()
        .write(true)
        .open(&temp)
        .await?
        .sync_all()
        .await?;
    tokio::fs::rename(&temp, target).await?;
    Ok(())
}

/// Frozen at collection creation. Never reinterpret a previously prepared
/// depth map, even if a resume has to regenerate the disposable dataset.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CalibrationPolicy {
    Original,
    MaskAware,
    PairedPanorama,
}

impl CalibrationPolicy {
    pub(super) fn for_inputs(
        inputs: Option<&super::inputs::InputCheckpoint>,
        effective: GeometryConfig,
    ) -> Self {
        match inputs {
            Some(c) if c.mask_aware_geometry && effective.needs_calibration() => {
                if c.insv_rig.is_some() {
                    Self::PairedPanorama
                } else {
                    Self::MaskAware
                }
            }
            _ => Self::Original,
        }
    }

    pub(super) fn identity(self, base: String) -> String {
        use sha2::{Digest, Sha256};
        let tag = match self {
            Self::Original => return base,
            Self::MaskAware => "masked-depth-v2",
            Self::PairedPanorama => "paired-depth-v2",
        };
        format!("{:x}", Sha256::digest(format!("{tag}:{base}")))
    }
}

/// Only this function invokes the shared inference process. All callbacks are
/// technical records; the ordinary UI's phase and progress contract is intact.
#[allow(clippy::too_many_arguments)]
pub(super) async fn prepare(
    checkpoint: &GeometryCheckpoint,
    root: &Path,
    dataset: &Path,
    base_identity: String,
    erp: Option<geometry::erp::Source>,
    policy: CalibrationPolicy,
    max_resolution: u32,
    logs: &Path,
    process: &ProcessManager,
    events: Option<&EventSink>,
    strict_raster: bool,
    compute: &super::geometry_compute::Context,
    run_probe: &RunProbe,
) -> Result<Preparation> {
    let cancel = process.child_token();
    geometry::cancelled(&cancel)?;
    let mut checking = begin_preparation_activity(events, &cancel, "正在检查可复用结果", None);
    let base_identity = if let Some(source) = erp.clone() {
        let derived = dataset.join("sparse/0");
        let token = cancel.clone();
        blocking(move || source.identity(&base_identity, &derived, &token)).await?
    } else {
        base_identity
    };
    let base_identity = policy.identity(base_identity);
    if let Some(saved) = &checkpoint.prepared {
        if saved.view_policy == compute.policy
            && saved.base_identity == base_identity
            && saved.max_resolution == max_resolution
            && saved.dataset_relative == rel(root, dataset)?
        {
            match saved
                .verify_async(root, checkpoint.effective, &cancel, strict_raster)
                .await
            {
                Ok(_) => {
                    if checkpoint.effective.needs_depth() {
                        process.observe_fact(Fact::Reused(Work::Inference));
                    }
                    if checkpoint.effective.free_space {
                        process.observe_fact(Fact::Reused(Work::FreeSpace));
                    }
                    if let Some(activity) = &checking {
                        activity.log("复用已完成的几何训练数据".into());
                    }
                    return Ok(Preparation::Ready(saved.clone()));
                }
                Err(SplatError::Cancelled) => return Err(SplatError::Cancelled),
                Err(SplatError::Io(e)) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(e.into())
                }
                Err(_) => {}
            }
        }
        if let (Some(current), Some(expected)) =
            (&compute.resource_manifest, &checkpoint.resource_sha256)
        {
            if current.try_exists()? && hash(current, &cancel).await? != *expected {
                return Err(geometry::invalid(
                    "Complete geometry cache of the previous bundle is invalid",
                ));
            }
        }
        if checkpoint.raw.is_some() {
            return Err(geometry::invalid(
                "Geometry data of trained candidate changed",
            ));
        }
    }
    let mut candidate_identity = None;
    let model_path = dataset.join("sparse/0");
    let (model, views) = blocking(move || {
        let model = crate::reconstruction::direct_input::read_model(&model_path)?;
        let views = geometry::views(&model)?;
        Ok((model, views))
    })
    .await?;
    let effective = checkpoint.effective;
    let mut files = BTreeMap::new();
    let mut rig_frames = BTreeMap::new();
    let mut validity_root = None;
    let mask_dataset = dataset.to_owned();
    let mask_cancel = cancel.clone();
    if let Some(masks) =
        blocking(move || super::training_masks::verified_manifest(&mask_dataset, &mask_cancel))
            .await?
    {
        if policy == CalibrationPolicy::PairedPanorama {
            // All crops from both optical centres of one timestamp share a
            // parent. Never count a second crop as independent evidence.
            let mut frames = BTreeMap::new();
            for view in &views {
                let parent = masks
                    .views
                    .get(&view.name)
                    .ok_or_else(|| geometry::invalid("Missing paired frame identity"))?;
                let next = u32::try_from(frames.len()).map_err(wrap)?;
                rig_frames.insert(view.name.clone(), *frames.entry(parent).or_insert(next));
            }
        }
        for path in
            std::iter::once(dataset.join("inputs-dataset.json")).chain(masks.sidecars(dataset))
        {
            files.insert(rel(root, &path)?, hash(&path, &cancel).await?);
        }
    }
    if policy == CalibrationPolicy::PairedPanorama && rig_frames.is_empty() {
        return Err(geometry::invalid("Missing paired panorama training views"));
    }
    let started = std::time::Instant::now();
    let saved_manifest = checkpoint
        .resource_manifest
        .as_ref()
        .ok_or_else(|| geometry::invalid("Missing geometry runtime manifest"))?;
    // Release builds do not execute a worker referenced by an arbitrary
    // project JSON. A valid already-prepared dataset took the early return
    // above. Incomplete inference must use the installed, identical pack.
    let manifest = if cfg!(debug_assertions) {
        saved_manifest.clone()
    } else {
        compute
            .resource_manifest
            .clone()
            .ok_or_else(|| unavailable("The saved geometry resources are not installed"))?
    }
    .canonicalize()?;
    if hash(&manifest, &cancel).await? != checkpoint.resource_sha256.clone().unwrap_or_default() {
        return Err(geometry::invalid("Geometry resource manifest has changed"));
    }
    if effective.needs_depth() {
        let manifest_copy = manifest.clone();
        let requested_device = checkpoint.device;
        let saved_adapter = checkpoint.expected_adapter.clone();
        let (worker, runtime, plugin_dir, adapter_name, bundled) = blocking(move || {
            let resources = read_resource_manifest(&manifest_copy).map_err(inference_error)?;
            let resource_root = manifest_copy
                .parent()
                .ok_or_else(|| geometry::invalid("Missing resource root"))?;
            let worker = resources
                .verify_asset(resource_root, &resources.worker)
                .map_err(inference_error)?;
            let runtime = resources
                .verify_asset(resource_root, &resources.runtime)
                .map_err(inference_error)?;
            // Model and provider assets are verified again by the isolated worker
            // before ORT loads them; the host does not need to hash them twice.
            let plugin_dir = resources
                .webgpu
                .as_ref()
                .map(|p| resource_root.join(&p.plugin.path))
                .and_then(|p| p.parent().map(Path::to_owned));
            let adapter_name = match requested_device {
                inference::Device::WebGpu { index } => {
                    if resources.bundled {
                        saved_adapter
                    } else {
                        resources
                            .webgpu
                            .as_ref()
                            .and_then(|p| p.adapters.get(&index))
                            .cloned()
                    }
                }
                _ => None,
            };
            Ok((worker, runtime, plugin_dir, adapter_name, resources.bundled))
        })
        .await?;
        let mask_dataset = dataset.to_owned();
        let mask_views = views.clone();
        let mask_cancel = cancel.clone();
        let inference_inputs = blocking(move || {
            super::training_masks::moge_inputs(
                &mask_dataset,
                &mask_views,
                max_resolution,
                true,
                &mask_cancel,
            )
        })
        .await?;
        if !inference_inputs.masked.is_empty() {
            validity_root = Some(inference_inputs.root.clone());
        }
        let images = inference_inputs.images;
        for view in &views {
            let path = crate::reconstruction::direct_input::image_path(
                &dataset.join("images"),
                &view.name,
            )?;
            let sha = hash(&path, &cancel).await?;
            files.insert(
                rel(root, &dataset.join("images").join(&view.name))?,
                sha.clone(),
            );
        }
        let cache = owned(root, Path::new("work/geometry-inference"))?;
        tokio::fs::create_dir_all(&cache).await?;
        let mut request = std::sync::Arc::new(inference::Request {
            version: inference::PROTOCOL_VERSION,
            job_id: uuid::Uuid::new_v4().to_string(),
            resource_manifest: manifest.clone(),
            resource_sha256: checkpoint.resource_sha256.clone().unwrap_or_default(),
            model_id: inference::MOGE2_MODEL_ID.into(),
            device: checkpoint.device,
            expected_adapter: checkpoint.expected_adapter.clone(),
            webgpu_binding: None,
            input_root: inference_inputs.root,
            output_root: cache.join("maps"),
            model: inference::ModelRequest::Moge2 {
                images: images.clone(),
                normals: effective.orientation,
            },
        });
        let mut first_missing = None;
        for (i, image) in images.iter().enumerate() {
            geometry::cancelled(&cancel)?;
            if !check_cached_map(root, &request, image, effective.orientation).await? {
                first_missing.get_or_insert(i as u64 + 1);
            }
        }
        let needs_run = first_missing.is_some();
        let inference_activity = if needs_run {
            drop(checking.take());
            begin_preparation_activity(
                events,
                &cancel,
                inference_label(effective.orientation, checkpoint.device),
                Some(images.len() as u64),
            )
        } else {
            None
        };
        if needs_run {
            let metal = NativePlatform::current() == Some(NativePlatform::Apple)
                && bundled
                && matches!(request.device, inference::Device::WebGpu { .. });
            if !cfg!(windows) {
                let resources = read_resource_manifest(&manifest).map_err(inference_error)?;
                validate_native_route(
                    request.device,
                    request.expected_adapter.as_deref(),
                    &manifest,
                    &resources,
                    &request.resource_sha256,
                )?;
            }
            if bundled {
                if let inference::Device::WebGpu { index } = request.device {
                    let selected = compute
                        .selected
                        .as_ref()
                        .ok_or_else(|| geometry::invalid("Missing verified training device"))?;
                    let name = request
                        .expected_adapter
                        .as_deref()
                        .filter(|name| *name == selected.name)
                        .ok_or_else(|| geometry::invalid("Saved WebGPU identity changed"))?;
                    if metal && NativePlatform::Apple.missing_registry(selected) {
                        verify_metal_failure(compute, &request, &cancel).await?;
                        return Ok(Preparation::CpuRequired {
                            reason: inference::GpuCompatibility::AdapterUnconfirmed,
                            detail: "Metal device observation unavailable".into(),
                        });
                    }
                    let target = if cfg!(windows) {
                        selected.physical.as_ref()
                    } else {
                        NativePlatform::current()
                            .and_then(|p| p.target(selected))
                            .map(|(gpu, _)| gpu)
                    }
                    .ok_or_else(|| geometry::invalid("Missing physical WebGPU binding"))?;
                    let actual = if run_probe.matches(&request.resource_sha256, target, index) {
                        index
                    } else if let Some(slot) =
                        capability::qualified_index(selected, &request.resource_sha256)
                    {
                        slot
                    } else {
                        let resources =
                            read_resource_manifest(&manifest).map_err(inference_error)?;
                        match qualify_bundled_adapter(
                            &manifest,
                            &resources,
                            name,
                            Some(target),
                            Some(index),
                            process,
                            logs,
                        )
                        .await?
                        {
                            ProbeResult::Qualified(slot) => slot,
                            ProbeResult::Cpu(detail) => {
                                if metal {
                                    verify_metal_failure(compute, &request, &cancel).await?;
                                }
                                return Ok(Preparation::CpuRequired {
                                    reason: inference::GpuCompatibility::AdapterUnconfirmed,
                                    detail,
                                });
                            }
                            ProbeResult::Isolated(failure) => {
                                if metal {
                                    verify_metal_failure(compute, &request, &cancel).await?;
                                }
                                return Ok(Preparation::Isolated(failure));
                            }
                        }
                    };
                    // This is intentionally absent from image_identity. A change
                    // in Dawn enumeration must not invalidate verified maps.
                    Arc::make_mut(&mut request).webgpu_binding = Some(target.binding(actual));
                }
            }
            if matches!(request.device, inference::Device::Cpu)
                && checkpoint
                    .reason
                    .as_deref()
                    .is_some_and(|s| s.starts_with("webgpu_"))
            {
                if let Some(reason) = checkpoint
                    .reason
                    .as_deref()
                    .and_then(FallbackReason::from_code)
                {
                    process.observe_fact(Fact::Fallback(Work::Inference, reason));
                }
                if let Some(activity) = &inference_activity {
                    activity.log(
                        match checkpoint.reason.as_deref() {
                            Some("webgpu_adapter_unconfirmed") => {
                                "MoGe-2：无法确认所选显卡，改用 CPU 推理"
                            }
                            Some("webgpu_adapter_unavailable") => {
                                "MoGe-2：所选显卡不可用，改用 CPU 推理"
                            }
                            Some("webgpu_no_gpu_compute") => {
                                "MoGe-2：未检测到 GPU 计算，改用 CPU 推理"
                            }
                            _ => {
                                "MoGe-2：WebGPU 探测或推理未能完成，改用 CPU 推理，可能需要更长时间"
                            }
                        }
                        .into(),
                    );
                }
                log(
                    &logs.join("geometry.log"),
                    format!(
                        "MoGe-2: CPU · {}",
                        checkpoint.reason.as_deref().unwrap_or_default()
                    ),
                );
            }
            let job = cache.join(format!("request-{}.json", request.job_id));
            crate::project::manager::atomic_write_json(&job, request.as_ref()).await?;
            let environment = inference_environment(&runtime, plugin_dir, bundled)?;
            let timer = WorkTimer::new(process, Work::Inference);
            let evidence = Arc::new(Mutex::new(Evidence::default()));
            let output = preflight::run_worker(
                process,
                ProcessSpec {
                    executable: worker,
                    args: vec!["--request".into(), job.into_os_string()],
                    working_directory: if bundled {
                        runtime.parent().map(Path::to_owned)
                    } else {
                        Some(cache)
                    },
                    log_path: Some(logs.join("geometry-inference.log")),
                    observer: Some(Evidence::observer(
                        &evidence,
                        &request,
                        false,
                        Some(timer.observer(inference_observer(
                            request.job_id.clone(),
                            images.len() as u64,
                            inference_activity.clone(),
                            adapter_name,
                            if matches!(request.device, inference::Device::Cpu) {
                                first_missing
                            } else {
                                None
                            },
                            process.clone(),
                        ))),
                    )),
                },
                &environment,
                metal.then(|| preflight::MetalWork::Inference(request.clone())),
            )
            .await;
            drop(timer);
            geometry::cancelled(&cancel)?;
            let output = output?;
            if metal {
                evidence
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .check_metal_execution()?;
            }
            let Some(output) = output else {
                verify_metal_failure(compute, &request, &cancel).await?;
                return Ok(Preparation::Isolated(MogeFailure {
                    kind: MogeFailureKind::InferenceFailed,
                    detail: "Metal inference worker stalled".into(),
                }));
            };
            if !output.success {
                let decision = evidence
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .inference_failure(&output, native_failure::execution_device(&request))?;
                if metal {
                    verify_metal_failure(compute, &request, &cancel).await?;
                } else {
                    verify_pack(&manifest, &request.resource_sha256, &cancel).await?;
                }
                if let Preparation::CpuRequired { reason, .. } = &decision {
                    if let Some(reason) = FallbackReason::from_code(&reason.to_string()) {
                        process.observe_fact(Fact::Fallback(Work::Inference, reason));
                    }
                }
                return Ok(decision);
            }
            if request.webgpu_binding.is_some()
                && !evidence
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .model_verified()
            {
                if metal {
                    verify_metal_failure(compute, &request, &cancel).await?;
                } else {
                    verify_pack(&manifest, &request.resource_sha256, &cancel).await?;
                }
                if evidence
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .operational_error()
                {
                    return Err(geometry::invalid(
                        "WebGPU model reported a resource or I/O failure",
                    ));
                }
                return Ok(Preparation::CpuRequired {
                    reason: inference::GpuCompatibility::AdapterUnconfirmed,
                    detail: "Missing WebGPU model dispatch evidence".into(),
                });
            }
        } else {
            process.observe_fact(Fact::Reused(Work::Inference));
        }
        for image in &images {
            geometry::cancelled(&cancel)?;
            let (request_copy, image_copy) = (request.clone(), image.clone());
            let receipt = blocking(move || {
                inference::read_receipt(&request_copy, &image_copy, effective.orientation)
                    .map_err(inference_error)
            })
            .await
            .map_err(|e| e.in_geometry_operation(crate::error::GEOMETRY_INFERENCE_FAILURE))?
            .ok_or_else(|| {
                geometry::invalid("Incomplete inference output")
                    .in_geometry_operation(crate::error::GEOMETRY_INFERENCE_FAILURE)
            })?;
            let dir =
                inference::receipt_dir(&request, image, effective.orientation).map_err(wrap)?;
            let name = Path::new(&image.name).with_extension("png");
            let depth = dataset.join("depths").join(&name);
            owned(root, &rel(root, &depth)?)?;
            install_map(&dir.join("depth.png"), &depth).await?;
            let path = depth.clone();
            if blocking(move || Ok(geometry::read_depth(&path)?.dimensions()))
                .await
                .map_err(|e| e.in_geometry_operation(crate::error::GEOMETRY_INFERENCE_FAILURE))?
                != (receipt.depth.width, receipt.depth.height)
            {
                return Err(geometry::invalid("Depth dimensions mismatch")
                    .in_geometry_operation(crate::error::GEOMETRY_INFERENCE_FAILURE));
            }
            let masked = inference_inputs.masked.contains(&image.name);
            let mut installed_normal = None;
            if let Some(normal) = receipt.normal {
                let dest = dataset.join("normals").join(&name);
                owned(root, &rel(root, &dest)?)?;
                install_map(&dir.join("normal.png"), &dest).await?;
                let path = dest.clone();
                blocking(
                    move || match image::open(&path).map_err(geometry::image_error)? {
                        image::DynamicImage::ImageRgb8(map)
                            if map.dimensions() == (receipt.depth.width, receipt.depth.height) =>
                        {
                            Ok(())
                        }
                        _ => Err(geometry::invalid("Normal map format mismatch")),
                    },
                )
                .await
                .map_err(|e| e.in_geometry_operation(crate::error::GEOMETRY_INFERENCE_FAILURE))?;
                files.insert(rel(root, &dest)?, normal.sha256);
                installed_normal = Some(dest);
            }
            if masked {
                let input = crate::reconstruction::direct_input::image_path(
                    &request.input_root,
                    &image.name,
                )?;
                let output = depth.clone();
                let normal = installed_normal.clone();
                let token = cancel.clone();
                let protect_edges = policy != CalibrationPolicy::Original;
                blocking(move || {
                    super::training_masks::invalidate_moge_maps(
                        &input,
                        &output,
                        normal.as_deref(),
                        protect_edges,
                        &token,
                    )
                })
                .await?;
                if let Some(normal) = installed_normal {
                    files.insert(rel(root, &normal)?, hash(&normal, &cancel).await?);
                }
                files.insert(rel(root, &depth)?, hash(&depth, &cancel).await?);
            } else {
                files.insert(rel(root, &depth)?, receipt.depth.sha256);
            }
        }
        log(
            &logs.join("geometry.log"),
            format!(
                "moge2 complete views={} elapsed_ms={}",
                images.len(),
                started.elapsed().as_millis()
            ),
        );
        let label = if effective.orientation {
            "深度图与法线图"
        } else {
            "深度图"
        };
        let total = images.len();
        if let Some(activity) = inference_activity {
            // The receipt and installed maps have all been verified. A child
            // progress line alone never establishes successful preparation.
            activity.update(total as u64, total as u64);
            activity.finish();
            activity.log(format!("{label}生成完成：{total}/{total}"));
        } else if let Some(activity) = &checking {
            activity.log(format!("复用已生成的{label}：{total}/{total}"));
        }
    } else {
        for view in &views {
            let path = dataset.join("images").join(&view.name);
            files.insert(rel(root, &path)?, hash(&path, &cancel).await?);
        }
    }
    drop(checking);
    if effective.needs_calibration() {
        let start = std::time::Instant::now();
        let dataset_copy = dataset.to_owned();
        let token = cancel.clone();
        let log_path = logs.join("geometry.log");
        let calibration_activity =
            begin_preparation_activity(events, &cancel, "正在校准深度尺度", None);
        let free_space = effective.free_space;
        let (calibration, raster_views) = blocking(move || {
            let anchors = erp.map(|s| s.load(&model, &token)).transpose()?;
            let cal = if policy != CalibrationPolicy::Original
                && (anchors.is_some() || !rig_frames.is_empty())
            {
                geometry::calibrate_panorama(
                    &model, &views, &dataset_copy, anchors.as_ref(), &rig_frames,
                    validity_root.as_deref(), &token,
                )
            } else {
                geometry::calibrate(&model, &views, &dataset_copy, anchors.as_ref(), &token)
            }.map_err(|e| e.in_geometry_operation(crate::error::GEOMETRY_COMPUTE_FAILURE))?;
            if anchors.is_some() {
                let faces:Vec<_> = cal.values().filter(|c|c.erp_parent.is_some()).collect();
                let parents=faces.iter().filter(|c|c.confidence>=0.4).filter_map(|c|c.erp_parent).collect::<std::collections::BTreeSet<_>>();
                log(&log_path,format!("ERP observed-track calibration: faces={} reliable_faces={} reliable_source_positions={}",faces.len(),faces.iter().filter(|c|c.confidence>=0.4).count(),parents.len()));
            }
            log(
                &log_path,
                format!(
                    "calibration complete views={} reliable={} elapsed_ms={}",
                    cal.len(),
                    cal.values().filter(|c| c.confidence >= 0.4).count(),
                    start.elapsed().as_millis()
                ),
            );
            drop(calibration_activity);
            let mut raster_views = views;
            if free_space {
                for view in &mut raster_views {
                    let camera = &mut view.camera;
                    let (w, h) = crate::pipeline::splat_budget::training_raster_dimensions(
                        &dataset_copy.join("images").join(&view.name),
                        (camera.width, camera.height),
                        max_resolution,
                        &token,
                    )?;
                    let sx = w as f64 / camera.width as f64;
                    let sy = h as f64 / camera.height as f64;
                    camera.width = w;
                    camera.height = h;
                    camera.fx *= sx;
                    camera.cx *= sx;
                    camera.fy *= sy;
                    camera.cy *= sy;
                }
            }
            Ok((cal, raster_views))
        })
        .await?;
        if effective.free_space {
            let activity = begin_preparation_activity(
                events,
                &cancel,
                "正在计算多视角自由空间",
                Some(raster_views.len() as u64),
            );
            let start = std::time::Instant::now();
            candidate_identity = match super::geometry_compute::free_space(
                compute,
                root,
                dataset,
                raster_views,
                calibration.clone(),
                logs,
                process,
                activity.clone(),
            )
            .await?
            {
                Ok(identity) => identity,
                Err(failure) => return Ok(Preparation::Isolated(failure)),
            };
            if let Some(activity) = &activity {
                activity.finish();
            }
            log(
                &logs.join("geometry.log"),
                format!(
                    "free_space complete elapsed_ms={}",
                    start.elapsed().as_millis()
                ),
            );
        }
        let path = dataset.join("depth-calibration.json");
        crate::project::manager::atomic_write_json(&path, &calibration).await?;
        files.insert(rel(root, &path)?, hash(&path, &cancel).await?);
        if effective.free_space {
            for key in calibration.keys() {
                let name = Path::new(key)
                    .strip_prefix("images")
                    .map_err(wrap)?
                    .with_extension("png");
                let path = dataset.join("free-space").join(name);
                files.insert(rel(root, &path)?, hash(&path, &cancel).await?);
            }
        }
    }
    let _validating = begin_preparation_activity(events, &cancel, "正在校验几何训练数据", None);
    for name in ["cameras.bin", "images.bin", "points3D.bin"] {
        let path = dataset.join("sparse/0").join(name);
        files.insert(rel(root, &path)?, hash(&path, &cancel).await?);
    }
    let prepared = PreparedGeometry {
        view_policy: compute.policy,
        candidate_identity: compute.policy.and(candidate_identity),
        version: geometry::ALGORITHM_VERSION,
        dataset_relative: rel(root, dataset)?,
        base_identity,
        max_resolution,
        files,
    };
    prepared
        .verify_async(root, effective, &cancel, strict_raster)
        .await?;
    Ok(Preparation::Ready(prepared))
}

#[cfg(test)]
tokio::task_local! { static NATIVE_TEST_ROOT: PathBuf; }

// Only the ignored full-capability test sets this root. Accept exactly the
// packaged layout. Never turn on the developer manifest exception for it.
#[cfg(test)]
fn private_test_manifest(root: &Path, brush: &Path) -> Option<PathBuf> {
    let manifest = bundled_manifest_path(brush)?;
    let expected = root.join("inference/bundle/resources.json");
    (root.is_absolute()
        && manifest == expected
        && brush.canonicalize().ok()? == brush
        && manifest.canonicalize().ok()? == expected)
        .then_some(manifest)
}

#[cfg(test)]
fn test_engine_paths(root: PathBuf) -> crate::engines::EnginePaths {
    crate::engines::EnginePaths::from_root(if cfg!(target_os = "macos") {
        root.join("macos/arm64")
    } else {
        root
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_legacy_probe_only_qualifies_the_same_adapter_resource_and_run() {
        let probe = RunProbe::default();
        let gpu = inference::PhysicalAdapter {
            name: "Test GPU".into(),
            luid: 10,
            pci_bus_id: "0000:01:00.0".into(),
            ..Default::default()
        };
        let save = |result| probe.remember("pack", Some(gpu.clone()), &result);
        save(ProbeResult::Cpu("unconfirmed".into()));
        assert!(!probe.matches("pack", &gpu, 0));
        save(ProbeResult::Qualified(2));
        assert!(probe.matches("pack", &gpu, 2));
        assert!(!probe.matches("pack", &gpu, 0));
        assert!(!probe.matches("new", &gpu, 2));
        assert!(!RunProbe::default().matches("pack", &gpu, 2));
        let mut other = gpu.clone();
        other.luid += 1;
        assert!(!probe.matches("pack", &other, 2));
        other.luid = gpu.luid;
        other.pci_bus_id = "0000:02:00.0".into();
        assert!(!probe.matches("pack", &other, 2));
    }

    #[test]
    fn linux_gpu_needs_the_embedded_release_and_installed_proof_but_cpu_does_not() {
        check_release_proof(
            NativePlatform::Linux,
            NativePlatform::Apple,
            include_bytes!("../../../tests/fixtures/moge/linux-0.9.1-resources.json"),
        );
    }

    #[test]
    fn metal_requires_matching_build_and_installed_release_provenance() {
        check_release_proof(
            NativePlatform::Apple,
            NativePlatform::Linux,
            include_bytes!("../../../tests/fixtures/moge/macos-0.9.1-resources.json"),
        );
    }

    fn check_release_proof(platform: NativePlatform, other: NativePlatform, original: &[u8]) {
        use sha2::{Digest, Sha256};
        let root = tempfile::tempdir().unwrap();
        let manifest = root.path().join("resources.json");
        let info = root.path().join("BUILD-INFO.json");
        let mut resources: inference::Resources = serde_json::from_slice(original).unwrap();
        resources.webgpu.as_mut().unwrap().auto_bind = true;
        std::fs::write(&manifest, serde_json::to_vec(&resources).unwrap()).unwrap();
        let sha = inference::sha256(&manifest).unwrap();
        let lock = include_bytes!("../../../engines/inference-runtime.json");
        let release = serde_json::json!({
            "platform":platform.bundle_target(), "schemaVersion":1,
            "lockSha256":format!("{:x}", Sha256::digest(lock)),
            "nativeWebgpuReleaseSha256":sha,
        });
        let embedded = serde_json::to_vec(&release).unwrap();
        assert!(!native_release_info(platform, &manifest, &sha, &embedded));
        assert!(
            validate_native_route(inference::Device::Cpu, None, &manifest, &resources, &sha)
                .is_ok()
        );
        std::fs::write(&info, &embedded).unwrap();
        assert!(native_release_info(platform, &manifest, &sha, &embedded));
        assert!(!native_release_info(platform, &manifest, &sha, &[]));
        assert!(!native_release_info(
            platform,
            &manifest,
            &"0".repeat(64),
            &embedded
        ));
        let mut oversized = embedded.clone();
        oversized.resize(64 * 1024 + 1, b' ');
        std::fs::write(&info, &oversized).unwrap();
        assert!(!native_release_info(platform, &manifest, &sha, &oversized));
        for (key, value) in [
            ("platform", other.bundle_target()),
            ("lockSha256", "wrong"),
            ("nativeWebgpuReleaseSha256", "wrong"),
            ("nativeWebgpuCandidateSha256", &sha),
        ] {
            let mut changed = release.clone();
            changed[key] = value.into();
            let bytes = serde_json::to_vec(&changed).unwrap();
            std::fs::write(&info, &bytes).unwrap();
            assert!(!native_release_info(platform, &manifest, &sha, &embedded));
            assert!(!native_release_info(platform, &manifest, &sha, &bytes));
        }
        let mut candidate = release;
        candidate
            .as_object_mut()
            .unwrap()
            .remove("nativeWebgpuReleaseSha256");
        candidate["nativeWebgpuCandidateSha256"] = sha.clone().into();
        let bytes = serde_json::to_vec(&candidate).unwrap();
        std::fs::write(&info, &bytes).unwrap();
        assert!(!native_release_info(platform, &manifest, &sha, &embedded));
        assert!(!native_release_info(platform, &manifest, &sha, &bytes));
    }

    #[test]
    fn a_missing_journal_requires_content_even_with_restored_size_and_mtime() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("worker");
        std::fs::write(&path, b"first").unwrap();
        let before = path.metadata().unwrap();
        let read = |path: &Path| resource_stamps(vec![path.to_owned()], |_, _| Ok(None));
        let proof = read(&path).unwrap();
        assert_eq!(read(&path).unwrap(), proof);
        std::fs::write(&path, b"other").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(before.modified().unwrap())
            .unwrap();
        let after = path.metadata().unwrap();
        assert_eq!(before.len(), after.len());
        assert_eq!(before.modified().unwrap(), after.modified().unwrap());
        assert_ne!(read(&path).unwrap(), proof);
        assert!(read(&temp.path().join("absent")).is_err());
    }

    #[tokio::test]
    async fn only_a_fresh_plain_rgb_recipe_may_use_help_without_geometry_switches() {
        let mut rgb = rgb_checkpoint(None, true);
        assert!(rgb.can_use_rgb_cli());
        assert!(rgb.cli().is_none());
        rgb.effective = GeometryConfig::default().normals_only();
        assert!(!rgb.can_use_rgb_cli());
        rgb.effective = rgb.effective.disabled();
        rgb.brush_sha256 = Some("a".repeat(64));
        assert!(!rgb.can_use_rgb_cli());
        rgb.brush_sha256 = None;
        rgb.resource_sha256 = Some("b".repeat(64));
        assert!(!rgb.can_use_rgb_cli());
        rgb.resource_sha256 = None;
        rgb.prepared = Some(PreparedGeometry {
            view_policy: None,
            candidate_identity: None,
            version: 1,
            dataset_relative: "dataset".into(),
            base_identity: "old".into(),
            max_resolution: 32,
            files: BTreeMap::new(),
        });
        assert!(!rgb.can_use_rgb_cli());
        let cancelled = ProcessManager::new();
        cancelled.cancel();
        assert!(matches!(
            geometry_cli_supported(Path::new("never-launch"), &cancelled, None).await,
            Err(SplatError::Cancelled)
        ));
    }

    #[tokio::test]
    async fn geometry_health_cache_deduplicates_checks_and_invalidates_changed_resources() {
        let root = tempfile::tempdir().unwrap();
        let brush = root.path().join("brush");
        let manifest = root.path().join("resources.json");
        for name in ["brush", "worker", "runtime", "model.onnx"] {
            std::fs::write(root.path().join(name), b"small invalid fixture").unwrap();
        }
        let asset = |name: &str| serde_json::json!({"path":name,"sha256":"0".repeat(64)});
        std::fs::write(&manifest, serde_json::to_vec(&serde_json::json!({
            "version":inference::PROTOCOL_VERSION,"platform":std::env::consts::OS,"architecture":std::env::consts::ARCH,
            "worker":asset("worker"),"runtime":asset("runtime"),"runtimeVersion":"1.24.4","brushSha256":"0".repeat(64),
            "models":{(inference::MOGE2_MODEL_ID):{"graphs":{"geometry":asset("model.onnx")}}}
        })).unwrap()).unwrap();
        let first = Arc::new(admission_identity(&manifest, &brush).unwrap());
        let mut cache = ModelHealthCache::default();
        let (finish, wait) = tokio::sync::oneshot::channel();
        let fake_ready = || GeometryModelHealth {
            state: GeometryModelState::Ready,
            path: None,
            detail: "fixture".into(),
        };
        let ModelHealthPoll::Checking(mut receipt) = cache.request(first.clone(), async move {
            wait.await.unwrap();
            fake_ready()
        }) else {
            panic!("first request must not block for resource hashing")
        };
        cache.refresh_failure(&first);
        assert!(matches!(
            cache.request(first.clone(), async { panic!("duplicate verification") }),
            ModelHealthPoll::Checking(_)
        ));
        // A different Brush/runtime identity cannot see the previous ready
        // result, including if the prior check completes after the change.
        std::fs::write(&brush, b"changed Brush identity").unwrap();
        let second = Arc::new(admission_identity(&manifest, &brush).unwrap());
        assert_ne!(first, second);
        assert!(matches!(
            cache.request(second.clone(), async { panic!("parallel hashing") }),
            ModelHealthPoll::Checking(_)
        ));
        finish.send(()).unwrap();
        receipt.changed().await.unwrap();
        cache.refresh_failure(&first);
        assert!(
            matches!(cache.request(first.clone(), async { panic!("cache should be fresh") }), ModelHealthPoll::Checked(health) if health.state==GeometryModelState::Ready)
        );
        let ModelHealthPoll::Checking(mut receipt) = cache.request(second.clone(), async move {
            model_health_for_manifest(&manifest, &brush)
        }) else {
            panic!("old readiness must not be reused")
        };
        receipt.changed().await.unwrap();
        assert!(
            matches!(cache.request(second.clone(), async { panic!("invalid result must also be bounded") }), ModelHealthPoll::Checked(health) if health.state==GeometryModelState::Invalid)
        );
        cache.refresh_failure(&first);
        assert!(cache.current.is_some());
        cache.refresh_failure(&second);
        assert!(cache.current.is_none());
        let (_, expired) = tokio::sync::watch::channel(Some((
            Instant::now() - MODEL_FAILURE_TTL,
            invalid_health(None, "sharing violation"),
        )));
        cache.current = Some(ModelHealthCheck {
            identity: second.clone(),
            receipt: expired,
        });
        let ModelHealthPoll::Checking(mut receipt) =
            cache.request(second.clone(), async move { fake_ready() })
        else {
            panic!("failure persisted past its retry interval")
        };
        receipt.changed().await.unwrap();
        let (_sender, expired) =
            tokio::sync::watch::channel(Some((Instant::now() - MODEL_HEALTH_TTL, fake_ready())));
        cache.current = Some(ModelHealthCheck {
            identity: second.clone(),
            receipt: expired,
        });
        let ModelHealthPoll::Checking(mut receipt) =
            cache.request(second, async move { fake_ready() })
        else {
            panic!("expired result must be checked again")
        };
        receipt.changed().await.unwrap();
    }

    #[test]
    fn new_recipe_checks_free_space_raster_even_with_matching_file_hashes() {
        let root = tempfile::tempdir().unwrap();
        let dataset = root.path().join("dataset");
        let input = crate::reconstruction::direct_input::tests::fixture(&dataset, false);
        let model = crate::reconstruction::direct_input::read_model(&input.model).unwrap();
        model.write(&dataset.join("sparse/0")).unwrap();
        let config = GeometryConfig {
            orientation: false,
            depth_distortion: false,
            post_cull: false,
            ..Default::default()
        };
        let mut files = vec![
            dataset.join("sparse/0/cameras.bin"),
            dataset.join("sparse/0/images.bin"),
            dataset.join("sparse/0/points3D.bin"),
        ];
        let mut calibration = BTreeMap::new();
        for folder in ["depths", "free-space"] {
            std::fs::create_dir_all(dataset.join(folder)).unwrap();
        }
        for view in geometry::views(&model).unwrap() {
            let depth = dataset.join("depths").join(view.depth_name());
            let free = dataset.join("free-space").join(view.depth_name());
            geometry::Depth::from_pixel(64, 48, image::Luma([32768]))
                .save(&depth)
                .unwrap();
            // Brush's 32x24 raster, sampled at stride four.
            geometry::Depth::from_pixel(8, 6, image::Luma([32768]))
                .save(&free)
                .unwrap();
            files.extend([dataset.join("images").join(&view.name), depth, free]);
            calibration.insert(
                view.key(),
                geometry::Calibration {
                    erp_parent: None,
                    scale: 1.,
                    confidence: 1.,
                    points: 1,
                    coverage: 1.,
                    check_error: None,
                },
            );
        }
        let cal = dataset.join("depth-calibration.json");
        std::fs::write(&cal, serde_json::to_vec(&calibration).unwrap()).unwrap();
        files.push(cal);
        let cancel = CancellationToken::new();
        let mut prepared = PreparedGeometry {
            view_policy: None,
            candidate_identity: None,
            version: geometry::ALGORITHM_VERSION,
            dataset_relative: PathBuf::from("dataset"),
            base_identity: "validated-fixture".into(),
            max_resolution: 32,
            files: files
                .into_iter()
                .map(|path| {
                    (
                        path.strip_prefix(root.path()).unwrap().to_owned(),
                        crate::video::panorama::fingerprint_cancellable(&path, &cancel).unwrap(),
                    )
                })
                .collect(),
        };
        assert!(prepared.verify(root.path(), config, &cancel, true).is_ok());

        // A hash-consistent grid from the wrong (unscaled) recipe is still
        // unusable for new work. Preserve the old verification semantics.
        let relative = PathBuf::from("dataset/free-space/normal.png");
        let path = root.path().join(&relative);
        geometry::Depth::from_pixel(16, 12, image::Luma([32768]))
            .save(&path)
            .unwrap();
        prepared.files.insert(
            relative,
            crate::video::panorama::fingerprint_cancellable(&path, &cancel).unwrap(),
        );
        assert!(prepared.verify(root.path(), config, &cancel, false).is_ok());
        let error = prepared
            .verify(root.path(), config, &cancel, true)
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("Free-space raster does not match Brush resolution"));
    }

    #[test]
    fn only_final_typed_compatibility_exit_retries_on_cpu() {
        use crate::process::{ProcessOutput, ProcessTermination};
        let mut event = ProcessOutput {
            success: false,
            exit_code: Some(78),
            termination: ProcessTermination::default(),
            stdout: String::new(),
            stderr: "{\"event\":\"webgpuIncompatible\",\"reason\":\"no_gpu_compute\"}\n".into(),
        };
        let gpu = inference::Device::WebGpu { index: 3 };
        assert_eq!(
            compatibility_exit(gpu, &event),
            Some(inference::GpuCompatibility::NoGpuCompute)
        );
        assert!(compatibility_exit(inference::Device::Cpu, &event).is_none());
        event.termination.signal = Some(9);
        assert!(compatibility_exit(gpu, &event).is_none());
        event.termination.signal = None;
        event.exit_code = Some(1);
        assert!(compatibility_exit(gpu, &event).is_none());
        event.exit_code = Some(78);
        event
            .stderr
            .push_str("inference_failed: permission denied\n");
        assert!(compatibility_exit(gpu, &event).is_none());
    }

    #[test]
    fn only_current_job_counts_are_admitted() {
        let mut event = serde_json::json!({
            "version": inference::PROTOCOL_VERSION,
            "event": "imageComplete", "jobId": "current", "current": 3, "total": 17,
        });
        assert_eq!(
            inference_image_progress(&event.to_string(), "current", 17),
            Some(3)
        );
        assert_eq!(
            inference_image_progress(&event.to_string(), "older", 17),
            None
        );
        assert_eq!(
            inference_image_progress(&event.to_string(), "current", 18),
            None
        );
        event["current"] = serde_json::json!(18);
        assert_eq!(
            inference_image_progress(&event.to_string(), "current", 17),
            None
        );
        event["current"] = serde_json::json!(0);
        assert_eq!(
            inference_image_progress(&event.to_string(), "current", 17),
            None
        );
        event["current"] = serde_json::json!(17);
        event["version"] = serde_json::json!(999);
        assert_eq!(
            inference_image_progress(&event.to_string(), "current", 17),
            None
        );
        assert_eq!(
            inference_image_progress("unstructured diagnostic", "current", 17),
            None
        );
        assert_eq!(
            inference_image_progress(&"x".repeat(4097), "current", 17),
            None
        );
    }

    #[test]
    fn worker_observations_require_current_job_verified_dispatch_or_real_cpu_image() {
        use crate::pipeline::run_observation::RunObservations;
        let facts = Arc::new(Mutex::new(RunObservations::default()));
        let target = facts.clone();
        let pm = ProcessManager::new().with_run_facts(move |f| target.lock().unwrap().apply(f));
        let event = |v: serde_json::Value| ProcessUpdate::Line {
            stream: ProcessStream::Stdout,
            line: v.to_string(),
        };
        {
            let timer = WorkTimer::new(&pm, Work::Inference);
            let watch = timer.observer(inference_observer(
                "job".into(),
                3,
                None,
                Some("private GPU".into()),
                None,
                pm.clone(),
            ));
            watch(ProcessUpdate::Started { process_id: 19 });
            let mut msg = serde_json::json!({"event":"backendVerified","version":inference::PROTOCOL_VERSION,
                "provider":"WebGPU","adapter":"private GPU","jobId":"other","gpuComputeNodes":3});
            watch(event(msg.clone()));
            msg["jobId"] = "job".into();
            msg["gpuComputeNodes"] = 0.into();
            watch(event(msg.clone()));
            msg["gpuComputeNodes"] = 3.into();
            msg["adapter"] = "other".into();
            watch(event(msg.clone()));
            assert!(facts
                .lock()
                .unwrap()
                .inference
                .as_ref()
                .unwrap()
                .backend
                .is_none());
            msg["adapter"] = "private GPU".into();
            watch(event(msg));
        }
        let summary = facts.lock().unwrap().inference.clone().unwrap();
        assert_eq!(summary.backend, Some(Backend::WebGpu));
        assert!(summary.webgpu_ms.is_some());
        assert!(summary.cpu_ms.is_none());
        let timer = WorkTimer::new(&pm, Work::Inference);
        let cpu = timer.observer(inference_observer(
            "next".into(),
            3,
            None,
            None,
            Some(2),
            pm,
        ));
        cpu(ProcessUpdate::Started { process_id: 20 });
        let mut msg = serde_json::json!({"version":inference::PROTOCOL_VERSION,"jobId":"next","event":"imageComplete","current":1,"total":3});
        cpu(event(msg.clone()));
        assert!(facts
            .lock()
            .unwrap()
            .inference
            .as_ref()
            .unwrap()
            .backend
            .is_none());
        msg["current"] = 2.into();
        cpu(event(msg));
        drop(timer);
        let facts = facts.lock().unwrap();
        let summary = facts.inference.as_ref().unwrap();
        assert_eq!(summary.executions, 2);
        assert!(summary.cpu_ms.is_some());
        assert_eq!(summary.backend, Some(Backend::Cpu));
        assert!(!facts.diagnostic_summary().contains("private GPU"));
    }

    #[test]
    fn missing_or_invalid_model_manifest_is_not_ready() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("resources.json");
        let brush = dir.path().join("brush");
        let missing = model_health_for_manifest(&manifest, &brush);
        assert_eq!(missing.state, GeometryModelState::Invalid);
        assert_eq!(missing.path.as_deref(), Some(manifest.as_path()));
        std::fs::write(&manifest, b"{}").unwrap();
        assert_eq!(
            model_health_for_manifest(&manifest, &brush).state,
            GeometryModelState::Invalid
        );
        let asset = inference::Asset {
            path: "model.onnx".into(),
            sha256: inference::MOGE2_SHA256.into(),
        };
        let resources = inference::Resources {
            version: inference::PROTOCOL_VERSION,
            bundled: false,
            platform: std::env::consts::OS.into(),
            architecture: std::env::consts::ARCH.into(),
            worker: asset.clone(),
            runtime: asset.clone(),
            runtime_version: "1.24.test".into(),
            brush_sha256: String::new(),
            models: BTreeMap::from([(
                inference::MOGE2_MODEL_ID.into(),
                inference::ModelResources {
                    graphs: BTreeMap::from([("geometry".into(), asset)]),
                    auxiliary: vec![],
                },
            )]),
            runtime_libraries: vec![],
            cuda: false,
            webgpu: None,
            geometry_compute_protocol: None,
            directml: false,
        };
        std::fs::write(&manifest, serde_json::to_vec(&resources).unwrap()).unwrap();
        let health = model_health_for_manifest(&manifest, &brush);
        assert_eq!(health.state, GeometryModelState::Invalid);
        assert!(health.path.unwrap().ends_with("model.onnx"));
        std::fs::write(dir.path().join("model.onnx"), b"not the verified model").unwrap();
        assert_eq!(
            model_health_for_manifest(&manifest, &brush).state,
            GeometryModelState::Invalid
        );
    }

    #[test]
    fn private_capability_test_only_resolves_the_same_packaged_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let manifest = root.join("inference/bundle/resources.json");
        let brush = test_engine_paths(root.clone()).brush;
        std::fs::create_dir_all(brush.parent().unwrap()).unwrap();
        std::fs::write(&brush, b"fixture").unwrap();
        assert!(private_test_manifest(&root, &brush).is_none());
        std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        std::fs::write(&manifest, b"{}").unwrap();
        assert_eq!(private_test_manifest(&root, &brush), Some(manifest));
        assert!(private_test_manifest(&root.join("other"), &brush).is_none());
        assert!(private_test_manifest(&root, &root.join("brush_app")).is_none());
    }

    #[test]
    fn installed_manifest_is_relative_to_the_actual_brush_layout() {
        let root = PathBuf::from("custom installation").join("engines");
        let brush = root.join(if cfg!(windows) {
            "brush/brush_app.exe"
        } else if cfg!(target_os = "macos") {
            "macos/arm64/bin/brush_app"
        } else {
            "linux/brush/brush_app"
        });
        assert_eq!(
            bundled_manifest_path(&brush),
            Some(root.join("inference/bundle/resources.json"))
        );
        assert!(bundled_manifest_path(&root.join("unexpected/custom-brush")).is_none());
    }

    #[tokio::test]
    async fn relocation_preserves_the_saved_recipe_and_refuses_a_different_manifest() {
        let temp = tempfile::tempdir().unwrap();
        let old = temp.path().join("old/resources.json");
        let new = temp.path().join("new/resources.json");
        std::fs::create_dir_all(new.parent().unwrap()).unwrap();
        std::fs::write(&new, b"same bundled resource manifest").unwrap();
        let mut checkpoint = rgb_checkpoint(None, true);
        checkpoint.resource_manifest = Some(old);
        checkpoint.resource_sha256 = Some(inference::sha256(&new).unwrap());
        let before = checkpoint.clone();
        checkpoint
            .relocate_manifest(Some(&new), &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            checkpoint.resource_manifest.as_ref().unwrap(),
            &new.canonicalize().unwrap()
        );
        assert_eq!(checkpoint.resource_sha256, before.resource_sha256);
        let saved = checkpoint.clone();
        let other = temp.path().join("different.json");
        std::fs::write(&other, b"different model pack").unwrap();
        checkpoint
            .relocate_manifest(Some(&other), &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(checkpoint, saved);
    }

    #[tokio::test]
    #[ignore = "requires a prepared native inference pack and a real GPU"]
    async fn packaged_webgpu_host_qualifies_a_real_device() {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../engines/inference/bundle/resources.json")
            .canonicalize()
            .unwrap();
        let resources = inference::Resources::read(&manifest).unwrap();
        let name = std::env::var("OOOSPLAT_TEST_INFERENCE_GPU").unwrap();
        let logs = tempfile::tempdir().unwrap();
        #[cfg(not(windows))]
        let target = {
            let engines = test_engine_paths(manifest.ancestors().nth(3).unwrap().to_owned());
            let inventory = crate::engines::gpu_selection::inventory(&engines, true)
                .await
                .unwrap();
            let mut matches = inventory.devices.iter().filter(|d| d.name == name);
            let target = matches.next().expect("missing named adapter");
            assert!(matches.next().is_none(), "ambiguous named adapter");
            NativePlatform::current()
                .unwrap()
                .target(target)
                .unwrap()
                .0
                .clone()
        };
        let result = qualify_bundled_adapter(
            &manifest,
            &resources,
            &name,
            #[cfg(windows)]
            inference::windows_adapter::inventory()
                .unwrap()
                .iter()
                .find(|d| d.name == name),
            #[cfg(not(windows))]
            Some(&target),
            None,
            &ProcessManager::new(),
            logs.path(),
        )
        .await
        .unwrap();
        assert!(matches!(result, ProbeResult::Qualified(_)), "{result:?}");
    }

    #[tokio::test]
    #[ignore = "requires the explicitly configured local model and Brush resources"]
    async fn verified_local_model_health_is_ready() {
        let brush = PathBuf::from(std::env::var_os("OOOSPLAT_BRUSH").unwrap());
        let health = check_model_health(&brush).await;
        assert_eq!(health.state, GeometryModelState::Ready, "{}", health.detail);
        assert!(health.path.unwrap().is_file());
    }
}
