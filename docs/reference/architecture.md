---
pageClass: q-architecture
aside: false
---

# Architecture

How TypeRule is built: the pieces and how they talk, the way from a `.tr` file to a running
model, the crates of the repository, and what the engine does with a request, a transaction,
a read, the history, an event and the passing of time. The other pages say what the language
means; this one says how the program that runs it is made.

The colours are the same on every diagram:

| Colour | What |
|---|---|
| <span class="q-swatch q-swatch-lang"></span> teal | the language: parsing, names, types, analyses |
| <span class="q-swatch q-swatch-engine"></span> yellow | the engine: server, interpreter, sequencer (the strong yellow: where everything meets) |
| <span class="q-swatch q-swatch-data"></span> green | what is kept: the database, the files, the log |
| <span class="q-swatch q-swatch-world"></span> amber | other systems: webhooks, email, files, databases, printers |
| <span class="q-swatch q-swatch-docs"></span> violet | documents: PDF, labels, signatures |
| <span class="q-swatch q-swatch-client"></span> white | people and programs |

## The pieces

One program, `typerule`, holds the compiler, the language server, the server and the engine.
The same compiler and engine also run in the browser, compiled to WebAssembly: that is the
[Sandbox](/sandbox).

```mermaid
flowchart TB
    subgraph people["People and programs"]
        src[/"<b>The project</b><br/><small>.tr · .trp · .tri · typerule.toml</small>"/]
        editor(["<b>VS Code · Cursor</b><br/><small>the extension</small>"])
        studio(["<b>TypeRule Studio</b><br/><small>grids · boards · apps · code</small>"])
        programs(["<b>Programs</b><br/><small>with an API token</small>"])
    end

    subgraph binary["The typerule program"]
        lsp["<b>Language server</b><br/><small>typerule lsp</small>"]
        compiler["<b>Compiler</b><br/><small>parse · resolve · check · analyse</small>"]
        server["<b>Server</b><br/><small>typerule dev · typerule serve</small>"]
        engine["<b>Engine</b><br/><small>interpreter · sequencer · storage</small>"]
    end

    subgraph kept["Kept"]
        db[("<b>SQLite or PostgreSQL</b><br/><small>signed history + SQL tables</small>")]
        files[("<b>Files</b><br/><small>a folder or S3</small>")]
    end

    world{{"<b>Other systems</b><br/><small>webhooks · email · SFTP · databases · printers</small>"}}

    editor -->|LSP| lsp
    lsp --> compiler
    src --> compiler
    compiler ==>|the checked model| server
    studio ==>|"HTTP /v1 · live events"| server
    programs -->|HTTP /v1| server
    server ==> engine
    engine ==> db
    engine --> files
    engine <-->|"outbound · inbound"| world

    class src,editor,studio,programs client
    class compiler,lsp lang
    class server engine
    class engine key
    class db,files data
    class world world
    linkStyle 3,4,6,7 stroke:#ca8a04,stroke-width:2px
```

- **One semantics.** The interpreter of `typerule-runtime` is the reference: the database stores
  what the interpreter commits, and every query answered in SQL answers what the interpreter
  would.
- **The API without HTTP.** `typerule-api` is the HTTP API as plain functions over an
  interpreter. The server runs it over the database, the Sandbox over its session in memory:
  the same JSON, so TypeRule Studio works on both.
- **Nothing else to run.** A SQLite file is enough; PostgreSQL is interchangeable and gives
  the same history, byte for byte.

## From the source to a model

Five phases, one crate each. The intermediate representation is plain data: the type
checker, the analyses and the interpreter all read it.

```mermaid
flowchart TB
    src[/"<b>.tr files</b><br/><small>the project + the standard library</small>"/]
    tri[/"<b>.tri files</b><br/><small>apps and views · typerule-tri</small>"/]

    subgraph compiler["The compiler"]
        syntax["<b>1 · Parse</b><br/><small>typerule-syntax · a lossless tree</small>"]
        sema["<b>2 · Resolve</b><br/><small>typerule-sema · modules, imports, extend</small>"]
        ir["<b>The IR</b><br/><small>typerule-ir · plain data</small>"]
        types["<b>3 · Check the types</b><br/><small>typerule-types · currencies, units, purity</small>"]
        analysis["<b>4 · Analyse</b><br/><small>typerule-analysis · cycles, flows, fingerprints</small>"]
        syntax --> sema --> ir --> types --> analysis
    end

    model[["<b>The checked model</b>"]]

    runtime["<b>5 · Run</b><br/><small>typerule-runtime</small>"]
    store["<b>The SQL schema</b><br/><small>typerule-store</small>"]
    lsp["<b>The editor</b><br/><small>typerule-lsp</small>"]
    cli["<b>Commands</b><br/><small>check · trace · certify</small>"]
    wasm["<b>The browser</b><br/><small>typerule-wasm</small>"]

    src --> syntax
    tri --> analysis
    analysis ==> model
    model ==> runtime
    model --> store
    model --> lsp
    model --> cli
    model -.-> wasm

    class src,tri client
    class syntax,sema,ir,types,analysis lang
    class model key
    class runtime engine
    class store data
    class lsp,cli client
    class wasm ghost
    linkStyle 6,7 stroke:#ca8a04,stroke-width:2px
```

The type checker is gradual: when it can prove an error it reports it (`Money<EUR> +
Money<USD>`, `2 kg + 3 pcs`, `now()` in a formula); when it cannot decide, such as a unit known
only when the program runs, it trusts the code and the interpreter checks at run time.

## The crates

Each arrow goes from a crate to a crate, or a group of crates, it uses. Only the direct
dependencies that are not already implied by another path are drawn: `typerule-server` also uses `typerule-ir`, through
`typerule-api`, and so on.

```mermaid
flowchart TB
    subgraph programs["Programs"]
        direction LR
        cli["<b>typerule-cli</b><br/><small>the typerule command</small>"]
        wasm["<b>typerule-wasm</b><br/><small>the engine in the browser</small>"]
    end

    lsp["<b>typerule-lsp</b><br/><small>language server</small>"]
    server["<b>typerule-server</b><br/><small>HTTP API · deliveries · inbound</small>"]

    subgraph engine["Engine"]
        direction LR
        api["<b>typerule-api</b><br/><small>the API without HTTP</small>"]
        store["<b>typerule-store</b><br/><small>SQLite · PostgreSQL · signed log</small>"]
        blobs["<b>typerule-blobs</b><br/><small>files · signed URLs</small>"]
    end

    runtime["<b>typerule-runtime</b><br/><small>interpreter · test runner</small>"]

    subgraph documents["Documents"]
        direction LR
        print["<b>typerule-print</b><br/><small>PDF with Typst</small>"]
        label["<b>typerule-label</b><br/><small>barcodes · ZPL · SVG</small>"]
        sign["<b>typerule-sign</b><br/><small>PAdES · CAdES · XAdES</small>"]
    end

    subgraph language["Language"]
        direction LR
        analysis["<b>typerule-analysis</b><br/><small>whole-program analyses</small>"]
        tri["<b>typerule-tri</b><br/><small>.tri files</small>"]
        types["<b>typerule-types</b><br/><small>type checker</small>"]
        ir["<b>typerule-ir</b><br/><small>intermediate representation</small>"]
        sema["<b>typerule-sema</b><br/><small>modules and names</small>"]
        syntax["<b>typerule-syntax</b><br/><small>lexer and parser</small>"]
        analysis --> tri --> types --> ir --> sema --> syntax
    end

    cli --> server
    cli --> lsp
    wasm --> api
    server --> api
    server --> store
    server --> blobs
    api --> runtime
    store --> runtime
    runtime --> language
    runtime --> documents
    lsp --> language
    blobs -->|typerule-sema| language

    class cli,wasm client
    class lsp lang
    class server,api,store engine
    class runtime key
    class blobs data
    class print,label,sign docs
    class analysis,tri,types,ir,sema,syntax lang
```

| Crate | What it does |
|---|---|
| `typerule-syntax` | Lexer and lossless parser: the tree prints back the source exactly |
| `typerule-sema` | Loads a project, names modules after their paths, resolves imports, `extend` and names; reads `typerule.toml` (variables, connections, the connectors and their lock) |
| `typerule-ir` | The program after names, with the `extend`s merged into their entities; plain data |
| `typerule-types` | The gradual type checker: currencies, units, rounding, optionals, cardinality, purity |
| `typerule-tri` | Interface files: parser, canonical printer, conversion to and from the JSON of apps and views |
| `typerule-analysis` | Formula cycles, unreachable states, `trace`, the fingerprints of certified metrics, `fmt` |
| `typerule-runtime` | The interpreter (the reference semantics) and the test runner |
| `typerule-print`, `-label`, `-sign` | Documents to PDF with an embedded Typst, barcodes and labels, digital signatures: pure, bytes in and bytes out |
| `typerule-api` | What the model looks like to a user, queries, records, the operations of a transaction |
| `typerule-store` | The generated schema, the signed history, the sequencer, migrations, cold volumes, the log in segments |
| `typerule-blobs` | The bytes of files, addressed by their SHA-256, in a folder or an S3 bucket |
| `typerule-server` | The HTTP API: sign-in, limits, idempotency, optimistic concurrency; deliveries, inbound messages, agents |
| `typerule-lsp` | The language server of the editor extension |
| `typerule-cli` | The `typerule` command (and the client of the connectors' registry: `typerule connectors`) |
| `typerule-wasm` | The compiler and the engine for the browser |

## Inside a server

HTTP is asynchronous; the engines are not. Each engine is an operating-system thread that owns
its interpreter, its cache and its database connection, and serves one job at a time. One
sequencer per tenant is the only place where commits are put in order.

```mermaid
flowchart TB
    req(["<b>A request</b>"])

    subgraph http["HTTP · asynchronous"]
        router["<b>Router</b><br/><small>bodies up to 2 MB · the tenant from Host</small>"]
        auth["<b>Sign-in and limits</b><br/><small>token, or cookie + CSRF + Origin · 30 requests/s</small>"]
        queue{{"<b>The tenant's queue</b><br/><small>up to 1,000 jobs, then 503</small>"}}
        tasks["<b>Background tasks</b><br/><small>sweeps · deliveries · inbox · documents</small>"]
    end

    subgraph engines["Engines · a thread each"]
        r1["<b>Reader</b><br/><small>interpreter · working set · cache</small>"]
        r2["<b>Reader</b><br/><small>interpreter · working set · cache</small>"]
        w["<b>Writer</b><br/><small>interpreter · working set · cache</small>"]
    end

    seq{{"<b>Sequencer</b><br/><small>one per tenant · checks, numbers, chains</small>"}}
    db[("<b>Database</b><br/><small>one writer at a time</small>")]
    log[("<b>Log destinations</b><br/><small>--log-dir · S3</small>")]

    req --> router
    router --> auth
    auth --> queue
    queue -->|reads| r1
    queue -->|reads| r2
    queue ==>|writes| w
    tasks --> w
    w ==>|"reserve · submit"| seq
    seq ==>|"one transaction, one fsync per batch"| db
    seq --> log
    r1 -.->|"reads at a snapshot"| db
    r2 -.-> db

    class req client
    class router,auth,queue,tasks engine
    class r1,r2,w engine
    class seq key
    class db,log data
    linkStyle 5,7,8 stroke:#ca8a04,stroke-width:2px
```

| Part | Detail |
|---|---|
| Engines | Two readers and one writer by default (`--readers`, `--writers`); `typerule dev` runs one. A read goes to the least busy reader |
| A job | Has a deadline (`Limits::job`, two minutes; an hour for tests, commits and sweeps). An engine that panics is rebuilt; calls nest at most 200 deep |
| The sequencer | Never runs the interpreter: it compares what a transaction read with what was committed after its snapshot, numbers it, and writes batches in number order (group commit, up to 500 commits or 2 ms) |
| One writer | A lock on `<database>.writer` (SQLite) or an advisory lock (PostgreSQL): `db migrate`, `change apply`, fixtures and sweeps refuse to write under a running server |

## A write

`POST /v1/tx` carries an `Idempotency-Key` and the `base` the client read at. The answer comes
once the batch holding the commit is durable.

```mermaid
sequenceDiagram
    autonumber
    actor C as Client
    box rgb(254, 252, 232) typerule-server
        participant S as Server
        participant E as Engine
    end
    box rgb(245, 249, 239) typerule-store
        participant Q as Sequencer
        participant D as Database
    end

    C->>S: POST /v1/tx
    S->>E: a job
    E->>D: key already seen?
    alt same key, same body
        E-->>C: the first answer (replayed)
    else same key, another body
        E-->>C: 422
    end
    E->>D: changed since base?
    alt yes
        E-->>C: 409, who changed what
    end
    rect rgb(254, 252, 232)
        Note over E: the transaction runs
        E->>Q: reserve (reads, writes)
        alt a conflicting commit landed
            Q-->>E: refused: run again
        end
        Q-->>E: the tx number
        E->>Q: submit
        Q->>D: one batch, one fsync
        Q-->>E: durable
    end
    E-->>C: 200 (tx, base, created)
    D--)C: commit, on /v1/stream
```

What the transaction *reads* (totals, stock, the records its rules read) is read when it runs,
on the latest data: a credit limit holds even if others committed after `base`. Two people
changing two lines of the same order both succeed. See
[Concurrency](/reference/http-api#concurrency-base-and-409) and
[Idempotency](/reference/http-api#idempotency).

## A transaction

All or nothing. The automations run until nothing changes, the rules are checked at the end,
then the incremental formulas are written.

```mermaid
flowchart TD
    start(["<b>transaction</b>"])
    snap["<b>Snapshot</b><br/><small>of the working set, for the rollback</small>"]
    body["<b>The body</b><br/><small>create · update · action<br/>before X.action adds preconditions</small>"]
    due["<b>Waits now due</b><br/><small>on the records the body touched</small>"]

    subgraph settle["Settle · 20 rounds at most"]
        direction TB
        defaults["<b>Defaults</b>"]
        enters["<b>Automatic transitions</b><br/><small>on X enters State</small>"]
        becomes["<b>becomes reactions</b><br/><small>once per record, false to true</small>"]
        postings["<b>Postings</b><br/><small>post to Ledger · reversals</small>"]
        created["<b>created · changes</b><br/><small>when the rest is stable</small>"]
        defaults --> enters --> becomes --> postings --> created
        created -.->|"again while something changed"| defaults
    end

    checks["<b>Rules</b><br/><small>required · check · warn · unique · where</small>"]
    freeze["<b>Freeze</b><br/><small>frozen when: the values kept</small>"]
    formulas["<b>Incremental formulas</b><br/><small>their columns, by deltas</small>"]
    commit[["<b>Commit</b><br/><small>writes · ledger rows · outbox · cause</small>"]]
    rollback["<b>Rollback</b><br/><small>nothing written, the outbox dropped</small>"]

    start --> snap --> body --> due --> settle
    settle -->|stable| checks
    settle -->|"more than 20 rounds"| rollback
    checks -->|hold| freeze --> formulas --> commit
    checks -->|"a rule fails"| rollback
    body -->|"require · fail"| rollback

    class start client
    class snap,body,due,defaults,enters,becomes,postings,created,checks,freeze,formulas engine
    class commit key
    class rollback fail
```

Every write carries its **cause** (`API request k7 (mario, …)`, `on SalesOrder enters
Confirmed`), shown by `why(record)` and in the history. Reactions run as the system: their
writes are not permission-checked, and a `require` in a reaction fails the transaction that
triggered it. See [Reactions](/reference/flows-and-actions#reactions).

## A read

The engine does not load the database: it works on a **working set** read at a transaction,
the `base` (the latest by default), and loads what the code reaches.

```mermaid
flowchart TD
    read(["<b>A read</b><br/><small>a record · a query · a formula · a rule</small>"])
    what{"what?"}
    read --> what

    what -->|a record| exact{"row exact?"}
    exact -->|yes| row["<b>Its row</b><br/><small>one indexed read · formulas from their columns</small>"]
    exact -->|no| hist["<b>Its history</b><br/><small>the values with tx ≤ base</small>"]

    what -->|a query| sql["<b>SQL</b><br/><small>Entity.where(…) · count · sum · for<br/>compiled to a parameterized query</small>"]
    sql --> decide{"SQL alone?"}
    decide -->|yes| some["<b>The matching records</b><br/><small>count and sum load none</small>"]
    decide -->|no| mixed["<b>SQL narrows</b><br/><small>the engine decides the rest</small>"]

    what -->|a ledger| ledger["<b>Rows by key</b>"]
    what -->|a search| fts["<b>Full text</b><br/><small>FTS5 · GIN</small>"]

    cache[("<b>The engine's cache</b><br/><small>dropped where others wrote</small>")]
    perm["<b>Permissions</b><br/><small>row rules, in SQL too · hidden fields removed</small>"]
    answer[["<b>The answer + its base</b>"]]

    row --> cache
    hist --> cache
    cache --> perm
    some --> perm
    mixed --> perm
    ledger --> perm
    fts --> perm
    perm ==> answer

    class read client
    class what,exact,decide,sql,mixed,perm engine
    class row,hist,some,ledger,fts,cache data
    class answer key
```

A query SQL can express but that fails when it runs is an error of the job: the engine never
falls back silently to reading every row. Every access path is an index search, and the
indexes are inferred from the model. See [Loading on demand](/reference/storage#loading-on-demand).

## What is kept

The truth is an append-only history of every value, chained by hashes into a signed commit
log. The tables anyone can read with SQL are written next to it, in the same transactions.
The outbox, the inbox, the idempotency keys, the tokens and the catalog of the deployed model
(`_typerule_meta`) are tables of the same database, outside the chain.

```mermaid
flowchart TB
    subgraph truth["The truth · chained"]
        history["<b>_typerule_history</b><br/><small>every value of every field, with its salt</small>"]
        lrows["<b>_typerule_ledger_rows</b><br/><small>every ledger row</small>"]
        commits[["<b>_typerule_commits</b><br/><small>tx · at · user · cause · prev_hash · hash · signature</small>"]]
        history --> commits
        lrows --> commits
    end

    subgraph tables["SQL tables"]
        entity["<b>One table per entity</b><br/><small>foreign keys · CHECK · UNIQUE · formula columns</small>"]
        ltab["<b>One table per ledger</b><br/><small>with _tx, _date, _source</small>"]
    end

    subgraph time["Over time"]
        cold[("<b>Cold volumes</b><br/><small>closed records, read on demand</small>")]
        archive[("<b>Checkpoints</b><br/><small>old history, archived</small>")]
        segments[("<b>The log</b><br/><small>a snapshot + segments</small>")]
    end

    history ==>|same transaction| entity
    lrows ==>|same transaction| ltab
    entity -.-> cold
    history -.-> archive
    commits -.-> segments

    class commits key
    class history,lrows,entity,ltab data
    class cold,archive,segments ghost
    linkStyle 2,3 stroke:#ca8a04,stroke-width:2px
```

Each commit includes the hash of the one before, so changing, removing or reordering anything
in the past breaks the chain; a value enters the hash only by its digest, so erasing it keeps
the chain valid:

```mermaid
flowchart TB
    value["<b>A value</b><br/><small>written in commit 12</small>"]
    digest["<b>Its digest</b><br/><small>sha256(salt · value)</small>"]
    erased["<b>Erased later</b><br/><small>the value goes, the digest stays</small>"]
    c11[["<b>commit 11</b><br/><small>hash h11</small>"]]
    c12[["<b>commit 12</b><br/><small>prev_hash h11<br/>h12 = sha256(h11 · tx · at · user · cause<br/>· the digests · the ledger rows)</small>"]]
    c13[["<b>commit 13</b><br/><small>prev_hash h12</small>"]]
    sig["<b>Ed25519 signature</b><br/><small>of h12, when a key is set</small>"]

    value --> digest
    value -.->|erase| erased
    digest -->|"enters h12"| c12
    c11 ==> c12
    c12 ==> c13
    c12 -.-> sig

    class value,digest data
    class erased ghost
    class c11,c13 client
    class c12 key
    class sig docs
    linkStyle 3,4 stroke:#ca8a04,stroke-width:2px
```

| History | How |
|---|---|
| Of a record | `GET /v1/records/{Entity}/{id}/history`: its writes with their commits, renames applied when reading, archived rows merged |
| As of a transaction | `base` on reads and queries: the data as it was at transaction N |
| Of the whole database | a snapshot and the segments after it, applied in order, give back the database as of any batch or transaction |
| Checked | `typerule db verify` recomputes the chain and compares every column of every table with the values rebuilt from the history |
| Corrected | nothing in the history is updated: a correction is a new write, a reverted change a new transaction |

See [Storage](/reference/storage) and [Retention and erasure](/reference/retention).

## Events, reactions and waits

Three mechanisms, and no separate workflow engine. **Reactions** run in the transaction that
triggered them. **Events** leave through the outbox, after the commit. **Waits** are
reactions on a condition that reads the clock, run by the sweep when their time comes.

```mermaid
flowchart TB
    subgraph tx["One transaction"]
        action["<b>action ship()</b><br/><small>state → Shipped</small>"]
        reaction["<b>on Order enters Shipped</b><br/><small>a reaction</small>"]
        more["<b>Shipment · post to Stock</b><br/><small>written in the same transaction</small>"]
        emit["<b>emit OrderShipped(…)</b><br/><small>the content, decided now</small>"]
        action --> reaction
        reaction --> more
        reaction --> emit
    end

    outbox[("<b>_typerule_outbox</b><br/><small>written with the commit: no commit, no event</small>")]
    has{"an outbound?"}
    deliver["<b>Deliveries</b><br/><small>a signed webhook or an email · retried for a day</small>"]
    lease["<b>An integration</b><br/><small>/v1/outbox with a lease · typerule outbox</small>"]
    receiver{{"<b>The receiver</b><br/><small>at least once: it skips an id it has seen</small>"}}
    ok["<b>on OrderShipped delivered</b><br/><small>a transaction of its own</small>"]
    failed["<b>on OrderShipped failed</b><br/><small>a transaction of its own</small>"]

    emit ==> outbox
    outbox ==> has
    has ==>|yes| deliver
    has -->|no| lease
    deliver ==> receiver
    lease --> receiver
    deliver -->|delivered| ok
    deliver -->|"failed for good"| failed

    class action,reaction,more engine
    class emit key
    class outbox data
    class has,deliver,ok engine
    class failed fail
    class lease client
    class receiver world
    linkStyle 3,4,5,7 stroke:#ca8a04,stroke-width:2px
```

A wait has nothing to schedule: the server works out when the nearest threshold passes and
sweeps then (otherwise every hour; `typerule dev` sweeps on demand).

```mermaid
sequenceDiagram
    participant T as Sweeper task
    participant E as Engine
    participant I as Interpreter

    Note over I: on Order becomes state is Open and not paid<br/>and now() >= placed_at + 48 hours as o converges:<br/>o.cancel("not paid within 48 hours")
    T->>E: when is the next threshold?
    E-->>T: placed_at + 48 hours
    T->>T: sleeps until then
    T->>E: sweep
    rect rgb(254, 252, 232)
        E->>I: a sweep transaction
        I->>I: the conditions that read now()
        I->>I: the waits due, in the order of their times
        I->>I: o.cancel(…) · reactions · rules
        I-->>E: commit, its cause the reaction
    end
```

| Pattern | Written as |
|---|---|
| Join | `on X becomes a and b and c as x converges:` runs in the transaction that makes the last one true |
| Wait | `now() >= shipped_at + 24 hours` in the condition |
| Timeout, escalation | a wait with a condition on the state: `state is Open and not paid and …` |
| Cancellation | the record leaves the state its waits name: they never fire |
| Termination | `converges` when the reaction writes what its condition reads; 20 rounds at most |

See [Waits, joins, timeouts and cancellations](/reference/flows-and-actions#waits-joins-timeouts-and-cancellations)
and [The outbox](/reference/flows-and-actions#the-outbox).

## Connections, files and documents

```mermaid
flowchart TB
    subgraph incoming["In"]
        webhook["<b>Webhooks</b><br/><small>/in/conn · signatures checked</small>"]
        pull["<b>pull … every …</b><br/><small>HTTP pages · GraphQL · SFTP · FTP · IMAP · PEC · databases<br/>queues: SQS · Service Bus · Pub/Sub · CometD</small>"]
        endpoint["<b>endpoint</b><br/><small>answered at once</small>"]
    end

    formats["<b>Formats</b><br/><small>record … from · JSON · XML · CSV · fixed width · multipart</small>"]
    inbox[("<b>Inbox</b>")]
    tx[["<b>A transaction</b><br/><small>reactions · rules · emit</small>"]]
    outbox[("<b>Outbox</b>")]
    out{{"<b>Other systems</b><br/><small>HTTP · SMTP · SFTP · databases · printers<br/>directly, or through an agent</small>"}}
    attach["<b>attach</b><br/><small>rendered after the commit</small>"]

    subgraph docs["Documents"]
        pdf["<b>PDF</b><br/><small>typerule-print · Typst</small>"]
        lbl["<b>Labels</b><br/><small>typerule-label · ZPL · SVG</small>"]
        sgn["<b>Signatures</b><br/><small>typerule-sign · PAdES · XAdES</small>"]
    end

    blobs[("<b>Files</b><br/><small>named by their SHA-256 · a folder or S3</small>")]

    webhook --> formats
    pull --> formats
    formats --> inbox
    inbox --> tx
    endpoint --> tx
    tx ==> outbox
    outbox ==> out
    tx --> attach
    attach --> pdf
    attach --> lbl
    attach --> sgn
    pdf --> blobs
    lbl --> blobs
    sgn --> blobs

    class webhook,pull,endpoint,out world
    class formats lang
    class inbox,outbox,blobs data
    class tx key
    class attach engine
    class pdf,lbl,sgn docs
    linkStyle 5,6 stroke:#ca8a04,stroke-width:2px
```

A connection in another network runs on an **agent**, the same `typerule` program installed
there: it opens connections only outwards, takes the jobs of its connections and keeps their
credentials.

The engine never waits for another system: what it needs of one is a job for the host. A pull
of several pages is one job per page, the engine saying after each where the next is (the
cursor moves once the last is read, `_typerule_cursors.page` keeps where a long one stops). A
queue or a stream (`queue = "…"`, `deliver/queue.rs`) is consumed by a round the inbox task
starts beside itself, one at a time per inbound, at the pull's interval: a batch taken, kept
through the sequencer (`Job::Queued`, durable), and only then deleted or acknowledged at the
queue; a stream's replay id is the cursor, written with its events. A receive waits a few
seconds at most, so no connection outlives its round and a sleeping app is woken for the next
one like for a pull. A message whose inbound `fetch`es from its sender waits in the inbox while
the host asks (`Job::Fetches`, `Job::Fetched`); what came back is kept with it
(`_typerule_inbox.fetched`), so that it is handled again, replayed and tested the same. Files a request sends are read from the
store of files as its plan is made; files an answer or a message brings (`reply File`, a
multipart part, base64 in a document) are kept there before the code that names them runs. See [Variables and connections](/reference/connections) and
[Documents, labels and signatures](/reference/documents).

A file is uploaded once and named by its content:

```mermaid
sequenceDiagram
    actor C as Studio
    participant S as Server
    participant B as Files

    C->>S: POST /v1/uploads
    S-->>C: a signed URL to PUT to, for 15 minutes
    C->>B: PUT the bytes
    C->>S: POST /v1/tx with field = upload:id
    S->>B: checks the bytes, names them sha256:…
    S-->>C: committed
    C->>S: GET …/files/field
    S-->>C: a signed URL to read, for 5 minutes
```

## A change of the code

`typerule dev` checks and applies every save; TypeRule Studio's code editor commits and
deploys. Either way a deploy changes only what the model changed, in one transaction that is
one signed commit.

```mermaid
flowchart TB
    save(["<b>typerule dev</b><br/><small>a file saved</small>"])
    editor(["<b>The code editor</b><br/><small>Commit and deploy</small>"])
    check["<b>Check</b><br/><small>the compiler · and the tests, from the editor</small>"]
    trial["<b>A trial deploy</b><br/><small>on a copy of the data, then git commit</small>"]

    subgraph deploy["The deploy"]
        diff["<b>The model against the catalog</b><br/><small>_typerule_meta</small>"]
        changes["<b>Only what changed</b><br/><small>tables · columns · indexes · formulas</small>"]
        migrations["<b>Pending migrations</b><br/><small>rename · convert · backfill · verify</small>"]
        rules["<b>Changed rules</b><br/><small>checked against the existing data</small>"]
        diff --> changes --> migrations --> rules
    end

    done[["<b>One transaction</b><br/><small>one signed commit</small>"]]
    reload["<b>Reload</b><br/><small>clients read /v1/model again</small>"]
    refused["<b>Refused</b><br/><small>or provisional values, with a deadline</small>"]
    keep["<b>The last good version keeps running</b><br/><small>the problems shown in the app</small>"]

    save --> check
    editor --> check
    check -->|"ok · dev"| diff
    check -->|"ok · editor"| trial
    trial --> diff
    check -->|errors| keep
    rules ==>|hold| done
    done ==> reload
    rules -->|"data breaks them"| refused
    refused --> keep

    class save,editor client
    class check lang
    class trial,diff,changes,migrations,rules,reload engine
    class done key
    class refused fail
    class keep ghost
    linkStyle 9,10 stroke:#ca8a04,stroke-width:2px
```

A server refuses to start on a model with errors, or on a database whose schema is behind it
(`run typerule db migrate`). See [Migrations and changes](/reference/migrations-and-changes).
