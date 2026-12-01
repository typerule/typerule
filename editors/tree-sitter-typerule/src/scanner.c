// The layout of TypeRule: which line breaks end a statement, and where blocks open and
// close. The same rules as the compiler's lexer (crates/typerule-syntax/src/lexer.rs, and
// "Lines and indentation" in docs/reference/syntax.md):
//
// - a line break inside ( ), [ ] or { } is whitespace (the grammar expects no NEWLINE there);
// - a line that ends with `,` or with a binary operator continues on the next one (the
//   grammar expects an operand there, not a NEWLINE);
// - a line that starts with `.`, `?.`, a binary operator, or an `else` that is not followed
//   by `:`, `=>` or `if`, continues the line above;
// - otherwise a line break ends the statement, and the next line opens a block (INDENT) if
//   it is indented more, or closes blocks (DEDENT) if it is indented less.
//
// Blank lines and comment lines never open or close a block.

#include "tree_sitter/alloc.h"
#include "tree_sitter/array.h"
#include "tree_sitter/parser.h"

#include <wctype.h>

enum TokenType { NEWLINE, INDENT, DEDENT, ERROR_SENTINEL };

typedef struct {
  Array(uint16_t) indents;
} Scanner;

static inline void advance(TSLexer *lexer) { lexer->advance(lexer, false); }
static inline void skip(TSLexer *lexer) { lexer->advance(lexer, true); }

static bool is_word_char(int32_t c) { return c == '_' || iswalnum(c); }

// The word `w` here, whole (not the start of a longer name).
static bool word(TSLexer *lexer, const char *w) {
  for (const char *p = w; *p; p++) {
    if (lexer->lookahead != *p) return false;
    advance(lexer);
  }
  return !is_word_char(lexer->lookahead);
}

// The line that starts here continues the line above.
static bool starts_continuation(TSLexer *lexer) {
  switch (lexer->lookahead) {
    case '.':
      advance(lexer);
      return lexer->lookahead != '.';  // `..` is not a method chain
    case '?':
      advance(lexer);
      return lexer->lookahead == '.' || lexer->lookahead == '?';
    case '+':
      advance(lexer);
      return lexer->lookahead != '=';  // `+=` starts a statement
    case '-':
      advance(lexer);
      return lexer->lookahead != '>' && lexer->lookahead != '=';
    case '*':
    case '/':
    case '<':
    case '>':
      return true;
    case '=':
    case '!':
      advance(lexer);
      return lexer->lookahead == '=';
    case 'a':
      return word(lexer, "and");
    case 'o':
      return word(lexer, "or");
    case 'i':
      return word(lexer, "implies");
    case 'e':
      if (!word(lexer, "else")) return false;
      while (lexer->lookahead == ' ' || lexer->lookahead == '\t') advance(lexer);
      // `else:`, `else =>` and `else if` start a branch
      if (lexer->lookahead == ':') return false;
      if (lexer->lookahead == '=') {
        advance(lexer);
        return lexer->lookahead != '>';
      }
      if (lexer->lookahead == 'i') return !word(lexer, "if");
      return true;
    default:
      return false;
  }
}

bool tree_sitter_typerule_external_scanner_scan(void *payload, TSLexer *lexer,
                                                const bool *valid_symbols) {
  Scanner *scanner = (Scanner *)payload;
  // in error recovery every token is valid: let the line breaks be whitespace
  if (valid_symbols[ERROR_SENTINEL]) return false;
  if (!valid_symbols[NEWLINE] && !valid_symbols[INDENT] && !valid_symbols[DEDENT]) return false;

  bool at_line_start = lexer->get_column(lexer) == 0;
  while (lexer->lookahead == ' ' || lexer->lookahead == '\t' || lexer->lookahead == '\r' ||
         lexer->lookahead == '\f') {
    skip(lexer);
  }
  bool eof = lexer->eof(lexer);
  // a comment at the end of a line is read first; the line break after it decides
  if (!eof && !at_line_start && lexer->lookahead != '\n') return false;

  // the tokens are empty, here; what follows is only looked at
  lexer->mark_end(lexer);
  uint32_t indent = at_line_start ? lexer->get_column(lexer) : 0;
  for (;;) {
    if (lexer->eof(lexer)) {
      eof = true;
      indent = 0;
      break;
    }
    int32_t c = lexer->lookahead;
    if (c == '\n') {
      indent = 0;
      advance(lexer);
    } else if (c == ' ' || c == '\t') {
      indent++;
      advance(lexer);
    } else if (c == '\r' || c == '\f') {
      advance(lexer);
    } else if (c == '#') {
      while (!lexer->eof(lexer) && lexer->lookahead != '\n') advance(lexer);
    } else {
      break;
    }
  }

  bool continuation = !eof && starts_continuation(lexer);
  if (valid_symbols[NEWLINE]) {
    if (continuation) return false;
    lexer->result_symbol = NEWLINE;
    return true;
  }
  if (continuation) return false;

  uint16_t top = *array_back(&scanner->indents);
  if (valid_symbols[INDENT] && !eof && indent > top) {
    array_push(&scanner->indents, (uint16_t)(indent > 0xffff ? 0xffff : indent));
    lexer->result_symbol = INDENT;
    return true;
  }
  if (valid_symbols[DEDENT] && indent < top) {
    array_pop(&scanner->indents);
    lexer->result_symbol = DEDENT;
    return true;
  }
  return false;
}

unsigned tree_sitter_typerule_external_scanner_serialize(void *payload, char *buffer) {
  Scanner *scanner = (Scanner *)payload;
  unsigned size = 0;
  // the first level is always 0
  for (uint32_t i = 1; i < scanner->indents.size; i++) {
    if (size + 2 > TREE_SITTER_SERIALIZATION_BUFFER_SIZE) break;
    uint16_t v = scanner->indents.contents[i];
    buffer[size++] = (char)(v & 0xff);
    buffer[size++] = (char)(v >> 8);
  }
  return size;
}

void tree_sitter_typerule_external_scanner_deserialize(void *payload, const char *buffer,
                                                       unsigned length) {
  Scanner *scanner = (Scanner *)payload;
  array_clear(&scanner->indents);
  array_push(&scanner->indents, 0);
  for (unsigned i = 0; i + 1 < length; i += 2) {
    uint16_t v = (uint16_t)((uint8_t)buffer[i] | ((uint8_t)buffer[i + 1] << 8));
    array_push(&scanner->indents, v);
  }
}

void *tree_sitter_typerule_external_scanner_create(void) {
  Scanner *scanner = ts_calloc(1, sizeof(Scanner));
  array_init(&scanner->indents);
  array_push(&scanner->indents, 0);
  return scanner;
}

void tree_sitter_typerule_external_scanner_destroy(void *payload) {
  Scanner *scanner = (Scanner *)payload;
  array_delete(&scanner->indents);
  ts_free(scanner);
}
