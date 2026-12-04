//! What the checker refuses of the shapes of documents connectors read: a field that is an id
//! or the object (`key "id"`), a number written as text (`format "text"`), maps and `Json`
//! values, and enums `from json by "type"` (one of several records, told apart by a text).

use super::Checker;
use std::collections::HashSet;
use typerule_ir::formats::Kind;
use typerule_ir::*;

impl<'m> Checker<'m> {
    /// The options of a field of a record `from fmt` that this file adds: `key "id"` and
    /// `format "text"`. `item` is what a single value of the field is (the items of a list).
    pub(super) fn check_document_field(
        &mut self,
        e: &Entity,
        f: &Field,
        fmt: &str,
        k: Option<&Kind>,
        item: Option<&Kind>,
    ) {
        let here = format!("`{}.{}`", e.name, f.name);
        if let Some(key) = &f.id_key {
            if !matches!(fmt, "json" | "form") {
                self.error(f.span, format!("{here}: `key \"{key}\"` reads the id or the object of a document (`record {} from json:`)", e.name));
            } else if key.is_empty() || key.contains('.') {
                self.error(f.span, format!("{here}: `key \"{key}\"` is the key of the id in the object, one key: `key \"id\"`"));
            } else {
                match (k.map(|k| k.unopt()), item) {
                    (_, Some(Kind::Text)) | (_, None) => {}
                    // a record expanded is none when only its id came
                    (Some(Kind::Record(_) | Kind::Union(_)), _) if matches!(k, Some(Kind::Optional(_))) => {}
                    (Some(Kind::Record(r) | Kind::Union(r)), _) => self.error(f.span, format!("{here}: the object is none when only its id comes: `{r}?`")),
                    _ => self.error(f.span, format!("{here}: `key \"{key}\"` is on the text of the id (`Text`, `[Text]`) or on the optional record of the object (`StripeCustomer?`)")),
                }
            }
        }
        if f.pattern.as_deref() == Some("text") {
            if fmt != "json" {
                self.error(f.span, format!("{here}: `format \"text\"` writes a number as a string of JSON; in {} every value is text already", typerule_ir::formats::title(fmt)));
            } else if !matches!(item, Some(Kind::Int | Kind::Decimal) | None) {
                self.error(f.span, format!("{here}: `format \"text\"` writes an `Int` or a `Decimal` as a string (`\"10.00\"`)"));
            }
        }
    }

    /// An enum `from json by "type"`: each variant a record `from json` (or a `Json`, or
    /// nothing) and the text that names it, but one without a text, which takes the others.
    pub(super) fn check_enum_format(&mut self, en: &EnumDef) {
        let Some(fmt) = en.format.as_deref() else {
            let mut seen = HashSet::new();
            for v in &en.variants {
                if let Some(t) = &v.value {
                    if !seen.insert(t.as_str()) {
                        self.error(
                            en.span,
                            format!(
                                "`{}`: two variants of `{}` are written \"{t}\"",
                                v.name, en.name
                            ),
                        );
                    }
                }
            }
            return;
        };
        if fmt != "json" {
            self.error(en.span, format!("an enum is one of several records in JSON only: `enum {} from json by \"type\":`", en.name));
            return;
        }
        match en.by.as_deref() {
            None => self.error(en.span, format!("`enum {} from json` says the field that tells its variants apart: `from json by \"type\"`", en.name)),
            Some(b) if b.is_empty() || b.split('.').any(str::is_empty) => {
                self.error(en.span, format!("`by \"{b}\"`: keys separated by dots (`type`, `source.type`)"))
            }
            _ => {}
        }
        let mut seen = HashSet::new();
        let mut others = 0;
        for v in &en.variants {
            match &v.value {
                Some(t) => {
                    if !seen.insert(t.as_str()) {
                        self.error(
                            en.span,
                            format!(
                                "`{}`: two variants of `{}` are told by \"{t}\"",
                                v.name, en.name
                            ),
                        );
                    }
                }
                None => {
                    others += 1;
                    if others > 1 {
                        self.error(en.span, format!("`{}`: one variant of `{}` takes the texts no other has (it has no `= \"…\"`), not two", v.name, en.name));
                    }
                }
            }
            match v.fields.as_slice() {
                [] => {}
                [(_, ty)] => match typerule_ir::formats::kind(self.m, ty, fmt) {
                    Ok(Kind::Record(_) | Kind::Json) => {}
                    Ok(_) => self.error(en.span, format!("`{}` of `{}` holds a record `from json`, the object read whole, or a `Json`", v.name, en.name)),
                    Err(why) => self.error(en.span, format!("`{}` of `{}`: {why}", v.name, en.name)),
                },
                _ => self.error(en.span, format!("`{}` of `{}` holds one record: the object read whole", v.name, en.name)),
            }
        }
    }

    /// A map or a `Json` is a value of a record, not a field of an entity kept in the database.
    pub(super) fn check_stored_value(&mut self, e: &Entity, f: &Field) {
        if e.kind == EntityKind::Record {
            return;
        }
        // also inside the records it holds, which are kept with it
        fn has<'m>(m: &'m Model, t: &Ty, seen: &mut Vec<&'m str>) -> Option<&'static str> {
            match t {
                Ty::Map(..) => Some("a map"),
                Ty::Path { segments, .. }
                    if segments.len() == 1 && typerule_ir::formats::is_json(m, &segments[0]) =>
                {
                    Some("a `Json`")
                }
                Ty::Path { segments, .. } if segments.len() == 1 => {
                    let r = m
                        .entity(&segments[0])
                        .filter(|r| r.kind == EntityKind::Record)?;
                    if seen.contains(&r.name.as_str()) {
                        return None;
                    }
                    seen.push(&r.name);
                    m.all_fields(r)
                        .iter()
                        .find_map(|x| x.ty.as_ref().and_then(|t| has(m, t, seen)))
                }
                Ty::Optional(i) | Ty::List(i) | Ty::Set(i) => has(m, i, seen),
                _ => None,
            }
        }
        if let Some(what) = f.ty.as_ref().and_then(|t| has(self.m, t, &mut Vec::new())) {
            self.error(f.span, format!("`{}.{}`: {what} is a value of a record (a document read or written), not of an entity: keep the values the app uses in fields of their own", e.name, f.name));
        }
    }
}
