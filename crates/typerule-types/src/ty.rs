//! Types used by the checker.

use std::fmt;

/// Currency or unit of a Money / Price / Qty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unit {
    /// `EUR`, `pcs`, `kg`
    Const(String),
    /// A path from a root (`self`, a parameter, a lambda parameter, `current`):
    /// `self.order.currency`, `l.product.uom`.
    Path(Vec<String>),
    /// One of these units, read from the data where the tests narrowed it: the quantity of a
    /// line that passed `where(l => l.uom in [g, kg])`, once out of the lambda.
    OneOf(Vec<String>),
    /// Not known statically: compatible with everything.
    Unknown,
}

impl Unit {
    pub fn show(&self) -> String {
        match self {
            Unit::Const(c) => c.clone(),
            Unit::Path(p) => {
                let p: Vec<&str> = p
                    .iter()
                    .map(|s| {
                        if s.starts_with('#') {
                            "(…)"
                        } else {
                            s.as_str()
                        }
                    })
                    .filter(|s| *s != "self")
                    .collect();
                if p.is_empty() {
                    "self".into()
                } else {
                    p.join(".")
                }
            }
            Unit::OneOf(us) => us.join(" | "),
            Unit::Unknown => "?".into(),
        }
    }

    pub fn root(&self) -> Option<&str> {
        match self {
            Unit::Path(p) => p.first().map(String::as_str),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Num {
    Int,
    Decimal,
    Percent,
}

#[derive(Clone, Debug, PartialEq)]
pub enum T {
    Unknown,
    Bool,
    Num(Num),
    /// The literal `0`: compatible with Money and Qty.
    Zero,
    Text(&'static str),
    Date,
    DateTime,
    Duration,
    DateRange,
    YearMonth,
    Money {
        cur: Unit,
        exact: bool,
    },
    Price {
        cur: Unit,
        per: Unit,
        exact: bool,
    },
    Qty {
        unit: Unit,
        exact: bool,
    },
    /// Entity, record, trait or ledger row.
    Ent(String),
    /// Named enum or inline `enum(...)`; the variant names.
    Enum {
        name: String,
        variants: Vec<String>,
    },
    /// A bare variant name whose enum is decided by the context.
    Variant(String),
    Role,
    Event(String),
    /// Static access to all records of an entity (`Stock.where(...)`).
    Table(String),
    Opt(Box<T>),
    Coll {
        elem: Box<T>,
        set: bool,
        facts: Vec<Fact>,
    },
    /// A record some of whose fields are narrower than declared, from the tests it passed:
    /// the elements of `lines.where(l => l.product.uom in [g, kg])` have `product.uom` in
    /// `g, kg`. `of` is an entity; `at` the path of each field below it and what is known.
    Refined {
        of: Box<T>,
        at: Vec<(Vec<String>, Refine)>,
    },
    Tuple(Vec<(Option<String>, T)>),
    /// `{Text: T}`: values by their text keys
    Map(Box<T>),
    /// `Json`: a value of any shape read from a document, kept as it is
    Json,
    Fn {
        params: usize,
        ret: Box<T>,
    },
    None,
    /// Context object `current` (user, company).
    Current,
}

/// Known equality for the elements of a collection: `elem.<rel> == <target>`.
/// From inverse relations (`self.lines` → `l.order == self`) and `where` filters.
#[derive(Clone, Debug, PartialEq)]
pub struct Fact {
    pub rel: Vec<String>,
    pub target: Vec<String>,
}

/// What a test proved about a value, and the value keeps: `x != none`, `x in [g, kg]`,
/// `x != Draft`, `x is Kit`.
#[derive(Clone, Debug, PartialEq)]
pub enum Refine {
    /// It is not none.
    Some,
    /// It is one of these values of its enum (and so not none).
    In(Vec<String>),
    /// It is none of these values of its enum.
    NotIn(Vec<String>),
    /// It is a record of this entity, one of those of its trait (and so not none).
    Is(String),
    /// It is a collection each of whose elements is known this of: after
    /// `lines.all(l => l.uom in [g, kg])`, the `uom` of each line.
    Each(Vec<(Vec<String>, Refine)>),
}

impl Refine {
    /// What holds when one of two tests passed, each proving one of these: `x == g or x == kg`
    /// is `x in [g, kg]`; `None` when nothing is known of both.
    pub fn either(a: &Refine, b: &Refine) -> Option<Refine> {
        use Refine::{In, Is, NotIn};
        Option::Some(match (a, b) {
            (In(x), In(y)) => {
                let mut v = x.clone();
                v.extend(y.iter().filter(|n| !x.contains(n)).cloned());
                In(v)
            }
            (NotIn(x), NotIn(y)) => {
                let v: Vec<String> = x.iter().filter(|n| y.contains(n)).cloned().collect();
                if v.is_empty() {
                    return None;
                }
                NotIn(v)
            }
            (Is(x), Is(y)) if x == y => Is(x.clone()),
            (Refine::Each(x), Refine::Each(y)) => {
                let v = either(x, y);
                if v.is_empty() {
                    return None;
                }
                Refine::Each(v)
            }
            (Refine::Some | In(_) | Is(_), Refine::Some | In(_) | Is(_)) => Refine::Some,
            _ => return None,
        })
    }
}

/// What holds when one of two sets of tests passed: what both prove of the same path.
pub fn either(
    a: &[(Vec<String>, Refine)],
    b: &[(Vec<String>, Refine)],
) -> Vec<(Vec<String>, Refine)> {
    let mut out = Vec::new();
    for (p, ra) in a {
        for (q, rb) in b {
            if p == q {
                if let Some(r) = Refine::either(ra, rb) {
                    out.push((p.clone(), r));
                }
            }
        }
    }
    out
}

impl T {
    pub fn text() -> T {
        T::Text("Text")
    }

    pub fn list(elem: T) -> T {
        T::Coll {
            elem: Box::new(elem),
            set: false,
            facts: Vec::new(),
        }
    }

    pub fn opt(t: T) -> T {
        match t {
            T::Opt(_) | T::Unknown | T::None => t,
            other => T::Opt(Box::new(other)),
        }
    }

    /// The value without `none` and without what is known of its fields.
    pub fn unopt(&self) -> &T {
        match self {
            T::Opt(i) => i.bare(),
            other => other.bare(),
        }
    }

    /// The type without what is known of its fields (`Refined`).
    pub fn bare(&self) -> &T {
        match self {
            T::Refined { of, .. } => of,
            other => other,
        }
    }

    /// The value after a test proved `r` of it: `x != none` takes the `none` away,
    /// `x in [g, kg]` the other values of the enum, `x is Kit` the other entities of the trait.
    pub fn refine(self, r: &Refine) -> T {
        let strip = |t: T| match t {
            T::Opt(i) => *i,
            t => t,
        };
        match r {
            Refine::Some => strip(self),
            Refine::In(vs) => match strip(self) {
                T::Enum { name, variants } => T::Enum {
                    name,
                    variants: variants.into_iter().filter(|v| vs.contains(v)).collect(),
                },
                t => t,
            },
            Refine::NotIn(vs) => match self {
                T::Opt(i) => T::opt(i.refine(r)),
                T::Enum { name, variants } => T::Enum {
                    name,
                    variants: variants.into_iter().filter(|v| !vs.contains(v)).collect(),
                },
                t => t,
            },
            Refine::Is(e) => match strip(self) {
                T::Ent(_) | T::Refined { .. } => T::Ent(e.clone()),
                t => t,
            },
            Refine::Each(known) => match self {
                T::Opt(i) => T::opt(i.refine(r)),
                T::Coll { elem, set, facts } => T::Coll {
                    elem: Box::new(known.iter().fold(*elem, |t, (rel, r)| t.refine_at(rel, r))),
                    set,
                    facts,
                },
                t => t,
            },
        }
    }

    /// The value after a test proved `r` of the field at `rel` below it (`rel` empty: of the
    /// value itself).
    pub fn refine_at(self, rel: &[String], r: &Refine) -> T {
        if rel.is_empty() {
            return self.refine(r);
        }
        match self {
            T::Opt(i) => T::Opt(Box::new(i.refine_at(rel, r))),
            T::Refined { of, mut at } => {
                at.push((rel.to_vec(), r.clone()));
                T::Refined { of, at }
            }
            t @ T::Ent(_) => T::Refined {
                of: Box::new(t),
                at: vec![(rel.to_vec(), r.clone())],
            },
            t => t,
        }
    }

    /// The field `name` of this value, of type `t`, with what is known of it.
    pub fn field_known(&self, name: &str, mut t: T) -> T {
        if let T::Refined { at, .. } = match self {
            T::Opt(i) => i.as_ref(),
            t => t,
        } {
            for (rel, r) in at {
                if rel.first().map(String::as_str) == Some(name) {
                    t = t.refine_at(&rel[1..], r);
                }
            }
        }
        t
    }

    /// The values an enum may have.
    pub fn enum_variants(&self) -> Option<Vec<String>> {
        match self.unopt() {
            T::Enum { variants, .. } => Some(variants.clone()),
            _ => None,
        }
    }

    /// What is known of the fields below this value.
    pub fn known(&self) -> &[(Vec<String>, Refine)] {
        match self.unopt_shallow() {
            T::Refined { at, .. } => at,
            _ => &[],
        }
    }

    fn unopt_shallow(&self) -> &T {
        match self {
            T::Opt(i) => i,
            t => t,
        }
    }

    pub fn is_unknown(&self) -> bool {
        matches!(self, T::Unknown)
    }

    pub fn is_exact(&self) -> bool {
        matches!(
            self,
            T::Money { exact: true, .. }
                | T::Price { exact: true, .. }
                | T::Qty { exact: true, .. }
        )
    }

    pub fn with_exact(self, exact: bool) -> T {
        match self {
            T::Money { cur, .. } => T::Money { cur, exact },
            T::Price { cur, per, .. } => T::Price { cur, per, exact },
            T::Qty { unit, .. } => T::Qty { unit, exact },
            other => other,
        }
    }

    pub fn is_numeric(&self) -> bool {
        matches!(self, T::Num(_) | T::Zero)
    }
}

impl fmt::Display for T {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let exact = |s: String, e: bool| if e { format!("Exact<{s}>") } else { s };
        match self {
            T::Unknown => write!(f, "?"),
            T::Bool => write!(f, "Bool"),
            T::Num(Num::Int) => write!(f, "Int"),
            T::Num(Num::Decimal) => write!(f, "Decimal"),
            T::Num(Num::Percent) => write!(f, "Percent"),
            T::Zero => write!(f, "0"),
            T::Text(n) => write!(f, "{n}"),
            T::Date => write!(f, "Date"),
            T::DateTime => write!(f, "DateTime"),
            T::Duration => write!(f, "Duration"),
            T::DateRange => write!(f, "DateRange"),
            T::YearMonth => write!(f, "YearMonth"),
            T::Money { cur, exact: e } => {
                write!(f, "{}", exact(format!("Money<{}>", cur.show()), *e))
            }
            T::Price { cur, per, exact: e } => write!(
                f,
                "{}",
                exact(format!("Price<{}, {}>", cur.show(), per.show()), *e)
            ),
            T::Qty { unit, exact: e } => {
                write!(f, "{}", exact(format!("Qty<{}>", unit.show()), *e))
            }
            T::Ent(n) | T::Event(n) => write!(f, "{n}"),
            T::Table(n) => write!(f, "{n} (all records)"),
            // an inline enum says the values it may have here
            T::Enum { name, variants } if name.starts_with("enum(") => {
                write!(f, "enum({})", variants.join(", "))
            }
            T::Enum { name, .. } => write!(f, "{name}"),
            T::Refined { of, .. } => write!(f, "{of}"),
            T::Variant(v) => write!(f, "{v}"),
            T::Role => write!(f, "Role"),
            T::Opt(i) => write!(f, "{i}?"),
            T::Coll {
                elem, set: true, ..
            } => write!(f, "{{{elem}}}"),
            T::Coll { elem, .. } => write!(f, "[{elem}]"),
            T::Tuple(items) => {
                let s: Vec<String> = items
                    .iter()
                    .map(|(n, t)| match n {
                        Some(n) => format!("{n}: {t}"),
                        None => t.to_string(),
                    })
                    .collect();
                write!(f, "({})", s.join(", "))
            }
            T::Map(v) => write!(f, "{{Text: {v}}}"),
            T::Json => write!(f, "Json"),
            T::Fn { .. } => write!(f, "function"),
            T::None => write!(f, "none"),
            T::Current => write!(f, "current"),
        }
    }
}
