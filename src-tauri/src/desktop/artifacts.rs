//! Desktop-local, immutable step results. The host checks permissions and holds
//! the same execution permit through registration and decisions. Adopting a
//! trained model also commits a versioned selection in the project metadata.

mod catalog;
mod decisions;
mod delivery;
mod files;
pub(crate) use delivery::Delivery;
#[cfg(test)]
mod tests;

use crate::{
    project::manager::atomic_write_json,
    tasks::{Result, ServiceError},
};
use catalog::Catalog;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{btree_map::Entry, BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// The host binds every new step to an authorized project. Only a real task
/// execution supplies the two optional IDs. Old task-bound JSON is unchanged.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ArtifactProject {
    pub project_id: Uuid,
    pub task_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub input_path: PathBuf,
}

impl ArtifactProject {
    fn valid(&self) -> bool {
        !self.project_id.is_nil()
            && self.input_path.is_absolute()
            && match (self.task_id, self.run_id) {
                (None, None) => true,
                (Some(task), Some(run)) => !task.is_nil() && !run.is_nil(),
                _ => false,
            }
    }
}

/// Inputs are the actual, authorized source files/directories. Pass upstream
/// results by ID. Include model versions and the resolved device in the engine
/// description and only this step's effective settings in parameters.
#[derive(Clone, Debug)]
pub(crate) struct NewArtifact {
    pub operation_id: Uuid,
    pub project: Option<ArtifactProject>,
    pub stage: String,
    pub inputs: Vec<PathBuf>,
    pub dependencies: Vec<Uuid>,
    pub parameters: Value,
    pub engine: Value,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ArtifactStatus {
    Candidate,
    Adopted,
    Superseded,
    Rejected,
    Invalidated,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Fingerprint {
    pub sha256: String,
    pub directory: bool,
    pub files: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ArtifactInput {
    pub path: PathBuf,
    pub content: Fingerprint,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Artifact {
    pub id: Uuid,
    pub operation_id: Uuid,
    pub project: Option<ArtifactProject>,
    pub stage: String,
    pub inputs: Vec<ArtifactInput>,
    pub dependencies: Vec<Uuid>,
    pub parameters: Value,
    pub engine: Value,
    pub recipe_identity: String,
    /// Original delivery location, used for path lookup and ownership checks.
    /// Consumers always read the verified immutable copy at `output`.
    pub source_output: PathBuf,
    pub output: PathBuf,
    pub content: Fingerprint,
    pub identity: String,
    pub created_at: DateTime<Utc>,
    pub status: ArtifactStatus,
    pub revision: u64,
    scope: String,
}

#[derive(Debug, PartialEq)]
struct Capture {
    inputs: Vec<ArtifactInput>,
    sources: BTreeSet<PathBuf>,
    upstream: Vec<String>,
    scope: String,
    revision: u64,
}

#[derive(Default)]
struct VerifiedGraph {
    sources: BTreeMap<PathBuf, Fingerprint>,
    final_ply: Option<files::VerifiedPly>,
}

/// Deliberately not deserializable. Only a successful pre-computation check
/// can produce the baseline used to admit the finished output.
#[derive(Debug)]
pub(crate) struct PendingArtifact {
    root: PathBuf,
    request: NewArtifact,
    before: Capture,
}

impl PendingArtifact {
    /// The engine can resolve actual hardware, model and effective settings
    /// during execution. Replacing those descriptions must never rebase the
    /// material or dependency evidence captured before the engine ran.
    pub(crate) fn record_effective(&mut self, parameters: Value, engine: Value) {
        self.request.parameters = parameters;
        self.request.engine = engine;
    }

    fn recipe_identity(&mut self) -> Result<String> {
        let request = &mut self.request;
        let has_engine = match &request.engine {
            Value::Object(map) => !map.is_empty(),
            Value::String(value) => !value.trim().is_empty(),
            _ => false,
        };
        if !request.parameters.is_object() || !has_engine {
            return Err(ServiceError::new(
                "INVALID_ARTIFACT",
                "缺少实际参数或引擎身份",
            ));
        }
        request.parameters.sort_all_objects();
        request.engine.sort_all_objects();
        // Keep the complete request for inspection. The CLI's working/output
        // paths change on every run and are not settings. Actual input bytes
        // and upstream identities are already bound independently below.
        let mut settings = request.parameters.clone();
        if let Some(args) = settings.get_mut("requested").and_then(Value::as_object_mut) {
            args.remove("input");
            args.remove("output");
        }
        digest(&(
            stage_key(&request.stage),
            &self.before.inputs,
            &self.before.upstream,
            &settings,
            &request.engine,
        ))
    }
}

#[derive(Clone)]
pub(crate) struct Artifacts {
    root: PathBuf,
    cancel: CancellationToken,
}

fn digest(value: &impl Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

fn stage_key(stage: &str) -> &str {
    match stage {
        "sfm" | "map" | "sfm.map" | "sfm_map" => "reconstruction",
        "sfm.features" | "sfm_features" => "features",
        "match" | "sfm.match" | "sfm_match" => "matching",
        "train" => "training",
        "mask" => "masks",
        other => other,
    }
}

fn check_cancel(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(ServiceError::new("CANCELLED", "产物操作已取消"));
    }
    Ok(())
}

fn invalid_input() -> ServiceError {
    ServiceError::new("INPUT_CHANGED", "产物所依赖的输入已更改或不可读取")
}

fn invalid_output() -> ServiceError {
    ServiceError::new("ARTIFACT_INVALID", "产物缺失、已损坏或校验不匹配")
}

fn wrong_project() -> ServiceError {
    ServiceError::new(
        "ARTIFACT_PROJECT_MISMATCH",
        "产物与项目、任务、批次或输入不匹配",
    )
}

fn project_mismatch() -> ServiceError {
    ServiceError::new("PROJECT_MISMATCH", "产物未关联指定项目")
}

enum PathLookup {
    Exact,
    Step {
        project_id: Option<Uuid>,
        output: PathBuf,
    },
}

fn foreign_delivery(catalog: &Catalog, path: &Path, project_id: Option<Uuid>) -> bool {
    catalog.artifacts.iter().any(|a| {
        path.starts_with(&a.source_output)
            && (project_id.is_none() || a.project.as_ref().map(|p| p.project_id) != project_id)
    })
}

impl Artifacts {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root: root.join("artifacts"),
            cancel: CancellationToken::new(),
        }
    }

    pub(crate) fn with_cancel(mut self, cancel: CancellationToken) -> Self {
        self.cancel = cancel;
        self
    }

    /// Check an engine destination before it starts writing. Registration
    /// repeats the boundary check on the resulting filesystem object.
    pub(crate) fn check_destination(&self, path: &Path) -> Result<()> {
        files::check_destination(&self.root, path)
    }

    // Filesystem walks and hashes can be large. Keep the Tokio executor free
    // and join the worker before the host releases its execution permit.
    async fn read<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Self, Catalog) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.read_checked(|_| Ok(()), work).await
    }

    async fn read_checked<T: Send + 'static>(
        &self,
        authorize: impl FnOnce(&Catalog) -> Result<()> + Send + 'static,
        work: impl FnOnce(&Self, Catalog) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        enum Read<T, Work> {
            Complete(T),
            Recover(Catalog, Uuid, Work),
        }
        let store = self.clone();
        let read = tokio::task::spawn_blocking(move || {
            check_cancel(&store.cancel)?;
            let catalog = Catalog::load(&store.root)?;
            // Reject other projects before touching any project or payload.
            authorize(&catalog)?;
            check_cancel(&store.cancel)?;
            match catalog.pending_project()? {
                Some(project_id) => Ok(Read::Recover(catalog, project_id, work)),
                None => work(&store, catalog).map(Read::Complete),
            }
        })
        .await
        .map_err(|e| ServiceError::new("ARTIFACT_ERROR", e.to_string()))??;
        let (mut catalog, project_id, work) = match read {
            Read::Complete(result) => return Ok(result),
            Read::Recover(catalog, project_id, work) => (catalog, project_id, work),
        };
        // Only an interrupted or in-progress model switch needs a registry
        // read. Never guess which version won if the metadata is unavailable.
        let (_, metadata) = crate::project::catalog::load_registered_project(project_id).await?;
        let adopted = metadata.adopted_artifact_id();
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            check_cancel(&store.cancel)?;
            catalog.settle_model(adopted)?;
            work(&store, catalog)
        })
        .await
        .map_err(|e| ServiceError::new("ARTIFACT_ERROR", e.to_string()))?
    }

    /// Checks the declared dependencies and original inputs without creating
    /// directories, starting engines or changing any selection.
    pub(crate) async fn prepare(&self, request: NewArtifact) -> Result<PendingArtifact> {
        self.read(move |store, catalog| {
            let before = store.capture(&catalog, &request)?;
            Ok(PendingArtifact {
                root: store.root.clone(),
                request,
                before,
            })
        })
        .await
    }

    /// The stage must have finished and validated its own format. Copy to an
    /// exclusive directory, read back, then recheck the *original* baseline.
    #[cfg(test)]
    pub(crate) async fn register(
        &self,
        pending: PendingArtifact,
        output: PathBuf,
    ) -> Result<Artifact> {
        self.register_inner(pending, output, None).await
    }

    pub(crate) async fn publish(
        &self,
        pending: PendingArtifact,
        delivery: Delivery,
    ) -> Result<Artifact> {
        self.register_inner(pending, delivery.work(), Some(delivery))
            .await
    }

    async fn register_inner(
        &self,
        mut pending: PendingArtifact,
        output: PathBuf,
        delivery: Option<Delivery>,
    ) -> Result<Artifact> {
        let (artifact, commit) = self
            .read(move |store, mut catalog| {
                let recipe_identity = pending.recipe_identity()?;
                let PendingArtifact {
                    root,
                    request,
                    before,
                } = pending;
                if root != store.root {
                    return Err(wrong_project());
                }
                let existing = catalog.operation(request.operation_id, &request.stage);
                if let Some(old) = existing {
                    if old.project != request.project
                        || old.dependencies != request.dependencies
                        || old.recipe_identity != recipe_identity
                    {
                        return Err(ServiceError::new(
                            "ARTIFACT_OPERATION_CONFLICT",
                            "该操作已为此步骤登记了另一份产物",
                        ));
                    }
                    store.verify(&catalog, old.id)?;
                    return Ok((old.clone(), None));
                }
                let id = Uuid::new_v4();
                let source_output = files::canonical(&output)?;
                let (directory, output, content) =
                    files::freeze(&root, id, &source_output, &before.sources, &store.cancel)?;
                if store.capture(&catalog, &request)? != before {
                    return Err(invalid_input());
                }
                let identity = digest(&(&recipe_identity, &content))?;
                let source_output = match delivery {
                    Some(staged) => staged.publish(store, &catalog)?,
                    None => source_output,
                };
                let artifact = Artifact {
                    id,
                    operation_id: request.operation_id,
                    project: request.project,
                    stage: request.stage,
                    inputs: before.inputs,
                    dependencies: request.dependencies,
                    parameters: request.parameters,
                    engine: request.engine,
                    recipe_identity,
                    source_output,
                    output,
                    content,
                    identity,
                    created_at: Utc::now(),
                    status: ArtifactStatus::Candidate,
                    revision: before.revision,
                    scope: before.scope,
                };
                catalog.artifacts.push(artifact.clone());
                Ok((artifact, Some((catalog.seal()?, directory))))
            })
            .await?;
        if let Some((index, mut directory)) = commit {
            let path = self.root.join("index.json");
            files::check_index(&path)?;
            // Delivery already committed. Complete its matching index even if
            // the caller disconnected or sent a late cancellation.
            // Never let a dropped future remove data that an in-flight atomic
            // replacement may already reference. Unindexed directories are
            // ignored, including after a crash before the first commit.
            directory.disable_cleanup(true);
            if let Err(error) = atomic_write_json(&path, &index).await {
                directory.disable_cleanup(false);
                return Err(error.into());
            }
        }
        Ok(artifact)
    }

    /// Metadata only: callers can check original source authorization before
    /// allowing an inspect/resolve to touch any files outside the catalog.
    pub(crate) async fn lookup(&self, id: Uuid) -> Result<Artifact> {
        self.read(move |_, catalog| catalog.get(id).cloned()).await
    }

    /// Match only a registered root. An explicit delivery path must still
    /// contain the registered bytes. By-ID use survives later edits to that
    /// delivery, since resolve verifies and returns the immutable copy.
    pub(crate) async fn find_output(&self, path: &Path) -> Result<Option<Uuid>> {
        self.lookup_path(path, PathLookup::Exact).await
    }

    /// Check nested inputs and destinations before creating a project or
    /// receipt. Capture and publication both re-check their paths later.
    pub(crate) async fn check_step_paths(
        &self,
        path: &Path,
        output: &Path,
        project_id: Option<Uuid>,
    ) -> Result<Option<Uuid>> {
        self.lookup_path(
            path,
            PathLookup::Step {
                project_id,
                output: output.to_owned(),
            },
        )
        .await
    }

    /// Multiple raw sources are not an implicit dependency list. Check all
    /// roots against one catalogue snapshot before allocating the project.
    pub(crate) async fn check_raw_sources(
        &self,
        first: &Path,
        others: &[PathBuf],
        output: &Path,
        project_id: Option<Uuid>,
    ) -> Result<()> {
        let sources = std::iter::once(first.to_owned())
            .chain(others.iter().cloned())
            .collect::<Vec<_>>();
        let output = output.to_owned();
        self.read(move |store, catalog| {
            delivery::check_parent(&catalog, &output)?;
            let parent = files::canonical(output.parent().ok_or_else(invalid_output)?)?;
            for input in sources {
                check_cancel(&store.cancel)?;
                let path = files::canonical(&input)?;
                if parent.starts_with(&path) {
                    return Err(ServiceError::new(
                        "INVALID_ARGUMENT",
                        "Output cannot be inside input",
                    ));
                }
                files::require_external(&store.root, &path)?;
                if foreign_delivery(&catalog, &path, project_id)
                    || catalog
                        .artifacts
                        .iter()
                        .any(|item| item.source_output == path)
                {
                    return Err(project_mismatch());
                }
            }
            Ok(())
        })
        .await
    }

    async fn lookup_path(&self, path: &Path, purpose: PathLookup) -> Result<Option<Uuid>> {
        let path = path.to_path_buf();
        self.read(move |store, catalog| {
            if let PathLookup::Step { output, .. } = &purpose {
                delivery::check_parent(&catalog, output)?;
            }
            if path.as_os_str().is_empty() {
                return Ok(None);
            }
            let Some(path) = files::canonical_if_present(&path)? else {
                return Ok(None);
            };
            if let PathLookup::Step { project_id, .. } = purpose {
                if foreign_delivery(&catalog, &path, project_id) {
                    return Err(project_mismatch());
                }
            }
            if catalog.artifacts.is_empty() {
                return Ok(None);
            }
            let root = files::canonical(&store.root)?;
            let mut found = None;
            for a in &catalog.artifacts {
                let relative = a
                    .output
                    .strip_prefix(&store.root)
                    .map_err(|_| invalid_output())?;
                if path == a.source_output || path == root.join(relative) {
                    if found.is_some() {
                        return Err(ServiceError::new(
                            "ARTIFACT_AMBIGUOUS",
                            "该路径对应多个产物，请明确指定产物编号",
                        ));
                    }
                    found = Some(a);
                }
            }
            let Some(artifact) = found else {
                if matches!(purpose, PathLookup::Step { .. }) {
                    files::require_external(&store.root, &path)?;
                }
                return Ok(None);
            };
            if path == artifact.source_output {
                let result = files::verify(&path, &artifact.content, &store.cancel);
                check_cancel(&store.cancel)?;
                result.map_err(|_| invalid_input())?;
            }
            Ok(Some(artifact.id))
        })
        .await
    }

    /// Recover a step committed just before a lost operation receipt. An
    /// orphan directory alone cannot satisfy this lookup.
    pub(crate) async fn registered(&self, operation_id: Uuid) -> Result<Option<Artifact>> {
        self.read(move |store, catalog| {
            let mut matching = catalog
                .artifacts
                .iter()
                .filter(|a| a.operation_id == operation_id);
            let Some(artifact) = matching.next() else {
                return Ok(None);
            };
            if matching.next().is_some() {
                return Err(ServiceError::new(
                    "ARTIFACT_OPERATION_CONFLICT",
                    "该操作关联多个步骤，无法唯一恢复",
                ));
            }
            store.verify(&catalog, artifact.id)?;
            Ok(Some(artifact.clone()))
        })
        .await
    }

    pub(crate) async fn list(&self, project_id: Option<Uuid>) -> Result<Value> {
        self.read(move |_, catalog| {
            let artifacts: Vec<_> = catalog
                .artifacts
                .iter()
                .filter(|a| {
                    project_id.is_none() || a.project.as_ref().map(|p| p.project_id) == project_id
                })
                .collect();
            Ok(json!({ "artifacts": artifacts }))
        })
        .await
    }

    pub(crate) async fn desktop_steps(&self, project_id: Uuid) -> Result<Vec<Value>> {
        self.read(move |store,catalog| {
            let mut available=BTreeSet::new();
            let mut inventory=BTreeMap::new();
            let mut rows=Vec::new();
            // The catalog guarantees dependencies precede their dependents.
            for a in catalog.artifacts.iter().filter(|a|a.project.as_ref().is_some_and(|p|p.project_id==project_id)){
                check_cancel(&store.cancel)?;
                let stage=matches!(a.stage.as_str(),"extract"|"sfm"|"features"|"match"|"map");
                let intact=stage && !matches!(a.status,ArtifactStatus::Rejected|ArtifactStatus::Invalidated)
                    && a.dependencies.iter().all(|id|available.contains(id))
                    && files::inventory_matches(&a.output,&a.content,&store.cancel)
                    && a.inputs.iter().all(|i| *inventory.entry((&i.path,i.content.files,i.content.bytes))
                        .or_insert_with(||files::inventory_matches(&i.path,&i.content,&store.cancel)));
                if intact { available.insert(a.id); }
                let reusable=intact && catalog.available(a.id).is_ok() && matches!(a.stage.as_str(),"extract"|"sfm"|"map");
                rows.push(json!({"id":a.id,"operationId":a.operation_id,"stage":a.stage,"reusable":reusable,
                    "status":a.status,"revision":a.revision,"bytes":a.content.bytes,"files":a.content.files,
                    "output":a.source_output,"dependencies":a.dependencies}));
            }
            Ok(rows)
        }).await
    }

    pub(crate) async fn inspect(&self, id: Uuid) -> Result<Value> {
        self.read(move |store, catalog| {
            let artifact = catalog.get(id)?;
            let mut result = serde_json::to_value(artifact)?;
            let error = store.verify(&catalog, id).err();
            check_cancel(&store.cancel)?;
            result["valid"] = json!(error.is_none());
            result["usable"] = json!(error.is_none() && catalog.available(id).is_ok());
            // Training versions are selected explicitly, not supplied as
            // --from-artifact input to another computation.
            result["canUseAsInput"] =
                json!(result["usable"] == true && artifact.stage != "training");
            result["isCurrent"] = json!(artifact.status == ArtifactStatus::Adopted);
            result["canAdopt"] = json!(
                artifact.project.is_some()
                    && error.is_none()
                    && catalog
                        .check_decision(id, artifact.revision, catalog::Decision::Adopt)
                        .is_ok()
            );
            result["verificationError"] = json!(error);
            result["decisions"] = catalog.history(id);
            Ok(result)
        })
        .await
    }

    /// Supply only bytes from a verified, still selectable mask snapshot
    /// belonging to the project of the waiting task.
    pub(crate) async fn mask_correction(
        &self,
        id: Uuid,
        view: String,
        project_id: Uuid,
    ) -> Result<crate::pipeline::stage_control::MaskCorrection> {
        use std::io::Read;
        self.read_checked(
            move |catalog| catalog.check_owner(id, Some(project_id)),
            move |store, catalog| {
                let artifact = catalog.available(id)?;
                if artifact.stage != "mask" {
                    return Err(ServiceError::new(
                        "INVALID_ARGUMENT",
                        "只能使用本项目的遮罩产物",
                    ));
                }
                store.verify(&catalog, id)?;
                let root = files::canonical(&artifact.output)?;
                let read = |name: &str, limit: u64| -> Result<Vec<u8>> {
                    check_cancel(&store.cancel)?;
                    let path = files::canonical(&root.join(name)).map_err(|_| invalid_output())?;
                    if path.parent() != Some(root.as_path()) || !path.is_file() {
                        return Err(invalid_output());
                    }
                    let file = std::fs::File::open(path).map_err(|_| invalid_output())?;
                    let len = file.metadata().map_err(|_| invalid_output())?.len();
                    if len == 0 || len > limit {
                        return Err(invalid_output());
                    }
                    let mut bytes = Vec::with_capacity(len as usize);
                    file.take(limit + 1)
                        .read_to_end(&mut bytes)
                        .map_err(|_| invalid_output())?;
                    if bytes.len() as u64 != len {
                        return Err(invalid_output());
                    }
                    Ok(bytes)
                };
                let correction = crate::pipeline::stage_control::MaskCorrection {
                    artifact_id: id,
                    view,
                    receipt_json: read("receipt.json", 4 << 20)?,
                    original_png: read("original.png", 512 << 20)?,
                    mask_png: read("mask.png", 160 << 20)?,
                };
                store.verify(&catalog, id)?;
                Ok(correction)
            },
        )
        .await
    }

    pub(crate) async fn resolve(&self, id: Uuid) -> Result<PathBuf> {
        enum Target {
            Verified(PathBuf),
            ProjectSelection(Uuid, String),
        }
        let target = self
            .read(move |store, catalog| {
                let a = catalog.available(id)?;
                if let (ArtifactStatus::Adopted, Some(project)) = (a.status, &a.project) {
                    return Ok(Target::ProjectSelection(
                        project.project_id,
                        a.stage.clone(),
                    ));
                }
                store.verify(&catalog, id)?;
                Ok(Target::Verified(a.output.clone()))
            })
            .await?;
        match target {
            Target::Verified(path) => Ok(path),
            // Project continuation and explicit IDs use the same verified
            // choice. A concurrent change cannot redirect this ID to its peer.
            Target::ProjectSelection(project_id, stage) => self
                .selected(project_id, &stage)
                .await?
                .filter(|choice| choice.id == id)
                .map(|choice| choice.output)
                .ok_or_else(catalog::unavailable),
        }
    }

    /// A failed verification is never interpreted as permission to fall back
    /// to an older choice, another candidate or a rerun of an upstream step.
    pub(crate) async fn selected(&self, project_id: Uuid, stage: &str) -> Result<Option<Artifact>> {
        let key = stage_key(stage).to_owned();
        self.read(move |store, catalog| {
            let selected = catalog.selection(&project_id.to_string(), &key);
            if let Some(artifact) = selected {
                store.verify(&catalog, artifact.id)?;
            }
            Ok(selected.cloned())
        })
        .await
    }

    fn capture(&self, catalog: &Catalog, request: &NewArtifact) -> Result<Capture> {
        if request.operation_id.is_nil() || request.stage.trim().is_empty() {
            return Err(ServiceError::new("INVALID_ARTIFACT", "缺少操作或步骤"));
        }
        let project = request
            .project
            .as_ref()
            .filter(|p| p.valid())
            .ok_or_else(wrong_project)?;
        let mut upstream = Vec::new();
        let mut seen = BTreeSet::new();
        let mut outputs = Vec::new();
        for &id in &request.dependencies {
            if catalog.get(id)?.project.as_ref() != Some(project) {
                return Err(wrong_project());
            }
            let artifact = catalog.available(id)?;
            if !seen.insert(id) {
                return Err(ServiceError::new("INVALID_ARTIFACT", "重复的依赖产物"));
            }
            upstream.push(artifact.identity.clone());
            outputs.push(&artifact.output);
        }
        let mut checked = self.verify_graph(catalog, &request.dependencies)?.sources;
        let outputs = outputs
            .into_iter()
            .map(|path| files::canonical(path))
            .collect::<Result<Vec<_>>>()?;
        let mut inputs = Vec::new();
        for path in &request.inputs {
            let path = files::canonical(path)?;
            // Hosts may include the resolved upstream path in the list of
            // engine inputs. It is pinned by its ID, never by a mutable alias.
            if outputs.iter().any(|root| path.starts_with(root)) {
                continue;
            }
            files::require_external(&self.root, &path)?;
            // A caller may pass one file inside a delivered directory. Such
            // paths don't match find_output's exact-root lookup and must not
            // sidestep the project boundary by posing as new raw material.
            if foreign_delivery(catalog, &path, Some(project.project_id)) {
                return Err(wrong_project());
            }
            let content = match checked.entry(path.clone()) {
                Entry::Occupied(old) => old.get().clone(),
                Entry::Vacant(entry) => entry
                    .insert(files::fingerprint(&path, &self.cancel)?)
                    .clone(),
            };
            inputs.push(ArtifactInput { path, content });
        }
        if checked.is_empty() {
            return Err(ServiceError::new(
                "MISSING_INPUT",
                "需要原始输入或有效的上游产物",
            ));
        }
        let sources: BTreeSet<_> = checked.into_keys().collect();
        if !sources.contains(&files::canonical(&project.input_path)?) {
            return Err(wrong_project());
        }
        let scope = project.project_id.to_string();
        Ok(Capture {
            inputs,
            sources,
            upstream,
            revision: catalog.revision(&scope),
            scope,
        })
    }

    fn verify(&self, catalog: &Catalog, id: Uuid) -> Result<()> {
        self.verify_graph(catalog, &[id]).map(|_| ())
    }

    // Each edge points to an earlier registration. One reverse traversal checks
    // shared ancestors and source files only once, with no recursive stack.
    fn verify_graph(&self, catalog: &Catalog, roots: &[Uuid]) -> Result<VerifiedGraph> {
        let mut needed: BTreeSet<_> = roots.iter().copied().collect();
        let mut checked = VerifiedGraph::default();
        for artifact in catalog.artifacts.iter().rev() {
            if !needed.remove(&artifact.id) {
                continue;
            }
            needed.extend(artifact.dependencies.iter().copied());
            if !roots.contains(&artifact.id)
                && matches!(
                    artifact.status,
                    ArtifactStatus::Rejected | ArtifactStatus::Invalidated
                )
            {
                return Err(catalog::unavailable());
            }
            let result = files::verify(&artifact.output, &artifact.content, &self.cancel);
            check_cancel(&self.cancel)?;
            let snapshot = result.map_err(|_| invalid_output())?;
            if roots == [artifact.id] {
                checked.final_ply = snapshot.final_ply;
            }
            for input in &artifact.inputs {
                match checked.sources.entry(input.path.clone()) {
                    Entry::Occupied(entry) if entry.get() != &input.content => {
                        return Err(invalid_input());
                    }
                    Entry::Occupied(_) => {}
                    Entry::Vacant(entry) => {
                        let result = files::verify(&input.path, &input.content, &self.cancel);
                        check_cancel(&self.cancel)?;
                        result.map_err(|_| invalid_input())?;
                        entry.insert(input.content.clone());
                    }
                }
            }
        }
        if !needed.is_empty() {
            return Err(invalid_output());
        }
        Ok(checked)
    }
}
