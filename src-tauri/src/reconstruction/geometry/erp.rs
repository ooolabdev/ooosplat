//! Calibration anchors for pinhole faces. The authoritative spherical tracks
//! stay in their original coordinate system; never graft 2D ERP tracks into
//! the training model or use an unobserved scene point as a depth observation.
use super::{cancelled, invalid, mat_vec, quaternion_matrix, transpose, Model, Result};
use crate::{
    reconstruction::direct_input::read_model,
    video::panorama::{fingerprint_cancellable, read_poses, FACES},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub(crate) struct Source {
    pub model: PathBuf,
    pub manifest: PathBuf,
}

impl Source {
    fn aliases(&self) -> Result<PathBuf> {
        self.manifest
            .parent()
            .and_then(Path::parent)
            .map(|p| p.join("sphere-training-model"))
            .ok_or_else(|| invalid("Missing ERP alias model"))
    }
    pub(crate) fn identity(
        &self,
        base: &str,
        derived: &Path,
        cancel: &CancellationToken,
    ) -> Result<String> {
        let mut sha = Sha256::new();
        sha.update(b"observed-erp-face-anchors-v1\0");
        sha.update(base);
        let aliases = self.aliases()?;
        for dir in [self.model.as_path(), derived, &aliases] {
            for file in crate::reconstruction::colmap_model::reusable_model_files(dir)? {
                sha.update(fingerprint_cancellable(&file, cancel)?);
            }
        }
        sha.update(fingerprint_cancellable(&self.manifest, cancel)?);
        Ok(format!("{:x}", sha.finalize()))
    }
    pub(crate) fn load(&self, derived: &Model, cancel: &CancellationToken) -> Result<FaceAnchors> {
        cancelled(cancel)?;
        let authority = read_model(&self.model)?;
        let manifest: Manifest = serde_json::from_reader(std::io::BufReader::new(
            std::fs::File::open(&self.manifest)?,
        ))?;
        let aliases = read_poses(&self.aliases()?)?
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect();
        FaceAnchors::new(&authority, derived, manifest, &aliases, cancel)
    }
}

/// Read the same parent/face evidence used by geometry calibration without
/// materializing calibration points. Legacy panorama-only datasets have no
/// alias model or `erp/` name prefix.
pub(crate) fn budget_face_parents(
    authority: &Model,
    derived: &Model,
    manifest_path: &Path,
    alias_model: Option<&Path>,
    prefix: &str,
    excluded: Option<&std::collections::BTreeSet<String>>,
    cancel: &CancellationToken,
) -> Result<HashMap<String, u32>> {
    cancelled(cancel)?;
    let manifest: Manifest =
        serde_json::from_reader(std::io::BufReader::new(std::fs::File::open(manifest_path)?))?;
    let aliases = if let Some(alias_model) = alias_model {
        read_poses(alias_model)?
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect()
    } else {
        let cameras: HashSet<_> = authority
            .cameras
            .iter()
            .filter(|c| c.model_id == 17)
            .map(|c| c.id)
            .collect();
        authority
            .images
            .iter()
            .filter(|i| cameras.contains(&i.pose.camera_id))
            .map(|i| (i.pose.id, i.pose.name.clone()))
            .collect()
    };
    validate_face_parents_with_exclusions(
        authority, derived, manifest, &aliases, prefix, excluded, cancel,
    )
}

#[derive(Deserialize)]
struct Manifest {
    faces: Vec<Face>,
}
#[derive(Deserialize)]
struct Face {
    erp_image_id: u32,
    erp_name: String,
    face: String,
    image_name: String,
}
pub(crate) struct FaceAnchors {
    names: HashMap<String, u32>,
    observed: HashMap<u32, Vec<[f64; 3]>>,
}
impl FaceAnchors {
    pub(crate) fn for_view(&self, name: &str) -> Option<(u32, &[[f64; 3]])> {
        let id = *self.names.get(name)?;
        Some((id, self.observed.get(&id)?.as_slice()))
    }
    fn new(
        authority: &Model,
        derived: &Model,
        manifest: Manifest,
        aliases: &HashMap<u32, String>,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        let names = validate_face_parents(authority, derived, manifest, aliases, "erp/", cancel)?;
        let parents: HashSet<_> = names.values().copied().collect();
        let points = authority
            .points
            .iter()
            .map(|p| (p.id, p.xyz))
            .collect::<HashMap<_, _>>();
        let mut observed = HashMap::new();
        for image in authority
            .images
            .iter()
            .filter(|i| parents.contains(&i.pose.id))
        {
            cancelled(cancel)?;
            let mut seen = HashSet::new();
            let anchors = image
                .observations
                .iter()
                .filter_map(|o| o.point)
                .filter(|id| seen.insert(*id))
                .map(|id| {
                    points
                        .get(&id)
                        .copied()
                        .ok_or_else(|| invalid("Inconsistent ERP calibration face mapping"))
                })
                .collect::<Result<Vec<_>>>()?;
            observed.insert(image.pose.id, anchors);
        }
        Ok(Self { names, observed })
    }
}

fn validate_face_parents(
    authority: &Model,
    derived: &Model,
    manifest: Manifest,
    aliases: &HashMap<u32, String>,
    prefix: &str,
    cancel: &CancellationToken,
) -> Result<HashMap<String, u32>> {
    validate_face_parents_with_exclusions(
        authority, derived, manifest, aliases, prefix, None, cancel,
    )
}

fn validate_face_parents_with_exclusions(
    authority: &Model,
    derived: &Model,
    manifest: Manifest,
    aliases: &HashMap<u32, String>,
    prefix: &str,
    excluded: Option<&std::collections::BTreeSet<String>>,
    cancel: &CancellationToken,
) -> Result<HashMap<String, u32>> {
    let inconsistent = || invalid("Inconsistent ERP calibration face mapping");
    let cameras = authority
        .cameras
        .iter()
        .filter(|c| c.model_id == 17)
        .map(|c| c.id)
        .collect::<HashSet<_>>();
    let parents = authority
        .images
        .iter()
        .filter(|i| cameras.contains(&i.pose.camera_id))
        .map(|i| (i.pose.id, i))
        .collect::<HashMap<_, _>>();
    let views = derived
        .images
        .iter()
        .map(|i| (i.pose.name.as_str(), &i.pose))
        .collect::<HashMap<_, _>>();
    if parents.is_empty()
        || parents.len() != aliases.len()
        || manifest.faces.len() != parents.len().saturating_mul(6)
        || views.len() + excluded.map_or(0, |names| names.len())
            != authority.images.len() - parents.len() + manifest.faces.len()
    {
        return Err(inconsistent());
    }
    let mut names = HashMap::new();
    let mut directions = HashSet::new();
    for face in manifest.faces {
        cancelled(cancel)?;
        let id = face.erp_image_id;
        let parent = &parents.get(&id).ok_or_else(inconsistent)?.pose;
        if aliases.get(&id) != Some(&face.erp_name) {
            return Err(inconsistent());
        }
        let name = format!("{prefix}{}", face.image_name);
        let (_, rotation) = FACES
            .iter()
            .find(|(f, _)| *f == face.face)
            .ok_or_else(inconsistent)?;
        if !directions.insert((id, face.face)) || names.insert(name.clone(), id).is_some() {
            return Err(inconsistent());
        }
        if excluded.is_some_and(|set| set.contains(&name)) {
            if views.contains_key(name.as_str()) {
                return Err(inconsistent());
            }
            continue;
        }
        let pose = views.get(name.as_str()).ok_or_else(inconsistent)?;
        let pr = transpose(quaternion_matrix(parent.qvec)?);
        let expected = transpose(pr.map(|col| mat_vec(*rotation, col)));
        let got = quaternion_matrix(pose.qvec)?;
        let t = mat_vec(*rotation, parent.tvec);
        if !expected
            .iter()
            .flatten()
            .zip(got.iter().flatten())
            .all(|(a, b)| (a - b).abs() < 1e-8)
            || !t
                .iter()
                .zip(pose.tvec)
                .all(|(a, b)| (a - b).abs() <= 1e-9 * (1.0 + a.abs()))
        {
            return Err(inconsistent());
        }
    }
    for image in &authority.images {
        if !parents.contains_key(&image.pose.id)
            && (names.contains_key(&image.pose.name)
                || (views.contains_key(image.pose.name.as_str())
                    == excluded.is_some_and(|set| set.contains(&image.pose.name))))
        {
            return Err(inconsistent());
        }
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reconstruction::geometry;
    use crate::reconstruction::{
        colmap_model::ColmapCamera,
        direct_input::{ModelImage, Observation, Point},
    };
    use crate::video::panorama::PosedImage;

    fn fixture() -> (Model, Model, Manifest, HashMap<u32, String>) {
        let camera = |id, model_id| ColmapCamera {
            id,
            model_id,
            model: String::new(),
            width: 256,
            height: 256,
            params: vec![128., 128., 128., 128.],
        };
        let pose = |id, camera_id, name: String, qvec| ModelImage {
            pose: PosedImage {
                id,
                camera_id,
                name,
                qvec,
                tvec: [0.; 3],
            },
            observations: vec![],
        };
        let unit = [1., 0., 0., 0.];
        let h = 0.5_f64.sqrt();
        let mut parent = pose(70, 3, "photo.png".into(), unit);
        let mut xyz = vec![];
        // Parent ERP pixel coordinates deliberately have nothing to do with a face.
        for y in 0..8 {
            for x in 0..8 {
                let id = 1 + xyz.len() as u64;
                xyz.push(Point {
                    id,
                    xyz: [(x as f64 - 3.5) / 4., (y as f64 - 3.5) / 4., 1.],
                    rgb: [0; 3],
                    error: 0.,
                    track: vec![],
                });
                parent.observations.push(Observation {
                    x: 0.,
                    y: 0.,
                    point: Some(id),
                });
            }
        }
        parent.observations.push(parent.observations[0].clone());
        xyz.push(Point {
            id: 99,
            xyz: [0., 0., 1.],
            rgb: [0; 3],
            error: 0.,
            track: vec![],
        });
        let ordinary = pose(9, 1, "other.png".into(), unit);
        let mut faces = vec![];
        let mut images = vec![ordinary.clone()];
        for (index, (face, q)) in [
            ("front", unit),
            ("back", [0., 0., 1., 0.]),
            ("left", [h, 0., h, 0.]),
            ("right", [h, 0., -h, 0.]),
            ("up", [h, -h, 0., 0.]),
            ("down", [h, h, 0., 0.]),
        ]
        .into_iter()
        .enumerate()
        {
            let name = format!("v/{face}.png");
            faces.push(Face {
                erp_image_id: 70,
                erp_name: "alias.png".into(),
                face: face.into(),
                image_name: name.clone(),
            });
            images.push(pose(index as u32 + 20, 1, format!("erp/{name}"), q));
        }
        (
            Model {
                cameras: vec![camera(3, 17), camera(1, 1)],
                images: vec![parent, ordinary],
                points: xyz,
            },
            Model {
                cameras: vec![camera(1, 1)],
                images,
                points: vec![],
            },
            Manifest { faces },
            HashMap::from([(70, "alias.png".into())]),
        )
    }

    #[test]
    fn only_parent_tracks_reproject_into_final_faces_ordinary_views_keep_their_tracks() {
        let (authority, derived, manifest, aliases) = fixture();
        let token = CancellationToken::new();
        let anchors = FaceAnchors::new(&authority, &derived, manifest, &aliases, &token).unwrap();
        assert_eq!(anchors.for_view("erp/v/front.png").unwrap().1.len(), 64); // not 65 or 66
        assert!(anchors.for_view("other.png").is_none());
        let views = geometry::views(&derived).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        for view in &views {
            let p = tmp.path().join("depths").join(view.depth_name());
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            image::ImageBuffer::from_pixel(128, 128, image::Luma([32768u16]))
                .save(p)
                .unwrap();
        }
        let c = geometry::calibrate(&derived, &views, tmp.path(), Some(&anchors), &token).unwrap();
        let front = c["images/erp/v/front.png"];
        assert_eq!(front.points, 64);
        assert!(front.confidence >= 0.4);
        assert!((front.scale - 65535. / 32768.).abs() < 1e-9);
        assert_eq!(c["images/erp/v/back.png"].points, 0);
        assert_eq!(c["images/other.png"].erp_parent, None);
        let old = geometry::calibrate(&derived, &views, tmp.path(), None, &token).unwrap();
        assert_eq!(c["images/other.png"], old["images/other.png"]);
        assert_eq!(old["images/erp/v/front.png"].confidence, 0.);
    }

    #[test]
    fn mixed_up_face_parent_pose_or_incomplete_mapping_fails_closed() {
        for change in 0..5 {
            let (authority, mut derived, mut manifest, mut aliases) = fixture();
            match change {
                0 => {
                    manifest.faces.pop();
                }
                1 => manifest.faces[0].erp_image_id = 123,
                2 => derived.images[1].pose.tvec[0] = 1.,
                3 => {
                    aliases.insert(70, "other.png".into());
                }
                _ => manifest.faces[1].image_name = manifest.faces[0].image_name.clone(),
            }
            assert!(FaceAnchors::new(
                &authority,
                &derived,
                manifest,
                &aliases,
                &Default::default()
            )
            .is_err());
        }
    }

    #[test]
    fn authority_aliases_face_mapping_and_final_camera_each_bind_cache_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let s = Source {
            model: tmp.path().join("authority"),
            manifest: tmp.path().join("prep/panorama-training/manifest.json"),
        };
        let derived = tmp.path().join("derived");
        let alias = s.aliases().unwrap();
        for dir in [&s.model, &derived, &alias] {
            std::fs::create_dir_all(dir).unwrap();
            for name in ["images.bin", "cameras.bin", "points3D.bin"] {
                std::fs::write(dir.join(name), b"original").unwrap();
            }
        }
        std::fs::create_dir_all(s.manifest.parent().unwrap()).unwrap();
        std::fs::write(&s.manifest, b"original").unwrap();
        let token = CancellationToken::new();
        let key = s.identity("base", &derived, &token).unwrap();
        for file in [
            s.model.join("points3D.bin"),
            s.model.join("images.bin"),
            derived.join("cameras.bin"),
            alias.join("images.bin"),
            s.manifest.clone(),
        ] {
            std::fs::write(&file, b"changed").unwrap();
            assert_ne!(s.identity("base", &derived, &token).unwrap(), key);
            std::fs::write(file, b"original").unwrap();
        }
        assert_eq!(s.identity("base", &derived, &token).unwrap(), key);
        token.cancel();
        assert!(matches!(
            s.identity("base", &derived, &token),
            Err(crate::error::SplatError::Cancelled)
        ));
    }

    #[test]
    #[ignore = "requires original ERP reconstruction, predicted depth maps and an isolated output directory"]
    fn real_erp_anchor_and_vote_replay() {
        let source = PathBuf::from(std::env::var_os("OOOSPLAT_ERP_PROJECT").unwrap());
        let dest = PathBuf::from(std::env::var_os("OOOSPLAT_ERP_EVIDENCE").unwrap());
        std::fs::create_dir(&dest).unwrap();
        let dataset = source.join("work/brush/geometry/dataset");
        let derived = dataset.join("sparse/0");
        let inputs = Source {
            model: source.join("work/colmap/authoritative"),
            manifest: source
                .join("work/geometry-training-preparation/panorama-training/manifest.json"),
        };
        let model = read_model(&derived).unwrap();
        let token = CancellationToken::new();
        let anchors = inputs.load(&model, &token).unwrap();
        let views = geometry::views(&model).unwrap();
        let cal = geometry::calibrate(&model, &views, &dataset, Some(&anchors), &token).unwrap();
        let reliable: Vec<_> = cal.values().filter(|c| c.confidence >= 0.4).collect();
        let centers = reliable
            .iter()
            .map(|c| c.erp_parent.unwrap())
            .collect::<HashSet<_>>()
            .len();
        eprintln!(
            "ERP: {} faces, {} reliable, {} distinct positions",
            views.len(),
            reliable.len(),
            centers
        );
        assert_eq!((views.len(), reliable.len(), centers), (516, 423, 86));
        serde_json::to_writer(
            std::fs::File::create_new(dest.join("calibration.json")).unwrap(),
            &cal,
        )
        .unwrap();
        if let Some(raw) = std::env::var_os("OOOSPLAT_ERP_RAW") {
            use ooo_splat_inference::{geometry_core as core, geometry_schedule as schedule};
            // Replay the saved scheduler unless the acceptance run explicitly
            // requests the newer bounded policy for a separate comparison.
            let saved: serde_json::Value =
                serde_json::from_reader(std::fs::File::open(source.join("state.json")).unwrap())
                    .unwrap();
            let policy = if std::env::var_os("OOOSPLAT_ERP_BOUNDED").is_some() {
                Some(schedule::Policy::Bounded64V2)
            } else {
                serde_json::from_value(saved["generationPolicy"]["geometryViewPolicy"].clone())
                    .unwrap()
            };
            let scene = schedule::Scene {
                views: &views,
                cal: &cal,
                dataset: &dataset,
                policy,
                activity: None,
            };
            let out = dest.join("votes.bin");
            let mut stats = Default::default();
            let max = schedule::votes(
                &scene,
                Path::new(&raw),
                &out,
                &mut schedule::Cpu,
                &token,
                |_, _| {},
                &mut stats,
                schedule::GUARD_MAX,
            )
            .unwrap();
            let bytes = std::fs::metadata(&out).unwrap().len();
            let counts = [1, 2, 3].map(|threshold| {
                crate::reconstruction::splat_transform::geometry_culling::mask_from_versioned_votes(
                    &out,
                    bytes / core::RECORD_BYTES as u64,
                    threshold,
                    schedule::record_version(policy),
                    &token,
                )
                .unwrap()
                .iter()
                .map(|b| b.count_ones() as u64)
                .sum::<u64>()
            });
            eprintln!(
                "raw points={}, max={max:?}, eligible at 1/2/3={counts:?}",
                bytes / core::RECORD_BYTES as u64
            );
        }
    }
}
