//! Model-independent, content-bound geometry worker protocol. The output
//! directory belongs to one invocation; incomplete jobs cannot be resumed as
//! completed maps or votes.
use crate::{
    error, geometry_core as core, identity, relative_name, sha256, MapFile, Pinhole, Resources,
    Result,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{BufReader, Read, Write},
    path::{Component, Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

pub const VERSION: u32 = 1;
pub const STREAMING_CAPABILITY: u32 = 2;
pub const ERP_PARENT_CAPABILITY: u32 = 3;
pub fn supports_views(capability: Option<u32>, bounded: bool, erp: bool) -> bool {
    match capability {
        Some(ERP_PARENT_CAPABILITY) => true,
        Some(STREAMING_CAPABILITY) => !erp,
        Some(VERSION) => !bounded && !erp,
        _ => false,
    }
}
pub const FALLBACK_EXIT: i32 = 79;
pub const MAX_BUDGET: u64 = 256 * 1024 * 1024;
pub const MIN_BUDGET: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fallback {
    AdapterUnavailable,
    AdapterUnconfirmed,
    IncompatibleLimits,
    AllocationOom,
}
impl std::fmt::Display for Fallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Fallback {}

/// Private, ephemeral binding; never serialised into UI/telemetry responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdapterBinding {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub kind: String,
    pub backend: String,
    pub pci_bus_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_id: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputeView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erp_parent: Option<u32>,
    pub name: String,
    pub camera: Pinhole,
    pub rotation_bits: [[u64; 3]; 3],
    pub center_bits: [u64; 3],
    pub scale_bits: u64,
    pub confidence_bits: u64,
    pub depth_sha256: String,
}
impl ComputeView {
    pub fn new(view: &core::View, cal: core::Calibration, depth_sha256: String) -> Self {
        Self {
            erp_parent: cal.erp_parent,
            name: view.name.clone(),
            camera: view.camera,
            rotation_bits: view.rotation.map(|r| r.map(f64::to_bits)),
            center_bits: view.center.map(f64::to_bits),
            scale_bits: cal.scale.to_bits(),
            confidence_bits: cal.confidence.to_bits(),
            depth_sha256,
        }
    }
    fn unpack(&self) -> Result<(core::View, core::Calibration)> {
        relative_name(&self.name)?;
        let view = core::View {
            name: self.name.clone(),
            camera: self.camera,
            rotation: self.rotation_bits.map(|r| r.map(f64::from_bits)),
            center: self.center_bits.map(f64::from_bits),
        };
        let cal = core::Calibration {
            erp_parent: self.erp_parent,
            scale: f64::from_bits(self.scale_bits),
            confidence: f64::from_bits(self.confidence_bits),
            points: 0,
            coverage: 0.0,
            check_error: None,
        };
        if !view.camera.valid()
            || view
                .rotation
                .iter()
                .flatten()
                .chain(view.center.iter())
                .any(|n| !n.is_finite())
            || !core::calibration_valid(cal)
        {
            return Err(error("Invalid geometry compute camera or calibration"));
        }
        Ok((view, cal))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Operation {
    FreeSpace,
    Votes {
        source_relative: PathBuf,
        source_sha256: String,
        count: u64,
        size: u64,
    },
}
impl Operation {
    pub fn name(&self) -> &'static str {
        match self {
            Self::FreeSpace => "free_space",
            Self::Votes { .. } => "votes",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<crate::geometry_schedule::Policy>,
    pub job_id: String,
    pub resource_manifest: PathBuf,
    pub resource_sha256: String,
    pub project_root: PathBuf,
    pub dataset_relative: PathBuf,
    pub views: Vec<ComputeView>,
    pub device: AdapterBinding,
    pub budget_bytes: u64,
    pub operation: Operation,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Stats {
    pub plan_sha256: Option<String>,
    pub decoded_views: u64,
    pub uploaded_views: u64,
    pub uploaded_view_bytes: u64,
    pub max_candidates: usize,
    pub candidate_links: u64,
    pub guard_pairs: u64,
    pub guard_vetoes: u64,
    pub guard_unverified: u64,
    pub pairs: u64,
    pub corrected_pairs: u64,
    pub independent_corrections: u64,
    pub peak_buffer_bytes: u64,
    pub dispatches: u64,
    pub elapsed_ms: u64,
}
impl Stats {
    pub(crate) fn observe(&mut self, n: usize) {
        self.max_candidates = self.max_candidates.max(n);
        self.candidate_links += n as u64;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Output {
    FreeSpace {
        maps: BTreeMap<String, MapFile>,
    },
    Votes {
        maximum: Option<u32>,
        sha256: Option<String>,
        count: u64,
        bytes: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Receipt {
    pub version: u32,
    pub job_id: String,
    pub input_identity: String,
    pub adapter: String,
    pub output: Output,
    pub stats: Stats,
}

/// Refuse symlink/junction/reparse components and escape from the owned project.
pub fn owned(root: &Path, relative: &Path) -> Result<PathBuf> {
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(error("Invalid geometry compute path"));
    }
    let mut cursor = root.canonicalize()?;
    for c in relative.components() {
        cursor.push(c);
        match fs::symlink_metadata(&cursor) {
            Ok(m) => {
                #[cfg(windows)]
                let redirected = {
                    use std::os::windows::fs::MetadataExt;
                    m.file_type().is_symlink() || m.file_attributes() & 0x400 != 0
                };
                #[cfg(not(windows))]
                let redirected = m.file_type().is_symlink();
                if redirected {
                    return Err(error("Redirected geometry compute path"));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(root.join(relative))
}

pub struct Inputs {
    pub policy: Option<crate::geometry_schedule::Policy>,
    pub dataset: PathBuf,
    pub output: PathBuf,
    pub views: Vec<core::View>,
    pub calibration: BTreeMap<String, core::Calibration>,
    pub source: Option<PathBuf>,
}

impl Inputs {
    pub fn scene(&self) -> crate::geometry_schedule::Scene<'_> {
        crate::geometry_schedule::Scene {
            views: &self.views,
            cal: &self.calibration,
            dataset: &self.dataset,
            policy: self.policy,
            activity: None,
        }
    }
}
impl Request {
    pub fn read(path: &Path) -> Result<Self> {
        if path.metadata()?.len() > 32 * 1024 * 1024 {
            return Err(error("Geometry compute request too large"));
        }
        let request: Self = serde_json::from_reader(File::open(path)?)?;
        if request.directory()?.join("request.json").canonicalize()? != path.canonicalize()? {
            return Err(error("Geometry compute request outside job directory"));
        }
        Ok(request)
    }
    pub fn directory(&self) -> Result<PathBuf> {
        if self.version != VERSION
            || self.job_id.len() != 36
            || !self
                .job_id
                .bytes()
                .all(|c| c.is_ascii_hexdigit() || c == b'-')
        {
            return Err(error("Invalid geometry compute job identity"));
        }
        owned(
            &self.project_root,
            &Path::new("work/geometry-compute").join(&self.job_id),
        )
    }
    pub fn verify_worker(&self) -> Result<()> {
        if sha256(&self.resource_manifest)? != self.resource_sha256 {
            return Err(error("Geometry compute resources changed"));
        }
        let resources = Resources::read(&self.resource_manifest)?;
        if !supports_views(
            resources.geometry_compute_protocol,
            self.policy.is_some(),
            self.views.iter().any(|v| v.erp_parent.is_some()),
        ) {
            return Err(Fallback::AdapterUnavailable.into());
        }
        let worker = resources.verify_asset(
            self.resource_manifest
                .parent()
                .ok_or_else(|| error("Missing resource root"))?,
            &resources.worker,
        )?;
        if worker != std::env::current_exe()?.canonicalize()? {
            return Err(error("Geometry compute worker identity mismatch"));
        }
        Ok(())
    }
    pub fn inputs(&self) -> Result<Inputs> {
        if self.views.is_empty()
            || self.views.len() > 100_000
            || !(MIN_BUDGET..=MAX_BUDGET).contains(&self.budget_bytes)
        {
            return Err(error("Invalid geometry compute input size"));
        }
        let dataset = owned(&self.project_root, &self.dataset_relative)?;
        let output = owned(
            &self.project_root,
            &Path::new("work/geometry-compute")
                .join(&self.job_id)
                .join("output"),
        )?;
        let mut views = Vec::with_capacity(self.views.len());
        let mut calibration = BTreeMap::new();
        let mut paths = HashSet::new();
        for item in &self.views {
            let (view, cal) = item.unpack()?;
            let depth_relative = self.dataset_relative.join("depths").join(view.depth_name());
            let name = depth_relative.to_string_lossy().into_owned();
            #[cfg(windows)]
            let name = name.to_lowercase();
            if !paths.insert(name) || calibration.insert(view.key(), cal).is_some() {
                return Err(error("Duplicate geometry compute camera"));
            }
            let depth = owned(&self.project_root, &depth_relative)?;
            if sha256(&depth)? != item.depth_sha256 {
                return Err(error("Geometry compute depth identity mismatch"));
            }
            views.push(view);
        }
        let source = match &self.operation {
            Operation::FreeSpace => None,
            Operation::Votes {
                source_relative,
                source_sha256,
                count,
                size,
            } => {
                let path = owned(&self.project_root, source_relative)?;
                let (_, layout) = core::checked_layout(&path)?;
                if *count != layout.count
                    || *size != path.metadata()?.len()
                    || sha256(&path)? != *source_sha256
                {
                    return Err(error("Geometry compute Gaussian identity mismatch"));
                }
                Some(path)
            }
        };
        Ok(Inputs {
            policy: self.policy,
            dataset,
            output,
            views,
            calibration,
            source,
        })
    }
    pub fn progress(&self, current: u64, total: u64) {
        println!(
            "{}",
            serde_json::json!({
                "version": VERSION, "event": "geometryProgress", "jobId": self.job_id,
                "current": current, "total": total
            })
        );
    }
    pub fn seal(&self, adapter: String, output: Output, stats: Stats) -> Result<Receipt> {
        // Recheck inputs before sealing. A complete receipt, not exit code or
        // progress messages, is the evidence consumed by the application.
        self.inputs()?;
        let receipt = Receipt {
            version: VERSION,
            job_id: self.job_id.clone(),
            input_identity: identity(self)?,
            adapter,
            output,
            stats,
        };
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(self.directory()?.join("receipt.json"))?;
        serde_json::to_writer(&mut file, &receipt)?;
        file.flush()?;
        file.sync_all()?;
        Ok(receipt)
    }
}

pub fn maps_output(inputs: &Inputs) -> Result<Output> {
    let mut maps = BTreeMap::new();
    for view in &inputs.views {
        let path = owned(&inputs.output, &view.depth_name())?;
        let depth = core::read_depth(&path)?;
        let (width, height) = (
            view.camera.width.div_ceil(4),
            view.camera.height.div_ceil(4),
        );
        if depth.dimensions() != (width, height) {
            return Err(error("Invalid free-space output raster"));
        }
        maps.insert(
            view.name.clone(),
            MapFile {
                width,
                height,
                sha256: sha256(&path)?,
            },
        );
    }
    Ok(Output::FreeSpace { maps })
}

pub fn votes_output(inputs: &Inputs, count: u64, maximum: Option<u32>) -> Result<Output> {
    let (sha256, bytes) = if let Some(maximum) = maximum {
        let path = owned(&inputs.output, Path::new("votes.bin"))?;
        let bytes = path.metadata()?.len();
        if Some(bytes) != count.checked_mul(core::RECORD_BYTES as u64) {
            return Err(error("Invalid geometry vote output length"));
        }
        // Verify the exact record domain and maximum rather than just the hash.
        let reliable = inputs
            .calibration
            .values()
            .filter(|c| c.confidence >= core::RELIABLE_CONFIDENCE)
            .count() as u64;
        let mut reader = BufReader::new(File::open(&path)?);
        let mut actual = 0;
        for _ in 0..count {
            let mut bytes = [0; core::RECORD_BYTES];
            reader.read_exact(&mut bytes)?;
            let (vote, verified) = core::Votes::guarded(
                bytes,
                crate::geometry_schedule::record_version(inputs.policy),
            )?;
            if u64::from(vote.empty) + u64::from(vote.surface) > reliable
                || (vote.independent && vote.empty < 2)
                || (!verified && !vote.eligible(2))
                || (inputs.policy.is_some()
                    && vote.empty as usize > crate::geometry_schedule::LIMIT)
            {
                return Err(error("Invalid geometry vote record"));
            }
            if verified && vote.eligible(2) {
                actual = actual.max(vote.empty);
            }
        }
        if actual != maximum {
            return Err(error("Geometry vote maximum mismatch"));
        }
        (Some(crate::sha256(&path)?), bytes)
    } else {
        if core::multiple_reliable_sources(inputs.calibration.values()) {
            return Err(error("Geometry vote result unexpectedly absent"));
        }
        (None, 0)
    };
    Ok(Output::Votes {
        maximum,
        sha256,
        count,
        bytes,
    })
}

/// Revalidate the receipt and every output before installing any result.
pub fn verify_receipt(request: &Request) -> Result<Receipt> {
    let inputs = request.inputs()?;
    let path = owned(&request.directory()?, Path::new("receipt.json"))?;
    if path.metadata()?.len() > 32 * 1024 * 1024 {
        return Err(error("Geometry receipt too large"));
    }
    let receipt: Receipt = serde_json::from_reader(File::open(path)?)?;
    let reliable = inputs
        .calibration
        .values()
        .filter(|c| c.confidence >= core::RELIABLE_CONFIDENCE)
        .count() as u64;
    let expected_decodes = match &request.operation {
        Operation::FreeSpace => inputs.views.len() as u64,
        Operation::Votes { .. } if reliable < 2 => 0,
        Operation::Votes { .. } => reliable,
    };
    if receipt.version != VERSION
        || receipt.job_id != request.job_id
        || receipt.input_identity != identity(request)?
        || receipt.adapter != request.device.name
        || receipt.stats.peak_buffer_bytes > request.budget_bytes
        || (request.policy.is_some()
            && (receipt.stats.decoded_views != expected_decodes
                || receipt.stats.uploaded_views > reliable
                || receipt.stats.max_candidates > crate::geometry_schedule::LIMIT
                || (expected_decodes > 0
                    && !receipt.stats.plan_sha256.as_ref().is_some_and(|s| {
                        s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit())
                    }))))
    {
        return Err(error("Geometry compute receipt identity mismatch"));
    }
    let actual = match (&request.operation, &receipt.output) {
        (Operation::FreeSpace, Output::FreeSpace { .. }) => maps_output(&inputs)?,
        (Operation::Votes { count, .. }, Output::Votes { maximum, .. }) => {
            votes_output(&inputs, *count, *maximum)?
        }
        _ => return Err(error("Geometry compute receipt operation mismatch")),
    };
    if identity(&actual)? != identity(&receipt.output)? {
        return Err(error("Geometry compute output identity mismatch"));
    }
    Ok(receipt)
}

/// The E2E simulator and native parity tests use the real reference, not
/// fabricated successes. This is not a production GPU fallback protocol.
pub fn execute_reference(
    request: &Request,
    cancel: &CancellationToken,
    progress: impl FnMut(u64, u64),
) -> Result<Output> {
    execute_reference_observed(request, cancel, progress, &mut Stats::default())
}
pub fn execute_reference_observed(
    request: &Request,
    cancel: &CancellationToken,
    progress: impl FnMut(u64, u64),
    stats: &mut Stats,
) -> Result<Output> {
    let inputs = request.inputs()?;
    fs::create_dir(&inputs.output)?;
    use crate::geometry_schedule as sc;
    match &request.operation {
        Operation::FreeSpace => {
            sc::free(
                &inputs.scene(),
                &inputs.output,
                &mut sc::Cpu,
                cancel,
                progress,
                stats,
            )?;
            maps_output(&inputs)
        }
        Operation::Votes { count, .. } => {
            let maximum = sc::votes(
                &inputs.scene(),
                inputs.source.as_ref().unwrap(),
                &inputs.output.join("votes.bin"),
                &mut sc::Cpu,
                cancel,
                progress,
                stats,
                sc::GUARD_MAX,
            )?;
            votes_output(&inputs, *count, maximum)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_workers_are_compatible_only_for_their_supported_views() {
        assert!(!supports_views(Some(2), true, true));
        assert!(supports_views(Some(2), true, false));
        assert!(supports_views(Some(1), false, false));
        assert!(!supports_views(Some(1), true, false));
        assert!(supports_views(Some(3), true, true));
        assert!(!supports_views(None, false, true));
    }

    fn fixture() -> (tempfile::TempDir, Request) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        fs::create_dir_all(root.join("dataset/depths")).unwrap();
        let cal = core::Calibration {
            erp_parent: None,
            scale: 2.5,
            confidence: 0.99,
            points: 100,
            coverage: 1.0,
            check_error: None,
        };
        let views = (0..3)
            .map(|i| {
                let v = core::View {
                    name: format!("v{i}.jpg"),
                    camera: Pinhole {
                        width: 16,
                        height: 16,
                        fx: 15.,
                        fy: 15.,
                        cx: 7.5,
                        cy: 7.5,
                    },
                    rotation: core::quaternion_matrix([1., 0., 0., 0.]).unwrap(),
                    center: [i as f64 * 0.125, 0., 0.],
                };
                let file = root.join("dataset/depths").join(v.depth_name());
                core::Depth::from_pixel(16, 16, image::Luma([32000]))
                    .save(&file)
                    .unwrap();
                ComputeView::new(&v, cal, sha256(&file).unwrap())
            })
            .collect();
        let request = Request {
            policy: None,
            version: VERSION,
            job_id: "00000000-0000-0000-0000-000000000001".into(),
            resource_manifest: PathBuf::new(),
            resource_sha256: String::new(),
            project_root: root,
            dataset_relative: "dataset".into(),
            views,
            device: AdapterBinding {
                name: "fixture".into(),
                vendor_id: 1,
                device_id: 2,
                kind: "DiscreteGpu".into(),
                backend: "Vulkan".into(),
                pci_bus_id: None,
                registry_id: None,
            },
            budget_bytes: MIN_BUDGET,
            operation: Operation::FreeSpace,
        };
        fs::create_dir_all(request.directory().unwrap()).unwrap();
        (dir, request)
    }

    #[test]
    fn exact_camera_bits_safe_names_and_depth_identity() {
        let (_dir, request) = fixture();
        assert!(serde_json::to_value(&request.device)
            .unwrap()
            .get("registryId")
            .is_none());
        let mut copy: Request =
            serde_json::from_slice(&serde_json::to_vec(&request).unwrap()).unwrap();
        assert_eq!(identity(&request).unwrap(), identity(&copy).unwrap());
        assert!(copy.inputs().is_ok());
        copy.views[0].name = "../v0.jpg".into();
        assert!(copy.inputs().is_err());
        copy.views[0] = copy.views[1].clone();
        assert!(copy.inputs().is_err());
        let path = request.project_root.join("dataset/depths/v0.png");
        core::Depth::from_pixel(16, 16, image::Luma([31000]))
            .save(&path)
            .unwrap();
        assert!(request.inputs().is_err());
    }

    #[test]
    fn bounded_receipt_requires_real_schedule_evidence_and_one_decode_per_source() {
        let (_dir, mut request) = fixture();
        request.policy = Some(crate::geometry_schedule::Policy::Bounded64V2);
        let mut stats = Stats::default();
        let result =
            execute_reference_observed(&request, &CancellationToken::new(), |_, _| {}, &mut stats)
                .unwrap();
        request
            .seal(request.device.name.clone(), result, stats)
            .unwrap();
        let receipt = verify_receipt(&request).unwrap();
        let path = request.directory().unwrap().join("receipt.json");
        let saved = serde_json::to_value(receipt).unwrap();
        for (field, bad) in [
            ("planSha256", serde_json::Value::Null),
            ("maxCandidates", serde_json::json!(65)),
            ("decodedViews", serde_json::json!(0)),
            ("uploadedViews", serde_json::json!(request.views.len() + 1)),
        ] {
            let mut copy = saved.clone();
            copy["stats"][field] = bad;
            fs::write(&path, serde_json::to_vec(&copy).unwrap()).unwrap();
            assert!(verify_receipt(&request).is_err(), "{field}");
        }
    }

    #[test]
    fn receipt_requires_all_exact_outputs_and_a_new_job() {
        let (_dir, request) = fixture();
        let token = CancellationToken::new();
        assert!(verify_receipt(&request).is_err());
        let result = execute_reference(&request, &token, |_, _| {}).unwrap();
        request
            .seal(request.device.name.clone(), result, Stats::default())
            .unwrap();
        assert!(verify_receipt(&request).is_ok());
        assert!(execute_reference(&request, &token, |_, _| {}).is_err());
        let mut different = request.clone();
        different.budget_bytes += 1024;
        assert!(verify_receipt(&different).is_err());
        let output = request.directory().unwrap().join("output/v1.png");
        core::Depth::from_pixel(4, 4, image::Luma([1]))
            .save(&output)
            .unwrap();
        assert!(verify_receipt(&request).is_err());
    }

    #[test]
    fn missing_or_tampered_vote_records_are_not_completed_results() {
        let (_dir, request) = fixture();
        let inputs = request.inputs().unwrap();
        fs::create_dir(&inputs.output).unwrap();
        assert!(votes_output(&inputs, 2, None).is_err());
        assert!(votes_output(&inputs, 2, Some(0)).is_err());
        let path = inputs.output.join("votes.bin");
        let mut file = File::create(&path).unwrap();
        let good = core::Votes {
            empty: 2,
            surface: 0,
            independent: true,
        };
        file.write_all(&good.encode()).unwrap();
        file.write_all(&core::Votes::default().encode()).unwrap();
        drop(file);
        assert!(votes_output(&inputs, 2, Some(2)).is_ok());
        assert!(votes_output(&inputs, 2, Some(1)).is_err());
        assert!(votes_output(&inputs, 3, Some(2)).is_err());
        let mut data = fs::read(&path).unwrap();
        data[8] = 2;
        fs::write(&path, data).unwrap();
        assert!(votes_output(&inputs, 2, Some(2)).is_err());
    }
}
