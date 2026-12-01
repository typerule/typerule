//! The comments of the records of `commented` entities, the inbox of their notices, and each
//! user's choice of how to be told (typerule_store::comments keeps them).
//!
//! - `GET /v1/records/{Entity}/{id}/comments`: whoever may read the record reads them; `POST`
//!   writes one, with `comment` on the entity in a role;
//! - `PUT` / `DELETE /v1/comments/{id}`: its author changes or deletes it (an admin deletes too);
//! - a comment mentions users as `@[Anna Rossi](user:12)` (what the client's picker writes),
//!   or as `@login` / `@email`: each mentioned user who may read the record gets a notice
//!   (`mention`), each other user who commented there one too (`reply`);
//! - `GET /v1/notices`, `POST /v1/notices/read` (`{record}`, `{ids}` or every one): the inbox;
//! - `GET` / `PUT /v1/me/settings`: `notify_inbox`, `notify_email` (both on by default).
//!
//! A notice is emailed, to those who want it, by the server's sender of emails (the reply
//! carries them in `_mail`: the HTTP layer sends them after the answer).

use super::*;
use typerule_store::comments as store;

/// At most this many characters in a comment.
const MAX_BODY: usize = 10_000;

/// The users a comment's text mentions: `@[label](user:12)`, and `@word` read as a login or
/// an email (resolved by `resolve`), each once, in the order they come.
pub(super) fn mentioned(body: &str, mut resolve: impl FnMut(&str) -> Option<u64>) -> Vec<u64> {
    let mut out: Vec<u64> = Vec::new();
    let push = |id: u64, out: &mut Vec<u64>| {
        if !out.contains(&id) {
            out.push(id);
        }
    };
    let b = body.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'@' || (i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'.')) {
            i += 1;
            continue;
        }
        let rest = &body[i + 1..];
        // `@[Anna Rossi](user:12)`
        if let Some(close) = rest.strip_prefix('[').and_then(|r| r.find("](user:")) {
            let after = &rest[1 + close + "](user:".len()..];
            let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() && after[digits.len()..].starts_with(')') {
                if let Ok(id) = digits.parse() {
                    push(id, &mut out);
                }
                i += 1 + 1 + close + "](user:".len() + digits.len() + 1;
                continue;
            }
        }
        // `@login`, `@anna@example.com`
        let word: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || "._%+-@".contains(*c))
            .collect();
        let word = word.trim_end_matches(['.', '-']);
        if !word.is_empty() {
            if let Some(id) = resolve(word) {
                push(id, &mut out);
            }
        }
        i += 1 + word.len().max(1);
    }
    out
}

/// Who is told of a comment, and why (`mention`, `reply`).
type Told = Vec<(u64, &'static str)>;

/// The record a comment is on: its entity, its id, how it is shown.
type On<'a> = (&'a str, u64, &'a str);

/// A setting of a user, as a yes/no (on when never set).
fn on(settings: &HashMap<String, String>, key: &str) -> bool {
    settings.get(key).is_none_or(|v| v != "false")
}

impl Engine {
    pub(super) fn comments_api(
        &mut self,
        p: &Principal,
        method: &str,
        segs: &[&str],
        query: &HashMap<String, String>,
        body: &J,
    ) -> Result<Reply, Fail> {
        if method != "GET" && p.read_only {
            return Err((403, "this token is read-only".into()));
        }
        let id = |s: &str| {
            s.parse::<u64>()
                .map_err(|_| (404, format!("`{s}`: not found")))
        };
        match (method, segs) {
            ("GET", ["records", ent, rid, "comments"]) => self.comments_of(p, ent, id(rid)?),
            ("POST", ["records", ent, rid, "comments"]) => self.comment_add(p, ent, id(rid)?, body),
            ("PUT", ["comments", cid]) => self.comment_edit(p, id(cid)?, body),
            ("DELETE", ["comments", cid]) => self.comment_delete(p, id(cid)?),
            ("GET", ["notices"]) => {
                let num = |k: &str| query.get(k).and_then(|v| v.parse::<u64>().ok()); // fallback: none
                let limit = num("limit").map_or(30, |n| n as usize);
                let before = num("before");
                self.notices(p, limit, before)
            }
            ("POST", ["notices", "read"]) => {
                let at = views::at_now();
                // `{record}`: the notices of a record whose comments were read; `{ids}`: these;
                // `{}`: all of them
                if let Some(r) = body["record"].as_u64() {
                    store::read_record(&mut self.conn, p.user_id, r, &at).map_err(|e| (500, e))?;
                } else {
                    let ids: Option<Vec<u64>> = body["ids"]
                        .as_array()
                        .map(|a| a.iter().filter_map(J::as_u64).collect());
                    store::mark_read(&mut self.conn, p.user_id, ids.as_deref(), &at)
                        .map_err(|e| (500, e))?;
                }
                self.notices(p, 30, None)
            }
            ("GET", ["me", "settings"]) => self.user_settings(p),
            ("PUT", ["me", "settings"]) => {
                // the language the user reads the app in (none: the browser's)
                match &body["language"] {
                    J::Null => {}
                    // ("": the browser's; "-": the names as the code writes them)
                    J::String(l)
                        if l.is_empty() || l == "-" || typerule_sema::locales::is_language(l) =>
                    {
                        store::set_setting(&mut self.conn, p.user_id, "language", l)
                            .map_err(|e| (500, e))?
                    }
                    _ => {
                        return Err((
                            400,
                            "`language`: a language (`it`, `pt-BR`), or \"\" for the browser's"
                                .into(),
                        ))
                    }
                }
                for (k, key) in [
                    ("notify_inbox", "notify.inbox"),
                    ("notify_email", "notify.email"),
                ] {
                    match &body[k] {
                        J::Null => {}
                        J::Bool(b) => store::set_setting(
                            &mut self.conn,
                            p.user_id,
                            key,
                            if *b { "true" } else { "false" },
                        )
                        .map_err(|e| (500, e))?,
                        _ => return Err((400, format!("`{k}`: true or false"))),
                    }
                }
                self.user_settings(p)
            }
            _ => Err((404, "not found".into())),
        }
    }

    fn user_settings(&mut self, p: &Principal) -> Result<Reply, Fail> {
        let s = store::settings(&mut self.conn, p.user_id).map_err(|e| (500, e))?;
        let language = s.get("language").filter(|l| !l.is_empty()).cloned();
        Ok(reply(
            200,
            json!({ "notify_inbox": on(&s, "notify.inbox"), "notify_email": on(&s, "notify.email"), "language": language }),
        ))
    }

    /// The record a comment is on: its entity commented, the user may read it; its display.
    fn commented_record(
        &mut self,
        p: &Principal,
        ent: &str,
        id: u64,
        verb: &str,
    ) -> Result<String, Fail> {
        let checked = self.checked.clone();
        let model = checked.model.as_ref().unwrap();
        let Some(e) = model.entity(ent) else {
            return Err((404, format!("unknown entity `{ent}`")));
        };
        if !e.commented {
            return Err((404, format!("{ent} has no comments: add `commented` to it")));
        }
        let mut i = self.interp(model, Some(p), None)?;
        if !i.store.exists(id, None) || i.store.get(id).is_none_or(|r| &*r.ent != ent) {
            return Err((404, format!("{ent}#{id} not found")));
        }
        let rec = V::Ref {
            ent: Rc::from(ent),
            id,
        };
        if !i.can("read", ent, None, Some(&rec)) {
            return Err((403, format!("permission denied: cannot read {ent}#{id}")));
        }
        if verb != "read" && !i.can(verb, ent, None, Some(&rec)) {
            return Err((
                403,
                format!(
                    "permission denied: cannot comment on {ent}#{id} (`comment {ent}` in a role)"
                ),
            ));
        }
        Ok(i.display(&rec))
    }

    /// Whether the user of `user` may read the record (a mention of someone who cannot is no
    /// notice: it would tell them of a record they may not see).
    fn may_read(&mut self, user: u64, ent: &str, id: u64) -> bool {
        let checked = self.checked.clone();
        let model = checked.model.as_ref().unwrap();
        let p = Principal {
            user_id: user,
            read_only: true,
            kind: "session".into(),
            csrf: None,
            name: String::new(),
        };
        let Ok(mut i) = self.interp(model, Some(&p), None) else {
            return false;
        };
        let rec = V::Ref {
            ent: Rc::from(ent),
            id,
        };
        i.can("read", ent, None, Some(&rec))
    }

    fn person(names: &HashMap<u64, (String, String)>, id: u64) -> J {
        let (login, name) = names.get(&id).cloned().unwrap_or_default(); // fallback: a user no longer there
        json!({ "id": id, "login": login, "name": if name.is_empty() { None } else { Some(name) } })
    }

    fn comments_of(&mut self, p: &Principal, ent: &str, id: u64) -> Result<Reply, Fail> {
        self.commented_record(p, ent, id, "read")?;
        let list = store::of_record(&mut self.conn, id).map_err(|e| (500, e))?;
        let people: Vec<u64> = list
            .iter()
            .flat_map(|c| std::iter::once(c.author).chain(c.mentions.iter().copied()))
            .collect();
        let names = self.user_names(&people);
        let can_comment = {
            let checked = self.checked.clone();
            let model = checked.model.as_ref().unwrap();
            let mut i = self.interp(model, Some(p), None)?;
            let rec = V::Ref {
                ent: Rc::from(ent),
                id,
            };
            !p.read_only && i.can("comment", ent, None, Some(&rec))
        };
        let comments: Vec<J> = list
            .iter()
            .map(|c| {
                let mut j = c.json();
                j["author"] = Self::person(&names, c.author);
                j["mentions"] = J::Array(
                    c.mentions
                        .iter()
                        .map(|m| Self::person(&names, *m))
                        .collect(),
                );
                j["mine"] = json!(c.author == p.user_id);
                j
            })
            .collect();
        Ok(reply(
            200,
            json!({ "comments": comments, "can_comment": can_comment }),
        ))
    }

    /// Who is told of a comment: the users it mentions (`mention`), the others who commented
    /// on the record (`reply`): never its author, never someone who may not read the record.
    fn told(
        &mut self,
        author: u64,
        ent: &str,
        id: u64,
        mentions: &[u64],
        before: &[store::Comment],
    ) -> Vec<(u64, &'static str)> {
        let mut out: Vec<(u64, &'static str)> = Vec::new();
        for m in mentions {
            if *m != author && !out.iter().any(|(u, _)| u == m) {
                out.push((*m, "mention"));
            }
        }
        for c in before.iter().filter(|c| !c.deleted) {
            if c.author != author && !out.iter().any(|(u, _)| *u == c.author) {
                out.push((c.author, "reply"));
            }
        }
        out.retain(|(u, _)| self.may_read(*u, ent, id));
        out
    }

    /// The notices of a comment in the inboxes of those who want them, and the emails of
    /// those who want those: the emails go in the reply's `_mail`.
    fn deliver_notices(&mut self, told: &[(u64, &'static str)]) -> Result<(Told, Vec<u64>), Fail> {
        let mut inbox = Vec::new();
        let mut email = Vec::new();
        for (u, k) in told {
            let s = store::settings(&mut self.conn, *u).map_err(|e| (500, e))?;
            if on(&s, "notify.inbox") {
                inbox.push((*u, *k));
            }
            if on(&s, "notify.email") {
                email.push(*u);
            }
        }
        Ok((inbox, email))
    }

    fn mails(
        &mut self,
        to: &[u64],
        kinds: &[(u64, &'static str)],
        by: u64,
        on: On,
        body: &str,
    ) -> J {
        let (ent, id, display) = on;
        let checked = self.checked.clone();
        let model = checked.model.as_ref().unwrap();
        let names = self.user_names(&[by]);
        let by_name = names
            .get(&by)
            .map(|(l, n)| if n.is_empty() { l.clone() } else { n.clone() })
            .unwrap_or_default(); // fallback: no name
        let excerpt: String = plain(body).chars().take(280).collect();
        let mut out = Vec::new();
        for u in to {
            let login = self
                .user_names(&[*u])
                .get(u)
                .map(|(l, _)| l.clone())
                .unwrap_or_default(); // fallback: no login, no email
            let Some((_, _, Some(address))) = self.user_by(model, &login) else {
                continue;
            };
            let kind = kinds
                .iter()
                .find(|(x, _)| x == u)
                .map(|(_, k)| *k)
                .unwrap_or("mention"); // fallback: a mention
            out.push(json!({
                "to": address,
                "kind": kind,
                "by": by_name,
                "record": format!("{} {display}", humanize(ent)),
                "excerpt": excerpt,
                "path": format!("#/{ent}/{id}"),
            }));
        }
        J::Array(out)
    }

    fn comment_add(&mut self, p: &Principal, ent: &str, id: u64, body: &J) -> Result<Reply, Fail> {
        let display = self.commented_record(p, ent, id, "comment")?;
        let text = body["body"].as_str().unwrap_or("").trim().to_string();
        if text.is_empty() {
            return Err((400, "`body`: the text of the comment".into()));
        }
        if text.chars().count() > MAX_BODY {
            return Err((400, format!("a comment has at most {MAX_BODY} characters")));
        }
        let checked = self.checked.clone();
        let model = checked.model.as_ref().unwrap();
        let mentions = mentioned(&text, |w| self.user_by(model, w).map(|u| u.0));
        let before = store::of_record(&mut self.conn, id).map_err(|e| (500, e))?;
        let told = self.told(p.user_id, ent, id, &mentions, &before);
        let (inbox, email) = self.deliver_notices(&told)?;
        let at = views::at_now();
        let cid = store::add(
            &mut self.conn,
            ent,
            id,
            p.user_id,
            &text,
            &mentions,
            &inbox,
            &at,
        )
        .map_err(|e| (500, e))?;
        let mut r = self.comments_of(p, ent, id)?;
        r.body["comment"] = json!(cid);
        r.body["_mail"] = self.mails(&email, &told, p.user_id, (ent, id, &display), &text);
        Ok(r)
    }

    fn comment_edit(&mut self, p: &Principal, cid: u64, body: &J) -> Result<Reply, Fail> {
        let c = store::get(&mut self.conn, cid)
            .map_err(|e| (500, e))?
            .filter(|c| !c.deleted)
            .ok_or((404, format!("comment {cid} not found")))?;
        if c.author != p.user_id {
            return Err((403, "only its author changes a comment".into()));
        }
        let display = self.commented_record(p, &c.entity, c.record, "comment")?;
        let text = body["body"].as_str().unwrap_or("").trim().to_string();
        if text.is_empty() || text.chars().count() > MAX_BODY {
            return Err((400, format!("`body`: 1 to {MAX_BODY} characters")));
        }
        let checked = self.checked.clone();
        let model = checked.model.as_ref().unwrap();
        let mentions = mentioned(&text, |w| self.user_by(model, w).map(|u| u.0));
        // the users mentioned now and not before are told
        let new: Vec<u64> = mentions
            .iter()
            .copied()
            .filter(|m| !c.mentions.contains(m))
            .collect();
        let told = self.told(p.user_id, &c.entity, c.record, &new, &[]);
        let (inbox, email) = self.deliver_notices(&told)?;
        store::edit(
            &mut self.conn,
            cid,
            &text,
            &mentions,
            &inbox,
            &views::at_now(),
        )
        .map_err(|e| (500, e))?;
        let mut r = self.comments_of(p, &c.entity, c.record)?;
        let on = (c.entity.as_str(), c.record, display.as_str());
        r.body["_mail"] = self.mails(&email, &told, p.user_id, on, &text);
        Ok(r)
    }

    fn comment_delete(&mut self, p: &Principal, cid: u64) -> Result<Reply, Fail> {
        let c = store::get(&mut self.conn, cid)
            .map_err(|e| (500, e))?
            .filter(|c| !c.deleted)
            .ok_or((404, format!("comment {cid} not found")))?;
        if c.author != p.user_id && !self.who(p)?.admin {
            return Err((
                403,
                "only its author (or an admin) deletes a comment".into(),
            ));
        }
        store::delete(&mut self.conn, cid, &views::at_now()).map_err(|e| (500, e))?;
        self.comments_of(p, &c.entity, c.record)
    }

    fn notices(&mut self, p: &Principal, limit: usize, before: Option<u64>) -> Result<Reply, Fail> {
        let (list, unread) =
            store::inbox(&mut self.conn, p.user_id, limit, before).map_err(|e| (500, e))?;
        let names = self.user_names(&list.iter().map(|n| n.comment.author).collect::<Vec<_>>());
        let checked = self.checked.clone();
        let model = checked.model.as_ref().unwrap();
        let mut i = self.interp(model, Some(p), None)?;
        let mut out = Vec::new();
        for n in &list {
            let c = &n.comment;
            // a record gone, or no longer readable: its notice is not shown
            if !i.store.exists(c.record, None) {
                continue;
            }
            let rec = V::Ref {
                ent: Rc::from(c.entity.as_str()),
                id: c.record,
            };
            if !i.can("read", &c.entity, None, Some(&rec)) {
                continue;
            }
            out.push(json!({
                "id": n.id,
                "kind": n.kind,
                "at": n.created_at,
                "read": n.read,
                "entity": c.entity,
                "record": c.record,
                "display": i.display(&rec),
                "comment": c.id,
                "by": Self::person(&names, c.author),
                "excerpt": plain(&c.body).chars().take(200).collect::<String>(),
            }));
        }
        let next = list
            .last()
            .filter(|_| list.len() >= limit.clamp(1, 200))
            .map(|n| n.id);
        Ok(reply(
            200,
            json!({ "notices": out, "unread": unread, "next": next }),
        ))
    }
}

/// A comment's text without the marks of its mentions (`@[Anna Rossi](user:12)` → `@Anna Rossi`).
pub(super) fn plain(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some(at) = rest.find("@[") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        match after
            .find("](user:")
            .and_then(|c| after[c..].find(')').map(|e| (c, c + e)))
        {
            Some((close, end)) => {
                out.push('@');
                out.push_str(&after[..close]);
                rest = &after[end + 1..];
            }
            None => {
                out.push_str("@[");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `OrderLine` → `Order line` (an email names the record as the client does).
fn humanize(name: &str) -> String {
    let mut out = String::new();
    for (k, c) in name.chars().enumerate() {
        if c.is_uppercase() && k > 0 {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else if c == '_' {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(all(test, feature = "private-tests"))]
#[rustfmt::skip]
#[path = "../../../../../core-tests/crates/typerule-server/src/engine/comments.tests.rs"]
mod tests;
