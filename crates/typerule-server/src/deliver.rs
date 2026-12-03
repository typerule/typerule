//! The delivery of the events with an `outbound` (`outbound OrderShipped via shop`).
//!
//! The engine, which holds the model and the values of the variables, turns each due event of
//! the outbox into a [`Plan`]: where it goes and what is sent. The host runs the plan (HTTP or
//! SMTP, the only I/O), then the engine writes what came of it through the sequencer
//! (`typerule_store::deliveries`). Code never takes part: what an event carries was decided when
//! it was emitted, in a transaction like any other.
//!
//! - **HTTP**: `POST` of `{"id", "event", "tx", "created_at", "data"}` as JSON to the
//!   connection's url and the outbound's path, with `TypeRule-Event`, `TypeRule-Delivery` and
//!   `Idempotency-Key` headers (or the connection's `idempotency_header`), the connection's
//!   authentication and signatures, added as the request goes out (`deliver/auth.rs`) and, with
//!   a `signing_secret`, `TypeRule-Signature: t=<unix seconds>,v1=<hex HMAC-SHA256 of
//!   "<t>.<body>">`. A 2xx is
//!   delivered; a 408, a 429 or a 5xx, a timeout or no connection is tried again; any other
//!   answer (a 4xx, a redirect: they are not followed) fails for good.
//! - **SMTP**: an email from the connection's `from` to the event's `to`, with its `subject`
//!   and `body` as plain text. A 4xx or no connection is tried again; a 5xx fails for good.
//!
//! An event is tried again after 30 s, then twice as long each time up to an hour, for a day;
//! then it fails for good, its error kept, and `typerule outbox retry` makes it pending again.
//! Delivery is at least once: a receiver sees the same `Idempotency-Key` again if a node stops
//! between sending and writing the outcome.
//!
//! With `public_only` (TypeRule Cloud), connections only reach public addresses: a name that
//! resolves to a private, loopback, link-local or metadata address (`169.254.169.254`) is
//! refused, checked after the resolution, and the address checked is the one connected to.

use serde_json::{json, Value as J};
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use typerule_sema::manifest::{ConnectionKind, Manifest, Setting};
use typerule_store::deliveries::{Attempt, Due, Outcome};

pub mod answer;
pub(crate) mod auth;
pub(crate) mod keys;
pub mod queue;
pub mod request;
pub(crate) mod signing;
mod upload;
pub use answer::{Answer, Reads};
pub use auth::{Credentials, Each, Jwt, Login, OAuth, Parts};
pub use keys::uuid5;

/// What to send for one event.
#[derive(Clone, Debug)]
pub struct Plan {
    pub id: u64,
    pub event: String,
    /// the connection it goes through
    pub connection: String,
    /// attempts made before this one
    pub attempts: u64,
    pub created_at: String,
    /// its fields, as the outbox keeps them (for the reactions to its outcome)
    pub fields: J,
    /// how long and how often it is tried (its outbound's `retry` and `backoff`)
    pub retry: Retry,
    /// what its connection's other side accepts (`rate`, `concurrency`, `pause_after`)
    pub limits: typerule_sema::manifest::Limits,
    /// a batch: the other events sent with this one (their ids, fields and attempts made),
    /// each given the same outcome
    pub batch: Vec<(u64, J, u64)>,
    pub send: Send,
    /// the idempotency key it is sent with
    pub key: String,
}

/// How an event is tried again: for how long or how many times, and how long it waits
/// (doubled from `first_s` up to `max_s`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retry {
    pub for_s: u64,
    pub times: Option<u64>,
    pub first_s: u64,
    pub max_s: u64,
}

impl Default for Retry {
    /// For a day, waiting 30 s, doubled up to an hour.
    fn default() -> Self {
        Retry {
            for_s: 86_400,
            times: None,
            first_s: 30,
            max_s: 3600,
        }
    }
}

impl Plan {
    /// The idempotency key of its request: `key` of its outbound instead of the event's own.
    pub fn set_key(&mut self, key: &str) {
        self.key = key.to_string();
        if let Send::Http {
            headers,
            key_header: Some(name),
            ..
        } = &mut self.send
        {
            for h in headers.iter_mut() {
                if h.0 == *name {
                    h.1 = key.to_string();
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub enum Send {
    Http {
        method: String,
        url: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        /// what proves who sends it beyond its headers: a token, a certificate, a signature
        creds: Box<Credentials>,
        timeout: Duration,
        /// the header of its idempotency key (`Idempotency-Key`); none: not sent
        key_header: Option<String>,
        /// how its answer is read besides its status (GraphQL, SOAP, held)
        reads: Reads,
        /// `upload(…)`: the body sent in pieces
        chunks: Option<request::Chunks>,
    },
    Smtp {
        url: String,
        login: Option<(String, String)>,
        from: String,
        to: String,
        subject: String,
        body: String,
        /// an HTML version, sent with the text one (`email(…, html=…)`)
        html: Option<String>,
        /// documents attached (name, type, bytes)
        attachments: Vec<(String, String, Vec<u8>)>,
        /// `smtp://` without TLS (`insecure = true`: a local test server)
        plain: bool,
    },
    /// it cannot be sent as configured (a value missing where it runs): tried again later,
    /// once the configuration is fixed and deployed
    Broken(String),
    /// a file, a row: run by the server, or by the agent `agent` with its own values
    Job {
        job: crate::transport::Job,
        agent: Option<String>,
        /// the values here, for a job the server runs
        env: BTreeMap<String, String>,
    },
}

impl Send {
    /// The bytes it sends: its body (an email's, with its HTML).
    pub fn bytes(&self) -> u64 {
        match self {
            Send::Http { body, .. } => body.len() as u64,
            Send::Smtp {
                body,
                html,
                attachments,
                ..
            } => {
                (body.len()
                    + html.as_ref().map_or(0, |h| h.len())
                    + attachments.iter().map(|a| a.2.len()).sum::<usize>()) as u64
            }
            Send::Broken(_) => 0,
            Send::Job {
                job: crate::transport::Job::Put { put, .. },
                ..
            } => match put {
                crate::transport::Put::File { body, .. } => body.len() as u64,
                crate::transport::Put::Row { row, .. } => row.to_string().len() as u64,
                crate::transport::Put::Http { body, .. } => body.len() as u64,
                crate::transport::Put::Print { body, .. } => body.len() as u64,
            },
            Send::Job { .. } => 0,
        }
    }
}

/// What a plan would send, as a capture shows it (typerule_store::captures): its kind and the
/// request, the email, the file, the row or the label. The values of credentials are hidden
/// (headers that carry them, the login of a mailbox); a body larger than [`CAPTURE_MAX`] is cut.
pub fn captured(plan: &Plan) -> (&'static str, J) {
    use base64::Engine as _;
    let secret = |name: &str| {
        let n = name.to_ascii_lowercase();
        [
            "authorization",
            "cookie",
            "key",
            "auth",
            "signature",
            "token",
            "secret",
            "password",
            "session",
            "credential",
        ]
        .iter()
        .any(|w| n.contains(w))
            && n != "idempotency-key"
    };
    let headers = |hs: &[(String, String)]| -> J {
        J::Array(
            hs.iter()
                .map(|(k, v)| {
                    json!([
                        k,
                        if secret(k) {
                            "•••".to_string()
                        } else {
                            v.clone()
                        }
                    ])
                })
                .collect(),
        )
    };
    let text = |b: &str| -> J {
        if b.len() > CAPTURE_MAX {
            json!({ "text": &b[..b.floor_char_boundary(CAPTURE_MAX)], "cut": b.len() })
        } else {
            json!({ "text": b })
        }
    };
    let bytes = |b: &[u8], ty: &str| -> J {
        if b.len() > CAPTURE_MAX {
            json!({ "type": ty, "size": b.len(), "cut": true })
        } else {
            json!({ "type": ty, "size": b.len(), "base64": base64::engine::general_purpose::STANDARD.encode(b) })
        }
    };
    match &plan.send {
        Send::Http {
            method,
            url,
            headers: hs,
            body,
            ..
        } => (
            "http",
            json!({ "method": method, "url": url, "headers": headers(hs), "body": match std::str::from_utf8(body) {
                Ok(t) => text(t),
                Err(_) => bytes(body, "application/octet-stream"),
            } }),
        ),
        Send::Smtp {
            from,
            to,
            subject,
            body,
            html,
            attachments,
            ..
        } => (
            "email",
            json!({
                "from": from, "to": to, "subject": subject, "body": text(body),
                "html": html.as_deref().map(text),
                "attachments": attachments.iter().map(|(n, t, b)| { let mut a = bytes(b, t); a["name"] = json!(n); a }).collect::<Vec<_>>(),
            }),
        ),
        Send::Broken(why) => ("broken", json!({ "why": why })),
        Send::Job { job, agent, .. } => {
            let via = agent.as_deref();
            match job {
                crate::transport::Job::Put { put, .. } => match put {
                    crate::transport::Put::File { path, body } => (
                        "file",
                        json!({ "path": path, "file": bytes(body, "application/octet-stream"), "agent": via }),
                    ),
                    crate::transport::Put::Http {
                        method,
                        path,
                        headers: hs,
                        body,
                    } => (
                        "http",
                        json!({ "method": method, "url": path, "headers": headers(hs), "body": text(body), "agent": via }),
                    ),
                    crate::transport::Put::Row { table, row, key } => (
                        "row",
                        json!({ "table": table, "row": row, "key": key, "agent": via }),
                    ),
                    crate::transport::Put::Print { body, content_type } => (
                        "print",
                        json!({ "label": bytes(body, content_type), "agent": via }),
                    ),
                },
                crate::transport::Job::Fetch { .. } => ("fetch", json!({ "agent": via })),
            }
        }
    }
}

/// The most of a body a capture keeps.
pub const CAPTURE_MAX: usize = 512 << 10;

/// A value of the outbox (the encoding of the history, which marks each kind of value) as plain
/// JSON for a receiver: decimals, percentages, dates and instants as text (exact, an instant
/// in UTC with a `Z`), an amount as `{"amount", "currency"}`, a quantity as
/// `{"quantity", "unit"}`, a record as `{"entity", "id"}`, lists and sets as arrays, an enum
/// value as its name.
pub fn plain(j: &J) -> J {
    let J::Object(o) = j else {
        return j.clone();
    };
    let s = |k: &str| o.get(k).cloned().unwrap_or(J::Null);
    let pairs = |k: &str| -> serde_json::Map<String, J> {
        o.get(k)
            .and_then(|f| f.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|p| Some((p.get(0)?.as_str()?.to_string(), plain(p.get(1)?))))
                    .collect()
            })
            .unwrap_or_default()
    };
    let has = |k: &str| o.contains_key(k);
    if o.len() == 1 {
        for k in ["d", "pct", "date", "ym", "role", "table"] {
            if has(k) {
                return s(k);
            }
        }
        if let Some(J::String(dt)) = o.get("dt") {
            return J::String(format!("{dt}Z"));
        }
        if has("dur") {
            return s("dur");
        }
        if let Some(J::Array(a)) = o.get("range") {
            return json!({ "from": a.first(), "to": a.get(1) });
        }
        for k in ["list", "set"] {
            if let Some(J::Array(a)) = o.get(k) {
                return J::Array(a.iter().map(plain).collect());
            }
        }
        if has("tuple") {
            return J::Object(pairs("tuple"));
        }
    }
    if has("money") && has("cur") {
        return json!({ "amount": s("money"), "currency": s("cur") });
    }
    if has("price") && has("cur") {
        return json!({ "amount": s("price"), "currency": s("cur"), "per": s("per") });
    }
    if has("qty") && has("unit") {
        return json!({ "quantity": s("qty"), "unit": s("unit") });
    }
    if has("ref") && has("ent") {
        return json!({ "entity": s("ent"), "id": s("ref") });
    }
    if has("rec") && has("fields") {
        return J::Object(pairs("fields"));
    }
    if has("event") && has("fields") {
        return J::Object(pairs("fields"));
    }
    if has("variant") {
        let fields = o
            .get("fields")
            .and_then(|f| f.as_array())
            .filter(|a| !a.is_empty());
        return match fields {
            None => s("variant"),
            Some(f) => {
                json!({ "variant": s("variant"), "fields": f.iter().map(plain).collect::<Vec<_>>() })
            }
        };
    }
    // a record's fields as the outbox keeps them: name → value
    J::Object(o.iter().map(|(k, v)| (k.clone(), plain(v))).collect())
}

/// The fields of an event (name → value, as the outbox keeps them) as plain JSON, each value
/// by [`plain`]: the names are the event's own, never read as the marks of a kind of value.
pub fn plain_fields(fields: &J) -> J {
    match fields {
        J::Object(o) => J::Object(o.iter().map(|(k, v)| (k.clone(), plain(v))).collect()),
        other => plain(other),
    }
}

/// `typerule-<commit>-<id>`: the same on every attempt of an event, and different for an event
/// that reuses the number of another after the database was restored to an earlier point (its
/// commit is not the same).
pub fn idempotency_key(due: &Due) -> String {
    let commit = due.commit.get(..16).unwrap_or(&due.commit);
    format!("typerule-{commit}-{}", due.id)
}

/// The fields of an event as its block reads them: with `idempotency_key`, the key it is sent
/// with, and `idempotency_uuid`, a UUID made from it (a field of the same name wins).
pub fn with_keys(fields: &J, key: &str) -> J {
    let mut f = fields.clone();
    if let Some(o) = f.as_object_mut() {
        o.entry("idempotency_key")
            .or_insert_with(|| J::String(key.to_string()));
        o.entry("idempotency_uuid")
            .or_insert_with(|| J::String(keys::uuid5(key)));
    }
    f
}

/// The text of a field of an event, as the outbox keeps it.
fn text_field(fields: &J, name: &str) -> Option<String> {
    match plain(fields.get(name)?) {
        J::String(s) => Some(s),
        J::Null => None,
        other => Some(other.to_string()),
    }
}

/// What the block of an `outbound … as e:` built for an event.
#[derive(Clone, Debug, PartialEq)]
pub enum Built {
    Http(request::Http),
    Email {
        to: String,
        subject: String,
        body: String,
        html: Option<String>,
        /// `attachments=[render(InvoicePdf(…))]`: name, type, bytes
        attachments: Vec<(String, String, Vec<u8>)>,
    },
    /// `write(path, content)`: a file; `insert(table, row)`: a row of an exchange table
    Put {
        file: bool,
        path: String,
        body: Vec<u8>,
    },
    /// `print(content)`: what a printer prints, its bytes (ZPL, text, a PDF) and their type
    Print {
        body: Vec<u8>,
        content_type: String,
    },
}

/// A pull of an `inbound` to make: a `GET` of `url` with the connection's authentication.
#[derive(Clone, Debug)]
pub struct Pull {
    pub inbound: String,
    /// a connection that is not HTTP (files, a database, a mailbox): the job that fetches,
    /// for the server or the agent that runs it; then `url` and the rest are not used
    pub job: Option<JobPull>,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub creds: Credentials,
    pub timeout: Duration,
    /// `GET`; `POST` with its body for a GraphQL query
    pub method: String,
    pub body: Vec<u8>,
    /// which page of the pull this is (`next …`)
    pub pager: Option<crate::engine::PageRun>,
    /// a queue or a stream to consume (`queue = "sqs"` on the connection): a round of its own,
    /// not this request
    pub queue: Option<Box<queue::Round>>,
}

/// The fetch of a pull of a connection that is not HTTP.
#[derive(Clone, Debug)]
pub struct JobPull {
    pub job: crate::transport::Job,
    pub agent: Option<String>,
    pub env: BTreeMap<String, String>,
    /// the tokens of its OAuth2 consent (a mailbox of Gmail, Microsoft 365): the server's only
    pub consent: Option<crate::oauth::Use>,
}

/// What a pull brought: an HTTP answer (status, body, `Retry-After`, the next page's `Link`),
/// or what a job fetched.
#[derive(Clone, Debug)]
pub enum PullResult {
    Http(Result<(u16, String, Option<u64>, Option<String>), String>),
    Job(crate::transport::Outcome),
}

/// Makes a pull: its HTTP request, or its job (here, or by its agent).
pub async fn pull(
    client: &reqwest::Client,
    p: &Pull,
    public_only: bool,
    agents: Option<&crate::agents::Agents>,
) -> PullResult {
    match &p.job {
        None => PullResult::Http(fetch(client, p, public_only).await),
        Some(j) => PullResult::Job(match (&j.agent, agents) {
            (None, _) => {
                crate::transport::run_with(&j.job, &j.env, public_only, j.consent.as_ref()).await
            }
            (Some(a), Some(q)) => q.run(a, &j.job).await,
            (Some(a), None) => {
                crate::transport::Outcome::Failed(crate::transport::Failed::Waiting(format!(
                    "the agent `{a}` runs it: this server has no agents"
                )))
            }
        }),
    }
}

/// The base url, the headers of authentication, the credentials and the timeout of an HTTP
/// connection: what a pull sends.
pub fn connection_request(
    manifest: &Manifest,
    env: &BTreeMap<String, String>,
    connection: &str,
) -> Result<Parts, String> {
    let (base, auth, creds, timeout) = auth::http_parts(manifest, env, connection)?;
    let mut headers = vec![
        ("User-Agent".to_string(), "TypeRule".to_string()),
        ("Accept".to_string(), "application/json".to_string()),
    ];
    headers.extend(auth);
    Ok((base, headers, creds, timeout))
}

/// What came of a pull: the status, the body (up to 16 MB), `Retry-After` in seconds and the
/// `Link` header.
pub async fn fetch(
    client: &reqwest::Client,
    pull: &Pull,
    public_only: bool,
) -> Result<(u16, String, Option<u64>, Option<String>), String> {
    let client = client_for(client, &pull.creds, public_only)?;
    let out = auth::Out {
        method: &pull.method,
        url: &pull.url,
        headers: &pull.headers,
        body: &pull.body,
        timeout: pull.timeout,
    };
    let resp = auth::send(&client, &out, &pull.creds, public_only)
        .await
        .map_err(Failure::text)?;
    let status = resp.status().as_u16();
    let retry_after = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    let link = resp
        .headers()
        .get(reqwest::header::LINK)
        .and_then(|v| v.to_str().ok()) // fallback: a header that is not text is none
        .map(str::to_string);
    let body = read_up_to(resp, 16 << 20).await;
    Ok((status, body, retry_after, link))
}

/// What a block's last expression gave (`Interp::request`), as a request.
pub fn built_of(v: &typerule_runtime::V) -> Result<Built, String> {
    use typerule_runtime::V;
    let V::Tuple(parts) = v else {
        return Err(format!("the block ended with {v}, not a request"));
    };
    let get = |k: &str| -> Option<String> {
        parts
            .iter()
            .find(|(n, _)| n.as_deref() == Some(k))
            .and_then(|(_, v)| match v {
                V::None => None,
                V::Text(t) => Some(t.to_string()),
                other => Some(other.to_string()),
            })
    };
    let method = get("method").ok_or("the block did not end with a request")?;
    if method == "WRITE" || method == "INSERT" {
        return Ok(Built::Put {
            file: method == "WRITE",
            path: get("path").unwrap_or_default(),
            // the bytes of a file of rows come a character per byte
            body: match get("encoding").as_deref() {
                Some("bytes") => get("body")
                    .unwrap_or_default()
                    .chars()
                    .map(|c| c as u32 as u8)
                    .collect(),
                _ => get("body").unwrap_or_default().into_bytes(),
            },
        });
    }
    if method == "PRINT" {
        let body = get("body").unwrap_or_default();
        return Ok(Built::Print {
            // a document's bytes come a character per byte
            body: match get("encoding").as_deref() {
                Some("bytes") => body.chars().map(|c| c as u32 as u8).collect(),
                _ => body.into_bytes(),
            },
            content_type: get("content_type").unwrap_or_else(|| "text/plain".into()),
        });
    }
    if method == "EMAIL" {
        // the documents attached: what `render(…)` gives, each its name, type and bytes
        let mut attachments = Vec::new();
        if let Some((_, V::List(items))) = parts
            .iter()
            .find(|(n, _)| n.as_deref() == Some("attachments"))
        {
            for it in items.iter() {
                let V::Tuple(f) = it else {
                    return Err(
                        "an attachment is a document: `attachments=[render(InvoicePdf(inv))]`"
                            .into(),
                    );
                };
                let field = |k: &str| {
                    f.iter()
                        .find(|(n, _)| n.as_deref() == Some(k))
                        .and_then(|(_, v)| match v {
                            V::Text(t) => Some(t.to_string()),
                            _ => None,
                        })
                };
                use base64::Engine as _;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(field("content").unwrap_or_default())
                    .map_err(|_| {
                        "an attachment is a document: `attachments=[render(InvoicePdf(inv))]`"
                            .to_string()
                    })?;
                attachments.push((
                    field("name").unwrap_or_else(|| "document".into()),
                    field("type").unwrap_or_else(|| "application/octet-stream".into()),
                    bytes,
                ));
            }
        }
        return Ok(Built::Email {
            to: get("to").ok_or("`email(…)` without `to`")?,
            subject: get("subject").unwrap_or_default(),
            body: get("body").unwrap_or_default(),
            html: get("html"),
            attachments,
        });
    }
    Ok(Built::Http(request::http_of(parts, method)?))
}

/// The plan of a due event of the outbound `(connection, path)`; `built`, what its block built
/// (`Err`: the block failed, and the event waits for a fixed deploy).
pub fn plan(
    manifest: &Manifest,
    env: &BTreeMap<String, String>,
    due: Due,
    connection: &str,
    path: Option<&str>,
    built: Option<Result<Built, String>>,
) -> Plan {
    let base = |send| Plan {
        id: due.id,
        event: due.event.clone(),
        connection: connection.to_string(),
        attempts: due.attempts,
        created_at: due.created_at.clone(),
        fields: due.fields.clone(),
        retry: Retry::default(),
        limits: manifest
            .connection(connection)
            .map(|c| c.limits)
            .unwrap_or_default(),
        batch: Vec::new(),
        send,
        key: idempotency_key(&due),
    };
    let value = |name: &str| -> Result<String, String> {
        manifest
            .value(env, name)
            .map(|s| s.to_string())
            .ok_or_else(|| format!("the variable {name} is not set where the app runs"))
    };
    let setting = |s: &Setting| -> Result<String, String> { s.resolve(value) };
    let Some(conn) = manifest.connection(connection) else {
        return base(Send::Broken(format!(
            "typerule.toml has no connection `{connection}`"
        )));
    };
    let built = match built {
        Some(Err(e)) => {
            return base(Send::Broken(format!(
                "the block of the outbound failed: {e} (fixed by a deploy)"
            )))
        }
        Some(Ok(b)) => Some(b),
        None => None,
    };
    let send = (|| -> Result<Send, String> {
        match &conn.kind {
            // an HTTP service of another network: the agent makes the request, with its values
            ConnectionKind::Http { .. } if conn.agent.is_some() => {
                let (method, path, body, content_type) = match &built {
                    Some(Built::Http(h)) => {
                        let (b, ctype, _) = request::body_bytes(h, &idempotency_key(&due), false)?;
                        (
                            h.method.clone(),
                            format!("{}{}", path.unwrap_or(""), h.path),
                            String::from_utf8(b).map_err(|_| {
                                "a binary body does not go through an agent".to_string()
                            })?,
                            ctype,
                        )
                    }
                    Some(_) => return Err("only a request goes through an HTTP connection".into()),
                    None => (
                        "POST".to_string(),
                        path.unwrap_or("").to_string(),
                        json!({
                            "id": due.id,
                            "event": due.event,
                            "tx": due.tx,
                            "created_at": format!("{}Z", due.created_at),
                            "data": plain_fields(&due.fields),
                        })
                        .to_string(),
                        Some("application/json".to_string()),
                    ),
                };
                let mut headers = vec![
                    (
                        "Content-Type".to_string(),
                        content_type.unwrap_or_else(|| "application/json".to_string()),
                    ),
                    ("TypeRule-Event".to_string(), due.event.clone()),
                    ("TypeRule-Delivery".to_string(), due.id.to_string()),
                ];
                if let ConnectionKind::Http {
                    idempotency_header: Some(h),
                    ..
                } = &conn.kind
                {
                    headers.push((h.clone(), idempotency_key(&due)));
                }
                Ok(Send::Job {
                    job: crate::transport::Job::Put {
                        conn: crate::transport::Conn::of(manifest, connection)?,
                        put: crate::transport::Put::Http {
                            method,
                            path,
                            headers,
                            body,
                        },
                    },
                    agent: conn.agent.clone(),
                    env: env.clone(),
                })
            }
            ConnectionKind::Http {
                idempotency_header,
                requests,
                ..
            } => http_send(
                manifest,
                env,
                connection,
                &due,
                path,
                built.as_ref(),
                idempotency_header,
                requests,
            ),
            ConnectionKind::Smtp {
                url,
                user,
                password,
                from,
                insecure,
            } => {
                let login = match (user, password) {
                    (Some(u), Some(p)) => Some((setting(u)?, value(p)?)),
                    _ => None,
                };
                let field = |n: &str| {
                    text_field(&due.fields, n)
                        .ok_or_else(|| format!("the event has no `{n}`: an email needs it"))
                };
                // what its block built, or the event's `to`, `subject` and `body`
                let (to, subject, body, html, attachments) = match &built {
                    Some(Built::Email {
                        to,
                        subject,
                        body,
                        html,
                        attachments,
                    }) => (
                        to.clone(),
                        subject.clone(),
                        body.clone(),
                        html.clone(),
                        attachments.clone(),
                    ),
                    Some(Built::Http { .. })
                    | Some(Built::Put { .. })
                    | Some(Built::Print { .. }) => {
                        return Err("only an email goes through an SMTP connection".into())
                    }
                    None => (
                        field("to")?,
                        field("subject")?,
                        field("body")?,
                        None,
                        Vec::new(),
                    ),
                };
                let url = setting(url)?;
                Ok(Send::Smtp {
                    plain: *insecure && url.starts_with("smtp://"),
                    url,
                    login,
                    from: setting(from)?,
                    to,
                    subject,
                    body,
                    html,
                    attachments,
                })
            }
            // a file, a row: a job for whoever runs the connection (the server, an agent)
            ConnectionKind::Files { .. } | ConnectionKind::Database { .. } => {
                let Some(Built::Put { file, path, body }) = &built else {
                    return Err(format!(
                        "`{connection}` takes {}: the block ends with it",
                        if conn.pulls() == "files" {
                            "`write(path, content)`"
                        } else {
                            "`insert(table, record)`"
                        }
                    ));
                };
                let put = if *file {
                    if path.is_empty() || path.contains("..") || path.starts_with('/') {
                        return Err(format!("the path `{path}` is a path in the connection's folder: no `..`, not from `/`"));
                    }
                    crate::transport::Put::File {
                        path: path.clone(),
                        body: body.clone(),
                    }
                } else {
                    crate::transport::Put::Row {
                        table: path.clone(),
                        row: serde_json::from_slice(body).map_err(|e| e.to_string())?,
                        key: idempotency_key(&due),
                    }
                };
                Ok(Send::Job {
                    job: crate::transport::Job::Put {
                        conn: crate::transport::Conn::of(manifest, connection)?,
                        put,
                    },
                    agent: conn.agent.clone(),
                    env: env.clone(),
                })
            }
            ConnectionKind::Mail { .. } => Err(format!(
                "`{connection}` is a mailbox read over IMAP: nothing is sent through it"
            )),
            // a print: a job for whoever runs the printer (an agent, in practice)
            ConnectionKind::Printer { .. } => {
                let Some(Built::Print { body, content_type }) = &built else {
                    return Err(format!(
                        "`{connection}` is a printer: the block ends with `print(content)`"
                    ));
                };
                Ok(Send::Job {
                    job: crate::transport::Job::Put {
                        conn: crate::transport::Conn::of(manifest, connection)?,
                        put: crate::transport::Put::Print {
                            body: body.clone(),
                            content_type: content_type.clone(),
                        },
                    },
                    agent: conn.agent.clone(),
                    env: env.clone(),
                })
            }
        }
    })();
    base(send.unwrap_or_else(Send::Broken))
}

/// The HTTP request of a due event through `connection`: what its block built, or the
/// envelope of the event, with the connection's headers and credentials.
#[allow(clippy::too_many_arguments)]
fn http_send(
    manifest: &Manifest,
    env: &BTreeMap<String, String>,
    connection: &str,
    due: &Due,
    path: Option<&str>,
    built: Option<&Built>,
    idempotency_header: &Option<String>,
    requests: &typerule_sema::manifest::Requests,
) -> Result<Send, String> {
    let (base, auth, creds, timeout) = auth::http_parts(manifest, env, connection)?;
    let mut reads = Reads {
        hold_on: requests.hold_on.clone(),
        ..Default::default()
    };
    let mut mine = Vec::new();
    let chunks = match &built {
        Some(Built::Http(h)) => h.upload.clone(),
        _ => None,
    };
    // the request its block built, or the envelope of the event
    let (method, url, body, content_type) = match &built {
        Some(Built::Http(h)) => {
            let (b, ctype, extra) = request::body_bytes(h, &idempotency_key(due), requests.soap12)?;
            reads.soap = h.soap.is_some();
            reads.graphql = h.graphql;
            mine.extend(extra);
            mine.extend(h.headers.iter().cloned());
            (
                h.method.clone(),
                request::address(&base, path, &h.path, &requests.allow_urls)?,
                b,
                ctype,
            )
        }
        Some(Built::Put { .. }) => {
            return Err("`write` and `insert` are for file and database connections".into())
        }
        Some(Built::Email { .. }) => {
            return Err("an email cannot go through an HTTP connection".into())
        }
        Some(Built::Print { .. }) => return Err("`print` is for printer connections".into()),
        None => (
            "POST".to_string(),
            request::address(&base, path, "", &[])?,
            json!({
                "id": due.id,
                "event": due.event,
                "tx": due.tx,
                "created_at": format!("{}Z", due.created_at),
                "data": plain_fields(&due.fields),
            })
            .to_string()
            .into_bytes(),
            Some("application/json".to_string()),
        ),
    };
    // a `get` and a `head` have no body, nor its type
    let mut headers = Vec::new();
    if !matches!(method.as_str(), "GET" | "HEAD") {
        headers.push((
            "Content-Type".to_string(),
            content_type.unwrap_or_else(|| "application/json".to_string()),
        ));
    }
    headers.extend([
        ("User-Agent".to_string(), "TypeRule".to_string()),
        ("TypeRule-Event".to_string(), due.event.clone()),
        ("TypeRule-Delivery".to_string(), due.id.to_string()),
    ]);
    if let Some(h) = idempotency_header {
        headers.push((h.clone(), idempotency_key(due)));
    }
    // the address of an upload session is its credential: the connection's are not sent
    // there (Graph refuses them); Dropbox's session is the connection's own API
    let ranges = chunks.as_ref().is_some_and(|c| c.dropbox.is_none());
    let creds = if ranges {
        Credentials {
            plain: creds.plain,
            ..Default::default()
        }
    } else {
        headers.extend(auth);
        creds
    };
    let mut reserved: Vec<&str> = idempotency_header.iter().map(String::as_str).collect();
    reserved.extend(requests.request_id.as_deref());
    reserved.extend(creds.token_at.as_ref().map(|(h, _)| h.as_str()));
    request::add_headers(&mut headers, &mine, &reserved)?;
    Ok(Send::Http {
        method,
        url,
        headers,
        body,
        creds: Box::new(creds),
        timeout,
        key_header: idempotency_header.clone(),
        reads,
        chunks,
    })
}

/// A duration said as a person would: `1 day`, `3 hours`, `90 s`.
pub fn human(s: u64) -> String {
    match s {
        s if s % 86_400 == 0 => format!("{} day{}", s / 86_400, if s == 86_400 { "" } else { "s" }),
        s if s % 3600 == 0 => format!("{} hour{}", s / 3600, if s == 3600 { "" } else { "s" }),
        s if s % 60 == 0 => format!("{} minute{}", s / 60, if s == 60 { "" } else { "s" }),
        s => format!("{s} s"),
    }
}

/// When the `window "02:00" .. "04:00"` of an outbound next opens after `now` (UTC), in the
/// project's zone (`zone`, an IANA name; UTC when empty): `None` when it is open now.
pub fn window_opens(
    zone: &str,
    window: &typerule_ir::Expr,
    now: chrono::NaiveDateTime,
) -> Option<chrono::NaiveDateTime> {
    use chrono::TimeZone;
    let typerule_ir::ExprKind::Binary { lhs, rhs, .. } = &window.kind else {
        return None;
    };
    let time = |e: &typerule_ir::Expr| match &e.kind {
        typerule_ir::ExprKind::Lit(typerule_ir::Lit::Str(s)) => {
            chrono::NaiveTime::parse_from_str(s, "%H:%M").ok()
        }
        _ => None,
    };
    let (from, to) = (time(lhs)?, time(rhs)?);
    let tz: chrono_tz::Tz = if zone.is_empty() {
        chrono_tz::UTC
    } else {
        zone.parse().unwrap_or(chrono_tz::UTC)
    };
    let local = tz.from_utc_datetime(&now).naive_local();
    let t = local.time();
    let open = if from <= to {
        t >= from && t < to
    } else {
        t >= from || t < to
    };
    if open {
        return None;
    }
    // the next time it opens: today at `from`, or tomorrow
    let day = if t < from {
        local.date()
    } else {
        local.date() + chrono::Duration::days(1)
    };
    let at = day.and_time(from);
    let utc = tz
        .from_local_datetime(&at)
        .earliest()
        .map(|d| d.naive_utc())
        .unwrap_or(at);
    Some(utc)
}

/// HMAC-SHA256 of `message` with `key`, in hex.
pub fn sign(key: &str, message: &str) -> String {
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(key.as_bytes()).expect("any key length");
    mac.update(message.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// The client for these credentials: the shared one, or (a certificate of the client, a
/// private authority) one of its own, kept for the next requests.
fn client_for(
    shared: &reqwest::Client,
    creds: &Credentials,
    public_only: bool,
) -> Result<reqwest::Client, String> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    if creds.identity.is_none() && creds.ca.is_none() {
        return Ok(shared.clone());
    }
    type Clients = Mutex<HashMap<(Option<String>, Option<String>, bool), reqwest::Client>>;
    static CLIENTS: OnceLock<Clients> = OnceLock::new();
    let key = (creds.identity.clone(), creds.ca.clone(), public_only);
    let clients = CLIENTS.get_or_init(Default::default);
    if let Some(c) = clients.lock().unwrap().get(&key) {
        return Ok(c.clone());
    }
    let mut b = builder(public_only);
    if let Some(pem) = &creds.identity {
        let id = reqwest::Identity::from_pem(pem.as_bytes()).map_err(|e| {
            format!("client_certificate is not a certificate with its private key, PEM: {e}")
        })?;
        b = b.identity(id);
    }
    if let Some(pem) = &creds.ca {
        let ca = reqwest::Certificate::from_pem(pem.as_bytes())
            .map_err(|e| format!("server_ca is not a certificate, PEM: {e}"))?;
        b = b.tls_certs_only([ca]);
    }
    let c = b
        .build()
        .map_err(|e| format!("the TLS settings of the connection: {e}"))?;
    let mut all = clients.lock().unwrap();
    // a value changed: the clients of the old one go
    if all.len() > 64 {
        all.clear();
    }
    all.insert(key, c.clone());
    Ok(c)
}

/// Whether an address is on the public internet: not private, loopback, link-local (the
/// clouds' metadata, `169.254.169.254`), shared (100.64/10), multicast, documentation or
/// reserved.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            !(v.is_private()
                || v.is_loopback()
                || v.is_link_local()
                || v.is_broadcast()
                || v.is_documentation()
                || v.is_unspecified()
                || v.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (o[1] & 0xfe) == 18)
                || o[0] >= 240)
        }
        IpAddr::V6(v) => {
            if let Some(v4) = v.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let s = v.segments();
            !(v.is_loopback()
                || v.is_unspecified()
                || v.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                || (s[0] == 0x2001 && s[1] == 0x0db8)
                || (s[0] == 0x64 && s[1] == 0xff9b)
                || s[0] == 0x2002
                || (s[0] == 0x2001 && s[1] == 0))
        }
    }
}

/// The addresses of `host` that may be connected to (all of them, or only public ones).
pub(crate) async fn addresses(
    host: &str,
    port: u16,
    public_only: bool,
) -> Result<Vec<SocketAddr>, String> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let all: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| format!("cannot resolve {host}: {e}"))?
            .collect(),
    };
    let ok: Vec<SocketAddr> = all
        .into_iter()
        .filter(|a| !public_only || is_public(a.ip()))
        .collect();
    if ok.is_empty() {
        return Err(format!(
            "{host} is not a public address: connections only go to the internet"
        ));
    }
    Ok(ok)
}

/// Resolves names for the HTTP client, keeping only public addresses (`public_only`).
struct PublicResolver;

impl reqwest::dns::Resolve for PublicResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs = addresses(&host, 0, true).await.map_err(
                |e| -> Box<dyn std::error::Error + std::marker::Send + Sync> { e.into() },
            )?;
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// The client every HTTP delivery of a host goes through: no redirects, no proxy from the
/// environment, and with `public_only` only public addresses.
pub fn http_client(public_only: bool) -> reqwest::Client {
    builder(public_only).build().expect("an HTTP client")
}

fn builder(public_only: bool) -> reqwest::ClientBuilder {
    let mut b = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10));
    if public_only {
        b = b.dns_resolver(std::sync::Arc::new(PublicResolver));
    }
    b
}

impl Failure {
    fn text(self) -> String {
        match self {
            Failure::Again(e)
            | Failure::Later(e, _)
            | Failure::Never(e)
            | Failure::Waiting(e)
            | Failure::Held(e) => e,
        }
    }
}

impl From<crate::transport::Failed> for Failure {
    fn from(f: crate::transport::Failed) -> Failure {
        match f {
            crate::transport::Failed::Again(e) => Failure::Again(e),
            crate::transport::Failed::Never(e) => Failure::Never(e),
            crate::transport::Failed::Waiting(e) => Failure::Waiting(e),
        }
    }
}

/// What failed, and whether it may work later.
pub(crate) enum Failure {
    Again(String),
    /// try again, not before this long (the receiver said so: `Retry-After`)
    Later(String, Duration),
    Never(String),
    /// it cannot be sent as configured: it waits for the configuration, without a time limit
    Waiting(String),
    /// the answer waits for a person (`hold on 428`)
    Held(String),
}

/// Runs a plan: what came of it, given when it was first emitted (after a day it is not tried
/// again).
pub async fn run(
    plan: &Plan,
    client: &reqwest::Client,
    public_only: bool,
    agents: Option<&crate::agents::Agents>,
) -> (Outcome, Attempt, Option<Answer>) {
    let started = std::time::Instant::now();
    let mut seen = Attempt {
        connection: plan.connection.clone(),
        ..Default::default()
    };
    let mut answer: Option<Answer> = None;
    let result = match &plan.send {
        Send::Broken(why) => Err(Failure::Waiting(why.clone())),
        Send::Job { job, agent, env } => {
            let outcome = match agent {
                None => crate::transport::run(job, env, public_only).await,
                Some(a) => match agents {
                    Some(q) => q.run(a, job).await,
                    None => crate::transport::Outcome::Failed(crate::transport::Failed::Waiting(
                        format!("the agent `{a}` runs it: this server has no agents"),
                    )),
                },
            };
            match outcome {
                crate::transport::Outcome::Answered {
                    status,
                    body,
                    retry_after,
                } => {
                    seen.status = Some(status);
                    let short: String = body.chars().take(500).collect();
                    seen.excerpt = (!short.trim().is_empty()).then_some(short);
                    answer = Some(Answer {
                        status,
                        headers: Vec::new(),
                        body: body.clone().into_bytes(),
                    });
                    if (200..300).contains(&status) {
                        Ok(())
                    } else {
                        let text: String = body.chars().take(200).collect();
                        let via = agent.as_deref().unwrap_or("the server");
                        Err(judge(
                            status,
                            retry_after.map(Duration::from_secs),
                            format!(
                                "answered {status} (through the agent `{via}`): {}",
                                text.trim()
                            ),
                        ))
                    }
                }
                crate::transport::Outcome::Put | crate::transport::Outcome::Fetched(_) => Ok(()),
                crate::transport::Outcome::Failed(f) => Err(match f {
                    crate::transport::Failed::Again(e) => Failure::Again(e),
                    crate::transport::Failed::Never(e) => Failure::Never(e),
                    crate::transport::Failed::Waiting(e) => Failure::Waiting(e),
                }),
            }
        }
        Send::Http {
            method,
            url,
            headers,
            body,
            creds,
            timeout,
            reads,
            chunks,
            ..
        } => match client_for(client, creds, public_only) {
            Err(e) => Err(Failure::Waiting(e)),
            Ok(client) if chunks.is_some() => {
                let c = chunks.as_ref().expect("the guard");
                let req = upload::Req {
                    url,
                    headers,
                    body,
                    creds,
                    timeout: *timeout,
                    public_only,
                };
                match upload::send(&client, &req, c).await {
                    Ok(resp) => answered(resp, url, reads, &mut seen, &mut answer).await,
                    Err(f) => Err(f),
                }
            }
            Ok(client) => {
                let out = auth::Out {
                    method,
                    url,
                    headers,
                    body,
                    timeout: *timeout,
                };
                match auth::send(&client, &out, creds, public_only).await {
                    Ok(resp) => answered(resp, url, reads, &mut seen, &mut answer).await,
                    Err(f) => Err(f),
                }
            }
        },
        Send::Smtp {
            url,
            login,
            from,
            to,
            subject,
            body,
            html,
            attachments,
            plain,
        } => {
            smtp(
                url,
                login.as_ref(),
                from,
                to,
                subject,
                body,
                html.as_deref(),
                attachments,
                *plain,
                public_only,
                &mut seen,
            )
            .await
        }
    };
    seen.duration_ms = started.elapsed().as_millis() as u64;
    (outcome(plan, result), seen, answer)
}

/// What a result means for the event: delivered, tried again when, or failed for good.
fn outcome(plan: &Plan, result: Result<(), Failure>) -> Outcome {
    match result {
        Ok(()) => Outcome::Delivered,
        Err(Failure::Never(e)) => Outcome::Failed { error: e },
        Err(Failure::Held(e)) => Outcome::Held { error: e },
        Err(f) => {
            let now = chrono::Utc::now().naive_utc();
            let (e, at_least, ages) = match f {
                Failure::Again(e) => (e, None, true),
                Failure::Later(e, d) => (e, Some(d), true),
                // a configuration to fix (a value missing where it runs) is no reason to give up
                Failure::Waiting(e) => (e, None, false),
                Failure::Never(_) | Failure::Held(_) => unreachable!(),
            };
            let first =
                chrono::NaiveDateTime::parse_from_str(&plan.created_at, "%Y-%m-%dT%H:%M:%S")
                    .unwrap_or(now);
            let r = plan.retry;
            let limit = chrono::Duration::try_seconds(r.for_s.min(10 * 365 * 86_400) as i64)
                .unwrap_or(chrono::Duration::days(3650));
            if ages && now - first > limit {
                return Outcome::Failed {
                    error: format!("{e} (tried for {})", human(r.for_s)),
                };
            }
            if ages && r.times.is_some_and(|n| plan.attempts + 1 >= n) {
                return Outcome::Failed {
                    error: format!("{e} (tried {} times)", plan.attempts + 1),
                };
            }
            // a jitter of its own, the same for the same event and attempt
            let jitter =
                ((plan.id.wrapping_mul(2654435761) ^ plan.attempts) % 1000) as f64 / 1000.0;
            let mut wait = typerule_store::deliveries::backoff_between(
                plan.attempts + 1,
                jitter,
                r.first_s,
                r.max_s,
            );
            if let Some(d) = at_least {
                wait = wait.max(d.min(Duration::from_secs(3600)));
            }
            let at = now + chrono::Duration::from_std(wait).unwrap_or_default();
            Outcome::Retry {
                at: at.format("%Y-%m-%dT%H:%M:%S").to_string(),
                error: e,
            }
        }
    }
}

/// What an answer means for the event: its status and excerpt in the log, its body for
/// `reply` when it is a success.
async fn answered(
    resp: reqwest::Response,
    url: &str,
    reads: &Reads,
    seen: &mut Attempt,
    answer: &mut Option<Answer>,
) -> Result<(), Failure> {
    let status = resp.status();
    seen.status = Some(status.as_u16());
    // `Retry-After` in seconds (a date is read as no hint)
    let retry_after = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_secs);
    let headers: Vec<(String, String)> = resp
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string()))) // fallback: a header that is not text is not shown
        .collect();
    // the whole answer (up to 1 MB) for the reactions, its beginning for the log
    let body = read_bytes(resp, answer::ANSWER_MAX).await;
    let text: String = String::from_utf8_lossy(&body).chars().take(500).collect();
    seen.excerpt = (!text.trim().is_empty()).then(|| text.clone());
    let got = Answer {
        status: status.as_u16(),
        headers,
        body,
    };
    let refused = answer::refusal(reads, &got, &host_of(url));
    *answer = Some(got);
    if let Some(f) = refused {
        return Err(f);
    }
    if status.is_success() {
        return Ok(());
    }
    let text: String = text.chars().take(200).collect();
    let code = status.as_u16();
    let msg = format!(
        "{} answered {code}{}",
        host_of(url),
        if text.trim().is_empty() {
            String::new()
        } else {
            format!(": {}", text.trim())
        }
    );
    Err(judge(code, retry_after, msg))
}

/// What an answer that is not a success means for the event: tried again (when), or failed.
fn judge(code: u16, retry_after: Option<Duration>, msg: String) -> Failure {
    match code {
        300..=399 => Failure::Never(format!(
            "{msg} (redirects are not followed: give the final url)"
        )),
        429 | 503 if retry_after.is_some() => Failure::Later(msg, retry_after.unwrap()),
        408 | 429 => Failure::Again(msg),
        // credentials refused: a token to renew, not a reason to drop the event
        401 | 403 => Failure::Again(format!(
            "{msg} (the connection's credentials were refused: check them)"
        )),
        500..=599 => Failure::Again(msg),
        _ => Failure::Never(msg),
    }
}

/// A request of an HTTP connection run by an agent (`transport::Put::Http`, `Ask::Http`): the
/// connection's url, authentication and signature with the values where it runs. Its status,
/// its body (up to 16 MB) and `Retry-After`; the server judges them.
pub(crate) async fn job_http(
    c: &crate::transport::Resolved,
    method: &str,
    path: &str,
    extra: &[(String, String)],
    body: &str,
    public_only: bool,
) -> Result<(u16, String, Option<u64>), crate::transport::Failed> {
    use crate::transport::Failed;
    let (base, auth, creds, timeout) =
        auth::http_parts(&c.manifest, &c.env, &c.connection.name).map_err(Failed::Waiting)?;
    if path.contains("..") || path.contains("://") || (!path.is_empty() && !path.starts_with('/')) {
        return Err(Failed::Never(format!(
            "`{path}` is not a path of the connection's url"
        )));
    }
    let url = format!("{base}{path}");
    let shared = http_client(public_only);
    let client = client_for(&shared, &creds, public_only).map_err(Failed::Waiting)?;
    let mut headers = vec![("User-Agent".to_string(), "TypeRule".to_string())];
    headers.extend(auth.iter().chain(extra).cloned());
    let out = auth::Out {
        method,
        url: &url,
        headers: &headers,
        body: body.as_bytes(),
        timeout,
    };
    let resp = auth::send(&client, &out, &creds, public_only)
        .await
        .map_err(|f| match f {
            Failure::Never(e) => Failed::Never(e),
            Failure::Waiting(e) => Failed::Waiting(e),
            other => Failed::Again(other.text()),
        })?;
    let status = resp.status().as_u16();
    let retry_after = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    Ok((status, read_up_to(resp, 16 << 20).await, retry_after))
}

/// A response's body, reading no more than `max` bytes of it.
async fn read_up_to(resp: reqwest::Response, max: usize) -> String {
    String::from_utf8_lossy(&read_bytes(resp, max).await).to_string()
}

/// A response's bytes, no more than `max` of them.
async fn read_bytes(mut resp: reqwest::Response, max: usize) -> Vec<u8> {
    let mut buf: Vec<u8> = Vec::new();
    while buf.len() < max {
        match resp.chunk().await {
            Ok(Some(c)) => buf.extend_from_slice(&c),
            _ => break,
        }
    }
    buf.truncate(max);
    buf
}

pub(crate) fn host_of(url: &str) -> String {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_string()))
        .unwrap_or_else(|| url.to_string())
}

fn root_cause(e: &dyn std::error::Error) -> String {
    let mut cur: &dyn std::error::Error = e;
    while let Some(next) = cur.source() {
        cur = next;
    }
    cur.to_string()
}

#[allow(clippy::too_many_arguments)]
async fn smtp(
    url: &str,
    login: Option<&(String, String)>,
    from: &str,
    to: &str,
    subject: &str,
    body: &str,
    html: Option<&str>,
    attachments: &[(String, String, Vec<u8>)],
    plain: bool,
    public_only: bool,
    seen: &mut Attempt,
) -> Result<(), Failure> {
    use lettre::transport::smtp::client::{Tls, TlsParameters};
    use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
    let (wrapper, rest) = if let Some(r) = url.strip_prefix("smtps://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("smtp://") {
        (false, r)
    } else {
        return Err(Failure::Never(format!(
            "{url} is not an smtp:// or smtps:// url"
        )));
    };
    let hostport = rest.split('/').next().unwrap_or(rest);
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() => (h.to_string(), p.parse().unwrap()),
        _ => (hostport.to_string(), if wrapper { 465 } else { 587 }),
    };
    let message = Message::builder()
        .from(
            from.parse()
                .map_err(|e| Failure::Never(format!("the sender {from}: {e}")))?,
        )
        .to(to
            .parse()
            .map_err(|e| Failure::Never(format!("the address {to}: {e}")))?)
        .subject(subject);
    use lettre::message::{header::ContentType, Attachment, MultiPart, SinglePart};
    let message = if attachments.is_empty() {
        match html {
            None => message
                .header(ContentType::TEXT_PLAIN)
                .body(body.to_string()),
            Some(h) => message.multipart(MultiPart::alternative_plain_html(
                body.to_string(),
                h.to_string(),
            )),
        }
    } else {
        // the text (and HTML), then each document attached
        let mut mixed = match html {
            None => MultiPart::mixed().singlepart(SinglePart::plain(body.to_string())),
            Some(h) => MultiPart::mixed().multipart(MultiPart::alternative_plain_html(
                body.to_string(),
                h.to_string(),
            )),
        };
        for (name, ctype, bytes) in attachments {
            let ct = ContentType::parse(ctype)
                .unwrap_or(ContentType::parse("application/octet-stream").expect("a type"));
            mixed = mixed.singlepart(Attachment::new(name.clone()).body(bytes.clone(), ct));
        }
        message.multipart(mixed)
    }
    .map_err(|e| Failure::Never(format!("the email: {e}")))?;
    // connect to an address checked here, with the certificate checked for the name
    let addr = addresses(&host, port, public_only)
        .await
        .map_err(Failure::Again)?
        .remove(0);
    let tls =
        TlsParameters::new(host.clone()).map_err(|e| Failure::Never(format!("{host}: {e}")))?;
    let mut b = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(addr.ip().to_string())
        .port(port)
        .timeout(Some(Duration::from_secs(30)))
        .tls(if plain {
            Tls::None
        } else if wrapper {
            Tls::Wrapper(tls)
        } else {
            Tls::Required(tls)
        });
    if let Some((u, p)) = login {
        b = b.credentials(lettre::transport::smtp::authentication::Credentials::new(
            u.clone(),
            p.clone(),
        ));
    }
    match b.build().send(message).await {
        Ok(r) => {
            seen.status = Some(u16::from(r.code()));
            seen.excerpt = Some(r.message().collect::<Vec<_>>().join(" "));
            Ok(())
        }
        Err(e) if e.is_permanent() => Err(Failure::Never(format!("{host}: {e}"))),
        Err(e) => Err(Failure::Again(format!("{host}: {e}"))),
    }
}

#[cfg(all(test, feature = "private-tests"))]
#[rustfmt::skip]
#[path = "../../../../core-tests/crates/typerule-server/src/deliver.tests.rs"]
mod tests;
