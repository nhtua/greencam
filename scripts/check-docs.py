#!/usr/bin/env python3
"""Doc gate: metadata block, table shape, relative links, line citations.

Rules live in docs/README.md (AGENTS.md "Documents" points there). This script is the gate:
exit 0 = pass (warnings allowed), exit 1 = findings. No third-party imports.

    python3 scripts/check-docs.py            # every file under docs/
    python3 scripts/check-docs.py --strict   # warnings count as findings
"""

import datetime
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DOCS = "docs"
KEYS = ["type", "summary", "status", "date"]
TYPES = {"architecture", "spec", "plan", "ui-ux", "research", "process"}
# drafting (and any free value) is a pre-PR state; the rest are reserved by docs/README.md.
RESERVED = {"await-reviewing", "approved", "WIP", "Done", "Outdated"}
SLICE_RE = re.compile(r"\b(0[0-9]):(\d+)(?:-(\d+))?\b")
PATH_RE = re.compile(r"\b([\w./-]+\.md):(\d+)(?:-(\d+))?\b")


def doc_files():
    out = []
    for base, _, names in os.walk(os.path.join(ROOT, DOCS)):
        for n in names:
            if n.endswith(".md"):
                out.append(os.path.relpath(os.path.join(base, n), ROOT))
    return sorted(out)


def check_header(rel, lines, fails, warns):
    if len(lines) < 8:
        fails.append(f"{rel}:1: file is shorter than the 8 lines the metadata block needs")
        return
    want = ["---"] + [f"{k}:" for k in KEYS] + ["---"]
    for i, prefix in enumerate(want):
        got = lines[i].strip()
        if not got.startswith(prefix):
            fails.append(f"{rel}:{i+1}: metadata line {i+1} must start with '{prefix}', got '{got}'")
    if lines[6].strip():
        fails.append(f"{rel}:7: line 7 must be blank between the block and the title")
    if not lines[7].startswith("# "):
        fails.append(f"{rel}:8: line 8 must be the '# ' title, got '{lines[7][:40]}'")

    # A block with a key line that has no value separator cannot be read: report and stop,
    # so the gate prints file:line findings instead of a traceback.
    if any(":" not in lines[i] for i in range(1, 5)):
        return

    def value(key):
        return lines[KEYS.index(key) + 1].split(":", 1)[1].strip()

    t, summary, status, date = (value(k) for k in KEYS)
    if t not in TYPES:
        fails.append(f"{rel}:2: type '{t}' is not one of {sorted(TYPES)}")
    if not summary:
        fails.append(f"{rel}:3: summary is empty")
    if not status:
        fails.append(f"{rel}:4: status is empty")
    elif status not in RESERVED and status != "drafting":
        warns.append(f"{rel}:4: status '{status}' is pre-PR free text (reserved: {sorted(RESERVED)})")
    if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", date):
        fails.append(f"{rel}:5: date '{date}' is not yyyy-mm-dd")
    else:
        try:
            datetime.date.fromisoformat(date)
        except ValueError:
            fails.append(f"{rel}:5: date '{date}' is not a real date")


def cells(line):
    return len(re.findall(r"(?<!\\)\|", line.replace("\\|", "\x00"))) - 1


def check_tables(rel, lines, fails):
    i = 0
    while i < len(lines):
        head = lines[i].strip()
        sep = lines[i + 1].strip() if i + 1 < len(lines) else ""
        if head.startswith("|") and re.fullmatch(r"\|[\s:|-]+\|", sep):
            n = cells(head)
            j = i + 2
            while j < len(lines) and lines[j].strip().startswith("|"):
                if cells(lines[j]) != n:
                    fails.append(f"{rel}:{j+1}: row has {cells(lines[j])} cells, header has {n}")
                j += 1
            i = j
        else:
            i += 1


def check_links(rel, lines, fails):
    for n, line in enumerate(lines):
        for m in re.finditer(r"\]\(([^)#][^)]*)\)", line):
            target = m.group(1).strip()
            if target.startswith(("http://", "https://", "mailto:", "#")):
                continue
            path = os.path.normpath(os.path.join(ROOT, os.path.dirname(rel), target))
            if not os.path.exists(path):
                fails.append(f"{rel}:{n+1}: link '{target}' does not resolve")


def resolve_slice(number):
    for rel in doc_files():
        if os.path.basename(rel).startswith(number + "-"):
            return rel
    return None


def check_citations(rel, lines, fails):
    for n, line in enumerate(lines):
        for m in SLICE_RE.finditer(line):
            number, start, end = m.group(1), int(m.group(2)), m.group(3)
            target = resolve_slice(number)
            if target is None:
                fails.append(f"{rel}:{n+1}: citation '{m.group(0)}' names no slice doc")
                continue
            bound = len(open(os.path.join(ROOT, target)).read().split("\n"))
            last = int(end) if end else start
            if last > bound:
                fails.append(f"{rel}:{n+1}: citation '{m.group(0)}' — {target} has {bound} lines")
        for m in PATH_RE.finditer(line):
            target, start, end = m.group(1), int(m.group(2)), m.group(3)
            if target.startswith(("http://", "https://")):
                continue
            path = os.path.normpath(os.path.join(ROOT, os.path.dirname(rel), target))
            if not os.path.exists(path):
                continue  # link check already reports it
            bound = len(open(path).read().split("\n"))
            last = int(end) if end else start
            if last > bound:
                fails.append(f"{rel}:{n+1}: citation '{m.group(0)}' — {target} has {bound} lines")


def main():
    strict = "--strict" in sys.argv
    only = [a for a in sys.argv[1:] if not a.startswith("--")]
    files = only or doc_files()
    fails, warns = [], []
    for rel in files:
        lines = open(os.path.join(ROOT, rel)).read().split("\n")
        check_header(rel, lines, fails, warns)
        check_tables(rel, lines, fails)
        check_links(rel, lines, fails)
        check_citations(rel, lines, fails)
    for f in fails:
        print("FAIL", f)
    for w in warns:
        print("warn", w)
    print(f"docs checked: {len(files)} | fail: {len(fails)} | warn: {len(warns)}")
    return 1 if (fails or (strict and warns)) else 0


if __name__ == "__main__":
    sys.exit(main())
