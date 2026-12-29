use super::{record::Pending, *};
use std::fs;

// All configuration, including simulated external files, is under this one
// disposable directory. Never ask a client, HOME or the app for real paths.
struct Fixture {
    _temp: tempfile::TempDir,
    base: PathBuf,
    data: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        // On macOS the system temp directory may start with the /var link.
        let base = fs::canonicalize(temp.path()).unwrap();
        let data = base.join("data");
        fs::create_dir(&data).unwrap();
        Self {
            _temp: temp,
            base,
            data,
        }
    }

    fn managed(&self, client: Client) -> Managed {
        let root = self.base.join(client.key()).join("skills");
        Managed::new(&self.data, client, &root)
    }
}

const OLD: &[(&str, &[u8])] = &[
    ("SKILL.md", b"old instructions"),
    ("references/command.json", br#"{"executable":"old"}"#),
    ("agents/openai.yaml", b"old metadata"),
    ("obsolete.txt", b"old extra"),
];
const CURRENT: &[(&str, &[u8])] = &[
    ("SKILL.md", b"current\r\ninstructions\n"),
    ("references/command.json", br#"{"executable":"current"}"#),
    ("references/workflows.md", b"workflow"),
    ("references/review.md", b"\xef\xbb\xbfreview\0"),
];

fn assert_files(managed: &Managed, files: &[(&str, &[u8])]) {
    for (name, bytes) in files {
        assert_eq!(fs::read(managed.target.join(name)).unwrap(), *bytes);
    }
}

fn assert_blocked(managed: &Managed) {
    assert_eq!(managed.inspect(CURRENT), State::Conflict);
    assert_eq!(managed.install(CURRENT, false), Err(State::Conflict));
    assert_eq!(managed.install(CURRENT, true), Err(State::Conflict));
    assert_eq!(managed.update(CURRENT), Err(State::Conflict));
    assert_eq!(managed.remove(), Err(State::Conflict));
}

#[test]
fn bundled_workflows_cover_project_selection_and_training_adoption() {
    // Check the actual embedded guide without installing it or running a CLI.
    let package = crate::agent_integrations::Package {
        executable: PathBuf::new(),
        command: vec![],
    };
    let (_, bytes) = package
        .files()
        .into_iter()
        .find(|(name, _)| *name == "references/workflows.md")
        .expect("bundled workflow guide");
    let guide = std::str::from_utf8(bytes).unwrap();
    for command in [
        "project list",
        "project inspect <id>",
        "project create --name <name>",
        "--project-id <uuid>",
        "--new-project <name>",
        "--from-artifact <id>",
        "artifact list --project-id <uuid>",
        "artifact list --task-id <taskId>",
        "artifact adopt <id> --revision <revision>",
    ] {
        assert!(
            guide.contains(command),
            "Missing workflow guidance for {command}"
        );
    }
}

#[test]
fn inspection_and_startup_never_create_a_profile_or_install_a_new_skill() {
    let fixture = Fixture::new();
    let managed = fixture.managed(Client::Codex);
    assert_eq!(managed.inspect(CURRENT), State::Available);
    managed.update(CURRENT).unwrap();
    assert_eq!(managed.install(CURRENT, true), Err(State::Available));
    managed.remove().unwrap();
    assert!(!fixture.base.join("codex").exists());
    assert!(!fixture.data.join("agent-integrations").exists());
}

#[test]
fn byte_exact_install_is_idempotent_and_clients_are_independent() {
    let fixture = Fixture::new();
    let clients = [
        Client::Codex,
        Client::Claude,
        Client::WorkBuddy,
        Client::Dsh,
    ];
    for client in clients {
        let managed = fixture.managed(client);
        managed.install(CURRENT, false).unwrap();
        assert_eq!(managed.inspect(CURRENT), State::Configured);
        assert_files(&managed, CURRENT);
        let receipt = fixture
            .data
            .join("agent-integrations")
            .join(format!("{}.json", client.key()));
        let original = fs::read(&receipt).unwrap();
        let entry = managed.target.join("SKILL.md");
        let before = fs::metadata(&entry).unwrap();
        #[cfg(windows)]
        let _guard = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(&entry)
                .unwrap()
        };
        managed.install(CURRENT, false).unwrap();
        managed.install(CURRENT, true).unwrap();
        managed.update(CURRENT).unwrap();
        let after = fs::metadata(&entry).unwrap();
        assert_eq!(before.modified().unwrap(), after.modified().unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(before.ino(), after.ino());
        }
        assert_eq!(fs::read(receipt).unwrap(), original);
    }
    let codex = fixture.managed(Client::Codex);
    codex.remove().unwrap();
    codex.remove().unwrap();
    assert!(!codex.target.exists());
    assert!(codex.target.parent().unwrap().is_dir());
    assert!(!codex.receipt.exists());
    for client in &clients[1..] {
        let managed = fixture.managed(*client);
        assert_files(&managed, CURRENT);
        assert_eq!(managed.inspect(CURRENT), State::Configured);
    }
}

#[test]
fn upgrade_adds_and_retires_owned_files_preserving_unknown_entries() {
    let fixture = Fixture::new();
    let managed = fixture.managed(Client::Claude);
    managed.install(OLD, false).unwrap();
    let unknown = managed.target.join("agents").join("mine.yaml");
    fs::write(&unknown, b"custom").unwrap();
    assert_eq!(managed.inspect(CURRENT), State::Repair);
    assert_eq!(managed.install(CURRENT, false), Err(State::Repair));
    assert_files(&managed, OLD);
    managed.update(CURRENT).unwrap();
    assert_files(&managed, CURRENT);
    assert_eq!(managed.inspect(CURRENT), State::Configured);
    assert!(!managed.target.join("obsolete.txt").exists());
    assert!(!managed.target.join("agents").join("openai.yaml").exists());
    managed.remove().unwrap();
    assert_eq!(fs::read(&unknown).unwrap(), b"custom");
    assert!(!managed.target.join("references").exists());
    assert_eq!(managed.inspect(CURRENT), State::Conflict);
}

#[test]
fn explicit_repair_only_restores_known_missing_files_or_directory() {
    let fixture = Fixture::new();
    let managed = fixture.managed(Client::WorkBuddy);
    managed.install(CURRENT, false).unwrap();
    let missing = managed.target.join("references").join("command.json");
    fs::remove_file(&missing).unwrap();
    assert_eq!(managed.inspect(CURRENT), State::Repair);
    assert_eq!(managed.update(OLD), Err(State::Repair));
    assert_eq!(managed.install(CURRENT, false), Err(State::Repair));
    assert!(!missing.exists());
    managed.install(CURRENT, true).unwrap();
    assert_files(&managed, CURRENT);

    for (name, _) in CURRENT {
        fs::remove_file(managed.target.join(name)).unwrap();
    }
    fs::remove_dir(managed.target.join("references")).unwrap();
    fs::remove_dir(&managed.target).unwrap();
    assert_eq!(managed.update(CURRENT), Err(State::Repair));
    assert!(!managed.target.exists());
    managed.install(CURRENT, true).unwrap();
    assert_files(&managed, CURRENT);
    assert_eq!(managed.inspect(CURRENT), State::Configured);
}

#[test]
fn edits_block_repair_and_upgrade_but_removal_relinquishes_only_the_edit() {
    let fixture = Fixture::new();
    let managed = fixture.managed(Client::Dsh);
    managed.install(OLD, false).unwrap();
    let original = fs::read(&managed.receipt).unwrap();
    let edited = managed.target.join("SKILL.md");
    fs::write(&edited, b"my own much longer instructions").unwrap();
    let note = managed.target.join("references").join("mine.md");
    fs::write(&note, b"keep me").unwrap();
    assert_eq!(managed.inspect(CURRENT), State::Conflict);
    assert_eq!(managed.install(CURRENT, true), Err(State::Conflict));
    assert_eq!(managed.update(CURRENT), Err(State::Conflict));
    assert_eq!(fs::read(&managed.receipt).unwrap(), original);
    managed.remove().unwrap();
    assert_eq!(
        fs::read(edited).unwrap(),
        b"my own much longer instructions"
    );
    assert_eq!(fs::read(note).unwrap(), b"keep me");
    assert!(!managed
        .target
        .join("references")
        .join("command.json")
        .exists());
    assert!(!managed.target.join("obsolete.txt").exists());
    assert!(!managed.receipt.exists());
}

#[test]
fn never_adopt_existing_targets_identical_additions_or_a_replaced_directory() {
    let fixture = Fixture::new();
    let managed = fixture.managed(Client::Claude);
    fs::create_dir_all(&managed.target).unwrap();
    fs::write(managed.target.join("SKILL.md"), CURRENT[0].1).unwrap();
    assert_eq!(managed.inspect(CURRENT), State::Conflict);
    assert_eq!(managed.install(CURRENT, false), Err(State::Conflict));
    assert_eq!(managed.remove(), Err(State::Conflict));
    assert!(!managed.receipt.exists());

    let managed = fixture.managed(Client::Dsh);
    managed.install(OLD, false).unwrap();
    let collision = managed.target.join("references").join("review.md");
    fs::write(&collision, CURRENT[3].1).unwrap();
    assert_eq!(managed.update(CURRENT), Err(State::Conflict));
    assert_eq!(managed.install(CURRENT, true), Err(State::Conflict));
    assert_files(&managed, OLD);
    fs::rename(&managed.target, fixture.base.join("saved")).unwrap();
    fs::create_dir(&managed.target).unwrap();
    fs::write(managed.target.join("SKILL.md"), OLD[0].1).unwrap();
    assert_blocked(&managed);
    assert_eq!(fs::read(managed.target.join("SKILL.md")).unwrap(), OLD[0].1);
}

#[test]
fn corrupted_copied_and_redirected_receipts_are_never_authority() {
    let fixture = Fixture::new();
    let managed = fixture.managed(Client::Codex);
    managed.install(CURRENT, false).unwrap();
    let valid = fs::read(&managed.receipt).unwrap();
    let other = fixture.managed(Client::Claude);
    fs::write(&other.receipt, &valid).unwrap();
    assert_blocked(&other);
    let moved = Managed::new(
        &fixture.data,
        Client::Codex,
        &fixture.base.join("elsewhere"),
    );
    assert_blocked(&moved);

    let mut record = managed.load().unwrap();
    let files = &mut record.installed.as_mut().unwrap().files;
    files.insert("../victim".into(), Stamp::of(b"outside"));
    let redirected = managed.encode(&record).unwrap().unwrap();
    let victim = managed.target.parent().unwrap().join("victim");
    fs::write(&victim, b"outside").unwrap();
    let mut damaged = valid.clone();
    let index = damaged.windows(6).position(|s| s == b"sha256").unwrap() + 9;
    damaged[index] = if damaged[index] == b'0' { b'1' } else { b'0' };
    for bytes in [b"{".to_vec(), damaged, redirected] {
        fs::write(&managed.receipt, &bytes).unwrap();
        assert_blocked(&managed);
        assert_eq!(fs::read(&managed.receipt).unwrap(), bytes);
        assert_eq!(fs::read(&victim).unwrap(), b"outside");
        assert_files(&managed, CURRENT);
    }
}

#[test]
fn reject_ambiguous_or_escaping_inputs_before_any_write() {
    let fixture = Fixture::new();
    let managed = fixture.managed(Client::Codex);
    for name in [
        "",
        ".",
        "..",
        "/absolute.md",
        "../victim",
        "C:/victim",
        r"references\..\victim",
        "file:stream",
        "con.txt",
        "NUL",
        "A.",
        "references//note.md",
        "references/../note.md",
        "references/foreign.json",
        "agents/other.yaml",
        "SKILL.md",
        "skill.md",
    ] {
        let files: &[(&str, &[u8])] = &[("SKILL.md", b"valid"), (name, b"invalid")];
        assert_eq!(
            managed.install(files, false),
            Err(State::Conflict),
            "{name}"
        );
    }
    assert_eq!(managed.install(&[], false), Err(State::Conflict));
    let mut traversal = fixture.base.as_os_str().to_owned();
    let separator = std::path::MAIN_SEPARATOR;
    traversal.push(format!("{separator}missing{separator}..{separator}skills"));
    for root in [PathBuf::from("relative"), PathBuf::from(traversal)] {
        let invalid = Managed::new(&fixture.data, Client::Codex, &root);
        assert_eq!(invalid.install(CURRENT, false), Err(State::Conflict));
    }
    assert!(!managed.receipt.exists());
    assert!(!managed.target.exists());
    assert!(!fixture.base.join("missing").exists());
}

#[test]
fn a_late_collision_rolls_back_published_files_and_the_original_receipt() {
    let fixture = Fixture::new();
    let managed = fixture.managed(Client::WorkBuddy);
    managed.install(OLD, false).unwrap();
    let original = fs::read(&managed.receipt).unwrap();
    let record = managed.load().unwrap();
    let bundle = Bundle::new(CURRENT).unwrap();
    let plan = managed.plan(&record, Some(&bundle)).unwrap();
    // This appears after planning and after command.json in publish order.
    let late = managed.target.join("references").join("workflows.md");
    fs::write(&late, b"mine").unwrap();
    assert_eq!(
        managed.commit(record, plan, Some(&bundle)),
        Err(State::Conflict)
    );
    assert_eq!(fs::read(&managed.receipt).unwrap(), original);
    assert_files(&managed, OLD);
    assert_eq!(fs::read(late).unwrap(), b"mine");
    assert!(!managed.target.join("references").join("review.md").exists());
    assert_eq!(
        fs::read_dir(managed.target.join("references"))
            .unwrap()
            .count(),
        2
    );
}

#[test]
fn altered_staging_bytes_are_rejected_before_replacing_an_existing_file() {
    let fixture = Fixture::new();
    let managed = fixture.managed(Client::Dsh);
    let initial: &[(&str, &[u8])] = &[("SKILL.md", b"before")];
    managed.install(initial, false).unwrap();
    let entry = managed.target.join("SKILL.md");
    let staged = disk::stage(&entry, Some(b"after")).unwrap();
    let temporary = fs::read_dir(&managed.target)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path != &entry)
        .unwrap();
    fs::write(&temporary, b"other").unwrap();
    assert_eq!(
        staged.publish(Some(&Stamp::of(b"before"))),
        Err(State::Conflict)
    );
    assert_files(&managed, initial);
    assert_eq!(managed.inspect(initial), State::Configured);
    assert!(!temporary.exists());
}

#[test]
fn receipt_changed_after_planning_aborts_before_publication_and_cleans_staging() {
    let fixture = Fixture::new();
    let managed = fixture.managed(Client::Dsh);
    managed.install(CURRENT, false).unwrap();
    let record = managed.load().unwrap();
    let bundle = Bundle::new(OLD).unwrap();
    let plan = managed.plan(&record, Some(&bundle)).unwrap();
    fs::write(&managed.receipt, b"unrelated").unwrap();
    assert_eq!(
        managed.commit(record, plan, Some(&bundle)),
        Err(State::Conflict)
    );
    assert_files(&managed, CURRENT);
    assert_eq!(fs::read(&managed.receipt).unwrap(), b"unrelated");
    assert!(!managed.target.join("agents").exists());
    assert_eq!(fs::read_dir(&managed.target).unwrap().count(), 2);
    assert_eq!(
        fs::read_dir(managed.receipt.parent().unwrap())
            .unwrap()
            .count(),
        1
    );
}

#[cfg(windows)]
#[test]
fn sharing_violation_at_entry_point_restores_earlier_replacements_and_additions() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let fixture = Fixture::new();
    let managed = fixture.managed(Client::Codex);
    managed.install(OLD, false).unwrap();
    let original = fs::read(&managed.receipt).unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(managed.target.join("SKILL.md"))
        .unwrap();
    assert!(managed.update(CURRENT).is_err());
    drop(lock);
    assert_eq!(fs::read(&managed.receipt).unwrap(), original);
    assert_files(&managed, OLD);
    assert_eq!(
        fs::read_dir(managed.target.join("references"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn recovering_an_interrupted_first_install_does_not_enroll_the_client() {
    let fixture = Fixture::new();
    let managed = fixture.managed(Client::Codex);
    let record = managed.load().unwrap();
    let bundle = Bundle::new(CURRENT).unwrap();
    let plan = managed.plan(&record, Some(&bundle)).unwrap();
    let references = managed.target.join("references");
    fs::create_dir_all(&references).unwrap();
    fs::create_dir_all(managed.receipt.parent().unwrap()).unwrap();
    let pending = Pending {
        root: disk::directory(&managed.target).unwrap().unwrap(),
        created_root: true,
        created_dirs: BTreeMap::from([(
            "references".to_owned(),
            disk::directory(&references).unwrap().unwrap(),
        )]),
        changes: plan.changes,
        staged_receipt: None,
    };
    publish_one(&managed, record, pending, &bundle);
    assert_eq!(managed.inspect(CURRENT), State::Repair);
    managed.update(CURRENT).unwrap();
    assert!(!managed.receipt.exists());
    assert!(!managed.target.exists());
    assert_eq!(managed.inspect(CURRENT), State::Available);
}

fn publish_one(managed: &Managed, mut record: Record, mut pending: Pending, bundle: &Bundle<'_>) {
    let name = "references/command.json";
    let mut staged = managed.stage_changes(&mut pending, Some(bundle)).unwrap();
    let before = pending.changes[name].before.as_deref().map(Stamp::of);
    record.pending = Some(pending);
    fs::write(&managed.receipt, managed.encode(&record).unwrap().unwrap()).unwrap();
    staged
        .remove(name)
        .unwrap()
        .publish(before.as_ref())
        .unwrap();
}

fn simulate_interruption(managed: &Managed) {
    let record = managed.load().unwrap();
    let bundle = Bundle::new(CURRENT).unwrap();
    let plan = managed.plan(&record, Some(&bundle)).unwrap();
    let pending = Pending {
        root: plan.root.unwrap(),
        created_root: false,
        created_dirs: BTreeMap::new(),
        changes: plan.changes,
        staged_receipt: None,
    };
    publish_one(managed, record, pending, &bundle);
}

#[test]
fn an_interrupted_upgrade_is_observed_read_only_then_rolled_back_before_maintenance() {
    let fixture = Fixture::new();
    let managed = fixture.managed(Client::Claude);
    managed.install(OLD, false).unwrap();
    let original = fs::read(&managed.receipt).unwrap();
    simulate_interruption(&managed);
    let pending = fs::read(&managed.receipt).unwrap();
    assert_eq!(managed.inspect(CURRENT), State::Repair);
    assert_eq!(fs::read(&managed.receipt).unwrap(), pending);
    managed.update(OLD).unwrap();
    assert_eq!(fs::read(&managed.receipt).unwrap(), original);
    assert_files(&managed, OLD);

    simulate_interruption(&managed);
    let pending = fs::read(&managed.receipt).unwrap();
    let command = managed.target.join("references").join("command.json");
    fs::write(&command, b"manual edit after crash").unwrap();
    assert_eq!(managed.inspect(CURRENT), State::Conflict);
    assert_eq!(managed.update(CURRENT), Err(State::Conflict));
    assert_eq!(fs::read(&command).unwrap(), b"manual edit after crash");
    assert_eq!(fs::read(&managed.receipt).unwrap(), pending);
}

#[test]
fn interrupted_upgrade_does_not_claim_a_byte_identical_foreign_replacement() {
    let fixture = Fixture::new();
    let managed = fixture.managed(Client::Claude);
    managed.install(OLD, false).unwrap();
    simulate_interruption(&managed);
    let command = managed.target.join("references").join("command.json");
    fs::rename(&command, fixture.base.join("published")).unwrap();
    fs::write(&command, CURRENT[1].1).unwrap();
    assert_eq!(managed.inspect(CURRENT), State::Conflict);
    assert_eq!(managed.update(CURRENT), Err(State::Conflict));
    assert_eq!(fs::read(command).unwrap(), CURRENT[1].1);
}

#[test]
fn hard_linked_content_and_receipts_are_not_private_files() {
    let fixture = Fixture::new();
    let managed = fixture.managed(Client::Codex);
    managed.install(CURRENT, false).unwrap();
    let alias = fixture.base.join("alias");
    for path in [managed.target.join("SKILL.md"), managed.receipt.clone()] {
        fs::hard_link(&path, &alias).unwrap();
        assert_blocked(&managed);
        fs::remove_file(&alias).unwrap();
        assert_eq!(managed.inspect(CURRENT), State::Configured);
    }
}

#[cfg(unix)]
fn link_dir(source: &Path, link: &Path) -> bool {
    std::os::unix::fs::symlink(source, link).unwrap();
    true
}

#[cfg(windows)]
fn link_dir(source: &Path, link: &Path) -> bool {
    match std::os::windows::fs::symlink_dir(source, link) {
        Ok(()) => true,
        Err(error) if error.raw_os_error() == Some(1314) => false,
        Err(error) => panic!("{error}"),
    }
}

#[test]
fn file_and_receipt_links_are_rejected_even_when_dangling() {
    let fixture = Fixture::new();
    for (client, receipt) in [(Client::Codex, false), (Client::Claude, true)] {
        let managed = fixture.managed(client);
        managed.install(CURRENT, false).unwrap();
        let path = if receipt {
            managed.receipt.clone()
        } else {
            managed.target.join("SKILL.md")
        };
        let outside = fixture.base.join(format!("saved-{}", client.key()));
        let content = fs::read(&path).unwrap();
        fs::rename(&path, &outside).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        #[cfg(windows)]
        match std::os::windows::fs::symlink_file(&outside, &path) {
            Ok(()) => {}
            Err(error) if error.raw_os_error() == Some(1314) => return,
            Err(error) => panic!("{error}"),
        }
        assert_blocked(&managed);
        assert_eq!(fs::read(&outside).unwrap(), content);
        fs::remove_file(&outside).unwrap();
        assert_blocked(&managed);
        assert!(fs::symlink_metadata(path).unwrap().is_symlink());
    }
}

#[test]
fn ancestor_registry_and_nested_links_do_not_redirect_operations() {
    let fixture = Fixture::new();
    let outside = fixture.base.join("outside");
    fs::create_dir(&outside).unwrap();
    if !link_dir(&outside, &fixture.base.join("codex")) {
        return; // Windows without permission to create symbolic links.
    }
    let managed = fixture.managed(Client::Codex);
    assert_eq!(managed.inspect(CURRENT), State::Conflict);
    assert_eq!(managed.install(CURRENT, false), Err(State::Conflict));

    let managed = fixture.managed(Client::Claude);
    managed.install(CURRENT, false).unwrap();
    let references = managed.target.join("references");
    fs::rename(&references, fixture.base.join("saved")).unwrap();
    assert!(link_dir(&outside, &references));
    assert_blocked(&managed);

    let registry = managed.receipt.parent().unwrap();
    fs::rename(registry, fixture.base.join("registry")).unwrap();
    assert!(link_dir(&outside, registry));
    assert_blocked(&managed);
    assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
}
