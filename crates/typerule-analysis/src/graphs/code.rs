//! What the diagrams read in the code: who calls each action (a message received, the outcome
//! of a delivery, the entry into a state, a wait on the clock, another reaction or action), what a
//! block emits, the waits on a state and how long they last.

use super::*;

/// The code that calls an action.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Caller {
    /// `inbound Name via connection`: a message received
    Inbound { name: String, connection: String },
    /// `on Event delivered` / `failed` / `expired` / `skipped`
    Outcome { event: String, word: &'static str },
    /// `on Entity enters State`
    Entry { entity: String, state: String },
    /// `on Entity becomes … now() …`: a wait on the clock
    Timer { entity: String, after: String },
    /// another reaction
    Reaction(String),
    /// another action
    Action(String),
}

impl Caller {
    /// How the caller reads on an arrow: `message PaymentConfirmed`, `PaymentRequested failed`…
    pub(super) fn label(&self) -> String {
        match self {
            Caller::Inbound { name, .. } => format!("message {name}"),
            Caller::Outcome { event, word } => format!("{event} {word}"),
            Caller::Entry { .. } => "on entry".into(),
            Caller::Timer { after, .. } => format!("after {after}"),
            Caller::Reaction(r) => r.clone(),
            Caller::Action(a) => format!("by {a}()"),
        }
    }
}

/// A place of the code: what it is and where.
pub(super) struct Place {
    pub caller: Caller,
    pub span: Span,
    /// the condition of a `becomes`, printed
    pub cond: Option<String>,
}

pub(super) fn word(t: &Trigger) -> &'static str {
    match t {
        Trigger::Delivered => "delivered",
        Trigger::Failed => "failed",
        Trigger::Held => "held",
        Trigger::Expired => "expired",
        Trigger::Skipped => "skipped",
        Trigger::Rejected => "rejected",
        _ => "",
    }
}

pub(super) fn trigger_text(r: &typerule_ir::Reaction) -> String {
    match &r.trigger {
        Trigger::Enters(s) => format!("on {} enters {s}", r.entity),
        Trigger::Becomes(e) => format!("on {} becomes {}", r.entity, print::expr(e)),
        Trigger::Before(a) => format!("before {}.{a}", r.entity),
        Trigger::Created => format!("on {} created", r.entity),
        Trigger::Changes => format!("on {} changes", r.entity),
        Trigger::Deleted => format!("on {} deleted", r.entity),
        t => format!("on {} {}", r.entity, word(t)),
    }
}

/// Every place of the model that can call an action.
pub(super) fn places(model: &Model) -> Vec<Place> {
    let mut out = Vec::new();
    for r in &model.reactions {
        let (caller, cond) = match &r.trigger {
            Trigger::Enters(s) => (
                Caller::Entry {
                    entity: r.entity.clone(),
                    state: s.clone(),
                },
                None,
            ),
            Trigger::Becomes(c) => {
                let text = print::expr(c);
                match duration(c).filter(|_| text.contains("now()")) {
                    Some(after) => (
                        Caller::Timer {
                            entity: r.entity.clone(),
                            after,
                        },
                        Some(text),
                    ),
                    None => (Caller::Reaction(trigger_text(r)), Some(text)),
                }
            }
            t if t.is_outcome() => (
                Caller::Outcome {
                    event: r.entity.clone(),
                    word: word(t),
                },
                None,
            ),
            _ => (Caller::Reaction(trigger_text(r)), None),
        };
        out.push(Place {
            caller,
            span: r.span,
            cond,
        });
    }
    for i in &model.inbounds {
        out.push(Place {
            caller: Caller::Inbound {
                name: i.name.clone(),
                connection: i.connection.clone(),
            },
            span: i.span,
            cond: None,
        });
    }
    for e in &model.entities {
        for a in &e.actions {
            out.push(Place {
                caller: Caller::Action(format!("{}.{}", e.name, a.name)),
                span: a.span,
                cond: None,
            });
        }
    }
    out
}

pub(super) fn inside(outer: Span, inner: Span) -> bool {
    outer.file == inner.file && outer.range.contains_range(inner.range)
}

/// The actions an entity has: its own and those its flows' transitions are made by.
pub(super) fn is_action(model: &Model, ent: &str, name: &str) -> bool {
    model.entity(ent).is_some_and(|x| {
        x.actions.iter().any(|a| a.name == name)
            || x.flows
                .iter()
                .any(|f| f.transitions.iter().any(|t| t.by.as_deref() == Some(name)))
    })
}

/// The actions called inside `span`, in the order of the code: (where, entity, action).
pub(super) fn calls_in(model: &Model, report: &Report, span: Span) -> Vec<(u32, String, String)> {
    let mut out: Vec<(u32, String, String)> = report
        .accesses
        .iter()
        .filter(|(s, (e, m))| inside(span, *s) && s.range != span.range && is_action(model, e, m))
        .map(|(s, (e, m))| (u32::from(s.range.start()), e.clone(), m.clone()))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Who calls `ent.action`.
pub(super) fn callers_of<'p>(
    model: &Model,
    report: &Report,
    places: &'p [Place],
    ent: &str,
    action: &str,
) -> Vec<&'p Place> {
    places
        .iter()
        .filter(|p| {
            !matches!(&p.caller, Caller::Action(a) if a == &format!("{ent}.{action}"))
                && calls_in(model, report, p.span)
                    .iter()
                    .any(|(_, e, m)| e == ent && m == action)
        })
        .collect()
}

/// The events a block emits, in the order of the code: (where, event).
pub(super) fn emits_in(stmts: &[Stmt]) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    for s in stmts {
        match &s.kind {
            StmtKind::Emit(e) => {
                if let ExprKind::Call { callee, .. } = &e.kind {
                    if let ExprKind::Name(n) = &callee.kind {
                        out.push((u32::from(s.span.range.start()), n.clone()));
                    }
                }
            }
            StmtKind::If {
                then, otherwise, ..
            } => {
                out.extend(emits_in(then));
                if let Some(o) = otherwise {
                    out.extend(emits_in(o));
                }
            }
            StmtKind::For { body, .. }
            | StmtKind::As { body, .. }
            | StmtKind::Block { body, .. } => out.extend(emits_in(body)),
            _ => {}
        }
    }
    out.sort();
    out
}

/// The first duration written in a condition (`48 hours`, `14 days`): how long a wait lasts.
pub(super) fn duration(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Quantity {
            value,
            unit,
            per: None,
        } if matches!(
            unit.as_str(),
            "minute" | "minutes" | "hour" | "hours" | "day" | "days" | "week" | "weeks"
        ) =>
        {
            Some(format!("{value} {unit}"))
        }
        ExprKind::Binary { lhs, rhs, .. } => duration(lhs).or_else(|| duration(rhs)),
        ExprKind::Unary { expr, .. } => duration(expr),
        ExprKind::Field { base, .. } => duration(base),
        ExprKind::Call { callee, args } => {
            duration(callee).or_else(|| args.iter().find_map(|a| duration(&a.value)))
        }
        ExprKind::If {
            cond,
            then,
            otherwise,
        } => duration(cond)
            .or_else(|| duration(then))
            .or_else(|| duration(otherwise)),
        _ => None,
    }
}

/// The states a condition is about: those named in it (`state is PaymentPending`).
pub(super) fn states_in(cond: &str, states: &[String]) -> Vec<String> {
    states
        .iter()
        .filter(|s| mentions(cond, s))
        .cloned()
        .collect()
}
