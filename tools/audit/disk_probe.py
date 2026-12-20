"""Where session data lives on disk, for the compatibility audit.

Walks a ZCode data directory (links and junctions are not followed) and
aggregates every path that contains a session or task id by its location, so
a new per-session folder or file pattern shows up as a new line. What zsm
deletes is `disk::targets()`: cli/{agents,artifacts,exec,image-cache}/<id>,
cli/exec/bash-startup/<id> and cli/rollout/model-io-<id>.jsonl. Read-only.

Usage:
    python tools/audit/disk_probe.py [--zcode-dir DIR]

Also lists every database-like file under the directory, so a database that
a new ZCode version adds is not overlooked.
"""

import argparse
import collections
import os
import pathlib
import re
import sqlite3
import time

TOKEN = re.compile(r"(?:sess|session|task|msg|off_peak|automation|workflow)_[A-Za-z0-9][A-Za-z0-9_-]{7,}")
UUID = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")


def connect(path):
    con = sqlite3.connect(f"file:{path.as_posix()}?mode=ro", uri=True, timeout=10)
    con.execute("PRAGMA query_only = ON")
    return con


def location(path, token):
    """the directory chain up to the id, with the id (or the file name that
    embeds it) masked; deeper file names inside an id directory do not matter"""
    for match in re.finditer(re.escape(token), path):
        before = path[: match.start()]
        if before.endswith("/"):
            end = path.find("/", match.start())
            tail = "/*" if end != -1 else ""
            return "/".join(before.split("/")[-3:-1] + ["<id>"]) + tail
        head, _, file_name = path.rpartition("/")
        masked = re.sub(re.escape(token), "<id>", file_name)
        masked = UUID.sub("<uuid>", masked)
        masked = re.sub(r"\d{6,}", "<n>", masked)
        masked = re.sub(r"(call|upload)-[A-Za-z0-9]{6,}", r"\1-<x>", masked)
        return "/".join(head.split("/")[-3:]) + "/" + masked
    return "?"


def show(title, bucket):
    print(f"\n=== {title} ===")
    for place, (files, size, tokens) in sorted(bucket.items(), key=lambda item: -item[1][1]):
        print(f"   {size:>13,} B  files={files:<6} ids={len(tokens):<4} {place}")


def walk(root, known):
    """(paths with a known id, paths with an unknown id-like token, database
    files, size by top-level location, entries seen, unreadable)"""
    known_hits = collections.defaultdict(lambda: [0, 0, set()])
    unknown = collections.defaultdict(lambda: [0, 0, set()])
    databases = []
    by_top = collections.Counter()
    errors = entries = 0
    stack = [str(root)]
    while stack:
        try:
            folder = os.scandir(stack.pop())
        except OSError:
            errors += 1
            continue
        with folder as it:
            for entry in it:
                entries += 1
                try:
                    if entry.is_symlink() or getattr(entry, "is_junction", lambda: False)():
                        continue
                    if entry.is_dir():
                        stack.append(entry.path)
                        continue
                    size = entry.stat().st_size
                except OSError:
                    errors += 1
                    continue
                path = entry.path.replace("\\", "/")
                rel = path[len(str(root).replace("\\", "/").rstrip("/")) + 1:]
                parts = rel.split("/")
                by_top["/".join(parts[:2]) if len(parts) > 2 else parts[0]] += size
                name = entry.name.lower()
                if name.endswith((".sqlite", ".db", ".sqlite3")) or ".sqlite-" in name:
                    databases.append((rel, size))
                for token in set(TOKEN.findall(path)):
                    cell = (known_hits if token in known else unknown)[location(path, token)]
                    cell[0] += 1
                    cell[1] += size
                    if len(cell[2]) < 1000:
                        cell[2].add(token)
    return known_hits, unknown, databases, by_top, entries, errors


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--zcode-dir", type=pathlib.Path, default=pathlib.Path.home() / ".zcode")
    args = parser.parse_args()
    zcode = args.zcode_dir
    db = connect(zcode / "cli" / "db" / "db.sqlite")
    idx = connect(zcode / "v2" / "tasks-index.sqlite")
    known = {r[0] for r in db.execute("SELECT id FROM session")}
    known |= {r[0] for r in idx.execute("SELECT task_id FROM tasks")}
    db.close()
    idx.close()

    started = time.time()
    known_hits, unknown, databases, by_top, entries, errors = walk(zcode, known)
    print(f"walked {entries:,} entries in {time.time() - started:.1f}s, unreadable = {errors}")
    print("\n=== database-like files ===")
    for rel, size in sorted(databases):
        print(f"   {rel}  {size:,}")
    print("\n=== size by top-level location (largest 15) ===")
    for place, size in by_top.most_common(15):
        print(f"   {size:>14,}  {place}")
    show("paths containing a KNOWN session/task id (compare with disk::targets)", known_hits)
    show("paths containing an UNKNOWN id-like token (leftovers, or false positives)", unknown)

    print("\n=== names next to the session folders ===")
    for sub in ("exec", "rollout"):
        names = collections.Counter()
        for entry in os.scandir(zcode / "cli" / sub):
            # cli/rollout holds files: model-io-<id>.jsonl
            name = entry.name
            if sub == "rollout" and name.startswith("model-io-") and name.endswith(".jsonl"):
                name = name[len("model-io-"):-len(".jsonl")]
            if name in known:
                names["<session id>"] += 1
            elif TOKEN.search(name):
                names["<unknown id>"] += 1
            else:
                names[name + ("/" if entry.is_dir() else "")] += 1
        print(f"   cli/{sub}: {dict(names)}")


if __name__ == "__main__":
    main()
