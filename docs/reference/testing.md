# Testing

Tests are written in TypeRule, next to the model. They run in memory in a fraction of a
second, or on a real database, and they can also check that wrong code is refused by the
compiler.

```typerule
# tests/orders.test.tr (the model is the minimal example: Customer, Product, Order, Stock)
from tests.fixtures import shop

test "an order is confirmed and shipped":
    use shop

    let o = Order(customer=anna, lines=[OrderLine(product=pen, qty=4 pcs, discount=10%)])
    expect o.total == 5.40 EUR

    o.confirm()
    expect anna.open_total == 5.40 EUR

    as carla: o.ship()
    expect pen.stock == 6 pcs

    let big = Order(customer=anna, lines=[OrderLine(product=pen, qty=7 pcs)])
    big.confirm()
    expect_error "Not enough stock":
        big.ship()
    expect big.state is Confirmed            # the failed transaction was undone
```

## `test`

`test "name":` followed by statements. A test can be written in any file; by convention they
live in `tests/`, where every declaration of the project is visible without imports
([Projects and modules](/reference/projects-and-modules#scripts-tests-and-migrations)).

| Rule | Detail |
|---|---|
| Isolation | Every test starts from an empty database with the `seed` blocks applied. |
| Transactions | Every top-level statement is one transaction, like one click in the application: it is committed, or undone entirely if it fails. |
| Variables | `let` variables live until the end of the test. |
| Clock | `2026-01-01 09:00` until a `clock` statement changes it. |
| User | none: permissions are not checked, until `as` or `login()`. |
| Failure | The first failing statement ends the test; the message shows the file and line. |

All the [statements](/reference/expressions#statements) of actions are available, plus:

| Statement | Purpose |
|---|---|
| `expect cond` | the condition must hold |
| `expect_error "text": …` | the block must fail with a message containing `text` |
| `expect_compile_error "text": …` | the block must be refused by the compiler with a message containing `text` |
| `use fixture` | loads a fixture |
| `clock time` | sets the clock |
| `as login: …` | runs with a user's permissions |
| `receive Inbound "…"`, `receive Inbound file "…"` | a message comes in ([Integrations](#integrations)) |
| `expect sent Event(field=…)`, `expect not sent …` | an event was emitted, or was not |
| `deliver Event`, `deliver Event reply R(…)`, `deliver Event failed "…"` | the other side answers |

## `expect`

```typerule
expect so.untaxed == 30.00 EUR
expect inv.installments.map(i => i.amount) == [18.30 EUR, 18.30 EUR]
expect GL.where(g => g.account == receivables and g.partner == rossi).sum(g => g.amount) == 0
```

When the condition is a comparison, a failure shows both sides:

```text
✗ expect fails  (main.tr:32)
    main.tr:33: expectation failed: (1 + 1) == 3
      left:  2
      right: 3
```

## `expect_error`

```typerule
expect_error "Credit limit exceeded":
    so.confirm()
expect so.state is Draft                  # the failed transaction was undone
expect so.deliveries.count() == 0         # including what the reactions did
```

The block's statements run one by one, each as its own transaction, until one fails. The
test continues if the failure message contains the text; otherwise it fails with
`expected an error containing "…", got: …`, or `expected an error containing "…", but it succeeded`.
Statements of the block that succeeded before the failure stay committed.

## `expect_compile_error`

```typerule
test "the compiler refuses type errors":
    expect_compile_error "cannot add Money<EUR> and Money<USD>":
        let x = 10.00 EUR + 5.00 USD
    expect_compile_error "now() is not allowed in a formula":
        extend StockMove:
            age = now() - date
    expect_compile_error "missing Cancelled":
        extend SalesOrder:
            label: Text = match state:
                Draft     => "Draft"
                Sent      => "Sent"
                Confirmed => "Confirmed"
                Locked    => "Locked"
```

The block is not run. Its source is added to a copy of the project and checked:

- a block that starts with `extend`, `fn`, `patch`, `entity` or `record` is checked as a
  top-level declaration;
- anything else is checked as the body of a function.

The test passes if one of the errors contains the text. Otherwise:
`expected a compile error containing "…", but it compiles`, or `…, got: <the errors>`.

The rest of the project ignores what is inside these blocks, so they can mention undefined
names or wrong types.

### `patch`

`patch Entity:` replaces the definition of fields of an existing entity. It exists for
`expect_compile_error`, to show that a different definition would be refused:

```typerule
expect_compile_error "formula cycle":
    patch StockMove:
        unit_cost: Price<company.currency, product.uom> = product.cost[company].round()
```

## Fixtures

```typerule
# tests/fixtures.tr
fixture shop:
    clock 2026-11-02 09:00
    User(login="admin", roles={Admin})
    User(login="carla", roles={Clerk})
    let anna = Customer(name="Anna Bianchi")
    let pen = Product(code="PEN", name="Pen", price=1.50 EUR/pcs)
    Restock(product=pen, qty=10 pcs)

fixture big_shop extends shop:
    let vip = Customer(name="VIP", credit_limit=50_000.00 EUR)
    Restock(product=pen, qty=1_000 pcs)
```

`fixture name [extends other]:` declares shared test data.

| Rule | Detail |
|---|---|
| One transaction | A fixture runs as a single transaction, so its records may refer to each other freely. |
| Automations | After each of its statements the automations run (automatic transitions, `becomes` reactions, postings), as after a statement of a test: `r.receive()` and the next line sees the lots its flow moved. |
| System | It runs without permission checks. |
| `extends` | The fixtures it extends run first, in the same transaction. |
| Variables | Its `let` variables become variables of the test that uses it (`anna`, `pen`, and with `big_shop` also `vip`). |
| `clock` | Sets the clock for the fixture and for the rest of the test. `typerule db fixture` (and `typerule dev`, which loads `demo`) skips it: a database's commits keep the real time. Dates written from `today()` (`expiry=today() + 5 days`) make a fixture that is as fresh in a database as in the tests. |

`use name` loads a fixture into the test. A fixture declared in another file of `tests/` must
be imported: `from tests.fixtures import shop`.

The roles used above are declared in the model:

```typerule
role Admin:
    all *

role Clerk:
    read Order, Customer, Product
    create, edit Order where o => o.customer.name != "VIP"
    run Order.ship
```

```typerule
test "a clerk cannot open orders for VIP customers":
    use big_shop
    let o = as carla: Order(customer=anna)
    expect_error "permission denied: carla cannot create Order":
        as carla: Order(customer=vip)
```

`typerule db fixture <name>` loads a fixture into a real database, for demos and development
([CLI](/reference/cli#typerule-db-fixture)).

## `clock`

```typerule
clock 2026-11-20 10:00
clock 2026-12-01            # a date: 09:00 that day
```

Sets the time that `now()` and `today()` return, that defaults read, that records and ledger
rows are stamped with, and that exchange rates are looked up at.

Then it runs the rules that read the clock on every record, as the server's sweep does when
their time comes: a `becomes now() >= shipped_at + 24 hours` that the new time makes true
fires at the `clock` statement, in a transaction of its own, before the statements that
follow ([Waits, joins, timeouts](/reference/flows-and-actions#waits-joins-timeouts-and-cancellations)).
A `clock` that moves past the times of several waits runs them in the order of their times,
each seeing what the earlier ones did: the same as moving the clock to each of them in turn.
A reaction that fails there fails the `clock` statement, and the next `clock` too while its
condition holds; the statements that do not write its record go on as on the server.
The retentions that end are applied there too: a field whose `expire` came is emptied, a
record whose entity's `expire` came goes away ([Retention and erasure](/reference/retention#when-a-retention-ends)),
and the records whose time in the trash is over are deleted for good
([Deleting records](/reference/retention#deleting-records-deletable)).

```typerule
clock 2026-03-03 08:59
expect o.state is Shipped
clock 2026-03-03 09:00                 # 24 hours after shipping
expect o.state is Completed
```

## As a user

```typerule
as anna:
    for m in delivery.moves:
        m.reserve()
    delivery.validate()

as anna: inv.post()

let inv = as marco: so.create_invoice()
```

`as login:` runs a block, a single statement, or an expression with the permissions of that
user. An unknown login fails the test: `` unknown user `nobody` ``.

`login("admin", company=acme)` sets the current user, and optionally the current company, for
the statements that follow (in a test or a fixture). It is how `current.user` and
`current.company` get a value in tests.

See [Security](/reference/security#testing-permissions) for permission tests.

## Integrations

Tests send nothing and receive nothing: they play the other side.

```typerule
test "an order from the shop is fulfilled and tracked":
    receive OrderIn file "tests/shop/order-1001.json"     # as if the shop sent it
    receive OrderIn file "tests/shop/order-1001.json"     # the same again: a duplicate, nothing happens
    let o = Order.where(x => x.number == "#1001").first() ?? fail "no order"
    expect sent OrderPlaced(order=o)
    deliver OrderPlaced reply ErpAck(tracking="TRK-1")  # the ERP accepted it, with this answer
    expect o.tracking == "TRK-1"

test "a payment is asked back of the sender":
    receive PaymentIn "id=tr_1" with p = file "tests/mollie/tr_1.json"   # what `fetch … as p` gets
    expect Payment.where(x => x.mollie_id == "tr_1").first()?.status == "paid"

test "a bad message changes nothing":
    expect_error "a negative total":
        receive OrderIn "{\"id\": \"7\", \"name\": \"#7\", \"total_price\": \"-1\"}"
    expect not sent OrderPlaced

test "a refusal is handled":
    let o = Order(number="A1", total=1)
    deliver OrderPlaced failed "503: busy"
    expect o.state is OnHold
```

| Statement | What it does |
|---|---|
| `receive Inbound "…"` | the text is read as the inbound's record and its code runs, as the system, in a transaction of its own, as when the message comes in. A message with a key already received is a duplicate: nothing happens. One that is not the record, or whose code fails, fails the statement with `rejected: …` (in production it would be `rejected`) |
| `receive Inbound "…" with p = file "path"` | an inbound with `fetch` lines: what each gets back from the sender, by its name, as text, a file, or `none` (not found: none for a `fetch … as p: T?`, else the message is rejected). Each line's path is made as the server makes it; every `fetch` of the inbound is given one |
| `receive Inbound file "path"` | the same with the text of a file, from the project's folder (a message saved from the inbox: `typerule inbox show <id>`, or **Save as test** in Studio's Integrations, which writes the file and the test). A file of rows (`from csv`, `from fixed`) is read from its bytes and handled as its `atomic` line says: per file, a row that cannot be read or whose code fails fails the statement and nothing is written; per row, each row in a transaction of its own, the statement failing only when every row is refused |
| `expect sent Event(field=v, …)` | an event of that kind with those fields was emitted by a committed transaction (the other fields whatever they are); `expect sent Event`, any of them. On failure, the message lists those sent |
| `expect not sent Event(…)` | none was |
| `deliver Event` | each event of that kind still waiting is delivered: its `on Event delivered` reactions run, each in a transaction of its own |
| `deliver Event reply R(…)` | the same, with the answer the outbound's `reply` reads (`d.reply`) |
| `deliver Event failed "error"` | each fails for good: its `on Event failed` reactions run, with `f.error` |

A `deliver` with no event waiting fails (`no OrderPlaced waiting to be delivered`). What the
code of a `publish` and of a delivery's reaction writes is not published back, as in
production ([`publish`](/reference/connections#publish-keeping-a-record-in-step-with-another-system)).

## Variables

Tests do not read the environment: `env.NAME` is the variable's `test` value in `typerule.toml`,
else its default, and the events with an `outbound` are not sent
([Variables and connections](/reference/connections#in-tests)).

## Running tests

```bash
typerule test                         # every test of the project in the current folder
typerule test examples/extended       # a project elsewhere
typerule test --filter invoice        # tests whose name contains "invoice"
typerule test --explain invoice       # and what each of their transactions did, step by step
typerule test --db sqlite             # each test on a fresh SQLite database
typerule test --db sqlite --cold      # and before each statement, what is closed goes cold
typerule test --db postgres://me@localhost:5432/typerule_test
```

With the `run Order.ship` rule missing from `Clerk`, the run reports:

```text
✓ order: confirm, ship, stock
✓ the compiler rejects type errors
✗ an order is confirmed and shipped  (tests/orders.test.tr:3)
    tests/orders.test.tr:12: permission denied: carla cannot run Order.ship
✓ a clerk cannot open orders for VIP customers

3 passed, 1 failed
```

The project is checked first; if it has errors, they are printed and no test runs. The exit
code is 0 when every test passes. The tests run with as much stack as the server's engines
have: a cycle of reactions or a recursion too deep ends there with the same error as on the
server (`recursion too deep: more than 200 nested calls …`), not with a crash.

With `--db`, every test gets a new database (a temporary SQLite file, or a new schema on
PostgreSQL), statements load what they need from it as an API request would, and at the end
the data is reloaded from the database, compared with the engine's, and verified
(`typerule db verify`).

## Explaining a transaction

`typerule test --explain "name"` runs the tests whose name contains it and prints what each of
their transactions did, step by step: the actions and reactions, the automatic transitions and
the conditions that turned true, the events emitted, every field written (old → new) under the
code that wrote it, and how it ended.

```bash
typerule test examples/extended --explain "il fido blocca"
```

```text
── il fido blocca la conferma e la transazione si annulla  (tests/order_to_cash.test.tr:88)
test statement at tests/order_to_cash.test.tr:90
    SalesLine#89.order = SalesOrder#90
    SalesLine#89.qty = 450 pcs
    SalesOrder#90.customer = Partner#78
  defaults
      SalesLine#89.price = 10.00 EUR/pcs
      SalesOrder#90.number = SO/2026/00001
      SalesOrder#90.state = Draft
  ✓ committed
test statement at tests/order_to_cash.test.tr:93
  SalesOrder.confirm()
    before SalesOrder.confirm
  ✕ Fido superato: esposizione 5490.00 EUR, fido 5000.00 EUR
```

With `--json` the same steps come as data (`{"name", "passed", "message", "steps": [{"depth",
"kind", "text", "writes"}]}`), for a program or an AI agent that fixes the code: run the test,
read the steps, change the code, run it again. The seeds and fixtures a test starts from are
left out. Without `--explain` nothing is recorded and nothing costs.

On data in use, the same comes from the server, for who may see the integrations or edit the
code:

| | |
|---|---|
| `typerule explain 812 [--replay]` | transaction 812: who asked what, every value it wrote under the cause that wrote it; with `--replay`, run again on the data before it, with its clock and seed, step by step, nothing committed (said when the code changed since) |
| `typerule why-not Order#12` | each `on … becomes` of the record and each automatic transition from its state: its condition now, with the values of the fields it reads, and whether the sweep parked the record |
| Studio | in the history of a record, **Explain this change**; under **Why it is like this**, **Why has a rule not run?** |
| `POST /v1/explain` | [HTTP API](/reference/http-api#post-v1-explain) |

A transaction made before the engine kept what explains it (system version 20) has no origins:
its writes are listed without them, and it cannot be run again.

## Golden files for analyses

The output of the analyses (`typerule trace`, metric fingerprints) is plain text and stable, so
it can be kept in a file and compared in continuous integration to notice any change in what
a value depends on. The extended example keeps `tests/trace.expected`, the output of
`typerule trace` for a few fields and of the metric fingerprints; the tests of TypeRule compare
it at every change. `typerule test` itself does not read these files.
