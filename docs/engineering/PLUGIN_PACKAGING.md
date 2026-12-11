# Plugin Packaging

Status: engineering-layer contract for evo plugin artefacts.
Audience: plugin authors, distribution packagers, operators.
Vocabulary: per `docs/CONCEPT.md`. Plugin contract in `PLUGIN_CONTRACT.md`.

This document defines how a plugin becomes a shipping artefact: the manifest, the filesystem layout on a target device, identity and signing, the installation lifecycle, and the tools the evo project provides to plugin authors.

## 1. Plugin Artefact

A plugin on disk is a directory containing:

| File | Required | Purpose |
|------|----------|---------|
| `manifest.toml` | Yes | Declaration of identity, shelf target, contract version, trust class, prerequisites, resource requirements, lifecycle policy. |
| `manifest.sig` | For signed plugins | ed25519 signature over `manifest.toml` concatenated with artefact digest. |
| `plugin.bin` | For out-of-process | Executable the steward spawns. |
| `plugin.so` | For in-process cdylib | Dynamic library the steward loads. |
| `plugin.wasm` | For WASM guests | Wasm module loaded by a WASM host plugin. |
| `README.md` | Recommended | Human-facing description. |

Exactly one of `plugin.bin` / `plugin.so` / `plugin.wasm` must be present for a plugin that ships code. First-party plugins compiled into the steward binary have no artefact file and exist only as a manifest entry in the steward's built-in plugin registry.

## 2. Manifest Schema

Format: TOML. Consistent with evo's broader TOML discipline.

The manifest's `plugin.kind` field selects between two manifest shapes: **functional** plugins (the historical executable-plugin shape — code that loads and responds to verbs) and **UI artefact** plugins (theme / ui_shell / widget_kind_pack — static asset bundles that render rather than execute). The functional shape is the default; artefact shapes opt in via the `kind` field.

### 2.1 Functional plugin manifest

Minimum schema:

```toml
[plugin]
name = "org.example.myplugin"         # Reverse-DNS canonical name.
version = "0.1.0"                     # Semver.
contract = 1                          # Plugin contract version this targets.
kind = "functional"                   # Optional. Default. See §2.3 for artefact kinds.

[target]
shelf = "metadata.providers"          # Fully qualified shelf target.
shape = 2                             # Shelf shape version this plugin satisfies.

[kind]
instance = "singleton"                # singleton | factory
interaction = "respondent"            # respondent | warden

[transport]
type = "out-of-process"               # in-process | out-of-process
exec = "plugin.bin"                   # Path to artefact, relative to plugin dir.

[trust]
class = "unprivileged"                # See Section 5.

[prerequisites]
evo_min_version = "0.1.0"             # Minimum steward version.
os_family = "linux"                   # linux | any
outbound_network = false              # Does this plugin make outbound network calls?
filesystem_scopes = []                # Scoped paths needed. Empty = no filesystem access.

[resources]
max_memory_mb = 64
max_cpu_percent = 5

[lifecycle]
mode = "frozen"                       # frozen | reactive-only | reload-cleanable
autostart = true
restart_on_crash = true
restart_budget = 5                    # Max restarts per hour before giving up.

[capabilities]
# Plugin-kind-specific declarations. Examples below.
```

The four executable-only sections — `[kind]`, `[transport]`, `[resources]`, `[lifecycle]` — are required for functional plugins and **forbidden** for artefact plugins. Functional manifests omitting any of the four refuse with `MissingExecutableSection`; artefact manifests declaring any of them refuse with `UnexpectedExecutableSection`.

Respondent-specific:

```toml
[capabilities.respondent]
request_types = ["metadata.query"]    # Shelf-shape-declared request types this plugin handles.
response_budget_ms = 5000             # Steward declares a timeout failure beyond this.
```

Warden-specific:

```toml
[capabilities.warden]
custody_domain = "playback"           # What this warden takes custody of.
custody_exclusive = true              # Cannot coexist with another warden of the same domain.
course_correction_budget_ms = 100     # For fast-path operations.
custody_failure_mode = "abort"        # abort | partial_ok
```

Factory-specific:

```toml
[capabilities.factory]
max_instances = 32                    # Cap; steward refuses announcements beyond this.
instance_ttl_seconds = 0              # 0 = no TTL, instances live until retracted.
```

Administration-plugin flag:

```toml
[capabilities]
# Optional. Default false. A plugin that declares admin = true
# requests the two admin callbacks (SubjectAdmin, RelationAdmin) on
# its LoadContext, which reach into the subject registry and
# relation graph to force-retract entries claimed by OTHER plugins.
# Admission refuses the plugin unless the effective trust class is
# at or above evo_trust::ADMIN_MINIMUM_TRUST (currently Privileged);
# refusal surfaces as StewardError::AdminTrustTooLow. Non-admin
# plugins see None for both admin callbacks regardless of trust
# class. Reference implementation: crates/evo-example-admin.
admin = true
```

Additional sections may be declared by specific shelves' shapes. The steward validates the full manifest against the target shelf's published schema before admission.

### 2.1.1 Multi-stocking plugins

A plugin's manifest may declare more than one stocking when one runtime substrate (shared connection, shared namespace, coupled lifecycle) carries multiple operator-facing surfaces. The `[target]` block is syntactic sugar for one stocking; the `[[stockings]]` array declares N stockings, each shelf-scoped with its own role and verb partition. The convergence rule mirrors the UI-tier `[[ui.stocks]]` shape: legacy single-shelf manifests auto-derive a one-stocking representation; multi-shelf plugins declare their stockings explicitly.

Multi-stocking form:

```toml
[plugin]
name = "org.example.media.warden"
version = "0.1.0"
contract = 1

# Either [target] OR [[stockings]], never both. The legacy
# [target] form auto-derives a single stocking on parse.

[[stockings]]
shelf = "media.playback"
shape = 1
role  = "warden"
request_types = ["play_now", "play", "pause", "next"]

[[stockings]]
shelf = "media.queue"
shape = 1
role  = "respondent"
request_types = ["queue.get", "queue.enqueue", "queue.remove"]

[[stockings]]
shelf = "media.library"
shape = 1
role  = "respondent"
request_types = ["library.list_sources", "library.browse"]

[kind]
instance    = "singleton"
interaction = "warden"        # consistent with the warden stocking's role

[capabilities.respondent]
# Union of every stocking's request_types. The intersection across
# any two stockings MUST be empty: one verb belongs to one stocking.
request_types = [
    "play_now", "play", "pause", "next",
    "queue.get", "queue.enqueue", "queue.remove",
    "library.list_sources", "library.browse",
]
response_budget_ms = 2000
```

Each stocking carries:

- `shelf` — fully qualified shelf name (`<rack>.<shelf>`). Must resolve in the loaded catalogue at admission. One stocking per shelf at admission time; cross-plugin occupancy is refused.
- `shape` — the shelf-shape version this stocking satisfies. Strict equality with the catalogue shelf's current `shape` OR membership in its `shape_supports` list.
- `role` — `warden` / `respondent` / `composer` / `factory`. Must be consistent with the plugin's `[kind].interaction`: a `warden` role requires `interaction = "warden"`; a `respondent` role requires `interaction ∈ {respondent, warden}` (a warden plugin may hold respondent stockings on its non-custody shelves).
- `request_types` — the subset of the plugin's `capabilities.respondent.request_types` that dispatch under this stocking. The union across all stockings MUST equal the plugin's full set; the intersection across any pair MUST be empty.

Admission across the declared stocking set is transactional: a plugin declaring N stockings receives all N or none. If any stocking fails its pre-flight checks (shelf does not resolve in the catalogue, shape mismatch, cross-plugin occupancy, role/interaction inconsistency, partition violation), the admission rolls back and the plugin does not enter the router.

#### When to declare multiple stockings

Multi-stocking is permitted only when all three carving criteria hold:

1. **Shared substrate.** The stockings depend on a single runtime substrate whose duplication would multiply cost, produce races, or break correctness. Examples: an MPD plugin whose queue + playlist + favourites + library shelves share one MPD connection and one stored-playlist namespace; a `udevd`-driven enumerator whose USB-audio + USB-storage + USB-network shelves share one kernel uevent subscription.
2. **Coupled lifecycle.** The stockings' load / unload / reload lifecycles are coupled at the substrate layer (one stocking cannot reload independently of the others without violating substrate invariants).
3. **Distinct operator-facing concerns.** Each stocking presents a distinct operator-facing contract (queue ≠ library ≠ playlist) with its own subjects, charter, and verb namespace. The plurality at the shelf grain is not just internal modularity dressed up as shelves — operators see and reason about each shelf separately.

A manifest that ships multi-stocking against poor criteria (e.g. splitting a single concern into two shelves purely for code modularity) is a design-review concern, not a framework refusal. The framework admits the manifest if the structural rules above hold; the criteria are an authoring discipline.

### 2.2 Artefact kind taxonomy

The `plugin.kind` field is closed. Four variants:

| Kind | Shape | Loaded by | Section required |
|------|-------|-----------|------------------|
| `functional` | Executable plugin (the historical shape) | `admit_*` paths via the router | `[kind]` + `[transport]` + `[resources]` + `[lifecycle]` |
| `theme` | Visual token + asset bundle | `admit_theme` into `ThemeRegistry` | `[theme]` |
| `ui_shell` | Complete UI bundle (web / native) | `admit_ui_shell` into `UiShellRegistry` | `[ui_shell]` |
| `widget_kind_pack` | One or more widget renderers | `admit_widget_kind_pack` into `WidgetKindPackRegistry` (kinds folded into `WidgetKindRegistry`) | `[widgets]` plus `size_envelopes.toml` + `a11y.toml` side files |

The kind ↔ section invariant is total: functional manifests MUST omit `[theme]` / `[ui_shell]` / `[widgets]`; artefact manifests MUST omit `[kind]` / `[transport]` / `[resources]` / `[lifecycle]` AND MUST carry exactly the section matching their kind. Validation refuses with structured `MissingArtefactSection` / `UnexpectedArtefactSection` / `MissingExecutableSection` / `UnexpectedExecutableSection` errors naming the offending section.

Artefact kinds ship through the same admission gauntlet as functional plugins: same `[trust]` and `[prerequisites]` blocks, same signature verification (with the artefact-specific signing payload — see §5), same trust-class enforcement, same `bundled_roots` policy at uninstall time. The only structural difference is what gets dispatched at admission and what registry holds the result.

### 2.3 Theme manifest

```toml
[plugin]
name = "com.vendor.theme.midnight"
version = "0.1.0"
contract = 1
kind = "theme"

[target]
shelf = "system.appearance.themes"
shape = 1

[trust]
class = "unprivileged"

[prerequisites]
evo_min_version = "0.1.13"
os_family = "any"

[theme]
display_name = "Midnight"
variants = ["dark", "high-contrast"]      # Optional list of supported variants.

[theme.tokens]
brand_primary = "#1ABCFF"                 # Token vocabulary is open; admission validates
spacing_unit = 8                          # field shape only, not token vocabulary.

[theme.assets]
logo_png = "assets/logo.png"              # Bundle-relative paths; resolved at render.

[theme.overrides]
"evo.prompt.confirm" = "overrides/confirm.css"   # Optional widget-specific overrides.

[theme.compliance]
contrast = "aaa"                          # Theme-level contrast assertion.
```

`[theme.tokens]` carries `BTreeMap<String, toml::Value>` so colour, spacing, opacity, and other token shapes coexist in one section. The framework records the section verbatim; the renderer interprets it.

### 2.4 UI shell manifest

```toml
[plugin]
name = "com.vendor.shell.kiosk"
version = "0.1.0"
contract = 1
kind = "ui_shell"

[target]
shelf = "system.ui.shell"
shape = 1

[trust]
class = "platform"

[prerequisites]
evo_min_version = "0.1.13"
os_family = "any"

[ui_shell]
display_name = "Kiosk shell"
shell_type = "web_bundle"                 # web_bundle | native_bundle | embedded
entry_point = "index.html"                # Bundle-relative; resolved at render.
required_widget_kinds = ["evo.*", "audio.eq.*"]   # Glob patterns.
supports_themes = true
supports_offline = false
min_evo_version = "0.1.13"

[ui_shell.manifest_assets]
"icons/192x192" = "assets/icon-192.png"   # Optional manifest-asset map for PWA shells.

[ui_shell.service_worker]                 # Optional service-worker block.
path = "sw.js"
scope = "/"
```

### 2.5 Widget kind pack manifest

```toml
[plugin]
name = "com.vendor.widgets.audio"
version = "0.1.0"
contract = 1
kind = "widget_kind_pack"

[target]
shelf = "system.ui.widgets"
shape = 1

[trust]
class = "unprivileged"

[prerequisites]
evo_min_version = "0.1.13"
os_family = "any"

[widgets]
provides = ["audio.eq.parametric", "audio.spectrum.live"]
size_envelopes_path = "size_envelopes.toml"
accessibility_declarations_path = "a11y.toml"
```

`provides` is the canonical list of widget-kind ids. The two side files MUST contain entries with exact set equality to this list — admission refuses on any mismatch. Both files use the kind id as the map key:

`size_envelopes.toml`:

```toml
["audio.eq.parametric"]
id = "audio.eq.parametric"               # MUST equal the map key.
min_size = "third"
ideal_size = "half"
max_size = "full"
mode = "inline"
schema_version = 1
```

`a11y.toml`:

```toml
["audio.eq.parametric"]
kind_id = "audio.eq.parametric"          # MUST equal the map key.
aria_role = "slider"
aria_label_source = "label_prop"         # label_prop | inner_text | localised_key
contrast = "aaa"                         # aaa | aa
keyboard = { focusable = true, interactions = [] }
screen_reader = { announces = ["audio.eq.band.gain.changed"] }
motion = { animates = false, honours_prefers_reduced_motion = true }
```

`WidgetAccessibilityDeclaration` carries the AAA contract surface the renderer enforces: ARIA role, label source, keyboard semantics (focusable + per-key interactions), screen-reader announcement keys, contrast level, motion sensitivity. Cross-field invariant: `motion.animates && !motion.honours_prefers_reduced_motion` refuses — animating widgets MUST honour the operator's reduced-motion preference.

Widget pack admission is all-or-nothing: kinds register into `WidgetKindRegistry`, the pack records into `WidgetKindPackRegistry`, and any per-kind failure rolls back the entire pack so the registries never hold a half-installed pack. Unadmission rolls every contributed kind back; an unadmitted pack's kinds disappear from the registry atomically.

### Enforcement scope

The manifest is parsed and validated by the SDK (`evo-plugin-sdk`) and enforced at admission by the steward (`evo`). Not every declared field is enforced from core: some fields gate admission itself, others are advisory to core and enforced by the distribution at the OS level. The split is normative.

#### Bucket discipline

Every parsed manifest field falls into exactly one of three buckets, recorded as a `**Bucket: ...**` annotation on the field's rustdoc in `crates/evo-plugin-sdk/src/manifest.rs`:

- **Enforced.** The steward acts on the field at runtime. Any change to the field's value changes observable steward behaviour. Admission refuses on a violation; dispatch consults the field on the relevant code path.
- **Distribution-owned.** Explicitly out of scope for the framework. The field is parsed and preserved in the manifest because it lives there for distribution-side use (resource limits, OS-level isolation hints). The steward never consults the field at runtime; the distribution holds the plugin to its promise via systemd / cgroups / namespaces.
- **Reserved.** The field exists for a feature on the roadmap. The field is parsed (its absence is permitted; its presence is also permitted) but does not cause behaviour today. Each Reserved field has a documented promotion plan in its rustdoc; closing the plan promotes the field to Enforced.

The bucket discipline is auditable: a reader of `manifest.rs` sees the bucket on every field; a future contributor who wants to add a new field declares its bucket up front and the reviewer checks the declaration against the implementation. New Enforced fields land with an enforcement test in the same commit; new Reserved fields land with the promotion plan in the rustdoc.

The tables below enumerate the current per-field bucket assignment.

**Enforced by the evo-core steward at admission** (admission refuses on violation):

| Field | How core enforces |
|-------|-------------------|
| `plugin.name` | Reverse-DNS regex in section 4. |
| `plugin.contract` | Strict equality with `evo_plugin_sdk::manifest::SUPPORTED_CONTRACT_VERSION`. |
| `target.shelf` | Must resolve in the loaded catalogue. |
| `target.shape` | Strict equality with the catalogue shelf's declared shape. |
| `kind` vs `capabilities` | Sub-tables present iff consistent with `kind.instance` and `kind.interaction`. |
| `trust.class` | Signature-key authorisation in section 5; effective class may be degraded per policy. |
| `prerequisites.evo_min_version` | Strict-less-than check against the running steward's semver version. |
| `prerequisites.os_family` | Equality with `std::env::consts::OS`, or the special value `"any"`. |
| `transport.type` | `admit_out_of_process_from_directory` refuses `in-process`. |
| `transport.exec` | Must resolve (relative or absolute) to a file the steward can spawn. |
| `capabilities.admin` | If `true`, effective `trust.class` must be at or above `evo_trust::ADMIN_MINIMUM_TRUST` (currently `Privileged`); admission refuses with `StewardError::AdminTrustTooLow` otherwise. `LoadContext.subject_admin` / `relation_admin` populated only when this flag is set. |
| `capabilities.respondent.request_types` | Admission rejects respondents whose `request_types` is empty for a shelf with verbs; subsequent `handle_request` dispatch refuses any verb not in this list. |
| `capabilities.respondent.response_budget_ms` | Router wraps every `handle_request` whose own `Request::deadline` is `None` in a `tokio::time::timeout` of this duration; expiry maps to `PluginError::Timeout`. |
| `capabilities.warden.custody_exclusive` | Admission refuses a second warden declaring the same `custody_domain` when either declares `custody_exclusive = true`. |
| `capabilities.warden.course_correction_budget_ms` | Router wraps every `course_correct` dispatch in a `tokio::time::timeout` of this duration; expiry surfaces the configured `custody_failure_mode` to the operator via the dispatch error. |
| `capabilities.warden.custody_failure_mode` | On a `course_correct` failure (warden-returned error or budget expiry), the router branches on the declared mode. `abort` marks the custody record as `aborted` on the ledger and emits a `custody_aborted` happening with the failure reason; `partial_ok` marks the record as `degraded` and emits a `custody_degraded` happening; both modes propagate the dispatch error unchanged. The take-custody and release-custody paths today behave uniformly as if `abort` were declared and grow a `partial_ok` branch when those surfaces gain a failure-mode-aware path. |
| `lifecycle.autostart` | The boot-time discovery walk admits plugins whose `autostart = true`; `false` skips admission until an operator-initiated admit verb (a future surface) targets the plugin. |

**Distribution-owned** (parsed and preserved in the manifest, but not enforced by core; enforcement is expected at the OS level via systemd unit directives, cgroups v2, network namespaces, bind mounts, or LSM policy, chosen per product line):

| Field                                  | Typical enforcement point                                                                       |
|----------------------------------------|-------------------------------------------------------------------------------------------------|
| `prerequisites.outbound_network`       | Network namespace, nftables, eBPF, or systemd `RestrictAddressFamilies=`.                       |
| `prerequisites.filesystem_scopes`      | Bind mounts, `ProtectSystem=`, `ReadWritePaths=`, chroot, mount namespaces.                     |
| `resources.max_memory_mb`              | systemd `MemoryMax=`, cgroup `memory.max`.                                                      |
| `resources.max_cpu_percent`            | systemd `CPUQuota=`, cgroup `cpu.max`.                                                          |
| `capabilities.warden.custody_domain`   | Steward consults for diagnostics + `custody_exclusive` interlock; does not constrain.           |

Core's position on the distribution-owned fields: they are **contract text** a plugin author declares and a distribution reads. A plugin that declares `max_memory_mb = 16` is making a promise to the distribution packager, who decides how to hold the plugin to that promise. A distribution that does not care (for example, a single-tenant A/V appliance with all plugins reviewed first-party) may leave the declarations advisory and unenforced. A distribution that does care (multi-tenant, untrusted third-party plugins, regulated environments) configures its systemd / cgroup / namespace layer to enforce them. The same split applies to deeper isolation (`seccomp`, Linux capabilities, SELinux domains, Android sandbox): distribution-owned, not part of the evo-core admission contract. See `BOUNDARY.md` section 6.2 for the framework-vs-distribution line.

**Enforced** (acted on by the steward at runtime):

- `lifecycle.mode` — `frozen` (the default), `reactive-only` or `reload-cleanable`. A reload, whether from the `reload_plugin` admin verb or from an edit the plugin-config watcher sees, dispatches on it. `frozen` refuses the reload: restarting the steward is the only way to apply a change. `reactive-only` acknowledges it without teardown; the plugin reconfigures itself from framework substrates. `reload-cleanable` takes the plugin out of routing, unloads it, and admits it again from the bundle directory it was admitted from; a plugin admitted without a bundle directory is refused.
- `lifecycle.restart_on_crash` — Applies to a plugin the steward spawns from its bundle directory. When the plugin's process exits without the steward stopping it (a crash, a `kill`, an exit of its own), the steward reaps the process, takes the plugin out of routing, and retracts the subject addressings it claimed. With `true`, the steward admits the plugin again from the same directory one second later, within `restart_budget`; with `false`, the plugin stays out. A plugin the operator has disabled is not restarted.
- `lifecycle.restart_budget` — The number of restarts allowed within any rolling hour. A restart whose admission fails counts against the budget and is tried again one second later while the budget lasts. Once the budget is spent the plugin stays out until it is installed again or the steward restarts. `0` allows no restart.

**Reserved** (parsed and preserved in the manifest, but not acted on by the steward today; the field is published for forward-compatibility against the roadmap feature that will consult it):

- `lifecycle.live_blob_max` — Optional `u64` (bytes), a cap on a live-reload state blob. Parsed and not read: no reload carries state, so there is no blob to cap.
- `lifecycle.hot_reload` — Legacy, superseded by `lifecycle.mode`. It is still parsed, so a manifest that declares it admits, but the steward does not read it: a manifest that declares only `hot_reload` gets the default mode, `frozen`. Removed in the next major release.
- `capabilities.factory.max_instances` — v0 admission refuses `kind.instance = "factory"` at the pre-admission validation pass, so no factory reaches this field. Promoted when factory admission lands.
- `capabilities.factory.instance_ttl_seconds` — Same disposition as `max_instances`.

A field added to the manifest schema without a runtime semantic and without a Reserved annotation pointing at a tracked promotion plan is rejected at code review.

## 3. Filesystem Layout on Target

Evo owns three roots on a Debian Trixie device. Nothing evo writes falls outside these roots.

### `/opt/evo/` - Read-only, package-owned

```
/opt/evo/
  bin/
    evo                                # The steward binary.
    evo-plugin-tool                    # SDK CLI.
  plugins/
    evo/                               # Plugins authored by the evo project itself.
      org.evo.example/
        manifest.toml
        plugin.bin
    reference-device/                  # Plugins from the reference generic device.
      org.evoframework.playback.mpd/
        manifest.toml
        manifest.sig
        plugin.bin
    distribution/                      # Plugins shipped by the distribution itself.
      com.example.distribution.metadata/
        manifest.toml
        manifest.sig
        plugin.bin
    vendor/                            # Plugins from enrolled vendors, bundled by the distribution.
      com.fiio.dacs/
        manifest.toml
        manifest.sig
        plugin.bin
  catalogue/
    default.toml                       # Distribution's default catalogue.
    schemas/                           # Shelf-shape schemas.
      audio.v1.toml
      metadata.v2.toml
  trust/
    evo.pem                            # Evo project's signing key.
    distribution/                      # Distribution signing keys.
      example-distribution.pem
    vendor/                            # Enrolled vendor keys bundled by the distribution.
      fiio.pem
      sony.pem
  share/
    docs/                              # Shipped documentation.
    examples/                          # Example manifests.
```

### `/etc/evo/` - Operator-editable policy

```
/etc/evo/
  evo.toml                             # Steward configuration.
  catalogue.d/                         # Catalogue overlays.
    50-operator-overrides.toml
  trust.d/                             # Operator-installed trust keys.
    30-vendor-acme.pem
  plugins.d/                           # Per-plugin operator config.
    org.evoframework.playback.mpd.toml # File name == plugin.name + ".toml".
  revocations.toml                     # Revoked plugin digests.
```

`plugins.d/<plugin_name>.toml` is the operator-controlled config the steward merges into the plugin's `LoadContext.config` at admission time. The file name MUST match the plugin's canonical `plugin.name` exactly, with `.toml` appended (e.g. `org.example.myplugin` → `org.example.myplugin.toml`). The steward looks the file up by exact filename match; a mismatched stem reaches the plugin as an empty config table.

The contract:

- **Missing file** is not an error. The plugin sees an empty `toml::Table` in `LoadContext.config` and is expected to operate on its own defaults. An operator who has not authored a config for this plugin pays nothing.
- **Present-but-malformed file** (TOML parse error, including the typical operator typos: unclosed string, broken section header, illegal `=` placement) **aborts admission of that plugin**. The steward refuses to load a plugin with a broken operator-supplied config rather than silently substituting an empty table — the silent fall-through would mask the operator's intent and produce confusing runtime behaviour. The error message names the plugin and the offending file path so the operator can find the typo without grepping.
- **File contents are not validated by the steward.** The steward parses the TOML into a generic `toml::Table` and hands it to the plugin verbatim. The plugin is responsible for validating its own config schema and refusing to load (returning a `PluginError`) if the operator's config does not satisfy it.

The directory itself is operator-owned. Distributions ship their own per-plugin defaults inside the bundle (typically as a TOML file the plugin reads on first boot if the operator has not supplied an override). The `plugins.d/` overlay is the operator surface, not the distribution surface.

The drop-in directory location is configurable via `plugins.config_dir` in `evo.toml`; default `/etc/evo/plugins.d/`.

### `/var/lib/evo/` - Runtime mutable state

```
/var/lib/evo/
  state/
    evo.db                             # SQLite database: subjects, relations, custody ledger, claim log, admin log. See PERSISTENCE.md.
    evo.db-wal                         # Present while the steward is running.
    evo.db-shm                         # Present while the steward is running.
  plugin-stage/                        # Incoming bundles before evo-plugin-tool promotes them; NOT a search_root.
    (uploads: archives or loose dirs, operator or UI; cleared on successful install)
  plugins/                             # Operator-installed third-party plugin artefacts (discovered here).
    net.example.myplugin/
      manifest.toml
      manifest.sig
      plugin.bin
      state/                           # Plugin's own persisted state.
      credentials/                     # Plugin's opaque credential store, mode 0600.
      socket                           # Unix socket (out-of-process plugins).
  cache/
    artwork/                           # Per-subject artwork cache.
    metadata/                          # Per-subject metadata cache.
  happenings/                          # Optional audit overflow; primary is journald.
```

The key split:

- `/opt/evo/plugins/evo/`, `/opt/evo/plugins/distribution/`, and `/opt/evo/plugins/vendor/`: immutable, owned by packages, updated only by package manager. The three subdirectories separate plugins by actor position (see `VENDOR_CONTRACT.md` section 1).
- `/var/lib/evo/state/`: the steward's own persistent state - subject registry, relation graph, custody ledger, audit logs - in a single SQLite database (`evo.db`). Mode `0700` on the directory, `0600` on the files. Ownership is the steward's effective UID (see `PERSISTENCE.md` section 6.2 for the full permissions and ownership contract, and section 5 of this document for how the install-time service user is chosen). Full schema, migration, and durability contract in `PERSISTENCE.md`.
- `/var/lib/evo/plugins/`: mutable, owned by operator, **final** location the steward's `search_roots` scan for out-of-process bundles. Updated by **direct drop-in**, by **`evo-plugin-tool install` promoting from** `/var/lib/evo/plugin-stage/` (or a path the tool accepts), or by a **distribution installer** that writes this tree. Plugins under `plugins/` use signatures and trust keys as in section 5.
- `/var/lib/evo/plugin-stage/`: **staging only**. Uploads and partial extracts live here until `evo-plugin-tool` verifies and moves (or copies atomically) into `plugins/`. The default `search_roots` in `CONFIG.md` do **not** list `plugin-stage/`, so half-installed trees are not admitted by accident.

## 4. Plugin Identity

### Canonical name

Reverse-DNS, lowercase, dot-separated. Must match the regex `^[a-z][a-z0-9]*(\.[a-z][a-z0-9-]*)+$`.

Namespace conventions:

- `org.evo.*` - reserved for evo project plugins.
- `org.evoframework.*` - reference generic device plugins (brand-neutral, signed by the evo project's commons key).
- `org.<distribution>.*` - distribution-specific plugins.
- `com.<vendor>.*` - enrolled vendor plugins. Vendor namespace governance in `VENDOR_CONTRACT.md` section 4.
- `org.<project>.*`, `net.<project>.*` - individual author plugins.

A name is claimed by namespace registration (vendors) or by being the first to sign a plugin with that name (individual authors). The trust root governs which keys may sign which name prefixes (Section 5).

### Versioning

Semver. Plugin authors increment:

- Patch: bugfixes that do not change the manifest.
- Minor: additive manifest changes (new capabilities declared), compatible with older steward / shelf versions.
- Major: breaking manifest changes (new contract version, shelf-shape version bump).

### Install digest

At install time, the steward computes the install digest as `SHA-256(manifest.toml || SHA-256(artefact))`: the SHA-256 of the same byte sequence that is signed (see section 5, Signing). This digest identifies this specific installation. Revocations target install digests.

## 5. Trust Classes and Signing

### Trust classes

Five tiers, declared in the manifest, **authorised at admission** by the signing key and the steward’s admission policy (`degrade_trust`, `allow_unsigned`).

| Trust class | Semantics in the fabric and packaging (normative) |
|-------------|--------------------------------------------------|
| `platform` | May run in-process. May hold system-wide custody (power, network). Typically first-party. |
| `privileged` | May run as a separate process; distribution may map this to elevated OS capabilities (e.g. capability sets, `sudo` fragments, device access). |
| `standard` | May run as a separate process; typical appliances run the whole evo service as a single install-time user (see `CONFIG.md`). |
| `unprivileged` | Weaker or restricted behaviour in the product contract; the manifest signals intent to consumers and to signing policy. |
| `sandbox` | Most constrained in contract (e.g. unsigned admission only when the operator allows it; Wasm or heavily isolated builds in some products). |

**What the steward enforces by default (always):** signature and key authorisation, effective `TrustClass` on the record, and the transport/admission rules in this repository.

**What is optional in `evo.toml` (Unix):** the steward can apply **per effective trust class** a mapped Unix **UID and GID** to out-of-process child processes via `[plugins.security]` in `CONFIG.md` / `SCHEMAS.md` (opt-in, default off). A typical high-quality A/V appliance may leave this disabled: one service user, predictable real-time and device access, trust concentrated at the image and signing level.

**What remains distribution- or product-specific** unless integrated elsewhere: seccomp profiles, additional Linux capabilities, network namespaces, SELinux, Android sandbox, and so on. Those are not hard requirements of the evo core steward; a distribution maps the trust table to its OS in the way that matches its product (e.g. locked appliance, desktop, or automotive build).

### Signing

Plugins other than in-process-compiled-in are signed. Signature is ed25519 over a deterministic **signing payload**:

```
signing_payload = <version-byte> || canonical(manifest.toml) || SHA-256(artefact)
```

- `version-byte`: a single byte that identifies the payload layout. The current and only accepted version is **`0x01`**. Future canonicalisation or artefact-digest changes land as new versions; verifiers read the leading byte to dispatch.
- `canonical(manifest.toml)`: the deterministic re-serialisation of `manifest.toml` produced by the canonical encoder. Whitespace, key order, comments, and TOML quoting style on disk are operator/editor choices and are not semantic — the encoder collapses them. Tables are emitted in lexicographic order, keys within a table in lexicographic order, strings as basic strings (`"..."`) only with non-printable characters `\u`-escaped, arrays preserve declaration order, datetimes and floats in their TOML canonical form, line endings LF, no BOM, exactly one trailing newline. Non-finite floats (NaN, ±inf) are refused. Signing the raw on-disk bytes was rejected because it makes signatures fragile against routine tooling (re-pack, re-format, editor save) that does not preserve byte equivalence.
- `SHA-256(artefact)`: the 32-byte digest of `plugin.bin`, `plugin.so`, or `plugin.wasm`.

Signature file: `manifest.sig`, binary 64 bytes.

The install digest used in revocations is `SHA-256(signing_payload)` — the hash of the same bytes that are signed.

### Trust root

The trust root is the union of:

- `/opt/evo/trust/*.pem` (package-shipped keys: evo's own plus brand keys of the distribution).
- `/etc/evo/trust.d/*.pem` (operator-installed keys).

Each public key carries associated metadata in a sidecar `<keyname>.meta.toml`. See [Key metadata file](#key-metadata-file-metatoml) below for the full schema.

The trust root is **layered**: every key declares its `role` and (except for roots) names its parent via `signed_by`. Five roles compose the chain, ordered from most authoritative to least:

| Role | Typical issuer | May be signed by |
| ---- | -------------- | ---------------- |
| `project_root` | The evo project itself | (root; no parent) |
| `distribution_root` | A distribution maintainer | `project_root` |
| `operator_root` | The appliance operator | (root; no parent) |
| `vendor` | A vendor or distribution component | `project_root`, `distribution_root`, or `operator_root` |
| `individual_author` | An individual plugin author | any of the above |

A key with `signed_by = None` is a **root**. Verification walks the chain from the leaf (the key that signed the bundle) upward via `signed_by` → `key_id` until it reaches a root, validating each step's window and role compatibility. A missing parent, an out-of-window key, or a role mismatch fails the bundle.

The evo project's own key is authorised for `org.evo.*` at `platform` class. A distribution's key is authorised for its own namespace at `privileged` or lower. Third-party author keys are authorised for their own namespace at whatever class the operator grants.

#### Key rotation with overlap window

When a new key replaces an old one, the new key's sidecar carries `supersedes = "<old_key_id>"` and a `not_before` that overlaps the old key's `not_after`. During the overlap window — the period from the new key's `not_before` to the old key's `not_after` — the verifier accepts a signature from **either** key. After the old key's `not_after`, signatures under the old key alone are rejected as expired.

The minimum overlap window is **30 days**. Operators publishing a rotation with a shorter overlap is treated as misconfiguration: the verifier refuses the rotation rather than silently honouring it.

#### Operator-supreme override

When the trust set contains a key with `role = operator_root`, that key is the appliance's supreme authority. An operator-root signature on a bundle is preferred over any vendor signature: even if the vendor chain is broken (parent missing, parent expired), the operator-root admission still applies. An operator may declare supreme authority by publishing a key with `signed_by = None` and `role = operator_root`. This pattern lets the operator override vendor decisions on their own appliance without requiring the vendor's cooperation.

#### Trust root layering for releases

Plugin signing (above) is the per-bundle authorisation surface — every plugin artefact carries a `manifest.sig` verified against the trust root. Releases of the **steward binary itself**, **reference-device binaries**, and **vendor distribution binaries** layer additional trust roots above the plugin trust root. Each release plane (per `RELEASE_PLANE.md`) signs against its own root; the verification chain on a device is `release root → plugin trust root → plugin signature`.

Four release-tier roots are recognised. Each lives in its publishing repository under `keys/<role>-public.pem` with a sibling `*.meta.toml` declaring authorisation; the corresponding private half stays in the publisher's CI secret store.

| Role | Source repository | `name_prefixes` it authorises | Trust class | Used to sign |
| ---- | ----------------- | ----------------------------- | ----------- | ------------ |
| `framework_release_root` | `foonerd/evo-core` | `org.evoframework.core.*` | `platform` | The `evo` steward binary, `evo-plugin-tool`, every artefact published through `foonerd/evo-core-artefacts`. |
| `reference_device_release_root` | The reference-device repository (`foonerd/evo-device-audio` for the audio domain) | `org.evoframework.<domain>.*` | `platform` | Reference-device images, the device's plugin bundles published through the reference-device's artefacts repo. |
| `vendor_release_root` | Vendor's own distribution repository | Vendor's own namespace (e.g. `com.<vendor>.*`) | `privileged` or lower (vendor's call) | Vendor distribution images, vendor-published plugin bundles. |
| `commons_release_root` | The reference-device repository | `org.evoframework.*` (broader than the device-specific namespace) | `platform` | Brand-neutral plugin bundles the reference device hosts on behalf of the framework's plugin commons. |

Layering rules:

- **Distinct from plugin trust roots.** A plugin's `manifest.sig` verifies against its plugin trust key (`vendor` or lower role). A release artefact's `build-info.sig` verifies against a release-tier root above. The two layers do not share keys; an operator examining a fetched artefact sees both signatures and verifies each against its own root.
- **Distinct keys per role.** The framework, reference-device, vendor, and commons release roots are four separate keypairs. Compromise of one does not bleed into the others; revocation of one does not invalidate the others.
- **Public halves pinned in source.** Each role's public half lives in the source tree of its publishing repository. An operator with the source clone has the verification material in hand; verification needs no network call to a key server.
- **Authorisation by `name_prefixes`.** Per the existing key-meta convention, each release root carries `name_prefixes` matching its publisher namespace. An attacker substituting a release artefact must produce a manifest whose `publisher` matches one of the legitimate root's prefixes AND a signature made by that root's private half — neither of which is exposed.
- **Promotion is a pointer move.** Channel pointers (`channels/<bundle-kind>/<channel>`) move between manifests under the same release root; the bytes do not change between channels and re-signing on promotion does not happen. See `RELEASE_PLANE.md` §3.1.

When a vendor publishes a distribution layered on the reference device, the device boot path verifies the vendor binary against `vendor_release_root`, the reference-device binary against `reference_device_release_root`, the framework binary against `framework_release_root`, and each admitted plugin against its plugin trust key. Four signatures, four roots, four namespaces — the verification graph is finite and an operator can audit it without external lookup.

### Key metadata file (`*.meta.toml`)

Every public key in the trust root has a sibling sidecar `<keyname>.meta.toml`. Two top-level tables: `[key]` (optional metadata about the key itself) and `[authorisation]` (required: which plugin names this key may sign for and the highest trust class it may authorise).

```toml
[key]
# Stable opaque identifier. Snake_case, <= 64 chars. Optional.
# When absent, the verifier computes a default from
# BLAKE3(public_key_bytes) truncated to 16 bytes hex-encoded.
key_id = "vendor_acme"

# Signing algorithm. Optional; defaults to "ed25519". Only
# "ed25519" is accepted in this version.
algorithm = "ed25519"

# SHA-256 fingerprint of the public key bytes, lowercase hex
# with "sha256:" prefix. Optional. When present, the loader
# verifies the declared value matches the actual key bytes
# (constant-time compare); a mismatch is fatal at startup.
fingerprint = "sha256:0123abcd..."

# Reserved for future tooling; advisory in this version.
purpose = "plugin-signing"
issued_by = "example.com / evo project / operator"

# RFC3339 validity window. Both fields optional and independent;
# an absent bound is open on that side.
not_before = "2026-01-01T00:00:00Z"
not_after  = "2027-01-01T00:00:00Z"

# Rotation: the key_id of a key this one rotates out. Verifier
# accepts signatures from either key during the overlap window
# (new.not_before .. old.not_after, minimum 30 days).
supersedes = "vendor_acme_v1"

# Chain parent: the key_id of the key that signs this key.
# Absent (None) means this key is a root.
signed_by = "dist_root"

# Role in the layered chain of trust. Optional; defaults to
# "vendor". One of:
#   project_root | distribution_root | operator_root |
#   vendor | individual_author
role = "vendor"

[authorisation]
# Name prefixes this key may sign for. `*` is a single-segment
# or trailing-suffix wildcard.
name_prefixes = ["org.example.*"]
# Highest trust class this key may authorise. Lower (weaker)
# classes are admitted at their declared class; declared classes
# above this max are either degraded or refused per
# `degrade_trust` policy.
max_trust_class = "standard"
```

Validation rules enforced at trust-root load time:

- `algorithm`, when present, must equal `"ed25519"`. Other values reject the sidecar.
- `key_id`, when present, must be snake_case (lowercase ASCII letters, digits, underscores), non-empty, and ≤ 64 chars.
- `fingerprint`, when present, must equal the SHA-256 of the public key bytes, compared in constant time. A mismatch fails the whole load — a corrupted or tampered sidecar is reported to the operator at startup rather than silently producing a smaller "partially trusted" set.
- `not_before` and `not_after`, when both present, must satisfy `not_before <= not_after` (a window with `not_before > not_after` is empty by definition and rejected).
- `[authorisation]` is required.

Keys whose `*.meta.toml` fails any of these rules abort the trust-root load with an explicit error.

### Admission policy

**Deployment context:** Distributions are expected to align `allow_unsigned` and trust roots with **dev**, **test**, and **prod** (and the **open** vs **closed** production line) as described in **`BOUNDARY.md` section 6.2** (tables and Mermaid). `CONFIG.md` §3.4 points to the same model.

At plugin admission, the steward:

1. Loads `manifest.toml`.
2. Validates TOML shape against current schema.
3. Computes artefact digest.
4. Loads `manifest.sig`.
5. Tries every key in the trust root. Accepts the first that verifies.
6. Checks the key's authorisation against the plugin's name and declared trust class.
7. If authorisation permits the declared class: admit at that class.
8. If authorisation permits a lower class: admit at the key's maximum, or refuse, per steward policy (`strict` / `degrade`).
9. If no key verifies: refuse. Unsigned plugins run only if the operator has explicitly set `allow_unsigned = true` in `evo.toml`, and only at `sandbox` class.

### Revocation

`/etc/evo/revocations.toml`:

```toml
# Revoke a specific bundle by its install digest.
[[revoke]]
digest = "sha256:..."                  # Install digest.
reason = "CVE-2026-1234"

# Revoke a trust key by its public-key fingerprint. Any bundle
# signed by a chain that walks through this key — leaf, ancestor,
# or root — is refused.
[[revoke]]
key_fingerprint = "sha256:..."         # SHA-256 of the raw ed25519 public key bytes.
reason = "vendor key compromised"
```

Each `[[revoke]]` entry specifies **exactly one** of `digest` or `key_fingerprint`. An entry with neither, or with both, fails the load.

The `key_fingerprint` is the SHA-256 of the raw 32-byte ed25519 public key. It is the same value the optional `fingerprint` field in `*.meta.toml` declares; an operator with a sidecar in hand can copy that value directly. To compute it from a `.pem`:

```bash
openssl pkey -in vendor.pem -pubin -outform DER | tail -c 32 | sha256sum
```

Revocation by key fingerprint is checked at every step of the chain walk: a revoked key invalidates every descendant chain that walks through it, so revoking one mid-chain key removes admission for every leaf below it without needing to enumerate the leaves.

Revocations are checked at every plugin load and at every admission. The loader is **strict**: any `[[revoke]]` entry whose `digest` or `key_fingerprint` is not the literal form `sha256:` followed by 64 lowercase hex characters aborts the load with a structured error naming the offending entry's 1-based index. A typo on a revocation line is surfaced at boot rather than silently leaving the corresponding bundle or key admissible.

Sidecar `*.meta.toml` files and the `revocations.toml` file both reject **unknown fields and unknown tables** at parse time. A typo such as `[authorization]` instead of `[authorisation]`, or `digestt` instead of `digest`, fails the load loudly with the unknown name in the error message.

## 6. The Plugins Rack

The steward's own plugin administration is expressed as a rack in the infrastructure family, declared in the default catalogue:

- `plugins.installed` (registrar shelf): one contribution per installed plugin. Read-only. Stocked by the steward itself from the filesystem state.
- `plugins.admission` (registrar shelf): admission state per installed plugin (admitted, refused-reason, disabled-by-operator). Read-only to consumers.
- `plugins.operator` (producer shelf): operator-initiated lifecycle instructions (enable, disable, uninstall, purge-state).

Administration is performed by consumers projecting the `plugins` rack and issuing instructions to the operator shelf. This is the full admin surface. No parallel admin API exists.

The read-only inventory surface is `op = "list_plugins"` (`CLIENT_API.md` §4.11), which returns one entry per admitted plugin (name, fully-qualified shelf, interaction kind) in router admission order. The writable verbs of the operator shelf — `enable_plugin`, `disable_plugin`, `uninstall_plugin`, `purge_plugin_state`, `reload_catalogue`, `reload_manifest` — are reachable on the wire under the `plugins_admin` capability. The admission engine's `reload_plugin` entry point dispatches on the manifest's `lifecycle.mode` (`frozen` / `reactive-only` / `reload-cleanable`).

## 7. Installation Lifecycle

Two **complementary** ways to get a plugin onto a device; product lines use one or both. What follows is normative for how the **artefact** reaches the path the steward actually scans.

### Strategy A — distribution or system installer

A **first-party** or **OS-level** installer (Debian package, OTA image layer, Yocto recipe, `install.sh`, or vendor-specific runbook) **places the plugin bundle** where it must live—often under `/opt/evo/plugins/...` for system-owned plugins, or directly under `/var/lib/evo/plugins/<name>/` for operator scope—and **adds everything else the product needs**: unit files, udev rules, supplementary `plugins.d` snippets, `CapabilityBoundingSet=`, and any paths outside the single bundle directory. The steward does not run the installer; it only sees the **final** tree. This strategy is how sealed appliances ship curated plugins and platform integration.

### Strategy B — stage folder + `evo-plugin-tool`

The operator (or a web / desktop UI on the device) **uploads** a packed or loose bundle into **`/var/lib/evo/plugin-stage/`** (default staging root; a distribution MAY configure another directory, but that directory **must** remain **outside** the steward’s `search_roots` until the tool promotes the bundle). **`evo-plugin-tool` is then responsible** for the whole promotion path, not the steward:

1. **Unwrap** the archive (`.tar.gz` / `.tar.xz` / `.zip`) or accept an unpacked directory, normalising to a single top-level plugin directory per section 9.
2. **Lint** the manifest and **verify** the signature and trust policy (same rules as the running steward, using the same trust material or flags as `verify`).
3. **Promote** atomically into `/var/lib/evo/plugins/<plugin.name>/` (or another `--to` / configured target that **is** in `search_roots`), with ownership and mode appropriate to the product (e.g. evo service user).
4. **Clean up** the stage copy on success; leave a clear log and no duplicate half-tree under a search root on failure.
5. Optionally **fetch** when `install` is given a URL; same subsequent steps.
6. **Enable** (or instruct the operator to **restart** the steward) per product policy; the documented behaviour today is “steward rediscovers on restart or the tool signals an out-of-band reload policy” (see `STEWARD.md`).

The steward’s **discovery** path is unchanged: it only walks configured `search_roots` (see `CONFIG.md`). The tool must never leave a only-partially-valid bundle in a `search_root`.

### Install (drop-in)

1. Operator places a **ready** plugin directory under `/var/lib/evo/plugins/<n>/` (or another configured search root) **after** the bundle is complete (manifest, artefact, and `manifest.sig` when using signed admission).
2. Steward detects via inotify (or at next startup).
3. Steward validates: manifest schema, contract version, shelf-shape compatibility, signature, trust, prerequisites, resource declaration.
4. On success: plugin is registered, `load` delivered, admission happening emitted.
5. On failure: plugin is recorded as refused with a specific reason, happening emitted.

### Install (via `evo-plugin-tool`, from archive, stage path, or URL)

Operators (or UIs) using **`evo-plugin-tool install`**: source is a **path** in **`plugin-stage/`** (or anywhere readable), a **file** in one of the **archive** formats, or a **URL**; the tool runs **Strategy B** steps above, then the same **drop-in** discovery path applies once the final directory exists. First-party **Strategy A** installs that already wrote under `search_roots` do not require the tool for the bundle itself; they may still use the tool for **`lint`** and **`verify`** in CI.

### Enable / disable

Recorded in steward state. Disabled plugins are not loaded at startup and are unloaded if currently loaded. Enable/disable does not affect installation; the artefact remains on disk.

### Update

1. Operator replaces the plugin directory (or `evo-plugin-tool update` does it).
2. Steward validates the new manifest, including version monotonicity (new version >= old).
3. Steward honours the old plugin's `hot_reload` declaration:
   - `none`: full unload of old, load of new, custody released if warden.
   - `restart`: process restart for out-of-process, re-instantiation for in-process.
   - `live`: `reload_in_place` verb delivered; custody retained.
4. Atomic: either new version loads successfully or old version remains.

### Remove

1. Operator deletes the plugin directory (or `evo-plugin-tool uninstall <n>`).
2. Steward detects, unloads, de-registers.
3. Per-plugin state under `state/` and `credentials/` is preserved unless the operator explicitly purges.

### Purge

Operator-initiated: delete state and credentials as well as the artefact. Separate verb on the `plugins.operator` shelf.

## 8. Third-Party Plugin Promise

A third-party plugin author, without access to evo internals, receives:

| Promise | Mechanism |
|---------|-----------|
| Read the contract. | This document + `PLUGIN_CONTRACT.md` + `CONCEPT.md`. |
| Read stable shelf shapes. | `/opt/evo/catalogue/schemas/` on any device; published in the evo-catalogue-schemas repository. |
| Write a plugin in any language. | Out-of-process transport, standardised wire protocol. |
| Write a plugin in Rust with maximum convenience. | `evo-plugin-sdk` crate. |
| Package with evo-project tools. | `evo-plugin-tool lint`, `sign`, `verify`, `pack` (archives: `.tar.gz` / `.tar.xz` / `.zip`; see §9). |
| Ship to a device. | **Strategy A:** distribution installer writes final paths. **Strategy B:** upload to `plugin-stage/`, then `evo-plugin-tool install` promotes to `plugins/<n>/` (see section 7). Or direct drop-in if the bundle is already complete. |
| Receive a specific admission or refusal reason. | The admission happening carries the reason in structured form. |
| Target versioned shelves. | Shelf shapes are independently versioned; plugins declare which version they satisfy. |
| Isolation from other plugins. | Out-of-process transport guarantees it; in-process plugins are reviewed first-party. |
| Opaque credential storage. | Per-plugin `credentials/` directory, plugin reads/writes, steward does not interpret. |
| A channel for user-interaction requests. | `request_user_interaction` verb, steward routes to consumers. |
| Same admission, lifecycle, fault handling as first-party. | The contract is transport-symmetric and trust-class-symmetric within the limits of each class. |

A third-party author does not receive:

- Access to steward internals.
- Cross-plugin communication.
- Arbitrary OS privilege (trust class and signing key authorisation govern).
- Guaranteed in-process residency (a privilege of platform-class, reserved for first-party).
- Source code of the steward beyond the public SDK.

## 9. SDK and Tooling

**Implementation contract:** normative build decisions (v1 subcommands, `install` rules, trust parity, exit codes, archive list) are in **`PLUGIN_TOOL.md`**. This section remains the high-level product contract.

Provided by the evo project, in this repo:

### `evo-plugin-sdk` (Rust crate)

- Plugin trait definitions (`Plugin`, `Respondent`, `Warden`, `Factory`).
- Manifest struct with serde derivations and TOML parsers.
- Wire protocol types (JSON and CBOR codecs).
- Unix socket protocol client/server scaffolding for out-of-process plugins.
- Testing harness: a mock steward plugins can develop against.

### `evo-plugin-tool` (Rust CLI)

- `lint <plugin-dir>`: validate manifest against schema.
- `sign <plugin-dir> --key <keyfile>`: produce `manifest.sig`.
- `verify <plugin-dir>`: check signature against trust root (local or passed).
- `pack <plugin-dir> --out <path>`: produce a distributable **plugin bundle archive** (see below). The tool selects the format from the file extension, or from an explicit `--format` flag when the path is ambiguous.
- `install <source> [--to <search-root-child>] ...`: end-to-end **Strategy B** (section 7): accept an archive (same formats as **pack**), a local directory, or a **URL**; run **lint** + **verify**; **promote** from **`plugin-stage/`** (or a given path) into the final plugin directory under a configured search root (default: `/var/lib/evo/plugins/<plugin.name>/`); **not** leave partial trees in a `search_root` on failure. Optional flags for trust dirs and trust policy match `verify`. **Enable** / restart policy is product-specific; the tool documents what it can signal.
- `uninstall <n>`: remove artefact from the installed plugin path, preserve state.
- `purge <n>`: remove artefact and state.

#### Plugin bundle archives (`pack` / `install`)

A **plugin bundle** is a single directory on disk (containing `manifest.toml`, the artefact, and `manifest.sig` after signing). **Pack** wraps that directory in a standard archive; **install** unwraps (from a **stage** path, a local file, or a **URL**) and **promotes** into the final `plugins/<name>/` tree per **Strategy B** in section 7. The **inner layout** is identical for every format: one top-level directory per archive (the plugin bundle), not a bare scatter of files at the archive root.

**Supported container / compression formats:**

| Kind | Typical extensions | Role |
|------|-------------------|------|
| **gzip’d tar** | `.tar.gz`, `.tgz` | Default, universal on Unix-like systems, easy streaming. |
| **xz’d tar** | `.tar.xz`, `.txz` | Smaller artefacts, common where xz is already in the build chain (e.g. many Linux distributions). |
| **Zip** | `.zip` | Friendly to **Windows** and to operators using GUI tools; no tar dependency. |

**Normative rules:**

- **Semantic equivalence:** Unpacking any of the three formats for the same input directory yields the same file tree; only the **container and compression** differ. Verification (`verify`) and admission operate on the unpacked tree, not on the archive bitstream.
- **Default:** If the implementation fixes a default when both `--out` and `--format` are omitted, it is **`.tar.gz`**.
- **Discovery:** `install` must recognise all three by **magic bytes** or extension so mis-renamed files still work where feasible (zip and xz have distinct signatures; tar variants share `ustar` after decompression, so extension + `file(1)`-style sniffing is acceptable).

Distributions and CI may standardise on one format for a product line; the evo project tests **all three** in the `evo-plugin-tool` integration matrix so authors are not locked to a single host OS.

### Example plugins

Shipped in `examples/` in this repo:

- `singleton-respondent`: minimal metadata provider.
- `factory-respondent`: a catalogue-instance factory (one instance per detected USB drive, illustrative).
- `singleton-warden`: a minimal playback warden stub.
- `factory-warden`: a session factory (one warden instance per paired peer, illustrative).

Each example is a complete buildable crate with its own manifest and a README pointing back at this document.

## 10. Catalogue Schemas Repository

Shelf shapes are published, versioned, and consumed independently of the steward release cycle. Two surfaces:

- **In-tree skeleton** at `dist/catalogue/schemas/` in the framework source tree. One file per `(rack, shelf, shape)` tuple, naming convention `<rack>/<shelf>.v<N>.toml`. Carries the request types, payload shape, and acceptance criteria for the shape. The framework's admission gate validates a plugin's manifest `target.{shelf,shape}` against the catalogue at admission time (`CATALOGUE.md` §4.2); the schema files in this directory are what a plugin author reads to know what code contract that admission gate translates to. The skeleton today ships the schema for `example.echo` shape 1, the slot the in-tree reference distribution uses.
- **Sibling repository** [`foonerd/evo-catalogue-schemas`](https://github.com/foonerd/evo-catalogue-schemas) holds the brand-neutral framework-tier shelves (the `org.evoframework.*` namespace). The in-tree skeleton keeps `example/echo.v1.toml` as the on-disk shape reference.

Validation tooling: `evo-plugin-tool catalogue lint` validates the catalogue document grammar (racks, shelves, subject types, predicates, inverses, the `shape_supports` discipline). `evo-plugin-tool catalogue validate-shelf-schema` validates the per-shelf schema files.

Distributions may publish their own schema repositories for distribution-specific shelves. A plugin targeting a vendor-specific shelf reads its schema from that vendor distribution's schema publication, validates locally, then packages.

## 11. What This Document Does Not Define

- The steward's internal implementation (subject registry storage, graph walk algorithm, projection composition). That is private.
- The wire protocol's message schemas in full. Those live in `evo-plugin-sdk` as code; humans read the SDK rustdoc.
- Specific shelf shapes. Those live per-distribution, per-rack, in the schemas repository.
- Packaging format for operating-system-level distribution (deb / rpm / image layer). That is distribution-specific.

## 12. Versioning of This Contract

This document describes plugin packaging contract version 1. Subsequent versions are additive within a major revision. A major revision change requires plugins to re-sign and re-submit under the new schema.
