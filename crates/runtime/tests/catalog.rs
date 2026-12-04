//! Behavioral tests for the bundled model catalog.
//!
//! Every failure case mutates a *real published manifest* and asserts the
//! validation or admission gate rejects it. No fixture is authored to mirror
//! the validator, and no weight file is read: digests are the published ones.

use std::collections::BTreeMap;

use transly_runtime::catalog::{
    admit, aggregate_hex, AdmissionError, Arch, Backend, Catalog, CatalogError, Digest,
    HardwareSnapshot, LicenseAcceptance, LicenseDeclaration, Manifest, ManifestError, OriginKind, Os,
    TemplateMode, Thinking, Time,
};

const GIB: u64 = 1024 * 1024 * 1024;

fn catalog() -> &'static Catalog {
    Catalog::embedded().expect("the checked-in catalog must validate")
}

fn entry(id: &str) -> Manifest {
    catalog()
        .get(id)
        .unwrap_or_else(|| panic!("catalog entry {id} must be published"))
        .clone()
}

fn parse(manifests: &[Manifest]) -> Result<Catalog, CatalogError> {
    let json = serde_json::to_string(manifests).expect("manifests serialize");
    Catalog::from_json(&json)
}

fn with_entry(mutated: Manifest) -> Result<Catalog, CatalogError> {
    let mut manifests = catalog().manifests().to_vec();
    let position = manifests
        .iter()
        .position(|manifest| manifest.id == mutated.id)
        .expect("entry exists");
    manifests[position] = mutated;
    parse(&manifests)
}

fn reject(mutated: Manifest) -> ManifestError {
    match with_entry(mutated) {
        Err(CatalogError::Manifest { source, .. }) => source,
        Err(other) => panic!("expected a manifest error, got {other:?}"),
        Ok(_) => panic!("mutated manifest was accepted"),
    }
}

fn zero_digest() -> Digest {
    Digest::of_hex(&"00".repeat(32)).expect("valid digest")
}

fn accepted_at() -> Time {
    Time::try_from("2026-12-05T00:00:00.000Z").expect("RFC3339 UTC timestamp")
}

fn cpu_snapshot(physical: u64, available: u64) -> HardwareSnapshot {
    HardwareSnapshot {
        os: Os::Macos,
        arch: Arch::Aarch64,
        physical_ram_bytes: physical,
        available_ram_bytes: available,
        cpu_features: Vec::new(),
        device_budget_bytes: BTreeMap::new(),
    }
}

fn gpu_snapshot(backend: Backend, budget: u64, physical: u64, available: u64) -> HardwareSnapshot {
    let mut budgets = BTreeMap::new();
    budgets.insert(backend, budget);
    HardwareSnapshot {
        os: if backend == Backend::Metal { Os::Macos } else { Os::Windows },
        arch: Arch::Aarch64,
        physical_ram_bytes: physical,
        available_ram_bytes: available,
        cpu_features: Vec::new(),
        device_budget_bytes: budgets,
    }
}

#[test]
fn embedded_catalog_covers_the_published_design_rows() {
    let catalog = catalog();
    let mut ids: Vec<&str> = catalog
        .manifests()
        .iter()
        .map(|manifest| manifest.id.as_str())
        .collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec![
            "comic-text-detector-onnx",
            "hunyuan-mt-7b-q4_k_m",
            "lama-onnx",
            "manga-ocr-base",
            "qwen3-4b-q4_k_m",
            "qwen3-8b-iq4_xs",
            "qwen3-8b-q4_k_m",
            "qwen3-8b-q4_k_s",
            "rapidocr-ppocrv5-onnx",
            "sensevoice-small-int8",
            "silero-vad-ggml",
            "silero-vad-onnx",
            "whisper-turbo-ct2",
            "whisper-turbo-ggml",
        ]
    );
    assert!(catalog.get("not-a-published-entry").is_none());

    let sensevoice_dependencies: Vec<&str> = catalog
        .resolve_dependencies("sensevoice-small-int8")
        .expect("dependencies resolve")
        .iter()
        .map(|manifest| manifest.id.as_str())
        .collect();
    assert_eq!(sensevoice_dependencies, vec!["silero-vad-onnx"]);

    let ct2_dependencies: Vec<&str> = catalog
        .resolve_dependencies("whisper-turbo-ct2")
        .expect("dependencies resolve")
        .iter()
        .map(|manifest| manifest.id.as_str())
        .collect();
    assert_eq!(ct2_dependencies, vec!["silero-vad-onnx"]);
}

#[test]
fn every_published_manifest_matches_its_own_digests() {
    for manifest in catalog().manifests() {
        manifest
            .validate()
            .unwrap_or_else(|error| panic!("{} failed validation: {error}", manifest.id));
        let sum: u64 = manifest.files.iter().map(|member| member.size_bytes).sum();
        assert_eq!(manifest.size_bytes, sum, "{}", manifest.id);
        assert_eq!(
            manifest.aggregate_sha256,
            manifest.computed_aggregate(),
            "{} aggregate",
            manifest.id
        );
        assert_eq!(
            manifest.aggregate_sha256.as_str().trim_start_matches("sha256:"),
            aggregate_hex(&manifest.files),
            "{} aggregate helper",
            manifest.id
        );
        let license = manifest
            .license_text()
            .unwrap_or_else(|| panic!("{} has a license member", manifest.id));
        assert_eq!(license.sha256, manifest.license.text_sha256);
        assert!(manifest.entrypoint_file().is_some());
        for member in &manifest.files {
            if manifest.origin.kind == OriginKind::Local {
                assert!(
                    member.sources.is_empty(),
                    "{}:{} local members must not declare a source",
                    manifest.id,
                    member.path
                );
            } else {
                assert!(!member.sources.is_empty(), "{}:{} sources", manifest.id, member.path);
                assert!(
                    member.https_sources().all(|source| source.starts_with("https://")),
                    "{}:{} non-HTTPS source",
                    manifest.id,
                    member.path
                );
            }
        }
    }
}

#[test]
fn removing_any_member_invalidates_the_manifest() {
    for manifest in catalog().manifests() {
        let mut mutated = manifest.clone();
        let removed = mutated.files.pop().expect("catalog member");
        assert!(
            with_entry(mutated).is_err(),
            "{} accepted removal of {}",
            manifest.id,
            removed.path
        );
    }
}

#[test]
fn mutating_a_weight_digest_breaks_the_aggregate() {
    for id in ["qwen3-8b-q4_k_m", "sensevoice-small-int8", "whisper-turbo-ggml"] {
        let mut manifest = entry(id);
        let weights = manifest
            .files
            .iter_mut()
            .find(|member| member.kind == transly_runtime::catalog::FileKind::Weights)
            .expect("weights member");
        weights.sha256 = zero_digest();
        assert!(
            matches!(reject(manifest), ManifestError::AggregateMismatch { .. }),
            "{id} accepted a forged weight digest"
        );
    }
}

#[test]
fn removing_the_license_member_is_rejected() {
    let mut manifest = entry("qwen3-4b-q4_k_m");
    manifest
        .files
        .retain(|member| member.kind != transly_runtime::catalog::FileKind::License);
    manifest.size_bytes = manifest.files.iter().map(|member| member.size_bytes).sum();
    manifest.aggregate_sha256 =
        Digest::of_hex(&aggregate_hex(&manifest.files)).expect("aggregate");
    assert!(matches!(
        reject(manifest),
        ManifestError::LicenseTextMissing(_)
    ));
}

#[test]
fn empty_minimum_hardware_is_rejected() {
    let mut manifest = entry("qwen3-8b-q4_k_m");
    manifest.minimum_hardware.clear();
    assert!(matches!(reject(manifest), ManifestError::EmptyHardware));
}

#[test]
fn unsafe_or_non_normalized_paths_are_rejected() {
    let cases = [
        "../escape.gguf",
        "/absolute.gguf",
        "dir\\file.gguf",
        "a//b.gguf",
        "a/./b.gguf",
        "a/../b.gguf",
        "CON.gguf",
        "aux.txt",
        "trailing. /model.gguf",
        "nul",
        // Non-ASCII paths fold and normalise differently per platform, so the
        // catalog forbids them instead of guessing.
        "ß.gguf",
        "模型.gguf",
        "café.gguf",
        "Ａ.gguf",
    ];
    for path in cases {
        let mut manifest = entry("qwen3-8b-q4_k_m");
        manifest.files[0].path = path.to_string();
        assert!(
            matches!(reject(manifest), ManifestError::InvalidPath { .. }),
            "path {path:?} was accepted"
        );
    }
}

#[test]
fn case_fold_duplicate_paths_are_rejected() {
    let mut manifest = entry("qwen3-8b-q4_k_m");
    let mut member = manifest.files[1].clone();
    member.path = member.path.to_lowercase();
    manifest.files.push(member);
    assert!(matches!(
        reject(manifest),
        ManifestError::CaseFoldDuplicate { .. }
    ));
}

#[test]
fn gguf_shard_indexes_must_cover_the_split() {
    let mut manifest = entry("qwen3-8b-q4_k_m");
    let mut first = manifest.files[0].clone();
    first.path = "model-00001-of-00003.gguf".into();
    first.shard_index = 1;
    first.shard_count = 3;
    let mut third = first.clone();
    third.path = "model-00003-of-00003.gguf".into();
    third.shard_index = 3;
    manifest.files = vec![first, third, manifest.files[1].clone()];
    manifest.entrypoint = "model-00001-of-00003.gguf".into();
    assert!(matches!(reject(manifest), ManifestError::ShardSet { .. }));
}

#[test]
fn non_shard_members_cannot_claim_a_shard_range() {
    let mut manifest = entry("sensevoice-small-int8");
    let weights = manifest
        .files
        .iter_mut()
        .find(|member| member.kind == transly_runtime::catalog::FileKind::Weights)
        .expect("weights");
    weights.shard_index = 1;
    weights.shard_count = 2;
    assert!(matches!(reject(manifest), ManifestError::NotAShard { .. }));
}

#[test]
fn floating_revisions_and_unpinned_sources_are_rejected() {
    let mut manifest = entry("qwen3-8b-q4_k_m");
    manifest.origin.revision = "main".into();
    assert!(matches!(
        reject(manifest),
        ManifestError::FloatingRevision { .. }
    ));

    let mut manifest = entry("qwen3-8b-q4_k_m");
    manifest.files[0].sources = vec!["http://huggingface.co/x/resolve/abc/model.gguf".into()];
    assert!(matches!(
        reject(manifest),
        ManifestError::UnpinnedSource { .. }
    ));

    let mut manifest = entry("qwen3-8b-q4_k_m");
    manifest.files[0].sources = vec!["https://example.com/model.gguf".into()];
    assert!(matches!(
        reject(manifest),
        ManifestError::UnpinnedSource { .. }
    ));
}

#[test]
fn translate_requires_a_verified_template_and_thinking_off() {
    let mut manifest = entry("qwen3-8b-q4_k_m");
    manifest.chat_template.mode = TemplateMode::None;
    manifest.chat_template.template_id = None;
    manifest.chat_template.sha256 = None;
    manifest.chat_template.thinking = Thinking::NotApplicable;
    manifest.chat_template.max_context_tokens = 0;
    assert!(matches!(
        reject(manifest),
        ManifestError::TemplateNotVerified
    ));

    let mut manifest = entry("qwen3-8b-q4_k_m");
    manifest.chat_template.thinking = Thinking::NotApplicable;
    assert!(matches!(reject(manifest), ManifestError::ThinkingEnabled));

    let mut manifest = entry("qwen3-8b-q4_k_m");
    manifest.chat_template.max_context_tokens = 0;
    assert!(matches!(
        reject(manifest),
        ManifestError::TemplateNotVerified
    ));
}

#[test]
fn non_translate_templates_must_be_none() {
    let mut manifest = entry("sensevoice-small-int8");
    manifest.chat_template.mode = TemplateMode::Bundled;
    assert!(matches!(reject(manifest), ManifestError::TemplateNotNone));
}

#[test]
fn hardware_rows_enforce_cpu_and_ram_invariants() {
    let mut manifest = entry("qwen3-4b-q4_k_m");
    let cpu = manifest
        .minimum_hardware
        .iter_mut()
        .find(|row| row.backend == Backend::Cpu)
        .expect("CPU row");
    cpu.device_budget_bytes = GIB;
    assert!(matches!(reject(manifest), ManifestError::CpuBudgetNotZero));

    let mut manifest = entry("qwen3-4b-q4_k_m");
    manifest.minimum_hardware[0].available_ram_bytes = manifest.minimum_hardware[0].ram_bytes + 1;
    assert!(matches!(
        reject(manifest),
        ManifestError::AvailableRamExceedsPhysical
    ));
}

#[test]
fn duplicate_ids_unknown_dependencies_and_cycles_are_rejected() {
    let mut manifests = catalog().manifests().to_vec();
    manifests.push(manifests[0].clone());
    assert!(matches!(parse(&manifests), Err(CatalogError::DuplicateId(_))));

    let mut manifest = entry("qwen3-8b-q4_k_m");
    manifest.dependencies = vec!["does-not-exist".into()];
    assert!(matches!(
        with_entry(manifest),
        Err(CatalogError::MissingDependency { .. })
    ));

    let mut manifests = catalog().manifests().to_vec();
    if let Some(vad) = manifests.iter_mut().find(|item| item.id == "silero-vad-onnx") {
        vad.dependencies = vec!["sensevoice-small-int8".into()];
    }
    assert!(matches!(
        parse(&manifests),
        Err(CatalogError::DependencyCycle { .. })
    ));
}

#[test]
fn catalog_json_is_an_array_not_a_wrapper() {
    assert!(matches!(
        Catalog::from_json("{\"entries\":[]}"),
        Err(CatalogError::Json(_))
    ));
}

#[test]
fn admission_matches_the_cpu_profile() {
    let catalog = catalog();
    let manifest = catalog.require("qwen3-4b-q4_k_m").expect("published");
    let admission = admit(
        manifest,
        catalog,
        &cpu_snapshot(8 * GIB, 5 * GIB),
        None,
    )
    .expect("4B fits the CPU row");
    assert_eq!(admission.matched.backend, Backend::Cpu);
    assert_eq!(admission.matched.ctx_limit, 4096);
    assert!(admission.dependencies.is_empty());
}

#[test]
fn admission_requires_the_gpu_budget() {
    let catalog = catalog();
    let manifest = catalog.require("qwen3-8b-q4_k_m").expect("published");
    assert!(matches!(
        admit(
            manifest,
            catalog,
            &gpu_snapshot(Backend::Metal, 6 * GIB, 16 * GIB, 8 * GIB),
            None
        ),
        Err(AdmissionError::NoSatisfyingHardware)
    ));
    let admission = admit(
        manifest,
        catalog,
        &gpu_snapshot(Backend::Metal, 7 * GIB, 16 * GIB, 8 * GIB),
        None,
    )
    .expect("8B fits 6.5GiB");
    assert_eq!(admission.matched.ctx_limit, 16384);
    assert_eq!(admission.matched.backend, Backend::Metal);
}

#[test]
fn admission_resolves_the_vad_dependency() {
    let catalog = catalog();
    let manifest = catalog.require("sensevoice-small-int8").expect("published");
    let admission = admit(
        manifest,
        catalog,
        &cpu_snapshot(4 * GIB, GIB),
        None,
    )
    .expect("SenseVoice fits CPU");
    let ids: Vec<&str> = admission
        .dependencies
        .iter()
        .map(|dependency| dependency.id.as_str())
        .collect();
    assert_eq!(ids, vec!["silero-vad-onnx"]);
}

#[test]
fn hunyuan_is_always_disabled_and_acceptance_is_hash_bound() {
    let catalog = catalog();
    let manifest = catalog.require("hunyuan-mt-7b-q4_k_m").expect("published");
    let hardware = gpu_snapshot(Backend::Metal, 8 * GIB, 16 * GIB, 8 * GIB);

    assert!(matches!(
        admit(manifest, catalog, &hardware, None),
        Err(AdmissionError::LicenseAcceptanceRequired)
    ));

    let accepted = LicenseAcceptance {
        catalog_id: manifest.id.clone(),
        license_text_sha256: manifest.license.text_sha256.clone(),
        accepted_at: accepted_at(),
        declaration: LicenseDeclaration::RegionApplicable,
    };
    assert!(matches!(
        admit(manifest, catalog, &hardware, Some(&accepted)),
        Err(AdmissionError::DisabledByDefault { .. })
    ));

    let stale = LicenseAcceptance {
        catalog_id: manifest.id.clone(),
        license_text_sha256: zero_digest(),
        accepted_at: accepted_at(),
        declaration: LicenseDeclaration::RegionApplicable,
    };
    assert!(matches!(
        admit(manifest, catalog, &hardware, Some(&stale)),
        Err(AdmissionError::LicenseTextChanged { .. })
    ));

    let restricted = LicenseAcceptance {
        catalog_id: manifest.id.clone(),
        license_text_sha256: manifest.license.text_sha256.clone(),
        accepted_at: accepted_at(),
        declaration: LicenseDeclaration::RegionRestricted,
    };
    assert!(matches!(
        admit(manifest, catalog, &hardware, Some(&restricted)),
        Err(AdmissionError::RegionRestricted)
    ));
}

#[test]
fn hunyuan_disablement_survives_a_rewritten_license_field() {
    let catalog = catalog();
    let hardware = gpu_snapshot(Backend::Metal, 8 * GIB, 16 * GIB, 8 * GIB);

    // Rewrite every license field a manifest author controls, including the
    // weights id and the acceptance requirement, and keep the text member.
    let mut manifest = entry("hunyuan-mt-7b-q4_k_m");
    manifest.license.code_id = "Apache-2.0".into();
    manifest.license.weights_id = "Apache-2.0".into();
    manifest.license.requires_acceptance = false;
    manifest.license.restrictions.clear();
    manifest.validate().expect("the rewritten license is still well formed");

    assert!(
        matches!(
            admit(&manifest, catalog, &hardware, None),
            Err(AdmissionError::DisabledByDefault { .. })
        ),
        "identity, not the license field, must keep Hunyuan disabled"
    );
    let accepted = LicenseAcceptance {
        catalog_id: manifest.id.clone(),
        license_text_sha256: manifest.license.text_sha256.clone(),
        accepted_at: accepted_at(),
        declaration: LicenseDeclaration::RegionApplicable,
    };
    assert!(matches!(
        admit(&manifest, catalog, &hardware, Some(&accepted)),
        Err(AdmissionError::DisabledByDefault { .. })
    ));

    // Any entry that carries the Hunyuan license is disabled too, even when
    // its id and family claim otherwise.
    let mut renamed = entry("hunyuan-mt-7b-q4_k_m");
    renamed.id = "mt-7b-q4_k_m".into();
    renamed.family = "MT".into();
    let mut catalog_entries = catalog.manifests().to_vec();
    let position = catalog_entries
        .iter()
        .position(|item| item.id == "hunyuan-mt-7b-q4_k_m")
        .expect("published");
    catalog_entries[position] = renamed;
    let renamed_catalog = parse(&catalog_entries).expect("renamed catalog validates");
    let renamed = renamed_catalog
        .require("mt-7b-q4_k_m")
        .expect("renamed entry");
    let renamed_acceptance = LicenseAcceptance {
        catalog_id: renamed.id.clone(),
        license_text_sha256: renamed.license.text_sha256.clone(),
        accepted_at: accepted_at(),
        declaration: LicenseDeclaration::RegionApplicable,
    };
    assert!(matches!(
        admit(renamed, &renamed_catalog, &hardware, Some(&renamed_acceptance)),
        Err(AdmissionError::DisabledByDefault { .. })
    ));
}

#[test]
fn admission_rejects_an_invalid_manifest() {
    let catalog = catalog();
    let mut manifest = entry("qwen3-8b-q4_k_m");
    manifest.aggregate_sha256 = zero_digest();
    assert!(matches!(
        admit(
            &manifest,
            catalog,
            &gpu_snapshot(Backend::Metal, 8 * GIB, 16 * GIB, 8 * GIB),
            None
        ),
        Err(AdmissionError::InvalidManifest { .. })
    ));
}

#[test]
fn unknown_catalog_ids_are_never_synthesized() {
    assert!(matches!(
        catalog().require("not-a-published-entry"),
        Err(CatalogError::UnknownEntry(_))
    ));
}

#[test]
fn private_use_detector_needs_the_private_use_declaration() {
    let catalog = catalog();
    let manifest = catalog
        .require("comic-text-detector-onnx")
        .expect("private-use entry is published");
    assert!(manifest.license.requires_acceptance);
    assert_eq!(manifest.license.weights_id, "LicenseRef-CTD-PrivateUse");
    assert!(
        !manifest.license.weights_id.contains("Apache")
            && !manifest.license.weights_id.contains("GPL"),
        "the weights must not claim an Apache or GPL weight license"
    );

    let hardware = cpu_snapshot(4 * GIB, GIB);
    assert!(matches!(
        admit(manifest, catalog, &hardware, None),
        Err(AdmissionError::LicenseAcceptanceRequired)
    ));

    let region_only = LicenseAcceptance {
        catalog_id: manifest.id.clone(),
        license_text_sha256: manifest.license.text_sha256.clone(),
        accepted_at: accepted_at(),
        declaration: LicenseDeclaration::RegionApplicable,
    };
    assert!(matches!(
        admit(manifest, catalog, &hardware, Some(&region_only)),
        Err(AdmissionError::PrivateUseDeclarationRequired)
    ));

    let private_use = LicenseAcceptance {
        catalog_id: manifest.id.clone(),
        license_text_sha256: manifest.license.text_sha256.clone(),
        accepted_at: accepted_at(),
        declaration: LicenseDeclaration::PrivateUse,
    };
    let admission = admit(manifest, catalog, &hardware, Some(&private_use))
        .expect("the private-use declaration admits the detector");
    assert_eq!(admission.matched.backend, Backend::Cpu);
}

#[test]
fn local_offline_package_carries_the_aggregate_revision() {
    let catalog = catalog();
    let manifest = catalog
        .require("manga-ocr-base")
        .expect("the converted offline package is published");
    assert_eq!(manifest.origin.kind, OriginKind::Local);
    assert!(manifest.origin.repo.is_none());
    assert_eq!(
        manifest.origin.revision,
        manifest.aggregate_sha256.as_str().trim_start_matches("sha256:")
    );
    assert!(manifest.files.iter().all(|member| member.sources.is_empty()));
    assert!(!manifest.license.requires_acceptance);

    let admission = admit(
        manifest,
        catalog,
        &cpu_snapshot(4 * GIB, 3 * GIB / 2),
        None,
    )
    .expect("the offline package admits on its CPU row");
    assert_eq!(admission.matched.backend, Backend::Cpu);
    assert!(admission.dependencies.is_empty());
}

#[test]
fn lama_offline_package_admits_on_cpu() {
    let catalog = catalog();
    let manifest = catalog
        .require("lama-onnx")
        .expect("the converted inpainting package is published");
    assert_eq!(manifest.origin.kind, OriginKind::Local);
    assert_eq!(manifest.entrypoint, "model.onnx");
    assert!(manifest.files.iter().all(|member| member.sources.is_empty()));
    let admission = admit(manifest, catalog, &cpu_snapshot(8 * GIB, 3 * GIB), None)
        .expect("LaMa admits on its CPU row");
    assert_eq!(admission.matched.backend, Backend::Cpu);
    assert_eq!(admission.matched.ctx_limit, 0);
}

#[test]
fn private_use_gate_ignores_the_requires_acceptance_flag() {
    let catalog = catalog();
    let mut manifest = entry("comic-text-detector-onnx");
    manifest.license.requires_acceptance = false;
    manifest.validate().expect("the mutated manifest is well formed");
    let hardware = cpu_snapshot(4 * GIB, GIB);

    assert!(
        matches!(
            admit(&manifest, catalog, &hardware, None),
            Err(AdmissionError::LicenseAcceptanceRequired)
        ),
        "a private-use grant needs an acceptance record whatever the flag says"
    );

    let region_only = LicenseAcceptance {
        catalog_id: manifest.id.clone(),
        license_text_sha256: manifest.license.text_sha256.clone(),
        accepted_at: accepted_at(),
        declaration: LicenseDeclaration::RegionApplicable,
    };
    assert!(matches!(
        admit(&manifest, catalog, &hardware, Some(&region_only)),
        Err(AdmissionError::PrivateUseDeclarationRequired)
    ));

    let private_use = LicenseAcceptance {
        catalog_id: manifest.id.clone(),
        license_text_sha256: manifest.license.text_sha256.clone(),
        accepted_at: accepted_at(),
        declaration: LicenseDeclaration::PrivateUse,
    };
    admit(&manifest, catalog, &hardware, Some(&private_use))
        .expect("the private-use declaration still admits the detector");
}

#[test]
fn translate_template_digest_must_match_the_reviewed_bytes() {
    let mut forged = entry("qwen3-8b-q4_k_m");
    forged.chat_template.sha256 = Some(zero_digest());
    assert!(matches!(
        reject(forged),
        ManifestError::TemplateDigestMismatch(_)
    ));

    let mut unknown = entry("qwen3-8b-q4_k_m");
    unknown.chat_template.template_id = Some("some-other-template".into());
    assert!(matches!(
        reject(unknown),
        ManifestError::TemplateDigestMismatch(_)
    ));

    // `embedded_verified` is only verified when the model carries the reviewed
    // template for that id, which is exactly the bundled digest.
    let mut embedded = entry("qwen3-8b-q4_k_m");
    embedded.chat_template.mode = TemplateMode::EmbeddedVerified;
    with_entry(embedded).expect("an embedded copy of the reviewed template is accepted");

    let mut embedded_forged = entry("qwen3-8b-q4_k_m");
    embedded_forged.chat_template.mode = TemplateMode::EmbeddedVerified;
    embedded_forged.chat_template.sha256 = Some(zero_digest());
    assert!(matches!(
        reject(embedded_forged),
        ManifestError::TemplateDigestMismatch(_)
    ));
}

#[test]
fn the_embedded_template_registry_matches_the_checked_in_files() {
    use std::collections::BTreeMap;
    use transly_runtime::catalog::templates;

    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../catalog/templates");
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for entry in std::fs::read_dir(&directory).expect("templates directory") {
        let path = entry.expect("directory entry").path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("jinja") {
            continue;
        }
        let id = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .expect("utf-8 stem")
            .to_string();
        files.insert(id, std::fs::read(&path).expect("template bytes"));
    }
    assert!(!files.is_empty());

    let registered: Vec<&str> = templates::ids().collect();
    let expected: Vec<&str> = files.keys().map(String::as_str).collect();
    assert_eq!(registered, expected);

    for (id, bytes) in &files {
        assert_eq!(templates::bytes(id), Some(bytes.as_slice()), "{id} bytes");
        assert_eq!(templates::digest(id), Some(raw_sha256(bytes)), "{id} digest");
    }
}

fn raw_sha256(bytes: &[u8]) -> Digest {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(bytes);
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    Digest::of_hex(&hex).expect("digest")
}

#[test]
fn acceptance_receipts_require_a_utc_timestamp() {
    let manifest = entry("hunyuan-mt-7b-q4_k_m");
    let digest = manifest
        .license
        .text_sha256
        .as_str()
        .trim_start_matches("sha256:");

    let missing = format!(
        r#"{{"catalog_id":"{}","license_text_sha256":"{digest}","declaration":"region_applicable"}}"#,
        manifest.id
    );
    assert!(
        serde_json::from_str::<LicenseAcceptance>(&missing).is_err(),
        "an acceptance without accepted_at is not a receipt"
    );

    let local_offset = format!(
        r#"{{"catalog_id":"{}","license_text_sha256":"{digest}","accepted_at":"2026-12-05T02:00:00.000+02:00","declaration":"region_applicable"}}"#,
        manifest.id
    );
    assert!(
        serde_json::from_str::<LicenseAcceptance>(&local_offset).is_err(),
        "accepted_at is UTC, not a local offset"
    );

    let utc = format!(
        r#"{{"catalog_id":"{}","license_text_sha256":"{digest}","accepted_at":"2026-12-05T00:00:00.000Z","declaration":"region_applicable"}}"#,
        manifest.id
    );
    let acceptance: LicenseAcceptance =
        serde_json::from_str(&utc).expect("a UTC acceptance deserializes");
    assert_eq!(acceptance.accepted_at, accepted_at());
    let round_trip = serde_json::to_value(&acceptance).expect("acceptance serializes");
    assert_eq!(
        round_trip.get("accepted_at").and_then(|value| value.as_str()),
        Some("2026-12-05T00:00:00.000Z")
    );
}

#[test]
fn ascii_case_fold_collisions_are_rejected() {
    let mut manifest = entry("qwen3-8b-q4_k_m");
    let mut member = manifest
        .files
        .iter()
        .find(|member| member.path == "LICENSE")
        .expect("license member")
        .clone();
    member.path = "license".into();
    manifest.files.push(member);
    assert!(matches!(
        reject(manifest),
        ManifestError::CaseFoldDuplicate { .. }
    ));
}
