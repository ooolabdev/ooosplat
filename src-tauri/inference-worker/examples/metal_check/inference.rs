use super::{maps, process, stage, Check};
use ooo_splat_inference::{
    geometry_job::owned, identity, image_identity, sha256, Device, ImageInput, ModelRequest,
    PhysicalAdapter, Request, Resources, MOGE2_MODEL_ID, PROTOCOL_VERSION,
};
use serde_json::{json, Value};
use std::{
    fs::File,
    path::{Path, PathBuf},
};

struct Bundle {
    manifest: PathBuf,
    digest: String,
    worker: PathBuf,
}

impl Bundle {
    fn open(root: &Path) -> Check<Self> {
        let manifest =
            owned(root, Path::new("bundle/resources.json")).map_err(|_| "bundle_path")?;
        if !manifest.is_file() {
            return Err("manifest_missing");
        }
        let dir = manifest.parent().ok_or("bundle_path")?;
        let assets = Resources::read(&manifest).map_err(|_| "manifest_invalid")?;
        let ep = assets.webgpu.as_ref().ok_or("webgpu_missing")?;
        if !assets.bundled
            || !ep.auto_bind
            || ep.dawn_backend.as_deref() != Some("Metal")
            || assets.worker.path != Path::new("runtime/ooo-splat-inference-webgpu")
            || assets.runtime.path != Path::new("runtime/libonnxruntime.1.24.4.dylib")
            || ep.plugin.path != Path::new("runtime/libonnxruntime_providers_webgpu.dylib")
            || !assets.runtime_libraries.is_empty()
        {
            return Err("metal_candidate_required");
        }
        let worker = assets
            .verify_asset(dir, &assets.worker)
            .map_err(|_| "worker_identity")?;
        assets
            .verify_asset(dir, &assets.runtime)
            .map_err(|_| "runtime_identity")?;
        assets
            .verify_asset(dir, &ep.plugin)
            .map_err(|_| "plugin_identity")?;
        assets
            .verify_model(dir, MOGE2_MODEL_ID)
            .map_err(|_| "model_identity")?;
        let digest = sha256(&manifest).map_err(|_| "manifest_hash")?;
        Ok(Self {
            manifest,
            digest,
            worker,
        })
    }

    fn request(
        &self,
        work: &Path,
        phase: &str,
        gpu: Option<&PhysicalAdapter>,
        image: Option<&ImageInput>,
    ) -> Check<Request> {
        // Metal allocation evidence requires exactly one Dawn adapter, so the
        // only possible index is zero. It is never used as physical proof.
        Ok(Request {
            version: PROTOCOL_VERSION,
            job_id: identity(&(work, phase)).map_err(|_| "job_identity")?,
            resource_manifest: self.manifest.clone(),
            resource_sha256: self.digest.clone(),
            model_id: MOGE2_MODEL_ID.into(),
            device: if gpu.is_some() {
                Device::WebGpu { index: 0 }
            } else {
                Device::Cpu
            },
            expected_adapter: gpu.map(|g| g.name.clone()),
            webgpu_binding: gpu.map(|g| g.binding(0)),
            input_root: work.join("images"),
            output_root: work.join(phase),
            model: ModelRequest::Moge2 {
                images: image.into_iter().cloned().collect(),
                normals: true,
            },
        })
    }

    fn execute(&self, req: &Request, flag: &str, item: &mut Value) -> Check<Vec<Value>> {
        let work = req.output_root.parent().ok_or("workspace")?;
        if req.output_root.try_exists().map_err(|_| "workspace")? {
            return Err("nonempty_output");
        }
        let path = work.join(format!("{}.json", req.job_id));
        let file = File::create_new(&path).map_err(|_| "request_create")?;
        serde_json::to_writer(file, req).map_err(|_| "request_write")?;
        process::run(&self.worker, flag, &path, work, &req.job_id, item)
    }
}

fn verify_gpu(req: &Request, event: &Value, name: &str, item: &mut Value) -> Check<()> {
    let binding = req.webgpu_binding.as_ref().ok_or("binding_missing")?;
    if req.device != (Device::WebGpu { index: 0 })
        || req.expected_adapter.is_none()
        || binding.adapter_index != 0
        || !binding.pci_bus_id.is_empty()
        || (binding.vendor_id, binding.device_id) != (0, 0)
    {
        return Err("binding_invalid");
    }
    let registry = binding
        .registry_id
        .filter(|&id| id > 0)
        .ok_or("binding_missing")?;
    if event["adapterRegistryId"].as_u64() != Some(registry)
        || event["adapter"].as_str() != req.expected_adapter.as_deref()
    {
        return Err("physical_device_mismatch");
    }
    let nodes = event["gpuComputeNodes"]
        .as_u64()
        .filter(|&n| n > 0)
        .ok_or("no_gpu_compute")?;
    if event
        != &json!({
            "version": PROTOCOL_VERSION, "event": name, "jobId": req.job_id,
            "provider": "WebGPU", "adapter": req.expected_adapter, "index": 0,
            "dawnBackend": "Metal", "dawnAdapterCount": 1,
            "bindingEvidence": "metalAllocation", "adapterRegistryId": registry,
            "gpuComputeNodes": nodes,
        })
    {
        return Err("metal_evidence_invalid");
    }
    item["provider"] = json!("WebGPU");
    item["dawnBackend"] = json!("Metal");
    item["dawnAdapterCount"] = json!(1);
    item["bindingEvidence"] = json!("metalAllocation");
    item["physicalDeviceVerified"] = json!(true);
    item["gpuComputeNodes"] = json!(nodes);
    Ok(())
}

fn verify_probe(req: &Request, events: &[Value], item: &mut Value) -> Check<()> {
    let mut events = events.iter();
    for stage in ["provider", "device", "session", "matMul"] {
        for phase in ["enter", "returned"] {
            let expected = json!({
                "version": PROTOCOL_VERSION, "jobId": req.job_id, "event": "probeNative",
                "device": req.device, "stage": stage, "phase": phase,
            });
            if events.next() != Some(&expected) {
                return Err("probe_stage_sequence");
            }
        }
    }
    let [receipt] = events.as_slice() else {
        return Err("probe_receipt_count");
    };
    verify_gpu(req, receipt, "adapterQualified", item)
}

fn verify_inference(
    req: &Request,
    image: &ImageInput,
    probe: Option<&Request>,
    events: &[Value],
    item: &mut Value,
) -> Check<()> {
    let completed = match (req.device, probe, events) {
        (Device::Cpu, None, [completed]) => completed,
        (Device::WebGpu { index: 0 }, Some(probe), [receipt, completed]) => {
            if probe.job_id == req.job_id
                || probe.webgpu_binding != req.webgpu_binding
                || probe.expected_adapter != req.expected_adapter
                || probe.resource_sha256 != req.resource_sha256
            {
                return Err("probe_model_mismatch");
            }
            verify_gpu(req, receipt, "backendVerified", item)?;
            completed
        }
        _ => return Err("inference_event_sequence"),
    };
    let map_id = image_identity(req, image, true).map_err(|_| "map_identity")?;
    if completed
        != &json!({
            "version": PROTOCOL_VERSION, "jobId": req.job_id, "event": "imageComplete",
            "current": 1, "total": 1, "mapIdentity": map_id,
        })
    {
        return Err("image_completion_invalid");
    }
    Ok(())
}

fn infer(
    bundle: &Bundle,
    req: &Request,
    image: &ImageInput,
    probe: Option<&Request>,
    item: &mut Value,
) -> Check<maps::Maps> {
    let events = bundle.execute(req, "--request", item)?;
    verify_inference(req, image, probe, &events, item)?;
    maps::read(req, image, item)
}

pub(super) fn run(root: &Path, gpu: Option<&PhysicalAdapter>, item: &mut Value) -> Check<()> {
    let temp = tempfile::tempdir().map_err(|_| "workspace")?;
    let work = temp.path().canonicalize().map_err(|_| "workspace")?;
    let bundle = stage(item, "resources", |_| Bundle::open(root));
    let sample = stage(item, "sample", |_| maps::sample(root, &work));
    let bundle = bundle.as_ref().map_err(|_| "resources_failed");
    let sample = sample.as_ref().map_err(|_| "sample_failed");
    let probe = stage(item, "probe", |out| {
        let gpu = gpu.ok_or("no_metal_device")?;
        let bundle = bundle?;
        let req = bundle.request(&work, "probe", Some(gpu), None)?;
        let events = bundle.execute(&req, "--probe-webgpu", out)?;
        verify_probe(&req, &events, out)?;
        Ok(req)
    });
    let cpu = stage(item, "cpu", |out| {
        let (bundle, sample) = (bundle?, sample?);
        let req = bundle.request(&work, "cpu", None, Some(sample))?;
        infer(bundle, &req, sample, None, out)
    });
    let gpu = stage(item, "gpu", |out| {
        let probe = probe.as_ref().map_err(|_| "probe_failed")?;
        let gpu = gpu.ok_or("no_metal_device")?;
        let (bundle, sample) = (bundle?, sample?);
        let req = bundle.request(&work, "gpu", Some(gpu), Some(sample))?;
        infer(bundle, &req, sample, Some(probe), out)
    });
    let comparison = stage(item, "parity", |out| {
        maps::compare(
            &cpu.map_err(|_| "cpu_failed")?,
            &gpu.map_err(|_| "gpu_failed")?,
            out,
        )
    });
    temp.close().map_err(|_| "workspace_cleanup")?;
    comparison
}

#[cfg(test)]
mod tests {
    use super::*;
    use ooo_splat_inference::Pinhole;

    #[test]
    fn distinct_probe_and_model_receipts_must_prove_the_same_metal_device() {
        let bundle = Bundle {
            manifest: "test/resources.json".into(),
            digest: "test".into(),
            worker: "worker".into(),
        };
        let gpu = PhysicalAdapter {
            name: "Apple M4".into(),
            registry_id: Some(956734987654321001u64),
            ..Default::default()
        };
        let image = ImageInput {
            name: "sample.png".into(),
            sha256: "pixels".into(),
            camera: Pinhole {
                width: 16,
                height: 16,
                fx: 16.,
                fy: 16.,
                cx: 8.,
                cy: 8.,
            },
        };
        let work = Path::new("test");
        let probe = bundle.request(work, "probe", Some(&gpu), None).unwrap();
        let model = bundle
            .request(work, "gpu", Some(&gpu), Some(&image))
            .unwrap();
        let receipt = |req: &Request, event: &str| {
            json!({
                "event": event, "version": 1, "jobId": req.job_id, "index": 0,
                "adapter": gpu.name, "provider": "WebGPU", "gpuComputeNodes": 17,
                "dawnAdapterCount": 1, "dawnBackend": "Metal",
                "bindingEvidence": "metalAllocation", "adapterRegistryId": gpu.registry_id,
            })
        };
        let mut stages = Vec::new();
        for stage in ["provider", "device", "session", "matMul"] {
            for phase in ["enter", "returned"] {
                stages.push(json!({
                    "version": 1, "jobId": probe.job_id, "event": "probeNative",
                    "device": probe.device, "stage": stage, "phase": phase,
                }));
            }
        }
        stages.push(receipt(&probe, "adapterQualified"));
        let mut item = json!({});
        verify_probe(&probe, &stages, &mut item).unwrap();
        stages.swap(2, 3);
        assert!(verify_probe(&probe, &stages, &mut item).is_err());
        let events = [
            receipt(&model, "backendVerified"),
            json!({"version": 1, "jobId": model.job_id, "event": "imageComplete",
                   "current": 1, "total": 1, "mapIdentity": image_identity(&model, &image, true).unwrap()}),
        ];
        verify_inference(&model, &image, Some(&probe), &events, &mut item).unwrap();
        let report = item.to_string();
        assert!(!report.contains("956734987654321001") && !report.contains(&model.job_id));
        assert!(verify_inference(&model, &image, Some(&model), &events, &mut item).is_err());
        assert!(verify_inference(&model, &image, Some(&probe), &events[1..], &mut item).is_err());
        for (key, value) in [
            ("provider", json!("CPU")),
            ("index", json!(1)),
            ("dawnBackend", json!("Vulkan")),
            ("dawnAdapterCount", json!(2)),
            ("adapterRegistryId", json!(956734987654321002u64)),
            ("bindingEvidence", json!("drmAllocation")),
            ("vendorId", json!(0)),
            ("gpuComputeNodes", json!(0)),
            ("gpuComputeNodes", json!(1.0)),
            ("jobId", json!(probe.job_id)),
            ("event", json!("adapterQualified")),
        ] {
            let mut bad = events.clone();
            bad[0][key] = value;
            assert!(
                verify_inference(&model, &image, Some(&probe), &bad, &mut item).is_err(),
                "{key}"
            );
        }
    }
}
