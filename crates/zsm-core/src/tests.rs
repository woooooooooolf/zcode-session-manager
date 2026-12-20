//! Unit tests on throwaway fake databases. Never touch real ZCode data.

use crate::backup;
use crate::compat;
use crate::disk;
use crate::integrity;
use crate::paths::Paths;
use crate::store::{RunningPolicy, Store};
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_dir() -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let d = std::env::temp_dir().join(format!("zsm-core-test-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The session-scoped part of the real schema, foreign keys included. They
/// matter: the bundled SQLite is built with SQLITE_DEFAULT_FOREIGN_KEYS=1, so
/// every connection zsm opens enforces them, and ZCode hangs most child rows
/// on their parent with ON DELETE CASCADE - a DELETE on the parent takes the
/// children along before zsm's own step for that table runs. Without them the
/// tests would run under other rules than the real databases.
const DB_SCHEMA: &str = "
CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT,
    task_type TEXT DEFAULT 'interactive', time_created INTEGER, time_updated INTEGER);
CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, sequence INTEGER, data TEXT,
    FOREIGN KEY (session_id) REFERENCES session(id) ON DELETE CASCADE);
CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, sequence INTEGER, data TEXT,
    FOREIGN KEY (message_id) REFERENCES message(id) ON DELETE CASCADE);
CREATE TABLE session_entry (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, data TEXT,
    FOREIGN KEY (session_id) REFERENCES session(id) ON DELETE CASCADE);
CREATE TABLE session_input (id TEXT PRIMARY KEY, session_id TEXT, kind TEXT,
    FOREIGN KEY (session_id) REFERENCES session(id) ON DELETE CASCADE);
CREATE TABLE session_target (session_id TEXT, target_id TEXT,
    FOREIGN KEY (session_id) REFERENCES session(id) ON DELETE CASCADE);
CREATE TABLE todo (session_id TEXT, content TEXT,
    FOREIGN KEY (session_id) REFERENCES session(id) ON DELETE CASCADE);
CREATE TABLE tool_usage (id TEXT PRIMARY KEY, session_id TEXT, tool_name TEXT,
    FOREIGN KEY (session_id) REFERENCES session(id) ON DELETE CASCADE);
CREATE TABLE turn_usage (session_id TEXT, turn_id TEXT, output_tokens INTEGER,
    FOREIGN KEY (session_id) REFERENCES session(id) ON DELETE CASCADE);
CREATE TABLE model_usage (id TEXT PRIMARY KEY, session_id TEXT, model_id TEXT, input_tokens INTEGER, output_tokens INTEGER,
    FOREIGN KEY (session_id) REFERENCES session(id) ON DELETE CASCADE);
CREATE TABLE input_history (id TEXT PRIMARY KEY, project_id TEXT, session_id TEXT, text TEXT);
CREATE TABLE session_task_link (id TEXT PRIMARY KEY, parent_session_id TEXT, child_session_id TEXT,
    FOREIGN KEY (child_session_id) REFERENCES session(id) ON DELETE CASCADE,
    FOREIGN KEY (parent_session_id) REFERENCES session(id) ON DELETE SET NULL);
CREATE TABLE workflow_run (id TEXT PRIMARY KEY, parent_session_id TEXT,
    FOREIGN KEY (parent_session_id) REFERENCES session(id) ON DELETE SET NULL);
CREATE TABLE workflow_event (id TEXT PRIMARY KEY, run_id TEXT,
    FOREIGN KEY (run_id) REFERENCES workflow_run(id) ON DELETE CASCADE);
CREATE TABLE workflow_activity (id TEXT PRIMARY KEY, run_id TEXT, child_session_id TEXT,
    FOREIGN KEY (run_id) REFERENCES workflow_run(id) ON DELETE CASCADE,
    FOREIGN KEY (child_session_id) REFERENCES session(id) ON DELETE SET NULL);
CREATE TABLE dwf_run (id TEXT PRIMARY KEY, parent_session_id TEXT);
CREATE TABLE dwf_node (id INTEGER PRIMARY KEY, run_id TEXT,
    FOREIGN KEY (run_id) REFERENCES dwf_run(id) ON DELETE CASCADE);
CREATE TABLE dwf_event (id INTEGER PRIMARY KEY, run_id TEXT,
    FOREIGN KEY (run_id) REFERENCES dwf_run(id) ON DELETE CASCADE);
CREATE TABLE dwf_actor (id INTEGER PRIMARY KEY, run_id TEXT, session_id TEXT,
    FOREIGN KEY (run_id) REFERENCES dwf_run(id) ON DELETE CASCADE);
CREATE TABLE permission (id TEXT PRIMARY KEY, project_id TEXT, data TEXT);
CREATE TABLE session_purge (session_id TEXT, root_id TEXT, operation_id TEXT, state TEXT);
CREATE TABLE session_runtime_presence (session_id TEXT, owner_id TEXT, process_id INTEGER);
";

const TI_SCHEMA: &str = "
CREATE TABLE tasks (task_id TEXT PRIMARY KEY, title TEXT,
    pinned INTEGER DEFAULT 0, archived INTEGER DEFAULT 0, deleted INTEGER DEFAULT 0,
    cli_deleted INTEGER DEFAULT 0, updated_at INTEGER DEFAULT 0);
CREATE TABLE task_group_members (id TEXT PRIMARY KEY, task_id TEXT);
CREATE TABLE task_group_admissions (workspace_key TEXT, task_id TEXT, user_organized INTEGER);
CREATE TABLE automation_runs (run_id TEXT PRIMARY KEY, session_id TEXT);
CREATE TABLE off_peak_tasks (off_peak_task_id TEXT PRIMARY KEY, session_id TEXT);
CREATE TABLE automations (automation_id TEXT PRIMARY KEY, target_task_id TEXT, enabled INTEGER DEFAULT 1);
CREATE TABLE session_creation_commands (workspace_key TEXT, client_id TEXT, command_id TEXT, session_id TEXT);
CREATE TABLE task_purge (workspace_key TEXT, task_id TEXT, state TEXT);
CREATE TABLE task_group_view_node_orders (node_type TEXT, node_key TEXT, sort_order INTEGER, created_at INTEGER, updated_at INTEGER);
";

const ROOT: &str = "sess_root0000-0000-0000-000000000001";
const CHILD: &str = "sess_child000-0000-0000-000000000002";
const KEEP: &str = "sess_keep0000-0000-0000-000000000003";
const GHOST: &str = "sess_ghost00-0000-0000-000000000004";

/// The running-override hook is a process-global; tests that set different
/// values must not run concurrently.
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Fixture {
    paths: Paths,
    store: Store,
    _guard: std::sync::MutexGuard<'static, ()>,
}

/// A fixture's directory is throwaway, and nothing used to remove it: every
/// test run left its databases and backups in the temp dir for good (606
/// directories / 5 GB had piled up there when this was added).
impl Drop for Fixture {
    fn drop(&mut self) {
        // runs before the fields, so TEST_LOCK is still held; a file that is
        // still open on Windows just keeps the call from removing everything
        let _ = std::fs::remove_dir_all(&self.paths.zcode_dir);
    }
}

fn make_fixture() -> Fixture {
    let guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    crate::set_zcode_running_override(Some(false));
    let root = temp_dir();
    let cli = root.join("cli");
    std::fs::create_dir_all(cli.join("db")).unwrap();

    let con = Connection::open(cli.join("db").join("db.sqlite")).unwrap();
    con.execute_batch(DB_SCHEMA).unwrap();
    con.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    for (id, parent) in [(ROOT, None), (CHILD, Some(ROOT)), (KEEP, None)] {
        con.execute(
            "INSERT INTO session (id, parent_id, directory, title, time_created, time_updated) \
             VALUES (?1, ?2, ?3, ?4, 1000, 2000)",
            rusqlite::params![id, parent, "D:\\proj\\demo", format!("title-{id}")],
        )
        .unwrap();
    }
    for (i, sid) in [ROOT, ROOT, ROOT, CHILD, CHILD, KEEP].iter().enumerate() {
        con.execute(
            "INSERT INTO message (id, session_id, sequence, data) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![format!("m{i}"), sid, i as i64, r#"{"role":"user","source":"real_user"}"#],
        )
        .unwrap();
        con.execute(
            "INSERT INTO part (id, message_id, session_id, sequence, data) VALUES (?1, ?2, ?3, 0, ?4)",
            rusqlite::params![format!("p{i}"), format!("m{i}"), sid, r#"{"type":"text","text":"hi"}"#],
        )
        .unwrap();
    }
    con.execute("INSERT INTO todo VALUES (?1, 't')", [ROOT]).unwrap();
    con.execute("INSERT INTO model_usage VALUES ('mu1', ?1, 'glm', 1, 2)", [ROOT]).unwrap();
    con.execute("INSERT INTO session_task_link VALUES ('l1', ?1, ?2)", rusqlite::params![ROOT, CHILD])
        .unwrap();
    con.execute("INSERT INTO workflow_run VALUES ('wr1', ?1)", [ROOT]).unwrap();
    con.execute("INSERT INTO workflow_event VALUES ('we1', 'wr1')", []).unwrap();
    con.execute("INSERT INTO workflow_activity VALUES ('wa1', 'wr1', NULL)", []).unwrap();
    // an activity that names the child session a step spawned (no run of its own)
    con.execute(
        "INSERT INTO workflow_activity VALUES ('wa-child', NULL, ?1)",
        [CHILD],
    )
    .unwrap();
    // dwf journal: dwf1 belongs to ROOT (actor names CHILD as its session);
    // dwf2 belongs to KEEP and must survive a ROOT-tree delete untouched
    con.execute("INSERT INTO dwf_run VALUES ('dwf1', ?1)", [ROOT]).unwrap();
    con.execute("INSERT INTO dwf_node VALUES (1, 'dwf1')", []).unwrap();
    con.execute("INSERT INTO dwf_event VALUES (1, 'dwf1')", []).unwrap();
    con.execute("INSERT INTO dwf_actor VALUES (1, 'dwf1', ?1)", [CHILD]).unwrap();
    con.execute("INSERT INTO dwf_run VALUES ('dwf2', ?1)", [KEEP]).unwrap();
    con.execute("INSERT INTO dwf_actor VALUES (2, 'dwf2', ?1)", [KEEP]).unwrap();
    con.execute("INSERT INTO permission VALUES ('perm1', 'proj1', '{}')", []).unwrap();
    // ZCode 3.18.2: native purge queue row + live-presence row for the deleted
    // tree, both keyed by session_id; KEEP gets a presence row that must stay
    con.execute(
        "INSERT INTO session_purge VALUES (?1, ?1, 'op-1', 'done')",
        [ROOT],
    )
    .unwrap();
    con.execute(
        "INSERT INTO session_runtime_presence VALUES (?1, '9700:owner', 9700)",
        [ROOT],
    )
    .unwrap();
    con.execute(
        "INSERT INTO session_runtime_presence VALUES (?1, '9700:owner', 9700)",
        [KEEP],
    )
    .unwrap();
    con.close().unwrap();

    let v2 = root.join("v2");
    std::fs::create_dir_all(&v2).unwrap();
    let con = Connection::open(v2.join("tasks-index.sqlite")).unwrap();
    con.execute_batch(TI_SCHEMA).unwrap();
    for (id, archived) in [(ROOT, 1), (CHILD, 0), (KEEP, 0), (GHOST, 1)] {
        con.execute(
            "INSERT INTO tasks (task_id, title, archived, updated_at) VALUES (?1, ?2, ?3, 1000)",
            rusqlite::params![id, format!("title-{id}"), archived],
        )
        .unwrap();
    }
    con.execute("INSERT INTO task_group_members VALUES ('gm1', ?1)", [ROOT]).unwrap();
    con.execute(
        "INSERT INTO task_group_admissions VALUES ('D:\\proj\\demo', ?1, 0)",
        [ROOT],
    )
    .unwrap();
    // session_creation_commands (ZCode 3.17.2+): one edge for the deleted
    // tree, one for the surviving session
    con.execute(
        "INSERT INTO session_creation_commands VALUES ('D:\\proj\\demo', 'client-1', 'cmd-1', ?1)",
        [ROOT],
    )
    .unwrap();
    con.execute(
        "INSERT INTO session_creation_commands VALUES ('D:\\proj\\demo', 'client-1', 'cmd-2', ?1)",
        [KEEP],
    )
    .unwrap();
    // ZCode 3.18.2: index-side purge queue row for the deleted tree
    con.execute(
        "INSERT INTO task_purge VALUES ('D:\\proj\\demo', ?1, 'done')",
        [ROOT],
    )
    .unwrap();
    // sort hints of a task-group view: ROOT keyed the way the live index does
    // it (JSON pair [workspace, task_id]), KEEP by its bare id
    for (i, (node, key)) in [
        ("group", "grp-1".to_string()),
        ("task", format!(r#"["D:\\proj\\demo","{ROOT}"]"#)),
        ("task", KEEP.to_string()),
        ("project", "proj-1".to_string()),
    ]
    .into_iter()
    .enumerate()
    {
        con.execute(
            "INSERT INTO task_group_view_node_orders VALUES (?1, ?2, ?3, 1000, 1000)",
            rusqlite::params![node, key, i as i64],
        )
        .unwrap();
    }
    con.close().unwrap();

    // disk artifacts
    let rollout = cli.join("rollout");
    std::fs::create_dir_all(&rollout).unwrap();
    std::fs::write(rollout.join(format!("model-io-{ROOT}.jsonl")), "x".repeat(1024)).unwrap();
    let exec = cli.join("exec").join(ROOT);
    std::fs::create_dir_all(&exec).unwrap();
    std::fs::write(exec.join("out.txt"), "y".repeat(512)).unwrap();
    let art = cli.join("artifacts").join(ROOT);
    std::fs::create_dir_all(&art).unwrap();
    std::fs::write(art.join("a.bin"), "z".repeat(256)).unwrap();
    let keep_img = cli.join("image-cache").join(KEEP);
    std::fs::create_dir_all(&keep_img).unwrap();
    std::fs::write(keep_img.join("k.png"), "k".repeat(64)).unwrap();

    let paths = Paths::from_zcode_dir(&root);
    let store = Store::new(paths.clone());
    Fixture {
        paths,
        store,
        _guard: guard,
    }
}

fn count(con: &Connection, sql: &str) -> i64 {
    con.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn list_sessions_flags_and_ghost() {
    let fx = make_fixture();
    // soft-delete KEEP in the index (tasks.deleted, ZCode 3.15+)
    let con = Connection::open(fx.paths.tasks_db.clone()).unwrap();
    con.execute("UPDATE tasks SET deleted = 1 WHERE task_id = ?1", [KEEP]).unwrap();
    con.close().unwrap();

    let mut sessions = fx.store.list_sessions().unwrap();
    sessions.sort_by(|a, b| a.id.cmp(&b.id));

    let root = sessions.iter().find(|s| s.id == ROOT).unwrap();
    assert!(root.archived);
    assert!(!root.deleted);
    assert_eq!(root.message_count, Some(3));
    assert_eq!(root.child_count, 1);
    assert!(root.disk_bytes >= 1024 + 512 + 256);

    let keep = sessions.iter().find(|s| s.id == KEEP).unwrap();
    assert!(!keep.archived);
    assert!(keep.deleted);

    let ghost = sessions.iter().find(|s| s.id == GHOST).unwrap();
    assert!(ghost.ghost);
    assert_eq!(ghost.message_count, None);
    assert_eq!(sessions.len(), 4);
}

#[test]
fn index_without_deleted_column_still_flags() {
    let fx = make_fixture();
    // older ZCode layout: no `deleted` column — flags must keep working
    let con = Connection::open(fx.paths.tasks_db.clone()).unwrap();
    con.execute_batch("ALTER TABLE tasks DROP COLUMN deleted;").unwrap();
    con.close().unwrap();

    let sessions = fx.store.list_sessions().unwrap();
    let root = sessions.iter().find(|s| s.id == ROOT).unwrap();
    assert!(root.archived);
    assert!(!root.deleted);

    let plan = fx.store.plan_delete(&[ROOT.to_string()]).unwrap();
    assert!(plan.metas.iter().all(|m| !m.deleted));
}

#[test]
fn deleted_flag_unions_all_soft_delete_markers() {
    let fx = make_fixture();
    // index-side: cli_deleted alone (deleted stays 0) must light the flag
    let con = Connection::open(fx.paths.tasks_db.clone()).unwrap();
    con.execute("UPDATE tasks SET cli_deleted = 1 WHERE task_id = ?1", [KEEP]).unwrap();
    con.close().unwrap();
    let sessions = fx.store.list_sessions().unwrap();
    assert!(sessions.iter().find(|s| s.id == KEEP).unwrap().deleted);
    assert!(!sessions.iter().find(|s| s.id == ROOT).unwrap().deleted);

    // content-side: session.time_deleted (column absent in the base fixture,
    // added here as ZCode 3.16.2 does) must light it too
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    con.execute_batch("ALTER TABLE session ADD COLUMN time_deleted INTEGER;").unwrap();
    con.execute("UPDATE session SET time_deleted = 1789000000000 WHERE id = ?1", [CHILD]).unwrap();
    con.close().unwrap();
    let sessions = fx.store.list_sessions().unwrap();
    assert!(sessions.iter().find(|s| s.id == CHILD).unwrap().deleted);

    // limited mode: cli_deleted root passes without archived
    crate::set_zcode_running_override(Some(true));
    assert!(fx
        .store
        .execute_delete_with_policy(&[KEEP.to_string()], RunningPolicy::Limited { idle_minutes: 60 })
        .is_ok());
}

#[test]
fn plan_delete_touches_nothing() {
    let fx = make_fixture();
    let plan = fx.store.plan_delete(&[ROOT.to_string()]).unwrap();
    assert!(plan.all_ids.contains(&ROOT.to_string()));
    assert!(plan.all_ids.contains(&CHILD.to_string()));
    assert_eq!(plan.all_ids.len(), 2);
    assert_eq!(plan.counts.iter().find(|c| c.table == "message").unwrap().rows, 5);
    assert_eq!(plan.counts.iter().find(|c| c.table == "session").unwrap().rows, 2);
    assert_eq!(plan.counts.iter().find(|c| c.table == "dwf_run").unwrap().rows, 1);
    assert_eq!(plan.counts.iter().find(|c| c.table == "dwf_actor").unwrap().rows, 1);
    // ZCode 3.18.2 purge/presence rows are part of the plan
    assert_eq!(plan.counts.iter().find(|c| c.table == "session_purge").unwrap().rows, 1);
    assert_eq!(
        plan.counts
            .iter()
            .find(|c| c.table == "session_runtime_presence")
            .unwrap()
            .rows,
        1
    );
    assert!(plan.disk_bytes > 0);

    // nothing changed
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    assert_eq!(count(&con, "SELECT COUNT(*) FROM session"), 3);
    assert!(fx
        .paths
        .cli_dir
        .join("rollout")
        .join(format!("model-io-{ROOT}.jsonl"))
        .exists());
}

#[test]
fn execute_delete_cascades_content_disk_index() {
    let fx = make_fixture();
    let result = fx.store.execute_delete(&[ROOT.to_string()]).unwrap();

    // content: root + child gone, keep + shared tables preserved
    let deleted = &result.deleted;
    assert_eq!(deleted.iter().find(|c| c.table == "message").unwrap().rows, 5);
    assert_eq!(deleted.iter().find(|c| c.table == "session").unwrap().rows, 2);
    assert_eq!(deleted.iter().find(|c| c.table == "session_task_link").unwrap().rows, 1);
    assert_eq!(deleted.iter().find(|c| c.table == "workflow_run").unwrap().rows, 1);
    assert_eq!(deleted.iter().find(|c| c.table == "dwf_run").unwrap().rows, 1);
    assert_eq!(deleted.iter().find(|c| c.table == "dwf_node").unwrap().rows, 1);
    assert_eq!(deleted.iter().find(|c| c.table == "dwf_actor").unwrap().rows, 1);

    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    assert_eq!(count(&con, "SELECT COUNT(*) FROM session"), 1);
    assert_eq!(count(&con, "SELECT COUNT(*) FROM permission"), 1);
    // dwf journal of the surviving session stays intact
    assert_eq!(count(&con, "SELECT COUNT(*) FROM dwf_run"), 1);
    assert_eq!(count(&con, "SELECT COUNT(*) FROM dwf_actor"), 1);
    assert_eq!(count(&con, "SELECT COUNT(*) FROM dwf_node"), 0);
    // ZCode 3.18.2: purge queue row and the tree's presence row are gone,
    // the surviving session's presence row stays
    assert_eq!(count(&con, "SELECT COUNT(*) FROM session_purge"), 0);
    assert_eq!(count(&con, "SELECT COUNT(*) FROM session_runtime_presence"), 1);
    con.close().unwrap();

    // disk: root artifacts gone, keep's image-cache preserved
    assert!(!fx.paths.cli_dir.join("rollout").join(format!("model-io-{ROOT}.jsonl")).exists());
    assert!(!fx.paths.cli_dir.join("exec").join(ROOT).exists());
    assert!(!fx.paths.cli_dir.join("artifacts").join(ROOT).exists());
    assert!(fx.paths.cli_dir.join("image-cache").join(KEEP).exists());

    // index: root+child tasks rows gone, keep+ghost remain; admissions cleaned
    let con = Connection::open(fx.paths.tasks_db.clone()).unwrap();
    assert_eq!(count(&con, "SELECT COUNT(*) FROM tasks"), 2);
    assert_eq!(count(&con, "SELECT COUNT(*) FROM task_group_members"), 0);
    assert_eq!(count(&con, "SELECT COUNT(*) FROM task_group_admissions"), 0);
    // session_creation_commands (ZCode 3.17.2+): the deleted tree's edge is
    // gone, the surviving session's edge stays
    assert_eq!(
        count(
            &con,
            &format!("SELECT COUNT(*) FROM session_creation_commands WHERE session_id = '{ROOT}'")
        ),
        0
    );
    assert_eq!(count(&con, "SELECT COUNT(*) FROM session_creation_commands"), 1);
    // ZCode 3.18.2: index-side purge queue row removed with the task
    assert_eq!(count(&con, "SELECT COUNT(*) FROM task_purge"), 0);
    con.close().unwrap();

    // backup contains everything needed for a restore
    let backup_dir = PathBuf::from(&result.backup_dir);
    assert!(backup_dir.join("db.sqlite").is_file());
    assert!(backup_dir.join("tasks-index.sqlite").is_file());
    assert!(backup_dir.join("manifest.json").is_file());
    assert!(backup_dir.join("disk").join("rollout").join(format!("model-io-{ROOT}.jsonl")).is_file());

    assert!(result.integrity.passed);
    assert!(!result.integrity.restored);
}

#[test]
fn ghost_cleanup_removes_index_rows_only() {
    let fx = make_fixture();
    let result = fx.store.execute_delete(&[GHOST.to_string()]).unwrap();
    assert_eq!(result.deleted.iter().find(|c| c.table == "session").unwrap().rows, 0);
    assert_eq!(result.index.iter().find(|c| c.table == "tasks").unwrap().rows, 1);
    let con = Connection::open(fx.paths.tasks_db.clone()).unwrap();
    assert_eq!(count(&con, "SELECT COUNT(*) FROM tasks"), 3);
}

/// The index is cleaned last, after the content and the files are gone. A
/// failure there (here: the file is read-only) must surface as a warning in a
/// result that still carries the backup location and the integrity verdict -
/// not as an error that hides all of it.
#[test]
#[allow(clippy::permissions_set_readonly_false)] // Windows: clearing the attribute is the point
fn index_cleanup_failure_is_reported_not_fatal() {
    let fx = make_fixture();
    let mut perm = std::fs::metadata(&fx.paths.tasks_db).unwrap().permissions();
    perm.set_readonly(true);
    std::fs::set_permissions(&fx.paths.tasks_db, perm).unwrap();

    let result = fx.store.execute_delete(&[ROOT.to_string()]).unwrap();
    assert!(
        result.warnings.iter().any(|w| w.starts_with("tasks-index cleanup failed")),
        "warnings: {:?}",
        result.warnings
    );
    // the content side of the delete happened and is reported
    assert_eq!(result.deleted.iter().find(|c| c.table == "session").unwrap().rows, 2);
    assert!(!result.backup_dir.is_empty());
    assert!(result.integrity.passed);
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    assert_eq!(count(&con, "SELECT COUNT(*) FROM session"), 1);
    con.close().unwrap();
    // and the index still lists them: ghosts the next listing shows
    let con = Connection::open(fx.paths.tasks_db.clone()).unwrap();
    assert_eq!(count(&con, "SELECT COUNT(*) FROM tasks"), 4);
    con.close().unwrap();

    let mut perm = std::fs::metadata(&fx.paths.tasks_db).unwrap().permissions();
    perm.set_readonly(false);
    let _ = std::fs::set_permissions(&fx.paths.tasks_db, perm);
}

#[test]
fn restore_from_backup_recovers_corrupted_db() {
    let fx = make_fixture();
    // build a backup the same way execute_delete does
    let backup_dir = backup::new_backup_dir(&fx.paths, None).unwrap();
    backup::copy_database(&fx.paths.db_path, &backup_dir).unwrap();
    backup::copy_database(&fx.paths.tasks_db, &backup_dir).unwrap();
    let records =
        backup::copy_session_disk(&fx.paths.cli_dir, &[ROOT.to_string()], &backup_dir).unwrap();

    // corrupt the live db
    std::fs::write(&fx.paths.db_path, b"not a sqlite file at all").unwrap();
    let status = integrity::check_db(&fx.paths.db_path);
    assert!(!status.is_ok());

    backup::restore_from_backup(&backup_dir, &fx.paths, &records).unwrap();
    assert!(integrity::check_db(&fx.paths.db_path).is_ok());
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    assert_eq!(count(&con, "SELECT COUNT(*) FROM session"), 3);
}

/// A snapshot must contain what is still only in the WAL, be usable as a
/// drop-in replacement (same journal mode and file settings, no sidecar
/// needed), and never write to the live database.
#[test]
fn backup_snapshot_includes_wal_content_and_keeps_file_settings() {
    let fx = make_fixture();
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    con.execute_batch("PRAGMA user_version = 42;").unwrap();
    // a row that lives only in the WAL: auto-checkpoint needs 1000 pages
    con.execute("INSERT INTO todo VALUES (?1, 'only-in-wal')", [ROOT]).unwrap();
    let live_before = std::fs::read(&fx.paths.db_path).unwrap();

    let dest = temp_dir();
    let _dest_cleanup = Cleanup(dest.clone());
    backup::copy_database(&fx.paths.db_path, &dest).unwrap();
    // read before any connection closes: closing the last connection to a WAL
    // database checkpoints it, which is SQLite's doing, not the backup's
    let live_after = std::fs::read(&fx.paths.db_path).unwrap();

    let copy = dest.join("db.sqlite");
    assert!(copy.is_file());
    assert!(!dest.join("db.sqlite-wal").exists(), "snapshot must not need a sidecar");
    assert!(!dest.join("db.sqlite-shm").exists(), "snapshot must not leave a wal index behind");
    assert!(integrity::check_db(&copy).is_ok());
    let c = Connection::open(&copy).unwrap();
    assert_eq!(count(&c, "SELECT COUNT(*) FROM todo WHERE content = 'only-in-wal'"), 1);
    assert_eq!(count(&c, "PRAGMA user_version"), 42);
    let mode: String = c.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
    assert_eq!(mode.to_lowercase(), "wal", "a WAL source must stay WAL after a restore");
    c.close().unwrap();
    con.close().unwrap();
    // taking a backup must leave the live database alone (it used to checkpoint it)
    assert_eq!(live_before, live_after, "copy_database wrote to the live database");
}

// ---------------- backup vs. a concurrent writer (limited mode) ----------------

const ROWS_PER_BATCH: i64 = 50; // 50 rows x 8 KB = 0.4 MB per committed batch
const LIVE_BATCHES: i64 = 160; // the writer keeps this many batches (~64 MB)

/// Removes a throwaway directory when the test ends, however it ends.
struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn blob() -> Vec<u8> {
    vec![0x5au8; 8192]
}

fn insert_batch(tx: &rusqlite::Transaction<'_>, batch: i64) {
    let blob = blob();
    for n in 0..ROWS_PER_BATCH {
        tx.execute(
            "INSERT INTO b VALUES (?1, ?2, ?3)",
            rusqlite::params![batch, n, &blob],
        )
        .unwrap();
    }
}

/// WAL database holding batches 0..LIVE_BATCHES, fully checkpointed.
fn build_wal_db(path: &PathBuf) {
    let mut con = Connection::open(path).unwrap();
    con.execute_batch(
        "PRAGMA journal_mode=WAL; CREATE TABLE b (batch INTEGER, n INTEGER, blob BLOB);",
    )
    .unwrap();
    for batch in 0..LIVE_BATCHES {
        let tx = con.transaction().unwrap();
        insert_batch(&tx, batch);
        tx.commit().unwrap();
    }
    con.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    con.close().unwrap();
}

/// Pseudo-random sequence shared by the writer and the check below, so the
/// check can replay which batch each iteration replaced.
fn next_rng(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *state
}

fn victim_index(state: &mut u64, live: usize) -> usize {
    ((next_rng(state) >> 33) as usize) % live
}

fn initial_live() -> Vec<i64> {
    (0..LIVE_BATCHES).collect()
}

/// What a busy ZCode does all the time. Every iteration commits one new batch
/// and drops a pseudo-random live one - pages are touched all over the file,
/// not in one sweep. No explicit checkpoint: with `wal_autocheckpoint = 8`
/// the writer's own commits keep moving frames into the main file and
/// resetting the WAL, so both files change under a copy in flight.
fn start_writer(
    path: PathBuf,
    iterations: std::sync::Arc<std::sync::atomic::AtomicI64>,
) -> (std::sync::Arc<AtomicBool>, std::thread::JoinHandle<()>) {
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let stop_in_thread = stop.clone();
    let handle = std::thread::spawn(move || {
        let mut con = Connection::open(&path).unwrap();
        con.busy_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        con.execute_batch("PRAGMA wal_autocheckpoint = 8;").unwrap();
        let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut live = initial_live();
        let mut next = LIVE_BATCHES;
        while !stop_in_thread.load(Ordering::SeqCst) {
            let victim = live[victim_index(&mut rng, live.len())];
            let tx = con.transaction().unwrap();
            tx.execute("DELETE FROM b WHERE batch = ?1", [victim]).unwrap();
            insert_batch(&tx, next);
            tx.commit().unwrap();
            live.retain(|b| *b != victim);
            live.push(next);
            iterations.store(next - LIVE_BATCHES + 1, Ordering::SeqCst);
            next += 1;
        }
    });
    (stop, handle)
}

/// The traffic above has one invariant: at any committed moment the database
/// holds exactly the batches that survived the first `m + 1` iterations, for
/// whatever m has committed so far. So a snapshot is consistent if and only
/// if its set of batches equals that live set for some m. A copy that mixed
/// two moments of the file matches none of them (a removed batch next to the
/// one that replaced it, a hole, a partly written batch) and would silently
/// lose rows while still passing `integrity_check`.
fn snapshot_problem(path: &PathBuf, iterations_now: i64, committed_before_start: i64) -> Result<(), String> {
    let status = integrity::check_db(path);
    if !status.is_ok() {
        return Err(format!("integrity check: {}", status.detail));
    }
    let con = Connection::open(path).unwrap();
    let mut stmt = con
        .prepare("SELECT batch, COUNT(*) FROM b GROUP BY batch ORDER BY batch")
        .unwrap();
    let present: Vec<(i64, i64)> = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();
    let torn: Vec<String> = present
        .iter()
        .filter(|(_, c)| *c != ROWS_PER_BATCH)
        .map(|(b, c)| format!("batch {b} holds {c}/{ROWS_PER_BATCH} rows"))
        .collect();
    if !torn.is_empty() {
        return Err(format!("torn: {}", torn.join(", ")));
    }
    let present: std::collections::HashSet<i64> = present.iter().map(|(b, _)| *b).collect();
    if present.len() != LIVE_BATCHES as usize {
        return Err(format!(
            "holds {} batches; every committed state of this traffic holds exactly {LIVE_BATCHES}",
            present.len()
        ));
    }
    // replay the writer one iteration at a time and look for the state we hold
    let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut live: Vec<i64> = initial_live();
    let mut matched = None;
    for m in 0..iterations_now {
        if live.iter().all(|b| present.contains(b)) {
            matched = Some(m);
            break;
        }
        let victim = live[victim_index(&mut rng, live.len())];
        live.retain(|b| *b != victim);
        live.push(LIVE_BATCHES + m);
    }
    match matched {
        Some(m) if m >= committed_before_start => Ok(()),
        Some(m) => Err(format!(
            "stale: it is the state after iteration {m}, but {committed_before_start} iterations had committed before the backup started"
        )),
        None => Err(format!(
            "matches no committed state (checked {iterations_now} states)"
        )),
    }
}

#[test]
fn backup_snapshot_stays_consistent_under_a_concurrent_writer() {
    let root = temp_dir();
    let _cleanup = Cleanup(root.clone());
    let src = root.join("race.sqlite");
    build_wal_db(&src);
    let iterations = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(0));
    let (stop, writer) = start_writer(src.clone(), iterations.clone());
    let mut failures = Vec::new();
    let runs = 8;
    for i in 0..runs {
        let dest = root.join(format!("copy{i}"));
        std::fs::create_dir_all(&dest).unwrap();
        let committed_before_start = iterations.load(Ordering::SeqCst);
        backup::copy_database(&src, &dest).unwrap();
        // any state from here on is fine; an older one is a stale backup
        let seen_after = iterations.load(Ordering::SeqCst) + 64;
        if let Err(e) = snapshot_problem(&dest.join("race.sqlite"), seen_after, committed_before_start) {
            failures.push(format!("  copy {i}: {e}"));
        }
    }
    stop.store(true, Ordering::SeqCst);
    writer.join().unwrap();
    assert!(
        failures.is_empty(),
        "{}/{} backups are not a consistent snapshot:\n{}",
        failures.len(),
        runs,
        failures.join("\n")
    );
}

/// Sanity check for the oracle used above: a copy made the old way (read the
/// main file, then the -wal) while the writer runs in between must be flagged.
#[test]
fn snapshot_check_detects_a_deliberately_torn_copy() {
    use std::io::{Read, Write};
    let root = temp_dir();
    let _cleanup = Cleanup(root.clone());
    let src = root.join("race.sqlite");
    build_wal_db(&src);
    let iterations = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(0));
    let (stop, writer) = start_writer(src.clone(), iterations.clone());
    std::thread::sleep(std::time::Duration::from_millis(300));

    // the old copy_database, by hand: best-effort checkpoint, read the main
    // file in two halves, copy the -wal that exists at the end
    let con = Connection::open(&src).unwrap();
    let _ = con.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    drop(con);
    let dest = root.join("torn");
    std::fs::create_dir_all(&dest).unwrap();
    let mut live = std::fs::File::open(&src).unwrap();
    let size = live.metadata().unwrap().len();
    let mut first = vec![0u8; (size / 2) as usize];
    live.read_exact(&mut first).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(150));
    let mut rest = Vec::new();
    live.read_to_end(&mut rest).unwrap();
    drop(live);
    let out = dest.join("race.sqlite");
    let mut f = std::fs::File::create(&out).unwrap();
    f.write_all(&first).unwrap();
    f.write_all(&rest).unwrap();
    drop(f);
    let wal = crate::backup::sidecar(&src, "-wal");
    if wal.is_file() {
        std::fs::copy(&wal, crate::backup::sidecar(&out, "-wal")).unwrap();
    }

    stop.store(true, Ordering::SeqCst);
    writer.join().unwrap();
    let verdict = snapshot_problem(&out, iterations.load(Ordering::SeqCst) + 1, 0);
    let integrity = integrity::check_db(&out);
    assert!(
        verdict.is_err(),
        "the oracle accepted a copy torn by hand (integrity_check says: {})",
        integrity.detail
    );
}

#[test]
fn disk_targets_refuse_anything_but_a_plain_name() {
    let cli = std::path::Path::new(r"D:\zcode\cli");
    // a corrupted or hostile id must never turn into a path outside its own
    // session folders - nor into the shared folders that live under exec/
    for id in [
        "", ".", "..", r"..\..\Windows", r"C:\Windows", "/etc", "a/b", r"a\b", "a:b", "bash-startup",
        "shell-snapshots",
    ] {
        assert!(disk::targets(cli, id).is_empty(), "{id:?} must not produce paths");
    }
    let ok = disk::targets(cli, "sess_abc-123_x");
    assert_eq!(ok.len(), 6);
    assert!(ok.iter().all(|p| p.starts_with(cli)));
}

#[test]
fn disk_walk_stops_at_the_depth_cap() {
    let root = temp_dir();
    let _cleanup = Cleanup(root.clone());
    let mut cur = root.clone();
    for i in 0..80u32 {
        cur = cur.join("d");
        std::fs::create_dir_all(&cur).unwrap();
        if i % 10 == 0 {
            std::fs::write(cur.join("f"), "x").unwrap();
        }
    }
    let (_, files) = disk::walk(&root, 0);
    // files sit at levels 1, 11, ..., 71; nothing below level 64 is visited
    assert_eq!(files, 7);
}

/// A junction inside a session folder that points elsewhere (here: back up the
/// tree) is neither followed into a cycle while sizing, nor followed when the
/// session's files are removed.
#[cfg(windows)]
#[test]
fn disk_walk_and_remove_do_not_follow_a_junction_cycle() {
    use std::os::windows::process::CommandExt;
    let root = temp_dir();
    let _cleanup = Cleanup(root.clone());
    let cli = root.join("cli");
    let session = cli.join("exec").join("sess_x");
    std::fs::create_dir_all(session.join("out")).unwrap();
    std::fs::write(session.join("out").join("a.txt"), "12345").unwrap();
    std::fs::write(cli.join("shared.txt"), "keep me").unwrap();
    let mk = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(session.join("loop"))
        .arg(&cli)
        .creation_flags(0x0800_0000)
        .output()
        .unwrap();
    if !mk.status.success() {
        eprintln!("skipping: mklink /J failed: {}", String::from_utf8_lossy(&mk.stderr));
        return;
    }

    // sizing terminates and still sees the session's own file
    let (_, files) = disk::walk(&session, 0);
    assert!(files >= 1);

    // removing the session takes its folder - and nothing the junction points at
    let (_, _, errors) = disk::remove(&disk::targets(&cli, "sess_x"));
    assert!(errors.is_empty(), "{errors:?}");
    assert!(!session.exists());
    assert!(cli.join("shared.txt").is_file(), "deleted through the junction");
}

#[test]
fn compat_check_passes_on_valid_layout_and_fails_on_drift() {
    let fx = make_fixture();
    let report = compat::check(&fx.paths);
    assert!(report.ok, "problems: {:?}", report.problems);
    assert!(report.db_present);
    assert!(report.tasks_present);

    // schema drift: drop a required column
    let broken = temp_dir();
    let _broken_cleanup = Cleanup(broken.clone());
    let cli = broken.join("cli");
    std::fs::create_dir_all(cli.join("db")).unwrap();
    let con = Connection::open(cli.join("db").join("db.sqlite")).unwrap();
    con.execute_batch(
        "CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, title TEXT); \
         CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT); \
         CREATE TABLE part (id TEXT PRIMARY KEY, session_id TEXT);",
    )
    .unwrap();
    con.close().unwrap();
    let report = compat::check(&Paths::from_zcode_dir(&broken));
    assert!(!report.ok);
    assert!(report.problems.iter().any(|p| p.contains("directory")));
}

// ---------------- limited mode (delete while ZCode runs) ----------------

#[test]
fn limited_mode_allows_archived_idle_tree_and_rejects_unarchived_roots() {
    let fx = make_fixture();
    crate::set_zcode_running_override(Some(true));
    // fixture: ROOT archived + old, CHILD (non-archived fork) old, KEEP not archived
    let policy = RunningPolicy::Limited { idle_minutes: 60 };

    // archived root with its non-archived child: allowed (children exempt)
    let r = fx
        .store
        .execute_delete_with_policy(&[ROOT.to_string()], policy)
        .unwrap();
    assert_eq!(r.deleted.iter().find(|c| c.table == "session").unwrap().rows, 2);

    // unarchived root: rejected with reason
    let err = fx
        .store
        .execute_delete_with_policy(&[KEEP.to_string()], policy)
        .unwrap_err();
    match err {
        crate::Error::Limited { violations } => {
            assert_eq!(violations, vec![(KEEP.to_string(), "not_archived")]);
        }
        other => panic!("expected Limited, got {other:?}"),
    }

    // soft-deleted root (ZCode itself already treats it as gone) is allowed
    let con = Connection::open(fx.paths.tasks_db.clone()).unwrap();
    con.execute("UPDATE tasks SET deleted = 1 WHERE task_id = ?1", [KEEP]).unwrap();
    con.close().unwrap();
    let r = fx
        .store
        .execute_delete_with_policy(&[KEEP.to_string()], policy)
        .unwrap();
    assert_eq!(r.deleted.iter().find(|c| c.table == "session").unwrap().rows, 1);
}

#[test]
fn limited_mode_rejects_recent_and_automation_referenced() {
    let fx = make_fixture();
    crate::set_zcode_running_override(Some(true));
    let policy = RunningPolicy::Limited { idle_minutes: 60 };

    // freshly updated session -> too_recent (archived alone is not enough)
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    con.execute(
        "UPDATE session SET time_updated = ?1 WHERE id = ?2",
        rusqlite::params![chrono::Utc::now().timestamp_millis(), ROOT],
    )
    .unwrap();
    con.close().unwrap();
    let err = fx
        .store
        .execute_delete_with_policy(&[ROOT.to_string()], policy)
        .unwrap_err();
    match err {
        crate::Error::Limited { violations } => {
            assert_eq!(violations, vec![(ROOT.to_string(), "too_recent")]);
        }
        other => panic!("expected Limited, got {other:?}"),
    }

    // make ROOT idle again before probing the automation rule
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    con.execute("UPDATE session SET time_updated = 2000 WHERE id = ?1", [ROOT]).unwrap();
    con.close().unwrap();

    // enabled automation referencing the root -> automation_ref
    let con = Connection::open(fx.paths.tasks_db.clone()).unwrap();
    con.execute(
        "INSERT INTO automations (automation_id, target_task_id) VALUES ('a1', ?1)",
        [ROOT],
    )
    .unwrap();
    con.close().unwrap();
    let err = fx
        .store
        .execute_delete_with_policy(&[ROOT.to_string()], policy)
        .unwrap_err();
    match err {
        crate::Error::Limited { violations } => {
            assert_eq!(violations, vec![(ROOT.to_string(), "automation_ref")]);
        }
        other => panic!("expected Limited, got {other:?}"),
    }

    // disabled automation -> no violation, delete proceeds
    let con = Connection::open(fx.paths.tasks_db.clone()).unwrap();
    con.execute("UPDATE automations SET enabled = 0 WHERE automation_id = 'a1'", []).unwrap();
    con.close().unwrap();
    assert!(fx
        .store
        .execute_delete_with_policy(&[ROOT.to_string()], policy)
        .is_ok());
}

#[test]
fn limited_mode_threshold_bounds_are_enforced() {
    let fx = make_fixture();
    crate::set_zcode_running_override(Some(true));
    // 30 minutes ago: inside a 60-minute threshold -> too_recent
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    con.execute(
        "UPDATE session SET time_updated = ?1 WHERE id = ?2",
        rusqlite::params![chrono::Utc::now().timestamp_millis() - 30 * 60_000, ROOT],
    )
    .unwrap();
    con.close().unwrap();
    let err = fx
        .store
        .execute_delete_with_policy(&[ROOT.to_string()], RunningPolicy::Limited { idle_minutes: 60 })
        .unwrap_err();
    match err {
        crate::Error::Limited { violations } => {
            assert_eq!(violations, vec![(ROOT.to_string(), "too_recent")]);
        }
        other => panic!("expected Limited, got {other:?}"),
    }
    // with a 20-minute threshold the same session counts as idle -> passes
    assert!(fx
        .store
        .execute_delete_with_policy(&[ROOT.to_string()], RunningPolicy::Limited { idle_minutes: 20 })
        .is_ok());
}

/// Third-party data may store epoch-ms as a float (list_sessions has tolerated
/// it since 1.1). The idle check and the detail view must read it the same way.
#[test]
fn idle_check_and_detail_view_read_real_typed_timestamps() {
    let fx = make_fixture();
    crate::set_zcode_running_override(Some(true));
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    // a non-integral value stays REAL in an INTEGER-affinity column
    let now = chrono::Utc::now().timestamp_millis() as f64 + 0.5;
    con.execute(
        "UPDATE session SET time_updated = ?1 WHERE id = ?2",
        rusqlite::params![now, ROOT],
    )
    .unwrap();
    con.execute(
        "UPDATE session SET time_created = 1000.5, time_updated = 2000.5 WHERE id = ?1",
        [KEEP],
    )
    .unwrap();
    let kind = |id: &str| {
        con.query_row(
            "SELECT typeof(time_updated) FROM session WHERE id = ?1",
            [id],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    assert_eq!(kind(ROOT), "real");
    assert_eq!(kind(KEEP), "real");
    con.close().unwrap();

    // archived, but updated a moment ago: must be refused. It used to pass,
    // because the unreadable row was dropped and "no timestamp" meant idle.
    let err = fx
        .store
        .execute_delete_with_policy(&[ROOT.to_string()], RunningPolicy::Limited { idle_minutes: 60 })
        .unwrap_err();
    assert!(
        matches!(
            &err,
            crate::Error::Limited { violations }
                if violations == &vec![(ROOT.to_string(), "too_recent")]
        ),
        "expected too_recent, got {err:?}"
    );
    let still_there = Connection::open(fx.paths.db_path.clone()).unwrap();
    assert_eq!(count(&still_there, "SELECT COUNT(*) FROM session"), 3);
    still_there.close().unwrap();

    // and "View" must open such a session instead of failing
    let detail = fx.store.session_detail(KEEP).unwrap().unwrap();
    assert_eq!((detail.created_ms, detail.updated_ms), (1000, 2000));
    assert!(!detail.messages.is_empty());
}

#[test]
fn limited_mode_treats_a_cli_soft_delete_like_an_index_soft_delete() {
    let fx = make_fixture();
    crate::set_zcode_running_override(Some(true));
    // session.time_deleted set, index flags untouched: KEEP is neither
    // archived nor index-deleted
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    con.execute_batch("ALTER TABLE session ADD COLUMN time_deleted INTEGER;")
        .unwrap();
    con.execute(
        "UPDATE session SET time_deleted = 1789000000000 WHERE id = ?1",
        [KEEP],
    )
    .unwrap();
    con.close().unwrap();

    let plan = fx.store.plan_delete(&[KEEP.to_string()]).unwrap();
    assert!(plan.metas[0].deleted, "the plan must show the same [D] as the list");

    // the list showed this session as deletable; the backend used to answer not_archived
    fx.store
        .execute_delete_with_policy(&[KEEP.to_string()], RunningPolicy::Limited { idle_minutes: 60 })
        .unwrap();
}

#[test]
fn limited_mode_judges_idleness_on_the_newer_timestamp() {
    let fx = make_fixture();
    crate::set_zcode_running_override(Some(true));
    // the content row says 2000 (idle), the tasks index says "a moment ago"
    let con = Connection::open(fx.paths.tasks_db.clone()).unwrap();
    con.execute(
        "UPDATE tasks SET updated_at = ?1 WHERE task_id = ?2",
        rusqlite::params![chrono::Utc::now().timestamp_millis(), ROOT],
    )
    .unwrap();
    con.close().unwrap();
    let err = fx
        .store
        .execute_delete_with_policy(&[ROOT.to_string()], RunningPolicy::Limited { idle_minutes: 60 })
        .unwrap_err();
    assert!(
        matches!(
            &err,
            crate::Error::Limited { violations }
                if violations == &vec![(ROOT.to_string(), "too_recent")]
        ),
        "expected too_recent, got {err:?}"
    );
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    assert_eq!(count(&con, "SELECT COUNT(*) FROM session"), 3);
    con.close().unwrap();
}

#[test]
fn list_exposes_the_idle_timestamp_and_link_parents() {
    let fx = make_fixture();
    // a sub-agent child that only session_task_link knows about
    const LINK_ONLY: &str = "sess_linkonly-0000-0000-0000-000000000005";
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    con.execute(
        "INSERT INTO session (id, parent_id, directory, title, time_created, time_updated) \
         VALUES (?1, NULL, 'D:\\proj\\demo', 'link-only', 1000, 2000)",
        [LINK_ONLY],
    )
    .unwrap();
    con.execute(
        "INSERT INTO session_task_link VALUES ('l2', ?1, ?2)",
        rusqlite::params![CHILD, LINK_ONLY],
    )
    .unwrap();
    con.close().unwrap();
    // index newer than the content row for KEEP
    let con = Connection::open(fx.paths.tasks_db.clone()).unwrap();
    con.execute("UPDATE tasks SET updated_at = 5000 WHERE task_id = ?1", [KEEP])
        .unwrap();
    con.close().unwrap();

    let sessions = fx.store.list_sessions().unwrap();
    let get = |id: &str| sessions.iter().find(|s| s.id == id).unwrap();
    assert_eq!(get(LINK_ONLY).parent_id.as_deref(), Some(CHILD));
    assert_eq!(
        get(CHILD).parent_id.as_deref(),
        Some(ROOT),
        "a real parent_id wins over a link"
    );
    // freshness = max(content, index); the updated column itself is unchanged
    assert_eq!((get(KEEP).updated_ms, get(KEEP).freshness_ms), (2000, 5000));
    assert_eq!((get(ROOT).updated_ms, get(ROOT).freshness_ms), (2000, 2000));
    // a ghost has no content row: its only timestamp is the index one
    assert_eq!((get(GHOST).updated_ms, get(GHOST).freshness_ms), (0, 1000));
}

#[test]
fn refuse_and_full_mode_interplay() {
    // running + Refuse -> refused
    let fx = make_fixture();
    crate::set_zcode_running_override(Some(true));
    assert!(matches!(
        fx.store.execute_delete_with_policy(&[GHOST.to_string()], RunningPolicy::Refuse),
        Err(crate::Error::ZcodeRunning)
    ));
    // not running + Refuse -> full delete works
    crate::set_zcode_running_override(Some(false));
    assert!(fx
        .store
        .execute_delete_with_policy(&[GHOST.to_string()], RunningPolicy::Refuse)
        .is_ok());
    // not running + Limited behaves identically (policy only consulted while running)
    drop(fx); // release TEST_LOCK before the next fixture acquires it
    let fx2 = make_fixture();
    assert!(fx2
        .store
        .execute_delete_with_policy(
            &[GHOST.to_string()],
            RunningPolicy::Limited { idle_minutes: 60 }
        )
        .is_ok());
}

#[test]
fn cascade_follows_session_task_link_edges() {
    let fx = make_fixture();
    // sub-agent child registered only in session_task_link (parent_id NULL):
    // deleting its root must reach it through the link edge, not strand it
    const LINK_ONLY: &str = "sess_linkonly-0000-0000-0000-000000000005";
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    con.execute(
        "INSERT INTO session (id, parent_id, directory, title, time_created, time_updated) \
         VALUES (?1, NULL, 'D:\\proj\\demo', 'link-only', 1000, 2000)",
        [LINK_ONLY],
    )
    .unwrap();
    con.execute(
        "INSERT INTO session_task_link VALUES ('l2', ?1, ?2)",
        rusqlite::params![CHILD, LINK_ONLY],
    )
    .unwrap();
    con.close().unwrap();

    let plan = fx.store.plan_delete(&[ROOT.to_string()]).unwrap();
    assert!(plan.all_ids.iter().any(|id| id == LINK_ONLY));

    fx.store
        .execute_delete_with_policy(&[ROOT.to_string()], RunningPolicy::Refuse)
        .unwrap();
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    assert_eq!(count(&con, "SELECT COUNT(*) FROM session_task_link"), 0);
    assert_eq!(
        count(
            &con,
            "SELECT COUNT(*) FROM session WHERE id = 'sess_linkonly-0000-0000-0000-000000000005'"
        ),
        0
    );
}

/// Two places a deleted session used to stay referenced: the task-group view's
/// sort hints (keyed by [workspace, task_id] JSON in the live index, by the
/// bare id in demo data) and workflow activities that name the spawned child.
#[test]
fn cascade_reaches_view_sort_hints_and_activity_child_rows() {
    let fx = make_fixture();

    // the child on its own
    fx.store.execute_delete(&[CHILD.to_string()]).unwrap();
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    assert_eq!(
        count(&con, "SELECT COUNT(*) FROM workflow_activity WHERE id = 'wa-child'"),
        0,
        "the activity naming the deleted child must go"
    );
    assert_eq!(count(&con, "SELECT COUNT(*) FROM workflow_activity"), 1);
    con.close().unwrap();
    let con = Connection::open(fx.paths.tasks_db.clone()).unwrap();
    assert_eq!(count(&con, "SELECT COUNT(*) FROM task_group_view_node_orders"), 4);
    con.close().unwrap();

    // the root: its JSON-keyed hint, and its run's activity rows
    let r = fx.store.execute_delete(&[ROOT.to_string()]).unwrap();
    assert_eq!(
        r.index
            .iter()
            .find(|c| c.table == "task_group_view_node_orders")
            .map(|c| c.rows),
        Some(1)
    );
    let con = Connection::open(fx.paths.tasks_db.clone()).unwrap();
    assert_eq!(
        count(&con, "SELECT COUNT(*) FROM task_group_view_node_orders WHERE node_type = 'task'"),
        1,
        "KEEP's hint stays"
    );
    assert_eq!(
        count(&con, "SELECT COUNT(*) FROM task_group_view_node_orders"),
        3,
        "group / project nodes are not task nodes"
    );
    con.close().unwrap();
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    assert_eq!(count(&con, "SELECT COUNT(*) FROM workflow_activity"), 0);
    con.close().unwrap();
}

#[test]
fn cli_only_layout_without_tasks_index_can_list_and_delete() {
    let fx = make_fixture();
    std::fs::remove_file(&fx.paths.tasks_db).unwrap();
    let _ = std::fs::remove_file(crate::backup::sidecar(&fx.paths.tasks_db, "-wal"));
    let _ = std::fs::remove_file(crate::backup::sidecar(&fx.paths.tasks_db, "-shm"));

    let compat = crate::compat::check(&fx.paths);
    assert!(compat.ok, "missing index is a warning, not a blocker");
    let before = fx.store.list_sessions().unwrap();
    assert!(before.iter().any(|s| s.id == ROOT));

    let res = fx.store.execute_delete(&[ROOT.to_string()]).unwrap();
    assert!(res.integrity.passed, "integrity check passes for db.sqlite alone");
    assert!(!res.integrity.restored);
    assert_eq!(res.integrity.details.len(), 1);
    assert_eq!(res.integrity.details[0].db, "db.sqlite");
    assert!(
        res.warnings.iter().any(|w| w.contains("tasks index missing")),
        "expected warning about skipped index cleanup, got {:?}",
        res.warnings
    );

    let after = fx.store.list_sessions().unwrap();
    assert!(!after.iter().any(|s| s.id == ROOT));
    assert!(after.iter().any(|s| s.id == KEEP));
}

#[test]
fn list_sessions_with_skipped_reports_unparseable_rows() {
    let fx = make_fixture();
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    con.execute(
        "INSERT INTO session (id, parent_id, directory, title, time_created, time_updated) \
         VALUES (X'DEADBEEF', NULL, 'D:\\proj\\demo', 'corrupt-id', 1000, 2000)",
        [],
    )
    .unwrap();
    con.close().unwrap();

    let (sessions, skipped) = fx.store.list_sessions_with_skipped().unwrap();
    assert!(sessions.iter().any(|s| s.id == ROOT));
    assert_eq!(skipped.len(), 1, "the BLOB-id row must be reported: {skipped:?}");
    assert!(
        skipped[0].contains("rowid"),
        "expected rowid in skipped description: {}",
        skipped[0]
    );
}

/// The statistics of a deletion must say, per table, what the plan promised.
/// ZCode's schema hangs parts on messages (`ON DELETE CASCADE`) and the
/// bundled SQLite enforces foreign keys, so the `message` delete took the
/// parts along: the `part` step that ran after it found nothing left and
/// reported 0 - the largest table was missing from the result of every real
/// deletion although its rows were of course gone. Found by rehearsing a
/// deletion on a snapshot copy of a real data directory (2026-12-20); the
/// foreign keys in DB_SCHEMA reproduce it here.
#[test]
fn delete_result_counts_every_table_like_the_plan_did() {
    let fx = make_fixture();
    let con = crate::util::open_ro(&fx.paths.db_path).unwrap();
    let enforced: i64 = con
        .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
        .unwrap();
    con.close().unwrap();
    assert_eq!(
        enforced, 1,
        "the bundled SQLite must enforce foreign keys, or this test proves nothing"
    );

    let plan = fx.store.plan_delete(&[ROOT.to_string()]).unwrap();
    let planned_parts = plan.counts.iter().find(|c| c.table == "part").unwrap().rows;
    assert_eq!(
        planned_parts, 5,
        "ROOT and CHILD have five messages, one part each"
    );

    let res = fx.store.execute_delete(&[ROOT.to_string()]).unwrap();
    for c in &res.deleted {
        let planned = plan
            .counts
            .iter()
            .find(|p| p.table == c.table)
            .unwrap()
            .rows;
        assert_eq!(
            c.rows, planned,
            "{}: {} deleted, {} planned",
            c.table, c.rows, planned
        );
    }
    assert_eq!(
        res.deleted.iter().map(|c| c.rows).sum::<i64>(),
        plan.counts.iter().map(|c| c.rows).sum::<i64>()
    );
}

#[test]
fn compat_flags_session_task_link_shape() {
    let fx = make_fixture();
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    // a column a foreign key names cannot be dropped, so rebuild the table
    // the way a client that predates the column would have created it
    con.execute_batch(
        "DROP TABLE session_task_link;
         CREATE TABLE session_task_link (id TEXT PRIMARY KEY, parent_session_id TEXT);",
    )
    .unwrap();
    con.close().unwrap();
    let report = crate::compat::check(&fx.paths);
    assert!(!report.ok);
    assert!(
        report
            .problems
            .iter()
            .any(|p| p.contains("session_task_link"))
    );
}

/// The automation-reference check is a safety rule of limited mode: when it
/// cannot run, the answer must be "no", not "no automations".
#[test]
fn automation_reference_check_fails_closed() {
    let fx = make_fixture();
    crate::set_zcode_running_override(Some(true));
    // an enabled automation points at ROOT ...
    let con = Connection::open(fx.paths.tasks_db.clone()).unwrap();
    con.execute(
        "INSERT INTO automations (automation_id, target_task_id) VALUES ('a1', ?1)",
        [ROOT],
    )
    .unwrap();
    // ... but the column the check reads has drifted
    con.execute_batch("ALTER TABLE automations RENAME COLUMN target_task_id TO task;")
        .unwrap();
    con.close().unwrap();

    // the compatibility check blocks up front and names the table
    let report = compat::check(&fx.paths);
    assert!(!report.ok);
    assert!(
        report
            .problems
            .iter()
            .any(|p| p.contains("automations") && p.contains("target_task_id")),
        "{:?}",
        report.problems
    );
    // and the check itself reports an error rather than "nothing referenced"
    assert!(crate::store::automation_refs(&fx.paths).is_err());

    // either way nothing is deleted (ROOT is archived and idle, so only these
    // two gates stand between it and a delete while ZCode runs)
    let err = fx
        .store
        .execute_delete_with_policy(&[ROOT.to_string()], RunningPolicy::Limited { idle_minutes: 60 })
        .unwrap_err();
    assert!(matches!(err, crate::Error::Compat { .. }), "{err:?}");
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    assert_eq!(count(&con, "SELECT COUNT(*) FROM session"), 3);
    con.close().unwrap();
}

#[test]
fn process_probe_agrees_with_a_full_process_scan() {
    // the override is process-global and every fixture holds TEST_LOCK for
    // its lifetime, so this must own the lock while it clears the override
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    crate::set_zcode_running_override(None);
    let probe = crate::zcode_running();
    // reference: the full scan the probe replaced
    let reference = sysinfo::System::new_all()
        .map(|sys| {
            sys.processes().iter().any(|(pid, p)| {
                pid.as_u32() != std::process::id()
                    && p.name().to_string_lossy().to_lowercase().contains("zcode")
            })
        })
        .unwrap_or(true);
    crate::set_zcode_running_override(Some(false));
    assert_eq!(probe, reference);
}

