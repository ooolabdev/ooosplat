//! Local optical comparison only. No job, project, database or application state.
use super::{insv, insv_source, probe_video_metadata, PlannedFrame, ProcessManager};
use crate::{
    engines::ffmpeg::insv::decode_rig_pairs,
    error::Result,
    video::{insv::RigView, panorama},
};
use image::{
    codecs::png::{CompressionType, FilterType, PngEncoder},
    ExtendedColorType, ImageEncoder, RgbImage,
};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::mpsc,
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

const SIDE: u32 = 1024;
// Fixed zero-based frame/PTS pairs from the 008 synchronized timeline fixture.
// The decoder checks both actual source indices and both measured PTS against
// these times. No second full-file frame scan or estimate from nominal FPS.
const SAMPLES: [(u64, i64); 3] = [(582, 582_582), (589, 589_589), (592, 592_592)];
const FACES: [&str; 5] = ["center", "up", "down", "left", "right"];

fn explicit_path(name: &str) -> PathBuf {
    let path = PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("Missing {name}")));
    assert!(path.is_absolute());
    let attributes = fs::symlink_metadata(&path).unwrap().file_attributes();
    assert_eq!(attributes & FILE_ATTRIBUTE_REPARSE_POINT, 0);
    path
}

fn check_ffmpeg(ffmpeg: &Path) -> Result<()> {
    assert!(ffmpeg
        .file_name()
        .is_some_and(|s| s.eq_ignore_ascii_case("ffmpeg.exe")));
    let manifest: Value = serde_json::from_str(include_str!("../../../../engines/manifest.json"))?;
    let mut checked = Vec::new();
    for file in manifest["requiredFiles"].as_array().unwrap() {
        let Some(name) = file["path"]
            .as_str()
            .unwrap()
            .strip_prefix("engines/ffmpeg/")
        else {
            continue;
        };
        let path = ffmpeg.with_file_name(name);
        let metadata = fs::symlink_metadata(&path)?;
        assert!(
            metadata.is_file() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
        );
        assert!(
            panorama::fingerprint(&path)?.eq_ignore_ascii_case(file["sha256"].as_str().unwrap()),
            "Unexpected bundled {name}"
        );
        checked.push(name);
    }
    assert!(checked.contains(&"ffmpeg.exe") && checked.contains(&"ffprobe.exe"));
    Ok(())
}

fn png(
    dir: &Path,
    name: &str,
    data: &[u8],
    (width, height): (u32, u32),
    color: ExtendedColorType,
) -> Result<Value> {
    let path = dir.join(name);
    let mut out = BufWriter::new(File::create_new(&path)?);
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::NoFilter)
        .write_image(data, width, height, color)
        .map_err(std::io::Error::other)?;
    out.flush()?;
    Ok(json!({"file":name, "width":width, "height":height, "sha256":panorama::fingerprint(&path)?}))
}

fn sample(
    stitcher: &insv::Stitcher,
    dir: &Path,
    index: usize,
    pair: [&RgbImage; 2],
    cancel: &CancellationToken,
) -> Result<Value> {
    fs::create_dir(dir)?;
    let rgb = |name: &str, image: &RgbImage| {
        png(
            dir,
            name,
            image.as_raw(),
            image.dimensions(),
            ExtendedColorType::Rgb8,
        )
    };
    let attitude = stitcher.erp_to_rig(index)?;
    let mut views = Vec::new();
    for (lens, raw) in pair.into_iter().enumerate() {
        let eye = ["front", "back"][lens];
        assert_eq!(raw.dimensions(), (SIDE, SIDE));
        let decoded = rgb(&format!("{eye}-decoded.png"), raw)?;
        let mut cameras = Vec::new();
        for (view, label, side) in std::iter::once((RigView::Spherical, "spherical", SIDE)).chain(
            FACES
                .into_iter()
                .enumerate()
                .map(|(i, name)| (RigView::Pinhole(i as u8), name, SIDE / 2)),
        ) {
            let start = Instant::now();
            let image = stitcher.rig_view(index, lens, raw, view, side, None, None, cancel)?;
            let render_us = start.elapsed().as_micros();
            let size = if view == RigView::Spherical {
                (2 * side, side)
            } else {
                (side, side)
            };
            assert_eq!(image.rgb.dimensions(), size);
            assert_eq!(image.mask.dimensions(), size);
            assert!(image.foreground.is_none());
            let mut valid = 0u64;
            for (&m, &pixel) in image
                .mask
                .as_raw()
                .iter()
                .zip(image.rgb.as_raw().as_chunks::<3>().0)
            {
                match m {
                    255 => valid += 1,
                    0 => assert_eq!(pixel, [0, 0, 0]),
                    _ => panic!("non-binary optical mask"),
                }
            }
            let total = image.mask.as_raw().len() as u64;
            assert!(valid > 0 && (view == RigView::Pinhole(0) || valid < total));
            let to_rig = view.to_rig(lens)?;
            let stem = format!("{eye}-{label}");
            let color = rgb(&format!("{stem}.png"), &image.rgb)?;
            let mask = png(
                dir,
                &format!("{stem}-mask.png"),
                image.mask.as_raw(),
                size,
                ExtendedColorType::L8,
            )?;
            cameras.push(json!({
                "view":label, "viewToRig":to_rig,
                "viewToErp":panorama::product(panorama::transpose(attitude), to_rig),
                "intrinsics":view.intrinsics(side)?, "rgb":color, "mask":mask,
                "validPixels":valid, "totalPixels":total, "rigViewUs":render_us
            }));
        }
        views.push(json!({"lens":lens, "eye":eye, "decoded":decoded, "views":cameras}));
    }
    let start = Instant::now();
    let erp = stitcher.stitch(index, pair, cancel)?;
    let stitch_us = start.elapsed().as_micros();
    assert_eq!(erp.dimensions(), (2 * SIDE, SIDE));
    let comparison = rgb("erp.png", &erp)?;
    Ok(json!({
        "sourceFrameIndex":index, "directory":index.to_string(), "erpToRig":attitude,
        "erp":comparison, "stitchUs":stitch_us, "lenses":views
    }))
}

#[tokio::test]
#[ignore = "Windows only. Run alone with the original 008, bundled FFmpeg and a fresh private directory"]
async fn native_x6_008_rig_samples() -> Result<()> {
    assert!(std::env::args_os().any(|a| a == "--exact"));
    let input = explicit_path("OOOSPLAT_INSV_X6_008");
    let ffmpeg = explicit_path("OOOSPLAT_INSV_FFMPEG");
    let root = explicit_path("OOOSPLAT_INSV_OUTPUT");
    assert!(input.is_file() && insv::is_insv(&input));
    assert!(fs::read_dir(&root)?.next().is_none());
    check_ffmpeg(&ffmpeg)?;
    let before = panorama::source_identity(&input)?;
    let clip = insv_source::recording(&input)?;
    assert_eq!(clip.sources.len(), 1);
    let tracks = clip.tracks.map(|t| (t.source_index, t.video_index));
    assert_eq!(tracks, [(0, 1), (0, 0)]);
    let centers = clip.centers_m.expect("missing measured optical centres");
    let manager = ProcessManager::new();
    let ffprobe = ffmpeg.with_file_name("ffprobe.exe");
    let (video, meta) = probe_video_metadata(&ffprobe, &input, None, &manager).await?;
    assert_eq!(meta["insvModel"], "Insta360 X6");
    assert_eq!(
        (video.width, video.height, video.total_frames),
        (7680, 3840, 1435)
    );
    assert!((video.fps - 30000. / 1001.).abs() < 1e-5);
    let stitcher = clip.prepare(video.total_frames as usize, video.fps, SIDE)?;
    assert!(stitcher.stabilized() && !stitcher.uses_gpu());
    let plan = SAMPLES.map(|(source_frame_index, pts)| PlannedFrame {
        source_frame_index,
        timestamp_seconds: Some(pts as f64 / 30_000.),
    });
    let (tx, rx) = mpsc::channel();
    let output = root.clone();
    Box::pin(decode_rig_pairs(
        &ffmpeg,
        &input,
        &plan,
        &video,
        SIDE,
        &manager,
        move |index, pair, cancel| {
            let dir = output.join(index.to_string());
            let row = sample(&stitcher, &dir, index as usize, pair, cancel)?;
            tx.send(row).unwrap();
            Ok(())
        },
    ))
    .await?;
    assert_eq!(panorama::source_identity(&input)?, before);
    let mut rows = rx.try_iter().collect::<Vec<_>>();
    assert_eq!(rows.len(), SAMPLES.len());
    for (row, (index, pts)) in rows.iter_mut().zip(SAMPLES) {
        assert_eq!(row["sourceFrameIndex"], index);
        row["expectedPts"] = json!(pts);
        row["timestampSeconds"] = json!(pts as f64 / 30_000.);
    }
    // Publish the evidence only after both FFmpeg stats and the identity agree.
    let report = json!({
        "version":1, "sourceIdentity":before, "pairedStatsVerified":true,
        "expectedTimeBase":[1,30000], "sourceAndVideoTracks":tracks, "centersM":centers,
        "axes":"right, down, forward. Matrices multiply column directions. Pixel centres are (x+0.5,y+0.5).",
        "intrinsicsOrder":{"spherical":["width","height","cx","cy"], "pinhole":["fx","fy","cx","cy"]},
        "frames":rows
    });
    let mut receipt = File::create_new(root.join("report.json"))?;
    receipt.write_all(&serde_json::to_vec_pretty(&report)?)?;
    receipt.flush()?;
    Ok(())
}
