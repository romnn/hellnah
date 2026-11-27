//! tree-sitter-bash: parse, print the tree with leaf text, and list errors.

use tree_sitter::{Node, Parser, Tree};

pub fn parse(source: &str) -> Tree {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .expect("the bash grammar loads");
    parser
        .parse(source, None)
        .expect("parsing is not cancelled")
}

pub struct Parsed {
    pub sexp: String,
    /// `ERROR` and `MISSING` nodes as `kind@line:column`.
    pub errors: Vec<String>,
    /// Top-level commands that end before the line of the first error.
    pub recovered: Option<String>,
}

pub fn run(source: &str) -> Parsed {
    let tree = parse(source);
    let root = tree.root_node();
    let mut sexp = String::new();
    node_sexp(root, source, &mut sexp);
    let mut errors = Vec::new();
    collect_errors(root, &mut errors);
    let recovered = (!errors.is_empty()).then(|| recover(root, source));
    Parsed {
        sexp,
        errors: errors
            .iter()
            .map(|n| {
                let p = n.start_position();
                let kind = if n.is_missing() {
                    format!("MISSING {}", n.kind())
                } else {
                    n.kind().to_owned()
                };
                format!("{kind}@{}:{}", p.row + 1, p.column + 1)
            })
            .collect(),
        recovered,
    }
}

/// Named nodes as `(kind children…)`, leaves with their text; operators that
/// change meaning (`&&`, `|`, `;&`, …) are kept, comments dropped.
fn node_sexp(node: Node, source: &str, out: &mut String) {
    if node.kind() == "comment" {
        return;
    }
    if node.is_missing() {
        out.push_str(&format!("(MISSING {})", node.kind()));
        return;
    }
    let text = &source[node.byte_range()];
    if node.named_child_count() == 0 && node.kind() != "ERROR" {
        out.push_str(&format!("({} {text:?})", node.kind()));
        return;
    }
    out.push('(');
    out.push_str(node.kind());
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.is_named() || child.is_missing() {
            out.push(' ');
            node_sexp(child, source, out);
        } else if matches!(
            child.kind(),
            "&&" | "||"
                | "&"
                | "|"
                | "|&"
                | ";;"
                | ";&"
                | ";;&"
                | "!"
                | "<<-"
                | "<<<"
                | "&>"
                | "&>>"
                | ">|"
        ) {
            out.push_str(&format!(" {}", child.kind()));
        }
    }
    out.push(')');
}

fn collect_errors<'t>(node: Node<'t>, out: &mut Vec<Node<'t>>) {
    if node.is_error() || node.is_missing() {
        out.push(node);
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.has_error() || child.is_missing() {
            collect_errors(child, out);
        }
    }
}

/// What tree-sitter leaves for the commands before the first error: the
/// error-free top-level statements that end before that error's line, since
/// bash runs nothing of the line holding the error.
fn recover(root: Node, source: &str) -> String {
    let mut first = Vec::new();
    collect_errors(root, &mut first);
    let error_line = first
        .iter()
        .map(|n| n.start_position().row)
        .min()
        .unwrap_or(0);
    let mut out = String::new();
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        if child.end_position().row < error_line && !child.has_error() && child.kind() != "comment"
        {
            out.push_str(&format!("{:?} ", &source[child.byte_range()]));
        }
    }
    out
}
