//! Only named OOC1 generations and content-addressed downloads belong to
//! this store. Never recursively delete a component or a user-supplied path.
use super::{
    archive, check, component, digest, disk::Dir, invalid, Active, Package, Result, ACTIVE, IDS,
};
use std::path::Path;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn generation(name: &str) -> bool {
    name.strip_prefix("ooc-")
        .and_then(|key| Uuid::parse_str(key).ok())
        .is_some_and(|key| name == format!("ooc-{}", key.simple()))
}

fn part_hash(name: &str) -> Option<&str> {
    name.strip_prefix("download-")?
        .strip_suffix(".part")
        .filter(|hash| digest(hash) && !hash.bytes().any(|b| b.is_ascii_uppercase()))
}

fn temporary(dir: &Dir, id: &str, name: &str) -> bool {
    name.starts_with(".activate-")
        && name.ends_with(".tmp")
        && matches!(Active::read_at(dir, id, name), Ok(Some(value)) if value.temporary() == name)
}

/// Migration leaves all idle data behind. Confirm that the old root is
/// entirely understood before the caller switches away from it.
pub(super) fn check_contents(
    dir: &Dir,
    id: &str,
    active: Option<&Active>,
    cancel: &CancellationToken,
) -> Result<()> {
    let live = active.map(Active::name);
    for name in dir.names()? {
        check(cancel)?;
        if (name == ACTIVE && active.is_some()) || live.as_deref() == Some(name.as_str()) {
            continue;
        }
        if generation(&name) {
            let slot = dir.child(&name, false)?.ok_or_else(invalid)?;
            if !slot.names_up_to(2)?.is_empty() {
                archive::check_idle(&slot, id, cancel)?;
            }
        } else if part_hash(&name).is_some() {
            dir.size(&name)?.ok_or_else(invalid)?;
        } else if !temporary(dir, id, &name) {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(super) fn discard(dir: &Dir, name: &str, id: &str) -> Result<u64> {
    if !generation(name) {
        return Err(invalid());
    }
    let still_idle = || {
        if Active::read(dir, id)?.is_some_and(|active| active.name() == name) {
            return Err(invalid());
        }
        Ok(())
    };
    let slot = dir.child(name, false)?.ok_or_else(invalid)?;
    let bytes = if slot.names_up_to(2)?.is_empty() {
        // An invalid header can fail before we have written the index.
        still_idle()?;
        0
    } else {
        archive::erase(&slot, id, still_idle)?
    };
    drop(slot);
    dir.remove_dir(name)?;
    Ok(bytes)
}

fn idle(dir: &Dir, id: &str, active: Option<&Active>, keep: &[Package]) -> Result<u64> {
    let mut bytes = 0u64;
    let live = active.map(Active::name);
    for name in dir.names()? {
        if live.as_deref() == Some(name.as_str()) {
            continue;
        }
        let removed = if generation(&name) {
            discard(dir, &name, id)
        } else {
            if let Some(hash) = part_hash(&name) {
                if keep
                    .iter()
                    .any(|p| p.id == id && p.sha256.eq_ignore_ascii_case(hash))
                {
                    continue;
                }
            } else if !temporary(dir, id, &name) {
                continue;
            }
            dir.size(&name).and_then(|size| {
                dir.remove_file(&name)?;
                Ok(size.unwrap_or(0))
            })
        };
        match removed {
            Ok(size) => bytes = bytes.saturating_add(size),
            // A damaged index, unknown extra file or link is not evidence
            // that this entry can be reclaimed. Leave it for manual review.
            Err(error) if error.code == "COMPONENT_INVALID" => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(bytes)
}

pub(super) fn cleanup(root: &Path, keep: &[Package]) -> Result<u64> {
    let mut bytes = 0u64;
    for &id in IDS {
        let Some(dir) = component(root, id, false)? else {
            continue;
        };
        // A lost catalogue entry is not consent to remove the active build.
        // If the selector cannot be read, do not guess which slot is idle.
        let active = match Active::read(&dir, id) {
            Ok(active) => active,
            Err(error) if error.code == "COMPONENT_INVALID" => continue,
            Err(error) => return Err(error),
        };
        if let Some(active) = &active {
            if let Err(error) = active.check_layout(&dir) {
                if error.code == "COMPONENT_INVALID" {
                    continue;
                }
                return Err(error);
            }
        }
        bytes = bytes.saturating_add(idle(&dir, id, active.as_ref(), keep)?);
    }
    Ok(bytes)
}

pub(super) fn remove(root: &Path, id: &str) -> Result<()> {
    let Some(dir) = component(root, id, false)? else {
        return Ok(());
    };
    if let Some(active) = Active::read(&dir, id)? {
        let deactivate = || {
            if Active::read(&dir, id)?.as_ref() != Some(&active) {
                return Err(invalid());
            }
            dir.remove_file(ACTIVE)?;
            dir.sync()
        };
        if let Some(slot) = dir.child(&active.name(), false)? {
            archive::erase(&slot, id, deactivate)?;
            drop(slot);
            dir.remove_dir(&active.name())?;
        } else {
            deactivate()?;
        }
    }
    idle(&dir, id, None, &[])?;
    if dir.names()?.is_empty() {
        drop(dir);
        if let Some(parent) = Dir::walk(root, false)? {
            parent.remove_dir(id)?;
        }
    }
    Ok(())
}
