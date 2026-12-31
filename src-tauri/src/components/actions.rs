//! CLI discovery is passive. Management requests only navigate to the trusted
//! desktop UI; the client never supplies an archive, URL or approval flag.
use super::{catalog, public_catalog, root, verified, ACCESS};
use crate::{
    desktop::Authority,
    engines::EnginePaths,
    tasks::{Result, ServiceError, TaskService},
};
use serde_json::{json, Value};
use tauri::{Emitter, Manager};
use tokio_util::sync::CancellationToken;

#[derive(Debug, clap::Subcommand)]
pub(crate) enum Action {
    /// List local component state and compatibility without running an engine.
    List,
    /// Inspect one component's requirements and parameters.
    Inspect {
        /// Component ID from component list (not a local file path).
        id: String,
    },
    /// Verify the full installed package and its dependencies.
    Verify {
        /// Component ID from component list (not a local file path).
        id: String,
    },
    /// Ask the user to install or repair in desktop settings.
    Install {
        /// Component ID from component list (not a local file path).
        id: String,
    },
    /// Ask the user to update in desktop settings.
    Update {
        /// Component ID from component list (not a local file path).
        id: String,
    },
    /// Ask the user to remove in desktop settings.
    Remove {
        /// Component ID from component list (not a local file path).
        id: String,
    },
}

fn unknown() -> ServiceError {
    ServiceError::new("COMPONENT_UNAVAILABLE", "此组件不在可选组件清单中")
}

pub(crate) async fn command(
    app: &tauri::AppHandle,
    service: &TaskService,
    auth: &Authority,
    engines: &EnginePaths,
    action: Action,
) -> Result<Value> {
    match action {
        Action::List => public_catalog(engines).await,
        Action::Inspect { id } => {
            let list = public_catalog(engines).await?;
            list["items"]
                .as_array()
                .and_then(|items| items.iter().find(|item| item["id"] == id))
                .cloned()
                .ok_or_else(unknown)
        }
        Action::Verify { id } => {
            let _lease = ACCESS.try_read().map_err(|_| super::busy())?;
            let path = root()?;
            let packages = catalog::active_packages(&path)?;
            let token = CancellationToken::new();
            let package = catalog::find(&packages, &id)?;
            if id != catalog::RUNTIME {
                verified(&path, catalog::find(&packages, catalog::RUNTIME)?, &token).await?;
            }
            verified(&path, package, &token).await?;
            Ok(json!({"id":id,"version":package.version,"verified":true}))
        }
        Action::Install { ref id } | Action::Update { ref id } | Action::Remove { ref id } => {
            service.control.check("cli", auth)?;
            let category = match id.as_str() {
                "flashsfm" | "vggt-mu" => "sfm",
                "instantgs" => "train",
                "gpu-runtime" => "shared",
                _ => return Err(unknown()),
            };
            let request = match action {
                Action::Install { .. } => "install",
                Action::Update { .. } => "update",
                _ => "remove",
            };
            let window = app
                .get_webview_window("main")
                .ok_or_else(|| ServiceError::new("CLIENT_NOT_READY", "请打开桌面设置"))?;
            let response = json!({"id":id,"action":request,"component":category,"requiresApproval":true,"status":"awaitingUser"});
            window
                .emit("component-request", &response)
                .map_err(|_| ServiceError::new("CLIENT_NOT_READY", "请打开桌面设置"))?;
            let _ = window.unminimize();
            let _ = window.set_focus();
            Ok(response)
        }
    }
}
