//! Optional, local-only evidence for a terminal visual Mapper failure. The
//! classifier and recovery decisions deliberately do not depend on this data.
use crate::{
    error::SplatError,
    project::{ImageMatchingStrategy, PipelineStateFile},
};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    fs,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

const PAIR_BASE: u64 = 2_147_483_647;
const MAX_IMAGES: usize = 100_000;
const MAX_SCAN_EDGES: usize = 2_000_000;
const MAX_THUMBNAIL: usize = 64 * 1024;
const MAX_HINT_BYTES: u64 = 1024 * 1024;

fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 4096
        && !name.contains('\0')
        && Path::new(name)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

#[derive(Debug, Clone)]
pub(crate) struct AttemptRequest {
    database: PathBuf,
    image_root: PathBuf,
    image_list: Option<PathBuf>,
}
/// A successful process retains only its request and bounded observed IDs.
pub(crate) struct InvocationEvidence {
    pub(crate) request: AttemptRequest,
    pub(crate) rejected: Vec<(u32, u32)>,
}

impl std::fmt::Debug for InvocationEvidence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InvocationEvidence")
            .field("rejected_pair_count", &self.rejected.len())
            .finish_non_exhaustive()
    }
}

pub(crate) async fn capture_invocation(
    invocation: Option<Box<InvocationEvidence>>,
) -> Option<MapperAttempt> {
    let invocation = invocation?;
    let capture = crate::presets::spawn_pipeline_blocking(move || {
        capture_attempt(invocation.request, &invocation.rejected)
    });
    tokio::time::timeout(Duration::from_millis(500), capture)
        .await
        .ok()?
        .ok()?
}

#[derive(Debug, Clone, Default)]
pub struct TerminalEvidence {
    attempts: Vec<MapperAttempt>,
    last_captured: bool,
}

impl TerminalEvidence {
    pub(crate) fn push(&mut self, attempt: Option<MapperAttempt>) {
        // Four initialization slots, at most one compatibility fallback each.
        // Keep the earliest evidence even if a future caller supplies more.
        self.last_captured = attempt.is_some() && self.attempts.len() < 8;
        if self.last_captured {
            self.attempts.extend(attempt);
        }
    }

    pub(crate) fn push_failure(&mut self, failure: &crate::failure::EngineProcessFailure) {
        for prior in &failure.previous_attempts {
            if prior.is_mapper_geometry_failure() {
                self.push(prior.mapper_connection.as_deref().cloned());
            }
        }
        self.push(failure.mapper_connection.as_deref().cloned());
    }

    pub(crate) fn attach(self, error: SplatError) -> SplatError {
        if self.attempts.is_empty() {
            return error;
        }
        match error {
            SplatError::EngineProcess(mut failure) if failure.is_mapper_geometry_failure() => {
                failure.mapper_connection_history = Some(Box::new(self));
                SplatError::EngineProcess(failure)
            }
            SplatError::Process(_) | SplatError::Diagnostic { .. }
                if error.io_error().is_none() && !error.is_geometry_execution() =>
            {
                SplatError::MapperInitializationEvidence {
                    source: Box::new(error),
                    evidence: Box::new(self),
                }
            }
            _ => error,
        }
    }
}

impl AttemptRequest {
    pub(crate) fn from_args(args: &[OsString], work: &Path) -> Option<Self> {
        if args.first()? != "mapper" {
            return None;
        }
        let argument = |key: &str| {
            args.windows(2).find(|p| p[0] == key).map(|p| {
                let path = PathBuf::from(&p[1]);
                if path.is_absolute() {
                    path
                } else {
                    work.join(path)
                }
            })
        };
        Some(Self {
            database: argument("--database_path")?,
            image_root: argument("--image_path")?,
            image_list: argument("--image_list_path"),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DatabaseStamp([Option<(u64, SystemTime)>; 3]);
fn stamp(path: &Path) -> Option<DatabaseStamp> {
    let mut result = [None; 3];
    for (index, suffix) in ["", "-wal", "-journal"].iter().enumerate() {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        match fs::symlink_metadata(PathBuf::from(name)) {
            Ok(meta) if meta.file_type().is_file() => {
                result[index] = Some((meta.len(), meta.modified().ok()?))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && index != 0 => {}
            _ => return None,
        }
    }
    Some(DatabaseStamp(result))
}

#[derive(Clone)]
pub(crate) struct MapperAttempt {
    database: PathBuf,
    image_root: PathBuf,
    allowed: Option<HashSet<String>>,
    stamp: DatabaseStamp,
    rejected: Vec<[String; 2]>,
}

// Process failures can be formatted for developer logs. Do not accidentally
// expose the local file names or paths through a Debug representation.
impl std::fmt::Debug for MapperAttempt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MapperAttempt")
            .field("has_image_list", &self.allowed.is_some())
            .field("rejected_pair_count", &self.rejected.len())
            .finish_non_exhaustive()
    }
}

fn read_only(path: &Path) -> Option<Connection> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    db.busy_timeout(Duration::from_millis(100)).ok()?;
    Some(db)
}

/// Snapshot names at the failing invocation, before later seed attempts can
/// replace a database or its image list. Never append names to engine logs.
pub(crate) fn capture_attempt(
    request: AttemptRequest,
    rejected: &[(u32, u32)],
) -> Option<MapperAttempt> {
    let allowed = if let Some(list) = &request.image_list {
        let meta = fs::symlink_metadata(list).ok()?;
        if !meta.file_type().is_file() || meta.len() > 16 * 1024 * 1024 {
            return None;
        }
        let text = fs::read_to_string(list).ok()?;
        let mut names = HashSet::new();
        for name in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
            if !safe_name(name) || names.len() >= MAX_IMAGES || !names.insert(name.to_owned()) {
                return None;
            }
        }
        if names.is_empty() {
            return None;
        }
        Some(names)
    } else {
        None
    };
    let before = stamp(&request.database)?;
    let db = read_only(&request.database)?;
    let mut names = Vec::new();
    let mut statement = db
        .prepare("SELECT name FROM images WHERE image_id=?1")
        .ok()?;
    for &(a, b) in rejected.iter().take(8) {
        let first = statement.query_row([a], |row| row.get::<_, String>(0)).ok();
        let second = statement.query_row([b], |row| row.get::<_, String>(0)).ok();
        if let (Some(first), Some(second)) = (first, second) {
            if first != second
                && [first.as_str(), second.as_str()].iter().all(|name| {
                    safe_name(name) && allowed.as_ref().is_none_or(|set| set.contains(*name))
                })
            {
                names.push([first, second]);
            }
        }
    }
    drop(statement);
    drop(db);
    let after = stamp(&request.database)?;
    if before != after {
        return None;
    }
    Some(MapperAttempt {
        database: request.database,
        image_root: request.image_root,
        allowed,
        stamp: after,
        rejected: names,
    })
}

#[derive(Clone, Debug)]
struct Frame {
    prepared: String,
    name: String,
    source: Option<String>,
    timestamp_ms: Option<u64>,
    order: Option<u64>,
}
#[derive(Clone, Debug)]
struct Group {
    frames: Vec<Frame>,
    ordered: bool,
}
fn basename(value: &str) -> String {
    value
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(value)
        .chars()
        .filter(|c| !c.is_control())
        .take(256)
        .collect()
}
fn groups(state: &PipelineStateFile) -> Vec<Group> {
    let Some(inputs) = &state.inputs else {
        return vec![];
    };
    let items = match &inputs.request {
        super::inputs::GenerationInputs::Materials { items } => items.as_slice(),
        _ => &[],
    };
    inputs
        .sources
        .iter()
        .enumerate()
        .map(|(index, source)| {
            let item = items.iter().find(|item| item.id == source.id);
            let video = source.video.is_some();
            let mut ordered = source.id != "__source"
                && (video
                    || item.is_some_and(|i| {
                        i.image_matching_strategy == ImageMatchingStrategy::Sequential
                    }));
            let source_label = item.map(|i| basename(&i.source.path().to_string_lossy()));
            let mut records = HashMap::new();
            let mut ambiguous = HashSet::new();
            for record in &source.panorama_records {
                if records
                    .insert(record.prepared_name.as_str(), record)
                    .is_some()
                {
                    ambiguous.insert(record.prepared_name.as_str());
                }
            }
            let mut frames = Vec::new();
            let mut indices = HashSet::new();
            for (position, prepared) in source.names.iter().enumerate() {
                if !safe_name(prepared) || ambiguous.contains(prepared.as_str()) {
                    ordered = false;
                    continue;
                }
                let record = records.get(prepared.as_str()).copied();
                let original = record.map(|r| basename(&r.source_name)).or_else(|| {
                    (!video && source.originals.len() == source.names.len())
                        .then(|| basename(&source.originals[position].to_string_lossy()))
                });
                let mut name = original
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| basename(prepared));
                let timestamp_ms = record
                    .and_then(|r| r.timestamp_seconds)
                    .filter(|t| t.is_finite() && *t >= 0. && *t < 100_000_000.)
                    .map(|t| (t * 1000.).round() as u64);
                if video {
                    name = source_label
                        .clone()
                        .filter(|n| !n.is_empty())
                        .unwrap_or(name);
                }
                let order = record
                    .map(|r| r.source_index)
                    .or_else(|| (!video && ordered).then_some(position as u64));
                if order.is_none_or(|n| !indices.insert(n)) {
                    ordered = false;
                }
                let label = source_label
                    .as_ref()
                    .filter(|n| !n.is_empty() && **n != name)
                    .map(|n| format!("{} · {n}", index + 1));
                frames.push(Frame {
                    prepared: prepared.clone(),
                    name,
                    source: label,
                    timestamp_ms,
                    order,
                });
            }
            if ordered {
                frames.sort_by_key(|f| f.order);
            }
            Group { frames, ordered }
        })
        .collect()
}

struct Components {
    parent: Vec<usize>,
    rank: Vec<u8>,
}
impl Components {
    fn new(count: usize) -> Self {
        Self {
            parent: (0..count).collect(),
            rank: vec![0; count],
        }
    }
    fn root(&mut self, n: usize) -> usize {
        let mut n = n;
        while self.parent[n] != n {
            self.parent[n] = self.parent[self.parent[n]];
            n = self.parent[n];
        }
        n
    }
    fn join(&mut self, a: usize, b: usize) {
        let (mut a, mut b) = (self.root(a), self.root(b));
        if a == b {
            return;
        }
        if self.rank[a] < self.rank[b] {
            std::mem::swap(&mut a, &mut b)
        }
        self.parent[b] = a;
        if self.rank[a] == self.rank[b] {
            self.rank[a] += 1
        }
    }
}
fn pair(id: u64) -> Option<(u32, u32)> {
    let (a, b) = (id / PAIR_BASE, id % PAIR_BASE);
    (a > 0 && a < b && b < PAIR_BASE).then_some((a as u32, b as u32))
}
fn pair_id(a: u32, b: u32) -> u64 {
    u64::from(a.min(b)) * PAIR_BASE + u64::from(a.max(b))
}

/// A missing adjacent edge is not a break if another verified path connects
/// the views. Nor does an unattempted pair prove a failed connection.
fn first_gap(attempt: &MapperAttempt, groups: &[Group], deadline: Instant) -> Option<[String; 2]> {
    if groups.is_empty() || stamp(&attempt.database)? != attempt.stamp {
        return None;
    }
    let db = read_only(&attempt.database)?;
    let mut names = HashMap::new();
    let mut by_name = HashMap::new();
    let mut stmt = db
        .prepare("SELECT image_id,name FROM images ORDER BY image_id")
        .ok()?;
    let mut rows = stmt.query([]).ok()?;
    while let Some(row) = rows.next().ok()? {
        if Instant::now() > deadline || names.len() >= MAX_IMAGES {
            return None;
        }
        let id: u32 = row.get(0).ok()?;
        let name: String = row.get(1).ok()?;
        if attempt.allowed.as_ref().is_some_and(|a| !a.contains(&name)) {
            continue;
        }
        if id == 0
            || u64::from(id) >= PAIR_BASE
            || !safe_name(&name)
            || by_name.insert(name.clone(), id).is_some()
        {
            return None;
        }
        names.insert(id, name);
    }
    drop(rows);
    drop(stmt);
    let dense = names
        .keys()
        .enumerate()
        .map(|(n, id)| (*id, n))
        .collect::<HashMap<_, _>>();
    let mut components = Components::new(dense.len());
    let mut stmt = db
        .prepare("SELECT pair_id FROM two_view_geometries WHERE rows>=15 AND config NOT IN (0,1)")
        .ok()?;
    let mut rows = stmt.query([]).ok()?;
    let mut scanned = 0;
    while let Some(row) = rows.next().ok()? {
        scanned += 1;
        if scanned > MAX_SCAN_EDGES || Instant::now() > deadline {
            return None;
        }
        let (a, b) = pair(row.get(0).ok()?)?;
        if let (Some(&a), Some(&b)) = (dense.get(&a), dense.get(&b)) {
            components.join(a, b)
        }
    }
    drop(rows);
    drop(stmt);
    let mut group_ids = Vec::new();
    let mut membership = HashMap::new();
    let mut roots = Vec::new();
    for (i, group) in groups.iter().enumerate() {
        let ids = group
            .frames
            .iter()
            .filter_map(|f| by_name.get(&f.prepared).copied())
            .collect::<Vec<_>>();
        for (j, &id) in ids.iter().enumerate() {
            if membership
                .insert(id, (i, if group.ordered { j } else { 0 }))
                .is_some()
            {
                return None;
            }
        }
        roots.push(
            ids.iter()
                .map(|id| components.root(dense[id]))
                .collect::<HashSet<_>>(),
        );
        group_ids.push(ids);
    }
    let gaps = (0..groups.len().saturating_sub(1))
        .filter(|&i| {
            !roots[i].is_empty() && !roots[i + 1].is_empty() && roots[i].is_disjoint(&roots[i + 1])
        })
        .collect::<HashSet<_>>();
    type CrossCandidate = ((usize, usize, u64), (u32, u32));
    let mut cross: HashMap<usize, CrossCandidate> = HashMap::new();
    if !gaps.is_empty() {
        let mut stmt=db.prepare("SELECT g.pair_id FROM two_view_geometries g JOIN matches m ON m.pair_id=g.pair_id WHERE g.rows<15 OR g.config IN (0,1)").ok()?;
        let mut rows = stmt.query([]).ok()?;
        while let Some(row) = rows.next().ok()? {
            scanned += 1;
            if scanned > MAX_SCAN_EDGES || Instant::now() > deadline {
                return None;
            }
            let raw: u64 = row.get(0).ok()?;
            let (mut a, mut b) = pair(raw)?;
            let (Some(&mut_a), Some(&mut_b)) = (membership.get(&a), membership.get(&b)) else {
                continue;
            };
            let (mut ga, mut gb) = (mut_a, mut_b);
            if ga.0 > gb.0 {
                std::mem::swap(&mut ga, &mut gb);
                std::mem::swap(&mut a, &mut b)
            }
            if gb.0 != ga.0 + 1 || !gaps.contains(&ga.0) {
                continue;
            }
            let key = (ga.1, gb.1, raw);
            if cross.get(&ga.0).is_none_or(|prior| key < prior.0) {
                cross.insert(ga.0, (key, (a, b)));
            }
        }
    }
    let mut attempted=db.prepare("SELECT EXISTS(SELECT 1 FROM two_view_geometries g JOIN matches m ON m.pair_id=g.pair_id WHERE g.pair_id=?1 AND (g.rows<15 OR g.config IN (0,1)))").ok()?;
    let mut chosen = None;
    for (i, group) in groups.iter().enumerate() {
        if Instant::now() > deadline {
            return None;
        }
        if group.ordered {
            for two in group_ids[i].windows(2) {
                if Instant::now() > deadline {
                    return None;
                }
                let (a, b) = (two[0], two[1]);
                if components.root(dense[&a]) != components.root(dense[&b])
                    && attempted
                        .query_row([pair_id(a, b)], |r| r.get::<_, bool>(0))
                        .ok()?
                {
                    chosen = Some((a, b));
                    break;
                }
            }
        }
        if chosen.is_none() {
            chosen = cross.get(&i).map(|v| v.1)
        }
        if chosen.is_some() {
            break;
        }
    }
    drop(attempted);
    drop(db);
    if stamp(&attempt.database)? != attempt.stamp {
        return None;
    }
    let (a, b) = chosen?;
    Some([names.get(&a)?.clone(), names.get(&b)?.clone()])
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum HintKind {
    Initialization,
    Gap,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HintView {
    name: String,
    source: Option<String>,
    timestamp_ms: Option<u64>,
    thumbnail: Option<Vec<u8>>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MapperConnectionHint {
    task_id: Uuid,
    run_id: Uuid,
    kind: HintKind,
    views: [HintView; 2],
}

fn thumbnail(project: &Path, root: &Path, name: &str, deadline: Instant) -> Option<Vec<u8>> {
    if Instant::now() > deadline || !safe_name(name) {
        return None;
    }
    let path = root.join(name);
    super::runner::owned_path(project, &path).ok()?;
    let mut reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    if Instant::now() > deadline {
        return None;
    }
    let reduced = image.thumbnail(320, 220).to_rgb8();
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 80)
        .encode_image(&reduced)
        .ok()?;
    (bytes.len() <= MAX_THUMBNAIL).then_some(bytes)
}

fn hint_path(project: &Path, task: Uuid, run: Uuid) -> PathBuf {
    project
        .join("logs/mapper-connection-hints")
        .join(format!("{task}-{run}.json"))
}

fn build_hint(
    project: &Path,
    task: Uuid,
    run: Uuid,
    attempts: &[MapperAttempt],
    last_captured: bool,
) -> Option<MapperConnectionHint> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let state_path = project.join("state.json");
    super::runner::owned_path(project, &state_path).ok()?;
    if fs::metadata(&state_path).ok()?.len() > 32 * 1024 * 1024 {
        return None;
    }
    let state: PipelineStateFile = serde_json::from_slice(&fs::read(state_path).ok()?).ok()?;
    let groups = groups(&state);
    let last = attempts.last()?;
    let safe_attempt = |attempt: &MapperAttempt| {
        super::runner::owned_path(project, &attempt.database).is_ok()
            && super::runner::owned_path(project, &attempt.image_root).is_ok()
    };
    let gap = if last_captured && safe_attempt(last) {
        first_gap(last, &groups, deadline)
    } else {
        None
    };
    let (kind, selected, pair) = if let Some(pair) = gap {
        (HintKind::Gap, last, pair)
    } else {
        let (attempt, pair) = attempts
            .iter()
            .filter(|a| safe_attempt(a))
            .find_map(|a| a.rejected.first().map(|pair| (a, pair.clone())))?;
        (HintKind::Initialization, attempt, pair)
    };
    let views = pair.map(|prepared| {
        let frame = groups
            .iter()
            .flat_map(|g| &g.frames)
            .find(|f| f.prepared == prepared);
        HintView {
            name: frame.map_or_else(|| basename(&prepared), |f| f.name.clone()),
            source: frame.and_then(|f| f.source.clone()),
            timestamp_ms: frame.and_then(|f| f.timestamp_ms),
            thumbnail: thumbnail(project, &selected.image_root, &prepared, deadline),
        }
    });
    Some(MapperConnectionHint {
        task_id: task,
        run_id: run,
        kind,
        views,
    })
}

fn terminal_attempts(error: &SplatError) -> Option<TerminalEvidence> {
    match error {
        SplatError::EngineProcess(failure) if failure.is_mapper_geometry_failure() => {
            if let Some(evidence) = failure.mapper_connection_history.as_deref() {
                return Some(evidence.clone());
            }
            let mut evidence = TerminalEvidence::default();
            evidence.push_failure(failure);
            (!evidence.attempts.is_empty()).then_some(evidence)
        }
        SplatError::MapperInitializationEvidence { evidence, .. } => Some((**evidence).clone()),
        SplatError::Diagnostic { source, .. } => terminal_attempts(source),
        _ => None,
    }
}

pub(crate) async fn store_terminal_hint(error: &SplatError, project: &Path, task: Uuid, run: Uuid) {
    let Some(attempts) = terminal_attempts(error) else {
        return;
    };
    let root = project.to_owned();
    let job = crate::presets::spawn_pipeline_blocking(move || {
        build_hint(&root, task, run, &attempts.attempts, attempts.last_captured)
    });
    let Ok(Ok(Some(hint))) = tokio::time::timeout(Duration::from_secs(3), job).await else {
        return;
    };
    let path = hint_path(project, task, run);
    if super::runner::owned_path(project, &path).is_err() {
        return;
    }
    let Some(parent) = path.parent() else { return };
    if tokio::fs::create_dir_all(parent).await.is_ok()
        && super::runner::owned_path(project, &path).is_ok()
    {
        let _ = crate::project::manager::atomic_write_json(&path, &hint).await;
    }
}
pub(crate) async fn read_terminal_hint(
    project: &Path,
    task: Uuid,
    run: Uuid,
) -> Option<MapperConnectionHint> {
    let path = hint_path(project, task, run);
    super::runner::owned_path(project, &path).ok()?;
    let meta = tokio::fs::symlink_metadata(&path).await.ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_HINT_BYTES {
        return None;
    }
    let hint: MapperConnectionHint =
        serde_json::from_slice(&tokio::fs::read(path).await.ok()?).ok()?;
    if hint.task_id != task
        || hint.run_id != run
        || hint.views.iter().any(|v| {
            v.name.len() > 1024
                || v.source.as_ref().is_some_and(|s| s.len() > 1024)
                || v.thumbnail
                    .as_ref()
                    .is_some_and(|b| b.len() > MAX_THUMBNAIL)
        })
    {
        return None;
    }
    Some(hint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn fixture() -> (TempDir, AttemptRequest) {
        let root = TempDir::new().unwrap();
        let database = root.path().join("database.db");
        let db = Connection::open(&database).unwrap();
        db.execute_batch("CREATE TABLE images(image_id INTEGER PRIMARY KEY, name TEXT); CREATE TABLE matches(pair_id INTEGER PRIMARY KEY, rows INTEGER); CREATE TABLE two_view_geometries(pair_id INTEGER PRIMARY KEY, rows INTEGER, config INTEGER);").unwrap();
        for id in 1..=6 {
            db.execute(
                "INSERT INTO images VALUES(?1,?2)",
                rusqlite::params![id, format!("frame-{id}.png")],
            )
            .unwrap();
        }
        drop(db);
        let request = AttemptRequest {
            database,
            image_root: root.path().to_owned(),
            image_list: None,
        };
        (root, request)
    }

    fn edges(request: &AttemptRequest, edges: &[(u32, u32, bool)]) {
        let db = Connection::open(&request.database).unwrap();
        for &(a, b, valid) in edges {
            let id = pair_id(a, b);
            db.execute("INSERT OR REPLACE INTO matches VALUES(?1, 30)", [id])
                .unwrap();
            db.execute(
                "INSERT OR REPLACE INTO two_view_geometries VALUES(?1,?2,?3)",
                rusqlite::params![id, if valid { 30 } else { 0 }, if valid { 2 } else { 0 }],
            )
            .unwrap();
        }
    }

    fn group(ids: &[u32], ordered: bool) -> Group {
        Group {
            ordered,
            frames: ids
                .iter()
                .map(|id| Frame {
                    prepared: format!("frame-{id}.png"),
                    name: format!("original-{id}.png"),
                    source: None,
                    timestamp_ms: None,
                    order: Some(u64::from(*id)),
                })
                .collect(),
        }
    }

    fn gap(attempt: &MapperAttempt, groups: &[Group]) -> Option<[String; 2]> {
        first_gap(attempt, groups, Instant::now() + Duration::from_secs(2))
    }

    fn names(a: u32, b: u32) -> [String; 2] {
        [format!("frame-{a}.png"), format!("frame-{b}.png")]
    }

    #[test]
    fn first_attempted_gap_in_sequence_and_indirect_connection() {
        let (_root, request) = fixture();
        edges(
            &request,
            &[
                (1, 2, true),
                (3, 4, true),
                (5, 6, true),
                (2, 3, false),
                (4, 5, false),
            ],
        );
        let groups = [group(&[1, 2, 3, 4, 5, 6], true)];
        let attempt = capture_attempt(request.clone(), &[]).unwrap();
        assert_eq!(gap(&attempt, &groups), Some(names(2, 3)));
        edges(&request, &[(1, 4, true)]);
        let attempt = capture_attempt(request, &[]).unwrap();
        assert_eq!(
            gap(&attempt, &groups),
            Some(names(4, 5)),
            "indirect verified path crosses the first pair"
        );
    }

    #[test]
    fn unordered_photos_and_unattempted_pairs_do_not_invent_a_gap() {
        let (_root, request) = fixture();
        edges(&request, &[(1, 2, true), (3, 4, true)]);
        let attempt = capture_attempt(request.clone(), &[]).unwrap();
        assert_eq!(gap(&attempt, &[group(&[1, 2, 3, 4], true)]), None);
        edges(&request, &[(2, 3, false)]);
        let attempt = capture_attempt(request, &[]).unwrap();
        assert_eq!(gap(&attempt, &[group(&[1, 2, 3, 4], false)]), None);
        assert_eq!(
            gap(&attempt, &[group(&[1, 2], false), group(&[3, 4], false)]),
            Some(names(2, 3))
        );
    }

    #[test]
    fn attempt_image_list_and_changed_database_are_respected() {
        let (root, mut request) = fixture();
        edges(&request, &[(2, 3, false), (4, 5, false)]);
        let list = root.path().join("selected.txt");
        fs::write(&list, "frame-3.png\nframe-4.png\nframe-5.png\n").unwrap();
        request.image_list = Some(list);
        let attempt = capture_attempt(request.clone(), &[(2, 3), (4, 5), (6, 99)]).unwrap();
        assert_eq!(attempt.rejected, vec![names(4, 5)]);
        assert_eq!(
            gap(&attempt, &[group(&[1, 2, 3, 4, 5, 6], true)]),
            Some(names(4, 5))
        );
        // A later matching attempt cannot change the graph evidence from this
        // invocation. It may only supply its own evidence.
        let db = Connection::open(&request.database).unwrap();
        db.execute_batch(
            "CREATE TABLE changed(data BLOB); INSERT INTO changed VALUES(zeroblob(16384));",
        )
        .unwrap();
        drop(db);
        assert_eq!(gap(&attempt, &[group(&[1, 2, 3, 4, 5, 6], true)]), None);
        assert!(!format!("{attempt:?}").contains("frame-4.png"));
        assert!(!format!("{attempt:?}").contains("database.db"));
    }

    #[tokio::test]
    async fn rejected_successful_initialization_survives_later_no_pair_failures() {
        use crate::{
            failure::{classify, EngineFailureEvidence, EngineProcessFailure},
            pipeline::{
                inputs::{GenerationInputs, InputCheckpoint, SourceCheckpoint},
                PipelineEngine, PipelineStage,
            },
            presets::Quality,
            process::{ProcessOutput, ProcessTermination},
        };
        let (root, request) = fixture();
        // Reproduce the shape of the reported 31-frame connected database.
        // The first process exits 0 after rejecting #24/#23, but the existing
        // model admission rejects its intrinsics. Later no-pair attempts
        // have no explicit image IDs and must not erase that observation.
        let db = Connection::open(&request.database).unwrap();
        for id in 7..=31_u32 {
            db.execute(
                "INSERT INTO images VALUES(?1,?2)",
                rusqlite::params![id, format!("frame-{id}.png")],
            )
            .unwrap();
        }
        drop(db);
        let connected: Vec<_> = (1..31_u32).map(|id| (id, id + 1, true)).collect();
        edges(&request, &connected);
        for id in [23, 24] {
            image::RgbImage::from_pixel(8, 8, image::Rgb([64, 128, 192]))
                .save(root.path().join(format!("frame-{id}.png")))
                .unwrap();
        }
        let input: GenerationInputs = serde_json::from_value(serde_json::json!({
            "mode":"materials", "items":[{"id":"video-1", "source":{"kind":"video", "path":"clip.mp4"}, "projection":"perspective"}]
        })).unwrap();
        let prepared_names: Vec<_> = (1..=31).map(|id| format!("frame-{id}.png")).collect();
        let records: Vec<_> = prepared_names.iter().enumerate().map(|(index, name)| serde_json::json!({
            "preparedName":name,"batchId":"video-1","sourceName":"clip.mp4","sourceIndex":index,
            "timestampSeconds":match index {22=>3.458,23=>3.792,_=>index as f64*0.16},"pts":null
        })).collect();
        let source: SourceCheckpoint = serde_json::from_value(serde_json::json!({
            "id":"video-1","identity":"recorded","projection":"perspective","names":prepared_names,"originals":[],
            "video":{"duration":5.165,"width":768,"height":1344,"fps":24.0,"totalFrames":124,"codec":"h264","rotation":0},
            "frames":null,"panoramaRecords":records
        })).unwrap();
        let mut checkpoint = InputCheckpoint::new(input);
        checkpoint.sources.push(source);
        let mut state = PipelineStateFile::created(Quality::Fast);
        state.inputs = Some(checkpoint);
        fs::write(
            root.path().join("state.json"),
            serde_json::to_vec(&state).unwrap(),
        )
        .unwrap();
        let mut observed = EngineFailureEvidence::default();
        for line in [
            "Registering initial image pair #24 and #23",
            "Global bundle adjustment",
            "Discarding reconstruction due to bad initial pair",
            "Finding good initial image pair",
            "No good initial image pair found.",
        ] {
            observed.observe(line);
        }
        assert!(observed.mapper_success_evidence_allowed());
        let first = capture_invocation(Some(Box::new(InvocationEvidence {
            request: request.clone(),
            rejected: observed.mapper_rejected_pairs().to_vec(),
        })))
        .await
        .unwrap();
        assert_eq!(first.rejected, vec![names(24, 23)]);
        let mut evidence = TerminalEvidence::default();
        evidence.push(Some(first));
        let mut final_failure = EngineProcessFailure::from_output(
            PipelineEngine::Colmap,
            "mapper",
            &ProcessOutput {
                success: false,
                exit_code: Some(1),
                termination: ProcessTermination {
                    exit_code: Some(1),
                    ..Default::default()
                },
                stdout: "No good initial image pair found.".into(),
                stderr: "Failed to create any sparse model".into(),
            },
        );
        final_failure.mapper_connection = capture_attempt(request.clone(), &[]).map(Box::new);
        evidence.push_failure(&final_failure);
        let terminal = evidence
            .clone()
            .attach(SplatError::EngineProcess(Box::new(final_failure)));
        let task = Uuid::new_v4();
        let run = Uuid::new_v4();
        store_terminal_hint(&terminal, root.path(), task, run).await;
        let hint = read_terminal_hint(root.path(), task, run).await.unwrap();
        assert!(matches!(hint.kind, HintKind::Initialization));
        assert_eq!(hint.views[0].name, "clip.mp4");
        assert_eq!(hint.views[0].timestamp_ms, Some(3792));
        assert_eq!(hint.views[1].timestamp_ms, Some(3458));
        assert!(hint.views.iter().all(|view| view.thumbnail.is_some()));

        // All exit-0 candidates rejected by the existing geometric admission
        // have no native failed exit status, but use the same visual diagnosis.
        let invalid = evidence.clone().attach(SplatError::Process(
            "COLMAP initialization produced invalid camera parameters".into(),
        ));
        assert_eq!(
            classify(Some(PipelineStage::Reconstructing), &invalid).kind,
            Some("mapper_source")
        );
        assert!(!crate::engines::colmap::is_recoverable_mapper_geometry_failure(&invalid));
        assert!(terminal_attempts(&invalid).is_some());
        assert!(terminal_attempts(&evidence.clone().attach(SplatError::Cancelled)).is_none());
        let io = evidence
            .clone()
            .attach(SplatError::Io(std::io::Error::from_raw_os_error(5)));
        assert!(terminal_attempts(&io).is_none());
        assert_eq!(
            io.io_error().and_then(std::io::Error::raw_os_error),
            Some(5)
        );
        let no_pair = capture_attempt(request, &[]).unwrap();
        assert!(build_hint(root.path(), task, run, &[no_pair], true).is_none());
    }

    #[test]
    fn video_ordinals_order_the_hint_even_when_time_is_unknown() {
        use crate::pipeline::inputs::{GenerationInputs, InputCheckpoint};
        use crate::presets::Quality;
        let input: GenerationInputs = serde_json::from_value(serde_json::json!({
            "mode":"materials", "items":[{"id":"clip", "source":{"kind":"video","path":"clip.mp4"}, "projection":"perspective"}]
        })).unwrap();
        let mut checkpoint = InputCheckpoint::new(input);
        checkpoint.sources.push(serde_json::from_value(serde_json::json!({
            "id":"clip","identity":"recorded","projection":"perspective","names":["b.png","a.png"],"originals":[],
            "video":{"duration":2.0,"width":64,"height":48,"fps":30.0,"totalFrames":60,"codec":"h264","rotation":0},
            "frames":null,"panoramaRecords":[
                {"preparedName":"b.png","batchId":"clip","sourceName":"clip.mp4","sourceIndex":10,"timestampSeconds":4.5,"pts":4500},
                {"preparedName":"a.png","batchId":"clip","sourceName":"clip.mp4","sourceIndex":8,"timestampSeconds":null,"pts":null}
            ]
        })).unwrap());
        let mut state = PipelineStateFile::created(Quality::Fast);
        state.inputs = Some(checkpoint);
        let group = groups(&state).pop().unwrap();
        assert!(group.ordered);
        assert_eq!(group.frames[0].order, Some(8));
        assert_eq!(group.frames[0].name, "clip.mp4");
        assert_eq!(group.frames[0].timestamp_ms, None);
        assert_eq!(group.frames[1].timestamp_ms, Some(4500));
    }

    #[tokio::test]
    async fn local_hint_is_bound_to_task_and_run() {
        let root = TempDir::new().unwrap();
        let task = Uuid::new_v4();
        let run = Uuid::new_v4();
        let view = HintView {
            name: "original.png".into(),
            source: None,
            timestamp_ms: Some(1234),
            thumbnail: Some(vec![255, 216, 255, 217]),
        };
        let hint = MapperConnectionHint {
            task_id: task,
            run_id: run,
            kind: HintKind::Initialization,
            views: [view.clone(), view],
        };
        let path = hint_path(root.path(), task, run);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::project::manager::atomic_write_json(&path, &hint)
            .await
            .unwrap();
        assert_eq!(
            read_terminal_hint(root.path(), task, run)
                .await
                .unwrap()
                .views[0]
                .timestamp_ms,
            Some(1234)
        );
        assert!(read_terminal_hint(root.path(), task, Uuid::new_v4())
            .await
            .is_none());
        let other = Uuid::new_v4();
        let fake = hint_path(root.path(), task, other);
        crate::project::manager::atomic_write_json(&fake, &hint)
            .await
            .unwrap();
        assert!(read_terminal_hint(root.path(), task, other).await.is_none());
    }
}
