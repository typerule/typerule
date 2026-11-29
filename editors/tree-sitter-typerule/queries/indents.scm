; the lines of a block are indented one level more than the line that opens it, and so are
; the lines inside brackets
[
  (block)
  (parenthesized)
  (list)
  (braces)
] @indent.begin

[
  ")"
  "]"
  "}"
] @indent.branch @indent.end

; after `entity Order:` the next line opens a block
((statement
  (colon) @_colon .) @indent.begin)
