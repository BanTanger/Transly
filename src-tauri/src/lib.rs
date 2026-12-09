#![deny(unsafe_code)]

pub mod app_paths;
mod asset_scheme;
mod bootstrap;
mod commands;
pub mod config_env;
pub mod desktop_windows;
mod dialogs;
mod drop_stage;
#[cfg(target_os = "windows")]
mod drop_target_win;
pub mod file_grants;
pub mod jobs;
mod logging;
pub mod local_runtime;
pub mod model_operations;
pub mod package_check;
mod pipeline_dispatch;
mod pipeline_handlers;
mod pipeline_registry;
pub mod quick_result;
pub mod speech;
pub mod speech_window;
pub mod ui_dispatch;
mod ui_registry;
pub mod ui_subscription;
pub mod tray;
#[cfg(target_os = "macos")]
mod pasteboard;
#[cfg(target_os = "macos")]
mod trackpad;
mod update;

pub use bootstrap::{
    BootstrapError, BootstrapStatus, BuildManifest, DesktopRuntime, PackageLayout,
};
/// The delivered Stage dispatcher, exported so developer scenarios can send a
/// unit through the same route table the Job uses. Product code reaches it
/// through `JobHost`; nothing else outside this crate constructs one.
pub use pipeline_dispatch::PipelineDispatcher;
pub use pipeline_handlers::image::{
    produce_page_manifest, PageManifest, PageManifestError,
};
pub use pipeline_handlers::web::{
    produce_web_manifest, read_fetch_images_outcome, FetchImagesOutcome, WebManifest,
    WebManifestError,
};
pub use pipeline_handlers::pdf::{
    produce_pdf_manifest, PdfManifest, PdfManifestError,
};

use tauri::{Emitter, Manager, Runtime, WebviewUrl, WebviewWindowBuilder};
#[cfg(target_os = "macos")]
use tauri::TitleBarStyle;

use crate::ui_dispatch::UiHost;

/// The one data root the design fixes (`20-desktop-integration.md` §6):
/// `appLocalDataDir(com.transly.app)/transly`. Never `app_data_dir()`: on
/// Windows that is `%APPDATA%` (Roaming), which would put the database and
/// assets on a synced profile while the logs stay under `%LOCALAPPDATA%`.
/// Installed models live at the install location, not under this root.
pub(crate) fn data_root<R: Runtime>(app: &tauri::AppHandle<R>) -> Result<std::path::PathBuf, String> {
    app.path()
        .app_local_data_dir()
        .map(|root| root.join("transly"))
        .map_err(|error| error.to_string())
}

/// Resolve the models root the engine and `JobHost` share: the install location
/// when it can be written, the data root as the read-only fallback.
pub(crate) fn models_root<R: Runtime>(app: &tauri::AppHandle<R>) -> Result<std::path::PathBuf, String> {
    let data_root = data_root(app)?;
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let resolution = app_paths::resolve_models_root(
        app_paths::current_platform(),
        &executable,
        &data_root,
    );
    let root = match resolution.location {
        app_paths::Location::Install => {
            let legacy = data_root.join("models");
            match app_paths::adopt_legacy_root(&resolution.root, &legacy) {
                app_paths::Adoption::Adopted => {
                    eprintln!("transly-app info models_root_adopted");
                    logging::log_event(logging::LogEvent::new("info", "models", "root_adopted"));
                    resolution.root
                }
                app_paths::Adoption::Refused(error) => {
                    eprintln!("transly-app warn models_root_adopt_refused {error}");
                    logging::log_event(logging::LogEvent::new(
                        "warn",
                        "models",
                        "root_adopt_refused",
                    ));
                    legacy
                }
                app_paths::Adoption::NotNeeded => resolution.root,
            }
        }
        app_paths::Location::DataRootFallback => {
            eprintln!("transly-app warn models_root_fallback");
            logging::log_event(logging::LogEvent::new("warn", "models", "root_fallback"));
            resolution.root
        }
    };
    Ok(root)
}

/// Install the §6 diagnostics sinks for this process.
///
/// The desktop setup hook owns the call in product runs. A headless harness
/// that drives `JobHost` directly repeats it so the `dependency_missing` line a
/// failed Job writes lands in the same rotated log instead of being dropped.
pub fn install_diagnostics(data_root: &std::path::Path, build_id: &str) {
    logging::install(Some(data_root), build_id);
}

/// Run the desktop shell. The setup hook installs the packaged engine owner;
/// both exit hooks stop it with a bounded deadline.
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .register_uri_scheme_protocol("transly", |app, request| {
            asset_scheme::handle(app, request)
        })
        .invoke_handler(tauri::generate_handler![
            ui_dispatch::ui_invoke,
            ui_dispatch::ui_commands,
            ui_dispatch::ui_mounts,
            ui_dispatch::ui_status,
            ui_dispatch::desktop_subscribe,
            ui_dispatch::desktop_ack,
            desktop_windows::open_preferences,
            desktop_windows::desktop_sync,
            desktop_windows::desktop_show_launcher,
            desktop_windows::desktop_open_privacy,
            desktop_windows::desktop_show_ball_menu,
            desktop_windows::desktop_save_ball_position,
            tray::tray_status,
            quick_result::quick_result_trigger,
            quick_result::quick_result_close_window,
            speech_window::speech_bar_open,
            speech_window::speech_bar_close,
            speech_window::speech_bar_open_region,
            speech_window::speech_bar_close_region,
            speech_window::speech_bar_resize,
            speech_window::speech_bar_resize_drag,
            speech_window::speech_bar_take_mount,
            speech_window::speech_bar_save_position,
            speech_window::speech_bar_pick_srt,
            dialogs::desktop_pick_source,
            dialogs::desktop_save_export,
            commands::diagnostics::log_ui_event,
            commands::diagnostics::get_diagnostics_log,
            commands::diagnostics::desktop_reveal_logs,
            update::update_token_status,
            update::update_set_token,
            update::update_clear_token,
            update::update_check,
            update::update_install,
            update::update_open_release
        ])
        .setup(|app| {
            // §6 diagnostics must be live before bootstrap and any other
            // logging, so a packaged run always writes rotated logs and a
            // stack-only crash record on panic. `tauri dev` and unpackaged
            // runs fall back to stderr-only when the data root is unavailable.
            let data_root = app.path().app_local_data_dir().ok();
            let build_id = app
                .path()
                .resource_dir()
                .ok()
                .and_then(|resources| std::fs::read_to_string(resources.join("build-manifest.json")).ok())
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                .and_then(|value| value.get("build_id").and_then(|id| id.as_str()).map(str::to_owned))
                .unwrap_or_else(|| "dev".to_owned());
            logging::install(data_root.as_deref(), &build_id);
            #[cfg(target_os = "macos")]
            trackpad::install(&app.handle());
            bootstrap::install(&app.handle());
            // The operator's credential file stands in for an OS store this
            // run cannot use (a re-signed dev build, or a target with no
            // backend). Its key becomes this run's in-memory credential; the
            // process environment still wins over the file.
            let env_cwd = std::env::current_dir().ok();
            let env_data_root = crate::data_root(&app.handle()).ok();
            let env_key = config_env::install(&config_env::candidates(
                env_data_root.as_deref(),
                env_cwd.as_deref(),
            ));
            install_job_host(&app.handle(), env_key);
            // The launcher is built here rather than in tauri.conf.json so a
            // native file drop cannot navigate the WebView to file://. The
            // Tauri drag-drop event still hands the image path to the page.
            let mut launcher = WebviewWindowBuilder::new(
                app,
                desktop_windows::LAUNCHER_LABEL,
                WebviewUrl::App("index.html".into()),
            )
            .title("Transly")
            .inner_size(1180.0, 708.0)
            .min_inner_size(900.0, 560.0)
            .center()
            .resizable(true)
            .on_navigation(|url| url.scheme() != "file");
            // Wry's Windows target accepts only `CF_HDROP` paths, so a browser
            // picture promise never reaches the page. `drop_target_win`
            // registers its own target that reads the promise too.
            #[cfg(target_os = "windows")]
            {
                launcher = launcher.disable_drag_drop_handler();
            }
            #[cfg(target_os = "macos")]
            {
                launcher = launcher
                    .title_bar_style(TitleBarStyle::Overlay)
                    .hidden_title(true);
            }
            let launcher = launcher.build()?;
            #[cfg(target_os = "windows")]
            if let Err(error) = drop_target_win::install(&launcher) {
                eprintln!("transly-app warn drop_target_failed {error}");
            }
            #[cfg(not(target_os = "windows"))]
            let _ = &launcher;
            install_resident_entry(&app.handle());
            // Smoke hook: open the preferences window on launch so the host
            // suite can capture it without a launcher entry (T21).
            if std::env::var_os("TRANSLY_SMOKE_OPEN_PREFERENCES").is_some() {
                let _ = desktop_windows::open(&app.handle());
            }
            // Smoke hook for the quick-result suite (T32): a literal text runs
            // the real trigger and opens the overlay. It is not a product entry
            // and is inert unless the variable is set.
            if let Ok(text) = std::env::var("TRANSLY_SMOKE_QUICK_RESULT_TEXT") {
                let _ = quick_result::trigger(
                    &app.handle(),
                    "text",
                    Some(serde_json::json!({ "text": text, "source_lang": "ja" })),
                );
            } else if std::env::var_os("TRANSLY_SMOKE_OPEN_QUICK_RESULT").is_some() {
                let _ = quick_result::open(&app.handle());
            }
            // Smoke hook for the subtitle bar (#78): the bar has no launcher
            // entry outside an icon click, so the capture suite opens it here.
            // The optional document id mounts a result document on first paint;
            // both variables are inert unless set.
            if std::env::var_os("TRANSLY_SMOKE_OPEN_SPEECH_BAR").is_some() {
                let document = std::env::var("TRANSLY_SMOKE_SPEECH_BAR_DOCUMENT")
                    .ok()
                    .and_then(|raw| transly_core::Id::try_from(raw).ok());
                let _ = speech_window::open(&app.handle(), document);
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Transly failed to build");

    app.run(|handle, event| {
        if matches!(
            event,
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
        ) {
            if let Some(ui) = handle.try_state::<UiHost>() {
                ui.shutdown();
            }
            if let Some(runtime) = handle.try_state::<DesktopRuntime>() {
                runtime.shutdown();
            }
        }
    });
}

/// Install the resident entry: tray, saved global shortcuts, the floating ball
/// and the close behavior.
///
/// A tray that fails to build is recorded as unavailable, and the launcher
/// close handler then exits instead of hiding, so the app can never keep
/// running with no visible way to quit it.
fn install_resident_entry<R: Runtime>(app: &tauri::AppHandle<R>) {
    let tray = tray::install(app);
    let tray_available = tray.is_available();
    app.manage(tray);

    if let Some(ui) = app.try_state::<UiHost>() {
        ui.apply_startup_shortcuts();
        if let Some(settings) = ui.settings_snapshot() {
            let ball = &settings.desktop.floating_ball;
            if let Err(error) =
                desktop_windows::sync_floating_ball(app, ball.enabled, (ball.x, ball.y))
            {
                eprintln!("transly-app warn startup_floating_ball {error}");
            }
        }
    }

    if let Some(window) = app.get_webview_window(desktop_windows::LAUNCHER_LABEL) {
        let handle = app.clone();
        window.on_window_event(move |event| {
            let tauri::WindowEvent::CloseRequested { api, .. } = event else {
                return;
            };
            match desktop_windows::close_behavior(tray_available) {
                desktop_windows::CloseBehavior::Hide => {
                    api.prevent_close();
                    let _ = desktop_windows::hide_launcher(&handle);
                    if desktop_windows::take_close_hint() {
                        let _ = handle.emit(
                            "transly://desktop",
                            serde_json::json!({ "action": "hidden_to_tray" }),
                        );
                    }
                }
                desktop_windows::CloseBehavior::Exit => handle.exit(0),
            }
        });
    }
}

/// Mount the one Job host over the engine the bootstrap already owns.
///
/// A smoke build may pass a canonical provider profile and its in-memory token
/// through `TRANSLY_SMOKE_PROVIDER_PROFILE` / `TRANSLY_SMOKE_PROVIDER_TOKEN`.
/// Production builds never read those variables, so the default remains the
/// product's local provider with no implicit cloud fallback. An operator env
/// file may supply `TRANSLY_PROVIDER_API_KEY` instead; that key becomes the
/// in-memory credential for this run and is superseded by the smoke token.
fn install_job_host<R: Runtime>(app: &tauri::AppHandle<R>, env_key: Option<String>) {
    // stderr is invisible in a packaged GUI process. Every early return below
    // leaves `UiHost(None)` (settings and models report unavailable), so record
    // the classified reason in the structured log a user can send back.
    fn skipped(reason: &'static str) {
        crate::logging::log_event(crate::logging::LogEvent::new("warn", "job_host", reason));
    }
    let Some(supervisor) = app
        .try_state::<DesktopRuntime>()
        .and_then(|runtime| runtime.take_supervisor())
    else {
        eprintln!("transly-app info job_host_skip no_engine");
        skipped("skipped_no_engine");
        app.manage(UiHost::new(None));
        return;
    };
    let resources = match app.path().resource_dir() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("transly-app error job_host resource_dir={error}");
            skipped("skipped_resources");
            let _ = supervisor.shutdown(std::time::Duration::from_secs(3));
            app.manage(UiHost::new(None));
            return;
        }
    };
    let layout = match PackageLayout::resolve(&resources) {
        Ok(layout) => layout,
        Err(error) => {
            eprintln!("transly-app error job_host layout={error}");
            skipped("skipped_layout");
            let _ = supervisor.shutdown(std::time::Duration::from_secs(3));
            app.manage(UiHost::new(None));
            return;
        }
    };
    let data_root = match crate::data_root(app) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("transly-app error job_host data_root={error}");
            skipped("skipped_data_root");
            let _ = supervisor.shutdown(std::time::Duration::from_secs(3));
            app.manage(UiHost::new(None));
            return;
        }
    };
    let models_root = crate::models_root(app).unwrap_or_else(|error| {
        eprintln!("transly-app warn models_root fallback={error}");
        data_root.join("models")
    });
    let mut config = crate::jobs::JobHostConfig::new(data_root.clone(), layout.engine_launch())
        // The operator's config file answers where this build has no OS
        // credential backend (every target outside macOS) and for a re-signed
        // dev build whose Keychain item no longer resolves.
        .with_secret_store(std::sync::Arc::new(config_env::ConfigSecretStore::new(
            transly_runtime::secrets::default_store(),
            config_env::config_file(Some(&data_root), std::env::current_dir().ok().as_deref()),
        )))
        .with_supervisor(std::sync::Arc::new(supervisor))
        // The packaged resources hold the staged `llama-server` the model
        // download's hardware probe measures devices with.
        .with_resources(resources.clone())
        // The real host-OS capture platform (macOS CoreGraphics/AX/NSPasteboard/
        // Carbon). On an OS without one it is the Unsupported platform, which
        // classifies every capability instead of fabricating a frame.
        .with_capture(transly_capture::product_platform())
        .with_models_root(models_root.clone())
        // The packaged llama-server and the verified weights under the resolved
        // models root. Without this a local profile fails as MODEL_UNAVAILABLE
        // before any process starts.
        .with_local_runtime(crate::local_runtime::factory(
            models_root,
            data_root.clone(),
            resources.clone(),
        ));
    // The engine's OCR workspace: the delivered registration writes
    // `ocr-<job_id>.json` there and the quick-result flow reads it back.
    if let Ok(workspace) = app.path().app_local_data_dir() {
        config = config.with_workspace(workspace);
    }
    if let (Ok(profile_path), Ok(token)) = (
        std::env::var("TRANSLY_SMOKE_PROVIDER_PROFILE"),
        std::env::var("TRANSLY_SMOKE_PROVIDER_TOKEN"),
    ) {
        match std::fs::read_to_string(&profile_path)
            .ok()
            .and_then(|text| serde_json::from_str::<transly_core::ProviderProfile>(&text).ok())
        {
            Some(profile) => {
                config = config
                    .with_provider_profile(profile)
                    .with_provider_credential(transly_runtime::llm::ProviderCredential::new(token))
                    .with_cloud_enabled(true);
            }
            None => eprintln!("transly-app error job_host smoke_profile_invalid"),
        }
    } else if let Some(key) = env_key {
        // Validation seam: the env-file key stands in for the OS credential
        // lookup for every cloud call this run, so a re-signed build needs no
        // retyping. It stays in memory and is never logged or persisted.
        config = config.with_provider_credential(
            transly_runtime::llm::ProviderCredential::new(key),
        );
    }
    match crate::jobs::JobHost::open(config) {
        Ok(host) => {
            eprintln!("transly-app info job_host_ready");
            logging::log_event(crate::logging::LogEvent::new("info", "job_host", "ready"));
            app.manage(UiHost::new(Some(host)));
        }
        Err(error) => {
            eprintln!("transly-app error job_host_open={}", error.message_key);
            logging::log_event(crate::logging::LogEvent::new(
                "error",
                "job_host",
                "open_failed",
            ));
            app.manage(UiHost::new(None));
        }
    }
}

