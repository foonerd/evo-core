#!/usr/bin/env python3
# SPDX-License-Identifier: LicenseRef-Evo-Source-1.0
#
# check-identifier-freshness.py — Status-line identifier gate for
# Realised decision records in the sibling engineering journal.
#
# Living claims only: Status paragraph of files whose Status
# contains "Realised". Extracts backtick identifiers that look
# like code and are positively claimed (skips negative clauses,
# brace-globs, templates, multi-word prose).
#
# Does NOT scan session-log and risk-register bodies, design novels,
# CHANGELOG, or scratchpads.
#
# What counts as present. An eng root that is a git checkout is read
# through git: only files git tracks are searched. A file that is
# untracked or ignored cannot satisfy a claim, so a working copy and
# a fresh clone of the same commit give the same answer. A root that
# is not a git checkout (an extracted tree) is read from the file
# system.
#
# A backtick name that ends in .md and is a file of the journal
# itself names a journal document, not a shipped identifier. It is
# counted and not looked for in the eng roots.
#
# Modes (EVO_IDENTIFIER_FRESHNESS_MODE):
#   warn (default) — report, exit 0; a journal or eng roots that
#                    cannot be found are reported and skipped
#   fail           — exit 1 on missing positively-claimed ids, and
#                    exit 1 when the journal or the eng roots cannot
#                    be found: the check does not pass unread

from __future__ import annotations

import os
import re
import subprocess
import sys
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent.parent

DEFAULT_INTERNAL = REPO_ROOT.parent.parent / "evo-internal"
if not DEFAULT_INTERNAL.is_dir():
    DEFAULT_INTERNAL = REPO_ROOT.parent / "evo-internal"

HEX_SHA = re.compile(r"^[0-9a-f]{7,40}$", re.I)
DATEISH = re.compile(r"^\d{4}-\d{2}-\d{2}")
ADR_REF = re.compile(r"^ADR-\d+", re.I)
TICK_RE = re.compile(r"`([^`]+)`")

NOISE_TOKENS = {
    "evo-core-eng",
    "evo-ui-eng",
    "evo-device-audio",
    "evo-plugin-sdk",
    "evo-witness",
    "Status",
    "Realised",
    "Accepted",
    "Decision",
    "Consequences",
}

# Sentence-level negative claim markers (token skipped if its
# enclosing sentence matches).
NEG_SENTENCE = re.compile(
    r"(?i)(\*\*not\*\*|not realised|not claimed|are absent|"
    r"remains? open|contrast only|never shipped|"
    r"are \*\*not\*\*|is \*\*not\*\*|not\s+Realised)"
)


def mode() -> str:
    m = os.environ.get("EVO_IDENTIFIER_FRESHNESS_MODE", "warn").strip().lower()
    return "fail" if m == "fail" else "warn"


def eng_roots() -> list[Path]:
    override = os.environ.get("EVO_ENG_ROOTS")
    if override:
        return [Path(p) for p in override.split(":") if p]
    siblings = REPO_ROOT.parent
    candidates = [
        REPO_ROOT,
        siblings / "evo-device-audio",
        siblings / "evo-catalogue-schemas",
        siblings / "evo-ui-eng",
    ]
    return [p for p in candidates if p.is_dir()]


def internal_root() -> Path:
    override = os.environ.get("EVO_INTERNAL_ROOT")
    if override:
        return Path(override)
    return DEFAULT_INTERNAL


def status_paragraph(text: str) -> str:
    """First Status block only — stop at blank line so bullet
    closing-chains are not treated as living Status claims."""
    m = re.search(r"(?im)^Status:\s*(.+)$", text)
    if not m:
        return ""
    # Start from Status line; accumulate until blank line or Date/
    # Deciders / heading.
    lines = text[m.start() :].splitlines()
    out: list[str] = []
    for i, line in enumerate(lines):
        if i == 0:
            # Strip leading "Status:"
            out.append(re.sub(r"(?i)^Status:\s*", "", line))
            continue
        if not line.strip():
            break
        if re.match(r"(?i)^(Date|Deciders|Related|Amends):", line):
            break
        if line.startswith("## "):
            break
        out.append(line)
    return " ".join(out).strip()


def sentence_for(status: str, start: int, end: int) -> str:
    left = max(status.rfind(".", 0, start), status.rfind(";", 0, start))
    right_candidates = [
        i for i in (status.find(".", end), status.find(";", end)) if i != -1
    ]
    right = min(right_candidates) if right_candidates else len(status)
    return status[left + 1 : right + 1]


def is_codeish(tok: str) -> bool:
    t = tok.strip()
    if not t or len(t) < 3:
        return False
    if t in NOISE_TOKENS:
        return False
    if HEX_SHA.match(t) or DATEISH.match(t) or ADR_REF.match(t):
        return False
    if t.startswith("http"):
        return False
    # Brace globs, templates, wildcards, expressions, multi-word prose
    if any(c in t for c in ("{", "}", "<", ">", "*", "==", " ", '"', "'")):
        return False
    if "..." in t or t.startswith("pub "):
        return False
    if any(c in t for c in (".", "/", "_", "::")):
        return True
    if re.search(r"[A-Z][a-z]+[A-Z]", t):
        return True
    return False


def positively_claimed_ticks(status: str) -> list[str]:
    out: list[str] = []
    seen: set[str] = set()
    for m in TICK_RE.finditer(status):
        tok = m.group(1)
        if not is_codeish(tok):
            continue
        sent = sentence_for(status, m.start(), m.end())
        if NEG_SENTENCE.search(sent):
            continue
        if tok not in seen:
            seen.add(tok)
            out.append(tok)
    return out


_TRACKED: dict[Path, list[str] | None] = {}

# Directories never searched, at any depth.
SKIP_DIRS = ("target", "node_modules", "dist", "build")


def tracked_files(root: Path) -> list[str] | None:
    """Paths git tracks under root, relative to it. None when root is
    not the top of a git checkout: the caller then reads the file
    system."""
    if root in _TRACKED:
        return _TRACKED[root]
    listed: list[str] | None = None
    try:
        top = subprocess.run(
            ["git", "-C", str(root), "rev-parse", "--show-toplevel"],
            capture_output=True,
            text=True,
            check=False,
        )
        if top.returncode == 0 and Path(top.stdout.strip()).resolve() == root.resolve():
            ls = subprocess.run(
                ["git", "-C", str(root), "ls-files", "-z"],
                capture_output=True,
                check=False,
            )
            if ls.returncode == 0:
                listed = [
                    p
                    for p in ls.stdout.decode("utf-8", "replace").split("\0")
                    if p
                ]
    except FileNotFoundError:
        listed = None
    _TRACKED[root] = listed
    return listed


def git_content(needle: str, root: Path) -> bool:
    """Fixed-string search of the files git tracks under root, with
    the same exclusions as the file-system search."""
    cmd = [
        "git",
        "-C",
        str(root),
        "grep",
        "-F",
        "-l",
        "-e",
        needle,
        "--",
        ".",
        ":(exclude,glob)**/*.md",
    ] + [f":(exclude,glob)**/{d}/**" for d in SKIP_DIRS]
    r = subprocess.run(cmd, capture_output=True, text=True, check=False)
    if r.returncode > 1:
        print(
            f"check-identifier-freshness: git grep failed in {root}: "
            f"{r.stderr.strip()}",
            file=sys.stderr,
        )
        sys.exit(2)
    return r.returncode == 0 and bool(r.stdout.strip())


def tracked_path_exists(rel: str, file_base: str, files: list[str]) -> bool:
    """rel is a tracked file or a directory holding one, or file_base
    is the name of a tracked file or of a directory on the way to
    one. Build and dependency directories do not count."""
    rel = rel.strip("/")
    for path in files:
        if rel and (path == rel or path.startswith(rel + "/")):
            return True
        parts = path.split("/")
        if "target" in parts or "node_modules" in parts:
            continue
        if file_base and file_base in parts:
            return True
    return False


def is_journal_document(tok: str, internal: Path) -> bool:
    """tok names a Markdown file of the journal itself."""
    if not tok.endswith(".md") or tok.startswith("/"):
        return False
    if ".." in Path(tok).parts:
        return False
    return (internal / tok).is_file()


def rg_content(needle: str, roots: list[Path]) -> bool:
    """Fixed-string content search across eng roots, excluding
    build outputs and Markdown (so doc drift does not self-confirm).
    A git checkout is searched through git (tracked files only);
    any other root with grep -r, which is universally present on
    Unix; no external tooling dep."""
    cmd = [
        "grep",
        "-r",
        "-F",
        "-l",
        "-m",
        "1",
        "--exclude-dir=.git",
        "--exclude-dir=target",
        "--exclude-dir=node_modules",
        "--exclude-dir=dist",
        "--exclude-dir=build",
        "--exclude=*.md",
        "--",
        needle,
    ]
    for root in roots:
        if tracked_files(root) is not None:
            if git_content(needle, root):
                return True
            continue
        try:
            r = subprocess.run(
                cmd + [str(root)],
                capture_output=True,
                text=True,
                check=False,
            )
        except FileNotFoundError:
            print(
                "check-identifier-freshness: grep not found on PATH",
                file=sys.stderr,
            )
            sys.exit(2)
        # grep exits 0 on match, 1 on no match, >1 on error.
        if r.returncode == 0 and r.stdout.strip():
            return True
    return False


def rg_exists(needle: str, roots: list[Path]) -> bool:
    if rg_content(needle, roots):
        return True

    # Path / basename existence under eng roots
    rel = needle
    for prefix in (
        "evo-core-eng/",
        "evo-ui-eng/",
        "evo-device-audio/",
    ):
        if rel.startswith(prefix):
            rel = rel[len(prefix) :]
    base = Path(needle).name
    look_for_file = "/" in needle or base.endswith(
        (".rs", ".tsx", ".ts", ".sh", ".toml", ".py", ".md")
    )
    if look_for_file:
        for root in roots:
            files = tracked_files(root)
            if files is not None:
                if tracked_path_exists(rel, base.split("::")[0], files):
                    return True
                continue
            if (root / rel).exists():
                return True
            if not base:
                continue
            file_base = base.split("::")[0]
            r = subprocess.run(
                [
                    "find",
                    str(root),
                    "-name",
                    file_base,
                    "-not",
                    "-path",
                    "*/target/*",
                    "-not",
                    "-path",
                    "*/node_modules/*",
                    "-print",
                    "-quit",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            if r.stdout.strip():
                return True
    # Type::field — search the type name alone (no recursion)
    if "::" in needle:
        head = needle.split("::", 1)[0]
        if head and head != needle and rg_content(head, roots):
            return True
    return False


def main() -> int:
    m = mode()
    internal = internal_root()
    adr_dir = internal / "adr"
    if not adr_dir.is_dir():
        if m == "fail":
            print(
                f"check-identifier-freshness: FAIL: journal adr/ not "
                f"found at {adr_dir} (set EVO_INTERNAL_ROOT). In fail "
                f"mode the check does not pass unread.",
                file=sys.stderr,
            )
            return 1
        print(
            f"check-identifier-freshness: journal adr/ not found at "
            f"{adr_dir} (set EVO_INTERNAL_ROOT). Skipping.",
            file=sys.stderr,
        )
        return 0

    roots = eng_roots()
    if not roots:
        if m == "fail":
            print(
                "check-identifier-freshness: FAIL: no eng roots found "
                "(set EVO_ENG_ROOTS). In fail mode the check does not "
                "pass unread.",
                file=sys.stderr,
            )
            return 1
        print(
            "check-identifier-freshness: no eng roots found. Skipping.",
            file=sys.stderr,
        )
        return 0

    realised: list[Path] = []
    for path in sorted(adr_dir.glob("*.md")):
        if path.name == "README.md":
            continue
        text = path.read_text(encoding="utf-8", errors="replace")
        status = status_paragraph(text)
        if re.search(r"\bRealised\b", status, re.I):
            realised.append(path)

    print(
        f"check-identifier-freshness: mode={m} "
        f"realised_adrs={len(realised)} eng_roots={len(roots)}",
        file=sys.stderr,
    )

    failures: list[tuple[str, str]] = []
    checked = 0
    journal_documents = 0
    for path in realised:
        text = path.read_text(encoding="utf-8", errors="replace")
        status = status_paragraph(text)
        for tok in positively_claimed_ticks(status):
            if is_journal_document(tok, internal):
                journal_documents += 1
                continue
            checked += 1
            if not rg_exists(tok, roots):
                failures.append((path.name, tok))

    if journal_documents:
        print(
            f"check-identifier-freshness: {journal_documents} journal "
            f"document name(s) not looked for in the eng roots",
            file=sys.stderr,
        )

    if not failures:
        print(
            f"check-identifier-freshness: OK "
            f"({checked} Status identifiers resolved)",
            file=sys.stderr,
        )
        return 0

    print(
        f"check-identifier-freshness: {len(failures)} missing "
        f"Status identifier(s) (of {checked} checked):",
        file=sys.stderr,
    )
    for fname, tok in failures:
        print(f"  {fname}: `{tok}`", file=sys.stderr)

    if m == "fail":
        print(
            "check-identifier-freshness: FAIL "
            "(EVO_IDENTIFIER_FRESHNESS_MODE=fail)",
            file=sys.stderr,
        )
        return 1
    print(
        "check-identifier-freshness: WARN only "
        "(set EVO_IDENTIFIER_FRESHNESS_MODE=fail to refuse)",
        file=sys.stderr,
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
