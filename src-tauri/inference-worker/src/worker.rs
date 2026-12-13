//! Process-local inference runtime, shared by statically registered adapters.
use super::*;
use ort::{ep, session::Session};
use std::io::Write;

mod moge2;
mod probe;
mod webgpu;

struct NativeTrace {
    job: String,
    device: Device,
    probe: bool,
}

impl NativeTrace {
    fn call<T>(&self, stage: NativeStage, f: impl FnOnce() -> Result<T>) -> Result<T> {
        let emit = |phase| -> Result<()> {
            let event = NativeEvent {
                version: PROTOCOL_VERSION,
                event: if self.probe {
                    "probeNative"
                } else {
                    "mogeNative"
                },
                job_id: &self.job,
                device: self.device,
                stage,
                phase,
            };
            let mut out = io::stdout().lock();
            serde_json::to_writer(&mut out, &event)?;
            writeln!(out)?;
            out.flush()?;
            Ok(())
        };
        if self.probe {
            emit(NativePhase::Enter)?;
        }
        let result = f();
        if result.is_err() {
            emit(NativePhase::Failed)?;
        } else if self.probe {
            emit(NativePhase::Returned)?;
        }
        result
    }
}

pub struct Runtime {
    trace: NativeTrace,
    device: Device,
    webgpu: Option<webgpu::Backend>,
}

impl Runtime {
    fn new(request: &Request, resources: &Resources, probe: bool) -> Result<Self> {
        let root = request
            .resource_manifest
            .parent()
            .ok_or_else(|| error("Missing resource root"))?;
        if resources.bundled
            && resources.verify_asset(root, &resources.worker)?
                != std::env::current_exe()?.canonicalize()?
        {
            return Err(error("Installed inference worker identity mismatch"));
        }
        for asset in &resources.runtime_libraries {
            resources.verify_asset(root, asset)?;
        }
        let runtime = resources.verify_asset(root, &resources.runtime)?;
        // request.device remains the frozen map identity even after Dawn
        // reorders adapters. Only the validated local binding changes.
        let device = match (&request.webgpu_binding, request.device) {
            (None, device) => device,
            #[cfg(windows)]
            (Some(binding), Device::WebGpu { .. }) if binding.adapter_index < 16 => {
                Device::WebGpu {
                    index: binding.adapter_index,
                }
            }
            _ => return Err(error("Unexpected execution binding")),
        };
        let trace = NativeTrace {
            job: request.job_id.clone(),
            device,
            probe,
        };
        let backend = webgpu::initialize(request, resources, root, &runtime, &trace)?;
        match request.device {
            Device::Cuda { .. } if !resources.cuda => {
                return Err(error("Unverified CUDA provider"))
            }
            Device::DirectMl { .. } if !resources.directml => {
                return Err(error("Unverified DirectML provider"))
            }
            _ => {}
        }
        Ok(Self {
            device,
            webgpu: backend,
            trace,
        })
    }

    pub fn session(&self, graph: &Path) -> Result<Session> {
        let builder = Session::builder()?
            .with_parallel_execution(false)
            .map_err(|e| error(e.to_string()))?;
        let mut builder = match self.device {
            Device::Cpu => builder,
            Device::WebGpu { index } => {
                let backend = self
                    .webgpu
                    .as_ref()
                    .ok_or_else(|| error("Missing WebGPU binding"))?;
                return backend.session(builder, index, graph, &self.trace);
            }
            Device::Cuda { index } => builder
                .with_execution_providers([ep::CUDA::default()
                    .with_device_id(i32::try_from(index)?)
                    .build()
                    .error_on_failure()])
                .map_err(|e| error(e.to_string()))?,
            Device::DirectMl { index } => builder
                .with_memory_pattern(false)
                .map_err(|e| error(e.to_string()))?
                .with_execution_providers([ep::DirectML::default()
                    .with_device_id(i32::try_from(index)?)
                    .build()
                    .error_on_failure()])
                .map_err(|e| error(e.to_string()))?,
        };
        self.trace.call(
            NativeStage::Session,
            || Ok(builder.commit_from_file(graph)?),
        )
    }
}

/// A single job owns one runtime and can open any number of locked graphs.
/// New models get their own typed requests and adapter, not a second process manager.
fn read_request(path: &Path) -> Result<Request> {
    if path.metadata()?.len() > 64 * 1024 * 1024 {
        return Err(error("Oversized inference request"));
    }
    let request: Request = serde_json::from_reader(File::open(path)?)?;
    if request.version != PROTOCOL_VERSION
        || request.job_id.is_empty()
        || request.job_id.len() > 128
        || !request.input_root.is_absolute()
        || !request.output_root.is_absolute()
        || !request.resource_manifest.is_absolute()
        || sha256(&request.resource_manifest)? != request.resource_sha256
    {
        return Err(error("Invalid inference request identity"));
    }
    Ok(request)
}

pub fn run(path: &Path) -> Result<()> {
    let request = read_request(path)?;
    let resources = Resources::read(&request.resource_manifest)?;
    resources.expected_adapter(&request)?;
    let resource_root = request
        .resource_manifest
        .parent()
        .ok_or_else(|| error("Missing resource root"))?;
    let graphs = resources.verify_model(resource_root, &request.model_id)?;
    let input_root = request.input_root.canonicalize()?;
    std::fs::create_dir_all(&request.output_root)?;
    let output_root = request.output_root.canonicalize()?;
    if input_root == output_root
        || output_root.starts_with(&input_root)
        || input_root.starts_with(&output_root)
    {
        return Err(error("Inference output must be separate from inputs"));
    }
    let runtime = Runtime::new(&request, &resources, false)?;
    #[cfg(windows)]
    let qualification = if runtime.webgpu.is_some() {
        probe::run(&request, &runtime).map(|_| ())
    } else {
        Ok(())
    };
    #[cfg(not(windows))]
    let qualification: Result<()> = Ok(());
    let result = qualification
        .and_then(|()| run_model(&request, &graphs, &input_root, &output_root, &runtime));
    finish(runtime, result)
}

/// A tiny native MatMul qualifies the Dawn index without constructing a
/// 419 MB MoGe session on each candidate GPU. A real MoGe job still verifies
/// the chosen physical adapter and its first uncached image independently.
pub fn probe_webgpu(path: &Path) -> Result<()> {
    let request = read_request(path)?;
    let resources = Resources::read(&request.resource_manifest)?;
    let Device::WebGpu { .. } = request.device else {
        return Err(error("Invalid WebGPU probe device"));
    };
    if !resources.bundled
        || !resources.webgpu.as_ref().is_some_and(|p| p.auto_bind)
        || request.model_id != MOGE2_MODEL_ID
        || !matches!(&request.model, ModelRequest::Moge2 { images, .. } if images.is_empty())
    {
        return Err(error("Invalid bundled WebGPU probe request"));
    }
    resources
        .expected_adapter(&request)?
        .ok_or(GpuCompatibility::AdapterUnconfirmed)?;
    std::fs::create_dir_all(&request.output_root)?;
    let d3d12 = cfg!(windows)
        && resources
            .webgpu
            .as_ref()
            .and_then(|p| p.dawn_backend.as_deref())
            == Some("D3D12");
    let runtime = Runtime::new(&request, &resources, d3d12)?;
    let result = probe::run(&request, &runtime);
    let receipt = finish(runtime, result)?;
    println!("{receipt}");
    io::stdout().flush()?;
    Ok(())
}

fn finish<T>(runtime: Runtime, result: Result<T>) -> Result<T> {
    // Release every session before unregistering the plugin (particularly on
    // Windows, where waiting for DLL_PROCESS_DETACH can race Dawn teardown).
    if let Some(backend) = runtime.webgpu {
        if let Err(shutdown) = backend.close() {
            return match result {
                Ok(_) => Err(shutdown),
                // An unsafe teardown is operational, even if the original
                // issue would otherwise permit a fresh CPU process.
                Err(cause) => Err(error(format!(
                    "{cause}; WebGPU shutdown failed: {shutdown}"
                ))),
            };
        }
    }
    result
}

fn run_model(
    request: &Request,
    graphs: &std::collections::BTreeMap<String, PathBuf>,
    input_root: &Path,
    output_root: &Path,
    runtime: &Runtime,
) -> Result<()> {
    match &request.model {
        ModelRequest::Moge2 { images, normals } => {
            if request.model_id != MOGE2_MODEL_ID || images.is_empty() {
                return Err(error("Invalid MoGe-2 request"));
            }
            let mut seen = std::collections::HashSet::new();
            for image in images {
                relative_name(&image.name)?;
                if !image.camera.valid() || !seen.insert(&image.name) {
                    return Err(error("Invalid inference view"));
                }
            }
            let setup = std::time::Instant::now();
            let mut model = moge2::Moge2::new(
                runtime,
                graphs
                    .get("geometry")
                    .ok_or_else(|| error("Missing graph"))?,
            )?;
            eprintln!("moge_session_ms={}", setup.elapsed().as_millis());
            for (index, image) in images.iter().enumerate() {
                let identity = image_identity(request, image, *normals)?;
                if read_receipt(request, image, *normals)?.is_none() {
                    let source = input_root
                        .join(relative_name(&image.name)?)
                        .canonicalize()?;
                    if !source.starts_with(input_root) || sha256(&source)? != image.sha256 {
                        return Err(error("Inference source changed"));
                    }
                    let start = std::time::Instant::now();
                    #[cfg(windows)]
                    let before = runtime
                        .webgpu
                        .as_ref()
                        .map(|b| b.before_model())
                        .transpose()?
                        .flatten();
                    let maps = model
                        .predict(&source, image.camera, *normals, &runtime.trace)
                        .map_err(|e| webgpu::execution_error(request.device, e))?;
                    if let Some(backend) = &runtime.webgpu {
                        backend.verify_execution(
                            &mut model.session,
                            &request.job_id,
                            #[cfg(windows)]
                            before,
                        )?;
                    }
                    eprintln!("moge_prediction_ms={}", start.elapsed().as_millis());
                    if sha256(&source)? != image.sha256 {
                        return Err(error("Inference source changed during inference"));
                    }
                    let dest = output_root.join(&identity);
                    let temporary = output_root.join(format!(
                        "{identity}.partial-{}-{}",
                        std::process::id(),
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)?
                            .as_nanos()
                    ));
                    std::fs::create_dir(&temporary)?;
                    let depth_path = temporary.join("depth.png");
                    maps.depth.save(&depth_path)?;
                    std::fs::OpenOptions::new()
                        .write(true)
                        .open(&depth_path)?
                        .sync_all()?;
                    let depth = MapFile {
                        sha256: sha256(&depth_path)?,
                        width: maps.depth.width(),
                        height: maps.depth.height(),
                    };
                    let normal = if let Some(normals) = maps.normal {
                        let path = temporary.join("normal.png");
                        normals.save(&path)?;
                        std::fs::OpenOptions::new()
                            .write(true)
                            .open(&path)?
                            .sync_all()?;
                        Some(MapFile {
                            sha256: sha256(&path)?,
                            width: normals.width(),
                            height: normals.height(),
                        })
                    } else {
                        None
                    };
                    let receipt = ImageReceipt {
                        version: PROTOCOL_VERSION,
                        input_identity: identity.clone(),
                        depth,
                        normal,
                    };
                    let mut file = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(temporary.join("receipt.json"))?;
                    serde_json::to_writer(&mut file, &receipt)?;
                    file.flush()?;
                    file.sync_all()?;
                    drop(file);
                    if dest.exists() {
                        return Err(error("Inference receipt destination already exists"));
                    }
                    std::fs::rename(temporary, dest)?;
                }
                println!(
                    "{}",
                    serde_json::json!({"version":PROTOCOL_VERSION,"jobId":request.job_id,"event":"imageComplete","current":index+1,"total":images.len(),"mapIdentity":identity})
                );
                io::stdout().flush()?;
            }
        }
    }
    Ok(())
}
