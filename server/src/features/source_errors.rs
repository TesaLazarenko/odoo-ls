//! Errors of a Python file that its text alone tells: a name that nothing defines, a variable read before it is assigned,
//! code that never runs, a method defined twice, an `assert` of a tuple. Nothing is evaluated.

use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{ExceptHandler, Expr, Stmt};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::core::python_validator::expects_exception;
use crate::features::python_scopes::{NameKind, PythonScopes, ScopeKind};
use crate::utils::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceError {
    /// Nothing of the file defines the name: it is a builtin, or an error.
    Undefined(String),
    /// A local variable of a function is read where no statement before has assigned it.
    ReadBeforeAssigned(String),
    /// After a `return`, a `raise`, a `continue` or a `break`.
    Unreachable,
    /// A function that the same body defines again below, at this position, with no use between.
    DefinedAgain(String, TextSize),
    /// `assert (condition, "message")`
    AssertedTuple,
    /// What Python refuses whatever the values are: `raise "text"`, `with 5:`, `a, b = 1, 2, 3`.
    Refused(String),
}

/// The errors of the file, in the order of their kinds.
pub fn source_errors(stmts: &[Stmt], text: &str) -> Vec<(TextRange, SourceError)> {
    let mut statements = Statements::default();
    statements.visit_all(stmts);
    let scopes = PythonScopes::names_of(stmts, text);
    let mut errors = statements.errors;
    let is_in = |ranges: &[TextRange], start: TextSize| ranges.iter().any(|range| range.contains(start));
    for name in scopes.undefined_names() {
        if !is_in(&statements.guarded, name.range.start()) {
            errors.push((name.range, SourceError::Undefined(name.name.clone())));
        }
    }
    // an annotation written as a string is read twice
    let mut told = HashSet::default();
    errors.retain(|(range, _)| told.insert(*range));
    let mut first_bindings: HashMap<(usize, &str), TextSize> = HashMap::default();
    let mut reads = vec![];
    for occurrence in scopes.occurrences() {
        let Some(scope) = scopes.binding(occurrence) else { continue };
        if scopes.kind(scope) != ScopeKind::Function {
            continue;
        }
        let start = occurrence.range.start();
        if occurrence.binds {
            let first = first_bindings.entry((scope, &occurrence.name)).or_insert(start);
            *first = start.min(*first);
        } else if occurrence.kind == NameKind::Plain && scopes.is_directly_in(occurrence, scope) {
            reads.push((scope, occurrence));
        }
    }
    for (scope, read) in reads {
        let start = read.range.start();
        let name = read.name.as_str();
        let Some(&first) = first_bindings.get(&(scope, name)) else { continue };
        let is_in_loop = statements.loops.iter().any(|range| range.contains(start) && range.contains(first));
        // `x if (x := f()) else y`, `global x`: the order of the text is not that of the run
        if start < first && !is_in_loop && !statements.named.contains(name) && !statements.declared.contains(name)
            && !is_in(&statements.guarded, start) && !is_in(&statements.annotations, start)
        {
            errors.push((read.range, SourceError::ReadBeforeAssigned(name.to_string())));
        }
    }
    errors.retain(|(range, error)| !matches!(error, SourceError::Refused(_)) || !is_in(&statements.guarded, range.start()));
    errors.extend(statements.defined_twice.into_iter().filter_map(|(first, second)| {
        let is_used = scopes.occurrences().any(|occurrence| {
            !occurrence.binds && occurrence.name == first.0 && occurrence.range.start() > first.1.end() && occurrence.range.start() < second.end()
        });
        (!is_used).then_some((first.1, SourceError::DefinedAgain(first.0, second.start())))
    }));
    errors
}

#[derive(Default)]
struct Statements {
    errors: Vec<(TextRange, SourceError)>,
    /// The bodies of a `try` that handles `NameError`, those of `with self.assertRaises(...)`, and the bases of classes.
    guarded: Vec<TextRange>,
    loops: Vec<TextRange>,
    /// What may be evaluated later, or never.
    annotations: Vec<TextRange>,
    /// The names bound by `:=`.
    named: HashSet<String>,
    /// The names of `global`, `nonlocal` and `del`.
    declared: HashSet<String>,
    /// The name of a function with its range, and the range of the next one of that name in the same body.
    defined_twice: Vec<((String, TextRange), TextRange)>,
}

impl Statements {
    fn visit_all(&mut self, body: &[Stmt]) {
        self.check_body(body);
        for stmt in body {
            self.visit_stmt(stmt);
        }
    }

    fn check_body(&mut self, body: &[Stmt]) {
        if let Some(index) = body.iter().position(|stmt| matches!(stmt, Stmt::Return(_) | Stmt::Raise(_) | Stmt::Continue(_) | Stmt::Break(_)))
            && let (Some(next), Some(last)) = (body.get(index + 1), body.last())
            // `return` then `yield` makes a generator of nothing
            && !matches!(next, Stmt::Expr(expr) if matches!(&*expr.value, Expr::Yield(_) | Expr::YieldFrom(_) | Expr::StringLiteral(_)))
        {
            self.errors.push((TextRange::new(next.start(), last.end()), SourceError::Unreachable));
        }
        let mut defined: HashMap<&str, TextRange> = HashMap::default();
        for stmt in body {
            let Stmt::FunctionDef(function) = stmt else { continue };
            // `@x.setter`, `@overload`, `@route`: the decorator keeps the first one
            if !function.decorator_list.is_empty() || function.name.as_str() == "_" {
                defined.remove(function.name.as_str());
                continue;
            }
            if let Some(first) = defined.insert(function.name.as_str(), function.name.range()) {
                self.defined_twice.push(((function.name.to_string(), first), function.name.range()));
            }
        }
    }
}

/// A text or a number.
fn is_plain_literal(expr: &Expr) -> bool {
    matches!(expr, Expr::StringLiteral(_) | Expr::FString(_) | Expr::BytesLiteral(_) | Expr::NumberLiteral(_) | Expr::BooleanLiteral(_))
}

/// How many items a tuple or a list written out has.
fn fixed_items(expr: &Expr) -> Option<usize> {
    let items = match expr {
        Expr::Tuple(tuple) => &tuple.elts,
        Expr::List(list) => &list.elts,
        _ => return None,
    };
    (!items.iter().any(Expr::is_starred_expr)).then_some(items.len())
}

fn handles_name_error(handler: &ExceptHandler) -> bool {
    let ExceptHandler::ExceptHandler(handler) = handler;
    let is_name_error = |expr: &Expr| matches!(expr, Expr::Name(name) if matches!(name.id.as_str(), "NameError" | "UnboundLocalError" | "Exception"));
    match handler.type_.as_deref() {
        None => true,
        Some(Expr::Tuple(types)) => types.iter().any(is_name_error),
        Some(type_) => is_name_error(type_),
    }
}

impl<'a> Visitor<'a> for Statements {
    fn visit_body(&mut self, body: &'a [Stmt]) {
        self.visit_all(body);
    }

    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::Try(try_stmt) if try_stmt.handlers.iter().any(handles_name_error) => {
                self.guarded.extend(try_stmt.body.iter().map(Ranged::range));
            }
            // a base that is not found has its own report (OLS01001)
            Stmt::ClassDef(class) => self.guarded.extend(class.bases().iter().map(Ranged::range)),
            Stmt::For(_) | Stmt::While(_) => self.loops.push(stmt.range()),
            Stmt::Global(global) => self.declared.extend(global.names.iter().map(|name| name.to_string())),
            Stmt::Nonlocal(nonlocal) => self.declared.extend(nonlocal.names.iter().map(|name| name.to_string())),
            Stmt::Delete(delete) => {
                self.declared.extend(delete.targets.iter().filter_map(|target| target.as_name_expr()).map(|name| name.id.to_string()));
            }
            Stmt::Assert(assert) if matches!(&*assert.test, Expr::Tuple(tuple) if !tuple.is_empty()) => {
                self.errors.push((assert.test.range(), SourceError::AssertedTuple));
            }
            Stmt::Raise(raise) if raise.exc.as_deref().is_some_and(is_plain_literal) => {
                self.errors.push((stmt.range(), SourceError::Refused("only an exception can be raised".to_string())));
            }
            Stmt::With(with) => {
                // a test of what the code raises
                if with.items.iter().any(|item| expects_exception(&item.context_expr)) {
                    self.guarded.extend(with.body.iter().map(Ranged::range));
                }
                for item in with.items.iter().filter(|item| is_plain_literal(&item.context_expr)) {
                    self.errors.push((item.context_expr.range(), SourceError::Refused("it is no context manager".to_string())));
                }
            }
            Stmt::Assign(assign) => {
                for target in assign.targets.iter() {
                    if let (Some(names), Some(values)) = (fixed_items(target), fixed_items(&assign.value))
                        && names != values
                    {
                        self.errors.push((assign.value.range(), SourceError::Refused(format!("{values} values for {names} names"))));
                    }
                }
            }
            _ => {}
        }
        visitor::walk_stmt(self, stmt);
    }

    fn visit_annotation(&mut self, annotation: &'a Expr) {
        self.annotations.push(annotation.range());
        visitor::walk_annotation(self, annotation);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::Named(named) = expr
            && let Expr::Name(name) = &*named.target
        {
            self.named.insert(name.id.to_string());
        }
        visitor::walk_expr(self, expr);
    }
}
