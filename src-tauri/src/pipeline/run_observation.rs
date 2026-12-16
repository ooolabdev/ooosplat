//! Run-local facts, not a wire DTO or part of any recipe identity.
//! Anonymous telemetry projects only its separately approved geometry summary.
//! All diagnostic values are enums, numbers or booleans (never paths, identifiers or engine output).
use serde::{Deserialize, Serialize};
use std::ffi::OsString;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GeometryMode {
    Off,
    NormalsOnly,
    Full,
    Custom,
}

impl From<crate::reconstruction::geometry::GeometryConfig> for GeometryMode {
    fn from(config: crate::reconstruction::geometry::GeometryConfig) -> Self {
        let c = config.effective();
        match (c.orientation, c.free_space, c.depth_distortion, c.post_cull) {
            (false, false, false, false) => Self::Off,
            (true, false, false, false) => Self::NormalsOnly,
            (true, true, true, true) => Self::Full,
            _ => Self::Custom,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    Cpu,
    #[serde(rename = "webgpu")]
    WebGpu,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FallbackReason {
    AdapterUnconfirmed,
    AdapterUnavailable,
    BackendNotValidated,
    WorkerUnavailable,
    ProtocolUnavailable,
    InsufficientBufferBudget,
    InsufficientReliableViews,
    SavedFallback,
    UnsupportedOperator,
    NoGpuCompute,
    IncompatibleLimits,
    AllocationOom,
    DxcCompileFailed,
    DeviceFactoryUnavailable,
    ProbeFailFast,
    ProbeFailed,
    ProbeResourceExhausted,
    InferenceFailed,
}
impl FallbackReason {
    pub(crate) fn from_code(s: &str) -> Option<Self> {
        match s {
            "webgpu_preflight_timeout"
            | "webgpu_probe_timeout"
            | "webgpu_preflight_start"
            | "webgpu_preflight_output" => return Some(Self::ProbeFailed),
            "webgpu_preflight_capacity" => return Some(Self::ProbeResourceExhausted),
            _ => {}
        }
        Some(match s.strip_prefix("webgpu_").unwrap_or(s) {
            "adapter_unconfirmed" | "AdapterUnconfirmed" => Self::AdapterUnconfirmed,
            "adapter_unavailable" | "AdapterUnavailable" => Self::AdapterUnavailable,
            "backend_not_validated" => Self::BackendNotValidated,
            "worker_unavailable" => Self::WorkerUnavailable,
            "worker_protocol_unavailable" => Self::ProtocolUnavailable,
            "insufficient_buffer_budget" => Self::InsufficientBufferBudget,
            "insufficient_reliable_views" => Self::InsufficientReliableViews,
            "saved_compute_fallback" => Self::SavedFallback,
            "unsupported_operator" => Self::UnsupportedOperator,
            "no_gpu_compute" => Self::NoGpuCompute,
            "IncompatibleLimits" => Self::IncompatibleLimits,
            "AllocationOom" => Self::AllocationOom,
            "dxc_compile_failed" => Self::DxcCompileFailed,
            "device_factory_unavailable" => Self::DeviceFactoryUnavailable,
            "probe_fail_fast" => Self::ProbeFailFast,
            "moge_probe_failed" => Self::ProbeFailed,
            "moge_probe_resource_exhausted" => Self::ProbeResourceExhausted,
            "moge_inference_failed" => Self::InferenceFailed,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    Inference,
    FreeSpace,
}

/// Does not start a clock on a plan, cache hit, or failed process spawn.
pub(crate) struct WorkTimer {
    process: crate::process::ProcessManager,
    work: Work,
    start: std::sync::Arc<std::sync::OnceLock<std::time::Instant>>,
    exit: std::sync::Arc<std::sync::OnceLock<std::time::Instant>>,
}
impl WorkTimer {
    pub(crate) fn new(process: &crate::process::ProcessManager, work: Work) -> Self {
        Self {
            process: process.clone(),
            work,
            start: Default::default(),
            exit: Default::default(),
        }
    }
    pub(crate) fn starter(&self) -> impl Fn() + Send + Sync + 'static {
        let (start, process, work) = (self.start.clone(), self.process.clone(), self.work);
        move || {
            if start.set(std::time::Instant::now()).is_ok() {
                process.observe_fact(Fact::WorkStarted(work));
            }
        }
    }
    pub(crate) fn observer(
        &self,
        inner: crate::process::ProcessObserver,
    ) -> crate::process::ProcessObserver {
        let begin = self.starter();
        let exit = self.exit.clone();
        std::sync::Arc::new(move |update| {
            match &update {
                crate::process::ProcessUpdate::Started { .. } => begin(),
                crate::process::ProcessUpdate::Exited { .. } => {
                    exit.get_or_init(std::time::Instant::now);
                }
                _ => {}
            }
            inner(update);
        })
    }
}
impl Drop for WorkTimer {
    fn drop(&mut self) {
        if let Some(start) = self.start.get() {
            // A verified device receipt can be read after process exit. Attribute
            // time only up to exit, not the time spent hashing that receipt.
            let end = self
                .exit
                .get()
                .copied()
                .unwrap_or_else(std::time::Instant::now);
            self.process.observe_fact(Fact::WorkTime(
                self.work,
                u64::try_from(end.saturating_duration_since(*start).as_millis())
                    .unwrap_or(u64::MAX),
            ));
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkSummary {
    pub executions: u32,
    pub reused: u32,
    pub backend: Option<Backend>,
    pub elapsed_ms: Option<u64>,
    pub cpu_ms: Option<u64>,
    pub webgpu_ms: Option<u64>,
    pub fallback: Option<FallbackReason>,
    // Unlike backend (the current attempt), this retains the last verified
    // execution if a later attempt fails before its device is established.
    #[serde(skip)]
    pub(crate) last_verified_backend: Option<Backend>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Expansion {
    AlreadyCovered,
    NoChangedGeometry,
    ChangedGeometry,
    UnverifiedModel,
    UnverifiedMatches,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BaBackend {
    Ceres,
    Caspar,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapperSettings {
    pub global_backend: Option<BaBackend>,
    pub global_frames_ratio: Option<f64>,
    pub global_points_ratio: Option<f64>,
}
impl MapperSettings {
    // Read the final argv, not the proposed policy. Absent CLI options are unknown.
    pub(crate) fn from_args(args: &[OsString]) -> Option<Self> {
        if !matches!(args.first()?.to_str()?, "mapper" | "pose_prior_mapper") {
            return None;
        }
        let val = |key: &str| {
            args.windows(2)
                .rev()
                .find(|p| p[0] == key)?
                .get(1)?
                .to_str()
        };
        let ratio = |key| {
            val(key)?
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v > 0.)
        };
        Some(Self {
            global_backend: match val("--Mapper.ba_global_backend") {
                Some(v) if v.eq_ignore_ascii_case("ceres") => Some(BaBackend::Ceres),
                Some(v) if v.eq_ignore_ascii_case("caspar") => Some(BaBackend::Caspar),
                _ => None,
            },
            global_frames_ratio: ratio("--Mapper.ba_global_frames_ratio"),
            global_points_ratio: ratio("--Mapper.ba_global_points_ratio"),
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SfmSummary {
    pub mapper_starts: u32,
    pub last_mapper: Option<MapperSettings>,
    pub index_builds: u32,
    pub index_reuses: u32,
    pub expansion: Option<Expansion>,
    pub expansion_mapper_started: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineRelease {
    #[serde(rename = "ooo-v1.1.0")]
    Brush110,
    #[serde(rename = "ooo-v1.2.0")]
    Brush120,
    #[serde(rename = "ooo-v1.3.0")]
    Brush130,
    #[serde(rename = "colmap-4.2.1-runtime.2")]
    Colmap421Runtime2,
    #[serde(rename = "colmap-4.2.1-runtime.3")]
    Colmap421Runtime3,
}

// Older apps deserialize the whole registry with closed release enums.
// Keep the original keys for their known versions. They ignore the runtime
// keys, while MCP always reads one typed release for each engine.
mod colmap_record {
    use super::EngineRelease;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(
        release: &Option<EngineRelease>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let key = match release {
            None | Some(EngineRelease::Colmap421Runtime2) => "colmapRelease",
            Some(EngineRelease::Colmap421Runtime3) => "colmapRuntime",
            _ => return Err(serde::ser::Error::custom("Invalid COLMAP release")),
        };
        serializer.collect_map([(key, release)])
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<EngineRelease>, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Fields {
            colmap_release: Option<EngineRelease>,
            colmap_runtime: Option<EngineRelease>,
        }
        let fields = Fields::deserialize(deserializer)?;
        match (fields.colmap_release, fields.colmap_runtime) {
            (None, None) => Ok(None),
            (Some(EngineRelease::Colmap421Runtime2), None) => Ok(fields.colmap_release),
            (None, Some(EngineRelease::Colmap421Runtime3)) => Ok(fields.colmap_runtime),
            _ => Err(serde::de::Error::custom("Invalid COLMAP release")),
        }
    }
}

mod brush_record {
    use super::EngineRelease;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(
        release: &Option<EngineRelease>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let key = match release {
            None | Some(EngineRelease::Brush110 | EngineRelease::Brush120) => "brushRelease",
            Some(EngineRelease::Brush130) => "brushRuntime",
            _ => return Err(serde::ser::Error::custom("Invalid Brush release")),
        };
        serializer.collect_map([(key, release)])
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<EngineRelease>, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Fields {
            brush_release: Option<EngineRelease>,
            brush_runtime: Option<EngineRelease>,
        }
        let fields = Fields::deserialize(deserializer)?;
        match (fields.brush_release, fields.brush_runtime) {
            (None, None) => Ok(None),
            (Some(EngineRelease::Brush110 | EngineRelease::Brush120), None) => {
                Ok(fields.brush_release)
            }
            (None, Some(EngineRelease::Brush130)) => Ok(fields.brush_runtime),
            _ => Err(serde::de::Error::custom("Invalid Brush release")),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OomAttempt {
    pub attempt: u32,
    pub failed_cap: Option<u32>,
    pub confirmed_failure_splats: Option<u64>,
    pub retry_cap: Option<u32>,
    pub retry_started: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RunObservations {
    pub geometry_requested: Option<bool>,
    pub geometry_mode: Option<GeometryMode>,
    pub alpha_restricted: Option<bool>,
    pub inference: Option<WorkSummary>,
    pub free_space: Option<WorkSummary>,
    pub sfm: Option<SfmSummary>,
    #[serde(flatten, with = "colmap_record")]
    pub colmap_release: Option<EngineRelease>,
    #[serde(flatten, with = "brush_record")]
    pub brush_release: Option<EngineRelease>,
    pub brush_starts: u32,
    pub oom_retry_starts: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub oom: Vec<OomAttempt>,
    pub publication_reused: bool,
    // Only the current in-memory run may prove these facts. Do not change
    // persisted task records or the opt-in diagnostic payload.
    #[serde(skip)]
    pub(crate) brush_geometry_mode: Option<GeometryMode>,
    #[serde(skip)]
    pub(crate) geometry_rgb_fallback: Option<super::geometry_supervision::MogeFailureKind>,
}

#[derive(Clone, Copy, Debug)]
pub enum Fact {
    Requested(bool),
    Mode(GeometryMode, Option<bool>),
    WorkStarted(Work),
    WorkTime(Work, u64),
    Verified(Work, Backend),
    Fallback(Work, FallbackReason),
    Reused(Work),
    Mapper(MapperSettings),
    Index {
        reused: bool,
    },
    Expansion(Expansion),
    Release(EngineRelease),
    BrushStarted {
        oom_retry: bool,
        cap: Option<u32>,
        geometry_mode: Option<GeometryMode>,
    },
    GeometryRgbFallback(super::geometry_supervision::MogeFailureKind),
    Oom {
        cap: Option<u32>,
        confirmed: Option<u64>,
    },
    RetryBudget(Option<u32>),
    PublicationReused,
}
impl RunObservations {
    fn work(&mut self, w: Work) -> &mut WorkSummary {
        match w {
            Work::Inference => &mut self.inference,
            Work::FreeSpace => &mut self.free_space,
        }
        .get_or_insert_with(Default::default)
    }
    pub(crate) fn apply(&mut self, fact: Fact) {
        match fact {
            Fact::Requested(v) => self.geometry_requested = Some(v),
            Fact::Mode(m, a) => {
                self.geometry_mode = Some(m);
                self.alpha_restricted = a;
            }
            Fact::WorkStarted(w) => {
                let s = self.work(w);
                s.executions = s.executions.saturating_add(1);
                s.backend = None;
            }
            Fact::WorkTime(w, ms) => {
                let s = self.work(w);
                s.elapsed_ms = Some(s.elapsed_ms.unwrap_or(0).saturating_add(ms));
                let slot = match s.backend {
                    Some(Backend::Cpu) => Some(&mut s.cpu_ms),
                    Some(Backend::WebGpu) => Some(&mut s.webgpu_ms),
                    None => None,
                };
                if let Some(slot) = slot {
                    *slot = Some(slot.unwrap_or(0).saturating_add(ms));
                }
            }
            Fact::Verified(w, b) => {
                let s = self.work(w);
                s.backend = Some(b);
                s.last_verified_backend = Some(b);
            }
            Fact::Fallback(w, f) => self.work(w).fallback = Some(f),
            Fact::Reused(w) => {
                let s = self.work(w);
                s.reused = s.reused.saturating_add(1);
            }
            Fact::Mapper(m) => {
                let s = self.sfm.get_or_insert_with(Default::default);
                s.mapper_starts = s.mapper_starts.saturating_add(1);
                s.last_mapper = Some(m);
                if matches!(
                    s.expansion,
                    Some(
                        Expansion::ChangedGeometry
                            | Expansion::UnverifiedModel
                            | Expansion::UnverifiedMatches
                    )
                ) {
                    s.expansion_mapper_started = true;
                }
            }
            Fact::Index { reused } => {
                let s = self.sfm.get_or_insert_with(Default::default);
                let n = if reused {
                    &mut s.index_reuses
                } else {
                    &mut s.index_builds
                };
                *n = n.saturating_add(1);
            }
            Fact::Expansion(e) => self.sfm.get_or_insert_with(Default::default).expansion = Some(e),
            Fact::Release(
                release @ (EngineRelease::Brush110
                | EngineRelease::Brush120
                | EngineRelease::Brush130),
            ) => self.brush_release = Some(release),
            Fact::Release(
                release @ (EngineRelease::Colmap421Runtime2 | EngineRelease::Colmap421Runtime3),
            ) => self.colmap_release = Some(release),
            Fact::BrushStarted {
                oom_retry,
                cap,
                geometry_mode,
            } => {
                self.brush_starts = self.brush_starts.saturating_add(1);
                self.brush_geometry_mode = geometry_mode;
                if oom_retry {
                    self.oom_retry_starts = self.oom_retry_starts.saturating_add(1);
                    // A resumed retry can have no failed attempt in THIS run.
                    if let Some(last) = self.oom.last_mut() {
                        last.retry_started = true;
                        last.retry_cap = cap;
                    }
                }
            }
            Fact::GeometryRgbFallback(kind) => self.geometry_rgb_fallback = Some(kind),
            Fact::Oom { cap, confirmed } => {
                self.oom.push(OomAttempt {
                    attempt: self.brush_starts,
                    failed_cap: cap,
                    confirmed_failure_splats: confirmed,
                    ..Default::default()
                });
            }
            Fact::RetryBudget(cap) => {
                if let Some(last) = self.oom.last_mut() {
                    last.retry_cap = cap;
                }
            }
            Fact::PublicationReused => self.publication_reused = true,
        }
    }
    // Only these bounded, typed values can enter the opt-in diagnostic detail.
    pub(crate) fn diagnostic_summary(&self) -> String {
        let mut recent = self.clone();
        recent.oom = self.oom.iter().rev().take(2).cloned().collect();
        recent.oom.reverse();
        serde_json::to_string(&recent).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colmap_release_round_trips_without_breaking_legacy_registry_readers() {
        #[derive(Deserialize)]
        enum LegacyRelease {
            #[serde(rename = "colmap-4.2.1-runtime.2")]
            Colmap421Runtime2,
        }
        #[derive(Default, Deserialize)]
        #[serde(default, rename_all = "camelCase")]
        struct LegacyObservations {
            colmap_release: Option<LegacyRelease>,
        }
        let mut observations: RunObservations = serde_json::from_value(serde_json::json!({
            "colmapRelease": "colmap-4.2.1-runtime.2", "brushRelease": "ooo-v1.2.0"
        }))
        .unwrap();
        let old = serde_json::to_value(&observations).unwrap();
        assert_eq!(old["colmapRelease"], "colmap-4.2.1-runtime.2");
        assert!(old.get("colmapRuntime").is_none());
        let mut records = vec![old.clone()];
        for release in [
            EngineRelease::Colmap421Runtime3,
            EngineRelease::Colmap421Runtime2,
        ] {
            observations.apply(Fact::Release(release));
            let record = serde_json::to_value(&observations).unwrap();
            assert_eq!(record["brushRelease"], "ooo-v1.2.0");
            observations = serde_json::from_value(record.clone()).unwrap();
            assert_eq!(serde_json::to_value(&observations).unwrap(), record);
            records.push(record);
        }
        assert_eq!(records[1]["colmapRuntime"], "colmap-4.2.1-runtime.3");
        assert!(records[1].get("colmapRelease").is_none());
        assert_eq!(records[2], old);
        let legacy: Vec<LegacyObservations> =
            serde_json::from_slice(&serde_json::to_vec(&records).unwrap()).unwrap();
        assert!(legacy[0].colmap_release.is_some());
        assert!(legacy[1].colmap_release.is_none());
        assert!(legacy[2].colmap_release.is_some());
        assert!(serde_json::from_str::<LegacyObservations>(
            r#"{"colmapRelease":"colmap-4.2.1-runtime.3"}"#
        )
        .is_err());
    }

    #[test]
    fn colmap_release_rejects_unknown_and_conflicting_versions() {
        for invalid in [
            r#"{"colmapRelease":"colmap-4.2.1-runtime.4"}"#,
            r#"{"colmapRuntime":"colmap-4.2.1-runtime.4"}"#,
            r#"{"colmapRelease":"colmap-4.2.1-runtime.2","colmapRuntime":"colmap-4.2.1-runtime.3"}"#,
            r#"{"colmapRuntime":"ooo-v1.2.0"}"#,
        ] {
            assert!(serde_json::from_str::<RunObservations>(invalid).is_err());
        }
    }

    #[test]
    fn both_new_releases_round_trip_without_breaking_the_previous_task_reader() {
        #[derive(Deserialize)]
        enum OldRelease {
            #[serde(rename = "ooo-v1.1.0")]
            Brush110,
            #[serde(rename = "ooo-v1.2.0")]
            Brush120,
            #[serde(rename = "colmap-4.2.1-runtime.2")]
            Colmap421Runtime2,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct OldRun {
            brush_release: Option<OldRelease>,
            colmap_release: Option<OldRelease>,
            brush_starts: u32,
        }
        let mut run: RunObservations = serde_json::from_value(serde_json::json!({
            "brushRelease":"ooo-v1.2.0","colmapRelease":"colmap-4.2.1-runtime.2","brushStarts":1
        }))
        .unwrap();
        let original = run.clone();
        run.apply(Fact::Release(EngineRelease::Brush130));
        run.apply(Fact::Release(EngineRelease::Colmap421Runtime3));
        let json = serde_json::to_vec(&[original, run]).unwrap();
        let records: Vec<RunObservations> = serde_json::from_slice(&json).unwrap();
        assert_eq!(serde_json::to_vec(&records).unwrap(), json);
        let modern = serde_json::to_value(&records[1]).unwrap();
        assert_eq!(modern["brushRuntime"], "ooo-v1.3.0");
        assert_eq!(modern["colmapRuntime"], "colmap-4.2.1-runtime.3");
        assert!(modern.get("brushRelease").is_none() && modern.get("colmapRelease").is_none());
        let old: Vec<OldRun> = serde_json::from_slice(&json).unwrap();
        assert!(matches!(old[0].brush_release, Some(OldRelease::Brush120)));
        assert!(matches!(
            old[0].colmap_release,
            Some(OldRelease::Colmap421Runtime2)
        ));
        assert!(old[1].brush_release.is_none() && old[1].colmap_release.is_none());
        assert_eq!(old[1].brush_starts, 1);
        assert!(
            serde_json::from_str::<OldRun>(r#"{"brushRelease":"ooo-v1.3.0","brushStarts":1}"#)
                .is_err()
        );
    }

    #[test]
    fn brush_release_rejects_unrecognized_misplaced_or_conflicting_versions() {
        for invalid in [
            r#"{"brushRelease":"ooo-v1.3.0"}"#,
            r#"{"brushRuntime":"ooo-v1.2.0"}"#,
            r#"{"brushRuntime":"ooo-v1.3.1"}"#,
            r#"{"brushRelease":"ooo-v1.2.0","brushRuntime":"ooo-v1.3.0"}"#,
            r#"{"brushRuntime":"colmap-4.2.1-runtime.3"}"#,
            r#"{"colmapRuntime":"ooo-v1.3.0"}"#,
        ] {
            assert!(
                serde_json::from_str::<RunObservations>(invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn brush_release_observation_preserves_old_records_and_records_new_runtime() {
        let old_json = serde_json::json!({"brushRelease": "ooo-v1.1.0"});
        let mut observations: RunObservations = serde_json::from_value(old_json).unwrap();
        assert_eq!(
            serde_json::to_value(&observations).unwrap()["brushRelease"],
            "ooo-v1.1.0"
        );
        observations.apply(Fact::Release(EngineRelease::Brush120));
        assert_eq!(
            serde_json::to_value(&observations).unwrap()["brushRelease"],
            "ooo-v1.2.0"
        );
        observations.apply(Fact::Release(EngineRelease::Brush110));
        assert_eq!(
            serde_json::to_value(&observations).unwrap()["brushRelease"],
            "ooo-v1.1.0"
        );
    }
}
