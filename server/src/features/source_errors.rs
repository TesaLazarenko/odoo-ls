//! Errors of a Python file that its text alone tells: a name that nothing defines, a variable read before it is assigned,
//! code that never runs, a method defined twice, an `assert` of a tuple. Nothing is evaluated.

use std::cell::OnceCell;
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{ExceptHandler, Expr, Stmt, UnaryOp};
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
    /// `work()` of an `async def work()`, without `await`.
    NotAwaited(String),
    /// `if check:` of a function `check`.
    AlwaysTrue(String),
    /// A function that returns a value on some of its paths only, and is declared to return one.
    MayEnd(String),
    /// A name declared `Final` that is bound again.
    FinalAssigned(String),
}

/// The errors of the file, in the order of their kinds.
pub fn source_errors(stmts: &[Stmt], text: &str, scopes: &OnceCell<PythonScopes>) -> Vec<(TextRange, SourceError)> {
    let mut statements = Statements::default();
    statements.visit_all(stmts);
    let scopes = scopes.get_or_init(|| PythonScopes::names_of(stmts, text));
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
    // the names that the file binds once, to a function or a class
    let mut bindings: HashMap<&str, usize> = HashMap::default();
    for occurrence in scopes.occurrences().filter(|occurrence| occurrence.binds) {
        *bindings.entry(&occurrence.name).or_default() += 1;
    }
    let is_only = |name: &str| bindings.get(name) == Some(&1);
    for (range, name, is_method) in statements.dropped_calls {
        if statements.coroutines.contains(&(name.clone(), is_method)) && is_only(&name) {
            errors.push((range, SourceError::NotAwaited(name)));
        }
    }
    for (range, name) in statements.conditions {
        if statements.functions.contains(&name) && is_only(&name) {
            errors.push((range, SourceError::AlwaysTrue(name)));
        }
    }
    for (range, name) in statements.calls {
        if let Some(method) = statements.abstract_classes.get(&name)
            && is_only(&name)
            && !is_in(&statements.guarded, range.start())
        {
            errors.push((range, SourceError::Refused(format!("'{name}' is abstract, '{method}' is not implemented"))));
        }
    }
    for declared in scopes.occurrences().filter(|occurrence| occurrence.binds && statements.finals.contains(&occurrence.range)) {
        let scope = scopes.binding(declared);
        for other in scopes.occurrences() {
            if other.binds && other.name == declared.name && other.range.start() > declared.range.start() && scopes.binding(other) == scope {
                errors.push((other.range, SourceError::FinalAssigned(other.name.clone())));
            }
        }
    }
    errors
}

/// Whether the annotation says that a value is always returned.
fn says_value(annotation: &Expr) -> bool {
    match annotation {
        Expr::Name(name) => !matches!(name.id.as_str(), "None" | "Any" | "NoReturn" | "Never" | "object" | "Optional" | "Generator" | "Iterator" | "Iterable"),
        Expr::Attribute(attribute) => !matches!(attribute.attr.as_str(), "Any" | "NoReturn" | "Never" | "Optional" | "Generator" | "Iterator" | "Iterable"),
        Expr::Subscript(subscript) => says_value(&subscript.value) && !is_named(&subscript.value, "Union"),
        Expr::BinOp(union) => says_value(&union.left) && says_value(&union.right),
        // a string may hold anything
        _ => false,
    }
}

/// `name` or `module.name`
fn is_named(expr: &Expr, name: &str) -> bool {
    match expr {
        Expr::Name(read) => read.id.as_str() == name,
        Expr::Attribute(attribute) => attribute.attr.as_str() == name,
        _ => false,
    }
}

/// Whether the run may come to the end of `body`. When that is not told, it does not.
fn may_end(body: &[Stmt]) -> bool {
    !body.iter().any(|stmt| match stmt {
        Stmt::Return(_) | Stmt::Raise(_) | Stmt::Continue(_) | Stmt::Break(_) | Stmt::Match(_) => true,
        Stmt::If(if_) => {
            let has_else = if_.elif_else_clauses.last().is_some_and(|clause| clause.test.is_none());
            has_else && !may_end(&if_.body) && if_.elif_else_clauses.iter().all(|clause| !may_end(&clause.body))
        }
        Stmt::With(with) => !may_end(&with.body),
        Stmt::Try(try_) => {
            let handlers = try_.handlers.iter().all(|ExceptHandler::ExceptHandler(handler)| !may_end(&handler.body));
            (!try_.finalbody.is_empty() && !may_end(&try_.finalbody)) || (handlers && (!may_end(&try_.body) || (!try_.orelse.is_empty() && !may_end(&try_.orelse))))
        }
        Stmt::While(while_) => matches!(&*while_.test, Expr::BooleanLiteral(value) if value.value) || matches!(&*while_.test, Expr::NumberLiteral(_)),
        Stmt::Assert(assert) => matches!(&*assert.test, Expr::BooleanLiteral(value) if !value.value),
        Stmt::Expr(expr) => matches!(&*expr.value, Expr::Call(call) if ["exit", "_exit", "abort", "fail", "error", "skipTest", "assert_never"]
            .iter().any(|name| is_named(&call.func, name))),
        _ => false,
    })
}

/// What the `return` statements of a function give, without the functions in it.
#[derive(Default)]
struct Returns {
    gives_value: bool,
    is_generator: bool,
}

impl<'a> Visitor<'a> for Returns {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(_) | Stmt::ClassDef(_) => return,
            Stmt::Return(return_) => self.gives_value |= return_.value.is_some(),
            _ => {}
        }
        visitor::walk_stmt(self, stmt);
    }
    fn visit_expr(&mut self, expr: &'a Expr) {
        self.is_generator |= matches!(expr, Expr::Yield(_) | Expr::YieldFrom(_));
        if !expr.is_lambda_expr() {
            visitor::walk_expr(self, expr);
        }
    }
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
    functions: HashSet<String>,
    /// The names of `async def`, with whether they are methods.
    coroutines: HashSet<(String, bool)>,
    /// The classes with a base `ABC` and an abstract method of their own.
    abstract_classes: HashMap<String, String>,
    /// The calls of names, and those whose result nothing takes (`self.name()` too).
    calls: Vec<(TextRange, String)>,
    dropped_calls: Vec<(TextRange, String, bool)>,
    /// The names that are conditions.
    conditions: Vec<(TextRange, String)>,
    /// `NAME: Final = value`
    finals: HashSet<TextRange>,
}

impl Statements {
    fn visit_all(&mut self, body: &[Stmt]) {
        self.check_body(body);
        for stmt in body {
            self.visit_stmt(stmt);
        }
    }

    /// `check`, `not check`, `check and other` as a condition
    fn add_condition(&mut self, test: &Expr) {
        match test {
            Expr::Name(name) => self.conditions.push((name.range, name.id.to_string())),
            Expr::UnaryOp(operation) if operation.op == UnaryOp::Not => self.add_condition(&operation.operand),
            Expr::BoolOp(operation) => operation.values.iter().for_each(|value| self.add_condition(value)),
            _ => {}
        }
    }

    fn add_definition(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::FunctionDef(function) => {
                if function.decorator_list.is_empty() {
                    self.functions.insert(function.name.to_string());
                }
                let mut returns = Returns::default();
                function.body.iter().for_each(|stmt| returns.visit_stmt(stmt));
                if returns.gives_value && !returns.is_generator
                    && function.returns.as_deref().is_some_and(says_value)
                    && may_end(&function.body)
                {
                    self.errors.push((function.name.range(), SourceError::MayEnd(function.name.to_string())));
                }
                // `async def` with a `yield` gives an iterator
                if function.is_async && function.decorator_list.is_empty() && !returns.is_generator {
                    self.coroutines.insert((function.name.to_string(), false));
                }
            }
            Stmt::ClassDef(class) => {
                let methods = || class.body.iter().filter_map(Stmt::as_function_def_stmt);
                for method in methods().filter(|method| method.is_async && method.decorator_list.is_empty()) {
                    self.coroutines.insert((method.name.to_string(), true));
                }
                let is_abstract = class.bases().iter().any(|base| is_named(base, "ABC"))
                    || class.keywords().iter().any(|keyword| is_named(&keyword.value, "ABCMeta"));
                if is_abstract
                    && let Some(method) = methods().find(|method| {
                        method.decorator_list.iter().any(|decorator| is_named(&decorator.expression, "abstractmethod"))
                    })
                {
                    self.abstract_classes.insert(class.name.to_string(), method.name.to_string());
                }
            }
            Stmt::AnnAssign(assign) if assign.value.is_some() => {
                let is_final = match &*assign.annotation {
                    Expr::Subscript(subscript) => is_named(&subscript.value, "Final"),
                    annotation => is_named(annotation, "Final"),
                };
                if is_final && assign.target.is_name_expr() {
                    self.finals.insert(assign.target.range());
                }
            }
            Stmt::Expr(expr) => {
                if let Expr::Call(call) = &*expr.value {
                    match &*call.func {
                        Expr::Name(name) => self.dropped_calls.push((call.range(), name.id.to_string(), false)),
                        Expr::Attribute(method) if is_named(&method.value, "self") && method.value.is_name_expr() => {
                            self.dropped_calls.push((call.range(), method.attr.to_string(), true));
                        }
                        _ => {}
                    }
                }
            }
            Stmt::If(if_) => {
                self.add_condition(&if_.test);
                if_.elif_else_clauses.iter().filter_map(|clause| clause.test.as_ref()).for_each(|test| self.add_condition(test));
            }
            Stmt::While(while_) => self.add_condition(&while_.test),
            _ => {}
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
        self.add_definition(stmt);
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
        match expr {
            Expr::Call(call) if let Expr::Name(name) = &*call.func => self.calls.push((call.range(), name.id.to_string())),
            Expr::If(ternary) => self.add_condition(&ternary.test),
            _ => {}
        }
        visitor::walk_expr(self, expr);
    }
}
