#![forbid(unsafe_code)]

mod asset_scheme;
mod bootstrap;
mod commands;
pub mod desktop_windows;
pub mod file_grants;
pub mod jobs;
pub mod model_operations;
pub mod package_check;
mod pipeline_dispatch;
mod pipeline_handlers;
mod pipeline_registry;
pub mod quick_result;
pub mod ui_dispatch;
mod ui_registry;
pub mod ui_subscription;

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

use tauri::{Manager, Runtime};

use crate::ui_dispatch::UiHost;

/// Run the desktop shell. The setup hook installs the packaged engine owner;
/// both exit hooks stop it with a bounded deadline.
pub fn run() {
    let app = tauri::Builder::default()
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
            quick_result::quick_result_trigger,
            quick_result::quick_result_close_window
        ])
        .setup(|app| {
            bootstrap::install(&app.handle());
            install_job_host(&app.handle());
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

/// Mount the one Job host over the engine the bootstrap already owns.
///
/// A smoke build may pass a canonical provider profile and its in-memory token
/// through `TRANSLY_SMOKE_PROVIDER_PROFILE` / `TRANSLY_SMOKE_PROVIDER_TOKEN`.
/// Production builds never read those variables, so the default remains the
/// product's local provider with no implicit cloud fallback.
fn install_job_host<R: Runtime>(app: &tauri::AppHandle<R>) {
    let Some(supervisor) = app
        .try_state::<DesktopRuntime>()
        .and_then(|runtime| runtime.take_supervisor())
    else {
        eprintln!("transly-app info job_host_skip no_engine");
        app.manage(UiHost::new(None));
        return;
    };
    let resources = match app.path().resource_dir() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("transly-app error job_host resource_dir={error}");
            let _ = supervisor.shutdown(std::time::Duration::from_secs(3));
            app.manage(UiHost::new(None));
            return;
        }
    };
    let layout = match PackageLayout::resolve(&resources) {
        Ok(layout) => layout,
        Err(error) => {
            eprintln!("transly-app error job_host layout={error}");
            let _ = supervisor.shutdown(std::time::Duration::from_secs(3));
            app.manage(UiHost::new(None));
            return;
        }
    };
    let data_root = match app.path().app_data_dir() {
        Ok(path) => path.join("transly"),
        Err(error) => {
            eprintln!("transly-app error job_host data_root={error}");
            let _ = supervisor.shutdown(std::time::Duration::from_secs(3));
            app.manage(UiHost::new(None));
            return;
        }
    };
    let mut config = crate::jobs::JobHostConfig::new(data_root, layout.engine_launch())
        .with_supervisor(std::sync::Arc::new(supervisor))
        // The real host-OS capture platform (macOS CoreGraphics/AX/NSPasteboard/
        // Carbon). On an OS without one it is the Unsupported platform, which
        // classifies every capability instead of fabricating a frame.
        .with_capture(transly_capture::product_platform());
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
    }
    match crate::jobs::JobHost::open(config) {
        Ok(host) => {
            eprintln!("transly-app info job_host_ready");
            app.manage(UiHost::new(Some(host)));
        }
        Err(error) => {
            eprintln!("transly-app error job_host_open={}", error.message_key);
            app.manage(UiHost::new(None));
        }
    }
}
