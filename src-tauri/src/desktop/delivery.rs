//! Desktop-only delivery of a registered project's saved view. There are no
//! client-selected paths, encoder commands, or implicit generation steps.
use crate::{
    commands::model_export::{self, RenderView, SavedDelivery},
    mcp::exports::{ExportController, ExportFormat},
    process::ProcessManager,
    project::catalog,
    reconstruction::ply::inspect_gaussian_ply,
    tasks::{Result, ServiceError},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use tauri::{AppHandle, Manager};
use uuid::Uuid;

#[derive(clap::Args, Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ExportArgs {
    /// Completed project in this desktop's catalog. Writes a new file in exports/.
    #[arg(long)]
    pub(crate) project_id: Uuid,
    /// Use the desktop encoder and verify the resulting model.
    #[arg(long, value_enum)]
    pub(crate) format: ExportFormat,
    /// Allow recentering and uniform shrinking for this SPZ export only.
    #[arg(long)]
    #[serde(default)]
    pub(crate) accept_spz_adjustment: bool,
}

#[derive(clap::Args, Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RenderArgs {
    /// Completed project in this desktop's catalog. Writes a new PNG in exports/.
    #[arg(long)]
    pub(crate) project_id: Uuid,
    /// Camera position in the saved desktop view's world coordinates.
    #[arg(long, value_name = "X,Y,Z", allow_hyphen_values = true, value_parser = vector)]
    pub(crate) eye: [f32; 3],
    /// Point to look at, in the same coordinate system.
    #[arg(long, value_name = "X,Y,Z", allow_hyphen_values = true, value_parser = vector)]
    pub(crate) target: [f32; 3],
    /// Camera up direction. Must not be parallel to the viewing direction.
    #[arg(long, value_name = "X,Y,Z", default_value = "0,1,0", allow_hyphen_values = true, value_parser = vector)]
    pub(crate) up: [f32; 3],
    /// Vertical field of view in degrees (1–179).
    #[arg(long, default_value_t = 60., value_parser = fov)]
    pub(crate) fov: f32,
    /// Rendered image width in pixels (1–4096).
    #[arg(long, default_value_t = 1280, value_parser = clap::value_parser!(u32).range(1..=4096))]
    pub(crate) width: u32,
    /// Rendered image height in pixels (1–4096).
    #[arg(long, default_value_t = 720, value_parser = clap::value_parser!(u32).range(1..=4096))]
    pub(crate) height: u32,
}

fn vector(value: &str) -> std::result::Result<[f32; 3], &'static str> {
    const INVALID: &str = "expected three finite coordinates X,Y,Z";
    let mut fields = value.split(',');
    let mut result = [0.; 3];
    for component in &mut result {
        *component = fields
            .next()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .ok_or(INVALID)?;
    }
    if fields.next().is_some() {
        return Err(INVALID);
    }
    Ok(result)
}

fn fov(value: &str) -> std::result::Result<f32, &'static str> {
    value
        .parse::<f32>()
        .ok()
        .filter(|v| (1.0..=179.0).contains(v))
        .ok_or("vertical FOV must be between 1 and 179 degrees")
}

impl ExportArgs {
    pub(crate) fn absolutize(&mut self, _cwd: &Path) {}

    fn validate(&self) -> Result<()> {
        if self.format == ExportFormat::Png
            || (self.accept_spz_adjustment && self.format != ExportFormat::Spz)
        {
            return Err(ServiceError::new(
                "INVALID_ARGUMENT",
                "Only SPZ supports --accept-spz-adjustment",
            ));
        }
        Ok(())
    }

    pub(crate) async fn preflight(&self, app: &AppHandle) -> Result<Value> {
        self.validate()?;
        let mut plan = inspect(app, self.project_id, "export", self.format).await?;
        if self.format == ExportFormat::Spz {
            plan["acceptSpzAdjustment"] = json!(self.accept_spz_adjustment);
        }
        Ok(plan)
    }
}

impl RenderArgs {
    pub(crate) fn absolutize(&mut self, _cwd: &Path) {}

    // Recheck IPC values here too. In particular a zero or parallel up vector
    // would silently produce a different camera in the renderer.
    fn view(&self) -> Result<RenderView> {
        if !(1..=4096).contains(&self.width)
            || !(1..=4096).contains(&self.height)
            || !(1.0..=179.0).contains(&self.fov)
            || self
                .eye
                .iter()
                .chain(&self.target)
                .chain(&self.up)
                .any(|v| !v.is_finite())
        {
            return Err(ServiceError::new(
                "INVALID_ARGUMENT",
                "Invalid camera or PNG dimensions",
            ));
        }
        let [x, y, z]: [f64; 3] =
            std::array::from_fn(|i| f64::from(self.target[i]) - f64::from(self.eye[i]));
        let [a, b, c] = self.up.map(f64::from);
        let cross2 = (y * c - z * b).powi(2) + (z * a - x * c).powi(2) + (x * b - y * a).powi(2);
        let norms2 = (x * x + y * y + z * z) * (a * a + b * b + c * c);
        if cross2 <= 1e-12 * norms2 {
            return Err(ServiceError::new(
                "INVALID_ARGUMENT",
                "Provide distinct eye and target points and a non-parallel up direction",
            ));
        }
        Ok(RenderView {
            eye: self.eye,
            target: self.target,
            up: self.up,
            fov: self.fov,
            width: self.width,
            height: self.height,
        })
    }

    pub(crate) async fn preflight(&self, app: &AppHandle) -> Result<Value> {
        let view = self.view()?;
        let mut plan = inspect(app, self.project_id, "render", ExportFormat::Png).await?;
        plan["view"] = json!(view);
        Ok(plan)
    }
}

async fn inspect(app: &AppHandle, id: Uuid, step: &str, format: ExportFormat) -> Result<Value> {
    let (root, source, metadata) = catalog::registered_editable_ply_for_project(id)
        .await
        .map_err(|_| {
            let mut error = ServiceError::new(
                "MISSING_UPSTREAM",
                "A completed, registered Gaussian project is required",
            );
            error.details = Some(json!({ "missing": ["registeredEditablePly"] }));
            error
        })?;
    model_export::check_saved_source(&root, &source, &metadata)?;
    app.state::<ExportController>().check_executor().await?;
    let info = inspect_gaussian_ply(&source)?;
    metadata.transform.validate()?;
    let editing = metadata.editing.validate(info.splat_count)?;
    catalog::culling_threshold(&root, editing.culling_threshold)?;
    Ok(json!({
        "step": step, "projectId": id, "editRevision": editing.revision, "format": format.internal(),
        "sourceSplatCount": info.splat_count, "outputDirectory": "exports",
        "reuse": ["registeredEditablePly", "savedEdits"], "compute": [step],
        "affected": [], "missing": []
    }))
}

pub(crate) async fn export(
    app: &AppHandle,
    process: &ProcessManager,
    args: ExportArgs,
) -> Result<Value> {
    args.validate()?;
    app.state::<ExportController>()
        .run_desktop(
            app,
            process.child_token(),
            args.project_id,
            args.format,
            SavedDelivery::Cli,
            args.accept_spz_adjustment,
        )
        .await
}

pub(crate) async fn render(
    app: &AppHandle,
    process: &ProcessManager,
    args: RenderArgs,
) -> Result<Value> {
    let view = args.view()?;
    app.state::<ExportController>()
        .run_desktop(
            app,
            process.child_token(),
            args.project_id,
            ExportFormat::Png,
            SavedDelivery::Render(view),
            false,
        )
        .await
}

#[cfg(test)]
mod tests;
