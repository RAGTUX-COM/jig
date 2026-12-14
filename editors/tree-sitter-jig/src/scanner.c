// The two places where a jigfile's newlines matter (docs/DESIGN.md, 1.3
// and 1.4): the end of a recipe's header, and its body.
//
// A body is every following line that is indented or blank, up to the
// first non-blank line in column one. The scanner keeps no state: whether
// a body goes on is read from the next non-blank line each time.

#include "tree_sitter/parser.h"

#include <stdbool.h>

enum TokenType {
  HEADER_END,
  BODY_START,
  TEXT,
  BODY_END,
};

void *tree_sitter_jig_external_scanner_create(void) { return NULL; }

void tree_sitter_jig_external_scanner_destroy(void *payload) {}

unsigned tree_sitter_jig_external_scanner_serialize(void *payload, char *buffer) {
  return 0;
}

void tree_sitter_jig_external_scanner_deserialize(void *payload, const char *buffer,
                                                  unsigned length) {}

static void advance(TSLexer *lexer) { lexer->advance(lexer, false); }

// At the start of a line: passes blank lines, then the indentation of the
// first that is not blank. Whether that line is a body line: indented, and
// not the file's end.
static bool next_line_is_indented(TSLexer *lexer) {
  for (;;) {
    bool indented = false;
    while (lexer->lookahead == ' ' || lexer->lookahead == '\t') {
      indented = true;
      advance(lexer);
    }
    if (lexer->lookahead == '\r') {
      advance(lexer);
    }
    if (lexer->lookahead == '\n') {
      advance(lexer);
      continue;
    }
    return indented && !lexer->eof(lexer);
  }
}

// At a line end: passes it. False when there is none here.
static bool line_end(TSLexer *lexer) {
  if (lexer->lookahead == '\r') {
    advance(lexer);
  }
  if (lexer->lookahead != '\n') {
    return false;
  }
  advance(lexer);
  return true;
}

// After a recipe's header and its dependencies, at its line end: whether a
// body follows (an indented line) or not.
static bool scan_header_end(TSLexer *lexer, const bool *valid_symbols) {
  while (lexer->lookahead == ' ' || lexer->lookahead == '\t') {
    lexer->advance(lexer, true);
  }
  if (lexer->eof(lexer)) {
    if (!valid_symbols[HEADER_END]) {
      return false;
    }
    lexer->mark_end(lexer);
    lexer->result_symbol = HEADER_END;
    return true;
  }
  // Both tokens are empty, so that the header ends on its own line and the
  // body starts with the line end before its first line.
  lexer->mark_end(lexer);
  // A comment, a dependency or anything else: not yet the line's end.
  if (!line_end(lexer)) {
    return false;
  }
  if (next_line_is_indented(lexer) && valid_symbols[BODY_START]) {
    lexer->result_symbol = BODY_START;
    return true;
  }
  if (valid_symbols[HEADER_END]) {
    lexer->result_symbol = HEADER_END;
    return true;
  }
  return false;
}

// Inside a body: its text up to an interpolation (`{{`, `{{{`; `{{{{` is a
// literal `{{`), or the body's end when no text comes before it.
static bool scan_body(TSLexer *lexer, const bool *valid_symbols) {
  bool has_text = false;
  bool interpolation = false;
  lexer->mark_end(lexer);
  for (;;) {
    if (lexer->eof(lexer)) {
      break;
    }
    if (lexer->lookahead == '{') {
      advance(lexer);
      if (lexer->lookahead != '{') {
        has_text = true;
        lexer->mark_end(lexer);
        continue;
      }
      advance(lexer);
      if (lexer->lookahead == '{') {
        advance(lexer);
        if (lexer->lookahead == '{') {
          advance(lexer);
          has_text = true;
          lexer->mark_end(lexer);
          continue;
        }
      }
      // An interpolation starts at the last mark.
      interpolation = true;
      break;
    }
    if (lexer->lookahead == '\r' || lexer->lookahead == '\n') {
      if (!line_end(lexer)) {
        // A lone carriage return is text.
        has_text = true;
        lexer->mark_end(lexer);
        continue;
      }
      if (!next_line_is_indented(lexer)) {
        break;
      }
      has_text = true;
      lexer->mark_end(lexer);
      continue;
    }
    advance(lexer);
    has_text = true;
    lexer->mark_end(lexer);
  }
  if (has_text && valid_symbols[TEXT]) {
    lexer->result_symbol = TEXT;
    return true;
  }
  if (!has_text && !interpolation && valid_symbols[BODY_END]) {
    lexer->result_symbol = BODY_END;
    return true;
  }
  return false;
}

bool tree_sitter_jig_external_scanner_scan(void *payload, TSLexer *lexer,
                                           const bool *valid_symbols) {
  // Error recovery asks for every token at once: leave it to the grammar.
  if (valid_symbols[HEADER_END] && valid_symbols[BODY_START] && valid_symbols[TEXT] &&
      valid_symbols[BODY_END]) {
    return false;
  }
  if (valid_symbols[TEXT] || valid_symbols[BODY_END]) {
    return scan_body(lexer, valid_symbols);
  }
  if (valid_symbols[HEADER_END] || valid_symbols[BODY_START]) {
    return scan_header_end(lexer, valid_symbols);
  }
  return false;
}
