use super::*;

// Fixed cross-language vector: ooc.payload_sha256("flashsfm", "1", ...)
// for a single runtime file, bin/tool.exe with contents b"tool".
const TOOL_PIN: &str = "88c99d9e1b671771c28f9780810f54db0a638abc85bd5518a56955432440f769";

fn repacked(f: &Fixture) -> Package {
    let mut current = Bundle::files(
        "1",
        &[
            ("NOTICE.txt", b"updated notices"),
            ("bin/tool.exe", b"tool"),
        ],
    )
    .write(&f.base.join("current.ooc"));
    current.payload_sha256 = Some(TOOL_PIN.into());
    current
}

#[tokio::test]
async fn notice_only_repack_reuses_the_original_slot_and_migrates_it_unchanged() {
    let f = Fixture::new();
    let old =
        Bundle::files("1", &[("NOTICE.txt", b"old"), ("bin/tool.exe", b"tool")]).write(&f.source);
    let mut current = repacked(&f);
    f.import(&old).await.unwrap();
    let original = f.checked(&old).await.unwrap();
    let marker = fs::read(f.dir().join(ACTIVE)).unwrap();
    let hint = state(&f.root, &current);
    assert!(hint.installed && !hint.invalid);
    assert_eq!(f.checked(&current).await.unwrap(), original);
    // Compatibility is for reuse only, not for accepting an unpinned archive.
    assert_eq!(
        f.import(&current).await.unwrap_err().code,
        "COMPONENT_INVALID"
    );
    let target = f.base.join("new-store");
    fs::create_dir(&target).unwrap();
    let token = CancellationToken::new();
    migrate(&f.root, &target, std::slice::from_ref(&current), &token)
        .await
        .unwrap();
    let copied = verify(&target, &current, &token).await.unwrap();
    assert_eq!(fs::read(copied.join("NOTICE.txt")).unwrap(), b"old");
    assert_eq!(fs::read(f.dir().join(ACTIVE)).unwrap(), marker);
    assert_eq!(
        fs::read(target.join("flashsfm").join(ACTIVE)).unwrap(),
        marker
    );
    current.payload_sha256 = None;
    assert!(state(&f.root, &current).invalid);
    assert_eq!(
        f.checked(&current).await.unwrap_err().code,
        "COMPONENT_INVALID"
    );
}

#[tokio::test]
async fn new_import_checks_the_runtime_pin_in_addition_to_the_archive_and_index() {
    let f = Fixture::new();
    let mut new = repacked(&f);
    fs::copy(f.base.join("current.ooc"), &f.source).unwrap();
    new.payload_sha256 = Some("f".repeat(64));
    assert_eq!(f.import(&new).await.unwrap_err().code, "COMPONENT_INVALID");
    assert!(!present(&f.root, &new.id).unwrap());
    new.payload_sha256 = Some(TOOL_PIN.into());
    f.import(&new).await.unwrap();
    assert!(f.checked(&new).await.is_ok());
}

#[tokio::test]
async fn repack_does_not_skip_actual_file_verification_or_accept_another_version() {
    let f = Fixture::new();
    let old = Bundle::files("1", &[("bin/tool.exe", b"tool")]).write(&f.source);
    f.import(&old).await.unwrap();
    let mut current = repacked(&f);
    let path = f.checked(&current).await.unwrap().join("bin/tool.exe");
    fs::write(&path, b"evil").unwrap();
    assert_eq!(
        f.checked(&current).await.unwrap_err().code,
        "COMPONENT_INVALID"
    );
    fs::remove_file(path).unwrap();
    assert_eq!(
        f.checked(&current).await.unwrap_err().code,
        "COMPONENT_INVALID"
    );
    current.version = "2".into();
    let hint = state(&f.root, &current);
    assert!(!hint.installed && !hint.invalid);
    assert_eq!(
        f.checked(&current).await.unwrap_err().code,
        "COMPONENT_MISSING"
    );
}

#[tokio::test]
async fn same_version_cannot_bless_different_code_or_hide_extra_files_in_licenses() {
    for (path, bytes) in [
        ("bin/tool.exe", b"evil".as_slice()),
        ("licenses/loader.dll", b"extra"),
        ("licenses/CUDA-LICENSE.txt", b"not a flashsfm notice"),
        ("adapter/NOTICE.txt", b"other"),
    ] {
        let f = Fixture::new();
        let mut files = vec![(path, bytes)];
        if path != "bin/tool.exe" {
            files.insert(0, ("bin/tool.exe", b"tool"));
        }
        let old = Bundle::files("1", &files).write(&f.source);
        f.import(&old).await.unwrap();
        let current = repacked(&f);
        assert!(state(&f.root, &current).invalid, "{path}");
        assert_eq!(
            f.checked(&current).await.unwrap_err().code,
            "COMPONENT_INVALID"
        );
    }
}
