#!/usr/bin/env bash
# The cutter must refuse, before dispatch, a public tag whose
# publish-pieces.yml cannot mint the two updater helpers.
# promote keeps that public file and strips the eng copy. cut.yml
# then dispatches the tag file and wait-slots polls for 7200s.
#
# The shipped predicate is extracted from cut-release.sh. A copy of
# the check in this file would not pin the cutter.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CUTTER="${SCRIPT_DIR}/../cut-release.sh"

PASS=0
FAIL=0
pass() { echo "PASS  $*"; PASS=$((PASS + 1)); }
fail() { echo "FAIL  $*"; FAIL=$((FAIL + 1)); }

FN="$(awk '/^public_mint_workflow_gaps\(\) \{$/ { on = 1 } on { print } on && /^\}$/ { exit }' "${CUTTER}")"
if [[ -z "${FN}" ]]; then
    echo "FAIL  public_mint_workflow_gaps is not in ${CUTTER}" >&2
    exit 1
fi
eval "${FN}"

GOOD="$(cat <<'EOF'
cross build --release --target "$TARGET" \
  -p evo-apply-update --bin evo-apply-update --bin evo-apply-update-worker
for helper in evo-apply-update evo-apply-update-worker; do
  cp "$hsrc" "$hdst"
done
EOF
)"

STUCK="$(cat <<'EOF'
cross build --release --target "$TARGET" \
  -p evo-device-audio --bin evo-device-audio
cp target/release/evo-device-audio "$STAGE/"
EOF
)"

gaps="$(public_mint_workflow_gaps "${GOOD}")"
[[ -z "${gaps}" ]] && pass "a workflow that builds and stages both helpers has no gaps" \
    || fail "the good workflow reported gaps: ${gaps}"

gaps="$(public_mint_workflow_gaps "${STUCK}")"
[[ -n "${gaps}" ]] && pass "the v0.1.13.6-shaped workflow is a gap" \
    || fail "the stuck workflow reported no gaps"
grep -q 'no cross-build of -p evo-apply-update' <<<"${gaps}" \
    && pass "the stuck workflow names the missing cross-build" \
    || fail "the stuck workflow did not name the missing cross-build"
grep -q 'no stage loop for both helpers' <<<"${gaps}" \
    && pass "the stuck workflow names the missing stage loop" \
    || fail "the stuck workflow did not name the missing stage loop"

gaps="$(public_mint_workflow_gaps "")"
[[ "${gaps}" == "publish-pieces.yml is empty" ]] && pass "an empty workflow is a gap" \
    || fail "an empty workflow reported: ${gaps}"

# Build without the stage loop still cannot fill an append-only slot.
HALF="$(cat <<'EOF'
-p evo-apply-update --bin evo-apply-update --bin evo-apply-update-worker
EOF
)"
gaps="$(public_mint_workflow_gaps "${HALF}")"
[[ "${gaps}" == "no stage loop for both helpers" ]] && pass "a build that does not stage the helpers is a gap" \
    || fail "the half workflow reported: ${gaps}"

if grep -q 'refuse_public_mint_before_wait' "${CUTTER}" \
    && grep -n -A 25 '^dispatch_public_cut()' "${CUTTER}" | grep -q 'refuse_public_mint_before_wait'; then
    pass "dispatch_public_cut calls the refuse before gh workflow run"
else
    fail "dispatch_public_cut does not refuse before dispatch"
fi

if grep -q 'refs/tags/${TAG}:.github/workflows/publish-pieces.yml' "${CUTTER}"; then
    pass "the refuse reads the tag workflow, not the eng copy"
else
    fail "the refuse does not read refs/tags publish-pieces.yml"
fi

echo "summary: ${PASS} passed, ${FAIL} failed"
[[ "${FAIL}" -eq 0 ]]
