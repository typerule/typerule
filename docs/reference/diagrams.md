# Diagrams

TypeRule draws diagrams from the code: they are never drawn by hand, so they never go out of
date. Each is about **one subject**, never the whole system, so that it stays readable.

| Diagram | Subject | What it shows |
|---|---|---|
| `flow` | `SalesOrder.state` (or `SalesOrder`, its first flow) | the states, the transitions with the action that makes each and its `unless`, the automatic ones (`when …`), the reactions that run when a state is entered (`on … enters`) and the waits on a state (`on … becomes …`) |
| `effects` | `SalesOrder.confirm` | what happens when the action runs: the fields it writes, the actions it calls, the states it enters, the reactions that follow (`enters`, `changes`, `becomes`, `created`, `deleted`, `before`), the events it emits, the connections they are delivered to, and what runs when they are delivered or fail — then what those do, to a depth (3) |
| `rules` | `SalesOrder` | the checks and warnings with their message, `required when`, `where`, `unique`, `frozen when`, each with the fields it reads |
| `formula` | `SalesOrder.total` | what a formula reads, formula after formula, down to the stored fields and the ledgers: what [`typerule trace`](/reference/cli#typerule-trace) prints as text |

A diagram shows at most 80 boxes; what it leaves out is said under it. A box with a place in
the code (an action, a reaction, a rule) goes there on a click.

## Where they are

The image is drawn by the engine, the same in every place:

| Where | How |
|---|---|
| CLI | `typerule graph effects SalesOrder.confirm` (Mermaid), `--out confirm.svg` (an image), `--format json` (the graph): [CLI](/reference/cli#typerule-graph) |
| Studio, the code | the **Diagram** tab beside **Data model**, or <kbd>⌥⌘D</kbd> in the editor: the diagram of what the cursor is on (inside an action: what it does; on a flow: the flow; on a formula: what it reads; elsewhere in an entity: its rules). The kind and the subject can be changed above it; **Copy Mermaid** and **Download SVG** |
| VS Code, Cursor | a link above every entity, flow and action opens the diagram beside the code: [Code editors](/guide/code-editors#vs-code-and-cursor) |
| The sandbox of this site | the **Diagram** panel, or <kbd>⌥⌘D</kbd> in the editor |
| A document, a pull request | the Mermaid text, which GitHub, GitLab and most wikis draw |

## Reading one

```bash
typerule graph effects Invoice.post examples/extended
```

```text
%% when Invoice.post() runs
flowchart LR
  n0["Invoice.post()"]
  n1[("writes<br/><small>Invoice.number, Invoice.rate, Invoice.state</small>")]
  n2(["Invoice.state → Posted"])
  n3{{"on Invoice enters Posted<br/><small>let s = inv.sign if (inv.direction is Out) else…</small>"}}
  n4[("writes<br/><small>JournalEntry.date, JournalEntry.journal, Journa…</small>")]
  n5["JournalEntry.post()"]
  n6[("writes<br/><small>JournalEntry.number, JournalEntry.state</small>")]
  n7(["JournalEntry.state → Posted"])
  n0 -.-> n1
  n0 --> n2
  n2 --> n3
  n3 -.-> n4
  n3 --> n5
  n5 -.-> n6
  n5 --> n7
```

Posting an invoice writes its number, rate and state; entering `Posted` runs a reaction that
writes a journal entry and posts it, which writes the entry's number and state.

| Box | Is |
|---|---|
| green | an action |
| blue, rounded | a state |
| yellow | a reaction (darker: one that runs on the outcome of a delivery) |
| violet | an event emitted; indigo, slanted: its delivery to a connection, after the commit |
| grey | the fields written, a stored field |
| red, orange | a check, a warning |

A dashed line is something that happens by itself (an automatic transition, a wait, the outcome
of a delivery) or a value read or written; a solid one is something done (an action, a call, a
transition by an action).

## What they do not show

A diagram is drawn from the code, not from a run: an `effects` diagram shows every reaction
that *can* follow, whether or not its condition holds for a given record. What one transaction
did, with the values it read, is the [explanation of a transaction](/reference/testing#explaining-a-transaction).
