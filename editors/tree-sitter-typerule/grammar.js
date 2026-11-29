/**
 * @file TypeRule: the language for business applications (typerule.com)
 * @license Apache-2.0
 *
 * A grammar for editors: highlighting, folding, indentation and text objects, for
 * `.tr`/`.trp` sources and `.tri` interfaces. It reads every line of a program as a
 * statement and every indented group of lines as a block, like the compiler's layout (the
 * line breaks and the blocks come from src/scanner.c), and gives structure to what the
 * editor shows: names, strings, numbers, dates, members, calls, lambdas. The meaning of each
 * statement (an entity, a field, a rule) is the compiler's to check; the queries in
 * queries/ recognise the declarations by their first words.
 */

/// <reference types="tree-sitter-cli/dsl" />
// @ts-check

// reserved everywhere (site/reference/syntax.md, "Keywords"); `true`, `false`, `none` and
// `self` are values of their own
const KEYWORDS = [
  'as', 'const', 'else', 'entity', 'enum', 'extend', 'fn', 'for', 'from', 'if', 'import',
  'in', 'is', 'ledger', 'let', 'match', 'not', 'record', 'return', 'trait', 'when', 'where',
];

// a line that ends with one of them continues on the next one
const OPEN_OPERATORS = [
  '+', '-', '/', '??', '==', '!=', '<=', '>=', 'and', 'or', 'implies', ',',
];

// what can end a line as well as sit between two operands
const OTHER_OPERATORS = [
  ':=', '+=', '-=', '->', '=>', '*', '<', '>', '|', '?', '..', '!', '$',
];

module.exports = grammar({
  name: 'typerule',

  externals: $ => [$._newline, $._indent, $._dedent, $._error_sentinel],

  extras: $ => [/\s/, $.comment],

  word: $ => $.identifier,

  rules: {
    source_file: $ => repeat($.statement),

    statement: $ => seq(repeat1($._item), $._newline, optional($.block)),

    block: $ => seq($._indent, repeat1($.statement), $._dedent),

    // an operator that leaves the line open is followed by an operand (`== -3 kg`)
    _item: $ => choice($._term, seq(repeat1($._open_operator), $._term)),

    // inside brackets a line break is only whitespace: anything goes, in any order
    _inner: $ => choice($._term, $._open_operator, $.argument_name),

    // `today()`, `OrderLine(product=beans)`: a name and its arguments, written against it
    call: $ => prec(1, seq(field('function', $.identifier), field('arguments', $.arguments))),
    arguments: $ => seq(token.immediate(prec(1, '(')), repeat($._inner), ')'),

    // `product=` in `OrderLine(product=beans)`
    argument_name: $ => prec(1, seq(field('name', $.identifier), $.equals)),

    _open_operator: _ => choice(...OPEN_OPERATORS),

    _term: $ => choice(
      $.identifier,
      $.call,
      $.definition,
      $.quantity,
      $.colon,
      $.equals,
      $.lambda,
      $.member,
      $.parameter,
      $.parenthesized,
      $.list,
      $.braces,
      $.string,
      $.fstring,
      $.triple_string,
      $.cell_string,
      $.number,
      $.percent,
      $.date,
      $.datetime,
      $.year_month,
      $.true,
      $.false,
      $.none,
      $.self,
      ...KEYWORDS,
      ...OTHER_OPERATORS,
    ),

    // `entity Order`, `fn total`, `let g`, `for l`: a reserved word and the name it gives
    definition: $ => prec(1, seq(
      choice('entity', 'record', 'trait', 'ledger', 'extend', 'enum', 'fn', 'const', 'let', 'for'),
      field('name', $.identifier),
    )),

    // `12 pcs`, `9.90 EUR/pcs`: an amount, a quantity or a price
    quantity: $ => prec(1, seq(
      field('value', $.number),
      field('unit', $.identifier),
      optional(field('per', $.per_unit)),
    )),
    // written against the unit: `EUR/pcs` is a price, `10.00 EUR / 3` a division
    per_unit: _ => token.immediate(seq('/', /[_\p{XID_Start}][\p{XID_Continue}]*/)),

    // after a name: its type (`customer: Customer`), or the end of a block's first line
    colon: _ => ':',
    // a formula (`margin = …`), or a named argument (`qty=12`)
    equals: _ => '=',

    // `l => l.amount`: the parameter of a lambda (`(a, b) =>` is a parenthesized group)
    lambda: $ => prec(1, seq(field('parameter', $.identifier), '=>')),

    // `.name` or `?.name` after a value; a reserved word works as a member name (`.where`)
    // (and its arguments, for a method: `.sum(l => l.amount)`)
    member: $ => prec.right(seq(
      choice('.', '?.'),
      field('name', choice($.identifier, alias(choice(...KEYWORDS), $.identifier))),
      optional(field('arguments', $.arguments)),
    )),

    // `@region`: a parameter of an interface, read in an expression
    parameter: $ => seq('@', field('name', $.identifier)),

    parenthesized: $ => seq('(', repeat($._inner), ')'),
    list: $ => seq('[', repeat($._inner), ']'),
    braces: $ => seq('{', repeat($._inner), '}'),

    identifier: _ => /[_\p{XID_Start}][\p{XID_Continue}]*/,

    true: _ => 'true',
    false: _ => 'false',
    none: _ => 'none',
    self: _ => 'self',

    comment: _ => token(seq('#', /.*/)),

    string: $ => seq(
      '"',
      repeat(choice($._string_content, $.escape_sequence)),
      token.immediate('"'),
    ),
    _string_content: _ => token.immediate(prec(1, /[^"\\\n]+/)),
    escape_sequence: _ => token.immediate(prec(1, /\\(.|\n)/)),

    fstring: $ => seq(
      'f"',
      repeat(choice(
        $._fstring_content,
        $.escape_sequence,
        alias(token.immediate(prec(1, choice('{{', '}}'))), $.escape_sequence),
        $.interpolation,
      )),
      token.immediate('"'),
    ),
    _fstring_content: _ => token.immediate(prec(1, /[^"{}\\\n]+/)),

    // `{expr}` or `{expr:spec}`; a quote inside is written `\"`
    interpolation: $ => seq(
      token.immediate('{'),
      repeat(choice($._inner, alias($._escaped_string, $.string))),
      optional($.format_spec),
      '}',
    ),
    _escaped_string: _ => token(seq('\\"', /([^"\\\n]|\\[^"\n])*/, '\\"')),
    format_spec: _ => token(prec(1, seq(':', /[<>^]?0?[0-9]*(\.[0-9]+)?/))),

    triple_string: _ => token(seq(
      optional('f'),
      '"""',
      repeat(choice(/[^"\\]/, /\\(.|\n)/, /"[^"\\]/, /""[^"\\]/)),
      '"""',
    )),

    // `'Q4 plan'!A1`: the name of a sheet, in a cell formula of an interface
    cell_string: _ => /'[^'\n]*'/,

    number: _ => /\d[\d_]*(\.\d+)?/,
    percent: _ => /\d[\d_]*(\.\d+)?%/,
    year_month: _ => /\d{4}-\d{2}/,
    date: _ => /\d{4}-\d{2}-\d{2}/,
    datetime: _ => /\d{4}-\d{2}-\d{2}[ T]\d{2}:\d{2}(:\d{2})?/,
  },
});
