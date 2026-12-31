//! Optional mask assets. Only the compiled allowlist can contribute a URL,
//! relative name, revision or digest. Reading status never downloads anything.
use crate::{components::hardware, project::catalog::app_data_root};
use ooo_splat_inference::{mask::MaskModels, Asset};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

type Result<T> = std::result::Result<T, &'static str>;
pub(crate) const LOCK: &str = include_str!("../../engines/mask-models.json");
#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Model {
    id: String,
    name: String,
    repo: String,
    version: String,
    license: String,
    files: Vec<FileSpec>,
}
#[derive(Debug, Deserialize, Serialize)]
struct FileSpec {
    path: String,
    bytes: u64,
    sha256: String,
}
fn models() -> &'static [Model] {
    static MODELS: OnceLock<Vec<Model>> = OnceLock::new();
    MODELS.get_or_init(|| serde_json::from_str(LOCK).expect("compiled mask model catalog"))
}
fn model(id: &str) -> Result<&'static Model> {
    models().iter().find(|m| m.id == id).ok_or("unknown")
}
pub(crate) fn model_bytes(id: &str) -> Option<u64> {
    model(id).ok().map(Model::bytes)
}
pub(crate) fn model_revision(id: &str) -> Option<&'static str> {
    model(id).ok().map(|m| m.version.as_str())
}
// Inference takes a shared lease for all frames in a batch. Never queue a
// removal behind a running generation, or block the UI waiting for a worker.
static ACTIVE: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());
pub(crate) fn acquire() -> Result<tokio::sync::RwLockReadGuard<'static, ()>> {
    ACTIVE.try_read().map_err(|_| "busy")
}

pub(crate) fn revisions(text: bool) -> Vec<&'static Model> {
    models()
        .iter()
        .filter(|m| m.id == "sam" || (text && m.id == "dino"))
        .collect()
}
pub(crate) fn root() -> Result<PathBuf> {
    Ok(app_data_root().map_err(|_| "storage")?.join("mask-models"))
}
fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.is_symlink()
}
fn inspect(path: &Path, directory: bool) -> Result<Option<u64>> {
    match fs::symlink_metadata(path) {
        Ok(m) if !is_link(&m) && (if directory { m.is_dir() } else { m.is_file() }) => {
            Ok(Some(m.len()))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        _ => Err("storage"),
    }
}
fn create(path: &Path) -> Result<()> {
    if inspect(path, true)?.is_none() {
        fs::create_dir(path).map_err(storage)?;
    }
    Ok(())
}
fn storage(error: io::Error) -> &'static str {
    if error.kind() == io::ErrorKind::StorageFull {
        "space"
    } else {
        "storage"
    }
}
impl FileSpec {
    fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap()
    }
    fn verify(&self, file: &Path) -> Result<()> {
        if inspect(file, false)? != Some(self.bytes)
            || ooo_splat_inference::sha256(file).map_err(|_| "storage")? != self.sha256
        {
            return Err("invalid");
        }
        Ok(())
    }
}
impl Model {
    fn dir(&self, root: &Path) -> PathBuf {
        root.join(format!("{}-{}", self.id, self.version))
    }
    fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.bytes).sum()
    }
    fn check(&self, dir: &Path) -> Result<()> {
        if inspect(dir, true)?.is_none() {
            return Err("missing");
        }
        for f in &self.files {
            f.verify(&dir.join(f.name()))?
        }
        Ok(())
    }

    fn asset(&self, root: &Path, name: &str) -> Result<Asset> {
        let f = self
            .files
            .iter()
            .find(|f| f.name() == name)
            .ok_or("invalid")?;
        let path = self.dir(root).join(name);
        if inspect(&path, false)? != Some(f.bytes) {
            return Err("invalid");
        }
        Ok(Asset {
            path,
            sha256: f.sha256.clone(),
        })
    }
}
/// Passive discovery only. A matching file length is not proof of installation.
/// Check each directory before looking at its children, including Windows
/// reparse points. Never open weights, create directories or follow a model link.
pub(crate) fn installation_hint(model: &Model, profile: &Path) -> &'static str {
    let root = profile.join("mask-models");
    let dir = model.dir(&root);
    for path in [profile, root.as_path(), dir.as_path()] {
        match fs::symlink_metadata(path) {
            Ok(meta) if is_link(&meta) || !meta.is_dir() => return "invalid",
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return "missing",
            Err(_) => return "unknown",
        }
    }
    for file in &model.files {
        match fs::symlink_metadata(dir.join(file.name())) {
            Ok(meta) if !is_link(&meta) && meta.is_file() && meta.len() == file.bytes => {}
            Ok(_) => return "invalid",
            // A published model directory with missing members is incomplete.
            Err(e) if e.kind() == io::ErrorKind::NotFound => return "invalid",
            Err(_) => return "unknown",
        }
    }
    "unverified"
}

// The worker independently verifies every referenced digest before execution.
pub(crate) async fn verify_installed(text: bool) -> Result<()> {
    #[cfg(feature = "e2e")]
    if crate::testing::mask_fixture() {
        return Ok(());
    }
    tokio::task::spawn_blocking(move || {
        let _lease = acquire()?;
        let root = root()?;
        inspect(&root, true)?.ok_or("missing")?;
        for model in revisions(text) {
            model.check(&model.dir(&root))?;
        }
        Ok(())
    })
    .await
    .map_err(|_| "storage")?
}
pub(crate) fn assets(text: bool) -> Result<MaskModels> {
    let root = root()?;
    inspect(&root, true)?.ok_or("missing")?;
    let sam = model("sam")?;
    let dino = model("dino")?;
    inspect(&sam.dir(&root), true)?.ok_or("missing")?;
    if text {
        inspect(&dino.dir(&root), true)?.ok_or("missing")?;
    }
    Ok(MaskModels {
        encoder: sam.asset(&root, "vision_encoder.onnx")?,
        encoder_data: sam.asset(&root, "vision_encoder.onnx_data")?,
        decoder: sam.asset(&root, "prompt_encoder_mask_decoder.onnx")?,
        decoder_data: sam.asset(&root, "prompt_encoder_mask_decoder.onnx_data")?,
        detector: text.then(|| dino.asset(&root, "model.onnx")).transpose()?,
        vocabulary: text.then(|| dino.asset(&root, "vocab.txt")).transpose()?,
    })
}

#[derive(Default)]
pub(crate) struct Transfers(Mutex<Option<(String, CancellationToken)>>);
pub(crate) struct Lease<'a>(&'a Transfers);
impl Drop for Lease<'_> {
    fn drop(&mut self) {
        if let Ok(mut v) = self.0 .0.lock() {
            v.take();
        }
    }
}
impl Transfers {
    pub(crate) fn reserve(&self, id: &str) -> Result<(Lease<'_>, CancellationToken)> {
        let mut state = self.0.lock().map_err(|_| "busy")?;
        if state.is_some() {
            return Err("busy");
        }
        let cancel = CancellationToken::new();
        *state = Some((id.into(), cancel.clone()));
        Ok((Lease(self), cancel))
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    model: &'static Model,
    bytes: u64,
    state: &'static str,
    partial: u64,
}
fn staging(model: &Model, root: &Path, offline: bool) -> PathBuf {
    model
        .dir(root)
        .with_extension(if offline { "import" } else { "partial" })
}
fn list_at(root: &Path) -> Result<Vec<Status>> {
    inspect(root, true)?;
    Ok(models()
        .iter()
        .map(|m| {
            let dir = m.dir(root);
            let partial = staging(m, root, false);
            let state = match m.check(&dir) {
                Ok(()) => "installed",
                Err("missing") => "missing",
                Err(_) => "invalid",
            };
            let bytes = if state != "installed" && inspect(&partial, true).ok().flatten().is_some()
            {
                m.files
                    .iter()
                    .map(|f| {
                        inspect(&partial.join(f.name()), false)
                            .ok()
                            .flatten()
                            .unwrap_or(0)
                            .min(f.bytes)
                    })
                    .sum()
            } else {
                0
            };
            Status {
                model: m,
                bytes: m.bytes(),
                state,
                partial: bytes,
            }
        })
        .collect())
}

pub(crate) async fn mask_model_status() -> Result<Vec<Status>> {
    tokio::task::spawn_blocking(|| list_at(&root()?))
        .await
        .map_err(|_| "storage")?
}

// Only the local settings UI needs installation paths. Do not expose the
// account's home directory through the shared CLI/MCP catalogue.
#[derive(Serialize)]
pub(crate) struct DesktopModel {
    #[serde(flatten)]
    status: Status,
    path: Option<PathBuf>,
}

#[tauri::command]
pub(crate) async fn desktop_mask_models() -> Result<Vec<DesktopModel>> {
    let root = root()?;
    Ok(mask_model_status()
        .await?
        .into_iter()
        .map(|status| DesktopModel {
            path: (status.state != "missing").then(|| status.model.dir(&root)),
            status,
        })
        .collect())
}

#[tauri::command]
pub(crate) fn pause_mask_model(id: String, transfers: tauri::State<'_, Transfers>) -> Result<()> {
    if let Some((current, token)) = transfers.0.lock().map_err(|_| "busy")?.as_ref() {
        if current == &id {
            token.cancel();
        }
    }
    Ok(())
}

#[derive(Clone, Serialize)]
pub(crate) struct Progress {
    received: u64,
    total: u64,
}

async fn verify(f: &'static FileSpec, path: PathBuf) -> Result<()> {
    tokio::task::spawn_blocking(move || f.verify(&path))
        .await
        .map_err(|_| "storage")?
}
mod download;

pub(crate) const SPACE_RESERVE: u64 = 64 * 1024 * 1024;

fn write_budget(path: &Path) -> Result<u64> {
    hardware::disk(path)
        .map(|bytes| bytes.saturating_sub(SPACE_RESERVE))
        .ok_or("storage")
}

async fn check_transfer_space(
    m: &'static Model,
    stage: &Path,
    budget: u64,
    cancel: &CancellationToken,
) -> Result<()> {
    // A repair keeps the installed copy live. Both import and HTTP resume
    // write a new inode (including any prefix); a part can have other hard
    // links. Credit only complete, verified members in this exact stage.
    if cancel.is_cancelled() {
        return Err("paused");
    }
    let mut needed = m.bytes();
    if needed <= budget {
        return Ok(());
    }
    if inspect(stage, true)?.is_some() {
        for f in &m.files {
            if cancel.is_cancelled() {
                return Err("paused");
            }
            let path = stage.join(f.name());
            if inspect(&path, false)? == Some(f.bytes) {
                match verify(f, path).await {
                    Ok(()) => needed -= f.bytes,
                    Err("invalid") => {}
                    Err(error) => return Err(error),
                }
                if needed <= budget {
                    return Ok(());
                }
            }
        }
    }
    Err("space")
}

async fn install(
    root: &Path,
    m: &'static Model,
    offline: Option<&Path>,
    notify: impl Fn(Progress),
    cancel: &CancellationToken,
) -> Result<()> {
    // Every path (new download, repair, resume and offline import) enters
    // here. Model installation needs only the CPU path, never a GPU probe.
    hardware::admit_model(m.bytes())?;
    let root_exists = inspect(root, true)?.is_some();
    let dir = m.dir(root);
    let repair = inspect(&dir, true)?.is_some();
    if repair {
        known_files(m, &dir)?;
        let current = dir.clone();
        match tokio::task::spawn_blocking(move || m.check(&current))
            .await
            .map_err(|_| "storage")?
        {
            Err("invalid") => {}
            Ok(()) => return Err("exists"),
            Err(error) => return Err(error),
        }
    }
    let stage = staging(m, root, offline.is_some());
    if let Some(source) = offline {
        if !source.is_absolute() || inspect(source, true)?.is_none() {
            return Err("invalid");
        }
    }
    inspect(&stage, true)?;
    check_transfer_space(m, &stage, write_budget(&stage)?, cancel).await?;
    if !root_exists {
        fs::create_dir_all(root.parent().ok_or("storage")?).map_err(storage)?;
        create(root)?;
    }
    create(&stage)?;
    let mut http = if offline.is_some() {
        None
    } else {
        Some(download::Download::new()?)
    };
    let mut base = 0;
    for f in &m.files {
        if cancel.is_cancelled() {
            return Err("paused");
        }
        let path = stage.join(f.name());
        let n = inspect(&path, false)?.unwrap_or_default();
        let report = |received| {
            notify(Progress {
                received: base + received,
                total: m.bytes(),
            })
        };
        if n == f.bytes {
            match verify(f, path.clone()).await {
                Ok(()) => {
                    report(n);
                    base += n;
                    continue;
                }
                Err("invalid") => {}
                Err(error) => return Err(error),
            }
        }
        if write_budget(&stage)? < f.bytes {
            return Err("space");
        }
        if let Some(from) = offline {
            let src = from.join(f.name());
            if inspect(&src, false)? != Some(f.bytes) {
                return Err("invalid");
            }
            let tmp = tempfile::NamedTempFile::new_in(&stage).map_err(storage)?;
            let mut input = tokio::fs::File::open(src)
                .await
                .map_err(storage)?
                .take(f.bytes);
            let mut dst = tokio::fs::File::from_std(tmp.reopen().map_err(storage)?);
            tokio::io::copy(&mut input, &mut dst)
                .await
                .map_err(storage)?;
            dst.sync_all().await.map_err(storage)?;
            drop(dst);
            tmp.persist(&path).map_err(|e| storage(e.error))?;
            verify(f, path).await?;
        } else if let Some(client) = &mut http {
            client
                .fetch_file(m, f, &path, if n < f.bytes { n } else { 0 }, report)
                .await?;
        }
        report(f.bytes);
        base += f.bytes;
    }
    if cancel.is_cancelled() {
        return Err("paused");
    }
    // A crashed import or a file manager can leave unrelated entries in
    // staging. They must never enter the installed model, or be deleted.
    if fs::read_dir(&stage).map_err(storage)?.count() == m.files.len() {
        publish(m, root, &stage, repair)?;
    } else {
        let clean = tempfile::tempdir_in(root).map_err(storage)?;
        for f in &m.files {
            let from = stage.join(f.name());
            let to = clean.path().join(f.name());
            if fs::hard_link(&from, &to).is_err() {
                if write_budget(clean.path())? < f.bytes {
                    return Err("space");
                }
                tokio::fs::copy(from, &to).await.map_err(storage)?;
            }
            verify(f, to).await?;
        }
        if cancel.is_cancelled() {
            return Err("paused");
        }
        publish(m, root, clean.path(), repair)?;
        let _ = clean.keep();
        let _ = discard_parts(m, &stage);
    }
    let _ = discard_parts(m, &staging(m, root, offline.is_none()));
    Ok(())
}

pub(crate) async fn installed_at(root: &Path, id: &str) -> Result<bool> {
    let m = model(id)?;
    let root = root.to_owned();
    tokio::task::spawn_blocking(move || {
        inspect(&root, true)?;
        match m.check(&m.dir(&root)) {
            Ok(()) => Ok(true),
            Err("missing" | "invalid") => Ok(false),
            Err(error) => Err(error),
        }
    })
    .await
    .map_err(|_| "storage")?
}

/// Only a private staging directory below the mask root may be published.
/// The archive manifest is not a replacement for the inference lock.
pub(crate) fn publish_archive(
    root: &Path,
    id: &str,
    revision: &str,
    candidate: &Path,
    cancel: &CancellationToken,
) -> Result<()> {
    let m = model(id)?;
    if revision != m.version || !candidate.starts_with(root) {
        return Err("invalid");
    }
    hardware::admit_model(m.bytes())?;
    m.check(candidate)?;
    if fs::read_dir(candidate).map_err(storage)?.count() != m.files.len() {
        return Err("invalid");
    }
    let repair = inspect(&m.dir(root), true)?.is_some();
    if cancel.is_cancelled() {
        return Err("paused");
    }
    publish(m, root, candidate, repair)?;
    for offline in [true, false] {
        let _ = discard_parts(m, &staging(m, root, offline));
    }
    Ok(())
}

// Do not unpublish the old copy during a repair download. A pause, a bad
// replacement or a currently active batch must leave the installed tree intact.
fn publish(m: &Model, root: &Path, candidate: &Path, repair: bool) -> Result<()> {
    let dir = m.dir(root);
    if !repair {
        if inspect(&dir, true)?.is_some() {
            return Err("exists");
        }
        return fs::rename(candidate, dir).map_err(storage);
    }
    let _idle = ACTIVE.try_write().map_err(|_| "busy")?;
    known_files(m, &dir)?;
    match m.check(&dir) {
        Err("invalid") => {}
        Ok(()) => return Err("exists"),
        Err(error) => return Err(error),
    }
    let previous = root.join(format!(".retired-{}", uuid::Uuid::new_v4()));
    fs::rename(&dir, &previous).map_err(storage)?;
    if let Err(e) = fs::rename(candidate, &dir) {
        fs::rename(&previous, &dir).map_err(storage)?;
        return Err(storage(e));
    }
    let _ = discard_parts(m, &previous);
    Ok(())
}

fn known_files(m: &Model, dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = vec![];
    if inspect(dir, true)?.is_some() {
        for f in &m.files {
            let path = dir.join(f.name());
            if inspect(&path, false)?.is_some() {
                files.push(path);
            }
        }
    }
    Ok(files)
}

fn discard_parts(m: &Model, dir: &Path) -> Result<()> {
    for path in known_files(m, dir)? {
        fs::remove_file(path).map_err(storage)?;
    }
    if inspect(dir, true)?.is_some() && fs::read_dir(dir).map_err(storage)?.next().is_none() {
        fs::remove_dir(dir).map_err(storage)?;
    }
    Ok(())
}

fn remove_at(m: &Model, root: &Path) -> Result<()> {
    let dir = m.dir(root);
    inspect(&dir, true)?.ok_or("missing")?;
    // Check every known entry before touching even the first one. Unpublish
    // the directory in a single rename, then remove only named model files.
    known_files(m, &dir)?;
    let retired = root.join(format!(".retired-{}", uuid::Uuid::new_v4()));
    fs::rename(dir, &retired).map_err(storage)?;
    discard_parts(m, &retired)
}

#[tauri::command]
pub(crate) async fn install_mask_model(
    id: String,
    revision: String,
    offline: Option<PathBuf>,
    on_progress: tauri::ipc::Channel<Progress>,
    transfers: tauri::State<'_, Transfers>,
) -> Result<()> {
    let m = model(&id)?;
    if revision != m.version {
        return Err("invalid");
    }
    let (_lease, cancel) = transfers.reserve(&id)?;
    let root = root()?;
    if let Some(source) = offline.as_deref() {
        hardware::admit_model(m.bytes())?;
        if crate::components::import_mask_archive(&root, &id, source, &cancel, |received, total| {
            if on_progress.send(Progress { received, total }).is_err() {
                cancel.cancel();
            }
        })
        .await?
        {
            return Ok(());
        }
        // Older offline downloads contained the original, flat model files.
        // Only take this path if no matching archive was present.
        if !m.files.iter().any(|f| source.join(f.name()).is_file()) {
            return Err("missingPackage");
        }
    }
    tokio::select! {
        biased;
        _=cancel.cancelled()=>Err("paused"),
        result=install(&root,m,offline.as_deref(),|event|{ if on_progress.send(event).is_err(){cancel.cancel();} },&cancel)=>result,
    }
}

#[tauri::command]
pub(crate) fn remove_mask_model(
    id: String,
    revision: String,
    transfers: tauri::State<'_, Transfers>,
) -> Result<()> {
    let m = model(&id)?;
    if revision != m.version {
        return Err("invalid");
    }
    let (_lease, _) = transfers.reserve(&id)?;
    let _idle = ACTIVE.try_write().map_err(|_| "busy")?;
    let root = root()?;
    inspect(&root, true)?.ok_or("missing")?;
    remove_at(m, &root)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod admission_tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::sync::LazyLock;

    static SAMPLE: LazyLock<Model> = LazyLock::new(|| {
        let mut m = serde_json::from_str::<Vec<Model>>(LOCK).unwrap().remove(0);
        m.files.truncate(2);
        for f in &mut m.files {
            f.bytes = 3;
            f.sha256 = format!("{:x}", Sha256::digest(b"abc"));
        }
        m
    });

    #[tokio::test]
    async fn admission_counts_the_whole_transfer_and_only_credits_verified_stage_files() {
        let tmp = tempfile::tempdir().unwrap();
        let m = &*SAMPLE;
        let stage = staging(m, tmp.path(), false);
        let cancel = CancellationToken::new();
        let check = |bytes| check_transfer_space(m, &stage, bytes, &cancel);
        assert_eq!(check(5).await, Err("space"));
        assert_eq!(check(6).await, Ok(()));
        assert!(!stage.exists());
        fs::create_dir(&stage).unwrap();
        let file = stage.join(m.files[0].name());
        for invalid in [b"ab".as_slice(), b"bad", b"abcd"] {
            fs::write(&file, invalid).unwrap();
            assert_eq!(check(5).await, Err("space"));
            assert_eq!(fs::read(&file).unwrap(), invalid);
        }
        fs::write(&file, b"abc").unwrap();
        assert_eq!(check(2).await, Err("space"));
        assert_eq!(check(3).await, Ok(()));
        let import = staging(m, tmp.path(), true);
        assert_eq!(
            check_transfer_space(m, &import, 3, &cancel).await,
            Err("space")
        );
        cancel.cancel();
        assert_eq!(check(3).await, Err("paused"));
    }

    #[tokio::test]
    async fn ram_rejection_precedes_writes_and_preserves_repair_and_resume_data() {
        static HUGE: LazyLock<Model> = LazyLock::new(|| {
            let mut m = serde_json::from_str::<Vec<Model>>(LOCK).unwrap().remove(0);
            m.files.truncate(1);
            m.files[0].bytes = u64::MAX;
            m
        });
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("models");
        let m = &*HUGE;
        let cancel = CancellationToken::new();
        let run = |source| install(&root, m, source, |_| panic!("unexpected write"), &cancel);
        assert_eq!(run(None).await, Err("COMPONENT_RAM_INSUFFICIENT"));
        assert!(!root.exists());
        let dir = m.dir(&root);
        fs::create_dir_all(&dir).unwrap();
        let current = dir.join(m.files[0].name());
        fs::write(&current, b"current").unwrap();
        for source in [None, Some(tmp.path())] {
            let stage = staging(m, &root, source.is_some());
            fs::create_dir(&stage).unwrap();
            let part = stage.join(m.files[0].name());
            fs::write(&part, b"partial").unwrap();
            assert_eq!(run(source).await, Err("COMPONENT_RAM_INSUFFICIENT"));
            assert_eq!(fs::read(&part).unwrap(), b"partial");
            assert_eq!(fs::read(&current).unwrap(), b"current");
        }
    }
}
