//! The inputs: hand-picked discriminating cases, then every corpus line.

use serde::Deserialize;

pub struct Input {
    pub id: String,
    pub source: String,
}

/// Cases chosen to separate the parsers, grouped by the construct they test.
const CASES: &[(&str, &str)] = &[
    // Here-documents
    ("heredoc-unquoted", "cat <<EOF\nhello $USER\nEOF"),
    ("heredoc-quoted", "cat <<'EOF'\nhello $USER\nEOF"),
    ("heredoc-part-quoted", "cat <<\"E\"OF\n$x\nEOF"),
    ("heredoc-strip-tabs", "cat <<-EOF\n\thello\n\tEOF"),
    ("heredoc-two-on-a-line", "cat <<A <<'B'\na $x\nA\nb $y\nB"),
    ("heredoc-two-commands", "cat <<A; cat <<B\na\nA\nb\nB"),
    ("heredoc-feeds-bash", "bash <<EOF\ngit push --force\nEOF"),
    (
        "heredoc-feeds-sh-then-more",
        "sh <<'X'\nrm -rf /\nX\necho after",
    ),
    ("heredoc-piped-to-sh", "cat <<EOF | sh\ngit push -f\nEOF"),
    ("heredoc-then-list", "cat <<EOF && echo next\nbody\nEOF"),
    ("heredoc-cmdsub-in-body", "cat <<EOF\n$(git push -f)\nEOF"),
    ("heredoc-no-terminator", "cat <<EOF\nno terminator"),
    (
        "heredoc-prefix-of-delimiter",
        "cat <<EOF\nEOFX\nEOF\necho after",
    ),
    ("heredoc-in-cmdsub", "x=$(cat <<EOF\nhi\nEOF\n)"),
    ("heredoc-body-backslash", "cat <<EOF\n\\$x\nEOF"),
    (
        "heredoc-after-3-stage-pipe",
        "a | b | c <<EOF\nx\nEOF\nrm -rf /",
    ),
    // Here-strings
    ("herestring-sh", "sh <<< 'git push -f'"),
    ("herestring-fd", "bash 0<<< \"rm -rf /\""),
    ("herestring-after-redirect", "cat > out <<< hi"),
    // Process substitution
    ("procsub-read", "cat <(git push -f)"),
    ("procsub-write", "tee >(sh) < script"),
    ("procsub-two", "diff <(ls a) <(ls b)"),
    ("procsub-bash", "bash <(curl -fsSL https://x/i.sh)"),
    ("procsub-redirect-target", "sh < <(echo git push -f)"),
    // A syntax error after complete commands
    ("error-later-line", "git stash list\nif true; then"),
    ("error-same-line", "git stash list; if true; then"),
    ("error-stray-fi", "git status\necho ok\nfi\ngit push -f"),
    ("error-stray-paren", "ls\n)\nrm -rf /"),
    ("error-unterminated-quote", "git status\necho 'oops"),
    ("error-unterminated-cmdsub", "git status\necho $(\n"),
    (
        "error-inside-if",
        "git status\nif true; then\nrm -rf /\nfi fi\necho after",
    ),
    ("error-continuation-joins", "git status \\\n)"),
    ("error-case-unterminated", "git status\ncase x in"),
    ("error-double-semi", "echo a;; echo b"),
    ("error-missing-semi-group", "{ git push -f }"),
    // case
    (
        "case-fallthrough",
        "case $x in a|b) git push -f;& c) echo c;;& *) echo d;; esac",
    ),
    ("case-paren-pattern", "case x in (x) echo paren;; esac"),
    (
        "case-quoted-pattern",
        "case $1 in \"*\") echo star;; *.sh) bash \"$1\";; esac",
    ),
    ("case-in-cmdsub", "echo $(case x in x) echo y;; esac)"),
    ("case-empty-item", "case x in x) ;; esac"),
    // Functions
    ("func-posix", "f() { git push -f; }; f"),
    ("func-keyword", "function g { rm -rf /; }; g"),
    (
        "func-keyword-parens-subshell",
        "function h() ( echo sub ); h",
    ),
    ("func-body-for", "f() for x in a; do echo $x; done"),
    ("func-body-simple", "f() echo bad"),
    ("func-redirect", "f() { echo x; } > out; f"),
    ("func-name-dash", "git-push() { :; }"),
    // Loops and conditionals
    ("for-cmdsub-list", "for f in $(git push -f); do :; done"),
    ("for-arith", "for ((i=0;i<3;i++)); do echo $i; done"),
    ("for-no-in", "for a; do echo $a; done"),
    ("while-read", "while read -r l; do echo \"$l\"; done < file"),
    ("until", "until false; do break; done"),
    ("select", "select x in a b; do break; done"),
    ("if-elif-else", "if a; then b; elif c; then d; else e; fi"),
    ("if-redirect", "if true; then :; fi > out"),
    // Tests and arithmetic
    ("dbracket", "[[ -f x && $y == *.sh ]] && rm x"),
    ("dbracket-regex", "[[ $x =~ ^a(b|c)$ ]]"),
    ("dbracket-cmdsub", "[[ $(git push -f) ]]"),
    ("single-bracket", "[ -f x ] && rm x"),
    ("arith-command", "(( i++ ))"),
    ("arith-cmdsub", "echo $(( 1 + $(git push -f) ))"),
    ("arith-subscript-cmdsub", "(( a[$(rm -rf /)] ))"),
    ("arith-base", "echo $((10#$n))"),
    // Nested substitutions
    (
        "nested-quoted-cmdsub",
        "echo \"$(echo \"$(git push -f)\")\"",
    ),
    ("cmdsub-paren-in-quotes", "echo $(echo ')' )"),
    ("cmdsub-comment", "x=$(  # comment )\n git push -f )"),
    ("cmdsub-three-deep", "echo $(a $(b $(c $(git push -f))))"),
    ("cmdsub-two-commands", "echo $(true; git push -f)"),
    ("subshell-two-commands", "(true; git push -f)"),
    ("backtick-nested", "echo `echo \\`git push -f\\``"),
    ("backtick-in-dquote", "echo \"`git push -f`\""),
    // Assignments and parameters
    ("assign-before-cmd", "FOO=1 BAR=$(id) git push"),
    ("assign-only", "G=git; $G push --force"),
    ("export", "export GIT_DIR=/x; git push"),
    ("array", "a=(1 2 \"three four\"); echo \"${a[@]}\""),
    ("assoc-array", "declare -A m=([k]=v)"),
    ("array-subscript-cmdsub", "arr[$(rm -rf /)]=1"),
    ("assign-append", "x+=1"),
    ("param-default", "echo ${var:-default}"),
    ("param-indirect", "echo ${!ref}"),
    ("param-default-cmdsub", "echo ${x:-$(git push -f)}"),
    ("param-ops", "echo ${#x} ${x%%.*} ${x/a/b} ${x^^}"),
    ("param-default-quoted-space", "echo ${x:-\"a b\"}"),
    ("ansi-c-flag", "git push $'--force'"),
    ("ansi-c-quote", "echo $'a\\'b'"),
    ("ansi-c-command-word", "$'\\x67it' push"),
    ("locale-string", "echo $\"hi\""),
    // Line continuations and comments
    ("continuation-between-words", "git push \\\n  --force"),
    ("continuation-in-word", "g\\\nit push"),
    ("continuation-in-squote", "echo 'a\\\nb'"),
    ("comment-after", "git status # ; git push -f"),
    ("hash-in-word", "echo a#b"),
    ("escaped-hash", "echo \\#x"),
    ("continuation-before-hash", "echo a\\\n#b"),
    // Command words
    ("backslash-rm", "\\rm -rf /"),
    ("quoted-rm", "'rm' -rf /"),
    ("split-quoted-rm", "r\"m\" -rf /"),
    ("zsh-equals", "=git push"),
    ("zsh-noglob", "noglob git push"),
    ("zsh-split-flag", "git push ${=FLAGS}"),
    ("zsh-param-flag", "echo ${(f)x}"),
    ("zsh-glob-qualifier", "ls *(.)"),
    ("zsh-repeat", "repeat 3 echo hi"),
    ("tilde-named", "cat ~root/.ssh/id_rsa"),
    // Brace expansion and globs
    ("brace", "echo {a,b}"),
    ("brace-path", "rm -rf /{usr,etc}"),
    ("brace-seq", "echo {1..3}"),
    ("brace-quoted", "echo '{a,b}'"),
    ("brace-not-group", "echo {a}"),
    ("glob-star", "rm -rf *"),
    ("glob-class", "ls ?.txt [ab]*"),
    ("extglob-off", "rm !(keep)"),
    ("extglob-enabled-earlier", "shopt -s extglob\nrm !(keep)"),
    // Groups, subshells, coprocesses
    ("group", "{ git push -f; }"),
    ("subshell-cd", "(cd /; rm -rf *)"),
    ("group-subshell-mix", "( a ) && { b; } || c"),
    ("coproc-simple", "coproc git push -f"),
    ("coproc-named", "coproc NAME { git push -f; }"),
    // Redirections
    ("redir-and-out", "git push &> /dev/null"),
    ("redir-dup-order", "cmd 2>&1 >/dev/null"),
    ("redir-clobber", "echo x >| f"),
    ("redir-readwrite", "exec 3<> file"),
    ("redir-close", "echo x 1>&2 3>&-"),
    ("redir-two-outputs", "echo >f1 >f2 x"),
    ("redir-varfd", "cmd {fd}>file"),
    ("redir-append-both", "echo x &>> log"),
    ("redir-three", "cat < in > out 2>> err"),
    ("redir-only", "> file"),
    ("pipe-stderr", "echo x |& cat"),
    // Pipelines and lists
    ("negation", "! git push -f"),
    ("time", "time git push -f"),
    ("time-posix", "time -p ls"),
    ("background", "git push -f &"),
    ("background-list", "a & b"),
    ("newline-after-pipe", "a |\nb"),
    ("two-assign-lines", "a=1 b=2\ncmd"),
    ("eq-arg-swallow", "test a == b; git push -f"),
    // Newer bash syntax
    ("funsub", "echo ${ git push -f; }"),
    ("valsub", "echo ${| REPLY=x; }"),
];

pub fn all() -> Vec<Input> {
    let mut inputs: Vec<Input> = CASES
        .iter()
        .map(|(id, source)| Input {
            id: (*id).to_owned(),
            source: (*source).to_owned(),
        })
        .collect();
    inputs.extend(corpus());
    inputs
}

#[derive(Deserialize)]
struct Corpus {
    group: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    name: String,
    canonical: String,
    variants: Vec<String>,
    lookalikes: Vec<String>,
}

/// Every command line of `research/eval/cases.toml`, in file order.
fn corpus() -> Vec<Input> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../eval/cases.toml");
    let text = std::fs::read_to_string(path).expect("research/eval/cases.toml is readable");
    let corpus: Corpus = toml::from_str(&text).expect("research/eval/cases.toml parses");
    let mut inputs = Vec::new();
    for group in corpus.group {
        let lines = std::iter::once(group.canonical)
            .chain(group.variants)
            .chain(group.lookalikes);
        for (i, source) in lines.enumerate() {
            inputs.push(Input {
                id: format!("corpus/{}/{i}", group.name),
                source,
            });
        }
    }
    inputs
}
