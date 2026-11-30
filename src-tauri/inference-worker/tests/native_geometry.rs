#![cfg(feature = "geometry-gpu")]
//! GPU acceptance tests are explicit and never part of a GPU-less CI run.
//! The same optimized binary runs the reference and accelerated algorithms.
use ooo_splat_inference::{
    geometry_core as core, geometry_gpu,
    geometry_job::{self as job, AdapterBinding, ComputeView, Operation, Request},
    Pinhole,
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

fn adapter() -> AdapterBinding {
    serde_json::from_str(
        &std::env::var("OOOSPLAT_GEOMETRY_GPU_TEST_ADAPTER")
            .expect("Explicit native GPU binding is required"),
    )
    .unwrap()
}
fn compare(cpu: &Request, gpu: &Request) {
    let token = CancellationToken::new();
    let started = Instant::now();
    let mut cpu_stats = job::Stats::default();
    let reference =
        job::execute_reference_observed(cpu, &token, |_, _| {}, &mut cpu_stats).unwrap();
    let cpu_ms = started.elapsed().as_millis();
    let started = Instant::now();
    let (actual, stats) =
        geometry_gpu::execute(gpu, &token, |_, _| {}).unwrap_or_else(|e| panic!("{e}"));
    let gpu_ms = started.elapsed().as_millis();
    println!(
        "{} cpu_ms={cpu_ms} gpu_ms={gpu_ms} stats={}",
        gpu.operation.name(),
        serde_json::to_string(&stats).unwrap()
    );
    assert_eq!(
        ooo_splat_inference::identity(&reference).unwrap(),
        ooo_splat_inference::identity(&actual).unwrap(),
        "exact output mismatch"
    );
    assert!(stats.dispatches > 0, "no real GPU dispatch");
    assert_eq!(stats.plan_sha256, cpu_stats.plan_sha256);
    assert_eq!(stats.guard_unverified, cpu_stats.guard_unverified);
    assert_eq!(stats.guard_vetoes, cpu_stats.guard_vetoes);
    assert!(
        stats.pairs > stats.corrected_pairs,
        "all pairs fell back to CPU"
    );
    assert!(stats.peak_buffer_bytes <= gpu.budget_bytes);
}
fn request(
    root: &Path,
    job_id: &str,
    views: Vec<ComputeView>,
    operation: Operation,
    budget: u64,
) -> Request {
    let request = Request {
        policy: None,
        version: job::VERSION,
        job_id: job_id.into(),
        resource_manifest: PathBuf::new(),
        resource_sha256: String::new(),
        project_root: root.to_owned(),
        dataset_relative: "dataset".into(),
        views,
        device: adapter(),
        budget_bytes: budget,
        operation,
    };
    fs::create_dir_all(request.directory().unwrap()).unwrap();
    request
}
fn id(n: u32) -> String {
    format!("00000000-0000-0000-0000-{n:012x}")
}
fn create_ply(path: &Path) -> u64 {
    let mut rows = Vec::new();
    for i in 0..4096 {
        let x = ((i % 32) as f32 - 15.5) * 0.05;
        let y = ((i / 32 % 32) as f32 - 15.5) * 0.04;
        let z = [0.8, 1.3, 1.95, 3.5][i / 1024];
        let s = [-4.5, -3.3, -6.0, -5.1][i % 4];
        rows.push([
            x,
            y,
            z,
            0.,
            0.,
            0.,
            0.,
            s,
            s - 0.5,
            s - 1.,
            1.,
            0.,
            0.1,
            0.3,
        ]);
    }
    // Near plane, distant scale and exact pixel thresholds.
    rows.push([
        0., 0., 1e-6, 0., 0., 0., 0., -20., -20., -20., 1., 0., 0., 0.,
    ]);
    rows.push([0., 0., 2., 0., 0., 0., 0., -15., -15., -15., 1., 0., 0., 0.]);
    rows.push([
        1e16, 1e16, 2., 0., 0., 0., 0., -3., -3., -3., 1., 0., 0., 0.,
    ]);
    let mut out = fs::File::create(path).unwrap();
    write!(
        out,
        "ply\nformat binary_little_endian 1.0\nelement vertex {}\n",
        rows.len()
    )
    .unwrap();
    for name in [
        "x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1", "scale_2",
        "rot_0", "rot_1", "rot_2", "rot_3",
    ] {
        writeln!(out, "property float {name}").unwrap();
    }
    writeln!(out, "end_header").unwrap();
    for row in &rows {
        for x in row {
            out.write_all(&x.to_le_bytes()).unwrap();
        }
    }
    rows.len() as u64
}

#[test]
#[ignore = "requires an explicitly selected native graphics adapter"]
fn native_fixture_parity() {
    native_fixture(35, None, false)
}

#[test]
#[ignore = "requires an explicitly selected native graphics adapter"]
fn native_erp_positive_ownership_and_veto_parity() {
    native_fixture(35, None, true)
}

#[test]
#[ignore = "requires an explicitly selected native graphics adapter"]
fn native_bounded_guard_parity() {
    native_fixture(
        79,
        Some(ooo_splat_inference::geometry_schedule::Policy::Bounded64V2),
        false,
    )
}

fn native_fixture(
    n: usize,
    policy: Option<ooo_splat_inference::geometry_schedule::Policy>,
    erp: bool,
) {
    let base = PathBuf::from(std::env::var_os("OOOSPLAT_GEOMETRY_GPU_TEST_ROOT").unwrap());
    fs::create_dir_all(&base).unwrap();
    let temp = tempfile::Builder::new()
        .prefix("native-fixture-")
        .tempdir_in(&base)
        .unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir_all(root.join("dataset/depths")).unwrap();
    let mut views = Vec::new();
    // Exercise more than one camera batch, identical/nearby cameras, unreliable
    // calibration, depth discontinuities, invalid/saturated pixels and offsets.
    for i in 0..n {
        let name = format!("view{i:02}.jpg");
        let mut view = core::View {
            name,
            camera: Pinhole {
                width: 97,
                height: 65,
                fx: 80.,
                fy: 82.,
                cx: 47.5,
                cy: 31.5,
            },
            rotation: core::quaternion_matrix([1., 0., 0., 0.]).unwrap(),
            center: [(i % 9) as f64 * 0.055 - 0.22, (i % 3) as f64 * 0.03, 0.],
        };
        if erp {
            let h = 0.5_f64.sqrt();
            let q = [
                [1., 0., 0., 0.],
                [0., 0., 1., 0.],
                [h, 0., h, 0.],
                [h, 0., -h, 0.],
                [h, h, 0., 0.],
                [h, -h, 0., 0.],
            ][i % 6];
            view.rotation = core::quaternion_matrix(q).unwrap();
            view.center = [(i / 6) as f64 * 0.08, 0., 0.];
            view.camera.fx = 46.;
            view.camera.fy = 30.;
        }
        let depth = core::Depth::from_fn(97, 65, |x, y| {
            image::Luma([if x < 2 || y < 2 {
                0
            } else if x > 93 {
                u16::MAX
            } else if x > 75 && y < 20 {
                50000
            } else {
                32000 + ((x + y) % 16) as u16
            }])
        });
        let path = root.join("dataset/depths").join(view.depth_name());
        depth.save(&path).unwrap();
        views.push(ComputeView::new(
            &view,
            core::Calibration {
                erp_parent: erp.then_some((i / 6) as u32),
                scale: 4.,
                confidence: if i == 34 { 0.1 } else { 0.9 },
                points: 100,
                coverage: 1.,
                check_error: None,
            },
            ooo_splat_inference::sha256(&path).unwrap(),
        ));
    }
    let with_policy = |mut request: Request| {
        request.policy = policy;
        request
    };
    compare(
        &with_policy(request(
            &root,
            &id(1),
            views.clone(),
            Operation::FreeSpace,
            job::MIN_BUDGET,
        )),
        &with_policy(request(
            &root,
            &id(2),
            views.clone(),
            Operation::FreeSpace,
            job::MIN_BUDGET,
        )),
    );
    let source = root.join("raw.ply");
    let count = create_ply(&source);
    let op = Operation::Votes {
        source_relative: "raw.ply".into(),
        source_sha256: ooo_splat_inference::sha256(&source).unwrap(),
        count,
        size: source.metadata().unwrap().len(),
    };
    compare(
        &with_policy(request(
            &root,
            &id(3),
            views.clone(),
            op.clone(),
            job::MIN_BUDGET,
        )),
        &with_policy(request(&root, &id(4), views, op, job::MIN_BUDGET)),
    );
}

/// Only compare old maps that actually exist and belong to the identical
/// frozen cameras/depths. An interrupted directory is NOT a cache receipt.
#[test]
#[ignore = "requires explicit old and new replay requests for the same real scene"]
fn real_free_space_sample_delta() {
    let read = |name| Request::read(Path::new(&std::env::var(name).unwrap())).unwrap();
    let a = read("OOOSPLAT_GEOMETRY_OLD_REQUEST");
    let b = read("OOOSPLAT_GEOMETRY_NEW_REQUEST");
    assert_eq!(
        ooo_splat_inference::identity(&a.views).unwrap(),
        ooo_splat_inference::identity(&b.views).unwrap()
    );
    assert!(a.policy.is_none() && b.policy.is_some());
    let a = a.inputs().unwrap();
    let b = b.inputs().unwrap();
    let available = (0..a.views.len())
        .filter(|&i| {
            let v = &a.views[i];
            a.calibration[&v.key()].confidence >= core::RELIABLE_CONFIDENCE
                && a.output.join(v.depth_name()).is_file()
        })
        .collect::<Vec<_>>();
    assert!(available.len() >= 16);
    let mut gained = 0;
    let mut lost = 0;
    let mut original = 0;
    let mut cells = 0;
    for t in 0..16 {
        let i = available[t * (available.len() - 1) / 15];
        let v = &a.views[i];
        let name = v.depth_name();
        let old = core::read_depth(&a.output.join(&name)).unwrap();
        let new = core::read_depth(&b.output.join(&name)).unwrap();
        let depth = core::read_depth(&a.dataset.join("depths").join(name)).unwrap();
        let grid = core::Grid::new(v, &depth, a.calibration[&v.key()]);
        assert_eq!(old.dimensions(), grid.raw.dimensions());
        assert_eq!(new.dimensions(), old.dimensions());
        for ((&x, &y), &z) in old.iter().zip(new.iter()).zip(grid.raw.iter()) {
            assert!(x == 0 || x == z);
            assert!(y == 0 || y == z);
            cells += 1;
            original += u64::from(x != 0);
            gained += u64::from(x == 0 && y != 0);
            lost += u64::from(x != 0 && y == 0);
        }
    }
    println!("validated_partial_maps={} sampled=16 cells={cells} old_supported={original} gained={gained} lost={lost}",available.len());
}

/// Requests are produced using the application's actual camera and raster
/// preparation on a read-only completed project. No full training is needed.
#[test]
#[ignore = "requires explicit isolated benchmark requests from the application"]
fn native_project_parity() {
    let root = PathBuf::from(std::env::var_os("OOOSPLAT_GEOMETRY_BENCHMARK_ROOT").unwrap());
    let replay = std::env::var("OOOSPLAT_GEOMETRY_BENCHMARK_REPLAY")
        .ok()
        .map(|v| v.parse::<u32>().unwrap())
        .unwrap_or(0);
    for (a, b) in [(1, 2), (3, 4), (5, 6)] {
        let path = |n| {
            root.join("work/geometry-compute")
                .join(id(n))
                .join("request.json")
        };
        if !path(a).exists() {
            continue;
        }
        let mut cpu = Request::read(&path(a)).unwrap();
        let mut gpu = Request::read(&path(b)).unwrap();
        if replay != 0 {
            cpu.job_id = id(a + replay);
            gpu.job_id = id(b + replay);
            fs::create_dir(cpu.directory().unwrap()).unwrap();
            fs::create_dir(gpu.directory().unwrap()).unwrap();
        }
        assert_eq!(gpu.device, adapter());
        compare(&cpu, &gpu);
    }
}

#[test]
#[ignore = "requires the explicitly built independent compute executable and benchmark inputs"]
fn native_worker_without_ort() {
    use ooo_splat_inference::{Asset, Resources};
    let root = PathBuf::from(std::env::var_os("OOOSPLAT_GEOMETRY_BENCHMARK_ROOT").unwrap());
    let worker = PathBuf::from(std::env::var_os("OOOSPLAT_GEOMETRY_WORKER_EXE").unwrap())
        .canonicalize()
        .unwrap();
    // A missing ORT runtime/model is deliberate: geometry mode must not load
    // inference assets or create an ORT session.
    let replay = std::env::var("OOOSPLAT_GEOMETRY_BENCHMARK_REPLAY")
        .ok()
        .map(|n| n.parse::<u32>().unwrap())
        .unwrap_or(0);
    let manifest = root.join(format!("compute-only-resources-{replay}.json"));
    let resources = Resources {
        version: ooo_splat_inference::PROTOCOL_VERSION,
        bundled: false,
        platform: std::env::consts::OS.into(),
        architecture: std::env::consts::ARCH.into(),
        worker: Asset {
            path: worker.clone(),
            sha256: ooo_splat_inference::sha256(&worker).unwrap(),
        },
        runtime: Asset {
            path: "not-present.dll".into(),
            sha256: String::new(),
        },
        runtime_version: "1.24.fixture".into(),
        brush_sha256: String::new(),
        models: Default::default(),
        runtime_libraries: vec![],
        cuda: false,
        directml: false,
        webgpu: None,
        geometry_compute_protocol: Some(job::VERSION),
    };
    let file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&manifest)
        .unwrap();
    serde_json::to_writer(file, &resources).unwrap();
    for (n, offset) in [(1, 200), (3, 200), (1, 300), (3, 300), (5, 300)] {
        let path = root
            .join("work/geometry-compute")
            .join(id(n))
            .join("request.json");
        let reference = Request::read(&path).unwrap();
        let mut request = reference.clone();
        request.job_id = id(n + offset + replay);
        request.resource_manifest = manifest.clone();
        request.resource_sha256 = ooo_splat_inference::sha256(&manifest).unwrap();
        let dir = request.directory().unwrap();
        fs::create_dir(&dir).unwrap();
        let path = dir.join("request.json");
        serde_json::to_writer(
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&path)
                .unwrap(),
            &request,
        )
        .unwrap();
        let start = Instant::now();
        let output = std::process::Command::new(&worker)
            .arg("--geometry-request")
            .arg(&path)
            .current_dir(&dir)
            .env_remove("ORT_DYLIB_PATH")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let receipt = job::verify_receipt(&request).unwrap();
        let inputs = reference.inputs().unwrap();
        let expected = match receipt.output {
            job::Output::FreeSpace { .. } => job::maps_output(&inputs).unwrap(),
            job::Output::Votes { maximum, count, .. } => {
                job::votes_output(&inputs, count, maximum).unwrap()
            }
        };
        assert_eq!(
            ooo_splat_inference::identity(&expected).unwrap(),
            ooo_splat_inference::identity(&receipt.output).unwrap()
        );
        println!(
            "independent worker {} wall_ms={} stats={}",
            request.operation.name(),
            start.elapsed().as_millis(),
            serde_json::to_string(&receipt.stats).unwrap()
        );
    }
}
