//! Compatibility check: does the ZCode database layout match what we know?
//! A failed check blocks all destructive operations.

use crate::paths::Paths;
use crate::util::{columns, existing_tables, open_ro};
use rusqlite::Connection;
use std::collections::HashSet;

/// db.sqlite tables deleted by session_id. Optional at runtime — missing tables
/// are skipped during deletion — but a *present* table must have `session_id`.
///
/// The order is the delete order and is child-first. The bundled SQLite is
/// built with SQLITE_DEFAULT_FOREIGN_KEYS=1, and the real schema hangs a part
/// on its message with `ON DELETE CASCADE`: with `message` first, that DELETE
/// took the parts along through the foreign key, the `part` step found nothing
/// left and reported 0 rows - the largest table was missing from the result
/// of every real deletion.
pub const CHILD_TABLES: &[&str] = &[
    "part",
    "message",
    "session_entry",
    "session_input",
    "session_target",
    "todo",
    "tool_usage",
    "turn_usage",
    "model_usage",
    "input_history",
    // ZCode 3.18.2 (engine 0.17.1, migration 0025_session_permanent_deletion):
    // the native permanent-deletion queue. Rows are per-session job records; we
    // delete them with the session instead of guessing the `state` machine — if
    // ZCode enqueued a purge and zsm removes the content first, the end state
    // is what the purge wanted anyway.
    "session_purge",
    // ZCode 3.18.2: live-session liveness registry (owner process). Stale
    // presence rows for a deleted session would make ZCode think a live
    // process still owns it.
    "session_runtime_presence",
];

/// Tables of the tasks index that zsm binds a session / task id to, with the
/// column it binds. Optional at runtime - a missing table is skipped - but a
/// *present* table must carry its column: the index cleanup would fail
/// halfway through, and limited mode would stop seeing the sessions that
/// enabled automations point at. One list for the compat check and the
/// delete, so the two cannot drift.
pub const INDEX_TABLES: &[(&str, &str)] = &[
    ("task_group_members", "task_id"),
    ("task_group_admissions", "task_id"),
    ("automation_runs", "session_id"),
    ("off_peak_tasks", "session_id"),
    // ZCode 3.17.2: per-session creation-command log in the index
    ("session_creation_commands", "session_id"),
    // ZCode 3.18.2: index-side permanent-deletion queue (companion of
    // db.sqlite's session_purge) - job rows go with the task row
    ("task_purge", "task_id"),
    // automations are warned about, never deleted; limited mode reads
    // target_task_id to protect the sessions they point at
    ("automations", "target_task_id"),
];

const SESSION_REQUIRED_COLS: &[&str] = &[
    "id",
    "parent_id",
    "directory",
    "title",
    "task_type",
    "time_created",
    "time_updated",
];

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatReport {
    pub db_present: bool,
    pub tasks_present: bool,
    /// true when `problems` is empty; destructive ops require this.
    pub ok: bool,
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn check(paths: &Paths) -> CompatReport {
    let mut problems = Vec::new();
    let mut warnings = Vec::new();

    // ---------- db.sqlite ----------
    let db_present = paths.db_path.is_file();
    if !db_present {
        problems.push("db.sqlite: cli/db/db.sqlite not found".into());
    } else {
        match open_ro(&paths.db_path) {
            Err(e) => problems.push(format!("db.sqlite: cannot open ({e})")),
            Ok(con) => check_content_db(&con, &mut problems),
        }
    }

    // ---------- tasks-index.sqlite ----------
    let tasks_present = paths.tasks_db.is_file();
    if !tasks_present {
        warnings
            .push("tasks-index: v2/tasks-index.sqlite not found — archive flags unavailable".into());
    } else {
        match open_ro(&paths.tasks_db) {
            Err(e) => problems.push(format!("tasks-index: cannot open ({e})")),
            Ok(con) => check_index_db(&con, &mut problems),
        }
    }

    CompatReport {
        db_present,
        tasks_present,
        ok: problems.is_empty(),
        problems,
        warnings,
    }
}

fn check_content_db(con: &Connection, problems: &mut Vec<String>) {
    let tables = existing_tables(con);
    for req in ["session", "message", "part"] {
        if !tables.contains(req) {
            problems.push(format!("db.sqlite: missing required table `{req}`"));
        }
    }
    if tables.contains("session") {
        let cols = columns(con, "session");
        for req in SESSION_REQUIRED_COLS {
            if !cols.contains(*req) {
                problems.push(format!("db.sqlite: `session` is missing column `{req}`"));
            }
        }
    }
    for t in ["message", "part"] {
        if tables.contains(t) && !columns(con, t).contains("session_id") {
            problems.push(format!("db.sqlite: `{t}` is missing column `session_id`"));
        }
    }
    for t in CHILD_TABLES {
        if tables.contains(*t) && !columns(con, t).contains("session_id") {
            problems.push(format!("db.sqlite: `{t}` is missing column `session_id`"));
        }
    }
    // dwf_* workflow journal (ZCode 0.16.5+): linked to sessions via
    // dwf_run.parent_session_id and dwf_actor.session_id, children via run_id.
    for (t, col) in [
        ("dwf_run", "parent_session_id"),
        ("dwf_actor", "session_id"),
        ("dwf_node", "run_id"),
        ("dwf_event", "run_id"),
    ] {
        if tables.contains(t) && !columns(con, t).contains(col) {
            problems.push(format!("db.sqlite: `{t}` is missing column `{col}`"));
        }
    }
    // session_task_link (ZCode 3.16.3+): sub-agent session edges; the cascade
    // deletes by both endpoint columns and follows them when expanding the
    // session tree, so a changed shape must stop operations, not orphan rows.
    if tables.contains("session_task_link") {
        let cols = columns(con, "session_task_link");
        for req in ["parent_session_id", "child_session_id"] {
            if !cols.contains(req) {
                problems.push(format!(
                    "db.sqlite: `session_task_link` is missing column `{req}`"
                ));
            }
        }
    }
}

fn check_index_db(con: &Connection, problems: &mut Vec<String>) {
    let tables = existing_tables(con);
    if !tables.contains("tasks") {
        problems.push("tasks-index: missing table `tasks`".into());
        return;
    }
    let cols = columns(con, "tasks");
    for req in ["task_id", "archived"] {
        if !cols.contains(req) {
            problems.push(format!("tasks-index: `tasks` is missing column `{req}`"));
        }
    }
    for (t, col) in INDEX_TABLES {
        if tables.contains(*t) && !columns(con, t).contains(*col) {
            problems.push(format!("tasks-index: `{t}` is missing column `{col}`"));
        }
    }
    // sort hints of the task-group view; task nodes are keyed inside node_key
    if tables.contains("task_group_view_node_orders") {
        for req in ["node_type", "node_key"] {
            if !columns(con, "task_group_view_node_orders").contains(req) {
                problems.push(format!(
                    "tasks-index: `task_group_view_node_orders` is missing column `{req}`"
                ));
            }
        }
    }
}

/// All tables we might touch that actually exist in the content db.
pub fn available_child_tables(con: &Connection) -> HashSet<String> {
    let tables = existing_tables(con);
    CHILD_TABLES
        .iter()
        .filter(|t| tables.contains(**t))
        .map(|t| t.to_string())
        .collect()
}
