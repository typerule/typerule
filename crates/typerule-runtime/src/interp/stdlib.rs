//! The functions and methods of the standard library that are built into the interpreter
//! (docs/reference/stdlib.md): what TypeRule code cannot write by itself, or not exactly.
//!
//! - numbers: `x.pow(n)`, `x.sqrt()`, `x.ln()`, `x.exp()`;
//! - statistics of a collection: `median`, `percentile`, `variance`, `stddev`;
//! - identifiers: `iban_valid`, `luhn_valid`, `vat_valid` (one row per country in `VAT`);
//! - hashes and encodings: `sha256`, `hmac_sha256`, `base64`, `from_base64`;
//! - values drawn at random, in actions only: `random_code`, `random_int`, from the seed of the
//!   transaction (`Interp::seed`), so that a replay draws the same values;
//! - working days: `is_business_day`, `add_business_days`, `business_days_between`.
//!
//! The rest of the library is TypeRule code (std/finance.tr, std/calendar.tr), written with these.

use super::*;
use sha2::{Digest, Sha256};

/// The functions of this file; a function of the program with the same name hides one.
pub(crate) const FNS: &[&str] = &[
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

/// The largest exponent of `pow`: past it the result is too large or too small anyway.
const MAX_EXPONENT: i64 = 4096;
/// The longest `random_code`.
const MAX_CODE: usize = 256;
/// How many days `add_business_days` and `business_days_between` walk at most (about 100 years).
const MAX_DAYS: i64 = 36_600;
/// The letters of `random_code`: no 0/O, 1/I/L, so that a code read aloud is not misread.
const CODE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";

impl<'m> Interp<'m> {
    /// A function of this file, when `n` is one and the program has no function of that name.
    pub(super) fn std_fn(&mut self, n: &str, args: &[Arg], ctx: &mut Ctx) -> R<Option<V>> {
        if !FNS.contains(&n) || self.m.fns.iter().any(|f| f.name == n) {
            return Ok(None);
        }
        let (pos, named) = self.eval_args(args, ctx)?;
        let arg = |i: usize| pos.get(i).cloned().unwrap_or(V::None); // fallback: an argument not given is none, which each function refuses with its usage
        let named_arg = |k: &str| named.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        Ok(Some(match n {
            "sha256" => text(&hex(&Sha256::digest(text_of(n, &arg(0))?.as_bytes()))),
            "base64" => {
                use base64::Engine as _;
                text(
                    &base64::engine::general_purpose::STANDARD
                        .encode(text_of(n, &arg(0))?.as_bytes()),
                )
            }
            // a text the other side wrote in base64: its text, none when it is not base64 of UTF-8
            "from_base64" => {
                use base64::Engine as _;
                let t = text_of(n, &arg(0))?;
                let clean: String = t.chars().filter(|c| !c.is_whitespace()).collect();
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(&clean)
                    .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(&clean))
                    .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&clean))
                    .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&clean));
                match bytes.map(String::from_utf8) {
                    Ok(Ok(s)) => text(&s),
                    _ => V::None, // fallback: not base64 of text: none, as its type says
                }
            }
            "hmac_sha256" => {
                let key = named_arg("key").unwrap_or_else(|| arg(1));
                text(&hex(&hmac_sha256(
                    text_of(n, &key)?.as_bytes(),
                    text_of(n, &arg(0))?.as_bytes(),
                )))
            }
            "iban_valid" => V::Bool(iban_valid(&text_of(n, &arg(0))?)),
            "luhn_valid" => V::Bool(luhn_valid(&text_of(n, &arg(0))?)),
            "vat_valid" => {
                let country = text_of(n, &arg(0))?;
                match vat_valid(&country, &text_of(n, &arg(1))?) {
                    Some(ok) => V::Bool(ok),
                    None => {
                        return fail(format!(
                            "vat_valid: no rule for the country `{country}` (the countries known are {})",
                            VAT.iter().map(|v| v.0).collect::<Vec<_>>().join(", ")
                        ))
                    }
                }
            }
            "random_code" => {
                let len = match arg(0) {
                    V::Int(k) if k >= 1 && (k as usize) <= MAX_CODE => k as usize,
                    other => {
                        return fail(format!(
                            "random_code(n) takes the length, from 1 to {MAX_CODE}, not {other}"
                        ))
                    }
                };
                let mut out = String::with_capacity(len);
                for _ in 0..len {
                    let i = self.draw(CODE_ALPHABET.len() as u64) as usize;
                    out.push(CODE_ALPHABET[i] as char);
                }
                text(&out)
            }
            "random_int" => match (arg(0), arg(1)) {
                (V::Int(a), V::Int(b)) if a <= b => {
                    let span = (b as i128 - a as i128 + 1) as u128;
                    let span = u64::try_from(span).unwrap_or(u64::MAX); // fallback: the whole range of Int, drawn modulo its size
                    V::Int((a as i128 + self.draw(span) as i128) as i64)
                }
                (a, b) => {
                    return fail(format!(
                        "random_int(a, b) takes two whole numbers with a ≤ b, not {a} and {b}"
                    ))
                }
            },
            "is_business_day" => {
                let d = date_of(n, &arg(0))?;
                let week = Week::of(n, named_arg("holidays"), named_arg("weekend"))?;
                V::Bool(week.works(d))
            }
            "add_business_days" => {
                let d = date_of(n, &arg(0))?;
                let k = match arg(1) {
                    V::Int(k) if k.abs() <= MAX_DAYS => k,
                    other => return fail(format!("add_business_days(date, n): n is a whole number of days (at most {MAX_DAYS}), not {other}")),
                };
                let week = Week::of(n, named_arg("holidays"), named_arg("weekend"))?;
                V::Date(week.add(d, k)?)
            }
            "business_days_between" => {
                let a = date_of(n, &arg(0))?;
                let b = date_of(n, &arg(1))?;
                let week = Week::of(n, named_arg("holidays"), named_arg("weekend"))?;
                V::Int(week.between(a, b)?)
            }
            _ => return Ok(None),
        }))
    }

    /// A number from 0 to `n` - 1, the next drawn from the seed of the transaction.
    fn draw(&mut self, n: u64) -> u64 {
        // rejection sampling over 64 bits: every value as likely as the others
        let zone = u64::MAX - (u64::MAX % n);
        loop {
            let mut h = Sha256::new();
            h.update(self.seed);
            h.update(self.draws.to_be_bytes());
            self.draws += 1;
            let b = h.finalize();
            let x = u64::from_be_bytes(b[..8].try_into().unwrap());
            if x < zone {
                return x % n;
            }
        }
    }

    /// A statistic of a collection: `median`, `percentile(p)`, `variance`, `stddev` (numbers,
    /// or with a function giving them: `lines.median(l => l.qty.raw)`).
    pub(super) fn stats(
        &mut self,
        items: &[V],
        name: &str,
        args: &[Arg],
        ctx: &mut Ctx,
    ) -> R<Option<V>> {
        if !matches!(name, "median" | "percentile" | "variance" | "stddev") {
            return Ok(None);
        }
        let (p, f) = if name == "percentile" {
            let Some(a) = args.first() else {
                return fail("percentile(p) takes p from 0% to 100% (`percentile(90%)`)");
            };
            let p = self.eval(&a.value, ctx)?;
            let p = match p {
                V::Pct(x) | V::Dec(x) if x >= Decimal::ZERO && x <= Decimal::ONE => x,
                V::Int(i @ 0..=1) => Decimal::from(i),
                other => {
                    return fail(format!(
                        "percentile(p) takes p from 0% to 100% (`percentile(90%)`), not {other}"
                    ))
                }
            };
            (p, self.lambda_arg(args, ctx, 1, None)?)
        } else {
            (Decimal::ZERO, self.lambda_arg(args, ctx, 0, None)?)
        };
        let mut xs: Vec<V> = Vec::with_capacity(items.len());
        for x in items {
            let v = match &f {
                Some(fun @ V::Lambda(_)) => self.apply(fun, vec![x.clone()])?,
                _ => x.clone(),
            };
            if v.is_none() {
                return fail(format!("{name}: a value is none (of {x}): a missing value is not zero, give it a default with `??` or leave it out with `where`"));
            }
            xs.push(v);
        }
        if xs.is_empty() || (matches!(name, "variance" | "stddev") && xs.len() < 2) {
            return Ok(Some(V::None));
        }
        match name {
            "median" | "percentile" => {
                let p = if name == "median" {
                    Decimal::new(5, 1)
                } else {
                    p
                };
                let mut err = None;
                xs.sort_by(|a, b| match self.compare(a, b) {
                    Ok(c) => c.cmp(&0),
                    Err(e) => {
                        err.get_or_insert(e);
                        std::cmp::Ordering::Equal
                    }
                });
                if let Some(e) = err {
                    return Err(e);
                }
                // linear interpolation between the closest ranks (as spreadsheets' PERCENTILE)
                let rank = p * Decimal::from(xs.len() - 1);
                let lo = rank.floor().to_usize().unwrap_or(0); // fallback: rank ≥ 0, fits
                let frac = rank - rank.floor();
                let a = xs[lo].clone();
                if frac.is_zero() || lo + 1 >= xs.len() {
                    return Ok(Some(as_decimal(a)));
                }
                let b = xs[lo + 1].clone();
                let diff = self.add_sub(false, b, a.clone())?;
                let step = self.binop(BinOp::Mul, diff, V::Dec(frac))?;
                Ok(Some(as_decimal(self.add_sub(true, a, step)?).normalized()))
            }
            _ => {
                let nums: Vec<Decimal> = xs
                    .iter()
                    .map(|v| match v {
                        V::Int(i) => Ok(Decimal::from(*i)),
                        V::Dec(x) | V::Pct(x) => Ok(*x),
                        other => fail(format!("{name} takes numbers, not {other} (the bare number of an amount or a quantity: `.raw`)")),
                    })
                    .collect::<R<_>>()?;
                let n = Decimal::from(nums.len());
                let mean = checked(
                    nums.iter()
                        .try_fold(Decimal::ZERO, |a, x| a.checked_add(*x)),
                )? / n;
                let mut sq = Decimal::ZERO;
                for x in &nums {
                    let d = *x - mean;
                    sq = checked(sq.checked_add(checked(d.checked_mul(d))?))?;
                }
                // the variance of a sample (n - 1), as spreadsheets' VAR and STDEV
                let var = sq / (n - Decimal::ONE);
                Ok(Some(V::Dec(
                    if name == "variance" { var } else { sqrt(var)? }.normalize(),
                )))
            }
        }
    }
}

/// `x.pow(n)`, `x.sqrt()`, `x.ln()`, `x.exp()` of a number, `d.days_until(e)` of a date; `None`
/// for any other method.
pub(super) fn number_method(base: &V, name: &str, pos: &[V]) -> R<Option<V>> {
    let x = match (base, name) {
        (V::Date(d), "days_until") => {
            return match pos.first() {
                Some(V::Date(e)) => Ok(Some(V::Int((*e - *d).num_days()))),
                other => fail(format!(
                    "days_until(date) takes a date, not {}",
                    shown(other)
                )),
            };
        }
        (V::Int(i), "pow") => {
            return match pos.first() {
                Some(V::Int(n)) if (0..=MAX_EXPONENT).contains(n) => match i.checked_pow(*n as u32) {
                    Some(r) => Ok(Some(V::Int(r))),
                    None => fail(format!("{i}.pow({n}): a number too large for a whole number (a Decimal goes further: `{i}.0.pow({n})`)")),
                },
                Some(V::Int(n)) if *n < 0 && n.abs() <= MAX_EXPONENT => {
                    Ok(Some(V::Dec(pow(Decimal::from(*i), *n)?)))
                }
                other => fail(format!("pow(n) takes a whole number from -{MAX_EXPONENT} to {MAX_EXPONENT}, not {}", shown(other))),
            };
        }
        (V::Int(i), "sqrt" | "ln" | "exp") => Decimal::from(*i),
        (V::Dec(x), "pow" | "sqrt" | "ln" | "exp") => *x,
        (V::Pct(x), "pow" | "sqrt" | "ln" | "exp") => *x,
        _ => return Ok(None),
    };
    Ok(Some(V::Dec(
        match name {
            "pow" => match pos.first() {
                Some(V::Int(n)) if n.abs() <= MAX_EXPONENT => pow(x, *n)?,
                other => {
                    return fail(format!(
                    "pow(n) takes a whole number from -{MAX_EXPONENT} to {MAX_EXPONENT}, not {}",
                    shown(other)
                ))
                }
            },
            "sqrt" => sqrt(x)?,
            "ln" => {
                if x <= Decimal::ZERO {
                    return fail(format!(
                        "ln({x}): the logarithm of a number that is not above 0"
                    ));
                }
                checked(x.checked_ln())?
            }
            _ => checked(x.checked_exp())?,
        }
        .normalize(),
    )))
}

/// `x` to the whole power `n`, by squaring: exact while it fits in 28 digits.
fn pow(x: Decimal, n: i64) -> R<Decimal> {
    let mut base = x;
    let mut e = n.unsigned_abs();
    let mut r = Decimal::ONE;
    while e > 0 {
        if e & 1 == 1 {
            r = checked(r.checked_mul(base))?;
        }
        e >>= 1;
        if e > 0 {
            base = checked(base.checked_mul(base))?;
        }
    }
    if n < 0 {
        if r.is_zero() {
            return fail("0 to a negative power: a division by zero");
        }
        return checked(Decimal::ONE.checked_div(r));
    }
    Ok(r)
}

/// An argument in a message: its value, or that there is none.
fn shown(v: Option<&V>) -> String {
    v.map_or_else(|| "nothing".to_string(), V::to_string)
}

fn sqrt(x: Decimal) -> R<Decimal> {
    if x < Decimal::ZERO {
        return fail(format!("sqrt({x}): the square root of a negative number"));
    }
    checked(x.sqrt())
}

fn as_decimal(v: V) -> V {
    match v {
        V::Int(i) => V::Dec(Decimal::from(i)),
        other => other,
    }
}

fn text_of(f: &str, v: &V) -> R<String> {
    match v {
        V::Text(t) => Ok(t.to_string()),
        other => fail(format!("{f} takes text, not {other}")),
    }
}

fn date_of(f: &str, v: &V) -> R<NaiveDate> {
    match v {
        V::Date(d) => Ok(*d),
        other => fail(format!("{f} takes a date, not {other}")),
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// HMAC-SHA256 (RFC 2104).
fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    inner.update(msg);
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

/// The letters and digits of an identifier, upper case: spaces, dots, dashes and slashes go.
fn compact(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, ' ' | '.' | '-' | '/' | '\u{a0}'))
        .flat_map(|c| c.to_uppercase())
        .collect()
}

fn digits(s: &str) -> Option<Vec<u32>> {
    s.chars().map(|c| c.to_digit(10)).collect()
}

/// The Luhn check (cards, the Italian VAT number, the Swedish one…).
fn luhn(ds: &[u32]) -> bool {
    let sum: u32 = ds
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &d)| {
            if i % 2 == 1 {
                let x = d * 2;
                if x > 9 {
                    x - 9
                } else {
                    x
                }
            } else {
                d
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

pub(crate) fn luhn_valid(s: &str) -> bool {
    let s = compact(s);
    !s.is_empty() && digits(&s).is_some_and(|d| d.len() >= 2 && luhn(&d))
}

/// The remainder by 97 of a number given as text of digits and letters (A = 10 … Z = 35), as
/// ISO 7064 MOD 97-10 reads it (IBAN).
fn mod97(s: &str) -> Option<u32> {
    let mut r: u32 = 0;
    for c in s.chars() {
        let v = c.to_digit(36)?;
        for d in v.to_string().chars() {
            r = (r * 10 + d.to_digit(10)?) % 97;
        }
    }
    Some(r)
}

/// An IBAN: two letters of a country, two check digits, 11 to 30 letters and digits, and the
/// remainder by 97 of it read from its fifth character is 1.
pub(crate) fn iban_valid(s: &str) -> bool {
    let s = compact(s);
    let b = s.as_bytes();
    if !(15..=34).contains(&b.len())
        || !b[..2].iter().all(u8::is_ascii_uppercase)
        || !b[2..4].iter().all(u8::is_ascii_digit)
        || !b.iter().all(u8::is_ascii_alphanumeric)
    {
        return false;
    }
    mod97(&format!("{}{}", &s[4..], &s[..4])) == Some(1)
}

/// Digits weighted and summed.
fn weighted(ds: &[u32], w: &[u32]) -> u32 {
    ds.iter().zip(w).map(|(d, w)| d * w).sum()
}

/// ISO 7064 MOD 11,10 (Germany, Croatia): the last digit checks the others.
fn mod11_10(ds: &[u32]) -> bool {
    let (body, check) = ds.split_at(ds.len() - 1);
    let mut p = 10;
    for d in body {
        let mut s = (d + p) % 10;
        if s == 0 {
            s = 10;
        }
        p = (2 * s) % 11;
    }
    let c = (11 - p) % 10;
    c == check[0]
}

/// The usual "11 minus the remainder" check digit: 11 gives 0, 10 is never valid.
fn mod11(ds: &[u32], w: &[u32]) -> bool {
    let (body, check) = ds.split_at(ds.len() - 1);
    match 11 - weighted(body, w) % 11 {
        11 => check[0] == 0,
        10 => false,
        c => check[0] == c,
    }
}

/// How a country's VAT number is checked: its number without the country's prefix, as digits.
type VatCheck = fn(&str) -> bool;

/// One row per country: its code (ISO 3166, and `EL` for Greece as the EU writes it), the
/// lengths and shape of its number, the check of its digits when it has one. A country is one
/// more row; what each checks is in docs/reference/stdlib.md.
const VAT: &[(&str, VatCheck)] = &[
    ("AT", |s| {
        // ATU + 8 digits
        let Some(rest) = s.strip_prefix('U') else {
            return false;
        };
        digits(rest).is_some_and(|d| {
            d.len() == 8 && {
                let f = |x: u32| x * 2 / 10 + x * 2 % 10;
                let s = d[0] + f(d[1]) + d[2] + f(d[3]) + d[4] + f(d[5]) + d[6];
                (10 - (s + 4) % 10) % 10 == d[7]
            }
        })
    }),
    ("AU", |s| {
        // the ABN: 11 digits, the first less one, weighted, a multiple of 89
        digits(s).is_some_and(|mut d| {
            d.len() == 11 && d[0] >= 1 && {
                d[0] -= 1;
                weighted(&d, &[10, 1, 3, 5, 7, 9, 11, 13, 15, 17, 19]).is_multiple_of(89)
            }
        })
    }),
    ("BE", |s| {
        let s = if s.len() == 9 {
            format!("0{s}")
        } else {
            s.to_string()
        };
        digits(&s).is_some_and(|d| {
            d.len() == 10 && d[0] <= 1 && {
                let n: u64 = s[..8].parse().unwrap_or(0); // fallback: 8 digits always parse
                let c: u64 = s[8..].parse().unwrap_or(0); // fallback: 2 digits always parse
                97 - n % 97 == c
            }
        })
    }),
    ("BG", |s| {
        digits(s).is_some_and(|d| d.len() == 9 || d.len() == 10)
    }),
    ("CH", |s| {
        // CHE-123.456.789 (MWST/TVA/IVA after it are left out)
        let s = s.strip_prefix('E').unwrap_or(s);
        let s = s
            .trim_end_matches("MWST")
            .trim_end_matches("TVA")
            .trim_end_matches("IVA");
        digits(s).is_some_and(|d| d.len() == 9 && mod11(&d, &[5, 4, 3, 2, 7, 6, 5, 4]))
    }),
    ("CY", |s| {
        s.len() == 9 && digits(&s[..8]).is_some() && s.as_bytes()[8].is_ascii_uppercase()
    }),
    ("CZ", |s| {
        digits(s).is_some_and(|d| (8..=10).contains(&d.len()))
    }),
    ("DE", |s| {
        digits(s).is_some_and(|d| d.len() == 9 && d[0] != 0 && mod11_10(&d))
    }),
    ("DK", |s| {
        digits(s).is_some_and(|d| {
            d.len() == 8 && weighted(&d, &[2, 7, 6, 5, 4, 3, 2, 1]).is_multiple_of(11)
        })
    }),
    ("EE", |s| digits(s).is_some_and(|d| d.len() == 9)),
    ("EL", |s| digits(s).is_some_and(|d| d.len() == 9)),
    ("ES", |s| {
        // a letter or a digit, 7 digits, a letter or a digit
        let b = s.as_bytes();
        b.len() == 9
            && b[0].is_ascii_alphanumeric()
            && b[1..8].iter().all(u8::is_ascii_digit)
            && b[8].is_ascii_alphanumeric()
    }),
    ("FI", |s| {
        digits(s).is_some_and(|d| d.len() == 8 && mod11(&d, &[7, 9, 10, 5, 8, 4, 2]))
    }),
    ("FR", |s| {
        // a key of 2 characters, then the SIREN (9 digits): numeric keys are checked
        if s.len() != 11 {
            return false;
        }
        let (key, siren) = s.split_at(2);
        let Some(sd) = digits(siren) else {
            return false;
        };
        match key.parse::<u64>() {
            Ok(k) => {
                let n: u64 = sd.iter().fold(0, |a, d| a * 10 + *d as u64);
                (12 + 3 * (n % 97)) % 97 == k
            }
            Err(_) => key.bytes().all(|b| b.is_ascii_alphanumeric()),
        }
    }),
    ("GB", |s| {
        // 9 digits (12 for a branch): weights 8…2 and the last two, a multiple of 97 (or with
        // 55 added, the numbers given since 2010); GD and HA numbers of 3 digits
        if (s.starts_with("GD") || s.starts_with("HA")) && s.len() == 5 {
            return digits(&s[2..]).is_some();
        }
        digits(s).is_some_and(|d| {
            (d.len() == 9 || d.len() == 12) && {
                let w = weighted(&d[..7], &[8, 7, 6, 5, 4, 3, 2]);
                let c = d[7] * 10 + d[8];
                (w + c).is_multiple_of(97) || (w + c + 55).is_multiple_of(97)
            }
        })
    }),
    ("HR", |s| {
        digits(s).is_some_and(|d| d.len() == 11 && mod11_10(&d))
    }),
    ("HU", |s| digits(s).is_some_and(|d| d.len() == 8)),
    ("IE", |s| {
        // 7 digits and one or two letters, or the old form: a digit, a letter or + or *, 5
        // digits, a letter
        let b = s.as_bytes();
        (b.len() == 8 || b.len() == 9)
            && b[0].is_ascii_digit()
            && b[2..7].iter().all(u8::is_ascii_digit)
            && b[7].is_ascii_uppercase()
            && (b[1].is_ascii_digit() || b[1].is_ascii_uppercase() || b[1] == b'+' || b[1] == b'*')
            && (b.len() == 8 || b[8].is_ascii_uppercase())
    }),
    ("IT", |s| {
        // 11 digits, Luhn; the office (digits 8–10) is from 001 to 100, or 120, 121, 888, 999
        digits(s).is_some_and(|d| {
            let office = d.get(7..10).map(|o| o[0] * 100 + o[1] * 10 + o[2]);
            d.len() == 11
                && luhn(&d)
                && office
                    .is_some_and(|o| (1..=100).contains(&o) || matches!(o, 120 | 121 | 888 | 999))
        })
    }),
    ("LT", |s| {
        digits(s).is_some_and(|d| d.len() == 9 || d.len() == 12)
    }),
    ("LU", |s| {
        // 8 digits: the first 6 by 89 leave the last 2
        digits(s).is_some_and(|d| {
            d.len() == 8 && d[..6].iter().fold(0, |a, x| a * 10 + x) % 89 == d[6] * 10 + d[7]
        })
    }),
    ("LV", |s| digits(s).is_some_and(|d| d.len() == 11)),
    ("MT", |s| digits(s).is_some_and(|d| d.len() == 8)),
    ("NL", |s| {
        // 9 digits, B, 2 digits: weights 9…2 (the old numbers), or 97 as for an IBAN (2020)
        let b = s.as_bytes();
        b.len() == 12
            && b[9] == b'B'
            && digits(&s[..9]).is_some()
            && digits(&s[10..]).is_some()
            && (digits(&s[..9])
                .is_some_and(|d| weighted(&d[..8], &[9, 8, 7, 6, 5, 4, 3, 2]) % 11 == d[8])
                || mod97(&format!("NL{s}")) == Some(1))
    }),
    ("NO", |s| {
        // the organisation number, MVA after it left out
        let s = s.trim_end_matches("MVA");
        digits(s).is_some_and(|d| d.len() == 9 && mod11(&d, &[3, 2, 7, 6, 5, 4, 3, 2]))
    }),
    ("PL", |s| {
        digits(s).is_some_and(|d| {
            d.len() == 10 && weighted(&d[..9], &[6, 5, 7, 2, 3, 4, 5, 6, 7]) % 11 == d[9]
        })
    }),
    ("PT", |s| {
        digits(s).is_some_and(|d| {
            d.len() == 9 && {
                let r = 11 - weighted(&d[..8], &[9, 8, 7, 6, 5, 4, 3, 2]) % 11;
                (if r >= 10 { 0 } else { r }) == d[8]
            }
        })
    }),
    ("RO", |s| {
        digits(s).is_some_and(|d| (2..=10).contains(&d.len()))
    }),
    ("SE", |s| {
        // 12 digits: the organisation number (Luhn) and 01
        digits(s).is_some_and(|d| d.len() == 12 && s.ends_with("01") && luhn(&d[..10]))
    }),
    ("SI", |s| digits(s).is_some_and(|d| d.len() == 8)),
    ("SK", |s| {
        digits(s).is_some_and(|d| d.len() == 10) && s.parse::<u64>().is_ok_and(|n| n % 11 == 0)
    }),
    ("US", |s| {
        // the EIN: 9 digits (12-3456789), a prefix the IRS gives
        digits(s).is_some_and(|d| {
            d.len() == 9 && {
                let p = d[0] * 10 + d[1];
                !matches!(
                    p,
                    0 | 7 | 8 | 9 | 17 | 18 | 19 | 28 | 29 | 49 | 69 | 70 | 78 | 79 | 89 | 96 | 97
                )
            }
        })
    }),
];

/// Whether `number` is a well-formed VAT (or tax) number of `country`; `None` when no row of
/// `VAT` is about that country. The number may carry its country's prefix (`IT…`).
pub(crate) fn vat_valid(country: &str, number: &str) -> Option<bool> {
    let c = country.trim().to_uppercase();
    let c = if c == "GR" { "EL".to_string() } else { c };
    let check = VAT.iter().find(|v| v.0 == c)?.1;
    let n = compact(number);
    let n = n.strip_prefix(c.as_str()).unwrap_or(&n);
    // Greece's numbers also carry GR; Switzerland's CHE (its rule takes the E left)
    let n = if c == "EL" {
        n.strip_prefix("GR").unwrap_or(n)
    } else {
        n
    };
    let n = if c == "CH" {
        n.strip_prefix("CH").unwrap_or(n)
    } else {
        n
    };
    Some(!n.is_empty() && check(n))
}

/// The working week: the days of the weekend (1 Monday … 7 Sunday) and the holidays.
struct Week {
    weekend: [bool; 8],
    holidays: HashSet<NaiveDate>,
}

impl Week {
    fn of(f: &str, holidays: Option<V>, weekend: Option<V>) -> R<Week> {
        let mut w = Week {
            weekend: [false; 8],
            holidays: HashSet::new(),
        };
        match weekend {
            None => {
                w.weekend[6] = true;
                w.weekend[7] = true;
            }
            Some(V::List(ds) | V::Set(ds)) => {
                for d in ds.iter() {
                    match d {
                        V::Int(i @ 1..=7) => w.weekend[*i as usize] = true,
                        other => return fail(format!("{f}: `weekend` lists the days from 1 (Monday) to 7 (Sunday), not {other}")),
                    }
                }
            }
            Some(other) => return fail(format!("{f}: `weekend` is a list of days from 1 (Monday) to 7 (Sunday) (`weekend=[5, 6]`), not {other}")),
        }
        match holidays {
            None | Some(V::None) => {}
            Some(V::List(ds) | V::Set(ds)) => {
                for d in ds.iter() {
                    match d {
                        V::Date(d) => {
                            w.holidays.insert(*d);
                        }
                        V::None => {}
                        other => {
                            return fail(format!("{f}: `holidays` is a list of dates, not of {other}"))
                        }
                    }
                }
            }
            Some(other) => {
                return fail(format!(
                    "{f}: `holidays` is a list of dates (`holidays=Holiday.all().map(h => h.date)`), not {other}"
                ))
            }
        }
        if w.weekend[1..].iter().all(|x| *x) {
            return fail(format!("{f}: a week with no working day"));
        }
        Ok(w)
    }

    fn works(&self, d: NaiveDate) -> bool {
        !self.weekend[d.weekday().number_from_monday() as usize] && !self.holidays.contains(&d)
    }

    /// `n` working days after `d` (before it when `n` < 0); 0: `d` itself, or the first working
    /// day after it when it is not one.
    fn add(&self, d: NaiveDate, n: i64) -> R<NaiveDate> {
        let step = if n < 0 { -1 } else { 1 };
        let mut left = n.abs();
        let mut day = d;
        let mut walked = 0;
        if n == 0 {
            while !self.works(day) {
                day += Duration::days(1);
                walked += 1;
                if walked > MAX_DAYS {
                    return fail("add_business_days: no working day in 100 years");
                }
            }
            return Ok(day);
        }
        while left > 0 {
            day += Duration::days(step);
            walked += 1;
            if walked > MAX_DAYS {
                return fail("add_business_days: more than 100 years of days");
            }
            if self.works(day) {
                left -= 1;
            }
        }
        Ok(day)
    }

    /// The working days from `a` (included) to `b` (excluded); negative when `b` is before `a`.
    fn between(&self, a: NaiveDate, b: NaiveDate) -> R<i64> {
        let (from, to, sign) = if a <= b { (a, b, 1) } else { (b, a, -1) };
        if (to - from).num_days() > MAX_DAYS {
            return fail("business_days_between: more than 100 years apart");
        }
        let mut n = 0;
        let mut d = from;
        while d < to {
            if self.works(d) {
                n += 1;
            }
            d += Duration::days(1);
        }
        Ok(n * sign)
    }
}
