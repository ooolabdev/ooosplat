//! An adapter can export several unrelated reconstructions in one sparse/0.
//! Only reciprocal, multi-view point tracks connect two camera poses.
use super::{
    check_cancel, child, closed_database, dataset, direct_input, registered_image, required_file,
    unsupported, write_new, Database, Photos, Result, ServiceError, PINHOLE,
};
use crate::reconstruction::{direct_input::Model, ReconstructionValidator};
use serde_json::{json, Value};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};
use tokio_util::sync::CancellationToken;

fn failed(message: &str) -> ServiceError {
    ServiceError::new("RECONSTRUCTION_FAILED", message)
}

fn only(root: &Path, allowed: &[&str]) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let name = entry?.file_name();
        if !allowed.iter().any(|expected| name == *expected) {
            return Err(unsupported(
                "SfM 组件输出包含额外模型、相机组或未声明的文件",
            ));
        }
    }
    Ok(())
}

fn read_output(output: &Path, photos: &Photos) -> Result<Model> {
    // Do not silently discard a second model, text representation, or rig
    // metadata that would become stale when dropping images.
    only(output, &["result.json", "sparse"])?;
    required_file(output, "result.json")?;
    let sparse = child(output, "sparse")?;
    only(&sparse, &["0"])?;
    let folder = child(&sparse, "0")?;
    let files = ["cameras.bin", "images.bin", "points3D.bin"];
    only(&folder, &files)?;
    for file in files {
        required_file(&folder, file)?;
    }

    // read_model checks both directions (including observation indices),
    // duplicates, finite values and pose norms BEFORE any track is removed.
    let model = direct_input::read_model(&folder).map_err(|_| {
        failed("SfM 组件输出的相机、位姿、稀疏点无效，或图像观测与三维点轨迹不互逆")
    })?;
    let mut bytes = 8;
    for camera in &model.cameras {
        bytes += 24 + camera.params.len() as u64 * 8;
        let focal = if matches!(camera.model_id, 1 | 4 | 6) {
            2
        } else {
            1
        };
        if !matches!(camera.model_id, 0 | 1 | 2 | 3 | 4 | 6)
            || camera.params[..focal].iter().any(|f| *f <= 0.)
            || (camera.width, camera.height) != (u64::from(photos.width), u64::from(photos.height))
        {
            return Err(unsupported("SfM 组件输出的相机与普通透视照片不符"));
        }
    }
    // The shared camera reader also supports legacy inputs with trailing
    // bytes. A component must supply an exact, unambiguous binary table.
    if folder.join("cameras.bin").metadata()?.len() != bytes {
        return Err(unsupported("SfM 组件相机表长度无效"));
    }
    let names: BTreeSet<_> = photos.names.iter().collect();
    if model
        .images
        .iter()
        .any(|image| !names.contains(&image.pose.name))
    {
        return Err(unsupported("SfM 组件返回了输入集合之外的图片"));
    }
    Ok(model)
}

/// Even an otherwise consistent reconstruction can be bound to the wrong
/// photo or feature row. Check the sealed database, never the adapter's copy.
fn verify_features(
    root: &Path,
    state: &Database,
    model: &Model,
    cancel: &CancellationToken,
) -> Result<()> {
    use direct_input::database_read_error as sql;
    if model.cameras.len() != 1
        || model.cameras[0].id != state.camera_id
        || model.cameras[0].model_id != PINHOLE
    {
        return Err(unsupported("VGGT-μ 必须沿用匹配库中的共享 PINHOLE 相机"));
    }
    let db = direct_input::open_immutable_database(&closed_database(root)?)?;
    let mut query = db
        .prepare("SELECT cols,data FROM keypoints WHERE image_id=?1")
        .map_err(sql)?;
    for image in &model.images {
        check_cancel(cancel)?;
        let pose = &image.pose;
        let Some(&(id, rows)) = state.features.get(&pose.name) else {
            return Err(unsupported("VGGT-μ 的图像不在匹配库中"));
        };
        if state.camera_id != pose.camera_id || id != pose.id {
            return Err(unsupported("VGGT-μ 的图像或相机 ID 与匹配库不一致"));
        }
        // A pose seeded before triangulation may have no feature table in
        // the reconstruction. It has no reciprocal tracks and cannot win.
        if image.observations.is_empty() {
            continue;
        }
        let (cols, data): (usize, Option<Vec<u8>>) = query
            .query_row([pose.id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(sql)?;
        if !direct_input::keypoints_match(
            rows as usize,
            cols,
            &data.unwrap_or_default(),
            Some(&image.observations),
        ) {
            return Err(unsupported("VGGT-μ 的观测坐标或特征行顺序与匹配库不一致"));
        }
    }
    Ok(())
}

// Image IDs are sparse, not array indices. Keep the smallest ID as a stable
// representative, independent of file order. Compress paths iteratively.
fn representative(parent: &mut BTreeMap<u32, u32>, mut id: u32) -> u32 {
    while parent[&id] != id {
        let next = parent[&parent[&id]];
        parent.insert(id, next);
        id = next;
    }
    id
}

struct Selection {
    summary: Value,
    unregistered: Vec<Value>,
}

#[derive(Default)]
struct Support {
    views: usize,
    points: usize,
}

fn select(
    model: &mut Model,
    photos: &Photos,
    db: Option<&Database>,
    cancel: &CancellationToken,
) -> Result<Selection> {
    let mut parent: BTreeMap<_, _> = model
        .images
        .iter()
        .map(|i| (i.pose.id, i.pose.id))
        .collect();
    let mut singletons = BTreeSet::new();
    for point in &model.points {
        check_cancel(cancel)?;
        let Some((&(first, _), rest)) = point.track.split_first() else {
            return Err(failed("SfM 组件输出包含没有任何观测的三维点"));
        };
        if rest.is_empty() {
            singletons.insert(point.id);
            continue;
        }
        if rest.iter().all(|&(id, _)| id == first) {
            return Err(failed("同一图像的重复观测不能构成多视图轨迹"));
        }
        if db.is_some_and(|db| point.track.iter().any(|(id, _)| !db.connected.contains(id))) {
            return Err(failed("VGGT-μ 的多视图轨迹引用了没有通过几何验证的图片"));
        }
        let mut root = representative(&mut parent, first);
        for &(id, _) in rest {
            let other = representative(&mut parent, id);
            parent.insert(root.max(other), root.min(other));
            root = root.min(other);
        }
    }

    let mut groups = BTreeMap::<u32, Support>::new();
    for image in &model.images {
        let id = image.pose.id;
        let root = representative(&mut parent, id);
        parent.insert(id, root);
        groups.entry(root).or_default().views += 1;
    }
    for point in &model.points {
        if point.track.len() > 1 {
            groups.entry(parent[&point.track[0].0]).or_default().points += 1;
        }
    }
    // Prefer more supported views, then more multi-view points, then the
    // smallest original image ID. A predicted pose alone is never registered.
    let selected = groups
        .iter()
        .filter(|(_, support)| support.views >= 2 && support.points > 0)
        .max_by_key(|(&id, support)| (support.views, support.points, Reverse(id)))
        .map(|(&id, _)| id);
    let components = groups
        .iter()
        .map(|(&id, support)| {
            json!({"minImageId": id, "images": support.views, "points3D": support.points,
            "selected": Some(id) == selected})
        })
        .collect::<Vec<_>>();
    let summary = json!({
        "sourceImages": model.images.len(), "sourcePoints3D": model.points.len(),
        "removedSingletonPoints": singletons.len(), "components": components,
    });

    let predicted: BTreeMap<_, _> = model
        .images
        .iter()
        .map(|i| (&i.pose.name, i.pose.id))
        .collect();
    let mut unregistered = Vec::new();
    for name in &photos.names {
        check_cancel(cancel)?;
        let (mut image_id, mut reason) = if let Some(&id) = predicted.get(name) {
            let group = parent[&id];
            if Some(group) == selected {
                continue;
            }
            let reason = if groups[&group].points == 0 {
                "noMultiViewTracks"
            } else {
                "disconnectedComponent"
            };
            (Some(id), reason)
        } else {
            (None, "notRegisteredByEngine")
        };
        if let Some(db) = db {
            let (id, rows) = db.features[name];
            image_id = Some(id);
            reason = db.rejection_reason(id, rows, reason);
        }
        unregistered.push(json!({"name": name, "imageId": image_id, "reason": reason}));
    }
    let Some(selected) = selected else {
        let mut error = failed("SfM 组件没有找到至少两张照片共享三维点的有效模型");
        error.details =
            Some(json!({"registered": [], "unregistered": unregistered, "selection": summary}));
        return Err(error);
    };

    model
        .images
        .retain(|image| parent[&image.pose.id] == selected);
    let mut cameras = BTreeSet::new();
    for image in &mut model.images {
        check_cancel(cancel)?;
        cameras.insert(image.pose.camera_id);
        // Preserve feature row indices, including the now empty slots.
        for observation in &mut image.observations {
            if observation.point.is_some_and(|id| singletons.contains(&id)) {
                observation.point = None;
            }
        }
    }
    model.cameras.retain(|camera| cameras.contains(&camera.id));
    model
        .points
        .retain(|point| point.track.len() > 1 && parent[&point.track[0].0] == selected);
    model.validate()?;
    Ok(Selection {
        summary,
        unregistered,
    })
}

pub(super) fn publish(
    root: &Path,
    output: &Path,
    photos: &Photos,
    db: Option<&Database>,
    cancel: &CancellationToken,
) -> Result<Value> {
    check_cancel(cancel)?;
    let mut model = read_output(output, photos)?;
    if let Some(state) = db {
        verify_features(root, state, &model, cancel)?;
    }
    let selection = select(&mut model, photos, db, cancel)?;
    let registered = model
        .images
        .iter()
        .map(registered_image)
        .collect::<Result<Vec<_>>>()?;
    let views: BTreeMap<_, _> = model
        .images
        .iter()
        .map(|i| (i.pose.name.clone(), i.pose.id))
        .collect();
    let points = model.points.len() as u64;
    check_cancel(cancel)?;
    fs::create_dir(root.join("sparse"))?;
    let path = root.join(dataset::MODEL);
    model.write(&path)?;
    drop(model);

    // Re-open the three rewritten files through the training admission path
    // and report counts only from that single, validated model.
    let dataset = dataset::inspect(root, cancel)?;
    let report =
        ReconstructionValidator::validate_with_input_images(photos.names.len() as u64, &path)?;
    if dataset.alpha
        || dataset.views != views
        || dataset.points != points
        || report.registered_images != registered.len() as u64
        || report.points_3d != points
        || registered.len() + selection.unregistered.len() != photos.names.len()
    {
        return Err(failed("SfM 组件的最终数据集与所选共视模型不一致"));
    }
    check_cancel(cancel)?;
    let registration = root.join("registration.json");
    write_new(
        &registration,
        &serde_json::to_vec(&json!({
            "report": report, "registered": registered, "unregistered": selection.unregistered,
            "selection": selection.summary,
        }))?,
    )?;
    Ok(
        json!({"model": path, "registration": registration, "report": report, "selection": selection.summary}),
    )
}
