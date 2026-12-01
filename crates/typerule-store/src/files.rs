//! The files of `File` fields: what each is (its name, type and size), by its SHA-256. A
//! record's field holds `sha256:<hex>`; the bytes are in the store of files (`typerule-blobs`),
//! once, however many records name them: never in the database nor in its log.
//!
//! An upload is a row of `_typerule_uploads` first: for one user, one field, until it expires.
//! The browser writes the bytes to the store with a signed URL; a transaction names it with
//! `upload:<id>`, and the server checks the bytes (`hash` once checked) and keeps the file
//! (`used` once a commit names it). Uploads go after a day.

use crate::conn::{Conn, Sql};

/// A file kept: its name and type as it is downloaded, its size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub hash: String,
    pub name: String,
    pub ctype: String,
    pub size: u64,
    pub created_at: String,
}

/// What a `File` field holds for a file of this hash.
pub fn reference(hash: &str) -> String {
    format!("sha256:{hash}")
}

/// The hash a `File` field names (`sha256:<hex>`), if it names one.
pub fn hash_of(field: &str) -> Option<&str> {
    let h = field.strip_prefix("sha256:")?;
    (h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())).then_some(h)
}

/// The upload a value names (`upload:<id>`), if it names one.
pub fn upload_of(value: &str) -> Option<&str> {
    let id = value.strip_prefix("upload:")?;
    (!id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then_some(id)
}

/// Keep what a file is (once: the same bytes again are already there).
pub fn put(conn: &mut Conn, f: &File) -> Result<(), String> {
    if get(conn, &f.hash)?.is_some() {
        return Ok(());
    }
    conn.exec(
        "INSERT INTO \"_typerule_files\" (\"hash\", \"name\", \"type\", \"size\", \"created_at\") VALUES (?text, ?text, ?text, ?bigint, ?text)",
        &[
            Sql::Text(f.hash.clone()),
            Sql::Text(f.name.clone()),
            Sql::Text(f.ctype.clone()),
            Sql::Int(f.size as i64),
            Sql::Text(f.created_at.clone()),
        ],
    )?;
    Ok(())
}

pub fn get(conn: &mut Conn, hash: &str) -> Result<Option<File>, String> {
    let rows = conn.query(
        "SELECT \"hash\", \"name\", \"type\", CAST(\"size\" AS TEXT), \"created_at\" FROM \"_typerule_files\" WHERE \"hash\" = ?text",
        &[Sql::Text(hash.to_string())],
    )?;
    Ok(rows.into_iter().next().map(|r| File {
        hash: r[0].clone().unwrap_or_default(),
        name: r[1].clone().unwrap_or_default(),
        ctype: r[2].clone().unwrap_or_default(),
        size: r[3].as_deref().and_then(|s| s.parse().ok()).unwrap_or(0),
        created_at: r[4].clone().unwrap_or_default(),
    }))
}

/// An upload given a signed URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upload {
    pub id: String,
    pub entity: String,
    pub field: String,
    pub user_id: u64,
    pub name: String,
    pub size: u64,
    pub created_at: String,
    pub expires_at: String,
    pub used: bool,
    /// the SHA-256 of its bytes, once the server has read and checked them
    pub hash: Option<String>,
}

pub fn add_upload(conn: &mut Conn, u: &Upload) -> Result<(), String> {
    conn.exec(
        "INSERT INTO \"_typerule_uploads\" (\"id\", \"entity\", \"field\", \"user_id\", \"name\", \"size\", \"created_at\", \"expires_at\", \"used\", \"hash\") VALUES (?text, ?text, ?text, ?bigint, ?text, ?bigint, ?text, ?text, ?boolean, ?text)",
        &[
            Sql::Text(u.id.clone()),
            Sql::Text(u.entity.clone()),
            Sql::Text(u.field.clone()),
            Sql::Int(u.user_id as i64),
            Sql::Text(u.name.clone()),
            Sql::Int(u.size as i64),
            Sql::Text(u.created_at.clone()),
            Sql::Text(u.expires_at.clone()),
            Sql::Bool(u.used),
            match &u.hash {
                Some(h) => Sql::Text(h.clone()),
                None => Sql::Null,
            },
        ],
    )?;
    Ok(())
}

pub fn upload(conn: &mut Conn, id: &str) -> Result<Option<Upload>, String> {
    let rows = conn.query(
        "SELECT \"id\", \"entity\", \"field\", CAST(\"user_id\" AS TEXT), \"name\", CAST(\"size\" AS TEXT), \"created_at\", \"expires_at\", CASE WHEN \"used\" THEN 'y' ELSE 'n' END, \"hash\" FROM \"_typerule_uploads\" WHERE \"id\" = ?text",
        &[Sql::Text(id.to_string())],
    )?;
    let num = |s: &Option<String>| s.as_deref().and_then(|v| v.parse().ok()).unwrap_or(0);
    Ok(rows.into_iter().next().map(|r| Upload {
        id: r[0].clone().unwrap_or_default(),
        entity: r[1].clone().unwrap_or_default(),
        field: r[2].clone().unwrap_or_default(),
        user_id: num(&r[3]),
        name: r[4].clone().unwrap_or_default(),
        size: num(&r[5]),
        created_at: r[6].clone().unwrap_or_default(),
        expires_at: r[7].clone().unwrap_or_default(),
        used: r[8].as_deref() == Some("y"),
        hash: r[9].clone(),
    }))
}

/// The upload's bytes were read and checked: they are the file of this hash.
pub fn upload_checked(conn: &mut Conn, id: &str, hash: &str) -> Result<(), String> {
    conn.exec(
        "UPDATE \"_typerule_uploads\" SET \"hash\" = ?text WHERE \"id\" = ?text",
        &[Sql::Text(hash.to_string()), Sql::Text(id.to_string())],
    )?;
    Ok(())
}

/// The uploads a commit named: not taken again.
pub fn uploads_used(conn: &mut Conn, ids: &[String]) -> Result<(), String> {
    for id in ids {
        conn.exec(
            "UPDATE \"_typerule_uploads\" SET \"used\" = ?boolean WHERE \"id\" = ?text",
            &[Sql::Bool(true), Sql::Text(id.clone())],
        )?;
    }
    Ok(())
}

/// The uploads made before `before` (used or not), oldest first: at most `limit`.
pub fn old_uploads(conn: &mut Conn, before: &str, limit: usize) -> Result<Vec<Upload>, String> {
    let rows = conn.query(
        &format!("SELECT \"id\" FROM \"_typerule_uploads\" WHERE \"created_at\" < ?text ORDER BY \"created_at\" LIMIT {limit}"),
        &[Sql::Text(before.to_string())],
    )?;
    let mut out = Vec::new();
    for r in rows {
        if let Some(u) = upload(conn, r[0].as_deref().unwrap_or(""))? {
            out.push(u);
        }
    }
    Ok(out)
}

pub fn remove_uploads(conn: &mut Conn, ids: &[String]) -> Result<(), String> {
    for id in ids {
        conn.exec(
            "DELETE FROM \"_typerule_uploads\" WHERE \"id\" = ?text",
            &[Sql::Text(id.clone())],
        )?;
    }
    Ok(())
}

/// How long a file no value names any more is kept before its bytes go: a reference this
/// module does not know of yet, or a mistake, still finds it (a backup of the database is
/// kept as long).
pub const UNUSED_GRACE_DAYS: i64 = 30;

/// Every `sha256:<hex>` in a text (a value, a record in the trash, the fields of an event).
pub fn hashes_in(text: &str, out: &mut std::collections::HashSet<String>) {
    let mut rest = text;
    while let Some(i) = rest.find("sha256:") {
        let after = &rest[i + 7..];
        let n = after.bytes().take_while(|b| b.is_ascii_hexdigit()).count();
        if n == 64 {
            out.insert(after[..64].to_ascii_lowercase());
        }
        rest = &after[n.min(after.len())..];
    }
}

/// The files some value still names, wherever it is kept: the history in use and that of the
/// cold records (their volumes, attached), the values moved to the archives of the history
/// (`_typerule_file_pins`, unless erased since), the records in the trash, the events of the
/// outbox. An error (a volume not on this machine) is an error: nothing may be removed then.
pub fn referenced(conn: &mut Conn) -> Result<std::collections::HashSet<String>, String> {
    crate::cold::shadow(conn)?;
    let r = referenced_shadowed(conn);
    let _ = crate::cold::unshadow(conn); // fallback: the views are temporary, the connection is dropped after
    r
}

fn referenced_shadowed(conn: &mut Conn) -> Result<std::collections::HashSet<String>, String> {
    let mut out = std::collections::HashSet::new();
    for sql in [
        "SELECT \"value\" FROM \"_typerule_history\" WHERE \"value\" LIKE '%sha256:%'",
        "SELECT \"data\" FROM \"_typerule_trash\" WHERE \"data\" LIKE '%sha256:%'",
        "SELECT \"fields\" FROM \"_typerule_outbox\" WHERE \"fields\" LIKE '%sha256:%'",
    ] {
        for r in conn.query(sql, &[])? {
            if let Some(v) = &r[0] {
                hashes_in(v, &mut out);
            }
        }
    }
    let pins = conn.query(
        "SELECT CAST(\"tx\" AS TEXT), CAST(\"record_id\" AS TEXT), \"field\", \"entity\", \"value\" FROM \"_typerule_file_pins\"",
        &[],
    )?;
    if pins.is_empty() {
        return Ok(out);
    }
    // the erasures after a value went to an archive take it from there too (archive::redact)
    let erasures = conn.query(
        "SELECT CAST(\"tx\" AS TEXT), CAST(\"record_id\" AS TEXT), \"entity\", \"fields\", CAST(\"whole\" AS TEXT) FROM \"_typerule_erasures\"",
        &[],
    )?;
    // tx and record ids are integers of the database
    let num = |s: &Option<String>| {
        s.as_deref()
            .and_then(|v| v.parse::<i64>().ok()) // fallback: an integer column always parses
            .unwrap_or(0)
    };
    for p in pins {
        let (tx, rec, field, ent) = (num(&p[0]), num(&p[1]), p[2].clone(), p[3].clone());
        let erased = erasures.iter().any(|e| {
            if num(&e[0]) <= tx {
                return false;
            }
            let id = num(&e[1]);
            let whole = matches!(e[4].as_deref(), Some("1" | "true" | "t"));
            let fields: Vec<String> =
                serde_json::from_str(e[3].as_deref().unwrap_or("[]")).unwrap_or_default(); // fallback: an erasure whose fields do not read erases none here: the file is kept (the safe side)
            (id == 0 && e[2] == ent)
                || (id == rec && (whole || field.as_ref().is_some_and(|f| fields.contains(f))))
        });
        if !erased {
            if let Some(v) = &p[4] {
                hashes_in(v, &mut out);
            }
        }
    }
    Ok(out)
}

/// What a pass of the pruning of files does: the files found unused now (their grace starts),
/// those named again (their grace ends), those unused for longer than the grace (their bytes
/// go, then `forget`).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Prune {
    pub mark: Vec<String>,
    pub unmark: Vec<String>,
    pub remove: Vec<String>,
}

/// The pass of the pruning as of `now`: files kept less than an hour ago are left alone (their
/// record may not be committed yet).
pub fn plan_prune(conn: &mut Conn, now: chrono::NaiveDateTime) -> Result<Prune, String> {
    let stamp = |t: chrono::NaiveDateTime| t.format("%Y-%m-%dT%H:%M:%S").to_string();
    let named = referenced(conn)?;
    let files = conn.query(
        "SELECT \"hash\" FROM \"_typerule_files\" WHERE \"created_at\" < ?text",
        &[Sql::Text(stamp(now - chrono::Duration::hours(1)))],
    )?;
    let unused: std::collections::HashMap<String, String> = conn
        .query(
            "SELECT \"hash\", \"since\" FROM \"_typerule_files_unused\"",
            &[],
        )?
        .into_iter()
        .filter_map(|r| Some((r[0].clone()?, r[1].clone().unwrap_or_default()))) // fallback: `since` is NOT NULL; empty would only make the grace end at once
        .collect();
    let until = stamp(now - chrono::Duration::days(UNUSED_GRACE_DAYS));
    let mut p = Prune::default();
    for r in files {
        let Some(h) = r[0].clone() else { continue };
        let is_named = named.contains(&h.to_ascii_lowercase());
        match (is_named, unused.get(&h)) {
            (true, Some(_)) => p.unmark.push(h),
            (true, None) => {}
            (false, None) => p.mark.push(h),
            (false, Some(since)) if since.as_str() < until.as_str() => p.remove.push(h),
            (false, Some(_)) => {}
        }
    }
    Ok(p)
}

/// The marks of a pass written (`now`: when the grace of those found unused starts).
pub fn mark_unused(conn: &mut Conn, p: &Prune, now: chrono::NaiveDateTime) -> Result<(), String> {
    let at = now.format("%Y-%m-%dT%H:%M:%S").to_string();
    for h in &p.mark {
        conn.exec(
            "INSERT INTO \"_typerule_files_unused\" (\"hash\", \"since\") VALUES (?text, ?text) ON CONFLICT DO NOTHING",
            &[Sql::Text(h.clone()), Sql::Text(at.clone())],
        )?;
    }
    for h in &p.unmark {
        conn.exec(
            "DELETE FROM \"_typerule_files_unused\" WHERE \"hash\" = ?text",
            &[Sql::Text(h.clone())],
        )?;
    }
    Ok(())
}

/// Files whose bytes are gone: out of `_typerule_files` and of the marks.
pub fn forget(conn: &mut Conn, hashes: &[String]) -> Result<(), String> {
    for h in hashes {
        for t in ["_typerule_files", "_typerule_files_unused"] {
            conn.exec(
                &format!("DELETE FROM \"{t}\" WHERE \"hash\" = ?text"),
                &[Sql::Text(h.clone())],
            )?;
        }
    }
    Ok(())
}

#[cfg(all(test, feature = "private-tests"))]
#[rustfmt::skip]
#[path = "../../../../core-tests/crates/typerule-store/src/files.tests.rs"]
mod tests;
