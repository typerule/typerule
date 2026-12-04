//! Records read from and written to an external format: `record ShopOrder from json:`,
//! `record Invoice from xml:`, `record PosRow from csv(sep=";"):`, `record CbiRow from fixed:`,
//! `record StripeCharge from form:` (a form, `form`).
//!
//! A document (JSON, XML) is one record: `ShopOrder.parse(text)` reads it, `order.json()` and
//! `invoice.xml()` write it. A file of rows (CSV, fixed-width) is a list of records:
//! `PosRow.parse_rows(text)` reads every row, `rows.csv()` and `rows.fixed()` write the file.
//! All of them are pure: the same text gives the same records and the same records the same
//! text, so they can be used in functions, in tests and to build what an `outbound` sends.
//!
//! Where a field is in each format is in `typerule_ir::formats`; how each format reads and
//! writes is in its module (`xml`, `csv`, `fixed`; JSON below). The types a field may have:
//!
//! | Type | JSON | XML, CSV, fixed-width (text) |
//! |---|---|---|
//! | `Text`, `Code`, `Email`, `Phone`, `VatNumber`, `Barcode` | a string (a number is read as its text, for ids too large for a number) | the text |
//! | `Int` | an integer (or a string of one) | `-42` |
//! | `Decimal` | a number, written exactly; read from a number or a string | `12.50` (CSV: with its `decimal` separator; fixed: the last `decimals` digits) |
//! | `Bool` | `true` / `false` | `true` / `false` (read: also `1` / `0`; fixed: `1` / `0`); `format "S/N"` names them |
//! | `Date`, `DateTime` | `"2026-11-27"`, `"2026-11-27T10:14:03Z"` (an instant without a zone is read as UTC) | the same, or `format "%d/%m/%Y"` |
//! | an enum | the name of the variant | the name of the variant |
//! | another record of the format | an object | XML: an element |
//! | `[T]` | an array | XML: repeated elements |
//! | `T?` | missing or `null` when none | missing (XML) or empty (CSV, fixed) when none |
//!
//! `format "…"` (a date's pattern, or the text of true and false) and `decimals N` (the
//! decimals a number is written with) apply in every format.

mod csv;
pub(crate) mod ebcdic;
mod fixed;
mod form;
pub mod multipart;
#[cfg(all(test, feature = "private-tests"))]
#[rustfmt::skip]
#[path = "../../../../core-tests/crates/typerule-runtime/src/formats/tests.rs"]
mod tests;
mod xml;

use crate::value::V;
use chrono::{NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;
use serde_json::Value as J;
use std::rc::Rc;
use std::str::FromStr;
use typerule_ir::{Entity, Field, Model};

pub use typerule_ir::formats::{kind, place, Encoding, Kind, FORMATS};
pub use xml::{soap_fault, MAX_BYTES as XML_MAX_BYTES, MAX_DEPTH as XML_MAX_DEPTH, SOAP11, SOAP12};

pub(crate) fn record<'m>(m: &'m Model, name: &str) -> Result<&'m Entity, String> {
    m.entity(name)
        .filter(|e| e.format.is_some())
        .ok_or_else(|| format!("`{name}` is not a record `from` a format"))
}

/// The format of a record.
fn format_of<'m>(m: &'m Model, rec: &str) -> Result<&'m str, String> {
    Ok(record(m, rec)?.format.as_deref().unwrap_or("json"))
}

/// The options of a record's format (the checker refused wrong ones).
fn options(e: &Entity) -> Result<typerule_ir::formats::Options, String> {
    typerule_ir::formats::options(e).map_err(|(_, why)| why)
}

/// A field's value in a record, none when it is not set.
pub(crate) fn field_value(fields: &[(String, V)], f: &Field) -> V {
    fields
        .iter()
        .find(|(n, _)| n == &f.name)
        .map(|(_, v)| v.clone())
        .unwrap_or(V::None)
}

/// A record read: its fields in the order of the declaration, as a constructor makes them
/// (the formulas none, computed when read), so that it equals the same record built in code.
fn new_record(m: &Model, rec: &str, mut read: Vec<(String, V)>) -> V {
    let mut fields = Vec::with_capacity(read.len());
    if let Some(e) = m.entity(rec) {
        for f in m.all_fields(e) {
            let v = match read.iter().position(|(n, _)| n == &f.name) {
                Some(i) => read.swap_remove(i).1,
                None => V::None,
            };
            fields.push((f.name.clone(), v));
        }
    }
    fields.extend(read);
    V::Rec {
        ent: Rc::from(rec),
        fields: Rc::new(fields),
    }
}

// ---- documents and files, whatever the format --------------------------------------------

/// Reads a document (a record `from json` or `from xml`).
pub fn parse(m: &Model, rec: &str, text: &str) -> Result<V, String> {
    match format_of(m, rec)? {
        "xml" => xml::parse(m, rec, text),
        "json" => parse_json(m, rec, text),
        "form" => read_record(m, rec, &form::to_json(text)?, rec, "form"),
        f => Err(format!(
            "{} is read row by row: `{rec}.parse_rows(text)`",
            typerule_ir::formats::title(f)
        )),
    }
}

/// Writes a document (a record `from json` or `from xml`), with the content type it is sent
/// with.
pub fn render(m: &Model, v: &V) -> Result<(String, &'static str), String> {
    let V::Rec { ent, .. } = v else {
        return Err(format!("{v} is not a record `from` a format"));
    };
    match format_of(m, ent)? {
        "xml" => Ok((xml::render(m, v)?, "application/xml")),
        "json" => Ok((render_json(m, v)?, "application/json")),
        "form" => Ok((form::render(m, v)?, "application/x-www-form-urlencoded")),
        f => Err(format!(
            "a record `from {f}` is a row: the file is written from the list of its rows"
        )),
    }
}

/// Reads every row of a file (a record `from csv` or `from fixed`) as a list of records.
pub fn parse_rows(m: &Model, rec: &str, text: &str) -> Result<V, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    match format_of(m, rec)? {
        "csv" => csv::parse_rows(m, rec, text),
        "fixed" => fixed::parse_rows(m, rec, text),
        _ => Err(format!("`{rec}` is one document: `{rec}.parse(text)`")),
    }
}

/// Writes rows of a record `from csv` or `from fixed` as a file (the header included).
pub fn render_rows(m: &Model, rec: &str, rows: &[V]) -> Result<String, String> {
    for (i, r) in rows.iter().enumerate() {
        match r {
            V::Rec { ent, .. } if &**ent == rec => {}
            other => return Err(format!("row {}: {other} is not a `{rec}`", i + 1)),
        }
    }
    match format_of(m, rec)? {
        "csv" => csv::render_rows(m, rec, rows),
        "fixed" => fixed::render_rows(m, rec, rows),
        _ => Err(format!("`{rec}` is one document, not a row of a file")),
    }
}

/// Reads the bytes of a file of rows: decoded with the record's `encoding`, then
/// `parse_rows`. For the hosts that receive files as bytes.
pub fn parse_rows_bytes(m: &Model, rec: &str, bytes: &[u8]) -> Result<V, String> {
    let mut out = Vec::new();
    for (_, row) in read_rows(m, rec, bytes)? {
        out.push(row?);
    }
    Ok(V::List(Rc::new(out)))
}

/// Reads each row of the bytes of a file on its own: its line (its record, in EBCDIC), and
/// the record or what is wrong with it; an error of the whole file (not in its encoding, a
/// column missing from the header) is the outer one. What an inbound reports of a file.
pub fn read_rows(m: &Model, rec: &str, bytes: &[u8]) -> Result<Rows, String> {
    let e = record(m, rec)?;
    let enc = options(e)?.encoding;
    let fmt = format_of(m, rec)?;
    if fmt == "fixed" && ebcdic::page(enc).is_some() {
        return fixed::parse_each_bytes(m, rec, bytes);
    }
    let text = decode(bytes, enc)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    match fmt {
        "csv" => csv::parse_each(m, rec, text),
        "fixed" => fixed::parse_each(m, rec, text),
        _ => Err(format!("`{rec}` is one document: `{rec}.parse(text)`")),
    }
}

/// Each row of a file on its own: its line (or record), and the record or what is wrong.
pub type Rows = Vec<(usize, Result<V, String>)>;

/// Writes rows as the bytes of the file, in the record's `encoding`.
pub fn render_rows_bytes(m: &Model, rec: &str, rows: &[V]) -> Result<Vec<u8>, String> {
    let enc = options(record(m, rec)?)?.encoding;
    if format_of(m, rec)? == "fixed" && ebcdic::page(enc).is_some() {
        for (i, r) in rows.iter().enumerate() {
            match r {
                V::Rec { ent, .. } if &**ent == rec => {}
                other => return Err(format!("row {}: {other} is not a `{rec}`", i + 1)),
            }
        }
        return fixed::render_bytes(m, rec, rows);
    }
    encode(&render_rows(m, rec, rows)?, enc)
}

/// The text of a file's bytes. UTF-8 must be valid (a byte that is not says its line);
/// latin1 (ISO-8859-1) and EBCDIC are one character per byte.
pub fn decode(bytes: &[u8], enc: Encoding) -> Result<String, String> {
    match enc {
        Encoding::Utf8 => String::from_utf8(bytes.to_vec()).map_err(|e| {
            let at = e.utf8_error().valid_up_to();
            let line = bytes[..at].iter().filter(|b| **b == b'\n').count() + 1;
            format!("line {line}: not UTF-8 (a file in latin1 says `encoding=\"latin1\"`)")
        }),
        Encoding::Latin1 => Ok(bytes.iter().map(|b| *b as char).collect()),
        Encoding::Ebcdic(page) => Ok(ebcdic::decode(page, bytes)),
    }
}

/// The bytes of a text in an encoding: latin1 refuses a character after U+00FF, EBCDIC one
/// its code page does not have.
pub fn encode(text: &str, enc: Encoding) -> Result<Vec<u8>, String> {
    match enc {
        Encoding::Utf8 => Ok(text.as_bytes().to_vec()),
        Encoding::Latin1 => {
            let mut out = Vec::with_capacity(text.len());
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    out.push(b'\n');
                }
                for c in line.chars() {
                    match u8::try_from(u32::from(c)) {
                        Ok(b) => out.push(b),
                        Err(_) => {
                            return Err(format!(
                                "line {}: `{c}` cannot be written in latin1 (ISO-8859-1)",
                                i + 1
                            ))
                        }
                    }
                }
            }
            Ok(out)
        }
        Encoding::Ebcdic(page) => ebcdic::encode(page, text)
            .map_err(|c| format!("`{c}` cannot be written in {}", enc.name())),
    }
}

/// A cell that the encoding of its file cannot hold.
fn encodable(s: &str, enc: Encoding) -> Result<(), String> {
    match enc {
        Encoding::Latin1 => match s.chars().find(|c| u32::from(*c) > 0xFF) {
            Some(c) => Err(format!("`{c}` cannot be written in latin1 (ISO-8859-1)")),
            None => Ok(()),
        },
        Encoding::Ebcdic(page) => match s.chars().find(|c| ebcdic::byte_of(page, *c).is_none()) {
            Some(c) => Err(format!("`{c}` cannot be written in {}", enc.name())),
            None => Ok(()),
        },
        Encoding::Utf8 => Ok(()),
    }
}

// ---- values as text (XML, CSV, fixed-width) ----------------------------------------------

/// Reads one value written as text (not a list, an optional or a record): `decimal` is the
/// decimal separator. The error says what was expected and what was found.
fn read_scalar(m: &Model, k: &Kind, s: &str, f: &Field, decimal: char) -> Result<V, String> {
    if let Kind::Text = k {
        return Ok(V::Text(Rc::from(s)));
    }
    let t = s.trim();
    let bad = |what: &str| Err(format!("{what} was expected, not `{t}`"));
    match k {
        Kind::Int => match t.strip_prefix('+').unwrap_or(t).parse::<i64>() {
            Ok(i) => Ok(V::Int(i)),
            Err(_) => bad("an integer"),
        },
        Kind::Decimal => {
            let normal = if decimal == '.' {
                t.to_string()
            } else if t.contains('.') {
                return Err(format!(
                    "a number with `{decimal}` before the decimals was expected, not `{t}`"
                ));
            } else {
                t.replace(decimal, ".")
            };
            match Decimal::from_str(normal.strip_prefix('+').unwrap_or(&normal)) {
                Ok(d) => Ok(V::Dec(d)),
                Err(_) => bad("a number"),
            }
        }
        Kind::Bool => match &f.pattern {
            Some(p) => {
                let (yes, no) = p.split_once('/').unwrap_or((p, ""));
                if t.eq_ignore_ascii_case(yes) {
                    Ok(V::Bool(true))
                } else if t.eq_ignore_ascii_case(no) {
                    Ok(V::Bool(false))
                } else {
                    bad(&format!("`{yes}` or `{no}`"))
                }
            }
            None => match t.to_ascii_lowercase().as_str() {
                "true" | "1" => Ok(V::Bool(true)),
                "false" | "0" => Ok(V::Bool(false)),
                _ => bad("true or false"),
            },
        },
        Kind::Date => {
            let p = f.pattern.as_deref().unwrap_or("%Y-%m-%d");
            match NaiveDate::parse_from_str(t, p) {
                Ok(d) => Ok(V::Date(d)),
                Err(_) => bad(&format!("a date ({})", example_date(p))),
            }
        }
        Kind::DateTime => {
            let v = match &f.pattern {
                Some(p) => NaiveDateTime::parse_from_str(t, p).ok(),
                None => datetime(t),
            };
            match v {
                Some(v) => Ok(V::DateTime(v)),
                None => bad(&format!(
                    "an instant ({})",
                    f.pattern
                        .as_deref()
                        .map_or("2026-11-27T10:14:03Z".to_string(), example_datetime)
                )),
            }
        }
        Kind::Enum(name) => variant(m, name, t),
        Kind::Text
        | Kind::Record(_)
        | Kind::List(_)
        | Kind::Optional(_)
        | Kind::Map(_)
        | Kind::Json
        | Kind::Union(_) => Err("one value was expected".into()),
    }
}

/// A variant of an enum by its text: its `= "…"`, else its name.
fn variant(m: &Model, name: &str, s: &str) -> Result<V, String> {
    let e = m.enum_def(name);
    let Some(v) = e.and_then(|e| typerule_ir::formats::variant_of(e, s)) else {
        let known: Vec<&str> = e
            .map(|e| {
                e.variants
                    .iter()
                    .map(|v| v.value.as_deref().unwrap_or(&v.name))
                    .collect()
            })
            .unwrap_or_default();
        return Err(format!(
            "`{s}` is not a value of {name} ({})",
            known.join(", ")
        ));
    };
    Ok(V::Variant {
        name: Rc::from(v.name.as_str()),
        fields: Rc::new(Vec::new()),
    })
}

fn example_date(p: &str) -> String {
    NaiveDate::from_ymd_opt(2026, 11, 27)
        .map(|d| d.format(p).to_string())
        .unwrap_or_default()
}

fn example_datetime(p: &str) -> String {
    NaiveDate::from_ymd_opt(2026, 11, 27)
        .and_then(|d| d.and_hms_opt(10, 14, 3))
        .map(|d| d.format(p).to_string())
        .unwrap_or_default()
}

/// Writes one value as text (not a list, an optional or a record).
fn write_scalar(m: &Model, k: &Kind, v: &V, f: &Field, decimal: char) -> Result<String, String> {
    Ok(match (k, v) {
        (Kind::Decimal, V::Dec(d) | V::Pct(d)) => decimal_text(*d, f.decimals, decimal)?,
        (Kind::Decimal, V::Int(i)) => decimal_text(Decimal::from(*i), f.decimals, decimal)?,
        (Kind::Bool, V::Bool(b)) => match &f.pattern {
            Some(p) => {
                let (yes, no) = p.split_once('/').unwrap_or((p, ""));
                if *b { yes } else { no }.to_string()
            }
            None => b.to_string(),
        },
        (Kind::Date, V::Date(d)) => d
            .format(f.pattern.as_deref().unwrap_or("%Y-%m-%d"))
            .to_string(),
        (Kind::DateTime, V::DateTime(t)) => t
            .format(f.pattern.as_deref().unwrap_or("%Y-%m-%dT%H:%M:%SZ"))
            .to_string(),
        (_, V::Text(t)) => t.to_string(),
        (Kind::Enum(en), V::Variant { name, .. }) => {
            typerule_ir::formats::variant_text(m, en, name).to_string()
        }
        (_, V::Variant { name, .. }) => name.to_string(),
        (_, V::None) => return Err("missing".into()),
        (_, other) => other.to_string(),
    })
}

/// A number as text: with `decimals`, exactly that many (a number with more is refused, not
/// rounded); `decimal` is the separator.
fn decimal_text(d: Decimal, decimals: Option<u32>, decimal: char) -> Result<String, String> {
    let s = match decimals {
        None => d.normalize().to_string(),
        Some(n) => fixed_scale(d, n)?.to_string(),
    };
    Ok(if decimal == '.' {
        s
    } else {
        s.replace('.', &decimal.to_string())
    })
}

/// The number with exactly `n` decimals, refused when it has more.
fn fixed_scale(d: Decimal, n: u32) -> Result<Decimal, String> {
    if d.normalize().scale() > n {
        return Err(format!(
            "{} has more than {n} decimals (round it first)",
            d.normalize()
        ));
    }
    let mut x = d;
    x.rescale(n);
    Ok(x)
}

// ---- files read with a record ------------------------------------------------------------

/// A file read with a record (base64 in a document, a part of a form): its bytes go to the
/// store of files, the field names it by its hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadFile {
    pub hash: String,
    pub name: String,
    /// the type the sender said; none: told from the bytes where they are kept
    pub ctype: Option<String>,
    pub bytes: Vec<u8>,
}

impl ReadFile {
    pub fn of(bytes: Vec<u8>, name: &str, ctype: Option<String>) -> ReadFile {
        use sha2::Digest as _;
        ReadFile {
            hash: hex(&sha2::Sha256::digest(&bytes)),
            name: name.to_string(),
            ctype,
            bytes,
        }
    }

    /// What a `File` field holds for it.
    pub fn reference(&self) -> String {
        format!("sha256:{}", self.hash)
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The hash a `File` value names (`sha256:<hex>`), if it names one.
pub fn file_hash(v: &str) -> Option<&str> {
    let h = v.strip_prefix("sha256:")?;
    (h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())).then_some(h)
}

/// A file of a value read: a `data:` URL (a part of a form), or base64 (a document).
fn read_file(text: &str, field: &str) -> Result<ReadFile, String> {
    let b64 = base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    if let Some(rest) = text.strip_prefix("data:") {
        let (meta, data) = rest.split_once(',').ok_or("a data URL without data")?;
        let mut ctype = None;
        let mut name = field.to_string();
        for (i, p) in meta.split(';').enumerate() {
            if i == 0 && !p.is_empty() {
                ctype = Some(p.to_string());
            } else if let Some(n) = p.strip_prefix("name=") {
                name = percent_decoded(n);
            }
        }
        let bytes = b64
            .decode(data)
            .map_err(|_| "a data URL that is not base64")?;
        return Ok(ReadFile::of(bytes, &name, ctype));
    }
    let clean: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = b64
        .decode(clean.as_bytes())
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(clean.as_bytes()))
        .map_err(|_| format!("`{field}` is a file: base64 was expected"))?;
    Ok(ReadFile::of(bytes, field, None))
}

fn percent_decoded(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(x) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(x);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// What precedes the reference of a file in a document to send (a character of private use,
/// in no text of a person): the server puts the file's bytes there, in base64.
pub const FILE_MARK: char = '\u{E000}';

/// A record to send with the reference of each file of its `File` fields marked.
pub fn mark_files(m: &Model, v: V) -> V {
    let V::Rec {
        ent,
        fields: values,
    } = v
    else {
        return v;
    };
    let Some(e) = m.entity(&ent).filter(|e| e.format.is_some()) else {
        return V::Rec {
            ent,
            fields: values,
        };
    };
    let mark = |x: V, file: bool| -> V {
        match x {
            V::Text(t) if file && file_hash(&t).is_some() => {
                V::Text(Rc::from(format!("{FILE_MARK}{t}").as_str()))
            }
            V::Rec { .. } => mark_files(m, x),
            other => other,
        }
    };
    let new: Vec<(String, V)> = values
        .iter()
        .map(|(name, val)| {
            let file = e
                .field(name)
                .or_else(|| m.find_field(e, name))
                .and_then(|f| f.ty.as_ref())
                .is_some_and(typerule_ir::formats::is_file);
            let val = match val.clone() {
                V::List(items) => V::List(Rc::new(
                    items.iter().map(|x| mark(x.clone(), file)).collect(),
                )),
                x => mark(x, file),
            };
            (name.clone(), val)
        })
        .collect();
    V::Rec {
        ent,
        fields: Rc::new(new),
    }
}

/// The files of a record read (its `File` fields, in records inside it too): each field set
/// to the reference of its file, and the files, to keep before the code reads them.
pub fn take_files(m: &Model, v: V) -> Result<(V, Vec<ReadFile>), String> {
    let mut out = Vec::new();
    let v = take(m, v, &mut out)?;
    Ok((v, out))
}

fn take(m: &Model, v: V, out: &mut Vec<ReadFile>) -> Result<V, String> {
    match v {
        V::Rec {
            ent,
            fields: values,
        } => {
            let Some(e) = m.entity(&ent).filter(|e| e.format.is_some()) else {
                return Ok(V::Rec {
                    ent,
                    fields: values,
                });
            };
            let mut new = Vec::with_capacity(values.len());
            for (name, val) in values.iter() {
                let f = e.field(name).or_else(|| m.find_field(e, name));
                let file = f
                    .and_then(|f| f.ty.as_ref())
                    .is_some_and(typerule_ir::formats::is_file);
                let one = |x: V, out: &mut Vec<ReadFile>| -> Result<V, String> {
                    match x {
                        V::Text(t) if file && file_hash(&t).is_none() => {
                            let r =
                                read_file(&t, name).map_err(|e| format!("{ent}.{name}: {e}"))?;
                            let refr = r.reference();
                            out.push(r);
                            Ok(V::Text(Rc::from(refr.as_str())))
                        }
                        V::Rec { .. } => take(m, x, out),
                        other => Ok(other),
                    }
                };
                let val = match val.clone() {
                    V::List(items) => {
                        let mut l = Vec::with_capacity(items.len());
                        for x in items.iter() {
                            l.push(one(x.clone(), out)?);
                        }
                        V::List(Rc::new(l))
                    }
                    x => one(x, out)?,
                };
                new.push((name.clone(), val));
            }
            Ok(V::Rec {
                ent,
                fields: Rc::new(new),
            })
        }
        other => Ok(other),
    }
}

// ---- JSON ----------------------------------------------------------------------------------

/// Reads a JSON document into a record of `rec`.
/// A message received as the record `rec`: a document (`from json`, `from xml`) is one
/// record; a file of rows (`from csv`, `from fixed`) is the list of its rows, read from its
/// bytes in the record's encoding.
pub fn read_message(m: &Model, rec: &str, body: &[u8]) -> Result<V, String> {
    let rows = m
        .entity(rec)
        .is_some_and(|e| matches!(e.format.as_deref(), Some("csv" | "fixed")));
    if rows {
        return parse_rows_bytes(m, rec, body);
    }
    if m.entity(rec)
        .is_some_and(|e| e.format.as_deref() == Some("multipart"))
    {
        return multipart::read(m, rec, body);
    }
    let text =
        std::str::from_utf8(body).map_err(|_| "the message is not text (UTF-8)".to_string())?;
    parse(m, rec, text)
}

pub fn parse_json(m: &Model, rec: &str, text: &str) -> Result<V, String> {
    let doc: J = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
    read_record(m, rec, &doc, rec, "json")
}

/// A record of a document read as JSON (`fmt`: `json`, or `form`, whose keys were made a tree).
/// A step of a field's place in a JSON document: a key, or `links[rel=next]`, the item of the
/// list `links` whose `rel` is `next` (PayPal's and HAL's links).
pub fn json_step<'a>(c: &'a J, k: &str) -> Option<&'a J> {
    let Some((name, sel)) = k.split_once('[').filter(|_| k.ends_with(']')) else {
        return c.get(k);
    };
    let (f, v) = sel.trim_end_matches(']').split_once('=')?;
    c.get(name)?
        .as_array()?
        .iter()
        .find(|x| x.get(f).and_then(|y| y.as_str()) == Some(v))
}

/// The value at a field's place: its keys one after the other, a key that has dots of its own
/// (Graph's `@odata.nextLink`) taken whole when the document has it.
pub fn json_walk<'a>(doc: &'a J, keys: &[String]) -> Option<&'a J> {
    if keys.is_empty() {
        return Some(doc);
    }
    (1..=keys.len()).rev().find_map(|n| {
        let next = json_step(doc, &keys[..n].join("."))?;
        json_walk(next, &keys[n..])
    })
}

fn read_record(m: &Model, rec: &str, doc: &J, at: &str, fmt: &str) -> Result<V, String> {
    let e = record(m, rec)?;
    if !doc.is_object() {
        return Err(format!("{at}: an object was expected"));
    }
    let mut fields = Vec::new();
    for f in typerule_ir::formats::fields(m, e) {
        let Some(ty) = &f.ty else { continue };
        let keys = place(f);
        let cur = json_walk(doc, &keys);
        let k = kind(m, ty, fmt)?;
        let here = format!("{at}.{}", keys.join("."));
        let v = read(m, &k, f, cur.unwrap_or(&J::Null), &here, fmt)?;
        fields.push((f.name.clone(), v));
    }
    Ok(new_record(m, rec, fields))
}

fn read(m: &Model, k: &Kind, f: &Field, j: &J, at: &str, fmt: &str) -> Result<V, String> {
    if let Kind::Optional(inner) = k {
        return if j.is_null() {
            Ok(V::None)
        } else {
            read(m, inner, f, j, at, fmt)
        };
    }
    if j.is_null() {
        return Err(format!("{at}: missing"));
    }
    // `key "id"`: the id alone, or the object with its id under the key
    if let Some(key) = &f.id_key {
        match k {
            Kind::Text if j.is_object() => {
                let id = j.get(key).unwrap_or(&J::Null);
                return read(m, k, f, id, &format!("{at}.{key}"), fmt);
            }
            Kind::Record(_) | Kind::Union(_) if !j.is_object() => return Ok(V::None),
            _ => {}
        }
    }
    let bad = |what: &str| Err(format!("{at}: {what} was expected, not {j}"));
    // `format "base64"`: a text in base64 holding the value, JSON (a record, a list) or text
    if f.pattern.as_deref() == Some("base64") {
        let Some(t) = j.as_str() else {
            return bad("text in base64");
        };
        let decoded = unbase64(t).ok_or(format!("{at}: not base64 of UTF-8 text"))?;
        let plain = Field {
            pattern: None,
            ..f.clone()
        };
        if matches!(k, Kind::Text) {
            return read(m, k, &plain, &J::String(decoded), at, fmt);
        }
        let inner: J = serde_json::from_str(&decoded)
            .map_err(|e| format!("{at}: the base64 text is not JSON: {e}"))?;
        return read(m, k, &plain, &inner, at, fmt);
    }
    // a date or a boolean written with a `format` is a string of it
    if f.pattern.is_some() && matches!(k, Kind::Date | Kind::DateTime | Kind::Bool) {
        return match j.as_str() {
            Some(s) => read_scalar(m, k, s, f, '.').map_err(|e| format!("{at}: {e}")),
            None => bad("text"),
        };
    }
    match k {
        Kind::Text => match j {
            J::String(s) => Ok(V::Text(Rc::from(s.as_str()))),
            J::Number(n) => Ok(V::Text(Rc::from(n.to_string().as_str()))),
            _ => bad("text"),
        },
        Kind::Int => match j {
            J::Number(n) if n.as_i64().is_some() => Ok(V::Int(n.as_i64().unwrap())),
            J::String(s) if s.trim().parse::<i64>().is_ok() => {
                Ok(V::Int(s.trim().parse().unwrap()))
            }
            _ => bad("an integer"),
        },
        Kind::Decimal => {
            let text = match j {
                J::Number(n) => n.to_string(),
                J::String(s) => s.trim().to_string(),
                _ => return bad("a number"),
            };
            Decimal::from_str(&text)
                .or_else(|_| Decimal::from_scientific(&text))
                .map(V::Dec)
                .or_else(|_| bad("a number"))
        }
        Kind::Bool => match j {
            J::Bool(b) => Ok(V::Bool(*b)),
            // a form has text only
            J::String(s) if fmt == "form" && matches!(s.as_str(), "true" | "1") => {
                Ok(V::Bool(true))
            }
            J::String(s) if fmt == "form" && matches!(s.as_str(), "false" | "0") => {
                Ok(V::Bool(false))
            }
            _ => bad("true or false"),
        },
        Kind::Date => match j
            .as_str()
            .and_then(|s| NaiveDate::parse_from_str(s.get(..10).unwrap_or(s), "%Y-%m-%d").ok())
        {
            Some(d) => Ok(V::Date(d)),
            None => bad("a date (2026-11-27)"),
        },
        Kind::DateTime => match j.as_str().and_then(datetime) {
            Some(t) => Ok(V::DateTime(t)),
            None => bad("an instant (2026-11-27T10:14:03Z)"),
        },
        Kind::Enum(name) => {
            let Some(s) = j.as_str() else {
                return bad("text");
            };
            variant(m, name, s).map_err(|e| format!("{at}: {e}"))
        }
        Kind::Record(r) => read_record(m, r, j, at, fmt),
        Kind::Map(inner) => match j {
            J::Object(o) => Ok(V::Map(Rc::new(
                o.iter()
                    .map(|(key, x)| {
                        read(m, inner, f, x, &format!("{at}.{key}"), fmt)
                            .map(|v| (Rc::from(key.as_str()), v))
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ))),
            _ => bad("an object"),
        },
        Kind::Json => Ok(V::Json(Rc::new(j.clone()))),
        Kind::Union(name) => read_union(m, name, j, at, fmt),
        Kind::List(inner) => match j {
            J::Array(a) => Ok(V::List(Rc::new(
                a.iter()
                    .enumerate()
                    .map(|(i, x)| read(m, inner, f, x, &format!("{at}[{i}]"), fmt))
                    .collect::<Result<Vec<_>, _>>()?,
            ))),
            _ => bad("a list"),
        },
        Kind::Optional(_) => unreachable!(),
    }
}

/// A value of an enum `from json by "type"`: the variant whose text is at `by`, its record
/// read from the whole object.
fn read_union(m: &Model, name: &str, j: &J, at: &str, fmt: &str) -> Result<V, String> {
    let e = m
        .enum_def(name)
        .ok_or_else(|| format!("`{name}` is not an enum"))?;
    if !j.is_object() {
        return Err(format!("{at}: an object was expected, not {j}"));
    }
    let by = e.by.as_deref().unwrap_or("type");
    let keys: Vec<String> = by.split('.').map(str::to_string).collect();
    let tag = match json_walk(j, &keys) {
        Some(J::String(t)) => t.clone(),
        Some(J::Number(n)) => n.to_string(),
        _ => {
            return Err(format!(
                "{at}.{by}: missing: it says which {name} the object is"
            ))
        }
    };
    let Some(v) = typerule_ir::formats::variant_of(e, &tag) else {
        let known: Vec<&str> = e
            .variants
            .iter()
            .filter_map(|v| v.value.as_deref())
            .collect();
        return Err(format!(
            "{at}.{by}: `{tag}` is not one of {name} ({})",
            known.join(", ")
        ));
    };
    let mut fields = Vec::new();
    if let Some((_, ty)) = v.fields.first() {
        fields.push(match kind(m, ty, fmt)? {
            Kind::Json => V::Json(Rc::new(j.clone())),
            Kind::Record(r) => read_record(m, &r, j, at, fmt)?,
            _ => {
                return Err(format!(
                    "`{}` holds a record `from {fmt}` or a Json",
                    v.name
                ))
            }
        });
    }
    Ok(V::Variant {
        name: Rc::from(v.name.as_str()),
        fields: Rc::new(fields),
    })
}

/// An instant as text: RFC 3339 with its zone, or without one (UTC).
fn datetime(s: &str) -> Option<NaiveDateTime> {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|t| t.naive_utc())
        .ok()
        .or_else(|| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f").ok())
        .or_else(|| NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").ok())
}

/// Writes a record of a `from json` record type as a JSON document.
pub fn render_json(m: &Model, v: &V) -> Result<String, String> {
    let mut out = String::new();
    write_value(m, None, None, v, &mut out)?;
    Ok(out)
}

pub(crate) fn write_value(
    m: &Model,
    k: Option<&Kind>,
    f: Option<&Field>,
    v: &V,
    out: &mut String,
) -> Result<(), String> {
    let s = |out: &mut String, t: &str| out.push_str(&serde_json::to_string(t).unwrap_or_default());
    let pattern = f.and_then(|f| f.pattern.as_ref());
    // `format "base64"`: the value (its JSON, or its text) written in base64, as it is read
    if pattern.is_some_and(|p| p == "base64") && !matches!(v, V::None) {
        use base64::Engine as _;
        let plain = f.map(|f| Field {
            pattern: None,
            ..f.clone()
        });
        let raw = match v {
            V::Text(t) => t.to_string(),
            _ => {
                let mut inner = String::new();
                write_value(m, k, plain.as_ref(), v, &mut inner)?;
                inner
            }
        };
        s(out, &base64::engine::general_purpose::STANDARD.encode(raw));
        return Ok(());
    }
    // `format "text"`: a number written as a string (`"10.00"`)
    let as_text = pattern.is_some_and(|p| p == "text");
    match v {
        V::None => out.push_str("null"),
        V::Int(i) if as_text => match f.and_then(|f| f.decimals) {
            Some(n) => s(out, &fixed_scale(Decimal::from(*i), n)?.to_string()),
            None => s(out, &i.to_string()),
        },
        V::Dec(d) | V::Pct(d) if as_text => match f.and_then(|f| f.decimals) {
            Some(n) => s(out, &fixed_scale(*d, n)?.to_string()),
            // the decimals the value has: `10.00` read is written `"10.00"`
            None => s(out, &d.to_string()),
        },
        V::Map(_) | V::List(_) | V::Set(_) if matches!(k, Some(Kind::Map(_))) => {
            let inner = match k {
                Some(Kind::Map(i)) => Some(i.unopt().clone()),
                _ => None,
            };
            let pairs = crate::value::map_pairs(v)
                .ok_or_else(|| format!("{v} is not a map of text keys"))?;
            out.push('{');
            for (i, (key, x)) in pairs.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                s(out, key);
                out.push(':');
                write_value(m, inner.as_ref(), f, x, out)?;
            }
            out.push('}');
        }
        V::Map(_) => return Err(format!("{v} is a map: write it in a field `{{Text: …}}`")),
        V::Json(j) => out.push_str(&j.to_string()),
        V::Variant { .. } if matches!(k, Some(Kind::Union(_))) => {
            let Some(Kind::Union(name)) = k else {
                unreachable!()
            };
            write_union(m, name, v, out)?;
        }
        V::Bool(b) => match pattern {
            // `format "S/N"`: the text of true and of false
            Some(p) => {
                let (yes, no) = p.split_once('/').unwrap_or((p, ""));
                s(out, if *b { yes } else { no })
            }
            None => out.push_str(if *b { "true" } else { "false" }),
        },
        V::Int(i) => {
            if matches!(k, Some(Kind::Text)) {
                s(out, &i.to_string())
            } else {
                out.push_str(&i.to_string())
            }
        }
        V::Dec(d) | V::Pct(d) => match f.and_then(|f| f.decimals) {
            Some(n) => out.push_str(&fixed_scale(*d, n)?.to_string()),
            None => out.push_str(&d.normalize().to_string()),
        },
        V::Text(t) => s(out, t),
        V::Date(d) => s(
            out,
            &d.format(pattern.map_or("%Y-%m-%d", |p| p.as_str()))
                .to_string(),
        ),
        V::DateTime(t) => s(
            out,
            &t.format(pattern.map_or("%Y-%m-%dT%H:%M:%SZ", |p| p.as_str()))
                .to_string(),
        ),
        V::Variant { name, .. } => match k {
            Some(Kind::Enum(en)) => s(out, typerule_ir::formats::variant_text(m, en, name)),
            _ => s(out, name),
        },
        V::List(items) | V::Set(items) => {
            let inner = match k {
                Some(Kind::List(i)) => Some(i.as_ref().clone()),
                _ => None,
            };
            out.push('[');
            for (i, x) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(m, inner.as_ref(), f, x, out)?;
            }
            out.push(']');
        }
        V::Rec { ent, fields } => {
            let mut tree = Tree::default();
            record_tree(m, ent, fields, &[], &mut tree)?;
            tree.write(out);
        }
        other => return Err(format!("{other} cannot be written to JSON")),
    }
    Ok(())
}

/// The places where a record holds an object expanded (`key "id"`): there the object is
/// written, not the id beside it.
pub(crate) fn expanded(m: &Model, e: &Entity, fields: &[(String, V)]) -> Vec<Vec<String>> {
    typerule_ir::formats::fields(m, e)
        .into_iter()
        .filter(|f| f.id_key.is_some() && !matches!(field_value(fields, f), V::None | V::Text(_)))
        .map(place)
        .collect()
}

/// A field of a record that is the id beside an object expanded at its place.
pub(crate) fn hidden(f: &Field, v: &V, expanded: &[Vec<String>]) -> bool {
    f.id_key.is_some() && matches!(v, V::Text(_)) && expanded.contains(&place(f))
}

/// The fields of a record into the tree of an object, but those at `skip` (the discriminator
/// of a union, written first).
fn record_tree(
    m: &Model,
    ent: &str,
    fields: &[(String, V)],
    skip: &[String],
    tree: &mut Tree,
) -> Result<(), String> {
    let e = record(m, ent)?;
    let objects = expanded(m, e, fields);
    {
        {
            // nested objects for the `at` paths, in the order of the fields
            for f in typerule_ir::formats::fields(m, e) {
                let Some(ty) = &f.ty else { continue };
                let value = field_value(fields, f);
                if hidden(f, &value, &objects) || place(f) == skip {
                    continue;
                }
                let k = kind(m, ty, "json")?;
                // an optional without a value is left out
                if matches!(value, V::None) && matches!(k, Kind::Optional(_)) {
                    continue;
                }
                let k = match k {
                    Kind::Optional(i) => *i,
                    k => k,
                };
                let mut text = String::new();
                write_value(m, Some(&k), Some(f), &value, &mut text)
                    .map_err(|e| format!("{ent}.{}: {e}", f.name))?;
                tree.put(&place(f), text);
            }
        }
    }
    Ok(())
}

/// A value of an enum `from json by "type"`: its record's object with the variant's text at
/// `by`; the variant of a `Json` as it was read.
fn write_union(m: &Model, name: &str, v: &V, out: &mut String) -> Result<(), String> {
    let V::Variant { name: vn, fields } = v else {
        return Err(format!("{v} is not a value of {name}"));
    };
    let e = m
        .enum_def(name)
        .ok_or_else(|| format!("`{name}` is not an enum"))?;
    let variant = e.variants.iter().find(|x| *x.name == **vn);
    let by: Vec<String> =
        e.by.as_deref()
            .unwrap_or("type")
            .split('.')
            .map(str::to_string)
            .collect();
    match (variant.and_then(|x| x.value.as_deref()), fields.first()) {
        (_, Some(V::Json(j))) => out.push_str(&j.to_string()),
        // the variant of the others: its record as it was read, its discriminator among its fields
        (None, Some(V::Rec { ent, fields })) => {
            let mut tree = Tree::default();
            record_tree(m, ent, fields, &[], &mut tree)?;
            tree.write(out);
        }
        (Some(tag), inner) => {
            let mut tree = Tree::default();
            tree.put(&by, serde_json::to_string(tag).unwrap_or_default());
            if let Some(V::Rec { ent, fields }) = inner {
                record_tree(m, ent, fields, &by, &mut tree)?;
            }
            tree.write(out);
        }
        (None, _) => return Err(format!("`{vn}` of {name} has no text to be written with")),
    }
    Ok(())
}

/// The keys of an object being written, each a value already written or a nested object.
#[derive(Default)]
struct Tree(Vec<(String, Node)>);

enum Node {
    Value(String),
    Object(Tree),
}

impl Tree {
    fn put(&mut self, keys: &[String], value: String) {
        let Some((first, rest)) = keys.split_first() else {
            return;
        };
        if rest.is_empty() {
            self.0.push((first.clone(), Node::Value(value)));
            return;
        }
        if let Some((_, Node::Object(t))) = self.0.iter_mut().find(|(k, _)| k == first) {
            t.put(rest, value);
            return;
        }
        let mut t = Tree::default();
        t.put(rest, value);
        self.0.push((first.clone(), Node::Object(t)));
    }

    fn write(&self, out: &mut String) {
        out.push('{');
        for (i, (k, n)) in self.0.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&serde_json::to_string(k).unwrap_or_default());
            out.push(':');
            match n {
                Node::Value(v) => out.push_str(v),
                Node::Object(t) => t.write(out),
            }
        }
        out.push('}');
    }
}

/// Base64 (standard or url-safe, padded or not, spaces ignored) of UTF-8 text.
fn unbase64(t: &str) -> Option<String> {
    use base64::engine::general_purpose as b;
    use base64::Engine as _;
    let clean: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = b::STANDARD
        .decode(&clean)
        .or_else(|_| b::URL_SAFE.decode(&clean))
        .or_else(|_| b::STANDARD_NO_PAD.decode(&clean))
        .or_else(|_| b::URL_SAFE_NO_PAD.decode(&clean))
        .ok()?; // fallback: not base64: the caller says so
    String::from_utf8(bytes).ok() // fallback: not text: the caller says so
}
