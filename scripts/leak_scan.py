#!/usr/bin/env python3
"""Generic leak scan for a public repo.

Emails, IPs, UUIDs, home paths, phone numbers and token prefixes are plain regexes. The repo carries no list of
owner-specific terms: keep any private term file outside the repo and pass it with `--terms <path>` or
`LEAK_SCAN_TERMS=<path>`.

    python3 scripts/leak_scan.py                       prints `leak-scan: N hits`, exits 1 when N > 0
    python3 scripts/leak_scan.py --terms /path/terms   also checks one literal term per line from an outside file

Standard library only. Python 3.9 or newer.
"""
import argparse
import os
import re
import subprocess
import sys
from collections import namedtuple

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
Hit = namedtuple("Hit", "line kind")

GENERIC = {
    "email": re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+"),
    "ipv4": re.compile(r"(?<![\d.])(?:\d{1,3}\.){3}\d{1,3}(?![\d.])"),
    "uuid": re.compile(r"\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b"),
    # the two path patterns are built from halves so this file does not match itself
    "home path": re.compile("/Us" + "ers/|/ho" + "me/[a-z]|\\bC:\\\\Us" + "ers\\\\"),
    "tilde path": re.compile("(?<![\\w.])~" + "/"),
    "phone": re.compile(r"(?<![\w.-])(?:\+\d[\d\s().-]{8,}\d|\(?\d{2,4}\)?[\s.-]\d{3,5}[\s.-]\d{3,5})(?![\w.-])"),
    "slack token": re.compile(r"\bxox[abprs]-"),
    "api key": re.compile(r"\bsk-[A-Za-z0-9_-]{16,}|\bgh[pousr]_[A-Za-z0-9]{20,}|\bgithub_pat_|\bAKIA[0-9A-Z]{16}\b"),
    "private key": re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
}

_SKIP_DIRS = {".git", "__pycache__", ".pytest_cache"}


def _compile_terms(extra_terms):
    terms = [t for t in (extra_terms or []) if t]
    if not terms:
        return None
    return re.compile("|".join(re.escape(t) for t in terms), re.IGNORECASE)


def load_terms(terms_path, root=ROOT):
    """Load one literal term per line from a file outside `root`. Ignores blank lines and `#` comments."""
    real_root = os.path.realpath(root)
    real_terms = os.path.realpath(terms_path)
    try:
        inside = os.path.commonpath([real_root, real_terms]) == real_root
    except ValueError:
        inside = False
    if inside:
        raise ValueError("term file must stay outside the scanned repository")
    with open(real_terms, encoding="utf-8") as f:
        terms = []
        for raw in f:
            line = raw.strip()
            if not line or line.startswith("#"):
                continue
            terms.append(line)
    return terms


def scan_text(text, extra_terms=None):
    """Hits as (line, kind), sorted and unique. The matched text is never echoed."""
    custom_rx = _compile_terms(extra_terms)
    hits = set()
    for n, line in enumerate(text.split("\n"), 1):
        for kind, rx in GENERIC.items():
            if rx.search(line):
                hits.add(Hit(n, kind))
        if custom_rx is not None and custom_rx.search(line):
            hits.add(Hit(n, "custom term"))
    return sorted(hits)


def _in_git_repo(root):
    try:
        r = subprocess.run(["git", "-C", root, "rev-parse", "--show-toplevel"], capture_output=True, text=True)
    except FileNotFoundError:  # no git binary: walk the folder instead
        return False
    return r.returncode == 0 and os.path.realpath(r.stdout.strip()) == os.path.realpath(root)


def repo_files(root=ROOT):
    """Every file the repo holds. In a git clone: tracked plus untracked, minus ignored. Otherwise (a ZIP download,
    a copy): a walk of the folder that skips .git and caches."""
    if _in_git_repo(root):
        out = subprocess.run(["git", "-C", root, "ls-files", "--cached", "--others", "--exclude-standard", "-z"],
                             capture_output=True, check=True).stdout.decode("utf-8")
        return sorted(p for p in out.split("\0") if p and os.path.isfile(os.path.join(root, p)))
    found = []
    for base, dirs, files in os.walk(root):
        dirs[:] = [d for d in dirs if d not in _SKIP_DIRS]
        found += [os.path.relpath(os.path.join(base, f), root) for f in files if not f.endswith(".pyc")]
    return sorted(found)


def scan_repo(root=ROOT, terms_path=None):
    extra_terms = load_terms(terms_path, root=root) if terms_path else None
    problems = []
    for rel in repo_files(root):
        with open(os.path.join(root, rel), encoding="utf-8", errors="replace") as f:
            text = f.read()
        problems += [f"{rel}:{h.line} {h.kind}" for h in scan_text(text, extra_terms=extra_terms)]
    return problems


def main(argv=None):
    parser = argparse.ArgumentParser(description="Generic leak scan for a public repo.")
    parser.add_argument("--root", default=ROOT, help="Directory to scan (defaults to the repository root).")
    parser.add_argument(
        "--terms",
        default=None,
        help="Optional path to a plain-text term file outside the repo (or set LEAK_SCAN_TERMS).",
    )
    args = parser.parse_args(argv)
    terms_path = args.terms or os.environ.get("LEAK_SCAN_TERMS") or None
    try:
        problems = scan_repo(root=args.root, terms_path=terms_path)
    except (OSError, ValueError) as exc:
        print(f"leak-scan: error: {exc}", file=sys.stderr)
        return 2
    for p in problems:
        print(p)
    print(f"leak-scan: {len(problems)} hits")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
