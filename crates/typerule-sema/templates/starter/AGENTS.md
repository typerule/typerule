# {name}: instructions for coding agents

This is a [TypeRule](https://typerule.com) project. TypeRule is a programming language for
finance and operations: the data, the formulas, the rules, the processes and the permissions of
a business are written as code, and the engine builds the database, the HTTP API and the app
from it. A program that is wrong does not compile, and every entry is checked against the rules.

TypeRule looks a little like Python (blocks by indentation, `#` comments) but it is its own
language: do not guess its syntax, look it up.

## The documentation

- https://typerule.com/llms.txt: the index of the documentation, written for agents
- https://typerule.com/llms-full.txt: the whole documentation in one file
- https://typerule.com/reference/syntax: the syntax (lines, indentation, keywords, literals)
- https://typerule.com/reference/: the reference (entities, types, expressions, rules, flows,
  permissions, tests, migrations, the command line)
- https://typerule.com/guide/what-typerule-is-not: what TypeRule does not do

## The project

| Path | What it is |
|---|---|
| `typerule.toml` | the project file: its name and its database |
| `*.tr` | the model: entities, fields, formulas, rules, flows, actions, roles |
| `tests/*.test.tr` | the tests and their fixtures (demo data) |
| `interfaces/**/*.tri` | apps and saved views, if any |
| `locales/*.po` | the translations of the names and texts (gettext), if any; `messages.pot` is written by `typerule locales extract` |
| `.typerule/` | the local database: never edit it |

## How to work

1. Read the model before changing it: `typerule trace Entity.field` says what a value depends
   on, who writes it and who reads it.
2. After every change run `typerule check`, then `typerule test`. Fix every error before going
   on: each one says the file and the line.
3. Add a test in `tests/` for every rule you write: a case that passes, and one the rule refuses
   (`expect_error "the message":`).
4. Keep money and quantities as types: `Money<EUR>`, `10.00 EUR`, `Qty<kg>`, `2 kg`; never plain
   numbers for them.
5. A change that existing data may not fit (a field made required, a type changed, a field
   renamed) is previewed with `typerule db migrate --dry-run`.
6. Indent with 4 spaces, never tabs; `typerule fmt` formats the files.
7. To translate: `typerule locales update <language>`, then `typerule locales todo <language> -o
   todo.po`; fill only the `msgstr` of each entry (its `#.` comment says what it is), keep every
   `{…}` as written, give a plural every form the header asks for; then `typerule locales merge
   <language> todo.po` and `typerule check`.

## Commands

```bash
typerule check            # names, types, formula cycles, flows, metrics
typerule test             # the tests
typerule dev              # the app on http://127.0.0.1:8080, applying every saved change
typerule fmt              # format the files
typerule trace Order.total
typerule locales update it   # locales/it.po in step with the code
```
