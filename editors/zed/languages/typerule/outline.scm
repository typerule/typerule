; Made by editors/tree-sitter-typerule/scripts/sync-editors.mjs from queries/outline.scm: edit that one.

; the outline of a file: its declarations and their members

(statement
  (definition
    [
      "entity"
      "record"
      "trait"
      "ledger"
      "extend"
      "enum"
      "fn"
      "const"
    ] @context
    name: (identifier) @name)) @item

(statement
  .
  (identifier) @context
  .
  (identifier) @name
  (#any-of? @context
    "action" "role" "view" "report" "metric" "control" "event" "fixture" "migration" "change"
    "flow" "outbound" "inbound" "publish" "document" "label" "patch")) @item

(statement
  .
  (identifier) @context
  .
  (string) @name
  (#any-of? @context "test" "app" "view")) @item

; the fields and formulas of an entity
(statement
  (definition
    [
      "entity"
      "record"
      "trait"
      "extend"
    ])
  (block
    (statement
      .
      (identifier) @name
      .
      [
        (colon)
        (equals)
      ]) @item))
