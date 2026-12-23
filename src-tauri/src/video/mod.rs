pub mod extract;
pub mod frame_plan;
pub mod gps;
pub mod image_projection;
pub mod image_sequence;
pub mod insv;
#[cfg(test)]
mod insv_integration_tests;
pub(crate) mod insv_source;
pub mod panorama;
mod png_camera_metadata;
pub mod probe;

/// Generation sources only. Auxiliary mask videos must already be projected.
pub(crate) fn is_video_file(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|ext| {
        ext.eq_ignore_ascii_case("mp4")
            || ext.eq_ignore_ascii_case("mov")
            || ext.eq_ignore_ascii_case("insv")
    })
}

pub use frame_plan::{
    minimum_selected_frames, FramePlan, FrameSelectionStrategy, PlannedFrame,
    QualityV2FrameSelection, UniformRatioFrameSelection,
};
pub use image_sequence::{
    analyze_image_sequence, create_plan as create_image_plan, is_image_file, list_images,
    normalized_image_name, prepare_image_sequence, prepare_reshoot_image_sequence,
    prepare_scanned_image_sequence, scan_image_sequence, validate_prepared_image_names,
    validate_prepared_image_sequence, validate_reshoot_image_sequence, ImagePreparationObserver,
    ImagePreparationPhase, ImagePreparationProgress, ImageSequenceInfo, ImageSequenceNaming,
    ImageSequenceScan, PreparedImageSequence, ScannedImage, LARGE_SEQUENCE_WARNING_COUNT,
};
pub use probe::{
    parse_ffprobe_json, prepared_video_dimensions, scaled_video_dimensions, video_can_scale_to,
    VideoInfo,
};
