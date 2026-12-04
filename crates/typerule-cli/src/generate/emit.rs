//! The text of a generated file: its header, its imports from the other generated files, then
//! its items, in the order the generator gave them.

use super::model::{type_names, File, Item, Member, Record, Union};
use std::collections::BTreeMap;

const WIDTH: usize = 100;

fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn comment(out: &mut String, indent: &str, lines: &[String]) {
    for l in lines {
        if l.is_empty() {
            out.push_str(&format!("{indent}#\n"));
        } else {
            out.push_str(&format!("{indent}# {l}\n"));
        }
    }
}

fn record(out: &mut String, r: &Record) {
    comment(out, "", &r.doc);
    // a record without fields has no block: what was not generated is said above it
    if r.fields().next().is_none() {
        for m in &r.members {
            if let Member::Skipped(name, why) = m {
                out.push_str(&format!("# {name}: not generated, {why}\n"));
            }
        }
        out.push_str(&format!("record {} from {}\n", r.name, r.format));
        return;
    }
    out.push_str(&format!("record {} from {}:\n", r.name, r.format));
    for m in &r.members {
        match m {
            Member::Field(f) => {
                comment(out, "    ", &f.notes);
                out.push_str(&format!("    {}: {}", f.name, f.ty));
                if let Some(at) = &f.at {
                    out.push_str(&format!(" at {}", quoted(at)));
                }
                out.push_str(&f.extra);
                out.push('\n');
            }
            Member::Skipped(name, why) => {
                out.push_str(&format!("    # {name}: not generated, {why}\n"));
            }
        }
    }
}

fn union(out: &mut String, u: &Union) {
    comment(out, "", &u.doc);
    out.push_str(&format!(
        "enum {} from json by {}:\n",
        u.name,
        quoted(&u.by)
    ));
    for (v, ty, value) in &u.variants {
        match value {
            Some(t) => out.push_str(&format!("    {v}(value: {ty}) = {}\n", quoted(t))),
            None if ty == "Json" => out.push_str(&format!("    {v}(json: {ty})\n")),
            None => out.push_str(&format!("    {v}(value: {ty})\n")),
        }
    }
}

/// `from .objects import A, B,` and the names that follow on lines of their own.
fn imports(out: &mut String, f: &File, homes: &BTreeMap<String, String>) {
    let mut wanted: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for i in &f.items {
        let tys: Vec<&str> = match i {
            Item::Record(r) => r.fields().map(|fd| fd.ty.as_str()).collect(),
            Item::Union(u) => u.variants.iter().map(|(_, t, _)| t.as_str()).collect(),
            _ => continue,
        };
        for ty in tys {
            for n in type_names(ty) {
                if let Some(home) = homes.get(n).filter(|h| **h != f.name) {
                    wanted.entry(home.as_str()).or_default().push(n);
                }
            }
        }
    }
    for (home, mut names) in wanted {
        names.sort_unstable();
        names.dedup();
        let lead = format!("from .{home} import");
        let mut line = lead.clone();
        for (i, n) in names.iter().enumerate() {
            let piece = if i + 1 < names.len() {
                format!("{n},")
            } else {
                n.to_string()
            };
            if line.len() + 1 + piece.len() > WIDTH && line != lead {
                out.push_str(&line);
                out.push('\n');
                line = format!("    {piece}");
            } else {
                line.push(' ');
                line.push_str(&piece);
            }
        }
        out.push_str(&line);
        out.push('\n');
    }
}

pub fn file(f: &File, header: &[String], homes: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    comment(&mut out, "", header);
    out.push('\n');
    if !f.doc.is_empty() {
        comment(&mut out, "", &f.doc);
        out.push('\n');
    }
    let before = out.len();
    imports(&mut out, f, homes);
    if out.len() > before {
        out.push('\n');
    }
    for (n, i) in f.items.iter().enumerate() {
        if n > 0 {
            out.push('\n');
        }
        match i {
            Item::Comment(lines) => comment(&mut out, "", lines),
            Item::Record(r) => record(&mut out, r),
            Item::Union(u) => union(&mut out, u),
            Item::Enum(e) => {
                comment(&mut out, "", &e.doc);
                out.push_str(&format!("enum {}:\n", e.name));
                let mut line = String::from("    ");
                for (k, v) in e.variants.iter().enumerate() {
                    let piece = if k + 1 < e.variants.len() {
                        format!("{v},")
                    } else {
                        v.clone()
                    };
                    if line.len() + 1 + piece.len() > WIDTH && !line.trim().is_empty() {
                        out.push_str(line.trim_end_matches(','));
                        out.push('\n');
                        line = String::from("    ");
                    } else if !line.trim().is_empty() {
                        line.push(' ');
                    }
                    line.push_str(&piece);
                }
                out.push_str(&line);
                out.push('\n');
            }
            Item::Func(fun) => {
                comment(&mut out, "", &fun.doc);
                out.push_str(&format!("fn {}() -> Text:\n    return \"\"\"\n", fun.name));
                for l in fun.text.lines() {
                    let l = l.replace('\t', "    ");
                    let l = l.trim_end();
                    if l.is_empty() {
                        out.push('\n');
                    } else {
                        out.push_str("        ");
                        out.push_str(&l.replace('\\', "\\\\").replace('"', "\\\""));
                        out.push('\n');
                    }
                }
                out.push_str("        \"\"\"\n");
            }
        }
    }
    out
}
