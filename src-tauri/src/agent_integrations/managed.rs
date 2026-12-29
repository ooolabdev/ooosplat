//! User-level skill deployment. A client owns only the files in its private
//! receipt, never a directory tree. The caller serializes maintenance.
mod disk;
pub(super) mod local;
mod record;
mod transaction;

#[cfg(test)]
mod tests;

use super::{Client, State};
use record::{Bundle, Change, Record, Stamp};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, State>;

pub(super) struct Managed {
    client: Client,
    valid_roots: bool,
    target: PathBuf,
    receipt: PathBuf,
}

struct Plan {
    root: Option<disk::Id>,
    changes: BTreeMap<String, Change>,
    missing: bool,
}

impl Managed {
    pub(super) fn new(data: &Path, client: Client, skills_root: &Path) -> Self {
        let name = format!("{}.json", client.key());
        Self {
            client,
            // A join may normalize parent components on verbatim Windows
            // paths. Validate both inputs before doing any joins.
            valid_roots: disk::validate(data).is_ok() && disk::validate(skills_root).is_ok(),
            target: skills_root.join("ooosplat"),
            receipt: data.join("agent-integrations").join(name),
        }
    }

    pub(super) fn inspect(&self, files: &[(&str, &[u8])]) -> State {
        match self.inspect_inner(files) {
            Err(State::Available) => State::Repair,
            Ok(state) | Err(state) => state,
        }
    }

    fn inspect_inner(&self, files: &[(&str, &[u8])]) -> Result<State> {
        let bundle = Bundle::new(files)?;
        let record = self.load()?;
        if let Some(pending) = &record.pending {
            // A read-only status query must never resume an interrupted write.
            self.check_pending(&record, pending)?;
            for (name, change) in &pending.changes {
                self.needs_restore(name, change)?;
            }
            return Ok(State::Repair);
        }
        let plan = self.plan(&record, Some(&bundle))?;
        Ok(if record.installed.is_none() {
            State::Available
        } else if plan.missing || !plan.changes.is_empty() {
            State::Repair
        } else {
            State::Configured
        })
    }

    pub(super) fn install(&self, files: &[(&str, &[u8])], repair: bool) -> Result<()> {
        let bundle = Bundle::new(files)?;
        let record = self.recover()?;
        let plan = self.plan(&record, Some(&bundle))?;
        if record.installed.is_none() && repair {
            return Err(State::Available);
        }
        if record.installed.is_some() && !repair && (plan.missing || !plan.changes.is_empty()) {
            return Err(State::Repair);
        }
        self.commit(record, plan, Some(&bundle))
    }

    pub(super) fn update(&self, files: &[(&str, &[u8])]) -> Result<()> {
        let record = self.recover()?;
        if record.installed.is_none() {
            return Ok(());
        }
        let bundle = Bundle::new(files)?;
        let plan = self.plan(&record, Some(&bundle))?;
        if plan.missing {
            return Err(State::Repair);
        }
        self.commit(record, plan, Some(&bundle))
    }

    pub(super) fn remove(&self) -> Result<()> {
        let record = self.recover()?;
        let plan = self.plan(&record, None)?;
        if record.installed.is_none() {
            return Ok(());
        }
        self.commit(record, plan, None)
    }

    // Read the union first. A collision late in a bundle must block *all*
    // writes, even if the colliding file is byte-identical to the new copy.
    fn plan(&self, record: &Record, desired: Option<&Bundle<'_>>) -> Result<Plan> {
        let root = disk::directory(&self.target)?;
        let old = record.installed.as_ref();
        if let Some(id) = root {
            let installed = old.ok_or(State::Conflict)?;
            if installed.root != id {
                return Err(State::Conflict);
            }
            for (name, expected) in &installed.dirs {
                if disk::directory(&self.target.join(name))?.is_some_and(|id| id != *expected) {
                    return Err(State::Conflict);
                }
            }
        }

        let mut names = BTreeSet::<&String>::new();
        if let Some(installed) = old {
            names.extend(installed.files.keys());
        }
        if let Some(bundle) = desired {
            names.extend(bundle.stamps.keys());
        }
        record::check_names(names.iter().map(|name| name.as_str()))?;
        let mut plan = Plan {
            root,
            changes: BTreeMap::new(),
            missing: false,
        };
        for name in names {
            let expected = old.and_then(|installed| installed.files.get(name));
            let after = desired.and_then(|bundle| bundle.stamps.get(name));
            let before = disk::read(&self.target.join(name), expected.map_or(0, |s| s.len))?;
            let actual = before.as_deref().map(Stamp::of);
            match (actual.as_ref(), expected) {
                (Some(_), None) => return Err(State::Conflict),
                (Some(actual), Some(stamp)) if actual != stamp => {
                    if desired.is_none() {
                        continue; // Relinquish edited files on removal.
                    }
                    return Err(State::Conflict);
                }
                (None, Some(_)) => plan.missing = true,
                _ => {}
            }
            if actual.as_ref() != after {
                plan.changes.insert(
                    name.clone(),
                    Change {
                        before,
                        after: after.cloned(),
                        staged: None,
                    },
                );
            }
        }
        Ok(plan)
    }
}
