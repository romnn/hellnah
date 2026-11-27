//! Parses every input with each candidate parser and compares the results
//! with the real shells, which run only inside an offline container.
//!
//! Usage: parser-spike [--details] [FILTER]
//! FILTER keeps the inputs whose id contains it. `--details` prints every tree;
//! without it only the summary and the disagreements are printed.

mod brush;
mod inputs;
mod oracle;
mod ts;

use inputs::Input;
use oracle::Oracle;

/// One candidate's reading of one input.
struct Reading {
    /// The tree as an s-expression, or the parse error.
    tree: Result<String, String>,
    /// For a failed parse: what survives of the commands before the error.
    recovered: Option<String>,
    /// Whether the candidate reads bash's `declare -f` reprint of the input
    /// as the same tree: `None` when bash could not reprint it.
    reprint_agrees: Option<bool>,
}

impl Reading {
    fn accepted(&self) -> bool {
        self.tree.is_ok()
    }
}

const CANDIDATES: [&str; 3] = ["brush", "tree-sitter", "rable"];

fn read(candidate: &str, source: &str, reprint: Option<&str>) -> Reading {
    let tree = parse_with(candidate, source);
    let recovered = match (&tree, candidate) {
        (Ok(_), _) => None,
        (Err(_), "tree-sitter") => ts::run(source).recovered,
        (Err(_), _) => Some(recover_prefix(source, |prefix| {
            parse_with(candidate, prefix).is_ok()
        })),
    };
    let reprint_agrees =
        reprint.map(|r| parse_with(candidate, r).ok() == tree.as_ref().ok().cloned());
    Reading {
        tree,
        recovered,
        reprint_agrees,
    }
}

fn parse_with(candidate: &str, source: &str) -> Result<String, String> {
    match candidate {
        "brush" => brush::sexp(source),
        "tree-sitter" => {
            let parsed = ts::run(source);
            if parsed.errors.is_empty() {
                Ok(parsed.sexp)
            } else {
                Err(format!("{} {}", parsed.errors.join(","), parsed.sexp))
            }
        }
        "rable" => rable::parse(source, false)
            .map(|nodes| top_level_rable(&nodes).join(" "))
            .map_err(|e| e.to_string()),
        _ => unreachable!("unknown candidate {candidate}"),
    }
}

/// rable's top-level commands, with a `;`-list split into its commands as if
/// they stood on lines of their own, which is how bash reprints them.
fn top_level_rable(nodes: &[rable::Node]) -> Vec<String> {
    let mut out = Vec::new();
    for node in nodes {
        match &node.kind {
            rable::NodeKind::List { items }
                if items
                    .iter()
                    .all(|i| matches!(i.operator, None | Some(rable::ListOperator::Semi))) =>
            {
                out.extend(items.iter().map(|i| i.command.to_string()));
            }
            _ => out.push(node.to_string()),
        }
    }
    out
}

/// The commands bash runs before a syntax error: the longest prefix that ends
/// at a newline and parses. A newline after a backslash continues the line, so
/// it is no cut point.
fn recover_prefix(source: &str, parses: impl Fn(&str) -> bool) -> String {
    for (i, _) in source.match_indices('\n').rev() {
        let prefix = &source[..=i];
        if !prefix.ends_with("\\\n") && parses(prefix) {
            return format!("{prefix:?}");
        }
    }
    String::from("nothing")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let details = args.iter().any(|a| a == "--details");
    let filter = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .cloned()
        .unwrap_or_default();
    let inputs: Vec<Input> = inputs::all()
        .into_iter()
        .filter(|i| i.id.contains(&filter))
        .collect();
    let oracles = oracle::run(&inputs);

    let mut tally = [Tally::default(), Tally::default(), Tally::default()];
    for (input, oracle) in inputs.iter().zip(&oracles) {
        let reprint = oracle.reprint();
        let readings: Vec<Reading> = CANDIDATES
            .iter()
            .map(|c| read(c, &input.source, reprint.as_deref()))
            .collect();
        let bash_ok = oracle.bash_n == "0";
        let disagrees = readings
            .iter()
            .any(|r| r.accepted() != bash_ok || r.reprint_agrees == Some(false));
        for (t, r) in tally.iter_mut().zip(&readings) {
            t.add(&input.id, bash_ok, r);
        }
        if details || disagrees {
            print_input(input, oracle, &readings, reprint.as_deref());
        }
    }
    print_summary(&inputs, &oracles, &tally);
    #[cfg(feature = "longline")]
    for input in &inputs {
        println!(
            "longline {}: {:?}",
            input.id,
            longline::parser::parse(&input.source)
        );
    }
}

fn print_input(input: &Input, oracle: &Oracle, readings: &[Reading], reprint: Option<&str>) {
    println!("### {}\n", input.id);
    println!("    input: {:?}", input.source);
    println!(
        "    bash -n: {} {} | dash -n: {} | zsh -n: {}",
        oracle.bash_n,
        oracle.bash_n_message.lines().next().unwrap_or(""),
        oracle.dash_n,
        oracle.zsh_n
    );
    if let Some(reprint) = reprint {
        println!("    bash declare -f: {reprint:?}");
    }
    if oracle.bash_oracle != "absent" {
        println!(
            "    bash-oracle: {} {}",
            oracle.bash_oracle, oracle.bash_oracle_output
        );
    }
    if oracle.zsh_functions != "absent" {
        println!(
            "    zsh functions: {} {:?}",
            oracle.zsh_functions, oracle.zsh_functions_output
        );
    }
    for (name, r) in CANDIDATES.iter().zip(readings) {
        let agree = match r.reprint_agrees {
            Some(true) => "reprint: same",
            Some(false) => "reprint: DIFFERS",
            None => "reprint: n/a",
        };
        match &r.tree {
            Ok(tree) => println!("    {name}: ok, {agree}\n      {tree}"),
            Err(e) => println!("    {name}: ERROR, {agree}\n      {e}"),
        }
        if let Some(rec) = &r.recovered {
            println!("      recovered before the error: {rec}");
        }
    }
    println!();
}

#[derive(Default)]
struct Tally {
    agree_accept: usize,
    agree_reject: usize,
    false_accept: Vec<String>,
    false_reject: Vec<String>,
    reprint_same: usize,
    reprint_differs: usize,
}

impl Tally {
    fn add(&mut self, id: &str, bash_ok: bool, r: &Reading) {
        match (bash_ok, r.accepted()) {
            (true, true) => self.agree_accept += 1,
            (false, false) => self.agree_reject += 1,
            (false, true) => self.false_accept.push(id.to_owned()),
            (true, false) => self.false_reject.push(id.to_owned()),
        }
        match r.reprint_agrees {
            Some(true) => self.reprint_same += 1,
            Some(false) => self.reprint_differs += 1,
            None => {}
        }
    }
}

fn print_summary(inputs: &[Input], oracles: &[Oracle], tally: &[Tally]) {
    let accepted = oracles.iter().filter(|o| o.bash_n == "0").count();
    let reprinted = oracles.iter().filter(|o| o.reprint().is_some()).count();
    println!("## Summary\n");
    println!(
        "{} inputs; bash -n accepts {accepted}; bash reprints {reprinted} through declare -f.\n",
        inputs.len()
    );
    println!("| | brush | tree-sitter | rable |\n| --- | --- | --- | --- |");
    let row = |label: &str, f: &dyn Fn(&Tally) -> usize| {
        let cells: Vec<String> = tally.iter().map(|t| f(t).to_string()).collect();
        println!("| {label} | {} |", cells.join(" | "));
    };
    row("accepts what bash accepts", &|t| t.agree_accept);
    row("rejects what bash rejects", &|t| t.agree_reject);
    row("accepts what bash rejects", &|t| t.false_accept.len());
    row("rejects what bash accepts", &|t| t.false_reject.len());
    row("same tree for bash's reprint", &|t| t.reprint_same);
    row("different tree for bash's reprint", &|t| t.reprint_differs);
    for (name, t) in CANDIDATES.iter().zip(tally) {
        println!(
            "\n{name} accepts what bash rejects: {}",
            t.false_accept.join(", ")
        );
        println!(
            "{name} rejects what bash accepts: {}",
            t.false_reject.join(", ")
        );
    }
}
