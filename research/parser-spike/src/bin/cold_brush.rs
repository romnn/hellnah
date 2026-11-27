//! Parses one command with brush-parser and prints the time it took in ns.

fn main() {
    let source = std::env::args().nth(1).unwrap_or_default();
    let start = std::time::Instant::now();
    let options = brush_parser::ParserOptions::default();
    let parsed = brush_parser::Parser::new(source.as_bytes(), &options).parse_program();
    println!("{} {}", start.elapsed().as_nanos(), parsed.is_ok());
}
