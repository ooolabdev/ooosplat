use super::*;
use image::Rgb;
use insta360_stitch::math::{norm, normalize};

fn var(mut n: u64) -> Vec<u8> {
    let mut bytes = Vec::new();
    while n > 127 {
        bytes.push(n as u8 | 128);
        n >>= 7;
    }
    bytes.push(n as u8);
    bytes
}

fn int(k: u64, value: u64) -> Vec<u8> {
    [var(k * 8), var(value)].concat()
}

fn bytes(k: u64, data: &[u8]) -> Vec<u8> {
    [var(k * 8 + 2), var(data.len() as u64), data.to_vec()].concat()
}

fn double(k: u64, value: f64) -> Vec<u8> {
    [var(k * 8 + 1), value.to_le_bytes().to_vec()].concat()
}

fn calibration(kind: usize, version: usize, baseline: f64) -> Vec<u8> {
    let distortion = if version == 6 {
        "0_0_0_0_0_0_0_0_0_0_0_0_0"
    } else {
        "0_0_0_0_0"
    };
    let eye = |x, z| format!("2_920_920_{x}_512_0_0_90_0_0_{z}_{distortion}_2048_1024_{kind}");
    format!(
        "2_{}_{}_{}",
        eye(512, 0.0),
        eye(1536, -baseline),
        (version << 16) + 1024
    )
    .into_bytes()
}

fn crop() -> Vec<u8> {
    bytes(
        27,
        &[int(1, 1024), int(2, 1024), int(3, 1000), int(4, 1000)].concat(),
    )
}

fn x6(order: u64, baseline: f64) -> Vec<u8> {
    [
        bytes(2, b"Insta360 X6"),
        int(68, 0),
        int(79, 2),
        int(80, order),
        crop(),
        bytes(111, &calibration(193, 6, baseline)),
    ]
    .concat()
}

fn x3(time: u64) -> Vec<u8> {
    [
        bytes(2, b"Insta360 X3"),
        int(24, time),
        bytes(54, &calibration(41, 3, 0.031)),
    ]
    .concat()
}

fn trailer(meta: &[u8], records: &[(u8, Vec<u8>)], directory: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut index = Vec::new();
    for (id, data) in
        std::iter::once((1, meta)).chain(records.iter().map(|(id, b)| (*id, b.as_slice())))
    {
        let offset = out.len() as u32;
        let length = (data.len() as u32).to_le_bytes();
        let format = u8::from(id == 1);
        index.extend([id, format]);
        index.extend(length);
        index.extend(offset.to_le_bytes());
        out.extend(data);
        out.extend([format, id]);
        out.extend(length);
    }
    if directory {
        out.extend(&index);
        out.extend([0, 0]);
        out.extend((index.len() as u32).to_le_bytes());
    }
    let mut tail = [0u8; 72];
    tail[32..36].copy_from_slice(&((out.len() + 72) as u32).to_le_bytes());
    tail[36..40].copy_from_slice(&3u32.to_le_bytes());
    tail[40..].copy_from_slice(b"8db42d694ccc418790edff439fe026bf");
    out.extend(tail);
    out
}

const FRONT: &str = "VID_20250101_123456_00_001.insv";

pub(in crate::video) fn split_fixture(root: &Path) -> [PathBuf; 2] {
    let front = root.join(FRONT);
    let back = companion_path(&front).unwrap();
    for path in [&front, &back] {
        fs::write(path, trailer(&x3(1000), &[], false)).unwrap();
    }
    [front, back]
}

#[test]
fn recovery_identity_binds_metadata_and_imu_but_not_movie_bytes() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join(FRONT);
    let identity = |video, order, imu| {
        let mut data = vec![video; 256];
        data.extend(trailer(&x6(order, 0.033), &[(3, vec![imu; 20])], true));
        fs::write(&path, data).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
            ))
            .unwrap();
        calibration_identity(&path).unwrap()
    };
    let key = identity(1, 1, 1);
    assert_eq!(key, identity(2, 1, 1));
    assert_ne!(key, identity(1, 2, 1));
    assert_ne!(key, identity(1, 1, 2));
}

#[test]
fn x3_requires_explicit_two_track_layout_and_order_for_single_file() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join(FRONT);
    for (order, stream, ok) in [(1, 4, true), (2, 3, true), (0, 4, false), (1, 1, false)] {
        let meta = [x3(1000), int(79, 2), int(80, order), int(131, stream)].concat();
        fs::write(&path, trailer(&meta, &[], false)).unwrap();
        assert_eq!(open(&path, None).is_ok(), ok);
    }
}

#[test]
fn x6_crop_order_single_file_no_sibling_or_legacy_offset() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join(FRONT);
    let adjacent = companion_path(&path).unwrap();
    fs::create_dir(&adjacent).unwrap();
    for order in [1, 2] {
        fs::write(&path, trailer(&x6(order, 0.033), &[], true)).unwrap();
        assert_eq!(sources(&path).unwrap(), std::slice::from_ref(&path));
        let clip = open(&path, None).unwrap();
        assert_eq!(clip.camera_model, "Insta360 X6");
        assert_eq!(
            clip.tracks.map(|t| t.video_index),
            if order == 1 { [1, 0] } else { [0, 1] }
        );
        assert_eq!(clip.centers_m.unwrap()[1], [0., 0., -0.033]);
        let uv = clip.recording.rig.eyes[0].project([0., 0., 1.]).unwrap();
        assert!((uv[0] - 500.0 / 999.0).abs() < 1e-9);
        assert!(matches!(
            open(&path, Some(&adjacent)),
            Err(InsvError::Mismatch)
        ));
    }
}

#[test]
fn split_pair_is_order_independent_strict_and_not_a_proxy() {
    let t = tempfile::tempdir().unwrap();
    let front = t.path().join(FRONT);
    let back = companion_path(&front).unwrap();
    assert_eq!(back.file_name().unwrap(), "VID_20250101_123456_10_001.insv");
    let proxy = t.path().join("lrv_20250101_123456_00_001.INSV");
    assert!(is_insv(&proxy));
    assert!(!is_insv(&t.path().join("movie.insv.mp4")));
    assert!(matches!(sources(&proxy), Err(InsvError::Unsupported)));
    assert!(companion_path(&proxy).is_none());
    fs::write(&front, trailer(&x3(1000), &[], false)).unwrap();
    assert!(matches!(sources(&front), Err(InsvError::MissingPair)));
    assert!(matches!(open(&front, None), Err(InsvError::MissingPair)));
    fs::write(&back, trailer(&x3(1001), &[], false)).unwrap();
    assert!(matches!(
        open(&front, Some(&back)),
        Err(InsvError::Mismatch)
    ));
    let elsewhere = t.path().join("foreign").join(back.file_name().unwrap());
    assert!(matches!(
        open(&front, Some(&elsewhere)),
        Err(InsvError::Mismatch)
    ));
    fs::write(&back, trailer(&x3(1000), &[], false)).unwrap();
    assert_eq!(sources(&front).unwrap(), sources(&back).unwrap());
    let clip = open(&back, Some(&front)).unwrap();
    assert_eq!(clip.sources, [front, back]);
    assert_eq!(
        clip.tracks.map(|t| (t.source_index, t.video_index)),
        [(0, 0), (1, 0)]
    );
}

#[test]
fn rejects_aliases_and_invalid_calibration_without_model_fallback() {
    let t = tempfile::tempdir().unwrap();
    let front = t.path().join(FRONT);
    let back = companion_path(&front).unwrap();
    fs::write(&front, trailer(&x3(1000), &[], true)).unwrap();
    fs::hard_link(&front, &back).unwrap();
    assert!(matches!(
        open(&front, Some(&back)),
        Err(InsvError::Mismatch)
    ));
    for meta in [
        x6(0, 0.033),
        [x6(1, 0.033), int(68, 5)].concat(),
        [x6(1, 0.033), bytes(111, b"2_NaN")].concat(),
        [x6(1, 0.033), vec![255; 11]].concat(),
        [
            bytes(2, b"Insta360 X6"),
            int(68, 0),
            int(79, 2),
            int(80, 1),
            crop(),
            bytes(111, &calibration(113, 6, 0.03)),
        ]
        .concat(),
        [
            bytes(2, b"Insta360 X5"),
            int(68, 4),
            int(79, 2),
            int(80, 1),
            crop(),
            bytes(111, &calibration(113, 6, 0.03)),
        ]
        .concat(),
    ] {
        fs::write(&front, trailer(&meta, &[], true)).unwrap();
        assert!(open(&front, None).is_err());
    }
    let mut data = trailer(&x6(1, 0.033), &[], true);
    let len = data.len();
    data[len - 82..len - 78].copy_from_slice(&u32::MAX.to_le_bytes());
    fs::write(&front, data).unwrap();
    assert!(matches!(open(&front, None), Err(InsvError::Invalid)));
}

#[test]
fn calibrated_x5_rgb_erp_cancellation_and_absent_depth() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("a.INSV");
    let meta = [
        bytes(2, b"Insta360 X5"),
        int(68, 0),
        int(79, 2),
        int(80, 2),
        crop(),
        bytes(111, &calibration(113, 6, 0.0)),
    ]
    .concat();
    fs::write(&path, trailer(&meta, &[], true)).unwrap();
    let clip = open(&path, None).unwrap();
    assert_eq!(clip.centers_m, None);
    assert!(clip.prepare(1, f64::NAN, 64).is_err());
    let stitcher = clip.prepare(3, 30., 64).unwrap();
    let a = RgbImage::from_pixel(64, 64, Rgb([120, 0, 0]));
    let b = RgbImage::from_pixel(64, 64, Rgb([0, 0, 120]));
    let cancel = CancellationToken::new();
    let out = stitcher.stitch(0, [&a, &b], &cancel).unwrap();
    assert_eq!(out.dimensions(), (128, 64));
    assert_eq!(out.get_pixel(64, 32).0, [120, 0, 0]);
    assert_eq!(out.get_pixel(0, 32).0, [0, 0, 120]);
    assert!(stitcher.stereo(0, [&a, &b], &cancel).unwrap().is_empty());
    assert!(matches!(
        stitcher.stitch(3, [&a, &b], &cancel),
        Err(InsvError::Mismatch)
    ));
    assert!(matches!(
        stitcher.stitch(1, [&out, &b], &cancel),
        Err(InsvError::Mismatch)
    ));
    cancel.cancel();
    assert!(matches!(
        stitcher.stitch(0, [&a, &b], &cancel),
        Err(InsvError::Cancelled)
    ));
    assert!(matches!(
        stitcher.stereo(0, [&a, &b], &cancel),
        Err(InsvError::Cancelled)
    ));
}

#[test]
fn full_timeline_per_lens_exposure_and_rolling_rows_or_unstabilized_rgb() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("gyro.insv");
    let meta = [
        x6(1, 0.033),
        int(24, 100_000),
        double(28, 1.1),
        int(62, 1),
        bytes(65, &[int(1, 8), int(2, 2000)].concat()),
    ]
    .concat();
    let exposures = |duration: f64| {
        let mut data = Vec::new();
        for i in 0..40 {
            data.extend((100_000u64 + i * 40_000).to_le_bytes());
            data.extend(duration.to_le_bytes());
        }
        data
    };
    let mut gyro = Vec::new();
    for i in 0..1800u64 {
        gyro.extend((i * 1000).to_le_bytes());
        for v in [28672u16, 32768, 32768, 33260, 32768, 32768] {
            gyro.extend(v.to_le_bytes());
        }
    }
    let capture = |readout: Vec<u8>| {
        let data = [meta.clone(), readout].concat();
        fs::write(
            &path,
            trailer(
                &data,
                &[
                    (3, gyro.clone()),
                    (4, exposures(0.010)),
                    (12, exposures(0.002)),
                ],
                true,
            ),
        )
        .unwrap();
    };
    for invalid in [
        vec![],
        double(25, -1.),
        double(25, 101.),
        double(25, f64::NAN),
    ] {
        capture(invalid);
        let s = open(&path, None).unwrap().prepare(40, 25., 64).unwrap();
        assert!(s.stabilized());
        let r = motion::Rotation::new(s.timeline.as_ref(), 39);
        assert_eq!(r.at(0, 0.), r.at(0, 1.));
        assert!((r.at(0, 0.5)[0][2] - r.at(1, 0.5)[0][2]).abs() > 0.0005);
    }
    capture(double(25, 12.));
    let s = open(&path, None).unwrap().prepare(40, 25., 64).unwrap();
    assert!(s.stabilized());
    let a = motion::Rotation::new(s.timeline.as_ref(), 0);
    let b = motion::Rotation::new(s.timeline.as_ref(), 39);
    assert!(norm(&[a.centre[0][2] - b.centre[0][2], 0., 0.]) > 0.5);
    assert!((b.at(0, 1.)[0][2] - b.at(0, 0.)[0][2]).abs() > 0.002);
    assert!((b.at(0, 0.5)[0][2] - b.at(1, 0.5)[0][2]).abs() > 0.0005);
    let src = RgbImage::from_pixel(64, 64, Rgb([90, 120, 0]));
    let cancel = CancellationToken::new();
    assert_lens_grid(&s, &cancel);
    assert_rig_motion(&s, &cancel);
    let end = s.stitch(39, [&src, &src], &cancel).unwrap();
    s.stitch(10, [&src, &src], &cancel).unwrap();
    assert_eq!(end, s.stitch(39, [&src, &src], &cancel).unwrap());
    gyro[20..28].fill(0);
    fs::write(&path, trailer(&meta, &[(3, gyro)], true)).unwrap();
    let s = open(&path, None).unwrap().prepare(40, 25., 64).unwrap();
    assert!(!s.stabilized());
    assert!(s.stitch(0, [&src, &src], &cancel).is_ok());
    assert!(s.stereo(0, [&src, &src], &cancel).unwrap().is_empty());
}

// A coordinate ramp lets the production sampler independently recover the
// pixel addressed by each inverse direction, including each sensor's row time.
fn assert_lens_grid(stitcher: &Stitcher, cancel: &CancellationToken) {
    const N: usize = 129;
    let ramp = RgbImage::from_fn(64, 64, |x, y| Rgb([x as u8, y as u8, 0]));
    let mut previous = None;
    for index in [0, 39] {
        let map = stitcher.lens_map(index, [&ramp, &ramp], cancel).unwrap();
        assert_eq!(map.len(), 2 * N * N * 6);
        let frame = stitcher.frame(index, [&ramp, &ramp], cancel).unwrap();
        for lens in 0..2 {
            let read = |x: usize, y: usize| -> [f64; 3] {
                let start = ((lens * N + y) * N + x) * 6;
                std::array::from_fn(|k| {
                    let i = start + k * 2;
                    f64::from(i16::from_le_bytes([map[i], map[i + 1]])) / 32767.
                })
            };
            assert_eq!(read(0, 0), [0.; 3]);
            for (x, y) in [(64, 64), (40, 32), (96, 72)] {
                let direction = read(x, y);
                assert!((norm(&direction) - 1.).abs() < 0.0001);
                let ray = insta360_stitch::math::apply(&frame.rotation.centre, &direction);
                let [u, v, _] = frame.sample(lens, ray).unwrap();
                assert!((u + 0.5 - x as f32 / 2.).abs() < 0.03);
                assert!((v + 0.5 - y as f32 / 2.).abs() < 0.03);
            }
        }
        assert!(previous.as_ref() != Some(&map));
        previous = Some(map);
    }
    let stop = CancellationToken::new();
    stop.cancel();
    assert!(matches!(
        stitcher.lens_map(0, [&ramp, &ramp], &stop),
        Err(InsvError::Cancelled)
    ));
}

fn assert_rig_motion(s: &Stitcher, cancel: &CancellationToken) {
    use insta360_stitch::math::{apply, transpose};
    // A high-frequency pattern makes even a fraction of a pixel of missing
    // exposure/row correction visible. The existing ERP sampler is the oracle.
    let raw = RgbImage::from_fn(64, 64, |x, y| Rgb([(x * 113) as u8, (y * 71) as u8, 0]));
    let alpha = image::GrayImage::from_fn(256, 128, |x, _| image::Luma([x as u8]));
    for index in [0, 39] {
        let frame = s.frame(index, [&raw, &raw], cancel).unwrap();
        let rotation = s.erp_to_rig(index).unwrap();
        assert_eq!(rotation, frame.rotation.centre);
        let prompts = s.prompt_views(index, [&raw, &raw], 32, cancel).unwrap();
        for (lens, prompt) in prompts.iter().enumerate() {
            // Check the stabilized canvas independently against the existing
            // per-lens readout sampler, including rays from the overlap.
            for y in [3, 15, 21, 28] {
                let (down, h) =
                    (std::f64::consts::PI * ((f64::from(y) + 0.5) / 32. - 0.5)).sin_cos();
                for x in 0..63 {
                    let (sin, cos) =
                        (std::f64::consts::PI * ((f64::from(x) + 0.5) / 32. - 1.)).sin_cos();
                    let body = apply(&rotation, &[h * sin, down, h * cos]);
                    let z = if lens == 0 { body[2] } else { -body[2] };
                    // Away from the fixture's rim the owning eye must win.
                    if z >= -0.06 || z <= -0.3 {
                        let eye = if z >= -0.06 { lens } else { 1 - lens };
                        let expected = frame.sample(eye, body).unwrap().map(|v| v.round() as u8);
                        assert_eq!(prompt.get_pixel(x, y).0, expected);
                    }
                }
            }
            let view = RigView::Pinhole(0);
            let projected = s
                .rig_view(index, lens, &raw, view, 65, Some(&alpha), None, cancel)
                .unwrap();
            let plain = s
                .rig_view(index, lens, &raw, view, 65, None, None, cancel)
                .unwrap();
            assert_eq!(plain.rgb, projected.rgb);
            assert!(plain.mask.as_raw().iter().all(|&v| v == 255));
            for (x, y) in [(15, 8), (18, 50), (51, 30)] {
                let ray = normalize(&[f64::from(x) - 32., f64::from(y) - 32., 32.5]);
                let body = apply(&view.to_rig(lens).unwrap(), &ray);
                let expected = frame.sample(lens, body).unwrap().map(|c| c.round() as u8);
                assert_eq!(projected.rgb.get_pixel(x, y).0, expected);
                let [u, _, w] = apply(&transpose(&rotation), &body);
                let col = (u.atan2(w) / std::f64::consts::TAU + 0.5) * 256. - 0.5;
                if (0.0..=255.).contains(&col) {
                    assert_eq!(projected.mask.get_pixel(x, y)[0], col.round() as u8);
                }
            }
        }
    }
}

#[test]
fn rig_prompt_views_sample_full_resolution_and_only_fill_unseen_context() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join(FRONT);
    fs::write(&path, trailer(&x6(1, 0.033), &[], true)).unwrap();
    let s = open(&path, None).unwrap().prepare(1, 30., 3840).unwrap();
    // A small patch around the true sensor centre catches accidental sampling
    // in target-side coordinates. The rest of the front lens is valid black.
    let mut front = RgbImage::new(3840, 3840);
    let red = Rgb([190, 21, 4]);
    for y in 1904..1940 {
        for x in 1904..1940 {
            front.put_pixel(x, y, red);
        }
    }
    let back = RgbImage::from_raw(3840, 3840, vec![213; 3840 * 3840 * 3]).unwrap();
    let [a, b] = s
        .prompt_views(0, [&front, &back], 1024, &CancellationToken::new())
        .unwrap();
    for image in [&a, &b] {
        assert_eq!(image.dimensions(), (2048, 1024));
        assert_eq!(*image.get_pixel(1024, 512), red);
        for x in [0, 2047] {
            assert_eq!(image.get_pixel(x, 512).0, [213; 3]);
        }
    }
    for x in [512, 1536] {
        assert_eq!(a.get_pixel(x, 512).0, [0; 3]);
        assert_eq!(b.get_pixel(x, 512).0, [213; 3]);
    }
}

#[test]
fn rig_views_share_only_directions_and_preserve_native_overlap() {
    use image::{GrayImage, Luma};
    use insta360_stitch::math::IDENTITY;
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join(FRONT);
    fs::write(&path, trailer(&x6(1, 0.033), &[], true)).unwrap();
    let clip = open(&path, None).unwrap();
    assert_eq!(clip.tracks.map(|t| t.video_index), [1, 0]);
    assert_eq!(clip.centers_m, Some([[0.; 3], [0., 0., -0.033]]));
    let s = clip.prepare(2, 30., 64).unwrap();
    assert_eq!(s.erp_to_rig(1).unwrap(), IDENTITY);
    let cancel = CancellationToken::new();
    let alpha = GrayImage::from_fn(128, 64, |x, _| {
        Luma([if (32..96).contains(&x) { 170 } else { 80 }])
    });
    let keep = GrayImage::from_fn(128, 64, |x, _| Luma([if x == 0 { 0 } else { 255 }]));
    for (lens, color) in [Rgb([247, 3, 0]), Rgb([0, 9, 212])].into_iter().enumerate() {
        let raw = RgbImage::from_pixel(64, 64, color);
        let erp = s
            .rig_view(
                1,
                lens,
                &raw,
                RigView::Spherical,
                64,
                Some(&alpha),
                Some(&keep),
                &cancel,
            )
            .unwrap();
        assert_eq!(erp.rgb.dimensions(), (128, 64));
        assert_eq!(erp.mask.get_pixel(64, 32)[0], [170, 80][lens]);
        assert_eq!(erp.mask.get_pixel(0, 32)[0], 0);
        assert_eq!(erp.rgb.get_pixel(0, 32).0, [0; 3]);
        // Both lenses cover a strip beyond the nominal hemisphere; neither
        // side may receive pixels, gain or alignment from its neighbour.
        for x in [30, 64, 97] {
            assert_eq!(erp.rgb.get_pixel(x, 32), &color);
            assert!(erp.mask.get_pixel(x, 32)[0] > 0);
        }
        let fish = s
            .rig_view(
                0,
                lens,
                &raw,
                RigView::Fisheye,
                65,
                Some(&alpha),
                Some(&keep),
                &cancel,
            )
            .unwrap();
        assert_eq!(fish.rgb.dimensions(), (65, 65));
        assert_eq!(fish.mask.get_pixel(0, 0)[0], 0);
        assert_eq!(fish.rgb.get_pixel(32, 32), &color);
        assert_eq!(fish.mask.get_pixel(32, 32)[0], [170, 80][lens]);
        // Rear centre straddles the stabilized ERP meridian. A rejected
        // foreground neighbour must survive this wrap without being averaged.
        assert_eq!(
            fish.foreground.unwrap().get_pixel(32, 32)[0],
            [255, 0][lens]
        );
        for face in 0..5 {
            let pin = s
                .rig_view(
                    0,
                    lens,
                    &raw,
                    RigView::Pinhole(face),
                    33,
                    None,
                    None,
                    &cancel,
                )
                .unwrap();
            assert_eq!(pin.rgb.get_pixel(16, 16), &color);
            assert_eq!(pin.mask.get_pixel(16, 16)[0], 255);
            assert!(pin.foreground.is_none());
            assert_eq!(pin.mask.as_raw().contains(&0), face != 0);
            if face == 0 {
                for (x, y) in [(0, 32), (32, 0), (32, 32)] {
                    assert_eq!(pin.rgb.get_pixel(x, y), &color);
                }
            }
        }
    }
}

#[test]
fn rig_camera_bases_and_pixel_centres_match_export_intrinsics() {
    use insta360_stitch::math::{apply, mul, transpose, IDENTITY};
    for (face, forward) in [
        [0., 0., 1.],
        [0., -1., 0.],
        [0., 1., 0.],
        [-1., 0., 0.],
        [1., 0., 0.],
    ]
    .into_iter()
    .enumerate()
    {
        let view = RigView::Pinhole(face as u8);
        assert_eq!(view.intrinsics(128).unwrap(), [64.; 4]);
        for lens in 0..2 {
            let m = view.to_rig(lens).unwrap();
            assert_eq!(mul(&transpose(&m), &m), IDENTITY);
            let [x, y, z] = forward;
            assert_eq!(
                apply(&m, &[0., 0., 1.]),
                if lens == 0 { forward } else { [-x, y, -z] }
            );
        }
    }
    assert_eq!(
        RigView::Spherical.intrinsics(64).unwrap(),
        [128., 64., 64., 32.]
    );
    let [fx, fy, cx, cy] = RigView::Fisheye.intrinsics(64).unwrap();
    assert_eq!([fx, cx, cy], [fy, 32., 32.]);
    assert!((32. / fx - 100_f64.to_radians()).abs() < 1e-12);
}

#[test]
fn rig_refuses_missing_baseline_invalid_planes_and_cancelled_frames() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join(FRONT);
    let create = |base| {
        fs::write(&path, trailer(&x6(2, base), &[], true)).unwrap();
        open(&path, None).unwrap().prepare(1, 30., 32).unwrap()
    };
    let cancel = CancellationToken::new();
    let raw = RgbImage::new(32, 32);
    let view = RigView::Spherical;
    assert!(matches!(
        create(0.).rig_view(0, 0, &raw, view, 32, None, None, &cancel),
        Err(InsvError::Unsupported)
    ));
    let s = create(0.03);
    assert!(s.erp_to_rig(1).is_err());
    assert!(s.prompt_views(1, [&raw, &raw], 16, &cancel).is_err());
    assert!(s.prompt_views(0, [&raw, &raw], 33, &cancel).is_err());
    assert!(s.prompt_views(0, [&raw, &raw], 0, &cancel).is_err());
    assert!(s
        .prompt_views(0, [&raw, &RgbImage::new(16, 16)], 16, &cancel)
        .is_err());
    for (frame, lens, view, side) in [
        (1, 0, view, 32),
        (0, 2, view, 32),
        (0, 0, RigView::Pinhole(5), 32),
        (0, 0, view, 0),
    ] {
        assert!(s
            .rig_view(frame, lens, &raw, view, side, None, None, &cancel)
            .is_err());
    }
    let gray = image::GrayImage::new(32, 32);
    assert!(s
        .rig_view(0, 0, &raw, view, 32, None, Some(&gray), &cancel)
        .is_err());
    let a = image::GrayImage::new(64, 32);
    let b = image::GrayImage::new(32, 16);
    assert!(s
        .rig_view(0, 0, &raw, view, 32, Some(&a), Some(&b), &cancel)
        .is_err());
    cancel.cancel();
    assert!(matches!(
        s.prompt_views(0, [&raw, &raw], 16, &cancel),
        Err(InsvError::Cancelled)
    ));
    assert!(matches!(
        s.rig_view(0, 0, &raw, view, 32, None, None, &cancel),
        Err(InsvError::Cancelled)
    ));
}

fn cylinder(radius: f64) -> [RgbImage; 2] {
    // Independently invert the fixture's undistorted xi=2 projections.
    // Intersect each ray with a textured cylinder of known radius around z.
    let lens = |sign: f64| {
        RgbImage::from_fn(1000, 1000, |u, v| {
            let x = sign * (f64::from(u) - 500.);
            let y = f64::from(v) - 500.;
            let r = x.hypot(y) / 920.;
            if !(0.44..0.56).contains(&r) {
                return Rgb([0; 3]);
            }
            let theta = (2. * r / r.hypot(1.)).acos() - r.atan();
            let z = sign * (0.016 + radius * theta.tan());
            let a = y.atan2(x);
            let intensity = 128.
                + 45. * (264. * z + 79. * a).sin()
                + 38. * (109. * z - 243. * a).cos()
                + 36. * (411. * z - 101. * a).sin();
            Rgb([intensity as u8; 3])
        })
    };
    [lens(1.), lens(-1.)]
}

#[test]
fn unblended_stereo_recovers_a_known_metric_cylinder() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("test.insv");
    fs::write(&path, trailer(&x6(2, 0.032), &[], true)).unwrap();
    let stitcher = open(&path, None).unwrap().prepare(1, 30., 1000).unwrap();
    for radius in [1., 2.] {
        let [front, back] = cylinder(radius);
        let samples = stitcher
            .stereo(0, [&front, &back], &CancellationToken::new())
            .unwrap();
        let mut errors = samples
            .iter()
            .map(|p| (p.point_m[0].hypot(p.point_m[1]) / radius - 1.).abs())
            .collect::<Vec<_>>();
        errors.sort_unstable_by(f64::total_cmp);
        let n = errors.len();
        assert!(n >= 20, "{radius} m: {n} matches");
        let accurate = errors.iter().filter(|&&e| e < 0.1).count();
        let median = (errors[(n - 1) / 2] + errors[n / 2]) / 2.;
        let p90 = errors[(9 * n).div_ceil(10) - 1];
        eprintln!("cylinder radius={radius}m matches={n} within_10pct={accurate} absolute_relative_error median={median:.6} p90={p90:.6}");
        assert!(accurate * 10 >= n * 9, "{accurate}/{n}");
    }
}

#[test]
fn wrong_or_over_budget_target_never_wins_over_cpu_or_cancellation() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("test.insv");
    fs::write(&path, trailer(&x6(2, 0.032), &[], true)).unwrap();
    let mut stitcher = open(&path, None).unwrap().prepare(1, 30., 64).unwrap();
    let mut target = GpuTarget {
        binding: AdapterBinding {
            name: "test".into(),
            vendor_id: 4318,
            device_id: 123,
            kind: "DiscreteGpu".into(),
            backend: "Vulkan".into(),
            pci_bus_id: Some("0000:02:00.0".into()),
            registry_id: None,
        },
        physical: PhysicalAdapter {
            name: "test".into(),
            vendor_id: 4318,
            device_id: 123,
            luid: 1,
            pci_bus_id: "0000:01:00.0".into(),
            ..Default::default()
        },
        budget_bytes: 128 << 20,
    };
    let cancel = CancellationToken::new();
    let a = RgbImage::from_pixel(64, 64, Rgb([50, 100, 200]));
    let b = RgbImage::from_pixel(64, 64, Rgb([200, 100, 50]));
    let expected = stitcher.stitch(0, [&a, &b], &cancel).unwrap();
    assert!(!stitcher.bind_gpu(&target, &cancel).unwrap());
    assert!(!stitcher.uses_gpu());
    assert_eq!(expected, stitcher.stitch(0, [&a, &b], &cancel).unwrap());
    target.binding.pci_bus_id = Some(target.physical.pci_bus_id.clone());
    target.budget_bytes = 1;
    assert!(!stitcher.bind_gpu(&target, &cancel).unwrap());
    assert_eq!(expected, stitcher.stitch(0, [&a, &b], &cancel).unwrap());
    cancel.cancel();
    assert!(matches!(
        stitcher.bind_gpu(&target, &cancel),
        Err(InsvError::Cancelled)
    ));
    assert!(matches!(
        stitcher.stitch(0, [&a, &b], &cancel),
        Err(InsvError::Cancelled)
    ));
}

#[cfg(all(windows, feature = "insv-gpu"))]
#[test]
#[ignore = "Requires the explicitly named unique local Windows discrete GPU, no source video"]
fn native_gpu_stitches_two_lenses_and_discards_incomplete_bands() {
    use std::time::Instant;
    let name = std::env::var("OOOSPLAT_INSV_GPU_NAME").unwrap();
    let mut matches = ooo_splat_inference::windows_adapter::inventory()
        .unwrap()
        .into_iter()
        .filter(|gpu| gpu.name == name);
    let physical = matches.next().unwrap();
    assert!(matches.next().is_none());
    let target = GpuTarget {
        binding: AdapterBinding {
            name,
            vendor_id: physical.vendor_id,
            device_id: physical.device_id,
            kind: "DiscreteGpu".into(),
            backend: "Vulkan".into(),
            pci_bus_id: Some(physical.pci_bus_id.clone()),
            registry_id: None,
        },
        physical,
        budget_bytes: 128 << 20,
    };
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("test.insv");
    fs::write(&path, trailer(&x6(2, 0.032), &[], true)).unwrap();
    let clip = open(&path, None).unwrap();
    // Odd dimensions exercise RGB24 tail bytes and a partial last band.
    let side = 1025;
    let cpu = clip.prepare(2, 30., side).unwrap();
    let mut gpu = clip.prepare(2, 30., side).unwrap();
    let cancel = CancellationToken::new();
    let mut wrong = target.clone();
    wrong.physical.luid ^= 1;
    assert!(!gpu.bind_gpu(&wrong, &cancel).unwrap());
    let started = Instant::now();
    assert!(gpu.bind_gpu(&target, &cancel).unwrap());
    eprintln!("native GPU bound, setup={:?}", started.elapsed());
    let image = |seed: u32| {
        RgbImage::from_fn(side, side, |x, y| {
            Rgb([
                (x + 3 * y + seed) as u8,
                (x * y + seed) as u8,
                (x ^ y ^ seed) as u8,
            ])
        })
    };
    let (left, right) = (image(73), image(191));
    for (i, lenses) in [[&left, &right], [&right, &left]].into_iter().enumerate() {
        let start = Instant::now();
        let expected = cpu.stitch(i, lenses, &cancel).unwrap();
        let cpu_time = start.elapsed();
        let start = Instant::now();
        let result = gpu.stitch(i, lenses, &cancel).unwrap();
        let gpu_time = start.elapsed();
        assert!(gpu.uses_gpu());
        assert_eq!(result.dimensions(), expected.dimensions());
        let mut max = 0;
        let mut count = 0;
        let mut total = 0u64;
        for (a, b) in expected.as_raw().iter().zip(result.as_raw()) {
            let error = a.abs_diff(*b);
            max = max.max(error);
            count += usize::from(error != 0);
            total += u64::from(error);
        }
        let samples = result.as_raw().len();
        let mean = total as f64 / samples as f64;
        eprintln!("frame={i} ERP={}x{side} cpu={cpu_time:?} gpu={gpu_time:?} differing_channels={count}/{samples} max={max} mean={mean:.8}",side*2);
        assert!(max <= 1 && mean < 0.002);
        if i == 1 {
            // Do not reuse the previous image or publish a partly mapped image.
            gpu.gpu
                .lock()
                .unwrap()
                .as_mut()
                .unwrap()
                .interrupt_after_band = Some(CancellationToken::new());
            assert_eq!(gpu.stitch(i, lenses, &cancel).unwrap(), expected);
            assert!(!gpu.uses_gpu());
        }
    }
    assert!(gpu.bind_gpu(&target, &cancel).unwrap());
    gpu.gpu
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .interrupt_after_band = Some(cancel.clone());
    assert!(matches!(
        gpu.stitch(0, [&left, &right], &cancel),
        Err(InsvError::Cancelled)
    ));
}

#[test]
fn calibrated_triangulation_requires_distinct_forward_intersections() {
    let base = [0., 0., 0.032];
    let a = normalize(&[1., 0., -0.016]);
    let b = normalize(&[1., 0., 0.016]);
    let p = stereo::triangulate(base, [a, b]).unwrap();
    assert!((p[0] - 1.0).abs() < 1e-9);
    assert!(stereo::triangulate(base, [a, a]).is_none());
    assert!(stereo::triangulate(base, [b, a]).is_none());
    assert!(stereo::triangulate(base, [a, normalize(&[1., 0.04, 0.016])]).is_none());
}
