use super::*;
use crate::{
    engines::ffmpeg::insv::{decode_rig_pairs, PairSink},
    pipeline::{inputs::SourceCheckpoint, material_masks, training_masks},
    video::PlannedFrame,
};
use image::{DynamicImage, GrayImage, RgbImage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    sync::{Arc, Mutex},
};

/// A short-lived, bounded scratch cache, not a reusable source of truth.
/// The digest and frame mapping live in this process only. A restart reads
/// both original tracks again instead of adopting uncommitted frames.
#[derive(Default)]
pub(in crate::pipeline::runner) struct Spool(Mutex<Option<Arc<Batch>>>);
struct Batch {
    directory: tempfile::TempDir,
    id: uuid::Uuid,
    input: PathBuf,
    side: u32,
    hashes: Mutex<BTreeMap<u64, [u8; 32]>>,
}

impl Spool {
    pub(in crate::pipeline::runner) fn begin(
        &self,
        paths: &ProjectPaths,
        input: &Path,
        side: u32,
        count: usize,
    ) -> Result<()> {
        let mut active = self.0.lock().map_err(|_| changed())?;
        *active = None;
        if (side as u64)
            .pow(2)
            .saturating_mul(6)
            .saturating_mul(count as u64)
            > 3 * 1024 * 1024 * 1024
        {
            return Ok(());
        }
        owned_path(&paths.project, &paths.work)?;
        *active = Some(Arc::new(Batch {
            directory: tempfile::Builder::new()
                .prefix(".lens-")
                .tempdir_in(&paths.work)?,
            id: paths.id,
            input: input.to_owned(),
            side,
            hashes: Mutex::default(),
        }));
        Ok(())
    }
}

impl Spool {
    /// Read the exact pair already decoded for editing. This is optional:
    /// large recordings and recovery stream the ordered originals again.
    pub(super) fn reader(
        &self,
        paths: &ProjectPaths,
        input: &Path,
        side: u32,
        selected: &[PlannedFrame],
    ) -> Result<Option<impl Fn(u64) -> Result<[RgbImage; 2]> + Send + 'static>> {
        let active = self.0.lock().map_err(|_| changed())?;
        let batch = active
            .as_ref()
            .filter(|b| b.id == paths.id && b.input == input && b.side == side)
            .cloned();
        let Some(batch) = batch else { return Ok(None) };
        let hashes = batch.hashes.lock().map_err(|_| changed())?.clone();
        if selected
            .iter()
            .any(|p| !hashes.contains_key(&p.source_frame_index))
        {
            return Ok(None);
        }
        Ok(Some(move |index| {
            batch.load(index, hashes.get(&index).ok_or_else(changed)?)
        }))
    }

    pub(in crate::pipeline::runner) fn sink(
        &self,
        paths: &ProjectPaths,
        input: &Path,
        side: u32,
    ) -> Option<PairSink> {
        let batch = self.0.lock().ok()?.as_ref()?.clone();
        if batch.id != paths.id || input != batch.input || side != batch.side {
            return None;
        }
        Some(Box::new(move |index, eyes, cancel| {
            let mut hash = Sha256::new();
            let path = batch.directory.path().join(index.to_string());
            let mut file = fs::File::create_new(&path)?;
            for eye in eyes {
                check(cancel)?;
                if eye.dimensions() != (side, side) {
                    return Err(changed());
                }
                hash.update(eye.as_raw());
                file.write_all(eye.as_raw())?;
            }
            file.flush()?;
            batch
                .hashes
                .lock()
                .map_err(|_| changed())?
                .insert(index, hash.finalize().into());
            Ok(())
        }))
    }
}

impl Batch {
    fn load(&self, index: u64, expected: &[u8; 32]) -> Result<[RgbImage; 2]> {
        let path = self.directory.path().join(index.to_string());
        owned_path(self.directory.path(), &path)?;
        let len = self.side as usize * self.side as usize * 3;
        if fs::metadata(&path)?.len() != (len * 2) as u64 {
            return Err(changed());
        }
        let mut bytes = fs::read(path)?;
        if &<[u8; 32]>::from(Sha256::digest(&bytes)) != expected {
            return Err(changed());
        }
        let second = bytes.split_off(len);
        let image = |raw| RgbImage::from_raw(self.side, self.side, raw).ok_or_else(changed);
        Ok([image(bytes)?, image(second)?])
    }
}

/// The path of every asset is computed from its approved frame, never from
/// the JSON. The manifest is committed only after decoding and PTS validation.
#[derive(Serialize, Deserialize, Debug)]
pub(super) struct Manifest {
    pub(super) version: u32,
    pub(super) recording: String,
    pub(super) pinhole: bool,
    pub(super) side: u32,
    pub(super) files: BTreeMap<String, String>,
    pub(super) frames: BTreeMap<String, u64>,
    #[serde(default)]
    pub(super) usable: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) review: BTreeMap<String, super::masks::ReviewArea>,
    // Optional stereo evidence was measured in the stabilised preview axes.
    // Freeze this rotation at decode time so scale recovery never has to
    // reopen the recording. Use fixed point for exact bridge round trips.
    #[serde(default)]
    pub(super) attitudes: BTreeMap<u64, [[i32; 3]; 3]>,
}

impl Manifest {
    /// A complete generation can also serve a fresh feature database. Never
    /// assume the order or count of camera IDs or resample the source on disk.
    pub(super) fn check_source(&self, source: &SourceCheckpoint) -> Result<()> {
        if self.recording != source.identity
            || source.working_dimensions != Some([2 * self.side, self.side])
            || self.frames.is_empty()
            || self.frames.len() != source.names.len()
            || source.panorama_records.len() != source.names.len()
        {
            return Err(changed());
        }
        let mut names = source.names.iter().collect::<BTreeSet<_>>();
        let mut indices = BTreeSet::new();
        for record in &source.panorama_records {
            let name = &record.prepared_name;
            if record.batch_id != source.id
                || !names.remove(name)
                || !indices.insert(record.source_index)
                || name.contains(['/', '\\', ':', '\n', '\r'])
                || !name.starts_with('b')
                || self.frames.get(name) != Some(&record.source_index)
            {
                return Err(changed());
            }
        }
        Ok(())
    }

    pub(super) fn open(paths: &ProjectPaths, rig: &InsvRig) -> Result<Self> {
        let path = root(paths, rig)?.join("manifest.json");
        owned_path(&paths.project, &path)?;
        let info = fs::metadata(&path)?;
        if !info.is_file() || info.len() > 128 * 1024 * 1024 {
            return Err(changed());
        }
        let bytes = fs::read(&path)?;
        if rig.manifest_sha256.as_deref() != Some(&format!("{:x}", Sha256::digest(&bytes))) {
            return Err(changed());
        }
        let manifest: Self = serde_json::from_slice(&bytes)?;
        if manifest.version != rig.version
            || manifest.pinhole != rig.pinhole
            || !(32..=8192).contains(&manifest.side)
        {
            return Err(changed());
        }
        Ok(manifest)
    }

    pub(super) fn verify(
        &self,
        root: &Path,
        relative: &str,
        cancel: &CancellationToken,
    ) -> Result<PathBuf> {
        if relative.contains(['\\', ':'])
            || relative
                .split('/')
                .any(|s| s.is_empty() || s.starts_with('.'))
        {
            return Err(changed());
        }
        let file = root.join(relative);
        owned_path(root, &file)?;
        let expected = self.files.get(relative).ok_or_else(changed)?;
        if !fs::metadata(&file)?.is_file()
            || panorama::fingerprint_cancellable(&file, cancel)? != *expected
        {
            return Err(changed());
        }
        Ok(file)
    }

    pub(super) fn verify_lenses(&self, dir: &Path, cancel: &CancellationToken) -> Result<()> {
        for name in self.frames.keys() {
            for eye in EYES {
                self.verify(dir, &format!("images/{eye}/{name}"), cancel)?;
                self.verify(dir, &format!("masks/{eye}/{name}.png"), cancel)?;
            }
        }
        check(cancel)
    }

    pub(super) fn training_side(&self) -> u32 {
        if self.pinhole {
            self.side / 2
        } else {
            self.side
        }
    }
    pub(super) fn view_count(&self) -> u8 {
        if self.pinhole {
            5
        } else {
            1
        }
    }
    pub(super) fn view(&self, index: u8) -> RigView {
        if self.pinhole {
            RigView::Pinhole(index)
        } else {
            RigView::Fisheye
        }
    }

    pub(super) fn save(
        &mut self,
        root: &Path,
        key: String,
        image: DynamicImage,
        cancel: &CancellationToken,
    ) -> Result<()> {
        check(cancel)?;
        let path = root.join(&key);
        owned_path(root, &path)?;
        fs::create_dir_all(path.parent().ok_or_else(changed)?)?;
        let mut out = std::io::BufWriter::new(fs::File::create_new(&path)?);
        if key.ends_with(".jpg") {
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 96)
                .encode_image(&image)
                .map_err(crate::reconstruction::geometry::image_error)?;
        } else {
            image
                .write_with_encoder(image::codecs::png::PngEncoder::new(&mut out))
                .map_err(crate::reconstruction::geometry::image_error)?;
        }
        out.flush()?;
        drop(out);
        self.files
            .insert(key, panorama::fingerprint_cancellable(&path, cancel)?);
        Ok(())
    }
}

pub(super) fn training_name(eye: usize, face: u8, name: &str) -> Result<String> {
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(changed)?;
    Ok(format!("erp/{}/{face}/{stem}.png", EYES[eye]))
}

struct Projector {
    with_background: bool,
    root: PathBuf,
    paths: ProjectPaths,
    original: SourceCheckpoint,
    renderer: insv::Stitcher,
    names: BTreeMap<u64, String>,
    manifest: Manifest,
}

impl Projector {
    fn frame(&mut self, index: u64, raw: [&RgbImage; 2], cancel: &CancellationToken) -> Result<()> {
        let name = self.names.remove(&index).ok_or_else(changed)?;
        let side = self.manifest.side;
        let mut foreground = None;
        let mut alpha = None;
        let mut per_sensor = None;
        if let Some(receipt) = &self.original.mask_preparation {
            let view = receipt.views.get(&name).ok_or_else(changed)?;
            per_sensor = view.lens_masks.as_deref();
            foreground = training_masks::source_foreground(&self.paths, &name, view, cancel)?;
            if view.background_alpha {
                let path =
                    crate::reconstruction::direct_input::image_path(&self.paths.frames, &name)?;
                if panorama::fingerprint_cancellable(&path, cancel)? != view.frame_sha256 {
                    return Err(changed());
                }
                let rgba = material_masks::decode_oriented(&path)?.to_rgba8();
                alpha = Some(GrayImage::from_fn(rgba.width(), rgba.height(), |x, y| {
                    image::Luma([rgba.get_pixel(x, y)[3]])
                }));
                foreground.get_or_insert_with(|| {
                    GrayImage::from_pixel(rgba.width(), rgba.height(), image::Luma([255]))
                });
            }
        }
        let frame = usize::try_from(index).map_err(|_| changed())?;
        if self.with_background && alpha.is_none() {
            alpha = Some(GrayImage::from_pixel(2 * side, side, image::Luma([255])));
        }
        let attitude = self.renderer.erp_to_rig(frame)?;
        self.manifest.attitudes.insert(
            index,
            attitude.map(|row| row.map(|v| (v * 1e8).round() as i32)),
        );
        for (eye, pixels) in raw.into_iter().enumerate() {
            let load =
                |keys: &[String; 2]| super::masks::read(&self.paths, &keys[eye], side, cancel);
            let bg = per_sensor
                .and_then(|m| m.background.as_ref())
                .map(load)
                .transpose()?;
            let fg = per_sensor
                .and_then(|m| m.foreground.as_ref())
                .map(load)
                .transpose()?;
            let alpha = bg.as_ref().or(alpha.as_ref());
            let full;
            let foreground = if let Some(mask) = fg.as_ref().or(foreground.as_ref()) {
                Some(mask)
            } else if alpha.is_some() {
                full = GrayImage::from_pixel(2 * side, side, image::Luma([255]));
                Some(&full)
            } else {
                None
            };
            let spherical = self.renderer.rig_view(
                frame,
                eye,
                pixels,
                RigView::Spherical,
                side,
                alpha,
                foreground,
                cancel,
            )?;
            let id = format!("{}/{name}", EYES[eye]);
            if self
                .original
                .mask_preparation
                .as_ref()
                .and_then(|set| set.views.get(&name))
                .is_some_and(|v| v.review.is_some())
            {
                let (area, optical) = super::masks::ReviewArea::capture(
                    &self.renderer,
                    frame,
                    eye,
                    &spherical,
                    alpha,
                    foreground,
                    cancel,
                )?;
                self.manifest.review.insert(id.clone(), area);
                self.manifest.save(
                    &self.root,
                    format!("review_optical/{id}.png"),
                    DynamicImage::ImageLuma8(optical),
                    cancel,
                )?;
            }
            let mut validity = spherical.mask;
            let image = if alpha.is_some() {
                let mut rgba = DynamicImage::ImageRgb8(spherical.rgb).into_rgba8();
                for (pixel, alpha) in rgba.pixels_mut().zip(validity.as_raw()) {
                    pixel[3] = *alpha
                }
                DynamicImage::ImageRgba8(rgba)
            } else {
                DynamicImage::ImageRgb8(spherical.rgb)
            };
            if let Some(keep) = spherical.foreground {
                for (value, keep) in validity.as_mut().iter_mut().zip(keep.as_raw()) {
                    *value = if *value > 0 && *keep != 0 { 255 } else { 0 };
                }
                if alpha.is_some() {
                    // A reshoot must distinguish an ignored pixel from an
                    // observed transparent background just like the first run.
                    self.manifest.save(
                        &self.root,
                        format!("foreground_masks/{id}.png"),
                        DynamicImage::ImageLuma8(keep),
                        cancel,
                    )?;
                }
            }
            self.manifest.usable.insert(
                id.clone(),
                validity.as_raw().iter().filter(|v| **v > 0).count() as u64,
            );
            self.manifest
                .save(&self.root, format!("images/{id}"), image, cancel)?;
            self.manifest.save(
                &self.root,
                format!("masks/{id}.png"),
                DynamicImage::ImageLuma8(validity),
                cancel,
            )?;
            for face in 0..self.manifest.view_count() {
                let rendered = self.renderer.rig_view(
                    frame,
                    eye,
                    pixels,
                    self.manifest.view(face),
                    self.manifest.training_side(),
                    alpha,
                    foreground,
                    cancel,
                )?;
                let dest = training_name(eye, face, &name)?;
                // Optical cut-off is not a background target. It must be
                // ignored by both Brush and MoGe, even with no user mask.
                let (training, keep) = if alpha.is_some() {
                    let mut rgba = DynamicImage::ImageRgb8(rendered.rgb).into_rgba8();
                    for (p, a) in rgba.pixels_mut().zip(rendered.mask.as_raw()) {
                        p[3] = *a
                    }
                    (
                        DynamicImage::ImageRgba8(rgba),
                        rendered.foreground.ok_or_else(changed)?,
                    )
                } else {
                    (
                        DynamicImage::ImageRgb8(rendered.rgb),
                        rendered.foreground.unwrap_or(rendered.mask),
                    )
                };
                self.manifest
                    .save(&self.root, format!("train/{dest}"), training, cancel)?;
                self.manifest.save(
                    &self.root,
                    format!("valid/{dest}"),
                    DynamicImage::ImageLuma8(keep),
                    cancel,
                )?;
            }
        }
        self.manifest.frames.insert(name, index);
        Ok(())
    }
}

fn projector(
    paths: ProjectPaths,
    c: &InputCheckpoint,
    cancel: &CancellationToken,
) -> Result<Projector> {
    let rig = c.insv_rig.as_ref().ok_or_else(changed)?;
    let source = c.single_requested_source().ok_or_else(changed)?;
    let GenerationInputs::Materials { items } = &c.request else {
        return Err(changed());
    };
    let video = source.video.as_ref().ok_or_else(changed)?;
    let [item] = items.as_slice() else {
        return Err(changed());
    };
    let ai = item.masks.as_deref().filter(|m| m.uses_ai());
    if let Some(masks) = ai {
        let views = &source
            .mask_preparation
            .as_deref()
            .ok_or_else(changed)?
            .views;
        let is_ai = |role: &Option<material_masks::MaskSource>| {
            role.as_ref()
                .is_some_and(|source| source.recipe().is_some())
        };
        for name in &source.names {
            let lens = views
                .get(name)
                .and_then(|v| v.lens_masks.as_deref())
                .ok_or_else(changed)?;
            if lens.background.is_some() != is_ai(&masks.background)
                || lens.foreground.is_some() != is_ai(&masks.foreground)
            {
                return Err(changed());
            }
        }
    }
    let [width, side] = source.working_dimensions.ok_or_else(changed)?;
    if !(32..=8192).contains(&side)
        || width != side * 2
        || source.names.len() != source.panorama_records.len()
    {
        return Err(changed());
    }
    let clip = insv_source::recording(item.source.path())?;
    if baseline(&clip).is_none_or(|actual| {
        actual
            .into_iter()
            .zip(rig.rear_center_m)
            .any(|(a, b)| (a - b).abs() > 1e-9)
    }) {
        return Err(changed());
    }
    let renderer =
        clip.prepare_cancellable(video.total_frames as usize, video.fps, side, cancel)?;
    let mut names = BTreeMap::new();
    let mut allowed = source.names.iter().collect::<BTreeSet<_>>();
    for r in &source.panorama_records {
        let name = &r.prepared_name;
        if !allowed.remove(name)
            || r.batch_id != source.id
            || name.contains(['/', '\\', ':', '\n', '\r'])
            || !name.starts_with('b')
            || names.insert(r.source_index, name.clone()).is_some()
        {
            return Err(changed());
        }
    }
    let root = root(&paths, rig)?;
    fs::create_dir_all(root.parent().ok_or_else(changed)?)?;
    fs::create_dir(&root)?;
    let with_background = item.masks.as_ref().is_some_and(|m| m.background.is_some());
    Ok(Projector {
        root,
        paths,
        with_background,
        original: source.clone(),
        names,
        renderer,
        manifest: Manifest {
            version: rig.version,
            recording: source.identity.clone(),
            pinhole: rig.pinhole,
            side,
            files: Default::default(),
            frames: Default::default(),
            attitudes: Default::default(),
            usable: Default::default(),
            review: Default::default(),
        },
    })
}

impl PipelineRunner {
    pub(in crate::pipeline::runner) async fn render_rig(
        &self,
        paths: &ProjectPaths,
        c: &mut InputCheckpoint,
    ) -> Result<()> {
        self.authorize_external_inputs(&c.request)?;
        let GenerationInputs::Materials { items } = &c.request else {
            return Err(changed());
        };
        let source = c.single_requested_source().ok_or_else(changed)?;
        let video = source.video.clone().ok_or_else(changed)?;
        let item = items.first().ok_or_else(changed)?;
        if let Some(rig) = c.insv_rig.as_ref().filter(|r| r.manifest_sha256.is_some()) {
            let frozen = Manifest::open(paths, rig)?;
            if frozen.frames.len() == source.names.len() {
                frozen.check_source(source)?;
                let cancel = self.process_manager.child_token();
                let dir = root(paths, rig)?;
                crate::presets::spawn_pipeline_blocking(move || {
                    frozen.verify_lenses(&dir, &cancel)
                })
                .await
                .map_err(|e| SplatError::Process(e.to_string()))??;
                return Ok(());
            }
        }
        if item.source.identity()? != source.identity {
            return Err(changed());
        }
        let input = item.source.path().to_owned();
        let identity = source.identity.clone();
        let expected = source.names.len();
        let times = source
            .panorama_records
            .iter()
            .map(|r| (r.source_index, r.timestamp_seconds))
            .collect::<BTreeMap<_, _>>();
        let rig = c.insv_rig.as_mut().ok_or_else(changed)?;
        let previous = rig.manifest_sha256.as_ref().map(|_| rig.clone());
        rig.generation = uuid::Uuid::new_v4();
        rig.manifest_sha256 = None;
        let batch = self.rig_spool.0.lock().map_err(|_| changed())?.take();
        let cancel = self.process_manager.child_token();
        let target = paths.clone();
        let saved = c.clone();
        let progress = Arc::new(self.application_activity(
            super::super::PipelineStage::ExtractingFeatures,
            "正在提取画面信息",
            Some(expected as u64),
        ));
        let counter = progress.clone();
        let task = crate::presets::spawn_pipeline_blocking(move || {
            let mut projector = projector(target, &saved, &cancel)?;
            if let Some(previous) = previous {
                projector.reuse(&previous, &cancel)?;
            }
            counter.update(projector.manifest.frames.len() as u64, expected as u64);
            if let Some(batch) = batch.filter(|b| {
                b.id == projector.paths.id
                    && b.side == projector.manifest.side
                    && projector.original.originals.first() == Some(&b.input)
            }) {
                let hashes = batch.hashes.lock().map_err(|_| changed())?;
                for (&index, hash) in hashes.iter() {
                    check(&cancel)?;
                    if projector.names.contains_key(&index) {
                        let [a, b] = batch.load(index, hash)?;
                        projector.frame(index, [&a, &b], &cancel)?;
                        counter.update(projector.manifest.frames.len() as u64, expected as u64);
                    }
                }
            }
            Ok::<_, SplatError>(projector)
        })
        .await
        .map_err(|e| SplatError::Process(e.to_string()))??;
        let side = task.manifest.side;
        let pending = task
            .names
            .keys()
            .map(|&index| PlannedFrame {
                source_frame_index: index,
                timestamp_seconds: times[&index],
            })
            .collect::<Vec<_>>();
        let shared = Arc::new(Mutex::new(task));
        if !pending.is_empty() {
            let writer = shared.clone();
            let counter = progress.clone();
            Box::pin(decode_rig_pairs(
                &self.engines.ffmpeg,
                &input,
                &pending,
                &video,
                side,
                &self.process_manager,
                move |idx, pair, token| {
                    let mut projector = writer.lock().map_err(|_| changed())?;
                    projector.frame(idx, pair, token)?;
                    counter.update(projector.manifest.frames.len() as u64, expected as u64);
                    Ok(())
                },
            ))
            .await?;
        }
        let task = Arc::try_unwrap(shared)
            .map_err(|_| changed())?
            .into_inner()
            .map_err(|_| changed())?;
        if task.manifest.frames.len() != expected
            || !task.names.is_empty()
            || item.source.identity()? != identity
        {
            return Err(changed());
        }
        let manifest = task.root.join("manifest.json");
        task.manifest.check_source(&task.original)?;
        crate::project::manager::atomic_write_json(&manifest, &task.manifest).await?;
        c.insv_rig.as_mut().ok_or_else(changed)?.manifest_sha256 = Some(
            panorama::fingerprint_cancellable(&manifest, &self.process_manager.child_token())?,
        );
        progress.finish();
        Ok(())
    }
}

fn compare_existing(old: &Manifest, new: &Manifest) -> Result<()> {
    if old.version != new.version
        || old.recording != new.recording
        || old.side != new.side
        || old.pinhole != new.pinhole
        || old
            .frames
            .iter()
            .any(|(name, idx)| new.frames.get(name) != Some(idx))
        || old
            .attitudes
            .iter()
            .any(|(index, attitude)| new.attitudes.get(index) != Some(attitude))
        || old
            .usable
            .iter()
            .any(|(id, count)| new.usable.get(id) != Some(count))
        || old
            .review
            .iter()
            .any(|(id, area)| new.review.get(id) != Some(area))
        || old
            .files
            .iter()
            .any(|(name, hash)| new.files.get(name) != Some(hash))
    {
        return Err(changed());
    }
    Ok(())
}

pub(in crate::pipeline::runner) fn verify_bridge(
    paths: &ProjectPaths,
    before: &InputCheckpoint,
    after: &InputCheckpoint,
    cancel: &CancellationToken,
) -> Result<()> {
    let old = before.insv_rig.as_ref().ok_or_else(changed)?;
    let new = after.insv_rig.as_ref().ok_or_else(changed)?;
    if old.generation == new.generation {
        return Err(changed());
    }
    let previous = Manifest::open(paths, old)?;
    let next = Manifest::open(paths, new)?;
    compare_existing(&previous, &next)?;
    let dir = root(paths, new)?;
    let source = after.single_requested_source().ok_or_else(changed)?;
    previous.check_source(before.single_requested_source().ok_or_else(changed)?)?;
    next.check_source(source)?;
    for frame in &source.panorama_records {
        let parent = &frame.prepared_name;
        if previous.frames.contains_key(parent) {
            continue;
        }
        for (eye, label) in EYES.iter().enumerate() {
            next.verify(&dir, &format!("images/{label}/{parent}"), cancel)?;
            next.verify(&dir, &format!("masks/{label}/{parent}.png"), cancel)?;
            for face in 0..next.view_count() {
                let name = training_name(eye, face, parent)?;
                next.verify(&dir, &format!("train/{name}"), cancel)?;
                next.verify(&dir, &format!("valid/{name}"), cancel)?;
            }
        }
    }
    Ok(())
}

impl Projector {
    fn reuse(&mut self, rig: &InsvRig, cancel: &CancellationToken) -> Result<()> {
        let previous = Manifest::open(&self.paths, rig)?;
        if previous.recording != self.original.identity
            || previous.side != self.manifest.side
            || previous.pinhole != self.manifest.pinhole
        {
            return Err(changed());
        }
        let dir = root(&self.paths, rig)?;
        for (name, index) in &previous.frames {
            if self.names.remove(index).as_ref() != Some(name) {
                return Err(changed());
            }
        }
        for key in previous.files.keys() {
            check(cancel)?;
            let origin = previous.verify(&dir, key, cancel)?;
            let to = self.root.join(key);
            owned_path(&self.root, &to)?;
            fs::create_dir_all(to.parent().ok_or_else(changed)?)?;
            // These generations are immutable. Only their derived files are
            // shared, never the mutable database or editable user input.
            if fs::hard_link(&origin, &to).is_err() {
                let mut out = fs::File::create_new(&to)?;
                std::io::copy(&mut fs::File::open(origin)?, &mut out)?;
            }
        }
        self.manifest = previous;
        Ok(())
    }
}
