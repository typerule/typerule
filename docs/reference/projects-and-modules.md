# Projects and modules

A TypeRule project is a folder with a `typerule.toml` file. Every `.tr` file under it is a
module, and modules see each other only through explicit imports. Two folders are special:
`tests/` and `migrations/` hold scripts, which see the whole project without imports.

## Layout

```text
shop/
├── typerule.toml            marks the project root
├── core/
│   └── base.tr            module core.base
├── partners.tr            module partners
├── sales.tr               module sales
├── metrics.lock           written by `typerule certify`
├── typerule.lock          the connectors vendored (`typerule connectors update`)
├── connectors/
│   └── stripe/            a connector: modules connectors.stripe.objects, …
├── customs.csv            data for a migration (`load from`)
├── migrations/
│   └── 2026-12-01_customs.tr   script: migrations.2026-12-01_customs
├── tests/
│   ├── fixtures.tr        script: tests.fixtures
│   └── sales.test.tr      script: tests.sales.test
├── interfaces/            apps, views, record views (`.tri`)
├── locales/
│   ├── messages.pot       the names and texts to translate (`typerule locales extract`)
│   └── it.po              their translation in Italian
└── .typerule/
    └── data.db            default SQLite database (created by `typerule db init`)
```

| Rule | Detail |
|---|---|
| Project root | The nearest folder, from the given path upwards, that contains a `typerule.toml` file. Every command accepts a path inside the project. |
| Source files | Every `*.tr` file below the root, at any depth. |
| Skipped folders | Folders whose name starts with `.`, `target`, `node_modules`, and any sub-folder that has its own `typerule.toml` (a nested project). |
| Connectors | In a project that declares `[connectors]`, `connectors/<alias>/` of each alias, without its `tests/`; nothing else of `connectors/`. |
| Encoding | UTF-8. See [Syntax](/reference/syntax). |

## `typerule.toml`

```toml
[project]
name = "shop"
edition = "2026"

[database]
url = "sqlite:data/shop.db"
```

| Key | Used for |
|---|---|
| `[project] name` | The name of the project. The tools do not read it yet: the file's presence is what marks the root. |
| `[project] edition` | The edition of the language the project is written in. Today there is one, `2026`, also the default when the key is missing. An edition this version of TypeRule does not know stops every command with an error, rather than reading the code differently. |
| `[project] units` | The families of units of measure the project uses beside the metric ones: `units = ["us", "engineering"]` (`customary`, `us`, `imperial`, `engineering`); see [Types](/reference/types#families-of-units). A name that is not a family stops every command with an error. |
| `[database] url` | The database of the `typerule db`, `typerule change`, `typerule token` and `typerule serve` commands, when `--url` is not given. A relative `sqlite:` path is resolved from the project root. |
| `[vars]` | The variables whose values depend on where the app runs, some of them secret: [Variables and connections](/reference/connections#variables). |
| `[connections.<name>]` | The systems the app sends to (HTTP, SMTP): [Variables and connections](/reference/connections#connections). |
| `[connectors]` | The connectors the project uses, by alias: `stripe = "1.0"` (the registry), `{ git = "…", tag = "v1.4.0" }`, `{ path = "…" }`; vendored in `connectors/<alias>/` and pinned by `typerule.lock`: [Connectors](/reference/connectors). |
| `[files]` | Where the files of `File` fields are kept: [Files](#files). |
| `[data]` | How much the project keeps: `history` (the default of its entities: `full`, `none`, `"last 10"`, `"1 year"`), `inbox` and `outbox` (how long the messages received and the events sent are kept once closed: `"90 days"`, `"forever"`, `"30 days, then archive"`), `archive_after` (the history older than that moved to archives by the sweep, `"2 years"`): [Retention and erasure](/reference/retention#how-much-history-history). |

When neither `--url` nor `[database] url` is given, the database is
`sqlite:<root>/.typerule/data.db`. Database URLs are described in [Storage](/reference/storage#database-urls).

### Files

The bytes of the files of `File` fields ([Types](/reference/types#files)) are kept outside the
database. Without a `[files]` section they are in the folder `.typerule/files` of the project,
and the server itself answers their signed URLs. In production they go to an S3 compatible
bucket (AWS, Hetzner, Cloudflare R2, MinIO):

```toml
[vars]
FILES_KEY = { secret = true }
FILES_SECRET = { secret = true }
CDN_TOKEN_KEY = { secret = true }

[files]
url = "s3://acme-files/prod"
endpoint = "https://fsn1.your-objectstorage.com"
region = "eu-central"
key = { var = "FILES_KEY" }
secret = { var = "FILES_SECRET" }
cdn = "https://files.acme.example.com"
cdn_secret = { var = "CDN_TOKEN_KEY" }
```

| Key | Meaning |
|---|---|
| `url` | `s3://bucket/prefix`: the bucket, and the prefix every key goes under. Or a folder of the machine: `file:/srv/acme/files`, or relative to the project (`file:data/files`). |
| `endpoint` | The address of an S3 compatible service other than AWS (reached with paths, `https://endpoint/bucket/…`). Without it, AWS. |
| `region` | The bucket's region (`us-east-1` when not said). |
| `key`, `secret` | The access key and its secret: always secret variables (`{ var = "NAME" }`), never written in the file. Needed for a bucket. |
| `cdn` | Optional: downloads go through this CDN, whose origin is the bucket. |
| `cdn_secret` | With `cdn`: the secret variable its download tokens are signed with. |

`url`, `endpoint`, `region` and `cdn` may also be variables (`{ var = "FILES_URL" }`).

In the store, a file is at `files/<sha256>` (under the prefix) and never changes, so a cache
may keep it for ever; an upload waits at `uploads/<id>` until the server checks it. The browser
puts and gets the bytes itself, with URLs the server signs: they never pass through the server.
For a bucket, allow the web client's origin in the bucket's CORS rules (`PUT` and `GET`).

With a CDN, a download is `https://files.acme.example.com/<prefix>/files/<sha256>?expires=<unix time>&token=<hex>`,
where `token` is the HMAC-SHA256, with the value of `cdn_secret`, of the path and the expiry
written one after the other (`/prod/files/ab12…1767225600`). The CDN checks the token at its
edge (as Bunny's and CloudFront's signed URLs do) and fetches the object from the bucket. A
download forced with `?download` goes to the bucket, so that it gets the disposition asked
for.

## Translations

The names of the code are the project's: `Order`, `delivery`, `confirm`, `Draft`; so are the
texts of its interface files (a section's title, an alert). A user who reads another language
sees them translated, from a file per language in `locales/`, in gettext's format (`.po`: the
one Poedit, Weblate, Crowdin and language models all read), named by the language (`it.po`,
`de.po`, `pt-BR.po`). The code does not change:

```po
#. Field of Order: a date
#: orders.tr:12
msgctxt "name"
msgid "delivery"
msgstr "Consegna"

#. Only in Order: the number of an order
msgctxt "Order.number"
msgid "number"
msgstr "Numero d'ordine"

#. An alert (warning) in the record view of Order
#. {short_lines} is: values of the record, keep it as written
#: interfaces/fresh/records.tri
msgid "{short_lines} lines are not fully picked"
msgstr "{short_lines} righe non sono prelevate del tutto"
```

| Entry | What it translates |
|---|---|
| `msgctxt "name"` | a name of the model wherever it is shown: an entity, a field, an action (or a flow's transition), the value of a choice, a role |
| `msgctxt "Order.number"` | a name of one entity, where it reads otherwise there (written by hand; kept while the entity has it) |
| no `msgctxt` | a text of the interface files, as written: record views' sections, alerts, summaries, actions' labels and questions |

The files are kept in step with the code by `typerule locales` ([CLI](/reference/cli#translations-typerule-locales)):

1. `typerule locales extract` writes the template, `locales/messages.pot`: every entry, with
   what it is (`#.`) and where it is written (`#:`);
2. `typerule locales update it` makes `locales/it.po`, or brings it in step: translations kept,
   new entries empty, a text that changed carried over and marked `#, fuzzy` (not shown until
   someone looks at it again and takes the mark away), what the project no longer has kept
   as obsolete (`#~`, its translation not lost);
3. `typerule locales todo it -o todo.po` writes only what is left to translate or to look at:
   what to give a translator or a language model (the comments say what each entry is, so
   little else is needed);
4. `typerule locales merge it todo.po` takes the translations in, then checks them.

`typerule check` refuses a translation that loses or adds a value (`{short_lines}`), a plural
without the forms of its language (`Plural-Forms`, written by `update`), a file not named by a
language or that does not read; it warns of an entry that names nothing of the project (shown
nowhere), and says how many entries are left to translate or to look at again.

The web client shows the user's language: the one chosen in the account menu (at the foot of the
sidebar, **Language of the names**), else the
browser's (`it-IT` reads `it.po`), else the names as the code writes them; an entry not
translated, or fuzzy, is shown as written. The server sends the translations with the model
(`GET /v1/model`, `locales`).

## Modules

Each file is one module. Its name is its path relative to the root, without the extension,
with `/` replaced by `.`:

| File | Module |
|---|---|
| `sales.tr` | `sales` |
| `core/base.tr` | `core.base` |
| `tests/sales.test.tr` | `tests.sales.test` |

A module contains top-level declarations: `entity`, `record`, `trait`, `extend`, `enum`,
`ledger`, `fn`, `const`, `event`, `seed`, reactions (`on …`, `before …`), `role`,
`deny` / `allow` rules, `view`, `report`, `metric`, `control`, `migration`, `change`,
`fixture` and `test`. Each is described in its own page.

A name is declared once in the whole project: the database, the API and the studio name an
entity, a record, an enum, a function or an event by itself, without its module. Two
declarations with the same name are an error, in one module or in two:

```text
error: `Customer` is already declared at sales.tr:3
error: `Order` is already declared at purchases.tr:3: a name is declared once in the project, in one module (the database, the API and the studio name it by itself)
```

## Imports

```typerule
from core.base import Address, Document
from partners import Partner, PaymentTerm
```

`from <module> import <name>, …` makes declarations of another module visible by their
name. There is no `import module` form and no renaming; every name is imported explicitly.

A module written with dots before it is **relative** to the package of the importing module
(the folder it is in), as in Python: in `connectors/stripe/events.tr` (module
`connectors.stripe.events`), `from .objects import StripePaymentIntent` imports from
`connectors.stripe.objects`, `from ..shared import X` from `connectors.shared`. A connector's
modules import each other so, whatever alias the project gives it.

```typerule
# sales/orders.tr: the module sales.lines
from .lines import SalesLine
```

A connector is imported by its alias, `from connectors.stripe import StripeCharge`: the names its
modules declare, those it lists in `exports` ([Connectors](/reference/connectors#writing-a-connector)),
whichever module of them declares each.

| Situation | Message |
|---|---|
| A name used without importing it | `` unknown type `Customer`: it is declared in `sales`, add `from sales import Customer` `` |
| A type written with its module's path (`sales.Order`) | `` unknown type `sales.Order`: a type is named by itself (`Order`), imported with `from … import Order` `` (only a migration's `old.Text` names a type with a prefix) |
| The module does not exist | `` unknown module `sale` `` |
| The name is not in that module | `` `Nope` is not declared in module `sales` `` |
| A module imports itself | ``a module cannot import itself`` |
| A relative import above the root | ``` `..up` goes above the project: `app` is in its root folder ``` |
| A connector importing the project | `` a connector depends on the standard library only: `connectors.stripe.events` cannot import `orders` (its own modules it imports relatively: `from .records import …`) `` |
| A name a connector does not export | `` `StripeHelper` is not declared in the modules the connector `stripe` exports (generated.objects, events) `` |
| Two imports of the same name | warning: `` `Partner` is imported more than once `` |
| Cycles between modules | ``import cycle: billing → sales → billing (use `extend` in the higher module instead)`` |

Imports may not form cycles. Organize modules in layers (for example
`core` → `partners` → `products` → `sales` → `invoicing`). When a lower module's entity needs a
field that refers to a higher one, add it from the higher module with
[`extend`](/reference/entities#extend):

```typerule
# invoicing.tr: sales.tr cannot import Invoice, so invoicing adds the link itself
from sales import SalesOrder, SalesLine

extend SalesOrder:
    live invoices          # keeps following new invoices after the order is frozen
    invoices = lines.flat_map(l => l.invoice_lines).map(i => i.invoice).distinct()
```

## The standard library

Three modules are built into the compiler and are visible in every file without an import.
Their names are reserved: declaring an entity, enum or function with one of them is an error
(`` `Company` is declared in the standard library (`std.org`): use `extend Company:` ``); use
`extend` to add to their entities.

| Module | Declares |
|---|---|
| `std.money` | `enum Rounding: HalfEven, HalfUp, Up, Down` · `entity Currency` (`code`, `name`, `symbol`, `decimals` default 2, `rounding` default `HalfEven`: how `.round()` rounds its amounts, `active`) · `entity ExchangeRate` (`base`, `quote`, `date`, `rate`) · `fn exchange_rate(src: Currency, dst: Currency, on: Date) -> Decimal` · seeds for EUR, USD, GBP, CHF, JPY (0 decimals) and CNY |
| `std.uom` | `entity UomCategory` (`name`, `uoms`, `reference`) · `entity Uom` (`code`, `name`, `category`, `factor`, `divisor` default 1, `offset` default 0, `precision` default 0.001) · seeds for the metric units (`kg`, `l`, `m`, `m2`, `s`, `degC`, `km_h`, …); more with `[project] units = [...]`, see [Types](/reference/types#families-of-units) |
| `std.org` | `entity Company` (`name`, `currency`) · `entity User` (`login`, `name`, `roles`) · `entity Sequence` (`company`, `code`, `pattern` default `"{code}/{year}/{n:05}"`, `gapless`) · `builtin fn next_number(company: Company, code: Code, on: Date = today()) -> Code` |
| `std.finance` | `enum DayCount: Act365, Act360, Thirty360` · `fn annuity_payment`, `amortization`, `amortization_linear`, `compound`, `simple_interest`, `year_fraction`, `npv`, `irr`: see [The standard library](/reference/stdlib#loans-and-interest-std-finance) |
| `std.calendar` | `fn due_date`, `installments`: see [The standard library](/reference/stdlib#payment-terms-and-working-days-std-calendar) |

`next_number` gives the next number of a sequence, per company, code and year, filling the
pattern's `{code}`, `{year}` and `{n}` (with an optional [f-string format](/reference/syntax#f-strings):
`{n:05}`). Every sequence is gapless: the number is taken inside the transaction and kept
only if it commits, so a transaction that fails or is refused leaves no gap, and two
transactions that take a number of the same sequence at the same time are serialized (the
later one is refused as a conflict and retried). `gapless: true` states the requirement for
the readers of the model (invoices must have no gaps); `gapless: false` does not make the
engine skip numbers.

Projects add fields to these entities with `extend`, for example
`extend Company: vat_number: VatNumber unique`.

Currency and unit codes are names in every expression: `EUR` is the `Currency` record with
code `EUR`, `kg` is the `Uom` with code `kg`. The type checker learns which codes exist, and
which units belong to the same category, from the `seed` blocks (see
[Types](/reference/types#where-currencies-and-units-come-from)). To add a unit or a currency,
add a seed:

```typerule
seed:
    let packs = UomCategory(name="Packs")
    Uom(code="box", name="Box", category=packs, factor=1, precision=1)
    Currency(code="SEK", name="Swedish krona", symbol="kr")
```

`Money`, `Price`, `Qty`, `Exact`, `convert()`, `allocate()` and the other built-in
functions are part of the language itself, not of the standard library; see
[Types](/reference/types) and [Expressions](/reference/expressions#built-in-functions).

## Scripts: `tests/` and `migrations/`

A `.tr` file inside a top-level `tests/` or `migrations/` folder is a **script**. Scripts
differ from modules in two ways:

| | Modules | Scripts |
|---|---|---|
| Sees declarations of other modules | only what it imports | every declaration of every module, without imports |
| Can be imported by modules | yes | no: `` `tests.fixtures` is a script (tests, migrations): modules cannot import from it `` |
| Can import from other scripts | — | yes (`from tests.fixtures import italy`) |

Scripts usually contain `test`, `fixture`, `migration`, `change` and `temporary entity`
declarations, but these can be written in any file: a small project can keep its tests next
to its entities. A file directly in the root named `tests.tr` is an ordinary module.

```typerule
# tests/order_to_cash.test.tr
from tests.fixtures import italy

test "an order is invoiced":
    use italy
    let so = SalesOrder(customer=rossi, lines=[SalesLine(product=widget, qty=3 pcs)])
    expect so.total == 36.60 EUR
```

Here `SalesOrder` and `SalesLine` need no import (scripts see all modules), but the fixture
`italy`, declared in another script, does.

## Naming

The compiler does not enforce a naming style, but it relies on one convention:

| Kind | Style | Examples |
|---|---|---|
| Entities, records, traits, enums, ledgers, roles, events | `PascalCase` | `SalesOrder`, `Stock`, `SendEmail` |
| Enum variants and flow states | `PascalCase` | `Draft`, `Confirmed`, `OneProduct` |
| Fields, formulas, actions, functions, metrics, fixtures | `snake_case` | `credit_limit`, `create_invoice`, `italy` |
| Unit and currency codes | as seeded | `EUR`, `pcs`, `kg` |

In a [`match`](/reference/expressions#match) pattern, a name that starts with an upper-case
letter is a variant (or an entity type); a lower-case name binds the value. Name your
variants with a capital letter.

Most keywords are contextual, so ordinary words remain available as field names (`key`,
`parent`, `by`, `check`…). The reserved words are listed in [Syntax](/reference/syntax#keywords).
