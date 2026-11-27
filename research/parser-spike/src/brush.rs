//! brush-parser: parse, and print the tree as an s-expression with each word
//! split into its quoted and expanded pieces.

use brush_parser::ast::{
    AndOr, Assignment, AssignmentName, AssignmentValue, CaseItemPostAction, Command,
    CommandPrefixOrSuffixItem, CompoundCommand, CompoundList, ElseClause, ExtendedTestExpr,
    IoFileRedirectTarget, IoRedirect, Pipeline, Program, SeparatorOperator, Word,
};
use brush_parser::word::{self, WordPiece, WordPieceWithSource};
use brush_parser::{Parser, ParserOptions};

/// bash's defaults for a non-interactive shell: extglob is off.
fn options() -> ParserOptions {
    ParserOptions {
        enable_extended_globbing: false,
        ..ParserOptions::default()
    }
}

pub fn parse(source: &str) -> Result<Program, String> {
    Parser::new(source.as_bytes(), &options())
        .parse_program()
        .map_err(|e| e.to_string())
}

pub fn sexp(source: &str) -> Result<String, String> {
    let program = parse(source)?;
    // One list for the whole program: bash's reprint puts commands written on
    // one line on lines of their own.
    let items = program
        .complete_commands
        .into_iter()
        .flat_map(|c| c.0)
        .collect();
    let mut out = String::new();
    list(&CompoundList(items), &mut out);
    Ok(out)
}

fn list(list: &CompoundList, out: &mut String) {
    out.push_str("(list");
    for item in &list.0 {
        out.push(' ');
        let and_or = &item.0;
        if and_or.additional.is_empty() {
            pipeline(&and_or.first, out);
        } else {
            out.push_str("(andor ");
            pipeline(&and_or.first, out);
            for next in &and_or.additional {
                let (op, p) = match next {
                    AndOr::And(p) => ("&&", p),
                    AndOr::Or(p) => ("||", p),
                };
                out.push_str(&format!(" {op} "));
                pipeline(p, out);
            }
            out.push(')');
        }
        if matches!(item.1, SeparatorOperator::Async) {
            out.push_str(" &");
        }
    }
    out.push(')');
}

fn pipeline(p: &Pipeline, out: &mut String) {
    if p.seq.len() == 1 && !p.bang && p.timed.is_none() {
        return command(&p.seq[0], out);
    }
    out.push_str("(pipe");
    if p.bang {
        out.push_str(" !");
    }
    if p.timed.is_some() {
        out.push_str(" time");
    }
    for c in &p.seq {
        out.push(' ');
        command(c, out);
    }
    out.push(')');
}

fn command(c: &Command, out: &mut String) {
    match c {
        Command::Simple(simple) => {
            out.push_str("(cmd");
            // Words before redirections, the order bash prints them in.
            let prefix = simple.prefix.iter().flat_map(|p| &p.0);
            let suffix = simple.suffix.iter().flat_map(|s| &s.0);
            let is_redirect = |item: &&CommandPrefixOrSuffixItem| {
                matches!(item, CommandPrefixOrSuffixItem::IoRedirect(_))
            };
            for item in prefix.clone().filter(|i| !is_redirect(i)) {
                out.push(' ');
                prefix_or_suffix(item, out);
            }
            if let Some(name) = &simple.word_or_name {
                out.push(' ');
                word_sexp(name, out);
            }
            for item in suffix.clone().filter(|i| !is_redirect(i)) {
                out.push(' ');
                prefix_or_suffix(item, out);
            }
            for item in prefix.chain(suffix).filter(is_redirect) {
                out.push(' ');
                prefix_or_suffix(item, out);
            }
            out.push(')');
        }
        Command::Compound(compound, redirects) => {
            compound_command(compound, out);
            for r in redirects.iter().flat_map(|r| &r.0) {
                out.push(' ');
                redirect(r, out);
            }
        }
        Command::Function(f) => {
            out.push_str(&format!("(function {} ", f.fname.value));
            compound_command(&f.body.0, out);
            for r in f.body.1.iter().flat_map(|r| &r.0) {
                out.push(' ');
                redirect(r, out);
            }
            out.push(')');
        }
    }
}

fn compound_command(c: &CompoundCommand, out: &mut String) {
    match c {
        CompoundCommand::BraceGroup(g) => wrap("group", &g.list, out),
        CompoundCommand::Subshell(s) => wrap("subshell", &s.list, out),
        CompoundCommand::ForClause(f) => {
            out.push_str(&format!("(for {}", f.variable_name));
            if let Some(values) = &f.values {
                out.push_str(" (in");
                for w in values {
                    out.push(' ');
                    word_sexp(w, out);
                }
                out.push(')');
            }
            out.push(' ');
            list(&f.body.list, out);
            out.push(')');
        }
        CompoundCommand::ArithmeticForClause(f) => {
            let part = |e: &Option<brush_parser::ast::UnexpandedArithmeticExpr>| {
                e.as_ref().map_or(String::new(), |e| e.value.clone())
            };
            out.push_str(&format!(
                "(arith-for {:?} {:?} {:?} ",
                part(&f.initializer),
                part(&f.condition),
                part(&f.updater)
            ));
            list(&f.body.list, out);
            out.push(')');
        }
        CompoundCommand::CaseClause(c) => {
            out.push_str("(case ");
            word_sexp(&c.value, out);
            for item in &c.cases {
                out.push_str(" (pattern (");
                for (i, p) in item.patterns.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    word_sexp(p, out);
                }
                out.push_str(") ");
                match &item.cmd {
                    Some(body) => list(body, out),
                    None => out.push_str("(list)"),
                }
                out.push_str(match item.post_action {
                    CaseItemPostAction::ExitCase => " ;;",
                    CaseItemPostAction::UnconditionallyExecuteNextCaseItem => " ;&",
                    CaseItemPostAction::ContinueEvaluatingCases => " ;;&",
                });
                out.push(')');
            }
            out.push(')');
        }
        CompoundCommand::IfClause(i) => {
            if_clause(
                &i.condition,
                &i.then,
                i.elses.as_deref().unwrap_or_default(),
                out,
            );
        }
        CompoundCommand::WhileClause(w) | CompoundCommand::UntilClause(w) => {
            let kind = if matches!(c, CompoundCommand::WhileClause(_)) {
                "while"
            } else {
                "until"
            };
            out.push_str(&format!("({kind} "));
            list(&w.0, out);
            out.push(' ');
            list(&w.1.list, out);
            out.push(')');
        }
        CompoundCommand::Coprocess(c) => {
            // An unnamed coprocess is named COPROC.
            let name = c.name.as_ref().map_or("COPROC", |n| n.value.as_str());
            out.push_str(&format!("(coproc {name} "));
            command(&c.body, out);
            out.push(')');
        }
        CompoundCommand::Arithmetic(a) => out.push_str(&format!("(arith {:?})", a.expr.value)),
        CompoundCommand::ExtendedTest(t) => {
            out.push_str("(cond ");
            test_expr(&t.expr, out);
            out.push(')');
        }
    }
}

/// `elif` prints as an `if` inside `else`, the way bash reprints it.
fn if_clause(
    condition: &CompoundList,
    then: &CompoundList,
    elses: &[ElseClause],
    out: &mut String,
) {
    out.push_str("(if ");
    list(condition, out);
    out.push(' ');
    list(then, out);
    if let Some((first, rest)) = elses.split_first() {
        out.push_str(" (else ");
        match &first.condition {
            Some(cond) => {
                out.push_str("(list ");
                if_clause(cond, &first.body, rest, out);
                out.push(')');
            }
            None => list(&first.body, out),
        }
        out.push(')');
    }
    out.push(')');
}

fn wrap(kind: &str, body: &CompoundList, out: &mut String) {
    out.push_str(&format!("({kind} "));
    list(body, out);
    out.push(')');
}

fn test_expr(e: &ExtendedTestExpr, out: &mut String) {
    match e {
        ExtendedTestExpr::And(a, b) | ExtendedTestExpr::Or(a, b) => {
            let op = if matches!(e, ExtendedTestExpr::And(..)) {
                "&&"
            } else {
                "||"
            };
            out.push_str(&format!("({op} "));
            test_expr(a, out);
            out.push(' ');
            test_expr(b, out);
            out.push(')');
        }
        ExtendedTestExpr::Not(a) => {
            out.push_str("(! ");
            test_expr(a, out);
            out.push(')');
        }
        ExtendedTestExpr::Parenthesized(a) => test_expr(a, out),
        ExtendedTestExpr::UnaryTest(pred, w) => {
            out.push_str(&format!("({pred:?} "));
            word_sexp(w, out);
            out.push(')');
        }
        ExtendedTestExpr::BinaryTest(pred, a, b) => {
            out.push_str(&format!("({pred:?} "));
            word_sexp(a, out);
            out.push(' ');
            word_sexp(b, out);
            out.push(')');
        }
    }
}

fn prefix_or_suffix(item: &CommandPrefixOrSuffixItem, out: &mut String) {
    match item {
        CommandPrefixOrSuffixItem::IoRedirect(r) => redirect(r, out),
        CommandPrefixOrSuffixItem::Word(w) => word_sexp(w, out),
        CommandPrefixOrSuffixItem::AssignmentWord(a, _) => assignment(a, out),
        CommandPrefixOrSuffixItem::ProcessSubstitution(kind, sub) => {
            out.push_str(&format!("(procsub {kind} "));
            list(&sub.list, out);
            out.push(')');
        }
    }
}

fn assignment(a: &Assignment, out: &mut String) {
    let name = match &a.name {
        AssignmentName::VariableName(n) => n.clone(),
        AssignmentName::ArrayElementName(n, i) => format!("{n}[{i}]"),
    };
    let op = if a.append { "+=" } else { "=" };
    out.push_str(&format!("(assign {name}{op} "));
    match &a.value {
        AssignmentValue::Scalar(w) => word_sexp(w, out),
        AssignmentValue::Array(items) => {
            out.push_str("(array");
            for (key, value) in items {
                out.push(' ');
                if let Some(key) = key {
                    out.push('[');
                    word_sexp(key, out);
                    out.push_str("]=");
                }
                word_sexp(value, out);
            }
            out.push(')');
        }
    }
    out.push(')');
}

fn redirect(r: &IoRedirect, out: &mut String) {
    let fd = |fd: &Option<i32>| fd.map_or(String::new(), |fd| fd.to_string());
    match r {
        IoRedirect::File(n, kind, target) => {
            out.push_str(&format!("(redirect {}{kind} ", fd(n)));
            match target {
                IoFileRedirectTarget::Filename(w) | IoFileRedirectTarget::Duplicate(w) => {
                    word_sexp(w, out);
                }
                IoFileRedirectTarget::Fd(n) => out.push_str(&n.to_string()),
                IoFileRedirectTarget::ProcessSubstitution(kind, sub) => {
                    out.push_str(&format!("(procsub {kind} "));
                    list(&sub.list, out);
                    out.push(')');
                }
            }
            out.push(')');
        }
        IoRedirect::HereDocument(n, doc) => {
            let op = if doc.remove_tabs { "<<-" } else { "<<" };
            out.push_str(&format!(
                "(heredoc {}{op} {:?} expand={} ",
                fd(n),
                doc.here_end.value,
                doc.requires_expansion
            ));
            // An expanding body is double-quote-like text: show its pieces.
            if doc.requires_expansion {
                match word::parse_heredoc(&doc.doc.value, &options()) {
                    Ok(pieces) => pieces_sexp(&pieces, out),
                    Err(e) => out.push_str(&format!("(word-error {e})")),
                }
            } else {
                out.push_str(&format!("{:?}", doc.doc.value));
            }
            out.push(')');
        }
        IoRedirect::HereString(n, w) => {
            out.push_str(&format!("(herestring {}<<< ", fd(n)));
            word_sexp(w, out);
            out.push(')');
        }
        IoRedirect::OutputAndError(w, append) => {
            out.push_str(if *append {
                "(redirect &>> "
            } else {
                "(redirect &> "
            });
            word_sexp(w, out);
            out.push(')');
        }
    }
}

/// A word as its pieces: `(w "lit" (sq "…") (dq …) (param …) (cmdsub (list …)))`.
pub fn word_sexp(w: &Word, out: &mut String) {
    match word::parse(&w.value, &options()) {
        Ok(pieces) => {
            out.push_str("(w");
            for p in &pieces {
                out.push(' ');
                piece(p, out);
            }
            out.push(')');
        }
        Err(e) => out.push_str(&format!("(word-error {:?} {e})", w.value)),
    }
}

fn pieces_sexp(pieces: &[WordPieceWithSource], out: &mut String) {
    out.push('(');
    for (i, p) in pieces.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        piece(p, out);
    }
    out.push(')');
}

fn piece(p: &WordPieceWithSource, out: &mut String) {
    match &p.piece {
        WordPiece::Text(t) => out.push_str(&format!("{t:?}")),
        WordPiece::SingleQuotedText(t) => out.push_str(&format!("(sq {t:?})")),
        // bash decodes `$'…'` while parsing and reprints it single-quoted.
        WordPiece::AnsiCQuotedText(t) if !t.contains(['\\', '\'']) => {
            out.push_str(&format!("(sq {t:?})"));
        }
        WordPiece::AnsiCQuotedText(t) => out.push_str(&format!("(ansi-c {t:?})")),
        WordPiece::DoubleQuotedSequence(ps) | WordPiece::GettextDoubleQuotedSequence(ps) => {
            out.push_str("(dq ");
            pieces_sexp(ps, out);
            out.push(')');
        }
        WordPiece::TildeExpansion(t) => out.push_str(&format!("(tilde {t:?})")),
        WordPiece::ParameterExpansion(e) => {
            out.push_str(&format!("(param {})", format!("{e:?}").replace(' ', "")));
        }
        WordPiece::CommandSubstitution(body) | WordPiece::BackquotedCommandSubstitution(body) => {
            let kind = if matches!(p.piece, WordPiece::CommandSubstitution(_)) {
                "cmdsub"
            } else {
                "backquote"
            };
            // The body is text: the walk parses it again, as here.
            match sexp(body) {
                Ok(tree) => out.push_str(&format!("({kind} {tree})")),
                Err(e) => out.push_str(&format!("({kind}-error {body:?} {e})")),
            }
        }
        WordPiece::EscapeSequence(s) => out.push_str(&format!("(escape {s:?})")),
        WordPiece::ArithmeticExpression(e) => out.push_str(&format!("(arith {:?})", e.value)),
    }
}
