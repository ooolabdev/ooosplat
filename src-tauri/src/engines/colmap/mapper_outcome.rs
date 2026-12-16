//! Narrow recovery decisions for optional Mapper attempts. Display categories
//! and strings are deliberately not an execution policy.
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use crate::{
    error::{Result, SplatError},
    failure::EngineProcessFailure,
    reconstruction::{good_registered_ratio, ReconstructionQuality, ReconstructionReport},
};

pub(crate) fn is_recoverable_mapper_geometry_failure(error: &SplatError) -> bool {
    match error {
        SplatError::EngineProcess(failure) => failure.is_mapper_geometry_failure(),
        SplatError::Diagnostic { source, .. } => is_recoverable_mapper_geometry_failure(source),
        _ => false,
    }
}

/// Honor an identity-bound initialization recovery selection, when present.
/// Otherwise select the same largest/stably ordered model as before, without interpreting
/// a permission error, broken model or missing member as an empty result.
/// `None` means no model was produced, or every model was provably unusable.
pub(crate) fn select_reconstruction_model(
    root: &Path,
    input_images: u64,
) -> Result<Option<(PathBuf, ReconstructionReport)>> {
    Ok(select_with_summary(root, input_images)?.model)
}

pub(crate) struct Selection {
    pub model: Option<(PathBuf, ReconstructionReport)>,
    pub unusable_counts: Option<(u64, u64)>,
}

pub(crate) fn select_with_summary(root: &Path, input_images: u64) -> Result<Selection> {
    if input_images == 0 {
        return Err(SplatError::Process(
            "Invalid Mapper input image count".into(),
        ));
    }
    let root_meta = std::fs::symlink_metadata(root)?;
    if !root_meta.file_type().is_dir() {
        return Err(SplatError::InvalidPath(root.into()));
    }
    if let Some(selected) = super::initialization_selection::read(root)? {
        let report = inspect_candidate(&selected, input_images, &mut None)?.ok_or_else(|| {
            SplatError::Process("Selected Mapper initialization model is empty".into())
        })?;
        return Ok(Selection {
            model: Some((selected, report)),
            unusable_counts: None,
        });
    }
    let mut children = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            return Err(SplatError::InvalidPath(entry.path()));
        }
        if kind.is_dir() {
            children.push(entry.path());
        }
    }
    children.sort();
    let mut candidates = vec![root.to_path_buf()];
    candidates.extend(children);
    let mut best: Option<(PathBuf, ReconstructionReport)> = None;
    let mut unusable_counts = None;
    for candidate in candidates {
        let Some(report) = inspect_candidate(&candidate, input_images, &mut unusable_counts)?
        else {
            continue;
        };
        if best
            .as_ref()
            .is_none_or(|(_, previous)| report.registered_images > previous.registered_images)
        {
            best = Some((candidate, report));
        }
    }
    Ok(Selection {
        unusable_counts: if best.is_none() {
            unusable_counts.flatten()
        } else {
            None
        },
        model: best,
    })
}

/// Shared by the lightweight initialization assessment and final selection.
/// Normal models still get a single full graph check at final selection.
pub(super) fn candidate_counts(path: &Path) -> Result<Option<(u64, u64)>> {
    let mut counts = Vec::with_capacity(3);
    for name in ["cameras.bin", "images.bin", "points3D.bin"] {
        let file = path.join(name);
        let metadata = match std::fs::symlink_metadata(&file) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if !metadata.file_type().is_file() {
            return Err(SplatError::InvalidPath(file));
        }
        let mut reader = File::open(&file)?;
        let mut count = [0; 8];
        reader.read_exact(&mut count)?;
        counts.push((u64::from_le_bytes(count), metadata.len()));
    }
    if counts.is_empty() {
        return Ok(None);
    }
    if counts.len() != 3 {
        return Err(SplatError::Process(
            "COLMAP sparse model output is incomplete".into(),
        ));
    }
    if counts[0].0 == 0 {
        return Err(SplatError::Process("Invalid COLMAP camera count".into()));
    }
    let (images, image_bytes) = counts[1];
    let points = counts[2].0;
    // Bound read_registered_images' reserve by the smallest binary record.
    if images > image_bytes.saturating_sub(8) / 73 {
        return Err(SplatError::Process(
            "Invalid COLMAP registered-image count".into(),
        ));
    }
    if images == 0 || points == 0 {
        crate::reconstruction::direct_input::validate_empty_mapper_candidate(path, images, points)?;
    }
    Ok(Some((images, points)))
}

fn inspect_candidate(
    path: &Path,
    input_images: u64,
    unusable_counts: &mut Option<Option<(u64, u64)>>,
) -> Result<Option<ReconstructionReport>> {
    let Some((images, points)) = candidate_counts(path)? else {
        return Ok(None);
    };
    if images == 0 || points == 0 {
        check_input_count(images, input_images)?;
        // Never sum separate components or report one arbitrary sibling.
        // Only a single verified pair (or unanimous counts) is meaningful.
        let counts = (images, points);
        let agreed = unusable_counts.get_or_insert(Some(counts));
        if *agreed != Some(counts) {
            *agreed = None;
        }
        return Ok(None);
    }
    let model = crate::reconstruction::direct_input::read_model(path)?;
    let registered_images = model.images.len() as u64;
    let points_3d = model.points.len() as u64;
    check_input_count(registered_images, input_images)?;
    let registered_ratio = registered_images as f64 / input_images as f64;
    Ok(Some(ReconstructionReport {
        input_images,
        registered_images,
        registered_ratio,
        points_3d,
        quality: if registered_ratio >= good_registered_ratio() {
            ReconstructionQuality::Good
        } else {
            ReconstructionQuality::Warning
        },
    }))
}

fn check_input_count(registered_images: u64, input_images: u64) -> Result<()> {
    if registered_images > input_images {
        return Err(SplatError::Process(
            "COLMAP model contains more registered images than its input".into(),
        ));
    }
    Ok(())
}

pub(super) fn with_previous_geometry_attempts(
    current: SplatError,
    previous: Vec<EngineProcessFailure>,
) -> SplatError {
    if previous.is_empty() || matches!(current, SplatError::Cancelled) {
        return current;
    }
    let mut flattened = Vec::new();
    for attempt in previous {
        flatten_attempt(attempt, &mut flattened);
    }
    match current {
        SplatError::EngineProcess(mut failure) => {
            // At most the three frozen initialization seeds, with any native
            // Caspar/Ceres chain still owned by its respective seed.
            for attempt in std::mem::take(&mut failure.previous_attempts) {
                flatten_attempt(attempt, &mut flattened);
            }
            failure.previous_attempts = flattened;
            SplatError::EngineProcess(failure)
        }
        error => {
            let detail = flattened
                .iter()
                .enumerate()
                .map(|(index, attempt)| {
                    let tail: String = attempt.detail.chars().take(1024).collect();
                    format!(
                        "Previous Mapper geometry attempt {}: {}\n{}",
                        index + 1,
                        attempt.termination,
                        tail
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            SplatError::Diagnostic {
                source: Box::new(error),
                detail,
            }
        }
    }
}

pub(super) fn with_previous_mapper_attempt(
    current: SplatError,
    previous: SplatError,
) -> SplatError {
    match previous {
        SplatError::EngineProcess(failure) => {
            with_previous_geometry_attempts(current, vec![*failure])
        }
        _ => current,
    }
}

fn flatten_attempt(mut attempt: EngineProcessFailure, output: &mut Vec<EngineProcessFailure>) {
    for earlier in std::mem::take(&mut attempt.previous_attempts) {
        flatten_attempt(earlier, output);
    }
    output.push(attempt);
    // Original Mapper plus three seeds, each with at most Caspar/Ceres.
    // Keep the most recent/root-cause context if a foreign caller passes more.
    const MAX_CONTEXT_ATTEMPTS: usize = 8;
    if output.len() > MAX_CONTEXT_ATTEMPTS {
        output.remove(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reconstruction::{
        colmap_model::ColmapCamera,
        direct_input::{Model, ModelImage, Observation, Point},
    };
    use crate::video::panorama::PosedImage;

    fn counted_file(path: &Path, count: u64) {
        let mut bytes = count.to_le_bytes().to_vec();
        bytes.push(0);
        std::fs::write(path, bytes).unwrap();
    }

    fn fixture(images: u32) -> Model {
        Model {
            cameras: vec![ColmapCamera {
                id: 1,
                model_id: 2,
                model: "SIMPLE_RADIAL".into(),
                width: 64,
                height: 48,
                params: vec![50., 32., 24., 0.],
            }],
            images: (1..=images)
                .map(|id| ModelImage {
                    pose: PosedImage {
                        id,
                        camera_id: 1,
                        name: format!("{id}.png"),
                        qvec: [1., 0., 0., 0.],
                        tvec: [id as f64, 0., 0.],
                    },
                    observations: vec![Observation {
                        x: 32.,
                        y: 24.,
                        point: Some(1),
                    }],
                })
                .collect(),
            points: vec![Point {
                id: 1,
                xyz: [0., 0., 1.],
                rgb: [128; 3],
                error: 0.,
                track: (1..=images).map(|id| (id, 0)).collect(),
            }],
        }
    }

    fn model(path: &Path, images: u32) {
        fixture(images).write(path).unwrap();
    }

    fn without_points(images: u32) -> Model {
        let mut model = fixture(images);
        model.points.clear();
        for image in &mut model.images {
            image.observations[0].point = None;
        }
        model
    }

    #[test]
    #[ignore = "requires OOOSPLAT_TEST_HISTORICAL_SPARSE pointing to the original IMG_8025 sparse directory"]
    fn historical_img_8025_selects_valid_colmap_sibling_read_only() {
        let root = PathBuf::from(
            std::env::var_os("OOOSPLAT_TEST_HISTORICAL_SPARSE")
                .expect("set OOOSPLAT_TEST_HISTORICAL_SPARSE"),
        );
        assert_eq!(candidate_counts(&root.join("0")).unwrap(), Some((3, 0)));
        let cancel = tokio_util::sync::CancellationToken::new();
        let assessed = super::super::initialization::assess_output(&root, &cancel)
            .unwrap()
            .unwrap();
        let (selected, report) = select_reconstruction_model(&root, 1071).unwrap().unwrap();
        assert_eq!(selected, root.join("1"));
        assert_eq!(assessed.model, selected);
        assert_eq!(
            (assessed.registered_images, assessed.points_3d),
            (1008, 54753)
        );
        assert_eq!((report.registered_images, report.points_3d), (1008, 54753));
        assert_eq!(report.input_images, 1071);
    }

    #[tokio::test]
    #[ignore = "requires the initial and refilled 002cut sparse directories"]
    async fn historical_002cut_selects_initial_and_refilled_models_read_only() {
        let config = serde_json::from_str(include_str!(
            "../../../../config/pipeline-optimization.json"
        ))
        .unwrap();
        crate::presets::with_pipeline_config(config, async {
            let cancel = tokio_util::sync::CancellationToken::new();
            for (stage, variable, input, expected) in [
                ("initial", "OOOSPLAT_TEST_002CUT_INITIAL_SPARSE", 45, 24),
                ("refilled", "OOOSPLAT_TEST_002CUT_REFILLED_SPARSE", 56, 56),
            ] {
                let root = PathBuf::from(std::env::var_os(variable).expect(variable));
                assert!(root.is_absolute(), "{variable} must be absolute");
                let assessed = super::super::initialization::assess_output(&root, &cancel)
                    .unwrap()
                    .unwrap();
                let (selected, report) =
                    select_reconstruction_model(&root, input).unwrap().unwrap();
                assert!(assessed.model == selected);
                assert_eq!(report.input_images, input);
                assert_eq!(report.registered_images, expected);
                assert_eq!(assessed.registered_images, report.registered_images);
                assert_eq!(assessed.points_3d, report.points_3d);
                assert!(report.points_3d > 0);
                let relative = selected.strip_prefix(&root).unwrap().to_str().unwrap();
                assert!(relative.bytes().all(|c| c.is_ascii_digit()));
                let model = if relative.is_empty() {
                    "root"
                } else {
                    relative
                };
                println!(
                    "002cut {stage} model={model} input={input} registered={} points={}",
                    report.registered_images, report.points_3d
                );
            }
        })
        .await;
    }

    #[test]
    fn initialization_and_selection_skip_only_complete_unusable_models_in_either_order() {
        use super::super::initialization::{assess_output, assess_recovery_output};
        let cancel = tokio_util::sync::CancellationToken::new();
        for (empty, usable) in [("0", "1"), ("1", "0")] {
            for unusable in [without_points(3), without_points(0), fixture(0)] {
                let root = tempfile::tempdir().unwrap();
                let empty = root.path().join(empty);
                let usable = root.path().join(usable);
                unusable.write(&empty).unwrap();
                assert!(crate::reconstruction::direct_input::read_model(&empty).is_err());
                assert!(assess_output(root.path(), &cancel).unwrap().is_none());
                assert!(assess_recovery_output(root.path(), &cancel)
                    .unwrap()
                    .is_none());
                assert!(select_reconstruction_model(root.path(), 20)
                    .unwrap()
                    .is_none());
                model(&usable, 2);
                for assess in [assess_output, assess_recovery_output] {
                    assert_eq!(assess(root.path(), &cancel).unwrap().unwrap().model, usable);
                }
                let (path, report) = select_reconstruction_model(root.path(), 20)
                    .unwrap()
                    .unwrap();
                assert_eq!(path, usable);
                assert_eq!(report.registered_images, 2);
                assert!(matches!(report.quality, ReconstructionQuality::Warning));
                if unusable.images.len() == 3 {
                    assert!(select_reconstruction_model(root.path(), 2).is_err());
                }
            }
        }
    }

    fn reject_in_both_passes(root: &Path) {
        let cancel = tokio_util::sync::CancellationToken::new();
        assert!(super::super::initialization::assess_output(root, &cancel).is_err());
        assert!(super::super::initialization::assess_recovery_output(root, &cancel).is_err());
        assert!(select_reconstruction_model(root, 20).is_err());
    }

    #[test]
    fn failure_counts_require_verified_unambiguous_output() {
        let root = tempfile::tempdir().unwrap();
        let summary = || {
            select_with_summary(root.path(), 10)
                .unwrap()
                .unusable_counts
        };
        assert_eq!(summary(), None);
        without_points(3).write(&root.path().join("0")).unwrap();
        assert_eq!(summary(), Some((3, 0)));
        without_points(1).write(&root.path().join("1")).unwrap();
        assert_eq!(summary(), None);
        without_points(3).write(&root.path().join("2")).unwrap();
        assert_eq!(summary(), None);
        model(&root.path().join("3"), 2);
        let selection = select_with_summary(root.path(), 10).unwrap();
        assert!(selection.model.is_some() && selection.unusable_counts.is_none());
    }

    #[test]
    fn unusable_sibling_cannot_hide_a_broken_graph_or_malformed_records() {
        let root = tempfile::tempdir().unwrap();
        model(&root.path().join("0"), 12);
        let sibling = root.path().join("1");
        let mut broken = fixture(3);
        broken.points.clear(); // Dangling observations, unlike a valid zero-point model.
        broken.write(&sibling).unwrap();
        reject_in_both_passes(root.path());
        let mut broken = fixture(3);
        broken.images.clear(); // Dangling track in the opposite direction.
        broken.write(&sibling).unwrap();
        reject_in_both_passes(root.path());
        let mut broken = without_points(3);
        broken.images[0].pose.camera_id = 9;
        broken.write(&sibling).unwrap();
        reject_in_both_passes(root.path());
        for name in ["cameras.bin", "images.bin", "points3D.bin"] {
            without_points(3).write(&sibling).unwrap();
            let path = sibling.join(name);
            let mut bytes = std::fs::read(&path).unwrap();
            bytes.push(1);
            std::fs::write(&path, &bytes).unwrap();
            reject_in_both_passes(root.path());
            std::fs::write(&path, &bytes[..bytes.len() - 2]).unwrap();
            reject_in_both_passes(root.path());
            std::fs::remove_file(&path).unwrap();
            reject_in_both_passes(root.path());
        }
    }

    #[tokio::test]
    async fn frozen_choice_cannot_be_replaced_by_a_sibling_if_it_becomes_unusable() {
        let root = tempfile::tempdir().unwrap();
        let selected = root.path().join("1");
        model(&root.path().join("0"), 12);
        model(&selected, 3);
        save_selection(root.path(), &selected).await;
        without_points(3).write(&selected).unwrap();
        assert!(select_reconstruction_model(root.path(), 20).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn locked_empty_table_keeps_the_original_io_error_in_both_passes() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        model(&root.path().join("0"), 12);
        let sibling = root.path().join("1");
        without_points(3).write(&sibling).unwrap();
        let _locked = File::options()
            .read(true)
            .share_mode(0)
            .open(sibling.join("points3D.bin"))
            .unwrap();
        let cancel = tokio_util::sync::CancellationToken::new();
        for error in [
            super::super::initialization::assess_output(root.path(), &cancel).unwrap_err(),
            select_reconstruction_model(root.path(), 20).unwrap_err(),
        ] {
            assert_eq!(error.io_error().unwrap().raw_os_error(), Some(32));
        }
    }

    #[test]
    fn selector_keeps_stable_largest_model_without_swallowing_broken_siblings() {
        let root = tempfile::tempdir().unwrap();
        assert!(select_reconstruction_model(root.path(), 20)
            .unwrap()
            .is_none());
        for (name, images) in [("0", 3), ("1", 12), ("2", 12)] {
            let path = root.path().join(name);
            model(&path, images);
        }
        let (selected, report) = select_reconstruction_model(root.path(), 20)
            .unwrap()
            .unwrap();
        assert_eq!(selected, root.path().join("1"));
        assert_eq!(report.registered_images, 12);
        std::fs::write(root.path().join("2/images.bin"), b"broken").unwrap();
        assert!(matches!(
            select_reconstruction_model(root.path(), 20),
            Err(SplatError::Io(_))
        ));
    }

    #[test]
    fn readable_headers_do_not_hide_corrupt_records_or_observation_references() {
        let root = tempfile::tempdir().unwrap();
        model(root.path(), 3);
        let mut broken = crate::reconstruction::direct_input::read_model(root.path()).unwrap();
        broken.images[0].observations[0].point = Some(999);
        broken.write(root.path()).unwrap();
        assert!(select_reconstruction_model(root.path(), 20).is_err());
        model(root.path(), 3);
        counted_file(&root.path().join("images.bin"), 3);
        assert!(select_reconstruction_model(root.path(), 20).is_err());
    }

    #[test]
    fn partial_model_and_non_file_members_are_not_geometry_rejections() {
        let root = tempfile::tempdir().unwrap();
        counted_file(&root.path().join("cameras.bin"), 1);
        assert!(select_reconstruction_model(root.path(), 20).is_err());
        std::fs::create_dir(root.path().join("images.bin")).unwrap();
        assert!(matches!(
            select_reconstruction_model(root.path(), 20),
            Err(SplatError::InvalidPath(_))
        ));
        assert!(matches!(
            select_reconstruction_model(&root.path().join("missing"), 20),
            Err(SplatError::Io(_))
        ));
    }

    #[test]
    fn generic_source_text_or_io_never_enables_recovery() {
        for error in [
            SplatError::Process("Failed to create any sparse model".into()),
            SplatError::Io(std::io::Error::from_raw_os_error(5)),
            SplatError::Cancelled,
        ] {
            assert!(!is_recoverable_mapper_geometry_failure(&error));
        }
    }

    async fn save_selection(root: &Path, selected: &Path) {
        let cancel = tokio_util::sync::CancellationToken::new();
        let assessment = super::super::initialization::assess_model(selected, &cancel)
            .unwrap()
            .unwrap();
        super::super::initialization_selection::save(root, &assessment, &cancel)
            .await
            .unwrap();
    }

    fn selection_path(root: &Path) -> PathBuf {
        root.join(super::super::initialization_selection::RECORD_NAME)
    }

    #[tokio::test]
    async fn recovered_selection_keeps_smaller_valid_model_after_reopen() {
        let root = tempfile::tempdir().unwrap();
        let invalid = root.path().join("0");
        let selected = root.path().join("1");
        model(&invalid, 18);
        let mut bad = crate::reconstruction::direct_input::read_model(&invalid).unwrap();
        bad.cameras[0].params[3] = 1.93;
        bad.write(&invalid).unwrap();
        model(&selected, 12);
        // No record preserves the old policy; unrelated outputs do not gain
        // initialization recovery's camera bounds merely by using a selector.
        assert_eq!(
            select_reconstruction_model(root.path(), 20)
                .unwrap()
                .unwrap()
                .0,
            invalid
        );
        let originals = std::fs::read(invalid.join("cameras.bin")).unwrap();
        save_selection(root.path(), &selected).await;
        for _ in 0..2 {
            let (path, report) = select_reconstruction_model(root.path(), 20)
                .unwrap()
                .unwrap();
            assert_eq!(path, selected);
            assert_eq!(report.registered_images, 12);
        }
        assert_eq!(
            std::fs::read(invalid.join("cameras.bin")).unwrap(),
            originals
        );
    }

    #[tokio::test]
    async fn recovered_selection_rejects_changed_missing_or_malformed_evidence() {
        for name in ["cameras.bin", "images.bin", "points3D.bin"] {
            let root = tempfile::tempdir().unwrap();
            model(&root.path().join("0"), 18);
            let selected = root.path().join("1");
            model(&selected, 12);
            save_selection(root.path(), &selected).await;
            let path = selected.join(name);
            let mut bytes = std::fs::read(&path).unwrap();
            // Same-length edits must not be accepted based on size alone.
            *bytes.last_mut().unwrap() ^= 1;
            std::fs::write(&path, bytes).unwrap();
            assert!(select_reconstruction_model(root.path(), 20).is_err());
            std::fs::remove_file(&path).unwrap();
            assert!(select_reconstruction_model(root.path(), 20).is_err());
        }
        let root = tempfile::tempdir().unwrap();
        model(&root.path().join("0"), 3);
        std::fs::write(selection_path(root.path()), b"{").unwrap();
        assert!(select_reconstruction_model(root.path(), 20).is_err());
    }

    #[tokio::test]
    async fn recovered_selection_rejects_unknown_version_or_escaping_path() {
        let root = tempfile::tempdir().unwrap();
        let selected = root.path().join("1");
        model(&selected, 12);
        save_selection(root.path(), &selected).await;
        let path = selection_path(root.path());
        let original: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for relative in ["../1", "1/..", "1\\..", "C:\\outside", "1:stream", ".", ""] {
            let mut changed = original.clone();
            changed["model"] = relative.into();
            std::fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
            assert!(select_reconstruction_model(root.path(), 20).is_err());
        }
        let mut changed = original;
        changed["version"] = 99.into();
        std::fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
        assert!(select_reconstruction_model(root.path(), 20).is_err());
    }

    #[tokio::test]
    async fn recovered_selection_write_failure_or_cancellation_cannot_report_success() {
        let root = tempfile::tempdir().unwrap();
        let selected = root.path().join("1");
        model(&selected, 12);
        let cancel = tokio_util::sync::CancellationToken::new();
        let assessment = super::super::initialization::assess_model(&selected, &cancel)
            .unwrap()
            .unwrap();
        let cancelled = tokio_util::sync::CancellationToken::new();
        cancelled.cancel();
        assert!(matches!(
            super::super::initialization_selection::save(root.path(), &assessment, &cancelled)
                .await,
            Err(SplatError::Cancelled)
        ));
        assert!(!selection_path(root.path()).exists());
        std::fs::create_dir(selection_path(root.path())).unwrap();
        assert!(
            super::super::initialization_selection::save(root.path(), &assessment, &cancel)
                .await
                .is_err()
        );
        assert!(select_reconstruction_model(root.path(), 20).is_err());
        assert!(selected.join("cameras.bin").is_file());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn recovered_selection_rejects_redirected_model_and_record() {
        let root = tempfile::tempdir().unwrap();
        let selected = root.path().join("1");
        model(&selected, 12);
        save_selection(root.path(), &selected).await;
        let moved = root.path().join("moved");
        std::fs::rename(&selected, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &selected).unwrap();
        assert!(select_reconstruction_model(root.path(), 20).is_err());
        std::fs::remove_file(&selected).unwrap();
        std::fs::rename(&moved, &selected).unwrap();
        let record = selection_path(root.path());
        let outside = root.path().join("moved-record.json");
        std::fs::rename(&record, &outside).unwrap();
        std::os::unix::fs::symlink(&outside, &record).unwrap();
        assert!(select_reconstruction_model(root.path(), 20).is_err());
    }
}
