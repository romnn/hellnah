//! Baseline for the cold-start measurement: reads the command, parses nothing.

fn main() {
    let start = std::time::Instant::now();
    let source = std::env::args().nth(1).unwrap_or_default();
    println!("{} {}", start.elapsed().as_nanos(), source.len());
}
