//! The receipt doubles as a write-ahead journal. Its pending form contains
//! only original, hash-verified managed bytes. A failed rollback stays
//! recoverable on the next maintenance call, never on a status query.
use super::{
    disk::{self, Created},
    record::{Bundle, Change, Installed, Pending, Record, Stamp},
    Managed, Plan, Result, State,
};
use std::collections::BTreeMap;

impl Pending {
    fn ordered(&self) -> Vec<(&String, &Change)> {
        let mut entries = self.changes.iter().collect::<Vec<_>>();
        // Publish support files before their entry point, retire stale files
        // afterwards. On uninstall remove the entry point first.
        entries.sort_by_key(
            |(name, change)| match (name.as_str(), change.after.is_some()) {
                ("SKILL.md", false) => 0,
                (_, true) if name.as_str() != "SKILL.md" => 1,
                ("SKILL.md", true) => 2,
                _ => 3,
            },
        );
        entries
    }
}

impl Managed {
    pub(super) fn recover(&self) -> Result<Record> {
        let mut record = self.load()?;
        if record.pending.is_some() {
            let journal = self.encode(&record)?.ok_or(State::Conflict)?;
            let pending = record.pending.take().ok_or(State::Conflict)?;
            self.check_pending(&record, &pending)?;
            let previous = self.encode(&record)?;
            self.rollback(
                &pending,
                usize::MAX,
                Some(&Stamp::of(&journal)),
                previous.as_deref(),
            )?;
        }
        Ok(record)
    }

    fn check_root(&self, root: disk::Id) -> Result<()> {
        if disk::directory(&self.target)? != Some(root) {
            return Err(State::Conflict);
        }
        Ok(())
    }

    pub(super) fn check_pending(&self, record: &Record, pending: &Pending) -> Result<()> {
        self.check_root(pending.root)?;
        for (name, id) in &pending.created_dirs {
            if disk::directory(&self.target.join(name))? != Some(*id) {
                return Err(State::Conflict);
            }
        }
        if let Some(old) = &record.installed {
            for (name, id) in &old.dirs {
                if !pending.created_root
                    && !pending.created_dirs.contains_key(name)
                    && disk::directory(&self.target.join(name))?.is_some_and(|actual| actual != *id)
                {
                    return Err(State::Conflict);
                }
            }
        }
        Ok(())
    }

    fn prepare(
        &self,
        record: &Record,
        plan: Plan,
        bundle: Option<&Bundle<'_>>,
        created: &mut Created,
    ) -> Result<(Pending, Record)> {
        let root = if let Some(root) = plan.root {
            self.check_root(root)?;
            root
        } else {
            let root = disk::ensure(&self.target, created)?;
            if !created.contains(&self.target) {
                return Err(State::Conflict);
            }
            root
        };
        let mut pending = Pending {
            root,
            created_root: plan.root.is_none(),
            created_dirs: BTreeMap::new(),
            changes: plan.changes,
            staged_receipt: None,
        };
        let mut next = Record::default();
        if let Some(bundle) = bundle {
            let mut dirs = BTreeMap::new();
            for name in ["references", "agents"] {
                let prefix = format!("{name}/");
                if !bundle.stamps.keys().any(|file| file.starts_with(&prefix)) {
                    continue;
                }
                let path = self.target.join(name);
                let id = disk::ensure(&path, created)?;
                if created.contains(&path) {
                    pending.created_dirs.insert(name.to_owned(), id);
                    dirs.insert(name.to_owned(), id);
                } else if let Some(previous) =
                    record.installed.as_ref().and_then(|old| old.dirs.get(name))
                {
                    if *previous != id {
                        return Err(State::Conflict);
                    }
                    dirs.insert(name.to_owned(), id);
                }
            }
            next.installed = Some(Installed {
                root,
                dirs,
                files: bundle.stamps.clone(),
            });
        }
        Ok((pending, next))
    }

    pub(super) fn stage_changes(
        &self,
        pending: &mut Pending,
        bundle: Option<&Bundle<'_>>,
    ) -> Result<BTreeMap<String, disk::Staged>> {
        let mut staged = BTreeMap::new();
        for (name, change) in &mut pending.changes {
            let bytes = bundle.and_then(|package| package.bytes.get(name).copied());
            let file = disk::stage(&self.target.join(name), bytes)?;
            change.staged = file.temporary;
            staged.insert(name.clone(), file);
        }
        Ok(staged)
    }

    pub(super) fn commit(
        &self,
        mut record: Record,
        plan: Plan,
        bundle: Option<&Bundle<'_>>,
    ) -> Result<()> {
        if let (Some(old), Some(bundle)) = (&record.installed, bundle) {
            if plan.changes.is_empty() && old.files == bundle.stamps {
                return Ok(());
            }
        }
        let previous = self.encode(&record)?;
        let prior_stamp = previous.as_deref().map(Stamp::of);
        if plan.root.is_none() && bundle.is_none() {
            // The user already removed the entire installation.
            disk::replace(&self.receipt, prior_stamp.as_ref(), None)?;
            return disk::verify(&self.receipt, None);
        }

        let mut created = Created::default();
        disk::ensure(self.receipt.parent().ok_or(State::Conflict)?, &mut created)?;
        let (mut pending, next) = self.prepare(&record, plan, bundle, &mut created)?;
        let final_bytes = self.encode(&next)?;
        let final_stamp = final_bytes.as_deref().map(Stamp::of);

        // Reserve, flush and verify the entire new package before publishing
        // anything. In particular a full disk cannot leave a partial upgrade
        // simply because the last support file did not fit.
        let staged = self.stage_changes(&mut pending, bundle)?;
        let staged_receipt = disk::stage(&self.receipt, final_bytes.as_deref())?;
        pending.staged_receipt = staged_receipt.temporary;
        record.pending = Some(pending);
        let pending = record.pending.as_ref().ok_or(State::Conflict)?;
        let journal = self.encode(&record)?.ok_or(State::Conflict)?;
        let journal_stamp = Stamp::of(&journal);
        disk::replace(&self.receipt, prior_stamp.as_ref(), Some(&journal))?;
        let mut applied = 0;
        let mut receipt_stamp = Some(&journal_stamp);
        let result = (|| {
            let mut staged = staged;
            disk::verify(&self.receipt, receipt_stamp)?;
            for (name, change) in pending.ordered() {
                self.check_root(pending.root)?;
                let path = self.target.join(name);
                let before = change.before.as_deref().map(Stamp::of);
                let file = staged.remove(name).ok_or(State::Conflict)?;
                file.publish(before.as_ref())?;
                applied += 1;
                disk::verify(&path, change.after.as_ref())?;
            }
            // Re-read unchanged files too. An edit during the transaction
            // must not be certified by a freshly written receipt.
            self.check_root(pending.root)?;
            if let Some(installed) = &next.installed {
                for (name, expected) in &installed.files {
                    disk::verify(&self.target.join(name), Some(expected))?;
                }
            }
            staged_receipt.publish(receipt_stamp)?;
            receipt_stamp = final_stamp.as_ref();
            disk::verify(&self.receipt, receipt_stamp)
        })();
        if let Err(error) = result {
            if let Err(rollback_error) =
                self.rollback(pending, applied, receipt_stamp, previous.as_deref())
            {
                // Keep the journal and its directory identities for recovery.
                created.keep();
                return Err(rollback_error);
            }
            return Err(error);
        }
        created.keep();

        if let Some(old) = &record.installed {
            for (dir, id) in &old.dirs {
                if next
                    .installed
                    .as_ref()
                    .is_none_or(|installed| !installed.dirs.contains_key(dir))
                {
                    disk::remove_empty(&self.target.join(dir), *id);
                }
            }
            if next.installed.is_none() {
                disk::remove_empty(&self.target, old.root);
            }
        }
        Ok(())
    }

    fn rollback(
        &self,
        pending: &Pending,
        applied: usize,
        receipt_stamp: Option<&Stamp>,
        previous: Option<&[u8]>,
    ) -> Result<()> {
        self.check_root(pending.root)?;
        let mut status = Ok(());
        if let Some(temporary) = pending.staged_receipt {
            temporary.cleanup(&self.receipt);
        }
        for (name, change) in &pending.changes {
            if let Some(temporary) = change.staged {
                temporary.cleanup(&self.target.join(name));
            }
        }
        for (name, change) in pending.ordered().into_iter().take(applied).rev() {
            if let Err(error) = self.restore(name, change) {
                // Even if one file was edited meanwhile, undo the independent
                // changes that are still positively identified.
                status = Err(error);
            }
        }
        status?;
        disk::replace(&self.receipt, receipt_stamp, previous)?;
        disk::verify(&self.receipt, previous.map(Stamp::of).as_ref())?;
        for (name, id) in &pending.created_dirs {
            disk::remove_empty(&self.target.join(name), *id);
        }
        if pending.created_root {
            disk::remove_empty(&self.target, pending.root);
        }
        Ok(())
    }

    pub(super) fn needs_restore(&self, name: &str, change: &Change) -> Result<bool> {
        let path = self.target.join(name);
        let before = change.before.as_deref().map(Stamp::of);
        let limit = before
            .as_ref()
            .map_or(0, |s| s.len)
            .max(change.after.as_ref().map_or(0, |s| s.len));
        let bytes = disk::read(&path, limit)?;
        let current = bytes.as_deref().map(Stamp::of);
        if current == before {
            return Ok(false);
        }
        if current != change.after {
            return Err(State::Conflict);
        }
        if let Some(staged) = change.staged {
            if !staged.published(&path)? {
                return Err(State::Conflict);
            }
        }
        Ok(true)
    }

    fn restore(&self, name: &str, change: &Change) -> Result<()> {
        if !self.needs_restore(name, change)? {
            return Ok(());
        }
        let path = self.target.join(name);
        disk::replace(&path, change.after.as_ref(), change.before.as_deref())?;
        disk::verify(&path, change.before.as_deref().map(Stamp::of).as_ref())
    }
}
