"""Schema inventory of a ZCode data directory, for the compatibility audit.

Opens both databases read-only (ZCode may stay running) and prints what
decides whether zsm still understands them: tables with their columns and
foreign keys, triggers, the applied migrations, and the engine versions the
sessions were written with.

Usage:
    python tools/audit/schema_dump.py                        # full report
    python tools/audit/schema_dump.py --simple               # one line per table
    python tools/audit/schema_dump.py --zcode-dir DIR [...]  # not ~/.zcode

For an audit, save the simple listing before and after the ZCode update and
diff the two files: every difference is a table or column ZCode added,
removed or retyped. Then read the triggers in the full report - one that
fires on DELETE would act on zsm's own statements. Nothing is ever written.
"""

import argparse
import pathlib
import sqlite3

DBS = [("db", "cli/db/db.sqlite"), ("idx", "v2/tasks-index.sqlite")]


def connect(path):
    # query_only on top of mode=ro: even a mistyped statement cannot write
    con = sqlite3.connect(f"file:{path.as_posix()}?mode=ro", uri=True, timeout=10)
    con.execute("PRAGMA query_only = ON")
    return con


def table_names(con):
    return [
        row[0]
        for row in con.execute(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name"
        )
    ]


def simple(path):
    con = connect(path)
    lines = []
    for table in table_names(con):
        columns = " ".join(f"{r[1]}:{r[2]}" for r in con.execute(f'PRAGMA table_info("{table}")'))
        lines.append(f"{table} {columns}")
    con.close()
    return lines


def full(label, path):
    print(f"\n================ {label}: {path} ================")
    if not path.is_file():
        print("  MISSING")
        return
    con = connect(path)
    for pragma in ("schema_version", "page_size", "journal_mode"):
        print(f"  PRAGMA {pragma} = {con.execute(f'PRAGMA {pragma}').fetchone()[0]}")
    print("  --- migrations ---")
    for row in con.execute("SELECT * FROM schema_migration ORDER BY rowid"):
        print("   ", tuple(row))
    objects = list(con.execute("SELECT type, name, sql FROM sqlite_master ORDER BY type, name"))
    print(f"  --- {len(objects)} objects in sqlite_master ---")
    for kind, name, sql in objects:
        if kind == "trigger":
            print(f"\n  TRIGGER {name}")
            for line in (sql or "").splitlines():
                print(f"        {line.strip()}")
    for table in (name for kind, name, _ in objects if kind == "table"):
        count = con.execute(f'SELECT COUNT(*) FROM "{table}"').fetchone()[0]
        print(f"\n  TABLE {table}  rows={count:,}")
        for r in con.execute(f'PRAGMA table_info("{table}")'):
            default = "" if r[4] is None else f"  DEFAULT {r[4]}"
            flags = (" NOT NULL" if r[3] else "") + (" PK" if r[5] else "")
            print(f"      {r[1]}: {r[2]}{flags}{default}")
        # on_delete matters: CASCADE takes children along with a parent DELETE
        for fk in con.execute(f'PRAGMA foreign_key_list("{table}")'):
            print(f"      FK {fk[3]} -> {fk[2]}.{fk[4]} on_update={fk[5]} on_delete={fk[6]}")
        violated = con.execute(f'PRAGMA foreign_key_check("{table}")').fetchall()
        if violated:
            print(f"      !! {len(violated)} foreign key violations, first: {violated[0]}")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--zcode-dir", type=pathlib.Path, default=pathlib.Path.home() / ".zcode")
    parser.add_argument("--simple", action="store_true", help="one line per table, for diffing")
    args = parser.parse_args()
    if args.simple:
        for label, rel in DBS:
            path = args.zcode_dir / rel
            print(f"## {label}")
            print("\n".join(simple(path)) if path.is_file() else "(missing)")
        return
    for label, rel in DBS:
        for suffix in ("", "-wal", "-shm"):
            file = pathlib.Path(str(args.zcode_dir / rel) + suffix)
            if file.exists():
                print(f"  {label + suffix:<10} {file.stat().st_size:>14,} bytes")
    for label, rel in DBS:
        con = connect(args.zcode_dir / rel)
        full(label, args.zcode_dir / rel)
        if label == "db" and (args.zcode_dir / rel).is_file():
            print("\n=== session.version (the engine that wrote each session) ===")
            for row in con.execute(
                "SELECT version, COUNT(*), SUM(parent_id IS NOT NULL) FROM session GROUP BY 1 ORDER BY MIN(time_created)"
            ):
                print(f"    {row[0]:<10} sessions={row[1]:<5} with a parent={row[2]}")
        con.close()


if __name__ == "__main__":
    main()
