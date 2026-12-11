# Changelog

All notable changes to evo-core are recorded here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
This project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html),
with the pre-1.0 conventions described in `docs/engineering/BOUNDARY.md` section 8:
patch bumps for incremental work (including internal breaking changes), minor bumps
for public-surface breaking changes, major bumps for milestones. Docs-only changes
do not bump.

v0.1.8 is the first tagged release. Versions prior to 0.1.8 existed only as
workspace-version values in source; they were not tagged and have no release
artefacts. Consult the git log for pre-0.1.8 history.

## [Unreleased]

### Security

- **A staged bundle may extract to at most 256 MiB.** The stage watcher wrote whatever a bundle expanded to, so a small archive could fill the disk: a 300 KB zip of zeros extracted to 300 MiB. A bundle that would extract to more than 256 MiB, all its files together, is now rejected under `extract-failed`. A zip is stopped once its written bytes pass the limit, at most one byte past it. A tar entry that would pass the limit is refused from its header, before it is written. The largest bundle shipped today extracts to about 22 MiB.
- **`install_plugin_from_url` no longer writes a staged bundle through a symlink.** It wrote the fetched bundle into the stage directory by path, following a symlink at that name. Whoever could write the stage directory could plant one and have the steward write the bundle, as its own user, wherever the symlink pointed. The bundle is now created afresh in the stage directory; a symlink at its name is removed, not followed.
- **The plugin-registry update source no longer writes a staged bundle through a symlink.** It wrote each fetched bundle, and its signature sidecar, into the stage directory by path, following a symlink at that name. Whoever could write the stage directory could plant one and have the steward write the bundle, as its own user, wherever the symlink pointed. Both files are now created afresh in the stage directory; a symlink at their name is removed, not followed.
- **A symlink planted in the plugin stage directory no longer steers the steward's writes.** The stage watcher extracted each bundle in a directory inside the stage directory, and filed a rejected bundle and its reason file under `rejected/<reason-slug>/` by path, following any symlink on the way. Whoever could write the stage directory could plant a symlink there and have the steward write, as its own user, wherever the symlink pointed. Extraction now works under `<plugin_data_root>/.stage-work`, which only the steward's user can enter, and a bundle is refused (`internal-error`) when the stage directory contains the plugin data root. The staged archive, `rejected/`, each reason directory and each reason file are opened without following a symlink. A symlink at `rejected/` or at a reason directory is refused and the archive stays staged; a symlink at a reason file is replaced by the file. A zip entry is written only to a new file, so a zip that names one path twice is refused (`extract-failed`), where the last copy used to win.
- **A zip bundle in the plugin stage can no longer abort the steward or carry setuid bits into the plugin data root.** The stage sized a buffer for each zip entry from the size the archive declares, so an entry declaring an impossible size made the allocation fail, and a failed allocation aborts the steward's process. It also applied each entry's Unix mode whole, so setuid, setgid and sticky bits reached the extracted files and, through the install copy, the plugin's directory under the plugin data root, before admission checked the bundle's signature. Zip entries are now streamed to disk, and only their permission bits (`0o777`) are applied, as the stage's tar extraction and `evo-plugin-tool` already did. Bundles packed by `evo-plugin-tool` carry no other bits and are unaffected.
- **The lock moves past 17 published advisories, with no manifest change.** h2 0.4.21 (RUSTSEC-2026-0258); quinn-proto 0.11.19 and quinn 0.11.12 (RUSTSEC-2026-0185, -0338, -0339, -0340, -0342, -0523, -0524); quinn-udp 0.5.16 (RUSTSEC-2026-0538); rustls 0.23.46 (RUSTSEC-2026-0285, -0346, -0348, -0349), which takes aws-lc-rs 1.19.0 and aws-lc-sys 0.47.0 with it; rustls-webpki 0.103.17 (RUSTSEC-2026-0382); webpki-roots and webpki-root-certs 1.0.12 (RUSTSEC-2026-0381, -0383); url 2.5.9 with form_urlencoded 1.2.3 (RUSTSEC-2026-0592). The same update takes tokio 1.54.1, anyhow 1.0.105 and rustix 1.1.6 past their unsoundness notices (RUSTSEC-2026-0386, -0190, -0486), and spin 0.9.9 in place of the yanked 0.9.8. The minimum supported Rust stays 1.85.
- **The Ed25519 stack is on `curve25519-dalek` 5.1.0.** `evo`, `evo-auth-bearer`, `evo-trust`, `evo-witness` and `evo-plugin-tool` sign and verify with `ed25519-dalek` 3.0, and the lock resolves `curve25519-dalek` 5.1.0, where it resolved 4.1.3. RUSTSEC-2026-0620: on the AVX-512 backend of 4.x, which builds only on a nightly compiler, scalar multiplication with an attacker-chosen point could return a wrong result, so a valid signature under an attacker-chosen key could read as invalid. Keys and signatures are unchanged: a key written before this release, whether the raw 32-byte bearer-token or domain key or a PKCS#8 or SPKI PEM, loads to the same key and signs the same bytes. The minimum supported Rust stays 1.85.
- **A caller without a bearer cannot obtain one, except by pairing.** Over HTTPS (REST and the operator WebSocket), `create_bearer_token`, `list_bearer_tokens`, `revoke_bearer_token` and `set_kiosk_password` now refuse a caller admitted without a bearer with `bearer_required`, in every tier and from every origin. They used to admit any caller holding a capability name that the no-bearer sets carry. So a browser on LAN-trust, or any caller under `Open`, could mint an operator bearer that never expires, list and revoke the operator's credentials, and reach the OS-password set.
- **A bearer mints only what it holds.** Every scope requested of `create_bearer_token` must be carried by the caller's own bearer, at the same kind or a higher one (`step_up` > `write` > `read`). Otherwise the request is refused with `scope_not_held`. Empty scopes mint the caller's own set, where they used to mint every operator scope. The local-socket operator path is unchanged.
- **The kiosk mint is served on the local socket only.** `mint_local_kiosk_session` is refused with `local_socket_only` on every network dispatch: REST, the WebSocket, and the other projections. The kiosk mints on its own socket.
- **A network caller passes no admission by peer credentials.** A network dispatch carries a synthetic peer uid, used only to bind step-up sittings and their rate-limit buckets. The `negotiate` grants and the kiosk-allowlist admissions no longer read it. They used to read it, so on a steward running as root a network caller could negotiate the admin names, and an allowlist that listed uid 0 admitted every network caller.
- **Pairing is served to LAN addresses only.** `pair_begin`, `pair_complete` and `pair_authenticate` are refused with `pairing_lan_only` unless the caller's effective origin is on the LAN. This holds in every tier and with or without a bearer. A projection that does not classify the caller's origin (gRPC, GraphQL, HTTP/3) serves no pairing.
- **A plugin verb declared `step_up` needs a step-up session on every call.** The steward admits it on a `step_up_token` validated on the call or, for a dispatch one plugin makes while answering a consumer, on that consumer's session. Holding the verb's scope at `step_up` rank no longer counts as a session. A pair or kiosk bearer, the set stamped on a LAN caller without a bearer, and the principal a nested dispatch runs as all used to pass a `step_up` verb with no session. Otherwise the call is refused with `step_up_required`, `step_up_invalid` or `step_up_expired`, and the plugin is not reached. Verbs declared `read` or `write` are unchanged. A distribution whose operator surface calls a `step_up` verb without a step-up ceremony declares that verb `write`, or raises the ceremony.
- **The floor holds no `audio_admin`.** The floor is the set stamped on a caller without a bearer from outside the LAN under `Open`, and on a LAN caller when the distribution withholds LAN privilege. It no longer carries `audio_admin`, so from there a caller without a bearer reaches neither the `write:audio_admin` plugin verbs (selecting a DAC, setting DSP controls, registering and removing overlays), which refuse it with `verb_capability_scope_not_granted`, nor the framework's audio writes: `put_audio_operator_policy`, `put_audio_volume_mode`, `put_hardware_profile_override`, their deletes, `reconcile_pair_now`, and `publish_active_audio_topology` / `clear_active_audio_topology`. The floor used to carry the scope at `step_up` rank, which satisfies a `write` requirement. A LAN caller without a bearer on a steward with a household-protection runtime is stamped with `lan_privileged_capability_set()`, which still carries it, and so does every pair or kiosk bearer.
- **A plugin verb declared `write` needs its scope at `write` rank.** The steward checks a verb's declared capability against a network caller's capability set by rank (`read` < `write` < `step_up`). A caller that holds the scope at `read` only, whether on a bearer or through a distribution's bound on callers without a bearer, is refused a verb declared `write` with `verb_capability_scope_not_granted`. It used to pass on the scope's name alone. A verb declared `read` admits every rank. On the local socket, `negotiate` grants names, and the name still admits.
- **A network subscriber to the happenings hears only what its session may read.** Over HTTPS, `subscribe_happenings` delivers each happening only to a session holding, at `read` rank or above, the scope of the read ops that report the same state (`subjects`, `plugins`, `plugins_admin`, `multiroom`, `audio`, `plans`, `updates`, `system` or `auth`, by family). A plugin's own event reaches a session holding a scope that plugin declares on its verbs, or `read:plugins` when it declares none. Any admitted caller may now subscribe; the op no longer requires `read:subjects`, and a caller holding no read hears nothing. A pair or kiosk bearer hears what it heard before. A caller without a bearer holds the framework's reads and hears what it heard before, except the events of a plugin whose declared scopes its set does not hold. The local socket's stream is unchanged.
- **`request` is the dispatch key; an undeclared plugin verb needs `write:plugins`.** Over HTTPS the `request` op requires `write:request`, where it required `write:plugins`. A verb that declares a capability needs that capability as well, as before; a verb that declares none now needs `write:plugins` at the plugin gate. A bearer narrowed to `request` and a plugin's scopes therefore reaches the verbs that declare those scopes and nothing else: not `list_plugins` or `describe_ui_stockings` (which need `read:plugins`), and no undeclared verb. Every caller without a bearer (unless a distribution's bound removes a scope) and every pair, kiosk and first-boot bearer holds both scopes and is unchanged, and a nested dispatch holds `write:plugins`. A bearer minted with `plugins` but not `request` no longer dispatches plugin verbs; mint it with `request`. The local socket is unchanged. `describe_capabilities` stays open to every caller. The credentials guide describes how a distribution gives a screen other than the unit's its own narrow bearer.

### Added

- **`Server::with_plugin_stage_dir` and `SubstrateHandles::plugin_stage_dir`.** They carry the directory `install_plugin_from_url` stages bundles to. `evo::run` sets it to `[plugins.stage] dir`. A server built without it stages to `<plugin_data_root>/stage`, as before.
- **`evo_runtime_http::DispatchError::refusal_message()`.** It returns the `error.message` of a `DispatchError::Refused` body, or `None` when the body carries none or the error is another variant.
- **`PluginRouter::remove_by_name`.** It removes the named plugin from every shelf it occupies and leaves the plugins it shares them with. `PluginRouter::remove(shelf)` still removes a shelf's first occupant, and now says so.
- **`evo::plugin_supervisor`.** `PluginSupervisor::new(engine, PluginSupervisorConfig::default()).start()` supervises the out-of-process plugins of an `Arc<tokio::sync::Mutex<AdmissionEngine>>` and returns a `PluginSupervisorHandle`, whose `stop()` ends it and drops any restart not yet admitting. `evo::run` starts one and stops it as shutdown begins; an embedder that drives an `AdmissionEngine` itself starts its own. It is built on `AdmissionEngine::retire_exited_plugin` (answering a `RetiredPlugin`), `AdmissionEngine::restart_exited_plugin` (answering a `RestartOutcome`) and `PluginRouter::remove_entry`, which removes one entry by identity.
- **`UpdateError::UpgradeNotSupported`.** An update source answers it for an update it does not apply in place. Nothing was fetched or changed, and retrying the same update is refused the same way. `UpdateError` is not `#[non_exhaustive]`, so a `match` on it that names every variant needs an arm for this one.
- **`RunOptions::with_no_bearer_capabilities(CapabilitySet)`.** It bounds what a caller admitted without a bearer may hold. Every no-bearer set (the floor, and the LAN privileged set) keeps only the scopes the bound names, at the lower of the two ranks. The bound never widens a set, and `write:pair` survives any bound. An empty bound leaves a caller without a bearer able to pair and to reach the capability-none ops, and nothing else. `LanPrivilege` still chooses which set the LAN starts from. Without a bound nothing changes.
- **`RunOptions::with_https_requirement(HttpsRequirement)`.** A distribution whose steward is of no use without its HTTPS listener sets `HttpsRequirement::Required`. Then `evo::run` returns an error, before it binds the local socket, when `EVO_HTTPS_LISTEN_ADDR` is unset or the listener does not start: the address does not parse or bind, its state cannot be read or written, or the distribution's `HttpsSetup` fails. The process exits non-zero and its unit is marked failed. The default, `HttpsRequirement::Optional`, keeps the shape every steward has had: the failure is logged at `error` and the steward runs on its local socket alone. The shipped `evo` binary keeps the default.
- **`PluginError::WithValues` and `CodedDispatchError`.** `PluginError::WithValues { class, subclass, message, values }` is `WithSubclass` with the values the error names, each under its name. It reaches the operator wire as the class, the bare message, `details.subclass` and `details.values`, and crosses the plugin wire both ways; `values` is left out when empty. `ShelfRequestDispatcher::dispatch_coded` and `dispatch_coded_as_caller` answer a nested dispatch's failure as a `CodedDispatchError`: the same `ShelfDispatchError` that `dispatch` answers, as `kind`, and beside it the class, subclass and values of the error the destination or the steward gave, whatever its class. The steward's dispatchers, in process and over the wire, carry them; the trait's defaults forward to `dispatch` and carry none. `WithSubclass`, `dispatch` and `ShelfDispatchError` are unchanged.
- **The `pair` scope.** The three pairing ops declare `write:pair`. Every no-bearer set and the operator bootstrap set carry it.
- **`auth rotate-token-key [--state-dir PATH]`.** The steward binary, and every distribution binary that hands its arguments to `evo::run`, can replace the bearer-token signing key with the steward stopped. It refuses while the steward socket answers, and refuses a state directory that holds no key. It writes the new key atomically at mode `0600`, owned as the old one was. It clears the credential records, the revocation list and `bootstrap.token`. After the next start every bearer issued before the rotation is refused. The rotation itself is `https_boot::rotate_token_signing_key()`; `https_boot::https_state_root()` resolves the state directory the same way the boot does.
- **`household_require` and the household door for plugins.** `household_require { scope }` answers `{"household_door": "open"}` when the caller may change what `scope` protects now, and otherwise refuses with `household_policy_locked`, as the dispatch gate refuses a verb that declares `scope`. It changes nothing. A plugin whose verb is protected only for some payloads asks it before the change: it dispatches `evo_plugin_sdk::contract::HOUSEHOLD_REQUIRE` on `HOUSEHOLD_SHELF` (`evo.household`) through its shelf request dispatcher, and the steward answers that shelf itself, for the consumer the plugin is answering, with that consumer's sitting. Over REST the op is a `GET` whose JSON body carries `scope`.
- **`auth restore-tier [--state-dir PATH]`.** With the steward stopped, it returns the device to the auth tier its configuration names after a credentials reset left it in `Open`. It refuses while the steward socket answers. The steward binary and every distribution binary that hands its arguments to `evo::run` carry it.
- **`evo_runtime_http::CallerOrigin` and `Principal::origin`.** The route gate and the WebSocket upgrade record whether the caller came from the LAN or a public address. They are joined by `Principal::with_origin()`, `Principal::is_lan_origin()`, `Principal::presented_bearer()` and `ANONYMOUS_TOKEN_ID`.
- **`https_boot::narrow_capability_set()` and `https_boot::PAIRING_SCOPE`.**
- **`HttpsBootHandles::https_dir` and `StewardState::https_dir`.** They hold the directory the HTTPS boot loaded its material from. `evo::run` hands it to the steward state together with the credential store and the revocation list.
- **Bounds on HTTPS connections that have yet to send a request.** `HttpsListenerConfig` carries `handshake_timeout` (default `config::DEFAULT_HANDSHAKE_TIMEOUT`, 10 s) and `max_incomplete_connections` (default `config::DEFAULT_MAX_INCOMPLETE_CONNECTIONS`, 64), set with `with_handshake_timeout()` and `with_max_incomplete_connections()`. `HttpsBootConfig` carries the same two fields. `HttpsBootConfig::with_listener_bounds_from_env()` reads them from `EVO_HTTPS_HANDSHAKE_TIMEOUT_SECS` and `EVO_HTTPS_MAX_INCOMPLETE_CONNECTIONS`, and `maybe_boot_https` calls it.
- **`evo_auth_bearer::CredentialSource`, `CredentialStore::prune_expired()` and `CredentialStore::prune_expired_at_most_every()`.** `CredentialSource` names what issued a credential (`created`, `bootstrap`, `paired`, `kiosk`, `minted`). `prune_expired(now_ms)` deletes the records whose expiry has passed, revoked or not. `prune_expired_at_most_every(now_ms, at, every)` does the same unless the store, or a clone of it, already started one less than `every` before `at`, and returns `None` when it skips.

### Changed

- **The Ed25519 types in evo-core's public APIs are `ed25519-dalek` 3 types.** They are taken or returned by `BearerTokenIssuer::new`, `BearerTokenIssuer::generate_signing_key`, `BearerTokenValidator::new`, `WitnessChain::new`, `WitnessChain::with_capacity`, `WitnessChain::generate_signing_key`, `WitnessChain::verifying_key`, `DomainChain::public_key_of`, `TrustKey::verifying`, `ReleaseTrustKey::verifying_key` and `read_signature_file`. A crate that hands evo-core a key made with `ed25519-dalek` 2 moves to 3. Version 3 has no `std` feature, and its `SigningKey::generate` needs the `rand_core` feature with `rand_core` 0.10. `SigningKey::from_bytes` over 32 bytes from the OS RNG makes the same key, and evo-core's own key generation now does that.
- **Bearers carry every scope a plugin declares, at the rank its verbs declare.** The set that pair, kiosk and local-socket mints are made from (the operator bootstrap set merged with the scopes admitted plugins declare on their verbs) took a plugin's `step_up` scopes only. It now takes its `read` and `write` scopes too, each at the highest rank any verb declares for it, so a bearer minted with a plugin's own scope passes the verbs that declare it at `read` and at `write`. A scope the framework's set already holds keeps the framework's rank. The first-boot bearer (`bootstrap.token`) is minted from the same set; it used to carry the framework's set alone.
- **The three pairing ops declare `write:pair` instead of `write:auth`.** Over REST they are still POSTed. A bearer minted before this release does not carry `write:pair`, so a request that presents such a bearer to a pairing op is refused (403, or `permission_denied` on the WebSocket). The same client pairs on a request or connection that presents no bearer.
- **`HttpsBootConfig::lan_trust_capabilities` is a bound.** It narrows both no-bearer sets, where it used to replace the floor.
- **`maybe_boot_https` takes a new last parameter.** The parameter is `no_bearer_capabilities: Option<CapabilitySet>`, and `RunOptions` has a matching public field. Code that builds `RunOptions` through `new()` or `from_args()` needs no change; `None` keeps the current behaviour.
- **`evo::run` answers a subcommand (`audit`, `auth`) before anything a steward starts.** A distribution binary given `audit` used to boot a steward instead. The `evo` binary no longer routes `audit` itself.
- **An anonymous REST route dispatches under an `anonymous` principal that carries the caller's origin.**
- **`revoke_bearer_token` and `reset_credentials_to_open` refuse with `revocation_unavailable` while `StewardState::https_dir` is unset.** An embedder that wires the credential store and the revocation list onto the steward state itself must also set it, from `HttpsBootHandles::https_dir`. `evo::run` does this.
- **The HTTPS listener closes a connection that has sent no request within 10 s of being accepted, and holds at most 64 such connections at once.** The deadline covers the TLS handshake and the wait for the first request bytes together, so a client that completes TLS and then says nothing is closed too. While 64 are open the listener accepts nothing more, and new connections wait in the listen queue. A browser that opens a connection ahead of need and leaves it idle past the deadline sees it closed and opens another. A connection that has sent a request is not affected. `EVO_HTTPS_HANDSHAKE_TIMEOUT_SECS` and `EVO_HTTPS_MAX_INCOMPLETE_CONNECTIONS` set the two bounds; a value that is not a whole number greater than zero stops the boot with an error naming the variable.
- **`HttpsListenerConfig` and `HttpsBootConfig` each have two new public fields.** Code that builds them with `new()` needs no change; a struct literal must supply the new fields.
- **`evo-runtime-http` and `evo-tls-certs` require tokio 1.47 or later.**
- **The ACME issuer, the OTLP exporter, the happenings janitor and the wall-clock trust tracker are started with `spawn`.** `AcmeIssuer::spawn(self: Arc<Self>, shutdown: Arc<Notify>)` and `OtelExporter::spawn` (the feature-off stub too) start the task and return its `JoinHandle`. `happenings::spawn_happenings_janitor` and `time_trust::spawn_tracker` take the arguments `run_happenings_janitor` and `run_tracker` took and return the handle. `AcmeIssuer::run`, `OtelExporter::run`, `run_happenings_janitor` and `run_tracker` are no longer public: code that spawned `run` itself calls `spawn` instead.
- **`evo`, `evo-http3`, `evo-grpc`, `evo-graphql` and `evo-otel-export` require tokio 1.47 or later.**
- **`reset_credentials_to_open` puts the device in the `Open` auth tier.** The running steward admits by `Open` from the reset on, and so does every later start, whatever `EVO_AUTH_TIER` names, until `evo auth restore-tier` runs with the steward stopped. The reset leaves `tier.open` in the HTTPS state directory beside `tokens.key.retire`; if either cannot be written, the reset is refused with `store_io` and clears nothing. The boot's `auth tier initialised` line carries the configured tier and whether a reset holds it at `Open`. The reset's descriptions (`describe_capabilities`, `evo-plugin-tool` help and output) say so.
- **Pairing, the kiosk mint and `mint_bearer_token` refuse when the bearer's credential record cannot be written.** The refusal is `persistence_failed`, or `store_unavailable` when the inventory is not wired, and no bearer is handed out. `create_bearer_token` already refused this way.
- **Records whose bearers have expired are dropped** at every boot, and when a record is added by any issuing path, including `create_bearer_token`, at most once a minute. Between those scans a record is added without reading the inventory, so issuing a bearer costs the same however many records it holds. A record that never expires is kept.
- **`CredentialRecord` has two new public fields, `source` and `paired_device_id`.** Both are optional and omitted from JSON when unset, so `list_bearer_tokens` answers and record files written before this release still load, with neither set. A struct literal must supply them.

### Fixed

- **An out-of-process plugin's `Transient` and `Unauthorized` errors keep their class.** The steward rebuilt every uncoded error from a plugin process as `Permanent`, so a client saw class `contract_violation` (HTTP 400) and text such as `permanent error: transient error: the share is busy`. It now rebuilds the variant the frame's class names: `Transient` reaches a client as `transient` (HTTP 503, retryable) reading `transient error: …`, and `Unauthorized` as `permission_denied` (HTTP 403) reading `unauthorized: …`, as they do from an in-process plugin. The plugin host sends both with their bare message, as it does `Permanent`. A plugin binary takes this when it is rebuilt against this SDK; one built before keeps the class but reads `transient error: transient error: …` until then.
- **`install_plugin_from_url` stages bundles where the stage watcher polls.** It staged to `<plugin_data_root>/stage` whatever `[plugins.stage] dir` said, so with that set elsewhere the bundles it fetched were never admitted. Under `evo::run` it now stages to `[plugins.stage] dir`.
- **The plugin-registry update source stages bundles where the stage watcher polls.** It staged to `<plugin_data_root>/stage` whatever `[plugins.stage] dir` said, so with that set elsewhere its bundles were never admitted. It now stages to `[plugins.stage] dir`.
- **An out-of-process plugin's `Permanent` error reads with one `permanent error:`.** The SDK's plugin host sent a plain `PluginError::Permanent` across the wire as its `Display`, already `permanent error: …`, and the steward rebuilt it as a `Permanent`, whose `Display` added the prefix again. A refusal reached a client as `plugin error: permanent error: permanent error: <reason>`. The host now sends the bare message, as it already did for `WithSubclass` and `WithValues`; the frame's class carries the rest. The refusal reads as an in-process plugin's does, `plugin error: permanent error: <reason>`. A plugin binary takes this when it is rebuilt against this SDK.
- **A refused WebSocket subscription ends with one `refused:` and its reason.** When a subscription dispatcher refused a subscription, the `SubscriptionEnded` frame's `reason` read `refused: refused: 403 Forbidden`: the prefix twice, and no reason. It now reads as a refused request's frame message does, `refused: {status}`, followed by the framework's message when the refusal carries one. The other `SubscriptionEnded` reasons are unchanged.
- **A refusal on the operator WebSocket says why.** A request the framework refused, whether by its own gates or because a plugin answered with an error, reached a WebSocket client as `refused: {status}` and nothing more; the framework's error envelope, and with it the plugin's message, was dropped at the endpoint. The response frame's `message` now carries the status and then the envelope's message, for example `refused: 400 Bad Request: plugin error: permanent error: backup schema 9 is newer than this device reads`. A refusal whose envelope has no message reads as before. The `code` and `subclass` fields are unchanged, and REST, which already returned the whole envelope, is unchanged.
- **The contract no longer promises a live reload.** The steward has carried no state across a reload since reloads began to dispatch on `lifecycle.mode`, but the plugin contract, the SDK and the steward's documentation still described one. They said `Plugin::prepare_for_live_reload` and `load_with_state` hand a state blob to a successor when `lifecycle.hot_reload = "live"`, that `lifecycle.live_blob_max` caps that blob, and that a reload emits `PluginLiveReloadStarted`, `PluginLiveReloadCompleted` or `PluginLiveReloadFailed`. They now say what happens. A reload dispatches on `lifecycle.mode`, and no reload calls `prepare_for_live_reload` or hands `load_with_state` a blob. `live_blob_max` and `hot_reload` are parsed and not read. The three live-reload happenings are not emitted, and stay in the vocabulary. `PLUGIN_CONTRACT.md` §13 describes reloads by mode, and `SCHEMAS.md` lists `mode` and marks `hot_reload` optional and legacy. The `evo-plugin-tool reload-plugin` and `plugin-reload` help texts describe the same dispatch.
- **`PLUGIN_PACKAGING.md` files `lifecycle.hot_reload` as legacy and `lifecycle.mode` as the field reloads dispatch on.** It listed `hot_reload` among the enforced fields, with a Live path, said `reload_plugin` honours it, and declared it in the example manifest. The steward does not read `hot_reload`; a reload dispatches on `lifecycle.mode`, which the SDK has documented as enforced, and a manifest that declares only `hot_reload` gets the default mode, `frozen`. The example manifest now declares `mode`.
- **Disabling, uninstalling or reloading a plugin removes that plugin, not the first on its shelf.** On a shelf several plugins share (such as `artwork.providers`), `disable_plugin`, `uninstall_plugin` and the reload-cleanable path of `reload_plugin` took the shelf's first-admitted plugin out of routing, whichever plugin was named. Disabling the second left it admitted and unloaded the first; reloading the second unloaded the first and was then refused, because the second was still admitted. They now remove the named plugin, and the plugins it shares the shelf with stay.
- **A plugin whose process dies is reaped, and restarted as its manifest says.** When the process of a plugin the steward spawned from its bundle directory exited without the steward stopping it (a crash, a `kill -9`), the steward left it as a defunct child, kept the plugin in routing over a closed wire, and never restarted it: `lifecycle.restart_on_crash` and `lifecycle.restart_budget` were parsed and ignored. The steward now notices the exit (on `SIGCHLD`, and at least every 5 s), reaps the process, takes the plugin out of routing, and retracts the subject addressings it claimed. When `restart_on_crash` is `true` (the default) it admits the plugin again from the same directory one second later, at most `restart_budget` (default 5) times in any rolling hour; a restart whose admission fails counts and is tried again. With `restart_on_crash = false`, or with the budget spent, the plugin stays out until it is installed again or the steward restarts. A plugin the operator has disabled is not restarted, and an exit the steward caused itself (disable, uninstall, reload, shutdown) is not a crash.
- **The privileges contract says what the parity gate does with `required_binaries`.** The schema and the `RequiredBinary` docs said the gate compares `min_version` against the binary's version, and described `failure_mode` as what happens when the binary is missing. The gate checks presence only, and refuses the surface while any declared binary is absent, whatever its `failure_mode` says. The schema descriptions and the docs now say so: `min_version` is recorded and not compared, and `failure_mode` describes what the surface does when the binary fails or goes missing after admission. Validation and the gate are unchanged.
- **The privileges contract no longer claims checks that install and admission do not make.** The schema and the SDK docs said admission refuses a surface whose contract diverges from the host's provisioning in either direction, over-provisioning included. They also said a failing verification command refuses admission, and that the framework runs those commands as the surface's service identity. Install and admission parse and validate the record and run the parity gate on its declared binaries and system services. They do not compare `host_provisioning` with the host and do not run the verification commands. `evo-plugin-tool privileges check` runs those commands, as the user running it. The texts now say so. Validation, the gate and the check are unchanged.
- **Missing-binary remedies on Debian name the package for 26 more binaries.** `DistroFamily::binary_to_package` maps, on Debian, `timedatectl`, `hostnamectl`, `journalctl`, `systemd-run`, `systemd-mount` and `systemd-umount` to `systemd`; `iw`, `rfkill`, `eject` and `sudo` to the packages of the same name; `visudo` to `sudo`; `showmount` to `nfs-common`; `fuser` to `psmisc`; `bluetoothctl` to `bluez`; `avahi-daemon` to `avahi-daemon`; `nmbd` to `samba`; `tee` and `cat` to `coreutils`; `lsblk`, `findmnt` and `blockdev` to `util-linux`; `fsck.vfat` to `dosfstools`; `fsck.exfat` to `exfatprogs`; `ntfs-3g` and `ntfsfix` to `ntfs-3g`; and `e2fsck` to `e2fsprogs`. A refusal for one of these used to suggest installing a package named after the binary, which for most of them does not exist. Other distribution families are unchanged.
- **An update or a staged bundle no longer replaces an admitted plugin.** The plugin stage deleted the plugin's install under the plugin data root, its `state/` and `credentials/` included, copied the new bundle in, and handed it to admission, which refused it because the plugin was already admitted, and the stage then deleted the new copy too. The plugin kept running with no install, state or credentials on disk. The registry update source took the same path for every update it applied, because the updates it lists are all of admitted plugins. Now a bundle for a plugin that is admitted, and whose directory under the plugin data root exists, is rejected to `rejected/upgrade_not_supported/` in the stage directory, and that directory is left as it was. `apply_update` on the `plugins` source refuses an admitted plugin, dry run included, with class `contract_violation` and subclass `upgrade_not_supported`. It refuses before it fetches anything or writes to the stage. A plugin that is not admitted installs from the stage, or through `apply_update`, as before. The `plugins` source still reports newer versions of admitted plugins, and its capabilities no longer declare `atomic_apply`.
- **An open HTTPS connection no longer holds a route table of its own.** The listener laid the peer's address on the router for each connection it served, and a layer on a router is laid on every route, so each connection built a copy of the whole route table and kept it while it stayed open. The listener now wraps the one router every connection shares with a service that adds the peer's address to each request. The address still reaches every request's extensions as a `SocketAddr`, where the auth-tier middleware and the WebSocket upgrade read it.
- **A revocation survives a restart on a steward started without `EVO_HTTPS_STATE_DIR`.** Without the variable, the boot reads the revocation list from `https/` beside the persistence file. `revoke_bearer_token` wrote the list to `/var/lib/evo/https/https` instead, and `reset_credentials_to_open` cleared it there. So a revoked bearer was taken again after the next restart, and a reset left the list the boot reads in place. Both ops now use the directory the boot loaded the list from. A steward started with the variable set behaved correctly before and is unchanged.
- **A reset retires every bearer issued before it.** `reset_credentials_to_open` cleared the credential records and the revocation list but kept the bearer-token signing key. So after the restart every bearer the key had signed was taken again, the revoked ones included. The reset now also leaves `tokens.key.retire` in the HTTPS state directory, and the next start replaces the key before it loads one, as `evo auth rotate-token-key` does: it clears the credential records, the revocation list and `bootstrap.token`, and issues a new bootstrap token. Paired browsers pair again and external consumers need fresh credentials. A kiosk panel mints a new session within about 15 seconds of that start; `evo-kiosk` need not be restarted. If the key cannot be replaced, that start runs without its HTTPS listener and logs an error, rather than load the retired key. If the file cannot be written, the reset is refused with `store_io` and clears nothing. Until the restart the old key and its revocations stand.
- **A stop always ends the HTTPS listener and the leaf-certificate rotator.** Each made its stop waiter afresh on every turn of its loop, and `notify_waiters` reaches only the waiters that exist when it is called. A stop that landed between two turns was lost, and `run` waited on the task forever. The commonest case was a listener out of file descriptors, whose every turn was a failed accept: the steward could then ignore SIGTERM. A stop signalled at any time after `serve_https` or `AutoRotator::spawn` returns, even before the task first runs, now ends it.
- **A stop always ends the HTTP/3, HTTP redirect, gRPC and GraphQL listeners, the ACME issuer, the OTLP exporter, the happenings janitor and the wall-clock trust tracker.** Each made its stop waiter inside its own task, and those with a loop made a new one on every turn. A stop signalled before the task first ran, or while a loop was busy between two waits, found no waiter and was lost, and the steward then waited on that task at shutdown until the service manager killed it. The busy cases were the ACME issuer during a renewal tick, the OTLP exporter during an export, and the HTTP/3 listener while connections kept arriving. Each now makes its waiter before its task is spawned and keeps it, so a stop signalled at any time after `serve_http3`, `serve_http_redirect`, `serve_grpc`, `serve_graphql` or one of the `spawn` calls above returns ends the task. A tick, export or trim in flight completes first.
- **A failing accept no longer spins the HTTPS listener.** An accept that failed was retried at once and logged at `warn` every time. Out of file descriptors, that was over a million lines a second and a busy core. Now an accept that fails because the client left first is retried at once and logged at `debug`. Any other failure pauses the next attempt 5 ms, doubling to at most 1 s, with no pause after a success. It is logged on the first failure, then at most once a minute with the count, and the recovery at `info`.
- **Every bearer the steward issues can be listed and revoked.** Bearers issued by pairing (`pair_complete`, `pair_authenticate`), by the kiosk panel's `mint_local_kiosk_session` and by `mint_bearer_token` on the local socket wrote no credential record. So `list_bearer_tokens` did not list them, and `revoke_bearer_token` refused them as `not_found`; a local-socket mint could be valid for up to a hundred years with no way to revoke it short of a reset. Each path now writes the bearer's record, with its `source` and, for a pairing, its `paired_device_id`, before it hands the bearer out.
- **`pair_revoke` revokes the device's bearers.** It removed the device from an in-memory list and answered `revoked: true`, while the browser's bearer stayed valid until it expired. It now revokes every live bearer paired to the device, refused at once and after a restart, and answers `revoked: false` when there was none.
- **`pair_list` survives a restart.** It read the in-memory list, which every restart emptied while the paired bearers stayed valid. It now lists one device per live paired bearer in the inventory.

## [0.1.13.2] - 2026-11-18

### Added

- **A nested dispatch inherits its consumer's household sitting.** A plugin answering a consumer's request may dispatch another plugin's verb through its shelf request dispatcher. The nested call carries no step-up token of its own, so at a household level that protects the nested verb's scope it was refused, even when the consumer's request presented a valid sitting. The household gate on the nested verb now accepts that consumer's sitting, validated against the consumer's identity, while the consumer is the only connection with a dispatch open on the calling plugin and its request presented a sitting. While two consumers wait on the same plugin, nothing is inherited and a protected nest is refused. The token never enters the nested request or any plugin payload, and the nested verb's manifest still gates it. An in-process nest made from a task the plugin spawned, outside its request handler, inherits nothing.
- **`ShelfDispatchError::Refused { subclass, detail }`.** A nested dispatch that the steward refuses with class `permission_denied` and a named subclass (for example `household_policy_locked` or `verb_capability_scope_not_granted`) reaches the calling plugin as `Refused`, subclass intact, both in process and over the wire. It used to arrive as `SubstrateFailure`, carrying only text. `ShelfDispatchError::wire_details()` and `ShelfDispatchError::from_wire()` are the encoding the steward and the SDK host share.

### Changed

- **`ShelfDispatchError` is `#[non_exhaustive]` and has a new variant.** A plugin that matches it exhaustively must add a wildcard arm, and may add an arm for `Refused`. `Refused` is not retryable, where the `SubstrateFailure` it replaces was, so a plugin that retries on `is_retryable()` no longer retries a refusal. A plugin built against an earlier SDK still reads a `Refused` frame as `SubstrateFailure`.

## [0.1.13.1] - 2026-11-18

### Added

- **A distribution can withhold LAN privilege.** `RunOptions` carries `lan_privilege: LanPrivilege`, set with `RunOptions::with_lan_privilege()`. Under `LanPrivilege::PolicedByHousehold`, the default, nothing changes: a caller with no bearer whose effective origin is the LAN is stamped with `lan_privileged_capability_set()` while a household-protection runtime is attached, and the protection level decides which of those writes need a step-up sitting. Under `LanPrivilege::Withheld`, that caller stays on the playback floor at every level, so every privileged writer needs a bearer that carries its scope. A caller from the WAN stays on the floor either way.
- **The dispatch that raised a prompt can answer, list and cancel it.** The steward stamps a prompt raised while it is handling a consumer's dispatch with that dispatch's connection. That connection may answer or cancel that one prompt, and may list the prompts its own dispatches raised, without holding the responder seat. The seat holder's view and rights are unchanged, and the seat never moves. A connection that raised no prompts is refused as before. When two connections are waiting on the same plugin, neither is stamped.

### Fixed

- **A plugin's nested dispatch can reach a `network_admin` writer.** Plugin-to-plugin dispatches run as the `plugin-system` principal, which held no capabilities, so a nested dispatch to a verb gated on `network_admin` was refused. That principal now holds `network_admin` at step-up rank. The destination manifest still gates the verb, and `system_admin` is not in the set. An end-to-end test covers it under both LAN privilege choices.

### Changed

- `maybe_boot_https` takes a new last parameter, `lan_privilege: LanPrivilege`, and `RunOptions` has a new public field, `lan_privilege`. Code that builds `RunOptions` through `new()` or `from_args()` needs no change. Code that builds `RunOptions` with a struct literal, or calls `maybe_boot_https` directly, must supply the new value; `LanPrivilege::default()` keeps the current behaviour.

## [0.1.13] - 2026-09-01

### Security

- **LAN-trust admission no longer grants `user_interaction_responder` to anonymous LAN peers.** `HttpsBootConfig.lan_trust_capabilities` used to default to `operator_bootstrap_capability_set()`, which carries the responder scope for the bearer-mint path. An anonymous LAN browser admitted under Open / Secure-LAN could therefore claim the single-holder responder role without any bearer and race the operator's actual UI session. The default is now `lan_trust_capability_set()`, which returns the operator-bootstrap set minus every scope in a new `SINGLE_HOLDER_ROLE_SCOPES` list (currently just `user_interaction_responder`; list-extensible for future single-holder role scopes). LAN-side responders must reach the role through the bearer path — a scoped mint via `evo-plugin-tool admin auth mint-bearer-token --scope user_interaction_responder`. An invariant test (`https_boot::tests::lan_trust_set_is_operator_bootstrap_minus_single_holder_scopes`) catches any future edit that widens LAN-trust past the floor.

### Fixed

- **WebSocket server-side heartbeat closes dead sessions.** axum's WS integration auto-responds to inbound Ping but never initiates a server-side probe. A crashed browser / power-cut client leaves the upstream proxy's TCP half-open; the framework never learned the session died and any held responder slot stayed claimed until the steward restarted. A per-connection heartbeat task in `handle_socket` now sends a server-initiated Ping every 15 seconds and closes the connection when the peer has been silent past a 30-second tolerance envelope. The receive loop refreshes an activity clock on every inbound Text/Binary/Pong/Ping so a slow application handler cannot fool the heartbeat. When the peer is declared dead, the socket close cascades through the normal teardown to the responder-slot release paths.

- **Prompts demo emitter no longer accumulates stale stockings.** `PromptLedger::mark_cancelled` only flips the ledger's state field to `Cancelled`; the shelf-stocking unstock hook lives on `complete_with_outcome` / `cancel_with_attribution`. The rotating-sample demo was using `mark_cancelled`, leaving one stale stocking per rotation step on `prompts.active`. Fix: switch to `cancel_with_attribution(..., PromptCanceller::Plugin)` so the widget unstocks on every rotation step. Verified end-to-end on an integration bench that the shelf holds exactly one active stocking through a full four-step rotation.

- **`user_interaction_responder` on browser sessions.** The negotiate handler's arm for this capability now accepts EITHER a Unix-socket peer-UID grant OR a bearer-token grant (`conn.granted_capabilities.contains("user_interaction_responder")`). Pre-fix, the ACL check was UID-only and browser sessions carrying a bearer token had a synthetic `peer.uid`; every claim was refused regardless of scope. See `docs/engineering/CLIENT_API.md` §4.14 and `docs/engineering/STEWARD.md` §12.8 for the routing description.

- **HTTPS responder-slot release semantics.** `Server::dispatch_http_wire_op` used to mint a fresh `ResponderConnectionId` per wire op via a monotonic counter. After a first successful claim, the ledger's `responder` slot held an orphan id that no subsequent op could match, and every follow-up bearer request was refused until the steward restarted. The HTTPS-arriving id is now derived from a salted hash of `Principal.token_id`, so ops carrying the same bearer share one claim (idempotent same-holder re-claim) and different bearers are correctly refused. Release is bounded by bearer TTL, not steward lifetime. Unix-socket path unchanged (its counter + RAII guard were already correct; high-u64 hash space cannot collide with the low-u64 counter).

- **Single-responder property enforced at op level.** `require_user_interaction_responder` used to gate on `conn.has(scope)` alone, which returned true for any bearer holding the scope regardless of whether the connection held the ledger's runtime slot. Two bearers minted for the responder role BOTH passed the op-level gate. Now split into `require_user_interaction_responder_capability` (used by the idempotent release op) and `require_user_interaction_responder` (used by list/answer/cancel, which additionally verify `ledger.current_responder() == conn.connection_id`). Structured subclasses `responder_slot_unclaimed` and `responder_slot_held_by_other` distinguish the refusals.

- **`operator_bootstrap_capability_set` carries the responder scope.** All mint paths (first-boot bootstrap token and SSH-required `mint_bearer_token` wire op) derive scope from this set. Without the entry, no minted operator token could grant the responder capability and the negotiate arm's bearer branch was structurally unreachable.

- **Schema requirement for responder ops retargeted.** `list_user_interactions` / `answer_user_interaction` / `cancel_user_interaction` / `release_user_interaction_responder` are now declared at the projection-schema layer as requiring `user_interaction_responder` capability (previously `read:ui` / `write:ui`). A single-scope responder mint (`--scope user_interaction_responder`) now operates end to end without a second `--scope ui`.

- **WebSocket subprotocol prefix aligned with CLI banner.** `SUBPROTOCOL_BEARER_PREFIX` in the runtime-http `ws_endpoint` was `"bearer."` while the operator CLI banner and browser probes send `evo.bearer.<token>`. `strip_prefix` silently failed; the extract path fell through to Authorization (which browsers cannot set on `new WebSocket()`), then to LAN-trust admission, and upgraded without any subprotocol on the 101. RFC 6455 §4.2.2-compliant clients (Node `ws`, every browser stack) aborted the handshake. The constant is now `"evo.bearer."`. See `docs/engineering/CREDENTIALS.md` for the JS example.

- **WebSocket 101 explicitly echoes `Sec-WebSocket-Protocol`.** The response now unconditionally inserts the accepted subprotocol on the 101 headers when the client offered one, regardless of whether axum's `WebSocketUpgrade::protocols()` matching succeeded. Belt-and-suspenders — earlier deployed proxies were observed dropping the header from the axum-provided response.

- **SQLite `INIT_PRAGMAS` ordering + `busy_timeout` value.** `busy_timeout` is now the first pragma applied on every connection (was fourth), so a `SQLITE_BUSY` on any subsequent pragma call (including `journal_mode = WAL`, which can raise BUSY when another connection holds a lock during checkpoint) inherits the retry loop rather than aborting the sequence with the timeout still at its zero default. The value is bumped from 5 s to 30 s to absorb multi-second `fsync` spikes on variable-latency disk substrates (virtualised block devices, spinning disks under heavy write load, journal-quiescing filesystems mid-flush). Chronic `database is locked` warnings on `subject_states` upsert cease post-fix. See `docs/engineering/PERSISTENCE.md` §4.2.

### Added

- **`release_user_interaction_responder` wire op.** Explicit idempotent release of the responder slot the calling bearer currently holds, so a different bearer may claim without waiting for token TTL. Intended for the operator UI's log-out and tab-close paths. Returns `{ "responder_released": true }` in every case. Refuses only on `user_interaction_responder_not_granted` (the connection does not carry the capability at all); a non-holder call is a no-op because the ledger's release is same-holder-only clear.

- **`mint_bearer_token` narrows to a requested scope list.** The wire op's `capabilities` field (`Option<Vec<String>>`) intersects the operator bootstrap set with the requested scope names — a mint can narrow but never widen. `evo-plugin-tool admin auth mint-bearer-token --scope <NAME>` (repeatable) exposes the same. The audit log emits `issued_scope_count` + `issued_scopes` + `requested_scope_names` so reviewers see what was asked for and what was issued. A narrow scope produces a substantially shorter token than the full operator-bootstrap default — enough to satisfy the WebSocket subprotocol carriage constraint on browsers that cap subprotocol length.

- **INFO-level tracing at responder slot lifecycle points.** `PromptLedger::try_claim_responder` and `release_responder` now emit INFO lines at grant / refuse / release. Slot-holder-check refusals at the op-level gate also emit INFO with `slot_holder` / `requesting_conn` for correlation. Enable via `RUST_LOG=info`.

### Changed

- **Steward logging — single-layer emission.** The steward previously installed both the `tracing-journald` native layer AND the `tracing-subscriber` `fmt` stderr layer simultaneously on Linux, double-emitting every event into journald (once as a structured record, once as a captured-stderr text line). The substrate now installs exactly one layer per process: `tracing-journald` when journald is reachable, the `fmt`-stderr layer only as fallback when journald is unavailable (non-systemd / container / non-root). Halves the steward-wide journal footprint and removes the structural contention point for high-frequency tracing sources on realtime paths. Default `journalctl -u evo` output now renders the event's `MESSAGE` field (matching how systemd's own native services render); structured fields remain queryable via `journalctl -o verbose` or `-o json`. See `docs/engineering/LOGGING.md` §4 for the full surface description.

### Changed

- **Stderr fallback writer is non-blocking.** When the `fmt`-stderr fallback layer is active (journald unreachable), the writer is wrapped in `tracing_appender::non_blocking`. Write syscalls happen on a dedicated worker thread; high-frequency tracing sources cannot block the calling thread on a slow stderr consumer. The `WorkerGuard` returned from `logging::init` is owned by the binary's entrypoint for the program lifetime.

### Added

- **`evo-plugin-tool admin group frame-trace`** subcommand. Wraps the multi-room native plugin's `audio.multiroom.frame_trace.snapshot` wire-op as an operator CLI surface, rendering the rolling-window per-frame audible-time trace records in a compact table form or, with `--json`, as the wire-op envelope verbatim for piping into structured-analysis tooling. Capability-gated by `plugins_admin`; read-only.

## [0.1.12.1] - 2026-05-04

### Release

- **Closure tag** for the v0.1.12 acceptance charter. Workspace `version` stays at **0.1.12**; published as git tag **`v0.1.12.1`**. v0.1.13 remains reserved for its own scope.
- Cross-architecture binaries (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `armv7-unknown-linux-gnueabihf`) republished to `foonerd/evo-core-artefacts` under `binaries/<target>/`. Each carries its `evo` and `evo-plugin-tool` binaries plus `build-info.toml` (`evo_core_tag = "v0.1.12.1"`), an ed25519 detached signature, and a SHA-256 digest sidecar.

### Acceptance — closure of v0.1.12 charter

- **Reference aarch64 target 71/71 Pass.** The v0.1.12 charter's "Reference aarch64 production-confidence acceptance harness (T1-T5)" is now built and run end-to-end. RC.3 readiness report on the aarch64 reference target: **71 / 71 Pass · 0 Fail · 0 Skip · 29.3 min wall · auto-verdict PROMOTE**. Coverage: T1 bring-up smoke (4), T2 per-feature functional (47 — every shipped wire op + capability + miss-policy edge), T3 cross-feature interaction (5), T4 burn-in cluster (5: idle-soak 600 s, concurrent-admission 306 s, fast-path-throughput 67 s, coalescing-burst, bulk-orphan-stress with 50k subjects + concurrent describe-capabilities probes), T5 failure-mode (7: catalogue-corrupt, catalogue-builtin, plugin-crash-mid-recon, OOM, disk-full, network-drop, flight-mode-no-panic). Storage class scaling: contract durations and grammar-migration budgets adapted to USB-attached SSD's per-event-fsync floor; full design-target validation moves to amd64/NVMe rigs in a future test pass.
- **Acceptance harness library + binary.** `evo-acceptance` crate carries the runner, scenario plan parser, target descriptor parser, inspector, connection layer (ssh / local), and report writer (Markdown + JSON sidecar). The crate is public-shippable; vendors building distributions consume it and author their own target descriptors and scenario plans for their own infrastructure.
- **`acceptance/` ships as adopter-facing template.** The framework's reference aarch64 target descriptor (with the `REPLACE_ME` sentinels described in the leak-posture work above) and the v0.1.12 scenario plan are present in the public source so distribution authors can read a complete, runnable example before authoring their own. See `acceptance/README.md` for the three audiences (framework operators, distribution authors, plugin authors).
- **Acceptance synthetic plugin suite.** `evo-acceptance-synthetic` crate ships ~20 synthetic plugins exercising every framework primitive end-to-end (drift, appointment, watch, prompt, reload, skew, flight-rack, fast-path warden, composer + delivery warden, watch-SubjectState, watch-Hysteresis, periodic appointment, multi-stage prompt persistence, past-due appointment, grammar source, coalescing source, reload-plugin oversized blob, skew warn-band, appointment wake). Each plugin's manifest pins `target.shape` and `target.shelf` so the catalogue can declare the synthetic shelves once and the suite admits cleanly.
- **In-process acceptance distribution.** `evo-acceptance-distribution` crate builds an alternate steward binary that admits the synthetic ReloadPlugin in-process, exercising the framework's `reload_plugin_in_process_live` path (no spawn / no wire / state passed directly between Plugin trait calls). Used by `T2.hot-reload-live-inproc`.

### Added — framework primitives the acceptance harness exposed as needed

- **Per-plugin live-reload blob cap (`lifecycle.live_blob_max`).** Plugin manifests may declare `lifecycle.live_blob_max: u64` to raise the live-reload state-blob ceiling for that one plugin above the framework default (16 MiB), up to the wire's hard ceiling. Admission resolves the effective cap via `effective_live_blob_cap()`; the framework refuses any blob above the resolved cap with a stable subclass token. Validates the per-plugin cap admission + hard-ceiling refusal path.
- **Wire transport `MAX_FRAME_SIZE` raised from 1 MiB to 64 MiB.** Pinned to `MAX_LIVE_RELOAD_BLOB_BYTES`. The slow-path control wire and the SDK codec both raised in lockstep; `evo-plugin-tool admin` clients raised to match. Multi-MiB live-reload state blobs now ride the wire without forcing a hard-coded retry tier.
- **Live-reload successor socket path scheme (`.lr.{6hex}.sock`).** Linux's `SUN_PATH_MAX = 108` was the binding constraint when a live-reload successor needed a unique sibling socket; long plugin names plus the suffix overran the limit. The new compact-suffix scheme keeps every live-reload successor socket path inside the budget. Four unit tests in `admission.rs` pin the contract: typical 52-char names fit; two consecutive calls produce distinct paths (atomic counter); overlong names refused with a clear error; 70-char names supported on `/var/run/evo`. Closes the socket-path-length SHOWSTOPPER.
- **Plugin state-dir admission gap closed.** The `ensure_plugin_state_and_credentials` helper moved from the discovery-only path into `build_load_context` so every admit path (OOP discovery, in-process programmatic, factory) creates the state + credentials directories before `LoadContext` is handed to the plugin. Previously in-process admissions saw non-existent state_dirs and silently-failing log writes.
- **`RtcWakeCallback` on `RunOptions`.** Distributions inject an OS RTC wake adapter via `RunOptions::with_rtc_wake(...)`. The `AppointmentRuntime` calls the callback on every transition for must-wake-device appointments. The acceptance distribution wires a recording adapter (`RecordingRtcWakeCallback`) that logs `program_wake` calls so scenarios validate the framework's wake-arming contract independently of OS-level suspend/resume plumbing — the Path-3 framework-contract validation per the v0.1.12.1 acceptance design.
- **Framework-version override (`EVO_FRAMEWORK_VERSION_OVERRIDE`).** `framework_version()` consults the env var first and falls back to `CARGO_PKG_VERSION`. Lets `T2.version-skew-warn-band` exercise the framework's WarnBand admit-and-warn path deterministically (no plugin in v0.1.x can naturally reach WarnBand without the override).
- **File-driven time-trust override (`EVO_TIME_TRUST_OVERRIDE_FILE`).** Re-read every tracker tick so a scenario can flip from `synced` to `unsynced` mid-flight without a steward restart. Used by `T2.time-trust-untrusted-on-no-ntp` to drive the tracker through `Trusted` → `Stale` (and emit `ClockTrustChanged`) deterministically without disturbing the host's actual NTP state. Override path defaults to `/var/lib/evo/state/time-trust-override` (visible to systemd `PrivateTmp=yes` services, unlike `/tmp`).
- **Batched type-migration primitive.** `record_subject_subject_type_migrations_batch` and `type_migration_batch_tx` collapse N per-subject single-fsync transactions into one per-batch fsync, materialising the `migrate_grammar_orphans --batch-size=N` contract at the persistence boundary. `migrate_grammar_orphans` post-commit emits `SubjectMigrated` happenings per subject and a `GrammarMigrationProgress` happening per batch.

### Fixed — framework defects surfaced by the acceptance harness

- **`time_trust` clock-source bug.** The tracker stored `kernel_now` (from `adjtimex`) but compared against `SystemTime::now()` (wall clock). On a host whose kernel clock had drifted by 22 hours from wall, `duration_since` returned `Err`, leaving the tracker stuck. Fixed: store and compare via `SystemTime::now()` consistently.
- **`time_trust` spurious-emission bug.** `TimeTrust::PartialEq` was deriving over inner timestamps, so `trusted → trusted` transitions emitted a `ClockTrustChanged` happening every poll. Fixed: state comparison via `as_str()` so only `state-name` transitions emit.
- **`env_test_lock` await-holding-lock.** The test-only lock was a `std::sync::Mutex` held across an `await` boundary; clippy's `await_holding_lock` gate caught it once the framework-version override gained tests. Switched to `tokio::sync::Mutex`.
- **`reload_plugin_in_process_live` doc-test signature.** Doc example used struct-literal `RunOptions { args, admission }`; once `RtcWakeCallback` was added the literal stopped compiling. Switched the example to `RunOptions::new(args, admission)`.

### Acceptance harness — leak posture

- **Target descriptor sanitised.** `acceptance/targets/pi5-prototype.toml` carries `REPLACE_ME` sentinels in every connection-bearing field (host, user, key_path); the public-shape capability surface stays in the committed file. Machine-specific connection details live in a sibling `<name>.local.toml` overlay loaded at runtime; `acceptance/targets/*.local.toml` is gitignored (never committed).
- **Overlay loader.** `crates/evo-acceptance/src/target.rs` parses the base descriptor, looks for the sibling overlay, applies it field-by-field, then refuses any descriptor still carrying the `REPLACE_ME` sentinel after merge — emitting a `DescriptorPlaceholder` error pointing the operator at `acceptance/README.md §Local overrides`. Five unit tests pin the contract.
- **Scenario shell portability.** `T5.disk-full` derives the steward's service user/group at runtime via `stat -c %U /var/lib/evo` and `%G` so the committed scenario plan stays portable across distributions (the user name differs per product line; the framework imposes none).
- **Promote-side scrub.** `reports/` added to `.scrub-exclude`. The eng repo's release-cut readiness reports + JSON sidecars (which name machine-specific paths and quote command output) belong to the eng repo's audit trail, not to the public source surface; the promote script's `rm -rf` pass now drops the directory before the squashed commit is built.

### Acceptance harness — scenario plan correctness

- **Scenario-plan trap-SQL bash-quoting.** Five trap blocks across the grammar and stress scenarios contained SQL string literals (`'acceptance_track_v1'`, `'type_migrated'`, `'bulk-%'`, etc.) inside a single-quoted bash trap body. Bash's quote parser stripped the embedded single quotes, producing SQL like `IN (acceptance_track_v1, ...)` which sqlite3 refused with `unrecognized token` or `no such column` — silenced by `2>/dev/null || true`. The traps appeared to fire but actually left every test's database residue behind. Migrated to the `'\''` bash idiom (in TOML basic-multiline source: `'\\''`) across all five trap blocks; verified end-to-end on the aarch64 reference target.
- **Scenario-plan grep patterns.** Three coalescing scenarios grep'd `^burst done elapsed_ms=` against an event log line that actually starts `burst done emitted=N requested=N elapsed_ms=...`. Pattern relaxed to `^burst done emitted=` to match the plugin's actual log format.
- **`T2.grammar-orphans-rename` trap parity.** The rename scenario's trap previously omitted DB cleanup, leaving 100 v2 rows behind that contaminated the bulk-50k assertion (`v2(new-ids)=50100`) and the orphan-reload count (`orphans discovered: 900` instead of 1000). Brought to parity with the bulk / resume / reload / stress traps' DB-wipe shape.

### Engineering documentation — release-cut audit

- **Capability-status framing refreshed.** `STEWARD.md` §12 reframed from "Reserved Capabilities" (a v0.1.10-era framing where most subsections were on the roadmap) to "Capability Status" with explicit shipped vs. roadmap framing per subsection. `PLUGIN_AUTHORING.md` §2 mermaid no longer dashes Factory Respondent / Warden as "reserved" (factory landed in v0.1.11). `CATALOGUE.md` §3.3 coordination racks rewritten to reflect the shipped `AppointmentRuntime` + `WatchRuntime` instead of the v0.1.10-era "the steward does not yet wire the appointments engine" claim.
- **Persistence implementation status refreshed.** `PERSISTENCE.md` §20 table updated for the 13 migrations on disk (was 4) and moves custody / relation / admin ledger / reconciliation_state / pending_grammar_orphans / prompts / appointments durability from "Roadmap" to "Shipped".
- **Frame size + lifecycle policy refreshed.** Wire `MAX_FRAME_SIZE` references in `STEWARD.md`, `CLIENT_API.md`, `SCHEMAS.md` updated from 1 MiB to 64 MiB. `PLUGIN_PACKAGING.md` `lifecycle.hot_reload` promoted from Reserved to Enforced; `lifecycle.live_blob_max` field documented; manifest example shows `(None / Restart / Live)` instead of `(None / Restart)`.
- **Coalescing surface refreshed.** `HAPPENINGS.md` §11.3 rewritten to reflect the per-subscriber coalescer that shipped (was: "Plausible future enhancement; not essential for current workloads"). `SUBJECTS.md` §13 happenings table moves `SubjectMigrated`, `SubjectGrammarOrphan`, `GrammarMigrationProgress`, `GrammarOrphansAccepted` from "Roadmap variants" to "Currently emitted".
- **Public-tree ADR-reference scrub.** Six public-tree files (`crates/evo-plugin-sdk/src/privileges/validator.rs`, `crates/evo-plugin-tool/src/privileges_cmd.rs`, `crates/evo-plugin-tool/src/admin.rs`, `crates/evo-acceptance-synthetic/src/synthetic_composer.rs`, `crates/evo-acceptance-synthetic/src/synthetic_delivery_warden.rs`, `crates/evo-acceptance-synthetic/manifests/synthetic-delivery-warden/manifest.oop.toml`) plus `RELEASE_PLANE.md` §8 had inline ADR references removed and replaced with descriptive text. `BUILDING.md` binary-size baseline updated to current targets (8-12 MB amd64/aarch64).

## [0.1.12] - 2026-05-02

### Release

- **Workspace** `version` in the root `Cargo.toml` is **0.1.12**; published as git tag **`v0.1.12`**.
- Cross-architecture binaries (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `armv7-unknown-linux-gnueabihf`) published to `foonerd/evo-core-artefacts` under `binaries/<target>/`. Each carries its `evo` and `evo-plugin-tool` binaries plus `build-info.toml`, an ed25519 detached signature, and a SHA-256 digest sidecar.

### Added — wire protocol

- **CBOR codec end-to-end on the plugin wire.** The handshake gains a `codec` negotiation field; `json` and `cbor` are both supported with `json` first in `SUPPORTED_CODECS` so the slow-path default stays text-debuggable. Once a codec is chosen at handshake, every post-handshake frame on that connection rides through the chosen encoder; format-aware byte serialization routes through `Deserializer::deserialize_any` so a single `PromptType::Freeform`-style helper handles JSON's array-of-integers and CBOR's byte-string forms transparently. Capabilities advertise `codec_negotiation`.
- **Fast Path channel for hardware-input plugins.** A second listener at `/run/evo/fast.sock` accepts dispatches that bypass the slow-path frame queue. Per-warden `capabilities.warden.fast_path_verbs` declares which verbs the warden accepts on Fast Path; per-plugin `capabilities.fast_path` declares the plugin as a Fast Path sender; per-connection `fast_path_admin` capability gates the dispatch. Three gates compose; refusals carry stable subclass tokens (`not_fast_path_eligible`, `fast_path_budget_exceeded`, `fast_path_admin_not_granted`). The default Fast Path budget is 50 ms (manifest-declared up to 200 ms); slow-path course_correct continues to use the existing deadline. SDK exposes `FastPathDispatcher` for in-process plugins; OOP plugins reach the channel via the `WireFastPathDispatcher` adapter.
- **Plugin-initiated user-interaction routing (prompts).** Plugins that declare `capabilities.user_interaction_responder` on a manifest call `request_user_interaction(PromptRequest)` via the `LoadContext::user_interaction_requester` handle; the framework parks the request on the new `PromptLedger`, routes it to the consumer connection holding `user_interaction_responder` (single-claimer, first-claimer-wins, RAII guard releases on disconnect), and resolves the plugin's awaiting future when the consumer answers via `answer_user_interaction` or `cancel_user_interaction`. Synthetic addressing scheme `evo-prompt`. 10 prompt-type variants on the SDK side: `Text`, `Password`, `Select`, `SelectWithOther`, `MultiSelect`, `Confirm`, `MultiField`, `ExternalRedirect`, `DateTime`, `Freeform`. Per-prompt timeout (default 60 s, max 24 h) with deadline tracking. Wire ops `list_user_interactions` / `answer_user_interaction` / `cancel_user_interaction` gated by `user_interaction_responder` capability.
- **Flight-mode primitive.** New `FlightModeChanged` happening + `evo-plugin-tool admin flight {list,set,all}` CLI subcommands. Distributions own the per-class taxonomy (the framework imposes none); device plugins emit on hardware switch transitions; consuming plugins react per the framework-wide no-panic invariant.
- **Time-driven instruction primitive (Appointments).** Plugins that declare `capabilities.appointments` schedule and cancel time-driven instructions via the `AppointmentScheduler` trait on `LoadContext`. Recurrence evaluator handles `OneShot` / `Daily` / `Weekdays` / `Weekends` / `Weekly` / `Monthly` / `Yearly` with DST-aware Local timezone semantics. Miss-policy gate (`Drop` / `CatchupWithinGrace` / `Catchup`) handles deferred fires from `Untrusted` clock states. RTC wake hook (`RtcWakeCallback`) lets distributions program the OS RTC for must-wake-device appointments. Wire ops `create_appointment` / `cancel_appointment` / `list_appointments` / `project_appointment` gated by `appointments_admin` capability.
- **Condition-driven instruction primitive (Watches).** Plugins that declare `capabilities.watches` schedule and cancel condition-driven instructions via the `WatchScheduler` trait on `LoadContext`. Synthetic addressing scheme `evo-watch`. Condition vocabulary: `HappeningMatch`, `SubjectState`, `Composite { All / Any / Not }`. Predicates: `Equals`, `NotEquals`, `GreaterThan`, `LessThan`, `InRange`, `Hysteresis`, `Regex`. Edge / Level triggers (Level requires `cooldown_ms >= 1000`). Bus-subscription evaluator dispatches matching watches against the router; per-watch evaluation throttle (1000/s default) prevents action storm under runaway sensors. `HappeningMatch` and `Composite` over `HappeningMatch` terms evaluate fully; `SubjectState` predicates parse and persist but currently evaluate to non-match (the projection-engine path is not wired in this release). Wire ops `create_watch` / `cancel_watch` / `list_watches` / `project_watch` gated by `watches_admin` capability.
- **Subject-grammar migration verbs.** `migrate_grammar_orphans` re-states orphan subjects under a declared catalogue type via the `Rename` strategy; per-subject atomic transactions mint a new canonical id and retire the old via a `TypeMigrated` alias. Foreground execution with batched commits (default 100 subjects/batch); `max_subjects` caps per-call work; `dry_run` returns a plan with target-type breakdown + first/last samples without mutating. `Map` and `Filter` strategies parse and validate but currently refuse with `strategy_not_yet_implemented` (their evaluators consume subject projections, which the runtime does not yet expose to the migration path). Sibling verbs `list_grammar_orphans` (read-only) and `accept_grammar_orphans` (record deliberate non-migration). All three gated by `grammar_admin` capability. Per-call admin-ledger receipt; per-subject `SubjectMigrated` happenings; per-batch `GrammarMigrationProgress` happenings.

### Added — persistence

- **Reconciliation last-known-good state (migration 010).** Per-pair `applied_state` JSON document persisted via `record_reconciliation_state`; re-issued to the warden on apply failure (rollback) and at boot (cross-restart resume). `forget_reconciliation_state` removes the row when the catalogue stops declaring the pair.
- **Pending grammar orphans (migration 011).** `pending_grammar_orphans` table records the boot diagnostic's discoveries and any operator decisions taken against them. Status enum: `pending` / `migrating` / `resolved` / `accepted` / `recovered`. Six trait methods: `upsert_pending_grammar_orphan`, `mark_grammar_orphan_recovered`, `accept_grammar_orphan`, `mark_grammar_orphan_migrating`, `mark_grammar_orphan_resolved`, `list_pending_grammar_orphans`. SQLite + in-memory backends.
- **Subject type migration primitive.** `record_subject_type_migration` performs one subject's atomic re-statement (insert new row, move addressings, retire old, write `type_migrated` alias, append claim_log) within one transaction. `AliasKind::TypeMigrated` joins the existing `Merged` / `Split` / `Tombstone` set.

### Added — happenings

- 9 new variants: `WatchFired`, `WatchMissed`, `WatchCancelled`, `WatchEvaluationThrottled`, `AppointmentApproaching`, `AppointmentFired`, `AppointmentMissed`, `AppointmentCancelled`, `FlightModeChanged`, `SubjectGrammarOrphan`, `SubjectMigrated`, `GrammarMigrationProgress`, `GrammarOrphansAccepted`. Wire forms + `from_happening` conversions. `affects_subject` taxonomy extended; `SubjectMigrated` matches against both `old_id` and `new_id`.

### Added — bootstrap

- **Boot diagnostic persists + emits.** The catalogue-orphan diagnostic now upserts every discovered orphan into `pending_grammar_orphans` (preserving any operator status), emits one durable `SubjectGrammarOrphan` happening per orphan type, and transitions re-declared types to `recovered`. Diagnostic moved to after bus construction so the emissions are observable.
- **Engine receives runtimes before admission.** Run-loop reordered so `AppointmentRuntime` and `WatchRuntime` are constructed and stamped on the engine via `with_appointments` / `with_watches` BEFORE admission walks the catalogue. Plugins admitted at boot with `capabilities.appointments` / `capabilities.watches` see populated trait handles on their `LoadContext` at load time.

### Added — SDK

- **Manifest capability flags:** `capabilities.fast_path`, `capabilities.appointments`, `capabilities.watches` (default `false` each).
- **`LoadContext` fields:** `fast_path_dispatcher`, `appointments`, `watches` (each `Option<Arc<dyn …>>`).
- **Wire frames:** `RequestUserInteraction` / `RequestUserInteractionResponse` plugin-initiated round trip; `FastPathDispatch` / `FastPathDispatchResponse`.

### Added — tooling

- **`evo-plugin-tool admin grammar {list,plan,migrate,accept}`** subcommands wrap the three grammar verbs.
- **`evo-plugin-tool admin flight {list,set,all}`** subcommands drive flight-mode classes via the operator surface.
- **`evo-plugin-tool catalogue validate-shelf-schema`** validates per-shelf schema TOML files. Resolution cascade: `--schemas-path`, `$EVO_SCHEMAS_DIR`, `/usr/share/evo-catalogue-schemas/`.

### Added — capabilities

- New negotiable capabilities: `fast_path_admin`, `user_interaction_responder`, `appointments_admin`, `watches_admin`, `grammar_admin`. Each ships an ACL block in `client_acl.toml` mirroring the existing `plugins_admin` / `reconciliation_admin` shape.

### Added — supported features

- `subscribe_subject_push`, `rack_structural_projection`, `plugin_inventory`, `catalogue_resilience`, `clock_trust_signal`, `plugins_admin_lifecycle`, `operator_reload_verbs`, `reconciliation_pairs`, `user_interaction_routing`, `appointment_scheduling`, `condition_driven_watches`, `grammar_orphan_admin`, `codec_negotiation`.

### Changed

- **Catalogue schemas in-tree skeleton role narrowed.** `dist/catalogue/schemas/` retains only the `example/echo.v1.toml` worked example. Brand-neutral framework-tier shelves migrate to (or originate in) the spin-out `foonerd/evo-catalogue-schemas` repository.

### Acceptance

- Validated on aarch64 Linux: cross-compilation, persistence migration 011 against a populated v0.1.11 database, capability negotiation, end-to-end round-trip of every new wire op (`list_grammar_orphans`, `accept_grammar_orphans`, `migrate_grammar_orphans`, `create_appointment` / `cancel_appointment` / `list_appointments`, `create_watch` / `cancel_watch` / `list_watches`), and `evo-plugin-tool catalogue validate-shelf-schema` against the in-tree worked example.

## [0.1.11] - 2026-04-29

### Release

- **Workspace** `version` in the root `Cargo.toml` is **0.1.11**; published as git tag **`v0.1.11`**.
- Cross-architecture binaries (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `armv7-unknown-linux-gnueabihf`) published to `foonerd/evo-core-artefacts` under `binaries/<target>/`. Each carries its `evo` and `evo-plugin-tool` binaries plus `build-info.toml`, an ed25519 detached signature, and a SHA-256 digest sidecar. The reference factory plugin bundle (`org.evo.example.factory`) is published alongside under `bundles/<plugin>/<target>/`.

### Added — wire protocol

- **`subscribe_subject` push subscription op.** A per-subject push stream over the existing client wire transport. Each `Happening` on the bus is filtered through a per-subject `affects_subject(canonical_id)` predicate and re-projected when the predicate hits. Subscribers may pin a `since` cursor and request a `scope` projection plus optional alias following. The stream emits a `SubscribedSubject` ack frame followed by `ProjectionUpdate` frames as the bus advances. Capabilities advertise `subscribe_subject` and `subscribe_subject_push`. The `affects_subject` taxonomy across every `Happening` variant is pinned by 10 unit tests in `happenings.rs`.
- **`project_rack` structural projection op.** Returns the rack's declared shape — name, charter, current_seq, and one entry per declared shelf — joined with the router's admitted-occupants table so consumers see both the shape and the live state in one frame. Capabilities advertise `project_rack` and `rack_structural_projection`. Catalogue is the authority on which racks exist; an unknown rack name surfaces as a structured `not_found / unknown_rack`. Per-entry interaction-kind reads use a `try_lock` discipline; mid-transition entries fall back to `unknown` rather than blocking the projection call.
- **`list_plugins` read-only inventory op.** Returns one entry per admitted plugin with name, fully-qualified shelf, and interaction kind (respondent / warden) in router admission order. Capabilities advertise `list_plugins` and `plugin_inventory`. The op is the read-only inventory surface PLUGIN_PACKAGING.md §6 names; the operator-instruction half (writable verbs) is documented but not yet wired.

### Added — admission

- **Factory plugin admission.** Manifests with `kind.instance = "factory"` are now admitted. In-process factory respondent + warden methods land alongside an out-of-process factory wire frame contract: SDK exposes `WireInstanceAnnouncer` and the new instance-announce / instance-retract wire frames; steward-side admission spawns the factory binary, receives instance announcements, and routes the per-instance subjects through the synthetic `evo-factory-instance` addressing scheme. The reference factory plugin (`crates/evo-example-factory`) ships as both an in-process example and a published OOP bundle. Plugin requests now carry an `instance_id: Option<String>` field that selects which factory-managed instance receives the request. Drain stage on shutdown retracts every announced instance; orphan scrub on boot retracts subjects that have no live announcer.
- **`reload_plugin` honours `lifecycle.hot_reload` policy.** `AdmissionEngine::reload_plugin(plugin_name, runtime_dir)` reads the plugin's manifest policy: `None` is refused with a structured error, `Restart` drains the existing entry then re-admits from the recorded directory, `Live` is wired but not yet exercised — refused with a structured error pending a per-plugin live-reload protocol. The engine tracks admission origins in `plugin_origins: Mutex<HashMap<String, PathBuf>>` populated by `admit_out_of_process_from_directory`; programmatic admissions remain non-reloadable and are refused with a distinct subclass.
- **Shelf shape range admission via `shape_supports`.** Catalogue shelves accept an optional `shape_supports: Vec<u32>` listing older shape values still admitted during a migration window. The admission gate switches from strict equality to `Shelf::accepts_shape`. Catalogue parser refuses listing the current shape in `shape_supports` and refuses duplicates. Six admission call sites surface the supports list in their refusal messages so an operator investigating a refused plugin sees what shapes the shelf would have accepted.

### Added — persistence

- **Custody ledger durability.** Every custody handoff (`take_custody`, `course_correct`, `release_custody`, `mark_aborted`, `mark_degraded`) writes through to the SQLite `custodies` and `custody_state` tables in the same transaction that mutates the in-memory ledger. Boot rehydrates the ledger from the persisted rows so a steward restart preserves every active custody for live wardens to reason about.
- **Relation graph durability.** Relation `assert`, `retract`, `forget`, `suppress`, and `unsuppress` paths write through to the SQLite `relations` and `relation_claimants` tables. Boot rehydrates the in-memory graph from the persisted rows.
- **Admin ledger durability.** Every entry recorded into `AdminLedger` (forced-retract, merge, split, suppress, unsuppress) writes through to the SQLite `admin_log` table. Boot rehydrates the in-memory ledger so the audit surface survives restart.
- **Subject identity write-through wired in production paths.** The wiring layer (`RegistrySubjectAnnouncer.{announce, retract}`, `RegistryInstanceAnnouncer.{announce, retract, retract_all_for_drain}`, `RegistrySubjectAdmin.{forced_retract_addressing, merge, split}`) now calls the matching `record_subject_*` trait methods after every in-memory mutation. Production construction sites attach the persistence handle via the `with_persistence` builders so the bus, the announcers, and the admin path share one handle. Subject-identity state now survives steward restart end-to-end; previous releases mutated only the in-memory registry, leaving the SQLite tables empty.
- **Factory happenings durability.** The factory plugin's three happening sites (`announce` success, `retract` success, drain retract) now use `bus.emit_durable(...).await` instead of fire-and-forget `bus.emit(...)`. Drain treats persistence failure as non-fatal so a failed write does not leak subjects on plugin unload. `happenings_log.MAX(seq)` now matches the wire `current_seq` after factory admission.

### Added — trust

- **Release-tier trust roots.** `evo-trust::release_root` ships a four-role taxonomy (`framework_release`, `reference_device_release`, `vendor_release`, `commons_release`). Each role binds to a per-key sidecar (`<key>.meta.toml`) declaring the role authoritatively; the verification helper walks a release-tier trust set and admits an artefact only when a key whose role matches the artefact kind verifies the raw ed25519 signature. Cross-role admissions are refused with a structured error. Per `PLUGIN_PACKAGING.md` §5.

### Added — distribution and CI

- **Reference factory plugin bundle published.** The `org.evo.example.factory` bundle is staged and published per-arch alongside the existing `org.evo.example.echo` bundle. The publish workflow's bundle-staging stanza now covers both reference plugins.
- **CI workflow modernisation.** `actions/checkout` v4 → v5, `actions/download-artifact` v6 → v8, `docker/setup-buildx-action` v3 → v4 across the publish workflow; manual repo-secrets smoke test added. Publish run completes with zero workflow annotations across every matrix job.

### Added — documentation and tooling

- **Catalogue schemas in-tree skeleton.** `dist/catalogue/schemas/` ships the canonical `<rack>/<shelf>.v<N>.toml` naming convention and seeds one example schema (`example/echo.v1.toml`). `PLUGIN_PACKAGING.md` §10 amended to reference both the in-tree skeleton and the future sibling repository `foonerd/evo-catalogue-schemas`. The standalone repo spin-out is a follow-on org-level action.
- **Public-facing rustdoc cleanup.** Every workspace intra-doc-link warning resolved; `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` is now clean.

### Changed

- **Wire protocol capability advertisement** gains four new entries. Ops: `project_rack`, `subscribe_subject`, `list_plugins`. Features: `rack_structural_projection`, `subscribe_subject_push`, `plugin_inventory`. Names are stable; consumers MUST tolerate unknown ops/features (additive evolution).
- **Plugin request payload** carries `instance_id: Option<String>` for factory-routed dispatch. Consumers that issue a factory-routed request without naming an instance receive a structured admission error pointing at the missing field. Singleton plugins ignore the field; existing consumers that omit it continue to work unchanged against singleton plugins.

### Acceptance

- Validated end-to-end on the reference aarch64 prototype (aarch64-unknown-linux-gnu, Debian 13.4 trixie). Offline binary signature verification, OOP bundle install via `evo-plugin-tool install`, plugin discovery + admission of the reference factory plugin and the audio-domain `org.evoframework.artwork.local` bundle, wire-protocol round-trips for every shipped op (`request`, `project_subject`, `project_rack`, `subscribe_subject`, `list_plugins`, `subscribe_happenings`, `list_active_custodies`), durability cross-check (`subjects` / `subject_addressings` / `claim_log` / `happenings_log` populated; `MAX(seq)` matches wire `current_seq`), restart-cycle verification (subjects re-announce; tombstones produced; durable cursor advances), clean SIGTERM shutdown.

## [0.1.10] - 2026-04-28

### Release

- **Workspace** `version` in the root `Cargo.toml` is **0.1.10**; published as git tag **`v0.1.10`**.
- Cross-architecture binaries (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `armv7-unknown-linux-gnueabihf`) published to `foonerd/evo-core-artefacts` under `binaries/<target>/{evo, evo-plugin-tool, build-info.toml, .sig, .sha256}`. The reference echo plugin bundle (`org.evo.example.echo`) is published alongside under `bundles/org.evo.example.echo/<target>/<bundle>.tar.gz`.

### Added — distribution and release plane

- **`evo::run` library boot function.** The 12-line `main.rs` now invokes `evo::run(...)` from the `evo` library crate. Distributions embedding the framework as a library use the same boot path the binary uses; they no longer duplicate the 468-line boot sequence.
- **Cross-arch publish workflow.** `.github/workflows/publish.yml` cross-builds `evo` and `evo-plugin-tool` for the three published targets, signs each binary with the framework release signing key, and pushes the result to `foonerd/evo-core-artefacts`. The workflow is the single source of truth for what gets published; nothing is hand-uploaded.
- **Framework release signing key + meta sidecar.** The public half of the framework release signing key is pinned in source at `keys/evo-core-release-signing-public.{pem,meta.toml}`. The meta sidecar declares the key's role (`framework_release`) so consumers can refuse cross-role artefacts with a clean error. The private half lives outside source, consulted only by the publish workflow.
- **Trust root layering for releases.** `PLUGIN_PACKAGING.md` §5 documents the four-role taxonomy (`framework_release_root`, `reference_device_release_root`, `vendor_release_root`, `commons_release_root`) that distinguishes who is trusted to sign which artefacts. The framework signs framework binaries; reference-device signs reference-device images; vendors sign vendor distributions. The complete machinery (parser, verification helper, role-mismatch refusal) ships in v0.1.11.
- **Production-shaped OOP plugin bundle reference.** `org.evo.example.echo` is published as a signed OOP bundle through the release plane, exercising every step of the publish path: cross-build, sign with the framework release signing key, pack as tarball, push to artefacts repo. Plugin developers fetching the artefacts and admitting the bundle observe the same end-to-end flow they will use for their own plugins.
- **In-tree reference distribution skeleton.** `crates/evo-example-distribution` is the canonical example of a distribution embedding evo-core as a library. The crate's `main.rs` calls `evo::run(...)` end-to-end and admits the reference echo plugin in-process. First-time vendors no longer need to infer the embedding pattern from external repositories.
- **Per-plugin operator config wiring.** `LoadContext.config` now reads `/etc/evo/plugins.d/<name>.toml` as documented in `PLUGIN_PACKAGING.md` §3. The previously-hardcoded `toml::Table::new()` is replaced; operators can configure plugins per the documented contract.
- **`RELEASE_PLANE.md` contract.** New engineering doc captures the artefact manifest schema, channel pointers, signing envelope, verification protocol, and publish protocol that govern release-plane behaviour. The publish workflow implements §6; consumer tooling (`evo-plugin-tool verify`) implements §5.
- **`BOUNDARY.md` three-tier amendment.** Documents the framework / reference generic device / vendor distribution architecture: evo-core ships the framework, `evo-device-audio` is the first reference generic device, third-party vendors ship distributions on top.
- **`SHOWCASE.md` distribution policy.** Documents the binary-distribution policy v0.1.10 introduces: framework signs its own binaries, reference generic device signs its own, vendor signs vendor distributions. Replaces the implicit "evo-core ships source only" policy of earlier versions.

### Added — wire protocol

- **Server-side filtering on `subscribe_happenings`.** The op accepts an optional `filter` field with three dimensions (variants / plugins / shelves; AND semantics). The dispatcher applies `filter.accepts(...)` on both replay and live paths so subscribers see only events matching their interest. Empty dimensions match-all; absent filter is equivalent to all-empty.

### Added — SDK

- **Plugin-side server helper (`run_oop` / `run_oop_warden`).** `evo-plugin-sdk` ships the OOP plugin bootstrap helpers so plugin authors no longer hand-stitch the wire-server scaffolding. The reference echo plugin's `bin/echo-wire.rs` and the audio-domain `org.evoframework.artwork.local`'s `bin/artwork-local-wire.rs` both use the helpers; downstream plugins inherit the pattern with one call.

### Added — admission

- **`evo-plugin-tool install` `--chown` discipline.** The tool now defaults to chowning bundle files to the configured `[plugins.security.runtime_user]` when invoked under `sudo`, with an opt-out flag for the legacy root-owned path. A steward running as a non-root service user can now read its own bundle files without manual chown, closing a friction with the prior root-owned default.
- **Default `runtime_dir` creation.** The steward creates `/run/evo` on boot when missing rather than refusing to start. systemd's `RuntimeDirectory=evo` (per `dist/systemd/evo.service.example`) handles this for service deployments; foreground/manual runs no longer require the operator to create the directory by hand.

### Acceptance

- Validated end-to-end on the reference aarch64 prototype (aarch64-unknown-linux-gnu, Debian 13.4 trixie). Offline binary signature verification against the source-pinned framework release signing key, OOP bundle install via `evo-plugin-tool install`, plugin discovery + admission of the reference echo plugin and the audio-domain `org.evoframework.artwork.local` plugin, wire-protocol round-trips for both shipped reference plugins, clean SIGTERM shutdown. Per-architecture acceptance: aarch64 carries a hardware-validated deployable mark; x86_64 and armv7 inherit the workflow-validated provenance and are deployable subject to whichever plugin developer first runs them on real hardware of those architectures.

## [0.1.9] - 2026-04-26

### Release
- **Workspace** `version` in the root `Cargo.toml` is **0.1.9**; published as git tag **`v0.1.9`**.

### Added — wire protocol
- **`subscribe_happenings` cursor surface.** The op accepts an optional `since: u64` cursor; when supplied, the server replays every persisted happening with `seq > since` from the durable `happenings_log` window before transitioning to live streaming. The subscription ack now carries `current_seq: u64` so consumers pin reconcile-style queries to it. Each streamed `Happening` frame carries `seq: u64`, strictly monotonic per steward instance and durable across restart for events written via `emit_durable`. Live events at or below the largest replayed seq are deduped server-side. The `HappeningBus` gains a parallel envelope channel (`subscribe_envelope`) carrying `HappeningEnvelope { seq, happening }` for cursor-aware consumers; the plain `subscribe` channel is retained for in-process consumers and tests. New end-to-end tests exercise the replay-then-live transition and the `current_seq` ack contract.
- **`describe_capabilities` op for runtime feature discovery.** Returns `{ wire_version: u16, ops: [...], features: [...] }` so consumers can probe behaviour at runtime instead of hardcoding compatibility against a steward build. The op set and feature names are stable; new entries are appended (never renamed or removed without bumping `wire_version`). Initial features advertised: `subscribe_happenings_cursor`, `alias_chain_walking`, `active_custodies_snapshot`. Consumers MUST tolerate unknown classes/features (additive evolution) and MUST fall back when a required feature is absent.
- **Structured error envelope on the client API.** Replaces the flat `{"error": "<string>"}` shape with `{"error": {"class": "...", "message": "...", "details": {...}}}`. `class` is one of eleven structured taxonomy values: `transient`, `unavailable`, `resource_exhausted`, `contract_violation`, `not_found`, `permission_denied`, `trust_violation`, `trust_expired`, `protocol_violation`, `misconfiguration`, `internal`. Connection-fatal status and retry-eligibility are derived from the class — the wire layer no longer carries an independent `fatal: bool` field. `details.subclass` refines semantics within a class without forcing new top-level variants. Consumers that observe an unrecognised class MUST degrade to treating it as `internal` rather than crash. The `ErrorClass` enum is `#[non_exhaustive]`; new classes are added only with a wire-version bump. Documented in `CLIENT_API.md` §5 with the canonical class taxonomy table and stable subclass names.
- **Claimant tokens replace plugin names on consumer-visible wire surfaces (BREAKING).** Every projection, every `subscribe_happenings` frame, and every `list_active_custodies` record now carries an opaque `claimant_token: String` (URL-safe base64 of a truncated BLAKE3 digest, 22 ASCII chars) in place of the plain plugin name. Variants emitted by admin plugins additionally carry `admin_token`; variants targeting a specific plugin's claim (forced retract, claim reassignment) carry `target_token`. `RelationForgottenReason::ClaimsRetracted` carries `retracting_claimant_token` (was `retracting_plugin`). `RelationClaimSuppressionCollapsed` carries `demoted_claimant_token` (was `demoted_claimant`). `SubjectProjection` carries `claimant_tokens: Vec<String>` (was `claimants: Vec<String>`); `AddressingEntry` carries `claimant_token` (was `claimant`); `RelatedSubject` carries `relation_claimant_tokens` (was `relation_claimants`). Tokens are stable for the lifetime of one steward instance, distinct between deployments, and treat-as-opaque (compare by exact-string equality only). Internal types (`Happening`, `CustodyRecord`, projection structs in `crates/evo`) retain their `plugin: String` fields — token translation is scoped to the wire conversion. Plain plugin name on the wire is now a contract violation pinned by `wire_form_never_carries_plugin_name_string_for_custody` and matching tests; resolution from token to plain name will be available via a future capability-gated `resolve_claimants` op.
- **Wire protocol version handshake.** Every connection now begins with a `Hello` / `HelloAck` exchange before any other dispatch. The steward sends `Hello { feature_min, feature_max, codecs }`; the plugin replies with `HelloAck { feature, codec }`. Frames carry `cid: 0` by convention. Negotiation rejection produces a fatal `Error` frame in place of `HelloAck`. `WireFrame` carries `v: u16` (PROTOCOL_VERSION) on every variant; unknown `v` is a protocol violation that closes the connection. `FEATURE_VERSION_MIN` / `FEATURE_VERSION_MAX` constants in `evo_plugin_sdk::wire` track the negotiated contract version separately from `PROTOCOL_VERSION` (the wire-frame schema).
- **Event ack/error handshake replaces silent-drop on plugin events.** Each plugin-emitted event (subject announcement, relation assertion, custody state report, plus their retract/withdraw counterparts) now awaits an `event_ack` (success) or an `Error` frame (rejection) per event `cid`. The wire-side announcer/reporter trait implementations surface the same `Result<(), ReportError>` to the trait caller as in-process plugins receive — a steward-side rejection becomes the caller's `Err`, not a silently dropped log line. Until a structured wire error taxonomy lands on the plugin↔steward surface, non-fatal `Error` responses map to `ReportError::Invalid` carrying the wire message; fatal ones map to `ReportError::ShuttingDown`.
- **Admin verbs over the wire.** Plugins admitted at admin trust class can now invoke `SubjectAdmin::forced_retract_addressing`, `SubjectAdmin::merge`, `SubjectAdmin::split`, `RelationAdmin::forced_retract_claim`, `RelationAdmin::suppress`, and `RelationAdmin::unsuppress` over the wire transport with the same call shape as in-process admission. Each request has a paired `*_response` frame; failures collapse to `Error`. The steward enforces the admin capability bit server-side; plugins lacking it receive a non-fatal `Error` frame ("admin capability not granted").

### Added — persistence
- **Durable happenings cursor.** New `happenings_log` table (migration 002) stores every emitted happening with a monotonic `seq`, the variant tag, the full happening as opaque JSON, and the wall-clock timestamp. `HappeningBus::emit_durable` writes through to the table inside the same transaction that mutates the originating store and seeds its in-memory cursor counter from `MAX(seq)` at boot so seqs continue to grow across restart. `PersistenceStore` gains `record_happening`, `load_happenings_since(cursor, limit)`, and `load_max_happening_seq` methods on both `SqlitePersistenceStore` and the in-memory mock.
- **Steward instance identity.** New `meta` key/value table (migration 003) seeded at first migration with a UUIDv4 `instance_id`, persisted forever. The instance ID anchors per-deployment unlinkability for claimant tokens: identical plugin name+version on two different steward installations produces two different tokens because the instance IDs differ. `PersistenceStore::load_instance_id` exposes the value; `crate::persistence::meta_keys::INSTANCE_ID` publishes the canonical key name.
- **`SqlitePersistenceStore` for subject identity.** SQLite-backed implementation of the subject-registry write path with `subjects_table` mirroring (canonical id, subject_type, addressings, alias links, lifecycle timestamps), append-only `claim_log` per claim (one row per addressing/relation announcement and retract with claimant + timestamp), and an alias-record table threaded with the merge/split primitives. Records are exposed via `PersistedSubject`, `PersistedAddressing`, `PersistedAlias`, `PersistedHappening` types. The in-memory `MemoryPersistenceStore` mock mirrors the trait surface so tests can substitute it.

### Added — trust
- **Canonical TOML signing payload.** Plugin manifest signing now signs a deterministic re-serialisation of the manifest TOML rather than the raw on-disk bytes. The canonicaliser (`evo_trust::canonicalise`) emits tables in lexicographic key order, expands inline tables to standard `[table.path]` form, normalises strings to basic `"..."` form with `\u`-escaped non-printables, and writes LF line endings with no BOM and exactly one trailing newline. Two manifests that round-trip to structurally equal `toml::Value`s produce identical canonical bytes regardless of the on-disk formatting. Signatures survive routine tooling (re-pack, re-format, editor save) that does not preserve byte equivalence. `signing_message` is the only blessed path; raw bytes are not signed under any code path. `evo_trust::TrustError::CanonicalisationFailed` covers parse failures and unrepresentable values (e.g. non-finite floats).

### Added — admission
- **Factory plugins refused at admission.** Manifests with `kind.instance = "factory"` are now rejected at every `admit_*` entry point with `StewardError::Admission` rather than silently skipped at the discovery layer. Closes the dual-surface gap where directory-scan admission produced a `tracing::warn!` while every other admit path quietly accepted the manifest. `validation::reject_factory_for_v0` is the single source of truth.
- **Manifest-derived enforcement of `request_types` and `response_budget_ms`.** The router now refuses requests whose `request_type` is not in the manifest's declared `capabilities.respondent.request_types`, returning a `Dispatch` error rather than dispatching to the plugin. The manifest's `response_budget_ms` is applied as a default deadline on requests that arrive without one. `EnforcementPolicy::from_manifest` materialises both fields onto `PluginEntry` at admission time so dispatch reads them without re-parsing. Five additional manifest fields (`restart_budget`, `custody_failure_mode`, `course_correction_budget_ms`, `max_instances`, `instance_ttl_seconds`) remain declared-only and enforced by future subsystems.
- **`admission/validation.rs` split.** First slice of the admission file carve-up. The three pre-admission helpers (`check_manifest_prerequisites`, `check_admin_trust`, `reject_factory_for_v0`) move to a dedicated submodule with their rationale documentation; admission.rs callers reference them as `validation::*`. Centralising them gives "what does admission reject?" a single answerable site. The remaining four planned carves (spawn / lifecycle / erasure / dispatch) are deferred.

### Added — internal architecture
- **`StewardState` handle bag.** Immutable `Arc`-shared bag of store handles (`catalogue`, `subjects`, `relations`, `custody`, `bus`, `admin`, `persistence`, `claimant_issuer`) constructed via `StewardState::builder`. The bag is `Send + Sync`, cloned freely, and adds no locking of its own — each contained store owns its own synchronisation. The dispatch layer, the server, and plugin routing share one bag. The previous `with_*` constructor matrix on `AdmissionEngine` is replaced by a single `AdmissionEngine::new(state, plugin_data_root, trust, security)` taking the bag.
- **`PluginRouter` extracted from `AdmissionEngine`.** Per-request routing uses a finer-grained synchronisation primitive than the engine mutex. The router owns the routing table; admitted entries flow from admission to the router; lookups use the read-clone-drop pattern so concurrent requests on different shelves run truly in parallel rather than serialising on the engine lock. Loom and proptest tests pin the lock discipline.
- **Staged shutdown with global deadline.** Replaces the per-plugin serial 5s timeout with a four-stage drain: stop accepting new client connections; drain custody (notify wardens, bounded wait); unload plugins in parallel under a global deadline (default 10s, then SIGKILL holdouts); flush persistence and exit. `ShutdownConfig` and `ShutdownReport` publish the contract.
- **`ClaimantTokenIssuer` infrastructure.** Mints and caches `ClaimantToken`s for the steward's admitted plugins. Token = base64-urlsafe-no-pad(BLAKE3(plugin_name || 0x1F || instance_id)\[..16\]). Cache is read-locked on the hot path; cache miss takes the write lock with a re-check guard against the read-then-write race. One issuer is shared by every wire-emission site; drift between code paths producing different tokens for the same plugin is a code-review-rejected pattern. `evo` crate gains `blake3 = "1.5"` as a direct dependency.

### Changed
- **`SubjectQueryResult` enum is `#[non_exhaustive]`.** Future variants land without breaking source compatibility for consumers with a catch-all match arm. Existing `Found`, `Aliased`, `NotFound` are unchanged.
- **`TrustClass` enum is `#[non_exhaustive]`.** Same reasoning — future trust classes can be added without source-breaking consumers.
- **Public engineering docs and source rustdoc carry no out-of-tree citations.** Vendor-facing `docs/engineering/CLIENT_API.md`, `HAPPENINGS.md`, `SCHEMAS.md`, plus all crate rustdoc, SQL migrations, integration-test assertion messages, and `Cargo.toml` comments are descriptive: they state what the framework requires and how it behaves, without referring to artefacts that live outside the repository. Verified by an end-to-end audit.

### Added — testing and tooling
- **Loom and property tests pinning router lock discipline.** Loom tests exercise the router's read-clone-drop sequence under cooperative scheduling; proptest covers the `WireClient` pending-map pattern. Both run on a separate workspace member to keep loom's `cfg(loom)` rustflag scoped.
- **End-to-end tests for cursor and capabilities surfaces.** New integration tests cover the replay-then-live transition with `since`, the `current_seq` snapshot pin, the `describe_capabilities` response shape, and the privacy invariant on every wire emission of a custody event.
- **Phase 3 commit 2 of 2 (capabilities): subject merge, subject split, per-edge relation suppression and unsuppression for administration plugins.** Phase 3's six numbered correction-primitive gaps now all resolve to IMPLEMENTED. The four remaining administration capabilities land on top of commit 1's foundation. SDK contract: `SubjectAdmin` trait extends with `merge(target_a, target_b, reason) -> MergeOutcome` and `split(source, partitions, strategy, reason) -> Vec<SplitOutcome>`; `RelationAdmin` trait extends with `suppress(source, predicate, target, reason)` and `unsuppress(source, predicate, target)`. All four are object-safe via `Pin<Box<dyn Future<Output = Result<..., ReportError>> + Send + '_>>` matching the existing forced-retract methods; merge and split return typed payloads carrying the new canonical IDs because callers need them to address the resulting subjects. New SDK data types: `AliasRecord { kind: AliasKind, new_ids: Vec<String>, admin_plugin, at, reason }` with `AliasKind { Merged, Split }`; `SplitRelationStrategy { ToBoth, ToFirst, Explicit }` (Copy); `ExplicitRelationAssignment { source, predicate, target, target_new_ids }` and `ResolvedSplitAssignment` (post-canonicalisation mirror) for the explicit-strategy path; `SuppressOutcome { NewlySuppressed | AlreadySuppressed | NotFound }` and `UnsuppressOutcome { Unsuppressed | NotSuppressed | NotFound }` distinguish silent no-ops from visibility transitions. Storage primitives stay pure: `SubjectRegistry::merge_aliases(target_a, target_b, admin_plugin, reason)` retires both source IDs as alias records of kind `Merged` and produces a new canonical ID; refuses cross-type and self-merges at the storage layer. `SubjectRegistry::split_subject(source, partitions, admin_plugin, reason)` retires the source ID with a single alias record of kind `Split` and produces N >= 2 new IDs in partition order; refuses partitions that do not cover the source's addressings exactly (no overlap, no missing addressing). `SubjectRegistry::describe_alias(retired_id) -> Option<AliasRecord>` is the explicit interface; `describe(retired_id)` returns `None` because aliases are NOT transparently followed: consumers holding a stale canonical ID receive an explicit alias signal they can act on rather than a silent redirect to a subject whose meaning has changed. `RelationGraph::suppress / ::unsuppress / ::is_suppressed` implement per-edge suppression by index cleanliness: a suppressed edge is removed from the forward and inverse indices while suppressed and reinstated on unsuppress, so neighbour queries, walks, `forward_count`, and `inverse_count` silently skip suppressed edges without per-call filtering. `RelationGraph::rewrite_subject_to(old_id, new_id) -> Vec<RelationKey>` re-points every triple naming the old ID to the new ID, collapsing duplicates by claim-set union (the surviving record's provenance set absorbs the disappearing record's claims). `RelationGraph::split_relations(old_id, new_ids, strategy, explicit_assignments)` distributes triples across the new IDs per `SplitRelationStrategy`; for `Explicit`, unmatched triples fall through to `ToBoth` and surface as ambiguous events. Suppression markers transfer to the new records on both rewrite paths. Wiring: `RegistrySubjectAdmin::merge` resolves both targets (refuses with `Invalid` on unresolvable), calls `merge_aliases`, emits `Happening::SubjectMerged` BEFORE the relation-graph rewrite cascade so subscribers see the identity transition before any post-rewrite happenings, then calls `rewrite_subject_to` twice (once per source ID); records `AdminLogEntry { kind: SubjectMerge, target_subject: new_id, additional_subjects: vec![source_a, source_b], ...... }`. `RegistrySubjectAdmin::split` resolves source and explicit assignments BEFORE the registry split (after the split, addressings re-point to the new IDs and would not match pre-split graph triples; unresolvable assignments are silently filter-mapped to keep the storage layer NotFound-silent), calls `split_subject`, emits `Happening::SubjectSplit` BEFORE the relation-graph distribution, then calls `split_relations` and emits one `Happening::RelationSplitAmbiguous` per ambiguous edge; records `AdminLogEntry { kind: SubjectSplit, target_subject: source_id, additional_subjects: new_ids, ...... }`. `RegistryRelationAdmin::suppress` / `::unsuppress` emit `Happening::RelationSuppressed` / `RelationUnsuppressed` only on visibility-changing transitions (re-suppressing already-suppressed and unsuppressing not-suppressed are silent no-ops); record `AdminLogEntry` with the matching `AdminLogKind`. The self-plugin targeting check on commit 1's cross-plugin retract methods does not apply to merge / split / suppress / unsuppress because those methods carry no `target_plugin` parameter. Five new `Happening` variants (`SubjectMerged`, `SubjectSplit`, `RelationSuppressed`, `RelationUnsuppressed`, `RelationSplitAmbiguous`) ride on the existing `#[non_exhaustive]` `Happening` enum; matching `HappeningWire` variants flow onto the `subscribe_happenings` stream with snake_case type tags (`subject_merged`, `subject_split`, `relation_suppressed`, `relation_unsuppressed`, `relation_split_ambiguous`) and `at_ms: u64`; the exhaustive `From<Happening>` match continues to guard lockstep drift. Four new `AdminLogKind` variants (`SubjectMerge`, `SubjectSplit`, `RelationSuppress`, `RelationUnsuppress`) extend the existing two; `AdminLogEntry`'s optional `target_subject` and `additional_subjects` fields carry the merge / split payloads without schema change. `crates/evo-example-admin` extends with four new request-type constants (`REQ_MERGE`, `REQ_SPLIT`, `REQ_SUPPRESS`, `REQ_UNSUPPRESS`) routing to `admin.subject.merge`, `admin.subject.split`, `admin.relation.suppress`, `admin.relation.unsuppress`; four request body types (`AdminMergeRequest`, `AdminSplitRequest`, `AdminSuppressRequest`, `AdminUnsuppressRequest`) with two snake_case mirror payload types (`SplitStrategyPayload`, `ExplicitRelationAssignmentPayload`); four new dispatch arms in `handle_request`; `describe()` advertises all six request types; manifest `request_types` extended. Public docs flipped from aspirational to live: `SUBJECTS.md` section 6.3 gains an enforcement-status paragraph after the operations table; section 10.4 gains a Status block on the storage primitives, cascade ordering, audit-ledger entries, and `describe_alias` interface; section 12 second paragraph rewritten so equivalence corrections / cross-plugin retract / merge / split all read as live (only subject-type correction remains forthcoming); section 14 `SubjectMerged` and `SubjectSplit` rows describe payload fields and pin cascade ordering. `RELATIONS.md` gains a new section 4.5 (Suppression Marker), three new rows in the section 5.3 operations table (`suppress`, `unsuppress`, `is_suppressed`), a new section 6.6 (Suppressed Relations); section 8.1 (Merge) and section 8.2 (Split) gain Status blocks pinning the live state; section 9 second paragraph rewritten so cross-plugin retract and per-edge suppression both read as live; section 12 happenings table extended with `RelationSuppressed` / `RelationUnsuppressed` rows and the `RelationSplitAmbiguous` row updated with payload fields and cascade-ordering pin. `CATALOGUE.md` is unchanged: the originally-planned standard administration-rack vocabulary is reclassified OUT OF SCOPE per the gap Decision (a normative framework rack would prematurely constrain distribution choice; the framework primitives are sufficient for any distribution to define its own admin shelf shapes). The cascade-ordering, NotFound-silent storage, object-safe callback, and merge-and-split-as-new-canonical-ID properties exposed by these primitives are now realised by code rather than aspirational. Test inventory: ten new wiring-layer tests in `context.rs` (admin_merge happy path / unresolvable / rewrites graph; admin_split happy path / explicit-with-unmatched / unresolvable; admin_suppress happy path / idempotent; admin_unsuppress happy path / not-suppressed); five new round-trip unit tests in `crates/evo-example-admin/src/lib.rs`; four new end-to-end integration tests in `crates/evo-example-admin/tests/in_process.rs` (`admin_merge_collapses_two_tracks`, `admin_split_creates_new_subjects`, `admin_suppress_hides_relation`, `admin_unsuppress_restores_relation`). Storage-primitive tests for merge_aliases / split_subject / describe_alias / suppress / unsuppress / is_suppressed / rewrite_subject_to / split_relations land alongside their respective primitives in `subjects.rs` and `relations.rs`. The compile-time exhaustiveness of `From<Happening> for HappeningWire` continues to guard against domain-vs-wire drift on the new variants.
- **Phase 3 commit 1 of 2 (foundation): admission gate and forced-retract primitives for administration plugins.** Gap stays OPEN pending commit 2; this commit lands the shape (admin manifest flag + admission-time trust-class gate + `LoadContext` callback discipline + `AdminLedger` audit surface) and the two forced-retract primitives that can reach the registry and graph from within that shape. Commit 2 (merge / split / suppress / unsuppress; administration-rack vocabulary; aspirational SUBJECTS §10 / RELATIONS §4.2 flipped to live) lands next. New SDK traits `SubjectAdmin` and `RelationAdmin` in `crates/evo-plugin-sdk/src/contract/context.rs` carry `forced_retract_addressing` and `forced_retract_claim` respectively; object-safe via `Pin<Box<dyn Future<Output = Result<(), ReportError>> + Send + '_>>` because admin callbacks are stored behind `Arc<dyn Trait>`. `LoadContext` gains `subject_admin: Option<Arc<dyn SubjectAdmin>>` and `relation_admin: Option<Arc<dyn RelationAdmin>>`; both populated (non-None) only for plugins whose manifest declares `capabilities.admin = true` AND whose effective trust class passes the admission gate. `Manifest::Capabilities` gains `admin: bool` (serde default `false`). New `evo_trust::ADMIN_MINIMUM_TRUST = TrustClass::Privileged` constant publishes the gate floor; Platform and Privileged admin manifests admit, Standard / Unprivileged / Sandbox admin manifests refuse with a new `StewardError::AdminTrustTooLow { plugin_name, effective, minimum }`. The check runs at every admit entry point via `check_admin_trust(&manifest)?`, after `manifest.validate()?` and `check_manifest_prerequisites(&manifest)?` and after any on-disk `degrade_trust` pass so the gate sees the effective class. Storage primitives `SubjectRegistry::forced_retract_addressing` and `RelationGraph::forced_retract_claim` stay pure and return typed outcomes (`ForcedRetractAddressingOutcome { AddressingRemoved { canonical_id } | SubjectForgotten { canonical_id, subject_type } | NotFound }` and `ForcedRetractClaimOutcome { ClaimRemoved | RelationForgotten | NotFound }`); `NotFound` is silent (returned, not errored) so admin tooling can sweep idempotently. New `RegistrySubjectAdmin` and `RegistryRelationAdmin` wiring structs in `context.rs` implement the SDK traits: refuse self-plugin targeting with `ReportError::Invalid`, emit the admin happening BEFORE any cascade happenings (ordering load-bearing), name the admin plugin as `retracting_plugin` on admin-caused `RelationForgotten`, and record every privileged action into a new `crate::admin::AdminLedger` (`Mutex<Vec<AdminLogEntry>>`; entries captured with admin plugin, target plugin, target subject/addressing/relation, reason, timestamp). Two new `Happening` variants (`SubjectAddressingForcedRetract`, `RelationClaimForcedRetract`) ride on the existing `#[non_exhaustive]` enum and flow onto the `op: "subscribe_happenings"` stream via matching `HappeningWire` variants with type tags `subject_addressing_forced_retract` / `relation_claim_forced_retract` and snake_case payload fields. The exhaustive `From<Happening> for HappeningWire` match inside `server.rs` continues to guard lockstep between the domain enum and the wire type. `AdmissionEngine` gains an `admin_ledger: Arc<AdminLedger>` field (initialised in the `Default` impl and all four `with_*` shared-store constructors), a public `admin_ledger()` accessor, and `build_load_context` takes the ledger as a 7th parameter and constructs the admin Arcs conditionally on `manifest.capabilities.admin`. The test-only `wire_client.rs::test_load_context` helper populates both admin fields as `None`. New `crates/evo-example-admin` workspace member is the reference administration plugin: ships a manifest declaring `capabilities.admin = true` at `trust.class = privileged` targeting the `administration.subjects` shelf; `AdminExamplePlugin` unwraps both admin callbacks at load (fails `Permanent` if either is `None`); `handle_request` dispatches `admin.subject.retract_addressing` (JSON body `AdminRetractAddressingRequest { target_plugin, scheme, value, reason }`) to `SubjectAdmin::forced_retract_addressing` and `admin.relation.retract_claim` (JSON body `AdminRetractClaimRequest { target_plugin, source, predicate, target, reason }`) to `RelationAdmin::forced_retract_claim`. Forty-four new tests pin the behaviour end-to-end: 3 in `manifest.rs` (admin flag parsing), 4 in `subjects.rs` (forced-retract outcome + cascade), 4 in `relations.rs` (forced-retract outcome + cascade + preservation), 5 in the new `admin.rs` module (ledger record / filter / count / serialisation), 2 in `server.rs` (From<Happening> conversion and JSON shape for both variants), 9 in `context.rs` (happy path + admin identity + cascade on last addressing + ordering + self-plugin refusal + NotFound silent + claim retract happy path + claim cascade with admin-as-retractor + claim self-plugin refusal), 7 in `admission.rs` (admin gate at Platform / Privileged / Standard / Sandbox, non-admin at Sandbox control, `build_load_context` admin-Arc population on both sides), 5 in `evo-example-admin` internal tests, 5 in the `in_process.rs` integration tests (cross-plugin addressing removal, cross-plugin claim removal, admission refused without admin capability, admission at Platform trust, admission refused at Standard trust).
- **Phase 3: Dangling relation GC on subject forget.** Storage
 primitives report structured retract outcomes:
 `SubjectRegistry::retract` returns `Result<SubjectRetractOutcome,
 StewardError>` with variants `AddressingRemoved` and
 `SubjectForgotten { canonical_id, subject_type }`;
 `RelationGraph::retract` returns `Result<RelationRetractOutcome,
 StewardError>` with variants `ClaimRemoved` and `RelationForgotten`.
 New `RelationGraph::forget_all_touching(subject_id) ->
 Vec<RelationKey>` bulk-remove primitive is the subject-forget
 cascade: it removes every edge naming the subject as source or
 target, cleans both forward and inverse indices, and returns the
 removed keys for the wiring layer to emit happenings from. Cascade
 overrides the multi-claimant model per `RELATIONS.md` §8.3: edges
 are removed irrespective of remaining claimants, because a
 surviving edge whose endpoint was just forgotten would violate the
 registry-subject existence invariant. `RegistrySubjectAnnouncer`
 widens from a 3-arg to a 5-arg constructor `(registry, graph,
 catalogue, bus, plugin_name)`, now parallel in shape to
 `RegistryRelationAnnouncer::new`. On `SubjectForgotten` the
 announcer emits ordered happenings: `Happening::SubjectForgotten`
 first, then one `Happening::RelationForgotten` per cascaded edge
 with `reason = SubjectCascade { forgotten_subject }`. Ordering is
 load-bearing so subscribers cleaning up auxiliary state see the
 subject event before the edge events naming it.
 `RegistryRelationAnnouncer::retract` emits
 `Happening::RelationForgotten` with `reason = ClaimsRetracted {
 retracting_plugin }` when the graph reports `RelationForgotten`
 (last claimant gone). Both reasons land together in this commit;
 scope explicitly does not fragment the variant across commits.
 New `RelationForgottenReason` enum (`ClaimsRetracted`,
 `SubjectCascade`) serialises as an internally-tagged
 `{"kind": "..."}` nested JSON object. `HappeningWire` carries both
 new variants; the exhaustive `From<Happening>` match continues to
 guard lockstep drift. `AdmissionEngine::build_load_context` extends
 its `RegistrySubjectAnnouncer::new` call with `Arc::clone(&graph)`
 and `Arc::clone(&bus)`; `wire_client.rs::test_load_context` extends
 symmetrically. Docs: `SUBJECTS.md` §7.5 rewritten for the
 structured cascade, §14 `SubjectForgotten` entry updated;
 `RELATIONS.md` §8.3 rewritten for cascade-overrides-multi-claimant
 contract and ordering, §12 `RelationForgotten` entry names both
 reasons. Twenty new tests: two in `subjects.rs`, ten in
 `relations.rs`, eight in `context.rs` (cascade wiring, ordering,
 both-endpoint-roles, last-claimant emission, positive-control
 no-emission cases), six in `server.rs` (wire From-conversion and
 JSON shape for both reasons). Five existing retract tests
 updated to the new return types and to the 5-arg announcer
 constructor.
- **Phase 3: subject
 and relation grammar validation**: four gap closures landed in one commit
 because they share the catalogue-machinery touchpoint and the
 test-fixture surface. gains a top-level `[[subjects]]` declaration
 in the catalogue TOML with a name / description schema, an
 announce-time refusal of undeclared subject types via
 `RegistrySubjectAnnouncer` (3-arg constructor taking the catalogue
 Arc), and a catalogue-load cross-reference that requires every
 non-wildcard type name in a predicate's `source_type` / `target_type`
 to resolve to a declared subject type. type-constraint half
 closes in the same landing:
 `RegistryRelationAnnouncer::assert` now checks
 `predicate.source_type.accepts(source_record.subject_type)` and the
 parallel target-side predicate after subject resolution, refusing
 `Invalid` on mismatch. enforces inverse-predicate symmetry at
 catalogue load (four-rule check: declared, swapped source type,
 swapped target type, pointing back). surfaces cardinality
 violations as warn logs and a new `Happening::RelationCardinalityViolation`
 variant with a `CardinalityViolationSide { Source, Target }` companion
 enum; the storage layer stays permissive per `RELATIONS.md` §7.1, so
 the violating assert succeeds and consumers reconcile. New
 `RelationGraph::forward_count` and `inverse_count` helpers added for
 O(1) side-count lookups. `RegistryRelationAnnouncer` gains a
 `HappeningBus` Arc (5-arg constructor) threaded through
 `AdmissionEngine::build_load_context` and all four admit entry
 points. `server.rs` gains a matching
 `HappeningWire::RelationCardinalityViolation` variant (type tag
 `relation_cardinality_violation`, snake_case `side` / `declared`,
 numeric `observed_count`, `at_ms`) so existing
 `op: "subscribe_happenings"` subscribers receive the events
 automatically. Nineteen new unit tests across `catalogue.rs`,
 `context.rs`, and `server.rs` pin every behavioural change; thirteen
 existing tests updated to declare subjects in their fixture
 catalogues and to the new constructor signatures. DC-2 (the earlier
 CATALOGUE-vs-code contradiction around cardinality warnings) is now
 fully resolved: the spec text and the behaviour match.
- **Phase 3 opening**: landing commit for the Phase 3 design pass
 on steward persistence. No code lands in this commit; the
 design is specified and every engineering doc that previously made
 claims about on-disk state layout is updated atomically to match, so
 no point in the commit history shows docs disagreeing about where
 state lives. `docs/engineering/PERSISTENCE.md` (new, 19 sections):
 authoritative engineering-layer contract for the steward's persistent
 state. Picks SQLite via `rusqlite` with the `bundled` feature (vendored
 C source, compiles on every MSRV target without a host SQLite), WAL
 journal mode with `synchronous=FULL`, foreign keys on with `CASCADE`,
 strict-mode schema, and numbered forward-only migrations. Ten tables:
 `subjects`, `subject_addressings`, `relations`, `relation_claimants`,
 `custodies`, `custody_state`, `claim_log`, `admin_log`,
 `plugin_trust_snapshot`, `schema_version`. Claim-log kinds enumerated
 (`subject_announce` / `subject_retract` / `subject_forgotten` /
 `relation_assert` / `relation_retract` / `relation_gc_cascade` /
 `custody_recorded` / `custody_released`); admin-log kinds enumerated
 (`retract` / `merge` / `split` / `suppress` / `unsuppress` /
 `trust_quarantine`). Typed IDs (`SubjectId`, `PluginName`, `Claimant`,
 `Predicate`, `SubjectType`) move into `evo-plugin-sdk::contract` so
 the SDK and the persistence layer share one vocabulary. Transaction
 guards that commit on `Ok` and roll back on drop; `deadpool-sqlite`
 connection pool with one writer and many readers. Fixture-based
 migration tests under `crates/evo/tests/fixtures/persistence/` with
 pre-built database files at each schema version paired with expected
 post-migration content; property tests via `proptest`; criterion
 benchmarks with a 20% regression gate. Corruption quarantine
 procedure: on `PRAGMA integrity_check` failure, rename-aside the
 database with a timestamped diagnostic bundle and refuse to start
 rather than attempt automatic repair. Automatic plugin-trust
 re-verification on startup via the `plugin_trust_snapshot` table;
 revoked keys produce `subject_addressings` and `relation_claimants`
 rows marked with `quarantined_by` and `quarantined_at_ms` columns,
 subjects whose remaining live claimants are all quarantined get
 `forgotten_at_ms` set, an `admin_log` entry with
 `kind = 'trust_quarantine'` is appended, and a
 `PluginTrustQuarantined` happening is emitted. Reversible admin
 primitives (retract, merge, split, suppress, unsuppress) tracked via
 `admin_log.reverses_admin_id`. Performance targets: subject announce
 5ms p50, startup replay 1000 subjects 100ms p50, 10000 subjects 1s
 p50, bench regression gate at 20%. Permissions: mode `0700` on
 `/var/lib/evo/state/` and `0600` on files within, ownership is the
 steward's **effective UID** at runtime; the framework has no opinion
 on the concrete user name (`evo`, `volumio`, `DynamicUser=`, `root`
 for dev, or anything else the distribution picks at install time
 per `PLUGIN_PACKAGING.md` section 5). `BOUNDARY.md` section 6
 ("Packaging") is the thick line for which side picks the service
 user; the framework observes only modes + effective UID.
 `docs/engineering/PLUGIN_PACKAGING.md` section 3 filesystem tree
 rewritten: the per-store subdirectories `/var/lib/evo/state/subjects/`
 and `/var/lib/evo/state/relations/` are replaced with a single
 `/var/lib/evo/state/evo.db` plus its `-wal` and `-shm` sidecars; new
 bullet in the "key split" paragraph describing the state directory,
 its permissions, and the effective-UID ownership model, cross-
 referencing `PERSISTENCE.md` section 6.2 and the install-time service
 user in section 5 of this document. `docs/engineering/SUBJECTS.md`
 section 13.2 ("Location") rewritten from the stale
 `/var/lib/evo/subjects/` path (which never matched
 `PLUGIN_PACKAGING.md`'s `/var/lib/evo/state/subjects/`) to a redirect:
 the registry is persisted in `/var/lib/evo/state/evo.db` with the
 full contract in `PERSISTENCE.md`, and implementation is tracked by
 gap Phase 3. `docs/engineering/RELATIONS.md` section 11.2
 ("Location") rewritten from the stale `/var/lib/evo/relations/` path
 to the same redirect. `docs/engineering/CUSTODY.md` section 11.1
 ("Persistence") rewritten as a concrete statement: the ledger is
 persisted alongside subject and relation state in
 `/var/lib/evo/state/evo.db`, write-through on every `record_custody`
 / `record_state` / `release_custody`, rehydrated from the database
 on startup. The design is steward-owned with write-through,
 and the `STEWARD.md` section 12.3 cross-reference (which pointed at
 the deferred discussion) is dropped. `docs/engineering/BOUNDARY.md`
 section 9 filesystem footprint table: the single
 `/var/lib/evo/ | Steward (once persistence lands) | Steward state.
 Empty today.` row expanded into two rows, one for
 `/var/lib/evo/state/` naming the SQLite database explicitly
 (`evo.db` plus WAL sidecars, mode 0700/0600, steward's effective
 UID, cross-reference to `PERSISTENCE.md`) and one for
 `/var/lib/evo/plugins/` naming the operator-installed bundle
 location (cross-reference to `PLUGIN_PACKAGING.md` section 3).
 `docs/engineering/BOUNDARY.md` section 12 "Open Questions" table:
 the "Persistence boundary" row changed from "Pending. CUSTODY.md
 section 11.1, STEWARD.md section 12.3, and the subject/relation
 persistence discussions converge." to "Design settled in
 PERSISTENCE.md. Implementation tracked by gap, Phase 3." -
 reflects that the design pass of is closed even though the code
 pass is ongoing. `docs/engineering/CONFIG.md` new section 5.5
 ("Upgrades and Downgrades"): four operator-facing bullets covering
 forward migrations running automatically on start, the hard-fail
 behaviour when an older steward meets a newer database, the
 no-downgrade rule (applies to all version boundaries; restore from
 backup is the only supported path), and the pre-upgrade backup
 procedure (copy evo.db + wal + shm together, or use SQLite's
 online backup API via `rusqlite`'s `Connection::backup`). This
 closes the forward-reference promise in `PERSISTENCE.md` section
 8.4 that the no-downgrade rule would be stated explicitly for
 operators to find before they hit it. `docs/engineering/CONFIG.md`
 section 7 "Future Directions": the "Persistent state directory"
 bullet is removed (the question is no longer a deferred future
 direction; PERSISTENCE.md section 6.1 fixes the path) and replaced
 with a closing paragraph stating the path is deliberately not
 configurable at the steward level, cross-referencing PERSISTENCE.md
 and noting that a distribution wanting a different location does
 so via bind mount or symlink at the OS layer rather than through
 a steward config knob. Follow-up (not in this commit): SUBJECTS.md
 section 13.3/13.4/13.5 (durability, migration, budget) and section
 16 ("Backing store format" as an open question), RELATIONS.md
 section 11.3/11.4/11.5 (same three), and STEWARD.md section 12.3
 (persistence deferred) carry text that is now redundant with
 PERSISTENCE.md; they are left unchanged here because they are not
 contradictory, only verbose, and will be cleaned up when the
 implementation commits for land and the verbosity becomes
 visibly stale. Gap stays OPEN: design settled, code not yet
 landed.
- **Phase 3 Predicate existence validation at assertion**: gap RESOLVED (IMPLEMENTED predicate-existence half + OUT OF SCOPE
 type-constraint half, which awaits subject-type grounding). `RegistryRelationAnnouncer` in
 `crates/evo/src/context.rs` now holds an `Arc<Catalogue>` and
 validates every assertion and retraction's predicate name against
 `Catalogue::find_predicate` before touching the subject registry or
 the relation graph; undeclared predicates are refused with
 `ReportError::Invalid` naming the predicate. The check is applied
 symmetrically to retract (rationale: an undeclared predicate on
 retract is a caller bug against a stale or wrong catalogue; uniform
 refusal keeps the check in one place and the error surface
 consistent). The storage primitive `RelationGraph` stays permissive
 (accepts any non-empty predicate string); enforcement belongs at the
 wiring layer where the catalogue is in hand. `AdmissionEngine`'s
 five admit entry points (`admit_singleton_respondent`,
 `admit_singleton_warden`, `admit_out_of_process_respondent`,
 `admit_out_of_process_warden`, `admit_out_of_process_from_directory`)
 widen from `catalogue: &Catalogue` to `catalogue: &Arc<Catalogue>`
 so the steward shares one catalogue handle across every admitted
 plugin's announcer without cloning the catalogue body.
 `build_load_context` takes an `Arc<Catalogue>` parameter and hands
 a clone to `RegistryRelationAnnouncer::new`.
 `plugin_discovery::discover_and_admit` widens to `&Arc<Catalogue>`.
 `main.rs` wraps the loaded catalogue in `Arc::new` once at startup.
 `crates/evo/src/relations.rs` module doc "What's deferred" bullet
 rewritten from the old "in v0 the graph accepts any predicate"
 language to a two-half scope split: existence enforced at the
 wiring layer per, type-constraint deferred until lands
 subject-type validation. `docs/engineering/RELATIONS.md` section
 3.5 (Type Constraints) gains an **Enforcement status** paragraph
 distinguishing the live predicate-existence check from the
 aspirational type-constraint invariant; section 4.1 (Shape of an
 Assertion) gains a paragraph documenting the predicate-existence
 refusal and its symmetric application to retract; section 7.3
 (Type Violations) gains a Status note pointing at 3.5 for the
 split. Tests: three new unit tests in `context.rs`
 (`registry_relation_announcer_rejects_undeclared_predicate`,
 `registry_relation_announcer_accepts_declared_predicate`,
 `registry_relation_announcer_retract_rejects_undeclared_predicate`)
 plus a `test_catalogue_with_predicates` helper; three existing
 announcer tests refitted to thread a catalogue Arc through the
 constructor. `test_catalogue` in `admission.rs` gains an `album_of`
 predicate declaration so the existing
 `plugin_relation_assertions_reach_the_graph` test exercises the
 now-enforced happy path. Five example-crate test helpers
 (`crates/evo-example-echo/tests/{discovery,from_directory,out_of_process}.rs`,
 `crates/evo-example-warden/tests/{from_directory,out_of_process}.rs`)
 change their `test_catalogue` return type from `Catalogue` to
 `Arc<Catalogue>`; call sites pass `&catalogue` unchanged because
 `&arc` matches the new `&Arc<Catalogue>` admit signature directly.
 Verification: the standard gate (`cargo fmt --all -- --check`,
 `cargo clippy --workspace --all-targets --locked -- -D warnings`,
 `cargo test --workspace --all-targets --locked`,
 `cargo build --workspace --locked`) must pass. Gap transitions
 to RESOLVED; new Resolution Log entry appended; Phase 3
 execution-order block per-gap bullet for updated to Closed.
- **Phase 2 closure**: gap RESOLVED
 (IMPLEMENTED in-scope + OUT OF SCOPE out-of-scope); gap reconciled
 from PARTIAL to the same IMPLEMENTED + OUT OF SCOPE shape. Phase 2 is
 now closed: every numbered gap resolves
 to IMPLEMENTED or OUT OF SCOPE, and the PARTIAL label is gone from the
 project (it breached the project's own Standard rule "there is no
 third option"). The SDK and admission-side code for in-scope
 half (`Manifest::check_prerequisites`, `ManifestError::EvoVersionTooLow`
 / `OsFamilyMismatch`, `check_manifest_prerequisites(&manifest)?` in
 every admission entry point, thirteen combined tests) had already
 landed; the gap inventory and the framework-vs-distribution doc had
 not caught up. This entry records the reconciliation plus one code
 consistency fix. `crates/evo/src/admission.rs`: four admission
 paths (`admit_singleton_respondent`, `admit_singleton_warden`,
 `admit_out_of_process_respondent`, `admit_out_of_process_warden`)
 called `check_manifest_prerequisites(&manifest)?` after shelf lookup,
 shape check, and duplicate-shelf check; `admit_out_of_process_from_directory`
 correctly called it right after the manifest parse. Error precedence
 therefore varied by path when a manifest violated both prerequisites
 and shelf: from-directory surfaced the framework-version error,
 the other four surfaced the shelf error. Moved the call in the
 four affected paths to immediately after `manifest.validate()?`,
 before shelf lookup; "can this steward run this plugin at all" is
 a more fundamental gate than "is this shelf in the catalogue", so
 the fundamental gate fires first on every admission path.
 `docs/engineering/PLUGIN_PACKAGING.md` section 2: added a normative
 "Enforcement scope" subsection after the manifest schema. Two tables
 list the fields the evo-core steward enforces at admission (with the
 exact enforcement mechanism per field: name regex, contract-version
 equality, shelf-shape equality, kind-vs-capabilities consistency,
 trust-class key authorisation, `evo_min_version` semver check,
 `os_family` equality, transport-kind and transport-exec checks) and
 the fields that are distribution-owned (with the typical OS
 enforcement point per field: systemd `MemoryMax=` / `CPUQuota=` /
 `RestrictAddressFamilies=` / `ProtectSystem=` / `ReadWritePaths=`,
 cgroups v2, network and mount namespaces, LSM policy). A closing
 paragraph states core's position: the distribution-owned fields are
 contract text a plugin author declares and a distribution reads; a
 distribution may enforce them or leave them advisory depending on
 product posture, and deeper isolation (seccomp, capabilities, SELinux,
 Android sandbox) sits with the distribution too. Cross-references
 `BOUNDARY.md` section 6.2 for the broader line. the gap inventory
 Status OPEN -> RESOLVED; `On disk` and `Operator hits` rewritten
 to describe the implemented code path and the distribution split;
 `Decision` enumerates both halves (in-scope IMPLEMENTED: evo_min_version,
 os_family, with test counts; out-of-scope: the four distribution-owned
 fields with their typical enforcement mechanisms); `Notes` draws the
 parallel with and names the hypothetical future widening
 (steward orchestrating its own cgroups) as explicitly OUT OF SCOPE
 for v0.1.x. the gap inventory
 same IMPLEMENTED + OUT OF SCOPE enumeration, naming
 `AdmissionEngine::set_plugins_security` and the
 `admit_out_of_process_from_directory` spawn path as the IMPLEMENTED
 in-scope half, and seccomp / Linux capabilities / network namespaces
 / SELinux / AppArmor / Android sandbox / hypervisor isolation as the
 out-of-scope half. the project gap inventory Phased Execution Order, Phase 2 block:
 status `partial` -> `closed`; per-gap bullets for and
 updated to name the IMPLEMENTED-in-scope + OUT-OF-SCOPE-out-of-scope
 split; LE-1 sentence extended to name the Phase 7 slide path. New
 "Phase 2 closure" Resolution Log entry appended. Verification: the
 standard gate must pass; the existing thirteen related tests
 continue to pass unchanged after the call-site reorder.
- **Phase 2 second tightening (post-closure empirical closure)**:
 eleven items closed in a single commit; no gap re-opens.
 `evo-plugin-tool --degrade-trust` could not be disabled from the
 CLI because clap's default `SetTrue` action on a bool field with
 `default_value_t = true` is one-way, so the strict-trust path
 (`TrustOptions { degrade_trust: false }`) was unreachable from
 the tool even though the library supported it and was tested
 there - replaced with `--strict-trust` (off by default, opts in
 to refusal) on Verify and Install; call sites invert via
 `degrade_trust: !strict_trust`. Clap usage errors exited 2 by
 default, colliding with the documented trust/signature exit 2
 (PLUGIN_TOOL.md section 8) - `main` now uses `Cli::try_parse`
 and maps clap error kinds (DisplayHelp / DisplayVersion /
 DisplayHelpOnMissingArgumentOrSubcommand -> 0; everything else
 -> 1). Zip pack and extract silently dropped Unix mode, so a
 bundle packed as `.zip` and installed landed with `plugin.bin`
 at mode `0644` instead of `0755` and could not be executed at
 admission - `archive.rs` now reads mode on pack via
 `SimpleFileOptions::unix_permissions` and restores on extract
 via `std::fs::Permissions::from_mode` from the zip entry's
 `unix_mode`; `#[cfg(unix)]`-guarded with no-op non-Unix
 fallback. `install` was not atomic; `copy_dir_all(&bundle,
 &dest)` could leave a partial tree in a `search_root` on
 mid-copy I/O failure, violating PLUGIN_TOOL.md section 3 -
 replaced with a stage-and-rename pattern: copy to a hidden
 sibling `.<plugin.name>.installing.<pid>` first, `fs::rename`
 into `dest` after the copy succeeds. `install::chown_tree`
 wrapped `Command::status`'s `io::Error` with
 `anyhow::anyhow!`, losing the downcast pedigree so
 `exit_code::code_from_error` returned exit 1 instead of exit 3
 on chown launch failures - replaced with `.with_context(...)`
 which preserves the `io::Error` through the anyhow chain.
 Empirical coverage:
 `crates/evo-plugin-tool/tests/cli_integration.rs` (new) with 18
 tests driving the compiled binary via `std::process::Command`
 (`env!("CARGO_BIN_EXE_evo-plugin-tool")`), covering every
 documented exit code (0 / 1 / 2 / 3), the full sign-then-verify
 round-trip for happy and sad paths, all three archive formats
 with Unix mode preservation on the installed `plugin.bin`
 (including the previously-failing zip path), install from local
 directory, install rejection of unsigned bundles with an
 empty-search-root invariant asserted, the PLUGIN_TOOL.md
 section 2 archive-top-level-rename rule, the
 staging-directory-not-left-behind invariant on success, and the
 clap-error exit-code remapping for unknown subcommands and
 unknown flags. Deterministic ed25519 seeds (`[0xAA; 32]`,
 `[0xBB; 32]`) keep failures reproducible. `#![cfg(unix)]` -
 Primary targets in `BUILDING.md` section 3 are all Unix.
 `crates/evo-plugin-tool/tests/cli_smoke.rs` removed; its
 `--help` check is now part of the integration suite alongside
 `--version`, unknown-subcommand, and unknown-flag exit-code
 tests. Hygiene: `crates/evo-trust/src/lib.rs` module rustdoc
 rewritten to reflect the gap PARTIAL scope split (trust
 class decision in `evo-trust`; OS identity in
 `crates/evo/src/admission.rs` behind `[plugins.security]`;
 deeper sandboxing distribution-owned). URL install error wraps
 `archive::extract` with a contextual message so "downloaded
 URL did not contain a recognised plugin archive" is the
 operator-facing diagnostic rather than "unrecognised archive:
 /tmp/.../download". Pack `--format` help text corrected from
 `tar_gz, tar_xz, zip` (the Rust variant names) to `tar-gz,
 tar-xz, zip` (clap's kebab-case rendering, which is what the
 user actually types). `crates/evo-plugin-tool/Cargo.toml`
 gained a `[dev-dependencies]` block listing `ed25519-dalek`,
 `pkcs8` (with the `pem` feature), `tempfile`, `tar`, and
 `flate2`; binary-only crates do not expose `[dependencies]` to
 integration tests. the project gap inventory "Phase 2 (partial) - and
 "Resolution Log entry's outcome line and "Remaining:"
 sentence corrected - both still named as pending even
 though closed v1 in an earlier commit. New "Phase 2
 second tightening" Resolution Log entry appended.
- **`crates/evo-plugin-tool`:** first implementation of the `evo-plugin-tool`
 binary (`lint`, `sign`, `verify`, `pack`, `install`) as a thin CLI on
 `evo-plugin-sdk` and `evo_trust`, with archives per `PLUGIN_PACKAGING` §9,
 `install` URL cap (`--max-url-bytes`, default 256 MiB), optional `--chown`
 via `chown(1)` on Unix, and **exit codes** 0–4 from `exit_code` +
 `anyhow::Error::is` for trust / ureq / I/O. `uninstall` / `purge` remain
 Phase 5. engineering-side gap closed for v1; `PLUGIN_TOOL.md` status updated.
- **`docs/engineering/PLUGIN_TOOL.md`:** 
 `evo-plugin-tool` — v1 includes `lint` `sign` `verify` `pack` `install`
 (uninstall/purge stay Phase 5); promote/rename to `plugin.name` when
 the bundle top-level name differs; versatile `install` (path, stage,
 HTTP(S) URL) with required safety limits; optional `--chown`; `sign` /
 `verify` through `evo_trust` with `verify` defaults following the
 steward; archive formats per `PLUGIN_PACKAGING` §9; **exit codes** 0–4
 for CI/UI; default `pack` name with or without version; binary
 `/opt/evo/bin/evo-plugin-tool` beside `evo`. `README` and
 `PLUGIN_PACKAGING` §9 pointer; engineering-side gap **Decision: IMPLEMENT**
 (pending) with this doc as authority.
- **`PLUGIN_PACKAGING` §7 and §9** — installation: **Strategy A** (distribution
 / system installer places final paths and extra OS integration) vs
 **Strategy B** (upload to **`/var/lib/evo/plugin-stage/`**,
 **`evo-plugin-tool install`** unpacks, verifies, promotes to
 `plugins/<name>/`, must not leave partial trees in `search_roots`);
 `plugin-stage/` added to the **§3** tree (not a `search_root`); third-party
 table and `install` / archive text updated. §9 `pack` / `install`
 archive contract: **`.tar.gz` / `.tgz`**, **`.tar.xz` / `.txz`**, and
 **`.zip`** (same inner layout; default gzip’d tar; test matrix).
- **Deployment stages and signing (dev / test / prod):** Authoritative
 documentation is now **`BOUNDARY.md` section 6.2** (stage tables, two
 Mermaid flowcharts, admission-path summary, cross-references). The
 framework still exposes only `allow_unsigned` and trust paths, not a
 `stage` string. `CONFIG.md` §3.4 and `PLUGIN_PACKAGING` §5 admission
 point at §6.2; `CONFIG` sections 5.1 and 5.3 cross-link.
- **Optional per-trust-class OS identity:** `[plugins.security]`
 in `StewardConfig` with `enable`, per-class `uid` and `gid` maps;
 `PluginsSecurityConfig::uid_gid_for_class` and
 `AdmissionEngine::set_plugins_security`. On Unix, out-of-process
 plugin spawns use `setgid`/`setuid` when a mapping exists for the
 *effective* trust class after verification. Default remains one
 service identity for all plugins. Documented in `CONFIG.md`, `STEWARD.md`
 11.1, `SCHEMAS.md` 3.3, `PLUGIN_PACKAGING.md` §5 (admission vs optional
 OS), and the gap inventory.
- **Phase 2 tightening (post-closure)**: end-to-end
 coverage for `evo_trust::verify_out_of_process_bundle` in
 `crates/evo-trust/tests/verify.rs` (twelve tests: valid signature
 at declared class, key loaded from `trust_dir_etc`, name-prefix
 mismatch, class above key max with `degrade_trust = true`
 degrades and `= false` refuses, unrecognised signature,
 wrong-length `manifest.sig`, unsigned refused without
 `allow_unsigned`, unsigned admitted at `Sandbox` with
 `allow_unsigned`, revoked install digest, missing-revocations-file
 as empty set, install-digest formula pin). Deterministic signing
 seeds keep failures reproducible. Four trust-integration tests in
 `admission.rs` cover `AdmissionEngine::set_plugin_trust` wiring:
 skip-verification without trust, unsigned-refused, unsigned-accepted
 at Sandbox, and revocation-refused. `MissingOrBadSignature`
 thiserror format attribute fixed (the previous form duplicated its
 text because both `{}` and `{0}` resolved to the same argument).
 `KeySection`'s three advisory fields now carry `#[allow(dead_code)]`
 uniformly (only `fingerprint` carried it previously).
 `DEFAULT_DEGRADE_TRUST` public constant added paralleling
 `DEFAULT_TRUST_DIR_OPT`, `DEFAULT_TRUST_DIR_ETC`, and
 `DEFAULT_REVOCATIONS_PATH`. `config.rs` module-level schema snippet
 refreshed to list all `[plugins]` fields including the four added
 in Phase 2. `main.rs` redundant `Arc::clone` on the trust state
 replaced with a move. `STEWARD.md` section 11.1 config table
 extended with four rows for `trust_dir_opt`, `trust_dir_etc`,
 `revocations_path`, `degrade_trust`. `PLUGIN_PACKAGING.md` section
 4 install-digest description reconciled with code: the digest is
 `SHA-256(manifest || SHA-256(artefact))` i.e. the hash of the
 signed bytes, not `SHA-256(manifest || artefact)` which the text
 previously implied. `crates/evo-plugin-tool/` empty scaffold
 directory removed (no Cargo.toml, not a workspace member; a stray
 `mkdir` from an aborted start on gap; re-opens cleanly when is scheduled in Phase 5).
- **Phase 2 (in progress)**: `evo-trust` crate and steward wiring for
 `PLUGIN_PACKAGING.md` §5: install digest, ed25519 `manifest.sig`
 verification, PEM + `*.meta.toml` trust roots (`plugins.trust_dir_opt`,
 `plugins.trust_dir_etc`), digest revocations (`plugins.revocations_path`),
 `plugins.degrade_trust`, and `AdmissionEngine::set_plugin_trust` (the
 binary always loads trust; tests skip by default). Remaining Phase 2
 work: `evo-plugin-tool`, OS trust-class enforcement (gap
 manifest resource enforcement.
- **Phase 1 tightening (post-closure)**: end-to-end
 coverage for `plugin_discovery::discover_and_admit` in
 `crates/evo-example-echo/tests/discovery.rs` (staged layout, flat
 layout, dedup across roots, empty search_roots, missing search_root).
 These compose the walker with `admit_out_of_process_from_directory`
 and a real `echo-wire` binary, covering the specific code path the
 shipped `evo` binary runs at startup. `AdmissionEngine::with_data_root`
 builder-style setter chains with any `with_registry*` constructor so
 tests combining shared stores with a scratch data root no longer
 silently bind to the production `/var/lib/evo/plugins` location (unit
 test `with_data_root_overrides_default_on_shared_store_constructors`
 verifies all four constructors). `config::DEFAULT_PLUGIN_RUNTIME_DIR`
 public constant for distribution authors and systemd unit authors.
- **Phase 1**: Configurable plugin discovery
 (`plugins.search_roots`, `plugin_data_root`, `runtime_dir` in
 `StewardConfig`), per-plugin `state/` and `credentials/` directory
 creation before out-of-process admission, `plugin_discovery` module
 and startup wiring in `main.rs`, and `AdmissionEngine::plugin_data_root`
 driving all `LoadContext` paths. Empty catalogue or zero admitted
 plugins remains a valid startup state with explicit `info` logging.

### Changed

- `plugins.runtime_dir` default changed from `/var/lib/evo/plugins`
 (coincidentally equal to `plugin_data_root`) to `/var/run/evo/plugins`,
 aligning with FHS and paralleling the steward's own client socket at
 `/var/run/evo/evo.sock`. Distributions using modern systemd typically
 expose this via `RuntimeDirectory=evo/plugins`, which creates
 `/run/evo/plugins` (the canonical location on merged-`/usr` systems
 where `/var/run` symlinks to `/run`). The previous default mixed
 persistent state (per-plugin `state/`, `credentials/`) and runtime
 state (sockets cleaned on reboot) in a single tree, which FHS
 separates by design; the new default honours that separation.
- `plugin_discovery::log_admission_outcome` promoted the
 catalogue-declares-shelves-but-no-admissions branch from `info` to
 `warn`. The situation is still not a hard framework failure but it is a plausible operational anomaly
 (misconfigured `plugins.search_roots`, stale bundles, all manifests
 skipped as factory or in-process) and deserves visibility at the
 default `warn` log level. The empty-catalogue branch remains `info`
 because it is genuinely benign. Log message extended with an
 actionable hint naming the three common causes.
- `docs/engineering/STEWARD.md` section 11.1 config table refreshed
 to match the post-Phase-1 reality: default config path corrected to
 `/etc/evo/evo.toml`, `catalogue.path` default corrected to
 `/opt/evo/catalogue/default.toml`, and the stale
 "not yet surfaced as config" row for `plugins.runtime_dir` replaced
 with full rows for `plugins.allow_unsigned`, `plugin_data_root`,
 `runtime_dir`, and `search_roots`. Cross-reference to
 `SCHEMAS.md` section 3.3 added so readers know where the
 authoritative schema lives.
- `docs/engineering/STEWARD.md` section 16 "Open Decisions": the
 "Essence enforcement at startup" row was stale (closed as OUT OF
 SCOPE in Phase 1). Removed from the open-decisions table
 and replaced with an explicit closing note pointing at section 12.9
 and gap so future readers do not re-open the decision.
- `docs/engineering/CONFIG.md` section 3.3 runtime_dir narrative
 updated to reflect the new FHS-aligned default and to reference
 systemd's `RuntimeDirectory=` idiom.
- `docs/engineering/SCHEMAS.md` section 3.3 runtime_dir default
 updated in the shape block and the field reference table.
- `crates/evo-plugin-sdk/src/manifest.rs` `TransportKind::InProcess`
 rustdoc clarified: in this codebase in-process means compiled-in
 only. Runtime dynamic-library loading (cdylib via `dlopen`) is not
 supported because the steward declares `#![forbid(unsafe_code)]`.
 The previous doc mentioned cdylib as a secondary in-process path
 without naming why it is unreachable in this codebase; the
 clarification closes that ambiguity so plugin authors reading the
 contract know what is and is not admissible.

- Workspace MSRV raised from `1.80` to `1.85` in response to the Rust
 ecosystem's broad adoption of edition 2024 (stabilised in Rust 1.85 on
 2025-02-20). Transitive dependencies in the workspace graph - `clap_lex`
 1.x, `getrandom` 0.4.x's wasi backends, and more as the adoption spreads -
 declare `edition2024` in their manifests, making the graph unresolvable
 under a framework MSRV below 1.85 without per-crate version pinning. The
 prior 1.80 declaration was no longer sustainable; per-dep pinning was
 rejected as band-aid engineering (unbounded maintenance burden).

 The MSRV is a framework-level choice, not derived from any single
 distribution's OS. `evo-core` supports an open set of distributions
 (`evo-device-<vendor>` repositories) already in active development against
 Debian-based systems, Yocto-based embedded Linux, FreeBSD, macOS, Android
 AOSP, Buildroot, Alpine, and vendor-custom automotive/industrial SDKs.
 Rust 1.85 is achievable on every one of these platforms via `rustup` on
 the build host; several also ship it natively in their package tree
 (Debian Trixie APT, FreeBSD ports, Alpine, Arch, Fedora, modern Yocto
 layers). Distribution builders on older LTS hosts or older Yocto release
 trains use `rustup`, which is the Rust ecosystem's standard answer to
 this situation and imposes no structural barrier.
- `DEVELOPING.md` section 1 prerequisites table updated to 1.85 with a
 cross-reference to `MSRV.md` for the full policy.
- `docs/engineering/PLUGIN_AUTHORING.md` section 3 example manifest updated
 to reflect the new MSRV.
- `docs/engineering/BUILDING.md` section 6 (Non-Targets) updated to name
 `wasm32-wasip1`, `wasm32-wasip2`, and `wasm32-wasip3` explicitly as
 Non-targets. The previous entry only said `wasm32-*`; the expansion
 removes ambiguity about whether any WASI preview revision might be
 supported (none is) and cross-references `MSRV.md` section 4 for the
 consequence on lockfile entries.
- `README.md` documentation index updated to list `MSRV.md` under the
 Operations section alongside `BUILDING.md`.
- `docs/engineering/SUBJECTS.md` section 12 rewritten from a full
 operator-overrides specification to a short pointer at
 `BOUNDARY.md` section 6.1. Section 9.2 rule 1 ("operator overrides
 always win") removed; remaining reconciliation rules renumbered and a
 paragraph added clarifying that admin-plugin claims enter reconciliation
 like any other plugin's claims, with `asserted` confidence the lever a
 distribution uses to give them dominant weight. Sections 13.1 and 16 no
 longer reference operator overrides.
- `docs/engineering/RELATIONS.md` section 9 rewritten from a full
 operator-overrides specification to a short pointer at `BOUNDARY.md`
 section 6.1. Sections 11.1 and 14 no longer reference operator overrides.
- `crates/evo/src/subjects.rs` and `crates/evo/src/relations.rs` module
 headers: "Operator overrides file" removed from the "What's deferred"
 list and replaced with a paragraph naming the out-of-scope decision
 and pointing at `BOUNDARY.md` section 6.1.
- the project gap inventory gap inventory updated to reflect the Phase 0 decisions:
 IN SCOPE (implementation scheduled for Phase 6), RESOLVED -
 OUT OF SCOPE with narrowed scope (specifically the in-steward
 override channel; the broader operator-correction concern split out
 NEW work item opened IN SCOPE (Framework Correction
 Primitives for Administration Plugins; Phase 3), LE-3 and LE-4
 RESOLVED - IMPLEMENTED. The Phased Execution Order, Grouping by
 Architectural Layer, and Phase 7 wording are updated to include and the narrowed scope.

### Added

- `.cargo/config.toml` with `[resolver] incompatible-rust-versions = "fallback"`
 opting the workspace into the MSRV-aware resolver stabilised in Cargo 1.84
 (2025-01-09). Protects lockfile generation against future ecosystem shifts:
 when a dep bumps its declared `rust-version` above ours, cargo automatically
 picks the newest compatible version instead of failing. Silently ignored by
 Cargo < 1.84, so no compatibility hazard for the MSRV job.
- `docs/engineering/MSRV.md` - new document stating the MSRV policy, its
 rationale (Debian Trixie alignment), the CI verification matrix, rules for
 raising MSRV, and an explicit catalogue of lockfile entries that exceed the
 declared MSRV because they are target-gated to wasi (currently `wasip3`,
 `wit-bindgen` 0.51.0, `wit-bindgen-core`, `wit-bindgen-rust` and their
 transitive wasi-only dependencies). This converts an undocumented
 lockfile anomaly into documented, verified behaviour.
- CI MSRV job converted from a single host build to a matrix over every
 Primary target defined in `BUILDING.md` section 3 (eight targets: the
 five glibc Linux triples plus three musl Linux triples). Each matrix
 entry installs rustc 1.85 with the relevant target, runs
 `cargo check --workspace --all-targets --target <triple> --locked`, and
 the host entry additionally runs `cargo test`. This turns "MSRV 1.85 on
 host" into "MSRV 1.85 empirically verified on every target the project
 publicly commits to".
- `docs/engineering/BOUNDARY.md` section 6.1 (new): "Runtime Data
 Correction and Operator Overrides". Documents the responsibility split
 between what is OUT OF SCOPE for the framework (the in-steward
 override channel) and what is IN SCOPE (framework
 correction primitives for administration plugins, gap; Phase 3).
 Describes the distribution-authored administration-plugin pattern,
 scopes what works today against the as-shipped framework (same-plugin
 retract + re-announce; counter-claims at `asserted` confidence for
 subject equivalence/distinctness; additive relation claims) against
 what requires privileged cross-plugin retract, plugin-
 exposed subject merge and split, relation suppression, administration
 rack vocabulary, reference administration plugin, and carries a
 reference override-file TOML schema with per-directive annotations of
 implementation status (relocated and re-scoped from the former
 `SUBJECTS.md` section 12 and `RELATIONS.md` section 9). Distribution
 authors on any platform find both the boundary and the framework
 obligations named where they read first.
- `docs/engineering/PLUGIN_CONTRACT.md` section 9.1 (new):
 "Configuration Value Encoding". Documents the wire-boundary constraint
 that TOML datetime values have no JSON representation and must be
 encoded as ISO-8601 strings in wire-transported configuration. The
 constraint was already enforced in `wire_client.rs`; this surfaces it
 where plugin authors read the wire contract. Resolves loose end LE-3.
- the project gap inventory new: Framework Correction Primitives for
 Administration Plugins. Companion IN SCOPE gap opened as part of the split. Scheduled for Phase 3 with six sub-concerns (privileged
 cross-plugin retract, plugin-exposed subject merge, plugin-exposed
 subject split, relation suppression, administration rack vocabulary
 in CATALOGUE.md, reference administration plugin `crates/evo-example-admin`).
- the project gap inventory Resolution Log entries for (OUT OF SCOPE, narrowed
 scope, with spec relocation and companion reference), LE-3
 (IMPLEMENTED as documentation), and LE-4 (IMPLEMENTED as code
 removal).

### Removed

- Transitive-dep pin on `clap` in `crates/evo/Cargo.toml`. The pin existed
 solely to work around the MSRV mismatch (clap_builder's transitive widening
 of `clap_lex` to admit the 1.x line, which requires `edition2024` and
 therefore Rust 1.85). With MSRV aligned to Trixie's rustc, the unpinned
 `clap = "4"` resolves cleanly. Removing the pin also restores normal
 security-patch uptake for clap.
- `registry_event_sink` convenience helper in
 `crates/evo/src/wire_client.rs`. The helper carried `#[allow(dead_code)]`
 and had no production or test call sites; tests construct `EventSink`
 struct literals inline through the `test_load_context` helper. Four
 module-scope imports used only by the test module's outer scope
 (`RegistrySubjectAnnouncer`, `RegistryRelationAnnouncer`,
 `SubjectRegistry`, `RelationGraph`) are now gated with `#[cfg(test)]`
 so non-test builds do not flag them as unused. A fifth name
 (`LoggingStateReporter`), previously imported at module scope solely
 for the removed helper, is dropped entirely; the test module
 re-imports it inside `test_load_context`'s inner `use` statement as
 needed. Resolves loose end LE-4.

### Rationale

Declaring an MSRV that renders the dependency graph unresolvable without
unbounded per-crate pinning is not industrial-grade engineering. The pattern
of pinning individual transitive deps to work around the mismatch (first
`clap_lex`, then `getrandom`, then whatever adopts edition 2024 next) was a
band-aid that would have recurred on every ecosystem shift. Raising MSRV to
1.85 is the structural fix; the MSRV-aware resolver config is permanent
insurance against the same pattern recurring when the ecosystem next shifts.

The MSRV is chosen on framework grounds, not derived from any single
distribution OS. Tying the framework's MSRV to Debian Trixie's APT rustc
(or any other specific OS's package tree) would have been a category error
in a deliberately multi-distribution project: `evo-device-<vendor>`
repositories are in development against Yocto-based vehicle systems,
FreeBSD NAS appliances, macOS-developed home audio, Android-TV kiosks,
and vendor-custom industrial SDKs, alongside Debian-based systems.
Anchoring the framework to any one of these would arbitrarily privilege
that target over the others. 1.85 is defensible on framework requirements
alone and happens to align with what Trixie ships; the latter is a
convenience for Trixie-based builders, not the rationale.

The accompanying additions - the CI target matrix, `MSRV.md`, and the
explicit wasi Non-target entry in `BUILDING.md` - convert the MSRV from a
declared value into a verified, documented property of the codebase. Without
them, the MSRV claim would still be a single-target assertion supported only
by implicit target-gating behaviour. With them, every Primary target is
verified on every PR, and the lockfile anomaly from wasi-gated transitive
crates is explicitly catalogued and its inertness is proven by the same
matrix that establishes the MSRV.

### Verification

- `rm Cargo.lock && cargo generate-lockfile` produces an MSRV-safe lockfile
 with the workspace MSRV at 1.85 and the resolver fallback config active.
- `rustup run 1.85 cargo check --workspace --all-targets --target <T> --locked`
 passes locally for every Primary target `<T>` from `BUILDING.md` section 3.
 Enforced by the CI matrix at `.github/workflows/ci.yml`.
- `cargo test --workspace --all-targets --locked` on the host passes all 360
 tests on both stable and 1.85.
- `cargo clippy --workspace --all-targets --locked -- -D warnings` passes
 clean; `cargo fmt --all -- --check` passes clean.
- Lockfile entries with declared `rust-version` above 1.85 (`wasip3`,
 `wit-bindgen` 0.51.0, `wit-bindgen-core`, `wit-bindgen-rust`, and their
 transitive dependencies) are inert on all verified targets by the wasi
 target gate; this is both documented in `MSRV.md` section 4 and proven by
 the fact that the CI matrix passes on 1.85.
- Version remains 0.1.8; hygiene changes do not bump. Per
 `BOUNDARY.md` section 8 and the project directive that 0.1.9 is reserved
 for the next capability release.

## [0.1.8] - 2026-04-23

First tagged release.

### Changed

- The shipped `evo` binary no longer hardcodes admission of the `evo-example-echo`
 plugin at startup. Previously, `main.rs` called an `admit_v0_plugins` function
 unconditionally, which forced every distribution's catalogue to declare an
 `example.echo` shelf or startup would fail. Distributions can now start the
 steward against any valid catalogue without accommodating the framework's
 test fixture.
- `evo-example-echo` is now a `dev-dependency` of the `evo` crate, not a
 production dependency. The shipped binary no longer links the example crate.
 Tests continue to work unchanged (they construct `AdmissionEngine` directly
 via `admit_singleton_respondent` and similar methods).

### Removed

- `admit_v0_plugins` function in `crates/evo/src/main.rs`. The shipped binary
 now constructs an empty `AdmissionEngine` and proceeds. A steward with no
 plugins admitted is a valid running state.

### Documentation

- `STEWARD.md` section 4: updated the `main.rs` module description to reflect
 the new behaviour.
- `STEWARD.md` section 12.9 (new): "Plugin Discovery" describing what replaces
 the hardcoded admission. Dynamic walking of `/var/lib/evo/plugins/` and
 `/opt/evo/plugins/` is the expected production path and is deferred; until
 it lands, distributions exercise plugins through integration harnesses.
- `CHANGELOG.md` (new, this file).
- `README.md` Status section updated to v0.1.8.

### Rationale

The hardcoded admission was in tension with `BOUNDARY.md` section 6, which
states that distributions do not ship the example plugins. Without this change,
every `evo-device-<vendor>` repository would have had to carry a compatibility
shim in its catalogue. The fix restores framework/distribution boundary
discipline without loss of functionality: the example plugins remain available
for tests and as reference implementations; they simply no longer force
themselves into production binaries.

### Verification

- `cargo test --workspace` passes all 360 tests across unit, integration,
 end-to-end, and SDK suites. Zero failures.
- `cargo build --workspace` clean.

[Unreleased]: https://github.com/foonerd/evo-core/compare/v0.1.8...HEAD
[0.1.8]: https://github.com/foonerd/evo-core/releases/tag/v0.1.8
