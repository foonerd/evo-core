// Copyright (c) 2026 Just a Nerd
// SPDX-License-Identifier: BUSL-1.1

//! A plugin's refusal reaches the operator WebSocket with its reason.
//!
//! A plugin answers a verb with `PluginError::Permanent`, as a backup
//! import does for a file it cannot read. Over REST the client gets
//! the framework's error envelope whole. Over the WebSocket the
//! response frame carries one message string, which a surface paints:
//! it holds the refusal's status and then the plugin's own message.
//!
//! Everything goes through a public path: the HTTPS listener
//! `maybe_boot_https` mounts, with a bearer minted on the steward's
//! Unix socket.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use evo::admin::AdminLedger;
use evo::admission::AdmissionEngine;
use evo::catalogue::Catalogue;
use evo::client_acl::{ClientAcl, StewardIdentity};
use evo::config::PluginsSecurityConfig;
use evo::custody::CustodyLedger;
use evo::happenings::HappeningBus;
use evo::household_protection::HouseholdProtectionRuntime;
use evo::persistence::MemoryPersistenceStore;
use evo::projections::ProjectionEngine;
use evo::relations::RelationGraph;
use evo::resolution::ResolutionLedger;
use evo::server::Server;
use evo::state::StewardState;
use evo::subjects::SubjectRegistry;
use evo::{maybe_boot_https, LanPrivilege};
use evo_plugin_sdk::contract::{
    BuildInfo, HealthReport, LoadContext, Plugin, PluginDescription,
    PluginError, PluginIdentity, Request, Respondent, Response,
    RuntimeCapabilities,
};
use evo_plugin_sdk::Manifest;
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async_tls_with_config, Connector};

const PLUGIN: &str = "org.test.desk.importer";
const SHELF: &str = "desk.importer";
const IMPORT: &str = "import";
const REASON: &str = "backup schema 9 is newer than this device reads";

const CATALOGUE_TOML: &str = r#"
schema_version = 1

[[racks]]
name = "desk"
family = "domain"
charter = "One-shelf rack for the WS refusal pin."

[[racks.shelves]]
name = "importer"
shape = 1
description = "Refuses every import."
"#;

fn manifest() -> Manifest {
    Manifest::from_toml(&format!(
        r#"
[plugin]
name = "{PLUGIN}"
version = "0.1.0"
contract = 1

[target]
shelf = "{SHELF}"
shape = 1

[kind]
instance = "singleton"
interaction = "respondent"

[transport]
type = "in-process"
exec = "<compiled-in>"

[trust]
class = "platform"

[prerequisites]
evo_min_version = "0.1.0"
os_family = "any"

[resources]
max_memory_mb = 16
max_cpu_percent = 1

[lifecycle]
hot_reload = "restart"

[capabilities.respondent]
request_types = ["{IMPORT}"]
response_budget_ms = 30000
"#
    ))
    .expect("importer manifest must parse")
}

/// Refuses every import, as a plugin refuses a file it cannot read.
struct Importer;

impl Plugin for Importer {
    fn describe(&self) -> impl Future<Output = PluginDescription> + Send + '_ {
        async move {
            PluginDescription {
                identity: PluginIdentity {
                    name: PLUGIN.to_string(),
                    version: semver::Version::new(0, 1, 0),
                    contract: 1,
                },
                runtime_capabilities: RuntimeCapabilities {
                    request_types: vec![IMPORT.to_string()],
                    course_correct_verbs: vec![],
                    accepts_custody: false,
                    flags: Default::default(),
                },
                build_info: BuildInfo {
                    plugin_build: "test".into(),
                    sdk_version: "0.1.0".into(),
                    rustc_version: None,
                    built_at: None,
                },
            }
        }
    }

    fn load<'a>(
        &'a mut self,
        _ctx: &'a LoadContext,
    ) -> impl Future<Output = Result<(), PluginError>> + Send + 'a {
        async move { Ok(()) }
    }

    fn unload(
        &mut self,
    ) -> impl Future<Output = Result<(), PluginError>> + Send + '_ {
        async move { Ok(()) }
    }

    fn health_check(&self) -> impl Future<Output = HealthReport> + Send + '_ {
        async move { HealthReport::healthy() }
    }
}

impl Respondent for Importer {
    fn handle_request<'a>(
        &'a self,
        _req: &'a Request,
    ) -> impl Future<Output = Result<Response, PluginError>> + Send + 'a {
        async move { Err(PluginError::Permanent(REASON.to_string())) }
    }
}

struct Booted {
    addr: std::net::SocketAddr,
    ca_pem: String,
    socket_path: PathBuf,
    _handles: evo::https_boot::HttpsBootHandles,
    _shutdown: tokio::sync::oneshot::Sender<()>,
}

async fn boot(dir: &Path) -> Booted {
    let parent = dir.to_path_buf();
    let socket_path = parent.join("evo.sock");
    let state = StewardState::builder()
        .catalogue(Arc::new(
            Catalogue::from_toml(CATALOGUE_TOML).expect("catalogue"),
        ))
        .subjects(Arc::new(SubjectRegistry::new()))
        .relations(Arc::new(RelationGraph::new()))
        .custody(Arc::new(CustodyLedger::new()))
        .bus(Arc::new(HappeningBus::new()))
        .admin(Arc::new(AdminLedger::new()))
        .persistence(Arc::new(MemoryPersistenceStore::new()))
        .claimant_issuer(Arc::new(evo::claimant::ClaimantTokenIssuer::new(
            "ws-refusal-message",
        )))
        .build()
        .expect("steward state");
    let mut engine = AdmissionEngine::new(
        Arc::clone(&state),
        parent.join("data-root"),
        PathBuf::new(),
        None,
        PluginsSecurityConfig::default(),
    );
    engine
        .admit_singleton_respondent(Importer, manifest())
        .await
        .expect("admit the importer");
    let projections = Arc::new(ProjectionEngine::new(
        Arc::clone(&state.subjects),
        Arc::clone(&state.relations),
    ));
    let household = Arc::new(HouseholdProtectionRuntime::load(
        parent.clone(),
        None,
        evo::https_boot::operator_bootstrap_capability_set(),
    ));
    let server = Arc::new(
        Server::with_acl(
            socket_path.clone(),
            Arc::clone(engine.router()),
            Arc::clone(&state),
            projections,
            Arc::new(ClientAcl::default()),
            StewardIdentity::current(),
            Arc::new(ResolutionLedger::new()),
            evo::catalogue::CatalogueSource::Configured,
            evo::time_trust::new_shared(),
            evo::time_trust::new_shared_last_step(),
            false,
        )
        .with_household_protection(household)
        .with_auth(
            None,
            Arc::new(evo::auth::AuthSessionStore::with_defaults()),
        ),
    );

    std::env::set_var("EVO_HTTPS_LISTEN_ADDR", "127.0.0.1:0");
    std::env::set_var("EVO_HTTPS_STATE_DIR", &parent);
    std::env::remove_var("EVO_AUTH_TIER");
    let handles = maybe_boot_https(
        Arc::clone(&server),
        &parent.join("persistence.sqlite"),
        None,
        None,
        LanPrivilege::default(),
        None,
    )
    .await
    .expect("maybe_boot_https Ok")
    .expect("HTTPS listener mounted");
    // What `run()` does after the HTTPS boot.
    let _ = state.bearer_token_issuer.set(Arc::clone(&handles.issuer));
    let _ = state
        .credential_store
        .set(Arc::clone(&handles.credential_store));
    let _ = state
        .revocation_list
        .set(Arc::clone(&handles.revocation_list));
    let _ = state.https_dir.set(handles.https_dir.clone());

    let (shutdown, rx) = tokio::sync::oneshot::channel::<()>();
    let unix = Arc::clone(&server);
    tokio::spawn(async move {
        let _ = unix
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

    let ca_pem =
        std::fs::read_to_string(parent.join("https").join("ca.crt")).unwrap();
    Booted {
        addr: handles.server.local_addr,
        ca_pem,
        socket_path,
        _handles: handles,
        _shutdown: shutdown,
    }
}

async fn unix_ask(stream: &mut UnixStream, req: Value) -> Value {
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

/// A bearer minted on the local socket that may dispatch the verb.
async fn bearer(booted: &Booted) -> String {
    let mut stream = UnixStream::connect(&booted.socket_path).await.unwrap();
    let granted = unix_ask(
        &mut stream,
        json!({"op": "negotiate", "capabilities": ["plugins_admin"]}),
    )
    .await;
    assert_eq!(granted["granted"], json!(["plugins_admin"]), "{granted}");
    let minted = unix_ask(
        &mut stream,
        json!({
            "op": "mint_bearer_token",
            "reason": "ws refusal pin",
            "capabilities": ["request", "plugins"],
        }),
    )
    .await;
    minted["token"]
        .as_str()
        .unwrap_or_else(|| panic!("{minted}"))
        .to_string()
}

/// Ask `import` over the operator WebSocket; return the outcome.
async fn ask_over_ws(booted: &Booted, bearer: &str) -> Value {
    use base64::engine::general_purpose::STANDARD as B64;
    use base64::Engine as _;
    evo_runtime_http::install_crypto_provider();
    let mut req = format!("wss://{}/api/v1/ws", booted.addr)
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {bearer}")).unwrap(),
    );
    let mut roots = rustls::RootCertStore::empty();
    let mut reader = std::io::Cursor::new(booted.ca_pem.as_bytes());
    for cert in rustls_pemfile::certs(&mut reader) {
        roots.add(cert.unwrap()).unwrap();
    }
    let cfg = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let (mut ws, _) = connect_async_tls_with_config(
        req,
        None,
        false,
        Some(Connector::Rustls(Arc::new(cfg))),
    )
    .await
    .expect("WS open");
    let frame = json!({
        "frame_type": "request",
        "request_id": 1,
        "op": "request",
        "payload": {
            "shelf": SHELF,
            "request_type": IMPORT,
            "payload_b64": B64.encode(b"{}"),
        },
    });
    ws.send(Message::Text(frame.to_string()))
        .await
        .expect("WS send");
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("WS answer in time")
            .expect("WS open")
            .expect("WS frame");
        let Message::Text(text) = msg else { continue };
        let v: Value = serde_json::from_str(&text).expect("WS JSON");
        if v["response_to"] == json!(1) {
            return v["outcome"].clone();
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plugins_permanent_refusal_reaches_the_ws_frame_with_its_reason() {
    let dir = tempfile::tempdir().unwrap();
    let booted = boot(dir.path()).await;
    let bearer = bearer(&booted).await;

    let outcome = ask_over_ws(&booted, &bearer).await;
    assert_eq!(outcome["outcome"], "err", "{outcome}");
    assert_eq!(outcome["code"], "refused", "{outcome}");
    let message = outcome["message"].as_str().unwrap_or_default();
    assert!(message.starts_with("refused: 4"), "{outcome}");
    assert!(message.ends_with(REASON), "{outcome}");
}
