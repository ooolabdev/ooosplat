//! The only unpackable objects are the regular files in the pinned OOC1
//! index. The index lives beside the engine root, outside its search paths.
use super::{
    check, digest,
    disk::{safe_leaf, Dir},
    invalid, storage, valid_version, Active, Package, Result, BUFFER, PAYLOAD,
};
use flate2::bufread::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    path::PathBuf,
};
use tokio_util::sync::CancellationToken;

pub(super) const INDEX_LIMIT: u64 = 32 * 1024 * 1024;
const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 500_000;

fn name_key(name: &str) -> String {
    // Include multi-character upper-case mappings (such as ß -> SS).
    name.to_uppercase().to_lowercase()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    id: String,
    version: String,
    files: Vec<Entry>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    size: u64,
    sha256: String,
}

impl Index {
    /// Same encoding as ooc.payload_sha256. Only these exact non-executable
    /// notices can vary between packages with the same engine version.
    fn payload_sha256(&self) -> Result<String> {
        let files: Vec<_> = self
            .files
            .iter()
            .filter(|entry| {
                !matches!(
                    (self.id.as_str(), entry.path.as_str()),
                    (_, "NOTICE.txt")
                        | ("gpu-runtime", "licenses/CUDA-LICENSE.txt")
                        | ("vggt-mu", "licenses/DINOv3-LICENSE.md")
                )
            })
            .collect();
        if files.is_empty() {
            return Err(invalid());
        }
        let bytes = serde_json::to_vec(&(&self.id, &self.version, files)).map_err(|_| invalid())?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }

    fn parse(raw: &[u8], id: &str, pin: &str, package: Option<&Package>) -> Result<Self> {
        if !format!("{:x}", Sha256::digest(raw)).eq_ignore_ascii_case(pin) {
            return Err(invalid());
        }
        let index: Self = serde_json::from_slice(raw).map_err(|_| invalid())?;
        if index.id != id || !valid_version(&index.version) || index.files.is_empty() {
            return Err(invalid());
        }
        let mut total = 0u64;
        for entry in &index.files {
            if !digest(&entry.sha256) {
                return Err(invalid());
            }
            total = total.checked_add(entry.size).ok_or_else(invalid)?;
        }
        if let Some(p) = package {
            if p.version != index.version || total != p.installed_bytes {
                return Err(invalid());
            }
            if let Some(pin) = &p.payload_sha256 {
                if !index.payload_sha256()?.eq_ignore_ascii_case(pin) {
                    return Err(invalid());
                }
            }
        }
        Ok(index)
    }

    /// Check *all* names before creating a payload. Keep the original spelling
    /// for exact inventory checks and reject case collisions even on Linux.
    fn tree(&self) -> Result<Tree<'_>> {
        let mut root = Tree::default();
        let mut nodes = 0;
        for entry in &self.files {
            let mut dir = &mut root;
            let mut parts = entry.path.split('/').peekable();
            let mut depth = 0;
            while let Some(name) = parts.next() {
                depth += 1;
                if depth > MAX_DEPTH || !safe_leaf(name) {
                    return Err(invalid());
                }
                let key = name_key(name);
                if parts.peek().is_none() {
                    if dir.0.insert(key, (name, Node::File(entry))).is_some() {
                        return Err(invalid());
                    }
                    nodes += 1;
                    break;
                }
                let (existing, node) = dir.0.entry(key).or_insert_with(|| {
                    nodes += 1;
                    (name, Node::Directory(Tree::default()))
                });
                if *existing != name {
                    return Err(invalid());
                }
                match node {
                    Node::Directory(child) => dir = child,
                    Node::File(_) => return Err(invalid()),
                }
            }
            if nodes > MAX_NODES {
                return Err(invalid());
            }
        }
        Ok(root)
    }
}

#[derive(Default)]
struct Tree<'a>(HashMap<String, (&'a str, Node<'a>)>);

enum Node<'a> {
    Directory(Tree<'a>),
    File(&'a Entry),
}

#[derive(Clone, Copy)]
enum Pass<'a> {
    // Contents were hashed while writing. Recheck names, types and lengths.
    Staged,
    Verify,
    // Verify the exact source bytes streamed into an unpublished new slot.
    Copy(&'a Dir),
    // An interrupted extraction may be incomplete. Unknown items, links and
    // type changes still stop the entire removal before its first unlink.
    Preflight,
    Erase,
}

impl Tree<'_> {
    fn visit(
        &self,
        dir: &Dir,
        pass: Pass<'_>,
        buf: &mut [u8],
        cancel: &CancellationToken,
    ) -> Result<u64> {
        check(cancel)?;
        let names = dir.names_up_to(self.0.len())?;
        let exact = matches!(pass, Pass::Staged | Pass::Verify | Pass::Copy(_));
        if exact && names.len() != self.0.len() {
            return Err(invalid());
        }
        let mut bytes = 0u64;
        for name in names {
            check(cancel)?;
            let (expected, node) = self.0.get(&name_key(&name)).ok_or_else(invalid)?;
            if name != *expected {
                return Err(invalid());
            }
            let size = match node {
                Node::Directory(tree) => {
                    let child = dir.child(&name, false)?.ok_or_else(invalid)?;
                    let size = match pass {
                        Pass::Copy(destination) => {
                            let next = destination.create_dir(&name)?;
                            tree.visit(&child, Pass::Copy(&next), buf, cancel)?
                        }
                        _ => tree.visit(&child, pass, buf, cancel)?,
                    };
                    drop(child);
                    if matches!(pass, Pass::Erase) {
                        dir.remove_dir(&name)?;
                    }
                    size
                }
                Node::File(entry) => {
                    let mut file = dir.file(&name)?.ok_or_else(invalid)?;
                    let size = file.metadata().map_err(storage)?.len();
                    if exact && size != entry.size {
                        return Err(invalid());
                    }
                    match pass {
                        Pass::Verify => {
                            entry.transfer(&mut file, &mut io::sink(), buf, cancel)?;
                            eof(&mut file)?;
                        }
                        Pass::Copy(destination) => {
                            let mut output = destination.create(&name)?;
                            entry.transfer(&mut file, &mut output, buf, cancel)?;
                            eof(&mut file)?;
                            output.sync_all().map_err(storage)?;
                        }
                        _ => {}
                    }
                    drop(file);
                    if matches!(pass, Pass::Erase) {
                        dir.remove_file(&name)?;
                    }
                    size
                }
            };
            bytes = bytes.checked_add(size).ok_or_else(invalid)?;
        }
        match pass {
            Pass::Staged => dir.sync()?,
            Pass::Copy(destination) => destination.sync()?,
            _ => {}
        }
        Ok(bytes)
    }
}

impl Entry {
    fn transfer(
        &self,
        input: &mut impl Read,
        output: &mut impl Write,
        buf: &mut [u8],
        cancel: &CancellationToken,
    ) -> Result<()> {
        let mut hasher = Sha256::new();
        let mut left = self.size;
        while left > 0 {
            check(cancel)?;
            let count = left.min(buf.len() as u64) as usize;
            let chunk = &mut buf[..count];
            input.read_exact(chunk).map_err(|_| invalid())?;
            hasher.update(&*chunk);
            output.write_all(chunk).map_err(storage)?;
            left -= count as u64;
        }
        if !format!("{:x}", hasher.finalize()).eq_ignore_ascii_case(&self.sha256) {
            return Err(invalid());
        }
        Ok(())
    }

    fn create(&self, engine: &Dir) -> Result<File> {
        let mut parent = engine.clone();
        let mut parts = self.path.split('/');
        let name = parts.next_back().ok_or_else(invalid)?;
        for part in parts {
            parent = parent.child(part, true)?.ok_or_else(invalid)?;
        }
        parent.create(name)
    }
}

fn eof(reader: &mut impl Read) -> Result<()> {
    if reader.read(&mut [0]).map_err(|_| invalid())? != 0 {
        return Err(invalid());
    }
    Ok(())
}

fn header(input: &mut impl Read, cancel: &CancellationToken) -> Result<Vec<u8>> {
    let mut magic = [0; 4];
    let mut size = [0; 4];
    input.read_exact(&mut magic).map_err(|_| invalid())?;
    input.read_exact(&mut size).map_err(|_| invalid())?;
    let size = u32::from_le_bytes(size);
    if &magic != b"OOC1" || !(1..=INDEX_LIMIT).contains(&u64::from(size)) {
        return Err(invalid());
    }
    let mut raw = vec![0; size as usize];
    for chunk in raw.chunks_mut(BUFFER) {
        check(cancel)?;
        input.read_exact(chunk).map_err(|_| invalid())?;
    }
    Ok(raw)
}

fn check_slot(slot: &Dir, marker: &str) -> Result<()> {
    let names = slot.names_up_to(2)?;
    if names.len() != 2 || !names.iter().any(|s| s == marker) || !names.iter().any(|s| s == PAYLOAD)
    {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn unpack(
    slot: &Dir,
    file: File,
    package: &Package,
    active: &Active,
    cancel: &CancellationToken,
) -> Result<()> {
    let mut input = GzDecoder::new(BufReader::with_capacity(BUFFER, file));
    let raw = header(&mut input, cancel)?;
    let index = Index::parse(&raw, &package.id, &package.index_sha256, Some(package))?;
    let tree = index.tree()?;
    check(cancel)?;
    slot.write_new(&active.index(), &raw)?;
    drop(raw);
    let engine = slot.create_dir(PAYLOAD)?;
    let mut buf = vec![0; BUFFER];
    for entry in &index.files {
        check(cancel)?;
        let mut output = entry.create(&engine)?;
        entry.transfer(&mut input, &mut output, &mut buf, cancel)?;
        output.sync_all().map_err(storage)?;
    }
    // Force the gzip CRC and length checks. bufread::GzDecoder leaves the
    // first byte of any second gzip member or trailing garbage available.
    eof(&mut input)?;
    if !input.into_inner().fill_buf().map_err(storage)?.is_empty() {
        return Err(invalid());
    }
    check_slot(slot, &active.index())?;
    let stored = slot
        .read(&active.index(), INDEX_LIMIT)?
        .ok_or_else(invalid)?;
    if !format!("{:x}", Sha256::digest(stored)).eq_ignore_ascii_case(&package.index_sha256) {
        return Err(invalid());
    }
    tree.visit(&engine, Pass::Staged, &mut buf, cancel)?;
    Ok(())
}

fn installed_index(slot: &Dir, active: &Active, package: &Package) -> Result<(Vec<u8>, Index)> {
    if active.id != package.id || active.version != package.version {
        return Err(invalid());
    }
    check_slot(slot, &active.index())?;
    let raw = slot
        .read(&active.index(), INDEX_LIMIT)?
        .ok_or_else(invalid)?;
    let index = if active.matches(package) {
        Index::parse(&raw, &package.id, &package.index_sha256, Some(package))?
    } else {
        // Local digests detect a broken receipt but cannot authorize any code.
        // The compiled payload pin binds the version, paths, lengths and hashes
        // of all runtime files, even if the entire local index is replaced.
        let trusted = package.payload_sha256.as_deref().ok_or_else(invalid)?;
        let index = Index::parse(&raw, &package.id, &active.index_sha256, None)?;
        if index.version != package.version
            || !index.payload_sha256()?.eq_ignore_ascii_case(trusted)
        {
            return Err(invalid());
        }
        index
    };
    Ok((raw, index))
}

pub(super) fn check_repack(slot: &Dir, active: &Active, package: &Package) -> Result<()> {
    installed_index(slot, active, package).map(|_| ())
}

pub(super) fn verify(
    slot: &Dir,
    active: &Active,
    package: &Package,
    cancel: &CancellationToken,
    copy_to: Option<&Dir>,
) -> Result<PathBuf> {
    let (raw, index) = installed_index(slot, active, package)?;
    let engine = slot.child(PAYLOAD, false)?.ok_or_else(invalid)?;
    let tree = index.tree()?;
    check(cancel)?;
    let destination = if let Some(to) = copy_to {
        to.write_new(&active.index(), &raw)?;
        Some(to.create_dir(PAYLOAD)?)
    } else {
        None
    };
    let pass = destination.as_ref().map_or(Pass::Verify, Pass::Copy);
    tree.visit(&engine, pass, &mut vec![0; BUFFER], cancel)?;
    Ok(engine.path)
}

/// For an obsolete version there may be no current catalogue entry. Require
/// our directory shape and a self-consistent allocation list before unlinking
/// anything. Its local hash is used only for cleanup, never for execution.
fn allocation(slot: &Dir, id: &str) -> Result<(String, u64, Index)> {
    let names = slot.names_up_to(2)?;
    let marker = names
        .iter()
        .find(|name| name.as_str() != PAYLOAD)
        .ok_or_else(invalid)?;
    let hash = marker
        .strip_prefix("index-")
        .and_then(|name| name.strip_suffix(".json"))
        .filter(|hash| digest(hash))
        .ok_or_else(invalid)?;
    if names.iter().any(|name| name != marker && name != PAYLOAD) {
        return Err(invalid());
    }
    let raw = slot.read(marker, INDEX_LIMIT)?.ok_or_else(invalid)?;
    let index = Index::parse(&raw, id, hash, None)?;
    Ok((marker.clone(), raw.len() as u64, index))
}

pub(super) fn check_idle(slot: &Dir, id: &str, cancel: &CancellationToken) -> Result<()> {
    let (_, _, index) = allocation(slot, id)?;
    let tree = index.tree()?;
    if let Some(engine) = slot.child(PAYLOAD, false)? {
        tree.visit(&engine, Pass::Preflight, &mut [], cancel)?;
    }
    Ok(())
}

pub(super) fn erase(slot: &Dir, id: &str, before: impl FnOnce() -> Result<()>) -> Result<u64> {
    let (marker, mut bytes, index) = allocation(slot, id)?;
    let tree = index.tree()?;
    let engine = slot.child(PAYLOAD, false)?;
    let cancel = CancellationToken::new();
    if let Some(engine) = &engine {
        tree.visit(engine, Pass::Preflight, &mut [], &cancel)?;
    }
    before()?;
    if let Some(engine) = engine {
        bytes = bytes.saturating_add(tree.visit(&engine, Pass::Erase, &mut [], &cancel)?);
        drop(engine);
        slot.remove_dir(PAYLOAD)?;
    }
    slot.remove_file(&marker)?;
    Ok(bytes)
}
