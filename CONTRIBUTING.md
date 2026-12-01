# Contributing

Thank you for helping. Issues and pull requests are welcome.

## Before a pull request

```bash
scripts/fmt.sh
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace
scripts/pg.sh test        # the tests of the examples, on SQLite and PostgreSQL (needs PostgreSQL)
```

and, after a change of the editors' grammar, `npm test` in `editors/tree-sitter-typerule`.

Keep a change to one thing. A change of the language comes with the documentation of the
website in the same pull request, and with `test` blocks in an example when the language can
say it.

## The tests

Two kinds, in two places:

- **Here**: the tests written in the language, the `test` blocks of `examples/` and of the
  projects of the documentation (`docs/projects/`), run with `typerule test` (`scripts/pg.sh test`
  runs those of the examples on SQLite and PostgreSQL), and the tests of the editors' grammar.
  The CI runs them on every pull request.
- **In a private repository**: the tests of the crates, unit and integration tests, the
  generated ones, the fuzzer and mutation testing. They run before every change reaches `main`
  and before every release, a pull request included. When one breaks, we say in the pull
  request what it caught, and the change or the test is fixed before the merge; a change that
  needs a private test updated (a message reworded, a counted list that went down) is updated by
  us.

A clone of this repository builds without them: `cargo test` runs the doc tests only, and
`scripts/fmt.sh` stands for `cargo fmt`, which would look for their files.

## How the language is kept safe

A program that is wrong must not compile, and one that compiles must not compute a wrong value
silently. Examples written by hand only test what their author thought of, so most of the
tests below do not depend on it: they compare two implementations, make up their inputs, or
count what is left unchecked.

| Test | What it holds | Where |
|---|---|---|
| The wrong programs | every message of the compiler has a program that gets it, on its line, and no other error | private |
| Every message tested | a message the sources can give that no test gets fails the suite (the list of the ones left untested may only shrink) | private |
| The table of the operators | every pair of kinds of value and every operator: what the checker accepts computes into a value of its type, and `==`, `<` keep their laws; the table changes only by review | private |
| Made-up formulas | the same rule on nested formulas made up from a seed | private |
| SQL against memory | queries made up from a seed give the same answer through SQL and in the interpreter | private |
| The invariants of the data | after every `test` block, every stored value fits its field (currency, decimals, unit, entity, enum, required) | every `typerule test`, here too |
| Made-up worlds | models made up from a seed (layers of entities, references required, optional or as lines, trees, sets, rollups of rollups, formulas reading several hops up, frozen records, roles whose rules follow the references): every record read from its stored formulas equals the reference, random commits keep it so, and SQL lets each user read exactly the rows the interpreter allows | private |
| Made-up migrations | random sequences of changes of a made-up world (fields added, renamed, retyped, removed, formulas changed, checks and uniques the data may break, new entities): the incremental deploy and the rebuild of every table give the same database, a refused one writes nothing | private |
| Transactions | a failure at any point of a transaction, or the database failing at any statement of its commit, leaves nothing; concurrent commits through the sequencer behave as if one after the other; a request sent again with its idempotency key commits once | private |
| Workflows and events | made-up flows, reactions and waits: the clock moved at once or in steps ends the same, the interpreter and the database end the same, also with the server stopped on the way; reaction cycles end with an error; every event is delivered once with a stable key, in order where asked | private |
| The holes of the checker | expressions it types as unknown without an error, over every example: only going down | private |
| The places that give up | unknown types, values made up as none, errors thrown away, defaults instead of errors, in the sources: only going down | private |
| The code of the website | every `typerule` block of the pages checks; an error a page shows is the one the compiler gives | private |
| The editors' grammar | every TypeRule file of the repository read by the tree-sitter grammar without errors, each statement starting where the compiler's layout starts it, at the same depth of blocks | here: `npm test` in `editors/tree-sitter-typerule` |

The counted lists change only by review, like code. The slow tests (long random sequences of
commits on a stress world, many more made-up cases, the fuzzer, mutation testing) are kept out
of the quick suite and run before a release that touches the engine.

## A change of the language

Before a pull request that adds or changes a type, an operator, a statement or a builtin:

- the checker and the interpreter both: the same rule;
- `test` blocks that use it in an example, so that `scripts/pg.sh test` shows the queries SQL
  answers equal to the interpreter's, on SQLite and PostgreSQL;
- permissions, the history, retention, the trash and `restore`;
- the status of the HTTP API when it fails (a refused permission is a 403 by its kind, never
  by its words);
- the studio, if it shows or edits the value;
- a program that gets every new message of the compiler (in the description of the pull
  request is enough: we add it to the wrong programs), and the website's pages;
- the editors: a new keyword in `editors/tree-sitter-typerule/queries/highlights.scm` and in the
  TextMate grammar of `editors/vscode`, a new way to continue a line in
  `editors/tree-sitter-typerule/src/scanner.c` too (then `node scripts/sync-editors.mjs` and
  `npm test` there).

## A bug

1. A program that shows it: a `test` block that fails because of it when the language can say
   it, otherwise the steps that show it.
2. The cause named: a value let through instead of an error, two implementations that differ,
   a case forgotten.
3. The same cause looked for elsewhere: the same pattern in other places of the code.
4. When the cause comes back, a test that finds that whole kind of bug (a generator, a
   comparison, a count that may only go down), not one more example: say in the pull request
   which kind it is, and we add it to the private suite.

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
