//! Dual-fisheye INSV. File authorization, video-track validation and RGB
//! decoding belong to the caller. Never fall through to a single video track.
mod calibration;
mod metadata;
mod motion;
mod render;
mod rig;
mod stereo;

use calibration::Rig;
use image::RgbImage;
use metadata::{Layout, Recording};
use motion::Timeline;
use ooo_splat_inference::{geometry_job::AdapterBinding, PhysicalAdapter};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub enum InsvError {
    Io(io::Error),
    Invalid,
    Unsupported,
    MissingPair,
    Mismatch,
    Cancelled,
}

impl From<io::Error> for InsvError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

type Result<T> = std::result::Result<T, InsvError>;

/// Index into Clip::sources and video stream ordinal within that file (v:N).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LensTrack {
    pub source_index: usize,
    pub video_index: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RigView {
    Spherical,
    Fisheye,
    /// Forward, up, down, left, right in this eye's local frame.
    Pinhole(u8),
}

pub(crate) struct RigImage {
    pub(crate) rgb: RgbImage,
    pub(crate) mask: image::GrayImage,
    pub(crate) foreground: Option<image::GrayImage>,
}

pub struct Clip {
    pub camera_model: &'static str,
    pub sources: Vec<PathBuf>,
    /// In calibration order, independent of video stream order.
    pub tracks: [LensTrack; 2],
    /// Optical centres in the rig frame (+x right, +y down, +z lens 0).
    pub centers_m: Option<[[f64; 3]; 2]>,
    recording: Recording,
    second: Option<Recording>,
}

pub fn is_insv(path: &Path) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("insv"))
}

/// Local recovery identity of a single authorized file, independent of its
/// name, mtime, encoded video bytes and whether it needs a sibling.
pub fn calibration_identity(path: &Path) -> Result<[u8; 32]> {
    check_member(path, false)?;
    Recording::read(path)?.identity()
}

/// Only a name calculation. A _00_ in a single-file recording does not
/// authorize a sibling read. Call sources on the authorized input first.
pub fn companion_path(path: &Path) -> Option<PathBuf> {
    if !is_insv(path) {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    let mut words = stem.split('_');
    let (kind, day, time, lens, seq) = (
        words.next()?,
        words.next()?,
        words.next()?,
        words.next()?,
        words.next()?,
    );
    if !kind.eq_ignore_ascii_case("VID")
        || day.len() != 8
        || time.len() != 6
        || !(3..=4).contains(&seq.len())
        || ![day, time, seq]
            .iter()
            .all(|v| v.bytes().all(|c| c.is_ascii_digit()))
        || words.next().is_some()
    {
        return None;
    }
    let other = match lens {
        "00" => "10",
        "10" => "00",
        _ => return None,
    };
    let mut name = path.with_file_name(format!("{kind}_{day}_{time}_{other}_{seq}"));
    name.set_extension(path.extension()?);
    Some(name)
}

fn regular(metadata: &fs::Metadata) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(InsvError::Mismatch);
        }
    }
    if !metadata.is_file() {
        return Err(InsvError::Mismatch);
    }
    Ok(())
}

fn check_member(path: &Path, sibling: bool) -> Result<()> {
    if !is_insv(path)
        || path.file_stem().is_some_and(|s| {
            s.as_encoded_bytes()
                .get(..3)
                .is_some_and(|p| p.eq_ignore_ascii_case(b"LRV"))
        })
    {
        return Err(InsvError::Unsupported);
    }
    match fs::symlink_metadata(path) {
        Err(e) if sibling && e.kind() == io::ErrorKind::NotFound => Err(InsvError::MissingPair),
        other => regular(&other?),
    }
}

fn pair(path: &Path, other: &Path) -> Result<Vec<PathBuf>> {
    if companion_path(path).as_deref() != Some(other) {
        return Err(InsvError::Mismatch);
    }
    check_member(other, true)?;
    // The partner is constructed lexically in the same directory. Check
    // actual parents too, before reading any data from that file.
    if fs::canonicalize(path)?.parent() != fs::canonicalize(other)?.parent() {
        return Err(InsvError::Mismatch);
    }
    let mut paths = vec![path.to_owned(), other.to_owned()];
    paths.sort();
    Ok(paths)
}

/// Reads just the selected file's metadata. Returns the same ordered key
/// when a selection contains both members. Reauthorize each before open().
pub fn sources(path: &Path) -> Result<Vec<PathBuf>> {
    check_member(path, false)?;
    match Recording::read(path)?.layout {
        Layout::Split => pair(path, &companion_path(path).ok_or(InsvError::MissingPair)?),
        Layout::TwoTracks { .. } => Ok(vec![path.to_owned()]),
    }
}

/// No discovery. Only the explicitly supplied and authorized files are read.
pub fn open(path: &Path, companion: Option<&Path>) -> Result<Clip> {
    check_member(path, false)?;
    let mut recording = Recording::read(path)?;
    let (sources, second, tracks) = match (recording.layout, companion) {
        (Layout::TwoTracks { reversed }, None) => (
            vec![path.to_owned()],
            None,
            std::array::from_fn(|i| LensTrack {
                source_index: 0,
                video_index: i ^ usize::from(reversed),
            }),
        ),
        (Layout::TwoTracks { .. }, Some(_)) => return Err(InsvError::Mismatch),
        (Layout::Split, None) => return Err(InsvError::MissingPair),
        (Layout::Split, Some(other)) => {
            let files = pair(path, other)?;
            let mut second = Recording::read(other)?;
            if files[0] != path {
                std::mem::swap(&mut recording, &mut second);
            }
            recording.check_pair(&second)?;
            (
                files,
                Some(second),
                std::array::from_fn(|source_index| LensTrack {
                    source_index,
                    video_index: 0,
                }),
            )
        }
    };
    Ok(Clip {
        camera_model: recording.model,
        sources,
        tracks,
        centers_m: recording.rig.centers,
        recording,
        second,
    })
}

/// Session-only identity from the admitted training device. Never persist
/// these native handles or let a renderer choose a default adapter.
#[derive(Clone, Debug)]
pub struct GpuTarget {
    pub binding: AdapterBinding,
    pub physical: PhysicalAdapter,
    pub budget_bytes: u64,
}

/// Independent of the order or sparsity of frames selected for SfM.
pub struct Stitcher {
    rig: Rig,
    side: u32,
    frame_count: usize,
    timeline: Option<Timeline>,
    // Only rig projection requests pay for the per-eye fold limits.
    fields: [std::sync::OnceLock<Box<rig::Field>>; 2],
    #[cfg(feature = "insv-gpu")]
    gpu: std::sync::Mutex<Option<render::gpu::Renderer>>,
}

impl Clip {
    /// side is the decoded square size and ERP height, not a sensor crop.
    pub fn prepare(&self, frame_count: usize, fps: f64, side: u32) -> Result<Stitcher> {
        self.prepare_cancellable(frame_count, fps, side, &CancellationToken::new())
    }

    pub(crate) fn prepare_cancellable(
        &self,
        frame_count: usize,
        fps: f64,
        side: u32,
        cancel: &CancellationToken,
    ) -> Result<Stitcher> {
        check_cancel(cancel)?;
        if !(1..=1_000_000).contains(&frame_count)
            || !fps.is_finite()
            || fps <= 0.0
            || fps > 480.0
            || !(16..=8192).contains(&side)
        {
            return Err(InsvError::Invalid);
        }
        Ok(Stitcher {
            rig: self.recording.rig.clone(),
            side,
            frame_count,
            timeline: Timeline::build(
                &self.recording,
                self.second.as_ref(),
                frame_count,
                fps,
                cancel,
            )?,
            fields: Default::default(),
            #[cfg(feature = "insv-gpu")]
            gpu: std::sync::Mutex::new(None),
        })
    }
}

fn check_cancel(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(InsvError::Cancelled)
    } else {
        Ok(())
    }
}

impl Stitcher {
    /// Called once per extraction. Missing evidence or a failed device request
    /// keeps the CPU path available without ever trying a second adapter.
    pub fn bind_gpu(&mut self, target: &GpuTarget, cancel: &CancellationToken) -> Result<bool> {
        check_cancel(cancel)?;
        #[cfg(feature = "insv-gpu")]
        {
            self.gpu = std::sync::Mutex::new(None);
            let renderer =
                std::panic::catch_unwind(|| render::gpu::Renderer::open(target, self.side, cancel))
                    .ok()
                    .flatten();
            check_cancel(cancel)?;
            self.gpu = std::sync::Mutex::new(renderer);
        }
        #[cfg(not(feature = "insv-gpu"))]
        let _ = target;
        Ok(self.uses_gpu())
    }

    pub fn uses_gpu(&self) -> bool {
        #[cfg(feature = "insv-gpu")]
        return self.gpu.lock().is_ok_and(|gpu| gpu.is_some());
        #[cfg(not(feature = "insv-gpu"))]
        false
    }

    pub fn stabilized(&self) -> bool {
        self.timeline.is_some()
    }

    fn frame<'a>(
        &'a self,
        frame_index: usize,
        lenses: [&'a RgbImage; 2],
        cancel: &CancellationToken,
    ) -> Result<render::Frame<'a>> {
        check_cancel(cancel)?;
        if frame_index >= self.frame_count
            || lenses
                .iter()
                .any(|image| image.dimensions() != (self.side, self.side))
        {
            return Err(InsvError::Mismatch);
        }
        Ok(render::Frame::new(self, frame_index, lenses))
    }

    /// Zero-based original video frame index, two full-range RGB images in
    /// tracks order. Output is a complete monoscopic 2:1 equirectangular frame.
    pub fn stitch(
        &self,
        frame_index: usize,
        lenses: [&RgbImage; 2],
        cancel: &CancellationToken,
    ) -> Result<RgbImage> {
        let frame = self.frame(frame_index, lenses, cancel)?;
        #[cfg(feature = "insv-gpu")]
        if let Ok(mut slot) = self.gpu.lock() {
            if let Some(gpu) = slot.as_mut() {
                // A backend failure invalidates the entire frame and this
                // batch's device. No GPU prefix is published or mixed in.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    gpu.render(&frame, cancel)
                }));
                if let Ok(Some(image)) = result {
                    check_cancel(cancel)?;
                    return Ok(image);
                }
                *slot = None;
            }
        }
        check_cancel(cancel)?;
        frame.render(cancel)
    }

    /// Independent raw overlap measurements. No synthetic depth on failure.
    pub fn stereo(
        &self,
        frame_index: usize,
        lenses: [&RgbImage; 2],
        cancel: &CancellationToken,
    ) -> Result<Vec<StereoPoint>> {
        self.frame(frame_index, lenses, cancel)?.stereo(cancel)
    }
}

/// Both vectors use the stabilized ERP camera axes (right, down, forward).
#[derive(Debug, Clone, Copy)]
pub struct StereoPoint {
    pub direction: [f64; 3],
    /// Metric coordinates relative to the midpoint of the two optical centres.
    pub point_m: [f64; 3],
}

#[cfg(test)]
pub(super) mod tests;
