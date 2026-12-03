//! The AI agents of the project (docs/reference/agents.md): the OAuth server they connect
//! through (typerule_store::oauth_server), the agents each user allowed and their revocation,
//! the admin's policy of what agents may do (a level for everyone, a ceiling for some roles),
//! and the two things the MCP endpoint asks of the engine besides the API: a transaction tried
//! without committing it (what it would do, step by step) and a diagram of the code.

use super::*;
use typerule_store::oauth_server as oauth;

/// What agents may do in the project, as its admin set it (`_typerule_meta`): a level for
/// everyone and, for some roles, a ceiling — `{"default": "code", "roles": {"Clerk": "read"}}`.
pub(crate) const AGENTS_KEY: &str = "agents";

/// The levels, from nothing to everything: each includes the ones before it.
const LEVELS: &[&str] = &["off", "read", "write", "code"];

fn rank(level: &str) -> usize {
    LEVELS.iter().position(|l| *l == level).unwrap_or(0) // fallback: an unknown level is off
}

pub(super) fn meta_get(c: &mut typerule_store::Conn, key: &str) -> Result<Option<String>, String> {
    Ok(c.query(
        "SELECT CAST(\"value\" AS TEXT) FROM \"_typerule_meta\" WHERE \"key\" = ?text",
        &[typerule_store::conn::Sql::Text(key.into())],
    )?
    .first()
    .and_then(|r| r[0].clone()))
}

/// The policy: what agents may do by default, and the ceiling of some roles.
#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct Policy {
    pub default: String,
    pub roles: std::collections::BTreeMap<String, String>,
}

impl Policy {
    fn read(v: Option<&str>) -> Policy {
        let mut p = Policy {
            default: "code".into(),
            roles: Default::default(),
        };
        match v {
            // as written before roles had a ceiling: the level for everyone
            Some(l @ ("off" | "read" | "write" | "code")) => p.default = l.into(),
            Some(j) => {
                if let Ok(v) = serde_json::from_str::<J>(j) {
                    if let Some(d) = v["default"].as_str().filter(|d| LEVELS.contains(d)) {
                        p.default = d.into();
                    }
                    if let Some(r) = v["roles"].as_object() {
                        for (role, l) in r {
                            if let Some(l) = l.as_str().filter(|l| LEVELS.contains(l)) {
                                p.roles.insert(role.clone(), l.into());
                            }
                        }
                    }
                }
            }
            None => {}
        }
        p
    }

    /// The most any user may get: nothing only when everything is off.
    fn most(&self) -> usize {
        self.roles
            .values()
            .map(|l| rank(l))
            .chain([rank(&self.default)])
            .max()
            .unwrap_or(0) // fallback: never, the default is there
    }
}

/// The scopes of a level: `write` → read, write.
pub(crate) fn scopes_of(level: &str) -> &'static [&'static str] {
    match level {
        "code" => &["read", "write", "code"],
        "write" => &["read", "write"],
        "read" => &["read"],
        _ => &[],
    }
}

pub(super) fn set_meta(
    c: &mut typerule_store::Conn,
    key: &str,
    value: String,
) -> Result<(), String> {
    c.exec(
        "INSERT INTO \"_typerule_meta\" (\"key\", \"value\") VALUES (?text, ?text) ON CONFLICT (\"key\") DO UPDATE SET \"value\" = excluded.\"value\"",
        &[
            typerule_store::conn::Sql::Text(key.into()),
            typerule_store::conn::Sql::Text(value),
        ],
    )
    .map(|_| ())
}

impl Engine {
    pub(super) fn agents_policy(&mut self) -> Result<Policy, Fail> {
        let v = self
            .side(|c| meta_get(c, AGENTS_KEY))
            .map_err(|e| (500, e))?;
        Ok(Policy::read(v.as_deref()))
    }

    /// What an agent of `user` may do at most: the default, unless one of the user's roles has
    /// a ceiling, then the lowest of those (a role kept out wins); the code only for who may
    /// edit it. With whether the user may edit the code.
    pub(super) fn agent_cap(&mut self, user: u64) -> Result<(String, bool), Fail> {
        let policy = self.agents_policy()?;
        let p = Principal {
            user_id: user,
            read_only: false,
            kind: "token".into(),
            csrf: None,
            name: "agent policy".into(),
        };
        let roles = self.who(&p)?.roles;
        let capped: Vec<usize> = roles
            .iter()
            .filter_map(|r| policy.roles.get(r))
            .map(|l| rank(l))
            .collect();
        let mut level = capped
            .into_iter()
            .min()
            .unwrap_or_else(|| rank(&policy.default));
        let editor = self.editor_login(&p).is_ok();
        if level == rank("code") && !editor {
            level = rank("write");
        }
        Ok((LEVELS[level].to_string(), editor))
    }

    /// The OAuth server's work: `{op: caps | register | client | code | exchange | refresh, …}`.
    /// `caps` and `code` are about a user, whose id the HTTP layer took from the session (or
    /// the token) of that user.
    pub(super) fn oauth(&mut self, op: &J) -> Reply {
        let s = |k: &str| op[k].as_str().unwrap_or("").to_string();
        let policy = match self.agents_policy() {
            Ok(p) => p,
            Err((st, m)) => return error(st, m),
        };
        if policy.most() == 0 {
            return error(
                403,
                "the admin of this project does not let AI agents connect to it",
            );
        }
        let user = op["user_id"].as_u64().unwrap_or(0); // fallback: no user: no role, the default
        let r = match op["op"].as_str() {
            Some("caps") => match self.agent_cap(user) {
                Ok((max, editor)) => {
                    Ok(json!({ "max": max, "editor": editor, "scopes": scopes_of(&max) }))
                }
                Err((_, m)) => Err(m),
            },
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
                // what the policy lets this user's agents do bounds what the user allowed
                let cap = match self.agent_cap(user) {
                    Ok((max, _)) => scopes_of(&max),
                    Err((st, m)) => return error(st, m),
                };
                if cap.is_empty() {
                    return error(
                        403,
                        "the admin of this project does not let your agents connect to it",
                    );
                }
                let asked = s("scope");
                let scope = cap
                    .iter()
                    .copied()
                    .filter(|c| *c == "read" || asked.split([' ', '+']).any(|a| a == *c))
                    .collect::<Vec<_>>()
                    .join(" ");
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
            _ => Err("op: caps, register, client, code, exchange or refresh".into()),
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

    /// `POST /v1/ai-agents`: the agents a user allowed (an admin: everyone's), one of them
    /// disconnected, the policy of what agents may do (an admin sets it).
    pub(super) fn ai_agents_api(&mut self, who: &Principal, body: &J) -> Result<Reply, Fail> {
        let admin = self.who(who)?.admin;
        let user = who.user_id;
        match body["op"].as_str() {
            None | Some("list") => {
                let mine = !admin || body["all"].as_bool() != Some(true);
                let list = self
                    .side(move |c| oauth::connected(c, mine.then_some(user), now()))
                    .map_err(|e| (500, e))?;
                let policy = self.agents_policy()?;
                let (max, editor) = self.agent_cap(user)?;
                let checked = self.checked.clone();
                let roles: Vec<String> = checked
                    .model
                    .as_ref()
                    .map(|m| m.roles.iter().map(|r| r.name.clone()).collect())
                    .unwrap_or_default(); // fallback: never, the model is there
                Ok(reply(
                    200,
                    json!({ "agents": list, "policy": policy, "roles": roles, "max": max, "editor": editor, "admin": admin }),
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
                let mut policy = self.agents_policy()?;
                // `allowed`: the level for everyone, as before roles had a ceiling
                if let Some(d) = body["default"].as_str().or(body["allowed"].as_str()) {
                    if !LEVELS.contains(&d) {
                        return Err((400, "a level: off, read, write or code".into()));
                    }
                    policy.default = d.into();
                }
                if let Some(r) = body["roles"].as_object() {
                    policy.roles.clear();
                    for (role, l) in r {
                        match l.as_str() {
                            Some(l) if LEVELS.contains(&l) => {
                                policy.roles.insert(role.clone(), l.into());
                            }
                            // no ceiling for this role
                            None | Some("") => {}
                            Some(other) => {
                                return Err((
                                    400,
                                    format!(
                                    "`{role}`: {other} is not a level (off, read, write or code)"
                                ),
                                ))
                            }
                        }
                    }
                }
                let text = json!({ "default": policy.default, "roles": policy.roles }).to_string();
                self.side(move |c| set_meta(c, AGENTS_KEY, text))
                    .map_err(|e| (500, e))?;
                Ok(reply(200, json!({ "policy": policy })))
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
