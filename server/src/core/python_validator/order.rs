use ruff_python_ast::{Expr, ExprStringLiteral};
use ruff_text_size::Ranged;

use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::evaluation_utils::DeepFieldEvalWalker;
use crate::core::odoo::{is_field_of_some_model, may_be_added_field};
use crate::core::symbols::symbol_keys::{ClassKey, ModelSymbolKey, ModuleKey, SymbolKey};
use crate::features::ast_utils::AstUtils;
use crate::features::features_utils::OrderItem;
use crate::threads::SessionInfo;
use crate::utils::HashSet;

use super::{guarded_field, CallSite};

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
            report_empty_item(session, &mut diagnostics, order_string, &item, &mut reported_comma);
            continue;
        }
        check_order_item(session, &mut diagnostics, class, maybe_from_module, order_string, item);
    }
    diagnostics
}

/// Validate the `_rec_name` of the model of `class`: Odoo asserts that it is a field of the model.
pub(super) fn validate_rec_name(
    session: &mut SessionInfo,
    class: ClassKey,
    maybe_from_module: Option<ModuleKey>,
    rec_name: &ExprStringLiteral,
) -> Vec<Diag> {
    let name = rec_name.value.to_str();
    if name.is_empty() {
        return vec![]; // as none: Odoo checks a name only
    }
    let mut walker = DeepFieldEvalWalker::new(class.into(), maybe_from_module);
    if !walker.get_model_fields(session, class.into(), name).is_empty() || may_be_added_field(session, class.into(), name) {
        return vec![];
    }
    if !fields_are_known(session, class) {
        return vec![];
    }
    let range = AstUtils::range_in_file(rec_name, 0, name.len()).unwrap_or(rec_name.range());
    create_diag(session, DiagnosticCode::OLS03014, &[], range).into_iter().collect()
}

/// Whether all the classes that may give a field to the model of `class` are known: its bases, and the models it
/// inherits from.
fn fields_are_known(session: &SessionInfo, class: ClassKey) -> bool {
    let mut seen: HashSet<ClassKey> = HashSet::default();
    let mut todo = vec![class];
    while let Some(class) = todo.pop() {
        if !seen.insert(class) {
            continue;
        }
        let symbol = &session.st()[class];
        if symbol.unknown_bases {
            return false;
        }
        todo.extend(symbol.bases.iter().filter_map(|base| base.upgrade(session.st())));
        for name in symbol._model.iter().flat_map(|model| model.inherit.iter()) {
            let Some(model) = session.sync_odoo.model_mgr.get_model(name) else { return false };
            let classes: Vec<ModelSymbolKey> = model.get_main_symbols(session, None).collect();
            if classes.is_empty() {
                return false;
            }
            todo.extend(classes.into_iter().filter_map(|symbol| match SymbolKey::from(symbol) {
                SymbolKey::Class(class) => Some(class),
                _ => None,
            }));
        }
    }
    true
}

/// Report an empty item of an order, e.g. `name,,id` or a trailing comma.
/// Points at the comma after the item, or before it if it is the last one,
/// or at the start of the string if it has no comma (`' '`).
/// Two empty items can share a comma (`,`), so `reported_comma` keeps it to report it once.
fn report_empty_item(
    session: &SessionInfo,
    diagnostics: &mut Vec<Diag>,
    order_string: &ExprStringLiteral,
    item: &OrderItem,
    reported_comma: &mut Option<usize>,
) {
    let order = order_string.value.to_str();
    let comma = if item.end() < order.len() {
        item.end()
    } else {
        item.start.saturating_sub(1)
    };
    if *reported_comma != Some(comma) {
        push_order_diagnostic(
            session,
            diagnostics,
            DiagnosticCode::OLS03029,
            &["empty item"],
            order_string,
            comma,
            // the string may be one multibyte space, without a comma
            comma + order[comma..].chars().next().map_or(1, char::len_utf8),
        );
        *reported_comma = Some(comma);
    }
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
    if symbols.is_empty() && !may_be_added_field(session, class.into(), field_name) {
        if fields_are_known(session, class) {
            push_order_diagnostic(
                session,
                diagnostics,
                DiagnosticCode::OLS03014,
                &[],
                order_string,
                start,
                end,
            );
        }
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

const EXTRA_PATH: &str = "only one `.` is allowed, between a field and its property";

/// The part of the first word of `item` after its property, from the second `.` to the end of the word: `.name` in
/// `partner_id.country_id.name desc`. An order names a field and at most one property of it.
fn extra_path(item: &OrderItem) -> Option<(usize, usize)> {
    let (word, start) = item.first_word()?;
    let (field, rest) = word.split_once('.')?;
    let second = rest.find('.')?;
    Some((start + field.len() + 1 + second, start + word.len()))
}

/// Validate the `value` given as key to `sorted` called on `model`, when it is a string literal.
/// Before 19.0 the string is the name of one field: `itemgetter(key)` reads `self._fields[key]`.
/// From 19.0 it is an order (`_sorted_order_to_function`): each item matches `regex_order`, names a field and at
/// most one property of it, and may add a `:func`, which is not read. A relational field must be a many2one, with no
/// property or `.id`.
/// The syntax is always checked; the fields only on a known model class.
pub(crate) fn validate_sorted_key(
    session: &mut SessionInfo<'_>,
    model: Option<ModelSymbolKey>,
    from_module: Option<ModuleKey>,
    call: CallSite,
    value: &Expr,
) -> Vec<Diag> {
    let Expr::StringLiteral(key) = value else {
        return vec![];
    };
    let sorted_key = SortedKey { key, model, from_module, call };
    let text = key.value.to_str();
    let mut diagnostics = vec![];
    if text.is_empty() {
        // `_fields['']` before 19.0, an item that does not match `regex_order` from 19.0
        diagnostics.extend(create_diag(session, DiagnosticCode::OLS03029, &["empty key"], key.range()));
        return diagnostics;
    }
    if session.sync_odoo.version < (19, 0) {
        let not_in_name = text
            .char_indices()
            .find(|&(_, c)| !is_name_char(c))
            .map(|(index, _)| index);
        if let Some(index) = not_in_name {
            push_order_diagnostic(
                session,
                &mut diagnostics,
                DiagnosticCode::OLS03029,
                &["`sorted` takes the name of one field before 19.0"],
                key,
                index,
                text.len(),
            );
            return diagnostics;
        }
        sorted_key.find_field(session, &mut diagnostics, text, 0);
        return diagnostics;
    }
    let mut reported_comma = None;
    for item in OrderItem::order_items(text) {
        if item.text.trim().is_empty() {
            report_empty_item(session, &mut diagnostics, key, &item, &mut reported_comma);
            continue;
        }
        check_order_keywords(session, &mut diagnostics, key, &item);
        sorted_key.check_item(session, &mut diagnostics, &item);
    }
    diagnostics
}

/// Properties of a date (`create_date.month_number`) that `expression_getter` reads, from 19.0.
const DATE_PROPERTIES: &[&str] = &[
    "tz", "year_number", "quarter_number", "month_number", "iso_week_number", "day_of_year", "day_of_month", "day_of_week",
];
/// Properties that only a datetime has, besides those of a date.
const TIME_PROPERTIES: &[&str] = &["hour_number", "minute_number", "second_number"];

/// What `expression_getter` of a field that is not relational rejects in `field.property`, as `sorted` reads it from
/// 19.0: a date takes the properties of `DATE_PROPERTIES`, a datetime also those of `TIME_PROPERTIES`, and a field
/// of another type that is known here takes none, except `display_name.no_error`. None when it is accepted, or when the
/// type of the field is none of these (a properties field, `id`, a field class of a module), which may take it.
fn unsupported_property(
    session: &mut SessionInfo,
    walker: &DeepFieldEvalWalker,
    field: &str,
    property: &str,
) -> Option<String> {
    if walker.last_field_has_type(session, &["datetime"], &["Datetime"]) {
        return (!DATE_PROPERTIES.contains(&property) && !TIME_PROPERTIES.contains(&property))
            .then(|| format!("a datetime has no property `.{property}`"));
    }
    if walker.last_field_has_type(session, &["date"], &["Date"]) {
        return (!DATE_PROPERTIES.contains(&property)).then(|| format!("a date has no property `.{property}`"));
    }
    let plain = walker.last_field_has_type(
        session,
        &[
            "char", "text", "html", "integer", "float", "monetary", "boolean", "selection", "binary", "json",
            "reference", "many2one_reference",
        ],
        &[
            "Char", "Text", "Html", "Integer", "Float", "Monetary", "Boolean", "Selection", "Binary", "Image", "Json",
            "Reference", "Many2oneReference",
        ],
    );
    if !plain || (field == "display_name" && property == "no_error") {
        return None;
    }
    Some(format!("`{field}` has no property `.{property}`"))
}

/// A char that `regex_order` takes in the name of a field or property, and that a field name has.
fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The key given to `sorted`, with where it is given.
struct SortedKey<'a> {
    key: &'a ExprStringLiteral,
    model: Option<ModelSymbolKey>,
    from_module: Option<ModuleKey>,
    call: CallSite<'a>,
}

impl SortedKey<'_> {
    /// Validate one item of a key from 19.0, e.g. `partner_id.id:func desc`, after its keywords.
    /// `field.property:func` must match `regex_order`, then its field must exist and, if relational, be a many2one
    /// with no property or `.id`.
    fn check_item(&self, session: &mut SessionInfo, diagnostics: &mut Vec<Diag>, item: &OrderItem) {
        let Some((word, start)) = item.first_word() else {
            return;
        };
        let mut push = |session: &SessionInfo, detail: &str, from: usize, to: usize| {
            push_order_diagnostic(session, diagnostics, DiagnosticCode::OLS03029, &[detail], self.key, from, to);
        };
        let (term, func) = match word.split_once(':') {
            Some((term, func)) => (term, Some(func)),
            None => (word, None),
        };
        let (field, property) = match term.split_once('.') {
            Some((field, property)) => (field, Some(property)),
            None => (term, None),
        };
        if field.is_empty() {
            push(session, &format!("missing field before `{word}`"), start, start + word.len());
            return;
        }
        let property_start = start + field.len() + 1;
        if let Some(property) = property {
            if let Some(second) = property.find('.') {
                push(session, EXTRA_PATH, property_start + second, start + term.len());
                return;
            }
            if property.is_empty() {
                push(session, "missing property after `.`", property_start - 1, property_start);
                return;
            }
        }
        // `:func` is not read, but it must be a name of letters and `_`
        if let Some(func) = func
            && (func.is_empty() || !func.chars().all(|c| c.is_ascii_alphabetic() || c == '_'))
        {
            let colon = start + term.len();
            push(session, &format!("`:{func}` is not a function name"), colon, start + word.len());
            return;
        }
        let not_a_name = |name: &str| !name.chars().all(is_name_char);
        if not_a_name(field) {
            push(session, &format!("`{field}` is not a field name"), start, start + field.len());
            return;
        }
        if let Some(property) = property
            && not_a_name(property)
        {
            let detail = format!("`{property}` is not a property name");
            push(session, &detail, property_start, property_start + property.len());
            return;
        }
        let Some(walker) = self.find_field(session, diagnostics, field, start) else {
            return;
        };
        if walker.last_field_is_many2one(session) {
            if let Some(property) = property
                && property != "id"
            {
                let detail = format!("only `.id` is allowed, not `.{property}`");
                push_order_diagnostic(
                    session,
                    diagnostics,
                    DiagnosticCode::OLS03029,
                    &[&detail],
                    self.key,
                    property_start,
                    property_start + property.len(),
                );
            }
        } else if walker.last_field_is_relational(session) {
            push_order_diagnostic(
                session,
                diagnostics,
                DiagnosticCode::OLS03029,
                &["only a many2one field can sort among relational fields"],
                self.key,
                start,
                start + field.len(),
            );
        } else if let Some(property) = property
            && let Some(detail) = unsupported_property(session, &walker, field, property)
        {
            push_order_diagnostic(
                session,
                diagnostics,
                DiagnosticCode::OLS03029,
                &[&detail],
                self.key,
                property_start,
                property_start + property.len(),
            );
        }
    }

    /// Look up the field `name`, at `start` in the key, on the model, when it is a known class.
    /// Returns the walker that found it, or None when it is not found or the model is not known.
    /// A name that is no field is OLS03014, unless it may be a field at run time: a manual field (`x_name`), a field
    /// of a concrete model for an abstract one, or a field of an optional module the call checks for.
    fn find_field(
        &self,
        session: &mut SessionInfo,
        diagnostics: &mut Vec<Diag>,
        name: &str,
        start: usize,
    ) -> Option<DeepFieldEvalWalker> {
        let model = self.model?;
        let class = model.as_class_key()?;
        let mut walker = DeepFieldEvalWalker::new(class.into(), self.from_module);
        if !walker.get_model_fields(session, class.into(), name).is_empty() {
            return Some(walker);
        }
        let may_be_field = may_be_added_field(session, class.into(), name)
            || is_field_of_some_model(session, class.into(), name)
            || guarded_field(session, model, self.from_module, self.call, None, name, self.key.range().start());
        if !may_be_field {
            push_order_diagnostic(
                session,
                diagnostics,
                DiagnosticCode::OLS03014,
                &[],
                self.key,
                start,
                start + name.len(),
            );
        }
        None
    }
}

/// Report `code` on `order_string[start..end]`, or on the whole string if that piece can't be
/// found in the file.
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
