#!/usr/bin/env python3
"""Set the metadata status of merged documents. Run by .github/workflows/docs-status.yml.

Rewrites the `status:` and `date:` lines of the metadata block (AGENTS.md:
"Documents and their metadata"). Rules:

* `Outdated` is a human judgement — never overwritten by CI.
* `date` becomes the day the status changed (UTC).
* Writing the status it already has is a no-op, so re-runs are safe.

    python3 scripts/docs_status.py --status approved --pr 22 --files-from /tmp/docs.txt
    python3 scripts/docs_status.py --status approved --files docs/design/06-roadmap.md --dry-run
"""

import argparse
import datetime
import re
import sys

TARGETS = ("approved", "await-reviewing")
RESERVED = ("drafting", "await-reviewing", "approved", "WIP", "Done", "Outdated")
HEAD_KEYS = ("type", "summary", "status", "date")


def parse(path):
    lines = open(path).read().split("\n")
    if len(lines) < 6 or lines[0].strip() != "---":
        return lines, None
    keys = [lines[i].split(":", 1)[0].strip() for i in range(1, 5)]
    if keys != list(HEAD_KEYS) or lines[5].strip() != "---":
        return lines, None
    return lines, {k: lines[i + 1].split(":", 1)[1].strip() for i, k in enumerate(HEAD_KEYS)}


def set_line(lines, key, value):
    index = HEAD_KEYS.index(key) + 1
    return f"{key}: {value}" if lines[index].startswith(f"{key}:") else None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--status", required=True, choices=TARGETS)
    ap.add_argument("--pr", default="")
    ap.add_argument("--files", nargs="*", default=[])
    ap.add_argument("--files-from", default="")
    ap.add_argument("--dry-run", action="store_true")
    ap.add_argument("--date", default=datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d"))
    a = ap.parse_args()

    files = list(a.files)
    if a.files_from:
        files += [f.strip() for f in open(a.files_from) if f.strip()]
    files = sorted(set(f for f in files if f.startswith("docs/") and f.endswith(".md")))
    if not files:
        print("no docs/ markdown files to update")
        return 0

    changed, skipped = 0, []
    for path in files:
        try:
            lines, meta = parse(path)
        except OSError as exc:
            print(f"skip {path}: {exc}")
            continue
        if meta is None:
            print(f"skip {path}: no metadata block (AGENTS.md requires the 6-line header)")
            continue
        current = meta["status"]
        if current == "Outdated":
            skipped.append(f"{path}: Outdated is a human call — CI leaves it")
            continue
        if current == a.status:
            skipped.append(f"{path}: already {a.status}")
            continue
        if set_line(lines, "status", a.status) is None:
            print(f"skip {path}: status line malformed")
            continue
        lines[HEAD_KEYS.index("status") + 1] = f"status: {a.status}"
        lines[HEAD_KEYS.index("date") + 1] = f"date: {a.date}"
        note = f" (PR #{a.pr})" if a.pr else ""
        print(f"{path}: {current} -> {a.status}{note}")
        if not a.dry_run:
            open(path, "w").write("\n".join(lines))
        changed += 1

    for s in skipped:
        print("keep", s)
    print(f"updated: {changed} | kept: {len(skipped)}")
    return 0 if changed or skipped else 1


if __name__ == "__main__":
    sys.exit(main())
