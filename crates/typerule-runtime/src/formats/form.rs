//! `record X from form:`: a document as a form (`application/x-www-form-urlencoded`), what
//! Stripe's API takes. The keys are those of JSON in brackets: `at "metadata.order"` is
//! `metadata[order]`, the items of a list `lines[0][price]`, `lines[1][price]`. Reading makes a
//! tree of the keys and reads it as JSON's (every value is text, `true` and `false` included).

use super::{field_value, kind, place, record, write_value, Kind};
use crate::value::V;
use serde_json::{Map, Value as J};
use typerule_ir::{Field, Model};

/// The form of a record.
pub fn render(m: &Model, v: &V) -> Result<String, String> {
    let mut pairs = Vec::new();
    value(m, None, None, v, "", &mut pairs)?;
    Ok(pairs
        .iter()
        .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
        .collect::<Vec<_>>()
        .join("&"))
}

fn value(
    m: &Model,
    k: Option<&Kind>,
    f: Option<&Field>,
    v: &V,
    key: &str,
    out: &mut Vec<(String, String)>,
) -> Result<(), String> {
    match v {
        // a form has no null: the key is left out
        V::None => {}
        // `metadata[reference]=A-1`: a key of a map in brackets
        V::Map(_) | V::List(_) if matches!(k, Some(Kind::Map(_))) => {
            let inner = match k {
                Some(Kind::Map(i)) => Some(i.unopt().clone()),
                _ => None,
            };
            let pairs = crate::value::map_pairs(v)
                .ok_or_else(|| format!("{v} is not a map of text keys"))?;
            for (name, x) in &pairs {
                value(m, inner.as_ref(), f, x, &format!("{key}[{name}]"), out)?;
            }
        }
        V::List(items) | V::Set(items) => {
            let inner = match k {
                Some(Kind::List(i)) => Some(i.unopt().clone()),
                _ => None,
            };
            for (i, x) in items.iter().enumerate() {
                value(m, inner.as_ref(), f, x, &format!("{key}[{i}]"), out)?;
            }
        }
        V::Rec { ent, fields } => {
            let e = record(m, ent)?;
            let objects = super::expanded(m, e, fields);
            for f in typerule_ir::formats::fields(m, e) {
                let Some(ty) = &f.ty else { continue };
                if super::hidden(f, &field_value(fields, f), &objects) {
                    continue;
                }
                let k = kind(m, ty, "form")?;
                let k = k.unopt().clone();
                let sub = place(f).iter().fold(key.to_string(), |acc, p| {
                    if acc.is_empty() {
                        p.clone()
                    } else {
                        format!("{acc}[{p}]")
                    }
                });
                value(m, Some(&k), Some(f), &field_value(fields, f), &sub, out)
                    .map_err(|e| format!("{ent}.{}: {e}", f.name))?;
            }
        }
        scalar => {
            let mut text = String::new();
            write_value(m, k, f, scalar, &mut text)?;
            let text = if text.starts_with('"') {
                serde_json::from_str::<String>(&text).map_err(|e| e.to_string())?
            } else {
                text
            };
            out.push((key.to_string(), text));
        }
    }
    Ok(())
}

/// Percent-encoding of a form: letters, digits and `-._~` as they are, a space as `+`.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn decode(s: &str) -> Result<String, String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' => {
                match s.get(i + 1..i + 3).map(|h| u8::from_str_radix(h, 16)) {
                    Some(Ok(b)) => out.push(b),
                    _ => {
                        return Err(format!(
                            "`{s}`: a `%` is followed by two hexadecimal digits"
                        ))
                    }
                }
                i += 2;
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8(out).map_err(|_| format!("`{s}` is not text (UTF-8)"))
}

/// `a[b][0]` → `a`, `b`, `0`.
fn keys(k: &str) -> Result<Vec<String>, String> {
    let (first, mut rest) = match k.find('[') {
        Some(i) => (&k[..i], &k[i..]),
        None => (k, ""),
    };
    let mut out = vec![first.to_string()];
    while !rest.is_empty() {
        let end = rest
            .find(']')
            .filter(|_| rest.starts_with('['))
            .ok_or_else(|| format!("`{k}` is not a key of a form (`a[b][0]`)"))?;
        out.push(rest[1..end].to_string());
        rest = &rest[end + 1..];
    }
    Ok(out)
}

/// The tree of a form's keys, as JSON: `a[b]=1&a[c][]=x` → `{"a": {"b": "1", "c": ["x"]}}`.
pub fn to_json(text: &str) -> Result<J, String> {
    let mut root = Map::new();
    for pair in text.trim().split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let keys = keys(&decode(k)?)?;
        let mut cur = &mut root;
        for (i, key) in keys.iter().enumerate() {
            // `x[]`: the next item
            let key = if key.is_empty() {
                cur.len().to_string()
            } else {
                key.clone()
            };
            if i + 1 == keys.len() {
                cur.insert(key, J::String(decode(v)?));
                break;
            }
            let next = cur.entry(key).or_insert_with(|| J::Object(Map::new()));
            if !next.is_object() {
                *next = J::Object(Map::new());
            }
            cur = next.as_object_mut().expect("an object: made so");
        }
    }
    Ok(lists(J::Object(root)))
}

/// The objects whose keys are all indexes, as lists in their order.
fn lists(j: J) -> J {
    match j {
        J::Object(map) => {
            let indexes = !map.is_empty() && map.keys().all(|k| k.parse::<usize>().is_ok());
            if indexes {
                let mut items: Vec<(usize, J)> = map
                    .into_iter()
                    .map(|(k, v)| (k.parse().expect("an index: checked"), lists(v)))
                    .collect();
                items.sort_by_key(|(i, _)| *i);
                J::Array(items.into_iter().map(|(_, v)| v).collect())
            } else {
                J::Object(map.into_iter().map(|(k, v)| (k, lists(v))).collect())
            }
        }
        other => other,
    }
}
