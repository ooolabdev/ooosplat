#![recursion_limit = "256"]

mod agent_integrations;
mod appearance;
mod auxiliary_log;
pub mod commands;
mod components;
pub mod desktop;
pub mod diagnostics;
pub mod engines;
pub mod error;
pub mod failure;
pub mod imports;
mod mask_models;
pub mod mcp;
pub mod pipeline;
pub mod planner;
pub mod presets;
pub mod process;
pub mod project;
pub mod reconstruction;
pub mod tasks;
pub mod telemetry;
pub mod updates;
pub mod video;

#[cfg(all(feature = "e2e", not(debug_assertions)))]
compile_error!("The e2e harness must never be included in a release build");
#[cfg(feature = "e2e")]
pub mod testing;

#[cfg(all(
    ooosplat_native_qa,
    any(not(windows), not(debug_assertions), feature = "e2e", test)
))]
compile_error!("Native QA cannot be used in release, simulated or unit-test builds");
#[cfg(ooosplat_native_qa)]
mod native_qa;

#[cfg(all(test, windows, target_env = "msvc"))]
mod windows_manifest_tests {
    #[test]
    fn test_executable_embeds_common_controls_v6_without_a_sidecar() {
        use windows_sys::Win32::System::LibraryLoader::{
            FindResourceW, GetModuleHandleW, LoadResource, LockResource, SizeofResource,
        };
        // Read the executing EXE's embedded RT_MANIFEST (24), resource ID 1.
        // This cannot accidentally pass by finding an external .exe.manifest.
        unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            assert!(!module.is_null());
            let resource = FindResourceW(
                module,
                std::ptr::without_provenance(1),
                std::ptr::without_provenance(24),
            );
            assert!(
                !resource.is_null(),
                "The test EXE must embed its own manifest"
            );
            let size = SizeofResource(module, resource) as usize;
            let loaded = LoadResource(module, resource);
            let data = LockResource(loaded);
            assert!(size > 0 && !data.is_null());
            let xml =
                std::str::from_utf8(std::slice::from_raw_parts(data.cast::<u8>(), size)).unwrap();
            assert!(xml.contains("Microsoft.Windows.Common-Controls"));
            assert!(xml.contains("6.0.0.0"));
            assert!(xml.contains("6595b64144ccf1df"));
        }
    }
}

pub fn run_app() {
    let started = std::time::Instant::now();
    #[cfg(feature = "e2e")]
    testing::initialize().expect("an isolated E2E scenario is required");
    let builder = tauri::Builder::default();
    #[allow(unused_mut)]
    let mut context = tauri::generate_context!();
    #[cfg(ooosplat_native_qa)]
    native_qa::verify_app(&context.config().identifier);
    #[cfg(feature = "e2e")]
    testing::configure_context(&mut context).expect("isolated WebView2 configuration");
    #[cfg(windows)]
    appearance::windows::defer_main_window(&mut context);
    builder
        // Keep this first so a second process exits before other plugins initialize.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            use tauri::Manager;

            if let Some(window) = app.get_webview_window("main") {
                #[cfg(windows)]
                if !window.is_visible().unwrap_or(false) {
                    return;
                }
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .manage(commands::PipelineController::default())
        .manage(commands::PreviewController::default())
        .manage(mcp::exports::ExportController::default())
        .manage(telemetry::TelemetryService::new())
        .manage(updates::UpdateService::default())
        .manage(imports::ImportController::default())
        .manage(mask_models::Transfers::default())
        .manage(pipeline::mask_preview::Previews::default())
        .on_window_event(|window, event| {
            use tauri::Manager;
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" && !desktop::can_close(window.app_handle()) {
                    api.prevent_close();
                }
            }
        })
        .on_page_load(|webview, payload| {
            use tauri::Manager;
            if webview.label() == "main"
                && matches!(payload.event(), tauri::webview::PageLoadEvent::Started)
            {
                // A reloaded webview cannot cancel the previous page's IPC.
                pipeline::geometry_supervision::capability::cancel_preview();
                if let Some(controller) = webview.try_state::<mcp::exports::ExportController>() {
                    controller.page_loading(webview.app_handle().clone());
                }
            }
        })
        .setup(move |app| {
            use tauri::Manager;
            auxiliary_log::initialize();
            auxiliary_log::record("startup_window", "setup", started.elapsed());
            appearance::initialize(app)?;
            let tasks = app.state::<commands::PipelineController>().inner().clone();
            tasks.attach(app.handle().clone());
            tasks.spawn_notification_pump();
            tasks.spawn_checkpoint_writer();
            let mcp = app.state::<mcp::McpController>().inner().clone();
            let handle = app.handle().clone();
            let server = handle.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(error) = desktop::transport::serve(server).await {
                    tracing::error!(code=%error.code,"Local command transport unavailable");
                }
            });
            tauri::async_runtime::spawn(async move {
                let registry = std::time::Instant::now();
                if let Err(e) = tasks.initialize().await {
                    auxiliary_log::record("startup_registry", "failed", registry.elapsed());
                    tracing::error!(code=%e.code,"Task registry initialization failed");
                    return;
                }
                auxiliary_log::record("startup_registry", "ready", registry.elapsed());
                let projects = std::time::Instant::now();
                if let Err(e) = tasks.import_projects().await {
                    auxiliary_log::record("startup_projects", "partial", projects.elapsed());
                    tracing::warn!(code=%e.code,"Some legacy projects could not be imported");
                } else {
                    auxiliary_log::record("startup_projects", "ready", projects.elapsed());
                }
                let receipts = std::time::Instant::now();
                if let Err(e) = tasks.operations.load(&tasks).await {
                    auxiliary_log::record("startup_receipts", "failed", receipts.elapsed());
                    tracing::error!(code=%e.code,"Could not restore operation receipts");
                    return;
                }
                auxiliary_log::record("startup_receipts", "ready", receipts.elapsed());
                tasks.control.ready();
                auxiliary_log::record("startup_recovery", "ready", started.elapsed());
                tasks.spawn_review_expiry();
                agent_integrations::refresh_managed();
                if let Ok(settings) = project::catalog::load_settings().await {
                    if settings.mcp.enabled {
                        let _ = mcp.configure(handle, settings.mcp).await;
                    }
                }
            });
            Ok(())
        })
        .manage(mcp::McpController::default())
        .invoke_handler(tauri::generate_handler![
            desktop::desktop_snapshot,
            desktop::project_step_results,
            desktop::decide_project_step,
            agent_integrations::agent_integrations,
            agent_integrations::agent_connection_guide,
            agent_integrations::manage_agent_integration,
            agent_integrations::dismiss_agent_onboarding,
            desktop::list_reconstruction_candidates,
            desktop::inspect_reconstruction_candidate,
            desktop::decide_reconstruction_candidate,
            desktop::set_desktop_control,
            desktop::cancel_desktop_operation,
            desktop::stop_and_exit_desktop,
            appearance::get_appearance,
            appearance::set_appearance,
            #[cfg(windows)]
            appearance::windows::appearance_page_ready,
            #[cfg(all(windows, feature = "e2e"))]
            appearance::windows::e2e_startup_appearance,
            #[cfg(feature = "e2e")]
            testing::e2e_snapshot,
            #[cfg(feature = "e2e")]
            testing::e2e_release,
            #[cfg(feature = "e2e")]
            testing::lifecycle::e2e_release_hit,
            #[cfg(feature = "e2e")]
            testing::lifecycle::e2e_deliver_late,
            commands::classify_material_paths,
            mask_models::desktop_mask_models,
            components::component_catalog,
            components::open_component_share,
            components::scan_component_packages,
            components::import_component_packages,
            components::manage_component,
            components::pause_component,
            desktop::cli::compose::start_engine_project,
            desktop::cli::compose::inspect_engine_materials,
            desktop::cli::retrain::start_project_retraining,
            mask_models::install_mask_model,
            mask_models::pause_mask_model,
            mask_models::remove_mask_model,
            pipeline::mask_preview::mask_preview,
            pipeline::mask_preview::mask_custom_preview,
            pipeline::mask_preview::batch::mask_batch,
            pipeline::mask_preview::mask_lens_map,
            pipeline::mask_preview::mask_filmstrip,
            pipeline::mask_preview::release_mask_view,
            pipeline::mask_preview::cancel_mask_preview,
            commands::classify_generation_paths,
            commands::inspect_material_inputs,
            commands::estimate_material_inputs,
            commands::detect_material_gps,
            commands::start_gui_inputs,
            updates::check_app_update,
            commands::check_engines,
            commands::check_geometry_model,
            commands::check_colmap_acceleration,
            commands::probe_and_plan,
            commands::analyze_input,
            commands::detect_image_gps,
            commands::classify_dropped_input,
            commands::estimate_project_runtime,
            commands::start_pipeline,
            commands::create_gui_task,
            commands::start_gui_task,
            commands::get_shared_tasks,
            commands::get_shared_task,
            commands::get_mapper_connection_hint,
            commands::read_shared_task_logs,
            commands::cancel_shared_task,
            commands::resume_gui_task,
            commands::start_gui_reshoot,
            mcp::get_mcp_settings,
            mcp::set_mcp_settings,
            mcp::exports::mcp_export_executor_ready,
            mcp::exports::mcp_export_executor_stopped,
            mcp::exports::update_mcp_model_export,
            commands::inspect_reshoot_source,
            commands::probe_reshoot_input,
            commands::start_incremental_reshoot_pipeline,
            commands::resume_pipeline,
            commands::cancel_pipeline,
            commands::get_app_runtime_status,
            commands::open_project_location,
            commands::export_ply,
            commands::get_startup_projects,
            commands::get_project_overview,
            commands::get_project_task_detail,
            imports::select_gaussian_import_source,
            imports::probe_gaussian_import,
            imports::begin_gaussian_import,
            imports::read_gaussian_import_chunk,
            imports::write_gaussian_import_chunk,
            imports::complete_gaussian_import,
            imports::cancel_gaussian_import,
            imports::relink_imported_project,
            commands::set_projects_root,
            commands::set_planner_enabled,
            commands::get_gpu_settings,
            commands::check_geometry_capability,
            commands::check_geometry_capabilities,
            commands::cancel_geometry_capability,
            commands::set_gpu_settings,
            commands::delete_project,
            commands::prepare_gaussian_preview,
            commands::read_gaussian_culling_mask,
            commands::read_gaussian_preview_chunk,
            commands::release_gaussian_preview,
            commands::save_gaussian_transform,
            commands::begin_gaussian_edit_save,
            commands::commit_gaussian_edit_save,
            commands::reset_gaussian_edits,
            commands::export_transformed_gaussian,
            commands::model_export::begin_gaussian_model_export,
            commands::model_export::prepare_gaussian_model_export,
            commands::model_export::start_gaussian_model_encoding,
            commands::model_export::read_gaussian_model_export_chunk,
            commands::model_export::write_gaussian_model_export_chunk,
            commands::model_export::complete_gaussian_model_export,
            commands::model_export::cancel_gaussian_model_export,
            commands::begin_gaussian_video_export,
            commands::commit_gaussian_video_export,
            commands::cancel_gaussian_video_export,
            commands::html_export::begin_gaussian_html_export,
            commands::html_export::commit_gaussian_html_export,
            commands::html_export::cancel_gaussian_html_export,
            commands::initialize_telemetry,
            commands::set_telemetry_consent,
            diagnostics::prepare_error_report,
            diagnostics::send_error_report,
        ])
        .build(context)
        .expect("failed to build OOOSplat")
        .run(|app, event| {
            if let tauri::RunEvent::ExitRequested { ref api, .. } = event {
                if !desktop::can_close(app) {
                    api.prevent_exit();
                }
            }
            if matches!(event, tauri::RunEvent::Exit) {
                desktop::transport::shutdown();
                // Exit is final (a window close request can be vetoed). Give
                // owned probe jobs time to reap, including the Unix TERM grace.
                tauri::async_runtime::block_on(async {
                    if tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        pipeline::geometry_supervision::capability::shutdown_checks(),
                    )
                    .await
                    .is_err()
                    {
                        tracing::warn!("Auxiliary check cleanup did not finish before exit");
                    }
                });
            }
        });
}
