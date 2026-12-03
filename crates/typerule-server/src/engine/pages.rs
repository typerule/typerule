//! The pages of an HTTP pull (`next link`, `next page`, `next offset 100`, `next
//! Page.next_cursor … while Page.has_more`) and GraphQL pulls (`pull graphql "…"`): the request
//! of each page, and where the next one is in the answer. One pull follows the pages until
//! there are none, at most [`PAGES_PER_PULL`] of them; one that stops there keeps where it was
//! (`_typerule_cursors.page`) and goes on at once. The cursor of the messages moves only when
//! the last page is read, so that every page of a pull asks from the same cursor.

use super::*;
use typerule_ir::Next;

/// The most pages one pull reads before it lets the others go.
pub(super) const PAGES_PER_PULL: u32 = 50;

/// Where a pull is within its pages.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PageRun {
    /// pages read so far in this pull
    pub n: u32,
    /// the page asked: its number, offset, token or address; none: the first
    pub page: Option<String>,
    /// the cursor the pull started from (`{cursor}`)
    pub from: Option<String>,
    /// the largest cursor of the messages of its pages so far
    pub reached: Option<String>,
}

/// The keys of a field's place in a page (`Page.field`, by its `at`).
fn keys_of(model: &Model, (page, field): &(String, String)) -> Vec<String> {
    model
        .entity(page)
        .and_then(|e| model.find_field(e, field))
        .map(typerule_ir::formats::place)
        .unwrap_or_else(|| vec![field.clone()])
}

pub(super) fn at_keys<'a>(doc: &'a J, keys: &[String]) -> Option<&'a J> {
    typerule_runtime::formats::json_walk(doc, keys)
}

/// The errors of a GraphQL pull's answer, said as the pull's failure.
pub(super) fn graphql_errors(p: &typerule_ir::Pull, doc: &J) -> Option<String> {
    let errors = doc
        .get("errors")?
        .as_array()
        .filter(|a| p.graphql && !a.is_empty())?;
    let said: Vec<String> = errors
        .iter()
        .map(|e| {
            e["message"]
                .as_str()
                .map_or_else(|| e.to_string(), str::to_string)
        })
        .collect();
    Some(format!("the query answered errors: {}", said.join("; ")))
}

/// `cursor Page.field`: the cursor is read from the page, not from its messages (Graph's
/// `@odata.deltaLink`, Drive's `newStartPageToken`, Dropbox's `cursor`).
pub(super) fn page_cursor(model: &Model, i: &typerule_ir::Inbound) -> Option<(String, String)> {
    let c = i.pull.as_ref()?.cursor.as_ref()?;
    let typerule_ir::ExprKind::Field { base, name, .. } = &c.kind else {
        return None;
    };
    match &base.kind {
        typerule_ir::ExprKind::Name(n)
            if *n != i.binding && model.entity(n).is_some_and(|e| e.format.is_some()) =>
        {
            Some((n.clone(), name.clone()))
        }
        _ => None,
    }
}

/// The cursor a page says, as text.
pub(super) fn cursor_of_page(model: &Model, i: &typerule_ir::Inbound, doc: &J) -> Option<String> {
    let pc = page_cursor(model, i)?;
    match at_keys(doc, &keys_of(model, &pc))? {
        J::String(s) if !s.is_empty() => Some(s.clone()),
        J::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// A JSON body with its places filled: each value written as JSON text inside the quotes
/// around it; a place quoted whole and empty is `null` (no page yet).
fn fill_json(body: &str, places: &[(&str, &str)]) -> String {
    let mut out = body.to_string();
    for (k, v) in places {
        if v.is_empty() {
            out = out.replace(&format!("\"{k}\""), "null");
        }
        let escaped = J::String(v.to_string()).to_string();
        out = out.replace(k, &escaped[1..escaped.len() - 1]);
    }
    out
}

/// The `next` URL of a `Link` header (`<https://…?page=2>; rel="next"`).
pub(super) fn next_link(link: &str) -> Option<String> {
    link.split(',').find_map(|part| {
        let (url, params) = part.trim().split_once(';')?;
        let next = params.split(';').any(|p| {
            matches!(
                p.trim().replace(' ', "").as_str(),
                "rel=\"next\"" | "rel=next"
            )
        });
        next.then(|| {
            url.trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .to_string()
        })
    })
}

/// What comes after a page of a pull.
pub(super) struct AfterPage {
    /// the cursor to keep now (none: the one kept stays)
    pub cursor: Option<String>,
    /// the next pull is at once
    pub now: bool,
    /// the page to keep for the next pull (`Some(None)`: none, it starts afresh)
    pub page: Option<Option<String>>,
    /// the request of the next page, made at once in this pull
    pub next: Option<crate::deliver::Pull>,
}

impl Engine {
    /// What follows a page (its answer `doc`, its `Link`, how many messages it had, `cursor`
    /// the largest of theirs): the next page in this pull, or kept for the next one when this
    /// one read as many as it may, or the cursor moved to where its pages reached.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn after_page(
        &mut self,
        model: &Model,
        i: &typerule_ir::Inbound,
        doc: &J,
        link: Option<&str>,
        items: &[J],
        r: &PageRun,
        cursor: Option<String>,
    ) -> Result<AfterPage, String> {
        // the largest of the messages' cursors; the page's own, the latest it said
        let latest = page_cursor(model, i).is_some();
        let reached = match (&r.reached, &cursor) {
            (Some(_), Some(b)) if latest => Some(b.clone()),
            (Some(a), Some(b)) => Some(if b > a { b.clone() } else { a.clone() }),
            (a, b) => a.clone().or(b.clone()),
        };
        let Some(page) = self.next_page(model, i, doc, link, items, r) else {
            return Ok(AfterPage {
                cursor: reached,
                now: false,
                page: Some(None),
                next: None,
            });
        };
        let next = PageRun {
            n: r.n + 1,
            page: Some(page),
            from: r.from.clone(),
            reached,
        };
        if next.n < PAGES_PER_PULL {
            return Ok(AfterPage {
                cursor: None,
                now: true,
                page: None,
                next: Some(self.page_request(model, i, next)?),
            });
        }
        // as many pages as one pull reads: the next pull goes on from there
        let kept = serde_json::to_string(&PageRun { n: 0, ..next }).map_err(|e| e.to_string())?;
        Ok(AfterPage {
            cursor: None,
            now: true,
            page: Some(Some(kept)),
            next: None,
        })
    }

    /// The request of a page of `i`'s pull (the first when `run.page` is none): its url (or
    /// the next page's own address), or its GraphQL query with the cursor and the page as
    /// variables.
    pub(super) fn page_request(
        &mut self,
        model: &Model,
        i: &typerule_ir::Inbound,
        run: PageRun,
    ) -> Result<crate::deliver::Pull, String> {
        let p = i.pull.as_ref().ok_or("no pull")?;
        let mut page = run.page.clone();
        let first = match &p.next {
            Some(Next::Page(first)) => first.to_string(),
            Some(Next::Offset(_, from)) => from.to_string(),
            _ => String::new(),
        };
        // a cursor of the page is where the next pull starts: its first page (Graph's
        // `@odata.deltaLink`, an address; Drive's `newStartPageToken`, Dropbox's `cursor`)
        let from_url = run
            .from
            .as_deref()
            .filter(|_| page_cursor(model, i).is_some());
        if let (None, Some(u)) = (&page, from_url) {
            page = Some(u.to_string());
        }
        let page_text = page.clone().unwrap_or(first);
        // an address without its host (a `Link` of `</orders?page=2>`, Salesforce's
        // `nextRecordsUrl`) is on the connection's
        let host_path = (matches!(p.next, Some(Next::Link | Next::Field(..)))
            || from_url.is_some())
            && page_text.starts_with('/');
        let absolute =
            host_path || page_text.starts_with("https://") || page_text.starts_with("http://");
        let conn = model.manifest.connection(&i.connection);
        let (method, body, path) = if p.graphql {
            let mut vars = serde_json::Map::new();
            vars.insert("cursor".into(), run.from.clone().map_or(J::Null, J::String));
            match &p.next {
                Some(Next::Page(_)) => {
                    vars.insert("page".into(), json!(page_text.parse::<u64>().unwrap_or(1)));
                    // fallback: a number of ours, never not one
                }
                Some(Next::Offset(n, _)) => {
                    vars.insert(
                        "offset".into(),
                        json!(page_text.parse::<u64>().unwrap_or(0)),
                    ); // fallback: as above
                    vars.insert("limit".into(), json!(n));
                }
                _ => {
                    vars.insert("page".into(), page.clone().map_or(J::Null, J::String));
                }
            }
            let b = json!({ "query": p.path, "variables": J::Object(vars) }).to_string();
            ("POST".to_string(), b.into_bytes(), String::new())
        } else if absolute {
            ("GET".to_string(), Vec::new(), page_text.clone())
        } else {
            let limit = match &p.next {
                Some(Next::Offset(n, _)) => n.to_string(),
                _ => String::new(),
            };
            let cursor = run.from.clone().unwrap_or_default(); // fallback: the first pull: no cursor
                                                               // nothing yet to go on from: the request of `else` when there is one
            let (path, body) = match &p.first {
                Some((path, body)) if cursor.is_empty() && page.is_none() => (path, body.clone()),
                _ => (&p.path, p.post.clone()),
            };
            let places = [
                ("{cursor}", cursor.as_str()),
                ("{page}", page_text.as_str()),
                ("{offset}", page_text.as_str()),
                ("{limit}", limit.as_str()),
            ];
            let mut url = path.clone();
            for (k, v) in places {
                url = url.replace(k, &encode(v));
            }
            match (&p.post, body) {
                (Some(_), Some(b)) if !b.is_empty() => {
                    ("POST".to_string(), fill_json(&b, &places).into_bytes(), url)
                }
                (Some(_), _) => ("POST".to_string(), Vec::new(), url),
                _ => ("GET".to_string(), Vec::new(), url),
            }
        };
        let agent = conn.and_then(|c| c.agent.clone());
        let mut pull = if let Some(agent) = agent {
            if p.graphql || absolute || p.post.is_some() {
                return Err("a pull through an agent asks a path of the connection: not GraphQL, not the address of a next page".into());
            }
            crate::deliver::Pull {
                inbound: i.name.clone(),
                job: Some(crate::deliver::JobPull {
                    job: crate::transport::Job::Fetch {
                        conn: crate::transport::Conn::of(&model.manifest, &i.connection)?,
                        ask: crate::transport::Ask::Http { path },
                    },
                    agent: Some(agent),
                    env: self.env.clone(),
                    consent: None,
                }),
                url: String::new(),
                headers: Vec::new(),
                creds: Default::default(),
                timeout: std::time::Duration::from_secs(60),
                method,
                body,
                pager: None,
                queue: None,
            }
        } else {
            let (base, mut headers, mut creds, timeout) =
                crate::deliver::connection_request(&model.manifest, &self.env, &i.connection)?;
            if let Some(u) = creds.consent.as_mut() {
                self.fill_consent(u);
            }
            let url = if host_path {
                let origin = reqwest::Url::parse(&base)
                    .map_err(|e| format!("the connection's url: {e}"))?
                    .origin()
                    .ascii_serialization();
                format!("{origin}{path}")
            } else if absolute {
                // the next page's own address: on the connection's host only
                let origin = |u: &str| crate::deliver::host_of(u);
                if origin(&path) != origin(&base) {
                    return Err(format!(
                        "the next page is at {}, not on the connection's host",
                        origin(&path)
                    ));
                }
                path
            } else {
                format!("{base}{path}")
            };
            if p.graphql || p.post.is_some() {
                headers.push(("Content-Type".into(), "application/json".into()));
            }
            crate::deliver::Pull {
                inbound: i.name.clone(),
                job: None,
                url,
                headers,
                creds,
                timeout,
                method,
                body,
                pager: None,
                queue: None,
            }
        };
        pull.pager = Some(run);
        Ok(pull)
    }

    /// Where the page after this one is, from its answer (`doc`, its `Link` header) and how
    /// many messages it had; none: it was the last.
    pub(super) fn next_page(
        &self,
        model: &Model,
        i: &typerule_ir::Inbound,
        doc: &J,
        link: Option<&str>,
        items: &[J],
        run: &PageRun,
    ) -> Option<String> {
        let last = items.last();
        let items = items.len();
        let p = i.pull.as_ref()?;
        let next = p.next.as_ref()?;
        if let Some(w) = &p.next_while {
            if at_keys(doc, &keys_of(model, w)).and_then(|v| v.as_bool()) != Some(true) {
                return None;
            }
        }
        match next {
            Next::Link => link.and_then(next_link),
            Next::Page(first) => {
                let n: u64 = run
                    .page
                    .as_deref()
                    .and_then(|p| p.parse().ok()) // fallback: the first page
                    .unwrap_or(*first as u64); // fallback: the first page
                (items > 0).then(|| (n + 1).to_string())
            }
            Next::Last(field) => {
                match at_keys(last?, &keys_of(model, &(i.ty.clone(), field.clone())))? {
                    J::String(s) if !s.is_empty() => Some(s.clone()),
                    J::Number(n) => Some(n.to_string()),
                    _ => None,
                }
            }
            Next::Offset(limit, from) => {
                let n: u64 = run
                    .page
                    .as_deref()
                    .and_then(|p| p.parse().ok()) // fallback: the first page
                    .unwrap_or(*from as u64); // fallback: the first page
                (items >= *limit as usize && items > 0).then(|| (n + *limit as u64).to_string())
            }
            Next::Field(page, field) => {
                match at_keys(doc, &keys_of(model, &(page.clone(), field.clone())))? {
                    J::String(s) if !s.is_empty() => Some(s.clone()),
                    J::Number(n) => Some(n.to_string()),
                    _ => None,
                }
            }
        }
    }
}
