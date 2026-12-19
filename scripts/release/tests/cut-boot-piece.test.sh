#!/usr/bin/env bash
# The cut mints the boot theme piece for its own version.
#
# cut.yml waits for one slot per piece at the cut's version and mints
# every one of them but the boot theme: that slot comes from the
# workflow of foonerd/evo-device-boot, which mints the version its
# VERSION file names. The cutter checks the public boot checkout
# before it writes anything anywhere, writes V there as one commit
# under the release identity, pushes that commit without force,
# dispatches the boot workflow and watches it, and only then
# dispatches cut.yml. A config that names no boot checkout refuses.
#
# The shipped functions are extracted from cut-release.sh and run
# against a local bare repository. A copy of the functions in this
# file would not pin the cutter. The cutter reaches the boot
# repository by its address; git is told, for the processes of this
# test only, to reach a local repository at that address, and the
# test stops before its first case if that is not in force. The
# checkout under test has no remote at all: nothing may depend on
# one. gh is a stand-in that records what it was asked.

# The settings and the log, die and watch stand-ins are read by the
# extracted functions, which shellcheck cannot see. The expected
# lines are the cutter's literal text.
# shellcheck disable=SC1003,SC2016,SC2030,SC2031,SC2034,SC2329

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RELEASE_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
CUTTER="${RELEASE_DIR}/cut-release.sh"

PASS=0
FAIL=0
pass() { echo "PASS  $*"; PASS=$((PASS + 1)); }
fail() { echo "FAIL  $*"; FAIL=$((FAIL + 1)); }

extract() {
    awk -v head="$1() {" '$0 == head { on = 1 } on { print } on && /^\}$/ { exit }' "${CUTTER}"
}
FN_CHECK="$(extract check_boot_checkout)"
FN_WRITE="$(extract write_boot_version)"
FN_PUBLISH="$(extract publish_boot_piece)"
for pair in "check_boot_checkout:${FN_CHECK}" "write_boot_version:${FN_WRITE}" "publish_boot_piece:${FN_PUBLISH}"; do
    if [[ -z "${pair#*:}" ]]; then
        echo "FAIL  ${pair%%:*} is not in ${CUTTER}" >&2
        exit 1
    fi
done

# The functions are run, so they are looked at first. Between them
# they may push once, the boot checkout's main to the address of the
# boot repository and nothing else, and call gh once, to dispatch one
# workflow.
ALL_FN="${FN_CHECK}"$'\n'"${FN_WRITE}"$'\n'"${FN_PUBLISH}"
pushes="$(grep -E '\bpush\b' <<<"${ALL_FN}" | grep -vE '^\s*(#|log |echo |\|\| die )' || true)"
want_push='    git -C "${BOOT_PUB}" push "${BOOT_URL}" refs/heads/main:refs/heads/main \'
if [[ "${pushes}" != "${want_push}" ]]; then
    echo "FAIL  the boot functions cut for this test push something other than the boot checkout's main to the boot repository's address:" >&2
    echo "${pushes}" >&2
    exit 1
fi
gh_calls="$(grep -E '^\s*gh ' <<<"${ALL_FN}" || true)"
if [[ "${gh_calls}" != '    gh workflow run publish-pieces.yml \' ]]; then
    echo "FAIL  the boot functions cut for this test call gh for something other than one dispatch:" >&2
    echo "${gh_calls}" >&2
    exit 1
fi
# The address itself is the cutter's own line.
if ! grep -Fxq 'BOOT_URL="https://github.com/${BOOT_REPO}.git"' "${CUTTER}" \
    || ! grep -Fxq 'BOOT_REPO="foonerd/evo-device-boot"' "${CUTTER}"; then
    echo "FAIL  the cutter does not name the boot repository and its address as this test expects" >&2
    exit 1
fi

WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT
TAG="v9.9.9.9"
NAME="Release Identity"
EMAIL="release@example.invalid"
BOOT_ADDRESS="https://github.com/foonerd/evo-device-boot.git"
REMOTE="${WORK}/remotes/boot.git"

# The commit check reads a private identifier list. The stand-in
# sample is put together here, at run time, so that no file of this
# repository carries a string the stand-in class matches.
SAMPLE="zz-standin-$((3 + 4))"
printf '%s\t%s\t%s\n' "Stand-in class" 'zz-standin-[0-9]+' "${SAMPLE}" > "${WORK}/list.tsv"
export EVO_PRIVATE_IDENTIFIER_LIST="${WORK}/list.tsv"

# No ambient identity or configuration may help or hinder. The
# address of the boot repository is reached at the local repository.
unset GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
export GIT_CONFIG_COUNT=1
export GIT_CONFIG_KEY_0="url.${REMOTE}.insteadOf" GIT_CONFIG_VALUE_0="${BOOT_ADDRESS}"

# gh stand-in: records its arguments and where the remote's main
# stood when it was called, and answers with GH_RC.
mkdir -p "${WORK}/bin"
cat > "${WORK}/bin/gh" <<STUB
#!/usr/bin/env bash
printf 'gh %s main-at=%s\n' "\$*" "\$(git -C "${REMOTE}" rev-parse refs/heads/main)" >> "${WORK}/calls"
exit "\${GH_RC:-0}"
STUB
chmod +x "${WORK}/bin/gh"
PATH="${WORK}/bin:${PATH}"
if [[ "$(command -v gh)" != "${WORK}/bin/gh" ]]; then
    echo "FAIL  the gh stand-in is not the gh this test would call" >&2
    exit 1
fi

git_as() {  # NAME EMAIL git-args...
    local n="$1" e="$2"; shift 2
    GIT_AUTHOR_NAME="${n}" GIT_AUTHOR_EMAIL="${e}" \
        GIT_COMMITTER_NAME="${n}" GIT_COMMITTER_EMAIL="${e}" git "$@"
}
BOOT="${WORK}/boot"
SEED="${WORK}/seed"
BASE=""

# build [VERSION] — a public boot repository of two commits, the
# second of which changes VERSION alone, and a fresh checkout of it
# that knows no remote.
build() {
    local version="${1:-9.9.9.8}"
    rm -rf "${WORK}/remotes" "${BOOT}" "${SEED}" "${WORK}/calls"
    mkdir -p "${WORK}/remotes"
    git init -q --bare -b main "${REMOTE}"
    git init -q -b main "${SEED}"
    printf 'theme\n' > "${SEED}/theme.txt"
    printf '9.9.9.7\n' > "${SEED}/VERSION"
    git -C "${SEED}" add -A
    git_as "${NAME}" "${EMAIL}" -C "${SEED}" commit -q -m "theme"
    printf '%s\n' "${version}" > "${SEED}/VERSION"
    git -C "${SEED}" add -A
    git_as "${NAME}" "${EMAIL}" -C "${SEED}" commit -q -m "version"
    git -C "${SEED}" push -q "${REMOTE}" main
    git clone -q "${REMOTE}" "${BOOT}"
    git -C "${BOOT}" remote remove origin
    BASE="$(git -C "${BOOT}" rev-parse HEAD)"
}
# The public repository moves on after the checkout was made.
move_remote() {
    printf 'later\n' >> "${SEED}/theme.txt"
    git -C "${SEED}" add -A
    git_as "${NAME}" "${EMAIL}" -C "${SEED}" commit -q -m "later"
    git -C "${SEED}" push -q "${REMOTE}" main
}
remote_main() { git -C "${REMOTE}" rev-parse refs/heads/main; }
local_head() { git -C "${BOOT}" rev-parse HEAD; }
outgoing() { git -C "${BOOT}" rev-list --count "${BASE}..HEAD"; }
calls() { cat "${WORK}/calls" 2>/dev/null || true; }

# run FUNCTION... — shipped functions, in order, in one subshell, as
# the cutter runs them in one shell. DRY_RUN, NO_PUSH,
# SKIP_PUBLIC_CUT and GH_RC come from the caller; so does CHECKED,
# which stands in for a check that has passed. Every call below is a
# condition, so `set -e` is not in force inside: a step of a shipped
# function that fails unanswered does not stop it here. What a
# workflow run that does not succeed does to the cut is the watch
# function's own; cut-watch-conclusion.test.sh covers it.
run() {
    (
        set -euo pipefail
        SCRIPT_DIR="${RELEASE_DIR}"
        BOOT_PUB="${BOOT}"
        BOOT_REPO="foonerd/evo-device-boot"
        BOOT_URL="${BOOT_ADDRESS}"
        BOOT_BASE="${CHECKED:-}"
        CUT_V="${TAG#v}"
        CUT_COMMIT_NAME="${NAME}"
        CUT_COMMIT_EMAIL="${EMAIL}"
        DRY_RUN="${DRY_RUN:-0}"
        NO_PUSH="${NO_PUSH:-0}"
        SKIP_PUBLIC_CUT="${SKIP_PUBLIC_CUT:-0}"
        log() { :; }
        die() { echo "REFUSE: $*" >&2; exit 1; }
        watch_workflow_run() { printf 'watch %s %s\n' "$1" "$2" >> "${WORK}/calls"; }
        eval "${FN_CHECK}"
        eval "${FN_WRITE}"
        eval "${FN_PUBLISH}"
        for fn in "$@"; do
            "${fn}" || exit 1
        done
    ) > "${WORK}/out" 2>&1
}
said() { grep -Fq "$1" "${WORK}/out"; }

# Before any case: the address of the boot repository must end at the
# local repository. Otherwise this test would reach the real one.
build
if [[ "$(git -C "${BOOT}" ls-remote --get-url "${BOOT_ADDRESS}")" != "${REMOTE}" ]]; then
    echo "FAIL  git does not reach the local stand-in at the boot repository's address; the test does not run against the real one" >&2
    exit 1
fi

# --- the checkout is checked before the cut writes anything ---------
if run check_boot_checkout; then
    pass "a fresh checkout of the public boot repository passes"
else
    fail "a fresh checkout was refused: $(cat "${WORK}/out")"
fi

# refuses WHAT SAYS — the check must refuse, for the stated reason.
refuses() {
    if run check_boot_checkout; then
        fail "$1: the check passed"
    elif said "$2"; then
        pass "$1 is refused"
    else
        fail "$1 was refused for another reason: $(cat "${WORK}/out")"
    fi
}

build
rm -rf "${BOOT}"
git init -q -b main "${BOOT}"
printf '9.9.9.8\n' > "${BOOT}/VERSION"
git -C "${BOOT}" add -A
git_as "${NAME}" "${EMAIL}" -C "${BOOT}" commit -q -m "another repository"
refuses "a checkout of another repository" "does not hold main of foonerd/evo-device-boot"

build
move_remote
refuses "a checkout behind the public repository" "does not hold main of foonerd/evo-device-boot"

build
git -C "${BOOT}" checkout -q -b other
refuses "a checkout on another branch" "not main"

build
printf 'edit\n' >> "${BOOT}/theme.txt"
refuses "a changed file" "working tree is not clean"

build
: > "${BOOT}/stray.txt"
refuses "a file git does not know" "working tree is not clean"

build
git -C "${BOOT}" rm -q VERSION
git_as "${NAME}" "${EMAIL}" -C "${BOOT}" commit -q -m "no version"
refuses "a checkout with no VERSION file" "no VERSION file"

build
mv "${REMOTE}" "${REMOTE}.gone"
refuses "a public repository that cannot be read" "could not read main"

build
git -C "${BOOT}" reset -q --hard HEAD~1
refuses "a checkout that is not built on the public main" "not built on main of"

build
printf 'more\n' >> "${BOOT}/theme.txt"
git -C "${BOOT}" add -A
git_as "${NAME}" "${EMAIL}" -C "${BOOT}" commit -q -m "more"
refuses "an outgoing commit that changes another file" "change more than VERSION"

build
printf '9.9.9.9\n' > "${BOOT}/VERSION"
git -C "${BOOT}" add -A
git_as "${NAME}" "${EMAIL}" -C "${BOOT}" commit -q -m "release ${TAG}"
if run check_boot_checkout; then
    pass "the VERSION commit of an earlier run of the same cut passes"
else
    fail "the VERSION commit of an earlier run was refused: $(cat "${WORK}/out")"
fi

# --- V is written as one commit under the release identity ---------
build
before_remote="$(remote_main)"
if run check_boot_checkout write_boot_version; then
    pass "writing the cut version to a checked checkout completes"
else
    fail "writing the cut version failed: $(cat "${WORK}/out")"
fi
if [[ "$(cat "${BOOT}/VERSION")" == "9.9.9.9" ]]; then pass "VERSION holds the cut version"; else fail "VERSION holds: $(cat "${BOOT}/VERSION")"; fi
if [[ "$(outgoing)" == "1" ]]; then pass "one commit is outgoing"; else fail "outgoing commits: $(outgoing)"; fi
if [[ "$(git -C "${BOOT}" diff --name-only "${BASE}" HEAD)" == "VERSION" ]]; then
    pass "the commit changes VERSION and nothing else"
else
    fail "the commit changes: $(git -C "${BOOT}" diff --name-only "${BASE}" HEAD | tr '\n' ' ')"
fi
if [[ "$(git -C "${BOOT}" log -n 1 --format='%an|%ae|%cn|%ce')" == "${NAME}|${EMAIL}|${NAME}|${EMAIL}" ]]; then
    pass "author and committer are the release identity"
else
    fail "the commit carries another identity"
fi
if [[ "$(git -C "${BOOT}" log -n 1 --format='%s')" == "release ${TAG}" ]] \
    && git -C "${BOOT}" log -n 1 --format='%b' | grep -Fxq "Signed-off-by: ${NAME} <${EMAIL}>"; then
    pass "the commit is named for the cut and signed off"
else
    fail "the commit message is: $(git -C "${BOOT}" log -n 1 --format='%s / %b' | tr '\n' ' ')"
fi
if [[ -z "$(git -C "${BOOT}" status --porcelain)" ]]; then pass "the checkout is left clean"; else fail "the checkout is left dirty"; fi
if [[ "$(remote_main)" == "${before_remote}" ]] && [[ -z "$(calls)" ]]; then
    pass "writing the version pushes nothing and calls nothing"
else
    fail "writing the version reached the public repository or gh"
fi
if run check_boot_checkout write_boot_version && [[ "$(outgoing)" == "1" ]]; then
    pass "a second run of the same cut adds no second commit"
else
    fail "a second run: outgoing commits $(outgoing): $(cat "${WORK}/out")"
fi

build 9.9.9.9
if run check_boot_checkout write_boot_version && [[ "$(outgoing)" == "0" ]]; then
    pass "a repository that already names the cut version gets no commit"
else
    fail "a repository that already names the cut version: outgoing $(outgoing): $(cat "${WORK}/out")"
fi

build
head_before="$(local_head)"
if DRY_RUN=1 run check_boot_checkout write_boot_version \
    && [[ "$(local_head)" == "${head_before}" ]] \
    && [[ "$(cat "${BOOT}/VERSION")" == "9.9.9.8" ]] \
    && [[ -z "$(git -C "${BOOT}" status --porcelain)" ]]; then
    pass "a dry run writes nothing"
else
    fail "a dry run changed the checkout"
fi

build
head_before="$(local_head)"
if run write_boot_version; then
    fail "V was written to a checkout that was not checked"
elif said "was not checked against" && [[ "$(local_head)" == "${head_before}" ]] \
    && [[ -z "$(git -C "${BOOT}" status --porcelain)" ]]; then
    pass "a checkout that was not checked is not written to"
else
    fail "an unchecked checkout: $(cat "${WORK}/out")"
fi

build
printf 'more\n' >> "${BOOT}/theme.txt"
git -C "${BOOT}" add -A
git_as "${NAME}" "${EMAIL}" -C "${BOOT}" commit -q -m "more"
if CHECKED="${BASE}" run write_boot_version; then
    fail "an outgoing commit that changes another file was accepted for publishing"
elif said "change more than VERSION"; then
    pass "an outgoing commit that changes another file stops the cut at the write as well"
else
    fail "another outgoing file stopped the cut without saying so: $(cat "${WORK}/out")"
fi

build
printf '9.9.9.9\n' > "${BOOT}/VERSION"
git -C "${BOOT}" add -A
git_as "Someone Else" "else@example.invalid" -C "${BOOT}" commit -q -m "release ${TAG}"
if run check_boot_checkout write_boot_version; then
    fail "an outgoing commit under another identity was accepted"
elif said "REFUSE: evo-device-boot: writing the cut version failed"; then
    pass "an outgoing commit under another identity stops the cut"
else
    fail "another identity stopped the cut without saying so: $(cat "${WORK}/out")"
fi

build
printf '9.9.9.9\n' > "${BOOT}/VERSION"
git -C "${BOOT}" add -A
git_as "${NAME}" "${EMAIL}" -C "${BOOT}" commit -q -m "release ${TAG} for ${SAMPLE}"
if run check_boot_checkout write_boot_version; then
    fail "an outgoing commit with a private identifier in its message was accepted"
elif grep -Fq "${SAMPLE}" "${WORK}/out"; then
    fail "the private identifier was printed"
elif said "REFUSE: evo-device-boot: writing the cut version failed"; then
    pass "a private identifier in an outgoing message stops the cut, unprinted"
else
    fail "a private identifier stopped the cut without saying so: $(cat "${WORK}/out")"
fi

# --- the commit is published and the piece is minted ---------------
# A checked checkout with V written.
prepared() {
    build
    run check_boot_checkout write_boot_version
}

prepared || fail "preparing a checkout failed: $(cat "${WORK}/out")"
before_remote="$(remote_main)"
if NO_PUSH=1 run publish_boot_piece && [[ "$(remote_main)" == "${before_remote}" ]] && [[ -z "$(calls)" ]]; then
    pass "--no-push publishes nothing and dispatches nothing"
else
    fail "--no-push reached the public repository or gh"
fi

prepared || fail "preparing a checkout failed: $(cat "${WORK}/out")"
before_remote="$(remote_main)"
if DRY_RUN=1 run publish_boot_piece && [[ "$(remote_main)" == "${before_remote}" ]] && [[ -z "$(calls)" ]]; then
    pass "--dry-run publishes nothing and dispatches nothing"
else
    fail "--dry-run reached the public repository or gh"
fi

prepared || fail "preparing a checkout failed: $(cat "${WORK}/out")"
if SKIP_PUBLIC_CUT=1 run publish_boot_piece && [[ "$(remote_main)" == "$(local_head)" ]] && [[ -z "$(calls)" ]]; then
    pass "--skip-public-cut publishes the commit and dispatches nothing"
else
    fail "--skip-public-cut: remote $(remote_main), local $(local_head), calls: $(calls)"
fi

prepared || fail "preparing a checkout failed: $(cat "${WORK}/out")"
if run publish_boot_piece; then
    pass "publishing completes"
else
    fail "publishing failed: $(cat "${WORK}/out")"
fi
if [[ "$(remote_main)" == "$(local_head)" ]]; then pass "the VERSION commit reached the public repository"; else fail "the public repository does not hold the VERSION commit"; fi
want_calls="gh workflow run publish-pieces.yml --repo foonerd/evo-device-boot --ref main -f scope=all main-at=$(local_head)
watch foonerd/evo-device-boot publish-pieces.yml"
if [[ "$(calls)" == "${want_calls}" ]]; then
    pass "the boot workflow is dispatched after the push, then watched"
else
    fail "dispatch and watch were: $(calls)"
fi
# The same cut again, from the top, after everything was published.
head_before="$(local_head)"
if run check_boot_checkout write_boot_version publish_boot_piece \
    && [[ "$(local_head)" == "${head_before}" ]] && [[ "$(remote_main)" == "${head_before}" ]] \
    && [[ "$(calls | grep -c '^gh workflow run ')" == "2" ]]; then
    pass "the same cut run again adds nothing and dispatches the workflow again"
else
    fail "the same cut run again: $(cat "${WORK}/out") calls: $(calls)"
fi

prepared || fail "preparing a checkout failed: $(cat "${WORK}/out")"
move_remote
moved="$(remote_main)"
if run publish_boot_piece; then
    fail "a push the public repository must refuse was reported as done"
elif [[ "$(remote_main)" == "${moved}" ]] && [[ -z "$(calls)" ]] && said "REFUSE: evo-device-boot: push of main failed"; then
    pass "a refused push stops the cut: nothing is forced, nothing is dispatched"
else
    fail "a refused push: remote $(remote_main) (was ${moved}), calls: $(calls)"
fi

prepared || fail "preparing a checkout failed: $(cat "${WORK}/out")"
if GH_RC=1 run publish_boot_piece; then
    fail "a refused dispatch did not stop the cut"
elif said "REFUSE: failed to dispatch publish-pieces.yml" && ! calls | grep -q '^watch '; then
    pass "a refused dispatch stops the cut, and nothing is watched"
else
    fail "a refused dispatch: $(cat "${WORK}/out")"
fi

# --- the cutter itself: where the three are called ------------------
line_of() { { grep -n -m 1 -E "$1" "${CUTTER}" || true; } | cut -d: -f1; }
l_check="$(line_of '^check_boot_checkout \\$')"
l_first_write="$(line_of '^commit_cut_version_and_tag ')"
l_write="$(line_of '^write_boot_version$')"
l_step1="$(line_of '^log "=== Step 1/5: ')"
l_eng_push="$(line_of '^    push_eng_refs$')"
l_publish="$(line_of '^publish_boot_piece$')"
l_cut="$(line_of '^dispatch_public_cut$')"
if [[ -n "${l_check}" && -n "${l_first_write}" && "${l_check}" -lt "${l_first_write}" ]]; then
    pass "the boot checkout is checked before the cut writes its first commit"
else
    fail "the boot checkout is not checked before the first commit of the cut"
fi
if [[ -n "${l_write}" && -n "${l_step1}" && -n "${l_first_write}" \
    && "${l_write}" -gt "${l_first_write}" && "${l_write}" -lt "${l_step1}" ]]; then
    pass "V is written to the boot checkout before the first promote"
else
    fail "V is not written to the boot checkout before the first promote"
fi
if [[ -n "${l_publish}" && -n "${l_eng_push}" && -n "${l_cut}" \
    && "${l_publish}" -gt "${l_eng_push}" && "${l_publish}" -lt "${l_cut}" ]]; then
    pass "the boot piece is minted after the promotes and before cut.yml"
else
    fail "the boot piece is not minted between the promotes and cut.yml"
fi

# The cutter itself: a config without the boot checkout.
cat > "${WORK}/no-boot.toml" <<EOF
[repos.evo-catalogue-schemas]
eng = "${WORK}/x"
public = "${WORK}/x"
artefacts = "${WORK}/x"
[repos.evo-core]
eng = "${WORK}/x"
public = "${WORK}/x"
[repos.evo-device-audio]
eng = "${WORK}/x"
public = "${WORK}/x"
artefacts = "${WORK}/x"
[repos.evo-ui]
eng = "${WORK}/x"
public = "${WORK}/x"
[repos.evo-kiosk]
eng = "${WORK}/x"
public = "${WORK}/x"
EOF
rc=0
bash "${CUTTER}" --tag "${TAG}" --config "${WORK}/no-boot.toml" --dry-run >"${WORK}/out" 2>&1 || rc=$?
if [[ ${rc} -ne 0 ]] && said "REFUSE: config must name repos.evo-device-boot.public"; then
    pass "a config without the boot checkout refuses, and says which key"
else
    fail "a config without the boot checkout: exit ${rc}: $(tail -n 2 "${WORK}/out")"
fi

echo
echo "cut-boot-piece: ${PASS} passed, ${FAIL} failed"
[[ ${FAIL} -eq 0 ]]
