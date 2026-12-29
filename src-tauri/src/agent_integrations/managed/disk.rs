//! All leaf operations use a checked parent. Unix pins the parent with a
//! directory descriptor. Windows holds each ancestor without delete sharing.
use super::{Result, Stamp, State};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(unix)]
use unix::{file_id, Directory};
#[cfg(windows)]
use windows::{file_id, Directory};

pub(super) type Id = (u64, u64);

fn failure(error: io::Error) -> State {
    #[cfg(unix)]
    if error.raw_os_error() == Some(libc::ELOOP) {
        return State::Conflict;
    }
    match error.kind() {
        io::ErrorKind::AlreadyExists
        | io::ErrorKind::InvalidData
        | io::ErrorKind::InvalidInput
        | io::ErrorKind::NotADirectory
        | io::ErrorKind::IsADirectory => State::Conflict,
        // The public command maps this failure to its permissions / disk
        // space message. Inspection never reports an I/O error as available.
        _ => State::Available,
    }
}

pub(super) fn validate(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || path.to_str().is_none()
        || path.as_os_str().as_encoded_bytes().contains(&0)
    {
        return Err(State::Conflict);
    }
    for component in path.components() {
        if matches!(component, Component::CurDir | Component::ParentDir) {
            return Err(State::Conflict);
        }
        #[cfg(windows)]
        match component {
            Component::Prefix(prefix)
                if !matches!(
                    prefix.kind(),
                    std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
                ) =>
            {
                return Err(State::Conflict)
            }
            Component::Normal(name)
                if name
                    .to_str()
                    .is_none_or(|name| name.contains(':') || name.ends_with([' ', '.'])) =>
            {
                return Err(State::Conflict)
            }
            _ => {}
        }
    }
    Ok(())
}

// On failure, clean up only empty directories created by this particular
// operation, including a previously absent client skills directory.
#[derive(Default)]
pub(super) struct Created(Vec<(PathBuf, Id)>);

impl Created {
    pub fn keep(&mut self) {
        self.0.clear();
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.0.iter().any(|(created, _)| created == path)
    }
}

impl Drop for Created {
    fn drop(&mut self) {
        for (path, id) in self.0.iter().rev() {
            remove_empty(path, *id);
        }
    }
}

fn walk(path: &Path, mut create: Option<&mut Created>) -> Result<Option<Directory>> {
    validate(path)?;
    let mut chain = path.ancestors().collect::<Vec<_>>().into_iter().rev();
    let root = chain.next().ok_or(State::Conflict)?;
    let mut current = Directory::root(root).map_err(failure)?;
    for child in chain {
        match current.descend(child) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let Some(created) = create.as_deref_mut() else {
                    return Ok(None);
                };
                current.mkdir(child).map_err(failure)?;
                current.descend(child).map_err(failure)?;
                created
                    .0
                    .push((child.to_owned(), current.id().map_err(failure)?));
            }
            Err(error) => return Err(failure(error)),
        }
    }
    Ok(Some(current))
}

pub(super) fn directory(path: &Path) -> Result<Option<Id>> {
    walk(path, None)?
        .map(|dir| dir.id().map_err(failure))
        .transpose()
}

// Read names only. Never follow an entry or recursively enumerate an
// unexpected directory. All file contents are checked separately via open.
pub(super) fn check_entries(path: &Path, mut expected: BTreeSet<&str>) -> Result<()> {
    let dir = walk(path, None)?.ok_or(State::Conflict)?;
    let id = dir.id().map_err(failure)?;
    for entry in std::fs::read_dir(path).map_err(failure)? {
        let name = entry.map_err(failure)?.file_name();
        if !expected.remove(name.to_str().ok_or(State::Conflict)?) {
            return Err(State::Conflict);
        }
    }
    if !expected.is_empty() || directory(path)? != Some(id) {
        return Err(State::Conflict);
    }
    Ok(())
}

// Publish a complete export in a single no-replace rename. Neither a partial
// write nor another creator can cause us to fill in an existing directory.
pub(super) fn publish_directory(from: &Path, to: &Path, id: Id) -> Result<()> {
    let parent = to.parent().ok_or(State::Conflict)?;
    let dir = walk(parent, None)?.ok_or(State::Conflict)?;
    if from.parent() != Some(parent) || directory(from)? != Some(id) || directory(to)?.is_some() {
        return Err(State::Conflict);
    }
    dir.rename(from, to, false).map_err(failure)?;
    if directory(to)? != Some(id) {
        return Err(State::Conflict);
    }
    Ok(())
}

pub(super) fn ensure(path: &Path, created: &mut Created) -> Result<Id> {
    walk(path, Some(created))?
        .ok_or(State::Repair)?
        .id()
        .map_err(failure)
}

pub(super) fn remove_empty(path: &Path, id: Id) {
    let Some(parent) = path.parent() else { return };
    if let Ok(Some(dir)) = walk(parent, None) {
        if directory(path) == Ok(Some(id)) {
            // A concurrent addition or an unknown file keeps the directory.
            let _ = dir.unlink(path, true);
        }
    }
}

fn read_in(dir: &Directory, path: &Path, limit: usize) -> Result<Option<Vec<u8>>> {
    let file = match dir.open(path, false) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failure(error)),
    };
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(failure)?;
    Ok(Some(bytes))
}

pub(super) fn read(path: &Path, limit: usize) -> Result<Option<Vec<u8>>> {
    validate(path)?;
    let Some(dir) = walk(path.parent().ok_or(State::Conflict)?, None)? else {
        return Ok(None);
    };
    read_in(&dir, path, limit)
}

fn check(actual: Option<&[u8]>, expected: Option<&Stamp>) -> Result<()> {
    match (actual, expected) {
        (None, None) => Ok(()),
        (Some(bytes), Some(stamp)) if stamp.matches(bytes) => Ok(()),
        _ => Err(State::Conflict),
    }
}

pub(super) fn verify(path: &Path, expected: Option<&Stamp>) -> Result<()> {
    let actual = read(path, expected.map_or(0, |stamp| stamp.len))?;
    check(actual.as_deref(), expected)
}

// A rename preserves the file ID. During crash recovery a matching digest
// alone cannot prove whether our staged file won a race with a new file.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Temporary {
    key: uuid::Uuid,
    id: Id,
}

impl Temporary {
    fn path(self, destination: &Path) -> PathBuf {
        destination.with_file_name(format!(".ooosplat-{}.tmp", self.key))
    }

    fn matches_in(self, dir: &Directory, path: &Path) -> bool {
        dir.open(path, false)
            .and_then(|file| file_id(&file))
            .is_ok_and(|id| id == self.id)
    }

    pub fn published(self, destination: &Path) -> Result<bool> {
        let parent = destination.parent().ok_or(State::Conflict)?;
        Ok(walk(parent, None)?.is_some_and(|dir| self.matches_in(&dir, destination)))
    }

    fn discard(self, dir: &Directory, destination: &Path) {
        let temporary = self.path(destination);
        if self.matches_in(dir, &temporary) {
            let _ = dir.unlink(&temporary, false);
        }
    }

    pub fn cleanup(self, destination: &Path) {
        if let Some(parent) = destination.parent() {
            if let Ok(Some(dir)) = walk(parent, None) {
                self.discard(&dir, destination);
            }
        }
    }
}

pub(super) struct Staged {
    dir: Directory,
    path: PathBuf,
    contents: Option<Stamp>,
    pub temporary: Option<Temporary>,
}

impl Drop for Staged {
    fn drop(&mut self) {
        if let Some(temporary) = self.temporary {
            temporary.discard(&self.dir, &self.path);
        }
    }
}

impl Staged {
    pub fn publish(mut self, before: Option<&Stamp>) -> Result<()> {
        let parent = self.path.parent().ok_or(State::Conflict)?;
        if directory(parent)? != Some(self.dir.id().map_err(failure)?) {
            return Err(State::Conflict);
        }
        let source = if let Some(temporary) = self.temporary {
            let source = temporary.path(&self.path);
            if !temporary.matches_in(&self.dir, &source) {
                return Err(State::Conflict);
            }
            let stamp = self.contents.as_ref().ok_or(State::Conflict)?;
            let bytes = read_in(&self.dir, &source, stamp.len)?;
            check(bytes.as_deref(), Some(stamp))?;
            Some(source)
        } else {
            None
        };
        let actual = read_in(&self.dir, &self.path, before.map_or(0, |stamp| stamp.len))?;
        check(actual.as_deref(), before)?;
        if let Some(source) = source {
            // For new files, the rename itself refuses to overwrite a
            // competing creator, even after the last precondition check.
            self.dir
                .rename(&source, &self.path, before.is_some())
                .map_err(failure)?;
            self.temporary = None;
        } else if before.is_some() {
            self.dir.unlink(&self.path, false).map_err(failure)?;
        }
        Ok(())
    }
}

pub(super) fn stage(path: &Path, after: Option<&[u8]>) -> Result<Staged> {
    validate(path)?;
    let dir = walk(path.parent().ok_or(State::Conflict)?, None)?.ok_or(State::Repair)?;
    let mut staged = Staged {
        dir,
        path: path.to_owned(),
        contents: after.map(Stamp::of),
        temporary: None,
    };
    if let Some(bytes) = after {
        let key = uuid::Uuid::new_v4();
        let temporary = path.with_file_name(format!(".ooosplat-{key}.tmp"));
        let mut file: File = staged.dir.open(&temporary, true).map_err(failure)?;
        staged.temporary = Some(Temporary {
            key,
            id: file_id(&file).map_err(failure)?,
        });
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(failure)?;
        drop(file);
        if read_in(&staged.dir, &temporary, bytes.len())?.as_deref() != Some(bytes) {
            return Err(State::Available);
        }
    }
    Ok(staged)
}

pub(super) fn replace(path: &Path, before: Option<&Stamp>, after: Option<&[u8]>) -> Result<()> {
    stage(path, after)?.publish(before)
}
