//! Deterministic input generation: a small shell grammar and byte-level mutation of seeds.

/// A splitmix64 generator, so that a seed reproduces a run on any machine.
pub struct Rng(u64);

impl Rng {
    pub const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Returns a number in `0..bound`, or 0 when `bound` is 0.
    pub fn below(&mut self, bound: usize) -> usize {
        let bound = u64::try_from(bound).unwrap_or(u64::MAX).max(1);
        usize::try_from(self.next() % bound).unwrap_or_default()
    }

    /// Returns true with probability `percent` in 100.
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items
            .get(self.below(items.len()))
            .copied()
            .unwrap_or_default()
    }
}

/// A here-document whose body is due after the next line break.
struct HereDocument {
    delimiter: &'static str,
    strip_tabs: bool,
    body: String,
}

/// Generates shell text from a grammar of the constructs the walk depends on: here-documents,
/// quoting, substitutions, compound commands, redirections, line continuations and arithmetic.
pub struct Grammar<'a> {
    rng: &'a mut Rng,
    out: String,
    /// Here-documents waiting for a line break, one list per nesting level of substitutions,
    /// because a body inside `$( )` must end before the `)`.
    pending: Vec<Vec<HereDocument>>,
    /// How much deeper the generator may still nest.
    depth: usize,
}

/// The length past which the generator stops nesting.
const MAX_LENGTH: usize = 160;

const NAMES: &[&str] = &[
    "a", "echo", "git", "rm", "x", "cat", "sh", "f", "true", "test",
];
const LITERALS: &[&str] = &[
    "a", "b", "-f", "--force", "x=1", "*.sh", "?", "[ab]", "{a,b}", "~", "~root", "=", "==", "!",
    "%", "@", ":", "/", "1", "#", "a#b", "}", "{", "]", "in", "do", "esac", "fi", "then",
];
const OPERATORS: &[&str] = &[
    "<", ">", ">>", "<>", ">|", "<&", ">&", "&>", "&>>", "<<<", "2>", "2>&", "1>&", "3<", "{v}>",
];
const ARITHMETIC: &[&str] = &[
    "1",
    "i++",
    "a+b",
    "x[1]",
    "a[$(x)]",
    "$n",
    "10#$n",
    "a ? b : c",
    "a,b",
    "(a)",
    " i ",
];
const PARAMETER_OPERATORS: &[&str] = &[
    ":-", "-", ":=", ":+", "#", "##", "%", "%%", "/", "//", "^^", ",,", ":1:2", "@Q",
];

impl<'a> Grammar<'a> {
    /// Generates one program.
    pub fn program(rng: &'a mut Rng) -> String {
        let mut grammar = Self {
            rng,
            out: String::new(),
            pending: vec![Vec::new()],
            depth: 3,
        };
        let lines = 1 + grammar.rng.below(3);
        for line in 0..lines {
            if line > 0 && !grammar.room() {
                break;
            }
            if line > 0 {
                grammar.newline();
            }
            grammar.list();
        }
        if grammar.rng.chance(20) {
            grammar.out.push_str(" # c");
        }
        grammar.flush_here_documents();
        grammar.out
    }

    /// Emits a line break, then the bodies of the here-documents it ends.
    fn newline(&mut self) {
        self.out.push('\n');
        self.flush_here_documents();
    }

    fn flush_here_documents(&mut self) {
        let Some(level) = self.pending.last_mut() else {
            return;
        };
        let documents = std::mem::take(level);
        if documents.is_empty() {
            return;
        }
        if !self.out.ends_with('\n') {
            self.out.push('\n');
        }
        for document in documents {
            self.out.push_str(&document.body);
            if document.strip_tabs {
                self.out.push('\t');
            }
            self.out.push_str(document.delimiter);
            self.out.push('\n');
        }
    }

    /// Whether the input is still short enough to grow; short inputs minimize faster and
    /// keep a disagreement easy to read.
    const fn room(&self) -> bool {
        self.out.len() < MAX_LENGTH
    }

    fn nested(&mut self, generate: impl FnOnce(&mut Self)) {
        if self.depth == 0 || !self.room() {
            self.out.push('a');
            return;
        }
        self.depth -= 1;
        generate(self);
        self.depth += 1;
    }

    fn list(&mut self) {
        let items = 1 + self.rng.below(3);
        for item in 0..items {
            if item > 0 && !self.room() {
                break;
            }
            if item > 0 {
                let separator = self.rng.pick(&["; ", " & ", ";", "&", "\n"]);
                if separator == "\n" {
                    self.newline();
                } else {
                    self.out.push_str(separator);
                }
            }
            self.and_or();
        }
        if self.rng.chance(15) {
            let terminator = self.rng.pick(&[";", " &", "&"]);
            self.out.push_str(terminator);
        }
    }

    fn and_or(&mut self) {
        self.pipeline();
        while self.room() && self.rng.chance(25) {
            let operator = self.rng.pick(&[" && ", " || ", "&&", " ||\n"]);
            self.out.push_str(operator);
            self.pipeline();
        }
    }

    fn pipeline(&mut self) {
        if self.rng.chance(8) {
            self.out.push_str("! ");
        }
        if self.rng.chance(6) {
            let time = self.rng.pick(&["time ", "time -p ", "! time ", "time ! "]);
            self.out.push_str(time);
        }
        self.command();
        while self.room() && self.rng.chance(25) {
            let operator = self.rng.pick(&[" | ", "|", " |& ", " |\n"]);
            self.out.push_str(operator);
            self.command();
        }
    }

    fn command(&mut self) {
        if self.depth == 0 || !self.room() || self.rng.chance(60) {
            self.simple_command();
            return;
        }
        self.nested(|grammar| {
            match grammar.rng.below(13) {
                0 => grammar.group("{ ", "; }"),
                1 => grammar.group("(", ")"),
                2 => grammar.if_clause(),
                3 => grammar.loop_clause(),
                4 => grammar.for_clause(),
                5 => grammar.arithmetic_for(),
                6 => grammar.case_clause(),
                7 => grammar.extended_test(),
                8 => {
                    grammar.out.push_str("((");
                    grammar.arithmetic();
                    grammar.out.push_str("))");
                }
                9 => grammar.function(),
                10 => {
                    let prefix = grammar.rng.pick(&["coproc ", "coproc N "]);
                    grammar.out.push_str(prefix);
                    if prefix == "coproc N " {
                        grammar.group("{ ", "; }");
                    } else {
                        grammar.simple_command();
                    }
                }
                11 => grammar.group("{\n", "\n}"),
                _ => grammar.group("( ", " )"),
            }
            while grammar.rng.chance(20) {
                grammar.out.push(' ');
                grammar.redirect();
            }
        });
    }

    fn group(&mut self, open: &str, close: &str) {
        self.out.push_str(open);
        self.list();
        self.out.push_str(close);
    }

    fn if_clause(&mut self) {
        self.group("if ", "; then ");
        self.list();
        while self.rng.chance(30) {
            self.group("; elif ", "; then ");
            self.list();
        }
        if self.rng.chance(40) {
            self.out.push_str("; else ");
            self.list();
        }
        self.out.push_str("; fi");
    }

    fn loop_clause(&mut self) {
        let keyword = self.rng.pick(&["while ", "until "]);
        self.group(keyword, "; do ");
        self.list();
        self.out.push_str("; done");
    }

    fn for_clause(&mut self) {
        self.out.push_str("for i");
        match self.rng.below(4) {
            0 => self.out.push(';'),
            1 => self.out.push_str(" in;"),
            _ => {
                self.out.push_str(" in");
                for _ in 0..=self.rng.below(3) {
                    self.out.push(' ');
                    self.word();
                }
                self.out.push(';');
            }
        }
        let open = self.rng.pick(&[" do ", "\ndo ", " { "]);
        self.out.push_str(open);
        self.list();
        self.out
            .push_str(if open == " { " { "; }" } else { "; done" });
    }

    fn arithmetic_for(&mut self) {
        self.out.push_str("for ((");
        for part in 0..3 {
            if part > 0 {
                self.out.push(';');
            }
            if self.rng.chance(80) {
                self.arithmetic();
            }
        }
        self.out.push_str(")); do ");
        self.list();
        self.out.push_str("; done");
    }

    fn case_clause(&mut self) {
        self.out.push_str("case ");
        self.word();
        self.out.push_str(" in ");
        for _ in 0..self.rng.below(3) {
            if self.rng.chance(20) {
                self.out.push('(');
            }
            self.word();
            while self.rng.chance(20) {
                self.out.push('|');
                self.word();
            }
            self.out.push_str(") ");
            if self.rng.chance(80) {
                self.list();
            }
            let terminator = self.rng.pick(&[";; ", ";& ", ";;& ", "\n;;\n"]);
            self.out.push_str(terminator);
        }
        self.out.push_str("esac");
    }

    fn extended_test(&mut self) {
        self.out.push_str("[[ ");
        self.test_expression(2);
        self.out.push_str(" ]]");
    }

    fn test_expression(&mut self, depth: usize) {
        match self.rng.below(if depth == 0 { 3 } else { 6 }) {
            0 => self.word(),
            1 => {
                let operator = self
                    .rng
                    .pick(&["-f ", "-n ", "-z ", "-a ", "-h ", "-v ", "! "]);
                self.out.push_str(operator);
                self.word();
            }
            2 => {
                self.word();
                let operator = self
                    .rng
                    .pick(&[" == ", " = ", " != ", " =~ ", " < ", " -eq ", " -nt "]);
                self.out.push_str(operator);
                self.word();
            }
            3 => {
                self.out.push_str("( ");
                self.test_expression(depth - 1);
                self.out.push_str(" )");
            }
            _ => {
                self.test_expression(depth - 1);
                let operator = self.rng.pick(&[" && ", " || "]);
                self.out.push_str(operator);
                self.test_expression(depth - 1);
            }
        }
    }

    fn function(&mut self) {
        let head = self
            .rng
            .pick(&["f() ", "function f ", "function f() ", "f ()\n"]);
        self.out.push_str(head);
        match self.rng.below(4) {
            0 => self.group("( ", " )"),
            1 => self.if_clause(),
            _ => self.group("{ ", "; }"),
        }
    }

    fn simple_command(&mut self) {
        while self.rng.chance(15) {
            self.out.push_str("v=");
            self.word();
            self.out.push(' ');
        }
        if self.rng.chance(10) {
            self.out.push_str("a=(");
            self.word();
            self.out.push_str(" b) ");
        }
        let name = self.rng.pick(NAMES);
        self.out.push_str(name);
        for _ in 0..self.rng.below(4) {
            if !self.room() {
                break;
            }
            self.out.push(' ');
            if self.rng.chance(15) {
                self.redirect();
            } else {
                self.word();
            }
            if self.rng.chance(4) {
                self.out.push_str(" \\\n");
            }
        }
    }

    fn redirect(&mut self) {
        if self.rng.chance(20) {
            self.here_document();
            return;
        }
        let operator = self.rng.pick(OPERATORS);
        self.out.push_str(operator);
        if self.rng.chance(30) {
            self.out.push(' ');
        }
        if operator.ends_with('&') {
            let target = self.rng.pick(&["1", "2", "-", "f"]);
            self.out.push_str(target);
        } else if self.rng.chance(10) {
            let direction = self.rng.pick(&["<(", ">("]);
            self.out.push_str(direction);
            self.nested(Self::list);
            self.out.push(')');
        } else {
            self.word();
        }
    }

    fn here_document(&mut self) {
        let strip_tabs = self.rng.chance(30);
        self.out.push_str(if strip_tabs { "<<-" } else { "<<" });
        let (spelling, delimiter) = match self.rng.below(5) {
            0 => ("'EOF'", "EOF"),
            1 => (r#""E"OF"#, "EOF"),
            2 => (r"\EOF", "EOF"),
            3 => (" END", "END"),
            _ => ("EOF", "EOF"),
        };
        self.out.push_str(spelling);
        let body = self.rng.pick(&[
            "hello $USER\n",
            "$(git push -f)\n",
            "\tindented\n",
            "a \"q\" \\$x `b`\n",
            "EOFX\n",
            "",
            "${x:-$(a;b)}\n",
            indoc::indoc! {r"
                line \
                continued
            "},
        ]);
        let document = HereDocument {
            delimiter,
            strip_tabs,
            body: body.to_owned(),
        };
        if let Some(level) = self.pending.last_mut() {
            level.push(document);
        }
    }

    fn word(&mut self) {
        let parts = 1 + self.rng.below(2);
        for _ in 0..parts {
            self.word_part();
        }
    }

    fn word_part(&mut self) {
        match self.rng.below(16) {
            0 => {
                self.out.push('\'');
                let text = self.rng.pick(&[
                    "a b",
                    "$x",
                    r"\",
                    r#"""#,
                    ")",
                    indoc::indoc! {"
                    a
                    b"},
                ]);
                self.out.push_str(text);
                self.out.push('\'');
            }
            1 => {
                self.out.push('"');
                for _ in 0..self.rng.below(3) {
                    match self.rng.below(5) {
                        0 => self.substitution(),
                        1 => self.parameter(),
                        2 => {
                            let text = self.rng.pick(&[r#"\""#, r"\$", "'", r"\\", "a b", ")"]);
                            self.out.push_str(text);
                        }
                        3 => self.backquote(),
                        _ => self.out.push('x'),
                    }
                }
                self.out.push('"');
            }
            2 | 3 => self.parameter(),
            4 | 5 => self.substitution(),
            6 => self.backquote(),
            7 => {
                self.out.push_str("$((");
                self.arithmetic();
                self.out.push_str("))");
            }
            8 => {
                let text = self
                    .rng
                    .pick(&[r"$'a\nb'", r"$'\x67it'", r"$'it\'s'", r#"$"hi $x""#]);
                self.out.push_str(text);
            }
            9 => {
                let text = self
                    .rng
                    .pick(&[r"\ ", r"\;", r"\'", "\\\n", r"\$", r"\#", r"\\"]);
                self.out.push_str(text);
            }
            10 => {
                let direction = self.rng.pick(&["<(", ">("]);
                self.out.push_str(direction);
                self.nested(Self::list);
                self.out.push(')');
            }
            _ => {
                let text = self.rng.pick(LITERALS);
                self.out.push_str(text);
            }
        }
    }

    fn parameter(&mut self) {
        match self.rng.below(5) {
            0 => {
                let name = self
                    .rng
                    .pick(&["$x", "$1", "$@", "$#", "$?", "$$", "$!", "$-"]);
                self.out.push_str(name);
            }
            1 => {
                let name = self
                    .rng
                    .pick(&["${x}", "${#x}", "${!x}", "${a[@]}", "${a[$(x)]}"]);
                self.out.push_str(name);
            }
            2 => {
                let funsub = self.rng.pick(&["${ a; }", "${| a; }"]);
                self.out.push_str(funsub);
            }
            _ => {
                self.out.push_str("${x");
                let operator = self.rng.pick(PARAMETER_OPERATORS);
                self.out.push_str(operator);
                self.nested(Self::word);
                self.out.push('}');
            }
        }
    }

    /// Emits `$( … )` around a nested list, ending any here-document it opened before the `)`.
    fn substitution(&mut self) {
        self.out.push_str("$(");
        if self.rng.chance(20) {
            self.out.push(' ');
        }
        self.pending.push(Vec::new());
        self.nested(Self::list);
        if self.pending.last().is_some_and(|level| !level.is_empty()) {
            self.newline();
        }
        self.pending.pop();
        self.out.push(')');
    }

    fn backquote(&mut self) {
        let text = self
            .rng
            .pick(&["`a`", "`a | b`", r"`echo \`b\``", "`a; b`", "`$(a)`"]);
        self.out.push_str(text);
    }

    fn arithmetic(&mut self) {
        let text = self.rng.pick(ARITHMETIC);
        self.out.push_str(text);
        if self.rng.chance(20) {
            let operator = self.rng.pick(&[" + ", "*", " < ", "==", " , "]);
            self.out.push_str(operator);
            let text = self.rng.pick(ARITHMETIC);
            self.out.push_str(text);
        }
    }
}

/// Text that mutation inserts: tokens at which shell readings tend to diverge.
const TOKENS: &[&str] = &[
    "$(",
    ")",
    "(",
    "'",
    r#"""#,
    "`",
    r"\",
    "\\\n",
    "\n",
    ";",
    ";;",
    "&",
    "&&",
    "|",
    "||",
    "|&",
    "{",
    "}",
    "[[",
    "]]",
    "((",
    "))",
    indoc::indoc! {"
        <<EOF
        x
        EOF
    "},
    "<<",
    "<<<",
    ">",
    "<",
    "#",
    "$",
    "${",
    "!",
    "=",
    " ",
    "\t",
    "case ",
    " in ",
    "esac",
    "if ",
    "then ",
    "fi",
    "do ",
    "done",
    "$((",
    "<(",
    "{x}",
    "time ",
    "function ",
    "coproc ",
    "select ",
    "$'",
    r#"$""#,
];

/// Mutates a seed with one to four edits: deletions, insertions of shell tokens, duplications
/// and splices from another seed.
pub fn mutate(rng: &mut Rng, seed: &str, other: &str) -> String {
    let mut text: Vec<char> = seed.chars().collect();
    let other: Vec<char> = other.chars().collect();
    for _ in 0..=rng.below(4) {
        let at = rng.below(text.len() + 1);
        let span = 1 + rng.below(8);
        let end = (at + span).min(text.len());
        match rng.below(5) {
            0 => {
                text.drain(at..end);
            }
            1 | 2 => {
                let token = rng.pick(TOKENS);
                text.splice(at..at, token.chars());
            }
            3 => {
                let copy: Vec<char> = text.get(at..end).unwrap_or_default().to_vec();
                text.splice(at..at, copy);
            }
            _ => {
                let from = rng.below(other.len() + 1);
                let until = (from + span).min(other.len());
                let piece: Vec<char> = other.get(from..until).unwrap_or_default().to_vec();
                text.splice(at..end, piece);
            }
        }
    }
    text.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A seed reproduces its inputs, so a run's findings can be regenerated anywhere.
    #[test]
    fn a_seed_reproduces_its_inputs() {
        let generate = |seed| {
            let mut rng = Rng::new(seed);
            let program = Grammar::program(&mut rng);
            let mutant = mutate(&mut rng, "git push --force", "a | b && c");
            (program, mutant)
        };
        assert_eq!(generate(7), generate(7));
        assert_ne!(generate(7), generate(8));
    }
}
