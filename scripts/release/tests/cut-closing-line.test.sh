#!/usr/bin/env bash
# The last line of a cut says what that run did, and no more.
#
# A run with --dry-run or --no-push pushes nothing and starts no
# public build; a run with --skip-public-cut pushes and starts no
# public build. Only a full run reports the cut complete with its
# pieces and bake.
#
# The shipped function is extracted from cut-release.sh. A copy of it
# in this file would not pin the cutter.

# The settings are read by the extracted function, which shellcheck
# cannot see.
# shellcheck disable=SC2016,SC2034

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CUTTER="${SCRIPT_DIR}/../cut-release.sh"

PASS=0
FAIL=0
pass() { echo "PASS  $*"; PASS=$((PASS + 1)); }
fail() { echo "FAIL  $*"; FAIL=$((FAIL + 1)); }

FN="$(awk '$0 == "closing_line() {" { on = 1 } on { print } on && /^\}$/ { exit }' "${CUTTER}")"
if [[ -z "${FN}" ]]; then
    echo "FAIL  closing_line is not in ${CUTTER}" >&2
    exit 1
fi
# The function is run, so it is looked at first: it may only test
# the three settings and print.
if grep -vE '^(closing_line\(\) \{|\}|    (if|elif) \(\( (DRY_RUN|NO_PUSH|SKIP_PUBLIC_CUT) == 1 \)\); then|    else|    fi|        echo "[^`$]*(\$\{(CUT_V|TAG)\}[^`$]*)*")$' <<<"${FN}" | grep -q .; then
    echo "FAIL  closing_line cut for this test does more than test three settings and print" >&2
    exit 1
fi

# line DRY_RUN NO_PUSH SKIP_PUBLIC_CUT
line() {
    (
        DRY_RUN="$1" NO_PUSH="$2" SKIP_PUBLIC_CUT="$3"
        CUT_V="9.9.9.9" TAG="v9.9.9.9"
        eval "${FN}"
        closing_line
    )
}
claims_public_build() { grep -qiE 'complete|pieces|bake' <<<"$1"; }

full="$(line 0 0 0)"
if claims_public_build "${full}" && grep -Fq "v9.9.9.9" <<<"${full}"; then
    pass "a full run reports the cut complete with its pieces and bake"
else
    fail "a full run says: ${full}"
fi

# quiet WHAT SAYS DRY_RUN NO_PUSH SKIP_PUBLIC_CUT
quiet() {
    local what="$1" says="$2" got
    got="$(line "$3" "$4" "$5")"
    if claims_public_build "${got}"; then
        fail "${what} reports a public build: ${got}"
    elif grep -Fq "${says}" <<<"${got}" && grep -Fq "v9.9.9.9" <<<"${got}"; then
        pass "${what} says what it did"
    else
        fail "${what} says: ${got}"
    fi
}
quiet "--dry-run" "nothing was pushed and no public build was started" 1 0 0
quiet "--no-push" "nothing was pushed and no public build was started" 0 1 0
quiet "--skip-public-cut" "were not started" 0 0 1
quiet "--no-push with --skip-public-cut" "nothing was pushed and no public build was started" 0 1 1
quiet "--dry-run with --skip-public-cut" "nothing was pushed and no public build was started" 1 0 1

# The cutter itself: the function's answer is its last line, and no
# other line reports a finished cut.
if [[ "$(tail -n 1 "${CUTTER}")" == 'log "$(closing_line)"' ]]; then
    pass "the cutter ends with the closing line"
else
    fail "the cutter ends with: $(tail -n 1 "${CUTTER}")"
fi
outside="$(grep -n -F 'PASS. cut(' "${CUTTER}" | grep -v '^[0-9]*:        echo "PASS\. ' || true)"
if [[ -z "${outside}" ]]; then
    pass "no other line reports a finished cut"
else
    fail "a finished cut is also reported at: ${outside}"
fi

echo
echo "cut-closing-line: ${PASS} passed, ${FAIL} failed"
[[ ${FAIL} -eq 0 ]]
