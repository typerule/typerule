//! The types of maps (`{Text: T}`), of `Json` values and of the conversions `Int(x)`,
//! `Decimal(x)`, `Text(x)` (typerule-runtime/src/interp/maps.rs).

use super::Checker;
use crate::ty::{Num, T};
use typerule_ir::*;

/// A value a map takes: another map, or pairs of a text and a value (`{"a": 1}`), an empty
/// collection, or a value the checker does not know.
pub(super) fn map_like(t: &T) -> bool {
    match t.unopt() {
        T::Map(_) | T::Unknown => true,
        T::Coll { elem, .. } => match elem.unopt() {
            T::Tuple(items) => {
                items.len() == 2 && matches!(items[0].1.unopt(), T::Text(_) | T::Unknown)
            }
            T::Unknown => true,
            _ => false,
        },
        _ => false,
    }
}

impl<'m> Checker<'m> {
    /// The type of a method of a map or a Json value; None for another receiver.
    pub(super) fn map_method(
        &mut self,
        base: &T,
        name: &str,
        args: &[Arg],
        span: Span,
    ) -> Option<T> {
        match base {
            T::Map(v) => {
                let ts = self.args(args);
                let t = match name {
                    "keys" => T::list(T::text()),
                    "values" => T::list((**v).clone()),
                    "count" => T::Num(Num::Int),
                    "contains" => {
                        if ts.len() != 1 || !matches!(ts[0].unopt(), T::Text(_) | T::Unknown) {
                            self.error(span, "`contains` takes the text of a key: `metadata.contains(\"reference\")`");
                        }
                        T::Bool
                    }
                    _ => {
                        self.error(span, format!("a map has no method `{name}` (keys, values, count, contains; `m[\"key\"]` its value)"));
                        T::Unknown
                    }
                };
                if !matches!(name, "contains") && !ts.is_empty() {
                    self.error(span, format!("`{name}` takes no arguments"));
                }
                Some(t)
            }
            T::Json => {
                let ts = self.args(args);
                if ts.len() > 1
                    || ts
                        .first()
                        .is_some_and(|t| !matches!(t.unopt(), T::Text(_) | T::Unknown))
                {
                    self.error(span, format!("`{name}` takes the path of keys of a value inside, as text: `j.{name}(\"a.b\")`, or nothing for the value itself"));
                }
                Some(match name {
                    "text" => T::opt(T::text()),
                    "decimal" => T::opt(T::Num(Num::Decimal)),
                    "int" => T::opt(T::Num(Num::Int)),
                    "bool" => T::opt(T::Bool),
                    "list" => T::opt(T::list(T::Json)),
                    "get" => T::opt(T::Json),
                    "json" => T::text(),
                    _ => {
                        self.error(span, format!("a Json value has no method `{name}` (text, decimal, int, bool, list, get, json)"));
                        T::Unknown
                    }
                })
            }
            _ => None,
        }
    }

    /// `Int(x)`, `Decimal(x)`, `Text(x)`; `Code(…)` and `Money(…)` are types, not functions.
    pub(super) fn conversion(&mut self, n: &str, args: &[Arg], span: Span) -> Option<T> {
        if self.m.function(n).is_some() {
            return None;
        }
        let to = match n {
            "Int" => T::Num(Num::Int),
            "Decimal" => T::Num(Num::Decimal),
            "Text" => T::text(),
            "Code" | "Money" => {
                self.args(args);
                let how = if n == "Code" {
                    "a text is one already: `let c: Code = \"A-1\"`, or `Text(x)` of another value"
                } else {
                    "an amount is a number with its currency: `10.00 EUR`, `x * 1 EUR`"
                };
                self.error(span, format!("`{n}` is a type, not a function: {how}"));
                return Some(T::Unknown);
            }
            _ => return None,
        };
        let ts = self.args(args);
        if args.len() != 1 || args[0].name.is_some() {
            self.error(span, format!("`{n}` takes one value: `{n}(x)`"));
            return Some(to);
        }
        let t = &ts[0];
        let ok = match n {
            "Text" => !matches!(t.unopt(), T::Fn { .. } | T::Table(_)),
            _ => matches!(t.unopt(), T::Num(_) | T::Zero | T::Text(_) | T::Unknown),
        };
        if !ok {
            let hint = match t.unopt() {
                T::Money { .. } | T::Qty { .. } | T::Price { .. } => {
                    format!(": its number is `.raw` (`{n}(x.raw)`)")
                }
                _ => String::new(),
            };
            self.error(
                args[0].value.span,
                format!("`{n}` converts a number or a text, not {t}{hint}"),
            );
        }
        // none gives none
        Some(if matches!(t, T::Opt(_)) {
            T::opt(to)
        } else {
            to
        })
    }
}
