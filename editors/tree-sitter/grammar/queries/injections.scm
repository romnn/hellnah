; The value of every `when` key is a CEL expression. Every form of string starts and ends in a
; node of its own in this grammar, which editors leave out of the injection with the string's
; other children, so no offsets are needed.
((pair
  [(bare_key) (quoted_key)] @_key
  (string) @injection.content)
  (#any-of? @_key "when" "\"when\"" "'when'")
  (#set! injection.language "cel"))
