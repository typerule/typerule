; Made by editors/tree-sitter-typerule/scripts/sync-editors.mjs from queries/highlights.scm: edit that one.

; TypeRule highlighting.
;
; Every node is captured by one pattern only: the patterns below exclude each other (by the
; structure, by the first word of a statement, by a capital letter), so that the colours do
; not depend on whether an editor lets the first or the last matching pattern win.

(comment) @comment

; ---------------------------------------------------------------- literals

[
  (string)
  (fstring)
  (triple_string)
  (cell_string)
] @string

(escape_sequence) @constant.character.escape

(format_spec) @string.special

; a name inside `{…}` of an f-string is code, not text
(interpolation
  (identifier) @variable
  (#not-match? @variable "^[A-Z]")
  (#not-any-of? @variable "me" "it" "current"))

[
  (number)
  (percent)
] @constant.numeric

[
  (date)
  (datetime)
  (year_month)
] @string.special

[
  (true)
  (false)
] @constant.builtin.boolean

(none) @constant.builtin

(self) @variable.builtin

((identifier) @variable.builtin
  (#any-of? @variable.builtin "me" "it" "current"))

; ---------------------------------------------------------------- names

; Customer, Money, EUR, Draft: entities, types, currencies, enum variants, constructors
((identifier) @type
  (#match? @type "^[A-Z]"))

(definition
  [
    "entity"
    "record"
    "trait"
    "ledger"
    "extend"
    "enum"
  ]
  name: (identifier) @type)

(definition
  "fn"
  name: (identifier) @function)

(definition
  "const"
  name: (identifier) @constant)

(definition
  [
    "let"
    "for"
  ]
  name: (identifier) @variable)

; `action confirm:`
(statement
  .
  (identifier) @keyword
  .
  (identifier) @function
  (#eq? @keyword "action"))

(call
  function: (identifier) @function
  (#not-match? @function "^[A-Z]")
  (#not-any-of? @function "unique"))

(call
  function: (identifier) @keyword
  (#eq? @keyword "unique"))

(member
  name: (identifier) @function.method
  arguments: (arguments))

(member
  name: (identifier) @variable.other.member
  !arguments)

(lambda
  parameter: (identifier) @variable.parameter)

(argument_name
  name: (identifier) @variable.parameter)

(parameter
  "@" @variable.parameter)

(parameter
  name: (identifier) @variable.parameter)

(quantity
  unit: (identifier) @constant
  (#not-match? @constant "^[A-Z]"))

(per_unit) @constant

; `customer: Customer`, `margin = …`, `label: "Margin"`: a field, a formula, a setting
(statement
  .
  (identifier) @variable.other.member
  .
  [
    (colon)
    (equals)
  ]
  (#not-match? @variable.other.member "^[A-Z]")
  (#not-any-of? @variable.other.member "me" "it" "current" "seed" "verify"))

; ---------------------------------------------------------------- keywords

[
  "entity"
  "record"
  "trait"
  "ledger"
  "extend"
  "enum"
  "const"
  "let"
  "as"
  "where"
] @keyword

"fn" @keyword.function

[
  "import"
  "from"
] @keyword.control.import

[
  "if"
  "else"
  "when"
  "match"
] @keyword.control.conditional

"for" @keyword.control.repeat

"return" @keyword.control.return

[
  "and"
  "or"
  "not"
  "in"
  "is"
  "implies"
] @keyword.operator

; contextual keywords: a word at the start of a statement that something follows (not `:`
; or `=`, which make it the name of a field: `key: Text`)
(statement
  .
  (identifier) @keyword
  .
  [
    (identifier)
    (call)
    (definition)
    (string)
    (fstring)
    (triple_string)
    (parenthesized)
    (list)
    (number)
    (quantity)
    (date)
    (datetime)
    (parameter)
    (true)
    (false)
    (none)
    (self)
  ]
  (#any-of? @keyword
    ; declarations
    "temporary" "builtin" "seed" "event" "outbound" "publish" "inbound" "endpoint" "on"
    "before" "role" "view" "report" "metric" "control" "migration" "change" "fixture" "test"
    "patch" "document" "label" "attach"
    ; members
    "check" "warn" "frozen" "live" "flow" "post" "load" "key" "measure" "attr" "ns"
    ; statements
    "require" "fail" "emit" "use" "clock" "expect" "expect_error" "expect_compile_error"
    "receive" "deliver" "rename" "convert" "backfill" "verify" "break" "continue"
    ; outbound, inbound, publish
    "reply" "retry" "backoff" "expires" "delay" "window" "ordered" "latest" "debounce" "pull"
    "every" "items" "cursor"
    ; interfaces
    "app" "page" "row" "column" "form" "field" "submit" "section" "tab" "filter" "sheet"
    "markdown" "chart" "kpi" "filters" "button" "component"))

; `shown as f"…"`, `shown as short: …`: how the records of an entity are shown
(statement
  .
  (identifier) @keyword
  .
  "as"
  (#eq? @keyword "shown"))

; `seed:`
(statement
  .
  (identifier) @keyword
  .
  (colon)
  (#any-of? @keyword "seed" "verify"))

; the first word of a permission rule, also with nothing after it but `*` (`read *`)
(statement
  .
  (identifier) @keyword
  .
  [
    (identifier)
    (call)
  ]?
  (#any-of? @keyword "read" "create" "edit" "run" "hide" "show" "deny" "allow"))

; modifiers, after the first word: `parent`, `default today()`, `by confirm`, `, edit`
(statement
  (_)
  .
  (identifier) @keyword.storage.modifier
  (#any-of? @keyword.storage.modifier
    "default" "required" "parent" "per" "company" "via" "through" "except" "unique" "live" "by"
    "unless" "to" "enters" "becomes" "created" "changes" "converges" "delivered" "failed"
    "expired" "skipped" "rejected" "using" "batch" "within" "times" "after" "extends" "path"
    "file" "sent" "read" "create" "edit" "run" "all" "hide" "show" "history"))

; ---------------------------------------------------------------- operators and punctuation

[
  "+"
  "-"
  "*"
  "/"
  "??"
  "=="
  "!="
  "<"
  "<="
  ">"
  ">="
  ":="
  "+="
  "-="
  "->"
  "=>"
  ".."
  "|"
  "?"
  "!"
  "$"
  (equals)
] @operator

[
  "."
  "?."
  ","
  (colon)
] @punctuation.delimiter

[
  "("
  ")"
  "["
  "]"
  "{"
  "}"
] @punctuation.bracket
