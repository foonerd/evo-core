// Copyright (c) 2026 Just a Nerd
// SPDX-License-Identifier: BUSL-1.1

//! Shared-clock substrate for multi-room groups.
//!
//! Millisecond-class time alignment between a group's
//! source-host and its receivers — the foundation
//! synchronous playback rests on. Within each group, the
//! elected source-host is the time authority; every receiver
//! tracks an offset against it. The framework owns the typed
//! shape, the per-group state machine, and the operator
//! visibility surface. The actual sync protocol — how
//! receivers measure round-trip time and offset against the
//! source-host — rides the network audio plane (a later
//! sub-primitive); the runtime here exposes
//! [`ClockSyncRuntime::record_sync_sample`] as the write
//! seam that protocol implementation will populate.
//!
//! ## State per group
//!
//! For each multi-room group the local node observes:
//!
//! - When the local node is itself the elected source-host:
//!   [`SyncQuality::Locked`], offset zero, uncertainty zero.
//!   The local clock is the reference; nothing to align.
//! - When the elected source-host is a remote peer and no
//!   sync sample has landed yet: [`SyncQuality::Warming`].
//!   Receivers must not begin synchronous playback until at
//!   least one sample has been measured.
//! - When the elected source-host is a remote peer and a
//!   fresh sample is on file: [`SyncQuality::Locked`] with
//!   the most recent offset + uncertainty.
//! - When the most recent sample for a remote source-host
//!   ages past the configured staleness window:
//!   [`SyncQuality::Stale`]. The offset is still surfaced
//!   for diagnostic visibility but receivers should treat
//!   playback alignment as unreliable.
//! - When no source-host is elected for the group (no live
//!   member): [`SyncQuality::Unknown`].
//!
//! ## State is not persisted
//!
//! Clock state is inherently transient — the local monotonic
//! clock resets on every restart, and any persisted offset
//! is meaningless against a fresh measurement. The runtime
//! is in-memory only; on restart, every group's clock state
//! is rebuilt from the election runtime's
//! [`Happening::SourceHostElected`] notifications.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;

use evo_primitives::DeviceId;

use crate::groups::{Group, GroupStore};
use crate::happenings::{Happening, HappeningBus};
use crate::persistence::GroupClockTopology;

/// Quality classification of one group's clock-sync state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncQuality {
    /// No source-host is elected for the group (no live
    /// member). No sync target.
    Unknown,
    /// A remote peer is the elected source-host, but no
    /// sync sample has been measured yet. Receivers must
    /// not begin synchronous playback until at least one
    /// sample lands.
    Warming,
    /// Either the local node is the source-host (offset
    /// zero, uncertainty zero, by definition), or a remote
    /// source-host has a fresh sync sample within the
    /// runtime's staleness window.
    Locked,
    /// The elected source-host is a remote peer whose most
    /// recent sync sample has aged past the staleness
    /// window. The offset is still surfaced for diagnostic
    /// visibility; receivers should treat alignment as
    /// unreliable until a fresh sample lands.
    Stale,
}

/// Clock-sync state for one multi-room group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClockSync {
    /// Canonical group id this state applies to.
    pub group_id: String,
    /// Group's display name (mirrors `GroupRenamed` updates).
    pub display_name: String,
    /// Elected source-host device id. `None` when no
    /// source-host is currently elected.
    pub source_host_device_id: Option<String>,
    /// `true` when the local node is itself the source-host
    /// for this group. When `true`, `offset_ms` and
    /// `uncertainty_ms` are zero by definition.
    pub is_local_host: bool,
    /// Signed millisecond offset between the source-host's
    /// clock and the local clock (positive means the source-
    /// host is ahead). Zero when the local node is the
    /// source-host. Zero when no sample has been measured
    /// yet (in which case `quality` is `Warming`).
    pub offset_ms: i64,
    /// Measurement uncertainty in milliseconds (typically
    /// half the round-trip time of the most recent sample).
    /// Zero when the local node is the source-host. Zero
    /// when no sample has been measured.
    pub uncertainty_ms: u32,
    /// Wall-clock millisecond timestamp the most recent
    /// sample was recorded. Zero when no sample has landed.
    pub last_sync_at_ms: u64,
    /// Quality classification — see [`SyncQuality`].
    pub quality: SyncQuality,
}

/// Configuration for the [`ClockSyncRuntime`].
#[derive(Debug, Clone)]
pub struct ClockSyncConfig {
    /// Cadence of the periodic stale-detector tick. Default
    /// 5 seconds.
    pub eval_interval: Duration,
    /// Time window after which a remote source-host's most
    /// recent sample expires from `Locked` to `Stale`.
    /// Default 30 seconds.
    pub staleness_window: Duration,
}

impl Default for ClockSyncConfig {
    fn default() -> Self {
        Self {
            eval_interval: Duration::from_secs(5),
            staleness_window: Duration::from_secs(30),
        }
    }
}

/// In-memory shared-clock runtime. Owns the per-group state,
/// the happenings subscriber that follows election
/// transitions, and the periodic stale-detector tick.
pub struct ClockSyncRuntime {
    happenings: Arc<HappeningBus>,
    group_store: Arc<GroupStore>,
    local_device_id: DeviceId,
    config: ClockSyncConfig,
    inner: AsyncMutex<ClockSyncInner>,
}

impl std::fmt::Debug for ClockSyncRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClockSyncRuntime")
            .field("local_device_id", &self.local_device_id)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct ClockSyncInner {
    eval_task: Option<JoinHandle<()>>,
    subscriber_task: Option<JoinHandle<()>>,
    /// Per-group clock-sync state, keyed on group_id.
    states: HashMap<String, ClockSync>,
}

impl ClockSyncRuntime {
    /// Construct a runtime. Sync tracking does not begin
    /// until [`Self::start`] is called.
    pub fn new(
        happenings: Arc<HappeningBus>,
        group_store: Arc<GroupStore>,
        local_device_id: DeviceId,
        config: ClockSyncConfig,
    ) -> Self {
        Self {
            happenings,
            group_store,
            local_device_id,
            config,
            inner: AsyncMutex::new(ClockSyncInner::default()),
        }
    }

    /// Start the runtime: spawn the happenings subscriber
    /// (which seeds initial state from `SourceHostElected`
    /// notifications and follows transitions) and the
    /// periodic stale-detector tick.
    pub async fn start(self: &Arc<Self>) {
        let mut g = self.inner.lock().await;
        if g.eval_task.is_some() {
            return;
        }

        let runtime = Arc::clone(self);
        let mut rx = runtime.happenings.subscribe();
        let subscriber_task = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(h) => runtime.observe_happening(h).await,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(
                        _,
                    )) => {
                        // Subscriber fell behind; recover by
                        // reseeding from current group + election
                        // state via group_store.
                        runtime.reseed().await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        return;
                    }
                }
            }
        });

        let runtime = Arc::clone(self);
        let interval = runtime.config.eval_interval;
        let staleness = runtime.config.staleness_window;
        let eval_task = tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                runtime.evaluate_staleness(now_ms(), staleness).await;
            }
        });

        g.eval_task = Some(eval_task);
        g.subscriber_task = Some(subscriber_task);
    }

    /// Shut the runtime down. Idempotent.
    pub async fn shutdown(&self) {
        let mut g = self.inner.lock().await;
        if let Some(t) = g.eval_task.take() {
            t.abort();
        }
        if let Some(t) = g.subscriber_task.take() {
            t.abort();
        }
    }

    /// Read the clock-sync state for one group. Returns
    /// `None` when the group has no recorded state (typically
    /// because no source-host election has fired for it).
    pub async fn get(&self, group_id: &str) -> Option<ClockSync> {
        let g = self.inner.lock().await;
        g.states.get(group_id).cloned()
    }

    /// List every recorded clock-sync state ordered by
    /// group id.
    pub async fn list(&self) -> Vec<ClockSync> {
        let g = self.inner.lock().await;
        let mut rows: Vec<ClockSync> = g.states.values().cloned().collect();
        rows.sort_by(|a, b| a.group_id.cmp(&b.group_id));
        rows
    }

    /// Record a sync sample measured against a remote source-
    /// host. Updates the per-group state and emits a
    /// [`Happening::ClockSyncChanged`] when the quality or
    /// offset materially changes. The sub-primitive that
    /// implements the network sync protocol (a later
    /// component) calls this; the runtime exposes it as the
    /// public seam protocol implementations write through.
    ///
    /// `at_ms` is the wall-clock timestamp the sample was
    /// taken. A sample is kept only when it names the peer this
    /// device syncs to; any other sample is dropped (a stale
    /// measurement after a failover, or a sample against the
    /// wrong hop). The peer is the elected source-host, except
    /// that a device in a member group of a two-hop parent, and not
    /// that member group's effective leader, syncs to that
    /// leader. `source_host_device_id` is the peer the sample was
    /// measured against.
    pub async fn record_sync_sample(
        &self,
        group_id: &str,
        source_host_device_id: &str,
        offset_ms: i64,
        uncertainty_ms: u32,
        at_ms: u64,
    ) {
        {
            let g = self.inner.lock().await;
            match g.states.get(group_id) {
                Some(state) if !state.is_local_host => {}
                _ => return,
            }
        }
        // The shape and the subgroup leader are read before the
        // state lock is taken again, so the group store is never
        // awaited under it.
        let (shape, subgroup_leader) = self.sync_hop(group_id).await;
        let happening = {
            let mut g = self.inner.lock().await;
            let Some(state) = g.states.get_mut(group_id) else {
                return;
            };
            if state.is_local_host {
                return;
            }
            let Some(host) = state.source_host_device_id.as_deref() else {
                return;
            };
            let peer = sync_peer(shape, host, subgroup_leader.as_deref());
            if peer != source_host_device_id {
                return;
            }
            let prior_quality = state.quality;
            let prior_offset = state.offset_ms;
            state.offset_ms = offset_ms;
            state.uncertainty_ms = uncertainty_ms;
            state.last_sync_at_ms = at_ms;
            state.quality = SyncQuality::Locked;
            if prior_quality == SyncQuality::Locked && prior_offset == offset_ms
            {
                None
            } else {
                Some(Happening::ClockSyncChanged {
                    group_id: state.group_id.clone(),
                    display_name: state.display_name.clone(),
                    source_host_device_id: state.source_host_device_id.clone(),
                    is_local_host: false,
                    offset_ms,
                    uncertainty_ms,
                    quality: serialise_quality(state.quality),
                    at: std::time::SystemTime::now(),
                })
            }
        };
        if let Some(h) = happening {
            self.emit(h).await;
        }
    }

    /// The peer a sync probe for `group_id` is sent to: the same peer
    /// [`Self::record_sync_sample`] keeps a sample for, so a probe and
    /// the sample it yields name one device. `None` when the group has
    /// no state, when this node is its source-host (it probes nobody),
    /// or when no source-host is elected.
    pub async fn sync_peer_for(&self, group_id: &str) -> Option<String> {
        {
            let g = self.inner.lock().await;
            let state = g.states.get(group_id)?;
            if state.is_local_host || state.source_host_device_id.is_none() {
                return None;
            }
        }
        let (shape, subgroup_leader) = self.sync_hop(group_id).await;
        let g = self.inner.lock().await;
        let state = g.states.get(group_id)?;
        if state.is_local_host {
            return None;
        }
        let host = state.source_host_device_id.as_deref()?;
        Some(sync_peer(shape, host, subgroup_leader.as_deref()).to_string())
    }

    /// The clock shape and the subgroup leader that decide which
    /// peer a sample for `group_id` must name, read from the groups
    /// the store holds. A group-store read that fails names no
    /// subgroup: the peer stays the elected source-host.
    async fn sync_hop(
        &self,
        group_id: &str,
    ) -> (GroupClockTopology, Option<String>) {
        match self.group_store.list().await {
            Ok(groups) => {
                let (shape, leader) = subgroup_leader_for(
                    &groups,
                    group_id,
                    &self.local_device_id.0,
                );
                (shape, leader.map(str::to_string))
            }
            Err(e) => {
                // LOGGING.md §2: warn (recoverable anomaly - the group
                // store could not be read, so the peer falls back to the
                // elected source-host, which is the flat shape).
                tracing::warn!(
                    error = %e,
                    group_id = %group_id,
                    "clock sync: group store list failed; sample peer is \
                     the elected source-host"
                );
                (GroupClockTopology::FlatFanout, None)
            }
        }
    }

    /// Apply a `SourceHostElected` transition. Public so
    /// integration callers (and tests) can drive the
    /// runtime without going through the bus.
    pub async fn apply_source_host_election(
        &self,
        group_id: &str,
        display_name: &str,
        source_host_device_id: Option<&str>,
    ) {
        let happening = {
            let mut g = self.inner.lock().await;
            let is_local = matches!(
                source_host_device_id,
                Some(id) if id == self.local_device_id.0
            );
            let new_quality = match source_host_device_id {
                None => SyncQuality::Unknown,
                Some(_) if is_local => SyncQuality::Locked,
                Some(_) => SyncQuality::Warming,
            };
            let prior_quality = g.states.get(group_id).map(|s| s.quality);
            let entry =
                g.states.entry(group_id.to_string()).or_insert_with(|| {
                    ClockSync {
                        group_id: group_id.to_string(),
                        display_name: display_name.to_string(),
                        source_host_device_id: None,
                        is_local_host: false,
                        offset_ms: 0,
                        uncertainty_ms: 0,
                        last_sync_at_ms: 0,
                        quality: SyncQuality::Unknown,
                    }
                });
            entry.display_name = display_name.to_string();
            entry.source_host_device_id =
                source_host_device_id.map(str::to_string);
            entry.is_local_host = is_local;
            entry.offset_ms = 0;
            entry.uncertainty_ms = 0;
            entry.last_sync_at_ms = if is_local { now_ms() } else { 0 };
            entry.quality = new_quality;
            if prior_quality == Some(new_quality) {
                None
            } else {
                Some(Happening::ClockSyncChanged {
                    group_id: entry.group_id.clone(),
                    display_name: entry.display_name.clone(),
                    source_host_device_id: entry.source_host_device_id.clone(),
                    is_local_host: is_local,
                    offset_ms: entry.offset_ms,
                    uncertainty_ms: entry.uncertainty_ms,
                    quality: serialise_quality(entry.quality),
                    at: std::time::SystemTime::now(),
                })
            }
        };
        if let Some(h) = happening {
            self.emit(h).await;
        }
    }

    /// Drop the per-group state when the group itself is
    /// deleted. Public so integration callers (and tests) can
    /// drive the runtime without going through the bus.
    pub async fn forget_group(&self, group_id: &str) {
        let mut g = self.inner.lock().await;
        g.states.remove(group_id);
    }

    /// Walk every recorded state and flip remote-host
    /// `Locked` entries to `Stale` when their
    /// `last_sync_at_ms` ages past the staleness window.
    /// Idempotent. Public for testing without waiting for
    /// the periodic tick.
    pub async fn evaluate_staleness(&self, now: u64, staleness: Duration) {
        let cutoff = now.saturating_sub(staleness.as_millis() as u64);
        let mut transitions: Vec<Happening> = Vec::new();
        {
            let mut g = self.inner.lock().await;
            for state in g.states.values_mut() {
                if state.is_local_host || state.quality != SyncQuality::Locked {
                    continue;
                }
                if state.last_sync_at_ms == 0 {
                    continue;
                }
                if state.last_sync_at_ms < cutoff {
                    state.quality = SyncQuality::Stale;
                    transitions.push(Happening::ClockSyncChanged {
                        group_id: state.group_id.clone(),
                        display_name: state.display_name.clone(),
                        source_host_device_id: state
                            .source_host_device_id
                            .clone(),
                        is_local_host: false,
                        offset_ms: state.offset_ms,
                        uncertainty_ms: state.uncertainty_ms,
                        quality: serialise_quality(state.quality),
                        at: std::time::SystemTime::now(),
                    });
                }
            }
        }
        for h in transitions {
            self.emit(h).await;
        }
    }

    async fn observe_happening(&self, h: Happening) {
        match h {
            Happening::SourceHostElected {
                group_id,
                display_name,
                source_host_device_id,
                ..
            } => {
                self.apply_source_host_election(
                    &group_id,
                    &display_name,
                    source_host_device_id.as_deref(),
                )
                .await;
            }
            Happening::GroupDeleted { group_id, .. } => {
                self.forget_group(&group_id).await;
            }
            Happening::GroupRenamed {
                group_id,
                display_name,
                ..
            } => {
                let mut g = self.inner.lock().await;
                if let Some(state) = g.states.get_mut(&group_id) {
                    state.display_name = display_name;
                }
            }
            _ => {}
        }
    }

    /// Reseed the in-memory state from `group_store`. Used
    /// when the happenings subscriber falls behind and
    /// recovers — the snapshot is rebuilt against current
    /// truth. Source-host state is left at its prior value
    /// per group; subsequent `SourceHostElected`
    /// notifications correct it.
    async fn reseed(&self) {
        let groups = match self.group_store.list().await {
            Ok(g) => g,
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "clock sync: reseed failed (group store list)"
                );
                return;
            }
        };
        let live_ids: std::collections::HashSet<String> =
            groups.iter().map(|g| g.group_id.0.clone()).collect();
        let mut g = self.inner.lock().await;
        g.states.retain(|k, _| live_ids.contains(k));
        for group in groups {
            g.states.entry(group.group_id.0.clone()).or_insert_with(|| {
                ClockSync {
                    group_id: group.group_id.0.clone(),
                    display_name: group.display_name.clone(),
                    source_host_device_id: None,
                    is_local_host: false,
                    offset_ms: 0,
                    uncertainty_ms: 0,
                    last_sync_at_ms: 0,
                    quality: SyncQuality::Unknown,
                }
            });
        }
    }

    async fn emit(&self, h: Happening) {
        if let Err(e) = self.happenings.emit_durable(h).await {
            tracing::warn!(
                error = %e,
                "clock sync: emit happening failed"
            );
        }
    }
}

/// The one choice of the peer a device syncs to. `shape` is the
/// clock shape of the group that carries the device, `source_host` is
/// the elected source-host, and `subgroup_leader` is the effective
/// leader of the member group the device is in, or `None` when the
/// device has no leader to sync to (it is that leader, it is a direct
/// member of the top group, or the leader cannot be named).
///
/// A flat shape always syncs to the source-host. A two-hop shape syncs
/// to the subgroup leader when there is one, and to the source-host
/// otherwise.
pub(crate) fn sync_peer<'a>(
    shape: GroupClockTopology,
    source_host: &'a str,
    subgroup_leader: Option<&'a str>,
) -> &'a str {
    match (shape, subgroup_leader) {
        (GroupClockTopology::TwoHop, Some(leader)) => leader,
        _ => source_host,
    }
}

/// Read the shape and the subgroup leader for `local` in `group_id`
/// from the groups at hand.
///
/// The shape is the sole parent's `clock_topology` when `group_id` is a
/// member group of exactly one group, and the group's own shape when it
/// has no parent. The leader is the group's `effective_leader`, named
/// only when exactly one parent holds the group, `local` is a device
/// member of it, and `local` is not that leader. Two parents name no
/// leader, and neither does a group with no effective leader.
pub(crate) fn subgroup_leader_for<'a>(
    groups: &'a [Group],
    group_id: &str,
    local: &str,
) -> (GroupClockTopology, Option<&'a str>) {
    let own = groups.iter().find(|g| g.group_id.as_str() == group_id);
    let own_shape =
        own.map_or(GroupClockTopology::FlatFanout, |g| g.clock_topology);
    let mut parents = groups
        .iter()
        .filter(|g| g.member_groups.iter().any(|m| m == group_id));
    let (Some(parent), None) = (parents.next(), parents.next()) else {
        return (own_shape, None);
    };
    let leader = own
        .filter(|g| g.members.iter().any(|m| m == local))
        .and_then(|g| g.effective_leader.as_deref())
        .filter(|leader| *leader != local);
    (parent.clock_topology, leader)
}

fn serialise_quality(q: SyncQuality) -> String {
    match q {
        SyncQuality::Unknown => "unknown".to_string(),
        SyncQuality::Warming => "warming".to_string(),
        SyncQuality::Locked => "locked".to_string(),
        SyncQuality::Stale => "stale".to_string(),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistence::{MemoryPersistenceStore, PersistenceStore};

    fn build_runtime(local_id: &str) -> Arc<ClockSyncRuntime> {
        let persistence: Arc<dyn PersistenceStore> =
            Arc::new(MemoryPersistenceStore::default());
        let bus = Arc::new(HappeningBus::with_capacity(64));
        let groups = Arc::new(GroupStore::new(
            Arc::clone(&persistence),
            Arc::clone(&bus),
        ));
        Arc::new(ClockSyncRuntime::new(
            bus,
            groups,
            DeviceId(local_id.to_string()),
            ClockSyncConfig::default(),
        ))
    }

    #[tokio::test]
    async fn election_for_local_host_sets_locked_with_zero_offset() {
        let runtime = build_runtime("local-id");
        runtime
            .apply_source_host_election("g1", "Lounge", Some("local-id"))
            .await;
        let state = runtime.get("g1").await.unwrap();
        assert_eq!(state.quality, SyncQuality::Locked);
        assert!(state.is_local_host);
        assert_eq!(state.offset_ms, 0);
        assert_eq!(state.uncertainty_ms, 0);
    }

    #[tokio::test]
    async fn election_for_remote_host_sets_warming() {
        let runtime = build_runtime("local-id");
        runtime
            .apply_source_host_election("g1", "Lounge", Some("remote-id"))
            .await;
        let state = runtime.get("g1").await.unwrap();
        assert_eq!(state.quality, SyncQuality::Warming);
        assert!(!state.is_local_host);
        assert_eq!(state.source_host_device_id.as_deref(), Some("remote-id"));
    }

    #[tokio::test]
    async fn election_with_no_host_sets_unknown() {
        let runtime = build_runtime("local-id");
        runtime
            .apply_source_host_election("g1", "Lounge", None)
            .await;
        let state = runtime.get("g1").await.unwrap();
        assert_eq!(state.quality, SyncQuality::Unknown);
        assert!(!state.is_local_host);
        assert!(state.source_host_device_id.is_none());
    }

    #[tokio::test]
    async fn record_sync_sample_locks_warming_remote() {
        let runtime = build_runtime("local-id");
        runtime
            .apply_source_host_election("g1", "Lounge", Some("remote-id"))
            .await;
        runtime
            .record_sync_sample("g1", "remote-id", 12, 3, 1_000_000)
            .await;
        let state = runtime.get("g1").await.unwrap();
        assert_eq!(state.quality, SyncQuality::Locked);
        assert_eq!(state.offset_ms, 12);
        assert_eq!(state.uncertainty_ms, 3);
        assert_eq!(state.last_sync_at_ms, 1_000_000);
    }

    #[tokio::test]
    async fn record_sync_sample_drops_when_source_host_mismatches() {
        let runtime = build_runtime("local-id");
        runtime
            .apply_source_host_election("g1", "Lounge", Some("remote-a"))
            .await;
        runtime
            .record_sync_sample("g1", "remote-b", 99, 1, 1_000_000)
            .await;
        let state = runtime.get("g1").await.unwrap();
        // Sample dropped — quality stays warming.
        assert_eq!(state.quality, SyncQuality::Warming);
    }

    #[tokio::test]
    async fn record_sync_sample_is_no_op_when_local_is_host() {
        let runtime = build_runtime("local-id");
        runtime
            .apply_source_host_election("g1", "Lounge", Some("local-id"))
            .await;
        // Even if a stray sample comes in claiming the local
        // id, ignore it — there is nothing to synchronise.
        runtime
            .record_sync_sample("g1", "local-id", 999, 9, 1_000_000)
            .await;
        let state = runtime.get("g1").await.unwrap();
        assert_eq!(state.offset_ms, 0);
        assert_eq!(state.uncertainty_ms, 0);
    }

    #[tokio::test]
    async fn evaluate_staleness_flips_locked_to_stale() {
        let runtime = build_runtime("local-id");
        runtime
            .apply_source_host_election("g1", "Lounge", Some("remote-id"))
            .await;
        runtime
            .record_sync_sample("g1", "remote-id", 5, 2, 1_000)
            .await;
        // Now is far past the sample's last_sync_at_ms +
        // staleness window.
        runtime
            .evaluate_staleness(1_000_000, Duration::from_secs(30))
            .await;
        let state = runtime.get("g1").await.unwrap();
        assert_eq!(state.quality, SyncQuality::Stale);
        // Offset still surfaced for diagnostic visibility.
        assert_eq!(state.offset_ms, 5);
    }

    #[tokio::test]
    async fn evaluate_staleness_skips_local_host() {
        let runtime = build_runtime("local-id");
        runtime
            .apply_source_host_election("g1", "Lounge", Some("local-id"))
            .await;
        runtime
            .evaluate_staleness(1_000_000_000, Duration::from_secs(30))
            .await;
        let state = runtime.get("g1").await.unwrap();
        // Local host stays Locked irrespective of clock age.
        assert_eq!(state.quality, SyncQuality::Locked);
    }

    #[tokio::test]
    async fn forget_group_drops_state() {
        let runtime = build_runtime("local-id");
        runtime
            .apply_source_host_election("g1", "Lounge", Some("local-id"))
            .await;
        assert!(runtime.get("g1").await.is_some());
        runtime.forget_group("g1").await;
        assert!(runtime.get("g1").await.is_none());
    }

    #[tokio::test]
    async fn election_to_remote_resets_offset_to_warming() {
        let runtime = build_runtime("local-id");
        runtime
            .apply_source_host_election("g1", "Lounge", Some("remote-a"))
            .await;
        runtime
            .record_sync_sample("g1", "remote-a", 7, 1, 1_000)
            .await;
        // Now election flips to a different remote.
        runtime
            .apply_source_host_election("g1", "Lounge", Some("remote-b"))
            .await;
        let state = runtime.get("g1").await.unwrap();
        // New host: state resets to Warming with zero offset.
        assert_eq!(state.quality, SyncQuality::Warming);
        assert_eq!(state.offset_ms, 0);
        assert_eq!(state.uncertainty_ms, 0);
        assert_eq!(state.last_sync_at_ms, 0);
        assert_eq!(state.source_host_device_id.as_deref(), Some("remote-b"));
    }

    // ---- the peer a device syncs to ----

    use crate::groups::GroupId;

    fn group(id: &str, members: &[&str], member_groups: &[&str]) -> Group {
        Group {
            group_id: GroupId(id.to_string()),
            display_name: id.to_string(),
            members: members.iter().map(|m| m.to_string()).collect(),
            created_at_ms: 0,
            modified_at_ms: 0,
            pinned_source_host: None,
            effective_leader: members.iter().min().map(|m| m.to_string()),
            leader_ms: 200,
            member_groups: member_groups
                .iter()
                .map(|m| m.to_string())
                .collect(),
            clock_topology: GroupClockTopology::FlatFanout,
            member_delays: Vec::new(),
        }
    }

    fn with_shape(mut g: Group, shape: GroupClockTopology) -> Group {
        g.clock_topology = shape;
        g
    }

    #[test]
    fn flat_fanout_always_names_the_source_host() {
        for leader in [None, Some("lead")] {
            assert_eq!(
                sync_peer(GroupClockTopology::FlatFanout, "host", leader),
                "host"
            );
        }
    }

    #[test]
    fn two_hop_names_the_leader_when_there_is_one() {
        assert_eq!(
            sync_peer(GroupClockTopology::TwoHop, "host", Some("lead")),
            "lead"
        );
    }

    #[test]
    fn two_hop_without_a_leader_names_the_source_host() {
        assert_eq!(sync_peer(GroupClockTopology::TwoHop, "host", None), "host");
    }

    #[test]
    fn a_member_of_a_subgroup_under_a_two_hop_parent_reads_its_leader() {
        let groups = vec![
            with_shape(
                group("top", &["t1"], &["sub"]),
                GroupClockTopology::TwoHop,
            ),
            group("sub", &["a-lead", "me"], &[]),
        ];
        assert_eq!(
            subgroup_leader_for(&groups, "sub", "me"),
            (GroupClockTopology::TwoHop, Some("a-lead"))
        );
    }

    #[test]
    fn the_subgroup_leader_names_no_leader() {
        let groups = vec![
            with_shape(
                group("top", &["t1"], &["sub"]),
                GroupClockTopology::TwoHop,
            ),
            group("sub", &["a-lead", "me"], &[]),
        ];
        assert_eq!(
            subgroup_leader_for(&groups, "sub", "a-lead"),
            (GroupClockTopology::TwoHop, None)
        );
    }

    #[test]
    fn a_direct_member_of_the_top_group_names_no_leader() {
        let groups = vec![
            with_shape(
                group("top", &["t1", "me"], &["sub"]),
                GroupClockTopology::TwoHop,
            ),
            group("sub", &["a-lead"], &[]),
        ];
        assert_eq!(
            subgroup_leader_for(&groups, "top", "me"),
            (GroupClockTopology::TwoHop, None)
        );
    }

    #[test]
    fn two_parents_name_no_leader() {
        let groups = vec![
            with_shape(
                group("top-a", &["t1"], &["sub"]),
                GroupClockTopology::TwoHop,
            ),
            with_shape(
                group("top-b", &["t2"], &["sub"]),
                GroupClockTopology::TwoHop,
            ),
            group("sub", &["a-lead", "me"], &[]),
        ];
        assert_eq!(subgroup_leader_for(&groups, "sub", "me").1, None);
    }

    #[test]
    fn a_subgroup_with_no_effective_leader_names_none() {
        let mut sub = group("sub", &["a-lead", "me"], &[]);
        sub.effective_leader = None;
        let groups = vec![
            with_shape(
                group("top", &["t1"], &["sub"]),
                GroupClockTopology::TwoHop,
            ),
            sub,
        ];
        assert_eq!(subgroup_leader_for(&groups, "sub", "me").1, None);
    }

    #[test]
    fn a_device_outside_the_subgroup_names_no_leader() {
        let groups = vec![
            with_shape(
                group("top", &["t1"], &["sub"]),
                GroupClockTopology::TwoHop,
            ),
            group("sub", &["a-lead", "b"], &[]),
        ];
        assert_eq!(subgroup_leader_for(&groups, "sub", "me").1, None);
    }

    #[test]
    fn the_shape_is_the_parents_when_there_is_one_parent() {
        // The subgroup's own record says two-hop and the parent's says
        // flat: the parent's is the one read.
        let groups = vec![
            group("top", &["t1"], &["sub"]),
            with_shape(
                group("sub", &["a-lead", "me"], &[]),
                GroupClockTopology::TwoHop,
            ),
        ];
        assert_eq!(
            subgroup_leader_for(&groups, "sub", "me").0,
            GroupClockTopology::FlatFanout
        );
    }

    #[test]
    fn the_shape_is_the_groups_own_when_there_is_no_parent() {
        let groups = vec![with_shape(
            group("solo", &["a", "me"], &[]),
            GroupClockTopology::TwoHop,
        )];
        assert_eq!(
            subgroup_leader_for(&groups, "solo", "me"),
            (GroupClockTopology::TwoHop, None)
        );
        assert_eq!(
            subgroup_leader_for(&groups, "gone", "me"),
            (GroupClockTopology::FlatFanout, None)
        );
    }

    /// A runtime that shares its group store with the test.
    fn build_runtime_with_store(
        local_id: &str,
    ) -> (Arc<ClockSyncRuntime>, Arc<GroupStore>) {
        let persistence: Arc<dyn PersistenceStore> =
            Arc::new(MemoryPersistenceStore::default());
        let bus = Arc::new(HappeningBus::with_capacity(64));
        let groups = Arc::new(GroupStore::new(
            Arc::clone(&persistence),
            Arc::clone(&bus),
        ));
        let runtime = Arc::new(ClockSyncRuntime::new(
            bus,
            Arc::clone(&groups),
            DeviceId(local_id.to_string()),
            ClockSyncConfig::default(),
        ));
        (runtime, groups)
    }

    /// A top group of `top_devices` devices holding one subgroup of the
    /// named devices. Returns (top id, subgroup id).
    async fn top_with_subgroup(
        store: &GroupStore,
        top_devices: usize,
        sub_devices: &[&str],
    ) -> (String, String) {
        let tops: Vec<String> =
            (0..top_devices).map(|i| format!("t{i:02}")).collect();
        let top = store.create("Top", &tops).await.unwrap();
        let subs: Vec<String> =
            sub_devices.iter().map(|d| d.to_string()).collect();
        let sub = store.create("Sub", &subs).await.unwrap();
        store
            .add_member_group(top.group_id.as_str(), sub.group_id.as_str())
            .await
            .unwrap();
        (top.group_id.0.clone(), sub.group_id.0.clone())
    }

    /// Feed one sample naming `peer` and say whether it was kept.
    async fn sample_kept(
        runtime: &ClockSyncRuntime,
        group_id: &str,
        peer: &str,
    ) -> bool {
        runtime
            .record_sync_sample(group_id, peer, 7, 1, 1_000)
            .await;
        runtime.get(group_id).await.unwrap().quality == SyncQuality::Locked
    }

    #[tokio::test]
    async fn flat_fanout_keeps_only_the_source_host() {
        let (runtime, store) = build_runtime_with_store("me");
        let (_, sub) = top_with_subgroup(&store, 3, &["a-lead", "me"]).await;
        runtime
            .apply_source_host_election(&sub, "Sub", Some("host"))
            .await;
        // A flat parent: the leader's sample is the wrong peer.
        assert!(!sample_kept(&runtime, &sub, "a-lead").await);
        assert!(!sample_kept(&runtime, &sub, "stranger").await);
        assert!(sample_kept(&runtime, &sub, "host").await);
    }

    #[tokio::test]
    async fn a_two_hop_member_keeps_only_its_leader() {
        let (runtime, store) = build_runtime_with_store("me");
        let (top, sub) = top_with_subgroup(&store, 30, &["a-lead", "me"]).await;
        assert_eq!(
            store.get(&top).await.unwrap().unwrap().clock_topology,
            GroupClockTopology::TwoHop
        );
        runtime
            .apply_source_host_election(&sub, "Sub", Some("host"))
            .await;
        assert!(!sample_kept(&runtime, &sub, "host").await);
        assert!(!sample_kept(&runtime, &sub, "stranger").await);
        assert!(sample_kept(&runtime, &sub, "a-lead").await);
        let state = runtime.get(&sub).await.unwrap();
        assert_eq!(state.offset_ms, 7);
    }

    #[tokio::test]
    async fn a_two_hop_leader_keeps_only_the_source_host() {
        let (runtime, store) = build_runtime_with_store("a-lead");
        let (_, sub) = top_with_subgroup(&store, 30, &["a-lead", "me"]).await;
        runtime
            .apply_source_host_election(&sub, "Sub", Some("host"))
            .await;
        assert!(!sample_kept(&runtime, &sub, "me").await);
        assert!(!sample_kept(&runtime, &sub, "stranger").await);
        assert!(sample_kept(&runtime, &sub, "host").await);
    }

    #[tokio::test]
    async fn a_direct_member_of_a_two_hop_top_group_keeps_only_the_source_host()
    {
        let (runtime, store) = build_runtime_with_store("t05");
        let (top, _) = top_with_subgroup(&store, 30, &["a-lead", "me"]).await;
        runtime
            .apply_source_host_election(&top, "Top", Some("t00"))
            .await;
        assert!(!sample_kept(&runtime, &top, "a-lead").await);
        assert!(sample_kept(&runtime, &top, "t00").await);
    }

    #[tokio::test]
    async fn a_dropped_sample_leaves_the_state_as_it_was() {
        let (runtime, store) = build_runtime_with_store("me");
        let (_, sub) = top_with_subgroup(&store, 30, &["a-lead", "me"]).await;
        runtime
            .apply_source_host_election(&sub, "Sub", Some("host"))
            .await;
        assert!(sample_kept(&runtime, &sub, "a-lead").await);
        runtime.record_sync_sample(&sub, "host", 99, 9, 2_000).await;
        let state = runtime.get(&sub).await.unwrap();
        assert_eq!(state.offset_ms, 7);
        assert_eq!(state.uncertainty_ms, 1);
        assert_eq!(state.last_sync_at_ms, 1_000);
    }

    /// The record_sync_sample rustdoc: a sample is kept only for the
    /// peer the device syncs to. Wrapped comment lines are read as one
    /// sentence.
    #[test]
    fn the_sample_doc_names_the_peer_and_not_only_the_host() {
        let flat = include_str!("clock_sync.rs")
            .lines()
            .map(|l| {
                l.trim_start()
                    .trim_start_matches("///")
                    .trim_start_matches("//!")
                    .trim_start_matches("//")
                    .trim()
            })
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        // Built from parts so this test's own source cannot satisfy,
        // or trip, the check on this file.
        let kept = [
            "a", "sample", "is", "kept", "only", "when", "it", "names", "the",
            "peer", "this", "device", "syncs", "to",
        ]
        .join(" ");
        let stale = [
            "samples",
            "whose",
            "`source_host_device_id`",
            "does",
            "not",
            "match",
            "the",
            "currently-elected",
            "source-host",
            "are",
            "dropped",
        ]
        .join(" ");
        let leader = [
            "syncs",
            "to",
            "that",
            "leader.",
            "`source_host_device_id`",
            "is",
            "the",
            "peer",
            "the",
            "sample",
            "was",
            "measured",
            "against",
        ]
        .join(" ");
        assert_eq!(flat.matches(&kept).count(), 1);
        assert!(!flat.contains(&stale));
        assert!(flat.contains(&leader));
    }

    // ---- the peer a probe is sent to ----

    #[tokio::test]
    async fn the_probe_peer_is_the_peer_a_sample_is_kept_for() {
        // (local device, top devices, group read, host, expected peer)
        let cases: [(&str, usize, bool, &str, &str); 4] = [
            // A flat parent: the source host.
            ("me", 3, true, "host", "host"),
            // A two-hop member: its subgroup leader.
            ("me", 30, true, "host", "a-lead"),
            // A two-hop leader: the source host.
            ("a-lead", 30, true, "host", "host"),
            // A direct member of a two-hop top group: the source host.
            ("t05", 30, false, "t00", "t00"),
        ];
        for (local, top_devices, read_sub, host, expected) in cases {
            let (runtime, store) = build_runtime_with_store(local);
            let (top, sub) =
                top_with_subgroup(&store, top_devices, &["a-lead", "me"]).await;
            let group = if read_sub { sub } else { top };
            runtime
                .apply_source_host_election(&group, "G", Some(host))
                .await;
            let peer = runtime.sync_peer_for(&group).await;
            assert_eq!(peer.as_deref(), Some(expected), "{local}/{host}");
            // The sample for that peer is the one that is kept.
            assert!(sample_kept(&runtime, &group, expected).await);
        }
    }

    #[tokio::test]
    async fn no_probe_peer_without_a_remote_source_host() {
        let (runtime, store) = build_runtime_with_store("me");
        let (_, sub) = top_with_subgroup(&store, 30, &["a-lead", "me"]).await;
        // No state yet.
        assert_eq!(runtime.sync_peer_for(&sub).await, None);
        // No source-host elected.
        runtime.apply_source_host_election(&sub, "Sub", None).await;
        assert_eq!(runtime.sync_peer_for(&sub).await, None);
        // This node is the source-host: it probes nobody.
        runtime
            .apply_source_host_election(&sub, "Sub", Some("me"))
            .await;
        assert_eq!(runtime.sync_peer_for(&sub).await, None);
    }
}
