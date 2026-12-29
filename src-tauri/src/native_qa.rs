//! Windows debug builds for real-engine desktop tests. Unlike the simulated
//! harness this only separates local storage, single instance and IPC, and
//! keeps telemetry and update checks offline. Never pick a profile at runtime.
use std::{
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
    sync::OnceLock,
};
use uuid::Uuid;

struct Profile {
    root: PathBuf,
    id: Uuid,
}

fn checked(path: &Path, dir: bool) {
    let meta = std::fs::symlink_metadata(path).expect("Missing native QA profile");
    assert_eq!(meta.file_attributes() & 0x400, 0, "Redirected QA path");
    assert!(if dir { meta.is_dir() } else { meta.is_file() });
}

fn profile() -> &'static Profile {
    static PRIVATE: OnceLock<Profile> = OnceLock::new();
    PRIVATE.get_or_init(|| {
        let root = PathBuf::from(env!("OOOSPLAT_NATIVE_QA_ROOT"));
        assert!(root.is_absolute());
        assert!(matches!(root.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_))));
        assert!(root.components().all(|part| !matches!(part, Component::ParentDir)));
        let tag = root.file_name().unwrap().to_str().unwrap();
        let id = Uuid::parse_str(tag.strip_prefix("qa-").expect("Expected qa-<uuid>")).unwrap();
        assert_eq!(tag, format!("qa-{id}"));
        for parent in root.ancestors() {
            checked(parent, true);
        }
        let marker = root.join(".owner");
        checked(&marker, false);
        assert_eq!(std::fs::read_to_string(marker).unwrap().trim(), tag);
        for name in ["app-data", "webview", "temp"] {
            checked(&root.join(name), true);
        }
        Profile { root, id }
    })
}

pub(crate) fn data() -> PathBuf {
    profile().root.join("app-data")
}

pub(crate) fn namespace() -> String {
    format!("native-qa-{}", profile().id.simple())
}

pub(crate) fn verify_app(identifier: &str) {
    let p = profile();
    assert_eq!(identifier, format!("studio.ooo.qa.x{}", p.id.simple()));
    assert_eq!(
        std::env::var("OOOSPLAT_TELEMETRY_DEBUG").as_deref(),
        Ok("1")
    );
    for (key, subdir) in [
        ("WEBVIEW2_USER_DATA_FOLDER", "webview"),
        ("TEMP", "temp"),
        ("TMP", "temp"),
    ] {
        assert_eq!(
            PathBuf::from(std::env::var_os(key).expect("Incomplete QA environment")),
            p.root.join(subdir)
        );
    }
}
