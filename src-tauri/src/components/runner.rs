use super::{catalog, hardware, parameters, root, ACCESS};
use crate::{
    engines::EnginePaths,
    process::{ProcessManager, ProcessObserver, ProcessSpec},
    tasks::{Result, ServiceError},
};
use serde_json::{json, Value};
use std::{ffi::OsString, path::Path};

pub(crate) fn display_parameters(result: &Value) -> Value {
    let Some(id) = result["engine"]
        .as_str()
        .filter(|id| catalog::ENGINES.contains(id))
    else {
        return Value::Null;
    };
    let mut params = json!({});
    for k in parameters::schema(id).as_object().unwrap().keys() {
        let v = &result["actualParameters"][k];
        if v.is_boolean() || v.is_u64() {
            params[k] = v.clone();
        }
    }
    params
}

pub(crate) fn adapter_progress(line: &str) -> Option<(u64, u64)> {
    let value: Value = serde_json::from_str(line.strip_prefix("OOO_PROGRESS ")?).ok()?;
    let p = value["progress"].as_u64()?;
    (p <= 100).then_some((p, 100))
}

pub(crate) fn fingerprint(id: &str) -> Result<Value> {
    let packages = catalog::packages()?;
    let identity = |key| -> Result<Value> {
        let p = catalog::find(&packages, key)?;
        // A reused installation may come from a differently packaged archive.
        // Bind the artifact to what actually runs, not the latest download.
        if let Some(pin) = &p.payload_sha256 {
            return Ok(json!({"id":key,"version":p.version,"payloadSha256":pin}));
        }
        Ok(json!({"id":key,"version":p.version,"sha256":p.sha256,"indexSha256":p.index_sha256}))
    };
    Ok(json!({"engine":identity(id)?,"runtime":identity(catalog::RUNTIME)?}))
}

async fn admit(engines: &EnginePaths, id: &str, gpu: Option<&str>) -> Result<(u32, Option<Value>)> {
    let snapshot = hardware::inspect(engines, true).await;
    snapshot.check(catalog::RUNTIME, gpu).require()?;
    let ordinal = snapshot.check(id, gpu).require_cuda_ordinal()?;
    Ok((ordinal, snapshot.selected_hardware(gpu)))
}

pub(crate) async fn preflight_engine(
    engines: &EnginePaths,
    id: &str,
    raw: Option<&str>,
    gpu: Option<&str>,
) -> Result<Value> {
    let params = parameters::parse(id, raw)?;
    let _lease = ACCESS.try_read().map_err(|_| super::busy())?;
    admit(engines, id, gpu).await?;
    let packages = catalog::packages()?;
    let path = root()?;
    for name in [id, catalog::RUNTIME] {
        let p = catalog::find(&packages, name)?;
        let state = super::state(&path, p);
        if !state.installed {
            return Err(ServiceError::new(
                if state.invalid {
                    "COMPONENT_INVALID"
                } else {
                    "COMPONENT_MISSING"
                },
                format!("所需组件未就绪: {name}"),
            ));
        }
    }
    Ok(params)
}

fn environment(scratch: &Path, ordinal: u32) -> Result<Vec<(OsString, OsString)>> {
    let windows = std::env::var_os("SystemRoot")
        .ok_or_else(|| ServiceError::new("COMPONENT_UNSUPPORTED_PLATFORM", "无法确认系统目录"))?;
    let system = Path::new(&windows);
    let path = std::env::join_paths([system.join("System32"), system.to_owned()])
        .map_err(|_| ServiceError::new("COMPONENT_STORAGE", "系统路径不可用"))?;
    let temp = scratch.as_os_str().to_owned();
    Ok(vec![
        ("SystemRoot".into(), windows.clone()),
        ("WINDIR".into(), windows),
        ("PATH".into(), path),
        ("TEMP".into(), temp.clone()),
        ("TMP".into(), temp.clone()),
        ("USERPROFILE".into(), temp.clone()),
        ("TORCH_HOME".into(), temp.clone()),
        ("LOCALAPPDATA".into(), temp),
        ("CUDA_VISIBLE_DEVICES".into(), ordinal.to_string().into()),
        ("HF_HUB_OFFLINE".into(), "1".into()),
        ("TRANSFORMERS_OFFLINE".into(), "1".into()),
    ])
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_engine(
    engines: &EnginePaths,
    process: &ProcessManager,
    id: &str,
    raw: Option<&str>,
    gpu: Option<&str>,
    input: &Path,
    output: &Path,
    log: &Path,
    observer: Option<ProcessObserver>,
) -> Result<Value> {
    let params = parameters::parse(id, raw)?;
    let _lease = ACCESS.try_read().map_err(|_| super::busy())?;
    let (ordinal, hardware) = admit(engines, id, gpu).await?;
    let cancel = process.child_token();
    let packages = catalog::packages()?;
    let root = root()?;
    let runtime =
        super::verified(&root, catalog::find(&packages, catalog::RUNTIME)?, &cancel).await?;
    let component = super::verified(&root, catalog::find(&packages, id)?, &cancel).await?;
    let parent = output.parent().ok_or_else(invalid_result)?;
    let scratch = tempfile::Builder::new()
        .prefix(".extension-")
        .tempdir_in(parent)?;
    let request = scratch.path().join("request.json");
    let body = json!({"version":1,"engine":id,"parameters":params,"input":input,"output":output});
    tokio::fs::write(&request, body.to_string()).await?;
    let spec = ProcessSpec {
        executable: runtime.join("runtime/python.exe"),
        args: vec![
            "-I".into(),
            "-S".into(),
            "-B".into(),
            "-u".into(),
            "-X".into(),
            "utf8".into(),
            component.join("adapter/run.py").into_os_string(),
            request.into_os_string(),
        ],
        working_directory: Some(scratch.path().to_owned()),
        log_path: Some(log.to_owned()),
        observer,
    };
    let output_status =
        Box::pin(process.run_isolated(spec, &environment(scratch.path(), ordinal)?)).await?;
    if cancel.is_cancelled() {
        return Err(crate::error::SplatError::Cancelled.into());
    }
    if !output_status.success {
        return Err(ServiceError::new(
            "ENGINE_FAILED",
            format!(
                "{id} 未完成，退出码 {:?}。请查看引擎日志。",
                output_status.exit_code
            ),
        ));
    }
    let path = output.join("result.json");
    let meta = tokio::fs::symlink_metadata(&path)
        .await
        .map_err(|_| invalid_result())?;
    if !meta.is_file() || meta.len() > 65536 {
        return Err(invalid_result());
    }
    let mut response: Value =
        serde_json::from_slice(&tokio::fs::read(path).await?).map_err(|_| invalid_result())?;
    if response != json!({"version":1,"engine":id,"actualParameters":params}) {
        return Err(invalid_result());
    }
    response["device"] = json!({"id":gpu,"backend":"cuda","ordinal":ordinal,"hardware":hardware});
    response["componentIdentity"] = fingerprint(id)?;
    Ok(response)
}

fn invalid_result() -> ServiceError {
    ServiceError::new("INVALID_OUTPUT", "扩展引擎回执不完整或参数不符")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_display_known_fields_in_project_views() {
        let request = json!({"engine":"instantgs","actualParameters":{"iterations":999,"optPp":true,"whiteBackground":false,"path":"redact","--other":123}});
        assert_eq!(
            display_parameters(&request),
            json!({"iterations":999,"whiteBackground":false})
        );
        assert_eq!(
            adapter_progress(r#"OOO_PROGRESS {"progress":71}"#),
            Some((71, 100))
        );
        assert_eq!(adapter_progress(r#"OOO_PROGRESS {"progress":101}"#), None);
        assert_eq!(adapter_progress("unrelated"), None);
    }
}
