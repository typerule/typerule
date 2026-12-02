//! Diagrams made from the code (docs/reference/diagrams.md), one subject at a time, each in the
//! notation made for its question:
//!
//! - `state Order.state`: a **state diagram** (statechart): the states, and on every transition
//!   what makes it — a user, a message received, the outcome of a delivery, the entry into a
//!   state, a wait on the clock, a condition — with its guard (graphs/state.rs);
//! - `sequence Order.submit`: a **sequence diagram** of what the action sets in motion: the
//!   user, the entities, the connections, in the order things happen (graphs/sequence.rs); the
//!   same for a recorded run is `typerule_runtime::sequence`;
//! - `rules Order`: a **table** of the rules of an entity (graphs/rules.rs);
//! - `formula Order.total`: a **graph** of what a formula reads, down to the stored fields.
//!
//! State and sequence diagrams are Mermaid text, which the clients draw (Studio, the code editors,
//! the sandbox, GitHub); the graph of a formula is drawn here as SVG too (graphs/render.rs).

use std::collections::{HashSet, VecDeque};
use typerule_ir::{
    inline_enum, print, Entity, Expr, ExprKind, Model, Span, Stmt, StmtKind, Trigger, Where,
};
use typerule_types::Report;

mod code;
mod render;
mod rules;
mod sequence;
mod state;
pub use render::{mermaid, svg, svg_with, Theme};
pub use rules::Table;
pub use state::{Arrow, Chart};

/// The kinds of diagram, for the commands and the endpoints that list them.
pub const KINDS: &[(&str, &str)] = &[
    (
        "state",
        "the states of a flow and what makes each transition: `Order.state`",
    ),
    (
        "sequence",
        "what an action sets in motion, lane by lane: `Order.submit`",
    ),
    ("rules", "the rules of an entity, as a table: `Order`"),
    (
        "formula",
        "what a formula reads, down to the stored fields: `Order.total`",
    ),
];

/// The most nodes a graph of a formula shows: past them it says what it left out.
const MAX_NODES: usize = 80;

/// A diagram: Mermaid text, a table, or a graph (with its SVG), as its kind is drawn.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Diagram {
    /// state, sequence, rules, formula
    pub kind: String,
    pub subject: String,
    pub title: String,
    /// `stateDiagram-v2`, `sequenceDiagram`, or `flowchart LR` for a formula
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mermaid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<Table>,
    /// the state diagram as data
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chart: Option<Chart>,
    /// the graph of a formula
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph: Option<Graph>,
    /// what was left out (past the depth, past the most lines or boxes)
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub omitted: Vec<String>,
}

impl Diagram {
    /// What a terminal or a document shows: the Mermaid text, or the table in Markdown.
    pub fn text(&self) -> String {
        match (&self.mermaid, &self.table) {
            (_, Some(t)) => t.markdown(),
            (Some(m), None) => m.clone(),
            (None, None) => String::new(),
        }
    }

    /// The SVG drawn here: the graph of a formula only (the others, Mermaid draws).
    pub fn svg(&self, theme: Theme) -> Option<String> {
        self.graph.as_ref().map(|g| svg_with(g, theme))
    }
}

/// A diagram of a kind of `KINDS` (`flow` and `effects`, the names before, too) about `subject`;
/// `depth` bounds `sequence` (3 when none).
pub fn diagram(
    project: &typerule_sema::Project,
    model: &Model,
    report: &Report,
    kind: &str,
    subject: &str,
    depth: Option<usize>,
) -> Result<Diagram, String> {
    let at = |s: Span| Some(location(project, s));
    let mut d = Diagram {
        kind: String::new(),
        subject: subject.into(),
        title: String::new(),
        mermaid: None,
        table: None,
        chart: None,
        graph: None,
        omitted: Vec::new(),
    };
    match kind {
        "state" | "flow" => {
            let c = state::chart(model, report, subject)?;
            d.kind = "state".into();
            d.title = format!("the states of {}.{}", c.entity, c.field);
            d.mermaid = Some(state::mermaid(&c));
            d.chart = Some(c);
        }
        "sequence" | "effects" => {
            let (m, omitted) = sequence::sequence(model, report, subject, depth.unwrap_or(3))?;
            d.kind = "sequence".into();
            d.title = format!("when {subject}() runs");
            d.mermaid = Some(m);
            d.omitted = omitted;
        }
        "rules" => {
            d.kind = "rules".into();
            d.title = format!("the rules of {subject}");
            d.table = Some(rules::rules(model, subject, &at)?);
        }
        "formula" => {
            let g = formula(model, report, subject, &at)?;
            d.kind = "formula".into();
            d.title = g.title.clone();
            d.mermaid = Some(mermaid(&g));
            d.omitted = g.omitted.clone();
            d.graph = Some(g);
        }
        _ => {
            return Err(format!(
                "no diagram `{kind}`: {}",
                KINDS.iter().map(|k| k.0).collect::<Vec<_>>().join(", ")
            ))
        }
    }
    Ok(d)
}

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
