use super::*;
use image::{imageops, GenericImageView, Rgb};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Options {
    #[serde(default)]
    offset: usize,
    #[serde(default = "default_limit")]
    limit: usize,
    view: Option<String>,
    crop: Option<Crop>,
}

fn default_limit() -> usize {
    8
}

#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
struct Crop {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl Options {
    pub(super) fn parse(value: Value) -> Result<Self> {
        let options: Self = serde_json::from_value(value).map_err(|_| bad_request())?;
        if !(1..=32).contains(&options.limit)
            || options
                .view
                .as_ref()
                .is_some_and(|id| !is_digest(id) || options.offset != 0)
            || options.crop.is_some_and(|crop| {
                options.view.is_none()
                    || !(1..=2048).contains(&crop.width)
                    || !(1..=2048).contains(&crop.height)
            })
        {
            return Err(bad_request());
        }
        Ok(options)
    }
}

pub(super) struct Index {
    pub identity: String,
    pub views: Vec<View>,
}

#[derive(Clone, Debug)]
pub(in crate::pipeline::runner) struct View {
    pub id: String,
    pub source: String,
    pub name: String,
    pub frame: u64,
    pub role: Role,
    pub eye: Option<usize>,
    pub size: (u32, u32),
    pub editable: bool,
    timestamp: Option<f64>,
    observed: u64,
    excluded: u64,
    previous: Option<(String, u64)>,
    next: Option<(String, u64)>,
    paired: Option<String>,
    median: f64,
    neighbor_delta: f64,
    lens_delta: Option<f64>,
    anomalies: Vec<&'static str>,
}

impl View {
    fn ratio(&self) -> f64 {
        self.excluded as f64 / self.observed as f64
    }

    pub(super) fn source<'a>(&self, inputs: &'a InputCheckpoint) -> Result<&'a SourceCheckpoint> {
        inputs
            .sources
            .iter()
            .find(|s| s.id == self.source)
            .ok_or_else(invalid)
    }

    fn lens(&self) -> &'static str {
        match self.eye {
            Some(0) => "front",
            Some(_) => "back",
            None => "single",
        }
    }

    fn describe(&self, original: &str, overlay: &str, supplemental: bool) -> Value {
        json!({
            "view":self.id, "source":self.source, "frame":self.frame,
            "timestampSeconds":self.timestamp, "lens":self.lens(), "role":self.role,
            "width":self.size.0, "height":self.size.1,
            "observedPixels":self.observed, "excludedPixels":self.excluded,
            "excludedRatio":self.ratio(), "medianRatio":self.median,
            "neighborDelta":self.neighbor_delta, "pairedDelta":self.lens_delta,
            "anomalies":self.anomalies, "editable":self.editable,
            "supplemental":supplemental && self.editable,
            "previous":self.previous.as_ref().map(|p| &p.0),
            "previousFrame":self.previous.as_ref().map(|p| p.1),
            "next":self.next.as_ref().map(|p| &p.0),
            "nextFrame":self.next.as_ref().map(|p| p.1),
            "paired":self.paired, "original":original, "overlay":overlay,
        })
    }
}

fn median(samples: &mut [f64]) -> f64 {
    samples.sort_by(f64::total_cmp);
    (samples[samples.len() / 2] + samples[(samples.len() - 1) / 2]) / 2.
}

/// Establish temporal and stereo links before sorting by anomaly. Backfill
/// appends new records even when their original indices fall between older ones.
fn rank(views: &mut [View]) -> Result<()> {
    views.sort_by(|a, b| {
        (&a.source, a.role, a.eye, a.frame).cmp(&(&b.source, b.role, b.eye, b.frame))
    });
    let mut pairs = BTreeMap::new();
    for view in views.iter() {
        if pairs
            .insert(
                (view.source.clone(), view.role, view.frame, view.eye),
                (view.id.clone(), view.ratio()),
            )
            .is_some()
        {
            return Err(invalid());
        }
    }
    let mut start = 0;
    while start < views.len() {
        let first = &views[start];
        let end = start
            + views[start..].partition_point(|v| {
                v.source == first.source && v.role == first.role && v.eye == first.eye
            });
        let group = &mut views[start..end];
        let mut samples = group.iter().map(View::ratio).collect::<Vec<_>>();
        let mid = median(&mut samples);
        samples.iter_mut().for_each(|v| *v = (*v - mid).abs());
        let threshold = (6. * median(&mut samples)).max(0.08);
        for i in 0..group.len() {
            let ratio = group[i].ratio();
            let link = |v: &View| (v.id.clone(), v.frame);
            let previous = i.checked_sub(1).map(|j| link(&group[j]));
            let next = group.get(i + 1).map(link);
            let delta = [i.checked_sub(1), Some(i + 1)]
                .into_iter()
                .flatten()
                .filter_map(|j| group.get(j))
                .map(|other| (ratio - other.ratio()).abs())
                .fold(0., f64::max);
            let view = &mut group[i];
            view.previous = previous;
            view.next = next;
            view.neighbor_delta = delta;
            view.median = mid;
            if ratio >= 0.8 {
                view.anomalies.push("nearTotalExclusion");
            }
            if ratio == 0. && mid >= 0.01 {
                view.anomalies.push("emptyMask");
            }
            if end - start >= 3 && (ratio - mid).abs() > threshold {
                view.anomalies.push(if ratio > mid {
                    "unusuallyLarge"
                } else {
                    "unusuallySmall"
                });
            }
            if delta >= 0.15 {
                view.anomalies.push("neighborJump");
            }
            if let Some(eye) = view.eye {
                let (paired, other) = pairs
                    .get(&(view.source.clone(), view.role, view.frame, Some(1 - eye)))
                    .ok_or_else(invalid)?;
                view.paired = Some(paired.clone());
                let delta = (other - ratio).abs();
                view.lens_delta = Some(delta);
                if delta >= 0.25 {
                    view.anomalies.push("lensImbalance");
                }
            }
        }
        start = end;
    }
    views.sort_by_key(|v| {
        (
            v.anomalies.is_empty(),
            !v.editable,
            std::cmp::Reverse(v.anomalies.len()),
            v.source.clone(),
            v.frame,
            v.role,
            v.eye,
        )
    });
    Ok(())
}

fn validate_view(
    paths: &ProjectPaths,
    item: &MaterialInput,
    key: &str,
    receipt: &Receipt,
    frame: u64,
    cancel: &CancellationToken,
) -> Result<()> {
    let [w, h] = receipt.native;
    if receipt.frame != frame
        || receipt.source != key
        || w == 0
        || h == 0
        || u64::from(w) * u64::from(h) > MAX_DECODE_BYTES / 3
    {
        return Err(invalid());
    }
    let roles = item.masks.as_ref().ok_or_else(invalid)?;
    for (input, plane, background) in [
        (&roles.background, &receipt.background, true),
        (&roles.foreground, &receipt.foreground, false),
    ] {
        let source = input.as_ref().filter(|m| m.recipe().is_some());
        if source.is_some() != plane.is_some() {
            return Err(invalid());
        }
        if let (Some(source), Some(plane)) = (source, plane) {
            let limited = source.external().is_some()
                || (receipt.source_alpha && (source.uses_source_alpha() || background));
            if limited != plane.limit.is_some() {
                return Err(invalid());
            }
            plane.verify(&paths.work, cancel)?;
        }
    }
    if let Some(edit) = &receipt.edit {
        if edit.generation.is_nil() || !is_digest(&edit.previous_identity) {
            return Err(invalid());
        }
        let root = stage_control::review::mask_root(paths, edit.generation);
        for (name, hash) in [
            ("before.json", &edit.before_sha256),
            ("patch.json", &edit.patch_sha256),
        ] {
            let file = root.join(name);
            validate_recovery_path(&paths.project, &file)?;
            verify_hash(&file, hash, cancel)?;
        }
    }
    Ok(())
}

impl Index {
    pub(super) fn load(
        paths: &ProjectPaths,
        snapshot: &PipelineStateFile,
        state: &PipelineStateFile,
        supplemental: bool,
        cancel: &CancellationToken,
    ) -> Result<(Self, Option<ReviewRig>)> {
        check(cancel)?;
        stage_control::verify_waiting(snapshot)?;
        let inputs = snapshot.inputs.as_ref().ok_or_else(invalid)?;
        let base = state.inputs.as_ref().ok_or_else(invalid)?;
        let GenerationInputs::Materials { items } = &inputs.request else {
            return Err(invalid());
        };
        let rig = inputs
            .insv_rig
            .as_ref()
            .map(|_| ReviewRig::open(paths, inputs, cancel))
            .transpose()?;
        let mut views = Vec::new();
        let mut sources = BTreeSet::new();
        for item in items {
            if item.id == "__source" || !sources.insert(item.id.as_str()) {
                return Err(invalid());
            }
            if !item.masks.as_ref().is_some_and(|m| m.uses_ai()) {
                continue;
            }
            let key = source_key(item)?;
            let source = inputs
                .sources
                .iter()
                .find(|s| s.id == item.id)
                .ok_or_else(invalid)?;
            let original = base
                .sources
                .iter()
                .find(|s| s.id == item.id)
                .ok_or_else(invalid)?;
            let old_names = original.names.iter().collect::<BTreeSet<_>>();
            let additions = original
                .bridge_frames
                .iter()
                .map(|f| f.source_frame_index)
                .collect::<BTreeSet<_>>();
            let set = source.mask_preparation.as_ref().ok_or_else(invalid)?;
            if item.identity.as_ref() != Some(&source.identity)
                || inputs.mask_bindings.get(&source.id) != Some(&set.binding)
                || source.panorama_records.len() != source.names.len()
                || set.views.len() != source.names.len()
                || source.names.is_empty()
                || (supplemental && source.names.len() != old_names.len() + additions.len())
            {
                return Err(invalid());
            }
            let mut names = source.names.iter().collect::<BTreeSet<_>>();
            let mut frames = BTreeSet::new();
            for record in &source.panorama_records {
                check(cancel)?;
                let name = &record.prepared_name;
                let frame = record.source_index;
                let prepared = prepared(source, name)?;
                let receipt = prepared.review.as_deref().ok_or_else(invalid)?;
                let size = (prepared.dimensions[0], prepared.dimensions[1]);
                let area = u64::from(size.0) * u64::from(size.1);
                let added = supplemental && additions.contains(&frame);
                if !names.remove(name)
                    || !frames.insert(frame)
                    || record.batch_id != source.id
                    || record.timestamp_seconds.is_some_and(|v| !v.is_finite())
                    || source
                        .video
                        .as_ref()
                        .is_some_and(|v| frame >= v.total_frames)
                    || name.starts_with('.')
                    || name.contains(['/', '\\', ':'])
                    || !name.ends_with(".png")
                    || area == 0
                    || area > MAX_DECODE_BYTES / 4
                    || prepared.lens_masks.is_some() != rig.is_some()
                    || (supplemental
                        && (old_names.contains(name) == added
                            || (!added
                                && original
                                    .mask_preparation
                                    .as_ref()
                                    .and_then(|set| set.views.get(name))
                                    != Some(prepared))))
                {
                    return Err(invalid());
                }
                validate_view(paths, item, &key, receipt, frame, cancel)?;
                if let Some(rig) = &rig {
                    rig.check_selections(
                        paths,
                        name,
                        prepared,
                        receipt.background.is_some(),
                        receipt.foreground.is_some(),
                        cancel,
                    )?;
                }
                for (role, plane) in [
                    (Role::Background, &receipt.background),
                    (Role::Foreground, &receipt.foreground),
                ] {
                    let Some(plane) = plane else { continue };
                    let eyes: &[Option<usize>] = if rig.is_some() {
                        &[Some(0), Some(1)]
                    } else {
                        &[None]
                    };
                    for &eye in eyes {
                        let (observed, excluded) = match (&rig, eye) {
                            (Some(rig), Some(sensor)) => rig.area(name, sensor, role)?,
                            _ => (area, plane.excluded),
                        };
                        if observed == 0 || observed > area || excluded > observed {
                            return Err(invalid());
                        }
                        let id = digest(&serde_json::to_vec(&(
                            "review-view-v1",
                            paths.id,
                            &source.id,
                            frame,
                            name,
                            role,
                            eye,
                        ))?);
                        views.push(View {
                            id,
                            source: source.id.clone(),
                            name: name.clone(),
                            frame,
                            role,
                            eye,
                            size,
                            editable: !supplemental || added,
                            timestamp: record.timestamp_seconds,
                            observed,
                            excluded,
                            previous: None,
                            next: None,
                            paired: None,
                            median: 0.,
                            neighbor_delta: 0.,
                            lens_delta: None,
                            anomalies: Vec::new(),
                        });
                    }
                }
            }
        }
        if views.is_empty()
            || !views.iter().any(|v| v.editable)
            || inputs
                .sources
                .iter()
                .any(|s| s.id != "__source" && !sources.contains(s.id.as_str()))
        {
            return Err(invalid());
        }
        rank(&mut views)?;
        let manifest = snapshot
            .artifact_manifests
            .entries
            .get("prepared")
            .ok_or_else(invalid)?;
        let mapping = views
            .iter()
            .map(|v| (&v.id, v.timestamp, v.editable))
            .collect::<Vec<_>>();
        let identity = digest(&serde_json::to_vec(&(
            "review-masks-v1",
            paths.id,
            waiting_run(snapshot),
            supplemental,
            &manifest.artifact_identity,
            &inputs.insv_rig,
            mapping,
        ))?);
        check(cancel)?;
        Ok((Self { identity, views }, rig))
    }
}

fn paint_red(
    original: &RgbImage,
    keep: &GrayImage,
    optical: Option<&GrayImage>,
    cancel: &CancellationToken,
) -> Result<RgbImage> {
    if original.dimensions() != keep.dimensions()
        || optical.is_some_and(|o| o.dimensions() != keep.dimensions())
    {
        return Err(invalid());
    }
    let mut overlay = original.clone();
    for (i, (pixel, &alpha)) in overlay.pixels_mut().zip(keep.as_raw()).enumerate() {
        if i % 65536 == 0 {
            check(cancel)?;
        }
        if alpha == 255 || optical.is_some_and(|o| o.as_raw()[i] == 0) {
            continue;
        }
        let amount = (255 - u32::from(alpha)) * 7 / 10;
        let tint = |old: u8, red: u32| {
            ((u32::from(old) * (255 - amount) + red * amount + 127) / 255) as u8
        };
        *pixel = Rgb([tint(pixel[0], 255), tint(pixel[1], 0), tint(pixel[2], 0)]);
    }
    Ok(overlay)
}

impl Observation {
    fn compare(self, crop: Option<Crop>, cancel: &CancellationToken) -> Result<[RgbImage; 2]> {
        let (w, h) = self.rgb.dimensions();
        let (original, keep, optical) = if let Some(Crop {
            x,
            y,
            width,
            height,
        }) = crop
        {
            if x.checked_add(width).is_none_or(|r| r > w)
                || y.checked_add(height).is_none_or(|b| b > h)
            {
                return Err(bad_request());
            }
            (
                imageops::crop_imm(&self.rgb, x, y, width, height).to_image(),
                imageops::crop_imm(&self.keep, x, y, width, height).to_image(),
                self.optical
                    .as_ref()
                    .map(|img| imageops::crop_imm(img, x, y, width, height).to_image()),
            )
        } else if w.max(h) > 640 {
            let scale = 640. / f64::from(w.max(h));
            let tw = (scale * f64::from(w)).round().max(1.) as u32;
            let th = (scale * f64::from(h)).round().max(1.) as u32;
            let mut keep = self.keep;
            // The blind sector must not look like a large AI exclusion.
            if let Some(optical) = &self.optical {
                for (k, &o) in keep.as_mut().iter_mut().zip(optical.as_raw()) {
                    if o == 0 {
                        *k = 255;
                    }
                }
            }
            (
                imageops::resize(&self.rgb, tw, th, imageops::FilterType::Triangle),
                imageops::resize(&keep, tw, th, imageops::FilterType::Triangle),
                None,
            )
        } else {
            (self.rgb, self.keep, self.optical)
        };
        let overlay = paint_red(&original, &keep, optical.as_ref(), cancel)?;
        Ok([original, overlay])
    }
}

impl Review {
    fn observe(&self, view: &View, cancel: &CancellationToken) -> Result<Observation> {
        let observation = if let Some(eye) = view.eye {
            self.rig
                .as_ref()
                .ok_or_else(invalid)?
                .observe(&view.name, eye, view.role, cancel)?
        } else {
            let prepared = prepared(view.source(self.inputs()?)?, &view.name)?;
            let pixels = prepared_pixels(&self.paths, &view.name, prepared, cancel)?;
            let (w, h) = pixels.training.dimensions();
            let keep = match view.role {
                Role::Foreground => pixels
                    .foreground
                    .unwrap_or_else(|| GrayImage::from_pixel(w, h, Luma([255]))),
                Role::Background => {
                    let rgba = pixels.training.to_rgba8();
                    GrayImage::from_fn(w, h, |x, y| Luma([rgba.get_pixel(x, y)[3]]))
                }
            };
            Observation {
                rgb: pixels.training.into_rgb8(),
                keep,
                optical: None,
            }
        };
        if observation.rgb.dimensions() != view.size || observation.keep.dimensions() != view.size {
            return Err(invalid());
        }
        let mut observed = 0;
        let mut excluded = 0;
        for (i, &v) in observation.keep.as_raw().iter().enumerate() {
            if i % 65536 == 0 {
                check(cancel)?;
            }
            if observation
                .optical
                .as_ref()
                .is_none_or(|p| p.as_raw()[i] != 0)
            {
                observed += 1;
                excluded += u64::from(v < 128);
            }
        }
        if (observed, excluded) != (view.observed, view.excluded) {
            return Err(invalid());
        }
        Ok(observation)
    }

    pub(super) fn render(
        &self,
        output: &Path,
        options: Options,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        check(cancel)?;
        owned_path(output, output)?;
        if !output.is_dir() || fs::read_dir(output)?.next().is_some() {
            return Err(bad_request());
        }
        let all = &self.index.views;
        let (page, next) = if let Some(id) = &options.view {
            let view = all.iter().find(|v| &v.id == id).ok_or_else(bad_request)?;
            (std::slice::from_ref(view), None)
        } else {
            if options.offset >= all.len() {
                return Err(bad_request());
            }
            let end = all.len().min(options.offset.saturating_add(options.limit));
            (&all[options.offset..end], (end < all.len()).then_some(end))
        };
        let mut images = Vec::new();
        let mut views = Vec::new();
        let mut files = EvidenceFiles::default();
        for view in page {
            check(cancel)?;
            let pair = self.observe(view, cancel)?.compare(options.crop, cancel)?;
            let original = format!("{}-original.png", view.id);
            let overlay = format!("{}-overlay.png", view.id);
            for ((kind, file), rgb) in [("original", &original), ("overlay", &overlay)]
                .into_iter()
                .zip(pair)
            {
                check(cancel)?;
                let (width, height) = rgb.dimensions();
                files.save(output.join(file), rgb)?;
                images.push(
                    json!({"kind":kind,"file":file,"view":view.id,"width":width,"height":height}),
                );
            }
            views.push(view.describe(&original, &overlay, self.supplemental));
        }
        let result = json!({
            "identity":self.index.identity,"total":all.len(),"offset":options.offset,
            "limit":options.limit,"nextOffset":next,"crop":options.crop,
            "coordinates":"preparedPixels","supplemental":self.supplemental,
            "anomalous":all.iter().filter(|v|!v.anomalies.is_empty()).count(),
            "editable":all.iter().filter(|v|v.editable).count(),
            "views":views,"images":images,
        });
        self.unchanged(cancel)?;
        files.0.clear();
        Ok(result)
    }
}

#[derive(Default)]
struct EvidenceFiles(Vec<PathBuf>);

impl EvidenceFiles {
    fn save(&mut self, path: PathBuf, rgb: RgbImage) -> Result<()> {
        let file = fs::File::create_new(&path)?;
        self.0.push(path);
        let mut out = std::io::BufWriter::new(file);
        DynamicImage::ImageRgb8(rgb)
            .write_to(&mut out, image::ImageFormat::Png)
            .map_err(crate::reconstruction::geometry::image_error)?;
        out.flush()?;
        Ok(())
    }
}

impl Drop for EvidenceFiles {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}
