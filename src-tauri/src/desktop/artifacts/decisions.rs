//! Selection is serialized by the host's execution permit. The model switch
//! crosses two files, so first seal the intent with the old catalog. Readers
//! can then recover the exact decision on either side of the metadata commit.

use super::{
    catalog::{Decision, Index},
    check_cancel, files, invalid_output, stage_key, Artifacts, Result,
};
use crate::project::{manager::atomic_write_json, steps::adopt_model};
use chrono::Utc;
use serde_json::Value;
use std::{ops::AsyncFnOnce, path::Path};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

impl Artifacts {
    // Only fixtures can still create historical unbound decisions.
    #[cfg(test)]
    pub(crate) async fn adopt(&self, id: Uuid, revision: u64) -> Result<Value> {
        self.decide(None, id, revision, Decision::Adopt, adopt_model)
            .await
    }

    #[cfg(test)]
    pub(crate) async fn reject(&self, id: Uuid, revision: u64) -> Result<Value> {
        self.decide(None, id, revision, Decision::Reject, adopt_model)
            .await
    }

    pub(crate) async fn decide_project(
        &self,
        project_id: Uuid,
        id: Uuid,
        revision: u64,
        adopt: bool,
    ) -> Result<Value> {
        let action = if adopt {
            Decision::Adopt
        } else {
            Decision::Reject
        };
        self.decide(Some(project_id), id, revision, action, adopt_model)
            .await
    }

    async fn write_index(&self, index: &Index) -> Result<()> {
        let path = self.root.join("index.json");
        files::check_index(&path)?;
        atomic_write_json(&path, index).await?;
        Ok(())
    }

    pub(super) async fn decide(
        &self,
        project_id: Option<Uuid>,
        id: Uuid,
        revision: u64,
        action: Decision,
        publish: impl AsyncFnOnce(
            Uuid,
            Uuid,
            &Path,
            &str,
            &CancellationToken,
        ) -> crate::error::Result<()>,
    ) -> Result<Value> {
        let (result, index, model) = self
            .read_checked(
                move |catalog| catalog.check_owner(id, project_id),
                move |store, mut catalog| {
                    catalog.check_decision(id, revision, action)?;
                    let verified = if action == Decision::Adopt {
                        Some(store.verify_graph(&catalog, &[id])?)
                    } else {
                        None
                    };
                    let at = Utc::now();
                    let model = match (project_id, verified) {
                        (Some(project), Some(graph))
                            if stage_key(&catalog.get(id)?.stage) == "training" =>
                        {
                            let ply = graph.final_ply.ok_or_else(invalid_output)?;
                            Some((project, ply, catalog.stage_model(id, at)?))
                        }
                        _ => None,
                    };
                    // Precompute and seal the whole change (including every
                    // downstream invalidation) before touching the project.
                    let result = catalog.decide(id, action, at)?;
                    Ok((result, catalog.seal()?, model))
                },
            )
            .await?;
        check_cancel(&self.cancel)?;
        let Some((project, ply, intent)) = model else {
            self.write_index(&index).await?;
            return Ok(result);
        };
        self.write_index(&intent).await?;
        let published: Result<()> = match check_cancel(&self.cancel) {
            Ok(()) => publish(project, id, &ply.path, &ply.sha256, &self.cancel)
                .await
                .map_err(Into::into),
            Err(cancelled) => Err(cancelled),
        };

        // No cancellation after the metadata commit. Even if this last write
        // fails, the durable intent plus project.json already describe the
        // authoritative result. Reporting failure here would invite a second
        // switch and might discard edits made after the first one.
        let compacted = if published.is_ok() {
            self.write_index(&index).await
        } else {
            match intent.without_intent() {
                Ok(original) => self.write_index(&original).await,
                Err(error) => Err(error),
            }
        };
        if let Err(error) = compacted {
            tracing::warn!(%project, %id, %error, "Deferred artifact index consolidation");
        }
        published?;
        Ok(result)
    }
}
