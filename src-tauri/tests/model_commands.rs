//! T08 command-surface acceptance (`docs/design/16-model-manager.md` §9, §10).
//!
//! These tests drive the real command functions, the real `ModelManager` and a
//! real loopback HTTP server. They prove three things the runtime tests cannot:
//!
//! * closing the settings surface never pauses or cancels a download, while
//!   application exit pauses it and the next launch resumes from the partial;
//! * license acceptances are persisted with `accepted_at`, and a changed text
//!   digest makes the stored acceptance unusable across a restart;
//! * removing a managed model moves only the managed tree to trash and leaves
//!   the user's imported source files untouched.
//!
//! No test downloads a real weight or enables a GPU.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use sha2::{Digest as _, Sha256};
use tempfile::TempDir;
use uuid::Uuid;

use transly_app::model_operations::{
    authorize_picked_files, models_accept_license, models_cleanup, models_cleanup_plan,
    models_download, models_import_commit, models_import_offline_inspect, models_migrate_root,
    models_pause, models_remove, models_remove_plan, models_resume, AcceptLicenseRequest,
    AssetArgs, CleanupPlanArgs, DownloadArgs, HardwareRequest, ImportCommitRequest, MigrateRootArgs,
    ModelOperations, OfflineInspectRequest, OperationArgs, ResumeArgs, TokenArgs,
};
use transly_core::Id;
use transly_runtime::catalog::{
    aggregate_hex, Arch, Backend, Catalog, ChatTemplate, Digest, FileKind, FileMember, Format,
    HardwareRequirement, License, LicenseDeclaration, Manifest, Origin, OriginKind, Os, Provenance,
    Quant, Role, RuntimeKind, TemplateMode, Thinking,
};

use transly_runtime::model_install::{
    CleanupScope, FreeSpaceProbe, HttpClient, ManagerConfig, ModelError, ModelManager, NoStructureCheck,
    OperationPhase, OperationSnapshot, RetryPolicy,
};
use transly_store::assets::FileGrants;
use transly_store::Database;

// ---------------------------------------------------------------------------
// Loopback server: real sockets, real Range handling, optional per-chunk delay.
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Route {
    body: Vec<u8>,
    delay: Duration,
}

struct Server {
    address: SocketAddr,
    routes: Arc<Mutex<BTreeMap<String, Route>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        listener.set_nonblocking(true).expect("nonblocking");
        let routes = Arc::new(Mutex::new(BTreeMap::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let loop_routes = routes.clone();
        let loop_stop = stop.clone();
        let handle = std::thread::spawn(move || {
            while !loop_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let routes = loop_routes.clone();
                        std::thread::spawn(move || serve(stream, routes));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            address,
            routes,
            stop,
            handle: Some(handle),
        }
    }

    fn route(&self, path: &str, body: Vec<u8>, delay: Duration) {
        self.routes
            .lock()
            .expect("routes")
            .insert(path.to_owned(), Route { body, delay });
    }

    fn client(&self) -> HttpClient {
        HttpClient::loopback_test_seam(BTreeMap::from([(
            "huggingface.co".to_owned(),
            self.address,
        )]))
        .expect("loopback client")
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve(mut stream: TcpStream, routes: Arc<Mutex<BTreeMap<String, Route>>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
                if buffer.len() > 64 * 1024 {
                    return;
                }
            }
            Err(_) => return,
        }
    }
    let text = String::from_utf8_lossy(&buffer);
    let mut lines = text.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_string();
    let mut headers = BTreeMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let route = match routes.lock().expect("routes").get(&path).cloned() {
        Some(route) => route,
        None => {
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            return;
        }
    };
    let total = route.body.len() as u64;
    let etag = "\"v1\"";
    let mut status = 200u16;
    let mut content_range: Option<String> = None;
    let mut body = route.body.clone();
    if let Some(spec) = headers.get("range") {
        if let Some(start) = spec
            .strip_prefix("bytes=")
            .and_then(|value| value.trim_end_matches('-').parse::<u64>().ok())
        {
            let if_range_ok = headers
                .get("if-range")
                .map(|value| value == etag)
                .unwrap_or(true);
            if start >= total {
                let _ = stream.write_all(
                    format!(
                        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\n\
                         ETag: {etag}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .as_bytes(),
                );
                return;
            }
            if if_range_ok {
                status = 206;
                content_range = Some(format!("bytes {start}-{}/{total}", total - 1));
                body = route.body[start as usize..].to_vec();
            }
        }
    }
    let mut head = format!(
        "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nETag: {etag}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(range) = &content_range {
        head.push_str(&format!("Content-Range: {range}\r\n"));
    }
    head.push_str("\r\n");
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    for chunk in body.chunks(8192) {
        if stream.write_all(chunk).is_err() {
            return;
        }
        if !route.delay.is_zero() {
            std::thread::sleep(route.delay);
        }
    }
    let _ = stream.flush();
}

// ---------------------------------------------------------------------------
// Catalog and manager fixtures.
// ---------------------------------------------------------------------------

const GIB: u64 = 1 << 30;
const PINNED: &str = "bc640142c66e1fdd12af0bd68f40445458f3869b";

fn sha256(bytes: &[u8]) -> Digest {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Digest::of_hex(&hex).expect("digest")
}

fn member(path: &str, bytes: &[u8], kind: FileKind) -> FileMember {
    FileMember {
        path: path.to_owned(),
        kind,
        sha256: sha256(bytes),
        size_bytes: bytes.len() as u64,
        shard_index: 1,
        shard_count: 1,
        sources: vec![format!("https://huggingface.co/fixture/model/resolve/{PINNED}/{path}")],
    }
}

/// A member of a local offline package: no remote source is allowed.
fn local_member(path: &str, bytes: &[u8], kind: FileKind) -> FileMember {
    FileMember {
        sources: Vec::new(),
        ..member(path, bytes, kind)
    }
}

/// The bundled Qwen entry with synthetic members served by the test server.
fn download_manifest(weights: &[u8], license: &[u8], requires_acceptance: bool) -> Manifest {
    let mut manifest = Catalog::embedded()
        .expect("catalog")
        .get("qwen3-4b-q4_k_m")
        .expect("entry")
        .clone();
    manifest.files = vec![
        member("model.gguf", weights, FileKind::Weights),
        member("LICENSE", license, FileKind::License),
    ];
    manifest.size_bytes = manifest.files.iter().map(|file| file.size_bytes).sum();
    manifest.aggregate_sha256 =
        Digest::of_hex(&aggregate_hex(&manifest.files)).expect("aggregate");
    manifest.entrypoint = "model.gguf".to_owned();
    manifest.license.text_path = "LICENSE".to_owned();
    manifest.license.text_sha256 = sha256(license);
    manifest.license.requires_acceptance = requires_acceptance;
    manifest.license.weights_id = "Apache-2.0".to_owned();
    manifest.license.code_id = "Apache-2.0".to_owned();
    manifest.license.restrictions.clear();
    manifest.dependencies.clear();
    manifest.origin.provenance = Provenance::Catalog;
    manifest.validate().expect("synthetic manifest validates");
    manifest
}

fn catalog_for(manifest: &Manifest) -> Arc<Catalog> {
    Arc::new(
        Catalog::from_json(&serde_json::to_string(&vec![manifest.clone()]).expect("json"))
            .expect("catalog"),
    )
}

struct FixedSpace(u64);

impl FreeSpaceProbe for FixedSpace {
    fn available(&self, _root: &Path) -> Result<u64, ModelError> {
        Ok(self.0)
    }
}

fn short_retry() -> RetryPolicy {
    RetryPolicy {
        max_retries: 1,
        backoffs: [
            Duration::from_millis(10),
            Duration::from_millis(10),
            Duration::from_millis(10),
        ],
        max_retry_after: Duration::from_secs(1),
    }
}

fn manager(root: &Path, catalog: Arc<Catalog>, client: HttpClient) -> Arc<ModelManager> {
    let config = ManagerConfig::new(client, Arc::new(NoStructureCheck))
        .with_space(Arc::new(FixedSpace(u64::MAX / 2)))
        .with_retry(short_retry());
    Arc::new(ModelManager::new(root, catalog, config).expect("manager"))
}

fn hardware() -> HardwareRequest {
    HardwareRequest {
        os: Os::Macos,
        arch: Arch::Aarch64,
        physical_ram_bytes: 16 * GIB,
        available_ram_bytes: 8 * GIB,
        cpu_features: Vec::new(),
        device_budget_bytes: BTreeMap::new(),
    }
}

fn download_args(manifest: &Manifest, intent: &str) -> DownloadArgs {
    DownloadArgs {
        catalog_id: manifest.id.clone(),
        source_id: None,
        intent_key: intent.to_owned(),
        hardware: Some(hardware()),
        license_text_sha256: None,
        declaration: None,
    }
}

fn wait_for<F>(
    manager: &ModelManager,
    operation_id: Uuid,
    predicate: F,
    timeout: Duration,
) -> OperationSnapshot
where
    F: Fn(&OperationSnapshot) -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        let snapshot = manager
            .operation(operation_id)
            .unwrap_or_else(|| panic!("operation {operation_id} exists"));
        if predicate(&snapshot) {
            return snapshot;
        }
        // A failed or cancelled operation never advances on its own, so the
        // assertion has already decided; waiting out the budget only hides it.
        if matches!(
            snapshot.phase,
            OperationPhase::Failed | OperationPhase::Cancelled
        ) {
            panic!(
                "operation stopped in phase {:?} ({:?})",
                snapshot.phase, snapshot.error
            );
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out in phase {:?} ({:?})",
                snapshot.phase, snapshot.error
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn body_of(size: usize, seed: u8) -> Vec<u8> {
    (0..size)
        .map(|index| (index as u8).wrapping_mul(29).wrapping_add(seed))
        .collect()
}

// ---------------------------------------------------------------------------
// 1. Closing settings does not cancel; app exit pauses; reopen resumes.
// ---------------------------------------------------------------------------

#[test]
fn closing_settings_never_cancels_a_download_and_app_exit_pauses_it() {
    // 2 MiB at 8 KiB per 5 ms is more than a second of transfer: closing the
    // surface and shutting the app down can never outlast it, even when the
    // test thread is starved by parallel work.
    let weights = body_of(2 * 1024 * 1024, 11);
    let license = b"Apache License 2.0".to_vec();
    let manifest = download_manifest(&weights, &license, false);
    let server = Server::start();
    server.route(
        "/fixture/model/resolve/bc640142c66e1fdd12af0bd68f40445458f3869b/model.gguf",
        weights.clone(),
        Duration::from_millis(5),
    );
    server.route("/fixture/model/resolve/bc640142c66e1fdd12af0bd68f40445458f3869b/LICENSE", license.clone(), Duration::ZERO);
    let root = TempDir::new().expect("root");
    let data = TempDir::new().expect("data");
    let first_run = manager(root.path(), catalog_for(&manifest), server.client());
    let grants = Arc::new(FileGrants::new());

    let settings = ModelOperations::new(first_run.clone(), grants.clone());
    let started = models_download(
        &settings,
        &Database::open(data.path()).expect("db"),
        download_args(&manifest, "settings-close"),
    )
    .expect("download starts");
    let before = wait_for(
        &first_run,
        started.operation_id,
        |snapshot| snapshot.phase == OperationPhase::Downloading && snapshot.bytes_done > 0,
        Duration::from_secs(10),
    )
    .bytes_done;

    // Closing the surface must leave the transfer alone. Under parallel load a
    // fixed sleep can outlive a short transfer, so wait on evidence instead of
    // on the clock: either bytes advanced or the operation already finished.
    drop(settings);
    let reopened = ModelOperations::new(first_run.clone(), grants.clone());
    let after = wait_for(
        &first_run,
        started.operation_id,
        |snapshot| snapshot.bytes_done > before || !snapshot.phase.is_active(),
        Duration::from_secs(10),
    );
    assert!(
        matches!(
            after.phase,
            OperationPhase::Downloading | OperationPhase::Verifying | OperationPhase::Installed
        ),
        "closing the surface never pauses, cancels or fails the operation: {:?}",
        after.phase
    );
    assert!(after.bytes_done >= before, "transfer keeps running");
    assert!(reopened.manager().operations().iter().any(|snapshot| {
        snapshot.operation_id == started.operation_id
    }));

    // Application exit pauses and keeps the partial; nothing resumes by itself.
    first_run.shutdown();
    let paused = first_run.operation(started.operation_id).expect("snapshot");
    assert_eq!(paused.phase, OperationPhase::Paused);
    assert!(paused.partial_retained);
    drop(reopened);
    drop(first_run);

    let next = manager(root.path(), catalog_for(&manifest), server.client());
    let scan = next.startup_scan().expect("startup scan");
    assert!(scan
        .paused
        .iter()
        .any(|snapshot| snapshot.operation_id == started.operation_id));
    let operations = ModelOperations::new(next.clone(), grants);
    let resumed = models_resume(
        &operations,
        &Database::open(data.path()).expect("db"),
        ResumeArgs {
            operation_id: started.operation_id.to_string(),
            license_text_sha256: None,
            declaration: None,
        },
    )
    .expect("resume from the paused partial");
    let finished = wait_for(
        &next,
        resumed.operation_id,
        |snapshot| snapshot.phase == OperationPhase::Installed,
        Duration::from_secs(30),
    );
    assert!(finished.completed.is_some());
}

// ---------------------------------------------------------------------------
// 2. License acceptance persistence and invalidation on a changed text.
// ---------------------------------------------------------------------------

#[test]
fn a_persisted_acceptance_resumes_after_restart_and_a_changed_text_invalidates_it() {
    let weights = body_of(256 * 1024, 23);
    let license_a = b"Fixture license alpha.\n".to_vec();
    let license_b = b"Fixture license beta, materially different.\n".to_vec();
    let manifest_a = download_manifest(&weights, &license_a, true);
    let manifest_b = download_manifest(&weights, &license_b, true);
    assert_ne!(
        manifest_a.license.text_sha256,
        manifest_b.license.text_sha256
    );
    let server = Server::start();
    server.route(
        "/fixture/model/resolve/bc640142c66e1fdd12af0bd68f40445458f3869b/model.gguf",
        weights.clone(),
        Duration::from_millis(5),
    );
    // Both license texts are served; the digest is checked locally.
    server.route("/fixture/model/resolve/bc640142c66e1fdd12af0bd68f40445458f3869b/LICENSE", license_a.clone(), Duration::ZERO);
    let root = TempDir::new().expect("root");
    let data = TempDir::new().expect("data");
    let database = Database::open(data.path()).expect("db");
    let grants = Arc::new(FileGrants::new());

    // First launch: accept the current text, then a download without an
    // acceptance pair must be refused by the admission gate.
    let first = manager(root.path(), catalog_for(&manifest_a), server.client());
    let operations = ModelOperations::new(first.clone(), grants.clone());
    let receipt = models_accept_license(
        &operations,
        &database,
        AcceptLicenseRequest {
            catalog_id: manifest_a.id.clone(),
            license_text_sha256: manifest_a.license.text_sha256.as_str()[7..].to_owned(),
            declaration: LicenseDeclaration::RegionApplicable,
        },
    )
    .expect("acceptance recorded");
    assert_eq!(receipt.catalog_id, manifest_a.id);
    assert!(receipt.accepted_at.ends_with('Z'));
    assert_eq!(
        database
            .license_acceptance(&manifest_a.id, &manifest_a.license.text_sha256)
            .expect("read")
            .expect("persisted")
            .declaration,
        transly_store::LicenseDeclaration::RegionApplicable
    );

    let error = models_download(&operations, &database, download_args(&manifest_a, "gated"))
        .expect_err("no acceptance pair");
    assert_eq!(error.code(), "LICENSE_REQUIRED");

    let mut accepted = download_args(&manifest_a, "gated");
    accepted.license_text_sha256 = Some(manifest_a.license.text_sha256.as_str()[7..].to_owned());
    accepted.declaration = Some(LicenseDeclaration::RegionApplicable);
    let started = models_download(&operations, &database, accepted).expect("download starts");
    wait_for(
        &first,
        started.operation_id,
        |snapshot| snapshot.phase == OperationPhase::Downloading && snapshot.bytes_done > 0,
        Duration::from_secs(10),
    );
    let paused = models_pause(
        &operations,
        OperationArgs {
            operation_id: started.operation_id.to_string(),
        },
    )
    .expect("pause");
    assert_eq!(paused.phase, OperationPhase::Paused);
    first.shutdown();

    // Second launch with a changed license text. The stored acceptance is
    // bound to the old digest, so resuming must ask again.
    let second = manager(root.path(), catalog_for(&manifest_b), server.client());
    let operations_b = ModelOperations::new(second.clone(), grants.clone());
    let error = models_resume(
        &operations_b,
        &database,
        ResumeArgs {
            operation_id: started.operation_id.to_string(),
            license_text_sha256: None,
            declaration: None,
        },
    )
    .expect_err("changed text invalidates the stored acceptance");
    assert_eq!(error.code(), "LICENSE_REQUIRED");
    second.shutdown();
    drop(operations_b);
    drop(second);

    // Third launch with the original text: the persisted acceptance, including
    // its `accepted_at`, lets the paused operation resume without asking again.
    let third = manager(root.path(), catalog_for(&manifest_a), server.client());
    let operations_a = ModelOperations::new(third.clone(), grants);
    let resumed = models_resume(
        &operations_a,
        &database,
        ResumeArgs {
            operation_id: started.operation_id.to_string(),
            license_text_sha256: None,
            declaration: None,
        },
    )
    .expect("persisted acceptance resumes the operation");
    let finished = wait_for(
        &third,
        resumed.operation_id,
        |snapshot| snapshot.phase == OperationPhase::Installed,
        Duration::from_secs(30),
    );
    let completed = finished.completed.expect("completed install");
    let acceptance = completed.license_acceptance.expect("receipt acceptance");
    assert_eq!(acceptance.license_text_sha256, manifest_a.license.text_sha256);
    assert_eq!(
        acceptance.declaration,
        LicenseDeclaration::RegionApplicable
    );
}

// ---------------------------------------------------------------------------
// 3. Removing a managed model never deletes the imported source files.
// ---------------------------------------------------------------------------

fn offline_manifest() -> (Manifest, Vec<(String, Vec<u8>)>) {
    let config = br#"{"model_type":"fixture","hidden_size":8}"#.to_vec();
    let license = b"Private use fixture license.\n".to_vec();
    let mut files = vec![
        local_member("config.json", &config, FileKind::Config),
        local_member("LICENSE", &license, FileKind::License),
    ];
    files.sort_by(|left, right| left.path.cmp(&right.path));
    let size_bytes = files.iter().map(|file| file.size_bytes).sum();
    let manifest = Manifest {
        schema_version: 1,
        id: "fixture-offline".to_owned(),
        family: "Fixture OCR".to_owned(),
        role: Role::Ocr,
        origin: Origin {
            kind: OriginKind::Local,
            repo: None,
            revision: aggregate_hex(&files),
            provenance: Provenance::Catalog,
        },
        architecture: "vision-encoder-decoder".to_owned(),
        runtime: RuntimeKind::Onnxruntime,
        runtime_build: "onnxruntime-1.20.1".to_owned(),
        format: Format::Onnx,
        quant: Quant::Int8,
        aggregate_sha256: Digest::of_hex(&aggregate_hex(&files)).expect("aggregate"),
        files,
        size_bytes,
        license: License {
            code_id: "LicenseRef-CTD-PrivateUse".to_owned(),
            weights_id: "LicenseRef-CTD-PrivateUse".to_owned(),
            text_path: "LICENSE".to_owned(),
            text_sha256: sha256(&license),
            source_url: "https://example.invalid/fixture-license".to_owned(),
            requires_acceptance: true,
            restrictions: vec!["private use only".to_owned()],
        },
        minimum_hardware: vec![HardwareRequirement {
            os: Os::Macos,
            arch: Arch::Aarch64,
            backend: Backend::Cpu,
            ram_bytes: 4 * GIB,
            available_ram_bytes: 2 * GIB,
            device_budget_bytes: 0,
            ctx_limit: 0,
            cpu_features: Vec::new(),
        }],
        chat_template: ChatTemplate {
            mode: TemplateMode::None,
            template_id: None,
            sha256: None,
            thinking: Thinking::NotApplicable,
            max_context_tokens: 0,
        },
        entrypoint: "config.json".to_owned(),
        dependencies: Vec::new(),
    };
    (
        manifest,
        vec![
            ("config.json".to_owned(), config),
            ("LICENSE".to_owned(), license),
        ],
    )
}

#[test]
fn removing_a_managed_model_keeps_the_imported_source_files() {
    let (manifest, files) = offline_manifest();
    let root = TempDir::new().expect("root");
    let sources = TempDir::new().expect("sources");
    for (name, bytes) in &files {
        std::fs::write(sources.path().join(name), bytes).expect("source file");
    }
    let data = TempDir::new().expect("data");
    let database = Database::open(data.path()).expect("db");
    let client =
        HttpClient::loopback_test_seam(BTreeMap::new()).expect("client without a server");
    let manager = manager(root.path(), catalog_for(&manifest), client);
    let grants = Arc::new(FileGrants::new());
    let scope = Id::try_from(Uuid::now_v7().to_string()).expect("scope id");
    let source_root = std::fs::canonicalize(sources.path()).expect("canonical sources");
    let handles = authorize_picked_files(
        &grants,
        &scope,
        &[source_root.join("config.json"), source_root.join("LICENSE")],
    )
    .expect("grants");
    let operations = ModelOperations::new(manager.clone(), grants);

    let summary = models_import_offline_inspect(
        &operations,
        OfflineInspectRequest {
            catalog_id: manifest.id.clone(),
            scope_id: scope.as_str().to_owned(),
            handles,
        },
    )
    .expect("inspection");
    let result = models_import_commit(
        &operations,
        &database,
        ImportCommitRequest {
            inspection_id: summary.inspection_id.clone(),
            confirmed_aggregate_sha256: summary.aggregate_sha256.clone(),
            license_declaration: Some(LicenseDeclaration::PrivateUse),
            license_text_sha256: summary.license_text_sha256.clone(),
        },
    )
    .expect("import commit");
    let asset_id = result.asset_id.parse::<Uuid>().expect("asset id");
    let installed = manager.models_root().join("installed").join(asset_id.to_string());
    assert!(installed.is_dir());
    for (name, bytes) in &files {
        assert_eq!(
            std::fs::read(sources.path().join(name)).expect("source still readable"),
            *bytes
        );
    }

    let plan = models_remove_plan(
        &operations,
        &database,
        AssetArgs {
            asset_id: asset_id.to_string(),
        },
    )
    .expect("removal plan");
    let outcome = models_remove(
        &operations,
        &database,
        TokenArgs {
            confirmation_token: plan.confirmation_token,
        },
    )
    .expect("remove");
    assert!(!installed.exists(), "managed tree moved to trash");
    assert!(manager
        .models_root()
        .join("trash")
        .join(outcome.operation_id.to_string())
        .is_dir());
    for (name, bytes) in &files {
        assert_eq!(
            std::fs::read(sources.path().join(name)).expect("source survives removal"),
            *bytes,
            "removing the managed model must not touch {name}"
        );
    }

    // Explicit trash cleanup removes only the managed copy.
    let cleanup = models_cleanup_plan(
        &operations,
        CleanupPlanArgs {
            scope: CleanupScope::Trash,
        },
    )
    .expect("cleanup plan");
    models_cleanup(
        &operations,
        TokenArgs {
            confirmation_token: cleanup.confirmation_token,
        },
    )
    .expect("cleanup");
    for (name, bytes) in &files {
        assert_eq!(
            std::fs::read(sources.path().join(name)).expect("source survives cleanup"),
            *bytes
        );
    }
}

// ---------------------------------------------------------------------------
// 4. Root migration is exposed as a command and is idempotent per intent key.
// ---------------------------------------------------------------------------

#[test]
fn migrate_root_command_moves_installs_and_is_idempotent_per_intent() {
    let weights = body_of(64 * 1024, 31);
    let license = b"Apache License 2.0".to_vec();
    let manifest = download_manifest(&weights, &license, false);
    let server = Server::start();
    server.route("/fixture/model/resolve/bc640142c66e1fdd12af0bd68f40445458f3869b/model.gguf", weights.clone(), Duration::ZERO);
    server.route("/fixture/model/resolve/bc640142c66e1fdd12af0bd68f40445458f3869b/LICENSE", license.clone(), Duration::ZERO);
    let root = TempDir::new().expect("root");
    let target = TempDir::new().expect("target");
    let data = TempDir::new().expect("data");
    let database = Database::open(data.path()).expect("db");
    let manager = manager(root.path(), catalog_for(&manifest), server.client());
    let grants = Arc::new(FileGrants::new());
    let operations = ModelOperations::new(manager.clone(), grants.clone());

    let started = models_download(&operations, &database, download_args(&manifest, "migrate"))
        .expect("download");
    wait_for(
        &manager,
        started.operation_id,
        |snapshot| snapshot.phase == OperationPhase::Installed,
        Duration::from_secs(30),
    );

    let scope = Id::try_from(Uuid::now_v7().to_string()).expect("scope");
    let handle = grants
        .issue_directory(&scope, &std::fs::canonicalize(target.path()).expect("canonical target"))
        .expect("directory grant")
        .as_str()
        .to_owned();
    let args = MigrateRootArgs {
        scope_id: scope.as_str().to_owned(),
        handle,
        intent_key: "move-root".to_owned(),
    };
    let first = models_migrate_root(&operations, args.clone())
        .expect("migration");
    assert_eq!(first.models.len(), 1);
    assert_eq!(manager.models_root(), std::fs::canonicalize(target.path()).unwrap());
    let again = models_migrate_root(&operations, args)
        .expect("repeat intent returns the stored outcome");
    assert_eq!(again.operation_id, first.operation_id);
}

/// The WebView's download call carries no hardware argument (design §9:
/// `models_download(catalog_id, source_id, intent_key)`), and the client sends
/// `hardware: null`. Before this test existed the Rust struct required a
/// `HardwareRequest`, so serde rejected every click with `INVALID_ARGUMENT`
/// before an operation was created. The app now measures the host itself.
#[test]
fn a_download_without_hardware_probes_the_host_instead_of_failing_to_decode() {
    let weights = body_of(64 * 1024, 21);
    let license = b"Apache License 2.0".to_vec();
    let mut manifest = download_manifest(&weights, &license, false);
    // One row every test host satisfies: the probe measures RAM but lists no
    // devices without a staged runtime, so only a CPU row can match.
    manifest.minimum_hardware = vec![HardwareRequirement {
        os: if cfg!(target_os = "macos") { Os::Macos } else { Os::Windows },
        arch: if cfg!(target_arch = "aarch64") { Arch::Aarch64 } else { Arch::X86_64 },
        backend: Backend::Cpu,
        ram_bytes: 1,
        available_ram_bytes: 1,
        device_budget_bytes: 0,
        ctx_limit: 0,
        cpu_features: Vec::new(),
    }];
    manifest.validate().expect("synthetic manifest validates");

    let server = Server::start();
    server.route("/fixture/model/resolve/bc640142c66e1fdd12af0bd68f40445458f3869b/model.gguf", weights.clone(), Duration::ZERO);
    server.route("/fixture/model/resolve/bc640142c66e1fdd12af0bd68f40445458f3869b/LICENSE", license.clone(), Duration::ZERO);
    let root = TempDir::new().expect("root");
    let data = TempDir::new().expect("data");
    let operations = ModelOperations::new(
        manager(root.path(), catalog_for(&manifest), server.client()),
        Arc::new(FileGrants::new()),
    );

    let args: DownloadArgs = serde_json::from_value(serde_json::json!({
        "catalog_id": manifest.id,
        "source_id": null,
        "intent_key": "webview-download",
        "hardware": null,
        "license_text_sha256": null,
        "declaration": null
    }))
    .expect("hardware is optional on the command boundary");

    let started = models_download(
        &operations,
        &Database::open(data.path()).expect("db"),
        args,
    )
    .expect("the measured host satisfies the catalog row");
    assert!(!started.operation_id.is_nil());
}
