use super::*;
use crate::engines::gpu_selection::{BrushDeviceKind, GpuDeviceOption, SelectionConfidence};
use ooo_splat_inference::PhysicalAdapter;

const CUDA_IDS: &[&str] = &["gpu-runtime", "flashsfm", "instantgs", "vggt-mu"];

#[test]
fn batch_import_rechecks_explicit_dependencies_and_never_counts_the_source_archive() {
    use crate::components::{catalog, maintenance::import_plan, store::Package};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("store");
    let packages: Vec<_> = CUDA_IDS
        .iter()
        .map(|&id| Package {
            id: id.into(),
            version: "1".into(),
            bytes: 10_000_000_000,
            installed_bytes: 10,
            sha256: "a".repeat(64),
            index_sha256: "b".repeat(64),
            payload_sha256: None,
            url: String::new(),
        })
        .collect();
    let good = machine(vec![card("nvidia", 0)]);
    let single = ["instantgs".to_owned()];
    assert_eq!(
        import_plan(&root, &packages, &single, false, &good)
            .unwrap_err()
            .code,
        "COMPONENT_MISSING"
    );
    assert_eq!(
        import_plan(&root, &packages, &single, true, &good)
            .unwrap()
            .len(),
        2
    );
    let ids = ["instantgs".into(), "gpu-runtime".into(), "flashsfm".into()];
    let plan = import_plan(&root, &packages, &ids, false, &good).unwrap();
    assert_eq!(
        plan.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        ["gpu-runtime", "flashsfm", "instantgs"]
    );
    assert_eq!(
        plan.iter().map(|p| catalog::required(p)).sum::<u64>(),
        3 * (32 * 1024 * 1024 + 10)
    );
    for bad in [
        vec![],
        vec!["gpu-runtime".into(), "gpu-runtime".into()],
        vec!["sam".into()],
    ] {
        assert_eq!(
            import_plan(&root, &packages, &bad, false, &good)
                .unwrap_err()
                .code,
            "INVALID_ARGUMENT"
        );
    }
    let mut gpu = card("other", 0);
    gpu.driver = Some("500.00".into());
    assert_eq!(
        import_plan(&root, &packages, &ids, false, &machine(vec![gpu]))
            .unwrap_err()
            .code,
        "COMPONENT_DRIVER_UNVALIDATED"
    );
    assert!(!root.exists());
}

#[tokio::test]
async fn offline_models_never_require_cuda_or_an_implicit_runtime() {
    use crate::components::{catalog, maintenance::batch_plan};
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().canonicalize().unwrap();
    let (store, models) = (path.join("store"), path.join("models"));
    let mut packages = catalog::offline_packages().unwrap();
    // A synthetic small payload for the disk admission checks.
    for p in &mut packages {
        p.installed_bytes = 1;
    }
    let cpu = machine(vec![]);
    let ids = vec!["sam".to_owned(), "dino".to_owned()];
    let plan = batch_plan(&store, &models, &packages, &ids, &cpu)
        .await
        .unwrap();
    assert_eq!(
        plan.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        catalog::MODELS
    );
    for invalid in [
        vec![],
        vec!["sam".into(), "sam".into()],
        vec!["other".into()],
    ] {
        assert_eq!(
            batch_plan(&store, &models, &packages, &invalid, &cpu)
                .await
                .unwrap_err()
                .code,
            "INVALID_ARGUMENT"
        );
    }
    let mut low = cpu;
    low.ram_bytes = Some(1);
    assert_eq!(
        batch_plan(&store, &models, &packages, &ids, &low)
            .await
            .unwrap_err()
            .code,
        "COMPONENT_RAM_INSUFFICIENT"
    );
    assert!(!store.exists() && !models.exists());
}

#[tokio::test]
#[ignore = "Needs six official local archives and 1 GiB temporary storage. No engine execution."]
async fn real_model_archives_install_and_reuse_without_gpu() {
    use crate::components::{
        catalog,
        maintenance::{batch_plan, import_files_at, import_mask_archive},
        store::offline::Folder,
    };
    use tokio_util::sync::CancellationToken;
    let source = std::path::PathBuf::from(std::env::var_os("OOOSPLAT_MASK_PACKAGES_QA").unwrap())
        .canonicalize()
        .unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().canonicalize().unwrap();
    let (root, models) = (path.join("engines"), path.join("models"));
    let pins = catalog::offline_packages().unwrap();
    assert_eq!(pins.len(), 6);
    let token = CancellationToken::new();
    let folder = Folder::open(&source).await.unwrap();
    for pin in &pins {
        folder.find(pin, &token, |_| {}).await.unwrap().unwrap();
    }
    let ids = vec!["sam".to_owned(), "dino".to_owned()];
    let cpu = machine(vec![]);
    let plan = batch_plan(&root, &models, &pins, &ids, &cpu).await.unwrap();
    assert_eq!(
        import_files_at(&root, Some(&models), &source, &plan, &token, |p, s, n| {
            if n == 0 {
                println!("{}: {}", p.id, s);
            }
        })
        .await
        .unwrap(),
        ids
    );
    assert!(!root.exists());
    assert!(batch_plan(&root, &models, &pins, &ids, &cpu)
        .await
        .unwrap()
        .is_empty());
    for id in &ids {
        assert!(crate::mask_models::installed_at(&models, id).await.unwrap());
    }
    scratch.close().unwrap();
    let single = tempfile::tempdir().unwrap();
    let dst = single.path().canonicalize().unwrap().join("models");
    assert!(import_mask_archive(&dst, "sam", &source, &token, |_, _| {})
        .await
        .unwrap());
    assert!(crate::mask_models::installed_at(&dst, "sam").await.unwrap());
    assert!(!crate::mask_models::installed_at(&dst, "dino")
        .await
        .unwrap());
    single.close().unwrap();
}

#[tokio::test]
#[ignore = "Requires a pinned local .ooc directory (no engine execution) and 6 GiB of temporary space"]
async fn real_offline_batch_and_reuse() {
    use crate::components::{
        catalog,
        maintenance::{import_files, import_plan},
        store,
    };
    use tokio_util::sync::CancellationToken;
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let cache = repo.join(".cache").canonicalize().unwrap();
    let source = std::path::PathBuf::from(std::env::var_os("OOOSPLAT_OFFLINE_BATCH_QA").unwrap())
        .canonicalize()
        .unwrap();
    // Large Windows builds can use a separate private temporary volume. Never
    // create installation files next to the supplied archives.
    let scratch = std::env::temp_dir().canonicalize().unwrap();
    assert!(source.starts_with(&cache) || source.starts_with(&scratch));
    let dir = tempfile::Builder::new()
        .prefix("qa-offline-")
        .tempdir_in(&scratch)
        .unwrap();
    let root = dir.path().join("store");
    let packages = catalog::packages().unwrap();
    let ids: Vec<_> = CUDA_IDS.iter().map(|&s| s.to_owned()).collect();
    let hw = machine(vec![card("validated", 0)]);
    let plan = import_plan(&root, &packages, &ids, false, &hw).unwrap();
    assert_eq!(plan.len(), 4);
    let token = CancellationToken::new();
    let results = import_files(&root, &source, &plan, &token, |p, stage, n| {
        if n == 0 {
            println!("{}: {}", p.id, stage);
        }
    })
    .await
    .unwrap();
    assert_eq!(results, catalog::OPTIONAL);
    for p in &packages {
        store::verify(&root, p, &token).await.unwrap();
        assert!(source.join(format!("{}.ooc", p.id)).exists());
    }
    assert!(import_plan(&root, &packages, &ids, false, &hw)
        .unwrap()
        .is_empty());
    dir.close().unwrap();
}

/// Read-only integration coverage for upgrades from an earlier OOC1 repack.
/// Never select the user's application data or start a real GPU process.
#[tokio::test]
#[ignore = "Requires an explicit, already installed pre-repack QA store under .cache"]
async fn existing_install_survives_notice_only_repack() {
    use crate::components::{catalog, maintenance::import_plan, store};
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let root = std::path::PathBuf::from(std::env::var_os("OOOSPLAT_REPACK_QA").unwrap())
        .canonicalize()
        .unwrap();
    assert!(root.starts_with(repo.join(".cache").canonicalize().unwrap()));
    assert!(root.ends_with("engine-components"));
    let packages = catalog::active_packages(&root).unwrap();
    assert_eq!(packages.len(), CUDA_IDS.len());
    let hw = machine(vec![card("validated", 0)]);
    let ids: Vec<_> = CUDA_IDS.iter().map(|&id| id.to_owned()).collect();
    let started = std::time::Instant::now();
    assert!(import_plan(&root, &packages, &ids, false, &hw)
        .unwrap()
        .is_empty());
    println!("Reused all four packages in {:?}", started.elapsed());
    let paths = EnginePaths::from_root(repo.join("engines"));
    let latest = catalog::packages().unwrap();
    let view = catalog::list(&root, &hw, &latest, &paths);
    let mut blackwell = card("next", 0);
    blackwell.compute_capability = Some("12.0".into());
    let upgraded = catalog::list(&root, &machine(vec![blackwell]), &latest, &paths);
    for p in packages {
        let row = view["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == p.id)
            .unwrap();
        assert_eq!(row["installed"], true, "{}", p.id);
        assert_eq!(row["invalid"], false, "{}", p.id);
        assert_eq!(row["usable"], true, "{}", p.id);
        let next = upgraded["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == p.id)
            .unwrap();
        assert_eq!(next["updateRequired"], catalog::original(&p));
        assert_eq!(next["invalid"], false);
        assert_eq!(next["usable"], !catalog::original(&p));
        let identity = crate::components::runner::fingerprint_at(&p.id, &root).unwrap();
        assert_eq!(
            identity["engine"]["payloadSha256"],
            p.payload_sha256.as_ref().unwrap().as_str()
        );
        let marker = root.join(&p.id).join("active.json");
        let old = std::fs::read(&marker).unwrap();
        let active: serde_json::Value = serde_json::from_slice(&old).unwrap();
        assert_eq!(active["version"], p.version);
        assert_ne!(active["indexSha256"], p.index_sha256);
        let status = store::state(&root, &p);
        assert!(status.installed && !status.invalid, "{}", p.id);
        store::verify(&root, &p, &tokio_util::sync::CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(std::fs::read(&marker).unwrap(), old);
        println!("Verified existing {}", p.id);
    }
}

fn card(id: &str, ordinal: u32) -> GpuDeviceOption {
    GpuDeviceOption {
        local_device_id: id.into(),
        name: "NVIDIA GeForce RTX 3060 Ti".into(),
        vendor: "NVIDIA".into(),
        device_kind: BrushDeviceKind::DiscreteGpu,
        adapter_index: 7,
        total_memory_mb: Some(8192),
        driver: Some("616.92".into()),
        compute_capability: Some("8.6".into()),
        colmap_compatible: true,
        colmap_gpu_index: Some(ordinal),
        recommended: false,
        selection_confidence: SelectionConfidence::PciIdentity,
        duplicate_model: true,
        geometry_adapter: None,
        physical: Some(PhysicalAdapter {
            vendor_id: 0x10de,
            pci_bus_id: format!("0000:{:02x}:00.0", ordinal + 1),
            luid: u64::from(ordinal) + 1,
            ..Default::default()
        }),
        legacy_ids: vec![],
    }
}

fn machine(devices: Vec<GpuDeviceOption>) -> Snapshot {
    Snapshot {
        platform: WINDOWS,
        ram_bytes: Some(16 << 30),
        inventory: Some(GpuInventory {
            devices,
            recommended_device_id: None,
            single_render_device: false,
        }),
    }
}

fn denied(report: Compatibility, state: &str, code: &str) {
    assert_eq!(report.state, state);
    assert_eq!(report.reason.as_deref(), Some(code));
    assert!(!report.allowed());
    assert_eq!(report.require().unwrap_err().code, code);
    assert_eq!(report.require_cuda_ordinal().unwrap_err().code, code);
    assert_eq!(report.cuda_ordinal, None);
}

#[tokio::test]
async fn passive_miss_does_not_even_run_the_synthetic_inventory_probe() {
    let root = tempfile::tempdir().unwrap();
    let paths = EnginePaths::from_root(root.path());
    let snapshot = inspect(&paths, false).await;
    assert!(snapshot.inventory.is_none());
    assert_eq!(root.path().read_dir().unwrap().count(), 0);
    let windows = Snapshot {
        platform: WINDOWS,
        ram_bytes: Some(16 << 30),
        ..snapshot
    };
    for id in CUDA_IDS {
        denied(windows.check(id, None), "unknown", "COMPONENT_GPU_UNKNOWN");
    }
}

#[test]
fn only_vggt_requires_colmap_on_the_same_cuda_adapter() {
    let mut direct = card("direct", 0);
    direct.colmap_compatible = false;
    let host = machine(vec![direct.clone()]);
    for id in ["gpu-runtime", "flashsfm", "instantgs"] {
        host.check(id, None).require().unwrap();
    }
    denied(
        host.check("vggt-mu", None),
        "unsupported",
        "COMPONENT_COLMAP_GPU_REQUIRED",
    );
    let mixed = machine(vec![direct, card("both", 1)]);
    assert_eq!(mixed.check("vggt-mu", None).compatible_gpus, ["both"]);
    let vggt = serde_json::to_value(mixed.check("vggt-mu", None)).unwrap();
    assert_eq!(
        vggt["detectedGpus"][0]["reason"],
        "COMPONENT_COLMAP_GPU_REQUIRED"
    );
    assert!(vggt["detectedGpus"][1]["reason"].is_null());
    let flash = serde_json::to_value(mixed.check("flashsfm", None)).unwrap();
    assert!(flash.get("detectedGpus").is_none());
    denied(
        mixed.check("vggt-mu", Some("direct")),
        "unsupported",
        "COMPONENT_COLMAP_GPU_REQUIRED",
    );
}

#[test]
fn profile_is_not_a_minimum_and_private_binding_never_enters_ipc() {
    let host = machine(vec![card("local", 2)]);
    for id in CUDA_IDS {
        let report = host.check(id, None);
        assert_eq!(report.require_cuda_ordinal().unwrap(), 2);
        let value = serde_json::to_value(&report).unwrap();
        assert_eq!(value["state"], "supported");
        assert_eq!(value["compatibleGpus"], json!(["local"]));
        assert!(value.get("detectedGpus").is_none());
        let req = &value["requirements"];
        assert!(req["cudaArchitectures"]
            .as_array()
            .unwrap()
            .contains(&json!("sm_86")));
        assert_eq!(req["validatedProfile"]["driver"], "616.92");
        assert_eq!(req["validatedProfile"]["vramMiB"], 8192);
        assert_eq!(req.get("minimumVramMiB"), Some(&Value::Null));
        assert_eq!(req.get("minimumDriver"), Some(&Value::Null));
        assert!(value.get("cudaOrdinal").is_none());
        assert!(!value.to_string().contains("0000:03:00.0"));
    }
    for platform in ["macos-aarch64", "linux-x86_64", "windows-aarch64"] {
        let other = Snapshot {
            platform,
            ..host.clone()
        };
        for id in CUDA_IDS {
            denied(
                other.check(id, None),
                "unsupported",
                "COMPONENT_UNSUPPORTED_PLATFORM",
            );
        }
    }
    denied(
        host.check("other", None),
        "unsupported",
        "COMPONENT_UNKNOWN",
    );
}

#[test]
fn diagnostics_follow_each_local_card_even_if_another_allows_installation() {
    let mut newer = card("newer", 4);
    newer.compute_capability = Some("13.0".into());
    newer.driver = Some("617.00".into());
    newer.total_memory_mb = Some(24 * 1024);
    let mut small = card("small", 3);
    small.total_memory_mb = Some(8191);
    let mut outdated = card("outdated", 2);
    outdated.driver = Some("616.91".into());
    let host = machine(vec![newer, card("validated", 1), small, outdated]);
    for id in CUDA_IDS {
        let report = host.check(id, None);
        assert!(report.allowed());
        assert_eq!(report.compatible_gpus, ["validated"]);
        let value = serde_json::to_value(&report).unwrap();
        assert_eq!(
            value["detectedGpus"],
            json!([
                {"localDeviceId":"newer","name":"RTX 3060 Ti","computeCapability":"13.0","driver":"617.00",
                    "vramMiB":24576,"reason":"COMPONENT_COMPUTE_UNSUPPORTED"},
                {"localDeviceId":"validated","name":"RTX 3060 Ti","computeCapability":"8.6","driver":"616.92",
                    "vramMiB":8192,"reason":null},
                {"localDeviceId":"small","name":"RTX 3060 Ti","computeCapability":"8.6","driver":"616.92",
                    "vramMiB":8191,"reason":"COMPONENT_VRAM_UNVALIDATED"},
                {"localDeviceId":"outdated","name":"RTX 3060 Ti","computeCapability":"8.6","driver":"616.91",
                    "vramMiB":8192,"reason":"COMPONENT_DRIVER_UNVALIDATED"},
            ])
        );
        denied(
            host.check(id, Some("newer")),
            "unsupported",
            "COMPONENT_COMPUTE_UNSUPPORTED",
        );
        assert_eq!(
            host.check(id, Some("validated"))
                .require_cuda_ordinal()
                .unwrap(),
            1
        );
    }
    for id in ["brush", "colmap", "sam", "dino", "moge"] {
        let value = serde_json::to_value(host.check(id, None)).unwrap();
        assert!(value.get("detectedGpus").is_none());
    }
}

#[test]
fn diagnostics_preserve_unknowns_without_echoing_private_probe_data() {
    let mut first = card("unknown", 2);
    first.compute_capability = Some(r"C:\private\probe.log".into());
    first.driver = Some("https://user:secret@example.invalid".into());
    first.total_memory_mb = Some(0);
    first.name = "private name".into();
    first.legacy_ids.push("legacy secret".into());
    let mut second = card("missing", 3);
    second.driver = Some("616.92.1".into());
    second.total_memory_mb = None;
    let report = machine(vec![first, second]).check("flashsfm", None);
    let value = serde_json::to_value(&report).unwrap();
    assert_eq!(
        value["detectedGpus"],
        json!([
            {"localDeviceId":"unknown","computeCapability":null,"driver":null,
                "vramMiB":null,"reason":"COMPONENT_COMPUTE_UNKNOWN"},
            {"localDeviceId":"missing","name":"RTX 3060 Ti","computeCapability":"8.6","driver":null,
                "vramMiB":null,"reason":"COMPONENT_DRIVER_UNKNOWN"},
        ])
    );
    let serialized = value.to_string();
    for private in [
        "private",
        "secret",
        "cudaOrdinal",
        "adapterIndex",
        "0000:03:00.0",
    ] {
        assert!(!serialized.contains(private));
    }
    denied(report, "unknown", "COMPONENT_COMPUTE_UNKNOWN");
}

#[test]
fn component_architectures_follow_the_actual_build_not_the_card_name() {
    for arch in ["7.5", "8.0", "8.6", "8.9", "9.0", "10.0", "12.0"] {
        let mut d = card("local", 0);
        d.compute_capability = Some(arch.into());
        let host = machine(vec![d]);
        for &id in CUDA_IDS {
            let report = host.check(id, None);
            assert_eq!(
                report.allowed(),
                arch != "7.5" || id != "instantgs",
                "{arch}: {id}"
            );
            assert_eq!(
                report.allowed(),
                report.requirements["computeCapabilities"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(arch))
            );
            if matches!(id, "flashsfm" | "instantgs") {
                assert_eq!(
                    host.cuda(None, id, true).allowed(),
                    matches!(arch, "8.6" | "8.9")
                );
            }
        }
    }
}

#[test]
fn neither_marketing_name_nor_a_higher_architecture_proves_support() {
    for (capability, state, code) in [
        (None, "unknown", "COMPONENT_COMPUTE_UNKNOWN"),
        (Some("N/A"), "unknown", "COMPONENT_COMPUTE_UNKNOWN"),
        (Some("7.0"), "unsupported", "COMPONENT_COMPUTE_UNSUPPORTED"),
        (Some("8.7"), "unsupported", "COMPONENT_COMPUTE_UNSUPPORTED"),
        (Some("12.9"), "unsupported", "COMPONENT_COMPUTE_UNSUPPORTED"),
    ] {
        let mut d = card("local", 0);
        d.compute_capability = capability.map(str::to_owned);
        denied(machine(vec![d]).check("flashsfm", None), state, code);
    }
    let mut amd = card("local", 0);
    amd.vendor = "AMD".into();
    amd.colmap_compatible = false;
    let host = machine(vec![amd]);
    denied(
        host.check("instantgs", None),
        "unsupported",
        "COMPONENT_NVIDIA_REQUIRED",
    );
    assert!(host.check("brush", Some("local")).allowed());
    let colmap = host.check("colmap", Some("local"));
    assert_eq!(colmap.state, "limited");
    assert!(colmap.allowed());
    colmap.require().unwrap();
}

#[test]
fn invalid_driver_data_unknown_vram_and_below_profile_values_fail_closed() {
    let run = |d| machine(vec![d]).check("gpu-runtime", None);
    for driver in [None, Some("unknown"), Some("616.92.1"), Some("617.000")] {
        let mut d = card("local", 0);
        d.driver = driver.map(str::to_owned);
        denied(run(d), "unknown", "COMPONENT_DRIVER_UNKNOWN");
    }
    let mut d = card("local", 0);
    d.driver = Some("616.91".into());
    denied(
        run(d.clone()),
        "unsupported",
        "COMPONENT_DRIVER_UNVALIDATED",
    );
    d.driver = Some("617.00".into());
    assert!(run(d.clone()).allowed());
    d.total_memory_mb = None;
    denied(run(d.clone()), "unknown", "COMPONENT_VRAM_UNKNOWN");
    d.total_memory_mb = Some(8191);
    denied(run(d), "unsupported", "COMPONENT_VRAM_UNVALIDATED");
}

#[test]
fn multi_card_install_and_execution_have_different_selection_requirements() {
    let mut old = card("old", 2);
    old.compute_capability = Some("7.0".into());
    let host = machine(vec![old, card("a", 1), card("b", 0)]);
    let aggregate = host.check("vggt-mu", None);
    assert_eq!(aggregate.compatible_gpus, ["a", "b"]);
    aggregate.require().unwrap();
    assert_eq!(
        aggregate.require_cuda_ordinal().unwrap_err().code,
        "GPU_SELECTION_REQUIRED"
    );
    for (id, ordinal) in [("a", 1), ("b", 0)] {
        let chosen = host.check("vggt-mu", Some(id));
        assert_eq!(chosen.require_cuda_ordinal().unwrap(), ordinal);
    }
    let incompatible = host.check("vggt-mu", Some("old"));
    assert_eq!(incompatible.compatible_gpus, ["a", "b"]);
    denied(incompatible, "unsupported", "COMPONENT_COMPUTE_UNSUPPORTED");
    denied(
        host.check("vggt-mu", Some("missing")),
        "unsupported",
        "GPU_SELECTION_UNAVAILABLE",
    );
}

#[test]
fn missing_or_ambiguous_binding_never_defaults_to_adapter_zero() {
    let mut unbound = card("a", 0);
    unbound.colmap_gpu_index = None;
    let mut unverified = card("a", 0);
    unverified.physical = None;
    let mut invalid = card("a", 0);
    invalid.physical.as_mut().unwrap().pci_bus_id = "N/A".into();
    for devices in [
        vec![unbound],
        vec![unverified],
        vec![invalid],
        vec![card("a", 0), card("b", 0)],
        vec![card("a", 1), card("a", 0)],
    ] {
        let report = machine(devices).check("flashsfm", None);
        assert!(report.compatible_gpus.is_empty());
        denied(report, "unknown", "COMPONENT_CUDA_BINDING_UNKNOWN");
    }
}

#[test]
fn saved_physical_alias_must_still_identify_one_device() {
    let mut first = card("one", 3);
    first.legacy_ids.push("previous".into());
    let mut second = card("two", 4);
    let host = machine(vec![second.clone(), first.clone()]);
    let report = host.check("instantgs", Some("previous"));
    assert_eq!(report.require_cuda_ordinal().unwrap(), 3);
    assert_eq!(report.compatible_gpus, ["two", "one"]);
    assert!(host.check("brush", Some("previous")).allowed());
    second.legacy_ids.push("previous".into());
    let mut ambiguous = machine(vec![first, second]);
    denied(
        ambiguous.check("instantgs", Some("previous")),
        "unsupported",
        "GPU_SELECTION_UNAVAILABLE",
    );
    ambiguous.ram_bytes = None;
    denied(
        ambiguous.check("instantgs", Some("one")),
        "unknown",
        "COMPONENT_RAM_UNKNOWN",
    );
}

#[test]
fn model_estimates_track_the_locks_and_keep_cpu_only_hosts_eligible() {
    let mut host = machine(vec![]);
    host.inventory = None;
    for platform in PLATFORMS {
        host.platform = platform;
        assert!(host.check("ffmpeg", None).allowed());
        assert!(host.check("colmap", None).allowed());
        for (id, bytes) in [
            ("sam", crate::mask_models::model_bytes("sam").unwrap()),
            ("dino", crate::mask_models::model_bytes("dino").unwrap()),
            ("moge", moge_bytes()),
        ] {
            host.ram_bytes = Some(bytes);
            let report = host.check(id, Some("unavailable"));
            assert!(report.allowed());
            assert!(report.compatible_gpus.is_empty());
            assert_eq!(report.requirements["ramEstimateBytes"], bytes);
            assert_eq!(report.requirements["cpuSupported"], true);
            assert!(report.requirements["minimumRamBytes"].is_null());
            host.ram_bytes = Some(bytes - 1);
            denied(
                host.check(id, None),
                "unsupported",
                "COMPONENT_RAM_INSUFFICIENT",
            );
            host.ram_bytes = None;
            denied(host.check(id, None), "unknown", "COMPONENT_RAM_UNKNOWN");
        }
    }
    host.platform = "macos-x86_64";
    denied(
        host.check("sam", None),
        "unsupported",
        "COMPONENT_UNSUPPORTED_PLATFORM",
    );
}

#[test]
fn disk_uses_the_nearest_existing_directory_without_creating_a_store() {
    let temp = tempfile::tempdir().unwrap();
    let nested = temp.path().join("missing").join("another");
    assert!(disk(&nested).is_some());
    assert!(!nested.exists());
    let file = temp.path().join("file");
    std::fs::write(&file, b"data").unwrap();
    assert!(disk(&file).is_some());
    assert!(disk(&file.join("invalid")).is_none());
}
