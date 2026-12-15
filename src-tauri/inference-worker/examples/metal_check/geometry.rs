mod fixture;

use self::fixture::Fixture;
use super::{inventory, process, stage, Check, GEOMETRY_CHILD};
use ooo_splat_inference::{
    self as protocol, geometry_gpu,
    geometry_job::{self as job, AdapterBinding, ComputeView, Operation, Output, Request, Stats},
    geometry_schedule::Policy,
    identity, PhysicalAdapter,
};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Instant,
};
use tokio_util::sync::CancellationToken;

fn binding(gpu: &PhysicalAdapter) -> AdapterBinding {
    AdapterBinding {
        name: gpu.name.clone(),
        kind: "IntegratedGpu".into(),
        backend: "Metal".into(),
        vendor_id: gpu.vendor_id,
        device_id: gpu.device_id,
        pci_bus_id: None,
        registry_id: gpu.registry_id,
    }
}

// Run the same library entry point as tests/native_geometry.rs in a fresh
// copy of this example. No ORT assets or inference worker are needed here.
pub(super) fn child(path: &Path) -> ExitCode {
    let run = || -> protocol::Result<()> {
        let root = std::env::current_dir()?.canonicalize()?;
        let path = job::owned(&root, path.strip_prefix(&root)?)?;
        let req = Request::read(&path)?;
        let gpu = inventory().map_err(protocol::error)?;
        if req.project_root != root
            || req.job_id != job_id(&req.operation, true)
            || !req.resource_manifest.as_os_str().is_empty()
            || !req.resource_sha256.is_empty()
            || req.device != binding(&gpu)
            || req.policy != Some(Policy::Bounded64V2)
            || req.budget_bytes != job::MIN_BUDGET
            || !fixture::matches(&req)?
        {
            return Err(job::Fallback::AdapterUnconfirmed.into());
        }
        let (output, stats) =
            geometry_gpu::execute(&req, &CancellationToken::new(), |a, b| req.progress(a, b))?;
        req.seal(gpu.name, output, stats)?;
        Ok(())
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => match e.downcast_ref::<job::Fallback>() {
            Some(reason) => {
                eprintln!("{}", json!({"event": "geometryFallback", "reason": reason}));
                ExitCode::from(job::FALLBACK_EXIT as u8)
            }
            None => ExitCode::FAILURE,
        },
    }
}

fn work_units(req: &Request) -> u64 {
    match req.operation {
        Operation::FreeSpace => req.views.len() as u64,
        Operation::Votes { count, .. } => count,
    }
}

fn verify_progress(events: &[Value], req: &Request) -> Check<()> {
    let total = work_units(req);
    let staging = match req.operation {
        Operation::FreeSpace => "stage_free_space_views",
        Operation::Votes { .. } => "stage_vote_views",
    };
    let mut staged = false;
    let mut completed = 0;
    for event in events {
        let n = event["current"].as_u64().ok_or("geometry_event")?;
        let end = event["total"].as_u64().ok_or("geometry_event")?;
        if n > end || end == 0 || completed == total {
            return Err("geometry_event");
        }
        match event["event"].as_str() {
            Some("geometryActivity") => {
                let activity = event["stage"].as_str();
                let valid = match req.operation {
                    Operation::FreeSpace => matches!(
                        activity,
                        Some("stage_free_space_views" | "rank_free_space_candidates")
                    ),
                    Operation::Votes { .. } => matches!(
                        activity,
                        Some("group_gaussians" | "stage_vote_views" | "verify_omitted_surfaces")
                    ),
                };
                if !valid {
                    return Err("geometry_activity");
                }
                if event["stage"] == staging {
                    if end != req.views.len() as u64 {
                        return Err("geometry_activity");
                    }
                    staged |= n == end;
                }
            }
            Some("geometryProgress") if staged && end == total && n > completed => completed = n,
            _ => return Err("geometry_event"),
        }
    }
    if completed != total {
        return Err("geometry_incomplete");
    }
    Ok(())
}

fn dispatch(exe: &Path, req: &Request, item: &mut Value) -> Check<job::Receipt> {
    let dir = req.directory().map_err(|_| "geometry_path")?;
    fs::create_dir_all(&dir).map_err(|_| "geometry_path")?;
    let path = dir.join("request.json");
    let file = File::create_new(&path).map_err(|_| "request_create")?;
    serde_json::to_writer(file, req).map_err(|_| "request_write")?;
    let events = process::run(
        exe,
        GEOMETRY_CHILD,
        &path,
        &req.project_root,
        &req.job_id,
        item,
    )?;
    verify_progress(&events, req)?;
    // Re-read the actual rasters/vote records and bind the receipt to every
    // input, including our original registry ID, in the supervising process.
    let receipt = job::verify_receipt(req).map_err(|_| "geometry_receipt")?;
    let stats = &receipt.stats;
    item["backend"] = json!("Metal");
    item["dispatches"] = json!(stats.dispatches);
    item["pairs"] = json!(stats.pairs);
    item["correctedPairs"] = json!(stats.corrected_pairs);
    item["peakBufferBytes"] = json!(stats.peak_buffer_bytes);
    item["uploadedViews"] = json!(stats.uploaded_views);
    item["uploadedViewBytes"] = json!(stats.uploaded_view_bytes);
    item["decodedViews"] = json!(stats.decoded_views);
    item["maxCandidates"] = json!(stats.max_candidates);
    item["candidateLinks"] = json!(stats.candidate_links);
    item["guardPairs"] = json!(stats.guard_pairs);
    item["guardVetoes"] = json!(stats.guard_vetoes);
    item["guardUnverified"] = json!(stats.guard_unverified);
    item["computeMs"] = json!(stats.elapsed_ms);
    if stats.dispatches == 0
        || stats.pairs <= stats.corrected_pairs
        || matches!(req.operation, Operation::Votes { count, .. } if stats.pairs != count * req.views.len() as u64)
        || stats.uploaded_views == 0
        || stats.uploaded_view_bytes == 0
        || !(1..=req.budget_bytes).contains(&stats.peak_buffer_bytes)
    {
        return Err("no_metal_dispatch");
    }
    Ok(receipt)
}

fn valid_output(req: &Request, output: &Output) -> bool {
    match (&req.operation, output) {
        (Operation::FreeSpace, Output::FreeSpace { maps }) => maps.len() == req.views.len(),
        (
            Operation::Votes { count, .. },
            Output::Votes {
                count: actual,
                maximum: Some(max),
                ..
            },
        ) => actual == count && *max >= 2,
        _ => false,
    }
}

fn job_id(operation: &Operation, metal: bool) -> String {
    let n = match operation {
        Operation::FreeSpace => 1,
        Operation::Votes { .. } => 3,
    } + u32::from(metal);
    format!("00000000-0000-0000-0000-{n:012x}")
}

fn reference_request(root: &Path, views: &[ComputeView], operation: Operation) -> Request {
    Request {
        version: job::VERSION,
        policy: Some(Policy::Bounded64V2),
        job_id: job_id(&operation, false),
        resource_manifest: PathBuf::new(),
        resource_sha256: String::new(),
        project_root: root.to_owned(),
        dataset_relative: "dataset".into(),
        views: views.to_vec(),
        device: AdapterBinding {
            name: "CPU".into(),
            kind: "Cpu".into(),
            backend: "Reference".into(),
            vendor_id: 0,
            device_id: 0,
            pci_bus_id: None,
            registry_id: None,
        },
        budget_bytes: job::MIN_BUDGET,
        operation,
    }
}

fn compare(
    exe: &Path,
    root: &Path,
    views: &[ComputeView],
    operation: Operation,
    gpu: Option<&PhysicalAdapter>,
    item: &mut Value,
) -> Check<()> {
    let mut req = reference_request(root, views, operation);
    let cpu = stage(item, "cpu", |out| {
        let dir = req.directory().map_err(|_| "geometry_path")?;
        fs::create_dir_all(dir).map_err(|_| "geometry_path")?;
        let mut stats = Stats::default();
        let cancel = CancellationToken::new();
        let mut completed = (0, 0);
        // Match geometry_gpu::execute's elapsed_ms scope, from input checks
        // through scheduling, I/O and output validation. Metal also includes
        // device setup, transfers and CPU corrections. Neither time includes
        // process startup or sealing/verification of the Metal receipt.
        let start = Instant::now();
        let output = job::execute_reference_observed(
            &req,
            &cancel,
            |n, total| completed = (n, total),
            &mut stats,
        )
        .map_err(|_| "geometry_reference")?;
        out["computeMs"] = json!(start.elapsed().as_millis() as u64);
        let total = work_units(&req);
        if completed != (total, total)
            || stats.decoded_views != req.views.len() as u64
            || stats.candidate_links == 0
            || stats.plan_sha256.is_none()
            || !valid_output(&req, &output)
        {
            return Err("geometry_reference_incomplete");
        }
        Ok((output, stats))
    });
    let actual = stage(item, "metal", |out| {
        req.job_id = job_id(&req.operation, true);
        req.device = binding(gpu.ok_or("no_metal_device")?);
        dispatch(exe, &req, out)
    });
    let (reference, cpu) = cpu?;
    let actual = actual?;
    let stats = actual.stats;
    let same_plan = stats.plan_sha256.is_some()
        && stats.plan_sha256 == cpu.plan_sha256
        && stats.candidate_links == cpu.candidate_links
        && stats.max_candidates == cpu.max_candidates
        && stats.guard_pairs == cpu.guard_pairs
        && stats.guard_unverified == cpu.guard_unverified
        && stats.guard_vetoes == cpu.guard_vetoes;
    let exact = valid_output(&req, &actual.output)
        && identity(&reference).map_err(|_| "reference_hash")?
            == identity(&actual.output).map_err(|_| "geometry_hash")?;
    item["sameSchedule"] = json!(same_plan);
    item["exactOutput"] = json!(exact);
    if !same_plan {
        Err("geometry_schedule_mismatch")
    } else if !exact {
        Err("geometry_output_mismatch")
    } else {
        Ok(())
    }
}

fn check_fixture(
    sample: &Fixture,
    exe: &Path,
    gpu: Option<&PhysicalAdapter>,
    item: &mut Value,
) -> Check<()> {
    let temp = tempfile::tempdir().map_err(|_| "workspace")?;
    let root = temp.path().canonicalize().map_err(|_| "workspace")?;
    let data = stage(item, "fixture", |out| {
        out["views"] = json!(sample.views);
        out["points"] = json!(sample.points);
        out["width"] = json!(sample.camera.width);
        out["height"] = json!(sample.camera.height);
        out["policy"] = json!(Policy::Bounded64V2);
        sample.write(&root).map_err(|_| "geometry_fixture")
    });
    let free = stage(item, "freeSpace", |out| {
        let (views, _) = data.as_ref().map_err(|_| "fixture_failed")?;
        compare(exe, &root, views, Operation::FreeSpace, gpu, out)
    });
    let votes = stage(item, "votes", |out| {
        let (views, votes) = data.map_err(|_| "fixture_failed")?;
        compare(exe, &root, &views, votes, gpu, out)
    });
    temp.close().map_err(|_| "workspace_cleanup")?;
    free.and(votes)
}

pub(super) fn run(exe: &Path, gpu: Option<&PhysicalAdapter>, item: &mut Value) -> Check<()> {
    check_fixture(&fixture::SMOKE, exe, gpu, item)
}

pub(super) fn benchmark(exe: &Path, gpu: Option<&PhysicalAdapter>, item: &mut Value) -> Check<()> {
    check_fixture(&fixture::BENCHMARK, exe, gpu, item)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_fixtures_run_both_references_without_metal() {
        let exe = Path::new("unused");
        let mut smoke = json!({});
        let mut large = json!({});
        assert_eq!(run(exe, None, &mut smoke), Err("no_metal_device"));
        assert_eq!(benchmark(exe, None, &mut large), Err("no_metal_device"));
        for (result, views, points, width, height) in
            [(smoke, 4, 128, 97, 65), (large, 8, 65_536, 512, 320)]
        {
            let sample = &result["fixture"];
            assert_eq!(sample["status"], "PASS");
            assert_eq!(sample["views"], views);
            assert_eq!(sample["points"], points);
            assert_eq!(sample["width"], width);
            assert_eq!(sample["height"], height);
            assert_eq!(sample["policy"], "bounded64V2");
            for op in ["freeSpace", "votes"] {
                assert_eq!(result[op]["cpu"]["status"], "PASS");
                assert!(result[op]["cpu"]["computeMs"].is_u64());
                assert_eq!(result[op]["metal"]["code"], "no_metal_device");
                assert!(result[op].get("sameSchedule").is_none());
                assert!(result[op].get("exactOutput").is_none());
            }
        }
    }

    #[test]
    fn child_rejects_mixed_fixtures_and_progress_totals() {
        for sample in [fixture::SMOKE, fixture::BENCHMARK] {
            let temp = tempfile::tempdir().unwrap();
            let (views, votes) = sample.write(temp.path()).unwrap();
            let mut req = reference_request(temp.path(), &views, votes);
            assert!(fixture::matches(&req).unwrap());
            let mut events = [
                json!({"event":"geometryActivity","stage":"stage_vote_views",
                    "current":sample.views,"total":sample.views}),
                json!({"event":"geometryProgress","current":sample.points,"total":sample.points}),
            ];
            assert_eq!(verify_progress(&events, &req), Ok(()));
            events[0]["total"] = json!(sample.views + 1);
            assert!(verify_progress(&events, &req).is_err());
            if let Operation::Votes { count, .. } = &mut req.operation {
                *count = if *count == 128 { 65_536 } else { 128 };
            }
            assert!(!fixture::matches(&req).unwrap());
            req.operation = Operation::FreeSpace;
            assert!(fixture::matches(&req).unwrap());
            req.views[0].camera.width += 1;
            assert!(!fixture::matches(&req).unwrap());
        }
    }
}
