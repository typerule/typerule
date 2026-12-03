//! The rules of an entity as a table (`rules Order`): each check and warning with its message,
//! `required when`, `where`, `unique`, `frozen when`, and the guards of its transitions
//! (`by act when …`, `unless …`), with the fields each reads and where it is written.

use super::*;

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Table {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl Table {
    /// As Markdown, for the terminal and a document.
    pub fn markdown(&self) -> String {
        let cell = |s: &str| s.replace('|', "\\|").replace('\n', " ");
        let mut out = format!(
            "| {} |\n|{}\n",
            self.columns.join(" | "),
            "---|".repeat(self.columns.len())
        );
        for r in &self.rows {
            out.push_str(&format!(
                "| {} |\n",
                r.iter().map(|c| cell(c)).collect::<Vec<_>>().join(" | ")
            ));
        }
        out
    }
}

pub(super) fn rules(
    model: &Model,
    subject: &str,
    at: &dyn Fn(Span) -> Option<String>,
) -> Result<Table, String> {
    // `Order` or anything of it (`Order.state`): the rules of the entity
    let name = subject.split('.').next().unwrap_or(subject);
    let e = model
        .entity(name)
        .ok_or_else(|| format!("unknown entity `{name}`"))?;
    let fields: Vec<String> = model.all_fields(e).iter().map(|f| f.name.clone()).collect();
    let reads = |text: &str| -> String {
        fields
            .iter()
            .filter(|f| mentions(text, f))
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row = |kind: &str, rule: String, cond: String, read: String, span: Span| {
        // (a rule of the standard library has no place to show)
        let place = at(span).unwrap_or_default(); // fallback: a rule without a place: none shown
        rows.push(vec![kind.into(), rule, cond, read, place]);
    };
    for c in &e.checks {
        let cond = print::expr(&c.cond);
        let r = reads(&cond);
        row(
            if c.warn { "warning" } else { "check" },
            message_text(&c.message),
            cond,
            r,
            c.span,
        );
    }
    for f in model.all_fields(e) {
        if let Some(q) = &f.required_when {
            let cond = print::expr(q);
            let r = reads(&cond);
            row(
                "required",
                format!("{} is required", f.name),
                format!("when {cond}"),
                r,
                f.span,
            );
        }
        if let Some(w) = &f.where_ {
            let cond = match w {
                Where::Compare(op, x) => format!("{} {}", print::binop(*op), print::expr(x)),
                Where::Expr(x) => print::expr(x),
            };
            row(
                "where",
                format!("{} where {cond}", f.name),
                cond,
                f.name.clone(),
                f.span,
            );
        }
        if f.unique {
            row(
                "unique",
                format!("{} is unique", f.name),
                String::new(),
                f.name.clone(),
                f.span,
            );
        }
    }
    for u in &e.uniques {
        let cond = u
            .when
            .as_ref()
            .map(|w| format!("when {}", print::expr(w)))
            .unwrap_or_default(); // fallback: unique always
        row(
            "unique",
            format!("({}) is unique", u.fields.join(", ")),
            cond,
            u.fields.join(", "),
            u.span,
        );
    }
    if let Some(fr) = &e.frozen {
        let cond = print::expr(&fr.when);
        let except = if fr.except.is_empty() {
            String::new()
        } else {
            format!(", except {}", fr.except.join(", "))
        };
        let r = reads(&cond);
        row(
            "frozen",
            format!("frozen{except}"),
            format!("when {cond}"),
            r,
            fr.span,
        );
    }
    for fl in &e.flows {
        for t in &fl.transitions {
            let Some(by) = &t.by else { continue };
            let from = t.from.join(" | ");
            if let Some(w) = &t.when {
                let cond = print::expr(w);
                let r = reads(&cond);
                row(
                    "guard",
                    format!("{by}() takes {from} → {}", t.to),
                    format!("when {cond}"),
                    r,
                    t.span,
                );
            }
            if let Some(u) = &t.unless {
                let cond = print::expr(u);
                let r = reads(&cond);
                row(
                    "guard",
                    format!("{by}() refused from {from}"),
                    format!("while {cond}"),
                    r,
                    t.span,
                );
            }
        }
    }
    if rows.is_empty() {
        return Err(format!("`{subject}` has no rules"));
    }
    Ok(Table {
        columns: ["Kind", "Rule", "Condition", "Reads", "At"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        rows,
    })
}
