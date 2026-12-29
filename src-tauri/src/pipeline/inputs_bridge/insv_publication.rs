//! Proof for the application-owned COLMAP database rebuilt by rig_configurator.
use super::{insv_rig, ColmapInput, InputCheckpoint, Result, SplatError};
use crate::reconstruction::direct_input::{self, database_read_error, invalid};
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
#[path = "insv_publication_tests.rs"]
mod tests;

pub(super) fn validate(
    input: &ColmapInput,
    checkpoint: &InputCheckpoint,
    cancel: &CancellationToken,
) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    direct_input::validate_rig_publication(input, |database, model| {
        insv_rig::validate_model(model, checkpoint)?;
        if insv_rig::incomplete_pairs(model, checkpoint)? {
            return Err(invalid());
        }
        let db = direct_input::open_immutable_database(database)?;
        validate_database(&db, model, checkpoint, cancel)
    })
}

fn validate_database(
    db: &Connection,
    model: &direct_input::Model,
    checkpoint: &InputCheckpoint,
    cancel: &CancellationToken,
) -> Result<()> {
    let rig = checkpoint.insv_rig.as_ref().ok_or_else(invalid)?;
    let source = checkpoint.single_requested_source().ok_or_else(invalid)?;
    let &[front, back] = source.camera_ids.as_slice() else {
        return Err(invalid());
    };
    let rig_id = validate_rig(db, front, back, rig.rear_center_m, source.names.len())?;
    for camera in &model.cameras {
        let matches = db
            .query_row(
                "SELECT model=?2 AND width=?3 AND height=?4 AND params=?5
                 FROM cameras WHERE camera_id=?1",
                params![
                    camera.id,
                    camera.model_id,
                    camera.width,
                    camera.height,
                    camera
                        .params
                        .iter()
                        .flat_map(|x| x.to_le_bytes())
                        .collect::<Vec<_>>()
                ],
                |r| r.get::<_, bool>(0),
            )
            .map_err(database_read_error)?;
        if !matches {
            return Err(invalid());
        }
    }

    // Each expected name must consume one distinct image, frame assignment
    // and feature pair. Include unregistered samples in this proof: the whole
    // database is published, even when only a subset reached the sparse map.
    let mut registered = model
        .images
        .iter()
        .map(|image| (image.pose.name.as_str(), image))
        .collect::<HashMap<_, _>>();
    let mut query = db
        .prepare(
            "SELECT i.image_id, f.frame_id, k.rows, k.cols, k.data
             FROM images i
             JOIN frame_data a ON a.data_id=i.image_id AND a.sensor_type=0
             JOIN frames f ON f.frame_id=a.frame_id
             JOIN keypoints k ON k.image_id=i.image_id
             JOIN descriptors d ON d.image_id=i.image_id
             WHERE i.name=?1 AND i.camera_id=?2 AND a.sensor_id=i.camera_id
               AND f.rig_id=?3 AND k.cols IN (2,4,6)
               AND d.type=0 AND d.cols=128 AND d.rows=k.rows
               AND ((typeof(d.data)='blob' AND length(d.data)=128*k.rows)
                    OR (d.data IS NULL AND k.rows=0))",
        )
        .map_err(database_read_error)?;
    let mut frames = HashSet::new();
    let mut images = HashSet::new();
    for pair in insv_rig::physical_names(&source.names).as_chunks::<2>().0 {
        let mut paired_frame = None;
        for (name, camera) in pair.iter().zip([front, back]) {
            if cancel.is_cancelled() {
                return Err(SplatError::Cancelled);
            }
            let (id, frame, rows, cols, data): (u32, u32, usize, usize, Option<Vec<u8>>) = query
                .query_row(params![name, camera, rig_id], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                })
                .map_err(database_read_error)?;
            let image = registered.remove(name.as_str());
            if !images.insert(id)
                || paired_frame
                    .replace(frame)
                    .is_some_and(|other| other != frame)
                || image.is_some_and(|i| i.pose.id != id || i.pose.camera_id != camera)
                || !direct_input::keypoints_match(
                    rows,
                    cols,
                    &data.unwrap_or_default(),
                    image.map(|i| i.observations.as_slice()),
                )
            {
                return Err(invalid());
            }
        }
        if !frames.insert(paired_frame.ok_or_else(invalid)?) {
            return Err(invalid());
        }
    }
    if !registered.is_empty() {
        return Err(invalid());
    }
    Ok(())
}

fn validate_rig(
    db: &Connection,
    front: u32,
    back: u32,
    rear_center_m: [f64; 3],
    frames: usize,
) -> Result<u32> {
    // The private attempt contains one complete capture rig. Exact counts
    // exclude orphan/duplicate rows that would be hidden by the joins.
    let (id, pose): (u32, Vec<u8>) = db
        .query_row(
            "SELECT r.rig_id, s.sensor_from_rig FROM rigs r
             JOIN rig_sensors s USING(rig_id)
             WHERE r.ref_sensor_type=0 AND r.ref_sensor_id=?1
               AND s.sensor_type=0 AND s.sensor_id=?2 AND length(s.sensor_from_rig)=56
               AND (SELECT count(*) FROM rigs)=1
               AND (SELECT count(*) FROM rig_sensors)=1
               AND (SELECT count(*) FROM cameras)=2
               AND (SELECT count(*) FROM frames)=?3
               AND (SELECT count(*) FROM frame_data)=2*?3
               AND (SELECT count(*) FROM images)=2*?3
               AND (SELECT count(*) FROM keypoints)=2*?3
               AND (SELECT count(*) FROM descriptors)=2*?3",
            params![front, back, frames],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(database_read_error)?;
    // COLMAP stores little-endian doubles [qw,qx,qy,qz,tx,ty,tz].
    // The rear camera turns 180 degrees around Y and t = -R * centre.
    // Unlike the sparse reconstruction, this calibration is in metres.
    let [x, y, z] = rear_center_m;
    for (index, (chunk, expected)) in pose
        .as_chunks::<8>()
        .0
        .iter()
        .zip([0., 0., 1., 0., x, -y, z])
        .enumerate()
    {
        let actual = f64::from_le_bytes(*chunk);
        let actual = if index == 2 { actual.abs() } else { actual };
        if !actual.is_finite() || (actual - expected).abs() > 1e-9 {
            return Err(invalid());
        }
    }
    Ok(id)
}
