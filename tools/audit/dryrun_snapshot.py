"""Snapshot copy of the live ZCode databases, for the deletion rehearsal.

`cargo run --example dryrun` exercises zsm's real backup, delete, verify and
restore code. It must never do that on the real directory, so this script
makes a throw-away copy first and the example refuses to run on anything
else. The copy is made with SQLite's online backup API from a read-only
source, so ZCode may stay running.

Usage:
    python tools/audit/dryrun_snapshot.py make [--work DIR] [--zcode-dir DIR]
    cargo run -p zsm-core --release --example dryrun -- "<DIR>\\data\\zcode" "<DIR>\\backups"
    python tools/audit/dryrun_snapshot.py drop [--work DIR]

The copy holds the user's real conversations (a few hundred MB, more with the
backups the rehearsal takes), so drop it as soon as the rehearsal has run.
`make` refuses to overwrite an existing copy; `check` prints what is there.
"""

import argparse
import os
import pathlib
import shutil
import sqlite3

FILES = [("cli/db/db.sqlite", "session"), ("v2/tasks-index.sqlite", "tasks")]
# the example looks for this file before it deletes anything
MARKER = ".zsm-dryrun-copy"


def count(path, table):
    con = sqlite3.connect(f"file:{path.as_posix()}?mode=ro", uri=True, timeout=10)
    try:
        return con.execute(f'SELECT COUNT(*) FROM "{table}"').fetchone()[0]
    finally:
        con.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("command", choices=["make", "check", "drop"])
    parser.add_argument("--work", type=pathlib.Path, default=pathlib.Path(os.environ["TEMP"]) / "zsm-dryrun")
    parser.add_argument("--zcode-dir", type=pathlib.Path, default=pathlib.Path.home() / ".zcode")
    args = parser.parse_args()
    source = args.zcode_dir.resolve()
    copy = args.work / "data" / "zcode"

    if args.command == "make":
        if args.work.exists():
            raise SystemExit(f"{args.work} already exists - drop it first")
        if copy.resolve() == source:
            raise SystemExit("the copy would be the real directory")
        for rel, _ in FILES:
            if not (source / rel).is_file():
                raise SystemExit(f"{source / rel} not found - is that a ZCode data directory?")
            (copy / rel).parent.mkdir(parents=True, exist_ok=True)
        for rel, _ in FILES:
            src = sqlite3.connect(f"file:{(source / rel).as_posix()}?mode=ro", uri=True, timeout=10)
            dst = sqlite3.connect(str(copy / rel))
            src.backup(dst)
            dst.close()
            src.close()
            print(f"  copied {rel}: {os.path.getsize(copy / rel):,} bytes")
        (copy / MARKER).write_text("throw-away snapshot copy for the zsm dry run\n", encoding="utf-8")

    total = sum(p.stat().st_size for p in args.work.rglob("*") if p.is_file()) if args.work.exists() else 0
    if args.command == "drop":
        if args.work.exists():
            if not (copy / MARKER).is_file():
                raise SystemExit(f"{args.work} holds no snapshot copy (no {MARKER}) - not removing it")
            shutil.rmtree(args.work)
            print(f"  removed {args.work} ({total / 1e6:.0f} MB)")
        else:
            print(f"  {args.work} does not exist")
        return

    for rel, table in FILES:
        live, snapshot = count(source / rel, table), count(copy / rel, table)
        note = "" if live == snapshot else "  (the live db moved on - something is writing to it)"
        print(f"  {table}: live={live} copy={snapshot}{note}")
    content_db = copy / FILES[0][0]
    con = sqlite3.connect(f"file:{content_db.as_posix()}?mode=ro", uri=True)
    triggers = con.execute("SELECT COUNT(*) FROM sqlite_master WHERE type='trigger'").fetchone()[0]
    con.close()
    print(f"  content db triggers: {triggers}; marker: {(copy / MARKER).is_file()}; {total / 1e6:.0f} MB in {args.work}")
    print(f'\nnext: cargo run -p zsm-core --release --example dryrun -- "{copy}" "{args.work / "backups"}"')


if __name__ == "__main__":
    main()
