#!/usr/bin/env bash
# An eng branch leaves only through the remote named for its
# checkout, and only after every such remote has been shown private.
#
# In a checkout that tracks both the private and the public
# repository, `origin` can be the public one. The cutter pushes
# through the remote its config names per checkout, asks
# check-eng-push-targets.sh first, pushes nothing when that refuses,
# and skips a checkout whose remote is `none`.
#
# The shipped function is extracted from cut-release.sh and run
# against local bare repositories. A copy of the function in this
# file would not pin the cutter. The privacy check itself is a
# stand-in here; test-check-eng-push-targets.sh covers it.

# The settings and the log and die stand-ins are read by the
# extracted function, which shellcheck cannot see.
# shellcheck disable=SC2034,SC2329

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CUTTER="${SCRIPT_DIR}/../cut-release.sh"

PASS=0
FAIL=0
pass() { echo "PASS  $*"; PASS=$((PASS + 1)); }
fail() { echo "FAIL  $*"; FAIL=$((FAIL + 1)); }

FN="$(awk '/^push_eng_refs\(\) \{$/ { on = 1 } on { print } on && /^\}$/ { exit }' "${CUTTER}")"
if [[ -z "${FN}" ]]; then
    echo "FAIL  push_eng_refs is not in ${CUTTER}" >&2
    exit 1
fi

WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT
TAG="v9.9.9.9"

# Stand-in for the privacy check: records what it was asked and
# answers with CHECK_RC.
mkdir -p "${WORK}/scripts"
cat > "${WORK}/scripts/check-eng-push-targets.sh" <<STUB
#!/usr/bin/env bash
printf '%s\n' "\$@" > "${WORK}/check-args"
exit "\${CHECK_RC:-0}"
STUB

bare() { git init -q --bare "${WORK}/remotes/$1.git"; }
refs() { git -C "${WORK}/remotes/$1.git" for-each-ref --format='%(refname)' | sort | tr '\n' ' '; }
expect_refs() {  # remote expected-refs description
    local got
    got="$(refs "$1")"
    if [[ "${got}" == "$2" ]]; then pass "$3"; else fail "$3 ($1 holds: ${got:-nothing})"; fi
}
remote_tag() { git -C "${WORK}/remotes/kiosk-private.git" rev-parse "refs/tags/${TAG}"; }
checkout() {  # name
    git init -q -b "${TAG}" "${WORK}/eng/$1"
    git -C "${WORK}/eng/$1" -c user.name=test -c user.email=test@invalid \
        commit -q --allow-empty -m "cut"
}

# Five eng checkouts shaped like the real ones.
build() {
    rm -rf "${WORK}/remotes" "${WORK}/eng" "${WORK}/check-args"
    mkdir -p "${WORK}/remotes" "${WORK}/eng"
    for r in schemas-public core-private audio-public audio-private ui-private kiosk-private; do bare "${r}"; done
    for c in schemas core audio ui kiosk; do checkout "${c}"; done
    git -C "${WORK}/eng/schemas" remote add origin "${WORK}/remotes/schemas-public.git"
    git -C "${WORK}/eng/core"    remote add origin "${WORK}/remotes/core-private.git"
    git -C "${WORK}/eng/audio"   remote add origin "${WORK}/remotes/audio-public.git"
    git -C "${WORK}/eng/audio"   remote add eng    "${WORK}/remotes/audio-private.git"
    git -C "${WORK}/eng/ui"      remote add origin "${WORK}/remotes/ui-private.git"
    git -C "${WORK}/eng/kiosk"   remote add origin "${WORK}/remotes/kiosk-private.git"
    git -C "${WORK}/eng/kiosk" tag "${TAG}"
}

# Run the shipped function. Returns its exit status; `die` exits 1.
run_push() {  # allow-retag check-rc
    (
        set -euo pipefail
        SCRIPT_DIR="${WORK}/scripts"
        ALLOW_RETAG="$1"
        export CHECK_RC="$2"
        KIOSK_ENG="${WORK}/eng/kiosk"
        KIOSK_ENG_REMOTE="origin"
        ENG_PUSH_TARGETS=(
            "${WORK}/eng/schemas=none"
            "${WORK}/eng/core=origin"
            "${WORK}/eng/audio=eng"
            "${WORK}/eng/ui=origin"
            "${WORK}/eng/kiosk=origin"
        )
        log() { :; }
        die() { echo "REFUSE: $*" >&2; exit 1; }
        eval "${FN}"
        push_eng_refs
    ) > "${WORK}/out" 2>&1
}

# --- the privacy check passes -------------------------------------
build
if run_push 0 0; then pass "push completes when every target is shown private"; else fail "push failed: $(cat "${WORK}/out")"; fi
expect_refs core-private   "refs/heads/${TAG} " "core branch reached its private repository"
expect_refs audio-private  "refs/heads/${TAG} " "audio branch reached the remote named eng"
expect_refs audio-public   ""                   "nothing reached audio's origin, the public repository"
expect_refs schemas-public ""                   "nothing was pushed from the checkout named none"
expect_refs ui-private     "refs/heads/${TAG} " "ui branch reached its private repository"
expect_refs kiosk-private  "refs/heads/${TAG} refs/tags/${TAG} " "kiosk branch and tag reached its private repository"
if [[ "$(wc -l < "${WORK}/check-args")" -eq 5 ]] && grep -q -x -F "${WORK}/eng/audio=eng" "${WORK}/check-args"; then
    pass "the privacy check was asked about all five targets"
else
    fail "the privacy check was asked: $(tr '\n' ' ' < "${WORK}/check-args")"
fi

# --- the privacy check refuses ------------------------------------
build
if run_push 0 1; then fail "push went ahead although a target was refused"; else pass "push stops when a target is refused"; fi
pushed=""
for r in schemas-public core-private audio-public audio-private ui-private kiosk-private; do pushed="${pushed}$(refs "${r}")"; done
if [[ -z "${pushed}" ]]; then pass "nothing was pushed anywhere"; else fail "refs were pushed before the refusal took effect: ${pushed}"; fi

# --- a moved kiosk tag needs --allow-retag -------------------------
build
run_push 0 0 || fail "first push failed: $(cat "${WORK}/out")"
before="$(remote_tag)"
git -C "${WORK}/eng/kiosk" -c user.name=test -c user.email=test@invalid commit -q --allow-empty -m "recut"
git -C "${WORK}/eng/kiosk" tag -f "${TAG}" >/dev/null
if run_push 0 0; then fail "a moved tag was pushed without --allow-retag"; else pass "a moved kiosk tag is refused without --allow-retag"; fi
if [[ "$(remote_tag)" == "${before}" ]]; then pass "the remote tag did not move"; else fail "the remote tag moved without --allow-retag"; fi
if run_push 1 0; then pass "with --allow-retag the push completes"; else fail "--allow-retag push failed: $(cat "${WORK}/out")"; fi
if [[ "$(remote_tag)" == "$(git -C "${WORK}/eng/kiosk" rev-parse "refs/tags/${TAG}")" ]]; then
    pass "the remote tag follows the recut"
else
    fail "the remote tag did not follow the recut"
fi

# --- the cutter itself ---------------------------------------------
if grep -n -E 'push( --force)? origin ' "${CUTTER}" >/dev/null; then
    fail "cut-release.sh still pushes to a remote it assumes is called origin"
else
    pass "cut-release.sh has no push to an assumed origin"
fi
# shellcheck disable=SC2016  # the pattern is the cutter's literal text
CHECK_CALL='check-eng-push-targets.sh" "${ENG_PUSH_TARGETS[@]}"'
if [[ "$(grep -c -F "${CHECK_CALL}" "${CUTTER}")" -ge 2 ]]; then
    pass "the privacy check runs at step 0 and again at the push"
else
    fail "the privacy check is not called twice in cut-release.sh"
fi

echo "summary: ${PASS} passed, ${FAIL} failed"
[[ "${FAIL}" -eq 0 ]]
