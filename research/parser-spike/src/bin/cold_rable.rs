//! Parses one command with rable and prints the time it took in ns.

fn main() {
    let source = std::env::args().nth(1).unwrap_or_default();
    let start = std::time::Instant::now();
    let parsed = rable::parse(&source, false);
    println!("{} {}", start.elapsed().as_nanos(), parsed.is_ok());
}
