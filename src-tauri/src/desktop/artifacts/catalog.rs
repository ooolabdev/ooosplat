//! Immutable metadata and the current choices are committed together. No
//! recovery scan of the object directory and no mutation on read.

use super::{
    digest, files, project_mismatch, stage_key, Artifact, ArtifactStatus, Result, ServiceError,
};
use crate::project::manager::read_durable_json_bytes_sync;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::ErrorKind,
    path::Path,
};
use uuid::Uuid;

const VERSION: u32 = 1;

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Decision {
    Adopt,
    Reject,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Change {
    id: Uuid,
    action: Decision,
    revision: u64,
    at: DateTime<Utc>,
    previous_id: Option<Uuid>,
    invalidated: Vec<Uuid>,
}

// The pre-decision catalog and this intent are sealed together. The selected
// ID in project.json determines which side of the decision a reader sees.
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PendingModel {
    id: Uuid,
    at: DateTime<Utc>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Catalog {
    pub artifacts: Vec<Artifact>,
    decisions: Vec<Change>,
    // Omit when idle to preserve the checksum of every v1 catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_model: Option<PendingModel>,
}

/// Detect accidental corruption of a saved choice or recipe, in addition to
/// validating each referenced payload separately when it is used.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Index {
    schema_version: u32,
    sha256: String,
    data: Catalog,
}

impl Index {
    pub fn without_intent(mut self) -> Result<Self> {
        self.data.pending_model = None;
        self.data.seal()
    }
}

fn corrupt() -> ServiceError {
    ServiceError::new("ARTIFACT_INDEX_INVALID", "产物索引损坏或版本不兼容")
}

pub(super) fn unavailable() -> ServiceError {
    ServiceError::new("ARTIFACT_UNAVAILABLE", "该产物已拒绝、被替代或依赖已失效")
}

impl Catalog {
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join("index.json");
        if !files::check_index(&path)? {
            return Ok(Self::default());
        }
        let bytes = match read_durable_json_bytes_sync(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
        };
        let index: Index = serde_json::from_slice(&bytes).map_err(|_| corrupt())?;
        if index.schema_version != VERSION || index.sha256 != digest(&index.data)? {
            return Err(corrupt());
        }
        let mut seen = BTreeMap::new();
        let mut revisions = BTreeMap::new();
        let mut selections = BTreeSet::new();
        for a in &index.data.artifacts {
            let valid_scope = match &a.project {
                Some(p) => p.valid() && a.scope == p.project_id.to_string(),
                None => a.scope.len() == 64 && a.scope.bytes().all(|b| b.is_ascii_hexdigit()),
            };
            if a.id.is_nil()
                || !valid_scope
                || a.revision == 0
                || a.output.parent() != Some(root.join(a.id.to_string()).as_path())
                || a.output.file_name().is_none()
                || a.dependencies
                    .iter()
                    .any(|id| seen.get(id).copied() != Some(&a.project))
                || seen.insert(a.id, &a.project).is_some()
                || revisions
                    .insert(&a.scope, a.revision)
                    .is_some_and(|r| r != a.revision)
                || (a.status == ArtifactStatus::Adopted
                    && !selections.insert((&a.scope, stage_key(&a.stage))))
            {
                return Err(corrupt());
            }
        }
        Ok(index.data)
    }

    pub fn stage_model(&self, id: Uuid, at: DateTime<Utc>) -> Result<Index> {
        let mut staged = self.clone();
        staged.pending_model = Some(PendingModel { id, at });
        staged.seal()
    }

    pub fn pending_project(&self) -> Result<Option<Uuid>> {
        let Some(intent) = self.pending_model else {
            return Ok(None);
        };
        let a = self.get(intent.id).map_err(|_| corrupt())?;
        if stage_key(&a.stage) != "training"
            || !matches!(
                a.status,
                ArtifactStatus::Candidate | ArtifactStatus::Superseded
            )
        {
            return Err(corrupt());
        }
        Ok(Some(a.project.as_ref().ok_or_else(corrupt)?.project_id))
    }

    /// Reads never repair a project or rewrite the catalog. The next normal
    /// writer seals the resolved view, including the original decision time.
    pub fn settle_model(&mut self, adopted: Option<Uuid>) -> Result<()> {
        if let Some(intent) = self.pending_model.take() {
            if adopted == Some(intent.id) {
                self.decide(intent.id, Decision::Adopt, intent.at)?;
            }
        }
        Ok(())
    }

    pub fn seal(self) -> Result<Index> {
        Ok(Index {
            schema_version: VERSION,
            sha256: digest(&self)?,
            data: self,
        })
    }

    pub fn get(&self, id: Uuid) -> Result<&Artifact> {
        self.artifacts
            .iter()
            .find(|a| a.id == id)
            .ok_or_else(|| ServiceError::new("ARTIFACT_NOT_FOUND", "找不到已登记的产物"))
    }

    pub fn check_owner(&self, id: Uuid, project_id: Option<Uuid>) -> Result<()> {
        if self.get(id)?.project.as_ref().map(|p| p.project_id) != project_id {
            return Err(project_mismatch());
        }
        Ok(())
    }

    pub fn operation(&self, operation_id: Uuid, stage: &str) -> Option<&Artifact> {
        self.artifacts
            .iter()
            .find(|a| a.operation_id == operation_id && stage_key(&a.stage) == stage_key(stage))
    }

    pub fn available(&self, id: Uuid) -> Result<&Artifact> {
        let a = self.get(id)?;
        // Historical unbound receipts can be listed, inspected and recovered
        // after a lost response, but never selected as new engine inputs.
        if a.project.is_none() {
            return Err(project_mismatch());
        }
        match a.status {
            ArtifactStatus::Candidate if self.selection(&a.scope, &a.stage).is_some() => {
                Err(ServiceError::new(
                    "ARTIFACT_NOT_SELECTED",
                    "此步骤已采用其他结果，请先明确切换候选",
                ))
            }
            ArtifactStatus::Candidate | ArtifactStatus::Adopted => Ok(a),
            _ => Err(unavailable()),
        }
    }

    pub fn selection(&self, scope: &str, stage: &str) -> Option<&Artifact> {
        self.artifacts.iter().find(|a| {
            a.status == ArtifactStatus::Adopted
                && a.scope == scope
                && stage_key(&a.stage) == stage_key(stage)
        })
    }

    pub fn revision(&self, scope: &str) -> u64 {
        self.artifacts
            .iter()
            .find(|a| a.scope == scope)
            .map_or(1, |a| a.revision)
    }

    pub fn history(&self, id: Uuid) -> Value {
        let edits: Vec<_> = self
            .decisions
            .iter()
            .filter(|change| {
                change.id == id
                    || change.previous_id == Some(id)
                    || change.invalidated.contains(&id)
            })
            .collect();
        json!(edits)
    }

    pub fn check_decision(&self, id: Uuid, revision: u64, action: Decision) -> Result<()> {
        let a = self.get(id)?;
        if a.revision != revision {
            let mut error = ServiceError::new(
                "ARTIFACT_REVISION_MISMATCH",
                "产物选择已更新，请重新检查候选",
            );
            error.details = Some(json!({ "id": id, "revision": a.revision }));
            return Err(error);
        }
        if !matches!(
            a.status,
            ArtifactStatus::Candidate | ArtifactStatus::Superseded
        ) {
            return Err(unavailable());
        }
        if action == Decision::Reject {
            // Rejecting a candidate must not silently detach a selected result.
            let mut parents = BTreeSet::from([id]);
            for child in &self.artifacts {
                if child.dependencies.iter().any(|p| parents.contains(p)) {
                    if child.status == ArtifactStatus::Adopted {
                        return Err(ServiceError::new(
                            "ARTIFACT_IN_USE",
                            "已有采用的结果依赖此产物",
                        ));
                    }
                    parents.insert(child.id);
                }
            }
        }
        Ok(())
    }

    pub fn decide(&mut self, id: Uuid, action: Decision, at: DateTime<Utc>) -> Result<Value> {
        let selected = self.get(id)?;
        let scope = selected.scope.clone();
        let key = stage_key(&selected.stage).to_owned();
        let mut scopes = BTreeSet::from([scope.clone()]);
        let mut previous_id = None;
        let mut invalidated = Vec::new();
        if action == Decision::Adopt {
            // Walk the actual edges in registration order. A replacement that
            // itself used the old mask is a new root, not a stale descendant.
            let mut displaced = BTreeSet::new();
            for a in &mut self.artifacts {
                if a.id == id {
                    continue;
                }
                if a.scope == scope && stage_key(&a.stage) == key {
                    displaced.insert(a.id);
                    if a.status == ArtifactStatus::Adopted {
                        previous_id = Some(a.id);
                        a.status = ArtifactStatus::Superseded;
                    }
                } else if a.dependencies.iter().any(|d| displaced.contains(d)) {
                    displaced.insert(a.id);
                    if !matches!(
                        a.status,
                        ArtifactStatus::Rejected | ArtifactStatus::Invalidated
                    ) {
                        a.status = ArtifactStatus::Invalidated;
                        scopes.insert(a.scope.clone());
                        invalidated.push(a.id);
                    }
                }
            }
        }
        // A decision for B also advances A's comparison version. An old
        // instruction naming A therefore cannot undo the new choice.
        for a in &mut self.artifacts {
            if scopes.contains(&a.scope) {
                a.revision = a.revision.checked_add(1).ok_or_else(corrupt)?;
            }
            if a.id == id {
                a.status = match action {
                    Decision::Adopt => ArtifactStatus::Adopted,
                    Decision::Reject => ArtifactStatus::Rejected,
                };
            }
        }
        let selected = self.get(id)?;
        let change = Change {
            id,
            action,
            revision: selected.revision,
            at,
            previous_id,
            invalidated,
        };
        let mut result = serde_json::to_value(selected)?;
        result["previousId"] = json!(previous_id);
        result["invalidated"] = json!(change.invalidated);
        self.decisions.push(change);
        Ok(result)
    }
}
