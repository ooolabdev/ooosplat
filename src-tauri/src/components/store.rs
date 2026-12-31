//! Private desktop component store. The caller holds a shared lease through
//! verification and use, or an exclusive lease for installation and removal.
//! A generation is invisible until a single atomic rename of active.json.
mod archive;
mod disk;
mod download;
mod maintenance;
mod migration;
pub(super) mod offline;
#[cfg(test)]
mod tests;

use crate::tasks::{Result, ServiceError};
use disk::Dir;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const IDS: &[&str] = super::catalog::OPTIONAL;
const ACTIVE: &str = "active.json";
const PAYLOAD: &str = "engine";
const BUFFER: usize = 256 * 1024;

pub(super) fn same_volume(a: &Path, b: &Path) -> bool {
    match (Dir::volume(a), Dir::volume(b)) {
        (Some(left), Some(right)) => left == right,
        _ => true, // Reserve space for both when volume identity is unknown.
    }
}

/// Supplied only by the compiled catalogue. The second digest authenticates
/// the exact JSON bytes of the OOC1 index even after the archive is gone.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Package {
    pub id: String,
    pub version: String,
    pub bytes: u64,
    pub installed_bytes: u64,
    pub sha256: String,
    pub index_sha256: String,
    /// Only for reusing an installed build. Old catalogues require an exact match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_sha256: Option<String>,
    pub url: String,
}

#[derive(Debug, Default)]
pub(crate) struct State {
    pub installed: bool,
    pub partial: u64,
    pub invalid: bool,
    pub version: Option<String>,
}

fn invalid() -> ServiceError {
    ServiceError::new("COMPONENT_INVALID", "组件包、文件或安装记录未通过校验")
}

fn missing() -> ServiceError {
    ServiceError::new("COMPONENT_MISSING", "所需版本的组件尚未安装")
}

fn storage(error: io::Error) -> ServiceError {
    if error.kind() == io::ErrorKind::StorageFull {
        ServiceError::new("COMPONENT_SPACE", "可用空间不足，无法安装组件")
    } else {
        ServiceError::new(
            "COMPONENT_STORAGE",
            "无法读写组件文件，请检查存储位置和权限",
        )
    }
}

fn cancelled() -> ServiceError {
    ServiceError::new("CANCELLED", "组件操作已取消")
}

fn check(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    Ok(())
}

async fn blocking<T: Send + 'static>(
    action: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(action)
        .await
        .map_err(|_| ServiceError::new("COMPONENT_STORAGE", "组件文件操作未完成"))?
}

fn digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_version(version: &str) -> bool {
    !version.is_empty() && version.len() <= 256 && !version.chars().any(char::is_control)
}

impl Package {
    pub(super) fn validate(&self) -> Result<()> {
        if !(IDS.contains(&self.id.as_str()) || super::catalog::MODELS.contains(&self.id.as_str()))
            || !valid_version(&self.version)
            || self.bytes == 0
            || self.installed_bytes == 0
            || !digest(&self.sha256)
            || !digest(&self.index_sha256)
            || self.payload_sha256.as_deref().is_some_and(|s| !digest(s))
            || (!self.url.is_empty() && !download::valid_url(&self.url))
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn part(&self) -> String {
        format!("download-{}.part", self.sha256.to_ascii_lowercase())
    }
}

/// Only a selector. Do not use these locally writable digests as trust anchors.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Active {
    id: String,
    version: String,
    sha256: String,
    index_sha256: String,
    generation: Uuid,
}

impl Active {
    fn new(package: &Package) -> Self {
        Self {
            id: package.id.clone(),
            version: package.version.clone(),
            sha256: package.sha256.to_ascii_lowercase(),
            index_sha256: package.index_sha256.to_ascii_lowercase(),
            generation: Uuid::new_v4(),
        }
    }

    fn read(dir: &Dir, id: &str) -> Result<Option<Self>> {
        Self::read_at(dir, id, ACTIVE)
    }

    fn read_at(dir: &Dir, id: &str, name: &str) -> Result<Option<Self>> {
        let Some(raw) = dir.read(name, 4096)? else {
            return Ok(None);
        };
        let active: Self = serde_json::from_slice(&raw).map_err(|_| invalid())?;
        if active.id != id
            || !valid_version(&active.version)
            || !digest(&active.sha256)
            || !digest(&active.index_sha256)
        {
            return Err(invalid());
        }
        Ok(Some(active))
    }

    fn matches(&self, package: &Package) -> bool {
        self.id == package.id
            && self.version == package.version
            && self.sha256.eq_ignore_ascii_case(&package.sha256)
            && self
                .index_sha256
                .eq_ignore_ascii_case(&package.index_sha256)
    }

    // A lightweight hint only. Same-version repacks need the file table,
    // not a scan of multi-GiB payloads or a new download.
    fn check_install(&self, dir: &Dir, package: &Package) -> Result<()> {
        self.check_layout(dir)?;
        if !self.matches(package) {
            let slot = dir.child(&self.name(), false)?.ok_or_else(invalid)?;
            archive::check_repack(&slot, self, package)?;
        }
        Ok(())
    }

    fn name(&self) -> String {
        format!("ooc-{}", self.generation.simple())
    }

    fn temporary(&self) -> String {
        format!(".activate-{}.tmp", self.generation.simple())
    }

    fn index(&self) -> String {
        format!("index-{}.json", self.index_sha256.to_ascii_lowercase())
    }

    fn check_layout(&self, dir: &Dir) -> Result<()> {
        let slot = dir.child(&self.name(), false)?.ok_or_else(invalid)?;
        slot.child(PAYLOAD, false)?.ok_or_else(invalid)?;
        if !matches!(slot.size(&self.index())?, Some(1..=archive::INDEX_LIMIT)) {
            return Err(invalid());
        }
        Ok(())
    }

    fn publish(
        &self,
        dir: &Dir,
        previous: Option<&Active>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        check(cancel)?;
        let record = serde_json::to_vec(self).map_err(|_| invalid())?;
        let temp = self.temporary();
        dir.write_new(&temp, &record)?;
        let publish = (|| {
            if Self::read(dir, &self.id)?.as_ref() != previous
                || Self::read_at(dir, &self.id, &temp)?.as_ref() != Some(self)
            {
                return Err(invalid());
            }
            check(cancel)?;
            dir.publish(&temp, ACTIVE, previous.is_some())
        })();
        if publish.is_err()
            && matches!(Self::read_at(dir, &self.id, &temp), Ok(Some(value)) if &value == self)
        {
            let _ = dir.remove_file(&temp);
        }
        // A failure after the commit cannot roll it back.
        if publish.is_ok() {
            let _ = dir.sync();
        }
        publish
    }
}

fn component(root: &Path, id: &str, create: bool) -> Result<Option<Dir>> {
    if !IDS.contains(&id) {
        return Err(invalid());
    }
    let Some(root) = Dir::walk(root, create)? else {
        return Ok(None);
    };
    root.child(id, create)
}

/// Dependency checks also cover versions no longer in the current catalogue.
/// A damaged selector must not be interpreted as permission to remove a runtime.
pub(crate) fn present(root: &Path, id: &str) -> Result<bool> {
    let Some(dir) = component(root, id, false)? else {
        return Ok(false);
    };
    let Some(active) = Active::read(&dir, id)? else {
        return Ok(false);
    };
    active.check_layout(&dir)?;
    Ok(true)
}

/// A bounded status hint. Reading status never creates directories, reads
/// executable contents, starts a transfer or substitutes for verify().
pub(crate) fn state(root: &Path, package: &Package) -> State {
    let mut status = State::default();
    let mut inspect = || -> Result<()> {
        package.validate()?;
        let Some(dir) = component(root, &package.id, false)? else {
            return Ok(());
        };
        status.partial = dir.size(&package.part())?.unwrap_or(0);
        if status.partial > package.bytes {
            status.partial = 0;
            return Err(invalid());
        }
        if let Some(active) = Active::read(&dir, &package.id)? {
            status.version = Some(active.version.clone());
            if active.version == package.version {
                active.check_install(&dir, package)?;
                status.installed = true;
            } else {
                active.check_layout(&dir)?;
            }
        }
        Ok(())
    };
    if inspect().is_err() {
        status.invalid = true;
    }
    status
}

// The legacy downloader remains covered by its range/rollback tests. Desktop
// imports always use the offline path, including builds with old URL fields.
#[cfg(test)]
pub(crate) async fn install(
    root: &Path,
    package: &Package,
    source: Option<&Path>,
    cancel: &CancellationToken,
    progress: impl Fn(u64) + Send + Sync,
) -> Result<()> {
    check(cancel)?;
    package.validate()?;
    let dir = component(root, &package.id, true)?.ok_or_else(invalid)?;
    let previous = Active::read(&dir, &package.id)?;
    let file = match source {
        Some(path) => {
            // Never stage a local import over a resumable download.
            let file = disk::source(path)?;
            download::authenticate(file, package, cancel, &progress).await?
        }
        None => download::fetch(&dir, package, cancel, &progress).await?,
    };
    install_file(dir, package, previous, file, source.is_none(), cancel).await
}

async fn install_file(
    dir: Dir,
    package: &Package,
    previous: Option<Active>,
    file: File,
    downloaded: bool,
    cancel: &CancellationToken,
) -> Result<()> {
    check(cancel)?;
    let package = package.clone();
    // Dropping a JoinHandle cannot stop spawn_blocking. Signal the worker
    // before an abandoned install loses the maintenance lease.
    let cancel = cancel.child_token();
    let _on_drop = cancel.clone().drop_guard();
    blocking(move || {
        activate(&dir, &package, file, previous.as_ref(), &cancel)?;
        if downloaded {
            let _ = dir.remove_file(&package.part());
        }
        Ok(())
    })
    .await
}

fn activate(
    dir: &Dir,
    package: &Package,
    file: File,
    previous: Option<&Active>,
    cancel: &CancellationToken,
) -> Result<()> {
    check(cancel)?;
    let active = Active::new(package);
    let slot = dir.create_dir(&active.name())?;
    let result = (|| {
        archive::unpack(&slot, file, package, &active, cancel)?;
        slot.sync()?;
        dir.sync()?;
        active.publish(dir, previous, cancel)
    })();
    drop(slot);
    if result.is_err() {
        // A crash at the same point leaves an unreferenced generation which
        // maintenance can recognize by its index. Never touch the old slot.
        let _ = maintenance::discard(dir, &active.name(), &package.id);
    }
    result
}

pub(crate) async fn verify(
    root: &Path,
    package: &Package,
    cancel: &CancellationToken,
) -> Result<PathBuf> {
    let root = root.to_owned();
    let package = package.clone();
    let cancel = cancel.child_token();
    let _on_drop = cancel.clone().drop_guard();
    blocking(move || {
        check(&cancel)?;
        package.validate()?;
        let dir = component(&root, &package.id, false)?.ok_or_else(missing)?;
        let active = Active::read(&dir, &package.id)?.ok_or_else(missing)?;
        if active.version != package.version {
            return Err(missing());
        }
        let slot = dir.child(&active.name(), false)?.ok_or_else(invalid)?;
        let engine = archive::verify(&slot, &active, &package, &cancel, None)?;
        if Active::read(&dir, &package.id)?.as_ref() != Some(&active) {
            return Err(invalid());
        }
        check(&cancel)?;
        Ok(engine)
    })
    .await
}

pub(crate) async fn remove(root: &Path, id: &str) -> Result<()> {
    let root = root.to_owned();
    let id = id.to_owned();
    blocking(move || maintenance::remove(&root, &id)).await
}

pub(crate) async fn cleanup(root: &Path, keep: &[Package]) -> Result<u64> {
    let root = root.to_owned();
    let keep = keep.to_vec();
    blocking(move || maintenance::cleanup(&root, &keep)).await
}

/// Populate an existing empty directory without changing the current root or
/// the user's settings. The caller switches roots after this future succeeds.
pub(crate) async fn migrate(
    root: &Path,
    destination: &Path,
    packages: &[Package],
    cancel: &CancellationToken,
) -> Result<()> {
    let root = root.to_owned();
    let destination = destination.to_owned();
    let packages = packages.to_vec();
    let cancel = cancel.child_token();
    let _on_drop = cancel.clone().drop_guard();
    blocking(move || migration::copy(&root, &destination, &packages, &cancel)).await
}
