; A name in an expression is a variable or a parameter; the patterns after
; this one say what a name is where its place decides it.
(identifier) @variable

[
  "set"
  "export"
  "alias"
  "mod"
  "import"
  "if"
  "else"
] @keyword

(comment) @comment

(string) @string
(raw_string) @string
(string_content) @string
(escape_sequence) @escape
(backtick) @string.special
(number) @number
(boolean) @boolean

(setting name: (identifier) @property)
(variable name: (identifier) @variable)
(module name: (identifier) @module)
(alias name: (identifier) @function.declaration)
(recipe name: (identifier) @function.declaration)
(path (identifier) @function)

(positional name: (identifier) @variable.parameter)
(flag) @variable.parameter
(short_flag) @variable.parameter
(type_identifier) @type.builtin

(call function: (identifier) @function.builtin)

(attribute name: (identifier) @attribute)
(attributes ["[" "]"] @attribute)

(interpolation ["{{" "}}"] @punctuation.special)
(raw_interpolation ["{{{" "}}}"] @punctuation.special)
(forward ["{{" "}}"] @punctuation.special)

[
  ":="
  "="
  "||"
  "&&"
  "=="
  "!="
  "!"
  "+"
  "/"
  "|"
  ".."
  "::"
] @operator

["(" ")" "[" "]" "{" "}"] @punctuation.bracket

["," ":"] @punctuation.delimiter
