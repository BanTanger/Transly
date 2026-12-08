//! The operator's credential file, for a run the OS store cannot serve.
//!
//! Two runs need it. A dev or smoke build is re-signed on every rebuild, which
//! revokes the Keychain item's access. And every target outside macOS has no
//! backend at all (`default_store` answers `Unavailable`), so a BYOK key or the
//! release token could not be saved there. This module lets the same run take
//! both from one file:
//!
//! * `TRANSLY_CONFIG` names one file explicitly;
//! * otherwise the first existing candidate wins: `<cwd>/.env`, the nearest
//!   repository `.env` above the working directory, then `<data root>/config.env`
//!   and `<data root>/.env`.
//!
//! Only `TRANSLY_*` names are applied, and a name already present in the process
//! environment always wins. [`ConfigSecretStore`] puts the file in front of the
//! OS store and writes to it where the OS store has no backend, so a save from
//! the app lands somewhere it can be read back. Nothing here logs a value; the
//! file path never reaches a log either.

use std::path::{Path, PathBuf};

use transly_runtime::secrets::{SecretError, SecretRef, SecretStore};

/// The variable a validation run uses in place of the OS credential store.
pub const PROVIDER_KEY: &str = "TRANSLY_PROVIDER_API_KEY";

/// The release-feed token, used where the OS store has no backend.
pub const UPDATE_TOKEN: &str = "TRANSLY_UPDATE_TOKEN";

const PREFIX: &str = "TRANSLY_";

/// Candidate files in precedence order. The first that exists is read.
pub fn candidates(data_root: Option<&Path>, cwd: Option<&Path>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if let Some(explicit) = std::env::var_os("TRANSLY_CONFIG") {
        out.push(PathBuf::from(explicit));
    }
    if let Some(cwd) = cwd {
        out.push(cwd.join(".env"));
        // Walk up to the checkout that owns this build, so `cargo run` from a
        // subdirectory still finds the repository file. Stop at the first
        // repository root; never climb into an unrelated parent.
        for ancestor in cwd.ancestors().skip(1) {
            if ancestor.join(".git").exists() {
                out.push(ancestor.join(".env"));
                break;
            }
        }
    }
    if let Some(root) = data_root {
        out.push(root.join("config.env"));
        out.push(root.join(".env"));
    }
    out.dedup();
    out
}

/// Parse the dotenv subset this seam accepts: one `NAME=VALUE` per line,
/// optional `export`, `#` comments, and one pair of surrounding quotes.
/// There is no expansion: a value is taken literally.
pub fn parse(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let name = name.trim();
        if !is_name(name) || !name.starts_with(PREFIX) {
            continue;
        }
        out.push((name.to_owned(), quote_trimmed(value.trim())));
    }
    out
}

fn is_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(byte) if byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn quote_trimmed(value: &str) -> String {
    for quote in ['"', '\''] {
        if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
            return value[1..value.len() - 1].to_owned();
        }
    }
    // An unquoted value ends at the first ` #` comment marker.
    match value.find(" #") {
        Some(index) => value[..index].trim_end().to_owned(),
        None => value.to_owned(),
    }
}

/// Apply every parsed pair whose name is not already in the process
/// environment. Returns how many names were set.
fn apply(entries: &[(String, String)]) -> usize {
    let mut applied = 0;
    for (name, value) in entries {
        if std::env::var_os(name).is_some() {
            continue;
        }
        std::env::set_var(name, value);
        applied += 1;
    }
    applied
}

/// Read the first existing candidate, apply it, and return the provider key the
/// process environment now carries (explicit env wins over the file).
pub fn install(candidates: &[PathBuf]) -> Option<String> {
    install_as(candidates, PROVIDER_KEY)
}

fn install_as(candidates: &[PathBuf], key_name: &str) -> Option<String> {
    if let Some(path) = candidates.iter().find(|candidate| candidate.is_file()) {
        if let Ok(text) = std::fs::read_to_string(path) {
            let entries = parse(&text);
            let applied = apply(&entries);
            // The path is a file path, which the diagnostics contract forbids
            // in logs; only the count is recorded.
            eprintln!("transly-app info env_file loaded keys={applied}");
        }
    }
    std::env::var(key_name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// The name a reference's secret travels under in the file and the process
/// environment. One cloud key serves every profile: the OS store stays the only
/// per-profile store, and the file holds the operator's single key.
pub fn name_for(reference: &SecretRef) -> Option<&'static str> {
    if *reference == SecretRef::update_token() {
        return Some(UPDATE_TOKEN);
    }
    reference
        .as_str()
        .starts_with("provider/")
        .then_some(PROVIDER_KEY)
}

/// The file a credential write goes to: the explicit `TRANSLY_CONFIG`, else the
/// file this run already read, else `<data root>/config.env` so the first save
/// on a fresh install has a home.
pub fn config_file(data_root: Option<&Path>, cwd: Option<&Path>) -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("TRANSLY_CONFIG") {
        return Some(PathBuf::from(explicit));
    }
    candidates(data_root, cwd)
        .into_iter()
        .find(|path| path.is_file())
        .or_else(|| data_root.map(|root| root.join("config.env")))
}

/// An OS secret store with the operator's file in front of it.
///
/// Reads check the file first, because a save in this run rewrites it, then the
/// process environment, then the OS store. A write goes to the OS store and
/// falls back to the file when that store reports [`SecretError::Unavailable`],
/// which is every build outside macOS today. A write the OS store accepts
/// removes the file line for the same name, so a stale file value can never
/// shadow what the app just saved.
pub struct ConfigSecretStore {
    inner: Box<dyn SecretStore>,
    file: Option<PathBuf>,
}

impl ConfigSecretStore {
    pub fn new(inner: Box<dyn SecretStore>, file: Option<PathBuf>) -> Self {
        Self { inner, file }
    }

    fn file_value(&self, name: &str) -> Option<String> {
        let text = std::fs::read_to_string(self.file.as_deref()?).ok()?;
        parse(&text)
            .into_iter()
            .find(|(candidate, value)| candidate == name && !value.trim().is_empty())
            .map(|(_, value)| value)
    }

    fn store_value(&self, reference: &SecretRef, value: &str) -> Result<(), SecretError> {
        let name = name_for(reference).ok_or(SecretError::Unavailable)?;
        let path = self.file.as_deref().ok_or(SecretError::Unavailable)?;
        let value = value.trim().replace(['\n', '\r'], "");
        if value.is_empty() {
            return Err(SecretError::Unavailable);
        }
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let mut out = filter_out(&text, name);
        out.push_str(&format!("{name}=\"{value}\"\n"));
        replace_file(path, &out)
    }

    fn remove_value(&self, reference: &SecretRef) -> Result<(), SecretError> {
        let Some(name) = name_for(reference) else {
            return Ok(());
        };
        // The startup load copied this name into the process environment.
        // Leaving that copy would shadow the value this call just cleared or
        // replaced, so a 清除令牌 would still read as configured.
        std::env::remove_var(name);
        let Some(path) = self.file.as_deref() else {
            return Ok(());
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return Ok(());
        };
        if !text.lines().any(|line| line_name(line) == Some(name)) {
            return Ok(());
        }
        replace_file(path, &filter_out(&text, name))
    }
}

impl SecretStore for ConfigSecretStore {
    fn set(&self, reference: &SecretRef, secret: &str) -> Result<(), SecretError> {
        match self.inner.set(reference, secret) {
            Ok(()) => self.remove_value(reference),
            Err(SecretError::Unavailable) => self.store_value(reference, secret),
            Err(error) => Err(error),
        }
    }

    fn get(&self, reference: &SecretRef) -> Result<Option<String>, SecretError> {
        if let Some(name) = name_for(reference) {
            if let Some(value) = self.file_value(name) {
                return Ok(Some(value));
            }
            if let Ok(value) = std::env::var(name) {
                let value = value.trim().to_owned();
                if !value.is_empty() {
                    return Ok(Some(value));
                }
            }
        }
        self.inner.get(reference)
    }

    fn delete(&self, reference: &SecretRef) -> Result<(), SecretError> {
        let file = self.remove_value(reference);
        match self.inner.delete(reference) {
            Ok(()) => file,
            Err(SecretError::Unavailable) => file,
            Err(error) => Err(error),
        }
    }
}

/// One line's name, for the writer. The parser below owns the accepted syntax;
/// this only has to agree with it on where the name ends.
fn line_name(line: &str) -> Option<&str> {
    let line = line.trim();
    let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
    let (name, _) = line.split_once('=')?;
    Some(name.trim())
}

/// Every line except the one carrying `name`, keeping a trailing newline when
/// anything is left.
fn filter_out(text: &str, name: &str) -> String {
    let kept: Vec<&str> = text
        .lines()
        .filter(|line| line_name(line) != Some(name))
        .collect();
    if kept.is_empty() {
        return String::new();
    }
    let mut out = kept.join("\n");
    out.push('\n');
    out
}

/// Write the whole file beside itself and rename, so a crash never leaves a
/// half-written credential file. `0600` where the platform has modes: the file
/// holds a plaintext key by design, so keep it to the operator.
fn replace_file(path: &Path, text: &str) -> Result<(), SecretError> {
    let Some(parent) = path.parent() else {
        return Err(SecretError::Unavailable);
    };
    std::fs::create_dir_all(parent).map_err(|_| SecretError::Unavailable)?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.env".to_owned());
    let temp = parent.join(format!(".{name}.tmp"));
    std::fs::write(&temp, text).map_err(|_| SecretError::Unavailable)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600));
    }
    if std::fs::rename(&temp, path).is_err() {
        let _ = std::fs::remove_file(&temp);
        return Err(SecretError::Unavailable);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write env file");
        path
    }

    #[test]
    fn parse_keeps_only_transly_names_and_strips_quotes() {
        let entries = parse(
            "# comment\n\
             TRANSLY_PROVIDER_API_KEY=\"sk-test\"\n\
             export TRANSLY_VISION_OCR=1  # inline\n\
             OTHER_KEY=ignored\n\
             not a pair\n\
             TRANSLY_QUOTED='two words'\n",
        );
        assert_eq!(
            entries,
            vec![
                ("TRANSLY_PROVIDER_API_KEY".to_owned(), "sk-test".to_owned()),
                ("TRANSLY_VISION_OCR".to_owned(), "1".to_owned()),
                ("TRANSLY_QUOTED".to_owned(), "two words".to_owned()),
            ]
        );
    }

    #[test]
    fn apply_never_overrides_a_process_environment_value() {
        // Unique names keep this parallel-safe inside the test binary.
        std::env::set_var("TRANSLY_TEST_APPLY_SET", "kept");
        apply(&[
            ("TRANSLY_TEST_APPLY_SET".to_owned(), "replaced".to_owned()),
            ("TRANSLY_TEST_APPLY_NEW".to_owned(), "added".to_owned()),
        ]);
        assert_eq!(std::env::var("TRANSLY_TEST_APPLY_SET").ok().as_deref(), Some("kept"));
        assert_eq!(std::env::var("TRANSLY_TEST_APPLY_NEW").ok().as_deref(), Some("added"));
    }

    #[test]
    fn install_reads_the_file_and_returns_its_key() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = file(&dir.path(), ".env", "TRANSLY_TEST_INSTALL_KEY=sk-file\n");
        let key = install_as(&[path], "TRANSLY_TEST_INSTALL_KEY");
        assert_eq!(key.as_deref(), Some("sk-file"));
        assert_eq!(std::env::var("TRANSLY_TEST_INSTALL_KEY").ok().as_deref(), Some("sk-file"));
    }

    #[test]
    fn explicit_environment_wins_over_the_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = file(&dir.path(), ".env", "TRANSLY_TEST_WINS_KEY=sk-file\n");
        std::env::set_var("TRANSLY_TEST_WINS_KEY", "sk-env");
        let key = install_as(&[path], "TRANSLY_TEST_WINS_KEY");
        assert_eq!(key.as_deref(), Some("sk-env"));
    }

    #[test]
    fn candidates_prefer_the_working_directory_then_the_checkout_then_the_data_root() {
        let root = tempfile::tempdir().expect("data root");
        let checkout = tempfile::tempdir().expect("checkout");
        std::fs::create_dir_all(checkout.path().join(".git")).expect("git dir");
        let workdir = checkout.path().join("src-tauri");
        std::fs::create_dir_all(&workdir).expect("workdir");

        let list = candidates(Some(root.path()), Some(&workdir));
        assert_eq!(list[0], workdir.join(".env"));
        assert_eq!(list[1], checkout.path().join(".env"));
        assert_eq!(list[2], root.path().join("config.env"));
        assert_eq!(list[3], root.path().join(".env"));
    }

    #[test]
    fn config_file_writes_to_the_file_the_run_read() {
        let root = tempfile::tempdir().expect("data root");
        let workdir = tempfile::tempdir().expect("working dir");
        // Nothing exists yet: the data root is where the first save lands.
        assert_eq!(
            config_file(Some(root.path()), Some(workdir.path())),
            Some(root.path().join("config.env"))
        );
        let existing = file(workdir.path(), ".env", "TRANSLY_UPDATE_TOKEN=\"ghp\"\n");
        assert_eq!(
            config_file(Some(root.path()), Some(workdir.path())),
            Some(existing)
        );
    }

    #[test]
    fn a_reference_maps_to_the_one_credential_name_it_travels_under() {
        let profile = SecretRef::provider("019ba100-0000-7000-8000-000000000001").expect("ref");
        assert_eq!(name_for(&profile), Some(PROVIDER_KEY));
        assert_eq!(name_for(&SecretRef::update_token()), Some(UPDATE_TOKEN));
    }

    #[test]
    fn store_reads_the_file_before_the_os_store() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = file(dir.path(), "config.env", "TRANSLY_UPDATE_TOKEN=\"ghp_file\"\n");
        let inner = transly_runtime::secrets::MemorySecretStore::new();
        inner
            .set(&SecretRef::update_token(), "ghp_store")
            .expect("set");
        let store = ConfigSecretStore::new(Box::new(inner), Some(path));
        assert_eq!(
            store.get(&SecretRef::update_token()).expect("get").as_deref(),
            Some("ghp_file")
        );
    }

    #[test]
    fn store_writes_the_file_where_the_os_store_has_no_backend() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.env");
        let store = ConfigSecretStore::new(
            Box::new(transly_runtime::secrets::UnavailableSecretStore),
            Some(path.clone()),
        );
        let profile = SecretRef::provider("019ba100-0000-7000-8000-000000000001").expect("ref");
        store.set(&SecretRef::update_token(), "ghp_saved").expect("token");
        store.set(&profile, "sk-saved").expect("key");

        let text = std::fs::read_to_string(&path).expect("file");
        assert!(text.contains("TRANSLY_UPDATE_TOKEN=\"ghp_saved\""), "{text}");
        assert!(text.contains("TRANSLY_PROVIDER_API_KEY=\"sk-saved\""), "{text}");

        // A restart is a fresh store over the same file.
        let restarted = ConfigSecretStore::new(
            Box::new(transly_runtime::secrets::UnavailableSecretStore),
            Some(path),
        );
        assert_eq!(
            restarted
                .get(&SecretRef::update_token())
                .expect("get")
                .as_deref(),
            Some("ghp_saved")
        );
        assert_eq!(
            restarted.get(&profile).expect("get").as_deref(),
            Some("sk-saved")
        );
    }

    #[test]
    fn a_save_the_os_store_accepts_drops_the_stale_file_line() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = file(
            dir.path(),
            "config.env",
            "TRANSLY_UPDATE_TOKEN=\"ghp_old\"\nTRANSLY_VISION_OCR=1\n",
        );
        let store = ConfigSecretStore::new(
            Box::new(transly_runtime::secrets::MemorySecretStore::new()),
            Some(path.clone()),
        );
        store.set(&SecretRef::update_token(), "ghp_new").expect("set");
        // Read the backing store directly: `get` may legitimately see a
        // process-environment copy another test owns.
        assert_eq!(
            store
                .inner
                .get(&SecretRef::update_token())
                .expect("inner get")
                .as_deref(),
            Some("ghp_new")
        );
        let text = std::fs::read_to_string(&path).expect("file");
        assert!(!text.contains("ghp_old"), "{text}");
        assert!(text.contains("TRANSLY_VISION_OCR=1"), "{text}");
    }

    #[test]
    fn delete_clears_the_file_line_and_the_startup_environment_copy() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = file(
            dir.path(),
            "config.env",
            "TRANSLY_UPDATE_TOKEN=\"ghp_saved\"\nTRANSLY_VISION_OCR=1\n",
        );
        // The startup load copies the file into the process environment too.
        std::env::set_var(UPDATE_TOKEN, "ghp_saved");
        let store = ConfigSecretStore::new(
            Box::new(transly_runtime::secrets::UnavailableSecretStore),
            Some(path.clone()),
        );
        assert_eq!(
            store.get(&SecretRef::update_token()).expect("get").as_deref(),
            Some("ghp_saved")
        );
        store.delete(&SecretRef::update_token()).expect("delete");
        let text = std::fs::read_to_string(&path).expect("file");
        assert!(!text.contains("TRANSLY_UPDATE_TOKEN"), "{text}");
        assert!(text.contains("TRANSLY_VISION_OCR=1"), "{text}");
        // Nothing is left on either side, so the next read reports the miss.
        assert!(store.get(&SecretRef::update_token()).is_err());
    }
}
