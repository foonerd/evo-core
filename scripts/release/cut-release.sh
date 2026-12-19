#!/usr/bin/env bash
#
# scripts/release/cut-release.sh — cut(V) workstation half.
#
# Operator input is --tag (+ channel). The machine:
#   0. Refuses unless every eng checkout is on the cut's own branch
#      (named vV) with a clean tree, before anything is written
#   1. Writes V into eng trees (CUT_VERSION / VERSION / pins)
#   2. Commits + tags eng tip as vV; tags the schemas and core eng
#      tips as vV too, so every promote archives the tip it is given
#   3. pre-tag-check + promote in order:
#        schemas → core → audio → evo-ui → evo-kiosk
#      Each promote pushes public tag AND creates GitHub Release
#      vV on that sibling. Tag alone is refused.
#   4. Writes V into the public evo-device-boot checkout, publishes
#      that one commit and has that repository's workflow mint the
#      boot theme piece for V. cut.yml waits for that slot and does
#      not mint it.
#   5. Dispatches public foonerd/evo-device-audio cut.yml with
#      tag + channel (sibling Releases belt-check → pieces →
#      wait → bake → channel __cut__)
#
# Each promote step is REFUSED if its pre-tag-check does not pass
# locally. Any refusal aborts the cut (no partial promotion).
#
# This script does not:
#   - Bootstrap missing artefact repos.
#   - Move GitHub Release Latest (acceptance is a later gate).
#   - Run the install/reset primitives on rigs. Evidence must
#     already exist under evo-device-audio/dist/release/evidence/
#     when the signed gate is active (v0.1.16+).
#
# Usage:
#   scripts/release/cut-release.sh \
#     --tag VERSION \
#     --config PATH \
#     [--channel {dev|test|prod}] \
#     [--prev-tag VERSION] \
#     [--allow-retag] \
#     [--dry-run] \
#     [--no-push] \
#     [--skip-public-cut]
#
# --config is a TOML file naming the eng and public checkout paths
# per repo + artefacts + signing keys. See cut-release.example.toml.
# evo-device-boot has a public checkout only: its repository has no
# private twin, and the cut publishes one file there, VERSION.
# Per repo it may also name `eng_remote`: the git remote, in the eng
# checkout, that is the repo's private repository. It defaults to
# origin; `none` says there is no private repository and nothing is
# pushed from that eng checkout. The cut refuses, before it writes
# anything and again at the push, unless every such remote is shown
# to be a private repository (check-eng-push-targets.sh).
# `guard.private_identifier_list` names the file the leak gates of
# every repo read their private classes from; it lives outside every
# repository, and the cut stops without it.
#
# --prev-tag is forwarded to every promote. Point releases
# must pass the last honest closed cut so auto-derive cannot latch onto premature shells.
#
# --allow-retag is required when a public tag of the same name
# already exists (remints a premature public tag of the same name).

set -euo pipefail

# Promote compiles tests inside a staging tree and bakes that tree's
# path into the binary. A caller-supplied CARGO_TARGET_DIR is shared
# across those trees, so the next promote reuses the binary and the
# test reads the staging directory the previous run already deleted.
# Each promote keeps its target inside its own staging directory.
# TMPDIR is left alone: point it at a real disk so that target is
# not on tmpfs.
unset CARGO_TARGET_DIR

TAG=""
CONFIG=""
CHANNEL="dev"
PREV_TAG=""
ALLOW_RETAG=0
DRY_RUN=0
NO_PUSH=0
SKIP_PUBLIC_CUT=0

usage() {
    cat <<EOF >&2
Usage: $(basename "$0") \\
    --tag VERSION \\
    --config PATH \\
    [--channel {dev|test|prod}] \\
    [--prev-tag VERSION] \\
    [--allow-retag] \\
    [--dry-run] \\
    [--no-push] \\
    [--skip-public-cut]

cut(V): write V, promote five repos (tag + GitHub Release each),
dispatch public cut.yml (releases belt-check → pieces → bake → channel).
EOF
    exit 1
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --tag)             TAG="$2"; shift 2 ;;
        --config)          CONFIG="$2"; shift 2 ;;
        --channel)         CHANNEL="$2"; shift 2 ;;
        --prev-tag)        PREV_TAG="$2"; shift 2 ;;
        --allow-retag)     ALLOW_RETAG=1; shift ;;
        --dry-run)         DRY_RUN=1; shift ;;
        --no-push)         NO_PUSH=1; shift ;;
        --skip-public-cut) SKIP_PUBLIC_CUT=1; shift ;;
        -h|--help)         usage ;;
        *) echo "unknown argument: $1" >&2; usage ;;
    esac
done

[[ -z "${TAG}" ]]    && { echo "--tag required" >&2; exit 1; }
[[ -z "${CONFIG}" ]] && { echo "--config required" >&2; exit 1; }
[[ -r "${CONFIG}" ]] || { echo "config not readable: ${CONFIG}" >&2; exit 1; }

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"

# The identity a cut's own commits carry.
CUT_COMMIT_NAME="Just a nerd"
CUT_COMMIT_EMAIL="157698061+foonerd@users.noreply.github.com"

log() { printf '\n[cut-release] %s\n' "$*" >&2; }
die() { printf '\n[cut-release] REFUSE: %s\n' "$*" >&2; exit 1; }

# Accept v0.1.13.1 or 0.1.13.1; promote always wants the v-prefixed tag.
RAW_TAG="${TAG}"
case "${TAG}" in
    v*) ;;
    *) TAG="v${TAG}" ;;
esac
CUT_V="${TAG#v}"
if ! [[ "${CUT_V}" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    die "--tag must be vMAJOR.MINOR.PATCH.CUT (got ${RAW_TAG})"
fi

python_extract() {
    python3 - "$@" <<'PY'
import sys, tomllib
key = sys.argv[1]
with open(sys.argv[2], "rb") as f:
    data = tomllib.load(f)
cursor = data
for segment in key.split("."):
    cursor = cursor[segment]
print(cursor)
PY
}

get_config() { python_extract "$1" "${CONFIG}"; }

try_config() {
    python3 - "$1" "${CONFIG}" <<'PY' 2>/dev/null || true
import sys, tomllib
key = sys.argv[1]
with open(sys.argv[2], "rb") as f:
    data = tomllib.load(f)
cursor = data
try:
    for segment in key.split("."):
        cursor = cursor[segment]
    print(cursor)
except KeyError:
    pass
PY
}

SCHEMAS_ENG=$(get_config repos.evo-catalogue-schemas.eng)
SCHEMAS_PUB=$(try_config repos.evo-catalogue-schemas.public)
[[ -n "${SCHEMAS_PUB}" ]] \
    || die "config must name repos.evo-catalogue-schemas.public: the schemas release is published to its public repository as one commit, like the others"
SCHEMAS_ARTS=$(get_config repos.evo-catalogue-schemas.artefacts)

CORE_ENG=$(get_config repos.evo-core.eng)
CORE_PUB=$(get_config repos.evo-core.public)

AUDIO_ENG=$(get_config repos.evo-device-audio.eng)
AUDIO_PUB=$(get_config repos.evo-device-audio.public)
AUDIO_ARTS=$(get_config repos.evo-device-audio.artefacts)

# Prefer repos.evo-ui; accept legacy repos.evo-device-audio-ui and refuse
# if it still points at the retired evo-device-audio-ui public twin.
UI_ENG=$(try_config repos.evo-ui.eng)
UI_PUB=$(try_config repos.evo-ui.public)
if [[ -z "${UI_ENG}" || -z "${UI_PUB}" ]]; then
    UI_ENG=$(try_config repos.evo-device-audio-ui.eng)
    UI_PUB=$(try_config repos.evo-device-audio-ui.public)
fi
[[ -n "${UI_ENG}" && -n "${UI_PUB}" ]] || die "config must name repos.evo-ui.{eng,public}"
case "${UI_PUB}" in
    */evo-device-audio-ui|*/evo-device-audio-ui/)
        die "public glass ships from evo-ui, not evo-device-audio-ui. Point repos.evo-ui.public at evo-ui."
        ;;
esac

KIOSK_ENG=$(get_config repos.evo-kiosk.eng)
KIOSK_PUB=$(get_config repos.evo-kiosk.public)

BOOT_PUB=$(try_config repos.evo-device-boot.public)
[[ -n "${BOOT_PUB}" ]] \
    || die "config must name repos.evo-device-boot.public: the cut mints the boot theme piece for its own version, and cut.yml waits for that slot"
BOOT_REPO="foonerd/evo-device-boot"
BOOT_URL="https://github.com/${BOOT_REPO}.git"
# Main of the public boot repository as the check read it; the
# outgoing commit is measured from here.
BOOT_BASE=""

# The remote each eng checkout pushes its cut branch to. Never
# assumed to be private: check-eng-push-targets.sh asks.
eng_remote() {
    local named
    named=$(try_config "repos.$1.eng_remote")
    printf '%s' "${named:-origin}"
}
SCHEMAS_ENG_REMOTE=$(eng_remote evo-catalogue-schemas)
CORE_ENG_REMOTE=$(eng_remote evo-core)
AUDIO_ENG_REMOTE=$(eng_remote evo-device-audio)
if [[ -n "$(try_config repos.evo-ui.eng)" ]]; then
    UI_ENG_REMOTE=$(eng_remote evo-ui)
else
    UI_ENG_REMOTE=$(eng_remote evo-device-audio-ui)
fi
KIOSK_ENG_REMOTE=$(eng_remote evo-kiosk)
[[ "${KIOSK_ENG_REMOTE}" != "none" ]] \
    || die "repos.evo-kiosk.eng_remote must name the private kiosk repository: the kiosk piece checks the cut's tag out of it"
ENG_PUSH_TARGETS=(
    "${SCHEMAS_ENG}=${SCHEMAS_ENG_REMOTE}"
    "${CORE_ENG}=${CORE_ENG_REMOTE}"
    "${AUDIO_ENG}=${AUDIO_ENG_REMOTE}"
    "${UI_ENG}=${UI_ENG_REMOTE}"
    "${KIOSK_ENG}=${KIOSK_ENG_REMOTE}"
)

RELEASE_KEY=$(get_config signing.release_key)
ACCEPTANCE_KEY=$(get_config signing.acceptance_key)
ACCEPTANCE_PUB=$(get_config signing.acceptance_public_key)

for path in "${SCHEMAS_ENG}" "${SCHEMAS_PUB}" "${SCHEMAS_ARTS}" "${CORE_ENG}" "${CORE_PUB}" \
             "${AUDIO_ENG}" "${AUDIO_PUB}" "${AUDIO_ARTS}" \
             "${UI_ENG}" "${UI_PUB}" "${KIOSK_ENG}" "${KIOSK_PUB}" "${BOOT_PUB}"; do
    # Worktrees use a .git file, not a directory.
    git -C "${path}" rev-parse --is-inside-work-tree >/dev/null 2>&1 \
        || die "not a git checkout: ${path}"
done
[[ -r "${RELEASE_KEY}" ]] || die "release key not readable"

# Every repo's pre-tag check and promote read the private identifier
# list and fail without it. The config names the file; it is handed
# on in the environment.
EVO_PRIVATE_IDENTIFIER_LIST=$(get_config guard.private_identifier_list)
[[ -r "${EVO_PRIVATE_IDENTIFIER_LIST}" ]] || die "private identifier list not readable (guard.private_identifier_list)"
export EVO_PRIVATE_IDENTIFIER_LIST
[[ -r "${ACCEPTANCE_KEY}" ]] || die "acceptance key not readable"
[[ -r "${ACCEPTANCE_PUB}" ]] || die "acceptance public key not readable"

# The same flags go to every promote, the schemas one included.
PROMOTE_FLAGS=()
(( DRY_RUN == 1 )) && PROMOTE_FLAGS+=(--dry-run)
(( NO_PUSH == 1 )) && PROMOTE_FLAGS+=(--no-push)
(( ALLOW_RETAG == 1 )) && PROMOTE_FLAGS+=(--allow-retag)
if [[ -n "${PREV_TAG}" ]]; then
    PROMOTE_FLAGS+=(--prev-tag "${PREV_TAG}")
fi

run_pre_tag_check() {
    local repo_path="$1" repo_name="$2"
    local script="${repo_path}/scripts/release/pre-tag-check.sh"
    if [[ ! -x "${script}" ]]; then
        die "${repo_name}: pre-tag-check.sh missing at ${script}"
    fi
    log "${repo_name}: pre-tag-check"
    (cd "${repo_path}" && bash "${script}") || die "${repo_name}: pre-tag-check failed"
}

# Write V into eng tip, commit if dirty, mint/move eng tag vV.
# promote.sh archives that eng tag — without this, CUT_VERSION
# never reaches the public squash.
commit_cut_version_and_tag() {
    local repo_path="$1" repo_name="$2" writer="$3"
    log "${repo_name}: write cut(${CUT_V}) and tag ${TAG}"
    if (( DRY_RUN == 1 )); then
        log "${repo_name}: dry-run — would run ${writer} ${CUT_V} and tag ${TAG}"
        return 0
    fi
    (
        cd "${repo_path}"
        if [[ -n "${writer}" ]]; then
            [[ -x "${writer}" ]] || die "${repo_name}: missing ${writer}"
            bash "${writer}" "${CUT_V}"
        else
            # kiosk: VERSION file only
            printf '%s\n' "${CUT_V}" > VERSION
        fi
        if [[ -n "$(git status --porcelain)" ]]; then
            git add -A
            # This function is invoked as `... || die`, which turns
            # set -e off for the whole subshell. A refused commit must
            # exit on its own, or the tag lands on the previous tip
            # and the cut continues.
            # The subject cannot carry the version. The UI hook treats
            # a 0.1.x string in the message as a public leak.
            GIT_AUTHOR_NAME="${CUT_COMMIT_NAME}" \
                GIT_AUTHOR_EMAIL="${CUT_COMMIT_EMAIL}" \
                GIT_COMMITTER_NAME="${CUT_COMMIT_NAME}" \
                GIT_COMMITTER_EMAIL="${CUT_COMMIT_EMAIL}" \
                git commit -m "Set the cut version." || exit 1
        fi
        tag_head "${repo_name}" || exit 1
    ) || die "${repo_name}: write cut version / tag failed"
}

# Mint (or, with --allow-retag, move) eng tag vV at HEAD of the current
# directory. Refuses a tag that already points elsewhere unless
# --allow-retag was given.
tag_head() {
    local repo_name="$1"
    if git rev-parse -q --verify "refs/tags/${TAG}" >/dev/null; then
        if (( ALLOW_RETAG == 1 )); then
            git tag -f "${TAG}" HEAD
        else
            local tip tagged
            tip="$(git rev-parse HEAD)"
            tagged="$(git rev-parse "${TAG}^{}")"
            if [[ "${tip}" != "${tagged}" ]]; then
                echo "${repo_name}: tag ${TAG} exists at ${tagged}, HEAD is ${tip}; pass --allow-retag" >&2
                exit 1
            fi
        fi
    else
        git tag "${TAG}" HEAD
    fi
}

# Tag an eng tip that carries no cut-version file (schemas, core), so
# its promote archives the tip the cut was given.
tag_cut_tip() {
    local repo_path="$1" repo_name="$2"
    log "${repo_name}: tag ${TAG} at its tip"
    if (( DRY_RUN == 1 )); then
        log "${repo_name}: dry-run — would tag ${TAG} at $(git -C "${repo_path}" rev-parse --short HEAD)"
        return 0
    fi
    (cd "${repo_path}" && tag_head "${repo_name}") \
        || die "${repo_name}: tag failed"
}

watch_workflow_run() {
    local repo="$1" workflow="$2" label="$3" since_epoch="$4"
    local run_id cand waited refused
    run_id=""
    waited=0
    refused=0
    # The Actions list lags the dispatch. Comparing the single newest
    # id for three minutes refused a cut whose run had already started.
    # Scan recent workflow_dispatch runs and take one created at or
    # after this dispatch.
    for _ in $(seq 1 180); do
        sleep 5
        waited=$((waited + 5))
        # A refused list (rate limit, HTTP 403) is not a failed cut:
        # the run exists and the next list can see it. Read the list
        # again; the bound below is the only way out without an id.
        if ! cand="$(gh run list --repo "${repo}" --workflow="${workflow}" \
            --event workflow_dispatch --limit 20 \
            --json databaseId,createdAt \
            --jq '[.[] | select((.createdAt | fromdateiso8601) >= '"${since_epoch}"')] | sort_by(.createdAt) | last | .databaseId // empty')"; then
            cand=""
            refused=$((refused + 1))
            log "listing ${workflow} runs was refused (${refused}); reading the list again"
        fi
        if [[ -n "${cand}" ]]; then
            run_id="${cand}"
            break
        fi
        if (( waited % 60 == 0 )); then
            log "still waiting for ${label} (${waited}s)"
        fi
    done
    [[ -n "${run_id}" ]] || die "no ${label} run appeared for ${workflow} (${refused} list reads refused)"
    log "watching ${label} run ${run_id}"
    watch_run_to_conclusion "${repo}" "${run_id}" "${label}"
}

# Follow one dispatched run to its conclusion. gh run watch exits
# non-zero for a failed run and also when the Actions API refuses one
# of its polls (rate limit, HTTP 403) while the run is still going.
# Only the run's own conclusion tells the two apart, so a non-zero
# watch reads the same run id with gh run view until it has one.
# Success passes. Any other conclusion fails the cut. The run is
# never dispatched again from here.
WATCH_VIEW_POLL_SECS="${WATCH_VIEW_POLL_SECS:-30}"
WATCH_VIEW_MAX_POLLS="${WATCH_VIEW_MAX_POLLS:-480}"
watch_run_to_conclusion() {
    local repo="$1" run_id="$2" label="$3" state polls=0
    if gh run watch "${run_id}" --repo "${repo}" --exit-status; then
        return 0
    fi
    log "the watch of ${label} run ${run_id} ended non-zero; reading the run's conclusion"
    while (( polls < WATCH_VIEW_MAX_POLLS )); do
        if state="$(gh run view "${run_id}" --repo "${repo}" \
            --json status,conclusion \
            --jq '.status + " " + (.conclusion // "")' 2>/dev/null)"; then
            case "${state}" in
                "completed success")
                    log "${label} run ${run_id} concluded success"
                    return 0
                    ;;
                "completed "*)
                    die "${label} run ${run_id} failed (${state#completed })"
                    ;;
            esac
        fi
        polls=$((polls + 1))
        sleep "${WATCH_VIEW_POLL_SECS}"
    done
    die "${label} run ${run_id} had no conclusion after ${WATCH_VIEW_MAX_POLLS} reads"
}

# Gaps in the workflow text cut.yml will dispatch. Empty output means
# the file cross-builds both updater helpers and stages them into the
# steward slot. wait-for-piece-slots.sh requires those two binaries.
# promote.sh keeps the public workflow and strips the eng copy, so the
# eng file is not the one GitHub runs.
public_mint_workflow_gaps() {
    local wf="$1"
    if [[ -z "${wf}" ]]; then
        echo "publish-pieces.yml is empty"
        return 0
    fi
    grep -q -- '-p evo-apply-update' <<<"${wf}" \
        || echo "no cross-build of -p evo-apply-update"
    grep -q -- '--bin evo-apply-update-worker' <<<"${wf}" \
        || echo "no --bin evo-apply-update-worker"
    grep -q 'for helper in evo-apply-update evo-apply-update-worker' <<<"${wf}" \
        || echo "no stage loop for both helpers"
}

# Refuse before dispatch. cut.yml runs publish-pieces.yml from
# refs/tags/${TAG}, then wait-slots polls for 7200s. The v0.1.13.6 tag
# workflow did not build the helpers, and that poll sat until a later
# commit on public main was dispatched by hand. A tag whose workflow
# cannot mint the files exits here, in seconds.
refuse_public_mint_before_wait() {
    local wf gaps
    wf="$(git -C "${AUDIO_PUB}" show "refs/tags/${TAG}:.github/workflows/publish-pieces.yml" 2>/dev/null || true)"
    gaps="$(public_mint_workflow_gaps "${wf}")"
    if [[ -n "${gaps}" ]]; then
        die "public refs/tags/${TAG} publish-pieces.yml cannot mint the updater helpers wait-slots requires (${gaps//$'\n'/; }). promote keeps this public file and strips the eng workflow. Refusing before the 7200s wait."
    fi
    log "public refs/tags/${TAG} publish-pieces.yml builds and stages both updater helpers"
}

# The cut's bundle is composed from one slot per piece, each minted
# for the cut it ships in. The boot theme has no promote: its
# repository is public only, and its workflow mints the slot named by
# its VERSION file. Before the cut writes anything anywhere, the
# checkout must be built on that repository's main as it stands now,
# carrying nothing of its own but a VERSION commit of an earlier run.
# The repository is reached by its address, never through a remote
# name of the checkout, and the checkout is known by what it holds.
#
# It is called on the left of `||`, where `set -e` is not in force:
# every step that can fail is answered here.
check_boot_checkout() {
    local branch status remote_main changed
    branch="$(git -C "${BOOT_PUB}" branch --show-current || true)"
    if [[ "${branch}" != "main" ]]; then
        echo "evo-device-boot: on branch '${branch:-<detached>}', not main" >&2
        return 1
    fi
    if ! status="$(git -C "${BOOT_PUB}" status --porcelain)"; then
        echo "evo-device-boot: the state of the checkout could not be read" >&2
        return 1
    fi
    if [[ -n "${status}" ]]; then
        echo "evo-device-boot: working tree is not clean" >&2
        return 1
    fi
    if [[ ! -f "${BOOT_PUB}/VERSION" ]]; then
        echo "evo-device-boot: no VERSION file" >&2
        return 1
    fi
    remote_main="$(git -C "${BOOT_PUB}" ls-remote "${BOOT_URL}" refs/heads/main | cut -f1)" || remote_main=""
    if [[ -z "${remote_main}" ]]; then
        echo "evo-device-boot: could not read main of ${BOOT_REPO}" >&2
        return 1
    fi
    if ! git -C "${BOOT_PUB}" cat-file -e "${remote_main}^{commit}" 2>/dev/null; then
        echo "evo-device-boot: the checkout does not hold main of ${BOOT_REPO}: it is behind it, or another repository" >&2
        return 1
    fi
    if ! git -C "${BOOT_PUB}" merge-base --is-ancestor "${remote_main}" HEAD; then
        echo "evo-device-boot: the checkout is not built on main of ${BOOT_REPO}" >&2
        return 1
    fi
    if ! changed="$(git -C "${BOOT_PUB}" diff --name-only "${remote_main}" HEAD)"; then
        echo "evo-device-boot: the outgoing commits could not be read" >&2
        return 1
    fi
    if [[ -n "${changed}" && "${changed}" != "VERSION" ]]; then
        echo "evo-device-boot: the checkout holds commits that change more than VERSION" >&2
        return 1
    fi
    BOOT_BASE="${remote_main}"
}

# Write V into the boot checkout as one commit, and read what that
# commit would publish: one file, VERSION, under the release
# identity. A checkout that already holds V gets no commit. Nothing
# leaves the machine here.
write_boot_version() {
    log "evo-device-boot: write cut(${CUT_V})"
    if (( DRY_RUN == 1 )); then
        log "evo-device-boot: dry-run — would write VERSION ${CUT_V}"
        return 0
    fi
    [[ -n "${BOOT_BASE}" ]] \
        || die "evo-device-boot: the checkout was not checked against ${BOOT_REPO}; nothing was written"
    # The subshell stands on the left of `||`, where `set -e` is not
    # in force: every step that can fail is answered here.
    (
        cd "${BOOT_PUB}" || exit 1
        printf '%s\n' "${CUT_V}" > VERSION || exit 1
        status="$(git status --porcelain)" || exit 1
        if [[ -n "${status}" ]]; then
            git add VERSION || exit 1
            GIT_AUTHOR_NAME="${CUT_COMMIT_NAME}" \
                GIT_AUTHOR_EMAIL="${CUT_COMMIT_EMAIL}" \
                GIT_COMMITTER_NAME="${CUT_COMMIT_NAME}" \
                GIT_COMMITTER_EMAIL="${CUT_COMMIT_EMAIL}" \
                git commit -q --signoff -m "release ${TAG}" || exit 1
        fi
        changed="$(git diff --name-only "${BOOT_BASE}" HEAD)" || exit 1
        if [[ -n "${changed}" && "${changed}" != "VERSION" ]]; then
            echo "evo-device-boot: the outgoing commits change more than VERSION" >&2
            exit 1
        fi
        bash "${SCRIPT_DIR}/check-release-commits.sh" \
            --repo "${BOOT_PUB}" --range "${BOOT_BASE}..HEAD" \
            --name "${CUT_COMMIT_NAME}" --email "${CUT_COMMIT_EMAIL}" || exit 1
    ) || die "evo-device-boot: writing the cut version failed, or its commit did not pass; nothing was pushed"
}

# Publish the VERSION commit and have the boot repository's workflow
# mint the slot. The push goes to the repository's address and is
# never forced. That workflow leaves a slot that exists as it is, so
# a second run for the same V is safe.
publish_boot_piece() {
    log "=== Boot theme piece for ${TAG} ==="
    if (( DRY_RUN == 1 )) || (( NO_PUSH == 1 )); then
        log "dry-run/no-push — would push evo-device-boot main and mint the boot theme piece"
        return 0
    fi
    git -C "${BOOT_PUB}" push "${BOOT_URL}" refs/heads/main:refs/heads/main \
        || die "evo-device-boot: push of main failed"
    if (( SKIP_PUBLIC_CUT == 1 )); then
        log "skip-public-cut set; boot theme piece not minted"
        return 0
    fi
    command -v gh >/dev/null || die "gh CLI required to mint the boot theme piece"
    local since_epoch
    since_epoch="$(( $(date -u +%s) - 30 ))"
    log "dispatch publish-pieces.yml on ${BOOT_REPO}"
    gh workflow run publish-pieces.yml \
        --repo "${BOOT_REPO}" \
        --ref main \
        -f scope=all \
        || die "failed to dispatch publish-pieces.yml on ${BOOT_REPO}"
    watch_workflow_run "${BOOT_REPO}" publish-pieces.yml "boot theme piece" "${since_epoch}"
    log "boot theme piece minted for ${TAG}"
}

# The last line of a run says what that run did, and no more: a
# rehearsal that pushed nothing does not report a public build.
closing_line() {
    if (( DRY_RUN == 1 )); then
        echo "PASS. Dry run of cut(${CUT_V}) for ${TAG}: nothing was pushed and no public build was started."
    elif (( NO_PUSH == 1 )); then
        echo "PASS. cut(${CUT_V}) made in the local checkouts for ${TAG}: nothing was pushed and no public build was started."
    elif (( SKIP_PUBLIC_CUT == 1 )); then
        echo "PASS. cut(${CUT_V}) promoted and pushed for ${TAG}: the boot theme piece and public cut.yml were not started."
    else
        echo "PASS. cut(${CUT_V}) complete: eng promote, boot theme piece, public pieces and bake for ${TAG}."
    fi
}

dispatch_public_cut() {
    log "=== Public cut.yml (mint → wait → bake) for ${TAG} ==="
    if (( SKIP_PUBLIC_CUT == 1 )); then
        log "skip-public-cut set; not dispatching public cut"
        return 0
    fi
    if (( DRY_RUN == 1 )) || (( NO_PUSH == 1 )); then
        log "dry-run/no-push — would: gh workflow run cut.yml -f tag=${TAG} -f channel=${CHANNEL}"
        return 0
    fi
    command -v gh >/dev/null || die "gh CLI required to dispatch public cut"
    refuse_public_mint_before_wait

    # Piece mints + sibling Release belt-check + channel live inside
    # cut.yml. Workstation only kicks it; tag alone is not a cut.
    local since_epoch
    # Slack covers a workstation clock a few seconds ahead of GitHub.
    since_epoch="$(( $(date -u +%s) - 30 ))"
    log "dispatch cut.yml -f tag=${TAG} -f channel=${CHANNEL}"
    gh workflow run cut.yml \
        --repo foonerd/evo-device-audio \
        -f "tag=${TAG}" \
        -f "channel=${CHANNEL}" \
        || die "failed to dispatch public cut.yml for ${TAG}"
    watch_workflow_run foonerd/evo-device-audio cut.yml "cut.yml through-and-through" "${since_epoch}"
    log "public cut PASS for ${TAG} (releases + pieces + bake + channel ${CHANNEL})"
}

log "Cut order:"
log "  0. every eng checkout on ${TAG} and clean; write cut(${CUT_V}) on eng"
log "     audio / ui / kiosk; eng tag ${TAG} on all five"
log "  1. evo-catalogue-schemas"
log "  2. evo-core"
log "  3. evo-device-audio"
log "  4. evo-ui"
log "  5. evo-kiosk"
log "  6. evo-device-boot VERSION and its boot theme piece"
log "  7. public cut.yml (sibling Releases → pieces → bake → channel ${CHANNEL})"
log "Tag: ${TAG}"
log "Channel: ${CHANNEL}"
log "Prev-tag: ${PREV_TAG:-<auto>}"
log "Allow-retag: $([[ ${ALLOW_RETAG} -eq 1 ]] && echo yes || echo no)"
if (( DRY_RUN == 1 )); then
    log "Mode: dry-run (no repo mutations)"
fi

# ---- Step 0: every eng checkout on the cut's branch, then V reaches eng tags ----
log "=== Step 0: eng checkouts on ${TAG} ==="
bash "${SCRIPT_DIR}/check-cut-checkouts.sh" "${TAG}" \
    "${SCHEMAS_ENG}" "${CORE_ENG}" "${AUDIO_ENG}" "${UI_ENG}" "${KIOSK_ENG}" \
    || die "every eng checkout must be on branch ${TAG} with a clean tree before the cut writes anything"
bash "${SCRIPT_DIR}/check-eng-push-targets.sh" "${ENG_PUSH_TARGETS[@]}" \
    || die "an eng checkout would push to a repository that is not shown to be private; name the private remote as repos.<repo>.eng_remote"
check_boot_checkout \
    || die "the evo-device-boot checkout must be on main, clean and built on main of ${BOOT_REPO} before the cut writes anything"
commit_cut_version_and_tag "${AUDIO_ENG}" "evo-device-audio (eng)" \
    "${AUDIO_ENG}/scripts/release/set-cut-version.sh"
commit_cut_version_and_tag "${UI_ENG}" "evo-ui-eng" \
    "${UI_ENG}/scripts/release/set-cut-version.sh"
commit_cut_version_and_tag "${KIOSK_ENG}" "evo-kiosk-eng" ""
tag_cut_tip "${SCHEMAS_ENG}" "evo-catalogue-schemas"
tag_cut_tip "${CORE_ENG}" "evo-core (eng)"
write_boot_version

# ---- Step 1: evo-catalogue-schemas ----

log "=== Step 1/5: evo-catalogue-schemas ==="
run_pre_tag_check "${SCHEMAS_ENG}" "evo-catalogue-schemas"
SCHEMAS_CHANNEL="${CHANNEL}"
if [[ ! -f "${SCHEMAS_ARTS}/channels/${SCHEMAS_CHANNEL}.toml" ]]; then
    # Artefacts today seed only channels/dev.toml. Do not invent a
    # missing pointer mid-cut; fall back to the seeded channel.
    log "schemas artefacts has no channels/${SCHEMAS_CHANNEL}.toml; using dev"
    SCHEMAS_CHANNEL="dev"
fi
(cd "${SCHEMAS_ENG}" && bash scripts/release/promote.sh \
    --tag "${TAG}" \
    --public-repo "${SCHEMAS_PUB}" \
    --artefacts-repo "${SCHEMAS_ARTS}" \
    --channel "${SCHEMAS_CHANNEL}" \
    --signing-key "${RELEASE_KEY}" \
    "${PROMOTE_FLAGS[@]+"${PROMOTE_FLAGS[@]}"}") || die "evo-catalogue-schemas promote failed"

# ---- Step 2: evo-core ----

log "=== Step 2/5: evo-core ==="
run_pre_tag_check "${CORE_ENG}" "evo-core (eng)"
(cd "${CORE_ENG}" && bash scripts/release/promote.sh \
    --tag "${TAG}" \
    --public-repo "${CORE_PUB}" \
    "${PROMOTE_FLAGS[@]}") || die "evo-core promote failed"

# ---- Step 3: evo-device-audio ----

log "=== Step 3/5: evo-device-audio ==="

EVIDENCE_GATE_MIN_TAG="v0.1.16"
if [[ "$(printf '%s\n%s\n' "${TAG}" "${EVIDENCE_GATE_MIN_TAG}" | sort -V | head -1)" == "${EVIDENCE_GATE_MIN_TAG}" ]]; then
    log "  signed acceptance-evidence gate ACTIVE (TAG=${TAG} >= ${EVIDENCE_GATE_MIN_TAG})"
    log "  running dist/release/preflight-cut.sh"
    (cd "${AUDIO_ENG}" && bash dist/release/preflight-cut.sh \
        --version "${TAG}" \
        --arches "aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu" \
        --evidence-dir "${AUDIO_ENG}/dist/release/evidence" \
        --public-key "${ACCEPTANCE_PUB}") || die "evo-device-audio: install/reset evidence preflight refused"
else
    log "  ------------------------------------------------------------"
    log "  Signed acceptance-evidence gate is scoped for ${EVIDENCE_GATE_MIN_TAG}+."
    log "  This cut (TAG=${TAG}) predates that scope. The gate is not"
    log "  invoked. The readiness report records the matrix + evidence"
    log "  posture out of band; continuing with the mechanical cut path."
    log "  ------------------------------------------------------------"
fi

run_pre_tag_check "${AUDIO_ENG}" "evo-device-audio (eng)"
(cd "${AUDIO_ENG}" && bash scripts/release/promote.sh \
    --tag "${TAG}" \
    --public-repo "${AUDIO_PUB}" \
    "${PROMOTE_FLAGS[@]}") || die "evo-device-audio promote failed"

# ---- Step 4: evo-ui (public glass) ----

log "=== Step 4/5: evo-ui ==="
run_pre_tag_check "${UI_ENG}" "evo-ui-eng"
(cd "${UI_ENG}" && bash scripts/release/promote.sh \
    --tag "${TAG}" \
    --public-repo "${UI_PUB}" \
    "${PROMOTE_FLAGS[@]}") || die "evo-ui promote failed"

# ---- Step 5: evo-kiosk ----

log "=== Step 5/5: evo-kiosk ==="
run_pre_tag_check "${KIOSK_ENG}" "evo-kiosk-eng"
(cd "${KIOSK_ENG}" && bash scripts/release/promote.sh \
    --tag "${TAG}" \
    --public-repo "${KIOSK_PUB}" \
    "${PROMOTE_FLAGS[@]}") || die "evo-kiosk promote failed"

# The kiosk piece checks out foonerd/evo-kiosk-eng at this tag.
# Public promote pushes evo-kiosk, not that eng remote. The eng
# branch carries the version commit; the tag is what the piece checks out.
# Every eng ref leaves through the remote named for its checkout,
# and only after each of those remotes has again been shown to be a
# private repository. Nothing is pushed if one is not.
push_eng_refs() {
    local target eng remote
    bash "${SCRIPT_DIR}/check-eng-push-targets.sh" "${ENG_PUSH_TARGETS[@]}" \
        || die "an eng checkout would push to a repository that is not shown to be private; nothing was pushed"
    for target in "${ENG_PUSH_TARGETS[@]}"; do
        eng="${target%=*}"
        remote="${target##*=}"
        if [[ "${remote}" == "none" ]]; then
            log "$(basename "${eng}"): no private repository; branch ${TAG} is not pushed"
            continue
        fi
        git -C "${eng}" push "${remote}" "refs/heads/${TAG}:refs/heads/${TAG}" \
            || die "$(basename "${eng}"): push of branch ${TAG} failed"
    done
    # The kiosk piece checks this tag out. A same-named branch must not be
    # the only ref on the remote.
    if (( ALLOW_RETAG == 1 )); then
        git -C "${KIOSK_ENG}" push --force "${KIOSK_ENG_REMOTE}" "refs/tags/${TAG}:refs/tags/${TAG}" \
            || die "evo-kiosk-eng: push of tag ${TAG} failed"
    else
        git -C "${KIOSK_ENG}" push "${KIOSK_ENG_REMOTE}" "refs/tags/${TAG}:refs/tags/${TAG}" \
            || die "evo-kiosk-eng: push of tag ${TAG} failed"
    fi
}

log "push eng branches ${TAG}"
if (( DRY_RUN == 1 )) || (( NO_PUSH == 1 )); then
    log "dry-run/no-push — would push eng branches ${TAG}"
else
    push_eng_refs
fi

publish_boot_piece

dispatch_public_cut

log "$(closing_line)"
