#!/usr/bin/env bash
#
# test-check-eng-push-targets.sh — exercise check-eng-push-targets.sh
# on throwaway checkouts and a stand-in `gh`: a remote that pushes to
# a private repository passes; a public one, one the service cannot
# read, a URL that is not a GitHub repository, a missing remote, a
# second push URL that is public, and a missing `gh` are each refused
# by name; `none` passes without asking. No network is used: the
# remote URLs are never contacted.

set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
CHECK="${HERE}/check-eng-push-targets.sh"
WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

# Stand-in gh: answers `repo view OWNER/REPO --json visibility --jq
# .visibility` from a table, fails for a repository it does not know,
# and records every question.
mkdir -p "${WORK}/bin"
cat > "${WORK}/bin/gh" <<STUB
#!/usr/bin/env bash
echo "\$*" >> "${WORK}/gh-calls"
[[ "\$1" == "repo" && "\$2" == "view" ]] || exit 2
case "\$3" in
    acme/private-one|acme/private-two) echo PRIVATE ;;
    acme/public-one)                  echo PUBLIC ;;
    acme/internal-one)                echo INTERNAL ;;
    *) echo "could not resolve to a Repository" >&2; exit 1 ;;
esac
STUB
chmod +x "${WORK}/bin/gh"
REAL_PATH="${PATH}"
export PATH="${WORK}/bin:${PATH}"

repo() {  # dir remote-name url
    git init -q "$1"
    git -C "$1" remote add "$2" "$3"
}

repo "${WORK}/priv-ssh"   origin "git@github.com:acme/private-one.git"
repo "${WORK}/priv-https" origin "https://github.com/acme/private-two"
repo "${WORK}/public"     origin "git@github.com:acme/public-one.git"
repo "${WORK}/internal"   origin "https://github.com/acme/internal-one.git"
repo "${WORK}/unknown"    origin "git@github.com:acme/no-such-repo.git"
repo "${WORK}/elsewhere"  origin "git@gitlab.example:acme/private-one.git"
repo "${WORK}/localpath"  origin "/srv/git/private-one.git"
# Two remotes, as in a checkout that tracks both sides: `origin` is
# the public repository, `eng` the private one.
repo "${WORK}/both"       origin "git@github.com:acme/public-one.git"
git -C "${WORK}/both" remote add eng "git@github.com:acme/private-one.git"
# One remote with a second push URL that is public.
repo "${WORK}/twopush"    origin "git@github.com:acme/private-one.git"
git -C "${WORK}/twopush" remote set-url --add --push origin "git@github.com:acme/private-one.git"
git -C "${WORK}/twopush" remote set-url --add --push origin "git@github.com:acme/public-one.git"
repo "${WORK}/noremote"   origin "git@github.com:acme/private-one.git"
mkdir -p "${WORK}/plain"

fail() { echo "FAIL: $*" >&2; exit 1; }

bash "${CHECK}" "${WORK}/priv-ssh=origin" "${WORK}/priv-https=origin" "${WORK}/both=eng" >/dev/null 2>&1 \
    || fail "remotes that push to private repositories must pass"

refused() {  # label target...  (the last target is the one that must be refused)
    local label="$1" out path
    shift
    path="${*: -1}"
    path="${path%=*}"
    if out="$(bash "${CHECK}" "${WORK}/priv-ssh=origin" "$@" 2>&1)"; then
        fail "${label} must be refused"
    fi
    grep -q "REFUSE: ${path}:" <<<"${out}" \
        || fail "${label} must be named in the refusal: ${out}"
    if grep -q "REFUSE: ${WORK}/priv-ssh:" <<<"${out}"; then
        fail "${label}: the private checkout must not be refused: ${out}"
    fi
}

refused "a public repository"                 "${WORK}/public=origin"
refused "an internal repository"              "${WORK}/internal=origin"
refused "a repository the service cannot read" "${WORK}/unknown=origin"
refused "a URL on another host"               "${WORK}/elsewhere=origin"
refused "a local path"                        "${WORK}/localpath=origin"
refused "the public remote of a two-remote checkout" "${WORK}/both=origin"
refused "a second push URL that is public"    "${WORK}/twopush=origin"
refused "a remote that does not exist"        "${WORK}/noremote=upstream"
refused "a path that is not a checkout"       "${WORK}/plain=origin"

# `none` passes and asks nothing.
: > "${WORK}/gh-calls"
bash "${CHECK}" "${WORK}/public=none" >/dev/null 2>&1 \
    || fail "none must pass: nothing is pushed from that checkout"
[[ ! -s "${WORK}/gh-calls" ]] || fail "none must not ask the service anything"

# The question asked is the repository's visibility, by owner/repo.
: > "${WORK}/gh-calls"
bash "${CHECK}" "${WORK}/priv-https=origin" >/dev/null 2>&1 || fail "private over https must pass"
grep -q -x -F 'repo view acme/private-two --json visibility --jq .visibility' "${WORK}/gh-calls" \
    || fail "the visibility was not asked for acme/private-two: $(cat "${WORK}/gh-calls")"

# Without gh nothing can be shown private.
mkdir -p "${WORK}/nogh"
for tool in git bash basename; do ln -s "$(command -v "${tool}")" "${WORK}/nogh/${tool}"; done
if out="$(PATH="${WORK}/nogh" bash "${CHECK}" "${WORK}/priv-ssh=origin" 2>&1)"; then
    fail "a missing gh must be refused"
fi
grep -q "gh is not installed" <<<"${out}" || fail "a missing gh must be named: ${out}"
export PATH="${REAL_PATH}"
export PATH="${WORK}/bin:${PATH}"

# Usage errors exit 2 and are not mistaken for a pass.
set +e
bash "${CHECK}" >/dev/null 2>&1; rc_none=$?
bash "${CHECK}" "${WORK}/priv-ssh" >/dev/null 2>&1; rc_bare=$?
bash "${CHECK}" "=origin" >/dev/null 2>&1; rc_nopath=$?
set -e
[[ "${rc_none}" -eq 2 && "${rc_bare}" -eq 2 && "${rc_nopath}" -eq 2 ]] \
    || fail "usage errors must exit 2 (got ${rc_none} ${rc_bare} ${rc_nopath})"

echo "test-check-eng-push-targets: PASS"
