# 29. A script's arguments are no code, and a value spliced into code stays dynamic

**Status:** accepted · **Date:** 2026-12-23

## Context

Agents update files with a script written out in the command, and expand a shell value inside
it: `python3 - <<EOF` with `$STAMP` in the text. G5 makes that text `dynamic_code`, as it does a
download piped to `python3 -`, so a policy that asks for dynamic code asks for both. #351 asked
for a fact that tells a written script with expanded values apart from code made at runtime.

A value spliced into a script's text is code once the shell expands it: a quote or a newline in
it changes what the interpreter reads, as `O'Reilly` does inside `print('$V')`. Only a value whose
bytes cannot form code, such as digits alone, could be told apart, and output of `head`, `cut` or
`cat` passes any byte through. Which producers to trust would be a decision, which belongs to the
policy (ADR 6). One decision log held no asked call that spliced a `date` or other numeric value.

The interpreter model read only whole command lines, so `python3 - "$V" <<'EOF'`, which passes
the value as an argument, was unknown rather than no dynamic code, and a download piped to an
interpreter given options or arguments, `curl … | python3 -I -`, reached the harness (G5).

## Decision

- No fact tells spliced values apart: `dynamic_code` keeps its meaning (G5).
- An interpreter's code comes from its first operand, a code option's word, stdin for `-` or
  none, or else a script file, and the words after the code are the script's arguments, which
  are no code. Python's options that take no value and add no source of code in every version
  the engine reads, `-B`, `-E`, `-I`, `-O`, `-S`, `-q`, `-s` and `-u`, alone or bundled, may come
  before it. Python reads a bundle of them letter by letter, so one may end in `-c` or `-m`,
  which takes the rest of the word or the next word, and `--` ends the options, so the word after
  it names the script (#355). A path such as `/dev/stdin` with words after it stays unknown: node
  reads it as a script file's name.
- A policy that wants a written script with values to go through teaches the argument form in
  the reason of a rule that denies an interpreter's dynamic code.

## Consequences

- `python3 - "$V" <<'EOF'` and `python3 -c '…' "$V"` are no dynamic code, while
  `python3 - <<EOF` with `$V` in the text and `python3 -c "print('$V')"` still are.
- `curl … | python3 -I -` and `curl … | python3 - --version 1.8.3` are dynamic code.
- A bound on spliced values may follow if a log shows numeric values are a large share of the
  asks: digits alone cannot form code in any interpreter the engine models.

## References

- #351; ADR 6, ADR 20 (G5), ADR 28.
