//! Whether Odoo can store a value in a field of a model: checked on an attribute assignment on records
//! (`records.sequence = "x"`), on the dicts of values given to `create`, `write`, `copy`... and on the
//! items set in the values an override of those methods is given (`vals["sequence"] = "x"`).
//!
//! The rules are those of the `convert_to_cache` and `write_batch` methods of the fields, and of
//! `convert_to_column` for what `create` puts in a column: a value is reported only when Odoo raises on
//! it, or empties the field instead of storing it, and when every type the value may have is such.
//! Nothing is reported on a value or a field that is not known.

use std::collections::VecDeque;
use std::ops::ControlFlow;

use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
use ruff_python_ast::{Expr, Number, Stmt, StmtFunctionDef, UnaryOp};
use ruff_text_size::{Ranged, TextSize};

use crate::constants::{BuildSteps, OYarn};
use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::evaluation::{Evaluation, EvaluationSymbolPtr, EvaluationValue};
use crate::core::evaluation_context::{ContextKey, ContextValue};
use crate::core::generics;
use crate::core::inherited_parameters::{find_declaration, takes_one_dict};
use crate::core::python_validator::record_values::model_name_of;
use crate::core::python_validator::selection_values::check_given;
use crate::core::symbols::SymbolTable;
use crate::core::symbols::function_symbol::ArgumentType;
use crate::core::symbols::symbol_keys::{ClassKey, FunctionKey, ModelSymbolKey, ModuleKey, SourceFileKey, SymbolKey, VariableKey};
use crate::odoo_version::OdooVersion;
use crate::threads::SessionInfo;
use crate::utils::{HashMap, HashSet};

/// How a value reaches the field.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Access {
    /// `create`, and `copy`, whose values go to `create`: the values are converted to those of the
    /// columns.
    Create,
    /// `write`: the values are converted to those of the cache, and go to the database.
    Write,
    /// `record.field = value`, and `update`, which does that.
    Assign,
    /// `new`: the values only go to the cache, and the model of records is not checked.
    New,
}

impl Access {
    /// How the method `name` of the ORM stores the values it is given.
    pub(crate) fn of_method(name: &str) -> Access {
        match name {
            // not `copy_data`, which only builds a dict of what it is given
            "create" | "copy" => Access::Create,
            "update" => Access::Assign,
            "new" => Access::New,
            _ => Access::Write,
        }
    }
}

/// The diagnostic of the value `value` stored in the field `name` of `model`, if Odoo cannot store it.
/// `scope` is where `value` is evaluated, at `max_infer`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_field_value(
    session: &mut SessionInfo,
    model: ModelSymbolKey,
    from_module: Option<ModuleKey>,
    name: &str,
    value: &Expr,
    scope: SymbolKey,
    max_infer: TextSize,
    access: Access,
) -> Option<Diag> {
    // `new` only puts the values in the cache, and does not check them
    if access != Access::New
        && let Some(diagnostic) = check_given(session, model, name, value).into_iter().next()
    {
        return Some(diagnostic);
    }
    let model_name = model_name_of(session, model)?;
    let fields = field_definitions(session, model, from_module, name, false)?;
    let mut givens = vec![];
    if !givens_of(session, value, scope, max_infer, &mut givens) || givens.is_empty() {
        return None;
    }
    let version = session.sync_odoo.version;
    let comodels: Vec<&str> = fields.iter().filter_map(|field| field.comodel.as_deref()).collect();
    for given in &givens {
        let other_model = match &given.type_ {
            Type::Record(record) => is_other_model(session, record, &comodels),
            _ => false,
        };
        if !fields
            .iter()
            .all(|field| refuses(field, given, access, other_model, version))
        {
            return None;
        }
    }
    if may_be_redefined(session, model, from_module, name, &fields) {
        return None;
    }
    let field = &fields[0];
    let refused = describe(field, &givens);
    create_diag(
        session,
        DiagnosticCode::OLS03031,
        &[name, &model_name, &field.class_name, &refused],
        value.range(),
    )
}

/// Operators of a domain that compare the value itself, not a pattern, a tree or another domain.
const COMPARING: &[&str] = &["=", "!=", "=?", "==", "<>", "<", ">", "<=", ">=", "in", "not in"];

/// The diagnostic of the domain leaf `(name, operator, value)`, `name` being a field of `model`, when the database
/// cannot compare them. `searches`: the domain goes to the database, not to a loop over records (`filtered_domain`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_compared_value(
    session: &mut SessionInfo,
    model: ModelSymbolKey,
    from_module: Option<ModuleKey>,
    name: &str,
    operator: &Expr,
    value: &Expr,
    scope: SymbolKey,
    searches: bool,
) -> Option<Diag> {
    let Expr::StringLiteral(operator) = operator else {
        return None;
    };
    let operator = operator.value.to_str();
    if !COMPARING.contains(&operator) {
        return None;
    }
    let model_name = model_name_of(session, model)?;
    let fields = field_definitions(session, model, from_module, name, true)?;
    // a method of the field may get the value (`search=`), and read it in its own way
    if !fields.iter().all(|field| field.column || field.kind == FieldKind::X2many) {
        return None;
    }
    let version = session.sync_odoo.version;
    let lists = matches!(operator, "in" | "not in");
    let items = match value {
        Expr::List(_) | Expr::Tuple(_) if lists || matches!(operator, "=" | "!=") => elements(value),
        _ => None,
    };
    let is_list = items.is_some();
    for item in items.unwrap_or(std::slice::from_ref(value)) {
        let mut givens = vec![];
        if !givens_of(session, item, scope, item.start(), &mut givens) {
            continue;
        }
        // no value
        givens.retain(|given| !matches!(given.type_, Type::None | Type::Bool) && given.truth != Truth::False);
        let needs_list = lists && !is_list && searches && version < (18, 2);
        let is_refused = |field: &FieldDefinition, given: &Given| {
            is_incomparable(field.kind, given, version)
                || (needs_list && is_no_list(field.kind, &given.type_))
        };
        if givens.is_empty() || !givens.iter().all(|given| fields.iter().all(|field| is_refused(field, given))) {
            continue;
        }
        if may_be_redefined(session, model, from_module, name, &fields) {
            return None;
        }
        let field = &fields[0];
        let refused = describe(field, &givens);
        let of_list = !givens.iter().all(|given| is_incomparable(field.kind, given, version));
        let refused = if of_list { format!("{refused}: `{operator}` takes a list or a tuple") } else { refused };
        return create_diag(
            session,
            DiagnosticCode::OLS03037,
            &[name, &model_name, &field.class_name, &refused],
            item.range(),
        );
    }
    None
}

/// Whether a column of the kind `field` cannot be compared with `given`.
fn is_incomparable(field: FieldKind, given: &Given, version: OdooVersion) -> bool {
    match (field, &given.type_) {
        // records in place of their ids: `Domain` reads the ids itself
        (_, Type::Record(_)) => version < (18, 2),
        (FieldKind::Integer | FieldKind::Float, Type::Str) => unreadable(given, is_python_float),
        (FieldKind::Integer | FieldKind::Float, Type::Date | Type::Datetime | Type::Dict) => true,
        (FieldKind::Date | FieldKind::Datetime, Type::Str) => {
            given.text.as_deref().is_some_and(|text| !is_searched_date(text, version))
        }
        (FieldKind::Date | FieldKind::Datetime, Type::Int | Type::Float | Type::Dict) => true,
        (FieldKind::Many2one | FieldKind::X2many, Type::Date | Type::Datetime | Type::Dict) => true,
        _ => false,
    }
}

/// Before 18.2 a search raises on `in` with a value that is neither a list nor a tuple. A relation also takes a name.
fn is_no_list(field: FieldKind, type_: &Type) -> bool {
    let is_one = matches!(type_, Type::Int | Type::Float | Type::Date | Type::Datetime);
    match field {
        FieldKind::X2many => false,
        FieldKind::Many2one => is_one || *type_ == Type::Set,
        _ => is_one || matches!(type_, Type::Str | Type::Set),
    }
}

/// Whether a domain may compare a date with `text`: a date of the calendar, a word PostgreSQL reads, and since 19.0
/// the relative dates of `parse_date` (`today -7d =monday`).
fn is_searched_date(text: &str, version: OdooVersion) -> bool {
    let text = text.trim();
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && text[digits..].starts_with('-') {
        return is_calendar_date(text, version >= (19, 0));
    }
    if version >= (19, 0) {
        return is_relative_date(text);
    }
    digits > 0
        // the versions between 18.0 and 19.0 changed this one by one
        || (version > (18, 0) && is_relative_date(text))
        || ["today", "now", "yesterday", "tomorrow", "epoch", "infinity", "-infinity"].contains(&text.to_lowercase().as_str())
}

/// Whether `text` starts with a day of the calendar (`2026-01-31`); what follows it is the time.
fn is_calendar_date(text: &str, padded: bool) -> bool {
    let day = text.split([' ', 'T']).next().unwrap_or_default();
    // the day of a week: `2026-W05-1`
    if day.contains('W') {
        return true;
    }
    let parts: Vec<&str> = day.split('-').collect();
    let numbers: Vec<_> = parts.iter().map(|part| part.parse::<u32>()).collect();
    let [Ok(year), Ok(month), Ok(day)] = numbers[..] else {
        return false;
    };
    let is_leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let last = match month {
        2 if is_leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return false,
    };
    (1..=last).contains(&day) && (!padded || parts.iter().map(|part| part.len()).eq([4, 2, 2]))
}

/// `today -7d =monday +3H`
fn is_relative_date(text: &str) -> bool {
    const WEEKDAYS: &[&str] =
        &["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday", "week_start"];
    let mut terms = text.split_whitespace().peekable();
    if terms.peek().is_none() {
        return false;
    }
    terms.next_if(|term| matches!(*term, "today" | "now"));
    terms.all(|term| {
        let Some(rest) = term.strip_prefix(['+', '-', '=']) else {
            return false;
        };
        let number = rest.strip_suffix(['d', 'w', 'm', 'y', 'H', 'M', 'S']);
        WEEKDAYS.contains(&rest) || number.is_some_and(|number| number.parse::<u32>().is_ok())
    })
}

/// The diagnostics of `target = value` when `target` is a field of records.
pub(super) fn check_attribute_assignment(
    session: &mut SessionInfo,
    target: &Expr,
    value: &Expr,
    scope: SymbolKey,
    from_module: Option<ModuleKey>,
    max_infer: TextSize,
) -> Vec<Diag> {
    // `a.x, a.y = 1, "s"`
    if let Some(pairs) = unpacked(target, value) {
        return pairs
            .into_iter()
            .flat_map(|(target, value)| {
                check_attribute_assignment(session, target, value, scope, from_module, max_infer)
            })
            .collect();
    }
    let Expr::Attribute(attribute) = target else {
        return vec![];
    };
    let name = attribute.attr.as_str();
    // fields have no such names
    if name.starts_with('_') {
        return vec![];
    }
    let Some(models) = record_models(session, &attribute.value, scope, max_infer) else {
        return vec![];
    };
    // several models: every one refuses the value
    let mut first = None;
    for model in models {
        let Some(diagnostic) = check_field_value(
            session,
            model,
            from_module,
            name,
            value,
            scope,
            max_infer,
            Access::Assign,
        ) else {
            return vec![];
        };
        first.get_or_insert(diagnostic);
    }
    first.into_iter().collect()
}

/// The variables of a method of the ORM that hold the values it is given.
#[derive(Debug)]
pub(super) struct ValuesVariables {
    model: ClassKey,
    from_module: Option<ModuleKey>,
    access: Access,
    dicts: HashSet<String>,
    /// The parameter of `create`: a list of dicts of values, but for a `create` that takes one dict.
    list: Option<String>,
}

/// The methods of the ORM that are given values, with the usual name of their parameter.
const VALUES_PARAMETERS: &[(&str, &str)] = &[
    ("create", "vals_list"),
    ("write", "vals"),
    ("update", "values"),
    ("new", "values"),
    ("copy", "default"),
    ("copy_data", "default"),
];

/// The values of the method `function`, when it overrides one of the ORM that is given values, and
/// their parameter is annotated with `ValuesType`, or is not annotated and takes its type from a method
/// it overrides, whatever annotation that one has.
pub(super) fn values_variables(
    session: &mut SessionInfo,
    function: FunctionKey,
    definition: &StmtFunctionDef,
    file: SourceFileKey,
) -> Option<ValuesVariables> {
    let method = definition.name.as_str();
    let (_, usual_name) = VALUES_PARAMETERS.iter().find(|(name, _)| *name == method)?;
    let SymbolKey::Class(class) = SymbolKey::from(session.st()[function].parent()) else {
        return None;
    };
    session.st()[class]._model.as_ref()?;
    if session.st()[function].is_static {
        return None;
    }
    let positional: Vec<_> = definition
        .parameters
        .posonlyargs
        .iter()
        .chain(&definition.parameters.args)
        .collect();
    let index = positional
        .iter()
        .position(|parameter| parameter.name().as_str() == *usual_name)
        .unwrap_or(1);
    let parameter = positional.get(index).filter(|_| index > 0)?;
    let from_module = session.st().find_module(class);
    match parameter.annotation() {
        Some(annotation) if !names_values_type(annotation) => return None,
        Some(_) => {}
        None => {
            let argument = session.st()[function].args.get(index)?;
            if !matches!(argument.arg_type, ArgumentType::POS_ONLY | ArgumentType::ARG) {
                return None;
            }
            find_declaration(session, class, function, index, from_module)?;
        }
    }
    let name = parameter.name().to_string();
    let list = (method == "create"
        && !takes_one_dict(session, function, definition, file, BuildSteps::VALIDATION))
        .then(|| name.clone());
    let mut dicts: HashSet<String> = HashSet::default();
    dicts.insert(name);
    let mut elements_of_list = vec![];
    if let Some(list) = &list {
        let mut loops = ElementLoops { list, names: vec![] };
        definition.body.iter().for_each(|statement| loops.visit_stmt(statement));
        elements_of_list = loops.names;
        dicts.extend(elements_of_list.iter().cloned());
    }
    // a variable bound to anything else than values made of itself may hold something else
    let mut bindings = OtherBindings {
        dicts: &dicts,
        list: list.as_deref(),
        found: HashSet::default(),
    };
    definition
        .body
        .iter()
        .for_each(|statement| bindings.visit_stmt(statement));
    let mut other = bindings.found;
    // the loops over a list bound to something else may be over anything
    if list.as_ref().is_some_and(|list| other.contains(list)) {
        other.extend(elements_of_list);
    }
    let list = list.filter(|list| !other.contains(list));
    dicts.retain(|name| !other.contains(name));
    Some(ValuesVariables {
        model: class,
        from_module,
        access: Access::of_method(method),
        dicts,
        list,
    })
}

impl ValuesVariables {
    /// The diagnostics of `vals["field"] = value`.
    pub(super) fn check_assignment(
        &self,
        session: &mut SessionInfo,
        target: &Expr,
        value: &Expr,
        scope: SymbolKey,
        max_infer: TextSize,
    ) -> Vec<Diag> {
        if let Some(pairs) = unpacked(target, value) {
            return pairs
                .into_iter()
                .flat_map(|(target, value)| self.check_assignment(session, target, value, scope, max_infer))
                .collect();
        }
        let Expr::Subscript(subscript) = target else {
            return vec![];
        };
        let Expr::StringLiteral(key) = subscript.slice.as_ref() else {
            return vec![];
        };
        if !self.holds_values(&subscript.value) {
            return vec![];
        }
        self.check_item(session, key.value.to_str(), value, scope, max_infer)
            .into_iter()
            .collect()
    }

    /// The diagnostics of `vals.update({"field": value}, other=value)` and `vals.setdefault("field", value)`.
    pub(super) fn check_call(
        &self,
        session: &mut SessionInfo,
        expr: &Expr,
        scope: SymbolKey,
        max_infer: TextSize,
    ) -> Vec<Diag> {
        let Expr::Call(call) = expr else {
            return vec![];
        };
        let Expr::Attribute(method) = call.func.as_ref() else {
            return vec![];
        };
        if !self.holds_values(&method.value) {
            return vec![];
        }
        let mut items: Vec<(&str, &Expr)> = vec![];
        match method.attr.as_str() {
            "update" => {
                if let Some(Expr::Dict(dict)) = call.arguments.args.first() {
                    items.extend(dict.items.iter().filter_map(|item| match &item.key {
                        Some(Expr::StringLiteral(key)) => Some((key.value.to_str(), &item.value)),
                        _ => None,
                    }));
                }
                items.extend(
                    call.arguments
                        .keywords
                        .iter()
                        .filter_map(|keyword| Some((keyword.arg.as_ref()?.as_str(), &keyword.value))),
                );
            }
            "setdefault" => {
                if let [Expr::StringLiteral(key), value] = call.arguments.args.as_ref() {
                    items.push((key.value.to_str(), value));
                }
            }
            _ => {}
        }
        items
            .into_iter()
            .filter_map(|(key, value)| self.check_item(session, key, value, scope, max_infer))
            .collect()
    }

    /// Whether `expr` holds a dict of values: `vals`, `vals_list[0]`.
    fn holds_values(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Name(name) => self.dicts.contains(name.id.as_str()),
            Expr::Subscript(subscript) => {
                let Expr::Name(list) = subscript.value.as_ref() else {
                    return false;
                };
                Some(list.id.as_str()) == self.list.as_deref()
                    && !subscript.slice.is_string_literal_expr()
                    && !subscript.slice.is_slice_expr()
            }
            _ => false,
        }
    }

    fn check_item(
        &self,
        session: &mut SessionInfo,
        key: &str,
        value: &Expr,
        scope: SymbolKey,
        max_infer: TextSize,
    ) -> Option<Diag> {
        check_field_value(
            session,
            self.model.into(),
            self.from_module,
            key,
            value,
            scope,
            max_infer,
            self.access,
        )
    }
}

/// The items of a tuple or a list.
fn elements(expr: &Expr) -> Option<&[Expr]> {
    match expr {
        Expr::Tuple(tuple) => Some(&tuple.elts),
        Expr::List(list) => Some(&list.elts),
        _ => None,
    }
}

/// What each target of `a, b = x, y` is given. `None` unless both sides are tuples or lists; no pair
/// when the positions do not tell it, with a starred item or sides of different lengths.
fn unpacked<'a>(target: &'a Expr, value: &'a Expr) -> Option<Vec<(&'a Expr, &'a Expr)>> {
    let (targets, values) = (elements(target)?, elements(value)?);
    if targets.len() != values.len() || targets.iter().chain(values).any(Expr::is_starred_expr) {
        return Some(vec![]);
    }
    Some(targets.iter().zip(values).collect())
}

/// The models of the records `expr` is. `None` when it may be something else.
pub(super) fn record_models(
    session: &mut SessionInfo,
    expr: &Expr,
    scope: SymbolKey,
    max_infer: TextSize,
) -> Option<Vec<ModelSymbolKey>> {
    let (evaluations, _) = Evaluation::eval_from_ast(
        session,
        expr,
        scope,
        &max_infer,
        false,
        &mut vec![vec![], vec![], vec![]],
    );
    let mut models: HashMap<OYarn, ModelSymbolKey> = HashMap::default();
    for evaluation in evaluations {
        let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], Some(scope));
        if generics::may_be_of_unknown_type(&ptr) {
            return None;
        }
        for target in SymbolTable::follow_ref(&ptr, session, None, false, false, None, None) {
            let (EvaluationSymbolPtr::WEAK(weak) | EvaluationSymbolPtr::SELF(weak)) = &target else {
                return None;
            };
            if weak.instance != Some(true) {
                return None;
            }
            let model = weak.weak.upgrade(session.st())?.as_model_symbol_key()?;
            models.entry(model_name_of(session, model)?).or_insert(model);
        }
    }
    (!models.is_empty()).then(|| models.into_values().collect())
}

/// Whether the annotation names `ValuesType`: `ValuesType`, `list[ValuesType]`,
/// `ValuesType | None`, `"ValuesType"`...
fn names_values_type(annotation: &Expr) -> bool {
    match annotation {
        Expr::Name(name) => name.id.as_str() == "ValuesType",
        Expr::Attribute(attribute) => attribute.attr.as_str() == "ValuesType",
        Expr::Subscript(subscript) => names_values_type(&subscript.slice),
        Expr::Tuple(tuple) => tuple.elts.iter().any(names_values_type),
        Expr::BinOp(operation) => names_values_type(&operation.left) || names_values_type(&operation.right),
        Expr::StringLiteral(string) => string.value.to_str().contains("ValuesType"),
        _ => false,
    }
}

/// The variables of `for vals in vals_list:`.
struct ElementLoops<'a> {
    list: &'a str,
    names: Vec<String>,
}

impl<'a> Visitor<'a> for ElementLoops<'_> {
    fn visit_stmt(&mut self, statement: &'a Stmt) {
        if let Stmt::For(for_) = statement
            && let (Expr::Name(target), Expr::Name(iterated)) = (for_.target.as_ref(), for_.iter.as_ref())
            && iterated.id.as_str() == self.list
        {
            self.names.push(target.id.to_string());
        }
        if !matches!(statement, Stmt::FunctionDef(_) | Stmt::ClassDef(_)) {
            walk_stmt(self, statement);
        }
    }
}

/// The variables of `dicts` bound to something that is not made of themselves.
struct OtherBindings<'a> {
    dicts: &'a HashSet<String>,
    list: Option<&'a str>,
    found: HashSet<String>,
}

impl OtherBindings<'_> {
    fn bound(&mut self, target: &Expr, value: Option<&Expr>) {
        match target {
            Expr::Name(name) if self.dicts.contains(name.id.as_str()) => {
                if !value.is_some_and(|value| is_made_of(value, name.id.as_str())) {
                    self.found.insert(name.id.to_string());
                }
            }
            Expr::Starred(starred) => self.bound(&starred.value, None),
            Expr::Tuple(tuple) => tuple.elts.iter().for_each(|target| self.bound(target, None)),
            Expr::List(list) => list.elts.iter().for_each(|target| self.bound(target, None)),
            _ => {}
        }
    }
}

impl<'a> Visitor<'a> for OtherBindings<'_> {
    fn visit_stmt(&mut self, statement: &'a Stmt) {
        match statement {
            Stmt::Assign(assign) => assign
                .targets
                .iter()
                .for_each(|target| self.bound(target, Some(&assign.value))),
            Stmt::AnnAssign(assign) => {
                if let Some(value) = &assign.value {
                    self.bound(&assign.target, Some(value));
                }
            }
            Stmt::For(for_) => {
                // the loop that makes it an element of the list
                let element = match for_.iter.as_ref() {
                    Expr::Name(iterated) => Some(iterated.id.as_str()) == self.list,
                    _ => false,
                };
                if !element {
                    self.bound(&for_.target, None);
                }
            }
            Stmt::With(with) => with
                .items
                .iter()
                .filter_map(|item| item.optional_vars.as_deref())
                .for_each(|target| self.bound(target, None)),
            _ => {}
        }
        if !matches!(statement, Stmt::FunctionDef(_) | Stmt::ClassDef(_)) {
            walk_stmt(self, statement);
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::Named(named) = expr {
            self.bound(&named.target, Some(&named.value));
        }
        walk_expr(self, expr);
    }
}

/// Whether `value` is a dict of values still: `dict(vals, x=1)`, `vals.copy()`, `{**vals}`,
/// `default or {}`, and the empty dict of `if default is None: default = {}`.
fn is_made_of(value: &Expr, name: &str) -> bool {
    match value {
        Expr::Name(other) => other.id.as_str() == name,
        Expr::Dict(dict) => {
            dict.items.is_empty()
                || dict
                    .items
                    .iter()
                    .any(|item| item.key.is_none() && is_made_of(&item.value, name))
        }
        Expr::Call(call) => match call.func.as_ref() {
            Expr::Name(function) if function.id.as_str() == "dict" => {
                call.arguments.is_empty() || call.arguments.args.iter().any(|argument| is_made_of(argument, name))
            }
            Expr::Attribute(method) if method.attr.as_str() == "copy" => is_made_of(&method.value, name),
            _ => false,
        },
        Expr::BoolOp(operation) => operation.values.iter().any(|value| is_made_of(value, name)),
        Expr::BinOp(operation) => is_made_of(&operation.left, name) || is_made_of(&operation.right, name),
        Expr::If(ternary) => is_made_of(&ternary.body, name) && is_made_of(&ternary.orelse, name),
        _ => false,
    }
}

/// The fields whose values Odoo converts in a way that can fail. The others take anything.
#[derive(Clone, Copy, PartialEq)]
enum FieldKind {
    Integer,
    Float,
    Date,
    Datetime,
    Many2one,
    X2many,
    /// A field of Odoo that takes any value.
    Any,
}

/// A definition of a field.
struct FieldDefinition {
    kind: FieldKind,
    class_name: String,
    comodel: Option<String>,
    /// Surely stored in a column: its class is one of Odoo, and its arguments tell it.
    column: bool,
    /// The class that declares it.
    owner: Option<ClassKey>,
}

/// The definitions of the field `name` of `model`. `None` when there is none, or when one of them is
/// of a field that takes any value (unless `any`), or of which this is not known.
fn field_definitions(
    session: &mut SessionInfo,
    model: ModelSymbolKey,
    from_module: Option<ModuleKey>,
    name: &str,
    any: bool,
) -> Option<Vec<FieldDefinition>> {
    let symbols = SymbolTable::get_member_symbol(
        session,
        model.into(),
        name,
        from_module,
        false,
        true,
        false,
        true,
        false,
    )
    .0;
    let mut definitions = vec![];
    for symbol in symbols {
        let SymbolKey::Variable(variable) = symbol else {
            return None;
        };
        let evaluations = session.st()[variable].evaluations.clone();
        if evaluations.is_empty() {
            return None;
        }
        for evaluation in evaluations {
            let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            let targets = SymbolTable::follow_ref(&ptr, session, None, true, false, None, None);
            if targets.is_empty() {
                return None;
            }
            for target in targets {
                let class = target.upgrade_weak(session.st())?;
                let SymbolKey::Class(class_key) = class else {
                    return None;
                };
                if !SymbolTable::is_field_class(session, class) {
                    return None;
                }
                let kind = match field_kind(session, class_key) {
                    Some(kind) => kind,
                    None if any && is_of_odoo_fields(session, class_key) => FieldKind::Any,
                    None => return None,
                };
                let comodel = target
                    .get_weak()
                    .context
                    .get(ContextKey::ComodelName)
                    .filter(|value| matches!(value, ContextValue::STRING(_)))
                    .map(|value| value.as_str().to_string());
                let context = &target.get_weak().context;
                // only a call of the field class has a `FieldParent`: of another value the arguments are not known
                let column = context.get(ContextKey::FieldParent).is_some()
                    && context.get(ContextKey::ColumnUnsure).is_none()
                    && is_of_odoo_fields(session, class_key);
                let owner = match SymbolKey::from(session.st()[variable].parent()) {
                    SymbolKey::Class(owner) => Some(owner),
                    _ => None,
                };
                definitions.push(FieldDefinition {
                    kind,
                    class_name: session.st()[class_key].name.to_string(),
                    comodel,
                    column,
                    owner,
                });
            }
        }
    }
    (!definitions.is_empty()).then_some(definitions)
}

/// Whether a class binds `name` to a value that is not known, in `model` or in the model of one of `fields`
/// (that of an `_inherits`): it may be a field of any kind, which replaces those found. What is known to be no
/// field changes nothing, as Odoo sets the field over a method or another attribute of its name. Asked only
/// of a value about to be reported.
fn may_be_redefined(
    session: &mut SessionInfo,
    model: ModelSymbolKey,
    from_module: Option<ModuleKey>,
    name: &str,
    fields: &[FieldDefinition],
) -> bool {
    let mut classes: Vec<(OYarn, SymbolKey)> = vec![];
    let owners = fields
        .iter()
        .filter_map(|field| Some(ModelSymbolKey::Class(field.owner?)));
    for class in std::iter::once(model).chain(owners) {
        let Some(model_name) = model_name_of(session, class) else {
            continue;
        };
        if classes.iter().all(|(other, _)| *other != model_name) {
            classes.push((model_name, class.into()));
        }
    }
    classes.into_iter().any(|(_, class)| {
        let symbols =
            SymbolTable::get_member_symbol(session, class, name, from_module, false, false, false, true, false).0;
        symbols
            .into_iter()
            .any(|symbol| matches!(symbol, SymbolKey::Variable(variable) if has_unknown_value(session, variable)))
    })
}

/// Whether one of the values of `variable` is not known.
pub(super) fn has_unknown_value(session: &mut SessionInfo, variable: VariableKey) -> bool {
    let evaluations = session.st()[variable].evaluations.clone();
    evaluations.is_empty()
        || evaluations.iter().any(|evaluation| {
            // a call of which nothing is known to be returned is `None` too: only the literal tells
            let literal_none =
                matches!(&evaluation.value, Some(EvaluationValue::CONSTANT(value)) if value.is_none_literal_expr());
            let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            if Evaluation::may_be_any(session, &ptr, 0) {
                return true;
            }
            let targets = SymbolTable::follow_ref(&ptr, session, None, false, false, None, None);
            targets.is_empty()
                || targets.iter().any(|target| match target {
                    EvaluationSymbolPtr::NONE => !literal_none,
                    EvaluationSymbolPtr::WEAK(weak) | EvaluationSymbolPtr::SELF(weak) => {
                        match weak.weak.upgrade(session.st()) {
                            None | Some(SymbolKey::Variable(_)) => true,
                            Some(SymbolKey::Class(class)) => {
                                weak.instance == Some(true) && says_nothing(session, class)
                            }
                            Some(_) => false,
                        }
                    }
                    _ => true,
                })
        })
}

/// Whether `class` is `object` or `Any`: an instance of it may be a field.
fn says_nothing(session: &SessionInfo, class: ClassKey) -> bool {
    [("builtins", "object"), ("typing", "Any")]
        .iter()
        .any(|&(module, name)| {
            session
                .sync_odoo
                .match_tree_from_any_entry(class.into(), (&[module], &[name]))
        })
}

/// The methods by which a field class takes values: a class that defines one has rules of its own.
const CONVERSIONS: &[&str] = &[
    "__set__",
    "convert_to_cache",
    "convert_to_column",
    "convert_to_column_insert",
    "convert_to_record",
    "convert_to_write",
    "write",
    "write_batch",
];

/// The kind of the field class `class`: that of the field of Odoo it derives from, unless a class
/// on the way has rules of its own. `None` when it takes anything, or when this is not known.
fn field_kind(session: &SessionInfo, class: ClassKey) -> Option<FieldKind> {
    search_bases(session, class, |current| {
        if is_of_odoo_fields(session, current) {
            let kind = match session.st()[current].name.as_str() {
                "Integer" | "Many2oneReference" => FieldKind::Integer,
                "Float" | "Monetary" => FieldKind::Float,
                "Date" => FieldKind::Date,
                "Datetime" => FieldKind::Datetime,
                "Many2one" => FieldKind::Many2one,
                "One2many" | "Many2many" => FieldKind::X2many,
                "Boolean"
                | "Char"
                | "Text"
                | "Html"
                | "Selection"
                | "Reference"
                | "Binary"
                | "Image"
                | "Json"
                | "Properties"
                | "PropertiesDefinition"
                | "Id" => return ControlFlow::Break(None),
                _ => return ControlFlow::Continue(()),
            };
            return ControlFlow::Break(Some(kind));
        }
        let converts = CONVERSIONS.iter().any(|method| {
            !session
                .st()
                .get_sub_symbol(current.into(), method, u32::MAX)
                .symbols
                .is_empty()
        });
        if converts {
            ControlFlow::Break(None)
        } else {
            ControlFlow::Continue(())
        }
    })
}

/// Whether `class` is declared by the fields of Odoo.
fn is_of_odoo_fields(session: &SessionInfo, class: ClassKey) -> bool {
    let tree = session.sync_odoo.get_main_entry_tree(class);
    let modules: Vec<&str> = tree.0.iter().map(|part| part.as_str()).collect();
    match modules.as_slice() {
        ["odoo", "fields"] => true,
        ["odoo", "orm", module] => module.starts_with("fields"),
        _ => false,
    }
}

/// Visits `class`, then its bases breadth first, until `visit` breaks with the result.
fn search_bases<T>(
    session: &SessionInfo,
    class: ClassKey,
    mut visit: impl FnMut(ClassKey) -> ControlFlow<Option<T>>,
) -> Option<T> {
    let mut classes = VecDeque::from([class]);
    let mut visited = HashSet::default();
    while let Some(current) = classes.pop_front() {
        if !visited.insert(current) {
            continue;
        }
        if let ControlFlow::Break(result) = visit(current) {
            return result;
        }
        classes.extend(
            session.st()[current]
                .bases
                .iter()
                .filter_map(|base| base.upgrade(session.st())),
        );
    }
    None
}

/// The types of values the fields tell apart.
#[derive(Clone, PartialEq)]
enum Type {
    None,
    Bool,
    Int,
    Float,
    Str,
    List,
    Tuple,
    Set,
    Dict,
    Date,
    Datetime,
    /// Records of the model of this name.
    Record(String),
}

/// Whether a value is truthy, when it is known.
#[derive(Clone, Copy, PartialEq)]
enum Truth {
    False,
    True,
    Unknown,
}

impl Truth {
    fn of(value: bool) -> Truth {
        if value { Truth::True } else { Truth::False }
    }
}

/// One of the values an expression may have.
struct Given {
    type_: Type,
    truth: Truth,
    /// The string, when it is known.
    text: Option<String>,
}

impl Given {
    fn new(type_: Type, truth: Truth) -> Self {
        Given {
            type_,
            truth,
            text: None,
        }
    }

    fn string(text: &str) -> Self {
        Given {
            type_: Type::Str,
            truth: Truth::of(!text.is_empty()),
            text: Some(text.to_string()),
        }
    }

    fn of_length(type_: Type, length: Option<usize>) -> Self {
        Given::new(type_, length.map_or(Truth::Unknown, |length| Truth::of(length > 0)))
    }
}

/// Whether `number` is the int `0`, which is falsy.
fn is_int_zero(number: &Number) -> bool {
    matches!(number, Number::Int(int) if int.as_u8() == Some(0))
}

/// Collects the values `expr` may have. `false` when one of them is not known.
fn givens_of(
    session: &mut SessionInfo,
    expr: &Expr,
    scope: SymbolKey,
    max_infer: TextSize,
    givens: &mut Vec<Given>,
) -> bool {
    let starred = |items: &[Expr]| items.iter().any(Expr::is_starred_expr);
    let given = match expr {
        Expr::NoneLiteral(_) => Given::new(Type::None, Truth::False),
        Expr::BooleanLiteral(boolean) => Given::new(Type::Bool, Truth::of(boolean.value)),
        Expr::NumberLiteral(number) => match &number.value {
            Number::Int(_) => Given::new(Type::Int, Truth::of(!is_int_zero(&number.value))),
            Number::Float(float) => Given::new(Type::Float, Truth::of(*float != 0.0)),
            Number::Complex { .. } => return false,
        },
        Expr::UnaryOp(operation)
            if matches!(operation.op, UnaryOp::USub | UnaryOp::UAdd) && operation.operand.is_number_literal_expr() =>
        {
            return givens_of(session, &operation.operand, scope, max_infer, givens);
        }
        Expr::UnaryOp(operation) if operation.op == UnaryOp::Not => Given::new(Type::Bool, Truth::Unknown),
        Expr::StringLiteral(string) => Given::string(string.value.to_str()),
        Expr::FString(_) => Given::new(Type::Str, Truth::Unknown),
        Expr::List(list) => Given::of_length(Type::List, (!starred(&list.elts)).then_some(list.elts.len())),
        Expr::Tuple(tuple) => Given::of_length(Type::Tuple, (!starred(&tuple.elts)).then_some(tuple.elts.len())),
        Expr::Set(set) => Given::of_length(Type::Set, (!starred(&set.elts)).then_some(set.elts.len())),
        Expr::Dict(dict) => Given::of_length(
            Type::Dict,
            dict.items
                .iter()
                .all(|item| item.key.is_some())
                .then_some(dict.items.len()),
        ),
        Expr::ListComp(_) => Given::new(Type::List, Truth::Unknown),
        Expr::SetComp(_) => Given::new(Type::Set, Truth::Unknown),
        Expr::DictComp(_) => Given::new(Type::Dict, Truth::Unknown),
        Expr::Named(named) => return givens_of(session, &named.value, scope, max_infer, givens),
        Expr::If(ternary) => {
            return givens_of(session, &ternary.body, scope, max_infer, givens)
                && givens_of(session, &ternary.orelse, scope, max_infer, givens);
        }
        Expr::BoolOp(operation) => {
            return operation
                .values
                .iter()
                .all(|value| givens_of(session, value, scope, max_infer, givens));
        }
        _ => return inferred_givens(session, expr, scope, max_infer, givens),
    };
    givens.push(given);
    true
}

/// Collects the values the inference gives `expr`. `false` when one of them is not known.
fn inferred_givens(
    session: &mut SessionInfo,
    expr: &Expr,
    scope: SymbolKey,
    max_infer: TextSize,
    givens: &mut Vec<Given>,
) -> bool {
    let (evaluations, _) = Evaluation::eval_from_ast(
        session,
        expr,
        scope,
        &max_infer,
        false,
        &mut vec![vec![], vec![], vec![]],
    );
    if evaluations.is_empty() {
        return false;
    }
    for evaluation in evaluations {
        let constant = match evaluation.follow_ref_and_get_value(session, None, &mut vec![]) {
            Some(EvaluationValue::CONSTANT(constant)) => Some(constant),
            _ => None,
        };
        let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], Some(scope));
        // the default of a parameter says nothing of the value it is given
        if Evaluation::may_be_any(session, &ptr, 0) {
            return false;
        }
        for target in SymbolTable::follow_ref(&ptr, session, None, false, false, None, None) {
            let type_ = match &target {
                EvaluationSymbolPtr::NONE => Type::None,
                EvaluationSymbolPtr::WEAK(weak) | EvaluationSymbolPtr::SELF(weak) if weak.instance == Some(true) => {
                    let Some(SymbolKey::Class(class)) = weak.weak.upgrade(session.st()) else {
                        return false;
                    };
                    let Some(type_) = type_of_instance(session, class) else {
                        return false;
                    };
                    type_
                }
                _ => return false,
            };
            let given = match constant.as_deref() {
                _ if type_ == Type::None => Given::new(type_, Truth::False),
                Some(Expr::StringLiteral(string)) if type_ == Type::Str => Given::string(string.value.to_str()),
                Some(Expr::BooleanLiteral(boolean)) if type_ == Type::Bool => {
                    Given::new(type_, Truth::of(boolean.value))
                }
                Some(Expr::NumberLiteral(number)) if is_int_zero(&number.value) => Given::new(type_, Truth::False),
                _ => Given::new(type_, Truth::Unknown),
            };
            givens.push(given);
        }
    }
    true
}

/// The type of the instances of `class`, if it is one the fields tell apart.
fn type_of_instance(session: &SessionInfo, class: ClassKey) -> Option<Type> {
    if let Some(data) = session.st()[class]._model.as_ref() {
        return Some(Type::Record(data.name.to_string()));
    }
    search_bases(session, class, |current| {
        let name = session.st()[current].name.as_str();
        let (module, type_) = match name {
            "bool" => ("builtins", Type::Bool),
            "int" => ("builtins", Type::Int),
            "float" => ("builtins", Type::Float),
            "str" => ("builtins", Type::Str),
            "list" => ("builtins", Type::List),
            "tuple" => ("builtins", Type::Tuple),
            "set" | "frozenset" => ("builtins", Type::Set),
            "dict" => ("builtins", Type::Dict),
            "date" => ("datetime", Type::Date),
            "datetime" => ("datetime", Type::Datetime),
            _ => return ControlFlow::Continue(()),
        };
        if session
            .sync_odoo
            .match_tree_from_any_entry(current.into(), (&[module], &[name]))
        {
            ControlFlow::Break(Some(type_))
        } else {
            ControlFlow::Continue(())
        }
    })
}

/// Whether records of `model` are never records of one of `comodels`. A record inferred of an abstract
/// model, or of a model a comodel inherits, may be of the comodel at run time.
fn is_other_model(session: &SessionInfo, model: &str, comodels: &[&str]) -> bool {
    if comodels.is_empty() || comodels.contains(&model) {
        return false;
    }
    let classes_of = |name: &str| -> Vec<ClassKey> {
        session
            .model_mgr()
            .get_model(name)
            .map(|model| model.get_python_symbols(session.st()).collect())
            .unwrap_or_default()
    };
    let classes = classes_of(model);
    if classes.is_empty()
        || classes
            .iter()
            .any(|&class| session.st()[class]._model.as_ref().is_some_and(|data| data.is_abstract))
    {
        return false;
    }
    let mut names: Vec<&str> = comodels.to_vec();
    let mut visited: HashSet<&str> = HashSet::default();
    while let Some(name) = names.pop() {
        if name == model {
            return false;
        }
        if !visited.insert(name) {
            continue;
        }
        for class in classes_of(name) {
            if let Some(data) = session.st()[class]._model.as_ref() {
                names.extend(data.inherit.iter().map(|name| name.as_str()));
            }
        }
    }
    true
}

/// Whether Odoo `version` raises on `given` stored in `field`, or empties it instead.
fn refuses(field: &FieldDefinition, given: &Given, access: Access, other_model: bool, version: OdooVersion) -> bool {
    let may_be_true = given.truth != Truth::False;
    match (field.kind, &given.type_) {
        // `int(value or 0)`; the cache takes the `id` of a dict, a column does not
        (FieldKind::Integer, Type::Dict) => access == Access::Create && field.column && may_be_true,
        (FieldKind::Integer, Type::Str) => unreadable(given, is_python_int),
        (FieldKind::Integer, Type::List | Type::Tuple | Type::Set) => may_be_true,
        (FieldKind::Integer, Type::Date | Type::Datetime) => true,
        // `float(value or 0.0)`: records have no `__float__`
        (FieldKind::Float, Type::Str) => unreadable(given, is_python_float),
        (FieldKind::Float, Type::List | Type::Tuple | Type::Set | Type::Dict | Type::Record(_)) => may_be_true,
        (FieldKind::Float, Type::Date | Type::Datetime) => true,
        // a falsy value empties; a date or a datetime is taken; the rest is parsed as a string
        (FieldKind::Date, Type::Str) => unreadable(given, is_date),
        (FieldKind::Datetime, Type::Str) => unreadable(given, is_datetime),
        (
            FieldKind::Date | FieldKind::Datetime,
            Type::Int | Type::Float | Type::List | Type::Tuple | Type::Set | Type::Dict | Type::Record(_),
        ) => may_be_true,
        // a `bool` of unknown value is often the `False` of "no value"
        (FieldKind::Date | FieldKind::Datetime | FieldKind::Many2one, Type::Bool) => given.truth == Truth::True,
        // an id, a pair, a record or a dict of values; anything else is no record
        (FieldKind::Many2one, Type::Str | Type::Float | Type::List | Type::Set | Type::Date | Type::Datetime) => {
            may_be_true
        }
        // a list of commands or ids, a tuple of ids, records, `False` or `None`; before 20.0, `new` also takes
        // what is falsy
        (FieldKind::X2many, Type::Str | Type::Int | Type::Float | Type::Set | Type::Dict) => {
            access != Access::New || may_be_true || version >= (20, 0)
        }
        (FieldKind::X2many, Type::Date | Type::Datetime) => true,
        (FieldKind::X2many, Type::Bool) => given.truth == Truth::True,
        (FieldKind::Many2one | FieldKind::X2many, Type::Record(_)) => other_model && access != Access::New,
        _ => false,
    }
}

/// Whether `given` is a known string that `reads` does not read, other than the empty one, which
/// is falsy.
fn unreadable(given: &Given, reads: fn(&str) -> bool) -> bool {
    given
        .text
        .as_deref()
        .is_some_and(|text| !text.is_empty() && !reads(text))
}

/// ASCII digits, with single underscores between them.
fn digits(text: &str) -> bool {
    text.split('_')
        .all(|group| !group.is_empty() && group.chars().all(|c| c.is_ascii_digit()))
}

/// Whether `text` has numeric characters beyond ASCII. `int` and `float` read the decimal digits of any
/// script (`float('١٢')` is 12.0), which are not told apart here: such a string may be a number.
fn has_other_numerals(text: &str) -> bool {
    text.chars().any(|c| !c.is_ascii() && c.is_numeric())
}

/// Whether `int(text)` may read `text`: digits with an optional sign, or `has_other_numerals`.
pub(crate) fn is_python_int(text: &str) -> bool {
    let text = text.trim();
    has_other_numerals(text) || digits(text.strip_prefix(['+', '-']).unwrap_or(text))
}

/// Whether `float(text)` may read `text`: what Rust parses as `f64`, or `has_other_numerals`.
pub(crate) fn is_python_float(text: &str) -> bool {
    let text = text.trim();
    if has_other_numerals(text) {
        return true;
    }
    let misplaced_underscore = text.char_indices().any(|(index, character)| {
        character == '_'
            && !(text[..index].ends_with(|c: char| c.is_ascii_digit())
                && text[index + 1..].starts_with(|c: char| c.is_ascii_digit()))
    });
    !misplaced_underscore && text.replace('_', "").parse::<f64>().is_ok()
}

/// `datetime.strptime(value, format)` for the directives of the formats of Odoo.
fn matches_format(value: &str, format: &str) -> bool {
    let mut rest = value;
    let mut format = format.chars();
    let (mut year, mut month, mut day) = (1900u32, 1u32, 1u32);
    while let Some(expected) = format.next() {
        if expected == '%' {
            let Some(directive) = format.next() else {
                return false;
            };
            // `%d` also takes a space before a digit other than zero
            let padded = directive == 'd'
                && rest
                    .strip_prefix(' ')
                    .is_some_and(|after| after.starts_with(|c: char| matches!(c, '1'..='9')));
            if padded {
                rest = &rest[1..];
            }
            let width = match directive {
                'Y' => 4,
                _ if padded => 1,
                _ => 2,
            };
            let length = rest.bytes().take(width).take_while(u8::is_ascii_digit).count();
            if length == 0 || (directive == 'Y' && length != 4) {
                return false;
            }
            let Ok(number) = rest[..length].parse::<u32>() else {
                return false;
            };
            let in_range = match directive {
                'Y' => {
                    year = number;
                    number >= 1
                }
                'm' => {
                    month = number;
                    (1..=12).contains(&number)
                }
                'd' => {
                    day = number;
                    (1..=31).contains(&number)
                }
                'H' => number <= 23,
                // `strptime` matches the seconds 60 and 61, and `datetime` refuses them
                'M' | 'S' => number <= 59,
                _ => false,
            };
            if !in_range {
                return false;
            }
            rest = &rest[length..];
        } else if expected == ' ' {
            let trimmed = rest.trim_start();
            if trimmed.len() == rest.len() {
                return false;
            }
            rest = trimmed;
        } else {
            let Some(after) = rest.strip_prefix(expected) else {
                return false;
            };
            rest = after;
        }
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    rest.is_empty() && day <= days
}

/// Whether `Date.to_date` may read `text`: the first ten characters are read. `strptime` takes the digits
/// of other scripts at some places, so a text with `has_other_numerals` may be a date.
fn is_date(text: &str) -> bool {
    let start: String = text.chars().take(10).collect();
    has_other_numerals(&start) || matches_format(&start, "%Y-%m-%d")
}

/// Whether `Datetime.to_datetime` may read `text`, the format being cut to the length of the value; see
/// `is_date` for `has_other_numerals`.
fn is_datetime(text: &str) -> bool {
    const FORMAT: &str = "%Y-%m-%d %H:%M:%S";
    let length = text.chars().count();
    has_other_numerals(text) || length >= 2 && matches_format(text, &FORMAT[..FORMAT.len().min(length - 2)])
}

/// How the diagnostic shows the value: a known string with what `field` expects instead, else the
/// types of `givens`.
fn describe(field: &FieldDefinition, givens: &[Given]) -> String {
    if let [
        Given {
            type_: Type::Str,
            text: Some(text),
            ..
        },
    ] = givens
    {
        let expected = match field.kind {
            FieldKind::Integer => Some("an integer"),
            FieldKind::Float => Some("a number"),
            FieldKind::Date => Some("a date ('YYYY-MM-DD')"),
            FieldKind::Datetime => Some("a datetime ('YYYY-MM-DD HH:MM:SS')"),
            FieldKind::Many2one | FieldKind::X2many | FieldKind::Any => None,
        };
        if let Some(expected) = expected {
            let shown: String = text.chars().take(40).collect();
            let cut = if shown.len() < text.len() { "..." } else { "" };
            return format!("the string '{shown}{cut}', which is not {expected}");
        }
    }
    let mut names: Vec<String> = vec![];
    for given in givens {
        let name = match &given.type_ {
            Type::None => String::from("None"),
            Type::Bool => String::from("a bool"),
            Type::Int => String::from("an int"),
            Type::Float => String::from("a float"),
            Type::Str => String::from("a str"),
            Type::List => String::from("a list"),
            Type::Tuple => String::from("a tuple"),
            Type::Set => String::from("a set"),
            Type::Dict => String::from("a dict"),
            Type::Date => String::from("a date"),
            Type::Datetime => String::from("a datetime"),
            Type::Record(model) => match &field.comodel {
                Some(comodel) => format!("a record of '{model}' (its comodel is '{comodel}')"),
                None => format!("a record of '{model}'"),
            },
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(" or ")
}

#[cfg(test)]
mod tests {
    use super::{is_date, is_datetime, is_python_float, is_python_int};

    #[test]
    fn numbers_as_python_reads_them() {
        // the digits of other scripts are not told apart from other numerals
        for text in ["1", " -12 ", "+1_000", "١٢", "½"] {
            assert!(is_python_int(text), "{text}");
        }
        for text in ["", "a", "1.5", "1__0", "_1", "0x10"] {
            assert!(!is_python_int(text), "{text}");
        }
        for text in ["1.5", " -2e3 ", "inf", "1_000.5", "7", "١٢", "-١.٥"] {
            assert!(is_python_float(text), "{text}");
        }
        for text in ["a", "1,5", "1__0", "_1", "1_"] {
            assert!(!is_python_float(text), "{text}");
        }
    }

    #[test]
    fn dates_as_odoo_reads_them() {
        for text in [
            "2024-02-29",
            "2024-1-5",
            "2024-01- 5",
            "2024-01-05 10:00:00",
            "2024-01-05T10:00",
            "２０２４-01-05",
        ] {
            assert!(is_date(text), "{text}");
        }
        for text in [
            "2023-02-29",
            "05/01/2024",
            "2024-13-01",
            "2024- 1-05",
            "2024-01- 0",
            "today",
        ] {
            assert!(!is_date(text), "{text}");
        }
        for text in [
            "2024-01-05",
            "2024-01-05 10:00",
            "2024-01-05 10:00:30",
            "2024-01- 5 10:00:59",
            "2024-01-05 1٥:00:00",
        ] {
            assert!(is_datetime(text), "{text}");
        }
        for text in [
            "2024-01-05T10:00:30",
            "2024-01-05 10:00:30.5",
            "2024-01-05 25:00:00",
            "2024-01-05 10:00:60",
            "2024-01-05 10:00:61",
            "2024-01-05 10: 5:00",
            "2024-01-05 10:00: 5",
            "now",
            "x",
        ] {
            assert!(!is_datetime(text), "{text}");
        }
    }
}
