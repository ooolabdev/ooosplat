//! A small, self-contained ONNX MatMul used only for release adapter binding.
//! No external graph, Python or model weights are needed to enumerate devices.
use super::*;
use ort::value::Tensor;

const EDGE: usize = 512;

fn varint(mut value: usize, output: &mut Vec<u8>) {
    while value >= 128 {
        output.push((value as u8 & 127) | 128);
        value >>= 7;
    }
    output.push(value as u8);
}

fn number(output: &mut Vec<u8>, field: usize, value: usize) {
    varint(field << 3, output);
    varint(value, output);
}

fn bytes(output: &mut Vec<u8>, field: usize, value: &[u8]) {
    varint((field << 3) | 2, output);
    varint(value.len(), output);
    output.extend_from_slice(value);
}

fn tensor_info(name: &[u8]) -> Vec<u8> {
    let mut dim = Vec::new();
    number(&mut dim, 1, EDGE); // TensorShapeProto.Dimension.dim_value
    let mut shape = Vec::new();
    bytes(&mut shape, 1, &dim);
    bytes(&mut shape, 1, &dim);
    let mut tensor = Vec::new();
    number(&mut tensor, 1, 1); // FLOAT
    bytes(&mut tensor, 2, &shape);
    let mut ty = Vec::new();
    bytes(&mut ty, 1, &tensor);
    let mut info = Vec::new();
    bytes(&mut info, 1, name);
    bytes(&mut info, 2, &ty);
    info
}

fn graph() -> Vec<u8> {
    // MatMul(A, W) with a real runtime input and a 1 MiB initializer. The
    // initializer also lets native inventory observe device allocation at
    // session creation, before accepting any GPU work on this device.
    let mut weights = Vec::new();
    number(&mut weights, 1, EDGE);
    number(&mut weights, 1, EDGE);
    number(&mut weights, 2, 1); // TensorProto.data_type
    bytes(&mut weights, 8, b"W");
    let raw = 0.5f32.to_le_bytes().repeat(EDGE * EDGE);
    bytes(&mut weights, 9, &raw);
    let mut node = Vec::new();
    bytes(&mut node, 1, b"A");
    bytes(&mut node, 1, b"W");
    bytes(&mut node, 2, b"Y");
    bytes(&mut node, 4, b"MatMul");
    let mut graph = Vec::new();
    bytes(&mut graph, 1, &node);
    bytes(&mut graph, 2, b"ooosplat_adapter_probe");
    bytes(&mut graph, 5, &weights);
    bytes(&mut graph, 11, &tensor_info(b"A"));
    bytes(&mut graph, 12, &tensor_info(b"Y"));
    let mut opset = Vec::new();
    number(&mut opset, 2, 14);
    let mut model = Vec::new();
    number(&mut model, 1, 8); // ModelProto.ir_version
    bytes(&mut model, 2, b"OOOSplat");
    bytes(&mut model, 7, &graph);
    bytes(&mut model, 8, &opset);
    model
}

pub(super) fn run(request: &Request, runtime: &Runtime) -> Result<serde_json::Value> {
    let tmp = tempfile::Builder::new()
        .prefix("adapter-probe-")
        .tempdir_in(&request.output_root)?;
    let path = tmp.path().join("probe.onnx");
    std::fs::write(&path, graph())?;
    let mut session = runtime.session(&path)?;
    let input = Tensor::from_array(([EDGE, EDGE], vec![0.25f32; EDGE * EDGE]))?;
    #[cfg(windows)]
    let before =
        webgpu::physical::Snapshot::capture().ok_or(GpuCompatibility::AdapterUnconfirmed)?;
    {
        let outputs = runtime.trace.call(NativeStage::MatMul, || {
            session
                .run(ort::inputs!["A" => input])
                .map_err(|e| webgpu::execution_error(request.device, Box::new(e)))
        })?;
        let (shape, values) = outputs["Y"].try_extract_tensor::<f32>()?;
        if shape.as_ref() != [EDGE as i64, EDGE as i64]
            || values
                .iter()
                .any(|v| (*v - (EDGE as f32 * 0.125)).abs() > 0.001 || !v.is_finite())
        {
            return Err(error("WebGPU adapter probe produced invalid results"));
        }
    }
    let Device::WebGpu { index } = runtime.device else {
        return Err(error("Invalid probe device"));
    };
    runtime
        .webgpu
        .as_ref()
        .ok_or(GpuCompatibility::AdapterUnconfirmed)?
        .qualify(
            &mut session,
            &request.job_id,
            index,
            #[cfg(windows)]
            before,
            #[cfg(windows)]
            request.webgpu_binding.as_ref(),
        )
}
