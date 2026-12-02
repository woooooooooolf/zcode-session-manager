//! Session store: listing, detail view, cascade planning and deletion.

use crate::backup;
use crate::compat::{self, CHILD_TABLES};
use crate::disk;
use crate::error::{Error, Result};
use crate::integrity::{self, DbStatus};
use crate::paths::Paths;
use crate::util::{existing_tables, open_ro, open_rw, qm};
use rusqlite::{params_from_iter, Connection, TransactionBehavior};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// Message sources that are synthetic runtime input, not real conversation.
const SYNTHETIC_SOURCES: &[&str] = &[
    "todo_reminder",
    "compaction",
    "queued_input",
    "background_notification",
    "system",
    "tool_result_auto",
    "context_snapshot",
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub task_type: String,
    pub project: String,
    pub parent_id: Option<String>,
    pub created_ms: i64,
    pub updated_ms: i64,
    /// The newer of the content row's `time_updated` and the tasks-index
    /// `updated_at` (the index value alone for ghosts): the timestamp the
    /// limited-mode idle rule is judged on, so the UI can pre-judge rows
    /// exactly like `limited_violations` does.
    pub freshness_ms: i64,
    pub message_count: Option<i64>,
    pub child_count: i64,
    pub archived: bool,
    pub pinned: bool,
    /// Soft-deleted in the tasks index (`tasks.deleted`, ZCode 3.15+); the
    /// content row may still exist — ZCode hides these from its task list.
    pub deleted: bool,
    /// Present in the tasks index but with no content row left in db.sqlite.
    pub ghost: bool,
    pub disk_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Msg {
    pub id: String,
    pub role: Option<String>,
    pub visible: bool,
    pub source: String,
    pub parts: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDetail {
    pub id: String,
    pub title: String,
    pub directory: String,
    pub task_type: String,
    pub created_ms: i64,
    pub updated_ms: i64,
    pub messages: Vec<Msg>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowCount {
    pub table: String,
    pub rows: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdMeta {
    pub id: String,
    pub title: String,
    pub ghost: bool,
    pub archived: bool,
    pub deleted: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletePlan {
    pub roots: Vec<String>,
    pub all_ids: Vec<String>,
    pub metas: Vec<IdMeta>,
    pub counts: Vec<RowCount>,
    pub disk_bytes: u64,
    pub backups_dir: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskOutcome {
    pub files: u64,
    pub bytes: u64,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbCheck {
    pub db: String,
    pub status: DbStatus,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IntegrityOutcome {
    pub passed: bool,
    /// true when a failed check triggered an automatic restore from backup
    pub restored: bool,
    pub details: Vec<DbCheck>,
    pub restore_log: Vec<String>,
    pub restore_errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteResult {
    pub backup_dir: String,
    pub roots: Vec<String>,
    pub all_ids: Vec<String>,
    pub deleted: Vec<RowCount>,
    pub disk: DiskOutcome,
    pub index: Vec<RowCount>,
    pub warnings: Vec<String>,
    pub integrity: IntegrityOutcome,
}

pub struct Store {
    pub paths: Paths,
    /// User-configured backup directory (None = default `<zcode>/zsm-backups`).
    pub backups_dir: Option<String>,
}

/// Task ids that automations in the tasks index point at (only the enabled
/// ones where the layout knows `enabled`). No `automations` table simply means
/// there are none. Anything else that goes wrong is an error, so limited mode
/// refuses the deletion instead of letting a referenced session through - the
/// check used to swallow every failure, i.e. it failed open.
pub(crate) fn automation_refs(paths: &Paths) -> Result<HashSet<String>> {
    let mut refs = HashSet::new();
    if !paths.tasks_db.is_file() {
        return Ok(refs);
    }
    let con = open_ro(&paths.tasks_db)?;
    if !existing_tables(&con).contains("automations") {
        return Ok(refs);
    }
    let sql = if crate::util::columns(&con, "automations").contains("enabled") {
        "SELECT target_task_id FROM automations WHERE enabled = 1"
    } else {
        "SELECT target_task_id FROM automations"
    };
    let mut stmt = con.prepare(sql)?;
    let rows = stmt.query_map([], |r| r.get::<_, Option<String>>(0))?;
    for id in rows {
        if let Some(id) = id? {
            if !id.is_empty() {
                refs.insert(id);
            }
        }
    }
    Ok(refs)
}

/// One DELETE step of the content-db cascade, built in safe child-first
/// order. Shared by plan counting and actual deletion so the two can never
/// drift apart (the 3.16.2 `task_group_admissions` gap came from maintaining
/// parallel copies of this list in two places).
struct CascadeStep {
    table: String,
    where_sql: String,
    params: Vec<String>,
}

fn select_ids(con: &Connection, table: &str, col: &str, ids: &[String]) -> Result<Vec<String>> {
    let sql = format!("SELECT id FROM {table} WHERE {col} IN ({})", qm(ids.len()));
    Ok(con
        .prepare(&sql)?
        .query_map(params_from_iter(ids.iter()), |r| r.get::<_, String>(0))?
        .filter_map(|r| r.ok())
        .collect())
}

/// `session.time_deleted` (ZCode 0.16.9 / 3.16.2+, CLI-side soft delete) as a
/// 0/1 SQL expression; a literal 0 on layouts that predate the column.
/// `prefix` is the table alias a query refers to `session` by.
fn content_deleted_expr(con: &Connection, prefix: &str) -> String {
    if crate::util::columns(con, "session").contains("time_deleted") {
        format!("{prefix}time_deleted IS NOT NULL")
    } else {
        "0".to_string()
    }
}

fn run_step(table: &str, run_ids: &[String]) -> CascadeStep {
    CascadeStep {
        table: table.to_string(),
        where_sql: format!("run_id IN ({})", qm(run_ids.len())),
        params: run_ids.to_vec(),
    }
}

/// All content-db rows touched by deleting these session ids, children first.
/// Two generations of workflow journals coexist in the schema (legacy
/// `workflow_*` and the `dwf_*` journal — ZCode 3.16 still creates both):
/// runs hang off the parent session, their children off the run, and dwf
/// actors additionally carry their own nullable session_id.
fn cascade_steps(con: &Connection, ids: &[String]) -> Result<Vec<CascadeStep>> {
    let tables = existing_tables(con);
    let mut steps = Vec::new();

    for t in CHILD_TABLES {
        if tables.contains(*t) {
            steps.push(CascadeStep {
                table: t.to_string(),
                where_sql: format!("session_id IN ({})", qm(ids.len())),
                params: ids.to_vec(),
            });
        }
    }
    if tables.contains("session_task_link") {
        steps.push(CascadeStep {
            table: "session_task_link".into(),
            where_sql: format!(
                "parent_session_id IN ({0}) OR child_session_id IN ({0})",
                qm(ids.len())
            ),
            params: ids.iter().chain(ids.iter()).cloned().collect(),
        });
    }
    if tables.contains("workflow_run") {
        let run_ids = select_ids(con, "workflow_run", "parent_session_id", ids)?;
        if !run_ids.is_empty() && tables.contains("workflow_event") {
            steps.push(run_step("workflow_event", &run_ids));
        }
        if tables.contains("workflow_activity") {
            // An activity belongs to a run, but may also name the child
            // session a step spawned (the legacy journal; dwf_actor below has
            // the same shape). The union keeps a child that is deleted on its
            // own from leaving its activity rows behind.
            let by_child = crate::util::columns(con, "workflow_activity").contains("child_session_id");
            let step = match (run_ids.is_empty(), by_child) {
                (false, false) => Some(run_step("workflow_activity", &run_ids)),
                (true, false) => None,
                (true, true) => Some(CascadeStep {
                    table: "workflow_activity".into(),
                    where_sql: format!("child_session_id IN ({})", qm(ids.len())),
                    params: ids.to_vec(),
                }),
                (false, true) => Some(CascadeStep {
                    table: "workflow_activity".into(),
                    where_sql: format!(
                        "run_id IN ({0}) OR child_session_id IN ({1})",
                        qm(run_ids.len()),
                        qm(ids.len())
                    ),
                    params: run_ids.iter().chain(ids.iter()).cloned().collect(),
                }),
            };
            steps.extend(step);
        }
        if !run_ids.is_empty() {
            steps.push(CascadeStep {
                table: "workflow_run".into(),
                where_sql: format!("id IN ({})", qm(run_ids.len())),
                params: run_ids,
            });
        }
    }
    if tables.contains("dwf_run") {
        let dwf_ids = select_ids(con, "dwf_run", "parent_session_id", ids)?;
        if tables.contains("dwf_actor") {
            // actors belong to a run but may also name their own session; the
            // union keeps counting and deletion covering exactly the same rows
            let (where_sql, params) = if dwf_ids.is_empty() {
                (format!("session_id IN ({})", qm(ids.len())), ids.to_vec())
            } else {
                (
                    format!(
                        "run_id IN ({0}) OR session_id IN ({1})",
                        qm(dwf_ids.len()),
                        qm(ids.len())
                    ),
                    dwf_ids.iter().chain(ids.iter()).cloned().collect(),
                )
            };
            steps.push(CascadeStep {
                table: "dwf_actor".into(),
                where_sql,
                params,
            });
        }
        if !dwf_ids.is_empty() {
            for t in ["dwf_node", "dwf_event"] {
                if tables.contains(t) {
                    steps.push(run_step(t, &dwf_ids));
                }
            }
            steps.push(CascadeStep {
                table: "dwf_run".into(),
                where_sql: format!("id IN ({})", qm(dwf_ids.len())),
                params: dwf_ids,
            });
        }
    }
    steps.push(CascadeStep {
        table: "session".into(),
        where_sql: format!("id IN ({})", qm(ids.len())),
        params: ids.to_vec(),
    });
    Ok(steps)
}

/// How to behave when ZCode is running.
#[derive(Debug, Clone, Copy)]
pub enum RunningPolicy {
    /// Never delete while ZCode is running.
    Refuse,
    /// Limited mode: only sessions that are idle longer than `idle_minutes`
    /// and not referenced by enabled automations; root sessions must also be
    /// archived. Enforced per-plan before anything is touched.
    Limited { idle_minutes: i64 },
}

impl Store {
    pub fn new(paths: Paths) -> Self {
        Self {
            paths,
            backups_dir: None,
        }
    }

    // ---------------- listing ----------------

    /// Epoch-ms column reader that tolerates REAL-typed timestamps — SQLite is
    /// dynamically typed and third-party data may store ms as float.
    fn col_ms(r: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<i64> {
        match r.get::<_, Option<i64>>(idx) {
            Ok(v) => Ok(v.unwrap_or(0)),
            Err(_) => r
                .get::<_, Option<f64>>(idx)
                .map(|v| v.unwrap_or(0.0) as i64),
        }
    }

    pub fn list_sessions(&self) -> Result<Vec<SessionSummary>> {
        self.list_sessions_with_skipped().map(|(sessions, _)| sessions)
    }

    /// Like [`list_sessions`], but also returns human-readable descriptions of
    /// any `session` rows that failed to map (e.g. corrupt column types), so
    /// the UI can optionally surface them when the user turns the setting on.
    pub fn list_sessions_with_skipped(&self) -> Result<(Vec<SessionSummary>, Vec<String>)> {
        let con = open_ro(&self.paths.db_path)?;
        let content_deleted = content_deleted_expr(&con, "s.");
        let mut stmt = con.prepare(&format!(
            "SELECT s.id, s.title, s.task_type, s.directory, s.parent_id, \
                    s.time_created, s.time_updated, {content_deleted}, \
                    (SELECT COUNT(*) FROM message m WHERE m.session_id = s.id), \
                    (SELECT COUNT(*) FROM session c WHERE c.parent_id = s.id), \
                    s.rowid \
             FROM session s"
        ))?;
        let rows = stmt.query_map([], |r| {
            let rowid: i64 = r.get(10).unwrap_or(-1);
            let parse = || -> rusqlite::Result<SessionSummary> {
                let updated_ms = Self::col_ms(r, 6)?;
                Ok(SessionSummary {
                    id: r.get(0)?,
                    title: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    task_type: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    project: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    parent_id: r.get(4)?,
                    created_ms: Self::col_ms(r, 5)?,
                    updated_ms,
                    freshness_ms: updated_ms,
                    deleted: r.get::<_, i64>(7)? != 0,
                    message_count: r.get(8).ok(),
                    child_count: r.get::<_, Option<i64>>(9)?.unwrap_or(0),
                    archived: false,
                    pinned: false,
                    ghost: false,
                    disk_bytes: 0,
                })
            };
            Ok(parse().map_err(|e| {
                if rowid >= 0 {
                    format!("rowid {rowid}: {e}")
                } else {
                    e.to_string()
                }
            }))
        })?;
        let mut out: Vec<SessionSummary> = Vec::new();
        let mut skipped: Vec<String> = Vec::new();
        for r in rows {
            match r {
                Ok(Ok(s)) => out.push(s),
                Ok(Err(msg)) => {
                    eprintln!("[zsm] list row skipped: {msg}");
                    skipped.push(msg);
                }
                Err(e) => {
                    let msg = e.to_string();
                    eprintln!("[zsm] list row skipped: {msg}");
                    skipped.push(msg);
                }
            }
        }
        let flags = self.index_flags();
        if let Some(map) = &flags {
            for (id, (archived, pinned, deleted, idx_updated)) in map {
                if let Some(s) = out.iter_mut().find(|s| &s.id == id) {
                    s.archived = *archived;
                    s.pinned = *pinned;
                    s.deleted = s.deleted || *deleted;
                    s.freshness_ms = s.freshness_ms.max(*idx_updated);
                } else {
                    out.push(SessionSummary {
                        id: id.clone(),
                        title: String::new(), // filled below as ghost
                        task_type: String::new(),
                        project: String::new(),
                        parent_id: None,
                        created_ms: 0,
                        updated_ms: 0,
                        freshness_ms: *idx_updated,
                        message_count: None,
                        child_count: 0,
                        archived: *archived,
                        pinned: *pinned,
                        deleted: *deleted,
                        ghost: true,
                        disk_bytes: 0,
                    });
                }
            }
        }
        // A sub-agent session registered only in session_task_link is deleted
        // together with its link parent (see cascade_ids), so it belongs under
        // that parent in the list as well.
        let links = self.link_parents();
        for s in &mut out {
            if s.parent_id.is_none() {
                if let Some(parent) = links.get(&s.id) {
                    s.parent_id = Some(parent.clone());
                }
            }
        }
        for s in &mut out {
            if s.ghost {
                s.title = String::new(); // frontend renders the ghost label
            }
            s.disk_bytes = disk::usage(&self.paths.cli_dir, &s.id);
        }
        Ok((out, skipped))
    }

    /// child session id → parent session id from `session_task_link` (ZCode
    /// 3.16.3+). Empty when the table is absent or unreadable: this only
    /// shapes the tree in the list, the cascade does not depend on it.
    fn link_parents(&self) -> HashMap<String, String> {
        let mut map = HashMap::new();
        let Ok(con) = open_ro(&self.paths.db_path) else {
            return map;
        };
        if !existing_tables(&con).contains("session_task_link") {
            return map;
        }
        let Ok(mut stmt) = con
            .prepare("SELECT parent_session_id, child_session_id FROM session_task_link")
        else {
            return map;
        };
        let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, Option<String>>(1)?,
            ))
        }) else {
            return map;
        };
        for (parent, child) in rows.flatten() {
            if let (Some(parent), Some(child)) = (parent, child) {
                if !parent.is_empty() && !child.is_empty() && parent != child {
                    map.entry(child).or_insert(parent);
                }
            }
        }
        map
    }

    /// task_id → (archived, pinned, deleted, updated_at) from the tasks index;
    /// None when unavailable. Optional columns fall back so benign drift never
    /// disables the flags wholesale: `updated_at` (older ZCode), and the two
    /// soft-delete markers — `deleted` (desktop, 3.15+) and `cli_deleted`
    /// (CLI-side sync, 3.16.2+) — are OR-ed into one deleted flag.
    fn index_flags(&self) -> Option<HashMap<String, (bool, bool, bool, i64)>> {
        if !self.paths.tasks_db.is_file() {
            return None;
        }
        let con = open_ro(&self.paths.tasks_db).ok()?;
        if !crate::util::has_table(&con, "tasks") {
            return None;
        }
        let cols = crate::util::columns(&con, "tasks");
        let del = match (cols.contains("deleted"), cols.contains("cli_deleted")) {
            (true, true) => "(deleted OR cli_deleted)",
            (true, false) => "deleted",
            (false, true) => "cli_deleted",
            (false, false) => "0",
        };
        let upd = if cols.contains("updated_at") { "updated_at" } else { "0" };
        let sql = format!("SELECT task_id, archived, pinned, {del}, {upd} FROM tasks");
        let mut stmt = con.prepare(&sql).ok()?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0) != 0,
                    r.get::<_, Option<i64>>(2)?.unwrap_or(0) != 0,
                    r.get::<_, Option<i64>>(3)?.unwrap_or(0) != 0,
                    // col_ms: a REAL-typed updated_at must not cost the task
                    // all of its flags (archived would read as false)
                    Self::col_ms(r, 4)?,
                ))
            })
            .ok()?;
        Some(
            rows.filter_map(|r| r.ok().map(|(id, a, p, d, u)| (id, (a, p, d, u))))
                .collect(),
        )
    }

    pub fn session_detail(&self, id: &str) -> Result<Option<SessionDetail>> {
        let con = open_ro(&self.paths.db_path)?;
        let meta = con
            .query_row(
                "SELECT id, title, directory, task_type, time_created, time_updated \
                 FROM session WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        // col_ms, not Option<i64>: a REAL-typed timestamp must
                        // not fail the whole row and hide a session the list shows
                        Self::col_ms(r, 4)?,
                        Self::col_ms(r, 5)?,
                    ))
                },
            )
            .optional()?;
        let (id, title, directory, task_type, created_ms, updated_ms) = match meta {
            Some(m) => m,
            None => return Ok(None),
        };

        let mut msgs = con
            .prepare("SELECT id, data FROM message WHERE session_id = ?1 ORDER BY sequence")?;
        let msg_rows = msgs
            .query_map([id.as_str()], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .filter_map(|r| r.ok())
            .collect::<Vec<_>>();

        let mut parts_stmt = con
            .prepare("SELECT message_id, data FROM part WHERE session_id = ?1 ORDER BY sequence")?;
        let mut parts_by_msg: HashMap<String, Vec<serde_json::Value>> = HashMap::new();
        for p in parts_stmt
            .query_map([id.as_str()], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .filter_map(|r| r.ok())
        {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&p.1) {
                parts_by_msg.entry(p.0).or_default().push(v);
            }
        }

        let mut messages = Vec::new();
        for (mid, data) in msg_rows {
            let d: serde_json::Value =
                serde_json::from_str(&data).unwrap_or(serde_json::Value::Null);
            let role = d.get("role").and_then(|v| v.as_str()).map(|s| s.to_string());
            let sem = d
                .pointer("/semantics/origin")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let src = d.get("source").and_then(|v| v.as_str()).unwrap_or("");
            let visible = match role.as_deref() {
                Some("user") => {
                    sem == "real_user"
                        || (!SYNTHETIC_SOURCES.contains(&src) && sem != "agent_runtime")
                }
                _ => true,
            };
            messages.push(Msg {
                id: mid.clone(),
                role,
                visible,
                source: if src.is_empty() { sem.to_string() } else { src.to_string() },
                parts: parts_by_msg.remove(&mid).unwrap_or_default(),
            });
        }

        Ok(Some(SessionDetail {
            id,
            title,
            directory,
            task_type,
            created_ms,
            updated_ms,
            messages,
        }))
    }

    // ---------------- cascade & plan ----------------

    /// roots plus every descendant session. Children are discovered over
    /// `session.parent_id` and — ZCode 3.16.3+ — over the parent/child edges
    /// in `session_task_link`, where sub-agent runs register their spawned
    /// sessions; missing either source would strand those children as orphans.
    pub fn cascade_ids(&self, roots: &[String]) -> Result<Vec<String>> {
        let con = open_ro(&self.paths.db_path)?;
        let has_links = existing_tables(&con).contains("session_task_link");
        let mut all: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut frontier: Vec<String> = roots.to_vec();
        while !frontier.is_empty() {
            let batch: Vec<String> = frontier
                .iter()
                .filter(|i| !seen.contains(*i))
                .cloned()
                .collect();
            if batch.is_empty() {
                break;
            }
            for b in &batch {
                seen.insert(b.clone());
                all.push(b.clone());
            }
            let mut kids: Vec<String> = Vec::new();
            let sql = format!(
                "SELECT id FROM session WHERE parent_id IN ({})",
                qm(batch.len())
            );
            let mut stmt = con.prepare(&sql)?;
            kids.extend(
                stmt.query_map(params_from_iter(batch.iter()), |r| r.get::<_, String>(0))?
                    .filter_map(|r| r.ok()),
            );
            if has_links {
                let sql = format!(
                    "SELECT child_session_id FROM session_task_link WHERE parent_session_id IN ({})",
                    qm(batch.len())
                );
                let mut stmt = con.prepare(&sql)?;
                kids.extend(
                    stmt.query_map(params_from_iter(batch.iter()), |r| r.get::<_, String>(0))?
                        .filter_map(|r| r.ok()),
                );
            }
            kids.sort();
            kids.dedup();
            frontier = kids;
        }
        Ok(all)
    }

    pub fn plan_delete(&self, roots: &[String]) -> Result<DeletePlan> {
        let all_ids = self.cascade_ids(roots)?;
        let con = open_ro(&self.paths.db_path)?;
        let steps = cascade_steps(&con, &all_ids)?;

        let mut counts = Vec::new();
        for s in &steps {
            let sql = format!("SELECT COUNT(*) FROM {} WHERE {}", s.table, s.where_sql);
            let n = con.query_row(&sql, params_from_iter(s.params.iter()), |r| r.get(0))?;
            counts.push(RowCount { table: s.table.clone(), rows: n });
        }

        let mut metas = Vec::new();
        if !all_ids.is_empty() {
            // title plus the CLI-side soft-delete marker, so the plan shows
            // the same [D] the list does
            let sql = format!(
                "SELECT id, title, {} FROM session WHERE id IN ({})",
                content_deleted_expr(&con, ""),
                qm(all_ids.len())
            );
            let rows: HashMap<String, (String, bool)> = con
                .prepare(&sql)?
                .query_map(params_from_iter(all_ids.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, i64>(2)? != 0,
                    ))
                })?
                .filter_map(|r| r.ok())
                .map(|(id, title, cli_deleted)| (id, (title, cli_deleted)))
                .collect();
            let flags = self.index_flags().unwrap_or_default();
            for id in &all_ids {
                let (title, cli_deleted) = rows.get(id).cloned().unwrap_or_default();
                metas.push(IdMeta {
                    id: id.clone(),
                    title,
                    ghost: !rows.contains_key(id),
                    archived: flags.get(id).map(|f| f.0).unwrap_or(false),
                    deleted: flags.get(id).map(|f| f.2).unwrap_or(false) || cli_deleted,
                });
            }
        }

        let disk_bytes = all_ids.iter().map(|id| disk::usage(&self.paths.cli_dir, id)).sum();

        Ok(DeletePlan {
            roots: roots.to_vec(),
            all_ids,
            metas,
            counts,
            disk_bytes,
            backups_dir: backup::backups_base(&self.paths, self.backups_dir.as_deref())
                .to_string_lossy()
                .to_string(),
        })
    }

    // ---------------- deletion ----------------

    pub fn execute_delete(&self, roots: &[String]) -> Result<DeleteResult> {
        self.execute_delete_with_policy(roots, RunningPolicy::Refuse)
    }

    /// Deletes never overlap. A second run starting while the first is still
    /// copying a large database would interleave two backup / delete / verify
    /// sequences on the same files; a caller that guards against it (the UI's
    /// busy state) is convenient, this gate is what actually enforces it.
    pub fn execute_delete_with_policy(
        &self,
        roots: &[String],
        policy: RunningPolicy,
    ) -> Result<DeleteResult> {
        static DELETE_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one_at_a_time = DELETE_GATE.lock().unwrap_or_else(|e| e.into_inner());

        let report = compat::check(&self.paths);
        if !report.ok {
            return Err(Error::Compat {
                problems: report.problems,
            });
        }
        if !self.paths.db_path.is_file() {
            return Err(Error::DbNotFound(
                self.paths.db_path.to_string_lossy().to_string(),
            ));
        }

        let pre = self.integrity_snapshot();
        let bad: Vec<String> = pre
            .iter()
            .filter(|c| !c.status.is_ok())
            .map(|c| format!("{}: {}", c.db, c.status.detail))
            .collect();
        if !bad.is_empty() {
            return Err(Error::Corruption { details: bad });
        }

        let plan = self.plan_delete(roots)?;
        if plan.all_ids.is_empty() {
            return Err(Error::Other("no sessions matched the selection".into()));
        }

        self.check_running_policy(&plan, policy)?;

        // 1. backup (database snapshots + session files, timestamped dir)
        let backup_dir = backup::new_backup_dir(&self.paths, self.backups_dir.as_deref())?;
        backup::copy_database(&self.paths.db_path, &backup_dir)?;
        backup::copy_database(&self.paths.tasks_db, &backup_dir)?;
        let records =
            backup::copy_session_disk(&self.paths.cli_dir, &plan.all_ids, &backup_dir)?;
        backup::write_manifest(
            &backup_dir,
            &serde_json::json!({
                "createdAt": chrono::Local::now().to_rfc3339(),
                "roots": plan.roots,
                "allIds": plan.all_ids,
                "dbPath": self.paths.db_path,
                "tasksDb": self.paths.tasks_db,
                "cliDir": self.paths.cli_dir,
                "disk": records,
            }),
        )?;
        // The backup of a large database takes a while and ZCode may have
        // started or touched a session meanwhile: judge again right before
        // anything is removed. Nothing is deleted if this fails.
        self.check_running_policy(&plan, policy)?;

        // 2. content
        let deleted = self.delete_content(&plan.all_ids)?;

        // 3. disk
        let targets: Vec<PathBuf> = plan
            .all_ids
            .iter()
            .flat_map(|id| disk::targets(&self.paths.cli_dir, id))
            .collect();
        let (files, bytes, errors) = disk::remove(&targets);
        let disk_outcome = DiskOutcome { files, bytes, errors };

        // 4. index last. The content and the files are gone by now, so a
        //    failure here must not abort the run: what it leaves behind is
        //    only the "harmless orphans" (index ghosts, cleanable later), the
        //    result - with the backup location - still has to reach the user,
        //    and the integrity check below still applies.
        let (index, warnings) = match self.delete_index(&plan.all_ids) {
            Ok(done) => done,
            Err(e) => (
                Vec::new(),
                vec![format!(
                    "tasks-index cleanup failed ({e}); its rows for the deleted sessions remain as index ghosts"
                )],
            ),
        };

        // 5. integrity verify + auto-restore on failure
        let mut after = self.integrity_snapshot();
        let mut restored = false;
        let mut restore_log = Vec::new();
        let mut restore_errors = Vec::new();
        if after.iter().any(|c| !c.status.is_ok()) {
            match backup::restore_from_backup(&backup_dir, &self.paths, &records) {
                Ok(log) => {
                    restored = true;
                    restore_log = log;
                }
                Err(e) => restore_errors.push(e.to_string()),
            }
            after = self.integrity_snapshot();
            if restored && after.iter().any(|c| !c.status.is_ok()) {
                restore_errors.push("restore completed but integrity still failing".into());
            }
        }

        Ok(DeleteResult {
            backup_dir: backup_dir.to_string_lossy().to_string(),
            roots: plan.roots,
            all_ids: plan.all_ids,
            deleted,
            disk: disk_outcome,
            index,
            warnings,
            integrity: IntegrityOutcome {
                passed: after.iter().all(|c| c.status.is_ok()),
                restored,
                details: after,
                restore_log,
                restore_errors,
            },
        })
    }

    /// Eligibility when ZCode is running (limited mode):
    /// - every id in the plan must be idle longer than `idle_minutes`
    ///   (freshness = max(db session.time_updated, tasks-index updated_at))
    /// - every id must not be referenced by an enabled automation
    /// - root sessions must additionally be archived or already soft-deleted
    ///   (index `deleted` / `cli_deleted`, or the content row's `time_deleted`;
    ///   ZCode treats all of them as gone too). Cascade children are exempt
    ///   because ZCode does not propagate the archived flag to forks: requiring
    ///   it would make most archived trees with forks undeletable
    fn limited_violations(
        &self,
        all_ids: &[String],
        roots: &[String],
        idle_minutes: i64,
    ) -> Result<Vec<(String, &'static str)>> {
        let mut violations = Vec::new();

        // content side: time_updated plus the CLI-side soft-delete marker
        let mut content: HashMap<String, (i64, bool)> = HashMap::new();
        if !all_ids.is_empty() {
            let con = open_ro(&self.paths.db_path)?;
            let sql = format!(
                "SELECT id, time_updated, {} FROM session WHERE id IN ({})",
                content_deleted_expr(&con, ""),
                qm(all_ids.len())
            );
            let mut stmt = con.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(all_ids.iter()), |r| {
                // col_ms, not Option<i64>: a REAL-typed time_updated used to fail
                // this row, `flatten` dropped it, and the session then counted as
                // idle since epoch 0 - i.e. the idle check silently passed
                Ok((
                    r.get::<_, String>(0)?,
                    Self::col_ms(r, 1)?,
                    r.get::<_, i64>(2)? != 0,
                ))
            })?;
            for row in rows.flatten() {
                content.insert(row.0, (row.1, row.2));
            }
        }

        let idx = self.index_flags();

        let auto_refs = automation_refs(&self.paths)?;

        let cutoff = chrono::Utc::now().timestamp_millis() - idle_minutes.saturating_mul(60_000);
        let roots_set: HashSet<&String> = roots.iter().collect();
        for id in all_ids {
            let (sess_updated, cli_deleted) = content.get(id).copied().unwrap_or((0, false));
            let (archived, deleted, idx_updated) = idx
                .as_ref()
                .and_then(|m| m.get(id))
                .map(|(a, _p, d, u)| (*a, *d, *u))
                .unwrap_or((false, false, 0));
            // the newer of the two, as documented: the index time alone used
            // to be ignored whenever a content row existed
            let effective = sess_updated.max(idx_updated);
            if effective > cutoff {
                violations.push((id.clone(), "too_recent"));
                continue;
            }
            if auto_refs.contains(id) {
                violations.push((id.clone(), "automation_ref"));
                continue;
            }
            if roots_set.contains(id) && !archived && !deleted && !cli_deleted {
                violations.push((id.clone(), "not_archived"));
            }
        }
        Ok(violations)
    }

    /// The running-policy gate. Evaluated before the backup (fail fast) and
    /// again after it: the backup of a large database takes a while, and the
    /// decision has to match the state that is actually deleted.
    fn check_running_policy(&self, plan: &DeletePlan, policy: RunningPolicy) -> Result<()> {
        if !crate::zcode_running() {
            return Ok(());
        }
        match policy {
            RunningPolicy::Refuse => Err(Error::ZcodeRunning),
            RunningPolicy::Limited { idle_minutes } => {
                let violations = self.limited_violations(&plan.all_ids, &plan.roots, idle_minutes)?;
                if violations.is_empty() {
                    Ok(())
                } else {
                    Err(Error::Limited { violations })
                }
            }
        }
    }

    fn integrity_snapshot(&self) -> Vec<DbCheck> {
        let mut out = vec![DbCheck {
            db: "db.sqlite".into(),
            status: integrity::check_db(&self.paths.db_path),
        }];
        // A CLI-only data directory has no v2/tasks-index.sqlite; compat::check
        // already warns about it and backup/delete_index skip it cleanly.
        if self.paths.tasks_db.is_file() {
            out.push(DbCheck {
                db: "tasks-index.sqlite".into(),
                status: integrity::check_db(&self.paths.tasks_db),
            });
        }
        out
    }

    fn delete_content(&self, ids: &[String]) -> Result<Vec<RowCount>> {
        let mut con = open_rw(&self.paths.db_path)?;
        let tx = con.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // steps are (re)computed inside the transaction so deletion always
        // acts on the row set the plan describes
        let steps = cascade_steps(&tx, ids)?;
        let mut out = Vec::new();
        for s in &steps {
            let sql = format!("DELETE FROM {} WHERE {}", s.table, s.where_sql);
            let n = tx.execute(&sql, params_from_iter(s.params.iter()))?;
            out.push(RowCount { table: s.table.clone(), rows: n as i64 });
        }

        tx.commit()?;
        let _ = con.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        Ok(out)
    }

    fn delete_index(&self, ids: &[String]) -> Result<(Vec<RowCount>, Vec<String>)> {
        let mut warnings = Vec::new();
        if !self.paths.tasks_db.is_file() {
            warnings.push("tasks index missing — index cleanup skipped".into());
            return Ok((Vec::new(), warnings));
        }
        let mut con = open_rw(&self.paths.tasks_db)?;
        let tables = existing_tables(&con);
        let tx = con.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut out = Vec::new();

        // the same list the compatibility check validates, so the two cannot
        // drift apart (automations are only warned about, see below)
        for (t, col) in compat::INDEX_TABLES.iter().filter(|(t, _)| *t != "automations") {
            if tables.contains(*t) {
                let sql = format!("DELETE FROM {t} WHERE {col} IN ({})", qm(ids.len()));
                let n = tx.execute(&sql, params_from_iter(ids.iter()))?;
                out.push(RowCount {
                    table: t.to_string(),
                    rows: n as i64,
                });
            }
        }
        if tables.contains("task_group_view_node_orders") {
            // Sort hints of a task-group view. A task node is keyed by the
            // JSON pair [workspace, task_id] in the live index; demo data uses
            // the bare id - match either.
            let sql = format!(
                "DELETE FROM task_group_view_node_orders WHERE node_type = 'task' \
                 AND (node_key IN ({0}) OR CASE WHEN json_valid(node_key) THEN json_extract(node_key, '$[1]') END IN ({0}))",
                qm(ids.len())
            );
            let n = tx.execute(&sql, params_from_iter(ids.iter().chain(ids.iter())))?;
            out.push(RowCount {
                table: "task_group_view_node_orders".into(),
                rows: n as i64,
            });
        }
        if tables.contains("automations") {
            let sql = format!(
                "SELECT COUNT(*) FROM automations WHERE target_task_id IN ({})",
                qm(ids.len())
            );
            let n: i64 = tx.query_row(&sql, params_from_iter(ids.iter()), |r| r.get(0))?;
            if n > 0 {
                warnings.push(format!(
                    "{n} automation config(s) still reference the deleted sessions"
                ));
            }
        }
        if tables.contains("tasks") {
            let sql = format!("DELETE FROM tasks WHERE task_id IN ({})", qm(ids.len()));
            let n = tx.execute(&sql, params_from_iter(ids.iter()))?;
            out.push(RowCount {
                table: "tasks".into(),
                rows: n as i64,
            });
        }

        tx.commit()?;
        let _ = con.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        Ok((out, warnings))
    }
}

use rusqlite::OptionalExtension;
