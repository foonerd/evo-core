# Plugin Contract

Status: engineering-layer contract for evo plugin authors.
Audience: plugin authors (first-party and third-party), steward maintainers.
Vocabulary: per `docs/CONCEPT.md`.

This document defines the universal plugin contract. Every plugin satisfies this contract, regardless of transport, language, or trust class. The contract has two transports:

- In-process: Rust trait, compiled into the steward or loaded as cdylib.
- Out-of-process: Unix-socket protocol, any language.

Both transports carry the same messages, the same verbs, the same semantics. In-process is faster; out-of-process is isolated. Authors choose per plugin based on trust, performance, and language.

## 1. Plugin Kinds

Every plugin is exactly one of four kinds, declared in its manifest:

| Kind | Instance shape | Interaction shape |
|------|----------------|-------------------|
| Singleton Respondent | Singleton | Respondent |
| Singleton Warden | Singleton | Warden |
| Factory Respondent | Factory | Respondent |
| Factory Warden | Factory | Warden |

SINGLETON: one instance for the life of the plugin.

FACTORY: produces variable instances over time, driven by world events (a USB drive appears, a network peer is discovered, a pairing is established). Each instance is registered as a separate occupant of the target shelf.

RESPONDENT: handles discrete request-response exchanges. Stateless from the steward's view (plugin-internal state is the plugin's business).

WARDEN: takes custody of sustained work (playback, mount, connection, session, display surface). Reports state continuously, accepts course corrections, releases custody on instruction or failure.

### Plugin kind is orthogonal to shelf occupancy

A plugin kind names the interaction shape and instance shape of the plugin **process**. It does NOT pin the plugin to a single shelf. A plugin's manifest may stock one shelf (the conventional case, declared via the legacy `[target]` block) or multiple shelves (the multi-stocking case, declared via the `[[stockings]]` array per `PLUGIN_PACKAGING.md` §2.1.1). The framework's single-occupancy invariant runs at the stocking level — each shelf has at most one stocking at admission time — not at the plugin level.

A Singleton Warden plugin may hold its primary warden stocking on one shelf and respondent stockings on adjacent shelves whose runtime substrate it already owns (e.g. a playback warden whose MPD substrate also carries queue / playlist / library respondent surfaces). The plugin's `kind.interaction` must be consistent with every stocking's `role`: a `warden` interaction permits both `warden` and `respondent` stocking roles; a `respondent` interaction permits only `respondent` stocking roles. A plugin's manifest declares the union of its stockings' verbs in `capabilities.respondent.request_types`; each stocking carries a disjoint partition of that union under its own `request_types` field; the dispatcher routes a wire request via the stocking whose shelf the request names.

## 2. Core Verbs (all plugins)

| Verb | Direction | Purpose |
|------|-----------|---------|
| `describe` | Steward -> Plugin | At admission: "tell me who you are". Plugin returns its manifest identity, shelf target, contract version, trust class, current capabilities. |
| `load` | Steward -> Plugin | "Prepare to operate." Plugin acquires any runtime resources, validates configuration, reports readiness. |
| `unload` | Steward -> Plugin | "Shut down gracefully." Plugin releases resources. |
| `health_check` | Steward -> Plugin | Periodic. Plugin reports alive and well or not. |
| `report_state` | Plugin -> Steward | Asynchronous. Plugin publishes state changes on its own schedule. Steward folds into projections. |
| `request_user_interaction` | Plugin -> Steward | Asynchronous. Plugin asks the steward to surface a user-facing prompt (authentication flow, confirmation, pairing code). Steward routes to whichever consumer can render it. |

## 3. Respondent Verbs

Respondents add one verb:

| Verb | Direction | Purpose |
|------|-----------|---------|
| `handle_request` | Steward -> Plugin | Deliver a request the steward has routed here. Plugin returns a response or an error. Request shape and response shape are declared by the target shelf. |

## 4. Warden Verbs

Wardens add four verbs:

| Verb | Direction | Purpose |
|------|-----------|---------|
| `take_custody` | Steward -> Plugin | Assign work. Plugin acknowledges and begins. From this point the plugin is responsible for the work until it reports done, reports failure, or is told to release. |
| `course_correct` | Steward -> Plugin | Modify ongoing custody without revoking it ("seek to position N", "retune to peer X", "reduce bitrate"). Fast-path-eligible. |
| `release_custody` | Steward -> Plugin | Gracefully terminate the current work. Plugin winds down, reports final state, returns to idle. |
| `report_custody_state` | Plugin -> Steward | Continuous while custody is held. Higher-volume than generic `report_state`; subject to rate limiting by the steward's projection layer. |

## 5. Factory Verbs

Factories add two verbs:

| Verb | Direction | Purpose |
|------|-----------|---------|
| `announce_instance` | Plugin -> Steward | Notify the steward that a new instance exists. Carries the instance's identity, shelf-shape payload, and lifecycle metadata. |
| `retract_instance` | Plugin -> Steward | Notify the steward that an instance no longer exists. |

Factory wardens compose both sets: their instances are individual wardens, each with its own custody lifecycle.

## 5.1 Administration Plugins

An administration plugin is a regular plugin (singleton or factory, respondent or warden) whose manifest declares `[capabilities] admin = true`. The flag is orthogonal to the kind matrix in Section 1: any of the four plugin kinds may also be an admin plugin. The flag requests two additional callbacks on `LoadContext`:

| Callback | Trait | Purpose |
|----------|-------|---------|
| `subject_admin` | `SubjectAdmin` | Force-retract an addressing claim owned by another plugin (cascades to `SubjectForgotten` when the last addressing on a subject is removed); merge two subjects into one; split one subject into two or more. |
| `relation_admin` | `RelationAdmin` | Force-retract a relation claim owned by another plugin (cascades to `RelationForgotten` when the last claimant on a relation is removed); suppress and unsuppress individual relations. |

These primitives are available today. The `SubjectAdmin::split` callback takes a `partitions: Vec<Vec<ExternalAddressing>>` directive and a `SplitRelationStrategy`; under `SplitRelationStrategy::Explicit` the operator supplies per-edge `ExplicitRelationAssignment` entries whose `target_new_id_index` references the partition cell the relation should follow (zero-based). The framework validates indices BEFORE the registry mints new IDs and refuses out-of-bounds indices with the structured `SplitTargetNewIdIndexOutOfBounds` error, leaving the registry untouched; valid indices are mapped to the corresponding freshly-minted canonical ID after the split commits.

Both callbacks are `Option<Arc<dyn Trait>>` in `LoadContext`. They are populated (non-None) for an admission if and only if (a) the manifest declares `capabilities.admin = true`, AND (b) the effective trust class is at or above `evo_trust::ADMIN_MINIMUM_TRUST` (currently `Privileged`). The admission-time gate refuses non-qualifying admin manifests with `StewardError::AdminTrustTooLow` before the plugin ever sees its `load` call; an admin plugin that nevertheless encounters `None` in `load` (for example, because it was constructed via a test harness that bypassed admission) should surface the misconfiguration as a `Permanent` error rather than silently no-oping subsequent requests.

The wiring layer enforces three discipline rules on every admin-callback invocation that carries a `target_plugin` argument (`forced_retract_addressing` / `forced_retract_claim`):

- **Target plugin must be currently admitted.** Before any other check the wiring confirms the named `target_plugin` corresponds to a plugin that is currently admitted on some shelf. A name that does not — typically an operator typo — is refused with `ReportError::TargetPluginUnknown { plugin }` and does not mutate state. The check is distinct from a silent storage no-op: a typo is an operator error worth surfacing, whereas a missing addressing or claim on a real plugin remains a silent no-op as before. The existence check runs first, so a typoed self-name (e.g. `"org.foo.adminn"` for `"org.foo.admin"`) surfaces `TargetPluginUnknown` rather than slipping past the structural self-check on string-equality grounds.
- **Self-plugin targeting is refused.** An admin plugin cannot force-retract its own claims through the admin surface; the regular plugin-owned retract path is the correct channel for that. Attempts return `ReportError::Invalid` and do not mutate state.
- **Cascade ordering is load-bearing.** When a force-retract causes a cascade (last addressing triggers `SubjectForgotten`, or last claimant triggers `RelationForgotten`), the admin happening (`SubjectAddressingForcedRetract` / `RelationClaimForcedRetract`) fires on the bus BEFORE the cascade happenings. Subscribers that react to `SubjectForgotten` or `RelationForgotten` by cleaning up auxiliary state can distinguish administrative corrections from plugin-driven retracts by observing the admin happening first.

On an admin-caused `RelationForgotten`, the `retracting_plugin` field names the ADMIN plugin, not any prior claimant; subscribers reading the happening stream know the retract originated with administrative authority.

Every admin-callback invocation that succeeds (including the silent `NotFound` outcome, which returns `Ok(())` but does not mutate state) is journalled into an in-memory `AdminLedger` on the steward side. The ledger captures admin plugin, target plugin, target subject / addressing / relation, reason, and timestamp. The ledger is a reviewable audit surface; a future revision may expose it through the client socket or a projection.

Reference implementation: `crates/evo-example-admin`. See `PLUGIN_AUTHORING.md` for a walkthrough.

## 5.2 Alias-Aware Subject Lookup (`SubjectQuerier`)

Plugins that retain canonical subject IDs across their own lifecycle — caches, indexers, anything that joins external state to a steward subject by ID — face an identity-stability problem when an admin plugin merges or splits subjects. The pre-merge IDs continue to live in the plugin's local store; the registry has retired them. The framework retains alias records indefinitely so a plugin holding a stale ID can recover the current identity, but the framework does NOT transparently follow aliases on resolve. Chasing the alias is an explicit plugin step, exposed through the `SubjectQuerier` callback on `LoadContext`.

| Callback | Trait | Purpose |
|----------|-------|---------|
| `subject_querier` | `SubjectQuerier` | Look up the alias record for a canonical subject ID, or walk the alias chain to the live subject. Read-only. |

`subject_querier` is `Option<Arc<dyn SubjectQuerier>>` on `LoadContext`. Unlike `subject_admin` and `relation_admin`, it is populated (non-None) for every admission regardless of capability or trust class: the surface is read-only, exposes only data the steward already considers public, and emits no happenings or audit entries. In-process plugins receive a registry-backed implementation; out-of-process (wire) plugins receive a wire-backed implementation that round-trips `describe_alias` / `describe_subject` frames over the same connection. Both transports observe the same shape and the same semantics; the wire path adds one round-trip per call.

The trait exposes two methods. The full Rust shape lives in `evo-plugin-sdk`; both methods return boxed futures (the trait is object-safe and Arc-shared across async tasks):

| Method | Returns | When to use |
|--------|---------|-------------|
| `describe_alias(subject_id) -> Result<Option<AliasRecord>, ReportError>` | `Some(record)` if the queried ID was retired; `None` if it is current OR unknown to the registry. | When the plugin already knows (or strongly suspects) the queried ID was retired and just wants the merge / split metadata. Single hop only. |
| `describe_subject_with_aliases(subject_id) -> Result<SubjectQueryResult, ReportError>` | `Found { record }` if current; `Aliased { chain, terminal }` if retired; `NotFound` if unknown. | When the plugin does not yet know whether the ID is current. Walks the chain to a single live terminal where possible. |

`SubjectQueryResult` is internally tagged by `kind` and is `#[non_exhaustive]`: plugins MUST tolerate future variants gracefully. See `SCHEMAS.md` section 5.7 for the JSON shape. `AliasRecord`, `SubjectRecord`, and `SubjectAddressingRecord` are documented in `SCHEMAS.md` sections 5.4 and 5.6.

**Chain-walk semantics.** `describe_subject_with_aliases` walks oldest-first: the steward starts at the queried ID, follows alias records hop by hop along the merge path, and stops when one of the following becomes true:

- The current ID resolves to a live subject. Returns `Found` (no hops walked) or `Aliased { chain, terminal: Some(...) }` (one or more hops, single terminal).
- The current ID is retired and the alias entry is a `split`, OR a `merged` entry whose `new_ids` has more than one ID. The chain forks; returns `Aliased { chain, terminal: None }`. The plugin follows individual chain entries' `new_ids` itself.
- The walk hits the framework depth cap of 16 hops without resolving. Returns `Aliased { chain, terminal: None }` with the partial chain. A real registry cannot grow an unbounded merge chain between two queries (each merge takes the alias-index lock and writes a new record), so the cap is purely defence-in-depth against pathological data.
- The current ID is unknown to the registry (no live subject, no alias). Returns `NotFound` if the cap was never visited; otherwise the partial chain is already in `Aliased`.

`terminal` is therefore `None` when the chain forks (a `split`, or a `merged` record with multiple new IDs) or when the chain hits the depth cap. It is `Some(record)` only when the chain resolved to one live subject. Plugins distinguish "fork" from "depth cap hit" by inspecting `chain` length: a chain whose last entry's `new_ids` has length more than 1 forked; a chain of length 16 hit the cap.

**Error semantics.** `ReportError` is the standard SDK error type for steward-rejected operations. The variants a `SubjectQuerier` caller should expect:

- `ReportError::RateLimited` — the steward is rate-limiting this plugin's reports. Back off and retry later.
- `ReportError::ShuttingDown` — the steward is shutting down. Treat as terminal for the current `load` cycle.
- `ReportError::Deregistered` — the plugin is no longer admitted; future calls will continue to fail.
- `ReportError::Invalid(...)` — wire-side adapter rejected the request (malformed `subject_id`, etc.). Plugins typically do not encounter this on the in-process transport.

The `*Self*Target`, `Merge*`, and `Split*` variants on `ReportError` apply only to the admin surface and never surface here. `ReportError` is `#[non_exhaustive]`; plugins MUST tolerate future variants. An empty `subject_id` is silently treated as `NotFound` / `None`; the steward does not surface a dedicated error variant for that input shape.

**In-process vs wire parity.** Both transports return the same `SubjectQueryResult` and `AliasRecord` types and observe the same chain-walk rules and depth cap. The only observable difference is round-trip cost: in-process callers see the registry directly; wire callers send a `describe_alias` or `describe_subject` frame and await the matching `*_response` (or an `error` frame echoing the same cid) on the same connection. Wire frames are documented in `SCHEMAS.md` section 4.2.2; their JSON envelope is identical to other plugin-initiated requests, with `op` values `describe_alias`, `describe_alias_response`, `describe_subject`, and `describe_subject_response`.

**Consumer-facing surface.** The same alias-aware semantics are also reachable from the client socket (consumers, frontends, diagnostic tools) via two new ops: `op = "describe_alias"` (a direct echo of this trait) and `op = "project_subject"` with `follow_aliases: true` (auto-follows the chain to the terminal subject and returns its projection). The plugin-side and consumer-side surfaces share the same JSON shapes for the chain and the terminal subject, so a parser written for one carries to the other. See `CLIENT_API.md` sections 4.2 and 4.3 for the consumer-side reference.

## 5.3 Plugin-initiated user interaction (`UserInteractionRequester`)

Plugins that need to ask the human operator a question at runtime — re-entering credentials after a token expiry, choosing among ambiguous match candidates, confirming a destructive action — call `request_user_interaction(PromptRequest)` via the `LoadContext::user_interaction_requester` callback. The framework parks the request on the prompt ledger, routes it to the consumer connection holding the `user_interaction_responder` capability (single-claimer; first-claimer-wins), and resolves the plugin's awaiting future when the consumer answers via `answer_user_interaction` or `cancel_user_interaction`.

| Callback | Trait | Purpose |
|----------|-------|---------|
| `user_interaction_requester` | `UserInteractionRequester` | Park a typed prompt and await the consumer's response. |

`PromptRequest` carries a stable per-plugin `prompt_id`, an optional `session_id` and `error_context`, an optional `previous_answer`, an optional retention hint, and one of ten `PromptType` variants: `Text`, `Password`, `Select`, `SelectWithOther`, `MultiSelect`, `Confirm`, `MultiField`, `ExternalRedirect`, `DateTime { picker }`, `Freeform`. Per-prompt timeout defaults to 60 seconds (max 24 hours).

The trait is populated unconditionally on every `LoadContext`. The framework refuses the actual round-trip with a structured `responder_not_assigned` error when no consumer holds the responder capability, surfacing the plugin as `ReportError::Invalid` so the plugin can fall back to a non-interactive default. The plugin-side awaiter resolves with `PromptOutcome::Answered { response, retain_for }` on consumer answer or `PromptOutcome::Cancelled { canceller }` on consumer cancel.

The consumer-side wire surface is documented in `CLIENT_API.md` §4.14.

## 5.4 Fast Path dispatch (`FastPathDispatcher`)

Plugins that declare `[capabilities] fast_path = true` get a `LoadContext::fast_path_dispatcher` populated with a router-backed adapter. Calling `fast_path_dispatch(target_shelf, custody_handle, verb, payload, deadline_ms?)` routes the verb against another admitted warden through the latency-bounded Fast Path channel rather than the slow-path frame queue.

Three gates compose:

1. The dispatching plugin's manifest must declare `capabilities.fast_path = true` (this section's gate).
2. The target warden's manifest must declare the verb in `capabilities.warden.fast_path_verbs`.
3. The dispatch frame must arrive on a connection that has negotiated the `fast_path_admin` capability (the consumer-side gate).

Refusals carry stable subclass tokens: `not_fast_path_eligible` (verb not on the warden's list), `fast_path_budget_exceeded` (default 50 ms; manifest-declared up to 200 ms), `shelf_not_admitted`, `shelf_unloaded`, `shelf_not_warden`, `fast_path_admin_not_granted`. See `FAST_PATH.md` for the engineering-layer contract.

## 5.5 Time-driven instructions (`AppointmentScheduler`)

Plugins that declare `[capabilities] appointments = true` get a `LoadContext::appointments` populated with an `AppointmentScheduler` trait object. Two methods:

- `create_appointment(spec, action) -> Result<AppointmentId, ReportError>`
- `cancel_appointment(id) -> Result<(), ReportError>`

`AppointmentSpec` carries `appointment_id`, optional `time` (HH:MM), `zone` (UTC / Local / Anchored), `recurrence` (`OneShot` / `Daily` / `Weekdays` / `Weekends` / `Weekly` / `Monthly` / `Yearly`), and optional `end_time_ms`, `max_fires`, `except`, `miss_policy` (`Drop` / `CatchupWithinGrace { grace_ms }` / `Catchup`), `pre_fire_ms`, `must_wake_device`, `wake_pre_arm_ms`. `AppointmentAction` is `{ target_shelf, request_type, payload }`. Recurrence semantics use DST-aware Local timezone arithmetic; `Untrusted` clock state defers dispatch under the miss policy.

`AppointmentApproaching` / `AppointmentFired` / `AppointmentMissed` / `AppointmentCancelled` happenings ride the durable bus.

## 5.6 Condition-driven instructions (`WatchScheduler`)

Sibling primitive to appointments. Plugins that declare `[capabilities] watches = true` get a `LoadContext::watches` populated with a `WatchScheduler` trait object. Two methods:

- `create_watch(spec, action) -> Result<WatchId, ReportError>`
- `cancel_watch(id) -> Result<(), ReportError>`

`WatchSpec` carries `watch_id`, `condition`, and `trigger`. `WatchCondition` is `HappeningMatch { filter }` / `SubjectState { canonical_id, predicate, minimum_duration_ms? }` / `Composite { op: All|Any|Not, terms }`. `StatePredicate` is `Equals` / `NotEquals` / `GreaterThan` / `LessThan` / `InRange` / `Hysteresis { upper, lower }` / `Regex`. `WatchTrigger` is `Edge` (default) or `Level { cooldown_ms }` (cooldown_ms must be ≥ 1000). `WatchAction` is identical in shape to `AppointmentAction`.

`HappeningMatch` and `Composite`-over-`HappeningMatch` evaluate fully today; `SubjectState` predicates parse and persist but do not yet evaluate (the projection-engine integration is not wired through the watch path in this release). The runtime emits `WatchFired` / `WatchMissed` / `WatchCancelled` / `WatchEvaluationThrottled` happenings; per-watch evaluation throttle (default 1000/s) prevents action storm under runaway sensors.

## 6. Message Framing

Wire framing is identical across transports. Each message is:

```
[4-byte big-endian length] [payload]
```

Payload encoding is selectable per steward deployment:

- Development: UTF-8 JSON. Human-readable, `socat` / `ncat`-debuggable.
- Production: CBOR. Binary, compact, same logical schema.

The steward's configuration declares which encoding it speaks. A single steward instance speaks one encoding at a time. Plugins that want to run against both must support both.

Schema is defined once (see Section 9) and carries to either encoding by standard mapping.

## 7. Transport: In-Process (Rust)

In-process plugins implement a Rust trait provided by `evo-plugin-sdk`:

```rust
// Shape illustrative; canonical definition in the SDK crate.
pub trait Plugin: Send + Sync {
    fn describe(&self) -> PluginDescription;
    fn load(&mut self, ctx: &LoadContext) -> Result<(), PluginError>;
    fn unload(&mut self) -> Result<(), PluginError>;
    fn health_check(&self) -> HealthReport;
}

pub trait Respondent: Plugin {
    fn handle_request(&mut self, req: Request) -> Result<Response, PluginError>;
}

pub trait Warden: Plugin {
    fn take_custody(&mut self, assignment: Assignment) -> Result<CustodyHandle, PluginError>;
    fn course_correct(&mut self, handle: &CustodyHandle, instr: CourseCorrection) -> Result<(), PluginError>;
    fn release_custody(&mut self, handle: CustodyHandle) -> Result<(), PluginError>;
}

pub trait Factory: Plugin {
    // Factories emit instance announcements through a channel supplied in LoadContext.
    // The LoadContext carries an InstanceAnnouncer the plugin calls when the world changes.
}
```

In-process plugins are loaded in one of two ways:

- Compiled into the steward binary. Only first-party, reviewed, Rust plugins. Zero IPC overhead.
- Loaded as a cdylib at startup. Rust plugins shipped as separate artefacts. The steward resolves `evo_plugin_entry` symbol, receives a boxed plugin. Rustc ABI constraint: cdylib plugins must be built with the same toolchain the steward was built with. This limits cdylib to Rust-ecosystem plugins coordinated with the evo release.

State reporting and user-interaction requests from in-process plugins use a callback channel supplied in `LoadContext`, delivered to the steward synchronously or via an mpsc channel depending on volume.

## 8. Transport: Out-of-Process (Unix socket)

Out-of-process plugins run as separate processes, one process per plugin. Each plugin has its own Unix socket at `/var/lib/evo/plugins/<name>/socket`. The steward connects as client; the plugin listens as server. This orientation (steward dials, plugin listens) simplifies plugin crash recovery: the steward reconnects.

Plugins written in any language may implement this protocol. A Rust SDK is provided; bindings in other languages are welcome but not required.

Wire: length-prefixed frames as in Section 6.

The first message from steward to plugin after connection is `describe`. The plugin's `describe` response must match the manifest on disk or the steward refuses further communication.

All verb names in messages match the trait: `describe`, `load`, `unload`, `health_check`, `handle_request`, `take_custody`, `course_correct`, `release_custody`, `announce_instance`, `retract_instance`, `report_state`, `report_custody_state`, `request_user_interaction`.

## 9. Message Schema

Every message is a struct with two fields at the outermost level:

| Field | Type | Purpose |
|-------|------|---------|
| `v` | u16 | Protocol version. Current: 1. |
| `op` | string | Verb name (from Sections 2-5). |

Plus verb-specific fields. Full schema lives in the SDK as Rust types with `serde` derivations, rendered to JSON or CBOR by the codec layer.

Request/response correlation: every steward-to-plugin message includes a `cid` (correlation ID, u64). The plugin's reply echoes the same `cid`. Asynchronous plugin-to-steward messages carry their own `cid` for any follow-up.

Errors are messages with an `error` field at the top level instead of verb-specific fields.

### 9.1 Configuration Value Encoding

The `load` verb carries the plugin's configuration as a JSON object (or CBOR equivalent) in a `config` field. The steward reads the on-disk configuration source (typically TOML) and converts it to the wire encoding at the boundary.

TOML datetime values have no native JSON representation and are rejected at this conversion. A plugin's configuration that must carry a date or time across the wire represents it as an ISO-8601 string; the plugin parses on receipt. The steward emits a clear error naming the offending key if this rule is violated, and the plugin's `load` returns a permanent error in that case.

In-process plugins are not affected: they receive the `toml::Table` through `LoadContext` verbatim and may handle datetimes natively. The constraint applies only to wire-transported configuration. Out-of-process plugin authors should document any datetime-shaped config fields as expecting string encoding so operators populate them correctly.

## 10. Identity on the Wire

Every message exchanged between steward and plugin carries the plugin's canonical name (reverse-DNS, e.g. `org.evo.example.metadata.localtags`). The steward validates this name against the manifest at every message. A mismatch closes the connection.

## 11. Lifecycle as Seen by the Plugin

From the plugin's perspective, its life consists of:

1. Process starts (out-of-process) or constructor runs (in-process).
2. Steward delivers `describe`. Plugin returns identity.
3. Steward delivers `load` with configuration, secrets references, environment. Plugin acquires resources, returns readiness.
4. Steady state: plugin handles incoming verbs, emits outgoing verbs.
5. Steward delivers `unload`. Plugin releases resources, returns confirmation.
6. Process exits (out-of-process) or destructor runs (in-process).

The steward may deliver `health_check` at any point. The steward may deliver `unload` at any point. The steward may deliver `load` again after `unload` (for restart-in-place) without the plugin process exiting.

The plugin may at any time after `load` and before `unload` emit state reports, instance announcements (if factory), custody state updates (if warden with active custody), and user-interaction requests.

## 12. Failure Contract

Plugins fail. The contract distinguishes:

| Failure class | Plugin behaviour | Steward behaviour |
|---------------|------------------|-------------------|
| Recoverable error | Return error from verb handler. | Record, possibly retry, continue admitting. |
| Unrecoverable error | Return error with `fatal: true`. | Unload and de-register. |
| Crash (out-of-process) | Process exits. | Detect, record, de-register, optionally restart per manifest policy. |
| Hang | No response to `health_check` within declared budget. | Force-unload (SIGTERM then SIGKILL for out-of-process). |
| Protocol violation | Malformed frame, mismatched `cid`, unknown `op`. | Close connection, de-register. |

Wardens additionally declare their custody-failure semantics (what state the thing under custody is in when they fail) in the manifest.

## 13. Reload

A plugin declares in its manifest, with `lifecycle.mode`, what a reload does to it:

| Declared | Steward behaviour on reload |
|----------|------------------------------|
| `frozen` (default) | The reload is refused. A change takes effect when the steward restarts. |
| `reactive-only` | The reload is acknowledged and nothing is torn down; the plugin reconfigures itself from framework substrates. |
| `reload-cleanable` | The plugin is taken out of routing, unloaded, and admitted again from the bundle directory it was admitted from. A plugin admitted without one is refused. |

No reload carries state from one instance to the next: the steward does not call `prepare_for_live_reload`, and `load_with_state` receives no state blob. State a plugin needs across a reload belongs in its durable persistence. The legacy `lifecycle.hot_reload` (`none` / `restart` / `live`) is parsed and not read.

## 14. What This Contract Does Not Promise Plugin Authors

- Access to steward internals. The steward's subject registry, relation graph, custody ledger, catalogue structure are not exposed.
- Ability to communicate with other plugins. All composition is steward-mediated on subject keys. No plugin-to-plugin channel exists.
- Specific scheduling latency. The steward adjudicates; the contract guarantees correctness, not real-time performance. Real-time-sensitive plugins declare their needs in the manifest; the steward either accepts or refuses admission.
- Guaranteed privilege. Trust class governs. An unsigned plugin runs at the lowest trust class regardless of what it claims.
- Stability of non-contract surfaces. The catalogue's shelf shapes are versioned; the steward's internals are not a public contract.

## 15. What the Plugin Must Honour

- The steward is the sole authority. Plugins do not argue with admission decisions.
- Verbs are answered promptly or not at all. A plugin that accepts a verb it cannot handle in the declared budget has violated the contract.
- Resources acquired at `load` are released at `unload`. The steward relies on this for clean shutdown.
- Identity claims in messages match the manifest. Forgery closes the connection.
- Instance announcements from factories are reversible by retractions with the same instance identity.
- Custody state reports from wardens are truthful. A warden that reports "playing" when silent has violated the contract.
- **Wire-shape defaults must be truth-derived or `null`.** Every field a plugin emits on a subject's state envelope (or any operator-visible payload) MUST either reflect upstream truth or serialise as JSON `null` (mapped from `Option::None` in the implementation). The pattern "set the field to `0` / empty-string / empty-array so the consumer sees a well-formed payload" is forbidden: it makes the consumer unable to distinguish *known to be zero* from *not known yet*. A subject envelope that hardcodes a placeholder zero on unknown values has violated the operator-truth contract — and is the same class of failure as a warden that reports "playing" when silent. Catalogue acceptance rows ({shelf}.v{N}.toml) MAY pin per-field instances of this invariant for shelves where the pattern has been a recurring failure mode.

## 16. Versioning

The plugin contract itself is versioned. Current version: 1. Breaking changes increment the major version; additive changes are reflected in shelf-shape versions and plugin manifest capability flags, not contract version bumps.

A plugin declares which contract version it targets. The steward refuses plugins targeting a version it does not speak.
