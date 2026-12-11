// Copyright (c) 2026 Just a Nerd
// SPDX-License-Identifier: BUSL-1.1

//! The plugin registry update source refuses to upgrade an admitted
//! plugin, and says so by name.
//!
//! A registry lists the admitted echo plugin at a newer version, and
//! a plugin that is not admitted. `apply_update` for the echo plugin,
//! dry run or not, is refused with `upgrade_not_supported` before the
//! source fetches anything or writes to the stage directory. The
//! other plugin's update still goes on to its fetch. The source no
//! longer declares `atomic_apply`. Everything goes through the
//! steward's local socket.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use evo::admin::AdminLedger;
use evo::admission::AdmissionEngine;
use evo::catalogue::Catalogue;
use evo::client_acl::{ClientAcl, StewardIdentity};
use evo::config::PluginsSecurityConfig;
use evo::custody::CustodyLedger;
use evo::happenings::HappeningBus;
use evo::persistence::MemoryPersistenceStore;
use evo::plugin_registry::{
    parse_manifest, PluginRegistryRuntime, RegistryRecord,
};
use evo::projections::ProjectionEngine;
use evo::relations::RelationGraph;
use evo::resolution::ResolutionLedger;
use evo::server::Server;
use evo::state::StewardState;
use evo::subjects::SubjectRegistry;
use evo::update_sources::plugin_registry::PluginRegistrySource;
use evo::updates::UpdateRegistry;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

const ECHO: &str = "org.evo.example.echo";
const NEWCOMER: &str = "org.test.registry.newcomer";
const FINGERPRINT: &str = "sha256:upgrade-refused-test";

const CATALOGUE_TOML: &str = r#"
schema_version = 1

[[racks]]
name = "example"
family = "domain"
charter = "One-shelf rack for the registry upgrade pins."

[[racks.shelves]]
name = "echo"
shape = 1
description = "echo plugin shelf"
"#;

/// A TCP listener that counts the connections made to it and closes
/// each at once, so a fetch through it fails fast and is seen.
struct CountingListener {
    port: u16,
    connections: Arc<AtomicUsize>,
}

impl CountingListener {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        let connections = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&connections);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                seen.fetch_add(1, Ordering::SeqCst);
                drop(stream);
            }
        });
        Self { port, connections }
    }

    fn url(&self, file: &str) -> String {
        format!("https://127.0.0.1:{}/{file}", self.port)
    }

    fn count(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }
}

fn registry_manifest(listener: &CountingListener) -> String {
    format!(
        r#"
[registry]
name = "Test Registry"
maintainer = "Test"
public_key_fingerprint = "{FINGERPRINT}"
schema_version = 1
generated_at = "2026-11-01T00:00:00Z"
expires_at = "2099-01-01T00:00:00Z"
manifest_url = "https://registry.invalid/plugins.toml"
signature_url = "https://registry.invalid/plugins.toml.sig"

[[plugins]]
name = "{ECHO}"
plugin_kind = "functional"
trust_class = "platform"

[[plugins.versions]]
version = "9.9.9"
url = "{echo_url}"
sha256 = "00"

[[plugins]]
name = "{NEWCOMER}"
plugin_kind = "functional"
trust_class = "platform"

[[plugins.versions]]
version = "0.1.0"
url = "{newcomer_url}"
sha256 = "00"
"#,
        echo_url = listener.url("echo-9.9.9.tar.gz"),
        newcomer_url = listener.url("newcomer-0.1.0.tar.gz"),
    )
}

struct Booted {
    socket_path: PathBuf,
    stage_dir: PathBuf,
    _shutdown: tokio::sync::oneshot::Sender<()>,
}

async fn boot(dir: &Path, listener: &CountingListener) -> Booted {
    let socket_path = dir.join("evo.sock");
    let stage_dir = dir.join("stage");
    std::fs::create_dir_all(&stage_dir).unwrap();
    let catalogue =
        Arc::new(Catalogue::from_toml(CATALOGUE_TOML).expect("catalogue"));
    let state = StewardState::builder()
        .catalogue(catalogue)
        .subjects(Arc::new(SubjectRegistry::new()))
        .relations(Arc::new(RelationGraph::new()))
        .custody(Arc::new(CustodyLedger::new()))
        .bus(Arc::new(HappeningBus::new()))
        .admin(Arc::new(AdminLedger::new()))
        .persistence(Arc::new(MemoryPersistenceStore::new()))
        .claimant_issuer(Arc::new(evo::claimant::ClaimantTokenIssuer::new(
            "registry-upgrade-refused",
        )))
        .build()
        .expect("steward state");
    let mut engine = AdmissionEngine::new(
        Arc::clone(&state),
        dir.join("data-root"),
        PathBuf::new(),
        None,
        PluginsSecurityConfig::default(),
    );
    engine
        .admit_singleton_respondent(
            evo_example_echo::EchoPlugin::new(),
            evo_example_echo::manifest(),
        )
        .await
        .expect("admit echo");
    let router = Arc::clone(engine.router());

    let registries =
        Arc::new(PluginRegistryRuntime::new(dir.join("registries")));
    registries
        .register(RegistryRecord {
            slug: "test".into(),
            manifest_url: "https://registry.invalid/plugins.toml".into(),
            signature_url: "https://registry.invalid/plugins.toml.sig".into(),
            public_key_fingerprint: FINGERPRINT.into(),
            poll_interval_secs: None,
            last_refreshed_at_ms: None,
        })
        .await
        .expect("register registry");
    let manifest = parse_manifest(&registry_manifest(listener), FINGERPRINT)
        .expect("registry manifest");
    registries
        .apply_refresh("test", manifest, 1)
        .await
        .expect("cache registry manifest");

    let updates = Arc::new(UpdateRegistry::new(Arc::clone(&state.bus)));
    updates
        .register(Arc::new(PluginRegistrySource::new(
            registries,
            Arc::clone(&router),
            stage_dir.clone(),
        )))
        .await
        .expect("register plugin registry source");

    let projections = Arc::new(ProjectionEngine::new(
        Arc::clone(&state.subjects),
        Arc::clone(&state.relations),
    ));
    // The steward's own identity, so `negotiate` grants the admin
    // names to a client running as the same user.
    let server = Server::with_acl(
        socket_path.clone(),
        router,
        state,
        projections,
        Arc::new(ClientAcl::default()),
        StewardIdentity::current(),
        Arc::new(ResolutionLedger::new()),
        evo::catalogue::CatalogueSource::Configured,
        evo::time_trust::new_shared(),
        evo::time_trust::new_shared_last_step(),
        false,
    )
    .with_update_registry(updates);
    let (shutdown, rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = server
            .run(async move {
                let _ = rx.await;
            })
            .await;
    });
    for _ in 0..200 {
        if UnixStream::connect(&socket_path).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Booted {
        socket_path,
        stage_dir,
        _shutdown: shutdown,
    }
}

async fn ask(stream: &mut UnixStream, req: Value) -> Value {
    let body = serde_json::to_vec(&req).unwrap();
    stream
        .write_all(&(body.len() as u32).to_be_bytes())
        .await
        .unwrap();
    stream.write_all(&body).await.unwrap();
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).await.unwrap();
    let mut buf = vec![0u8; u32::from_be_bytes(len) as usize];
    stream.read_exact(&mut buf).await.unwrap();
    serde_json::from_slice(&buf).unwrap()
}

async fn operator(socket_path: &Path) -> UnixStream {
    let mut stream = UnixStream::connect(socket_path).await.unwrap();
    let granted = ask(
        &mut stream,
        json!({"op": "negotiate", "capabilities": ["plugins_admin"]}),
    )
    .await;
    assert_eq!(granted["granted"], json!(["plugins_admin"]), "{granted}");
    stream
}

fn stage_entries(stage_dir: &Path) -> Vec<String> {
    std::fs::read_dir(stage_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[tokio::test]
async fn an_admitted_plugin_is_not_upgraded_and_nothing_is_fetched() {
    let dir = tempfile::tempdir().unwrap();
    let listener = CountingListener::start();
    let b = boot(dir.path(), &listener).await;
    let mut stream = operator(&b.socket_path).await;

    for dry_run in [true, false] {
        let refused = ask(
            &mut stream,
            json!({
                "op": "apply_update",
                "source_id": "plugins",
                "update_id": format!("{ECHO}@9.9.9"),
                "dry_run": dry_run,
            }),
        )
        .await;
        assert_eq!(
            refused["error"]["details"]["subclass"], "upgrade_not_supported",
            "dry_run={dry_run}: {refused}"
        );
        assert_eq!(
            refused["error"]["class"], "contract_violation",
            "dry_run={dry_run}: {refused}"
        );
    }
    assert_eq!(listener.count(), 0, "the bundle must not be fetched");
    assert_eq!(
        stage_entries(&b.stage_dir),
        Vec::<String>::new(),
        "nothing may be staged"
    );
}

#[tokio::test]
async fn a_plugin_that_is_not_admitted_still_goes_to_its_fetch() {
    let dir = tempfile::tempdir().unwrap();
    let listener = CountingListener::start();
    let b = boot(dir.path(), &listener).await;
    let mut stream = operator(&b.socket_path).await;

    let dry = ask(
        &mut stream,
        json!({
            "op": "apply_update",
            "source_id": "plugins",
            "update_id": format!("{NEWCOMER}@0.1.0"),
            "dry_run": true,
        }),
    )
    .await;
    assert_eq!(dry["update_applied"], true, "{dry}");
    assert_eq!(dry["outcome"]["dry_run"], true, "{dry}");

    // The listener speaks no TLS, so the fetch fails; it is reached.
    let applied = ask(
        &mut stream,
        json!({
            "op": "apply_update",
            "source_id": "plugins",
            "update_id": format!("{NEWCOMER}@0.1.0"),
        }),
    )
    .await;
    assert_eq!(
        applied["error"]["details"]["subclass"], "update_apply_failed",
        "{applied}"
    );
    assert!(
        listener.count() >= 1,
        "the fetch must reach the registry URL"
    );
}

#[tokio::test]
async fn the_source_does_not_declare_atomic_apply() {
    let dir = tempfile::tempdir().unwrap();
    let listener = CountingListener::start();
    let b = boot(dir.path(), &listener).await;
    let mut stream = operator(&b.socket_path).await;

    let inventory =
        ask(&mut stream, json!({"op": "list_update_inventory"})).await;
    let sources = inventory["sources"].as_array().unwrap_or_else(|| {
        panic!("{inventory}");
    });
    let plugins = sources
        .iter()
        .find(|s| s["source_id"] == "plugins")
        .unwrap_or_else(|| panic!("{inventory}"));
    assert_eq!(plugins["capabilities"]["atomic_apply"], false, "{plugins}");
    assert_eq!(
        plugins["capabilities"]["rollback_supported"], false,
        "{plugins}"
    );
}
