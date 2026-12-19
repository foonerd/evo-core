#!/usr/bin/env bash
#
# check-public-leaks.sh — fail-fast guard against journal-voice leaks
# in framework source. Run before every commit that touches
# crates/evo*, crates/evo-plugin-sdk*, crates/evo-plugin-tool*,
# acceptance/, scripts/, or dist/. Run by CI on every PR.
#
# Catches the failure modes that have bitten this codebase before:
#
#   1. ADR references in source / config / SQL / scripts. The
#      framework source is published to the public release repo via
#      squash-and-scrub; ADR identifiers must not appear in the
#      shipped artefacts. Rewrite the constraint descriptively
#      ("plugin-defined ledger ids are not permitted") rather than
#      "(per ADR-XXXX)".
#
#   2. Internal-repo path references (the engineering-side
#      decision repository, its session log, its risk register, its
#      scope document, its parked-decisions file, its vendor
#      extension catalogue). These files live only in the engineering
#      repository; mentioning them in source leaks process narrative
#      that the public release should not carry.
#
#   3. The literal string "closure-debt" / "closure debt" — a
#      release-prep narrative term that describes how engineering
#      thinks about prior-release follow-on work, not a property of
#      the framework. Source code should describe the framework's
#      current behaviour, not its release history.
#
# Private identifiers are a second class, and none of them is
# written here: the addresses, host names, accounts and network
# names of the infrastructure a release is validated on, and
# maintainer contact details. A gate that spells them out publishes
# them. They are read from the private identifier list (see
# private-identifiers.sh) and looked for in every file of the tree,
# whatever its directory or extension, the guard scripts included,
# and in the path names. A release step that cannot read the list
# fails.
#
# Usage:
#   check-public-leaks.sh [--public-classes-only]
#
# --public-classes-only skips the private classes and says so in the
# verdict. It is for a checkout that cannot hold the private list,
# such as a contributor's clone of the public repository. No release
# step passes it.
#
# Exits 0 when clean. Exits 1 with a punch list when any pattern
# matches, when the private identifier list cannot be read, or when
# the tree holds no file to read. Exits 2 on a usage error. The
# journal-voice patterns are intentionally tight: for them this gate
# is a discipline reinforcement, not a style checker, and false
# positives are worse than false negatives at this scope.

set -eo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${REPO_ROOT}"

# The name the private identifier list knows this repository by.
GATE_REPO="evo-core"

# shellcheck source=scripts/preflight/private-identifiers.sh
source "${REPO_ROOT}/scripts/preflight/private-identifiers.sh"

PUBLIC_ONLY=0
case "${1:-}" in
    "") ;;
    --public-classes-only) PUBLIC_ONLY=1 ;;
    *)
        echo "usage: check-public-leaks.sh [--public-classes-only]" >&2
        exit 2
        ;;
esac

# The private classes are read before anything is scanned: a release
# step that cannot read them has no business reporting on the rest.
PRIVATE_LABELS=()
PRIVATE_PATTERNS=()
if [[ ${PUBLIC_ONLY} -eq 0 ]]; then
    if ! load_private_identifiers "${GATE_REPO}"; then
        echo "public-leak check: FAILED, the private identifier list could not be read." >&2
        echo "Every release step reads it. --public-classes-only is for a checkout" >&2
        echo "that cannot hold the list, and proves the journal-voice classes only." >&2
        exit 1
    fi
fi

# Scopes to scan. Excludes the engineering-side journal repo
# (which is a sibling, not under this repo) and the test-data
# trees inside acceptance fixtures whose payload strings legitimately
# encode framework version references.
SCAN_PATHS=(
    "crates/evo"
    "crates/evo-plugin-sdk"
    "crates/evo-plugin-tool"
    "crates/evo-trust"
    "crates/evo-acceptance"
    "crates/evo-acceptance-synthetic"
    "crates/evo-acceptance-distribution"
    "crates/evo-coalesce-labels"
    "crates/evo-os-clock"
    "crates/evo-loom"
    "crates/evo-example-admin"
    "crates/evo-example-distribution"
    "crates/evo-example-echo"
    "crates/evo-example-factory"
    "crates/evo-example-warden"
    "crates/evo-plugin-test"
    "acceptance"
    "scripts"
    "dist"
)

# File extensions to scan.
SCAN_EXTS=(
    "*.rs"
    "*.toml"
    "*.md"
    "*.sql"
    "*.sh"
    "*.json"
    "*.yaml"
    "*.yml"
)

# Build a single grep include argument list.
INCLUDE_ARGS=()
for ext in "${SCAN_EXTS[@]}"; do
    INCLUDE_ARGS+=("--include=${ext}")
done

# Build a single grep exclude argument list (skip generated /
# build trees that may temporarily contain reformatted output).
EXCLUDE_ARGS=(
    "--exclude-dir=target"
    "--exclude-dir=.cargo"
    "--exclude-dir=node_modules"
    # The guard family: this script encodes the patterns it scans
    # for, and the control beside it carries the samples it plants
    # to prove each class fires. Excluding both by exact filename is
    # the only way either can co-exist with the gate.
    "--exclude=check-public-leaks.sh"
    "--exclude=check-public-leaks-positive.sh"
)

declare -a FAILURES=()

scan_pattern() {
    local label="$1"
    local pattern="$2"
    local hits
    hits=$(grep -rEn "${pattern}" \
        "${INCLUDE_ARGS[@]}" "${EXCLUDE_ARGS[@]}" \
        "${SCAN_PATHS[@]}" 2>/dev/null || true)
    if [[ -n "${hits}" ]]; then
        FAILURES+=("=== ${label} ===")
        FAILURES+=("${hits}")
        FAILURES+=("")
    fi
}

# Pattern 1: ADR-XXXX references (case-insensitive on the prefix
# so adr-0091 in a marker string is also caught).
scan_pattern \
    "ADR identifiers in source (rewrite descriptively)" \
    '[Aa][Dd][Rr]-[0-9]{3,}'

# Pattern 2: Engineering-side repository path references. The exact
# repository names are deliberately not hard-coded in this script
# (so the script does not itself encode them). Patterns target the
# document filenames that live only in that repository.
scan_pattern \
    "Engineering-side document filenames in source" \
    '\b(SESSION_LOG|RISKS|PARKED_DECISIONS|V0\.[0-9]+\.[0-9]+_SCOPE|VENDOR_EXTENSION_OPTIONS)\b'

# Pattern 3: "closure-debt" release-prep narrative term.
scan_pattern \
    "Release-prep narrative term 'closure-debt' (rewrite as the framework property)" \
    'closure-debt|closure debt'

# Pattern 4: Buildout-phase identifiers. "Phase 1.E", "Phase 2.K",
# "Phase A.1", etc. Refer to engineering-side phased plan documents
# that the public reader cannot consult. Rewrite as descriptive
# prose naming the framework primitive or behaviour the phase
# delivered.
scan_pattern \
    "Buildout-phase identifiers (Phase X.Y) — rewrite descriptively" \
    'Phase [0-9]+\.[A-Za-z0-9]+|Phase [A-Z]\.[0-9]+'

# Pattern 5: Parked-decision identifiers. Register entries live
# on the engineering side only.
scan_pattern \
    "Parked-decision identifiers (PD-NNN) — rewrite descriptively" \
    '\bPD-[0-9]+\b'

# Pattern 6: Risk-register identifiers. Register entries live on
# the engineering side only. Three-digit threshold avoids false
# matches on legitimate version-style tokens (R-1.2.3 etc.) and
# on the literal "R-NNN" pattern strings inside this script.
scan_pattern \
    "Risk-register identifiers (R-NNN) — rewrite descriptively" \
    '\bR-[0-9]{3,}\b'

# Pattern 7: GAPS references — engineering-side gaps document.
scan_pattern \
    "GAPS document references — rewrite descriptively" \
    '\bGAPS\b'

# Private identifiers: every file of the tree. In a git checkout
# that is every committed path; in a plain directory, such as the
# staging tree a promote extracts from the tag, every file found
# there. Which of the two this is is decided by whether this
# directory is the top of a git checkout, never by whether a listing
# came back empty: an empty listing is a failure, not a pass.
ALL_FILES=()
if [[ ${PUBLIC_ONLY} -eq 0 ]]; then
    top="$(git rev-parse --show-toplevel 2>/dev/null || true)"
    if [[ -n "${top}" && "$(cd "${top}" && pwd -P)" == "$(pwd -P)" ]]; then
        SUBJECT="committed paths"
        mapfile -d '' -t ALL_FILES < <(git ls-files -z)
    else
        SUBJECT="files"
        mapfile -d '' -t ALL_FILES < <(find . -name .git -prune -o -type f -print0 \
            | sed -z 's#^\./##' | sort -z)
    fi
    if [[ ${#ALL_FILES[@]} -eq 0 ]]; then
        echo "public-leak check: FAILED, no file to scan (${SUBJECT})." >&2
        echo "A gate that read nothing has shown nothing." >&2
        exit 1
    fi
fi

scan_private() {
    local label="$1" pattern="$2" hits names
    hits=$(printf '%s\0' "${ALL_FILES[@]}" \
        | xargs -0 grep -HnIE -- "${pattern}" 2>/dev/null || true)
    # The path names themselves: a published tree publishes them too.
    names=$(printf '%s\n' "${ALL_FILES[@]}" | grep -E -- "${pattern}" || true)
    if [[ -n "${names}" ]]; then
        names=$(printf '%s\n' "${names}" | sed 's/^/(path name) /')
        hits="${hits:+${hits}
}${names}"
    fi
    if [[ -n "${hits}" ]]; then
        FAILURES+=("=== ${label} ===")
        FAILURES+=("${hits}")
        FAILURES+=("")
    fi
}

for i in "${!PRIVATE_PATTERNS[@]}"; do
    scan_private "${PRIVATE_LABELS[$i]}" "${PRIVATE_PATTERNS[$i]}"
done

if [[ ${#FAILURES[@]} -gt 0 ]]; then
    echo
    echo "PUBLIC-LEAK CHECK FAILED."
    echo
    echo "The patterns below appear in framework source / config / scripts."
    echo "These trees ship to the public release repository; rewrite the"
    echo "matching lines as descriptive prose (state the constraint or the"
    echo "framework's current behaviour, not which engineering document"
    echo "decided it or which release first surfaced it)."
    echo
    printf '%s\n' "${FAILURES[@]}"
    echo
    echo "Run again after rewriting; the gate exits 0 only when zero hits."
    exit 1
fi

if [[ ${PUBLIC_ONLY} -eq 1 ]]; then
    echo "public-leak check: clean (private identifier list not read: journal-voice classes only)."
else
    echo "public-leak check: clean (${#PRIVATE_PATTERNS[@]} private identifier classes read over ${#ALL_FILES[@]} ${SUBJECT})."
fi
