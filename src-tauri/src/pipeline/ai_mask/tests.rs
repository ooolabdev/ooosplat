use super::*;
use crate::pipeline::material_masks::{ImageView, MaskSource, MaterialMasks, ViewMask};

fn manual() -> Recipe {
    Recipe {
        version: 1,
        inverted: false,
        automatic: false,
        overrides: vec![],
        target: None,
        panorama: false,
        shadows: false,
        positive: vec![[5000, 5000]],
        negative: vec![[10000, 0]],
        bounds: Some([0, 2500, 7500, 10000]),
        strokes: vec![Stroke {
            frame: 1,
            keep: true,
            radius: 120,
            points: vec![[0, 5000], [10000, 5000]],
        }],
    }
}

fn text(target: &str) -> Recipe {
    Recipe {
        target: Some(target.into()),
        positive: vec![],
        negative: vec![],
        bounds: None,
        ..manual()
    }
}

#[test]
fn validates_the_recipe_before_converting_normalized_coordinates() {
    let r = manual();
    r.check_frames(2).unwrap();
    assert!(r.check_frames(1).is_err());
    assert_eq!(
        r.prompt(),
        MaskPrompt::Manual {
            positive: vec![[0.5, 0.5]],
            negative: vec![[1., 0.]],
            bounds: Some([0., 0.25, 0.75, 1.]),
        }
    );
    text("person").validate().unwrap();
    for invalid in [
        text(""),
        text(" person"),
        text("a\nb"),
        text(&"x".repeat(129)),
        Recipe {
            version: 2,
            ..manual()
        },
        Recipe {
            target: Some("person".into()),
            ..manual()
        },
        Recipe {
            bounds: Some([20, 10, 20, 30]),
            ..manual()
        },
        Recipe {
            negative: vec![[0, 10001]],
            ..manual()
        },
        Recipe {
            positive: vec![[5000, 5000]; 64],
            ..manual()
        },
        Recipe {
            positive: vec![],
            bounds: None,
            ..manual()
        },
    ] {
        assert!(
            matches!(invalid.validate(), Err(SplatError::Process(message)) if message == INVALID)
        );
    }
    let mut r = manual();
    r.positive.clear();
    r.validate().unwrap(); // box with exclusions
    r.strokes[0].radius = 0;
    assert!(r.validate().is_err());
    r.strokes[0].radius = 120;
    r.strokes[0].points.clear();
    assert!(r.validate().is_err());
}

#[test]
fn only_the_person_target_accepts_shadow_and_panorama_options() {
    let mut person = text("person");
    assert!(matches!(person.prompt(), MaskPrompt::Text { .. }));
    person.panorama = true;
    person.shadows = true;
    person.validate().unwrap();
    assert_eq!(
        person.prompt(),
        MaskPrompt::People {
            panorama: true,
            shadows: true
        }
    );
    assert_eq!(person.revisions().len(), 2);
    assert_eq!(manual().revisions().len(), 1);
    assert!(Recipe {
        shadows: true,
        ..text("shoe")
    }
    .validate()
    .is_err());
    assert!(Recipe {
        panorama: true,
        ..manual()
    }
    .validate()
    .is_err());
}

#[test]
fn foreground_inverts_once_then_applies_only_the_selected_frame_edits_in_order() {
    let mut recipe = manual();
    let input = GrayImage::from_fn(5, 3, |x, _| image::Luma([if x == 0 { 0 } else { 255 }]));
    let cancel = CancellationToken::new();
    assert_eq!(
        finish(input.clone(), &recipe, 0, false, &cancel).unwrap(),
        input
    );
    let inverse = finish(input.clone(), &recipe, 0, true, &cancel).unwrap();
    assert_eq!(
        inverse.as_raw(),
        &[255, 0, 0, 0, 0, 255, 0, 0, 0, 0, 255, 0, 0, 0, 0]
    );
    recipe.strokes.push(Stroke {
        frame: 1,
        keep: false,
        radius: 120,
        points: vec![[5000, 5000]],
    });
    let edited = finish(input, &recipe, 1, true, &cancel).unwrap();
    assert_eq!(
        edited.as_raw(),
        &[255, 0, 0, 0, 0, 255, 255, 0, 255, 255, 255, 0, 0, 0, 0]
    );
}

#[test]
fn inversion_is_per_view_and_preserves_the_raw_selection_and_brush_meaning() {
    let mut recipe = text("person");
    // Only restore the left pixel. The common manual fixture paints an
    // entire horizontal line, which would conceal the right pixel's polarity.
    recipe.strokes[0].points = vec![[0, 5000]];
    let original = serde_json::to_value(&recipe).unwrap();
    assert!(original.get("inverted").is_none());
    recipe.inverted = true;
    recipe.overrides.push(
        serde_json::from_value(serde_json::json!({
            "frame": 1, "target": "person"
        }))
        .unwrap(),
    );
    let saved = serde_json::to_vec(&recipe).unwrap();
    let restored: Recipe = serde_json::from_slice(&saved).unwrap();
    restored.check_frames(2).unwrap();
    let group = restored.for_frame(0);
    let local = restored.for_frame(1);
    assert_eq!(group.prompt(), local.prompt());
    let cancel = CancellationToken::new();
    let mask = GrayImage::from_raw(3, 1, vec![255, 0, 255]).unwrap();
    assert_eq!(
        finish(mask.clone(), &group, 0, true, &cancel).unwrap(),
        mask
    );
    assert_eq!(
        finish(mask.clone(), &group, 0, false, &cancel)
            .unwrap()
            .as_raw(),
        &[0, 255, 0]
    );
    assert_eq!(
        finish(mask.clone(), &local, 1, true, &cancel)
            .unwrap()
            .as_raw(),
        &[255, 255, 0]
    );
    let line = text("person").for_frame(1);
    assert_eq!(
        finish(mask, &line, 1, true, &cancel).unwrap().as_raw(),
        &[255, 255, 255]
    );
    assert!(finish(GrayImage::new(3, 1), &group, 0, true, &cancel).is_err());
}

#[test]
fn generated_background_intersects_native_alpha_without_applying_the_foreground_to_it() {
    use crate::pipeline::material_masks::{compose_pixels, ViewMasks};
    let roles = ViewMasks {
        background: Some(ViewMask::Generated(
            GrayImage::from_raw(3, 1, vec![255, 255, 0]).unwrap(),
        )),
        foreground: Some(ViewMask::Generated(
            GrayImage::from_raw(3, 1, vec![255, 0, 255]).unwrap(),
        )),
    };
    let cancel = CancellationToken::new();
    let image = DynamicImage::ImageRgba8(image::RgbaImage::from_fn(3, 1, |x, _| {
        image::Rgba([5, 6, 7, [0, 113, 255][x as usize]])
    }));
    let output = compose_pixels(image, &roles, &cancel).unwrap();
    let pixels = output.training.as_rgba8().unwrap();
    assert_eq!(
        pixels.pixels().map(|p| p[3]).collect::<Vec<_>>(),
        [0, 113, 0]
    );
    assert_eq!(output.foreground.unwrap().as_raw(), &[255, 0, 255]);
    let image = DynamicImage::ImageRgba16(image::ImageBuffer::from_fn(3, 1, |x, _| {
        image::Rgba([5, 6, 7, [0, 12345, 65535][x as usize]])
    }));
    let output = compose_pixels(image, &roles, &cancel).unwrap();
    let pixels = output.training.as_rgba16().unwrap();
    assert_eq!(
        pixels.pixels().map(|p| p[3]).collect::<Vec<_>>(),
        [0, 12345, 0]
    );
}

#[test]
fn only_named_exclusions_accept_empty_detections_and_cancellation_wins() {
    let blank = || GrayImage::new(3, 2);
    let cancel = CancellationToken::new();
    for (recipe, foreground) in [
        (manual(), true),
        (Recipe::from_cli(None, None, false).unwrap(), true),
        (text("person"), false),
        (text("shoe"), false),
        (text("sky"), false),
        (
            Recipe {
                inverted: true,
                ..text("sky")
            },
            true,
        ),
    ] {
        assert!(!recipe.accepts_empty(foreground));
        assert!(matches!(finish(blank(), &recipe, 1, foreground, &cancel),
            Err(SplatError::Process(message)) if message == EMPTY));
    }
    for name in ["sky", "person", "shoe"] {
        let recipe = text(name);
        assert!(recipe.accepts_empty(true));
        assert_eq!(
            finish(blank(), &recipe, 0, true, &cancel).unwrap().as_raw(),
            &[255; 6]
        );
    }
    assert!(finish(GrayImage::new(0, 2), &text("sky"), 0, true, &cancel).is_err());
    cancel.cancel();
    assert!(matches!(
        finish(blank(), &text("sky"), 0, true, &cancel),
        Err(SplatError::Cancelled)
    ));
}

#[test]
fn sky_uses_the_text_prompt_and_an_empty_view_can_still_be_corrected() {
    let mut recipe = Recipe::from_cli(Some("sky".into()), None, true).unwrap();
    assert_eq!(recipe.prompt(), MaskPrompt::Text { text: "sky".into() });
    assert!(recipe.needs_detector());
    recipe.strokes.push(Stroke {
        frame: 1,
        keep: false,
        radius: 120,
        points: vec![[5000, 5000]],
    });
    recipe.overrides.push(
        serde_json::from_value(serde_json::json!({
            "frame": 2, "target": "sky", "inverted": true
        }))
        .unwrap(),
    );
    recipe.check_frames(3).unwrap();
    let cancel = CancellationToken::new();
    let view = |frame, foreground| {
        finish(
            GrayImage::new(3, 3),
            &recipe.for_frame(frame),
            frame,
            foreground,
            &cancel,
        )
    };
    assert_eq!(view(0, true).unwrap().as_raw(), &[255; 9]);
    assert_eq!(
        view(1, true).unwrap().as_raw(),
        &[255, 255, 255, 255, 0, 255, 255, 255, 255]
    );
    assert!(matches!(view(2, true), Err(SplatError::Process(message)) if message == EMPTY));
    assert_eq!(view(2, false).unwrap().as_raw(), &[255; 9]);
}

#[test]
fn only_worker_exit_79_signals_no_detection_even_after_cpu_retry() {
    for gpu in [true, false] {
        assert_eq!(Run::from_exit(Some(79), gpu).unwrap(), Run::Empty);
        assert_eq!(Run::from_exit(Some(0), gpu).unwrap(), Run::Complete);
        for code in [None, Some(1), Some(-1), Some(80), Some(335)] {
            assert!(
                matches!(Run::from_exit(code, gpu), Err(SplatError::Process(message)) if message == FAILED)
            );
        }
    }
    assert_eq!(
        Run::from_exit(Some(inference::GPU_INCOMPATIBLE_EXIT), true).unwrap(),
        Run::RetryCpu
    );
    assert!(Run::from_exit(Some(inference::GPU_INCOMPATIBLE_EXIT), false).is_err());
}

#[test]
fn preview_cache_requires_an_explicit_opt_in() {
    let mut batch = Batch::default();
    assert_eq!(batch.cache, preview_cache::Mode::Off);
    batch.enable_preview_cache();
    assert_eq!(batch.cache, preview_cache::Mode::Preview);

    let paths = crate::project::ProjectPaths::existing(uuid::Uuid::nil(), "project".into());
    let mut project = Batch {
        store: Some(store::Store::new(&paths, "material".into())),
        cache: preview_cache::Mode::ReadOnly,
        ..Batch::default()
    };
    project.enable_preview_cache();
    assert_eq!(project.cache, preview_cache::Mode::ReadOnly);
}

fn selection(recipe: Recipe) -> MaterialMasks {
    MaterialMasks {
        background: Some(MaskSource::Ai {
            recipe: Box::new(recipe),
        }),
        foreground: None,
    }
}

#[test]
fn frozen_identity_binds_prompt_stroke_and_role_without_external_files() {
    let masks = selection(manual());
    assert!(masks.authorized_paths().unwrap().is_empty());
    let frozen = masks.frozen().unwrap();
    assert_eq!(frozen, masks);
    let json = serde_json::to_value(&frozen).unwrap();
    assert_eq!(json["background"]["kind"], "ai");
    let identity = |m: &MaterialMasks| m.content_identity(&CancellationToken::new()).unwrap();
    let key = identity(&frozen);
    assert_eq!(identity(&serde_json::from_value(json).unwrap()), key);
    let mut clicked = manual();
    clicked.positive[0][1] += 1;
    let mut corrected = manual();
    corrected.strokes[0].keep = false;
    for other in [
        selection(clicked),
        selection(corrected),
        selection(text("person")),
        MaterialMasks {
            background: None,
            foreground: masks.background,
        },
    ] {
        assert_ne!(identity(&other), key);
    }
}

#[test]
fn ai_corrections_require_the_same_source_and_an_actually_selected_frame() {
    use crate::video::{FramePlan, PlannedFrame};
    let frame = |source_frame_index| PlannedFrame {
        source_frame_index,
        timestamp_seconds: None,
    };
    let plan = FramePlan {
        selected_frames: vec![frame(0), frame(15), frame(30)],
        candidate_frames: vec![frame(1)],
        ..Default::default()
    };
    let mut recipe = manual();
    recipe.strokes[0].frame = 15;
    let masks = selection(recipe);
    masks
        .check_ai_source(Some("same"), "same", Some(&plan))
        .unwrap();
    assert!(matches!(
        masks.check_ai_source(Some("same"), "new", Some(&plan)),
        Err(SplatError::Process(message)) if message == crate::pipeline::material_masks::IDENTITY_ERROR
    ));
    // Frame 1 is a candidate and a valid list offset, but is not selected.
    assert!(matches!(
        selection(manual()).check_ai_source(Some("same"), "same", Some(&plan)),
        Err(SplatError::Process(message)) if message == PLAN_CHANGED
    ));
}

#[test]
fn raw_images_bind_frame_numbers_but_direct_colmap_import_rejects_ai() {
    let views = ["a.png", "b.png"].map(|name| ImageView {
        relative_name: name.into(),
        path: name.into(),
        dimensions: (5, 3),
        has_alpha: false,
    });
    let masks = selection(manual());
    let paired = masks.pair_images(&views, false).unwrap();
    for (index, pair) in paired.iter().enumerate() {
        assert!(
            matches!(&pair.background, Some(ViewMask::Ai(r,i)) if **r == manual() && *i == index as u64)
        );
    }
    assert!(masks.pair_images(&views[..1], false).is_err());
    // validate_for_task uses allow_unused=true for registered COLMAP views.
    assert!(masks.pair_images(&views, true).is_err());
    assert!(MaterialMasks::default().pair_images(&views, true).is_ok());
}
