#!/usr/bin/env bash
#
# check-public-leaks-positive.sh — prove the public-leak gate fires.
#
# A clean run of check-public-leaks.sh is not evidence. It is a
# negative from an instrument nobody has shown can report a
# positive, and a class that matches nothing passes every file ever
# written. A missing class and a broken class look identical from
# outside, and both look like success.
#
# This reads the class list out of the gate itself, plants a sample
# for each one in a throwaway tree laid out like the scanned paths,
# and asserts the gate reports that class by name. Being rejected is
# not enough on its own: without the name, one class could be
# credited for a hit that another class found.
#
# A class added to the gate without a plant here fails this control
# rather than passing unproven.
#
# The private classes are proved the same way, with samples read from
# the private identifier list, so nothing private is written in this
# file. Each sample is planted outside the scanned paths and under an
# extension the journal-voice classes do not read, because the
# private classes read every file; then inside a guard script, and
# as a path name. The handling of the list is proved with a stand-in
# list made here: a missing, unreadable or malformed list fails the
# gate for its own reason, a class meant for another repository does
# not fire, and --public-classes-only says in its verdict that the
# private classes were not read.
#
# Usage:
#   check-public-leaks-positive.sh [--public-classes-only]
#
# Without the flag the private identifier list is required and each
# of its classes is proved. With it, only the stand-in list is used:
# the mechanism is proved, the private classes are not.
#
# The working tree is never touched: the gate is copied into a
# temporary directory and run from there.
#
# Exits 0 only when every class is proved and the unplanted tree is
# clean.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
GATE="${REPO_ROOT}/scripts/preflight/check-public-leaks.sh"
LIB="${REPO_ROOT}/scripts/preflight/private-identifiers.sh"
if [[ ! -f "${GATE}" || ! -f "${LIB}" ]]; then
    echo "positive-control: gate or list reader missing under scripts/preflight" >&2
    exit 1
fi

PUBLIC_ONLY=0
case "${1:-}" in
    "") ;;
    --public-classes-only) PUBLIC_ONLY=1 ;;
    *)
        echo "usage: check-public-leaks-positive.sh [--public-classes-only]" >&2
        exit 2
        ;;
esac

# shellcheck source=scripts/preflight/private-identifiers.sh
source "${LIB}"

GATE_REPO="$(sed -n 's/^GATE_REPO="\(.*\)"$/\1/p' "${GATE}")"
if [[ -z "${GATE_REPO}" ]]; then
    echo "positive-control: the gate names no repository (GATE_REPO)." >&2
    exit 1
fi

REAL_LIST="${EVO_PRIVATE_IDENTIFIER_LIST:-}"
if [[ ${PUBLIC_ONLY} -eq 0 && -z "${REAL_LIST}" ]]; then
    echo "positive-control: EVO_PRIVATE_IDENTIFIER_LIST is not set." >&2
    echo "The private classes cannot be proved without the list." >&2
    echo "--public-classes-only proves the mechanism with a stand-in list." >&2
    exit 1
fi

# The class labels, in the gate's own words, read from the gate so
# the two cannot drift. Handles both layouts the gate uses: the
# label inline after `scan_pattern`, and the label on the
# continuation line below it.
mapfile -t CLASSES < <(
    awk '
        /scan_pattern/ {
            if (match($0, /scan_pattern[[:space:]]+"[^"]*"/)) {
                s = substr($0, RSTART, RLENGTH)
                sub(/^scan_pattern[[:space:]]+"/, "", s)
                sub(/"$/, "", s)
                print s
                want = 0
                next
            }
            if ($0 ~ /\\[[:space:]]*$/) { want = 1 }
            next
        }
        want {
            if (match($0, /"[^"]*"/)) {
                print substr($0, RSTART + 1, RLENGTH - 2)
            }
            want = 0
        }
    ' "${GATE}"
)
if [[ ${#CLASSES[@]} -eq 0 ]]; then
    echo "positive-control: no classes found in ${GATE}." >&2
    exit 1
fi

# Sample text for each class, keyed by the label the gate prints.
# Two parallel lists rather than a `case`, because a case label is a
# glob and these carry parentheses and other characters a glob would
# reinterpret.
SAMPLE_KEYS=(
    "ADR identifiers in source (rewrite descriptively)"
    "Engineering-side document filenames in source"
    "Release-prep narrative term 'closure-debt' (rewrite as the framework property)"
    "Buildout-phase identifiers (Phase X.Y) — rewrite descriptively"
    "Parked-decision identifiers (PD-NNN) — rewrite descriptively"
    "Risk-register identifiers (R-NNN) — rewrite descriptively"
    "GAPS document references — rewrite descriptively"
)
SAMPLE_VALS=(
    "see ADR-0161 for the rationale"
    "recorded in SESSION_LOG"
    "carried as closure-debt"
    "landed in Phase 2.1"
    "PD-017 covers this"
    "R-042 covers this"
    "listed in GAPS"
)

sample_for() {
    local want="$1" i
    for i in "${!SAMPLE_KEYS[@]}"; do
        # POSIX string equality: `[[ = ]]` would glob the right side.
        if [ "${SAMPLE_KEYS[$i]}" = "${want}" ]; then
            printf '%s' "${SAMPLE_VALS[$i]}"
            return 0
        fi
    done
    return 1
}

WORKDIR="$(mktemp -d "${TMPDIR:-/tmp}/leak-positive.XXXXXX")"
# shellcheck disable=SC2317,SC2329  # invoked via the EXIT trap
cleanup() { rm -rf "${WORKDIR}" "${WORKDIR}.lists"; }
trap cleanup EXIT

# Mirror enough of the repository for the gate to run: it resolves
# its own root from where it sits and scans a fixed list of paths
# relative to that root.
mkdir -p "${WORKDIR}/scripts/preflight"
cp "${GATE}" "${WORKDIR}/scripts/preflight/check-public-leaks.sh"
cp "${LIB}" "${WORKDIR}/scripts/preflight/private-identifiers.sh"
chmod +x "${WORKDIR}/scripts/preflight/check-public-leaks.sh"

# The stand-in list: one plain class, one limited to this repository
# and another, one limited to a repository that is not this one.
# Each sample is put together here, at run time, so that no file of
# this repository carries a string a stand-in class matches.
LISTS="${WORKDIR}.lists"
mkdir -p "${LISTS}"
STANDIN_LIST="${LISTS}/standin-list.tsv"
STANDIN_SAMPLE="zz-standin-$((3 + 4))"
HERE_SAMPLE="yy-standin-$((3 + 4))"
ELSEWHERE_SAMPLE="xx-standin-$((3 + 4))"
{
    printf '# stand-in list of the positive control\n\n'
    printf '%s\t%s\t%s\n' \
        "Stand-in class" 'zz-standin-[0-9]+' "${STANDIN_SAMPLE}"
    printf '%s\t%s\t%s\t%s\n' \
        "Stand-in class limited to this repository" \
        'yy-standin-[0-9]+' "${HERE_SAMPLE}" \
        "only=another-repository,${GATE_REPO}"
    printf '%s\t%s\t%s\t%s\n' \
        "Stand-in class limited to another repository" \
        'xx-standin-[0-9]+' "${ELSEWHERE_SAMPLE}" \
        'only=another-repository'
} > "${STANDIN_LIST}"
export EVO_PRIVATE_IDENTIFIER_LIST="${STANDIN_LIST}"
# The scanned paths, however the gate happens to declare the array —
# all on one line, or one entry per line. Bounded to the array
# itself: a looser read picks up the exclusion list further down and
# plants into a directory nothing scans, which looks exactly like a
# class that does not fire.
mapfile -t SCANNED < <(
    awk '
        /SCAN_PATHS=\(/ { inarr = 1 }
        inarr {
            line = $0
            sub(/^.*SCAN_PATHS=\(/, "", line)
            sub(/#.*$/, "", line)
            if (match(line, /\)/)) {
                line = substr(line, 1, RSTART - 1)
                done = 1
            }
            while (match(line, /"[^"]*"/)) {
                print substr(line, RSTART + 1, RLENGTH - 2)
                line = substr(line, RSTART + RLENGTH)
            }
            if (done) { exit }
        }
    ' "${GATE}"
)
if [[ ${#SCANNED[@]} -eq 0 ]]; then
    echo "positive-control: no SCAN_PATHS found in ${GATE}." >&2
    exit 1
fi
for d in "${SCANNED[@]}"; do
    mkdir -p "${WORKDIR}/${d}"
done

# The plant lands in the first scanned path, under an extension the
# gate includes.
PLANT_FILE="${WORKDIR}/${SCANNED[0]}/positive-control-plant.md"

# The gate's output goes beside the tree, not into it: the private
# classes read every file of the tree, and a report left inside it
# would be read back on the next run.
OUT="${LISTS}/out.txt"
run_gate() {
    ( cd "${WORKDIR}" \
        && bash "scripts/preflight/check-public-leaks.sh" ) \
        >"${OUT}" 2>&1
}
# The same, with no list in the environment, or with the named one.
run_gate_without_list() {
    ( cd "${WORKDIR}" \
        && env -u EVO_PRIVATE_IDENTIFIER_LIST \
            bash "scripts/preflight/check-public-leaks.sh" "$@" ) \
        >"${OUT}" 2>&1
}
run_gate_with_list() {
    ( cd "${WORKDIR}" \
        && env EVO_PRIVATE_IDENTIFIER_LIST="$1" \
            bash "scripts/preflight/check-public-leaks.sh" ) \
        >"${OUT}" 2>&1
}

# The unplanted case first: if an empty tree were reported as
# failing, every assertion below would pass for the wrong reason.
rm -f "${PLANT_FILE}"
if ! run_gate; then
    echo "positive-control: an unplanted tree FAILED." >&2
    cat "${OUT}" >&2
    exit 1
fi

for class in "${CLASSES[@]}"; do
    if ! sample="$(sample_for "${class}")"; then
        echo "positive-control: no plant for class: ${class}" >&2
        echo "The gate defines it and nothing here triggers it, so" >&2
        echo "it would pass unproven. Add a sample to SAMPLE_KEYS /" >&2
        echo "SAMPLE_VALS." >&2
        exit 1
    fi
    printf '%s\n' "${sample}" >"${PLANT_FILE}"
    if run_gate; then
        echo "positive-control: planted '${sample}' was CLEAN." >&2
        echo "The class ${class} matches nothing." >&2
        cat "${OUT}" >&2
        exit 1
    fi
    if ! grep -Fq "=== ${class} ===" "${OUT}"; then
        echo "positive-control: the tree was rejected but ${class}" >&2
        echo "was not the class that reported it." >&2
        cat "${OUT}" >&2
        exit 1
    fi
done

rm -f "${PLANT_FILE}"
if ! run_gate; then
    echo "positive-control: the tree still FAILS after unplanting." >&2
    cat "${OUT}" >&2
    exit 1
fi

fail() {
    echo "positive-control: $1" >&2
    cat "${OUT}" >&2
    exit 1
}

# prove_private ROUND — every class of the list named in
# EVO_PRIVATE_IDENTIFIER_LIST.
PROVED_PRIVATE=0
prove_private() {
    local round="$1" i sample label
    local outside="${WORKDIR}/outside-the-scanned-paths/deep/plant.cfg"
    local guard="${WORKDIR}/scripts/preflight/check-public-leaks-positive.sh"
    if ! load_private_identifiers "${GATE_REPO}" 2>"${OUT}"; then
        fail "${round}: the list cannot be read."
    fi
    local -a labels=("${PRIVATE_LABELS[@]}") samples=("${PRIVATE_SAMPLES[@]}")

    if ! run_gate; then
        fail "${round}: an unplanted tree FAILED."
    fi
    mkdir -p "$(dirname "${outside}")"
    for i in "${!samples[@]}"; do
        sample="${samples[$i]}" label="${labels[$i]}"
        # Outside every scanned path, under an extension the
        # journal-voice classes do not read.
        printf '%s\n' "${sample}" > "${outside}"
        if run_gate; then
            fail "${round}: a private sample outside the scanned paths was CLEAN (class $((i + 1)))."
        fi
        if ! grep -Fq "=== ${label} ===" "${OUT}"; then
            fail "${round}: the tree was rejected but class $((i + 1)) did not report it."
        fi
        rm -f "${outside}"
    done

    # Inside a guard script: the guards are exempt from the
    # journal-voice classes only.
    printf '# %s\n' "${samples[0]}" > "${guard}"
    if run_gate; then
        fail "${round}: a private sample inside a guard script was CLEAN."
    fi
    rm -f "${guard}"

    # As a path name, with clean contents.
    printf 'clean contents\n' > "${WORKDIR}/outside-the-scanned-paths/${samples[0]}"
    if run_gate; then
        fail "${round}: a private sample as a path name was CLEAN."
    fi
    if ! grep -Fq "(path name) " "${OUT}"; then
        fail "${round}: the path name was not reported as a path name."
    fi
    rm -f "${WORKDIR}/outside-the-scanned-paths/${samples[0]}"

    if ! run_gate; then
        fail "${round}: the tree still FAILS after unplanting."
    fi
    PROVED_PRIVATE=${#labels[@]}
}

# ------------------------------------------------------------------
# Round one: the stand-in list. Always run.
# ------------------------------------------------------------------
prove_private "stand-in list"
if [[ ${PROVED_PRIVATE} -ne 2 ]]; then
    echo "positive-control: the stand-in list should give two classes here, gave ${PROVED_PRIVATE}." >&2
    exit 1
fi

# A class limited to another repository must not fire here.
mkdir -p "${WORKDIR}/outside-the-scanned-paths"
printf '%s\n' "${ELSEWHERE_SAMPLE}" > "${WORKDIR}/outside-the-scanned-paths/elsewhere.cfg"
if ! run_gate; then
    fail "a class limited to another repository fired here."
fi
rm -f "${WORKDIR}/outside-the-scanned-paths/elsewhere.cfg"

# No list, and no flag saying the list cannot exist: fail.
if run_gate_without_list; then
    fail "the gate PASSED with no private identifier list."
fi

# With the flag it passes, and says what it did not read.
if ! run_gate_without_list --public-classes-only; then
    fail "--public-classes-only FAILED on a tree with no journal voice."
fi
if ! grep -Fq "private identifier list not read" "${OUT}"; then
    fail "--public-classes-only passed without saying the list was not read."
fi

# A list that cannot be trusted fails the gate, and for its own
# reason: the reason is asserted, so that a list failing for some
# other cause cannot stand in for the check. It fails before anything
# is scanned: a gate that went on to scan with such a list prints a
# punch list, and a punch list quotes the files it read, the reader's
# own messages among them.
broken_list() {
    local what="$1" file="${LISTS}/$2" reason="$3"
    if run_gate_with_list "${file}"; then
        fail "the gate PASSED with ${what}."
    fi
    if grep -q '^=== ' "${OUT}"; then
        fail "the gate went on to scan with ${what}."
    fi
    if ! grep -Fq -- "${reason}" "${OUT}"; then
        fail "the gate failed with ${what}, but not for that reason."
    fi
}
broken_list "a list file that does not exist" "absent.tsv" "cannot be read"
: > "${LISTS}/empty.tsv"
broken_list "an empty list" "empty.tsv" "no class applies"
printf '%s\t%s\n' "Two fields" 'zz-[0-9]+' > "${LISTS}/two-fields.tsv"
broken_list "a line of two fields" "two-fields.tsv" "is not label, expression, sample"
printf '%s\t%s\t%s\n' "Sample not matched" 'zz-[0-9]+' 'zz-none' > "${LISTS}/sample.tsv"
broken_list "a sample its own expression does not match" "sample.tsv" \
    "not matched by its own expression"
printf '%s\t%s\t%s\n' "Invalid expression" 'zz-([0-9]+' 'zz-1' > "${LISTS}/invalid.tsv"
broken_list "an invalid expression" "invalid.tsv" "the expression is not valid"
printf '%s\t%s\t%s\n' "Matches everything" 'z*' 'zz' > "${LISTS}/everything.tsv"
broken_list "an expression that matches an empty line" "everything.tsv" \
    "matches an empty line"
printf '%s\t%s\t%s\t%s\n' "Bad fourth field" 'zz-[0-9]+' 'zz-1' 'repo=x' > "${LISTS}/fourth.tsv"
broken_list "a fourth field that is not only=NAME" "fourth.tsv" "is not only=NAME"
printf '%s\t%s\t%s\t%s\n' "Elsewhere only" 'zz-[0-9]+' 'zz-1' 'only=another-repository' \
    > "${LISTS}/none-applies.tsv"
broken_list "a list of which no class applies here" "none-applies.tsv" "no class applies"

# A git checkout with nothing committed lists no file. That must be
# a failure, never a pass: a listing that comes back empty has shown
# nothing.
FRESH="${LISTS}/fresh-checkout"
mkdir -p "${FRESH}/scripts/preflight"
cp "${GATE}" "${FRESH}/scripts/preflight/check-public-leaks.sh"
cp "${LIB}" "${FRESH}/scripts/preflight/private-identifiers.sh"
git -C "${FRESH}" init -q
if ( cd "${FRESH}" && bash "scripts/preflight/check-public-leaks.sh" ) >"${OUT}" 2>&1; then
    fail "a checkout with nothing committed PASSED — gate is blind."
fi
if ! grep -Fq "no file to scan" "${OUT}"; then
    fail "a checkout with nothing committed failed, but not for having nothing to scan."
fi

# No release step may tell the gate to skip the private classes.
if grep -rn -e '--public-classes-only' "${REPO_ROOT}/scripts/release" >"${OUT}" 2>&1; then
    fail "a release script passes --public-classes-only."
fi

if [[ ${PUBLIC_ONLY} -eq 1 ]]; then
    echo "positive-control: ${#CLASSES[@]} journal-voice classes and the stand-in list caught;" \
         "private classes read every file, guard scripts and path names included;" \
         "a missing or broken list fails; unplanted tree clean." \
         "The private identifier list was NOT read: its classes are not proved."
    exit 0
fi

# ------------------------------------------------------------------
# Round two: the private identifier list itself.
# ------------------------------------------------------------------
export EVO_PRIVATE_IDENTIFIER_LIST="${REAL_LIST}"
prove_private "private list"

echo "positive-control: ${#CLASSES[@]} journal-voice classes and ${PROVED_PRIVATE} private classes caught;" \
     "private classes read every file, guard scripts and path names included;" \
     "a missing or broken list fails; unplanted tree clean."
exit 0
