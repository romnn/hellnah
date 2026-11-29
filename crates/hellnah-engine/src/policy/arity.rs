//! The policy's `[options]` table: how many words each option of a program without a model
//! takes, so a rule's words can be matched past an option before them.
//!
//! A table entry names a command prefix, such as `docker compose`, and maps each option spelling
//! at that prefix to `0`, a switch, or `1`, an option that takes the next word as its value,
//! even one that starts with a dash. A long option of arity `1` may also carry its value in the
//! same word, as `--file=x.yaml`.
//!
//! An argv is read once, front to back: an option is looked up at the prefix of command words
//! read so far, and any other literal word is the next command word. The reading stops at an
//! option the table does not list at that prefix, at `--`, and at a word whose text is
//! unknown; what follows is unread.

use std::collections::BTreeMap;

use crate::execution::Arg;
use crate::models::options;
use crate::truth::Truth;

/// Option arities by command prefix, as the policy's `[options]` table gives them.
#[derive(Clone, Debug, Default)]
pub(crate) struct Arities {
    /// Each prefix's words joined by one space, then each option spelling's arity.
    by_prefix: BTreeMap<String, BTreeMap<String, u8>>,
}

/// An argv as the table reads it.
struct Reading<'a> {
    /// The command words, in order.
    words: Vec<&'a str>,
    /// The listed options it gives.
    flags: Vec<&'a str>,
    /// The arguments from the first one the table could not read, empty when it read them all.
    rest: &'a [Arg],
}

impl Arities {
    /// Adds a prefix's options, returning false when the prefix is already there.
    pub(crate) fn insert(&mut self, prefix: String, options: BTreeMap<String, u8>) -> bool {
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
                Arg::Pipe(_) => {}
                Arg::Unknown { .. } | Arg::Below { .. } => return Truth::Unknown,
            }
        }
        if missing.peek().is_none() {
            Truth::Unknown
        } else {
            Truth::No
        }
    }

    /// Returns whether `args` of `program` give one of `spellings`, or `None` when the table
    /// lists no option of the program, so the raw scan of [`options::given`] applies.
    ///
    /// A listed option the reading met gives it, a value an option took never does, and the
    /// unread rest is scanned raw.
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
        let met = reading
            .flags
            .iter()
            .any(|flag| spellings.iter().any(|spelling| spelling.as_ref() == *flag));
        Some(if met {
            Truth::Yes
        } else {
            options::given(reading.rest, spellings)
        })
    }

    /// Returns whether the table lists options at some prefix of `program`.
    fn lists(&self, program: &str) -> bool {
        self.by_prefix
            .keys()
            .any(|prefix| prefix.split(' ').next() == Some(program))
    }

    /// Returns the arity of `option` at a prefix.
    fn arity(&self, prefix: &str, option: &str) -> Option<u8> {
        self.by_prefix.get(prefix)?.get(option).copied()
    }

    /// Reads `args` of `program` as far as the table allows.
    fn read<'a>(&self, program: &str, args: &'a [Arg]) -> Reading<'a> {
        let mut reading = Reading {
            words: Vec::new(),
            flags: Vec::new(),
            rest: &[],
        };
        let mut index = 0;
        while let Some(arg) = args.get(index) {
            let stop = |reading: Reading<'a>| Reading {
                rest: args.get(index..).unwrap_or_default(),
                ..reading
            };
            let Arg::Literal(text) = arg else {
                return stop(reading);
            };
            if text == "--" {
                return stop(reading);
            }
            if !text.starts_with('-') || text == "-" {
                reading.words.push(text);
                index += 1;
                continue;
            }
            let prefix = std::iter::once(program)
                .chain(reading.words.iter().copied())
                .collect::<Vec<_>>()
                .join(" ");
            match self.arity(&prefix, text) {
                Some(0) => index += 1,
                // A value whose text is unknown may be no word or several.
                Some(_) if matches!(args.get(index + 1), Some(Arg::Literal(_))) => index += 2,
                Some(_) => return stop(reading),
                None => match text.split_once('=') {
                    Some((name, _)) if self.arity(&prefix, name) == Some(1) => {
                        reading.flags.push(name);
                        index += 1;
                        continue;
                    }
                    _ => return stop(reading),
                },
            }
            reading.flags.push(text);
        }
        reading
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::Arities;
    use crate::execution::Arg;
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
            arities.insert(prefix.to_owned(), options);
        }
        arities
    }

    fn args(command: &str) -> Vec<Arg> {
        command
            .split(' ')
            .map(|word| {
                if word == "$x" {
                    Arg::unknown()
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
        assert_eq!(words("codex -- exec", "exec"), Truth::Unknown);
        assert_eq!(words("docker compose rm -f x", "compose rm"), Truth::Yes);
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
            Some(Truth::Yes)
        );
        assert_eq!(given("kubectl get x --raw", "--raw"), None);
    }
}
