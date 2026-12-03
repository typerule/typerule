//! The queues and streams an `inbound` consumes: its HTTP connection says which (`queue =
//! "sqs"`, `"service-bus"`, `"pubsub"`, `"cometd"`) and its `pull "…" every D` names the queue,
//! the subscription or the channel. A round, at the pull's interval, takes messages a batch at a
//! time; the engine keeps each batch in the inbox (`Job::Queued`), and only then is it deleted or
//! acknowledged at the queue. A stream (Salesforce's Streaming API) is not acknowledged: its
//! replay id is the cursor, kept with the messages in the same write.
//!
//! | Queue | Take | Once kept |
//! |---|---|---|
//! | Amazon SQS (JSON protocol) | `AmazonSQS.ReceiveMessage`, 10 at a time, a short long poll | `AmazonSQS.DeleteMessageBatch` |
//! | Azure Service Bus (REST) | `POST …/messages/head`, peek-lock, one at a time | `DELETE` of the lock (complete) |
//! | Google Pub/Sub | `POST …:pull`, 100 at a time | `POST …:acknowledge` |
//! | CometD / Bayeux (Salesforce) | handshake, subscribe from the replay id, connect until no events | the replay id moved; disconnect |
//!
//! Each message is read as one JSON document, the same for every queue: `id` (the queue's id
//! of the message), `body` (JSON when it is, else text; base64 when it is not UTF-8; an SNS
//! envelope's `Message` read as JSON too), `attributes` (texts) and `sent_at`. Nothing that
//! changes when the queue gives the message again (a receipt, a count of deliveries) is in
//! it: the same message is the same document, a duplicate of its key.

use super::auth::{self, Credentials};
use super::{client_for, read_bytes, Failure};
use base64::Engine as _;
use serde_json::{json, Map, Value as J};
use std::time::Duration;
use typerule_sema::manifest::Queue;

/// The most messages one round takes; a round that takes as many lets the next one start at
/// once.
pub const PER_ROUND: usize = 100;

/// A round of an inbound that consumes a queue: where, and with what credentials.
#[derive(Clone, Debug)]
pub struct Round {
    pub queue: Queue,
    /// the connection's url: SQS's endpoint, the Service Bus namespace, Pub/Sub's API, the
    /// CometD endpoint
    pub base: String,
    /// what the pull names: the queue's path, the subscription, the channel
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub creds: Credentials,
    pub timeout: Duration,
    /// a stream's last replay id kept
    pub cursor: Option<String>,
}

/// A message taken: its document and, for a stream, its replay id.
#[derive(Clone, Debug)]
pub struct Message {
    pub id: Option<String>,
    pub doc: Vec<u8>,
    pub replay: Option<i64>,
}

/// What deletes or acknowledges a message at its queue once it is kept.
#[derive(Clone, Debug)]
pub enum Ack {
    /// SQS: the receipt handle
    Receipt(String),
    /// Service Bus: the address of the lock
    Lock(String),
    /// Pub/Sub: the ack id
    AckId(String),
}

/// A batch taken: its messages, what settles them, whether more may wait.
#[derive(Clone, Debug, Default)]
pub struct Batch {
    pub messages: Vec<Message>,
    pub acks: Vec<Ack>,
    pub more: bool,
    /// what went wrong but did not stop it (a replay id no longer kept)
    pub problem: Option<String>,
}

/// What a round of a stream holds between its requests: the client's id, the cookies the
/// server set (Salesforce's need them back), how many connects.
#[derive(Clone, Debug, Default)]
pub struct Session {
    client_id: Option<String>,
    cookies: Vec<(String, String)>,
    connects: u32,
}

/// How long a receive waits for a message when there is none: a few seconds, never a
/// connection held open between rounds, so that an app with nothing to do can sleep.
fn wait_of(r: &Round) -> Duration {
    Duration::from_secs(5)
        .min(r.timeout / 2)
        .max(Duration::from_secs(1))
}

/// A request of the round with the connection's credentials: its status, headers and body.
#[allow(clippy::too_many_arguments)]
async fn send(
    client: &reqwest::Client,
    r: &Round,
    public_only: bool,
    method: &str,
    url: &str,
    extra: &[(String, String)],
    body: &[u8],
    timeout: Duration,
) -> Result<(u16, reqwest::header::HeaderMap, Vec<u8>), String> {
    let client = client_for(client, &r.creds, public_only)?;
    let mut headers = r.headers.clone();
    headers.retain(|(k, _)| !extra.iter().any(|(e, _)| e.eq_ignore_ascii_case(k)));
    headers.extend(extra.iter().cloned());
    let out = auth::Out {
        method,
        url,
        headers: &headers,
        body,
        timeout,
    };
    let resp = auth::send(&client, &out, &r.creds, public_only)
        .await
        .map_err(Failure::text)?;
    let status = resp.status().as_u16();
    let h = resp.headers().clone();
    Ok((status, h, read_bytes(resp, 16 << 20).await))
}

fn refused(what: &str, status: u16, body: &[u8]) -> String {
    let text: String = String::from_utf8_lossy(body).chars().take(300).collect();
    format!("{what} answered {status}: {}", text.trim())
}

/// A body as the document has it: JSON when it is an object or a list, else text (base64 when
/// it is not UTF-8). An SNS notification's `Message` that is JSON is read as JSON as well.
fn body_value(b: &[u8]) -> J {
    let Ok(text) = std::str::from_utf8(b) else {
        return J::String(base64::engine::general_purpose::STANDARD.encode(b));
    };
    let t = text.trim_start();
    if !(t.starts_with('{') || t.starts_with('[')) {
        return J::String(text.to_string());
    }
    let Ok(mut j) = serde_json::from_str::<J>(text) else {
        return J::String(text.to_string());
    };
    if j["Type"] == "Notification" {
        let inner = j["Message"].as_str().and_then(|m| {
            let m = m.trim_start();
            (m.starts_with('{') || m.starts_with('['))
                .then(|| serde_json::from_str::<J>(m).ok()) // fallback: a Message that is not JSON stays text
                .flatten()
        });
        if let Some(inner) = inner {
            j["Message"] = inner;
        }
    }
    j
}

fn document(
    id: Option<&str>,
    body: J,
    attributes: Map<String, J>,
    sent_at: Option<String>,
) -> Vec<u8> {
    json!({ "id": id, "body": body, "attributes": attributes, "sent_at": sent_at })
        .to_string()
        .into_bytes()
}

fn stamp(t: chrono::DateTime<chrono::Utc>) -> String {
    t.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// An instant written in milliseconds since 1970, RFC 3339 or an HTTP date, in UTC.
fn instant(v: &J) -> Option<String> {
    let ms = v.as_str().and_then(|s| s.parse::<i64>().ok()); // fallback: not a number, maybe a date
    if let Some(ms) = v.as_i64().or(ms) {
        return chrono::DateTime::from_timestamp_millis(ms).map(stamp);
    }
    let s = v.as_str()?;
    chrono::DateTime::parse_from_rfc3339(s)
        .or_else(|_| chrono::DateTime::parse_from_rfc2822(s))
        .ok() // fallback: a time the queue writes otherwise is no time
        .map(|t| stamp(t.with_timezone(&chrono::Utc)))
}

fn json_of(body: &[u8], what: &str) -> Result<J, String> {
    if body.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(json!({}));
    }
    serde_json::from_slice(body).map_err(|e| format!("{what} did not answer JSON: {e}"))
}

/// Takes a batch: the first of a stream's round makes its handshake and subscribes.
pub async fn receive(
    client: &reqwest::Client,
    r: &Round,
    public_only: bool,
    s: &mut Session,
) -> Result<Batch, String> {
    match r.queue {
        Queue::Sqs => sqs_receive(client, r, public_only).await,
        Queue::ServiceBus => bus_receive(client, r, public_only).await,
        Queue::PubSub => pubsub_receive(client, r, public_only).await,
        Queue::Cometd => cometd_receive(client, r, public_only, s).await,
    }
}

/// Deletes or acknowledges what was kept. `Ok(Some(..))`: some could not be, and will come
/// again (duplicates of their key).
pub async fn ack(
    client: &reqwest::Client,
    r: &Round,
    public_only: bool,
    acks: &[Ack],
) -> Result<Option<String>, String> {
    if acks.is_empty() {
        return Ok(None);
    }
    match r.queue {
        Queue::Sqs => sqs_delete(client, r, public_only, acks).await,
        Queue::ServiceBus => bus_complete(client, r, public_only, acks).await,
        Queue::PubSub => pubsub_ack(client, r, public_only, acks).await,
        Queue::Cometd => Ok(None),
    }
}

/// The end of a round: a stream's client disconnects (whatever the answer).
pub async fn close(client: &reqwest::Client, r: &Round, public_only: bool, s: &Session) {
    if let (Queue::Cometd, Some(id)) = (r.queue, &s.client_id) {
        let m = json!([{ "channel": "/meta/disconnect", "clientId": id }]);
        let _ = cometd_post(client, r, public_only, s, &m, r.timeout).await; // fallback: a stream not told goodbye drops the client by itself
    }
}

// ---- Amazon SQS -----------------------------------------------------------------------------

fn sqs_target(action: &str) -> Vec<(String, String)> {
    vec![
        ("Content-Type".into(), "application/x-amz-json-1.0".into()),
        ("X-Amz-Target".into(), format!("AmazonSQS.{action}")),
    ]
}

fn sqs_urls(r: &Round) -> (String, String) {
    let base = r.base.trim_end_matches('/');
    (format!("{base}/"), format!("{base}{}", r.path))
}

async fn sqs_receive(
    client: &reqwest::Client,
    r: &Round,
    public_only: bool,
) -> Result<Batch, String> {
    let (endpoint, queue) = sqs_urls(r);
    let wait = wait_of(r);
    let body = json!({
        "QueueUrl": queue,
        "MaxNumberOfMessages": 10,
        "WaitTimeSeconds": wait.as_secs(),
        "MessageAttributeNames": ["All"],
        "MessageSystemAttributeNames": ["SentTimestamp"],
    });
    let (status, _, got) = send(
        client,
        r,
        public_only,
        "POST",
        &endpoint,
        &sqs_target("ReceiveMessage"),
        body.to_string().as_bytes(),
        r.timeout.max(wait + Duration::from_secs(5)),
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(refused("SQS", status, &got));
    }
    let doc = json_of(&got, "SQS")?;
    let mut b = Batch::default();
    for m in doc["Messages"].as_array().into_iter().flatten() {
        let Some(receipt) = m["ReceiptHandle"].as_str() else {
            continue;
        };
        let mut attributes = Map::new();
        for (k, v) in m["MessageAttributes"].as_object().into_iter().flatten() {
            let value = v["StringValue"].as_str().or(v["BinaryValue"].as_str());
            attributes.insert(k.clone(), json!(value));
        }
        let id = m["MessageId"].as_str();
        let body = body_value(m["Body"].as_str().unwrap_or("").as_bytes()); // fallback: a message without a body is empty text
        b.messages.push(Message {
            id: id.map(str::to_string),
            doc: document(
                id,
                body,
                attributes,
                instant(&m["Attributes"]["SentTimestamp"]),
            ),
            replay: None,
        });
        b.acks.push(Ack::Receipt(receipt.to_string()));
    }
    b.more = b.messages.len() == 10;
    Ok(b)
}

async fn sqs_delete(
    client: &reqwest::Client,
    r: &Round,
    public_only: bool,
    acks: &[Ack],
) -> Result<Option<String>, String> {
    let (endpoint, queue) = sqs_urls(r);
    let receipts: Vec<&str> = acks
        .iter()
        .filter_map(|a| match a {
            Ack::Receipt(h) => Some(h.as_str()),
            _ => None,
        })
        .collect();
    let mut failed = 0;
    for chunk in receipts.chunks(10) {
        let entries: Vec<J> = chunk
            .iter()
            .enumerate()
            .map(|(i, h)| json!({ "Id": i.to_string(), "ReceiptHandle": h }))
            .collect();
        let body = json!({ "QueueUrl": queue, "Entries": entries });
        let (status, _, got) = send(
            client,
            r,
            public_only,
            "POST",
            &endpoint,
            &sqs_target("DeleteMessageBatch"),
            body.to_string().as_bytes(),
            r.timeout,
        )
        .await?;
        if !(200..300).contains(&status) {
            return Err(refused("SQS", status, &got));
        }
        failed += json_of(&got, "SQS")?["Failed"]
            .as_array()
            .map_or(0, |f| f.len());
    }
    Ok((failed > 0).then(|| {
        format!("{failed} messages kept were not deleted from the queue: they come again, as duplicates")
    }))
}

// ---- Azure Service Bus ----------------------------------------------------------------------

/// The headers a Service Bus answer has besides the custom properties of the message.
const BUS_HEADERS: &[&str] = &[
    "brokerproperties",
    "location",
    "content-type",
    "content-length",
    "date",
    "server",
    "transfer-encoding",
    "connection",
    "strict-transport-security",
    "set-cookie",
];

async fn bus_receive(
    client: &reqwest::Client,
    r: &Round,
    public_only: bool,
) -> Result<Batch, String> {
    let base = r.base.trim_end_matches('/');
    let origin = super::host_of(base);
    let wait = wait_of(r);
    let mut b = Batch::default();
    // one message a request: up to ten in a batch, the first waiting for one
    while b.messages.len() < 10 {
        let t = if b.messages.is_empty() {
            wait.as_secs()
        } else {
            1
        };
        let url = format!("{base}{}/messages/head?timeout={t}", r.path);
        let (status, h, got) = send(
            client,
            r,
            public_only,
            "POST",
            &url,
            &[],
            &[],
            r.timeout.max(Duration::from_secs(t + 5)),
        )
        .await?;
        if status == 204 {
            break;
        }
        if status != 201 && status != 200 {
            return Err(refused("Service Bus", status, &got));
        }
        let props: J = h
            .get("brokerproperties")
            .and_then(|v| v.to_str().ok()) // fallback: not text, as if not sent
            .and_then(|v| serde_json::from_str(v).ok()) // fallback: not JSON, as if not sent
            .unwrap_or(J::Null); // fallback: no broker properties: a message without an id
        let mut attributes = Map::new();
        for k in [
            "Label",
            "CorrelationId",
            "SessionId",
            "To",
            "ReplyTo",
            "SequenceNumber",
        ] {
            match &props[k] {
                J::String(v) => {
                    attributes.insert(k.into(), json!(v));
                }
                J::Number(n) => {
                    attributes.insert(k.into(), json!(n.to_string()));
                }
                _ => {}
            }
        }
        // the custom properties: the other headers, a text in quotes
        for (k, v) in &h {
            let name = k.as_str();
            let Ok(v) = v.to_str() else { continue };
            if BUS_HEADERS.contains(&name) || name.starts_with("x-ms-") {
                continue;
            }
            if let Some(text) = v.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
                attributes.insert(name.to_string(), json!(text));
            }
        }
        let id = props["MessageId"].as_str();
        let lock = props["LockToken"].as_str();
        // the lock completed where the message is: the address given, on the namespace only
        let at = h
            .get("location")
            .and_then(|v| v.to_str().ok()) // fallback: not text: the lock's address is made
            .filter(|l| super::host_of(l) == origin && l.starts_with("http"))
            .map(str::to_string)
            .or_else(|| Some(format!("{base}{}/messages/{}/{}", r.path, id?, lock?)));
        let Some(at) = at else {
            return Err("Service Bus gave a message without its lock (peek-lock)".into());
        };
        b.messages.push(Message {
            id: id.map(str::to_string),
            doc: document(
                id,
                body_value(&got),
                attributes,
                instant(&props["EnqueuedTimeUtc"]),
            ),
            replay: None,
        });
        b.acks.push(Ack::Lock(at));
    }
    b.more = b.messages.len() == 10;
    Ok(b)
}

async fn bus_complete(
    client: &reqwest::Client,
    r: &Round,
    public_only: bool,
    acks: &[Ack],
) -> Result<Option<String>, String> {
    let mut lost = 0;
    for a in acks {
        let Ack::Lock(url) = a else { continue };
        let (status, _, got) =
            send(client, r, public_only, "DELETE", url, &[], &[], r.timeout).await?;
        match status {
            200..=299 => {}
            // the lock expired meanwhile: the message is given again
            404 | 410 => lost += 1,
            _ => return Err(refused("Service Bus", status, &got)),
        }
    }
    Ok((lost > 0).then(|| {
        format!("{lost} messages kept had lost their lock: they come again, as duplicates")
    }))
}

// ---- Google Pub/Sub -------------------------------------------------------------------------

async fn pubsub_receive(
    client: &reqwest::Client,
    r: &Round,
    public_only: bool,
) -> Result<Batch, String> {
    let url = format!("{}{}:pull", r.base.trim_end_matches('/'), r.path);
    let wait = wait_of(r);
    let json_type = [("Content-Type".to_string(), "application/json".to_string())];
    let body = json!({ "maxMessages": 100 }).to_string();
    // a pull may wait for messages longer than a round does: as long as that, nothing came
    let asked = send(
        client,
        r,
        public_only,
        "POST",
        &url,
        &json_type,
        body.as_bytes(),
        r.timeout.max(wait + Duration::from_secs(10)),
    );
    let Ok(answer) = tokio::time::timeout(wait + Duration::from_secs(5), asked).await else {
        return Ok(Batch::default());
    };
    let (status, _, got) = answer?;
    if !(200..300).contains(&status) {
        return Err(refused("Pub/Sub", status, &got));
    }
    let doc = json_of(&got, "Pub/Sub")?;
    let mut b = Batch::default();
    for rm in doc["receivedMessages"].as_array().into_iter().flatten() {
        let Some(ack) = rm["ackId"].as_str() else {
            continue;
        };
        let m = &rm["message"];
        let data = base64::engine::general_purpose::STANDARD
            .decode(m["data"].as_str().unwrap_or("")) // fallback: a message of attributes alone has no data
            .map_err(|e| format!("Pub/Sub gave data that is not base64: {e}"))?;
        let attributes = m["attributes"].as_object().cloned().unwrap_or_default(); // fallback: no attributes
        let id = m["messageId"].as_str();
        b.messages.push(Message {
            id: id.map(str::to_string),
            doc: document(
                id,
                body_value(&data),
                attributes,
                instant(&m["publishTime"]),
            ),
            replay: None,
        });
        b.acks.push(Ack::AckId(ack.to_string()));
    }
    b.more = b.messages.len() == 100;
    Ok(b)
}

async fn pubsub_ack(
    client: &reqwest::Client,
    r: &Round,
    public_only: bool,
    acks: &[Ack],
) -> Result<Option<String>, String> {
    let url = format!("{}{}:acknowledge", r.base.trim_end_matches('/'), r.path);
    let ids: Vec<&str> = acks
        .iter()
        .filter_map(|a| match a {
            Ack::AckId(i) => Some(i.as_str()),
            _ => None,
        })
        .collect();
    let json_type = [("Content-Type".to_string(), "application/json".to_string())];
    let body = json!({ "ackIds": ids }).to_string();
    let (status, _, got) = send(
        client,
        r,
        public_only,
        "POST",
        &url,
        &json_type,
        body.as_bytes(),
        r.timeout,
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(refused("Pub/Sub", status, &got));
    }
    Ok(None)
}

// ---- CometD (Salesforce's Streaming API) ----------------------------------------------------

/// The channel and the replay id a first subscription starts from: `-2` (every event kept)
/// when the pull says `?replay=-2`, else `-1` (only new ones).
fn channel_of(path: &str) -> (&str, i64) {
    match path.strip_suffix("?replay=-2") {
        Some(c) => (c, -2),
        None => (path, -1),
    }
}

async fn cometd_post(
    client: &reqwest::Client,
    r: &Round,
    public_only: bool,
    s: &Session,
    messages: &J,
    timeout: Duration,
) -> Result<(Vec<J>, Vec<(String, String)>), String> {
    let mut extra = vec![("Content-Type".to_string(), "application/json".to_string())];
    if !s.cookies.is_empty() {
        let c: Vec<String> = s.cookies.iter().map(|(k, v)| format!("{k}={v}")).collect();
        extra.push(("Cookie".into(), c.join("; ")));
    }
    let body = messages.to_string();
    let (status, h, got) = send(
        client,
        r,
        public_only,
        "POST",
        &r.base,
        &extra,
        body.as_bytes(),
        timeout,
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(refused("the stream", status, &got));
    }
    let cookies = h
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok()) // fallback: a cookie that is not text is not sent back
        .filter_map(|v| v.split(';').next()?.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    match json_of(&got, "the stream")? {
        J::Array(a) => Ok((a, cookies)),
        other => Ok((vec![other], cookies)),
    }
}

fn keep_cookies(s: &mut Session, got: Vec<(String, String)>) {
    for (k, v) in got {
        s.cookies.retain(|(n, _)| *n != k);
        s.cookies.push((k, v));
    }
}

/// The answer to a meta message of `channel`: refused, its error.
fn meta<'a>(answers: &'a [J], channel: &str) -> Result<&'a J, String> {
    let a = answers
        .iter()
        .find(|a| a["channel"] == channel)
        .ok_or(format!("the stream did not answer {channel}"))?;
    if a["successful"] == true {
        Ok(a)
    } else {
        Err(format!(
            "the stream refused {channel}: {}",
            a["error"].as_str().unwrap_or("no reason given") // fallback: an error without its text
        ))
    }
}

async fn cometd_receive(
    client: &reqwest::Client,
    r: &Round,
    public_only: bool,
    s: &mut Session,
) -> Result<Batch, String> {
    let (channel, first) = channel_of(&r.path);
    let mut b = Batch::default();
    if s.client_id.is_none() {
        let hello = json!([{
            "channel": "/meta/handshake", "version": "1.0", "minimumVersion": "1.0",
            "supportedConnectionTypes": ["long-polling"], "ext": { "replay": true },
        }]);
        let (answers, cookies) = cometd_post(client, r, public_only, s, &hello, r.timeout).await?;
        keep_cookies(s, cookies);
        let id = meta(&answers, "/meta/handshake")?["clientId"]
            .as_str()
            .ok_or("the stream's handshake gave no clientId")?
            .to_string();
        s.client_id = Some(id.clone());
        let from = r
            .cursor
            .as_deref()
            .and_then(|c| c.parse::<i64>().ok()) // fallback: no replay id kept: from where the pull says
            .unwrap_or(first);
        let subscribe = |replay: i64| {
            json!([{
                "channel": "/meta/subscribe", "clientId": id, "subscription": channel,
                "ext": { "replay": { channel: replay } },
            }])
        };
        let (answers, cookies) =
            cometd_post(client, r, public_only, s, &subscribe(from), r.timeout).await?;
        keep_cookies(s, cookies);
        if let Err(e) = meta(&answers, "/meta/subscribe") {
            // a replay id older than what the stream keeps (three days): from what it keeps
            if from < 0 || !e.to_ascii_lowercase().contains("replay") {
                return Err(e);
            }
            let (answers, cookies) =
                cometd_post(client, r, public_only, s, &subscribe(-2), r.timeout).await?;
            keep_cookies(s, cookies);
            meta(&answers, "/meta/subscribe")?;
            b.problem = Some(format!("the replay id {from} is no longer kept by the stream: every event it keeps taken again, those between may be lost"));
        }
    }
    let id = s.client_id.clone().unwrap_or_default(); // fallback: set by the handshake above

    // the first connect is answered at once; the next wait a little for events
    let wait_ms = if s.connects == 0 {
        0
    } else {
        wait_of(r).as_millis() as u64
    };
    let connect = json!([{
        "channel": "/meta/connect", "clientId": id, "connectionType": "long-polling",
        "advice": { "timeout": wait_ms },
    }]);
    let wait = Duration::from_millis(wait_ms);
    let first_connect = s.connects == 0;
    s.connects += 1;
    let asked = cometd_post(
        client,
        r,
        public_only,
        s,
        &connect,
        r.timeout.max(wait + Duration::from_secs(10)),
    );
    // a server that holds the connect longer than asked: nothing came meanwhile
    let Ok(answer) = tokio::time::timeout(wait + Duration::from_secs(5), asked).await else {
        return Ok(b);
    };
    let (answers, cookies) = answer?;
    keep_cookies(s, cookies);
    meta(&answers, "/meta/connect")?;
    for m in answers.iter().filter(|m| m["channel"] == channel) {
        let data = &m["data"];
        let Some(replay) = data["event"]["replayId"].as_i64() else {
            continue;
        };
        let payload = data["payload"].clone();
        let mut attributes = Map::new();
        attributes.insert("channel".into(), json!(channel));
        attributes.insert("replay_id".into(), json!(replay.to_string()));
        if let Some(u) = data["event"]["EventUuid"].as_str() {
            attributes.insert("event_uuid".into(), json!(u));
        }
        let sent = instant(&data["event"]["createdDate"])
            .or_else(|| instant(&payload["CreatedDate"]))
            .or_else(|| instant(&payload["ChangeEventHeader"]["commitTimestamp"]));
        let id = replay.to_string();
        b.messages.push(Message {
            id: Some(id.clone()),
            doc: document(Some(&id), payload, attributes, sent),
            replay: Some(replay),
        });
    }
    b.more = first_connect || !b.messages.is_empty();
    Ok(b)
}
