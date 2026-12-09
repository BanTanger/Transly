// `models-root` driver scenario.
//
// Resolves the install-location model root through the same pure functions the
// desktop shell uses, without spawning the app. The install location wins when
// it can be written; the data root is the read-only fallback.

use std::path::PathBuf;

use transly_app::app_paths::{self, Platform};

use crate::scenario_registry::ScenarioDescriptor;

pub fn descriptors() -> Vec<ScenarioDescriptor> {
    vec![ScenarioDescriptor {
        id: "models-root",
        description: "models root: the install location wins, the data root is the read-only fallback",
        run,
    }]
}

fn run(arguments: &[String]) -> Result<(), String> {
    let mut executable: Option<PathBuf> = None;
    let mut platform = app_paths::current_platform();
    // The scenario owns the default data root so a created fallback directory
    // outlives the resolution.
    let fallback_dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let mut data_root = fallback_dir.path().to_path_buf();

    let mut args = arguments.iter();
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--exe" => {
                executable = Some(PathBuf::from(
                    args.next().ok_or("missing --exe path")?,
                ))
            }
            "--platform" => {
                platform = match args.next().ok_or("missing --platform value")?.as_str() {
                    "macos" => Platform::MacOs,
                    "windows" => Platform::Windows,
                    "other" => Platform::Other,
                    value => return Err(format!("unknown --platform {value}")),
                }
            }
            "--data-root" => {
                data_root = PathBuf::from(args.next().ok_or("missing --data-root dir")?)
            }
            unknown => return Err(format!("unknown or invalid models-root argument {unknown}")),
        }
    }
    let executable = executable.ok_or("--exe <path> is required")?;

    let resolution = app_paths::resolve_models_root(platform, &executable, &data_root);
    let location = match resolution.location {
        app_paths::Location::Install => "install",
        app_paths::Location::DataRootFallback => "data-root-fallback",
    };
    println!(
        "models-root location={location} root={}",
        resolution.root.display()
    );
    Ok(())
}
