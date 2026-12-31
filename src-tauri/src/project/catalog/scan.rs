//! The index is a registry, not a list of paths that happened to open today.
//! Snapshot it, inspect projects outside the mutation lock, and only append
//! discoveries if the same registry is still current.
use std::{
    collections::{HashMap, HashSet},
    io::ErrorKind,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Weak,
    },
    time::Duration,
};

use tokio::{
    sync::OnceCell,
    task::JoinSet,
    time::{timeout_at, Instant},
};

use super::{preview::Cache, *};

const WORKERS: usize = 8;
const PREVIEW_DIRECTORY_LIMIT: usize = 1024;
const OPEN_ROOT_BUDGET: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub(super) struct View {
    pub projects: Vec<ProjectSummary>,
    pub pending_projects: Vec<ProjectSummary>,
}

/// Coalesce overlapping requests only. A weak handle cannot turn the result
/// of an earlier refresh into authority for a later one.
struct Refresh {
    path: PathBuf,
    roots: Vec<PathBuf>,
    accepting: AtomicBool,
    result: OnceCell<View>,
}

pub(super) async fn rebuild_index_at(index_path: &Path, roots: &[PathBuf]) -> Result<View> {
    static RUNNING: std::sync::Mutex<Weak<Refresh>> = std::sync::Mutex::new(Weak::new());
    let refresh = {
        let mut slot = RUNNING.lock().unwrap_or_else(|error| error.into_inner());
        let current = slot.upgrade().filter(|job| {
            job.path == index_path && job.roots == roots && job.accepting.load(Ordering::Acquire)
        });
        current.unwrap_or_else(|| {
            let job = Arc::new(Refresh {
                path: index_path.to_owned(),
                roots: roots.to_vec(),
                accepting: AtomicBool::new(true),
                result: OnceCell::new(),
            });
            *slot = Arc::downgrade(&job);
            job
        })
    };
    let view = refresh
        .result
        .get_or_try_init(|| refresh_index(&refresh))
        .await?;
    Ok(view.clone())
}

pub(super) struct Snapshot {
    pub index: ProjectIndex,
    bytes: Option<Vec<u8>>,
    damaged: bool,
}

async fn registry_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    steps::authorize_e2e(path)?;
    match tokio::fs::read(path).await {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) async fn read_snapshot(path: &Path) -> Result<Snapshot> {
    let start = Instant::now();
    let bytes = registry_bytes(path).await?;
    let read_ms = start.elapsed().as_millis() as u64;
    let mut damaged = false;
    let index = match bytes.as_deref() {
        None => empty_index(),
        Some(bytes) => match serde_json::from_slice::<ProjectIndex>(bytes) {
            Ok(index) => index,
            Err(_) => {
                // Keep intact bindings (including offline paths) when just one
                // entry fails to decode. Never use the preview to repair IDs.
                damaged = true;
                let mut index = empty_index();
                if let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(bytes) {
                    if let Some(version) = value.get("schemaVersion") {
                        index.schema_version = serde_json::from_value(version.clone())?;
                    }
                    if let Some(entries) = value.get_mut("projects").and_then(|v| v.as_array_mut())
                    {
                        index.projects = entries
                            .drain(..)
                            .filter_map(|entry| serde_json::from_value(entry).ok())
                            .collect();
                    }
                }
                index
            }
        },
    };
    index.check_version()?;
    tracing::debug!(
        read_ms,
        elapsed_ms = start.elapsed().as_millis() as u64,
        registered = index.projects.len(),
        damaged,
        "catalog index snapshot"
    );
    Ok(Snapshot {
        index,
        bytes,
        damaged,
    })
}

/// Linear-time equivalent of ProjectIndex::registered for a batch. Ambiguous
/// bindings remain reserved but cannot supply display or authoritative rows.
pub(super) struct Bindings {
    by_id: HashMap<Uuid, PathBuf>,
    by_path: HashMap<PathBuf, Uuid>,
    ambiguous: HashSet<Uuid>,
}

impl Bindings {
    pub fn new(index: &ProjectIndex) -> Self {
        let mut bindings = Self {
            by_id: HashMap::new(),
            by_path: HashMap::new(),
            ambiguous: HashSet::new(),
        };
        for entry in &index.projects {
            if bindings
                .by_id
                .insert(entry.id, entry.path.clone())
                .is_some()
            {
                bindings.ambiguous.insert(entry.id);
            }
            if let Some(other) = bindings.by_path.insert(entry.path.clone(), entry.id) {
                bindings.ambiguous.extend([other, entry.id]);
            }
        }
        bindings
    }

    pub fn matches(&self, id: Uuid, path: &Path) -> bool {
        !self.ambiguous.contains(&id) && self.by_id.get(&id).is_some_and(|bound| bound == path)
    }

    pub fn unclaimed(&self, id: Uuid, path: &Path) -> bool {
        !self.by_id.contains_key(&id) && !self.by_path.contains_key(path)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Scan {
    Preview(Instant),
    Verify,
}

impl Scan {
    async fn next<T: 'static>(self, tasks: &mut JoinSet<T>) -> Option<T> {
        loop {
            let result = match self {
                Self::Preview(deadline) => timeout_at(deadline, tasks.join_next()).await.ok()?,
                Self::Verify => tasks.join_next().await,
            }?;
            if let Ok(value) = result {
                return Some(value);
            }
        }
    }
}

pub(super) struct Discovery {
    pub paths: Vec<PathBuf>,
    offline: HashSet<PathBuf>,
}

pub(super) async fn discover(roots: &[PathBuf], scan: Scan) -> Result<Discovery> {
    let start = Instant::now();
    let mut jobs = JoinSet::new();
    for (position, root) in roots.iter().cloned().enumerate() {
        jobs.spawn(async move {
            // An offline share can block read_dir for the OS network timeout.
            // Bound only opening the root. Once open, a full refresh must not
            // truncate a large library or time out normal model verification.
            let opening = tokio::task::spawn_blocking(move || {
                steps::authorize_e2e(&root)?;
                Ok::<_, SplatError>(std::fs::read_dir(root))
            });
            let opened = match tokio::time::timeout(OPEN_ROOT_BUDGET, opening).await {
                Ok(result) => result.map_err(|error| SplatError::Process(error.to_string()))??,
                Err(_) => return Ok::<_, SplatError>((position, None)),
            };
            let entries = match opened {
                Ok(entries) => entries,
                // Listing can be denied even with read access to a known
                // child. Still try those registrations individually.
                Err(error) if error.kind() == ErrorKind::PermissionDenied => {
                    return Ok((position, Some(Vec::new())));
                }
                Err(_) => return Ok((position, None)),
            };
            let paths = tokio::task::spawn_blocking(move || {
                let limit = match scan {
                    Scan::Preview(_) => PREVIEW_DIRECTORY_LIMIT,
                    Scan::Verify => usize::MAX,
                };
                let mut paths = Vec::new();
                for entry in entries.take(limit).flatten() {
                    if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                        continue;
                    }
                    // On Windows this information is already in the directory
                    // listing. Only the bounded, no-index preview needs it.
                    let modified = match scan {
                        Scan::Preview(_) => entry.metadata().and_then(|m| m.modified()).ok(),
                        Scan::Verify => None,
                    };
                    paths.push((std::cmp::Reverse(modified), position, entry.path()));
                }
                paths
            })
            .await
            .map_err(|error| SplatError::Process(error.to_string()))?;
            Ok((position, Some(paths)))
        });
    }
    let mut paths = Vec::new();
    let mut offline = HashSet::new();
    while let Some(result) = scan.next(&mut jobs).await {
        let (position, found) = result?;
        match found {
            Some(entries) => paths.extend(entries),
            None => {
                offline.insert(roots[position].clone());
            }
        }
    }
    paths.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    tracing::debug!(
        elapsed_ms = start.elapsed().as_millis() as u64,
        directories = paths.len(),
        offline = offline.len(),
        "catalog directory discovery"
    );
    Ok(Discovery {
        paths: paths.into_iter().map(|(_, _, path)| path).collect(),
        offline,
    })
}

pub(super) struct Candidate {
    id: Option<Uuid>,
    path: PathBuf,
}

impl Candidate {
    pub fn registered(entry: &IndexedProject) -> Self {
        Self {
            id: Some(entry.id),
            path: entry.path.clone(),
        }
    }

    pub fn discovered(path: PathBuf) -> Self {
        Self { id: None, path }
    }

    fn read(&self, scan: Scan) -> Result<ProjectSummary> {
        let file = self.path.join("project.json");
        steps::authorize_e2e(&file)?;
        // Unrelated directories and offline registrations must not incur
        // Windows replacement retries for each absent file.
        match file.metadata() {
            Ok(meta) if meta.is_file() => {}
            Err(error) if error.kind() != ErrorKind::NotFound || !self.path.is_dir() => {
                return Err(error.into());
            }
            // Missing project.json in an accessible directory isn't evidence
            // that the old owner is offline.
            _ => return Err(SplatError::InvalidPath(file)),
        }
        let bytes = read_durable_json_bytes_sync(file)?;
        let mut metadata: ProjectMetadata = serde_json::from_slice(&bytes)?;
        if !has_project_ownership(&metadata, &self.path, self.id.unwrap_or(metadata.id)) {
            return Err(SplatError::Process("项目目录所有权校验失败".into()));
        }
        match scan {
            Scan::Verify => verified_summary(&self.path, metadata),
            Scan::Preview(_) => {
                // Registration normally follows finish_creation. Directory
                // discovery can see the earlier, still-private reservation.
                if self.id.is_none() && metadata.steps.is_none() && metadata.imported.is_none() {
                    check_creation_ready(&self.path)?;
                }
                metadata.apply_step_selection(&self.path);
                Ok(metadata_summary(&self.path, metadata))
            }
        }
    }
}

fn check_creation_ready(root: &Path) -> Result<()> {
    #[derive(Deserialize)]
    struct State {
        creation: Option<Creation>,
    }
    #[derive(Deserialize)]
    struct Creation {
        ready: bool,
    }
    let path = root.join("state.json");
    steps::authorize_e2e(&path)?;
    match std::fs::read(path) {
        Ok(bytes) => {
            let state: State = serde_json::from_slice(&bytes)?;
            if state.creation.is_some_and(|creation| !creation.ready) {
                return Err(SplatError::Process("Project creation is not ready".into()));
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Observations {
    pub projects: Vec<ProjectSummary>,
    unreachable: HashSet<Uuid>,
}

pub(super) async fn inspect(candidates: Vec<Candidate>, scan: Scan) -> Observations {
    // One blocking job per project includes ownership and model checks. At
    // most WORKERS are queued, even for a library with thousands of entries.
    let mut candidates = candidates.into_iter().enumerate();
    let mut jobs = JoinSet::new();
    let mut rows = Vec::new();
    let mut unreachable = HashSet::new();
    loop {
        while jobs.len() < WORKERS {
            let Some((position, candidate)) = candidates.next() else {
                break;
            };
            jobs.spawn_blocking(move || (position, candidate.id, candidate.read(scan)));
        }
        let Some((position, id, result)) = scan.next(&mut jobs).await else {
            break;
        };
        match result {
            Ok(row) => rows.push((position, row)),
            Err(error) if error.io_error().is_some() => {
                if let Some(id) = id {
                    unreachable.insert(id);
                }
            }
            Err(_) => {} // Corruption or an identity mismatch is not an offline project.
        }
    }
    // Preserve registry precedence and stable timestamp ties across workers.
    rows.sort_unstable_by_key(|(position, _)| *position);
    Observations {
        projects: rows.into_iter().map(|(_, row)| row).collect(),
        unreachable,
    }
}

async fn preserve_damaged_index(path: &Path, bytes: &[u8]) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let backup = path.with_extension(format!("damaged-{}.json", Uuid::new_v4()));
    steps::authorize_e2e(&backup)?;
    let mut file = tokio::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(backup)
        .await?;
    file.write_all(bytes).await?;
    file.flush().await?;
    file.sync_all().await?;
    Ok(())
}

async fn refresh_index(refresh: &Refresh) -> Result<View> {
    let index_path = &refresh.path;
    let roots = &refresh.roots;
    let start = Instant::now();
    loop {
        let (snapshot, cache, discovery) = tokio::join!(
            read_snapshot(index_path),
            Cache::load(index_path),
            discover(roots, Scan::Verify),
        );
        let Snapshot {
            mut index,
            bytes,
            damaged,
        } = snapshot?;
        let Discovery { paths, offline } = discovery?;
        let bindings = Bindings::new(&index);
        let mut seen = HashSet::new();
        let mut candidates = index
            .projects
            .iter()
            .filter(|entry| bindings.matches(entry.id, &entry.path))
            // Avoid one failing network lookup per project on the same
            // unavailable volume. The next refresh probes the root again.
            .filter(|entry| {
                !entry
                    .path
                    .parent()
                    .is_some_and(|root| offline.contains(root))
            })
            .map(Candidate::registered)
            .collect::<Vec<_>>();
        candidates.extend(
            paths
                .into_iter()
                .filter(|path| !bindings.by_path.contains_key(path) && seen.insert(path.clone()))
                .map(Candidate::discovered),
        );
        let scan_start = Instant::now();
        let Observations {
            mut projects,
            unreachable,
        } = inspect(candidates, Scan::Verify).await;
        let before = index.projects.len();
        let mut ids = HashSet::new();
        projects.retain(|row| {
            if bindings.by_id.contains_key(&row.id) {
                return bindings.matches(row.id, &row.project_path);
            }
            if !ids.insert(row.id) {
                return false;
            }
            index.projects.push(IndexedProject {
                id: row.id,
                path: row.project_path.clone(),
            });
            true
        });
        sort_summaries(&mut projects);
        let mut pending_projects = cache.matching(&bindings, |id| {
            unreachable.contains(&id)
                || bindings
                    .by_id
                    .get(&id)
                    .and_then(|path| path.parent())
                    .is_some_and(|root| offline.contains(root))
        });
        sort_summaries(&mut pending_projects);
        let view = View {
            projects,
            pending_projects,
        };
        let inspected = scan_start.elapsed();
        {
            let _guard = PROJECT_INDEX_LOCK.lock().await;
            if registry_bytes(index_path).await? != bytes {
                // A deletion, rebind or registration won the race. Never put a
                // removed ID back by installing a stale whole-index snapshot.
                continue;
            }
            if index.projects.len() != before || (damaged && !index.projects.is_empty()) {
                if damaged {
                    if let Some(original) = bytes.as_deref() {
                        preserve_damaged_index(index_path, original).await?;
                    }
                }
                save_index_to(index_path, &index).await?;
            }
            refresh.accepting.store(false, Ordering::Release);
        }
        if cache.update(index_path, &view).await.is_err() {
            tracing::warn!("Could not refresh the disposable catalog preview");
        }
        tracing::debug!(
            registered = before,
            projects = view.projects.len(),
            pending = view.pending_projects.len(),
            inspect_ms = inspected.as_millis() as u64,
            elapsed_ms = start.elapsed().as_millis() as u64,
            "catalog refresh"
        );
        return Ok(view);
    }
}
