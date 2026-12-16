//! Arithmetic, which is code: `(( a[$(cmd)] ))` runs `cmd`, and a variable's value is itself
//! evaluated as an expression, so an unknown value in arithmetic is unknown code.

use brush_parser::ast::{
    ArithmeticExpr, ArithmeticTarget, BinaryOperator, BinaryPredicate, ExtendedTestExpr,
};
use brush_parser::{arithmetic, word};

use super::parse;
use super::state::{Outcomes, State, Value};
use super::walk::Walker;
use super::words::Mode;
use crate::request::Dialect;

/// How deeply variable values may refer to further expressions.
const MAX_INDIRECTION: u32 = 8;

/// Returns whether arithmetic text holds more punctuation than [`parse::MAX_OPENERS`].
///
/// Every level the arithmetic parser, the walk or dropping the tree recurses through is an
/// operator, a parenthesis or an expansion, and each starts with punctuation, so the count
/// bounds them.
fn too_nested(text: &str) -> bool {
    text.chars().filter(char::is_ascii_punctuation).count() > parse::MAX_OPENERS
}

impl Walker<'_, '_> {
    /// Walks arithmetic text: its expansions run first, then the expression is evaluated.
    pub(crate) fn arithmetic(&mut self, state: &mut State, text: &str) {
        self.arithmetic_at(state, text, 0);
    }

    fn arithmetic_at(&mut self, state: &mut State, text: &str, depth: u32) {
        if too_nested(text) {
            self.opaque_here(state, "arithmetic too large to analyze");
            return;
        }
        let Ok(pieces) = word::parse_heredoc(text, &parse::options(&self.dialect)) else {
            self.opaque_here(state, "arithmetic brush cannot read");
            return;
        };
        match self.arithmetic_text(state, &pieces) {
            Some(expanded) => self.evaluate(state, &expanded, depth),
            None => self.opaque_here(state, "arithmetic on a value that is not known"),
        }
    }

    fn evaluate(&mut self, state: &mut State, text: &str, depth: u32) {
        if depth > MAX_INDIRECTION {
            self.opaque_here(state, "arithmetic refers to itself too deeply");
            return;
        }
        if too_nested(text) {
            self.opaque_here(state, "arithmetic too large to analyze");
            return;
        }
        match arithmetic::parse(text) {
            Ok(expression) => self.expression(state, &expression, depth),
            Err(_) => self.opaque_here(state, "arithmetic brush cannot parse"),
        }
    }

    fn expression(&mut self, state: &mut State, expression: &ArithmeticExpr, depth: u32) {
        match expression {
            ArithmeticExpr::Literal(_) => {}
            ArithmeticExpr::Reference(target) => self.reference(state, target, depth),
            ArithmeticExpr::UnaryOp(_, operand) => self.expression(state, operand, depth),
            // The right side of `&&` and `||` runs only on some paths.
            ArithmeticExpr::BinaryOp(
                BinaryOperator::LogicalAnd | BinaryOperator::LogicalOr,
                left,
                right,
            ) => {
                self.expression(state, left, depth);
                self.perhaps(state, |walker, state| {
                    walker.expression(state, right, depth);
                });
            }
            ArithmeticExpr::BinaryOp(_, left, right) => {
                self.expression(state, left, depth);
                self.expression(state, right, depth);
            }
            ArithmeticExpr::Conditional(condition, then, otherwise) => {
                self.expression(state, condition, depth);
                self.perhaps(state, |walker, state| walker.expression(state, then, depth));
                self.perhaps(state, |walker, state| {
                    walker.expression(state, otherwise, depth);
                });
            }
            ArithmeticExpr::Assignment(target, value) => {
                self.expression(state, value, depth);
                self.assign(state, target, depth);
            }
            ArithmeticExpr::BinaryAssignment(_, target, value) => {
                self.reference(state, target, depth);
                self.expression(state, value, depth);
                self.assign(state, target, depth);
            }
            ArithmeticExpr::UnaryAssignment(_, target) => {
                self.reference(state, target, depth);
                self.assign(state, target, depth);
            }
        }
    }

    /// Walks code that may or may not run, leaving whatever it changes unknown.
    pub(super) fn perhaps(&mut self, state: &mut State, part: impl FnOnce(&mut Self, &mut State)) {
        let mut ran = state.clone();
        part(self, &mut ran);
        if let Some((joined, _)) = State::join(&[state.clone(), ran]) {
            *state = joined;
        }
    }

    /// Reads a variable in arithmetic, which evaluates its value as an expression.
    fn reference(&mut self, state: &mut State, target: &ArithmeticTarget, depth: u32) {
        match target {
            ArithmeticTarget::Variable(name) => match self.var(state, name) {
                Value::Unset | Value::Integer => {}
                Value::Literal(text)
                    if text.trim().is_empty() || text.trim().parse::<i64>().is_ok() => {}
                // bash expands a value's substitutions before evaluating it.
                Value::Literal(text) => self.arithmetic_at(state, &text, depth + 1),
                Value::Unknown => {
                    self.opaque_here(state, "arithmetic evaluates a value that is not known");
                }
            },
            // Array elements are not tracked, so their values are unknown code.
            ArithmeticTarget::ArrayElement(_, index) => {
                self.expression(state, index, depth);
                self.opaque_here(
                    state,
                    "arithmetic evaluates an array element that is not known",
                );
            }
        }
    }

    fn assign(&mut self, state: &mut State, target: &ArithmeticTarget, depth: u32) {
        match target {
            ArithmeticTarget::Variable(name) => state.set_var(name, Value::Integer),
            ArithmeticTarget::ArrayElement(name, index) => {
                self.expression(state, index, depth);
                state.set_var(name, Value::Unknown);
            }
        }
    }

    /// Walks a `[[ … ]]` test, whose arithmetic comparisons evaluate their operands as code.
    ///
    /// The right side of `&&` and `||` runs only on some paths, so the test forks there.
    pub(super) fn extended_test(
        &mut self,
        mut state: State,
        expression: &ExtendedTestExpr,
    ) -> Outcomes {
        match expression {
            ExtendedTestExpr::And(left, right) | ExtendedTestExpr::Or(left, right) => {
                let mut tested = self.extended_test(state, left);
                let skipped = tested.take_returning();
                for state in skipped.clone() {
                    tested.add(self.extended_test(state, right));
                }
                tested.add(Outcomes::both(skipped));
                self.limit_outcomes(tested)
            }
            ExtendedTestExpr::Not(inner) | ExtendedTestExpr::Parenthesized(inner) => {
                self.extended_test(state, inner)
            }
            ExtendedTestExpr::UnaryTest(_, operand) => {
                self.expand(&mut state, &operand.value, Mode::Single);
                Outcomes::both(vec![state])
            }
            ExtendedTestExpr::BinaryTest(predicate, left, right) => {
                let arithmetic = matches!(
                    predicate,
                    BinaryPredicate::ArithmeticEqualTo
                        | BinaryPredicate::ArithmeticNotEqualTo
                        | BinaryPredicate::ArithmeticLessThan
                        | BinaryPredicate::ArithmeticLessThanOrEqualTo
                        | BinaryPredicate::ArithmeticGreaterThan
                        | BinaryPredicate::ArithmeticGreaterThanOrEqualTo
                );
                for operand in [left, right] {
                    if !arithmetic {
                        self.expand(&mut state, &operand.value, Mode::Single);
                        continue;
                    }
                    let Ok(pieces) = word::parse(&operand.value, &parse::options(&self.dialect))
                    else {
                        self.opaque_here(&mut state, "an arithmetic comparison brush cannot read");
                        continue;
                    };
                    match self.arithmetic_text(&mut state, &pieces) {
                        Some(text) => self.evaluate(&mut state, &text, 0),
                        None => self.opaque_here(
                            &mut state,
                            "an arithmetic comparison of a value that is not known",
                        ),
                    }
                }
                let mut outcomes = Outcomes::both(vec![state]);
                if self.dialect == Dialect::Zsh
                    && matches!(predicate, BinaryPredicate::StringMatchesRegex)
                {
                    // A match sets zsh's `MATCH` family; a failed one leaves it.
                    for matched in &mut outcomes.ok {
                        for name in ["MATCH", "MBEGIN", "MEND", "match", "mbegin", "mend"] {
                            matched.set_var(name, Value::Unknown);
                        }
                    }
                }
                outcomes
            }
        }
    }
}
