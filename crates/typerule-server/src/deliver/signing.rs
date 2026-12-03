//! The signatures made for each request as it goes out: a receiver's own (an HMAC or a private
//! key over what it says), HTTP Message Signatures (draft cavage 12, RFC 9421), Soldo's
//! fingerprint, OAuth 1.0a (RFC 5849), AWS Signature Version 4 and an Azure shared access
//! signature. Each takes the request as it will be sent and gives the headers to add.

use super::keys::{b64, hmac, sha256, sign, Alg};
use typerule_sema::manifest::{OAuth1Method, Scheme, Signature, TimeFormat};

/// A request as it will be sent: what the signatures read.
pub(crate) struct Req<'a> {
    pub method: &'a str,
    pub url: &'a reqwest::Url,
    pub headers: &'a [(String, String)],
    pub body: &'a [u8],
}

impl Req<'_> {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// `host[:port]`, as the `Host` header the client sends.
    pub(crate) fn authority(&self) -> String {
        let host = self.url.host_str().unwrap_or("");
        match self.url.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.to_string(),
        }
    }

    /// The path and query, as sent: `/foo?a=1`.
    fn target(&self) -> String {
        match self.url.query() {
            Some(q) => format!("{}?{q}", self.url.path()),
            None => self.url.path().to_string(),
        }
    }
}

/// RFC 3986's percent-encoding: all but the unreserved characters.
pub(crate) fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The pairs of a form (`a=1&b=x+y`), decoded.
pub(crate) fn form_pairs(body: &[u8]) -> Vec<(String, String)> {
    let decode = |s: &str| -> String {
        let b = s.as_bytes();
        let mut out = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'+' => out.push(b' '),
                b'%' if i + 2 < b.len() && s.is_char_boundary(i + 3) => {
                    match u8::from_str_radix(&s[i + 1..i + 3], 16) {
                        Ok(v) => {
                            out.push(v);
                            i += 2;
                        }
                        Err(_) => out.push(b'%'),
                    }
                }
                c => out.push(c),
            }
            i += 1;
        }
        String::from_utf8_lossy(&out).to_string()
    };
    String::from_utf8_lossy(body)
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (decode(k), decode(v)),
            None => (decode(p), String::new()),
        })
        .collect()
}

/// The time of a signature as the receiver reads it.
pub(crate) fn time_text(format: TimeFormat, now: chrono::DateTime<chrono::Utc>) -> String {
    match format {
        TimeFormat::Seconds => now.timestamp().to_string(),
        TimeFormat::Millis => now.timestamp_millis().to_string(),
        TimeFormat::Iso => now.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
    }
}

/// What `signature_signed` says is signed, with the request's parts.
pub(crate) fn signed_text(template: &str, r: &Req, time: &str) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let Some(j) = after.find('}') else {
            out.push_str(&rest[i..]);
            return out;
        };
        let piece = &after[..j];
        match piece {
            "body" => out.push_str(&String::from_utf8_lossy(r.body)),
            "body_sha256" => out.push_str(&hex::encode(sha256(r.body))),
            "timestamp" => out.push_str(time),
            "method" => out.push_str(&r.method.to_ascii_uppercase()),
            "path" => out.push_str(r.url.path()),
            "query" => out.push_str(r.url.query().unwrap_or("")),
            "url" => out.push_str(r.url.as_str()),
            _ => match piece.strip_prefix("header:") {
                Some(h) => out.push_str(r.header(h).unwrap_or("")),
                None => {
                    out.push('{');
                    out.push_str(piece);
                    out.push('}');
                }
            },
        }
        rest = &after[j + 1..];
    }
    out.push_str(rest);
    out
}

/// The headers of a signature in the receiver's format (`signature_header`): a secret's HMAC or
/// a private key's signature of what it says is signed. TypeRule's own `TypeRule-Signature`
/// without a header.
pub(crate) fn receiver_signature(
    key: &str,
    how: &Signature,
    r: &Req,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Vec<(String, String)>, String> {
    let body = String::from_utf8_lossy(r.body);
    let t = now.timestamp();
    let Some(header) = &how.header else {
        return Ok(vec![(
            "TypeRule-Signature".into(),
            format!("t={t},v1={}", super::sign(key, &format!("{t}.{body}"))),
        )]);
    };
    let time = time_text(how.timestamp_format, now);
    let message = match (&how.signed, &how.timestamp_header) {
        (Some(s), _) => signed_text(s, r, &time),
        (None, Some(_)) => format!("{time}.{body}"),
        (None, None) => body.to_string(),
    };
    let bytes = sign(Alg::from(how.algorithm), key, message.as_bytes())?;
    let text = if how.base64 {
        b64(&bytes)
    } else {
        hex::encode(bytes)
    };
    let mut out = vec![(header.clone(), format!("{}{text}", how.prefix))];
    if let Some(h) = &how.timestamp_header {
        out.push((h.clone(), time));
    }
    Ok(out)
}

/// A request signature as the connection says it, with its values.
#[derive(Clone, PartialEq, Eq)]
pub struct ReqSig {
    pub scheme: Scheme,
    pub key: String,
    pub key_id: Option<String>,
    pub algorithm: String,
    pub signed: Vec<String>,
    pub header: String,
    /// the certificate, PEM, and the header it goes in
    pub certificate: Option<(String, String)>,
    pub token: Option<String>,
    pub fields: Vec<(String, String, Vec<String>)>,
}

/// `Date` as HTTP writes it: `Sun, 05 Jan 2014 21:31:40 GMT`.
pub(crate) fn http_date(now: chrono::DateTime<chrono::Utc>) -> String {
    now.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

/// The headers a request signature adds: the ones it signs that TypeRule makes (`Date`,
/// `Digest`, `Content-Digest`, `X-Request-ID`), the certificate, the signature.
pub(crate) fn request_signature(
    s: &ReqSig,
    r: &Req,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Vec<(String, String)>, String> {
    let mut added: Vec<(String, String)> = Vec::new();
    if let Some((pem, header)) = &s.certificate {
        added.push((header.clone(), b64(&super::keys::certificate_der(pem)?)));
    }
    match s.scheme {
        Scheme::Soldo => {
            added.extend(soldo(s, r)?);
            return Ok(added);
        }
        Scheme::Cavage | Scheme::Rfc9421 => {}
    }
    // what is signed and missing is made here
    let all: Vec<(String, String)> = r.headers.iter().cloned().chain(added.clone()).collect();
    let has = |n: &str| all.iter().any(|(k, _)| k.eq_ignore_ascii_case(n));
    for name in &s.signed {
        let made = match name.as_str() {
            "date" => Some(("Date", http_date(now))),
            "digest" => Some(("Digest", format!("SHA-256={}", b64(&sha256(r.body))))),
            "content-digest" => Some((
                "Content-Digest",
                format!("sha-256=:{}:", b64(&sha256(r.body))),
            )),
            "x-request-id" => Some(("X-Request-ID", super::keys::uuid4())),
            _ => None,
        };
        if let Some((k, v)) = made {
            if !has(k) {
                added.push((k.to_string(), v));
            }
        }
    }
    let headers: Vec<(String, String)> = r.headers.iter().cloned().chain(added.clone()).collect();
    let full = Req {
        method: r.method,
        url: r.url,
        headers: &headers,
        body: r.body,
    };
    match s.scheme {
        Scheme::Cavage => added.push(cavage(s, &full)?),
        Scheme::Rfc9421 => added.extend(rfc9421(s, &full, "sig1", now.timestamp())?),
        Scheme::Soldo => unreachable!("returned above"),
    }
    Ok(added)
}

fn header_value<'a>(r: &'a Req, name: &str) -> Result<&'a str, String> {
    r.header(name)
        .ok_or_else(|| format!("the request has no `{name}` header to sign"))
}

/// The string a cavage signature signs: each header named, `name: value`, one per line.
pub(crate) fn cavage_string(signed: &[String], r: &Req) -> Result<String, String> {
    let mut lines = Vec::new();
    for name in signed {
        let line = match name.as_str() {
            "(request-target)" => format!(
                "(request-target): {} {}",
                r.method.to_ascii_lowercase(),
                r.target()
            ),
            "host" => format!(
                "host: {}",
                r.header("host")
                    .map(str::to_string)
                    .unwrap_or_else(|| r.authority())
            ),
            n => format!("{n}: {}", header_value(r, n)?.trim()),
        };
        lines.push(line);
    }
    Ok(lines.join("\n"))
}

/// draft-cavage-http-signatures-12: `Signature: keyId="…",algorithm="…",headers="…",signature="…"`
/// (or `Authorization: Signature …`).
pub(crate) fn cavage(s: &ReqSig, r: &Req) -> Result<(String, String), String> {
    let text = cavage_string(&s.signed, r)?;
    let alg = match s.algorithm.as_str() {
        "rsa-sha512" | "SHA-512" => Alg::RsaSha512,
        "hmac-sha256" => Alg::HmacSha256,
        "ecdsa-sha256" => Alg::EcdsaP256Sha256,
        "ed25519" => Alg::Ed25519,
        "hs2019" => hs2019(&s.key),
        _ => Alg::RsaSha256,
    };
    let sig = b64(&sign(alg, &s.key, text.as_bytes())?);
    let value = format!(
        "keyId=\"{}\",algorithm=\"{}\",headers=\"{}\",signature=\"{sig}\"",
        s.key_id.as_deref().unwrap_or(""),
        s.algorithm,
        s.signed.join(" ")
    );
    Ok(if s.header.eq_ignore_ascii_case("authorization") {
        ("Authorization".into(), format!("Signature {value}"))
    } else {
        ("Signature".into(), value)
    })
}

/// hs2019 takes its algorithm from the key: RSASSA-PSS with SHA-512, ECDSA P-256, Ed25519.
fn hs2019(key: &str) -> Alg {
    let blocks = super::keys::pem_blocks(key);
    match blocks.first() {
        Some((l, _)) if l == "EC PRIVATE KEY" => Alg::EcdsaP256Sha256,
        Some((l, d)) if l == "PRIVATE KEY" && d.len() < 64 => Alg::Ed25519,
        Some((l, d)) if l == "PRIVATE KEY" && d.len() < 200 => Alg::EcdsaP256Sha256,
        _ => Alg::RsaPssSha512,
    }
}

/// RFC 9421: the signature base and its `Signature-Input` and `Signature` headers, labelled
/// `label`, created at `created`.
pub(crate) fn rfc9421(
    s: &ReqSig,
    r: &Req,
    label: &str,
    created: i64,
) -> Result<Vec<(String, String)>, String> {
    let mut lines = Vec::new();
    for c in &s.signed {
        let value = match c.as_str() {
            "@method" => r.method.to_ascii_uppercase(),
            "@target-uri" => r.url.as_str().to_string(),
            "@authority" => r.authority().to_ascii_lowercase(),
            "@scheme" => r.url.scheme().to_string(),
            "@request-target" => r.target(),
            "@path" => r.url.path().to_string(),
            "@query" => format!("?{}", r.url.query().unwrap_or("")),
            h => header_value(r, h)?.trim().to_string(),
        };
        lines.push(format!("\"{c}\": {value}"));
    }
    let list: Vec<String> = s.signed.iter().map(|c| format!("\"{c}\"")).collect();
    let mut params = format!("({});created={created}", list.join(" "));
    if let Some(k) = &s.key_id {
        params.push_str(&format!(";keyid=\"{k}\""));
    }
    lines.push(format!("\"@signature-params\": {params}"));
    let base = lines.join("\n");
    let alg = match s.algorithm.as_str() {
        "rsa-pss-sha512" => Alg::RsaPssSha512,
        "rsa-v1_5-sha256" => Alg::RsaSha256,
        "hmac-sha256" => Alg::HmacSha256,
        "ecdsa-p256-sha256" => Alg::EcdsaP256Sha256Fixed,
        _ => Alg::Ed25519,
    };
    let sig = if alg == Alg::HmacSha256 {
        // RFC 9421's shared secrets are bytes, given in base64
        use base64::Engine as _;
        let key = base64::engine::general_purpose::STANDARD
            .decode(s.key.trim())
            .unwrap_or_else(|_| s.key.as_bytes().to_vec()); // fallback: a secret given as text
        hmac(alg, &key, base.as_bytes())
    } else {
        sign(alg, &s.key, base.as_bytes())?
    };
    Ok(vec![
        ("Signature-Input".into(), format!("{label}={params}")),
        ("Signature".into(), format!("{label}=:{}:", b64(&sig))),
    ])
}

/// The values of a request by name: its path's `{name}`, its query, its form or JSON body.
fn field(r: &Req, pattern: &str, name: &str) -> String {
    let segments: Vec<&str> = r.url.path().trim_end_matches('/').split('/').collect();
    let wanted: Vec<&str> = pattern.trim_matches('/').split('/').collect();
    if wanted.len() <= segments.len() {
        let tail = &segments[segments.len() - wanted.len()..];
        for (w, s) in wanted.iter().zip(tail) {
            if w.strip_prefix('{').and_then(|w| w.strip_suffix('}')) == Some(name) {
                return s.to_string();
            }
        }
    }
    if let Some((_, v)) = r.url.query_pairs().find(|(k, _)| k == name) {
        return v.to_string();
    }
    let form = r
        .header("content-type")
        .is_some_and(|c| c.starts_with("application/x-www-form-urlencoded"));
    if form {
        if let Some((_, v)) = form_pairs(r.body).into_iter().find(|(k, _)| k == name) {
            return v.to_string();
        }
        return String::new();
    }
    let doc: serde_json::Value = serde_json::from_slice(r.body).unwrap_or_default(); // fallback: no body, no values
    crate::oauth::at_path(&doc, name).unwrap_or_default() // fallback: a field not sent is empty
}

/// Whether a path matches the end of `pattern` (`/wallets/{id}`).
fn path_matches(path: &str, pattern: &str) -> bool {
    let segments: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    let wanted: Vec<&str> = pattern.trim_matches('/').split('/').collect();
    wanted.len() <= segments.len()
        && wanted
            .iter()
            .zip(&segments[segments.len() - wanted.len()..])
            .all(|(w, s)| (w.starts_with('{') && w.ends_with('}')) || w == s)
}

/// Soldo: `X-Soldo-Fingerprint`, the hex SHA-512 of the request's values in the endpoint's order
/// (`token`, the fingerprint token, last), and `X-Soldo-Fingerprint-Signature`, its RSA-SHA512
/// in base64. A request no entry of `request_signed_fields` names goes without them.
pub(crate) fn soldo(s: &ReqSig, r: &Req) -> Result<Vec<(String, String)>, String> {
    use sha2::Digest as _;
    let Some((_, pattern, names)) = s
        .fields
        .iter()
        .find(|(m, p, _)| m.eq_ignore_ascii_case(r.method) && path_matches(r.url.path(), p))
    else {
        return Ok(Vec::new());
    };
    let token = s.token.as_deref().unwrap_or("");
    let mut text = String::new();
    for n in names {
        if n == "token" {
            text.push_str(token);
        } else {
            text.push_str(&field(r, pattern, n));
        }
    }
    if !names.iter().any(|n| n == "token") {
        text.push_str(token);
    }
    let fingerprint = hex::encode(sha2::Sha512::digest(text.as_bytes()));
    let sig = sign(Alg::RsaSha512, &s.key, fingerprint.as_bytes())?;
    Ok(vec![
        ("X-Soldo-Fingerprint".into(), fingerprint),
        ("X-Soldo-Fingerprint-Signature".into(), b64(&sig)),
    ])
}

/// OAuth 1.0a with its values.
#[derive(Clone, PartialEq, Eq)]
pub struct OAuth1 {
    pub consumer_key: String,
    pub consumer_secret: String,
    pub token: Option<String>,
    pub token_secret: Option<String>,
    pub method: OAuth1Method,
}

/// RFC 5849's signature base string: the method, the base url, the parameters sorted (the
/// query's, a form body's, the protocol's).
pub(crate) fn oauth1_base(r: &Req, protocol: &[(String, String)]) -> String {
    let mut params: Vec<(String, String)> = r
        .url
        .query_pairs()
        .map(|(k, v)| (enc(&k), enc(&v)))
        .collect();
    let form = r
        .header("content-type")
        .is_some_and(|c| c.starts_with("application/x-www-form-urlencoded"));
    if form {
        params.extend(form_pairs(r.body).iter().map(|(k, v)| (enc(k), enc(v))));
    }
    params.extend(protocol.iter().map(|(k, v)| (enc(k), enc(v))));
    params.sort();
    let normal: Vec<String> = params.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let base_url = format!(
        "{}://{}{}",
        r.url.scheme(),
        r.authority().to_ascii_lowercase(),
        r.url.path()
    );
    format!(
        "{}&{}&{}",
        r.method.to_ascii_uppercase(),
        enc(&base_url),
        enc(&normal.join("&"))
    )
}

/// `Authorization: OAuth …` for a request, with this nonce and time.
pub(crate) fn oauth1(o: &OAuth1, r: &Req, nonce: &str, timestamp: i64) -> (String, String) {
    let method = match o.method {
        OAuth1Method::HmacSha1 => "HMAC-SHA1",
        OAuth1Method::HmacSha256 => "HMAC-SHA256",
        OAuth1Method::Plaintext => "PLAINTEXT",
    };
    let mut protocol = vec![
        ("oauth_consumer_key".to_string(), o.consumer_key.clone()),
        ("oauth_nonce".to_string(), nonce.to_string()),
        ("oauth_signature_method".to_string(), method.to_string()),
        ("oauth_timestamp".to_string(), timestamp.to_string()),
    ];
    if let Some(t) = &o.token {
        protocol.push(("oauth_token".to_string(), t.clone()));
    }
    let key = format!(
        "{}&{}",
        enc(&o.consumer_secret),
        enc(o.token_secret.as_deref().unwrap_or(""))
    );
    let signature = match o.method {
        OAuth1Method::Plaintext => key,
        m => {
            let alg = if m == OAuth1Method::HmacSha1 {
                Alg::HmacSha1
            } else {
                Alg::HmacSha256
            };
            b64(&hmac(
                alg,
                key.as_bytes(),
                oauth1_base(r, &protocol).as_bytes(),
            ))
        }
    };
    protocol.push(("oauth_signature".to_string(), signature));
    let parts: Vec<String> = protocol
        .iter()
        .map(|(k, v)| format!("{k}=\"{}\"", enc(v)))
        .collect();
    (
        "Authorization".into(),
        format!("OAuth {}", parts.join(", ")),
    )
}

/// AWS Signature Version 4 with its values.
#[derive(Clone, PartialEq, Eq)]
pub struct Aws {
    pub region: String,
    pub service: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
}

/// The headers AWS Signature Version 4 adds: `X-Amz-Date`, `X-Amz-Content-Sha256` (S3),
/// `X-Amz-Security-Token`, `Authorization`. Signed: `host`, `content-type` and the `x-amz-…`.
pub(crate) fn aws(a: &Aws, r: &Req, now: chrono::DateTime<chrono::Utc>) -> Vec<(String, String)> {
    let stamp = now.format("%Y%m%dT%H%M%SZ").to_string();
    let day = &stamp[..8];
    let payload = hex::encode(sha256(r.body));
    let mut added = vec![("X-Amz-Date".to_string(), stamp.clone())];
    if a.service == "s3" {
        added.push(("X-Amz-Content-Sha256".into(), payload.clone()));
    }
    if let Some(t) = &a.session_token {
        added.push(("X-Amz-Security-Token".into(), t.clone()));
    }
    let mut signed: Vec<(String, String)> = vec![("host".into(), r.authority())];
    for (k, v) in r.headers.iter().chain(&added) {
        let l = k.to_ascii_lowercase();
        if l == "content-type" || l.starts_with("x-amz-") {
            signed.push((l, v.split_whitespace().collect::<Vec<_>>().join(" ")));
        }
    }
    signed.sort();
    let names: Vec<&str> = signed.iter().map(|(k, _)| k.as_str()).collect();
    let canonical_headers: String = signed.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    // S3 signs the path as sent; the other services encode it once more
    let path = if a.service == "s3" {
        r.url.path().to_string()
    } else {
        r.url
            .path()
            .split('/')
            .map(|seg| seg.replace('%', "%25"))
            .collect::<Vec<_>>()
            .join("/")
    };
    let mut query: Vec<(String, String)> = r
        .url
        .query_pairs()
        .map(|(k, v)| (enc(&k), enc(&v)))
        .collect();
    query.sort();
    let query: Vec<String> = query.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let canonical = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        r.method.to_ascii_uppercase(),
        if path.is_empty() { "/" } else { &path },
        query.join("&"),
        canonical_headers,
        names.join(";"),
        payload
    );
    let scope = format!("{day}/{}/{}/aws4_request", a.region, a.service);
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}",
        hex::encode(sha256(canonical.as_bytes()))
    );
    let mut k = hmac(
        Alg::HmacSha256,
        format!("AWS4{}", a.secret_access_key).as_bytes(),
        day.as_bytes(),
    );
    for part in [a.region.as_str(), a.service.as_str(), "aws4_request"] {
        k = hmac(Alg::HmacSha256, &k, part.as_bytes());
    }
    let signature = hex::encode(hmac(Alg::HmacSha256, &k, to_sign.as_bytes()));
    added.push((
        "Authorization".into(),
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={}, Signature={signature}",
            a.access_key_id,
            names.join(";")
        ),
    ));
    added
}

/// An Azure shared access signature with its values.
#[derive(Clone, PartialEq, Eq)]
pub struct Sas {
    pub key_name: String,
    pub key: String,
    pub resource: String,
    pub lasts_s: u64,
}

/// `Authorization: SharedAccessSignature sr=…&sig=…&se=…&skn=…`, holding until `now` and its
/// time to last. The key is used as its text (base64, not decoded), as Azure does.
pub(crate) fn sas(s: &Sas, now: i64) -> (String, String) {
    let expiry = now + s.lasts_s as i64;
    let sr = enc(&s.resource);
    let sig = b64(&hmac(
        Alg::HmacSha256,
        s.key.as_bytes(),
        format!("{sr}\n{expiry}").as_bytes(),
    ));
    (
        "Authorization".into(),
        format!(
            "SharedAccessSignature sr={sr}&sig={}&se={expiry}&skn={}",
            enc(&sig),
            enc(&s.key_name)
        ),
    )
}

#[cfg(all(test, feature = "private-tests"))]
#[rustfmt::skip]
#[path = "../../../../../core-tests/crates/typerule-server/src/deliver/signing.tests.rs"]
mod tests;
