// Copyright (c) 2026 Just a Nerd
// SPDX-License-Identifier: BUSL-1.1

//! Out-of-process plugin supervisor.
//!
//! Watches the child processes the steward spawns for plugins
//! admitted from a bundle directory. When one exits without the
//! steward asking it to (a crash, a `kill -9`, an exit of its own),
//! the supervisor reaps it, retires the plugin, and restarts it
//! from the same directory when its manifest allows:
//!
//! - `lifecycle.restart_on_crash = false`: the plugin stays out.
//! - `lifecycle.restart_on_crash = true`: the plugin is admitted
//!   again after [`PluginSupervisorConfig::restart_delay`], at most
//!   `lifecycle.restart_budget` times within any rolling hour
//!   ([`RESTART_WINDOW`]). A restart attempt whose admission fails
//!   counts against the budget and is retried after the delay. With
//!   the budget spent the plugin stays out until it is installed
//!   again or the steward restarts.
//!
//! An exit the steward caused itself (disable, uninstall, reload,
//! shutdown) is not a crash: those paths take the plugin out of
//! the routing table before its process exits, and the supervisor
//! acts only on a child whose entry is still admitted.
//!
//! Exits are noticed on `SIGCHLD`, with a sweep every
//! [`PluginSupervisorConfig::sweep_interval`] as a floor. The sweep
//! polls each admitted plugin's child without waiting on it, so the
//! drain paths keep sole ownership of waiting for a child they stop.
//!
//! [`PluginSupervisorHandle::stop`] ends the supervisor and any
//! restart it has pending; the steward calls it as shutdown begins,
//! before the drain, so plugins killed alongside the steward are
//! not restarted.

use std::collections::{HashMap, VecDeque};
use std::process::ExitStatus;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::{watch, Mutex as AsyncMutex};
use tokio::task::JoinHandle;

use crate::admission::{AdmissionEngine, RestartOutcome, RetiredPlugin};
use crate::router::{PluginEntry, PluginRouter};

/// The rolling window `lifecycle.restart_budget` counts restarts in.
pub const RESTART_WINDOW: Duration = Duration::from_secs(60 * 60);

/// Supervisor timing.
#[derive(Debug, Clone)]
pub struct PluginSupervisorConfig {
    /// Wait between a plugin's exit (or a failed restart attempt)
    /// and the next restart attempt. Default 1 second.
    pub restart_delay: Duration,
    /// Interval of the sweep that runs even without a `SIGCHLD`.
    /// Default 5 seconds.
    pub sweep_interval: Duration,
}

impl Default for PluginSupervisorConfig {
    fn default() -> Self {
        Self {
            restart_delay: Duration::from_secs(1),
            sweep_interval: Duration::from_secs(5),
        }
    }
}

/// Restarts per plugin within [`RESTART_WINDOW`].
#[derive(Debug, Default)]
struct RestartLedger {
    attempts: HashMap<String, VecDeque<Instant>>,
}

impl RestartLedger {
    /// Record a restart attempt for `plugin` at `now` when fewer
    /// than `budget` were made within the window before it.
    /// Returns whether the attempt may go ahead.
    fn try_take(&mut self, plugin: &str, budget: u32, now: Instant) -> bool {
        let attempts = self.attempts.entry(plugin.to_string()).or_default();
        while attempts.front().is_some_and(|t| {
            now.saturating_duration_since(*t) >= RESTART_WINDOW
        }) {
            attempts.pop_front();
        }
        if attempts.len() >= budget as usize {
            return false;
        }
        attempts.push_back(now);
        true
    }
}

/// Supervisor over an admission engine's out-of-process plugins.
pub struct PluginSupervisor {
    engine: Arc<AsyncMutex<AdmissionEngine>>,
    config: PluginSupervisorConfig,
}

/// Handle on a started [`PluginSupervisor`].
pub struct PluginSupervisorHandle {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl PluginSupervisorHandle {
    /// End the supervisor. Restarts not yet admitted are dropped;
    /// a restart already admitting completes and is drained with
    /// the rest by shutdown.
    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }

    /// Whether the supervisor loop has ended.
    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }
}

impl PluginSupervisor {
    /// Supervisor over `engine`'s plugins.
    pub fn new(
        engine: Arc<AsyncMutex<AdmissionEngine>>,
        config: PluginSupervisorConfig,
    ) -> Self {
        Self { engine, config }
    }

    /// Start the supervisor loop on the current runtime.
    pub fn start(self) -> PluginSupervisorHandle {
        let (stop, stopped) = watch::channel(false);
        let task = tokio::spawn(self.run(stopped));
        PluginSupervisorHandle { stop, task }
    }

    async fn run(self, mut stopped: watch::Receiver<bool>) {
        let router = Arc::clone(self.engine.lock().await.router());
        let ledger = Arc::new(std::sync::Mutex::new(RestartLedger::default()));
        let mut sigchld = match signal(SignalKind::child()) {
            Ok(s) => Some(s),
            Err(e) => {
                // LOGGING.md §2 warn: exits are still found by the
                // interval sweep, only later; recoverable, and worth
                // an operator knowing restarts will be slower.
                tracing::warn!(
                    error = %e,
                    "plugin supervisor: cannot listen for SIGCHLD; \
                     relying on the interval sweep"
                );
                None
            }
        };
        let mut tick = tokio::time::interval(self.config.sweep_interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            if *stopped.borrow() {
                return;
            }
            for (entry, status) in sweep(&router).await {
                tokio::spawn(handle_exit(
                    Arc::clone(&self.engine),
                    Arc::clone(&ledger),
                    stopped.clone(),
                    self.config.restart_delay,
                    entry,
                    status,
                ));
            }
            tokio::select! {
                _ = stopped.changed() => {}
                _ = tick.tick() => {}
                _ = async {
                    match sigchld.as_mut() {
                        Some(s) => { s.recv().await; }
                        None => std::future::pending::<()>().await,
                    }
                } => {}
            }
        }
    }
}

/// Every admitted plugin whose child has exited, with its status.
/// The child is taken off the entry: it is reaped, and no later
/// sweep reports it again.
async fn sweep(router: &PluginRouter) -> Vec<(Arc<PluginEntry>, ExitStatus)> {
    let mut exited = Vec::new();
    for entry in router.entries_in_order() {
        let mut slot = entry.child.lock().await;
        let Some(child) = slot.as_mut() else {
            continue;
        };
        match child.try_wait() {
            Ok(Some(status)) => {
                slot.take();
                drop(slot);
                exited.push((entry, status));
            }
            Ok(None) => {}
            Err(e) => {
                // LOGGING.md §2 error: the steward cannot observe
                // this child, so it can neither reap nor restart
                // it; that does not correct itself.
                tracing::error!(
                    plugin = %entry.name,
                    error = %e,
                    "plugin supervisor: cannot poll plugin child"
                );
            }
        }
    }
    exited
}

async fn handle_exit(
    engine: Arc<AsyncMutex<AdmissionEngine>>,
    ledger: Arc<std::sync::Mutex<RestartLedger>>,
    mut stopped: watch::Receiver<bool>,
    restart_delay: Duration,
    entry: Arc<PluginEntry>,
    status: ExitStatus,
) {
    let retired = engine.lock().await.retire_exited_plugin(&entry).await;
    let name = entry.name.clone();
    drop(entry);
    let Some(RetiredPlugin {
        origin,
        restart_on_crash,
        restart_budget,
        ..
    }) = retired
    else {
        tracing::debug!(
            plugin = %name,
            ?status,
            "plugin supervisor: exit of a plugin the steward is \
             already removing; not a crash"
        );
        return;
    };
    let origin = match origin {
        Some(dir) if restart_on_crash => dir,
        _ => {
            // LOGGING.md §2 error: the plugin crashed and its
            // manifest does not allow a restart, so it stays out
            // until the operator acts; it will not self-correct.
            tracing::error!(
                plugin = %name,
                ?status,
                restart_on_crash,
                "plugin process exited unexpectedly; not restarting"
            );
            return;
        }
    };
    // LOGGING.md §2 warn: "Plugin crashed and was restarted" is
    // the pinned example of a recoverable anomaly.
    tracing::warn!(
        plugin = %name,
        ?status,
        restart_budget,
        "plugin process exited unexpectedly; restarting"
    );
    loop {
        let allowed = ledger.lock().expect("restart ledger poisoned").try_take(
            &name,
            restart_budget,
            Instant::now(),
        );
        if !allowed {
            // LOGGING.md §2 error: the restart budget is spent, so
            // the plugin stays out until it is installed again or
            // the steward restarts; it will not self-correct.
            tracing::error!(
                plugin = %name,
                restart_budget,
                window_secs = RESTART_WINDOW.as_secs(),
                "plugin restart budget spent; plugin stays out"
            );
            return;
        }
        tokio::select! {
            _ = tokio::time::sleep(restart_delay) => {}
            _ = stopped.changed() => {}
        }
        let mut engine = engine.lock().await;
        if *stopped.borrow() {
            return;
        }
        match engine.restart_exited_plugin(&name, &origin).await {
            Ok(RestartOutcome::Restarted) => {
                tracing::info!(plugin = %name, "plugin restarted");
                return;
            }
            Ok(outcome) => {
                tracing::info!(
                    plugin = %name,
                    ?outcome,
                    "plugin not restarted"
                );
                return;
            }
            Err(e) => {
                // LOGGING.md §2 warn: one failed attempt; the next
                // runs after the delay while the budget lasts.
                tracing::warn!(
                    plugin = %name,
                    error = %e,
                    "plugin restart attempt failed"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_caps_restarts_within_the_window() {
        let mut ledger = RestartLedger::default();
        let t0 = Instant::now();
        assert!(ledger.try_take("p", 2, t0));
        assert!(ledger.try_take("p", 2, t0 + Duration::from_secs(1)));
        assert!(!ledger.try_take("p", 2, t0 + Duration::from_secs(2)));
        // Another plugin has its own count.
        assert!(ledger.try_take("q", 2, t0 + Duration::from_secs(2)));
    }

    #[test]
    fn a_restart_leaves_the_count_after_the_window() {
        let mut ledger = RestartLedger::default();
        let t0 = Instant::now();
        assert!(ledger.try_take("p", 1, t0));
        assert!(!ledger.try_take("p", 1, t0 + RESTART_WINDOW / 2));
        assert!(ledger.try_take("p", 1, t0 + RESTART_WINDOW));
    }

    #[test]
    fn a_budget_of_zero_allows_no_restart() {
        let mut ledger = RestartLedger::default();
        assert!(!ledger.try_take("p", 0, Instant::now()));
    }

    #[test]
    fn a_refused_attempt_is_not_counted() {
        let mut ledger = RestartLedger::default();
        let t0 = Instant::now();
        assert!(ledger.try_take("p", 1, t0));
        assert!(!ledger.try_take("p", 1, t0 + Duration::from_secs(10)));
        // Only the first attempt counts: the window runs from it.
        assert!(ledger.try_take("p", 1, t0 + RESTART_WINDOW));
    }
}
