# The standard library

The standard library is the part of the language that a project gets without writing it:
numbers, statistics, loans and interest, payment terms and working days, the check digits of
identifiers, hashes, and values drawn at random. It is visible in every module, with no
import.

It is made of two parts:

- **a few primitives built into the engine**, for what TypeRule code cannot compute by itself
  or not exactly: `pow`, `sqrt`, `ln`, `exp`, the statistics of a collection, the identifier
  checks, the hashes, random values, working days;
- **modules written in TypeRule** with those primitives (`std.finance`, `std.calendar`, and
  `std.money`, `std.uom`, `std.org`, `std.time` described in
  [Projects and modules](/reference/projects-and-modules#the-standard-library)). Their source
  is in the repository (`std/*.tr`), and they read like any other TypeRule code.

Nothing here depends on a country. What differs from one country to another is data: the
holidays a project keeps, its weekend, the rows of the table of VAT numbers.

A function of the project with the same name as a primitive hides it: a project that already
had its own `fn sha256(…)` keeps it. The names of the functions written in TypeRule
(`annuity_payment`, `due_date`…) are reserved, like the rest of the standard library.

## Numbers

| Method | Applies to | Result |
|---|---|---|
| `x.pow(n)` | `Int`, `Decimal`, `Percent`; `n` a whole number from −4096 to 4096 | `x` to the power `n`, exact while it fits in 28 digits: `2.pow(10)` is `1024` (an `Int` stays an `Int`), `2.pow(-2)` is `0.25`, `(1 + 3% / 12).pow(240)` |
| `x.sqrt()` | `Int`, `Decimal` | the square root, a `Decimal`; of a negative number, an error |
| `x.ln()` | `Int`, `Decimal` | the natural logarithm; of a number not above 0, an error |
| `x.exp()` | `Int`, `Decimal` | *e* to the power `x` |

A result too large for a decimal (about 7.9 × 10²⁸) is an error, never a wrong value. Amounts
and quantities have no `pow`: take `.raw`, compute, and multiply back
(`principal * (1 + rate).pow(n)`).

## Statistics

They apply to any collection, like `sum` and `avg`, with the values themselves or with a
function that gives them: `orders.median(o => o.days_to_ship)`.

| Method | Result | Notes |
|---|---|---|
| `.median()` · `.median(x => v)` | the middle value; with an even count, the mean of the two in the middle | numbers, amounts, quantities, durations; a whole number gives a `Decimal`; `none` when empty |
| `.percentile(p)` · `.percentile(p, x => v)` | the value below which `p` of the values fall | `p` from `0%` to `100%`; between two values it interpolates, as spreadsheets' `PERCENTILE`: `[1, 2, 3, 4, 5].percentile(90%)` is `4.6` |
| `.variance()` · `.variance(x => v)` | the variance of a sample (divided by n − 1, as `VAR`) | numbers only (`.raw` of amounts); `none` for fewer than two values |
| `.stddev()` · `.stddev(x => v)` | the standard deviation of a sample (as `STDEV`) | as `variance` |
| `.avg(x => v, by=x => w)` | the mean of the values weighted by `w`: Σ v·w / Σ w | the weights are numbers (`.raw` of a quantity): `lines.avg(l => l.price, by=l => l.qty.raw)` |

A value that is `none` is an error, as for `sum`: give it a default with `??` or leave it out
with `where`.

## Loans and interest: `std.finance`

A rate is the rate of **one period**: 3% a year paid monthly is `3% / 12`. Amounts are
rounded to their currency as `.round()` rounds them, and the last installment of a schedule
takes what rounding left, so that the installments always repay the principal exactly.

| Function | Result |
|---|---|
| `annuity_payment(principal, rate, periods)` | the installment of a loan repaid in equal installments: principal · r / (1 − (1 + r)⁻ⁿ) |
| `amortization(principal, rate, periods)` | the schedule of that loan: a list of `(n, payment, interest, repaid, balance)`, one per period |
| `amortization_linear(principal, rate, periods)` | the schedule of a loan that repays the same principal every period (the installments go down) |
| `compound(amount, rate, periods)` | what `amount` becomes after `periods` periods, the interest added each period |
| `simple_interest(amount, rate, years)` | amount · rate · years |
| `year_fraction(start, end, convention)` | the fraction of a year between two dates, by a convention of `enum DayCount: Act365, Act360, Thirty360` |
| `npv(rate, flows, at_start=false)` | the net present value of cash flows (`Decimal`), one per period, the first at the end of the first period (now, with `at_start=true`) |
| `irr(flows)` | the internal rate of return of cash flows, the first now: the rate at which their present value is zero, to 10 decimals; `none` when there is none between −99% and 1000% |

```typerule
test "a mortgage":
    expect annuity_payment(100000.00 EUR, 3% / 12, 240) == 554.60 EUR

    let plan = amortization(100000.00 EUR, 3% / 12, 240)
    expect plan.first()?.interest == 250.00 EUR
    expect plan.sum(r => r.repaid) == 100000.00 EUR
    expect plan.last()?.balance == 0.00 EUR

test "rates":
    expect compound(1000.00 EUR, 5%, 2) == 1102.50 EUR
    expect irr([-100.0, 110.0]) == 0.1
    expect year_fraction(2026-01-31, 2026-03-31, Thirty360) == 60 / 360
```

A schedule is a list of tuples: keep it in records with a `for` in an action, show it in a
view, or sum it.

## Payment terms and working days: `std.calendar`

| Function | Result |
|---|---|
| `due_date(start, days, end_of_month=false, day_after=0)` | the due date of a payment term: `days` after `start`, then the end of that month when `end_of_month`, then `day_after` days more. 30 days end of month: `due_date(d, 30, end_of_month=true)`; end of month + 10: `…, day_after=10` |
| `installments(amount, start, days, end_of_month=false)` | the amount split into equal installments due `days` after `start` (`[30, 60, 90]`): a list of `(due, amount)` that adds up to the amount, the cents rounding leaves to the first ones |
| `is_business_day(date, holidays=[…], weekend=[6, 7])` | the date is neither a day of the weekend nor a holiday |
| `add_business_days(date, n, holidays=[…], weekend=[6, 7])` | `n` working days later (earlier when `n` < 0); `n` = 0 gives the date itself, or the next working day when it is not one |
| `business_days_between(start, end, holidays=[…], weekend=[6, 7])` | the working days from `start` (included) to `end` (excluded) |

The weekend is a list of days from 1 (Monday) to 7 (Sunday): Saturday and Sunday unless said
otherwise (`weekend=[5, 6]` for Friday and Saturday, `weekend=[7]` for Sunday only). The
holidays are a list of dates the project keeps, usually in an entity of its own, so that each
company or country has its calendar:

```typerule
entity Holiday:
    date: Date
    name: Text
    country: Text

fn holidays(country: Text) -> [Date]:
    return Holiday.where(h => h.country == country).map(h => h.date)

entity Shipment:
    country: Text
    expected: Date?

    action plan:
        expected = add_business_days(today(), 2, holidays=holidays(country))
```

Dates have, besides `.year`, `.month` and `.weekday`, the whole numbers `.month_number` (1 to
12) and `.day` (1 to 31), and `start.days_until(end)`: the days from one to the other (negative
when `end` is before).

## Identifiers

| Function | True when |
|---|---|
| `iban_valid(text)` | the text is an IBAN: two letters, two check digits, 11 to 30 letters and digits, and its check digits are right (ISO 13616, remainder 1 by 97). Spaces are allowed |
| `luhn_valid(text)` | the digits pass the Luhn check (payment cards and many identifiers) |
| `vat_valid(country, number)` | the number is a well-formed VAT or tax number of the country |

`vat_valid` takes the country's code (ISO 3166: `"IT"`, `"DE"`, `"US"`; `"EL"` or `"GR"` for
Greece) and the number, with or without the country's prefix, spaces, dots and dashes. It
checks what can be checked without asking anyone: the shape of the number and, where the
country has one, its check digit. A country with no row is an error
(`` vat_valid: no rule for the country `ZZ` ``), never a silent `false`.

| Countries | What is checked |
|---|---|
| AT, AU (ABN), BE, CH (UID), DE, DK, FI, FR, GB, HR, IT, LU, NL, NO, PL, PT, SE, SK | shape and check digit |
| BG, CY, CZ, EE, EL, ES, HU, IE, LT, LV, MT, RO, SI, US (EIN) | shape |

A number can be well formed and still not exist, or no longer be active. Whether it is
registered is asked to the authority that keeps the register (VIES for the European Union,
the HMRC for the United Kingdom…) with an HTTP [connection](/reference/connections):

```typerule
entity Customer:
    country: Text
    vat_number: Text?
    check vat_number == none or vat_valid(country, vat_number ?? ""), "The VAT number is not well formed"
```

A country is one more row of the table in the engine
(`crates/typerule-runtime/src/interp/stdlib.rs`, `VAT`): its code, and a function of a few
lines that checks the number.

## Hashes

| Function | Result |
|---|---|
| `sha256(text)` | the SHA-256 of the text (UTF-8), 64 hexadecimal digits |
| `base64(text)` | the text (UTF-8) in base64: a document a JSON body carries as text (Aruba's `dataFile`) |
| `from_base64(text)` | the text written in base64 (standard or url-safe, padded or not), a `Text?`: none when it is not base64 of UTF-8 text. A JSON inside: `Note.parse(from_base64(t) ?? fail "not base64")` |
| `hmac_sha256(text, key)` · `hmac_sha256(text, key=k)` | the HMAC-SHA256 of the text with the key, in hexadecimal: the signature many services ask of a request |

## Values drawn at random

| Function | Result |
|---|---|
| `random_code(length)` | a code of `length` (1 to 256) capital letters and digits, without those read wrong aloud (0 and O, 1, I and L) |
| `random_int(from, to)` | a whole number from `from` to `to`, both included |

They are not allowed in a formula, for the reason of `now()`: a formula gives the same result
from the same data. In an action, a reaction or a default they draw from the **seed of the
transaction**: the engine gives each transaction its own and keeps it with it, so that
replaying the transaction ([Explaining a transaction](/reference/testing#explaining-a-transaction))
draws the same values. In tests the values drawn are the same at every run, so a test that
reads a code drawn gets the same code every time.

They are not for secrets: a password, a token or a key is made by the platform, never by a
program.

```typerule
entity Coupon:
    code: Text default random_code(8)
```
