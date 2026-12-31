use super::store::offline::{Folder, Issue};
use super::{busy, catalog, hardware, root, storage, store, validate_path, Location, ACCESS};
use crate::{
    project::{catalog::app_data_root, manager::atomic_write_json},
    tasks::{Result, ServiceError},
};
use serde_json::json;
use std::{path::Path, sync::Mutex};
use tauri::Emitter;
use tokio_util::sync::CancellationToken;

#[derive(Copy, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Action {
    Install,
    Import,
    Remove,
    Cleanup,
    Move,
}

static TRANSFER: Mutex<Option<(String, CancellationToken)>> = Mutex::new(None);

pub(super) struct Lease {
    _access: tokio::sync::RwLockWriteGuard<'static, ()>,
    cancel: CancellationToken,
    id: String,
}

fn invalid() -> ServiceError {
    ServiceError::new("INVALID_ARGUMENT", "请选择可管理的组件和有效的操作")
}

pub(super) fn pause(id: &str) -> Result<()> {
    let slot = TRANSFER.lock().map_err(|_| busy())?;
    if let Some((_, token)) = slot.as_ref().filter(|(owner, _)| owner == id) {
        token.cancel();
        Ok(())
    } else {
        Err(invalid())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Ok(mut slot) = TRANSFER.lock() {
            *slot = None;
        }
    }
}

fn ensure_space(root: &Path, needed: u64) -> Result<()> {
    if needed != 0 && hardware::disk(root).ok_or_else(storage)? < needed {
        return Err(ServiceError::new("COMPONENT_SPACE", "组件目录可用空间不足"));
    }
    Ok(())
}

pub(super) fn import_plan<'a>(
    root: &Path,
    packages: &'a [store::Package],
    ids: &[String],
    include_dependency: bool,
    hw: &hardware::Snapshot,
) -> Result<Vec<&'a store::Package>> {
    if ids.is_empty() || ids.len() > catalog::OPTIONAL.len() {
        return Err(invalid());
    }
    let mut selected = std::collections::HashSet::new();
    for id in ids {
        if !catalog::OPTIONAL.contains(&id.as_str()) || !selected.insert(id.as_str()) {
            return Err(invalid());
        }
        hw.check(id, None).require()?;
        catalog::find(packages, id)?;
    }
    hw.check(catalog::RUNTIME, None).require()?;
    let runtime = catalog::find(packages, catalog::RUNTIME)?;
    if !super::state(root, runtime).installed && !selected.contains(catalog::RUNTIME) {
        // A batch must never silently install an unselected archive if the
        // shared runtime was removed after the user reviewed the list.
        if !include_dependency {
            return Err(package_error(runtime, Issue::Missing));
        }
        selected.insert(catalog::RUNTIME);
    }
    let mut plan = Vec::new();
    let mut required = 0u64;
    for key in catalog::OPTIONAL {
        if !selected.contains(*key) {
            continue;
        }
        let p = catalog::find(packages, key)?;
        let state = super::state(root, p);
        if state.installed && !state.invalid {
            continue;
        }
        required = required.saturating_add(catalog::required(p));
        plan.push(p);
    }
    ensure_space(root, required)?;
    Ok(plan)
}

pub(super) async fn batch_plan<'a>(
    root: &Path,
    model_root: &Path,
    packages: &'a [store::Package],
    ids: &[String],
    hw: &hardware::Snapshot,
) -> Result<Vec<&'a store::Package>> {
    if ids.is_empty() || ids.len() > catalog::OPTIONAL.len() + catalog::MODELS.len() {
        return Err(invalid());
    }
    let (models, engines): (Vec<_>, Vec<_>) = ids
        .iter()
        .cloned()
        .partition(|id| catalog::MODELS.contains(&id.as_str()));
    let mut plan = if engines.is_empty() {
        vec![]
    } else {
        import_plan(root, packages, &engines, false, hw)?
    };
    let engine_bytes = plan
        .iter()
        .map(|p| catalog::required(p))
        .fold(0u64, u64::saturating_add);
    let mut model_bytes = 0u64;
    for (i, id) in models.iter().enumerate() {
        if models[..i].contains(id) {
            return Err(invalid());
        }
        let p = catalog::find(packages, id)?;
        hw.check(id, None).require()?;
        if !crate::mask_models::installed_at(model_root, id)
            .await
            .map_err(|_| storage())?
        {
            model_bytes = model_bytes.saturating_add(catalog::required(p));
            plan.push(p);
        }
    }
    if model_bytes > 0 {
        let combined = engine_bytes > 0 && store::same_volume(root, model_root);
        let needed = model_bytes.saturating_add(if combined { engine_bytes } else { 0 });
        ensure_space(model_root, needed)?;
        if combined {
            ensure_space(root, needed)?;
        }
    }
    Ok(plan)
}

fn package_error(p: &store::Package, issue: Issue) -> ServiceError {
    let code = match issue {
        Issue::Missing => "COMPONENT_MISSING",
        Issue::Unreadable => "COMPONENT_STORAGE",
        _ => "COMPONENT_INVALID",
    };
    let mut error = ServiceError::new(code, format!("请检查 {}.ooc 是否为匹配的完整组件包", p.id));
    error.details = Some(json!({"packageId":p.id,"issue":issue}));
    error
}

// The original mask IPC retains its pause channel and raw-file fallback.
// A failed authentication is never treated as an absent archive.
pub(crate) async fn import_mask_archive(
    root: &Path,
    id: &str,
    source: &Path,
    cancel: &CancellationToken,
    progress: impl Fn(u64, u64) + Send + Sync,
) -> std::result::Result<bool, &'static str> {
    fn model_error(e: ServiceError) -> &'static str {
        match e.code.as_str() {
            "CANCELLED" => "paused",
            "COMPONENT_STORAGE" | "COMPONENT_FOLDER" => "storage",
            "COMPONENT_SPACE" => "space",
            "COMPONENT_BUSY" => "busy",
            _ => "invalid",
        }
    }
    validate_path(source).map_err(model_error)?;
    let packages = catalog::model_packages().map_err(model_error)?;
    let pkg = catalog::find(&packages, id).map_err(model_error)?;
    let folder = Folder::open(source).await.map_err(model_error)?;
    let file = match folder
        .find(pkg, cancel, |n| progress(n, pkg.bytes))
        .await
        .map_err(model_error)?
    {
        Ok(file) => file,
        Err(Issue::Missing) => return Ok(false),
        Err(Issue::Incomplete) => return Err("incompletePackage"),
        Err(Issue::Invalid) => return Err("invalidPackage"),
        Err(Issue::Unreadable) => return Err("unreadablePackage"),
    };
    if crate::mask_models::installed_at(root, id).await? {
        return Err("exists");
    }
    file.install_model(root, cancel)
        .await
        .map_err(model_error)?;
    Ok(true)
}

fn progress(app: &tauri::AppHandle, p: &store::Package, phase: &str, received: u64) {
    let _ = app.emit(
        "component-progress",
        json!({"id":p.id,"phase":phase,"received":received,"total":p.bytes}),
    );
}

// Both import commands authenticate the complete selection again at commit.
// Hold these exact handles through extraction, even across directory renames.
pub(super) async fn import_files(
    root: &Path,
    source: &Path,
    plan: &[&store::Package],
    cancel: &CancellationToken,
    report: impl Fn(&store::Package, &str, u64) + Send + Sync,
) -> Result<Vec<String>> {
    import_files_at(root, None, source, plan, cancel, report).await
}

pub(super) async fn import_files_at(
    root: &Path,
    model_root: Option<&Path>,
    source: &Path,
    plan: &[&store::Package],
    cancel: &CancellationToken,
    report: impl Fn(&store::Package, &str, u64) + Send + Sync,
) -> Result<Vec<String>> {
    let folder = Folder::open(source).await?;
    let mut archives = Vec::new();
    for &p in plan {
        report(p, "checking", 0);
        let file = folder
            .find(p, cancel, |bytes| report(p, "checking", bytes))
            .await?
            .map_err(|issue| package_error(p, issue))?;
        archives.push(file);
    }
    let mut completed: Vec<String> = Vec::new();
    for file in archives {
        let p = file.package;
        report(p, "installing", 0);
        let is_model = catalog::MODELS.contains(&p.id.as_str());
        let result = if is_model {
            file.install_model(model_root.ok_or_else(storage)?, cancel)
                .await
        } else {
            file.install(root, cancel).await
        };
        result.map_err(|mut e| {
            e.details = Some(json!({"packageId":p.id, "completed":completed}));
            e
        })?;
        if !is_model {
            super::forget_invalid(root, &p.id);
        }
        completed.push(p.id.clone());
        report(p, "done", p.bytes);
    }
    Ok(completed)
}

impl Lease {
    pub(super) async fn scan(
        self,
        app: &tauri::AppHandle,
        source: &Path,
    ) -> Result<serde_json::Value> {
        validate_path(source)?;
        let engines = crate::commands::paths_for_app(app);
        let root = root()?;
        let packages = catalog::offline_packages()?;
        let model_root = crate::mask_models::root().map_err(|_| storage())?;
        let folder = Folder::open(source).await?;
        let check_gpu = catalog::OPTIONAL.iter().any(|id| folder.contains(id));
        let hw = hardware::inspect(&engines, check_gpu).await;
        let mut files = Vec::new();
        for &id in catalog::OPTIONAL.iter().chain(catalog::MODELS) {
            let Ok(p) = catalog::find(&packages, id) else {
                continue;
            };
            if !hw.check(id, None).allowed() {
                files.push(json!({"id":id,"status":"blocked"}));
                continue;
            }
            let installed = if catalog::MODELS.contains(&id) {
                crate::mask_models::installed_at(&model_root, id)
                    .await
                    .map_err(|_| storage())?
            } else {
                super::state(&root, p).installed
            };
            if installed {
                files.push(json!({"id":id,"status":"installed"}));
            } else {
                progress(app, p, "scanning", 0);
                let entry = match folder
                    .find(p, &self.cancel, |n| progress(app, p, "scanning", n))
                    .await?
                {
                    Ok(file) => json!({"id":id,"status":"ready","file":file.name}),
                    Err(status) => json!({"id":id,"status":status}),
                };
                files.push(entry);
            }
        }
        Ok(json!({"catalog":catalog::list(&root,&hw,&packages,&engines),"files":files}))
    }

    pub(super) async fn import_batch(
        self,
        app: &tauri::AppHandle,
        source: &Path,
        ids: &[String],
        expected_root: &Path,
    ) -> Result<Vec<String>> {
        validate_path(source)?;
        let root = root()?;
        if expected_root != root {
            return Err(ServiceError::new(
                "COMPONENT_LOCATION_CHANGED",
                "组件目录已更改，请重新选择离线包",
            ));
        }
        let packages = catalog::offline_packages()?;
        let model_root = crate::mask_models::root().map_err(|_| storage())?;
        let check_gpu = ids
            .iter()
            .any(|id| catalog::OPTIONAL.contains(&id.as_str()));
        let hw = hardware::inspect(&crate::commands::paths_for_app(app), check_gpu).await;
        let plan = batch_plan(&root, &model_root, &packages, ids, &hw).await?;
        import_files_at(
            &root,
            Some(&model_root),
            source,
            &plan,
            &self.cancel,
            |p, phase, n| progress(app, p, phase, n),
        )
        .await
    }

    pub(super) fn acquire(id: &str) -> Result<Self> {
        if !catalog::OPTIONAL.contains(&id) {
            return Err(invalid());
        }
        let access = ACCESS.try_write().map_err(|_| busy())?;
        let cancel = CancellationToken::new();
        *TRANSFER.lock().map_err(|_| busy())? = Some((id.to_owned(), cancel.clone()));
        Ok(Self {
            _access: access,
            cancel,
            id: id.to_owned(),
        })
    }

    pub(super) async fn run(
        self,
        app: &tauri::AppHandle,
        action: Action,
        path: Option<&Path>,
    ) -> Result<()> {
        let root = root()?;
        let packages = catalog::packages()?;
        let id = self.id.as_str();
        if matches!(action, Action::Import | Action::Move) != path.is_some() {
            return Err(invalid());
        }
        if let Some(source) = path {
            validate_path(source)?;
        }
        match action {
            Action::Install | Action::Import => {
                let hw = hardware::inspect(&crate::commands::paths_for_app(app), true).await;
                hw.check(id, None).require()?;
                let source = path.ok_or_else(|| {
                    ServiceError::new("COMPONENT_OFFLINE_ONLY", "当前版本仅支持从离线目录导入")
                })?;
                let plan = import_plan(&root, &packages, &[id.to_owned()], true, &hw)?;
                import_files(&root, source, &plan, &self.cancel, |p, phase, n| {
                    progress(app, p, phase, n)
                })
                .await?;
            }
            Action::Remove => {
                if id == catalog::RUNTIME {
                    for dependent in catalog::ENGINES {
                        if store::present(&root, dependent)? {
                            return Err(ServiceError::new(
                                "COMPONENT_IN_USE",
                                "请先移除依赖此运行库的扩展引擎",
                            ));
                        }
                    }
                }
                store::remove(&root, id).await?;
                super::forget_invalid(&root, id);
            }
            Action::Cleanup if id == catalog::RUNTIME => {
                let packages = catalog::active_packages(&root)?;
                store::cleanup(&root, &packages).await?;
            }
            Action::Move if id == catalog::RUNTIME => {
                let packages = catalog::active_packages(&root)?;
                let destination = path.ok_or_else(invalid)?;
                let needed = packages
                    .iter()
                    .filter(|p| store::state(&root, p).installed)
                    .fold(0u64, |size, p| size.saturating_add(p.installed_bytes));
                ensure_space(destination, needed.saturating_add(32 * 1024 * 1024))?;
                store::migrate(&root, destination, &packages, &self.cancel).await?;
                let data = app_data_root()?;
                tokio::fs::create_dir_all(&data)
                    .await
                    .map_err(|_| storage())?;
                let next = Location {
                    root: destination.to_owned(),
                };
                atomic_write_json(&data.join("component-storage.json"), &next).await?;
                // The new location is authoritative. Never recursively remove
                // the root, user entries or a package we didn't just copy.
                for p in &packages {
                    if store::state(destination, p).installed
                        && store::state(&root, p).installed
                        && store::remove(&root, &p.id).await.is_err()
                    {
                        tracing::warn!("Old component copy retained: {}", p.id);
                    }
                }
            }
            _ => return Err(invalid()),
        }
        Ok(())
    }
}
