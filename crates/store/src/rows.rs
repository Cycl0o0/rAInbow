//! Column lists and row readers. Queries name their columns, so the order here is the
//! only one that matters, whatever order a database created or upgraded them in.
use rainbow_types::{
    Auto, EventRecord, Kind, MemberRecord, MessageRecord, MessageRole, ModelRow, ModelSource,
    RelayMode, RoomRecord, RunKind, RunRecord, RunStatus, Tag, TaskRecord, TaskStatus,
};
use rusqlite::Row;
use rusqlite::types::Type;

pub(crate) const RUN: &str = "id,kind,status,goal,dir,mode,auto,created_at,updated_at,\
finished_at,error,parallelism,agree,rounds,timeout_sec,parent_client,cancel_requested,room_id";
pub(crate) const TASK: &str = "id,run_id,name,kind,status,depends_json,prompt,model,\
model_used,session_id,worktree,exit_code,started_at,finished_at,error,text,stats";
pub(crate) const EVENT: &str = "id,run_id,task_id,ts,kind,payload_json";
pub(crate) const ROOM: &str = "id,name,topic,dir,auto,timeout_sec,created_at,updated_at,closed_at";
pub(crate) const MEMBER: &str =
    "room_id,name,kind,model,role,brief,seat,session_id,seen_message,joined_at,left_at";
pub(crate) const MESSAGE: &str = "id,room_id,run_id,author,role,kind,model,text,stats,tag,ts";
pub(crate) const MODEL: &str = "kind,model,label,resolved,source,used_at";

fn invalid(index: usize, kind: Type) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        index,
        kind,
        Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unexpected value in a state record",
        )),
    )
}

fn named<T>(r: &Row<'_>, index: usize, parse: fn(&str) -> Option<T>) -> rusqlite::Result<T> {
    let text: String = r.get(index)?;
    parse(&text).ok_or_else(|| invalid(index, Type::Text))
}

fn named_opt<T>(
    r: &Row<'_>,
    index: usize,
    parse: fn(&str) -> Option<T>,
) -> rusqlite::Result<Option<T>> {
    let text: Option<String> = r.get(index)?;
    text.map(|text| parse(&text).ok_or_else(|| invalid(index, Type::Text)))
        .transpose()
}

fn seconds(r: &Row<'_>, index: usize) -> rusqlite::Result<u64> {
    u64::try_from(r.get::<_, i64>(index)?).map_err(|_| invalid(index, Type::Integer))
}

pub(crate) fn run(r: &Row<'_>) -> rusqlite::Result<RunRecord> {
    Ok(RunRecord {
        id: r.get(0)?,
        kind: named(r, 1, RunKind::parse)?,
        status: named(r, 2, RunStatus::parse)?,
        goal: r.get(3)?,
        dir: r.get(4)?,
        mode: named_opt(r, 5, RelayMode::parse)?,
        auto: named(r, 6, Auto::parse)?,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
        finished_at: r.get(9)?,
        error: r.get(10)?,
        parallelism: r.get(11)?,
        agree: r.get(12)?,
        rounds: r.get(13)?,
        timeout_sec: seconds(r, 14)?,
        parent_client: named_opt(r, 15, Kind::parse)?,
        cancel_requested: r.get(16)?,
        room_id: r.get(17)?,
    })
}

pub(crate) fn task(r: &Row<'_>) -> rusqlite::Result<TaskRecord> {
    let depends: String = r.get(5)?;
    Ok(TaskRecord {
        id: r.get(0)?,
        run_id: r.get(1)?,
        name: r.get(2)?,
        kind: named(r, 3, Kind::parse)?,
        status: named(r, 4, TaskStatus::parse)?,
        depends: serde_json::from_str(&depends).map_err(|_| invalid(5, Type::Text))?,
        prompt: r.get(6)?,
        model: r.get(7)?,
        model_used: r.get(8)?,
        session_id: r.get(9)?,
        worktree: r.get(10)?,
        exit_code: r.get(11)?,
        started_at: r.get(12)?,
        finished_at: r.get(13)?,
        error: r.get(14)?,
        text: r.get(15)?,
        stats: r.get(16)?,
    })
}

pub(crate) fn event(r: &Row<'_>) -> rusqlite::Result<EventRecord> {
    Ok(EventRecord {
        id: r.get(0)?,
        run_id: r.get(1)?,
        task_id: r.get(2)?,
        ts: r.get(3)?,
        kind: r.get(4)?,
        payload_json: r.get(5)?,
    })
}

pub(crate) fn room(r: &Row<'_>) -> rusqlite::Result<RoomRecord> {
    Ok(RoomRecord {
        id: r.get(0)?,
        name: r.get(1)?,
        topic: r.get(2)?,
        dir: r.get(3)?,
        auto: named(r, 4, Auto::parse)?,
        timeout_sec: seconds(r, 5)?,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
        closed_at: r.get(8)?,
    })
}

pub(crate) fn member(r: &Row<'_>) -> rusqlite::Result<MemberRecord> {
    Ok(MemberRecord {
        room_id: r.get(0)?,
        name: r.get(1)?,
        kind: named(r, 2, Kind::parse)?,
        model: r.get(3)?,
        role: r.get(4)?,
        brief: r.get(5)?,
        seat: r.get(6)?,
        session_id: r.get(7)?,
        seen_message: r.get(8)?,
        joined_at: r.get(9)?,
        left_at: r.get(10)?,
    })
}

pub(crate) fn message(r: &Row<'_>) -> rusqlite::Result<MessageRecord> {
    Ok(MessageRecord {
        id: r.get(0)?,
        room_id: r.get(1)?,
        run_id: r.get(2)?,
        author: r.get(3)?,
        role: named(r, 4, MessageRole::parse)?,
        kind: named_opt(r, 5, Kind::parse)?,
        model: r.get(6)?,
        text: r.get(7)?,
        stats: r.get(8)?,
        tag: named_opt(r, 9, Tag::parse)?,
        ts: r.get(10)?,
    })
}

pub(crate) fn model(r: &Row<'_>) -> rusqlite::Result<ModelRow> {
    Ok(ModelRow {
        kind: named(r, 0, Kind::parse)?,
        model: r.get(1)?,
        label: r.get(2)?,
        resolved: r.get(3)?,
        source: named(r, 4, ModelSource::parse)?,
        used_at: r.get(5)?,
    })
}
