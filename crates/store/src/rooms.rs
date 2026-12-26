use rainbow_types::{
    Error, Kind, MemberRecord, MessageRecord, MessageRole, ROOM_MAX_MEMBERS, Result, RoomRecord,
    RunRecord, Tag, TaskRecord, now,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::runs::{insert_run, query_all, reap_stale, upsert_task};
use crate::{Store, bump_revision, db, id_prefix_pattern, rows};

/// A message about to be added to a room's transcript.
#[derive(Clone, Copy, Debug)]
pub struct NewMessage<'a> {
    pub room_id: &'a str,
    pub run_id: Option<&'a str>,
    pub author: &'a str,
    pub role: MessageRole,
    pub kind: Option<Kind>,
    pub model: Option<&'a str>,
    pub text: &'a str,
    pub stats: Option<&'a str>,
    pub tag: Option<Tag>,
}

fn timeout(room: &RoomRecord) -> Result<i64> {
    i64::try_from(room.timeout_sec).map_err(|_| Error::Usage("Timeout is too large".into()))
}

fn get_room(conn: &Connection, id: &str) -> Result<RoomRecord> {
    conn.query_row(
        &format!("SELECT {} FROM rooms WHERE id=?1", rows::ROOM),
        [id],
        rows::room,
    )
    .optional()
    .map_err(db)?
    .ok_or_else(|| Error::not_found(format!("Room {id}")))
}

fn touch(conn: &Connection, room_id: &str) -> Result<()> {
    conn.execute(
        "UPDATE rooms SET updated_at=?2 WHERE id=?1",
        params![room_id, now()],
    )
    .map_err(db)?;
    bump_revision(conn)
}

fn insert_member(conn: &Connection, m: &MemberRecord) -> Result<()> {
    conn.execute(
        &format!(
            "INSERT INTO room_members({}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
             ON CONFLICT(room_id,name) DO UPDATE SET name=excluded.name,kind=excluded.kind,
             model=excluded.model,role=excluded.role,brief=excluded.brief,seat=excluded.seat,
             session_id=excluded.session_id,seen_message=excluded.seen_message,
             joined_at=excluded.joined_at,left_at=excluded.left_at",
            rows::MEMBER
        ),
        params![
            m.room_id,
            m.name,
            m.kind.as_str(),
            m.model,
            m.role,
            m.brief,
            m.seat,
            m.session_id,
            m.seen_message,
            m.joined_at,
            m.left_at,
        ],
    )
    .map_err(db)?;
    Ok(())
}

fn insert_message(conn: &Connection, m: &NewMessage<'_>) -> Result<MessageRecord> {
    conn.query_row(
        &format!(
            "INSERT INTO room_messages(room_id,run_id,author,role,kind,model,text,stats,tag,ts)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) RETURNING {}",
            rows::MESSAGE
        ),
        params![
            m.room_id,
            m.run_id,
            m.author,
            m.role.as_str(),
            m.kind.map(|k| k.as_str()),
            m.model,
            m.text,
            m.stats,
            m.tag.map(|tag| tag.as_str()),
            now(),
        ],
        rows::message,
    )
    .map_err(db)
}

fn members(conn: &Connection, room_id: &str, include_left: bool) -> Result<Vec<MemberRecord>> {
    let filter = if include_left {
        ""
    } else {
        " AND left_at IS NULL"
    };
    query_all(
        conn,
        &format!(
            "SELECT {} FROM room_members WHERE room_id=?1{filter} ORDER BY left_at IS NOT NULL, seat, joined_at",
            rows::MEMBER
        ),
        [room_id],
        rows::member,
    )
}

fn active_run(conn: &Connection, room_id: &str) -> Result<Option<RunRecord>> {
    conn.query_row(
        &format!(
            "SELECT {} FROM runs WHERE room_id=?1 AND status IN ('queued','running')
             ORDER BY created_at DESC LIMIT 1",
            rows::RUN
        ),
        [room_id],
        rows::run,
    )
    .optional()
    .map_err(db)
}

fn update_member(
    conn: &Connection,
    room_id: &str,
    name: &str,
    set: &str,
    value: &dyn rusqlite::ToSql,
) -> Result<()> {
    let changed = conn
        .execute(
            &format!(
                "UPDATE room_members SET {set}=?3 WHERE room_id=?1 AND name=?2 AND left_at IS NULL"
            ),
            params![room_id, name, value],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(Error::not_found(format!("Member {name}")));
    }
    touch(conn, room_id)
}

impl Store {
    /// Create a room with its first members. Seats follow the order given.
    pub fn create_room(&self, room: &RoomRecord, members: &[MemberRecord]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        let taken: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM rooms WHERE name=?1)",
                [&room.name],
                |r| r.get(0),
            )
            .map_err(db)?;
        if taken {
            return Err(Error::Exists(format!("Room {}", room.name)));
        }
        tx.execute(
            &format!(
                "INSERT INTO rooms({}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                rows::ROOM
            ),
            params![
                room.id,
                room.name,
                room.topic,
                room.dir,
                room.auto.as_str(),
                timeout(room)?,
                room.created_at,
                room.updated_at,
                room.closed_at,
            ],
        )
        .map_err(db)?;
        for member in members {
            insert_member(&tx, member)?;
        }
        bump_revision(&tx)?;
        tx.commit().map_err(db)
    }

    pub fn get_room(&self, id: &str) -> Result<RoomRecord> {
        get_room(&self.conn(), id)
    }

    /// Look a room up by name, by ID, or by the first characters of its ID.
    pub fn find_room(&self, key: &str) -> Result<RoomRecord> {
        let conn = self.conn();
        let by = |column: &str, value: &str| -> Result<Vec<RoomRecord>> {
            query_all(
                &conn,
                &format!("SELECT {} FROM rooms WHERE {column} ?1 LIMIT 2", rows::ROOM),
                [value],
                rows::room,
            )
        };
        let mut found = by("name =", key)?;
        if found.is_empty() {
            found = by("id =", key)?;
        }
        if found.is_empty()
            && let Some(pattern) = id_prefix_pattern(key)
        {
            found = by("id LIKE", &pattern)?;
        }
        match found.len() {
            0 => Err(Error::not_found(format!("Room {key}"))),
            1 => Ok(found.remove(0)),
            _ => Err(Error::Ambiguous(format!("room ID {key}"))),
        }
    }

    /// Rooms, the most recently active first.
    pub fn list_rooms(&self, include_closed: bool) -> Result<Vec<RoomRecord>> {
        let filter = if include_closed {
            ""
        } else {
            " WHERE closed_at IS NULL"
        };
        query_all(
            &self.conn(),
            &format!(
                "SELECT {} FROM rooms{filter} ORDER BY updated_at DESC, rowid DESC",
                rows::ROOM
            ),
            [],
            rows::room,
        )
    }

    pub fn set_room_closed(&self, id: &str, closed: bool) -> Result<()> {
        let conn = self.conn();
        get_room(&conn, id)?;
        conn.execute(
            "UPDATE rooms SET closed_at=?2 WHERE id=?1",
            params![id, closed.then(now)],
        )
        .map_err(db)?;
        touch(&conn, id)
    }

    pub fn set_room_topic(&self, id: &str, topic: &str) -> Result<()> {
        let conn = self.conn();
        get_room(&conn, id)?;
        conn.execute("UPDATE rooms SET topic=?2 WHERE id=?1", params![id, topic])
            .map_err(db)?;
        touch(&conn, id)
    }

    /// Delete a room with its members and transcript. Its runs stay in the run list.
    pub fn delete_room(&self, id: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        let room = get_room(&tx, id)?;
        reap_stale(&tx)?;
        if active_run(&tx, id)?.is_some() {
            return Err(Error::Busy(format!(
                "room {} has agents at work",
                room.name
            )));
        }
        for table in ["room_messages", "room_members"] {
            tx.execute(&format!("DELETE FROM {table} WHERE room_id=?1"), [id])
                .map_err(db)?;
        }
        tx.execute("DELETE FROM rooms WHERE id=?1", [id])
            .map_err(db)?;
        bump_revision(&tx)?;
        tx.commit().map_err(db)
    }

    /// Members in seat order. Those who left come last, when asked for.
    pub fn members(&self, room_id: &str, include_left: bool) -> Result<Vec<MemberRecord>> {
        members(&self.conn(), room_id, include_left)
    }

    /// Seat a member at the lowest free seat. A member who left and comes back under the
    /// same name keeps their session when they are still the same CLI.
    pub fn add_member(&self, member: &MemberRecord) -> Result<MemberRecord> {
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        let room = get_room(&tx, &member.room_id)?;
        if room.closed_at.is_some() {
            return Err(Error::RoomClosed(room.name));
        }
        let all = members(&tx, &member.room_id, true)?;
        let seated: Vec<&MemberRecord> = all.iter().filter(|m| m.left_at.is_none()).collect();
        if seated
            .iter()
            .any(|m| m.name.eq_ignore_ascii_case(&member.name))
        {
            return Err(Error::Exists(format!("Member {}", member.name)));
        }
        if seated.len() >= ROOM_MAX_MEMBERS {
            return Err(Error::Usage(format!(
                "A room seats at most {ROOM_MAX_MEMBERS} agents"
            )));
        }
        let seat = (0..ROOM_MAX_MEMBERS as u32)
            .find(|seat| seated.iter().all(|m| m.seat != *seat))
            .expect("a seat is free below the limit");
        let returning = all
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(&member.name) && m.kind == member.kind);
        let seated = MemberRecord {
            seat,
            session_id: returning.and_then(|m| m.session_id.clone()),
            seen_message: returning.map_or(0, |m| m.seen_message),
            left_at: None,
            ..member.clone()
        };
        insert_member(&tx, &seated)?;
        touch(&tx, &member.room_id)?;
        tx.commit().map_err(db)?;
        Ok(seated)
    }

    /// Take a member's seat away. Their messages stay in the transcript.
    pub fn remove_member(&self, room_id: &str, name: &str) -> Result<()> {
        update_member(&self.conn(), room_id, name, "left_at", &now())
    }

    pub fn set_member_model(&self, room_id: &str, name: &str, model: Option<&str>) -> Result<()> {
        update_member(&self.conn(), room_id, name, "model", &model)
    }

    pub fn set_member_brief(&self, room_id: &str, name: &str, brief: &str) -> Result<()> {
        update_member(&self.conn(), room_id, name, "brief", &brief)
    }

    pub fn set_member_role(&self, room_id: &str, name: &str, role: Option<&str>) -> Result<()> {
        update_member(&self.conn(), room_id, name, "role", &role)
    }

    /// Record how far a member has read and which session holds their side of the room.
    pub fn set_member_progress(
        &self,
        room_id: &str,
        name: &str,
        session_id: Option<&str>,
        seen_message: i64,
    ) -> Result<()> {
        let changed = self
            .conn()
            .execute(
                "UPDATE room_members SET session_id=?3, seen_message=?4
                 WHERE room_id=?1 AND name=?2",
                params![room_id, name, session_id, seen_message],
            )
            .map_err(db)?;
        if changed == 0 {
            return Err(Error::not_found(format!("Member {name}")));
        }
        Ok(())
    }

    /// Start a run in a room, or fail with `Busy` when one is already going. The run, its
    /// tasks and the message that opens it are stored together, so two senders cannot
    /// both get the room.
    pub fn begin_room_run(
        &self,
        run: &RunRecord,
        tasks: &[TaskRecord],
        opening: &NewMessage<'_>,
    ) -> Result<MessageRecord> {
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        let room = get_room(&tx, opening.room_id)?;
        if room.closed_at.is_some() {
            return Err(Error::RoomClosed(room.name));
        }
        reap_stale(&tx)?;
        if active_run(&tx, &room.id)?.is_some() {
            return Err(Error::Busy(format!(
                "room {} has agents at work; wait for them or stop the run",
                room.name
            )));
        }
        insert_run(&tx, run)?;
        for task in tasks {
            upsert_task(&tx, task)?;
        }
        let message = insert_message(&tx, opening)?;
        touch(&tx, &room.id)?;
        tx.commit().map_err(db)?;
        Ok(message)
    }

    pub fn post_message(&self, message: &NewMessage<'_>) -> Result<MessageRecord> {
        let conn = self.conn();
        get_room(&conn, message.room_id)?;
        let record = insert_message(&conn, message)?;
        touch(&conn, message.room_id)?;
        Ok(record)
    }

    /// Messages after a cursor, oldest first.
    pub fn messages_after(
        &self,
        room_id: &str,
        after_id: i64,
        limit: u32,
    ) -> Result<Vec<MessageRecord>> {
        query_all(
            &self.conn(),
            &format!(
                "SELECT {} FROM room_messages WHERE room_id=?1 AND id>?2 ORDER BY id LIMIT ?3",
                rows::MESSAGE
            ),
            params![room_id, after_id, limit.max(1)],
            rows::message,
        )
    }

    /// The newest messages after a cursor, oldest first.
    pub fn last_messages(
        &self,
        room_id: &str,
        after_id: i64,
        limit: u32,
    ) -> Result<Vec<MessageRecord>> {
        let mut messages = query_all(
            &self.conn(),
            &format!(
                "SELECT {} FROM room_messages WHERE room_id=?1 AND id>?2 ORDER BY id DESC LIMIT ?3",
                rows::MESSAGE
            ),
            params![room_id, after_id, limit.max(1)],
            rows::message,
        )?;
        messages.reverse();
        Ok(messages)
    }

    pub fn message_count(&self, room_id: &str) -> Result<u32> {
        self.conn()
            .query_row(
                "SELECT COUNT(*) FROM room_messages WHERE room_id=?1",
                [room_id],
                |r| r.get(0),
            )
            .map_err(db)
    }

    /// The run currently speaking in a room, if any.
    pub fn room_active_run(&self, room_id: &str) -> Result<Option<RunRecord>> {
        active_run(&self.conn(), room_id)
    }
}
