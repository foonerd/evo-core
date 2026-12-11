// Copyright (c) 2026 Just a Nerd
// SPDX-License-Identifier: Apache-2.0

//! Disabling or reloading one plugin on a shelf it shares removes that
//! plugin and no other.
//!
//! The `example.echo` shelf carries two respondents with disjoint
//! verbs: an in-process plugin answering `other`, admitted first, and
//! the echo plugin out of process, answering `echo`, admitted second
//! from its bundle directory. Disabling the echo plugin removes the
//! echo plugin, and reloading it brings the echo plugin back; either
//! way the plugin admitted first keeps its place and answers.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use evo::admin::AdminLedger;
use evo::admission::AdmissionEngine;
use evo::catalogue::Catalogue;
use evo::config::PluginsSecurityConfig;
use evo::custody::CustodyLedger;
use evo::happenings::HappeningBus;
use evo::persistence::MemoryPersistenceStore;
use evo::relations::RelationGraph;
use evo::router::PluginRouter;
use evo::state::StewardState;
use evo::subjects::SubjectRegistry;
use evo_plugin_sdk::contract::{
    BuildInfo, HealthReport, LoadContext, Plugin, PluginDescription,
    PluginError, PluginIdentity, Request, Respondent, Response,
    RuntimeCapabilities,
};
use evo_plugin_sdk::Manifest;

const ECHO: &str = "org.evo.example.echo";
const OTHER: &str = "org.test.other";
const SHELF: &str = "example.echo";
const ECHO_WIRE_BIN: &str = env!("CARGO_BIN_EXE_echo-wire");

/// An in-process respondent answering `other` on the echo shelf.
#[derive(Default)]
struct Other {
    loaded: bool,
}

impl Plugin for Other {
    fn describe(&self) -> impl Future<Output = PluginDescription> + Send + '_ {
        async move {
            PluginDescription {
                identity: PluginIdentity {
                    name: OTHER.to_string(),
                    version: semver::Version::new(0, 1, 0),
                    contract: 1,
                },
                runtime_capabilities: RuntimeCapabilities {
                    request_types: vec!["other".to_string()],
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
        async move {
            self.loaded = true;
            Ok(())
        }
    }

    fn unload(
        &mut self,
    ) -> impl Future<Output = Result<(), PluginError>> + Send + '_ {
        async move {
            self.loaded = false;
            Ok(())
        }
    }

    fn health_check(&self) -> impl Future<Output = HealthReport> + Send + '_ {
        async move { HealthReport::healthy() }
    }
}

impl Respondent for Other {
    fn handle_request<'a>(
        &'a self,
        req: &'a Request,
    ) -> impl Future<Output = Result<Response, PluginError>> + Send + 'a {
        async move {
            if !self.loaded {
                return Err(PluginError::Permanent("not loaded".into()));
            }
            Ok(Response::for_request(req, req.payload.clone()))
        }
    }
}

fn other_manifest() -> Manifest {
    Manifest::from_toml(&format!(
        r#"
[plugin]
name = "{OTHER}"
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
outbound_network = false
filesystem_scopes = []

[resources]
max_memory_mb = 16
max_cpu_percent = 1

[lifecycle]
hot_reload = "restart"

[capabilities.respondent]
request_types = ["other"]
response_budget_ms = 1000
"#
    ))
    .unwrap()
}

/// The echo plugin's bundle, out of process, reloadable.
fn write_echo_bundle(dir: &Path) {
    std::fs::write(
        dir.join("manifest.toml"),
        format!(
            r#"
[plugin]
name = "{ECHO}"
version = "0.1.1"
contract = 1

[target]
shelf = "{SHELF}"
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
hot_reload = "restart"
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

/// Both plugins admitted on the echo shelf, the in-process one first.
async fn shared_shelf(root: &Path) -> AdmissionEngine {
    let bundle = root.join("bundle");
    let runtime = root.join("run");
    std::fs::create_dir_all(&bundle).unwrap();
    std::fs::create_dir_all(&runtime).unwrap();
    write_echo_bundle(&bundle);

    let catalogue = Arc::new(
        Catalogue::from_toml(
            r#"
schema_version = 1

[[racks]]
name = "example"
family = "domain"
charter = "example rack for integration tests"

[[racks.shelves]]
name = "echo"
shape = 1
description = "echo plugin shelf"
"#,
        )
        .unwrap(),
    );
    let state = StewardState::builder()
        .catalogue(catalogue)
        .subjects(Arc::new(SubjectRegistry::new()))
        .relations(Arc::new(RelationGraph::new()))
        .custody(Arc::new(CustodyLedger::new()))
        .bus(Arc::new(HappeningBus::new()))
        .admin(Arc::new(AdminLedger::new()))
        .persistence(Arc::new(MemoryPersistenceStore::new()))
        .claimant_issuer(Arc::new(evo::claimant::ClaimantTokenIssuer::new(
            "shared-shelf",
        )))
        .build()
        .unwrap();
    let mut engine = AdmissionEngine::new(
        state,
        root.join("plugins"),
        PathBuf::new(),
        None,
        PluginsSecurityConfig::default(),
    )
    .with_plugin_runtime_dir(runtime.clone());
    engine
        .admit_singleton_respondent(Other::default(), other_manifest())
        .await
        .expect("admit the in-process plugin");
    engine
        .admit_out_of_process_from_directory(&bundle, &runtime)
        .await
        .expect("admit the echo plugin beside it");
    let occupants: Vec<String> = engine
        .router()
        .occupants_of(SHELF)
        .iter()
        .map(|e| e.name.clone())
        .collect();
    assert_eq!(occupants, vec![OTHER.to_string(), ECHO.to_string()]);
    engine
}

async fn ask(router: &PluginRouter, verb: &str) -> Result<Vec<u8>, String> {
    let req = Request {
        request_type: verb.into(),
        payload: verb.as_bytes().to_vec(),
        correlation_id: 1,
        deadline: None,
        instance_id: None,
        principal_scope: None,
        has_step_up: false,
    };
    tokio::time::timeout(
        Duration::from_secs(2),
        router.handle_request(SHELF, req),
    )
    .await
    .map_err(|_| "timed out".to_string())?
    .map(|r| r.payload)
    .map_err(|e| e.to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabling_the_second_occupant_removes_it_and_not_the_first() {
    let root = tempfile::tempdir().unwrap();
    let engine = shared_shelf(root.path()).await;

    engine
        .disable_plugin(ECHO, Some("test".into()))
        .await
        .expect("disable the echo plugin");

    let router = engine.router();
    assert!(!router.contains_plugin(ECHO), "the echo plugin is disabled");
    assert!(
        router.contains_plugin(OTHER),
        "the plugin admitted first keeps its place"
    );
    assert_eq!(ask(router, "other").await, Ok(b"other".to_vec()));
    engine.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reloading_the_second_occupant_keeps_the_first() {
    let root = tempfile::tempdir().unwrap();
    let mut engine = shared_shelf(root.path()).await;

    engine
        .reload_plugin(ECHO)
        .await
        .expect("reload the echo plugin");

    let router = Arc::clone(engine.router());
    assert!(router.contains_plugin(ECHO), "the echo plugin is back");
    assert!(
        router.contains_plugin(OTHER),
        "the plugin admitted first keeps its place"
    );
    assert_eq!(ask(&router, "echo").await, Ok(b"echo".to_vec()));
    assert_eq!(ask(&router, "other").await, Ok(b"other".to_vec()));
    engine.shutdown().await.unwrap();
}
