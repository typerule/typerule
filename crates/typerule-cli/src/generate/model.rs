//! What a generator makes, before it is text: files of records, enums, functions and comments,
//! and the names they take. Written as TypeRule by `emit`, the same model always giving the same
//! bytes.

use std::collections::{BTreeMap, BTreeSet};

/// The words a name of TypeRule may not be: the reserved ones, and the two the parser reads as
/// something else at the start of a field (`builtin`, `implies`).
const RESERVED: &[&str] = &[
    "and", "as", "const", "else", "entity", "enum", "extend", "false", "fn", "for", "from", "if",
    "import", "in", "is", "ledger", "let", "match", "none", "not", "or", "record", "return",
    "self", "trait", "true", "when", "where", "builtin", "implies",
];

pub struct Field {
    pub name: String,
    pub ty: String,
    pub at: Option<String>,
    /// comment lines above it (the values of an open enum, the other forms of a union)
    pub notes: Vec<String>,
}

pub enum Member {
    Field(Field),
    /// a property not generated: its name and why
    Skipped(String, String),
}

pub struct Record {
    pub name: String,
    pub format: &'static str,
    pub doc: Vec<String>,
    pub members: Vec<Member>,
}

impl Record {
    pub fn fields(&self) -> impl Iterator<Item = &Field> {
        self.members.iter().filter_map(|m| match m {
            Member::Field(f) => Some(f),
            Member::Skipped(..) => None,
        })
    }
}

pub struct Enum {
    pub name: String,
    pub doc: Vec<String>,
    pub variants: Vec<String>,
}

/// A function returning a text (a GraphQL operation).
pub struct Func {
    pub name: String,
    pub doc: Vec<String>,
    pub text: String,
}

pub enum Item {
    Comment(Vec<String>),
    Record(Record),
    Enum(Enum),
    Func(Func),
}

impl Item {
    pub fn name(&self) -> Option<&str> {
        match self {
            Item::Record(r) => Some(&r.name),
            Item::Enum(e) => Some(&e.name),
            Item::Func(f) => Some(&f.name),
            Item::Comment(_) => None,
        }
    }
}

/// A module of the generated folder: `objects` is `generated/objects.tr`.
pub struct File {
    pub name: String,
    pub doc: Vec<String>,
    pub items: Vec<Item>,
}

/// The names taken in the project being generated: a collision gets `2`, `3`, … in the order
/// the generator meets them, which is the order of the spec.
#[derive(Default)]
pub struct Names {
    taken: BTreeSet<String>,
}

impl Names {
    pub fn claim(&mut self, base: &str) -> String {
        let mut name = base.to_string();
        let mut n = 2;
        while self.taken.contains(&name) {
            name = format!("{base}{n}");
            n += 1;
        }
        self.taken.insert(name.clone());
        name
    }
}

/// `payment_intent`, `payment-response`, `issuing.authorization`, `orderCreate` → `PaymentIntent`,
/// `PaymentResponse`, `IssuingAuthorization`, `OrderCreate`: each run of letters and digits
/// with its first letter in upper case, the rest as written.
pub fn pascal(s: &str) -> String {
    let mut out = String::new();
    for part in s.split(|c: char| !c.is_alphanumeric()) {
        let mut cs = part.chars();
        if let Some(c) = cs.next() {
            out.extend(c.to_uppercase());
            out.push_str(cs.as_str());
        }
    }
    out
}

/// `amountReceived`, `HTTPStatus`, `3d_secure`, `@odata.type` → `amount_received`,
/// `http_status`, `_3d_secure`, `odata_type`; a reserved word gets `_` after it.
pub fn snake(s: &str) -> String {
    let cs: Vec<char> = s.chars().collect();
    let mut out = String::new();
    for (i, &c) in cs.iter().enumerate() {
        if c.is_alphanumeric() {
            if c.is_uppercase() && i > 0 {
                let prev = cs[i - 1];
                let next_lower = cs.get(i + 1).is_some_and(|n| n.is_lowercase());
                if prev.is_lowercase()
                    || prev.is_ascii_digit()
                    || (prev.is_uppercase() && next_lower)
                {
                    out.push('_');
                }
            }
            out.extend(c.to_lowercase());
        } else {
            out.push('_');
        }
    }
    let mut collapsed = String::new();
    for c in out.chars() {
        if !(c == '_' && collapsed.ends_with('_')) {
            collapsed.push(c);
        }
    }
    let mut name = collapsed.trim_matches('_').to_string();
    if name.is_empty() {
        name = "value".into();
    }
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        name.insert(0, '_');
    }
    if RESERVED.contains(&name.as_str()) {
        name.push('_');
    }
    name
}

/// Whether a value may be the name of a variant of an enum as it is (the variant is read and
/// written as its name).
pub fn variant_ok(v: &str) -> bool {
    let mut cs = v.chars();
    cs.next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && cs.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !RESERVED.contains(&v)
}

/// The first sentence of a description, without markup, at most `max` characters.
pub fn summary(text: &str, max: usize) -> String {
    let mut plain = String::new();
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if in_tag => {}
            '\n' | '\r' | '\t' => plain.push(' '),
            _ => plain.push(c),
        }
    }
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let first = match plain.find(". ") {
        Some(i) => &plain[..=i],
        None => plain.as_str(),
    };
    if first.chars().count() <= max {
        first.to_string()
    } else {
        let cut: String = first.chars().take(max - 1).collect();
        format!("{}…", cut.trim_end())
    }
}

/// Words joined with `, ` into lines of at most `width` characters, the first after `lead`.
pub fn wrap(lead: &str, words: &[String], width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = lead.to_string();
    for (i, w) in words.iter().enumerate() {
        let piece = if i + 1 < words.len() {
            format!("{w},")
        } else {
            w.clone()
        };
        if cur.len() + 1 + piece.len() > width && cur.len() > lead.len() {
            lines.push(cur);
            cur = format!("  {piece}");
        } else {
            if !cur.is_empty() && !cur.ends_with(' ') {
                cur.push(' ');
            }
            cur.push_str(&piece);
        }
    }
    lines.push(cur);
    lines
}

/// The values of an enum kept as text, in a comment: all of them, or the first ones of a long
/// list (a list of currencies is the provider's, not the connector's to repeat).
pub fn values_note(lead: &str, values: &[String]) -> Vec<String> {
    const MOST: usize = 40;
    if values.len() <= MOST {
        return wrap(format!("{lead} one of:").trim_start(), values, 96);
    }
    let mut shown: Vec<String> = values[..12].to_vec();
    shown.push(format!("… ({} values)", values.len()));
    wrap(format!("{lead} one of:").trim_start(), &shown, 96)
}

/// The names a type refers to: `[StripeCharge]?` → `StripeCharge`.
pub fn type_names(ty: &str) -> Vec<&str> {
    ty.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .collect()
}

/// Removes the records left without a field (every property skipped, an object without
/// properties) and the fields that name them, until none is left: a record needs a field.
pub fn prune(files: &mut [File]) {
    loop {
        let empty: BTreeSet<String> = files
            .iter()
            .flat_map(|f| &f.items)
            .filter_map(|i| match i {
                Item::Record(r) if r.fields().next().is_none() => Some(r.name.clone()),
                _ => None,
            })
            .collect();
        if empty.is_empty() {
            return;
        }
        for f in files.iter_mut() {
            f.items
                .retain(|i| !matches!(i, Item::Record(r) if empty.contains(&r.name)));
            for i in &mut f.items {
                let Item::Record(r) = i else { continue };
                for m in &mut r.members {
                    let Member::Field(fd) = m else { continue };
                    if type_names(&fd.ty).iter().any(|n| empty.contains(*n)) {
                        *m = Member::Skipped(
                            fd.at.clone().unwrap_or(fd.name.clone()),
                            "an object none of whose properties a record holds".into(),
                        );
                    }
                }
            }
        }
    }
}

/// How many records, enums and functions each file has.
pub fn counts(f: &File) -> (usize, usize, usize, usize) {
    let mut r = (0, 0, 0, 0);
    for i in &f.items {
        match i {
            Item::Record(rec) => {
                r.0 += 1;
                r.3 += rec
                    .members
                    .iter()
                    .filter(|m| matches!(m, Member::Skipped(..)))
                    .count();
            }
            Item::Enum(_) => r.1 += 1,
            Item::Func(_) => r.2 += 1,
            Item::Comment(_) => {}
        }
    }
    r
}

/// Where each declared name is: its file.
pub fn homes(files: &[File]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for f in files {
        for i in &f.items {
            if let Some(n) = i.name() {
                out.insert(n.to_string(), f.name.clone());
            }
        }
    }
    out
}
