// Copyright (c) 2026 Just a Nerd
// SPDX-License-Identifier: Apache-2.0

//! No reload carries state.
//!
//! Plugins that declare `lifecycle.hot_reload = "live"` are reloaded
//! as their `lifecycle.mode` says: an in-process plugin that counts
//! its `prepare_for_live_reload` and `load_with_state` calls sees
//! neither on a `reactive-only` or `frozen` reload, and the
//! out-of-process echo plugin, `reload-cleanable`, is unloaded and
//! admitted again with no live-reload happening on the bus.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use evo::admin::AdminLedger;
use evo::admission::AdmissionEngine;
use evo::catalogue::Catalogue;
use evo::config::PluginsSecurityConfig;
use evo::custody::CustodyLedger;
use evo::happenings::{Happening, HappeningBus};
use evo::persistence::MemoryPersistenceStore;
use evo::relations::RelationGraph;
use evo::state::StewardState;
use evo::subjects::SubjectRegistry;
use evo_plugin_sdk::contract::{
    BuildInfo, HealthReport, LoadContext, Plugin, PluginDescription,
    PluginError, PluginIdentity, Request, Respondent, Response,
    RuntimeCapabilities, StateBlob,
};
use evo_plugin_sdk::Manifest;

const CARRIER: &str = "org.test.carrier";
const ECHO: &str = "org.evo.example.echo";
const ECHO_WIRE_BIN: &str = env!("CARGO_BIN_EXE_echo-wire");

#[derive(Default)]
struct Calls {
    prepare: AtomicUsize,
    load_with_state: AtomicUsize,
}

/// An in-process respondent that would hand state across a live
/// reload, and counts every attempt to make it.
struct Carrier {
    calls: Arc<Calls>,
}

impl Plugin for Carrier {
    fn describe(&self) -> impl Future<Output = PluginDescription> + Send + '_ {
        async move {
            PluginDescription {
                identity: PluginIdentity {
                    name: CARRIER.to_string(),
                    version: semver::Version::new(0, 1, 0),
                    contract: 1,
                },
                runtime_capabilities: RuntimeCapabilities {
                    request_types: vec!["carry".to_string()],
                    course_correct_verbs: vec![],
                    accepts_custody: false,
                    flags: Default::default(),
                },
                build_info: BuildInfo {
                    plugin_build: "test".to_string(),
                    sdk_version: evo_plugin_sdk::VERSION.to_string(),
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

    fn prepare_for_live_reload(
        &self,
    ) -> impl Future<Output = Result<Option<StateBlob>, PluginError>> + Send + '_
    {
        self.calls.prepare.fetch_add(1, Ordering::SeqCst);
        async move {
            Ok(Some(StateBlob {
                schema_version: 1,
                payload: b"state".to_vec(),
            }))
        }
    }

    fn load_with_state<'a>(
        &'a mut self,
        _ctx: &'a LoadContext,
        _blob: Option<StateBlob>,
    ) -> impl Future<Output = Result<(), PluginError>> + Send + 'a {
        self.calls.load_with_state.fetch_add(1, Ordering::SeqCst);
        async move { Ok(()) }
    }
}

impl Respondent for Carrier {
    fn handle_request<'a>(
        &'a self,
        req: &'a Request,
    ) -> impl Future<Output = Result<Response, PluginError>> + Send + 'a {
        async move { Ok(Response::for_request(req, req.payload.clone())) }
    }
}

const CATALOGUE: &str = r#"
schema_version = 1

[[racks]]
name = "example"
family = "domain"
charter = "example rack for integration tests"

[[racks.shelves]]
name = "echo"
shape = 1
description = "echo plugin shelf"

[[racks.shelves]]
name = "carrier"
shape = 1
description = "carrier plugin shelf"
"#;

fn engine(root: &Path) -> AdmissionEngine {
    let state = StewardState::builder()
        .catalogue(Arc::new(Catalogue::from_toml(CATALOGUE).unwrap()))
        .subjects(Arc::new(SubjectRegistry::new()))
        .relations(Arc::new(RelationGraph::new()))
        .custody(Arc::new(CustodyLedger::new()))
        .bus(Arc::new(HappeningBus::new()))
        .admin(Arc::new(AdminLedger::new()))
        .persistence(Arc::new(MemoryPersistenceStore::new()))
        .claimant_issuer(Arc::new(evo::claimant::ClaimantTokenIssuer::new(
            "no-live-reload",
        )))
        .build()
        .unwrap();
    let runtime = root.join("run");
    std::fs::create_dir_all(&runtime).unwrap();
    AdmissionEngine::new(
        state,
        root.join("plugins"),
        PathBuf::new(),
        None,
        PluginsSecurityConfig::default(),
    )
    .with_plugin_runtime_dir(runtime)
}

fn carrier_manifest(mode: &str) -> Manifest {
    Manifest::from_toml(&format!(
        r#"
[plugin]
name = "{CARRIER}"
version = "0.1.0"
contract = 1

[target]
shelf = "example.carrier"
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
outbound_network = false
filesystem_scopes = []

[resources]
max_memory_mb = 16
max_cpu_percent = 1

[lifecycle]
hot_reload = "live"
mode = "{mode}"

[capabilities.respondent]
request_types = ["carry"]
response_budget_ms = 1000
"#
    ))
    .unwrap()
}

fn write_echo_bundle(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("manifest.toml"),
        format!(
            r#"
[plugin]
name = "{ECHO}"
version = "0.1.1"
contract = 1

[target]
shelf = "example.echo"
shape = 1

[kind]
instance = "singleton"
interaction = "respondent"

[transport]
type = "out-of-process"
exec = "{ECHO_WIRE_BIN}"

[trust]
class = "platform"

[prerequisites]
evo_min_version = "0.1.0"
os_family = "any"
outbound_network = false
filesystem_scopes = []

[resources]
max_memory_mb = 16
max_cpu_percent = 1

[lifecycle]
hot_reload = "live"
mode = "reload-cleanable"

[capabilities.respondent]
request_types = ["echo"]
response_budget_ms = 1000
"#
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("privileges.yaml"),
        format!(
            r#"schema_version: "1.0"
plugin: {ECHO}
owner: evo-framework-core
isolation: oop
has_os_dependencies: false
capability_intent: []
required_binaries: []
required_kernel_modules: []
required_system_services: []
verification:
  commands: ["true"]
  expected: ["fixture: parity gate reads empty required_* vectors"]
host_provisioning: {{}}
"#
        ),
    )
    .unwrap();
}

fn is_live_reload(h: &Happening) -> bool {
    matches!(
        h,
        Happening::PluginLiveReloadStarted { .. }
            | Happening::PluginLiveReloadCompleted { .. }
            | Happening::PluginLiveReloadFailed { .. }
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_live_declaring_plugin_hands_no_state_across_a_reload() {
    for (mode, reloads) in [("reactive-only", true), ("frozen", false)] {
        let root = tempfile::tempdir().unwrap();
        let mut engine = engine(root.path());
        let calls = Arc::new(Calls::default());
        engine
            .admit_singleton_respondent(
                Carrier {
                    calls: Arc::clone(&calls),
                },
                carrier_manifest(mode),
            )
            .await
            .expect("admit the carrier");

        let outcome = engine.reload_plugin(CARRIER).await;
        assert_eq!(outcome.is_ok(), reloads, "{mode}: {outcome:?}");
        assert_eq!(calls.prepare.load(Ordering::SeqCst), 0, "{mode}");
        assert_eq!(calls.load_with_state.load(Ordering::SeqCst), 0, "{mode}");
        engine.shutdown().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reload_cleanable_reload_emits_no_live_reload_happening() {
    let root = tempfile::tempdir().unwrap();
    let bundle = root.path().join("bundle");
    write_echo_bundle(&bundle);
    let mut engine = engine(root.path());
    engine
        .admit_out_of_process_from_directory(&bundle, &root.path().join("run"))
        .await
        .expect("admit the echo plugin");
    let mut bus = engine.happening_bus().subscribe();

    engine
        .reload_plugin(ECHO)
        .await
        .expect("reload the echo plugin");
    assert!(engine.router().contains_plugin(ECHO));

    // The dispatch happening is emitted from a spawned task.
    let mut dispatched = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), bus.recv()).await
        {
            Ok(Ok(h)) => {
                assert!(!is_live_reload(&h), "unexpected {h:?}");
                if let Happening::PluginReloadDispatched { outcome, .. } = &h {
                    assert_eq!(outcome, "teardown_and_readmit_started");
                    dispatched = true;
                }
            }
            Ok(Err(e)) => panic!("happening bus: {e}"),
            Err(_) if dispatched => break,
            Err(_) => {}
        }
    }
    assert!(dispatched, "the reload reports its dispatch");
    engine.shutdown().await.unwrap();
}
