//! What the other side answered a delivery: kept for the reactions (its status, headers and
//! body), judged beyond its status for GraphQL (`errors`, the outbound's `errors at`) and SOAP
//! (a Fault), held when only a person can unblock it (`hold on 428`), and read as the
//! outbound's `reply` (at its path, inside a SOAP Body, or kept as a file).

use super::Failure;
use serde_json::Value as J;

/// The most of an answer's body kept for the reactions.
pub const ANSWER_MAX: usize = 1 << 20;
/// The most of it `d.body` shows: a long answer is cut there.
pub const BODY_SHOWN: usize = 64 << 10;

/// An answer: its status, its headers (names in lower case) and its body.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// How the answer of a request is read besides its status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reads {
    /// a SOAP request: a Fault is a refusal
    pub soap: bool,
    /// a GraphQL request: `errors` are refusals
    pub graphql: bool,
    /// `errors at "data.orderCreate.userErrors"`: refusals of a GraphQL answer of its own
    pub errors_at: Option<String>,
    /// `hold on 428`, `hold_on = [428]`: these statuses wait for a person
    pub hold_on: Vec<u16>,
}

/// The JSON value at a dotted path (`data.orders.pageInfo.endCursor`, `items[0].id`).
pub fn json_at<'a>(j: &'a J, path: &str) -> Option<&'a J> {
    let mut cur = j;
    for part in path.split('.') {
        let (name, idx) = match part.split_once('[') {
            Some((n, rest)) => (n, Some(rest)),
            None => (part, None),
        };
        if !name.is_empty() {
            cur = cur.get(name)?;
        }
        if let Some(rest) = idx {
            for i in rest.split('[') {
                cur = cur.get(i.strip_suffix(']')?.parse::<usize>().ok()?)?; // fallback: not an index, no value
            }
        }
    }
    Some(cur)
}

/// The messages of a list of errors (`[{"message": …}]`, or texts), joined.
fn messages(list: &[J]) -> String {
    list.iter()
        .map(|e| match e {
            J::String(s) => s.clone(),
            other => other
                .get("message")
                .and_then(|m| m.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| other.to_string()),
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// A refusal said in an answer whatever its status (GraphQL's errors, a SOAP Fault), or the
/// status that waits for a person; none when the answer is judged by its status alone.
pub(crate) fn refusal(reads: &Reads, a: &Answer, host: &str) -> Option<Failure> {
    let text = || String::from_utf8_lossy(&a.body);
    if reads.soap {
        if let Some((code, reason)) = typerule_runtime::formats::soap_fault(&text()) {
            let msg = format!("{host} answered a SOAP Fault {code}: {reason}");
            // the sender's fault does not change by trying again; the receiver's may
            let theirs = ["Server", "Receiver"]
                .iter()
                .any(|c| code.rsplit(':').next().unwrap_or(&code).starts_with(c));
            return Some(if theirs {
                Failure::Again(msg)
            } else {
                Failure::Never(msg)
            });
        }
    }
    if reads.hold_on.contains(&a.status) {
        let short: String = text().chars().take(200).collect();
        return Some(Failure::Held(format!(
            "{host} answered {}: a person must act first{}",
            a.status,
            if short.trim().is_empty() {
                String::new()
            } else {
                format!(": {}", short.trim())
            }
        )));
    }
    if !(200..300).contains(&a.status) || !reads.graphql {
        return None;
    }
    let doc: J = serde_json::from_slice(&a.body).ok()?; // fallback: not JSON: judged by its status alone
    if let Some(J::Array(errors)) = doc
        .get("errors")
        .filter(|e| e.as_array().is_some_and(|a| !a.is_empty()))
    {
        let msg = format!("{host} answered GraphQL errors: {}", messages(errors));
        // a cost or rate limit passes; the others are about the request
        let later = errors.iter().any(|e| {
            matches!(
                e.pointer("/extensions/code").and_then(|c| c.as_str()),
                Some("THROTTLED" | "INTERNAL_SERVER_ERROR" | "SERVICE_UNAVAILABLE")
            )
        });
        return Some(if later {
            Failure::Again(msg)
        } else {
            Failure::Never(msg)
        });
    }
    if let Some(p) = &reads.errors_at {
        if let Some(J::Array(list)) = json_at(&doc, p) {
            if !list.is_empty() {
                return Some(Failure::Never(format!(
                    "{host} refused it: {}",
                    messages(list)
                )));
            }
        }
    }
    None
}

/// The part of an answer `reply T at "…"` reads: the value at the path, written again as
/// JSON; a SOAP Body is read by the record itself.
pub fn reply_text(body: &[u8], at: Option<&str>) -> Result<String, String> {
    let text = String::from_utf8_lossy(body).to_string();
    let Some(p) = at else { return Ok(text) };
    let doc: J = serde_json::from_str(&text).map_err(|e| format!("not JSON: {e}"))?;
    json_at(&doc, p)
        .filter(|v| !v.is_null())
        .map(|v| v.to_string())
        .ok_or_else(|| format!("nothing at `{p}`"))
}

/// A file's name in a `Content-Disposition` (`attachment; filename="label.pdf"`).
pub fn filename(headers: &[(String, String)]) -> Option<String> {
    let d = headers
        .iter()
        .find(|(k, _)| k == "content-disposition")
        .map(|(_, v)| v)?;
    d.split(';').find_map(|p| {
        let (k, v) = p.trim().split_once('=')?;
        (k.trim().eq_ignore_ascii_case("filename"))
            .then(|| v.trim().trim_matches('"').to_string())
            .filter(|n| !n.is_empty() && !n.contains(['/', '\\']))
    })
}
