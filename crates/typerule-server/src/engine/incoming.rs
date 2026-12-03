//! Requests to `/in/<connection><path>`: what a sender sends to an `inbound`, or asks of an
//! `endpoint`. In order: a handshake that needs no check answered (a challenge echoed), the
//! size and the sender checked (`crate::inbound`; refused: only in the log), a signed handshake
//! answered, then the endpoint's answer, or the message kept raw in the inbox for its inbound
//! with the headers it came with (none of its credentials).

use super::*;
use crate::inbound::{self, Answer};
use typerule_sema::manifest::{Check, InboundAuth, Setting};

/// A request to `/in/<connection><path>`, as the host received it.
#[derive(Clone, Debug, Default)]
pub struct Incoming {
    pub connection: String,
    pub method: String,
    /// after `/in/<connection>`: the path of an inbound or an endpoint (`/orders`), or empty
    pub path: String,
    /// the query as it came, without its `?`
    pub raw_query: String,
    /// this server's address as the request reached it (`https://acme.example.com`)
    pub origin: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Whether an expression reads `header(…)`: a key made of it is a delivery's id.
fn reads_header(e: &typerule_ir::Expr) -> bool {
    if let typerule_ir::ExprKind::Call { callee, .. } = &e.kind {
        if matches!(&callee.kind, typerule_ir::ExprKind::Name(n) if n == "header") {
            return true;
        }
    }
    let mut found = false;
    e.for_each_child(&mut |c| found = found || reads_header(c));
    found
}

/// The query without the parameter that carries the secret (`inbound_signature = "query"`):
/// a secret is never kept.
fn without_secret(raw: &str, auth: &InboundAuth) -> String {
    let Check::Query(p) = &auth.check else {
        return raw.to_string();
    };
    raw.split('&')
        .filter(|part| {
            let name = part.split('=').next().unwrap_or(part); // fallback: a part without `=`
            inbound::parse_query(name)
                .first()
                .is_none_or(|(n, _)| n != p)
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// A record read from a query: a record `from form` reads it as it is, one `from json` as an
/// object of texts.
fn query_text(model: &Model, record: &str, raw: &str) -> Result<String, String> {
    match model.entity(record).and_then(|e| e.format.as_deref()) {
        Some("form") => Ok(raw.to_string()),
        Some("json") => {
            let o: serde_json::Map<String, J> = inbound::parse_query(raw)
                .into_iter()
                .map(|(k, v)| (k, J::String(v)))
                .collect();
            Ok(J::Object(o).to_string())
        }
        _ => Err(format!(
            "a GET's query is read as a record `from form` or `from json`, not `{record}`"
        )),
    }
}

impl Engine {
    /// The value of a setting read only to check a sender: variables, else the host's.
    fn verify_setting(&self, model: &Model, s: &Setting) -> Option<String> {
        let r: Result<String, ()> = s.resolve(|v| {
            self.held
                .verify_value(&model.manifest, &self.env, v)
                .map(str::to_string)
                .ok_or(())
        });
        r.ok() // fallback: a value not set where the app runs: the check says what is missing
    }

    /// The address the sender used: the connection's `inbound_url`, else this server's.
    fn sender_url(&self, model: &Model, auth: Option<&InboundAuth>, r: &Incoming) -> String {
        let root = auth
            .and_then(|a| a.url.as_ref())
            .and_then(|u| self.verify_setting(model, u))
            .map(|u| u.trim_end_matches('/').to_string())
            .unwrap_or_else(|| format!("{}/in/{}", r.origin, r.connection));
        let path = if r.path == "/" { "" } else { r.path.as_str() };
        if r.raw_query.is_empty() {
            format!("{root}{path}")
        } else {
            format!("{root}{path}?{}", r.raw_query)
        }
    }

    /// What the request needs fetched before it is checked: the sender's keys (JWKS), PayPal's
    /// certificate, eBay's key (asked of its API with the connection's credentials).
    pub(super) fn incoming_needs(
        &mut self,
        r: &Incoming,
    ) -> Result<Option<inbound::Fetch>, String> {
        let checked = self.checked.clone();
        let Some(model) = checked.model.as_ref() else {
            return Ok(None);
        };
        let Some(auth) = model
            .manifest
            .connection(&r.connection)
            .and_then(|c| c.inbound.as_ref())
        else {
            return Ok(None);
        };
        let query = inbound::parse_query(&r.raw_query);
        let url = self.sender_url(model, Some(auth), r);
        let path = format!("/in/{}{}", r.connection, r.path);
        let req = inbound::Request {
            method: &r.method,
            url: &url,
            path: &path,
            query: &query,
            headers: &r.headers,
            body: &r.body,
            now: chrono::Utc::now().timestamp(),
        };
        match inbound::needs(auth, &req)? {
            inbound::Needs::Nothing => Ok(None),
            inbound::Needs::Public { url, kid } => Ok(Some(inbound::Fetch::Public { url, kid })),
            inbound::Needs::ApiPath(p) => {
                let (base, headers, mut creds, timeout) =
                    crate::deliver::connection_request(&model.manifest, &self.env, &r.connection)?;
                if let Some(u) = creds.consent.as_mut() {
                    self.fill_consent(u);
                }
                // the key is at the root of the API's host, whatever path the connection has
                let host_end = base
                    .find("://")
                    .map(|i| i + 3)
                    .and_then(|i| base[i..].find('/').map(|j| i + j))
                    .unwrap_or(base.len());
                Ok(Some(inbound::Fetch::Api(Box::new(crate::deliver::Pull {
                    inbound: String::new(),
                    job: None,
                    url: format!("{}{p}", &base[..host_end]),
                    headers,
                    creds,
                    timeout,
                    method: "GET".into(),
                    body: Vec::new(),
                    pager: None,
                    queue: None,
                }))))
            }
        }
    }

    /// A request to `/in/<connection><path>` (`fetched`: what `incoming_needs` asked for).
    pub(super) fn incoming(&mut self, r: &Incoming, fetched: Option<String>) -> Answer {
        let checked = self.checked.clone();
        let Some(model) = checked.model.as_ref() else {
            return Answer::json(503, json!({ "error": "the app is not ready" }));
        };
        let connection = r.connection.as_str();
        let method = r.method.to_ascii_uppercase();
        let path = if r.path == "/" { "" } else { r.path.as_str() };
        let ep = model
            .endpoints
            .iter()
            .find(|e| e.connection == connection && e.method == method && e.path == r.path);
        // no path and `path "/"` are both the root of the connection
        let inbound = model.inbounds.iter().find(|i| {
            i.connection == connection
                && i.path
                    .as_deref()
                    .map_or("", |p| if p == "/" { "" } else { p })
                    == path
        });
        let auth = model
            .manifest
            .connection(connection)
            .and_then(|c| c.inbound.clone());
        let query = inbound::parse_query(&r.raw_query);
        let url = self.sender_url(model, auth.as_ref(), r);
        let full_path = format!("/in/{connection}{}", r.path);
        let req = inbound::Request {
            method: &method,
            url: &url,
            path: &full_path,
            query: &query,
            headers: &r.headers,
            body: &r.body,
            now: chrono::Utc::now().timestamp(),
        };
        let verify_tokens: Vec<String> = auth
            .as_ref()
            .and_then(|a| a.verify_token.as_ref())
            .and_then(|v| self.held.verify_value(&model.manifest, &self.env, v))
            .map(|v| vec![v.to_string()])
            .unwrap_or_default(); // fallback: no token set, a handshake that needs it is refused
        let somewhere = inbound.is_some()
            || model
                .endpoints
                .iter()
                .any(|e| e.connection == connection && e.path == r.path);
        // a handshake that comes before any check: answered, nothing kept
        if let Some(h) = auth.as_ref().and_then(|a| a.handshake.as_ref()) {
            if somewhere && !inbound::handshake_is_signed(h) {
                if let Some(a) = inbound::handshake(h, &req, &verify_tokens, &url) {
                    return a;
                }
            }
        }
        let as_message = ep.is_none()
            && inbound.is_some()
            && (method == "POST" || (method == "GET" && !r.raw_query.is_empty()));
        let token_ask = r.path == "/oauth/token"
            && auth
                .as_ref()
                .is_some_and(|a| matches!(a.check, Check::OAuth2 { .. }));
        if ep.is_none() && !as_message && !token_ask {
            return if method == "POST" {
                Answer::json(
                    404,
                    json!({ "error": format!("no inbound takes the messages of `{connection}` at {}", if path.is_empty() { "/" } else { path }) }),
                )
            } else {
                Answer::json(404, json!({ "error": "no endpoint answers there" }))
            };
        }
        // what the log names: the inbound, or the endpoint (`POST /sales`)
        let name = match (ep, inbound) {
            (Some(e), _) => format!("{} {}", e.method, e.path),
            (None, Some(i)) => i.name.clone(),
            (None, None) => String::new(),
        };
        let at = now().format("%Y-%m-%dT%H:%M:%S").to_string();
        let quiet_refusal = auth.as_ref().is_some_and(|a| a.reply.is_some());
        let refuse = |s: &mut Self, status: u16, why: String| -> Answer {
            let (n, c, t, w) = (
                name.clone(),
                connection.to_string(),
                at.clone(),
                why.clone(),
            );
            let _ = s.side(move |cn| typerule_store::deliveries::refuse(cn, &n, &c, &t, &w)); // fallback: the log of a refusal is best effort; the sender gets its answer
            if quiet_refusal {
                // a sender that wants a body of its own reads no JSON: the reason is in the log
                Answer::text(status, "text/plain", "")
            } else {
                Answer::json(status, json!({ "error": why }))
            }
        };
        let Some(auth) = auth else {
            return if ep.is_some() {
                Answer::json(
                    401,
                    json!({ "error": format!("`{connection}` does not say how its requests are signed") }),
                )
            } else {
                refuse(
                    self,
                    401,
                    format!("`{connection}` does not say how its messages are signed"),
                )
            };
        };
        if r.body.len() > auth.max_bytes {
            return if ep.is_some() {
                Answer::json(413, json!({ "error": "the request is too large" }))
            } else {
                refuse(
                    self,
                    413,
                    format!("the message is larger than {} KB", auth.max_bytes / 1024),
                )
            };
        }
        // the values that check it, read where the app runs
        let secrets: Vec<String> = auth
            .secret
            .iter()
            .chain(auth.previous.iter())
            .filter_map(|v| {
                self.held
                    .verify_value(&model.manifest, &self.env, v)
                    .map(str::to_string)
            })
            .collect();
        if auth.secret.is_some() && secrets.is_empty() {
            return refuse(
                self,
                503,
                format!("the secret of `{connection}` is not set where the app runs"),
            );
        }
        let setting = |s: &Self, x: Option<&Setting>| x.and_then(|x| s.verify_setting(model, x));
        let (public_key, user, webhook_id, issuer, audience) = match &auth.check {
            Check::Key { key, .. } | Check::Soldo { key } => {
                (setting(self, Some(key)), None, None, None, None)
            }
            Check::Jwt(j) => (
                setting(self, j.key.as_ref()),
                None,
                None,
                setting(self, j.issuer.as_ref()),
                setting(self, j.audience.as_ref()),
            ),
            Check::Basic { user } | Check::OAuth2 { client_id: user } => {
                (None, setting(self, Some(user)), None, None, None)
            }
            Check::Paypal { webhook_id } => {
                (None, None, setting(self, Some(webhook_id)), None, None)
            }
            _ => (None, None, None, None, None),
        };
        let claims = match &auth.check {
            Check::Jwt(j) => j
                .claims
                .iter()
                .map(|(c, v)| (c.clone(), setting(self, Some(v)).unwrap_or_default())) // fallback: a claim not set where the app runs is empty, and refuses every token
                .collect(),
            _ => Vec::new(),
        };
        let keys = inbound::Keys {
            secrets,
            public_key,
            fetched,
            user,
            webhook_id,
            issuer,
            audience,
            claims,
        };
        // the tokens a sender asks before it sends (`oauth2`): issued here, nothing kept
        if token_ask {
            return match inbound::token_endpoint(&keys, &req) {
                Ok(a) => a,
                Err((a, why)) => {
                    let (c, t) = (connection.to_string(), at.clone());
                    let log = move |cn: &mut typerule_store::Conn| {
                        typerule_store::deliveries::refuse(cn, "/oauth/token", &c, &t, &why)
                    };
                    let _ = self.side(log); // fallback: the log of a refusal is best effort; the client gets its answer
                    a
                }
            };
        }
        if matches!(auth.check, Check::None) && !auth.unsigned && self.delivers {
            return refuse(
                self,
                auth.refused_status,
                format!("`{connection}` takes messages without any check (inbound_signature = \"none\"): where events go out, only with `inbound_unsigned = true`, written knowingly, and code that checks each message with the sender"),
            );
        }
        if let Err(e) = inbound::check(&auth, &keys, &req) {
            return refuse(self, auth.refused_status, e);
        }
        // a handshake that is signed: answered once its sender is proved, nothing kept
        if let Some(h) = auth.handshake.as_ref() {
            if inbound::handshake_is_signed(h) {
                if let Some(a) = inbound::handshake(h, &req, &verify_tokens, &url) {
                    return a;
                }
            }
        }
        let kept = inbound::kept_headers(&auth, &r.headers);
        if let Some(ep) = ep {
            let ep = ep.clone();
            return self.answer(&ep, r, &auth, &kept);
        }
        let Some(i) = inbound.cloned() else {
            return Answer::json(404, json!({ "error": "no endpoint answers there" }));
        };
        let multipart = model
            .entity(&i.ty)
            .is_some_and(|e| e.format.as_deref() == Some("multipart"));
        let (text, b64) = if method == "GET" {
            match query_text(model, &i.ty, &without_secret(&r.raw_query, &auth)) {
                Ok(t) => (t, false),
                Err(e) => return refuse(self, 400, e),
            }
        } else if multipart {
            // a form may carry files of any bytes: kept in base64 when it is not text
            crate::transport::body_text(&r.body)
        } else {
            match std::str::from_utf8(&r.body) {
                Ok(t) => (t.to_string(), false),
                Err(_) => return refuse(self, 400, "the message is not text (UTF-8)".into()),
            }
        };
        // the delivery's id, as the inbound's key when it writes none
        let id = auth
            .id_header
            .as_deref()
            .filter(|_| i.key.is_none())
            .and_then(|h| {
                r.headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(h))
                    .map(|(_, v)| v.trim().to_string())
            })
            .filter(|v| !v.is_empty());
        let (status, out) = self.keep(&i, connection, &text, b64, &at, Some(&kept), id);
        match (&auth.reply, status) {
            (Some(reply), 200 | 202) => Answer::text(200, &reply.content_type, reply.body.clone()),
            _ => Answer::json(status, out),
        }
    }

    /// A message of `i` kept in the inbox (its sender checked, or typed by an admin where that
    /// is allowed: engine/sandbox.rs), handled by the inbox's next round.
    pub(super) fn keep_message(
        &mut self,
        i: &typerule_ir::Inbound,
        connection: &str,
        text: &str,
        at: &str,
    ) -> (u16, J) {
        self.keep(i, connection, text, false, at, None, None)
    }

    /// The same, with the headers it came with (`kept`) and the id of its delivery (`id`: its
    /// key when the inbound writes none).
    #[allow(clippy::too_many_arguments)]
    fn keep(
        &mut self,
        i: &typerule_ir::Inbound,
        connection: &str,
        text: &str,
        b64: bool,
        at: &str,
        kept: Option<&str>,
        id: Option<String>,
    ) -> (u16, J) {
        let checked = self.checked.clone();
        let Some(model) = checked.model.as_ref() else {
            return (503, json!({ "error": "the app is not ready" }));
        };
        let body = crate::transport::body_bytes(text, b64);
        let hash = crate::inbound::hash(&body);
        // read as its record; the key from it (else the delivery's id, else the hash)
        let parsed = typerule_runtime::formats::read_message(model, &i.ty, &body);
        let mut by_delivery = false;
        let key = match (&parsed, &i.key) {
            (Ok(doc), Some(k)) => {
                let mut interp = typerule_runtime::Interp::new(model);
                interp.set_headers(kept);
                let mut ctx = typerule_runtime::Ctx::default();
                ctx.bind(&i.binding, doc.clone());
                match interp.eval(k, &mut ctx) {
                    Ok(typerule_runtime::V::Text(t)) => {
                        by_delivery = reads_header(k);
                        t.to_string()
                    }
                    Ok(typerule_runtime::V::None) => hash.clone(),
                    Ok(v) => {
                        by_delivery = reads_header(k);
                        v.to_string()
                    }
                    Err(_) => hash.clone(),
                }
            }
            _ => match id {
                Some(id) => {
                    by_delivery = true;
                    id
                }
                None => hash.clone(),
            },
        };
        let mut marks = parsed
            .as_ref()
            .map(|d| marks_with(model, i, d, kept))
            .unwrap_or_default(); // fallback: not its record, rejected below without marks
        marks.headers = kept.map(str::to_string);
        marks.by_delivery = by_delivery;
        marks.base64 = b64;
        let error = parsed.err().map(|e| format!("{}: {e}", i.ty));
        let (name, conn, at2, body_s) = (
            i.name.clone(),
            connection.to_string(),
            at.to_string(),
            text.to_string(),
        );
        let not_read = error.clone().map(|e| (key.clone(), e));
        let r = self.side(move |c| {
            typerule_store::deliveries::receive(
                c,
                &name,
                &conn,
                &key,
                &hash,
                &body_s,
                &at2,
                error.as_deref(),
                &marks,
            )
        });
        use typerule_store::deliveries::Received;
        // not its record: rejected as it came (`on OrderIn rejected as r:`)
        if let (Ok(Received::New(id)), Some((key, e))) = (&r, &not_read) {
            self.rejected(&i.name, *id, text, key, at, 0, e, now());
        }
        match r {
            Ok(Received::New(id)) => (202, json!({ "id": id })),
            Ok(Received::Duplicate(id)) => (200, json!({ "id": id, "duplicate": true })),
            Ok(Received::Conflict(id)) => (
                409,
                json!({ "error": "a message with the same key and a different body was received before", "id": id }),
            ),
            Err(e) => (
                503,
                json!({ "error": format!("the message could not be kept: {e}") }),
            ),
        }
    }

    /// The answer of an `endpoint`: a `GET` reads its request from the query, and only reads;
    /// a `POST` reads it from the body, is kept in the inbox like a message, runs in a
    /// transaction of its own, and the same `key` gets the same answer.
    fn answer(
        &mut self,
        ep: &typerule_ir::Endpoint,
        r: &Incoming,
        auth: &InboundAuth,
        kept: &str,
    ) -> Answer {
        let checked = self.checked.clone();
        let Some(model) = checked.model.as_ref() else {
            return Answer::json(503, json!({ "error": "the app is not ready" }));
        };
        let connection = r.connection.as_str();
        let method = ep.method.as_str();
        let at = now();
        let stamp = at.format("%Y-%m-%dT%H:%M:%S").to_string();
        let name = format!("{method} {}", ep.path);
        // an answer `from xml` is its document (kept as a JSON string), sent as XML
        let xml = model
            .entity(&ep.answer)
            .is_some_and(|e| e.format.as_deref() == Some("xml"));
        let answer = |v: &typerule_runtime::V| -> (u16, J) {
            let written = if xml {
                typerule_runtime::formats::render(model, v).map(|(t, _)| J::String(t))
            } else {
                typerule_runtime::formats::render_json(model, v)
                    .map(|t| serde_json::from_str(&t).unwrap_or(J::Null)) // fallback: what render_json writes is JSON
            };
            match written {
                Ok(j) => (200, j),
                Err(e) => (
                    500,
                    json!({ "error": format!("the answer cannot be written: {e}") }),
                ),
            }
        };
        let send = |status: u16, body: J| -> Answer {
            match (xml, status, body) {
                (true, 200, J::String(t)) => Answer::text(200, "application/xml; charset=utf-8", t),
                (_, s, b) => Answer::json(s, b),
            }
        };
        // the request, as its record
        let text = if method == "GET" {
            match query_text(model, &ep.query, &without_secret(&r.raw_query, auth)) {
                Ok(t) => t,
                Err(e) => return Answer::json(422, json!({ "error": e })),
            }
        } else {
            match std::str::from_utf8(&r.body) {
                Ok(t) => t.to_string(),
                Err(_) => {
                    return Answer::json(400, json!({ "error": "the request is not text (UTF-8)" }))
                }
            }
        };
        let q = match typerule_runtime::formats::parse(model, &ep.query, &text) {
            Ok(q) => q,
            Err(e) => return Answer::json(422, json!({ "error": format!("{}: {e}", ep.query) })),
        };
        if method == "GET" {
            let (s, b) = match typerule_store::ops::run_endpoint(
                &self.url,
                model,
                &checked.report,
                at,
                self.sequencer.as_ref(),
                ep,
                q,
                Some(kept),
                None,
            ) {
                Ok((v, _)) => answer(&v),
                Err(e) => (422, json!({ "error": e })),
            };
            return send(s, b);
        }
        // a POST: the same key, the same answer
        let hash = crate::inbound::hash(r.body.as_slice());
        let key = match &ep.key {
            Some(k) => {
                let mut interp = typerule_runtime::Interp::new(model);
                interp.set_headers(Some(kept));
                let mut ctx = typerule_runtime::Ctx::default();
                ctx.bind(&ep.binding, q.clone());
                match interp.eval(k, &mut ctx) {
                    Ok(typerule_runtime::V::Text(t)) => t.to_string(),
                    Ok(typerule_runtime::V::None) => hash.clone(),
                    Ok(v) => v.to_string(),
                    Err(_) => hash.clone(),
                }
            }
            None => hash.clone(),
        };
        if let Ok(Some(r)) = typerule_store::deliveries::answered(&mut self.conn, &name, &key) {
            return send(200, serde_json::from_str(&r).unwrap_or(J::Null));
        }
        let marks = typerule_store::deliveries::Marks {
            headers: Some(kept.to_string()),
            ..Default::default()
        };
        let (n, c, t, k, h, b) = (
            name.clone(),
            connection.to_string(),
            stamp.clone(),
            key.clone(),
            hash.clone(),
            text.clone(),
        );
        let id = match self.side(move |cn| {
            typerule_store::deliveries::receive(cn, &n, &c, &k, &h, &b, &t, None, &marks)
        }) {
            Ok(typerule_store::deliveries::Received::New(id)) => id,
            Ok(_) => {
                return Answer::json(
                    409,
                    json!({ "error": "this request is being handled: send it again in a moment" }),
                )
            }
            Err(e) => {
                return Answer::json(
                    503,
                    json!({ "error": format!("the request could not be kept: {e}") }),
                )
            }
        };
        let result = typerule_store::ops::run_endpoint(
            &self.url,
            model,
            &checked.report,
            at,
            self.sequencer.as_ref(),
            ep,
            q,
            Some(kept),
            Some(format!("inbound:{name}#{id} handled")),
        );
        let (status, body, result): (u16, J, Result<u64, String>) = match result {
            Ok((v, tx)) => {
                let (s, b) = answer(&v);
                (s, b, Ok(tx.unwrap_or(0)))
            }
            Err(e) => (422, json!({ "error": e.clone() }), Err(e)),
        };
        let (n, t, resp) = (name.clone(), stamp.clone(), body.to_string());
        let ok = status == 200;
        let outcome = self.side(move |cn| {
            typerule_store::deliveries::handled(
                cn,
                id,
                &n,
                &t,
                result.as_ref().map(|t| *t).map_err(|e| e.as_str()),
            )?;
            if ok {
                typerule_store::deliveries::respond(cn, id, &resp)?;
            }
            Ok(())
        });
        if let Err(e) = outcome {
            crate::ops!(
                "error",
                "inbox",
                "{name}#{id}: the outcome could not be kept: {e}"
            );
        }
        send(status, body)
    }
}

/// What an inbound's lines say of a message (`ordered by`, `latest by … using`), read with the
/// headers it came with.
fn marks_with(
    model: &typerule_ir::Model,
    i: &typerule_ir::Inbound,
    doc: &typerule_runtime::V,
    kept: Option<&str>,
) -> typerule_store::deliveries::Marks {
    let eval = |e: &typerule_ir::Expr| -> Option<String> {
        let mut interp = typerule_runtime::Interp::new(model);
        interp.set_headers(kept);
        let mut ctx = typerule_runtime::Ctx::default();
        ctx.bind(&i.binding, doc.clone());
        match interp.eval(e, &mut ctx) {
            Ok(typerule_runtime::V::None) | Err(_) => None,
            Ok(typerule_runtime::V::Text(t)) => Some(t.to_string()),
            Ok(typerule_runtime::V::DateTime(t)) => {
                Some(t.format("%Y-%m-%dT%H:%M:%S%.f").to_string())
            }
            Ok(other) => Some(other.to_string()),
        }
    };
    typerule_store::deliveries::Marks {
        lane: i.ordered.as_ref().and_then(eval),
        latest: i.latest.as_ref().and_then(|(k, _)| eval(k)),
        version: i.latest.as_ref().and_then(|(_, u)| eval(u)),
        ..Default::default()
    }
}
