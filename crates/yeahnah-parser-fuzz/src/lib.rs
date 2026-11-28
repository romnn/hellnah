//! Checks brush-parser, the engine's shell parser, against bash itself.
//!
//! A misparse in the engine becomes a wrong permission decision, so the parser is not trusted:
//! the fuzzer binary feeds generated and mutated inputs to bash, dash, zsh and bash-oracle in an
//! offline container and compares their verdicts with brush's reading.
//! This library holds the parts the docker-free regression test shares with the fuzzer: the
//! printer from brush's tree to bash-oracle's format, the comparison, and the regression corpus.

pub mod compare;
pub mod printer;
pub mod regressions;
