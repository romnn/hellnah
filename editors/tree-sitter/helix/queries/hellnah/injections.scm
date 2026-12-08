; The value of every `when` key is a CEL expression, for an editor without `#offset!`, such as
; Helix, on the TOML grammar of romnn/tree-sitter-toml. Every form of string starts and ends in a
; node of its own there, which the editor leaves out of the injection with the string's other
; children, so no offsets are needed.
((pair
  [(bare_key) (quoted_key)] @_key
  (string) @injection.content)
  (#any-of? @_key "when" "\"when\"" "'when'")
  (#set! injection.language "cel"))
