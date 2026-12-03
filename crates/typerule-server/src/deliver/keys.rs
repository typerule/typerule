//! The private keys a connection signs with (PEM: PKCS#8, PKCS#1 RSA, SEC1 EC), the signatures
//! made with them and with secrets, and the JWTs a token url is given (RFC 7523).

use base64::Engine as _;
use serde_json::{json, Value as J};
use typerule_sema::manifest::{JwtAlg, SignAlg};

/// A signature with a private key or a secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Alg {
    HmacSha1,
    HmacSha256,
    HmacSha512,
    RsaSha256,
    RsaSha512,
    RsaPssSha256,
    RsaPssSha512,
    /// DER, as most write it
    EcdsaP256Sha256,
    /// r and s side by side, as a JWT and RFC 9421 want it
    EcdsaP256Sha256Fixed,
    Ed25519,
}

impl From<SignAlg> for Alg {
    fn from(a: SignAlg) -> Alg {
        match a {
            SignAlg::HmacSha256 => Alg::HmacSha256,
            SignAlg::HmacSha512 => Alg::HmacSha512,
            SignAlg::RsaSha256 => Alg::RsaSha256,
            SignAlg::RsaSha512 => Alg::RsaSha512,
            SignAlg::RsaPssSha256 => Alg::RsaPssSha256,
            SignAlg::EcdsaP256Sha256 => Alg::EcdsaP256Sha256,
            SignAlg::Ed25519 => Alg::Ed25519,
        }
    }
}

pub(crate) fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub(crate) fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn sha256(bytes: &[u8]) -> Vec<u8> {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).to_vec()
}

pub(crate) fn hmac(alg: Alg, key: &[u8], msg: &[u8]) -> Vec<u8> {
    use hmac::{Hmac, Mac};
    match alg {
        Alg::HmacSha1 => {
            let k = aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, key);
            aws_lc_rs::hmac::sign(&k, msg).as_ref().to_vec()
        }
        Alg::HmacSha512 => {
            let mut m = Hmac::<sha2::Sha512>::new_from_slice(key).expect("any key length");
            m.update(msg);
            m.finalize().into_bytes().to_vec()
        }
        _ => {
            let mut m = Hmac::<sha2::Sha256>::new_from_slice(key).expect("any key length");
            m.update(msg);
            m.finalize().into_bytes().to_vec()
        }
    }
}

/// The blocks of a PEM text: label and bytes.
pub(crate) fn pem_blocks(text: &str) -> Vec<(String, Vec<u8>)> {
    // a value given on one line may have its breaks as `\n`
    let text = text.replace("\\n", "\n");
    let mut out = Vec::new();
    let mut rest = text.as_str();
    while let Some(i) = rest.find("-----BEGIN ") {
        let after = &rest[i + 11..];
        let Some(j) = after.find("-----") else { break };
        let label = after[..j].to_string();
        let body = &after[j + 5..];
        let end = format!("-----END {label}-----");
        let Some(k) = body.find(&end) else { break };
        let text: String = body[..k].chars().filter(|c| !c.is_whitespace()).collect();
        if let Ok(der) = base64::engine::general_purpose::STANDARD.decode(text) {
            out.push((label, der));
        }
        rest = &body[k + end.len()..];
    }
    out
}

/// The DER of the first certificate of a PEM text.
pub(crate) fn certificate_der(pem: &str) -> Result<Vec<u8>, String> {
    pem_blocks(pem)
        .into_iter()
        .find(|(l, _)| l == "CERTIFICATE")
        .map(|(_, d)| d)
        .ok_or_else(|| "not a certificate in PEM (-----BEGIN CERTIFICATE-----)".to_string())
}

/// What a key that cannot be used says: never the key.
fn unusable(what: &str) -> String {
    format!("the private key is not {what} in PEM (PKCS#8 `BEGIN PRIVATE KEY`, `BEGIN RSA PRIVATE KEY` or `BEGIN EC PRIVATE KEY`)")
}

/// `msg` signed with `key`: a PEM private key, or the secret of an HMAC.
pub(crate) fn sign(alg: Alg, key: &str, msg: &[u8]) -> Result<Vec<u8>, String> {
    use aws_lc_rs::signature as s;
    let rng = aws_lc_rs::rand::SystemRandom::new();
    if matches!(alg, Alg::HmacSha1 | Alg::HmacSha256 | Alg::HmacSha512) {
        return Ok(hmac(alg, key.as_bytes(), msg));
    }
    let blocks = pem_blocks(key);
    let find = |labels: &[&str]| {
        blocks
            .iter()
            .find(|(l, _)| labels.contains(&l.as_str()))
            .map(|(l, d)| (l.as_str(), d.as_slice()))
    };
    match alg {
        Alg::RsaSha256 | Alg::RsaSha512 | Alg::RsaPssSha256 | Alg::RsaPssSha512 => {
            let (label, der) =
                find(&["PRIVATE KEY", "RSA PRIVATE KEY"]).ok_or_else(|| unusable("an RSA key"))?;
            let key = if label == "RSA PRIVATE KEY" {
                s::RsaKeyPair::from_der(der)
            } else {
                s::RsaKeyPair::from_pkcs8(der)
            }
            .map_err(|e| format!("{} ({e})", unusable("an RSA key of 2048 bits or more")))?;
            let pad: &'static dyn s::RsaEncoding = match alg {
                Alg::RsaSha256 => &s::RSA_PKCS1_SHA256,
                Alg::RsaSha512 => &s::RSA_PKCS1_SHA512,
                Alg::RsaPssSha256 => &s::RSA_PSS_SHA256,
                _ => &s::RSA_PSS_SHA512,
            };
            let mut out = vec![0u8; key.public_modulus_len()];
            key.sign(pad, &rng, msg, &mut out)
                .map_err(|_| "the RSA signature could not be made".to_string())?;
            Ok(out)
        }
        Alg::EcdsaP256Sha256 | Alg::EcdsaP256Sha256Fixed => {
            let (_, der) =
                find(&["PRIVATE KEY", "EC PRIVATE KEY"]).ok_or_else(|| unusable("a P-256 key"))?;
            let how = if alg == Alg::EcdsaP256Sha256 {
                &s::ECDSA_P256_SHA256_ASN1_SIGNING
            } else {
                &s::ECDSA_P256_SHA256_FIXED_SIGNING
            };
            let key = s::EcdsaKeyPair::from_private_key_der(how, der)
                .map_err(|e| format!("{} ({e})", unusable("a P-256 key")))?;
            Ok(key
                .sign(&rng, msg)
                .map_err(|_| "the ECDSA signature could not be made".to_string())?
                .as_ref()
                .to_vec())
        }
        Alg::Ed25519 => {
            let (_, der) = find(&["PRIVATE KEY"]).ok_or_else(|| unusable("an Ed25519 key"))?;
            let key = s::Ed25519KeyPair::from_pkcs8_maybe_unchecked(der)
                .map_err(|e| format!("{} ({e})", unusable("an Ed25519 key")))?;
            Ok(key.sign(msg).as_ref().to_vec())
        }
        Alg::HmacSha1 | Alg::HmacSha256 | Alg::HmacSha512 => unreachable!("returned above"),
    }
}

/// A random UUID (version 4).
pub(crate) fn uuid4() -> String {
    use aws_lc_rs::rand::SecureRandom;
    let mut b = [0u8; 16];
    aws_lc_rs::rand::SystemRandom::new()
        .fill(&mut b)
        .expect("random bytes");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    uuid_text(&b)
}

/// The UUID version 5 of `name` in the URL namespace (RFC 9562): the same name, the same UUID.
pub fn uuid5(name: &str) -> String {
    let ns: [u8; 16] = [
        0x6b, 0xa7, 0xb8, 0x11, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30,
        0xc8,
    ];
    let mut ctx = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA1_FOR_LEGACY_USE_ONLY);
    ctx.update(&ns);
    ctx.update(name.as_bytes());
    let d = ctx.finish();
    let mut b = [0u8; 16];
    b.copy_from_slice(&d.as_ref()[..16]);
    b[6] = (b[6] & 0x0f) | 0x50;
    b[8] = (b[8] & 0x3f) | 0x80;
    uuid_text(&b)
}

fn uuid_text(b: &[u8; 16]) -> String {
    let h = hex::encode(b);
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

/// A JWT the server signs for a token url: `claims` under a header with the key's id and
/// the thumbprints of its certificate, when given.
pub(crate) fn jwt(
    alg: JwtAlg,
    key: &str,
    key_id: Option<&str>,
    certificate: Option<&str>,
    claims: &J,
) -> Result<String, String> {
    let (name, how) = match alg {
        JwtAlg::Rs256 => ("RS256", Alg::RsaSha256),
        JwtAlg::Es256 => ("ES256", Alg::EcdsaP256Sha256Fixed),
    };
    let mut header = json!({ "alg": name, "typ": "JWT" });
    if let Some(k) = key_id {
        header["kid"] = J::String(k.to_string());
    }
    if let Some(c) = certificate {
        let der = certificate_der(c)?;
        let sha1 = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA1_FOR_LEGACY_USE_ONLY, &der);
        header["x5t"] = J::String(b64url(sha1.as_ref()));
        header["x5t#S256"] = J::String(b64url(&sha256(&der)));
    }
    let signing = format!(
        "{}.{}",
        b64url(header.to_string().as_bytes()),
        b64url(claims.to_string().as_bytes())
    );
    let sig = sign(how, key, signing.as_bytes())?;
    Ok(format!("{signing}.{}", b64url(&sig)))
}
