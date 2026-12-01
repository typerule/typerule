//! Completion after a `.` in `.tr` files: what the value before the dot has, by its type.
//!
//! The type comes from the checker. The word being typed is replaced by a name no program
//! uses and the project is checked again: the checker reports the type of the value before
//! every `.name` ([`typerule_types::Report::receivers`]), the unknown name included. A record
//! offers its fields, formulas, actions and functions; a collection or an entity (`Order.`)
//! the methods of collections; a text, a number, an amount or a date its own methods.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use tower_lsp::lsp_types::*;
use typerule_sema::{ide, Analysis, DeclId, MemberKind, Project};
use typerule_types::{Num, T};

/// What takes the place of the word being typed while the project is checked.
const PLACEHOLDER: &str = "typerule_completion_here";

/// The word being typed at `offset`, when it follows a `.` (or `?.`): its start and end.
pub fn after_dot(text: &str, offset: usize) -> Option<(usize, usize)> {
    let at = offset.min(text.len());
    if !text.is_char_boundary(at) {
        return None;
    }
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let start = text[..at]
        .char_indices()
        .rev()
        .take_while(|(_, c)| word(*c))
        .last()
        .map_or(at, |(i, _)| i);
    let end = text[at..]
        .char_indices()
        .take_while(|(_, c)| word(*c))
        .last()
        .map_or(at, |(i, c)| at + i + c.len_utf8());
    let before = &text[..start];
    (before.ends_with('.') && !before.ends_with("..")).then_some((start, end))
}

/// The type of the value before the `.` of the word at `start..end` of `path`, with the open
/// documents as they are in the editor.
pub fn receiver(
    root: &Path,
    overlays: &HashMap<PathBuf, String>,
    path: &Path,
    text: &str,
    (start, end): (usize, usize),
) -> Option<T> {
    let mut overlays = overlays.clone();
    overlays.insert(path.to_path_buf(), patched(text, start, end));
    let project = Project::load_with_overlays(root, &overlays).ok()?; // fallback: a project that cannot be read has no types: the caller offers the methods of collections
    let file = project.file_by_path(path)?.id;
    let checked = typerule_analysis::check(&project);
    checked
        .report
        .receivers
        .iter()
        .find(|(span, _)| span.file == file && usize::from(span.range.start()) == start)
        .map(|(_, t)| t.clone())
}

/// The text checked: the word replaced, and the brackets the line leaves open (`sum(l => l.`
/// while it is being written) closed at its end.
fn patched(text: &str, start: usize, end: usize) -> String {
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[end..].find('\n').map_or(text.len(), |i| end + i);
    let mut open = Vec::new();
    let mut quoted = false;
    for c in text[line_start..start]
        .chars()
        .chain(text[end..line_end].chars())
    {
        match c {
            '"' => quoted = !quoted,
            '#' if !quoted => break,
            '(' | '[' | '{' if !quoted => open.push(c),
            ')' | ']' | '}' if !quoted => {
                open.pop();
            }
            _ => {}
        }
    }
    let closers: String = open
        .iter()
        .rev()
        .map(|c| match c {
            '(' => ')',
            '[' => ']',
            _ => '}',
        })
        .collect();
    format!(
        "{}{PLACEHOLDER}{}{closers}{}",
        &text[..start],
        &text[end..line_end],
        &text[line_end..]
    )
}

/// What to offer after a value of type `t`.
pub fn items(a: &Analysis, t: &T) -> Vec<CompletionItem> {
    match t {
        T::Opt(inner) | T::Refined { of: inner, .. } => items(a, inner),
        T::Ent(name) => record(a, name),
        T::Table(_) | T::Coll { .. } => collection(),
        T::Tuple(fields) => fields
            .iter()
            .filter_map(|(n, _)| n.as_ref())
            .map(|n| item(n, CompletionItemKind::FIELD, "", ""))
            .collect(),
        T::Current => vec![
            item(
                "user",
                CompletionItemKind::FIELD,
                "User",
                "the user of the session",
            ),
            item(
                "company",
                CompletionItemKind::FIELD,
                "Company",
                "the company of the session",
            ),
        ],
        // a value the checker could not type: the methods of collections, the most likely
        T::Unknown => collection(),
        other => match kind(other) {
            Some(k) => VALUE_MEMBERS
                .iter()
                .filter(|m| m.kinds.contains(&k))
                .map(|m| item(m.name, member_kind(m.sig), &format!(".{}", m.sig), m.doc))
                .collect(),
            None => Vec::new(),
        },
    }
}

fn item(label: &str, kind: CompletionItemKind, detail: &str, doc: &str) -> CompletionItem {
    CompletionItem {
        label: label.to_string(),
        kind: Some(kind),
        detail: (!detail.is_empty()).then(|| detail.to_string()),
        documentation: (!doc.is_empty()).then(|| {
            Documentation::MarkupContent(MarkupContent {
                kind: MarkupKind::Markdown,
                value: doc.to_string(),
            })
        }),
        ..Default::default()
    }
}

fn member_kind(sig: &str) -> CompletionItemKind {
    if sig.contains('(') {
        CompletionItemKind::METHOD
    } else {
        CompletionItemKind::FIELD
    }
}

fn collection() -> Vec<CompletionItem> {
    ide::method_completions(".", 1.into())
        .into_iter()
        .map(|(name, sig, doc)| item(name, CompletionItemKind::METHOD, &format!(".{sig}"), doc))
        .collect()
}

/// The members of a record: its own, those of its `extend`s and of its traits, then what
/// every record has.
fn record(a: &Analysis, name: &str) -> Vec<CompletionItem> {
    let mut out = Vec::new();
    let mut names = HashSet::new();
    if let Some(d) = a.find_anywhere(name) {
        let mut seen = HashSet::new();
        members(a, d, &mut seen, &mut names, &mut out);
    }
    for (n, sig, doc) in RECORD_MEMBERS {
        if names.insert(n.to_string()) {
            let mut it = item(n, member_kind(sig), &format!(".{sig}"), doc);
            // after the record's own members
            it.sort_text = Some(format!("~{n}"));
            out.push(it);
        }
    }
    out
}

fn members(
    a: &Analysis,
    owner: DeclId,
    seen: &mut HashSet<DeclId>,
    names: &mut HashSet<String>,
    out: &mut Vec<CompletionItem>,
) {
    if !seen.insert(owner) {
        return;
    }
    for m in a.members.get(&owner).into_iter().flatten() {
        if !names.insert(m.name.clone()) {
            continue;
        }
        let kind = match m.kind {
            MemberKind::Field
            | MemberKind::LedgerKey
            | MemberKind::LedgerMeasure
            | MemberKind::LedgerAttr => CompletionItemKind::FIELD,
            MemberKind::Formula => CompletionItemKind::PROPERTY,
            MemberKind::Action | MemberKind::FlowAction | MemberKind::Method => {
                CompletionItemKind::METHOD
            }
        };
        let mut it = item(&m.name, kind, &m.header, m.doc.as_deref().unwrap_or(""));
        if m.header.is_empty() {
            it.detail = Some(m.kind.describe().to_string());
        }
        out.push(it);
    }
    for t in a.decl(owner).traits.clone() {
        members(a, t, seen, names, out);
    }
}

/// What every record has, besides its own members (site/reference/expressions.md).
const RECORD_MEMBERS: &[(&str, &str, &str)] = &[
    ("id", "id", "the record's number, given by the database"),
    ("created_at", "created_at", "when the record was created"),
    ("created_by", "created_by", "the `User` who created it"),
    ("updated_at", "updated_at", "when it was last changed"),
    ("updated_by", "updated_by", "the `User` who last changed it"),
    ("version", "version", "how many times it was changed"),
    (
        "copy",
        "copy(field=value, …)",
        "a new record with the same stored values, and these ones changed",
    ),
    (
        "closure",
        "closure(x => next)",
        "every record reachable by applying `next` repeatedly, as a set",
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Text,
    Int,
    Decimal,
    Percent,
    Money,
    Price,
    Qty,
    Duration,
    Date,
    DateTime,
    DateRange,
}

fn kind(t: &T) -> Option<Kind> {
    Some(match t {
        T::Text(_) => Kind::Text,
        T::Num(Num::Int) | T::Zero => Kind::Int,
        T::Num(Num::Decimal) => Kind::Decimal,
        T::Num(Num::Percent) => Kind::Percent,
        T::Money { .. } => Kind::Money,
        T::Price { .. } => Kind::Price,
        T::Qty { .. } => Kind::Qty,
        T::Duration => Kind::Duration,
        T::Date => Kind::Date,
        T::DateTime => Kind::DateTime,
        T::DateRange => Kind::DateRange,
        _ => return None,
    })
}

struct ValueMember {
    name: &'static str,
    sig: &'static str,
    doc: &'static str,
    kinds: &'static [Kind],
}

use Kind::*;

/// The methods and fields of values ("Methods of values" in site/reference/expressions.md);
/// each one is checked on each kind it lists (`value_members_check` below).
const VALUE_MEMBERS: &[ValueMember] = &[
    ValueMember { name: "len", sig: "len()", doc: "the number of characters", kinds: &[Text] },
    ValueMember { name: "upper", sig: "upper()", doc: "in capitals", kinds: &[Text] },
    ValueMember { name: "lower", sig: "lower()", doc: "in small letters", kinds: &[Text] },
    ValueMember { name: "trim", sig: "trim()", doc: "without spaces at the ends", kinds: &[Text] },
    ValueMember { name: "take", sig: "take(n)", doc: "the first `n` characters", kinds: &[Text] },
    ValueMember { name: "initials", sig: "initials()", doc: "the first letter of each word", kinds: &[Text] },
    ValueMember { name: "starts_with", sig: "starts_with(t)", doc: "`Bool`", kinds: &[Text] },
    ValueMember { name: "ends_with", sig: "ends_with(t)", doc: "`Bool`", kinds: &[Text] },
    ValueMember { name: "contains", sig: "contains(t)", doc: "`Bool`", kinds: &[Text] },
    ValueMember { name: "sequence_part", sig: "sequence_part()", doc: "the number after the last `/`: `\"FT/2026/00042\".sequence_part()` is `42`", kinds: &[Text] },
    ValueMember { name: "round", sig: "round() · round(n) · round(step=0.05)", doc: "rounded: an amount to its currency's decimals, a `Decimal` or a `Percent` to 2 (or `n`) decimals, an amount to a multiple of `step`", kinds: &[Money, Price, Qty, Decimal, Percent] },
    ValueMember { name: "round_up", sig: "round_up()", doc: "rounded upwards to the unit's precision", kinds: &[Qty] },
    ValueMember { name: "abs", sig: "abs()", doc: "the absolute value", kinds: &[Money, Price, Qty, Int, Decimal] },
    ValueMember { name: "to", sig: "to(unit)", doc: "converted to another unit", kinds: &[Qty] },
    ValueMember { name: "as_percent", sig: "as_percent()", doc: "the same number as a `Percent`: `0.25.as_percent()` is `25%`", kinds: &[Decimal, Int, Percent] },
    ValueMember { name: "raw", sig: "raw", doc: "the bare number", kinds: &[Money, Price, Qty, Int, Decimal, Percent] },
    ValueMember { name: "currency", sig: "currency", doc: "the `Currency` record", kinds: &[Money] },
    ValueMember { name: "year", sig: "year", doc: "`Int`", kinds: &[Date, DateTime] },
    ValueMember { name: "month", sig: "month", doc: "the year and month: `2026-11-21.month == 2026-11`", kinds: &[Date, DateTime] },
    ValueMember { name: "weekday", sig: "weekday", doc: "the day of the week, `Int`", kinds: &[Date, DateTime] },
    ValueMember { name: "date", sig: "date", doc: "the `Date`", kinds: &[DateTime] },
    ValueMember { name: "hour", sig: "hour", doc: "`Int`", kinds: &[DateTime] },
    ValueMember { name: "minute", sig: "minute", doc: "`Int`", kinds: &[DateTime] },
    ValueMember { name: "start_of_month", sig: "start_of_month()", doc: "the first day of the month, at 00:00:00", kinds: &[Date, DateTime] },
    ValueMember { name: "end_of_month", sig: "end_of_month()", doc: "the last day of the month, at 23:59:59", kinds: &[Date, DateTime] },
    ValueMember { name: "contains", sig: "contains(d)", doc: "`d` is in the range (also `d in range`)", kinds: &[DateRange] },
];

#[cfg(all(test, feature = "private-tests"))]
#[rustfmt::skip]
#[path = "../../../../core-tests/crates/typerule-lsp/src/complete.tests.rs"]
mod tests;
