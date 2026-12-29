use super::*;
use crate::pipeline::{review_render, runner::review_masks};
use sha2::{Digest, Sha256};

fn proof(data: &Value) -> Result<String> {
    let identity = data["identity"]
        .as_str()
        .filter(|v| !v.is_empty())
        .ok_or_else(stale)?;
    // The model identity is stable across A -> B -> A. The decision,
    // however, is valid only for the selection that was inspected.
    if data.get("candidateId").is_some() || data.get("candidateRevision").is_some() {
        let id = data["candidateId"].as_str().ok_or_else(stale)?;
        let revision = data["candidateRevision"].as_u64().ok_or_else(stale)?;
        return Ok(format!("{identity}:{id}:{revision}"));
    }
    Ok(identity.to_owned())
}
pub(super) async fn identity(stage: &str, project: &Path) -> Result<String> {
    match stage {
        "masks" => Ok(review_masks::identity(project).await?),
        "delivery" => Ok(stage_control::delivery_candidate(project).await?.1),
        "reconstruction" => proof(&stage_control::reconstruction_evidence(project).await?),
        _ => Err(required()),
    }
}

async fn file_proof(file: &Path) -> Result<String> {
    let meta = tokio::fs::symlink_metadata(file)
        .await
        .map_err(|_| stale())?;
    if !meta.is_file() {
        return Err(stale());
    }
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
        return Err(stale());
    }
    if meta.len() == 0 || meta.len() > 64 * 1024 * 1024 {
        return Err(stale());
    }
    let bytes = tokio::fs::read(file).await?;
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(stale());
    }
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

impl Ticket {
    /// Pages can be inspected in any order, but a new identity, run, session
    /// or control grant cannot inherit coverage from an earlier inspection.
    fn include_page(&mut self, previous: Option<&Self>) {
        if let Some(previous) = previous.filter(|prior| {
            self.run == prior.run
                && self.revision == prior.revision
                && self.session == prior.session
                && self.control == prior.control
                && self.stage == prior.stage
                && self.identity == prior.identity
        }) {
            self.remaining_views
                .retain(|v| previous.remaining_views.contains(v));
        }
        self.remaining_views
            .retain(|id| !self.editable_views.iter().any(|(v, _)| v == id));
    }

    pub(super) async fn verify(&self) -> Result<()> {
        for (file, digest) in &self.files {
            if file.parent() != Some(self.directory.path()) || file_proof(file).await? != *digest {
                return Err(stale());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn corrections_require_fresh_coverage_bound_to_the_same_inspection() {
    let first = Ticket {
        run: Uuid::new_v4(),
        revision: 8,
        session: Uuid::new_v4(),
        control: 2,
        stage: "masks".into(),
        identity: "v1".into(),
        digest: "first".into(),
        files: vec![],
        editable_views: vec![("first".into(), (200, 200))],
        remaining_views: vec!["first".into(), "second".into()],
        directory: Arc::new(tempfile::tempdir().unwrap()),
    };
    let mut page = first.clone();
    page.include_page(None);
    assert_eq!(page.remaining_views, ["second"]);
    let mut next = first.clone();
    next.editable_views[0].0 = "second".into();
    let mut same = next.clone();
    same.include_page(Some(&page));
    assert!(same.remaining_views.is_empty());
    for mutate in 0..5 {
        let mut changed = next.clone();
        match mutate {
            0 => changed.run = Uuid::new_v4(),
            1 => changed.session = Uuid::new_v4(),
            2 => changed.control += 1,
            3 => changed.revision += 1,
            _ => changed.identity = "v2".into(),
        }
        changed.include_page(Some(&page));
        assert_eq!(changed.remaining_views, ["first"]);
    }
}

pub(super) async fn waiting(
    service: &TaskService,
    id: Uuid,
    run: Uuid,
) -> Result<(TaskRecord, PathBuf, String)> {
    let task = service.get(id).await?;
    if task.run_id != Some(run) {
        return Err(ServiceError::new("STALE_RUN_ID", "Task run changed"));
    }
    let review = task.review.as_deref().ok_or_else(required)?;
    review.ensure_open()?;
    if task.status != TaskStatus::Waiting || task.project_deleted {
        return Err(required());
    }
    let root = task.project_path.clone().ok_or_else(stale)?;
    let project_id = task.project_id.ok_or_else(stale)?;
    let (registered, _) = catalog::load_registered_project(project_id).await?;
    if registered.canonicalize()? != root.canonicalize()? {
        return Err(stale());
    }
    let state = lifecycle::state(&root).await?;
    let stage = stage_control::review_waiting(&state).ok_or_else(required)?;
    if review.pending.as_deref() != Some(stage)
        || task.substage.as_deref() != Some(stage)
        || stage_control::recovered_waiting(&state, review.checkpoint_run(run, stage)).is_none()
    {
        return Err(stale());
    }
    service.authorized_start_inputs(&task)?;
    Ok((task, root, stage.into()))
}

impl TaskService {
    pub(crate) async fn review_inspect(
        &self,
        id: Uuid,
        run: Uuid,
        options: Value,
    ) -> Result<Value> {
        let (source, session, control) = self.review_auth()?;
        let permit = self.control.acquire(source, "review", &self.authority)?;
        let (task, project, stage) = waiting(self, id, run).await?;
        let review = task.review.as_deref().ok_or_else(required)?;
        if !options.is_object()
            || stage != "masks" && options.as_object().is_some_and(|v| !v.is_empty())
        {
            return Err(invalid());
        }
        let directory = Arc::new(
            tempfile::Builder::new()
                .prefix("review-")
                .tempdir_in(&self.root)?,
        );
        let mut data = match stage.as_str() {
            "masks" => {
                review_masks::evidence(&project, directory.path(), options, permit.token()).await?
            }
            "reconstruction" => stage_control::reconstruction_evidence(&project).await?,
            "delivery" => {
                let (candidate, digest) = stage_control::delivery_candidate(&project).await?;
                let mut data = review_render::evidence(
                    &project,
                    &candidate,
                    &digest,
                    directory.path(),
                    permit.token(),
                )
                .await?;
                data["identity"] = json!(digest);
                data
            }
            _ => return Err(required()),
        };
        let identity = proof(&data)?;
        let mut files = Vec::new();
        if let Some(images) = data["images"].as_array_mut() {
            for image in images {
                let name = image["file"].as_str().ok_or_else(stale)?;
                if name.contains(['/', '\\', ':']) || !name.ends_with(".png") {
                    return Err(stale());
                }
                let file = directory.path().join(name);
                let digest = file_proof(&file).await?;
                // Do not establish a new trust baseline from a file replaced
                // between rendering and ticket issuance.
                if (stage == "delivery" || image.get("sha256").is_some())
                    && image["sha256"].as_str() != Some(digest.as_str())
                {
                    return Err(stale());
                }
                image["file"] = json!(file);
                image["sha256"] = json!(digest);
                files.push((file, digest));
            }
        }
        if stage == "delivery" && files.len() < 3 || stage == "masks" && files.len() < 2 {
            return Err(ServiceError::new(
                "INSUFFICIENT_EVIDENCE",
                "Missing visual comparison(s)",
            ));
        }
        let digest = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&json!([
                id,
                run,
                control,
                stage,
                task.revision,
                &data,
                Uuid::new_v4()
            ]))?)
        );
        data["taskId"] = json!(id);
        data["runId"] = json!(run);
        data["stage"] = json!(stage);
        data["evidence"] = json!(digest);
        data["review"] = review.summary();
        data["remainingRetries"] = json!(review.remaining(&stage));
        let editable_views = data["views"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| v["editable"] == true)
            .filter_map(|v| {
                Some((
                    v["view"].as_str()?.to_owned(),
                    (
                        u32::try_from(v["width"].as_u64()?).ok()?,
                        u32::try_from(v["height"].as_u64()?).ok()?,
                    ),
                ))
            })
            .collect();
        self.review_auth()?;
        self.authorized_start_inputs(&task)?;
        if permit.token().is_cancelled()
            || permit.handoff().is_cancelled()
            || self.get(id).await?.revision != task.revision
        {
            return Err(stale());
        }
        review.ensure_open()?;
        let mut ticket = Ticket {
            run,
            revision: task.revision,
            stage,
            identity,
            digest,
            session,
            control,
            files,
            editable_views,
            directory,
            remaining_views: review.recheck_views.clone(),
        };
        let mut tickets = self
            .review_tickets
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if ticket.stage == "masks" {
            ticket.include_page(tickets.get(&id));
            data["remainingViews"] = json!(ticket.remaining_views);
        }
        tickets.insert(id, ticket);
        Ok(data)
    }
}
