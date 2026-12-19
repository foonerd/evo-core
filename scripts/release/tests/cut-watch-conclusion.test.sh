#!/usr/bin/env bash
# A rate limit on the cut watch is not a failed cut.
# gh run watch exits non-zero when the Actions API refuses a poll
# (HTTP 403) while the run is still going. The cutter then reads the
# same run id with gh run view until it has a conclusion: success
# passes, any other conclusion fails, and cut.yml is never dispatched
# again. The same holds before a run id exists: a refused gh run list
# is read again, inside the bound that already limits the wait.
#
# The shipped function is extracted from cut-release.sh and run
# against a fake gh on PATH. A copy of the function in this file
# would not pin the cutter.

# The poll settings and the log and die stand-ins are read by the
# extracted function, which shellcheck cannot see.
# shellcheck disable=SC2034,SC2329

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CUTTER="${SCRIPT_DIR}/../cut-release.sh"

PASS=0
FAIL=0
pass() { echo "PASS  $*"; PASS=$((PASS + 1)); }
fail() { echo "FAIL  $*"; FAIL=$((FAIL + 1)); }

FN="$(awk '/^watch_run_to_conclusion\(\) \{$/ { on = 1 } on { print } on && /^\}$/ { exit }' "${CUTTER}")"
if [[ -z "${FN}" ]]; then
    echo "FAIL  watch_run_to_conclusion is not in ${CUTTER}" >&2
    exit 1
fi

WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT
mkdir -p "${WORK}/bin"

# Fake gh. WATCH_RC is the exit of "run watch". VIEWS is a space
# separated script for "run view": "403" fails like a refused call,
# anything else is the "<status> <conclusion>" line it prints.
cat > "${WORK}/bin/gh" <<'GH'
#!/usr/bin/env bash
echo "gh $*" >> "${CALLS}"
case "$1 $2" in
    "run watch")
        [[ "${WATCH_RC}" == 0 ]] || echo "HTTP 403: API rate limit exceeded" >&2
        exit "${WATCH_RC}"
        ;;
    "run view")
        n="$(grep -c '^gh run view' "${CALLS}")"
        IFS='|' read -r -a seq <<<"${VIEWS}"
        i=$((n - 1)); (( i < ${#seq[@]} )) || i=$(( ${#seq[@]} - 1 ))
        v="${seq[$i]}"
        if [[ "${v}" == 403 ]]; then
            echo "HTTP 403: API rate limit exceeded" >&2
            exit 1
        fi
        echo "${v}"
        ;;
    "run list")
        n="$(grep -c '^gh run list' "${CALLS}")"
        IFS='|' read -r -a seq <<<"${LISTS:-}"
        i=$((n - 1)); (( i < ${#seq[@]} )) || i=$(( ${#seq[@]} - 1 ))
        v="${seq[$i]:-}"
        if [[ "${v}" == 403 ]]; then
            echo "HTTP 403: API rate limit exceeded" >&2
            exit 1
        fi
        echo "${v}"
        ;;
    "workflow run") exit 0 ;;
esac
GH
chmod +x "${WORK}/bin/gh"

FN_LIST="$(awk '/^watch_workflow_run\(\) \{$/ { on = 1 } on { print } on && /^\}$/ { exit }' "${CUTTER}")"
[[ -n "${FN_LIST}" ]] || { echo "FAIL  watch_workflow_run is not in ${CUTTER}" >&2; exit 1; }

# runlist <lists> <views> -> RC, CALLS. Whole watch_workflow_run, no waiting.
runlist() {
    CALLS="${WORK}/calls"; : > "${CALLS}"
    set +e
    (
        export PATH="${WORK}/bin:${PATH}" CALLS WATCH_RC=1 LISTS="$1" VIEWS="$2"
        WATCH_VIEW_POLL_SECS=0
        WATCH_VIEW_MAX_POLLS=6
        sleep() { :; }
        log() { echo "log: $*" >&2; }
        die() { echo "REFUSE: $*" >&2; exit 1; }
        eval "${FN}"
        eval "${FN_LIST}"
        watch_workflow_run foonerd/evo-device-audio cut.yml "cut.yml" 0
    ) >"${WORK}/out" 2>&1
    RC=$?
    set -e
}

# run <watch rc> <views> -> sets RC and CALLS
run() {
    CALLS="${WORK}/calls"; : > "${CALLS}"
    set +e
    (
        export PATH="${WORK}/bin:${PATH}" CALLS WATCH_RC="$1" VIEWS="$2"
        WATCH_VIEW_POLL_SECS=0
        WATCH_VIEW_MAX_POLLS="${3:-6}"
        log() { :; }
        die() { echo "REFUSE: $*" >&2; exit 1; }
        eval "${FN}"
        watch_run_to_conclusion foonerd/evo-device-audio 4242 "cut.yml"
    ) >"${WORK}/out" 2>&1
    RC=$?
    set -e
}

# The reported case: the watch is refused, the run had succeeded.
run 1 "completed success"
[[ "${RC}" == 0 ]] && pass "a refused watch on a run that succeeded passes the cut" \
    || fail "a refused watch on a successful run returned ${RC}"
grep -q '^gh run view 4242 ' "${CALLS}" \
    && pass "the conclusion is read from the same run id" \
    || fail "the run was not read by id 4242"
grep -q '^gh workflow run' "${CALLS}" \
    && fail "cut.yml was dispatched again" \
    || pass "cut.yml is not dispatched again"

# The read is refused too, then answers.
run 1 "403|403|completed success"
[[ "${RC}" == 0 ]] && pass "a refused read is retried until the run concludes" \
    || fail "a refused read then success returned ${RC}"
[[ "$(grep -c '^gh run view' "${CALLS}")" == 3 ]] \
    && pass "the run was read three times" \
    || fail "read count was $(grep -c '^gh run view' "${CALLS}")"

# The run is still going when the watch is refused.
run 1 "in_progress |in_progress |completed success"
[[ "${RC}" == 0 ]] && pass "a run still in progress is read again until it concludes" \
    || fail "in_progress then success returned ${RC}"

# A failed run still fails the cut.
run 1 "completed failure"
[[ "${RC}" != 0 ]] && pass "a run that concluded failure fails the cut" \
    || fail "a failed run passed the cut"
grep -q 'failure' "${WORK}/out" \
    && pass "the refusal names the conclusion" \
    || fail "the refusal did not name the conclusion"
run 1 "403|completed cancelled"
[[ "${RC}" != 0 ]] && pass "a cancelled run fails the cut" \
    || fail "a cancelled run passed the cut"

# A watch that passes needs no read.
run 0 "completed failure"
[[ "${RC}" == 0 ]] && pass "a watch that exits 0 passes without a read" \
    || fail "a passing watch returned ${RC}"
grep -q '^gh run view' "${CALLS}" \
    && fail "a passing watch still read the run" \
    || pass "a passing watch does not read the run"

# No conclusion ever: bounded, then it fails.
run 1 "403" 3
[[ "${RC}" != 0 ]] && pass "a run that never answers fails after a bounded number of reads" \
    || fail "an unanswered run passed the cut"
[[ "$(grep -c '^gh run view' "${CALLS}")" == 3 ]] \
    && pass "the bound is the read count" \
    || fail "read count was $(grep -c '^gh run view' "${CALLS}")"

# Before a run id exists: the list is refused, then it answers.
runlist "403|4242" "completed success"
[[ "${RC}" == 0 ]] && pass "a refused run list is read again and the cut goes on" \
    || fail "a refused list then an id returned ${RC}"
grep -q '^gh run watch 4242 ' "${CALLS}" \
    && pass "the run found after the refused list is the one watched" \
    || fail "run 4242 was not watched after the refused list"
grep -q '^gh workflow run' "${CALLS}" \
    && fail "cut.yml was dispatched again after a refused list" \
    || pass "a refused list does not dispatch cut.yml again"
[[ "$(grep -c '^gh run list' "${CALLS}")" == 2 ]] \
    && pass "the list was read twice" \
    || fail "list read count was $(grep -c '^gh run list' "${CALLS}")"

runlist "403|403|403||4242" "completed success"
[[ "${RC}" == 0 ]] && pass "several refused lists and an empty list are read through" \
    || fail "403,403,403,empty,id returned ${RC}"

# The wait for an id keeps its bound: a list that is always refused fails.
runlist "403" "completed success"
[[ "${RC}" != 0 ]] && pass "a list that is always refused fails at the existing bound" \
    || fail "an always-refused list passed the cut"
[[ "$(grep -c '^gh run list' "${CALLS}")" == 180 ]] \
    && pass "the bound is the 180 reads that were already there" \
    || fail "list read count was $(grep -c '^gh run list' "${CALLS}")"
grep -q '180 list reads refused' "${WORK}/out" \
    && pass "the refusal says how many list reads were refused" \
    || fail "the refusal did not count the refused reads"

# A failed run found after a refused list still fails the cut.
runlist "403|4242" "completed failure"
[[ "${RC}" != 0 ]] && pass "a failed run found after a refused list fails the cut" \
    || fail "a failed run passed after a refused list"

# The shipped watch step goes through the function.
if awk '/^watch_workflow_run\(\) \{$/ { on = 1 } on { print } on && /^\}$/ { exit }' "${CUTTER}" \
    | grep -q 'watch_run_to_conclusion "\${repo}" "\${run_id}"'; then
    pass "watch_workflow_run hands its run id to watch_run_to_conclusion"
else
    fail "watch_workflow_run does not call watch_run_to_conclusion"
fi
if awk '/^watch_workflow_run\(\) \{$/ { on = 1 } on { print } on && /^\}$/ { exit }' "${CUTTER}" \
    | grep -q 'gh run watch'; then
    fail "watch_workflow_run still calls gh run watch directly"
else
    pass "watch_workflow_run has no direct gh run watch"
fi

echo "summary: ${PASS} passed, ${FAIL} failed"
[[ "${FAIL}" -eq 0 ]]
