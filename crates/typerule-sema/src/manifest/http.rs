//! How an HTTP connection authenticates the requests it sends, as typerule.toml says it: the
//! one credential it may have (a bearer, an API key, basic, OAuth2 and its grants, a login that
//! returns a token, OAuth 1.0a, AWS Signature Version 4, an Azure shared access signature), the
//! signature of each request (an HMAC or a private key over what the receiver says, HTTP Message
//! Signatures, Soldo's fingerprint), the headers and the idempotency header; read into what the
//! server sends (`typerule-server/src/deliver/auth.rs`).

use super::{
    credential, parse_seconds, setting, template, Connection, ConnectionKind, Consent, Manifest,
    Piece, Setting,
};

/// How an HTTP connection authenticates its requests: one credential at most.
// one per connection, read once: boxing the consent would only add indirection
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpAuth {
    None,
    /// `Authorization: Bearer <token>`
    Bearer(Setting),
    /// `<header>: <prefix><key>`, or the key as the query parameter `query`
    ApiKey {
        header: String,
        prefix: String,
        query: Option<String>,
        key: Setting,
    },
    /// `Authorization: Basic …`
    Basic {
        user: Setting,
        password: Setting,
    },
    /// a token asked of `oauth2_token_url` (client credentials, password, JWT bearer)
    OAuth2(Box<OAuth2>),
    /// OAuth2 with a user's consent (`oauth2_grant = "authorization_code"`): an admin grants
    /// it once in the provider's page, the server keeps the tokens and refreshes them
    Consent(Consent),
    /// a token got by logging in (`login_url`)
    Login(Box<Login>),
    /// OAuth 1.0a: each request signed with the consumer's and the token's secrets
    OAuth1(Box<OAuth1>),
    /// AWS Signature Version 4
    Aws(Box<Aws>),
    /// an Azure shared access signature (Service Bus, Event Hubs)
    AzureSas(Box<AzureSas>),
}

/// What an HTTP connection adds to each request besides its authentication (credentials in the
/// body or the query, an id per attempt, Meta's proof, WS-Security), the addresses besides its
/// url it may send to, and the answers that wait for a person.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Requests {
    /// `body_credentials = { apiKey = { var = "FATTURA24_KEY" } }`: fields added to every JSON
    /// object or form sent, as it goes out
    pub body: Vec<(String, Setting)>,
    /// `query_credentials = { consumer_key = { var = "WC_KEY" } }`: query parameters of every
    /// request, added as it goes out
    pub query: Vec<(String, Setting)>,
    /// `request_id_header = "Correlation-Id"`: a new UUID in it at every attempt
    pub request_id: Option<String>,
    /// `oauth2_appsecret_proof = { var = "META_APP_SECRET" }`: `appsecret_proof`, the hex
    /// HMAC-SHA256 of the access token with the app's secret, in the query
    pub appsecret_proof: Option<Setting>,
    /// `soap_version = "1.2"` (1.1 when not said)
    pub soap12: bool,
    /// `soap_user` and `soap_password`: a WS-Security UsernameToken in each SOAP request
    pub soap_user: Option<Setting>,
    pub soap_password: Option<Setting>,
    /// `soap_password_type = "digest"`: PasswordDigest instead of PasswordText
    pub soap_digest: bool,
    /// `hold_on = [428]`: answers that wait for a person instead of failing
    pub hold_on: Vec<u16>,
    /// `allow_urls = ["https://hooks.zapier.com/"]`: absolute addresses a request may go to
    /// besides the connection's url
    pub allow_urls: Vec<String>,
    /// `sca = "wise"` with `sca_key`: a request refused for a strong authentication is sent
    /// again once with the one-time token signed by this private key (Wise's flow)
    pub sca_key: Option<Setting>,
    /// `queue = "sqs"`: what an inbound's `pull` on it consumes, a queue or a stream, instead of
    /// asking a path
    pub queue: Option<Queue>,
    /// `auth_from = "salesforce"`: it signs in as that connection does, with its credentials,
    /// its tokens (its consent too) and the values of its sign-in
    pub auth_from: Option<String>,
}

/// The queue or stream an HTTP connection's pulls consume (`queue = "…"`): each message taken
/// is kept in the inbox, then deleted or acknowledged there (the cursor of a stream moved).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Queue {
    /// Amazon SQS, its JSON protocol: `ReceiveMessage`, `DeleteMessageBatch`
    Sqs,
    /// Azure Service Bus over REST: peek-lock, then complete
    ServiceBus,
    /// Google Cloud Pub/Sub, a subscription pulled: `:pull`, `:acknowledge`
    PubSub,
    /// the Bayeux protocol over long polling (Salesforce's Streaming API): the replay id is the
    /// cursor
    Cometd,
}

impl Queue {
    pub fn name(self) -> &'static str {
        match self {
            Queue::Sqs => "sqs",
            Queue::ServiceBus => "service-bus",
            Queue::PubSub => "pubsub",
            Queue::Cometd => "cometd",
        }
    }
}

/// A token of OAuth2 that the server asks itself, with no user involved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OAuth2 {
    pub grant: Grant,
    pub token_url: Setting,
    /// none: a JWT bearer grant that needs no client (a Google service account)
    pub client_id: Option<Setting>,
    pub client_secret: Option<Setting>,
    pub client_auth: ClientAuth,
    pub scope: Option<String>,
    /// the key that signs the JWTs: the grant's assertion, or the client's (`private_key_jwt`)
    pub assertion: Option<Assertion>,
    pub extras: TokenExtras,
}

/// The grant a token is asked with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Grant {
    ClientCredentials,
    /// the resource owner's password (`username`, `password`)
    Password {
        username: Setting,
        password: Setting,
    },
    /// RFC 7523: a JWT signed with `oauth2_assertion_key`
    JwtBearer,
}

/// How the client proves itself to the token url.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClientAuth {
    /// basic authentication (the default)
    #[default]
    Basic,
    /// its id and secret in the form
    Body,
    /// a JWT signed with its key (`client_assertion`, RFC 7523 section 2.2)
    PrivateKeyJwt,
}

/// A JWT signed for the token url: its key and claims.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assertion {
    /// the private key, PEM (a secret)
    pub key: Setting,
    pub algorithm: JwtAlg,
    /// `iss`; none: the client's id
    pub issuer: Option<Setting>,
    /// `sub`, a user impersonated; none: the issuer for a client's assertion, nothing for a grant
    pub subject: Option<Setting>,
    /// `aud`; none: the token url
    pub audience: Option<Setting>,
    /// `kid` of the JWT's header
    pub key_id: Option<Setting>,
    /// the certificate of the key (PEM): its thumbprints as `x5t` and `x5t#S256` (Microsoft)
    pub certificate: Option<Setting>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JwtAlg {
    Rs256,
    Es256,
}

/// What comes with a token besides itself, and where it goes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TokenExtras {
    /// fields added to the form of the token url (`resource`, `audience`)
    pub params: Vec<(String, Setting)>,
    /// the header the token goes in; none: `Authorization`
    pub header: Option<String>,
    /// before the token; none: `Bearer ` in `Authorization`, nothing in another header
    pub prefix: Option<String>,
    /// fields of the token's answer kept with it (`instance_url`, `api_domain`)
    pub values: Vec<String>,
    /// values asked of a url with the token, once it is got
    pub userinfo: Option<Userinfo>,
    /// `oauth2_callback_values = ["realmId"]`: values the provider adds to the consent's
    /// redirect (QuickBooks' `realmId`), kept with the tokens
    pub callback: Vec<String>,
}

impl TokenExtras {
    /// The names of the values it keeps: `{oauth2.<name>}` in the url and the headers.
    pub fn names(&self) -> Vec<&str> {
        let mut out: Vec<&str> = self.values.iter().map(String::as_str).collect();
        out.extend(self.callback.iter().map(String::as_str));
        if let Some(u) = &self.userinfo {
            out.extend(u.values.iter().map(|(n, _)| n.as_str()));
        }
        out
    }
}

/// `oauth2_userinfo_url` and the values read from its answer: name and path
/// (`accounts[0].base_uri`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Userinfo {
    pub url: Setting,
    pub values: Vec<(String, String)>,
}

/// A login that returns a token, then sent with each request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Login {
    pub url: Setting,
    pub method: String,
    /// the body, a template whose values are written escaped for its type
    pub body: Option<Setting>,
    /// `application/x-www-form-urlencoded` rather than JSON
    pub form: bool,
    /// basic authentication on the login request
    pub user: Option<Setting>,
    pub password: Option<Setting>,
    /// where the token is in the answer (`access_token`, `data.token`)
    pub token: String,
    /// where its expiry is: seconds to live, or a time
    pub expires: Option<String>,
    /// how long a token lasts when the answer does not say
    pub lasts_s: u64,
    pub header: String,
    pub prefix: String,
}

/// OAuth 1.0a (RFC 5849), one-legged or with a token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OAuth1 {
    pub consumer_key: Setting,
    pub consumer_secret: Setting,
    pub token: Option<Setting>,
    pub token_secret: Option<Setting>,
    pub method: OAuth1Method,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OAuth1Method {
    HmacSha1,
    HmacSha256,
    Plaintext,
}

/// AWS Signature Version 4.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Aws {
    pub region: Setting,
    pub service: Setting,
    pub access_key_id: Setting,
    pub secret_access_key: Setting,
    pub session_token: Option<Setting>,
}

/// An Azure shared access signature, made for each request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AzureSas {
    pub key_name: Setting,
    pub key: Setting,
    /// the resource signed; none: the connection's url
    pub resource: Option<Setting>,
    pub lasts_s: u64,
}

/// How the signature of a request (`signing_secret`, `signing_key`) is written. Without
/// `header`, TypeRule's own: `TypeRule-Signature: t=<unix seconds>,v1=<hex HMAC-SHA256 of
/// "<t>.<body>">`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Signature {
    pub header: Option<String>,
    /// base64 rather than hex
    pub base64: bool,
    /// written before the signature (`sha256=`)
    pub prefix: String,
    /// the header that carries the time signed; none: the body alone is signed
    pub timestamp_header: Option<String>,
    /// what is signed (`signature_signed`): none, `"<t>.<body>"` with a timestamp header, else
    /// the body
    pub signed: Option<String>,
    pub algorithm: SignAlg,
    pub timestamp_format: TimeFormat,
}

/// The algorithm of a request's signature.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SignAlg {
    #[default]
    HmacSha256,
    HmacSha512,
    RsaSha256,
    RsaSha512,
    RsaPssSha256,
    EcdsaP256Sha256,
    Ed25519,
}

impl SignAlg {
    /// Signed with a private key (`signing_key`) rather than a secret.
    pub fn asymmetric(self) -> bool {
        !matches!(self, SignAlg::HmacSha256 | SignAlg::HmacSha512)
    }
}

/// How the time of a signature is written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TimeFormat {
    /// unix seconds
    #[default]
    Seconds,
    Millis,
    /// `2026-12-03T10:00:00Z`
    Iso,
}

/// A signature of the whole request, in a standard of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestSignature {
    pub scheme: Scheme,
    /// the private key, PEM (the secret, for HMAC)
    pub key: Setting,
    pub key_id: Option<Setting>,
    /// as written in the signature (`rsa-sha256`, `ed25519`)
    pub algorithm: String,
    /// what is signed: headers (cavage) or components (RFC 9421)
    pub signed: Vec<String>,
    /// the header of a cavage signature: `Signature`, or `Authorization` (`Signature …`)
    pub header: String,
    /// the certificate of the key, PEM, sent in base64 in `certificate_header`
    pub certificate: Option<Setting>,
    pub certificate_header: String,
    /// Soldo's fingerprint token
    pub token: Option<Setting>,
    /// Soldo: the fields of each request's fingerprint (method, path, names in order)
    pub fields: Vec<(String, String, Vec<String>)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    /// draft-cavage-http-signatures-12
    Cavage,
    /// RFC 9421, HTTP Message Signatures
    Rfc9421,
    /// Soldo's fingerprint and its signature
    Soldo,
}

/// The keys of an HTTP connection (`inbound_…` aside).
pub(super) const KEYS: &[&str] = &[
    "kind",
    "url",
    "bearer",
    "api_key",
    "api_key_header",
    "api_key_prefix",
    "api_key_query",
    "user",
    "password",
    "username",
    "login_url",
    "login_method",
    "login_body",
    "login_content_type",
    "login_user",
    "login_password",
    "login_token",
    "login_expires",
    "login_lasts",
    "login_header",
    "login_prefix",
    "oauth2_token_url",
    "oauth2_grant",
    "oauth2_authorize_url",
    "oauth2_token_header",
    "oauth2_token_prefix",
    "oauth2_token_params",
    "oauth2_values",
    "oauth2_userinfo_url",
    "oauth2_userinfo_values",
    "oauth2_assertion_key",
    "oauth2_assertion_algorithm",
    "oauth2_assertion_issuer",
    "oauth2_assertion_subject",
    "oauth2_assertion_audience",
    "oauth2_assertion_key_id",
    "oauth2_assertion_certificate",
    "client_id",
    "client_secret",
    "scope",
    "client_auth",
    "oauth1_consumer_key",
    "oauth1_consumer_secret",
    "oauth1_token",
    "oauth1_token_secret",
    "oauth1_signature_method",
    "aws_region",
    "aws_service",
    "aws_access_key_id",
    "aws_secret_access_key",
    "aws_session_token",
    "azure_sas_key_name",
    "azure_sas_key",
    "azure_sas_resource",
    "azure_sas_lasts",
    "signing_secret",
    "signing_key",
    "signature_header",
    "signature_encoding",
    "signature_prefix",
    "signature_timestamp_header",
    "signature_timestamp_format",
    "signature_signed",
    "signature_algorithm",
    "request_signature",
    "request_signing_key",
    "request_signing_key_id",
    "request_signing_algorithm",
    "request_signed_headers",
    "request_signed_components",
    "request_signature_header",
    "request_signing_certificate",
    "request_signing_certificate_header",
    "request_signing_token",
    "request_signed_fields",
    "idempotency_header",
    "client_certificate",
    "server_ca",
    "timeout",
    "insecure",
    "rate",
    "concurrency",
    "pause_after",
    "location",
    "headers",
    "body_credentials",
    "query_credentials",
    "request_id_header",
    "oauth2_appsecret_proof",
    "oauth2_callback_values",
    "soap_version",
    "soap_user",
    "soap_password",
    "soap_password_type",
    "hold_on",
    "allow_urls",
    "sca",
    "sca_key",
    "queue",
    "auth_from",
];

/// The pieces `signature_signed` may have.
pub const OUTBOUND_SIGNED_PIECES: &[&str] = &[
    "body",
    "body_sha256",
    "timestamp",
    "method",
    "path",
    "query",
    "url",
    "header:",
];

/// The headers TypeRule writes itself: a connection does not set them.
const OWNED: &[&str] = &[
    "authorization",
    "content-type",
    "content-length",
    "host",
    "idempotency-key",
];

fn header_ok(h: &str) -> bool {
    !h.is_empty()
        && h.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A credential: `{ var = "NAME" }` with a secret variable, or a template with at least one
/// (`{ template = "{QONTO_LOGIN}:{QONTO_SECRET}" }`); never written in typerule.toml.
pub(super) fn secret(
    m: &Manifest,
    at: &str,
    key: &str,
    v: &toml::Value,
) -> Result<Setting, String> {
    if let toml::Value::Table(t) = v {
        if let Some(text) = t.get("template").filter(|_| t.len() == 1) {
            let text = text
                .as_str()
                .ok_or(format!("{at}: {key}: a template is text"))?;
            let pieces = template(text);
            let mut secret = false;
            for p in &pieces {
                if let Piece::Var(name) = p {
                    match m.var(name) {
                        None => {
                            return Err(format!(
                            "{at}: {key} uses the variable {name}, which [vars] does not declare"
                        ))
                        }
                        Some(v) => secret |= v.secret,
                    }
                }
            }
            if !secret {
                return Err(format!(
                    "{at}: {key} is a credential: a template of it has a secret variable (`{{ template = \"{{LOGIN}}:{{SECRET}}\" }}`)"
                ));
            }
            return Ok(Setting::Template(pieces));
        }
    }
    credential(m, at, key, v).map(Setting::Var)
}

/// A value that may carry a secret: text, `{ var = "NAME" }` (secret or not) or a template of
/// any variables (a header's value, a login's body).
fn open_value(m: &Manifest, at: &str, key: &str, v: &toml::Value) -> Result<Setting, String> {
    match v {
        toml::Value::Table(t) if t.len() == 1 && t.contains_key("template") => {
            let text = t["template"]
                .as_str()
                .ok_or(format!("{at}: {key}: a template is text"))?;
            let pieces = template(text);
            for p in &pieces {
                if let Piece::Var(name) = p {
                    if m.var(name).is_none() {
                        return Err(format!(
                            "{at}: {key} uses the variable {name}, which [vars] does not declare"
                        ));
                    }
                }
            }
            Ok(Setting::Template(pieces))
        }
        _ => setting(m, at, key, v),
    }
}

/// The `{oauth2.<name>}` a text uses.
pub fn oauth2_placeholders(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("{oauth2.") {
        let after = &rest[i + 8..];
        match after.find('}') {
            Some(j) => {
                out.push(&after[..j]);
                rest = &after[j + 1..];
            }
            None => break,
        }
    }
    out
}

fn setting_text(s: &Setting) -> String {
    match s {
        Setting::Literal(l) => l.clone(),
        Setting::Var(_) => String::new(),
        Setting::Template(p) => p
            .iter()
            .filter_map(|p| match p {
                Piece::Text(t) => Some(t.as_str()),
                Piece::Var(_) => None,
            })
            .collect(),
    }
}

/// Reads an HTTP connection.
pub(super) fn read(
    m: &Manifest,
    at: &str,
    t: &toml::Table,
    insecure: bool,
    url: Setting,
) -> Result<ConnectionKind, String> {
    let auth = auth(m, at, t, insecure)?;
    let (signing_secret, signing_key, signature) = signature(m, at, t)?;
    let request_signature = request_signature(m, at, t)?;
    if let Some(r) = &request_signature {
        if r.header.eq_ignore_ascii_case("authorization") && auth != HttpAuth::None {
            return Err(format!(
                "{at}: request_signature_header = \"Authorization\" takes the header of the connection's credential: one or the other"
            ));
        }
    }
    let client_certificate = t
        .get("client_certificate")
        .map(|v| credential(m, at, "client_certificate", v))
        .transpose()?;
    let server_ca = match t.get("server_ca") {
        None => None,
        Some(v) => match setting(m, at, "server_ca", v)? {
            Setting::Var(name) => Some(name),
            Setting::Literal(_) | Setting::Template(_) => {
                return Err(format!(
                "{at}: server_ca is `{{ var = \"NAME\" }}`, a variable with the certificate (PEM)"
            ))
            }
        },
    };
    let timeout_s = match t.get("timeout") {
        None => 10,
        Some(v) => v
            .as_str()
            .and_then(parse_seconds)
            .filter(|s| (1..=120).contains(s))
            .ok_or(format!(
                "{at}: timeout is a duration from 1 to 120 seconds (\"10s\")"
            ))?,
    };
    let idempotency_header = match t.get("idempotency_header") {
        None => Some("Idempotency-Key".to_string()),
        Some(toml::Value::Boolean(false)) => None,
        Some(v) => Some(
            v.as_str()
                .filter(|h| header_ok(h))
                .filter(|h| {
                    let l = h.to_ascii_lowercase();
                    l == "idempotency-key"
                        || !(OWNED.contains(&l.as_str()) || l.starts_with("typerule-"))
                })
                .ok_or(format!(
                    "{at}: idempotency_header is the name of a header (`PayPal-Request-Id`), or false to send none"
                ))?
                .to_string(),
        ),
    };
    let headers = headers(m, at, t, idempotency_header.as_deref())?;
    let requests = requests(m, at, t, insecure, &auth)?;
    // the values of a sign-in exist only with a token that brings them (another connection's:
    // checked once every connection is read, `shared_sign_ins`)
    if requests.auth_from.is_none() {
        sign_in_values_ok(at, &auth, &url, &headers)?;
    }
    Ok(ConnectionKind::Http {
        url,
        auth,
        signing_secret,
        signing_key,
        signature,
        request_signature: request_signature.map(Box::new),
        client_certificate,
        server_ca,
        timeout_s,
        insecure,
        headers,
        idempotency_header,
        requests: Box::new(requests),
    })
}

/// The keys of [`Requests`].
fn requests(
    m: &Manifest,
    at: &str,
    t: &toml::Table,
    insecure: bool,
    auth: &HttpAuth,
) -> Result<Requests, String> {
    let mut r = Requests::default();
    for (key, out, what) in [
        ("body_credentials", &mut r.body, "fields of the body"),
        ("query_credentials", &mut r.query, "query parameters"),
    ] {
        let Some(v) = t.get(key) else { continue };
        let tab = v.as_table().ok_or(format!(
            "{at}: {key} is a table of {what} and secret variables (`{{ apiKey = {{ var = \"KEY\" }} }}`)"
        ))?;
        for (k, v) in tab {
            let ok = !k.is_empty()
                && k.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.[]".contains(&b));
            if !ok {
                return Err(format!("{at}: {key}: `{k}` is not a name of {what}"));
            }
            out.push((k.clone(), secret(m, at, &format!("{key}.{k}"), v)?));
        }
    }
    if let Some(h) = header_of(at, t, "request_id_header")? {
        let l = h.to_ascii_lowercase();
        if OWNED.contains(&l.as_str()) || l.starts_with("typerule-") {
            return Err(format!(
                "{at}: request_id_header: `{h}` is a header TypeRule writes itself"
            ));
        }
        r.request_id = Some(h);
    }
    if let Some(v) = t.get("oauth2_appsecret_proof") {
        if matches!(
            auth,
            HttpAuth::None | HttpAuth::ApiKey { .. } | HttpAuth::Basic { .. }
        ) {
            return Err(format!(
                "{at}: oauth2_appsecret_proof proves an access token: with bearer, OAuth2 or a login"
            ));
        }
        r.appsecret_proof = Some(secret(m, at, "oauth2_appsecret_proof", v)?);
    }
    r.soap12 = match t.get("soap_version").map(|v| v.as_str()) {
        None | Some(Some("1.1")) => false,
        Some(Some("1.2")) => true,
        _ => {
            return Err(format!(
                "{at}: soap_version is \"1.1\" (the default) or \"1.2\""
            ))
        }
    };
    r.soap_user = opt_setting(m, at, t, "soap_user")?;
    r.soap_password = opt_secret(m, at, t, "soap_password")?;
    if r.soap_user.is_some() != r.soap_password.is_some() {
        return Err(format!(
            "{at}: soap_user and soap_password go together (a WS-Security UsernameToken)"
        ));
    }
    r.soap_digest = match t.get("soap_password_type").map(|v| v.as_str()) {
        None | Some(Some("text")) => false,
        Some(Some("digest")) => true,
        _ => {
            return Err(format!(
                "{at}: soap_password_type is \"text\" (the default) or \"digest\""
            ))
        }
    };
    if let Some(v) = t.get("hold_on") {
        r.hold_on = v
            .as_array()
            .and_then(|a| {
                a.iter()
                    .map(|s| {
                        s.as_integer()
                            .filter(|s| (400..=599).contains(s))
                            .map(|s| s as u16)
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .filter(|l| !l.is_empty())
            .ok_or(format!(
                "{at}: hold_on is a list of statuses of refusals, 400 to 599 (`[428]`)"
            ))?;
    }
    match (t.get("sca").map(|v| v.as_str()), t.get("sca_key")) {
        (None, None) => {}
        (Some(Some("wise")), Some(k)) => r.sca_key = Some(secret(m, at, "sca_key", k)?),
        (Some(Some("wise")), None) => {
            return Err(format!(
                "{at}: sca = \"wise\" signs the one-time token with sca_key, the private key (PEM) registered with Wise"
            ))
        }
        _ => {
            return Err(format!(
                "{at}: sca is \"wise\" (the one-time token of a refusal signed with sca_key and sent again)"
            ))
        }
    }
    if let Some(v) = t.get("queue") {
        r.queue = Some(match v.as_str() {
            Some("sqs") => Queue::Sqs,
            Some("service-bus") => Queue::ServiceBus,
            Some("pubsub") => Queue::PubSub,
            Some("cometd") => Queue::Cometd,
            _ => return Err(format!(
                "{at}: queue is \"sqs\" (Amazon SQS), \"service-bus\" (Azure Service Bus), \"pubsub\" (Google Pub/Sub) or \"cometd\" (Salesforce's Streaming API)"
            )),
        });
        // the server holds what it took until it is kept: an agent would hold it elsewhere
        if t.contains_key("location") {
            return Err(format!(
                "{at}: a queue is consumed by the server, not through an agent (no location)"
            ));
        }
    }
    if let Some(v) = t.get("auth_from") {
        let name = v.as_str().filter(|n| !n.is_empty()).ok_or(format!(
            "{at}: auth_from is the name of another HTTP connection, whose sign-in it uses"
        ))?;
        if *auth != HttpAuth::None {
            return Err(format!(
                "{at}: one authentication only: its own, or auth_from (another connection's)"
            ));
        }
        // the other's credentials would travel with the job: they stay with the server
        if t.contains_key("location") {
            return Err(format!(
                "{at}: auth_from signs in with another connection's credentials, on the server: no location"
            ));
        }
        r.auth_from = Some(name.to_string());
    }
    if let Some(v) = t.get("allow_urls") {
        r.allow_urls = v
            .as_array()
            .and_then(|a| {
                a.iter()
                    .map(|u| {
                        u.as_str()
                            .filter(|u| {
                                (u.starts_with("https://") || insecure && u.starts_with("http://"))
                                    && u.ends_with('/')
                                    && u.split("://").nth(1).is_some_and(|h| h.len() > 1)
                                    && !u.chars().any(|c| c.is_whitespace() || c.is_control())
                            })
                            .map(str::to_string)
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .ok_or(format!(
                "{at}: allow_urls is a list of addresses that end with `/` (`[\"https://hooks.zapier.com/\"]`)"
            ))?;
    }
    Ok(r)
}

/// `headers = { "Stripe-Version" = "2026-01-28", "Api-Key" = { var = "FABRICK_KEY" } }`.
fn headers(
    m: &Manifest,
    at: &str,
    t: &toml::Table,
    idempotency: Option<&str>,
) -> Result<Vec<(String, Setting)>, String> {
    let mut out = Vec::new();
    let Some(h) = t.get("headers") else {
        return Ok(out);
    };
    let h = h.as_table().ok_or(format!(
        "{at}: headers is a table of headers (`headers = {{ \"Stripe-Version\" = \"2026-01-28\" }}`)"
    ))?;
    for (k, v) in h {
        let l = k.to_ascii_lowercase();
        let reserved = OWNED.contains(&l.as_str())
            || l.starts_with("typerule-")
            || idempotency.is_some_and(|i| i.eq_ignore_ascii_case(k));
        if !header_ok(k) || reserved {
            return Err(format!("{at}: headers: `{k}` is not a header a connection may set (the authentication, the type of the body, the idempotency key and TypeRule's own are set by TypeRule)"));
        }
        let value = match v {
            toml::Value::String(s) if !s.chars().any(|c| c.is_control()) => {
                Setting::Literal(s.clone())
            }
            toml::Value::Table(_) => open_value(m, at, &format!("headers: {k}"), v)?,
            _ => {
                return Err(format!(
                    "{at}: headers: the value of {k} is text written here, `{{ var = \"NAME\" }}` or a template"
                ))
            }
        };
        out.push((k.clone(), value));
    }
    Ok(out)
}

fn text_of(at: &str, t: &toml::Table, key: &str, what: &str) -> Result<Option<String>, String> {
    match t.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_str()
            .filter(|s| !s.chars().any(|c| c.is_control()))
            .map(|s| Some(s.to_string()))
            .ok_or(format!("{at}: {key} is {what}")),
    }
}

fn header_of(at: &str, t: &toml::Table, key: &str) -> Result<Option<String>, String> {
    match t.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_str()
            .filter(|h| header_ok(h))
            .map(|h| Some(h.to_string()))
            .ok_or(format!("{at}: {key} is the name of a header")),
    }
}

fn opt_setting(
    m: &Manifest,
    at: &str,
    t: &toml::Table,
    key: &str,
) -> Result<Option<Setting>, String> {
    t.get(key).map(|v| setting(m, at, key, v)).transpose()
}

fn opt_secret(
    m: &Manifest,
    at: &str,
    t: &toml::Table,
    key: &str,
) -> Result<Option<Setting>, String> {
    t.get(key).map(|v| secret(m, at, key, v)).transpose()
}

fn need<T>(at: &str, what: &str, key: &str, v: Option<T>) -> Result<T, String> {
    v.ok_or(format!("{at}: {what} needs {key}"))
}

fn https(at: &str, key: &str, s: &Setting, insecure: bool) -> Result<(), String> {
    if let Some(u) = s.known_prefix() {
        if !(u.starts_with("https://") || insecure && u.starts_with("http://")) {
            return Err(format!("{at}: {key} starts with https://"));
        }
    }
    Ok(())
}

/// The one credential of the connection.
fn auth(m: &Manifest, at: &str, t: &toml::Table, insecure: bool) -> Result<HttpAuth, String> {
    let grant = match t.get("oauth2_grant").map(|v| v.as_str()) {
        None => None,
        Some(Some(g @ ("client_credentials" | "authorization_code" | "password" | "jwt_bearer"))) => {
            Some(g)
        }
        _ => {
            return Err(format!(
                "{at}: oauth2_grant is \"client_credentials\" (the default), \"authorization_code\" (the user's consent), \"password\" or \"jwt_bearer\""
            ))
        }
    };
    if grant != Some("authorization_code") && t.contains_key("oauth2_authorize_url") {
        return Err(format!(
            "{at}: oauth2_authorize_url is for the user's consent: oauth2_grant = \"authorization_code\""
        ));
    }
    let oauth = t.contains_key("oauth2_token_url") || grant.is_some();
    let password_grant = grant == Some("password");
    let mut found: Vec<(&str, HttpAuth)> = Vec::new();
    if let Some(v) = t.get("bearer") {
        found.push(("bearer", HttpAuth::Bearer(secret(m, at, "bearer", v)?)));
    }
    if let Some(k) = t.get("api_key") {
        found.push(("api_key", api_key(m, at, t, k)?));
    } else {
        for k in ["api_key_header", "api_key_prefix", "api_key_query"] {
            if t.contains_key(k) {
                return Err(format!("{at}: {k} says how api_key is sent: it is needed"));
            }
        }
    }
    let user = opt_setting(m, at, t, "user")?;
    let user_secret = user.as_ref().is_some_and(|u| match u {
        Setting::Var(n) => m.var(n).is_some_and(|v| v.secret),
        Setting::Template(p) => p
            .iter()
            .any(|p| matches!(p, Piece::Var(n) if m.var(n).is_some_and(|v| v.secret))),
        Setting::Literal(_) => false,
    });
    // the key as the user and a fixed password that is no secret: Stripe's and Pleo's empty
    // one, Freshdesk's `X`
    let password = match t.get("password") {
        Some(toml::Value::String(p)) if user_secret && !p.chars().any(|c| c.is_control()) => {
            Some(Setting::Literal(p.clone()))
        }
        _ => opt_secret(m, at, t, "password")?,
    };
    if !password_grant {
        match (user, password) {
            (None, None) => {}
            (Some(user), Some(password)) => {
                found.push(("user", HttpAuth::Basic { user, password }))
            }
            _ => {
                return Err(format!(
                    "{at}: basic authentication needs user and password"
                ))
            }
        }
        if t.contains_key("username") {
            return Err(format!(
                "{at}: username is the password grant's: oauth2_grant = \"password\" (basic authentication is user and password)"
            ));
        }
    } else if user.is_some() {
        return Err(format!(
            "{at}: the password grant takes username and password (user is basic authentication's)"
        ));
    }
    if oauth {
        let a = if grant == Some("authorization_code") {
            let mut c = super::consent(m, at, t, insecure)?;
            c.extras = extras(m, at, t, insecure)?;
            if c.extras.header.is_none() {
                c.extras.header = c.token_header.clone();
            }
            HttpAuth::Consent(c)
        } else {
            HttpAuth::OAuth2(Box::new(oauth2(m, at, t, grant, insecure)?))
        };
        found.push(("OAuth2", a));
    } else {
        for k in [
            "client_id",
            "client_secret",
            "scope",
            "client_auth",
            "oauth2_token_header",
            "oauth2_token_prefix",
            "oauth2_token_params",
            "oauth2_values",
            "oauth2_callback_values",
            "oauth2_userinfo_url",
            "oauth2_userinfo_values",
        ] {
            if t.contains_key(k) {
                return Err(format!(
                    "{at}: {k} is for OAuth2: with oauth2_token_url (or the user's consent)"
                ));
            }
        }
    }
    if t.contains_key("login_url") {
        found.push((
            "login_url",
            HttpAuth::Login(Box::new(login(m, at, t, insecure)?)),
        ));
    } else if let Some(k) = t.keys().find(|k| k.starts_with("login_")) {
        return Err(format!("{at}: {k} is for a login: with login_url"));
    }
    if t.keys().any(|k| k.starts_with("oauth1_")) {
        found.push((
            "oauth1_consumer_key",
            HttpAuth::OAuth1(Box::new(oauth1(m, at, t)?)),
        ));
    }
    if t.keys().any(|k| k.starts_with("aws_")) {
        found.push(("aws_access_key_id", HttpAuth::Aws(Box::new(aws(m, at, t)?))));
    }
    if t.keys().any(|k| k.starts_with("azure_sas_")) {
        found.push((
            "azure_sas_key",
            HttpAuth::AzureSas(Box::new(sas(m, at, t)?)),
        ));
    }
    if !(grant == Some("jwt_bearer")
        || t.get("client_auth").and_then(|v| v.as_str()) == Some("private_key_jwt"))
    {
        if let Some(k) = t.keys().find(|k| k.starts_with("oauth2_assertion_")) {
            return Err(format!(
                "{at}: {k} is for a signed JWT: oauth2_grant = \"jwt_bearer\" or client_auth = \"private_key_jwt\""
            ));
        }
    }
    match found.len() {
        0 => Ok(HttpAuth::None),
        1 => Ok(found.pop().expect("one").1),
        _ => Err(format!(
            "{at}: one authentication only: {} (a signature, a client certificate and headers go with any)",
            found.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(", ")
        )),
    }
}

fn api_key(m: &Manifest, at: &str, t: &toml::Table, v: &toml::Value) -> Result<HttpAuth, String> {
    let key = secret(m, at, "api_key", v)?;
    let prefix = text_of(at, t, "api_key_prefix", "text before the key (\"apikey \")")?;
    let query = match t.get("api_key_query") {
        None => None,
        Some(q) => Some(
            q.as_str()
                .filter(|q| {
                    !q.is_empty()
                        && q.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.~[]".contains(&b))
                })
                .ok_or(format!(
                    "{at}: api_key_query is the name of a query parameter (\"token\")"
                ))?
                .to_string(),
        ),
    };
    if query.is_some() && (t.contains_key("api_key_header") || prefix.is_some()) {
        return Err(format!(
            "{at}: api_key_query sends the key in the url: not with api_key_header or api_key_prefix"
        ));
    }
    let header = match header_of(at, t, "api_key_header")? {
        Some(h) => h,
        // a prefix is a scheme of `Authorization` (`Authorization: apikey <key>`)
        None if prefix.is_some() => "Authorization".to_string(),
        None => "X-Api-Key".to_string(),
    };
    Ok(HttpAuth::ApiKey {
        header,
        prefix: prefix.unwrap_or_default(), // fallback: no prefix, the key alone
        query,
        key,
    })
}

/// A dotted path in a JSON answer: `access_token`, `data.token`, `accounts[0].base_uri`.
pub fn json_path_ok(p: &str) -> bool {
    !p.is_empty()
        && p.split('.').enumerate().all(|(i, part)| {
            let (name, indexes) = match part.split_once('[') {
                Some((n, rest)) => (n, Some(rest)),
                None => (part, None),
            };
            let indexes_ok = indexes.is_none_or(|rest| {
                rest.split('[').all(|i| {
                    i.strip_suffix(']')
                        .is_some_and(|i| !i.is_empty() && i.bytes().all(|b| b.is_ascii_digit()))
                })
            });
            // an answer that is a list starts with its index: `[0].tenantId`
            let name_ok = (name.is_empty() && i == 0 && indexes.is_some())
                || (!name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
            indexes_ok && name_ok
        })
}

fn name_ok(n: &str) -> bool {
    !n.is_empty()
        && n.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// What OAuth2 brings besides its token, for any grant.
fn extras(m: &Manifest, at: &str, t: &toml::Table, insecure: bool) -> Result<TokenExtras, String> {
    let mut x = TokenExtras {
        header: header_of(at, t, "oauth2_token_header").map_err(|_| {
            format!("{at}: oauth2_token_header is the name of a header (`X-Shopify-Access-Token`)")
        })?,
        prefix: text_of(
            at,
            t,
            "oauth2_token_prefix",
            "text before the token (\"Zoho-oauthtoken \")",
        )?,
        ..Default::default()
    };
    if let Some(p) = t.get("oauth2_token_params") {
        let p = p.as_table().ok_or(format!(
            "{at}: oauth2_token_params is a table of fields (`{{ resource = \"https://…\" }}`)"
        ))?;
        for (k, v) in p {
            // a form's list field: PrestaShop's `scope[]`
            if !name_ok(k.strip_suffix("[]").unwrap_or(k))
                || [
                    "grant_type",
                    "client_id",
                    "client_secret",
                    "scope",
                    "code",
                    "refresh_token",
                    "assertion",
                    "client_assertion",
                    "client_assertion_type",
                    "username",
                    "password",
                ]
                .contains(&k.as_str())
            {
                return Err(format!(
                    "{at}: oauth2_token_params: `{k}` is not a field the connection may add (the grant's own are TypeRule's)"
                ));
            }
            x.params.push((
                k.clone(),
                setting(m, at, &format!("oauth2_token_params.{k}"), v)?,
            ));
        }
    }
    if let Some(v) = t.get("oauth2_values") {
        let names = v
            .as_array()
            .and_then(|a| a.iter().map(|n| n.as_str().filter(|n| name_ok(n))).collect::<Option<Vec<_>>>())
            .ok_or(format!(
                "{at}: oauth2_values is a list of fields of the token's answer (`[\"instance_url\"]`)"
            ))?;
        x.values = names.into_iter().map(str::to_string).collect();
    }
    if let Some(v) = t.get("oauth2_callback_values") {
        if t.get("oauth2_grant").and_then(|g| g.as_str()) != Some("authorization_code") {
            return Err(format!(
                "{at}: oauth2_callback_values are what the provider adds to the redirect of a consent: oauth2_grant = \"authorization_code\""
            ));
        }
        let names = v
            .as_array()
            .and_then(|a| a.iter().map(|n| n.as_str().filter(|n| name_ok(n))).collect::<Option<Vec<_>>>())
            .ok_or(format!(
                "{at}: oauth2_callback_values is a list of parameters of the redirect (`[\"realmId\"]`)"
            ))?;
        for n in &names {
            if x.values.iter().any(|v| v == n) || matches!(*n, "code" | "state" | "error") {
                return Err(format!(
                    "{at}: oauth2_callback_values: `{n}` is not a new name"
                ));
            }
        }
        x.callback = names.into_iter().map(str::to_string).collect();
    }
    match (
        t.get("oauth2_userinfo_url"),
        t.get("oauth2_userinfo_values"),
    ) {
        (None, None) => {}
        (Some(u), Some(v)) => {
            let url = setting(m, at, "oauth2_userinfo_url", u)?;
            https(at, "oauth2_userinfo_url", &url, insecure)?;
            let v = v.as_table().ok_or(format!(
                "{at}: oauth2_userinfo_values is a table of names and paths (`{{ base_uri = \"accounts[0].base_uri\" }}`)"
            ))?;
            let mut values = Vec::new();
            for (k, p) in v {
                let p = p.as_str().filter(|p| json_path_ok(p)).ok_or(format!(
                    "{at}: oauth2_userinfo_values: {k} is a path in the answer (`accounts[0].base_uri`)"
                ))?;
                if !name_ok(k) || x.values.contains(k) {
                    return Err(format!(
                        "{at}: oauth2_userinfo_values: `{k}` is not a new name"
                    ));
                }
                values.push((k.clone(), p.to_string()));
            }
            x.userinfo = Some(Userinfo { url, values });
        }
        _ => {
            return Err(format!(
                "{at}: oauth2_userinfo_url and oauth2_userinfo_values go together"
            ))
        }
    }
    Ok(x)
}

/// A token asked of the token url by the server itself.
fn oauth2(
    m: &Manifest,
    at: &str,
    t: &toml::Table,
    grant: Option<&str>,
    insecure: bool,
) -> Result<OAuth2, String> {
    let token_url = setting(
        m,
        at,
        "oauth2_token_url",
        t.get("oauth2_token_url")
            .ok_or(format!("{at}: OAuth2 needs oauth2_token_url"))?,
    )?;
    https(at, "oauth2_token_url", &token_url, insecure)?;
    let client_auth = match t.get("client_auth").map(|v| v.as_str()) {
        None | Some(Some("basic")) => ClientAuth::Basic,
        Some(Some("body")) => ClientAuth::Body,
        Some(Some("private_key_jwt")) => ClientAuth::PrivateKeyJwt,
        _ => {
            return Err(format!(
                "{at}: client_auth is \"basic\" (the default), \"body\" or \"private_key_jwt\""
            ))
        }
    };
    let jwt = grant == Some("jwt_bearer");
    let client_id = opt_setting(m, at, t, "client_id")?;
    let client_secret = opt_secret(m, at, t, "client_secret")?;
    let grant = match grant {
        Some("password") => Grant::Password {
            username: need(
                at,
                "the password grant",
                "username",
                opt_setting(m, at, t, "username")?,
            )?,
            password: need(
                at,
                "the password grant",
                "password",
                opt_secret(m, at, t, "password")?,
            )?,
        },
        Some("jwt_bearer") => Grant::JwtBearer,
        _ => Grant::ClientCredentials,
    };
    // a JWT grant may need no client at all (a Google service account)
    if !jwt || client_id.is_some() || client_secret.is_some() || t.contains_key("client_auth") {
        if client_id.is_none() {
            return Err(format!("{at}: OAuth2 needs client_id"));
        }
        if client_secret.is_none() && client_auth != ClientAuth::PrivateKeyJwt {
            return Err(format!("{at}: OAuth2 needs client_secret"));
        }
        if client_secret.is_some() && client_auth == ClientAuth::PrivateKeyJwt {
            return Err(format!(
                "{at}: client_auth = \"private_key_jwt\" proves the client with oauth2_assertion_key: no client_secret"
            ));
        }
    }
    let assertion = if jwt || client_auth == ClientAuth::PrivateKeyJwt {
        Some(assertion(m, at, t)?)
    } else {
        None
    };
    if jwt && client_id.is_none() && assertion.as_ref().is_some_and(|a| a.issuer.is_none()) {
        return Err(format!(
            "{at}: the JWT bearer grant needs oauth2_assertion_issuer (the service account, the integration key)"
        ));
    }
    let scope = text_of(at, t, "scope", "text (\"orders.read orders.write\")")?;
    Ok(OAuth2 {
        grant,
        token_url,
        client_id,
        client_secret,
        client_auth,
        scope,
        assertion,
        extras: extras(m, at, t, insecure)?,
    })
}

fn assertion(m: &Manifest, at: &str, t: &toml::Table) -> Result<Assertion, String> {
    Ok(Assertion {
        key: need(
            at,
            "a signed JWT",
            "oauth2_assertion_key (the private key, PEM, a secret variable)",
            opt_secret(m, at, t, "oauth2_assertion_key")?,
        )?,
        algorithm: match t.get("oauth2_assertion_algorithm").map(|v| v.as_str()) {
            None | Some(Some("RS256")) => JwtAlg::Rs256,
            Some(Some("ES256")) => JwtAlg::Es256,
            _ => {
                return Err(format!(
                    "{at}: oauth2_assertion_algorithm is \"RS256\" (the default) or \"ES256\""
                ))
            }
        },
        issuer: opt_setting(m, at, t, "oauth2_assertion_issuer")?,
        subject: opt_setting(m, at, t, "oauth2_assertion_subject")?,
        audience: opt_setting(m, at, t, "oauth2_assertion_audience")?,
        key_id: opt_setting(m, at, t, "oauth2_assertion_key_id")?,
        certificate: opt_setting(m, at, t, "oauth2_assertion_certificate")?,
    })
}

fn login(m: &Manifest, at: &str, t: &toml::Table, insecure: bool) -> Result<Login, String> {
    let url = setting(m, at, "login_url", &t["login_url"])?;
    https(at, "login_url", &url, insecure)?;
    let method = match t.get("login_method").map(|v| v.as_str()) {
        None => "POST".to_string(),
        Some(Some(x @ ("POST" | "GET" | "PUT"))) => x.to_string(),
        _ => {
            return Err(format!(
                "{at}: login_method is \"POST\" (the default), \"GET\" or \"PUT\""
            ))
        }
    };
    let form = match t.get("login_content_type").map(|v| v.as_str()) {
        None | Some(Some("json")) => false,
        Some(Some("form")) => true,
        _ => {
            return Err(format!(
                "{at}: login_content_type is \"json\" (the default) or \"form\""
            ))
        }
    };
    let body = t
        .get("login_body")
        .map(|v| open_value(m, at, "login_body", v))
        .transpose()?;
    if let Some(Setting::Var(v)) = &body {
        return Err(format!(
            "{at}: login_body is text or a template (`{{ template = \"{{\\\"apiKey\\\": \\\"{{{v}}}\\\"}}\" }}`): its values are written escaped"
        ));
    }
    let user = opt_setting(m, at, t, "login_user")?;
    let password = opt_secret(m, at, t, "login_password")?;
    if user.is_some() != password.is_some() {
        return Err(format!("{at}: login_user and login_password go together"));
    }
    let path = |k: &str, default: Option<&str>| -> Result<Option<String>, String> {
        match t.get(k) {
            None => Ok(default.map(str::to_string)),
            Some(v) => v
                .as_str()
                .filter(|p| json_path_ok(p))
                .map(|p| Some(p.to_string()))
                .ok_or(format!("{at}: {k} is a path in the answer (`data.token`)")),
        }
    };
    let lasts_s = match t.get("login_lasts") {
        None => 3600,
        Some(v) => v
            .as_str()
            .and_then(parse_seconds)
            .filter(|s| (60..=30 * 86_400).contains(s))
            .ok_or(format!(
                "{at}: login_lasts is how long a token lasts, from a minute to 30 days (\"55m\", \"1h\")"
            ))?,
    };
    let header = header_of(at, t, "login_header")?.unwrap_or_else(|| "Authorization".into());
    let prefix = match text_of(at, t, "login_prefix", "text before the token (\"Bearer \")")? {
        Some(p) => p,
        None if header.eq_ignore_ascii_case("authorization") => "Bearer ".into(),
        None => String::new(),
    };
    Ok(Login {
        url,
        method,
        body,
        form,
        user,
        password,
        token: path("login_token", Some("access_token"))?.expect("a default"),
        expires: path("login_expires", None)?,
        lasts_s,
        header,
        prefix,
    })
}

fn oauth1(m: &Manifest, at: &str, t: &toml::Table) -> Result<OAuth1, String> {
    let what = "OAuth 1.0a";
    Ok(OAuth1 {
        consumer_key: need(at, what, "oauth1_consumer_key", opt_setting(m, at, t, "oauth1_consumer_key")?)?,
        consumer_secret: need(
            at,
            what,
            "oauth1_consumer_secret",
            opt_secret(m, at, t, "oauth1_consumer_secret")?,
        )?,
        token: opt_secret(m, at, t, "oauth1_token")?,
        token_secret: opt_secret(m, at, t, "oauth1_token_secret")?,
        method: match t.get("oauth1_signature_method").map(|v| v.as_str()) {
            None | Some(Some("HMAC-SHA1")) => OAuth1Method::HmacSha1,
            Some(Some("HMAC-SHA256")) => OAuth1Method::HmacSha256,
            Some(Some("PLAINTEXT")) => OAuth1Method::Plaintext,
            _ => {
                return Err(format!(
                    "{at}: oauth1_signature_method is \"HMAC-SHA1\" (the default), \"HMAC-SHA256\" or \"PLAINTEXT\""
                ))
            }
        },
    })
}

fn aws(m: &Manifest, at: &str, t: &toml::Table) -> Result<Aws, String> {
    let what = "AWS Signature Version 4";
    Ok(Aws {
        region: need(at, what, "aws_region", opt_setting(m, at, t, "aws_region")?)?,
        service: need(
            at,
            what,
            "aws_service",
            opt_setting(m, at, t, "aws_service")?,
        )?,
        access_key_id: need(
            at,
            what,
            "aws_access_key_id",
            opt_setting(m, at, t, "aws_access_key_id")?,
        )?,
        secret_access_key: need(
            at,
            what,
            "aws_secret_access_key",
            opt_secret(m, at, t, "aws_secret_access_key")?,
        )?,
        session_token: opt_secret(m, at, t, "aws_session_token")?,
    })
}

fn sas(m: &Manifest, at: &str, t: &toml::Table) -> Result<AzureSas, String> {
    let what = "an Azure shared access signature";
    Ok(AzureSas {
        key_name: need(at, what, "azure_sas_key_name", opt_setting(m, at, t, "azure_sas_key_name")?)?,
        key: need(at, what, "azure_sas_key", opt_secret(m, at, t, "azure_sas_key")?)?,
        resource: opt_setting(m, at, t, "azure_sas_resource")?,
        lasts_s: match t.get("azure_sas_lasts") {
            None => 3600,
            Some(v) => v
                .as_str()
                .and_then(parse_seconds)
                .filter(|s| (60..=7 * 86_400).contains(s))
                .ok_or(format!(
                    "{at}: azure_sas_lasts is how long a signature holds, from a minute to 7 days (\"1h\")"
                ))?,
        },
    })
}

/// `signing_secret` or `signing_key`, and how the signature is written.
fn signature(
    m: &Manifest,
    at: &str,
    t: &toml::Table,
) -> Result<(Option<Setting>, Option<Setting>, Signature), String> {
    let signing_secret = opt_secret(m, at, t, "signing_secret")?;
    let signing_key = opt_secret(m, at, t, "signing_key")?;
    let algorithm = match t.get("signature_algorithm").map(|v| v.as_str()) {
        None | Some(Some("hmac-sha256")) => SignAlg::HmacSha256,
        Some(Some("hmac-sha512")) => SignAlg::HmacSha512,
        Some(Some("rsa-sha256")) => SignAlg::RsaSha256,
        Some(Some("rsa-sha512")) => SignAlg::RsaSha512,
        Some(Some("rsa-pss-sha256")) => SignAlg::RsaPssSha256,
        Some(Some("ecdsa-p256-sha256")) => SignAlg::EcdsaP256Sha256,
        Some(Some("ed25519")) => SignAlg::Ed25519,
        _ => {
            return Err(format!(
                "{at}: signature_algorithm is \"hmac-sha256\" (the default), \"hmac-sha512\", \"rsa-sha256\", \"rsa-sha512\", \"rsa-pss-sha256\", \"ecdsa-p256-sha256\" or \"ed25519\""
            ))
        }
    };
    let signature = Signature {
        header: header_of(at, t, "signature_header")?,
        base64: match t.get("signature_encoding").map(|v| v.as_str()) {
            None | Some(Some("hex")) => false,
            Some(Some("base64")) => true,
            _ => {
                return Err(format!(
                    "{at}: signature_encoding is \"hex\" (the default) or \"base64\""
                ))
            }
        },
        prefix: match t.get("signature_prefix") {
            None => String::new(),
            Some(v) => v
                .as_str()
                .filter(|p| p.len() <= 40 && !p.chars().any(|c| c.is_control()))
                .ok_or(format!(
                    "{at}: signature_prefix is short text (\"sha256=\")"
                ))?
                .to_string(),
        },
        timestamp_header: header_of(at, t, "signature_timestamp_header")?,
        signed: text_of(at, t, "signature_signed", "a template of what is signed (\"{timestamp}{method}{path}{body}\")")?,
        algorithm,
        timestamp_format: match t.get("signature_timestamp_format").map(|v| v.as_str()) {
            None | Some(Some("seconds")) => TimeFormat::Seconds,
            Some(Some("millis")) => TimeFormat::Millis,
            Some(Some("iso")) => TimeFormat::Iso,
            _ => {
                return Err(format!(
                    "{at}: signature_timestamp_format is \"seconds\" (the default), \"millis\" or \"iso\""
                ))
            }
        },
    };
    let said = t.keys().any(|k| k.starts_with("signature_"));
    match (&signing_secret, &signing_key) {
        (Some(_), Some(_)) => {
            return Err(format!(
                "{at}: signing_secret (an HMAC) or signing_key (a private key): one of them"
            ))
        }
        (None, None) if said => {
            return Err(format!(
                "{at}: the signature_… settings say how signing_secret signs: it is needed"
            ))
        }
        (Some(_), None) if algorithm.asymmetric() => {
            return Err(format!(
                "{at}: signature_algorithm signs with a private key: signing_key, not signing_secret"
            ))
        }
        (None, Some(_)) if !algorithm.asymmetric() => {
            return Err(format!(
                "{at}: signing_key is a private key: say its signature_algorithm (\"rsa-sha256\", \"ed25519\"…)"
            ))
        }
        _ => {}
    }
    let own = signature.base64
        || !signature.prefix.is_empty()
        || signature.timestamp_header.is_some()
        || signature.signed.is_some()
        || signing_key.is_some()
        || algorithm != SignAlg::HmacSha256
        || signature.timestamp_format != TimeFormat::Seconds;
    if signature.header.is_none() && own {
        return Err(format!(
            "{at}: a signature of your own has a signature_header (without it, TypeRule-Signature as TypeRule writes it)"
        ));
    }
    if let Some(s) = &signature.signed {
        signed_ok(at, s, signature.timestamp_header.is_some())?;
    }
    Ok((signing_secret, signing_key, signature))
}

/// The pieces of `signature_signed` are known, and a time signed is sent.
fn signed_ok(at: &str, s: &str, has_time: bool) -> Result<(), String> {
    let mut rest = s;
    while let Some(i) = rest.find('{') {
        let after = &rest[i + 1..];
        let Some(j) = after.find('}') else {
            return Err(format!("{at}: signature_signed: a `{{` without its `}}`"));
        };
        let piece = &after[..j];
        let known = OUTBOUND_SIGNED_PIECES.iter().any(|p| {
            piece == *p || (p.ends_with(':') && piece.starts_with(p) && piece.len() > p.len())
        });
        if !known {
            return Err(format!(
                "{at}: signature_signed: `{{{piece}}}` is not one of {{body}}, {{body_sha256}}, {{timestamp}}, {{method}}, {{path}}, {{query}}, {{url}}, {{header:Name}}"
            ));
        }
        if piece == "timestamp" && !has_time {
            return Err(format!(
                "{at}: signature_signed has {{timestamp}}: the receiver reads it in signature_timestamp_header"
            ));
        }
        rest = &after[j + 1..];
    }
    Ok(())
}

fn list(at: &str, t: &toml::Table, key: &str) -> Result<Option<Vec<String>>, String> {
    match t.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_array()
            .and_then(|a| {
                a.iter()
                    .map(|n| {
                        n.as_str()
                            .filter(|n| {
                                !n.is_empty() && !n.chars().any(|c| c.is_control() || c == '"')
                            })
                            .map(str::to_string)
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .filter(|l| !l.is_empty())
            .map(Some)
            .ok_or(format!("{at}: {key} is a list of names")),
    }
}

/// `request_signature`: HTTP Message Signatures (draft cavage, RFC 9421) or Soldo's fingerprint.
fn request_signature(
    m: &Manifest,
    at: &str,
    t: &toml::Table,
) -> Result<Option<RequestSignature>, String> {
    let Some(scheme) = t.get("request_signature") else {
        if let Some(k) = t.keys().find(|k| k.starts_with("request_sign")) {
            return Err(format!(
                "{at}: {k} says how request_signature signs: it is needed (\"cavage\", \"rfc9421\" or \"soldo\")"
            ));
        }
        return Ok(None);
    };
    let scheme = match scheme.as_str() {
        Some("cavage") => Scheme::Cavage,
        Some("rfc9421") => Scheme::Rfc9421,
        Some("soldo") => Scheme::Soldo,
        _ => {
            return Err(format!(
                "{at}: request_signature is \"cavage\" (draft-cavage-http-signatures-12), \"rfc9421\" or \"soldo\""
            ))
        }
    };
    let key = need(
        at,
        "request_signature",
        "request_signing_key (the private key, PEM, a secret variable)",
        opt_secret(m, at, t, "request_signing_key")?,
    )?;
    let only = |k: &str, s: Scheme, name: &str| -> Result<(), String> {
        if t.contains_key(k) && scheme != s {
            return Err(format!("{at}: {k} is for request_signature = \"{name}\""));
        }
        Ok(())
    };
    only("request_signed_headers", Scheme::Cavage, "cavage")?;
    only("request_signature_header", Scheme::Cavage, "cavage")?;
    only("request_signed_components", Scheme::Rfc9421, "rfc9421")?;
    only("request_signing_token", Scheme::Soldo, "soldo")?;
    only("request_signed_fields", Scheme::Soldo, "soldo")?;
    let (algorithms, default): (&[&str], &str) = match scheme {
        Scheme::Cavage => (
            &[
                "rsa-sha256",
                "rsa-sha512",
                "hmac-sha256",
                "ecdsa-sha256",
                "ed25519",
                "hs2019",
                "SHA-256",
                "SHA-512",
            ],
            "rsa-sha256",
        ),
        Scheme::Rfc9421 => (
            &[
                "ed25519",
                "rsa-pss-sha512",
                "rsa-v1_5-sha256",
                "hmac-sha256",
                "ecdsa-p256-sha256",
            ],
            "ed25519",
        ),
        Scheme::Soldo => (&["rsa-sha512"], "rsa-sha512"),
    };
    let algorithm = match t.get("request_signing_algorithm") {
        None => default.to_string(),
        Some(v) => v
            .as_str()
            .filter(|a| algorithms.contains(a))
            .ok_or(format!(
                "{at}: request_signing_algorithm is one of {}",
                algorithms.join(", ")
            ))?
            .to_string(),
    };
    let signed = match scheme {
        Scheme::Cavage => list(at, t, "request_signed_headers")?
            .unwrap_or_else(|| {
                ["(request-target)", "host", "date", "digest"]
                    .map(str::to_string)
                    .to_vec()
            })
            .into_iter()
            .map(|h| h.to_ascii_lowercase())
            .collect(),
        Scheme::Rfc9421 => {
            let c = list(at, t, "request_signed_components")?.unwrap_or_else(|| {
                ["@method", "@authority", "@path", "content-digest"]
                    .map(str::to_string)
                    .to_vec()
            });
            for x in &c {
                let ok = match x.strip_prefix('@') {
                    Some(d) => [
                        "method",
                        "target-uri",
                        "authority",
                        "scheme",
                        "request-target",
                        "path",
                        "query",
                    ]
                    .contains(&d),
                    None => header_ok(x),
                };
                if !ok {
                    return Err(format!(
                        "{at}: request_signed_components: `{x}` is a header or one of @method, @target-uri, @authority, @scheme, @request-target, @path, @query"
                    ));
                }
            }
            c.into_iter().map(|h| h.to_ascii_lowercase()).collect()
        }
        Scheme::Soldo => Vec::new(),
    };
    let header = match t.get("request_signature_header").map(|v| v.as_str()) {
        None | Some(Some("Signature")) => "Signature".to_string(),
        Some(Some("Authorization")) => "Authorization".to_string(),
        _ => {
            return Err(format!(
                "{at}: request_signature_header is \"Signature\" (the default) or \"Authorization\" (`Authorization: Signature …`)"
            ))
        }
    };
    let certificate = opt_setting(m, at, t, "request_signing_certificate")?;
    let certificate_header = header_of(at, t, "request_signing_certificate_header")?
        .unwrap_or_else(|| "TPP-Signature-Certificate".to_string());
    if certificate.is_none() && t.contains_key("request_signing_certificate_header") {
        return Err(format!(
            "{at}: request_signing_certificate_header names where request_signing_certificate goes: it is needed"
        ));
    }
    let mut fields = Vec::new();
    if let Some(f) = t.get("request_signed_fields") {
        let f = f.as_table().ok_or(format!(
            "{at}: request_signed_fields is a table of requests and their fields (`{{ \"POST /wallets/internal\" = [\"amount\", \"currency\"] }}`)"
        ))?;
        for (k, v) in f {
            let (method, path) = k
                .split_once(' ')
                .filter(|(meth, p)| {
                    ["GET", "POST", "PUT", "PATCH", "DELETE"].contains(meth) && p.starts_with('/')
                })
                .ok_or(format!(
                    "{at}: request_signed_fields: `{k}` is a method and a path (`POST /wallets/{{id}}/transfer`)"
                ))?;
            let names = v
                .as_array()
                .and_then(|a| {
                    a.iter()
                        .map(|n| n.as_str().filter(|n| !n.is_empty()).map(str::to_string))
                        .collect::<Option<Vec<_>>>()
                })
                .ok_or(format!(
                    "{at}: request_signed_fields: {k} is a list of names"
                ))?;
            fields.push((method.to_string(), path.to_string(), names));
        }
    }
    let token = opt_secret(m, at, t, "request_signing_token")?;
    if scheme == Scheme::Soldo && token.is_none() {
        return Err(format!(
            "{at}: Soldo's fingerprint needs request_signing_token (the fingerprint token, a secret variable)"
        ));
    }
    Ok(Some(RequestSignature {
        scheme,
        key,
        key_id: opt_setting(m, at, t, "request_signing_key_id")?,
        algorithm,
        signed,
        header,
        certificate,
        certificate_header,
        token,
        fields,
    }))
}

impl Connection {
    /// The variables of an HTTP connection's credentials, signatures and headers.
    pub(super) fn http_vars<'a>(kind: &'a ConnectionKind, out: &mut Vec<&'a str>) {
        let ConnectionKind::Http {
            url,
            auth,
            signing_secret,
            signing_key,
            request_signature,
            client_certificate,
            server_ca,
            headers,
            requests,
            ..
        } = kind
        else {
            return;
        };
        let mut s: Vec<&Setting> = vec![url];
        s.extend(requests.body.iter().map(|(_, v)| v));
        s.extend(requests.query.iter().map(|(_, v)| v));
        s.extend(requests.appsecret_proof.iter());
        s.extend(requests.soap_user.iter());
        s.extend(requests.soap_password.iter());
        s.extend(requests.sca_key.iter());
        match auth {
            HttpAuth::None => {}
            HttpAuth::Bearer(v) => s.push(v),
            HttpAuth::ApiKey { key, .. } => s.push(key),
            HttpAuth::Basic { user, password } => s.extend([user, password]),
            HttpAuth::OAuth2(o) => {
                s.push(&o.token_url);
                s.extend(o.client_id.iter());
                s.extend(o.client_secret.iter());
                if let Grant::Password { username, password } = &o.grant {
                    s.extend([username, password]);
                }
                if let Some(a) = &o.assertion {
                    s.push(&a.key);
                    for x in [
                        &a.issuer,
                        &a.subject,
                        &a.audience,
                        &a.key_id,
                        &a.certificate,
                    ] {
                        s.extend(x.iter());
                    }
                }
                extras_vars(&o.extras, &mut s);
            }
            HttpAuth::Consent(c) => {
                c.vars(out);
                extras_vars(&c.extras, &mut s);
            }
            HttpAuth::Login(l) => {
                s.push(&l.url);
                for x in [&l.body, &l.user, &l.password] {
                    s.extend(x.iter());
                }
            }
            HttpAuth::OAuth1(o) => {
                s.extend([&o.consumer_key, &o.consumer_secret]);
                s.extend(o.token.iter());
                s.extend(o.token_secret.iter());
            }
            HttpAuth::Aws(a) => {
                s.extend([
                    &a.region,
                    &a.service,
                    &a.access_key_id,
                    &a.secret_access_key,
                ]);
                s.extend(a.session_token.iter());
            }
            HttpAuth::AzureSas(a) => {
                s.extend([&a.key_name, &a.key]);
                s.extend(a.resource.iter());
            }
        }
        s.extend(signing_secret.iter());
        s.extend(signing_key.iter());
        if let Some(r) = request_signature {
            s.push(&r.key);
            for x in [&r.key_id, &r.certificate, &r.token] {
                s.extend(x.iter());
            }
        }
        s.extend(headers.iter().map(|(_, v)| v));
        for x in s {
            out.extend(x.vars());
        }
        out.extend(client_certificate.iter().map(String::as_str));
        out.extend(server_ca.iter().map(String::as_str));
    }
}

fn extras_vars<'a>(x: &'a TokenExtras, s: &mut Vec<&'a Setting>) {
    s.extend(x.params.iter().map(|(_, v)| v));
    if let Some(u) = &x.userinfo {
        s.push(&u.url);
    }
}

/// The `{oauth2.<name>}` of a connection's url and headers are values its sign-in (`auth`)
/// brings.
fn sign_in_values_ok(
    at: &str,
    auth: &HttpAuth,
    url: &Setting,
    headers: &[(String, Setting)],
) -> Result<(), String> {
    let names: Vec<&str> = match auth {
        HttpAuth::OAuth2(o) => o.extras.names(),
        HttpAuth::Consent(c) => c.extras.names(),
        _ => Vec::new(),
    };
    let mut texts = vec![("url", setting_text(url))];
    texts.extend(
        headers
            .iter()
            .map(|(k, v)| ("headers", format!("{k}{}", setting_text(v)))),
    );
    for (key, text) in texts {
        for p in oauth2_placeholders(&text) {
            if !names.contains(&p) {
                return Err(format!(
                    "{at}: {key} uses {{oauth2.{p}}}: a value kept with the token, oauth2_values or oauth2_userinfo_values names it"
                ));
            }
        }
    }
    Ok(())
}

/// The connections that sign in as another (`auth_from`): it is an HTTP connection with a
/// sign-in of its own, and the values of that sign-in are those their url and headers use.
pub(super) fn shared_sign_ins(m: &Manifest) -> Result<(), String> {
    for c in &m.connections {
        let ConnectionKind::Http {
            url,
            headers,
            requests,
            ..
        } = &c.kind
        else {
            continue;
        };
        let Some(from) = &requests.auth_from else {
            continue;
        };
        let at = format!("typerule.toml, [connections.{}]", c.name);
        let other = m.connection(from).filter(|o| o.name != c.name);
        let Some(ConnectionKind::Http {
            auth,
            requests: theirs,
            ..
        }) = other.map(|o| &o.kind)
        else {
            return Err(format!(
                "{at}: auth_from = \"{from}\": no other HTTP connection of that name"
            ));
        };
        if *auth == HttpAuth::None || theirs.auth_from.is_some() {
            return Err(format!(
                "{at}: auth_from = \"{from}\": that connection has no sign-in of its own to share"
            ));
        }
        sign_in_values_ok(&at, auth, url, headers)?;
    }
    Ok(())
}
