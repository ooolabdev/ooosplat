use super::{inventory, process, stage, Check, GEOMETRY_CHILD};
use ooo_splat_inference::{
    self as protocol, geometry_core as core, geometry_gpu,
    geometry_job::{self as job, AdapterBinding, ComputeView, Operation, Output, Request, Stats},
    geometry_schedule::Policy,
    identity, sha256, PhysicalAdapter, Pinhole,
};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};
use tokio_util::sync::CancellationToken;

const VIEWS: usize = 4;
const POINTS: u64 = 128;

// Mirror the application's private compute_fixture. Both implementations
// consume the same frozen cameras, 16-bit depths and binary PLY.
fn fixture(root: &Path) -> protocol::Result<(Vec<ComputeView>, Operation)> {
    let dir = root.join("dataset/depths");
    fs::create_dir_all(&dir)?;
    let mut views = Vec::new();
    for i in 0..VIEWS {
        let view = core::View {
            name: format!("view{i}.jpg"),
            camera: Pinhole {
                width: 97,
                height: 65,
                fx: 80.,
                fy: 82.,
                cx: 47.5,
                cy: 31.5,
            },
            rotation: core::quaternion_matrix([1., 0., 0., 0.])?,
            center: [i as f64 * 0.12 - 0.18, 0., 0.],
        };
        let path = dir.join(view.depth_name());
        core::Depth::from_fn(97, 65, |x, y| image::Luma([32000 + ((x + y) % 16) as u16]))
            .save(&path)?;
        views.push(ComputeView::new(
            &view,
            core::Calibration {
                erp_parent: None,
                scale: 4.,
                confidence: 0.9,
                points: 100,
                coverage: 1.,
                check_error: None,
            },
            sha256(&path)?,
        ));
    }
    let path = root.join("raw.ply");
    let mut ply = BufWriter::new(File::create_new(&path)?);
    writeln!(
        ply,
        "ply\nformat binary_little_endian 1.0\nelement vertex {POINTS}"
    )?;
    for field in [
        "x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1", "scale_2",
        "rot_0", "rot_1", "rot_2", "rot_3",
    ] {
        writeln!(ply, "property float {field}")?;
    }
    writeln!(ply, "end_header")?;
    for i in 0..POINTS {
        let row: [f32; 14] = [
            (i % 8) as f32 * 0.07 - 0.25,
            (i / 8 % 4) as f32 * 0.07 - 0.1,
            [0.8, 1.3, 1.95, 3.5][(i / 32) as usize],
            0.,
            0.,
            0.,
            0.,
            -4.5,
            -5.,
            -5.5,
            1.,
            0.,
            0.,
            0.,
        ];
        for value in row {
            ply.write_all(&value.to_le_bytes())?;
        }
    }
    ply.flush()?;
    drop(ply);
    Ok((
        views,
        Operation::Votes {
            source_relative: "raw.ply".into(),
            source_sha256: sha256(&path)?,
            count: POINTS,
            size: path.metadata()?.len(),
        },
    ))
}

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
            || req.device != binding(&gpu)
            || req.policy != Some(Policy::Bounded64V2)
            || req.views.len() != VIEWS
            || req.budget_bytes != job::MIN_BUDGET
            || !matches!(
                req.operation,
                Operation::FreeSpace | Operation::Votes { count: POINTS, .. }
            )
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

fn verify_progress(events: &[Value], operation: &Operation) -> Check<()> {
    let (total, staging) = match operation {
        Operation::FreeSpace => (VIEWS as u64, "stage_free_space_views"),
        Operation::Votes { count, .. } => (*count, "stage_vote_views"),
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
                let valid = match operation {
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
                if event["stage"] == staging && n == end && end == VIEWS as u64 {
                    staged = true;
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
    verify_progress(&events, &req.operation)?;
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
        || stats.uploaded_views == 0
        || stats.uploaded_view_bytes == 0
        || !(1..=req.budget_bytes).contains(&stats.peak_buffer_bytes)
    {
        return Err("no_metal_dispatch");
    }
    Ok(receipt)
}

fn compare(
    exe: &Path,
    root: &Path,
    views: &[ComputeView],
    operation: Operation,
    gpu: Option<&PhysicalAdapter>,
    item: &mut Value,
) -> Check<()> {
    let id = |n: u32| format!("00000000-0000-0000-0000-{n:012x}");
    let first = if matches!(operation, Operation::FreeSpace) {
        1
    } else {
        3
    };
    let mut req = Request {
        version: job::VERSION,
        policy: Some(Policy::Bounded64V2),
        job_id: id(first),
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
    };
    let cpu = stage(item, "cpu", |_| {
        let dir = req.directory().map_err(|_| "geometry_path")?;
        fs::create_dir_all(dir).map_err(|_| "geometry_path")?;
        let mut stats = Stats::default();
        let output =
            job::execute_reference_observed(&req, &CancellationToken::new(), |_, _| {}, &mut stats)
                .map_err(|_| "geometry_reference")?;
        Ok((output, stats))
    });
    let actual = stage(item, "metal", |out| {
        req.job_id = id(first + 1);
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
    let valid = match &actual.output {
        Output::FreeSpace { maps } => maps.len() == views.len(),
        Output::Votes { maximum, count, .. } => maximum.is_some() && *count == POINTS,
    };
    let exact = valid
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

pub(super) fn run(exe: &Path, gpu: Option<&PhysicalAdapter>, item: &mut Value) -> Check<()> {
    let temp = tempfile::tempdir().map_err(|_| "workspace")?;
    let root = temp.path().canonicalize().map_err(|_| "workspace")?;
    let data = stage(item, "fixture", |out| {
        out["views"] = json!(VIEWS);
        out["points"] = json!(POINTS);
        out["policy"] = json!(Policy::Bounded64V2);
        fixture(&root).map_err(|_| "geometry_fixture")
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
