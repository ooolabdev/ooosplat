use super::*;
use clap::Parser;

#[derive(Parser)]
struct Export {
    #[command(flatten)]
    args: ExportArgs,
}

#[derive(Parser)]
struct Render {
    #[command(flatten)]
    args: RenderArgs,
}

const PROJECT: &str = "281c1527-7c59-4d9b-a8b5-518914c8a3e2";

#[test]
fn export_is_a_closed_set_of_project_operations() {
    for (format, expected) in [
        ("ply", ExportFormat::Ply),
        ("compressed-ply", ExportFormat::CompressedPly),
        ("compressed_ply", ExportFormat::CompressedPly),
        ("sog", ExportFormat::Sog),
        ("spz", ExportFormat::Spz),
    ] {
        let mut args =
            Export::try_parse_from(["export", "--project-id", PROJECT, "--format", format])
                .unwrap()
                .args;
        args.absolutize(Path::new("另一个 工作目录"));
        assert_eq!(args.format, expected);
        assert_eq!(args.project_id.to_string(), PROJECT);
        assert!(!args.accept_spz_adjustment);
        assert!(args.validate().is_ok());
        args.accept_spz_adjustment = true;
        assert_eq!(args.validate().is_ok(), expected == ExportFormat::Spz);
    }
    for format in ["png", "html", "../escape.ply", "command"] {
        assert!(
            Export::try_parse_from(["export", "--project-id", PROJECT, "--format", format])
                .is_err()
        );
    }
    for option in ["--input", "--output", "--command", "--engine"] {
        assert!(Export::try_parse_from([
            "export",
            "--project-id",
            PROJECT,
            "--format",
            "sog",
            option,
            "outside",
        ])
        .is_err());
    }
    for extra in ["path", "output", "command", "source", "executorId"] {
        let mut payload = json!({"projectId": PROJECT, "format": "ply"});
        payload[extra] = json!("outside");
        assert!(serde_json::from_value::<ExportArgs>(payload).is_err());
    }
}

fn camera() -> RenderArgs {
    Render::try_parse_from([
        "render",
        "--project-id",
        PROJECT,
        "--eye",
        "-1.25,2,3",
        "--target",
        "0,0,0",
    ])
    .unwrap()
    .args
}

#[test]
fn camera_round_trip_preserves_world_coordinates_and_dimensions() {
    let mut args = camera();
    args.absolutize(Path::new("unrelated"));
    let value = serde_json::to_value(&args).unwrap();
    let view = serde_json::from_value::<RenderArgs>(value.clone())
        .unwrap()
        .view()
        .unwrap();
    assert_eq!(view.eye, [-1.25, 2., 3.]);
    assert_eq!(view.target, [0.; 3]);
    assert_eq!(view.up, [0., 1., 0.]);
    assert_eq!((view.fov, view.width, view.height), (60., 1280, 720));
    assert_eq!(value["projectId"], PROJECT);
    let mut injected = value;
    injected["output"] = json!("unsafe.png");
    assert!(serde_json::from_value::<RenderArgs>(injected).is_err());
}

#[test]
fn invalid_camera_never_reaches_a_renderer() {
    for value in ["1", "1,2", "0,0,0,0", "inf,0,0", "0,NaN,0", "0,,0", "1,2,x"] {
        assert!(vector(value).is_err());
    }
    for invalid in ["NaN", "180", "0", "-30", "inf"] {
        assert!(fov(invalid).is_err());
    }
    let args = camera();
    for bad in [
        RenderArgs {
            eye: args.target,
            ..args.clone()
        },
        RenderArgs {
            up: args.eye,
            ..args.clone()
        },
        RenderArgs {
            up: [0.; 3],
            ..args.clone()
        },
        RenderArgs {
            fov: f32::NAN,
            ..args.clone()
        },
        RenderArgs {
            width: 0,
            ..args.clone()
        },
        RenderArgs {
            height: 4097,
            ..args.clone()
        },
        RenderArgs {
            target: [0., 0., f32::INFINITY],
            ..args.clone()
        },
    ] {
        assert_eq!(bad.view().unwrap_err().code, "INVALID_ARGUMENT");
    }
}
