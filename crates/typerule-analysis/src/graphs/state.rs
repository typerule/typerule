//! The state diagram of a flow (`state Order.state`), as a statechart: the states, the initial and
//! the final ones, and on every transition what makes it — a user, a message received, the
//! outcome of a delivery, the entry into a state, a wait on the clock, a condition that holds —
//! with its guard. What a state does on entry, and the waits that do not move the record, are
//! notes on it; the same transition from many states (`cancel` from five) is one note.

use super::code::*;
use super::*;
use std::collections::BTreeMap;

/// A transition as drawn.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Arrow {
    pub from: String,
    pub to: String,
    /// user, message, outcome, entry, timer, automatic, reaction, action
    pub by: &'static str,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Chart {
    pub entity: String,
    pub field: String,
    pub states: Vec<String>,
    pub initial: Option<String>,
    pub finals: Vec<String>,
    pub arrows: Vec<Arrow>,
    /// state → what is said of it
    pub notes: BTreeMap<String, Vec<String>>,
}

/// From how many states the same transition becomes a note on its target.
const GROUP: usize = 3;

fn kind_of(c: &Caller) -> &'static str {
    match c {
        Caller::Inbound { .. } => "message",
        Caller::Outcome { .. } => "outcome",
        Caller::Entry { .. } => "entry",
        Caller::Timer { .. } => "timer",
        Caller::Reaction(_) => "reaction",
        Caller::Action(_) => "action",
    }
}

pub(super) fn chart(model: &Model, report: &Report, subject: &str) -> Result<Chart, String> {
    // `Order.state`, or `Order` (or another member of it): its first flow
    let is_flow = subject.split_once('.').is_some_and(|(ent, f)| {
        model
            .entity(ent)
            .is_some_and(|e| e.flows.iter().any(|fl| fl.field == f))
    });
    let subject = if is_flow {
        subject
    } else {
        subject.split('.').next().unwrap_or(subject)
    };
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
    let mut states: Vec<String> =
        f.ty.as_ref()
            .and_then(inline_enum)
            .map(|vs| vs.iter().map(|v| v.name.clone()).collect())
            .unwrap_or_default(); // fallback: a flow over an enum of the model: its states from the transitions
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
    let names: Vec<&str> = std::iter::once(e.name.as_str())
        .chain(e.traits.iter().map(String::as_str))
        .collect();
    let places = places(model);
    let mut arrows: Vec<Arrow> = Vec::new();
    let mut notes: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for t in &fl.transitions {
        let froms: Vec<String> = if t.from.iter().any(|f| f == "*") {
            states.iter().filter(|s| **s != t.to).cloned().collect()
        } else {
            t.from.clone()
        };
        let mut guard = String::new();
        if let (Some(_), Some(w)) = (&t.by, &t.when) {
            guard.push_str(&format!(" [when {}]", print::expr(w)));
        }
        if let Some(u) = &t.unless {
            guard.push_str(&format!(" [unless {}]", print::expr(u)));
        }
        let Some(by) = &t.by else {
            // automatic: when its condition holds
            let w = t.when.as_ref().map(print::expr).unwrap_or_default(); // fallback: a transition with neither `by` nor `when` is refused by the checker
            for from in froms {
                arrows.push(Arrow {
                    from,
                    to: t.to.clone(),
                    by: "automatic",
                    label: label(format!("when {w}{guard}")),
                });
            }
            continue;
        };
        let callers = callers_of(model, report, &places, &e.name, by);
        for from in &froms {
            // who makes it from this state: the entry into this state, not into another; a wait
            // on another state does not either
            let mut whos: Vec<(&'static str, String)> = Vec::new();
            for p in &callers {
                match &p.caller {
                    Caller::Entry { entity, state } if names.contains(&entity.as_str()) => {
                        if state == from {
                            whos.push(("entry", "on entry".into()));
                        }
                    }
                    Caller::Timer { entity, after } if names.contains(&entity.as_str()) => {
                        let on = p
                            .cond
                            .as_deref()
                            .map(|c| states_in(c, &states))
                            .unwrap_or_default(); // fallback: a timer without a condition does not exist
                        if on.is_empty() || on.contains(from) {
                            whos.push(("timer", format!("after {after}")));
                        }
                    }
                    other => whos.push((kind_of(other), other.label())),
                }
            }
            // no code calls it from here: a user does (the forms, the API)
            if whos.is_empty() {
                whos.push(("user", "user".into()));
            }
            // one arrow for the callers that make it, one for each wait on the clock
            let (timers, others): (Vec<_>, Vec<_>) =
                whos.into_iter().partition(|(k, _)| *k == "timer");
            if !others.is_empty() {
                let kind = if others.len() == 1 {
                    others[0].0
                } else {
                    "several"
                };
                let mut names: Vec<String> = others.into_iter().map(|(_, w)| w).collect();
                names.dedup();
                arrows.push(Arrow {
                    from: from.clone(),
                    to: t.to.clone(),
                    by: kind,
                    label: label(format!("{} · {by}(){guard}", names.join(" or "))),
                });
            }
            for (kind, who) in timers {
                arrows.push(Arrow {
                    from: from.clone(),
                    to: t.to.clone(),
                    by: kind,
                    label: label(format!("{who} · {by}(){guard}")),
                });
            }
        }
    }
    arrows.dedup();
    // what a state does on entry, and the waits on it that do not move the record
    for r in model
        .reactions
        .iter()
        .filter(|r| names.contains(&r.entity.as_str()))
    {
        match &r.trigger {
            Trigger::Enters(s) => {
                let mut what: Vec<String> = emits_in(&r.body)
                    .into_iter()
                    .map(|(_, ev)| format!("emit {ev}"))
                    .collect();
                for (_, ent, act) in calls_in(model, report, r.span) {
                    let moves = ent == e.name
                        && fl.transitions.iter().any(|t| {
                            t.by.as_deref() == Some(act.as_str())
                                && t.from.iter().any(|f| f == s || f == "*")
                        });
                    if !moves {
                        what.push(format!("{ent}.{act}()"));
                    }
                }
                if !what.is_empty() {
                    notes
                        .entry(s.clone())
                        .or_default()
                        .push(label(format!("on entry · {}", what.join(", "))));
                }
            }
            Trigger::Becomes(c) => {
                let text = print::expr(c);
                let Some(after) = duration(c).filter(|_| text.contains("now()")) else {
                    continue;
                };
                let moves = calls_in(model, report, r.span).iter().any(|(_, ent, act)| {
                    *ent == e.name
                        && fl
                            .transitions
                            .iter()
                            .any(|t| t.by.as_deref() == Some(act.as_str()))
                });
                if moves {
                    continue;
                }
                let what: Vec<String> = emits_in(&r.body)
                    .into_iter()
                    .map(|(_, ev)| format!("emit {ev}"))
                    .collect();
                for s in states_in(&text, &states) {
                    let does = if what.is_empty() {
                        "a reaction".to_string()
                    } else {
                        what.join(", ")
                    };
                    notes
                        .entry(s)
                        .or_default()
                        .push(label(format!("after {after} · {does}")));
                }
            }
            _ => {}
        }
    }
    // the same transition from many states: a note on its target
    let mut groups: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for a in &arrows {
        groups
            .entry((a.to.clone(), a.label.clone()))
            .or_default()
            .push(a.from.clone());
    }
    for ((to, text), froms) in groups {
        if froms.len() >= GROUP {
            arrows.retain(|a| !(a.to == to && a.label == text));
            notes
                .entry(to)
                .or_default()
                .push(label(format!("{text} from {}", froms.join(", "))));
        }
    }
    let finals: Vec<String> = states
        .iter()
        .filter(|s| {
            !fl.transitions
                .iter()
                .any(|t| t.from.contains(s) || t.from.iter().any(|f| f == "*"))
        })
        .cloned()
        .collect();
    Ok(Chart {
        entity: e.name.clone(),
        field,
        states,
        initial,
        finals,
        arrows,
        notes,
    })
}

/// The text of an arrow: longer than a box's, a guard must stay readable.
fn label(text: String) -> String {
    const MAX: usize = 120;
    if text.chars().count() <= MAX {
        return text;
    }
    format!("{}…", text.chars().take(MAX - 1).collect::<String>())
}

/// A label as Mermaid reads it on an arrow or in a note: one line, no `:` nor `;`.
pub(super) fn clean(s: &str) -> String {
    s.replace([':', ';'], " ")
        .replace('"', "'")
        .replace('\n', " ")
}

pub(super) fn mermaid(c: &Chart) -> String {
    let mut s = format!(
        "%% the states of {}.{}\nstateDiagram-v2\n  direction TB\n",
        c.entity, c.field
    );
    if let Some(i) = &c.initial {
        s.push_str(&format!("  [*] --> {i}\n"));
    }
    for a in &c.arrows {
        s.push_str(&format!(
            "  {} --> {} : {}\n",
            a.from,
            a.to,
            clean(&a.label)
        ));
    }
    for f in &c.finals {
        s.push_str(&format!("  {f} --> [*]\n"));
    }
    // every state, even one no arrow reaches (the checker warns of it)
    for st in &c.states {
        if !c.arrows.iter().any(|a| &a.from == st || &a.to == st) && c.initial.as_ref() != Some(st)
        {
            s.push_str(&format!("  {st}\n"));
        }
    }
    for (state, ns) in &c.notes {
        for n in ns {
            s.push_str(&format!("  note right of {state} : {}\n", clean(n)));
        }
    }
    s
}
