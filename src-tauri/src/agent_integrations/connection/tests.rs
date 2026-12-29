use super::*;
use crate::agent_integrations::managed::Managed;
use std::fs;

// No discovery, HOME, real client installation or running executable.
struct Fixture {
    _temp: tempfile::TempDir,
    base: PathBuf,
    data: PathBuf,
    root: PathBuf,
    package: Package,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temp.path()).unwrap();
        let data = base.join("app data");
        fs::create_dir(&data).unwrap();
        let package = Package::new(base.join("OOOSplat 本机/ooosplat"), Some(Client::Dsh)).unwrap();
        let root = base.join(".dsh/skills");
        Self {
            _temp: temp,
            base,
            data,
            root,
            package,
        }
    }

    fn copy_skill(&self) -> PathBuf {
        let dir = self.root.join("ooosplat");
        fs::create_dir_all(dir.join("references")).unwrap();
        for (name, bytes) in self.package.files() {
            fs::write(dir.join(name), bytes).unwrap();
        }
        dir
    }

    fn verify(&self) -> Result<()> {
        verify_manual(&self.data, Client::Dsh, &self.root, &self.package)
    }

    fn export(&self) -> Result<PathBuf> {
        guide(
            &self.data,
            Some(Client::Dsh),
            Some(&self.root),
            &self.package,
        )
    }
}

const BOTH: Preferences = Preferences {
    manual: true,
    disabled: true,
};

#[test]
fn preferences_are_private_per_client_and_never_repair_bad_data() {
    let fixture = Fixture::new();
    let data = &fixture.data;
    let dir = data.join(PREFERENCES);
    assert_eq!(
        preferences(data, Client::Codex).unwrap(),
        Preferences::default()
    );
    assert!(!dir.exists());
    save(data, Client::Codex, BOTH).unwrap();
    assert_eq!(preferences(data, Client::Codex).unwrap(), BOTH);
    assert_eq!(
        preferences(data, Client::Claude).unwrap(),
        Preferences::default()
    );
    let file = dir.join("codex.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        for path in [&dir, &file] {
            assert_eq!(fs::metadata(path).unwrap().mode() & 0o077, 0);
        }
    }
    fs::copy(&file, dir.join("claude.json")).unwrap();
    assert!(preferences(data, Client::Claude).is_err());
    save(data, Client::Codex, Preferences::default()).unwrap();
    assert_eq!(
        preferences(data, Client::Codex).unwrap(),
        Preferences::default()
    );
    for damaged in [
        vec![],
        vec![b' '; 1024],
        br#"{"client":"codex","preferences":{"manual":true}}"#.to_vec(),
        br#"{"client":"codex","preferences":{"manual":false,"disabled":true,"extra":true}}"#
            .to_vec(),
    ] {
        fs::write(&file, &damaged).unwrap();
        assert!(preferences(data, Client::Codex).is_err());
        assert!(save(data, Client::Codex, BOTH).is_err());
        assert_eq!(fs::read(&file).unwrap(), damaged);
    }
}

#[test]
fn manual_verification_checks_the_exact_tree_and_never_claims_it() {
    let fixture = Fixture::new();
    assert!(fixture.verify().is_err());
    assert!(!fixture.root.exists());
    let target = fixture.copy_skill();
    fixture.verify().unwrap();
    let managed = Managed::new(&fixture.data, Client::Dsh, &fixture.root);
    assert_eq!(managed.inspect(&fixture.package.files()), State::Conflict);
    assert_eq!(fs::read_dir(&fixture.data).unwrap().count(), 0);
    let extra = target.join("references/extra");
    fs::create_dir(&extra).unwrap();
    assert!(fixture.verify().is_err());
    fs::remove_dir(extra).unwrap();
    let command = target.join("references/command.json");
    fs::remove_file(&command).unwrap();
    assert!(fixture.verify().is_err());
    assert!(!command.exists());
    fs::write(&command, b"{}").unwrap();
    assert!(fixture.verify().is_err());
    fixture.export().unwrap(); // Let a user with a conflict read the instructions.
    assert_eq!(fs::read(command).unwrap(), b"{}");
    assert!(!fixture.data.join("agent-integrations").exists());
}

#[test]
fn existing_managed_or_corrupt_receipts_block_even_an_exact_copy() {
    let fixture = Fixture::new();
    let managed = Managed::new(&fixture.data, Client::Dsh, &fixture.root);
    managed.install(&fixture.package.files(), false).unwrap();
    let receipt = fixture.data.join("agent-integrations/dsh.json");
    for bytes in [fs::read(&receipt).unwrap(), Vec::new()] {
        fs::write(&receipt, &bytes).unwrap();
        fixture.export().unwrap();
        assert!(fixture.verify().is_err());
        assert_eq!(fs::read(&receipt).unwrap(), bytes);
    }
}

#[test]
fn a_file_in_place_of_the_skill_directory_does_not_block_instructions() {
    let fixture = Fixture::new();
    fs::create_dir_all(&fixture.root).unwrap();
    let target = fixture.root.join("ooosplat");
    fs::write(&target, b"user data").unwrap();
    let setup = fixture.export().unwrap();
    let text = fs::read_to_string(setup).unwrap();
    assert!(text.contains("stop and ask the user"));
    assert!(fixture.verify().is_err());
    assert_eq!(fs::read(&target).unwrap(), b"user data");
    assert_eq!(fs::read_dir(&fixture.root).unwrap().count(), 1);
}

fn manifest(text: &str) -> serde_json::Value {
    let json = text
        .split_once("```json\n")
        .unwrap()
        .1
        .split_once("\n```")
        .unwrap()
        .0;
    serde_json::from_str(json).unwrap()
}

#[test]
fn guide_is_content_addressed_client_specific_and_does_not_touch_the_profile() {
    let mut fixture = Fixture::new();
    fixture.root = fixture.base.join("本机 $(example) ```\u{2028}name/skills");
    let setup = fixture.export().unwrap();
    assert!(setup.is_absolute() && setup.starts_with(fixture.data.join(GUIDES)));
    assert!(setup.ends_with("SETUP.md"));
    assert_eq!(fixture.export().unwrap(), setup);
    assert!(!fixture.root.exists());
    let text = fs::read_to_string(&setup).unwrap();
    let info = manifest(&text);
    assert_eq!(info["client"], "dsh");
    assert_eq!(
        info["target"],
        fixture.root.join("ooosplat").to_str().unwrap()
    );
    assert_eq!(text.matches("```").count(), 2);
    assert!(!text.contains('\u{2028}'));
    assert!(!text.contains("$(example)"));
    assert!(text.contains("Codex") && text.contains("MCP"));
    assert!(text.contains("capabilities --json") && text.contains("control status --json"));
    assert!(!text.contains("control connect"));
    let source = setup.parent().unwrap().join("ooosplat");
    for (name, bytes) in fixture.package.files() {
        assert_eq!(fs::read(source.join(name)).unwrap(), bytes);
        assert_eq!(info["sha256"][name], format!("{:x}", Sha256::digest(bytes)));
    }
    let moved = Package::new(fixture.base.join("new/ooosplat"), Some(Client::Dsh)).unwrap();
    let new = guide(
        &fixture.data,
        Some(Client::Dsh),
        Some(&fixture.root),
        &moved,
    )
    .unwrap();
    assert_ne!(new, setup);
    assert_eq!(fs::read_to_string(&setup).unwrap(), text);
    fs::remove_file(source.join("SKILL.md")).unwrap();
    assert!(fixture.export().is_err());
    assert!(!source.join("SKILL.md").exists());
    fs::write(&new, b"changed").unwrap();
    assert!(guide(
        &fixture.data,
        Some(Client::Dsh),
        Some(&fixture.root),
        &moved
    )
    .is_err());
    assert_eq!(fs::read(new).unwrap(), b"changed");
}

#[test]
fn generic_guide_has_no_client_or_target_and_named_guides_require_a_safe_destination() {
    let fixture = Fixture::new();
    let other = Package::new(fixture.package.executable.clone(), None).unwrap();
    let setup = guide(&fixture.data, None, None, &other).unwrap();
    let info = manifest(&fs::read_to_string(setup).unwrap());
    assert!(info["client"].is_null() && info["target"].is_null());
    assert!(guide(&fixture.data, Some(Client::Dsh), None, &fixture.package).is_err());
    assert!(guide(
        &fixture.data,
        Some(Client::Dsh),
        Some(&fixture.root),
        &other
    )
    .is_err());
    // PathBuf::join normalizes ".." on verbatim Windows paths.
    let mut parent = fixture.base.clone().into_os_string();
    parent.push(std::path::MAIN_SEPARATOR_STR);
    parent.push("..");
    for root in [
        PathBuf::from("relative"),
        fixture.data.clone(),
        parent.into(),
    ] {
        assert!(guide(
            &fixture.data,
            Some(Client::Dsh),
            Some(&root),
            &fixture.package
        )
        .is_err());
    }
    let injection = fixture.base.join("end」unexpected");
    fs::create_dir(&injection).unwrap();
    assert!(guide(&injection, None, None, &other).is_err());
    assert_eq!(fs::read_dir(injection).unwrap().count(), 0);
}

#[test]
fn hard_links_are_never_accepted_as_preferences_skills_or_guide_files() {
    let fixture = Fixture::new();
    let target = fixture.copy_skill();
    let setup = fixture.export().unwrap();
    save(&fixture.data, Client::Dsh, BOTH).unwrap();
    fs::hard_link(
        fixture.data.join(PREFERENCES).join("dsh.json"),
        fixture.base.join("prefs"),
    )
    .unwrap();
    assert!(preferences(&fixture.data, Client::Dsh).is_err());
    assert!(save(&fixture.data, Client::Dsh, Preferences::default()).is_err());
    fs::hard_link(setup, fixture.base.join("setup")).unwrap();
    assert!(fixture.export().is_err());
    fs::hard_link(target.join("SKILL.md"), fixture.base.join("skill")).unwrap();
    assert!(fixture.verify().is_err());
}

#[test]
fn directory_redirects_cannot_read_or_write_outside_the_fixture_profile() {
    let fixture = Fixture::new();
    let outside = fixture.base.join("outside");
    fs::create_dir(&outside).unwrap();
    for path in [
        fixture.data.join(PREFERENCES),
        fixture.data.join(GUIDES),
        fixture.root.clone(),
    ] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        #[cfg(windows)]
        match std::os::windows::fs::symlink_dir(&outside, &path) {
            Ok(()) => {}
            Err(error) if error.raw_os_error() == Some(1314) => return,
            Err(error) => panic!("{error}"),
        }
    }
    assert!(preferences(&fixture.data, Client::Dsh).is_err());
    assert!(save(&fixture.data, Client::Dsh, BOTH).is_err());
    assert!(fixture.verify().is_err());
    let other = Package::new(fixture.package.executable.clone(), None).unwrap();
    assert!(guide(&fixture.data, None, None, &other).is_err());
    assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
}
