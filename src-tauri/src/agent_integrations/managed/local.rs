//! Local preferences and immutable exports share the installer's checked
//! filesystem operations, but never participate in receipt recovery.
use super::{disk, Bundle, Client, Managed, Result, Stamp, State};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

fn check_data(data: &Path) -> Result<()> {
    disk::directory(data)?.ok_or(State::Conflict)?;
    Ok(())
}

// New directories and files use 0700/0600 on Unix and inherit the per-user
// app data ACL on Windows. Do not adopt an exposed directory on reuse.
fn private(_path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(_path).map_err(|_| State::Conflict)?;
        // SAFETY: geteuid has no preconditions.
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
            return Err(State::Conflict);
        }
    }
    Ok(())
}

// Bundle validates the relative names and permits at most one subdirectory.
// The allowlist includes directory entries so extras, even empty directories
// and case variants on case-insensitive filesystems, fail verification.
fn check_skill(target: &Path, bundle: &Bundle<'_>) -> Result<()> {
    let id = disk::directory(target)?.ok_or(State::Conflict)?;
    let mut entries = BTreeMap::<&str, BTreeSet<&str>>::new();
    for (name, bytes) in &bundle.bytes {
        let (dir, leaf) = name.split_once('/').unwrap_or(("", name));
        if !dir.is_empty() {
            entries.entry("").or_default().insert(dir);
        }
        entries.entry(dir).or_default().insert(leaf);
        if disk::read(&target.join(name), bytes.len())?.as_deref() != Some(*bytes) {
            return Err(State::Conflict);
        }
    }
    for (dir, names) in entries {
        if dir.is_empty() {
            disk::check_entries(target, names)?;
        } else {
            disk::check_entries(&target.join(dir), names)?;
        }
    }
    if disk::directory(target)? != Some(id) {
        return Err(State::Conflict);
    }
    Ok(())
}

fn external(data: &Path, client: Client, root: &Path) -> Result<Managed> {
    check_data(data)?;
    let managed = Managed::new(data, client, root);
    if !managed.valid_roots || managed.target.starts_with(data) || data.starts_with(&managed.target)
    {
        return Err(State::Conflict);
    }
    Ok(managed)
}

// A conflict is a reason to read the instructions. Check only the location,
// never open an existing file, walk the skill tree or consult the receipt.
pub fn guide_target(data: &Path, client: Client, root: &Path) -> Result<PathBuf> {
    let target = external(data, client, root)?.target;
    if disk::directory(root)?.is_some() {
        match std::fs::symlink_metadata(&target) {
            Ok(meta) => {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if meta.file_attributes() & 0x400 != 0 {
                        return Err(State::Conflict);
                    }
                }
                if !meta.is_file() && !meta.is_dir() {
                    return Err(State::Conflict);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(State::Conflict),
        }
    }
    Ok(target)
}

pub fn verify_manual(
    data: &Path,
    client: Client,
    root: &Path,
    files: &[(&str, &[u8])],
) -> Result<()> {
    let managed = external(data, client, root)?;
    // Reject even an empty, corrupt or interrupted receipt. No recovery.
    disk::verify(&managed.receipt, None)?;
    check_skill(&managed.target, &Bundle::new(files)?)
}

pub struct Private(PathBuf);

impl Private {
    pub fn new(data: &Path, name: &'static str) -> Result<Self> {
        check_data(data)?;
        let path = data.join(name);
        if disk::directory(&path)?.is_some() {
            private(&path)?;
        }
        Ok(Self(path))
    }

    pub fn read(&self, name: &str, limit: usize) -> Result<Option<Vec<u8>>> {
        let path = self.0.join(name);
        let bytes = disk::read(&path, limit)?;
        if let Some(bytes) = &bytes {
            private(&path)?;
            if bytes.len() > limit {
                return Err(State::Conflict);
            }
        }
        Ok(bytes)
    }

    pub fn write(&self, name: &str, before: Option<&[u8]>, after: &[u8]) -> Result<()> {
        let mut created = disk::Created::default();
        disk::ensure(&self.0, &mut created)?;
        private(&self.0)?;
        let path = self.0.join(name);
        disk::replace(&path, before.map(Stamp::of).as_ref(), Some(after))?;
        disk::verify(&path, Some(&Stamp::of(after)))?;
        created.keep();
        Ok(())
    }

    pub fn export(&self, key: &str, setup: &[u8], files: &[(&str, &[u8])]) -> Result<PathBuf> {
        let bundle = Bundle::new(files)?;
        let destination = self.0.join(key);
        let mut created = disk::Created::default();
        if disk::directory(&destination)?.is_none() {
            disk::ensure(&self.0, &mut created)?;
            private(&self.0)?;
            let temp = self.0.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
            let id = disk::ensure(&temp, &mut created)?;
            if !created.contains(&temp) {
                return Err(State::Conflict);
            }
            let skill = temp.join("ooosplat");
            let mut published = Vec::new();
            let result = (|| {
                for (path, bytes) in bundle
                    .bytes
                    .iter()
                    .map(|(name, bytes)| (skill.join(name), *bytes))
                    .chain([(temp.join("SETUP.md"), setup)])
                {
                    disk::ensure(path.parent().ok_or(State::Conflict)?, &mut created)?;
                    let file = disk::stage(&path, Some(bytes))?;
                    let identity = file.temporary.ok_or(State::Conflict)?;
                    file.publish(None)?;
                    published.push((path, identity, Stamp::of(bytes)));
                }
                check_export(&temp, setup, &bundle)?;
                disk::publish_directory(&temp, &destination, id)
            })();
            if let Err(error) = result {
                for (path, identity, stamp) in published {
                    if identity.published(&path) == Ok(true) {
                        let _ = disk::replace(&path, Some(&stamp), None);
                    }
                }
                return Err(error);
            }
            created.keep();
        }
        check_export(&destination, setup, &bundle)?;
        Ok(destination.join("SETUP.md"))
    }
}

fn check_export(path: &Path, setup: &[u8], bundle: &Bundle<'_>) -> Result<()> {
    disk::check_entries(path, BTreeSet::from(["SETUP.md", "ooosplat"]))?;
    private(path)?;
    disk::verify(&path.join("SETUP.md"), Some(&Stamp::of(setup)))?;
    check_skill(&path.join("ooosplat"), bundle)
}
