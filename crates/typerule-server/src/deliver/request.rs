//! The request an `outbound … as e:` block built, made into what goes on the wire: its body
//! (text, the bytes of a document or of a file kept, a multipart form, a SOAP envelope), the
//! headers of the code (never TypeRule's own nor the credentials), and its address (a path of
//! the connection's url, or an absolute one its `allow_urls` allow).

use typerule_runtime::formats::multipart::{self, Part};
use typerule_runtime::V;

/// What a request's body is, as the block built it.
#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Text(String),
    /// the bytes of a document rendered, or of a file read from the store
    Bytes(Vec<u8>),
    /// a file kept, by its reference (`sha256:<hex>`): the engine reads its bytes
    File(String),
    /// a multipart form: each part's name, its value (a file: its reference) and whether it is
    /// a file; the engine reads the files
    Parts(Vec<(String, String, bool)>),
    /// a multipart form with every file read
    Form(Vec<Part>),
}

/// The HTTP request a block built.
#[derive(Clone, Debug, PartialEq)]
pub struct Http {
    pub method: String,
    pub path: String,
    pub body: Option<Body>,
    pub content_type: Option<String>,
    /// `headers = {…}`: a pair whose value is none is not sent
    pub headers: Vec<(String, String)>,
    /// `soap(…, action = …)`: the body goes in an envelope with this action
    pub soap: Option<String>,
    /// `graphql(…)`: its answer's `errors` are refusals
    pub graphql: bool,
    /// a document with `File` fields: each reference in it is replaced with the file's bytes
    /// in base64 (DocuSign's `documentBase64`)
    pub inline_files: bool,
    /// `upload(…)`: the file sent in pieces
    pub upload: Option<Chunks>,
    /// `metadata = Meta(…)`: its JSON, sent before the file in a `multipart/related` body
    pub metadata: Option<String>,
}

/// How a file is sent in pieces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunks {
    /// the bytes of each piece
    pub size: usize,
    /// Dropbox's upload session, with the `commit` of its `finish` (JSON); none: `PUT`s of
    /// ranges with `Content-Range` (Graph's upload sessions, Drive's resumable uploads)
    pub dropbox: Option<String>,
}

/// The bytes of a piece (`"5MB"`, `"320KB"`).
fn chunk_size(s: &str) -> Option<usize> {
    let t = s.trim().to_ascii_uppercase();
    let (n, unit) = match t.strip_suffix("MB") {
        Some(n) => (n, 1usize << 20),
        None => (t.strip_suffix("KB")?, 1usize << 10),
    };
    let b = n.trim().parse::<usize>().ok()? * unit; // fallback: not a number: not a size
    (256 << 10..=100 << 20).contains(&b).then_some(b)
}

/// The headers TypeRule writes itself, which the code does not set.
const OWNED: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "content-type",
    "content-length",
    "transfer-encoding",
    "connection",
    "host",
    "cookie",
    "idempotency-key",
    "user-agent",
];

/// An HTTP request out of the tuple `Interp::request` gave.
pub fn http_of(parts: &[(Option<String>, V)], method: String) -> Result<Http, String> {
    let get = |k: &str| -> Option<&V> {
        parts
            .iter()
            .find(|(n, _)| n.as_deref() == Some(k))
            .map(|(_, v)| v)
            .filter(|v| !matches!(v, V::None))
    };
    let text = |k: &str| {
        get(k).map(|v| match v {
            V::Text(t) => t.to_string(),
            other => other.to_string(),
        })
    };
    let body = if let Some(f) = text("file") {
        Some(Body::File(f))
    } else if let Some(V::List(ps)) = get("parts") {
        let mut out = Vec::new();
        for p in ps.iter() {
            let V::Tuple(t) = p else { continue };
            let s = |i: usize| t.get(i).map(|(_, v)| v.to_string()).unwrap_or_default(); // fallback: the interpreter writes the three
            out.push((s(0), s(1), matches!(t.get(2), Some((_, V::Bool(true))))));
        }
        Some(Body::Parts(out))
    } else {
        match (text("body"), text("encoding").as_deref()) {
            (Some(b), Some("bytes")) => {
                Some(Body::Bytes(b.chars().map(|c| c as u32 as u8).collect()))
            }
            (Some(b), _) => Some(Body::Text(b)),
            (None, _) => None,
        }
    };
    let mut headers = Vec::new();
    if let Some(V::List(hs)) = get("headers") {
        for h in hs.iter() {
            let V::Tuple(pair) = h else {
                return Err("`headers` are pairs of a name and a text".into());
            };
            let (Some((_, name)), Some((_, value))) = (pair.first(), pair.get(1)) else {
                return Err("`headers` are pairs of a name and a text".into());
            };
            if matches!(value, V::None) {
                continue;
            }
            let name = name.to_string();
            let value = match value {
                V::Text(t) => t.to_string(),
                other => other.to_string(),
            };
            check_header(&name, &value)?;
            headers.push((name, value));
        }
    }
    Ok(Http {
        method,
        path: text("path").unwrap_or_default(), // fallback: no path: the connection's url itself
        body,
        content_type: text("content_type"),
        headers,
        soap: get("soap").map(|v| v.to_string()),
        graphql: matches!(get("graphql"), Some(V::Bool(true))),
        inline_files: matches!(get("inline_files"), Some(V::Bool(true))),
        upload: match text("chunk") {
            None => None,
            Some(c) => Some(Chunks {
                size: chunk_size(&c)
                    .ok_or_else(|| format!("`chunk = \"{c}\"`: a size of 256 KB to 100 MB"))?,
                dropbox: match text("style").as_deref() {
                    Some("dropbox") => Some(text("commit").unwrap_or_else(|| "{}".into())), // fallback: Dropbox's defaults
                    _ => None,
                },
            }),
        },
        metadata: text("metadata"),
    })
}

/// A header the code may send: a name of letters, digits, `-` and `_`, not one of TypeRule's
/// own, and a value without line ends.
fn check_header(name: &str, value: &str) -> Result<(), String> {
    let l = name.to_ascii_lowercase();
    let ok_name = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !ok_name || OWNED.contains(&l.as_str()) || l.starts_with("typerule-") {
        return Err(format!("`{name}` is not a header the code sets: the authentication, the type and length of the body, the idempotency key and TypeRule's own are TypeRule's"));
    }
    if value.chars().any(|c| c == '\r' || c == '\n' || c == '\0') {
        return Err(format!("the header `{name}` has a line end in its value"));
    }
    Ok(())
}

/// The headers of the code added to a request's own, refusing those that are already the
/// connection's (its credential's header, its idempotency key's, its request id's).
pub fn add_headers(
    to: &mut Vec<(String, String)>,
    mine: &[(String, String)],
    reserved: &[&str],
) -> Result<(), String> {
    for (k, v) in mine {
        let clash = to.iter().any(|(h, _)| h.eq_ignore_ascii_case(k))
            || reserved.iter().any(|h| h.eq_ignore_ascii_case(k));
        if clash {
            return Err(format!(
                "`{k}` is a header the connection sets (its credential, its idempotency key)"
            ));
        }
        to.push((k.clone(), v.clone()));
    }
    Ok(())
}

/// The address of a request: the connection's url and the outbound's path and the block's,
/// or an absolute address that one of `allow` starts.
pub fn address(
    base: &str,
    outbound_path: Option<&str>,
    path: &str,
    allow: &[String],
) -> Result<String, String> {
    if path.starts_with("https://") || path.starts_with("http://") {
        // the connection's own url, or one its `allow_urls` start
        let own = format!("{}/", base.trim_end_matches('/'));
        let fine = !path.chars().any(|c| c.is_whitespace() || c.is_control())
            && !path.contains("/../")
            && (path.starts_with(&own) || allow.iter().any(|a| path.starts_with(a.as_str())));
        if !fine {
            return Err(format!(
                "`{}` is not under the connection's url nor one of its `allow_urls`",
                crate::deliver::host_of(path)
            ));
        }
        return Ok(path.to_string());
    }
    if !path.is_empty()
        && (!path.starts_with('/')
            || path.contains("..")
            || path.contains("://")
            || path.chars().any(|c| c.is_whitespace() || c.is_control()))
    {
        return Err(format!(
            "the path `{path}` is not a path of the connection's url (from `/`, no spaces, no `..`)"
        ));
    }
    Ok(format!("{base}{}{path}", outbound_path.unwrap_or("")))
}

/// A body's bytes, its type, and the headers it brings (`SOAPAction`).
pub type Bytes = (Vec<u8>, Option<String>, Vec<(String, String)>);

/// The bytes of a body and its type: a multipart form with its boundary (the same for the
/// same event, so that a capture and every attempt are the same), a SOAP envelope.
pub fn body_bytes(h: &Http, seed: &str, soap12: bool) -> Result<Bytes, String> {
    let mut extra = Vec::new();
    let (bytes, ctype) = match &h.body {
        None => (Vec::new(), h.content_type.clone()),
        Some(Body::Text(t)) => (t.clone().into_bytes(), h.content_type.clone()),
        // Drive's metadata and content: `multipart/related`
        Some(Body::Bytes(b)) if h.metadata.is_some() => {
            let boundary = format!("typerule-{}", &crate::inbound::hash(seed.as_bytes())[..24]);
            let mut out = format!(
                "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{}\r\n--{boundary}\r\nContent-Type: {}\r\n\r\n",
                h.metadata.as_deref().unwrap_or("{}"), // fallback: as the guard says, it is there
                h.content_type.as_deref().unwrap_or("application/octet-stream")
            )
            .into_bytes();
            out.extend_from_slice(b);
            out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
            (out, Some(format!("multipart/related; boundary={boundary}")))
        }
        Some(Body::Bytes(b)) => (b.clone(), h.content_type.clone()),
        Some(Body::File(_) | Body::Parts(_)) => {
            return Err("the files of the request were not read".into())
        }
        Some(Body::Form(parts)) => {
            let boundary = format!("typerule-{}", &crate::inbound::hash(seed.as_bytes())[..24]);
            (
                multipart::assemble(&boundary, parts),
                Some(format!("multipart/form-data; boundary={boundary}")),
            )
        }
    };
    let Some(action) = &h.soap else {
        return Ok((bytes, ctype, extra));
    };
    let inner = String::from_utf8(bytes).map_err(|_| "a SOAP body is text")?;
    let ns = if soap12 {
        typerule_runtime::formats::SOAP12
    } else {
        typerule_runtime::formats::SOAP11
    };
    let envelope = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><soap:Envelope xmlns:soap=\"{ns}\"><soap:Body>{inner}</soap:Body></soap:Envelope>"
    );
    let ctype = if soap12 {
        let a = if action.is_empty() {
            String::new()
        } else {
            format!("; action=\"{action}\"")
        };
        format!("application/soap+xml; charset=utf-8{a}")
    } else {
        extra.push(("SOAPAction".to_string(), format!("\"{action}\"")));
        "text/xml; charset=utf-8".to_string()
    };
    Ok((envelope.into_bytes(), Some(ctype), extra))
}

/// The WS-Security header of a SOAP envelope, put in as the request goes out: a UsernameToken
/// with the password as it is (PasswordText) or digested with a nonce and the time
/// (PasswordDigest: base64 of SHA-1 of nonce, created and password).
pub fn with_security(
    body: &[u8],
    user: &str,
    password: &str,
    digest: bool,
    now: chrono::DateTime<chrono::Utc>,
    nonce: &[u8],
) -> Vec<u8> {
    use base64::Engine as _;
    let Ok(text) = std::str::from_utf8(body) else {
        return body.to_vec();
    };
    let Some(at) = text.find("<soap:Body>") else {
        return body.to_vec();
    };
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    let wsse = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd";
    let wsu = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd";
    let profile =
        "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-username-token-profile-1.0";
    let password_el = if digest {
        let created = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let mut h = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA1_FOR_LEGACY_USE_ONLY);
        h.update(nonce);
        h.update(created.as_bytes());
        h.update(password.as_bytes());
        let b64 = base64::engine::general_purpose::STANDARD;
        format!(
            "<wsse:Password Type=\"{profile}#PasswordDigest\">{}</wsse:Password><wsse:Nonce EncodingType=\"http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-soap-message-security-1.0#Base64Binary\">{}</wsse:Nonce><wsu:Created>{created}</wsu:Created>",
            b64.encode(h.finish().as_ref()),
            b64.encode(nonce)
        )
    } else {
        format!(
            "<wsse:Password Type=\"{profile}#PasswordText\">{}</wsse:Password>",
            esc(password)
        )
    };
    let header = format!(
        "<soap:Header><wsse:Security xmlns:wsse=\"{wsse}\" xmlns:wsu=\"{wsu}\" soap:mustUnderstand=\"1\"><wsse:UsernameToken><wsse:Username>{}</wsse:Username>{password_el}</wsse:UsernameToken></wsse:Security></soap:Header>",
        esc(user)
    );
    let mut out = String::with_capacity(text.len() + header.len());
    out.push_str(&text[..at]);
    out.push_str(&header);
    out.push_str(&text[at..]);
    out.into_bytes()
}
