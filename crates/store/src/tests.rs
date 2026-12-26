use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use rainbow_types::{
    Auto, DB_FILENAME, Error, Kind, MemberRecord, MessageRole, ModelSource, ROOM_MAX_MEMBERS,
    RoomRecord, RunKind, RunRecord, RunStatus, SessionRow, TaskRecord, TaskStatus,
};

use super::*;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "rainbow-store-{}",
            rainbow_types::new_id().unwrap()
        )))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(id: &str) -> RunRecord {
    RunRecord {
        id: id.into(),
        kind: RunKind::Team,
        status: RunStatus::Queued,
        goal: "goal".into(),
        dir: "/work".into(),
        mode: None,
        auto: Auto::Safe,
        created_at: "2026-12-26T08:00:00Z".into(),
        updated_at: "2026-12-26T08:00:00Z".into(),
        finished_at: None,
        error: None,
        parallelism: 2,
        agree: 2,
        rounds: 8,
        timeout_sec: 30,
        parent_client: None,
        cancel_requested: false,
        room_id: None,
    }
}

fn room(id: &str, name: &str) -> RoomRecord {
    RoomRecord {
        id: id.into(),
        name: name.into(),
        topic: String::new(),
        dir: "/work".into(),
        auto: Auto::Safe,
        timeout_sec: 60,
        created_at: "2026-12-26T08:00:00Z".into(),
        updated_at: "2026-12-26T08:00:00Z".into(),
        closed_at: None,
    }
}

fn member(room_id: &str, name: &str, kind: Kind, seat: u32) -> MemberRecord {
    MemberRecord {
        room_id: room_id.into(),
        name: name.into(),
        kind,
        model: None,
        role: None,
        brief: String::new(),
        seat,
        session_id: None,
        seen_message: 0,
        joined_at: "2026-12-26T08:00:00Z".into(),
        left_at: None,
    }
}

fn said<'a>(room_id: &'a str, run_id: Option<&'a str>, text: &'a str) -> NewMessage<'a> {
    NewMessage {
        room_id,
        run_id,
        author: "you",
        role: MessageRole::Operator,
        kind: None,
        model: None,
        text,
        stats: None,
        tag: None,
    }
}

fn mode(path: impl AsRef<Path>) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// A `rainbow` process in the middle of a write while another one comes by. The test
/// below starts this test binary again for it; run with the others, it does nothing.
#[test]
fn another_process_holding_a_write() {
    let Some(dir) = std::env::var_os("RAINBOW_STORE_TEST_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir);
    let store = Store::open(&dir).unwrap();
    let conn = store.conn();
    conn.execute_batch("BEGIN IMMEDIATE; UPDATE runs SET goal='held' WHERE id='first';")
        .unwrap();
    fs::write(dir.join("holding"), "").unwrap();
    wait_for(&dir.join("visited"));
    conn.execute_batch("COMMIT").unwrap();
}

fn wait_for(marker: &Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !marker.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "{} never came",
            marker.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn a_process_at_work_is_not_taken_for_absent() {
    let temp = Scratch::new();
    Store::open(&temp.0)
        .unwrap()
        .insert_run(&run("first"))
        .unwrap();
    let mut holder = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::another_process_holding_a_write"])
        .env("RAINBOW_STORE_TEST_DIR", &temp.0)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    wait_for(&temp.0.join("holding"));
    // SQLite keeps its locks as POSIX locks, and a process loses those on a file the
    // moment it closes any descriptor of it. Had the holder opened the files next to
    // the database itself, it would look absent by now: this visit would reset the
    // shared-memory file, and the holder would die on its next step.
    let visitor = Store::open_readonly(&temp.0);
    fs::write(temp.0.join("visited"), "").unwrap();
    assert!(
        holder.wait().unwrap().success(),
        "the process that held the state open died"
    );
    assert_eq!(visitor.unwrap().get_run("first").unwrap().goal, "held");
    for file in ["state.sqlite-wal", "state.sqlite-shm"] {
        assert_eq!(mode(temp.0.join(file)), 0o600, "{file}");
    }
}

#[test]
fn state_is_private_and_round_trips() {
    let temp = Scratch::new();
    let store = Store::open(&temp.0).unwrap();
    assert_eq!(mode(&temp.0), 0o700);
    for file in [DB_FILENAME, "state.sqlite-wal", "state.sqlite-shm"] {
        let path = temp.0.join(file);
        if path.exists() {
            assert_eq!(mode(path), 0o600, "{file}");
        }
    }
    let r = run("run-a");
    store.insert_run(&r).unwrap();
    assert_eq!(store.get_run(&r.id).unwrap(), r);
    assert!(store.tasks(&r.id).unwrap().is_empty());
    let mut t = TaskRecord::new(&r.id, "task", "name", Kind::Codex);
    t.depends = vec!["a\"b".into(), "line\nnext".into()];
    t.prompt = "prompt".into();
    store.upsert_task(&t).unwrap();
    t.status = TaskStatus::Succeeded;
    t.model = Some("gpt-6.2-sol".into());
    t.model_used = Some("gpt-6.2-sol-2026".into());
    t.stats = Some("in 1 / out 2 tok".into());
    store.upsert_task(&t).unwrap();
    assert_eq!(store.tasks(&r.id).unwrap(), [t]);

    let first = store
        .append_event(&r.id, None, "log", "plain text")
        .unwrap();
    let second = store.append_event(&r.id, None, "done", "{}").unwrap();
    assert!(store.append_event(&r.id, None, "made_up", "{}").is_err());
    assert_eq!(
        store.events_after(&r.id, first.id, 999).unwrap(),
        std::slice::from_ref(&second)
    );
    assert_eq!(
        store.all_events_after(first.id, 500).unwrap(),
        std::slice::from_ref(&second)
    );
    assert_eq!(store.last_event_id().unwrap(), second.id);

    store.request_cancel(&r.id).unwrap();
    // A stale copy of the record must not take the cancel request back.
    store.update_run(&r).unwrap();
    assert!(store.cancel_requested(&r.id).unwrap());
    assert!(store.heartbeat(&r.id).unwrap());
    assert!(matches!(store.get_run("unknown"), Err(Error::NotFound(_))));
    assert!(matches!(store.tasks("unknown"), Err(Error::NotFound(_))));

    let readonly = Store::open_readonly(&temp.0).unwrap();
    assert!(readonly.cancel_requested(&r.id).unwrap());
    assert!(readonly.request_cancel(&r.id).is_err());
}

#[test]
fn runs_are_found_by_prefix_and_filtered() {
    let temp = Scratch::new();
    let store = Store::open(&temp.0).unwrap();
    for (id, kind, created) in [
        (
            "aaaa1111-0000-4000-8000-000000000001",
            RunKind::Ask,
            "2026-12-26T08:00:01Z",
        ),
        (
            "aaaa2222-0000-4000-8000-000000000002",
            RunKind::Team,
            "2026-12-26T08:00:02Z",
        ),
        (
            "bbbb3333-0000-4000-8000-000000000003",
            RunKind::Relay,
            "2026-12-26T08:00:03Z",
        ),
    ] {
        let mut r = run(id);
        r.kind = kind;
        r.created_at = created.into();
        if kind == RunKind::Relay {
            r.status = RunStatus::Succeeded;
        }
        store.insert_run(&r).unwrap();
    }
    assert_eq!(store.find_run("bbbb").unwrap().kind, RunKind::Relay);
    assert_eq!(store.find_run("AAAA2").unwrap().kind, RunKind::Team);
    assert!(matches!(store.find_run("aaaa"), Err(Error::Ambiguous(_))));
    assert!(matches!(store.find_run("bbb"), Err(Error::NotFound(_))));
    assert!(matches!(store.find_run("%%%%"), Err(Error::NotFound(_))));

    let ids = |filter: RunFilter| -> Vec<String> {
        store
            .list_runs(&filter)
            .unwrap()
            .into_iter()
            .map(|r| r.id[..4].to_owned())
            .collect()
    };
    assert_eq!(ids(RunFilter::default()), ["bbbb", "aaaa", "aaaa"]);
    assert_eq!(
        ids(RunFilter {
            active: true,
            limit: 1,
            ..RunFilter::default()
        }),
        ["aaaa"]
    );
    assert_eq!(
        ids(RunFilter {
            kind: Some(RunKind::Relay),
            status: Some(RunStatus::Succeeded),
            ..RunFilter::default()
        }),
        ["bbbb"]
    );
}

#[test]
fn runs_of_a_dead_process_are_closed() {
    let temp = Scratch::new();
    let store = Store::open(&temp.0).unwrap();
    let mut alive = run("alive");
    alive.status = RunStatus::Running;
    store.insert_run(&alive).unwrap();
    let mut dead = run("dead");
    dead.status = RunStatus::Running;
    store.insert_run(&dead).unwrap();
    let mut working = TaskRecord::new("dead", "a", "a", Kind::Claude);
    working.status = TaskStatus::Running;
    store.upsert_task(&working).unwrap();
    store
        .upsert_task(&TaskRecord::new("dead", "b", "b", Kind::Codex))
        .unwrap();
    store
        .conn()
        .execute("UPDATE runs SET heartbeat_at=1 WHERE id='dead'", [])
        .unwrap();

    assert_eq!(store.reap_stale().unwrap(), 1);
    assert_eq!(store.reap_stale().unwrap(), 0);
    let closed = store.get_run("dead").unwrap();
    assert_eq!(closed.status, RunStatus::Failed);
    assert!(closed.error.unwrap().starts_with("Interrupted"));
    assert!(closed.finished_at.is_some());
    let statuses: Vec<TaskStatus> = store
        .tasks("dead")
        .unwrap()
        .iter()
        .map(|t| t.status)
        .collect();
    assert_eq!(statuses, [TaskStatus::Failed, TaskStatus::Skipped]);
    let kinds: Vec<String> = store
        .events_after("dead", 0, 10)
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert_eq!(kinds, ["run_status", "done"]);
    assert_eq!(store.get_run("alive").unwrap().status, RunStatus::Running);
}

#[test]
fn session_provenance_is_kept() {
    let temp = Scratch::new();
    let store = Store::open(&temp.0).unwrap();
    let mut row = SessionRow {
        kind: Kind::Codex,
        dir: "/work".into(),
        session_id: "one".into(),
        updated_at: "first".into(),
    };
    store.put_session(&row).unwrap();
    store.put_origin(&row).unwrap();
    row.session_id = "two".into();
    store.put_session(&row).unwrap();
    store.put_origin(&row).unwrap();
    assert_eq!(
        store.get_session(Kind::Codex, "/work").unwrap().as_deref(),
        Some("two")
    );
    assert_eq!(store.get_session(Kind::Claude, "/work").unwrap(), None);
    assert!(store.has_origin(Kind::Codex, "/work", "one").unwrap());
    assert!(store.has_origin(Kind::Codex, "/work", "two").unwrap());
    assert!(!store.has_origin(Kind::Codex, "/elsewhere", "one").unwrap());
}

#[test]
fn links_are_followed_above_the_state_directory_only() {
    let temp = Scratch::new();
    let real = temp.0.join("real");
    fs::create_dir_all(&real).unwrap();
    let link = temp.0.join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let state = link.join("rainbow");
    Store::open(&state)
        .unwrap()
        .insert_run(&run("one"))
        .unwrap();
    assert!(Store::open_readonly(&state).unwrap().get_run("one").is_ok());
    assert!(Store::open(&link).is_err());
    assert!(Store::open_readonly(&link).is_err());

    let planted = temp.0.join("planted");
    fs::create_dir_all(&planted).unwrap();
    let target = temp.0.join("elsewhere.sqlite");
    fs::write(&target, b"").unwrap();
    std::os::unix::fs::symlink(&target, planted.join(DB_FILENAME)).unwrap();
    assert!(Store::open(&planted).is_err());
    assert!(Store::open_readonly(&planted).is_err());
}

#[test]
fn absent_state_and_risky_places() {
    let temp = Scratch::new();
    assert!(matches!(
        Store::open_readonly(&temp.0),
        Err(Error::NotFound(_))
    ));
    assert!(!temp.0.exists());
    assert!(Store::open(Path::new("/")).is_err());
    assert!(Store::open(Path::new("relative/state")).is_err());
}

/// The tables of rAInbow 0.2, with a run and a task as that version wrote them.
const SCHEMA_1: &str = "
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE runs (id TEXT PRIMARY KEY, kind TEXT NOT NULL, status TEXT NOT NULL,
  goal TEXT NOT NULL, dir TEXT NOT NULL, mode TEXT, auto TEXT NOT NULL, created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL, finished_at TEXT, error TEXT, parallelism INTEGER NOT NULL,
  agree INTEGER NOT NULL, rounds INTEGER NOT NULL, timeout_sec INTEGER NOT NULL,
  parent_client TEXT, cancel_requested INTEGER NOT NULL DEFAULT 0);
CREATE TABLE tasks (id TEXT NOT NULL, run_id TEXT NOT NULL REFERENCES runs(id),
  name TEXT NOT NULL, kind TEXT NOT NULL, status TEXT NOT NULL, depends_json TEXT NOT NULL,
  prompt TEXT NOT NULL, model TEXT, session_id TEXT, worktree TEXT, exit_code INTEGER,
  started_at TEXT, finished_at TEXT, error TEXT, text TEXT, PRIMARY KEY (run_id, id));
CREATE TABLE events (id INTEGER PRIMARY KEY AUTOINCREMENT, run_id TEXT NOT NULL REFERENCES runs(id),
  task_id TEXT, ts TEXT NOT NULL, kind TEXT NOT NULL, payload_json TEXT NOT NULL);
CREATE INDEX events_run_idx ON events(run_id, id);
CREATE TABLE sessions (kind TEXT NOT NULL, dir TEXT NOT NULL, session_id TEXT NOT NULL,
  updated_at TEXT NOT NULL, PRIMARY KEY (kind, dir));
CREATE TABLE session_origins (kind TEXT NOT NULL, dir TEXT NOT NULL, session_id TEXT NOT NULL,
  created_at TEXT NOT NULL, PRIMARY KEY (kind, dir, session_id));
INSERT INTO meta VALUES ('schema','1');
INSERT INTO runs VALUES ('old','relay','succeeded','goal','/work','pair','safe','2026-01-01T00:00:00Z',
  '2026-01-01T00:00:01Z','2026-01-01T00:00:01Z',NULL,2,2,8,900,'claude',0);
INSERT INTO runs VALUES ('lost','team','running','goal','/work',NULL,'safe','2026-01-01T00:00:00Z',
  '2026-01-01T00:00:01Z',NULL,NULL,2,2,8,900,NULL,0);
INSERT INTO tasks VALUES ('t','old','Codex','codex','succeeded','[\"a\"]','prompt','gpt-5',NULL,NULL,0,
  NULL,NULL,NULL,'reply');
";

fn write_schema_1(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    let conn = rusqlite::Connection::open(dir.join(DB_FILENAME)).unwrap();
    conn.execute_batch(SCHEMA_1).unwrap();
}

#[test]
fn state_from_0_2_is_upgraded() {
    for readonly in [false, true] {
        let temp = Scratch::new();
        write_schema_1(&temp.0);
        let store = if readonly {
            Store::open_readonly(&temp.0).unwrap()
        } else {
            Store::open(&temp.0).unwrap()
        };
        let old = store.get_run("old").unwrap();
        assert_eq!(
            (old.kind, old.parent_client),
            (RunKind::Relay, Some(Kind::Claude))
        );
        assert_eq!(old.room_id, None);
        let tasks = store.tasks("old").unwrap();
        assert_eq!(tasks[0].depends, ["a"]);
        assert_eq!(tasks[0].text.as_deref(), Some("reply"));
        assert_eq!(
            (tasks[0].model_used.clone(), tasks[0].stats.clone()),
            (None, None)
        );
        // A run that 0.2 left "running" has no owner any more.
        assert_eq!(store.get_run("lost").unwrap().status, RunStatus::Failed);
        assert!(store.list_rooms(true).unwrap().is_empty());
        assert_eq!(mode(temp.0.join(DB_FILENAME)), 0o600);
        drop(store);
        // Opening again changes nothing.
        assert!(Store::open(&temp.0).unwrap().get_run("old").is_ok());
    }
}

#[test]
fn newer_state_is_refused() {
    let temp = Scratch::new();
    drop(Store::open(&temp.0).unwrap());
    rusqlite::Connection::open(temp.0.join(DB_FILENAME))
        .unwrap()
        .execute("UPDATE meta SET value='99' WHERE key='schema'", [])
        .unwrap();
    for result in [Store::open(&temp.0), Store::open_readonly(&temp.0)] {
        match result {
            Err(Error::Io(message)) => assert!(message.contains("schema 99"), "{message}"),
            _ => panic!("a newer schema must be refused"),
        }
    }
}

#[test]
fn rooms_seat_members_and_keep_a_transcript() {
    let temp = Scratch::new();
    let store = Store::open(&temp.0).unwrap();
    let before = store.revision().unwrap();
    store
        .create_room(
            &room("11110000-0000-4000-8000-000000000000", "lab"),
            &[
                member(
                    "11110000-0000-4000-8000-000000000000",
                    "Claude",
                    Kind::Claude,
                    0,
                ),
                member(
                    "11110000-0000-4000-8000-000000000000",
                    "Codex",
                    Kind::Codex,
                    1,
                ),
            ],
        )
        .unwrap();
    assert!(store.revision().unwrap() > before);
    assert!(matches!(
        store.create_room(&room("2222", "LAB"), &[]),
        Err(Error::Exists(_))
    ));
    let lab = store.find_room("Lab").unwrap();
    assert_eq!(store.find_room("1111").unwrap(), lab);
    assert_eq!(store.find_room(&lab.id).unwrap(), lab);
    assert!(matches!(store.find_room("nope"), Err(Error::NotFound(_))));

    // The lowest free seat is taken, and a name is unique whatever its case.
    assert!(matches!(
        store.add_member(&member(&lab.id, "codex", Kind::Grok, 0)),
        Err(Error::Exists(_))
    ));
    store.remove_member(&lab.id, "Claude").unwrap();
    assert!(matches!(
        store.remove_member(&lab.id, "Claude"),
        Err(Error::NotFound(_))
    ));
    let grok = store
        .add_member(&member(&lab.id, "Grok", Kind::Grok, 9))
        .unwrap();
    assert_eq!(grok.seat, 0);
    store
        .set_member_progress(&lab.id, "Codex", Some("thread"), 7)
        .unwrap();
    store
        .set_member_model(&lab.id, "Codex", Some("gpt-6.2-sol"))
        .unwrap();
    store.set_member_brief(&lab.id, "Codex", "review").unwrap();
    store.remove_member(&lab.id, "Codex").unwrap();
    // Coming back as the same CLI keeps the session; as another CLI it starts over.
    let back = store
        .add_member(&member(&lab.id, "Codex", Kind::Codex, 0))
        .unwrap();
    assert_eq!(
        (back.seat, back.session_id.as_deref(), back.seen_message),
        (1, Some("thread"), 7)
    );
    store.remove_member(&lab.id, "Codex").unwrap();
    let other = store
        .add_member(&member(&lab.id, "Codex", Kind::Opencode, 0))
        .unwrap();
    assert_eq!((other.session_id, other.seen_message), (None, 0));
    let names = |include_left| -> Vec<String> {
        store
            .members(&lab.id, include_left)
            .unwrap()
            .into_iter()
            .map(|m| m.name)
            .collect()
    };
    assert_eq!(names(false), ["Grok", "Codex"]);
    assert_eq!(names(true), ["Grok", "Codex", "Claude"]);
    for n in 2..ROOM_MAX_MEMBERS {
        store
            .add_member(&member(&lab.id, &format!("extra{n}"), Kind::Claude, 0))
            .unwrap();
    }
    assert!(matches!(
        store.add_member(&member(&lab.id, "one-too-many", Kind::Claude, 0)),
        Err(Error::Usage(_))
    ));

    let mut first = run("run-1");
    first.kind = RunKind::Room;
    first.status = RunStatus::Running;
    first.room_id = Some(lab.id.clone());
    let task = TaskRecord::new("run-1", "turn-1", "Grok", Kind::Grok);
    let opening = store
        .begin_room_run(&first, &[task], &said(&lab.id, Some("run-1"), "hello"))
        .unwrap();
    assert_eq!(store.tasks("run-1").unwrap().len(), 1);
    assert_eq!(store.room_active_run(&lab.id).unwrap().unwrap().id, "run-1");
    let mut second = run("run-2");
    second.status = RunStatus::Running;
    second.room_id = Some(lab.id.clone());
    assert!(matches!(
        store.begin_room_run(&second, &[], &said(&lab.id, Some("run-2"), "again")),
        Err(Error::Busy(_))
    ));
    assert!(matches!(store.delete_room(&lab.id), Err(Error::Busy(_))));
    assert!(matches!(store.get_run("run-2"), Err(Error::NotFound(_))));

    let reply = store
        .post_message(&NewMessage {
            author: "Grok",
            role: MessageRole::Agent,
            kind: Some(Kind::Grok),
            model: Some("grok-4.7"),
            text: "hi",
            stats: Some("in 1 / out 1 tok"),
            ..said(&lab.id, Some("run-1"), "")
        })
        .unwrap();
    assert_eq!(
        store.messages_after(&lab.id, opening.id, 10).unwrap(),
        std::slice::from_ref(&reply)
    );
    assert_eq!(store.last_messages(&lab.id, 0, 1).unwrap(), [reply]);
    assert_eq!(store.message_count(&lab.id).unwrap(), 2);

    // A room whose run stopped reporting is free again.
    store
        .conn()
        .execute("UPDATE runs SET heartbeat_at=1 WHERE id='run-1'", [])
        .unwrap();
    store
        .begin_room_run(&second, &[], &said(&lab.id, Some("run-2"), "again"))
        .unwrap();
    assert_eq!(store.get_run("run-1").unwrap().status, RunStatus::Failed);
    second.status = RunStatus::Succeeded;
    store.update_run(&second).unwrap();
    assert_eq!(store.room_active_run(&lab.id).unwrap(), None);
    assert_eq!(
        store
            .list_runs(&RunFilter {
                room_id: Some(lab.id.clone()),
                ..RunFilter::default()
            })
            .unwrap()
            .len(),
        2
    );

    store.set_room_closed(&lab.id, true).unwrap();
    assert!(store.list_rooms(false).unwrap().is_empty());
    assert_eq!(store.list_rooms(true).unwrap().len(), 1);
    let mut third = run("run-3");
    third.room_id = Some(lab.id.clone());
    assert!(matches!(
        store.begin_room_run(&third, &[], &said(&lab.id, Some("run-3"), "closed")),
        Err(Error::RoomClosed(_))
    ));
    assert!(matches!(
        store.add_member(&member(&lab.id, "late", Kind::Claude, 0)),
        Err(Error::RoomClosed(_))
    ));
    store.set_room_closed(&lab.id, false).unwrap();
    store.delete_room(&lab.id).unwrap();
    assert!(matches!(store.find_room("lab"), Err(Error::NotFound(_))));
    assert!(store.get_run("run-1").is_ok());
}

#[test]
fn model_catalog() {
    let temp = Scratch::new();
    let store = Store::open(&temp.0).unwrap();
    assert_eq!(store.catalog().unwrap().choose(Kind::Codex, None), None);
    store
        .set_default_model(Kind::Codex, Some("gpt-6.2-sol"))
        .unwrap();
    store
        .note_model_use(Kind::Claude, None, Some("claude-opus-5-5"))
        .unwrap();
    store
        .note_model_use(Kind::Claude, Some("sonnet"), Some("claude-sonnet-5"))
        .unwrap();
    store
        .note_model_use(Kind::Claude, Some("sonnet"), None)
        .unwrap();
    let revision = store.revision().unwrap();
    store
        .note_model_use(Kind::Claude, Some("sonnet"), Some("claude-sonnet-5"))
        .unwrap();
    store
        .note_model_use(Kind::Claude, None, Some("claude-opus-5-5"))
        .unwrap();
    assert_eq!(
        store.revision().unwrap(),
        revision,
        "nothing new was learned"
    );

    store
        .put_discovered(
            Kind::Agy,
            &[
                (
                    "gemini-4-neon-high".into(),
                    Some("Gemini Neon (High)".into()),
                ),
                ("gemini-4-flash".into(), None),
            ],
        )
        .unwrap();
    store
        .note_model_use(Kind::Agy, Some("gemini-4-flash"), None)
        .unwrap();
    store
        .add_model(
            Kind::Agy,
            "claude-opus-5-5-high",
            Some("Claude Opus 5.5 (High)"),
        )
        .unwrap();
    // The CLI stops listing both Gemini models: the unused one goes, the used one stays.
    store
        .put_discovered(Kind::Agy, &[("claude-opus-5-5-high".into(), None)])
        .unwrap();

    let catalog = store.catalog().unwrap();
    assert_eq!(
        catalog.choose(Kind::Codex, None).as_deref(),
        Some("gpt-6.2-sol")
    );
    assert_eq!(
        catalog.title(Kind::Codex, Some("gpt-6.2-sol")),
        "Codex (ChatGPT, GPT-6.2 Sol)"
    );
    assert_eq!(catalog.title(Kind::Claude, None), "Claude (Opus 5.5)");
    assert_eq!(
        catalog.title(Kind::Claude, Some("sonnet")),
        "Claude (Sonnet 5)"
    );
    let agy: Vec<(&str, ModelSource, Option<&str>)> = catalog
        .models(Kind::Agy)
        .map(|m| (m.model.as_str(), m.source, m.label.as_deref()))
        .collect();
    assert_eq!(
        agy,
        [
            ("gemini-4-flash", ModelSource::Used, None),
            (
                "claude-opus-5-5-high",
                ModelSource::Added,
                Some("Claude Opus 5.5 (High)")
            ),
        ]
    );
    store.remove_model(Kind::Agy, "gemini-4-flash").unwrap();
    assert!(matches!(
        store.remove_model(Kind::Agy, "gemini-4-flash"),
        Err(Error::NotFound(_))
    ));
    store.set_default_model(Kind::Codex, None).unwrap();
    assert_eq!(store.catalog().unwrap().choose(Kind::Codex, None), None);
}
