<p align="center">
  <a href="https://typerule.com"><img src="https://typerule.com/logo.svg" alt="TypeRule" width="112"></a>
</p>

<h1 align="center">TypeRule</h1>

<p align="center">
  <b>The programming language for finance and operations.</b><br>
  As easy as a spreadsheet. More solid than an ERP.
</p>

<p align="center">
  <a href="https://github.com/typerule/typerule/actions/workflows/ci.yml"><img src="https://github.com/typerule/typerule/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="https://github.com/typerule/typerule/releases/latest"><img src="https://img.shields.io/github/v/release/typerule/typerule?color=facc15&label=release" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache%202.0-blue" alt="License: Apache 2.0"></a>
  <img src="https://img.shields.io/badge/built%20with-Rust-dea584?logo=rust&logoColor=white" alt="Built with Rust">
  <a href="https://typerule.com/sandbox"><img src="https://img.shields.io/badge/try%20it-in%20your%20browser-171717" alt="Try it in your browser"></a>
  <a href="https://typerule.com"><img src="https://img.shields.io/badge/docs-typerule.com-facc15" alt="Documentation"></a>
</p>

<p align="center">
  <a href="https://typerule.com/sandbox">Try it in your browser</a> ·
  <a href="https://typerule.com/tutorial/">Tutorial</a> ·
  <a href="https://typerule.com/reference/">Reference</a> ·
  <a href="examples/extended/README.md">A complete ERP</a>
</p>

---

The rules of a business belong to the people who run it: not lost in a spreadsheet, not buried
in an ERP. You write a few files of TypeRule: the data, the formulas, the processes, the
permissions and the metrics. TypeRule checks every line, and gives you the database, the API,
the screens and a check on every entry.

|  | Spreadsheets | ERP and custom apps | **TypeRule** |
|---|---|---|---|
| Getting started | fast | months of consultants or code | **a few files, the app builds itself as you save** |
| A wrong value | slips through, found weeks later | the rules are buried where nobody can check them | **refused at the entry, with the reason** |
| Who changed what | nobody knows | an audit module, if you bought one | **every value ever written, chained by hashes** |
| Changing the model | a column moved, a macro broken | a project | **checked on the whole system before it goes live** |

## From an orders spreadsheet to a working system

```python
entity Customer:
    name: Text
    orders: [Order] via customer

entity Product:
    name: Text
    cost: Money<EUR>
    price: Money<EUR>
    stock: Int where >= 0

entity Order:
    customer: Customer
    date: Date default today()
    lines: [OrderLine]
    state: enum(Draft, Confirmed, Shipped) default Draft

    margin = lines.sum(l => l.margin)

    flow state:
        Draft -> Confirmed by confirm
        Confirmed -> Shipped by ship

    action confirm:
        require margin > 0, "Below cost: this order loses money"

    action ship:
        for l in lines:
            l.product.stock = l.product.stock - l.qty

entity OrderLine:
    order: Order parent
    product: Product
    qty: Int where > 0 default 1

    margin = (product.price - product.cost) * qty

    check qty <= product.stock, "Not enough stock"
```

```console
$ typerule dev
the app on http://127.0.0.1:8080
```

That is the whole program. No customer typed twice, no twelve pumps sold with eight in stock,
no formula overwritten with a number: the database, the forms, the API and every check come
from these lines.

## Why TypeRule

**🛡️ Safe by design.** Rename a field, change a type, migrate years of data: TypeRule checks
the whole system first. A change that would break something never goes live, a migration that
fails changes nothing, and every change can be previewed and undone.
[Why it's safe →](https://typerule.com/safe-by-design)

**🔐 Permissions written as code.** Roles, row rules and hidden fields live next to the data,
and apply everywhere: in the app, in the API and inside every action. Deny wins. Sign-in by
email code and API tokens are built in.

```python
role Sales:
    read Customer, Product
    read, edit Order where o => o.created_by == me
    run Order.confirm where o => o.created_by == me
    hide Product.cost
```

**📜 An audit trail you don't have to build.** Every value ever written is kept, with who
changed it, when and why. The history is chained by hashes (`typerule db verify`), ledgers are
append-only, confirmed documents are frozen, and bulk changes need a second person's approval.
[Compliance →](https://typerule.com/compliance)

**📊 Certified metrics.** One definition of margin for the whole company, with an owner and a
definition in plain words. If a change anywhere in the model alters what it means, `typerule
check` stops until it is approved again.

**🌱 Environment forks.** Every branch gets its own environment, with sample data or a copy of
production. Try a migration on real data; production never notices.

**🤖 AI with guardrails.** Connect a project to Claude, ChatGPT or any MCP client. The
assistant writes a few dozen readable lines, TypeRule checks every one and runs the tests, and
nothing changes until you approve it. Money and units are types, rounding is explicit, and
permissions are written once.

## Batteries included

| Data | Access and compliance | Documents | Automation |
|---|---|---|---|
| Relations, formulas, rollups | Authentication | Files and documents | Workflows and flows |
| Validation rules | Roles, row and field permissions | PDF generation | Timers and deadlines |
| Money and units | Hash-chained history | Label printing | Events and webhooks |
| Ledgers, frozen records | Data retention | Document signing (PAdES, XAdES, OpenPGP) | Emails and messages |
| Migrations, bulk import/export | GDPR erasure and export | | File exchange, HTTP API |
| Hot and cold storage, SQLite or PostgreSQL | Tests and fixtures | | Live stream of commits |

**What you can build:** commissions and budgets, stock and shipments, work orders and job
costing, lab results and certificates, timesheets, non-conformities, purchasing, bookings.
No need to replace your ERP on day one: start where the spreadsheet hurts most. And
[what TypeRule is not](https://typerule.com/guide/what-typerule-is-not).

## Install

```bash
curl -fsSL https://typerule.com/install.sh | sh          # macOS, Linux
```

```powershell
irm https://typerule.com/install.ps1 | iex               # Windows
```

The installer puts the official binary in `~/.typerule/bin` and adds it to the PATH;
`typerule upgrade` updates it. The official binaries include **TypeRule Studio**, the web
interface of `typerule dev` and `typerule serve`, which is not in this repository (see
[License](#license)).

From the sources:

```bash
cargo build --release      # target/release/typerule; TYPERULE_WEB_DIST=<built studio> embeds a studio
```

## Getting started

```bash
mkdir shop && cd shop
typerule init                # name, SQLite or PostgreSQL, git
typerule dev                 # the app and the code editor on http://127.0.0.1:8080, applying every save
typerule cloud deploy        # online on TypeRule Cloud (typerule cloud login first)
```

Run it on your own servers with SQLite or PostgreSQL (nothing leaves your network), or let
TypeRule Cloud run it for you. The same project runs anywhere.

### Try the example ERP

```bash
typerule db init examples/extended --url sqlite:/tmp/demo.db
typerule db fixture italy examples/extended --url sqlite:/tmp/demo.db
typerule serve examples/extended --url sqlite:/tmp/demo.db --port 8091 --dev-login
```

With the official binary, open http://localhost:8091 and sign in as `admin`, `giulia` or
`marco`; a build from the sources serves the same API at `/v1`. Also:

```bash
typerule check examples/extended
typerule test examples/extended
typerule trace Invoice.due examples/extended
```

<details>
<summary><b>All the commands</b></summary>

| Command | What it does |
|---|---|
| `typerule init [path] [--name n] [--db sqlite\|postgres://…] [--yes]` | a new project: starter model, tests with a `demo` fixture, git repository |
| `typerule dev [path] [--port N] [--fixture name] [--reset]` | development: the studio (the app and the code editor), every saved change checked and applied to the database at once (migrations included); problems shown in the app, the last working version keeps running |
| `typerule check [path]` | names, types, formula cycles, flows, certified metrics |
| `typerule test [path] [--filter text] [--db sqlite\|postgres://…]` | runs the `test` blocks in memory, or on a fresh database per test (reloaded and verified afterwards) |
| `typerule trace Entity.field [path]` | what a value depends on, who writes it, who reads it |
| `typerule certify [names…] [--approved-by who] [path]` | records metric fingerprints in `metrics.lock` |
| `typerule fmt [--check] [path]` | formats sources (whitespace only) |
| `typerule db init [path] [--url u]` | creates the tables and commits the seeds |
| `typerule db status [path]` | schema fingerprint, commits, last hash |
| `typerule db migrate [--dry-run] [path]` | checks the data against what the new model changes, then changes the tables that changed, in one transaction |
| `typerule db verify [path]` | checks the hash chain and that every table matches the history |
| `typerule db provisional [path]` | provisional values left by migrations, with their deadline |
| `typerule db sweep [path]` | re-evaluates the rules that read the clock (run periodically; `serve` does it hourly) |
| `typerule db fixture <name> [path]` | loads a test fixture into a database (demo data) |
| `typerule change list \| preview <name> \| apply <name> --approved-by <login> \| revert <name> --approved-by <login>` | data changes with reason, requester and approval; reverting writes a new transaction |
| `typerule serve [path] [--port 8080] [--web dir] [--dev-login] [--editors login,…] [--log-dir dir]` | the HTTP API ([reference](https://typerule.com/reference/http-api)) and the studio (or the one in `--web`); `--editors` enables the code editor (the project must be a git repository); `--log-dir` keeps every committed batch as a file in that folder (another disk) before the commit is confirmed |
| `typerule token create <login> [--read-only] [--days 90] \| revoke <name>` | API tokens for programs |
| `typerule cloud login \| deploy \| deploys \| rollback \| link \| projects \| token` | TypeRule Cloud |
| `typerule upgrade` | the latest official binary in place of this one |
| `typerule lsp` | language server (used by the editor extension) |

The database is `--url`, else `[database] url` in `typerule.toml`, else
`sqlite:<project>/.typerule/data.db`. URLs: `sqlite:file.db`, `postgres://user@host:port/db`
(add `#schema=name` to use a schema). Pending `migration` blocks run with `typerule db migrate`
(preview with `--dry-run`); a fresh `db init` counts the existing ones as applied.

A throwaway PostgreSQL for development, in `.pgdata` on port 54329 (the PostgreSQL
service installed on the machine is not touched):

```bash
scripts/pg.sh start     # prints the URL
scripts/pg.sh test      # the tests of every example on SQLite and PostgreSQL
scripts/pg.sh stop
```

</details>

## In this repository

- [examples/minimal](examples/minimal/main.tr): one file with the basic concepts
- [examples/extended](examples/extended/README.md): a complete ERP
- [std/](std): the standard library (currencies, units, companies, users, numbering, time zones)
- [editors/vscode](editors/vscode/README.md): the extension for VS Code and Cursor
- [docs/](docs/README.md): the documentation of typerule.com: guide, tutorial, reference, and the projects of the tutorial
- [CONTRIBUTING.md](CONTRIBUTING.md): how the language is kept safe, and how to change it

## License

The code of this repository is under the [Apache License 2.0](LICENSE): the language, the type
checker, the analyses and the formatter, the language server, the runtime, the storage, the
API server, the command line, the editor extension and the website.

TypeRule Studio, the web interface embedded in the official binaries, has its own license: free
to use, also for work, but not to sell or to redistribute on its own. A build from these
sources has everything else.

"TypeRule" and the logo are trademarks: see [TRADEMARKS.md](TRADEMARKS.md). Contributions are
welcome: see [CONTRIBUTING.md](CONTRIBUTING.md).
