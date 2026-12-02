//! What an action sets in motion, as a sequence diagram (`sequence Order.submit`): one lane for
//! the user, one for each entity, one for each connection; time goes down. The action, what it
//! calls and emits, the state it enters and what that state does on entry, the automatic
//! transitions (several: `alt`), the events delivered after the commit and what each outcome
//! does (`alt delivered / failed`), and at the end what the record waits for: a message, the
//! clock, a user. Drawn from the code: what can happen, not what one run did (that is
//! `typerule_runtime::sequence`, from a recorded run).

use super::code::*;
use super::state::clean;
use super::*;
use std::collections::HashSet;

/// A step of a block, where it is in the code: an action called (entity, action), or an event.
type Item = (u32, Option<(String, String)>, Option<String>);

/// The most lines a sequence has: past them it says what it left out.
const MAX_LINES: usize = 90;

struct Seq<'a> {
    model: &'a Model,
    report: &'a Report,
    places: Vec<Place>,
    parts: Vec<(String, bool)>,
    lines: Vec<String>,
    entered: HashSet<(String, String)>,
    depth: usize,
    omitted: Vec<String>,
    /// the events of the transaction drawn: delivered after its commit
    pending: Vec<(String, String, usize)>,
}

/// A name as Mermaid reads it in a note or on an arrow.
fn text(s: &str) -> String {
    clean(s).replace('#', " nº ")
}

impl Seq<'_> {
    fn part(&mut self, id: &str, actor: bool) {
        if !self.parts.iter().any(|(p, _)| p == id) {
            self.parts.push((id.to_string(), actor));
        }
    }

    fn line(&mut self, l: String) -> bool {
        if self.lines.len() >= MAX_LINES {
            let what = format!("more than {MAX_LINES} steps");
            if !self.omitted.contains(&what) {
                self.omitted.push(what);
            }
            return false;
        }
        self.lines.push(l);
        true
    }

    fn note(&mut self, ent: &str, t: &str) -> bool {
        let t = text(t);
        self.line(format!("  Note over {ent}: {t}"))
    }

    fn flow_of(&self, ent: &str) -> Option<&typerule_ir::Flow> {
        self.model.entity(ent).and_then(|e| e.flows.first())
    }

    /// `from` runs `ent.act`: the call, what it does in order, the state it enters.
    fn run(&mut self, from: &str, ent: &str, act: &str, level: usize) {
        self.part(ent, false);
        if !self.line(format!("  {from}->>{ent}: {}", text(&format!("{act}()")))) {
            return;
        }
        if level > self.depth {
            self.note(ent, "… (past the depth)");
            return;
        }
        let model = self.model;
        if let Some(a) = model
            .entity(ent)
            .and_then(|e| e.actions.iter().find(|a| a.name == act))
        {
            self.body(ent, a.span, &a.body, level);
        }
        let Some(fl) = self.flow_of(ent) else { return };
        let tos: Vec<(String, Option<String>)> = fl
            .transitions
            .iter()
            .filter(|t| t.by.as_deref() == Some(act))
            .map(|t| (t.to.clone(), t.when.as_ref().map(print::expr)))
            .collect();
        self.branch(ent, &tos, level);
    }

    /// What a block does in the order of its code: the actions it calls, the events it emits.
    fn body(&mut self, ent: &str, span: Span, stmts: &[Stmt], level: usize) {
        let mut items: Vec<Item> = calls_in(self.model, self.report, span)
            .into_iter()
            .map(|(p, e, a)| (p, Some((e, a)), None))
            .collect();
        items.extend(
            emits_in(stmts)
                .into_iter()
                .map(|(p, ev)| (p, None, Some(ev))),
        );
        items.sort_by_key(|i| i.0);
        for (_, call, emit) in items {
            if let Some((e, a)) = call {
                self.run(ent, &e, &a, level + 1);
            }
            if let Some(ev) = emit {
                self.emit(ent, &ev, level);
            }
        }
    }

    /// Into one of several states, by the first condition that holds.
    fn branch(&mut self, ent: &str, tos: &[(String, Option<String>)], level: usize) {
        let mut distinct: Vec<(String, Option<String>)> = Vec::new();
        for t in tos {
            if !distinct.iter().any(|d| d.0 == t.0) {
                distinct.push(t.clone());
            }
        }
        match distinct.as_slice() {
            [] => {}
            [(to, _)] => self.enter(ent, to, level),
            many => {
                for (k, (to, when)) in many.iter().enumerate() {
                    let cond = text(&when.clone().unwrap_or_else(|| "otherwise".into()));
                    let head = if k == 0 { "alt" } else { "else" };
                    if !self.line(format!("  {head} {cond}")) {
                        return;
                    }
                    let mark = self.pending.len();
                    self.enter(ent, to, level);
                    // what this way emitted is this way's
                    self.flush(mark);
                }
                self.line("  end".into());
            }
        }
    }

    /// `ent` enters `state`: what it does on entry, the automatic transitions, what it waits for.
    fn enter(&mut self, ent: &str, state: &str, level: usize) {
        if !self.entered.insert((ent.to_string(), state.to_string())) {
            self.note(ent, &format!("→ {state} (again: as above)"));
            return;
        }
        if !self.note(ent, &format!("→ {state}")) {
            return;
        }
        let model = self.model;
        let Some(fl) = self.model.entity(ent).and_then(|e| e.flows.first()) else {
            return;
        };
        let mut left = false;
        for r in model
            .reactions
            .iter()
            .filter(|r| r.entity == ent && matches!(&r.trigger, Trigger::Enters(s) if s == state))
        {
            self.note(ent, &format!("on entry {state}"));
            left |= calls_in(model, self.report, r.span)
                .iter()
                .any(|(_, e, a)| {
                    e == ent
                        && fl.transitions.iter().any(|t| {
                            t.by.as_deref() == Some(a.as_str())
                                && t.from.iter().any(|f| f == state || f == "*")
                        })
                });
            self.body(ent, r.span, &r.body, level);
        }
        if left {
            return;
        }
        let autos: Vec<(String, Option<String>)> = fl
            .transitions
            .iter()
            .filter(|t| t.by.is_none() && t.from.iter().any(|f| f == state || f == "*"))
            .map(|t| (t.to.clone(), t.when.as_ref().map(print::expr)))
            .collect();
        if !autos.is_empty() {
            if let [(to, Some(w))] = autos.as_slice() {
                self.note(ent, &format!("automatic · when {w}"));
                let to = to.clone();
                self.enter(ent, &to, level);
            } else {
                self.branch(ent, &autos, level);
            }
            return;
        }
        // what it waits for: a message, an outcome, the clock, a user
        let mut waits: Vec<String> = Vec::new();
        let mut by_user: Vec<String> = Vec::new();
        let mut lanes: Vec<String> = Vec::new();
        let leaving: Vec<String> = fl
            .transitions
            .iter()
            .filter(|t| t.from.iter().any(|f| f == state || f == "*"))
            .filter_map(|t| t.by.clone())
            .collect();
        for act in leaving.iter().collect::<std::collections::BTreeSet<_>>() {
            let callers = callers_of(model, self.report, &self.places, ent, act);
            let mut called = false;
            for p in callers {
                match &p.caller {
                    Caller::Timer { after, .. } => {
                        if p.cond.as_deref().is_none_or(|c| mentions(c, state)) {
                            waits.push(format!("after {after} → {act}()"));
                            called = true;
                        }
                    }
                    Caller::Entry { .. } => {}
                    Caller::Inbound { name, connection } => {
                        lanes.push(connection.clone());
                        waits.push(format!("message {name} from {connection} → {act}()"));
                        called = true;
                    }
                    other => {
                        waits.push(format!("{} → {act}()", other.label()));
                        called = true;
                    }
                }
            }
            if !called {
                by_user.push(format!("{act}()"));
            }
        }
        for l in lanes {
            self.part(&l, false);
        }
        if !by_user.is_empty() {
            waits.push(format!("a user · {}", by_user.join(", ")));
        }
        if !waits.is_empty() {
            let list = waits
                .iter()
                .map(|w| text(w))
                .collect::<Vec<_>>()
                .join("<br/>");
            self.line(format!(
                "  Note over {ent}: waits in {state} for<br/>{list}"
            ));
        }
    }

    /// An event: delivered after the commit of its transaction (`flush`).
    fn emit(&mut self, ent: &str, ev: &str, level: usize) {
        self.pending.push((ent.to_string(), ev.to_string(), level));
    }

    /// The transaction ends: its events go to their connections, and each outcome runs.
    fn flush(&mut self, from: usize) {
        if self.pending.len() <= from {
            return;
        }
        let now: Vec<(String, String, usize)> = self.pending.drain(from..).collect();
        let over = now[0].0.clone();
        self.note(&over, "commit");
        let model = self.model;
        for (ent, ev, level) in now {
            let outs: Vec<&typerule_ir::Outbound> =
                model.outbounds.iter().filter(|o| o.event == ev).collect();
            if outs.is_empty() {
                self.note(&ent, &format!("emit {ev} (nowhere delivered)"));
                continue;
            }
            for o in outs {
                let conn = o.connection.clone();
                self.part(&conn, false);
                if !self.line(format!("  {ent}-){conn}: {}", text(&ev))) {
                    return;
                }
                let outcomes: Vec<&typerule_ir::Reaction> = model
                    .reactions
                    .iter()
                    .filter(|r| r.entity == ev && r.trigger.is_outcome())
                    .collect();
                for (k, r) in outcomes.iter().enumerate() {
                    let w = word(&r.trigger);
                    let head = if k == 0 { "alt" } else { "else" };
                    if !self.line(format!("  {head} {w}")) {
                        return;
                    }
                    let calls = calls_in(model, self.report, r.span);
                    if calls.is_empty() {
                        self.line(format!("  {conn}--){ent}: {w}"));
                    }
                    // each outcome is a transaction of its own
                    let mark = self.pending.len();
                    for (_, e, a) in calls {
                        self.run(&conn, &e, &a, level + 1);
                    }
                    self.flush(mark);
                }
                if !outcomes.is_empty() {
                    self.line("  end".into());
                }
            }
        }
    }
}

pub(super) fn sequence(
    model: &Model,
    report: &Report,
    subject: &str,
    depth: usize,
) -> Result<(String, Vec<String>), String> {
    let (e, action) = split(model, subject, "action")?;
    if !is_action(model, &e.name, &action) {
        let mut all: Vec<String> = e.actions.iter().map(|a| a.name.clone()).collect();
        all.extend(
            e.flows
                .iter()
                .flat_map(|f| f.transitions.iter().filter_map(|t| t.by.clone())),
        );
        all.sort();
        all.dedup();
        return Err(format!(
            "`{}` has no action `{action}`: its actions are {}",
            e.name,
            all.join(", ")
        ));
    }
    let mut s = Seq {
        model,
        report,
        places: places(model),
        parts: vec![("User".into(), true)],
        lines: Vec::new(),
        entered: HashSet::new(),
        depth,
        omitted: Vec::new(),
        pending: Vec::new(),
    };
    s.part(&e.name, false);
    s.run("User", &e.name, &action, 0);
    s.flush(0);
    let mut out = format!("%% when {subject}() runs\nsequenceDiagram\n");
    for (p, actor) in &s.parts {
        out.push_str(&format!(
            "  {} {p}\n",
            if *actor { "actor" } else { "participant" }
        ));
    }
    for l in &s.lines {
        out.push_str(l);
        out.push('\n');
    }
    Ok((out, s.omitted))
}
