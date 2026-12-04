//! What the values of each field are, as a deploy compares them (`Catalog::types`): a change of
//! type, currency or unit with no `convert` of the existing values is refused before anything is
//! written (docs: reference/migrations-and-changes.md). Apart from deploy.rs, to keep it small.

use crate::deploy::Catalog;
use std::collections::BTreeSet;
use typerule_ir::{Block, Model, StmtKind, Ty};

/// What the values of a field are, as a deploy compares them: its type without the `?`, with
/// the currency or unit of `Money`, `Qty`, `Price` and the variants of an enum (named or not).
pub fn ty_sig(m: &Model, t: &Ty) -> String {
    match t {
        Ty::Optional(x) => ty_sig(m, x),
        Ty::List(x) => format!("[{}]", ty_sig(m, x)),
        Ty::Set(x) => format!("{{{}}}", ty_sig(m, x)),
        Ty::Map(k, x) => format!("{{{}: {}}}", ty_sig(m, k), ty_sig(m, x)),
        Ty::Enum(vs) => {
            let mut names: Vec<&str> = vs.iter().map(|v| v.name.as_str()).collect();
            names.sort();
            format!("enum({})", names.join(","))
        }
        Ty::Tuple(fs) => format!(
            "({})",
            fs.iter()
                .map(|(n, t)| format!("{n}: {}", ty_sig(m, t)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Ty::Path { segments, args, .. } => {
            let name = segments.join(".");
            if args.is_empty() {
                if let Some(e) = m.enums.iter().find(|e| e.name == name) {
                    return ty_sig(m, &Ty::Enum(e.variants.clone()));
                }
                return name;
            }
            format!(
                "{name}<{}>",
                args.iter()
                    .map(|a| ty_sig(m, a))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        Ty::Union(_) | Ty::Error => "?".into(),
    }
}

/// Whether values of type `old` read as values of type `new` without a `convert`: the same
/// type, an integer becoming a decimal, an enum with other variants. Anything the deploy
/// cannot read (`?`) is let through.
pub fn reads_as(old: &str, new: &str) -> bool {
    if old == new || old.contains('?') || new.contains('?') {
        return true;
    }
    if old == "Int" && new == "Decimal" {
        return true;
    }
    // an enum given or losing variants: the values are checked against the new ones with the
    // rest of the data (a record in a variant that is gone is refused there, by name)
    old.starts_with("enum(") && new.starts_with("enum(")
}

/// The fields whose values would no longer be what the model says, with no `convert` of a
/// pending migration for them: refused before anything is written, saying what to write.
pub fn type_changes(
    old: &Catalog,
    new: &Catalog,
    pending: &[&Block],
    renames: &[(String, String, String)],
) -> Vec<String> {
    if old.types.is_empty() {
        return Vec::new();
    }
    let mut converted: BTreeSet<String> = BTreeSet::new();
    for b in pending {
        for s in &b.body {
            if let StmtKind::Migration { keyword, paths, .. } = &s.kind {
                if keyword == "convert" {
                    if let Some(p) = paths.first().filter(|p| p.len() >= 2) {
                        converted.insert(format!("{}.{}", p[0], p[p.len() - 1]));
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    for (key, was) in &old.types {
        // under its new name when a pending migration renames it
        let key = renames
            .iter()
            .find(|(e, o, _)| *key == format!("{e}.{o}"))
            .map(|(e, _, n)| format!("{e}.{n}"))
            .unwrap_or_else(|| key.clone());
        let Some(now) = new.types.get(&key) else {
            continue;
        };
        if reads_as(was, now) || converted.contains(&key) {
            continue;
        }
        out.push(format!(
            "{key} was {was} and is now {now}: its existing values are not converted by themselves. Write a migration that converts them (`convert {key} from old.{was}: …`), or keep the type"
        ));
    }
    out
}
