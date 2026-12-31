//! Copy only currently selected, pinned builds. Source generations, partials,
//! and settings always remain under the caller's ownership.
use super::{
    archive, check, disk::Dir, invalid, maintenance, Active, Package, Result, ACTIVE, IDS,
};
use std::path::Path;
use tokio_util::sync::CancellationToken;

struct Transfer<'a> {
    package: &'a Package,
    source: Dir,
    active: Active,
}

fn plan<'a>(
    root: &Dir,
    packages: &'a [Package],
    cancel: &CancellationToken,
) -> Result<Vec<Transfer<'a>>> {
    let mut transfers = Vec::new();
    for id in root.names_up_to(IDS.len())? {
        check(cancel)?;
        if !IDS.contains(&id.as_str()) {
            return Err(invalid());
        }
        let source = root.child(&id, false)?.ok_or_else(invalid)?;
        let active = Active::read(&source, &id)?;
        maintenance::check_contents(&source, &id, active.as_ref(), cancel)?;
        let Some(active) = active else {
            continue;
        };
        let mut candidates = packages.iter().filter(|p| p.id == id);
        let package = candidates.next().ok_or_else(invalid)?;
        package.validate()?;
        if candidates.next().is_some() || active.version != package.version {
            return Err(invalid());
        }
        active.check_install(&source, package)?;
        transfers.push(Transfer {
            package,
            source,
            active,
        });
    }
    Ok(transfers)
}

impl Transfer<'_> {
    fn stage(&self, dir: &Dir, cancel: &CancellationToken) -> Result<()> {
        let name = self.active.name();
        let source = self.source.child(&name, false)?.ok_or_else(invalid)?;
        let target = dir.create_dir(&name)?;
        // Hash each exact source file while streaming into new, private files.
        // A bad source never acquires a selector in the destination.
        archive::verify(&source, &self.active, self.package, cancel, Some(&target))?;
        target.sync()?;
        dir.sync()
    }

    fn publish(&self, dir: &Dir, cancel: &CancellationToken) -> Result<()> {
        let slot = dir.child(&self.active.name(), false)?.ok_or_else(invalid)?;
        // Reopen the stored index and every copied file before publishing.
        archive::verify(&slot, &self.active, self.package, cancel, None)?;
        if Active::read(&self.source, &self.package.id)?.as_ref() != Some(&self.active) {
            return Err(invalid());
        }
        self.active.publish(dir, None, cancel)?;
        if Active::read(dir, &self.package.id)?.as_ref() != Some(&self.active)
            || dir.names_up_to(2)?.len() != 2
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn rollback(&self, destination: &Dir, dir: Dir) -> Result<()> {
        // Never call a general cleanup on a directory selected by the user.
        // Remove only the selector and generation made for this transfer.
        let id = &self.package.id;
        if let Some(selected) = Active::read(&dir, id)? {
            if selected != self.active {
                return Err(invalid());
            }
            dir.remove_file(ACTIVE)?;
        }
        let name = self.active.name();
        if dir.child(&name, false)?.is_some() {
            maintenance::discard(&dir, &name, id)?;
        }
        drop(dir);
        destination.remove_dir(id)
    }
}

pub(super) fn copy(
    root: &Path,
    destination: &Path,
    packages: &[Package],
    cancel: &CancellationToken,
) -> Result<()> {
    check(cancel)?;
    let destination = Dir::walk(destination, false)?.ok_or_else(invalid)?;
    destination.names_up_to(0)?;
    let Some(source) = Dir::separate(root, &destination)? else {
        return Ok(());
    };
    Dir::separate(&destination.path, &source)?.ok_or_else(invalid)?;
    let transfers = plan(&source, packages, cancel)?;
    let mut created = Vec::new();
    let result = (|| {
        for item in &transfers {
            check(cancel)?;
            let dir = destination.create_dir(&item.package.id)?;
            created.push(dir.clone());
            item.stage(&dir, cancel)?;
        }
        for (item, dir) in transfers.iter().zip(&created) {
            check(cancel)?;
            item.publish(dir, cancel)?;
        }
        if destination.names_up_to(transfers.len())?.len() != transfers.len() {
            return Err(invalid());
        }
        destination.sync()?;
        check(cancel)
    })();
    if result.is_err() {
        for (item, dir) in transfers.iter().zip(created).rev() {
            let _ = item.rollback(&destination, dir);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::super::{tests::Fixture, PAYLOAD};
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn tampering_between_copy_and_publication_is_detected_at_the_destination() {
        let fixture = Fixture::new();
        let (package, original) = fixture.add("1").await;
        let token = CancellationToken::new();
        let source = Dir::walk(&fixture.root, false).unwrap().unwrap();
        let destination = Dir::walk(&fixture.base.join("target"), true)
            .unwrap()
            .unwrap();
        let transfers = plan(&source, std::slice::from_ref(&package), &token).unwrap();
        let transfer = &transfers[0];
        let dir = destination.create_dir(&package.id).unwrap();
        transfer.stage(&dir, &token).unwrap();
        let copied = dir.path.join(transfer.active.name()).join(PAYLOAD);
        fs::write(copied.join("bin/tool.exe"), b"evil").unwrap();
        let error = transfer.publish(&dir, &token).unwrap_err();
        assert_eq!(error.code, "COMPONENT_INVALID");
        assert!(Active::read(&dir, &package.id).unwrap().is_none());
        let personal = destination.path.join("personal");
        fs::write(&personal, b"keep").unwrap();
        transfer.rollback(&destination, dir).unwrap();
        assert!(!copied.exists());
        assert_eq!(fs::read(personal).unwrap(), b"keep");
        assert_eq!(fixture.checked(&package).await.unwrap(), original);
    }
}
