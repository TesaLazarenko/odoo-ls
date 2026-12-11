use ruff_python_ast::{Expr, ExprStringLiteral};
use ruff_text_size::Ranged;

use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::evaluation_utils::DeepFieldEvalWalker;
use crate::core::odoo::is_manual_field;
use crate::core::symbols::symbol_keys::{ClassKey, ModelSymbolKey, ModuleKey};
use crate::features::ast_utils::AstUtils;
use crate::features::features_utils::OrderItem;
use crate::threads::SessionInfo;

/// Validate the `value` given to the order of a search method called on `model`.
/// Only a string literal is validated, and only on a known model class.
pub(crate) fn validate_order_arg(
    session: &mut SessionInfo<'_>,
    model: Option<ModelSymbolKey>,
    from_module: Option<ModuleKey>,
    value: &Expr,
) -> Vec<Diag> {
    if let Expr::StringLiteral(order_string) = value
        && let Some(model_class) = model.and_then(|model| model.as_class_key())
    {
        return validate_order(session, model_class, from_module, order_string);
    }
    vec![]
}

/// Validate an order on the model of `class`, e.g. `_order = "name desc"`.
/// Checks its empty items, then the field, property and keywords of each item.
pub(super) fn validate_order(
    session: &mut SessionInfo,
    class: ClassKey,
    maybe_from_module: Option<ModuleKey>,
    order_string: &ExprStringLiteral,
) -> Vec<Diag> {
    let mut diagnostics = vec![];
    let order = order_string.value.to_str();
    if order.is_empty() {
        return diagnostics; // an empty order is valid
    }
    let mut reported_comma = None;
    for item in OrderItem::order_items(order) {
        if item.text.trim().is_empty() {
            // An empty item, e.g. `name,,id` or a trailing comma.
            // Point at the comma after the item, or before it if it is the last one,
            // or at the start of the string if it has no comma (`' '`).
            // Two empty items can share a comma (`,`), so it is reported once.
            let comma = if item.end() < order.len() {
                item.end()
            } else {
                item.start.saturating_sub(1)
            };
            if reported_comma != Some(comma) {
                push_order_diagnostic(
                    session,
                    &mut diagnostics,
                    DiagnosticCode::OLS03029,
                    &["empty item"],
                    order_string,
                    comma,
                    // the string may be one multibyte space, without a comma
                    comma + order[comma..].chars().next().map_or(1, char::len_utf8),
                );
                reported_comma = Some(comma);
            }
            continue;
        }
        check_order_item(session, &mut diagnostics, class, maybe_from_module, order_string, item);
    }
    diagnostics
}

/// Validate one item of an order, e.g. `partner_id.id desc`.
/// Its field must exist, and a many2one only accepts `.id` as property.
fn check_order_item(
    session: &mut SessionInfo,
    diagnostics: &mut Vec<Diag>,
    class: ClassKey,
    maybe_from_module: Option<ModuleKey>,
    order_string: &ExprStringLiteral,
    item: OrderItem,
) {
    check_order_keywords(session, diagnostics, order_string, &item);
    let Some((field_name, start, end)) = item.field() else {
        // The first word starts with a property, e.g. `.id`
        if let Some((word, start)) = item.first_word() {
            let detail = format!("missing field before `{word}`");
            push_order_diagnostic(
                session,
                diagnostics,
                DiagnosticCode::OLS03029,
                &[&detail],
                order_string,
                start,
                start + word.len(),
            );
        }
        return;
    };
    // Odoo reads a field and at most one property of it (`regex_order`), e.g. not `partner_id.country_id.name`
    if let Some((from, to)) = extra_path(&item) {
        push_order_diagnostic(
            session,
            diagnostics,
            DiagnosticCode::OLS03029,
            &[EXTRA_PATH],
            order_string,
            from,
            to,
        );
        return;
    }
    // Odoo needs a property after the dot, e.g. `parent_id.`
    if let Some((word, word_start)) = item.first_word()
        && word.ends_with('.')
    {
        let dot = word_start + word.len() - 1;
        push_order_diagnostic(
            session,
            diagnostics,
            DiagnosticCode::OLS03029,
            &["missing property after `.`"],
            order_string,
            dot,
            dot + 1,
        );
    }
    let mut walker = DeepFieldEvalWalker::new(class.into(), maybe_from_module);
    let symbols = walker.get_model_fields(session, class.into(), field_name);
    if symbols.is_empty() && !is_manual_field(session, class.into(), field_name) {
        push_order_diagnostic(
            session,
            diagnostics,
            DiagnosticCode::OLS03014,
            &[],
            order_string,
            start,
            end,
        );
    } else if let Some((property_name, prop_start, prop_end)) = item.property()
        // Other field types may accept properties (e.g. Properties fields), so they are not checked
        && walker.last_field_is_many2one(session)
        && property_name != "id"
    {
        let detail = format!("only `.id` is allowed, not `.{property_name}`");
        push_order_diagnostic(
            session,
            diagnostics,
            DiagnosticCode::OLS03029,
            &[&detail],
            order_string,
            prop_start,
            prop_end,
        );
    }
}

/// Validate the keywords after the field of an order item.
/// Reports the first keyword not allowed where it is (e.g. `dsc`, or `desc` after `nulls first`),
/// a `nulls` without `first` or `last`, and more than one space in `nulls first` or `nulls last`.
fn check_order_keywords(
    session: &SessionInfo,
    diagnostics: &mut Vec<Diag>,
    order_string: &ExprStringLiteral,
    item: &OrderItem,
) {
    let order = order_string.value.to_str();
    let keywords = item.keywords();
    let words: Vec<&str> = keywords.iter().map(|&(keyword, _, _)| keyword).collect();
    for (index, &(keyword, start, end)) in keywords.iter().enumerate() {
        let allowed = OrderItem::next_keywords(&words[..index]);
        if !allowed.contains(&keyword.to_ascii_lowercase().as_str()) {
            let detail = match allowed {
                [] => format!("unexpected `{keyword}`"),
                _ => {
                    let expected = allowed
                        .iter()
                        .map(|allowed| format!("`{allowed}`"))
                        .collect::<Vec<_>>()
                        .join(" or ");
                    format!("expected {expected}, got `{keyword}`")
                }
            };
            push_order_diagnostic(
                session,
                diagnostics,
                DiagnosticCode::OLS03029,
                &[&detail],
                order_string,
                start,
                end,
            );
            return;
        }
        if index > 0 && words[index - 1].eq_ignore_ascii_case("nulls") {
            let (_, nulls_start, nulls_end) = keywords[index - 1];
            if &order[nulls_end..start] != " " {
                let detail = format!("`nulls {keyword}` takes a single space");
                push_order_diagnostic(
                    session,
                    diagnostics,
                    DiagnosticCode::OLS03029,
                    &[&detail],
                    order_string,
                    nulls_start,
                    end,
                );
                return;
            }
        }
    }
    if let Some(&(keyword, start, end)) = keywords.last()
        && keyword.eq_ignore_ascii_case("nulls")
    {
        let detail = format!("`{keyword}` must be followed by `first` or `last`");
        push_order_diagnostic(
            session,
            diagnostics,
            DiagnosticCode::OLS03029,
            &[&detail],
            order_string,
            start,
            end,
        );
    }
}

/// Report `code` on `order_string[start..end]`, or on the whole string if that piece can't be
/// found in the file.
const EXTRA_PATH: &str = "only one `.` is allowed, between a field and its property";

/// The part of the first word of `item` after its property, from the second `.` to the end of the word: `.name` in
/// `partner_id.country_id.name desc`. An order names a field and at most one property of it.
fn extra_path(item: &OrderItem) -> Option<(usize, usize)> {
    let (word, start) = item.first_word()?;
    let (field, rest) = word.split_once('.')?;
    let second = rest.find('.')?;
    Some((start + field.len() + 1 + second, start + word.len()))
}

/// Validate the `value` given as key to `sorted`, when it is a string literal. Before 19.0 the string is the name of
/// one field (`itemgetter(key)` reads `self._fields[key]`): it has no `.`. From 19.0 it is an order
/// (`_sorted_order_to_function`): each item names a field and at most one property of it.
pub(crate) fn validate_sorted_key(session: &SessionInfo, value: &Expr) -> Vec<Diag> {
    let Expr::StringLiteral(key) = value else {
        return vec![];
    };
    let text = key.value.to_str();
    let mut diagnostics = vec![];
    if session.sync_odoo.version < (19, 0) {
        if let Some(dot) = text.find('.') {
            let end = text[dot..].find(|c: char| c.is_whitespace() || c == ',').map_or(text.len(), |end| dot + end);
            push_order_diagnostic(
                session,
                &mut diagnostics,
                DiagnosticCode::OLS03029,
                &["`sorted` takes the name of one field before 19.0, not a path"],
                key,
                dot,
                end,
            );
        }
        return diagnostics;
    }
    for item in OrderItem::order_items(text) {
        if let Some((from, to)) = extra_path(&item) {
            push_order_diagnostic(session, &mut diagnostics, DiagnosticCode::OLS03029, &[EXTRA_PATH], key, from, to);
        }
    }
    diagnostics
}

fn push_order_diagnostic(
    session: &SessionInfo,
    diagnostics: &mut Vec<Diag>,
    code: DiagnosticCode,
    params: &[&str],
    order_string: &ExprStringLiteral,
    start: usize,
    end: usize,
) {
    let range = AstUtils::range_in_file(order_string, start, end).unwrap_or(order_string.range());
    diagnostics.extend(create_diag(session, code, params, range));
}
