//! Bounded snapshots of the exact files a step consumed or produced. Never
//! copy links, reuse an output inode, or write through an upstream path.

use super::{check_cancel, invalid_output, Fingerprint, Result, ServiceError};
use crate::engines::colmap::sfm_identity;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, Metadata, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
    time::SystemTime,
};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

// Enforce limits while enumerating, before creating the first destination
// file. A file growing after enumeration is also bounded during the copy.
const MAX_DEPTH: usize = 32;
const MAX_ENTRIES: usize = 100_000;
const MAX_OBJECT_BYTES: u64 = 128 * 1024 * 1024 * 1024;

fn unsafe_path() -> ServiceError {
    ServiceError::new(
        "ARTIFACT_UNSAFE_PATH",
        "产物路径须独立，不能包含重定向、特殊文件或重叠目录",
    )
}

fn too_large() -> ServiceError {
    ServiceError::new(
        "ARTIFACT_TOO_LARGE",
        "产物目录超过 32 层、100000 个条目或 128 GiB 的复制上限",
    )
}

fn plain(metadata: &Metadata) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(unsafe_path());
        }
    }
    if !metadata.is_file() && !metadata.is_dir() {
        return Err(unsafe_path());
    }
    Ok(())
}

/// Check from the filesystem root down. Canonicalizing first would conceal
/// links in ancestor directories, especially Windows junctions.
fn checked(path: &Path) -> Result<Option<Metadata>> {
    if !path.is_absolute() || path.to_str().is_none() {
        return Err(unsafe_path());
    }
    for part in path.components() {
        if matches!(part, Component::ParentDir) {
            return Err(unsafe_path());
        }
        #[cfg(windows)]
        if matches!(part, Component::Normal(name) if name.as_encoded_bytes().contains(&b':')) {
            return Err(unsafe_path());
        }
    }
    for parent in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let metadata = match fs::symlink_metadata(parent) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        plain(&metadata)?;
        if parent == path {
            return Ok(Some(metadata));
        }
        if !metadata.is_dir() {
            return Err(unsafe_path());
        }
    }
    Err(unsafe_path())
}

pub(super) fn check_index(path: &Path) -> Result<bool> {
    match checked(path)? {
        Some(metadata) if !metadata.is_file() => Err(unsafe_path()),
        Some(_) => Ok(true),
        // Let the durable reader handle a transient not-found during a
        // Windows atomic replacement when the parent already exists.
        None => Ok(checked(path.parent().ok_or_else(unsafe_path)?)?.is_some()),
    }
}

pub(super) fn canonical_if_present(path: &Path) -> Result<Option<PathBuf>> {
    Ok(checked(path)?.map(|_| fs::canonicalize(path)).transpose()?)
}

pub(super) fn canonical(path: &Path) -> Result<PathBuf> {
    canonical_if_present(path)?
        .ok_or_else(|| ServiceError::new("MISSING_INPUT", "找不到输入或产物"))
}

pub(super) fn check_destination(root: &Path, path: &Path) -> Result<()> {
    if checked(path)?.is_some() {
        return Err(ServiceError::new("OUTPUT_EXISTS", "请选择新的输出位置"));
    }
    let parent = canonical(path.parent().ok_or_else(unsafe_path)?)?;
    require_external(
        root,
        &parent.join(path.file_name().ok_or_else(unsafe_path)?),
    )
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// root need not exist during a read-only preflight. Resolve its nearest
/// existing ancestor so the test works with verbatim Windows paths too.
pub(super) fn require_external(root: &Path, path: &Path) -> Result<()> {
    checked(root)?;
    for parent in root.ancestors() {
        match fs::canonicalize(parent) {
            Ok(base) => {
                let tail = root.strip_prefix(parent).map_err(|_| unsafe_path())?;
                if overlaps(&base.join(tail), path) {
                    return Err(unsafe_path());
                }
                return Ok(());
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Err(unsafe_path())
}

#[derive(Eq, PartialEq)]
struct Entry {
    relative: PathBuf,
    size: Option<u64>,
    modified: Option<SystemTime>,
}

impl Entry {
    fn under(&self, root: &Path) -> PathBuf {
        if self.relative.as_os_str().is_empty() {
            root.to_path_buf()
        } else {
            root.join(&self.relative)
        }
    }
}

#[derive(Default, Eq, PartialEq)]
struct Inventory {
    entries: Vec<Entry>,
    bytes: u64,
    files: u64,
}

pub(super) struct VerifiedPly {
    pub path: PathBuf,
    pub sha256: String,
}

pub(super) struct Snapshot {
    content: Fingerprint,
    pub final_ply: Option<VerifiedPly>,
}

impl Inventory {
    fn scan(path: &Path, cancel: &CancellationToken) -> Result<Self> {
        checked(path)?.ok_or_else(invalid_output)?;
        let mut inventory = Self::default();
        inventory.visit(path, path, 0, cancel)?;
        inventory
            .entries
            .sort_unstable_by(|a, b| a.relative.cmp(&b.relative));
        if inventory.bytes == 0 {
            return Err(invalid_output());
        }
        Ok(inventory)
    }

    fn visit(
        &mut self,
        root: &Path,
        path: &Path,
        depth: usize,
        cancel: &CancellationToken,
    ) -> Result<()> {
        check_cancel(cancel)?;
        if depth > MAX_DEPTH || self.entries.len() >= MAX_ENTRIES {
            return Err(too_large());
        }
        let metadata = fs::symlink_metadata(path)?;
        plain(&metadata)?;
        let relative = path.strip_prefix(root).map_err(|_| unsafe_path())?;
        if relative.to_str().is_none() {
            return Err(unsafe_path());
        }
        let size = metadata.is_file().then_some(metadata.len());
        if let Some(bytes) = size {
            self.files += 1;
            self.bytes = self.bytes.checked_add(bytes).ok_or_else(too_large)?;
        }
        self.entries.push(Entry {
            relative: relative.to_path_buf(),
            size,
            modified: metadata.modified().ok(),
        });
        if metadata.is_dir() {
            for entry in fs::read_dir(path)? {
                self.visit(root, &entry?.path(), depth + 1, cancel)?;
            }
        }
        Ok(())
    }

    fn capture(
        &self,
        path: &Path,
        destination: Option<&Path>,
        cancel: &CancellationToken,
    ) -> Result<Snapshot> {
        let mut tree = Sha256::new();
        let mut buffer = if destination.is_some() {
            vec![0; 256 * 1024]
        } else {
            Vec::new()
        };
        let directory = self.entries[0].size.is_none();
        let mut sha256 = String::new();
        let mut final_ply = None;
        for entry in &self.entries {
            check_cancel(cancel)?;
            let source = entry.under(path);
            let target = destination.map(|root| entry.under(root));
            sfm_identity::bytes(&mut tree, entry.relative.as_os_str().as_encoded_bytes());
            if let Some(size) = entry.size {
                tree.update([1]);
                tree.update(size.to_le_bytes());
                let metadata = fs::symlink_metadata(&source)?;
                plain(&metadata)?;
                if !metadata.is_file() || metadata.len() != size {
                    return Err(invalid_output());
                }
                sha256 = match target {
                    Some(target) => copy_file(&source, &target, size, &mut buffer, cancel)?,
                    None => {
                        let result = sfm_identity::file_hash(&source, cancel);
                        check_cancel(cancel)?;
                        result?
                    }
                };
                sfm_identity::bytes(&mut tree, sha256.as_bytes());
                // The exact file hash that contributes to the authenticated
                // directory digest, never a second hash after verification.
                if size != 0 && entry.relative == Path::new("final.ply") {
                    final_ply = Some(VerifiedPly {
                        path: source,
                        sha256: sha256.clone(),
                    });
                }
            } else {
                tree.update([0]);
                if let Some(target) = target {
                    fs::create_dir(target)?;
                }
            }
        }
        // Detect changed membership, link substitution, truncation or edits
        // during the read. Across calls only content, names and kinds matter.
        if *self != Self::scan(path, cancel)? {
            return Err(invalid_output());
        }
        if directory {
            sha256 = format!("{:x}", tree.finalize());
        }
        Ok(Snapshot {
            content: Fingerprint {
                sha256,
                directory,
                files: self.files,
                bytes: self.bytes,
            },
            final_ply,
        })
    }
}

/// Hash the bytes as they are copied, then verify the staged copy separately.
/// Never inherit source permissions or use a hard link, even for large models.
fn copy_file(
    source: &Path,
    target: &Path,
    size: u64,
    buffer: &mut [u8],
    cancel: &CancellationToken,
) -> Result<String> {
    let mut input = OpenOptions::new();
    input.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        input.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        input.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut input = input.open(source)?;
    plain(&input.metadata()?)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    let mut hash = Sha256::new();
    let mut remaining = size;
    while remaining != 0 {
        check_cancel(cancel)?;
        let amount = remaining.min(buffer.len() as u64) as usize;
        input.read_exact(&mut buffer[..amount])?;
        let bytes = &buffer[..amount];
        hash.update(bytes);
        output.write_all(bytes)?;
        remaining -= amount as u64;
    }
    if input.read(&mut buffer[..1])? != 0 {
        return Err(invalid_output());
    }
    let mut permissions = output.metadata()?.permissions();
    permissions.set_readonly(true);
    output.set_permissions(permissions)?;
    output.sync_all()?;
    Ok(format!("{:x}", hash.finalize()))
}

pub(super) fn fingerprint(path: &Path, cancel: &CancellationToken) -> Result<Fingerprint> {
    Ok(Inventory::scan(path, cancel)?
        .capture(path, None, cancel)?
        .content)
}

/// UI hint only. Detect missing files or changed sizes without reading the
/// contents of every image/video on project selection. resolve() still checks
/// the complete digest of the selected dependency graph before execution.
pub(super) fn inventory_matches(
    path: &Path,
    expected: &Fingerprint,
    cancel: &CancellationToken,
) -> bool {
    Inventory::scan(path, cancel)
        .is_ok_and(|found| found.files == expected.files && found.bytes == expected.bytes)
}

pub(super) fn verify(
    path: &Path,
    expected: &Fingerprint,
    cancel: &CancellationToken,
) -> Result<Snapshot> {
    let inventory = Inventory::scan(path, cancel)?;
    if inventory.bytes != expected.bytes || inventory.files != expected.files {
        return Err(invalid_output());
    }
    let snapshot = inventory.capture(path, None, cancel)?;
    if snapshot.content != *expected {
        return Err(invalid_output());
    }
    Ok(snapshot)
}

pub(super) fn freeze(
    root: &Path,
    id: Uuid,
    source: &Path,
    inputs: &BTreeSet<PathBuf>,
    cancel: &CancellationToken,
) -> Result<(TempDir, PathBuf, Fingerprint)> {
    let source = canonical(source)?;
    require_external(root, &source)?;
    if inputs.iter().any(|input| overlaps(input, &source)) {
        return Err(unsafe_path());
    }
    let name = source.file_name().ok_or_else(unsafe_path)?;
    let inventory = Inventory::scan(&source, cancel)?;
    if inventory.bytes > MAX_OBJECT_BYTES {
        return Err(too_large());
    }
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(root)?;
    checked(root)?.ok_or_else(unsafe_path)?;
    let directory = tempfile::Builder::new()
        .prefix(&id.to_string())
        .rand_bytes(0)
        .tempdir_in(root)?;
    let output = directory.path().join(name);
    let content = inventory.capture(&source, Some(&output), cancel)?.content;
    verify(&output, &content, cancel)?;
    Ok((directory, output, content))
}
