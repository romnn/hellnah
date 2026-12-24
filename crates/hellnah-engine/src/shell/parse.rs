//! Parsing shell text with brush-parser, recovering the commands before a syntax error.

use brush_parser::{Parser, ParserOptions, Token, ast};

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
/// How many shorter prefixes the recovery from a syntax error may parse.
const MAX_REPARSES: usize = 32;

/// A parsed program and whether input after it could not be parsed.
pub(crate) struct Parsed {
    pub(crate) program: ast::Program,
    /// Whether non-blank input after `program` failed to parse, which makes it opaque.
    pub(crate) rest_opaque: bool,
}

fn parse_text(text: &str, options: &ParserOptions) -> Option<ast::Program> {
    Parser::new(text.as_bytes(), options).parse_program().ok()
}

/// Counts the openers in code, quoted or not: every `(`, `{`, `[`, `` ` `` and `!`, every `&&`
/// and `||`, and every `if`, `while`, `until`, `for`, `case` and `coproc` between characters
/// that cannot belong to a name.
///
/// The count is never less than how deeply parsing, walking or dropping the tree recurses.
/// brush's parser recurses once per compound command, which starts with one of these, and
/// once per `!` or parenthesis in a `[[ ]]` test, where each `&&` and `||` nests the tree one
/// level deeper; its tokenizer bounds `${` and `$(` within a word on its own.
/// A closing bracket or keyword never subtracts, since a quoted one closes nothing, and every
/// backslash-newline is removed first, as brush joins one outside quotes, so no text can hide
/// an opener from the count.
pub(crate) fn openers(code: &str) -> usize {
    let code = code.replace("\\\n", "");
    let characters = code
        .chars()
        .filter(|character| matches!(character, '(' | '{' | '[' | '`' | '!'))
        .count();
    let operators = code.matches("&&").count() + code.matches("||").count();
    let keywords = code
        .split(|character: char| !(character.is_alphanumeric() || character == '_'))
        .filter(|word| matches!(*word, "if" | "while" | "until" | "for" | "case" | "coproc"))
        .count();
    characters + operators + keywords
}

/// Returns the [`openers`] in code outside its here-document bodies and the quoted parts of its
/// words, which the parser keeps as text, as brush's tokenizer finds them, or in all of it when
/// the tokenizer rejects it.
///
/// Only code over the bound is tokenized; the walk checks again any part of a body it parses.
fn structural_openers(code: &str, options: &ParserOptions) -> usize {
    let all = openers(code);
    if all <= MAX_OPENERS {
        return all;
    }
    let Ok(tokens) = brush_parser::tokenize_str_with_options(code, &options.tokenizer_options())
    else {
        return all;
    };
    // The tokenizer gives a body as the word after `<<` and the delimiter.
    let mut texts: Vec<(usize, usize)> = tokens
        .windows(3)
        .filter_map(|window| match window {
            [
                Token::Operator(operator, _),
                Token::Word(..),
                Token::Word(_, body),
            ] if operator == "<<" || operator == "<<-" => {
                Some((body.start.byte_offset, body.end.byte_offset))
            }
            _ => None,
        })
        .collect();
    for token in &tokens {
        if let Token::Word(_, span) = token {
            let (start, end) = (span.start.byte_offset, span.end.byte_offset);
            let Some(word) = code.get(start..end) else {
                return all;
            };
            texts.extend(
                quoted(word)
                    .into_iter()
                    .map(|(from, to)| (start + from, start + to)),
            );
        }
    }
    texts.sort_unstable();
    let mut outside = String::new();
    let mut from = 0;
    for (start, end) in texts {
        if start > from {
            let Some(text) = code.get(from..start) else {
                return all;
            };
            outside.push_str(text);
        }
        from = end.max(from);
    }
    outside.push_str(code.get(from..).unwrap_or_default());
    openers(&outside)
}

/// Returns the byte ranges of a word's quoted parts, quotes included, which the shell reads as
/// text. It reads the word only up to its first `$` or backtick, before which brush's tokenizer
/// and the shell agree on every quote, so that the rest of the word counts.
fn quoted(word: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut characters = word.char_indices();
    while let Some((index, character)) = characters.next() {
        match character {
            '$' | '`' => break,
            '\\' => {
                characters.next();
            }
            '\'' => {
                let end = characters
                    .find(|&(_, next)| next == '\'')
                    .map_or(word.len(), |(end, _)| end + 1);
                ranges.push((index, end));
            }
            '"' => loop {
                match characters.next() {
                    Some((_, '\\')) => {
                        characters.next();
                    }
                    Some((end, '"')) => {
                        ranges.push((index, end + 1));
                        break;
                    }
                    Some((_, '$' | '`')) | None => return ranges,
                    Some(_) => {}
                }
            },
            _ => {}
        }
    }
    ranges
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

/// Parses code, or the longest prefix ending at a line break that parses, or returns `None`
/// for code too large or with too many [`openers`] to parse within bounds.
///
/// bash reads and runs one complete command at a time, so the commands before a syntax error
/// on a later line run.
/// A prefix never ends after a backslash-newline, which joins two lines into one.
/// Recovery tries only the longest few prefixes, and treats the rest as opaque.
pub(crate) fn parse(code: &str, dialect: &Dialect) -> Option<Parsed> {
    let options = options(dialect);
    if code.len() > MAX_CODE_BYTES || structural_openers(code, &options) > MAX_OPENERS {
        return None;
    }
    if let Some(program) = parse_text(code, &options) {
        return Some(Parsed {
            program,
            rest_opaque: false,
        });
    }
    let cuts: Vec<usize> = code
        .char_indices()
        .filter(|&(index, character)| {
            character == '\n'
                && !code
                    .get(..index)
                    .is_some_and(|before| before.ends_with('\\'))
        })
        .map(|(index, _)| index)
        .collect();
    for &cut in cuts.iter().rev().take(MAX_REPARSES) {
        let (prefix, rest) = code.split_at(cut);
        if let Some(program) = parse_text(prefix, &options) {
            return Some(Parsed {
                program,
                rest_opaque: !rest.trim().is_empty(),
            });
        }
    }
    Some(Parsed {
        program: ast::Program {
            complete_commands: Vec::new(),
        },
        rest_opaque: !code.trim().is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::parse;
    use crate::request::Dialect;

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
        assert!(parse(&note, &Dialect::Bash).is_some());
        let deep = format!("{}{}", "(".repeat(70), ")".repeat(70));
        assert!(
            parse(
                &indoc::formatdoc!(
                    "
            cat <<'EOF'
            x
            EOF
            {deep}"
                ),
                &Dialect::Bash
            )
            .is_none()
        );
        assert!(
            parse(
                &indoc::formatdoc!(
                    "
            echo $(( 1 << 2 ))
            {deep}"
                ),
                &Dialect::Bash
            )
            .is_none()
        );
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
        assert!(parse(&"(".repeat(100), &Dialect::Bash).is_none());
        let keywords = "if true; then echo fi; ".repeat(70);
        assert!(parse(&keywords, &Dialect::Bash).is_none());
        let quoted = "( echo ')' ".repeat(70);
        assert!(parse(&quoted, &Dialect::Bash).is_none());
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
        ] {
            assert_eq!(parse(&code, &Dialect::Bash).is_some(), parses, "{code}");
        }
        // A line continuation inside a keyword, which only escapes show.
        // ast-grep-ignore: rust-multiline-string-needs-indoc
        let continued = "i\\\nf true; then ".repeat(70);
        assert!(parse(&continued, &Dialect::Bash).is_none());
    }
}
