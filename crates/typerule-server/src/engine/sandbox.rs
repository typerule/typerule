//! Trying the integrations where nothing must reach the other systems (docs/reference/
//! connections.md, "Trying integrations"): a preview, a fork, a draft of TypeRule Cloud, and
//! `typerule dev`.
//!
//! - **Out**: each connection is `live` (sent), `capture` (run up to the request and kept,
//!   typerule_store::captures, instead of sent) or `hold` (left in the outbox). Where events go
//!   out (production, `typerule dev` with its values) every connection is live, and in
//!   production nothing else can be chosen; elsewhere capture is the default. A captured event
//!   gets the outcome of its outbound's stub: delivered (with the reply chosen, read by `reply`)
//!   or failed, so that the reactions to its outcome run as they would.
//! - **In**: a message received again by the code of now, without writing (replay), or for real
//!   (handled again); a message typed or pasted, kept and handled as if it came; a message and
//!   what its handling emitted saved as a test of the project.
//!
//! The choices are the project's data (`_typerule_meta`: `delivery_modes`, `delivery_stubs`),
//! copied with it to a fork and set there.

use super::*;

pub(crate) const MODES_KEY: &str = "delivery_modes";
pub(crate) const STUBS_KEY: &str = "delivery_stubs";

/// How the events of each connection go, and the stubs of the outbounds.
#[derive(Clone, Debug, Default)]
pub struct Modes {
    /// production: every connection live, whatever is set
    pub production: bool,
    /// the values to send are here (production, `typerule dev` with its `.env`): live is the
    /// default, else capture
    pub delivers: bool,
    pub connections: HashMap<String, String>,
    /// per event: `{"outcome": "delivered" | "failed", "reply"?: text, "error"?: text}`
    pub stubs: HashMap<String, J>,
}

impl Modes {
    /// `live`, `capture` or `hold`, for a connection.
    pub fn of(&self, connection: &str) -> &str {
        if self.production {
            return "live";
        }
        match self.connections.get(connection).map(String::as_str) {
            Some(m @ ("live" | "capture" | "hold")) => m,
            _ if self.delivers => "live",
            _ => "capture",
        }
    }

    /// The outcome a captured event of `event` gets: the stub, else delivered with no reply.
    pub fn outcome(&self, event: &str) -> (typerule_store::deliveries::Outcome, Option<String>) {
        let s = self.stubs.get(event);
        match s.and_then(|s| s["outcome"].as_str()) {
            Some("failed") => (
                typerule_store::deliveries::Outcome::Failed {
                    error: s
                        .and_then(|s| s["error"].as_str())
                        .unwrap_or("failed (the stub of the outbound)")
                        .to_string(),
                },
                None,
            ),
            _ => (
                typerule_store::deliveries::Outcome::Delivered,
                s.and_then(|s| s["reply"].as_str()).map(str::to_string),
            ),
        }
    }
}

fn parsed_map(v: Option<String>) -> HashMap<String, J> {
    v.and_then(|v| serde_json::from_str::<HashMap<String, J>>(&v).ok()) // fallback: none set
        .unwrap_or_default() // fallback: none set: the defaults
}

impl Engine {
    /// Where the events of this project may go (`Job::DeliveryModes`).
    pub(super) fn delivery_modes(&mut self) -> Modes {
        let read = |s: &mut Self, k: &'static str| s.side(move |c| super::ai::meta_get(c, k));
        let modes = read(self, MODES_KEY).ok().flatten(); // fallback: unreadable: the defaults
        let stubs = read(self, STUBS_KEY).ok().flatten(); // fallback: as above
        Modes {
            production: self.delivers && !self.watch,
            delivers: self.delivers,
            connections: parsed_map(modes)
                .into_iter()
                .filter_map(|(k, v)| v.as_str().map(|m| (k, m.to_string())))
                .collect(),
            stubs: parsed_map(stubs),
        }
    }

    /// A capture written (`Job::Capture`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn capture(
        &mut self,
        event_id: u64,
        event: String,
        connection: String,
        kind: String,
        request: J,
        outcome: J,
    ) -> Result<(), String> {
        let at = now().format("%Y-%m-%dT%H:%M:%S").to_string();
        self.side(move |c| {
            typerule_store::captures::record(
                c,
                event_id,
                &event,
                &connection,
                &kind,
                &at,
                &request,
                &outcome,
            )
        })
        .map(|_| ())
    }

    /// The parts of `/v1/integrations` about trying them (the caller is an admin): `None` for
    /// the others.
    pub(super) fn sandbox_api(
        &mut self,
        who: &Principal,
        parts: &[&str],
        query: &HashMap<String, String>,
        body: &J,
    ) -> Option<Result<Reply, Fail>> {
        let modes = self.delivery_modes();
        let not_here = || -> Fail {
            (
                409,
                "in production, messages are handled as they come and events go out: try it in a preview, a fork, a draft or `typerule dev`".into(),
            )
        };
        let by = format!("user:{}", who.user_id);
        let at = now().format("%Y-%m-%dT%H:%M:%S").to_string();
        let r = match parts {
            ["captures"] => {
                let event = query.get("event").cloned();
                let id = query.get("event_id").and_then(|i| i.parse().ok()); // fallback: not a number: every event
                let limit = query
                    .get("limit")
                    .and_then(|l| l.parse().ok()) // fallback: not a number: the latest hundred
                    .unwrap_or(100); // fallback: the latest hundred
                self.side(move |c| typerule_store::captures::list(c, event.as_deref(), id, limit))
                    .map(|l| reply(200, json!({ "captures": l })))
                    .map_err(|e| (500, e))
            }
            ["captures", id] => match id.parse::<u64>() {
                Ok(id) => match self.side(move |c| typerule_store::captures::get(c, id)) {
                    Ok(Some(c)) => Ok(reply(200, c)),
                    Ok(None) => Err((404, "no such capture".into())),
                    Err(e) => Err((500, e)),
                },
                Err(_) => Err((404, "no such capture".into())),
            },
            ["modes"] if body.is_null() || body.as_object().is_some_and(|o| o.is_empty()) => {
                let checked = self.checked.clone();
                let connections: Vec<J> =
                    checked
                        .model
                        .as_ref()
                        .map(|m| {
                            m.manifest
                            .connections
                            .iter()
                            .map(|c| {
                                // the kind's name only (`http`, `smtp`), never its settings
                                let kind = format!("{:?}", c.kind);
                                let kind = kind.split(|x: char| !x.is_alphanumeric()).next().unwrap_or("").to_lowercase(); // fallback: never empty, a variant's name
                                json!({ "name": c.name, "kind": kind, "mode": modes.of(&c.name) })
                            })
                            .collect()
                        })
                        .unwrap_or_default(); // fallback: no model, no connection
                Ok(reply(
                    200,
                    json!({ "production": modes.production, "delivers": modes.delivers, "connections": connections, "stubs": modes.stubs }),
                ))
            }
            ["modes"] => {
                if modes.production {
                    return Some(Err(not_here()));
                }
                let name = body["connection"].as_str().unwrap_or("").to_string();
                let mode = body["mode"].as_str().unwrap_or("");
                if !matches!(mode, "live" | "capture" | "hold") {
                    return Some(Err((400, "a mode: live, capture or hold".into())));
                }
                let mut all = modes.connections.clone();
                all.insert(name.clone(), mode.to_string());
                let text = json!(all).to_string();
                self.side(move |c| super::ai::set_meta(c, MODES_KEY, text))
                    .map(|_| reply(200, json!({ "connection": name, "mode": mode })))
                    .map_err(|e| (500, e))
            }
            ["stubs"] => {
                if modes.production {
                    return Some(Err(not_here()));
                }
                let event = body["event"].as_str().unwrap_or("").to_string();
                let mut all = modes.stubs.clone();
                match body["outcome"].as_str() {
                    None | Some("") => {
                        all.remove(&event);
                    }
                    Some(o @ ("delivered" | "failed")) => {
                        all.insert(
                            event.clone(),
                            json!({ "outcome": o, "reply": body["reply"], "error": body["error"] }),
                        );
                    }
                    Some(_) => return Some(Err((400, "an outcome: delivered or failed".into()))),
                }
                let text = json!(all).to_string();
                self.side(move |c| super::ai::set_meta(c, STUBS_KEY, text))
                    .map(|_| reply(200, json!({ "event": event, "stub": all.get(&event) })))
                    .map_err(|e| (500, e))
            }
            ["inbox", id, "replay"] => {
                let Ok(id) = id.parse::<u64>() else {
                    return Some(Err((404, "no such message".into())));
                };
                let checked = self.checked.clone();
                let model = checked.model.as_ref()?;
                typerule_store::ops::inbox_dry_run(&self.url, model, &checked.report, &[id], now())
                    .map(|lines| reply(200, json!({ "id": id, "lines": lines })))
                    .map_err(|e| (500, e))
            }
            ["inbox", id, "again"] => {
                if modes.production {
                    return Some(Err(not_here()));
                }
                let Ok(id) = id.parse::<u64>() else {
                    return Some(Err((404, "no such message".into())));
                };
                match self
                    .side(move |c| typerule_store::deliveries::inbox_again(c, &[id], &at, &by))
                {
                    Ok(0) => Err((409, format!("message {id} is waiting already"))),
                    Ok(_) => Ok(reply(200, json!({ "id": id, "done": "again" }))),
                    Err(e) => Err((500, e)),
                }
            }
            ["inbox", "receive"] => {
                if modes.production {
                    return Some(Err(not_here()));
                }
                let checked = self.checked.clone();
                let model = checked.model.as_ref()?;
                let name = body["inbound"].as_str().unwrap_or("");
                let Some(i) = model.inbounds.iter().find(|i| i.name == name) else {
                    return Some(Err((404, format!("no inbound `{name}`"))));
                };
                let text = body["body"].as_str().unwrap_or("");
                if text.is_empty() {
                    return Some(Err((400, "the message's body is empty".into())));
                }
                let (status, mut out) = self.keep_message(i, &i.connection, text, &at);
                out["by_hand"] = json!(true);
                crate::ops!(
                    "info",
                    "inbox",
                    "a message for {} typed by {by}: {}",
                    i.name,
                    out
                );
                Ok(reply(status, out))
            }
            ["inbox", id, "test"] => {
                let Ok(id) = id.parse::<u64>() else {
                    return Some(Err((404, "no such message".into())));
                };
                self.save_as_test(who, id)
            }
            _ => return None,
        };
        Some(r)
    }

    /// A message received and what its handling emitted, as a test of the project: the body in
    /// `tests/inbox/<inbound>-<id>.json` (or `.txt`), and `tests/inbox/<inbound>-<id>.test.tr`
    /// receiving it and expecting those events. Written in the project's files, for who may
    /// edit the code; the test's path.
    fn save_as_test(&mut self, who: &Principal, id: u64) -> Result<Reply, Fail> {
        self.editor_login(who)?;
        let checked = self.checked.clone();
        let model = checked
            .model
            .as_ref()
            .ok_or((503, "the app is not ready".to_string()))?;
        let m = typerule_store::deliveries::inbox(&mut self.conn, None)
            .map_err(|e| (500, e))?
            .into_iter()
            .find(|m| m.id == id)
            .ok_or((404, "no such message".to_string()))?;
        let _known = model.inbounds.iter().find(|i| i.name == m.inbound).ok_or((
            409,
            format!("no inbound `{}` in the code of now", m.inbound),
        ))?;
        // what its handling emitted (when it was handled)
        let emitted: Vec<String> = match m.tx {
            Some(tx) => {
                let mut names: Vec<String> = self
                    .outbox_rows()
                    .map_err(|e| (500, e))?
                    .into_iter()
                    .filter(|e| e.tx == tx)
                    .map(|e| e.event)
                    .collect();
                names.dedup();
                names
            }
            None => vec![],
        };
        let slug: String = m
            .inbound
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let ext = if serde_json::from_str::<J>(&m.body).is_ok() {
            "json"
        } else if m.body.trim_start().starts_with('<') {
            "xml"
        } else {
            "txt"
        };
        let data = format!("tests/inbox/{slug}-{id}.{ext}");
        let test = format!("tests/inbox/{slug}-{id}.test.tr");
        let mut code = String::new();
        code.push_str(&format!(
            "# Message {id} of `{}` as it came ({}), and what its handling emitted then.\n# Remove the personal data from {data} before committing it.\n\n",
            m.inbound, m.received_at
        ));
        code.push_str(&format!("test \"{} {id} is handled\":\n", m.inbound));
        code.push_str(&format!("    receive {} file \"{data}\"\n", m.inbound));
        if emitted.is_empty() {
            code.push_str("    # nothing was emitted when it came: say what it should do\n");
        }
        for e in &emitted {
            code.push_str(&format!("    expect sent {e}\n"));
        }
        if m.state == "rejected" {
            code = code.replace(
                &format!("    receive {} file", m.inbound),
                &format!(
                    "    # it was rejected when it came: {}\n    receive {} file",
                    m.error.clone().unwrap_or_default(), // fallback: a rejection without its error
                    m.inbound
                ), // fallback: a rejection without its error
            );
        }
        for (path, text) in [(&data, &m.body), (&test, &code)] {
            let p = self.root.join(path);
            if p.exists() {
                return Err((409, format!("{path} exists already")));
            }
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d).map_err(|e| (500, e.to_string()))?;
            }
            std::fs::write(&p, text).map_err(|e| (500, e.to_string()))?;
        }
        self.dev_generation += 1;
        Ok(reply(
            200,
            json!({ "test": test, "data": data, "expects": emitted }),
        ))
    }
}
