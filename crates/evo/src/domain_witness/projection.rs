// Copyright (c) 2026 Just a Nerd
// SPDX-License-Identifier: BUSL-1.1

//! [`DomainStateView`] — the byte-equal projection over
//! the domain chain.
//!
//! Pure function from chain → state. Every device that
//! holds the same chain head produces an identical
//! projection. Operator wire-op reads (`list_domain_members`,
//! `list_groups`, `get_group`, leader lookup) consume the
//! projection rather than maintaining mirror state.
//!
//! Re-projection on every chain head change is cheap
//! (kilobytes of chain × microseconds per entry). Callers
//! may cache the projection between head changes; the
//! runtime invalidates the cache on `chain_head_changed`.
//!
//! ## Apply rules (locked invariants)
//!
//! - `AdmitPeer` for an unknown device admits; for an
//!   already-admitted device, re-admits (clears
//!   `discarded`, refreshes `display_name` and
//!   `public_key_b64`).
//! - `DiscardPeer` for an unknown device is a no-op
//!   (defensive — chain replay tolerates ops that pre-date
//!   the subject's admission, though the runtime refuses
//!   such ops at the gesture surface).
//! - `RenamePeerDisplayName` and `UpdatePeerEndpoints` on
//!   unknown devices are no-ops; on known devices they
//!   update the row.
//! - `CreateGroup` with duplicate `group_id` overwrites the
//!   existing group (the runtime guards at gesture surface;
//!   this is for fork-replay correctness).
//! - `DeleteGroup`, `RenameGroup`, member ops on unknown
//!   group are no-ops.
//! - Member ops on unknown device id are no-ops.
//! - `AddGroupToGroup` records the member group in
//!   `member_groups`, never in `members`. It applies only when
//!   the persistence admission rule accepts it (a group is not
//!   its own member, both groups exist, depth stops at two,
//!   one immediate parent), so every replica that replays the
//!   chain in order lands on the same `member_groups`; a
//!   refused add is a no-op.
//! - `SetMemberDelay` records the delay of one member, named by
//!   kind and id, in that group's `member_delays`. It applies only
//!   for a current member of that kind and a delay in 0..=2000 ms
//!   (the persistence range rule); anything else is a no-op. A
//!   member that leaves the group, or a group that is deleted,
//!   takes its delay with it. The receiver adds this device's own
//!   device-kind delay to its render time, and a group-kind delay is
//!   the parent delay for the devices in that member group, and is
//!   not added as this device's own delay.
//! - `RemoveGroupFromGroup` removes that id from that group's
//!   `member_groups` only. The member group stays, with its own
//!   members, and a device member whose id equals the group id
//!   stays in `members`. A group that is not a member, or an
//!   unknown parent, is a no-op.
//! - `MoveGroupToGroup` moves the member group from one parent's
//!   `member_groups` to another's. It applies only when the move
//!   rule accepts it (the destination is admitted by the same depth
//!   rule as `AddGroupToGroup`, the source's membership left out of
//!   the one-parent check; the member group must be a member of the
//!   source; a group is not on both sides), so both groups change
//!   or neither does. The member group stays, with its own members;
//!   a device member whose id equals the group id stays in
//!   `members`. The delay the source stored for the group is
//!   dropped and the destination reads 0. A refused move is a
//!   no-op.
//! - `DeleteGroup` also drops the deleted group from every
//!   other group's `member_groups`.
//! - `MoveMember` removes from source group + adds to
//!   destination group atomically.
//! - `SetGroupLeader` records explicit leader assignment;
//!   the leader must be a current member of the group, else
//!   no-op.
//! - `SelectSuccessorOnLeaderRemoval` records a pending
//!   successor; the next `RemoveMemberFromGroup` of the
//!   current leader consumes it and promotes the
//!   successor. If `CancelSuccessorSelection` arrives
//!   first, the pending selection is cleared.
//! - `PinSourceHost` records the pin; `UnpinSourceHost`
//!   clears it.
//! - `DeclareNetworkRelay` records the relay declaration
//!   keyed by originator + most-recent declaration wins.

use std::collections::{BTreeMap, HashMap};

use evo_witness::{
    DomainStateOp, DomainWitness, GroupMemberKind, NetworkDeclaration,
    RelayCapability,
};

use crate::domain_witness::endpoints::DeviceEndpointHistory;

/// Trust state for one device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustState {
    /// Currently admitted; can act on the domain.
    Admitted,
    /// Operator-discarded; chain entry recording the
    /// discard exists. Trust state is terminal until a
    /// fresh `AdmitPeer` arrives.
    Discarded,
}

/// One row in the trust projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustProjection {
    /// Canonical device id.
    pub device_id: String,
    /// Display name (most recent cached value).
    pub display_name: String,
    /// Ed25519 public key (base64-encoded). Stable across
    /// re-admit cycles unless the device rotates its key.
    pub public_key_b64: String,
    /// Wall-clock nanoseconds of the witness that first
    /// admitted (or most recently re-admitted) this
    /// device.
    pub admitted_at_ns: u64,
    /// Wall-clock nanoseconds of the most recent
    /// `DiscardPeer` entry, if any.
    pub discarded_at_ns: Option<u64>,
    /// Optional discard reason as recorded by the operator
    /// at gesture time.
    pub discard_reason: Option<String>,
    /// Current trust state.
    pub state: TrustState,
}

/// One row in the group projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupProjection {
    /// Canonical group id (UUID generated at create time).
    pub group_id: String,
    /// Display name.
    pub display_name: String,
    /// Current member device ids, in insertion order. Only
    /// device ids: a group that is a member is in
    /// [`Self::member_groups`].
    pub members: Vec<String>,
    /// Group ids of the groups that are members of this group,
    /// in insertion order. Depth stops at two, so a group listed
    /// here holds no groups of its own.
    pub member_groups: Vec<String>,
    /// Delay in milliseconds of each member that has one, keyed by
    /// member kind and id: a device and a group that share an id
    /// have separate delays. A member with no entry reads 0. An
    /// entry never outlives its member.
    pub member_delays: BTreeMap<(GroupMemberKind, String), u32>,
    /// Wall-clock nanoseconds of the create witness.
    pub created_at_ns: u64,
    /// Wall-clock nanoseconds of the most recent mutation
    /// witness affecting this group.
    pub modified_at_ns: u64,
    /// Pending successor selection, if any (set by
    /// `SelectSuccessorOnLeaderRemoval`; cleared by
    /// `CancelSuccessorSelection` or by the next
    /// `RemoveMemberFromGroup` removing the current
    /// leader).
    pub pending_successor: Option<String>,
    /// Operator-tunable per-group multi-room latency budget
    /// in milliseconds. Set by `SetGroupLeaderMs`. Defaults
    /// to `DEFAULT_GROUP_LEADER_MS` (200 ms) when no
    /// gesture has been applied.
    pub leader_ms: u32,
}

/// Leader projection per group.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LeaderProjection {
    /// Explicit leader assignment recorded by
    /// `SetGroupLeader`. `None` means election runs against
    /// the local replica.
    pub explicit_leader: Option<String>,
    /// Pinned source-host (overrides election when set).
    pub pinned_source_host: Option<String>,
}

/// A relay declaration projected from the chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayProjection {
    /// Device id that declared the relay role.
    pub device_id: String,
    /// Networks bridged.
    pub networks: Vec<NetworkDeclaration>,
    /// Capabilities offered.
    pub capabilities: Vec<RelayCapability>,
    /// Wall-clock nanoseconds of the declaration.
    pub declared_at_ns: u64,
}

/// Full projection over the chain.
///
/// Computed by [`DomainStateView::project_chain`]. Hold a
/// reference to verify equality between devices; clone for
/// independent reads.
#[derive(Debug, Clone, Default)]
pub struct DomainStateView {
    /// Trust ledger projection, keyed by device id.
    pub trust: BTreeMap<String, TrustProjection>,
    /// Groups projection, keyed by group id.
    pub groups: BTreeMap<String, GroupProjection>,
    /// Leader projection per group id.
    pub leaders: HashMap<String, LeaderProjection>,
    /// Endpoint history projection.
    pub endpoints: DeviceEndpointHistory,
    /// Network relays declared in the chain. Keyed by the
    /// declaring device id; most recent declaration wins.
    pub relays: HashMap<String, RelayProjection>,
    /// The chain head this projection was derived from.
    /// Set by [`Self::project_chain`].
    pub chain_head_b64: String,
    /// Number of entries the projection covers.
    pub chain_length: usize,
}

impl DomainStateView {
    /// The admission rule for making `member_group_id` a member of
    /// `group_id`, read from this projection. It gathers the facts
    /// and runs [`crate::persistence::check_group_member_admission`],
    /// the rule the persistence stores run, so the chain and the
    /// stores refuse the same adds. `Ok` also for a pair that is
    /// already recorded.
    pub(crate) fn check_group_in_group(
        &self,
        group_id: &str,
        member_group_id: &str,
    ) -> Result<(), crate::persistence::PersistenceError> {
        let parent = self.groups.get(group_id);
        let child = self.groups.get(member_group_id);
        crate::persistence::check_group_member_admission(
            &crate::persistence::GroupMemberAdmission {
                parent_group_id: group_id,
                child_group_id: member_group_id,
                parent_exists: parent.is_some(),
                child_exists: child.is_some(),
                child_has_group_members: child
                    .is_some_and(|g| !g.member_groups.is_empty()),
                parent_is_group_member: self
                    .groups
                    .values()
                    .any(|g| g.member_groups.iter().any(|m| m == group_id)),
                child_has_other_parent: self.groups.values().any(|g| {
                    g.group_id != group_id
                        && g.member_groups.iter().any(|m| m == member_group_id)
                }),
            },
        )
    }

    /// The rule for moving `member_group_id` from `from_group_id` to
    /// `to_group_id`, read from this projection. It gathers the facts
    /// and runs [`crate::persistence::check_group_move_admission`], the
    /// rule the persistence stores run, so the chain and the stores
    /// refuse the same moves.
    pub(crate) fn check_group_move(
        &self,
        from_group_id: &str,
        to_group_id: &str,
        member_group_id: &str,
    ) -> Result<(), crate::persistence::PersistenceError> {
        let from = self.groups.get(from_group_id);
        let to = self.groups.get(to_group_id);
        let child = self.groups.get(member_group_id);
        crate::persistence::check_group_move_admission(
            &crate::persistence::GroupMoveAdmission {
                from_group_id,
                to_group_id,
                child_group_id: member_group_id,
                from_exists: from.is_some(),
                to_exists: to.is_some(),
                child_exists: child.is_some(),
                child_is_member_of_from: from.is_some_and(|g| {
                    g.member_groups.iter().any(|m| m == member_group_id)
                }),
                child_has_group_members: child
                    .is_some_and(|g| !g.member_groups.is_empty()),
                to_is_group_member: self
                    .groups
                    .values()
                    .any(|g| g.member_groups.iter().any(|m| m == to_group_id)),
                child_has_parent_besides_from_and_to: self.groups.values().any(
                    |g| {
                        g.group_id != from_group_id
                            && g.group_id != to_group_id
                            && g.member_groups
                                .iter()
                                .any(|m| m == member_group_id)
                    },
                ),
            },
        )
    }

    /// The delay of one member of a group as this projection holds
    /// it: 0 when none was set. `None` when the group does not exist
    /// or the named member is not a current member of that kind.
    pub(crate) fn member_delay(
        &self,
        group_id: &str,
        kind: GroupMemberKind,
        member_id: &str,
    ) -> Option<u32> {
        let group = self.groups.get(group_id)?;
        let is_member = match kind {
            GroupMemberKind::Device => {
                group.members.iter().any(|m| m == member_id)
            }
            GroupMemberKind::Group => {
                group.member_groups.iter().any(|m| m == member_id)
            }
        };
        is_member.then(|| {
            group
                .member_delays
                .get(&(kind, member_id.to_string()))
                .copied()
                .unwrap_or(0)
        })
    }

    /// The rule for setting a member's delay, read from this
    /// projection: the value is range-checked first with the
    /// persistence stores' own check, then the named member must be a
    /// current member of that kind. Returns the delay on success.
    pub(crate) fn check_member_delay(
        &self,
        group_id: &str,
        kind: GroupMemberKind,
        member_id: &str,
        delay_ms: i32,
    ) -> Result<u32, crate::persistence::PersistenceError> {
        let delay = crate::persistence::check_member_delay_ms(delay_ms)?;
        self.member_delay(group_id, kind, member_id)
            .map(|_| delay)
            .ok_or_else(|| {
                crate::persistence::PersistenceError::NotFound(format!(
                    "member {member_id} of group {group_id}"
                ))
            })
    }

    /// Project the supplied chain to a state view. Pure
    /// function — same chain in, same projection out.
    pub fn project_chain(chain: &[DomainWitness]) -> Self {
        let mut view = Self::default();
        for witness in chain {
            view.apply(witness);
        }
        view.chain_length = chain.len();
        if let Some(last) = chain.last() {
            view.chain_head_b64 = last.canonical_hash_b64().unwrap_or_default();
        }
        view
    }

    /// Apply one chain entry to the projection. Public for
    /// the runtime layer's incremental-apply path
    /// (chain extends by one entry; re-projecting the full
    /// chain on every append is wasteful).
    pub fn apply(&mut self, witness: &DomainWitness) {
        self.endpoints.apply(witness);
        match &witness.op {
            DomainStateOp::AdmitPeer {
                device_id,
                display_name,
                public_key_b64,
                ..
            } => {
                self.trust.insert(
                    device_id.clone(),
                    TrustProjection {
                        device_id: device_id.clone(),
                        display_name: display_name.clone(),
                        public_key_b64: public_key_b64.clone(),
                        admitted_at_ns: witness.ts_ns,
                        discarded_at_ns: None,
                        discard_reason: None,
                        state: TrustState::Admitted,
                    },
                );
            }
            DomainStateOp::DiscardPeer { device_id, reason } => {
                if let Some(row) = self.trust.get_mut(device_id) {
                    row.state = TrustState::Discarded;
                    row.discarded_at_ns = Some(witness.ts_ns);
                    row.discard_reason = reason.clone();
                }
            }
            DomainStateOp::RenamePeerDisplayName {
                device_id,
                new_display_name,
            } => {
                if let Some(row) = self.trust.get_mut(device_id) {
                    row.display_name = new_display_name.clone();
                }
            }
            DomainStateOp::UpdatePeerEndpoints { .. } => {
                // Handled by self.endpoints.apply above.
            }
            DomainStateOp::CreateGroup {
                group_id,
                display_name,
                initial_members,
            } => {
                self.groups.insert(
                    group_id.clone(),
                    GroupProjection {
                        group_id: group_id.clone(),
                        display_name: display_name.clone(),
                        members: initial_members.clone(),
                        member_groups: Vec::new(),
                        member_delays: BTreeMap::new(),
                        created_at_ns: witness.ts_ns,
                        modified_at_ns: witness.ts_ns,
                        pending_successor: None,
                        leader_ms: crate::persistence::DEFAULT_GROUP_LEADER_MS,
                    },
                );
                self.leaders.entry(group_id.clone()).or_default();
            }
            DomainStateOp::DeleteGroup { group_id } => {
                self.groups.remove(group_id);
                self.leaders.remove(group_id);
                for group in self.groups.values_mut() {
                    let before = group.member_groups.len();
                    group.member_groups.retain(|m| m != group_id);
                    group
                        .member_delays
                        .remove(&(GroupMemberKind::Group, group_id.clone()));
                    if group.member_groups.len() != before {
                        group.modified_at_ns = witness.ts_ns;
                    }
                }
            }
            DomainStateOp::RenameGroup {
                group_id,
                new_display_name,
            } => {
                if let Some(group) = self.groups.get_mut(group_id) {
                    group.display_name = new_display_name.clone();
                    group.modified_at_ns = witness.ts_ns;
                }
            }
            DomainStateOp::AddMemberToGroup {
                group_id,
                device_id,
            } => {
                if let Some(group) = self.groups.get_mut(group_id) {
                    if !group.members.iter().any(|m| m == device_id) {
                        group.members.push(device_id.clone());
                    }
                    group.modified_at_ns = witness.ts_ns;
                }
            }
            DomainStateOp::AddGroupToGroup {
                group_id,
                member_group_id,
            } => {
                // The same rule the persistence stores run. A
                // refused add is a no-op on every replica.
                if self.check_group_in_group(group_id, member_group_id).is_ok()
                {
                    if let Some(group) = self.groups.get_mut(group_id) {
                        if !group
                            .member_groups
                            .iter()
                            .any(|m| m == member_group_id)
                        {
                            group.member_groups.push(member_group_id.clone());
                        }
                        group.modified_at_ns = witness.ts_ns;
                    }
                }
            }
            DomainStateOp::SetMemberDelay {
                group_id,
                member_kind,
                member_id,
                delay_ms,
            } => {
                // The same rule the gesture runs: a delay in range for a
                // current member of that kind. Anything else is a no-op
                // on every replica.
                let delay = i32::try_from(*delay_ms).unwrap_or(i32::MAX);
                if let Ok(delay) = self.check_member_delay(
                    group_id,
                    *member_kind,
                    member_id,
                    delay,
                ) {
                    if let Some(group) = self.groups.get_mut(group_id) {
                        group
                            .member_delays
                            .insert((*member_kind, member_id.clone()), delay);
                        group.modified_at_ns = witness.ts_ns;
                    }
                }
            }
            DomainStateOp::RemoveGroupFromGroup {
                group_id,
                member_group_id,
            } => {
                if let Some(group) = self.groups.get_mut(group_id) {
                    let before = group.member_groups.len();
                    group.member_groups.retain(|m| m != member_group_id);
                    group.member_delays.remove(&(
                        GroupMemberKind::Group,
                        member_group_id.clone(),
                    ));
                    if group.member_groups.len() != before {
                        group.modified_at_ns = witness.ts_ns;
                    }
                }
            }
            DomainStateOp::MoveGroupToGroup {
                member_group_id,
                from_group_id,
                to_group_id,
            } => {
                // The same rule the gesture and the stores run. A
                // refused move is a no-op on every replica; an
                // accepted one changes both groups or neither.
                if self
                    .check_group_move(
                        from_group_id,
                        to_group_id,
                        member_group_id,
                    )
                    .is_ok()
                {
                    let child_key =
                        (GroupMemberKind::Group, member_group_id.clone());
                    if let Some(from) = self.groups.get_mut(from_group_id) {
                        from.member_groups.retain(|m| m != member_group_id);
                        from.member_delays.remove(&child_key);
                        from.modified_at_ns = witness.ts_ns;
                    }
                    if let Some(to) = self.groups.get_mut(to_group_id) {
                        if !to
                            .member_groups
                            .iter()
                            .any(|m| m == member_group_id)
                        {
                            to.member_groups.push(member_group_id.clone());
                        }
                        to.member_delays.remove(&child_key);
                        to.modified_at_ns = witness.ts_ns;
                    }
                }
            }
            DomainStateOp::RemoveMemberFromGroup {
                group_id,
                device_id,
            } => {
                let mut leader_lookup = None;
                if let Some(leader_entry) = self.leaders.get(group_id) {
                    leader_lookup = leader_entry.explicit_leader.clone();
                }
                if let Some(group) = self.groups.get_mut(group_id) {
                    let was_leader = leader_lookup
                        .as_deref()
                        .is_some_and(|leader| leader == device_id);
                    group.members.retain(|m| m != device_id);
                    group
                        .member_delays
                        .remove(&(GroupMemberKind::Device, device_id.clone()));
                    group.modified_at_ns = witness.ts_ns;
                    // If a pending successor was selected
                    // and the leader is now being removed,
                    // promote the successor.
                    if was_leader {
                        if let Some(successor) = group.pending_successor.take()
                        {
                            if let Some(leader) = self.leaders.get_mut(group_id)
                            {
                                leader.explicit_leader = Some(successor);
                            }
                        } else if let Some(leader) =
                            self.leaders.get_mut(group_id)
                        {
                            leader.explicit_leader = None;
                        }
                    }
                }
            }
            DomainStateOp::MoveMember {
                device_id,
                from_group_id,
                to_group_id,
            } => {
                if let Some(from) = self.groups.get_mut(from_group_id) {
                    from.members.retain(|m| m != device_id);
                    from.member_delays
                        .remove(&(GroupMemberKind::Device, device_id.clone()));
                    from.modified_at_ns = witness.ts_ns;
                }
                if let Some(to) = self.groups.get_mut(to_group_id) {
                    if !to.members.iter().any(|m| m == device_id) {
                        to.members.push(device_id.clone());
                    }
                    to.modified_at_ns = witness.ts_ns;
                }
            }
            DomainStateOp::SetGroupLeader {
                group_id,
                leader_device_id,
            } => {
                let valid_leader = self.groups.get(group_id).is_some_and(|g| {
                    g.members.iter().any(|m| m == leader_device_id)
                });
                if valid_leader {
                    let leader =
                        self.leaders.entry(group_id.clone()).or_default();
                    leader.explicit_leader = Some(leader_device_id.clone());
                    if let Some(group) = self.groups.get_mut(group_id) {
                        group.modified_at_ns = witness.ts_ns;
                    }
                }
            }
            DomainStateOp::SetGroupLeaderMs {
                group_id,
                leader_ms,
            } => {
                if let Some(group) = self.groups.get_mut(group_id) {
                    group.leader_ms = *leader_ms;
                    group.modified_at_ns = witness.ts_ns;
                }
            }
            DomainStateOp::SelectSuccessorOnLeaderRemoval {
                group_id,
                successor_device_id,
            } => {
                if let Some(group) = self.groups.get_mut(group_id) {
                    if group.members.iter().any(|m| m == successor_device_id) {
                        group.pending_successor =
                            Some(successor_device_id.clone());
                        group.modified_at_ns = witness.ts_ns;
                    }
                }
            }
            DomainStateOp::CancelSuccessorSelection { group_id } => {
                if let Some(group) = self.groups.get_mut(group_id) {
                    group.pending_successor = None;
                    group.modified_at_ns = witness.ts_ns;
                }
            }
            DomainStateOp::PinSourceHost {
                group_id,
                source_host_device_id,
            } => {
                let leader = self.leaders.entry(group_id.clone()).or_default();
                leader.pinned_source_host = Some(source_host_device_id.clone());
                if let Some(group) = self.groups.get_mut(group_id) {
                    group.modified_at_ns = witness.ts_ns;
                }
            }
            DomainStateOp::UnpinSourceHost { group_id } => {
                if let Some(leader) = self.leaders.get_mut(group_id) {
                    leader.pinned_source_host = None;
                }
                if let Some(group) = self.groups.get_mut(group_id) {
                    group.modified_at_ns = witness.ts_ns;
                }
            }
            DomainStateOp::DeclareNetworkRelay {
                networks,
                capabilities,
            } => {
                self.relays.insert(
                    witness.originator_device_id.clone(),
                    RelayProjection {
                        device_id: witness.originator_device_id.clone(),
                        networks: networks.clone(),
                        capabilities: capabilities.clone(),
                        declared_at_ns: witness.ts_ns,
                    },
                );
            }
        }
    }

    /// Iterate currently-admitted devices (excludes
    /// discarded). Stable order by `device_id`.
    pub fn admitted_devices(&self) -> impl Iterator<Item = &TrustProjection> {
        self.trust
            .values()
            .filter(|row| row.state == TrustState::Admitted)
    }

    /// Return the current leader for a group (explicit
    /// pin first, otherwise the explicit assignment;
    /// `None` triggers election against the local
    /// replica).
    pub fn current_leader(&self, group_id: &str) -> Option<&str> {
        let leader = self.leaders.get(group_id)?;
        leader
            .pinned_source_host
            .as_deref()
            .or(leader.explicit_leader.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use ed25519_dalek::SigningKey;
    use evo_witness::{NetworkDeclaration, NetworkEndpoint, NetworkReach};
    use rand_core::{OsRng, RngCore};

    fn fresh_key() -> SigningKey {
        let mut secret = ed25519_dalek::SecretKey::default();
        OsRng.fill_bytes(&mut secret);
        SigningKey::from_bytes(&secret)
    }

    fn endpoints() -> Vec<NetworkEndpoint> {
        vec![NetworkEndpoint {
            network_id: "audio-vlan-10".into(),
            address: "10.10.0.42".into(),
            port: 7331,
        }]
    }

    fn admit(
        key: &SigningKey,
        ts: u64,
        prev: String,
        device_id: &str,
        display: &str,
    ) -> DomainWitness {
        let public_key_b64 = STANDARD.encode(key.verifying_key().to_bytes());
        DomainWitness::sign(
            key,
            prev,
            ts,
            device_id.into(),
            endpoints(),
            DomainStateOp::AdmitPeer {
                device_id: device_id.into(),
                display_name: display.into(),
                public_key_b64,
                endpoints: endpoints(),
            },
        )
        .unwrap()
    }

    fn op(
        key: &SigningKey,
        ts: u64,
        prev: String,
        signer: &str,
        op: DomainStateOp,
    ) -> DomainWitness {
        DomainWitness::sign(key, prev, ts, signer.into(), endpoints(), op)
            .unwrap()
    }

    #[test]
    fn empty_chain_projects_to_default() {
        let view = DomainStateView::project_chain(&[]);
        assert_eq!(view.trust.len(), 0);
        assert_eq!(view.groups.len(), 0);
        assert_eq!(view.chain_length, 0);
        assert_eq!(view.chain_head_b64, "");
    }

    #[test]
    fn admit_appears_in_trust_projection() {
        let k = fresh_key();
        let chain = vec![admit(
            &k,
            100,
            DomainWitness::zero_prev_hash_b64(),
            "founder",
            "Founder",
        )];
        let view = DomainStateView::project_chain(&chain);
        let row = view.trust.get("founder").unwrap();
        assert_eq!(row.display_name, "Founder");
        assert_eq!(row.state, TrustState::Admitted);
        assert_eq!(row.admitted_at_ns, 100);
        assert_eq!(view.chain_length, 1);
        assert_ne!(view.chain_head_b64, "");
    }

    #[test]
    fn discard_marks_state_without_removing_row() {
        let k = fresh_key();
        let w_admit =
            admit(&k, 100, DomainWitness::zero_prev_hash_b64(), "founder", "F");
        let w_discard = op(
            &k,
            200,
            DomainWitness::zero_prev_hash_b64(),
            "founder",
            DomainStateOp::DiscardPeer {
                device_id: "founder".into(),
                reason: Some("test".into()),
            },
        );
        let view = DomainStateView::project_chain(&[w_admit, w_discard]);
        let row = view.trust.get("founder").unwrap();
        assert_eq!(row.state, TrustState::Discarded);
        assert_eq!(row.discarded_at_ns, Some(200));
        assert_eq!(row.discard_reason.as_deref(), Some("test"));
    }

    #[test]
    fn re_admit_after_discard_clears_state() {
        let k = fresh_key();
        let w_admit_1 =
            admit(&k, 100, DomainWitness::zero_prev_hash_b64(), "p", "P1");
        let w_discard = op(
            &k,
            200,
            DomainWitness::zero_prev_hash_b64(),
            "p",
            DomainStateOp::DiscardPeer {
                device_id: "p".into(),
                reason: None,
            },
        );
        let w_admit_2 =
            admit(&k, 300, DomainWitness::zero_prev_hash_b64(), "p", "P2");
        let view =
            DomainStateView::project_chain(&[w_admit_1, w_discard, w_admit_2]);
        let row = view.trust.get("p").unwrap();
        assert_eq!(row.state, TrustState::Admitted);
        assert_eq!(row.display_name, "P2");
        assert_eq!(row.admitted_at_ns, 300);
        assert!(row.discarded_at_ns.is_none());
    }

    #[test]
    fn rename_updates_display_name() {
        let k = fresh_key();
        let w_admit =
            admit(&k, 100, DomainWitness::zero_prev_hash_b64(), "p", "OldName");
        let w_rename = op(
            &k,
            200,
            DomainWitness::zero_prev_hash_b64(),
            "p",
            DomainStateOp::RenamePeerDisplayName {
                device_id: "p".into(),
                new_display_name: "NewName".into(),
            },
        );
        let view = DomainStateView::project_chain(&[w_admit, w_rename]);
        assert_eq!(view.trust.get("p").unwrap().display_name, "NewName");
    }

    #[test]
    fn create_group_appears_in_groups_projection() {
        let k = fresh_key();
        let w_admit =
            admit(&k, 100, DomainWitness::zero_prev_hash_b64(), "p", "P");
        let w_create = op(
            &k,
            200,
            DomainWitness::zero_prev_hash_b64(),
            "p",
            DomainStateOp::CreateGroup {
                group_id: "g-1".into(),
                display_name: "Group 1".into(),
                initial_members: vec!["p".into()],
            },
        );
        let view = DomainStateView::project_chain(&[w_admit, w_create]);
        let g = view.groups.get("g-1").unwrap();
        assert_eq!(g.display_name, "Group 1");
        assert_eq!(g.members, vec!["p".to_string()]);
    }

    #[test]
    fn delete_group_removes_row_and_leader() {
        let k = fresh_key();
        let w_admit =
            admit(&k, 100, DomainWitness::zero_prev_hash_b64(), "p", "P");
        let w_create = op(
            &k,
            200,
            DomainWitness::zero_prev_hash_b64(),
            "p",
            DomainStateOp::CreateGroup {
                group_id: "g-1".into(),
                display_name: "Group 1".into(),
                initial_members: vec!["p".into()],
            },
        );
        let w_set_leader = op(
            &k,
            300,
            DomainWitness::zero_prev_hash_b64(),
            "p",
            DomainStateOp::SetGroupLeader {
                group_id: "g-1".into(),
                leader_device_id: "p".into(),
            },
        );
        let w_delete = op(
            &k,
            400,
            DomainWitness::zero_prev_hash_b64(),
            "p",
            DomainStateOp::DeleteGroup {
                group_id: "g-1".into(),
            },
        );
        let view = DomainStateView::project_chain(&[
            w_admit,
            w_create,
            w_set_leader,
            w_delete,
        ]);
        assert!(!view.groups.contains_key("g-1"));
        assert!(!view.leaders.contains_key("g-1"));
    }

    #[test]
    fn add_member_idempotent_on_duplicate() {
        let k = fresh_key();
        let chain = vec![
            admit(&k, 100, DomainWitness::zero_prev_hash_b64(), "p", "P"),
            op(
                &k,
                200,
                DomainWitness::zero_prev_hash_b64(),
                "p",
                DomainStateOp::CreateGroup {
                    group_id: "g-1".into(),
                    display_name: "Group 1".into(),
                    initial_members: vec!["p".into()],
                },
            ),
            op(
                &k,
                300,
                DomainWitness::zero_prev_hash_b64(),
                "p",
                DomainStateOp::AddMemberToGroup {
                    group_id: "g-1".into(),
                    device_id: "p".into(),
                },
            ),
        ];
        let view = DomainStateView::project_chain(&chain);
        assert_eq!(view.groups.get("g-1").unwrap().members.len(), 1);
    }

    #[test]
    fn move_member_atomically_removes_and_adds() {
        let k = fresh_key();
        let chain = vec![
            admit(&k, 100, DomainWitness::zero_prev_hash_b64(), "p", "P"),
            op(
                &k,
                200,
                DomainWitness::zero_prev_hash_b64(),
                "p",
                DomainStateOp::CreateGroup {
                    group_id: "a".into(),
                    display_name: "A".into(),
                    initial_members: vec!["p".into()],
                },
            ),
            op(
                &k,
                300,
                DomainWitness::zero_prev_hash_b64(),
                "p",
                DomainStateOp::CreateGroup {
                    group_id: "b".into(),
                    display_name: "B".into(),
                    initial_members: vec![],
                },
            ),
            op(
                &k,
                400,
                DomainWitness::zero_prev_hash_b64(),
                "p",
                DomainStateOp::MoveMember {
                    device_id: "p".into(),
                    from_group_id: "a".into(),
                    to_group_id: "b".into(),
                },
            ),
        ];
        let view = DomainStateView::project_chain(&chain);
        assert!(view.groups.get("a").unwrap().members.is_empty());
        assert_eq!(
            view.groups.get("b").unwrap().members,
            vec!["p".to_string()]
        );
    }

    #[test]
    fn set_leader_refuses_non_member() {
        let k = fresh_key();
        let chain = vec![
            admit(&k, 100, DomainWitness::zero_prev_hash_b64(), "p", "P"),
            op(
                &k,
                200,
                DomainWitness::zero_prev_hash_b64(),
                "p",
                DomainStateOp::CreateGroup {
                    group_id: "g".into(),
                    display_name: "G".into(),
                    initial_members: vec!["p".into()],
                },
            ),
            op(
                &k,
                300,
                DomainWitness::zero_prev_hash_b64(),
                "p",
                DomainStateOp::SetGroupLeader {
                    group_id: "g".into(),
                    leader_device_id: "non-member".into(),
                },
            ),
        ];
        let view = DomainStateView::project_chain(&chain);
        assert!(view.current_leader("g").is_none());
    }

    #[test]
    fn pin_source_host_overrides_explicit_leader() {
        let k = fresh_key();
        let chain = vec![
            admit(&k, 100, DomainWitness::zero_prev_hash_b64(), "p", "P"),
            op(
                &k,
                200,
                DomainWitness::zero_prev_hash_b64(),
                "p",
                DomainStateOp::CreateGroup {
                    group_id: "g".into(),
                    display_name: "G".into(),
                    initial_members: vec!["p".into()],
                },
            ),
            op(
                &k,
                300,
                DomainWitness::zero_prev_hash_b64(),
                "p",
                DomainStateOp::SetGroupLeader {
                    group_id: "g".into(),
                    leader_device_id: "p".into(),
                },
            ),
            op(
                &k,
                400,
                DomainWitness::zero_prev_hash_b64(),
                "p",
                DomainStateOp::PinSourceHost {
                    group_id: "g".into(),
                    source_host_device_id: "p".into(),
                },
            ),
        ];
        let view = DomainStateView::project_chain(&chain);
        // current_leader prefers pinned over explicit.
        assert_eq!(view.current_leader("g"), Some("p"));
    }

    #[test]
    fn successor_protocol_promotes_on_leader_removal() {
        let k = fresh_key();
        let chain = vec![
            admit(&k, 100, DomainWitness::zero_prev_hash_b64(), "p1", "P1"),
            admit(&k, 110, DomainWitness::zero_prev_hash_b64(), "p2", "P2"),
            op(
                &k,
                200,
                DomainWitness::zero_prev_hash_b64(),
                "p1",
                DomainStateOp::CreateGroup {
                    group_id: "g".into(),
                    display_name: "G".into(),
                    initial_members: vec!["p1".into(), "p2".into()],
                },
            ),
            op(
                &k,
                300,
                DomainWitness::zero_prev_hash_b64(),
                "p1",
                DomainStateOp::SetGroupLeader {
                    group_id: "g".into(),
                    leader_device_id: "p1".into(),
                },
            ),
            op(
                &k,
                400,
                DomainWitness::zero_prev_hash_b64(),
                "p1",
                DomainStateOp::SelectSuccessorOnLeaderRemoval {
                    group_id: "g".into(),
                    successor_device_id: "p2".into(),
                },
            ),
            op(
                &k,
                500,
                DomainWitness::zero_prev_hash_b64(),
                "p1",
                DomainStateOp::RemoveMemberFromGroup {
                    group_id: "g".into(),
                    device_id: "p1".into(),
                },
            ),
        ];
        let view = DomainStateView::project_chain(&chain);
        assert_eq!(view.current_leader("g"), Some("p2"));
        let g = view.groups.get("g").unwrap();
        assert!(g.pending_successor.is_none());
        assert!(!g.members.contains(&"p1".to_string()));
    }

    #[test]
    fn cancel_successor_clears_pending_selection() {
        let k = fresh_key();
        let chain = vec![
            admit(&k, 100, DomainWitness::zero_prev_hash_b64(), "p", "P"),
            op(
                &k,
                200,
                DomainWitness::zero_prev_hash_b64(),
                "p",
                DomainStateOp::CreateGroup {
                    group_id: "g".into(),
                    display_name: "G".into(),
                    initial_members: vec!["p".into()],
                },
            ),
            op(
                &k,
                300,
                DomainWitness::zero_prev_hash_b64(),
                "p",
                DomainStateOp::SelectSuccessorOnLeaderRemoval {
                    group_id: "g".into(),
                    successor_device_id: "p".into(),
                },
            ),
            op(
                &k,
                400,
                DomainWitness::zero_prev_hash_b64(),
                "p",
                DomainStateOp::CancelSuccessorSelection {
                    group_id: "g".into(),
                },
            ),
        ];
        let view = DomainStateView::project_chain(&chain);
        assert!(view.groups.get("g").unwrap().pending_successor.is_none());
    }

    #[test]
    fn relay_declaration_recorded_in_projection() {
        let k = fresh_key();
        let chain = vec![
            admit(&k, 100, DomainWitness::zero_prev_hash_b64(), "p", "P"),
            op(
                &k,
                200,
                DomainWitness::zero_prev_hash_b64(),
                "p",
                DomainStateOp::DeclareNetworkRelay {
                    networks: vec![NetworkDeclaration {
                        network_id: "audio-vlan-10".into(),
                        endpoint: endpoints()[0].clone(),
                        reach: NetworkReach::LocalL2,
                    }],
                    capabilities: vec![RelayCapability::ChainForward],
                },
            ),
        ];
        let view = DomainStateView::project_chain(&chain);
        let relay = view.relays.get("p").unwrap();
        assert_eq!(relay.networks.len(), 1);
        assert_eq!(relay.networks[0].network_id, "audio-vlan-10");
    }

    #[test]
    fn admitted_devices_excludes_discarded() {
        let k = fresh_key();
        let chain = vec![
            admit(&k, 100, DomainWitness::zero_prev_hash_b64(), "p1", "P1"),
            admit(&k, 110, DomainWitness::zero_prev_hash_b64(), "p2", "P2"),
            op(
                &k,
                200,
                DomainWitness::zero_prev_hash_b64(),
                "p1",
                DomainStateOp::DiscardPeer {
                    device_id: "p1".into(),
                    reason: None,
                },
            ),
        ];
        let view = DomainStateView::project_chain(&chain);
        let admitted: Vec<_> = view
            .admitted_devices()
            .map(|row| row.device_id.clone())
            .collect();
        assert_eq!(admitted, vec!["p2".to_string()]);
    }

    /// A chain that admits `p` and then applies `ops` in order, one
    /// witness per op with rising timestamps.
    fn chain_of(k: &SigningKey, ops: Vec<DomainStateOp>) -> Vec<DomainWitness> {
        let mut chain =
            vec![admit(k, 100, DomainWitness::zero_prev_hash_b64(), "p", "P")];
        for (i, o) in ops.into_iter().enumerate() {
            chain.push(op(
                k,
                200 + 100 * i as u64,
                DomainWitness::zero_prev_hash_b64(),
                "p",
                o,
            ));
        }
        chain
    }

    fn create(group_id: &str, members: &[&str]) -> DomainStateOp {
        DomainStateOp::CreateGroup {
            group_id: group_id.into(),
            display_name: group_id.into(),
            initial_members: members.iter().map(|m| (*m).to_string()).collect(),
        }
    }

    fn group_in_group(group_id: &str, member_group_id: &str) -> DomainStateOp {
        DomainStateOp::AddGroupToGroup {
            group_id: group_id.into(),
            member_group_id: member_group_id.into(),
        }
    }

    #[test]
    fn add_group_to_group_lands_in_member_groups_and_never_in_members() {
        let k = fresh_key();
        // A device whose id equals the member group's id must not be
        // confused with the group.
        let chain = chain_of(
            &k,
            vec![
                create("master", &["p"]),
                create("sub", &["q"]),
                create("sub-2", &["sub"]),
                group_in_group("master", "sub"),
                group_in_group("master", "sub-2"),
            ],
        );
        let view = DomainStateView::project_chain(&chain);
        let master = view.groups.get("master").unwrap();
        assert_eq!(
            master.member_groups,
            vec!["sub".to_string(), "sub-2".to_string()]
        );
        assert_eq!(master.members, vec!["p".to_string()]);
        let sub = view.groups.get("sub").unwrap();
        assert!(sub.member_groups.is_empty());
        assert_eq!(sub.members, vec!["q".to_string()]);
        // The device that shares a group id stays a device member of
        // its own group and is untouched.
        assert_eq!(
            view.groups.get("sub-2").unwrap().members,
            vec!["sub".to_string()]
        );
    }

    #[test]
    fn add_group_to_group_replays_to_the_same_projection() {
        let k = fresh_key();
        let chain = chain_of(
            &k,
            vec![
                create("master", &["p", "p2"]),
                create("sub", &["q"]),
                create("other", &["r"]),
                group_in_group("master", "sub"),
                group_in_group("other", "sub"),
                group_in_group("master", "master"),
            ],
        );
        let whole = DomainStateView::project_chain(&chain);

        let mut incremental = DomainStateView::default();
        for w in &chain {
            incremental.apply(w);
        }
        // The op crosses the wire as JSON; replay what a peer
        // would decode.
        let mut decoded = DomainStateView::default();
        for w in &chain {
            let json = serde_json::to_string(w).unwrap();
            let back: DomainWitness = serde_json::from_str(&json).unwrap();
            decoded.apply(&back);
        }

        for view in [&incremental, &decoded] {
            assert_eq!(view.groups, whole.groups);
            for id in ["master", "sub", "other"] {
                assert_eq!(
                    view.groups.get(id).unwrap().member_groups,
                    whole.groups.get(id).unwrap().member_groups
                );
                assert_eq!(
                    view.groups.get(id).unwrap().members,
                    whole.groups.get(id).unwrap().members
                );
            }
        }
        assert_eq!(
            whole.groups.get("master").unwrap().member_groups,
            vec!["sub".to_string()]
        );
        assert_eq!(
            whole.groups.get("master").unwrap().members,
            vec!["p".to_string(), "p2".to_string()]
        );
    }

    /// Every refusal the persistence stores make is a no-op on the
    /// projection, so a replica that replays a chain carrying a
    /// refused add lands on the same groups as the one that refused it.
    #[test]
    fn refused_group_adds_leave_the_projection_unchanged() {
        let k = fresh_key();
        let base_ops = vec![
            create("master", &["p"]),
            create("sub", &["q"]),
            create("free", &["r"]),
            create("master-2", &["s"]),
            group_in_group("master", "sub"),
        ];
        let base =
            DomainStateView::project_chain(&chain_of(&k, base_ops.clone()));
        let refused: Vec<(&str, DomainStateOp)> = vec![
            ("self", group_in_group("free", "free")),
            ("unknown parent", group_in_group("ghost", "free")),
            ("unknown member", group_in_group("free", "ghost")),
            (
                "third level, parent is already a member",
                group_in_group("sub", "free"),
            ),
            (
                "third level, member already holds a group",
                group_in_group("free", "master"),
            ),
            ("second parent", group_in_group("master-2", "sub")),
        ];
        for (name, refused_op) in refused {
            let mut ops = base_ops.clone();
            ops.push(refused_op);
            let view = DomainStateView::project_chain(&chain_of(&k, ops));
            for id in ["master", "sub", "free", "master-2"] {
                let got = view.groups.get(id).unwrap();
                let want = base.groups.get(id).unwrap();
                assert_eq!(
                    got.member_groups, want.member_groups,
                    "{name}: {id}"
                );
                assert_eq!(got.members, want.members, "{name}: {id}");
                assert_eq!(
                    got.modified_at_ns, want.modified_at_ns,
                    "{name}: {id} was touched by a refused add"
                );
            }
            assert!(!view.groups.contains_key("ghost"), "{name}");
        }
        // The first parent stays after a second parent was offered.
        let second = chain_of(&k, {
            let mut ops = base_ops.clone();
            ops.push(group_in_group("master-2", "sub"));
            ops
        });
        let view = DomainStateView::project_chain(&second);
        assert_eq!(
            view.groups.get("master").unwrap().member_groups,
            vec!["sub".to_string()]
        );
        assert!(view
            .groups
            .get("master-2")
            .unwrap()
            .member_groups
            .is_empty());
    }

    #[test]
    fn adding_the_same_group_again_records_it_once() {
        let k = fresh_key();
        let chain = chain_of(
            &k,
            vec![
                create("master", &["p"]),
                create("sub", &["q"]),
                group_in_group("master", "sub"),
                group_in_group("master", "sub"),
            ],
        );
        let view = DomainStateView::project_chain(&chain);
        assert_eq!(
            view.groups.get("master").unwrap().member_groups,
            vec!["sub".to_string()]
        );
    }

    #[test]
    fn delete_group_drops_it_from_every_member_groups_list() {
        let k = fresh_key();
        let ops = vec![
            create("m1", &["p"]),
            create("m2", &["q"]),
            create("s1", &["r"]),
            create("s2", &["t"]),
            group_in_group("m1", "s1"),
            group_in_group("m2", "s2"),
        ];
        let mut with_delete = ops.clone();
        with_delete.push(DomainStateOp::DeleteGroup {
            group_id: "s1".into(),
        });
        let view = DomainStateView::project_chain(&chain_of(&k, with_delete));
        assert!(!view.groups.contains_key("s1"));
        assert!(view.groups.get("m1").unwrap().member_groups.is_empty());
        assert_eq!(
            view.groups.get("m2").unwrap().member_groups,
            vec!["s2".to_string()]
        );
        // The freed child id can be taken by another parent.
        let mut again = ops;
        again.push(DomainStateOp::DeleteGroup {
            group_id: "s2".into(),
        });
        again.push(create("s2", &["u"]));
        again.push(group_in_group("m1", "s2"));
        let view = DomainStateView::project_chain(&chain_of(&k, again));
        assert!(view.groups.get("m2").unwrap().member_groups.is_empty());
        assert_eq!(
            view.groups.get("m1").unwrap().member_groups,
            vec!["s1".to_string(), "s2".to_string()]
        );
    }

    /// Deleting a parent leaves the child, which becomes free to take a
    /// new parent.
    #[test]
    fn deleting_the_parent_frees_the_member_group() {
        let k = fresh_key();
        let chain = chain_of(
            &k,
            vec![
                create("m1", &["p"]),
                create("m2", &["q"]),
                create("sub", &["r"]),
                group_in_group("m1", "sub"),
                DomainStateOp::DeleteGroup {
                    group_id: "m1".into(),
                },
                group_in_group("m2", "sub"),
            ],
        );
        let view = DomainStateView::project_chain(&chain);
        assert!(view.groups.contains_key("sub"));
        assert_eq!(
            view.groups.get("m2").unwrap().member_groups,
            vec!["sub".to_string()]
        );
    }

    fn group_out_of_group(
        group_id: &str,
        member_group_id: &str,
    ) -> DomainStateOp {
        DomainStateOp::RemoveGroupFromGroup {
            group_id: group_id.into(),
            member_group_id: member_group_id.into(),
        }
    }

    /// Removing a group from a group ends the membership and nothing
    /// else: the child group, its devices, and a device member of the
    /// parent that shares the child's id all stay.
    #[test]
    fn remove_group_from_group_ends_only_the_membership() {
        let k = fresh_key();
        // The parent also holds a device whose id equals the child
        // group's id.
        let chain = chain_of(
            &k,
            vec![
                create("master", &["p", "sub"]),
                create("sub", &["q", "r"]),
                group_in_group("master", "sub"),
                group_out_of_group("master", "sub"),
            ],
        );
        let view = DomainStateView::project_chain(&chain);
        let master = view.groups.get("master").unwrap();
        assert!(master.member_groups.is_empty());
        assert_eq!(master.members, vec!["p".to_string(), "sub".to_string()]);
        let sub = view.groups.get("sub").expect("the child group stays");
        assert_eq!(sub.members, vec!["q".to_string(), "r".to_string()]);
        assert!(sub.member_groups.is_empty());
    }

    #[test]
    fn remove_group_from_group_touches_that_groups_list_only() {
        let k = fresh_key();
        let base = vec![
            create("m1", &["p"]),
            create("m2", &["q"]),
            create("s1", &["r"]),
            create("s2", &["t"]),
            group_in_group("m1", "s1"),
            group_in_group("m2", "s2"),
        ];
        let before =
            DomainStateView::project_chain(&chain_of(&k, base.clone()));
        // Named under the wrong parent: nothing moves.
        let mut wrong = base.clone();
        wrong.push(group_out_of_group("m2", "s1"));
        let view = DomainStateView::project_chain(&chain_of(&k, wrong));
        assert_eq!(view.groups, before.groups);
        // Named under the right parent: only that list changes.
        let mut right = base;
        right.push(group_out_of_group("m1", "s1"));
        let view = DomainStateView::project_chain(&chain_of(&k, right));
        assert!(view.groups.get("m1").unwrap().member_groups.is_empty());
        assert_eq!(
            view.groups.get("m2").unwrap().member_groups,
            vec!["s2".to_string()]
        );
    }

    #[test]
    fn removing_an_absent_or_unknown_group_member_is_a_no_op() {
        let k = fresh_key();
        let base = vec![
            create("master", &["p"]),
            create("sub", &["q"]),
            group_in_group("master", "sub"),
        ];
        let before =
            DomainStateView::project_chain(&chain_of(&k, base.clone()));
        for (name, o) in [
            ("unknown parent", group_out_of_group("ghost", "sub")),
            ("unknown member", group_out_of_group("master", "ghost")),
            ("not a member", group_out_of_group("sub", "master")),
        ] {
            let mut ops = base.clone();
            ops.push(o);
            let view = DomainStateView::project_chain(&chain_of(&k, ops));
            assert_eq!(view.groups, before.groups, "{name}");
        }
    }

    /// After the removal the old parent no longer blocks a new one,
    /// and the parent that lost its group can itself be nested.
    #[test]
    fn after_removal_the_child_takes_a_different_parent() {
        let k = fresh_key();
        let chain = chain_of(
            &k,
            vec![
                create("m1", &["p"]),
                create("m2", &["q"]),
                create("sub", &["r"]),
                create("top", &["t"]),
                group_in_group("m1", "sub"),
                // Blocked while m1 holds it: second parent.
                group_in_group("m2", "sub"),
                // Blocked while m1 holds a group: third level.
                group_in_group("top", "m1"),
                group_out_of_group("m1", "sub"),
                group_in_group("m2", "sub"),
                group_in_group("top", "m1"),
            ],
        );
        let view = DomainStateView::project_chain(&chain);
        assert!(view.groups.get("m1").unwrap().member_groups.is_empty());
        assert_eq!(
            view.groups.get("m2").unwrap().member_groups,
            vec!["sub".to_string()]
        );
        assert_eq!(
            view.groups.get("top").unwrap().member_groups,
            vec!["m1".to_string()]
        );
    }

    #[test]
    fn remove_group_from_group_replays_to_the_same_projection() {
        let k = fresh_key();
        let chain = chain_of(
            &k,
            vec![
                create("master", &["p", "sub"]),
                create("sub", &["q"]),
                create("sub-2", &["r"]),
                group_in_group("master", "sub"),
                group_in_group("master", "sub-2"),
                group_out_of_group("master", "sub"),
                group_out_of_group("master", "sub"),
            ],
        );
        let whole = DomainStateView::project_chain(&chain);
        let mut incremental = DomainStateView::default();
        let mut decoded = DomainStateView::default();
        for w in &chain {
            incremental.apply(w);
            let json = serde_json::to_string(w).unwrap();
            let back: DomainWitness = serde_json::from_str(&json).unwrap();
            decoded.apply(&back);
        }
        assert_eq!(incremental.groups, whole.groups);
        assert_eq!(decoded.groups, whole.groups);
        let master = whole.groups.get("master").unwrap();
        assert_eq!(master.member_groups, vec!["sub-2".to_string()]);
        assert_eq!(master.members, vec!["p".to_string(), "sub".to_string()]);
        assert_eq!(
            whole.groups.get("sub").unwrap().members,
            vec!["q".to_string()]
        );
    }

    fn set_delay(
        group_id: &str,
        kind: GroupMemberKind,
        member_id: &str,
        delay_ms: u32,
    ) -> DomainStateOp {
        DomainStateOp::SetMemberDelay {
            group_id: group_id.into(),
            member_kind: kind,
            member_id: member_id.into(),
            delay_ms,
        }
    }

    fn delay_of(
        view: &DomainStateView,
        group_id: &str,
        kind: GroupMemberKind,
        member_id: &str,
    ) -> Option<u32> {
        view.member_delay(group_id, kind, member_id)
    }

    /// A delay is held per member, named by kind and id; a device and a
    /// group sharing an id string have separate delays; a member with no
    /// delay reads 0; and replay lands on the same projection.
    #[test]
    fn set_member_delay_is_held_per_kind_and_replays() {
        use GroupMemberKind::{Device, Group};
        let k = fresh_key();
        let chain = chain_of(
            &k,
            vec![
                create("master", &["p", "sub"]),
                create("sub", &["q"]),
                group_in_group("master", "sub"),
                set_delay("master", Device, "p", 120),
                set_delay("master", Device, "sub", 40),
                set_delay("master", Group, "sub", 300),
            ],
        );
        let whole = DomainStateView::project_chain(&chain);
        assert_eq!(delay_of(&whole, "master", Device, "p"), Some(120));
        assert_eq!(delay_of(&whole, "master", Device, "sub"), Some(40));
        assert_eq!(delay_of(&whole, "master", Group, "sub"), Some(300));
        // No delay set: reads 0 for a current member.
        let none = DomainStateView::project_chain(&chain_of(
            &k,
            vec![create("master", &["p"])],
        ));
        assert_eq!(delay_of(&none, "master", Device, "p"), Some(0));
        // `members` is untouched.
        assert_eq!(
            whole.groups.get("master").unwrap().members,
            vec!["p".to_string(), "sub".to_string()]
        );
        let mut incremental = DomainStateView::default();
        let mut decoded = DomainStateView::default();
        for w in &chain {
            incremental.apply(w);
            let json = serde_json::to_string(w).unwrap();
            let back: DomainWitness = serde_json::from_str(&json).unwrap();
            decoded.apply(&back);
        }
        assert_eq!(incremental.groups, whole.groups);
        assert_eq!(decoded.groups, whole.groups);
    }

    /// The range is 0..=2000 inclusive; anything else, and a name that
    /// is not a current member of that kind, is a no-op on every replica.
    #[test]
    fn set_member_delay_refusals_are_no_ops_in_the_projection() {
        use GroupMemberKind::{Device, Group};
        let k = fresh_key();
        let base = vec![
            create("master", &["p"]),
            create("sub", &["q"]),
            group_in_group("master", "sub"),
        ];
        let before =
            DomainStateView::project_chain(&chain_of(&k, base.clone()));
        for (name, o) in [
            ("above range", set_delay("master", Device, "p", 2001)),
            (
                "far above range",
                set_delay("master", Device, "p", u32::MAX),
            ),
            (
                "not a device member",
                set_delay("master", Device, "ghost", 10),
            ),
            ("group id as device", set_delay("master", Device, "sub", 10)),
            ("device id as group", set_delay("master", Group, "p", 10)),
            ("unknown group", set_delay("ghost", Device, "p", 10)),
            ("not a member group", set_delay("sub", Group, "master", 10)),
        ] {
            let mut ops = base.clone();
            ops.push(o);
            let view = DomainStateView::project_chain(&chain_of(&k, ops));
            assert_eq!(view.groups, before.groups, "{name}");
        }
        // The bounds themselves are valid.
        for ms in [0u32, 2000] {
            let mut ops = base.clone();
            ops.push(set_delay("master", Device, "p", ms));
            let view = DomainStateView::project_chain(&chain_of(&k, ops));
            assert_eq!(delay_of(&view, "master", Device, "p"), Some(ms));
        }
        // A later value replaces; an out-of-range one after it does not.
        let mut ops = base;
        ops.push(set_delay("master", Device, "p", 500));
        ops.push(set_delay("master", Device, "p", 100));
        ops.push(set_delay("master", Device, "p", 2001));
        let view = DomainStateView::project_chain(&chain_of(&k, ops));
        assert_eq!(delay_of(&view, "master", Device, "p"), Some(100));
    }

    /// A member that leaves takes its delay; coming back reads 0.
    #[test]
    fn a_released_members_delay_does_not_survive() {
        use GroupMemberKind::{Device, Group};
        let k = fresh_key();
        let read = |ops: Vec<DomainStateOp>| {
            DomainStateView::project_chain(&chain_of(&k, ops))
        };
        let base = vec![
            create("master", &["p", "r"]),
            create("other", &["t"]),
            create("sub", &["q"]),
            group_in_group("master", "sub"),
            set_delay("master", Device, "p", 120),
            set_delay("master", Group, "sub", 300),
        ];
        // A device removed and added back.
        let mut ops = base.clone();
        ops.push(DomainStateOp::RemoveMemberFromGroup {
            group_id: "master".into(),
            device_id: "p".into(),
        });
        let view = read(ops.clone());
        assert_eq!(delay_of(&view, "master", Device, "p"), None);
        assert!(!view
            .groups
            .get("master")
            .unwrap()
            .member_delays
            .contains_key(&(Device, "p".to_string())));
        ops.push(DomainStateOp::AddMemberToGroup {
            group_id: "master".into(),
            device_id: "p".into(),
        });
        assert_eq!(delay_of(&read(ops), "master", Device, "p"), Some(0));
        // A device moved away and back.
        let mut ops = base.clone();
        for (from, to) in [("master", "other"), ("other", "master")] {
            ops.push(DomainStateOp::MoveMember {
                device_id: "p".into(),
                from_group_id: from.into(),
                to_group_id: to.into(),
            });
        }
        assert_eq!(delay_of(&read(ops), "master", Device, "p"), Some(0));
        // A member group released and admitted again.
        let mut ops = base.clone();
        ops.push(group_out_of_group("master", "sub"));
        let view = read(ops.clone());
        assert_eq!(delay_of(&view, "master", Group, "sub"), None);
        ops.push(group_in_group("master", "sub"));
        assert_eq!(delay_of(&read(ops), "master", Group, "sub"), Some(0));
        // A member group deleted and a new one made under the same id.
        let mut ops = base.clone();
        ops.push(DomainStateOp::DeleteGroup {
            group_id: "sub".into(),
        });
        let view = read(ops.clone());
        assert!(view
            .groups
            .get("master")
            .unwrap()
            .member_delays
            .keys()
            .all(|(kind, _)| *kind == Device));
        ops.push(create("sub", &["u"]));
        ops.push(group_in_group("master", "sub"));
        assert_eq!(delay_of(&read(ops), "master", Group, "sub"), Some(0));
        // The other members keep theirs.
        let mut ops = base;
        ops.push(group_out_of_group("master", "sub"));
        assert_eq!(delay_of(&read(ops), "master", Device, "p"), Some(120));
    }

    fn move_group(
        from: &str,
        to: &str,
        member_group_id: &str,
    ) -> DomainStateOp {
        DomainStateOp::MoveGroupToGroup {
            member_group_id: member_group_id.into(),
            from_group_id: from.into(),
            to_group_id: to.into(),
        }
    }

    /// Two parents, a child under the first, a device on the first that
    /// shares the child's id, and a delay stored for the child.
    fn parents_and_child() -> Vec<DomainStateOp> {
        use GroupMemberKind::{Device, Group};
        vec![
            create("old", &["p", "kid"]),
            create("new", &["r"]),
            create("kid", &["q", "t"]),
            group_in_group("old", "kid"),
            set_delay("old", Group, "kid", 300),
            set_delay("old", Device, "kid", 50),
        ]
    }

    fn read(k: &SigningKey, ops: Vec<DomainStateOp>) -> DomainStateView {
        DomainStateView::project_chain(&chain_of(k, ops))
    }

    #[test]
    fn move_group_to_group_puts_the_child_on_the_destination_only() {
        let k = fresh_key();
        let mut ops = parents_and_child();
        ops.push(move_group("old", "new", "kid"));
        let view = read(&k, ops);
        let old = view.groups.get("old").unwrap();
        let new = view.groups.get("new").unwrap();
        // On the destination, and only there.
        assert_eq!(new.member_groups, vec!["kid".to_string()]);
        assert!(old.member_groups.is_empty());
        let holders = view
            .groups
            .values()
            .filter(|g| g.member_groups.iter().any(|m| m == "kid"))
            .count();
        assert_eq!(holders, 1);
        // The child stays, with its own members.
        let kid = view.groups.get("kid").expect("the child group stays");
        assert_eq!(kid.members, vec!["q".to_string(), "t".to_string()]);
        // The device on the source that shares the child's id stays,
        // and keeps its own delay.
        assert_eq!(old.members, vec!["p".to_string(), "kid".to_string()]);
        assert_eq!(
            delay_of(&view, "old", GroupMemberKind::Device, "kid"),
            Some(50)
        );
        // New devices on the destination are untouched.
        assert_eq!(new.members, vec!["r".to_string()]);
    }

    #[test]
    fn move_group_to_group_drops_the_source_delay_and_does_not_copy_it() {
        use GroupMemberKind::Group;
        let k = fresh_key();
        let mut ops = parents_and_child();
        ops.push(move_group("old", "new", "kid"));
        let view = read(&k, ops.clone());
        // The source no longer holds the child, so it has no delay.
        assert_eq!(delay_of(&view, "old", Group, "kid"), None);
        assert!(!view
            .groups
            .get("old")
            .unwrap()
            .member_delays
            .contains_key(&(Group, "kid".to_string())));
        // The destination reads 0, and holds no stored value.
        assert_eq!(delay_of(&view, "new", Group, "kid"), Some(0));
        assert!(!view
            .groups
            .get("new")
            .unwrap()
            .member_delays
            .contains_key(&(Group, "kid".to_string())));
        // A delay set afterwards is the destination's own.
        ops.push(set_delay("new", Group, "kid", 80));
        let view = read(&k, ops);
        assert_eq!(delay_of(&view, "new", Group, "kid"), Some(80));
    }

    #[test]
    fn move_group_to_group_touches_the_two_parents_and_no_other_group() {
        let k = fresh_key();
        let mut base = parents_and_child();
        base.push(create("other", &["u"]));
        let before = read(&k, base.clone());
        let mut ops = base;
        ops.push(move_group("old", "new", "kid"));
        let after = read(&k, ops);
        for id in ["kid", "other"] {
            assert_eq!(after.groups.get(id), before.groups.get(id), "{id}");
        }
        for id in ["old", "new"] {
            assert!(
                after.groups.get(id).unwrap().modified_at_ns
                    > before.groups.get(id).unwrap().modified_at_ns,
                "{id}"
            );
        }
    }

    #[test]
    fn move_group_to_group_refusals_change_nothing() {
        let k = fresh_key();
        let mut base = parents_and_child();
        base.extend([
            create("third", &["v"]),
            create("lone", &["w"]),
            create("deep", &["x"]),
            create("under", &["y"]),
            group_in_group("deep", "under"),
        ]);
        let before = read(&k, base.clone());
        let cases: Vec<(&str, DomainStateOp)> = vec![
            ("same group on both sides", move_group("old", "old", "kid")),
            ("unknown source", move_group("ghost", "new", "kid")),
            ("unknown destination", move_group("old", "ghost", "kid")),
            ("unknown child", move_group("old", "new", "ghost")),
            (
                "child is not a member of the source",
                move_group("new", "third", "kid"),
            ),
            (
                "child is not a member of any group",
                move_group("old", "new", "lone"),
            ),
            (
                "child under some other parent",
                move_group("third", "new", "kid"),
            ),
            (
                "a group is not its own member",
                move_group("old", "kid", "kid"),
            ),
            (
                "destination is a member of a group",
                move_group("old", "under", "kid"),
            ),
            ("child holds a group", move_group("old", "new", "deep")),
            ("blank child", move_group("old", "new", "")),
        ];
        for (name, op) in cases {
            let mut ops = base.clone();
            ops.push(op);
            let after = read(&k, ops);
            assert_eq!(after.groups, before.groups, "{name} changed a group");
        }
    }

    #[test]
    fn move_group_to_group_replays_to_the_same_projection() {
        let k = fresh_key();
        let mut ops = parents_and_child();
        ops.push(move_group("old", "new", "kid"));
        ops.push(set_delay("new", GroupMemberKind::Group, "kid", 80));
        let chain = chain_of(&k, ops);
        let whole = DomainStateView::project_chain(&chain);
        let mut incremental = DomainStateView::default();
        let mut decoded = DomainStateView::default();
        for w in &chain {
            incremental.apply(w);
            let json = serde_json::to_string(w).unwrap();
            let back: DomainWitness = serde_json::from_str(&json).unwrap();
            decoded.apply(&back);
        }
        assert_eq!(incremental.groups, whole.groups);
        assert_eq!(decoded.groups, whole.groups);
        assert_eq!(
            whole.groups.get("new").unwrap().member_groups,
            vec!["kid".to_string()]
        );
    }

    #[test]
    fn a_second_move_of_the_same_child_is_refused_and_a_move_back_works() {
        let k = fresh_key();
        let mut ops = parents_and_child();
        ops.push(move_group("old", "new", "kid"));
        // The child is no longer under the source.
        ops.push(move_group("old", "new", "kid"));
        let view = read(&k, ops.clone());
        assert_eq!(
            view.groups.get("new").unwrap().member_groups,
            vec!["kid".to_string()]
        );
        // Moving it back is one move, and ends on the first parent.
        ops.push(move_group("new", "old", "kid"));
        let view = read(&k, ops);
        assert_eq!(
            view.groups.get("old").unwrap().member_groups,
            vec!["kid".to_string()]
        );
        assert!(view.groups.get("new").unwrap().member_groups.is_empty());
    }

    /// The module header's `SetMemberDelay` bullet says what the
    /// receiver adds and what a group-kind delay is, and carries no
    /// claim that the stored delay goes unused. Comment markers and
    /// line breaks are not part of the sentence: the file is read as
    /// running prose.
    #[test]
    fn the_set_member_delay_bullet_says_what_the_receiver_adds() {
        let flat = include_str!("projection.rs")
            .lines()
            .map(|l| {
                l.trim_start()
                    .trim_start_matches("//!")
                    .trim_start_matches("///")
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
        let stale = ["nothing", "applies"].join(" ");
        let marker = ["- `setmemberdelay`", "records"].join(" ");
        let own = ["this", "device's", "own", "device-kind", "delay"].join(" ");
        let parent = [
            "the", "parent", "delay", "for", "the", "devices", "in", "that",
            "member", "group",
        ]
        .join(" ");
        let not_own = [
            "is", "not", "added", "as", "this", "device's", "own", "delay",
        ]
        .join(" ");
        assert!(!flat.contains(&stale), "the header still says {stale}");
        let start = flat.find(&marker).expect("the SetMemberDelay bullet");
        let rest = &flat[start + 2..];
        let bullet = &rest[..rest.find(" - `").unwrap_or(rest.len())];
        assert!(
            bullet.contains(&own),
            "the bullet omits the receiver's delay"
        );
        assert!(
            bullet.contains(&parent),
            "the bullet omits the parent delay"
        );
        assert!(
            bullet.contains(&not_own),
            "the bullet omits the not-own clause"
        );
        // The apply rule in the bullet stays.
        assert!(bullet.contains("current member of that kind"));
        assert!(bullet.contains("0..=2000 ms"));
        assert!(bullet.contains("anything else is a no-op"));
        assert!(bullet.contains("takes its delay with it"));
    }
}
