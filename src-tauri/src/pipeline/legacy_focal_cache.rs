//! Read-only compatibility for evidence saved by the retired #73 workaround.
//! Never inspects XMP, selects a runtime or supplies camera parameters.
use crate::{
    error::Result,
    project::{PipelineStateFile, ProjectPaths},
    reconstruction::direct_input::{database_read_error, image_path},
    video::panorama::fingerprint_cancellable,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Checkpoint {
    pub version: u32,
    pub image_name: String,
    pub sha256: String,
    pub width: u32,
    pub height: u32,
    pub camera_params: [f64; 4],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FocalRecord {
    pub source_id: String,
    pub group_index: usize,
    pub checkpoint: Checkpoint,
    pub raw_focal_length: String,
    pub raw_x_resolution: String,
    pub unit: u32,
}

pub(super) fn pending_archive(state: &PipelineStateFile) -> bool {
    state
        .inputs
        .as_ref()
        .is_some_and(|c| c.temporary_png_focal_pending_records.is_some())
}

/// A release change or an unusually long lens is not proof of a bad cache.
/// Compare the database's *initial* calibration (not the bundle-adjusted model)
/// with this task's saved, content-bound calibration for the same work image.
#[derive(Debug, Clone, Copy, Default)]
pub(super) enum Evidence {
    #[default]
    NoMismatch,
    WrongFocal,
    WorkImageChanged,
}

pub(super) fn confirmed_mismatch(
    paths: &ProjectPaths,
    state: &PipelineStateFile,
    cancel: &CancellationToken,
) -> Result<Evidence> {
    let mut evidence = Vec::new();
    if let Some(c) = &state.inputs {
        if !c.imported_reconstruction {
            for record in c.temporary_png_focal_records.iter().flatten() {
                if c.sources.iter().any(|source| {
                    source.id != "__source"
                        && source.id == record.source_id
                        && source.names.contains(&record.checkpoint.image_name)
                }) {
                    evidence.push((&record.checkpoint, Some(record)));
                }
            }
        }
    } else if state.reshoot.is_none() {
        evidence.extend(
            state
                .temporary_png_focal
                .as_ref()
                .map(|saved| (saved, None)),
        );
    }
    let db = paths.colmap.join("database.db");
    if evidence.is_empty() || !db.try_exists()? {
        return Ok(Evidence::NoMismatch);
    }
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(database_read_error)?;
    let mut query = conn.prepare("SELECT c.model,c.width,c.height,c.prior_focal_length,c.params FROM cameras c JOIN images i ON i.camera_id=c.camera_id WHERE i.name=?1").map_err(database_read_error)?;
    let mut outcome = Evidence::NoMismatch;
    for (saved, record) in evidence {
        if cancel.is_cancelled() {
            return Err(crate::error::SplatError::Cancelled);
        }
        let [f, cx, cy, k] = saved.camera_params;
        if saved.version != 1
            || !f.is_finite()
            || f <= 0.0
            || k != 0.0
            || cx != f64::from(saved.width) / 2.0
            || cy != f64::from(saved.height) / 2.0
        {
            continue;
        }
        let row = query
            .query_row([&saved.image_name], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, u32>(1)?,
                    r.get::<_, u32>(2)?,
                    r.get::<_, bool>(3)?,
                    r.get::<_, Vec<u8>>(4)?,
                ))
            })
            .optional()
            .map_err(database_read_error)?;
        let Some((2, w, h, true, bytes)) = row else {
            continue;
        };
        if (w, h) != (saved.width, saved.height) || bytes.len() != 32 {
            continue;
        }
        let mut p = [0.0; 4];
        for (v, b) in p.iter_mut().zip(bytes.as_chunks::<8>().0) {
            *v = f64::from_le_bytes(*b);
        }
        if p[1..] != saved.camera_params[1..] || !matches_lost_denominator(p[0], f, record) {
            continue;
        }
        let path = match image_path(&paths.colmap_frames, &saved.image_name) {
            Ok(path) => path,
            Err(
                crate::error::SplatError::InvalidPath(_) | crate::error::SplatError::Process(_),
            ) => return Ok(Evidence::WorkImageChanged),
            Err(error)
                if error
                    .io_error()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                return Ok(Evidence::WorkImageChanged)
            }
            Err(error) => return Err(error),
        };
        let digest = match fingerprint_cancellable(&path, cancel) {
            Ok(hash) => hash,
            Err(error)
                if error
                    .io_error()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                return Ok(Evidence::WorkImageChanged)
            }
            Err(error) => return Err(error),
        };
        if digest != saved.sha256 {
            return Ok(Evidence::WorkImageChanged);
        }
        outcome = Evidence::WrongFocal;
    }
    Ok(outcome)
}

// The old reader used the numerator of a fraction. Do not invalidate a
// cache merely for rounding or for an unrelated change in calibration.
fn matches_lost_denominator(actual: f64, expected: f64, record: Option<&FocalRecord>) -> bool {
    if !actual.is_finite() || !expected.is_finite() || expected <= 0.0 {
        return false;
    }
    let factor = (actual / expected).round();
    if !factor.is_finite()
        || factor < 2.0
        || (actual - expected * factor).abs() > (actual.abs() * 1e-7).max(0.01)
    {
        return false;
    }
    // The oldest single-source checkpoint saved only the content-bound
    // corrected calibration. Later ones additionally saved the camera's
    // raw fractions: if present, require the exact denominator signature.
    let Some(record) = record else {
        return true;
    };
    let denominator = |value: &str| -> Option<u32> {
        match value.split_once('/') {
            None => Some(1),
            Some((_, value)) => value.trim().parse().ok().filter(|d| *d != 0),
        }
    };
    let Some(dx) = denominator(&record.raw_x_resolution).filter(|dx| *dx > 1) else {
        return false;
    };
    factor == f64::from(dx)
        || denominator(&record.raw_focal_length)
            .is_some_and(|df| factor == f64::from(dx) * f64::from(df))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_collection_requires_its_own_denominator_signature() {
        let mut record = FocalRecord {
            source_id: "s".into(),
            group_index: 0,
            checkpoint: Checkpoint {
                version: 1,
                image_name: "a.png".into(),
                sha256: "0".repeat(64),
                width: 8,
                height: 6,
                camera_params: [22.0, 4.0, 3.0, 0.0],
            },
            raw_focal_length: "100/1".into(),
            raw_x_resolution: "8192000/1419".into(),
            unit: 2,
        };
        assert!(!matches_lost_denominator(22.0, 22.0, Some(&record)));
        assert!(!matches_lost_denominator(44.0, 22.0, Some(&record)));
        assert!(matches_lost_denominator(31218.0, 22.0, Some(&record)));
        record.raw_x_resolution = "1/0".into();
        assert!(!matches_lost_denominator(31218.0, 22.0, Some(&record)));
    }
}
