//! The values of `Selection` fields: a literal compared with the field of a record (`record.state == "done"`,
//! `record.state in ("draft", "done")`), given to it (`record.state = "done"`, the values of `create` and `write`),
//! or searched in a domain (`("state", "=", "done")`) must be one that a declaration of the field lists.
//!
//! The declarations of all the modules the server knows count, also of those that are not loaded. Nothing is told when
//! one of them has a selection that cannot be read (a method, a function, `related`, a constant that code changes), when
//! a module of `depends` is not found, nor on a field of an abstract model or of one that another model copies and
//! declares again: the methods run on the records of these models too, that may have other values.

use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{CmpOp, Expr, ExprCall, ExprCompare, ExprStringLiteral, Operator, Stmt};
use ruff_text_size::{Ranged, TextSize};

use crate::constants::BuildSteps;
use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::evaluation::{Evaluation, EvaluationSymbolPtr};
use crate::core::evaluation_context::{ContextKey, ContextValue};
use crate::core::known_value::ast_of;
use crate::core::model::{Model, ModelReader};
use crate::core::odoo::{SyncOdoo, Unloaded};
use crate::core::python_validator::record_values::model_name_of;
use crate::core::python_validator::value_types::{has_unknown_value, record_models};
use crate::core::symbols::SymbolTable;
use crate::core::symbols::storage::module_symbol::ModuleSymbol;
use crate::core::symbols::symbol_keys::{ModelSymbolKey, SourceFileKey, SymbolKey};
use crate::threads::SessionInfo;

/// The values of a `Selection` field.
struct Selection {
    values: Vec<String>,
    /// The declarations of the field.
    declarations: Vec<SymbolKey>,
    /// The other files that have the constants the values are read from.
    sources: Vec<SourceFileKey>,
}

/// The `Selection` field `name` of `model`. `None` when it is no such field, or when its values are not all known.
fn selection_of(session: &mut SessionInfo, model: ModelSymbolKey, name: &str) -> Option<Selection> {
    if let ModelSymbolKey::Class(class) = model
        && session.st()[class]._model.as_ref().is_none_or(|data| data.is_abstract)
    {
        return None;
    }
    let declarations =
        SymbolTable::get_member_symbol(session, model.into(), name, None, false, true, false, true, false).0;
    let mut values: Vec<String> = vec![];
    let mut sources = vec![];
    let mut has_base = false;
    for &declaration in &declarations {
        let SymbolKey::Variable(variable) = declaration else {
            return None;
        };
        let evaluations = session.st()[variable].evaluations.clone();
        if evaluations.is_empty() {
            return None;
        }
        for evaluation in evaluations {
            let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            let EvaluationSymbolPtr::WEAK(weak) = &ptr else {
                return None;
            };
            let class = weak.weak.upgrade(session.st())?;
            if !SymbolTable::is_specific_field_class(session, class, &["Selection"]) {
                return None;
            }
            // neither `selection` nor `selection_add`: the values are those of the other declarations
            let Some(ContextValue::STRING(listed)) = weak.context.get(ContextKey::SelectionValues) else {
                continue;
            };
            let listed = listed.as_str();
            has_base |= match listed.chars().next() {
                Some('=') => true,
                Some('+') => false,
                _ => return None,
            };
            if let Some(ContextValue::SYMBOL(source)) = weak.context.get(ContextKey::SelectionSource) {
                sources.extend(source.upgrade(session.st()).and_then(|source| source.as_source_file_key()));
            }
            for value in listed[1..].split('\n') {
                if !values.iter().any(|known| known == value) {
                    values.push(value.to_string());
                }
            }
        }
    }
    if !has_base {
        return None;
    }
    // a class may bind the name to what is not known, which replaces the field
    let bindings =
        SymbolTable::get_member_symbol(session, model.into(), name, None, false, false, false, true, false).0;
    let is_replaced = bindings
        .into_iter()
        .any(|symbol| matches!(symbol, SymbolKey::Variable(variable) if has_unknown_value(session, variable)));
    (!is_replaced).then_some(Selection { values, declarations, sources })
}

/// The string literals `expr` may be.
fn literals<'a>(expr: &'a Expr, found: &mut Vec<&'a ExprStringLiteral>) {
    match expr {
        // an empty string is falsy: no value
        Expr::StringLiteral(literal) if !literal.value.is_empty() => found.push(literal),
        Expr::If(ternary) => {
            literals(&ternary.body, found);
            literals(&ternary.orelse, found);
        }
        Expr::BoolOp(operation) => operation.values.iter().for_each(|value| literals(value, found)),
        _ => {}
    }
}

/// The string literals of `expr`: those it may be, or the items of a literal list, tuple or set.
fn items(expr: &Expr) -> Vec<&ExprStringLiteral> {
    let mut found = vec![];
    match expr {
        Expr::List(list) => list.elts.iter().for_each(|item| literals(item, &mut found)),
        Expr::Tuple(tuple) => tuple.elts.iter().for_each(|item| literals(item, &mut found)),
        Expr::Set(set) => set.elts.iter().for_each(|item| literals(item, &mut found)),
        _ => literals(expr, &mut found),
    }
    found
}

/// The diagnostics of the literals of `value` that the selection field `name` of `model` does not have.
fn check_literals(
    session: &mut SessionInfo,
    model: ModelSymbolKey,
    name: &str,
    found: &[&ExprStringLiteral],
) -> Vec<Diag> {
    if found.is_empty() {
        return vec![];
    }
    let Some(Selection { values, declarations, sources }) = selection_of(session, model, name) else {
        return vec![];
    };
    let Some(model_name) = model_name_of(session, model) else {
        return vec![];
    };
    let Some(file) = ModelReader::current_file(session) else {
        return vec![];
    };
    for source in sources {
        session.st_mut().add_dependency(file, source, BuildSteps::VALIDATION, BuildSteps::ARCH_EVAL);
    }
    let unknown: Vec<_> =
        found.iter().filter(|literal| !values.iter().any(|value| value == literal.value.to_str())).collect();
    let st = session.st();
    let module = st.find_module(file);
    let is_out_of_dependencies = |declaration: &SymbolKey| match (module, st.find_module(*declaration)) {
        (Some(module), Some(other)) => !ModuleSymbol::is_in_deps(st, module, &st[other].dir_name),
        _ => false,
    };
    if !unknown.is_empty() || declarations.iter().any(is_out_of_dependencies) {
        ModelReader::note_out_of_dependencies(session, model.into(), name);
    }
    if unknown.is_empty() {
        return vec![];
    }
    // a module that this one depends on is not found: it may add the value
    let st = session.st();
    if module.is_some_and(|module| {
        st[module].get_all_depends().iter().any(|depend| !st.module_depends.contains_key(depend))
    }) {
        return vec![];
    }
    let copied = session.model_mgr().get_model_key(&model_name);
    if copied.is_some_and(|model| Model::is_declared_by_a_copy(session, model, name)) {
        return vec![];
    }
    // one that is not loaded may add it too
    if SyncOdoo::defer_to_unloaded(session, Unloaded::Member { model: &model_name, name }, file, BuildSteps::ARCH_EVAL)
    {
        return vec![];
    }
    unknown
        .into_iter()
        .filter_map(|literal| {
            let value = literal.value.to_str();
            let diagnostic =
                create_diag(session, DiagnosticCode::OLS03035, &[value, name, &model_name], literal.range())?;
            Some(diagnostic.with_suggestions(value, values.iter().cloned()))
        })
        .collect()
}

/// The diagnostics of `value` given to the field `name` of `model`.
pub(super) fn check_given(session: &mut SessionInfo, model: ModelSymbolKey, name: &str, value: &Expr) -> Vec<Diag> {
    let mut found = vec![];
    literals(value, &mut found);
    check_literals(session, model, name, &found)
}

/// The diagnostics of the domain leaf `(name, operator, value)`, `name` being a field of `model`.
pub(crate) fn check_searched(
    session: &mut SessionInfo,
    model: ModelSymbolKey,
    name: &str,
    operator: &Expr,
    value: &Expr,
) -> Vec<Diag> {
    let Expr::StringLiteral(operator) = operator else {
        return vec![];
    };
    if !["=", "!=", "=?", "in", "not in"].contains(&operator.value.to_str()) {
        return vec![];
    }
    check_literals(session, model, name, &items(value))
}

/// The diagnostics of the comparisons of `compare` between the field of records and literals.
pub(crate) fn check_comparison(
    session: &mut SessionInfo,
    compare: &ExprCompare,
    scope: SymbolKey,
    max_infer: TextSize,
) -> Vec<Diag> {
    let mut diagnostics = vec![];
    for (index, (operator, right)) in compare.ops.iter().zip(compare.comparators()).enumerate() {
        let left = match index {
            0 => compare.first_operand(),
            _ => &compare.comparators()[index - 1],
        };
        let (field, found) = match (operator, left, right) {
            (CmpOp::Eq | CmpOp::NotEq, Expr::Attribute(field), Expr::StringLiteral(_)) => (field, items(right)),
            (CmpOp::Eq | CmpOp::NotEq, Expr::StringLiteral(_), Expr::Attribute(field)) => (field, items(left)),
            (CmpOp::In | CmpOp::NotIn, Expr::Attribute(field), Expr::List(_) | Expr::Tuple(_) | Expr::Set(_)) => {
                (field, items(right))
            }
            _ => continue,
        };
        // fields have no such names
        if found.is_empty() || field.attr.starts_with('_') {
            continue;
        }
        let Some(models) = record_models(session, &field.value, scope, max_infer) else {
            continue;
        };
        // several models: each of them lacks the value
        let mut of_models = models.into_iter().map(|model| check_literals(session, model, &field.attr, &found));
        let Some(mut of_first) = of_models.next() else {
            continue;
        };
        let others: Vec<Vec<Diag>> = of_models.collect();
        of_first.retain(|diag| others.iter().all(|other| other.iter().any(|same| same.range() == diag.range())));
        diagnostics.extend(of_first);
    }
    diagnostics
}

/// What the arguments of one declaration of a `Selection` field say of its values (`ContextKey::SelectionValues`):
/// `=a\nb` for a `selection`, with those of a `selection_add` too, `+a\nb` for a `selection_add` alone, `*` when they
/// cannot be read. With the other file that has the constant they are read from. `None` when it has neither.
pub(crate) fn declared_values(
    session: &mut SessionInfo,
    parameters: &ruff_python_ast::Arguments,
    scope: SymbolKey,
) -> Option<(String, Option<SourceFileKey>)> {
    let unreadable = Some(("*".to_string(), None));
    if parameters.keywords.iter().any(|keyword| keyword.arg.is_none())
        || parameters.args.iter().any(Expr::is_starred_expr)
        || parameters.find_keyword("related").is_some()
    {
        return unreadable;
    }
    let keyword = |name: &str| parameters.find_keyword(name).map(|keyword| &keyword.value);
    let base = parameters.args.first().or_else(|| keyword("selection"));
    let added = keyword("selection_add");
    if base.is_none() && added.is_none() {
        return None;
    }
    let mut values = vec![];
    let mut source = None;
    for selection in [base, added].into_iter().flatten() {
        if !read_values(session, selection, scope, parameters.range.start(), &mut values, &mut source) {
            return unreadable;
        }
    }
    Some((format!("{}{}", if base.is_some() { '=' } else { '+' }, values.join("\n")), source))
}

/// Collects the values of the pairs of `selection`. `false` when they are not all known.
fn read_values(
    session: &mut SessionInfo,
    selection: &Expr,
    scope: SymbolKey,
    max_infer: TextSize,
    values: &mut Vec<String>,
    source: &mut Option<SourceFileKey>,
) -> bool {
    let keys = match selection {
        Expr::List(list) => pair_keys(&list.elts),
        Expr::Tuple(tuple) => pair_keys(&tuple.elts),
        Expr::BinOp(operation) if operation.op == Operator::Add => {
            return read_values(session, &operation.left, scope, max_infer, values, source)
                && read_values(session, &operation.right, scope, max_infer, values, source);
        }
        // a constant: `selection=STATES`
        Expr::Name(_) | Expr::Attribute(_) => {
            let mut dependencies = vec![vec![], vec![], vec![]];
            let (evaluations, _) =
                Evaluation::eval_from_ast(session, selection, scope, &max_infer, false, &mut dependencies);
            match evaluations.as_slice() {
                [evaluation] => evaluation.pair_keys(session).and_then(|(keys, constant)| {
                    let (own, other) = (session.st().get_file(scope), session.st().get_file(constant));
                    let name = session.st().name(constant).to_string();
                    let imported_as = match selection {
                        Expr::Name(selection) => selection.id.as_str(),
                        _ => name.as_str(),
                    };
                    if own.is_some_and(|file| is_changed_in(session, file, &[&name, imported_as])) {
                        return None;
                    }
                    if other != own {
                        if other.is_some_and(|file| is_changed_in(session, file, &[&name])) {
                            return None;
                        }
                        *source = other;
                    }
                    Some(keys)
                }),
                _ => None,
            }
        }
        _ => None,
    };
    let Some(keys) = keys else {
        return false;
    };
    values.extend(keys.split('\n').map(str::to_string));
    true
}

/// Whether the code of `file` changes the list that one of `names` is, whatever the scope: `STATES.append(...)`,
/// `STATES += [...]`, `STATES[0] = ...`.
fn is_changed_in(session: &mut SessionInfo, file: SourceFileKey, names: &[&str]) -> bool {
    let Some(ast) = ast_of(session, file) else {
        return true;
    };
    let mut finder = Changes { names, found: false };
    finder.visit_body(ast.get_stmts());
    finder.found
}

struct Changes<'n> {
    names: &'n [&'n str],
    found: bool,
}

impl Changes<'_> {
    fn is_named(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Name(name) => self.names.contains(&name.id.as_str()),
            Expr::Attribute(attribute) => self.names.contains(&attribute.attr.as_str()),
            _ => false,
        }
    }

    fn is_item(&self, target: &Expr) -> bool {
        matches!(target, Expr::Subscript(subscript) if self.is_named(&subscript.value))
    }
}

impl<'a> Visitor<'a> for Changes<'_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        self.found |= match stmt {
            Stmt::AugAssign(assign) => self.is_named(&assign.target) || self.is_item(&assign.target),
            Stmt::Assign(assign) => assign.targets.iter().any(|target| self.is_item(target)),
            Stmt::Delete(delete) => delete.targets.iter().any(|target| self.is_item(target)),
            _ => false,
        };
        if !self.found {
            visitor::walk_stmt(self, stmt);
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::Call(ExprCall { func, .. }) = expr
            && let Expr::Attribute(method) = func.as_ref()
            && matches!(method.attr.as_str(), "append" | "extend" | "insert" | "remove" | "pop" | "clear")
        {
            self.found |= self.is_named(&method.value);
        }
        if !self.found {
            visitor::walk_expr(self, expr);
        }
    }
}

/// The first items of the pairs of a list or tuple literal of `items`, joined by newlines. `None` when it is empty, or
/// one of them is not a list or a tuple that starts with a string literal.
pub(crate) fn pair_keys(items: &[Expr]) -> Option<String> {
    let mut keys = vec![];
    for item in items {
        let first = match item {
            Expr::Tuple(tuple) => tuple.elts.first(),
            Expr::List(list) => list.elts.first(),
            _ => None,
        };
        match first {
            Some(Expr::StringLiteral(key)) if !key.value.to_str().contains('\n') => keys.push(key.value.to_str()),
            _ => return None,
        }
    }
    (!keys.is_empty()).then(|| keys.join("\n"))
}
