//! Maps (`{Text: T}`), values of any shape (`Json`) and the conversions `Int(x)`,
//! `Decimal(x)`, `Text(x)`: what documents of other systems hold (Stripe's `metadata`, a
//! GraphQL `JSON` scalar) and what reading them needs.
//!
//! A map is written as pairs, `{"reference": o.number}`, which are a list of `(name, value)`
//! until they reach a place declared as a map (a field of a record, a `let x: {Text: T}`, a
//! parameter, a return value): there `conform` makes them a map, so that `contains`, `keys` and
//! the index read keys, not pairs.

use super::*;
pub(crate) use crate::value::map_pairs as pairs_of;
use crate::value::{map, map_pairs as pairs};

/// `v` as the declared type wants it: pairs where a map is declared become a map.
pub(crate) fn conform(v: V, ty: &Ty) -> V {
    if !has_map(ty) {
        return v;
    }
    match (ty, v) {
        (_, V::None) => V::None, // fallback: none is none in any type
        (Ty::Optional(t), v) => conform(v, t),
        (Ty::Map(_, inner), v) => match pairs(&v) {
            Some(ps) => map(ps.into_iter().map(|(k, x)| (k, conform(x, inner)))),
            None => v,
        },
        (Ty::List(t), V::List(items)) => {
            list(items.iter().map(|x| conform(x.clone(), t)).collect())
        }
        (_, v) => v,
    }
}

fn has_map(ty: &Ty) -> bool {
    match ty {
        Ty::Map(..) => true,
        Ty::Optional(t) | Ty::List(t) => has_map(t),
        _ => false,
    }
}

/// The value of a key of a map; none when the map does not have it.
pub(crate) fn index(m: &V, key: &V) -> Option<V> {
    let V::Text(k) = key else { return None };
    let ps = pairs(m)?;
    Some(
        ps.into_iter()
            .find(|(x, _)| x == k)
            .map(|(_, v)| v)
            .unwrap_or(V::None), // fallback: a key the map has not is none, as its type says
    )
}

/// The methods of a map and of a `Json` value; None for another value.
pub(crate) fn method(base: &V, name: &str, pos: &[V]) -> Option<R<V>> {
    match base {
        V::Map(m) => Some(map_method(m, name, pos)),
        V::Json(j) => Some(json_method(j, name, pos)),
        _ => None,
    }
}

fn map_method(m: &[(Rc<str>, V)], name: &str, pos: &[V]) -> R<V> {
    Ok(match name {
        "keys" => list(m.iter().map(|(k, _)| V::Text(k.clone())).collect()),
        "values" => list(m.iter().map(|(_, v)| v.clone()).collect()),
        "count" => V::Int(m.len() as i64),
        "contains" => {
            let Some(V::Text(k)) = pos.first() else {
                return fail("contains(key) takes the text of a key");
            };
            V::Bool(m.iter().any(|(x, _)| x == k))
        }
        _ => return fail(format!("a map has no method `{name}`")),
    })
}

/// `j.text("a.b")`: the value at a path of keys (and of indexes of lists, `items.0.id`), or
/// the value itself without one.
fn at<'j>(j: &'j serde_json::Value, path: Option<&V>) -> R<Option<&'j serde_json::Value>> {
    let p = match path {
        None | Some(V::None) => return Ok(Some(j).filter(|j| !j.is_null())),
        Some(V::Text(p)) => p.to_string(),
        Some(other) => return fail(format!("a path of keys is text, not {other}")),
    };
    let mut cur = j;
    for k in p.split('.') {
        let next = match cur {
            serde_json::Value::Object(o) => o.get(k),
            serde_json::Value::Array(a) => k.parse::<usize>().ok().and_then(|i| a.get(i)), // fallback: a key that is no index finds nothing in a list
            _ => None,
        };
        match next {
            Some(n) => cur = n,
            None => return Ok(None),
        }
    }
    Ok(Some(cur).filter(|j| !j.is_null()))
}

fn json_method(j: &serde_json::Value, name: &str, pos: &[V]) -> R<V> {
    use serde_json::Value as J;
    let path = pos.first();
    let here = || match path {
        Some(V::Text(p)) => format!("`{p}`"),
        _ => "the value".to_string(),
    };
    if name == "json" {
        return Ok(text(&j.to_string()));
    }
    let Some(x) = at(j, path)? else {
        return match name {
            "text" | "decimal" | "int" | "bool" | "list" | "get" => Ok(V::None),
            _ => fail(format!("a Json value has no method `{name}`")),
        };
    };
    let wrong = |what: &str| fail(format!("{} is {x}, not {what}", here()));
    Ok(match name {
        "get" => V::Json(Rc::new(x.clone())),
        "text" => match x {
            J::String(s) => text(s),
            J::Number(n) => text(&n.to_string()),
            _ => return wrong("text"),
        },
        "decimal" => {
            let t = match x {
                J::Number(n) => n.to_string(),
                J::String(s) => s.trim().to_string(),
                _ => return wrong("a number"),
            };
            match Decimal::from_str(&t).or_else(|_| Decimal::from_scientific(&t)) {
                Ok(d) => V::Dec(d),
                Err(_) => return wrong("a number"),
            }
        }
        "int" => match x
            .as_i64()
            .or_else(|| x.as_str().and_then(|s| s.trim().parse::<i64>().ok())) // fallback: not a number, refused below
        {
            Some(i) => V::Int(i),
            None => return wrong("an integer"),
        },
        "bool" => match x {
            J::Bool(b) => V::Bool(*b),
            _ => return wrong("true or false"),
        },
        "list" => match x {
            J::Array(a) => list(a.iter().map(|i| V::Json(Rc::new(i.clone()))).collect()),
            _ => return wrong("a list"),
        },
        _ => return fail(format!("a Json value has no method `{name}`")),
    })
}

/// `Int(x)`, `Decimal(x)` (`Text(x)` is the text an f-string shows: `Interp::call_name`):
/// None for another name.
pub(crate) fn conversion(name: &str, pos: &[V]) -> Option<R<V>> {
    if !matches!(name, "Int" | "Decimal") {
        return None;
    }
    let x = pos.first().cloned().unwrap_or(V::None); // fallback: the checker asks for one value
    Some(match (name, &x) {
        (_, V::None) => Ok(V::None),
        ("Int", V::Int(_)) => Ok(x),
        // exact: a fraction is not dropped, it is rounded on purpose first
        ("Int", V::Dec(d) | V::Pct(d)) => {
            if d.fract().is_zero() {
                d.to_i64()
                    .map(V::Int)
                    .ok_or(())
                    .or_else(|_| fail(format!("Int({x}): too large for a whole number")))
            } else {
                fail(format!(
                    "Int({x}): {x} has decimals: round it first, `Int(x.round(0))`"
                ))
            }
        }
        ("Int", V::Text(t)) => match t.trim().parse::<i64>() {
            Ok(i) => Ok(V::Int(i)),
            Err(_) => fail(format!("Int(\"{t}\"): not a whole number")),
        },
        ("Decimal", V::Int(i)) => Ok(V::Dec(Decimal::from(*i))),
        ("Decimal", V::Dec(d) | V::Pct(d)) => Ok(V::Dec(*d)),
        ("Decimal", V::Text(t)) => match Decimal::from_str(t.trim()) {
            Ok(d) => Ok(V::Dec(d)),
            Err(_) => fail(format!("Decimal(\"{t}\"): not a number")),
        },
        (n, v) => fail(format!("{n}() converts a number or a text, not {v}")),
    })
}
