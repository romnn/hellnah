//! Parses one command with tree-sitter-bash and prints the time it took in ns.

fn main() {
    let source = std::env::args().nth(1).unwrap_or_default();
    let start = std::time::Instant::now();
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .expect("the bash grammar loads");
    let tree = parser
        .parse(&source, None)
        .expect("parsing is not cancelled");
    println!(
        "{} {}",
        start.elapsed().as_nanos(),
        !tree.root_node().has_error()
    );
}
