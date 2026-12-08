; The value of every `when` key is a CEL expression, which the TOML grammar parses as one string.
; Each pattern strips the string's quotes by offsets, with Neovim's `#offset!` directive. Helix
; rejects the directive and takes this file without the lines that hold it, so each stays on a
; line of its own.

; A `when` value in a triple-quoted string, without its quotes.
((pair
  [(bare_key) (quoted_key)] @_key
  (string) @injection.content)
  (#any-of? @_key "when" "\"when\"" "'when'")
  (#match? @injection.content "^('''|\"\"\")")
  (#offset! @injection.content 0 3 0 -3)
  (#set! injection.language "cel"))

; A `when` value in a single-quoted or double-quoted string, without its quotes.
((pair
  [(bare_key) (quoted_key)] @_key
  (string) @injection.content)
  (#any-of? @_key "when" "\"when\"" "'when'")
  (#not-match? @injection.content "^('''|\"\"\")")
  (#offset! @injection.content 0 1 0 -1)
  (#set! injection.language "cel"))
