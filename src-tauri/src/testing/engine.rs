use super::*;
use crate::process::{
    ProcessObserver, ProcessOutput, ProcessSpec, ProcessStream, ProcessTermination, ProcessUpdate,
};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
use std::{ffi::OsString, io::Write};
use tokio_util::sync::CancellationToken;

fn clock_ms() -> u64 {
    static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
    START.elapsed().as_millis() as u64
}

pub(super) fn argument<'a>(args: &'a [String], key: &str) -> Result<&'a str> {
    args.iter()
        .position(|s| s == key)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
        .ok_or_else(|| invalid(format!("missing {key}")))
}

fn locked_bundled_brush_quant16_m8(
    enabled: bool,
    legacy: bool,
    manifest: &Value,
    actual_sha256: &str,
) -> bool {
    if !enabled
        || legacy
        || actual_sha256.len() != 64
        || !actual_sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return false;
    }
    let Some(entries) = manifest["engines"].as_array() else {
        return false;
    };
    let mut brushes = entries.iter().filter(|entry| entry["name"] == "Brush");
    let Some(brush) = brushes.next() else {
        return false;
    };
    brushes.next().is_none()
        && brush["target"] == "x86_64-pc-windows-msvc"
        && brush["version"] == "1.3.0"
        && brush["releaseTag"] == "ooo-v1.3.0"
        && brush["runtimeBinarySha256"]
            .as_str()
            .is_some_and(|digest| digest.eq_ignore_ascii_case(actual_sha256))
}

fn brush_supports_quant16_m8(h: &Harness, executable: &Path) -> Result<bool> {
    let scenario = &h.scenario;
    if scenario.legacy_brush || !scenario.geometry_bundled {
        return Ok(!scenario.legacy_brush);
    }
    if !scenario.bundled_brush_quant16_m8 {
        return Ok(false);
    }
    // Authenticate the copied executable against the app lock, independently of resources.json.
    let manifest = serde_json::from_str(include_str!("../../../engines/manifest.json"))?;
    let actual_sha256 = ooo_splat_inference::sha256(executable).map_err(invalid)?;
    Ok(locked_bundled_brush_quant16_m8(
        scenario.bundled_brush_quant16_m8,
        scenario.legacy_brush,
        &manifest,
        &actual_sha256,
    ))
}

fn brush_dataset(args: &[String]) -> Result<&str> {
    let mut positional = None;
    let mut n = 0;
    while n < args.len() {
        if args[n] == "--foreground-masks" {
            n += 1;
        } else if args[n].starts_with("--") {
            n += 2;
        } else {
            if positional.replace(args[n].as_str()).is_some() {
                return Err(invalid("multiple Brush datasets"));
            }
            n += 1;
        }
    }
    positional.ok_or_else(|| invalid("missing Brush dataset"))
}
fn fixture<'a>(h: &'a Harness, path: &str) -> Result<&'a InputFixture> {
    let path = safe_path(&h.root, Path::new(path))?;
    h.scenario
        .inputs
        .iter()
        .find(|i| i.kind == "video" && h.root.join("fixtures").join(&i.name) == path)
        .ok_or_else(|| invalid("undeclared video input"))
}

const SELECTION_SCRIPTS: [&str; 3] = ["-/filter:v", "-filter_script:v", "-filter_complex_script"];

pub(super) fn operation(spec: &ProcessSpec) -> Result<(String, String)> {
    let name = spec
        .executable
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let args = spec
        .args
        .iter()
        .map(|s| s.to_string_lossy())
        .collect::<Vec<_>>();
    let engine = if name.starts_with("ffprobe") {
        "ffprobe"
    } else if name.starts_with("ffmpeg") {
        "ffmpeg"
    } else if name.starts_with("colmap") {
        "colmap"
    } else if name.starts_with("brush_app") {
        "brush"
    } else if name.starts_with("ooo-splat-inference") {
        if args
            .first()
            .is_some_and(|a| a == "--geometry-request" || a == "--geometry-capability")
        {
            "geometry"
        } else {
            "inference"
        }
    } else {
        return Err(invalid(format!("undeclared executable {name}")));
    };
    let op = if args
        .iter()
        .any(|a| a == "-h" || a == "--help" || a == "-version")
    {
        "help".into()
    } else {
        match engine {
            "ffprobe" => if args.iter().any(|a| a == "-show_frames") {
                "timestamps"
            } else {
                "probe"
            }
            .into(),
            // A mask selection also caps its output with -frames:v, even
            // when a single selected frame is written to a PNG sequence.
            "ffmpeg" => if args.iter().any(|a| a == "-frames:v")
                && !args.iter().any(|a| SELECTION_SCRIPTS.contains(&a.as_ref()))
            {
                "preview"
            } else {
                "extract"
            }
            .into(),
            "brush" => "train".into(),
            "inference" if args.first().is_some_and(|a| a == "--probe-webgpu") => "probe".into(),
            "inference" => "predict".into(),
            "geometry" if args.first().is_some_and(|a| a == "--geometry-capability") => {
                "pair".into()
            }
            "geometry" => {
                let path = args
                    .get(1)
                    .ok_or_else(|| invalid("missing compute request"))?;
                let path = safe_path(&host()?.root, Path::new(path.as_ref()))?;
                ooo_splat_inference::geometry_job::Request::read(&path)
                    .map_err(invalid)?
                    .operation
                    .name()
                    .into()
            }
            _ => args
                .first()
                .ok_or_else(|| invalid("empty COLMAP command"))?
                .to_string(),
        }
    };
    let capability = matches!(engine, "inference" | "geometry")
        && args
            .get(1)
            .is_some_and(|p| is_capability_path(Path::new(p.as_ref())));
    Ok((
        engine.into(),
        if capability {
            format!("check-{op}")
        } else {
            op
        },
    ))
}

pub(super) fn is_capability_path(path: &Path) -> bool {
    path.components().any(|part| {
        part.as_os_str()
            .to_string_lossy()
            .starts_with("geometry-capability-")
    })
}
fn emit(spec: &ProcessSpec, lifecycle: &Option<ProcessObserver>, event: ProcessUpdate, both: bool) {
    super::lifecycle::observe_process(spec, &event);
    if both {
        if let Some(o) = lifecycle {
            o(event.clone());
        }
    }
    if let Some(o) = &spec.observer {
        o(event);
    }
}
fn help() -> String {
    format!("COLMAP 4.2.1 (Commit {})\n--FeatureExtraction.use_gpu\n--FeatureExtraction.gpu_index\n--FeatureMatching.use_gpu\n--FeatureMatching.gpu_index\n--Mapper.ba_local_backend\n--Mapper.ba_global_backend\n--Mapper.ba_global_gpu_index\n",crate::engines::colmap::LOCKED_COMMIT)
}

// Independent adapter grammar. An unmodelled option must never be silently
// accepted as though the simulated engine had honoured it.
fn validate_arguments(engine: &str, operation: &str, args: &[String]) -> Result<()> {
    let operation = operation.strip_prefix("check-").unwrap_or(operation);
    let rgba =
        engine == "ffmpeg" && operation == "extract" && args.iter().any(|a| a == "-/filter:v");
    let allowed = match (engine, operation) {
        ("colmap", "help") => "-h --help -version",
        ("brush", "help") => "--help",
        ("inference", "probe") => "--probe-webgpu",
        ("inference", "predict") => "--request",
        ("geometry", "free_space" | "votes") => "--geometry-request",
        ("geometry", "pair") => "--geometry-capability",
        ("colmap", "image_undistorter") => "--image_path --input_path --output_path --output_type --copy_policy --max_image_size --max_scale",
        ("colmap", "feature_extractor") => "--database_path --image_path --image_list_path --FeatureExtraction.gpu_index --FeatureExtraction.max_image_size --FeatureExtraction.use_gpu --ImageReader.camera_model --ImageReader.camera_params --ImageReader.existing_camera_id --ImageReader.mask_path --ImageReader.single_camera --SiftExtraction.max_num_features",
        ("colmap", "mapper" | "pose_prior_mapper") => "--database_path --image_path --input_path --output_path --Mapper.ba_global_backend --Mapper.ba_local_backend --Mapper.ba_global_gpu_index --Mapper.ba_global_frames_ratio --Mapper.ba_global_points_ratio --Mapper.ba_refine_focal_length --Mapper.ba_refine_principal_point --Mapper.ba_refine_extra_params --Mapper.constant_camera_list_path --Mapper.fix_existing_frames --Mapper.image_list_path --Mapper.init_image_id1 --Mapper.init_max_forward_motion --Mapper.init_min_tri_angle --Mapper.multiple_models --Mapper.random_seed --Mapper.tri_ignore_two_view_tracks",
        ("colmap", "matches_importer") => "--database_path --match_list_path --match_type --FeatureMatching.gpu_index --FeatureMatching.use_gpu",
        ("colmap", "exhaustive_matcher") => "--database_path --FeatureMatching.gpu_index --FeatureMatching.use_gpu",
        ("colmap", "sequential_matcher") => "--database_path --FeatureMatching.gpu_index --FeatureMatching.use_gpu --SequentialMatching.loop_detection --SequentialMatching.loop_detection_num_images --SequentialMatching.loop_detection_period --SequentialMatching.overlap --SequentialMatching.vocab_tree_path",
        ("colmap", "vocab_tree_matcher") => "--database_path --FeatureMatching.gpu_index --FeatureMatching.use_gpu --VocabTreeMatching.vocab_tree_path --VocabTreeMatching.num_images",
        ("colmap", "vocab_tree_retriever") => "--database_image_list_path --database_path --num_checks --num_images --num_images_after_verification --num_neighbors --query_image_list_path --vocab_tree_path",
        ("brush", "train") => "--export-every --export-name --export-path --growth-grad-threshold --growth-select-fraction --growth-start-iter --growth-stop-iter --max-resolution --max-splats --refine-every --sh-degree --sh-storage --total-train-iters --max-scene-batch-cache-size --alpha-mode --lr-mean --lr-mean-end --lr-coeffs-dc --lr-opac --lr-scale --lr-rotation --mean-noise-weight --geometry-supervision --geometry-orientation --geometry-free-space --geometry-depth-distortion --geometry-orientation-weight --geometry-free-space-weight --geometry-depth-distortion-weight --foreground-masks",
        ("ffprobe", "probe") => "-v -of -select_streams -show_entries -show_frames -show_format -show_streams",
        ("ffprobe", "timestamps") => "-v -of -select_streams -show_entries -show_frames -show_format -show_streams -threads:v",
        ("ffmpeg", "preview") => "-v -i -frames:v -vf -q:v",
        ("ffmpeg", "extract") if rgba => "-hide_banner -nostdin -nostats -y -copyts -i -map -/filter:v -frames:v -c:v -pix_fmt -fps_mode -stats_enc_pre -stats_enc_pre_fmt -start_number -progress",
        ("ffmpeg", "extract") => "-filter_script:v -filter_complex_script -fps_mode -hide_banner -i -nostats -nostdin -progress -q:v -start_number -stats_enc_pre -stats_enc_pre_fmt -y -map -c:v -pix_fmt -copyts",
        _ => return Err(invalid("unmodelled argument grammar")),
    };
    let switches = [
        "-h",
        "--help",
        "-version",
        "-show_frames",
        "-show_format",
        "-show_streams",
        "-hide_banner",
        "-nostats",
        "-nostdin",
        "-y",
        "-copyts",
        "--foreground-masks",
    ];
    let mut seen = BTreeSet::new();
    let split_alpha = engine == "ffmpeg" && args.iter().any(|a| a == "-filter_complex_script");
    let mut positionals = 0;
    let mut last_positional = None;
    let mut index = usize::from(engine == "colmap");
    // COLMAP's top-level -h has no command prefix.
    if engine == "colmap" && args.first().is_some_and(|a| a.starts_with('-')) {
        index = 0;
    }
    while index < args.len() {
        let flag = &args[index];
        if !flag.starts_with('-') {
            positionals += 1;
            last_positional = Some(index);
            // Only the legacy alpha graph has a second output option scope.
            if split_alpha {
                seen.clear();
            }
            index += 1;
            continue;
        }
        if !allowed.split_whitespace().any(|known| known == flag) || !seen.insert(flag.as_str()) {
            return Err(invalid(format!(
                "unknown or duplicate {engine}:{operation} argument {flag}"
            )));
        }
        index += 1;
        if !switches.contains(&flag.as_str()) {
            if args.get(index).is_none_or(|value| {
                value.starts_with('-')
                    && !(flag == "--max_image_size"
                        && value == "-1"
                        && operation == "image_undistorter")
            }) {
                return Err(invalid(format!("missing value for {flag}")));
            }
            index += 1;
        }
    }
    let maximum = match engine {
        "colmap" => 0,
        "ffmpeg" if split_alpha => 2,
        _ => 1,
    };
    if positionals > maximum {
        return Err(invalid("unexpected positional engine argument"));
    }
    if engine == "ffmpeg" {
        if argument(args, "-i")?.is_empty() {
            return Err(invalid("missing FFmpeg input"));
        }
        let output = last_positional.ok_or_else(|| invalid("missing FFmpeg output"))?;
        if operation == "preview" {
            if output + 1 != args.len()
                || argument(args, "-v")? != "error"
                || argument(args, "-frames:v")? != "1"
                || argument(args, "-vf")? != "scale=640:-2"
                || argument(args, "-q:v")? != "4"
                || !args[output].ends_with(".jpg")
            {
                return Err(invalid("unexpected FFmpeg preview"));
            }
        } else if args
            .iter()
            .filter(|a| SELECTION_SCRIPTS.contains(&a.as_str()))
            .count()
            != 1
        {
            return Err(invalid("expected exactly one FFmpeg selection script"));
        }
        if rgba {
            let count = argument(args, "-frames:v")?;
            if !seen.contains("-copyts")
                || argument(args, "-map")? != "0:v:0"
                || !count.bytes().all(|b| b.is_ascii_digit())
                || !count.parse::<usize>().is_ok_and(|n| n > 0)
                || argument(args, "-c:v")? != "png"
                || argument(args, "-pix_fmt")? != "rgba"
                || argument(args, "-fps_mode")? != "passthrough"
                || argument(args, "-stats_enc_pre")?.is_empty()
                || argument(args, "-stats_enc_pre_fmt")? != "{n}\t{ni}\t{ptsi}\t{tbi}"
                || argument(args, "-start_number")? != "1"
                || Path::new(&args[output])
                    .file_name()
                    .is_none_or(|name| name != "frame_%06d.png")
                || args[output + 1..] != ["-progress", "pipe:1"]
            {
                return Err(invalid("unexpected FFmpeg RGBA frame selection"));
            }
        }
    }
    if engine == "ffprobe"
        && operation == "timestamps"
        && (!seen.contains("-show_frames")
            || !last_positional.is_some_and(|index| index + 1 == args.len()))
    {
        return Err(invalid(
            "ffprobe timestamps require -show_frames and a final input",
        ));
    }
    if seen.contains("--sh-storage") && argument(args, "--sh-storage")? != "quant16-m8" {
        return Err(invalid("unsupported Brush storage"));
    }
    if seen.contains("-threads:v") {
        let value = argument(args, "-threads:v")?;
        if !value.bytes().all(|byte| byte.is_ascii_digit())
            || !value
                .parse::<u8>()
                .is_ok_and(|threads| (2..=8).contains(&threads))
        {
            return Err(invalid(
                "ffprobe decoder threads must be a decimal integer from 2 to 8",
            ));
        }
        let non_frame_entries = seen.contains("-show_entries")
            && argument(args, "-show_entries")?.split(':').any(|entry| {
                let section = entry.split_once('=').map_or(entry, |(name, _)| name);
                !section.is_empty() && section != "frame" && !section.starts_with("frame_")
            });
        if seen.contains("-show_format") || seen.contains("-show_streams") || non_frame_entries {
            return Err(invalid(
                "ffprobe decoder threads are only modelled for frame timestamps",
            ));
        }
    }
    Ok(())
}

pub async fn execute(
    spec: ProcessSpec,
    environment: &[(OsString, OsString)],
    lifecycle: Option<ProcessObserver>,
    cancel: CancellationToken,
    complete_limit: Option<usize>,
) -> Result<ProcessOutput> {
    let h = host()?;
    safe_path(&h.root, &spec.executable)?;
    if let Some(p) = &spec.working_directory {
        safe_path(&h.root, p)?;
    }
    if let Some(p) = &spec.log_path {
        safe_path(&h.root, p)?;
    }
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    let (engine, operation) = operation(&spec)?;
    let brush_adapter = if engine == "brush" && operation == "train" {
        Some(environment_device(h, environment)?)
    } else {
        None
    };
    let args = spec
        .args
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    validate_arguments(&engine, &operation, &args)?;
    if !h
        .scenario
        .allowed_operations
        .contains(&format!("{engine}:{operation}"))
    {
        return Err(invalid(format!(
            "undeclared operation {engine}:{operation}"
        )));
    }
    // Validate all explicit paths before the fixture implementation can create
    // anything. Dataset paths are positional on Brush, output paths on FFmpeg.
    for key in [
        "--database_path",
        "--image_path",
        "--output_path",
        "--input_path",
        "--image_list_path",
        "--match_list_path",
        "--Mapper.image_list_path",
        "--Mapper.constant_camera_list_path",
        "--database_image_list_path",
        "--query_image_list_path",
        "--vocab_tree_path",
        "--export-path",
        "--request",
        "--probe-webgpu",
        "--geometry-capability",
        "-i",
        "-/filter:v",
        "-filter_script:v",
        "-filter_complex_script",
        "-stats_enc_pre",
    ] {
        for (i, arg) in args.iter().enumerate() {
            if arg == key {
                let p = args
                    .get(i + 1)
                    .ok_or_else(|| invalid("missing path argument"))?;
                safe_path(&h.root, Path::new(p))?;
            }
        }
    }
    let brush_quant16_m8 = engine == "brush" && brush_supports_quant16_m8(h, &spec.executable)?;
    if engine == "brush" && operation == "train" {
        let quantized = args.iter().any(|a| a == "--sh-storage");
        let tiles: Vec<_> = environment
            .iter()
            .filter(|(k, _)| k == "BRUSH_TILE_SORT_BUDGET_MIB")
            .collect();
        if quantized {
            if !brush_quant16_m8 || tiles.len() != 1 || tiles[0].1 != "32" {
                return Err(invalid(
                    "Brush storage and tile budget do not match the runtime",
                ));
            }
        } else if !tiles.is_empty() {
            return Err(invalid("Unexpected tile budget for FP32 Brush"));
        }
        let dataset = safe_path(&h.root, Path::new(brush_dataset(&args)?))?;
        let actual = crate::pipeline::material_masks::foreground_inventory(
            &dataset.join("foreground_masks"),
            &dataset.join("images"),
            &cancel,
        )?;
        if actual.is_empty() == args.iter().any(|arg| arg == "--foreground-masks")
            || (!actual.is_empty() && args.iter().any(|arg| arg == "--alpha-mode"))
        {
            return Err(invalid("independent fixture check: strict foreground flag does not match the actual dataset"));
        }
    }
    let mut init_files: Vec<String> = if engine == "brush" && operation == "train" {
        std::fs::read_dir(brush_dataset(&args)?)?
            .map(|e| e.map_err(SplatError::from))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .filter(|e| e.path().extension().is_some_and(|s| s == "ply"))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect()
    } else {
        Vec::new()
    };
    init_files.sort();
    let init_sha256 = init_files
        .iter()
        .map(|name| {
            let path = Path::new(brush_dataset(&args)?).join(name);
            safe_path(&h.root, &path)?;
            if path.metadata()?.len() > 4 * 1024 * 1024 {
                return Err(invalid("initialization fixture exceeds 4 MiB"));
            }
            Ok((
                name.clone(),
                format!("{:x}", Sha256::digest(std::fs::read(path)?)),
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    let scope = lifecycle::process_scope(&args, spec.working_directory.as_deref());
    let mut input_lists = std::collections::BTreeMap::new();
    for key in [
        "--image_list_path",
        "--match_list_path",
        "--database_image_list_path",
        "--query_image_list_path",
        "--Mapper.image_list_path",
        "--Mapper.constant_camera_list_path",
    ] {
        if let Ok(path) = argument(&args, key) {
            if std::fs::metadata(path)?.len() > 16 * 1024 * 1024 {
                return Err(invalid("input list exceeds fixture budget"));
            }
            input_lists.insert(
                key.to_owned(),
                std::fs::read_to_string(path)?
                    .lines()
                    .map(str::to_owned)
                    .collect(),
            );
        }
    }
    let (sequence, fault) = {
        let mut calls = h.calls.lock().unwrap();
        let fault = h
            .scenario
            .faults
            .iter()
            .find(|f| {
                f.operation == format!("{engine}:{operation}")
                    && f.task.is_none_or(|n| n == scope.task_ordinal)
                    && f.source.as_ref().is_none_or(|s| {
                        scope.source_name.as_ref() == Some(s) || scope.source_id.as_ref() == Some(s)
                    })
                    && f.occurrence
                        == calls
                            .iter()
                            .filter(|c| {
                                c.engine == engine
                                    && c.operation == operation
                                    && f.task.is_none_or(|n| c.scope.task_ordinal == n)
                                    && f.source.as_ref().is_none_or(|s| {
                                        c.scope.source_name.as_ref() == Some(s)
                                            || c.scope.source_id.as_ref() == Some(s)
                                    })
                            })
                            .count()
                            + 1
            })
            .cloned();
        let sequence = calls.len() + 1;
        if sequence > 4096 {
            return Err(invalid("scenario invocation budget exceeded"));
        }
        calls.push(Invocation {
            sequence,
            engine: engine.clone(),
            operation: operation.clone(),
            args: args.clone(),
            environment: environment
                .iter()
                .filter(|(k, _)| {
                    matches!(
                        k.to_str(),
                        Some(
                            "CUBECL_WGPU_DEFAULT_DEVICE"
                                | "BRUSH_TILE_SORT_BUDGET_MIB"
                                | "DISABLE_LAYER_AMD_SWITCHABLE_GRAPHICS_1"
                                | "RUST_LOG"
                                | "RUST_BACKTRACE"
                        )
                    )
                })
                .map(|(k, v)| {
                    (
                        k.to_string_lossy().into_owned(),
                        v.to_string_lossy().into_owned(),
                    )
                })
                .collect(),
            working_directory: spec.working_directory.clone(),
            log_path: spec.log_path.clone(),
            outcome: "running".into(),
            dataset_init_files: init_files,
            dataset_init_sha256: init_sha256,
            run_id: None,
            pipeline_operation: None,
            scope: scope.clone(),
            input_lists,
            capability_request: if operation == "check-pair" {
                Some(serde_json::Value::Array(
                    args[1..]
                        .iter()
                        .map(|arg| {
                            let path = safe_path(&h.root, Path::new(arg))?;
                            Ok(serde_json::from_slice(&std::fs::read(path)?)?)
                        })
                        .collect::<Result<Vec<_>>>()?,
                ))
            } else if operation.starts_with("check-") {
                let path = safe_path(
                    &h.root,
                    Path::new(
                        args.get(1)
                            .ok_or_else(|| invalid("missing capability request"))?,
                    ),
                )?;
                Some(serde_json::from_slice(&std::fs::read(path)?)?)
            } else {
                None
            },
            gpu_proof: Vec::new(),
            started_at_ms: (engine == "inference"
                && operation.starts_with("check-")
                && fault.as_ref().is_some_and(|fault| {
                    fault.gate.is_some()
                        || fault.cpu_preflight_ms.is_some()
                        || fault.gpu_probe_ms.is_some()
                }))
            .then(clock_ms),
            finished_at_ms: None,
            exit_code: None,
            webgpu_incompatible: None,
        });
        save_evidence(&h.root.join("invocations.json"), &*calls)?;
        (sequence, fault)
    };
    emit(
        &spec,
        &lifecycle,
        ProcessUpdate::Started {
            process_id: 1_000_000 + sequence as u32,
        },
        false,
    );
    save_evidence(&h.root.join("invocations.json"), &*h.calls.lock().unwrap())?;
    // The real Started observer supplies the current operation and source.
    let scope = h.calls.lock().unwrap()[sequence - 1].scope.clone();
    lifecycle::at_scope(
        scope.clone(),
        &format!("{engine}:{operation}"),
        "entered",
        json!({"sequence":sequence}),
    )
    .await?;
    let gaussian_tag = scope.task_ordinal as u32 * 1000
        + h.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| {
                c.engine == "brush" && c.operation == "train" && c.scope.task_id == scope.task_id
            })
            .count() as u32;
    emit(
        &spec,
        &lifecycle,
        ProcessUpdate::Resources(crate::process::resources::ProcessResources {
            process_id: 1_000_000 + sequence as u32,
            sampled_at: chrono::Utc::now(),
            cpu_percent: Some(0.),
            memory_bytes: Some(1_048_576),
            gpus: vec![],
            gpu_status: "e2e-simulated".into(),
        }),
        false,
    );
    let mut log = if let Some(path) = &spec.log_path {
        std::fs::create_dir_all(path.parent().unwrap())?;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)?;
        emit(
            &spec,
            &lifecycle,
            ProcessUpdate::LogOpened {
                path: path.clone(),
                offset: file.metadata()?.len(),
            },
            true,
        );
        writeln!(
            file,
            "E2E simulated {engine}:{operation}\narguments: {}",
            args.join(" ")
        )?;
        Some(file)
    } else {
        None
    };
    let result=async {
        if fault.as_ref().is_some_and(|fault| fault.cpu_preflight_ms.is_some()) {
            let cpu = h.calls.lock().unwrap()[sequence - 1].capability_request.as_ref()
                .is_some_and(|request| request["device"]["kind"] == "cpu");
            if !cpu { return Err(invalid("timed capability fixture requires actual CPU inference")); }
        }
        if let Some(millis) = fault.as_ref().and_then(|fault| fault.cpu_preflight_ms.or(fault.gpu_probe_ms)) {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(millis)) => {},
                _ = cancel.cancelled() => return Err(SplatError::Cancelled),
            }
        }
        if let Some(iteration) = fault.as_ref().and_then(|f| f.training_iteration) {
            if engine != "brush" || operation != "train" {
                return Err(invalid("training iteration fixture requires Brush training"));
            }
            let total = argument(&args, "--total-train-iters")?.parse::<u64>()
                .map_err(|_| invalid("invalid training iteration total"))?;
            if !(1..=total).contains(&iteration) {
                return Err(invalid("training iteration fixture outside recipe"));
            }
            let line = format!("Training progress: iteration={iteration} total={total} elapsed_secs=2 lod=0");
            if let Some(file) = &mut log { writeln!(file, "{line}")?; }
            emit(&spec, &lifecycle, ProcessUpdate::Line { stream: ProcessStream::Stdout, line }, false);
        }
        if let Some(gate)=fault.as_ref().and_then(|f|f.gate.as_ref()) {
            h.pending.lock().unwrap().insert(gate.clone());
            loop {
                let changed=h.changed.notified();
                if h.released.lock().unwrap().contains(gate){break;}
                tokio::select!{ _=changed=>{},_=cancel.cancelled()=>{h.pending.lock().unwrap().remove(gate);return Err(SplatError::Cancelled);} }
            }
            h.pending.lock().unwrap().remove(gate);
        }
        let outcome=fault.as_ref().map(|f|f.outcome.as_str()).unwrap_or("success");
        if outcome=="io" {return Err(SplatError::Io(std::io::Error::from_raw_os_error(5)));}
        let mut code=0;
        let mut stderr=String::new();
        let stage = operation.strip_prefix("check-").unwrap_or(&operation);
        let mut stdout=match outcome {
            _ if engine == "inference" && stage == "probe" => {
                let result = artifacts::probe_adapter(h, &args, outcome)?;
                code = result.0; stderr = result.2; result.1
            },
            "success" if engine == "inference" && stage == "predict" => {
                let result = artifacts::geometry_maps(h, &args)?;
                code = result.0; stderr = result.2; result.1
            },
            "native_failed" if engine == "inference" && stage == "predict" => {
                let request: ooo_splat_inference::Request = serde_json::from_slice(&std::fs::read(argument(&args, "--request")?)?)?;
                code=1; stderr="inference_failed: ORT dispatch failed\n".into();
                format!("{}\n", json!({"event":"mogeNative","version":1,"jobId":request.job_id,"device":request.device,"stage":"prediction","phase":"failed"}))
            },
            "geometry_incompatible" | "geometry_oom" if engine=="geometry" => {
                use ooo_splat_inference::geometry_job as job;
                let path=safe_path(&h.root,Path::new(argument(&args,if stage=="pair" {"--geometry-capability"} else {"--geometry-request"})?))?;
                let request=job::Request::read(&path).map_err(invalid)?;
                let reason=if outcome=="geometry_oom" {job::Fallback::AllocationOom} else {job::Fallback::AdapterUnavailable};
                code=job::FALLBACK_EXIT;
                stderr=format!("{}\n",json!({"event":"geometryFallback","version":job::VERSION,"jobId":request.job_id,"reason":reason}));
                String::new()
            },
            "webgpu_incompatible" | "io_then_incompatible" if engine=="inference" && stage=="predict" => {
                let path=safe_path(&h.root,Path::new(argument(&args,"--request")?))?;
                let req:ooo_splat_inference::Request=serde_json::from_reader(std::fs::File::open(path)?)?;
                if !artifacts::matches_fixture_gpu(h, &req) { return Err(invalid("expected the qualified Dawn adapter")); }
                code=ooo_splat_inference::GPU_INCOMPATIBLE_EXIT;
                if outcome == "io_then_incompatible" { stderr.push_str("failed to open inference output: access is denied\n"); }
                stderr.push_str("{\"event\":\"webgpuIncompatible\",\"reason\":\"no_gpu_compute\"}\n");String::new()
            },
            "geometry"=>{code=1;stderr="No good initial image pair found.\nFailed to create any sparse model\n".into();String::new()},
            "mapper_bad_pair" if engine == "colmap" && operation == "mapper" => {
                code = 1;
                stderr = "Finding good initial image pair\nRegistering initial image pair #1 and #2\nGlobal bundle adjustment\nDiscarding reconstruction due to bad initial pair\nFailed to create any sparse model\n".into();
                String::new()
            },
            _ if engine == "colmap" && operation == "mapper" && outcome.starts_with("mapper_") => {
                use artifacts::MapperOutput;
                let fixture = match outcome {
                    "mapper_rejected_success" => MapperOutput::RejectedIntrinsics,
                    "mapper_empty_then_valid" => MapperOutput::EmptyThenValid,
                    "mapper_empty_only" => MapperOutput::EmptyOnly,
                    "mapper_dangling_empty" => MapperOutput::DanglingEmpty,
                    "mapper_broken_nonempty" => MapperOutput::BrokenNonempty,
                    _ => return Err(invalid(format!("unknown Mapper fixture {outcome}"))),
                };
                artifacts::mapper_fixture(&args, &scope, fixture)?
            },
            "truncated_matrix" | "damaged_prior_group" if engine == "colmap" => {
                artifacts::truncated_matrix(&args, outcome == "damaged_prior_group")?
            },
            "disconnected_matches" if engine == "colmap" && matches!(operation.as_str(), "sequential_matcher" | "exhaustive_matcher") => artifacts::disconnected_matches(&args)?,
            "oom" | "oom_unknown" | "oom_legacy" if engine=="brush" && operation=="train" => {
                code=1; stderr="GPU out of memory: failed to allocate device memory\n".into();
                match outcome {
                    "oom" => stderr.push_str("Training failed: stage=refine iteration=200 confirmed_splats=1000 target_splats=1500\n"),
                    "oom_unknown" => stderr.push_str("Training failed: stage=refine iteration=200 confirmed_splats=unknown target_splats=1500\n"),
                    _ => {}
                }
                "Refine iter 180, 900 splats.\nTraining splats: stage=refine iteration=200 confirmed_splats=980 target_splats=1500\n".into()
            },
            "export"=>{stderr=format!("Export at iteration {} failed: Export failed: final.ply.tmp: native storage error (os error 112)\n",argument(&args,"--total-train-iters")?);String::new()},
            "zero"=>{
                let path=PathBuf::from(argument(&args,"--export-path")?).join(argument(&args,"--export-name")?);
                safe_path(&h.root,&path)?;artifacts::gaussian(&path,0)?;String::new()
            },
            "crash"=>{code = 0xC0000005_u32 as i32;stderr="engine process terminated abnormally\n".into();String::new()},
            "success" => success(h, &engine, stage, &args, fault.as_ref(), (&scope, gaussian_tag), brush_quant16_m8)?,
            _=>return Err(invalid(format!("unknown fault outcome {outcome}"))),
        };
        lifecycle::at_scope(scope.clone(), &format!("{engine}:{operation}"), "written", json!({"sequence":sequence})).await?;
        if let Some(adapter) = brush_adapter {
            stdout=format!("Created wgpu compute server on device AdapterInfo {{ name: {:?}, vendor: {}, device: {}, device_type: {}, driver: \"E2E fixture\", backend: Vulkan, device_pci_bus_id: {:?} }}\n{stdout}",
                adapter.name, adapter.vendor_id, adapter.device_id, adapter.device_kind(), adapter.pci_bus_id.as_deref().unwrap_or_default());
        }
        for (stream,text)in [(ProcessStream::Stdout,&stdout),(ProcessStream::Stderr,&stderr)] {
            if let Some(file)=&mut log {file.write_all(text.as_bytes())?;}
            if !(matches!(stream,ProcessStream::Stdout)&&complete_limit.is_some()) {
                for line in text.lines(){emit(&spec,&lifecycle,ProcessUpdate::Line{stream,line:line.into()},false);}
            }
        }
        if complete_limit.is_some_and(|limit|stdout.len()>limit){return Err(invalid("structured stdout limit exceeded"));}
        Ok(ProcessOutput{success:code==0,exit_code:Some(code),termination:ProcessTermination{exit_code:Some(code),windows_status:cfg!(windows).then(||format!("0x{:08X}",code as u32)),..Default::default()},stdout,stderr})
    }.await;
    let status = match &result {
        Ok(output) => {
            if output.success {
                "success"
            } else {
                "failed"
            }
        }
        Err(SplatError::Cancelled) => "cancelled",
        Err(_) => "error",
    };
    {
        let mut calls = h.calls.lock().unwrap();
        let invocation = &mut calls[sequence - 1];
        invocation.outcome = status.into();
        invocation.finished_at_ms = invocation.started_at_ms.map(|_| clock_ms());
        if let Ok(output) = &result {
            if engine == "inference" {
                invocation.exit_code = output.exit_code;
                if output.exit_code == Some(ooo_splat_inference::GPU_INCOMPATIBLE_EXIT) {
                    invocation.webgpu_incompatible = output
                        .stderr
                        .lines()
                        .last()
                        .and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                        .filter(|event| event["event"] == "webgpuIncompatible");
                }
            }
            invocation.gpu_proof = observed_gpus(h, &engine, &args, brush_adapter, output)?;
        }
        save_evidence(&h.root.join("invocations.json"), &*calls)?;
    }
    if let Some(mut file) = log {
        writeln!(file, "E2E execution {status}")?;
        file.flush()?;
        let termination = result
            .as_ref()
            .map(|o| o.termination.clone())
            .unwrap_or_default();
        emit(
            &spec,
            &lifecycle,
            ProcessUpdate::LogClosed {
                path: spec.log_path.clone().unwrap(),
                end: file.metadata()?.len(),
                success: status == "success",
                termination,
            },
            true,
        );
    }
    emit(
        &spec,
        &lifecycle,
        ProcessUpdate::Exited {
            executable: spec.executable.clone(),
            exit_code: result.as_ref().ok().and_then(|o| o.exit_code),
        },
        true,
    );
    result
}

fn success(
    h: &Harness,
    engine: &str,
    op: &str,
    args: &[String],
    fault: Option<&Fault>,
    initialization: (&lifecycle::Scope, u32),
    brush_quant16_m8: bool,
) -> Result<String> {
    lifecycle::with_process_writer(initialization.0, || {
        let (scope, gaussian_tag) = initialization;
        if engine == "colmap" && op == "help" {
            return Ok(help());
        }
        match (engine, op) {
            ("brush", "help") => {
                let mut help = String::from("--foreground-masks\n");
                if h.scenario.geometry {
                    help.push_str("--geometry-supervision\n--geometry-orientation\n--geometry-free-space\n--geometry-depth-distortion\n--geometry-orientation-weight\n--geometry-free-space-weight\n--geometry-depth-distortion-weight\n");
                }
                if brush_quant16_m8 {
                    help.push_str("--compact-sh-gradients\n--sh-storage <SH_STORAGE>\n  [default: fp32] [possible values: fp32, quant16, quant16-m8]\n");
                }
                Ok(help)
            }
            ("geometry", "free_space" | "votes") => artifacts::geometry_compute(h, args),
            ("geometry", "pair") => {
                if args.len() != 3 || !args[1..].iter().all(|p| is_capability_path(Path::new(p))) {
                    return Err(invalid("invalid isolated compute capability request pair"));
                }
                let mut messages = String::new();
                for path in &args[1..] {
                    messages.push_str(&artifacts::geometry_compute(
                        h,
                        &["--geometry-request".into(), path.clone()],
                    )?);
                }
                Ok(messages)
            }
            ("colmap", "image_undistorter") if h.scenario.geometry => artifacts::undistort(args),
            ("colmap", "feature_extractor") => artifacts::features(args),
            ("colmap", "vocab_tree_retriever") => {
                let candidates =
                    std::fs::read_to_string(argument(args, "--database_image_list_path")?)?;
                let queries = std::fs::read_to_string(argument(args, "--query_image_list_path")?)?;
                let limit = argument(args, "--num_images")?
                    .parse::<usize>()
                    .map_err(invalid)?;
                Ok(queries
                    .lines()
                    .enumerate()
                    .map(|(n, query)| {
                        format!(
                            "Querying for image {query} [{n}]\n{}",
                            candidates
                                .lines()
                                .filter(|name| *name != query)
                                .take(limit)
                                .map(|name| format!("image_name={name}, score=1.0\n"))
                                .collect::<String>()
                        )
                    })
                    .collect())
            }
            (
                "colmap",
                "sequential_matcher" | "exhaustive_matcher" | "matches_importer"
                | "vocab_tree_matcher",
            ) => artifacts::matches(args),
            ("colmap", "mapper" | "pose_prior_mapper") => {
                artifacts::mapper_scoped(args, fault, scope)
            }
            ("brush", "train") => {
                let output = PathBuf::from(argument(args, "--export-path")?);
                let output = output.join(argument(args, "--export-name")?);
                safe_path(&h.root, &output)?;
                let points = if h.scenario.sog_sh3_fixture { 8192 } else { 64 };
                artifacts::gaussian_tagged(&output, points, gaussian_tag)?;
                // Deliberately differs from the published PLY: publication
                // must count the validated file, not borrow a progress-log count.
                Ok(format!(
                    "Initial splats initialized in 1ms: 64\nRefine iter {}, 128 splats.\n",
                    argument(args, "--total-train-iters")?
                ))
            }
            ("ffprobe", "probe" | "timestamps") => {
                let i = fixture(
                    h,
                    args.last().ok_or_else(|| invalid("probe input missing"))?,
                )?;
                let count = (i.fps * i.duration).round() as usize;
                if op == "timestamps" {
                    return probe_frame_rows(i, count);
                }
                Ok(json!({"streams":[{"index":0,"codec_type":"video","codec_name":"h264","width":i.width,"height":i.height,"time_base":"1/1000000","r_frame_rate":format!("{}/1000",(i.fps*1000.).round()),"avg_frame_rate":format!("{}/1000",(i.fps*1000.).round()),"duration":i.duration.to_string(),"nb_frames":i.reported_frame_count.unwrap_or(count as u64).to_string(),"pix_fmt":if i.alpha{"rgba"}else{"yuv420p"},"side_data_list":if i.erp{vec![json!({"side_data_type":"Spherical Mapping","projection":"equirectangular"})]}else{vec![]}}],"format":{"duration":i.duration.to_string(),"format_name":"mov,mp4","tags":i.focal_mm.map(|mm|json!({"model":"Fixture lens","focal_length":format!("{mm} mm")}))}}).to_string())
            }
            ("ffmpeg", "preview") => {
                let i = fixture(h, argument(args, "-i")?)?;
                let path = PathBuf::from(args.last().unwrap());
                safe_path(&h.root, &path)?;
                artifacts::write_image(&path, i.width, i.height, false, false)?;
                Ok(String::new())
            }
            ("ffmpeg", "extract") => extract_scoped(h, args, scope),
            _ => Err(invalid(format!("no fixture adapter for {engine}:{op}"))),
        }
    })
}

fn probe_frame_rows(input: &InputFixture, count: usize) -> Result<String> {
    if input
        .probe_timestamp_overrides
        .keys()
        .any(|&index| index >= count)
    {
        return Err(invalid(
            "probe timestamp override is outside the declared source",
        ));
    }
    Ok((0..count)
        .map(|index| {
            let seconds = match input.probe_timestamp_overrides.get(&index) {
                Some(ProbeTimestampOverride::Unavailable) => {
                    return "frame|best_effort_timestamp=N/A|best_effort_timestamp_time=N/A\n"
                        .into();
                }
                // Keep the section marker so this frame retains its ordinal.
                Some(ProbeTimestampOverride::Missing) => return "frame\n".into(),
                Some(ProbeTimestampOverride::Seconds { seconds }) => *seconds,
                None => input
                    .timestamps
                    .get(index)
                    .copied()
                    .unwrap_or(index as f64 / input.fps),
            };
            let pts = (seconds * 1_000_000.).round() as i64;
            format!("frame|best_effort_timestamp={pts}|best_effort_timestamp_time={seconds:.12}\n")
        })
        .collect())
}

fn environment_device<'a>(
    h: &'a Harness,
    environment: &[(OsString, OsString)],
) -> Result<&'a gpu::Adapter> {
    let device = environment
        .iter()
        .find(|(key, _)| key == "CUBECL_WGPU_DEFAULT_DEVICE")
        .and_then(|(_, value)| value.to_str())
        .ok_or_else(|| invalid("missing Brush device binding"))?;
    h.adapters
        .iter()
        .find(|adapter| adapter.cubecl_device().as_deref() == Some(device))
        .ok_or_else(|| invalid("undeclared Brush device binding"))
}

fn observed_gpus(
    h: &Harness,
    engine: &str,
    args: &[String],
    brush_adapter: Option<&gpu::Adapter>,
    output: &ProcessOutput,
) -> Result<Vec<serde_json::Value>> {
    let mut proofs: Vec<serde_json::Value> = output
        .stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| {
            matches!(
                event["event"].as_str(),
                Some("adapterQualified" | "backendVerified" | "geometryAdapterObserved")
            )
        })
        .collect();
    if let Some(adapter) = brush_adapter {
        proofs.push(json!({"event":"brushAdapterObserved","adapter":adapter.name,"adapterPciBusId":adapter.pci_bus_id,
            "vendorId":adapter.vendor_id,"deviceId":adapter.device_id,"backend":"Vulkan"}));
    }
    if engine == "colmap" {
        let index = [
            "--FeatureExtraction.gpu_index",
            "--FeatureMatching.gpu_index",
            "--Mapper.ba_global_gpu_index",
        ]
        .into_iter()
        .find_map(|flag| argument(args, flag).ok());
        if let Some(index) = index {
            let index = index.parse::<u32>().map_err(invalid)?;
            let adapter = h
                .adapters
                .iter()
                .find(|adapter| adapter.cuda_index == Some(index))
                .ok_or_else(|| invalid("undeclared COLMAP CUDA ordinal"))?;
            proofs.push(json!({"event":"colmapAdapterObserved","index":index,"adapter":adapter.name,
                "adapterPciBusId":adapter.pci_bus_id,"vendorId":adapter.vendor_id,"deviceId":adapter.device_id}));
        }
    }
    if engine == "inference" {
        let prefix = "WebGPU EP selected physical adapter index ";
        for header in output
            .stderr
            .lines()
            .filter_map(|line| line.strip_prefix(prefix))
        {
            let (index, count) = header
                .split_once(" of ")
                .ok_or_else(|| invalid("invalid simulated Dawn banner"))?;
            let index = index.parse::<u32>().map_err(invalid)?;
            let count = count.parse::<u32>().map_err(invalid)?;
            let adapter = h
                .adapters
                .iter()
                .find(|adapter| adapter.dawn_index == Some(index))
                .ok_or_else(|| invalid("undeclared simulated Dawn ordinal"))?;
            proofs.push(json!({"event":"dawnAdapterObserved","index":index,"count":count,"adapter":adapter.name,
                "adapterPciBusId":adapter.dawn_pci_bus_id()}));
        }
    }
    Ok(proofs)
}
#[cfg(test)]
fn extract(h: &Harness, args: &[String]) -> Result<String> {
    extract_scoped(h, args, &lifecycle::Scope::default())
}
fn extract_scoped(h: &Harness, args: &[String], scope: &lifecycle::Scope) -> Result<String> {
    let i = fixture(h, argument(args, "-i")?)?;
    let filter = SELECTION_SCRIPTS
        .into_iter()
        .find(|flag| args.iter().any(|arg| arg == *flag))
        .ok_or_else(|| invalid("missing FFmpeg selection script"))?;
    let rgba = filter == "-/filter:v";
    let script = safe_path(&h.root, Path::new(argument(args, filter)?))?;
    let text = std::fs::read_to_string(script)?;
    let mut indices = Vec::new();
    let mut rest = text.as_str();
    while let Some((_, tail)) = rest.split_once("eq(n\\,") {
        let value = tail
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>();
        indices.push(value.parse::<u64>().map_err(invalid)?);
        rest = tail;
    }
    indices.sort_unstable();
    if rgba && indices.windows(2).any(|p| p[0] == p[1]) {
        return Err(invalid("duplicate RGBA selection index"));
    }
    indices.dedup();
    let source_count = (i.fps * i.duration).round() as u64;
    if indices.iter().any(|index| *index >= source_count) {
        return Err(invalid(
            "extraction requested a frame outside the declared source; no frame is invented",
        ));
    }
    if indices.is_empty() {
        return Err(invalid(
            "only exact source-index extraction is supported by this fixture adapter",
        ));
    }
    let (width, height) = if let Some((_, tail)) = text.split_once("scale=") {
        let dims = tail
            .split(':')
            .take(2)
            .map(str::parse::<u32>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(invalid)?;
        let [width, height] = dims.as_slice() else {
            return Err(invalid("missing FFmpeg scale dimensions"));
        };
        (*width, *height)
    } else {
        (i.width, i.height)
    };
    if rgba {
        // Native mask frames keep the source raster. Only the thumbnail
        // variant trims at the last selected frame and scales with area.
        let (prefix, suffix) = if text.starts_with("trim=") {
            if !(1..=i.width.min(160)).contains(&width)
                || !(1..=i.height.min(160)).contains(&height)
            {
                return Err(invalid("invalid RGBA thumbnail dimensions"));
            }
            let end = indices.last().copied().unwrap() + 1;
            (
                format!("trim=end_frame={end},select='"),
                format!("',setpts=N/TB,scale={width}:{height}:flags=area,format=rgba"),
            )
        } else {
            (
                "select='".to_owned(),
                "',setpts=N/TB,format=rgba".to_owned(),
            )
        };
        if argument(args, "-frames:v")? != indices.len().to_string()
            || !text.starts_with(&prefix)
            || !text.ends_with(&suffix)
            || text.matches('\'').count() != 2
        {
            return Err(invalid("RGBA filter and selected frame count disagree"));
        }
    }
    // Deliberate fixture-only encoder loss. Compare -frames:v against the
    // original selection first; do not pad a short output or invent its PTS.
    indices.retain(|index| !i.missing_frames.contains(index));
    let patterns = args
        .iter()
        .filter(|s| s.contains("%06d"))
        .collect::<Vec<_>>();
    if patterns.is_empty() || (rgba && patterns.len() != 1) {
        return Err(invalid("missing exact extraction output pattern"));
    }
    let stats = args
        .windows(2)
        .filter(|w| w[0] == "-stats_enc_pre")
        .map(|w| safe_path(&h.root, Path::new(&w[1])))
        .collect::<Result<Vec<_>>>()?;
    for (pattern_index, pattern) in patterns.into_iter().enumerate() {
        let mask = pattern.ends_with(".png.png");
        for (n, _) in indices.iter().enumerate() {
            let path = PathBuf::from(pattern.replace("%06d", &format!("{:06}", n + 1)));
            safe_path(&h.root, &path)?;
            if mask {
                std::fs::create_dir_all(path.parent().unwrap())?;
                image::GrayImage::from_fn(width, height, |x, _| {
                    image::Luma([if i.transparent && x < width / 4 {
                        0
                    } else {
                        255
                    }])
                })
                .save(&path)
                .map_err(invalid)?;
            } else {
                artifacts::write_image_tagged(
                    &path,
                    width,
                    height,
                    rgba || i.alpha,
                    i.alpha && i.transparent,
                    i.name.bytes().fold(indices[n] as u8, u8::wrapping_add),
                )?;
            }
            if pattern_index == 0 && n == 0 {
                lifecycle::boundary(
                    scope,
                    "extract",
                    "partial",
                    json!({"written":n+1,"total":indices.len(),"path":path}),
                )?;
            }
        }
    }
    let data = indices
        .iter()
        .enumerate()
        .map(|(n, source)| {
            format!(
                "{n}\t{source}\t{}\t1/1000000\n",
                (i.timestamps
                    .get(*source as usize)
                    .copied()
                    .unwrap_or(*source as f64 / i.fps)
                    * 1_000_000.)
                    .round() as i64
            )
        })
        .collect::<String>();
    for path in stats {
        std::fs::write(path, &data)?;
    }
    Ok(format!(
        "frame={}\ndrop_frames=0\nprogress=end\n",
        indices.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_brush_quant16_m8_requires_the_locked_13_runtime_and_capability() {
        let current = "a".repeat(64);
        let wrong_binary = "b".repeat(64);
        let scenario: Scenario = serde_json::from_value(json!({
            "name": "bundled-quant16",
            "inputs": [],
            "allowedOperations": ["brush:help"],
            "geometryBundled": true,
            "bundledBrushQuant16M8": true,
        }))
        .unwrap();
        let lock = json!({"engines": [{
            "name": "Brush",
            "target": "x86_64-pc-windows-msvc",
            "version": "1.3.0",
            "releaseTag": "ooo-v1.3.0",
            "runtimeBinarySha256": current.to_ascii_uppercase(),
        }]});
        let mut old_lock = lock.clone();
        old_lock["engines"][0]["version"] = json!("1.2.0");
        old_lock["engines"][0]["releaseTag"] = json!("ooo-v1.2.0");
        assert!(locked_bundled_brush_quant16_m8(
            scenario.bundled_brush_quant16_m8,
            scenario.legacy_brush,
            &lock,
            &current,
        ));
        assert!(!locked_bundled_brush_quant16_m8(
            true, false, &old_lock, &current
        ));
        assert!(!locked_bundled_brush_quant16_m8(
            true,
            false,
            &lock,
            &wrong_binary
        ));
        assert!(!locked_bundled_brush_quant16_m8(
            false, false, &lock, &current
        ));
        assert!(!locked_bundled_brush_quant16_m8(
            true, true, &lock, &current
        ));
    }

    #[test]
    fn probe_timestamp_overrides_preserve_decoder_ordinals() {
        let input: InputFixture = serde_json::from_value(json!({
            "name": "clip.mp4", "kind": "video", "fps": 5, "duration": 1,
            "timestamps": [2.0, 2.2, 2.4, 2.6, 2.8],
            "probeTimestampOverrides": {
                "1": {"kind": "unavailable"},
                "2": {"kind": "missing"},
                "3": {"kind": "seconds", "seconds": 1.5}
            }
        }))
        .unwrap();
        assert_eq!(
            probe_frame_rows(&input, 5)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            [
                "frame|best_effort_timestamp=2000000|best_effort_timestamp_time=2.000000000000",
                "frame|best_effort_timestamp=N/A|best_effort_timestamp_time=N/A",
                "frame",
                "frame|best_effort_timestamp=1500000|best_effort_timestamp_time=1.500000000000",
                "frame|best_effort_timestamp=2800000|best_effort_timestamp_time=2.800000000000",
            ]
        );
        assert!(probe_frame_rows(&input, 3).is_err());
    }

    #[test]
    fn adapter_rejects_unknown_duplicate_and_missing_arguments() {
        let args = ["mapper", "--database_path", "owned.db"].map(String::from);
        assert!(validate_arguments("colmap", "mapper", &args).is_ok());
        for tail in [
            vec!["--unmodelled", "1"],
            vec!["unexpected-positional"],
            vec!["--database_path", "other.db"],
            vec!["--output_path"],
        ] {
            let mut broken = args.to_vec();
            broken.extend(tail.into_iter().map(String::from));
            assert!(validate_arguments("colmap", "mapper", &broken).is_err());
        }
    }

    #[test]
    fn ffprobe_frame_probe_threads_are_scoped_and_bounded() {
        let validate = |args: &[&str]| {
            let spec = ProcessSpec {
                executable: "ffprobe.exe".into(),
                args: args.iter().copied().map(OsString::from).collect(),
                working_directory: None,
                log_path: None,
                observer: None,
            };
            let (engine, op) = operation(&spec).unwrap();
            let args: Vec<_> = args.iter().copied().map(str::to_owned).collect();
            validate_arguments(&engine, &op, &args)
        };
        assert!(validate(&["-show_frames", "source.mp4"]).is_ok());
        assert!(validate(&["-show_streams", "source.mp4"]).is_ok());
        for boundary in ["2", "8"] {
            assert!(validate(&["-show_frames", "-threads:v", boundary, "source.mp4"]).is_ok());
        }
        assert!(validate(&[
            "-show_frames",
            "-show_entries",
            "frame=best_effort_timestamp,best_effort_timestamp_time",
            "-threads:v",
            "4",
            "source.mp4",
        ])
        .is_ok());
        for invalid_threads in ["0", "1", "9", "+2", "2.0", "0x2"] {
            assert!(
                validate(&["-show_frames", "-threads:v", invalid_threads, "source.mp4"]).is_err()
            );
        }
        for args in [
            &["-show_frames", "-threads:v"][..],
            &["-show_frames", "-threads:v", "source.mp4"],
            &["-show_frames", "-threads:v", "4"],
            &["-show_frames", "source.mp4", "-threads:v", "4"],
            &[
                "-show_frames",
                "-threads:v",
                "4",
                "-threads:v",
                "8",
                "source.mp4",
            ],
            &["-show_streams", "-threads:v", "4", "source.mp4"],
            &[
                "-show_frames",
                "-show_streams",
                "-threads:v",
                "4",
                "source.mp4",
            ],
            &[
                "-show_frames",
                "-show_format",
                "-threads:v",
                "4",
                "source.mp4",
            ],
            &[
                "-show_frames",
                "-show_entries",
                "frame=best_effort_timestamp:stream=width",
                "-threads:v",
                "4",
                "source.mp4",
            ],
        ] {
            assert!(validate(args).is_err(), "accepted ffprobe {args:?}");
        }
    }

    #[test]
    fn source_identity_is_full_path_and_extraction_never_invents_missing_frames() {
        let dir = tempfile::tempdir().unwrap();
        let h = harness(
            dir.path(),
            json!({"name":"bounds","inputs":[
            {"name":"one/clip.mp4","kind":"video","fps":30},
            {"name":"two/clip.mp4","kind":"video","fps":60}
        ],"allowedOperations":["ffmpeg:extract"]}),
        );
        let input = h.root.join("fixtures/two/clip.mp4");
        assert_eq!(fixture(&h, &input.display().to_string()).unwrap().fps, 60.);
        let script = h.root.join("select.txt");
        std::fs::write(&script, "select=eq(n\\,9999)").unwrap();
        let output = h.root.join("frames/%06d.jpg");
        let args = vec![
            "-i".into(),
            input.display().to_string(),
            "-filter_script:v".into(),
            script.display().to_string(),
            output.display().to_string(),
        ];
        assert!(extract(&h, &args).is_err());
        assert!(!h.root.join("frames").exists());
    }

    fn rgba_args(root: &Path, count: &str) -> Vec<String> {
        let file = |name: &str| root.join(name).display().to_string();
        vec![
            "-hide_banner".into(),
            "-nostdin".into(),
            "-nostats".into(),
            "-y".into(),
            "-copyts".into(),
            "-i".into(),
            file("fixtures/clip.mp4"),
            "-map".into(),
            "0:v:0".into(),
            "-/filter:v".into(),
            file("selection.ffscript"),
            "-frames:v".into(),
            count.into(),
            "-c:v".into(),
            "png".into(),
            "-pix_fmt".into(),
            "rgba".into(),
            "-fps_mode".into(),
            "passthrough".into(),
            "-stats_enc_pre".into(),
            file("frames.stats"),
            "-stats_enc_pre_fmt".into(),
            "{n}\t{ni}\t{ptsi}\t{tbi}".into(),
            "-start_number".into(),
            "1".into(),
            file("frames/frame_%06d.png"),
            "-progress".into(),
            "pipe:1".into(),
        ]
    }

    fn checked_ffmpeg(args: &[String]) -> Result<String> {
        let (engine, op) = operation(&ProcessSpec {
            executable: "ffmpeg.exe".into(),
            args: args.iter().map(OsString::from).collect(),
            working_directory: None,
            log_path: None,
            observer: None,
        })?;
        validate_arguments(&engine, &op, args)?;
        Ok(op)
    }

    #[test]
    fn ffmpeg_distinguishes_bounded_rgba_sequences_from_one_preview() {
        let preview = [
            "-v",
            "error",
            "-i",
            "clip.mp4",
            "-frames:v",
            "1",
            "-vf",
            "scale=640:-2",
            "-q:v",
            "4",
            "preview.jpg",
        ]
        .map(str::to_owned);
        assert_eq!(checked_ffmpeg(&preview).unwrap(), "preview");
        let args = rgba_args(Path::new("."), "1");
        assert_eq!(checked_ffmpeg(&args).unwrap(), "extract");
        for (flag, replacement) in [
            ("-/filter:v", "-filter_script:v"),
            ("-copyts", "-mystery"),
            ("-frames:v", "-/filter:v"),
            ("1", "0"),
            ("1", "+1"),
            ("png", "rawvideo"),
            ("rgba", "rgb24"),
            ("0:v:0", "0:v:1"),
            ("{n}\t{ni}\t{ptsi}\t{tbi}", "{n}"),
        ] {
            let mut bad = args.clone();
            *bad.iter_mut().find(|a| a.as_str() == flag).unwrap() = replacement.into();
            assert!(checked_ffmpeg(&bad).is_err(), "accepted {bad:?}");
        }
        for extra in ["-filter_complex_script", "-/filter:v", "-vf", "-frames:v"] {
            let mut bad = args.clone();
            bad.splice(0..0, [extra.into(), "1".into()]);
            assert!(checked_ffmpeg(&bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn rgba_extraction_uses_source_indices_pts_and_alpha_without_filling_missing_frames() {
        for alpha in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let h = harness(
                dir.path(),
                json!({
                    "name":"rgba","allowedOperations":["ffmpeg:extract"],
                    "inputs":[{"name":"clip.mp4","kind":"video","width":40,"height":32,
                        "fps":5,"duration":1,"timestamps":[1.0,1.2,1.4,1.6,1.805],
                        "alpha":alpha,"transparent":alpha,"missingFrames":[2]}]
                }),
            );
            let script = h.root.join("selection.ffscript");
            std::fs::write(&script, r"select='if(eq(n\,2)\,1\,if(lt(n\,2)\,eq(n\,0)\,eq(n\,4)))',setpts=N/TB,format=rgba").unwrap();
            assert!(extract(&h, &rgba_args(&h.root, "2")).is_err());
            assert!(!h.root.join("frames").exists());
            let args = rgba_args(&h.root, "3");
            assert_eq!(checked_ffmpeg(&args).unwrap(), "extract");
            extract(&h, &args).unwrap();
            assert_eq!(
                std::fs::read_to_string(h.root.join("frames.stats")).unwrap(),
                "0\t0\t1000000\t1/1000000\n1\t4\t1805000\t1/1000000\n"
            );
            let image = image::open(h.root.join("frames/frame_000002.png")).unwrap();
            let pixels = image.as_rgba8().unwrap();
            assert_eq!(pixels.dimensions(), (40, 32));
            assert_eq!(pixels.get_pixel(0, 0)[3], if alpha { 0 } else { 255 });
            assert_eq!(pixels.get_pixel(39, 0)[3], 255);
            assert!(!h.root.join("frames/frame_000003.png").exists());
        }
    }

    #[test]
    fn dataset_is_positional_even_when_options_follow_it() {
        let args =
            ["--total-train-iters", "8000", "dataset", "--sh-degree", "0"].map(str::to_owned);
        assert_eq!(brush_dataset(&args).unwrap(), "dataset");
        assert!(brush_dataset(&["one".into(), "two".into()]).is_err());
    }
    #[test]
    fn device_binding_is_not_invented_or_borrowed_from_a_previous_call() {
        let dir = tempfile::tempdir().unwrap();
        let h = harness(
            dir.path(),
            json!({
                "name":"device-binding","inputs":[{"name":"photos","kind":"images"}],
                "allowedOperations":["brush:train"],"gpuAdapters":[
                    {"id":"second","name":"E2E GPU 1","kind":"discreteGpu","brushIndex":1,
                        "pciBusId":"0000:02:00.0","vendorId":4318,"deviceId":2},
                    {"id":"first","name":"E2E GPU 0","kind":"discreteGpu","brushIndex":0,
                        "pciBusId":"0000:01:00.0","vendorId":4318,"deviceId":1,"recommended":true}
                ]
            }),
        );
        assert!(environment_device(&h, &[]).is_err());
        assert!(environment_device(
            &h,
            &[("CUBECL_WGPU_DEFAULT_DEVICE".into(), "DiscreteGpu(9)".into(),)]
        )
        .is_err());
        let selected = environment_device(
            &h,
            &[("CUBECL_WGPU_DEFAULT_DEVICE".into(), "DiscreteGpu(1)".into())],
        )
        .unwrap();
        assert_eq!(selected.name, "E2E GPU 1");
        assert_eq!(selected.pci_bus_id.as_deref(), Some("0000:02:00.0"));
        assert_eq!(selected.device_id, 2);
        assert!(environment_device(&h, &[]).is_err());
    }

    fn harness(root: &Path, fixture: serde_json::Value) -> Harness {
        let scenario = serde_json::from_value(fixture).unwrap();
        let adapters = gpu::adapters(&scenario, false).unwrap();
        Harness {
            root: root.into(),
            scenario,
            adapters,
            calls: Mutex::default(),
            released: Mutex::default(),
            pending: Mutex::default(),
            changed: Notify::new(),
            lifecycle: lifecycle::Lifecycle::default(),
            deferred: Mutex::default(),
        }
    }

    #[test]
    fn unknown_executable_has_no_real_process_fallback() {
        let spec = ProcessSpec {
            executable: "unexpected.exe".into(),
            args: vec![],
            working_directory: None,
            log_path: None,
            observer: None,
        };
        assert!(operation(&spec).is_err());
        assert!(host().is_err());
    }
}
