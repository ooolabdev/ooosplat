use std::path::Path;

use serde::{Deserialize, Serialize};
use tauri::{App, Manager, State, WebviewWindow};
use tokio::sync::Mutex;

use crate::{
    error::Result,
    project::{catalog::app_data_root, manager::atomic_write_json},
};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ThemeMode {
    #[default]
    Light,
    Dark,
    System,
}

#[derive(Deserialize, Serialize)]
struct AppearanceFile {
    mode: ThemeMode,
}

fn load_mode(path: &Path) -> ThemeMode {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<AppearanceFile>(&bytes).ok())
        .map_or_else(ThemeMode::default, |file| file.mode)
}

async fn save_mode(path: &Path, mode: ThemeMode) -> Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    atomic_write_json(path, &AppearanceFile { mode }).await
}

pub(crate) struct Appearance {
    mode: Mutex<ThemeMode>,
    #[cfg(windows)]
    shown: std::sync::atomic::AtomicBool,
    #[cfg(all(windows, feature = "e2e"))]
    startup: std::sync::Mutex<Option<windows::StartupEvidence>>,
}

#[derive(Serialize)]
pub(crate) struct AppearanceView {
    mode: ThemeMode,
    #[cfg(windows)]
    effective: windows::Scheme,
}

pub(crate) fn initialize(app: &App) -> tauri::Result<()> {
    let mode = app_data_root()
        .map(|root| load_mode(&root.join("appearance.json")))
        .unwrap_or_default();
    app.manage(Appearance {
        mode: Mutex::new(mode),
        #[cfg(windows)]
        shown: Default::default(),
        #[cfg(all(windows, feature = "e2e"))]
        startup: Default::default(),
    });
    #[cfg(windows)]
    windows::create_main_window(app, mode)?;
    Ok(())
}

fn main_window_only(window: &WebviewWindow) -> std::result::Result<(), String> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err("Appearance is controlled by the main window".into())
    }
}

#[tauri::command]
pub(crate) async fn get_appearance(
    window: WebviewWindow,
    appearance: State<'_, Appearance>,
) -> std::result::Result<AppearanceView, String> {
    main_window_only(&window)?;
    let mode = appearance.mode.lock().await;
    Ok(AppearanceView {
        mode: *mode,
        #[cfg(windows)]
        effective: windows::effective_scheme(&window, *mode),
    })
}

#[tauri::command]
pub(crate) async fn set_appearance(
    window: WebviewWindow,
    appearance: State<'_, Appearance>,
    mode: ThemeMode,
) -> std::result::Result<AppearanceView, String> {
    main_window_only(&window)?;
    let mut current = appearance.mode.lock().await;
    if *current != mode {
        let path = app_data_root()
            .map_err(|error| error.to_string())?
            .join("appearance.json");
        save_mode(&path, mode)
            .await
            .map_err(|error| error.to_string())?;
        *current = mode;
    }
    #[cfg(windows)]
    let effective = windows::apply_native_theme(&window, mode);
    Ok(AppearanceView {
        mode,
        #[cfg(windows)]
        effective,
    })
}

#[cfg(windows)]
pub(crate) mod windows {
    use std::{sync::atomic::Ordering, time::Duration};

    use tauri::{window::Color, Emitter, Theme, WebviewWindowBuilder, WindowEvent};

    use super::*;

    #[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "lowercase")]
    pub(crate) enum Scheme {
        Light,
        Dark,
    }

    impl Scheme {
        fn background(self) -> Color {
            match self {
                Self::Light => Color(238, 241, 245, 255),
                Self::Dark => Color(16, 18, 22, 255),
            }
        }
    }

    impl ThemeMode {
        fn native_theme(self) -> Option<Theme> {
            match self {
                Self::Light => Some(Theme::Light),
                Self::Dark => Some(Theme::Dark),
                Self::System => None,
            }
        }
    }

    pub(super) fn effective_scheme(window: &WebviewWindow, mode: ThemeMode) -> Scheme {
        if mode.native_theme().or_else(|| window.theme().ok()) == Some(Theme::Dark) {
            Scheme::Dark
        } else {
            Scheme::Light
        }
    }

    pub(super) fn apply_native_theme(window: &WebviewWindow, mode: ThemeMode) -> Scheme {
        if let Err(error) = window.set_theme(mode.native_theme()) {
            tracing::warn!(%error, "Could not update the window theme");
        }
        let scheme = effective_scheme(window, mode);
        if let Err(error) = window.set_background_color(Some(scheme.background())) {
            tracing::warn!(%error, "Could not update the window background");
        }
        scheme
    }

    pub(crate) fn defer_main_window(context: &mut tauri::Context<tauri::Wry>) {
        let config = context
            .config_mut()
            .app
            .windows
            .iter_mut()
            .find(|window| window.label == "main")
            .expect("main window configuration");
        config.create = false;
    }

    pub(super) fn create_main_window(app: &App, mode: ThemeMode) -> tauri::Result<()> {
        let config = app
            .config()
            .app
            .windows
            .iter()
            .find(|window| window.label == "main")
            .expect("main window configuration");
        let initial = if mode == ThemeMode::Dark {
            Scheme::Dark
        } else {
            Scheme::Light
        };
        let window = WebviewWindowBuilder::from_config(app, config)?
            .visible(false)
            .theme(mode.native_theme())
            .background_color(initial.background())
            .build()?;
        window.set_background_color(Some(effective_scheme(&window, mode).background()))?;

        let themed_window = window.clone();
        window.on_window_event(move |event| {
            if let WindowEvent::ThemeChanged(_) = event {
                let window = themed_window.clone();
                tauri::async_runtime::spawn(async move {
                    let appearance = window.state::<Appearance>();
                    let mode = appearance.mode.lock().await;
                    if *mode == ThemeMode::System {
                        let scheme = effective_scheme(&window, *mode);
                        if let Err(error) = window.set_background_color(Some(scheme.background())) {
                            tracing::warn!(%error, "Could not update the system theme background");
                        }
                        let _ = window.emit_to("main", "appearance-system-changed", scheme);
                    }
                });
            }
        });

        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(10)).await;
            let appearance = window.state::<Appearance>();
            let mode = appearance.mode.lock().await;
            if !appearance.shown.load(Ordering::Acquire) {
                tracing::warn!("Main window timed out waiting for the themed page");
                let scheme = effective_scheme(&window, *mode);
                if let Err(error) = reveal(&window, &appearance, scheme, None) {
                    tracing::error!(%error, "Could not show the main window");
                }
            }
        });
        Ok(())
    }

    fn reveal(
        window: &WebviewWindow,
        appearance: &Appearance,
        scheme: Scheme,
        _page_scheme: Option<Scheme>,
    ) -> tauri::Result<()> {
        let background = scheme.background();
        window.set_background_color(Some(background))?;
        #[cfg(feature = "e2e")]
        {
            let evidence = StartupEvidence {
                page_scheme: _page_scheme,
                window_theme: window.theme()?,
                visible_before_show: window.is_visible()?,
                background: [background.0, background.1, background.2, background.3],
            };
            *appearance.startup.lock().unwrap() = Some(evidence);
        }
        window.show()?;
        appearance.shown.store(true, Ordering::Release);
        let _ = window.set_focus();
        Ok(())
    }

    #[tauri::command]
    pub(crate) async fn appearance_page_ready(
        window: WebviewWindow,
        appearance: State<'_, Appearance>,
        page_scheme: Scheme,
    ) -> std::result::Result<Option<Scheme>, String> {
        main_window_only(&window)?;
        let mode = appearance.mode.lock().await;
        let scheme = effective_scheme(&window, *mode);
        if scheme != page_scheme {
            return Ok(Some(scheme));
        }
        if !appearance.shown.load(Ordering::Acquire) {
            reveal(&window, &appearance, scheme, Some(page_scheme)).map_err(|e| e.to_string())?;
        }
        Ok(None)
    }

    #[cfg(feature = "e2e")]
    #[derive(Clone, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub(crate) struct StartupEvidence {
        page_scheme: Option<Scheme>,
        window_theme: Theme,
        visible_before_show: bool,
        background: [u8; 4],
    }

    #[cfg(feature = "e2e")]
    #[tauri::command]
    pub(crate) fn e2e_startup_appearance(window: WebviewWindow) -> Option<StartupEvidence> {
        window.state::<Appearance>().startup.lock().unwrap().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_invalid_local_appearance_is_light() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("appearance.json");
        assert_eq!(load_mode(&path), ThemeMode::Light);
        for bytes in ["{}", "{\"mode\":\"unknown\"}", "{"] {
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(load_mode(&path), ThemeMode::Light);
        }
    }

    #[tokio::test]
    async fn appearance_can_be_saved_and_read_before_creating_a_window() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("local/appearance.json");
        for mode in [ThemeMode::Dark, ThemeMode::System, ThemeMode::Light] {
            save_mode(&path, mode).await.unwrap();
            assert_eq!(load_mode(&path), mode);
        }
    }
}
