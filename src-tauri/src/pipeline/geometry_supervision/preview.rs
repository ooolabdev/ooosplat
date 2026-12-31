//! Display-only hints. No session, execution lock, device discovery, or
//! admission receipt. An assisted task must still pass require_admission.
use super::{
    development_manifest, inference, local_manifest, native_gpu_locked, native_provider,
    read_resource_manifest, NativePlatform, BUNDLED_MANIFEST,
};
use crate::engines::gpu_selection::{GpuInventory, SelectionConfidence};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
    time::Duration,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Target {
    Gpu,
    InferenceOnly,
    Unknown,
}

// Project only compatibility from the already enumerated devices. Never
// expose private PCI, registry, or adapter binding data to the webview.
pub(crate) fn targets(inventory: &GpuInventory) -> BTreeMap<String, Target> {
    inventory
        .devices
        .iter()
        .map(|device| {
            let target = if device.name.trim().is_empty()
                || device.selection_confidence == SelectionConfidence::Ordered
            {
                Target::Unknown
            } else if cfg!(windows) {
                if device
                    .geometry_adapter
                    .as_ref()
                    .is_some_and(|a| a.backend == "Vulkan")
                {
                    Target::Gpu
                } else {
                    Target::InferenceOnly
                }
            } else if NativePlatform::current().is_some_and(|p| p.target(device).is_some()) {
                Target::Gpu
            } else {
                Target::Unknown
            };
            (device.local_device_id.clone(), target)
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Provider {
    Gpu,
    Cpu,
    Runtime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum State {
    NotConfigured,
    Ready,
    Invalid,
    Deferred,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Preview {
    pub(crate) state: State,
    path: Option<PathBuf>,
    provider: Provider,
    gpu_compute: bool,
}

impl Preview {
    fn unavailable(state: State, path: Option<PathBuf>) -> Self {
        Self {
            state,
            path,
            provider: Provider::Runtime,
            gpu_compute: false,
        }
    }
}

fn check_file(path: &Path, expected: Option<u64>) -> inference::Result<()> {
    let meta = path.metadata()?;
    if !meta.is_file() || meta.len() == 0 || expected.is_some_and(|size| meta.len() != size) {
        return Err(inference::error("Missing or truncated geometry resource"));
    }
    Ok(())
}

fn inspect(manifest: &Path, brush: &Path) -> inference::Result<Preview> {
    let manifest = manifest.canonicalize()?;
    let root = manifest
        .parent()
        .ok_or_else(|| inference::error("Missing resource root"))?;
    // Reads only the bounded JSON and checks the bundled paths and platform.
    let resources = read_resource_manifest(&manifest)?;
    let model = resources
        .models
        .get(inference::MOGE2_MODEL_ID)
        .ok_or_else(|| inference::error("Missing MoGe-2 model"))?;
    let graph = model
        .graphs
        .get("geometry")
        .filter(|_| model.graphs.len() == 1)
        .ok_or_else(|| inference::error("Unexpected MoGe-2 graph"))?;
    let lock: serde_json::Value =
        serde_json::from_slice(include_bytes!("../../../../engines/inference-runtime.json"))?;
    let graph_size = lock["model"]["size"]
        .as_u64()
        .ok_or_else(|| inference::error("Missing MoGe-2 length"))?;
    #[cfg(feature = "e2e")]
    let simulated = crate::testing::enabled() && !crate::testing::bundled_geometry();
    #[cfg(not(feature = "e2e"))]
    let simulated = false;
    if !simulated && graph.sha256 != inference::MOGE2_SHA256 {
        return Err(inference::error("Unexpected MoGe-2 model identity"));
    }
    // read_resource_manifest has checked the installed manifest against the
    // embedded bytes. Never apply this build's lengths to a development pack.
    let installed = resources.bundled && development_manifest().is_none();
    let lengths: BTreeMap<PathBuf, u64> = if installed {
        serde_json::from_slice(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/inference-preview-lengths.json"
        )))?
    } else {
        BTreeMap::new()
    };
    check_file(brush, None)?;
    for asset in [&resources.worker, &resources.runtime, graph]
        .into_iter()
        .chain(resources.runtime_libraries.iter())
        .chain(resources.webgpu.iter().map(|web| &web.plugin))
        .chain(model.auxiliary.iter())
    {
        if !asset.path.is_absolute()
            && !asset
                .path
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(inference::error("Invalid geometry resource path"));
        }
        let expected = if asset.path == graph.path && !simulated {
            Some(graph_size)
        } else {
            lengths.get(&asset.path).copied()
        };
        check_file(&root.join(&asset.path), expected)?;
    }
    let provider = match resources.webgpu.as_ref() {
        None => Provider::Cpu,
        Some(_) if simulated => Provider::Gpu,
        Some(web) if !web.auto_bind || !installed => Provider::Runtime,
        Some(_) if cfg!(windows) => Provider::Gpu,
        Some(_) => {
            // Native acceleration also requires build provenance. Only small
            // embedded metadata is hashed, never a model or runtime binary.
            use sha2::{Digest, Sha256};
            let sha = format!("{:x}", Sha256::digest(BUNDLED_MANIFEST));
            if NativePlatform::current().is_some_and(|p| native_provider(p, &resources))
                && native_gpu_locked(&manifest, &resources, &sha)
            {
                Provider::Gpu
            } else {
                Provider::Cpu
            }
        }
    };
    Ok(Preview {
        state: State::Ready,
        path: Some(root.join(&graph.path)),
        provider,
        gpu_compute: inference::geometry_job::supports_views(
            resources.geometry_compute_protocol,
            true,
            true,
        ),
    })
}

// Allow time for IPC and rendering within the 300 ms display budget. A slow
// filesystem cannot hold up the form or collect a queue of blocking workers.
const PREVIEW_BUDGET: Duration = Duration::from_millis(220);

pub(crate) async fn check(brush: PathBuf) -> Preview {
    static READER: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let read = async {
        let permit = READER.acquire().await.ok()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let Some(manifest) = local_manifest(&brush) else {
                return Preview::unavailable(State::NotConfigured, None);
            };
            inspect(&manifest, &brush)
                .unwrap_or_else(|_| Preview::unavailable(State::Invalid, Some(manifest)))
        })
        .await
        .ok()
    };
    tokio::time::timeout(PREVIEW_BUDGET, read)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| Preview::unavailable(State::Deferred, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn size_check_is_not_a_content_receipt() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("runtime");
        assert!(check_file(&file, None).is_err());
        assert!(check_file(temp.path(), None).is_err());
        fs::write(&file, []).unwrap();
        assert!(check_file(&file, None).is_err());
        fs::write(&file, b"DLL").unwrap();
        assert!(check_file(&file, Some(4)).is_err());
        check_file(&file, Some(3)).unwrap();
        fs::write(&file, b"bad").unwrap();
        check_file(&file, Some(3)).unwrap();
        let asset = inference::Asset {
            path: "runtime".into(),
            sha256: "0".repeat(64),
        };
        assert!(inference::verified_asset(temp.path(), &asset).is_err());
    }

    #[test]
    fn cpu_metadata_uses_pinned_model_length_and_all_runtime_dependencies() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let manifest = root.join("resources.json");
        let brush = root.join("brush");
        let asset = |name: &str| serde_json::json!({"path":name,"sha256":"0".repeat(64)});
        let mut data = serde_json::json!({
            "version":inference::PROTOCOL_VERSION, "platform":std::env::consts::OS,
            "architecture":std::env::consts::ARCH, "runtimeVersion":"1.24.4",
            "worker":asset("worker"), "runtime":asset("runtime"), "brushSha256":"0".repeat(64),
            "runtimeLibraries":[asset("dep")],
            "models":{(inference::MOGE2_MODEL_ID):{
                "graphs":{"geometry":{"path":"graph", "sha256":inference::MOGE2_SHA256}},
                "auxiliary":[asset("model-auxiliary")]
            }}
        });
        fs::write(&manifest, data.to_string()).unwrap();
        // AUX is a reserved device name on Windows outside verbatim paths.
        let dependencies = ["worker", "runtime", "brush", "dep", "model-auxiliary"];
        for name in dependencies.into_iter().chain(["graph"]) {
            fs::write(root.join(name), b"x").unwrap();
        }
        assert!(inspect(&manifest, &brush).is_err());
        let graph = fs::OpenOptions::new()
            .write(true)
            .open(root.join("graph"))
            .unwrap();
        graph.set_len(419_411_850).unwrap();
        let preview = inspect(&manifest, &brush).unwrap();
        assert_eq!(preview.provider, Provider::Cpu);
        assert_eq!(preview.state, State::Ready);
        assert!(!preview.gpu_compute);
        for name in dependencies {
            fs::write(root.join(name), []).unwrap();
            assert!(inspect(&manifest, &brush).is_err(), "{name}");
            fs::write(root.join(name), b"x").unwrap();
        }
        data["models"][inference::MOGE2_MODEL_ID]["graphs"]["geometry"]["sha256"] =
            "f".repeat(64).into();
        fs::write(&manifest, data.to_string()).unwrap();
        assert!(inspect(&manifest, &brush).is_err());
    }

    #[test]
    #[ignore = "Requires the platform's installed build inputs; reads metadata only"]
    fn bundled_preview_latency() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../engines");
        let brush = root.join(if cfg!(windows) {
            "brush/brush_app.exe"
        } else if cfg!(target_os = "macos") {
            "macos/arm64/bin/brush_app"
        } else {
            "linux/brush/brush_app"
        });
        let manifest = root.join("inference/bundle/resources.json");
        let mut times = Vec::new();
        for _ in 0..100 {
            let now = std::time::Instant::now();
            let preview = inspect(&manifest, &brush).unwrap();
            times.push(now.elapsed());
            assert_eq!(preview.state, State::Ready);
            assert!(preview.gpu_compute);
            if cfg!(windows) {
                assert_eq!(preview.provider, Provider::Gpu);
            }
        }
        let first = times[0];
        times.sort();
        eprintln!(
            "MoGe resource metadata n=100 first={first:?} median={:?} p95={:?} max={:?}",
            times[49], times[94], times[99]
        );
        assert!(times[94] < PREVIEW_BUDGET);
    }
}
