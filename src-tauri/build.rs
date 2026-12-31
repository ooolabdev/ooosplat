use std::{env, fs, path::PathBuf};

fn inference_manifest_bytes(manifest_dir: &std::path::Path) -> (PathBuf, Vec<u8>) {
    #[cfg(feature = "e2e")]
    {
        const ROOT: &str = "OOOSPLAT_E2E_BUNDLED_ENGINES_ROOT";
        const SHA: &str = "OOOSPLAT_E2E_BUNDLED_MANIFEST_SHA256";
        println!("cargo:rerun-if-env-changed={ROOT}");
        println!("cargo:rerun-if-env-changed={SHA}");
        match (env::var_os(ROOT), env::var_os(SHA)) {
            (None, None) => {}
            (Some(root), Some(sha)) => {
                let root = PathBuf::from(root);
                assert!(root.is_absolute(), "{ROOT} must be absolute");
                // The fixture verifies the digest when staging the case. Embed
                // the same raw bytes for the runtime's exact manifest check.
                assert!(
                    sha.to_str().is_some_and(|s| s.len() == 64
                        && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))),
                    "{SHA} must be a lowercase SHA-256 digest"
                );
                let path = root.join("inference/bundle/resources.json");
                println!("cargo:rerun-if-changed={}", path.display());
                let bytes = fs::read(&path).expect("failed to read E2E bundled inference manifest");
                assert!(!bytes.is_empty(), "empty E2E bundled inference manifest");
                return (path, bytes);
            }
            _ => panic!("{ROOT} and {SHA} must be set together"),
        }
    }

    // Bind the installed manifest to the application that was packaged with
    // it. A development/test build can have no resource pack. The formal
    // beforeBuild hook verifies the complete pack before compiling the app.
    let inference_manifest = manifest_dir.join("../engines/inference/bundle/resources.json");
    let watch = if inference_manifest.is_file() {
        inference_manifest.clone()
    } else {
        manifest_dir.join("../engines/inference")
    };
    println!("cargo:rerun-if-changed={}", watch.display());
    let bytes = match fs::read(&inference_manifest) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("failed to read bundled inference manifest: {error}"),
    };
    (inference_manifest, bytes)
}

// The signed-off manifest pins digests, not installed lengths. Record lengths
// from the same bundle so the UI can spot truncation without hashing DLLs.
// This table is never used as authorization to load an executable or model.
fn preview_lengths(manifest: &std::path::Path, bytes: &[u8]) -> Vec<u8> {
    let mut sizes = std::collections::BTreeMap::new();
    if let Ok(doc) = serde_json::from_slice::<serde_json::Value>(bytes) {
        let root = manifest.parent().expect("inference bundle root");
        let files = [&doc["worker"], &doc["runtime"], &doc["webgpu"]["plugin"]]
            .into_iter()
            .chain(doc["runtimeLibraries"].as_array().into_iter().flatten());
        for asset in files {
            let Some(name) = asset["path"].as_str() else {
                continue;
            };
            let path = std::path::Path::new(name);
            if !path
                .components()
                .all(|p| matches!(p, std::path::Component::Normal(_)))
            {
                continue;
            }
            let path = root.join(path);
            if let Ok(meta) = path.symlink_metadata() {
                if meta.is_file() {
                    println!("cargo:rerun-if-changed={}", path.display());
                    sizes.insert(name.to_owned(), meta.len());
                }
            }
        }
    }
    serde_json::to_vec(&sizes).expect("serialize inference preview lengths")
}

fn main() {
    // A private profile is bound at compile time for real-engine Windows QA.
    // A runtime environment variable can never redirect an installed client.
    println!("cargo:rustc-check-cfg=cfg(ooosplat_native_qa)");
    println!("cargo:rerun-if-env-changed=OOOSPLAT_NATIVE_QA_ROOT");
    if env::var_os("OOOSPLAT_NATIVE_QA_ROOT").is_some() {
        assert!(
            env::var("PROFILE").as_deref() == Ok("debug")
                && env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
                && env::var_os("CARGO_FEATURE_E2E").is_none(),
            "A private native QA profile requires an ordinary debug Windows build"
        );
        println!("cargo:rustc-cfg=ooosplat_native_qa");
    }
    let manifest_dir = PathBuf::from(
        env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set by Cargo"),
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    // Optional native code is trusted by content at build time, never by a
    // manifest supplied by a running client, a download server or a local zip.
    const INDEX: &str = "OOOSPLAT_COMPONENT_INDEX";
    println!("cargo:rerun-if-env-changed={INDEX}");
    let index = env::var_os(INDEX)
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_dir.join("../config/optional-engines.json"));
    assert!(
        index.is_absolute(),
        "component index must be an absolute path"
    );
    println!("cargo:rerun-if-changed={}", index.display());
    let bytes = fs::read(index).expect("failed to read optional component index");
    assert!(bytes.len() <= 128 * 1024, "component index too large");
    fs::write(out.join("optional-engines.json"), bytes).expect("embed component index");
    let (manifest_path, manifest) = inference_manifest_bytes(&manifest_dir);
    fs::write(
        out.join("inference-preview-lengths.json"),
        preview_lengths(&manifest_path, &manifest),
    )
    .expect("failed to embed inference preview lengths");
    fs::write(out.join("bundled-inference-manifest.json"), manifest)
        .expect("failed to embed inference manifest");
    if matches!(
        (
            env::var("CARGO_CFG_TARGET_OS").as_deref(),
            env::var("CARGO_CFG_TARGET_ARCH").as_deref()
        ),
        (Ok("linux"), Ok("x86_64")) | (Ok("macos"), Ok("aarch64"))
    ) {
        // A diagnostic pack can have identical resources.json. Bind the
        // release provenance independently. Missing proof leaves CPU usable.
        let info = manifest_path.with_file_name("BUILD-INFO.json");
        if info.exists() || manifest_path.exists() {
            let watch = if info.exists() {
                &info
            } else {
                info.parent().unwrap()
            };
            println!("cargo:rerun-if-changed={}", watch.display());
        }
        let bytes = info
            .symlink_metadata()
            .ok()
            .filter(|m| m.is_file() && m.len() <= 64 * 1024)
            .and_then(|_| fs::read(&info).ok())
            .unwrap_or_default();
        fs::write(out.join("native-inference-build-info.json"), bytes)
            .expect("failed to embed native inference provenance");
    }
    let endpoint_path = manifest_dir.join("../config/telemetry-endpoint.txt");
    println!("cargo:rerun-if-changed={}", endpoint_path.display());

    let endpoint = fs::read_to_string(&endpoint_path)
        .unwrap_or_else(|error| {
            panic!(
                "failed to read telemetry endpoint from {}: {error}",
                endpoint_path.display()
            )
        })
        .trim()
        .to_owned();
    assert!(
        !endpoint.is_empty(),
        "telemetry endpoint configuration must not be empty"
    );
    println!("cargo:rustc-env=OOOSPLAT_TELEMETRY_ENDPOINT={endpoint}");

    let mut attributes = tauri_build::Attributes::new();
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        // Tauri's resource compiler links its default manifest only to bin
        // targets, not the library test harness. MCP's app-level export host
        // also brings in rfd/TaskDialogIndirect there, which requires comctl32 v6
        // before any Rust code can run. Let the linker embed that same dependency
        // in every MSVC image, with no duplicate RT_MANIFEST from Tauri's .res.
        // Keep Tauri's icons/version resources and the previous no-UAC manifest.
        attributes = attributes
            .windows_attributes(tauri_build::WindowsAttributes::new_without_app_manifest());
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTUAC:NO");
        println!("cargo:rustc-link-arg=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'");
    }
    tauri_build::try_build(attributes).expect("failed to build Tauri resources")
}
