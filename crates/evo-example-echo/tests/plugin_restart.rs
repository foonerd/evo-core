// Copyright (c) 2026 Just a Nerd
// SPDX-License-Identifier: Apache-2.0

//! The steward reaps and restarts an out-of-process plugin whose
//! process is killed.
//!
//! The echo plugin is admitted from a bundle directory and its
//! process is sent `SIGKILL`, as `kill -9` does. The killed process
//! is reaped (no `<defunct>` child is left under the steward) and,
//! as `lifecycle.restart_on_crash` and `lifecycle.restart_budget`
//! allow, a new process is admitted from the same directory and
//! answers. A plugin that declares no restart, a plugin whose
//! budget is spent, a plugin the operator disables, and a plugin
//! killed after the supervisor is stopped all stay out.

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
use evo::plugin_supervisor::{
    PluginSupervisor, PluginSupervisorConfig, PluginSupervisorHandle,
};
use evo::relations::RelationGraph;
use evo::router::PluginRouter;
use evo::state::StewardState;
use evo::subjects::SubjectRegistry;
use evo_plugin_sdk::contract::Request;
use tokio::sync::Mutex;

const ECHO: &str = "org.evo.example.echo";
const ECHO_WIRE_BIN: &str = env!("CARGO_BIN_EXE_echo-wire");
const WAIT: Duration = Duration::from_secs(15);
const RESTART_DELAY: Duration = Duration::from_millis(50);

struct Rig {
    _root: tempfile::TempDir,
    engine: Arc<Mutex<AdmissionEngine>>,
    router: Arc<PluginRouter>,
}

/// Admit the echo plugin from a bundle directory declaring
/// `restart_on_crash` and `restart_budget`.
async fn admitted(restart_on_crash: bool, restart_budget: u32) -> Rig {
    let root = tempfile::TempDir::new().unwrap();
    let bundle = root.path().join("bundle");
    let runtime = root.path().join("run");
    std::fs::create_dir_all(&bundle).unwrap();
    std::fs::create_dir_all(&runtime).unwrap();
    write_bundle(&bundle, restart_on_crash, restart_budget);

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
            "plugin-restart",
        )))
        .build()
        .unwrap();
    let mut engine = AdmissionEngine::new(
        state,
        root.path().join("plugins"),
        PathBuf::new(),
        None,
        PluginsSecurityConfig::default(),
    )
    .with_plugin_runtime_dir(runtime.clone());
    engine
        .admit_out_of_process_from_directory(&bundle, &runtime)
        .await
        .expect("admit the echo plugin");
    let router = Arc::clone(engine.router());
    Rig {
        _root: root,
        engine: Arc::new(Mutex::new(engine)),
        router,
    }
}

fn write_bundle(dir: &Path, restart_on_crash: bool, restart_budget: u32) {
    let manifest = format!(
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
hot_reload = "restart"
autostart = true
restart_on_crash = {restart_on_crash}
restart_budget = {restart_budget}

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

fn supervise(rig: &Rig, restart_delay: Duration) -> PluginSupervisorHandle {
    PluginSupervisor::new(
        Arc::clone(&rig.engine),
        PluginSupervisorConfig {
            restart_delay,
            sweep_interval: Duration::from_millis(200),
        },
    )
    .start()
}

/// The pid of the admitted echo plugin's process, if admitted.
async fn echo_pid(router: &PluginRouter) -> Option<u32> {
    let entry = router.lookup_by_name(ECHO)?;
    let child = entry.child.lock().await;
    child.as_ref().and_then(|c| c.id())
}

fn kill_9(pid: u32) {
    let status = std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .expect("run kill");
    assert!(status.success(), "kill -9 {pid}");
}

/// Whether `pid` is gone from the process table: exited and reaped.
/// A killed child nobody waits on stays listed, in state `Z`.
fn reaped(pid: u32) -> bool {
    !Path::new(&format!("/proc/{pid}")).exists()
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

/// Wait until the echo plugin is admitted with a process other than
/// `old`, and return its pid.
async fn wait_for_restart(router: &PluginRouter, old: u32) -> u32 {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if let Some(pid) = echo_pid(router).await {
            if pid != old {
                return pid;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out: the echo plugin restarts after {old} is killed"
        );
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

/// Give a restart that should not happen ample time to happen.
async fn settle() {
    tokio::time::sleep(RESTART_DELAY * 20).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_killed_plugin_is_reaped_and_restarted() {
    let rig = admitted(true, 5).await;
    let supervisor = supervise(&rig, RESTART_DELAY);
    let first = echo_pid(&rig.router).await.expect("echo has a process");

    kill_9(first);
    wait_for("the killed process is reaped", || {
        reaped(first).then_some(())
    })
    .await;
    let second = wait_for_restart(&rig.router, first).await;
    assert_eq!(echo(&rig.router, b"after a kill").await, b"after a kill");

    // A second kill restarts it again.
    kill_9(second);
    wait_for("the second process is reaped", || {
        reaped(second).then_some(())
    })
    .await;
    wait_for_restart(&rig.router, second).await;
    assert_eq!(echo(&rig.router, b"again").await, b"again");

    supervisor.stop();
    rig.engine.lock().await.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restarts_end_when_the_budget_is_spent() {
    let rig = admitted(true, 1).await;
    let supervisor = supervise(&rig, RESTART_DELAY);
    let first = echo_pid(&rig.router).await.expect("echo has a process");

    kill_9(first);
    let second = wait_for_restart(&rig.router, first).await;

    kill_9(second);
    wait_for("the second process is reaped", || {
        reaped(second).then_some(())
    })
    .await;
    wait_for("the plugin leaves the router", || {
        (!rig.router.contains_plugin(ECHO)).then_some(())
    })
    .await;
    settle().await;
    assert!(
        !rig.router.contains_plugin(ECHO),
        "a budget of 1 allows one restart within the hour"
    );

    supervisor.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plugin_that_declares_no_restart_is_reaped_and_stays_out() {
    let rig = admitted(false, 5).await;
    let supervisor = supervise(&rig, RESTART_DELAY);
    let first = echo_pid(&rig.router).await.expect("echo has a process");

    kill_9(first);
    wait_for("the killed process is reaped", || {
        reaped(first).then_some(())
    })
    .await;
    wait_for("the plugin leaves the router", || {
        (!rig.router.contains_plugin(ECHO)).then_some(())
    })
    .await;
    settle().await;
    assert!(!rig.router.contains_plugin(ECHO));

    supervisor.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plugin_the_operator_disables_is_not_restarted() {
    let rig = admitted(true, 5).await;
    let supervisor = supervise(&rig, RESTART_DELAY);
    let first = echo_pid(&rig.router).await.expect("echo has a process");

    rig.engine
        .lock()
        .await
        .disable_plugin(ECHO, Some("test".into()))
        .await
        .expect("disable");
    wait_for("the disabled plugin's process is reaped", || {
        reaped(first).then_some(())
    })
    .await;
    settle().await;
    assert!(!rig.router.contains_plugin(ECHO));

    supervisor.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_supervisor_restarts_nothing() {
    // A long delay, so the stop lands between the plugin leaving
    // the router and its restart.
    let rig = admitted(true, 5).await;
    let supervisor = supervise(&rig, Duration::from_secs(2));
    let first = echo_pid(&rig.router).await.expect("echo has a process");

    kill_9(first);
    wait_for("the plugin leaves the router", || {
        (!rig.router.contains_plugin(ECHO)).then_some(())
    })
    .await;
    supervisor.stop();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!rig.router.contains_plugin(ECHO));
    assert!(reaped(first));
    assert!(supervisor.is_finished());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plugin_disabled_while_its_restart_waits_stays_out() {
    let rig = admitted(true, 5).await;
    let supervisor = supervise(&rig, Duration::from_secs(2));
    let first = echo_pid(&rig.router).await.expect("echo has a process");

    kill_9(first);
    wait_for("the plugin leaves the router", || {
        (!rig.router.contains_plugin(ECHO)).then_some(())
    })
    .await;
    let outcome = rig
        .engine
        .lock()
        .await
        .disable_plugin(ECHO, Some("test".into()))
        .await
        .expect("disable");
    assert!(!outcome.was_currently_admitted);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!rig.router.contains_plugin(ECHO));

    supervisor.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exit_the_steward_caused_is_not_retired_as_a_crash() {
    // The supervisor can see an exit after the steward has already
    // taken the plugin out (here, a disable): retiring it then must
    // do nothing.
    let rig = admitted(true, 5).await;
    let entry = rig.router.lookup_by_name(ECHO).expect("echo admitted");
    let engine = rig.engine.lock().await;
    engine
        .disable_plugin(ECHO, Some("test".into()))
        .await
        .expect("disable");
    assert_eq!(engine.retire_exited_plugin(&entry).await, None);
}
