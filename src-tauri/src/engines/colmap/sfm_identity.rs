//! Identities for project-local SfM retrieval and match-expansion evidence.
//! Hash SQLite values rather than the physical layout of database pages.
use crate::error::{Result, SplatError};
use rusqlite::{types::ValueRef, Connection, OpenFlags, Row};
use sha2::{Digest, Sha256};
use std::{io::Read, path::Path};
use tokio_util::sync::CancellationToken;

pub(crate) fn sql(error: rusqlite::Error) -> SplatError {
    crate::reconstruction::direct_input::database_read_error(error)
}

pub(crate) fn open(db: &Path) -> Result<Connection> {
    Connection::open_with_flags(
        db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(sql)
}

pub(crate) fn check(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(SplatError::Cancelled)
    } else {
        Ok(())
    }
}

pub(crate) fn bytes(h: &mut Sha256, value: &[u8]) {
    h.update((value.len() as u64).to_le_bytes());
    h.update(value);
}

pub(crate) fn row_hash(h: &mut Sha256, row: &Row<'_>) -> rusqlite::Result<()> {
    h.update((row.as_ref().column_count() as u64).to_le_bytes());
    for n in 0..row.as_ref().column_count() {
        match row.get_ref(n)? {
            ValueRef::Null => h.update([0]),
            ValueRef::Integer(v) => {
                h.update([1]);
                h.update(v.to_le_bytes());
            }
            ValueRef::Real(v) => {
                h.update([2]);
                h.update(v.to_bits().to_le_bytes());
            }
            ValueRef::Text(v) => {
                h.update([3]);
                bytes(h, v);
            }
            ValueRef::Blob(v) => {
                h.update([4]);
                bytes(h, v);
            }
        }
    }
    Ok(())
}

pub(crate) fn file_hash(path: &Path, cancel: &CancellationToken) -> Result<String> {
    let mut h = Sha256::new();
    let mut f = std::fs::File::open(path)?;
    let mut buf = vec![0; 256 * 1024];
    loop {
        check(cancel)?;
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}

/// Preserve source-list order: the engine inserts in this order. Query IDs,
/// verification results and requested K deliberately do not appear here.
pub(crate) fn features(
    db: &Connection,
    names: &[String],
    cancel: &CancellationToken,
) -> Result<String> {
    let mut img = db
        .prepare("SELECT image_id FROM images WHERE name=?1")
        .map_err(sql)?;
    let mut kp = db
        .prepare("SELECT * FROM keypoints WHERE image_id=?1")
        .map_err(sql)?;
    let mut desc = db
        .prepare("SELECT * FROM descriptors WHERE image_id=?1")
        .map_err(sql)?;
    let mut h = Sha256::new();
    for name in names {
        check(cancel)?;
        let id: i64 = img.query_row([name], |r| r.get(0)).map_err(sql)?;
        bytes(&mut h, name.as_bytes());
        h.update(id.to_le_bytes());
        kp.query_row([id], |row| row_hash(&mut h, row))
            .map_err(sql)?;
        desc.query_row([id], |row| row_hash(&mut h, row))
            .map_err(sql)?;
    }
    Ok(format!("{:x}", h.finalize()))
}
