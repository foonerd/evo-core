// Copyright (c) 2026 Just a Nerd
// SPDX-License-Identifier: Apache-2.0

//! The plugin stage does not replace an admitted plugin.
//!
//! A bundle of the echo plugin dropped into the stage directory is
//! installed under the plugin data root and admitted out of process.
//! A second bundle of the same plugin, at a newer version, is then
//! rejected under `rejected/upgrade_not_supported/`. The install is
//! left as it was: its manifest, its `state/` and its `credentials/`
//! keep their bytes, and the admitted plugin keeps answering.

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
use evo::plugin_stage::{PluginStageConfig, PluginStageWatcher};
use evo::relations::RelationGraph;
use evo::router::PluginRouter;
use evo::state::StewardState;
use evo::subjects::SubjectRegistry;
use evo_plugin_sdk::contract::Request;

const ECHO: &str = "org.evo.example.echo";
const ECHO_WIRE_BIN: &str = env!("CARGO_BIN_EXE_echo-wire");
const WAIT: Duration = Duration::from_secs(15);

fn engine(data_root: &Path) -> AdmissionEngine {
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
        .expect("test catalogue must parse"),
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
            "stage-upgrade",
        )))
        .build()
        .expect("steward state must build");
    AdmissionEngine::new(
        state,
        data_root.to_path_buf(),
        PathBuf::new(),
        None,
        PluginsSecurityConfig::default(),
    )
}

/// Write the echo plugin's bundle, at `version`, into `dir`.
fn write_bundle(dir: &Path, version: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let manifest = format!(
        r#"
[plugin]
name = "{ECHO}"
version = "{version}"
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
hot_reload = "restart"
autostart = true
restart_on_crash = true
restart_budget = 5

[capabilities.respondent]
request_types = ["echo"]
response_budget_ms = 1000
"#
    );
    std::fs::write(dir.join("manifest.toml"), manifest).unwrap();
    let privileges = format!(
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
    );
    std::fs::write(dir.join("privileges.yaml"), privileges).unwrap();
}

/// Pack the echo bundle at `version` as `<stage>/<file>`. The archive
/// is built beside the stage and renamed in, so the stage sees it
/// whole.
fn drop_bundle(build: &Path, stage: &Path, file: &str, version: &str) {
    let bundle = build.join(version).join("echo");
    write_bundle(&bundle, version);
    let packed = build.join(file);
    let out = std::fs::File::create(&packed).unwrap();
    let gz = flate2::write::GzEncoder::new(out, flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    tar.append_dir_all("echo", &bundle).unwrap();
    tar.into_inner().unwrap().finish().unwrap();
    std::fs::rename(&packed, stage.join(file)).unwrap();
}

/// The reason directory an archive was rejected under, once it is.
fn rejected_under(stage: &Path, file: &str) -> Option<String> {
    let rejected = stage.join("rejected");
    for entry in std::fs::read_dir(&rejected).ok()? {
        let entry = entry.ok()?;
        if entry.path().join(file).is_file() {
            return Some(entry.file_name().to_string_lossy().into_owned());
        }
    }
    None
}

async fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if let Some(v) = probe() {
            return v;
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn echo(router: &PluginRouter, payload: &[u8]) -> Vec<u8> {
    let req = Request {
        request_type: "echo".into(),
        payload: payload.to_vec(),
        correlation_id: 1,
        deadline: None,
        instance_id: None,
        principal_scope: None,
        has_step_up: false,
    };
    tokio::time::timeout(
        Duration::from_secs(2),
        router.handle_request("example.echo", req),
    )
    .await
    .expect("request completes")
    .expect("plugin answers")
    .payload
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_staged_bundle_for_an_admitted_plugin_leaves_its_install_alone() {
    let root = tempfile::TempDir::new().unwrap();
    let stage = root.path().join("stage");
    let data_root = root.path().join("plugins");
    let runtime = root.path().join("run");
    let build = root.path().join("build");
    for d in [&stage, &data_root, &runtime, &build] {
        std::fs::create_dir_all(d).unwrap();
    }

    let engine = Arc::new(tokio::sync::Mutex::new(engine(&data_root)));
    let router = Arc::clone(engine.lock().await.router());
    let watcher = PluginStageWatcher::new(
        PluginStageConfig {
            stage_dir: stage.clone(),
            plugin_data_root: data_root.clone(),
            runtime_dir: runtime.clone(),
            poll_interval: Duration::from_millis(50),
        },
        Arc::clone(&engine),
    )
    .start();

    // A plugin that is not admitted installs from the stage.
    drop_bundle(&build, &stage, "echo-0.1.1.tar.gz", "0.1.1");
    wait_for("the first bundle admits", || {
        if let Some(slug) = rejected_under(&stage, "echo-0.1.1.tar.gz") {
            panic!("the first bundle was rejected under {slug}");
        }
        router.contains_plugin(ECHO).then_some(())
    })
    .await;
    assert_eq!(echo(&router, b"before").await, b"before");

    let install = data_root.join(ECHO);
    let state = install.join("state").join("keep.bin");
    let credentials = install.join("credentials").join("keep.bin");
    std::fs::write(&state, b"the plugin's state").unwrap();
    std::fs::write(&credentials, b"the plugin's credentials").unwrap();
    let manifest = std::fs::read(install.join("manifest.toml")).unwrap();

    // The same plugin, newer, is refused and its install kept.
    drop_bundle(&build, &stage, "echo-0.1.2.tar.gz", "0.1.2");
    let slug = wait_for("the second bundle is rejected", || {
        rejected_under(&stage, "echo-0.1.2.tar.gz")
    })
    .await;
    assert_eq!(slug, "upgrade_not_supported");
    let reason = std::fs::read_to_string(
        stage
            .join("rejected")
            .join(&slug)
            .join("echo-0.1.2.tar.gz.reason.txt"),
    )
    .unwrap();
    assert!(reason.contains(ECHO), "{reason}");

    assert_eq!(std::fs::read(&state).unwrap(), b"the plugin's state");
    assert_eq!(
        std::fs::read(&credentials).unwrap(),
        b"the plugin's credentials"
    );
    assert_eq!(
        std::fs::read(install.join("manifest.toml")).unwrap(),
        manifest
    );
    assert!(router.contains_plugin(ECHO));
    assert_eq!(echo(&router, b"after").await, b"after");

    watcher.abort();
    engine.lock().await.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prior_install_of_a_plugin_that_is_not_admitted_is_replaced() {
    let root = tempfile::TempDir::new().unwrap();
    let stage = root.path().join("stage");
    let data_root = root.path().join("plugins");
    let runtime = root.path().join("run");
    let build = root.path().join("build");
    for d in [&stage, &data_root, &runtime, &build] {
        std::fs::create_dir_all(d).unwrap();
    }
    let leftover = data_root.join(ECHO).join("leftover.txt");
    std::fs::create_dir_all(leftover.parent().unwrap()).unwrap();
    std::fs::write(&leftover, b"from an install that is not admitted").unwrap();

    let engine = Arc::new(tokio::sync::Mutex::new(engine(&data_root)));
    let router = Arc::clone(engine.lock().await.router());
    let watcher = PluginStageWatcher::new(
        PluginStageConfig {
            stage_dir: stage.clone(),
            plugin_data_root: data_root.clone(),
            runtime_dir: runtime.clone(),
            poll_interval: Duration::from_millis(50),
        },
        Arc::clone(&engine),
    )
    .start();

    drop_bundle(&build, &stage, "echo-0.1.1.tar.gz", "0.1.1");
    wait_for("the bundle admits", || {
        if let Some(slug) = rejected_under(&stage, "echo-0.1.1.tar.gz") {
            panic!("the bundle was rejected under {slug}");
        }
        router.contains_plugin(ECHO).then_some(())
    })
    .await;
    assert!(!leftover.exists(), "the prior install must be replaced");
    assert_eq!(echo(&router, b"replaced").await, b"replaced");

    watcher.abort();
    engine.lock().await.shutdown().await.expect("shutdown");
}
