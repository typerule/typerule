//! The inbounds that consume a queue or a stream (`queue = "…"` on their connection, the
//! round in `deliver/queue.rs`): the round of one that is due, and each batch it takes kept in
//! the inbox like messages sent in (the key, the hash, read as the record, else `rejected`),
//! with a stream's replay id as the cursor and the time of the next round, in one write. The
//! host deletes or acknowledges the batch at the queue only once that write is durable.

use super::*;
use crate::deliver::queue::{Batch, Round};

impl Engine {
    /// The round of `i`, an inbound that consumes its connection's queue, from its cursor.
    pub(super) fn queue_round(
        &mut self,
        model: &Model,
        i: &typerule_ir::Inbound,
        queue: typerule_sema::manifest::Queue,
        cursor: Option<String>,
    ) -> Result<crate::deliver::Pull, String> {
        let p = i.pull.as_ref().ok_or("an inbound that pulls nothing")?;
        let (base, headers, mut creds, timeout) =
            crate::deliver::connection_request(&model.manifest, &self.env, &i.connection)?;
        if let Some(u) = creds.consent.as_mut() {
            self.fill_consent(u);
        }
        Ok(crate::deliver::Pull {
            inbound: i.name.clone(),
            job: None,
            url: base.clone(),
            headers: Vec::new(),
            creds: Default::default(),
            timeout,
            method: "POST".into(),
            body: Vec::new(),
            pager: None,
            queue: Some(Box::new(Round {
                queue,
                base,
                path: p.path.clone(),
                headers,
                creds,
                timeout,
                cursor,
            })),
        })
    }

    /// A batch of `inbound`'s queue kept, or the round's failure written (tried again sooner).
    /// `again`: the round took as many as one may, the next starts at once. Returns how many
    /// messages are new; an error when the batch is not kept (then it is not acknowledged).
    pub(super) fn queued(
        &mut self,
        inbound: &str,
        result: Result<Batch, String>,
        again: bool,
    ) -> Result<usize, String> {
        let checked = self.checked.clone();
        let model = checked.model.as_ref().ok_or("the app is not ready")?;
        let i = model
            .inbounds
            .iter()
            .find(|i| i.name == inbound)
            .ok_or(format!("no inbound {inbound}"))?;
        let p = i.pull.as_ref().ok_or("an inbound that pulls nothing")?;
        let at = now();
        let stamp = |t: chrono::NaiveDateTime| t.format("%Y-%m-%dT%H:%M:%S").to_string();
        let every = match typerule_store::ops::eval_fixed(model, &p.every) {
            Ok(typerule_runtime::V::Duration(s)) => s.max(60),
            _ => 300,
        };
        let (name, conn) = (i.name.clone(), i.connection.clone());
        let batch = match result {
            Ok(b) => b,
            Err(why) => {
                let wait = (every as u64).min(300).clamp(5, 3600);
                let (n, t, nx, w) = (
                    name,
                    stamp(at),
                    stamp(at + chrono::Duration::seconds(wait as i64)),
                    why.clone(),
                );
                self.side(move |c| {
                    typerule_store::deliveries::pulled(c, &n, &t, &nx, None, Some(&w))
                })?;
                return Err(why);
            }
        };
        let mut kept = Vec::new();
        let mut cursor: Option<i64> = None;
        for m in &batch.messages {
            let (text, _) = crate::transport::body_text(&m.doc);
            let hash = crate::inbound::hash(&m.doc);
            let parsed = typerule_runtime::formats::read_message(model, &i.ty, &m.doc);
            // the inbound's key, else the queue's id of the message: the id of a delivery, the
            // same message given again whatever else changed
            let written = match (&parsed, &i.key) {
                (Ok(d), Some(k)) => {
                    let mut interp = typerule_runtime::Interp::new(model);
                    let mut ctx = typerule_runtime::Ctx::default();
                    ctx.bind(&i.binding, d.clone());
                    match interp.eval(k, &mut ctx) {
                        Ok(typerule_runtime::V::Text(t)) => Some(t.to_string()),
                        Ok(typerule_runtime::V::None) | Err(_) => None,
                        Ok(other) => Some(other.to_string()),
                    }
                }
                _ => None,
            };
            let by_delivery = written.is_none() && m.id.is_some();
            let key = written
                .or_else(|| m.id.clone())
                .unwrap_or_else(|| hash.clone());
            let mut marks = parsed
                .as_ref()
                .map(|d| marks_of(model, i, d))
                .unwrap_or_default(); // fallback: a message that does not fit is kept rejected, with no marks
            marks.by_delivery = by_delivery;
            let error = parsed.err().map(|e| format!("{}: {e}", i.ty));
            if let Some(r) = m.replay {
                cursor = Some(cursor.map_or(r, |c| c.max(r)));
            }
            kept.push((key, hash, text, error, marks));
        }
        let next = if again {
            at
        } else {
            at + chrono::Duration::seconds(every)
        };
        let (n, t, nx) = (name, stamp(at), stamp(next));
        let cursor = cursor.map(|c| c.to_string());
        let problem = batch.problem;
        self.side(move |cn| {
            let mut new = 0;
            for (key, hash, text, error, marks) in &kept {
                if let typerule_store::deliveries::Received::New(_) =
                    typerule_store::deliveries::receive(
                        cn,
                        &n,
                        &conn,
                        key,
                        hash,
                        text,
                        &t,
                        error.as_deref(),
                        marks,
                    )?
                {
                    new += 1;
                }
            }
            typerule_store::deliveries::pulled_with(
                cn,
                &n,
                &t,
                &nx,
                cursor.as_deref(),
                problem.as_deref(),
                true,
            )?;
            Ok(new)
        })
    }
}
