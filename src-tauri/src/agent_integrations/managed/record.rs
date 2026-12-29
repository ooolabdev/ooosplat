use super::{disk, Client, Managed, Result, State};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

// Bound both reads of a replaced file and deserialization of a damaged
// receipt. Only an in-progress transaction contains original file bytes.
const MAX_FILES: usize = 256;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_RECORD: usize = 4 * MAX_BYTES + 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stamp {
    pub len: usize,
    sha256: String,
}

impl Stamp {
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            len: bytes.len(),
            sha256: format!("{:x}", Sha256::digest(bytes)),
        }
    }

    pub fn matches(&self, bytes: &[u8]) -> bool {
        self.len == bytes.len() && *self == Self::of(bytes)
    }
}

pub(super) struct Bundle<'a> {
    pub bytes: BTreeMap<String, &'a [u8]>,
    pub stamps: BTreeMap<String, Stamp>,
}

impl<'a> Bundle<'a> {
    pub fn new(files: &[(&str, &'a [u8])]) -> Result<Self> {
        if files.len() > MAX_FILES || !files.iter().any(|(name, _)| *name == "SKILL.md") {
            return Err(State::Conflict);
        }
        check_names(files.iter().map(|(name, _)| *name))?;
        let mut bytes = BTreeMap::new();
        let mut stamps = BTreeMap::new();
        let mut remaining = MAX_BYTES;
        for &(name, content) in files {
            remaining = remaining
                .checked_sub(content.len())
                .ok_or(State::Conflict)?;
            bytes.insert(name.to_owned(), content);
            stamps.insert(name.to_owned(), Stamp::of(content));
        }
        Ok(Self { bytes, stamps })
    }
}

// Validate the wire spelling *before* joining it to an absolute path. Path
// components alone would normalize repeated separators and interior dots,
// and Unix would accept Windows drives, streams and backslashes as filenames.
pub(super) fn check_names<'a>(names: impl Iterator<Item = &'a str>) -> Result<()> {
    let mut seen = BTreeSet::new();
    for name in names {
        let leaf = match name.split_once('/') {
            None if !matches!(name.to_ascii_lowercase().as_str(), "agents" | "references") => name,
            Some(("references", "command.json")) => "command.json",
            Some(("references", file)) if file.ends_with(".md") => file,
            Some(("agents", "openai.yaml")) => "openai.yaml",
            _ => return Err(State::Conflict),
        };
        let stem = leaf
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        if leaf.is_empty()
            || leaf.len() > 255
            || leaf.ends_with('.')
            || !leaf
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.len() == 4
                && stem.as_bytes()[3].is_ascii_digit())
            || !seen.insert(name.to_ascii_lowercase())
        {
            return Err(State::Conflict);
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Installed {
    pub root: disk::Id,
    pub dirs: BTreeMap<String, disk::Id>,
    pub files: BTreeMap<String, Stamp>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    pub before: Option<Vec<u8>>,
    pub after: Option<Stamp>,
    pub staged: Option<disk::Temporary>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pending {
    pub root: disk::Id,
    pub created_root: bool,
    pub created_dirs: BTreeMap<String, disk::Id>,
    pub changes: BTreeMap<String, Change>,
    pub staged_receipt: Option<disk::Temporary>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub installed: Option<Installed>,
    pub pending: Option<Pending>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored<T> {
    version: u8,
    client: Client,
    target: PathBuf,
    record: T,
    sha256: String,
}

fn check_dirs(dirs: &BTreeMap<String, disk::Id>) -> Result<()> {
    if dirs
        .keys()
        .all(|dir| matches!(dir.as_str(), "references" | "agents"))
    {
        Ok(())
    } else {
        Err(State::Conflict)
    }
}

fn check_stamps<'a>(stamps: impl Iterator<Item = &'a Stamp>) -> Result<()> {
    let mut remaining = MAX_BYTES;
    for stamp in stamps {
        remaining = remaining.checked_sub(stamp.len).ok_or(State::Conflict)?;
        if stamp.sha256.len() != 64 || !stamp.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(State::Conflict);
        }
    }
    Ok(())
}

impl Record {
    fn validate(&self) -> Result<()> {
        if let Some(old) = &self.installed {
            if old.files.len() > MAX_FILES || !old.files.contains_key("SKILL.md") {
                return Err(State::Conflict);
            }
            check_names(old.files.keys().map(String::as_str))?;
            check_stamps(old.files.values())?;
            check_dirs(&old.dirs)?;
        }
        if let Some(pending) = &self.pending {
            if pending.changes.len() > MAX_FILES * 2
                || (!pending.created_root
                    && self
                        .installed
                        .as_ref()
                        .is_none_or(|old| old.root != pending.root))
            {
                return Err(State::Conflict);
            }
            check_dirs(&pending.created_dirs)?;
            check_names(pending.changes.keys().map(String::as_str))?;
            check_stamps(
                pending
                    .changes
                    .values()
                    .filter_map(|change| change.after.as_ref()),
            )?;
            for (name, change) in &pending.changes {
                if change.after.is_some() != change.staged.is_some() {
                    return Err(State::Conflict);
                }
                if let Some(bytes) = &change.before {
                    let old = self.installed.as_ref().and_then(|old| old.files.get(name));
                    if old.is_none_or(|stamp| !stamp.matches(bytes)) {
                        return Err(State::Conflict);
                    }
                } else if change.after.is_none() {
                    return Err(State::Conflict);
                }
            }
        }
        Ok(())
    }
}

impl Managed {
    pub(super) fn encode(&self, record: &Record) -> Result<Option<Vec<u8>>> {
        if record.installed.is_none() && record.pending.is_none() {
            return Ok(None);
        }
        let body = serde_json::to_vec(&(1_u8, self.client, &self.target, record))
            .map_err(|_| State::Conflict)?;
        let stored = Stored {
            version: 1,
            client: self.client,
            target: self.target.clone(),
            record,
            sha256: format!("{:x}", Sha256::digest(body)),
        };
        let bytes = serde_json::to_vec(&stored).map_err(|_| State::Conflict)?;
        if bytes.len() > MAX_RECORD {
            return Err(State::Conflict);
        }
        Ok(Some(bytes))
    }

    pub(super) fn load(&self) -> Result<Record> {
        if !self.valid_roots {
            return Err(State::Conflict);
        }
        let registry = self.receipt.parent().ok_or(State::Conflict)?;
        let data = registry.parent().ok_or(State::Conflict)?;
        disk::validate(&self.target)?;
        if disk::directory(data)?.is_none()
            || self.target.starts_with(registry)
            || registry.starts_with(&self.target)
        {
            return Err(State::Conflict);
        }
        let Some(bytes) = disk::read(&self.receipt, MAX_RECORD)? else {
            return Ok(Record::default());
        };
        if bytes.len() > MAX_RECORD {
            return Err(State::Conflict);
        }
        let stored: Stored<Record> = serde_json::from_slice(&bytes).map_err(|_| State::Conflict)?;
        stored.record.validate()?;
        // Reconstruct from the selected client and *our* resolved target.
        // This also rejects copied receipts, duplicate map entries, unknown
        // versions and damaged (but still parseable) content.
        if self.encode(&stored.record)?.as_deref() != Some(bytes.as_slice()) {
            return Err(State::Conflict);
        }
        Ok(stored.record)
    }
}
