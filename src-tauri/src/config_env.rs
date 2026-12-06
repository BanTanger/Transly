//! Operator env-file loading for validation runs.
//!
//! The product keeps a BYOK key in the OS credential store only. A dev or smoke
//! build is re-signed on every rebuild, which revokes the Keychain item's access,
//! so an operator would retype the key for every run. This module lets a run
//! supply the same key from a file instead:
//!
//! * `TRANSLY_CONFIG` names one file explicitly;
//! * otherwise the first existing candidate wins: `<cwd>/.env`, the nearest
//!   repository `.env` above the working directory, then `<data root>/config.env`
//!   and `<data root>/.env`.
//!
//! Only `TRANSLY_*` names are applied, and a name already present in the process
//! environment always wins. Nothing here logs a value; the loaded key goes into
//! the in-memory credential and never reaches a log, the database or the WebView.

use std::path::{Path, PathBuf};

/// The variable a validation run uses in place of the OS credential store.
pub const PROVIDER_KEY: &str = "TRANSLY_PROVIDER_API_KEY";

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
}
