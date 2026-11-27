//! Prints the parts rable gives each word of a command, to see what survives
//! of quoting: `cargo run --example rable_parts -- "'rm' \"\$x\" \$x"`.

fn main() {
    let source = std::env::args().nth(1).unwrap_or_default();
    for node in rable::parse(&source, false).expect("parses") {
        if let rable::NodeKind::Command { words, .. } = &node.kind {
            for word in words {
                if let rable::NodeKind::Word { value, parts, .. } = &word.kind {
                    println!("{value:?}");
                    for part in parts {
                        println!("    {:?}", part.kind);
                    }
                }
            }
        }
    }
}
