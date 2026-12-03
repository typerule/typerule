//! What proves who sends a request of an HTTP connection, added as it goes out: the
//! connection's credential (a token asked of a token url or got by logging in, kept until a
//! minute before it expires and asked again once when refused with 401; OAuth 1.0a, AWS and
//! Azure signatures made for each request; a key in the query), the values a sign-in brought
//! (`{oauth2.instance_url}` in the url and the headers), and the signatures of the request.
//! Every request of a connection goes through [`send`]: an outbound's, a pull's, an agent's.

use super::keys;
use super::signing::{self, Aws, OAuth1, Req, ReqSig, Sas};
use super::{addresses, host_of, read_up_to, root_cause, Failure};
use serde_json::{json, Value as J};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use typerule_sema::manifest::{
    Assertion, ClientAuth, ConnectionKind, Grant, HttpAuth, JwtAlg, Manifest, Piece, Setting,
    Signature, TokenExtras,
};

/// What proves who sends a request, beyond the headers written once: a token (asked of a token
/// url, got by logging in, kept for a consent), a signature made for each request, the client's
/// certificate (mutual TLS), the authority its server's certificate is signed by.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Credentials {
    pub oauth: Option<OAuth>,
    /// the client's certificate and private key, PEM
    pub identity: Option<String>,
    /// a private authority, PEM: then the only one trusted
    pub ca: Option<String>,
    /// the secret (or the private key) and how the signature is written
    pub sign: Option<(String, Signature)>,
    /// OAuth2 with a user's consent: the tokens kept for the connection (`crate::oauth`)
    pub consent: Option<Box<crate::oauth::Use>>,
    /// the header a token goes in and what precedes it; none: `Authorization: Bearer …`
    pub token_at: Option<(String, String)>,
    pub login: Option<Login>,
    /// what is made for each request: a key in the query, OAuth 1.0a, AWS, Azure
    pub each: Option<Each>,
    pub request: Option<Box<ReqSig>>,
    /// `insecure = true`: a url from a sign-in's values may be `http://`
    pub plain: bool,
    /// what is added as each request goes out: credentials in the body or the query, an id,
    /// Meta's proof, a WS-Security header
    pub added: Option<Box<Added>>,
}

/// What a connection adds to each request as it goes out (never in a plan, a capture or the
/// log): its `body_credentials`, `query_credentials`, `request_id_header`,
/// `oauth2_appsecret_proof`, `soap_user` and `soap_password`.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Added {
    pub body: Vec<(String, String)>,
    pub query: Vec<(String, String)>,
    pub request_id: Option<String>,
    pub appsecret: Option<String>,
    /// the user, the password, whether it is digested
    pub soap: Option<(String, String, bool)>,
    /// Wise's strong authentication: the private key (PEM) that signs a one-time token
    pub sca_key: Option<String>,
}

impl std::fmt::Debug for Credentials {
    /// Which proofs it has, never their values.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("oauth", &self.oauth.is_some())
            .field("consent", &self.consent.is_some())
            .field("login", &self.login.is_some())
            .field("each", &self.each.is_some())
            .field("sign", &self.sign.is_some())
            .field("request", &self.request.is_some())
            .field("identity", &self.identity.is_some())
            .field("added", &self.added.is_some())
            .finish_non_exhaustive()
    }
}

/// What is made for each request.
#[derive(Clone, PartialEq, Eq)]
pub enum Each {
    /// the key as a query parameter
    Query(String, String),
    OAuth1(OAuth1),
    Aws(Aws),
    Sas(Sas),
}

/// A token of OAuth2 asked by the server itself, as a connection says it.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct OAuth {
    pub token_url: String,
    pub client_id: String,
    pub client_secret: String,
    pub scope: Option<String>,
    pub in_body: bool,
    /// the grant's own fields (`username`, `password`); none: client credentials
    pub grant: Vec<(String, String)>,
    /// the JWT bearer grant: an assertion is the grant
    pub jwt_grant: bool,
    /// the client proves itself with a signed JWT
    pub jwt_client: bool,
    pub assertion: Option<Jwt>,
    pub extra: crate::oauth::Extra,
}

impl std::fmt::Debug for OAuth {
    /// Where the token is asked, never the secrets it is asked with.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuth")
            .field("token_url", &self.token_url)
            .field("client_id", &self.client_id)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

/// The key and the claims of a JWT made for the token url.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Jwt {
    pub key: String,
    pub alg: JwtAlg,
    pub issuer: Option<String>,
    pub subject: Option<String>,
    pub audience: Option<String>,
    pub key_id: Option<String>,
    pub certificate: Option<String>,
}

impl std::fmt::Debug for Jwt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Jwt").finish_non_exhaustive()
    }
}

/// A login that returns a token, with its values.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Login {
    pub url: String,
    pub method: String,
    pub body: Option<String>,
    pub form: bool,
    pub basic: Option<(String, String)>,
    pub token: String,
    pub expires: Option<String>,
    pub lasts_s: u64,
}

/// The base url, the headers written once (the connection's and a credential that does not
/// change), the credentials and the timeout of an HTTP connection.
pub type Parts = (String, Vec<(String, String)>, Credentials, Duration);

/// A template's value, each variable's value escaped as `escape` says.
fn escaped(
    s: &Setting,
    value: &dyn Fn(&str) -> Result<String, String>,
    escape: &dyn Fn(&str) -> String,
) -> Result<String, String> {
    match s {
        Setting::Template(pieces) => {
            let mut out = String::new();
            for p in pieces {
                match p {
                    Piece::Text(t) => out.push_str(t),
                    Piece::Var(v) => out.push_str(&escape(&value(v)?)),
                }
            }
            Ok(out)
        }
        other => other.resolve(value),
    }
}

/// The parts of an HTTP connection, with the values where the app runs.
pub(super) fn http_parts(
    manifest: &Manifest,
    env: &BTreeMap<String, String>,
    connection: &str,
) -> Result<Parts, String> {
    let value = |name: &str| -> Result<String, String> {
        manifest
            .value(env, name)
            .map(|s| s.to_string())
            .ok_or_else(|| format!("the variable {name} is not set where the app runs"))
    };
    let setting = |s: &Setting| -> Result<String, String> { s.resolve(value) };
    let opt = |s: &Option<Setting>| -> Result<Option<String>, String> {
        s.as_ref().map(setting).transpose()
    };
    let conn = manifest
        .connection(connection)
        .ok_or_else(|| format!("typerule.toml has no connection `{connection}`"))?;
    let ConnectionKind::Http {
        url,
        auth,
        signing_secret,
        signing_key,
        signature,
        request_signature,
        client_certificate,
        server_ca,
        timeout_s,
        insecure,
        headers: fixed,
        requests,
        ..
    } = &conn.kind
    else {
        return Err(format!("`{connection}` is not an HTTP connection"));
    };
    let base = setting(url)?.trim_end_matches('/').to_string();
    // the connection's own (`headers = { "Stripe-Version" = … }`), then its authentication
    let mut headers = Vec::new();
    for (k, v) in fixed {
        headers.push((k.clone(), setting(v)?));
    }
    let mut creds = Credentials {
        plain: *insecure,
        ..Default::default()
    };
    let extra = |x: &TokenExtras| extra_of(x, &setting);
    match auth {
        HttpAuth::None => {}
        HttpAuth::Bearer(v) => {
            headers.push(("Authorization".into(), format!("Bearer {}", setting(v)?)))
        }
        HttpAuth::ApiKey {
            header,
            prefix,
            query,
            key,
        } => match query {
            Some(q) => creds.each = Some(Each::Query(q.clone(), setting(key)?)),
            None => headers.push((header.clone(), format!("{prefix}{}", setting(key)?))),
        },
        HttpAuth::Basic { user, password } => {
            use base64::Engine;
            let token = base64::engine::general_purpose::STANDARD.encode(format!(
                "{}:{}",
                setting(user)?,
                setting(password)?
            ));
            headers.push(("Authorization".into(), format!("Basic {token}")));
        }
        HttpAuth::OAuth2(o) => {
            let token_url = setting(&o.token_url)?;
            let assertion = match &o.assertion {
                None => None,
                Some(a) => Some(jwt_of(a, &setting, &opt)?),
            };
            let grant = match &o.grant {
                Grant::Password { username, password } => vec![
                    ("username".to_string(), setting(username)?),
                    ("password".to_string(), setting(password)?),
                ],
                _ => Vec::new(),
            };
            creds.token_at = token_at(&o.extras.header, &o.extras.prefix);
            creds.oauth = Some(OAuth {
                token_url,
                client_id: opt(&o.client_id)?.unwrap_or_default(), // fallback: a JWT grant without a client
                client_secret: opt(&o.client_secret)?.unwrap_or_default(), // fallback: proved by a JWT, or no client
                scope: o.scope.clone(),
                in_body: o.client_auth == ClientAuth::Body,
                jwt_grant: o.grant == Grant::JwtBearer,
                jwt_client: o.client_auth == ClientAuth::PrivateKeyJwt,
                grant,
                assertion,
                extra: extra(&o.extras)?,
            });
        }
        HttpAuth::Consent(c) => {
            creds.token_at = token_at(&c.extras.header, &c.extras.prefix);
            // the tokens themselves are the engine's to add (`Engine::fill_consent`); a client
            // not set here is no error yet: the host may give the tokens (`Held::tokens`)
            let (token_url, client_id, client_secret) = (
                setting(&c.token_url),
                setting(&c.client_id),
                setting(&c.client_secret),
            );
            let problem = [&token_url, &client_id, &client_secret]
                .iter()
                .find_map(|r| r.as_ref().err().cloned());
            creds.consent = Some(Box::new(crate::oauth::Use {
                key: String::new(),
                connection: connection.to_string(),
                token_url: token_url.unwrap_or_default(), // fallback: said by `problem`
                client_id: client_id.unwrap_or_default(), // fallback: said by `problem`
                client_secret: client_secret.unwrap_or_default(), // fallback: said by `problem`
                in_body: c.in_body,
                extra: extra(&c.extras)?,
                stored: None,
                problem,
                source: None,
            }))
        }
        HttpAuth::Login(l) => {
            let body = match &l.body {
                None => None,
                Some(b) if l.form => Some(escaped(b, &value, &|v| signing::enc(v))?),
                Some(b) => Some(escaped(b, &value, &|v| {
                    let q = J::String(v.to_string()).to_string();
                    q[1..q.len() - 1].to_string()
                })?),
            };
            creds.token_at = Some((l.header.clone(), l.prefix.clone()));
            creds.login = Some(Login {
                url: setting(&l.url)?,
                method: l.method.clone(),
                body,
                form: l.form,
                basic: match (&l.user, &l.password) {
                    (Some(u), Some(p)) => Some((setting(u)?, setting(p)?)),
                    _ => None,
                },
                token: l.token.clone(),
                expires: l.expires.clone(),
                lasts_s: l.lasts_s,
            });
        }
        HttpAuth::OAuth1(o) => {
            creds.each = Some(Each::OAuth1(OAuth1 {
                consumer_key: setting(&o.consumer_key)?,
                consumer_secret: setting(&o.consumer_secret)?,
                token: opt(&o.token)?,
                token_secret: opt(&o.token_secret)?,
                method: o.method,
            }))
        }
        HttpAuth::Aws(a) => {
            creds.each = Some(Each::Aws(Aws {
                region: setting(&a.region)?,
                service: setting(&a.service)?,
                access_key_id: setting(&a.access_key_id)?,
                secret_access_key: setting(&a.secret_access_key)?,
                session_token: opt(&a.session_token)?,
            }))
        }
        HttpAuth::AzureSas(a) => {
            creds.each = Some(Each::Sas(Sas {
                key_name: setting(&a.key_name)?,
                key: setting(&a.key)?,
                resource: match &a.resource {
                    Some(r) => setting(r)?,
                    None => base.clone(),
                },
                lasts_s: a.lasts_s,
            }))
        }
    }
    match (signing_secret, signing_key) {
        (Some(s), _) | (None, Some(s)) => creds.sign = Some((setting(s)?, signature.clone())),
        (None, None) => {}
    }
    if let Some(r) = request_signature {
        creds.request = Some(Box::new(ReqSig {
            scheme: r.scheme,
            key: setting(&r.key)?,
            key_id: opt(&r.key_id)?,
            algorithm: r.algorithm.clone(),
            signed: r.signed.clone(),
            header: r.header.clone(),
            certificate: match &r.certificate {
                Some(c) => Some((setting(c)?, r.certificate_header.clone())),
                None => None,
            },
            token: opt(&r.token)?,
            fields: r.fields.clone(),
        }));
    }
    creds.identity = client_certificate.as_deref().map(value).transpose()?;
    creds.ca = server_ca.as_deref().map(value).transpose()?;
    let pairs = |l: &[(String, Setting)]| -> Result<Vec<(String, String)>, String> {
        l.iter()
            .map(|(k, v)| Ok((k.clone(), setting(v)?)))
            .collect()
    };
    let added = Added {
        body: pairs(&requests.body)?,
        query: pairs(&requests.query)?,
        request_id: requests.request_id.clone(),
        appsecret: opt(&requests.appsecret_proof)?,
        soap: match (&requests.soap_user, &requests.soap_password) {
            (Some(u), Some(p)) => Some((setting(u)?, setting(p)?, requests.soap_digest)),
            _ => None,
        },
        sca_key: opt(&requests.sca_key)?,
    };
    if added != Added::default() {
        creds.added = Some(Box::new(added));
    }
    // another connection's sign-in (`auth_from`): its credential's headers (not its own
    // others), its tokens, its consent, what it makes for each request
    if let Some(from) = &requests.auth_from {
        let fixed = match manifest.connection(from).map(|c| &c.kind) {
            Some(ConnectionKind::Http { headers, .. }) => headers.len(),
            _ => {
                return Err(format!(
                    "`{connection}` signs in as `{from}`, which is not an HTTP connection"
                ))
            }
        };
        let (their_base, theirs, c, _) = http_parts(manifest, env, from)?;
        headers.extend(theirs.into_iter().skip(fixed));
        creds.oauth = c.oauth;
        creds.consent = c.consent;
        creds.login = c.login;
        creds.token_at = c.token_at;
        // a signature of a resource not named is of the url of the connection it signs for
        creds.each = match c.each {
            Some(Each::Sas(mut sas)) if sas.resource == their_base => {
                sas.resource = base.clone();
                Some(Each::Sas(sas))
            }
            e => e,
        };
        if creds.added.is_none() {
            creds.added = c.added;
        }
    }
    Ok((base, headers, creds, Duration::from_secs(*timeout_s)))
}

/// The header a token goes in and its prefix, as a connection says them; none: a bearer.
fn token_at(header: &Option<String>, prefix: &Option<String>) -> Option<(String, String)> {
    match (header, prefix) {
        (None, None) => None,
        (h, p) => {
            let h = h.clone().unwrap_or_else(|| "Authorization".into());
            let p = p.clone().unwrap_or_else(|| {
                if h.eq_ignore_ascii_case("authorization") {
                    "Bearer ".into()
                } else {
                    String::new()
                }
            });
            Some((h, p))
        }
    }
}

/// What a connection asks of its provider besides the tokens, with its values.
pub(crate) fn extra_of(
    x: &TokenExtras,
    setting: &SettingFn,
) -> Result<crate::oauth::Extra, String> {
    Ok(crate::oauth::Extra {
        params: x
            .params
            .iter()
            .map(|(k, v)| Ok((k.clone(), setting(v)?)))
            .collect::<Result<_, String>>()?,
        values: x.values.clone(),
        userinfo: match &x.userinfo {
            None => None,
            Some(u) => Some((setting(&u.url)?, u.values.clone())),
        },
        token_at: token_at(&x.header, &x.prefix),
        callback: x.callback.clone(),
    })
}

type SettingFn<'a> = dyn Fn(&Setting) -> Result<String, String> + 'a;
type OptFn<'a> = dyn Fn(&Option<Setting>) -> Result<Option<String>, String> + 'a;

fn jwt_of(a: &Assertion, setting: &SettingFn, opt: &OptFn) -> Result<Jwt, String> {
    Ok(Jwt {
        key: setting(&a.key)?,
        alg: a.algorithm,
        issuer: opt(&a.issuer)?,
        subject: opt(&a.subject)?,
        audience: opt(&a.audience)?,
        key_id: opt(&a.key_id)?,
        certificate: opt(&a.certificate)?,
    })
}

// ---- tokens ---------------------------------------------------------------------------------

/// A token kept: its text, until when it is used, the values that came with it.
type Kept = (String, Instant, BTreeMap<String, String>);

fn grants() -> &'static Mutex<HashMap<OAuth, Kept>> {
    static T: OnceLock<Mutex<HashMap<OAuth, Kept>>> = OnceLock::new();
    T.get_or_init(Default::default)
}

fn logins() -> &'static Mutex<HashMap<Login, Kept>> {
    static T: OnceLock<Mutex<HashMap<Login, Kept>>> = OnceLock::new();
    T.get_or_init(Default::default)
}

/// One request for a token at a time per connection: the others wait and take it.
fn lock_of(key: String) -> Arc<tokio::sync::Mutex<()>> {
    static L: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    L.get_or_init(Default::default)
        .lock()
        .unwrap()
        .entry(key)
        .or_default()
        .clone()
}

fn lock_key<T: std::hash::Hash>(t: &T) -> String {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    t.hash(&mut h);
    format!("{:x}", h.finish())
}

pub(super) fn forget_token(o: &OAuth) {
    grants().lock().unwrap().remove(o);
}

fn fresh<K: std::hash::Hash + Eq>(m: &Mutex<HashMap<K, Kept>>, k: &K) -> Option<Kept> {
    m.lock()
        .unwrap()
        .get(k)
        .filter(|(_, until, _)| *until > Instant::now())
        .cloned()
}

/// Until when a token that lasts `secs` is used: a minute before it expires.
fn until(secs: u64) -> Instant {
    Instant::now() + Duration::from_secs(secs.saturating_sub(60).max(30))
}

/// The host of a url, an address written as such checked when only public ones are reached.
async fn parsed(url: &str, what: &str, public_only: bool) -> Result<reqwest::Url, Failure> {
    let parsed =
        reqwest::Url::parse(url).map_err(|e| Failure::Waiting(format!("{what} {url}: {e}")))?;
    if public_only {
        if let Some(host) = parsed.host_str() {
            if host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::IpAddr>()
                .is_ok()
            {
                addresses(host, 0, true).await.map_err(Failure::Never)?;
            }
        }
    }
    Ok(parsed)
}

/// A JWT for the token url: the grant's assertion (`client`: false) or the client's.
fn assertion(o: &OAuth, client: bool) -> Result<String, Failure> {
    let a = o
        .assertion
        .as_ref()
        .ok_or_else(|| Failure::Waiting("a signed JWT needs oauth2_assertion_key".to_string()))?;
    let now = chrono::Utc::now().timestamp();
    let iss = a.issuer.clone().unwrap_or_else(|| o.client_id.clone());
    let mut claims = json!({
        "iss": iss,
        "aud": a.audience.clone().unwrap_or_else(|| o.token_url.clone()),
        "iat": now,
        "exp": now + if client { 300 } else { 3600 },
        "jti": keys::uuid4(),
    });
    if client {
        claims["sub"] = J::String(o.client_id.clone());
    } else {
        if let Some(s) = &a.subject {
            claims["sub"] = J::String(s.clone());
        }
        // Google's and DocuSign's JWT grant read the scope in the assertion
        if let Some(s) = &o.scope {
            claims["scope"] = J::String(s.clone());
        }
    }
    keys::jwt(
        a.alg,
        &a.key,
        a.key_id.as_deref(),
        a.certificate.as_deref(),
        &claims,
    )
    .map_err(Failure::Waiting)
}

/// A token of OAuth2 the server asks itself: the one kept while it holds, else one asked of the
/// token url (client credentials, password, JWT bearer), with the values that come with it.
pub(super) async fn token(
    client: &reqwest::Client,
    o: &OAuth,
    public_only: bool,
    timeout: Duration,
) -> Result<(String, BTreeMap<String, String>), Failure> {
    if let Some((t, _, v)) = fresh(grants(), o) {
        return Ok((t, v));
    }
    let lock = lock_of(format!("oauth:{}", lock_key(o)));
    let _g = lock.lock().await;
    if let Some((t, _, v)) = fresh(grants(), o) {
        return Ok((t, v));
    }
    let url = parsed(&o.token_url, "oauth2_token_url", public_only).await?;
    let enc = signing::enc;
    let mut form = vec![];
    if o.jwt_grant {
        form.push("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer".to_string());
        form.push(format!("assertion={}", enc(&assertion(o, false)?)));
    } else if o.grant.is_empty() {
        form.push("grant_type=client_credentials".to_string());
    } else {
        form.push("grant_type=password".to_string());
        form.extend(o.grant.iter().map(|(k, v)| format!("{k}={}", enc(v))));
    }
    if let (Some(s), false) = (&o.scope, o.jwt_grant) {
        form.push(format!("scope={}", enc(s)));
    }
    form.extend(
        o.extra
            .params
            .iter()
            .map(|(k, v)| format!("{k}={}", enc(v))),
    );
    let mut req = client
        .post(url)
        .timeout(timeout)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .header("User-Agent", "TypeRule");
    if o.jwt_client {
        form.push(format!("client_id={}", enc(&o.client_id)));
        form.push(
            "client_assertion_type=urn%3Aietf%3Aparams%3Aoauth%3Aclient-assertion-type%3Ajwt-bearer"
                .to_string(),
        );
        form.push(format!("client_assertion={}", enc(&assertion(o, true)?)));
    } else if o.client_id.is_empty() {
        // a JWT grant with no client: the assertion is all
    } else if o.in_body {
        form.push(format!("client_id={}", enc(&o.client_id)));
        form.push(format!("client_secret={}", enc(&o.client_secret)));
    } else {
        use base64::Engine;
        let b = base64::engine::general_purpose::STANDARD.encode(format!(
            "{}:{}",
            enc(&o.client_id),
            enc(&o.client_secret)
        ));
        req = req.header("Authorization", format!("Basic {b}"));
    }
    let host = host_of(&o.token_url);
    let resp = req.body(form.join("&")).send().await.map_err(|e| {
        Failure::Again(format!(
            "the token of {host}: {}",
            root_cause(&e.without_url())
        ))
    })?;
    let status = resp.status();
    let text = read_up_to(resp, 64 << 10).await;
    let j: J = serde_json::from_str(&text).unwrap_or(J::Null); // fallback: not JSON, said below
    if !status.is_success() {
        // the provider's error code and description, never the body (it may echo a secret)
        let code = j["error"].as_str().unwrap_or("");
        let what: String = j["error_description"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(200)
            .collect();
        let said = [code, what.as_str()]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(": ");
        return Err(Failure::Again(format!(
            "{host} refused the token ({}){}",
            status.as_u16(),
            if said.is_empty() {
                String::new()
            } else {
                format!(": {said}")
            }
        )));
    }
    let t = j["access_token"]
        .as_str()
        .filter(|t| !t.is_empty())
        .ok_or_else(|| Failure::Again(format!("{host} answered the token with no access_token")))?
        .to_string();
    let lasts = j["expires_in"]
        .as_u64()
        .or_else(|| j["expires_in"].as_str().and_then(|s| s.parse().ok())) // fallback: not a number, an hour below
        .unwrap_or(3600);
    let mut tokens = crate::oauth::Tokens {
        access_token: t.clone(),
        refresh_token: None,
        expires_at: None,
        scope: None,
        values: crate::oauth::values_of(&j, &o.extra.values),
    };
    crate::oauth::userinfo(&o.extra, &mut tokens, client, public_only, timeout).await;
    grants()
        .lock()
        .unwrap()
        .insert(o.clone(), (t.clone(), until(lasts), tokens.values.clone()));
    Ok((t, tokens.values))
}

/// When a login's token expires, as its answer says: seconds to live, or a time (unix seconds
/// or milliseconds, or a date and time).
fn lasts_of(v: &str) -> Option<u64> {
    let now = chrono::Utc::now().timestamp();
    let at = match v.trim().parse::<f64>() {
        Ok(n) if n > 1e12 => (n / 1000.0) as i64,
        Ok(n) if n > 1e9 => n as i64,
        Ok(n) => return Some(n.max(0.0) as u64),
        Err(_) => chrono::DateTime::parse_from_rfc3339(v.trim())
            .map(|d| d.timestamp())
            .or_else(|_| {
                chrono::NaiveDateTime::parse_from_str(v.trim(), "%Y-%m-%dT%H:%M:%S%.f")
                    .map(|d| d.and_utc().timestamp())
            })
            .ok()?, // fallback: not a time, login_lasts
    };
    Some((at - now).max(0) as u64)
}

pub(super) fn forget_login(l: &Login) {
    logins().lock().unwrap().remove(l);
}

/// A token got by logging in: the one kept while it holds, else a login.
pub(super) async fn login(
    client: &reqwest::Client,
    l: &Login,
    public_only: bool,
    timeout: Duration,
) -> Result<String, Failure> {
    if let Some((t, _, _)) = fresh(logins(), l) {
        return Ok(t);
    }
    let lock = lock_of(format!("login:{}", lock_key(l)));
    let _g = lock.lock().await;
    if let Some((t, _, _)) = fresh(logins(), l) {
        return Ok(t);
    }
    let url = parsed(&l.url, "login_url", public_only).await?;
    let method = reqwest::Method::from_bytes(l.method.as_bytes()).unwrap_or(reqwest::Method::POST);
    let mut req = client
        .request(method, url)
        .timeout(timeout)
        .header("Accept", "application/json")
        .header("User-Agent", "TypeRule");
    if let Some(b) = &l.body {
        req = req
            .header(
                "Content-Type",
                if l.form {
                    "application/x-www-form-urlencoded"
                } else {
                    "application/json"
                },
            )
            .body(b.clone());
    }
    if let Some((u, p)) = &l.basic {
        req = req.basic_auth(u, Some(p));
    }
    let host = host_of(&l.url);
    let resp = req.send().await.map_err(|e| {
        Failure::Again(format!(
            "the login to {host}: {}",
            root_cause(&e.without_url())
        ))
    })?;
    let status = resp.status();
    let text = read_up_to(resp, 64 << 10).await;
    // never the answer: it may echo the credentials
    if !status.is_success() {
        return Err(Failure::Again(format!(
            "{host} refused the login ({})",
            status.as_u16()
        )));
    }
    let j: J = serde_json::from_str(&text).unwrap_or(J::Null); // fallback: not JSON, said below
                                                               // an answer that is the token itself, as a JSON string (Magento's)
    let t = match &j {
        J::String(t) => Some(t.clone()),
        _ => crate::oauth::at_path(&j, &l.token),
    }
    .filter(|t| !t.is_empty())
    .ok_or_else(|| {
        Failure::Again(format!(
            "{host} answered the login with no token at `{}`",
            l.token
        ))
    })?;
    let lasts = l
        .expires
        .as_deref()
        .and_then(|p| crate::oauth::at_path(&j, p))
        .and_then(|v| lasts_of(&v))
        .unwrap_or(l.lasts_s);
    logins()
        .lock()
        .unwrap()
        .insert(l.clone(), (t.clone(), until(lasts), BTreeMap::new()));
    Ok(t)
}

// ---- sending --------------------------------------------------------------------------------

/// A request of a connection before its credentials.
pub(crate) struct Out<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: &'a [(String, String)],
    pub body: &'a [u8],
    pub timeout: Duration,
}

/// Where a token came from: what renews it when it is refused.
enum From {
    OAuth,
    Consent,
    Login,
}

struct Token {
    from: From,
    text: String,
    values: BTreeMap<String, String>,
}

async fn first(
    client: &reqwest::Client,
    creds: &Credentials,
    public_only: bool,
    timeout: Duration,
) -> Result<Option<Token>, Failure> {
    if let Some(o) = &creds.oauth {
        let (text, values) = token(client, o, public_only, timeout).await?;
        return Ok(Some(Token {
            from: From::OAuth,
            text,
            values,
        }));
    }
    if let Some(u) = &creds.consent {
        let text = crate::oauth::bearer(u, client, public_only, timeout).await?;
        return Ok(Some(Token {
            from: From::Consent,
            values: crate::oauth::values(u),
            text,
        }));
    }
    if let Some(l) = &creds.login {
        let text = login(client, l, public_only, timeout).await?;
        return Ok(Some(Token {
            from: From::Login,
            text,
            values: BTreeMap::new(),
        }));
    }
    Ok(None)
}

/// A new token for the one refused.
async fn renewed(
    client: &reqwest::Client,
    creds: &Credentials,
    old: &Token,
    public_only: bool,
    timeout: Duration,
) -> Result<Token, Failure> {
    match old.from {
        From::OAuth => {
            let o = creds.oauth.as_ref().expect("a token of it");
            forget_token(o);
            let (text, values) = token(client, o, public_only, timeout).await?;
            Ok(Token {
                from: From::OAuth,
                text,
                values,
            })
        }
        From::Consent => {
            let u = creds.consent.as_ref().expect("a token of it");
            let text = crate::oauth::refused(u, &old.text, client, public_only, timeout).await?;
            Ok(Token {
                from: From::Consent,
                values: crate::oauth::values(u),
                text,
            })
        }
        From::Login => {
            let l = creds.login.as_ref().expect("a token of it");
            // another request may have logged in again meanwhile
            if let Some((t, _, _)) = fresh(logins(), l).filter(|(t, _, _)| *t != old.text) {
                return Ok(Token {
                    from: From::Login,
                    text: t,
                    values: BTreeMap::new(),
                });
            }
            forget_login(l);
            Ok(Token {
                from: From::Login,
                text: login(client, l, public_only, timeout).await?,
                values: BTreeMap::new(),
            })
        }
    }
}

/// What a connection adds as a request goes out, before its signatures (which sign the
/// request as it goes): the query's credentials and Meta's `appsecret_proof` of the token, a
/// new id, and the body with its credentials (a JSON object's fields, a form's) or the
/// WS-Security header of a SOAP envelope.
fn add(
    a: &Added,
    token: Option<&Token>,
    headers: &mut Vec<(String, String)>,
    url: &mut reqwest::Url,
    body: &[u8],
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<u8> {
    for (k, v) in &a.query {
        url.query_pairs_mut().append_pair(k, v);
    }
    if let Some(secret) = &a.appsecret {
        // the token sent: one asked, or the connection's bearer
        let sent = token.map(|t| t.text.clone()).or_else(|| {
            headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                .and_then(|(_, v)| v.strip_prefix("Bearer ").map(str::to_string))
        });
        if let Some(t) = sent {
            use hmac::{Hmac, Mac};
            let mut mac =
                Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).expect("any key length");
            mac.update(t.as_bytes());
            url.query_pairs_mut()
                .append_pair("appsecret_proof", &hex::encode(mac.finalize().into_bytes()));
        }
    }
    if let Some(h) = &a.request_id {
        headers.push((h.clone(), keys::uuid4()));
    }
    let ctype = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.to_ascii_lowercase())
        .unwrap_or_default(); // fallback: no type: the body is sent as it is
    let mut out = body.to_vec();
    if !a.body.is_empty() {
        if ctype.starts_with("application/json") {
            if let Ok(J::Object(mut o)) = serde_json::from_slice::<J>(body) {
                for (k, v) in &a.body {
                    o.insert(k.clone(), J::String(v.clone()));
                }
                out = J::Object(o).to_string().into_bytes();
            }
        } else if ctype.starts_with("application/x-www-form-urlencoded") {
            let mut s = String::from_utf8_lossy(body).to_string();
            for (k, v) in &a.body {
                if !s.is_empty() {
                    s.push('&');
                }
                s.push_str(&format!("{}={}", signing::enc(k), signing::enc(v)));
            }
            out = s.into_bytes();
        }
    }
    if let Some((user, password, digest)) = &a.soap {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).expect("random bytes");
        out = super::request::with_security(&out, user, password, *digest, now, &nonce);
    }
    out
}

/// `{oauth2.<name>}` replaced with the values of the sign-in.
fn filled(text: &str, values: &BTreeMap<String, String>) -> Result<String, String> {
    let names = typerule_sema::manifest::oauth2_placeholders(text);
    let mut out = text.to_string();
    for n in names {
        let v = values.get(n).ok_or_else(|| {
            format!("the sign-in gave no `{n}` ({{oauth2.{n}}}): connect it again, or check oauth2_values")
        })?;
        out = out.replace(&format!("{{oauth2.{n}}}"), v.trim_end_matches('/'));
    }
    Ok(out)
}

/// A request of a connection with what proves who sends it; a token refused (401) renewed
/// and the request sent again once.
pub(crate) async fn send(
    client: &reqwest::Client,
    out: &Out<'_>,
    creds: &Credentials,
    public_only: bool,
) -> Result<reqwest::Response, Failure> {
    let token = first(client, creds, public_only, out.timeout).await?;
    let resp = once(client, out, creds, token.as_ref(), public_only).await?;
    if let Some(again) = sca_again(&resp, creds)? {
        let mut headers = out.headers.to_vec();
        headers.extend(again);
        let signed = Out {
            headers: &headers,
            ..*out
        };
        return once(client, &signed, creds, token.as_ref(), public_only).await;
    }
    let Some(old) = token.filter(|_| resp.status().as_u16() == 401) else {
        return Ok(resp);
    };
    let new = renewed(client, creds, &old, public_only, out.timeout).await?;
    let resp = once(client, out, creds, Some(&new), public_only).await?;
    // refused again: the next request asks for another
    if resp.status().as_u16() == 401 {
        match (&new.from, &creds.oauth, &creds.login) {
            (From::OAuth, Some(o), _) => forget_token(o),
            (From::Login, _, Some(l)) => forget_login(l),
            _ => {}
        }
    }
    Ok(resp)
}

/// Wise's strong authentication: a `403` with `x-2fa-approval-result: REJECTED` and a one-time
/// token in `x-2fa-approval` is sent again once with the token and `X-Signature`, its
/// RSA-SHA256 signature by the connection's `sca_key`, in base64.
fn sca_again(
    resp: &reqwest::Response,
    creds: &Credentials,
) -> Result<Option<Vec<(String, String)>>, Failure> {
    let Some(key) = creds.added.as_ref().and_then(|a| a.sca_key.as_ref()) else {
        return Ok(None);
    };
    let h = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok()); // fallback: a header that is not text is not Wise's
    if resp.status().as_u16() != 403 || h("x-2fa-approval-result") != Some("REJECTED") {
        return Ok(None);
    }
    let Some(token) = h("x-2fa-approval").filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    let sig = keys::sign(keys::Alg::RsaSha256, key, token.as_bytes()).map_err(Failure::Waiting)?;
    Ok(Some(vec![
        ("x-2fa-approval".to_string(), token.to_string()),
        ("X-Signature".to_string(), keys::b64(&sig)),
    ]))
}

/// The request with its token and what is made for it, sent.
async fn once(
    client: &reqwest::Client,
    out: &Out<'_>,
    creds: &Credentials,
    token: Option<&Token>,
    public_only: bool,
) -> Result<reqwest::Response, Failure> {
    let none = BTreeMap::new();
    let values = token.map_or(&none, |t| &t.values);
    let url = filled(out.url, values).map_err(Failure::Waiting)?;
    let mut parsed =
        reqwest::Url::parse(&url).map_err(|e| Failure::Never(format!("{}: {e}", host_of(&url))))?;
    if url != out.url && !(parsed.scheme() == "https" || creds.plain && parsed.scheme() == "http") {
        return Err(Failure::Waiting(format!(
            "the url of the sign-in's values is not https: {}",
            host_of(&url)
        )));
    }
    // an address written as such does not go through the resolver
    if public_only {
        if let Some(host) = parsed.host_str() {
            if host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::IpAddr>()
                .is_ok()
            {
                addresses(host, 0, true).await.map_err(Failure::Never)?;
            }
        }
    }
    let mut headers: Vec<(String, String)> = Vec::with_capacity(out.headers.len() + 4);
    for (k, v) in out.headers {
        headers.push((k.clone(), filled(v, values).map_err(Failure::Waiting)?));
    }
    if let Some(t) = token {
        let (h, p) = creds
            .token_at
            .clone()
            .unwrap_or_else(|| ("Authorization".into(), "Bearer ".into()));
        headers.push((h, format!("{p}{}", t.text)));
    }
    if let Some(Each::Query(name, key)) = &creds.each {
        parsed.query_pairs_mut().append_pair(name, key);
    }
    let now = chrono::Utc::now();
    let added_body;
    let body = match &creds.added {
        Some(a) => {
            added_body = add(a, token, &mut headers, &mut parsed, out.body, now);
            added_body.as_slice()
        }
        None => out.body,
    };
    let made = {
        let r = Req {
            method: out.method,
            url: &parsed,
            headers: &headers,
            body,
        };
        match &creds.each {
            Some(Each::OAuth1(o)) => {
                vec![signing::oauth1(
                    o,
                    &r,
                    &keys::uuid4().replace('-', ""),
                    now.timestamp(),
                )]
            }
            Some(Each::Aws(a)) => signing::aws(a, &r, now),
            Some(Each::Sas(s)) => vec![signing::sas(s, now.timestamp())],
            _ => Vec::new(),
        }
    };
    headers.extend(made);
    // the signatures last: they sign the request as it goes
    if let Some((key, how)) = &creds.sign {
        let r = Req {
            method: out.method,
            url: &parsed,
            headers: &headers,
            body,
        };
        let s = signing::receiver_signature(key, how, &r, now).map_err(Failure::Waiting)?;
        headers.extend(s);
    }
    if let Some(s) = &creds.request {
        let r = Req {
            method: out.method,
            url: &parsed,
            headers: &headers,
            body,
        };
        let s = signing::request_signature(s, &r, now).map_err(Failure::Waiting)?;
        headers.extend(s);
    }
    let method = reqwest::Method::from_bytes(out.method.as_bytes())
        .map_err(|_| Failure::Never(format!("`{}` is not an HTTP method", out.method)))?;
    let mut req = client.request(method, parsed).timeout(out.timeout);
    if !body.is_empty() {
        req = req.body(body.to_vec());
    }
    for (k, v) in &headers {
        req = req.header(k, v);
    }
    // never the url in an error: it may carry a key
    req.send().await.map_err(|e| {
        let host = host_of(&url);
        if e.is_timeout() {
            Failure::Again(format!(
                "no answer from {host} within {}s",
                out.timeout.as_secs()
            ))
        } else {
            Failure::Again(format!("{host}: {}", root_cause(&e.without_url())))
        }
    })
}
