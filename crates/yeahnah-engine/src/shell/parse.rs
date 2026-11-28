//! Parsing shell text with brush-parser, recovering the commands before a syntax error.

use brush_parser::{Parser, ParserOptions, ast};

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
    if code.len() > MAX_CODE_BYTES || openers(code) > MAX_OPENERS {
        return None;
    }
    let options = options(dialect);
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

    /// The commands before a syntax error on a later line are recovered, as bash runs them.
    #[test]
    fn recovers_the_prefix_before_an_error() {
        let parsed = parse("git stash list\nif true; then", &Dialect::Bash).unwrap();
        assert_eq!(parsed.program.complete_commands.len(), 1);
        assert!(parsed.rest_opaque);

        let same_line = parse("git stash list; if true; then", &Dialect::Bash).unwrap();
        assert!(same_line.program.complete_commands.is_empty());
        assert!(same_line.rest_opaque);

        let fine = parse("git status\necho ok", &Dialect::Bash).unwrap();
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
        let continued = "i\\\nf true; then ".repeat(70);
        assert!(parse(&continued, &Dialect::Bash).is_none());
    }
}
