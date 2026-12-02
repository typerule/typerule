//! Diagrams made from the code (docs/reference/diagrams.md), one subject at a time:
//!
//! - `flow Order.state`: the states of a flow, its transitions (by an action, or automatic when
//!   a condition holds), the reactions that run when a state is entered and the waits on it;
//! - `effects Order.ship`: what happens when an action runs: the fields it writes, the actions
//!   it calls, the transitions it makes, the reactions that follow, the events it emits, where
//!   they are delivered and what runs when they are delivered or fail, to a depth;
//! - `rules Order`: the checks, warnings, required-when, where, unique and frozen rules of an
//!   entity, with the fields each reads;
//! - `formula Order.total`: what a formula reads, down to the stored fields.
//!
//! The graph is neutral (nodes, edges, kinds): `render` draws it as SVG with one layout, the same
//! image in the CLI, Studio and the code editors, or writes it as Mermaid text.

use std::collections::{BTreeSet, HashSet, VecDeque};
use typerule_ir::{
    inline_enum, print, Entity, EntityKind, Expr, ExprKind, FPart, Model, Span, Stmt, StmtKind,
    Trigger, Where,
};
use typerule_types::Report;

mod render;
pub use render::{mermaid, svg, svg_with, Theme};

/// The kinds of diagram, for the commands and the endpoints that list them.
pub const KINDS: &[(&str, &str)] = &[
    (
        "flow",
        "the states of a flow and how a record moves between them: `Order.state`",
    ),
    ("effects", "what happens when an action runs: `Order.ship`"),
    (
        "rules",
        "the rules of an entity and the fields they read: `Order`",
    ),
    (
        "formula",
        "what a formula reads, down to the stored fields: `Order.total`",
    ),
];

/// The most nodes a diagram shows: past them it says what it left out.
const MAX_NODES: usize = 80;

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Graph {
    /// `flow`, `effects`, `rules`, `formula`
    pub kind: String,
    pub subject: String,
    pub title: String,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    /// what was left out (past the depth, past `MAX_NODES`)
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub omitted: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Node {
    pub id: String,
    pub label: String,
    /// start, state, final, action, reaction, event, delivery, outcome, writes, entity, field,
    /// formula, check, warn, rule, ledger, metric
    pub kind: &'static str,
    /// a second line: the condition of a check, the fields written
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// `file.tr:12`, to go to the code
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// transition, automatic, enters, wait, calls, makes, triggers, emits, delivers, outcome,
    /// reads, constrains
    pub kind: &'static str,
}

impl Graph {
    fn new(kind: &str, subject: &str, title: String) -> Graph {
        Graph {
            kind: kind.into(),
            subject: subject.into(),
            title,
            nodes: Vec::new(),
            edges: Vec::new(),
            omitted: Vec::new(),
        }
    }

    /// Adds the node unless there is one with its id; false when the diagram is full.
    fn node(
        &mut self,
        id: &str,
        label: String,
        kind: &'static str,
        note: Option<String>,
        at: Option<String>,
    ) -> bool {
        if self.nodes.iter().any(|n| n.id == id) {
            return true;
        }
        if self.nodes.len() >= MAX_NODES {
            let what = format!("more than {MAX_NODES} boxes: {label} and what follows it");
            if !self.omitted.contains(&what) {
                self.omitted.push(what);
            }
            return false;
        }
        self.nodes.push(Node {
            id: id.into(),
            label,
            kind,
            note,
            at,
        });
        true
    }

    fn edge(&mut self, from: &str, to: &str, label: Option<String>, kind: &'static str) {
        let known = |id: &str| self.nodes.iter().any(|n| n.id == id);
        if !known(from) || !known(to) {
            return;
        }
        let e = Edge {
            from: from.into(),
            to: to.into(),
            label,
            kind,
        };
        if !self.edges.contains(&e) {
            self.edges.push(e);
        }
    }
}

/// A diagram of a kind of `KINDS` about `subject`; `depth` bounds `effects` (3 when none).
pub fn graph(
    project: &typerule_sema::Project,
    model: &Model,
    report: &Report,
    kind: &str,
    subject: &str,
    depth: Option<usize>,
) -> Result<Graph, String> {
    let at = |s: Span| Some(location(project, s));
    match kind {
        "flow" => flow(model, subject, &at),
        "effects" => effects(model, report, subject, depth.unwrap_or(3), &at),
        "rules" => rules(model, subject, &at),
        "formula" => formula(model, report, subject, &at),
        _ => Err(format!(
            "no diagram `{kind}`: {}",
            KINDS.iter().map(|k| k.0).collect::<Vec<_>>().join(", ")
        )),
    }
}

fn location(project: &typerule_sema::Project, span: Span) -> String {
    let f = project.file(span.file);
    let line = f.text[..usize::from(span.range.start()).min(f.text.len())]
        .matches('\n')
        .count()
        + 1;
    let rel = f.path.strip_prefix(&project.root).unwrap_or(&f.path);
    format!("{}:{line}", rel.display())
}

/// `Entity.member`, the entity checked.
fn split<'m>(model: &'m Model, subject: &str, what: &str) -> Result<(&'m Entity, String), String> {
    let (ent, member) = subject
        .split_once('.')
        .ok_or_else(|| format!("expected Entity.{what}, got `{subject}`"))?;
    let e = model
        .entity(ent)
        .ok_or_else(|| format!("unknown entity `{ent}`"))?;
    Ok((e, member.to_string()))
}

/// The word `w` is in the text of `x` (a field or a state named in a condition).
fn mentions(x: &str, w: &str) -> bool {
    x.split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|p| p == w)
}

fn short(text: String) -> String {
    const MAX: usize = 48;
    if text.chars().count() <= MAX {
        return text;
    }
    let cut: String = text.chars().take(MAX - 1).collect();
    format!("{cut}…")
}

/// The text of a message (`"Not enough stock"` → Not enough stock), or the expression.
fn message_text(e: &Expr) -> String {
    match &e.kind {
        ExprKind::Lit(_) | ExprKind::FString(_) => print::expr(e).trim_matches('"').to_string(),
        _ => print::expr(e),
    }
}

// ---- flow -------------------------------------------------------------------------------

fn flow(
    model: &Model,
    subject: &str,
    at: &dyn Fn(Span) -> Option<String>,
) -> Result<Graph, String> {
    let (e, field) = match subject.split_once('.') {
        Some(_) => split(model, subject, "field")?,
        None => {
            let e = model
                .entity(subject)
                .ok_or_else(|| format!("unknown entity `{subject}`"))?;
            let f = e
                .flows
                .first()
                .ok_or_else(|| format!("`{subject}` has no flow"))?;
            (e, f.field.clone())
        }
    };
    let fl = e
        .flows
        .iter()
        .find(|f| f.field == field)
        .ok_or_else(|| format!("`{}.{field}` is not the field of a flow", e.name))?;
    let f = model
        .find_field(e, &field)
        .ok_or_else(|| format!("`{}` has no field `{field}`", e.name))?;
    let variants: Vec<String> =
        f.ty.as_ref()
            .and_then(inline_enum)
            .map(|vs| vs.iter().map(|v| v.name.clone()).collect())
            .unwrap_or_default(); // fallback: a flow over an enum of the model: its states from the transitions
    let mut states: Vec<String> = variants.clone();
    for t in &fl.transitions {
        for s in t.from.iter().chain(std::iter::once(&t.to)) {
            if !states.contains(s) && s != "*" {
                states.push(s.clone());
            }
        }
    }
    let initial = f
        .default
        .as_ref()
        .map(print::expr)
        .or_else(|| states.first().cloned());
    let mut g = Graph::new("flow", subject, format!("{}.{field}", e.name));
    g.node("start", String::new(), "start", None, None);
    for s in &states {
        let leaves = fl
            .transitions
            .iter()
            .any(|t| t.from.contains(s) || t.from.iter().any(|f| f == "*"));
        g.node(
            &format!("s:{s}"),
            s.clone(),
            if leaves { "state" } else { "final" },
            None,
            None,
        );
    }
    if let Some(i) = &initial {
        g.edge("start", &format!("s:{i}"), None, "transition");
    }
    for t in &fl.transitions {
        let froms: Vec<&String> = if t.from.iter().any(|f| f == "*") {
            states.iter().filter(|s| **s != t.to).collect()
        } else {
            t.from.iter().collect()
        };
        let mut label = match (&t.by, &t.when) {
            (Some(by), Some(w)) => format!("{by}() when {}", print::expr(w)),
            (Some(by), None) => format!("{by}()"),
            (None, Some(w)) => format!("when {}", print::expr(w)),
            (None, None) => "automatically".to_string(),
        };
        if let Some(u) = &t.unless {
            label.push_str(&format!(" unless {}", print::expr(u)));
        }
        let kind = if t.by.is_some() {
            "transition"
        } else {
            "automatic"
        };
        for from in froms {
            g.edge(
                &format!("s:{from}"),
                &format!("s:{}", t.to),
                Some(short(label.clone())),
                kind,
            );
        }
    }
    let names = std::iter::once(e.name.as_str())
        .chain(e.traits.iter().map(String::as_str))
        .collect::<Vec<_>>();
    for (i, r) in model.reactions.iter().enumerate() {
        if !names.contains(&r.entity.as_str()) {
            continue;
        }
        match &r.trigger {
            Trigger::Enters(s) if states.contains(s) => {
                let id = format!("r:{i}");
                g.node(
                    &id,
                    format!("on enters {s}"),
                    "reaction",
                    body_summary(&r.body),
                    at(r.span),
                );
                g.edge(&format!("s:{s}"), &id, None, "enters");
            }
            Trigger::Becomes(c) => {
                let text = print::expr(c);
                let on: Vec<&String> = states.iter().filter(|s| mentions(&text, s)).collect();
                if on.is_empty() && !mentions(&text, &field) {
                    continue;
                }
                let id = format!("r:{i}");
                g.node(
                    &id,
                    "wait".into(),
                    "reaction",
                    Some(short(format!("becomes {text}"))),
                    at(r.span),
                );
                for s in on {
                    g.edge(&format!("s:{s}"), &id, None, "wait");
                }
            }
            _ => {}
        }
    }
    Ok(g)
}

/// The first statement of a block, as a note.
fn body_summary(body: &[Stmt]) -> Option<String> {
    let first = body.first()?;
    let more = if body.len() > 1 { " …" } else { "" };
    Some(short(format!(
        "{}{more}",
        print::stmt(first).lines().next().unwrap_or("").trim()
    )))
}

// ---- effects ----------------------------------------------------------------------------

/// What a block of code does that is drawn: the events it emits, the records it creates or
/// deletes (by entity).
#[derive(Default)]
struct Does {
    emits: BTreeSet<String>,
    creates: BTreeSet<String>,
    deletes: bool,
}

fn walk_stmts(model: &Model, stmts: &[Stmt], d: &mut Does) {
    for s in stmts {
        walk_stmt(model, s, d);
    }
}

fn walk_stmt(model: &Model, s: &Stmt, d: &mut Does) {
    match &s.kind {
        StmtKind::Let { value, .. } => walk_expr(model, value, d),
        StmtKind::If {
            cond,
            then,
            otherwise,
            ..
        } => {
            walk_expr(model, cond, d);
            walk_stmts(model, then, d);
            if let Some(o) = otherwise {
                walk_stmts(model, o, d);
            }
        }
        StmtKind::For { iter, body, .. } => {
            walk_expr(model, iter, d);
            walk_stmts(model, body, d);
        }
        StmtKind::Emit(e) => {
            if let ExprKind::Call { callee, args } = &e.kind {
                if let ExprKind::Name(n) = &callee.kind {
                    d.emits.insert(n.clone());
                }
                for a in args {
                    walk_expr(model, &a.value, d);
                }
            }
        }
        StmtKind::Delete(e) => {
            d.deletes = true;
            walk_expr(model, e, d);
        }
        StmtKind::As { body, .. } | StmtKind::Block { body, .. } => walk_stmts(model, body, d),
        StmtKind::Assign { target, value, .. } => {
            walk_expr(model, target, d);
            walk_expr(model, value, d);
        }
        StmtKind::Expr(e) | StmtKind::Return(Some(e)) | StmtKind::Fail(e) => walk_expr(model, e, d),
        StmtKind::Require { cond, .. } => walk_expr(model, cond, d),
        _ => {}
    }
}

fn walk_expr(model: &Model, e: &Expr, d: &mut Does) {
    match &e.kind {
        ExprKind::Call { callee, args } => {
            if let ExprKind::Name(n) = &callee.kind {
                if model
                    .entity(n)
                    .is_some_and(|x| x.kind == EntityKind::Entity)
                {
                    d.creates.insert(n.clone());
                }
            }
            walk_expr(model, callee, d);
            for a in args {
                walk_expr(model, &a.value, d);
            }
        }
        ExprKind::Field { base, .. } => walk_expr(model, base, d),
        ExprKind::Index { base, index } => {
            walk_expr(model, base, d);
            walk_expr(model, index, d);
        }
        ExprKind::Unary { expr, .. } => walk_expr(model, expr, d),
        ExprKind::Binary { lhs, rhs, .. } => {
            walk_expr(model, lhs, d);
            walk_expr(model, rhs, d);
        }
        ExprKind::If {
            cond,
            then,
            otherwise,
        } => {
            walk_expr(model, cond, d);
            walk_expr(model, then, d);
            walk_expr(model, otherwise, d);
        }
        ExprKind::Lambda { body, .. } => walk_expr(model, body, d),
        ExprKind::Tuple(xs) => xs.iter().for_each(|(_, x)| walk_expr(model, x, d)),
        ExprKind::List(xs) => xs.iter().for_each(|a| walk_expr(model, &a.value, d)),
        ExprKind::Set(xs) => xs.iter().for_each(|x| walk_expr(model, x, d)),
        ExprKind::When(arms) => arms.iter().for_each(|(c, x)| {
            if let Some(c) = c {
                walk_expr(model, c, d);
            }
            walk_expr(model, x, d);
        }),
        ExprKind::Match { subject, arms } => {
            walk_expr(model, subject, d);
            arms.iter().for_each(|a| walk_expr(model, &a.body, d));
        }
        ExprKind::Block(stmts) => walk_stmts(model, stmts, d),
        ExprKind::As { body, .. } | ExprKind::Fail(body) => walk_expr(model, body, d),
        ExprKind::FString(parts) => parts.iter().for_each(|p| {
            if let FPart::Expr(x, _) = p {
                walk_expr(model, x, d);
            }
        }),
        _ => {}
    }
}

fn inside(outer: Span, inner: Span) -> bool {
    outer.file == inner.file && outer.range.contains_range(inner.range)
}

/// Something that runs: an action of an entity, or a reaction of the model.
#[derive(Clone, PartialEq)]
enum Runs {
    Action(String, String),
    Reaction(usize),
}

fn effects(
    model: &Model,
    report: &Report,
    subject: &str,
    depth: usize,
    at: &dyn Fn(Span) -> Option<String>,
) -> Result<Graph, String> {
    let (e, action) = split(model, subject, "action")?;
    let known = e.actions.iter().any(|a| a.name == action)
        || e.flows.iter().any(|f| {
            f.transitions
                .iter()
                .any(|t| t.by.as_deref() == Some(action.as_str()))
        });
    if !known {
        return Err(format!("`{}` has no action `{action}`", e.name));
    }
    let mut g = Graph::new("effects", subject, format!("when {subject}() runs"));
    let mut queue: VecDeque<(Runs, usize)> =
        VecDeque::from([(Runs::Action(e.name.clone(), action.clone()), 0)]);
    let mut seen: HashSet<String> = HashSet::new();
    while let Some((runs, level)) = queue.pop_front() {
        let id = match &runs {
            Runs::Action(en, a) => format!("a:{en}.{a}"),
            Runs::Reaction(i) => format!("r:{i}"),
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        let (ent, span, body): (String, Option<Span>, &[Stmt]) = match &runs {
            Runs::Action(en, a) => {
                let Some(ex) = model.entity(en) else { continue };
                let act = ex.actions.iter().find(|x| &x.name == a);
                (
                    en.clone(),
                    act.map(|x| x.span),
                    act.map(|x| x.body.as_slice()).unwrap_or(&[]),
                )
            }
            Runs::Reaction(i) => {
                let r = &model.reactions[*i];
                (r.entity.clone(), Some(r.span), r.body.as_slice())
            }
        };
        let label = match &runs {
            Runs::Action(en, a) => format!("{en}.{a}()"),
            Runs::Reaction(i) => trigger_text(&model.reactions[*i]),
        };
        let kind = if matches!(runs, Runs::Action(..)) {
            "action"
        } else if matches!(runs, Runs::Reaction(i) if model.reactions[i].trigger.is_outcome()) {
            "outcome"
        } else {
            "reaction"
        };
        if !g.node(&id, label, kind, None, span.and_then(at)) {
            continue;
        }
        if level >= depth {
            g.omitted.push(format!(
                "what follows {} (past the depth {depth})",
                g.nodes.last().map_or_else(String::new, |n| n.label.clone())
            ));
            continue;
        }
        // the fields it writes, from the checker's record of every assignment
        let mut written: BTreeSet<(String, String)> = BTreeSet::new();
        if let Some(sp) = span {
            for (node, places) in &report.writes {
                if places.iter().any(|(_, s)| inside(sp, *s)) {
                    written.insert(node.clone());
                }
            }
        }
        // a transition it makes
        let mut entered: Vec<(String, String, String)> = Vec::new();
        if let Runs::Action(en, a) = &runs {
            if let Some(ex) = model.entity(en) {
                for fl in &ex.flows {
                    for t in fl
                        .transitions
                        .iter()
                        .filter(|t| t.by.as_deref() == Some(a.as_str()))
                    {
                        entered.push((en.clone(), fl.field.clone(), t.to.clone()));
                        written.insert((en.clone(), fl.field.clone()));
                    }
                }
            }
        }
        if !written.is_empty() {
            let wid = format!("w:{id}");
            let list: Vec<String> = written.iter().map(|(en, f)| format!("{en}.{f}")).collect();
            g.node(
                &wid,
                "writes".into(),
                "writes",
                Some(short(list.join(", "))),
                None,
            );
            g.edge(&id, &wid, None, "writes");
        }
        let mut d = Does::default();
        walk_stmts(model, body, &mut d);
        // the actions it calls: the members named in its code that are actions
        if let Some(sp) = span {
            let mut called: BTreeSet<(String, String)> = BTreeSet::new();
            for (s, (en, m)) in &report.accesses {
                if inside(sp, *s)
                    && model.entity(en).is_some_and(|x| {
                        x.actions.iter().any(|a| &a.name == m)
                            || x.flows.iter().any(|f| {
                                f.transitions
                                    .iter()
                                    .any(|t| t.by.as_deref() == Some(m.as_str()))
                            })
                    })
                {
                    called.insert((en.clone(), m.clone()));
                }
            }
            for (en, m) in called {
                let to = format!("a:{en}.{m}");
                let lbl = format!("{en}.{m}()");
                if g.node(&to, lbl, "action", None, None) {
                    g.edge(&id, &to, None, "calls");
                    queue.push_back((Runs::Action(en, m), level + 1));
                }
            }
        }
        // the states it enters, and what each brings
        for (en, field, to) in &entered {
            let sid = format!("s:{en}.{field}.{to}");
            g.node(&sid, format!("{en}.{field} → {to}"), "state", None, None);
            g.edge(&id, &sid, None, "makes");
        }
        // the reactions that follow: a state entered, a field changed, a record created or deleted
        for (i, r) in model.reactions.iter().enumerate() {
            let fires = match &r.trigger {
                Trigger::Enters(s) => entered.iter().any(|(en, _, to)| en == &r.entity && to == s),
                Trigger::Changes => written.iter().any(|(en, _)| en == &r.entity),
                Trigger::Becomes(c) => {
                    let text = print::expr(c);
                    written
                        .iter()
                        .any(|(en, f)| en == &r.entity && mentions(&text, f))
                }
                Trigger::Created => d.creates.contains(&r.entity),
                Trigger::Deleted => d.deletes && ent == r.entity,
                Trigger::Before(a) => {
                    matches!(&runs, Runs::Action(en, x) if en == &r.entity && x == a)
                }
                _ => false,
            };
            if !fires {
                continue;
            }
            let rid = format!("r:{i}");
            let from = match &r.trigger {
                Trigger::Enters(s) => entered
                    .iter()
                    .find(|(en, _, to)| en == &r.entity && to == s)
                    .map(|(en, f, to)| format!("s:{en}.{f}.{to}"))
                    .unwrap_or_else(|| id.clone()), // fallback: drawn from the action itself
                _ => id.clone(),
            };
            if g.node(
                &rid,
                trigger_text(r),
                "reaction",
                body_summary(&r.body),
                at(r.span),
            ) {
                if matches!(r.trigger, Trigger::Before(_)) {
                    g.edge(&rid, &id, Some("before".into()), "triggers");
                } else {
                    g.edge(&from, &rid, None, "triggers");
                }
                queue.push_back((Runs::Reaction(i), level + 1));
            }
        }
        // the events it emits, where they go, what runs when they are delivered or fail
        for ev in &d.emits {
            let eid = format!("e:{ev}");
            g.node(
                &eid,
                format!("emit {ev}"),
                "event",
                None,
                model.event(ev).and_then(|x| at(x.span)),
            );
            g.edge(&id, &eid, None, "emits");
            for (oi, o) in model
                .outbounds
                .iter()
                .enumerate()
                .filter(|(_, o)| &o.event == ev)
            {
                let oid = format!("o:{oi}");
                let lbl = match &o.path {
                    Some(p) => format!("→ {} {p}", o.connection),
                    None => format!("→ {}", o.connection),
                };
                g.node(
                    &oid,
                    lbl,
                    "delivery",
                    Some("after the commit, retried".into()),
                    at(o.span),
                );
                g.edge(&eid, &oid, None, "delivers");
                for (i, r) in model.reactions.iter().enumerate() {
                    if &r.entity == ev && r.trigger.is_outcome() {
                        let rid = format!("r:{i}");
                        let word = trigger_word(&r.trigger);
                        if g.node(
                            &rid,
                            trigger_text(r),
                            "outcome",
                            body_summary(&r.body),
                            at(r.span),
                        ) {
                            g.edge(&oid, &rid, Some(word.into()), "outcome");
                            queue.push_back((Runs::Reaction(i), level + 1));
                        }
                    }
                }
            }
        }
    }
    g.omitted.dedup();
    Ok(g)
}

fn trigger_word(t: &Trigger) -> &'static str {
    match t {
        Trigger::Delivered => "delivered",
        Trigger::Failed => "failed",
        Trigger::Expired => "expired",
        Trigger::Skipped => "skipped",
        Trigger::Rejected => "rejected",
        _ => "",
    }
}

fn trigger_text(r: &typerule_ir::Reaction) -> String {
    short(match &r.trigger {
        Trigger::Enters(s) => format!("on {} enters {s}", r.entity),
        Trigger::Becomes(e) => format!("on {} becomes {}", r.entity, print::expr(e)),
        Trigger::Before(a) => format!("before {}.{a}", r.entity),
        Trigger::Created => format!("on {} created", r.entity),
        Trigger::Changes => format!("on {} changes", r.entity),
        Trigger::Deleted => format!("on {} deleted", r.entity),
        t => format!("on {} {}", r.entity, trigger_word(t)),
    })
}

// ---- rules ------------------------------------------------------------------------------

fn rules(
    model: &Model,
    subject: &str,
    at: &dyn Fn(Span) -> Option<String>,
) -> Result<Graph, String> {
    let e = model
        .entity(subject)
        .ok_or_else(|| format!("unknown entity `{subject}`"))?;
    let mut g = Graph::new("rules", subject, format!("the rules of {subject}"));
    let fields: Vec<String> = model.all_fields(e).iter().map(|f| f.name.clone()).collect();
    let field = |g: &mut Graph, name: &str| {
        let id = format!("f:{name}");
        let kind = if model
            .find_field(e, name)
            .is_some_and(|f| f.formula.is_some())
        {
            "formula"
        } else {
            "field"
        };
        g.node(&id, name.to_string(), kind, None, None);
        id
    };
    let rule = |g: &mut Graph,
                id: String,
                label: String,
                kind: &'static str,
                note: Option<String>,
                span: Span,
                reads: &str,
                on: Option<&str>| {
        g.node(&id, short(label), kind, note.map(short), at(span));
        for f in fields
            .iter()
            .filter(|f| mentions(reads, f) || on == Some(f.as_str()))
        {
            let fid = field(g, f);
            g.edge(
                &fid,
                &id,
                None,
                if on == Some(f.as_str()) {
                    "constrains"
                } else {
                    "reads"
                },
            );
        }
    };
    for (i, c) in e.checks.iter().enumerate() {
        let cond = print::expr(&c.cond);
        let kind = if c.warn { "warn" } else { "check" };
        rule(
            &mut g,
            format!("c:{i}"),
            message_text(&c.message),
            kind,
            Some(cond.clone()),
            c.span,
            &cond,
            None,
        );
    }
    for f in model.all_fields(e) {
        if let Some(r) = &f.required_when {
            let cond = print::expr(r);
            rule(
                &mut g,
                format!("q:{}", f.name),
                format!("{} required", f.name),
                "rule",
                Some(format!("when {cond}")),
                f.span,
                &cond,
                Some(&f.name),
            );
        }
        if let Some(w) = &f.where_ {
            let text = match w {
                Where::Compare(op, x) => format!("{} {}", print::binop(*op), print::expr(x)),
                Where::Expr(x) => print::expr(x),
            };
            rule(
                &mut g,
                format!("w:{}", f.name),
                format!("{} where {text}", f.name),
                "rule",
                None,
                f.span,
                &text,
                Some(&f.name),
            );
        }
        if f.unique {
            rule(
                &mut g,
                format!("u:{}", f.name),
                format!("{} unique", f.name),
                "rule",
                None,
                f.span,
                "",
                Some(&f.name),
            );
        }
    }
    for (i, u) in e.uniques.iter().enumerate() {
        let list = u.fields.join(", ");
        let when = u.when.as_ref().map(|w| format!("when {}", print::expr(w)));
        rule(
            &mut g,
            format!("uq:{i}"),
            format!("unique ({list})"),
            "rule",
            when,
            u.span,
            &list,
            None,
        );
    }
    if let Some(fr) = &e.frozen {
        let cond = print::expr(&fr.when);
        let note = if fr.except.is_empty() {
            None
        } else {
            Some(format!("except {}", fr.except.join(", ")))
        };
        rule(
            &mut g,
            "frozen".into(),
            format!("frozen when {cond}"),
            "rule",
            note,
            fr.span,
            &cond,
            None,
        );
    }
    if g.nodes.is_empty() {
        return Err(format!("`{subject}` has no rules"));
    }
    Ok(g)
}

// ---- formula ----------------------------------------------------------------------------

fn formula(
    model: &Model,
    report: &Report,
    subject: &str,
    at: &dyn Fn(Span) -> Option<String>,
) -> Result<Graph, String> {
    let (e, field) = split(model, subject, "field")?;
    let f = model
        .find_field(e, &field)
        .ok_or_else(|| format!("`{}` has no field `{field}`", e.name))?;
    let mut g = Graph::new("formula", subject, format!("what {subject} reads"));
    let root = (e.name.clone(), field.clone());
    let kind_of = |n: &(String, String)| -> &'static str {
        if n.0 == "metric" {
            "metric"
        } else if n.1 == "*" {
            "ledger"
        } else if model
            .entity(&n.0)
            .and_then(|x| model.find_field(x, n.1.trim_end_matches("#default")))
            .is_some_and(|x| x.formula.is_some())
        {
            "formula"
        } else {
            "field"
        }
    };
    let label = |n: &(String, String)| -> String {
        if n.0 == "metric" {
            format!("metric {}", n.1)
        } else if n.1 == "*" {
            format!("{} (ledger)", n.0)
        } else {
            format!("{}.{}", n.0, n.1.trim_end_matches("#default"))
        }
    };
    let id = |n: &(String, String)| format!("n:{}.{}", n.0, n.1);
    let note = f
        .formula
        .as_ref()
        .map(|x| short(format!("= {}", print::expr(x))));
    g.node(&id(&root), label(&root), kind_of(&root), note, at(f.span));
    let mut queue: VecDeque<((String, String), usize)> = VecDeque::from([(root, 0)]);
    let mut seen = HashSet::new();
    while let Some((n, depth)) = queue.pop_front() {
        if !seen.insert(n.clone()) || depth >= 8 {
            continue;
        }
        let mut kids: Vec<(String, String)> = report
            .reads
            .get(&n)
            .map(|v| v.iter().map(|(t, _)| t.clone()).collect())
            .unwrap_or_default(); // fallback: a stored field reads nothing
        kids.sort();
        kids.dedup();
        for k in kids {
            if k.1 == "*" && k.0 == n.0 {
                continue;
            }
            let note = model
                .entity(&k.0)
                .and_then(|x| model.find_field(x, k.1.trim_end_matches("#default")))
                .and_then(|x| x.formula.as_ref())
                .map(|x| short(format!("= {}", print::expr(x))));
            if g.node(&id(&k), label(&k), kind_of(&k), note, None) {
                g.edge(&id(&k), &id(&n), None, "reads");
                queue.push_back((k, depth + 1));
            }
        }
    }
    Ok(g)
}
