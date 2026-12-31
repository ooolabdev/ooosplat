//! Token-scoped exports. Binary IPC exposes only edited views and owned outputs.
use super::{preview_client_path, ExportKind, ExportOutcome, GuiSession, PreviewController};
use crate::{
    error::{Result, SplatError},
    project::{catalog, manager::atomic_replace_file, GaussianTransform},
    reconstruction::{
        ply::{inspect_gaussian_ply, PlyInfo},
        splat_transform::{export_view::EditedPlyView, GaussianExportEdits},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tauri::{
    ipc::{InvokeBody, Request, Response},
    Emitter, Manager, State,
};
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
const CHUNK: usize = 1_024_000;
const MIB: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelFormat {
    Ply,
    CompressedPly,
    Spz,
    Sog,
    // Only a registered desktop render can reserve this output.
    Png,
}
impl ModelFormat {
    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Ply => "ply",
            Self::CompressedPly => "compressed.ply",
            Self::Spz => "spz",
            Self::Sog => "sog",
            Self::Png => "png",
        }
    }
    fn filename(self) -> &'static str {
        match self {
            Self::Ply => "edit.ply",
            Self::CompressedPly => "edit.compressed.ply",
            Self::Spz => "edit.spz",
            Self::Sog => "edit.sog",
            Self::Png => "render.png",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct RenderView {
    pub eye: [f32; 3],
    pub target: [f32; 3],
    pub up: [f32; 3],
    pub fov: f32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy)]
pub(crate) enum SavedDelivery {
    Mcp,
    Cli,
    Render(RenderView),
}
impl SavedDelivery {
    pub(crate) fn view(self) -> Option<RenderView> {
        match self {
            Self::Render(view) => Some(view),
            _ => None,
        }
    }
    fn destination(self, root: &std::path::Path, id: Uuid, format: ModelFormat) -> Result<PathBuf> {
        if self.view().is_some() != (format == ModelFormat::Png) {
            return Err(error("Invalid desktop delivery format"));
        }
        let prefix = match self {
            Self::Mcp => "mcp",
            Self::Cli => "cli",
            Self::Render(_) => "render",
        };
        Ok(mcp_directory(root, false)?.join(format!("{prefix}-{id}.{}", format.extension())))
    }
}

/// The browser owns its Worker. Its cancel IPC comes after terminate(), while
/// the last native session reference may still be finishing blocking file I/O.
#[derive(Clone)]
pub(crate) struct SessionControl {
    pub cancel: CancellationToken,
    pub drained: CancellationToken,
    claimed: Arc<AtomicBool>,
}
impl SessionControl {
    pub(crate) fn new(parent: &CancellationToken) -> Self {
        Self {
            cancel: parent.child_token(),
            drained: CancellationToken::new(),
            claimed: Arc::new(AtomicBool::new(false)),
        }
    }
    pub(crate) fn claimed(&self) -> bool {
        self.claimed.load(Ordering::SeqCst)
    }
}
#[derive(Default)]
struct Encoding {
    view: Option<Arc<std::sync::Mutex<EditedPlyView>>>,
    info: Option<PlyInfo>,
    sh_bands: u8,
    format: Option<ModelFormat>,
    written: u64,
    writer: Option<Arc<File>>,
}
pub(super) struct ModelExportSession {
    pub(super) id: Uuid,
    pub(super) project_id: Uuid,
    source: PathBuf,
    root: PathBuf,
    output: PathBuf,
    format: ModelFormat,
    destination: Option<PathBuf>,
    render: Option<RenderView>,
    publishing: AtomicBool,
    owns_output: AtomicBool,
    revision: u64,
    transform: GaussianTransform,
    cancel: CancellationToken,
    claimed: Arc<AtomicBool>,
    operation: Mutex<()>,
    encoding: Mutex<Encoding>,
    _guard: OwnedMutexGuard<()>,
    gui: Option<Arc<GuiSession>>,
    _drained: tokio_util::sync::DropGuard,
}
impl ModelExportSession {
    pub(super) fn belongs_to_preview(&self) -> bool {
        self.destination.is_none()
    }
    fn check_gui_adjustment(&self) -> Result<()> {
        running(self)?;
        if self.format != ModelFormat::Spz
            || !self.belongs_to_preview()
            || !self
                .gui
                .as_ref()
                .is_some_and(|work| !work.permit.handoff().is_cancelled())
        {
            return Err(SplatError::Cancelled);
        }
        Ok(())
    }

    fn check_output_root(&self) -> Result<()> {
        if let Some(destination) = &self.destination {
            let directory = mcp_directory(&self.root, false)?;
            if destination.parent() != Some(directory.as_path()) {
                return Err(error("PATH_NOT_AUTHORIZED: Export directory changed"));
            }
        }
        Ok(())
    }
}
impl Drop for ModelExportSession {
    fn drop(&mut self) {
        self.encoding.get_mut().writer.take();
        if self.owns_output.load(Ordering::Relaxed) && self.check_output_root().is_ok() {
            let _ = std::fs::remove_file(&self.output);
        }
    }
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelExportProgress {
    export_id: Uuid,
    project_id: Uuid,
    phase: &'static str,
    progress: f64,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedModelExport {
    export_id: Uuid,
    file_size: u64,
    splat_count: u64,
    sh_bands: u8,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelValidation {
    splat_count: u64,
    sh_bands: u8,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelExportResult {
    path: PathBuf,
    file_size: u64,
    splat_count: u64,
    format: ModelFormat,
}
fn error(s: impl Into<String>) -> SplatError {
    SplatError::Process(s.into())
}
fn running(s: &ModelExportSession) -> Result<()> {
    if s.cancel.is_cancelled() {
        Err(SplatError::Cancelled)
    } else {
        Ok(())
    }
}
async fn session(state: &PreviewController, id: Uuid) -> Result<Arc<ModelExportSession>> {
    state
        .model_export
        .lock()
        .await
        .as_ref()
        .filter(|s| s.id == id)
        .cloned()
        .ok_or_else(|| error("模型导出会话不存在或已结束"))
}
async fn release(state: &PreviewController, id: Uuid) {
    let mut slot = state.model_export.lock().await;
    if slot.as_ref().is_some_and(|s| s.id == id) {
        slot.take();
    }
}
fn check_revision(expected: u64, actual: u64) -> Result<()> {
    if expected != actual {
        Err(error("编辑状态已变化，请重新保存编辑并导出"))
    } else {
        Ok(())
    }
}
fn check_current_export(
    s: &ModelExportSession,
    source: &std::path::Path,
    revision: u64,
) -> Result<()> {
    check_revision(s.revision, revision)?;
    if source != s.source {
        return Err(error("模型源文件已发生变化"));
    }
    Ok(())
}

pub(crate) async fn ensure_editable(state: &PreviewController, project: Uuid) -> Result<()> {
    if state
        .model_export
        .lock()
        .await
        .as_ref()
        .is_some_and(|s| s.project_id == project)
    {
        return Err(error("已有导出正在进行"));
    }
    Ok(())
}

pub(crate) async fn export_busy(state: &PreviewController) -> bool {
    let held = state.export.try_lock().is_err();
    held || state.video_export.lock().await.is_some() || state.html_export.lock().await.is_some()
}

fn check_saved_transform(s: &ModelExportSession, transform: &GaussianTransform) -> Result<()> {
    if s.destination.is_some()
        && serde_json::to_value(transform)? != serde_json::to_value(s.transform)?
    {
        return Err(error("编辑状态已变化，请重新保存编辑并导出"));
    }
    Ok(())
}

/// Desktop callers may only publish new files below this real project directory.
fn mcp_directory(root: &std::path::Path, create: bool) -> Result<PathBuf> {
    if let (Some(parent), Some(name)) = (root.parent(), root.file_name()) {
        crate::pipeline::geometry_supervision::owned(parent, std::path::Path::new(name))
            .map_err(|_| error("PATH_NOT_AUTHORIZED: Redirected export project"))?;
    }
    let root = std::fs::canonicalize(root)?;
    let directory = root.join("exports");
    if create && !directory.exists() {
        std::fs::create_dir(&directory)?;
    }
    match std::fs::symlink_metadata(&directory) {
        Ok(metadata) => {
            let redirected = metadata.file_type().is_symlink();
            #[cfg(windows)]
            let redirected = {
                use std::os::windows::fs::MetadataExt;
                redirected || metadata.file_attributes() & 0x400 != 0
            };
            if redirected || !metadata.is_dir() || std::fs::canonicalize(&directory)? != directory {
                return Err(error(
                    "PATH_NOT_AUTHORIZED: Export directory must not be redirected",
                ));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !create => {}
        Err(e) => return Err(e.into()),
    }
    Ok(directory)
}

pub(crate) fn check_saved_source(
    root: &std::path::Path,
    source: &std::path::Path,
    metadata: &crate::project::ProjectMetadata,
) -> Result<()> {
    // Registered external PLY imports are fingerprint-checked by the catalog.
    // A project-relative model (including an imported canonical copy) cannot
    // redirect the reader outside the project.
    let canonical = root.canonicalize()?;
    let external = metadata.imported.as_ref().is_some_and(|imported| {
        imported.canonical_model_path.is_none()
            && imported
                .source_model_path
                .canonicalize()
                .is_ok_and(|p| p == source)
    });
    if !external && !source.canonicalize()?.starts_with(&canonical) {
        return Err(error(
            "PATH_NOT_AUTHORIZED: Model is outside the registered project",
        ));
    }
    mcp_directory(root, false)?;
    Ok(())
}
#[cfg(test)]
fn bands(path: &std::path::Path) -> Result<u8> {
    use std::io::{BufRead, BufReader};
    let mut count = 0;
    let mut header_bytes = 0;
    let mut reader = BufReader::new(File::open(path)?);
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line)?;
        header_bytes += read;
        if read == 0 || header_bytes > 256 * 1024 {
            return Err(error("无效的 Gaussian PLY 文件头"));
        }
        let fields = line.split_whitespace().collect::<Vec<_>>();
        if fields.first() == Some(&"property")
            && fields.get(2).is_some_and(|p| p.starts_with("f_rest_"))
        {
            count += 1;
        }
        if line.trim() == "end_header" {
            break;
        }
    }
    match count {
        0 => Ok(0),
        9 => Ok(1),
        24 => Ok(2),
        45 => Ok(3),
        _ => Err(error("暂不支持此模型的 SH 阶数")),
    }
}
#[tauri::command]
pub async fn begin_gaussian_model_export(
    app: tauri::AppHandle,
    state: State<'_, PreviewController>,
    project_id: Uuid,
    transform: GaussianTransform,
    edit_revision: u64,
    format: ModelFormat,
    control_revision: Option<u64>,
) -> crate::tasks::Result<Uuid> {
    if format == ModelFormat::Png {
        return Err(crate::tasks::ServiceError::new(
            "INVALID_ARGUMENT",
            "A render requires a desktop camera request",
        ));
    }
    state.ensure_writable_preview().await?;
    let work = GuiSession::reserve(&app, "export", control_revision)?;
    work.start_export(
        app.state::<super::PipelineController>().operations.clone(),
        project_id,
        ExportKind::Model(format),
    )
    .await?;
    let token = work.cancel.clone();
    let handoff = work.permit.handoff();
    let control = SessionControl::new(&token);
    let reserved = reserve(
        &state,
        project_id,
        transform,
        edit_revision,
        format,
        Reservation {
            target: None,
            control: control.clone(),
            gui: Some(work.clone()),
        },
    )
    .await;
    let id = work.reservation(reserved).await?;
    if work.page_epoch != super::gui_page_epoch(&app) {
        cancel_gaussian_model_export(state, id, None).await?;
        return Err(SplatError::Cancelled.into());
    }
    tauri::async_runtime::spawn(async move {
        let mut watch_handoff = format == ModelFormat::Spz;
        loop {
            let phase = tokio::select! {
                _ = control.drained.cancelled() => return,
                _ = token.cancelled() => "cancelRequested",
                _ = handoff.cancelled(), if watch_handoff => "controlChanged",
            };
            let _ = app.emit(
                "gaussian-model-export-progress",
                ModelExportProgress {
                    export_id: id,
                    project_id,
                    phase,
                    progress: 0.,
                },
            );
            if phase == "cancelRequested" {
                return;
            }
            // Let approved work finish, but keep watching for a subsequent stop.
            watch_handoff = false;
        }
    });
    Ok(id)
}

pub(crate) async fn cancel_unloaded_preview(state: State<'_, PreviewController>, epoch: u64) {
    let id = state
        .model_export
        .lock()
        .await
        .as_ref()
        .filter(|s| s.gui.as_ref().is_some_and(|work| work.page_epoch < epoch))
        .map(|s| s.id);
    if let Some(id) = id {
        retire_session(state, id).await;
    }
}

struct Reservation {
    target: Option<SavedDelivery>,
    control: SessionControl,
    gui: Option<Arc<GuiSession>>,
}

pub(crate) async fn begin_saved_export(
    state: &PreviewController,
    project_id: Uuid,
    format: ModelFormat,
    target: SavedDelivery,
    control: SessionControl,
) -> Result<(Uuid, GaussianTransform, u64)> {
    if state
        .edit_save
        .lock()
        .await
        .as_ref()
        .is_some_and(|s| s.project_id == project_id)
    {
        return Err(error("编辑状态已变化，请重新保存编辑并导出"));
    }
    let (_, _, metadata) = catalog::registered_final_ply_for_project(project_id).await?;
    let id = reserve(
        state,
        project_id,
        metadata.transform,
        metadata.editing.revision,
        format,
        Reservation {
            target: Some(target),
            control,
            gui: None,
        },
    )
    .await?;
    Ok((id, metadata.transform, metadata.editing.revision))
}
async fn reserve(
    state: &PreviewController,
    project_id: Uuid,
    transform: GaussianTransform,
    edit_revision: u64,
    format: ModelFormat,
    reservation: Reservation,
) -> Result<Uuid> {
    let _lifecycle = state.lifecycle.lock().await;
    let saved = reservation.target.is_some();
    if !saved {
        state.ensure_writable_preview().await?;
    }
    if saved
        && state
            .edit_save
            .lock()
            .await
            .as_ref()
            .is_some_and(|s| s.project_id == project_id)
    {
        return Err(error("编辑状态已变化，请重新保存编辑并导出"));
    }
    let guard = state
        .export
        .clone()
        .try_lock_owned()
        .map_err(|_| error("已有导出正在进行"))?;
    if state.video_export.lock().await.is_some() || state.html_export.lock().await.is_some() {
        return Err(error("已有导出正在进行"));
    }
    let (root, source, metadata) = catalog::registered_editable_ply_for_project(project_id).await?;
    check_revision(edit_revision, metadata.editing.revision)?;
    if saved && serde_json::to_value(metadata.transform)? != serde_json::to_value(transform)? {
        return Err(error("编辑状态已变化，请重新保存编辑并导出"));
    }
    if saved {
        check_saved_source(&root, &source, &metadata)?;
    }
    let id = Uuid::new_v4();
    let destination = reservation
        .target
        .map(|target| target.destination(&root, id, format))
        .transpose()?;
    if reservation.control.cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    let s = Arc::new(ModelExportSession {
        id,
        project_id,
        source,
        transform: transform.validate()?,
        revision: edit_revision,
        output: root.join(format!(".ooosplat-model-{id}.encoded.tmp")),
        format,
        destination,
        render: reservation.target.and_then(SavedDelivery::view),
        publishing: AtomicBool::new(false),
        owns_output: AtomicBool::new(false),
        root,
        cancel: reservation.control.cancel,
        claimed: reservation.control.claimed,
        operation: Mutex::new(()),
        encoding: Mutex::new(Encoding::default()),
        _guard: guard,
        gui: reservation.gui,
        _drained: reservation.control.drained.drop_guard(),
    });
    let mut slot = state.model_export.lock().await;
    if slot.is_some() {
        return Err(error("已有导出正在进行"));
    }
    *slot = Some(s);
    Ok(id)
}
#[tauri::command]
pub async fn prepare_gaussian_model_export(
    app: tauri::AppHandle,
    state: State<'_, PreviewController>,
    export_id: Uuid,
) -> Result<PreparedModelExport> {
    let s = session(&state, export_id).await?;
    let _op = s.operation.lock().await;
    // Native preparation can arrive before the queued JS progress message.
    // Only a reservation that has never reached this point can be abandoned
    // without an acknowledgement from the browser.
    s.claimed.store(true, Ordering::SeqCst);
    running(&s)?;
    if s.encoding.lock().await.info.is_some() {
        return Err(error("模型导出已经准备完成"));
    }
    let _metadata = state.metadata_write.lock().await;
    let (root, source, metadata) =
        catalog::registered_editable_ply_for_project(s.project_id).await?;
    if s.destination.is_some() {
        check_saved_source(&root, &source, &metadata)?;
        s.check_output_root()?;
    }
    check_revision(s.revision, metadata.editing.revision)?;
    check_saved_transform(&s, &metadata.transform)?;
    if source != s.source {
        return Err(error("模型源文件已发生变化"));
    }
    let job = s.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<_> {
        let mut last_progress = std::time::Instant::now();
        let info = inspect_gaussian_ply(&job.source)?;
        let editing = metadata.editing.validate(info.splat_count)?;
        let mask = catalog::effective_edit_mask(&job.root, editing)?;
        let view = EditedPlyView::open(
            &job.source,
            job.transform,
            GaussianExportEdits {
                crop: editing.crop,
                deleted_mask: Some(&mask),
            },
            |done, total| {
                if done != total && last_progress.elapsed() < std::time::Duration::from_millis(50) {
                    return;
                }
                last_progress = std::time::Instant::now();
                let _ = app.emit(
                    "gaussian-model-export-progress",
                    ModelExportProgress {
                        export_id: job.id,
                        project_id: job.project_id,
                        phase: "preparing",
                        progress: done as f64 / total.max(1) as f64 * 100.,
                    },
                );
            },
            || running(&job),
        )?;
        Ok(view)
    })
    .await
    .map_err(|e| error(e.to_string()))?;
    match result {
        Ok(view) => {
            running(&s)?;
            let info = view.info();
            let sh = view.sh_bands();
            let prepared = PreparedModelExport {
                export_id,
                file_size: info.file_size,
                splat_count: info.splat_count,
                sh_bands: sh,
            };
            let mut e = s.encoding.lock().await;
            e.info = Some(info);
            e.sh_bands = sh;
            e.view = Some(Arc::new(std::sync::Mutex::new(view)));
            Ok(prepared)
        }
        Err(e) => {
            if let Some(work) = &s.gui {
                work.finish_export(ExportOutcome::from_error(&e)).await;
            }
            release(&state, export_id).await;
            Err(e)
        }
    }
}
#[tauri::command]
pub async fn start_gaussian_model_encoding(
    app: tauri::AppHandle,
    state: State<'_, PreviewController>,
    export_id: Uuid,
    format: ModelFormat,
    adjustment_approved: Option<bool>,
) -> Result<String> {
    let s = session(&state, export_id).await?;
    let _op = s.operation.lock().await;
    running(&s)?;
    if format != s.format {
        return Err(error("导出格式与预约不一致"));
    }
    // Consent may have taken arbitrarily long. Recheck before creating output.
    let _metadata = state.metadata_write.lock().await;
    let (_, source, metadata) = catalog::registered_editable_ply_for_project(s.project_id).await?;
    check_current_export(&s, &source, metadata.editing.revision)?;
    check_saved_transform(&s, &metadata.transform)?;
    let mut e = s.encoding.lock().await;
    if e.format.is_some() {
        return Err(error("模型导出已开始"));
    }
    let info = e
        .info
        .as_ref()
        .ok_or_else(|| error("模型导出尚未准备完成"))?;
    let view = e
        .view
        .as_ref()
        .ok_or_else(|| error("导出视图未就绪"))?
        .clone();
    view.lock()
        .map_err(|_| error("导出视图不可用"))?
        .check_source()?;
    s.check_output_root()?;
    if adjustment_approved == Some(true) {
        // The control event might still be queued behind a click in the GUI.
        if let Err(error) = s.check_gui_adjustment() {
            // Only revoked SPZ consent is a terminal handoff. A malformed
            // request against a different format cannot end its receipt.
            if let Some(work) = s
                .gui
                .as_ref()
                .filter(|work| format == ModelFormat::Spz && work.permit.handoff().is_cancelled())
            {
                work.finish_export(ExportOutcome::Cancelled).await;
            }
            return Err(error);
        }
    } else if format == ModelFormat::Spz && !s.belongs_to_preview() {
        app.state::<crate::mcp::exports::ExportController>()
            .check_spz_encoding(export_id)
            .await
            .map_err(|e| error(e.to_string()))?;
    }
    running(&s)?;
    let size = info.file_size;
    if format != ModelFormat::Ply {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&s.output)?;
        s.owns_output.store(true, Ordering::Relaxed);
        e.writer = Some(Arc::new(file));
    }
    e.format = Some(format);
    if format == ModelFormat::Ply {
        let job = s.clone();
        drop(e);
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut last_progress = std::time::Instant::now();
            view.lock().map_err(|_| error("导出视图不可用"))?.write_to(
                &job.output,
                |done, total| {
                    if done != total
                        && last_progress.elapsed() < std::time::Duration::from_millis(50)
                    {
                        return;
                    }
                    last_progress = std::time::Instant::now();
                    let _ = app.emit(
                        "gaussian-model-export-progress",
                        ModelExportProgress {
                            export_id: job.id,
                            project_id: job.project_id,
                            phase: "encoding",
                            progress: done as f64 / total.max(1) as f64 * 100.,
                        },
                    );
                },
                || {
                    // write_to calls this only after its exclusive create succeeds.
                    if !job.owns_output.load(Ordering::Relaxed) {
                        job.owns_output.store(true, Ordering::Relaxed);
                    }
                    running(&job)
                },
            )
        })
        .await
        .map_err(|err| error(err.to_string()))??;
        s.encoding.lock().await.written = size;
    }
    Ok(format.filename().into())
}
fn header_id(request: &Request<'_>) -> Result<Uuid> {
    request
        .headers()
        .get("x-ooosplat-export-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| Uuid::parse_str(v).ok())
        .ok_or_else(|| error("无效的模型导出令牌"))
}
fn offset(request: &Request<'_>) -> Result<u64> {
    request
        .headers()
        .get("x-ooosplat-offset")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| error("无效的模型导出偏移"))
}
#[tauri::command]
pub async fn read_gaussian_model_export_chunk(
    state: State<'_, PreviewController>,
    request: Request<'_>,
) -> Result<Response> {
    let s = session(&state, header_id(&request)?).await?;
    let output = match request
        .headers()
        .get("x-ooosplat-export-file")
        .and_then(|v| v.to_str().ok())
    {
        Some("source") => false,
        Some("output") => true,
        _ => return Err(error("无效的导出文件类型")),
    };
    let position = offset(&request)?;
    let length = request
        .headers()
        .get("x-ooosplat-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|n| *n > 0 && *n <= CHUNK)
        .ok_or_else(|| error("导出分块长度超出限制"))?;
    Ok(Response::new(
        read_chunk(&s, output, position, length).await?,
    ))
}
async fn read_chunk(
    s: &ModelExportSession,
    output: bool,
    position: u64,
    length: usize,
) -> Result<Vec<u8>> {
    let _op = s.operation.lock().await;
    running(s)?;
    let e = s.encoding.lock().await;
    let info = e
        .info
        .as_ref()
        .ok_or_else(|| error("模型导出尚未准备完成"))?;
    if length == 0 || length > CHUNK {
        return Err(error("导出分块长度超出限制"));
    }
    let size = if output { e.written } else { info.file_size };
    if position > size {
        return Err(error("导出读取越界"));
    }
    let length = length.min((size - position) as usize);
    let path = s.output.clone();
    let view = e.view.clone();
    let cancel = s.cancel.clone();
    let data = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
        if !output {
            return view
                .ok_or_else(|| error("导出视图未就绪"))?
                .lock()
                .map_err(|_| error("导出视图不可用"))?
                .read(position, length, || {
                    if cancel.is_cancelled() {
                        Err(SplatError::Cancelled)
                    } else {
                        Ok(())
                    }
                });
        }
        let mut f = File::open(path)?;
        f.seek(SeekFrom::Start(position))?;
        let mut bytes = vec![0; length];
        f.read_exact(&mut bytes)?;
        Ok(bytes)
    })
    .await
    .map_err(|e| error(e.to_string()))??;
    Ok(data)
}
#[tauri::command]
pub async fn write_gaussian_model_export_chunk(
    state: State<'_, PreviewController>,
    request: Request<'_>,
) -> Result<u64> {
    let s = session(&state, header_id(&request)?).await?;
    let bytes = match request.body() {
        InvokeBody::Raw(b) if !b.is_empty() && b.len() <= CHUNK => b.clone(),
        _ => return Err(error("导出必须使用不超过 1,024,000 字节的二进制分块")),
    };
    write_chunk(&s, offset(&request)?, bytes).await
}
async fn write_chunk(s: &ModelExportSession, position: u64, bytes: Vec<u8>) -> Result<u64> {
    let _op = s.operation.lock().await;
    running(s)?;
    let mut e = s.encoding.lock().await;
    if !matches!(
        e.format,
        Some(ModelFormat::CompressedPly | ModelFormat::Spz | ModelFormat::Sog | ModelFormat::Png)
    ) || e.info.is_none()
    {
        return Err(error("导出格式未就绪"));
    }
    if bytes.is_empty() || bytes.len() > CHUNK {
        return Err(error("导出分块长度超出限制"));
    }
    if position != e.written {
        return Err(error("模型导出分块顺序无效"));
    }
    let maximum = match s.render {
        Some(view) => u64::from(view.width) * u64::from(view.height) * 5 + MIB,
        None => e
            .info
            .as_ref()
            .unwrap()
            .file_size
            .saturating_mul(4)
            .saturating_add(64 * MIB),
    };
    if e.written.saturating_add(bytes.len() as u64) > maximum {
        return Err(error("压缩输出超过安全大小限制"));
    }
    let length = bytes.len() as u64;
    // Never reopen a client-visible path for append between IPC calls.
    let writer = e.writer.clone().ok_or_else(|| error("导出写入未就绪"))?;
    tokio::task::spawn_blocking(move || -> Result<()> {
        if writer.metadata()?.len() != position {
            return Err(error("模型输出已发生变化"));
        }
        (&*writer).write_all(&bytes)?;
        Ok(())
    })
    .await
    .map_err(|e| error(e.to_string()))??;
    e.written += length;
    Ok(e.written)
}
fn validate(info: &PlyInfo, sh: u8, validation: &ModelValidation) -> Result<()> {
    if validation.splat_count != info.splat_count || validation.sh_bands != sh {
        return Err(error("导出回读校验失败：Gaussian 数量或 SH 阶数发生变化"));
    }
    Ok(())
}
#[tauri::command]
pub async fn complete_gaussian_model_export(
    app: tauri::AppHandle,
    state: State<'_, PreviewController>,
    export_id: Uuid,
    validation: Option<ModelValidation>,
) -> Result<ModelExportResult> {
    let s = session(&state, export_id).await?;
    let _op = s.operation.lock().await;
    running(&s)?;
    let _metadata = state.metadata_write.lock().await;
    let (_, source, metadata) = catalog::registered_editable_ply_for_project(s.project_id).await?;
    check_current_export(&s, &source, metadata.editing.revision)?;
    check_saved_transform(&s, &metadata.transform)?;
    s.publishing.store(true, Ordering::SeqCst);
    let result = match publish(&s, validation).await {
        Ok(result) => result,
        Err(error) => {
            s.publishing.store(false, Ordering::SeqCst);
            return Err(error);
        }
    };
    if let Some(destination) = &s.destination {
        if let Err(e) = app
            .state::<crate::mcp::exports::ExportController>()
            .published(export_id, &result)
            .await
        {
            // This UUID path was just created without replacement by this session.
            let _ = std::fs::remove_file(destination);
            s.publishing.store(false, Ordering::SeqCst);
            return Err(error(e.to_string()));
        }
    } else if let Some(work) = &s.gui {
        work.finish_export(ExportOutcome::completed(&result)).await;
    }
    release(&state, export_id).await;
    Ok(result)
}
fn validate_png(path: &std::path::Path, view: RenderView) -> Result<()> {
    use std::io::BufReader;
    let mut file = File::open(path)?;
    file.seek(SeekFrom::End(-12))?;
    let mut end = [0_u8; 12];
    file.read_exact(&mut end)?;
    if &end != b"\0\0\0\0IEND\xaeB\x60\x82" {
        return Err(error("Incomplete PNG output"));
    }
    file.rewind()?;
    let mut reader = image::ImageReader::with_format(BufReader::new(file), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(view.width);
    limits.max_image_height = Some(view.height);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|_| error("Invalid PNG output"))?;
    if decoded.width() != view.width || decoded.height() != view.height {
        return Err(error(
            "Rendered image dimensions differ from the requested view",
        ));
    }
    Ok(())
}

// Caller holds the operation lock and has revalidated the registered source/revision.
async fn publish(
    s: &ModelExportSession,
    validation: Option<ModelValidation>,
) -> Result<ModelExportResult> {
    running(s)?;
    s.check_output_root()?;
    let mut e = s.encoding.lock().await;
    let info = e
        .info
        .as_ref()
        .ok_or_else(|| error("模型导出尚未准备完成"))?;
    let format = e.format.ok_or_else(|| error("导出格式未就绪"))?;
    if let Some(view) = &e.view {
        view.lock()
            .map_err(|_| error("导出视图不可用"))?
            .check_source()?;
    }
    if format == ModelFormat::Png {
        let view = s.render.ok_or_else(|| error("Missing requested view"))?;
        let path = s.output.clone();
        tokio::task::spawn_blocking(move || validate_png(&path, view))
            .await
            .map_err(|e| error(e.to_string()))??;
    } else if format != ModelFormat::Ply {
        validate(
            info,
            e.sh_bands,
            &validation.ok_or_else(|| error("缺少模型回读校验结果"))?,
        )?;
    } else if inspect_gaussian_ply(&s.output)? != *info {
        return Err(error("PLY 输出校验失败"));
    }
    let count = info.splat_count;
    if let Some(writer) = e.writer.take() {
        tokio::task::spawn_blocking(move || writer.sync_all())
            .await
            .map_err(|e| error(e.to_string()))??;
    }
    let file = std::fs::symlink_metadata(&s.output)?;
    if e.written == 0 || !file.is_file() || file.len() != e.written {
        return Err(error("模型输出不完整"));
    }
    let temporary = s.output.clone();
    let destination = s
        .destination
        .clone()
        .unwrap_or_else(|| s.root.join(format.filename()));
    let size = std::fs::metadata(&temporary)?.len();
    running(s)?;
    if s.destination.is_some() {
        s.check_output_root()?;
        let directory = mcp_directory(&s.root, true)?;
        if destination.parent() != Some(directory.as_path()) {
            return Err(error("PATH_NOT_AUTHORIZED: Export directory changed"));
        }
        running(s)?;
        // Same-filesystem atomic create, unlike rename this never replaces a rival.
        tokio::fs::hard_link(&temporary, &destination).await?;
    } else {
        atomic_replace_file(&temporary, &destination).await?;
    }
    Ok(ModelExportResult {
        path: preview_client_path(&destination),
        file_size: size,
        splat_count: count,
        format,
    })
}
#[tauri::command]
pub async fn cancel_gaussian_model_export(
    state: State<'_, PreviewController>,
    export_id: Uuid,
    failed: Option<bool>,
) -> Result<()> {
    let s = match session(&state, export_id).await {
        Ok(s) => s,
        Err(_) => return Ok(()),
    };
    if s.publishing.load(Ordering::SeqCst) {
        return Err(error("模型正在发布，请等待完成"));
    }
    stop_session(&state, &s, failed).await;
    Ok(())
}

async fn stop_session(state: &PreviewController, s: &ModelExportSession, failed: Option<bool>) {
    let outcome = ExportOutcome::cleanup(failed, s.cancel.is_cancelled());
    s.cancel.cancel();
    let _op = s.operation.lock().await;
    if let Some(work) = &s.gui {
        work.finish_export(outcome).await;
    }
    release(state, s.id).await;
}

/// No browser context remains to send a second cleanup IPC. A publication
/// already holding the operation lock must finish or roll back before release.
pub(crate) async fn retire_session(state: State<'_, PreviewController>, id: Uuid) {
    if let Ok(s) = session(&state, id).await {
        stop_session(&state, &s, None).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reconstruction::splat_transform::export_transformed_ply_to;
    use std::path::Path;
    fn gaussian_fixture(path: &Path, count: usize) {
        let mut fields = vec!["x".to_string(), "y".to_string(), "z".to_string()];
        fields.extend((0..3).map(|i| format!("f_dc_{i}")));
        fields.extend((0..45).map(|i| format!("f_rest_{i}")));
        fields.push("opacity".into());
        fields.extend((0..3).map(|i| format!("scale_{i}")));
        fields.extend((0..4).map(|i| format!("rot_{i}")));
        let mut writer =
            std::io::BufWriter::with_capacity(MIB as usize, File::create(path).unwrap());
        write!(
            writer,
            "ply\nformat binary_little_endian 1.0\nelement vertex {count}\n"
        )
        .unwrap();
        for field in &fields {
            writeln!(writer, "property float {field}").unwrap();
        }
        writeln!(writer, "end_header").unwrap();
        let mut row = vec![0; fields.len() * 4];
        for i in 6..51 {
            row[i * 4..(i + 1) * 4].copy_from_slice(&(i as f32 * 0.01).to_le_bytes());
        }
        row[51 * 4..52 * 4].copy_from_slice(&1.0_f32.to_le_bytes());
        row[55 * 4..56 * 4].copy_from_slice(&1.0_f32.to_le_bytes());
        for i in 0..count {
            row[..4].copy_from_slice(&((i % 8) as f32).to_le_bytes());
            writer.write_all(&row).unwrap();
        }
        writer.flush().unwrap();
    }
    #[test]
    fn virtual_view_matches_export_for_sequential_random_and_cross_row_reads() {
        use crate::project::GaussianCrop;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("final.ply");
        gaussian_fixture(&source, 8);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&source)
            .unwrap()
            .write_all(b"opaque trailing payload")
            .unwrap();
        let original = std::fs::read(&source).unwrap();
        for transform in [
            GaussianTransform::default(),
            GaussianTransform {
                position: [1.0, 2.0, 3.0],
                rotation: [35.0, 70.0, -15.0],
                scale: 2.0,
            },
        ] {
            for crop in [
                None,
                Some(GaussianCrop::Box {
                    center: [0.0; 3],
                    size: [100.0; 3],
                    inverted: false,
                }),
                Some(GaussianCrop::Sphere {
                    center: [0.0; 3],
                    radius: 1.0,
                    inverted: true,
                }),
            ] {
                for deleted_mask in [None, Some(&[0b0001_0010][..])] {
                    let edits = GaussianExportEdits { crop, deleted_mask };
                    let path = dir.path().join("reference.ply");
                    export_transformed_ply_to(
                        &source,
                        &path,
                        transform,
                        edits,
                        |_, _| {},
                        || Ok(()),
                    )
                    .unwrap();
                    let reference = std::fs::read(path).unwrap();
                    let mut view =
                        EditedPlyView::open(&source, transform, edits, |_, _| {}, || Ok(()))
                            .unwrap();
                    assert_eq!(view.info().file_size, reference.len() as u64);
                    assert_eq!(view.sh_bands(), 3);
                    for size in [1, 7, 239, 1_024_000] {
                        let mut collected = Vec::new();
                        while collected.len() < reference.len() {
                            collected.extend(
                                view.read(collected.len() as u64, size, || Ok(())).unwrap(),
                            );
                        }
                        assert_eq!(collected, reference);
                    }
                    for offset in [reference.len() - 3, 0, 1490, 100, reference.len() / 2, 0] {
                        let bytes = view.read(offset as u64, 57, || Ok(())).unwrap();
                        assert_eq!(bytes, reference[offset..reference.len().min(offset + 57)]);
                    }
                    let output = dir.path().join("direct.ply.tmp");
                    view.write_to(&output, |_, _| {}, || Ok(())).unwrap();
                    assert_eq!(std::fs::read(&output).unwrap(), reference);
                    std::fs::remove_file(output).unwrap();
                }
            }
        }
        assert_eq!(std::fs::read(source).unwrap(), original);
    }
    #[test]
    fn virtual_view_fast_path_cancel_zero_and_source_changes() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("final.ply");
        gaussian_fixture(&source, 8);
        let mut scans = 0;
        let mut view = EditedPlyView::open(
            &source,
            GaussianTransform::default(),
            GaussianExportEdits::default(),
            |_, _| scans += 1,
            || Ok(()),
        )
        .unwrap();
        assert_eq!(scans, 0);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(view.read(0, 10, || Err(SplatError::Cancelled)).is_err());
        assert!(EditedPlyView::open(
            &source,
            GaussianTransform::default(),
            GaussianExportEdits {
                crop: None,
                deleted_mask: Some(&[255])
            },
            |_, _| {},
            || Ok(())
        )
        .is_err());
        std::fs::OpenOptions::new()
            .append(true)
            .open(&source)
            .unwrap()
            .write_all(b"changed")
            .unwrap();
        assert!(view.read(0, 10, || Ok(())).is_err());
        assert!(view.check_source().is_err());
    }
    #[tokio::test]
    #[ignore = "Manual browser + Rust edited-view smoke; set OOOSPLAT_EXPORT_SMOKE_INPUT to a small real PLY"]
    async fn virtual_view_browser_smoke() {
        let input = PathBuf::from(
            std::env::var("OOOSPLAT_EXPORT_SMOKE_INPUT").expect("Set OOOSPLAT_EXPORT_SMOKE_INPUT"),
        );
        run_virtual_view_browser_smoke(input).await;
    }

    #[tokio::test]
    #[ignore = "Real browser encoding above the former 512 MiB estimate; uses an isolated 400K SH3 fixture"]
    async fn large_virtual_view_browser_smoke() {
        let cache = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join(".cache");
        let dir = tempfile::Builder::new()
            .prefix("unrestricted-model-export-")
            .tempdir_in(cache)
            .unwrap();
        let input = dir.path().join("source.ply");
        gaussian_fixture(&input, 400_000);
        run_virtual_view_browser_smoke(input).await;
    }

    async fn run_virtual_view_browser_smoke(input: PathBuf) {
        use crate::project::GaussianCrop;
        use axum::{
            extract::{Query, State as HttpState},
            routing::get,
            Router,
        };
        let count = inspect_gaussian_ply(&input).unwrap().splat_count;
        let mut mask = vec![0; count.div_ceil(8) as usize];
        for index in (0..count).step_by(7) {
            mask[index as usize / 8] |= 1 << (index % 8);
        }
        let view = EditedPlyView::open(
            &input,
            GaussianTransform {
                position: [0.25, -0.3, 0.1],
                rotation: [12.0, 25.0, -15.0],
                scale: 0.75,
            },
            GaussianExportEdits {
                crop: Some(GaussianCrop::Sphere {
                    center: [0.0; 3],
                    radius: 1000.0,
                    inverted: false,
                }),
                deleted_mask: Some(&mask),
            },
            |_, _| {},
            || Ok(()),
        )
        .unwrap();
        let info = view.info();
        let sh = view.sh_bands();
        let view = Arc::new(std::sync::Mutex::new(view));
        #[derive(Deserialize)]
        struct Range {
            offset: u64,
            length: usize,
        }
        async fn read(
            HttpState(view): HttpState<Arc<std::sync::Mutex<EditedPlyView>>>,
            Query(range): Query<Range>,
        ) -> std::result::Result<Vec<u8>, (axum::http::StatusCode, String)> {
            if range.length == 0 || range.length > CHUNK {
                return Err((axum::http::StatusCode::BAD_REQUEST, "Invalid chunk".into()));
            }
            tokio::task::spawn_blocking(move || {
                view.lock()
                    .unwrap()
                    .read(range.offset, range.length, || Ok(()))
            })
            .await
            .unwrap()
            .map_err(|error| (axum::http::StatusCode::BAD_REQUEST, error.to_string()))
        }
        let payload = serde_json::json!({"fileSize":info.file_size,"splatCount":info.splat_count,"shBands":sh});
        let router = Router::new()
            .route("/info", get(move || async move { axum::Json(payload) }))
            .route("/read", get(read))
            .with_state(view.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut command = tokio::process::Command::new("node");
        command
            .arg("scripts/smoke-model-export.mjs")
            .arg(&input)
            .current_dir(root)
            .env("MODEL_VIEW_ENDPOINT", format!("http://127.0.0.1:{port}"))
            .env_remove("SMOKE_POINTS");
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        let result = tokio::time::timeout(std::time::Duration::from_secs(660), command.output())
            .await
            .unwrap()
            .unwrap();
        server.abort();
        eprintln!(
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(result.status.success());
        // Test-only reference for independent numeric/render comparisons.
        let path = root
            .join(".cache")
            .join(format!("edited-view-reference-{}.ply", Uuid::new_v4()));
        view.lock()
            .unwrap()
            .write_to(&path, |_, _| {}, || Ok(()))
            .unwrap();
        eprintln!("Test-only edited reference: {}", path.display());
    }
    #[test]
    fn edited_export_keeps_sh_and_applies_filter_and_transform_only_once() {
        use crate::project::GaussianCrop;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("final.ply");
        gaussian_fixture(&source, 3);
        let original = std::fs::read(&source).unwrap();
        let output = dir.path().join("edit.ply.tmp");
        // Source x=0,1,2 maps into engine -x; delete 0, crop out 2.
        let result = export_transformed_ply_to(
            &source,
            &output,
            GaussianTransform {
                position: [10.0, 0.0, 0.0],
                scale: 2.0,
                ..GaussianTransform::default()
            },
            GaussianExportEdits {
                crop: Some(GaussianCrop::Box {
                    center: [8.0, 0.0, 0.0],
                    size: [2.0, 2.0, 2.0],
                    inverted: false,
                }),
                deleted_mask: Some(&[1]),
            },
            |_, _| {},
            || Ok(()),
        )
        .unwrap();
        assert_eq!(result.splat_count, 1);
        assert_eq!(bands(&output).unwrap(), 3);
        let bytes = std::fs::read(&output).unwrap();
        let header_end = bytes
            .windows(11)
            .position(|v| v == b"end_header\n")
            .unwrap()
            + 11;
        let x = f32::from_le_bytes(bytes[header_end..header_end + 4].try_into().unwrap());
        assert!((x + 8.0).abs() < 1e-6);
        assert_eq!(std::fs::read(&source).unwrap(), original);
        // An empty result must not replace an existing export.
        assert!(export_transformed_ply_to(
            &source,
            &output,
            GaussianTransform::default(),
            GaussianExportEdits {
                crop: None,
                deleted_mask: Some(&[7])
            },
            |_, _| {},
            || Ok(())
        )
        .is_err());
        assert_eq!(std::fs::read(&output).unwrap(), bytes);
    }
    #[test]
    #[ignore = "Manual 1.099 GiB/5M Gaussian export smoke; needs 2.4 GB temporary disk space"]
    fn large_standard_ply_export_smoke() {
        let cache = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join(".cache");
        let dir = tempfile::Builder::new()
            .prefix("large-model-export-")
            .tempdir_in(cache)
            .unwrap();
        let source = dir.path().join("final.ply");
        let output = dir.path().join("edit.ply.atomic.tmp");
        gaussian_fixture(&source, 5_000_000);
        let started = std::time::Instant::now();
        let mut view = EditedPlyView::open(
            &source,
            GaussianTransform::default(),
            GaussianExportEdits::default(),
            |_, _| {},
            || Ok(()),
        )
        .unwrap();
        let info = view.info();
        view.write_to(&output, |_, _| {}, || Ok(())).unwrap();
        assert_eq!(info.splat_count, 5_000_000);
        assert!(info.file_size > 1024 * MIB);
        assert_eq!(info.file_size, std::fs::metadata(&source).unwrap().len());
        assert_eq!(bands(&output).unwrap(), 3);
        eprintln!("Large PLY: {} bytes, {} points, {:.2}s; no estimated-memory gate; temporary fixture removed on exit",info.file_size,info.splat_count,started.elapsed().as_secs_f64());
    }
    async fn fixture(root: &Path, format: ModelFormat) -> ModelExportSession {
        let id = Uuid::new_v4();
        let output = root.join(format!("{id}.encoded.tmp"));
        let source = root.join("final.ply");
        gaussian_fixture(&source, 2);
        let mut view = EditedPlyView::open(
            &source,
            GaussianTransform::default(),
            GaussianExportEdits::default(),
            |_, _| {},
            || Ok(()),
        )
        .unwrap();
        let info = view.info();
        if format == ModelFormat::Ply {
            view.write_to(&output, |_, _| {}, || Ok(())).unwrap();
        } else {
            std::fs::write(&output, b"").unwrap();
        }
        let written = if format == ModelFormat::Ply {
            info.file_size
        } else {
            0
        };
        let writer = (format != ModelFormat::Ply).then(|| {
            Arc::new(
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(&output)
                    .unwrap(),
            )
        });
        ModelExportSession {
            destination: None,
            render: None,
            publishing: AtomicBool::new(false),
            owns_output: AtomicBool::new(true),
            id,
            project_id: Uuid::new_v4(),
            source,
            root: root.into(),
            output,
            format,
            revision: 3,
            transform: GaussianTransform::default(),
            cancel: CancellationToken::new(),
            claimed: Arc::new(AtomicBool::new(true)),
            operation: Mutex::new(()),
            encoding: Mutex::new(Encoding {
                view: Some(Arc::new(std::sync::Mutex::new(view))),
                info: Some(info),
                sh_bands: 3,
                format: Some(format),
                written,
                writer,
            }),
            _guard: Arc::new(Mutex::new(())).lock_owned().await,
            gui: None,
            _drained: CancellationToken::new().drop_guard(),
        }
    }
    #[tokio::test]
    async fn binary_chunks_are_bounded_ordered_and_cancellable() {
        let dir = tempfile::tempdir().unwrap();
        let s = fixture(dir.path(), ModelFormat::Spz).await;
        assert_eq!(read_chunk(&s, false, 0, 3).await.unwrap(), b"ply");
        let size = std::fs::metadata(&s.source).unwrap().len();
        assert!(read_chunk(&s, false, size + 1, 1).await.is_err());
        assert!(read_chunk(&s, false, 0, 0).await.is_err());
        assert!(read_chunk(&s, false, 0, CHUNK + 1).await.is_err());
        assert!(write_chunk(&s, 0, vec![0; CHUNK + 1]).await.is_err());
        assert!(write_chunk(&s, 0, vec![]).await.is_err());
        assert!(write_chunk(&s, 1, vec![1]).await.is_err());
        assert_eq!(write_chunk(&s, 0, vec![1, 2]).await.unwrap(), 2);
        assert!(write_chunk(&s, 0, vec![3]).await.is_err());
        assert_eq!(write_chunk(&s, 2, vec![3]).await.unwrap(), 3);
        assert_eq!(read_chunk(&s, true, 0, 8).await.unwrap(), [1, 2, 3]);
        s.cancel.cancel();
        assert!(read_chunk(&s, false, 0, 1).await.is_err());
        assert!(write_chunk(&s, 3, vec![4]).await.is_err());
        let output = s.output.clone();
        drop(s);
        assert!(!output.exists());
    }

    #[tokio::test]
    async fn desktop_stop_blocks_writes_and_the_gui_permit_outlives_in_flight_io() {
        use crate::desktop::Authority;
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tasks::TaskService::at(dir.path().join("desktop"));
        let gate = &service.control;
        let permit = gate
            .acquire("gui", "export", &Authority::default())
            .unwrap();
        let (id, revision) = (permit.id(), permit.revision());
        let control = SessionControl::new(&permit.token());
        let mut export = fixture(dir.path(), ModelFormat::Spz).await;
        export.cancel = control.cancel.clone();
        export._drained = control.drained.clone().drop_guard();
        let work = GuiSession::new(permit, 0);
        work.start_export(
            service.operations.clone(),
            export.project_id,
            ExportKind::Model(export.format),
        )
        .await
        .unwrap();
        export.gui = Some(work);
        assert!(export.belongs_to_preview());
        let state = PreviewController::default();
        let held = Arc::new(export);
        *state.model_export.lock().await = Some(held.clone());
        gate.cancel(id, revision).unwrap();
        assert!(control.cancel.is_cancelled());
        assert!(write_chunk(&held, 0, vec![4]).await.is_err());
        let temp = held.output.clone();
        // A late browser exception while stopping is still a real stop.
        stop_session(&state, &held, Some(true)).await;
        let rows = service.operations.views().await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["status"], "cancelled");
        assert_eq!(rows[0]["projectId"], serde_json::json!(held.project_id));
        assert!(temp.exists());
        assert!(!control.drained.is_cancelled());
        let competing = gate.acquire("mcp", "export", &Authority::default());
        assert_eq!(competing.err().unwrap().code, "TASK_BUSY");
        drop(held);
        assert!(!temp.exists());
        assert!(control.drained.is_cancelled());
        assert!(gate.acquire("mcp", "export", &Authority::default()).is_ok());
    }

    #[tokio::test]
    async fn gui_handoff_invalidates_pending_adjustment_even_after_switching_back() {
        use crate::desktop::{Authority, Control};
        let dir = tempfile::tempdir().unwrap();
        let gate = Control::default();
        let permit = gate
            .acquire("gui", "export", &Authority::default())
            .unwrap();
        let (id, revision) = (permit.id(), permit.revision());
        let mut session = fixture(dir.path(), ModelFormat::Spz).await;
        session.cancel = permit.token();
        session.gui = Some(GuiSession::new(permit, 0));
        session.check_gui_adjustment().unwrap();
        gate.transfer(true, revision, false, Some(id), None)
            .unwrap();
        assert!(session.check_gui_adjustment().is_err());
        running(&session).unwrap();
        gate.transfer(false, revision + 1, false, Some(id), None)
            .unwrap();
        assert!(session.check_gui_adjustment().is_err());
        assert!(gate.busy());
        drop(session);
        assert!(!gate.busy());
    }

    fn render_view() -> RenderView {
        RenderView {
            eye: [0., 0., 5.],
            target: [0.; 3],
            up: [0., 1., 0.],
            fov: 60.,
            width: 3,
            height: 2,
        }
    }

    #[tokio::test]
    async fn render_checks_png_payload_and_size_before_no_clobber_publication() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = fixture(dir.path(), ModelFormat::Png).await;
        let view = render_view();
        let target = SavedDelivery::Render(view);
        let destination = target
            .destination(dir.path(), s.id, ModelFormat::Png)
            .unwrap();
        assert!(target
            .destination(dir.path(), s.id, ModelFormat::Ply)
            .is_err());
        assert!(SavedDelivery::Mcp
            .destination(dir.path(), s.id, ModelFormat::Png)
            .is_err());
        s.destination = Some(destination.clone());
        assert!(!s.belongs_to_preview());
        s.render = Some(RenderView { width: 4, ..view });
        let mut buffer = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(view.width, view.height)
            .write_to(&mut buffer, image::ImageFormat::Png)
            .unwrap();
        let png = buffer.into_inner();
        let split = png.len() - 12;
        write_chunk(&s, 0, png[..split].to_vec()).await.unwrap();
        assert!(publish(&s, None).await.is_err());
        write_chunk(&s, split as u64, png[split..].to_vec())
            .await
            .unwrap();
        assert!(publish(&s, None).await.is_err());
        assert!(!destination.parent().unwrap().exists());
        s.render = Some(view);
        let result = publish(&s, None).await.unwrap();
        assert_eq!(result.format, ModelFormat::Png);
        assert_eq!(result.splat_count, 2);
        assert_eq!(result.file_size, png.len() as u64);
        assert_eq!(std::fs::read(&destination).unwrap(), png);
        assert!(publish(&s, None).await.is_err());
        drop(s);
        assert_eq!(image::image_dimensions(&destination).unwrap(), (3, 2));
    }

    #[test]
    fn saved_deliveries_require_a_checked_source_and_use_distinct_owned_names() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let root = dir.path();
        let local = root.join("final.ply");
        let other = outside.path().join("final.ply");
        gaussian_fixture(&local, 2);
        gaussian_fixture(&other, 2);
        let metadata = crate::project::ProjectMetadata::default();
        assert!(check_saved_source(root, &local, &metadata).is_ok());
        assert!(check_saved_source(root, &other, &metadata).is_err());
        let parent = root.canonicalize().unwrap().join("exports");
        for (target, format, name) in [
            (
                SavedDelivery::Cli,
                ModelFormat::Sog,
                format!("cli-{id}.sog"),
            ),
            (
                SavedDelivery::Mcp,
                ModelFormat::Ply,
                format!("mcp-{id}.ply"),
            ),
            (
                SavedDelivery::Render(render_view()),
                ModelFormat::Png,
                format!("render-{id}.png"),
            ),
        ] {
            assert_eq!(
                target.destination(root, id, format).unwrap(),
                parent.join(name)
            );
        }
        assert!(!parent.exists());
    }
    #[tokio::test]
    async fn mcp_publish_is_unique_no_clobber_and_keeps_source_and_gui_exports() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = fixture(dir.path(), ModelFormat::Ply).await;
        let original = std::fs::read(&s.source).unwrap();
        let destination = mcp_directory(dir.path(), false)
            .unwrap()
            .join(format!("mcp-{}.ply", s.id));
        s.destination = Some(destination.clone());
        assert!(!destination.parent().unwrap().exists());
        std::fs::write(dir.path().join("edit.ply"), b"existing GUI export").unwrap();
        publish(&s, None).await.unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), original);
        assert!(publish(&s, None).await.is_err());
        assert_eq!(std::fs::read(&destination).unwrap(), original);
        let temporary = s.output.clone();
        drop(s);
        assert!(!temporary.exists());
        assert!(destination.exists());
        assert_eq!(
            std::fs::read(dir.path().join("final.ply")).unwrap(),
            original
        );
        assert_eq!(
            std::fs::read(dir.path().join("edit.ply")).unwrap(),
            b"existing GUI export"
        );
    }
    #[tokio::test]
    async fn mcp_rejects_redirected_exports_and_holds_target_edit_lock() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(outside.path(), dir.path().join("exports"))
            .expect("temporary symlink permission");
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), dir.path().join("exports")).unwrap();
        assert!(mcp_directory(dir.path(), true).is_err());
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
        let state = PreviewController::default();
        let s = Arc::new(fixture(dir.path(), ModelFormat::Spz).await);
        let project = s.project_id;
        *state.model_export.lock().await = Some(s.clone());
        assert!(ensure_editable(&state, project).await.is_err());
        assert!(ensure_editable(&state, Uuid::new_v4()).await.is_ok());
        release(&state, s.id).await;
        assert!(ensure_editable(&state, project).await.is_ok());
    }
    #[tokio::test]
    async fn prepared_view_reads_before_encoding_without_an_output_and_rechecks_source_and_revision(
    ) {
        let dir = tempfile::tempdir().unwrap();
        let s = fixture(dir.path(), ModelFormat::Spz).await;
        s.encoding.lock().await.writer.take();
        s.owns_output.store(false, Ordering::Relaxed);
        std::fs::remove_file(&s.output).unwrap();
        s.encoding.lock().await.format = None;
        std::fs::write(dir.path().join("edit.spz"), b"existing export").unwrap();
        assert_eq!(read_chunk(&s, false, 0, 3).await.unwrap(), b"ply");
        assert!(!s.output.exists());
        assert!(write_chunk(&s, 0, vec![1]).await.is_err());
        assert!(publish(
            &s,
            Some(ModelValidation {
                splat_count: 2,
                sh_bands: 3
            })
        )
        .await
        .is_err());
        assert!(check_current_export(&s, &s.source, s.revision).is_ok());
        assert!(check_current_export(&s, &s.source, s.revision + 1).is_err());
        assert!(check_current_export(&s, &dir.path().join("replacement.ply"), s.revision).is_err());
        std::fs::OpenOptions::new()
            .append(true)
            .open(&s.source)
            .unwrap()
            .write_all(b"changed")
            .unwrap();
        assert!(read_chunk(&s, false, 0, 3).await.is_err());
        assert!(!s.output.exists());
        assert_eq!(
            std::fs::read(dir.path().join("edit.spz")).unwrap(),
            b"existing export"
        );
        let unowned = s.output.clone();
        std::fs::write(&unowned, b"another file").unwrap();
        drop(s);
        assert_eq!(std::fs::read(unowned).unwrap(), b"another file");
    }

    #[tokio::test]
    async fn invalid_tokens_and_old_cleanup_do_not_touch_current_session() {
        let dir = tempfile::tempdir().unwrap();
        let state = PreviewController::default();
        let s = Arc::new(fixture(dir.path(), ModelFormat::Spz).await);
        *state.model_export.lock().await = Some(s.clone());
        assert!(session(&state, Uuid::new_v4()).await.is_err());
        release(&state, Uuid::new_v4()).await;
        assert!(session(&state, s.id).await.is_ok());
        release(&state, s.id).await;
        assert!(session(&state, s.id).await.is_err());
    }
    #[tokio::test]
    async fn failed_validation_cancel_and_io_error_preserve_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let s = fixture(dir.path(), ModelFormat::Spz).await;
        let original = std::fs::read(&s.source).unwrap();
        let destination = dir.path().join("edit.spz");
        std::fs::write(&destination, b"old export").unwrap();
        write_chunk(&s, 0, vec![1, 2, 3]).await.unwrap();
        assert!(publish(&s, None).await.is_err());
        assert!(publish(
            &s,
            Some(ModelValidation {
                splat_count: 1,
                sh_bands: 3
            })
        )
        .await
        .is_err());
        assert_eq!(std::fs::read(&destination).unwrap(), b"old export");
        // Simulate a partial write/disk error before publication.
        std::fs::write(&s.output, b"truncated").unwrap();
        assert!(publish(
            &s,
            Some(ModelValidation {
                splat_count: 2,
                sh_bands: 3
            })
        )
        .await
        .is_err());
        s.cancel.cancel();
        assert!(publish(
            &s,
            Some(ModelValidation {
                splat_count: 2,
                sh_bands: 3
            })
        )
        .await
        .is_err());
        assert_eq!(std::fs::read(&destination).unwrap(), b"old export");
        assert_eq!(std::fs::read(&s.source).unwrap(), original);
        let ply = fixture(dir.path(), ModelFormat::Ply).await;
        let blocked_destination = dir.path().join("edit.ply");
        std::fs::create_dir(&blocked_destination).unwrap();
        std::fs::write(blocked_destination.join("sentinel"), b"keep").unwrap();
        assert!(publish(&ply, None).await.is_err());
        assert_eq!(
            std::fs::read(blocked_destination.join("sentinel")).unwrap(),
            b"keep"
        );
        assert_eq!(std::fs::read(&ply.output).unwrap(), original);
    }
    #[tokio::test]
    async fn standard_ply_publication_is_atomic_without_compression_or_validation() {
        let dir = tempfile::tempdir().unwrap();
        let s = fixture(dir.path(), ModelFormat::Ply).await;
        let original = std::fs::read(&s.source).unwrap();
        std::fs::write(dir.path().join("edit.ply"), b"old export").unwrap();
        assert!(write_chunk(&s, 0, vec![1]).await.is_err());
        let result = publish(&s, None).await.unwrap();
        assert_eq!(result.file_size, original.len() as u64);
        assert_eq!(
            std::fs::read(dir.path().join("edit.ply")).unwrap(),
            original
        );
        assert_eq!(std::fs::read(&s.source).unwrap(), original);
        assert!(!s.output.exists());
    }
    #[test]
    fn preparation_metadata_has_no_compression_budget_or_permission_fields() {
        let prepared = PreparedModelExport {
            export_id: Uuid::nil(),
            file_size: 3 * 1024 * MIB,
            splat_count: 5_000_000,
            sh_bands: 3,
        };
        let json = serde_json::to_value(prepared).unwrap();
        assert_eq!(json.as_object().unwrap().len(), 4);
        assert_eq!(json["fileSize"], 3 * 1024 * MIB);
        for removed in [
            "estimatedMemoryBytes",
            "memoryBudgetBytes",
            "compressionAllowed",
        ] {
            assert!(json.get(removed).is_none());
        }
    }

    #[test]
    fn virtual_view_accepts_filtered_models_above_former_memory_thresholds() {
        use crate::project::GaussianCrop;
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("source.ply");
        gaussian_fixture(&input, 400_000);
        let mut mask = vec![0; 400_000_usize.div_ceil(8)];
        mask[0] = 1;
        for crop in [
            None,
            Some(GaussianCrop::Sphere {
                center: [0.0; 3],
                radius: 1000.0,
                inverted: false,
            }),
        ] {
            let mut view = EditedPlyView::open(
                &input,
                GaussianTransform::default(),
                GaussianExportEdits {
                    crop,
                    deleted_mask: Some(&mask),
                },
                |_, _| {},
                || Ok(()),
            )
            .unwrap();
            let info = view.info();
            // Demonstrate this really exceeds the old cap, without retaining
            // the removed estimate as a production resource policy.
            let former_estimate = 6 * info.file_size + 128 * info.splat_count + 64 * MIB;
            assert!(former_estimate > 512 * MIB);
            assert_eq!(info.splat_count, 399_999);
            assert_eq!(view.sh_bands(), 3);
            assert!(!view
                .read(info.file_size - 16, 16, || Ok(()))
                .unwrap()
                .is_empty());
            assert!(view.read(0, 1, || Err(SplatError::Cancelled)).is_err());
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert_eq!(inspect_gaussian_ply(&input).unwrap().splat_count, 400_000);
    }
    #[test]
    fn formats_are_a_closed_set_and_paths_are_fixed() {
        assert!(serde_json::from_str::<ModelFormat>("\"../../final.ply\"").is_err());
        assert_eq!(ModelFormat::Sog.filename(), "edit.sog");
        assert_eq!(ModelFormat::CompressedPly.filename(), "edit.compressed.ply");
    }
    #[test]
    fn revision_and_round_trip_require_exact_counts_and_sh() {
        let info = PlyInfo {
            file_size: 10,
            splat_count: 2,
        };
        assert!(check_revision(3, 4).is_err());
        assert!(validate(
            &info,
            3,
            &ModelValidation {
                splat_count: 2,
                sh_bands: 3
            }
        )
        .is_ok());
        assert!(validate(
            &info,
            3,
            &ModelValidation {
                splat_count: 1,
                sh_bands: 3
            }
        )
        .is_err());
        assert!(validate(
            &info,
            3,
            &ModelValidation {
                splat_count: 2,
                sh_bands: 0
            }
        )
        .is_err());
    }
}
