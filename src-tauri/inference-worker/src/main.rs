use std::path::PathBuf;

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [flag] if flag == "--help" => {
            println!("ooo-splat-inference --request <manifest.json> (protocol 1, MoGe-2, ONNX Runtime 1.24)\n--probe-webgpu <request.json> (bundled adapter binding)\n--geometry-request <request.json> (geometry-compute protocol 3)\n--geometry-capability <free.json> <votes.json> (isolated capability fixture)");
            Ok(())
        }
        [flag, path] if flag == "--request" => {
            ooo_splat_inference::worker::run(&PathBuf::from(path))
        }
        [flag, path] if flag == "--probe-webgpu" => {
            ooo_splat_inference::worker::probe_webgpu(&PathBuf::from(path))
        }
        [flag, path] if flag == "--geometry-request" => {
            ooo_splat_inference::geometry_gpu::run(&PathBuf::from(path))
        }
        [flag, free, votes] if flag == "--geometry-capability" => {
            ooo_splat_inference::geometry_gpu::run_capability(
                &PathBuf::from(free),
                &PathBuf::from(votes),
            )
        }
        _ => Err(ooo_splat_inference::error(
            "Invalid inference worker arguments",
        )),
    };
    if let Err(error) = result {
        if error
            .downcast_ref::<ooo_splat_inference::geometry_job::Fallback>()
            .is_some()
        {
            std::process::exit(ooo_splat_inference::geometry_job::FALLBACK_EXIT);
        }
        if let Some(reason) = error.downcast_ref::<ooo_splat_inference::GpuCompatibility>() {
            eprintln!(
                "{}",
                serde_json::json!({"event":"webgpuIncompatible","reason":reason})
            );
            std::process::exit(ooo_splat_inference::GPU_INCOMPATIBLE_EXIT);
        }
        eprintln!("inference_failed: {error}");
        std::process::exit(1);
    }
}
