//! The invariants of the stored data, verified after a test (`Interp::verify_store`): every
//! value stored in a field is of the field's type (an amount in its currency, with no more
//! decimals than the currency has; a quantity in the field's unit; a reference to a record of
//! the right entity; a value of the enum), and a required field has a value.
//!
//! The commit refuses what breaks them, so a test can never see one broken: if it does, the
//! engine let a wrong value through somewhere, and the test says where.

use super::*;

impl<'m> Interp<'m> {
    /// What breaks the invariants of the stored data, one line each (empty when nothing).
    pub fn verify_store(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let m = self.m;
        for e in &m.entities {
            if e.kind == EntityKind::Trait || e.is_ledger {
                continue;
            }
            for id in self.ids(&e.name, None) {
                let rec = V::Ref {
                    ent: Rc::from(e.name.as_str()),
                    id,
                };
                for f in m.all_fields(e) {
                    if f.formula.is_some() || f.per_company {
                        continue;
                    }
                    let Some(ty) = &f.ty else { continue };
                    let v = self.store.read(id, &f.name, None).unwrap_or(V::None); // fallback: a field never written is none, which this check then judges
                    if let Some(why) = self.misfit(&rec, &v, ty, f.required_when.is_some()) {
                        out.push(format!("{}#{id}.{} = {v}: {why}", e.name, f.name));
                    }
                }
            }
        }
        out
    }

    /// Why `v` cannot be a value of the field type `ty` (of the record `rec`), if it cannot.
    fn misfit(&mut self, rec: &V, v: &V, ty: &Ty, conditional: bool) -> Option<String> {
        let m = self.m;
        match (ty, v) {
            (Ty::Optional(_), V::None) | (Ty::List(_) | Ty::Set(_), V::None) => None,
            (Ty::Optional(t), v) => self.misfit(rec, v, t, conditional),
            // `required when`: its condition decides, and the commit checked it
            (_, V::None) if conditional => None,
            (_, V::None) => Some("a required field without a value".into()),
            (Ty::List(t) | Ty::Set(t), V::List(items) | V::Set(items)) => {
                let items = items.clone();
                items
                    .iter()
                    .find_map(|x| self.misfit(rec, x, t, false))
                    .map(|w| format!("an element: {w}"))
            }
            (Ty::Enum(vs), V::Variant { name, .. }) => (!vs.iter().any(|x| x.name == **name))
                .then(|| format!("not a value of enum({})", names(vs))),
            (Ty::Path { segments, args, .. }, v) => {
                let name = segments.last().map(String::as_str).unwrap_or("");
                let kind_ok = match name {
                    "Int" => matches!(v, V::Int(_)),
                    "Decimal" => matches!(v, V::Dec(_) | V::Int(_) | V::Pct(_)),
                    "Percent" => matches!(v, V::Pct(_) | V::Dec(_) | V::Int(_)),
                    "Bool" => matches!(v, V::Bool(_)),
                    "Text" | "Code" | "Email" | "Phone" | "VatNumber" | "Barcode" | "Url"
                    | "Iban" | "Secret" => matches!(v, V::Text(_)),
                    "Date" => matches!(v, V::Date(_)),
                    "DateTime" => matches!(v, V::DateTime(_)),
                    "Duration" => matches!(v, V::Duration(_)),
                    "YearMonth" => matches!(v, V::YearMonth(..)),
                    "DateRange" => matches!(v, V::DateRange(..)),
                    "Money" | "Exact" | "Price" | "Qty" => {
                        return self.misfit_measure(rec, v, name, args);
                    }
                    _ => {
                        if let Some(en) = m.enum_def(name) {
                            return match v {
                                V::Variant { name: vn, .. }
                                    if en.variants.iter().any(|x| x.name == **vn) =>
                                {
                                    None
                                }
                                _ => Some(format!("not a value of {name}")),
                            };
                        }
                        if let Some(target) = m.entity(name) {
                            return match v {
                                V::Ref { ent, .. } => {
                                    let ok = **ent == *name
                                        || m.entity(ent).is_some_and(|x| m.implements(x, name));
                                    (!ok).then(|| format!("a {ent}, not a {}", target.name))
                                }
                                // a value object (`record`) is stored whole
                                V::Rec { ent, .. } => {
                                    (**ent != *name).then(|| format!("a {ent}, not a {name}"))
                                }
                                _ => Some(format!("not a reference to a {name}")),
                            };
                        }
                        // a kind this check does not know: nothing to say
                        true
                    }
                };
                (!kind_ok).then(|| format!("not a value of {name}"))
            }
            _ => None,
        }
    }

    /// An amount, a price or a quantity: in the field's currency and unit, and an amount with
    /// no more decimals than its currency has.
    fn misfit_measure(&mut self, rec: &V, v: &V, name: &str, args: &[Ty]) -> Option<String> {
        if name == "Exact" {
            let Some(Ty::Path { segments, args, .. }) = args.first() else {
                return None;
            };
            let inner = segments.last().map(String::as_str).unwrap_or("");
            // exact: any number of decimals
            return match self.misfit_measure(rec, v, inner, args) {
                Some(w) if w.contains("decimals") => None,
                other => other,
            };
        }
        let want = self.expected_units(rec, args);
        let first = want.first().cloned().flatten();
        match (name, v) {
            ("Money", V::Money { amt, cur }) => {
                if let Some(w) = first.filter(|w| **w != **cur) {
                    return Some(format!("in {cur}, but the field is in {w}"));
                }
                let d = self.decimals(cur);
                (amt.normalize().scale() > d).then(|| format!("more decimals than {cur} has ({d})"))
            }
            ("Price", V::Price { cur, per, .. }) => {
                if let Some(w) = first.filter(|w| **w != **cur) {
                    return Some(format!("in {cur}, but the field is in {w}"));
                }
                match want.get(1).cloned().flatten() {
                    Some(p) if *p != **per => {
                        let same_kind = self.convert_qty(Decimal::ONE, per, &p).is_ok();
                        (!same_kind).then(|| format!("per {per}, but the field is per {p}"))
                    }
                    _ => None,
                }
            }
            ("Qty", V::Qty { unit, .. }) => match first {
                Some(w) if *w != **unit => Some(format!("in {unit}, but the field is in {w}")),
                _ => None,
            },
            // zero is the zero of any measure
            (_, V::Int(0)) => None,
            _ => Some(format!("not a value of {name}")),
        }
    }
}

fn names(vs: &[typerule_ir::Variant]) -> String {
    vs.iter()
        .map(|v| v.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}
