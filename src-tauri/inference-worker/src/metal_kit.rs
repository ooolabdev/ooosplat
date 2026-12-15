//! Only the standalone diagnostic target uses an Apple app bundle. The sealed
//! manifest retains the original logical paths and all of its byte identities.
//! No installed application code is loaded; only the locked ONNX graph is reusable.
use super::{checked_asset, error, sha256, Result, MOGE2_SHA256};
use std::path::{Path, PathBuf};

const INSTALLED: &str = "Applications/OOOSplat.app/Contents/Resources/engines/inference/bundle/models/moge2-vitb-normal/model.onnx";

pub(super) fn asset(root: &Path, relative: &Path) -> Result<Option<PathBuf>> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let Some(helpers) = exe.parent().filter(|p| p.ends_with("Contents/Helpers")) else {
        return Ok(None);
    };
    let contents = helpers.parent().ok_or_else(|| error("Missing kit root"))?;
    if root.canonicalize()? != contents.join("Resources/bundle") {
        return Err(error("Unexpected diagnostic resource root"));
    }
    let path = match relative.to_str() {
        Some("runtime/ooo-splat-inference-webgpu") => "Helpers/ooo-splat-inference-webgpu",
        Some("runtime/libonnxruntime.1.24.4.dylib") => "Frameworks/libonnxruntime.1.24.4.dylib",
        Some("runtime/libonnxruntime_providers_webgpu.dylib") => {
            "Frameworks/libonnxruntime_providers_webgpu.dylib"
        }
        Some("models/moge2-vitb-normal/model.onnx") => {
            if !contents.join("Resources/REUSE_MODEL").try_exists()? {
                return Ok(None);
            }
            let marker = checked_asset(contents, Path::new("Resources/REUSE_MODEL"))?;
            if std::fs::read_to_string(marker)?.trim() != MOGE2_SHA256 {
                return Err(error("Wrong diagnostic model identity"));
            }
            let home = std::env::var_os("OOOSPLAT_METAL_KIT_HOME").map(PathBuf::from);
            // The app supplies the user's home before starting the isolated worker.
            // Do not accept a configurable model filename or a symlink.
            for base in home.iter().map(PathBuf::as_path).chain([Path::new("/")]) {
                if base.is_absolute() {
                    if let Ok(model) = checked_asset(base, Path::new(INSTALLED)) {
                        if sha256(&model)? == MOGE2_SHA256 {
                            return Ok(Some(model));
                        }
                    }
                }
            }
            return Err(error("Matching installed diagnostic model not found"));
        }
        _ => return Err(error("Unexpected diagnostic asset")),
    };
    checked_asset(contents, Path::new(path)).map(Some)
}
