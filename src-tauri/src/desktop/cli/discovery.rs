//! Read-only discovery. Schema queries are answered by the CLI binary itself.
//! The desktop supplies capabilities from its control state and passive observations.
use super::{invalid, Cli, ServiceError};
use crate::{
    engines::{gpu_selection, EnginePaths},
    pipeline::{generation_policy, geometry_supervision, input_admission},
    tasks::{Result as ServiceResult, TaskService},
};
use clap::{Arg, Command, CommandFactory};
use serde_json::{json, Value};
use std::path::Path;

mod schema;
pub(super) use schema::parse_request;
#[cfg(test)]
mod tests;

const PROTOCOL_VERSION: u32 = 1;
const SCHEMA_VERSION: u32 = 1;
const DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";

/// Public stage names in dry-run compute/affects, including conditional stages.
pub(super) const GENERATION_STEPS: [&str; 8] = [
    "masks",
    "features",
    "matching",
    "reconstruction",
    "trainingDataset",
    "geometry",
    "training",
    "publication",
];

// These bounds are also enforced by StageOverrides for non-CLI callers.
pub(super) const MAX_STEPS: i64 = 1_000_000;
pub(super) const MAX_RESOLUTION: i64 = 16_384;
pub(super) const MAX_SPLATS: i64 = 100_000_000;
pub(super) const MAX_FEATURES: i64 = 65_536;
const MIN_RATIO: f64 = 0.001;
const MIN_FPS: f64 = 0.1;

pub(super) fn sampling_ratio(value: &str) -> Result<f64, &'static str> {
    value
        .parse::<f64>()
        .ok()
        .filter(|n| (MIN_RATIO..=1.0).contains(n))
        .ok_or("Frame sampling ratio must be between 0.001 and 1")
}

pub(super) fn sampling_fps(value: &str) -> Result<f64, &'static str> {
    value
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= MIN_FPS)
        .ok_or("Frame sampling FPS must be finite and at least 0.1")
}

fn command_tree() -> Command {
    let mut tree = Cli::command().disable_help_subcommand(true);
    // Propagate global arguments, finalize positional indices and resolve defaults.
    tree.build();
    tree
}

fn visible_commands(cmd: &Command) -> impl Iterator<Item = &Command> {
    cmd.get_subcommands()
        .filter(|sub| !sub.is_hide_set() && sub.get_name() != "help")
}

fn choices(arg: &Arg) -> Vec<String> {
    arg.get_possible_values()
        .into_iter()
        .filter(|v| !v.is_hide_set())
        .map(|v| v.get_name().to_owned())
        .collect()
}

fn options(cmd: &Command, name: &str) -> Vec<String> {
    cmd.get_arguments()
        .find(|a| a.get_id().as_str() == name)
        .map(choices)
        .unwrap_or_default()
}

fn supports_work(command: &str) -> bool {
    matches!(
        command,
        "generate"
            | "extract"
            | "mask"
            | "sfm"
            | "geometry"
            | "train"
            | "project retrain"
            | "render"
            | "export"
            | "task resume"
            | "artifact create"
    )
}

pub(super) fn schema_request(args: &[String]) -> Option<ServiceResult<Value>> {
    // An argument after "--" can be a real file called "--schema".
    args.iter()
        .take_while(|arg| arg.as_str() != "--")
        .any(|arg| arg == "--schema")
        .then(|| schema::request(args))
}

fn file_present(path: &Path) -> Option<bool> {
    match path.metadata() {
        Ok(meta) => Some(meta.is_file()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

fn presence_state(present: Option<bool>) -> &'static str {
    match present {
        Some(true) => "unverified",
        Some(false) => "missing",
        None => "unknown",
    }
}

fn availability(state: &str) -> Option<bool> {
    matches!(state, "missing" | "invalid" | "notConfigured").then_some(false)
}

pub(crate) fn engine_status(engines: &EnginePaths) -> Value {
    let engines = [
        ("ffmpeg", &engines.ffmpeg),
        ("ffprobe", &engines.ffprobe),
        ("colmap", &engines.colmap),
        ("brush", &engines.brush),
    ];
    let statuses = engines.into_iter().map(|(name, path)| {
        let present = file_present(path);
        let state = presence_state(present);
        json!({
            "name": name, "present": present, "verified": false, "version": null,
            "state": state, "available": availability(state), "checkCommand": "health"
        })
    });
    Value::Array(statuses.collect())
}

pub(crate) fn model_status(engines: &EnginePaths) -> Value {
    // A normal unit test must never inspect the developer's profile. An E2E
    // binary without an initialized harness likewise has no fallback profile.
    #[cfg(feature = "e2e")]
    let profile = crate::testing::data_root().ok();
    #[cfg(all(not(feature = "e2e"), test))]
    let profile = None::<std::path::PathBuf>;
    #[cfg(all(not(feature = "e2e"), not(test)))]
    let profile = crate::project::catalog::app_data_root().ok();

    // In unit tests local_manifest can resolve a developer environment override.
    // An initialized E2E harness supplies its own isolated manifest instead.
    let manifest = if cfg!(test) && profile.is_none() {
        None
    } else {
        geometry_supervision::local_manifest(&engines.brush)
    };
    model_status_at(profile.as_deref(), manifest.as_deref())
}

fn model_status_at(profile: Option<&Path>, manifest: Option<&Path>) -> Value {
    // The mask catalog is embedded in this binary. Its private file inventory,
    // repository and installation paths don't belong in the CLI/MCP response.
    let mut models = crate::mask_models::revisions(true)
        .into_iter()
        .map(|model| {
            let state = profile.map_or("unknown", |profile| {
                crate::mask_models::installation_hint(model, profile)
            });
            let model = json!(model);
            json!({
                "id": model["id"], "name": model["name"], "version": model["version"],
                "state": state, "verified": false,
                "available": availability(state),
                "checkCommand": "mask-models"
            })
        })
        .collect::<Vec<_>>();
    let present = manifest.and_then(file_present);
    let state = if manifest.is_some() {
        presence_state(present)
    } else {
        "notConfigured"
    };
    models.push(json!({
        "id": ooo_splat_inference::MOGE2_MODEL_ID, "name": "MoGe-2",
        "configured": manifest.is_some(), "manifestPresent": present, "state": state,
        "verified": false, "available": availability(state), "checkCommand": "health"
    }));
    Value::Array(models)
}

fn devices(inventory: Option<gpu_selection::GpuInventory>) -> Value {
    // Do not expose native adapter bindings, driver diagnostics or host identifiers.
    let list = inventory.as_ref().map(|v| {
        v.devices
            .iter()
            .map(|gpu| {
                let name = (!gpu.name.contains(['/', '\\'])
                    && !gpu.name.contains(char::is_control))
                .then_some(gpu.name.as_str());
                json!({
                    "localDeviceId": gpu.local_device_id, "name": name,
                    "deviceKind": gpu.device_kind, "totalMemoryMb": gpu.total_memory_mb,
                    "colmapCompatible": gpu.colmap_compatible, "recommended": gpu.recommended
                })
            })
            .collect::<Vec<_>>()
    });
    json!({
        "state": if inventory.is_some() { "cached" } else { "unknown" },
        "devices": list,
        "recommendedDeviceId": inventory.and_then(|v| v.recommended_device_id),
        "refreshCommand": "generate --inspect"
    })
}

fn desktop_status(snapshot: &Value) -> Value {
    // Never embed a task, operation, user-supplied argument or credential.
    json!({
        "ready": snapshot["ready"], "busy": !snapshot["active"].is_null(),
        "agent": snapshot["agent"], "revision": snapshot["revision"],
        "connected": snapshot["connected"], "offline": snapshot["offline"],
        "settling": snapshot["settling"]
    })
}

/// Shared by the local CLI transport and the desktop MCP server. No task or
/// settings lookup, engine execution, health check, model hashing or download.
pub(crate) fn capabilities(service: &TaskService, engines: &EnginePaths) -> Value {
    let tree = command_tree();
    let mut commands = Vec::new();
    let mut aliases = serde_json::Map::new();
    let mut actions = Vec::new();
    for cmd in visible_commands(&tree) {
        commands.push(cmd.get_name());
        for alias in cmd.get_visible_aliases() {
            commands.push(alias);
            aliases.insert(alias.into(), json!(cmd.get_name()));
        }
        if cmd.has_subcommands() {
            actions.extend(
                visible_commands(cmd).map(|sub| format!("{} {}", cmd.get_name(), sub.get_name())),
            );
        } else {
            actions.push(cmd.get_name().to_owned());
        }
    }
    let generate = tree.find_subcommand("generate").expect("generate command");
    let sfm = tree.find_subcommand("sfm").expect("sfm command");
    let export = tree.find_subcommand("export").expect("export command");
    let dry_run: Vec<_> = actions.iter().filter(|cmd| supports_work(cmd)).collect();
    json!({
        "version": env!("CARGO_PKG_VERSION"), "requiresDesktop": true,
        "components":crate::components::discovery(),
        "commands": commands, "aliases": aliases, "actions": actions, "stopAfter": options(&tree, "stop_after"),
        "protocolVersion": PROTOCOL_VERSION, "generationPolicyVersion": generation_policy::VERSION,
        "schema": {"version": SCHEMA_VERSION, "dialect": DIALECT, "flag": "--schema", "requiresDesktop": false},
        "dryRun": {"flag": "--dry-run", "commands": dry_run, "createsTask": false,
            "createsProject": false, "publishesOutput": false},
        "inputs": {
            "imageExtensions": crate::video::image_sequence::IMAGE_EXTENSIONS,
            "videoExtensions": ["mp4", "mov", "insv"],
            "sources": ["video", "imageFolder", "images"], "manifest": true,
            "projections": options(generate, "video_projection"),
            "colmapDirectImport": input_admission::COLMAP_IMPORT_ENABLED
        },
        "outputs": {
            "exportFormats": options(export, "format"), "renderFormats": ["png"],
            "standalone": {"extract": "frames", "mask": "png", "features": "database",
                "match": "database", "map": "reconstruction", "sfm": "reconstruction",
                "geometry": "geometry", "train": "ply"}
        },
        "limits": {
            "concurrentDesktopOperations": 1, "newPhotosOnlyMinimum": 2,
            "smallPhotoSetConfirmation": {"minimum": 2, "maximum": 29},
            "imageOrderConfirmationAbove": 100, "insvRequiresSupportedRecording": true,
            "standaloneSfm": {"perspectiveOnly": true, "alpha": false, "requiresUprightImages": true,
                "maxDecodedRgbaBytes": crate::video::panorama::MAX_DECODE_BYTES},
            "standaloneOutput": {"mustBeNew": true, "requiresExistingParent": true},
            "standaloneProject": {"required": true, "selectors": ["--project-id", "--new-project"],
                "inheritFrom": "--from-artifact", "unownedArtifactsReadOnly": true,
                "trainingRequiresExplicitAdoption": true},
            "render": {"width": [1,4096], "height": [1,4096], "fov": [1,179]},
            "exportRequiresCompletedProject": true, "renderRequiresCompletedProject": true
        },
        "steps": ["extract", "mask", "sfm", "geometry", "train", "render", "export"],
        "generationSteps": GENERATION_STEPS, "conditionalGenerationSteps": ["masks", "geometry"],
        "review": {"optIn": "--review-goal", "requiresAgentSession": true,
            "stages": {
                "masks": {"when":"aiSelectionOrSupplemental", "visual":true,
                    "correction":"brush", "coordinates":"preparedPixels", "reinspect":"remainingViews"},
                "reconstruction": {"when":"qualityWarning", "visual":false,
                    "retry":"eligiblePhotoCandidates", "requiresExplicitAdoption":true},
                "delivery": {"when":"beforePublication", "visual":true,
                    "minimumComparisons":3, "retry":"training"}
            },
            "reshoot": false, "exportFormats": options(generate, "review_output"), "authorizesExport": false},
        "sfmSteps": options(sfm, "step"), "quality": options(generate, "quality"),
        "devices": devices(gpu_selection::cached_inventory(engines)),
        "engines": engine_status(engines), "models": model_status(engines),
        "desktop": desktop_status(&service.control.snapshot(Vec::new()))
    })
}
