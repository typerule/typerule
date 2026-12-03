//! The types of the functions and methods of the standard library built into the interpreter
//! (typerule-runtime/src/interp/stdlib.rs, docs/reference/stdlib.md).

use super::Checker;
use crate::ty::{Fact, Num, T};
use typerule_ir::*;

/// The functions; a function of the program with the same name hides one.
pub(super) const FNS: &[&str] = &[
    "sha256",
    "hmac_sha256",
    "base64",
    "from_base64",
    "iban_valid",
    "luhn_valid",
    "vat_valid",
    "random_code",
    "random_int",
    "is_business_day",
    "add_business_days",
    "business_days_between",
];

impl<'m> Checker<'m> {
    /// The type of a call of a function of the library, when `n` is one.
    pub(super) fn std_call(&mut self, n: &str, args: &[Arg], span: Span) -> Option<T> {
        if !FNS.contains(&n) || self.m.fns.iter().any(|f| f.name == n) {
            return None;
        }
        let ts: Vec<(Option<String>, T)> = args
            .iter()
            .map(|a| (a.name.clone(), self.infer(&a.value)))
            .collect();
        let pos: Vec<&T> = ts
            .iter()
            .filter(|(k, _)| k.is_none())
            .map(|(_, t)| t)
            .collect();
        let named = |k: &str| {
            ts.iter()
                .find(|(n, _)| n.as_deref() == Some(k))
                .map(|(_, t)| t)
        };
        let text = |t: &T| matches!(t.unopt(), T::Text(_) | T::Unknown);
        let int = |t: &T| matches!(t, T::Num(Num::Int) | T::Zero | T::Unknown);
        let date = |t: &T| matches!(t, T::Date | T::Unknown);
        let dates = |t: &T| match t.unopt() {
            T::Coll { elem, .. } => matches!(elem.unopt(), T::Date | T::Unknown),
            T::Unknown => true,
            _ => false,
        };
        let ints = |t: &T| match t.unopt() {
            T::Coll { elem, .. } => matches!(**elem, T::Num(Num::Int) | T::Unknown),
            T::Unknown => true,
            _ => false,
        };
        let arity = |want: usize| pos.len() == want;
        let (ok, usage, ret) = match n {
            "sha256" => (arity(1) && text(pos[0]), "sha256(text)", T::text()),
            "base64" => (arity(1) && text(pos[0]), "base64(text)", T::text()),
            "from_base64" => (
                arity(1) && text(pos[0]),
                "from_base64(text)",
                T::Opt(Box::new(T::text())),
            ),
            "hmac_sha256" => (
                (arity(2) && text(pos[0]) && text(pos[1]))
                    || (arity(1) && text(pos[0]) && named("key").is_some_and(text)),
                "hmac_sha256(text, key)",
                T::text(),
            ),
            "iban_valid" | "luhn_valid" => (arity(1) && text(pos[0]), "iban_valid(text)", T::Bool),
            "vat_valid" => (
                arity(2) && text(pos[0]) && text(pos[1]),
                "vat_valid(country, number): `vat_valid(\"IT\", customer.vat_number)`",
                T::Bool,
            ),
            "random_code" => (arity(1) && int(pos[0]), "random_code(length)", T::text()),
            "random_int" => (
                arity(2) && int(pos[0]) && int(pos[1]),
                "random_int(from, to)",
                T::Num(Num::Int),
            ),
            "is_business_day" | "add_business_days" | "business_days_between" => {
                let rest = named("holidays").is_none_or(dates) && named("weekend").is_none_or(ints);
                let unknown = ts.iter().any(|(k, _)| {
                    k.as_deref()
                        .is_some_and(|k| k != "holidays" && k != "weekend")
                });
                match n {
                    "is_business_day" => (
                        arity(1) && date(pos[0]) && rest && !unknown,
                        "is_business_day(date, holidays=[…], weekend=[6, 7])",
                        T::Bool,
                    ),
                    "add_business_days" => (
                        arity(2) && date(pos[0]) && int(pos[1]) && rest && !unknown,
                        "add_business_days(date, n, holidays=[…], weekend=[6, 7])",
                        T::Date,
                    ),
                    _ => (
                        arity(2) && date(pos[0]) && date(pos[1]) && rest && !unknown,
                        "business_days_between(from, to, holidays=[…], weekend=[6, 7])",
                        T::Num(Num::Int),
                    ),
                }
            }
            _ => return None,
        };
        if n.starts_with("random_") && self.in_formula {
            self.error(span, format!("{n}() is not allowed in a formula: formulas must give the same result every time (draw it in an action or a default)"));
        }
        if !ok {
            self.error(span, format!("`{n}` is called as `{usage}`"));
        }
        Some(ret)
    }

    /// `pow`, `sqrt`, `ln`, `exp` of a number.
    pub(super) fn number_method(
        &mut self,
        base: &T,
        name: &str,
        args: &[Arg],
        span: Span,
    ) -> Option<T> {
        if matches!(base, T::Date) && name == "days_until" {
            let ts: Vec<T> = args.iter().map(|a| self.infer(&a.value)).collect();
            if !matches!(ts.as_slice(), [T::Date | T::Unknown]) {
                self.error(span, "`days_until` takes a date: `start.days_until(end)`");
            }
            return Some(T::Num(Num::Int));
        }
        if !matches!(base, T::Num(_) | T::Zero) || !matches!(name, "pow" | "sqrt" | "ln" | "exp") {
            return None;
        }
        let ts: Vec<T> = args.iter().map(|a| self.infer(&a.value)).collect();
        if name == "pow" {
            if !matches!(ts.as_slice(), [T::Num(Num::Int) | T::Zero | T::Unknown]) {
                self.error(span, "`pow` takes a whole exponent: `(1 + rate).pow(n)`");
            }
            // a whole number to a whole power stays whole (to a negative one it is a Decimal)
            return Some(match base {
                T::Num(Num::Int) | T::Zero => T::Num(Num::Int),
                _ => T::Num(Num::Decimal),
            });
        }
        if !ts.is_empty() {
            self.error(span, format!("`{name}` takes no argument: `x.{name}()`"));
        }
        Some(T::Num(Num::Decimal))
    }

    /// `median`, `percentile(p)`, `variance`, `stddev` of a collection.
    pub(super) fn stats_method(
        &mut self,
        elem: &T,
        facts: &[Fact],
        name: &str,
        args: &[Arg],
        span: Span,
    ) -> Option<T> {
        if !matches!(name, "median" | "percentile" | "variance" | "stddev") {
            return None;
        }
        let lambda_at = usize::from(name == "percentile");
        if name == "percentile" {
            match args.first() {
                Some(a) if a.name.is_none() => {
                    let p = self.infer(&a.value);
                    if !matches!(p, T::Num(_) | T::Zero | T::Unknown) {
                        self.error(a.value.span, "`percentile` takes the percentile first: `percentile(90%)`");
                        return Some(T::Unknown);
                    }
                }
                _ => self.error(span, "`percentile` takes the percentile: `percentile(90%)`, `percentile(90%, l => l.days)`"),
            }
        }
        let r = if args.len() > lambda_at {
            self.lambda(args, lambda_at, None, std::slice::from_ref(elem), facts)
        } else {
            elem.clone()
        };
        let r = r.unopt().clone();
        Some(match name {
            "median" | "percentile" => match r {
                T::Num(Num::Int) | T::Zero => T::opt(T::Num(Num::Decimal)),
                T::Money { .. } | T::Qty { .. } | T::Price { .. } => T::opt(r.with_exact(false)),
                T::Num(_) | T::Duration | T::Date | T::Unknown => T::opt(r),
                other => {
                    self.error(
                        span,
                        format!("cannot take the {name} of {other}: numbers, amounts, quantities"),
                    );
                    T::Unknown
                }
            },
            _ => {
                if !matches!(r, T::Num(_) | T::Zero | T::Unknown) {
                    self.error(span, format!("`{name}` takes numbers, not {r}: the bare number of an amount or a quantity is `.raw` (`lines.{name}(l => l.total.raw)`)"));
                }
                T::opt(T::Num(Num::Decimal))
            }
        })
    }
}
