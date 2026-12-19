#!/usr/bin/env bash
# The schemas release is published like the other four: through its
# public checkout, with the same flags.
#
# The cutter hands the schemas promote the public checkout, the
# release-plane checkout, the channel and the signing key, and every
# flag it hands the other promotes: --dry-run, --no-push,
# --allow-retag, --prev-tag. A config that names no public schemas
# checkout refuses before anything is read from a repository.
#
# The shipped lines of the schemas step are extracted from
# cut-release.sh and run against a stand-in promote that records what
# it was given. A copy of the lines in this file would not pin the
# cutter.

# The settings and the log, die and pre-tag stand-ins are read by the
# extracted lines, which shellcheck cannot see.
# shellcheck disable=SC2034,SC2329

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CUTTER="${SCRIPT_DIR}/../cut-release.sh"

PASS=0
FAIL=0
pass() { echo "PASS  $*"; PASS=$((PASS + 1)); }
fail() { echo "FAIL  $*"; FAIL=$((FAIL + 1)); }

STEP="$(awk '
    /^log "=== Step 1\/5: evo-catalogue-schemas ==="$/ { on = 1 }
    /^# ---- Step 2: evo-core ----$/ { on = 0 }
    on { print }
' "${CUTTER}")"
if [[ -z "${STEP}" ]] || ! grep -Fq 'scripts/release/promote.sh' <<<"${STEP}"; then
    echo "FAIL  the schemas step is not in ${CUTTER} between its markers" >&2
    exit 1
fi
# The lines are run, so they are looked at first: they may call the
# pre-tag check and the promote, and nothing that pushes.
if grep -qE '(^|[^-])\b(git( -C [^ ]+)? push|gh (release|workflow))\b' <<<"${STEP}"; then
    echo "FAIL  the schemas step cut for this test holds a push or a gh command" >&2
    exit 1
fi

WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT
TAG="v9.9.9.9"

# A stand-in schemas checkout whose promote records its arguments,
# one per line, and answers with PROMOTE_RC.
build() {
    rm -rf "${WORK}/eng" "${WORK}/arts" "${WORK}/args" "${WORK}/pre-tag"
    mkdir -p "${WORK}/eng/scripts/release" "${WORK}/arts/channels" "${WORK}/pub"
    cat > "${WORK}/eng/scripts/release/promote.sh" <<STUB
#!/usr/bin/env bash
printf '%s\n' "\$@" > "${WORK}/args"
exit "\${PROMOTE_RC:-0}"
STUB
    for channel in "$@"; do : > "${WORK}/arts/channels/${channel}.toml"; done
}

# run_step CHANNEL FLAGS... — the extracted lines, in a subshell.
run_step() {
    local channel="$1"; shift
    (
        set -euo pipefail
        log() { :; }
        die() { echo "REFUSE: $*" >&2; exit 1; }
        run_pre_tag_check() { printf '%s\n' "$@" > "${WORK}/pre-tag"; }
        SCHEMAS_ENG="${WORK}/eng" SCHEMAS_PUB="${WORK}/pub" SCHEMAS_ARTS="${WORK}/arts"
        CHANNEL="${channel}" RELEASE_KEY="${WORK}/key.pem"
        PROMOTE_FLAGS=("$@")
        eval "${STEP}"
    ) >"${WORK}/out" 2>&1
}
args() { tr '\n' ' ' < "${WORK}/args"; }

build dev
if run_step dev; then
    want="--tag ${TAG} --public-repo ${WORK}/pub --artefacts-repo ${WORK}/arts --channel dev --signing-key ${WORK}/key.pem "
    if [[ "$(args)" == "${want}" ]]; then
        pass "the schemas promote is given the public checkout, the release plane, the channel and the key"
    else
        fail "the schemas promote was given: $(args)"
    fi
    if [[ "$(tr '\n' ' ' < "${WORK}/pre-tag")" == "${WORK}/eng evo-catalogue-schemas " ]]; then
        pass "the schemas pre-tag check runs before the promote"
    else
        fail "the schemas pre-tag check was not run on the schemas checkout"
    fi
else
    fail "the schemas step failed with no flags: $(cat "${WORK}/out")"
fi

build dev
if run_step dev --dry-run --no-push --allow-retag --prev-tag v9.9.9.8 \
    && [[ "$(args)" == *"--signing-key ${WORK}/key.pem --dry-run --no-push --allow-retag --prev-tag v9.9.9.8 " ]]; then
    pass "every flag the other promotes get reaches the schemas promote"
else
    fail "flags were not handed on: $(args 2>/dev/null || true)"
fi

build dev
if run_step test && [[ "$(args)" == *"--channel dev "* ]]; then
    pass "a channel the release plane does not seed falls back to dev"
else
    fail "channel fallback: $(args 2>/dev/null || true)"
fi

build dev test
if run_step test && [[ "$(args)" == *"--channel test "* ]]; then
    pass "a channel the release plane seeds is used"
else
    fail "seeded channel: $(args 2>/dev/null || true)"
fi

build dev
if PROMOTE_RC=4 run_step dev; then
    fail "a refused schemas promote did not stop the cut"
elif grep -Fq "REFUSE: evo-catalogue-schemas promote failed" "${WORK}/out"; then
    pass "a refused schemas promote stops the cut"
else
    fail "a refused schemas promote stopped the cut without saying so"
fi

# The cutter itself: a config without the public schemas checkout.
cat > "${WORK}/no-public.toml" <<EOF
[repos.evo-catalogue-schemas]
eng = "${WORK}/eng"
artefacts = "${WORK}/arts"
EOF
rc=0
bash "${CUTTER}" --tag "${TAG}" --config "${WORK}/no-public.toml" --dry-run >"${WORK}/out" 2>&1 || rc=$?
if [[ ${rc} -ne 0 ]] && grep -Fq "REFUSE: config must name repos.evo-catalogue-schemas.public" "${WORK}/out"; then
    pass "a config without the public schemas checkout refuses, and says which key"
else
    fail "a config without the public schemas checkout: exit ${rc}: $(tail -n 2 "${WORK}/out")"
fi

# No leftover of the schemas-only flag list.
if grep -q 'SCHEMAS_PROMOTE_FLAGS' "${CUTTER}"; then
    fail "the cutter still builds a separate flag list for schemas"
else
    pass "one flag list for every promote"
fi

echo
echo "cut-schemas-promote: ${PASS} passed, ${FAIL} failed"
[[ ${FAIL} -eq 0 ]]
