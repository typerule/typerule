//! `typerule connectors generate graphql`: for each operation of the connector's operations file,
//! the text it sends, the record of its variables (sent as JSON) and the records of its answer
//! (read at `data`), with the exact shape of its selection: fragments merged, a field of
//! another type of a union or an interface optional, `@include` / `@skip` optional.
//!
//! The schema is an introspection result (`{"data": {"__schema": …}}`) or SDL; only the types
//! the operations use are read into records. Two files: `types.tr` (the input objects of the
//! variables, and the enums with `--enums closed`) and `operations.tr`.

use super::gql::{self, Kind, Sel, TypeDef, TypeRef};
use super::model::{
    pascal, snake, values_note, variant_ok, Enum, Field, File, Func, Item, Member, Names, Record,
    Union,
};
use super::tree::{self, Node};
use super::{Enums, Generated, Options};
use std::collections::{BTreeSet, HashMap};

struct Schema {
    types: HashMap<String, TypeDef>,
    query: String,
    mutation: String,
}

fn type_ref(n: &Node) -> Result<TypeRef, String> {
    match n.at("kind").str() {
        Some("NON_NULL") => Ok(TypeRef::NonNull(Box::new(type_ref(n.at("ofType"))?))),
        Some("LIST") => Ok(TypeRef::List(Box::new(type_ref(n.at("ofType"))?))),
        Some(_) => Ok(TypeRef::Named(n.at("name").text())),
        None => Err("a type of the introspection without its kind".into()),
    }
}

fn kind_of(k: &str) -> Kind {
    match k {
        "OBJECT" => Kind::Object,
        "INTERFACE" => Kind::Interface,
        "UNION" => Kind::Union,
        "ENUM" => Kind::Enum,
        "INPUT_OBJECT" => Kind::Input,
        _ => Kind::Scalar,
    }
}

/// The schema from an introspection result or from SDL.
fn schema(text: &str, what: &str) -> Result<Schema, String> {
    let t = text.trim_start_matches('\u{feff}').trim_start();
    let builtin = ["String", "Int", "Float", "Boolean", "ID"];
    let mut s = Schema {
        types: HashMap::new(),
        query: "Query".into(),
        mutation: "Mutation".into(),
    };
    if t.starts_with('{') {
        let doc = tree::parse(t, what)?;
        let root = doc.get("data").unwrap_or(&doc).at("__schema");
        if root.get("types").is_none() {
            return Err(format!(
                "{what}: no `__schema.types`: not an introspection result"
            ));
        }
        if let Some(q) = root.at("queryType").at("name").str() {
            s.query = q.to_string();
        }
        if let Some(m) = root.at("mutationType").at("name").str() {
            s.mutation = m.to_string();
        }
        for ty in root.at("types").items() {
            let mut fields = Vec::new();
            for f in ty
                .at("fields")
                .items()
                .iter()
                .chain(ty.at("inputFields").items())
            {
                let has_default = !matches!(f.at("defaultValue"), Node::Null);
                fields.push((f.at("name").text(), type_ref(f.at("type"))?, has_default));
            }
            let name = ty.at("name").text();
            s.types.insert(
                name.clone(),
                TypeDef {
                    kind: kind_of(ty.at("kind").str().unwrap_or("")),
                    name,
                    fields,
                    values: ty
                        .at("enumValues")
                        .items()
                        .iter()
                        .map(|v| v.at("name").text())
                        .collect(),
                },
            );
        }
    } else {
        let sdl = gql::sdl(text).map_err(|e| format!("{what}: {e}"))?;
        if let Some(q) = sdl.query {
            s.query = q;
        }
        if let Some(m) = sdl.mutation {
            s.mutation = m;
        }
        for t in sdl.types {
            s.types.insert(t.name.clone(), t);
        }
    }
    for b in builtin {
        s.types.entry(b.to_string()).or_insert(TypeDef {
            kind: Kind::Scalar,
            name: b.to_string(),
            fields: Vec::new(),
            values: Vec::new(),
        });
    }
    Ok(s)
}

/// A scalar of GraphQL as a type of TypeRule, by its name: JSON, a value of any shape, is a
/// `Json`.
fn scalar(name: &str) -> &'static str {
    match name {
        "Int" | "UnsignedInt64" | "BigInt" | "Long" | "Int64" => "Int",
        "Float" | "Money" | "Decimal" | "BigDecimal" => "Decimal",
        "Boolean" => "Bool",
        "Date" => "Date",
        "JSON" | "JSONObject" | "Json" => "Json",
        n if n.contains("DateTime") || n == "Timestamp" => "DateTime",
        _ => "Text",
    }
}

/// A field of a selection with everything that selects it merged: its type, whether it may be
/// missing, and the selections under it.
struct Picked {
    key: String,
    name: String,
    ty: TypeRef,
    optional: bool,
    sels: Vec<Sel>,
}

struct Gen<'a> {
    schema: &'a Schema,
    frags: HashMap<String, &'a gql::Fragment>,
    prefix: String,
    enums: Enums,
    names: Names,
    /// input objects and enums made, by the name in the schema
    made: HashMap<String, String>,
    types: Vec<Item>,
    local: Vec<Item>,
    /// the records of the fragments, shared by the operations: by the fragment's name
    frag_made: HashMap<String, String>,
    shared: Vec<Item>,
    /// the options of the field the last leaf is (` format "text"`): taken by the record
    extra: String,
}

impl<'a> Gen<'a> {
    fn fields_of(&self, ty: &str) -> &'a [(String, TypeRef, bool)] {
        self.schema
            .types
            .get(ty)
            .map(|t| t.fields.as_slice())
            .unwrap_or(&[])
    }

    /// The fields a selection set picks on `on`, in order, fragments flattened.
    fn pick(
        &self,
        on: &str,
        sels: &[Sel],
        optional: bool,
        out: &mut Vec<Picked>,
        depth: usize,
    ) -> Result<(), String> {
        if depth > 64 {
            return Err("fragments that spread each other".into());
        }
        for s in sels {
            match s {
                Sel::Field {
                    alias,
                    name,
                    conditional,
                    sels,
                } => {
                    let key = alias.clone().unwrap_or(name.clone());
                    let ty = if name == "__typename" {
                        TypeRef::NonNull(Box::new(TypeRef::Named("String".into())))
                    } else {
                        let f = self.fields_of(on).iter().find(|(n, ..)| n == name);
                        match f {
                            Some((_, t, _)) => t.clone(),
                            None => return Err(format!("`{on}` has no field `{name}`")),
                        }
                    };
                    let opt = optional || *conditional;
                    match out.iter_mut().find(|p| p.key == key) {
                        Some(p) => {
                            p.optional &= opt;
                            p.sels.extend(sels.iter().cloned());
                        }
                        None => out.push(Picked {
                            key,
                            name: name.clone(),
                            ty,
                            optional: opt,
                            sels: sels.clone(),
                        }),
                    }
                }
                Sel::Spread { name, conditional } => {
                    let f = self
                        .frags
                        .get(name)
                        .ok_or(format!("no fragment `{name}`"))?;
                    let other = f.on != on;
                    let target = if other { f.on.as_str() } else { on };
                    self.pick(
                        target,
                        &f.sels,
                        optional || *conditional || other,
                        out,
                        depth + 1,
                    )?;
                }
                Sel::Inline {
                    on: cond,
                    conditional,
                    sels,
                } => {
                    let target = cond.as_deref().unwrap_or(on);
                    let other = target != on;
                    self.pick(
                        target,
                        sels,
                        optional || *conditional || other,
                        out,
                        depth + 1,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// The record of what a selection set picks on `on`, named `name`.
    fn selection(
        &mut self,
        on: &str,
        sels: &[Sel],
        name: &str,
        doc: Vec<String>,
    ) -> Result<String, String> {
        let mut picked = Vec::new();
        self.pick(on, sels, false, &mut picked, 0)?;
        let name = if doc.first().is_some_and(|d| d.starts_with("fragment ")) {
            name.to_string()
        } else {
            self.names.claim(name)
        };
        let mut members = Vec::new();
        let mut used = BTreeSet::new();
        for p in picked {
            let mut fname = snake(&p.key);
            let mut n = 2;
            while used.contains(&fname) {
                fname = format!("{}_{n}", snake(&p.key));
                n += 1;
            }
            used.insert(fname.clone());
            let base = format!("{name}{}", pascal(&p.key));
            match self.output(&p.ty, &p.sels, &base, &p.name)? {
                Ok((ty, required, notes)) => {
                    let opt = p.optional || !required;
                    members.push(Member::Field(Field {
                        at: (fname != p.key).then(|| p.key.clone()),
                        name: fname,
                        ty: if opt { format!("{ty}?") } else { ty },
                        extra: std::mem::take(&mut self.extra),
                        notes,
                    }));
                }
                Err(why) => members.push(Member::Skipped(p.key.clone(), why)),
            }
        }
        self.local.push(Item::Record(Record {
            name: name.clone(),
            format: "json",
            doc,
            members,
        }));
        Ok(name)
    }

    /// The type of a field of an answer: (type, required, notes), or why it is not generated.
    #[allow(clippy::type_complexity)]
    fn output(
        &mut self,
        t: &TypeRef,
        sels: &[Sel],
        base: &str,
        field: &str,
    ) -> Result<Result<(String, bool, Vec<String>), String>, String> {
        Ok(match t {
            TypeRef::NonNull(inner) => self
                .output(inner, sels, base, field)?
                .map(|(ty, _, n)| (ty, true, n)),
            TypeRef::List(inner) => self.output(inner, sels, base, field)?.map(|(ty, req, n)| {
                (
                    if req {
                        format!("[{ty}]")
                    } else {
                        format!("[{ty}?]")
                    },
                    false,
                    n,
                )
            }),
            TypeRef::Named(n) => {
                let def = self
                    .schema
                    .types
                    .get(n)
                    .ok_or(format!("the type `{n}` is not in the schema"))?;
                match def.kind {
                    Kind::Object | Kind::Interface | Kind::Union => {
                        if sels.is_empty() {
                            return Err(format!("`{field}` is a `{n}`: select its fields"));
                        }
                        if let [Sel::Spread {
                            name: f,
                            conditional: false,
                        }] = sels
                        {
                            if self.frags.get(f).is_some_and(|fr| fr.on == *n) {
                                return Ok(Ok((self.fragment(f)?, false, Vec::new())));
                            }
                        }
                        // a union or an interface whose `__typename` is asked: one record of
                        // each type it may be, told apart by it
                        if def.kind != Kind::Object {
                            if let Some(name) = self.typed_union(n, sels, base)? {
                                return Ok(Ok((name, false, Vec::new())));
                            }
                        }
                        let name = self.selection(n, sels, base, Vec::new())?;
                        Ok((name, false, Vec::new()))
                    }
                    _ => self.leaf(n, false),
                }
            }
        })
    }

    /// The types a selection on a union or an interface names in its conditions (`... on
    /// Order`, a fragment on it), in order.
    fn conditions(&self, sels: &[Sel], out: &mut Vec<String>) {
        for s in sels {
            let on = match s {
                Sel::Inline { on: Some(t), .. } => Some(t.clone()),
                Sel::Spread { name, .. } => self.frags.get(name).map(|f| f.on.clone()),
                _ => None,
            };
            if let Some(t) = on {
                let concrete = self
                    .schema
                    .types
                    .get(&t)
                    .is_some_and(|d| d.kind == Kind::Object);
                if concrete && !out.contains(&t) {
                    out.push(t);
                }
            }
        }
    }

    /// An enum `from json by "__typename"` of the records of the types a selection names, and a
    /// last variant for the others; None without `__typename` or such conditions.
    fn typed_union(
        &mut self,
        on: &str,
        sels: &[Sel],
        base: &str,
    ) -> Result<Option<String>, String> {
        let asks = sels
            .iter()
            .any(|s| matches!(s, Sel::Field { name, alias: None, .. } if name == "__typename"));
        let mut types = Vec::new();
        self.conditions(sels, &mut types);
        if !asks || types.is_empty() {
            return Ok(None);
        }
        let name = self.names.claim(base);
        let mut variants = Vec::new();
        for t in &types {
            // what is asked of every type, and what is asked of this one
            let mine: Vec<Sel> = sels
                .iter()
                .filter(|s| match s {
                    Sel::Inline { on: Some(x), .. } => x == t || x == on,
                    Sel::Spread { name, .. } => self
                        .frags
                        .get(name)
                        .is_some_and(|f| f.on == *t || f.on == on),
                    _ => true,
                })
                .cloned()
                .collect();
            // `… on Order`: the fields selected on that type
            let rec = self.selection(t, &mine, &format!("{name}On{}", pascal(t)), Vec::new())?;
            let vname = self.names.claim(&format!("{name}{}", pascal(t)));
            variants.push((vname, rec, Some(t.clone())));
        }
        // the others: what is asked of every type (its `__typename` with it), when more than that
        let common: Vec<Sel> = sels
            .iter()
            .filter(|s| matches!(s, Sel::Field { .. }))
            .cloned()
            .collect();
        let other = self.names.claim(&format!("{name}Other"));
        let rest = if common.len() > 1 {
            self.selection(on, &common, &format!("{name}On{}", pascal(on)), Vec::new())?
        } else {
            "Json".to_string()
        };
        variants.push((other, rest, None));
        self.local.push(Item::Union(Union {
            name: name.clone(),
            doc: vec![format!(
                "a {on}: one of {}, told apart by `__typename`",
                types.join(", ")
            )],
            by: "__typename".into(),
            variants,
        }));
        Ok(Some(name))
    }

    /// The record of a fragment, made once: a field that selects only it is of its record.
    fn fragment(&mut self, f: &str) -> Result<String, String> {
        if let Some(n) = self.frag_made.get(f) {
            return Ok(n.clone());
        }
        let fr = self.frags[f];
        let saved = std::mem::take(&mut self.local);
        let name = self.names.claim(&format!("{}{}", self.prefix, pascal(f)));
        self.frag_made.insert(f.to_string(), name.clone());
        let made = self.selection(
            &fr.on,
            &fr.sels,
            &name,
            vec![format!("fragment {f} on {}", fr.on)],
        );
        let records = std::mem::replace(&mut self.local, saved);
        self.shared.extend(records);
        made
    }

    /// A scalar or an enum: its type, or why it is not generated.
    fn leaf(&mut self, n: &str, input: bool) -> Result<(String, bool, Vec<String>), String> {
        let def = &self.schema.types[n];
        if def.kind == Kind::Enum {
            let values = def.values.clone();
            if self.enums == Enums::Closed
                && values.iter().all(|v| variant_ok(v))
                && !values.is_empty()
            {
                let name = match self.made.get(n) {
                    Some(x) => x.clone(),
                    None => {
                        let x = self.names.claim(&format!("{}{}", self.prefix, pascal(n)));
                        self.made.insert(n.to_string(), x.clone());
                        self.types.push(Item::Enum(Enum {
                            name: x.clone(),
                            doc: vec![n.to_string()],
                            variants: values,
                        }));
                        x
                    }
                };
                return Ok((name, false, Vec::new()));
            }
            let mut notes = values_note(&format!("{n},"), &values);
            if self.enums == Enums::Closed {
                notes.push("(kept as text: not every value can be the name of a variant)".into());
            }
            return Ok(("Text".into(), false, notes));
        }
        match scalar(n) {
            // sent, a number of these is a string of its digits ("10.00"): written so
            "Decimal" | "Int" if input && !matches!(n, "Int" | "Float") => {
                self.extra = " format \"text\"".into();
                Ok((
                    scalar(n).to_string(),
                    false,
                    vec![format!("a {n}, sent as the text of its digits (\"10.00\")")],
                ))
            }
            t => Ok((t.to_string(), false, Vec::new())),
        }
    }

    /// The type of a variable or of a field of an input object.
    fn input(&mut self, t: &TypeRef) -> Result<(String, bool, Vec<String>), String> {
        match t {
            TypeRef::NonNull(inner) => self.input(inner).map(|(ty, _, n)| (ty, true, n)),
            TypeRef::List(inner) => self.input(inner).map(|(ty, req, n)| {
                (
                    if req {
                        format!("[{ty}]")
                    } else {
                        format!("[{ty}?]")
                    },
                    false,
                    n,
                )
            }),
            TypeRef::Named(n) => {
                let def = self
                    .schema
                    .types
                    .get(n)
                    .ok_or(format!("the type `{n}` is not in the schema"))?;
                if def.kind != Kind::Input {
                    return self.leaf(n, true);
                }
                if let Some(x) = self.made.get(n) {
                    return Ok((x.clone(), false, Vec::new()));
                }
                let name = self.names.claim(&format!("{}{}", self.prefix, pascal(n)));
                self.made.insert(n.to_string(), name.clone());
                let fields = def.fields.clone();
                let rec = self.record_of(&name, &fields, vec![n.to_string()])?;
                self.types.push(Item::Record(rec));
                Ok((name, false, Vec::new()))
            }
        }
    }

    /// A record of input values: the variables of an operation, or an input object.
    fn record_of(
        &mut self,
        name: &str,
        fields: &[(String, TypeRef, bool)],
        doc: Vec<String>,
    ) -> Result<Record, String> {
        let mut members = Vec::new();
        let mut used = BTreeSet::new();
        for (orig, t, default) in fields {
            let mut fname = snake(orig);
            let mut n = 2;
            while used.contains(&fname) {
                fname = format!("{}_{n}", snake(orig));
                n += 1;
            }
            used.insert(fname.clone());
            match self.input(t) {
                Ok((ty, required, notes)) => {
                    let opt = !required || *default;
                    members.push(Member::Field(Field {
                        at: (fname != *orig).then(|| orig.clone()),
                        name: fname,
                        ty: if opt { format!("{ty}?") } else { ty },
                        extra: std::mem::take(&mut self.extra),
                        notes,
                    }));
                }
                Err(why) => members.push(Member::Skipped(orig.clone(), why)),
            }
        }
        Ok(Record {
            name: name.to_string(),
            format: "json",
            doc,
            members,
        })
    }
}

/// The fragments an operation spreads, those they spread included, in the order of the file.
fn used_fragments(
    sels: &[Sel],
    frags: &HashMap<String, &gql::Fragment>,
    out: &mut BTreeSet<String>,
) {
    for s in sels {
        match s {
            Sel::Field { sels, .. } | Sel::Inline { sels, .. } => used_fragments(sels, frags, out),
            Sel::Spread { name, .. } => {
                if out.insert(name.clone()) {
                    if let Some(f) = frags.get(name) {
                        used_fragments(&f.sels, frags, out);
                    }
                }
            }
        }
    }
}

pub fn generate(o: &Options) -> Result<Generated, String> {
    let schema_src = o
        .schema
        .as_deref()
        .ok_or("--schema: the introspection result (JSON) or the SDL of the API")?;
    let ops_src = o
        .operations
        .as_deref()
        .ok_or("--operations: the file of the queries and mutations the connector sends")?;
    if !o.include.is_empty() || o.source.is_some() {
        return Err(
            "graphql takes --schema and --operations: the operations file is the selection".into(),
        );
    }
    let sbytes = tree::fetch(schema_src)?;
    let obytes = tree::fetch(ops_src)?;
    let stext =
        String::from_utf8(sbytes.clone()).map_err(|_| format!("{schema_src}: not UTF-8 text"))?;
    let otext =
        String::from_utf8(obytes.clone()).map_err(|_| format!("{ops_src}: not UTF-8 text"))?;
    let sch = schema(&stext, schema_src)?;
    let doc = gql::executable(&otext).map_err(|e| format!("{ops_src}: {e}"))?;
    if doc.ops.is_empty() {
        return Err(format!("{ops_src}: no query or mutation"));
    }
    let frags: HashMap<String, &gql::Fragment> =
        doc.frags.iter().map(|f| (f.name.clone(), f)).collect();
    let mut g = Gen {
        schema: &sch,
        frags,
        prefix: o.prefix.clone(),
        enums: o.enums,
        names: Names::default(),
        made: HashMap::new(),
        types: Vec::new(),
        local: Vec::new(),
        frag_made: HashMap::new(),
        shared: Vec::new(),
        extra: String::new(),
    };
    let fn_prefix = snake(&o.prefix);
    let mut ops = Vec::new();
    for op in &doc.ops {
        let Some(op_name) = &op.name else {
            return Err(format!("{ops_src}: an operation without a name: name each (`query OrderByName(…) {{ … }}`)"));
        };
        let root = match op.kind.as_str() {
            "query" => sch.query.clone(),
            "mutation" => sch.mutation.clone(),
            k => return Err(format!("{ops_src}: `{op_name}` is a {k}: only queries and mutations are sent with graphql(…)")),
        };
        let at = |e: String| format!("{ops_src}, {} {op_name}: {e}", op.kind);
        let base = format!("{}{}", o.prefix, pascal(op_name));
        let mut text = otext[op.span.0..op.span.1].to_string();
        let mut wanted = BTreeSet::new();
        used_fragments(&op.sels, &g.frags, &mut wanted);
        for f in doc.frags.iter().filter(|f| wanted.contains(&f.name)) {
            text.push_str("\n\n");
            text.push_str(&otext[f.span.0..f.span.1]);
        }
        let vars_name = if op.vars.is_empty() {
            None
        } else {
            let name = g.names.claim(&format!("{base}Variables"));
            let rec = g.record_of(&name, &op.vars, Vec::new()).map_err(at)?;
            g.local.push(Item::Record(rec));
            Some(name)
        };
        let data = g
            .selection(&root, &op.sels, &format!("{base}Data"), Vec::new())
            .map_err(at)?;
        let fn_name = format!("{fn_prefix}_{}_{}", snake(op_name), op.kind);
        let call = format!(
            "graphql({fn_name}(), {})",
            vars_name
                .as_deref()
                .map(|v| format!("{v}(…)"))
                .unwrap_or("none".into())
        );
        let func = Func {
            name: fn_name,
            doc: vec![
                format!("{} {op_name}: {call}", op.kind),
                format!("with `reply {data} at \"data\"`"),
            ],
            text,
        };
        let mut local = std::mem::take(&mut g.local);
        local.sort_by(|a, b| a.name().cmp(&b.name()));
        ops.push(Item::Func(func));
        ops.extend(local);
    }
    let mut shared = std::mem::take(&mut g.shared);
    shared.sort_by(|a, b| a.name().cmp(&b.name()));
    let mut all = shared;
    all.extend(ops);
    let ops = all;
    let mut types = std::mem::take(&mut g.types);
    types.sort_by(|a, b| a.name().cmp(&b.name()));
    let origin = vec![format!(
        "From {schema_src} (sha256:{}) and {ops_src} (sha256:{}).",
        tree::sha256(&sbytes),
        tree::sha256(&obytes)
    )];
    let files = vec![
        File {
            name: "types".into(),
            doc: vec!["The input objects the variables send, and the enums of the schema they use.".into()],
            items: types,
        },
        File {
            name: "operations".into(),
            doc: vec![
                "Each operation: its text, the record of its variables (sent as JSON) and of its answer, read".into(),
                "at `data`. The outbound is written by hand: `graphql(text, variables)` with `reply T at \"data\"`.".into(),
            ],
            items: ops,
        },
    ];
    Ok(Generated { files, origin })
}
