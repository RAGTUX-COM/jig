# tree-sitter-jig

A [tree-sitter](https://tree-sitter.github.io/) grammar for jigfiles
(`jigfile`, `Jigfile`, `.jigfile`, `*.jig`), with a highlight query on
tree-sitter's conventional capture names (`queries/highlights.scm`).

The tree is for highlighting and folding. It accepts some text jig refuses,
such as a long short flag, an unknown escape or an interpolation that spans
lines; `jig --lsp` reports what jig itself finds wrong.

Newlines are whitespace everywhere but in two places, which the external
scanner (`src/scanner.c`) decides: the end of a recipe's header, and the
recipe's body, the indented lines below it. A body is a run of `text` with
`interpolation` (`{{x}}`), `raw_interpolation` (`{{{x}}}`) and `forward`
(`{{--name}}`) nodes in it; `{{{{` stays text.

## Working on it

`src/parser.c`, `src/grammar.json` and `src/node-types.json` are generated:
change `grammar.js`, then

```console
$ nix-shell -p tree-sitter nodejs --run 'tree-sitter generate && tree-sitter test'
$ cargo test
```

`cargo test` also parses the repository's own jigfiles and demo.

Editors that build it in carry a copy: WEEP's is `crates/tree-sitter-jig`
in its repository. Copy the folder over after a change.
