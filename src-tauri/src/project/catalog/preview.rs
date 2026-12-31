//! Disposable browsing data. The registry owns the ID/path binding and only a
//! fresh scan can make a project available to task recovery or model access.
use std::{collections::HashSet, io::Read, time::Duration};

use tokio::time::Instant;

use super::{
    scan::{self, Bindings, Candidate, Scan},
    *,
};

const VERSION: u32 = 1;
const PAGE: usize = 40;
const MAX_READS: usize = PAGE * 2;
const READ_BUDGET: Duration = Duration::from_millis(350);
const WARM_READ_BUDGET: Duration = Duration::from_millis(60);
const MAX_CACHE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Cache {
    schema_version: u32,
    projects: Vec<CachedProject>,
}

// Deliberately omit model paths, availability, reshoot permissions and logs.
// An old or edited cache must never populate these fields on deserialization.
#[derive(PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedProject {
    id: Uuid,
    project_path: PathBuf,
    name: String,
    task_kind: String,
    status: ProjectStatus,
    created_at: DateTime<Utc>,
    completed_at: Option<DateTime<Utc>>,
    duration_ms: Option<u64>,
    quality: Option<crate::presets::Quality>,
    source_name: String,
    model_format: Option<crate::project::ImportedGaussianFormat>,
    file_size: Option<u64>,
    splat_count: Option<u64>,
    workspace_task_id: Option<Uuid>,
    adopted_artifact_id: Option<Uuid>,
}

impl From<&ProjectSummary> for CachedProject {
    fn from(project: &ProjectSummary) -> Self {
        Self {
            id: project.id,
            project_path: project.project_path.clone(),
            name: project.name.clone(),
            task_kind: project.task_kind.into(),
            status: project.status,
            created_at: project.created_at,
            completed_at: project.completed_at,
            duration_ms: project.duration_ms,
            quality: project.quality,
            source_name: project.source_name.clone(),
            model_format: project.model_format,
            file_size: project.file_size,
            splat_count: project.splat_count,
            workspace_task_id: project.workspace_task_id,
            adopted_artifact_id: project.adopted_artifact_id,
        }
    }
}

impl CachedProject {
    fn kind(&self) -> Option<&'static str> {
        match self.task_kind.as_str() {
            "generation" => Some("generation"),
            "steps" => Some("steps"),
            "reshoot" => Some("reshoot"),
            "import" => Some("import"),
            _ => None,
        }
    }

    fn summary(&self) -> Option<ProjectSummary> {
        Some(ProjectSummary {
            id: self.id,
            project_path: self.project_path.clone(),
            name: self.name.clone(),
            task_kind: self.kind()?,
            status: self.status,
            created_at: self.created_at,
            completed_at: self.completed_at,
            duration_ms: self.duration_ms,
            quality: self.quality,
            source_name: self.source_name.clone(),
            model_format: self.model_format,
            file_size: self.file_size,
            splat_count: self.splat_count,
            workspace_task_id: self.workspace_task_id,
            adopted_artifact_id: self.adopted_artifact_id,
            final_ply: None,
            source_available: None,
            reshoot_eligible: None,
            reshoot_reason: None,
            registered_ratio: None,
            points_3d: None,
            failure_message: None,
        })
    }
}

pub(super) fn cache_path(index: &Path) -> PathBuf {
    index.with_extension("preview.json")
}

impl Cache {
    pub(super) async fn load(index: &Path) -> Self {
        let path = cache_path(index);
        tokio::task::spawn_blocking(move || {
            steps::authorize_e2e(&path).ok()?;
            let mut bytes = Vec::new();
            std::fs::File::open(path)
                .ok()?
                .take(MAX_CACHE_BYTES + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.len() as u64 > MAX_CACHE_BYTES {
                return None;
            }
            let cache: Self = serde_json::from_slice(&bytes).ok()?;
            (cache.schema_version == VERSION).then_some(cache)
        })
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
    }

    pub(super) fn matching(
        &self,
        bindings: &Bindings,
        include: impl Fn(Uuid) -> bool,
    ) -> Vec<ProjectSummary> {
        let mut seen = HashSet::new();
        self.projects
            .iter()
            .filter(|row| include(row.id) && bindings.matches(row.id, &row.project_path))
            .filter_map(CachedProject::summary)
            .filter(|row| seen.insert(row.id))
            .collect()
    }

    pub(super) async fn update(&self, index: &Path, view: &scan::View) -> Result<()> {
        let next = Self {
            schema_version: VERSION,
            projects: view
                .projects
                .iter()
                .chain(&view.pending_projects)
                .map(CachedProject::from)
                .collect(),
        };
        if *self != next && !(self.projects.is_empty() && next.projects.is_empty()) {
            let path = cache_path(index);
            steps::authorize_e2e(&path)?;
            atomic_write_json(&path, &next).await?;
        }
        Ok(())
    }
}

pub(super) fn first_page(
    mut projects: Vec<ProjectSummary>,
    selected: Option<Uuid>,
) -> Vec<ProjectSummary> {
    sort_summaries(&mut projects);
    let mut seen = HashSet::new();
    projects.retain(|row| seen.insert(row.id) && (seen.len() <= PAGE || selected == Some(row.id)));
    projects
}

pub(super) async fn startup_at(
    index_path: &Path,
    selected: Option<Uuid>,
    roots: impl std::future::Future<Output = Result<Vec<PathBuf>>>,
) -> Result<Vec<ProjectSummary>> {
    // Atomic replacement gives us an immutable snapshot without queuing behind
    // a recovery write. A missing or broken registry falls back to discovery.
    let start = Instant::now();
    let (index, cache) = tokio::join!(scan::read_snapshot(index_path), Cache::load(index_path));
    let index = index
        .map(|snapshot| snapshot.index)
        .unwrap_or_else(|_| empty_index());
    let bindings = Bindings::new(&index);
    let mut cached = HashSet::new();
    // The cache contains two separately sorted lists (verified and offline).
    // Only materialize the winning page and any out-of-page selection.
    let mut valid = cache
        .projects
        .iter()
        .filter(|row| bindings.matches(row.id, &row.project_path) && row.kind().is_some())
        .filter(|row| cached.insert(row.id))
        .collect::<Vec<_>>();
    valid.sort_by_key(|row| std::cmp::Reverse(row.completed_at.unwrap_or(row.created_at)));
    let mut rows = valid
        .into_iter()
        .enumerate()
        .filter(|(i, row)| *i < PAGE || Some(row.id) == selected)
        .filter_map(|(_, row)| row.summary())
        .collect::<Vec<_>>();
    // Registrations append. Prefer the selected ID, even far outside the
    // bounded first batch, and use original timestamps for the final order.
    let missing = |entry: &&IndexedProject| {
        !cached.contains(&entry.id) && bindings.matches(entry.id, &entry.path)
    };
    let candidates = index
        .projects
        .iter()
        .filter(|entry| Some(entry.id) == selected)
        .chain(
            index
                .projects
                .iter()
                .rev()
                .filter(|entry| Some(entry.id) != selected),
        )
        .filter(missing)
        .take(MAX_READS)
        .map(Candidate::registered)
        .collect::<Vec<_>>();
    let reads = candidates.len();
    if reads > 0 {
        // A few never-seen offline entries should not delay an already
        // browsable page. Give an uncached selection the full cold budget.
        let budget = if !rows.is_empty() && selected.is_none_or(|id| cached.contains(&id)) {
            WARM_READ_BUDGET
        } else {
            READ_BUDGET
        };
        rows.extend(
            scan::inspect(candidates, Scan::Preview(Instant::now() + budget))
                .await
                .projects,
        );
    }
    if rows.is_empty() {
        // Resolve settings only on a cold miss. Discovery cannot bypass an
        // existing binding just because its project was inaccessible.
        rows = discover_at(&roots.await?, selected).await?;
        rows.retain(|row| {
            bindings.unclaimed(row.id, &row.project_path)
                || bindings.matches(row.id, &row.project_path)
        });
    }
    let page = first_page(rows, selected);
    tracing::debug!(
        cached = cached.len(),
        reads,
        displayed = page.len(),
        elapsed_ms = start.elapsed().as_millis() as u64,
        "catalog preview"
    );
    Ok(page)
}

async fn discover_at(roots: &[PathBuf], selected: Option<Uuid>) -> Result<Vec<ProjectSummary>> {
    let mut paths = Vec::new();
    // Standalone and legacy project names can be probed directly even when
    // the selected directory falls outside the enumeration limit.
    if let Some(id) = selected {
        for root in roots {
            paths.push(root.join(format!("steps-{id}")));
            paths.push(root.join(id.to_string()));
        }
    }
    let mut discovered = scan::discover(
        roots,
        Scan::Preview(Instant::now() + Duration::from_millis(150)),
    )
    .await?
    .paths;
    if let Some(id) = selected {
        let suffix = format!("_{}", &id.simple().to_string()[..8]);
        discovered.sort_by_key(|path| {
            !path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(&suffix))
        });
    }
    paths.extend(discovered);
    let mut seen = HashSet::new();
    let candidates = paths
        .into_iter()
        .filter(|path| seen.insert(path.clone()))
        .take(MAX_READS)
        .map(Candidate::discovered)
        .collect();
    let rows = scan::inspect(candidates, Scan::Preview(Instant::now() + READ_BUDGET))
        .await
        .projects;
    Ok(rows)
}
