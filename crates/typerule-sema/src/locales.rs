//! The translations of a project (`locales/it.po`): gettext's format, the one every tool of
//! translators reads (Poedit, Weblate, Crowdin…) and language models know well. The code keeps
//! its names and texts, in the language it is written in; a file per language says what they
//! read as. `typerule locales extract` writes the template (`locales/messages.pot`) from the
//! project, with what each entry is in a comment; `update`, `todo`, `merge` keep the files in
//! step.
//!
//! The entries:
//!
//! ```po
//! #. Field of Order, Invoice: a reference to Customer
//! msgctxt "name"
//! msgid "customer"
//! msgstr "Cliente"
//!
//! #. Only in Order (it reads otherwise there than `name` says)
//! msgctxt "Order.number"
//! msgid "number"
//! msgstr "Numero d'ordine"
//!
//! #. An alert of the record view of Order; {short_lines} is a value: keep it as it is
//! msgid "{short_lines} lines are not fully picked"
//! msgstr "{short_lines} righe non sono prelevate del tutto"
//! ```
//!
//! - `msgctxt "name"`: a name of the model (an entity, a field, an action, the value of a
//!   choice, a role), wherever it is shown;
//! - `msgctxt "Entity.member"`: a name of one entity where it reads otherwise (written by hand:
//!   `update` keeps it while the entity has that member);
//! - no `msgctxt`: a text of the interface files (a title, an alert), as written.
//!
//! An entry marked `#, fuzzy` (its text changed since it was translated) is not used until
//! someone looks at it again and takes the mark away.

/// One entry of a `.po` file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    /// `#.`: what the entry is, written by `extract`
    pub extracted: Vec<String>,
    /// `#:`: where it comes from (`orders.tr:12`)
    pub references: Vec<String>,
    /// `#` (a space after it): the translator's own notes, kept as they are
    pub notes: Vec<String>,
    /// `#,`: `fuzzy`, `c-format`…
    pub flags: Vec<String>,
    pub context: Option<String>,
    pub id: String,
    pub plural: Option<String>,
    /// one text, or one per plural form (`msgstr[n]`)
    pub strs: Vec<String>,
    /// `#~`: an entry the project no longer has, kept so that its translation is not lost
    pub obsolete: bool,
}

impl Entry {
    pub fn fuzzy(&self) -> bool {
        self.flags.iter().any(|f| f == "fuzzy")
    }

    /// Translated: every form says something.
    pub fn translated(&self) -> bool {
        !self.strs.is_empty() && self.strs.iter().all(|s| !s.is_empty())
    }

    /// Its identity in a file: (context, text).
    pub fn key(&self) -> (Option<&str>, &str) {
        (self.context.as_deref(), self.id.as_str())
    }
}

/// A `.po` file: its header (`msgid ""`) and its entries.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalog {
    /// `Language: it`, `Plural-Forms: …`, in their order
    pub header: Vec<(String, String)>,
    /// the comments above the header (`# The names in Italian…`)
    pub preamble: Vec<String>,
    pub entries: Vec<Entry>,
}

impl Catalog {
    pub fn header(&self, key: &str) -> Option<&str> {
        self.header
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    pub fn set_header(&mut self, key: &str, value: &str) {
        match self
            .header
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
        {
            Some(h) => h.1 = value.to_string(),
            None => self.header.push((key.to_string(), value.to_string())),
        }
    }

    pub fn find(&self, context: Option<&str>, id: &str) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|e| !e.obsolete && e.key() == (context, id))
    }

    /// How many plural forms its header says (`nplurals=2`).
    pub fn nplurals(&self) -> Option<usize> {
        let p = self.header("Plural-Forms")?;
        let n = p.split("nplurals=").nth(1)?;
        n.split(';').next()?.trim().parse().ok() // fallback: a header that does not read says none
    }
}

/// Whether a file's name is a language: `it`, `en`, `pt-BR`, `zh-Hant`, `pt_BR`.
pub fn is_language(code: &str) -> bool {
    let mut parts = code.split(['-', '_']);
    let first = parts.next().unwrap_or("");
    (2..=3).contains(&first.len())
        && first.chars().all(|c| c.is_ascii_lowercase())
        && parts.all(|p| (2..=4).contains(&p.len()) && p.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// The plural forms of a language (CLDR, as gettext writes them): how many, and the formula.
pub fn plural_forms(lang: &str) -> (usize, &'static str) {
    let base = lang.split(['-', '_']).next().unwrap_or(lang);
    match base {
        "ja" | "zh" | "ko" | "vi" | "th" | "id" | "ms" | "tr" => (1, "nplurals=1; plural=0;"),
        "fr" | "pt" if lang != "pt-PT" && lang != "pt_PT" => (2, "nplurals=2; plural=(n > 1);"),
        "pl" => (
            3,
            "nplurals=3; plural=(n==1 ? 0 : n%10>=2 && n%10<=4 && (n%100<12 || n%100>14) ? 1 : 2);",
        ),
        "ru" | "uk" | "be" | "sr" | "hr" | "bs" => (
            3,
            "nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2);",
        ),
        "cs" | "sk" => (3, "nplurals=3; plural=(n==1) ? 0 : (n>=2 && n<=4) ? 1 : 2;"),
        "ro" => (3, "nplurals=3; plural=(n==1 ? 0 : (n==0 || (n%100 > 0 && n%100 < 20)) ? 1 : 2);"),
        "lt" => (3, "nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && (n%100<10 || n%100>=20) ? 1 : 2);"),
        "sl" => (4, "nplurals=4; plural=(n%100==1 ? 0 : n%100==2 ? 1 : n%100==3 || n%100==4 ? 2 : 3);"),
        "ga" => (5, "nplurals=5; plural=(n==1 ? 0 : n==2 ? 1 : n<7 ? 2 : n<11 ? 3 : 4);"),
        "ar" => (
            6,
            "nplurals=6; plural=(n==0 ? 0 : n==1 ? 1 : n==2 ? 2 : n%100>=3 && n%100<=10 ? 3 : n%100>=11 ? 4 : 5);",
        ),
        _ => (2, "nplurals=2; plural=(n != 1);"),
    }
}

/// The `{…}` of a text (the values an f-string puts in), in order, each once.
pub fn placeholders(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut depth = 0usize;
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if depth == 0 && chars.peek() == Some(&'{') => {
                chars.next(); // `{{`: a brace, not a value
            }
            '{' => {
                depth += 1;
                if depth > 1 {
                    cur.push(c);
                }
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    if !out.contains(&cur) {
                        out.push(cur.clone());
                    }
                    cur.clear();
                } else {
                    cur.push(c);
                }
            }
            _ if depth > 0 => cur.push(c),
            _ => {}
        }
    }
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\t', "\\t")
        .replace('\r', "\\r")
}

/// A quoted string of a line (`"…"`), unescaped; None when the line is not one.
fn quoted(line: &str) -> Option<String> {
    let t = line.trim();
    let inner = t.strip_prefix('"')?.strip_suffix('"')?;
    Some(unescape(inner))
}

/// A `.po` (or `.pot`) file read, or why it cannot be (with its line, from 1).
pub fn parse(text: &str) -> Result<Catalog, (usize, String)> {
    #[derive(PartialEq, Clone, Copy)]
    enum Field {
        None,
        Ctxt,
        Id,
        Plural,
        Str(usize),
    }
    let mut cat = Catalog::default();
    let mut cur = Entry::default();
    let mut field = Field::None;
    let mut started = false;
    let mut seen_header = false;
    let mut entries: Vec<Entry> = Vec::new();
    let finish = |cur: &mut Entry, started: &mut bool, entries: &mut Vec<Entry>| {
        if *started {
            entries.push(std::mem::take(cur));
        }
        *started = false;
    };
    for (n, raw) in text.lines().enumerate() {
        let line_no = n + 1;
        let (obsolete, line) = match raw.trim_start().strip_prefix("#~") {
            Some(rest) => (true, rest.trim_start()),
            None => (false, raw.trim_start()),
        };
        if line.is_empty() {
            if !obsolete {
                finish(&mut cur, &mut started, &mut entries);
                field = Field::None;
            }
            continue;
        }
        // a comment starts a new entry when the one before has its text
        if line.starts_with('#') && !obsolete {
            if started && field != Field::None && !matches!(field, Field::Ctxt) {
                finish(&mut cur, &mut started, &mut entries);
                field = Field::None;
            }
            if let Some(r) = line.strip_prefix("#.") {
                cur.extracted.push(r.trim().to_string());
            } else if let Some(r) = line.strip_prefix("#:") {
                cur.references
                    .extend(r.split_whitespace().map(str::to_string));
            } else if let Some(r) = line.strip_prefix("#,") {
                cur.flags.extend(
                    r.split(',')
                        .map(|f| f.trim().to_string())
                        .filter(|f| !f.is_empty()),
                );
            } else if line.starts_with("#|") {
                // the previous text of a fuzzy entry: what update writes, read again next time
            } else {
                let note = line
                    .strip_prefix('#')
                    .unwrap_or("")
                    .strip_prefix(' ')
                    .unwrap_or("");
                if !seen_header && entries.is_empty() && !started {
                    cat.preamble.push(note.to_string());
                } else {
                    cur.notes.push(note.to_string());
                }
            }
            continue;
        }
        let keyword = |k: &str| {
            line.strip_prefix(k)
                .filter(|r| r.starts_with([' ', '\t', '"']))
        };
        let value_of = |rest: &str| {
            quoted(rest).ok_or((
                line_no,
                format!(
                    "expected a text in quotes after `{}`",
                    line.split_whitespace().next().unwrap_or("")
                ),
            ))
        };
        if let Some(rest) = keyword("msgctxt") {
            if started && field != Field::None {
                finish(&mut cur, &mut started, &mut entries);
            }
            started = true;
            cur.obsolete = obsolete;
            cur.context = Some(value_of(rest)?);
            field = Field::Ctxt;
        } else if let Some(rest) = keyword("msgid_plural") {
            cur.plural = Some(value_of(rest)?);
            field = Field::Plural;
        } else if let Some(rest) = keyword("msgid") {
            if started && !matches!(field, Field::Ctxt) {
                finish(&mut cur, &mut started, &mut entries);
            }
            started = true;
            cur.obsolete = obsolete;
            cur.id = value_of(rest)?;
            field = Field::Id;
        } else if let Some(rest) = line.strip_prefix("msgstr[") {
            let (n, after) = rest
                .split_once(']')
                .ok_or((line_no, "expected `msgstr[n]`".to_string()))?;
            let n: usize = n
                .trim()
                .parse()
                .map_err(|_| (line_no, format!("`msgstr[{n}]`: a number")))?;
            if cur.strs.len() <= n {
                cur.strs.resize(n + 1, String::new());
            }
            cur.strs[n] = value_of(after)?;
            field = Field::Str(n);
        } else if let Some(rest) = keyword("msgstr") {
            cur.strs = vec![value_of(rest)?];
            field = Field::Str(0);
        } else if line.starts_with('"') {
            let more = quoted(line).ok_or((line_no, "a text in quotes".to_string()))?;
            match field {
                Field::Ctxt => cur.context.get_or_insert_with(String::new).push_str(&more),
                Field::Id => cur.id.push_str(&more),
                Field::Plural => cur.plural.get_or_insert_with(String::new).push_str(&more),
                Field::Str(n) => cur.strs[n].push_str(&more),
                Field::None => {
                    return Err((
                        line_no,
                        "a text in quotes, but of no `msgid` nor `msgstr`".into(),
                    ))
                }
            }
        } else {
            return Err((
                line_no,
                format!(
                    "not a line of a .po file: `{}`",
                    line.chars().take(40).collect::<String>()
                ),
            ));
        }
        if !seen_header && field != Field::None && cur.id.is_empty() && cur.context.is_none() {
            seen_header = true;
        }
    }
    finish(&mut cur, &mut started, &mut entries);
    // the header: the entry of an empty `msgid` without a context
    if let Some(i) = entries
        .iter()
        .position(|e| e.id.is_empty() && e.context.is_none() && !e.obsolete)
    {
        let h = entries.remove(i);
        for line in h.strs.first().map(String::as_str).unwrap_or("").lines() {
            if let Some((k, v)) = line.split_once(':') {
                cat.header
                    .push((k.trim().to_string(), v.trim().to_string()));
            }
        }
        if !h.notes.is_empty() && cat.preamble.is_empty() {
            cat.preamble = h.notes;
        }
    }
    cat.entries = entries;
    Ok(cat)
}

fn push_string(out: &mut String, prefix: &str, keyword: &str, s: &str) {
    if s.contains('\n') && s.trim_end_matches('\n').contains('\n')
        || s.len() > 70 && s.contains('\n')
    {
        out.push_str(&format!("{prefix}{keyword} \"\"\n"));
        for part in s.split_inclusive('\n') {
            out.push_str(&format!(
                "{prefix}\"{}\"\n",
                escape(part).replace('\n', "\\n")
            ));
        }
    } else {
        out.push_str(&format!(
            "{prefix}{keyword} \"{}\"\n",
            escape(s).replace('\n', "\\n")
        ));
    }
}

/// The text of a catalog, canonical: the header, then the entries in their order (the
/// obsolete ones last), each with its comments.
pub fn write(cat: &Catalog) -> String {
    let mut out = String::new();
    for p in &cat.preamble {
        if p.is_empty() {
            out.push_str("#\n");
        } else {
            out.push_str(&format!("# {p}\n"));
        }
    }
    out.push_str("msgid \"\"\nmsgstr \"\"\n");
    for (k, v) in &cat.header {
        out.push_str(&format!("\"{}\\n\"\n", escape(&format!("{k}: {v}"))));
    }
    let (live, gone): (Vec<&Entry>, Vec<&Entry>) = cat.entries.iter().partition(|e| !e.obsolete);
    for e in live.into_iter().chain(gone) {
        out.push('\n');
        for n in &e.notes {
            if n.is_empty() {
                out.push_str("#\n");
            } else {
                out.push_str(&format!("# {n}\n"));
            }
        }
        for x in &e.extracted {
            out.push_str(&format!("#. {x}\n"));
        }
        if !e.references.is_empty() {
            out.push_str(&format!("#: {}\n", e.references.join(" ")));
        }
        if !e.flags.is_empty() {
            out.push_str(&format!("#, {}\n", e.flags.join(", ")));
        }
        let prefix = if e.obsolete { "#~ " } else { "" };
        if let Some(c) = &e.context {
            push_string(&mut out, prefix, "msgctxt", c);
        }
        push_string(&mut out, prefix, "msgid", &e.id);
        match &e.plural {
            Some(p) => {
                push_string(&mut out, prefix, "msgid_plural", p);
                let strs = if e.strs.is_empty() {
                    vec![String::new(); 2]
                } else {
                    e.strs.clone()
                };
                for (i, s) in strs.iter().enumerate() {
                    push_string(&mut out, prefix, &format!("msgstr[{i}]"), s);
                }
            }
            None => push_string(
                &mut out,
                prefix,
                "msgstr",
                e.strs.first().map(String::as_str).unwrap_or(""),
            ),
        }
    }
    out
}

/// What the web client reads of a catalog: its translated entries that are not fuzzy, as
/// `names` (`msgctxt "name"`), `entities` (`msgctxt "Order.number"`) and `texts` (none).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Locale {
    pub names: std::collections::BTreeMap<String, String>,
    pub entities: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    pub texts: std::collections::BTreeMap<String, String>,
}

pub fn locale(cat: &Catalog) -> Locale {
    let mut out = Locale::default();
    for e in cat
        .entries
        .iter()
        .filter(|e| !e.obsolete && !e.fuzzy() && e.translated())
    {
        let s = e.strs[0].clone();
        match e.context.as_deref() {
            Some("name") => {
                out.names.insert(e.id.clone(), s);
            }
            Some(c) => {
                if let Some((ent, member)) = c.split_once('.') {
                    out.entities
                        .entry(ent.to_string())
                        .or_default()
                        .insert(member.to_string(), s);
                }
            }
            None => {
                out.texts.insert(e.id.clone(), s);
            }
        }
    }
    out
}

/// The catalog of a language brought in step with the template: the translations kept, new
/// entries added empty, an entry whose text changed carried over `fuzzy` when its old text is
/// close, the entries the project no longer has kept obsolete (`#~`), and the hand-written
/// overrides (`Order.number`) that `keep` says are still names of the project. The comments
/// and references are the template's.
pub fn update(
    old: Option<&Catalog>,
    template: &Catalog,
    lang: &str,
    keep: impl Fn(&Entry) -> bool,
) -> Catalog {
    let (n, forms) = plural_forms(lang);
    let mut cat = Catalog {
        header: old.map(|o| o.header.clone()).unwrap_or_default(), // fallback: a new file
        preamble: old.map(|o| o.preamble.clone()).unwrap_or_default(), // fallback: a new file
        entries: Vec::new(),
    };
    cat.set_header("Language", lang);
    cat.set_header("MIME-Version", "1.0");
    cat.set_header("Content-Type", "text/plain; charset=UTF-8");
    cat.set_header("Content-Transfer-Encoding", "8bit");
    if cat.header("Plural-Forms").is_none() {
        cat.set_header("Plural-Forms", forms);
    }
    let empty = Catalog::default();
    let old = old.unwrap_or(&empty);
    let mut used: Vec<(Option<String>, String)> = Vec::new();
    for t in &template.entries {
        let mut e = Entry {
            extracted: t.extracted.clone(),
            references: t.references.clone(),
            context: t.context.clone(),
            id: t.id.clone(),
            plural: t.plural.clone(),
            ..Default::default()
        };
        if let Some(o) = old.entries.iter().find(|o| o.key() == t.key()) {
            e.notes = o.notes.clone();
            e.flags = o.flags.clone();
            e.strs = o.strs.clone();
            used.push((o.context.clone(), o.id.clone()));
        } else if let Some(o) = close(old, t, &used) {
            // its text changed: the old translation, to look at again
            e.notes = o.notes.clone();
            e.strs = o.strs.clone();
            e.flags = vec!["fuzzy".into()];
            used.push((o.context.clone(), o.id.clone()));
        }
        if e.plural.is_some() && e.strs.len() != n {
            e.strs.resize(n, String::new());
        }
        cat.entries.push(e);
    }
    for o in &old.entries {
        if used
            .iter()
            .any(|(c, i)| c.as_deref() == o.context.as_deref() && i == &o.id)
        {
            continue;
        }
        let mut e = o.clone();
        // an entity's own name, still in the project: kept as it is; else obsolete, with its
        // translation
        e.obsolete = !(o.context.as_deref().is_some_and(|c| c != "name") && keep(o));
        if e.obsolete && !o.translated() {
            continue;
        }
        cat.entries.push(e);
    }
    cat
}

/// An entry of the old catalog whose text is close to a new one's (an edit, not a new text):
/// same context, same values, most of the words.
fn close<'a>(old: &'a Catalog, t: &Entry, used: &[(Option<String>, String)]) -> Option<&'a Entry> {
    if t.context.is_some() {
        return None;
    }
    let words = |s: &str| {
        s.split_whitespace()
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
    };
    let want = words(&t.id);
    old.entries
        .iter()
        .filter(|o| {
            o.context.is_none()
                && o.translated()
                && !used.iter().any(|(c, i)| c.is_none() && i == &o.id)
        })
        .filter(|o| placeholders(&o.id) == placeholders(&t.id))
        .map(|o| {
            let have = words(&o.id);
            let common = want.iter().filter(|w| have.contains(w)).count();
            (o, common * 2, want.len() + have.len())
        })
        .filter(|(_, c, all)| *all > 0 && c * 10 >= all * 6)
        .max_by_key(|(_, c, _)| *c)
        .map(|(o, ..)| o)
}

/// The entries left to translate (empty or fuzzy), in a catalog of their own with the header:
/// what to give a translator or a model.
pub fn todo(cat: &Catalog) -> Catalog {
    Catalog {
        header: cat.header.clone(),
        preamble: vec![
            "The entries of the project still to translate (typerule locales todo).".into(),
            "Fill each msgstr; keep every {…} as it is; take `fuzzy` away once checked.".into(),
            "Then: typerule locales merge <language> <this file>".into(),
        ],
        entries: cat
            .entries
            .iter()
            .filter(|e| !e.obsolete && (!e.translated() || e.fuzzy()))
            .cloned()
            .collect(),
    }
}

/// The translations of `from` (a file a translator or a model filled) taken into `into`, by
/// context and text: a filled entry replaces the one there, its `fuzzy` taken away unless the
/// new file keeps it. The number taken.
pub fn merge(into: &mut Catalog, from: &Catalog) -> usize {
    let mut n = 0;
    for f in from
        .entries
        .iter()
        .filter(|f| !f.obsolete && f.translated())
    {
        if let Some(e) = into
            .entries
            .iter_mut()
            .find(|e| !e.obsolete && e.key() == f.key())
        {
            e.strs = f.strs.clone();
            e.flags.retain(|x| x != "fuzzy" || f.fuzzy());
            if f.fuzzy() && !e.fuzzy() {
                e.flags.push("fuzzy".into());
            }
            n += 1;
        }
    }
    n
}

#[cfg(all(test, feature = "private-tests"))]
#[rustfmt::skip]
#[path = "../../../../core-tests/crates/typerule-sema/src/locales.tests.rs"]
mod tests;
