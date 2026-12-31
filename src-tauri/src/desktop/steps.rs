//! Desktop-owned standalone stages. The host authenticates the caller, verifies
//! the upstream artifact and reserves an empty, private output directory.
//! None of the entry points below allocates a project or resumes a pipeline.
//!
//! - sfm [features] reads a flat photo directory or its images/ child.
//! - features -> match -> map pass images/ and database.db by value.
//! - sfm and map also publish the selected binary model at sparse/0.
//! - geometry publishes dataset/ and geometry.json. train accepts either this
//!   artifact or a reconstruction and publishes a validated final.ply.

mod dataset;
pub(crate) mod materials;
mod sfm;
mod training;
mod workspace;

#[cfg(test)]
mod tests;

use crate::presets::Quality;
use clap::builder::{OsStringValueParser, TypedValueParser};
use serde::{Deserialize, Serialize};
use std::{
    num::NonZeroU32,
    path::{Path, PathBuf},
};

pub(crate) use sfm::{preflight_sfm, sfm};
pub(crate) use training::{
    geometry, inspect_retrain_dataset, preflight_geometry, preflight_train, retrain_image_is_rgb,
    train,
};
pub(crate) use workspace::requested_gpu;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SfmStep {
    /// Extract features from ordinary photos only.
    Features,
    /// Match an existing features artifact only.
    Match,
    /// Reconstruct cameras from an existing match artifact only.
    Map,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Matching {
    Sequential,
    Exhaustive,
}

#[derive(clap::Args, Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SfmArgs {
    /// Reconstruction engine for the complete SfM step.
    #[arg(long, value_parser = ["colmap", "flashsfm", "vggt-mu"])]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) engine: Option<String>,
    /// Validated options of the selected optional component, not a shell command.
    #[arg(long, requires = "engine", allow_hyphen_values = true)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) engine_args: Option<String>,
    #[command(flatten)]
    #[serde(skip)]
    pub(crate) project: super::cli::ProjectArgs,
    /// Omit to run features, matching and mapping in sequence.
    #[arg(value_enum)]
    pub(crate) step: Option<SfmStep>,
    /// Photo directory for features or full SfM, otherwise the previous artifact.
    #[arg(long, default_value = "", hide_default_value = true, value_parser = input_parser())]
    #[serde(default)]
    pub(crate) input: PathBuf,
    /// New output directory reserved by the desktop.
    #[arg(long)]
    pub(crate) output: PathBuf,
    /// Feature and mapping preset. Defaults to balanced.
    #[arg(long, value_enum)]
    pub(crate) quality: Option<Quality>,
    /// COLMAP feature extraction only: maximum features per image (1–65536). Higher values cost memory.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=65536))]
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub(crate) max_features: Option<u32>,
    /// COLMAP feature extraction only: longest edge in pixels (1–16384). Defaults to the plan.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=16384))]
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub(crate) max_image_size: Option<u32>,
    /// Image matching strategy. Required above 100 photos when matching.
    #[arg(long, visible_alias = "image-order", value_enum)]
    pub(crate) matching: Option<Matching>,
    /// Accept the existing warning for sets of 2 to 29 photos.
    #[arg(long)]
    #[serde(default)]
    pub(crate) accept_small_image_warning: bool,
    /// Local device ID from the desktop GPU inventory.
    #[arg(long)]
    pub(crate) gpu: Option<String>,
}

impl SfmArgs {
    pub(crate) fn stage(&self) -> &'static str {
        match self.step {
            None => "sfm",
            Some(SfmStep::Features) => "features",
            Some(SfmStep::Match) => "match",
            Some(SfmStep::Map) => "map",
        }
    }

    pub(crate) fn absolutize(&mut self, cwd: &Path) {
        absolutize(cwd, &mut self.input, &mut self.output);
    }
}

#[derive(clap::Args, Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TrainArgs {
    /// Brush Splat ceiling (1–100000000). Must cover the sparse model; memory limits still apply.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=100000000))]
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub(crate) max_splats: Option<u32>,
    /// Training engine. Omit to use Brush.
    #[arg(long, value_parser = ["brush", "instantgs"])]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) engine: Option<String>,
    /// Validated options of the selected optional component, not a shell command.
    #[arg(long, requires = "engine", allow_hyphen_values = true)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) engine_args: Option<String>,
    #[command(flatten)]
    #[serde(skip)]
    pub(crate) project: super::cli::ProjectArgs,
    /// An SfM, map or prepared geometry artifact. Never runs reconstruction.
    #[arg(long, default_value = "", hide_default_value = true, value_parser = input_parser())]
    #[serde(default)]
    pub(crate) input: PathBuf,
    /// New output directory reserved by the desktop.
    #[arg(long)]
    pub(crate) output: PathBuf,
    /// Defaults to the prepared geometry quality, otherwise balanced.
    #[arg(long, value_enum)]
    pub(crate) quality: Option<Quality>,
    /// Override only the number of training iterations (1 to 1000000).
    #[arg(long, value_parser = clap::value_parser!(u32).try_map(checked_steps))]
    pub(crate) steps: Option<NonZeroU32>,
    /// Brush training edge limit in pixels (1–16384). Does not upscale or resize existing geometry maps.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=16384))]
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub(crate) max_resolution: Option<u32>,
    /// Local device ID from the desktop GPU inventory.
    #[arg(long)]
    pub(crate) gpu: Option<String>,
}

impl TrainArgs {
    pub(crate) fn absolutize(&mut self, cwd: &Path) {
        absolutize(cwd, &mut self.input, &mut self.output);
    }
}

#[derive(clap::Args, Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct GeometryArgs {
    #[command(flatten)]
    #[serde(skip)]
    pub(crate) project: super::cli::ProjectArgs,
    /// An SfM or map artifact with registered ordinary images.
    #[arg(long, default_value = "", hide_default_value = true, value_parser = input_parser())]
    #[serde(default)]
    pub(crate) input: PathBuf,
    /// New output directory reserved by the desktop.
    #[arg(long)]
    pub(crate) output: PathBuf,
    /// Determines the training raster for the geometry maps.
    #[arg(long, value_enum, default_value_t = Quality::Balanced)]
    #[serde(default)]
    pub(crate) quality: Quality,
    /// Restrict assistance to surface normals.
    #[arg(long)]
    #[serde(default)]
    pub(crate) normals_only: bool,
    /// Local device ID from the desktop GPU inventory.
    #[arg(long)]
    pub(crate) gpu: Option<String>,
}

impl GeometryArgs {
    pub(crate) fn absolutize(&mut self, cwd: &Path) {
        absolutize(cwd, &mut self.input, &mut self.output);
    }
}

// Clap's built-in PathBuf parser rejects the empty sentinel. Preserve it
// through parsing and absolutization until the host resolves --from-artifact.
fn input_parser() -> impl TypedValueParser<Value = PathBuf> {
    OsStringValueParser::new().map(PathBuf::from)
}

// Reject out-of-range CLI overrides before the host reserves a slot. The
// same check also guards requests constructed directly or deserialized.
pub(super) fn checked_steps(steps: u32) -> Result<NonZeroU32, &'static str> {
    const INVALID: &str = "--steps 超出支持的训练步数范围";
    crate::pipeline::stage_control::StageOverrides {
        training_steps: Some(steps),
        ..Default::default()
    }
    .validate()
    .map_err(|_| INVALID)?;
    NonZeroU32::new(steps).ok_or(INVALID)
}

fn absolutize(cwd: &Path, input: &mut PathBuf, output: &mut PathBuf) {
    for path in [input, output] {
        if path.is_relative() && !path.as_os_str().is_empty() {
            *path = cwd.join(&*path);
        }
    }
}
