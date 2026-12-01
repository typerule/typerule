//! Messages received by an `inbound` (`inbound ShopOrder via shop path "/orders" as m: …`):
//! how a sender proves a message comes from it, by the preset of its connection
//! (`inbound_signature` in typerule.toml), with the secret of `inbound_secret` (and, while it
//! switches, `inbound_secret_previous`).
//!
//! | Preset | What the sender adds |
//! |---|---|
//! | `typerule` | `TypeRule-Signature: t=<unix seconds>,v1=<hex HMAC-SHA256 of "<t>.<body>">` (what TypeRule's own webhooks send) |
//! | `stripe` | `Stripe-Signature: t=<unix seconds>,v1=<hex HMAC-SHA256 of "<t>.<body>">` |
//! | `hmac` | `X-Signature: <hex HMAC-SHA256 of the body>` (`sha256=` in front is accepted) |
//! | `shopify` | `X-Shopify-Hmac-Sha256: <base64 HMAC-SHA256 of the body>` |
//! | `github` | `X-Hub-Signature-256: sha256=<hex HMAC-SHA256 of the body>` |
//! | `token` | `Authorization: Bearer <secret>` |
//!
//! A timestamped signature older (or newer) than five minutes is refused: a recorded message
//! sent again later is not taken. Every comparison is in constant time.

use hmac::{Hmac, Mac};

/// How far a timestamp of a signature may be from now.
const TOLERANCE_S: i64 = 300;

fn mac(key: &str, message: &[u8]) -> Vec<u8> {
    let mut m = Hmac::<sha2::Sha256>::new_from_slice(key.as_bytes()).expect("any key length");
    m.update(message);
    m.finalize().into_bytes().to_vec()
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn header<'h>(headers: &'h [(String, String)], name: &str) -> Option<&'h str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// Whether `body` with `headers` is signed by one of `secrets` in the way of `preset`, at
/// `now` (unix seconds). The error says what is missing or wrong, never a secret.
pub fn verify(
    preset: &str,
    secrets: &[&str],
    headers: &[(String, String)],
    body: &[u8],
    now: i64,
) -> Result<(), String> {
    use base64::Engine;
    let any = |f: &dyn Fn(&str) -> bool| secrets.iter().any(|s| f(s));
    let timestamped = |name: &str| -> Result<(), String> {
        let h = header(headers, name).ok_or(format!("no {name} header"))?;
        let mut t = None;
        let mut sigs = Vec::new();
        for part in h.split(',') {
            match part.trim().split_once('=') {
                Some(("t", v)) => t = v.parse::<i64>().ok(),
                Some(("v1", v)) => sigs.push(v.to_string()),
                _ => {}
            }
        }
        let t = t.ok_or(format!("{name} has no t=<unix seconds>"))?;
        if (now - t).abs() > TOLERANCE_S {
            return Err(format!("{name} is more than {TOLERANCE_S} s from now: a message sent again later is not taken"));
        }
        let mut signed = format!("{t}.").into_bytes();
        signed.extend_from_slice(body);
        let ok = any(&|s| {
            let want = hex::encode(mac(s, &signed));
            sigs.iter().any(|v| same(v.as_bytes(), want.as_bytes()))
        });
        if ok {
            Ok(())
        } else {
            Err(format!("the signature of {name} does not match"))
        }
    };
    let hex_of = |name: &str, prefix: &str| -> Result<(), String> {
        let h = header(headers, name).ok_or(format!("no {name} header"))?;
        let got = h.trim().strip_prefix(prefix).unwrap_or(h.trim());
        let ok = any(&|s| same(got.as_bytes(), hex::encode(mac(s, body)).as_bytes()));
        if ok {
            Ok(())
        } else {
            Err(format!("the signature of {name} does not match"))
        }
    };
    match preset {
        "typerule" => timestamped("TypeRule-Signature"),
        "stripe" => timestamped("Stripe-Signature"),
        "hmac" => hex_of("X-Signature", "sha256="),
        "github" => hex_of("X-Hub-Signature-256", "sha256="),
        "shopify" => {
            let h = header(headers, "X-Shopify-Hmac-Sha256")
                .ok_or("no X-Shopify-Hmac-Sha256 header")?;
            let ok = any(&|s| {
                let want = base64::engine::general_purpose::STANDARD.encode(mac(s, body));
                same(h.trim().as_bytes(), want.as_bytes())
            });
            if ok {
                Ok(())
            } else {
                Err("the signature of X-Shopify-Hmac-Sha256 does not match".into())
            }
        }
        "token" => {
            let h = header(headers, "Authorization").ok_or("no Authorization header")?;
            let got = h.trim().strip_prefix("Bearer ").unwrap_or("");
            if any(&|s| same(got.as_bytes(), s.as_bytes())) {
                Ok(())
            } else {
                Err("the token does not match".into())
            }
        }
        other => Err(format!("`{other}` is not a way of signing TypeRule knows")),
    }
}

/// The hex SHA-256 of a body: what tells two messages apart when the inbound has no key.
pub fn hash(body: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(body))
}

#[cfg(all(test, feature = "private-tests"))]
#[rustfmt::skip]
#[path = "../../../../core-tests/crates/typerule-server/src/inbound.tests.rs"]
mod tests;
