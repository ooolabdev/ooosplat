//! Local masks use the same orientation and source-frame numbering as prepared
//! images. Only the recipe is public; worker, weights and scratch paths never are.
use super::geometry_supervision;
use crate::error::{Result, SplatError};
use image::{DynamicImage, GenericImageView, GrayImage};
use ooo_splat_inference::{
    self as inference,
    mask::{MaskPrompt, MaskReceipt, MaskRequest},
    Asset, Device,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

pub(crate) mod device;
mod preview_cache;
mod sequence;
mod store;
#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ViewTarget {
    frame: u64,
    #[serde(default, skip_serializing_if = "off")]
    inverted: bool,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    panorama: bool,
    #[serde(default)]
    shadows: bool,
    #[serde(default)]
    automatic: bool,
    #[serde(default)]
    positive: Vec<[u16; 2]>,
    #[serde(default)]
    negative: Vec<[u16; 2]>,
    #[serde(default)]
    bounds: Option<[u16; 4]>,
}

fn off(value: &bool) -> bool {
    !value
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Recipe {
    version: u32,
    #[serde(default, skip_serializing_if = "off")]
    inverted: bool,
    #[serde(default, skip_serializing_if = "off")]
    automatic: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    overrides: Vec<ViewTarget>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    panorama: bool,
    #[serde(default)]
    shadows: bool,
    #[serde(default)]
    positive: Vec<[u16; 2]>,
    #[serde(default)]
    negative: Vec<[u16; 2]>,
    #[serde(default)]
    bounds: Option<[u16; 4]>,
    #[serde(default)]
    strokes: Vec<Stroke>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Stroke {
    frame: u64,
    keep: bool,
    radius: u16,
    points: Vec<[u16; 2]>,
}
pub(crate) const INVALID: &str = "请检查抠图的目标和修正范围。";
const PLAN_CHANGED: &str = "采样已变化，请重新选择要修正的画面。";
pub(crate) const MISSING: &str = "请先在组件管理中安装或修复抠图模型。";
pub(crate) const FAILED: &str = "无法生成遮罩，请检查抠图模型后重试。";
pub(crate) const EMPTY: &str = "未找到目标，请重新点选或框选。";
fn invalid() -> SplatError {
    SplatError::Process(INVALID.into())
}
fn failed() -> SplatError {
    SplatError::Process(FAILED.into())
}
fn missing() -> SplatError {
    SplatError::Process(MISSING.into())
}

impl Recipe {
    pub(crate) fn needs_detector(&self) -> bool {
        self.target.is_some() || self.overrides.iter().any(|v| v.target.is_some())
    }
    pub(super) fn revisions(&self) -> Vec<&'static crate::mask_models::Model> {
        crate::mask_models::revisions(self.needs_detector())
    }
    pub(super) fn check_plan(&self, plan: Option<&crate::video::FramePlan>) -> Result<()> {
        if let Some(plan) = plan {
            for frame in self.edited_frames() {
                if plan
                    .selected_frames
                    .binary_search_by_key(&frame, |f| f.source_frame_index)
                    .is_err()
                {
                    return Err(SplatError::Process(PLAN_CHANGED.into()));
                }
            }
        }
        Ok(())
    }

    fn edited_frames(&self) -> impl Iterator<Item = u64> + '_ {
        self.strokes
            .iter()
            .map(|s| s.frame)
            .chain(self.overrides.iter().map(|v| v.frame))
    }

    // A view override is a replacement, never a merge with the group prompt.
    // In particular a single box can replace a text prompt without DINO.
    fn view_target(&self, view: &ViewTarget) -> Self {
        Self {
            version: self.version,
            inverted: view.inverted,
            target: view.target.clone(),
            automatic: view.automatic,
            panorama: view.panorama,
            shadows: view.shadows,
            positive: view.positive.clone(),
            negative: view.negative.clone(),
            bounds: view.bounds,
            strokes: vec![],
            overrides: vec![],
        }
    }

    pub(crate) fn for_frame(&self, frame: u64) -> Self {
        let mut recipe = match self.overrides.binary_search_by_key(&frame, |v| v.frame) {
            Ok(i) => self.view_target(&self.overrides[i]),
            Err(_) => Self {
                version: self.version,
                inverted: self.inverted,
                automatic: self.automatic,
                target: self.target.clone(),
                panorama: self.panorama,
                shadows: self.shadows,
                positive: self.positive.clone(),
                negative: self.negative.clone(),
                bounds: self.bounds,
                overrides: vec![],
                strokes: vec![],
            },
        };
        recipe
            .strokes
            .extend(self.strokes.iter().filter(|s| s.frame == frame).cloned());
        recipe
    }

    fn validate_prompt(&self) -> Result<()> {
        let points = self.positive.len() + self.negative.len();
        let valid_target = match &self.target {
            _ if self.automatic => self.target.is_none() && points == 0 && self.bounds.is_none(),
            Some(text) => {
                points == 0
                    && self.bounds.is_none()
                    && !text.is_empty()
                    && text.len() <= 128
                    && text.trim() == text
                    && !text.chars().any(char::is_control)
            }
            None => !self.positive.is_empty() || self.bounds.is_some(),
        };
        if self.version != 1
            || ((self.shadows || self.panorama) && self.target.as_deref() != Some("person"))
            || !valid_target
            || points > 64
            || self
                .positive
                .iter()
                .chain(&self.negative)
                .flatten()
                .any(|&p| p > 10000)
            || self
                .bounds
                .is_some_and(|[x, y, r, b]| x >= r || y >= b || r > 10000 || b > 10000)
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub(in crate::pipeline) fn removes_selection(&self, foreground: bool) -> bool {
        foreground != self.inverted
    }

    // Missing a named object (including "sky") leaves the frame intact only
    // when excluding it. A keep prompt must always identify a subject.
    fn accepts_empty(&self, foreground: bool) -> bool {
        self.target.is_some() && !self.automatic && self.removes_selection(foreground)
    }

    fn check_selection(&self, mask: &GrayImage, foreground: bool) -> Result<()> {
        if mask.width() == 0 || mask.height() == 0 {
            return Err(invalid());
        }
        if !self.accepts_empty(foreground) && !mask.as_raw().iter().any(|&v| v != 0) {
            return Err(SplatError::Process(EMPTY.into()));
        }
        Ok(())
    }

    pub(crate) fn validate(&self) -> Result<()> {
        self.validate_prompt()?;
        if self.overrides.len() > 1024
            || self.overrides.windows(2).any(|p| p[0].frame >= p[1].frame)
            || self.strokes.len() > 1024
            || self.strokes.iter().map(|s| s.points.len()).sum::<usize>() > 32768
            || self.strokes.iter().any(|s| {
                !(1..=1000).contains(&s.radius)
                    || s.points.is_empty()
                    || s.points.iter().flatten().any(|&p| p > 10000)
            })
        {
            return Err(invalid());
        }
        for view in &self.overrides {
            self.view_target(view).validate_prompt()?;
        }
        Ok(())
    }

    pub(crate) fn check_frames(&self, count: u64) -> Result<()> {
        self.validate()?;
        if self.edited_frames().any(|frame| frame >= count) {
            return Err(invalid());
        }
        Ok(())
    }

    fn prompt(&self) -> MaskPrompt {
        fn fraction(v: u16) -> f32 {
            f32::from(v) / 10000.0
        }
        match &self.target {
            _ if self.automatic => MaskPrompt::Subject,
            Some(text) if text == "person" && (self.shadows || self.panorama) => {
                MaskPrompt::People {
                    panorama: self.panorama,
                    shadows: self.shadows,
                }
            }
            Some(text) => MaskPrompt::Text { text: text.clone() },
            None => MaskPrompt::Manual {
                positive: self.positive.iter().map(|p| p.map(fraction)).collect(),
                negative: self.negative.iter().map(|p| p.map(fraction)).collect(),
                bounds: self.bounds.map(|b| b.map(fraction)),
            },
        }
    }
}

fn check(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(SplatError::Cancelled)
    } else {
        Ok(())
    }
}

// Convert a selected subject to training validity once. Brush edits are
// expressed in final keep/discard semantics for either role.
fn finish(
    mut mask: GrayImage,
    recipe: &Recipe,
    frame: u64,
    foreground: bool,
    cancel: &CancellationToken,
) -> Result<GrayImage> {
    check(cancel)?;
    recipe.check_selection(&mask, foreground)?;
    if recipe.removes_selection(foreground) {
        image::imageops::invert(&mut mask);
    }
    let (w, h) = mask.dimensions();
    for stroke in recipe.strokes.iter().filter(|s| s.frame == frame) {
        let radius = (w.min(h) as f64 * f64::from(stroke.radius) / 10000.).max(0.5);
        let mut last = None;
        for &[u, v] in &stroke.points {
            check(cancel)?;
            let x = f64::from(u) * f64::from(w - 1) / 10000.;
            let y = f64::from(v) * f64::from(h - 1) / 10000.;
            let (x0, y0) = last.unwrap_or((x, y));
            let count = ((x - x0).hypot(y - y0) / radius.max(1.) * 2.)
                .ceil()
                .max(1.) as u32;
            for i in 1..=count {
                let cx = (x0 + (x - x0) * f64::from(i) / f64::from(count)).round() as i64;
                let cy = (y0 + (y - y0) * f64::from(i) / f64::from(count)).round() as i64;
                if i % 128 == 0 {
                    check(cancel)?;
                }
                for row in (cy - radius as i64).max(0)..=(cy + radius as i64).min(i64::from(h) - 1)
                {
                    let dx = (radius * radius - ((row - cy) as f64).powi(2)).sqrt() as i64;
                    let start = row as usize * w as usize;
                    mask.as_mut()[start + (cx - dx).max(0) as usize
                        ..=start + (cx + dx).min(i64::from(w) - 1) as usize]
                        .fill(if stroke.keep { 255 } else { 0 });
                }
            }
            last = Some((x, y));
        }
    }
    check(cancel)?;
    Ok(mask)
}

#[derive(Debug, PartialEq, Eq)]
enum Run {
    Complete,
    Empty,
    RetryCpu,
}

impl Run {
    fn from_exit(code: Option<i32>, gpu: bool) -> Result<Self> {
        match code {
            Some(0) => Ok(Self::Complete),
            Some(inference::mask::EMPTY_MASK_EXIT) => Ok(Self::Empty),
            Some(inference::GPU_INCOMPATIBLE_EXIT) if gpu => Ok(Self::RetryCpu),
            _ => Err(failed()),
        }
    }
}

fn run(worker: &Path, request: &Path, cancel: &CancellationToken, gpu: bool) -> Result<Run> {
    check(cancel)?;
    let mut cmd = Command::new(worker);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .arg("--mask-request")
        .arg(request)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                check(cancel)?;
                return Run::from_exit(status.code(), gpu);
            }
            Ok(None) if !cancel.is_cancelled() && start.elapsed() < Duration::from_secs(180) => {
                std::thread::sleep(Duration::from_millis(40));
            }
            Ok(None) => {
                let _ = child.kill();
                child.wait()?;
                check(cancel)?;
                if gpu {
                    return Ok(Run::RetryCpu);
                }
                return Err(failed());
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                check(cancel)?;
                return Err(e.into());
            }
        }
    }
}

fn safe_file(path: &Path, limit: u64) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() || meta.len() == 0 || meta.len() > limit {
        return Err(failed());
    }
    Ok(())
}

/// A batch is scoped to one material, never shared with a different clip or
/// training task. A GPU failure sticks for the rest of this batch.
#[derive(Default)]
pub(super) struct Batch {
    gpu: Option<device::Target>,
    store: Option<store::Store>,
    tracker: Option<sequence::Tracker>,
    panorama: bool,
    cache: preview_cache::Mode,
}

impl Batch {
    pub(super) async fn standalone(
        engines: &crate::engines::EnginePaths,
        gpu: Option<&crate::engines::gpu_selection::GpuSelection>,
    ) -> Self {
        let Some(gpu) = gpu else {
            return Self::default();
        };
        let plan = crate::engines::gpu_selection::mask_plan(engines, gpu).await;
        Self {
            gpu: device::target(engines, plan).await,
            ..Self::default()
        }
    }

    /// Only the desktop preview and its explicit batch opt in. A project
    /// batch can consume these selections but never populate this cache.
    pub(in crate::pipeline) fn enable_preview_cache(&mut self) {
        if self.store.is_none() {
            self.cache = preview_cache::Mode::Preview;
        }
    }

    pub(super) async fn new(
        paths: &crate::project::ProjectPaths,
        item: &super::inputs::MaterialInput,
        engines: &crate::engines::EnginePaths,
        plan: Option<crate::engines::gpu_selection::ResolvedHardwarePlan>,
        fps: Option<f64>,
    ) -> Result<Self> {
        if !item.masks.as_deref().is_some_and(|m| m.uses_ai()) {
            return Ok(Self::default());
        }
        let source =
            serde_json::to_string(&(&item.id, &item.identity, item.frame_removal_fps, fps))?;
        Ok(Self {
            gpu: device::target(engines, plan).await,
            store: Some(store::Store::new(paths, source)),
            tracker: fps.and_then(sequence::Tracker::new),
            cache: preview_cache::Mode::ReadOnly,
            panorama: item.projection == crate::video::panorama::VideoProjection::Equirectangular
                || matches!(&item.source, super::inputs::InputSource::Video { path } if crate::video::insv::is_insv(path)),
        })
    }

    pub(super) fn generate(
        &mut self,
        brush: &Path,
        image: &DynamicImage,
        recipe: &Recipe,
        frame: u64,
        foreground: bool,
        cancel: &CancellationToken,
    ) -> Result<GrayImage> {
        check(cancel)?;
        let mut local = recipe.for_frame(frame);
        if self.panorama && local.target.as_deref() == Some("person") {
            local.panorama = true;
        }
        let track = foreground
            && local.removes_selection(foreground)
            && local.strokes.is_empty()
            && local.target.as_deref() == Some("person")
            && !recipe.overrides.iter().any(|v| v.frame == frame);
        if foreground && !track {
            if let Some(tracker) = &mut self.tracker {
                tracker.reset();
            }
        }
        let entry = self
            .store
            .as_ref()
            .map(|store| {
                let context = self
                    .tracker
                    .as_ref()
                    .filter(|_| track)
                    .and_then(|t| t.context(frame));
                store
                    .key(image, &local, frame, foreground, context, cancel)
                    .map(|key| (store, key))
            })
            .transpose()?;
        if let Some((store, key)) = &entry {
            if let Some((mask, tracked)) = store.read(key, image.dimensions())? {
                if let Some(tracker) = self.tracker.as_mut().filter(|_| track) {
                    if tracked {
                        tracker.reset();
                    } else {
                        tracker.remember(frame, image, &mask);
                    }
                }
                return finish(mask, &local, frame, foreground, cancel);
            }
        }
        let mut mask = infer(
            brush,
            image,
            &local,
            foreground,
            &mut self.gpu,
            self.cache,
            cancel,
        )?;
        let mut tracked = false;
        if let Some(tracker) = self.tracker.as_mut().filter(|_| track) {
            tracked =
                tracker.supplement(frame, image, &mut mask, local.panorama, cancel, |prompt| {
                    infer(
                        brush,
                        image,
                        prompt,
                        foreground,
                        &mut self.gpu,
                        preview_cache::Mode::Off,
                        cancel,
                    )
                })?;
        }
        if let Some((store, key)) = entry {
            store.save(key, &mask, tracked, cancel)?;
        }
        finish(mask, &local, frame, foreground, cancel)
    }
}

fn infer(
    brush: &Path,
    image: &DynamicImage,
    recipe: &Recipe,
    foreground: bool,
    gpu: &mut Option<device::Target>,
    cache: preview_cache::Mode,
    cancel: &CancellationToken,
) -> Result<GrayImage> {
    check(cancel)?;
    recipe.validate_prompt()?;
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        return crate::testing::mask_selection(image.width(), image.height());
    }
    let resource_manifest = geometry_supervision::local_manifest(brush).ok_or_else(missing)?;
    let resource_sha256 = inference::sha256(&resource_manifest).map_err(|_| missing())?;
    let pack =
        geometry_supervision::read_resource_manifest(&resource_manifest).map_err(|_| missing())?;
    let cache = if pack.bundled {
        cache
    } else {
        preview_cache::Mode::Off
    };
    let root = resource_manifest.parent().ok_or_else(missing)?;
    let _lease = crate::mask_models::acquire().map_err(|_| missing())?;
    let models = crate::mask_models::assets(recipe.target.is_some()).map_err(|_| missing())?;
    let resources = preview_cache::Resources {
        manifest: &resource_manifest,
        sha256: &resource_sha256,
        models: &models,
    };
    let prompt = recipe.prompt();
    loop {
        check(cancel)?;
        let worker = pack
            .verify_asset(root, &pack.worker)
            .map_err(|_| missing())?;
        for lib in std::iter::once(&pack.runtime).chain(&pack.runtime_libraries) {
            check(cancel)?;
            pack.verify_asset(root, lib).map_err(|_| missing())?;
        }
        let key = cache.key(image, &prompt, &resources, gpu.as_ref(), cancel)?;
        if let Some(mask) = key.as_ref().and_then(|key| key.read(&resources)) {
            check(cancel)?;
            // The worker verifies the WebGPU plugin even on CPU fallback.
            // Enforce that lock here when no worker will be launched.
            if let Some(provider) = &pack.webgpu {
                pack.verify_asset(root, &provider.plugin)
                    .map_err(|_| missing())?;
                check(cancel)?;
            }
            recipe.check_selection(&mask, foreground)?;
            return Ok(mask);
        }
        check(cancel)?;
        let scratch = tempfile::Builder::new().prefix("ooo-mask-").tempdir()?;
        let path = scratch.path().join("image.png");
        image.to_rgb8().save(&path).map_err(|_| failed())?;
        let output_root = scratch.path().join("out");
        fs::create_dir(&output_root)?;
        let request = MaskRequest {
            version: 1,
            job_id: uuid::Uuid::new_v4().to_string(),
            resource_manifest: resource_manifest.clone(),
            resource_sha256: resource_sha256.clone(),
            device: gpu.as_ref().map_or(Device::Cpu, |t| t.device),
            expected_adapter: gpu.as_ref().map(|t| t.expected_adapter.clone()),
            webgpu_binding: gpu.as_ref().map(|t| t.binding.clone()),
            models: models.clone(),
            image: Asset {
                sha256: inference::sha256(&path).map_err(|_| failed())?,
                path,
            },
            output_root,
            prompt: prompt.clone(),
        };
        let json = scratch.path().join("request.json");
        fs::write(&json, serde_json::to_vec(&request).map_err(|_| invalid())?)?;
        let mask = match run(&worker, &json, cancel, gpu.is_some())? {
            Run::RetryCpu => {
                // The retry gets a CPU key and a fresh job and scratch tree.
                // A late GPU output cannot be accepted under either key.
                *gpu = None;
                continue;
            }
            Run::Empty if recipe.accepts_empty(foreground) => {
                GrayImage::new(image.width(), image.height())
            }
            Run::Empty => return Err(SplatError::Process(EMPTY.into())),
            Run::Complete => read_selection(&request, image.dimensions())?,
        };
        check(cancel)?;
        recipe.check_selection(&mask, foreground)?;
        if let Some(key) = key.filter(|_| cache == preview_cache::Mode::Preview) {
            key.save(&resources, &mask, cancel)?;
        }
        return Ok(mask);
    }
}

fn read_selection(request: &MaskRequest, dimensions: (u32, u32)) -> Result<GrayImage> {
    let receipt = request.output_root.join("receipt.json");
    let output = request.output_root.join("mask.png");
    safe_file(&receipt, 65536)?;
    safe_file(
        &output,
        u64::from(dimensions.0) * u64::from(dimensions.1) * 2 + 65536,
    )?;
    let receipt: MaskReceipt = serde_json::from_slice(&fs::read(receipt)?).map_err(|_| failed())?;
    if receipt.version != 1
        || receipt.job_id != request.job_id
        || receipt.device != request.device
        || (receipt.mask.width, receipt.mask.height) != dimensions
        || inference::sha256(&output).map_err(|_| failed())? != receipt.mask.sha256
        || image::image_dimensions(&output).map_err(|_| failed())? != dimensions
    {
        return Err(failed());
    }
    let DynamicImage::ImageLuma8(mask) = image::open(&output).map_err(|_| failed())? else {
        return Err(failed());
    };
    if mask.dimensions() != dimensions {
        return Err(failed());
    }
    Ok(mask)
}

pub async fn model_status() -> Result<serde_json::Value> {
    let items = crate::mask_models::mask_model_status()
        .await
        .map_err(|_| missing())?;
    Ok(serde_json::to_value(items)?)
}

impl Recipe {
    pub fn people_options(mut self, panorama: bool, shadows: bool, insv: bool) -> Result<Self> {
        if panorama || shadows || (insv && self.target.as_deref() == Some("person")) {
            if self.target.as_deref() != Some("person") {
                return Err(invalid());
            }
            self.panorama = panorama || insv;
            self.shadows = shadows;
        }
        Ok(self)
    }

    pub fn from_cli(
        mut target: Option<String>,
        file: Option<&Path>,
        foreground: bool,
    ) -> Result<Self> {
        let recipe = if let Some(path) = file {
            safe_file(path, 2 * 1024 * 1024)?;
            serde_json::from_slice(&fs::read(path)?)?
        } else {
            if foreground && target.is_none() {
                target = Some("person".into());
            }
            Self {
                version: 1,
                inverted: false,
                automatic: target.is_none(),
                overrides: vec![],
                positive: vec![],
                target,
                panorama: false,
                shadows: false,
                negative: vec![],
                bounds: None,
                strokes: vec![],
            }
        };
        recipe.validate()?;
        Ok(recipe)
    }
}

/// Local single-view command. No task, catalog, model download or overwrites.
/// The receipt is published last; incomplete outputs are never accepted.
pub async fn export_view(
    engines: &crate::engines::EnginePaths,
    input: &Path,
    output: &Path,
    frame: u64,
    recipe: Recipe,
    foreground: bool,
) -> Result<serde_json::Value> {
    export_view_on_device(engines, input, output, frame, recipe, foreground, None).await
}

pub async fn export_view_on_device(
    engines: &crate::engines::EnginePaths,
    input: &Path,
    output: &Path,
    frame: u64,
    recipe: Recipe,
    foreground: bool,
    gpu: Option<&str>,
) -> Result<serde_json::Value> {
    export_view_controlled(
        engines,
        input,
        output,
        frame,
        recipe,
        foreground,
        gpu,
        crate::process::ProcessManager::new(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn export_view_controlled(
    engines: &crate::engines::EnginePaths,
    input: &Path,
    output: &Path,
    frame: u64,
    recipe: Recipe,
    foreground: bool,
    gpu: Option<&str>,
    process: crate::process::ProcessManager,
) -> Result<serde_json::Value> {
    use super::inputs::InputSource;
    recipe.validate()?;
    let prompt = recipe.for_frame(frame);
    crate::mask_models::verify_installed(prompt.needs_detector())
        .await
        .map_err(|_| missing())?;
    let path = input.canonicalize()?;
    super::input_admission::ensure_new_paths_supported(std::slice::from_ref(&path))?;
    let source = InputSource::from_supported_path(path);
    let identity = source.identity()?;
    if output.try_exists()? {
        return Err(SplatError::InvalidPath(output.to_owned()));
    }
    let output = std::path::absolute(output)?;
    let parent = output.parent().ok_or_else(invalid)?;
    if let InputSource::ImageFolder { path } = &source {
        if parent.canonicalize()?.starts_with(path) {
            return Err(SplatError::InvalidPath(output));
        }
    }
    let stage = tempfile::Builder::new()
        .prefix(".ooo-mask-")
        .tempdir_in(parent)?;
    let (path, count) =
        super::mask_preview::decode_view(engines, &source, frame, stage.path(), &process).await?;
    recipe.check_frames(count)?;
    let choice = if let Some(id) = gpu {
        let inventory = crate::engines::gpu_selection::inventory(engines, false).await?;
        let selected = inventory
            .devices
            .iter()
            .find(|d| d.local_device_id == id)
            .ok_or_else(|| SplatError::Process("GPU_SELECTION_UNAVAILABLE".into()))?;
        Some(selected.selection())
    } else {
        None
    };
    let mut batch = Batch::standalone(engines, choice.as_ref()).await;
    let brush = engines.brush.clone();
    crate::presets::spawn_pipeline_blocking(move || {
        let image = crate::video::image_projection::decode_mask_aligned_image(&path)?;
        let cancel = process.child_token();
        let mask = batch.generate(&brush, &image, &recipe, frame, foreground, &cancel)?;
        if mask.as_raw().iter().all(|&v| v == 0) {
            return Err(SplatError::Process(
                super::material_masks::INSUFFICIENT_ERROR.into(),
            ));
        }
        let original = stage.path().join("original.png");
        let preview = stage.path().join("preview.png");
        let mut rgba = image.to_rgba8();
        rgba.save(&original).map_err(|_| failed())?;
        for (p, v) in rgba.pixels_mut().zip(mask.pixels()) {
            p[3] = p[3].min(v[0]);
        }
        let file = stage.path().join("mask.png");
        mask.save(&file).map_err(|_| failed())?;
        if !rgba.pixels().any(|p| p[3] != 0) {
            return Err(SplatError::Process(
                super::material_masks::INSUFFICIENT_ERROR.into(),
            ));
        }
        rgba.save(&preview).map_err(|_| failed())?;
        let result = serde_json::json!({
            "version":1,"identity":identity,"frame":frame,"foreground":foreground,
            "width":image.width(),"height":image.height(),"recipe":recipe,
            "maskSha256":inference::sha256(&file).map_err(|_|failed())?,
            "originalSha256":inference::sha256(&original).map_err(|_|failed())?,
            "previewSha256":inference::sha256(&preview).map_err(|_|failed())?,
            "device":batch.gpu.as_ref().map_or(Device::Cpu, |g| g.device),
            "models":prompt.revisions()
        });
        fs::write(
            stage.path().join("receipt.json"),
            serde_json::to_vec_pretty(&result)?,
        )?;
        if source.identity()? != identity {
            return Err(SplatError::Process(
                super::material_masks::IDENTITY_ERROR.into(),
            ));
        }
        fs::create_dir(&output)?;
        for name in ["original.png", "mask.png", "preview.png", "receipt.json"] {
            let mut source = fs::File::open(stage.path().join(name))?;
            let mut destination = fs::File::create_new(output.join(name))?;
            std::io::copy(&mut source, &mut destination)?;
            destination.sync_all()?;
        }
        Ok(result)
    })
    .await
    .map_err(|_| failed())?
}
