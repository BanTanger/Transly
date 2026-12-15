//! Install-location model root resolution (`docs/design/16-model-manager.md` §1,
//! `docs/design/20-desktop-integration.md` §6).
//!
//! Downloaded model weights live beside the installed app, never under the
//! per-user data root. A macOS bundle keeps its sibling `Transly-models`
//! directory next to the `.app`, so a bundle replacement never touches the
//! weights and the code signature stays intact; the NSIS per-user install on
//! Windows keeps `models` next to the executable. Unpackaged runs and
//! unwritable install locations fall back to `<data_root>/models`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The first ancestor that is an app bundle. `None` for a development build,
/// which has no bundle to replace.
pub fn bundle_path(executable: &Path) -> Option<PathBuf> {
    executable
        .ancestors()
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))
        .map(Path::to_path_buf)
}

/// The three platforms that resolve a models root differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Windows,
    Other,
}

/// The host platform this build runs on.
pub fn current_platform() -> Platform {
    if cfg!(target_os = "macos") {
        Platform::MacOs
    } else if cfg!(target_os = "windows") {
        Platform::Windows
    } else {
        Platform::Other
    }
}

/// The directory the models root lives under for this platform, or `None` for
/// an unpackaged run that has no install directory to anchor.
pub fn install_directory(platform: Platform, executable: &Path) -> Option<PathBuf> {
    match platform {
        Platform::MacOs => bundle_path(executable)?.parent().map(Path::to_path_buf),
        Platform::Windows => executable.parent().map(Path::to_path_buf),
        Platform::Other => None,
    }
}

/// The sibling directory name the platform expects.
pub fn models_directory_name(platform: Platform) -> &'static str {
    match platform {
        Platform::MacOs => "Transly-models",
        Platform::Windows | Platform::Other => "models",
    }
}

/// Where a resolved models root came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Location {
    Install,
    DataRootFallback,
}

/// A resolved models root and the location that produced it.
pub struct Resolution {
    pub root: PathBuf,
    pub location: Location,
}

/// Resolve the models root: the install location when it can be written, the
/// data root otherwise.
pub fn resolve_models_root(platform: Platform, executable: &Path, data_root: &Path) -> Resolution {
    let preferred = install_directory(platform, executable)
        .map(|directory| directory.join(models_directory_name(platform)));
    if let Some(root) = preferred {
        if fs::create_dir_all(&root).is_ok() {
            let probe = root.join(format!(".transly-models-probe-{}", uuid::Uuid::now_v7()));
            if fs::File::create_new(&probe).is_ok() {
                let _ = fs::remove_file(&probe);
                return Resolution {
                    root,
                    location: Location::Install,
                };
            }
        }
    }
    Resolution {
        root: data_root.join("models"),
        location: Location::DataRootFallback,
    }
}

/// The outcome of moving a legacy data-root model tree into the new root.
#[derive(Debug)]
pub enum Adoption {
    NotNeeded,
    Adopted,
    Refused(io::Error),
}

/// Move the legacy `<data_root>/models` tree into `root` once, when the new
/// root holds no model yet and the legacy tree does.
pub fn adopt_legacy_root(root: &Path, legacy: &Path) -> Adoption {
    if root == legacy || root.starts_with(legacy) || legacy.starts_with(root) {
        return Adoption::NotNeeded;
    }
    if has_installed_models(root) {
        return Adoption::NotNeeded;
    }
    if !has_installed_models(legacy) {
        return Adoption::NotNeeded;
    }
    // Drop an empty new root so the rename lands cleanly; a non-empty or
    // non-directory root makes the rename fail and is reported as `Refused`.
    let _ = fs::remove_dir(root);
    match fs::rename(legacy, root) {
        Ok(()) => Adoption::Adopted,
        Err(error) => Adoption::Refused(error),
    }
}

/// Whether `root/installed` has at least one entry. A missing or empty
/// directory reads as `false`.
fn has_installed_models(root: &Path) -> bool {
    match fs::read_dir(root.join("installed")) {
        Ok(mut entries) => entries.next().is_some(),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn macos_bundle(root: &Path) -> (PathBuf, PathBuf) {
        let bundle = root.join("Transly.app");
        let macos = bundle.join("Contents/MacOS");
        fs::create_dir_all(&macos).expect("bundle dirs");
        let executable = macos.join("transly-app");
        fs::write(&executable, "#!/bin/sh\nexit 0\n").expect("executable");
        (bundle, executable)
    }

    fn write_model_tree(root: &Path, id: &str) {
        let installed = root.join("installed").join(id);
        fs::create_dir_all(&installed).expect("installed");
        fs::write(installed.join("manifest.json"), "{}").expect("manifest");
    }

    #[test]
    fn probing_does_not_truncate_or_remove_an_existing_file() {
        let temp = tempfile::tempdir().unwrap();
        let (_, executable) = macos_bundle(temp.path());
        let models = temp.path().join("Transly-models");
        fs::create_dir(&models).unwrap();
        let existing = models.join(format!(".transly-models-probe-{}", std::process::id()));
        fs::write(&existing, "keep").unwrap();
        let resolution = resolve_models_root(Platform::MacOs, &executable, temp.path());
        assert_eq!(resolution.root, models);
        assert_eq!(fs::read_to_string(existing).unwrap(), "keep");
    }

    #[test]
    fn macos_bundle_resolves_to_the_sibling_transly_models_dir() {
        let temp = tempfile::tempdir().expect("tempdir");
        let data_root = temp.path().join("data");
        let (bundle, executable) = macos_bundle(temp.path());
        let resolution = resolve_models_root(Platform::MacOs, &executable, &data_root);
        assert_eq!(resolution.location, Location::Install);
        assert_eq!(resolution.root, bundle.parent().unwrap().join("Transly-models"));
        assert!(resolution.root.is_dir());
    }

    #[test]
    fn unpackaged_macos_executable_falls_back_to_the_data_root() {
        let temp = tempfile::tempdir().expect("tempdir");
        let data_root = temp.path().join("data");
        let executable = temp.path().join("bin").join("transly-app");
        fs::create_dir_all(executable.parent().unwrap()).expect("bin dir");
        fs::write(&executable, "").expect("executable");
        let resolution = resolve_models_root(Platform::MacOs, &executable, &data_root);
        assert_eq!(resolution.location, Location::DataRootFallback);
        assert_eq!(resolution.root, data_root.join("models"));
    }

    #[test]
    fn windows_install_directory_resolves_to_the_models_sibling() {
        let temp = tempfile::tempdir().expect("tempdir");
        let data_root = temp.path().join("data");
        let install = temp.path().join("install");
        fs::create_dir_all(&install).expect("install dir");
        let executable = install.join("transly-app.exe");
        fs::write(&executable, "").expect("executable");
        let resolution = resolve_models_root(Platform::Windows, &executable, &data_root);
        assert_eq!(resolution.location, Location::Install);
        assert_eq!(resolution.root, install.join("models"));
    }

    #[test]
    fn an_install_parent_that_is_a_regular_file_falls_back() {
        let temp = tempfile::tempdir().expect("tempdir");
        let data_root = temp.path().join("data");
        // A regular file stands where the executable's parent would be, so the
        // models directory cannot be created beneath it.
        let parent = temp.path().join("not-a-dir");
        fs::write(&parent, "x").expect("file");
        let executable = parent.join("transly-app.exe");
        let resolution = resolve_models_root(Platform::Windows, &executable, &data_root);
        assert_eq!(resolution.location, Location::DataRootFallback);
        assert_eq!(resolution.root, data_root.join("models"));
    }

    #[test]
    fn adoption_moves_the_legacy_tree_and_leaves_the_legacy_path_gone() {
        let temp = tempfile::tempdir().expect("tempdir");
        let legacy = temp.path().join("legacy");
        write_model_tree(&legacy, "11111111-1111-1111-1111-111111111111");
        let root = temp.path().join("root");
        assert!(matches!(
            adopt_legacy_root(&root, &legacy),
            Adoption::Adopted
        ));
        assert!(!legacy.exists(), "legacy path should be gone");
        assert!(root.join("installed").is_dir());
    }

    #[test]
    fn adoption_is_not_needed_when_the_new_root_already_has_a_model() {
        let temp = tempfile::tempdir().expect("tempdir");
        let legacy = temp.path().join("legacy");
        write_model_tree(&legacy, "legacy-id");
        let root = temp.path().join("root");
        write_model_tree(&root, "new-id");
        assert!(matches!(
            adopt_legacy_root(&root, &legacy),
            Adoption::NotNeeded
        ));
    }

    #[test]
    fn adoption_is_not_needed_when_the_legacy_tree_is_empty() {
        let temp = tempfile::tempdir().expect("tempdir");
        let legacy = temp.path().join("legacy");
        fs::create_dir_all(&legacy).expect("legacy");
        let root = temp.path().join("root");
        assert!(matches!(
            adopt_legacy_root(&root, &legacy),
            Adoption::NotNeeded
        ));
    }

    #[test]
    fn adoption_is_not_needed_when_root_equals_legacy() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("models");
        assert!(matches!(
            adopt_legacy_root(&root, &root),
            Adoption::NotNeeded
        ));
    }
}
