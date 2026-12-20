"""Data shapes and values zsm depends on, read from a ZCode data directory.

Answers what a schema listing cannot: what the ids look like, how sessions
are linked and flagged, whether every message and part parses and in which
shapes, which index rows have no content and what kind they are, and whether
any row still names a session or task that does not exist. Read-only, ZCode
may stay running. Titles and message text are never printed - counts and
shapes only.

Usage:
    python tools/audit/data_probe.py [--section ids|content|index|all] [--zcode-dir DIR]

Expect on healthy data: plain ids, no dangling parent, nothing that fails to
parse, no orphan row. Rows of the tasks index without a content session are
normal (zsm lists them as ghosts); the breakdown shows what kind they are.
"""

import argparse
import collections
import json
import pathlib
import re
import sqlite3

LINK_COLUMNS = [
    ("message", "session_id"),
    ("part", "session_id"),
    ("session_entry", "session_id"),
    ("session_input", "session_id"),
    ("session_target", "session_id"),
    ("todo", "session_id"),
    ("tool_usage", "session_id"),
    ("turn_usage", "session_id"),
    ("model_usage", "session_id"),
    ("input_history", "session_id"),
    ("session_purge", "session_id"),
    ("session_runtime_presence", "session_id"),
    ("session", "parent_id"),
    ("session_task_link", "parent_session_id"),
    ("session_task_link", "child_session_id"),
    ("workflow_run", "parent_session_id"),
    ("workflow_activity", "child_session_id"),
    ("dwf_run", "parent_session_id"),
    ("dwf_actor", "session_id"),
]
INDEX_COLUMNS = [
    ("task_group_members", "task_id"),
    ("task_group_admissions", "task_id"),
    ("automation_runs", "session_id"),
    ("off_peak_tasks", "session_id"),
    ("session_creation_commands", "session_id"),
    ("task_purge", "task_id"),
]


def connect(path):
    con = sqlite3.connect(f"file:{path.as_posix()}?mode=ro", uri=True, timeout=10)
    con.execute("PRAGMA query_only = ON")
    return con


def one(con, sql):
    return con.execute(sql).fetchone()[0]


def rows(con, sql):
    return con.execute(sql).fetchall()


def table_set(con):
    return {r[0] for r in con.execute("SELECT name FROM sqlite_master WHERE type='table'")}


def dangling(con, pairs, parent, key):
    """rows whose `column` names a row that does not exist in `parent(key)`"""
    tables = table_set(con)
    found = []
    for table, column in pairs:
        if table not in tables:
            continue
        sql = (
            f"SELECT COUNT(*) FROM {table} t WHERE t.{column} IS NOT NULL AND t.{column} <> ''"
            f" AND NOT EXISTS (SELECT 1 FROM {parent} s WHERE s.{key} = t.{column})"
        )
        found.append(f"{table}.{column}: {one(con, sql)}")
    return "; ".join(found) or "none"


def shape(values):
    """length / prefix / charset classes of a list of ids"""
    classes = collections.Counter()
    for value in values:
        prefix = re.match(r"^[A-Za-z]+_", value or "")
        plain = bool(re.fullmatch(r"[A-Za-z0-9_-]+", value or ""))
        classes[f"len={len(value or '')} prefix={prefix.group(0) if prefix else '-'} plain={plain}"] += 1
    return dict(classes)


def ids(db, idx):
    session_ids = {r[0] for r in db.execute("SELECT id FROM session")}
    task_ids = {r[0] for r in idx.execute("SELECT task_id FROM tasks")}
    print("session ids:", len(session_ids), shape(session_ids))
    print("task ids:", len(task_ids), shape(task_ids))
    print(
        f"in both: {len(session_ids & task_ids)}   content only (not in the index): {len(session_ids - task_ids)}"
        f"   index only: {len(task_ids - session_ids)}"
    )


def content(db):
    print("sessions by task_type:", rows(db, "SELECT task_type, COUNT(*) FROM session GROUP BY 1 ORDER BY 2 DESC"))
    print("with a parent:", one(db, "SELECT COUNT(*) FROM session WHERE parent_id IS NOT NULL AND parent_id <> ''"))
    print("dangling parent (the parent row is missing):",
          one(db, "SELECT COUNT(*) FROM session s WHERE parent_id IS NOT NULL AND parent_id <> ''"
                  " AND NOT EXISTS (SELECT 1 FROM session p WHERE p.id = s.parent_id)"))
    for column in ("time_deleted", "time_archived"):
        print(f"{column} set:", one(db, f"SELECT COUNT(*) FROM session WHERE {column} IS NOT NULL"))
    print("timestamp storage classes:", rows(db, "SELECT DISTINCT typeof(time_created), typeof(time_updated) FROM session"))
    print("by engine version (sessions, with a parent):",
          rows(db, "SELECT version, COUNT(*), SUM(parent_id IS NOT NULL) FROM session GROUP BY 1 ORDER BY MIN(time_created)"))
    print("session_task_link by role:", rows(db, "SELECT role, COUNT(*) FROM session_task_link GROUP BY 1"),
          " link-only children (no parent_id):",
          one(db, "SELECT COUNT(*) FROM session_task_link l JOIN session c ON c.id = l.child_session_id"
                  " WHERE c.parent_id IS NULL OR c.parent_id = ''"))
    print("session_purge by state:", rows(db, "SELECT state, COUNT(*) FROM session_purge GROUP BY 1"),
          " presence rows:", one(db, "SELECT COUNT(*) FROM session_runtime_presence"),
          " workflow runs:", one(db, "SELECT COUNT(*) FROM workflow_run"),
          " dwf runs:", one(db, "SELECT COUNT(*) FROM dwf_run"))

    # ---- message / part JSON: does everything parse, and in which shapes ----
    census = collections.Counter()
    keysets = collections.Counter()
    bad = 0
    for version, data in db.execute("SELECT s.version, m.data FROM message m JOIN session s ON s.id = m.session_id"):
        try:
            message = json.loads(data)
        except ValueError:
            bad += 1
            continue
        semantics = message.get("semantics") if isinstance(message.get("semantics"), dict) else {}
        census[(message.get("role"), semantics.get("origin"), message.get("source"))] += 1
        keysets[(version, tuple(sorted(message)))] += 1
    print(f"\nmessages that do not parse: {bad}")
    print("message (role, semantics.origin, source):")
    for key, n in census.most_common(12):
        print("   ", key, n)
    print("message key sets by engine version (the newest engines come last):")
    for (version, keys), n in sorted(keysets.items())[-6:]:
        print("   ", version, n, keys)

    types = collections.Counter()
    by_version = collections.Counter()
    bad = 0
    for version, data in db.execute("SELECT s.version, p.data FROM part p JOIN session s ON s.id = p.session_id"):
        try:
            part = json.loads(data)
        except ValueError:
            bad += 1
            continue
        kind = part.get("type") if isinstance(part, dict) else f"<{type(part).__name__}>"
        types[kind] += 1
        by_version[(version, kind)] += 1
    print(f"\nparts that do not parse: {bad}")
    print("part types:", dict(types.most_common()))
    newest = sorted({v for v, _ in by_version})[-2:]
    print(f"part types written by the newest engines {newest}:",
          {kind: n for (v, kind), n in sorted(by_version.items()) if v in newest})
    print("(ui/app.js draws text, reasoning and tool; anything else falls back to a raw-JSON block)")

    print("\ncontent rows naming a session that has no session row:", dangling(db, LINK_COLUMNS, "session", "id"))


def index(idx, session_ids):
    print("tasks:", one(idx, "SELECT COUNT(*) FROM tasks"))
    print("archived / pinned / deleted / cli_deleted:", rows(
        idx, "SELECT archived, pinned, deleted, cli_deleted, COUNT(*) FROM tasks GROUP BY 1,2,3,4 ORDER BY 5 DESC"))
    print("task_status:", rows(idx, "SELECT task_status, COUNT(*) FROM tasks GROUP BY 1 ORDER BY 2 DESC"))
    print("timestamp storage classes:", rows(
        idx, "SELECT DISTINCT typeof(created_at), typeof(updated_at), typeof(cli_updated_at) FROM tasks"),
        " (13-digit values are epoch ms, 10-digit would be seconds)")
    print("tasks.forked_from_task_id set:", one(
        idx, "SELECT COUNT(*) FROM tasks WHERE forked_from_task_id IS NOT NULL AND forked_from_task_id <> ''"))

    kinds = collections.Counter()
    for task_id, no_title, no_status, cli_silent, no_time, archived, deleted in idx.execute(
        "SELECT task_id, COALESCE(title, '') = '', task_status IS NULL, cli_created_at IS NULL,"
        " COALESCE(created_at, 0) = 0, archived, deleted FROM tasks"
    ):
        if task_id not in session_ids:
            kinds[("no title" if no_title else "titled")
                  + (", no status" if no_status else "")
                  + (", CLI never wrote" if cli_silent else "")
                  + (", never timestamped" if no_time else "")
                  + (", archived" if archived else "")
                  + (", deleted" if deleted else "")] += 1
    print("index rows without a content session (zsm shows these as ghosts):", sum(kinds.values()), dict(kinds))

    print("task-group sort hints by node_type and key shape:", rows(
        idx, "SELECT node_type, CASE WHEN json_valid(node_key) THEN json_type(node_key) ELSE 'bare' END, COUNT(*)"
             " FROM task_group_view_node_orders GROUP BY 1, 2"))
    print("index rows naming a task that has no task row:", dangling(idx, INDEX_COLUMNS, "tasks", "task_id"))
    print("task_purge by state:", rows(idx, "SELECT state, COUNT(*) FROM task_purge GROUP BY 1"))
    print("automations (enabled, lifecycle, has a target task):", rows(
        idx, "SELECT enabled, lifecycle_status, target_task_id IS NOT NULL AND target_task_id <> '' FROM automations"))


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--section", choices=["ids", "content", "index", "all"], default="all")
    parser.add_argument("--zcode-dir", type=pathlib.Path, default=pathlib.Path.home() / ".zcode")
    args = parser.parse_args()
    db = connect(args.zcode_dir / "cli" / "db" / "db.sqlite")
    idx = connect(args.zcode_dir / "v2" / "tasks-index.sqlite")
    try:
        if args.section in ("ids", "all"):
            print("=== ids ===")
            ids(db, idx)
        if args.section in ("content", "all"):
            print("\n=== content ===")
            content(db)
        if args.section in ("index", "all"):
            print("\n=== index ===")
            index(idx, {r[0] for r in db.execute("SELECT id FROM session")})
    finally:
        db.close()
        idx.close()


if __name__ == "__main__":
    main()
