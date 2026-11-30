//! Comments on the records of `commented` entities, the notices they leave in their readers'
//! inboxes, and each user's choice of how to be told. Conversation about the data, not data:
//! they live in system tables next to the records (as saved views do), never in the model nor
//! in the chain of the commits, and survive deploys.
//!
//! - a comment names its record (entity and id), its author, its text and the users it
//!   mentions; it is edited and deleted by its author, a deleted one marked, never removed;
//! - a notice is a line of a user's inbox: who mentioned them, or answered in a record they
//!   commented on, read or not, emailed or not;
//! - `_typerule_user_settings` holds a user's choices (`notify.email`, `notify.inbox`).
//!
//! Who may read or write what is decided by the server (engine/comments.rs): this module only
//! stores.

use crate::conn::{Conn, Dialect, Sql};
use serde_json::{json, Value as J};
use std::collections::HashMap;

pub const DDL: &[&str] = &[
    "CREATE TABLE \"_typerule_comments\" (\"id\" BIGINT PRIMARY KEY, \"entity\" TEXT NOT NULL, \"record_id\" BIGINT NOT NULL, \"author_id\" BIGINT NOT NULL, \"body\" TEXT NOT NULL, \"mentions\" TEXT NOT NULL, \"created_at\" TEXT NOT NULL, \"edited_at\" TEXT, \"deleted_at\" TEXT)",
    "CREATE TABLE \"_typerule_notices\" (\"id\" BIGINT PRIMARY KEY, \"user_id\" BIGINT NOT NULL, \"comment_id\" BIGINT NOT NULL, \"kind\" TEXT NOT NULL, \"created_at\" TEXT NOT NULL, \"read_at\" TEXT, \"emailed_at\" TEXT)",
    "CREATE TABLE \"_typerule_user_settings\" (\"user_id\" BIGINT NOT NULL, \"key\" TEXT NOT NULL, \"value\" TEXT NOT NULL, PRIMARY KEY (\"user_id\", \"key\"))",
];

// (their indexes, a record's comments and a user's inbox, are among crate::db::SYSTEM_INDEXES)

#[derive(Clone, Debug, PartialEq)]
pub struct Comment {
    pub id: u64,
    pub entity: String,
    pub record: u64,
    pub author: u64,
    pub body: String,
    pub mentions: Vec<u64>,
    pub created_at: String,
    pub edited_at: Option<String>,
    pub deleted: bool,
}

impl Comment {
    pub fn json(&self) -> J {
        json!({
            "id": self.id,
            "entity": self.entity,
            "record": self.record,
            "author": self.author,
            "body": if self.deleted { "" } else { self.body.as_str() },
            "mentions": self.mentions,
            "created_at": self.created_at,
            "edited_at": self.edited_at,
            "deleted": self.deleted,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub id: u64,
    pub user: u64,
    /// `mention`: the comment names the user; `reply`: a comment where the user commented
    pub kind: String,
    pub created_at: String,
    pub read: bool,
    pub comment: Comment,
}

fn num(s: &Option<String>) -> u64 {
    s.as_deref().and_then(|x| x.parse().ok()).unwrap_or(0) // fallback: no value is 0
}

fn next_id(conn: &mut Conn, table: &str) -> Result<u64, String> {
    let r = conn.query(
        &format!("SELECT CAST(COALESCE(MAX(\"id\"), 0) + 1 AS TEXT) FROM \"{table}\""),
        &[],
    )?;
    Ok(r.first().map(|r| num(&r[0])).unwrap_or(1).max(1)) // fallback: the first id
}

/// One transaction of these tables (comments and notices are written together).
pub fn write<T>(
    conn: &mut Conn,
    f: impl FnOnce(&mut Conn) -> Result<T, String>,
) -> Result<T, String> {
    match conn.dialect() {
        Dialect::Sqlite => conn.batch("BEGIN IMMEDIATE")?,
        Dialect::Postgres => conn.batch(
            "BEGIN; LOCK TABLE \"_typerule_comments\", \"_typerule_notices\" IN SHARE ROW EXCLUSIVE MODE",
        )?,
    }
    match f(conn) {
        Ok(v) => {
            conn.batch("COMMIT")?;
            Ok(v)
        }
        Err(e) => {
            let _ = conn.batch("ROLLBACK"); // fallback: the error that made it roll back is the one returned
            Err(e)
        }
    }
}

const COLS: &str = "CAST(\"id\" AS TEXT), \"entity\", CAST(\"record_id\" AS TEXT), CAST(\"author_id\" AS TEXT), \"body\", \"mentions\", \"created_at\", \"edited_at\", \"deleted_at\"";

fn comment_of(r: &[Option<String>]) -> Comment {
    Comment {
        id: num(&r[0]),
        entity: r[1].clone().unwrap_or_default(), // fallback: a row without an entity names none
        record: num(&r[2]),
        author: num(&r[3]),
        body: r[4].clone().unwrap_or_default(), // fallback: an empty text
        mentions: r[5]
            .as_deref()
            .and_then(|m| serde_json::from_str(m).ok()) // fallback: a text that does not read mentions no one
            .unwrap_or_default(), // fallback: (as above)
        created_at: r[6].clone().unwrap_or_default(), // fallback: no time
        edited_at: r[7].clone(),
        deleted: r[8].is_some(),
    }
}

/// The comments of a record, oldest first (the deleted ones too: their place stays).
pub fn of_record(conn: &mut Conn, record: u64) -> Result<Vec<Comment>, String> {
    let rows = conn.query(
        &format!("SELECT {COLS} FROM \"_typerule_comments\" WHERE \"record_id\" = ?bigint ORDER BY \"id\""),
        &[Sql::Int(record as i64)],
    )?;
    Ok(rows.iter().map(|r| comment_of(r)).collect())
}

pub fn get(conn: &mut Conn, id: u64) -> Result<Option<Comment>, String> {
    let rows = conn.query(
        &format!("SELECT {COLS} FROM \"_typerule_comments\" WHERE \"id\" = ?bigint"),
        &[Sql::Int(id as i64)],
    )?;
    Ok(rows.first().map(|r| comment_of(r)))
}

/// How many comments (not deleted) each of these records has.
pub fn counts(conn: &mut Conn, records: &[u64]) -> Result<HashMap<u64, u64>, String> {
    let mut out = HashMap::new();
    for chunk in records.chunks(500) {
        let list: Vec<String> = chunk.iter().map(|i| i.to_string()).collect();
        let rows = conn.query(
            &format!("SELECT CAST(\"record_id\" AS TEXT), CAST(COUNT(*) AS TEXT) FROM \"_typerule_comments\" WHERE \"deleted_at\" IS NULL AND \"record_id\" IN ({}) GROUP BY \"record_id\"", list.join(", ")),
            &[],
        )?;
        for r in rows {
            out.insert(num(&r[0]), num(&r[1]));
        }
    }
    Ok(out)
}

/// A new comment and the notices it leaves (`(user, kind)`); its id.
// (each argument is a column of the row written)
#[allow(clippy::too_many_arguments)]
pub fn add(
    conn: &mut Conn,
    entity: &str,
    record: u64,
    author: u64,
    body: &str,
    mentions: &[u64],
    notices: &[(u64, &str)],
    at: &str,
) -> Result<u64, String> {
    write(conn, |conn| {
        let id = next_id(conn, "_typerule_comments")?;
        conn.exec(
            "INSERT INTO \"_typerule_comments\" (\"id\", \"entity\", \"record_id\", \"author_id\", \"body\", \"mentions\", \"created_at\") VALUES (?bigint, ?text, ?bigint, ?bigint, ?text, ?text, ?text)",
            &[Sql::Int(id as i64), Sql::Text(entity.into()), Sql::Int(record as i64), Sql::Int(author as i64), Sql::Text(body.into()), Sql::Text(json!(mentions).to_string()), Sql::Text(at.into())],
        )?;
        notify(conn, id, notices, at)?;
        Ok(id)
    })
}

fn notify(conn: &mut Conn, comment: u64, notices: &[(u64, &str)], at: &str) -> Result<(), String> {
    for (user, kind) in notices {
        let nid = next_id(conn, "_typerule_notices")?;
        conn.exec(
            "INSERT INTO \"_typerule_notices\" (\"id\", \"user_id\", \"comment_id\", \"kind\", \"created_at\") VALUES (?bigint, ?bigint, ?bigint, ?text, ?text)",
            &[Sql::Int(nid as i64), Sql::Int(*user as i64), Sql::Int(comment as i64), Sql::Text((*kind).into()), Sql::Text(at.into())],
        )?;
    }
    Ok(())
}

/// A comment's new text; the users it mentions now and did not before get a notice.
pub fn edit(
    conn: &mut Conn,
    id: u64,
    body: &str,
    mentions: &[u64],
    notices: &[(u64, &str)],
    at: &str,
) -> Result<(), String> {
    write(conn, |conn| {
        conn.exec(
            "UPDATE \"_typerule_comments\" SET \"body\" = ?text, \"mentions\" = ?text, \"edited_at\" = ?text WHERE \"id\" = ?bigint",
            &[Sql::Text(body.into()), Sql::Text(json!(mentions).to_string()), Sql::Text(at.into()), Sql::Int(id as i64)],
        )?;
        notify(conn, id, notices, at)
    })
}

/// A comment deleted: its text gone, its place kept; its notices go.
pub fn delete(conn: &mut Conn, id: u64, at: &str) -> Result<(), String> {
    write(conn, |conn| {
        conn.exec(
            "UPDATE \"_typerule_comments\" SET \"body\" = '', \"mentions\" = '[]', \"deleted_at\" = ?text WHERE \"id\" = ?bigint",
            &[Sql::Text(at.into()), Sql::Int(id as i64)],
        )?;
        conn.exec(
            "DELETE FROM \"_typerule_notices\" WHERE \"comment_id\" = ?bigint",
            &[Sql::Int(id as i64)],
        )?;
        Ok(())
    })
}

/// A user's inbox, newest first: `limit` notices before the notice `before` (none: the
/// newest), with their comments; and how many are unread.
pub fn inbox(
    conn: &mut Conn,
    user: u64,
    limit: usize,
    before: Option<u64>,
) -> Result<(Vec<Notice>, u64), String> {
    let cols: String = COLS
        .split(", ")
        .map(|c| {
            if let Some(inner) = c
                .strip_prefix("CAST(")
                .and_then(|c| c.strip_suffix(" AS TEXT)"))
            {
                format!("CAST(c.{inner} AS TEXT)")
            } else {
                format!("c.{c}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let rows = conn.query(
        &format!(
            "SELECT CAST(n.\"id\" AS TEXT), n.\"kind\", n.\"created_at\", n.\"read_at\", {cols} FROM \"_typerule_notices\" n JOIN \"_typerule_comments\" c ON c.\"id\" = n.\"comment_id\" WHERE n.\"user_id\" = ?bigint AND n.\"id\" < ?bigint AND c.\"deleted_at\" IS NULL ORDER BY n.\"id\" DESC LIMIT {}",
            limit.clamp(1, 200)
        ),
        &[Sql::Int(user as i64), Sql::Int(before.map(|b| b as i64).unwrap_or(i64::MAX))],
    )?;
    let notices = rows
        .iter()
        .map(|r| Notice {
            id: num(&r[0]),
            user,
            kind: r[1].clone().unwrap_or_default(), // fallback: a notice of no kind
            created_at: r[2].clone().unwrap_or_default(), // fallback: no time
            read: r[3].is_some(),
            comment: comment_of(&r[4..]),
        })
        .collect();
    let unread = conn.query(
        "SELECT CAST(COUNT(*) AS TEXT) FROM \"_typerule_notices\" n JOIN \"_typerule_comments\" c ON c.\"id\" = n.\"comment_id\" WHERE n.\"user_id\" = ?bigint AND n.\"read_at\" IS NULL AND c.\"deleted_at\" IS NULL",
        &[Sql::Int(user as i64)],
    )?;
    Ok((notices, unread.first().map(|r| num(&r[0])).unwrap_or(0))) // fallback: none unread
}

/// Notices read: these (none: all of the user's).
pub fn mark_read(conn: &mut Conn, user: u64, ids: Option<&[u64]>, at: &str) -> Result<(), String> {
    match ids {
        None => conn.exec(
            "UPDATE \"_typerule_notices\" SET \"read_at\" = ?text WHERE \"user_id\" = ?bigint AND \"read_at\" IS NULL",
            &[Sql::Text(at.into()), Sql::Int(user as i64)],
        )?,
        Some(ids) => {
            for id in ids {
                conn.exec(
                    "UPDATE \"_typerule_notices\" SET \"read_at\" = ?text WHERE \"user_id\" = ?bigint AND \"id\" = ?bigint AND \"read_at\" IS NULL",
                    &[Sql::Text(at.into()), Sql::Int(user as i64), Sql::Int(*id as i64)],
                )?;
            }
            0
        }
    };
    Ok(())
}

/// The notices of a record's comments read (the user opened its comments).
pub fn read_record(conn: &mut Conn, user: u64, record: u64, at: &str) -> Result<(), String> {
    conn.exec(
        "UPDATE \"_typerule_notices\" SET \"read_at\" = ?text WHERE \"user_id\" = ?bigint AND \"read_at\" IS NULL AND \"comment_id\" IN (SELECT \"id\" FROM \"_typerule_comments\" WHERE \"record_id\" = ?bigint)",
        &[Sql::Text(at.into()), Sql::Int(user as i64), Sql::Int(record as i64)],
    )?;
    Ok(())
}

/// A notice emailed.
pub fn emailed(conn: &mut Conn, ids: &[u64], at: &str) -> Result<(), String> {
    for id in ids {
        conn.exec(
            "UPDATE \"_typerule_notices\" SET \"emailed_at\" = ?text WHERE \"id\" = ?bigint",
            &[Sql::Text(at.into()), Sql::Int(*id as i64)],
        )?;
    }
    Ok(())
}

/// The notices just written for a comment (to email them): (notice, user, kind).
pub fn notices_of(
    conn: &mut Conn,
    comment: u64,
    since: &str,
) -> Result<Vec<(u64, u64, String)>, String> {
    let rows = conn.query(
        "SELECT CAST(\"id\" AS TEXT), CAST(\"user_id\" AS TEXT), \"kind\" FROM \"_typerule_notices\" WHERE \"comment_id\" = ?bigint AND \"created_at\" >= ?text AND \"emailed_at\" IS NULL ORDER BY \"id\"",
        &[Sql::Int(comment as i64), Sql::Text(since.into())],
    )?;
    Ok(rows
        .iter()
        .map(|r| (num(&r[0]), num(&r[1]), r[2].clone().unwrap_or_default())) // fallback: a notice of no kind
        .collect())
}

/// A user's settings (`notify.email` → `true`…).
pub fn settings(conn: &mut Conn, user: u64) -> Result<HashMap<String, String>, String> {
    let rows = conn.query(
        "SELECT \"key\", \"value\" FROM \"_typerule_user_settings\" WHERE \"user_id\" = ?bigint",
        &[Sql::Int(user as i64)],
    )?;
    Ok(rows
        .into_iter()
        .filter_map(|r| Some((r[0].clone()?, r[1].clone()?)))
        .collect())
}

pub fn set_setting(conn: &mut Conn, user: u64, key: &str, value: &str) -> Result<(), String> {
    conn.exec(
        "INSERT INTO \"_typerule_user_settings\" (\"user_id\", \"key\", \"value\") VALUES (?bigint, ?text, ?text) ON CONFLICT (\"user_id\", \"key\") DO UPDATE SET \"value\" = excluded.\"value\"",
        &[Sql::Int(user as i64), Sql::Text(key.into()), Sql::Text(value.into())],
    )?;
    Ok(())
}
