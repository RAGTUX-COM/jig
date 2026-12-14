/**
 * @file The jigfile language, for editors: docs/DESIGN.md, section 1.
 * @license MIT
 *
 * A tree for highlighting and folding, not a checker: it accepts some
 * text jig refuses (a long short flag, an unknown escape, an interpolation
 * that spans lines). `jig --lsp` reports what jig itself finds wrong.
 *
 * Newlines are whitespace everywhere but in two places, which the external
 * scanner (src/scanner.c) decides: the end of a recipe's header, and a
 * recipe's body, the indented lines below the header.
 */

/// <reference types="tree-sitter-cli/dsl" />
// @ts-check

const PREC = {
  or: 1,
  and: 2,
  compare: 3,
  add: 4,
  unary: 5,
  call: 6,
};

const IDENTIFIER = /[A-Za-z_][A-Za-z0-9_-]*/;

/**
 * @param {RuleOrLiteral} rule
 */
function commaSep(rule) {
  return optional(seq(rule, repeat(seq(',', rule)), optional(',')));
}

/**
 * @param {RuleOrLiteral} rule
 */
function commaSep1(rule) {
  return seq(rule, repeat(seq(',', rule)), optional(','));
}

module.exports = grammar({
  name: 'jig',

  externals: $ => [
    // The end of a recipe's header line (no width), when no body follows.
    $._header_end,
    // The same, when a body follows.
    $._body_start,
    // A run of body text: up to an interpolation, or the body's end.
    $.text,
    // Where the body ends (no width): before the line ending of the last
    // body line, when a line in column one or the file's end follows.
    $._body_end,
  ],

  extras: $ => [/\s/, $.comment],

  word: $ => $.identifier,

  rules: {
    source_file: $ => repeat($._item),

    _item: $ => choice(
      $.setting,
      $.variable,
      $.alias,
      $.module,
      $.import,
      $.recipe,
    ),

    // set shell := ["bash", "-c"]
    setting: $ => seq(
      'set',
      field('name', $.identifier),
      optional(seq(':=', field('value', $._expression))),
    ),

    // export name := expr
    variable: $ => seq(
      optional('export'),
      field('name', $.identifier),
      ':=',
      field('value', $._expression),
    ),

    // alias b := build
    alias: $ => seq(
      repeat($.attributes),
      'alias',
      field('name', $.identifier),
      ':=',
      field('target', $.path),
    ),

    // mod db, mod docker "containers.jig"
    module: $ => seq(
      repeat($.attributes),
      'mod',
      field('name', $.identifier),
      optional(field('path', $._string)),
    ),

    // import "common.jig"
    import: $ => seq('import', field('path', $._string)),

    recipe: $ => seq(
      repeat($.attributes),
      field('name', $.identifier),
      optional(field('parameters', $.parameters)),
      ':',
      repeat(field('dependency', $.dependency)),
      choice(
        $._header_end,
        seq($._body_start, field('body', $.body)),
      ),
    ),

    // [group("deploy"), private]
    attributes: $ => seq('[', commaSep1($.attribute), ']'),

    attribute: $ => seq(
      field('name', $.identifier),
      optional(seq('(', commaSep($._expression), ')')),
    ),

    parameters: $ => seq('(', commaSep(choice($.positional, $.option)), ')'),

    // env: "dev" | "prod" = "dev"
    positional: $ => seq(
      field('name', $.identifier),
      optional(seq(':', field('type', $._type))),
      optional(seq('=', field('default', $._expression))),
    ),

    // --replicas -r: int(1..16) = 2
    option: $ => seq(
      field('name', $.flag),
      optional(field('short', $.short_flag)),
      optional(seq(':', field('type', $._type))),
      optional(seq('=', field('default', $._expression))),
    ),

    flag: _ => token(seq('--', IDENTIFIER)),

    short_flag: _ => token(seq('-', IDENTIFIER)),

    _type: $ => choice(
      alias($.identifier, $.type_identifier),
      $.type_call,
      $.list_type,
      $.enum_type,
    ),

    // int(1..16), path(file), choices(`ls`)
    type_call: $ => seq(
      field('name', alias($.identifier, $.type_identifier)),
      '(',
      optional(choice($.range, $._expression)),
      ')',
    ),

    range: $ => choice(
      seq(field('start', $.number), '..', optional(field('end', $.number))),
      seq('..', field('end', $.number)),
    ),

    list_type: $ => seq('[', $._type, ']'),

    enum_type: $ => seq($._string, repeat(seq('|', $._string))),

    // build, db::migrate, (build --release)
    dependency: $ => choice(
      field('recipe', $.path),
      seq(
        '(',
        field('recipe', $.path),
        repeat(field('argument', choice($._expression, $.flag_argument))),
        ')',
      ),
    ),

    path: $ => seq($.identifier, repeat(seq('::', $.identifier))),

    flag_argument: $ => seq($.flag, optional(seq('=', $._expression))),

    // The script, with the interpolations jig fills in.
    body: $ => seq(
      repeat1(choice($.text, $.interpolation, $.raw_interpolation, $.forward)),
      $._body_end,
    ),

    _expression: $ => choice(
      $.binary_expression,
      $.unary_expression,
      $._primary,
    ),

    binary_expression: $ => choice(
      prec.left(PREC.or, seq(field('left', $._expression), field('operator', '||'), field('right', $._expression))),
      prec.left(PREC.and, seq(field('left', $._expression), field('operator', '&&'), field('right', $._expression))),
      prec.left(PREC.compare, seq(field('left', $._expression), field('operator', choice('==', '!=')), field('right', $._expression))),
      prec.left(PREC.add, seq(field('left', $._expression), field('operator', choice('+', '/')), field('right', $._expression))),
    ),

    unary_expression: $ => prec(PREC.unary, seq('!', field('operand', $._expression))),

    _primary: $ => choice(
      $._string,
      $.number,
      $.boolean,
      $.backtick,
      $.list,
      $.identifier,
      $.call,
      $.parenthesized_expression,
      $.if_expression,
    ),

    call: $ => prec(PREC.call, seq(
      field('function', $.identifier),
      '(',
      commaSep($._expression),
      ')',
    )),

    list: $ => seq('[', commaSep($._expression), ']'),

    parenthesized_expression: $ => seq('(', $._expression, ')'),

    if_expression: $ => seq(
      'if',
      field('condition', $._expression),
      '{',
      field('consequence', $._expression),
      '}',
      'else',
      field('alternative', choice(
        seq('{', $._expression, '}'),
        $.if_expression,
      )),
    ),

    _string: $ => choice($.string, $.raw_string),

    // "deploy {{version}}\n"
    string: $ => seq(
      '"',
      repeat(choice(
        alias(token.immediate(prec(1, /[^"\\{]+/)), $.string_content),
        alias(token.immediate('{'), $.string_content),
        $.escape_sequence,
        $.interpolation,
      )),
      token.immediate('"'),
    ),

    escape_sequence: _ => token.immediate(/\\(.|\r?\n)/),

    // 'no escapes, no {{interpolation}}'
    raw_string: _ => token(seq("'", /[^']*/, "'")),

    // `git describe --tags`
    backtick: $ => seq(
      '`',
      repeat(choice(
        alias(token.immediate(prec(1, /[^`{]+/)), $.string_content),
        alias(token.immediate('{'), $.string_content),
        alias(token.immediate('{{{{'), $.escape_sequence),
        $.interpolation,
      )),
      token.immediate('`'),
    ),

    // {{expr}}
    interpolation: $ => seq(
      token.immediate('{{'),
      $._expression,
      '}}',
    ),

    // {{{expr}}}: the value verbatim, in a body.
    raw_interpolation: $ => seq(token.immediate('{{{'), $._expression, '}}}'),

    // {{--name}}: one of the recipe's options passed on, in a body.
    forward: $ => seq(token.immediate('{{'), $.flag, '}}'),

    number: _ => token(/-?[0-9]+(\.[0-9]+)?/),

    boolean: _ => choice('true', 'false'),

    identifier: _ => IDENTIFIER,

    comment: _ => token(seq('#', /.*/)),
  },
});
