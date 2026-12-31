use super::*;
#[path = "offline_tests.rs"]
mod offline_tests;
#[path = "repack_tests.rs"]
mod repack_tests;
use flate2::{write::GzEncoder, Compression};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, sync::Mutex};

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

/// Deliberately pretty-printed. Re-serializing the parsed JSON would change
/// the digest, even though every field and value remained the same.
struct Bundle {
    package: Package,
    index: Value,
    payload: Vec<u8>,
}

impl Bundle {
    fn new(version: &str) -> Self {
        Self::files(
            version,
            &[
                ("bin/tool.exe", b"tool"),
                ("bin/dependency.dll", b"lib"),
                ("empty", b""),
            ],
        )
    }

    fn files(version: &str, files: &[(&str, &[u8])]) -> Self {
        let entries: Vec<_> = files
            .iter()
            .map(|(path, data)| json!({"path":path, "size":data.len(), "sha256":hash(data)}))
            .collect();
        let payload: Vec<u8> = files
            .iter()
            .flat_map(|(_, data)| data.iter().copied())
            .collect();
        let package = Package {
            id: "flashsfm".into(),
            version: version.into(),
            bytes: 0,
            installed_bytes: payload.len() as u64,
            sha256: String::new(),
            index_sha256: String::new(),
            payload_sha256: None,
            url: String::new(),
        };
        let index = json!({"id":package.id, "version":version, "files":entries});
        Self {
            package,
            index,
            payload,
        }
    }

    fn raw(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(&self.index).unwrap()
    }

    fn plain(&self) -> Vec<u8> {
        let raw = self.raw();
        let mut out = b"OOC1".to_vec();
        out.extend((raw.len() as u32).to_le_bytes());
        out.extend(raw);
        out.extend(&self.payload);
        out
    }

    fn pin(&self, compressed: &[u8]) -> Package {
        Package {
            bytes: compressed.len() as u64,
            sha256: hash(compressed),
            index_sha256: hash(&self.raw()),
            ..self.package.clone()
        }
    }

    fn write(&self, path: &Path) -> Package {
        let bytes = gzip(&self.plain());
        fs::write(path, &bytes).unwrap();
        self.pin(&bytes)
    }
}

pub(super) struct Fixture {
    _temp: tempfile::TempDir,
    pub(super) base: PathBuf,
    pub(super) root: PathBuf,
    source: PathBuf,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        Self {
            _temp: temp,
            source: base.join("package.ooc"),
            root: base.join("private/components"),
            base,
        }
    }

    fn dir(&self) -> PathBuf {
        self.root.join("flashsfm")
    }

    async fn import(&self, package: &Package) -> Result<()> {
        install(
            &self.root,
            package,
            Some(&self.source),
            &CancellationToken::new(),
            |_| {},
        )
        .await
    }

    pub(super) async fn checked(&self, package: &Package) -> Result<PathBuf> {
        verify(&self.root, package, &CancellationToken::new()).await
    }

    pub(super) async fn add(&self, version: &str) -> (Package, PathBuf) {
        let package = Bundle::new(version).write(&self.source);
        self.import(&package).await.unwrap();
        let path = self.checked(&package).await.unwrap();
        (package, path)
    }
}

#[tokio::test]
async fn passive_status_and_offline_install_verify_without_the_archive() {
    let f = Fixture::new();
    let mut package = Bundle::new("1.2").write(&f.source);
    package.url = "https://example.invalid/pinned.ooc".into();
    let encoded = serde_json::to_value(&package).unwrap();
    assert_eq!(encoded["indexSha256"], package.index_sha256);
    assert_eq!(encoded["installedBytes"], 7);
    let hint = state(&f.root, &package);
    assert!(!hint.installed && !hint.invalid && hint.version.is_none());
    assert_eq!(
        f.checked(&package).await.unwrap_err().code,
        "COMPONENT_MISSING"
    );
    assert!(!f.root.exists());

    let progress = Mutex::new(Vec::new());
    install(
        &f.root,
        &package,
        Some(&f.source),
        &CancellationToken::new(),
        |pos| progress.lock().unwrap().push(pos),
    )
    .await
    .unwrap();
    assert_eq!(progress.lock().unwrap().last(), Some(&package.bytes));
    fs::remove_file(&f.source).unwrap();
    let hint = state(&f.root, &package);
    assert!(hint.installed && !hint.invalid);
    assert_eq!(hint.version.as_deref(), Some("1.2"));
    let engine = f.checked(&package).await.unwrap();
    assert_eq!(fs::read(engine.join("bin/tool.exe")).unwrap(), b"tool");
    assert_eq!(fs::metadata(engine.join("empty")).unwrap().len(), 0);
    assert_eq!(cleanup(&f.root, &[]).await.unwrap(), 0);
    assert_eq!(f.checked(&package).await.unwrap(), engine);

    fs::write(f.dir().join("notes.txt"), b"mine").unwrap();
    remove(&f.root, &package.id).await.unwrap();
    remove(&f.root, &package.id).await.unwrap();
    assert_eq!(fs::read(f.dir().join("notes.txt")).unwrap(), b"mine");
    assert!(!engine.exists());
    assert!(!state(&f.root, &package).installed);
}

#[tokio::test]
async fn failures_and_cancellation_keep_the_previous_generation_and_download() {
    let f = Fixture::new();
    let (old, engine) = f.add("old").await;
    let next = Bundle::new("new");
    let mut package = next.write(&f.source);
    let previous = fs::read(f.dir().join(ACTIVE)).unwrap();
    let part = f.dir().join(package.part());
    fs::write(&part, &fs::read(&f.source).unwrap()[..9]).unwrap();
    let hint = state(&f.root, &package);
    assert_eq!(hint.version.as_deref(), Some("old"));
    assert_eq!(hint.partial, 9);
    assert!(!hint.installed && !hint.invalid);

    let token = CancellationToken::new();
    let result = install(&f.root, &package, Some(&f.source), &token, |_| {
        token.cancel()
    })
    .await;
    assert_eq!(result.unwrap_err().code, "CANCELLED");
    assert_eq!(
        verify(&f.root, &old, &token).await.unwrap_err().code,
        "CANCELLED"
    );
    assert_eq!(fs::metadata(&part).unwrap().len(), 9);
    for kind in 0..5 {
        package = next.write(&f.source);
        match kind {
            0 => package.bytes += 1,
            1 => package.installed_bytes += 1,
            2 => package.sha256 = "0".repeat(64),
            3 => package.index_sha256 = "f".repeat(64),
            _ => package.version = "other".into(),
        }
        assert_eq!(
            f.import(&package).await.unwrap_err().code,
            "COMPONENT_INVALID"
        );
    }
    assert_eq!(fs::read(f.dir().join(ACTIVE)).unwrap(), previous);
    assert_eq!(fs::metadata(&part).unwrap().len(), 9);
    assert_eq!(f.checked(&old).await.unwrap(), engine);
}

#[tokio::test]
async fn failed_publication_and_stale_activation_records_do_not_replace_a_live_build() {
    let f = Fixture::new();
    let (old, live) = f.add("old").await;
    let package = Bundle::new("new").write(&f.source);
    let dir = component(&f.root, &package.id, false).unwrap().unwrap();
    // Simulate a stale precondition after the full payload was prepared.
    let result = activate(
        &dir,
        &package,
        disk::source(&f.source).unwrap(),
        None,
        &CancellationToken::new(),
    );
    assert_eq!(result.unwrap_err().code, "COMPONENT_INVALID");
    assert_eq!(dir.names().unwrap().len(), 2);
    assert_eq!(f.checked(&old).await.unwrap(), live);

    let pending = Active::new(&package);
    let contents = serde_json::to_vec(&pending).unwrap();
    let temporary = f.dir().join(pending.temporary());
    let unknown = f.dir().join(Active::new(&package).temporary());
    fs::write(&temporary, &contents).unwrap();
    fs::write(&unknown, &contents).unwrap();
    let selector = f.dir().join(ACTIVE);
    let saved = fs::read(&selector).unwrap();
    fs::write(&selector, &contents).unwrap();
    // The pointer is syntactically valid but its slot is missing.
    assert_eq!(cleanup(&f.root, &[]).await.unwrap(), 0);
    assert!(live.exists() && temporary.exists());
    fs::write(&selector, &saved).unwrap();
    assert_eq!(cleanup(&f.root, &[]).await.unwrap(), contents.len() as u64);
    assert!(!temporary.exists() && unknown.exists());
    assert_eq!(f.checked(&old).await.unwrap(), live);
}

#[test]
fn first_publication_cannot_overwrite_an_unexpected_new_file() {
    let f = Fixture::new();
    let dir = component(&f.root, "flashsfm", true).unwrap().unwrap();
    dir.write_new("pending.tmp", b"new").unwrap();
    dir.write_new(ACTIVE, b"user file").unwrap();
    assert!(dir.publish("pending.tmp", ACTIVE, false).is_err());
    assert_eq!(fs::read(f.dir().join(ACTIVE)).unwrap(), b"user file");
    assert_eq!(fs::read(f.dir().join("pending.tmp")).unwrap(), b"new");
}

#[tokio::test]
async fn corrupt_or_ambiguous_packages_never_publish_even_with_matching_outer_digests() {
    let f = Fixture::new();
    let (old, engine) = f.add("old").await;
    let bundle = Bundle::new("next");
    let plain = bundle.plain();
    let mut bad_magic = plain.clone();
    bad_magic[3] = b'2';
    let mut incorrect_file = plain.clone();
    *incorrect_file.last_mut().unwrap() ^= 1;
    let mut extra = plain.clone();
    extra.push(0);
    let mut bad_crc = gzip(&plain);
    let i = bad_crc.len() - 8;
    bad_crc[i] ^= 1;
    let mut short = gzip(&plain);
    short.pop();
    let cases = [
        gzip(&bad_magic),
        gzip(b"OOC1\xff\xff\xff\xff"),
        gzip(b"OOC1\x01\x00"),
        gzip(&incorrect_file),
        gzip(&plain[..plain.len() - 1]),
        gzip(&extra),
        bad_crc,
        short,
        [gzip(&plain), gzip(b"")].concat(),
        [gzip(&plain), vec![0x01]].concat(),
    ];
    for bytes in cases {
        fs::write(&f.source, &bytes).unwrap();
        let package = bundle.pin(&bytes);
        assert_eq!(
            f.import(&package).await.unwrap_err().code,
            "COMPONENT_INVALID"
        );
        assert_eq!(f.checked(&old).await.unwrap(), engine);
    }
    assert_eq!(fs::read_dir(f.dir()).unwrap().count(), 2);
}

#[tokio::test]
async fn all_names_and_metadata_are_checked_before_extraction() {
    let f = Fixture::new();
    for path in [
        "",
        ".",
        "..",
        "../outside",
        "bin/../../outside",
        "/absolute",
        "a//b",
        "a/./b",
        "dir/",
        r"\\server\share",
        r"bin\tool.exe",
        "C:/temp",
        "C:relative",
        "x:stream",
        "CON.txt",
        "COM¹.dll",
        "lpt9",
        "aux .log",
        "nul/child",
        "a. ",
        "a.",
        "a\0b",
    ] {
        let package = Bundle::files("1", &[(path, b"x")]).write(&f.source);
        assert!(f.import(&package).await.is_err(), "{path:?}");
    }
    for pair in [
        ["a", "a"],
        ["a", "A"],
        ["straße", "STRASSE"],
        ["a", "a/b"],
        ["a/b", "a"],
        ["Dir/a", "dir/b"],
    ] {
        let package = Bundle::files("1", &[(pair[0], b"x"), (pair[1], b"y")]).write(&f.source);
        assert!(f.import(&package).await.is_err(), "{pair:?}");
    }
    let too_long = "x".repeat(256);
    let too_deep = "d/".repeat(64) + "file";
    for path in [too_long, too_deep] {
        let package = Bundle::files("1", &[(&path, b"x")]).write(&f.source);
        assert_eq!(
            f.import(&package).await.unwrap_err().code,
            "COMPONENT_INVALID"
        );
    }
    for field in ["symlink", "mode", "linkTarget"] {
        let mut bundle = Bundle::new("1");
        bundle.index["files"][0][field] = json!("outside");
        assert!(f.import(&bundle.write(&f.source)).await.is_err());
    }
    let mut bundle = Bundle::new("1");
    bundle.index["files"][0]["size"] = json!(u64::MAX);
    assert!(f.import(&bundle.write(&f.source)).await.is_err());
    bundle.index["id"] = json!("gpu-runtime");
    assert!(f.import(&bundle.write(&f.source)).await.is_err());
    assert!(!f.dir().join(ACTIVE).exists());
    assert_eq!(fs::read_dir(f.dir()).unwrap().count(), 0);
}

#[tokio::test]
async fn verification_rejects_changes_even_if_the_local_index_and_selector_are_rewritten() {
    let f = Fixture::new();
    let (package, engine) = f.add("1").await;
    let path = engine.join("bin/tool.exe");
    fs::write(&path, b"evil").unwrap();
    assert!(f.checked(&package).await.is_err());

    let fake = Bundle::files(
        "1",
        &[
            ("bin/tool.exe", b"evil"),
            ("bin/dependency.dll", b"lib"),
            ("empty", b""),
        ],
    );
    let index = engine
        .parent()
        .unwrap()
        .join(format!("index-{}.json", package.index_sha256));
    fs::write(&index, fake.raw()).unwrap();
    assert!(f.checked(&package).await.is_err());
    let active = f.dir().join(ACTIVE);
    let mut record: Active = serde_json::from_slice(&fs::read(&active).unwrap()).unwrap();
    record.index_sha256 = hash(&fake.raw());
    fs::rename(index, engine.parent().unwrap().join(record.index())).unwrap();
    fs::write(active, serde_json::to_vec(&record).unwrap()).unwrap();
    assert!(state(&f.root, &package).invalid);
    assert!(f.checked(&package).await.is_err());
}

#[tokio::test]
async fn cleanup_preserves_live_unrecognized_and_ambiguous_generations() {
    let f = Fixture::new();
    let (old, retired) = f.add("old").await;
    let (current, live) = f.add("current").await;
    assert_ne!(retired, live);
    let foreign = retired.join("other.dll");
    fs::write(&foreign, b"user file").unwrap();
    let stale = f.dir().join(old.part());
    let keep = f.dir().join(current.part());
    fs::write(&stale, b"old").unwrap();
    fs::write(&keep, b"current").unwrap();
    let unknown = f.dir().join("download-other.part");
    fs::write(&unknown, b"not a download").unwrap();
    assert_eq!(
        cleanup(&f.root, std::slice::from_ref(&current))
            .await
            .unwrap(),
        3
    );
    assert!(!stale.exists() && keep.exists() && unknown.exists());
    assert_eq!(fs::read(&foreign).unwrap(), b"user file");
    fs::remove_file(&foreign).unwrap();

    let active = f.dir().join(ACTIVE);
    let saved = fs::read(&active).unwrap();
    fs::write(&active, b"broken selector").unwrap();
    assert_eq!(cleanup(&f.root, &[]).await.unwrap(), 0);
    assert!(retired.exists() && live.exists());
    fs::write(&active, &saved).unwrap();
    assert!(cleanup(&f.root, &[]).await.unwrap() >= old.installed_bytes);
    assert!(!retired.exists() && !keep.exists() && unknown.exists());
    assert_eq!(f.checked(&current).await.unwrap(), live);
}

#[tokio::test]
async fn unexpected_payload_members_or_links_block_verification_and_removal() {
    let f = Fixture::new();
    let (package, engine) = f.add("1").await;
    let unknown = engine.join("bin/injected.dll");
    fs::write(&unknown, b"foreign").unwrap();
    assert!(f.checked(&package).await.is_err());
    assert!(remove(&f.root, &package.id).await.is_err());
    assert_eq!(fs::read(&unknown).unwrap(), b"foreign");
    fs::remove_file(&unknown).unwrap();
    let alias = f.base.join("alias");
    for path in [engine.join("bin/tool.exe"), f.dir().join(ACTIVE)] {
        fs::hard_link(&path, &alias).unwrap();
        assert!(f.checked(&package).await.is_err());
        assert!(remove(&f.root, &package.id).await.is_err());
        assert!(path.exists() && alias.exists());
        fs::remove_file(&alias).unwrap();
    }
    assert_eq!(f.checked(&package).await.unwrap(), engine);
    fs::hard_link(&f.source, &alias).unwrap();
    assert!(f.import(&package).await.is_err());
    fs::remove_file(&alias).unwrap();
    fs::hard_link(&f.source, f.dir().join(package.part())).unwrap();
    assert!(state(&f.root, &package).invalid);
    assert!(
        install(&f.root, &package, None, &CancellationToken::new(), |_| {})
            .await
            .is_err()
    );
    assert_eq!(hash(&fs::read(&f.source).unwrap()), package.sha256);
}

#[tokio::test]
async fn linked_ancestors_and_subdirectories_never_redirect_a_store_operation() {
    fn link(target: &Path, name: &Path) -> bool {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, name).unwrap();
        #[cfg(windows)]
        match std::os::windows::fs::symlink_dir(target, name) {
            Ok(()) => {}
            Err(error) if error.raw_os_error() == Some(1314) => return false,
            Err(error) => panic!("{error}"),
        }
        true
    }

    let f = Fixture::new();
    let (package, engine) = f.add("1").await;
    let alias = f.base.join("alias");
    if !link(f.root.parent().unwrap(), &alias) {
        return;
    }
    let linked = alias.join("components");
    assert!(state(&linked, &package).invalid);
    assert!(present(&linked, &package.id).is_err());
    assert!(remove(&linked, &package.id).await.is_err());
    assert!(cleanup(&linked, &[]).await.is_err());
    let empty = f.root.parent().unwrap().join("empty");
    fs::create_dir(&empty).unwrap();
    let token = CancellationToken::new();
    let packages = std::slice::from_ref(&package);
    assert!(migrate(&f.root, &alias.join("empty"), packages, &token)
        .await
        .is_err());
    assert!(migrate(&linked, &empty, packages, &token).await.is_err());
    assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
    assert!(install(
        &linked,
        &package,
        Some(&f.source),
        &CancellationToken::new(),
        |_| {}
    )
    .await
    .is_err());
    let outside = f.base.join("outside");
    fs::rename(engine.join("bin"), &outside).unwrap();
    assert!(link(&outside, &engine.join("bin")));
    assert!(f.checked(&package).await.is_err());
    assert!(remove(&f.root, &package.id).await.is_err());
    assert!(migrate(&f.root, &empty, packages, &token).await.is_err());
    assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
    assert_eq!(fs::read(outside.join("tool.exe")).unwrap(), b"tool");
}

#[tokio::test]
async fn completed_download_can_be_activated_offline_and_bad_ids_cannot_escape() {
    let f = Fixture::new();
    let bundle = Bundle::new("1");
    let mut package = bundle.write(&f.source);
    let token = CancellationToken::new();
    assert_eq!(
        install(&f.root, &package, None, &token, |_| {})
            .await
            .unwrap_err()
            .code,
        "COMPONENT_OFFLINE_ONLY"
    );
    fs::rename(&f.source, f.dir().join(package.part())).unwrap();
    assert_eq!(state(&f.root, &package).partial, package.bytes);
    install(&f.root, &package, None, &token, |_| {})
        .await
        .unwrap();
    assert_eq!(state(&f.root, &package).partial, 0);
    f.checked(&package).await.unwrap();
    package.id = "../flashsfm".into();
    assert!(state(&f.root, &package).invalid);
    assert!(install(&f.root, &package, None, &token, |_| {})
        .await
        .is_err());
    assert!(remove(&f.root, &package.id).await.is_err());
    assert!(f.dir().join(ACTIVE).exists());
}

#[tokio::test]
async fn migration_copy_is_independent_and_omits_idle_generations_and_partial_downloads() {
    let f = Fixture::new();
    let target = f.base.join("moved");
    fs::create_dir(&target).unwrap();
    let token = CancellationToken::new();
    assert!(!present(&f.root, "flashsfm").unwrap());
    let (old, retired) = f.add("old").await;
    let (new, live) = f.add("new").await;
    assert!(present(&f.root, "flashsfm").unwrap());
    assert!(!state(&f.root, &old).installed);
    let partial = f.dir().join(new.part());
    fs::write(&partial, b"\x1f\x8b").unwrap();
    let mut runtime = Bundle::new("2.8");
    runtime.package.id = "gpu-runtime".into();
    runtime.index["id"] = json!("gpu-runtime");
    let runtime = runtime.write(&f.source);
    f.import(&runtime).await.unwrap();
    let selected = fs::read(f.dir().join(ACTIVE)).unwrap();
    let packages = [new.clone(), runtime.clone()];
    migrate(&f.root, &target, &packages, &token).await.unwrap();
    assert_eq!(fs::read(f.dir().join(ACTIVE)).unwrap(), selected);
    assert!(retired.exists() && live.exists() && partial.exists());
    assert_eq!(fs::read_dir(target.join(&new.id)).unwrap().count(), 2);
    assert_eq!(state(&target, &new).partial, 0);
    for package in &packages {
        assert!(present(&target, &package.id).unwrap());
        let engine = verify(&target, package, &token).await.unwrap();
        assert!(engine.starts_with(&target));
        f.checked(package).await.unwrap();
    }
    fs::write(live.join("bin/tool.exe"), b"evil").unwrap();
    assert!(f.checked(&new).await.is_err());
    assert!(verify(&target, &new, &token).await.is_ok());
    remove(&target, &new.id).await.unwrap();
    assert!(!present(&target, &new.id).unwrap());
    assert!(present(&target, &runtime.id).unwrap());
    assert!(present(&f.root, &new.id).unwrap());
}

#[tokio::test]
async fn migration_requires_an_existing_empty_and_disjoint_destination_even_before_installation() {
    let f = Fixture::new();
    let target = f.base.join("empty");
    let token = CancellationToken::new();
    assert!(migrate(&f.root, &target, &[], &token).await.is_err());
    assert!(!target.exists());
    fs::create_dir(&target).unwrap();
    migrate(&f.root, &target, &[], &token).await.unwrap();
    assert!(!f.root.exists());
    assert!(migrate(&target, &target, &[], &token).await.is_err());
    assert!(migrate(&target.join("uncreated"), &target, &[], &token)
        .await
        .is_err());
    fs::create_dir_all(&f.root).unwrap();
    let child = f.root.join("child");
    fs::create_dir(&child).unwrap();
    assert!(migrate(&f.root, &child, &[], &token).await.is_err());
    fs::remove_dir(&child).unwrap();
    fs::write(target.join("personal"), b"keep me").unwrap();
    assert!(migrate(&f.root, &target, &[], &token).await.is_err());
    assert_eq!(fs::read(target.join("personal")).unwrap(), b"keep me");
    assert_eq!(fs::read_dir(&f.root).unwrap().count(), 0);
}

#[tokio::test]
async fn migration_refuses_unknown_unpinned_or_tampered_sources_and_rolls_back_new_files() {
    let f = Fixture::new();
    let target = f.base.join("empty");
    fs::create_dir(&target).unwrap();
    let (package, live) = f.add("1").await;
    let wrong = Bundle::new("2").write(&f.source);
    let token = CancellationToken::new();
    let packages = std::slice::from_ref(&package);
    let selected = fs::read(f.dir().join(ACTIVE)).unwrap();
    assert!(migrate(&f.root, &target, &[], &token).await.is_err());
    assert!(migrate(&f.root, &target, &[wrong], &token).await.is_err());
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(
        migrate(&f.root, &target, packages, &cancelled)
            .await
            .unwrap_err()
            .code,
        "CANCELLED"
    );
    for extra in [
        f.root.join("unknown"),
        f.dir().join("notes"),
        live.join("bin/extra.exe"),
    ] {
        fs::write(&extra, b"foreign").unwrap();
        assert!(migrate(&f.root, &target, packages, &token).await.is_err());
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        assert_eq!(fs::read(&extra).unwrap(), b"foreign");
        fs::remove_file(extra).unwrap();
    }
    fs::write(live.join("bin/tool.exe"), b"evil").unwrap();
    assert!(migrate(&f.root, &target, packages, &token).await.is_err());
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
    assert_eq!(fs::read(f.dir().join(ACTIVE)).unwrap(), selected);
    assert_eq!(fs::read(live.join("bin/tool.exe")).unwrap(), b"evil");
    fs::write(f.dir().join(ACTIVE), b"malformed").unwrap();
    assert!(present(&f.root, &package.id).is_err());
    assert!(present(&f.root, "unrecognized").is_err());
}
