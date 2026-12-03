//! A file sent in pieces (`upload(…)` in an outbound): `PUT`s of ranges with `Content-Range`
//! to an upload session's address (Microsoft Graph's `createUploadSession`, Google Drive's
//! resumable uploads), or Dropbox's upload session (`start`, `append_v2`, `finish`). The pieces
//! go one after the other in one attempt; one refused fails the attempt, which starts again
//! from the first piece. The last answer is the delivery's.

use super::auth::{self, Credentials, Out};
use super::request::Chunks;
use super::Failure;
use serde_json::json;
use std::time::Duration;

/// The request of an upload: where, its headers, the file's bytes.
pub(super) struct Req<'a> {
    pub url: &'a str,
    pub headers: &'a [(String, String)],
    pub body: &'a [u8],
    pub creds: &'a Credentials,
    pub timeout: Duration,
    pub public_only: bool,
}

/// Sends the pieces; the answer of the last one (or of one refused).
pub(super) async fn send(
    client: &reqwest::Client,
    r: &Req<'_>,
    c: &Chunks,
) -> Result<reqwest::Response, Failure> {
    match &c.dropbox {
        Some(commit) => dropbox(client, r, c.size.max(1), commit).await,
        None => ranges(client, r, c.size.max(1)).await,
    }
}

async fn put(
    client: &reqwest::Client,
    r: &Req<'_>,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Result<reqwest::Response, Failure> {
    let out = Out {
        method,
        url,
        headers,
        body,
        timeout: r.timeout,
    };
    auth::send(client, &out, r.creds, r.public_only).await
}

/// `PUT`s of `Content-Range: bytes a-b/total`; a piece taken is answered 202 (Graph) or 308
/// (Drive), the last 200 or 201.
async fn ranges(
    client: &reqwest::Client,
    r: &Req<'_>,
    size: usize,
) -> Result<reqwest::Response, Failure> {
    let total = r.body.len();
    if total == 0 {
        return put(client, r, "PUT", r.url, r.headers, r.body).await;
    }
    let mut start = 0;
    loop {
        let end = (start + size).min(total);
        let mut headers = r.headers.to_vec();
        headers.push((
            "Content-Range".to_string(),
            format!("bytes {start}-{}/{total}", end - 1),
        ));
        let resp = put(client, r, "PUT", r.url, &headers, &r.body[start..end]).await?;
        let s = resp.status().as_u16();
        if end == total || !((200..300).contains(&s) || s == 308) {
            return Ok(resp);
        }
        start = end;
    }
}

/// Dropbox's session: `start` with the first piece, `append_v2` with each next one, `finish`
/// with the last and the `commit` (where the file goes), each with its `Dropbox-API-Arg`.
async fn dropbox(
    client: &reqwest::Client,
    r: &Req<'_>,
    size: usize,
    commit: &str,
) -> Result<reqwest::Response, Failure> {
    let commit: serde_json::Value = serde_json::from_str(commit)
        .map_err(|e| Failure::Never(format!("the commit of the upload is not JSON: {e}")))?;
    let pieces: Vec<&[u8]> = if r.body.is_empty() {
        vec![&[][..]]
    } else {
        r.body.chunks(size).collect()
    };
    let base = r.url.trim_end_matches('/');
    let headers = |arg: serde_json::Value| -> Vec<(String, String)> {
        let mut h: Vec<(String, String)> = r
            .headers
            .iter()
            .filter(|(k, _)| !k.eq_ignore_ascii_case("content-type"))
            .cloned()
            .collect();
        h.push(("Content-Type".into(), "application/octet-stream".into()));
        h.push(("Dropbox-API-Arg".into(), arg.to_string()));
        h
    };
    // the first piece starts the session, unless it is the only one: then `finish` takes it
    let (first, rest) = if pieces.len() > 1 {
        (pieces[0], &pieces[1..])
    } else {
        (&[][..], &pieces[..])
    };
    let resp = put(
        client,
        r,
        "POST",
        &format!("{base}/start"),
        &headers(json!({ "close": false })),
        first,
    )
    .await?;
    if !resp.status().is_success() {
        return Ok(resp);
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| Failure::Again(format!("the upload session was not started: {e}")))?;
    let started: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| Failure::Again(format!("the upload session was not started: {e}")))?;
    let id = started["session_id"]
        .as_str()
        .ok_or_else(|| Failure::Again("the upload session has no session_id".into()))?
        .to_string();
    let mut offset = first.len();
    for (n, piece) in rest.iter().enumerate() {
        let cursor = json!({ "session_id": id, "offset": offset });
        let last = n + 1 == rest.len();
        let (url, arg) = if last {
            (
                format!("{base}/finish"),
                json!({ "cursor": cursor, "commit": commit }),
            )
        } else {
            (
                format!("{base}/append_v2"),
                json!({ "cursor": cursor, "close": false }),
            )
        };
        let resp = put(client, r, "POST", &url, &headers(arg), piece).await?;
        if last || !resp.status().is_success() {
            return Ok(resp);
        }
        offset += piece.len();
    }
    Err(Failure::Never("an upload without its last piece".into()))
}
