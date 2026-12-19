// Copyright (c) 2026 Just a Nerd
// SPDX-License-Identifier: BUSL-1.1

//! Multi-room group entity — typed multi-device sets.
//!
//! A group is one logical playback target spanning one or
//! more devices. Operators construct groups to issue verbs
//! at the room-level rather than per-device — playing a
//! listening plan to "Whole House" dispatches to every
//! device in the group's member set under a single source-
//! host (elected by a later sub-primitive).
//!
//! The framework owns the group substrate and the typed
//! group lifecycle operations (create / rename / add member
//! / remove member / delete). Member device ids are opaque
//! UUIDv4 strings naming either the local node (per
//! [`evo_primitives::DeviceId`]) or any remote peer
//! (per [`crate::discovery::DiscoveredPeer`]). Groups can
//! overlap; one device may be a member of several groups.
//!
//! Subsequent multi-room sub-primitives consume this
//! substrate:
//!
//! - Source-host election picks a source device per group
//!   from its membership.
//! - The network audio plane fan-outs from the source-host
//!   to the other group members.
//! - Verb targeting routes group-addressed verbs through
//!   the elected source-host with the framework cascading to
//!   the rest of the group.
//!
//! Display name discipline mirrors [`crate::device_identity`]:
//! non-empty after trim, at most 128 chars.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::happenings::{Happening, HappeningBus};
use crate::persistence::{
    check_member_delay_ms, clock_topology_for_devices, GroupClockTopology,
    PersistedGroup, PersistedGroupMember, PersistedGroupMemberKind,
    PersistenceError, PersistenceStore, DEFAULT_GROUP_LEADER_MS,
};

/// Maximum length of a group display name (operator-editable).
pub const MAX_GROUP_DISPLAY_NAME_CHARS: usize = 128;

/// Canonical stable group identifier. UUIDv4 token form.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GroupId(pub String);

impl GroupId {
    /// Generate a fresh group id (UUIDv4).
    pub fn generate() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }

    /// Returns the canonical id as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Multi-room group: id + display + member device ids +
/// audit timestamps. Membership is exposed as a flat
/// `Vec<String>` of device ids alongside the typed group
/// shape; the substrate stores it relationally for query
/// efficiency, but consumers see the consolidated form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    /// Canonical stable id.
    pub group_id: GroupId,
    /// Operator-editable display name.
    pub display_name: String,
    /// Member device ids. Order preserves `joined_at_ms`
    /// ascending (insertion order); the substrate enforces
    /// uniqueness on (group_id, device_id) so duplicates
    /// cannot accumulate.
    pub members: Vec<String>,
    /// Wall-clock millisecond timestamp the group was
    /// created.
    pub created_at_ms: u64,
    /// Wall-clock millisecond timestamp of the most recent
    /// edit (rename, member add, member remove).
    pub modified_at_ms: u64,
    /// Operator-pinned source-host device id, or `None` when
    /// no pin is active. When `Some`, the election runtime
    /// respects this device as the source-host while it
    /// remains a live group member; when `None`, election
    /// uses its standard candidate-min rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_source_host: Option<String>,
    /// Effective group leader (source-host) computed from the
    /// chain projection alone. Resolution order:
    ///   1. Operator-pinned source-host
    ///      (`LeaderProjection.pinned_source_host`).
    ///   2. Explicit leader set by a `SetGroupLeader` chain
    ///      witness (`LeaderProjection.explicit_leader`).
    ///   3. Canonical-min device id over the group's member
    ///      list (deterministic chain-only derivation).
    ///   4. `None` only when the group has no members.
    ///
    /// Every consumer of the group wire shape reads this
    /// single field for "who is the leader" — the chain
    /// projection is byte-equal across seats, so every
    /// device's UI surfaces the same name. The per-seat
    /// election runtime cache is NOT consulted by this
    /// field; that cache exists for liveness-aware fallback
    /// and is not the canonical record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_leader: Option<String>,
    /// Operator-declared per-group multi-room latency budget
    /// in milliseconds. The multi-room plugin reads this on
    /// every render frame to size its playback buffer and
    /// clock-sync deadline; the `admin multiroom set-leader-ms`
    /// wire op writes it. Default 200 ms.
    #[serde(default = "default_leader_ms_for_group")]
    pub leader_ms: u32,
    /// Group ids of the groups that are members of this group,
    /// never device ids: [`Self::members`] stays device ids. Depth
    /// stops at two, so a group listed here holds no groups of its
    /// own. Always serialized; empty for a group with no member
    /// groups.
    #[serde(default)]
    pub member_groups: Vec<String>,
    /// How clock sync is shaped for this group, chosen from the
    /// number of distinct devices in it: the group's own device
    /// members plus the device members of each group in
    /// [`Self::member_groups`], no further. Thirty devices or fewer
    /// is `flat_fanout`; thirty-one or more is `two_hop`. Derived
    /// on read, never stored. Always serialized.
    #[serde(default = "default_clock_topology_for_group")]
    pub clock_topology: GroupClockTopology,
    /// The delay of each current member: devices in
    /// [`Self::members`] order, then groups in
    /// [`Self::member_groups`] order. A member with no delay set
    /// reads 0. Always serialized. The receiver adds this device's own
    /// device-kind delay to its render time, and a group-kind delay is
    /// the parent delay for the devices in that member group, and is
    /// not added as this device's own delay.
    #[serde(default)]
    pub member_delays: Vec<MemberDelay>,
}

/// One entry of [`Group::member_delays`]: the delay of a member,
/// named by kind and id. A device and a group that share an id
/// string have separate entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberDelay {
    /// Whether the member is a device or a group.
    pub kind: evo_witness::GroupMemberKind,
    /// Device id or group id of the member.
    pub member_id: String,
    /// Delay in milliseconds, 0 through 2000.
    pub delay_ms: u32,
}

/// The delays of a group's current members, in record order. `delay`
/// answers for one member; a member it knows nothing about reads 0.
fn member_delay_entries(
    members: &[String],
    member_groups: &[String],
    mut delay: impl FnMut(evo_witness::GroupMemberKind, &str) -> u32,
) -> Vec<MemberDelay> {
    use evo_witness::GroupMemberKind;
    let mut out = Vec::with_capacity(members.len() + member_groups.len());
    for id in members {
        out.push(MemberDelay {
            kind: GroupMemberKind::Device,
            member_id: id.clone(),
            delay_ms: delay(GroupMemberKind::Device, id),
        });
    }
    for id in member_groups {
        out.push(MemberDelay {
            kind: GroupMemberKind::Group,
            member_id: id.clone(),
            delay_ms: delay(GroupMemberKind::Group, id),
        });
    }
    out
}

fn persisted_kind(
    kind: evo_witness::GroupMemberKind,
) -> PersistedGroupMemberKind {
    match kind {
        evo_witness::GroupMemberKind::Device => {
            PersistedGroupMemberKind::Device
        }
        evo_witness::GroupMemberKind::Group => PersistedGroupMemberKind::Group,
    }
}

fn default_leader_ms_for_group() -> u32 {
    DEFAULT_GROUP_LEADER_MS
}

fn default_clock_topology_for_group() -> GroupClockTopology {
    GroupClockTopology::FlatFanout
}

/// Clock shape of a projected group: its own device ids plus the
/// device ids of each member group, no further. The chooser is the
/// persistence layer's, so the count rule is written once.
fn projected_clock_topology(
    projection: &crate::domain_witness::projection::DomainStateView,
    group: &crate::domain_witness::projection::GroupProjection,
) -> GroupClockTopology {
    let own = group.members.iter().map(String::as_str);
    let nested = group
        .member_groups
        .iter()
        .filter_map(|id| projection.groups.get(id))
        .flat_map(|g| g.members.iter().map(String::as_str));
    clock_topology_for_devices(own.chain(nested))
}

/// Split persisted member rows into device ids and group ids.
fn split_persisted_members(
    rows: Vec<PersistedGroupMember>,
) -> (Vec<String>, Vec<String>) {
    let mut devices = Vec::new();
    let mut groups = Vec::new();
    for row in rows {
        match row.kind {
            PersistedGroupMemberKind::Device => devices.push(row.member_id),
            PersistedGroupMemberKind::Group => groups.push(row.member_id),
        }
    }
    (devices, groups)
}

/// Substrate-mutation event the GroupStore emits on its
/// subscription channel. Plugins reactive-only-mode subscribe
/// via [`GroupStore::subscribe`] and react in-place to each
/// event without lifecycle churn.
///
/// Events are emitted on the framework's broadcast channel
/// with drop-oldest semantics; a slow plugin's missed events
/// are non-fatal — the plugin re-reads the GroupStore on its
/// next operational cycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupChange {
    /// A group was created (new id minted or upserted as new).
    /// Carries the full Group projection so subscribers do not
    /// need a follow-up read.
    Created(Group),
    /// A group's display-name, member list, pin, or leader_ms
    /// changed. Carries the full post-mutation Group.
    Updated(Group),
    /// A group was deleted. Carries the canonical id so
    /// subscribers can release any per-group state they hold.
    Deleted(GroupId),
}

/// Subscription broadcast channel capacity. Sized for the
/// expected operator-paced GroupStore mutation rate (rare:
/// minutes between operator gestures) with headroom for
/// reactive-only plugins that consume the events on their own
/// task; on overflow the channel drops oldest events.
const GROUP_SUBSCRIBER_CAPACITY: usize = 32;

/// Outcome of an atomic cross-group move. Wire-op response
/// shape for `move_group_member`; carries both groups' post-move
/// membership and the source-dissolved flag so the operator
/// surface knows whether the source group still exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveOutcome {
    /// Canonical id of the source group.
    pub from_group_id: String,
    /// Canonical id of the target group.
    pub to_group_id: String,
    /// Canonical id of the moved device.
    pub device_id: String,
    /// Member device ids the source group has after the move.
    /// Empty when `source_dissolved` is `true`.
    pub from_members_after: Vec<String>,
    /// Member device ids the target group has after the move.
    pub to_members_after: Vec<String>,
    /// `true` when removing the device dropped the source
    /// group below the 2-member floor; the source group was
    /// dissolved as part of the same atomic transaction.
    pub source_dissolved: bool,
}

/// Errors raised by [`GroupStore`].
#[derive(Debug, thiserror::Error)]
pub enum GroupError {
    /// Underlying persistence error.
    #[error("persistence error: {0}")]
    Persistence(#[from] PersistenceError),
    /// Operator submitted an invalid display name (empty or
    /// excessively long).
    #[error("display_name validation: {0}")]
    InvalidDisplayName(String),
    /// Operator submitted an empty member list at group
    /// creation time. Single-device groups are valid (a
    /// degenerate group of one), but a zero-member group is
    /// a typo and refused.
    #[error("group creation requires at least one member device")]
    EmptyMembership,
    /// Operator referenced a group id that does not exist.
    #[error("group not found: {0}")]
    NotFound(String),
    /// Operator attempted to remove the last remaining
    /// member from a group. Use `delete_group` to dispose
    /// of the empty group.
    #[error(
        "cannot remove the last member of a group; delete the group instead"
    )]
    LastMember,
    /// Operator submitted a malformed member device id
    /// (empty after trim).
    #[error("member device id must not be empty")]
    InvalidMemberId,
    /// Operator attempted to admit a device that is not a
    /// currently-admitted domain member. The trust ledger
    /// is the authoritative roster; admissions of
    /// non-domain-members are refused at the framework
    /// boundary.
    #[error("device not in domain trust ledger: {0}")]
    DeviceNotInDomain(String),
    /// Operator-driven `remove_member` targeted the current
    /// source-host AND the post-removal member count would
    /// still be \u{2265} 2. The framework refuses to
    /// auto-elect a successor — operator must call
    /// `select_group_leader_successor` (or
    /// `cancel_group_leader_successor`) before the removal
    /// commits. The error carries the eligible successor set
    /// so the caller can surface the picker.
    #[error(
        "removing the current leader requires explicit successor selection"
    )]
    SuccessorRequired {
        /// Canonical id of the leader the operator is
        /// removing.
        departing_device_id: String,
        /// Canonical ids the operator may pick as successor.
        eligible_member_ids: Vec<String>,
    },
    /// Operator named a successor in
    /// `select_group_leader_successor` who is not a current
    /// group member (or is the departing leader).
    #[error("successor {0} is not an eligible group member")]
    SuccessorNotEligible(String),
    /// Operator-supplied leader_ms is outside the substrate's
    /// admissible range. Bounds are 10..=5000 ms — tight enough
    /// to be operationally meaningful, wide enough to admit
    /// every realistic backhaul scenario; values outside this
    /// band are almost always a unit-confusion typo.
    #[error("leader_ms {0} ms outside admissible range 10..=5000")]
    InvalidLeaderMs(u32),
    /// Chain-append failed when the operation tried to record
    /// the gesture on the domain-witness chain. Carries the
    /// runtime's structured error so callers can distinguish
    /// stale-chain (which the inbound pump reconciles on the
    /// next propagation cycle) from a permanent failure.
    #[error("chain append: {0}")]
    Chain(String),
}

/// Persistence-backed accessor for the multi-room group
/// substrate. Constructed once at boot.
///
/// When a [`crate::domain_witness::runtime::
/// DomainWitnessRuntime`] is bound via
/// [`Self::set_witness_runtime`], read paths
/// ([`Self::list`], [`Self::get`]) project group state from
/// the chain instead of the legacy persistence table. The
/// chain is the singular source of truth for group state
/// in the substrate; this binding tells the store to use
/// it. The runtime is held in an [`arc_swap::ArcSwapOption`]
/// so it can be bound after the store is already wrapped in
/// an `Arc` (the construction ordering in `lib.rs::run` has
/// `GroupStore` instantiated before `DomainWitnessRuntime`).
pub struct GroupStore {
    persistence: Arc<dyn PersistenceStore>,
    happenings: Arc<HappeningBus>,
    witness_runtime: arc_swap::ArcSwapOption<
        crate::domain_witness::runtime::DomainWitnessRuntime,
    >,
    /// Broadcast channel for GroupChange events. Plugins
    /// declaring reactive-only lifecycle mode subscribe to
    /// observe membership / leader_ms / pin mutations without
    /// requiring a plugin reload. Drop-oldest semantics on
    /// overflow; slow subscribers re-read the store on their
    /// next operational cycle.
    change_tx: broadcast::Sender<GroupChange>,
}

impl std::fmt::Debug for GroupStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GroupStore").finish_non_exhaustive()
    }
}

impl GroupStore {
    /// Construct a store wrapping the supplied persistence
    /// handle and happenings bus.
    pub fn new(
        persistence: Arc<dyn PersistenceStore>,
        happenings: Arc<HappeningBus>,
    ) -> Self {
        let (change_tx, _) = broadcast::channel(GROUP_SUBSCRIBER_CAPACITY);
        Self {
            persistence,
            happenings,
            witness_runtime: arc_swap::ArcSwapOption::const_empty(),
            change_tx,
        }
    }

    /// Subscribe to GroupChange events. Each subscriber
    /// receives a clone of every Created / Updated / Deleted
    /// event the store emits. Drop-oldest semantics on the
    /// underlying broadcast channel; slow subscribers re-read
    /// the store on the next operational cycle to recover
    /// missed events.
    pub fn subscribe(&self) -> broadcast::Receiver<GroupChange> {
        self.change_tx.subscribe()
    }

    /// Set the per-group leader_ms latency budget. Validates
    /// the new value (>= 10 ms, <= 5000 ms — bounds the
    /// substrate against operator typos). Emits a
    /// `GroupLeaderMsChanged` happening on real change; no-op +
    /// no happening when the new value equals the prior value.
    pub async fn set_leader_ms(
        &self,
        group_id: &str,
        leader_ms: u32,
    ) -> Result<Group, GroupError> {
        if !(10..=5000).contains(&leader_ms) {
            return Err(GroupError::InvalidLeaderMs(leader_ms));
        }
        // Pre-existence + prior-value read via the canonical
        // path so a non-originator seat (chain projection has
        // the group, local persistence does not) succeeds.
        let prior_group = self
            .get(group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(group_id.to_string()))?;
        let prior = prior_group.leader_ms;
        if prior != leader_ms {
            self.chain_append(evo_witness::DomainStateOp::SetGroupLeaderMs {
                group_id: group_id.to_string(),
                leader_ms,
            })
            .await?;
            // Persistence write-through only when chain is not
            // canonical (test fixtures / pre-binding boot
            // window). In production with chain bound, the
            // SetGroupLeaderMs witness IS the durable record.
            if !self.chain_is_canonical() {
                if let Some(mut row) =
                    self.persistence.get_group(group_id).await?
                {
                    row.leader_ms = leader_ms;
                    row.modified_at_ms = now_ms();
                    self.persistence.put_group(row).await?;
                }
            }
        }
        let group = self
            .get(group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(group_id.to_string()))?;
        if prior != leader_ms {
            self.emit(Happening::GroupLeaderMsChanged {
                group_id: group_id.to_string(),
                display_name: group.display_name.clone(),
                prior_leader_ms: prior,
                new_leader_ms: leader_ms,
                at: std::time::SystemTime::now(),
            })
            .await;
            self.broadcast(GroupChange::Updated(group.clone()));
        }
        Ok(group)
    }

    fn broadcast(&self, change: GroupChange) {
        let _ = self.change_tx.send(change);
    }

    /// Bind a domain witness runtime so read paths project
    /// from the chain. Safe to call after the store is
    /// already inside an `Arc`.
    pub fn set_witness_runtime(
        &self,
        runtime: Arc<crate::domain_witness::runtime::DomainWitnessRuntime>,
    ) {
        self.witness_runtime.store(Some(runtime));
    }

    /// Translate an applied chain witness into the
    /// corresponding `GroupChange` event and broadcast it
    /// on the substrate subscription channel. Called by the
    /// chain runtime's event emitter on every fresh-apply
    /// of a witness. Skips local gestures because the
    /// local mutation method has already broadcast.
    /// Trust-only ops (admit / discard / etc.) are filtered
    /// out — they do not affect group state and would
    /// produce spurious GroupChange events.
    pub fn notify_from_chain_witness(
        &self,
        witness: &evo_witness::DomainWitness,
        was_local: bool,
    ) {
        if was_local {
            return;
        }
        let Some(runtime) = self.witness_runtime.load_full() else {
            return;
        };
        let projection = runtime.current_projection();
        use evo_witness::DomainStateOp;
        match &witness.op {
            DomainStateOp::CreateGroup { group_id, .. } => {
                if let Some(g) = projection.groups.get(group_id) {
                    let group = self.projection_to_group(&projection, g);
                    self.broadcast(GroupChange::Created(group));
                }
            }
            DomainStateOp::DeleteGroup { group_id } => {
                self.broadcast(GroupChange::Deleted(GroupId(group_id.clone())));
            }
            DomainStateOp::RenameGroup { group_id, .. }
            | DomainStateOp::AddMemberToGroup { group_id, .. }
            | DomainStateOp::AddGroupToGroup { group_id, .. }
            | DomainStateOp::RemoveGroupFromGroup { group_id, .. }
            | DomainStateOp::SetMemberDelay { group_id, .. }
            | DomainStateOp::RemoveMemberFromGroup { group_id, .. }
            | DomainStateOp::SetGroupLeader { group_id, .. }
            | DomainStateOp::SetGroupLeaderMs { group_id, .. }
            | DomainStateOp::PinSourceHost { group_id, .. }
            | DomainStateOp::UnpinSourceHost { group_id, .. }
            | DomainStateOp::SelectSuccessorOnLeaderRemoval {
                group_id, ..
            }
            | DomainStateOp::CancelSuccessorSelection { group_id } => {
                if let Some(g) = projection.groups.get(group_id) {
                    let group = self.projection_to_group(&projection, g);
                    self.broadcast(GroupChange::Updated(group));
                }
            }
            DomainStateOp::MoveMember {
                from_group_id,
                to_group_id,
                ..
            }
            | DomainStateOp::MoveGroupToGroup {
                from_group_id,
                to_group_id,
                ..
            } => {
                if let Some(g) = projection.groups.get(from_group_id) {
                    let group = self.projection_to_group(&projection, g);
                    self.broadcast(GroupChange::Updated(group));
                }
                if let Some(g) = projection.groups.get(to_group_id) {
                    let group = self.projection_to_group(&projection, g);
                    self.broadcast(GroupChange::Updated(group));
                }
            }
            // Trust + relay ops do not affect group state;
            // intentionally filtered out so subscribers don't
            // see spurious GroupChange events on every chain
            // witness.
            DomainStateOp::AdmitPeer { .. }
            | DomainStateOp::DiscardPeer { .. }
            | DomainStateOp::RenamePeerDisplayName { .. }
            | DomainStateOp::UpdatePeerEndpoints { .. }
            | DomainStateOp::DeclareNetworkRelay { .. } => {}
        }
    }

    /// Append a typed operator-gesture op to the domain-
    /// witness chain when a runtime is bound. No-op + `Ok`
    /// when the runtime is unbound (early boot or chain
    /// boot failure); errors propagate as `GroupError::Chain`
    /// so the mutation refuses with structured detail rather
    /// than half-completing.
    ///
    /// True when a domain-witness runtime is bound; equivalent
    /// to "chain projection is canonical for this GroupStore
    /// instance". Mutation methods gate their persistence-mirror
    /// writes on `!chain_is_canonical()` so that production
    /// (always chain-bound) carries no dual-write while test
    /// fixtures + the pre-binding boot window keep persistence
    /// as the only durable path.
    fn chain_is_canonical(&self) -> bool {
        self.witness_runtime.load_full().is_some()
    }

    /// Stage E pattern: mutation methods call this before
    /// the persistence write so the chain is the canonical
    /// record of the gesture and the persistence table
    /// becomes the read fallback for unbound-runtime cases.
    async fn chain_append(
        &self,
        op: evo_witness::DomainStateOp,
    ) -> Result<(), GroupError> {
        if let Some(runtime) = self.witness_runtime.load_full() {
            let (_witness, outcome) = runtime
                .append_local_gesture(op, vec![])
                .await
                .map_err(|e| GroupError::Chain(e.to_string()))?;
            // GroupStore callers compose with the persistence
            // mirror (post-mutation `put_*` writes downstream).
            // A `ForkLost` outcome means the canonical chain
            // does NOT carry our gesture — the persistence
            // mirror would diverge from chain truth if we
            // wrote anyway. Surface as a chain error so callers
            // refuse to commit the mirror.
            if !outcome.is_canonical() {
                return Err(GroupError::Chain(format!(
                    "gesture outvoted by concurrent gesture; \
                     outcome={outcome:?}"
                )));
            }
        }
        Ok(())
    }

    /// Project one chain `GroupProjection` row into the
    /// local `Group` shape. Composition + leadership facts
    /// (members, display name, timestamps, pinned source-
    /// host, leader_ms) all come from the chain. The
    /// `LeaderProjection` keyed by `group_id` carries the
    /// pinned source-host; the `GroupProjection` itself
    /// carries the per-group leader_ms latency budget.
    fn projection_to_group(
        &self,
        projection: &crate::domain_witness::projection::DomainStateView,
        group: &crate::domain_witness::projection::GroupProjection,
    ) -> Group {
        let leader_entry = projection.leaders.get(&group.group_id);
        let pinned_source_host =
            leader_entry.and_then(|l| l.pinned_source_host.clone());
        let explicit_leader =
            leader_entry.and_then(|l| l.explicit_leader.clone());
        let effective_leader = resolve_effective_leader(
            &group.members,
            &pinned_source_host,
            &explicit_leader,
        );
        Group {
            group_id: GroupId(group.group_id.clone()),
            display_name: group.display_name.clone(),
            members: group.members.clone(),
            created_at_ms: group.created_at_ns / 1_000_000,
            modified_at_ms: group.modified_at_ns / 1_000_000,
            pinned_source_host,
            effective_leader,
            leader_ms: group.leader_ms,
            member_groups: group.member_groups.clone(),
            clock_topology: projected_clock_topology(projection, group),
            member_delays: member_delay_entries(
                &group.members,
                &group.member_groups,
                |kind, id| {
                    group
                        .member_delays
                        .get(&(kind, id.to_string()))
                        .copied()
                        .unwrap_or(0)
                },
            ),
        }
    }

    /// The delay of each persisted member, in the order given. Each is
    /// read from the store, so a member with no stored delay reads 0.
    async fn persisted_member_delays(
        &self,
        group_id: &str,
        members: &[String],
        member_groups: &[String],
    ) -> Result<Vec<MemberDelay>, GroupError> {
        use evo_witness::GroupMemberKind;
        let mut out = Vec::with_capacity(members.len() + member_groups.len());
        for (kind, ids) in [
            (GroupMemberKind::Device, members),
            (GroupMemberKind::Group, member_groups),
        ] {
            for id in ids {
                let delay_ms = self
                    .persistence
                    .member_delay(group_id, persisted_kind(kind), id)
                    .await?;
                out.push(MemberDelay {
                    kind,
                    member_id: id.clone(),
                    delay_ms,
                });
            }
        }
        Ok(out)
    }

    /// Member groups, member delays and clock shape of a persisted
    /// group, for the paths that read the persistence rows because no
    /// chain is bound. The shape comes from the store's
    /// `group_clock_topology`.
    async fn persisted_group_facts(
        &self,
        group_id: &str,
    ) -> Result<(Vec<String>, Vec<MemberDelay>, GroupClockTopology), GroupError>
    {
        let (members, member_groups) = split_persisted_members(
            self.persistence.list_group_members(group_id).await?,
        );
        let member_delays = self
            .persisted_member_delays(group_id, &members, &member_groups)
            .await?;
        let clock_topology =
            self.persistence.group_clock_topology(group_id).await?;
        Ok((member_groups, member_delays, clock_topology))
    }

    /// Create a new group with the supplied display and
    /// member set. Validates the display name (non-empty
    /// after trim, at most 128 chars), refuses empty
    /// membership, and de-duplicates the member list before
    /// persistence. Generates a fresh UUIDv4 id; emits a
    /// `GroupCreated` happening.
    pub async fn create(
        &self,
        display_name: &str,
        member_device_ids: &[String],
    ) -> Result<Group, GroupError> {
        let display = validate_display_name(display_name)?;
        let members = sanitise_members(member_device_ids)?;
        if members.is_empty() {
            return Err(GroupError::EmptyMembership);
        }
        let group_id = GroupId::generate();
        let now_ms = now_ms();
        self.chain_append(evo_witness::DomainStateOp::CreateGroup {
            group_id: group_id.0.clone(),
            display_name: display.clone(),
            initial_members: members.clone(),
        })
        .await?;
        if !self.chain_is_canonical() {
            self.persistence
                .put_group(PersistedGroup {
                    group_id: group_id.0.clone(),
                    display_name: display.clone(),
                    created_at_ms: now_ms,
                    modified_at_ms: now_ms,
                    pinned_source_host: None,
                    leader_ms: DEFAULT_GROUP_LEADER_MS,
                })
                .await?;
            for device_id in &members {
                self.persistence
                    .put_group_member(PersistedGroupMember::device(
                        group_id.0.clone(),
                        device_id.clone(),
                        now_ms,
                    ))
                    .await?;
            }
        }
        let effective_leader = resolve_effective_leader(&members, &None, &None);
        let group = Group {
            group_id: group_id.clone(),
            display_name: display.clone(),
            members: members.clone(),
            created_at_ms: now_ms,
            modified_at_ms: now_ms,
            pinned_source_host: None,
            leader_ms: DEFAULT_GROUP_LEADER_MS,
            effective_leader,
            member_groups: Vec::new(),
            clock_topology: clock_topology_for_devices(
                members.iter().map(String::as_str),
            ),
            member_delays: member_delay_entries(&members, &[], |_, _| 0),
        };
        self.emit(Happening::GroupCreated {
            group_id: group_id.0,
            display_name: display,
            members,
            at: std::time::SystemTime::now(),
        })
        .await;
        self.broadcast(GroupChange::Created(group.clone()));
        Ok(group)
    }

    /// Upsert a group with a caller-supplied id and member
    /// list. Used by the multi-room source-host plugin to
    /// instantiate the group it serves from its TOML config
    /// on every load. Idempotent: subsequent calls with the
    /// same id replace the membership list and bump
    /// `modified_at_ms`; a non-existent id creates the row.
    ///
    /// This is the single-source-of-truth pathway for groups
    /// declared in a source-host's plugin configuration. The
    /// operator-issued `create_group` wire op (which assigns
    /// a fresh UUID) remains the path for operator-gestured
    /// group construction from a UI.
    pub async fn upsert_with_id(
        &self,
        group_id: &str,
        display_name: &str,
        member_device_ids: &[String],
    ) -> Result<Group, GroupError> {
        let display = validate_display_name(display_name)?;
        let members = sanitise_members(member_device_ids)?;
        if members.is_empty() {
            return Err(GroupError::EmptyMembership);
        }
        let now_ms = now_ms();
        let existing = self.persistence.get_group(group_id).await?;
        // No-op short-circuit: when the upsert is functionally
        // identical to the persisted group (same display name,
        // same member set), skip the write AND the GroupChange
        // broadcast entirely. Reasons:
        //
        //   1. Source-host plugins call `upsert_group` on every
        //      `engage_role(Source)` to assert the group's
        //      existence. The plugin assumes (and the public
        //      contract documents) idempotency: "re-engaging with
        //      the same group is a no-op at the framework
        //      substrate level". Without this short-circuit, an
        //      identical upsert broadcasts `GroupChange::Updated`,
        //      the plugin's substrate-subscriber sees it,
        //      re-enters `engage_role(Source)`, calls
        //      `upsert_group` again, broadcasts again — a tight
        //      self-triggered loop running at the round-trip rate
        //      of the broadcast channel + the engagement teardown
        //      cycle (~26 Hz observed on the reference target,
        //      flooding the journal at ~150 lines/sec and racing
        //      ALSA capture open against the prior task's still-
        //      held handle).
        //
        //   2. Operator-visible `modified_at_ms` should reflect a
        //      real modification, not an idempotent re-assertion.
        //
        //   3. Subscribers downstream of `GroupChange` (the
        //      multi-room plugin's role-engagement reactor in
        //      particular) treat every event as a state change
        //      worth reacting to. Emitting events for no-op
        //      upserts trains them on noise.
        //
        // Membership comparison is order-insensitive: `sanitise_members`
        // already de-dups and trims; ordering of the input doesn't
        // change the canonical set.
        if let Some(ref row) = existing {
            if row.display_name == display {
                let mut prior_members_for_cmp: Vec<String> = self
                    .persistence
                    .list_group_members(group_id)
                    .await?
                    .into_iter()
                    .filter_map(PersistedGroupMember::into_device_id)
                    .collect();
                let mut new_members_for_cmp = members.clone();
                prior_members_for_cmp.sort();
                new_members_for_cmp.sort();
                if prior_members_for_cmp == new_members_for_cmp {
                    let pinned_source_host = row.pinned_source_host.clone();
                    let effective_leader = resolve_effective_leader(
                        &members,
                        &pinned_source_host,
                        &None,
                    );
                    let (member_groups, member_delays, clock_topology) =
                        self.persisted_group_facts(group_id).await?;
                    return Ok(Group {
                        group_id: GroupId(group_id.to_string()),
                        display_name: display,
                        members,
                        pinned_source_host,
                        created_at_ms: row.created_at_ms,
                        modified_at_ms: row.modified_at_ms,
                        leader_ms: row.leader_ms,
                        effective_leader,
                        member_groups,
                        clock_topology,
                        member_delays,
                    });
                }
            }
        }
        let (created_at_ms, was_new, existing_pin, existing_leader_ms) =
            match existing {
                Some(row) => (
                    row.created_at_ms,
                    false,
                    row.pinned_source_host,
                    row.leader_ms,
                ),
                None => (now_ms, true, None, DEFAULT_GROUP_LEADER_MS),
            };
        self.persistence
            .put_group(PersistedGroup {
                group_id: group_id.to_string(),
                display_name: display.clone(),
                pinned_source_host: existing_pin.clone(),
                created_at_ms,
                modified_at_ms: now_ms,
                leader_ms: existing_leader_ms,
            })
            .await?;
        let prior_members: Vec<String> = self
            .persistence
            .list_group_members(group_id)
            .await?
            .into_iter()
            .filter_map(PersistedGroupMember::into_device_id)
            .collect();
        for dev in &prior_members {
            if !members.contains(dev) {
                self.persistence.delete_group_member(group_id, dev).await?;
            }
        }
        for dev in &members {
            self.persistence
                .put_group_member(PersistedGroupMember::device(
                    group_id.to_string(),
                    dev.clone(),
                    now_ms,
                ))
                .await?;
        }
        let effective_leader =
            resolve_effective_leader(&members, &existing_pin, &None);
        let (member_groups, member_delays, clock_topology) =
            self.persisted_group_facts(group_id).await?;
        let group = Group {
            group_id: GroupId(group_id.to_string()),
            display_name: display.clone(),
            members: members.clone(),
            pinned_source_host: existing_pin,
            created_at_ms,
            modified_at_ms: now_ms,
            leader_ms: existing_leader_ms,
            effective_leader,
            member_groups,
            clock_topology,
            member_delays,
        };
        if was_new {
            self.emit(Happening::GroupCreated {
                group_id: group_id.to_string(),
                display_name: display,
                members,
                at: std::time::SystemTime::now(),
            })
            .await;
            self.broadcast(GroupChange::Created(group.clone()));
        } else {
            self.broadcast(GroupChange::Updated(group.clone()));
        }
        Ok(group)
    }

    /// Read one group with its full membership. Returns
    /// `None` when the group does not exist.
    ///
    /// Projects from the chain when a witness runtime is
    /// bound; otherwise falls back to the per-seat
    /// persistence table.
    pub async fn get(
        &self,
        group_id: &str,
    ) -> Result<Option<Group>, GroupError> {
        if let Some(runtime) = self.witness_runtime.load_full() {
            let projection = runtime.current_projection();
            if let Some(group) = projection.groups.get(group_id) {
                return Ok(Some(self.projection_to_group(&projection, group)));
            }
            return Ok(None);
        }
        let Some(row) = self.persistence.get_group(group_id).await? else {
            return Ok(None);
        };
        let (members, member_groups) = split_persisted_members(
            self.persistence.list_group_members(group_id).await?,
        );
        let clock_topology =
            self.persistence.group_clock_topology(group_id).await?;
        let member_delays = self
            .persisted_member_delays(group_id, &members, &member_groups)
            .await?;
        let effective_leader =
            resolve_effective_leader(&members, &row.pinned_source_host, &None);
        Ok(Some(Group {
            group_id: GroupId(row.group_id),
            display_name: row.display_name,
            members,
            created_at_ms: row.created_at_ms,
            modified_at_ms: row.modified_at_ms,
            pinned_source_host: row.pinned_source_host,
            leader_ms: row.leader_ms,
            effective_leader,
            member_groups,
            clock_topology,
            member_delays,
        }))
    }

    /// List every group with full membership.
    ///
    /// Projects from the chain when a witness runtime is
    /// bound; otherwise falls back to the per-seat
    /// persistence table.
    pub async fn list(&self) -> Result<Vec<Group>, GroupError> {
        if let Some(runtime) = self.witness_runtime.load_full() {
            let projection = runtime.current_projection();
            let mut out = Vec::with_capacity(projection.groups.len());
            for group in projection.groups.values() {
                out.push(self.projection_to_group(&projection, group));
            }
            return Ok(out);
        }
        let rows = self.persistence.list_groups().await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let (members, member_groups) = split_persisted_members(
                self.persistence.list_group_members(&row.group_id).await?,
            );
            let clock_topology =
                self.persistence.group_clock_topology(&row.group_id).await?;
            let member_delays = self
                .persisted_member_delays(
                    &row.group_id,
                    &members,
                    &member_groups,
                )
                .await?;
            let effective_leader = resolve_effective_leader(
                &members,
                &row.pinned_source_host,
                &None,
            );
            out.push(Group {
                group_id: GroupId(row.group_id),
                display_name: row.display_name,
                members,
                created_at_ms: row.created_at_ms,
                modified_at_ms: row.modified_at_ms,
                pinned_source_host: row.pinned_source_host,
                leader_ms: row.leader_ms,
                effective_leader,
                member_groups,
                clock_topology,
                member_delays,
            });
        }
        Ok(out)
    }

    /// Rename one group. Refuses non-existent ids; validates
    /// the new display name; emits `GroupRenamed`.
    pub async fn rename(
        &self,
        group_id: &str,
        new_display_name: &str,
    ) -> Result<Group, GroupError> {
        let display = validate_display_name(new_display_name)?;
        // Pre-existence check via the canonical read path
        // (`self.get` projects from chain when bound, falls
        // back to persistence when not). On a non-originator
        // seat the group lives in the chain projection but
        // not in this seat's persistence; persistence-only
        // pre-checks would false-NotFound here.
        if self.get(group_id).await?.is_none() {
            return Err(GroupError::NotFound(group_id.to_string()));
        }
        self.chain_append(evo_witness::DomainStateOp::RenameGroup {
            group_id: group_id.to_string(),
            new_display_name: display.clone(),
        })
        .await?;
        // Persistence write-through only when chain is not
        // canonical (test fixtures / pre-binding boot window).
        // In production the RenameGroup witness IS the durable
        // record.
        let now_ms = now_ms();
        if !self.chain_is_canonical() {
            if let Some(mut row) = self.persistence.get_group(group_id).await? {
                row.display_name = display.clone();
                row.modified_at_ms = now_ms;
                self.persistence.put_group(row).await?;
            }
        }
        // Compose the response from the now-updated chain
        // projection so the caller sees the post-rename
        // group regardless of which seat originated it.
        let group = self
            .get(group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(group_id.to_string()))?;
        self.emit(Happening::GroupRenamed {
            group_id: group_id.to_string(),
            display_name: display.clone(),
            at: std::time::SystemTime::now(),
        })
        .await;
        self.broadcast(GroupChange::Updated(group.clone()));
        Ok(group)
    }

    /// Add a device to a group. Idempotent on already-
    /// present device ids (re-adding refreshes
    /// `joined_at_ms` only — operators receive no
    /// `GroupMembershipChanged` for a no-op). Refuses non-
    /// existent groups + empty device ids. Emits
    /// `GroupMembershipChanged` when the addition is real.
    pub async fn add_member(
        &self,
        group_id: &str,
        device_id: &str,
    ) -> Result<Group, GroupError> {
        let device_id = validate_member_id(device_id)?;
        // Pre-existence + member-set read via the canonical
        // path so a non-originator seat succeeds.
        let prior_group = self
            .get(group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(group_id.to_string()))?;
        let already_present =
            prior_group.members.iter().any(|d| d == &device_id);
        if !already_present {
            self.chain_append(evo_witness::DomainStateOp::AddMemberToGroup {
                group_id: group_id.to_string(),
                device_id: device_id.clone(),
            })
            .await?;
        }
        let now_ms = now_ms();
        // Persistence write-through only when chain is not
        // canonical (test fixtures / pre-binding boot window).
        if !self.chain_is_canonical()
            && self.persistence.get_group(group_id).await?.is_some()
        {
            self.persistence
                .put_group_member(PersistedGroupMember::device(
                    group_id.to_string(),
                    device_id.clone(),
                    now_ms,
                ))
                .await?;
            if !already_present {
                if let Some(mut row) =
                    self.persistence.get_group(group_id).await?
                {
                    row.modified_at_ms = now_ms;
                    self.persistence.put_group(row).await?;
                }
            }
        }
        let group = self
            .get(group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(group_id.to_string()))?;
        if !already_present {
            self.emit(Happening::GroupMembershipChanged {
                group_id: group_id.to_string(),
                display_name: group.display_name.clone(),
                members: group.members.clone(),
                added: vec![device_id.clone()],
                removed: Vec::new(),
                at: std::time::SystemTime::now(),
            })
            .await;
            self.broadcast(GroupChange::Updated(group.clone()));
        }
        Ok(group)
    }

    /// Add a group to a group. The member is a group, so it is
    /// recorded as a group member and never as a device:
    /// [`Group::members`] stays device ids.
    ///
    /// The admission rule is the one the persistence stores run
    /// (`check_group_member_admission` in the persistence module):
    /// a group is not its own member, both groups must exist,
    /// depth stops at two (Group -> Group -> Device), and a group
    /// has one immediate parent. It runs before anything is
    /// appended: on the chain projection when the chain is
    /// canonical, inside the persistence store when it is not. A
    /// refused add appends nothing and writes nothing. Adding
    /// the same pair again is idempotent and appends nothing.
    pub async fn add_member_group(
        &self,
        group_id: &str,
        member_group_id: &str,
    ) -> Result<Group, GroupError> {
        let member_group_id = validate_member_id(member_group_id)?;
        let already_present = match self.witness_runtime.load_full() {
            Some(runtime) => {
                let projection = runtime.current_projection();
                projection.check_group_in_group(group_id, &member_group_id)?;
                projection.groups.get(group_id).is_some_and(|g| {
                    g.member_groups.iter().any(|m| m == &member_group_id)
                })
            }
            None => self
                .persistence
                .list_group_members(group_id)
                .await?
                .iter()
                .any(|m| {
                    m.kind == PersistedGroupMemberKind::Group
                        && m.member_id == member_group_id
                }),
        };
        if !already_present {
            self.chain_append(evo_witness::DomainStateOp::AddGroupToGroup {
                group_id: group_id.to_string(),
                member_group_id: member_group_id.clone(),
            })
            .await?;
        }
        // Persistence write-through only when the chain is not
        // canonical (test fixtures / pre-binding boot window).
        // The store runs the admission rule inside its own
        // transaction, so a refusal writes nothing.
        if !self.chain_is_canonical() {
            let now_ms = now_ms();
            self.persistence
                .put_group_member(PersistedGroupMember::group(
                    group_id.to_string(),
                    member_group_id.clone(),
                    now_ms,
                ))
                .await?;
            if !already_present {
                if let Some(mut row) =
                    self.persistence.get_group(group_id).await?
                {
                    row.modified_at_ms = now_ms;
                    self.persistence.put_group(row).await?;
                }
            }
        }
        let group = self
            .get(group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(group_id.to_string()))?;
        if !already_present {
            self.broadcast(GroupChange::Updated(group.clone()));
        }
        Ok(group)
    }

    /// Remove a group from a group's member groups. Only the
    /// membership ends: the member group stays, with its own
    /// members, and a device member whose id equals the group id
    /// stays in [`Group::members`]. The freed group can then be
    /// admitted under a different parent.
    ///
    /// A blank member id is refused and an unknown parent is
    /// `NotFound`; neither appends nor writes. A group that is not
    /// a member is a success that appends nothing and broadcasts
    /// nothing. A real removal appends one op (or, when no chain is
    /// bound, calls `delete_member_group`) and broadcasts
    /// `GroupChange::Updated`.
    pub async fn remove_member_group(
        &self,
        group_id: &str,
        member_group_id: &str,
    ) -> Result<Group, GroupError> {
        let member_group_id = validate_member_id(member_group_id)?;
        let prior_group = self
            .get(group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(group_id.to_string()))?;
        let was_member = match self.witness_runtime.load_full() {
            Some(runtime) => runtime
                .current_projection()
                .groups
                .get(group_id)
                .is_some_and(|g| {
                    g.member_groups.iter().any(|m| m == &member_group_id)
                }),
            None => self
                .persistence
                .list_group_members(group_id)
                .await?
                .iter()
                .any(|m| {
                    m.kind == PersistedGroupMemberKind::Group
                        && m.member_id == member_group_id
                }),
        };
        if !was_member {
            return Ok(prior_group);
        }
        self.chain_append(evo_witness::DomainStateOp::RemoveGroupFromGroup {
            group_id: group_id.to_string(),
            member_group_id: member_group_id.clone(),
        })
        .await?;
        // Persistence write-through only when the chain is not
        // canonical (test fixtures / pre-binding boot window).
        if !self.chain_is_canonical() {
            self.persistence
                .delete_member_group(group_id, &member_group_id)
                .await?;
            if let Some(mut row) = self.persistence.get_group(group_id).await? {
                row.modified_at_ms = now_ms();
                self.persistence.put_group(row).await?;
            }
        }
        let group = self
            .get(group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(group_id.to_string()))?;
        self.broadcast(GroupChange::Updated(group.clone()));
        Ok(group)
    }

    /// Move a member group from one parent group to another. The
    /// member group stays, with its own members, and a device member
    /// of the source whose id equals the group id stays too. It ends
    /// up under the destination alone. The delay the source stored for
    /// it is dropped and the destination reads 0; it is not copied.
    ///
    /// The destination is admitted by the rule `add_member_group`
    /// runs, with the source's membership left out of the one-parent
    /// check. A blank id, a group on both sides, an unknown group, a
    /// member group that is not a member of the source, a third
    /// level, and a member group under some other parent are refused:
    /// nothing is appended, written or broadcast, and both groups are
    /// as they were. A success appends one op (or, when no chain is
    /// bound, moves the membership in one atomic store call, so the
    /// member group is never between parents) and broadcasts
    /// `GroupChange::Updated` for the source and then the destination.
    pub async fn move_member_group(
        &self,
        from_group_id: &str,
        to_group_id: &str,
        member_group_id: &str,
    ) -> Result<(Group, Group), GroupError> {
        let from_group_id = validate_member_id(from_group_id)?;
        let to_group_id = validate_member_id(to_group_id)?;
        let member_group_id = validate_member_id(member_group_id)?;
        match self.witness_runtime.load_full() {
            Some(runtime) => {
                runtime.current_projection().check_group_move(
                    &from_group_id,
                    &to_group_id,
                    &member_group_id,
                )?;
                self.chain_append(
                    evo_witness::DomainStateOp::MoveGroupToGroup {
                        member_group_id: member_group_id.clone(),
                        from_group_id: from_group_id.clone(),
                        to_group_id: to_group_id.clone(),
                    },
                )
                .await?;
            }
            None => {
                self.persistence
                    .move_member_group(
                        &from_group_id,
                        &to_group_id,
                        &member_group_id,
                        now_ms(),
                    )
                    .await?;
            }
        }
        let from = self
            .get(&from_group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(from_group_id.clone()))?;
        let to = self
            .get(&to_group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(to_group_id.clone()))?;
        self.broadcast(GroupChange::Updated(from.clone()));
        self.broadcast(GroupChange::Updated(to.clone()));
        Ok((from, to))
    }

    /// Set the delay, in milliseconds, of one member of a group, named
    /// by kind and id: a device and a group that share an id string
    /// have separate delays. The receiver adds this device's own
    /// device-kind delay to its render time, and a group-kind delay is
    /// the parent delay for the devices in that member group, and is
    /// not added as this device's own delay.
    ///
    /// A blank member id is refused. A value outside 0..=2000 is
    /// `Persistence(Invalid)` and is checked before the member, as the
    /// persistence stores do. A group or a member of that kind that is
    /// not there is `Persistence(NotFound)`. Neither appends nor
    /// writes. Setting the value the member already reads appends
    /// nothing and broadcasts nothing. A real change appends one op
    /// (or, when no chain is bound, calls `put_member_delay`) and
    /// broadcasts `GroupChange::Updated`.
    pub async fn set_member_delay(
        &self,
        group_id: &str,
        member_kind: evo_witness::GroupMemberKind,
        member_id: &str,
        delay_ms: i32,
    ) -> Result<Group, GroupError> {
        let member_id = validate_member_id(member_id)?;
        let (delay, current) = match self.witness_runtime.load_full() {
            Some(runtime) => {
                let projection = runtime.current_projection();
                let delay = projection.check_member_delay(
                    group_id,
                    member_kind,
                    &member_id,
                    delay_ms,
                )?;
                let current = projection
                    .member_delay(group_id, member_kind, &member_id)
                    .unwrap_or(0);
                (delay, current)
            }
            None => {
                let delay = check_member_delay_ms(delay_ms)?;
                let current = self
                    .persistence
                    .member_delay(
                        group_id,
                        persisted_kind(member_kind),
                        &member_id,
                    )
                    .await?;
                (delay, current)
            }
        };
        let changed = delay != current;
        if changed {
            self.chain_append(evo_witness::DomainStateOp::SetMemberDelay {
                group_id: group_id.to_string(),
                member_kind,
                member_id: member_id.clone(),
                delay_ms: delay,
            })
            .await?;
            // Persistence write-through only when the chain is not
            // canonical (test fixtures / pre-binding boot window).
            if !self.chain_is_canonical() {
                self.persistence
                    .put_member_delay(
                        group_id,
                        persisted_kind(member_kind),
                        &member_id,
                        delay_ms,
                    )
                    .await?;
                if let Some(mut row) =
                    self.persistence.get_group(group_id).await?
                {
                    row.modified_at_ms = now_ms();
                    self.persistence.put_group(row).await?;
                }
            }
        }
        let group = self
            .get(group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(group_id.to_string()))?;
        if changed {
            self.broadcast(GroupChange::Updated(group.clone()));
        }
        Ok(group)
    }

    /// Remove a device from a group. Refuses non-existent
    /// groups; refuses removal of the last remaining member
    /// (operator must call `delete` instead). Idempotent on
    /// absent (group, device) pairs (no-op, no happening).
    /// Emits `GroupMembershipChanged` on real removal.
    pub async fn remove_member(
        &self,
        group_id: &str,
        device_id: &str,
    ) -> Result<Group, GroupError> {
        // Pre-existence + member-set read via the canonical
        // path so a non-originator seat succeeds.
        let prior_group = self
            .get(group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(group_id.to_string()))?;
        let was_member = prior_group.members.iter().any(|d| d == device_id);
        if was_member && prior_group.members.len() == 1 {
            return Err(GroupError::LastMember);
        }
        if was_member {
            self.chain_append(
                evo_witness::DomainStateOp::RemoveMemberFromGroup {
                    group_id: group_id.to_string(),
                    device_id: device_id.to_string(),
                },
            )
            .await?;
        }
        let now_ms = now_ms();
        // Persistence write-through only when chain is not
        // canonical (test fixtures / pre-binding boot window).
        if was_member
            && !self.chain_is_canonical()
            && self.persistence.get_group(group_id).await?.is_some()
        {
            self.persistence
                .delete_group_member(group_id, device_id)
                .await?;
            if let Some(mut row) = self.persistence.get_group(group_id).await? {
                row.modified_at_ms = now_ms;
                self.persistence.put_group(row).await?;
            }
        }
        let group = self
            .get(group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(group_id.to_string()))?;
        if was_member {
            self.emit(Happening::GroupMembershipChanged {
                group_id: group_id.to_string(),
                display_name: group.display_name.clone(),
                members: group.members.clone(),
                added: Vec::new(),
                removed: vec![device_id.to_string()],
                at: std::time::SystemTime::now(),
            })
            .await;
            self.broadcast(GroupChange::Updated(group.clone()));
        }
        Ok(group)
    }

    /// Atomic move of a device from one group to another.
    /// Performs delete-from-source + insert-to-target as a
    /// single state transition — no visible solo intermediate
    /// from any observer's perspective. Both groups'
    /// `modified_at_ms` bumped.
    ///
    /// Refuses:
    ///
    /// - `NotFound` when either group does not exist.
    /// - `LastMember` when the source group has only one
    ///   member and that member is the target of the move
    ///   (use `delete` instead).
    /// - `InvalidMemberId` when `device_id` is not currently
    ///   in `from_group_id`.
    /// - `InvalidMemberId` (subclass "already_in_target") when
    ///   `device_id` is ALREADY in `to_group_id`.
    /// - `SuccessorNotEligible` when the caller is responsible
    ///   for a leader move and the supplied successor is not
    ///   a valid choice.
    ///
    /// Emits one `MultiroomMemberMoved` happening covering
    /// both sides. Source-host pins on the source group are
    /// cleared when the moved device was the pin (the pin no
    /// longer applies; election re-evaluates). Target group's
    /// election re-evaluates on its next tick.
    pub async fn move_member(
        &self,
        from_group_id: &str,
        to_group_id: &str,
        device_id: &str,
    ) -> Result<MoveOutcome, GroupError> {
        if from_group_id == to_group_id {
            return Err(GroupError::InvalidMemberId);
        }
        let mut from_row = self
            .persistence
            .get_group(from_group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(from_group_id.to_string()))?;
        let mut to_row = self
            .persistence
            .get_group(to_group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(to_group_id.to_string()))?;

        let from_members: Vec<String> = self
            .persistence
            .list_group_members(from_group_id)
            .await?
            .into_iter()
            .filter_map(PersistedGroupMember::into_device_id)
            .collect();
        if !from_members.iter().any(|d| d == device_id) {
            return Err(GroupError::InvalidMemberId);
        }
        let to_members: Vec<String> = self
            .persistence
            .list_group_members(to_group_id)
            .await?
            .into_iter()
            .filter_map(PersistedGroupMember::into_device_id)
            .collect();
        if to_members.iter().any(|d| d == device_id) {
            return Err(GroupError::InvalidMemberId);
        }

        let now_ms = now_ms();

        // Delete from source. Cascade: if the moved device was
        // the source group's pinned source-host, clear the pin
        // (the pin no longer applies; next election picks
        // canonical-min). If the source group drops below the
        // 2-member floor, auto-dissolve takes over below.
        self.persistence
            .delete_group_member(from_group_id, device_id)
            .await?;
        if from_row.pinned_source_host.as_deref() == Some(device_id) {
            from_row.pinned_source_host = None;
        }
        from_row.modified_at_ms = now_ms;

        // Insert to target.
        self.persistence
            .put_group_member(PersistedGroupMember::device(
                to_group_id.to_string(),
                device_id.to_string(),
                now_ms,
            ))
            .await?;
        to_row.modified_at_ms = now_ms;

        // Check auto-dissolve precedence on the source. The
        // group-membership-changed happening fires either way;
        // the dissolve fires only when the source drops below
        // the 2-member floor.
        let pre_dissolve_members: Vec<String> = self
            .persistence
            .list_group_members(from_group_id)
            .await?
            .into_iter()
            .filter_map(PersistedGroupMember::into_device_id)
            .collect();
        let source_dissolved = pre_dissolve_members.len() < 2;

        // When the source dissolves the residual member (if
        // any) returns to solo, the group ceases to exist, and
        // `from_members_after` is empty — the source group has
        // no members because the source group is gone.
        let from_members_after = if source_dissolved {
            Vec::new()
        } else {
            pre_dissolve_members
        };

        if source_dissolved {
            // Sweep the source group + its memberships. The
            // residual member, if any, drops to solo
            // (cascade-on-delete handles the membership row).
            self.persistence.delete_group(from_group_id).await?;
        } else {
            // Source persists with the reduced membership.
            self.persistence.put_group(from_row.clone()).await?;
        }
        self.persistence.put_group(to_row.clone()).await?;

        let to_members_after: Vec<String> = self
            .persistence
            .list_group_members(to_group_id)
            .await?
            .into_iter()
            .filter_map(PersistedGroupMember::into_device_id)
            .collect();

        // Emit. One MultiroomMemberMoved + (if source
        // auto-dissolved) one GroupDeleted. No separate
        // GroupMembershipChanged events for the moved device —
        // the move happening covers both sides of the
        // transition.
        self.emit(Happening::MultiroomMemberMoved {
            from_group_id: from_group_id.to_string(),
            to_group_id: to_group_id.to_string(),
            device_id: device_id.to_string(),
            from_members_after: from_members_after.clone(),
            to_members_after: to_members_after.clone(),
            source_dissolved,
            at: std::time::SystemTime::now(),
        })
        .await;
        if source_dissolved {
            self.emit(Happening::GroupDeleted {
                group_id: from_row.group_id.clone(),
                display_name: from_row.display_name.clone(),
                at: std::time::SystemTime::now(),
            })
            .await;
            self.broadcast(GroupChange::Deleted(GroupId(
                from_row.group_id.clone(),
            )));
        } else {
            // Source group survives the move with reduced
            // membership.
            let from_pinned = from_row.pinned_source_host.clone();
            let from_effective_leader = resolve_effective_leader(
                &from_members_after,
                &from_pinned,
                &None,
            );
            let (from_member_groups, from_member_delays, from_clock_topology) =
                self.persisted_group_facts(&from_row.group_id).await?;
            self.broadcast(GroupChange::Updated(Group {
                group_id: GroupId(from_row.group_id.clone()),
                display_name: from_row.display_name.clone(),
                members: from_members_after.clone(),
                created_at_ms: from_row.created_at_ms,
                modified_at_ms: from_row.modified_at_ms,
                pinned_source_host: from_pinned,
                leader_ms: from_row.leader_ms,
                effective_leader: from_effective_leader,
                member_groups: from_member_groups,
                clock_topology: from_clock_topology,
                member_delays: from_member_delays,
            }));
        }
        // Target group always gains the moved device.
        let to_pinned = to_row.pinned_source_host.clone();
        let to_effective_leader =
            resolve_effective_leader(&to_members_after, &to_pinned, &None);
        let (to_member_groups, to_member_delays, to_clock_topology) =
            self.persisted_group_facts(&to_row.group_id).await?;
        self.broadcast(GroupChange::Updated(Group {
            group_id: GroupId(to_row.group_id.clone()),
            display_name: to_row.display_name.clone(),
            members: to_members_after.clone(),
            created_at_ms: to_row.created_at_ms,
            modified_at_ms: to_row.modified_at_ms,
            pinned_source_host: to_pinned,
            leader_ms: to_row.leader_ms,
            effective_leader: to_effective_leader,
            member_groups: to_member_groups,
            clock_topology: to_clock_topology,
            member_delays: to_member_delays,
        }));

        Ok(MoveOutcome {
            from_group_id: from_row.group_id,
            to_group_id: to_row.group_id,
            device_id: device_id.to_string(),
            from_members_after,
            to_members_after,
            source_dissolved,
        })
    }

    /// Delete a group and every membership row for it
    /// (cascade). Idempotent on non-existent group ids — a
    /// repeat call is a no-op and no happening is emitted.
    /// Emits `GroupDeleted` on real removal.
    pub async fn delete(&self, group_id: &str) -> Result<bool, GroupError> {
        // Pre-existence check via the canonical read path so
        // delete from a non-originator seat — where the chain
        // projection holds the group but local persistence
        // does not — issues the chain DeleteGroup witness
        // rather than silently no-op'ing on a persistence
        // miss.
        let Some(group) = self.get(group_id).await? else {
            return Ok(false);
        };
        self.chain_append(evo_witness::DomainStateOp::DeleteGroup {
            group_id: group_id.to_string(),
        })
        .await?;
        // Persistence delete only when chain is not canonical
        // (test fixtures / pre-binding boot window). In
        // production the DeleteGroup witness IS the durable
        // record.
        if !self.chain_is_canonical() {
            self.persistence.delete_group(group_id).await?;
        }
        let deleted_id = group.group_id.clone();
        self.emit(Happening::GroupDeleted {
            group_id: group.group_id.0.clone(),
            display_name: group.display_name.clone(),
            at: std::time::SystemTime::now(),
        })
        .await;
        self.broadcast(GroupChange::Deleted(deleted_id));
        Ok(true)
    }

    /// List every group a given device id participates in.
    /// Order is `joined_at_ms` ascending on the persistence
    /// fallback path; chain projection ordering follows the
    /// `BTreeMap<String, GroupProjection>` natural key
    /// ordering. Empty when the device is in no groups.
    ///
    /// Projects from the chain when a witness runtime is
    /// bound; otherwise falls back to the per-seat
    /// persistence table.
    pub async fn list_for_device(
        &self,
        device_id: &str,
    ) -> Result<Vec<Group>, GroupError> {
        if let Some(runtime) = self.witness_runtime.load_full() {
            let projection = runtime.current_projection();
            let mut out = Vec::new();
            for group in projection.groups.values() {
                if group.members.iter().any(|m| m == device_id) {
                    out.push(self.projection_to_group(&projection, group));
                }
            }
            return Ok(out);
        }
        let memberships =
            self.persistence.list_groups_for_device(device_id).await?;
        let mut out = Vec::with_capacity(memberships.len());
        for m in memberships {
            if let Some(g) = self.get(&m.group_id).await? {
                out.push(g);
            }
        }
        Ok(out)
    }

    /// Pin a specific device as the source-host for a group.
    /// Operator override of the framework's canonical-min
    /// election rule. Refuses non-existent groups; refuses
    /// pinning a non-member; idempotent on already-pinned
    /// (group_id, device_id) pairs (no-op, no happening).
    pub async fn pin_source_host(
        &self,
        group_id: &str,
        device_id: &str,
    ) -> Result<Group, GroupError> {
        // Pre-existence + member-set read via the canonical
        // chain-projection path so a non-originator seat (chain
        // has the group, local persistence does not) succeeds.
        let prior_group = self
            .get(group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(group_id.to_string()))?;
        if !prior_group.members.iter().any(|m| m == device_id) {
            return Err(GroupError::SuccessorNotEligible(
                device_id.to_string(),
            ));
        }
        let changed =
            prior_group.pinned_source_host.as_deref() != Some(device_id);
        if changed {
            self.chain_append(evo_witness::DomainStateOp::PinSourceHost {
                group_id: group_id.to_string(),
                source_host_device_id: device_id.to_string(),
            })
            .await?;
            // Persistence write-through only when chain is not
            // canonical (test fixtures / pre-binding boot window).
            if !self.chain_is_canonical() {
                if let Some(mut row) =
                    self.persistence.get_group(group_id).await?
                {
                    row.pinned_source_host = Some(device_id.to_string());
                    row.modified_at_ms = now_ms();
                    self.persistence.put_group(row).await?;
                }
            }
        }
        let group = self
            .get(group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(group_id.to_string()))?;
        if changed {
            self.broadcast(GroupChange::Updated(group.clone()));
        }
        Ok(group)
    }

    /// Clear the source-host pin for a group. Election resumes
    /// its standard canonical-min rule. Idempotent when no pin
    /// is active (no-op).
    pub async fn unpin_source_host(
        &self,
        group_id: &str,
    ) -> Result<Group, GroupError> {
        let prior_group = self
            .get(group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(group_id.to_string()))?;
        let changed = prior_group.pinned_source_host.is_some();
        if changed {
            self.chain_append(evo_witness::DomainStateOp::UnpinSourceHost {
                group_id: group_id.to_string(),
            })
            .await?;
            if !self.chain_is_canonical() {
                if let Some(mut row) =
                    self.persistence.get_group(group_id).await?
                {
                    row.pinned_source_host = None;
                    row.modified_at_ms = now_ms();
                    self.persistence.put_group(row).await?;
                }
            }
        }
        let group = self
            .get(group_id)
            .await?
            .ok_or_else(|| GroupError::NotFound(group_id.to_string()))?;
        if changed {
            self.broadcast(GroupChange::Updated(group.clone()));
        }
        Ok(group)
    }

    async fn emit(&self, happening: Happening) {
        if let Err(e) = self.happenings.emit_durable(happening).await {
            tracing::warn!(
                error = %e,
                "groups: emit happening failed"
            );
        }
    }
}

/// Resolve the effective leader (source-host) of a group
/// from the chain projection alone. Returns the same answer
/// on every device because the inputs (`pinned_source_host`,
/// `explicit_leader`, `members`) are byte-equal across seats
/// in the chain projection.
///
/// Resolution order:
///   1. `pinned_source_host` when it is still a member.
///   2. `explicit_leader` when it is still a member.
///   3. The lexicographically smallest member id (canonical-
///      min over the chain-resident member list).
///   4. `None` when the group has no members.
///
/// "Still a member" check protects the operator-facing fact:
/// a stale pin or stale explicit leader for a device that
/// has since been removed from the group falls through to
/// the canonical-min rule rather than naming a non-member.
pub fn resolve_effective_leader(
    members: &[String],
    pinned_source_host: &Option<String>,
    explicit_leader: &Option<String>,
) -> Option<String> {
    if let Some(p) = pinned_source_host {
        if members.iter().any(|m| m == p) {
            return Some(p.clone());
        }
    }
    if let Some(l) = explicit_leader {
        if members.iter().any(|m| m == l) {
            return Some(l.clone());
        }
    }
    members.iter().min().cloned()
}

fn validate_display_name(s: &str) -> Result<String, GroupError> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(GroupError::InvalidDisplayName(
            "display_name must not be empty or whitespace-only".into(),
        ));
    }
    if trimmed.chars().count() > MAX_GROUP_DISPLAY_NAME_CHARS {
        return Err(GroupError::InvalidDisplayName(format!(
            "display_name must be \u{2264} {MAX_GROUP_DISPLAY_NAME_CHARS} \
             chars (got {})",
            trimmed.chars().count()
        )));
    }
    Ok(trimmed.to_string())
}

fn validate_member_id(s: &str) -> Result<String, GroupError> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(GroupError::InvalidMemberId);
    }
    Ok(trimmed.to_string())
}

fn sanitise_members(ids: &[String]) -> Result<Vec<String>, GroupError> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(ids.len());
    for raw in ids {
        let id = validate_member_id(raw)?;
        if seen.insert(id.clone()) {
            out.push(id);
        }
    }
    Ok(out)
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
    use crate::persistence::MemoryPersistenceStore;

    fn store() -> GroupStore {
        let persistence: Arc<dyn PersistenceStore> =
            Arc::new(MemoryPersistenceStore::default());
        let happenings = Arc::new(HappeningBus::with_capacity(64));
        GroupStore::new(persistence, happenings)
    }

    #[tokio::test]
    async fn create_round_trips() {
        let s = store();
        let g = s
            .create("Living Room", &["dev-a".into(), "dev-b".into()])
            .await
            .unwrap();
        assert_eq!(g.display_name, "Living Room");
        assert_eq!(g.members, vec!["dev-a", "dev-b"]);
        assert_eq!(g.created_at_ms, g.modified_at_ms);
        let read = s.get(g.group_id.as_str()).await.unwrap().unwrap();
        assert_eq!(read.group_id, g.group_id);
        assert_eq!(read.members, g.members);
    }

    #[tokio::test]
    async fn create_dedupes_members() {
        let s = store();
        let g = s
            .create(
                "Stereo Pair",
                &["dev-a".into(), "dev-a".into(), "dev-b".into()],
            )
            .await
            .unwrap();
        assert_eq!(g.members, vec!["dev-a", "dev-b"]);
    }

    #[tokio::test]
    async fn create_refuses_empty_membership() {
        let s = store();
        let err = s.create("Empty", &[]).await.unwrap_err();
        assert!(matches!(err, GroupError::EmptyMembership));
    }

    #[tokio::test]
    async fn create_refuses_blank_display_name() {
        let s = store();
        let err = s.create("   ", &["dev-a".into()]).await.unwrap_err();
        assert!(matches!(err, GroupError::InvalidDisplayName(_)));
    }

    #[tokio::test]
    async fn create_refuses_overlong_display_name() {
        let s = store();
        let long: String = "x".repeat(MAX_GROUP_DISPLAY_NAME_CHARS + 1);
        let err = s.create(&long, &["dev-a".into()]).await.unwrap_err();
        assert!(matches!(err, GroupError::InvalidDisplayName(_)));
    }

    #[tokio::test]
    async fn rename_persists_and_advances_modified_at() {
        let s = store();
        let g = s.create("Living Room", &["dev-a".into()]).await.unwrap();
        let original_modified = g.modified_at_ms;
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        let renamed = s.rename(g.group_id.as_str(), "Den").await.unwrap();
        assert_eq!(renamed.display_name, "Den");
        assert!(renamed.modified_at_ms > original_modified);
        assert_eq!(renamed.created_at_ms, g.created_at_ms);
    }

    #[tokio::test]
    async fn rename_refuses_unknown_group() {
        let s = store();
        let err = s.rename("nope", "Whatever").await.unwrap_err();
        assert!(matches!(err, GroupError::NotFound(_)));
    }

    #[tokio::test]
    async fn add_member_extends_membership() {
        let s = store();
        let g = s.create("Living Room", &["dev-a".into()]).await.unwrap();
        let updated = s.add_member(g.group_id.as_str(), "dev-b").await.unwrap();
        assert_eq!(updated.members, vec!["dev-a", "dev-b"]);
    }

    #[tokio::test]
    async fn add_member_is_idempotent_on_existing_member() {
        let s = store();
        let g = s.create("Living Room", &["dev-a".into()]).await.unwrap();
        let again = s.add_member(g.group_id.as_str(), "dev-a").await.unwrap();
        assert_eq!(again.members, vec!["dev-a"]);
        assert_eq!(again.modified_at_ms, g.modified_at_ms);
    }

    #[tokio::test]
    async fn remove_member_drops_one() {
        let s = store();
        let g = s
            .create("Living Room", &["dev-a".into(), "dev-b".into()])
            .await
            .unwrap();
        let updated =
            s.remove_member(g.group_id.as_str(), "dev-a").await.unwrap();
        assert_eq!(updated.members, vec!["dev-b"]);
    }

    #[tokio::test]
    async fn remove_member_refuses_last_member() {
        let s = store();
        let g = s.create("Living Room", &["dev-a".into()]).await.unwrap();
        let err = s
            .remove_member(g.group_id.as_str(), "dev-a")
            .await
            .unwrap_err();
        assert!(matches!(err, GroupError::LastMember));
    }

    #[tokio::test]
    async fn remove_member_idempotent_on_absent_pair() {
        let s = store();
        let g = s
            .create("Living Room", &["dev-a".into(), "dev-b".into()])
            .await
            .unwrap();
        let updated =
            s.remove_member(g.group_id.as_str(), "dev-z").await.unwrap();
        assert_eq!(updated.members, vec!["dev-a", "dev-b"]);
    }

    #[tokio::test]
    async fn delete_cascades_membership() {
        let s = store();
        let g = s
            .create("Living Room", &["dev-a".into(), "dev-b".into()])
            .await
            .unwrap();
        let removed = s.delete(g.group_id.as_str()).await.unwrap();
        assert!(removed);
        let read = s.get(g.group_id.as_str()).await.unwrap();
        assert!(read.is_none());
        let by_device = s.list_for_device("dev-a").await.unwrap();
        assert!(by_device.is_empty());
    }

    #[tokio::test]
    async fn delete_idempotent_on_absent_group() {
        let s = store();
        let removed = s.delete("nope").await.unwrap();
        assert!(!removed);
    }

    #[tokio::test]
    async fn upsert_with_id_noop_does_not_broadcast_or_bump_modified_at_ms() {
        // Regression guard: identical upsert (same display_name +
        // same member set) must NOT broadcast a GroupChange and
        // must NOT bump modified_at_ms. Source-host plugins call
        // upsert_group on every engage_role(Source); without this
        // short-circuit the upsert broadcasts Updated, the
        // plugin's subscriber re-enters engage_role, calls
        // upsert again, and the system self-triggers at the
        // broadcast round-trip rate.
        let s = store();
        let mut rx = s.subscribe();
        let g = s
            .upsert_with_id(
                "g-test",
                "Living Room",
                &["dev-a".into(), "dev-b".into()],
            )
            .await
            .unwrap();
        // Drain the Created event from the initial upsert.
        let _ = rx.try_recv();
        let first_modified = g.modified_at_ms;
        // Identical second upsert.
        let g2 = s
            .upsert_with_id(
                "g-test",
                "Living Room",
                &["dev-a".into(), "dev-b".into()],
            )
            .await
            .unwrap();
        assert_eq!(
            g2.modified_at_ms, first_modified,
            "noop upsert must not bump modified_at_ms"
        );
        // No GroupChange event should have been broadcast.
        match rx.try_recv() {
            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {}
            other => panic!(
                "noop upsert must not broadcast GroupChange; got {other:?}"
            ),
        }
    }

    #[tokio::test]
    async fn upsert_with_id_noop_member_order_insensitive() {
        // Same membership in different order is still a noop.
        let s = store();
        let mut rx = s.subscribe();
        s.upsert_with_id(
            "g-test",
            "Living Room",
            &["dev-a".into(), "dev-b".into()],
        )
        .await
        .unwrap();
        let _ = rx.try_recv();
        s.upsert_with_id(
            "g-test",
            "Living Room",
            &["dev-b".into(), "dev-a".into()],
        )
        .await
        .unwrap();
        match rx.try_recv() {
            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {}
            other => panic!(
                "noop upsert (reordered members) must not broadcast; got {other:?}"
            ),
        }
    }

    #[tokio::test]
    async fn upsert_with_id_broadcasts_on_real_member_change() {
        // Sanity: a real membership change DOES broadcast.
        let s = store();
        let mut rx = s.subscribe();
        s.upsert_with_id("g-test", "Living Room", &["dev-a".into()])
            .await
            .unwrap();
        let _ = rx.try_recv(); // drain Created
        s.upsert_with_id(
            "g-test",
            "Living Room",
            &["dev-a".into(), "dev-b".into()],
        )
        .await
        .unwrap();
        match rx.try_recv() {
            Ok(GroupChange::Updated(_)) => {}
            other => {
                panic!("real change must broadcast Updated; got {other:?}")
            }
        }
    }

    #[tokio::test]
    async fn upsert_with_id_broadcasts_on_display_name_change() {
        // Sanity: a display-name-only change broadcasts.
        let s = store();
        let mut rx = s.subscribe();
        s.upsert_with_id("g-test", "Living Room", &["dev-a".into()])
            .await
            .unwrap();
        let _ = rx.try_recv();
        s.upsert_with_id("g-test", "Kitchen", &["dev-a".into()])
            .await
            .unwrap();
        match rx.try_recv() {
            Ok(GroupChange::Updated(_)) => {}
            other => panic!(
                "display-name change must broadcast Updated; got {other:?}"
            ),
        }
    }

    #[tokio::test]
    async fn list_for_device_returns_overlapping_groups() {
        let s = store();
        let g1 = s
            .create("Living Room", &["dev-a".into(), "dev-b".into()])
            .await
            .unwrap();
        let g2 = s
            .create("Whole House", &["dev-a".into(), "dev-c".into()])
            .await
            .unwrap();
        let groups = s.list_for_device("dev-a").await.unwrap();
        let ids: Vec<String> =
            groups.iter().map(|g| g.group_id.0.clone()).collect();
        assert!(ids.contains(&g1.group_id.0));
        assert!(ids.contains(&g2.group_id.0));
    }

    // ---------- leader_ms ----------

    #[tokio::test]
    async fn create_uses_framework_default_leader_ms() {
        let s = store();
        let g = s.create("Living", &["dev-a".into()]).await.unwrap();
        assert_eq!(g.leader_ms, DEFAULT_GROUP_LEADER_MS);
        assert_eq!(g.leader_ms, 200);
    }

    #[tokio::test]
    async fn set_leader_ms_persists_new_value() {
        let s = store();
        let g = s.create("Living", &["dev-a".into()]).await.unwrap();
        let updated = s.set_leader_ms(g.group_id.as_str(), 75).await.unwrap();
        assert_eq!(updated.leader_ms, 75);
        let re_read = s.get(g.group_id.as_str()).await.unwrap().unwrap();
        assert_eq!(re_read.leader_ms, 75);
    }

    #[tokio::test]
    async fn set_leader_ms_refuses_below_minimum() {
        let s = store();
        let g = s.create("Living", &["dev-a".into()]).await.unwrap();
        let err = s.set_leader_ms(g.group_id.as_str(), 5).await.unwrap_err();
        assert!(matches!(err, GroupError::InvalidLeaderMs(5)));
    }

    #[tokio::test]
    async fn set_leader_ms_refuses_above_maximum() {
        let s = store();
        let g = s.create("Living", &["dev-a".into()]).await.unwrap();
        let err = s
            .set_leader_ms(g.group_id.as_str(), 10_000)
            .await
            .unwrap_err();
        assert!(matches!(err, GroupError::InvalidLeaderMs(10_000)));
    }

    #[tokio::test]
    async fn set_leader_ms_refuses_unknown_group() {
        let s = store();
        let err = s.set_leader_ms("missing", 250).await.unwrap_err();
        assert!(matches!(err, GroupError::NotFound(_)));
    }

    #[tokio::test]
    async fn set_leader_ms_idempotent_on_unchanged_value() {
        let s = store();
        let g = s.create("Living", &["dev-a".into()]).await.unwrap();
        let prior_modified = g.modified_at_ms;
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        let updated = s
            .set_leader_ms(g.group_id.as_str(), DEFAULT_GROUP_LEADER_MS)
            .await
            .unwrap();
        // Unchanged value should not bump modified_at_ms.
        assert_eq!(updated.modified_at_ms, prior_modified);
    }

    // ---------- subscribe / GroupChange ----------

    #[tokio::test]
    async fn subscribe_emits_created_on_create() {
        let s = store();
        let mut rx = s.subscribe();
        let g = s.create("Living", &["dev-a".into()]).await.unwrap();
        let change = rx.try_recv().expect("emit on create");
        match change {
            GroupChange::Created(group) => {
                assert_eq!(group.group_id, g.group_id);
                assert_eq!(group.leader_ms, DEFAULT_GROUP_LEADER_MS);
            }
            other => panic!("expected Created, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn subscribe_emits_updated_on_member_add() {
        let s = store();
        let g = s.create("Living", &["dev-a".into()]).await.unwrap();
        let mut rx = s.subscribe();
        s.add_member(g.group_id.as_str(), "dev-b").await.unwrap();
        let change = rx.try_recv().expect("emit on add_member");
        match change {
            GroupChange::Updated(group) => {
                assert_eq!(group.members, vec!["dev-a", "dev-b"]);
            }
            other => panic!("expected Updated, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn subscribe_emits_updated_on_set_leader_ms() {
        let s = store();
        let g = s.create("Living", &["dev-a".into()]).await.unwrap();
        let mut rx = s.subscribe();
        s.set_leader_ms(g.group_id.as_str(), 125).await.unwrap();
        let change = rx.try_recv().expect("emit on set_leader_ms");
        match change {
            GroupChange::Updated(group) => {
                assert_eq!(group.leader_ms, 125);
            }
            other => panic!("expected Updated, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn subscribe_emits_deleted_on_delete() {
        let s = store();
        let g = s
            .create("Living", &["dev-a".into(), "dev-b".into()])
            .await
            .unwrap();
        let mut rx = s.subscribe();
        s.delete(g.group_id.as_str()).await.unwrap();
        let change = rx.try_recv().expect("emit on delete");
        match change {
            GroupChange::Deleted(id) => assert_eq!(id, g.group_id),
            other => panic!("expected Deleted, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn subscribe_silent_on_idempotent_no_op() {
        let s = store();
        let g = s
            .create("Living", &["dev-a".into(), "dev-b".into()])
            .await
            .unwrap();
        let mut rx = s.subscribe();
        // Re-adding an already-present member is a no-op.
        s.add_member(g.group_id.as_str(), "dev-a").await.unwrap();
        // No event should fire.
        assert!(rx.try_recv().is_err());
        // Same for set_leader_ms with the unchanged value.
        s.set_leader_ms(g.group_id.as_str(), DEFAULT_GROUP_LEADER_MS)
            .await
            .unwrap();
        assert!(rx.try_recv().is_err());
    }

    /// A store over a persistence handle the test can read back, with
    /// no chain bound: the persistence store runs the admission rule.
    fn store_over(persistence: &Arc<MemoryPersistenceStore>) -> GroupStore {
        let happenings = Arc::new(HappeningBus::with_capacity(64));
        GroupStore::new(
            Arc::clone(persistence) as Arc<dyn PersistenceStore>,
            happenings,
        )
    }

    /// A store bound to a canonical in-memory chain, past genesis.
    async fn canonical_store() -> (
        GroupStore,
        Arc<crate::domain_witness::runtime::DomainWitnessRuntime>,
    ) {
        use crate::domain_witness::chain::{
            DomainChain, DomainChainPersistence,
        };
        use rand_core::{OsRng, RngCore};
        let mut secret = ed25519_dalek::SecretKey::default();
        OsRng.fill_bytes(&mut secret);
        let runtime = Arc::new(
            crate::domain_witness::runtime::DomainWitnessRuntime::new(
                Arc::new(DomainChain::new(DomainChainPersistence::Memory)),
                ed25519_dalek::SigningKey::from_bytes(&secret),
                "founder".into(),
            ),
        );
        runtime
            .bootstrap_genesis("Founder".into(), Vec::new())
            .await
            .unwrap();
        let s = store();
        s.set_witness_runtime(Arc::clone(&runtime));
        (s, runtime)
    }

    async fn group_rows(
        persistence: &MemoryPersistenceStore,
        ids: &[&str],
    ) -> Vec<(String, PersistedGroupMemberKind, String)> {
        let mut out = Vec::new();
        for id in ids {
            for m in persistence.list_group_members(id).await.unwrap() {
                out.push((m.group_id, m.kind, m.member_id));
            }
        }
        out.sort_by_key(|(g, k, m)| (g.clone(), format!("{k:?}"), m.clone()));
        out
    }

    #[tokio::test]
    async fn add_member_group_records_a_group_not_a_device() {
        let persistence = Arc::new(MemoryPersistenceStore::default());
        let s = store_over(&persistence);
        let master = s.create("Master", &["dev-a".into()]).await.unwrap();
        let sub = s.create("Sub", &["dev-b".into()]).await.unwrap();
        let after = s
            .add_member_group(master.group_id.as_str(), sub.group_id.as_str())
            .await
            .unwrap();
        // The device list stays devices.
        assert_eq!(after.members, vec!["dev-a"]);
        let read = s.get(master.group_id.as_str()).await.unwrap().unwrap();
        assert_eq!(read.members, vec!["dev-a"]);
        assert!(read.modified_at_ms >= master.modified_at_ms);
        let rows = group_rows(&persistence, &[master.group_id.as_str()]).await;
        assert_eq!(
            rows,
            vec![
                (
                    master.group_id.0.clone(),
                    PersistedGroupMemberKind::Device,
                    "dev-a".to_string()
                ),
                (
                    master.group_id.0.clone(),
                    PersistedGroupMemberKind::Group,
                    sub.group_id.0.clone()
                ),
            ]
        );
        // The same parent again is a no-op.
        s.add_member_group(master.group_id.as_str(), sub.group_id.as_str())
            .await
            .unwrap();
        assert_eq!(
            group_rows(&persistence, &[master.group_id.as_str()])
                .await
                .len(),
            2
        );
    }

    #[tokio::test]
    async fn add_member_group_refusals_write_nothing_when_no_chain_is_bound() {
        let persistence = Arc::new(MemoryPersistenceStore::default());
        let s = store_over(&persistence);
        let master = s.create("Master", &["dev-a".into()]).await.unwrap();
        let sub = s.create("Sub", &["dev-b".into()]).await.unwrap();
        let free = s.create("Free", &["dev-c".into()]).await.unwrap();
        let second = s.create("Second", &["dev-d".into()]).await.unwrap();
        let (m, sb, f, sc) = (
            master.group_id.as_str(),
            sub.group_id.as_str(),
            free.group_id.as_str(),
            second.group_id.as_str(),
        );
        s.add_member_group(m, sb).await.unwrap();
        let ids = [m, sb, f, sc];
        let before = group_rows(&persistence, &ids).await;
        let modified_before: Vec<u64> = {
            let mut v = Vec::new();
            for id in ids {
                v.push(s.get(id).await.unwrap().unwrap().modified_at_ms);
            }
            v
        };
        let cases: Vec<(&str, &str, &str)> = vec![
            ("self", f, f),
            ("unknown parent", "ghost", f),
            ("unknown member", f, "ghost"),
            ("third level: parent is a member", sb, f),
            ("third level: member holds a group", f, m),
            ("second parent", sc, sb),
        ];
        for (name, parent, child) in cases {
            let err = s.add_member_group(parent, child).await.unwrap_err();
            assert!(
                matches!(
                    err,
                    GroupError::Persistence(
                        PersistenceError::Invalid(_)
                            | PersistenceError::NotFound(_)
                    )
                ),
                "{name}: {err:?}"
            );
        }
        assert_eq!(group_rows(&persistence, &ids).await, before);
        let mut modified_after = Vec::new();
        for id in ids {
            modified_after
                .push(s.get(id).await.unwrap().unwrap().modified_at_ms);
        }
        assert_eq!(modified_after, modified_before);
        assert!(persistence
            .list_group_members("ghost")
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn add_member_group_refuses_a_blank_member_id() {
        let s = store();
        let g = s.create("Master", &["dev-a".into()]).await.unwrap();
        let err = s
            .add_member_group(g.group_id.as_str(), "   ")
            .await
            .unwrap_err();
        assert!(matches!(err, GroupError::InvalidMemberId));
    }

    #[tokio::test]
    async fn add_member_group_appends_one_op_on_the_chain() {
        let (s, runtime) = canonical_store().await;
        let master = s.create("Master", &["dev-a".into()]).await.unwrap();
        let sub = s.create("Sub", &["dev-b".into()]).await.unwrap();
        let (m, sb) = (master.group_id.as_str(), sub.group_id.as_str());
        let len = runtime.chain_length();
        let after = s.add_member_group(m, sb).await.unwrap();
        assert_eq!(runtime.chain_length(), len + 1);
        assert_eq!(after.members, vec!["dev-a"]);
        let projection = runtime.current_projection();
        let row = projection.groups.get(m).unwrap();
        assert_eq!(row.member_groups, vec![sb.to_string()]);
        assert_eq!(row.members, vec!["dev-a".to_string()]);
        let last = runtime.snapshot_chain().pop().unwrap();
        assert_eq!(last.op.kind(), "add_group_to_group");

        // The same parent again appends nothing.
        s.add_member_group(m, sb).await.unwrap();
        assert_eq!(runtime.chain_length(), len + 1);
    }

    #[tokio::test]
    async fn add_member_group_refusals_append_nothing_on_the_chain() {
        let (s, runtime) = canonical_store().await;
        let master = s.create("Master", &["dev-a".into()]).await.unwrap();
        let sub = s.create("Sub", &["dev-b".into()]).await.unwrap();
        let free = s.create("Free", &["dev-c".into()]).await.unwrap();
        let second = s.create("Second", &["dev-d".into()]).await.unwrap();
        let (m, sb, f, sc) = (
            master.group_id.as_str(),
            sub.group_id.as_str(),
            free.group_id.as_str(),
            second.group_id.as_str(),
        );
        s.add_member_group(m, sb).await.unwrap();
        let len = runtime.chain_length();
        let groups_before = runtime.current_projection().groups.clone();
        let cases: Vec<(&str, &str, &str)> = vec![
            ("self", f, f),
            ("unknown parent", "ghost", f),
            ("unknown member", f, "ghost"),
            ("third level: parent is a member", sb, f),
            ("third level: member holds a group", f, m),
            ("second parent", sc, sb),
        ];
        for (name, parent, child) in cases {
            let err = s.add_member_group(parent, child).await.unwrap_err();
            assert!(
                matches!(
                    err,
                    GroupError::Persistence(
                        PersistenceError::Invalid(_)
                            | PersistenceError::NotFound(_)
                    )
                ),
                "{name}: {err:?}"
            );
            assert_eq!(runtime.chain_length(), len, "{name} appended");
        }
        assert_eq!(runtime.current_projection().groups, groups_before);
        // The first parent stays.
        let projection = runtime.current_projection();
        assert_eq!(
            projection.groups.get(m).unwrap().member_groups,
            vec![sb.to_string()]
        );
        assert!(projection.groups.get(sc).unwrap().member_groups.is_empty());
    }

    #[tokio::test]
    async fn add_member_group_replays_to_the_same_member_groups() {
        let (s, runtime) = canonical_store().await;
        let master = s.create("Master", &["dev-a".into()]).await.unwrap();
        let sub = s.create("Sub", &["dev-b".into()]).await.unwrap();
        let sub2 = s.create("Sub 2", &["dev-c".into()]).await.unwrap();
        let (m, sb, sb2) = (
            master.group_id.as_str(),
            sub.group_id.as_str(),
            sub2.group_id.as_str(),
        );
        s.add_member_group(m, sb).await.unwrap();
        s.add_member_group(m, sb2).await.unwrap();
        let live = runtime.current_projection();
        // A second projection built from the chain alone.
        let replayed =
            crate::domain_witness::projection::DomainStateView::project_chain(
                &runtime.snapshot_chain(),
            );
        assert_eq!(replayed.groups, live.groups);
        let row = replayed.groups.get(m).unwrap();
        assert_eq!(row.member_groups, vec![sb.to_string(), sb2.to_string()]);
        assert_eq!(row.members, vec!["dev-a".to_string()]);
        // A group id is never a device member anywhere.
        for g in replayed.groups.values() {
            assert!(!g.members.iter().any(|d| d == sb || d == sb2));
        }
    }

    #[tokio::test]
    async fn deleting_a_group_drops_it_from_member_groups_on_the_chain() {
        let (s, runtime) = canonical_store().await;
        let master = s.create("Master", &["dev-a".into()]).await.unwrap();
        let sub = s.create("Sub", &["dev-b".into()]).await.unwrap();
        let (m, sb) = (master.group_id.as_str(), sub.group_id.as_str());
        s.add_member_group(m, sb).await.unwrap();
        assert!(s.delete(sb).await.unwrap());
        let projection = runtime.current_projection();
        assert!(projection.groups.get(m).unwrap().member_groups.is_empty());
        assert!(!projection.groups.contains_key(sb));
    }

    #[tokio::test]
    async fn remove_member_group_ends_only_the_membership_without_a_chain() {
        let persistence = Arc::new(MemoryPersistenceStore::default());
        let s = store_over(&persistence);
        // The parent also holds a device whose id equals the child
        // group's id; the child group's id is learned after create, so
        // the device is added by id afterwards.
        let master = s.create("Master", &["dev-a".into()]).await.unwrap();
        let sub = s
            .create("Sub", &["dev-b".into(), "dev-c".into()])
            .await
            .unwrap();
        let other = s.create("Other", &["dev-d".into()]).await.unwrap();
        let (m, sb, o) = (
            master.group_id.as_str(),
            sub.group_id.as_str(),
            other.group_id.as_str(),
        );
        s.add_member(m, sb).await.unwrap();
        s.add_member_group(m, sb).await.unwrap();
        let mut rx = s.subscribe();
        let after = s.remove_member_group(m, sb).await.unwrap();
        // The persistence read lists members in key order.
        let mut members = after.members.clone();
        members.sort();
        let mut want = vec!["dev-a".to_string(), sb.to_string()];
        want.sort();
        assert_eq!(members, want);
        assert!(matches!(rx.try_recv(), Ok(GroupChange::Updated(_))));
        let rows = group_rows(&persistence, &[m]).await;
        assert!(rows
            .iter()
            .all(|(_, k, _)| { *k == PersistedGroupMemberKind::Device }));
        assert!(rows.iter().any(|(_, _, id)| id == sb));
        // The child group stays with its devices.
        let child = s.get(sb).await.unwrap().unwrap();
        assert_eq!(child.members, vec!["dev-b", "dev-c"]);
        // The old parent no longer blocks a new one.
        s.add_member_group(o, sb).await.unwrap();
        assert_eq!(
            group_rows(&persistence, &[o]).await.len(),
            2,
            "device row plus the new group member"
        );
    }

    #[tokio::test]
    async fn remove_member_group_noops_and_refusals_without_a_chain() {
        let persistence = Arc::new(MemoryPersistenceStore::default());
        let s = store_over(&persistence);
        let master = s.create("Master", &["dev-a".into()]).await.unwrap();
        let sub = s.create("Sub", &["dev-b".into()]).await.unwrap();
        let (m, sb) = (master.group_id.as_str(), sub.group_id.as_str());
        s.add_member_group(m, sb).await.unwrap();
        let before = group_rows(&persistence, &[m, sb]).await;
        let mut rx = s.subscribe();
        // Absent member: a success and a no-op.
        s.remove_member_group(sb, m).await.unwrap();
        s.remove_member_group(m, "ghost").await.unwrap();
        assert!(rx.try_recv().is_err());
        // Unknown parent and blank member id refuse.
        assert!(matches!(
            s.remove_member_group("ghost", sb).await.unwrap_err(),
            GroupError::NotFound(_)
        ));
        assert!(matches!(
            s.remove_member_group(m, "  ").await.unwrap_err(),
            GroupError::InvalidMemberId
        ));
        assert_eq!(group_rows(&persistence, &[m, sb]).await, before);
        // Removing twice: the second is a no-op.
        s.remove_member_group(m, sb).await.unwrap();
        assert!(matches!(rx.try_recv(), Ok(GroupChange::Updated(_))));
        s.remove_member_group(m, sb).await.unwrap();
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn remove_member_group_appends_one_op_on_the_chain() {
        let (s, runtime) = canonical_store().await;
        let master = s.create("Master", &["dev-a".into()]).await.unwrap();
        let sub = s.create("Sub", &["dev-b".into()]).await.unwrap();
        let other = s.create("Other", &["dev-c".into()]).await.unwrap();
        let (m, sb, o) = (
            master.group_id.as_str(),
            sub.group_id.as_str(),
            other.group_id.as_str(),
        );
        s.add_member(m, sb).await.unwrap();
        s.add_member_group(m, sb).await.unwrap();
        let len = runtime.chain_length();
        let mut rx = s.subscribe();
        let after = s.remove_member_group(m, sb).await.unwrap();
        assert_eq!(runtime.chain_length(), len + 1);
        assert_eq!(
            runtime.snapshot_chain().pop().unwrap().op.kind(),
            "remove_group_from_group"
        );
        assert_eq!(after.members, vec!["dev-a", sb]);
        assert!(matches!(rx.try_recv(), Ok(GroupChange::Updated(_))));
        let projection = runtime.current_projection();
        assert!(projection.groups.get(m).unwrap().member_groups.is_empty());
        assert_eq!(
            projection.groups.get(sb).unwrap().members,
            vec!["dev-b".to_string()]
        );
        // Absent, unknown and blank append nothing and broadcast nothing.
        s.remove_member_group(m, sb).await.unwrap();
        s.remove_member_group(m, "ghost").await.unwrap();
        assert!(s.remove_member_group("ghost", sb).await.is_err());
        assert!(s.remove_member_group(m, " ").await.is_err());
        assert_eq!(runtime.chain_length(), len + 1);
        assert!(rx.try_recv().is_err());
        // The old parent no longer blocks a new one.
        s.add_member_group(o, sb).await.unwrap();
        assert_eq!(
            runtime
                .current_projection()
                .groups
                .get(o)
                .unwrap()
                .member_groups,
            vec![sb.to_string()]
        );
    }

    #[tokio::test]
    async fn remove_member_group_replays_to_the_same_projection() {
        let (s, runtime) = canonical_store().await;
        let master = s.create("Master", &["dev-a".into()]).await.unwrap();
        let sub = s.create("Sub", &["dev-b".into()]).await.unwrap();
        let sub2 = s.create("Sub 2", &["dev-c".into()]).await.unwrap();
        let (m, sb, sb2) = (
            master.group_id.as_str(),
            sub.group_id.as_str(),
            sub2.group_id.as_str(),
        );
        s.add_member_group(m, sb).await.unwrap();
        s.add_member_group(m, sb2).await.unwrap();
        s.remove_member_group(m, sb).await.unwrap();
        let live = runtime.current_projection();
        let replayed =
            crate::domain_witness::projection::DomainStateView::project_chain(
                &runtime.snapshot_chain(),
            );
        assert_eq!(replayed.groups, live.groups);
        let row = replayed.groups.get(m).unwrap();
        assert_eq!(row.member_groups, vec![sb2.to_string()]);
        assert_eq!(row.members, vec!["dev-a".to_string()]);
        assert!(replayed.groups.contains_key(sb));
    }

    fn devices(range: std::ops::Range<u32>) -> Vec<String> {
        range.map(|i| format!("d{i:02}")).collect()
    }

    fn sorted(mut v: Vec<String>) -> Vec<String> {
        v.sort();
        v
    }

    /// Read a group both ways a client does: by id and from the list.
    async fn read_both(s: &GroupStore, id: &str) -> Group {
        let one = s.get(id).await.unwrap().unwrap();
        let listed = s
            .list()
            .await
            .unwrap()
            .into_iter()
            .find(|g| g.group_id.as_str() == id)
            .unwrap();
        assert_eq!(one.members, listed.members);
        assert_eq!(one.member_groups, listed.member_groups);
        assert_eq!(one.clock_topology, listed.clock_topology);
        assert_eq!(one.member_delays, listed.member_delays);
        one
    }

    /// The group record names its member groups and its clock shape,
    /// and `members` stays device ids. Runs once with a chain bound
    /// and once without.
    async fn group_read_contract(s: &GroupStore) {
        let master = s.create("Master", &devices(0..10)).await.unwrap();
        let sub1 = s.create("Sub 1", &devices(10..20)).await.unwrap();
        let sub2 = s.create("Sub 2", &devices(20..30)).await.unwrap();
        let (m, a, b) = (
            master.group_id.as_str(),
            sub1.group_id.as_str(),
            sub2.group_id.as_str(),
        );
        // A group with no member groups still reports both fields.
        let before = read_both(s, m).await;
        assert!(before.member_groups.is_empty());
        assert_eq!(before.clock_topology, GroupClockTopology::FlatFanout);

        s.add_member_group(m, a).await.unwrap();
        s.add_member_group(m, b).await.unwrap();
        let g = read_both(s, m).await;
        assert_eq!(
            sorted(g.member_groups.clone()),
            sorted(vec![a.into(), b.into()])
        );
        // `members` is still the ten devices, and no group id is in it.
        assert_eq!(sorted(g.members.clone()), devices(0..10));
        assert!(!g.members.iter().any(|d| d == a || d == b));
        // 10 + 10 + 10 distinct devices is thirty: flat.
        assert_eq!(g.clock_topology, GroupClockTopology::FlatFanout);
        // A member group's own record is unchanged by being nested.
        let child = read_both(s, a).await;
        assert!(child.member_groups.is_empty());
        assert_eq!(sorted(child.members.clone()), devices(10..20));
        assert_eq!(child.clock_topology, GroupClockTopology::FlatFanout);

        // The thirty-first device, in a member group, tips the parent
        // and no one else.
        s.add_member(b, "d30").await.unwrap();
        assert_eq!(
            read_both(s, m).await.clock_topology,
            GroupClockTopology::TwoHop
        );
        assert_eq!(
            read_both(s, b).await.clock_topology,
            GroupClockTopology::FlatFanout
        );
        s.remove_member(b, "d30").await.unwrap();
        assert_eq!(
            read_both(s, m).await.clock_topology,
            GroupClockTopology::FlatFanout
        );

        // A device whose id equals the member group's id is a device:
        // it stays in `members`, the group id is also in
        // `member_groups`, and it counts as the thirty-first device.
        s.add_member(m, a).await.unwrap();
        let g = read_both(s, m).await;
        assert!(g.members.iter().any(|d| d == a));
        assert!(g.member_groups.iter().any(|d| d == a));
        assert_eq!(g.clock_topology, GroupClockTopology::TwoHop);
        s.remove_member(m, a).await.unwrap();
        assert_eq!(
            read_both(s, m).await.clock_topology,
            GroupClockTopology::FlatFanout
        );

        // Releasing a member group drops it from the record and from
        // the count.
        s.remove_member_group(m, a).await.unwrap();
        let g = read_both(s, m).await;
        assert_eq!(g.member_groups, vec![b.to_string()]);
        assert_eq!(sorted(g.members.clone()), devices(0..10));
        assert_eq!(g.clock_topology, GroupClockTopology::FlatFanout);

        // The boundary on a group's own devices: thirty is flat,
        // thirty-one is two-hop.
        let big = s.create("Big", &devices(100..130)).await.unwrap();
        let big_id = big.group_id.as_str();
        assert_eq!(big.clock_topology, GroupClockTopology::FlatFanout);
        assert_eq!(
            read_both(s, big_id).await.clock_topology,
            GroupClockTopology::FlatFanout
        );
        s.add_member(big_id, "d130").await.unwrap();
        assert_eq!(
            read_both(s, big_id).await.clock_topology,
            GroupClockTopology::TwoHop
        );
    }

    #[tokio::test]
    async fn group_read_names_member_groups_and_clock_shape_without_a_chain() {
        group_read_contract(&store()).await;
    }

    #[tokio::test]
    async fn group_read_names_member_groups_and_clock_shape_on_the_chain() {
        let (s, _runtime) = canonical_store().await;
        group_read_contract(&s).await;
    }

    /// A device named in a group and in its member group counts once.
    #[tokio::test]
    async fn clock_shape_counts_a_shared_device_once() {
        for canonical in [false, true] {
            let (s, _rt) = if canonical {
                let (st, rt) = canonical_store().await;
                (st, Some(rt))
            } else {
                (store(), None)
            };
            let master = s.create("Master", &devices(0..30)).await.unwrap();
            let sub = s.create("Sub", &devices(0..5)).await.unwrap();
            s.add_member_group(master.group_id.as_str(), sub.group_id.as_str())
                .await
                .unwrap();
            let g = read_both(&s, master.group_id.as_str()).await;
            assert_eq!(
                g.clock_topology,
                GroupClockTopology::FlatFanout,
                "canonical={canonical}"
            );
        }
    }

    /// Both fields are always on the wire, with the pinned spellings.
    #[tokio::test]
    async fn group_record_always_serializes_both_fields() {
        let s = store();
        let g = s.create("Solo", &["dev-a".into()]).await.unwrap();
        let json = serde_json::to_value(&g).unwrap();
        assert_eq!(json["member_groups"], serde_json::json!([]));
        assert_eq!(json["clock_topology"], serde_json::json!("flat_fanout"));
        assert_eq!(json["members"], serde_json::json!(["dev-a"]));
        let big = s.create("Big", &devices(0..31)).await.unwrap();
        let json = serde_json::to_value(&big).unwrap();
        assert_eq!(json["clock_topology"], serde_json::json!("two_hop"));
        // A record from an older steward, without the fields, still
        // reads: no member groups, flat fanout.
        let mut old = serde_json::to_value(&g).unwrap();
        old.as_object_mut().unwrap().remove("member_groups");
        old.as_object_mut().unwrap().remove("clock_topology");
        let back: Group = serde_json::from_value(old).unwrap();
        assert!(back.member_groups.is_empty());
        assert_eq!(back.clock_topology, GroupClockTopology::FlatFanout);
    }

    fn delay_entry(
        g: &Group,
        kind: evo_witness::GroupMemberKind,
        id: &str,
    ) -> u32 {
        g.member_delays
            .iter()
            .find(|e| e.kind == kind && e.member_id == id)
            .map(|e| e.delay_ms)
            .unwrap_or_else(|| panic!("no {kind:?} entry for {id}"))
    }

    /// The record has one entry per current member: devices in `members`
    /// order, then groups in `member_groups` order.
    fn assert_delay_entries_match_members(g: &Group) {
        use evo_witness::GroupMemberKind;
        let want: Vec<(GroupMemberKind, String)> = g
            .members
            .iter()
            .map(|m| (GroupMemberKind::Device, m.clone()))
            .chain(
                g.member_groups
                    .iter()
                    .map(|m| (GroupMemberKind::Group, m.clone())),
            )
            .collect();
        let got: Vec<(GroupMemberKind, String)> = g
            .member_delays
            .iter()
            .map(|e| (e.kind, e.member_id.clone()))
            .collect();
        assert_eq!(got, want);
    }

    /// The five places that describe `set_member_delay` say what
    /// applies the stored delay: the receiver, for this device's own
    /// device-kind entry. None of them says that nothing does.
    #[test]
    fn delay_docs_say_the_receiver_applies_this_devices_own_delay() {
        let files: [(&str, &str); 5] = [
            (
                "docs/engineering/MULTIROOM.md",
                include_str!("../../../docs/engineering/MULTIROOM.md"),
            ),
            ("groups.rs", include_str!("groups.rs")),
            ("server.rs", include_str!("server.rs")),
            ("persistence.rs", include_str!("persistence.rs")),
            (
                "domain_witness.rs",
                include_str!("../../evo-witness/src/domain_witness.rs"),
            ),
        ];
        for (name, text) in files {
            // Comment markers and line breaks are not part of the
            // sentence: read each file as running prose.
            let flat = text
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
            // The phrases are built from parts so this test's own
            // source does not satisfy, or trip, the check on this file.
            let old = ["nothing", "applies"].join(" ");
            let new =
                ["this", "device's", "own", "device-kind", "delay"].join(" ");
            assert!(
                !flat.contains(&old),
                "{name} still says the stored delay is not applied"
            );
            assert!(
                flat.contains(&new),
                "{name} does not name the delay the receiver applies"
            );
        }
    }

    /// Each of the seven sentences that describe the stored delay
    /// says what the receiver adds and what a group-kind delay is:
    /// the parent delay for the devices in that member group, not
    /// this device's own. Wrapped comment lines are read as one
    /// sentence.
    #[test]
    fn delay_docs_say_a_group_delay_is_the_parent_delay() {
        // (file, number of sentences that describe the stored delay)
        let files: [(&str, &str, usize); 5] = [
            (
                "docs/engineering/MULTIROOM.md",
                include_str!("../../../docs/engineering/MULTIROOM.md"),
                1,
            ),
            ("groups.rs", include_str!("groups.rs"), 2),
            ("server.rs", include_str!("server.rs"), 1),
            ("persistence.rs", include_str!("persistence.rs"), 2),
            (
                "domain_witness.rs",
                include_str!("../../evo-witness/src/domain_witness.rs"),
                1,
            ),
        ];
        // Built from parts so this test's own source cannot satisfy,
        // or trip, the check on this file.
        let own = ["this", "device's", "own", "device-kind", "delay"].join(" ");
        let stale = ["not", "applied", "on", "this", "device"].join(" ");
        let parent = [
            "the", "parent", "delay", "for", "the", "devices", "in", "that",
            "member", "group",
        ]
        .join(" ");
        let not_own = [
            "is", "not", "added", "as", "this", "device's", "own", "delay",
        ]
        .join(" ");
        for (name, text, sites) in files {
            let flat = text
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
            assert!(!flat.contains(&stale), "{name} still says {stale}");
            let found: Vec<usize> =
                flat.match_indices(&own).map(|(i, _)| i).collect();
            assert_eq!(
                found.len(),
                sites,
                "{name} should name the receiver's delay in {sites} places"
            );
            for at in found {
                let rest = &flat[at..];
                let sentence = &rest[..rest.find(". ").unwrap_or(rest.len())];
                assert!(
                    sentence.contains(&parent),
                    "{name}: a sentence lacks the parent-delay clause"
                );
                assert!(
                    sentence.contains(&not_own),
                    "{name}: a sentence lacks the not-own clause"
                );
            }
        }
    }

    // ---- moving a member group between parents ----

    struct MoveFixture {
        old: String,
        new: String,
        kid: String,
        third: String,
        lone: String,
        deep: String,
        under: String,
    }

    /// `old` holds the child `kid` (delay 300) and a device that shares
    /// the child's id (delay 50). `new`, `third` and `lone` hold no
    /// group. `deep` holds `under`.
    async fn move_fixture(s: &GroupStore) -> MoveFixture {
        use evo_witness::GroupMemberKind::{Device, Group as GroupKind};
        let mut ids = Vec::new();
        for (name, dev) in [
            ("Old", "dev-a"),
            ("New", "dev-b"),
            ("Kid", "dev-c"),
            ("Third", "dev-e"),
            ("Lone", "dev-f"),
            ("Deep", "dev-g"),
            ("Under", "dev-h"),
        ] {
            let g =
                s.create(name, &[dev.into(), "dev-x".into()]).await.unwrap();
            ids.push(g.group_id.as_str().to_string());
        }
        let f = MoveFixture {
            old: ids[0].clone(),
            new: ids[1].clone(),
            kid: ids[2].clone(),
            third: ids[3].clone(),
            lone: ids[4].clone(),
            deep: ids[5].clone(),
            under: ids[6].clone(),
        };
        s.add_member(&f.old, &f.kid).await.unwrap();
        s.add_member_group(&f.old, &f.kid).await.unwrap();
        s.add_member_group(&f.deep, &f.under).await.unwrap();
        s.set_member_delay(&f.old, GroupKind, &f.kid, 300)
            .await
            .unwrap();
        s.set_member_delay(&f.old, Device, &f.kid, 50)
            .await
            .unwrap();
        f
    }

    fn move_refusals(
        f: &MoveFixture,
    ) -> Vec<(&'static str, String, String, String)> {
        let (o, n, k) = (f.old.clone(), f.new.clone(), f.kid.clone());
        vec![
            ("same group on both sides", o.clone(), o.clone(), k.clone()),
            ("unknown source", "ghost".into(), n.clone(), k.clone()),
            ("unknown destination", o.clone(), "ghost".into(), k.clone()),
            ("unknown child", o.clone(), n.clone(), "ghost".into()),
            (
                "child not in the source",
                n.clone(),
                f.third.clone(),
                k.clone(),
            ),
            ("child in no group", o.clone(), n.clone(), f.lone.clone()),
            (
                "group is not its own member",
                o.clone(),
                k.clone(),
                k.clone(),
            ),
            (
                "destination is a member of a group",
                o.clone(),
                f.under.clone(),
                k.clone(),
            ),
            ("child holds a group", o.clone(), n.clone(), f.deep.clone()),
            ("blank source", " ".into(), n.clone(), k.clone()),
            ("blank destination", o.clone(), "".into(), k.clone()),
            ("blank child", o, n, "  ".into()),
        ]
    }

    /// Run with a chain bound and with none.
    async fn move_member_group_contract(s: &GroupStore) {
        use evo_witness::GroupMemberKind::{Device, Group as GroupKind};
        let f = move_fixture(s).await;
        let mut rx = s.subscribe();

        // Every refusal leaves every group as it was and says nothing.
        let before = s.list().await.unwrap();
        for (name, from, to, child) in move_refusals(&f) {
            let err = s
                .move_member_group(&from, &to, &child)
                .await
                .expect_err(name);
            let kind_ok = if name.starts_with("blank") {
                matches!(err, GroupError::InvalidMemberId)
            } else if name.starts_with("unknown") {
                matches!(
                    err,
                    GroupError::Persistence(PersistenceError::NotFound(_))
                )
            } else {
                matches!(
                    err,
                    GroupError::Persistence(PersistenceError::Invalid(_))
                )
            };
            assert!(kind_ok, "{name}: {err:?}");
            assert!(rx.try_recv().is_err(), "{name} broadcast");
        }
        assert_eq!(s.list().await.unwrap(), before);

        // The move.
        let (from, to) =
            s.move_member_group(&f.old, &f.new, &f.kid).await.unwrap();
        assert_eq!(from.group_id.as_str(), f.old);
        assert_eq!(to.group_id.as_str(), f.new);
        // On the destination, and only there.
        assert_eq!(to.member_groups, vec![f.kid.clone()]);
        assert!(from.member_groups.is_empty());
        let mut holders = 0;
        for g in s.list().await.unwrap() {
            if g.member_groups.contains(&f.kid) {
                holders += 1;
            }
        }
        assert_eq!(holders, 1, "the child is under one parent");
        // The child stays with its devices, the device that shares its id
        // stays on the source with its own delay.
        let kid = read_both(s, &f.kid).await;
        assert_eq!(kid.members, vec!["dev-c", "dev-x"]);
        let old = read_both(s, &f.old).await;
        assert!(old.members.contains(&f.kid));
        assert_eq!(delay_entry(&old, Device, &f.kid), 50);
        // The source's group delay is gone and the destination reads 0.
        assert!(old
            .member_delays
            .iter()
            .all(|e| e.kind != GroupKind || e.member_id != f.kid));
        let new = read_both(s, &f.new).await;
        assert_eq!(delay_entry(&new, GroupKind, &f.kid), 0);
        // One Updated for each parent, source first, and nothing more.
        assert!(matches!(
            rx.try_recv(),
            Ok(GroupChange::Updated(g)) if g.group_id.as_str() == f.old
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(GroupChange::Updated(g)) if g.group_id.as_str() == f.new
        ));
        assert!(rx.try_recv().is_err());

        // It is no longer under the source, and it can go back.
        assert!(s.move_member_group(&f.old, &f.new, &f.kid).await.is_err());
        assert!(rx.try_recv().is_err());
        s.move_member_group(&f.new, &f.old, &f.kid).await.unwrap();
        let old = read_both(s, &f.old).await;
        assert_eq!(old.member_groups, vec![f.kid.clone()]);
        assert_eq!(delay_entry(&old, GroupKind, &f.kid), 0);
    }

    #[tokio::test]
    async fn move_member_group_without_a_chain() {
        move_member_group_contract(&store()).await;
    }

    #[tokio::test]
    async fn move_member_group_on_the_chain() {
        let (s, _runtime) = canonical_store().await;
        move_member_group_contract(&s).await;
    }

    #[tokio::test]
    async fn move_member_group_without_a_chain_writes_the_rows_of_both_parents()
    {
        use crate::persistence::PersistedGroupMemberKind::Group as PGroup;
        let persistence = Arc::new(MemoryPersistenceStore::default());
        let s = store_over(&persistence);
        let f = move_fixture(&s).await;
        let ids = [f.old.as_str(), f.new.as_str(), f.kid.as_str()];
        s.move_member_group(&f.old, &f.new, &f.kid).await.unwrap();
        let rows = group_rows(&persistence, &ids).await;
        let kid_rows: Vec<_> = rows
            .iter()
            .filter(|(_, k, m)| *k == PGroup && m == &f.kid)
            .collect();
        assert_eq!(kid_rows.len(), 1, "{rows:?}");
        assert_eq!(kid_rows[0].0, f.new);
    }

    #[tokio::test]
    async fn move_member_group_appends_exactly_one_op_on_the_chain() {
        let (s, runtime) = canonical_store().await;
        let f = move_fixture(&s).await;
        let len = runtime.chain_length();
        let groups_before = runtime.current_projection().groups.clone();
        // Refusals append nothing.
        for (name, from, to, child) in move_refusals(&f) {
            assert!(
                s.move_member_group(&from, &to, &child).await.is_err(),
                "{name}"
            );
            assert_eq!(runtime.chain_length(), len, "{name} appended");
        }
        assert_eq!(runtime.current_projection().groups, groups_before);
        // A success appends one op, and it is the move.
        s.move_member_group(&f.old, &f.new, &f.kid).await.unwrap();
        assert_eq!(runtime.chain_length(), len + 1);
        let last = runtime.snapshot_chain().pop().unwrap();
        assert_eq!(last.op.kind(), "move_group_to_group");
        assert_eq!(
            last.op,
            evo_witness::DomainStateOp::MoveGroupToGroup {
                member_group_id: f.kid.clone(),
                from_group_id: f.old.clone(),
                to_group_id: f.new.clone(),
            }
        );
        // Replay lands on what the store holds.
        let live = runtime.current_projection();
        let replayed =
            crate::domain_witness::projection::DomainStateView::project_chain(
                &runtime.snapshot_chain(),
            );
        assert_eq!(replayed.groups, live.groups);
        assert_eq!(
            replayed.groups.get(&f.new).unwrap().member_groups,
            vec![f.kid.clone()]
        );
    }

    /// A move another steward appended reaches subscribers here as one
    /// `Updated` for each parent, source first.
    #[tokio::test]
    async fn a_move_from_the_chain_updates_both_parents() {
        let (s, runtime) = canonical_store().await;
        let f = move_fixture(&s).await;
        s.move_member_group(&f.old, &f.new, &f.kid).await.unwrap();
        let witness = runtime.snapshot_chain().pop().unwrap();
        assert_eq!(witness.op.kind(), "move_group_to_group");
        let mut rx = s.subscribe();
        s.notify_from_chain_witness(&witness, true);
        assert!(rx.try_recv().is_err(), "a local gesture already broadcast");
        s.notify_from_chain_witness(&witness, false);
        assert!(matches!(
            rx.try_recv(),
            Ok(GroupChange::Updated(g)) if g.group_id.as_str() == f.old
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(GroupChange::Updated(g)) if g.group_id.as_str() == f.new
        ));
        assert!(rx.try_recv().is_err());
    }

    /// The design note names the op and says a chain that carries it is
    /// not readable by a steward that predates it.
    #[test]
    fn the_design_note_names_the_group_move_and_the_old_steward() {
        let text = include_str!("../../../docs/engineering/MULTIROOM.md");
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains("`move_group_to_group` (`member_group_id`, `from_group_id`, `to_group_id`)"));
        assert!(flat.contains("changes both groups or neither"));
        assert!(flat.contains(
            "A chain that carries any group-member op is not readable by a steward that predates it."
        ));
    }

    /// A child that is a group is not a device: the device move refuses
    /// a group id and changes nothing.
    #[tokio::test]
    async fn move_member_refuses_a_group_id() {
        let persistence = Arc::new(MemoryPersistenceStore::default());
        let s = store_over(&persistence);
        let old = s
            .create("Old", &["dev-a".into(), "dev-b".into()])
            .await
            .unwrap();
        let new = s.create("New", &["dev-c".into()]).await.unwrap();
        let kid = s.create("Kid", &["dev-d".into()]).await.unwrap();
        let (o, n, k) = (
            old.group_id.as_str(),
            new.group_id.as_str(),
            kid.group_id.as_str(),
        );
        s.add_member_group(o, k).await.unwrap();
        let ids = [o, n, k];
        let before = group_rows(&persistence, &ids).await;
        let err = s.move_member(o, n, k).await.unwrap_err();
        assert!(matches!(err, GroupError::InvalidMemberId), "{err:?}");
        assert_eq!(group_rows(&persistence, &ids).await, before);
        assert_eq!(s.get(o).await.unwrap().unwrap().member_groups, vec![k]);
        assert!(s.get(n).await.unwrap().unwrap().member_groups.is_empty());
    }

    /// Run with a chain bound and with none.
    async fn member_delay_contract(s: &GroupStore) {
        use evo_witness::GroupMemberKind::{Device, Group as GroupKind};
        let master = s
            .create("Master", &["dev-a".into(), "dev-b".into()])
            .await
            .unwrap();
        let sub = s.create("Sub", &["dev-c".into()]).await.unwrap();
        let (m, sb) = (master.group_id.as_str(), sub.group_id.as_str());
        s.add_member_group(m, sb).await.unwrap();
        // A device whose id equals the member group's id.
        s.add_member(m, sb).await.unwrap();

        let g = read_both(s, m).await;
        assert_delay_entries_match_members(&g);
        assert_eq!(g.member_delays.len(), 4);
        assert!(g.member_delays.iter().all(|e| e.delay_ms == 0));
        // The device named like the group is the only place the id
        // appears in `members`.
        assert_eq!(g.members.iter().filter(|d| d.as_str() == sb).count(), 1);

        // Set one of each kind; the device and the group sharing an id
        // keep separate delays.
        s.set_member_delay(m, Device, "dev-a", 120).await.unwrap();
        s.set_member_delay(m, Device, sb, 40).await.unwrap();
        let g = s.set_member_delay(m, GroupKind, sb, 300).await.unwrap();
        assert_eq!(delay_entry(&g, Device, "dev-a"), 120);
        assert_eq!(delay_entry(&g, Device, "dev-b"), 0);
        assert_eq!(delay_entry(&g, Device, sb), 40);
        assert_eq!(delay_entry(&g, GroupKind, sb), 300);
        assert_delay_entries_match_members(&g);
        // `members` stays the three device ids; the group id is not added.
        assert_eq!(g.members.len(), 3);
        let g = read_both(s, m).await;
        assert_eq!(delay_entry(&g, GroupKind, sb), 300);
        assert_eq!(delay_entry(&g, Device, sb), 40);

        // The bounds are valid, replace the value, and read back.
        s.set_member_delay(m, Device, "dev-b", 2000).await.unwrap();
        assert_eq!(delay_entry(&read_both(s, m).await, Device, "dev-b"), 2000);
        s.set_member_delay(m, Device, "dev-b", 0).await.unwrap();
        assert_eq!(delay_entry(&read_both(s, m).await, Device, "dev-b"), 0);

        // Out of range is refused and nothing is stored, and is checked
        // before the member.
        for bad in [-1, 2001, i32::MIN, i32::MAX] {
            for who in ["dev-a", "ghost"] {
                let err =
                    s.set_member_delay(m, Device, who, bad).await.unwrap_err();
                assert!(
                    matches!(
                        err,
                        GroupError::Persistence(PersistenceError::Invalid(_))
                    ),
                    "{bad} {who}: {err:?}"
                );
            }
        }
        assert_eq!(delay_entry(&read_both(s, m).await, Device, "dev-a"), 120);

        // A member that is not there, in either kind, is not found.
        for (kind, who) in [
            (Device, "ghost"),
            (GroupKind, "dev-a"),
            (GroupKind, "ghost"),
        ] {
            let err = s.set_member_delay(m, kind, who, 10).await.unwrap_err();
            assert!(
                matches!(
                    err,
                    GroupError::Persistence(PersistenceError::NotFound(_))
                ),
                "{kind:?} {who}: {err:?}"
            );
        }
        let err = s
            .set_member_delay("ghost", Device, "dev-a", 10)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            GroupError::Persistence(PersistenceError::NotFound(_))
        ));
        assert!(matches!(
            s.set_member_delay(m, Device, "  ", 10).await.unwrap_err(),
            GroupError::InvalidMemberId
        ));

        // A released member's delay does not survive.
        s.remove_member(m, "dev-a").await.unwrap();
        let g = read_both(s, m).await;
        assert!(!g
            .member_delays
            .iter()
            .any(|e| e.kind == Device && e.member_id == "dev-a"));
        s.add_member(m, "dev-a").await.unwrap();
        assert_eq!(delay_entry(&read_both(s, m).await, Device, "dev-a"), 0);
        s.remove_member_group(m, sb).await.unwrap();
        let g = read_both(s, m).await;
        assert!(!g.member_delays.iter().any(|e| e.kind == GroupKind));
        // The device sharing the id keeps its delay.
        assert_eq!(delay_entry(&g, Device, sb), 40);
        s.add_member_group(m, sb).await.unwrap();
        assert_eq!(delay_entry(&read_both(s, m).await, GroupKind, sb), 0);
    }

    #[tokio::test]
    async fn member_delay_is_set_and_read_back_without_a_chain() {
        member_delay_contract(&store()).await;
    }

    #[tokio::test]
    async fn member_delay_is_set_and_read_back_on_the_chain() {
        let (s, _runtime) = canonical_store().await;
        member_delay_contract(&s).await;
    }

    /// On a chain: one op per real change, none for a refusal or for
    /// the value the member already reads, and a second projection
    /// built from the chain alone holds the same delays.
    #[tokio::test]
    async fn member_delay_appends_one_op_per_real_change() {
        use evo_witness::GroupMemberKind::{Device, Group as GroupKind};
        let (s, runtime) = canonical_store().await;
        let master = s.create("Master", &["dev-a".into()]).await.unwrap();
        let sub = s.create("Sub", &["dev-b".into()]).await.unwrap();
        let (m, sb) = (master.group_id.as_str(), sub.group_id.as_str());
        s.add_member_group(m, sb).await.unwrap();
        let len = runtime.chain_length();
        let mut rx = s.subscribe();

        s.set_member_delay(m, Device, "dev-a", 120).await.unwrap();
        assert_eq!(runtime.chain_length(), len + 1);
        assert_eq!(
            runtime.snapshot_chain().pop().unwrap().op.kind(),
            "set_member_delay"
        );
        assert!(matches!(rx.try_recv(), Ok(GroupChange::Updated(_))));
        // The value already held: nothing appended, nothing broadcast.
        s.set_member_delay(m, Device, "dev-a", 120).await.unwrap();
        s.set_member_delay(m, Device, "dev-b-not-a-member", 0)
            .await
            .unwrap_err();
        assert_eq!(runtime.chain_length(), len + 1);
        assert!(rx.try_recv().is_err());
        // Zero on a member that never had one is also the held value.
        s.set_member_delay(m, GroupKind, sb, 0).await.unwrap();
        assert_eq!(runtime.chain_length(), len + 1);
        // Refusals append nothing.
        for (kind, who, ms) in [
            (Device, "dev-a", 2001),
            (Device, "dev-a", -1),
            (Device, "ghost", 10),
            (GroupKind, "dev-a", 10),
        ] {
            assert!(s.set_member_delay(m, kind, who, ms).await.is_err());
        }
        assert_eq!(runtime.chain_length(), len + 1);

        s.set_member_delay(m, GroupKind, sb, 300).await.unwrap();
        let live = runtime.current_projection();
        let replayed =
            crate::domain_witness::projection::DomainStateView::project_chain(
                &runtime.snapshot_chain(),
            );
        assert_eq!(replayed.groups, live.groups);
        assert_eq!(replayed.member_delay(m, Device, "dev-a"), Some(120));
        assert_eq!(replayed.member_delay(m, GroupKind, sb), Some(300));
        assert_eq!(
            replayed.groups.get(m).unwrap().members,
            vec!["dev-a".to_string()]
        );
    }

    /// A newly created group, a record from an older steward, and the
    /// wire key.
    #[tokio::test]
    async fn member_delays_are_always_on_the_record() {
        let s = store();
        let g = s.create("Solo", &["dev-a".into()]).await.unwrap();
        let json = serde_json::to_value(&g).unwrap();
        assert_eq!(
            json["member_delays"],
            serde_json::json!([
                {"kind": "device", "member_id": "dev-a", "delay_ms": 0}
            ])
        );
        let mut old = serde_json::to_value(&g).unwrap();
        old.as_object_mut().unwrap().remove("member_delays");
        let back: Group = serde_json::from_value(old).unwrap();
        assert!(back.member_delays.is_empty());
    }
}
