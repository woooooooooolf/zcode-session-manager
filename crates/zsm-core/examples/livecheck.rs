//! Read-only compatibility run of zsm-core against a ZCode data directory.
//!
//! Only functions that read are called - compat check, integrity check, list,
//! delete PLAN (counts only, touches nothing), session detail - so this is
//! safe while ZCode is running and never modifies the directory. It answers
//! "does the shipped logic still understand this data" after a ZCode update.
//! The destructive path is rehearsed by the `dryrun` example, on a snapshot
//! copy.
//!
//! usage: cargo run -p zsm-core --release --example livecheck -- <zcode dir>

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;
use zsm_core::{compat, disk, integrity, Paths, SessionSummary, Store};

fn ro(path: &Path) -> Connection {
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .expect("open read-only")
}

fn table_counts(con: &Connection) -> BTreeMap<String, i64> {
    let names: Vec<String> = {
        let mut stmt = con
            .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
            .expect("list tables");
        stmt.query_map([], |r| r.get::<_, String>(0))
            .expect("list tables")
            .flatten()
            .collect()
    };
    names
        .iter()
        .map(|n| {
            let quoted = n.replace('"', "\"\"");
            let c: i64 = con
                .query_row(&format!("SELECT COUNT(*) FROM \"{quoted}\""), [], |r| {
                    r.get(0)
                })
                .unwrap_or(-1);
            (n.clone(), c)
        })
        .collect()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn main() {
    let dir = PathBuf::from(
        std::env::args()
            .nth(1)
            .expect("usage: livecheck <zcode dir>"),
    );
    let paths = Paths::from_zcode_dir(&dir);
    println!("data dir: {}", dir.display());

    // ---------- 1. compat + integrity ----------
    let report = compat::check(&paths);
    println!("\n[compat] ok = {}", report.ok);
    for p in &report.problems {
        println!("   PROBLEM {p}");
    }
    for w in &report.warnings {
        println!("   warning {w}");
    }
    for (name, path) in [
        ("db.sqlite", &paths.db_path),
        ("tasks-index.sqlite", &paths.tasks_db),
    ] {
        let t = Instant::now();
        let s = integrity::check_db(path);
        println!(
            "[integrity] {name}: {} {:?} ({} ms)",
            s.state,
            s.detail.chars().take(160).collect::<String>(),
            t.elapsed().as_millis()
        );
    }
    println!("[probe] zcode_running = {}", zsm_core::zcode_running());

    // ---------- 2. list ----------
    let store = Store::new(paths.clone());
    let t = Instant::now();
    let (sessions, skipped) = store.list_sessions_with_skipped().expect("list_sessions");
    let list_ms = t.elapsed().as_millis();
    let n = |f: &dyn Fn(&SessionSummary) -> bool| sessions.iter().filter(|s| f(s)).count();
    println!(
        "\n[list] {} sessions in {list_ms} ms; skipped rows = {}; disk total = {:.1} MB",
        sessions.len(),
        skipped.len(),
        sessions.iter().map(|s| s.disk_bytes).sum::<u64>() as f64 / 1e6
    );
    for s in &skipped {
        println!("   skipped: {s}");
    }
    println!("   roots = {}", n(&|s| s.parent_id.is_none()));
    println!(
        "   children (parent_id) = {}",
        n(&|s| s.parent_id.is_some())
    );
    println!("   ghosts (index only) = {}", n(&|s| s.ghost));
    println!(
        "   archived = {}  pinned = {}  deleted = {}",
        n(&|s| s.archived),
        n(&|s| s.pinned),
        n(&|s| s.deleted)
    );
    let mut types: BTreeMap<String, usize> = BTreeMap::new();
    for s in &sessions {
        *types
            .entry(if s.ghost {
                "<ghost>".to_string()
            } else {
                s.task_type.clone()
            })
            .or_default() += 1;
    }
    println!("   task types = {types:?}");
    println!(
        "   message_count unknown = {}",
        n(&|s| s.message_count.is_none())
    );
    println!(
        "   freshness < updated (must be 0) = {}",
        n(&|s| s.freshness_ms < s.updated_ms)
    );
    println!(
        "   ghosts flagged archived/pinned/deleted = {}",
        n(&|s| s.ghost && (s.archived || s.pinned || s.deleted))
    );
    println!(
        "   ghosts with disk bytes = {}",
        n(&|s| s.ghost && s.disk_bytes > 0)
    );
    println!("   sessions with disk bytes = {}", n(&|s| s.disk_bytes > 0));
    let now = now_ms();
    println!("   updated in the future = {}", n(&|s| s.updated_ms > now));
    println!(
        "   updated before year 2000 = {}",
        n(&|s| s.updated_ms > 0 && s.updated_ms < 946_684_800_000)
    );

    // ---------- 3. delete plans (counts only) ----------
    let roots: Vec<String> = sessions
        .iter()
        .filter(|s| s.parent_id.is_none())
        .map(|s| s.id.clone())
        .collect();
    let t = Instant::now();
    let mut reached: HashSet<String> = HashSet::new();
    let mut twice = 0;
    let mut plan_errors = 0;
    let mut plan_counts: BTreeMap<String, i64> = BTreeMap::new();
    let mut plan_disk = 0u64;
    let mut biggest: Vec<(u64, String, usize)> = Vec::new();
    for id in &roots {
        match store.plan_delete(std::slice::from_ref(id)) {
            Ok(plan) => {
                if plan.roots.len() != 1 || plan.roots[0] != *id {
                    println!("   !! plan roots mismatch for {id}: {:?}", plan.roots);
                }
                for a in &plan.all_ids {
                    if !reached.insert(a.clone()) {
                        twice += 1;
                    }
                }
                for c in &plan.counts {
                    *plan_counts.entry(c.table.clone()).or_default() += c.rows;
                }
                plan_disk += plan.disk_bytes;
                biggest.push((plan.disk_bytes, id.clone(), plan.all_ids.len()));
            }
            Err(e) => {
                plan_errors += 1;
                println!("   !! plan error for {id}: {e}");
            }
        }
    }
    println!(
        "\n[plan] {} root plans in {} ms; errors = {plan_errors}; sessions reached = {} of {}; reached twice = {twice}; disk in plans = {:.1} MB",
        roots.len(),
        t.elapsed().as_millis(),
        reached.len(),
        sessions.len(),
        plan_disk as f64 / 1e6
    );
    let missing: Vec<&String> = sessions
        .iter()
        .filter(|s| !s.ghost && !reached.contains(&s.id))
        .map(|s| &s.id)
        .collect();
    println!("   content sessions no plan reaches = {}", missing.len());
    for m in missing.iter().take(5) {
        println!("      {m}");
    }
    biggest.sort_unstable_by_key(|b| std::cmp::Reverse(b.0));
    println!("   largest plans (bytes, id, sessions in tree):");
    for b in biggest.iter().take(3) {
        println!("      {:.1} MB  {}  tree={}", b.0 as f64 / 1e6, b.1, b.2);
    }

    let db = ro(&paths.db_path);
    let totals = table_counts(&db);
    println!("   content rows: plan sums vs table totals (uncovered = rows no plan would delete)");
    for (table, total) in &totals {
        let planned = plan_counts.get(table).copied().unwrap_or(0);
        if *total != 0 || planned != 0 {
            println!(
                "      {table:<28} total={total:>7}  planned={planned:>7}  uncovered={}",
                total - planned
            );
        }
    }
    // the same question asked the other way round, straight in SQL: rows that
    // name a session which does not exist. `local_setting.scope_id` is listed
    // on purpose: it is project / user scoped and shows up here as a false
    // positive, which keeps the list honest about what it does not know.
    println!("   content rows naming a session that has no session row (orphans):");
    let mut orphan_lines = 0;
    for (table, col) in [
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
        ("local_setting", "scope_id"),
    ] {
        if !totals.contains_key(table) {
            continue;
        }
        let sql = format!(
            "SELECT COUNT(*) FROM {table} t WHERE t.{col} IS NOT NULL AND t.{col} <> '' AND NOT EXISTS (SELECT 1 FROM session s WHERE s.id = t.{col})"
        );
        let n: i64 = db.query_row(&sql, [], |r| r.get(0)).unwrap_or(-1);
        if n > 0 {
            orphan_lines += 1;
            println!("      {table}.{col}: {n}");
        }
    }
    if orphan_lines == 0 {
        println!("      none");
    }
    let scopes: Vec<(String, i64)> = db
        .prepare("SELECT scope, COUNT(*) FROM local_setting GROUP BY scope")
        .expect("local_setting")
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .expect("local_setting")
        .flatten()
        .collect();
    println!("   local_setting scopes = {scopes:?}");
    drop(db);

    let idx = ro(&paths.tasks_db);
    let itot = table_counts(&idx);
    println!("   index rows: ghosts' index footprint");
    for (table, col) in [
        ("tasks", "task_id"),
        ("task_group_members", "task_id"),
        ("task_group_admissions", "task_id"),
        ("automation_runs", "session_id"),
        ("off_peak_tasks", "session_id"),
        ("session_creation_commands", "session_id"),
        ("task_purge", "task_id"),
    ] {
        if !itot.contains_key(table) {
            continue;
        }
        let sql = format!(
            "SELECT COUNT(*) FROM {table} t WHERE t.{col} IS NOT NULL AND t.{col} <> '' AND NOT EXISTS (SELECT 1 FROM tasks s WHERE s.task_id = t.{col})"
        );
        let n: i64 = idx.query_row(&sql, [], |r| r.get(0)).unwrap_or(-1);
        println!(
            "      {table:<26} total={:>4}  rows naming no task = {n}",
            itot[table]
        );
    }
    drop(idx);

    // ---------- 4. session detail (what the View dialog is built from) ----------
    let t = Instant::now();
    let (mut ok, mut none, mut err) = (0, 0, 0);
    let (mut msgs, mut visible) = (0usize, 0usize);
    let mut outcome: BTreeMap<&str, usize> = BTreeMap::new();
    let mut parts_all: BTreeMap<String, usize> = BTreeMap::new();
    let mut parts_unrendered: BTreeMap<String, usize> = BTreeMap::new();
    let mut non_object = 0usize;
    // what the messages are that end up as a raw-JSON block: (role, part types)
    let mut fallback_kinds: BTreeMap<String, usize> = BTreeMap::new();
    for s in sessions.iter().filter(|s| !s.ghost) {
        match store.session_detail(&s.id) {
            Ok(Some(d)) => {
                ok += 1;
                msgs += d.messages.len();
                for m in d.messages.iter().filter(|m| m.visible) {
                    visible += 1;
                    let mut rendered = false;
                    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
                    for p in &m.parts {
                        let Some(obj) = p.as_object() else {
                            non_object += 1;
                            continue;
                        };
                        let ty = obj
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("<no type>")
                            .to_string();
                        *parts_all.entry(ty.clone()).or_default() += 1;
                        *kinds.entry(ty.clone()).or_default() += 1;
                        // the three shapes ui/app.js knows how to draw
                        let has_text = obj
                            .get("text")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.is_empty());
                        let is_rendered =
                            ((ty == "text" || ty == "reasoning") && has_text) || ty == "tool";
                        if is_rendered {
                            rendered = true;
                        } else {
                            *parts_unrendered.entry(ty.clone()).or_default() += 1;
                        }
                    }
                    let key = if rendered {
                        "rendered"
                    } else if !m.parts.is_empty() {
                        let shape: Vec<String> = kinds
                            .iter()
                            .map(|(k, n)| {
                                if *n > 1 {
                                    format!("{k}x{n}")
                                } else {
                                    k.clone()
                                }
                            })
                            .collect();
                        *fallback_kinds
                            .entry(format!(
                                "{}: {}",
                                m.role.as_deref().unwrap_or("<no role>"),
                                shape.join("+")
                            ))
                            .or_default() += 1;
                        "json-fallback"
                    } else {
                        "empty-block"
                    };
                    *outcome.entry(key).or_default() += 1;
                }
            }
            Ok(None) => none += 1,
            Err(e) => {
                err += 1;
                println!("   !! detail error {}: {e}", s.id);
            }
        }
    }
    let content_sessions = sessions.len() - n(&|s| s.ghost);
    println!(
        "\n[detail] {content_sessions} sessions in {} ms: ok = {ok}, missing = {none}, errors = {err}; messages = {msgs}, visible = {visible}",
        t.elapsed().as_millis()
    );
    println!("   visible messages by outcome = {outcome:?}");
    println!("   part types in visible messages = {parts_all:?}");
    println!("   part types the UI does not render = {parts_unrendered:?}");
    println!("   non-object parts = {non_object}");
    println!("   raw-JSON blocks by (role: part types) = {fallback_kinds:?}");

    // ---------- 5. disk targets ----------
    let mut by_loc: BTreeMap<&str, (usize, u64)> = BTreeMap::new();
    for s in &sessions {
        for (i, p) in disk::targets(&paths.cli_dir, &s.id).iter().enumerate() {
            let name = [
                "agents",
                "artifacts",
                "exec",
                "exec/bash-startup",
                "image-cache",
                "rollout",
            ][i];
            if p.exists() {
                let e = by_loc.entry(name).or_default();
                e.0 += 1;
                e.1 += disk::size_of(p);
            }
        }
    }
    println!("\n[disk] existing targets by location (sessions, bytes):");
    for (k, (c, b)) in &by_loc {
        println!("      {k:<20} {c:>4}  {b:>13}");
    }
    // the reverse view: id-named entries on disk that targets() would not cover
    let known: HashSet<String> = sessions.iter().map(|s| s.id.clone()).collect();
    let mut uncovered = 0usize;
    for sub in ["agents", "artifacts", "image-cache", "exec"] {
        let base = paths.cli_dir.join(sub);
        if let Ok(rd) = std::fs::read_dir(&base) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if sub == "exec" && matches!(name.as_str(), "bash-startup" | "shell-snapshots") {
                    continue;
                }
                if !known.contains(&name) {
                    uncovered += 1;
                    println!("      id-like entry with no session/task row: {sub}/{name}");
                }
            }
        }
    }
    println!("   id-named entries on disk with no database row = {uncovered}");
}
