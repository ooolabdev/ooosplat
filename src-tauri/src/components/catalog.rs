use super::{hardware, parameters, store::Package};
use crate::tasks::{Result, ServiceError};
use serde_json::{json, Value};
use std::{collections::HashSet, path::Path};

pub(super) const RUNTIME: &str = "gpu-runtime";
pub(super) const OPTIONAL: &[&str] = &[RUNTIME, "flashsfm", "vggt-mu", "instantgs"];
pub(super) const ENGINES: &[&str] = &["flashsfm", "vggt-mu", "instantgs"];
pub(super) const MODELS: &[&str] = &["sam", "dino"];

struct Entry {
    id: &'static str,
    name: &'static str,
    version: &'static str,
    zh: &'static str,
    en: &'static str,
    license: &'static str,
}
macro_rules! entry {
    ($id:literal,$name:literal,$version:literal,$zh:literal,$en:literal,$license:literal) => {
        Entry {
            id: $id,
            name: $name,
            version: $version,
            zh: $zh,
            en: $en,
            license: $license,
        }
    };
}
const ENTRIES: &[Entry] = &[
    entry!(
        "ffmpeg",
        "FFmpeg / FFprobe",
        "bundled",
        "读取多种格式的视频，按原始时间戳提取画面。",
        "Read video formats and extract frames at their original timestamps.",
        "FFmpeg"
    ),
    entry!(
        "colmap",
        "COLMAP",
        "bundled",
        "重建较慢，定位精度优先。",
        "Slower reconstruction, precise camera positions.",
        "COLMAP"
    ),
    entry!(
        "flashsfm",
        "FlashSfM",
        "0.1.0-cba6ac9",
        "重建快，先看整体结构。",
        "Fast reconstruction for a first look at the structure.",
        "Apache-2.0"
    ),
    entry!(
        "vggt-mu",
        "VGGT-μ + COLMAP",
        "1.0.0-2d751cf",
        "少图定位快，注重结构。",
        "Fast poses from a few photos, focused on structure.",
        "MIT + DINOv3"
    ),
    entry!(
        "brush",
        "Brush",
        "bundled",
        "训练较慢，纹理细节优先。",
        "Slower training, finer texture detail.",
        "Brush"
    ),
    entry!(
        "instantgs",
        "InstantGS",
        "0.1.0-ead9118",
        "训练快，先看整体效果。",
        "Fast training for a first look at the model.",
        "Apache-2.0"
    ),
    entry!(
        "moge",
        "MoGe-2",
        "bundled",
        "估计画面深度和表面方向，帮助训练时减少漂浮点。",
        "Estimate depth and surface orientation to help reduce floating artifacts.",
        "MoGe-2"
    ),
    entry!(
        "sam",
        "SAM 2.1 Small",
        "2.1",
        "分割选中的目标，方便消除局部物体或保留主体。",
        "Segment selected objects to remove distractions or keep a subject.",
        "SAM 2.1"
    ),
    entry!(
        "dino",
        "Grounding DINO Tiny",
        "model",
        "按文字查找目标，配合分割模型批量消除。",
        "Find objects from a text description for batch removal with segmentation.",
        "Grounding DINO"
    ),
    entry!(
        "gpu-runtime",
        "GPU runtime",
        "2.8.0-cu128.1",
        "扩展引擎共用一份计算环境，安装其他引擎时可复用。",
        "Share one local computing environment across compatible engines.",
        "CPython + PyTorch + NVIDIA CUDA"
    ),
];

pub(super) fn metadata(id: &str) -> Value {
    let Some(e) = ENTRIES.iter().find(|e| e.id == id) else {
        return Value::Null;
    };
    let deps = if ENGINES.contains(&id) {
        vec![RUNTIME]
    } else {
        vec![]
    };
    json!({"id":e.id,"name":e.name,"version":e.version,"description":{"zh":e.zh,"en":e.en},
        "dependencies":deps,"license":e.license,"parameters":parameters::schema(e.id)})
}

fn invalid() -> ServiceError {
    ServiceError::new("COMPONENT_INVALID", "组件清单不完整或版本不匹配")
}

fn parse(bytes: &[u8]) -> Result<Vec<Package>> {
    let packages: Vec<Package> = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    let mut seen = HashSet::new();
    for package in &packages {
        let id = package.id.as_str();
        package.validate()?;
        if !OPTIONAL.contains(&id) || !seen.insert(id) || metadata(id)["version"] != package.version
        {
            return Err(invalid());
        }
    }
    if !packages.is_empty() && !seen.contains(RUNTIME) {
        return Err(invalid());
    }
    Ok(packages)
}
pub(super) fn packages() -> Result<Vec<Package>> {
    parse(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/optional-engines.json"
    )))
}

// These archives are data only. Keep them out of the executable component
// store (including its cleanup, migrations and shared runtime dependencies).
pub(super) fn model_packages() -> Result<Vec<Package>> {
    let entries: Vec<Package> =
        serde_json::from_slice(include_bytes!("../../../config/optional-models.json"))
            .map_err(|_| invalid())?;
    if entries.len() != MODELS.len() {
        return Err(invalid());
    }
    for &id in MODELS {
        let p = find(&entries, id)?;
        p.validate()?;
        let size = crate::mask_models::model_bytes(id).ok_or_else(invalid)?;
        if crate::mask_models::model_revision(id) != Some(p.version.as_str())
            || !p.url.is_empty()
            || p.payload_sha256.is_none()
            || !(size..=size.saturating_add(65536)).contains(&p.installed_bytes)
        {
            return Err(invalid());
        }
    }
    Ok(entries)
}

pub(super) fn offline_packages() -> Result<Vec<Package>> {
    let mut entries = packages()?;
    entries.extend(model_packages()?);
    Ok(entries)
}

/// The share follows the exact set of archives, not the application version
/// or the serialization/line endings of the embedded index.
pub(crate) fn catalog_id() -> Option<String> {
    use sha2::{Digest, Sha256};
    let mut entries = offline_packages().ok()?;
    if entries.is_empty() {
        return None;
    }
    entries.sort_by(|a, b| a.id.cmp(&b.id));
    let mut hash = Sha256::new();
    for p in entries {
        hash.update(format!("{}:{}\n", p.id, p.sha256.to_ascii_lowercase()));
    }
    Some(format!("{:x}", hash.finalize()))
}
pub(super) fn find<'a>(list: &'a [Package], id: &str) -> Result<&'a Package> {
    list.iter()
        .find(|p| p.id == id)
        .ok_or_else(|| ServiceError::new("COMPONENT_UNAVAILABLE", "当前构建未收录此组件包"))
}
pub(super) fn required(package: &Package) -> u64 {
    // Imports stream from an existing file. Only reserve a fresh generation
    // plus room for the index/metadata, never a second copy of the archive.
    let reserve = if MODELS.contains(&package.id.as_str()) {
        crate::mask_models::SPACE_RESERVE
    } else {
        32 * 1024 * 1024
    };
    package.installed_bytes.saturating_add(reserve)
}

pub(super) fn list(
    root: &Path,
    hardware: &hardware::Snapshot,
    packages: &[Package],
    engines: &crate::engines::EnginePaths,
) -> Value {
    use crate::desktop::cli::discovery;
    let core = discovery::engine_status(engines);
    let models = discovery::model_status(engines);
    let model = |id: &str| models.as_array()?.iter().find(|m| m["id"] == id);
    let local_hint = |id: &str| -> Option<&str> {
        if id == "ffmpeg"
            && core
                .as_array()?
                .iter()
                .any(|e| e["name"] == "ffprobe" && e["present"] != true)
        {
            return Some("missing");
        }
        let entry = match id {
            "sam" | "dino" => model(id),
            "moge" => model(ooo_splat_inference::MOGE2_MODEL_ID),
            _ => core.as_array()?.iter().find(|m| m["name"] == id),
        }?;
        entry["state"].as_str()
    };
    let free = hardware::disk(root);
    let shared = packages
        .iter()
        .find(|p| p.id == RUNTIME)
        .is_some_and(|p| super::state(root, p).installed);
    let items: Vec<_> = ENTRIES
        .iter()
        .map(|entry| {
            let id = entry.id;
            let package = packages.iter().find(|p| p.id == id);
            let state = package.filter(|_| OPTIONAL.contains(&id)).map(|p| super::state(root, p)).unwrap_or_default();
            let hint = local_hint(id);
            let compatibility = hardware.check(id, None);
            let installed = state.installed || hint == Some("unverified");
            let invalid = state.invalid || hint == Some("invalid");
            let mut item = metadata(id);
            if matches!(id, "sam" | "dino") {
                if let Some(version) = model(id).and_then(|m| m["version"].as_str()) {
                    item["version"] = json!(version);
                }
            }
            let bytes = crate::mask_models::model_bytes(id).unwrap_or_default();
            let usable = installed
                && !invalid
                && compatibility.allowed()
                && (!ENGINES.contains(&id) || shared);
            let version = state.version.as_deref().or_else(|| {
                if installed {
                    item["version"].as_str()
                } else {
                    None
                }
            });
            let attrs = json!({
                "available": package.is_some() || !OPTIONAL.contains(&id),
                "installed": installed,
                "usable": usable,
                "online": false,
                "installedVersion": version,
                "partial": state.partial,
                "invalid": invalid,
                "installationHint": hint,
                "verified": false,
                "downloadBytes": package.map_or(bytes, |p| p.bytes),
                "installedBytes": if MODELS.contains(&id) { bytes } else { package.map_or(bytes, |p| p.installed_bytes) },
                "requiredBytes": package.map_or(0, required),
                "compatibility": compatibility
            });
            item.as_object_mut()
                .unwrap()
                .extend(attrs.as_object().unwrap().clone());
            item
        })
        .collect();
    let mut result = json!({"root":root,"freeBytes":free,"items":items});
    if packages.iter().any(|p| MODELS.contains(&p.id.as_str())) {
        if let Ok(path) = crate::mask_models::root() {
            result["modelStorage"] = json!({
                "root": path,
                "freeBytes": hardware::disk(&path),
                "sharedVolume": super::store::same_volume(root, &path)
            });
        }
    }
    result
}

pub(crate) fn discovery() -> Value {
    let packages = packages().unwrap_or_default();
    let items: Vec<_> = OPTIONAL
        .iter()
        .map(|id| {
            let mut info = metadata(id);
            info["available"] = json!(packages.iter().any(|p| p.id == *id));
            info
        })
        .collect();
    json!({"items":items,"reconstruction":["colmap","flashsfm","vggt-mu"],"training":["brush","instantgs"],
        "discover":"component list","requiresApproval":true,"ordinaryRgbOnly":true,"automaticAdoption":false})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_entry_has_localized_copy_and_known_identity() {
        let mut ids = HashSet::new();
        for entry in ENTRIES {
            assert!(ids.insert(entry.id));
            for s in [entry.name, entry.version, entry.zh, entry.en, entry.license] {
                assert!(!s.trim().is_empty());
            }
            if ENGINES.contains(&entry.id) {
                assert_eq!(metadata(entry.id)["dependencies"], json!([RUNTIME]));
            }
        }
        packages().unwrap();
    }

    #[test]
    fn broken_duplicate_and_unpinned_index_are_rejected() {
        let pkg = json!({"id":"gpu-runtime","bytes":4,"installedBytes":10,"version":"2.8.0-cu128.1","indexSha256":"5".repeat(64),"sha256":"1".repeat(64),"url":""});
        let accepts = |v: Value| parse(&serde_json::to_vec(&v).unwrap()).is_ok();
        assert!(accepts(json!([pkg])));
        assert!(!accepts(json!([pkg, pkg])));
        for (k, v) in [
            ("url", "http://example.net"),
            ("url", "https://example.net/component#not-a-source"),
            ("url", "https://login@example.net/component"),
            ("unexpected", "not a supported manifest field"),
            ("sha256", "abc"),
            ("indexSha256", ""),
            ("payloadSha256", "not-a-digest"),
            ("version", "other"),
            ("id", "user-script"),
        ] {
            let mut bad = pkg.clone();
            bad[k] = json!(v);
            assert!(!accepts(json!([bad])));
        }
    }
}
