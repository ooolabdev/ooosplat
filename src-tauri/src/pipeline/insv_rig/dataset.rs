//! Transform a registered lens without moving its optical centre. The sparse
//! input is paired; order and reference IDs remain logical time samples.
use super::project::{training_name, Manifest};
use super::*;
use crate::{
    pipeline::{
        material_masks,
        training_masks::{self, TrainingMaskManifest},
    },
    reconstruction::{colmap_model::ColmapCamera, direct_input::ModelImage},
};
use std::{collections::HashMap, fs};

pub(super) fn view_pose(
    eye: usize,
    view: RigView,
    pose: &PosedImage,
    name: String,
    id: u32,
) -> Result<PosedImage> {
    use panorama::{mul, product, quaternion, rotation, transpose};
    // COLMAP has already applied the rear mount. Only the face rotation
    // changes here. Rotating t along with R leaves C=-R^T t unchanged.
    let local = product(
        transpose(view.to_rig(eye)?),
        RigView::Spherical.to_rig(eye)?,
    );
    Ok(PosedImage {
        id,
        camera_id: (eye + 1) as u32,
        name,
        qvec: quaternion(product(local, rotation(pose.qvec))),
        tvec: mul(local, pose.tvec),
    })
}

#[allow(clippy::too_many_arguments)]
pub(in crate::pipeline::runner) fn build(
    paths: &ProjectPaths,
    rig: &InsvRig,
    authority: &Model,
    destination: &Path,
    masks: &mut TrainingMaskManifest,
    references: &mut HashMap<String, String>,
    derived: &mut Model,
    cancel: &CancellationToken,
    mut progress: impl FnMut(u64),
) -> Result<()> {
    let dir = root(paths, rig)?;
    let manifest = Manifest::open(paths, rig)?;
    let size = manifest.training_side();
    let mut params = manifest.view(0).intrinsics(size)?.to_vec();
    if !rig.pinhole {
        params.extend([0.; 4])
    }
    for id in [1, 2] {
        derived.cameras.push(ColmapCamera {
            id,
            model_id: if rig.pinhole { 1 } else { 5 },
            model: if rig.pinhole {
                "PINHOLE"
            } else {
                "OPENCV_FISHEYE"
            }
            .into(),
            width: size as u64,
            height: size as u64,
            params: params.clone(),
        });
    }
    let point_indices = derived
        .points
        .iter()
        .enumerate()
        .map(|(idx, p)| (p.id, idx))
        .collect::<HashMap<_, _>>();
    let sensors_by_id = authority
        .images
        .iter()
        .map(|i| (i.pose.id, i))
        .collect::<HashMap<_, _>>();
    for (parent, sensors) in pairs(authority)? {
        if !manifest.frames.contains_key(parent) {
            return Err(changed());
        }
        for (eye, sensor) in sensors.into_iter().enumerate() {
            for face in 0..manifest.view_count() {
                check(cancel)?;
                let name = training_name(eye, face, parent)?;
                let src = manifest.verify(&dir, &format!("train/{name}"), cancel)?;
                let validity = manifest.verify(&dir, &format!("valid/{name}"), cancel)?;
                let image::DynamicImage::ImageLuma8(keep) =
                    material_masks::decode_oriented(&validity)?
                else {
                    return Err(changed());
                };
                if keep.dimensions() != (size, size)
                    || keep.as_raw().iter().any(|&v| !matches!(v, 0 | 255))
                {
                    return Err(changed());
                }
                let dest = destination.join("images").join(&name);
                owned_path(&paths.project, &dest)?;
                fs::create_dir_all(dest.parent().ok_or_else(changed)?)?;
                let mut source = fs::File::open(src)?;
                let mut out = fs::File::create_new(&dest)?;
                std::io::copy(&mut source, &mut out)?;
                drop(out);
                let id = u32::try_from(derived.images.len() + 1).map_err(|_| changed())?;
                let pose = view_pose(eye, manifest.view(face), sensor, name.clone(), id)?;
                let mut observations = Vec::new();
                for o in &sensors_by_id[&sensor.id].observations {
                    let Some(point) = o.point else { continue };
                    if let Some([x, y]) =
                        reproject(o.x, o.y, manifest.side, manifest.pinhole, face)?
                    {
                        if keep.get_pixel(x.floor() as u32, y.floor() as u32)[0] == 0 {
                            continue;
                        }
                        let slot = u32::try_from(observations.len()).map_err(|_| changed())?;
                        let idx = *point_indices.get(&point).ok_or_else(changed)?;
                        derived.points[idx].track.push((id, slot));
                        observations.push(crate::reconstruction::direct_input::Observation {
                            x,
                            y,
                            point: Some(point),
                        });
                    }
                }
                training_masks::record_view(masks, destination, &name, parent, Some(keep), cancel)?;
                derived.images.push(ModelImage { pose, observations });
                if !masks.excluded.contains(&name) {
                    references.entry(parent.to_owned()).or_insert(name);
                }
                progress(u64::from(id));
            }
        }
    }
    Ok(())
}

/// Move the *measured* ray, not the triangulated estimate, into its owning
/// view. No fictitious observations or cross-camera parallax are introduced.
fn reproject(x: f64, y: f64, side: u32, pinhole: bool, face: u8) -> Result<Option<[f64; 2]>> {
    let h = f64::from(side);
    let (sx, cx) = ((x / h - 1.) * std::f64::consts::PI).sin_cos();
    let (sy, cy) = ((y / h - 0.5) * std::f64::consts::PI).sin_cos();
    let d = [sx * cy, sy, cx * cy];
    let (u, v, size) = if pinhole {
        let r = RigView::Pinhole(face).to_rig(0)?;
        let [x, y, z] = panorama::mul(panorama::transpose(r), d);
        if z <= 0. {
            return Ok(None);
        }
        let size = f64::from(side / 2);
        ((1. + x / z) * size * 0.5, (1. + y / z) * size * 0.5, size)
    } else {
        let radius = d[0].hypot(d[1]);
        let f = RigView::Fisheye.intrinsics(side)?[0];
        let k = if radius > 1e-12 {
            f * radius.atan2(d[2]) / radius
        } else if d[2] > 0. {
            0.
        } else {
            return Ok(None);
        };
        (h * 0.5 + d[0] * k, h * 0.5 + d[1] * k, h)
    };
    Ok(((0.0..size).contains(&u) && (0.0..size).contains(&v)).then_some([u, v]))
}
