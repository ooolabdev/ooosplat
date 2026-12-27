//! Evidence specific to the single 008 person + full geometry run.
use super::*;
use crate::{
    pipeline::{inputs::GenerationInputs, training_masks},
    reconstruction::geometry,
};
use image::{DynamicImage, GrayImage, RgbImage};
use ooo_splat_inference::geometry_core::{classify, Gaussian, Vote, RELIABLE_CONFIDENCE};

pub(super) const RESOURCES: &str =
    "09e5e51715eafacf584437a21f4e96aee781fd8ec19c116f7afea6021667fa87";

pub(super) fn private_app(output: &Path, engines: &Path) -> PathBuf {
    let parent = output.parent().unwrap();
    assert_eq!(engines, parent.join("engines"));
    let bundle = engines.join("inference/bundle");
    assert_eq!(
        fingerprint(&bundle.join("resources.json")).unwrap(),
        RESOURCES
    );
    assert_eq!(
        fingerprint(&bundle.join("runtime/ooo-splat-inference-webgpu.exe")).unwrap(),
        "5577cacc8524848fd24313eeed55a01a1f4648569cfff2bad0552a755c92ea0b"
    );
    let app = parent.join("app-data");
    let models = app.join("mask-models");
    for path in [&app, &models] {
        assert!(fs::symlink_metadata(path).unwrap().is_dir());
    }
    assert_eq!(fs::read_dir(&app).unwrap().count(), 1);
    app
}

pub(super) fn request(input: &Path) -> GenerationInputs {
    let mut items =
        crate::pipeline::input_discovery::classify_media_paths(vec![input.to_owned()]).unwrap();
    assert_eq!(items.len(), 1);
    let item = &mut items[0];
    item.identity = Some(item.source.identity().unwrap());
    item.projection = VideoProjection::Equirectangular;
    item.masks = Some(Box::new(
        serde_json::from_value(json!({"foreground":{"kind":"ai",
            "recipe":{"version":1,"target":"person","panorama":true}}}))
        .unwrap(),
    ));
    GenerationInputs::Materials { items }
}

pub(super) struct Audit {
    pub(super) masks: training_masks::TrainingMaskManifest,
    renderer: insv::Stitcher,
    blank: RgbImage,
    distinct_pairs: usize,
    ignored_by_eye: [u64; 2],
    invalid_depth_samples: u64,
    free_samples: u64,
    views: BTreeMap<String, geometry::View>,
    cal: BTreeMap<String, geometry::Calibration>,
    challenges: usize,
}

impl Audit {
    pub(super) fn new(
        input: &Path,
        inputs: &InputCheckpoint,
        side: u32,
        base: &Path,
        dataset: &Path,
        training: &Model,
    ) -> Self {
        let source = &inputs.sources[0];
        let receipt = source.mask_preparation.as_deref().unwrap();
        assert_eq!(inputs.mask_bindings[&source.id], receipt.binding);
        assert_eq!(receipt.views.len(), 48);
        let manifest = |root| {
            training_masks::verified_manifest(root, &CancellationToken::new())
                .unwrap()
                .unwrap()
        };
        let masks = manifest(base);
        assert!(
            masks == manifest(dataset),
            "base and MoGe mask bindings differ"
        );
        assert!(masks.source_views == receipt.views);
        assert_eq!(masks.views.len(), 480);
        let video = source.video.as_ref().unwrap();
        let renderer = insv_source::recording(input)
            .unwrap()
            .prepare(1435, video.fps, side)
            .unwrap();
        let views = geometry::views(training)
            .unwrap()
            .into_iter()
            .map(|v| (v.name.clone(), v))
            .collect();
        let bytes = fs::read(dataset.join("depth-calibration.json")).unwrap();
        Self {
            masks,
            renderer,
            blank: RgbImage::new(side, side),
            distinct_pairs: 0,
            ignored_by_eye: [0; 2],
            invalid_depth_samples: 0,
            free_samples: 0,
            views,
            cal: serde_json::from_slice(&bytes).unwrap(),
            challenges: 0,
        }
    }

    pub(super) fn planes(&mut self, project: &Path, name: &str) -> [GrayImage; 2] {
        let view = &self.masks.source_views[name];
        assert!(!view.background_alpha && !view.background_transparent);
        let lenses = view.lens_masks.as_ref().unwrap();
        assert!(lenses.background.is_none());
        let keys = lenses.foreground.as_ref().unwrap();
        let side = self.blank.width();
        let pair = keys.each_ref().map(|key| {
            assert!(key.len() == 64 && key.bytes().all(|v| v.is_ascii_hexdigit()));
            let path = project
                .join("work/insv-masks-v1")
                .join(format!("{key}.png"));
            assert_eq!(&fingerprint(&path).unwrap(), key);
            let DynamicImage::ImageLuma8(plane) = image::open(path).unwrap() else {
                panic!("expected a grayscale lens mask for {name}");
            };
            assert_eq!(plane.dimensions(), (2 * side, side));
            assert!(plane.as_raw().iter().all(|&v| matches!(v, 0 | 255)));
            plane
        });
        self.distinct_pairs += usize::from(pair[0] != pair[1]);
        pair
    }

    pub(super) fn project(
        &mut self,
        index: u64,
        eye: usize,
        plane: &GrayImage,
        face: Option<u8>,
        actual: &GrayImage,
    ) -> GrayImage {
        // RGB is never used to compute coverage. Reproject only the frozen
        // same-eye mask, without reopening the decoder or running AI twice.
        let rendered = self
            .renderer
            .rig_view(
                index as usize,
                eye,
                &self.blank,
                face.map_or(insv::RigView::Spherical, insv::RigView::Pinhole),
                actual.height(),
                None,
                Some(plane),
                &CancellationToken::new(),
            )
            .unwrap();
        assert!(
            actual == rendered.foreground.as_ref().unwrap(),
            "wrong mask at frame {index}, eye {eye}, face {face:?}"
        );
        if face.is_some() {
            self.ignored_by_eye[eye] += rendered
                .mask
                .as_raw()
                .iter()
                .zip(actual.as_raw())
                .filter(|&(&optical, &keep)| optical != 0 && keep == 0)
                .count() as u64;
        }
        rendered.mask
    }

    pub(super) fn excluded(&self, name: &str, parent: &str, valid: &GrayImage) -> bool {
        assert_eq!(self.masks.views[name], parent);
        let empty = valid.as_raw().iter().all(|&v| v == 0);
        assert_eq!(self.masks.excluded.contains(name), empty, "{name}");
        empty
    }

    pub(super) fn geometry(
        &mut self,
        dataset: &Path,
        name: &str,
        valid: &GrayImage,
        optical: &GrayImage,
    ) {
        let mut depth = geometry::read_depth(&dataset.join("depths").join(name)).unwrap();
        let path = dataset.join("normals").join(name);
        let DynamicImage::ImageRgb8(normal) = image::open(path).unwrap() else {
            panic!("invalid normal map for {name}");
        };
        assert_eq!(depth.dimensions(), valid.dimensions(), "{name}");
        assert_eq!(normal.dimensions(), valid.dimensions(), "{name}");
        for ((keep, z), n) in valid.pixels().zip(depth.pixels()).zip(normal.pixels()) {
            if keep[0] == 0 {
                assert_eq!(z[0], 0, "ignored depth in {name}");
                assert_eq!(n.0, [0; 3], "ignored normal in {name}");
                self.invalid_depth_samples += 1;
            }
        }
        // At 512² Fast uses the original raster. Grid::new samples the
        // upper-left depth of each 4x4 tile, not a tile average.
        let free = geometry::read_depth(&dataset.join("free-space").join(name)).unwrap();
        assert_eq!(
            free.dimensions(),
            (valid.width().div_ceil(4), valid.height().div_ceil(4))
        );
        for (x, y, value) in free.enumerate_pixels() {
            if value[0] != 0 {
                assert_eq!(
                    valid[(4 * x, 4 * y)][0],
                    255,
                    "ignored free space in {name}"
                );
                assert_eq!(depth[(4 * x, 4 * y)], *value, "{name}");
                self.free_samples += 1;
            }
        }
        let view = &self.views[name];
        let cal = self.cal[&view.key()];
        if cal.confidence >= RELIABLE_CONFIDENCE {
            let sample = valid
                .enumerate_pixels()
                .find(|&(x, y, p)| p[0] == 0 && optical[(x, y)][0] != 0);
            if let Some((x, y, _)) = sample {
                check_vote(view, cal, &mut depth, x, y);
                self.challenges += 1;
            }
        }
    }

    pub(super) fn finish(self, dataset: &Path, kept: usize) -> Value {
        assert!(self.distinct_pairs > 0 && self.ignored_by_eye.iter().sum::<u64>() > 0);
        assert!(self.invalid_depth_samples > 0 && self.free_samples > 0);
        assert!(self.challenges > 0, "no reliable person-mask vote witness");
        let path = dataset.join("depth-calibration.json");
        assert_eq!(self.cal.len(), kept);
        let mut reliable = 0;
        let mut parents = BTreeSet::new();
        for (name, parent) in &self.masks.views {
            if !self.masks.excluded.contains(name) {
                let c = self.cal[&format!("images/{name}")];
                assert!(geometry::calibration_valid(c), "{name}");
                if c.confidence >= RELIABLE_CONFIDENCE {
                    reliable += 1;
                    parents.insert(parent);
                }
            }
        }
        assert!(parents.len() >= 2);
        json!({
            "distinctEyePairs":self.distinct_pairs, "personPixelsByEye":self.ignored_by_eye,
            "excluded":self.masks.excluded, "maskedDepthZeros":self.invalid_depth_samples,
            "maskedVoteChallenges":self.challenges,
            "freeSpaceSamples":self.free_samples, "calibrationViews":kept,
            "reliableViews":reliable, "reliableFrames":parents.len(),
            "calibrationSha256":fingerprint(&path).unwrap(), "resourcesSha256":RESOURCES
        })
    }
}

// Probe the production CPU classifier at a real, optically visible ignored
// pixel. Only the in-memory positive control receives a smooth depth patch.
fn check_vote(
    view: &geometry::View,
    cal: geometry::Calibration,
    depth: &mut geometry::Depth,
    x: u32,
    y: u32,
) {
    let c = &view.camera;
    let ray = [
        (f64::from(x) + 0.5 - c.cx) / c.fx,
        (f64::from(y) + 0.5 - c.cy) / c.fy,
        1.,
    ];
    let world = geometry::mat_vec(geometry::transpose(view.rotation), ray);
    let z = cal.scale * 0.25;
    let r = z * 1e-5;
    let g = Gaussian {
        position: std::array::from_fn(|i| view.center[i] + z * world[i]),
        axes: [[r, 0., 0.], [0., r, 0.], [0., 0., r]],
    };
    assert_eq!(classify(&g, view, depth, cal), Vote::Unknown);
    for j in y.saturating_sub(1)..=(y + 1).min(depth.height() - 1) {
        for i in x.saturating_sub(1)..=(x + 1).min(depth.width() - 1) {
            depth[(i, j)][0] = 32768;
        }
    }
    assert_eq!(classify(&g, view, depth, cal), Vote::Empty);
}
