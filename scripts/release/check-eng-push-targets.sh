#!/usr/bin/env bash
#
# check-eng-push-targets.sh — refuse a cut that would push an eng
# branch or tag to a repository that is not private.
#
# An eng checkout holds unpublished work. The cut pushes each
# checkout's cut branch, and the kiosk checkout's tag, so the
# version commit is kept. That push must reach the repo's private
# repository and nothing else. A remote that happens to be called
# `origin` proves nothing: in a checkout that also tracks the
# public repository, `origin` can be the public one.
#
# Usage:
#   scripts/release/check-eng-push-targets.sh PATH=REMOTE [PATH=REMOTE ...]
#
# PATH is an eng checkout. REMOTE is the git remote in it that the
# cut will push to, or `none` when the repo has no private
# repository and nothing is pushed from the checkout.
#
# For every push URL of REMOTE the hosting service is asked for the
# repository's visibility (`gh repo view`). Anything but PRIVATE
# refuses: a public repository, a URL that is not a GitHub
# repository, a repository that cannot be read, a missing `gh`. The
# check changes nothing. Each PATH that is refused is named on
# stderr, and the script exits 1.

set -euo pipefail

if [[ $# -lt 1 ]]; then
    echo "usage: $(basename "$0") PATH=REMOTE [PATH=REMOTE ...]" >&2
    exit 2
fi

# Print owner/repo for a GitHub URL; fail for anything else.
slug_of() {
    local url="$1" slug
    url="${url%/}"
    url="${url%.git}"
    case "${url}" in
        git@github.com:*)       slug="${url#git@github.com:}" ;;
        ssh://git@github.com/*) slug="${url#ssh://git@github.com/}" ;;
        https://github.com/*)   slug="${url#https://github.com/}" ;;
        *) return 1 ;;
    esac
    [[ "${slug}" =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]] || return 1
    printf '%s' "${slug}"
}

failed=0
for target in "$@"; do
    if [[ "${target}" != *=* ]]; then
        echo "usage: $(basename "$0") PATH=REMOTE [PATH=REMOTE ...] (got '${target}')" >&2
        exit 2
    fi
    path="${target%=*}"
    remote="${target##*=}"
    if [[ -z "${path}" || -z "${remote}" ]]; then
        echo "usage: $(basename "$0") PATH=REMOTE [PATH=REMOTE ...] (got '${target}')" >&2
        exit 2
    fi
    if [[ "${remote}" == "none" ]]; then
        echo "ok: ${path}: no private repository named; nothing is pushed from it"
        continue
    fi
    if ! git -C "${path}" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
        echo "REFUSE: ${path}: not a git checkout" >&2
        failed=1
        continue
    fi
    if ! urls="$(git -C "${path}" remote get-url --push --all "${remote}" 2>/dev/null)" \
            || [[ -z "${urls}" ]]; then
        echo "REFUSE: ${path}: no remote named '${remote}'" >&2
        failed=1
        continue
    fi
    refused=0
    shown=""
    while IFS= read -r url; do
        [[ -n "${url}" ]] || continue
        if ! slug="$(slug_of "${url}")"; then
            echo "REFUSE: ${path}: remote '${remote}' pushes to ${url}, which is not a GitHub repository and cannot be shown private" >&2
            refused=1
            continue
        fi
        if ! command -v gh >/dev/null 2>&1; then
            echo "REFUSE: ${path}: gh is not installed; ${slug} cannot be shown private" >&2
            refused=1
            continue
        fi
        visibility="$(gh repo view "${slug}" --json visibility --jq .visibility 2>/dev/null || true)"
        if [[ "${visibility}" != "PRIVATE" ]]; then
            echo "REFUSE: ${path}: remote '${remote}' pushes to ${slug}, which is ${visibility:-not readable}, not PRIVATE" >&2
            refused=1
            continue
        fi
        shown="${shown:+${shown}, }${slug}"
    done <<< "${urls}"
    if (( refused == 1 )); then
        failed=1
        continue
    fi
    echo "ok: ${path}: remote '${remote}' pushes to ${shown} (PRIVATE)"
done

exit "${failed}"
