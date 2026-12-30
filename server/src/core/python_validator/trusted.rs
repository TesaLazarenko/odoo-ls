//! Whether the type inferred for an expression is what Python has there. The inference tells more than it knows for sure:
//! a variable of another type in another branch, an attribute that a test assigns, a function that is not annotated.
//! That is good for the completion, not for an error. A type is trusted here when it comes from what is declared: a
//! literal, a field, an annotation, the stubs of the standard library, a constructor, and a variable bound once to such.

use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{Expr, Stmt};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::core::evaluation::EvaluationSymbolPtr;
use crate::core::generics;
use crate::core::known_value::{Bound, ast_of, binding_in};
use crate::core::python_validator::python_types::{text_of, values_of_expr};
use crate::core::symbols::SymbolTable;
use crate::core::symbols::symbol_keys::{SourceFileKey, SymbolKey};
use crate::threads::SessionInfo;

/// The fields whose values are of the type of their class. The others hold what the code gives them (`Binary`, `Json`).
const PLAIN_FIELDS: &[&str] =
    &["Char", "Text", "Html", "Selection", "Integer", "Float", "Monetary", "Date", "Datetime", "Boolean"];

/// How deep the variables and the parts of an expression are followed.
const MAX_DEPTH: usize = 12;

/// Whether the types inferred for all of `exprs`, read in `scope`, are trusted.
pub(super) fn are_trusted(session: &mut SessionInfo, exprs: &[&Expr], scope: SymbolKey) -> bool {
    let Some(file) = session.st().get_file(scope) else {
        return false;
    };
    if !exprs.iter().all(|expr| Reader { file, scope }.is_trusted(session, expr, MAX_DEPTH)) {
        return false;
    }
    !exprs.iter().any(|expr| is_ignored(session, file, expr.end()))
}

/// Whether the line of `end` has `# type: ignore` after it, as for the other type checkers.
pub(super) fn is_ignored(session: &SessionInfo, file: SourceFileKey, end: TextSize) -> bool {
    text_of(session, file, |text| {
        let end = end.to_usize().min(text.len());
        let line = text.get(end..).and_then(|rest| rest.lines().next()).unwrap_or_default();
        line.split('#').skip(1).any(|comment| comment.trim_start().starts_with("type: ignore"))
    })
    .unwrap_or(false)
}

#[derive(Clone, Copy)]
struct Reader {
    file: SourceFileKey,
    scope: SymbolKey,
}

impl Reader {
    fn is_trusted(self, session: &mut SessionInfo, expr: &Expr, depth: usize) -> bool {
        let Some(depth) = depth.checked_sub(1) else {
            return false;
        };
        match expr {
            Expr::BinOp(operation) => {
                self.is_trusted(session, &operation.left, depth) && self.is_trusted(session, &operation.right, depth)
            }
            Expr::UnaryOp(operation) => self.is_trusted(session, &operation.operand, depth),
            Expr::BoolOp(operation) => operation.values.iter().all(|value| self.is_trusted(session, value, depth)),
            Expr::If(ternary) => {
                self.is_trusted(session, &ternary.body, depth) && self.is_trusted(session, &ternary.orelse, depth)
            }
            Expr::Named(named) => self.is_trusted(session, &named.value, depth),
            Expr::Subscript(subscript) => self.is_trusted(session, &subscript.value, depth),
            Expr::Name(name) => self.is_name_trusted(session, expr, &name.id, depth),
            Expr::Attribute(attribute) => {
                self.is_trusted(session, &attribute.value, depth) && self.is_member_trusted(session, &attribute.value, &attribute.attr)
            }
            Expr::Call(call) => self.is_call_trusted(session, &call.func, depth),
            Expr::Lambda(_) | Expr::Await(_) | Expr::Yield(_) | Expr::YieldFrom(_) | Expr::Starred(_) => false,
            // literals and displays
            _ => true,
        }
    }

    fn types(self, session: &mut SessionInfo, expr: &Expr) -> Vec<EvaluationSymbolPtr> {
        let evals = values_of_expr(session, expr, self.scope);
        let mut types = vec![];
        for eval in evals {
            let ptr = eval.symbol.get_symbol(session, None, &mut vec![], Some(self.scope));
            types.extend(SymbolTable::follow_ref(&ptr, session, None, false, false, None, None));
        }
        types
    }

    fn is_name_trusted(self, session: &mut SessionInfo, expr: &Expr, name: &str, depth: usize) -> bool {
        let position = expr.start().to_u32();
        // the scope of a lambda or a comprehension is not that of the statement
        let scope = session.st().get_scope_symbol(self.file, position, false);
        let symbols = SymbolTable::infer_name(session.sync_odoo, scope, name, Some(position)).symbols;
        // `if text is not None: ...`: the name is bound where it was before
        let is_narrowed = symbols.iter().any(|&symbol| session.st().is_narrowing_symbol(symbol));
        let symbols: Vec<SymbolKey> = match is_narrowed {
            true => {
                let declared: Vec<SymbolKey> = session.st().declared_symbols(&symbols).into_iter().collect();
                if !declared.iter().all(|&symbol| self.is_only_checked_for_none(session, scope, symbol, name)) {
                    return false;
                }
                declared
            }
            false => symbols.to_vec(),
        };
        let [symbol] = symbols[..] else {
            return false;
        };
        let resolved = generics::resolve_imports(session, symbol);
        let SymbolKey::Variable(variable) = resolved else {
            return true;
        };
        // `from odoo.http import request`
        if name == "request" && session.st().find_module(resolved).is_none() {
            return true;
        }
        if resolved != symbol {
            return is_in_stub(session, resolved);
        }
        let Some(file) = session.st().get_file(resolved) else {
            return false;
        };
        if file != self.file {
            return is_in_stub(session, resolved);
        }
        // bound once in its scope (`x += y` in the body of a class is no binding of its own)
        let Some(owner) = session.st().parent(resolved) else {
            return false;
        };
        if matches!(owner, SymbolKey::Class(_)) {
            return false;
        }
        let count = session.st().all_symbols(owner).into_iter().filter(|&other| session.st().name(other) == name && !(is_narrowed && session.st().is_narrowing_symbol(other))).count();
        if count != 1 {
            return false;
        }
        match binding_in(session, file, session.st()[variable].range.start()) {
            Some(Bound::Value(value) | Bound::Item(value)) => {
                let scope = session.st().get_scope_symbol(file, value.start().to_u32(), false);
                Reader { file, scope }.is_trusted(session, &value, depth)
            }
            Some(Bound::Typed) => true,
            _ => false,
        }
    }

    /// Whether all that narrows `name`, bound as `symbol`, are plain checks (`if x is not None`, `if not x`) in the scope
    /// itself. `isinstance` may tell another class than the declared one (`Number` for an `int`), a function inside runs
    /// at another time, and what a `try` or a `with` had checked may not hold after an exception.
    fn is_only_checked_for_none(self, session: &mut SessionInfo, scope: SymbolKey, symbol: SymbolKey, name: &str) -> bool {
        if session.st().parent(symbol) != Some(scope) {
            return false;
        }
        let mut checks: Vec<TextRange> = vec![];
        for other in session.st().all_symbols(scope) {
            if let SymbolKey::Variable(variable) = other
                && session.st().name(other) == name
            {
                // `x += y` may give another type
                if session.st()[variable].augmented_from.is_some() {
                    return false;
                }
                checks.extend(session.st()[variable].narrowing_check_range);
            }
        }
        let is_plain = text_of(session, self.file, |text| {
            // the range is of the name: neither `isinstance(x`, `type(x` nor `match x`
            checks.iter().all(|check| {
                let before = text.get(..check.start().to_usize()).unwrap_or_default().trim_end();
                let is_argument = before.strip_suffix(['(', ',']).is_some_and(|rest| rest.ends_with(|c: char| c.is_alphanumeric() || c == '_'));
                !is_argument && !before.ends_with("match")
            })
        });
        if is_plain != Some(true) {
            return false;
        }
        let Some(ast) = ast_of(session, self.file) else {
            return false;
        };
        let mut finder = InTry { checks, found: false };
        finder.visit_body(ast.get_stmts());
        !finder.found
    }

    /// Whether the member `name` of the values of `base` says its type.
    fn is_member_trusted(self, session: &mut SessionInfo, base: &Expr, name: &str) -> bool {
        let bases = self.types(session, base);
        if bases.is_empty() {
            return false;
        }
        for ptr in bases {
            if matches!(ptr, EvaluationSymbolPtr::NONE) {
                continue;
            }
            let Some(symbol) = ptr.upgrade_weak(session.st()) else {
                return false;
            };
            if is_in_stub(session, symbol) || !matches!(symbol, SymbolKey::Class(_)) {
                continue;
            }
            let is_model = matches!(symbol, SymbolKey::Class(class) if session.st()[class]._model.is_some());
            if is_model && name == "env" {
                continue;
            }
            let (members, _) = SymbolTable::get_member_symbol(session, symbol, name, None, false, false, false, false, false);
            if members.is_empty() {
                return false;
            }
            for member in members {
                let is_said = match member {
                    SymbolKey::Function(function) => {
                        !session.st()[function].is_property || session.st()[function].returns_range.is_some()
                    }
                    SymbolKey::Class(_) => true,
                    SymbolKey::Variable(_) => {
                        is_in_stub(session, member)
                            || SymbolTable::is_specific_field(session, member, PLAIN_FIELDS)
                            || (is_model
                                && SymbolTable::is_specific_field(session, member, &["Many2one", "One2many", "Many2many"]))
                    }
                    _ => false,
                };
                if !is_said {
                    return false;
                }
            }
        }
        true
    }

    /// Whether the function `callee` says what it returns.
    fn is_call_trusted(self, session: &mut SessionInfo, callee: &Expr, depth: usize) -> bool {
        if matches!(callee, Expr::Name(name) if name.id == "super") || !self.is_trusted(session, callee, depth) {
            return false;
        }
        let functions = self.types(session, callee);
        !functions.is_empty()
            && functions.into_iter().all(|function| match function.upgrade_weak(session.st()) {
                Some(SymbolKey::Class(class)) => function.get_weak().instance == Some(false) && !session.st()[class].uncertain_decorators,
                Some(SymbolKey::Function(function)) => {
                    let is_of_orm = session.st().find_module(function).is_none() && is_record_method(session, function.into());
                    is_in_stub(session, function.into()) || session.st()[function].returns_range.is_some() || is_of_orm
                }
                _ => false,
            })
    }
}

/// The methods of the ORM that give records of the model they are called on.
fn is_record_method(session: &SessionInfo, function: SymbolKey) -> bool {
    matches!(
        session.st().name(function).as_str(),
        "browse" | "search" | "create" | "new" | "copy" | "sudo" | "with_context" | "with_user" | "with_company" | "with_env"
            | "exists" | "filtered" | "filtered_domain" | "sorted" | "ensure_one" | "with_prefetch" | "ref"
    )
}

fn is_in_stub(session: &SessionInfo, symbol: SymbolKey) -> bool {
    session.st().get_file(symbol).is_some_and(|file| session.st().file_path(file).ends_with(".pyi"))
}

/// Whether one of `checks` is in a `try` or a `with`, or a function inside binds a name of the outer one (`nonlocal`).
struct InTry {
    checks: Vec<TextRange>,
    found: bool,
}

impl<'a> Visitor<'a> for InTry {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        let holds = self.checks.iter().any(|check| stmt.range().contains_range(*check));
        self.found |= holds && matches!(stmt, Stmt::Try(_) | Stmt::With(_)) || matches!(stmt, Stmt::Nonlocal(_));
        if !self.found && (holds || matches!(stmt, Stmt::FunctionDef(_))) {
            visitor::walk_stmt(self, stmt);
        }
    }

    fn visit_expr(&mut self, _: &'a Expr) {}
}
