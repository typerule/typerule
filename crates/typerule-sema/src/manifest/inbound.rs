//! How a connection's messages prove where they come from, as typerule.toml says it:
//! `inbound_signature` (a preset named after a sender, or a generic way) and the `inbound_…` keys
//! that complete it, read into what the server checks (`typerule-server/src/inbound.rs`); also
//! the handshake a sender makes before it sends anything, and what it is answered.

use super::{credential, parse_seconds, setting, Manifest, Setting};

/// How a message received from a connection proves where it comes from, and how it is answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboundAuth {
    /// `inbound_signature` as written: a preset (`stripe`, `slack`) or a generic way (`hmac`,
    /// `rsa-sha256`, `jwt`, `token`, `none`…)
    pub preset: String,
    /// what is checked, the preset completed by the generic keys
    pub check: Check,
    /// the secret variable: a signature's key, a token, a password (none: a public key, `none`)
    pub secret: Option<String>,
    /// the previous secret, still accepted while the sender switches (rotation)
    pub previous: Option<String>,
    /// the largest body, in bytes
    pub max_bytes: usize,
    /// the header with the unique id of a delivery (`X-Shopify-Webhook-Id`, `webhook-id`): signed
    /// as `{id}`, and the key of an inbound that writes none
    pub id_header: Option<String>,
    /// what is answered before any message comes (a challenge echoed, a ping)
    pub handshake: Option<Handshake>,
    /// the secret variable of the handshake (`hub.verify_token`, eBay's verification token)
    pub verify_token: Option<String>,
    /// the body a message kept is answered with (Adyen's `[accepted]`, a SOAP `Ack`), with `200`;
    /// none: `202` and JSON
    pub reply: Option<Reply>,
    /// the status of a message whose sender is not proved (401 unless the sender wants another:
    /// GoCardless 498, Tink 412)
    pub refused_status: u16,
    /// the address the sender is given for the root of the connection
    /// (`https://acme.example.com/in/shop`): what it signs as `{url}` when a proxy changes it
    pub url: Option<Setting>,
    /// `inbound_signature = "none"` written knowingly (`inbound_unsigned = true`): only then are
    /// such messages taken where events go out
    pub unsigned: bool,
}

/// The body a kept message is answered with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub body: String,
    pub content_type: String,
}

/// What proves the sender of a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Check {
    /// an HMAC of the request with the secret
    Hmac(Signed),
    /// a signature of the request made with a private key, checked with its public key (PEM)
    Key {
        alg: KeyAlg,
        signed: Signed,
        key: Setting,
    },
    /// Twilio's: an HMAC-SHA1 of the url and the parameters of the form, sorted
    Twilio,
    /// Adyen's: each item of the batch signed in its `additionalData.hmacSignature`
    Adyen,
    /// a JSON Web Token in a header, signed by the sender's key
    Jwt(Jwt),
    /// PayPal's: a certificate of PayPal's signs the transmission
    Paypal { webhook_id: Setting },
    /// eBay's: ECDSA, the public key asked of eBay's API with the connection's credentials
    Ebay,
    /// Soldo's: an RSA-SHA512 signature of a fingerprint of the body's fields and the secret
    Soldo { key: Setting },
    /// `Authorization: Bearer <secret>`
    Token,
    /// `Authorization: Bearer <token>`, a token this app issued at `/in/<connection>/oauth/token`
    /// to the client `client_id` (OAuth2 client credentials, the secret its client secret)
    OAuth2 { client_id: Setting },
    /// a header equal to the secret
    Header(String),
    /// a query parameter equal to the secret
    Query(String),
    /// HTTP basic authentication, the secret its password
    Basic { user: Setting },
    /// a field of the JSON body equal to the secret (`value[].clientState`: of each item)
    Field(String),
    /// nothing: the code checks the message by calling the sender back
    None,
}

/// How a signature of a request is written: where, how encoded, over what.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signed {
    /// the header; with `numbered`, the prefix of headers numbered from 1 (`X-DocuSign-Signature-`)
    pub header: String,
    pub numbered: bool,
    pub digest: Digest,
    pub base64: bool,
    /// text before the value (`sha256=`, `v0=`), taken off when there
    pub prefix: String,
    pub format: Format,
    /// the name of the signatures among `pairs` (`v1`)
    pub key: String,
    /// what is signed: a template of `{body}`, `{timestamp}`, `{method}`, `{url}`… (`{body}`)
    pub signed: String,
    /// a header of its own with the time of the signature (else `t=` of the pairs)
    pub timestamp_header: Option<String>,
    /// how far from now that time may be, in seconds
    pub tolerance_s: i64,
    pub secret_encoding: SecretEncoding,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Digest {
    Sha1,
    Sha256,
    Sha512,
}

/// How the signatures are in their header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// the header is the signature
    Plain,
    /// `t=…,v1=…` or `v1,<sig> v1,<sig>`: named parts, several signatures
    Pairs,
    /// signatures separated by `,` or spaces, any of which may match (Personio's)
    List,
}

/// How the secret is written where the app runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretEncoding {
    Text,
    Hex,
    Base64,
    /// Standard Webhooks: `whsec_` and base64
    Whsec,
}

/// The algorithm of a signature made with a private key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAlg {
    RsaSha256,
    RsaPssSha256,
    EcdsaP256Sha256,
    Ed25519,
}

/// A JSON Web Token of the sender.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Jwt {
    pub header: String,
    /// before the token (`Bearer `)
    pub prefix: String,
    /// its public key (PEM)
    pub key: Option<Setting>,
    /// or its keys, fetched there (https) and kept, again for a key not seen yet
    pub jwks_url: Option<String>,
    pub issuer: Option<Setting>,
    pub audience: Option<Setting>,
    /// `inbound_jwt_claims`: other claims it must have, each with this text (Google's `email`,
    /// the service account that pushes)
    pub claims: Vec<(String, Setting)>,
}

/// What a sender asks before it sends messages, answered at once and never kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Handshake {
    /// `GET ?hub.mode=subscribe&hub.verify_token=…&hub.challenge=…`: the challenge back
    Meta,
    /// a signed `{"type": "url_verification", "challenge": …}`: `{"challenge": …}`
    Slack,
    /// `?validationToken=…` (Microsoft Graph): the token back, as text
    Graph,
    /// `GET ?challenge=…`: back as text, `X-Content-Type-Options: nosniff`
    Dropbox,
    /// `GET ?challenge=…` (Adobe I/O Events): back as text
    Adobe,
    /// `GET ?challenge_code=…`: the hex SHA-256 of the code, the verification token and the url
    Ebay,
    /// `HEAD`: 200
    Intercom,
    /// `GET`: 200
    Mailchimp,
    /// the form `webhook_id=…` (WooCommerce's ping): 200
    Woocommerce,
    /// `X-Goog-Resource-State: sync`: 200
    Google,
    /// `GET` with `x-fic-verification-challenge` (header or query), signed: `{"verification": …}`
    FattureInCloud,
    /// a signed batch with no events (Xero's "intent to receive"): 200, empty
    Xero,
    /// `echo:<param>`: a request with that query parameter gets it back as text
    Echo(String),
}

/// The ways a sender signs what it sends: the presets, the generic ways.
pub const INBOUND_PRESETS: &[&str] = &[
    "typerule",
    "hmac",
    "shopify",
    "stripe",
    "github",
    "token",
    "standard-webhooks",
    "slack",
    "hubspot",
    "zendesk",
    "mailchimp",
    "qonto",
    "tink",
    "revolut",
    "personio",
    "klaviyo",
    "deel",
    "woocommerce",
    "meta",
    "docusign",
    "xero",
    "quickbooks",
    "gocardless",
    "klarna",
    "mollie",
    "sendcloud",
    "fedex",
    "inpost",
    "dropbox",
    "yousign",
    "intercom",
    "cassa-in-cloud",
    "lightspeed",
    "scalapay",
    "twilio",
    "adyen",
    "paypal",
    "ebay",
    "soldo",
    "wise",
    "jwt",
    "rsa-sha256",
    "rsa-pss-sha256",
    "ecdsa-p256-sha256",
    "ed25519",
    "header",
    "query",
    "basic",
    "field",
    "oauth2",
    "none",
];

const HANDSHAKES: &[&str] = &[
    "meta",
    "slack",
    "graph",
    "dropbox",
    "adobe",
    "ebay",
    "intercom",
    "mailchimp",
    "woocommerce",
    "google",
    "fatture-in-cloud",
    "xero",
    "echo:<parameter>",
];

/// The keys of an HTTP connection about the messages it sends in.
pub(super) const KEYS: &[&str] = &[
    "inbound_signature",
    "inbound_secret",
    "inbound_secret_previous",
    "inbound_max_kb",
    "inbound_signature_header",
    "inbound_signature_algorithm",
    "inbound_signature_encoding",
    "inbound_signature_prefix",
    "inbound_signature_format",
    "inbound_signature_key",
    "inbound_signed",
    "inbound_timestamp_header",
    "inbound_tolerance",
    "inbound_secret_encoding",
    "inbound_id_header",
    "inbound_url",
    "inbound_public_key",
    "inbound_jwks_url",
    "inbound_jwt_issuer",
    "inbound_jwt_audience",
    "inbound_jwt_claims",
    "inbound_client_id",
    "inbound_webhook_id",
    "inbound_secret_header",
    "inbound_secret_param",
    "inbound_secret_field",
    "inbound_user",
    "inbound_unsigned",
    "inbound_handshake",
    "inbound_verify_token",
    "inbound_reply",
    "inbound_reply_type",
    "inbound_refused_status",
];

/// The pieces a template of `inbound_signed` may have.
pub const SIGNED_PIECES: &[&str] = &[
    "body",
    "json",
    "timestamp",
    "method",
    "url",
    "decoded_url",
    "path",
    "id",
    "header:",
];

/// What a preset sets besides its check: the delivery's id, the status of a refusal, the
/// answer, the handshake it implies.
struct Preset {
    check: Check,
    id_header: Option<&'static str>,
    refused: u16,
    reply: Option<Reply>,
    handshake: Option<Handshake>,
}

fn hmac(header: &str) -> Signed {
    Signed {
        header: header.to_string(),
        numbered: false,
        digest: Digest::Sha256,
        base64: false,
        prefix: String::new(),
        format: Format::Plain,
        key: "v1".into(),
        signed: "{body}".into(),
        timestamp_header: None,
        tolerance_s: 300,
        secret_encoding: SecretEncoding::Text,
    }
}

/// `t=<seconds>,v1=<hex of "<t>.<body>">`: Stripe's, and those written like it.
fn stripe_like(header: &str) -> Signed {
    Signed {
        format: Format::Pairs,
        signed: "{timestamp}.{body}".into(),
        ..hmac(header)
    }
}

fn base64(mut s: Signed) -> Signed {
    s.base64 = true;
    s
}

fn prefixed(mut s: Signed, p: &str) -> Signed {
    s.prefix = p.to_string();
    s
}

fn timestamped(mut s: Signed, header: &str, signed: &str) -> Signed {
    s.timestamp_header = Some(header.to_string());
    s.signed = signed.to_string();
    s
}

/// The check and the settings of a preset (`None`: not one).
fn preset(name: &str) -> Option<Preset> {
    let p = |check: Check| Preset {
        check,
        id_header: None,
        refused: 401,
        reply: None,
        handshake: None,
    };
    let h = |s: Signed| p(Check::Hmac(s));
    Some(match name {
        "typerule" => h(stripe_like("TypeRule-Signature")),
        "stripe" => h(stripe_like("Stripe-Signature")),
        "hmac" => h(prefixed(hmac("X-Signature"), "sha256=")),
        "shopify" => Preset {
            id_header: Some("X-Shopify-Webhook-Id"),
            ..h(base64(hmac("X-Shopify-Hmac-Sha256")))
        },
        "github" => Preset {
            id_header: Some("X-GitHub-Delivery"),
            ..h(prefixed(hmac("X-Hub-Signature-256"), "sha256="))
        },
        "meta" => Preset {
            handshake: Some(Handshake::Meta),
            ..h(prefixed(hmac("X-Hub-Signature-256"), "sha256="))
        },
        "standard-webhooks" => Preset {
            id_header: Some("webhook-id"),
            ..h(Signed {
                base64: true,
                format: Format::Pairs,
                signed: "{id}.{timestamp}.{body}".into(),
                timestamp_header: Some("webhook-timestamp".into()),
                secret_encoding: SecretEncoding::Whsec,
                ..hmac("webhook-signature")
            })
        },
        "slack" => Preset {
            handshake: Some(Handshake::Slack),
            ..h(timestamped(
                prefixed(hmac("X-Slack-Signature"), "v0="),
                "X-Slack-Request-Timestamp",
                "v0:{timestamp}:{body}",
            ))
        },
        "hubspot" => h(timestamped(
            base64(hmac("X-HubSpot-Signature-v3")),
            "X-HubSpot-Request-Timestamp",
            "{method}{decoded_url}{body}{timestamp}",
        )),
        "zendesk" => h(timestamped(
            base64(hmac("X-Zendesk-Webhook-Signature")),
            "X-Zendesk-Webhook-Signature-Timestamp",
            "{timestamp}{body}",
        )),
        "mailchimp" => Preset {
            handshake: Some(Handshake::Mailchimp),
            ..h(stripe_like("X-Mailchimp-Signature"))
        },
        "qonto" => h(stripe_like("X-Qonto-Signature")),
        "tink" => Preset {
            refused: 412,
            ..h(stripe_like("X-Tink-Signature"))
        },
        "revolut" => h(Signed {
            format: Format::Pairs,
            ..timestamped(
                hmac("Revolut-Signature"),
                "Revolut-Request-Timestamp",
                "v1.{timestamp}.{body}",
            )
        }),
        "personio" => h(Signed {
            format: Format::List,
            ..timestamped(
                hmac("X-Personio-Webhook-Signature"),
                "X-Personio-Webhook-Timestamp",
                "{timestamp}.{body}",
            )
        }),
        "klaviyo" => Preset {
            id_header: Some("Klaviyo-Webhook-Id"),
            ..h(timestamped(
                hmac("Klaviyo-Signature"),
                "Klaviyo-Timestamp",
                "{body}{timestamp}",
            ))
        },
        "deel" => h(Signed {
            signed: "{method}{body}".into(),
            ..hmac("x-deel-signature")
        }),
        "woocommerce" => Preset {
            id_header: Some("X-WC-Webhook-Delivery-ID"),
            handshake: Some(Handshake::Woocommerce),
            ..h(base64(hmac("X-WC-Webhook-Signature")))
        },
        "docusign" => h(Signed {
            numbered: true,
            ..base64(hmac("X-DocuSign-Signature-"))
        }),
        "xero" => Preset {
            reply: Some(Reply {
                body: String::new(),
                content_type: "text/plain".into(),
            }),
            handshake: Some(Handshake::Xero),
            ..h(base64(hmac("x-xero-signature")))
        },
        "quickbooks" => h(base64(hmac("intuit-signature"))),
        "gocardless" => Preset {
            refused: 498,
            ..h(hmac("Webhook-Signature"))
        },
        "klarna" => h(hmac("Klarna-Signature")),
        "mollie" => h(prefixed(hmac("X-Mollie-Signature"), "sha256=")),
        "sendcloud" => h(hmac("Sendcloud-Signature")),
        "fedex" => h(base64(hmac("fdx-signature"))),
        "inpost" => Preset {
            id_header: Some("x-inpost-event-id"),
            ..h(Signed {
                timestamp_header: Some("x-inpost-timestamp".into()),
                ..base64(hmac("x-inpost-signature"))
            })
        },
        "dropbox" => Preset {
            handshake: Some(Handshake::Dropbox),
            ..h(hmac("X-Dropbox-Signature"))
        },
        "yousign" => h(prefixed(hmac("x-yousign-signature-256"), "sha256=")),
        "intercom" => Preset {
            handshake: Some(Handshake::Intercom),
            ..h(Signed {
                digest: Digest::Sha1,
                ..prefixed(hmac("X-Hub-Signature"), "sha1=")
            })
        },
        "cassa-in-cloud" => h(Signed {
            digest: Digest::Sha1,
            ..hmac("X-CN-Signature")
        }),
        "lightspeed" => h(Signed {
            format: Format::Pairs,
            key: "signature".into(),
            ..hmac("X-Signature")
        }),
        "scalapay" => h(timestamped(
            hmac("x-scalapay-hmac-v1"),
            "x-scalapay-timestamp",
            "v1:{timestamp}:{json}",
        )),
        "twilio" => p(Check::Twilio),
        "adyen" => Preset {
            reply: Some(Reply {
                body: "[accepted]".into(),
                content_type: "text/plain".into(),
            }),
            ..p(Check::Adyen)
        },
        "ebay" => p(Check::Ebay),
        "wise" => Preset {
            id_header: Some("X-Delivery-Id"),
            ..p(Check::Key {
                alg: KeyAlg::RsaSha256,
                signed: base64(hmac("X-Signature-SHA256")),
                key: Setting::Literal(String::new()),
            })
        },
        "token" => p(Check::Token),
        "none" => p(Check::None),
        _ => return None,
    })
}

/// The `inbound_…` keys of a connection, read with where they are (`at`) and the way they
/// complete (`name`).
struct Keys<'a> {
    m: &'a Manifest,
    at: &'a str,
    t: &'a toml::Table,
    name: String,
}

impl Keys<'_> {
    fn text(&self, k: &str) -> Result<Option<String>, String> {
        let at = self.at;
        match self.t.get(k) {
            None => Ok(None),
            Some(v) => v
                .as_str()
                .filter(|s| !s.chars().any(|c| c.is_control() && c != '\n'))
                .map(|s| Some(s.to_string()))
                .ok_or(format!("{at}: {k} is text")),
        }
    }

    fn header_name(&self, k: &str, numbered: bool) -> Result<Option<String>, String> {
        let at = self.at;
        match self.t.get(k) {
            None => Ok(None),
            Some(v) => v
                .as_str()
                .filter(|h| {
                    let h = if numbered {
                        h.strip_suffix('*').unwrap_or(h)
                    } else {
                        h
                    };
                    !h.is_empty()
                        && h.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                })
                .map(|h| Some(h.to_string()))
                .ok_or(format!(
                    "{at}: {k} is the name of a header{}",
                    if numbered {
                        " (a `*` at its end: headers numbered from 1, any of which may match)"
                    } else {
                        ""
                    }
                )),
        }
    }

    fn opt_setting(&self, k: &str) -> Result<Option<Setting>, String> {
        self.t
            .get(k)
            .map(|v| setting(self.m, self.at, k, v))
            .transpose()
    }

    fn public_key(&self) -> Result<Setting, String> {
        let at = self.at;
        let v = self.t.get("inbound_public_key").ok_or(format!(
            "{at}: inbound_public_key is needed: the sender's public key (PEM), which checks its signatures"
        ))?;
        let s = setting(self.m, at, "inbound_public_key", v)?;
        if let Some(text) = s.known_prefix() {
            if !text.trim_start().starts_with("-----BEGIN ") {
                return Err(format!(
                    "{at}: inbound_public_key is a public key in PEM (-----BEGIN PUBLIC KEY-----…) or a variable with it"
                ));
            }
        }
        Ok(s)
    }
}

/// Reads the `inbound_…` keys of the HTTP connection `t` (none without `inbound_signature`).
pub(super) fn read(m: &Manifest, at: &str, t: &toml::Table) -> Result<Option<InboundAuth>, String> {
    let Some(v) = t.get("inbound_signature") else {
        if t.contains_key("inbound_secret") {
            return Err(format!(
                "{at}: inbound_secret goes with inbound_signature (one of {})",
                INBOUND_PRESETS.join(", ")
            ));
        }
        // `inbound_max_kb` alone has always been accepted (a connector may give it)
        if let Some(k) = t
            .keys()
            .find(|k| k.starts_with("inbound_") && *k != "inbound_max_kb")
        {
            return Err(format!(
                "{at}: {k} goes with inbound_signature (one of {})",
                INBOUND_PRESETS.join(", ")
            ));
        }
        return Ok(None);
    };
    let name = v
        .as_str()
        .filter(|p| INBOUND_PRESETS.contains(p))
        .ok_or(format!(
            "{at}: inbound_signature is one of {}",
            INBOUND_PRESETS.join(", ")
        ))?
        .to_string();
    let k = Keys { m, at, t, name };
    let mut p = match preset(&k.name) {
        Some(p) => p,
        None => Preset {
            check: generic(&k)?,
            id_header: None,
            refused: 401,
            reply: None,
            handshake: None,
        },
    };
    misplaced(&k, &p.check)?;
    let id_header = match k.header_name("inbound_id_header", false)? {
        Some(h) => Some(h),
        None => p.id_header.map(str::to_string),
    };
    shape(&k, &mut p.check, id_header.is_some())?;
    let (secret, previous) = secrets(&k, &p.check)?;
    let max_bytes = match t.get("inbound_max_kb") {
        None => 1 << 20,
        Some(v) => {
            v.as_integer()
                .filter(|n| (1..=16_384).contains(n))
                .ok_or(format!("{at}: inbound_max_kb is from 1 to 16384"))? as usize
                * 1024
        }
    };
    let (handshake, verify_token) = handshake(&k, p.handshake.clone())?;
    let (reply, refused_status, url, unsigned) = answers(&k, p.reply.clone(), p.refused)?;
    Ok(Some(InboundAuth {
        preset: k.name,
        check: p.check,
        secret,
        previous,
        max_bytes,
        id_header,
        handshake,
        verify_token,
        reply,
        refused_status,
        url,
        unsigned,
    }))
}

/// The check of a generic way (not a preset): a private key, a JWT, PayPal, Soldo, a secret
/// sent as it is.
fn generic(k: &Keys) -> Result<Check, String> {
    let (m, at, t, name) = (k.m, k.at, k.t, &k.name);
    let check = match name.as_str() {
                "rsa-sha256" | "rsa-pss-sha256" | "ecdsa-p256-sha256" | "ed25519" => Check::Key {
                    alg: match name.as_str() {
                        "rsa-sha256" => KeyAlg::RsaSha256,
                        "rsa-pss-sha256" => KeyAlg::RsaPssSha256,
                        "ecdsa-p256-sha256" => KeyAlg::EcdsaP256Sha256,
                        _ => KeyAlg::Ed25519,
                    },
                    signed: Signed {
                        base64: true,
                        ..hmac("X-Signature")
                    },
                    key: Setting::Literal(String::new()),
                },
                "jwt" => {
                    let jwks_url = match t.get("inbound_jwks_url") {
                        None => None,
                        Some(v) => Some(
                            v.as_str()
                                .filter(|u| {
                                    u.starts_with("https://")
                                        && u.len() > 8
                                        && !u.chars().any(|c| c.is_whitespace())
                                })
                                .ok_or(format!(
                                    "{at}: inbound_jwks_url is the https:// address of the sender's keys (JWKS), written here"
                                ))?
                                .to_string(),
                        ),
                    };
                    let key = if t.contains_key("inbound_public_key") {
                        Some(k.public_key()?)
                    } else {
                        None
                    };
                    if key.is_some() == jwks_url.is_some() {
                        return Err(format!(
                            "{at}: a JWT is checked with inbound_public_key (PEM) or inbound_jwks_url (the sender's keys): one of them"
                        ));
                    }
                    let mut claims = Vec::new();
                    if let Some(v) = t.get("inbound_jwt_claims") {
                        let tab = v.as_table().ok_or(format!(
                            "{at}: inbound_jwt_claims is a table of claims and the text each must be (`{{ email = \"push@acme.iam.gserviceaccount.com\" }}`)"
                        ))?;
                        for (c, v) in tab {
                            if c.is_empty() || !c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                                return Err(format!("{at}: inbound_jwt_claims: `{c}` is not the name of a claim"));
                            }
                            claims.push((c.clone(), setting(m, at, &format!("inbound_jwt_claims.{c}"), v)?));
                        }
                    }
                    Check::Jwt(Jwt {
                        header: "Authorization".into(),
                        prefix: "Bearer ".into(),
                        key,
                        jwks_url,
                        issuer: k.opt_setting("inbound_jwt_issuer")?,
                        audience: k.opt_setting("inbound_jwt_audience")?,
                        claims,
                    })
                }
                "paypal" => Check::Paypal {
                    webhook_id: setting(
                        m,
                        at,
                        "inbound_webhook_id",
                        t.get("inbound_webhook_id").ok_or(format!(
                            "{at}: inbound_webhook_id is needed: the id of the webhook in PayPal, which PayPal signs with each message"
                        ))?,
                    )?,
                },
                "soldo" => Check::Soldo { key: k.public_key()? },
                "header" => Check::Header(
                    k.header_name("inbound_secret_header", false)?.unwrap_or("X-Api-Key".into()),
                ),
                "query" => Check::Query(match k.text("inbound_secret_param")? {
                    None => "token".into(),
                    Some(p) if !p.is_empty() && !p.contains(['&', '=', '#', ' ']) => p,
                    Some(_) => {
                        return Err(format!(
                            "{at}: inbound_secret_param is the name of a query parameter (`token`)"
                        ))
                    }
                }),
                "basic" => Check::Basic {
                    user: setting(
                        m,
                        at,
                        "inbound_user",
                        t.get("inbound_user").ok_or(format!(
                            "{at}: inbound_user is needed: the user of the basic authentication (inbound_secret is its password)"
                        ))?,
                    )?,
                },
                "oauth2" => Check::OAuth2 {
                    client_id: setting(
                        m,
                        at,
                        "inbound_client_id",
                        t.get("inbound_client_id").ok_or(format!(
                            "{at}: inbound_client_id is needed: the client id the sender is given, with inbound_secret as its secret, to ask its tokens at /in/<connection>/oauth/token"
                        ))?,
                    )?,
                },
                "field" => Check::Field(match k.text("inbound_secret_field")? {
                    Some(f) if field_path_ok(&f) => f,
                    _ => return Err(format!(
                        "{at}: inbound_secret_field is the field of the body that holds the secret: a path of names (`apiKey`, `meta.token`), `[]` for each item of a list (`value[].clientState`)"
                    )),
                }),
                _ => return Err(format!("{at}: inbound_signature `{name}` is not known")),
    };
    Ok(check)
}

/// The keys only some ways read, refused elsewhere.
fn misplaced(k: &Keys, check: &Check) -> Result<(), String> {
    let (at, t, name) = (k.at, k.t, &k.name);
    // the keys of where only some ways read them
    let only = |k: &str, ok: bool, what: &str| -> Result<(), String> {
        if t.contains_key(k) && !ok {
            return Err(format!("{at}: {k} is for {what}, not `{name}`"));
        }
        Ok(())
    };
    let shaped = matches!(check, Check::Hmac(_) | Check::Key { .. });
    for k in [
        "inbound_signature_algorithm",
        "inbound_signature_encoding",
        "inbound_signature_format",
        "inbound_signature_key",
        "inbound_signed",
        "inbound_timestamp_header",
        "inbound_tolerance",
    ] {
        only(
            k,
            shaped,
            "a signature of the request (hmac, rsa-sha256, … and their presets)",
        )?;
    }
    only(
        "inbound_signature_header",
        shaped || matches!(check, Check::Jwt(_)),
        "a signature of the request or a JWT",
    )?;
    only(
        "inbound_signature_prefix",
        shaped || matches!(check, Check::Jwt(_)),
        "a signature of the request or a JWT",
    )?;
    only(
        "inbound_secret_encoding",
        matches!(check, Check::Hmac(_)),
        "an HMAC",
    )?;
    only(
        "inbound_public_key",
        matches!(
            check,
            Check::Key { .. } | Check::Jwt(_) | Check::Soldo { .. }
        ),
        "a signature made with a private key",
    )?;
    for k in [
        "inbound_jwks_url",
        "inbound_jwt_issuer",
        "inbound_jwt_audience",
        "inbound_jwt_claims",
    ] {
        only(k, matches!(check, Check::Jwt(_)), "`jwt`")?;
    }
    only(
        "inbound_webhook_id",
        matches!(check, Check::Paypal { .. }),
        "`paypal`",
    )?;
    only(
        "inbound_secret_header",
        matches!(check, Check::Header(_)),
        "`header`",
    )?;
    only(
        "inbound_secret_param",
        matches!(check, Check::Query(_)),
        "`query`",
    )?;
    only(
        "inbound_secret_field",
        matches!(check, Check::Field(_)),
        "`field`",
    )?;
    only(
        "inbound_user",
        matches!(check, Check::Basic { .. }),
        "`basic`",
    )?;
    only(
        "inbound_client_id",
        matches!(check, Check::OAuth2 { .. }),
        "`oauth2`",
    )?;
    only("inbound_unsigned", matches!(check, Check::None), "`none`")?;
    Ok(())
}

/// The keys that shape a signature of the request (or say where a JWT is).
fn shape(k: &Keys, check: &mut Check, has_id: bool) -> Result<(), String> {
    let (at, t) = (k.at, k.t);
    match check {
        Check::Hmac(s) | Check::Key { signed: s, .. } => {
            if let Some(h) = k.header_name("inbound_signature_header", true)? {
                s.numbered = h.ends_with('*');
                s.header = h.trim_end_matches('*').to_string();
            }
            if let Some(a) = k.text("inbound_signature_algorithm")? {
                s.digest = match a.as_str() {
                    "sha256" => Digest::Sha256,
                    "sha1" => Digest::Sha1,
                    "sha512" => Digest::Sha512,
                    _ => {
                        return Err(format!(
                            "{at}: inbound_signature_algorithm is \"sha256\" (the default), \"sha1\" or \"sha512\""
                        ))
                    }
                };
            }
            if let Some(e) = k.text("inbound_signature_encoding")? {
                s.base64 = match e.as_str() {
                    "hex" => false,
                    "base64" => true,
                    _ => {
                        return Err(format!(
                            "{at}: inbound_signature_encoding is \"hex\" or \"base64\""
                        ))
                    }
                };
            }
            if let Some(pre) = k.text("inbound_signature_prefix")? {
                if pre.len() > 40 {
                    return Err(format!(
                        "{at}: inbound_signature_prefix is short text (\"sha256=\")"
                    ));
                }
                s.prefix = pre;
            }
            if let Some(f) = k.text("inbound_signature_format")? {
                s.format = match f.as_str() {
                    "plain" => Format::Plain,
                    "pairs" => Format::Pairs,
                    "list" => Format::List,
                    _ => return Err(format!(
                        "{at}: inbound_signature_format is \"plain\" (the header is the signature), \"pairs\" (`t=…,v1=…`, `v1,<sig>`) or \"list\" (signatures separated by `,`)"
                    )),
                };
            }
            if let Some(k) = k.text("inbound_signature_key")? {
                if k.is_empty() || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                    return Err(format!(
                        "{at}: inbound_signature_key is the name of the signatures among the pairs (`v1`)"
                    ));
                }
                s.key = k;
            }
            if let Some(h) = k.header_name("inbound_timestamp_header", false)? {
                s.timestamp_header = Some(h);
            }
            if let Some(tpl) = k.text("inbound_signed")? {
                s.signed = tpl;
            }
            if let Some(v) = t.get("inbound_tolerance") {
                s.tolerance_s = v
                    .as_str()
                    .and_then(parse_seconds)
                    .filter(|s| (1..=86_400).contains(s))
                    .ok_or(format!(
                        "{at}: inbound_tolerance is a duration from 1 second to 1 day (\"10m\", \"300s\")"
                    ))? as i64;
            }
            if let Some(e) = k.text("inbound_secret_encoding")? {
                s.secret_encoding = match e.as_str() {
                    "text" => SecretEncoding::Text,
                    "hex" => SecretEncoding::Hex,
                    "base64" => SecretEncoding::Base64,
                    "whsec" => SecretEncoding::Whsec,
                    _ => {
                        return Err(format!(
                            "{at}: inbound_secret_encoding is \"text\" (the default), \"hex\", \"base64\" or \"whsec\" (Standard Webhooks)"
                        ))
                    }
                };
            }
            template_ok(at, s, has_id)?;
            if t.contains_key("inbound_timestamp_header") && !s.signed.contains("{timestamp}") {
                return Err(format!(
                    "{at}: the time of inbound_timestamp_header is checked only when it is signed: write `{{timestamp}}` in inbound_signed"
                ));
            }
        }
        Check::Jwt(j) => {
            if let Some(h) = k.header_name("inbound_signature_header", false)? {
                j.header = h;
                // a header of its own holds the token alone, unless a prefix is said
                j.prefix = String::new();
            }
            if let Some(pre) = k.text("inbound_signature_prefix")? {
                j.prefix = pre;
            }
        }
        _ => {}
    }
    if let Check::Key { key, .. } = check {
        *key = k.public_key()?;
    }
    Ok(())
}

/// The secret and the previous one: what proves the sender, or (Soldo) what its fingerprint
/// ends with.
fn secrets(k: &Keys, check: &Check) -> Result<(Option<String>, Option<String>), String> {
    let (m, at, t, name) = (k.m, k.at, k.t, &k.name);
    let needs_secret = !matches!(
        check,
        Check::Key { .. } | Check::Jwt(_) | Check::Paypal { .. } | Check::Ebay | Check::None
    );
    let secret = match t.get("inbound_secret") {
        Some(v) if needs_secret => Some(credential(m, at, "inbound_secret", v)?),
        Some(_) => {
            return Err(format!(
                "{at}: `{name}` is checked without a shared secret: no inbound_secret{}",
                if matches!(check, Check::Key { .. } | Check::Jwt(_)) {
                    " (the sender's public key is inbound_public_key)"
                } else {
                    ""
                }
            ))
        }
        None if needs_secret => {
            return Err(format!(
                "{at}: inbound_secret is needed: the secret the sender {}",
                match check {
                    Check::Soldo { .. } => "adds to its fingerprint (the fingerprint token)",
                    Check::Token | Check::Header(_) | Check::Query(_) | Check::Field(_) => "sends",
                    Check::Basic { .. } => "sends as the password",
                    Check::OAuth2 { .. } => "asks its tokens with, as its client secret",
                    _ => "signs with",
                }
            ))
        }
        None => None,
    };
    let previous = match t.get("inbound_secret_previous") {
        Some(_) if secret.is_none() => {
            return Err(format!(
                "{at}: inbound_secret_previous goes with inbound_secret"
            ))
        }
        Some(v) => Some(credential(m, at, "inbound_secret_previous", v)?),
        None => None,
    };
    Ok((secret, previous))
}

/// The handshake (the preset's, or `inbound_handshake`) and its token.
fn handshake(
    k: &Keys,
    preset: Option<Handshake>,
) -> Result<(Option<Handshake>, Option<String>), String> {
    let (m, at, t) = (k.m, k.at, k.t);
    let handshake = match k.text("inbound_handshake")? {
        None => preset,
        Some(h) => Some(match h.as_str() {
            "meta" => Handshake::Meta,
            "slack" => Handshake::Slack,
            "graph" => Handshake::Graph,
            "dropbox" => Handshake::Dropbox,
            "adobe" => Handshake::Adobe,
            "ebay" => Handshake::Ebay,
            "intercom" => Handshake::Intercom,
            "mailchimp" => Handshake::Mailchimp,
            "woocommerce" => Handshake::Woocommerce,
            "google" => Handshake::Google,
            "fatture-in-cloud" => Handshake::FattureInCloud,
            "xero" => Handshake::Xero,
            other => match other.strip_prefix("echo:") {
                Some(param) if !param.is_empty() && !param.contains(['&', '=', '#', ' ']) => {
                    Handshake::Echo(param.to_string())
                }
                _ => {
                    return Err(format!(
                        "{at}: inbound_handshake is one of {}",
                        HANDSHAKES.join(", ")
                    ))
                }
            },
        }),
    };
    let verify_token = t
        .get("inbound_verify_token")
        .map(|v| credential(m, at, "inbound_verify_token", v))
        .transpose()?;
    match (&handshake, &verify_token) {
        (Some(Handshake::Meta | Handshake::Ebay), None) if t.contains_key("inbound_handshake") => {
            return Err(format!(
                "{at}: this handshake checks a token the sender is given: inbound_verify_token"
            ))
        }
        (Some(Handshake::Meta | Handshake::Ebay), _) | (_, None) => {}
        (_, Some(_)) => {
            return Err(format!(
                "{at}: inbound_verify_token is for the handshake of meta or ebay"
            ))
        }
    }
    // `meta` answers its handshake only with the token it is to check
    let handshake = match handshake {
        Some(Handshake::Meta) if verify_token.is_none() => None,
        h => h,
    };
    Ok((handshake, verify_token))
}

/// What the sender is answered (`inbound_reply`, `inbound_refused_status`), the address it
/// was given, and whether no check is a choice written down.
#[allow(clippy::type_complexity)]
fn answers(
    k: &Keys,
    preset_reply: Option<Reply>,
    preset_refused: u16,
) -> Result<(Option<Reply>, u16, Option<Setting>, bool), String> {
    let (m, at, t) = (k.m, k.at, k.t);
    let reply = match k.text("inbound_reply")? {
        None => {
            if t.contains_key("inbound_reply_type") {
                return Err(format!("{at}: inbound_reply_type goes with inbound_reply"));
            }
            preset_reply
        }
        Some(body) => {
            let content_type = match k.text("inbound_reply_type")? {
                Some(c) if c.contains('/') && !c.contains('\n') => c,
                Some(_) => {
                    return Err(format!(
                        "{at}: inbound_reply_type is a media type (\"text/xml; charset=utf-8\")"
                    ))
                }
                None if body.trim_start().starts_with('<') => "text/xml; charset=utf-8".into(),
                None => "text/plain; charset=utf-8".into(),
            };
            if body.len() > 16_384 {
                return Err(format!("{at}: inbound_reply is at most 16 KB"));
            }
            Some(Reply { body, content_type })
        }
    };
    let refused_status = match t.get("inbound_refused_status") {
        None => preset_refused,
        Some(v) => v
            .as_integer()
            .filter(|n| (400..=599).contains(n))
            .ok_or(format!(
                "{at}: inbound_refused_status is a status from 400 to 599 (GoCardless wants 498)"
            ))? as u16,
    };
    let url = match t.get("inbound_url") {
        None => None,
        Some(v) => {
            let s = setting(m, at, "inbound_url", v)?;
            if let Some(u) = s.known_prefix() {
                if !(u.starts_with("https://") || u.starts_with("http://")) {
                    return Err(format!(
                        "{at}: inbound_url is the address the sender is given for this connection (`https://acme.example.com/in/shop`)"
                    ));
                }
            }
            Some(s)
        }
    };
    let unsigned = match t.get("inbound_unsigned") {
        None => false,
        Some(v) => v
            .as_bool()
            .ok_or(format!("{at}: inbound_unsigned is true or false"))?,
    };
    Ok((reply, refused_status, url, unsigned))
}

/// `apiKey`, `meta.token`, `value[].clientState`, `items[0].key`.
fn field_path_ok(p: &str) -> bool {
    !p.is_empty()
        && p.split('.').all(|part| {
            let name = part
                .strip_suffix("[]")
                .or_else(|| {
                    let (n, i) = part.strip_suffix(']')?.split_once('[')?;
                    i.bytes().all(|b| b.is_ascii_digit()).then_some(n)
                })
                .unwrap_or(part);
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
}

/// The pieces of `inbound_signed` are known, and what they need is there.
fn template_ok(at: &str, s: &Signed, has_id: bool) -> Result<(), String> {
    let mut rest = s.signed.as_str();
    while let Some(i) = rest.find('{') {
        let after = &rest[i + 1..];
        let Some(j) = after.find('}') else {
            return Err(format!("{at}: inbound_signed: a `{{` without its `}}`"));
        };
        let piece = &after[..j];
        let known = SIGNED_PIECES.iter().any(|p| {
            piece == *p || (p.ends_with(':') && piece.starts_with(p) && piece.len() > p.len())
        });
        if !known {
            return Err(format!(
                "{at}: inbound_signed: `{{{piece}}}` is not one of {{body}}, {{json}}, {{timestamp}}, {{method}}, {{url}}, {{decoded_url}}, {{path}}, {{id}}, {{header:Name}}"
            ));
        }
        if piece == "timestamp" && s.timestamp_header.is_none() && s.format != Format::Pairs {
            return Err(format!(
                "{at}: inbound_signed has {{timestamp}}: say where it is, inbound_timestamp_header (or `t=` of inbound_signature_format = \"pairs\")"
            ));
        }
        if piece == "id" && !has_id {
            return Err(format!(
                "{at}: inbound_signed has {{id}}: the header with the delivery's id is inbound_id_header"
            ));
        }
        rest = &after[j + 1..];
    }
    Ok(())
}

impl InboundAuth {
    /// The variables it reads.
    pub fn vars(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        out.extend(self.secret.as_deref());
        out.extend(self.previous.as_deref());
        out.extend(self.verify_token.as_deref());
        let mut settings: Vec<&Setting> = Vec::new();
        match &self.check {
            Check::Key { key, .. } | Check::Soldo { key } => settings.push(key),
            Check::Jwt(j) => {
                settings.extend(j.key.iter());
                settings.extend(j.issuer.iter());
                settings.extend(j.audience.iter());
                settings.extend(j.claims.iter().map(|(_, v)| v));
            }
            Check::OAuth2 { client_id } => settings.push(client_id),
            Check::Paypal { webhook_id } => settings.push(webhook_id),
            Check::Basic { user } => settings.push(user),
            _ => {}
        }
        settings.extend(self.url.iter());
        for s in settings {
            out.extend(s.vars());
        }
        out
    }
}
