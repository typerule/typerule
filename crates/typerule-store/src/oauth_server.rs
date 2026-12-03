//! The project as an OAuth 2.1 authorization server for AI agents (docs/reference/agents.md):
//! an agent (Claude, an MCP client) registers itself (RFC 7591, public clients only), a user
//! signs in on the project and allows it, the agent gets a code (PKCE S256, RFC 7636), changes it
//! for an access token of an hour and a refresh token of 60 days, and acts as that user with what
//! it was allowed: `read` always, `write` (the data), `code` (the code of the project); what the
//! project's policy lets the user's roles do is checked at every request (typerule-server:
//! engine/ai.rs), not here.
//!
//! The tokens are rows of `_typerule_tokens` (kind `agent`, `agent-refresh`) named
//! `agent:<client>:<scopes>:<name>` (`read+write`): revoked like any other, listed by user and by agent.

use crate::auth::{random_hex, sha256_hex};
use crate::conn::{Conn, Sql};
use base64::Engine as _;
use chrono::{Duration, NaiveDateTime};
use sha2::{Digest, Sha256};

/// How long an access token lasts.
pub const ACCESS_MINUTES: i64 = 60;
/// How long a refresh token lasts; each use gives a new one.
pub const REFRESH_DAYS: i64 = 60;
/// How long a code waits to be changed for a token.
const CODE_MINUTES: i64 = 5;
/// The most agents a project registers (a flood of registrations stops there).
const MAX_CLIENTS: i64 = 1000;

fn ts(t: NaiveDateTime) -> String {
    t.format("%Y-%m-%dT%H:%M:%S").to_string()
}

/// A redirect address an agent may have: https, or http on this machine (an agent on the
/// desktop, a CLI), or the custom scheme of an app (`cursor://…`, `vscode://…`).
fn redirect_ok(u: &str) -> bool {
    let local = ["http://localhost", "http://127.0.0.1", "http://[::1]"];
    u.len() <= 500
        && !u.contains('#')
        && (u.starts_with("https://")
            || local.iter().any(|l| {
                u.starts_with(l) && matches!(u.as_bytes().get(l.len()), None | Some(b':' | b'/'))
            }))
        || (u.contains("://")
            && !u.starts_with("http://")
            && !u.starts_with("javascript:")
            && !u.starts_with("data:")
            && u.split("://").next().is_some_and(|s| {
                !s.is_empty()
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-'))
            }))
}

/// An agent registered: its id, its name, the addresses it may be sent back to.
#[derive(Debug, Clone, PartialEq)]
pub struct Client {
    pub id: String,
    pub name: String,
    pub redirect_uris: Vec<String>,
}

pub fn register(
    conn: &mut Conn,
    name: &str,
    redirect_uris: &[String],
    now: NaiveDateTime,
) -> Result<Client, String> {
    let name: String = name
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect();
    let name = if name.is_empty() {
        "An AI agent".to_string()
    } else {
        name
    };
    if redirect_uris.is_empty() || redirect_uris.len() > 10 {
        return Err("redirect_uris: one to ten addresses".into());
    }
    if let Some(bad) = redirect_uris.iter().find(|u| !redirect_ok(u)) {
        return Err(format!("redirect_uris: `{bad}` is not an address an agent may be sent back to (https, or http on localhost)"));
    }
    let n = conn.query(
        "SELECT CAST(COUNT(*) AS TEXT) FROM \"_typerule_oauth_clients\"",
        &[],
    )?;
    if n.first()
        .and_then(|r| r[0].as_deref())
        .and_then(|x| x.parse::<i64>().ok()) // fallback: a count is a number
        .unwrap_or(0)
        >= MAX_CLIENTS
    {
        // fallback: a count that does not read is none
        return Err("this project has registered too many agents".into());
    }
    let id = format!("agent_{}", random_hex(16));
    conn.exec(
        "INSERT INTO \"_typerule_oauth_clients\" (\"client_id\", \"name\", \"redirect_uris\", \"created_at\") VALUES (?text, ?text, ?text, ?text)",
        &[Sql::Text(id.clone()), Sql::Text(name.clone()), Sql::Text(serde_json::to_string(redirect_uris).map_err(|e| e.to_string())?), Sql::Text(ts(now))],
    )?;
    Ok(Client {
        id,
        name,
        redirect_uris: redirect_uris.to_vec(),
    })
}

pub fn client(conn: &mut Conn, id: &str) -> Result<Option<Client>, String> {
    let rows = conn.query(
        "SELECT \"name\", \"redirect_uris\" FROM \"_typerule_oauth_clients\" WHERE \"client_id\" = ?text",
        &[Sql::Text(id.into())],
    )?;
    let Some(r) = rows.first() else {
        return Ok(None);
    };
    let uris: Vec<String> =
        serde_json::from_str(r[1].as_deref().unwrap_or("[]")).map_err(|e| e.to_string())?;
    Ok(Some(Client {
        id: id.into(),
        name: r[0].clone().unwrap_or_default(), // fallback: the column is NOT NULL
        redirect_uris: uris,
    }))
}

/// The scopes asked, as kept: `read` always, then `write` and `code` when asked, space apart.
pub fn scope_of(asked: &str) -> String {
    let has = |w: &str| asked.split([' ', '+']).any(|s| s == w);
    let mut out = vec!["read"];
    if has("write") {
        out.push("write");
    }
    if has("code") {
        out.push("code");
    }
    out.join(" ")
}

/// A code for `client` to act as `user`: returned once, kept as its hash.
pub fn code(
    conn: &mut Conn,
    client: &Client,
    user: u64,
    redirect_uri: &str,
    challenge: &str,
    scope: &str,
    now: NaiveDateTime,
) -> Result<String, String> {
    if !client.redirect_uris.iter().any(|u| u == redirect_uri) {
        return Err("redirect_uri: not one the agent registered".into());
    }
    if challenge.len() < 43 || challenge.len() > 128 {
        return Err("code_challenge: PKCE S256 is required".into());
    }
    let code = random_hex(24);
    conn.exec(
        "INSERT INTO \"_typerule_oauth_codes\" (\"hash\", \"client_id\", \"user_id\", \"redirect_uri\", \"challenge\", \"scope\", \"expires_at\") VALUES (?text, ?text, ?bigint, ?text, ?text, ?text, ?text)",
        &[
            Sql::Text(sha256_hex(&code)),
            Sql::Text(client.id.clone()),
            Sql::Int(user as i64),
            Sql::Text(redirect_uri.into()),
            Sql::Text(challenge.into()),
            Sql::Text(scope_of(scope)),
            Sql::Text(ts(now + Duration::minutes(CODE_MINUTES))),
        ],
    )?;
    Ok(code)
}

/// The tokens an agent gets: what the token endpoint answers.
#[derive(Debug, Clone, PartialEq)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
    pub scope: String,
    pub expires_in: i64,
}

fn s256(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn issue(
    conn: &mut Conn,
    client: &Client,
    user: u64,
    scope: &str,
    now: NaiveDateTime,
) -> Result<Tokens, String> {
    let scope = scope_of(scope);
    let name = format!(
        "agent:{}:{}:{}",
        client.id,
        scope.replace(' ', "+"),
        client.name
    );
    let read_only = !scope.split(' ').any(|s| s == "write");
    let access = format!("tr_a_{}", random_hex(32));
    let refresh = format!("tr_r_{}", random_hex(32));
    for (secret, kind, expires) in [
        (&access, "agent", now + Duration::minutes(ACCESS_MINUTES)),
        (
            &refresh,
            "agent-refresh",
            now + Duration::days(REFRESH_DAYS),
        ),
    ] {
        conn.exec(
            "INSERT INTO \"_typerule_tokens\" (\"hash\", \"kind\", \"user_id\", \"name\", \"read_only\", \"csrf\", \"created_at\", \"expires_at\", \"revoked\") VALUES (?text, ?text, ?bigint, ?text, ?boolean, NULL, ?text, ?text, ?boolean)",
            &[Sql::Text(sha256_hex(secret)), Sql::Text(kind.into()), Sql::Int(user as i64), Sql::Text(name.clone()), Sql::Bool(read_only), Sql::Text(ts(now)), Sql::Text(ts(expires)), Sql::Bool(false)],
        )?;
    }
    Ok(Tokens {
        access,
        refresh,
        scope,
        expires_in: ACCESS_MINUTES * 60,
    })
}

/// A code changed for tokens: once, by the agent it was given to, with the verifier of its
/// challenge, to the same address. Any mismatch is the same refusal (`invalid_grant`).
pub fn exchange(
    conn: &mut Conn,
    code: &str,
    client_id: &str,
    redirect_uri: &str,
    verifier: &str,
    now: NaiveDateTime,
) -> Result<Tokens, String> {
    let hash = sha256_hex(code);
    let rows = conn.query(
        "SELECT \"client_id\", CAST(\"user_id\" AS TEXT), \"redirect_uri\", \"challenge\", \"scope\", \"expires_at\" FROM \"_typerule_oauth_codes\" WHERE \"hash\" = ?text",
        &[Sql::Text(hash.clone())],
    )?;
    // a code is good once, whatever happens next
    conn.exec(
        "DELETE FROM \"_typerule_oauth_codes\" WHERE \"hash\" = ?text OR \"expires_at\" < ?text",
        &[Sql::Text(hash), Sql::Text(ts(now))],
    )?;
    let Some(r) = rows.first() else {
        return Err("invalid_grant".into());
    };
    let field = |i: usize| r[i].clone().unwrap_or_default(); // fallback: the columns are NOT NULL
    let expired =
        NaiveDateTime::parse_from_str(&field(5), "%Y-%m-%dT%H:%M:%S").map_or(true, |e| e < now);
    if expired || field(0) != client_id || field(2) != redirect_uri || s256(verifier) != field(3) {
        return Err("invalid_grant".into());
    }
    let Some(client) = client(conn, client_id)? else {
        return Err("invalid_grant".into());
    };
    let user: u64 = field(1).parse().map_err(|_| "invalid_grant".to_string())?;
    issue(conn, &client, user, &field(4), now)
}

/// A refresh token changed for new tokens: it is good once (the new one replaces it).
pub fn refresh(
    conn: &mut Conn,
    refresh: &str,
    client_id: &str,
    now: NaiveDateTime,
) -> Result<Tokens, String> {
    let hash = sha256_hex(refresh);
    let rows = conn.query(
        "SELECT CAST(\"user_id\" AS TEXT), \"name\", CAST(\"read_only\" AS TEXT), \"expires_at\", CAST(\"revoked\" AS TEXT) FROM \"_typerule_tokens\" WHERE \"hash\" = ?text AND \"kind\" = 'agent-refresh'",
        &[Sql::Text(hash.clone())],
    )?;
    let Some(r) = rows.first() else {
        return Err("invalid_grant".into());
    };
    let truthy = |s: &Option<String>| matches!(s.as_deref(), Some("1" | "true" | "t"));
    let name = r[1].clone().unwrap_or_default(); // fallback: the column is NOT NULL
    let expired = r[3].as_deref().is_none_or(|e| {
        NaiveDateTime::parse_from_str(e, "%Y-%m-%dT%H:%M:%S").map_or(true, |e| e < now)
    });
    if truthy(&r[4]) || expired || !name.starts_with(&format!("agent:{client_id}:")) {
        return Err("invalid_grant".into());
    }
    conn.exec(
        "UPDATE \"_typerule_tokens\" SET \"revoked\" = ?boolean WHERE \"hash\" = ?text",
        &[Sql::Bool(true), Sql::Text(hash)],
    )?;
    let Some(client) = client(conn, client_id)? else {
        return Err("invalid_grant".into());
    };
    let user: u64 = r[0]
        .as_deref()
        .unwrap_or("")
        .parse()
        .map_err(|_| "invalid_grant".to_string())?;
    let scope = agent_scope(&name).unwrap_or_else(|| "read".into()); // fallback: a name without scopes reads only
    issue(conn, &client, user, &scope, now)
}

/// An agent a user allowed, still able to act.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Connected {
    pub client_id: String,
    pub name: String,
    pub user_id: u64,
    pub scope: String,
    pub since: String,
    pub until: String,
}

/// The agents allowed (of `user`, or of everyone), with a token still good.
pub fn connected(
    conn: &mut Conn,
    user: Option<u64>,
    now: NaiveDateTime,
) -> Result<Vec<Connected>, String> {
    let rows = conn.query(
        "SELECT \"name\", CAST(\"user_id\" AS TEXT), '', MIN(\"created_at\"), MAX(\"expires_at\") FROM \"_typerule_tokens\" WHERE \"kind\" IN ('agent', 'agent-refresh') AND \"revoked\" = ?boolean AND \"expires_at\" > ?text GROUP BY \"name\", \"user_id\" ORDER BY MIN(\"created_at\")",
        &[Sql::Bool(false), Sql::Text(ts(now))],
    )?;
    let mut out = Vec::new();
    for r in rows {
        let name = r[0].clone().unwrap_or_default(); // fallback: the column is NOT NULL
        let mut parts = name.splitn(4, ':');
        let (_, id, scope, client_name) = (
            parts.next(),
            parts.next().unwrap_or(""),
            parts.next().unwrap_or(""),
            parts.next().unwrap_or(""),
        );
        let u: u64 = r[1].as_deref().unwrap_or("0").parse().unwrap_or(0); // fallback: the column is NOT NULL
        if user.is_some_and(|x| x != u) {
            continue;
        }
        out.push(Connected {
            client_id: id.into(),
            name: client_name.into(),
            user_id: u,
            scope: scope.replace('+', " "),
            since: r[3].clone().unwrap_or_default(), // fallback: MIN of a NOT NULL column
            until: r[4].clone().unwrap_or_default(), // fallback: MAX of a NOT NULL column
        });
    }
    Ok(out)
}

/// Every token of an agent for a user (or for everyone): it must ask again.
pub fn disconnect(conn: &mut Conn, client_id: &str, user: Option<u64>) -> Result<u64, String> {
    let like = format!("agent:{client_id}:%");
    match user {
        Some(u) => conn.exec(
            "UPDATE \"_typerule_tokens\" SET \"revoked\" = ?boolean WHERE \"kind\" IN ('agent', 'agent-refresh') AND \"name\" LIKE ?text AND \"user_id\" = ?bigint",
            &[Sql::Bool(true), Sql::Text(like), Sql::Int(u as i64)],
        ),
        None => conn.exec(
            "UPDATE \"_typerule_tokens\" SET \"revoked\" = ?boolean WHERE \"kind\" IN ('agent', 'agent-refresh') AND \"name\" LIKE ?text",
            &[Sql::Bool(true), Sql::Text(like)],
        ),
    }
}

/// `agent:<client>:<scopes>:<name>` → the agent's name, for the cause of what it writes.
pub fn agent_name(principal_name: &str) -> Option<&str> {
    let rest = principal_name.strip_prefix("agent:")?;
    rest.splitn(3, ':').nth(2)
}

/// `agent:<client>:<scopes>:<name>` → what it was allowed: `read write code`.
pub fn agent_scope(principal_name: &str) -> Option<String> {
    let rest = principal_name.strip_prefix("agent:")?;
    rest.split(':').nth(1).map(|s| s.replace('+', " "))
}
