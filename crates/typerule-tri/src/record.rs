//! Record views (`record of Order:`): how a record of an entity is shown in the record pane of
//! the web client. Their JSON definition (`kind: "record"`) is what the server gives the client
//! with the model; there is no copy of them in the database: they are the files'.
//!
//! ```text
//! record "Warehouse" of Order:
//!     for: Warehouse
//!     top: ship, allocate
//!     hide: cost, margin
//!     alert warning when short_lines > 0: "{short_lines} lines to complete"
//!     section "Order": number, customer, delivery
//!     summary "By product": lines.group_by(l => l.product).map(g => (product: g.key, qty: g.items.sum(l => l.qty)))
//!     list lines:
//!         fields: product, qty, short
//!         sort: product
//!         open: "Picking"
//! ```

use crate::ast::*;
use crate::print::expr_text;
use crate::text::quote;
use serde_json::{json, Map, Value as J};

fn names_json(list: &[Name]) -> J {
    J::Array(list.iter().map(|n| json!(n.text)).collect())
}

/// The JSON definition of a record view.
pub fn lower(r: &RecordView) -> J {
    let mut cfg = Map::new();
    if let Some(c) = &r.comment {
        cfg.insert("comment".into(), json!(c));
    }
    if let Some(i) = &r.icon {
        cfg.insert("icon".into(), json!(i.text));
    }
    for (k, v) in [
        ("for", &r.roles),
        ("top", &r.top),
        ("bottom", &r.bottom),
        ("hide", &r.hide),
        ("lists", &r.lists),
    ] {
        if !v.is_empty() {
            cfg.insert(k.into(), names_json(v));
        }
    }
    let parts: Vec<J> = r
        .parts
        .iter()
        .map(|p| match p {
            RecordPart::Section {
                title,
                when,
                fields,
                ..
            } => {
                let mut s = json!({ "fields": names_json(fields) });
                if let Some(t) = title {
                    s["title"] = json!(t);
                }
                if let Some(w) = when {
                    s["when"] = json!(w.text);
                }
                json!({ "section": s })
            }
            RecordPart::Alert {
                level, when, text, ..
            } => json!({ "alert": { "level": level.text, "when": when.text, "text": text } }),
            RecordPart::Compute { name, expr, .. } => {
                json!({ "compute": { "name": name.text, "expr": expr.text } })
            }
            RecordPart::Summary { title, expr, .. } => {
                json!({ "summary": { "title": title, "expr": expr.text } })
            }
        })
        .collect();
    if !parts.is_empty() {
        cfg.insert("parts".into(), J::Array(parts));
    }
    if !r.list_opts.is_empty() {
        let mut lists = Map::new();
        for l in &r.list_opts {
            let mut o = Map::new();
            for (k, v) in [
                ("fields", &l.fields),
                ("sum", &l.sums),
                ("row", &l.row),
                ("selection", &l.selection),
            ] {
                if !v.is_empty() {
                    o.insert(k.into(), names_json(v));
                }
            }
            if let Some(open) = &l.open {
                o.insert("open".into(), json!(open));
            }
            if !l.sort.is_empty() {
                let keys: Vec<J> = l
                    .sort
                    .iter()
                    .map(|(f, desc)| json!({ "field": f.text, "desc": desc }))
                    .collect();
                o.insert("sort".into(), J::Array(keys));
            }
            lists.insert(l.field.text.clone(), J::Object(o));
        }
        cfg.insert("list".into(), J::Object(lists));
    }
    if !r.actions.is_empty() {
        let mut acts = Map::new();
        for a in &r.actions {
            let mut o = Map::new();
            if let Some(l) = &a.label {
                o.insert("label".into(), json!(l));
            }
            if let Some(c) = &a.confirm {
                o.insert("confirm".into(), json!(c));
            }
            acts.insert(a.name.text.clone(), J::Object(o));
        }
        cfg.insert("action".into(), J::Object(acts));
    }
    json!({
        "kind": "record",
        "entity": r.entity.text,
        "type": "record",
        "name": r.name.clone().unwrap_or_default(), // fallback: "": the entity's default view
        "description": r.description.clone().unwrap_or_default(), // fallback: no description
        "shares": [],
        "config": J::Object(cfg),
    })
}

fn names_of(v: &J, what: &str) -> Result<Vec<Name>, String> {
    match v {
        J::Null => Ok(Vec::new()),
        J::Array(a) => a
            .iter()
            .map(|x| {
                x.as_str()
                    .map(Name::new)
                    .ok_or_else(|| format!("`{what}`: a list of names"))
            })
            .collect(),
        _ => Err(format!("`{what}`: a list of names")),
    }
}

fn text_of(v: &J, what: &str) -> Result<Option<String>, String> {
    match v {
        J::Null => Ok(None),
        J::String(s) => Ok(Some(s.clone())),
        _ => Err(format!("`{what}`: a text")),
    }
}

/// The tree of a record view's JSON definition.
pub fn lift(d: &J) -> Result<RecordView, String> {
    let entity = d["entity"]
        .as_str()
        .filter(|e| crate::text::is_ident(e))
        .ok_or("a record view has an entity")?;
    let c = &d["config"];
    let mut parts = Vec::new();
    for p in c["parts"].as_array().into_iter().flatten() {
        if let Some(s) = p.get("section") {
            parts.push(RecordPart::Section {
                title: text_of(&s["title"], "section.title")?,
                when: text_of(&s["when"], "section.when")?.map(Expr::new),
                fields: names_of(&s["fields"], "section.fields")?,
                span: Span::default(),
            });
        } else if let Some(a) = p.get("alert") {
            parts.push(RecordPart::Alert {
                level: Name::new(a["level"].as_str().unwrap_or("info")),
                when: Expr::new(a["when"].as_str().ok_or("`alert.when`: an expression")?),
                text: a["text"].as_str().unwrap_or("").to_string(),
                span: Span::default(),
            });
        } else if let Some(x) = p.get("compute") {
            parts.push(RecordPart::Compute {
                name: Name::new(x["name"].as_str().ok_or("`compute.name`: a name")?),
                expr: Expr::new(x["expr"].as_str().ok_or("`compute.expr`: an expression")?),
                span: Span::default(),
            });
        } else if let Some(x) = p.get("summary") {
            parts.push(RecordPart::Summary {
                title: x["title"].as_str().unwrap_or("").to_string(),
                expr: Expr::new(x["expr"].as_str().ok_or("`summary.expr`: an expression")?),
                span: Span::default(),
            });
        } else {
            return Err(format!(
                "a part of a record view is a section, an alert, a compute or a summary, not {p}"
            ));
        }
    }
    let mut list_opts = Vec::new();
    for (field, o) in c["list"].as_object().into_iter().flatten() {
        list_opts.push(ListOpts {
            field: Name::new(field),
            fields: names_of(&o["fields"], "list.fields")?,
            sums: names_of(&o["sum"], "list.sum")?,
            open: text_of(&o["open"], "list.open")?,
            row: names_of(&o["row"], "list.row")?,
            selection: names_of(&o["selection"], "list.selection")?,
            sort: match &o["sort"] {
                J::Null => Vec::new(),
                J::Array(a) => a
                    .iter()
                    .map(|k| {
                        let f = k["field"]
                            .as_str()
                            .ok_or("`list.sort`: fields and their direction")?;
                        let desc = k["desc"].as_bool().unwrap_or(false); // fallback: no `desc`: ascending
                        Ok((Name::new(f), desc))
                    })
                    .collect::<Result<_, String>>()?,
                _ => return Err("`list.sort`: fields and their direction".into()),
            },
            span: Span::default(),
        });
    }
    let mut actions = Vec::new();
    for (name, o) in c["action"].as_object().into_iter().flatten() {
        actions.push(ActionOpts {
            name: Name::new(name),
            label: text_of(&o["label"], "action.label")?,
            confirm: text_of(&o["confirm"], "action.confirm")?,
            span: Span::default(),
        });
    }
    Ok(RecordView {
        comment: text_of(&c["comment"], "comment")?,
        name: d["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .map(str::to_string),
        entity: Name::new(entity),
        description: d["description"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        icon: text_of(&c["icon"], "icon")?.map(Name::new),
        roles: names_of(&c["for"], "for")?,
        top: names_of(&c["top"], "top")?,
        bottom: names_of(&c["bottom"], "bottom")?,
        hide: names_of(&c["hide"], "hide")?,
        lists: names_of(&c["lists"], "lists")?,
        parts,
        list_opts,
        actions,
        span: Span::default(),
    })
}

fn joined(list: &[Name]) -> String {
    list.iter()
        .map(|n| n.text.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The canonical text of a record view (the lines in a fixed order: settings, parts in their
/// order, lists, actions).
pub fn print(r: &RecordView, out: &mut String) {
    let line = |out: &mut String, indent: usize, s: &str| {
        out.push_str(&" ".repeat(indent));
        out.push_str(s);
        out.push('\n');
    };
    if let Some(c) = &r.comment {
        for l in c.split('\n') {
            line(
                out,
                0,
                &if l.is_empty() {
                    "#".to_string()
                } else {
                    format!("# {l}")
                },
            );
        }
    }
    let head = match &r.name {
        Some(n) => format!("record {} of {}", quote(n), r.entity.text),
        None => format!("record of {}", r.entity.text),
    };
    let empty = r.description.is_none()
        && r.icon.is_none()
        && [&r.roles, &r.top, &r.bottom, &r.hide, &r.lists]
            .iter()
            .all(|v| v.is_empty())
        && r.parts.is_empty()
        && r.list_opts.is_empty()
        && r.actions.is_empty();
    if empty {
        line(out, 0, &head);
        return;
    }
    line(out, 0, &format!("{head}:"));
    if let Some(d) = &r.description {
        line(out, 4, &format!("description: {}", quote(d)));
    }
    if let Some(i) = &r.icon {
        line(out, 4, &format!("icon: {}", i.text));
    }
    for (k, v) in [
        ("for", &r.roles),
        ("top", &r.top),
        ("bottom", &r.bottom),
        ("hide", &r.hide),
        ("lists", &r.lists),
    ] {
        if !v.is_empty() {
            line(out, 4, &format!("{k}: {}", joined(v)));
        }
    }
    for p in &r.parts {
        match p {
            RecordPart::Section {
                title,
                when,
                fields,
                ..
            } => {
                let mut s = "section".to_string();
                if let Some(t) = title {
                    s.push_str(&format!(" {}", quote(t)));
                }
                if let Some(w) = when {
                    s.push_str(&format!(" when {}", expr_text(4 + s.len() + 6, 4, w)));
                }
                line(out, 4, &format!("{s}: {}", joined(fields)));
            }
            RecordPart::Alert {
                level, when, text, ..
            } => {
                let prefix = format!("alert {} when ", level.text);
                line(
                    out,
                    4,
                    &format!(
                        "{prefix}{}: {}",
                        expr_text(4 + prefix.len(), 4, when),
                        quote(text)
                    ),
                );
            }
            RecordPart::Compute { name, expr, .. } => {
                let prefix = format!("compute {}: ", name.text);
                line(
                    out,
                    4,
                    &format!("{prefix}{}", expr_text(4 + prefix.len(), 4, expr)),
                );
            }
            RecordPart::Summary { title, expr, .. } => {
                let prefix = format!("summary {}: ", quote(title));
                line(
                    out,
                    4,
                    &format!("{prefix}{}", expr_text(4 + prefix.len(), 4, expr)),
                );
            }
        }
    }
    for l in &r.list_opts {
        let has = !(l.fields.is_empty()
            && l.sums.is_empty()
            && l.open.is_none()
            && l.row.is_empty()
            && l.selection.is_empty()
            && l.sort.is_empty());
        if !has {
            line(out, 4, &format!("list {}", l.field.text));
            continue;
        }
        line(out, 4, &format!("list {}:", l.field.text));
        if !l.fields.is_empty() {
            line(out, 8, &format!("fields: {}", joined(&l.fields)));
        }
        if !l.sums.is_empty() {
            line(out, 8, &format!("sum: {}", joined(&l.sums)));
        }
        if !l.sort.is_empty() {
            let keys: Vec<String> = l
                .sort
                .iter()
                .map(|(f, desc)| {
                    if *desc {
                        format!("{} desc", f.text)
                    } else {
                        f.text.clone()
                    }
                })
                .collect();
            line(out, 8, &format!("sort: {}", keys.join(", ")));
        }
        if let Some(o) = &l.open {
            line(out, 8, &format!("open: {}", quote(o)));
        }
        if !l.row.is_empty() {
            line(out, 8, &format!("row: {}", joined(&l.row)));
        }
        if !l.selection.is_empty() {
            line(out, 8, &format!("selection: {}", joined(&l.selection)));
        }
    }
    for a in &r.actions {
        if a.label.is_none() && a.confirm.is_none() {
            line(out, 4, &format!("action {}", a.name.text));
            continue;
        }
        line(out, 4, &format!("action {}:", a.name.text));
        if let Some(l) = &a.label {
            line(out, 8, &format!("label: {}", quote(l)));
        }
        if let Some(c) = &a.confirm {
            line(out, 8, &format!("confirm: {}", quote(c)));
        }
    }
}
