//! Historical previews have no edit domain. Their only data capability is a
//! short-lived read token for the exact file checked by the project catalog.
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    sync::{Arc, Mutex},
    time::SystemTime,
};

use uuid::Uuid;

use super::{
    discard_preview_asset, preview_client_path, GaussianPreviewDescriptor, GaussianPreviewSession,
    PreviewController, PreviewSource,
};
use crate::{
    error::{Result, SplatError},
    pipeline::geometry_supervision::capability::PreviewBlock,
    project::{steps, GaussianEditing},
};

#[derive(Debug)]
pub(super) struct HistoryReader {
    file: Mutex<File>,
    size: u64,
    modified: Option<SystemTime>,
}

impl HistoryReader {
    pub(super) fn read(&self, offset: u64, length: usize) -> Result<Vec<u8>> {
        let mut file = self
            .file
            .lock()
            .map_err(|_| SplatError::Process("历史模型读取会话已结束".into()))?;
        let metadata = file.metadata()?;
        if metadata.len() != self.size || metadata.modified().ok() != self.modified {
            return Err(SplatError::Process("历史模型已更改，请重新打开预览".into()));
        }
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = vec![0; length];
        file.read_exact(&mut bytes)?;
        Ok(bytes)
    }
}

impl PreviewSource {
    fn ensure_writable(&self) -> Result<()> {
        if matches!(self, Self::History(_)) {
            return Err(SplatError::Process(
                "历史模型仅供预览，不能编辑或导出".into(),
            ));
        }
        Ok(())
    }
}

impl PreviewController {
    // Call with lifecycle held. A failed load must not remove the read-only
    // guard while the old preview is still visible.
    pub(super) async fn install_preview(
        &self,
        app: &tauri::AppHandle,
        session: GaussianPreviewSession,
    ) {
        let previous = self.active.lock().await.replace(session);
        if let Some(previous) = previous {
            discard_preview_asset(app, previous).await;
        }
    }

    /// Check the active session, never a caller-supplied project ID. Check
    /// before recording a GUI export and again under lifecycle at reservation
    /// in case the preview switched while the receipt was being written.
    pub(super) async fn ensure_writable_preview(&self) -> Result<()> {
        if let Some(session) = self.active.lock().await.as_ref() {
            session.source.ensure_writable()?;
        }
        Ok(())
    }

    /// Single-call exports have no session slot. Reserve their writer while
    /// holding lifecycle so a history switch cannot race the read-only check.
    pub(super) async fn reserve_gui_ply_export(&self) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        let _lifecycle = self.lifecycle.lock().await;
        self.ensure_writable_preview().await?;
        self.export
            .clone()
            .try_lock_owned()
            .map_err(|_| SplatError::Process("已有导出正在进行".into()))
    }

    async fn ensure_history_idle(&self) -> Result<()> {
        if self.edit_save.lock().await.is_some() || self.export.try_lock().is_err() {
            return Err(SplatError::Process(
                "请等待编辑保存或导出完成后再预览历史模型".into(),
            ));
        }
        Ok(())
    }
}

pub(super) async fn prepare(
    app: &tauri::AppHandle,
    state: &PreviewController,
    project_id: Uuid,
    selector: String,
    capability: Arc<PreviewBlock>,
) -> Result<GaussianPreviewDescriptor> {
    state.ensure_history_idle().await?;
    let model = steps::registered_history_ply(project_id, &selector).await?;
    let (source, descriptor) = history_preview(project_id, selector, model);
    let session = GaussianPreviewSession {
        _capability_block: capability,
        source,
        culling: None,
        project_id,
        asset_paths: Vec::new(),
        read_token: descriptor.read_token,
        read_size: Some(descriptor.file_size),
        read_modified_ms: None,
    };
    state.install_preview(app, session).await;
    Ok(descriptor)
}

fn history_preview(
    project_id: Uuid,
    selector: String,
    model: steps::HistoryPly,
) -> (PreviewSource, GaussianPreviewDescriptor) {
    let info = model.info;
    let reader = HistoryReader {
        size: info.file_size,
        modified: model.modified,
        file: Mutex::new(model.file),
    };
    // A published PLY already includes any generation-time geometry filtering.
    // Neither today's mask nor raw-order geometry votes belong to this file.
    let descriptor = GaussianPreviewDescriptor {
        history_artifact_id: Some(selector),
        culling: None,
        project_id,
        model_path: preview_client_path(&model.path),
        asset_path: preview_client_path(&model.path),
        format: "ply",
        file_size: info.file_size,
        splat_count: info.splat_count,
        transform: Default::default(),
        editing: GaussianEditing {
            source_splat_count: info.splat_count,
            ..Default::default()
        },
        edit_mask_asset_path: None,
        read_token: Some(Uuid::new_v4()),
        reference_view: None,
        reference_view_unavailable: Some("unavailable"),
    };
    (PreviewSource::History(Arc::new(reader)), descriptor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        commands::GaussianEditSaveSession, project::GaussianTransform, reconstruction::ply::PlyInfo,
    };
    use std::fs;

    #[test]
    fn history_uses_fresh_read_tokens_no_edit_domain_and_the_verified_handle() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("final.ply");
        fs::write(&path, b"old-file").unwrap();
        let project_id = Uuid::new_v4();
        let open = || {
            history_preview(
                project_id,
                "original".into(),
                steps::HistoryPly {
                    path: path.clone(),
                    file: File::open(&path).unwrap(),
                    modified: path.metadata().unwrap().modified().ok(),
                    info: PlyInfo {
                        file_size: 8,
                        splat_count: 4,
                    },
                },
            )
        };
        let (source, descriptor) = open();
        assert!(source.ensure_writable().is_err());
        assert!(PreviewSource::Asset.ensure_writable().is_ok());
        assert!(PreviewSource::External(path.clone())
            .ensure_writable()
            .is_ok());
        assert_eq!(descriptor.project_id, project_id);
        assert_eq!(
            serde_json::to_value(&descriptor).unwrap()["historyArtifactId"],
            "original"
        );
        assert_eq!(descriptor.transform, GaussianTransform::default());
        assert_eq!(
            descriptor.editing,
            GaussianEditing {
                source_splat_count: 4,
                ..Default::default()
            }
        );
        assert!(descriptor.culling.is_none() && descriptor.edit_mask_asset_path.is_none());
        assert!(descriptor.read_token.is_some());
        assert_ne!(descriptor.read_token, open().1.read_token);
        let PreviewSource::History(reader) = source else {
            panic!("expected a pinned file")
        };
        assert_eq!(reader.read(4, 4).unwrap(), b"file");
        let moved = dir.path().join("saved.ply");
        fs::rename(&path, &moved).unwrap();
        fs::write(&path, b"new-file").unwrap();
        assert_eq!(reader.read(0, 3).unwrap(), b"old");
        fs::write(moved, b"changed length").unwrap();
        assert!(reader.read(0, 3).is_err());
    }

    #[tokio::test]
    async fn history_cannot_overtake_an_edit_reservation_or_a_single_call_export() {
        let state = PreviewController::default();
        let export = state.reserve_gui_ply_export().await.unwrap();
        assert!(state.ensure_history_idle().await.is_err());
        drop(export);
        state.ensure_history_idle().await.unwrap();
        *state.edit_save.lock().await = Some(GaussianEditSaveSession {
            culling_threshold: None,
            edit_id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            base_revision: 0,
            next_revision: 1,
            splat_count: 4,
            crop: None,
        });
        assert!(state.ensure_history_idle().await.is_err());
        state.edit_save.lock().await.take();
        state.ensure_history_idle().await.unwrap();
    }
}
