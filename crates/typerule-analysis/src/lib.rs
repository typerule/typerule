//! Phase 4: whole-program analyses on top of the IR and the type checker.
//!
//! - formula cycles (with well-founded recursion over acyclic data);
//! - flows: states that can never be reached;
//! - `trace`: what a field depends on, who writes it, who reads it;
//! - fingerprints of certified metrics and verification against `metrics.lock`;
//! - `fmt`: conservative source formatting.

mod certify;
pub mod clock;
pub mod deps;
mod format;
pub mod graphs;
mod trace;

pub use certify::{fingerprints, read_lock, verify_lock, write_lock, LockEntry};
pub use format::format_source;
pub use trace::trace;

use std::collections::{HashMap, HashSet};
use typerule_ir::{EntityKind, FieldKind, Model};
use typerule_sema::{Diagnostic, Project, Severity};
use typerule_types::{Node, Report};

/// Result of a full check: name analysis, type checking and analyses.
pub struct Checked {
    pub model: Option<Model>,
    pub report: Report,
    pub diagnostics: Vec<Diagnostic>,
    /// the interface files (`interfaces/**/*.tri`) checked with the model: their problems are
    /// in `diagnostics` too (none when the project has no interface file)
    pub interfaces: Option<typerule_tri::check::Interfaces>,
}

/// Run every check on a project.
pub fn check(project: &Project) -> Checked {
    let analysis = project.analyze();
    let mut diagnostics = analysis.diagnostics.clone();
    if diagnostics.iter().any(|d| d.severity == Severity::Error) {
        // the interface files' own problems (their names and types need a model)
        let interfaces = interfaces(project, None, &mut diagnostics);
        return Checked {
            model: None,
            report: Report::default(),
            diagnostics,
            interfaces,
        };
    }
    let mut model = typerule_ir::lower(project, &analysis);
    let report = typerule_types::analyze_model(&model);
    model.zeros = zeros(&model, &report);
    model.row_records = report.row_records.clone();
    diagnostics.extend(report.diagnostics.iter().cloned());
    let cyc = cycles(&model, &report);
    // a formula in a cycle needs no second error for its type
    let in_cycle = |m: &str| {
        cyc.iter().any(|c| {
            m.split('`')
                .nth(1)
                .is_some_and(|name| c.message.contains(&format!("{name} ")))
        })
    };
    diagnostics.retain(|d| !(d.message.contains("depends on itself") && in_cycle(&d.message)));
    diagnostics.extend(cyc);
    // warnings about a declaration point at its first line
    let mut declarations = flows(&model);
    declarations.extend(frozen_reads(&model));
    declarations.extend(verify_lock(project, &model, &report));
    for d in declarations.iter_mut() {
        let text = &project.file(d.file).text;
        let (start, end) = (
            usize::from(d.range.start()),
            usize::from(d.range.end()).min(text.len()),
        );
        if let Some(nl) = text.get(start..end).and_then(|t| t.find('\n')) {
            let line_end = start + text[start..start + nl].trim_end().len();
            d.range = typerule_syntax::TextRange::new(d.range.start(), (line_end as u32).into());
        }
    }
    diagnostics.extend(declarations);
    diagnostics.extend(reactions(&model, &report));
    diagnostics.extend(reserved_names(project, &model));
    let interfaces = interfaces(project, Some(&model), &mut diagnostics);
    diagnostics.extend(locales(project, &model));
    diagnostics.sort_by_key(|d| (d.file, d.range.start()));
    Checked {
        model: Some(model),
        report,
        diagnostics,
        interfaces,
    }
}

/// The names the tools give the formulas they add for a view or a query
/// (`typerule_types::query_formula`) are theirs: such a formula may read the clock, which the
/// formulas of the code may not, so the code cannot declare one. The tools' own sources are
/// scripts under `tests/__…` (`tests/__api__.tr`, `tests/__tri__/…`).
fn reserved_names(project: &Project, model: &Model) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for e in &model.entities {
        for f in &e.fields {
            if typerule_types::query_formula(&f.name)
                && !project.file(f.span.file).module.starts_with("tests.__")
            {
                out.push(Diagnostic {
                    file: f.span.file,
                    range: f.span.range,
                    severity: Severity::Error,
                    message: format!(
                        "`{}`: names starting with `__where`, `__col_`, `__fmt_` or `__tri_` are kept for the formulas of views and queries",
                        f.name
                    ),
                });
            }
        }
    }
    out
}

/// The variants of a field's choice (`enum(Draft, Shipped)`, or an enum of the model).
fn variants_of(model: &Model, ty: Option<&typerule_ir::Ty>) -> Vec<String> {
    use typerule_ir::Ty;
    match ty {
        Some(Ty::Enum(vs)) => vs.iter().map(|v| v.name.clone()).collect(),
        Some(Ty::Optional(t)) => variants_of(model, Some(t)),
        Some(Ty::Path { segments, .. }) => segments
            .last()
            .and_then(|n| model.enum_def(n))
            .map(|d| d.variants.iter().map(|v| v.name.clone()).collect())
            .unwrap_or_default(), // fallback: not a choice: no variants
        _ => Vec::new(),
    }
}

/// What a name of the model is, for the comment of its entry (`Field of Order, Invoice: a date`).
fn kind_of(f: &typerule_ir::Field) -> String {
    use typerule_ir::Ty;
    let ty = match f.ty.as_ref() {
        Some(Ty::Optional(t)) => Some(&**t),
        t => t,
    };
    match ty {
        Some(Ty::Enum(vs)) => format!(
            "a choice of {}",
            vs.iter()
                .map(|v| v.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Some(Ty::List(_)) | Some(Ty::Set(_)) => "a list".into(),
        Some(Ty::Path { segments, .. }) => {
            let n = segments.last().map(String::as_str).unwrap_or("");
            match n {
                "Date" => "a date".into(),
                "DateTime" => "a date and time".into(),
                "Money" => "an amount".into(),
                "Qty" => "a quantity".into(),
                "Price" => "a price".into(),
                "Bool" => "yes or no".into(),
                "Text" | "Code" | "Email" | "Phone" => "a text".into(),
                "Int" | "Decimal" | "Percent" => "a number".into(),
                other if other.chars().next().is_some_and(char::is_uppercase) => {
                    format!("a reference to {other}")
                }
                _ => "a value".into(),
            }
        }
        _ if f.formula.is_some() => "a computed value".into(),
        _ => "a value".into(),
    }
}

/// Where an item of the model is written: `orders.tr:12`.
fn reference(project: &Project, span: typerule_ir::Span) -> Option<String> {
    let f = project.files().find(|f| f.id == span.file)?;
    if f.kind == typerule_sema::FileKind::Std {
        return None;
    }
    let rel = f.path.strip_prefix(&project.root).unwrap_or(&f.path);
    let at = usize::from(span.range.start()).min(f.text.len());
    let line = f.text[..at].matches('\n').count() + 1;
    Some(format!(
        "{}:{line}",
        rel.to_string_lossy().replace('\\', "/")
    ))
}

/// The template of the project's translations (`locales/messages.pot`, `typerule locales
/// extract`): each name of the model once (`msgctxt "name"`), with what it is and where; then
/// the texts of the interface files a reader sees (record views' titles, alerts, labels), with
/// their values to keep.
pub fn catalog(project: &Project, model: &Model) -> typerule_sema::locales::Catalog {
    use typerule_sema::locales::{placeholders, Catalog, Entry};
    let mut names: Vec<(String, Vec<String>, Vec<String>)> = Vec::new();
    let mut add = |name: &str, what: String, at: Option<String>| {
        if name.starts_with('_') || name.is_empty() {
            return;
        }
        match names.iter_mut().find(|(n, ..)| n == name) {
            Some((_, whats, refs)) => {
                if !whats.contains(&what) {
                    whats.push(what);
                }
                if let Some(a) = at {
                    if !refs.contains(&a) && refs.len() < 6 {
                        refs.push(a);
                    }
                }
            }
            None => names.push((name.to_string(), vec![what], at.into_iter().collect())),
        }
    };
    for e in model
        .entities
        .iter()
        .filter(|e| !e.temporary && e.kind != EntityKind::Trait)
    {
        let std = project
            .files()
            .find(|f| f.id == e.span.file)
            .is_some_and(|f| f.kind == typerule_sema::FileKind::Std);
        add(
            &e.name,
            if std {
                "An entity (of the standard library)".into()
            } else {
                "An entity".into()
            },
            reference(project, e.span),
        );
        for f in &e.fields {
            add(
                &f.name,
                format!("Field of {}: {}", e.name, kind_of(f)),
                reference(project, f.span),
            );
            for v in variants_of(model, f.ty.as_ref()) {
                add(&v, format!("A value of {}.{}", e.name, f.name), None);
            }
        }
        for a in &e.actions {
            add(
                &a.name,
                format!("Action of {} (a button)", e.name),
                reference(project, a.span),
            );
        }
        // the actions a flow's transitions are run by (`Draft -> Shipped by ship`)
        for fl in &e.flows {
            for t in &fl.transitions {
                if let Some(by) = &t.by {
                    add(
                        by,
                        format!(
                            "Action of {} (a button: {} → {})",
                            e.name,
                            t.from.join(" | "),
                            t.to
                        ),
                        reference(project, t.span),
                    );
                }
            }
        }
    }
    for r in &model.roles {
        add(&r.name, "A role".into(), reference(project, r.span));
    }
    let mut cat = Catalog {
        preamble: vec![
            "The names and texts of the project, to translate (typerule locales extract).".into(),
            "Each language is a copy of it, locales/<language>.po (typerule locales update <language>).".into(),
        ],
        ..Default::default()
    };
    cat.set_header("MIME-Version", "1.0");
    cat.set_header("Content-Type", "text/plain; charset=UTF-8");
    cat.set_header("Content-Transfer-Encoding", "8bit");
    for (name, whats, refs) in names {
        // what it is, one line per place (a name of fields of many entities: the first ones)
        let mut extracted: Vec<String> = whats.into_iter().take(4).collect();
        if extracted.len() == 4 {
            extracted.push("(and more)".into());
        }
        cat.entries.push(Entry {
            extracted,
            references: refs,
            context: Some("name".into()),
            id: name,
            ..Default::default()
        });
    }
    // the texts of the interface files
    let mut texts: Vec<(String, String, String)> = Vec::new();
    for f in project.interface_files() {
        let rel = f
            .path
            .strip_prefix(&project.root)
            .unwrap_or(&f.path)
            .to_string_lossy()
            .replace('\\', "/");
        let Ok(defs) = typerule_tri::to_json(&f.text) else {
            continue;
        };
        for d in defs.iter().filter(|d| d["kind"] == "record") {
            let view = match d["name"].as_str().filter(|n| !n.is_empty()) {
                Some(n) => format!(
                    "the record view \"{n}\" of {}",
                    d["entity"].as_str().unwrap_or("")
                ),
                None => format!("the record view of {}", d["entity"].as_str().unwrap_or("")),
            };
            let c = &d["config"];
            for p in c["parts"].as_array().into_iter().flatten() {
                for (k, what) in [
                    ("section", "A section's title"),
                    ("summary", "A summary's title"),
                ] {
                    if let Some(t) = p[k]["title"].as_str().filter(|t| !t.is_empty()) {
                        texts.push((t.to_string(), format!("{what} in {view}"), rel.clone()));
                    }
                }
                if let Some(t) = p["alert"]["text"].as_str().filter(|t| !t.is_empty()) {
                    texts.push((
                        t.to_string(),
                        format!(
                            "An alert ({}) in {view}",
                            p["alert"]["level"].as_str().unwrap_or("info")
                        ),
                        rel.clone(),
                    ));
                }
            }
            for (a, o) in c["action"].as_object().into_iter().flatten() {
                if let Some(t) = o["label"].as_str() {
                    texts.push((
                        t.to_string(),
                        format!("The label of the action {a} in {view}"),
                        rel.clone(),
                    ));
                }
                if let Some(t) = o["confirm"].as_str() {
                    texts.push((
                        t.to_string(),
                        format!("The question before the action {a} in {view}"),
                        rel.clone(),
                    ));
                }
            }
        }
    }
    for (text, what, at) in texts {
        if let Some(e) = cat
            .entries
            .iter_mut()
            .find(|e| e.context.is_none() && e.id == text)
        {
            if !e.extracted.contains(&what) {
                e.extracted.push(what);
            }
            if !e.references.contains(&at) {
                e.references.push(at);
            }
            continue;
        }
        let mut extracted = vec![what];
        let ph = placeholders(&text);
        if !ph.is_empty() {
            extracted.push(format!(
                "{} {}: values of the record, keep {} as written",
                ph.iter()
                    .map(|p| format!("{{{p}}}"))
                    .collect::<Vec<_>>()
                    .join(", "),
                if ph.len() == 1 { "is" } else { "are" },
                if ph.len() == 1 { "it" } else { "them" }
            ));
        }
        cat.entries.push(Entry {
            extracted,
            references: vec![at],
            id: text,
            ..Default::default()
        });
    }
    cat
}

/// Whether an entry of a translation still names something of the project: `name` a name of
/// the model, `Order.number` a member of the entity, a text one of the template's.
pub fn known_entry(
    model: &Model,
    template: &typerule_sema::locales::Catalog,
    e: &typerule_sema::locales::Entry,
) -> bool {
    match e.context.as_deref() {
        None | Some("name") => template.find(e.context.as_deref(), &e.id).is_some(),
        Some(c) => {
            let Some((ent, member)) = c.split_once('.') else {
                return false;
            };
            let Some(en) = model.entity(ent) else {
                return false;
            };
            member == e.id
                && (en.fields.iter().any(|f| {
                    f.name == member
                        || variants_of(model, f.ty.as_ref())
                            .iter()
                            .any(|v| v == member)
                }) || en.actions.iter().any(|a| a.name == member)
                    || en
                        .flows
                        .iter()
                        .flat_map(|f| &f.transitions)
                        .any(|t| t.by.as_deref() == Some(member)))
        }
    }
}

/// The translations (`locales/it.po`) against the project: a file named by its language that
/// reads as a `.po`; every translation keeps the values of its text (`{short}`), has the plural
/// forms of its language; its entries name something of the project (else a warning: it is
/// shown nowhere); what is left to translate or to look at again is said once.
fn locales(project: &Project, model: &Model) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let template = catalog(project, model);
    for (lang, f) in project.locale_files() {
        // the line of an entry (its `msgid`), else the start of the file
        let at = |e: Option<&typerule_sema::locales::Entry>| -> typerule_syntax::TextRange {
            let Some(e) = e else {
                return typerule_syntax::TextRange::new(0.into(), 0.into());
            };
            let want = format!(
                "msgid \"{}",
                e.id.replace('\\', "\\\\").replace('"', "\\\"")
            );
            let mut pos = 0usize;
            let mut ctx_ok = e.context.is_none();
            for line in f.text.split_inclusive('\n') {
                let t = line.trim();
                if let Some(c) = &e.context {
                    if t == format!("msgctxt \"{c}\"") {
                        ctx_ok = true;
                    }
                }
                if ctx_ok && t.starts_with(&want) {
                    let start = pos + (line.len() - line.trim_start().len());
                    return typerule_syntax::TextRange::new(
                        (start as u32).into(),
                        ((pos + line.trim_end().len()) as u32).into(),
                    );
                }
                pos += line.len();
            }
            typerule_syntax::TextRange::new(0.into(), 0.into())
        };
        let mut say =
            |e: Option<&typerule_sema::locales::Entry>, severity: Severity, message: String| {
                out.push(Diagnostic {
                    file: f.id,
                    range: at(e),
                    severity,
                    message,
                })
            };
        if !typerule_sema::locales::is_language(lang) {
            say(None, Severity::Error, format!("`{lang}.po`: a translation is named by its language (`it.po`, `de.po`, `pt-BR.po`)"));
            continue;
        }
        let cat = match typerule_sema::locales::parse(&f.text) {
            Ok(c) => c,
            Err((line, e)) => {
                say(
                    None,
                    Severity::Error,
                    format!("{lang}.po, line {line}: {e}"),
                );
                continue;
            }
        };
        let (want, forms) = typerule_sema::locales::plural_forms(lang);
        let n = cat.nplurals().unwrap_or(want);
        if cat.nplurals().is_some_and(|n| n != want) {
            say(None, Severity::Warning, format!("{lang}.po says {n} plural forms; the language has {want}: `Plural-Forms: {forms}`"));
        }
        let (mut todo, mut fuzzy) = (0usize, 0usize);
        for e in cat.entries.iter().filter(|e| !e.obsolete) {
            if !e.translated() {
                todo += 1;
            } else if e.fuzzy() {
                fuzzy += 1;
            }
            if e.translated() && !e.fuzzy() {
                let want_ph = typerule_sema::locales::placeholders(&e.id);
                for s in &e.strs {
                    let got = typerule_sema::locales::placeholders(s);
                    let mut a = want_ph.clone();
                    let mut b = got.clone();
                    a.sort();
                    b.sort();
                    if a != b {
                        let shown = |v: &[String]| {
                            if v.is_empty() {
                                "none".to_string()
                            } else {
                                v.iter()
                                    .map(|p| format!("{{{p}}}"))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            }
                        };
                        say(Some(e), Severity::Error, format!("the translation of \"{}\" has the values {}, the text {}: keep them as written", e.id, shown(&got), shown(&want_ph)));
                        break;
                    }
                }
                if e.plural.is_some() && e.strs.len() != n {
                    say(
                        Some(e),
                        Severity::Error,
                        format!(
                            "\"{}\": {} forms, the language has {n} (`msgstr[0]` … `msgstr[{}]`)",
                            e.id,
                            e.strs.len(),
                            n - 1
                        ),
                    );
                }
            }
            if !known_entry(model, &template, e) {
                let what = match e.context.as_deref() {
                    Some("name") => format!("`{}` is not a name of the project (an entity, a field, an action, a choice's value, a role)", e.id),
                    Some(c) if c.contains('.') => format!("`{c}`: not a field, an action or a value of an entity of the project"),
                    Some(c) => format!("`msgctxt \"{c}\"`: `name`, an entity's member (`Order.number`), or none for a text"),
                    None => format!("\"{}\" is not a text of the interface files", e.id),
                };
                say(Some(e), Severity::Warning, format!("{what}: it is shown nowhere (`typerule locales update {lang}` keeps it as obsolete)"));
            }
        }
        let missing = template
            .entries
            .iter()
            .filter(|t| cat.find(t.context.as_deref(), &t.id).is_none())
            .count();
        if todo + missing + fuzzy > 0 {
            let mut parts = Vec::new();
            if todo + missing > 0 {
                parts.push(format!("{} not translated", todo + missing));
            }
            if fuzzy > 0 {
                parts.push(format!("{fuzzy} to look at again (fuzzy)"));
            }
            say(None, Severity::Warning, format!("{lang}.po: {}: `typerule locales update {lang}`, then `typerule locales todo {lang}`", parts.join(", ")));
        }
    }
    out
}

/// The interface files of the project checked with its model, their problems added.
fn interfaces(
    project: &Project,
    model: Option<&Model>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<typerule_tri::check::Interfaces> {
    project.interface_files().next()?;
    let i = typerule_tri::check::check(project, model);
    diagnostics.extend(i.diagnostics.iter().cloned());
    Some(i)
}

/// The typed zeros the engine uses where a program computes a bare `0`: fields (stored,
/// defaults, formulas) and `sum(…)` calls of amounts, quantities and prices.
fn zeros(model: &Model, report: &Report) -> HashMap<typerule_ir::Span, typerule_ir::Zero> {
    use typerule_ir::{UnitRef, Zero, ZeroKind};
    use typerule_types::{Unit, T};
    let zero = |t: &T| -> Option<Zero> {
        let unit = |u: &Unit| match u {
            Unit::Const(c) => Some(UnitRef::Code(c.clone())),
            Unit::Path(p) if !p.is_empty() && p[0] != "owner" => Some(UnitRef::Path(p.clone())),
            _ => None,
        };
        let (kind, units) = match t.unopt() {
            T::Money { cur, .. } => (ZeroKind::Money, vec![unit(cur)?]),
            T::Qty { unit: u, .. } => (ZeroKind::Qty, vec![unit(u)?]),
            T::Price { cur, per, .. } => (ZeroKind::Price, vec![unit(cur)?, unit(per)?]),
            _ => return None,
        };
        Some(Zero { kind, units })
    };
    let mut out = HashMap::new();
    for e in &model.entities {
        for f in &e.fields {
            if let Some(z) = report
                .field_types
                .get(&(e.name.clone(), f.name.clone()))
                .and_then(&zero)
            {
                out.insert(f.span, z);
            }
        }
    }
    for (span, t) in &report.sum_types {
        if let Some(z) = zero(t) {
            out.insert(*span, z);
        }
    }
    out
}

fn is_formula(model: &Model, node: &Node) -> bool {
    if node.1 == "*" || node.0 == "metric" {
        return true;
    }
    model
        .entity(&node.0)
        .and_then(|e| model.find_field(e, &node.1))
        .is_some_and(|f| f.kind == FieldKind::Formula)
}

/// The strongly connected component of each node of a graph (Kosaraju, without recursion).
fn components<'a>(graph: &HashMap<&'a Node, Vec<&'a Node>>) -> HashMap<&'a Node, usize> {
    let mut nodes: Vec<&Node> = graph
        .keys()
        .copied()
        .chain(graph.values().flatten().copied())
        .collect();
    nodes.sort();
    nodes.dedup();
    let empty: Vec<&Node> = Vec::new();
    // 1. the order in which the nodes finish
    let mut order = Vec::with_capacity(nodes.len());
    let mut done: HashSet<&Node> = HashSet::new();
    for &root in &nodes {
        if !done.insert(root) {
            continue;
        }
        let mut stack = vec![(root, 0usize)];
        while let Some((n, i)) = stack.pop() {
            let next = graph.get(n).unwrap_or(&empty);
            if let Some(&m) = next.get(i) {
                stack.push((n, i + 1));
                if done.insert(m) {
                    stack.push((m, 0));
                }
            } else {
                order.push(n);
            }
        }
    }
    // 2. on the reversed graph, in reverse finishing order
    let mut back: HashMap<&Node, Vec<&Node>> = HashMap::new();
    for (&from, tos) in graph {
        for &to in tos {
            back.entry(to).or_default().push(from);
        }
    }
    let mut component: HashMap<&Node, usize> = HashMap::new();
    for (c, &root) in order.iter().rev().enumerate() {
        if component.contains_key(root) {
            continue;
        }
        component.insert(root, c);
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            for &m in back.get(n).unwrap_or(&empty) {
                if !component.contains_key(m) {
                    component.insert(m, c);
                    stack.push(m);
                }
            }
        }
    }
    component
}

/// Cycles among formulas, ledgers and metrics. `default` values do not take part: a
/// snapshot breaks the cycle. A cycle is accepted when one of its entities has a `check`
/// using `closure(...)`, which guarantees the data it recurses on is acyclic.
pub fn cycles(model: &Model, report: &Report) -> Vec<Diagnostic> {
    let mut graph: HashMap<&Node, Vec<&Node>> = HashMap::new();
    for (from, tos) in &report.reads {
        if !is_formula(model, from) {
            continue;
        }
        for (to, _) in tos {
            if is_formula(model, to) {
                graph.entry(from).or_default().push(to);
            }
        }
    }
    let well_founded = |entity: &str| {
        model.entity(entity).is_some_and(|e| {
            e.checks
                .iter()
                .any(|c| typerule_ir::print::expr(&c.cond).contains("closure("))
        })
    };
    let mut out = Vec::new();
    let mut reported: HashSet<Vec<Node>> = HashSet::new();
    // a cycle stays inside one strongly connected component: only the nodes of a component
    // with a cycle are searched, and only within it (a long chain without cycles costs one
    // linear pass, not a search from each of its nodes)
    let component = components(&graph);
    let mut nodes: Vec<&Node> = graph
        .keys()
        .copied()
        .filter(|n| {
            let c = component[n];
            graph[n].iter().any(|m| component.get(m) == Some(&c))
        })
        .collect();
    nodes.sort();
    for start in nodes {
        let home = component[start];
        // DFS for a path back to `start`
        let mut stack: Vec<(&Node, Vec<&Node>)> = vec![(start, vec![start])];
        let mut seen: HashSet<&Node> = HashSet::new();
        while let Some((n, path)) = stack.pop() {
            for &next in graph.get(n).map(Vec::as_slice).unwrap_or(&[]) {
                if component.get(next) != Some(&home) {
                    continue;
                }
                if next == start {
                    let mut cycle: Vec<Node> = path.iter().map(|x| (*x).clone()).collect();
                    if cycle.iter().any(|c| well_founded(&c.0)) {
                        continue;
                    }
                    let mut key = cycle.clone();
                    key.sort();
                    if !reported.insert(key) {
                        continue;
                    }
                    cycle.push(start.clone());
                    let text: Vec<String> = cycle
                        .iter()
                        .map(|(e, f)| {
                            if f == "*" {
                                e.clone()
                            } else if f == "_shown" {
                                // how the record is shown: `shown as`, not a field
                                format!("{e} shown as")
                            } else if let Some(v) = f.strip_prefix("_shown_") {
                                format!("{e} shown as {v}")
                            } else {
                                format!("{e}.{f}")
                            }
                        })
                        .collect();
                    let span = report
                        .reads
                        .get(start)
                        .and_then(|v| v.iter().find(|(t, _)| Some(t) == cycle.get(1)))
                        .map(|(_, s)| *s);
                    if let Some(span) = span {
                        out.push(Diagnostic {
                            file: span.file,
                            range: span.range,
                            severity: Severity::Error,
                            message: format!(
                                "formula cycle: {} (break it with a `default` snapshot, or make one value stored)",
                                text.join(" → ")
                            ),
                        });
                    }
                } else if seen.insert(next) {
                    let mut p = path.clone();
                    p.push(next);
                    stack.push((next, p));
                }
            }
        }
    }
    out
}

/// States of a flow that no transition can reach from the initial state.
pub fn flows(model: &Model) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for e in &model.entities {
        if e.kind == EntityKind::Trait {
            continue;
        }
        for flow in &e.flows {
            let Some(field) = model.find_field(e, &flow.field) else {
                continue;
            };
            let Some(variants) = field.ty.as_ref().and_then(typerule_ir::inline_enum) else {
                continue;
            };
            let initial = field
                .default
                .as_ref()
                .map(typerule_ir::print::expr)
                .unwrap_or_else(|| variants[0].name.clone());
            let mut reached: HashSet<String> = HashSet::from([initial]);
            loop {
                let before = reached.len();
                for t in &flow.transitions {
                    if t.from.iter().any(|f| reached.contains(f)) {
                        reached.insert(t.to.clone());
                    }
                }
                if reached.len() == before {
                    break;
                }
            }
            for v in variants {
                if !reached.contains(&v.name) {
                    out.push(Diagnostic {
                        file: flow.span.file,
                        range: flow.span.range,
                        severity: Severity::Warning,
                        message: format!(
                            "state `{}` of `{}.{}` can never be reached",
                            v.name, e.name, flow.field
                        ),
                    });
                }
            }
        }
    }
    out
}

/// On a frozen record formulas read the data as of the moment it was frozen, except the
/// `live` ones; the lines of a frozen document (records with a `parent` field) are frozen
/// with it. A formula that gathers records pointing to this one (invoices of an order,
/// payments of an invoice, the stock moves of an order line) would stop seeing the ones
/// created later: almost always a mistake, so it is said, with the fix.
pub fn frozen_reads(model: &Model) -> Vec<Diagnostic> {
    use deps::Step;
    let mut out = Vec::new();
    for e in &model.entities {
        if e.kind == typerule_ir::EntityKind::Trait {
            continue;
        }
        let Some(owner) = model.frozen_owner(e) else {
            continue;
        };
        let Some(fr) = &owner.frozen else { continue };
        if frozen_at_the_end(owner, fr) {
            continue;
        }
        let line = owner.name != e.name;
        for f in model.all_fields(e) {
            let Some(formula) = &f.formula else { continue };
            let live = e
                .frozen
                .as_ref()
                .is_some_and(|own| own.live.contains(&f.name) || own.except.contains(&f.name))
                || e.live_decls.iter().any(|(n, _)| n == &f.name);
            if live {
                continue;
            }
            let d = deps::analyze(model, &e.name, &[formula], &[]);
            // records that point to this one or to its own lines, and are not its own lines
            // (the data reached through other references, rates, accounts: as it was, rightly)
            let mut later: Vec<String> = Vec::new();
            for (path, _, _) in &d.reads {
                for s in path {
                    let Step::Inv { child, back } = s else { break };
                    let own = model
                        .entity(child)
                        .and_then(|c| model.find_field(c, back))
                        .is_some_and(|b| b.parent);
                    if !own {
                        later.push(format!("{child} (via {back})"));
                        break;
                    }
                }
            }
            later.sort();
            later.dedup();
            if later.is_empty() {
                continue;
            }
            let frozen = if line {
                format!("its {} is frozen", owner.name)
            } else {
                "it is frozen".to_string()
            };
            let on = if line {
                format!("a line of a frozen {}", owner.name)
            } else {
                format!("a frozen {}", e.name)
            };
            out.push(Diagnostic {
                file: f.span.file,
                range: f.span.range,
                severity: Severity::Warning,
                message: format!(
                    "`{}` reads {}: records that point to the {} and come after {frozen}. On {on} it would keep the value it had when frozen; if it should follow them, declare `live {}`{}",
                    f.name,
                    later.join(", "),
                    e.name,
                    f.name,
                    if f.extension { " in this `extend`" } else { "" }
                ),
            });
        }
    }
    out
}

/// Frozen only in final states (`frozen when state in {Done, Cancelled}` with no transition
/// out of them): nothing happens to it afterwards, the snapshot is what is wanted.
fn frozen_at_the_end(e: &typerule_ir::Entity, fr: &typerule_ir::Frozen) -> bool {
    let text = typerule_ir::print::expr(&fr.when);
    let words: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .collect();
    if words.iter().any(|w| matches!(*w, "not" | "or")) {
        return false;
    }
    let Some(flow) = e.flows.iter().find(|f| words.contains(&f.field.as_str())) else {
        return false;
    };
    let states: HashSet<&str> = flow
        .transitions
        .iter()
        .flat_map(|t| {
            t.from
                .iter()
                .map(String::as_str)
                .chain(std::iter::once(t.to.as_str()))
        })
        .collect();
    let named: Vec<&str> = words
        .iter()
        .copied()
        .filter(|w| states.contains(w))
        .collect();
    !named.is_empty()
        && named.iter().all(|s| {
            !flow
                .transitions
                .iter()
                .any(|t| t.from.iter().any(|f| f == s || f == "*"))
        })
}

/// A `becomes` reaction whose own writes change what its condition reads can trigger itself
/// again: it must say so with `converges` (each run brings the condition back to false; the
/// engine runs it at most once per record and transaction). `converges` belongs to `becomes`
/// reactions only.
pub fn reactions(model: &Model, report: &Report) -> Vec<Diagnostic> {
    use typerule_ir::Trigger;
    let mut out = Vec::new();
    let related = |a: &str, b: &str| {
        a == b
            || model.entity(a).is_some_and(|e| model.implements(e, b))
            || model.entity(b).is_some_and(|e| model.implements(e, a))
    };
    for r in &model.reactions {
        let Trigger::Becomes(cond) = &r.trigger else {
            if r.converges {
                out.push(Diagnostic {
                    file: r.span.file,
                    range: r.span.range,
                    severity: Severity::Error,
                    message: "`converges` applies only to `becomes` reactions (`on X becomes condition as x converges:`)".into(),
                });
            }
            continue;
        };
        if r.converges {
            continue;
        }
        let d = deps::analyze(model, &r.entity, &[cond], &[]);
        if d.opaque {
            continue;
        }
        // what the reaction itself writes (assignments and fields of records it creates)
        let mut hits: Vec<(&typerule_types::Node, typerule_ir::Span)> = Vec::new();
        for (node, places) in &report.writes {
            for (_, span) in places {
                if span.file != r.span.file || !r.span.range.contains_range(span.range) {
                    continue;
                }
                let read = d.globals.iter().any(|g| related(g, &node.0))
                    || d.reads
                        .iter()
                        .any(|(_, ent, field)| *field == node.1 && related(ent, &node.0));
                if read {
                    hits.push((node, *span));
                }
            }
        }
        hits.sort_by_key(|(_, s)| s.range.start());
        let Some((_, first)) = hits.first() else {
            continue;
        };
        let mut names: Vec<String> = hits
            .iter()
            .map(|(n, _)| format!("`{}.{}`", n.0, n.1))
            .collect();
        names.dedup();
        out.push(Diagnostic {
            file: first.file,
            range: first.range,
            severity: Severity::Error,
            message: format!(
                "`on {} becomes {}` can trigger itself again: it writes {}, which its condition reads. If each run brings the condition back to false, declare it `converges` (`as {} converges:`)",
                r.entity,
                typerule_ir::print::expr(cond),
                names.join(", "),
                r.binding
            ),
        });
    }
    out
}

/// Whether something of the model changes with time alone: a formula, a check or a
/// `becomes` reaction that reads the clock (`today()`, `now()`). Such a project needs the
/// periodic sweep, and a server that keeps it asleep must wake it for that (a project that
/// does not read the clock changes only when someone writes).
pub fn reads_clock(model: &Model) -> bool {
    // a retention that ends (`expire`) is a change with time alone
    if model.entities.iter().any(|e| {
        e.retention.expire.is_some() || e.fields.iter().any(|f| f.retention.expire.is_some())
    }) {
        return true;
    }
    let formulas = model.entities.iter().flat_map(|e| {
        model
            .all_fields(e)
            .into_iter()
            .filter_map(move |f| f.formula.as_ref().map(|x| (e, x)))
    });
    let checks = model
        .entities
        .iter()
        .flat_map(|e| e.checks.iter().map(move |c| (e, &c.cond)));
    for (e, x) in formulas.chain(checks) {
        if deps::analyze(model, &e.name, &[x], &[]).time {
            return true;
        }
    }
    model.reactions.iter().any(|r| match &r.trigger {
        typerule_ir::Trigger::Becomes(cond) => deps::analyze(model, &r.entity, &[cond], &[]).time,
        _ => false,
    })
}
