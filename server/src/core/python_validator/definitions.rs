//! The parameters of the fields that the class of a model declares: `currency_field`, `ondelete`, `domain`.

use ruff_python_ast::{Expr, ExprCall, ExprStringLiteral, Stmt};
use ruff_text_size::Ranged;

use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::evaluation::{DomainPart, Evaluation};
use crate::core::python_validator::record_values::CallSite;
use crate::core::python_validator::recordset_args::FieldNames;
use crate::core::symbols::symbol_keys::{ClassKey, ModelSymbolKey, ModuleKey};
use crate::features::ast_utils::AstUtils;
use crate::threads::SessionInfo;

/// The diagnostics of the fields that `body`, the body of `class`, declares with `fields.X(...)`.
pub(super) fn check_fields(session: &mut SessionInfo, class: ClassKey, body: &[Stmt], from_module: Option<ModuleKey>) -> Vec<Diag> {
    if session.st()[class]._model.is_none() || from_module.is_none() {
        return vec![];
    }
    let mut diagnostics = vec![];
    for stmt in body {
        let value = match stmt {
            Stmt::Assign(assign) => Some(&*assign.value),
            Stmt::AnnAssign(assign) => assign.value.as_deref(),
            _ => None,
        };
        let Some(Expr::Call(call)) = value else { continue };
        let Expr::Attribute(field) = &*call.func else { continue };
        if !matches!(&*field.value, Expr::Name(module) if module.id == "fields") {
            continue;
        }
        let kind = field.attr.as_str();
        match kind {
            "Monetary" => diagnostics.extend(check_currency(session, class, call, from_module)),
            "Many2one" | "Many2many" => {
                diagnostics.extend(check_ondelete(session, kind, call));
                diagnostics.extend(check_field_domain(session, class, call, from_module));
            }
            "One2many" => diagnostics.extend(check_field_domain(session, class, call, from_module)),
            _ => {}
        }
    }
    diagnostics
}

fn string_parameter<'e>(call: &'e ExprCall, name: &str) -> Option<&'e ExprStringLiteral> {
    call.arguments.find_keyword(name)?.value.as_string_literal_expr()
}

fn check_currency(session: &mut SessionInfo, class: ClassKey, call: &ExprCall, from_module: Option<ModuleKey>) -> Option<Diag> {
    let currency = string_parameter(call, "currency_field")?;
    let names = FieldNames { model: ModelSymbolKey::Class(class), from_module, call: call_site(session, class) };
    names.check_path(session, currency, currency.value.to_str().len())
}

fn check_ondelete(session: &mut SessionInfo, kind: &str, call: &ExprCall) -> Option<Diag> {
    let given = string_parameter(call, "ondelete")?;
    let value = given.value.to_str();
    let is_taken = match kind {
        // given to PostgreSQL in any case; an empty one is the default
        "Many2one" => ["", "set null", "restrict", "cascade", "no action", "set default"].iter().any(|taken| taken.eq_ignore_ascii_case(value)),
        _ => matches!(value, "restrict" | "cascade"),
    };
    if is_taken {
        return None;
    }
    create_diag(session, DiagnosticCode::OLS03039, &[value, kind], given.range())
}

fn call_site(session: &SessionInfo, class: ClassKey) -> CallSite<'static> {
    CallSite { file: session.st().get_file(class.into()), scope: Some(class.into()), receiver: None, searches: true }
}

fn check_field_domain(session: &mut SessionInfo, class: ClassKey, call: &ExprCall, from_module: Option<ModuleKey>) -> Vec<Diag> {
    let Some(domain) = call.arguments.find_keyword("domain") else { return vec![] };
    let comodel = call.arguments.args.first().and_then(Expr::as_string_literal_expr).or_else(|| string_parameter(call, "comodel_name"));
    let Some(comodel) = comodel else { return vec![] };
    let Some(model) = session.model_mgr().get_model_key(comodel.value.to_str()) else { return vec![] };
    let Some(model) = session.model_mgr()[model].get_main_symbols(session, from_module).next() else { return vec![] };
    let site = call_site(session, class);
    match &domain.value {
        value @ (Expr::List(_) | Expr::BinOp(_)) => Evaluation::validate_domain(session, Some(model), from_module, value, site, DomainPart::Whole),
        Expr::StringLiteral(text) => check_domain_string(session, FieldNames { model, from_module, call: site }, text),
        _ => vec![],
    }
}

/// The names of fields in a domain written as a string, which the web client evaluates: `"[('company_id', '=', company_id)]"`.
fn check_domain_string(session: &mut SessionInfo, names: FieldNames, text: &ExprStringLiteral) -> Vec<Diag> {
    let source = text.value.to_str();
    let Ok(parsed) = ruff_python_parser::parse_expression(source) else { return vec![] };
    let Expr::List(domain) = &*parsed.syntax().body else { return vec![] };
    let mut diagnostics = vec![];
    for condition in domain.elts.iter() {
        let items = match condition {
            Expr::Tuple(tuple) => &tuple.elts,
            Expr::List(list) => &list.elts,
            _ => continue,
        };
        let [Expr::StringLiteral(name), _, _] = &items[..] else { continue };
        let path = name.value.to_str();
        let Some(missing) = names.check_path(session, name, path.len()) else { continue };
        // the range of the name in the string, then in the file
        let (start, end) = (missing.range().start().to_usize(), missing.range().end().to_usize());
        let range = AstUtils::range_in_file(text, start, end).unwrap_or(text.range());
        diagnostics.extend(create_diag(session, DiagnosticCode::OLS03014, &[], range));
    }
    diagnostics
}
