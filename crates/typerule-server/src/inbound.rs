//! Messages received by an `inbound` (`inbound ShopOrder via shop path "/orders" as m: …`) and
//! requests to an `endpoint`: how a sender proves a request comes from it, in the way its
//! connection says (`inbound_signature` and the `inbound_…` keys, read by
//! `typerule_sema::manifest::InboundAuth`), the handshakes some senders make before they send
//! anything, and the headers kept with a message.
//!
//! | Way | What the sender adds |
//! |---|---|
//! | an HMAC (`hmac`, `stripe`, `slack`, … ) | an HMAC of a text made of the request (`inbound_signed`) in a header, as the preset or the keys say |
//! | a private key (`rsa-sha256`, `ecdsa-p256-sha256`, `ed25519`, `wise`…) | the same, signed with its private key, checked with `inbound_public_key` |
//! | `twilio`, `adyen`, `paypal`, `ebay`, `soldo` | each its own way (below) |
//! | `jwt` | a JSON Web Token, checked with its public key or its keys (JWKS) |
//! | `token`, `header`, `query`, `basic`, `field` | the secret itself, somewhere in the request |
//! | `oauth2` | a token it asked this app for (client credentials at `/in/<connection>/oauth/token`) |
//! | `none` | nothing: the code checks the message with the sender |
//!
//! A timestamp signed is accepted only within the tolerance (five minutes): a recorded message
//! sent again later is not taken. Every comparison of a secret or a signature is in constant
//! time. The keys fetched from elsewhere (a JWKS, PayPal's certificate, eBay's key) are asked
//! of `Fetch`, fetched by the host and handed back as text.

use base64::Engine as _;
use serde_json::{json, Value as J};
use typerule_sema::manifest::{
    Check, Digest, Format, Handshake, InboundAuth, KeyAlg, SecretEncoding, Signed,
};

/// A request to `/in/<connection>…`, as it came.
#[derive(Clone, Debug, Default)]
pub struct Request<'a> {
    pub method: &'a str,
    /// the address the sender used, with its query (`https://acme.example.com/in/shop/orders?x=1`)
    pub url: &'a str,
    /// the path of that address (`/in/shop/orders`)
    pub path: &'a str,
    /// the parameters of the query, decoded, in order
    pub query: &'a [(String, String)],
    pub headers: &'a [(String, String)],
    pub body: &'a [u8],
    /// unix seconds
    pub now: i64,
}

/// The values a check needs, read where the app runs (`Held::verify_value`).
#[derive(Clone, Debug, Default)]
pub struct Keys {
    /// `inbound_secret`, then `inbound_secret_previous`
    pub secrets: Vec<String>,
    /// `inbound_public_key` (PEM)
    pub public_key: Option<String>,
    /// what was fetched for it (`Fetch`): a JWKS, a certificate, a key of eBay
    pub fetched: Option<String>,
    pub user: Option<String>,
    pub webhook_id: Option<String>,
    pub issuer: Option<String>,
    pub audience: Option<String>,
    /// the other claims a JWT must have, and their values (`inbound_jwt_claims`)
    pub claims: Vec<(String, String)>,
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The values of a header, each one (a header sent twice is two values).
fn values<'h>(headers: &'h [(String, String)], name: &str) -> Vec<&'h str> {
    headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
        .collect()
}

fn header<'h>(headers: &'h [(String, String)], name: &str) -> Option<&'h str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn query<'q>(q: &'q [(String, String)], name: &str) -> Option<&'q str> {
    q.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// Base64 as senders write it: standard or for urls, padded or not.
fn unbase64(s: &str) -> Option<Vec<u8>> {
    use base64::engine::general_purpose as g;
    let s = s.trim();
    [
        &g::STANDARD,
        &g::STANDARD_NO_PAD,
        &g::URL_SAFE,
        &g::URL_SAFE_NO_PAD,
    ]
    .iter()
    .find_map(|e| e.decode(s).ok()) // fallback: not this way of writing it, the next one
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    hex::decode(s.trim()).ok() // fallback: not hex, refused by the caller
}

#[cfg(all(test, feature = "private-tests"))]
fn mac(key: &str, message: &[u8]) -> Vec<u8> {
    mac_with(Digest::Sha256, key.as_bytes(), message)
}

fn mac_with(d: Digest, key: &[u8], message: &[u8]) -> Vec<u8> {
    use aws_lc_rs::hmac;
    let alg = match d {
        Digest::Sha1 => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
        Digest::Sha256 => hmac::HMAC_SHA256,
        Digest::Sha512 => hmac::HMAC_SHA512,
    };
    hmac::sign(&hmac::Key::new(alg, key), message)
        .as_ref()
        .to_vec()
}

fn sha256_hex(b: &[u8]) -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest(b))
}

/// The secret as the sender signs with it.
fn secret_bytes(enc: SecretEncoding, s: &str) -> Result<Vec<u8>, String> {
    match enc {
        SecretEncoding::Text => Ok(s.as_bytes().to_vec()),
        SecretEncoding::Hex => {
            unhex(s).ok_or("the secret is not hex (inbound_secret_encoding)".into())
        }
        SecretEncoding::Base64 => {
            unbase64(s).ok_or("the secret is not base64 (inbound_secret_encoding)".into())
        }
        SecretEncoding::Whsec => unbase64(s.trim().strip_prefix("whsec_").unwrap_or(s.trim()))
            .ok_or("the secret is not `whsec_` and base64 (inbound_secret_encoding)".into()),
    }
}

/// A time as senders write it: unix seconds or milliseconds, ISO 8601, an HTTP date.
pub fn unix_time(t: &str) -> Option<i64> {
    let t = t.trim();
    if !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()) {
        let Ok(n) = t.parse::<i64>() else {
            return None;
        };
        return Some(if t.len() >= 13 { n / 1000 } else { n });
    }
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(t) {
        return Some(d.timestamp());
    }
    if let Ok(d) = chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(d.and_utc().timestamp());
    }
    if let Ok(d) = chrono::DateTime::parse_from_rfc2822(t) {
        return Some(d.timestamp());
    }
    None
}

/// The body without the spaces between its JSON tokens: what `JSON.stringify` writes of it, as
/// a sender that signs its own serialization signs it (Scalapay). Not JSON: as it is.
pub fn compact_json(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len());
    let mut in_string = false;
    let mut escaped = false;
    for &b in body {
        if in_string {
            out.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else if b == b'"' {
            in_string = true;
            out.push(b);
        } else if !matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
            out.push(b);
        }
    }
    out
}

/// The url with the reserved characters HubSpot decodes before it signs.
fn hubspot_url(url: &str) -> String {
    let mut out = url.to_string();
    for (enc, dec) in [
        ("%3A", ":"),
        ("%2F", "/"),
        ("%3F", "?"),
        ("%40", "@"),
        ("%21", "!"),
        ("%24", "$"),
        ("%27", "'"),
        ("%28", "("),
        ("%29", ")"),
        ("%2A", "*"),
        ("%2C", ","),
        ("%3B", ";"),
    ] {
        out = out
            .replace(enc, dec)
            .replace(&enc.to_ascii_lowercase(), dec);
    }
    out
}

/// The text signed, from the template of `inbound_signed`.
fn signed_bytes(
    tpl: &str,
    r: &Request,
    timestamp: Option<&str>,
    id: Option<&str>,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut rest = tpl;
    while let Some(i) = rest.find('{') {
        out.extend_from_slice(&rest.as_bytes()[..i]);
        let after = &rest[i + 1..];
        let Some(j) = after.find('}') else {
            out.extend_from_slice(&rest.as_bytes()[i..]);
            return Ok(out);
        };
        let piece = &after[..j];
        match piece {
            "body" => out.extend_from_slice(r.body),
            "json" => out.extend(compact_json(r.body)),
            "timestamp" => out.extend_from_slice(timestamp.ok_or("no timestamp")?.as_bytes()),
            "method" => out.extend_from_slice(r.method.as_bytes()),
            "url" => out.extend_from_slice(r.url.as_bytes()),
            "decoded_url" => out.extend_from_slice(hubspot_url(r.url).as_bytes()),
            "path" => out.extend_from_slice(r.path.as_bytes()),
            "id" => out.extend_from_slice(id.ok_or("no id of the delivery")?.as_bytes()),
            p => match p.strip_prefix("header:") {
                Some(h) => out.extend_from_slice(
                    header(r.headers, h)
                        .ok_or(format!("no {h} header"))?
                        .as_bytes(),
                ),
                None => out.extend_from_slice(format!("{{{p}}}").as_bytes()),
            },
        }
        rest = &after[j + 1..];
    }
    out.extend_from_slice(rest.as_bytes());
    Ok(out)
}

/// `t=1,v1=a,v1=b` or (Standard Webhooks) `v1,a v1,b`: the named parts of a header.
fn pairs(v: &str) -> Vec<(&str, &str)> {
    let v = v.trim();
    let by_comma = v.find(',').is_some_and(|i| !v[..i].contains('='));
    if by_comma {
        v.split_whitespace()
            .filter_map(|e| e.split_once(','))
            .collect()
    } else {
        v.split(',')
            .filter_map(|e| e.trim().split_once('='))
            .map(|(k, v)| (k.trim(), v.trim()))
            .collect()
    }
}

/// The signatures a request carries, and the time of its pairs (`t=`).
fn signatures<'r>(s: &Signed, headers: &'r [(String, String)]) -> (Vec<&'r str>, Option<&'r str>) {
    let raw: Vec<&str> = if s.numbered {
        headers
            .iter()
            .filter(|(k, _)| {
                k.len() > s.header.len()
                    && k[..s.header.len()].eq_ignore_ascii_case(&s.header)
                    && k[s.header.len()..].bytes().all(|b| b.is_ascii_digit())
            })
            .map(|(_, v)| v.as_str())
            .collect()
    } else {
        values(headers, &s.header)
    };
    let strip = |v: &'r str| -> &'r str {
        let v = v.trim();
        v.strip_prefix(s.prefix.as_str()).unwrap_or(v)
    };
    let mut sigs = Vec::new();
    let mut t = None;
    for v in raw {
        match s.format {
            Format::Plain => sigs.push(strip(v)),
            Format::List => sigs.extend(
                v.split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|x| !x.is_empty())
                    .map(strip),
            ),
            Format::Pairs => {
                for (k, x) in pairs(v) {
                    if k == s.key {
                        sigs.push(strip(x));
                    } else if k == "t" {
                        t = Some(x);
                    }
                }
            }
        }
    }
    (sigs, t)
}

fn shown(s: &Signed) -> String {
    if s.numbered {
        format!("{}<n>", s.header)
    } else {
        s.header.clone()
    }
}

/// The text a signature of the request is over, its time checked.
fn signed_message(
    s: &Signed,
    r: &Request,
    id_header: Option<&str>,
    t_of_pairs: Option<&str>,
) -> Result<Vec<u8>, String> {
    let name = shown(s);
    let mut timestamp = None;
    if s.signed.contains("{timestamp}") {
        let t = match &s.timestamp_header {
            Some(h) => header(r.headers, h).ok_or(format!("no {h} header"))?,
            None => t_of_pairs.ok_or(format!("{name} has no t=<unix seconds>"))?,
        };
        let at = unix_time(t).ok_or(format!("the time of {name} is not a time: `{t}`"))?;
        if (r.now - at).abs() > s.tolerance_s {
            return Err(format!(
                "{name} is more than {} s from now: a message sent again later is not taken",
                s.tolerance_s
            ));
        }
        timestamp = Some(t);
    }
    let id = match id_header {
        Some(h) if s.signed.contains("{id}") => {
            Some(header(r.headers, h).ok_or(format!("no {h} header"))?)
        }
        _ => None,
    };
    signed_bytes(&s.signed, r, timestamp, id)
}

fn hmac_check(
    s: &Signed,
    secrets: &[String],
    r: &Request,
    id_header: Option<&str>,
) -> Result<(), String> {
    let name = shown(s);
    let (sigs, t) = signatures(s, r.headers);
    if sigs.is_empty() {
        return Err(format!("no {name} header"));
    }
    let message = signed_message(s, r, id_header, t)?;
    let decoded: Vec<Vec<u8>> = sigs
        .iter()
        .filter_map(|v| if s.base64 { unbase64(v) } else { unhex(v) })
        .collect();
    // a secret that cannot be read (a previous one written in another way) does not stop
    // the others; when none can, that is the error
    let mut unreadable = None;
    let mut read = 0;
    for secret in secrets {
        let key = match secret_bytes(s.secret_encoding, secret) {
            Ok(k) => k,
            Err(e) => {
                unreadable = Some(e);
                continue;
            }
        };
        read += 1;
        let want = mac_with(s.digest, &key, &message);
        if decoded.iter().any(|d| same(d, &want)) {
            return Ok(());
        }
    }
    match unreadable {
        Some(e) if read == 0 => Err(e),
        _ => Err(format!("the signature of {name} does not match")),
    }
}

// ---- keys -----------------------------------------------------------------------------------

/// The blocks of a PEM text: label and bytes. Line breaks may be missing (eBay's keys).
fn pem_blocks(text: &str) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("-----BEGIN ") {
        let after = &rest[i + 11..];
        let Some(j) = after.find("-----") else { break };
        let label = after[..j].to_string();
        let body = &after[j + 5..];
        let end = format!("-----END {label}-----");
        let Some(k) = body.find(&end) else { break };
        let b64text: String = body[..k].chars().filter(|c| !c.is_whitespace()).collect();
        if let Some(der) = unbase64(&b64text) {
            out.push((label, der));
        }
        rest = &body[k + end.len()..];
    }
    out
}

/// A DER element: its tag, its whole bytes, its content, and what follows it.
type Element<'a> = (u8, &'a [u8], &'a [u8], &'a [u8]);

fn der(input: &[u8]) -> Option<Element<'_>> {
    let tag = *input.first()?;
    let first = *input.get(1)? as usize;
    let (len, head) = if first < 0x80 {
        (first, 2)
    } else {
        let n = first & 0x7f;
        if n == 0 || n > 4 {
            return None;
        }
        let mut len = 0usize;
        for b in input.get(2..2 + n)? {
            len = (len << 8) | *b as usize;
        }
        (len, 2 + n)
    };
    let end = head.checked_add(len)?;
    let whole = input.get(..end)?;
    Some((tag, whole, &whole[head..], &input[end..]))
}

/// The public key (SubjectPublicKeyInfo) of an X.509 certificate.
fn spki_of_certificate(cert: &[u8]) -> Option<Vec<u8>> {
    let (_, _, c, _) = der(cert)?;
    let (_, _, tbs, _) = der(c)?;
    let mut rest = tbs;
    // the version, when written ([0])
    if rest.first() == Some(&0xa0) {
        rest = der(rest)?.3;
    }
    // serial, signature algorithm, issuer, validity, subject
    for _ in 0..5 {
        rest = der(rest)?.3;
    }
    let (tag, spki, _, _) = der(rest)?;
    (tag == 0x30).then(|| spki.to_vec())
}

/// The public key of a PEM text: a public key, an RSA public key, or a certificate's.
pub fn public_key_der(pem: &str) -> Result<Vec<u8>, String> {
    for (label, der) in pem_blocks(pem) {
        match label.as_str() {
            "PUBLIC KEY" | "RSA PUBLIC KEY" => return Ok(der),
            "CERTIFICATE" => {
                return spki_of_certificate(&der)
                    .ok_or("the certificate cannot be read (X.509, DER in PEM)".into())
            }
            _ => {}
        }
    }
    Err("not a public key in PEM (-----BEGIN PUBLIC KEY----- or a certificate)".into())
}

fn verify_key(alg: KeyAlg, key: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    use aws_lc_rs::signature as s;
    let with = |a: &'static dyn s::VerificationAlgorithm| {
        s::UnparsedPublicKey::new(a, key).verify(msg, sig).is_ok()
    };
    match alg {
        KeyAlg::RsaSha256 => with(&s::RSA_PKCS1_2048_8192_SHA256),
        KeyAlg::RsaPssSha256 => with(&s::RSA_PSS_2048_8192_SHA256),
        // DER, as most write it; r and s side by side (64 bytes), as a JWT does
        KeyAlg::EcdsaP256Sha256 if sig.len() == 64 => with(&s::ECDSA_P256_SHA256_FIXED),
        KeyAlg::EcdsaP256Sha256 => with(&s::ECDSA_P256_SHA256_ASN1),
        KeyAlg::Ed25519 => with(&s::ED25519),
    }
}

fn key_check(
    alg: KeyAlg,
    s: &Signed,
    k: &Keys,
    r: &Request,
    id_header: Option<&str>,
) -> Result<(), String> {
    let name = shown(s);
    let pem = k
        .public_key
        .as_deref()
        .ok_or("the public key (inbound_public_key) is not set where the app runs")?;
    let key = public_key_der(pem)?;
    let (sigs, t) = signatures(s, r.headers);
    if sigs.is_empty() {
        return Err(format!("no {name} header"));
    }
    let message = signed_message(s, r, id_header, t)?;
    let ok = sigs
        .iter()
        .filter_map(|v| if s.base64 { unbase64(v) } else { unhex(v) })
        .any(|sig| verify_key(alg, &key, &message, &sig));
    if ok {
        Ok(())
    } else {
        Err(format!("the signature of {name} does not match"))
    }
}

// ---- the senders' own ways ------------------------------------------------------------------

/// Twilio: base64 HMAC-SHA1 of the url and, for a form, its parameters sorted by name, each
/// name followed by its value; a JSON body is signed by its SHA-256 in `bodySHA256` of the url.
fn twilio(k: &Keys, r: &Request) -> Result<(), String> {
    let got = header(r.headers, "X-Twilio-Signature")
        .and_then(unbase64)
        .ok_or("no X-Twilio-Signature header")?;
    let mut data = r.url.as_bytes().to_vec();
    match query(r.query, "bodySHA256") {
        Some(want) => {
            if !same(
                sha256_hex(r.body).as_bytes(),
                want.to_ascii_lowercase().as_bytes(),
            ) {
                return Err("the body is not the one bodySHA256 of the url says".into());
            }
        }
        None => {
            let form = std::str::from_utf8(r.body).map_err(|_| "the body is not text (UTF-8)")?;
            let mut params = parse_query(form);
            params.sort();
            for (n, v) in params {
                data.extend_from_slice(n.as_bytes());
                data.extend_from_slice(v.as_bytes());
            }
        }
    }
    for s in &k.secrets {
        if same(&got, &mac_with(Digest::Sha1, s.as_bytes(), &data)) {
            return Ok(());
        }
    }
    Err("the signature of X-Twilio-Signature does not match".into())
}

/// `a=1&b=x%20y`: the parameters, decoded (`+` is a space).
pub fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = b
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok()) // fallback: not ASCII, kept as it is
            .and_then(|h| u8::from_str_radix(h, 16).ok()); // fallback: not hex, kept as it is
        match (b[i], hex) {
            (b'+', _) => out.push(b' '),
            (b'%', Some(x)) => {
                out.push(x);
                i += 2;
            }
            (x, _) => out.push(x),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A value of a JSON document as text, the way senders put it in what they sign.
fn text_of(v: Option<&J>) -> String {
    match v {
        None | Some(J::Null) => String::new(),
        Some(J::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

/// Adyen: each item of the batch, its fields joined by `:`, signed with the hex key in its
/// `additionalData.hmacSignature`; every item must be.
fn adyen(k: &Keys, r: &Request) -> Result<(), String> {
    let doc: J = serde_json::from_slice(r.body).map_err(|e| format!("not JSON: {e}"))?;
    let items = doc["notificationItems"]
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or("no notificationItems")?;
    let keys: Vec<Vec<u8>> = k
        .secrets
        .iter()
        .map(|s| secret_bytes(SecretEncoding::Hex, s))
        .collect::<Result<_, _>>()?;
    for (n, item) in items.iter().enumerate() {
        let i = &item["NotificationRequestItem"];
        let fields = [
            text_of(i.get("pspReference")),
            text_of(i.get("originalReference")),
            text_of(i.get("merchantAccountCode")),
            text_of(i.get("merchantReference")),
            text_of(i["amount"].get("value")),
            text_of(i["amount"].get("currency")),
            text_of(i.get("eventCode")),
            text_of(i.get("success")),
        ];
        let signed = fields.join(":");
        let got = i["additionalData"]["hmacSignature"]
            .as_str()
            .and_then(unbase64)
            .ok_or(format!("item {}: no additionalData.hmacSignature", n + 1))?;
        if !keys
            .iter()
            .any(|key| same(&got, &mac_with(Digest::Sha256, key, signed.as_bytes())))
        {
            return Err(format!("item {}: the hmacSignature does not match", n + 1));
        }
    }
    Ok(())
}

/// The CRC-32 (IEEE) of a body, as PayPal signs it.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

/// Where PayPal's certificate may be fetched from: https, a host of paypal.com.
pub fn paypal_cert_url_ok(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or(""); // fallback: no host, refused below
    !host.contains(['@', ':'])
        && (host == "api.paypal.com"
            || host == "api.sandbox.paypal.com"
            || host.ends_with(".paypal.com"))
}

/// PayPal: RSA-SHA256 of `<transmission id>|<time>|<webhook id>|<CRC-32 of the body>`, with
/// the key of the certificate at `paypal-cert-url` (fetched).
fn paypal(k: &Keys, r: &Request) -> Result<(), String> {
    let h = |n: &'static str| header(r.headers, n).ok_or(format!("no {n} header"));
    let id = h("paypal-transmission-id")?;
    let time = h("paypal-transmission-time")?;
    let sig =
        unbase64(h("paypal-transmission-sig")?).ok_or("paypal-transmission-sig is not base64")?;
    if let Some(a) = header(r.headers, "paypal-auth-algo") {
        if !a.eq_ignore_ascii_case("SHA256withRSA") {
            return Err(format!("paypal-auth-algo `{a}` is not SHA256withRSA"));
        }
    }
    let webhook_id = k
        .webhook_id
        .as_deref()
        .ok_or("the webhook id (inbound_webhook_id) is not set where the app runs")?;
    let cert = k
        .fetched
        .as_deref()
        .ok_or("PayPal's certificate was not fetched")?;
    let key = public_key_der(cert)?;
    let signed = format!("{id}|{time}|{webhook_id}|{}", crc32(r.body));
    if verify_key(KeyAlg::RsaSha256, &key, signed.as_bytes(), &sig) {
        Ok(())
    } else {
        Err("the signature of paypal-transmission-sig does not match".into())
    }
}

/// eBay's `X-EBAY-SIGNATURE`: base64 of JSON with the key's id and an ECDSA signature.
fn ebay_signature(r: &Request) -> Result<J, String> {
    let h = header(r.headers, "X-EBAY-SIGNATURE").ok_or("no X-EBAY-SIGNATURE header")?;
    let bytes = unbase64(h).ok_or("X-EBAY-SIGNATURE is not base64")?;
    serde_json::from_slice(&bytes).map_err(|e| format!("X-EBAY-SIGNATURE is not JSON: {e}"))
}

/// eBay: ECDSA (P-256, SHA-256) of the body, with the key eBay's API gives for its `kid`.
fn ebay(k: &Keys, r: &Request) -> Result<(), String> {
    let s = ebay_signature(r)?;
    if let Some(d) = s["digest"].as_str() {
        if !d.eq_ignore_ascii_case("SHA256") {
            return Err(format!("X-EBAY-SIGNATURE: the digest {d} is not SHA256"));
        }
    }
    let sig = s["signature"]
        .as_str()
        .and_then(unbase64)
        .ok_or("X-EBAY-SIGNATURE has no signature")?;
    let fetched = k
        .fetched
        .as_deref()
        .ok_or("eBay's public key was not fetched")?;
    let pem = match serde_json::from_str::<J>(fetched) {
        Ok(j) => j["key"].as_str().map(str::to_string),
        Err(_) => Some(fetched.to_string()),
    }
    .ok_or("eBay's answer has no key")?;
    let key = public_key_der(&pem)?;
    if verify_key(KeyAlg::EcdsaP256Sha256, &key, r.body, &sig) {
        Ok(())
    } else {
        Err("the signature of X-EBAY-SIGNATURE does not match".into())
    }
}

/// Soldo: `X-Soldo-Fingerprint-Signature` is the RSA-SHA512 of `X-Soldo-Fingerprint`, which
/// is the hex SHA-512 of the body's fields named by `X-Soldo-Fingerprint-Order`, in that order,
/// followed by the fingerprint token (the secret).
fn soldo(key_pem: Option<&str>, k: &Keys, r: &Request) -> Result<(), String> {
    use sha2::Digest as _;
    let h = |n: &'static str| header(r.headers, n).ok_or(format!("no {n} header"));
    let order = h("X-Soldo-Fingerprint-Order")?;
    let fingerprint = h("X-Soldo-Fingerprint")?.trim().to_ascii_lowercase();
    let sig = unbase64(h("X-Soldo-Fingerprint-Signature")?)
        .ok_or("X-Soldo-Fingerprint-Signature is not base64")?;
    let key = public_key_der(
        key_pem.ok_or("Soldo's public key (inbound_public_key) is not set where the app runs")?,
    )?;
    let signed = aws_lc_rs::signature::UnparsedPublicKey::new(
        &aws_lc_rs::signature::RSA_PKCS1_2048_8192_SHA512,
        &key,
    )
    .verify(fingerprint.as_bytes(), &sig)
    .is_ok();
    if !signed {
        return Err("the signature of X-Soldo-Fingerprint does not match".into());
    }
    let doc: J = serde_json::from_slice(r.body).map_err(|e| format!("not JSON: {e}"))?;
    let mut text = String::new();
    for name in order.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        let at = |root: &J| -> Option<J> {
            let mut cur = root;
            for p in name.split('.') {
                cur = cur.get(p)?;
            }
            Some(cur.clone())
        };
        let v = at(&doc).or_else(|| at(&doc["data"]));
        text.push_str(&text_of(v.as_ref()));
    }
    let ok = k.secrets.iter().any(|token| {
        let want = hex::encode(sha2::Sha512::digest(format!("{text}{token}").as_bytes()));
        same(want.as_bytes(), fingerprint.as_bytes())
    });
    if ok {
        Ok(())
    } else {
        Err("X-Soldo-Fingerprint is not the fingerprint of the body".into())
    }
}

// ---- JSON Web Tokens ------------------------------------------------------------------------

/// The parts of a JWT: its header, its claims, what is signed, the signature.
fn jwt_parts(token: &str) -> Result<(J, J, &str, Vec<u8>), String> {
    let mut it = token.trim().split('.');
    let (Some(h), Some(c), Some(s), None) = (it.next(), it.next(), it.next(), it.next()) else {
        return Err("the token is not a JWT (three parts)".into());
    };
    let json = |p: &str| -> Result<J, String> {
        let b = unbase64(p).ok_or("the token is not base64")?;
        serde_json::from_slice(&b).map_err(|e| format!("the token is not JSON: {e}"))
    };
    let signed = &token.trim()[..h.len() + 1 + c.len()];
    Ok((
        json(h)?,
        json(c)?,
        signed,
        unbase64(s).ok_or("the token's signature is not base64")?,
    ))
}

fn jwt_token<'r>(j: &typerule_sema::manifest::Jwt, r: &Request<'r>) -> Result<&'r str, String> {
    let h = header(r.headers, &j.header).ok_or(format!("no {} header", j.header))?;
    let h = h.trim();
    if j.prefix.is_empty() {
        return Ok(h);
    }
    if h.len() >= j.prefix.len() && h[..j.prefix.len()].eq_ignore_ascii_case(&j.prefix) {
        Ok(h[j.prefix.len()..].trim())
    } else {
        Err(format!("{} is not `{}<token>`", j.header, j.prefix))
    }
}

/// The `kid` of a JWT in the request, to find its key among the sender's.
fn jwt_kid(j: &typerule_sema::manifest::Jwt, r: &Request) -> Option<String> {
    let token = match jwt_token(j, r) {
        Ok(t) => t,
        Err(_) => return None,
    };
    let (h, _, _, _) = match jwt_parts(token) {
        Ok(p) => p,
        Err(_) => return None,
    };
    h["kid"].as_str().map(str::to_string)
}

/// Whether a JWKS holds the key `kid`.
pub fn jwks_has(jwks: &str, kid: &str) -> bool {
    match serde_json::from_str::<J>(jwks) {
        Ok(j) => j["keys"]
            .as_array()
            .is_some_and(|ks| ks.iter().any(|k| k["kid"].as_str() == Some(kid))),
        Err(_) => false,
    }
}

fn jwk_verify(jwk: &J, alg: &str, msg: &[u8], sig: &[u8]) -> bool {
    use aws_lc_rs::signature as s;
    let part = |k: &str| jwk[k].as_str().and_then(unbase64);
    match (jwk["kty"].as_str(), alg) {
        (Some("RSA"), "RS256" | "PS256") => {
            let (Some(n), Some(e)) = (part("n"), part("e")) else {
                return false;
            };
            let params = if alg == "RS256" {
                &s::RSA_PKCS1_2048_8192_SHA256
            } else {
                &s::RSA_PSS_2048_8192_SHA256
            };
            s::RsaPublicKeyComponents { n, e }
                .verify(params, msg, sig)
                .is_ok()
        }
        (Some("EC"), "ES256" | "ES384") => {
            let (Some(x), Some(y)) = (part("x"), part("y")) else {
                return false;
            };
            let mut point = vec![4u8];
            point.extend(x);
            point.extend(y);
            let a: &'static dyn s::VerificationAlgorithm = if alg == "ES256" {
                &s::ECDSA_P256_SHA256_FIXED
            } else {
                &s::ECDSA_P384_SHA384_FIXED
            };
            s::UnparsedPublicKey::new(a, point).verify(msg, sig).is_ok()
        }
        (Some("OKP"), "EdDSA") => match part("x") {
            Some(x) => s::UnparsedPublicKey::new(&s::ED25519, x)
                .verify(msg, sig)
                .is_ok(),
            None => false,
        },
        _ => false,
    }
}

fn pem_verify(pem: &str, alg: &str, msg: &[u8], sig: &[u8]) -> Result<bool, String> {
    use aws_lc_rs::signature as s;
    let key = public_key_der(pem)?;
    let a: &'static dyn s::VerificationAlgorithm = match alg {
        "RS256" => &s::RSA_PKCS1_2048_8192_SHA256,
        "PS256" => &s::RSA_PSS_2048_8192_SHA256,
        "ES256" => &s::ECDSA_P256_SHA256_FIXED,
        "ES384" => &s::ECDSA_P384_SHA384_FIXED,
        "EdDSA" => &s::ED25519,
        _ => return Ok(false),
    };
    Ok(s::UnparsedPublicKey::new(a, key).verify(msg, sig).is_ok())
}

/// A JWT: its signature (RS256, PS256, ES256, ES384, EdDSA) by the sender's key, its time
/// (`exp`, needed; `nbf`), its issuer and audience when the connection says them.
fn jwt(j: &typerule_sema::manifest::Jwt, k: &Keys, r: &Request) -> Result<(), String> {
    let token = jwt_token(j, r)?;
    let (head, claims, signed, sig) = jwt_parts(token)?;
    let alg = head["alg"].as_str().unwrap_or(""); // fallback: no alg, refused below as not one of those
    if !matches!(alg, "RS256" | "PS256" | "ES256" | "ES384" | "EdDSA") {
        return Err(format!(
            "the token's algorithm `{alg}` is not RS256, PS256, ES256, ES384 or EdDSA"
        ));
    }
    let ok = match (&k.public_key, &k.fetched) {
        (Some(pem), _) => pem_verify(pem, alg, signed.as_bytes(), &sig)?,
        (None, Some(jwks)) => {
            let set: J = serde_json::from_str(jwks)
                .map_err(|e| format!("the sender's keys are not JSON: {e}"))?;
            let keys = set["keys"]
                .as_array()
                .ok_or("the sender's keys have no `keys`")?;
            let kid = head["kid"].as_str();
            keys.iter()
                .filter(|key| kid.is_none() || key["kid"].as_str() == kid)
                .any(|key| jwk_verify(key, alg, signed.as_bytes(), &sig))
        }
        (None, None) => return Err("the sender's key is not set where the app runs".into()),
    };
    if !ok {
        return Err("the token's signature does not match".into());
    }
    // a minute either side, for clocks that are not quite together
    const LEEWAY: i64 = 60;
    let exp = claims["exp"].as_i64().ok_or("the token has no exp")?;
    if r.now > exp + LEEWAY {
        return Err("the token has expired".into());
    }
    if let Some(nbf) = claims["nbf"].as_i64() {
        if r.now + LEEWAY < nbf {
            return Err("the token is not valid yet".into());
        }
    }
    if let Some(iss) = &k.issuer {
        if claims["iss"].as_str() != Some(iss.as_str()) {
            return Err(format!("the token's issuer is not {iss}"));
        }
    }
    for (name, want) in &k.claims {
        if want.is_empty() {
            return Err(format!(
                "the {name} a token must have is not set where the app runs"
            ));
        }
        let got = match &claims[name.as_str()] {
            J::String(s) => s.clone(),
            J::Bool(b) => b.to_string(),
            J::Number(n) => n.to_string(),
            _ => return Err(format!("the token has no {name}")),
        };
        if !same(got.as_bytes(), want.as_bytes()) {
            return Err(format!("the token's {name} is not {want}"));
        }
    }
    if let Some(aud) = &k.audience {
        let ok = match &claims["aud"] {
            J::String(a) => a == aud,
            J::Array(xs) => xs.iter().any(|a| a.as_str() == Some(aud.as_str())),
            _ => false,
        };
        if !ok {
            return Err(format!("the token is not for {aud} (aud)"));
        }
    }
    Ok(())
}

// ---- secrets sent as they are ---------------------------------------------------------------

fn any_secret(k: &Keys, got: &str) -> bool {
    k.secrets.iter().any(|s| same(got.as_bytes(), s.as_bytes()))
}

/// The values at a path of a document: `a.b`, `a[].b` (each item), `a[0].b`.
fn at_path<'d>(doc: &'d J, path: &str) -> Vec<&'d J> {
    let mut cur = vec![doc];
    for part in path.split('.') {
        let (name, index) = match part.split_once('[') {
            Some((n, i)) => (n, Some(i.trim_end_matches(']'))),
            None => (part, None),
        };
        let mut next = Vec::new();
        for c in cur {
            let Some(v) = c.get(name) else { continue };
            match index {
                None => next.push(v),
                Some("") => next.extend(v.as_array().into_iter().flatten()),
                Some(i) => {
                    if let Ok(i) = i.parse::<usize>() {
                        next.extend(v.get(i));
                    }
                }
            }
        }
        cur = next;
    }
    cur
}

fn field(path: &str, k: &Keys, r: &Request) -> Result<(), String> {
    let doc: J = serde_json::from_slice(r.body).map_err(|e| format!("not JSON: {e}"))?;
    let found = at_path(&doc, path);
    if found.is_empty() {
        return Err(format!("the body has no {path}"));
    }
    // each item of a list (`value[].clientState`) has it, each one right
    for v in found {
        let ok = v.as_str().is_some_and(|got| any_secret(k, got));
        if !ok {
            return Err(format!("{path} does not match"));
        }
    }
    Ok(())
}

/// Whether the request proves its sender as the connection says. The error says what is
/// missing or wrong, never a secret.
pub fn check(a: &InboundAuth, k: &Keys, r: &Request) -> Result<(), String> {
    match &a.check {
        Check::Hmac(s) => hmac_check(s, &k.secrets, r, a.id_header.as_deref()),
        Check::Key { alg, signed, .. } => key_check(*alg, signed, k, r, a.id_header.as_deref()),
        Check::Twilio => twilio(k, r),
        Check::Adyen => adyen(k, r),
        Check::Jwt(j) => jwt(j, k, r),
        Check::Paypal { .. } => paypal(k, r),
        Check::Ebay => ebay(k, r),
        Check::Soldo { .. } => soldo(k.public_key.as_deref(), k, r),
        Check::Token => {
            let h = header(r.headers, "Authorization").ok_or("no Authorization header")?;
            let got = h.trim().strip_prefix("Bearer ").unwrap_or("");
            if any_secret(k, got.trim()) {
                Ok(())
            } else {
                Err("the token does not match".into())
            }
        }
        Check::Header(name) => {
            let got = header(r.headers, name).ok_or(format!("no {name} header"))?;
            if any_secret(k, got.trim()) {
                Ok(())
            } else {
                Err(format!("{name} does not match"))
            }
        }
        Check::Query(p) => {
            let got = query(r.query, p).ok_or(format!("no {p} in the query"))?;
            if any_secret(k, got) {
                Ok(())
            } else {
                Err(format!("{p} of the query does not match"))
            }
        }
        Check::Basic { .. } => {
            let h = header(r.headers, "Authorization").ok_or("no Authorization header")?;
            let creds = h
                .trim()
                .strip_prefix("Basic ")
                .and_then(unbase64)
                .and_then(|b| String::from_utf8(b).ok()) // fallback: not UTF-8, refused as not Basic
                .ok_or("Authorization is not Basic")?;
            let (user, password) = creds.split_once(':').unwrap_or((&creds, "")); // fallback: no `:`, a wrong password
            let user_ok = k
                .user
                .as_deref()
                .is_some_and(|u| same(u.as_bytes(), user.as_bytes()));
            if user_ok & any_secret(k, password) {
                Ok(())
            } else {
                Err("the user or the password does not match".into())
            }
        }
        Check::Field(path) => field(path, k, r),
        Check::OAuth2 { .. } => {
            let h = header(r.headers, "Authorization").ok_or("no Authorization header")?;
            let got = h.trim().strip_prefix("Bearer ").unwrap_or(""); // fallback: not a bearer token, refused below
            token_holds(k, got.trim(), r.now)
        }
        Check::None => Ok(()),
    }
}

// ---- tokens this app issues (`oauth2`) ------------------------------------------------------

/// How long a token issued at `/in/<connection>/oauth/token` holds, in seconds.
pub const TOKEN_LASTS_S: i64 = 300;

/// What signs a token: the client's secret, so that nothing is kept and a new secret ends the
/// tokens of the old one.
fn token_mac(secret: &str, payload: &str) -> Vec<u8> {
    mac_with(
        Digest::Sha256,
        secret.as_bytes(),
        format!("typerule inbound oauth2\n{payload}").as_bytes(),
    )
}

fn b64url(b: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// A token for `client_id`, holding [`TOKEN_LASTS_S`] from `now`: its claims and their HMAC by
/// the secret, `<claims>.<signature>` in base64url.
pub fn issue_token(secret: &str, client_id: &str, now: i64) -> String {
    let payload = b64url(
        json!({ "cid": client_id, "exp": now + TOKEN_LASTS_S })
            .to_string()
            .as_bytes(),
    );
    format!("{payload}.{}", b64url(&token_mac(secret, &payload)))
}

/// Whether a bearer token is one this app issued to the connection's client, not expired.
fn token_holds(k: &Keys, token: &str, now: i64) -> Result<(), String> {
    let (payload, sig) = token.split_once('.').ok_or("not a token of this app")?;
    let sig = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(sig)
        .map_err(|_| "not a token of this app")?;
    if !k.secrets.iter().any(|s| same(&token_mac(s, payload), &sig)) {
        return Err("the token's signature does not match".into());
    }
    let claims: J = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|e| e.to_string())
        .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
        .map_err(|e| format!("the token cannot be read: {e}"))?;
    let client_ok = match (&k.user, claims["cid"].as_str()) {
        (Some(want), Some(got)) => same(want.as_bytes(), got.as_bytes()),
        _ => false,
    };
    if !client_ok {
        return Err("the token is of another client".into());
    }
    if claims["exp"].as_i64().is_none_or(|exp| now >= exp) {
        return Err("the token has expired".into());
    }
    Ok(())
}

/// `POST /in/<connection>/oauth/token`: a token for the client that proves itself with its id
/// and secret (basic authentication, or `client_id` and `client_secret` in the form), the
/// client credentials grant (RFC 6749, 4.4). `Err`: why it is refused, said in the log.
pub fn token_endpoint(k: &Keys, r: &Request) -> Result<Answer, (Answer, String)> {
    let oauth_error = |status: u16, e: &str, why: &str| {
        let mut a = Answer::json(status, json!({ "error": e }));
        a.headers.push(("Cache-Control".into(), "no-store".into()));
        (a, why.to_string())
    };
    if !r.method.eq_ignore_ascii_case("POST") {
        return Err(oauth_error(
            405,
            "invalid_request",
            "the token is asked with a POST",
        ));
    }
    let form = parse_query(std::str::from_utf8(r.body).unwrap_or("")); // fallback: a body that is not text has no fields
    let field = |n: &str| form.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone());
    if field("grant_type").as_deref() != Some("client_credentials") {
        return Err(oauth_error(
            400,
            "unsupported_grant_type",
            "the token is asked with grant_type=client_credentials",
        ));
    }
    let basic = header(r.headers, "Authorization")
        .and_then(|h| h.trim().strip_prefix("Basic "))
        .and_then(unbase64)
        .and_then(|b| String::from_utf8(b).ok()) // fallback: not UTF-8, as if not sent
        .and_then(|c| {
            let (u, p) = c.split_once(':')?;
            Some((u.to_string(), p.to_string()))
        });
    let (id, secret) = match (basic, field("client_id"), field("client_secret")) {
        (Some(b), _, _) => b,
        (None, Some(i), Some(s)) => (i, s),
        _ => {
            return Err(oauth_error(
                401,
                "invalid_client",
                "the client did not say its id and secret",
            ))
        }
    };
    // as written, or decoded as RFC 6749 asks a client to encode them in basic authentication
    let id_ok = k.user.as_deref().is_some_and(|want| {
        same(want.as_bytes(), id.as_bytes())
            || same(want.as_bytes(), percent_decode(&id).as_bytes())
    });
    let secret_ok = any_secret(k, &secret) || any_secret(k, &percent_decode(&secret));
    if !(id_ok && secret_ok) {
        return Err(oauth_error(
            401,
            "invalid_client",
            "the client's id or secret does not match",
        ));
    }
    let Some(signing) = k.secrets.first() else {
        return Err(oauth_error(
            503,
            "server_error",
            "the secret is not set where the app runs",
        ));
    };
    let mut a = Answer::json(
        200,
        json!({
            "access_token": issue_token(signing, k.user.as_deref().unwrap_or(""), r.now), // fallback: checked above, the client's id is set
            "token_type": "Bearer",
            "expires_in": TOKEN_LASTS_S,
        }),
    );
    a.headers.push(("Cache-Control".into(), "no-store".into()));
    Ok(a)
}

/// The old entry point: `preset` (one of the first ones: `typerule`, `stripe`, `hmac`,
/// `shopify`, `github`, `token`) with its secrets, for a body and its headers.
pub fn verify(
    preset: &str,
    secrets: &[&str],
    headers: &[(String, String)],
    body: &[u8],
    now: i64,
) -> Result<(), String> {
    let toml = format!("[vars]\nS = {{ secret = true }}\n\n[connections.c]\nkind = \"http\"\nurl = \"https://x.example.com\"\ninbound_signature = \"{preset}\"\ninbound_secret = {{ var = \"S\" }}\n");
    let m = typerule_sema::manifest::parse(&toml)
        .map_err(|_| format!("`{preset}` is not a way of signing TypeRule knows"))?;
    let a = m
        .connection("c")
        .and_then(|c| c.inbound.clone())
        .ok_or(format!("`{preset}` is not a way of signing TypeRule knows"))?;
    let keys = Keys {
        secrets: secrets.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    };
    check(
        &a,
        &keys,
        &Request {
            method: "POST",
            headers,
            body,
            now,
            ..Default::default()
        },
    )
}

// ---- what is fetched ------------------------------------------------------------------------

/// A key the check needs from elsewhere, which the host fetches (and keeps) before the check.
#[derive(Clone, Debug)]
pub enum Fetch {
    /// a public document over https: the sender's keys (JWKS: `kid` the one it must hold), a
    /// certificate
    Public { url: String, kid: Option<String> },
    /// a key asked of the connection's API with its credentials (eBay)
    Api(Box<crate::deliver::Pull>),
}

impl Fetch {
    pub fn url(&self) -> &str {
        match self {
            Fetch::Public { url, .. } => url,
            Fetch::Api(p) => &p.url,
        }
    }
}

/// What a request needs fetched before it is checked: `Ok(None)` nothing; for eBay, the path
/// of its key on the connection's API (`/commerce/notification/v1/public_key/<kid>`).
pub enum Needs {
    Nothing,
    Public { url: String, kid: Option<String> },
    ApiPath(String),
}

pub fn needs(a: &InboundAuth, r: &Request) -> Result<Needs, String> {
    match &a.check {
        Check::Jwt(j) => match &j.jwks_url {
            Some(url) => Ok(Needs::Public {
                url: url.clone(),
                kid: jwt_kid(j, r),
            }),
            None => Ok(Needs::Nothing),
        },
        Check::Paypal { .. } => {
            let url = header(r.headers, "paypal-cert-url").ok_or("no paypal-cert-url header")?;
            if !paypal_cert_url_ok(url) {
                return Err(format!(
                    "paypal-cert-url `{url}` is not an https address of paypal.com"
                ));
            }
            Ok(Needs::Public {
                url: url.to_string(),
                kid: None,
            })
        }
        Check::Ebay => {
            let s = ebay_signature(r)?;
            let kid = s["kid"]
                .as_str()
                .filter(|k| {
                    !k.is_empty()
                        && k.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                })
                .ok_or("X-EBAY-SIGNATURE has no kid")?;
            Ok(Needs::ApiPath(format!(
                "/commerce/notification/v1/public_key/{kid}"
            )))
        }
        _ => Ok(Needs::Nothing),
    }
}

// ---- handshakes -----------------------------------------------------------------------------

/// What is answered: a status, a body (JSON, or text of a type), headers.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub status: u16,
    pub body: Body,
    pub headers: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Json(J),
    Text { content_type: String, text: String },
}

impl Answer {
    pub fn json(status: u16, j: J) -> Answer {
        Answer {
            status,
            body: Body::Json(j),
            headers: Vec::new(),
        }
    }

    pub fn text(status: u16, content_type: &str, text: impl Into<String>) -> Answer {
        Answer {
            status,
            body: Body::Text {
                content_type: content_type.to_string(),
                text: text.into(),
            },
            headers: Vec::new(),
        }
    }

    /// Text sent back as the sender wrote it: never read as anything but text.
    fn echo(text: &str) -> Answer {
        let mut a = Answer::text(200, "text/plain; charset=utf-8", text);
        a.headers
            .push(("X-Content-Type-Options".into(), "nosniff".into()));
        a
    }
}

/// Whether a handshake waits for the request's check (it is signed) or comes before it.
pub fn handshake_is_signed(h: &Handshake) -> bool {
    matches!(
        h,
        Handshake::Slack | Handshake::FattureInCloud | Handshake::Xero
    )
}

/// The answer to a handshake, when the request is one. `verify_tokens`: the values of
/// `inbound_verify_token`; `url`: the address the sender was given.
pub fn handshake(
    h: &Handshake,
    r: &Request,
    verify_tokens: &[String],
    url: &str,
) -> Option<Answer> {
    let get = r.method.eq_ignore_ascii_case("GET");
    match h {
        Handshake::Meta => {
            if !get || query(r.query, "hub.mode") != Some("subscribe") {
                return None;
            }
            let token = query(r.query, "hub.verify_token").unwrap_or(""); // fallback: none, refused below
            let challenge = query(r.query, "hub.challenge")?;
            if verify_tokens
                .iter()
                .any(|t| same(t.as_bytes(), token.as_bytes()))
            {
                Some(Answer::echo(challenge))
            } else {
                Some(Answer::json(
                    403,
                    json!({ "error": "hub.verify_token does not match" }),
                ))
            }
        }
        Handshake::Slack => {
            let doc: J = serde_json::from_slice(r.body).ok()?; // fallback: not JSON, not a handshake
            if doc["type"] != "url_verification" {
                return None;
            }
            Some(Answer::json(200, json!({ "challenge": doc["challenge"] })))
        }
        Handshake::Graph => query(r.query, "validationToken").map(Answer::echo),
        Handshake::Dropbox | Handshake::Adobe if get => {
            query(r.query, "challenge").map(Answer::echo)
        }
        Handshake::Dropbox | Handshake::Adobe => None,
        Handshake::Ebay => {
            let code = query(r.query, "challenge_code").filter(|_| get)?;
            let token = verify_tokens.first()?;
            let base = url.split('?').next().unwrap_or(url); // fallback: a url without a query
            Some(Answer::json(
                200,
                json!({ "challengeResponse": sha256_hex(format!("{code}{token}{base}").as_bytes()) }),
            ))
        }
        Handshake::Intercom => r
            .method
            .eq_ignore_ascii_case("HEAD")
            .then(|| Answer::text(200, "text/plain", "")),
        Handshake::Mailchimp => {
            (get && r.query.is_empty()).then(|| Answer::text(200, "text/plain", ""))
        }
        Handshake::Woocommerce => {
            let body = std::str::from_utf8(r.body).ok()?; // fallback: not text, not a ping
            let form = parse_query(body);
            (form.len() == 1 && form[0].0 == "webhook_id")
                .then(|| Answer::text(200, "text/plain", ""))
        }
        Handshake::Google => header(r.headers, "X-Goog-Resource-State")
            .filter(|s| s.trim() == "sync")
            .map(|_| Answer::text(200, "text/plain", "")),
        Handshake::FattureInCloud => {
            let c = header(r.headers, "x-fic-verification-challenge")
                .or_else(|| query(r.query, "x-fic-verification-challenge"))?;
            Some(Answer::json(200, json!({ "verification": c })))
        }
        Handshake::Xero => {
            let doc: J = serde_json::from_slice(r.body).ok()?; // fallback: not JSON, not a handshake
            doc["events"]
                .as_array()
                .is_some_and(|e| e.is_empty())
                .then(|| Answer::text(200, "text/plain", ""))
        }
        Handshake::Echo(p) => query(r.query, p).map(Answer::echo),
    }
}

// ---- what is kept ---------------------------------------------------------------------------

/// The headers kept with a message, to handle it again as it came (`header("…")` in its code):
/// all of them but the credentials (anything that is or carries a secret, a signature, a
/// token, a cookie) and those of the connection itself, as a JSON object of lower-case names.
pub fn kept_headers(a: &InboundAuth, headers: &[(String, String)]) -> String {
    let mut out = serde_json::Map::new();
    let secret_header = match &a.check {
        Check::Header(h) => Some(h.to_ascii_lowercase()),
        _ => None,
    };
    let signature = match &a.check {
        Check::Hmac(s) | Check::Key { signed: s, .. } => Some(s.header.to_ascii_lowercase()),
        Check::Jwt(j) => Some(j.header.to_ascii_lowercase()),
        _ => None,
    };
    for (k, v) in headers {
        let k = k.to_ascii_lowercase();
        let credential = [
            "authorization",
            "cookie",
            "signature",
            "secret",
            "token",
            "password",
            "api-key",
            "apikey",
            "x-api-key",
        ]
        .iter()
        .any(|c| k.contains(c))
            || secret_header.as_deref() == Some(k.as_str())
            || signature.as_deref().is_some_and(|s| k.starts_with(s));
        let transport = matches!(
            k.as_str(),
            "content-length"
                | "connection"
                | "transfer-encoding"
                | "keep-alive"
                | "te"
                | "upgrade"
                | "expect"
        );
        if credential || transport {
            continue;
        }
        match out.get_mut(&k) {
            Some(J::String(s)) => {
                s.push_str(", ");
                s.push_str(v);
            }
            _ => {
                out.insert(k, J::String(v.clone()));
            }
        }
    }
    J::Object(out).to_string()
}

/// The value of `name` among the headers kept with a message (`kept_headers`).
pub fn kept_header(kept: &str, name: &str) -> Option<String> {
    let j: J = serde_json::from_str(kept).ok()?; // fallback: kept by kept_headers, always JSON
    j.get(name.to_ascii_lowercase())
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// The hex SHA-256 of a body: what tells two messages apart when the inbound has no key.
pub fn hash(body: &[u8]) -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest(body))
}

#[cfg(all(test, feature = "private-tests"))]
#[rustfmt::skip]
#[path = "../../../../core-tests/crates/typerule-server/src/inbound.tests.rs"]
mod tests;
