//! Rehearses zsm-core's destructive path - backup, cascade delete, index
//! cleanup, integrity verify, restore - on a throw-away SNAPSHOT COPY of a
//! ZCode data directory, the one `tools/audit/dryrun_snapshot.py make` creates.
//! It refuses to run on anything else: the directory has to carry the marker
//! that script writes into its copy and must not be the real data directory.
//! The read-only half of an audit is the `livecheck` example.
//!
//! usage: cargo run -p zsm-core --release --example dryrun -- <copy> <backup dir>

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;
use zsm_core::{backup, integrity, DeletePlan, Error, Paths, RunningPolicy, SessionSummary, Store};

/// Written into the copy by tools/audit/dryrun_snapshot.py. A real data
/// directory never has it.
const COPY_MARKER: &str = ".zsm-dryrun-copy";

struct Report {
    total: usize,
    failed: Vec<String>,
}

impl Report {
    fn check(&mut self, name: &str, ok: bool, detail: impl std::fmt::Display) {
        let detail = detail.to_string();
        self.total += 1;
        let tail = if ok || detail.is_empty() {
            String::new()
        } else {
            format!("   <- {detail}")
        };
        println!("  {} {name}{tail}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            self.failed.push(name.to_string());
        }
    }
}

fn is_same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn ro(path: &Path) -> Connection {
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .expect("open read-only")
}

fn tables(con: &Connection) -> Vec<String> {
    let mut stmt = con
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .expect("list tables");
    stmt.query_map([], |r| r.get::<_, String>(0))
        .expect("list tables")
        .flatten()
        .collect()
}

fn columns(con: &Connection, table: &str) -> Vec<String> {
    let mut stmt = con
        .prepare(&format!("PRAGMA table_info({table})"))
        .expect("table_info");
    stmt.query_map([], |r| r.get::<_, String>(1))
        .expect("table_info")
        .flatten()
        .collect()
}

fn table_counts(con: &Connection) -> BTreeMap<String, i64> {
    tables(con)
        .iter()
        .map(|t| {
            let quoted = t.replace('"', "\"\"");
            let c: i64 = con
                .query_row(&format!("SELECT COUNT(*) FROM \"{quoted}\""), [], |r| {
                    r.get(0)
                })
                .unwrap_or(-1);
            (t.clone(), c)
        })
        .collect()
}

fn schema(con: &Connection) -> Vec<(String, String, Option<String>)> {
    con.prepare("SELECT type, name, sql FROM sqlite_master ORDER BY type, name")
        .expect("sqlite_master")
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("sqlite_master")
        .flatten()
        .collect()
}

fn fk_bad(con: &Connection) -> usize {
    con.prepare("PRAGMA foreign_key_check")
        .expect("foreign_key_check")
        .query_map([], |_| Ok(()))
        .expect("foreign_key_check")
        .count()
}

fn rows_named(con: &Connection, table: &str, col: &str, ids: &[String]) -> i64 {
    if ids.is_empty() {
        return 0;
    }
    let sql = format!(
        "SELECT COUNT(*) FROM {table} WHERE {col} IN ({})",
        vec!["?"; ids.len()].join(",")
    );
    con.query_row(&sql, rusqlite::params_from_iter(ids.iter()), |r| r.get(0))
        .unwrap_or(-1)
}

/// columns through which a row belongs to a session or task
const LINK_COLS: &[&str] = &[
    "session_id",
    "parent_session_id",
    "child_session_id",
    "parent_id",
    "task_id",
    "root_id",
];

/// every table.column of this database that still names one of `ids`
fn residue(con: &Connection, ids: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for t in tables(con) {
        for c in columns(con, &t)
            .into_iter()
            .filter(|c| LINK_COLS.contains(&c.as_str()))
        {
            let n = rows_named(con, &t, &c, ids);
            if n > 0 {
                out.push(format!("{t}.{c}={n}"));
            }
        }
    }
    out
}

/// task-group sort hints keyed by the JSON pair [workspace, task_id]
fn node_order_rows(con: &Connection, ids: &[String]) -> i64 {
    if ids.is_empty() {
        return 0;
    }
    let q = vec!["?"; ids.len()].join(",");
    let sql = format!(
        "SELECT COUNT(*) FROM task_group_view_node_orders WHERE node_type = 'task' \
         AND (node_key IN ({q}) OR CASE WHEN json_valid(node_key) THEN json_extract(node_key, '$[1]') END IN ({q}))"
    );
    con.query_row(
        &sql,
        rusqlite::params_from_iter(ids.iter().chain(ids.iter())),
        |r| r.get(0),
    )
    .unwrap_or(-1)
}

struct Dbs {
    content: Connection,
    index: Connection,
}

fn open(paths: &Paths) -> Dbs {
    Dbs {
        content: ro(&paths.db_path),
        index: ro(&paths.tasks_db),
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// sessions, tasks, foreign-key violations in (content, index)
fn state(paths: &Paths) -> (i64, i64, usize, usize) {
    let dbs = open(paths);
    let c = table_counts(&dbs.content);
    let i = table_counts(&dbs.index);
    (
        c.get("session").copied().unwrap_or(-1),
        i.get("tasks").copied().unwrap_or(-1),
        fk_bad(&dbs.content),
        fk_bad(&dbs.index),
    )
}

fn brief(res: &zsm_core::DeleteResult) -> String {
    let names = |list: &[zsm_core::store::RowCount]| -> Vec<String> {
        list.iter()
            .filter(|c| c.rows > 0)
            .map(|c| format!("{}={}", c.table, c.rows))
            .collect()
    };
    format!(
        "content [{}] index [{}] warnings {:?} integrity passed={} restored={}",
        names(&res.deleted).join(", "),
        names(&res.index).join(", "),
        res.warnings,
        res.integrity.passed,
        res.integrity.restored
    )
}

/// what must hold after any successful deletion of exactly `ids`
fn after_delete(rep: &mut Report, paths: &Paths, ids: &[String], tag: &str) {
    let dbs = open(paths);
    let res_c = residue(&dbs.content, ids);
    let res_i = residue(&dbs.index, ids);
    let nodes = node_order_rows(&dbs.index, ids);
    let (fk_c, fk_i) = (fk_bad(&dbs.content), fk_bad(&dbs.index));
    rep.check(
        &format!("{tag}: no content row still names a deleted session"),
        res_c.is_empty(),
        res_c.join(", "),
    );
    rep.check(
        &format!("{tag}: no index row still names a deleted session/task"),
        res_i.is_empty(),
        res_i.join(", "),
    );
    rep.check(
        &format!("{tag}: no sort hint still names a deleted task"),
        nodes == 0,
        nodes,
    );
    rep.check(
        &format!("{tag}: content db passes foreign_key_check"),
        fk_c == 0,
        fk_c,
    );
    rep.check(
        &format!("{tag}: index db passes foreign_key_check"),
        fk_i == 0,
        fk_i,
    );
    let a = integrity::check_db(&paths.db_path);
    let b = integrity::check_db(&paths.tasks_db);
    rep.check(
        &format!("{tag}: content db passes integrity_check"),
        a.is_ok(),
        format!("{} {}", a.state, a.detail),
    );
    rep.check(
        &format!("{tag}: index db passes integrity_check"),
        b.is_ok(),
        format!("{} {}", b.state, b.detail),
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = PathBuf::from(
        args.get(1)
            .expect("usage: dryrun <zcode dir copy> <backup dir>"),
    );
    let backups = PathBuf::from(
        args.get(2)
            .expect("usage: dryrun <zcode dir copy> <backup dir>"),
    );

    // ---- guards: this deletes, so it must never point at the real directory
    let real = Paths::default_zcode_dir().expect("home directory");
    assert!(
        dir.join(COPY_MARKER).is_file(),
        "refusing to run: {} is not a snapshot copy (no {COPY_MARKER}); make one with tools/audit/dryrun_snapshot.py",
        dir.display()
    );
    assert!(
        !is_same_dir(&dir, &real),
        "refusing to run: that is the real data directory"
    );
    if let (Ok(b), Ok(r)) = (backups.canonicalize(), real.canonicalize()) {
        assert!(
            !b.starts_with(&r),
            "refusing to run: the backup dir is inside the real data directory"
        );
    }
    let dir = dir.canonicalize().expect("copy directory exists");

    let paths = Paths::from_zcode_dir(&dir);
    let mut store = Store::new(paths.clone());
    store.backups_dir = Some(backups.to_string_lossy().to_string());
    let mut rep = Report {
        total: 0,
        failed: Vec::new(),
    };
    println!("dry run on: {}", dir.display());
    println!("backups to:  {}", backups.display());

    // ---- the copy really carries the schema under audit
    let compat = zsm_core::compat::check(&paths);
    rep.check(
        "copy: compat check ok",
        compat.ok,
        format!("{:?}", compat.problems),
    );
    let schema_before = {
        let dbs = open(&paths);
        let delete_triggers: Vec<String> = schema(&dbs.content)
            .into_iter()
            .chain(schema(&dbs.index))
            .filter(|(_, _, sql)| {
                sql.as_deref().is_some_and(|s| {
                    let lower = s.to_lowercase();
                    ["before delete", "after delete", "instead of delete"]
                        .iter()
                        .any(|k| lower.contains(k))
                })
            })
            .map(|(_, n, _)| n)
            .collect();
        println!("  (triggers that fire on DELETE: {delete_triggers:?})");
        (schema(&dbs.content), schema(&dbs.index))
    };
    let st0 = state(&paths);
    println!(
        "  starting point: sessions={} tasks={} fk_violations=({},{})",
        st0.0, st0.1, st0.2, st0.3
    );

    let (sessions, skipped) = store.list_sessions_with_skipped().expect("list");
    rep.check(
        "list: no skipped rows",
        skipped.is_empty(),
        format!("{skipped:?}"),
    );
    let by_id: HashMap<&str, &SessionSummary> =
        sessions.iter().map(|s| (s.id.as_str(), s)).collect();
    let roots: Vec<&SessionSummary> = sessions
        .iter()
        .filter(|s| !s.ghost && s.parent_id.is_none())
        .collect();
    let ghosts: Vec<String> = sessions
        .iter()
        .filter(|s| s.ghost)
        .map(|s| s.id.clone())
        .collect();
    let mut plans: Vec<DeletePlan> = roots
        .iter()
        .map(|r| {
            store
                .plan_delete(std::slice::from_ref(&r.id))
                .expect("plan")
        })
        .collect();
    // a fixed order, so ties (two trees of the same size) do not make the
    // choice depend on a hash map's iteration order
    plans.sort_by(|a, b| a.roots.cmp(&b.roots));
    println!("  {} ghosts, {} roots", ghosts.len(), roots.len());

    // ============ A. ghost cleanup (all index-only rows in one run) ============
    println!(
        "\nA. delete the {} index-only rows (ghost cleanup)",
        ghosts.len()
    );
    zsm_core::set_zcode_running_override(Some(false)); // "ZCode closed"
    let tasks_before = table_counts(&open(&paths).index)
        .get("tasks")
        .copied()
        .unwrap_or(0);
    let t = Instant::now();
    let res = store.execute_delete(&ghosts).expect("ghost delete");
    println!("  {} ms  {}", t.elapsed().as_millis(), brief(&res));
    let got: i64 = res
        .index
        .iter()
        .filter(|c| c.table == "tasks")
        .map(|c| c.rows)
        .sum();
    rep.check("A: result reports the deleted task rows", got > 0, got);
    let st = state(&paths);
    rep.check(
        "A: tasks count dropped by exactly the reported number",
        st.1 == tasks_before - got,
        format!("{tasks_before} -> {}, reported {got}", st.1),
    );
    rep.check(
        "A: content db untouched by a ghost cleanup",
        st.0 == st0.0 && st.2 == st0.2,
        format!("{st0:?} -> {st:?}"),
    );
    after_delete(&mut rep, &paths, &ghosts, "A");

    // ============ B. limited mode ("ZCode running") ============
    println!("\nB. limited mode while ZCode is assumed to be running (threshold 60 min)");
    zsm_core::set_zcode_running_override(Some(true));
    let now = now_ms();
    let idle = |id: &str| now - by_id.get(id).map(|s| s.freshness_ms).unwrap_or(now) >= 60 * 60_000;
    let largest = plans
        .iter()
        .max_by_key(|p| p.all_ids.len())
        .expect("a root")
        .clone();
    // an archived-or-deleted root whose whole tree has been idle for over an hour
    let eligible = plans
        .iter()
        .filter(|p| p.roots[0] != largest.roots[0])
        .filter(|p| {
            let r = by_id[p.roots[0].as_str()];
            (r.archived || r.deleted) && p.all_ids.iter().all(|id| idle(id))
        })
        .max_by_key(|p| p.all_ids.len())
        .cloned();
    // the most recently touched root that is neither archived nor deleted
    let recent = roots
        .iter()
        .filter(|r| !r.archived && !r.deleted)
        .max_by_key(|r| r.freshness_ms);

    // B1 - refused: active, recent, unarchived
    if let Some(r) = recent {
        let before = state(&paths);
        let n_backups = std::fs::read_dir(&backups).map(|d| d.count()).unwrap_or(0);
        let out = store.execute_delete_with_policy(
            std::slice::from_ref(&r.id),
            RunningPolicy::Limited { idle_minutes: 60 },
        );
        match out {
            Err(Error::Limited { violations }) => {
                let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
                for (_, k) in &violations {
                    *kinds.entry(k).or_default() += 1;
                }
                rep.check(
                    "B1: an active, unarchived, recent root is refused",
                    !violations.is_empty(),
                    format!("{kinds:?}"),
                );
            }
            Err(e) => rep.check(
                "B1: an active, unarchived, recent root is refused",
                false,
                format!("other error: {e}"),
            ),
            Ok(_) => rep.check(
                "B1: an active, unarchived, recent root is refused",
                false,
                "deleted!",
            ),
        }
        let after = state(&paths);
        let n_backups2 = std::fs::read_dir(&backups).map(|d| d.count()).unwrap_or(0);
        rep.check(
            "B1: nothing was changed and no backup was taken",
            before == after && n_backups == n_backups2,
            format!("{before:?} -> {after:?}, backups {n_backups} -> {n_backups2}"),
        );
    }

    // B2 - allowed: archived (or deleted) and idle beyond the threshold
    match eligible {
        Some(p) => {
            let root = &p.roots[0];
            let meta = by_id[root.as_str()];
            println!(
                "  B2 candidate: tree of {} sessions, archived={} deleted={}",
                p.all_ids.len(),
                meta.archived,
                meta.deleted
            );
            let plan_counts: i64 = p.counts.iter().map(|c| c.rows).sum();
            let t = Instant::now();
            let out = store.execute_delete_with_policy(
                std::slice::from_ref(root),
                RunningPolicy::Limited { idle_minutes: 60 },
            );
            match out {
                Ok(res) => {
                    println!("  {} ms  {}", t.elapsed().as_millis(), brief(&res));
                    rep.check(
                        "B2: an archived, idle tree is deleted in limited mode",
                        res.integrity.passed && !res.integrity.restored,
                        "",
                    );
                    let got: i64 = res.deleted.iter().map(|c| c.rows).sum();
                    rep.check(
                        "B2: deleted exactly the planned rows",
                        got == plan_counts,
                        format!("planned {plan_counts}, deleted {got}"),
                    );
                    after_delete(&mut rep, &paths, &p.all_ids, "B2");
                }
                Err(e) => rep.check(
                    "B2: an archived, idle tree is deleted in limited mode",
                    false,
                    format!("{e:?}"),
                ),
            }
        }
        None => println!("  (no eligible archived+idle root besides the largest tree - skipped)"),
    }
    zsm_core::set_zcode_running_override(Some(false));

    // ============ C. one child session on its own ============
    println!("\nC. delete one child session of the largest tree on its own");
    {
        let parent = largest.roots[0].clone();
        let child = largest.all_ids[1..]
            .iter()
            .rev()
            .find(|id| sessions.iter().any(|s| &s.id == *id))
            .cloned();
        if let Some(child) = child {
            let subtree = store
                .plan_delete(std::slice::from_ref(&child))
                .expect("plan")
                .all_ids;
            let t = Instant::now();
            let res = store
                .execute_delete(std::slice::from_ref(&child))
                .expect("child delete");
            println!("  {} ms  {}", t.elapsed().as_millis(), brief(&res));
            rep.check(
                "C: the child's subtree is gone and the parent still exists",
                store.session_detail(&child).ok().flatten().is_none()
                    && store.session_detail(&parent).ok().flatten().is_some(),
                "",
            );
            after_delete(&mut rep, &paths, &subtree, "C");
        }
    }

    // ============ D. the largest tree, full mode ============
    println!(
        "\nD. delete the largest tree ({} sessions) with ZCode closed",
        largest.all_ids.len()
    );
    let pre_d_counts = {
        let dbs = open(&paths);
        (table_counts(&dbs.content), table_counts(&dbs.index))
    };
    let root = largest.roots[0].clone();
    let plan = store
        .plan_delete(std::slice::from_ref(&root))
        .expect("plan");
    let tasks_named = rows_named(&open(&paths).index, "tasks", "task_id", &plan.all_ids);
    let t = Instant::now();
    let res_d = store
        .execute_delete(std::slice::from_ref(&root))
        .expect("tree delete");
    println!("  {} ms  {}", t.elapsed().as_millis(), brief(&res_d));
    rep.check(
        "D: integrity passed, no rollback",
        res_d.integrity.passed && !res_d.integrity.restored,
        "",
    );
    rep.check(
        "D: no warnings",
        res_d.warnings.is_empty(),
        format!("{:?}", res_d.warnings),
    );
    // per table: rows gone == rows the plan announced
    let planned: BTreeMap<&str, i64> = plan
        .counts
        .iter()
        .map(|c| (c.table.as_str(), c.rows))
        .collect();
    let diffs: Vec<String> = res_d
        .deleted
        .iter()
        .filter(|c| planned.get(c.table.as_str()).copied() != Some(c.rows))
        .map(|c| {
            format!(
                "{}: planned {:?}, deleted {}",
                c.table,
                planned.get(c.table.as_str()),
                c.rows
            )
        })
        .collect();
    rep.check(
        "D: every table lost exactly the planned rows",
        diffs.is_empty(),
        diffs.join("; "),
    );
    let post_d_counts = {
        let dbs = open(&paths);
        (table_counts(&dbs.content), table_counts(&dbs.index))
    };
    let mismatches: Vec<String> = plan
        .counts
        .iter()
        .filter(|c| {
            let before = pre_d_counts.0.get(&c.table).copied().unwrap_or(0);
            let after = post_d_counts.0.get(&c.table).copied().unwrap_or(0);
            before - after != c.rows
        })
        .map(|c| c.table.clone())
        .collect();
    rep.check(
        "D: table totals moved by exactly the planned amounts",
        mismatches.is_empty(),
        mismatches.join(", "),
    );
    let tasks_deleted: i64 = res_d
        .index
        .iter()
        .filter(|c| c.table == "tasks")
        .map(|c| c.rows)
        .sum();
    rep.check(
        "D: the task rows of the tree are gone",
        tasks_deleted == tasks_named,
        format!("named {tasks_named}, deleted {tasks_deleted}"),
    );
    after_delete(&mut rep, &paths, &plan.all_ids, "D");
    let st = state(&paths);
    println!("  now: sessions={} tasks={}", st.0, st.1);
    let (left, _) = store.list_sessions_with_skipped().expect("list");
    let still: Vec<&String> = plan
        .all_ids
        .iter()
        .filter(|id| left.iter().any(|s| &s.id == *id))
        .collect();
    rep.check(
        "D: the list no longer shows any session of the tree",
        still.is_empty(),
        format!("{still:?}"),
    );

    // ============ E. restore from the backup taken before D ============
    println!("\nE. restore the copy from the backup taken before D");
    let manifest = backup::read_manifest(Path::new(&res_d.backup_dir)).expect("manifest.json");
    let records: Vec<backup::DiskRecord> = manifest
        .get("disk")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| {
                    Some(backup::DiskRecord {
                        source: v.get("source")?.as_str()?.to_string(),
                        backup_rel: v.get("backupRel")?.as_str()?.to_string(),
                        is_dir: v.get("isDir")?.as_bool()?,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let size: u64 = std::fs::read_dir(&res_d.backup_dir)
        .map(|d| {
            d.flatten()
                .map(|e| e.metadata().map(|m| m.len()).unwrap_or(0))
                .sum()
        })
        .unwrap_or(0);
    println!(
        "  backup dir holds {} MB, manifest lists {} disk records",
        size / 1_000_000,
        records.len()
    );
    let t = Instant::now();
    let log = backup::restore_from_backup(Path::new(&res_d.backup_dir), &paths, &records)
        .expect("restore");
    println!("  {} ms  {}", t.elapsed().as_millis(), log.join(" | "));
    let restored_counts = {
        let dbs = open(&paths);
        (table_counts(&dbs.content), table_counts(&dbs.index))
    };
    // the two databases are compared separately: both have a schema_migration
    let diff_of = |a: &BTreeMap<String, i64>, b: &BTreeMap<String, i64>| -> Vec<String> {
        a.iter()
            .filter(|(t, n)| b.get(*t).copied() != Some(**n))
            .map(|(t, n)| format!("{t}: was {n}, now {:?}", b.get(t)))
            .collect()
    };
    let diffs: Vec<String> = diff_of(&pre_d_counts.0, &restored_counts.0)
        .into_iter()
        .chain(diff_of(&pre_d_counts.1, &restored_counts.1))
        .collect();
    rep.check(
        "E: every table is back to its pre-delete row count",
        diffs.is_empty(),
        diffs.join("; "),
    );
    {
        let dbs = open(&paths);
        let a = integrity::check_db(&paths.db_path);
        let b = integrity::check_db(&paths.tasks_db);
        rep.check(
            "E: restored content db passes integrity_check",
            a.is_ok(),
            "",
        );
        rep.check("E: restored index db passes integrity_check", b.is_ok(), "");
        rep.check(
            "E: no foreign key violations after the restore",
            fk_bad(&dbs.content) == 0 && fk_bad(&dbs.index) == 0,
            "",
        );
        rep.check(
            "E: schema (tables, columns, triggers) is exactly what it was at the start",
            schema(&dbs.content) == schema_before.0 && schema(&dbs.index) == schema_before.1,
            "",
        );
    }
    let journal: String = ro(&paths.db_path)
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap_or_default();
    rep.check(
        "E: restored content db is back in WAL mode",
        journal.eq_ignore_ascii_case("wal"),
        &journal,
    );
    let (again, _) = store.list_sessions_with_skipped().expect("list");
    rep.check(
        "E: the restored tree is listed again",
        again.len() == left.len() + plan.all_ids.len(),
        format!("{} + {} -> {}", left.len(), plan.all_ids.len(), again.len()),
    );

    println!(
        "\nRESULT: {}/{} checks passed",
        rep.total - rep.failed.len(),
        rep.total
    );
    for f in &rep.failed {
        println!("  FAILED {f}");
    }
    std::process::exit(if rep.failed.is_empty() { 0 } else { 1 });
}
