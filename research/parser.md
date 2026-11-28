# Parser choice (phase 2)

Which Rust parser should hellnah build its walk on? Three candidates were run over 272 inputs: 139
hand-picked cases and the 133 command lines of `research/eval/cases.toml` (canonicals, variants,
lookalikes). Bash, running in an offline container, was the reference.

**Decision (approved 2026-11-27): brush-parser**, with prefix re-parsing for syntax errors and a differential
fuzzer against bash-oracle (see [Fuzzing](#fuzzing)). tree-sitter-bash is rejected: it misreads
valid input without marking an error. longline's lowering is not reusable. rable is the runner-up.
The [alternatives](#alternatives-to-approve) that were weighed are at the end.

## How to run the spike

The spike is in [parser-spike/](parser-spike/). It is a standalone crate, not part of any workspace.

```sh
cd research/parser-spike
export CARGO_TARGET_DIR="$PWD/../../target/parser-spike"
docker build -t hellnah-parser-oracle oracle/   # bash 5.3 fork bash-oracle, bash, dash, zsh
cargo run --release -- --details > report.txt   # every input; without --details: disagreements only
cargo run --release -- heredoc                  # only inputs whose id contains "heredoc"
cargo run --release --features longline -- for-cmdsub   # also print longline's lowering
cargo build --release --bins && ./measure.sh     # cold parse and process time
cargo run --release --example rable_parts -- "'rm' \"\$x\""   # what rable keeps of quoting
```

The spike never evaluates an input on the host. `src/oracle.rs` pipes every input,
NUL-separated, into `oracle/oracle.sh`, which runs in `docker run --rm -i --network none`. For each
input it records `bash -n`, `dash -n` and `zsh -n`, the bash-oracle s-expression, and the shell's
own reprint of the input wrapped in a function (`declare -f`, zsh `functions`).

The image is built from `oracle/Dockerfile`: Debian trixie with bash 5.2.37, dash, zsh 5.9, and
bash-oracle built from a pinned commit. bash-oracle accepts exactly the 257 inputs `bash -n`
accepts. zsh accepts 252 inputs: 10 that bash accepts it rejects, and 5 that bash rejects it
accepts. dash accepts 235. The host's bash is 5.3.9.

Run the binary directly (`$CARGO_TARGET_DIR/release/parser-spike`) rather than through
`cargo run`: this machine's Cargo config points `DOCKER_HOST` at a rootless daemon that does not
have the image.

[parser-spike/report.txt](parser-spike/report.txt) is the full output for every input.

## Candidates

| | brush-parser 0.5.0 | tree-sitter-bash 0.25.1 (+ tree-sitter 0.26) | rable 0.2.2 |
| --- | --- | --- | --- |
| License | MIT | MIT | MIT |
| What it is | parser of brush, a bash-compatible shell | grammar for editors (highlighting, folding) | Rust port of Parable, checked against bash-oracle |
| Last release | 2026-11-26 (0.4.0 2026-05, 0.3.0 2025-11) | 2025-12-02 (0.25.0 2025-06) | 2026-10-28, with grammar fixes on main since |
| Activity | 2.4k stars, pushed today, 110 open issues (about 15 on parsing) | 335 stars, 75 open issues, about 25 of them silent misparses filed in 2026 | 11 stars, one maintainer, 0 open issues |
| Tree | typed enums for every construct; words are text, split by `word::parse` into typed pieces | untyped nodes with string kinds; text from byte ranges | typed enum modeled on bash's own AST; words carry parts, but the quotes stay inside literal parts |
| Errors | whole input fails, with a line and column (none at end of input) | always produces a tree, with `ERROR`/`MISSING` nodes | whole input fails, with a line and position |
| Stripped binary over an empty one | +0.44 MB | +1.44 MB (C runtime and grammar tables) | +0.24 MB |
| Clean build over an empty one, `-j1`, loaded host | about +25 s | about +20 s (C compile) | about +3 s |
| Parse, 1 line / 15-line script, cold process | 36 / 88 µs | 59 / 198 µs | 17 / 78 µs |

Process wall time was 2.8–3.0 ms for every binary, the empty one included: process start dominates,
and every parser fits the budget. Times are medians of 200 runs on a host with load around 10, so
treat them as orders of magnitude.

## Results

### Acceptance against `bash -n`, and bash's reprint

bash 5.2.37 accepts 257 of the 272 inputs. `declare -f` reprints 255 of them.

| | brush | tree-sitter | rable |
| --- | --- | --- | --- |
| accepts what bash accepts | 254 | 245 | 257 |
| rejects what bash rejects | 15 | 13 | 14 |
| accepts what bash rejects | 0 | 2 | 1 |
| rejects what bash accepts | 3 | 12 | 0 |
| same tree for bash's reprint | 247 | 233 | 253 |
| different tree for bash's reprint | 8 | 22 | 2 |

**Reading the reprint rows.** "Same tree" means the candidate parses the input and bash's reprint
of it into identical trees (see [the oracle](#bash-as-a-structural-oracle)). For brush and rable,
every remaining difference turned out to be a rewrite bash makes while reprinting. None is a
misparse. For tree-sitter, about half the differences are misparses.

The corpus lines do not separate the parsers: all three parse all 133 the way bash does. Every
difference comes from the hand-picked cases.

### Failures by candidate

**tree-sitter-bash: silent misparses.** In each case below the tree has no `ERROR` node, so an
engine would trust it:

| Input | tree-sitter reads | bash reads |
| --- | --- | --- |
| `g\` newline `it push` | command `g` with arguments `it push` | `git push` |
| `a=1 b=2` newline `cmd` | one command: `cmd` with two environment assignments | two commands; `a` and `b` become shell variables |
| `test a == b; git push -f` | `test a b` (the `==` is dropped) | `test a == b` |
| `echo a\` newline `#b` | `echo a`, then a comment | `echo a#b` |
| ``echo `echo \`git push -f\``` `` | inner command `echo` with the words `` \`git ``, `push`, `` -f\` `` | nested substitution running `git push -f` |
| `coproc NAME { git push -f; }` | command `coproc NAME { git push -f`, then a command `}` | a coprocess |
| `cat <<EOF \| sh …` and `cat <<EOF && echo next …` | the pipeline or list sits inside the `heredoc_redirect` node | `cat` piped to `sh` |
| `a \| b \| c <<EOF …` | the heredoc redirects the whole pipeline | it feeds `c` only |
| `git status` newline `echo ok` newline `fi` newline `git push -f` | four commands, `fi` among them | syntax error at line 3 |
| `echo a;; echo b` | two commands | syntax error |
| `cat <<EOF` newline `EOFX` newline `EOF` … | `EOF` ends the heredoc, then `X` runs as a command (only a `MISSING ;` is marked) | body `EOFX` |

tree-sitter also rejects 12 inputs bash accepts:

- two here-documents on one line, or two commands with a here-document each;
- a partially quoted delimiter (`<<"E"OF`);
- a here-string after a redirection;
- `<>`;
- `$((10#$n))`;
- `f() for …`;
- funsubs (`${ cmd; }` and `${| cmd; }`).

Its open issue list holds more of the same kind (#345, #363, #365, #366, #367 and others). This
matches the suspicion: it is a highlighting grammar, built to be robust and close enough. It is not
built to be exact, and its recovery hides misreadings.

**brush-parser: fails closed.** It rejects three inputs that bash accepts:

- `select x in a b; do …; done`: the AST has no `select` node at all.
- `echo $(case x in x) echo y;; esac)`: upstream issue #1052.
- a here-document with no terminator, which bash runs with a warning (#1745).

Each would become opaque in the walk. It never accepted an input bash rejects. It missed only one
construct silently: the bash 5.3 funsub `echo ${ git push -f; }`, which it reads as the literal text
`$` followed by `{ git push -f; }`. bash 5.2, the version in the container, rejects funsubs only when
it runs them, so `bash -n` cannot catch this.

**rable: accepts exactly what bash accepts.** Its tree has gaps:

- **Quoting survives only as raw text.** `'rm'` is the literal part `"'rm'"`, and `"$x"` is a
  literal `"`, the expansion, then another literal `"`. The quoting context is crate-private. The
  walk would need its own word lexer to tell literal text from expanded text.
- **Word parts stop two substitutions deep.** In `echo $(a $(b $(c $(git push -f))))`, the third
  level is a plain literal. Nested backticks are never split.
- **Funsubs are misread.** `${ git push -f; }` becomes a parameter expansion of a variable named
  `" git push -f; "`.
- **Words are not always source text.** A substitution word holds rable's reformatted text, not the
  source, and spans count characters, not bytes.
- **One extra acceptance.** It accepts `f() echo bad`, which bash rejects but dash accepts.

### Errors: the commands before a syntax error

bash and dash run every complete command before a syntax error on a later line. They read and run
one complete command at a time, so a syntax error on the same line stops the whole line. (This was
confirmed with inert `echo` commands, run on the host before the container-only rule.)

brush and rable fail the whole input, so the spike re-parses prefixes. It takes the longest prefix
that ends at a newline and still parses, and never cuts after a backslash-newline. On all eleven
error inputs this recovers exactly bash's commands. Examples: `git stash list` from
`git stash list\nif true; then`, nothing from `git stash list; if true; then`, and
`git status\necho ok` before a stray `fi`. tree-sitter's own recovery, filtered to error-free
statements before the error's line, recovers the same commands and nothing more. Its single extra
claim, `git status` in `git status \` newline `)`, is wrong: bash joins the two lines. In
exchange, tree-sitter reports no error at all for the stray-`fi` case.

Re-parsing costs one parse per line in the worst case, and only for input that does not parse.

### longline's lowering is not reusable

longline (MIT) lowers tree-sitter's tree into flat lists of simple commands for glob matching.
Built from rev `867d88f` with the spike's `longline` feature, it loses commands that run:

| Input | longline yields |
| --- | --- |
| `(true; git push -f)` | `Subshell(true)` only; the second command is dropped |
| `echo $(true; git push -f)` | only `true` inside the substitution |
| `for f in $(git push -f); do :; done` | only `:`; the substitution in the word list is dropped |
| `function h() ( echo sub ); h` | the body becomes `Empty` |
| `bash <<EOF` … `git push --force` … `EOF` | `Redirect { op: Write, target: "EOF" }`; the body is lost |
| `cat <<EOF` … `$(git push -f)` … `EOF` | the substitution in the body is dropped |
| `case $x in a\|b) …` | the patterns `a` and `*` become opaque executions |

Beyond that:

- `if`, `case` and loops collapse into `;` lists, so the forking the walk needs is gone.
- Errors that follow a compound command are dropped, which longline's code itself calls
  "acceptable".
- Words keep text with quotes stripped but backslashes and `$` left in.
- It inherits every tree-sitter misparse above.

Its golden test cases and its `$'…'` decoder are worth mining. The lowering is not.

## Bash as a structural oracle

### `declare -f`

`bash -c 'eval "__yn() {"$'\n'"$input"$'\n'"}" && declare -f __yn'` prints bash's own reprint of its
parse. A newline before the closing brace keeps a trailing comment or here-document from swallowing
the brace.

The spike uses it metamorphically. A candidate parses both the input and bash's reprint, and the two
trees must match. The parser's own tree printer needs a few normalizations to line up with bash's
rewrites:

- one top-level list instead of one per line;
- `elif` written as `else if`;
- words before redirections;
- an unnamed coprocess named `COPROC`;
- `$'…'` without escapes treated as `'…'`.

With those, brush agrees on 247 of 255 inputs and rable on 253. Every remaining difference is one of
the rewrites listed next.

**What `declare -f` rewrites.** A canonical printer for a candidate has to reproduce each of these:

- comments are dropped, and line continuations are joined;
- `elif` becomes a nested `if` inside `else`;
- `function f` and `f()` both print as `function f ()`, and a non-group body, such as `f() ( … )`
  or `f() for …`, is wrapped in `{ }`;
- redirections move after the words, `|&` becomes `2>&1 |`, and `0<<<` becomes `<<<`;
- `$'…'` is decoded and printed single-quoted;
- `for a;` becomes `for a in "$@"`, `[[ $x ]]` becomes `[[ -n $x ]]`, and an unnamed `coproc`
  gets `COPROC`;
- a partly quoted heredoc delimiter becomes `'EOF'`, and `<<-` bodies lose their tabs;
- a heredoc inside a pipeline or list is moved: `cat <<EOF |` + body + `EOF` + `sh`;
- substitution bodies are reformatted (bash parses `$( )` at parse time).

**Limits.**

1. **Blind to identical misreadings.** The check catches only misparses where bash's rewrite
   changes the text. tree-sitter drops `==` from `test a == b` in both readings and passes.
   brush reads a funsub as literal text in both and passes.
2. **No word internals.** Words are printed verbatim, so quoting, expansions and the reading of
   substitution text inside parameter expansions go unchecked.
3. **Inputs that cannot be wrapped:**
   - anything with a syntax error (17 inputs here);
   - an unterminated heredoc;
   - a `}` that closes the wrapper early: `}; cmd; {` then runs `cmd`, so the oracle must stay
     in the container;
   - anything that depends on alias expansion or an earlier `shopt`, since `-n` and the wrapper
     run nothing.
4. **Version and options.** The verdict is bash's version's: 5.2 has no funsubs and 5.3 does.
   Parser options must match, such as extglob off for `bash -c`.

zsh offers the same check through `functions f`. The report records its reprint for every input,
but the spike does not compare candidates against it, since no candidate reads zsh.

### bash-oracle: the better oracle

bash-oracle is a patched bash 5.3 (GPL-3.0, used only as an external test oracle in the container).
It prints its parse as an s-expression and runs nothing, so nothing can break out of a wrapper and
no inputs are excluded. Errors come with bash's own messages. rable's `Display` already prints that
exact format, and the Parable corpus pins 1,604 cases to it. brush needs a printer from its AST to
that format, about the size of the spike's `brush.rs` printer.

bash-oracle still prints words verbatim, so word internals need the second oracle below.
`oracle/Dockerfile` builds bash-oracle; the build was blocked in this session.

## Fuzzing

The setup has two tiers, because the shells cannot run in-process.

1. **In-process, with cargo-fuzz (libFuzzer).** Targets on the chosen parser:
   - no panic, and no hang over a time bound;
   - parse, print with brush's `Display`, parse again: the same tree;
   - a successful parse of an input implies a successful parse of every newline-terminated prefix
     the recovery would pick;
   - the walk itself never panics.

   It runs at tens of thousands of inputs per second, and its coverage-guided corpus seeds tier 2.
   Seeds:
   - `research/eval/cases.toml`;
   - the Parable `.tests` corpus (MIT, 1,604 cases with bash-oracle output);
   - tree-sitter-bash's corpus;
   - longline's golden cases.

   brush-parser has an `arbitrary` feature that derives `Arbitrary` for its AST, so a
   structure-aware generator comes free: generate an AST, print it, then mutate the text
   byte-wise.
2. **Out-of-process differential driver** (a plain Rust binary). It takes batches from the tier-1
   corpus plus mutations, sends them NUL-separated to one long-lived container, and compares:
   - **acceptance:** `bash -n`, zsh `-n`, dash `-n` against the candidate;
   - **structure:** bash-oracle's s-expression against the candidate's printed into that format;
     `declare -f` as above where bash-oracle is missing;
   - **argv:** in the container, every command name resolves to a recorder that writes its argv
     NUL-separated. For inputs whose words the engine calls literal, the recorded argv must equal
     the engine's. This is the only check of word internals, and it is the plan's
     execution-coverage harness in small.

   A disagreement is minimized by delta debugging with the oracle in the loop, then filed as a
   corpus case or an upstream issue.

**Throughput.** One `exec` per tool per input, as in `oracle.sh`, costs about 1–3 ms each, so a few
hundred inputs per second per container. A persistent bash that reads NUL-separated inputs and
checks each in a forked subshell, `( eval "__yn() {…}" && declare -f __yn )`, skips the exec and
reaches a few thousand per second per core. bash-oracle takes one input per process, so it is the
bottleneck, at around 1 ms each. Run one container per core. The container needs:

- `--network none`, a read-only root, and a tmpfs work directory;
- a pids limit and a non-root user;
- `timeout` on every input, because broken-out fuzz inputs do run there.

## Fuzzing results (2026-11-27)

The fuzzer in `crates/hellnah-parser-fuzz` compared brush with bash-oracle, `bash -n`, `zsh -n`
and `dash -n` on about 1.1 million generated and mutated inputs, in runs of 100,000 to 252,000.
A run of 252,000 inputs takes about 8 minutes with 32 containers.
Every disagreement is minimized and kept in `regressions.toml`, which a normal test checks without
docker.

brush misreads valid input or accepts invalid input in these groups:

| # | Construct | brush reads | Impact on the walk |
| --- | --- | --- | --- |
| 1 | `ls<(:)` | `ls` plus a separate process substitution; bash runs `ls/dev/fd/63` | wrongly allows a workspace file run as a command |
| 2 | `{fd}>/dev/null rm -rf ~` | `{fd}` as the program | deny miss |
| 3 | `a=()./x` | an assignment, then `./x`; bash runs the path `a=()./x` | wrongly allows, narrow |
| 4 | `a[ 0 ]=1 rm -rf ~` | program `a[` with the rest as arguments | deny miss |
| 5 | `! time cmd` | command `time cmd` | none while the `time` wrapper model runs its operand |
| 6 | `time \|\| x`, `(!)` | accepted | stricter |
| 7 | `for i in;` | a loop over `"$@"`; bash loops over nothing | stricter |
| 8 | `coproc o }` | accepted | stricter |
| 9 | `t> (f)` | a process substitution | stricter |
| 10 | `>3>-` | two file redirections | stricter |
| 11 | `${<(}` | accepted | stricter |
| 12 | here-documents inside substitutions | rejected, or an unknown word | none found |

"Stricter" means bash rejects the line and runs nothing from it on, so the walk sees more than bash
runs.
The walk detects groups 1 to 4 from brush's spans and word text and treats them as opaque.
Groups 5, 7, 9 and 10 are trivial upstream fixes, and groups 1, 2 and 4 need tokenizer changes.

rable 0.2.2 ran through the same comparison on the same 504,000 inputs (seeds 4 and 5):

| | brush | rable |
| --- | --- | --- |
| agrees with every shell | 286,351 | 276,682 |
| accepts invalid input, bug class | 1,922 | 23,490 |
| different tree, bug class | 20,376 | 48,873 |
| rejects valid input | 48,180 | 15,773 |

rable reads groups 1, 2, 3, 5 and 7 correctly, and rejects far less valid input.
It has gaps of its own:

- the here-document of a `for (( ))` loop loses its body, so `bash` fed by it looks idle;
- redirections without a target, a bare `function` and `f()` without a body are accepted;
- a function whose body starts on the next line and holds a `case` is rejected;
- its reprint of substitution text differs from bash's, sometimes losing a redirection.

The switch was rejected: rable agrees with the shells no more often than brush, its own lost
here-document can wrongly allow, and its words keep quoting as text, while every dangerous brush
group can be detected from the tree.

## What the walk must handle with any parser

1. **Reading runs command by command.** bash parses one complete command, runs it, then reads the
   next. Commands earlier in the input can change how later lines parse:
   - `shopt -s extglob` makes `rm !(keep)` on the next line valid;
   - aliases, under `expand_aliases`;
   - `set -o posix`.

   `bash -n` misses all of this. After such a command the rest is opaque, or is re-parsed under the
   new options. Parse with extglob off, the default for `bash -c`. Whether Claude Code's shell
   snapshot turns on aliases is for phase 1 to check.
2. **Prefix recovery** for syntax errors, as above. brush gives no position for end-of-input
   errors.
3. **The word layer.** brush splits words into quoted, escaped, tilde, parameter, substitution and
   arithmetic pieces. The walk still has to:
   - do quote removal, brace expansion (`word::parse_brace_expansions`) and globbing;
   - re-parse substitution bodies and the text inside parameter operators (`${x:-$(cmd)}`), all
     of which brush leaves as strings;
   - mark `${ cmd; }` and `${| cmd; }` as opaque executions under bash 5.3 and later, since none
     of the candidates parses them. The harness's bash version matters: the host runs 5.3.9.
4. **Arithmetic is code.** These all run code:
   - `(( a[$(cmd)] ))`, `$(( ))`, array subscripts in assignments and `${x:off:len}`;
   - comparisons such as `[[ $x -eq 1 ]]`.

   A variable used in arithmetic is evaluated as an expression itself: `(( x ))` with
   `x='a[$(cmd)]'` runs `cmd`. An unknown value in an arithmetic context is therefore an opaque
   execution. brush keeps arithmetic as text and has `arithmetic::parse` for it.
5. **Code sources besides arguments:**
   - here-document bodies: an unquoted delimiter means expansions and substitutions run, and a
     body fed to a shell is code;
   - here-strings;
   - `<( )` and `>( )`;
   - `coproc`;
   - function bodies at their call sites.
6. **The zsh reading.** No zsh parser exists, so the reading comes from the bash tree:
   - `=cmd` and `noglob` at command position;
   - no splitting of unquoted `$VAR`;
   - `${=VAR}` and `${(f)x}`;
   - glob qualifiers such as `*(.)`, `repeat`, and `~name`.

   Where these matter they are unknown under zsh, and zsh-only syntax bash rejects is opaque. zsh
   acceptance and `functions` output are still unmeasured.
7. **The sh reading.** `dash -n` and `bash -n` disagree on 24 of the 272 inputs. For example,
   dash accepts `f() echo bad`, and rejects `[[`, arrays and `<<<`. brush has `sh_mode` and
   `posix_mode` for this. Where the readings disagree, the input is opaque under `sh`.

## Alternatives to approve

1. **brush-parser + a bash-oracle differential fuzzer (recommended).**
   - Typed, exhaustive enums make the walk a compiler-checked `match`.
   - Word pieces carry exactly the literal-or-expanded split that "Uncertainty is a value" needs.
   - Every failure seen fails closed.
   - It is maintained by a project that runs bash's own test suite.

   Costs:
   - a second-stage word parse, and re-parsing of substitution text;
   - a printer to bash-oracle's format for the fuzzer;
   - the three known rejections and funsubs (opaque until fixed upstream);
   - API churn between minor versions.
2. **rable + our own word lexer.** It has the best acceptance, and its output is already
   bash-oracle's format, so the structural oracle costs nothing. It is also the fastest and
   smallest. In exchange we write the word layer ourselves: quoting, nesting deeper than two,
   backticks, funsubs. And we depend on a one-person project whose crates.io release lags its
   fixes. Choose it if the fuzzer finds brush structurally wrong more often than this sample
   suggests.
3. **brush for the engine, rable in tests only.** Its trees serve as a second opinion alongside the
   real shells. This adds little once bash-oracle runs in the container. Worth doing only if
   bash-oracle proves hard to keep building.
4. **tree-sitter-bash, with or without longline: rejected.** It produces silent misparses of
   command names, assignments, arguments and nested substitutions on valid input, and it is the
   largest and slowest of the three.

Other Rust parsers: yash-syntax is GPL-3.0 and excluded. conch-parser has been unmaintained since
2018. Nothing else seen is a full bash parser.
