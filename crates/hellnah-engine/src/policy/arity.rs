//! The policy's `[options]` table: how many words each option of a program without a model
//! takes, so a rule's words can be matched past an option before them.
//!
//! A table entry names a command prefix, such as `docker compose`, and maps each option spelling
//! at that prefix to `0`, a switch, or `1`, an option that takes the next word as its value,
//! even one that starts with a dash. A long option of arity `1` may also carry its value in the
//! same word, as `--file=x.yaml`.
//!
//! A listing says the option takes that many words and does not change which command runs, so
//! only a program without a model can be listed; a model reads its own argv.
//!
//! An argv is read once, front to back: an option is looked up at the prefix of command words
//! read so far, and any other literal word is the next command word. The reading stops at an
//! option the table does not list at that prefix, at `-` and `--`, which many programs read as
//! the end of options, and at a word whose text is unknown; what follows is unread. A listed long
//! option whose attached value is unknown text, as in `--file="$f"`, is one word, so the reading
//! goes past it.

use std::collections::BTreeMap;

use crate::execution::{Arg, Content};
use crate::models::options::{self, Given, Occurrence};
use crate::truth::Truth;

/// Option arities by command prefix, as the policy's `[options]` table gives them.
#[derive(Clone, Debug, Default)]
pub(crate) struct Arities {
    /// Each prefix's words, then each option spelling's arity.
    by_prefix: BTreeMap<Vec<String>, BTreeMap<String, u8>>,
}

/// An argv as the table reads it.
struct Reading<'a> {
    /// The command words, in order.
    words: Vec<&'a str>,
    /// Each listed option it gives: its name in the table, the word that gave it, which holds
    /// an attached value of known text, and the value, if it takes one.
    given: Vec<(&'a str, &'a str, Option<Arg>)>,
    /// The arguments from the first one the table could not read, empty when it read them all.
    rest: &'a [Arg],
}

impl Arities {
    /// Adds a prefix's options, returning false when the prefix is already there.
    pub(crate) fn insert(&mut self, prefix: Vec<String>, options: BTreeMap<String, u8>) -> bool {
        self.by_prefix.insert(prefix, options).is_none()
    }

    /// Returns whether `args` of `program` start with `wanted` command words.
    ///
    /// It is unknown when the reading stops before establishing them and the missing words
    /// still occur in order in what is left unread, or something there is unreadable; when
    /// they cannot occur there, it is no.
    pub(crate) fn words(&self, program: &str, args: &[Arg], wanted: &[String]) -> Truth {
        let reading = self.read(program, args);
        if reading
            .words
            .iter()
            .zip(wanted)
            .any(|(word, wanted)| word != wanted)
        {
            return Truth::No;
        }
        let Some(missing) = wanted
            .get(reading.words.len()..)
            .filter(|rest| !rest.is_empty())
        else {
            return Truth::Yes;
        };
        let mut missing = missing.iter().peekable();
        for arg in reading.rest {
            match arg {
                Arg::Literal(text) => {
                    if missing.peek().is_some_and(|word| *word == text) {
                        missing.next();
                    }
                }
                // A process substitution is a path such as `/dev/fd/63`, which may be a word.
                Arg::Pipe(_) | Arg::Unknown { .. } | Arg::Below { .. } => return Truth::Unknown,
            }
        }
        if missing.peek().is_none() {
            Truth::Unknown
        } else {
            Truth::No
        }
    }

    /// Returns whether `args` of `program` give one of `spellings`, or `None` when the table
    /// lists no option of the program.
    ///
    /// A listed option the reading met gives it and a value an option took never does. In the
    /// unread rest, a word that may give one makes it unknown, since an unlisted option before it
    /// may take it as a value.
    pub(crate) fn option<S: AsRef<str>>(
        &self,
        program: &str,
        args: &[Arg],
        spellings: &[S],
    ) -> Option<Truth> {
        if !self.lists(program) {
            return None;
        }
        let reading = self.read(program, args);
        // A spelling `--name=value` gives the option with that value, however it was written.
        let met = Truth::any(reading.given.iter().flat_map(|(name, word, value)| {
            spellings.iter().map(move |spelling| {
                let spelling = spelling.as_ref();
                if [*name, *word].contains(&spelling) {
                    return Truth::Yes;
                }
                match (spelling.split_once('='), value) {
                    (Some((option, wanted)), Some(value))
                        if option.starts_with("--") && option == *name =>
                    {
                        options::is_value(value, wanted)
                    }
                    _ => Truth::No,
                }
            })
        }));
        let unread = reading
            .rest
            .iter()
            .any(|arg| options::word_gives(arg, spellings) != Truth::No);
        Some(if unread { met.or(Truth::Unknown) } else { met })
    }

    /// Returns the listed options `args` of `program` give, as `value()` and `flags` read them,
    /// or `None` when a word the table cannot read may give another.
    pub(crate) fn occurrences(&self, program: &str, args: &[Arg]) -> Option<Vec<Occurrence>> {
        let reading = self.read(program, args);
        if !reading.rest.is_empty() {
            return None;
        }
        let occurrences = reading
            .given
            .into_iter()
            .map(|(name, word, value)| Occurrence {
                name: name.to_owned(),
                key: name.to_owned(),
                spellings: vec![name.to_owned(), word.to_owned()],
                given: match value {
                    None => Given::Switch,
                    Some(Arg::Literal(text)) => Given::Text(text),
                    Some(Arg::Unknown { prefix, .. }) => Given::Unknown(prefix),
                    Some(Arg::Below { .. } | Arg::Pipe(_)) => Given::Unknown(String::new()),
                },
                leading: false,
            })
            .collect();
        Some(occurrences)
    }

    /// Returns whether the table lists options at some prefix of `program`.
    pub(crate) fn lists(&self, program: &str) -> bool {
        self.by_prefix
            .keys()
            .any(|prefix| prefix.first().is_some_and(|first| first == program))
    }

    /// Returns the arity of `option` at a prefix.
    fn arity(&self, prefix: &[String], option: &str) -> Option<u8> {
        self.by_prefix.get(prefix)?.get(option).copied()
    }

    /// Reads `args` of `program` as far as the table allows.
    fn read<'a>(&self, program: &str, args: &'a [Arg]) -> Reading<'a> {
        let mut reading = Reading {
            words: Vec::new(),
            given: Vec::new(),
            rest: &[],
        };
        let mut index = 0;
        while let Some(arg) = args.get(index) {
            let stop = |reading: Reading<'a>, at: usize| Reading {
                rest: args.get(at..).unwrap_or_default(),
                ..reading
            };
            let (text, known) = match arg {
                Arg::Literal(text) => (text.as_str(), true),
                Arg::Unknown {
                    prefix,
                    one_word: true,
                    ..
                } if prefix.starts_with("--") && prefix.contains('=') => (prefix.as_str(), false),
                Arg::Unknown { .. } | Arg::Below { .. } | Arg::Pipe(_) => {
                    return stop(reading, index);
                }
            };
            if text == "--" || text == "-" {
                return stop(reading, index);
            }
            if !text.starts_with('-') {
                reading.words.push(text);
                index += 1;
                continue;
            }
            let prefix: Vec<String> = std::iter::once(program)
                .chain(reading.words.iter().copied())
                .map(str::to_owned)
                .collect();
            if let Some((name, value)) = text.split_once('=')
                && self.arity(&prefix, name) == Some(1)
            {
                let (word, value) = if known {
                    (text, Arg::Literal(value.to_owned()))
                } else {
                    let value = Arg::Unknown {
                        prefix: value.to_owned(),
                        one_word: true,
                        content: Content::Anything,
                    };
                    (name, value)
                };
                reading.given.push((name, word, Some(value)));
                index += 1;
                continue;
            }
            match self.arity(&prefix, text) {
                Some(0) => {
                    reading.given.push((text, text, None));
                    index += 1;
                }
                // A value whose text is unknown may be no word or several, unless it is one. With
                // a word surely there, one that starts with known text or one after it, the option
                // has a value, but where the next word starts is unread.
                Some(_) => match args.get(index + 1) {
                    Some(value) if value.is_one_word() => {
                        reading.given.push((text, text, Some(value.clone())));
                        index += 2;
                    }
                    _ if args.iter().skip(index + 1).any(Arg::surely_a_word) => {
                        reading.given.push((text, text, Some(Arg::unknown())));
                        return stop(reading, index + 1);
                    }
                    _ => return stop(reading, index),
                },
                None => return stop(reading, index),
            }
        }
        reading
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::Arities;
    use crate::execution::{Arg, Content};
    use crate::truth::Truth;

    fn arities() -> Arities {
        let mut arities = Arities::default();
        for (prefix, options) in [
            (
                "docker compose",
                &[("-f", 1), ("--file", 1), ("--dry-run", 0)][..],
            ),
            ("codex", &[("-m", 1)][..]),
            ("agentmux", &[("--json", 0)][..]),
        ] {
            let options: BTreeMap<String, u8> = options
                .iter()
                .map(|&(option, arity)| (option.to_owned(), arity))
                .collect();
            arities.insert(prefix.split(' ').map(str::to_owned).collect(), options);
        }
        arities
    }

    fn args(command: &str) -> Vec<Arg> {
        command
            .split(' ')
            .map(|word| {
                if word == "$x" {
                    Arg::unknown()
                } else if word == r#""$y""# {
                    Arg::Unknown {
                        prefix: String::new(),
                        one_word: true,
                        content: Content::Anything,
                    }
                } else {
                    Arg::Literal(word.to_owned())
                }
            })
            .collect()
    }

    fn words(command: &str, wanted: &str) -> Truth {
        let (program, rest) = command.split_once(' ').unwrap_or((command, ""));
        let rest = if rest.is_empty() {
            Vec::new()
        } else {
            args(rest)
        };
        let wanted: Vec<String> = wanted.split(' ').map(str::to_owned).collect();
        arities().words(program, &rest, &wanted)
    }

    /// A listed option is read past, and anything the table cannot read stops the reading.
    #[test]
    fn reads_past_listed_options() {
        assert_eq!(
            words("docker compose -f x.yaml down", "compose down"),
            Truth::Yes
        );
        assert_eq!(
            words("docker compose --file=x.yaml down", "compose down"),
            Truth::Yes
        );
        assert_eq!(words("docker compose -f ps down", "compose ps"), Truth::No);
        assert_eq!(
            words("docker compose -f -x down", "compose down"),
            Truth::Yes
        );
        assert_eq!(words("codex -m model exec x", "exec"), Truth::Yes);
        assert_eq!(words("agentmux --json start x", "start"), Truth::Yes);
        assert_eq!(words("codex --version", "exec"), Truth::No);
        assert_eq!(
            words("docker -H h compose down", "compose down"),
            Truth::Unknown
        );
        assert_eq!(words("docker -H h compose up", "compose down"), Truth::No);
        assert_eq!(words("codex -m $x exec", "exec"), Truth::Unknown);
        assert_eq!(words(r#"codex -m "$y" exec"#, "exec"), Truth::Yes);
        assert_eq!(words("codex -- exec", "exec"), Truth::Unknown);
        assert_eq!(words("docker compose rm -f x", "compose rm"), Truth::Yes);
        assert_eq!(
            words("docker - compose down", "compose down"),
            Truth::Unknown
        );
    }

    /// An option the reading met is given, a value it took is not, and the rest is scanned raw.
    #[test]
    fn options_the_reading_met() {
        let given = |command: &str, option: &str| {
            let (program, rest) = command.split_once(' ').unwrap_or((command, ""));
            arities().option(program, &args(rest), &[option])
        };
        assert_eq!(
            given("docker compose --dry-run down", "--dry-run"),
            Some(Truth::Yes)
        );
        assert_eq!(
            given("docker compose -f --dry-run down", "--dry-run"),
            Some(Truth::No)
        );
        assert_eq!(
            given("docker compose down --dry-run", "--dry-run"),
            Some(Truth::Unknown)
        );
        assert_eq!(
            given("docker compose down -- x", "--dry-run"),
            Some(Truth::No)
        );
        // A value that may be several words leaves the option given and what follows unread,
        // if a word surely follows, and none may leave it without a value.
        assert_eq!(
            given("docker compose --file $x config", "--file"),
            Some(Truth::Yes)
        );
        assert_eq!(
            given("docker compose --file $x", "--file"),
            Some(Truth::Unknown)
        );
        assert_eq!(
            given("docker compose --file $x config", "--file=prod.yml"),
            Some(Truth::Unknown)
        );
        assert_eq!(
            given(
                "docker compose --file team.yml config -- web",
                "--file=prod.yml"
            ),
            Some(Truth::No)
        );
        assert_eq!(
            given(
                "docker compose --env-file dev.env --file=staging.yml config",
                "--file=prod.yml"
            ),
            Some(Truth::No)
        );
        assert_eq!(given("docker compose down x", "--dry-run"), Some(Truth::No));
        assert_eq!(
            given("docker compose --file=p.yaml ps", "--file=p.yaml"),
            Some(Truth::Yes)
        );
        let word = |text: &str| Arg::Literal(text.to_owned());
        let unknown = |prefix: &str| Arg::Unknown {
            prefix: prefix.to_owned(),
            one_word: true,
            content: Content::Anything,
        };
        for args in [
            vec![
                word("compose"),
                word("--file"),
                unknown("team-"),
                word("config"),
            ],
            vec![word("compose"), unknown("--file=team-"), word("config")],
        ] {
            let given = |option: &str| arities().option("docker", &args, &[option]);
            assert_eq!(given("--file=prod.yaml"), Some(Truth::No));
            assert_eq!(given("--file=team-a.yaml"), Some(Truth::Unknown));
            assert_eq!(given("--file"), Some(Truth::Yes));
        }
        assert_eq!(given("kubectl get x --raw", "--raw"), None);
    }
}
