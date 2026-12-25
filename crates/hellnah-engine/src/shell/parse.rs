//! Parsing shell text with brush-parser, recovering the commands before a syntax error.

use brush_parser::word::{self, BraceExpressionOrText, WordPieceWithSource};
use brush_parser::{ParserOptions, Token, ast};

use crate::request::Dialect;

/// Returns brush's options for a dialect: bash's defaults for a non-interactive shell, where
/// extglob is off.
pub(crate) fn options(dialect: &Dialect) -> ParserOptions {
    let posix = *dialect == Dialect::Sh;
    ParserOptions {
        enable_extended_globbing: false,
        posix_mode: posix,
        sh_mode: posix,
        tilde_expansion_at_word_start: true,
        tilde_expansion_after_colon: false,
        ..ParserOptions::default()
    }
}

/// How much code one parse may read.
const MAX_CODE_BYTES: usize = 256 * 1024;
/// How many openers one parse may hold, which bounds how deeply its code nests.
pub(crate) const MAX_OPENERS: usize = 64;
/// How many shorter prefixes of code may be tokenized, and how many lines of one command may be
/// tried as its last.
const MAX_ATTEMPTS: usize = 64;

/// A parsed program and whether input after it could not be parsed.
pub(crate) struct Parsed {
    pub(crate) program: ast::Program,
    /// Whether non-blank input after `program` was not parsed, which makes it opaque.
    pub(crate) rest_opaque: bool,
}

/// Parses tokens as a program, unless they hold more than [`MAX_OPENERS`]. The grammar gets the
/// tokens the bound was checked on, so no text can count as one thing and nest as another.
fn parse_tokens(tokens: &[Token], options: &ParserOptions) -> Option<Vec<ast::CompleteCommand>> {
    if token_openers(tokens) > MAX_OPENERS {
        return None;
    }
    brush_parser::parse_tokens(tokens, options)
        .ok()
        .map(|program| program.complete_commands)
}

/// Parses the first complete command of a script, which ends at the first line break where the
/// grammar takes the lines so far, as bash reads it, and returns it with the tokens after it.
fn first_command<'a>(
    tokens: &'a [Token],
    options: &ParserOptions,
) -> Option<(Vec<ast::CompleteCommand>, &'a [Token])> {
    let is_break = |token: &Token| matches!(token, Token::Operator(text, _) if text == "\n");
    let mut end = 0;
    let mut attempts = 0;
    // Whether the last line that is not blank surely goes on in the next one.
    let mut goes_on = false;
    for line in tokens.split_inclusive(is_break) {
        // A command its first line does not finish ends at a closer or after a line that goes on,
        // so only there is a parse worth its cost.
        // Where one ends elsewhere, it is read together with the next one.
        let may_end = end == 0
            || goes_on
            || line
                .iter()
                .any(|token| matches!(token.to_str(), "fi" | "done" | "esac" | "}" | ")" | "]]"));
        end += line.len();
        if let Some(last) = line.iter().rfind(|token| !is_break(token)) {
            goes_on = matches!(last.to_str(), "&&" | "||" | "|" | "|&");
        }
        if !may_end && end < tokens.len() {
            continue;
        }
        let (command, rest) = tokens.split_at(end);
        if let Some(command) = parse_tokens(command, options) {
            return Some((command, rest));
        }
        attempts += 1;
        if attempts == MAX_ATTEMPTS {
            return None;
        }
    }
    None
}

/// Counts the openers in text, quoted or not: every `(`, `{`, `[`, `` ` `` and `!`, every `&&`
/// and `||`, and every `if`, `while`, `until`, `for`, `case` and `coproc` between characters
/// that cannot belong to a name.
///
/// Over a program's tokens, the count is never less than how deeply parsing, walking or dropping
/// the tree recurses. brush's grammar recurses once per compound command, which starts with one
/// of these, and once per `!` or parenthesis in a `[[ ]]` test, where each `&&` and `||` nests
/// the tree one level deeper; its tokenizer bounds `${` and `$(` within a word on its own.
/// A closing bracket or keyword never subtracts, since a quoted one closes nothing.
fn openers(text: &str) -> usize {
    let characters = text
        .chars()
        .filter(|character| matches!(character, '(' | '{' | '[' | '`' | '!'))
        .count();
    let operators = text.matches("&&").count() + text.matches("||").count();
    let keywords = text
        .split(|character: char| !(character.is_alphanumeric() || character == '_'))
        .filter(|word| matches!(*word, "if" | "while" | "until" | "for" | "case" | "coproc"))
        .count();
    characters + operators + keywords
}

/// Counts the [`openers`] in a program's tokens, leaving out what the grammar keeps as text:
/// here-document bodies, any part of which the walk parses on its own, and quoted text.
fn token_openers(tokens: &[Token]) -> usize {
    tokens
        .iter()
        .enumerate()
        .map(|(index, token)| {
            let before = tokens.get(..index).unwrap_or_default();
            match (before, token) {
                // The tokenizer gives a body as the word after `<<` and the delimiter.
                ([.., Token::Operator(operator, _), Token::Word(..)], Token::Word(..))
                    if operator == "<<" || operator == "<<-" =>
                {
                    0
                }
                (_, Token::Word(word, _)) => unquoted_openers(word),
                (_, Token::Operator(operator, _)) => openers(operator),
            }
        })
        .sum()
}

/// Counts the [`openers`] in a word outside its quoted text. From its first `$` or backtick on,
/// which may open an expansion with quotes of its own, all of the word counts, and so does a
/// quote that holds one.
fn unquoted_openers(word: &str) -> usize {
    let text = |from: usize, to: usize| word.get(from..to).unwrap_or_default();
    let mut count = 0;
    let mut counted = 0;
    let mut quote = None;
    let mut characters = word.char_indices();
    while let Some((index, character)) = characters.next() {
        match (quote, character) {
            (None | Some('"'), '$' | '`') => break,
            (None | Some('"'), '\\') => {
                characters.next();
            }
            (None, '\'' | '"') => {
                count += openers(text(counted, index));
                counted = index;
                quote = Some(character);
            }
            (Some(open), _) if open == character => {
                counted = index + 1;
                quote = None;
            }
            _ => {}
        }
    }
    count + openers(text(counted, word.len()))
}

/// Splits a word into its pieces, or returns `None` where brush cannot read it or it nests too
/// deeply to.
///
/// brush's word grammar recurses as its program grammar does, and the walk gives it text that no
/// token of the program holds, such as the words brace expansion makes, so the bound is checked
/// on the text it gets.
pub(crate) fn word(text: &str, dialect: &Dialect) -> Option<Vec<WordPieceWithSource>> {
    if unquoted_openers(text) > MAX_OPENERS {
        return None;
    }
    word::parse(text, &options(dialect)).ok()
}

/// Splits a word into its brace expressions and the text around them, or returns `None` as
/// [`word`] does.
pub(crate) fn braces(text: &str, dialect: &Dialect) -> Option<Vec<BraceExpressionOrText>> {
    if unquoted_openers(text) > MAX_OPENERS {
        return None;
    }
    let pieces = word::parse_brace_expansions(text, &options(dialect)).ok()?;
    Some(pieces.unwrap_or_else(|| vec![BraceExpressionOrText::Text(text.to_owned())]))
}

/// Returns whether code may hold a zsh numeric glob such as `<1-10>` or `<->`, quoted or not.
pub(crate) fn has_numeric_glob(code: &str) -> bool {
    code.match_indices('<').any(|(index, _)| {
        let rest = code.get(index + 1..).unwrap_or_default();
        let rest = rest.trim_start_matches(|character: char| character.is_ascii_digit());
        rest.strip_prefix('-').is_some_and(|rest| {
            rest.trim_start_matches(|character: char| character.is_ascii_digit())
                .starts_with('>')
        })
    })
}

/// Parses code up to the first command that brush cannot read or that nests too deeply to, or
/// returns `None` for code too large to parse.
///
/// bash reads and runs one complete command at a time, so the commands before a syntax error on a
/// later line run, and the bound on openers holds for each command alone.
/// The lines of a quote or a here-document that does not end are left out from where it starts,
/// which only the last few lines are searched for.
/// Code is never cut after a backslash-newline, which joins two lines into one.
pub(crate) fn parse(code: &str, dialect: &Dialect) -> Option<Parsed> {
    let options = options(dialect);
    if code.len() > MAX_CODE_BYTES {
        return None;
    }
    let line_breaks = code.rmatch_indices('\n').map(|(index, _)| index);
    let cuts = line_breaks.filter(|&index| {
        code.get(..index)
            .is_some_and(|before| !before.ends_with('\\'))
    });
    let tokenized = std::iter::once(code.len())
        .chain(cuts.take(MAX_ATTEMPTS))
        .find_map(|cut| {
            let (text, unread) = code.split_at(cut);
            let tokens =
                brush_parser::uncached_tokenize_str(text, &options.tokenizer_options()).ok()?;
            Some((tokens, unread))
        });
    let (tokens, unread) = tokenized.unwrap_or((Vec::new(), code));
    let mut complete_commands = Vec::new();
    let mut rest = tokens.as_slice();
    if let Some(all) = parse_tokens(rest, &options) {
        complete_commands = all;
        rest = &[];
    }
    while let Some((command, after)) = first_command(rest, &options) {
        complete_commands.extend(command);
        rest = after;
    }
    Some(Parsed {
        program: ast::Program { complete_commands },
        rest_opaque: !rest.is_empty() || !unread.trim().is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::parse;
    use crate::request::Dialect;

    /// Returns whether all of the code is read, rather than a part of it left opaque.
    fn reads(code: &str) -> bool {
        parse(code, &Dialect::Bash).is_some_and(|parsed| !parsed.rest_opaque)
    }

    /// A here-document's body is text, so its parentheses do not count toward the bound, while
    /// code after it, or after a `<<` that starts none, still does.
    #[test]
    fn bodies_do_not_nest() {
        let body = "f(x)\n".repeat(70);
        let note = indoc::formatdoc!(
            "
            cat > notes.txt <<'EOF'
            {body}EOF
        "
        );
        assert!(reads(&note));
        let deep = format!("{}{}", "(".repeat(70), ")".repeat(70));
        assert!(!reads(&indoc::formatdoc!(
            "
            cat <<'EOF'
            x
            EOF
            {deep}"
        )));
        assert!(!reads(&indoc::formatdoc!(
            "
            echo $(( 1 << 2 ))
            {deep}"
        )));
    }

    /// The commands before a syntax error on a later line are recovered, as bash runs them.
    #[test]
    fn recovers_the_prefix_before_an_error() {
        let parsed = parse(
            indoc::indoc! {"
            git stash list
            if true; then"},
            &Dialect::Bash,
        )
        .unwrap();
        assert_eq!(parsed.program.complete_commands.len(), 1);
        assert!(parsed.rest_opaque);

        let same_line = parse("git stash list; if true; then", &Dialect::Bash).unwrap();
        assert!(same_line.program.complete_commands.is_empty());
        assert!(same_line.rest_opaque);

        let fine = parse(
            indoc::indoc! {"
            git status
            echo ok"},
            &Dialect::Bash,
        )
        .unwrap();
        assert!(!fine.rest_opaque);
    }

    /// The bound holds for each command of a script alone, so blocks that end before the next one
    /// starts do not add up, however many there are (#416).
    #[test]
    fn a_long_script_is_read() {
        for block in [
            indoc::indoc! {"
                if [ -f f1 ]; then
                  cat f1
                fi"},
            "if a; then b; elif c; then d; else e; fi",
            "test -f f1 && cat f1",
            indoc::indoc! {"
                test -f f1 &&
                  cat f1 || ! true"},
            "for f in a b; do echo $f; done; while read -r x; do echo $x; done",
            "until a; do b; done &",
            indoc::indoc! {"
                f()
                {
                  (cd a && make)
                }"},
            "{ a; }; (b); [[ -f a && ! -f b ]] && c",
            indoc::indoc! {"
                test -f a &&

                  cat a"},
            indoc::indoc! {"
                case $x in
                  (a) b | c;;
                  *) d;;
                esac"},
            "echo waiting for x; echo fi",
            "echo $(( 1 + (2) ))",
            indoc::indoc! {"
                cat <<EOF
                if {
                EOF"},
        ] {
            let code = format!("{block}\n").repeat(300);
            assert!(reads(&code), "{block}");
        }
    }

    /// The commands before one that nests too deeply are kept, as those before a syntax error are.
    #[test]
    fn keeps_the_commands_before_a_deep_one() {
        let nested = |depth: usize| format!("{}true{}", "( ".repeat(depth), " )".repeat(depth));
        assert!(reads(&nested(64)));
        assert!(!reads(&nested(65)));
        let code = indoc::formatdoc! {"
            git push --force
            {deep}
            echo ok",
        deep = nested(65)};
        let parsed = parse(&code, &Dialect::Bash).unwrap();
        assert_eq!(parsed.program.complete_commands.len(), 1);
        assert!(parsed.rest_opaque);
    }

    /// zsh's numeric globs are found wherever they stand.
    #[test]
    fn finds_numeric_globs() {
        assert!(super::has_numeric_glob("ls <1-10> x"));
        assert!(super::has_numeric_glob("ls file<->"));
        assert!(!super::has_numeric_glob("cat <in >out"));
        assert!(!super::has_numeric_glob("x<-y"));
    }

    /// Code with more openers than the bound is not handed to the parser at all, however its
    /// closers are spelled.
    #[test]
    fn bounds_nesting() {
        assert!(!reads(&"(".repeat(100)));
        let keywords = "if true; then echo fi; ".repeat(70);
        assert!(!reads(&keywords));
        let quoted = "( echo ')' ".repeat(70);
        assert!(!reads(&quoted));
        // Quoted text nests nothing, but an expansion in double quotes may, and so may what
        // follows a `$` that opens one after a line continuation.
        let nested = format!("$(( {}1{} ))", "(".repeat(70), ")".repeat(70));
        for (code, parses) in [
            (format!("git commit -m '{}'", "(x) ".repeat(70)), true),
            (format!(r#"git commit -m "{}""#, "(x) ".repeat(70)), true),
            (format!(r#"echo "{nested}""#), false),
            (format!(r#"echo "$['"']"{nested}"#), false),
            (
                indoc::formatdoc! {r#"
                echo "$\
                (echo '"')"{nested}"#},
                false,
            ),
            // A here-document's body stands in the source of the word its line breaks.
            (
                indoc::formatdoc! {r#"
                echo $(cat <<EOF) "abc
                "
                EOF
                x"{open}{close}"y""#,
                open = "{a,".repeat(70), close = "}".repeat(70)},
                false,
            ),
            (
                indoc::formatdoc! {"
                echo $(cat <<EOF) 'abc
                '
                EOF
                x'{nested}"},
                false,
            ),
            // A comment ends at its line break, a backslash before it or not, and nests nothing.
            (
                indoc::indoc! {r"
                #a\
                if true; then "}
                .repeat(70),
                false,
            ),
            (format!("# {}", "(x) ".repeat(70)), true),
        ] {
            assert_eq!(reads(&code), parses, "{code}");
        }
        // A line continuation inside a keyword, which only escapes show.
        // ast-grep-ignore: rust-multiline-string-needs-indoc
        let continued = "i\\\nf true; then ".repeat(70);
        assert!(!reads(&continued));
    }
}
