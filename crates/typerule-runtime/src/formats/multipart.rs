//! `record X from multipart:`: a form of parts (`multipart/form-data`), what uploads take
//! (DocuSign, Yousign, Drive, Sendcloud) and some senders send (a catalogue uploaded as a
//! file). A field is the part of its name, or of `at "name"`: a value as text, or a `File`
//! with its bytes, its name and its type. A list of files is the parts of one name.
//!
//! Sent, a file part is named by its reference (`sha256:<hex>`) here: the server, which holds
//! the store of files, puts its bytes in ([`assemble`]). Read, a file part becomes a `data:`
//! URL of its type, name and bytes, kept in the store by `take_files` before the code sees it.

use super::{field_value, new_record, read_scalar, record, write_scalar};
use crate::value::V;
use base64::Engine as _;
use std::rc::Rc;
use typerule_ir::formats::{fields, is_file, kind, Kind};
use typerule_ir::Model;

/// A part of a form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    /// a file's name: the part is a file
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

/// The name of a field's part.
fn part_name(f: &typerule_ir::Field) -> String {
    f.at.clone().unwrap_or_else(|| f.name.clone())
}

/// The parts of a record to send: its name, its value as text (a file: its reference), and
/// whether it is a file.
pub fn parts(m: &Model, v: &V) -> Result<Vec<(String, String, bool)>, String> {
    let V::Rec {
        ent,
        fields: values,
    } = v
    else {
        return Err(format!("{v} is not a record `from multipart`"));
    };
    let e = record(m, ent)?;
    let mut out = Vec::new();
    for f in fields(m, e) {
        let Some(ty) = &f.ty else { continue };
        let name = part_name(f);
        let value = field_value(values, f);
        let items: Vec<V> = match value {
            V::None => continue,
            V::List(l) | V::Set(l) => l.to_vec(),
            one => vec![one],
        };
        let k = kind(m, ty, "multipart")?;
        let k = match k.unopt() {
            Kind::List(i) => i.unopt().clone(),
            k => k.clone(),
        };
        for item in items {
            if is_file(ty) {
                let text = item.to_string();
                if super::file_hash(&text).is_none() {
                    return Err(format!("{ent}.{}: not a file kept (`{text}`)", f.name));
                }
                out.push((name.clone(), text, true));
            } else {
                let text = write_scalar(m, &k, &item, f, '.')
                    .map_err(|e| format!("{ent}.{}: {e}", f.name))?;
                out.push((name.clone(), text, false));
            }
        }
    }
    Ok(out)
}

/// Quoted for a header's parameter: `"` and line ends escaped as browsers do.
fn quoted(s: &str) -> String {
    s.replace('"', "%22")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// The bytes of a form of these parts, between lines of `--<boundary>`.
pub fn assemble(boundary: &str, parts: &[Part]) -> Vec<u8> {
    let mut out = Vec::new();
    for p in parts {
        out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        let mut d = format!(
            "Content-Disposition: form-data; name=\"{}\"",
            quoted(&p.name)
        );
        if let Some(f) = &p.filename {
            d.push_str(&format!("; filename=\"{}\"", quoted(f)));
        }
        out.extend_from_slice(d.as_bytes());
        out.extend_from_slice(b"\r\n");
        if let Some(t) = &p.content_type {
            out.extend_from_slice(format!("Content-Type: {t}\r\n").as_bytes());
        }
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(&p.body);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

/// A parameter of a header (`name="x"`, `filename="a.pdf"`).
fn param(header: &str, key: &str) -> Option<String> {
    header.split(';').skip(1).find_map(|p| {
        let (k, v) = p.trim().split_once('=')?;
        k.trim()
            .eq_ignore_ascii_case(key)
            .then(|| v.trim().trim_matches('"').to_string())
    })
}

/// The parts of a form's bytes; its boundary is its first line.
pub fn split(body: &[u8]) -> Result<Vec<Part>, String> {
    let first = body.split(|b| *b == b'\n').next().ok_or("an empty form")?;
    let first = first.strip_suffix(b"\r").unwrap_or(first);
    let boundary = first
        .strip_prefix(b"--")
        .filter(|b| !b.is_empty() && b.len() <= 200)
        .ok_or("not a multipart form: it does not start with its boundary (`--…`)")?;
    let mut delim = b"\r\n--".to_vec();
    delim.extend_from_slice(boundary);
    // the text after the first line, so that every part starts after a delimiter
    let mut rest = &body[first.len()..];
    let mut parts = Vec::new();
    loop {
        // after a delimiter: `--` ends the form, else a line end and a part
        if rest.starts_with(b"--") {
            break;
        }
        let Some(after) = rest
            .strip_prefix(b"\r\n")
            .or_else(|| rest.strip_prefix(b"\n"))
        else {
            return Err("a boundary not followed by a part".into());
        };
        let end = find(after, &delim).ok_or("a part that does not end (no closing boundary)")?;
        let raw = &after[..end];
        rest = &after[end + delim.len()..];
        let (head, data) = match find(raw, b"\r\n\r\n") {
            Some(i) => (&raw[..i], &raw[i + 4..]),
            None => match find(raw, b"\n\n") {
                Some(i) => (&raw[..i], &raw[i + 2..]),
                None => return Err("a part without the empty line after its headers".into()),
            },
        };
        let head = String::from_utf8_lossy(head);
        let mut name = None;
        let mut filename = None;
        let mut content_type = None;
        for line in head.lines() {
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            if k.trim().eq_ignore_ascii_case("content-disposition") {
                name = param(v, "name");
                filename = param(v, "filename");
            } else if k.trim().eq_ignore_ascii_case("content-type") {
                content_type = Some(v.trim().to_string());
            }
        }
        parts.push(Part {
            name: name.ok_or("a part without a name (`Content-Disposition: form-data; name=…`)")?,
            filename,
            content_type,
            body: data.to_vec(),
        });
        if parts.len() > 1000 {
            return Err("more than 1000 parts".into());
        }
    }
    Ok(parts)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// A file part as a `data:` URL of its type, name and bytes (kept by `take_files`).
fn data_url(p: &Part) -> String {
    let name: String = p
        .filename
        .as_deref()
        .unwrap_or(&p.name)
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    format!(
        "data:{};name={name};base64,{}",
        p.content_type
            .as_deref()
            .unwrap_or("application/octet-stream"),
        base64::engine::general_purpose::STANDARD.encode(&p.body)
    )
}

/// Reads a form into a record of `rec`.
pub fn read(m: &Model, rec: &str, body: &[u8]) -> Result<V, String> {
    let e = record(m, rec)?;
    let parts = split(body)?;
    let mut read = Vec::new();
    for f in fields(m, e) {
        let Some(ty) = &f.ty else { continue };
        let name = part_name(f);
        let mine: Vec<&Part> = parts.iter().filter(|p| p.name == name).collect();
        let k = kind(m, ty, "multipart")?;
        let item = match k.unopt() {
            Kind::List(i) => i.unopt().clone(),
            k => k.clone(),
        };
        let value_of = |p: &Part| -> Result<V, String> {
            if is_file(ty) {
                return Ok(V::Text(Rc::from(data_url(p).as_str())));
            }
            let text = String::from_utf8(p.body.clone())
                .map_err(|_| format!("the part `{name}` is not text (UTF-8)"))?;
            read_scalar(m, &item, &text, f, '.').map_err(|e| format!("the part `{name}`: {e}"))
        };
        let v = match &k {
            Kind::List(_) => V::List(Rc::new(
                mine.iter().map(|p| value_of(p)).collect::<Result<_, _>>()?,
            )),
            Kind::Optional(_) if mine.is_empty() => V::None, // fallback: an optional part not sent
            _ => match mine.first() {
                Some(p) => value_of(p)?,
                None => return Err(format!("no part `{name}` ({rec}.{})", f.name)),
            },
        };
        read.push((f.name.clone(), v));
    }
    Ok(new_record(m, rec, read))
}
