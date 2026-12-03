//! What the other side answers, read by the code: the reactions to the outcome of a delivery
//! (`on E delivered`, `failed`, `held`: its status, body, headers, `reply` and `else`), the
//! files a request sends (read from the store of files) and those an answer or a message
//! brings (kept there), and the `fetch` lines of an inbound, asked of the sender before its
//! code runs.

use super::*;
use crate::deliver::{answer, request, Answer, Built};
use typerule_runtime::formats::ReadFile;

/// A `fetch` of a message to make: the request, and which message and line it is for.
#[derive(Clone, Debug)]
pub struct FetchAsk {
    pub id: u64,
    pub index: usize,
    pub pull: crate::deliver::Pull,
}

impl Engine {
    /// The reactions to the final outcome of event `id` (`on E delivered as d:`, `on E failed
    /// as f:`, `on E held as h:`), in a transaction of their own with the cause
    /// `outbound:E#id`. One that fails leaves the outcome as it is (it is true: the receiver
    /// got it, or not) and goes to the event's log.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn outcome_reactions(
        &mut self,
        id: u64,
        event: &str,
        outcome: &typerule_store::deliveries::Outcome,
        attempt: &typerule_store::deliveries::Attempt,
        fields: &J,
        attempts: u64,
        answer: Option<&Answer>,
        key: &str,
    ) {
        use typerule_store::deliveries::Outcome;
        let (trigger, error) = match outcome {
            Outcome::Delivered => (typerule_ir::Trigger::Delivered, None),
            Outcome::Failed { error } => (typerule_ir::Trigger::Failed, Some(error.clone())),
            Outcome::Held { error } => (typerule_ir::Trigger::Held, Some(error.clone())),
            Outcome::Retry { .. } => return,
        };
        let checked = self.checked.clone();
        let Some(model) = checked.model.as_ref() else {
            return;
        };
        let at = now();
        let text = |s: &str| V::Text(std::rc::Rc::from(s));
        let event_fields = typerule_store::ops::event_fields(model, event, fields);
        let mut parts = vec![
            (
                Some("event".to_string()),
                V::Tuple(std::rc::Rc::new(event_fields)),
            ),
            (Some("at".to_string()), V::DateTime(at)),
            (Some("attempts".to_string()), V::Int(attempts as i64)),
            (
                Some("status".to_string()),
                attempt.status.map_or(V::None, |s| V::Int(s as i64)),
            ),
            (
                Some("response".to_string()),
                attempt.excerpt.as_deref().map_or(V::None, text),
            ),
        ];
        if let Some(e) = &error {
            parts.push((Some("error".to_string()), text(e)));
        }
        let shown = answer.map(|a| {
            let b = String::from_utf8_lossy(&a.body);
            let end = b.floor_char_boundary(answer::BODY_SHOWN.min(b.len()));
            b[..end].to_string()
        });
        parts.push((
            Some("body".to_string()),
            shown.as_deref().map_or(V::None, text),
        ));
        let headers = answer
            .map(|a| {
                a.headers
                    .iter()
                    .map(|(k, v)| {
                        V::Tuple(std::rc::Rc::new(vec![(None, text(k)), (None, text(v))]))
                    })
                    .collect()
            })
            .unwrap_or_default(); // fallback: no answer: no headers
        parts.push((
            Some("headers".to_string()),
            V::List(std::rc::Rc::new(headers)),
        ));
        parts.push((Some("idempotency_key".to_string()), text(key)));
        let o = model.outbounds.iter().find(|o| o.event == event);
        let ok = answer.is_some_and(|a| (200..300).contains(&a.status));
        let mut problems = Vec::new();
        // `else E`: a refusal read as E
        if let Some(e) = o.and_then(|o| o.answer.otherwise.as_deref()) {
            let v = match answer.filter(|_| !ok) {
                Some(a) => self
                    .read_answer(model, e, &a.body, None)
                    .unwrap_or_else(|why| {
                        problems.push(format!("the refusal is not a {e}: {why}"));
                        V::None
                    }),
                None => V::None, // fallback: no refusal to read
            };
            parts.push((Some("error_reply".to_string()), v));
        }
        // `reply T`: the answer of a 2xx, read as T (none when it does not fit, said in the
        // log), or kept as a file
        if let Some(t) = o.and_then(|o| o.reply.as_deref()) {
            let v = match answer.filter(|_| ok) {
                None => V::None, // fallback: no 2xx: no reply, as its type says
                Some(a) if t == "File" => match self.keep_answer_file(a) {
                    Ok(r) => text(&r),
                    Err(why) => {
                        problems.push(format!("the answer was not kept as a file: {why}"));
                        V::None
                    }
                },
                Some(a) => {
                    let at_path = o.and_then(|o| o.answer.at.as_deref());
                    self.read_answer(model, t, &a.body, at_path)
                        .unwrap_or_else(|why| {
                            problems.push(format!("the answer is not a {t}: {why}"));
                            V::None
                        })
                }
            };
            parts.push((Some("reply".to_string()), v));
        }
        let value = V::Tuple(std::rc::Rc::new(parts));
        for e in problems {
            let (ev, stamp) = (
                event.to_string(),
                at.format("%Y-%m-%dT%H:%M:%S").to_string(),
            );
            let _ =
                self // fallback: a problem not logged changes no outcome
                    .side(move |c| {
                        typerule_store::deliveries::log_reaction(c, id, &ev, &stamp, &e)
                    });
        }
        let word = match trigger {
            typerule_ir::Trigger::Delivered => "delivered",
            typerule_ir::Trigger::Held => "held",
            _ => "failed",
        };
        let r = typerule_store::ops::outcome_reactions(
            &self.url,
            model,
            &checked.report,
            at,
            self.sequencer.as_ref(),
            event,
            trigger,
            value,
            format!("outbound:{event}#{id} {word}"),
        );
        if let Err(e) = r {
            crate::ops!(
                "error",
                "delivery",
                "outbound {event}#{id}: the reaction failed: {e}"
            );
            let (ev, stamp) = (
                event.to_string(),
                at.format("%Y-%m-%dT%H:%M:%S").to_string(),
            );
            let _ =
                self // fallback: as above
                    .side(move |c| {
                        typerule_store::deliveries::log_reaction(c, id, &ev, &stamp, &e)
                    });
        }
    }

    /// An answer read as a record (at `at` in it), its files kept.
    fn read_answer(
        &mut self,
        model: &Model,
        ty: &str,
        body: &[u8],
        at: Option<&str>,
    ) -> Result<V, String> {
        let text = answer::reply_text(body, at)?;
        let v = typerule_runtime::formats::read_message(model, ty, text.as_bytes())?;
        let (v, files) = typerule_runtime::formats::take_files(model, v)?;
        self.keep_files(files)?;
        Ok(v)
    }

    /// An answer kept as a file (`reply File`): its name from `Content-Disposition`, its type
    /// from its bytes when it does not say one.
    fn keep_answer_file(&mut self, a: &Answer) -> Result<String, String> {
        let name = answer::filename(&a.headers).unwrap_or_else(|| "answer".into());
        let ctype = a
            .headers
            .iter()
            .find(|(k, _)| k == "content-type")
            .map(|(_, v)| v.split(';').next().unwrap_or(v).trim().to_string());
        let f = ReadFile::of(a.body.clone(), &name, ctype);
        let r = f.reference();
        self.keep_files(vec![f])?;
        Ok(r)
    }

    /// Files read with a record kept in the store of files, and what they are in
    /// `_typerule_files`, before the code that names them runs.
    pub(super) fn keep_files(&mut self, files: Vec<ReadFile>) -> Result<(), String> {
        if files.is_empty() {
            return Ok(());
        }
        let store = self.files()?;
        for f in files {
            let ctype = f
                .ctype
                .clone()
                .filter(|t| !t.is_empty() && t != "application/octet-stream")
                .unwrap_or_else(|| typerule_blobs::detect::detect(&f.bytes, &f.name).to_string());
            store.keep(&f.hash, &f.bytes, &ctype, &f.name)?;
            let row = typerule_store::files::File {
                hash: f.hash.clone(),
                name: f.name.clone(),
                ctype,
                size: f.bytes.len() as u64,
                created_at: now().format("%Y-%m-%dT%H:%M:%S").to_string(),
            };
            self.side(move |c| typerule_store::files::put(c, &row))?;
        }
        Ok(())
    }

    /// The files a request sends, read from the store of files: a body that is a file, the
    /// file parts of a multipart form.
    pub(super) fn read_files(&mut self, built: Built) -> Result<Built, String> {
        let Built::Http(mut h) = built else {
            return Ok(built);
        };
        let mut read = |r: &str| -> Result<(Vec<u8>, String, String), String> {
            let hash = typerule_runtime::formats::file_hash(r)
                .ok_or_else(|| format!("`{r}` is not a file kept"))?
                .to_string();
            let store = self.files()?;
            let bytes = store
                .blobs
                .get(&typerule_blobs::file_key(&hash))?
                .ok_or_else(|| format!("the file {r} is not in the store of files"))?;
            let h2 = hash.clone();
            let kept = self.side(move |c| typerule_store::files::get(c, &h2))?;
            let (name, ctype) = kept
                .map(|f| (f.name, f.ctype))
                .unwrap_or_else(|| ("file".into(), "application/octet-stream".into()));
            Ok((bytes, name, ctype))
        };
        match h.body.take() {
            Some(request::Body::File(r)) => {
                let (bytes, _, ctype) = read(&r)?;
                h.body = Some(request::Body::Bytes(bytes));
                h.content_type = Some(ctype);
            }
            Some(request::Body::Parts(parts)) => {
                let mut out = Vec::new();
                for (name, value, file) in parts {
                    out.push(if file {
                        let (bytes, filename, ctype) = read(&value)?;
                        typerule_runtime::formats::multipart::Part {
                            name,
                            filename: Some(filename),
                            content_type: Some(ctype),
                            body: bytes,
                        }
                    } else {
                        typerule_runtime::formats::multipart::Part {
                            name,
                            filename: None,
                            content_type: None,
                            body: value.into_bytes(),
                        }
                    });
                }
                h.body = Some(request::Body::Form(out));
                h.content_type = None;
            }
            Some(request::Body::Text(t)) if h.inline_files => {
                // each reference of a file kept, in a document: its bytes in base64
                use base64::Engine as _;
                let mut out = String::with_capacity(t.len());
                let mut rest = t.as_str();
                let mark = typerule_runtime::formats::FILE_MARK;
                while let Some(i) = rest.find(mark) {
                    out.push_str(&rest[..i]);
                    let after = &rest[i + mark.len_utf8()..];
                    let candidate = after.get(..71).unwrap_or(after);
                    if typerule_runtime::formats::file_hash(candidate).is_none() {
                        return Err("a file of the document is not a file kept".into());
                    }
                    let (bytes, _, _) = read(candidate)?;
                    out.push_str(&base64::engine::general_purpose::STANDARD.encode(bytes));
                    rest = &after[71..];
                }
                out.push_str(rest);
                h.body = Some(request::Body::Text(out));
            }
            other => h.body = other,
        }
        Ok(Built::Http(h))
    }

    /// The `fetch` lines of an inbound for message `m`: the values they got when all are
    /// answered; else the next one asked of the sender (none: it waits for it).
    pub(super) fn fetch_step(
        &mut self,
        model: &Model,
        i: &typerule_ir::Inbound,
        m: &typerule_store::deliveries::Message,
    ) -> Result<Option<Vec<(String, V)>>, String> {
        if let Some(e) = self.fetch_failed.remove(&m.id) {
            return Err(e);
        }
        if let Some(all) = typerule_store::ops::fetched_values(model, i, m.fetched.as_deref())? {
            return Ok(Some(all));
        }
        if self.fetch_queue.iter().any(|f| f.id == m.id) {
            return Ok(None);
        }
        let bytes = crate::transport::body_bytes(&m.body, m.marks.base64);
        let doc = typerule_runtime::formats::read_message(model, &i.ty, &bytes)
            .and_then(|d| typerule_runtime::formats::take_files(model, d).map(|(d, _)| d))
            .map_err(|e| format!("{}: {e}", i.ty))?;
        let kept: Vec<J> = m
            .fetched
            .as_deref()
            .and_then(|f| serde_json::from_str(f).ok()) // fallback: what was kept and cannot be read: fetched again
            .unwrap_or_default(); // fallback: as above
                                  // the values of the lines answered, for the path of the next one
        let partial = typerule_store::ops::fetched_values(
            model,
            &typerule_ir::Inbound {
                fetches: i.fetches[..kept.len()].to_vec(),
                ..i.clone()
            },
            m.fetched.as_deref(),
        )?
        .unwrap_or_default(); // fallback: none answered yet
        let f = &i.fetches[kept.len()];
        let mut interp = typerule_runtime::Interp::new(model);
        let mut ctx = typerule_runtime::Ctx::default();
        ctx.bind(&i.binding, doc);
        for (k, v) in partial {
            ctx.bind(&k, v);
        }
        let path = match interp.eval(&f.path, &mut ctx) {
            Ok(V::Text(t)) => t.to_string(),
            Ok(other) => other.to_string(),
            Err(e) => return Err(format!("fetch {}: {}", f.binding, describe(e))),
        };
        // the inbound's connection, or the one it names (`fetch via gmail …`)
        let via = f.via.as_deref().unwrap_or(&i.connection);
        let (base, headers, mut creds, timeout) =
            crate::deliver::connection_request(&model.manifest, &self.env, via)
                .map_err(|e| format!("fetch {}: {e}", f.binding))?;
        if let Some(u) = creds.consent.as_mut() {
            self.fill_consent(u);
        }
        let allow = match model.manifest.connection(via).map(|c| &c.kind) {
            Some(typerule_sema::manifest::ConnectionKind::Http { requests, .. }) => {
                requests.allow_urls.clone()
            }
            _ => Vec::new(),
        };
        let url = request::address(&base, None, &path, &allow)
            .map_err(|e| format!("fetch {}: {e}", f.binding))?;
        self.fetch_queue.push(FetchAsk {
            id: m.id,
            index: kept.len(),
            pull: crate::deliver::Pull {
                inbound: i.name.clone(),
                job: None,
                url,
                headers,
                creds,
                timeout,
                method: "GET".into(),
                body: Vec::new(),
                pager: None,
                queue: None,
            },
        });
        // looked at again once answered, or after a while if the answer never comes
        let (id, until) = (
            m.id,
            (now() + chrono::Duration::seconds(120))
                .format("%Y-%m-%dT%H:%M:%S")
                .to_string(),
        );
        self.side(move |c| typerule_store::deliveries::fetching(c, id, &until))?;
        Ok(None)
    }

    /// What a fetch of message `id` got: kept with the message (a 2xx; a 404 of an optional
    /// line), its files in the store; else the error its handling fails with, tried again as
    /// the inbound's `retry for` says.
    pub(super) fn fetched(
        &mut self,
        id: u64,
        index: usize,
        result: Result<(u16, String, Option<u64>), String>,
    ) {
        self.fetch_queue.retain(|f| f.id != id);
        let checked = self.checked.clone();
        let Some(model) = checked.model.as_ref() else {
            return;
        };
        let at = now().format("%Y-%m-%dT%H:%M:%S").to_string();
        let message = typerule_store::deliveries::inbox(&mut self.conn, Some("received"))
            .ok() // fallback: unreadable inbox: the fetch is asked again after its wait
            .and_then(|l| l.into_iter().find(|m| m.id == id));
        let Some(m) = message else { return };
        let Some(i) = model.inbounds.iter().find(|i| i.name == m.inbound) else {
            return;
        };
        let Some(f) = i.fetches.get(index) else {
            return;
        };
        let mut kept: Vec<J> = m
            .fetched
            .as_deref()
            .and_then(|f| serde_json::from_str(f).ok()) // fallback: what was kept and cannot be read: fetched again
            .unwrap_or_default(); // fallback: as above
        if kept.len() != index {
            return;
        }
        let entry = match result {
            Ok((s, body, _)) if (200..300).contains(&s) => {
                let read = typerule_runtime::formats::read_message(model, &f.ty, body.as_bytes())
                    .and_then(|d| typerule_runtime::formats::take_files(model, d));
                match read {
                    Ok((_, files)) => match self.keep_files(files) {
                        Ok(()) => json!({ "status": s, "body": body }),
                        Err(e) => {
                            self.fetch_failed.insert(
                                id,
                                format!("fetch {}: its files were not kept: {e}", f.binding),
                            );
                            J::Null
                        }
                    },
                    Err(e) => {
                        self.fetch_failed
                            .insert(id, format!("fetch {}: not a {}: {e}", f.binding, f.ty));
                        J::Null
                    }
                }
            }
            Ok((404, _, _)) if f.optional => json!({ "status": 404, "body": null }),
            Ok((s, body, _)) => {
                let short: String = body.chars().take(200).collect();
                self.fetch_failed.insert(
                    id,
                    format!("fetch {}: answered {s}: {}", f.binding, short.trim()),
                );
                J::Null
            }
            Err(e) => {
                self.fetch_failed
                    .insert(id, format!("fetch {}: {e}", f.binding));
                J::Null
            }
        };
        if !entry.is_null() {
            kept.push(entry);
        }
        let text = J::Array(kept).to_string();
        // not kept: asked again once its wait is over
        let kept = self.side(move |c| typerule_store::deliveries::set_fetched(c, id, &text, &at));
        if let Err(e) = kept {
            crate::ops!(
                "error",
                "inbox",
                "inbox {id}: what was fetched was not kept: {e}"
            );
        }
    }
}
