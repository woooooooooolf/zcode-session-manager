//! Unit tests on throwaway fake databases. Never touch real ZCode data.

use crate::backup;
use crate::compat;
use crate::integrity;
use crate::paths::Paths;
use crate::store::{RunningPolicy, Store};
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_dir() -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let d = std::env::temp_dir().join(format!("zsm-core-test-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

const DB_SCHEMA: &str = "
CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT,
    task_type TEXT DEFAULT 'interactive', time_created INTEGER, time_updated INTEGER);
CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, sequence INTEGER, data TEXT);
CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, sequence INTEGER, data TEXT);
CREATE TABLE session_entry (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, data TEXT);
CREATE TABLE session_input (id TEXT PRIMARY KEY, session_id TEXT, kind TEXT);
CREATE TABLE session_target (session_id TEXT, target_id TEXT);
CREATE TABLE todo (session_id TEXT, content TEXT);
CREATE TABLE tool_usage (id TEXT PRIMARY KEY, session_id TEXT, tool_name TEXT);
CREATE TABLE turn_usage (session_id TEXT, turn_id TEXT, output_tokens INTEGER);
CREATE TABLE model_usage (id TEXT PRIMARY KEY, session_id TEXT, model_id TEXT, input_tokens INTEGER, output_tokens INTEGER);
CREATE TABLE input_history (id TEXT PRIMARY KEY, project_id TEXT, session_id TEXT, text TEXT);
CREATE TABLE session_task_link (id TEXT PRIMARY KEY, parent_session_id TEXT, child_session_id TEXT);
CREATE TABLE workflow_run (id TEXT PRIMARY KEY, parent_session_id TEXT);
CREATE TABLE workflow_event (id TEXT PRIMARY KEY, run_id TEXT);
CREATE TABLE workflow_activity (id TEXT PRIMARY KEY, run_id TEXT);
CREATE TABLE dwf_run (id TEXT PRIMARY KEY, parent_session_id TEXT);
CREATE TABLE dwf_node (id INTEGER PRIMARY KEY, run_id TEXT);
CREATE TABLE dwf_event (id INTEGER PRIMARY KEY, run_id TEXT);
CREATE TABLE dwf_actor (id INTEGER PRIMARY KEY, run_id TEXT, session_id TEXT);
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
";

const ROOT: &str = "sess_root0000-0000-0000-000000000001";
const CHILD: &str = "sess_child000-0000-0000-000000000002";
const KEEP: &str = "sess_keep0000-0000-0000-000000000003";
const GHOST: &str = "sess_ghost00-0000-0000-000000000004";

/// The running-override hook is a process-global; tests that set different
/// values must not run concurrently.
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Fixture {
    #[allow(dead_code)]
    root: PathBuf,
    paths: Paths,
    store: Store,
    _guard: std::sync::MutexGuard<'static, ()>,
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
    con.execute("INSERT INTO workflow_activity VALUES ('wa1', 'wr1')", []).unwrap();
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
        root,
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

#[test]
fn compat_check_passes_on_valid_layout_and_fails_on_drift() {
    let fx = make_fixture();
    let report = compat::check(&fx.paths);
    assert!(report.ok, "problems: {:?}", report.problems);
    assert!(report.db_present);
    assert!(report.tasks_present);

    // schema drift: drop a required column
    let broken = temp_dir();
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

#[test]
fn compat_flags_session_task_link_shape() {
    let fx = make_fixture();
    let con = Connection::open(fx.paths.db_path.clone()).unwrap();
    con.execute_batch("ALTER TABLE session_task_link DROP COLUMN child_session_id;")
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

