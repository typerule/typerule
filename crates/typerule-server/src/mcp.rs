//! The project for AI agents (docs/reference/agents.md): an MCP server at `/mcp` (Streamable
//! HTTP, JSON answers) and the OAuth 2.1 server it is signed in through:
//!
//! - `/.well-known/oauth-protected-resource`, `/.well-known/oauth-authorization-server`: where
//!   an agent learns how to sign in (RFC 9728, RFC 8414);
//! - `POST /oauth/register`: an agent registers itself (RFC 7591), a public client;
//! - `GET /oauth/authorize`: the user signs in on the project (the email code, or the dev login)
//!   and allows the agent, for reading or also for changes; `POST` gives the agent its code;
//! - `POST /oauth/token`: the code (with its PKCE verifier) or a refresh token, for tokens;
//! - `POST /mcp`: the tools — the model, queries, records, history, search, diagrams, a
//!   transaction tried without saving it, a transaction, why the data is what it is, what came
//!   in and went out (and, where nothing is sent, a message as if it came, what the other side
//!   answers) — and the language's reference as resources.
//!
//! An agent acts as the user who allowed it, with that user's permissions; what it writes says
//! so in its cause (`agent Claude, as user 7: API request …`).

use crate::engine::{Job, Reply, Req};
use crate::{ask_call, authenticate, fail, json_response, Shared, Ten};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::Form;
use serde_json::{json, Value as J};
use std::collections::HashMap;

/// The versions of MCP this server speaks, the newest first.
const VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// The language's reference, for an agent that reads or writes the code.
const DOCS: &[(&str, &str)] = &[
    ("syntax", include_str!("../../../docs/reference/syntax.md")),
    ("types", include_str!("../../../docs/reference/types.md")),
    (
        "entities",
        include_str!("../../../docs/reference/entities.md"),
    ),
    (
        "expressions",
        include_str!("../../../docs/reference/expressions.md"),
    ),
    ("rules", include_str!("../../../docs/reference/rules.md")),
    (
        "flows-and-actions",
        include_str!("../../../docs/reference/flows-and-actions.md"),
    ),
    ("stdlib", include_str!("../../../docs/reference/stdlib.md")),
    (
        "http-api",
        include_str!("../../../docs/reference/http-api.md"),
    ),
    (
        "testing",
        include_str!("../../../docs/reference/testing.md"),
    ),
];

/// This server's address as the request reached it (`X-Forwarded-Proto` behind a proxy).
pub(crate) fn origin(app: &crate::App, headers: &HeaderMap) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok()) // fallback: a Host that is not text: as none
        .unwrap_or("localhost");
    let local =
        host.starts_with("localhost") || host.starts_with("127.0.0.1") || host.starts_with("[::1]");
    let scheme = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok()) // fallback: not text: as none
        .filter(|p| *p == "https" || *p == "http")
        .unwrap_or(if app.secure_cookies || !local {
            "https"
        } else {
            "http"
        });
    format!("{scheme}://{host}")
}

/// The answers an agent's browser-side code may read from another origin.
fn cors(mut r: Response) -> Response {
    let h = r.headers_mut();
    h.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(
            "authorization, content-type, mcp-protocol-version, mcp-session-id",
        ),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    h.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static("www-authenticate, mcp-session-id"),
    );
    r
}

pub(crate) async fn preflight() -> Response {
    cors(StatusCode::NO_CONTENT.into_response())
}

/// `GET /.well-known/oauth-protected-resource`: the MCP endpoint and who signs in for it.
pub(crate) async fn resource(State(app): State<Shared>, headers: HeaderMap) -> Response {
    let o = origin(&app, &headers);
    cors(json_response(
        200,
        json!({
            "resource": format!("{o}/mcp"),
            "authorization_servers": [o],
            "scopes_supported": ["read", "write"],
            "bearer_methods_supported": ["header"],
            "resource_name": "TypeRule",
        }),
    ))
}

/// `GET /.well-known/oauth-authorization-server`: the endpoints of the OAuth server.
pub(crate) async fn server(State(app): State<Shared>, headers: HeaderMap) -> Response {
    let o = origin(&app, &headers);
    cors(json_response(
        200,
        json!({
            "issuer": o,
            "authorization_endpoint": format!("{o}/oauth/authorize"),
            "token_endpoint": format!("{o}/oauth/token"),
            "registration_endpoint": format!("{o}/oauth/register"),
            "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": ["none"],
            "scopes_supported": ["read", "write"],
        }),
    ))
}

async fn oauth_job(t: &Ten, op: J) -> Reply {
    match t.0.ask(|reply| Job::OAuth { op, reply }).await {
        Some(r) => r,
        None => Reply {
            status: 503,
            body: json!({ "error": "temporarily_unavailable" }),
            session: None,
        },
    }
}

/// `POST /oauth/register` (RFC 7591).
pub(crate) async fn register(
    State(app): State<Shared>,
    t: Ten,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Ok(body) = serde_json::from_slice::<J>(&body) else {
        return cors(json_response(
            400,
            json!({ "error": "invalid_client_metadata", "error_description": "a JSON body" }),
        ));
    };
    if !app.allow(
        &t.0,
        &format!("{}/register:{}", t.0.id, app.client(&headers)),
    ) {
        return cors(fail(429, "too many requests"));
    }
    let r = oauth_job(&t, json!({ "op": "register", "client_name": body["client_name"], "redirect_uris": body["redirect_uris"] })).await;
    let status = if r.status == 200 { 201 } else { r.status };
    let body = if r.status == 400 {
        json!({ "error": "invalid_redirect_uri", "error_description": r.body["error_description"] })
    } else {
        r.body
    };
    cors(json_response(status, body))
}

/// `POST /oauth/token`: a code or a refresh token for tokens.
pub(crate) async fn token(
    State(app): State<Shared>,
    t: Ten,
    headers: HeaderMap,
    Form(f): Form<HashMap<String, String>>,
) -> Response {
    if !app.allow(&t.0, &format!("{}/token:{}", t.0.id, app.client(&headers))) {
        return cors(fail(429, "too many requests"));
    }
    let get = |k: &str| f.get(k).cloned().unwrap_or_default(); // fallback: a missing field is empty, refused as invalid_grant
    let op = match f.get("grant_type").map(String::as_str) {
        Some("authorization_code") => {
            json!({ "op": "exchange", "code": get("code"), "client_id": get("client_id"), "redirect_uri": get("redirect_uri"), "code_verifier": get("code_verifier") })
        }
        Some("refresh_token") => {
            json!({ "op": "refresh", "refresh_token": get("refresh_token"), "client_id": get("client_id") })
        }
        _ => {
            return cors(json_response(
                400,
                json!({ "error": "unsupported_grant_type" }),
            ))
        }
    };
    let r = oauth_job(&t, op).await;
    let mut resp = cors(json_response(r.status, r.body));
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// A value in a query string.
fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn page(title: &str, inner: &str) -> Response {
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{}</title>\
<style>:root{{color-scheme:light dark}}body{{font:15px/1.5 ui-sans-serif,system-ui,sans-serif;margin:0;display:flex;min-height:100vh;align-items:center;justify-content:center;background:Canvas;color:CanvasText}}\
main{{max-width:420px;width:100%;padding:32px 24px}}h1{{font-size:20px;font-weight:600;margin:0 0 12px}}p{{margin:0 0 14px;opacity:.85}}\
input{{width:100%;box-sizing:border-box;padding:10px 12px;border:1px solid #8885;border-radius:8px;font:inherit;margin:4px 0 12px;background:Field;color:FieldText}}\
button{{padding:10px 16px;border-radius:8px;border:0;font:inherit;font-weight:600;cursor:pointer;background:#facc15;color:#111}}button.no{{background:transparent;color:inherit;border:1px solid #8886;margin-left:8px}}\
label{{display:flex;gap:8px;align-items:flex-start;margin:6px 0 18px}}label input{{width:auto;margin:4px 0 0}}.err{{color:#dc2626}}ul{{padding-left:20px;margin:0 0 14px}}</style></head><body><main>{inner}</main></body></html>",
        esc(title)
    );
    let mut r = Html(html).into_response();
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // the page may not be framed by another site (a click on Allow must be the user's)
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert("content-security-policy", HeaderValue::from_static("frame-ancestors 'none'; default-src 'self'; script-src 'unsafe-inline' 'self'; style-src 'unsafe-inline'"));
    r
}

fn problem(msg: &str) -> Response {
    let mut r = page(
        "Cannot connect",
        &format!(
            "<h1>This agent cannot connect</h1><p class=\"err\">{}</p>",
            esc(msg)
        ),
    );
    *r.status_mut() = StatusCode::BAD_REQUEST;
    r
}

/// The sign-in of the authorize page: the email code (or the dev login), then the page again.
const SIGN_IN: &str = r#"<h1>Sign in to connect __AGENT__</h1>
<p>Sign in to <b>__HOST__</b> first: then you choose what the agent may do.</p>
<div id="f1"><input id="login" type="email" placeholder="you@example.com" autocomplete="email"><button id="send">Send me a code</button></div>
<div id="f2" hidden><p>We sent a code to your email.</p><input id="code" inputmode="numeric" autocomplete="one-time-code" placeholder="The code"><button id="verify">Sign in</button></div>
<div id="f3" hidden><input id="dev" placeholder="login"><button id="devgo">Sign in (development)</button></div>
<p id="err" class="err"></p>
<script>
const $ = (id) => document.getElementById(id);
let loginId = null;
const post = (p, b) => fetch(p, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(b), credentials: "same-origin" }).then(async (r) => { const j = await r.json().catch(() => ({})); if (!r.ok) throw new Error(j.error || r.status); return j; });
fetch("/v1/auth").then((r) => r.json()).then((m) => { if (m.dev_login && !m.code) { $("f1").hidden = true; $("f3").hidden = false; } else if (m.dev_login) { $("f3").hidden = false; } });
$("send").onclick = () => post("/v1/auth/code", { login: $("login").value }).then((j) => { loginId = j.login_id; $("f1").hidden = true; $("f2").hidden = false; $("code").focus(); }).catch((e) => ($("err").textContent = e.message));
$("verify").onclick = () => post("/v1/auth/code/verify", { login_id: loginId, code: $("code").value.trim() }).then(() => location.reload()).catch((e) => ($("err").textContent = e.message));
$("devgo").onclick = () => post("/v1/auth/dev-login", { login: $("dev").value }).then(() => location.reload()).catch((e) => ($("err").textContent = e.message));
</script>"#;

/// `GET /oauth/authorize`: the user signs in, then allows the agent or not.
pub(crate) async fn authorize(
    State(app): State<Shared>,
    t: Ten,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let get = |k: &str| q.get(k).cloned().unwrap_or_default(); // fallback: a missing parameter is empty, refused just below
    if get("response_type") != "code" {
        return problem("response_type must be `code`.");
    }
    if get("code_challenge").is_empty() || get("code_challenge_method") != "S256" {
        return problem("The agent must use PKCE (code_challenge with S256).");
    }
    let client = oauth_job(&t, json!({ "op": "client", "client_id": get("client_id") })).await;
    if client.status != 200 {
        return problem(
            client.body["error_description"]
                .as_str()
                .unwrap_or("unknown agent"),
        );
    }
    let uri = get("redirect_uri");
    if !client.body["redirect_uris"]
        .as_array()
        .is_some_and(|a| a.iter().any(|u| u == &json!(uri)))
    {
        return problem("The address the agent asked to be sent back to is not one it registered.");
    }
    let name = client.body["client_name"]
        .as_str()
        .unwrap_or("An AI agent")
        .to_string();
    let host = crate::host_of(&headers);
    // signed in on the project (a session of this browser)?
    let who = match authenticate(&app, &t.0, &Method::GET, &headers).await {
        Ok(w) if w.kind == "session" => w,
        _ => {
            return page(
                "Sign in",
                &SIGN_IN
                    .replace("__AGENT__", &esc(&name))
                    .replace("__HOST__", &esc(&host)),
            )
        }
    };
    let me = ask_call(&t.0, who.clone(), Req::Me)
        .await
        .ok() // fallback: the user unknown: the page without their name
        .flatten()
        .map(|r| r.body)
        .unwrap_or(J::Null); // fallback: the page says "you" without a name
    let login = me["user"]
        .as_str()
        .filter(|l| !l.is_empty())
        .unwrap_or("you")
        .to_string();
    let caps = oauth_job(&t, json!({ "op": "caps", "user_id": who.user_id })).await;
    let max = caps.body["max"].as_str().unwrap_or("off").to_string();
    if caps.status != 200 || max == "off" {
        return problem("The admin of this project does not let your AI agents connect to it.");
    }
    let hidden: String = [
        "client_id",
        "redirect_uri",
        "state",
        "code_challenge",
        "scope",
        "resource",
    ]
    .iter()
    .map(|k| {
        format!(
            "<input type=\"hidden\" name=\"{k}\" value=\"{}\">",
            esc(&get(k))
        )
    })
    .collect();
    // what the user allows, within what the policy lets them: the data, the code
    let mut choices = String::new();
    if max == "write" || max == "code" {
        choices.push_str("<label><input type=\"checkbox\" name=\"write\" value=\"1\" checked> <span><b>Make changes to the data</b> as you: create and change records, run actions. What it does is in the history with its name.</span></label>");
    }
    if max == "code" {
        choices.push_str("<label><input type=\"checkbox\" name=\"code\" value=\"1\"> <span><b>Work on the code</b> of the app: read and change its files, run its checks and tests, deploy it. You may edit the code: it may too, only if you tick this.</span></label>");
    }
    if max == "read" {
        choices.push_str("<p>The admin of this project lets your agents read only.</p>");
    }
    let write = choices;
    page(
        "Allow the agent",
        &format!(
            "<h1>Connect {n} to {h}?</h1><p><b>{n}</b> will work in <b>{h}</b> as <b>{l}</b>, with your permissions: it may</p>\
<ul><li><b>read</b> what you may read: the records, their history, the model of the app</li></ul>\
<form method=\"post\" action=\"/oauth/authorize\">{write}{hidden}<input type=\"hidden\" name=\"csrf\" value=\"{c}\">\
<button name=\"allow\" value=\"1\">Allow</button><button class=\"no\" name=\"allow\" value=\"0\">Cancel</button></form>\
<p style=\"margin-top:16px;font-size:13px\">You can disconnect it at any time in the app: your account → AI agents.</p>",
            n = esc(&name),
            h = esc(&host),
            l = esc(&login),
            c = esc(who.csrf.as_deref().unwrap_or("")),
        ),
    )
}

/// `POST /oauth/authorize`: the user's choice; the agent is sent back with a code, or refused.
pub(crate) async fn allow(
    State(app): State<Shared>,
    t: Ten,
    headers: HeaderMap,
    Form(f): Form<HashMap<String, String>>,
) -> Response {
    let get = |k: &str| f.get(k).cloned().unwrap_or_default(); // fallback: a missing field is empty, refused just below
    let who = match authenticate(&app, &t.0, &Method::GET, &headers).await {
        Ok(w) if w.kind == "session" => w,
        _ => return problem("Your session ended: open the agent's link again."),
    };
    // the form of this page, sent from this site
    let same_site = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok()) // fallback: an Origin that is not text: as none, then refused below
        .is_none_or(|o| {
            o.trim_start_matches("https://")
                .trim_start_matches("http://")
                == crate::host_of(&headers)
        });
    if !same_site || who.csrf.as_deref() != Some(get("csrf").as_str()) || get("csrf").is_empty() {
        return problem("This form did not come from this page: open the agent's link again.");
    }
    let client = oauth_job(&t, json!({ "op": "client", "client_id": get("client_id") })).await;
    let uri = get("redirect_uri");
    if client.status != 200
        || !client.body["redirect_uris"]
            .as_array()
            .is_some_and(|a| a.iter().any(|u| u == &json!(uri)))
    {
        return problem("Unknown agent, or an address it did not register.");
    }
    let state = get("state");
    let sep = if uri.contains('?') { '&' } else { '?' };
    let iss = enc(&origin(&app, &headers));
    let back = if get("allow") != "1" {
        format!(
            "{uri}{sep}error=access_denied&state={}&iss={iss}",
            enc(&state)
        )
    } else {
        let mut scope = vec!["read"];
        if get("write") == "1" {
            scope.push("write");
        }
        if get("code") == "1" {
            scope.push("code");
        }
        let scope = scope.join(" ");
        let r = oauth_job(&t, json!({ "op": "code", "client_id": get("client_id"), "redirect_uri": uri, "code_challenge": get("code_challenge"), "scope": scope, "user_id": who.user_id })).await;
        if r.status != 200 {
            return problem(
                r.body["error_description"]
                    .as_str()
                    .or(r.body["error"].as_str())
                    .unwrap_or("the code could not be made"),
            );
        }
        format!(
            "{uri}{sep}code={}&state={}&iss={iss}",
            enc(r.body["code"].as_str().unwrap_or("")),
            enc(&state)
        )
    };
    let mut r = StatusCode::FOUND.into_response();
    if let Ok(v) = HeaderValue::from_str(&back) {
        r.headers_mut().insert(header::LOCATION, v);
    }
    r
}

/// `POST /v1/ai-agents`: the agents a user allowed, one disconnected, what agents may do.
pub(crate) async fn ai_agents(
    State(app): State<Shared>,
    t: Ten,
    method: Method,
    headers: HeaderMap,
    body: Option<axum::Json<J>>,
) -> Response {
    let who = match authenticate(&app, &t.0, &method, &headers).await {
        Ok(w) => w,
        Err(r) => return r,
    };
    let body = body.map(|b| b.0).unwrap_or_else(|| json!({ "op": "list" }));
    crate::call(&t.0, who, Req::AiAgents { body }).await
}

// ---- the MCP endpoint ------------------------------------------------------------------

/// What an agent may do now: what it was allowed (its token), within what the project's policy
/// lets its user's agents do (asked at every request: a stricter policy holds at once).
#[derive(Clone, Copy)]
struct Grants {
    write: bool,
    code: bool,
}

fn tools(g: Grants) -> J {
    let ro = json!({ "readOnlyHint": true, "openWorldHint": false });
    let mut t = vec![
        json!({ "name": "describe_model", "title": "The model of the app",
            "description": "The entities of the app with their fields (and types), actions, flows and rules; with `entity`, that entity only. Read it before querying or changing data: the names of entities and fields are those.",
            "inputSchema": { "type": "object", "properties": { "entity": { "type": "string", "description": "one entity, e.g. Order" } } }, "annotations": ro }),
        json!({ "name": "query", "title": "Query records",
            "description": "Records of an entity, like POST /v1/query: `where` is a TypeRule expression on the record (`state is Confirmed and total > 1000 EUR`), `fields` paths with dots (`customer.name`), `order_by`, `limit` (≤ 1000), `aggregates` ({\"total\": \"sum\"}), `group_by`. The answer has `base`: the transaction the data was read at.",
            "inputSchema": { "type": "object", "required": ["entity"], "properties": {
                "entity": { "type": "string" }, "where": { "type": "string" }, "fields": { "type": "array", "items": { "type": "string" } },
                "order_by": { "type": "array", "items": { "type": "object", "properties": { "field": { "type": "string" }, "desc": { "type": "boolean" } } } },
                "limit": { "type": "integer" }, "after": { "type": "string" }, "aggregates": { "type": "object" }, "group_by": { "type": "array", "items": { "type": "string" } }, "columns": { "type": "object" } } },
            "annotations": ro }),
        json!({ "name": "get_record", "title": "A record", "description": "One record with every field it shows, its actions and its state.",
            "inputSchema": { "type": "object", "required": ["entity", "id"], "properties": { "entity": { "type": "string" }, "id": { "type": "integer" } } }, "annotations": ro }),
        json!({ "name": "record_history", "title": "The history of a record", "description": "Every change of a record's fields: when, who, why (the cause), the value.",
            "inputSchema": { "type": "object", "required": ["entity", "id"], "properties": { "entity": { "type": "string" }, "id": { "type": "integer" }, "limit": { "type": "integer" } } }, "annotations": ro }),
        json!({ "name": "search", "title": "Search", "description": "Records whose text fields contain the words, across the entities.",
            "inputSchema": { "type": "object", "required": ["q"], "properties": { "q": { "type": "string" }, "limit": { "type": "integer" } } }, "annotations": ro }),
        json!({ "name": "diagram", "title": "A diagram of the app",
            "description": "kind `state` (subject Order.state: the states of a flow and what makes each transition), `sequence` (Order.submit: what an action sets in motion), `rules` (Order: a table), `formula` (Order.total: what it reads). Mermaid or Markdown text.",
            "inputSchema": { "type": "object", "required": ["kind", "subject"], "properties": { "kind": { "type": "string", "enum": ["state", "sequence", "rules", "formula"] }, "subject": { "type": "string" } } }, "annotations": ro }),
        json!({ "name": "explain_transaction", "title": "Why the data is what it is",
            "description": "A committed transaction: who asked what, and every field it wrote under the cause that wrote it; with `replay`, run again as it was, step by step (nothing saved). Or `why_not` with entity and id: why a reaction or an automatic transition of a record has not run.",
            "inputSchema": { "type": "object", "properties": { "tx": { "type": "integer" }, "replay": { "type": "boolean" }, "why_not": { "type": "object", "properties": { "entity": { "type": "string" }, "id": { "type": "integer" } } } } }, "annotations": ro }),
        json!({ "name": "integration_messages", "title": "What came in and went out",
            "description": "box `inbox`: the messages received by the inbounds (webhooks, pulls, emails, files), with their state and the transaction that handled them; `outbox`: the events emitted and how their delivery went; `captures`: what would have gone out where events are not sent (a fork, a draft, `typerule dev` set to capture): the HTTP request, the email, the file, the row, the label. With `id`, one of them with its body and its log. Without `box`, the overview: each inbound, outbound and connection, and how each connection's events go (live, capture, hold). Admins only.",
            "inputSchema": { "type": "object", "properties": { "box": { "type": "string", "enum": ["inbox", "outbox", "captures"] }, "id": { "type": "integer" }, "state": { "type": "string" }, "name": { "type": "string", "description": "an inbound (inbox) or an event (outbox, captures)" }, "limit": { "type": "integer" } } }, "annotations": ro }),
        json!({ "name": "replay_message", "title": "A message handled by the code of now, without saving",
            "description": "Runs the code deployed now on a message of the inbox (done or not), on the data as it is: what it would create, change and emit, or why it would be rejected. Nothing is written: to check a change of the code on real messages.",
            "inputSchema": { "type": "object", "required": ["id"], "properties": { "id": { "type": "integer" } } }, "annotations": ro }),
    ];
    let ops = json!({ "type": "array", "description": "operations, as POST /v1/tx: {\"op\": \"create\", \"entity\": \"Order\", \"values\": {…}, \"ref\": \"o\"}, {\"op\": \"update\", \"entity\": \"Order\", \"id\": 12, \"values\": {…}}, {\"op\": \"action\", \"entity\": \"Order\", \"id\": 12, \"action\": \"confirm\", \"args\": {…}}, {\"op\": \"delete\", …}",
        "items": { "type": "object" } });
    t.push(json!({ "name": "preview_transaction", "title": "Try a transaction",
        "description": "What a transaction would do, step by step (the actions and reactions it runs, every field it would write, how it would end), without saving anything. Use it before `transact`, and show the user what will change.",
        "inputSchema": { "type": "object", "required": ["ops"], "properties": { "ops": ops.clone() } }, "annotations": ro }));
    if g.code {
        t.extend(code_tools());
    }
    if g.write {
        t.push(json!({ "name": "transact", "title": "Make a transaction",
            "description": "Saves the operations as one transaction, as the user who connected you, with their permissions: all of it, or nothing if a rule refuses it. `base`: the transaction your reads were at (the `base` of a query or a record), required to change existing records — if others changed them since, it is refused with what they changed. Sent twice with the same `idempotency_key`, it is applied once.",
            "inputSchema": { "type": "object", "required": ["ops"], "properties": { "ops": ops, "base": { "type": "integer" }, "idempotency_key": { "type": "string" } } },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false } }));
        let w = json!({ "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false });
        t.push(json!({ "name": "receive_message", "title": "A message, as if it came",
            "description": "Keeps a message for an inbound (the body as the other system sends it: a webhook's JSON, a CSV) and handles it as if it had come, in a transaction of its own. Not in production: in a fork, a draft or `typerule dev`. Then `integration_messages` shows what it did and what would go out.",
            "inputSchema": { "type": "object", "required": ["inbound", "body"], "properties": { "inbound": { "type": "string" }, "body": { "type": "string" } } }, "annotations": w }));
        t.push(json!({ "name": "handle_again", "title": "A message handled again, for real",
            "description": "A message of the inbox (done, rejected or skipped) handled again by the code of now, writing what it does. Not in production.",
            "inputSchema": { "type": "object", "required": ["id"], "properties": { "id": { "type": "integer" } } }, "annotations": w }));
        t.push(json!({ "name": "set_stub", "title": "What the other side answers",
            "description": "Where events are captured, the outcome their outbound gets: `delivered` with a `reply` (the text the other side would answer, read by the outbound's `reply`) or `failed` with an `error`; no outcome: delivered with no reply. The reactions to the outcome run. Not in production.",
            "inputSchema": { "type": "object", "required": ["event"], "properties": { "event": { "type": "string" }, "outcome": { "type": "string", "enum": ["delivered", "failed"] }, "reply": { "type": "string" }, "error": { "type": "string" } } }, "annotations": w }));
    }
    json!(t)
}

/// The tools on the code of the project, for an agent allowed `code` whose user may edit it.
fn code_tools() -> Vec<J> {
    let ro = json!({ "readOnlyHint": true, "openWorldHint": false });
    vec![
        json!({ "name": "list_files", "title": "The files of the app", "description": "The files of the project's code (`.tr` modules, tests, interface files, typerule.toml).",
            "inputSchema": { "type": "object", "properties": {} }, "annotations": ro }),
        json!({ "name": "read_file", "title": "Read a file", "description": "The text of a file of the project.",
            "inputSchema": { "type": "object", "required": ["path"], "properties": { "path": { "type": "string" } } }, "annotations": ro }),
        json!({ "name": "write_file", "title": "Write a file", "description": "Writes a file of the project (all of its text): nothing runs until `deploy_code`. Check it with `check_code` first; the language's reference is in the resources (typerule://docs/…).",
            "inputSchema": { "type": "object", "required": ["path", "text"], "properties": { "path": { "type": "string" }, "text": { "type": "string" } } },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false } }),
        json!({ "name": "delete_file", "title": "Delete a file", "description": "Deletes a file of the project; nothing runs until `deploy_code`.",
            "inputSchema": { "type": "object", "required": ["path"], "properties": { "path": { "type": "string" } } },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false } }),
        json!({ "name": "check_code", "title": "Check the code", "description": "The compiler's messages on the files as they are now (errors and warnings, with file and line).",
            "inputSchema": { "type": "object", "properties": {} }, "annotations": ro }),
        json!({ "name": "run_tests", "title": "Run the tests", "description": "The project's tests, each on a fresh database: which pass, which fail and why.",
            "inputSchema": { "type": "object", "properties": {} }, "annotations": ro }),
        json!({ "name": "deploy_code", "title": "Deploy the code", "description": "Checks the code, runs the tests, tries the migration on the real data, then deploys: the app runs the new code. Ask the user before: say what changes. Stops at the first failure; nothing is half applied.",
            "inputSchema": { "type": "object", "required": ["message"], "properties": { "message": { "type": "string", "description": "what changes, and why" } } },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false } }),
    ]
}

fn result(text: String, error: bool) -> J {
    json!({ "content": [{ "type": "text", "text": text }], "isError": error })
}

async fn engine(t: &Ten, who: &typerule_store::auth::Principal, req: Req) -> J {
    match ask_call(&t.0, who.clone(), req).await {
        Ok(Some(r)) => {
            let text = serde_json::to_string_pretty(&r.body).unwrap_or_default(); // fallback: never, a value made here
            result(text, r.status >= 400)
        }
        Ok(None) => result(
            "the engine is not available: try again in a moment".into(),
            true,
        ),
        Err(_) => result(
            "not answered in time: if it was a change, send it again with the same idempotency_key"
                .into(),
            true,
        ),
    }
}

async fn call_tool(
    t: &Ten,
    who: &typerule_store::auth::Principal,
    g: Grants,
    name: &str,
    a: &J,
) -> J {
    let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
    let id = a["id"].as_u64().unwrap_or(0); // fallback: an id not given is 0, which no record has
    match name {
        "describe_model" => {
            let r = engine(t, who, Req::Model).await;
            match a["entity"].as_str() {
                // one entity of the model
                Some(e) => {
                    let all: J = serde_json::from_str(r["content"][0]["text"].as_str().unwrap_or("{}")).unwrap_or(J::Null); // fallback: the model as it came
                    let one = all["entities"].as_array().and_then(|es| es.iter().find(|x| x["name"] == json!(e)).cloned());
                    match one {
                        Some(x) => result(serde_json::to_string_pretty(&x).unwrap_or_default(), false), // fallback: never, a value made here
                        None => result(format!("no entity `{e}`"), true),
                    }
                }
                None => r,
            }
        }
        "query" => engine(t, who, Req::Query(a.clone())).await,
        "get_record" => engine(t, who, Req::Record { entity: s("entity"), id, base: None }).await,
        "record_history" => engine(t, who, Req::History { entity: s("entity"), id, limit: a["limit"].as_u64().map(|l| l.min(500) as usize), before: None }).await,
        "search" => engine(t, who, Req::SearchAll { q: s("q"), limit: a["limit"].as_u64().unwrap_or(20).min(100) as usize }).await,
        "diagram" => engine(t, who, Req::Diagram { kind: s("kind"), subject: s("subject") }).await,
        "explain_transaction" => {
            let body = match a.get("why_not") {
                Some(w) if w.is_object() => json!({ "op": "why-not", "entity": w["entity"], "id": w["id"] }),
                _ => json!({ "op": "tx", "tx": a["tx"], "replay": a["replay"] }),
            };
            engine(t, who, Req::Explain { body }).await
        }
        "preview_transaction" => engine(t, who, Req::Preview { body: json!({ "ops": a["ops"] }) }).await,
        "integration_messages" => {
            let b = s("box");
            let mut path = "/v1/integrations".to_string();
            if !b.is_empty() {
                path.push('/');
                path.push_str(&b);
            }
            if let Some(id) = a["id"].as_u64() {
                path.push_str(&format!("/{id}"));
            }
            let mut query = HashMap::new();
            for (k, q) in [("state", "state"), ("limit", "limit")] {
                if let Some(v) = a.get(k).filter(|v| !v.is_null()) {
                    query.insert(q.to_string(), v.to_string().trim_matches('"').to_string());
                }
            }
            if let Some(n) = a["name"].as_str() {
                query.insert(if b == "inbox" { "inbound" } else { "event" }.to_string(), n.to_string());
            }
            engine(t, who, Req::Outbox { method: "GET".into(), path, query, body: J::Null }).await
        }
        "replay_message" => {
            let path = format!("/v1/integrations/inbox/{}/replay", a["id"].as_u64().unwrap_or(0));
            engine(t, who, Req::Outbox { method: "POST".into(), path, query: HashMap::new(), body: json!({}) }).await
        }
        "receive_message" if g.write => {
            let r = engine(t, who, Req::Outbox { method: "POST".into(), path: "/v1/integrations/inbox/receive".into(), query: HashMap::new(), body: json!({ "inbound": a["inbound"], "body": a["body"] }) }).await;
            t.0.inbox.notify_one();
            r
        }
        "handle_again" if g.write => {
            let path = format!("/v1/integrations/inbox/{}/again", a["id"].as_u64().unwrap_or(0));
            let r = engine(t, who, Req::Outbox { method: "POST".into(), path, query: HashMap::new(), body: json!({}) }).await;
            t.0.inbox.notify_one();
            r
        }
        "set_stub" if g.write => {
            engine(t, who, Req::Outbox { method: "POST".into(), path: "/v1/integrations/stubs".into(), query: HashMap::new(), body: json!({ "event": a["event"], "outcome": a["outcome"], "reply": a["reply"], "error": a["error"] }) }).await
        }
        "transact" if g.write => {
            let key = a["idempotency_key"].as_str().map_or_else(|| format!("mcp-{}", typerule_store::auth::random_hex(12)), |k| format!("mcp-{k}"));
            let mut body = json!({ "ops": a["ops"] });
            if let Some(b) = a["base"].as_u64() {
                body["base"] = json!(b);
            }
            engine(t, who, Req::Tx { body, key }).await
        }
        "list_files" if g.code => engine(t, who, Req::DevFiles).await,
        "read_file" if g.code => engine(t, who, Req::DevRead { path: s("path") }).await,
        "write_file" if g.code => engine(t, who, Req::DevSave { path: s("path"), text: s("text") }).await,
        "delete_file" if g.code => engine(t, who, Req::DevDelete { path: s("path") }).await,
        "check_code" if g.code => engine(t, who, Req::DevCheck { buffers: json!({}) }).await,
        "run_tests" if g.code => engine(t, who, Req::DevTest { buffers: json!({}) }).await,
        "deploy_code" if g.code => engine(t, who, Req::DevCommit { message: s("message") }).await,
        "list_files" | "read_file" | "write_file" | "delete_file" | "check_code" | "run_tests" | "deploy_code" => {
            result("this agent was not allowed to work on the code: ask the user to connect it again ticking it".into(), true)
        }
        "transact" => result("this agent was allowed to read only: ask the user to connect it again allowing changes".into(), true),
        other => result(format!("no tool `{other}`"), true),
    }
}

fn rpc(id: &J, r: Result<J, (i64, String)>) -> J {
    match r {
        Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
        Err((code, message)) => {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
        }
    }
}

async fn one(
    t: &Ten,
    who: &typerule_store::auth::Principal,
    g: Grants,
    host: &str,
    m: &J,
) -> Option<J> {
    let id = m.get("id").cloned();
    let method = m["method"].as_str().unwrap_or("");
    let params = &m["params"];
    // a notification: nothing to answer
    let id = id?;
    let r = match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or("");
            let v = VERSIONS
                .iter()
                .find(|v| **v == asked)
                .copied()
                .unwrap_or(VERSIONS[0]);
            Ok(json!({
                "protocolVersion": v,
                "capabilities": { "tools": { "listChanged": false }, "resources": { "listChanged": false } },
                "serverInfo": { "name": "typerule", "title": format!("TypeRule · {host}"), "version": env!("CARGO_PKG_VERSION") },
                "instructions": "This is a TypeRule app: a business application whose data are records of entities, changed by transactions that its rules check. Start with describe_model. Read with query, get_record, record_history, search. Before changing anything, try it with preview_transaction and tell the user what it will do; then transact with the `base` of what you read. You act as the user who connected you, with their permissions; what you change is in the history with your name. The language's reference is in the resources.",
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools(g) })),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("");
            Ok(call_tool(t, who, g, name, &params["arguments"]).await)
        }
        "resources/list" => Ok(
            json!({ "resources": DOCS.iter().map(|(n, _)| json!({ "uri": format!("typerule://docs/{n}"), "name": n, "title": format!("TypeRule reference: {n}"), "mimeType": "text/markdown" })).collect::<Vec<_>>() }),
        ),
        "resources/read" => {
            let uri = params["uri"].as_str().unwrap_or("");
            match DOCS
                .iter()
                .find(|(n, _)| uri == format!("typerule://docs/{n}"))
            {
                Some((_, text)) => Ok(
                    json!({ "contents": [{ "uri": uri, "mimeType": "text/markdown", "text": text }] }),
                ),
                None => Err((-32002, format!("no resource `{uri}`"))),
            }
        }
        "prompts/list" => Ok(json!({ "prompts": [] })),
        other => Err((-32601, format!("no method `{other}`"))),
    };
    Some(rpc(&id, r))
}

fn unauthorized(app: &crate::App, headers: &HeaderMap, why: &str) -> Response {
    let mut r = json_response(401, json!({ "error": why }));
    let meta = format!(
        "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource\"",
        origin(app, headers)
    );
    if let Ok(v) = HeaderValue::from_str(&meta) {
        r.headers_mut().insert(header::WWW_AUTHENTICATE, v);
    }
    cors(r)
}

/// `POST /mcp`: a JSON-RPC message (or a batch) of an agent signed in with a bearer token.
pub(crate) async fn mcp(
    State(app): State<Shared>,
    t: Ten,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if headers.get(header::AUTHORIZATION).is_none() {
        return unauthorized(
            &app,
            &headers,
            "sign in: this project's OAuth server is in its resource metadata",
        );
    }
    let who = match authenticate(&app, &t.0, &Method::GET, &headers).await {
        Ok(w) => w,
        Err(_) => return unauthorized(&app, &headers, "invalid or expired token"),
    };
    let caps = oauth_job(&t, json!({ "op": "caps", "user_id": who.user_id })).await;
    let cap: Vec<&str> = caps.body["scopes"]
        .as_array()
        .map(|a| a.iter().filter_map(J::as_str).collect())
        .unwrap_or_default(); // fallback: refused just below
    if caps.status != 200 || cap.is_empty() {
        return cors(fail(
            403,
            "the admin of this project does not let your AI agents connect to it",
        ));
    }
    // an agent's token says what it was allowed; another token (`typerule token`) is its user's
    let granted = typerule_store::oauth_server::agent_scope(&who.name).unwrap_or_else(|| {
        let mut s = vec!["read"];
        if !who.read_only {
            s.push("write");
        }
        if caps.body["editor"] == json!(true) {
            s.push("code");
        }
        s.join(" ")
    });
    let has = |w: &str| granted.split(' ').any(|x| x == w) && cap.contains(&w);
    let g = Grants {
        write: has("write") && !who.read_only,
        code: has("code"),
    };
    let Ok(msg) = serde_json::from_slice::<J>(&body) else {
        return cors(json_response(
            400,
            json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "not JSON" } }),
        ));
    };
    let host = crate::host_of(&headers);
    let answer = match &msg {
        J::Array(batch) => {
            let mut out = Vec::new();
            for m in batch {
                if let Some(a) = one(&t, &who, g, &host, m).await {
                    out.push(a);
                }
            }
            (!out.is_empty()).then(|| J::Array(out))
        }
        m => one(&t, &who, g, &host, m).await,
    };
    match answer {
        Some(a) => cors(json_response(200, a)),
        None => cors(StatusCode::ACCEPTED.into_response()),
    }
}

/// `GET /mcp`: no stream of the server's own messages.
pub(crate) async fn mcp_get() -> Response {
    cors(
        (
            StatusCode::METHOD_NOT_ALLOWED,
            "this server answers POST only",
        )
            .into_response(),
    )
}
