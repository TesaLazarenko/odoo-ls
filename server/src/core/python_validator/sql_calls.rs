//! The calls that take the text of an SQL query: the methods of a cursor and `SQL(...)` of Odoo. OLS03047 tells a number of
//! parameters that the placeholders of the text do not take.

use ruff_python_ast::visitor::{walk_expr, Visitor};
use ruff_python_ast::{Expr, ExprCall, ExprName};
use ruff_text_size::{Ranged, TextRange};

use super::format_strings::{parse_format, plural, Placeholder};
use super::python_types::{known_classes, values_of_expr};
use crate::core::known_value::{binding_in, Bound};
use crate::core::diagnostics::{create_diag, Diag, DiagnosticCode};
use crate::core::symbols::SymbolTable;
use crate::core::symbols::symbol_keys::{ClassKey, SymbolKey};
use crate::threads::SessionInfo;

/// A call that takes the text of a query.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum QueryCall {
    Execute,
    ExecuteMany,
    /// Of a cursor, or the function of `psycopg2.extras`
    ExecuteValues,
    /// `cr.mogrify(query, params)`
    Mogrify,
    /// `SQL(code, *args, **kwargs)` of `odoo.tools`
    Sql,
    /// `SQL(text)` of `psycopg2.sql`
    PsycopgSql,
}

fn is_in_file(session: &SessionInfo, class: ClassKey, parts: &[&str]) -> bool {
    session.st().get_file(class.into()).is_some_and(|file| {
        session.st().paths(file.into()).iter().any(|path| parts.iter().any(|part| path.contains(part)))
    })
}

/// What the variable `name` is bound to, when that is one value: `cursor = self.env.cr`.
fn assigned_value(session: &mut SessionInfo, name: &ExprName, scope: SymbolKey) -> Option<Expr> {
    let symbols = SymbolTable::infer_name(session.sync_odoo, scope, &name.id, Some(name.start().to_u32())).symbols;
    let [SymbolKey::Variable(variable)] = symbols[..] else { return None };
    let file = session.st().get_file(variable.into())?;
    let at = session.st()[variable].range.start();
    match binding_in(session, file, at) {
        // `cr = cr or self.env.cr` binds it to itself
        Some(Bound::Value(value @ Expr::Attribute(_))) => Some(value),
        _ => None,
    }
}

/// Whether `expr` is a cursor of Odoo or of psycopg2: by its type, and by its name where the type is not known (`env.cr` has
/// none before Odoo 18).
fn is_cursor(session: &mut SessionInfo, expr: &Expr, scope: SymbolKey) -> bool {
    if let Some(classes) = known_classes(session, expr, scope) {
        return classes.iter().all(|&class| {
            matches!(session.st()[class].name.as_str(), "Cursor" | "BaseCursor" | "TestCursor" | "_CursorProtocol" | "cursor")
                && is_in_file(session, class, &["odoo/sql_db", "psycopg2"])
        });
    }
    match expr {
        Expr::Name(name) => matches!(name.id.as_str(), "cr" | "_cr") || assigned_value(session, name, scope).is_some_and(|value| is_cursor(session, &value, scope)),
        Expr::Attribute(attribute) => match attribute.attr.as_str() {
            "_cr" => true,
            "cr" => match &*attribute.value {
                Expr::Name(name) => matches!(name.id.as_str(), "env" | "request"),
                Expr::Attribute(owner) => owner.attr.as_str() == "env",
                _ => false,
            },
            _ => false,
        },
        _ => false,
    }
}

/// Which class `SQL` the expression `expr` is, of Odoo or of psycopg2.
fn sql_class(session: &mut SessionInfo, expr: &Expr, scope: SymbolKey) -> Option<QueryCall> {
    let values = values_of_expr(session, expr, scope);
    values.iter().find_map(|evaluation| {
        let value = evaluation.symbol.get_symbol_ptr().clone();
        SymbolTable::follow_ref(&value, session, None, false, false, None, None).iter().find_map(|target| {
            let Some(SymbolKey::Class(class)) = target.upgrade_weak(session.st()) else { return None };
            if session.st()[class].name != "SQL" {
                None
            } else if is_in_file(session, class, &["odoo/tools/sql"]) {
                Some(QueryCall::Sql)
            } else {
                is_in_file(session, class, &["psycopg2/sql"]).then_some(QueryCall::PsycopgSql)
            }
        })
    })
}

pub(super) fn is_query_name(name: &str) -> bool {
    matches!(name, "execute" | "executemany" | "execute_values" | "mogrify" | "SQL")
}

/// The kind of `call` if it takes the text of a query, and the index of the text among the arguments.
pub(super) fn query_call(session: &mut SessionInfo, call: &ExprCall, scope: SymbolKey) -> Option<(QueryCall, usize)> {
    // the name first: a type costs more
    let (name, receiver) = match &*call.func {
        Expr::Name(name) => (name.id.as_str(), None),
        Expr::Attribute(attribute) => (attribute.attr.as_str(), Some(&*attribute.value)),
        _ => return None,
    };
    let kind = match name {
        "execute" => QueryCall::Execute,
        "executemany" => QueryCall::ExecuteMany,
        "execute_values" => QueryCall::ExecuteValues,
        "mogrify" => QueryCall::Mogrify,
        "SQL" => return sql_class(session, &call.func, scope).map(|kind| (kind, 0)),
        _ => return None,
    };
    if let Some(receiver) = receiver
        && is_cursor(session, receiver, scope)
    {
        return Some((kind, 0));
    }
    let is_function = kind == QueryCall::ExecuteValues && call.arguments.args.first().is_some_and(|cursor| is_cursor(session, cursor, scope));
    is_function.then_some((kind, 1))
}

/// Why the literal `parameters` do not fit the placeholders, if they do not.
fn misfit(placeholders: &[Placeholder], parameters: &Expr, ignores_empty: bool) -> Option<String> {
    let key = placeholders.iter().find_map(|placeholder| placeholder.key.as_deref());
    match parameters {
        Expr::Tuple(_) | Expr::List(_) => {
            let values = match parameters {
                Expr::Tuple(tuple) => &tuple.elts,
                Expr::List(list) => &list.elts,
                _ => return None,
            };
            if values.iter().any(Expr::is_starred_expr) || (values.is_empty() && ignores_empty) {
                return None;
            }
            wrong_count(placeholders, key, values.len())
        }
        Expr::Dict(dict) => {
            let names = dict.iter_keys().map(|key| Some(key?.as_string_literal_expr()?.value.to_str())).collect::<Option<Vec<_>>>()?;
            if names.is_empty() && ignores_empty {
                return None;
            }
            missing_name(placeholders, &names)
        }
        _ => None,
    }
}

fn wrong_count(placeholders: &[Placeholder], key: Option<&str>, given: usize) -> Option<String> {
    if let Some(key) = key {
        return Some(format!("'%({key})s' takes a named parameter, positional ones are given"));
    }
    let expected: usize = placeholders.iter().map(|placeholder| placeholder.values).sum();
    (expected != given).then(|| format!("it takes {expected} parameter{}, {given} given", plural(expected)))
}

fn missing_name(placeholders: &[Placeholder], names: &[&str]) -> Option<String> {
    if placeholders.iter().any(|placeholder| placeholder.key.is_none()) {
        return Some("'%s' takes a positional parameter, named ones are given".to_string());
    }
    let key = placeholders.iter().filter_map(|placeholder| placeholder.key.as_deref()).find(|key| !names.contains(key))?;
    Some(format!("no parameter '{key}' for '%({key})s'"))
}

/// Why the parameters written in `call` do not fit the text, and where they are.
fn wrong_parameters(session: &SessionInfo, kind: QueryCall, call: &ExprCall, index: usize) -> Option<(String, TextRange)> {
    let arguments = &call.arguments;
    if arguments.args.iter().any(Expr::is_starred_expr) || arguments.keywords.iter().any(|keyword| keyword.arg.is_none()) {
        return None;
    }
    let Expr::StringLiteral(text) = arguments.args.get(index)? else { return None };
    let version = &session.sync_odoo.version;
    let format = parse_format(text.value.to_str());
    if kind == QueryCall::Sql {
        let given = &arguments.args[index + 1..];
        // before Odoo 18, `to_flush` is a named argument as any other
        let has_to_flush = version.major >= 18;
        let named: Vec<_> = arguments.keywords.iter()
            .filter(|keyword| !(has_to_flush && keyword.arg.as_ref().is_some_and(|name| name.as_str() == "to_flush")))
            .collect();
        let range = given.first().map(Ranged::range).or(named.first().map(|keyword| keyword.range()))?;
        if !given.is_empty() && let Some(keyword) = named.first() {
            return Some(("positional and named parameters cannot be given together".to_string(), keyword.range()));
        }
        let placeholders = match format {
            Ok(placeholders) => placeholders,
            Err(error) => return Some((error, text.range())),
        };
        let problem = if given.is_empty() {
            let names: Vec<&str> = named.iter().filter_map(|keyword| keyword.arg.as_ref().map(|name| name.as_str())).collect();
            missing_name(&placeholders, &names)
        } else {
            let key = placeholders.iter().find_map(|placeholder| placeholder.key.as_deref());
            wrong_count(&placeholders, key, given.len())
        };
        let end = given.last().map(Ranged::range).or(named.last().map(|keyword| keyword.range())).unwrap_or(range);
        return problem.map(|problem| (problem, range.cover(end)));
    }
    let parameters = arguments.args.get(index + 1)
        .or_else(|| arguments.keywords.iter().find(|keyword| keyword.arg.as_ref().is_some_and(|name| name.as_str() == "params")).map(|keyword| &keyword.value))?;
    if kind == QueryCall::ExecuteValues {
        // the rows take the place of a single `%s`, however many they are
        let count = format.as_ref().map_or(0, |placeholders| placeholders.len());
        let is_right = count == 1 && format.is_ok_and(|placeholders| placeholders[0].key.is_none());
        return (!is_right).then(|| ("it takes one '%s' for all the rows".to_string(), text.range()));
    }
    let ignores_empty = version.major < 19;
    // text and parameters that are not both known say nothing
    let rows: Vec<&Expr> = match (kind, parameters) {
        (QueryCall::ExecuteMany, Expr::List(rows)) => rows.elts.iter().collect(),
        (QueryCall::ExecuteMany, Expr::Tuple(rows)) => rows.elts.iter().collect(),
        (QueryCall::ExecuteMany, _) => return None,
        _ => vec![parameters],
    };
    let is_written = |row: &Expr| match row {
        Expr::Tuple(tuple) => !tuple.elts.is_empty(),
        Expr::List(list) => !list.elts.is_empty(),
        Expr::Dict(dict) => !dict.items.is_empty(),
        _ => false,
    };
    let placeholders = match format {
        Ok(placeholders) => placeholders,
        Err(error) => return rows.iter().any(|row| is_written(row)).then_some((error, text.range())),
    };
    rows.into_iter().find_map(|row| misfit(&placeholders, row, ignores_empty).map(|problem| (problem, row.range())))
}

/// The calls of `expr` that may take the text of a query, by their name.
#[derive(Default)]
struct QueryCalls<'a>(Vec<&'a ExprCall>);

impl<'a> Visitor<'a> for QueryCalls<'a> {
    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::Call(call) = expr
            && match &*call.func {
                Expr::Name(name) => matches!(name.id.as_str(), "SQL" | "execute_values"),
                Expr::Attribute(attribute) => matches!(attribute.attr.as_str(), "SQL" | "execute" | "executemany" | "execute_values" | "mogrify"),
                _ => false,
            }
        {
            self.0.push(call);
        }
        walk_expr(self, expr);
    }
}

/// OLS03047 for the queries of `expr`.
pub(super) fn check_parameters(session: &mut SessionInfo, expr: &Expr, scope: SymbolKey) -> Vec<Diag> {
    let mut calls = QueryCalls::default();
    calls.visit_expr(expr);
    let mut diagnostics = vec![];
    for call in calls.0 {
        // a literal text first, it needs no type
        if !call.arguments.args.iter().take(2).any(Expr::is_string_literal_expr) {
            continue;
        }
        let Some((kind, index)) = query_call(session, call, scope).filter(|(kind, _)| *kind != QueryCall::PsycopgSql) else { continue };
        if let Some((problem, range)) = wrong_parameters(session, kind, call, index) {
            diagnostics.extend(create_diag(session, DiagnosticCode::OLS03047, &[&problem], range));
        }
    }
    diagnostics
}
