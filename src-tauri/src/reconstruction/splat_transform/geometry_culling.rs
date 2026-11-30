//! Offline, exact multi-view voting and byte-preserving Gaussian filtering.
use super::*;
use crate::reconstruction::geometry::{self, Calibration, View};
use core::Votes;
#[cfg(test)]
use core::{classify, Depth, Gaussian, Vote};
use ooo_splat_inference::geometry_core as core;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;

pub(crate) use core::RECORD_BYTES;
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeometryPublication {
    pub version: u32,
    pub raw_path: PathBuf,
    pub raw_sha256: String,
    pub raw_count: u64,
    pub raw_size: u64,
    pub votes_path: PathBuf,
    pub votes_sha256: String,
    pub default_threshold: u32,
    pub maximum_threshold: u32,
    pub filtered_sha256: String,
}

fn checked_layout(path: &Path) -> Result<(BufReader<File>, PlyLayout)> {
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut reader = BufReader::with_capacity(1024 * 1024, file);
    let layout = parse_layout(&mut reader)?;
    if layout
        .count
        .checked_mul(layout.stride as u64)
        .and_then(|n| n.checked_add(layout.header.len() as u64))
        != Some(size)
    {
        return Err(geometry::invalid("Invalid Gaussian payload length"));
    }
    Ok((reader, layout))
}

pub fn compute_votes(
    source: &Path,
    dataset: &Path,
    views: &[View],
    cal: &BTreeMap<String, Calibration>,
    destination: &Path,
    cancel: &CancellationToken,
    progress: impl FnMut(u64, u64),
) -> Result<Option<u32>> {
    Ok(core::compute_votes(
        source,
        dataset,
        views,
        cal,
        destination,
        cancel,
        progress,
    )?)
}

fn safe_file(root: &Path, relative: &Path) -> Result<PathBuf> {
    let path = crate::pipeline::geometry_supervision::owned(root, relative)?;
    if !path.metadata()?.is_file() {
        return Err(geometry::invalid("Geometry artifact outside project"));
    }
    Ok(path)
}

impl GeometryPublication {
    /// A single vote is a manual preview choice, never a publication default.
    pub(crate) fn allows_edit_threshold(&self, threshold: u32) -> bool {
        (1..=self.maximum_threshold).contains(&threshold)
    }

    pub fn verify(&self, root: &Path, cancel: &CancellationToken) -> Result<(PathBuf, PathBuf)> {
        if !matches!(self.version, VERSION | 2)
            || self.raw_count == 0
            || self.default_threshold < 2
            || self.maximum_threshold < self.default_threshold
        {
            return Err(geometry::invalid("Invalid geometry publication"));
        }
        let raw = safe_file(root, &self.raw_path)?;
        let votes = safe_file(root, &self.votes_path)?;
        let info = inspect_gaussian_ply(&raw)?;
        if info.splat_count != self.raw_count
            || info.file_size != self.raw_size
            || self.raw_count.checked_mul(RECORD_BYTES as u64) != Some(votes.metadata()?.len())
            || crate::video::panorama::fingerprint_cancellable(&raw, cancel)? != self.raw_sha256
            || crate::video::panorama::fingerprint_cancellable(&votes, cancel)? != self.votes_sha256
        {
            return Err(geometry::invalid(
                "Geometry publication artifact identity mismatch",
            ));
        }
        Ok((raw, votes))
    }
    pub fn mask(&self, root: &Path, threshold: u32, cancel: &CancellationToken) -> Result<Vec<u8>> {
        if !self.allows_edit_threshold(threshold) {
            return Err(geometry::invalid("Invalid geometry culling threshold"));
        }
        let (_, votes) = self.verify(root, cancel)?;
        mask_from_versioned_votes(&votes, self.raw_count, threshold, self.version, cancel)
    }
}

#[cfg(test)]
pub fn mask_from_votes(
    votes: &Path,
    count: u64,
    threshold: u32,
    cancel: &CancellationToken,
) -> Result<Vec<u8>> {
    mask_from_versioned_votes(votes, count, threshold, VERSION, cancel)
}
pub fn mask_from_versioned_votes(
    votes: &Path,
    count: u64,
    threshold: u32,
    version: u32,
    cancel: &CancellationToken,
) -> Result<Vec<u8>> {
    if threshold == 0 || count.checked_mul(RECORD_BYTES as u64) != Some(votes.metadata()?.len()) {
        return Err(geometry::invalid("Invalid geometry vote cache"));
    }
    let mut reader = BufReader::new(File::open(votes)?);
    let mut mask = vec![
        0;
        usize::try_from(count.div_ceil(8))
            .map_err(|_| geometry::invalid("Vote cache too large"))?
    ];
    let mut bytes = [0; RECORD_BYTES];
    for i in 0..count {
        if i % 4096 == 0 {
            geometry::cancelled(cancel)?;
        }
        reader.read_exact(&mut bytes)?;
        let (vote, checked) = Votes::guarded(bytes, version)?;
        // Only the manually selected endpoint trusts the views already sampled.
        // A known surface veto still wins, even when other views were not checked.
        let remove = if threshold == 1 {
            vote.empty > 0 && vote.surface == 0
        } else {
            checked && vote.eligible(threshold)
        };
        if remove {
            mask[(i / 8) as usize] |= 1 << (i % 8);
        }
    }
    Ok(mask)
}

/// No transformation of any surviving record (even identity transform code
/// can normalize quaternions/SH). The mask is on the original index domain.
pub fn filter_records(
    source: &Path,
    destination: &Path,
    deleted: &[u8],
    cancel: &CancellationToken,
) -> Result<PlyInfo> {
    let (mut reader, layout) = checked_layout(source)?;
    if deleted.len() as u64 != layout.count.div_ceil(8) {
        return Err(geometry::invalid("Geometry mask length mismatch"));
    }
    let remove = |i: u64| deleted[(i / 8) as usize] & (1 << (i % 8)) != 0;
    let count = (0..layout.count).filter(|i| !remove(*i)).count() as u64;
    if count == 0 {
        return Err(geometry::invalid(
            "Geometry filter removed all Gaussian points",
        ));
    }
    let mut writer = BufWriter::with_capacity(
        1024 * 1024,
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(destination)?,
    );
    writer.write_all(&header_with_vertex_count(&layout.header, count))?;
    let mut row = vec![0; layout.stride];
    for i in 0..layout.count {
        if i % 4096 == 0 {
            geometry::cancelled(cancel)?;
        }
        reader.read_exact(&mut row)?;
        if !remove(i) {
            writer.write_all(&row)?;
        }
    }
    writer.flush()?;
    writer.get_ref().sync_all()?;
    drop(writer);
    let (info, _, _) =
        super::validate_training_ply_classified(destination, cancel).map_err(|e| e.into_error())?;
    Ok(info)
}

/// Freeze a saved editor crop in its display coordinate frame, but leave the
/// retained Gaussian records in the reconstruction frame for Warm reshoots.
pub fn filter_saved_edits(
    source: &Path,
    destination: &Path,
    transform: GaussianTransform,
    crop: Option<GaussianCrop>,
    mut deleted: Vec<u8>,
    cancel: &CancellationToken,
) -> Result<PlyInfo> {
    if let Some(crop) = crop {
        let (mut reader, layout) = checked_layout(source)?;
        if deleted.len() as u64 != layout.count.div_ceil(8) {
            return Err(geometry::invalid("Geometry edit mask length mismatch"));
        }
        let (mapped, rotation) = engine_transform_to_ply(transform.validate()?);
        let mut row = vec![0; layout.stride];
        for i in 0..layout.count {
            if i % 4096 == 0 {
                geometry::cancelled(cancel)?;
            }
            reader.read_exact(&mut row)?;
            if !crop.contains(transformed_engine_point(&row, &layout, mapped, rotation)) {
                deleted[(i / 8) as usize] |= 1 << (i % 8);
            }
        }
    }
    filter_records(source, destination, &deleted, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_manual_one_vote_endpoint_can_include_an_unfinished_guard() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("votes.bin");
        let eligible = Votes {
            empty: 5,
            surface: 0,
            independent: true,
        }
        .encode();
        let mut incomplete = eligible;
        incomplete[8] |= 2;
        let mut vetoed = incomplete;
        vetoed[4..8].copy_from_slice(&1u32.to_le_bytes());
        std::fs::write(&file, [eligible, incomplete, vetoed].concat()).unwrap();
        let cancel = CancellationToken::new();
        assert_eq!(
            mask_from_versioned_votes(&file, 3, 1, 2, &cancel).unwrap(),
            vec![3]
        );
        for threshold in 2..=5 {
            assert_eq!(
                mask_from_versioned_votes(&file, 3, threshold, 2, &cancel).unwrap(),
                vec![1]
            );
        }
        assert_eq!(
            mask_from_versioned_votes(&file, 3, 6, 2, &cancel).unwrap(),
            vec![0]
        );
        for threshold in [1, 2] {
            assert!(mask_from_versioned_votes(&file, 3, threshold, 1, &cancel).is_err());
        }
        assert!(mask_from_versioned_votes(&file, 3, 0, 2, &cancel).is_err());
        assert!(mask_from_versioned_votes(&file, 4, 1, 2, &cancel).is_err());
        std::fs::write(&file, eligible).unwrap();
        assert_eq!(
            mask_from_versioned_votes(&file, 1, 2, 1, &cancel).unwrap(),
            vec![1]
        );
    }
    #[test]
    fn reference_vote_protects_surface_and_invalid_neighborhoods() {
        let view = View {
            name: "a.png".into(),
            camera: ooo_splat_inference::Pinhole {
                width: 32,
                height: 32,
                fx: 20.,
                fy: 20.,
                cx: 16.,
                cy: 16.,
            },
            rotation: [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
            center: [0.; 3],
        };
        let mut depth = Depth::from_pixel(32, 32, image::Luma([32767]));
        let cal = Calibration {
            erp_parent: None,
            scale: 10.0,
            confidence: 1.0,
            coverage: 1.0,
            points: 80,
            check_error: None,
        };
        let g = |z| Gaussian {
            position: [0., 0., z],
            axes: [[0.1, 0., 0.], [0., 0.1, 0.], [0., 0., 0.1]],
        };
        assert_eq!(classify(&g(2.), &view, &depth, cal), Vote::Empty);
        assert_eq!(classify(&g(5.), &view, &depth, cal), Vote::Surface);
        depth.put_pixel(16, 16, image::Luma([65535]));
        assert_eq!(classify(&g(2.), &view, &depth, cal), Vote::Unknown);
    }

    #[test]
    fn erp_overlap_has_one_positive_owner_and_preserves_both_surface_vetoes() {
        let c = ooo_splat_inference::Pinhole {
            width: 512,
            height: 512,
            fx: 244.,
            fy: 244.,
            cx: 256.,
            cy: 256.,
        };
        let view = |name: &str, q| View {
            name: name.into(),
            camera: c,
            rotation: core::quaternion_matrix(q).unwrap(),
            center: [0.; 3],
        };
        let h = 0.5_f64.sqrt();
        let front = view("front", [1., 0., 0., 0.]);
        let side = view("side", [h, 0., -h, 0.]);
        let cal = Calibration {
            erp_parent: Some(0),
            scale: 10.,
            confidence: 1.,
            coverage: 1.,
            points: 100,
            check_error: None,
        };
        let depth = Depth::from_pixel(512, 512, image::Luma([32767u16]));
        assert!(!core::multiple_reliable_sources([&cal; 6]));
        assert!(core::multiple_reliable_sources([
            &cal,
            &Calibration {
                erp_parent: Some(1),
                ..cal
            }
        ]));
        for (x, wants) in [(1.99, 1), (2.0, 0), (2.01, 1)] {
            let mut g = Gaussian {
                position: [x, 0., 2.],
                axes: [[0.0001, 0., 0.], [0., 0.0001, 0.], [0., 0., 0.0001]],
            };
            let votes = [&front, &side].map(|v| classify(&g, v, &depth, cal));
            assert_eq!(votes.iter().filter(|v| **v == Vote::Empty).count(), wants);
            g.position = [x * 2.5, 0., 5.];
            assert!([&front, &side]
                .iter()
                .all(|v| classify(&g, v, &depth, cal) == Vote::Surface));
        }
    }
    #[test]
    fn threshold_only_restores_automatic_votes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("votes");
        let mut f = File::create(&path).unwrap();
        for v in [
            Votes {
                empty: 2,
                surface: 0,
                independent: true,
            },
            Votes {
                empty: 5,
                surface: 0,
                independent: true,
            },
            Votes {
                empty: 9,
                surface: 1,
                independent: true,
            },
            Votes {
                empty: 9,
                surface: 0,
                independent: false,
            },
        ] {
            f.write_all(&v.encode()).unwrap();
        }
        for (empty, surface) in [(1, 0), (1, 1), (0, 0)] {
            f.write_all(
                &Votes {
                    empty,
                    surface,
                    independent: false,
                }
                .encode(),
            )
            .unwrap();
        }
        drop(f);
        let token = CancellationToken::new();
        assert_eq!(mask_from_votes(&path, 7, 1, &token).unwrap(), [0b0001_1011]);
        assert_eq!(mask_from_votes(&path, 7, 2, &token).unwrap(), [3]);
        assert_eq!(mask_from_votes(&path, 7, 3, &token).unwrap(), [2]);
        assert_eq!(mask_from_votes(&path, 7, 6, &token).unwrap(), [0]);
    }

    #[test]
    fn repeated_views_cannot_vote_independently_and_surface_support_vetoes_removal() {
        // Actual voting over the original PLY index domain, not an injected
        // final mask. One foreground Gaussian, one supported surface Gaussian.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("depths")).unwrap();
        let raw = root.join("raw.ply");
        let mut file = File::create(&raw).unwrap();
        write!(
            file,
            "ply\nformat binary_little_endian 1.0\nelement vertex 2\n"
        )
        .unwrap();
        for name in [
            "x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1",
            "scale_2", "rot_0", "rot_1", "rot_2", "rot_3",
        ] {
            writeln!(file, "property float {name}").unwrap();
        }
        writeln!(file, "end_header").unwrap();
        let mut rows = vec![];
        for z in [1.0f32, 5.0] {
            let values = [
                0.2, 0.0, z, 0.125, 0.3, 0.75, -0.5, -4., -4., -4., 1., 0., 0., 0.,
            ];
            let row = values
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>();
            file.write_all(&row).unwrap();
            rows.push(row);
        }
        drop(file);
        let token = CancellationToken::new();
        let mut views = vec![];
        let mut cal = BTreeMap::new();
        for (i, center) in [[0., 0., 0.], [0., 0., 0.], [0.5, 0., 0.], [0., 0., 0.]]
            .into_iter()
            .enumerate()
        {
            let name = format!("view-{i}.png");
            let view = View {
                name: name.clone(),
                camera: ooo_splat_inference::Pinhole {
                    width: 64,
                    height: 64,
                    fx: 30.,
                    fy: 30.,
                    cx: 32.,
                    cy: 32.,
                },
                rotation: [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
                center,
            };
            Depth::from_pixel(
                64,
                64,
                image::Luma([if i == 3 { 6553u16 } else { 32767u16 }]),
            )
            .save(root.join("depths").join(name))
            .unwrap();
            cal.insert(
                view.key(),
                Calibration {
                    erp_parent: None,
                    scale: 10.,
                    confidence: 1.,
                    points: 80,
                    coverage: 1.,
                    check_error: Some(0.),
                },
            );
            views.push(view);
        }
        let repeated = root.join("repeated.bin");
        compute_votes(&raw, root, &views[..2], &cal, &repeated, &token, |_, _| {}).unwrap();
        assert_eq!(mask_from_votes(&repeated, 2, 2, &token).unwrap(), [0]);
        assert_eq!(mask_from_votes(&repeated, 2, 1, &token).unwrap(), [1]);
        let independent = root.join("independent.bin");
        compute_votes(
            &raw,
            root,
            &views[..3],
            &cal,
            &independent,
            &token,
            |_, _| {},
        )
        .unwrap();
        let mask = mask_from_votes(&independent, 2, 2, &token).unwrap();
        assert_eq!(mask, [1]);
        let filtered = root.join("filtered.ply");
        let info = filter_records(&raw, &filtered, &mask, &token).unwrap();
        assert_eq!(info.splat_count, 1);
        let (mut reader, _) = checked_layout(&filtered).unwrap();
        let mut remaining = vec![];
        reader.read_to_end(&mut remaining).unwrap();
        assert_eq!(remaining, rows[1]);
        let supported = root.join("supported.bin");
        compute_votes(&raw, root, &views, &cal, &supported, &token, |_, _| {}).unwrap();
        assert_eq!(mask_from_votes(&supported, 2, 2, &token).unwrap(), [0]);
        assert_eq!(mask_from_votes(&supported, 2, 1, &token).unwrap(), [0]);
        token.cancel();
        assert!(matches!(
            mask_from_votes(&supported, 2, 2, &token),
            Err(SplatError::Cancelled)
        ));
    }

    #[test]
    #[ignore = "read-only replay of the 226,389-splat reference project"]
    fn real_published_one_vote_preview_replay() {
        let root = PathBuf::from(
            std::env::var_os("OOOSPLAT_CULLING_REFERENCE_PROJECT").expect("reference project"),
        );
        let g = crate::project::catalog::geometry_publication(&root)
            .unwrap()
            .expect("committed geometry");
        assert_eq!(
            (
                g.raw_count,
                g.default_threshold,
                g.maximum_threshold,
                g.version
            ),
            (226_389, 2, 31, 1)
        );
        assert_eq!(
            g.votes_sha256,
            "bb6ad9474f49bb22387fe54636f9ff546506b0bf3eb7dc9ef8ca4cc684d8d7c5"
        );
        let cancel = CancellationToken::new();
        let (_, path) = g.verify(&root, &cancel).unwrap();
        let records = std::fs::read(&path).unwrap();
        let mask = |threshold| {
            mask_from_versioned_votes(&path, g.raw_count, threshold, g.version, &cancel).unwrap()
        };
        let count = |bits: &[u8]| bits.iter().map(|byte| byte.count_ones()).sum::<u32>();
        let strong = g.mask(&root, 1, &cancel).unwrap();
        let original = mask(2);
        assert_eq!((count(&original), count(&strong)), (12_307, 15_342));
        assert!(original
            .iter()
            .zip(&strong)
            .all(|(old, new)| old & !new == 0));
        for threshold in 2..=g.maximum_threshold {
            // The exact pre-change mask, on every original index including padding.
            let mut legacy = vec![0u8; original.len()];
            for (index, r) in records.as_chunks::<RECORD_BYTES>().0.iter().enumerate() {
                if Votes::decode(*r).unwrap().eligible(threshold) {
                    legacy[index / 8] |= 1 << (index % 8);
                }
            }
            assert!(mask(threshold) == legacy, "legacy threshold {threshold}");
        }
        assert!(mask(2) == original);
        assert_eq!(
            crate::video::panorama::fingerprint_cancellable(&root.join("final.ply"), &cancel)
                .unwrap(),
            g.filtered_sha256
        );
    }

    #[test]
    #[ignore = "requires explicitly supplied local reference experiment"]
    fn real_reference_votes_and_hard_filter() {
        let reference = PathBuf::from(
            std::env::var_os("OOOSPLAT_GEOMETRY_REFERENCE_ROOT").expect("reference root"),
        );
        let output = PathBuf::from(
            std::env::var_os("OOOSPLAT_GEOMETRY_VALIDATION_DIR")
                .expect("isolated output directory"),
        );
        std::fs::create_dir(&output).unwrap();
        let dataset = reference.join("dataset");
        let sparse = if dataset.join("sparse/cameras.bin").is_file() {
            dataset.join("sparse")
        } else {
            dataset.join("sparse/0")
        };
        let model = crate::reconstruction::direct_input::read_model(&sparse).unwrap();
        let names = std::fs::read_to_string(reference.join("train-views.txt")).unwrap();
        let names = names.lines().collect::<std::collections::HashSet<_>>();
        let views = geometry::views(&model)
            .unwrap()
            .into_iter()
            .filter(|v| names.contains(v.name.as_str()))
            .collect::<Vec<_>>();
        let cal: BTreeMap<String, Calibration> =
            serde_json::from_slice(&std::fs::read(dataset.join("depth-calibration.json")).unwrap())
                .unwrap();
        let raw = reference.join("EFreeDistNoCalNoRel/final.ply");
        let votes = output.join("votes.bin");
        let token = CancellationToken::new();
        let started = std::time::Instant::now();
        let maximum = compute_votes(&raw, &dataset, &views, &cal, &votes, &token, |a, b| {
            eprintln!("votes {a}/{b}")
        })
        .unwrap()
        .unwrap();
        let vote_ms = started.elapsed().as_millis();
        let count = inspect_gaussian_ply(&raw).unwrap().splat_count;
        let mut results = vec![];
        for threshold in [2, 3, 4] {
            let dir = output.join(format!("threshold-{threshold}"));
            std::fs::create_dir(&dir).unwrap();
            let mask = mask_from_votes(&votes, count, threshold, &token).unwrap();
            let start = std::time::Instant::now();
            let info = filter_records(&raw, &dir.join("final.ply"), &mask, &token).unwrap();
            results.push(serde_json::json!({"threshold":threshold,"splats":info.splat_count,"filterMs":start.elapsed().as_millis()}));
        }
        std::fs::write(output.join("summary.json"),serde_json::to_vec_pretty(&serde_json::json!({"raw":count,"maximumVotes":maximum,"voteMs":vote_ms,"results":results})).unwrap()).unwrap();
    }
}
