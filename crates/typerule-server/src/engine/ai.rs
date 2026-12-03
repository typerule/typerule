//! The AI agents of the project (docs/reference/agents.md): the OAuth server they connect
//! through (typerule_store::oauth_server), the agents each user allowed and their revocation,
//! the admin's setting of what agents may do, and the two things the MCP endpoint asks of the
//! engine besides the API: a transaction tried without committing it (what it would do, step
//! by step) and a diagram of the code.

use super::*;
use typerule_store::oauth_server as oauth;

/// What agents may do in the project, as its admin set it: `off`, `read` or `write`.
pub(crate) const AGENTS_KEY: &str = "agents";

fn meta_get(c: &mut typerule_store::Conn, key: &str) -> Result<Option<String>, String> {
    Ok(c.query(
        "SELECT CAST(\"value\" AS TEXT) FROM \"_typerule_meta\" WHERE \"key\" = ?text",
        &[typerule_store::conn::Sql::Text(key.into())],
    )?
    .first()
    .and_then(|r| r[0].clone()))
}

impl Engine {
    /// What agents may do: `off`, `read`, `write` (when nobody set it).
    pub(super) fn agents_allowed(&mut self) -> Result<String, Fail> {
        let v = self
            .side(|c| meta_get(c, AGENTS_KEY))
            .map_err(|e| (500, e))?;
        Ok(match v.as_deref() {
            Some("off") => "off".into(),
            Some("read") => "read".into(),
            _ => "write".into(),
        })
    }

    /// The OAuth server's work: `{op: allowed | register | client | code | exchange | refresh, …}`. Only
    /// `code` acts for a user, whose id the HTTP layer took from the session that allowed it.
    pub(super) fn oauth(&mut self, op: &J) -> Reply {
        let s = |k: &str| op[k].as_str().unwrap_or("").to_string();
        let allowed = match self.agents_allowed() {
            Ok(a) => a,
            Err((st, m)) => return error(st, m),
        };
        if allowed == "off" {
            return error(
                403,
                "the admin of this project does not let AI agents connect to it",
            );
        }
        let r = match op["op"].as_str() {
            Some("allowed") => Ok(json!({ "allowed": allowed })),
            Some("register") => {
                let name = s("client_name");
                let uris: Vec<String> = op["redirect_uris"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|u| u.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default(); // fallback: none given, refused just below
                self.side(move |c| oauth::register(c, &name, &uris, now()))
                    .map(|cl| {
                        json!({
                            "client_id": cl.id,
                            "client_name": cl.name,
                            "redirect_uris": cl.redirect_uris,
                            "token_endpoint_auth_method": "none",
                            "grant_types": ["authorization_code", "refresh_token"],
                            "response_types": ["code"],
                        })
                    })
            }
            Some("client") => {
                let id = s("client_id");
                self.side(move |c| oauth::client(c, &id)).and_then(|cl| {
                    cl.map(|cl| json!({ "client_id": cl.id, "client_name": cl.name, "redirect_uris": cl.redirect_uris }))
                        .ok_or_else(|| "unknown client_id: the agent must register first".to_string())
                })
            }
            Some("code") => {
                let (id, uri, ch) = (s("client_id"), s("redirect_uri"), s("code_challenge"));
                // what the admin lets agents do bounds what a user may allow
                let scope = if allowed == "read" {
                    "read".to_string()
                } else {
                    s("scope")
                };
                let user = op["user_id"].as_u64().unwrap_or(0); // fallback: never, the HTTP layer sets it
                self.side(move |c| {
                    let cl = oauth::client(c, &id)?.ok_or("unknown client_id")?;
                    oauth::code(c, &cl, user, &uri, &ch, &scope, now())
                })
                .map(|code| json!({ "code": code }))
            }
            Some("exchange") => {
                let (code, id, uri, v) = (
                    s("code"),
                    s("client_id"),
                    s("redirect_uri"),
                    s("code_verifier"),
                );
                self.side(move |c| oauth::exchange(c, &code, &id, &uri, &v, now()))
                    .map(tokens)
            }
            Some("refresh") => {
                let (rt, id) = (s("refresh_token"), s("client_id"));
                self.side(move |c| oauth::refresh(c, &rt, &id, now()))
                    .map(tokens)
            }
            _ => Err("op: register, client, code, exchange or refresh".into()),
        };
        match r {
            Ok(b) => reply(200, b),
            Err(e) if e == "invalid_grant" => reply(400, json!({ "error": "invalid_grant" })),
            Err(e) => reply(
                400,
                json!({ "error": "invalid_request", "error_description": e }),
            ),
        }
    }

    /// `POST /v1/ai-agents`: the AI agents a user allowed (an admin: everyone's), one of them
    /// disconnected, the setting of what agents may do (an admin sets it).
    pub(super) fn ai_agents_api(&mut self, who: &Principal, body: &J) -> Result<Reply, Fail> {
        let admin = self.who(who)?.admin;
        let user = who.user_id;
        match body["op"].as_str() {
            None | Some("list") => {
                let mine = !admin || body["all"].as_bool() != Some(true);
                let list = self
                    .side(move |c| oauth::connected(c, mine.then_some(user), now()))
                    .map_err(|e| (500, e))?;
                Ok(reply(
                    200,
                    json!({ "agents": list, "allowed": self.agents_allowed()?, "admin": admin }),
                ))
            }
            Some("disconnect") => {
                let id = body["client_id"].as_str().unwrap_or("").to_string();
                let everyone = admin && body["all"].as_bool() == Some(true);
                let n = self
                    .side(move |c| oauth::disconnect(c, &id, (!everyone).then_some(user)))
                    .map_err(|e| (500, e))?;
                Ok(reply(200, json!({ "revoked": n })))
            }
            Some("allow") => {
                if !admin {
                    return Err((
                        403,
                        "only who may edit `User.roles` sets what AI agents may do".into(),
                    ));
                }
                let v = match body["allowed"].as_str() {
                    Some(v @ ("off" | "read" | "write")) => v.to_string(),
                    _ => return Err((400, "`allowed`: off, read or write".into())),
                };
                let set = v.clone();
                self.side(move |c| {
                    c.exec(
                        "INSERT INTO \"_typerule_meta\" (\"key\", \"value\") VALUES (?text, ?text) ON CONFLICT (\"key\") DO UPDATE SET \"value\" = excluded.\"value\"",
                        &[typerule_store::conn::Sql::Text(AGENTS_KEY.into()), typerule_store::conn::Sql::Text(set)],
                    )
                    .map(|_| ())
                })
                .map_err(|e| (500, e))?;
                // a stricter setting holds for the agents connected before it
                if v != "write" {
                    let off = v == "off";
                    self.side(move |c| {
                        c.exec(
                            if off {
                                "UPDATE \"_typerule_tokens\" SET \"revoked\" = ?boolean WHERE \"kind\" IN ('agent', 'agent-refresh')"
                            } else {
                                "UPDATE \"_typerule_tokens\" SET \"read_only\" = ?boolean WHERE \"kind\" IN ('agent', 'agent-refresh')"
                            },
                            &[typerule_store::conn::Sql::Bool(true)],
                        )
                        .map(|_| ())
                    })
                    .map_err(|e| (500, e))?;
                }
                Ok(reply(200, json!({ "allowed": v })))
            }
            _ => Err((400, "`op`: list, disconnect or allow".into())),
        }
    }

    /// A diagram of the code that runs (the MCP's `diagram`): for any user, like the model.
    pub(super) fn diagram(&mut self, kind: &str, subject: &str) -> Result<Reply, Fail> {
        let checked = self.checked.clone();
        let model = checked.model.as_ref().unwrap();
        let project = Project::from_sources(&self.root, self.files.clone());
        typerule_analysis::graphs::diagram(&project, model, &checked.report, kind, subject, None)
            .map(|d| reply(200, json!({ "text": d.text(), "diagram": d })))
            .map_err(|e| (404, e))
    }

    /// `/v1/tx` tried without committing (the MCP's `preview_transaction`): what it would do,
    /// step by step, and how it would end; nothing written.
    pub(super) fn preview(&mut self, who: &Principal, body: &J) -> Result<Reply, Fail> {
        let Some(ops) = body["ops"].as_array().cloned() else {
            return Err((400, "`ops` is required".into()));
        };
        let checked = self.checked.clone();
        let model = checked.model.as_ref().unwrap();
        let mut i = self.interp(model, Some(who), None)?;
        i.recorder = Some(typerule_runtime::Recorder::default());
        let r = i.with_cause("a preview: nothing is saved".into(), |i| {
            i.transaction(|i| typerule_api::apply_ops(i, model, &ops).map(|_| ()))
        });
        let rec = i.recorder.take().unwrap_or_default(); // fallback: never, set above
        Ok(reply(
            200,
            json!({
                "would": match &r { Ok(()) => "commit".to_string(), Err(e) => format!("be refused: {}", describe(e.clone())) },
                "steps": rec.text(),
                "sequence": typerule_runtime::sequence_of(model, &rec, "a preview"),
            }),
        ))
    }
}

fn tokens(t: oauth::Tokens) -> J {
    json!({
        "access_token": t.access,
        "token_type": "Bearer",
        "expires_in": t.expires_in,
        "refresh_token": t.refresh,
        "scope": t.scope,
    })
}
