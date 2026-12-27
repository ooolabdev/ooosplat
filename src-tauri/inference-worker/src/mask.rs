//! One local, isolated image request. The host owns model installation and
//! selects the trusted assets. No prompts or image paths go into the receipt.
use crate::{Asset, Device, MapFile, WebGpuBinding};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const EMPTY_MASK_EXIT: i32 = 79;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaskModels {
    pub encoder: Asset,
    pub encoder_data: Asset,
    pub decoder: Asset,
    pub decoder_data: Asset,
    pub detector: Option<Asset>,
    pub vocabulary: Option<Asset>,
}

/// Coordinates are fractions of the input image extent. Boxes are xyxy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum MaskPrompt {
    Subject,
    Manual {
        positive: Vec<[f32; 2]>,
        negative: Vec<[f32; 2]>,
        bounds: Option<[f32; 4]>,
    },
    Text {
        text: String,
    },
    People {
        panorama: bool,
        shadows: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaskRequest {
    pub version: u32,
    pub job_id: String,
    pub resource_manifest: PathBuf,
    pub resource_sha256: String,
    pub device: Device,
    pub expected_adapter: Option<String>,
    pub webgpu_binding: Option<WebGpuBinding>,
    pub models: MaskModels,
    pub image: Asset,
    pub output_root: PathBuf,
    pub prompt: MaskPrompt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaskReceipt {
    pub version: u32,
    pub job_id: String,
    pub device: Device,
    pub mask: MapFile,
}
