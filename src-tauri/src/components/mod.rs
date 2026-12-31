//! Optional desktop engines. Only the embedded catalogue can name executable packages.
//! The profile stores a location, never an executable, URL or trust override.
mod actions;
mod catalog;
pub(crate) mod hardware;
mod maintenance;
#[cfg(all(test, windows, not(feature = "e2e"), not(ooosplat_native_qa)))]
mod native;
mod parameters;
pub(crate) fn validate_options(id: &str, raw: Option<&str>) -> crate::tasks::Result<()> {
    parameters::parse(id, raw).map(drop)
}
mod runner;
mod store;

pub(crate) use actions::{command, Action};
pub(crate) use catalog::{catalog_id, custom_materials, discovery};
pub(crate) use maintenance::import_mask_archive;
pub(crate) use runner::{
    adapter_progress, display_parameters, fingerprint, preflight_engine, run_engine,
};

use crate::{
    engines::EnginePaths,
    project::{catalog::app_data_root, manager::read_durable_json_bytes_sync},
    tasks::{Result, ServiceError},
};
use serde_json::Value;
use std::path::{Path, PathBuf};

static ACCESS: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

fn busy() -> ServiceError {
    ServiceError::new("COMPONENT_BUSY", "组件正在使用或维护中，请稍后重试")
}

fn storage() -> ServiceError {
    ServiceError::new("COMPONENT_STORAGE", "无法确认组件存储目录")
}

// Keep a failed deep check visible to the settings UI without rescanning
// several GiB of payload on each status poll. Never cache a successful check.
static DAMAGED: std::sync::Mutex<Vec<(PathBuf, String)>> = std::sync::Mutex::new(Vec::new());
fn forget_invalid(root: &Path, id: &str) {
    if let Ok(mut entries) = DAMAGED.lock() {
        entries.retain(|(path, key)| path != root || key != id);
    }
}
fn state(root: &Path, package: &store::Package) -> store::State {
    let mut hint = store::state(root, package);
    if DAMAGED.lock().is_ok_and(|entries| {
        entries
            .iter()
            .any(|(path, key)| path == root && key == &package.id)
    }) {
        hint.invalid = true;
        hint.installed = false;
    }
    hint
}
async fn verified(
    path: &Path,
    p: &store::Package,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<PathBuf> {
    let outcome = store::verify(path, p, cancel).await;
    match &outcome {
        Ok(_) => forget_invalid(path, &p.id),
        Err(e) if e.code == "COMPONENT_INVALID" => {
            if let Ok(mut entries) = DAMAGED.lock() {
                entries.retain(|(_, key)| key != &p.id);
                entries.push((path.to_owned(), p.id.clone()));
            }
        }
        _ => {}
    }
    outcome
}

fn validate_path(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(storage());
    }
    #[cfg(all(feature = "e2e", not(test)))]
    {
        let profile = crate::testing::data_root()?;
        crate::testing::validate_path(profile.parent().ok_or_else(storage)?, path)?;
    }
    #[cfg(ooosplat_native_qa)]
    {
        let profile = crate::native_qa::data();
        if !path.starts_with(profile.parent().ok_or_else(storage)?) {
            return Err(storage());
        }
    }
    Ok(())
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Location {
    root: PathBuf,
}

fn root() -> Result<PathBuf> {
    let data = app_data_root()?;
    let config = data.join("component-storage.json");
    let path = match read_durable_json_bytes_sync(&config) {
        Ok(bytes) => {
            serde_json::from_slice::<Location>(&bytes)
                .map_err(|_| storage())?
                .root
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => data.join("engine-components"),
        Err(_) => return Err(storage()),
    };
    validate_path(&path)?;
    Ok(path)
}

async fn snapshot(engines: &EnginePaths, refresh: bool) -> Result<Value> {
    let hardware = hardware::inspect(engines, refresh).await;
    Ok(catalog::list(
        &root()?,
        &hardware,
        &catalog::offline_packages()?,
        engines,
    ))
}

pub(crate) async fn public_catalog(engines: &EnginePaths) -> Result<Value> {
    let mut value = snapshot(engines, false).await?;
    let obj = value.as_object_mut().expect("component catalogue object");
    obj.remove("root");
    obj.remove("freeBytes");
    obj.remove("modelStorage");
    obj.remove("bundledDownload");
    obj.insert("customMaterials".into(), custom_materials());
    // Individual adapters and driver versions are for the local settings UI.
    for item in obj
        .get_mut("items")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(details) = item.get_mut("compatibility").and_then(Value::as_object_mut) {
            details.remove("detectedGpus");
        }
    }
    Ok(value)
}

#[tauri::command]
pub(crate) async fn component_catalog(app: tauri::AppHandle, refresh: bool) -> Result<Value> {
    snapshot(&crate::commands::paths_for_app(&app), refresh).await
}

#[tauri::command]
pub(crate) async fn open_component_share(
    app: tauri::AppHandle,
    service: tauri::State<'_, crate::updates::UpdateService>,
    id: String,
) -> Result<()> {
    use tauri_plugin_opener::OpenerExt;
    let packages = catalog::offline_packages()?;
    catalog::find(&packages, &id)?;
    // The catalogue may have been open longer than the GPU cache lifetime.
    let hw = hardware::inspect(
        &crate::commands::paths_for_app(&app),
        !catalog::MODELS.contains(&id.as_str()),
    )
    .await;
    hw.check(&id, None).require()?;
    if catalog::ENGINES.contains(&id.as_str()) {
        hw.check(catalog::RUNTIME, None).require()?;
    }
    // No URL, command line, or application selector comes from the webview.
    let share = service.cached_component_download().await.ok_or_else(|| {
        ServiceError::new(
            "COMPONENT_SHARE_UNAVAILABLE",
            "暂无匹配的组件分享，请检查应用更新",
        )
    })?;
    if cfg!(any(test, feature = "e2e", ooosplat_native_qa)) {
        return Err(ServiceError::new(
            "COMPONENT_SHARE_UNAVAILABLE",
            "测试环境不打开外部网页",
        ));
    }
    app.opener()
        .open_url(share.quark, None::<String>)
        .map_err(|_| ServiceError::new("COMPONENT_OPEN_FAILED", "无法打开系统浏览器"))
}

#[tauri::command]
pub(crate) async fn scan_component_packages(app: tauri::AppHandle, path: PathBuf) -> Result<Value> {
    maintenance::Lease::acquire(catalog::RUNTIME)?
        .scan(&app, &path)
        .await
}

#[tauri::command]
pub(crate) async fn import_component_packages(
    app: tauri::AppHandle,
    path: PathBuf,
    ids: Vec<String>,
    expected_root: PathBuf,
    transfers: tauri::State<'_, crate::mask_models::Transfers>,
) -> Result<Vec<String>> {
    let _models = if ids.iter().any(|id| catalog::MODELS.contains(&id.as_str())) {
        Some(transfers.reserve("batch").map_err(|_| busy())?)
    } else {
        None
    };
    maintenance::Lease::acquire(catalog::RUNTIME)?
        .import_batch(&app, &path, &ids, &expected_root)
        .await
}

#[tauri::command]
pub(crate) async fn manage_component(
    app: tauri::AppHandle,
    id: String,
    action: maintenance::Action,
    path: Option<PathBuf>,
) -> Result<()> {
    let lease = maintenance::Lease::acquire(&id)?;
    lease.run(&app, action, path.as_deref()).await
}

#[tauri::command]
pub(crate) async fn pause_component(id: String) -> Result<()> {
    maintenance::pause(&id)
}
