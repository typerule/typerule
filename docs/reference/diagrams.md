# Diagrams

TypeRule draws diagrams from the code: they are never drawn by hand, so they never go out of
date. Each is about **one subject**, never the whole system, and each uses the notation made for
its question:

| Question | Diagram | Subject |
|---|---|---|
| In which states can a record be, and what moves it from one to another? | `state`: a **state diagram** | `Order.state`, or `Order` (its first flow) |
| What does an action set in motion, and who talks to whom? | `sequence`: a **sequence diagram** | `Order.submit`, or a test: `--test "name"` |
| What did one run do? | `sequence` of a test, or of a transaction run again | `--test "name"`; in Studio, **Explain this change** |
| Which rules does an entity have? | `rules`: a **table** | `Order` |
| What does a formula read? | `formula`: a **graph** | `Order.total` |

State and sequence diagrams are [Mermaid](https://mermaid.js.org) text: Studio, the code editors
and the sandbox of this site draw them, and so do GitHub, GitLab and most wikis, so the same text
goes into a pull request or a document as it is. The rules are a table (Markdown in the terminal).
The graph of a formula is drawn by the engine (`--format svg`).

The examples below are those of `examples/lifecycle`: an order with an approval over a threshold,
a payment by an external provider (its webhook, its outcome, three attempts, a deadline), picking
by an external warehouse, the carrier, refunds, and closing after the return period.

## State diagram

```bash
typerule graph state Order.state examples/lifecycle
```

Every transition says **what makes it**:

| Label | Means |
|---|---|
| `user · submit()` | an action no code calls: a user does, in a form or through the API |
| `when total < 1000.00 EUR` | automatic: the record moves as soon as the condition holds |
| `on entry · request_payment()` | called by the reaction to entering the state it leaves (`on Order enters Approved`) |
| `message PaymentConfirmed · mark_paid()` | called when a message comes in (`inbound PaymentConfirmed via psp`) |
| `PaymentRequested failed · payment_failed()` | called when the delivery of an event fails (`on PaymentRequested failed`); also `delivered`, `expired`, `skipped` |
| `after 48 hours · cancel()` | called by a wait on the clock (`on Order becomes state is PaymentPending and now() >= … + 48 hours`) |
| `… or …` | several of them call it |
| `[when payment_attempts < 3]`, `[unless payment_ref != none]` | the guard of the transition |

What a state does on entry that does not move the record (`on entry · emit PickingRequested`), and
the waits on it that do not either (`after 24 hours · emit CustomerMail`), are notes on the state.
The same transition from three states or more is a note on its target instead of an arrow from
each: `user · cancel() from Draft, Submitted, WaitingApproval, Approved`.

```text
stateDiagram-v2
  direction TB
  [*] --> Draft
  Draft --> Submitted : user · submit()
  Submitted --> Approved : when total < 1000.00 EUR
  Submitted --> WaitingApproval : when total >= 1000.00 EUR
  Approved --> PaymentPending : on entry · request_payment()
  PaymentPending --> Paid : message PaymentConfirmed · mark_paid()
  PaymentPending --> Approved : PaymentRequested failed or message PaymentConfirmed · payment_failed() [when payment_attempts < 3]
  PaymentPending --> Cancelled : after 48 hours · cancel() [unless payment_ref != none]
  Delivered --> Closed : after 14 days · close()
  note right of Cancelled : user · cancel() [unless payment_ref != none] from Draft, Submitted, WaitingApproval, Approved
  …
```

## Sequence diagram

```bash
typerule graph sequence Order.submit examples/lifecycle
```

One lane for the user, one for each entity, one for each connection; time goes down. The diagram
of an action follows what it does in the order of its code:

- the actions it calls and the events it emits;
- the state it enters, what that state does on entry, the automatic transitions (several: an
  `alt` block, one way for each condition);
- **commit**: then the events go to their connections, and what each outcome does (`alt delivered /
  failed`), each a transaction of its own;
- at the end, what the record waits for: a message (`message PaymentConfirmed from psp → mark_paid()`),
  the clock (`after 48 hours → cancel()`), a user (`approve(), reject()`).

It is drawn from the code: it shows what can happen, every way. A state entered again says so
(`→ Approved (again: as above)`) instead of going round; `--depth` bounds how far it follows the
calls (3).

### What a test did

```bash
typerule graph sequence --test "from the cart" examples/lifecycle
```

The same diagram of **one run**: the test runs with the [recorder](/reference/testing#explaining-a-transaction)
on, and each step becomes a line — the user's actions, the messages received (`psp->>Order:
PaymentConfirmed → mark_paid()`), the events delivered, the states entered, the clock moving and
the waits it ends, how each transaction ended (`✕ Not enough stock`). Where the diagram of an
action shows every way, this one shows the way taken.

In Studio, **Explain this change** in the history of a record draws the same for the transaction
that wrote it, run again as it was.

## Rules

```bash
typerule graph rules Order examples/lifecycle
```

| Kind | Rule | Condition | Reads | At |
|---|---|---|---|---|
| check | An order cannot be negative | total >= 0.00 EUR | total | orders.tr:28 |
| check | The customer is blocked | (not customer.blocked) or (state in {Draft, Cancelled}) | customer, state | orders.tr:29 |
| frozen | frozen, except notes | when state in {Closed, Refunded} | state | orders.tr:30 |
| guard | payment_failed() takes PaymentPending → Approved | when payment_attempts < 3 | payment_attempts | orders.tr:40 |
| guard | cancel() refused from Draft \| Submitted \| WaitingApproval \| Approved \| PaymentPending | while payment_ref != none | payment_ref | orders.tr:46 |

Checks and warnings with their message, `required when`, `where`, `unique`, `frozen when`, and the
guards of the transitions, each with the fields it reads and where it is written.

## Formula

```bash
typerule graph formula Order.total --out total.svg
```

What a formula reads, formula after formula, down to the stored fields and the ledgers: what
[`typerule trace`](/reference/cli#typerule-trace) prints as text, as a graph. A box with a place in
the code goes there on a click.

## Where they are

| Where | How |
|---|---|
| CLI | `typerule graph state\|sequence\|rules\|formula <subject>`: Mermaid (or Markdown) on the terminal; `--format json` the data; `--out file`; `--format svg` for a formula ([CLI](/reference/cli#typerule-graph)) |
| Studio, the code | the **Diagram** tab beside **Data model**, or <kbd>⌥⌘D</kbd> in the editor: the diagram of what the cursor is on (on a flow: its states; inside an action: its sequence; on a formula: what it reads; elsewhere in an entity: its rules). A sequence of a test is chosen there too. Click a diagram for its actual size; **Copy Mermaid**, **Download** |
| VS Code, Cursor | a link above every entity, flow and action opens its diagram beside the code ([Code editors](/guide/code-editors#vs-code-and-cursor)) |
| The sandbox of this site | the **Diagram** panel, or <kbd>⌥⌘D</kbd> in the editor |
| A document, a pull request | the Mermaid text, which GitHub, GitLab and most wikis draw |

## What they do not show

What makes a transition is found in the code: an action called nowhere in it is the user's,
though a user can call any action they may (the API, a form); one called by code may also be
called by a user. A condition is shown as written, not evaluated: the diagram of an action shows
every reaction that can follow, whether or not its condition holds for a given record. What one run
did, with its values, is its sequence (`--test`), or its [explanation](/reference/testing#explaining-a-transaction).
