//! Checks brush against the regression corpus without docker: every case stores the reference
//! shells' verdicts, so brush's reading of each input is compared with them offline.

use std::path::Path;

use hellnah_parser_fuzz::compare::{self, Reading};
use hellnah_parser_fuzz::regressions::Cases;

/// brush still reads every recorded input the way it did when the case was recorded: agreeing
/// cases still agree, and known disagreements are still the same disagreements.
///
/// A failure after a brush upgrade means its reading changed; re-record the corpus with the
/// fuzzer's `record` command and review the difference.
#[test]
fn brush_matches_the_recorded_verdicts() -> color_eyre::eyre::Result<()> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("regressions.toml");
    let cases = Cases::load(&path)?;
    assert!(!cases.cases.is_empty(), "the regression corpus is empty");
    let mut changed = Vec::new();
    for case in &cases.cases {
        let reading = Reading::new(&case.input, &case.fragments());
        let findings = compare::compare(&case.input, &reading, &case.oracle);
        if findings != case.findings {
            changed.push(format!(
                "{:?}: recorded {:?}, now {:?}",
                case.input, case.findings, findings
            ));
        }
    }
    assert!(
        changed.is_empty(),
        indoc::indoc! {"
            changed verdicts:
            {}"},
        changed.join("\n")
    );
    Ok(())
}
