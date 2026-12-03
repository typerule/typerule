//! The requests of an `outbound … as e:` block (`post`, `get`, `soap`, `graphql`…, with
//! their headers), what an outbound says about the answer (`reply … at … else …`, `errors at`,
//! `hold on`), the value its reactions get, and the lines of an `inbound` that ask the other
//! side (`fetch`, the pages of a pull).

use super::documents::rendered;
use super::Checker;
use crate::ty::T;
use typerule_ir::*;

/// The headers TypeRule writes itself: a request of the code does not set them.
pub const OWNED_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "content-type",
    "content-length",
    "transfer-encoding",
    "connection",
    "host",
    "cookie",
    "idempotency-key",
];

/// Whether a header is one the code may set on a request.
pub fn header_allowed(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && !OWNED_HEADERS.contains(&l.as_str())
        && !l.starts_with("typerule-")
}

fn is_record_of(m: &Model, t: &T, formats: &[&str]) -> bool {
    match t.unopt() {
        T::Ent(r) => m
            .entity(r)
            .and_then(|e| e.format.as_deref())
            .is_some_and(|f| formats.contains(&f)),
        _ => false,
    }
}

impl<'m> Checker<'m> {
    /// `post(path, body, headers = {…})` and the other requests an HTTP outbound ends with.
    pub(super) fn check_request(&mut self, n: &str, args: &[Arg], span: Span) -> T {
        let named: &[&str] = match n {
            "soap" => &["path", "body", "action", "headers"],
            "graphql" => &["query", "variables", "path", "headers"],
            "get" | "head" => &["path", "headers"],
            "upload" => &["path", "file", "chunk", "style", "commit", "headers"],
            "post" | "put" | "patch" => &["path", "body", "headers", "content_type", "metadata"],
            _ => &["path", "body", "headers", "content_type"],
        };
        let roles: &[&str] = match n {
            "graphql" => &["query", "variables"],
            "get" | "head" => &["path"],
            "upload" => &["path", "file"],
            _ => &["path", "body"],
        };
        let mut seen: Vec<&str> = Vec::new();
        let mut positional = 0;
        for a in args {
            let t = self.infer(&a.value);
            let role = match a.name.as_deref() {
                Some(k) if named.contains(&k) => k,
                Some(k) => {
                    self.error(
                        a.value.span,
                        format!(
                            "`{n}` has no argument `{k}` (it takes {})",
                            named.join(", ")
                        ),
                    );
                    continue;
                }
                None => {
                    positional += 1;
                    match roles.get(positional - 1) {
                        Some(r) => r,
                        None => {
                            self.error(a.value.span, format!("`{n}` takes {} by position, the others by name (`headers = {{\"X-Name\": value}}`)", roles.join(" and ")));
                            continue;
                        }
                    }
                }
            };
            seen.push(role);
            let m = self.m;
            let ok = match role {
                "path" | "query" | "action" | "content_type" | "commit" => {
                    matches!(t.unopt(), T::Text(_) | T::Unknown)
                }
                "file" => {
                    if !field_path(&a.value) || !matches!(t.unopt(), T::Text("File") | T::Unknown) {
                        self.error(a.value.span, "`upload(…)`: the file is a `File` field of a record or of the event: `e.document.pdf`");
                    }
                    true
                }
                "chunk" => {
                    if let ExprKind::Lit(Lit::Str(c)) = &a.value.kind {
                        if chunk_bytes(c).is_none() {
                            self.error(a.value.span, format!("`chunk = \"{c}\"`: a size of 256 KB to 100 MB, in KB or MB (`\"5MB\"`)"));
                        }
                    }
                    matches!(t.unopt(), T::Text(_) | T::Unknown)
                }
                "style" => {
                    if !matches!(&a.value.kind, ExprKind::Lit(Lit::Str(s)) if s == "ranges" || s == "dropbox")
                    {
                        self.error(a.value.span, "`style` is \"ranges\" (the default: PUTs with `Content-Range`, Graph and Drive) or \"dropbox\" (its upload session)");
                    }
                    true
                }
                "metadata" => {
                    if !is_record_of(m, &t, &["json"]) && t != T::Unknown {
                        self.error(a.value.span, "`metadata` is a record `from json`, sent before the file in a `multipart/related` body (Drive)");
                    }
                    true
                }
                "body" if n == "soap" => is_record_of(m, &t, &["xml"]) || t == T::Unknown,
                "body" if *t.unopt() == T::Text("File") && !field_path(&a.value) => {
                    self.error(a.value.span, format!("`{n}(…)`: a file is sent from where it is kept, a field of a record or of the event: `e.contract.pdf`"));
                    true
                }
                "body" => {
                    is_record_of(m, &t, &["json", "form", "xml", "multipart"])
                        || matches!(t.unopt(), T::Text(_) | T::Unknown)
                        || *t.unopt() == rendered()
                }
                "variables" => is_record_of(m, &t, &["json"]) || matches!(t, T::Unknown | T::None),
                "headers" => {
                    self.check_headers(&a.value, &t);
                    true
                }
                _ => true,
            };
            if !ok {
                let what = match role {
                    "body" if n == "soap" => "the body of a SOAP request is a record `from xml`: the envelope is TypeRule's",
                    "body" => "the body is a record `from json`, `from form`, `from xml` or `from multipart`, text, a `File` or a document rendered",
                    "variables" => "the variables of a GraphQL request are a record `from json`",
                    _ => "it is text",
                };
                self.error(a.value.span, format!("`{n}(…)`: {what}"));
            }
        }
        if n == "upload" && !seen.contains(&"file") {
            self.error(span, "`upload` sends a file: `upload(e.document.upload_url, e.document.pdf, chunk = \"5MB\")`");
        }
        let first = if n == "graphql" { "query" } else { "path" };
        if !seen.contains(&first) {
            self.error(
                span,
                format!(
                    "`{n}` needs its {first}: `{}`",
                    match n {
                        "graphql" => "graphql(\"mutation($o: Input!) { … }\", Vars(o=…))",
                        "soap" => "soap(\"/service\", Body(…), action=\"urn:Action\")",
                        "get" | "head" => "get(\"/orders/1\")",
                        _ => "post(\"/orders\", body)",
                    }
                ),
            );
        }
        if n == "soap" && !seen.contains(&"body") {
            self.error(
                span,
                "`soap` sends a body: `soap(path, Request(…), action=\"…\")`",
            );
        }
        T::None
    }

    /// `headers = {"Dropbox-API-Arg": json(args)}`: pairs of a name and a text (a pair whose
    /// value is none is not sent); never TypeRule's own or the credentials.
    fn check_headers(&mut self, e: &Expr, t: &T) {
        let pair_ok = |t: &T| match t {
            T::Tuple(items) if items.len() == 2 => {
                matches!(items[0].1.unopt(), T::Text(_) | T::Unknown)
                    && matches!(items[1].1.unopt(), T::Text(_) | T::Unknown | T::None)
            }
            T::Unknown => true,
            _ => false,
        };
        let ok = match t {
            T::Coll {
                elem, set: false, ..
            } => pair_ok(elem),
            T::Unknown => true,
            _ => false,
        };
        if !ok {
            self.error(e.span, "`headers` are pairs of a name and a text: `headers = {\"Dropbox-API-Arg\": json(args)}`");
            return;
        }
        if let ExprKind::List(items) = &e.kind {
            for a in items {
                if let ExprKind::Tuple(pair) = &a.value.kind {
                    if let Some((
                        _,
                        Expr {
                            kind: ExprKind::Lit(Lit::Str(h)),
                            span,
                        },
                    )) = pair.first()
                    {
                        if !header_allowed(h) {
                            self.error(*span, format!("`{h}` is not a header the code sets: the authentication, the type and length of the body, the idempotency key and TypeRule's own are TypeRule's"));
                        }
                    }
                }
            }
        }
    }

    /// The `reply` line and the lines about the answer of an outbound.
    pub(super) fn check_answer(&mut self, o: &Outbound, kind: &str) {
        let m = self.m;
        let readable = |r: &str| {
            r == "File"
                || m.entity(r)
                    .is_some_and(|e| matches!(e.format.as_deref(), Some("json" | "xml")))
        };
        if let Some(r) = &o.reply {
            if kind != "http" {
                self.error(o.span, "`reply` reads the answer of an HTTP connection");
            } else if !readable(r) {
                self.error(
                    o.span,
                    format!("`reply {r}`: a record `from json` or `from xml` to read the answer, or `File` to keep it as it is"),
                );
            }
        }
        if let Some(e) = &o.answer.otherwise {
            if !m
                .entity(e)
                .is_some_and(|x| matches!(x.format.as_deref(), Some("json" | "xml")))
            {
                self.error(
                    o.span,
                    format!("`else {e}`: a refusal is read as a record `from json` or `from xml`"),
                );
            }
        }
        if let Some(p) = &o.answer.at {
            if o.reply.as_deref() == Some("File") || p.is_empty() || p.split('.').any(str::is_empty)
            {
                self.error(o.span, format!("`at \"{p}\"`: where the reply is in a JSON answer, keys separated by dots (`data.orderCreate.order`)"));
            }
        }
        if let Some(p) = &o.answer.errors_at {
            if p.is_empty() || p.split('.').any(str::is_empty) {
                self.error(o.span, format!("`errors at \"{p}\"`: keys separated by dots (`data.orderCreate.userErrors`)"));
            }
        }
    }

    /// What the outcome reactions get about the answer: its body, its headers, and with `else E`
    /// a refusal read as `E`.
    pub(super) fn answer_fields(
        &mut self,
        o: Option<&Outbound>,
        out: &mut Vec<(Option<String>, T)>,
    ) {
        out.push((Some("body".to_string()), T::Opt(Box::new(T::text()))));
        out.push((
            Some("headers".to_string()),
            T::list(T::Tuple(vec![(None, T::text()), (None, T::text())])),
        ));
        out.push((Some("idempotency_key".to_string()), T::text()));
        if let Some(e) = o.and_then(|o| o.answer.otherwise.clone()) {
            out.push((Some("error_reply".to_string()), T::Opt(Box::new(T::Ent(e)))));
        }
    }

    /// The `fetch` lines and the pages of a pull of an inbound; the fetched values bound for
    /// the code.
    pub(super) fn check_inbound_asks(&mut self, i: &Inbound, pulls: &str) {
        let m = self.m;
        for f in &i.fetches {
            match &f.via {
                None if pulls != "path" => self.error(
                    f.span,
                    "`fetch` asks an HTTP connection: the sender, for the whole of what changed; another one with `fetch via <connection> \"…\"`",
                ),
                Some(v) => match m.manifest.connection(v) {
                    None => self.error(
                        f.span,
                        format!("no connection `{v}` in typerule.toml ([connections.{v}])"),
                    ),
                    Some(c) if c.kind_name() != "http" => self.error(
                        f.span,
                        format!("`fetch via {v}`: `{v}` is a {} connection, `fetch` asks an HTTP one", c.kind_name()),
                    ),
                    _ => {}
                },
                None => {}
            }
            let t = self.infer(&f.path);
            if !matches!(t.unopt(), T::Text(_) | T::Unknown) {
                self.error(f.path.span, "`fetch` takes the path, as text: `fetch f\"/v2/payments/{m.id}\" as p: MolliePayment`");
            }
            if let ExprKind::Lit(Lit::Str(p)) = &f.path.kind {
                if !p.starts_with('/') || p.contains("..") {
                    self.error(
                        f.path.span,
                        format!(
                            "the path `{p}` is a path of the connection's url: from `/`, no `..`"
                        ),
                    );
                }
            }
            if !m
                .entity(&f.ty)
                .is_some_and(|e| matches!(e.format.as_deref(), Some("json" | "xml")))
            {
                self.error(
                    f.span,
                    format!(
                        "`{}`: what is fetched is read as a record `from json` or `from xml`",
                        f.ty
                    ),
                );
            }
            if f.binding == i.binding
                || i.fetches.iter().filter(|g| g.binding == f.binding).count() > 1
            {
                self.error(
                    f.span,
                    format!("`{}` is already a name of this inbound", f.binding),
                );
            }
            let t = T::Ent(f.ty.clone());
            self.bind(&f.binding, if f.optional { T::Opt(Box::new(t)) } else { t });
        }
        let Some(p) = &i.pull else { return };
        if (p.graphql || p.next.is_some() || p.post.is_some()) && pulls != "path" {
            self.error(i.span, "the pages and GraphQL are of an HTTP pull");
            return;
        }
        for body in p
            .post
            .iter()
            .chain(p.first.iter().filter_map(|f| f.1.as_ref()))
        {
            // the body with its places filled as the first page would have them
            let filled = ["{cursor}", "{page}", "{offset}", "{limit}"]
                .iter()
                .fold(body.clone(), |b, k| {
                    b.replace(&format!("\"{k}\""), "null").replace(k, "0")
                });
            if !body.is_empty() && serde_json::from_str::<serde_json::Value>(&filled).is_err() {
                self.error(i.span, format!("`with \"{body}\"`: the body of the pull is JSON (`{{cursor}}`, `{{page}}`, `{{offset}}`, `{{limit}}` where they go)"));
            }
        }
        if let Some(c) = &p.cursor {
            if let Some((page, field)) = page_field(m, c, &i.binding) {
                let ok = m
                    .entity(&page)
                    .filter(|e| e.format.as_deref() == Some("json"))
                    .and_then(|e| m.find_field(e, &field))
                    .is_some_and(
                        |f| matches!(&f.ty, Some(Ty::Optional(t)) if named(t, &["Text", "Int"])),
                    );
                if !ok {
                    self.error(c.span, format!("`cursor {page}.{field}`: an optional field (`Text?` or `Int?`) of a record `from json`, the answer: where the next pull starts"));
                }
            }
        }
        if p.graphql && !p.path.contains('{') {
            self.error(i.span, "`pull graphql` takes a query: `pull graphql \"query($cursor: String) { orders(after: $cursor) { … } }\" every 5 minutes`");
        }
        let field_of = |(page, field): &(String, String)| {
            m.entity(page)
                .filter(|e| e.format.as_deref() == Some("json"))
                .and_then(|e| m.find_field(e, field))
        };
        let holder = if p.graphql { "the query" } else { "the path" };
        match &p.next {
            Some(Next::Page(_)) if !p.path.contains(if p.graphql { "$page" } else { "{page}" }) => {
                self.error(
                    i.span,
                    format!(
                        "`next page`: {holder} says where the number goes (`{}`)",
                        if p.graphql { "$page" } else { "{page}" }
                    ),
                );
            }
            Some(Next::Last(field)) => {
                if m.entity(&i.ty)
                    .and_then(|e| m.find_field(e, field))
                    .is_none()
                {
                    self.error(
                        i.span,
                        format!(
                            "`next {}.{field}`: a field of `{}`, the messages",
                            i.binding, i.ty
                        ),
                    );
                }
            }
            Some(Next::Offset(n, _)) => {
                if *n == 0 {
                    self.error(i.span, "`next offset 100`: how many messages a page has");
                }
                if !p
                    .path
                    .contains(if p.graphql { "$offset" } else { "{offset}" })
                {
                    self.error(
                        i.span,
                        format!(
                            "`next offset`: {holder} says where it goes (`{}`)",
                            if p.graphql { "$offset" } else { "{offset}" }
                        ),
                    );
                }
            }
            Some(Next::Field(page, field)) => {
                let ok = field_of(&(page.clone(), field.clone())).is_some_and(
                    |f| matches!(&f.ty, Some(Ty::Optional(t)) if named(t, &["Text", "Int"])),
                );
                if !ok {
                    self.error(i.span, format!("`next {page}.{field}`: an optional field (`Text?` or `Int?`) of a record `from json`, the answer: the next page's token or address"));
                }
            }
            _ => {}
        }
        if let Some(w) = &p.next_while {
            let ok =
                field_of(w).is_some_and(|f| f.ty.as_ref().is_some_and(|t| named(t, &["Bool"])));
            if !ok {
                self.error(
                    i.span,
                    format!(
                        "`while {}.{}`: a `Bool` field of a record `from json`, the answer",
                        w.0, w.1
                    ),
                );
            }
        }
        if p.next.is_some() && p.items.is_none() && p.graphql {
            self.error(
                i.span,
                "the messages of a GraphQL answer are in its `data`: `items Page.orders`",
            );
        }
    }
}

/// `cursor Page.field`: a field of the page (a record `from` a format other than the
/// messages'), not of the messages.
pub fn page_field(m: &Model, e: &Expr, binding: &str) -> Option<(String, String)> {
    match &e.kind {
        ExprKind::Field { base, name, .. } => match &base.kind {
            ExprKind::Name(n)
                if n != binding && m.entity(n).is_some_and(|x| x.format.is_some()) =>
            {
                Some((n.clone(), name.clone()))
            }
            _ => None,
        },
        _ => None,
    }
}

/// The bytes of a chunk (`"5MB"`, `"320KB"`), from 256 KB to 100 MB.
pub fn chunk_bytes(s: &str) -> Option<u64> {
    let t = s.trim().to_ascii_uppercase();
    let (n, unit) = if let Some(n) = t.strip_suffix("MB") {
        (n, 1u64 << 20)
    } else {
        (t.strip_suffix("KB")?, 1u64 << 10)
    };
    let b = n.trim().parse::<u64>().ok()? * unit; // fallback: not a number: not a size
    (256 << 10..=100 << 20).contains(&b).then_some(b)
}

/// A field read from a record or the event (`e.contract.pdf`, `e.pdf ?? fallback`): what the
/// interpreter tells a file by.
fn field_path(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Field { .. } => true,
        ExprKind::Binary {
            op: BinOp::Coalesce,
            lhs,
            ..
        } => field_path(lhs),
        _ => false,
    }
}

/// Whether a declared type is one of these names (or an optional of one).
fn named(t: &Ty, names: &[&str]) -> bool {
    match t {
        Ty::Optional(i) => named(i, names),
        Ty::Path { segments, .. } => segments.len() == 1 && names.contains(&segments[0].as_str()),
        _ => false,
    }
}

/// What `pull "…"` names on a connection with `queue`, as an example.
pub(super) fn queue_example(q: Option<typerule_sema::manifest::Queue>) -> &'static str {
    use typerule_sema::manifest::Queue;
    match q {
        Some(Queue::Sqs) | None => "/123456789012/orders",
        Some(Queue::ServiceBus) => "/orders",
        Some(Queue::PubSub) => "/projects/acme/subscriptions/orders",
        Some(Queue::Cometd) => "/event/Order__e",
    }
}

/// What is wrong with the queue a pull names, for its kind: an SQS queue's path
/// (`/<account>/<name>`), a Service Bus queue or topic subscription, a Pub/Sub subscription, a
/// channel of the Streaming API (`?replay=-2`: every event kept, the first time).
pub(super) fn queue_path_wrong(
    q: Option<typerule_sema::manifest::Queue>,
    path: &str,
) -> Option<String> {
    use typerule_sema::manifest::Queue;
    let name = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
    };
    let parts: Vec<&str> = path.strip_prefix('/').unwrap_or("").split('/').collect();
    let ok = path.starts_with('/')
        && !path.contains("..")
        && match q {
            Some(Queue::Sqs) | None => {
                parts.len() == 2 && parts[0].bytes().all(|b| b.is_ascii_digit()) && name(parts[1])
            }
            Some(Queue::ServiceBus) => match parts.as_slice() {
                [q] => name(q),
                [t, "subscriptions", s] => name(t) && name(s),
                _ => false,
            },
            Some(Queue::PubSub) => {
                matches!(parts.as_slice(), ["projects", p, "subscriptions", s] if name(p) && name(s))
            }
            Some(Queue::Cometd) => {
                let channel = path.strip_suffix("?replay=-2").unwrap_or(path);
                let parts: Vec<&str> = channel[1..].split('/').collect();
                matches!(parts.as_slice(), [kind, n] if ["event", "data", "topic", "u"].contains(kind) && name(n))
            }
        };
    (!ok).then(|| {
        format!(
            "`{path}`: {}",
            match q {
                Some(Queue::Sqs) | None => "the path of the queue's url, `/<account>/<name>` (`/123456789012/orders`)",
                Some(Queue::ServiceBus) => "a queue (`/orders`) or a topic's subscription (`/orders/subscriptions/typerule`)",
                Some(Queue::PubSub) => "a subscription, `/projects/<project>/subscriptions/<name>`",
                Some(Queue::Cometd) => "a channel, `/event/<Event>__e` or `/data/<Object>ChangeEvent` (`?replay=-2` after it: every event kept, the first time)",
            }
        )
    })
}
