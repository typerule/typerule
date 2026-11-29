# Contributing

Thank you for helping. Issues and pull requests are welcome.

## Before a pull request

```bash
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
scripts/pg.sh test        # the storage tests on PostgreSQL too (needs Docker)
```

Keep a change to one thing, with its tests. A change of the language comes with the
documentation of the website in the same pull request.

## How the language is kept safe

A program that is wrong must not compile, and one that compiles must not compute a wrong value
silently. Examples written by hand only test what their author thought of, so most of the
tests below do not depend on it: they compare two implementations, make up their inputs, or
count what is left unchecked.

| Test | What it holds | Where |
|---|---|---|
| The wrong programs | every message of the compiler has a program that gets it, on its line, and no other error | `crates/typerule-analysis/tests/errors/` |
| Every message tested | a message the sources can give that no test gets fails the build (`untested.txt` may only shrink) | `typerule-analysis` `errors.rs` |
| The table of the operators | every pair of kinds of value and every operator: what the checker accepts computes into a value of its type, and `==`, `<` keep their laws; the table changes only by review | `typerule-runtime` `operators.rs`, `operators.txt` |
| Made-up formulas | the same rule on nested formulas made up from a seed | `typerule-runtime` `generated.rs` |
| SQL against memory | queries made up from a seed give the same answer through SQL and in the interpreter | `typerule-store` `sql_vs_memory.rs` |
| The invariants of the data | after every `test` block, every stored value fits its field (currency, decimals, unit, entity, enum, required) | `Interp::verify_store` |
| Made-up worlds | models made up from a seed (layers of entities, references required, optional or as lines, trees, sets, rollups of rollups, formulas reading several hops up, frozen records, roles whose rules follow the references): every record read from its stored formulas equals the reference, random commits keep it so, and SQL lets each user read exactly the rows the interpreter allows | `typerule-cli` `genmodel.rs`, `genworlds.rs` |
| Made-up migrations | random sequences of changes of a made-up world (fields added, renamed, retyped, removed, formulas changed, checks and uniques the data may break, new entities): the incremental deploy and the rebuild of every table give the same database, a refused one writes nothing | `typerule-cli` `genmigrations.rs` |
| Transactions | a failure at any point of a transaction, or the database failing at any statement of its commit, leaves nothing; concurrent commits through the sequencer behave as if one after the other; a request sent again with its idempotency key commits once | `typerule-store` `atomicity.rs`, `serializable.rs`; `typerule-server` `idempotency.rs` |
| Workflows and events | made-up flows, reactions and waits: the clock moved at once or in steps ends the same, the interpreter and the database end the same, also with the server stopped on the way; reaction cycles end with an error; every event is delivered once with a stable key, in order where asked | `typerule-runtime` `workflow*.rs`; `typerule-server` `workflow*.rs` |
| The holes of the checker | expressions it types as unknown without an error, over every example: only going down | `typerule-runtime` `unknowns.rs` |
| The places that give up | unknown types, values made up as none, errors thrown away, defaults instead of errors, in the sources: only going down | `typerule-cli` `ratchet.rs` |
| The code of the website | every `typerule` block of the pages checks; an error a page shows is the one the compiler gives | `typerule-runtime` `docs.rs` |
| The editors' grammar | every TypeRule file of the repository read by the tree-sitter grammar without errors, each statement starting where the compiler's layout starts it, at the same depth of blocks | `editors/tree-sitter-typerule`, `npm test` (in the CI) |

The counted lists change with `TYPERULE_BLESS=1` on the test, and the change is reviewed like
code. All of these run in `cargo nextest run` in a few seconds.

### The occasional tests

The slow tests are not in `cargo nextest run`, `q test` or a release, so that those stay quick:
they are marked `#[ignore = "occasional …"]`. Run them from time to time, before a release that
touches the engine, and after a change of the language or of the storage:

```bash
scripts/occasional.sh     # the stress tests, many more made-up formulas and queries, the fuzzer (q test occasional)
scripts/fuzz.sh 300       # the fuzzer alone: the programs of the project damaged at random, nothing may panic or hang
scripts/mutants.sh        # small changes to the code: each one a test should notice (cargo-mutants)
```

A new test that takes more than a few seconds goes there, with a quick version in the suite
(fewer cases, the same property) when it can have one.

### A change of the language

Before a pull request that adds or changes a type, an operator, a statement or a builtin:

- the checker and the interpreter both: the same rule, and the table of the operators (or a
  made-up formula) showing they agree;
- the queries that SQL answers, on SQLite and PostgreSQL (`scripts/pg.sh test`), equal to the
  interpreter's;
- permissions, the history, retention, the trash and `restore`;
- the status of the HTTP API when it fails (a refused permission is a 403 by its kind, never
  by its words);
- the studio, if it shows or edits the value;
- a program in `tests/errors` for every new message, and the website's pages;
- the editors: a new keyword in `editors/tree-sitter-typerule/queries/highlights.scm` and in the
  TextMate grammar of `editors/vscode`, a new way to continue a line in
  `editors/tree-sitter-typerule/src/scanner.c` too (then `node scripts/sync-editors.mjs` and
  `npm test` there).

### A bug

1. A test that fails because of it.
2. The cause named: a value let through instead of an error, two implementations that differ,
   a case forgotten.
3. The same cause looked for elsewhere: the same pattern in other places of the code.
4. When the cause comes back, a test that finds that whole kind of bug (a generator, a
   comparison, a count that may only go down), not one more example.

## Sign-off (DCO)

Contributions are accepted under the Apache License 2.0, the license of the project. To say
that you have the right to submit your change under it, sign off every commit with the
[Developer Certificate of Origin](https://developercertificate.org/):

```bash
git commit -s
```

which adds a line like `Signed-off-by: Your Name <you@example.com>` to the message. No other
agreement is needed.

## TypeRule Studio

The web interface (`typerule dev`, `typerule serve`) is not in this repository: a build from these
sources serves the API and shows a page that points to the official binaries, which contain
it. Point `TYPERULE_WEB_DIST` at a built studio to embed one.
