//! Built-in offline file packages for non-GGUF entries
//! (`docs/design/16-model-manager.md` §5, last paragraph).
//!
//! Manual import of an arbitrary ONNX/safetensors/CT2 directory is not a
//! feature of this build. The only offline route is: pick a published catalog
//! entry, then point at the exact file set that manifest names. Every member is
//! hashed in full at inspect time and again while it is copied, so a package
//! that differs from the published manifest in one byte is refused.
//!
//! Package files the manifest does not name are reported as warnings and never
//! copied. GGUF packages are rejected here: they go through the stricter
//! header, split and template inspection in `import`.

use std::io::Read;

use sha2::{Digest as _, Sha256};
use transly_core::{Digest, Time};

use crate::catalog::{aggregate_hex, Catalog, FileMember, Format, Origin, OriginKind, Provenance};

use super::import::{
    aggregate_digest, parse_time, staged_member, AuthorizedSources, ImportError,
    ImportSessions, ImportWarning, Inspection, OfflinePlan, SourceFileInfo, StageFile,
};

const COPY_BUFFER: usize = 256 * 1024;

/// Inspect a bundled offline package.
///
/// `catalog_id` must name a published entry whose `origin.kind` is `local` and
/// whose format is not GGUF. Nothing in the selected directory can introduce a
/// new manifest: unknown files are warned about and never copied.
pub fn inspect_offline(
    sessions: &mut ImportSessions,
    catalog: &Catalog,
    catalog_id: &str,
    package: &dyn AuthorizedSources,
    now: Time,
) -> Result<Inspection, ImportError> {
    let manifest = catalog
        .get(catalog_id)
        .ok_or_else(|| ImportError::UnknownCatalogEntry(catalog_id.to_owned()))?
        .clone();
    if manifest.format == Format::Gguf || manifest.origin.kind != OriginKind::Local {
        return Err(ImportError::NotAnOfflinePackage(catalog_id.to_owned()));
    }

    let selected: Vec<&SourceFileInfo> = package.files().iter().collect();
    let expected: Vec<&str> = manifest
        .files
        .iter()
        .map(|member| member.path.as_str())
        .collect();
    let mut warnings = Vec::new();
    for file in &selected {
        if !expected.contains(&file.path.as_str()) {
            warnings.push(ImportWarning {
                code: "PACKAGE_EXTRA_FILE",
                message: format!(
                    "{} is not a member of the {catalog_id} manifest and will not be copied.",
                    file.path
                ),
            });
        }
    }

    let mut stage: Vec<StageFile> = Vec::with_capacity(manifest.files.len());
    for member in &manifest.files {
        let file = selected
            .iter()
            .find(|file| file.path == member.path)
            .ok_or_else(|| ImportError::OfflineMemberMissing(member.path.clone()))?;
        if file.size_bytes != member.size_bytes {
            return Err(ImportError::OfflineMemberMismatch(member.path.clone()));
        }
        let digest = digest_member(package, &member.path, member.size_bytes)?;
        if digest != member.sha256 {
            return Err(ImportError::OfflineMemberMismatch(member.path.clone()));
        }
        stage.push(staged_member(member.clone()));
    }

    if manifest
        .license
        .weights_id
        .starts_with("LicenseRef-")
        && manifest.license.weights_id.ends_with("PrivateUse")
    {
        warnings.push(ImportWarning {
            code: "PRIVATE_USE_LICENSE",
            message: "This package's license is a private-use grant; import requires the private-use declaration."
                .to_owned(),
        });
    }

    let aggregate = aggregate_digest(&manifest.files)?;
    if aggregate != manifest.aggregate_sha256 {
        return Err(ImportError::PackageMismatch(catalog_id.to_owned()));
    }
    let mut staged_manifest = manifest.clone();
    staged_manifest.origin = Origin {
        kind: OriginKind::Local,
        repo: None,
        revision: aggregate_hex(&manifest.files),
        provenance: Provenance::Catalog,
    };
    staged_manifest.files = manifest
        .files
        .iter()
        .map(|member| FileMember {
            path: member.path.clone(),
            kind: member.kind,
            sha256: member.sha256.clone(),
            size_bytes: member.size_bytes,
            shard_index: member.shard_index,
            shard_count: member.shard_count,
            sources: Vec::new(),
        })
        .collect();
    staged_manifest.validate()?;

    sessions.register(OfflinePlan::new(
        staged_manifest,
        manifest.license.clone(),
        stage,
        warnings,
        parse_time(&now),
        catalog_id.to_owned(),
    ))
}

fn digest_member(
    package: &dyn AuthorizedSources,
    path: &str,
    size_bytes: u64,
) -> Result<Digest, ImportError> {
    let mut reader = package.open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; COPY_BUFFER];
    let mut total = 0u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total = total
            .checked_add(read as u64)
            .ok_or_else(|| ImportError::OfflineMemberMismatch(path.to_owned()))?;
        if total > size_bytes {
            return Err(ImportError::OfflineMemberMismatch(path.to_owned()));
        }
        hasher.update(&buffer[..read]);
    }
    if total != size_bytes {
        return Err(ImportError::OfflineMemberMismatch(path.to_owned()));
    }
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Digest::of_hex(&hex).map_err(|_| ImportError::OfflineMemberMismatch(path.to_owned()))
}
