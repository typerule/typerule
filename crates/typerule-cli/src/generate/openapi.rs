//! `typerule connectors generate openapi`: the records of an OpenAPI spec's operations.
//!
//! The selection (`--include`) names operations (their id, a tag, a path prefix), schemas and
//! webhooks; what is generated is those, the request bodies and replies of the operations, and
//! the schemas they use, nothing else. Three files:
//!
//! - `objects.tr`: a record `from json` for each schema used (and the objects inside it), the
//!   `from form` copy of one a form sends, the enums with `--enums closed`;
//! - `operations.tr`: each operation as a comment (method, path, what it sends and gets back)
//!   above the record of its body, `from` the body's encoding, and of a reply written inline;
//! - `webhooks.tr`: the payloads of the webhooks and callbacks, named after them.
//!
//! What a record cannot hold is written as a comment in its place, saying why: a map of keys
//! of the provider's choice (`metadata`), an object without properties, a value of any type.

use super::model::{
    pascal, snake, summary, values_note, variant_ok, wrap, Enum, Field, File, Item, Member, Names,
    Record, Union,
};
use super::spec::Spec;
use super::tree::{self, Node};
use super::{Enums, Generated, Options};
use std::collections::{BTreeSet, HashMap};

const METHODS: &[&str] = &[
    "get", "post", "put", "patch", "delete", "head", "options", "trace",
];

/// What a request body is sent as, by preference.
fn encoding(content: &Node) -> Option<(&'static str, &Node)> {
    let find = |pred: &dyn Fn(&str) -> bool| {
        content
            .entries()
            .iter()
            .find(|(k, _)| pred(k.split(';').next().unwrap_or(k).trim()))
            .map(|(_, v)| v)
    };
    if let Some(v) = find(&is_json) {
        return Some(("json", v));
    }
    if let Some(v) = find(&|k| k == "application/x-www-form-urlencoded") {
        return Some(("form", v));
    }
    find(&|k| k == "multipart/form-data").map(|v| ("multipart", v))
}

fn format_title(fmt: &str) -> &'static str {
    match fmt {
        "json" => "JSON",
        "form" => "a form (`from form`, application/x-www-form-urlencoded)",
        _ => "a multipart form",
    }
}

fn is_json(k: &str) -> bool {
    k == "application/json" || k.ends_with("+json") || k == "*/*" || k == "text/json"
}

#[derive(Clone, Copy, PartialEq)]
enum Dir {
    /// what is sent: a property only read (`readOnly`) is not
    Request,
    /// what comes back or in: a property only written (`writeOnly`) is not
    Reply,
    /// a schema with a name, the same record either way
    Both,
}

/// Where the records made on the way go: the schemas' file, or the section being written.
#[derive(Clone, Copy)]
enum Sink {
    Objects,
    Local,
}

struct Mapped {
    ty: String,
    nullable: bool,
    notes: Vec<String>,
    /// the options of the field after `at`: ` format "text"`, ` key "id"`
    extra: String,
    /// an id or the object (Stripe's expandable fields): the type of the object, read by a
    /// second field beside the id's
    expanded: Option<String>,
}

impl Mapped {
    fn of(ty: &str) -> Mapped {
        Mapped {
            ty: ty.to_string(),
            nullable: false,
            notes: Vec::new(),
            extra: String::new(),
            expanded: None,
        }
    }
    fn with(mut self, extra: &str) -> Mapped {
        self.extra.push_str(extra);
        self
    }
    fn note(mut self, lines: Vec<String>) -> Mapped {
        self.notes.extend(lines);
        self
    }
}

struct Gen<'a> {
    spec: &'a Spec,
    prefix: String,
    enums: Enums,
    names: Names,
    /// the name of each schema that has one, by (document, pointer)
    base: HashMap<(usize, String), String>,
    /// the records and enums made of a named schema, by (document, pointer, format)
    made: HashMap<(usize, String, &'static str), String>,
    objects: Vec<Item>,
    local: Vec<Item>,
    /// the callbacks of the operations taken, generated with the webhooks
    pending: Vec<(String, &'a Node)>,
    /// the objects with a title made so far: (title, format, in a section, the schema, name)
    titled: Vec<(String, &'static str, bool, &'a Node, String)>,
    /// the enums of objects told apart, by (property, values, schemas, in a section)
    unions: HashMap<(String, Vec<String>, Vec<String>, bool), String>,
}

fn types(s: &Node) -> Vec<&str> {
    match s.at("type") {
        Node::Str(t) => vec![t.as_str()],
        Node::Arr(a) => a
            .iter()
            .filter_map(Node::str)
            .filter(|t| *t != "null")
            .collect(),
        _ => Vec::new(),
    }
}

fn nullable(s: &Node) -> bool {
    s.at("nullable").is_true()
        || s.at("type").items().iter().any(|t| t.str() == Some("null"))
        || s.at("enum").items().contains(&Node::Null)
}

/// Stripe's `enum: [""]` beside a type: the empty text that unsets a value.
fn is_unset(s: &Node) -> bool {
    let vals = s.at("enum").items();
    !vals.is_empty() && vals.iter().all(|v| v.str() == Some(""))
}

fn shown(v: &Node) -> String {
    match v {
        Node::Str(s) if s.is_empty() || s.contains([' ', ',']) => format!("{s:?}"),
        other => other.text(),
    }
}

impl<'a> Gen<'a> {
    fn sink(&mut self, s: Sink) -> &mut Vec<Item> {
        match s {
            Sink::Objects => &mut self.objects,
            Sink::Local => &mut self.local,
        }
    }

    /// The name of a named schema: claimed once, before anything else for those of the spec.
    fn base_name(&mut self, d: usize, p: &str) -> Option<String> {
        if let Some(n) = self.base.get(&(d, p.to_string())) {
            return Some(n.clone());
        }
        let n = self.spec.schema_name(d, p)?;
        let name = self.names.claim(&format!("{}{}", self.prefix, pascal(&n)));
        self.base.insert((d, p.to_string()), name.clone());
        Some(name)
    }

    fn record_like(&self, d: usize, s: &Node, depth: usize) -> bool {
        let (d, s) = self.spec.follow(d, s);
        if depth > 32 || s.get("anyOf").is_some() || s.get("oneOf").is_some() {
            return !s.at("properties").entries().is_empty();
        }
        // `properties: {}` and no other keys: an object that is a mark (Stripe's
        // `payment_method_affirm`), a record without fields
        let marker = s.get("properties").is_some()
            && matches!(
                s.get("additionalProperties"),
                None | Some(Node::Bool(false))
            );
        !s.at("properties").entries().is_empty()
            || (marker && depth == 0)
            || s.at("allOf")
                .items()
                .iter()
                .any(|p| self.record_like(d, p, depth + 1))
    }

    /// The properties of an object, those of its `allOf` first, and the required ones.
    fn properties(
        &self,
        d: usize,
        s: &'a Node,
        out: &mut Vec<(String, usize, &'a Node)>,
        required: &mut BTreeSet<String>,
        depth: usize,
    ) {
        let (d, s) = self.spec.follow(d, s);
        if depth > 32 {
            return;
        }
        for part in s.at("allOf").items() {
            self.properties(d, part, out, required, depth + 1);
        }
        for (k, v) in s.at("properties").entries() {
            // a part of an `allOf` that only describes a property again keeps its type
            let typed = [
                "type",
                "$ref",
                "properties",
                "items",
                "enum",
                "const",
                "anyOf",
                "oneOf",
                "allOf",
            ]
            .iter()
            .any(|t| v.get(t).is_some());
            match out.iter().position(|(n, ..)| n == k) {
                Some(i) if typed => out[i] = (k.clone(), d, v),
                Some(_) => {}
                None => out.push((k.clone(), d, v)),
            }
        }
        for r in s.at("required").items() {
            if let Some(r) = r.str() {
                required.insert(r.to_string());
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record(
        &mut self,
        d: usize,
        s: &'a Node,
        name: &str,
        fmt: &'static str,
        sink: Sink,
        dir: Dir,
        doc: Vec<String>,
    ) -> Record {
        let mut props = Vec::new();
        let mut required = BTreeSet::new();
        self.properties(d, s, &mut props, &mut required, 0);
        let mut members = Vec::new();
        let mut used = BTreeSet::new();
        let props_names: Vec<String> = props.iter().map(|(n, ..)| n.clone()).collect();
        for (pname, pd, ps) in props {
            let (_, target) = self.spec.follow(pd, ps);
            if (dir == Dir::Request && target.at("readOnly").is_true())
                || (dir == Dir::Reply && target.at("writeOnly").is_true())
            {
                continue;
            }
            let mut fname = snake(&pname);
            let mut n = 2;
            while used.contains(&fname) {
                fname = format!("{}_{n}", snake(&pname));
                n += 1;
            }
            used.insert(fname.clone());
            let base = format!("{name}{}", pascal(&pname));
            let m = self
                .map(pd, ps, &base, fmt, sink, 0)
                .and_then(|m| allowed(m, fmt))
                .map(|m| money_value(m, &pname, &props_names, fmt));
            match m {
                Ok(m) => {
                    let optional = m.nullable || !required.contains(&pname);
                    let at = (fname != pname).then(|| pname.clone());
                    // the object expanded, beside its id: none when only the id comes
                    let object = m.expanded.clone().map(|ty| {
                        let mut oname = format!("{fname}_object");
                        while used.contains(&oname) {
                            oname.push('_');
                        }
                        used.insert(oname.clone());
                        Field {
                            at: Some(pname.clone()),
                            name: oname,
                            ty: format!("{ty}?"),
                            extra: m.extra.clone(),
                            notes: Vec::new(),
                        }
                    });
                    members.push(Member::Field(Field {
                        at,
                        name: fname,
                        ty: if optional { format!("{}?", m.ty) } else { m.ty },
                        extra: m.extra,
                        notes: m.notes,
                    }));
                    if let Some(o) = object {
                        members.push(Member::Field(o));
                    }
                }
                Err(why) => members.push(Member::Skipped(
                    pname.clone(),
                    why.replace("<prop>", &pname),
                )),
            }
        }
        Record {
            name: name.to_string(),
            format: fmt,
            doc,
            members,
        }
    }

    /// The type of a schema, in a record `from fmt`, or why it is not generated.
    fn map(
        &mut self,
        d: usize,
        s: &'a Node,
        base: &str,
        fmt: &'static str,
        sink: Sink,
        depth: usize,
    ) -> Result<Mapped, String> {
        if depth > 32 {
            return Err("a schema that refers to itself without an object between".into());
        }
        if let Some(r) = s.at("$ref").str() {
            let (td, p) = self.spec.resolve(d, r)?;
            let target = self.spec.node(td, &p);
            let here = nullable(s);
            let mut m = match self.base_name(td, &p) {
                Some(name) => self.named(td, &p, target, &name, fmt, depth)?,
                None => self.map(td, target, base, fmt, sink, depth + 1)?,
            };
            m.nullable |= here;
            return Ok(m);
        }
        let null = nullable(s);
        let with_null = |mut m: Mapped| {
            m.nullable |= null;
            m
        };
        let alts = s.get("anyOf").or(s.get("oneOf"));
        if let Some(alts) = alts.filter(|_| s.at("properties").entries().is_empty()) {
            return self
                .union(d, s, alts.items(), base, fmt, sink, depth)
                .map(with_null);
        }
        let parts = s.at("allOf").items();
        if parts.len() == 1 && s.at("properties").entries().is_empty() {
            return self
                .map(d, &parts[0], base, fmt, sink, depth + 1)
                .map(with_null);
        }
        if let Some(c) = s.get("const") {
            return Ok(with_null(self.enum_of(std::slice::from_ref(c), base, sink)));
        }
        if s.get("enum").is_some() {
            return Ok(with_null(self.enum_of(s.at("enum").items(), base, sink)));
        }
        if self.record_like(d, s, 0) {
            // an object with a title is one record for each shape of it (Stripe writes the
            // same parameters in each operation): named after the title, not the place
            let title = s.at("title").str().filter(|t| !t.is_empty());
            let local = matches!(sink, Sink::Local);
            if let Some(t) = title {
                let same = self.titled.iter().find(|(tt, f, l, n, _)| {
                    tt == t && *f == fmt && *l == local && (std::ptr::eq(*n, s) || **n == *s)
                });
                if let Some((.., name)) = same {
                    return Ok(with_null(Mapped::of(name)));
                }
            }
            let name = match title {
                Some(t) => self.names.claim(&format!("{}{}", self.prefix, pascal(t))),
                None => self.names.claim(base),
            };
            if let Some(t) = title {
                self.titled
                    .push((t.to_string(), fmt, local, s, name.clone()));
            }
            let rec = self.record(d, s, &name, fmt, sink, Dir::Both, Vec::new());
            self.sink(sink).push(Item::Record(rec));
            return Ok(with_null(Mapped::of(&name)));
        }
        let ts = types(s);
        let t = match ts.as_slice() {
            [t] => *t,
            [] if s.get("items").is_some() => "array",
            [] if s.get("properties").is_some() || s.get("additionalProperties").is_some() => {
                "object"
            }
            [] => return json_value(fmt, "a value of any type").map(with_null),
            many if many.iter().all(|t| matches!(*t, "integer" | "number")) => "number",
            many if many.iter().any(|t| matches!(*t, "object" | "array")) => {
                return json_value(
                    fmt,
                    &format!("a value of several types ({})", many.join(", ")),
                )
                .map(with_null)
            }
            many => {
                return Ok(with_null(
                    Mapped::of("Text").note(vec![format!("{}: read as text", many.join(" or "))]),
                ))
            }
        };
        let fmt_of = s.at("format").str().unwrap_or("");
        let m = match t {
            "string" => match fmt_of {
                "date-time" => Mapped::of("DateTime"),
                "date" => Mapped::of("Date"),
                "binary" | "byte" => Mapped::of("File"),
                // a number written as a string (`"10.00"`): exact, read and written so
                "decimal" | "number" | "double" | "float" | "money" => number_text(fmt),
                _ => Mapped::of("Text"),
            },
            "integer" => Mapped::of("Int"),
            "number" => Mapped::of("Decimal"),
            "boolean" => Mapped::of("Bool"),
            "array" => {
                let items = s.get("items").ok_or("a list of values of any type")?;
                let inner = self.map(d, items, base, fmt, sink, depth + 1)?;
                let ty = if inner.nullable {
                    format!("[{}?]", inner.ty)
                } else {
                    format!("[{}]", inner.ty)
                };
                Mapped::of(&ty).note(inner.notes)
            }
            "object" => {
                return match s.get("additionalProperties") {
                    // the keys of the provider's choice (`metadata`): a map of their values
                    Some(v @ Node::Obj(_)) if !v.entries().is_empty() && fmt != "multipart" => {
                        let inner =
                            self.map(d, v, &format!("{base}Value"), fmt, sink, depth + 1)?;
                        let ty = if inner.nullable {
                            format!("{{Text: {}?}}", inner.ty)
                        } else {
                            format!("{{Text: {}}}", inner.ty)
                        };
                        Ok(with_null(Mapped::of(&ty).note(inner.notes)))
                    }
                    Some(Node::Bool(false)) => json_value(fmt, "an object without properties"),
                    _ => json_value(fmt, "an object of the provider's choice"),
                }
                .map(with_null);
            }
            other => return Err(format!("a value of type `{other}`")),
        };
        Ok(with_null(m))
    }

    /// A schema with a name: its record (or enum), made once for each format.
    fn named(
        &mut self,
        d: usize,
        p: &str,
        s: &'a Node,
        name: &str,
        fmt: &'static str,
        depth: usize,
    ) -> Result<Mapped, String> {
        let key = (d, p.to_string(), fmt);
        if let Some(n) = self.made.get(&key) {
            return Ok(Mapped::of(n));
        }
        let closed_enum = self.enums == Enums::Closed
            && s.get("enum").is_some()
            && s.at("enum")
                .items()
                .iter()
                .filter(|v| **v != Node::Null)
                .all(|v| v.str().is_some_and(variant_ok));
        if self.record_like(d, s, 0) {
            let rec_name = match fmt {
                "json" => name.to_string(),
                "form" => self.names.claim(&format!("{name}Form")),
                _ => self.names.claim(&format!("{name}Multipart")),
            };
            self.made.insert(key, rec_name.clone());
            let schema = self.spec.schema_name(d, p).unwrap_or_default(); // fallback: always named here
            let mut doc = vec![schema.clone()];
            let about = summary(
                s.at("description")
                    .str()
                    .or(s.at("title").str())
                    .unwrap_or(""),
                96usize.saturating_sub(schema.len()).max(40),
            );
            if !about.is_empty() {
                doc = vec![format!("{schema}: {about}")];
            }
            let rec = self.record(d, s, &rec_name, fmt, Sink::Objects, Dir::Both, doc);
            self.objects.push(Item::Record(rec));
            return Ok(Mapped::of(&rec_name));
        }
        if closed_enum {
            self.made.insert(key, name.to_string());
            let schema = self.spec.schema_name(d, p).unwrap_or_default(); // fallback: always named here
            return Ok(self.enum_named(s.at("enum").items(), name, vec![schema]));
        }
        let mut m = self.map(d, s, name, fmt, Sink::Objects, depth + 1)?;
        m.nullable |= nullable(s);
        Ok(m)
    }

    fn enum_named(&mut self, vals: &[Node], name: &str, doc: Vec<String>) -> Mapped {
        let mut variants: Vec<String> = Vec::new();
        for v in vals.iter().filter_map(Node::str) {
            if !variants.iter().any(|x| x == v) {
                variants.push(v.to_string());
            }
        }
        self.objects.push(Item::Enum(Enum {
            name: name.to_string(),
            doc,
            variants,
        }));
        let mut m = Mapped::of(name);
        m.nullable = vals.contains(&Node::Null);
        m
    }

    /// An enum: a `Text` with its values in a comment (open), or an enum of TypeRule (closed)
    /// when every value can be the name of a variant.
    fn enum_of(&mut self, vals: &[Node], base: &str, sink: Sink) -> Mapped {
        let present: Vec<&Node> = vals.iter().filter(|v| **v != Node::Null).collect();
        let shown_vals: Vec<String> = present.iter().map(|v| shown(v)).collect();
        if present.iter().all(|v| matches!(v, Node::Num(_))) && !present.is_empty() {
            let ty = if present.iter().all(|v| !v.text().contains('.')) {
                "Int"
            } else {
                "Decimal"
            };
            return Mapped::of(ty).note(values_note("", &shown_vals));
        }
        let names = present.iter().all(|v| v.str().is_some_and(variant_ok));
        if self.enums == Enums::Closed && names && !present.is_empty() {
            let name = self.names.claim(base);
            let mut variants: Vec<String> = Vec::new();
            for v in present.iter().filter_map(|v| v.str()) {
                if !variants.iter().any(|x| x == v) {
                    variants.push(v.to_string());
                }
            }
            self.sink(sink).push(Item::Enum(Enum {
                name: name.clone(),
                doc: Vec::new(),
                variants,
            }));
            return Mapped::of(&name);
        }
        let mut notes = values_note("", &shown_vals);
        if self.enums == Enums::Closed {
            notes.push("(kept as text: not every value can be the name of a variant)".into());
        }
        Mapped::of("Text").note(notes)
    }

    /// `anyOf` / `oneOf`: the id of an expandable object (a text or the object) is the text; of
    /// several objects, the first; of several kinds of value, text.
    #[allow(clippy::too_many_arguments)]
    fn union(
        &mut self,
        d: usize,
        s: &'a Node,
        alts: &'a [Node],
        base: &str,
        fmt: &'static str,
        sink: Sink,
        depth: usize,
    ) -> Result<Mapped, String> {
        let mut null = false;
        let mut kept: Vec<&'a Node> = Vec::new();
        for a in alts {
            let (_, t) = self.spec.follow(d, a);
            if types(t).is_empty() && t.at("type").items().iter().any(|x| x.str() == Some("null"))
                || t.at("type").str() == Some("null")
            {
                null = true;
            } else if !is_unset(t) {
                kept.push(a);
            }
        }
        let label = |g: &Self, a: &Node| {
            let named = a
                .at("$ref")
                .str()
                .and_then(|r| g.spec.resolve(d, r).ok()) // fallback: a reference that does not resolve: labelled by its title
                .and_then(|k| g.base.get(&k).cloned());
            match named {
                Some(n) => n,
                None => {
                    let (_, t) = g.spec.follow(d, a);
                    t.at("title").str().unwrap_or("an object").to_string()
                }
            }
        };
        let with_null = |mut m: Mapped| {
            m.nullable |= null;
            m
        };
        match kept.as_slice() {
            [] => Err("a union of no type".into()),
            [one] => self.map(d, one, base, fmt, sink, depth + 1).map(with_null),
            _ => {
                let objects: Vec<&&Node> = kept
                    .iter()
                    .filter(|a| {
                        let (ad, t) = self.spec.follow(d, a);
                        self.record_like(ad, t, 0)
                    })
                    .collect();
                // an object or a list of the provider's choice beside the others: no type of a
                // record reads all of them (Mollie's metadata: a text, an object or a list)
                let free = kept.iter().any(|a| {
                    let (ad, t) = self.spec.follow(d, a);
                    !self.record_like(ad, t, 0) && types(t) == ["object"]
                });
                if free {
                    return json_value(
                        fmt,
                        "a value of several shapes, an object of the provider's choice among them",
                    )
                    .map(with_null);
                }
                let text = kept.iter().any(|a| {
                    let (_, t) = self.spec.follow(d, a);
                    types(t) == ["string"]
                });
                let disc = s
                    .at("discriminator")
                    .at("propertyName")
                    .str()
                    .map(|p| format!(" (by `{p}`)"))
                    .unwrap_or_default(); // fallback: no discriminator: nothing to add
                let names: Vec<String> = objects.iter().map(|a| label(self, a)).collect();
                if text && !objects.is_empty() {
                    // an id, or the object with that id: both read, the id from either
                    let with_id = objects.iter().all(|a| {
                        let (ad, t) = self.spec.follow(d, a);
                        let mut props = Vec::new();
                        self.properties(ad, t, &mut props, &mut BTreeSet::new(), 0);
                        props.iter().any(|(n, ..)| n == "id")
                    });
                    let expandable = s.get("x-expansionResources").is_some() || with_id;
                    let note = if expandable {
                        format!("expandable: the id; expanded, a {}", names.join(" or a "))
                    } else {
                        format!("a text or an object ({}): the text", names.join(", "))
                    };
                    let mut m = Mapped::of("Text").note(vec![note]);
                    m.nullable = null;
                    if fmt == "json" && with_id {
                        let alts: Vec<&'a Node> = objects.iter().map(|a| **a).collect();
                        let object =
                            self.objects_of(d, &alts, &format!("{base}Object"), sink, depth)?;
                        m = m.with(" key \"id\"");
                        m.expanded = Some(object);
                    }
                    return Ok(m);
                }
                // told apart by a property (`discriminator`, or a value each fixes): an enum
                if fmt == "json" && objects.len() > 1 {
                    let alts: Vec<&'a Node> = objects.iter().map(|a| **a).collect();
                    if let Some(name) = self.tagged(d, s, &alts, base, sink, depth)? {
                        return Ok(with_null(Mapped::of(&name)));
                    }
                }
                if let Some(first) = objects.first() {
                    let m = self.map(d, first, base, fmt, sink, depth + 1)?;
                    let note = if names.len() > 1 {
                        vec![format!(
                            "one of {}{disc}: read as {}",
                            names.join(", "),
                            names[0]
                        )]
                    } else {
                        vec![format!("an object or a value: read as {}", names[0])]
                    };
                    return Ok(with_null(m.note(note)));
                }
                let mut tys = Vec::new();
                for a in &kept {
                    let m = self.map(d, a, base, fmt, sink, depth + 1)?;
                    if !tys.contains(&m.ty) {
                        tys.push(m.ty);
                    }
                }
                Ok(with_null(match tys.as_slice() {
                    [one] => Mapped::of(one),
                    _ => {
                        Mapped::of("Text").note(vec![format!("{}: kept as text", tys.join(" or "))])
                    }
                }))
            }
        }
    }
}

/// A value of any shape: a `Json` in JSON; in a form or a multipart form, not generated.
fn json_value(fmt: &str, what: &str) -> Result<Mapped, String> {
    if fmt == "json" {
        Ok(Mapped::of("Json").note(vec![format!("{what}: as it comes")]))
    } else {
        Err(format!("{what}, which {} cannot hold", format_title(fmt)))
    }
}

/// A number the API writes as a string: in JSON a `Decimal` written so, in a form a
/// `Decimal` (every value of a form is text).
fn number_text(fmt: &str) -> Mapped {
    let m = Mapped::of("Decimal");
    if fmt == "json" {
        m.with(" format \"text\"")
    } else {
        m
    }
}

/// Mollie's amounts, `{"currency": "EUR", "value": "10.00"}`: the value beside a currency, a
/// string, is a `Decimal` written as text.
fn money_value(m: Mapped, prop: &str, props: &[String], fmt: &str) -> Mapped {
    if prop == "value"
        && m.ty == "Text"
        && m.extra.is_empty()
        && props.iter().any(|p| p == "currency")
    {
        let mut n = number_text(fmt);
        n.nullable = m.nullable;
        return n;
    }
    m
}

impl<'a> Gen<'a> {
    /// The property that tells objects apart, and its value in each: the spec's
    /// `discriminator` (its `mapping`, else the schemas' names), or a property every one of
    /// them fixes to a value of its own (Stripe's `object`).
    fn discriminator(
        &self,
        d: usize,
        s: &Node,
        alts: &[&'a Node],
    ) -> Option<(String, Vec<String>)> {
        let fixed = |a: &Node, prop: &str| -> Option<String> {
            let (ad, t) = self.spec.follow(d, a);
            let mut props = Vec::new();
            self.properties(ad, t, &mut props, &mut BTreeSet::new(), 0);
            let (_, pd, ps) = props.into_iter().find(|(n, ..)| n == prop)?;
            let (_, p) = self.spec.follow(pd, ps);
            let vals: Vec<&Node> = p
                .get("const")
                .into_iter()
                .chain(p.at("enum").items())
                .collect();
            match vals.as_slice() {
                [v] => v.str().map(str::to_string),
                _ => None,
            }
        };
        let distinct = |vals: &[String]| {
            let set: BTreeSet<&String> = vals.iter().collect();
            set.len() == vals.len()
        };
        if let Some(prop) = s.at("discriminator").at("propertyName").str() {
            let mapping = s.at("discriminator").at("mapping");
            let vals: Option<Vec<String>> = alts
                .iter()
                .map(|a| {
                    let r = a.at("$ref").str();
                    mapping
                        .entries()
                        .iter()
                        .find(|(_, v)| v.str().is_some() && v.str() == r)
                        .map(|(k, _)| k.clone())
                        .or_else(|| fixed(a, prop))
                        .or_else(|| r.map(|r| r.rsplit('/').next().unwrap_or(r).to_string()))
                })
                .collect();
            return vals.filter(|v| distinct(v)).map(|v| (prop.to_string(), v));
        }
        for prop in ["object", "type", "kind", "__typename"] {
            let vals: Option<Vec<String>> = alts.iter().map(|a| fixed(a, prop)).collect();
            if let Some(v) = vals.filter(|v| distinct(v)) {
                return Some((prop.to_string(), v));
            }
        }
        None
    }

    /// One of several objects told apart by a property: an enum `from json by "…"` of their
    /// records, and a last variant for the others; None when nothing tells them apart.
    fn tagged(
        &mut self,
        d: usize,
        s: &'a Node,
        alts: &[&'a Node],
        base: &str,
        sink: Sink,
        depth: usize,
    ) -> Result<Option<String>, String> {
        let Some((by, values)) = self.discriminator(d, s, alts) else {
            return Ok(None);
        };
        // the same schemas told apart the same way, in another place: the same enum
        let refs: Option<Vec<String>> = alts
            .iter()
            .map(|a| a.at("$ref").str().map(str::to_string))
            .collect();
        let key = refs.map(|r| (by.clone(), values.clone(), r, matches!(sink, Sink::Local)));
        if let Some(n) = key.as_ref().and_then(|k| self.unions.get(k)) {
            return Ok(Some(n.clone()));
        }
        let name = self.names.claim(base);
        if let Some(k) = key {
            self.unions.insert(k, name.clone());
        }
        let mut variants = Vec::new();
        for (a, v) in alts.iter().zip(&values) {
            let m = self.map(
                d,
                a,
                &format!("{name}{}", pascal(v)),
                "json",
                sink,
                depth + 1,
            )?;
            let vname = self.names.claim(&format!("{name}{}", pascal(v)));
            variants.push((vname, m.ty, Some(v.clone())));
        }
        let other = self.names.claim(&format!("{name}Other"));
        variants.push((other, "Json".to_string(), None));
        let doc = vec![format!(
            "one of {} objects, told apart by `{by}`",
            values.len()
        )];
        self.sink(sink).push(Item::Union(Union {
            name: name.clone(),
            doc,
            by,
            variants,
        }));
        Ok(Some(name))
    }

    /// The type of the object of an expandable field: its record; of one of several, the enum
    /// of them when something tells them apart, else the first.
    fn objects_of(
        &mut self,
        d: usize,
        alts: &[&'a Node],
        base: &str,
        sink: Sink,
        depth: usize,
    ) -> Result<String, String> {
        if alts.len() > 1 {
            if let Some(name) = self.tagged(d, &tree::NULL, alts, base, sink, depth)? {
                return Ok(name);
            }
        }
        Ok(self.map(d, alts[0], base, "json", sink, depth + 1)?.ty)
    }
}

/// What a format cannot hold: a file in a form; a record or a list of values in a multipart form.
fn allowed(m: Mapped, fmt: &str) -> Result<Mapped, String> {
    let inner = m.ty.trim_start_matches('[').trim_end_matches(['?', ']']);
    let is_file = inner == "File";
    let is_list = m.ty.starts_with('[');
    let is_value = matches!(
        inner,
        "Text" | "Int" | "Decimal" | "Bool" | "Date" | "DateTime" | "File"
    );
    match fmt {
        "form" if is_file => Err("a file, which a form cannot hold (send it as multipart)".into()),
        "multipart" if is_list && !is_file => {
            Err("a list, which a part of a multipart form cannot hold".into())
        }
        "multipart" if !is_value => {
            Err("an object, which a part of a multipart form cannot hold".into())
        }
        _ => Ok(m),
    }
}

/// The operations of the spec, in its order: (path, method, path item, operation).
fn operations(root: &Node) -> Vec<(&str, &str, &Node, &Node)> {
    let mut out = Vec::new();
    for (path, item) in root.at("paths").entries() {
        for m in METHODS {
            if let Some(op) = item.get(m) {
                out.push((path.as_str(), *m, item, op));
            }
        }
    }
    out
}

fn op_id(path: &str, method: &str, op: &Node) -> String {
    match op.at("operationId").str() {
        Some(id) => id.to_string(),
        None => format!(
            "{}{}",
            pascal(method),
            pascal(&path.replace(['{', '}'], ""))
        ),
    }
}

fn selected(sel: &str, path: &str, op: &Node, id: &str) -> bool {
    sel == id
        || op.at("tags").items().iter().any(|t| t.str() == Some(sel))
        || (sel.starts_with('/')
            && (path == sel
                || path
                    .strip_prefix(sel.trim_end_matches('/'))
                    .is_some_and(|rest| rest.starts_with('/'))))
}

/// The first answer of the codes that match, with JSON: its schema.
fn answer<'n>(g: &Gen<'n>, op: &'n Node, ok: bool) -> Option<(String, &'n Node)> {
    let mut codes: Vec<&(String, Node)> = op
        .at("responses")
        .entries()
        .iter()
        .filter(|(c, _)| {
            if ok {
                c.starts_with('2')
            } else {
                c == "default" || c.starts_with('4')
            }
        })
        .collect();
    codes.sort_by_key(|(c, _)| {
        if c == "default" {
            "9".to_string()
        } else {
            c.clone()
        }
    });
    codes.into_iter().find_map(|(c, r)| {
        let (_, r) = g.spec.follow(0, r);
        let schema = r
            .at("content")
            .entries()
            .iter()
            .find(|(k, _)| is_json(k.split(';').next().unwrap_or(k).trim()))
            .and_then(|(_, v)| v.get("schema"))?;
        Some((c.clone(), schema))
    })
}

impl<'a> Gen<'a> {
    /// The type of a body or an answer: the record of a named schema, else a record of its own
    /// (named `name`) in the section.
    fn top(
        &mut self,
        s: &'a Node,
        name: &str,
        fmt: &'static str,
        dir: Dir,
        doc: Vec<String>,
    ) -> Result<String, String> {
        let (d, t) = self.spec.follow(0, s);
        let named = s
            .at("$ref")
            .str()
            .and_then(|r| self.spec.resolve(0, r).ok()); // fallback: a reference that does not resolve is not a named schema, and fails below
        if fmt == "json" {
            if let Some((nd, p)) = &named {
                if self.spec.schema_name(*nd, p).is_some() {
                    let m = self.map(0, s, name, fmt, Sink::Objects, 0)?;
                    return Ok(m.ty);
                }
            }
        }
        if self.record_like(d, t, 0) {
            let name = self.names.claim(name);
            let rec = self.record(d, t, &name, fmt, Sink::Local, dir, doc);
            self.local.push(Item::Record(rec));
            return Ok(name);
        }
        let m = self.map(d, t, name, fmt, Sink::Local, 0)?;
        Ok(m.ty)
    }

    /// An object of no properties (and no other keys).
    fn no_properties(&self, s: &Node) -> bool {
        let (d, t) = self.spec.follow(0, s);
        let mut props = Vec::new();
        self.properties(d, t, &mut props, &mut BTreeSet::new(), 0);
        props.is_empty()
            && t.get("anyOf").is_none()
            && t.get("oneOf").is_none()
            && matches!(
                t.get("additionalProperties"),
                None | Some(Node::Bool(false))
            )
            && types(t) == ["object"]
    }

    fn params(&self, item: &Node, op: &Node, place: &str) -> Vec<String> {
        item.at("parameters")
            .items()
            .iter()
            .chain(op.at("parameters").items())
            .map(|p| self.spec.follow(0, p).1)
            .filter(|p| p.at("in").str() == Some(place))
            .map(|p| p.at("name").text())
            .collect()
    }

    /// The section of an operation: its comment, the record of its body and of its replies.
    fn operation(&mut self, path: &str, method: &str, item: &'a Node, op: &'a Node) -> Vec<Item> {
        let id = op_id(path, method, op);
        let base = format!("{}{}", self.prefix, pascal(&id));
        let mut lines = vec![format!("{} {path} ({id})", method.to_uppercase())];
        if let Some(s) = op.at("summary").str().filter(|s| !s.is_empty()) {
            lines[0].push_str(&format!(": {}", summary(s, 96)));
        }
        for place in ["path", "query"] {
            let ps = self.params(item, op, place);
            if !ps.is_empty() {
                lines.extend(wrap(&format!("{place}:"), &ps, 96));
            }
        }
        let (_, body) = self.spec.follow(0, op.at("requestBody"));
        let mut body_record = None;
        if let Some(content) = body.get("content") {
            match encoding(content) {
                Some((fmt, media)) => match media.get("schema") {
                    // a GET's body of no parameters (Stripe writes one): nothing to send
                    Some(s) if self.no_properties(s) => {}
                    Some(s) => {
                        match self.top(s, &format!("{base}Body"), fmt, Dir::Request, Vec::new()) {
                            Ok(ty) => {
                                lines.push(format!("body: {ty}, sent as {}", format_title(fmt)));
                                body_record = Some(ty);
                            }
                            // a GET's body of no parameters (Stripe writes one): nothing to send
                            Err(why) if why == "an object without properties" => {}
                            Err(why) => lines.push(format!("body: not generated, {why}")),
                        }
                    }
                    None => lines.push("body: without a schema".into()),
                },
                None => {
                    let kinds: Vec<String> =
                        content.entries().iter().map(|(k, _)| k.clone()).collect();
                    lines.push(format!("body: {}, not generated", kinds.join(", ")));
                }
            }
        }
        let mut answers = Vec::new();
        let mut reply_record = None;
        for (ok, suffix) in [(true, "Reply"), (false, "Error")] {
            if let Some((code, s)) = answer(self, op, ok) {
                match self.top(
                    s,
                    &format!("{base}{suffix}"),
                    "json",
                    Dir::Reply,
                    Vec::new(),
                ) {
                    Ok(ty) => {
                        answers.push(format!(
                            "{} {ty} ({code})",
                            if ok { "reply" } else { "else" }
                        ));
                        if ok {
                            reply_record = Some(ty);
                        }
                    }
                    Err(why) => answers.push(format!(
                        "{} ({code}): not generated, {why}",
                        if ok { "reply" } else { "else" }
                    )),
                }
            }
        }
        if !answers.is_empty() {
            lines.push(answers.join("; "));
        }
        let callbacks: Vec<(String, &'a Node)> = op
            .at("callbacks")
            .entries()
            .iter()
            .flat_map(|(name, cb)| {
                let (_, cb) = self.spec.follow(0, cb);
                let label = format!("{id} {name}");
                cb.entries().iter().map(move |(_, it)| (label.clone(), it))
            })
            .collect();
        let mut local = std::mem::take(&mut self.local);
        local.sort_by(|a, b| a.name().cmp(&b.name()));
        let mut out = Vec::new();
        // the comment is the documentation of the body's record, else of the reply's
        let first = local
            .iter()
            .position(|i| i.name() == body_record.as_deref())
            .or_else(|| {
                local
                    .iter()
                    .position(|i| i.name() == reply_record.as_deref())
            });
        match first {
            Some(i) => {
                if let Item::Record(r) = &mut local[i] {
                    r.doc = lines;
                }
                let first = local.remove(i);
                out.push(first);
            }
            None => out.push(Item::Comment(lines)),
        }
        out.extend(local);
        for (name, it) in callbacks {
            self.pending.push((name, it));
        }
        out
    }
}

impl<'a> Gen<'a> {
    /// The section of a webhook or a callback: the record of what it sends, named after it.
    fn webhook(&mut self, name: &str, item: &'a Node) -> Vec<Item> {
        let mut out = Vec::new();
        for m in METHODS {
            let Some(op) = item.get(m) else { continue };
            let mut lines = vec![format!("{name} ({})", m.to_uppercase())];
            if let Some(s) = op.at("summary").str().or(op.at("description").str()) {
                lines[0].push_str(&format!(": {}", summary(s, 96)));
            }
            let rec_name = format!("{}{}", self.prefix, pascal(name));
            let (_, body) = self.spec.follow(0, op.at("requestBody"));
            let schema = body
                .get("content")
                .and_then(encoding)
                .and_then(|(_, media)| media.get("schema"));
            let mut payload = None;
            match schema {
                Some(s) => {
                    let (d, t) = self.spec.follow(0, s);
                    if self.record_like(d, t, 0) {
                        let n = self.names.claim(&rec_name);
                        if let Some(r) = s.at("$ref").str() {
                            lines.push(format!(
                                "the payload: {}",
                                r.rsplit('/').next().unwrap_or(r)
                            ));
                        }
                        let rec =
                            self.record(d, t, &n, "json", Sink::Local, Dir::Reply, Vec::new());
                        self.local.push(Item::Record(rec));
                        payload = Some(n);
                    } else {
                        match self.map(d, t, &rec_name, "json", Sink::Local, 0) {
                            Ok(m) => lines.push(format!("the payload: {}", m.ty)),
                            Err(why) => lines.push(format!("the payload: not generated, {why}")),
                        }
                    }
                }
                None => lines
                    .push("the payload: not JSON, a form or a multipart form with a schema".into()),
            }
            let mut local = std::mem::take(&mut self.local);
            local.sort_by(|a, b| a.name().cmp(&b.name()));
            match local.iter().position(|i| i.name() == payload.as_deref()) {
                Some(i) => {
                    if let Item::Record(r) = &mut local[i] {
                        r.doc = lines;
                    }
                    let first = local.remove(i);
                    out.push(first);
                }
                None => out.push(Item::Comment(lines)),
            }
            out.extend(local);
        }
        out
    }
}

fn escape(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

pub fn generate(o: &Options) -> Result<Generated, String> {
    let source = o
        .source
        .as_deref()
        .ok_or("which spec: a file or an https:// address")?;
    if o.include.is_empty() {
        return Err("--include: the operations (ids, tags, path prefixes), schemas or webhooks to generate; nothing else is".into());
    }
    let spec = Spec::load(source)?;
    let root = spec.root();
    let mut g = Gen {
        spec: &spec,
        prefix: o.prefix.clone(),
        enums: o.enums,
        names: Names::default(),
        base: HashMap::new(),
        made: HashMap::new(),
        objects: Vec::new(),
        local: Vec::new(),
        pending: Vec::new(),
        titled: Vec::new(),
        unions: HashMap::new(),
    };
    // the names of the spec's schemas first, in its order: they do not change with --include
    for (k, _) in root.at("components").at("schemas").entries() {
        g.base_name(0, &format!("/components/schemas/{}", escape(k)));
    }
    let mut used: BTreeSet<&str> = BTreeSet::new();
    let mut ops = Vec::new();
    for (path, method, item, op) in operations(root) {
        let id = op_id(path, method, op);
        let hits: Vec<&str> = o
            .include
            .iter()
            .filter(|s| selected(s, path, op, &id))
            .map(String::as_str)
            .collect();
        if !hits.is_empty() {
            used.extend(hits);
            ops.extend(g.operation(path, method, item, op));
        }
    }
    let schemas = root.at("components").at("schemas");
    for sel in &o.include {
        if let Some(s) = schemas.get(sel) {
            used.insert(sel);
            let p = format!("/components/schemas/{}", escape(sel));
            let name = g.base_name(0, &p).unwrap_or_default(); // fallback: a schema of the spec has a name
            if let Err(e) = g.named(0, &p, s, &name, "json", 0) {
                return Err(format!("--include {sel}: {e}"));
            }
        }
    }
    let mut hooks = Vec::new();
    for (name, item) in root.at("webhooks").entries() {
        let by_op = METHODS.iter().filter_map(|m| item.get(m)).any(|op| {
            o.include.iter().any(|s| {
                op.at("operationId").str() == Some(s)
                    || op.at("tags").items().iter().any(|t| t.str() == Some(s))
            })
        });
        if o.include.iter().any(|s| s == name) || by_op {
            used.extend(o.include.iter().filter(|s| *s == name).map(String::as_str));
            for op in METHODS.iter().filter_map(|m| item.get(m)) {
                used.extend(
                    o.include
                        .iter()
                        .filter(|s| {
                            op.at("operationId").str() == Some(s)
                                || op.at("tags").items().iter().any(|t| t.str() == Some(s))
                        })
                        .map(String::as_str),
                );
            }
            hooks.extend(g.webhook(name, item));
        }
    }
    for (name, item) in std::mem::take(&mut g.pending) {
        hooks.extend(g.webhook(&name, item));
    }
    let unknown: Vec<&str> = o
        .include
        .iter()
        .map(String::as_str)
        .filter(|s| !used.contains(s))
        .collect();
    if !unknown.is_empty() {
        return Err(format!(
            "--include {}: no operation (id, tag or path), schema or webhook of the spec is called so",
            unknown.join(", ")
        ));
    }
    let mut objects = std::mem::take(&mut g.objects);
    objects.sort_by(|a, b| a.name().cmp(&b.name()));
    let info = root.at("info");
    let origin = vec![format!(
        "From {source} (sha256:{}): {}, API version {} (info.version).",
        spec.sha,
        info.at("title").str().unwrap_or("the API"),
        info.at("version").text()
    )];
    let files = vec![
        File {
            name: "objects".into(),
            doc: vec!["The schemas the operations below send and get back, and the objects inside them.".into()],
            items: objects,
        },
        File {
            name: "operations".into(),
            doc: vec![
                "Each operation: its method and path, the record of its body and what it answers. The outbound".into(),
                "is written by hand: `post(path, body)` with `reply T` (and `else E`).".into(),
            ],
            items: ops,
        },
        File {
            name: "webhooks".into(),
            doc: vec!["What the provider sends: the payload of each webhook and callback, named after it.".into()],
            items: hooks,
        },
    ];
    Ok(Generated { files, origin })
}
