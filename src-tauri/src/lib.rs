#![forbid(unsafe_code)]

mod bootstrap;
mod commands;
pub mod file_grants;
pub mod jobs;
pub mod model_operations;
mod pipeline_dispatch;
mod pipeline_handlers;
mod pipeline_registry;

pub use bootstrap::{
    BootstrapError, BootstrapStatus, BuildManifest, DesktopRuntime, PackageLayout,
};

use tauri::Manager;

/// Run the desktop shell. The setup hook installs the packaged engine owner;
/// both exit hooks stop it with a bounded deadline.
pub fn run() {
    let app = tauri::Builder::default()
        .setup(|app| {
            bootstrap::install(&app.handle());
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Transly failed to build");

    app.run(|handle, event| {
        if matches!(
            event,
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
        ) {
            if let Some(runtime) = handle.try_state::<DesktopRuntime>() {
                runtime.shutdown();
            }
        }
    });
}
