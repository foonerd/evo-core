#!/usr/bin/env bash
# The Status identifier check gives the same answer on a working copy
# and on a fresh clone of the same commit.
#
# An eng root that is a git checkout is read through git: a name that
# stands only in an untracked or ignored file is missing, exactly as
# it is in a fresh clone. A root that is not a git checkout is read
# from the file system. A name that is a Markdown file of the journal
# names a journal document and is not looked for in the eng roots.
# In fail mode a journal that cannot be found fails the check.
#
# Every case builds its own journal and eng roots in a temporary
# directory and runs the shipped check against them.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CHECK="${SCRIPT_DIR}/../../preflight/check-identifier-freshness.py"

PASS=0
FAIL=0
pass() { echo "PASS  $*"; PASS=$((PASS + 1)); }
fail() { echo "FAIL  $*"; FAIL=$((FAIL + 1)); }

[[ -r "${CHECK}" ]] || { echo "FAIL  the check is not at ${CHECK}" >&2; exit 1; }

WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

# Fixture commits never read the machine's git identity.
export GIT_AUTHOR_NAME="fixture" GIT_AUTHOR_EMAIL="fixture@example.invalid"
export GIT_COMMITTER_NAME="fixture" GIT_COMMITTER_EMAIL="fixture@example.invalid"
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null

# new_journal DIR NAME... — a journal with one realised record whose
# Status line claims every NAME.
new_journal() {
    local dir="$1" claims="" name
    shift
    mkdir -p "${dir}/adr"
    for name in "$@"; do
        claims+=" \`${name}\`"
    done
    printf 'Status: Accepted — Realised. Shipped as%s.\n\nBody text.\n' \
        "${claims}" > "${dir}/adr/0001-sample.md"
}

# new_checkout DIR — an eng root that is a git checkout with one
# tracked file and an ignore rule.
new_checkout() {
    local dir="$1"
    mkdir -p "${dir}/src"
    git -C "${dir}" init -q
    printf 'ignored-notes/\n' > "${dir}/.gitignore"
    printf 'fn placeholder() {}\n' > "${dir}/src/lib.rs"
    git -C "${dir}" add -A
    git -C "${dir}" commit -q -m "fixture"
}

# run_check MODE JOURNAL ROOT[:ROOT...] — prints the check's stderr,
# returns its exit status.
run_check() {
    EVO_IDENTIFIER_FRESHNESS_MODE="$1" EVO_INTERNAL_ROOT="$2" EVO_ENG_ROOTS="$3" \
        python3 -B "${CHECK}" 2>&1
}

expect() {
    local label="$1" want_status="$2" want_text="$3" got_status=0 out
    shift 3
    out="$(run_check "$@")" || got_status=$?
    if [[ "${got_status}" -ne "${want_status}" ]]; then
        fail "${label}: exit ${got_status}, expected ${want_status}"
        printf '%s\n' "${out}" | sed 's/^/        /'
        return 0
    fi
    if [[ -n "${want_text}" ]] && ! grep -Fq -- "${want_text}" <<<"${out}"; then
        fail "${label}: output does not hold '${want_text}'"
        printf '%s\n' "${out}" | sed 's/^/        /'
        return 0
    fi
    pass "${label}"
}

# ---- 1. A name in a tracked file is present ----
J="${WORK}/c1/journal"; R="${WORK}/c1/root"
new_journal "${J}" "sample_shipped_name"
new_checkout "${R}"
printf 'fn sample_shipped_name() {}\n' >> "${R}/src/lib.rs"
git -C "${R}" commit -q -am "ship the name"
expect "a name in a tracked file is present" 0 "1 Status identifiers resolved" fail "${J}" "${R}"

# ---- 2. A name only in an untracked file is missing ----
J="${WORK}/c2/journal"; R="${WORK}/c2/root"
new_journal "${J}" "sample_untracked_name"
new_checkout "${R}"
printf 'sample_untracked_name\n' > "${R}/src/left-behind.txt"
expect "a name only in an untracked file is missing" 1 "sample_untracked_name" fail "${J}" "${R}"

# ---- 3. A name only in an ignored file is missing ----
J="${WORK}/c3/journal"; R="${WORK}/c3/root"
new_journal "${J}" "sample_ignored_name"
new_checkout "${R}"
mkdir -p "${R}/ignored-notes"
printf 'sample_ignored_name\n' > "${R}/ignored-notes/rules.txt"
expect "a name only in an ignored file is missing" 1 "sample_ignored_name" fail "${J}" "${R}"

# ---- 4. The working copy and a fresh clone of it agree ----
CLONE="${WORK}/c3/clone"
git clone -q "${R}" "${CLONE}"
expect "a fresh clone of that commit gives the same answer" 1 "sample_ignored_name" fail "${J}" "${CLONE}"

# ---- 5. A file name is present only when git tracks the file ----
J="${WORK}/c5/journal"; R="${WORK}/c5/root"
new_journal "${J}" "sample-tool.sh"
new_checkout "${R}"
printf '#!/bin/sh\n' > "${R}/src/sample-tool.sh"
expect "a file git does not track does not count by its name" 1 "sample-tool.sh" fail "${J}" "${R}"
git -C "${R}" add src/sample-tool.sh
git -C "${R}" commit -q -m "track the tool"
expect "the same file counts once git tracks it" 0 "1 Status identifiers resolved" fail "${J}" "${R}"

# ---- 6. A path is present when git tracks a file under it ----
J="${WORK}/c6/journal"; R="${WORK}/c6/root"
new_journal "${J}" "src/lib.rs" "src/absent_module.rs"
new_checkout "${R}"
expect "a tracked path is present and an absent one is named" 1 "src/absent_module.rs" fail "${J}" "${R}"
out="$(run_check fail "${J}" "${R}")" || true
if grep -Fq "src/lib.rs" <<<"${out}"; then
    fail "the tracked path was reported missing"
else
    pass "the tracked path was not reported missing"
fi

# A path counts as written even where a file name alone would not:
# the name search skips directories called target.
J="${WORK}/c6b/journal"; R="${WORK}/c6b/root"
new_journal "${J}" "fixtures/target/descriptor.toml"
new_checkout "${R}"
mkdir -p "${R}/fixtures/target"
printf 'kind = "sample"\n' > "${R}/fixtures/target/descriptor.toml"
git -C "${R}" add -A
git -C "${R}" commit -q -m "a tracked file under a directory called target"
expect "a tracked path counts as written" 0 "1 Status identifiers resolved" fail "${J}" "${R}"

# ---- 7. Markdown and build output do not confirm a name ----
J="${WORK}/c7/journal"; R="${WORK}/c7/root"
new_journal "${J}" "sample_doc_only_name" "sample_dist_only_name"
new_checkout "${R}"
mkdir -p "${R}/docs" "${R}/pkg/dist"
printf 'sample_doc_only_name\n' > "${R}/docs/guide.md"
printf 'sample_dist_only_name\n' > "${R}/pkg/dist/bundle.txt"
git -C "${R}" add -A
git -C "${R}" commit -q -m "docs and build output"
out="$(run_check fail "${J}" "${R}")" && status=0 || status=$?
if [[ "${status}" -eq 1 ]] && grep -Fq 'sample_doc_only_name' <<<"${out}" \
        && grep -Fq 'sample_dist_only_name' <<<"${out}"; then
    pass "tracked Markdown and tracked build output do not confirm a name"
else
    fail "tracked Markdown or build output confirmed a name (exit ${status})"
    printf '%s\n' "${out}" | sed 's/^/        /'
fi

# ---- 8. A journal document is not looked for in the eng roots ----
J="${WORK}/c8/journal"; R="${WORK}/c8/root"
new_journal "${J}" "notes-of-the-day.md" "sample_shipped_name"
printf 'notes\n' > "${J}/notes-of-the-day.md"
new_checkout "${R}"
printf 'fn sample_shipped_name() {}\n' >> "${R}/src/lib.rs"
git -C "${R}" commit -q -am "ship the name"
expect "a journal document is counted, not searched for" 0 \
    "1 journal document name(s) not looked for in the eng roots" fail "${J}" "${R}"
expect "the other name of that record is still resolved" 0 \
    "1 Status identifiers resolved" fail "${J}" "${R}"

# ---- 9. A Markdown name the journal does not hold is still checked ----
J="${WORK}/c9/journal"; R="${WORK}/c9/root"
new_journal "${J}" "no-such-notes.md"
new_checkout "${R}"
expect "a Markdown name that is in neither place is missing" 1 "no-such-notes.md" fail "${J}" "${R}"

# Only Markdown names a journal document. Another file of the journal
# with the claimed name does not stand in for shipped code.
J="${WORK}/c9b/journal"; R="${WORK}/c9b/root"
new_journal "${J}" "tools/sample-helper.sh"
mkdir -p "${J}/tools"
printf '#!/bin/sh\n' > "${J}/tools/sample-helper.sh"
new_checkout "${R}"
expect "a journal file that is not Markdown does not stand in for code" 1 \
    "tools/sample-helper.sh" fail "${J}" "${R}"

# ---- 10. A journal document outside the journal is not accepted ----
J="${WORK}/c10/journal"; R="${WORK}/c10/root"
new_journal "${J}" "../outside.md"
printf 'outside\n' > "${WORK}/c10/outside.md"
new_checkout "${R}"
expect "a name that climbs out of the journal is not a journal document" 1 "../outside.md" fail "${J}" "${R}"

# ---- 11. A root that is not a git checkout is read from the file system ----
J="${WORK}/c11/journal"; R="${WORK}/c11/tree"
new_journal "${J}" "sample_plain_tree_name" "plain-tool.sh"
mkdir -p "${R}/src"
printf 'sample_plain_tree_name\n' > "${R}/src/code.txt"
printf '#!/bin/sh\n' > "${R}/src/plain-tool.sh"
expect "an extracted tree is read from the file system" 0 "2 Status identifiers resolved" fail "${J}" "${R}"

# ---- 12. A directory inside another checkout is not read through it ----
# The tree sits inside a checkout that ignores it. Read through the
# outer checkout's git it would be empty.
OUTER="${WORK}/c12/outer"
new_checkout "${OUTER}"
J="${WORK}/c12/journal"; R="${OUTER}/ignored-notes/tree"
new_journal "${J}" "sample_nested_tree_name"
mkdir -p "${R}"
printf 'sample_nested_tree_name\n' > "${R}/code.txt"
expect "a tree inside another checkout is read from the file system" 0 \
    "1 Status identifiers resolved" fail "${J}" "${R}"

# ---- 13. Fail mode does not pass unread; warn mode reports and passes ----
R="${WORK}/c1/root"
expect "fail mode fails when the journal cannot be found" 1 \
    "In fail mode the check does not pass unread" fail "${WORK}/no-journal-here" "${R}"
expect "warn mode reports a journal that cannot be found and passes" 0 \
    "Skipping" warn "${WORK}/no-journal-here" "${R}"

# ---- 14. Warn mode reports a missing name and passes ----
expect "warn mode names a missing identifier and passes" 0 "sample_untracked_name" \
    warn "${WORK}/c2/journal" "${WORK}/c2/root"

echo
echo "identifier-freshness: ${PASS} passed, ${FAIL} failed"
[[ ${FAIL} -eq 0 ]]
