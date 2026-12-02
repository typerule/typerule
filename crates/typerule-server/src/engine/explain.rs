//! `POST /v1/explain` (docs/reference/http-api.md#explain): why the data is what it is.
//!
//! - `{"op": "tx", "tx": 812}`: a committed transaction: who asked what, and who wrote each
//!   field (the request, its action and every value, old → new, under the cause that wrote it),
//!   from what the commit kept (`_typerule_requests`); with `"replay": true`, the transaction run
//!   again as it was (on the data before it, its clock, its seed, what it was asked), step by
//!   step, nothing committed: the actions, reactions, automatic transitions and conditions it
//!   went through;
//! - `{"op": "why-not", "entity": "Order", "id": 12}`: why a reaction or an automatic
//!   transition of a record has not run: each condition with its value now and the values of the
//!   fields it reads, and whether the sweep parked the record.
//!
//! For who may see the integrations (an admin) or edit the code.

use super::*;
use typerule_store::conn::Sql;

/// The most writes a transaction's explanation lists.
const MAX_WRITES: usize = 500;

impl Engine {
    pub(super) fn explain(&mut self, who: &Principal, body: &J) -> Result<Reply, Fail> {
        let admin = self.who(who)?.admin;
        if !admin && self.editor_login(who).is_err() {
            return Err((
                403,
                "only who may edit `User.roles` or the code sees why the data is what it is".into(),
            ));
        }
        match body["op"].as_str() {
            Some("tx") => {
                let tx = body["tx"]
                    .as_u64()
                    .ok_or((400, "`tx`: the number of a transaction".to_string()))?;
                let mut out = self.explain_commit(tx)?;
                if body["replay"].as_bool() == Some(true) {
                    out["replay"] = self.replay(who, tx, &out)?;
                }
                Ok(reply(200, out))
            }
            Some("why-not") => {
                let ent = body["entity"]
                    .as_str()
                    .ok_or((400, "`entity`".to_string()))?
                    .to_string();
                let id = body["id"]
                    .as_u64()
                    .ok_or((400, "`id`: the record".to_string()))?;
                Ok(reply(200, self.why_not(who, &ent, id)?))
            }
            _ => Err((400, "`op`: tx or why-not".into())),
        }
    }

    /// What the commit of `tx` kept: its row, its request, its writes by origin.
    fn explain_commit(&mut self, tx: u64) -> Result<J, Fail> {
        let e500 = |e: String| (500, e);
        let t = Sql::Int(tx as i64);
        let commit = self
            .conn
            .query(
                "SELECT \"at\", CAST(\"user_id\" AS TEXT), \"cause\" FROM \"_typerule_commits\" WHERE \"tx\" = ?bigint",
                std::slice::from_ref(&t),
            )
            .map_err(e500)?;
        let Some(c) = commit.first() else {
            return Err((404, format!("no transaction {tx}")));
        };
        let req = self
            .conn
            .query(
                "SELECT \"summary\", \"params\" FROM \"_typerule_requests\" WHERE \"tx\" = ?bigint",
                std::slice::from_ref(&t),
            )
            .map_err(e500)?;
        let summary: J = req
            .first()
            .and_then(|r| r[0].as_deref())
            .and_then(|s| serde_json::from_str(s).ok()) // fallback: a transaction before version 20 kept no summary
            .unwrap_or(J::Null);
        let params: Option<J> = req
            .first()
            .and_then(|r| r[1].as_deref())
            .and_then(|s| serde_json::from_str(s).ok()); // fallback: none kept, or erased with the record
        let rows = self
            .conn
            .query(
                &format!("SELECT CAST(h.\"record_id\" AS TEXT), h.\"field\", h.\"value\", (SELECT p.\"value\" FROM \"_typerule_history\" p WHERE p.\"record_id\" = h.\"record_id\" AND p.\"field\" = h.\"field\" AND p.\"tx\" < h.\"tx\" ORDER BY p.\"seq\" DESC LIMIT 1), (SELECT r.\"entity\" FROM \"_typerule_records\" r WHERE r.\"id\" = h.\"record_id\") FROM \"_typerule_history\" h WHERE h.\"tx\" = ?bigint ORDER BY h.\"seq\" LIMIT {}", MAX_WRITES + 1),
                std::slice::from_ref(&t),
            )
            .map_err(e500)?;
        let origin_of = |id: &str, field: &str| -> String {
            match &summary["origins"] {
                J::Object(m) if m.contains_key("all") => {
                    m["all"].as_str().unwrap_or("").to_string()
                }
                J::Object(m) => {
                    let key = format!("{id}.{field}");
                    m.iter()
                        .find(|(_, fs)| {
                            fs.as_array()
                                .is_some_and(|a| a.iter().any(|f| f == &json!(key)))
                        })
                        .map_or_else(String::new, |(o, _)| o.clone())
                }
                _ => String::new(),
            }
        };
        let mut groups: Vec<(String, Vec<J>)> = Vec::new();
        for r in rows.iter().take(MAX_WRITES) {
            let id = r[0].clone().unwrap_or_default(); // fallback: never, the column is NOT NULL
            let field = r[1].clone().unwrap_or_default(); // fallback: never, the column is NOT NULL
            let origin = origin_of(&id, &field);
            let w = json!({
                "record": format!("{}#{id}", r[4].as_deref().unwrap_or("?")),
                "field": field,
                "old": r[3].as_deref().and_then(|v| serde_json::from_str::<J>(v).ok()), // fallback: none before, or a value erased
                "new": r[2].as_deref().and_then(|v| serde_json::from_str::<J>(v).ok()), // fallback: a value erased
            });
            match groups.iter_mut().find(|(o, _)| *o == origin) {
                Some((_, ws)) => ws.push(w),
                None => groups.push((origin, vec![w])),
            }
        }
        let code_now = self.code.to_string();
        Ok(json!({
            "tx": tx,
            "at": c[0],
            "user": c[1].as_deref().and_then(|u| u.parse::<u64>().ok()), // fallback: the engine's own commit has no user
            "cause": c[2],
            "request": summary.get("request"),
            "params_kept": params.is_some(),
            "seed": summary.get("seed"),
            "code": summary.get("code"),
            "same_code": summary.get("code").and_then(J::as_str) == Some(code_now.as_str()),
            "writes": groups.into_iter().map(|(origin, writes)| json!({ "origin": origin, "writes": writes })).collect::<Vec<_>>(),
            "more": rows.len() > MAX_WRITES,
        }))
    }

    /// The transaction run again on the data before it, step by step, committing nothing.
    fn replay(&mut self, who: &Principal, tx: u64, kept: &J) -> Result<J, Fail> {
        let params = self
            .conn
            .query(
                "SELECT \"params\" FROM \"_typerule_requests\" WHERE \"tx\" = ?bigint",
                &[Sql::Int(tx as i64)],
            )
            .map_err(|e| (500, e))?
            .first()
            .and_then(|r| r[0].clone());
        let Some(Ok(ops)) = params.map(|p| serde_json::from_str::<J>(&p)) else {
            return Ok(
                json!({ "error": "this transaction kept no request to run again: it was made by the engine itself (a sweep, a deploy), before the requests were kept, or the record it was about was erased" }),
            );
        };
        let Some(ops) = ops.as_array().cloned() else {
            return Ok(json!({ "error": "the request kept is not a list of operations" }));
        };
        let checked = self.checked.clone();
        let model = checked.model.as_ref().unwrap();
        let mut i = self.interp(model, Some(who), Some(tx - 1))?;
        // as it was: its user, its clock, its seed, its cause
        i.user = kept["user"].as_u64();
        // (a commit's time is always written so)
        if let Some(Ok(at)) = kept["at"]
            .as_str()
            .map(|a| chrono::NaiveDateTime::parse_from_str(a, "%Y-%m-%dT%H:%M:%S"))
        {
            i.set_clock(at);
        }
        i.seed_again = kept["seed"].as_str().and_then(seed_of);
        i.recorder = Some(typerule_runtime::Recorder::default());
        let cause = kept["cause"]
            .as_str()
            .and_then(|c| c.split(" ← ").next())
            .unwrap_or("replay")
            .to_string();
        let r = i.with_cause(cause, |i| {
            i.transaction(|i| typerule_api::apply_ops(i, model, &ops).map(|_| ()))
        });
        let rec = i.recorder.take().unwrap_or_default(); // fallback: never, set above
        Ok(json!({
            "same_code": kept["same_code"],
            "ended": match r { Ok(()) => "the same as committed".to_string(), Err(e) => format!("differently: {e:?}") },
            "text": rec.text(),
            "sequence": typerule_runtime::sequence_of(model, &rec, &format!("transaction {tx}, run again")),
            "steps": rec.steps,
        }))
    }

    /// The conditions of a record's reactions and automatic transitions, now.
    fn why_not(&mut self, who: &Principal, ent: &str, id: u64) -> Result<J, Fail> {
        let checked = self.checked.clone();
        let model = checked.model.as_ref().unwrap();
        let e = model
            .entity(ent)
            .ok_or_else(|| (404, format!("no entity `{ent}`")))?;
        let mut names = vec![e.name.clone()];
        names.extend(e.traits.iter().cloned());
        let mut i = self.interp(model, Some(who), None)?;
        if i.ids(ent, None).iter().all(|x| *x != id) {
            return Err((404, format!("no record {ent}#{id}")));
        }
        let rec = V::Ref {
            ent: Rc::from(ent),
            id,
        };
        let fields: Vec<String> = model.all_fields(e).iter().map(|f| f.name.clone()).collect();
        let values_in = |i: &mut Interp, text: &str| -> Vec<J> {
            fields
                .iter()
                .filter(|f| {
                    text.split(|c: char| !c.is_alphanumeric() && c != '_')
                        .any(|w| w == f.as_str())
                })
                .map(|f| {
                    let v = i
                        .get(&rec, f, None, None)
                        .map(|v| v.to_string())
                        .unwrap_or_else(|e| format!("{e:?}")); // fallback: the error is the value shown
                    json!({ "field": f, "value": v })
                })
                .collect()
        };
        let mut conditions = Vec::new();
        for r in model.reactions.iter().filter(|r| names.contains(&r.entity)) {
            let typerule_ir::Trigger::Becomes(cond) = &r.trigger else {
                continue;
            };
            let text = typerule_ir::print::expr(cond);
            let mut ctx = typerule_runtime::Ctx::for_record(&rec, ent);
            let now = i.eval(cond, &mut ctx);
            conditions.push(json!({
                "rule": format!("on {} becomes {text}", r.entity),
                "now": match &now { Ok(v) => json!(v.truthy()), Err(e) => json!(format!("{e:?}")) },
                "reads": values_in(&mut i, &text),
                "note": "a reaction runs when its condition turns true: true now and true before does not run it again",
            }));
        }
        for fl in &e.flows {
            let state = i
                .get(&rec, &fl.field, None, None)
                .map(|v| v.to_string())
                .unwrap_or_default(); // fallback: a state that does not read shows empty
            for t in fl
                .transitions
                .iter()
                .filter(|t| t.by.is_none() && t.from.iter().any(|f| *f == state || f == "*"))
            {
                let Some(w) = &t.when else { continue };
                let text = typerule_ir::print::expr(w);
                let mut ctx = typerule_runtime::Ctx::for_record(&rec, ent);
                let now = i.eval(w, &mut ctx);
                conditions.push(json!({
                    "rule": format!("{}.{}: {state} → {} when {text}", ent, fl.field, t.to),
                    "now": match &now { Ok(v) => json!(v.truthy()), Err(e) => json!(format!("{e:?}")) },
                    "reads": values_in(&mut i, &text),
                }));
            }
        }
        let parked = typerule_store::Database::with(
            Pooled::take(&self.pool, &self.url).map_err(|e| (500, e))?,
            self.schema.clone(),
        );
        let mut parked = parked;
        let parked: Vec<J> = typerule_store::ops::parked(&mut parked)
            .map_err(|e| (500, e))?
            .into_iter()
            .filter(|p| p.id == id)
            .map(|p| json!({ "error": p.error, "since": p.since, "tries": p.tries }))
            .collect();
        Ok(json!({ "record": format!("{ent}#{id}"), "conditions": conditions, "parked": parked }))
    }
}

fn seed_of(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (k, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[2 * k..2 * k + 2], 16).ok()?; // fallback: a seed that does not read: a new one, the replay says it ended differently
    }
    Some(out)
}
