//! What would have gone out (docs/reference/connections.md, "Captured, not sent"): where events
//! are not sent (a preview, a fork, a draft; a connection set to capture in `typerule dev`), each
//! delivery is run up to the request and kept here instead of sent: the HTTP request, the email,
//! the file, the row, the label. Its outcome is the outbound's stub (delivered, with the reply
//! chosen, or failed), so the reactions to it run as they would. The latest are kept, the older
//! go: a capture is for looking at, not a record.

use crate::conn::{Conn, Sql};
use serde_json::{json, Value as J};

pub const DDL: &[&str] = &[
    "CREATE TABLE \"_typerule_captures\" (\"id\" BIGINT PRIMARY KEY, \"event_id\" BIGINT NOT NULL, \"event\" TEXT NOT NULL, \"connection\" TEXT NOT NULL, \"kind\" TEXT NOT NULL, \"at\" TEXT NOT NULL, \"request\" TEXT NOT NULL, \"outcome\" TEXT NOT NULL)",
];

/// How many are kept.
pub const KEEP: i64 = 1000;

/// A delivery captured: what it would have sent (`request`, by its `kind`: `http`, `email`,
/// `file`, `row`, `print`, `broken`) and the outcome given to it.
#[allow(clippy::too_many_arguments)]
pub fn record(
    conn: &mut Conn,
    event_id: u64,
    event: &str,
    connection: &str,
    kind: &str,
    at: &str,
    request: &J,
    outcome: &J,
) -> Result<u64, String> {
    let id: i64 = conn
        .query(
            "SELECT CAST(COALESCE(MAX(\"id\"), 0) + 1 AS TEXT) FROM \"_typerule_captures\"",
            &[],
        )?
        .first()
        .and_then(|r| r[0].as_deref())
        .and_then(|v| v.parse().ok()) // fallback: the count is a number
        .unwrap_or(1); // fallback: the first
    conn.exec(
        "INSERT INTO \"_typerule_captures\" (\"id\", \"event_id\", \"event\", \"connection\", \"kind\", \"at\", \"request\", \"outcome\") VALUES (?bigint, ?bigint, ?text, ?text, ?text, ?text, ?text, ?text)",
        &[
            Sql::Int(id),
            Sql::Int(event_id as i64),
            Sql::Text(event.into()),
            Sql::Text(connection.into()),
            Sql::Text(kind.into()),
            Sql::Text(at.into()),
            Sql::Text(request.to_string()),
            Sql::Text(outcome.to_string()),
        ],
    )?;
    conn.exec(
        "DELETE FROM \"_typerule_captures\" WHERE \"id\" <= ?bigint",
        &[Sql::Int(id - KEEP)],
    )?;
    Ok(id as u64)
}

fn row(r: &[Option<String>]) -> J {
    let text = |i: usize| r[i].clone().unwrap_or_default(); // fallback: no column is NULL
    let parsed = |i: usize| serde_json::from_str::<J>(&text(i)).unwrap_or(J::Null); // fallback: written by `record`, always JSON
    json!({
        "id": text(0).parse::<u64>().unwrap_or(0),
        "event_id": text(1).parse::<u64>().unwrap_or(0),
        "event": text(2),
        "connection": text(3),
        "kind": text(4),
        "at": format!("{}Z", text(5)),
        "request": parsed(6),
        "outcome": parsed(7),
    })
}

const COLS: &str = "CAST(\"id\" AS TEXT), CAST(\"event_id\" AS TEXT), \"event\", \"connection\", \"kind\", \"at\", \"request\", \"outcome\"";

/// The latest captures, newest first; of one event kind, or of one event of the outbox.
pub fn list(
    conn: &mut Conn,
    event: Option<&str>,
    event_id: Option<u64>,
    limit: usize,
) -> Result<Vec<J>, String> {
    let rows = conn.query(
        &format!(
            "SELECT {COLS} FROM \"_typerule_captures\" WHERE (?text = '' OR \"event\" = ?text) AND (?bigint = 0 OR \"event_id\" = ?bigint) ORDER BY \"id\" DESC LIMIT {}",
            limit.clamp(1, 1000)
        ),
        &[
            Sql::Text(event.unwrap_or("").into()),
            Sql::Text(event.unwrap_or("").into()),
            Sql::Int(event_id.unwrap_or(0) as i64),
            Sql::Int(event_id.unwrap_or(0) as i64),
        ],
    )?;
    Ok(rows.iter().map(|r| row(r)).collect())
}

/// One capture.
pub fn get(conn: &mut Conn, id: u64) -> Result<Option<J>, String> {
    Ok(conn
        .query(
            &format!("SELECT {COLS} FROM \"_typerule_captures\" WHERE \"id\" = ?bigint"),
            &[Sql::Int(id as i64)],
        )?
        .first()
        .map(|r| row(r)))
}
