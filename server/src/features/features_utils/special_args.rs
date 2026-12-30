use ruff_python_ast::{Expr, ExprDict, ExprStringLiteral, Operator};
use ruff_text_size::Ranged;

use crate::core::symbols::storage::{FileContentParent, SymbolTable};
use crate::core::symbols::symbol_keys::{ClassKey, SymbolKey, VariableKey};
use crate::features::ast_utils::{AstUtils, DomainCall};
use crate::odoo_version::OdooVersion;
use crate::threads::SessionInfo;

use super::field_params::FieldParam;
use FieldParam::{Comodel, ComodelDomain, Depends, InverseField, ModelField, ModelMethod, Related};
use SpecialArg::{Domain, Field, Order, RecordValues, RecordValuesList};

/// A call argument with a special meaning in odoo context, e.g. a domain or a field parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpecialArg {
    /// A domain on the model the method is called on
    Domain,
    /// An order on the model the method is called on, e.g. `search(order='name desc')`
    Order,
    /// A list of field values for the model the method is called on, e.g. `create([{'name': 'x'}])`
    RecordValuesList,
    /// The field values for the model the method is called on, e.g. `write({'name': 'x'})`
    RecordValues,
    /// A parameter of a field class, e.g. `fields.Char(related='partner_id.name')`
    Field(FieldParam),
}

impl SpecialArg {
    /// Classifies the call argument as a special argument, based on the parameter and keyword name.
    pub fn classify_call_argument(
        session: &SessionInfo,
        callable_sym: SymbolKey,
        param: Option<VariableKey>,
        keyword_name: Option<&str>,
    ) -> Option<Self> {
        // A declared parameter belongs to the function declaring it, e.g. `Many2one.__init__`,
        // a keyword in `**kwargs` to the callable
        let (name, owner) = match param {
            Some(param) => {
                let FileContentParent::Function(function) = session.st()[param].parent() else {
                    return None;
                };
                (session.st()[param].name.as_str(), function.into())
            }
            None => (keyword_name?, callable_sym),
        };
        special_params_named(session.sync_odoo.version, name)
            .find(|special_param| special_param.owner.matches(session, owner))
            .map(|special_param| special_param.kind)
    }

    /// Whether `string` is in the correct expected position in the `value` expression.
    pub(super) fn is_in_value(self, value: &Expr, string: &ExprStringLiteral) -> bool {
        match self {
            // The field path of a leaf, not its value
            SpecialArg::Domain => domain_path(value, string).is_some(),
            // The order is the string itself, not an item of it
            SpecialArg::Order => {
                matches!(value, Expr::StringLiteral(value_string) if value_string.range == string.range)
            }
            SpecialArg::Field(field_param) => field_param.is_in_value(value, string),
            // A key of a dict of values, not a value
            SpecialArg::RecordValuesList | SpecialArg::RecordValues => self.keys_to(value, string).is_some(),
        }
    }

    /// The fields from the records of `value` (the values given to `create`, `write`...) to those whose values `string`
    /// is a key of: none for the records themselves, `['line_ids']` for `'qty'` of `{'line_ids': [(0, 0, {'qty': 1})]}`.
    pub(super) fn keys_to<'a>(self, value: &'a Expr, string: &ExprStringLiteral) -> Option<Vec<&'a str>> {
        let mut path = vec![];
        self.values_dicts(value).into_iter().any(|dict| find_key(dict, string, &mut path)).then_some(path)
    }

    /// The dicts of field values in `value`, for `RecordValuesList` and `RecordValues`.
    pub fn values_dicts(self, value: &Expr) -> Vec<&ExprDict> {
        let mut dicts = vec![];
        if matches!(self, SpecialArg::RecordValuesList | SpecialArg::RecordValues) {
            collect_values(value, self == SpecialArg::RecordValuesList, &mut dicts);
        }
        dicts
    }

    /// Cheap check if the given `name` can be a keyword argument with a special value in odoo context.
    pub(super) fn can_be_special_keyword(
        session: &SessionInfo,
        name: &str,
        value: &Expr,
        string: &ExprStringLiteral,
    ) -> bool {
        special_params_named(session.sync_odoo.version, name)
            .any(|special_param| special_param.kind.is_in_value(value, string))
    }
}

/// The field paths of the leaves of the domain `value`, each with the fields of the `any` it is in: none for the leaves
/// of the domain itself, `'line_ids'` for `'qty'` of `[('line_ids', 'any', [('qty', '>', 1)])]`.
pub fn domain_leaves(value: &Expr) -> Vec<(Vec<&ExprStringLiteral>, &ExprStringLiteral)> {
    type Leaves<'a> = Vec<(Vec<&'a ExprStringLiteral>, &'a ExprStringLiteral)>;
    fn items(expr: &Expr) -> Option<&[Expr]> {
        match expr {
            Expr::List(list) => Some(&list.elts),
            Expr::Tuple(tuple) => Some(&tuple.elts),
            _ => None,
        }
    }
    fn in_domain<'a>(domain: &'a Expr, path: &mut Vec<&'a ExprStringLiteral>, leaves: &mut Leaves<'a>) {
        match domain {
            Expr::List(_) | Expr::Tuple(_) => {
                for item in items(domain).unwrap_or_default() {
                    in_item(item, path, leaves);
                }
            },
            Expr::BinOp(operation) => {
                in_domain(&operation.left, path, leaves);
                in_domain(&operation.right, path, leaves);
            },
            Expr::BoolOp(operation) => operation.values.iter().for_each(|domain| in_domain(domain, path, leaves)),
            Expr::If(ternary) => {
                in_domain(&ternary.body, path, leaves);
                in_domain(&ternary.orelse, path, leaves);
            },
            Expr::Named(named) => in_domain(&named.value, path, leaves),
            Expr::UnaryOp(operation) => in_domain(&operation.operand, path, leaves),
            // `Domain('name', '=', 'x')`, `Domain([...])`, `Domain.AND([...])`, `expression.AND([...])`
            Expr::Call(call) => match AstUtils::domain_call(call) {
                Some(DomainCall::Domain) => match call.arguments.args.as_ref() {
                    [domain] => in_domain(domain, path, leaves),
                    leaf => in_leaf(leaf, path, leaves),
                },
                Some(DomainCall::Operator) => if let Some(domains) = call.arguments.args.first().and_then(items) {
                    for domain in domains {
                        match domain {
                            Expr::Starred(starred) => in_domain(&starred.value, path, leaves),
                            _ => in_domain(domain, path, leaves),
                        }
                    }
                },
                None => {},
            },
            // `domain=lambda self: [...]` of a field
            Expr::Lambda(lambda) => in_domain(&lambda.body, path, leaves),
            Expr::ListComp(comprehension) => in_item(&comprehension.elt, path, leaves),
            _ => {},
        }
    }
    fn in_item<'a>(item: &'a Expr, path: &mut Vec<&'a ExprStringLiteral>, leaves: &mut Leaves<'a>) {
        match item {
            Expr::Starred(starred) => in_domain(&starred.value, path, leaves),
            Expr::If(ternary) => {
                in_item(&ternary.body, path, leaves);
                in_item(&ternary.orelse, path, leaves);
            },
            _ => {
                if let Some(leaf) = items(item) {
                    in_leaf(leaf, path, leaves);
                }
            },
        }
    }
    fn in_leaf<'a>(leaf: &'a [Expr], path: &mut Vec<&'a ExprStringLiteral>, leaves: &mut Leaves<'a>) {
        let [Expr::StringLiteral(field), rest @ ..] = leaf else { return };
        leaves.push((path.clone(), field));
        if let [Expr::StringLiteral(operator), domain] = rest
            && matches!(operator.value.to_str(), "any" | "not any" | "any!" | "not any!") {
                path.push(field);
                in_domain(domain, path, leaves);
                path.pop();
            }
    }
    let mut leaves = vec![];
    in_domain(value, &mut vec![], &mut leaves);
    leaves
}

/// The fields of the `any` from the model of the domain `value` to the leaf whose field path `string` is. `None` when
/// `string` is no field path (an operator, a value).
pub(super) fn domain_path<'a>(value: &'a Expr, string: &ExprStringLiteral) -> Option<Vec<&'a str>> {
    domain_leaves(value).into_iter().find(|(_, field)| field.range == string.range)
        .map(|(path, _)| path.into_iter().map(|field| field.value.to_str()).collect())
}

/// The fields to the values that `string` is a key of, from those of `dict`, see [`SpecialArg::keys_to`].
fn find_key<'a>(dict: &'a ExprDict, string: &ExprStringLiteral, path: &mut Vec<&'a str>) -> bool {
    for item in dict.items.iter() {
        let key = match item.key.as_ref() {
            Some(Expr::StringLiteral(key)) => key,
            Some(_) => continue,
            // `**({...} if x else {})`: of the same values
            None => {
                let mut dicts = vec![];
                collect_values(&item.value, false, &mut dicts);
                if dicts.into_iter().any(|dict| find_key(dict, string, path)) {
                    return true;
                }
                continue;
            },
        };
        if key.range == string.range {
            return true;
        }
        if item.value.range().contains_range(string.range) {
            path.push(key.value.to_str());
            if commands_key(&item.value, string, path) {
                return true;
            }
            path.pop();
        }
    }
    false
}

/// [`find_key`] in the values of the records of the commands `value`, given to the field that is last in `path`.
fn commands_key<'a>(value: &'a Expr, string: &ExprStringLiteral, path: &mut Vec<&'a str>) -> bool {
    let mut commands = vec![];
    collect_commands(value, &mut commands);
    let mut dicts = vec![];
    commands.into_iter().filter_map(command_values).for_each(|values| collect_values(values, false, &mut dicts));
    dicts.into_iter().any(|values| find_key(values, string, path))
}

/// The fields from the field that the commands `value` are given to, to the values that `string` is a key of.
pub(super) fn keys_in_commands<'a>(value: &'a Expr, string: &ExprStringLiteral) -> Option<Vec<&'a str>> {
    let mut path = vec![];
    commands_key(value, string, &mut path).then_some(path)
}

/// The keys of the values of records in `value`, each with the fields to the values it is of: of the records of commands, or
/// of a dict, alone or in a list.
pub fn values_keys(value: &Expr, commands: bool) -> Vec<(Vec<&ExprStringLiteral>, &ExprStringLiteral)> {
    type Keys<'a> = Vec<(Vec<&'a ExprStringLiteral>, &'a ExprStringLiteral)>;
    fn in_dict<'a>(dict: &'a ExprDict, path: &mut Vec<&'a ExprStringLiteral>, keys: &mut Keys<'a>) {
        for item in dict.items.iter() {
            let Some(Expr::StringLiteral(key)) = item.key.as_ref() else { continue };
            keys.push((path.clone(), key));
            path.push(key);
            in_commands(&item.value, path, keys);
            path.pop();
        }
    }
    fn in_commands<'a>(value: &'a Expr, path: &mut Vec<&'a ExprStringLiteral>, keys: &mut Keys<'a>) {
        let mut commands = vec![];
        collect_commands(value, &mut commands);
        let mut dicts = vec![];
        commands.into_iter().filter_map(command_values).for_each(|values| collect_values(values, false, &mut dicts));
        dicts.into_iter().for_each(|dict| in_dict(dict, path, keys));
    }
    let mut keys = vec![];
    if commands {
        in_commands(value, &mut vec![], &mut keys);
    } else {
        let mut dicts = vec![];
        collect_values(value, true, &mut dicts);
        dicts.into_iter().for_each(|dict| in_dict(dict, &mut vec![], &mut keys));
    }
    keys
}

/// The dicts that `value`, the values of a record or a list of them, is made of.
fn collect_values<'a>(value: &'a Expr, list: bool, dicts: &mut Vec<&'a ExprDict>) {
    match value {
        Expr::Dict(dict) => dicts.push(dict),
        Expr::If(ternary) => {
            collect_values(&ternary.body, list, dicts);
            collect_values(&ternary.orelse, list, dicts);
        },
        Expr::BoolOp(operation) => operation.values.iter().for_each(|value| collect_values(value, list, dicts)),
        Expr::Named(named) => collect_values(&named.value, list, dicts),
        Expr::BinOp(operation) if matches!((operation.op, list), (Operator::BitOr, _) | (Operator::Add, true)) => {
            collect_values(&operation.left, list, dicts);
            collect_values(&operation.right, list, dicts);
        },
        Expr::List(items) if list => {
            for item in items.elts.iter() {
                match item {
                    Expr::Starred(starred) => collect_values(&starred.value, true, dicts),
                    _ => collect_values(item, false, dicts),
                }
            }
        },
        Expr::ListComp(comprehension) if list => collect_values(&comprehension.elt, false, dicts),
        _ => {},
    }
}

/// The commands of `value`, a list of them.
pub(crate) fn commands_of(value: &Expr) -> Vec<&Expr> {
    let mut commands = vec![];
    collect_commands(value, &mut commands);
    commands
}

/// Adds the commands of `value`, a list of them.
fn collect_commands<'a>(value: &'a Expr, commands: &mut Vec<&'a Expr>) {
    fn add<'a>(item: &'a Expr, commands: &mut Vec<&'a Expr>) {
        match item {
            Expr::Starred(starred) => collect_commands(&starred.value, commands),
            Expr::If(ternary) => {
                add(&ternary.body, commands);
                add(&ternary.orelse, commands);
            },
            _ => commands.push(item),
        }
    }
    match value {
        Expr::List(list) => list.elts.iter().for_each(|item| add(item, commands)),
        Expr::Tuple(tuple) => tuple.elts.iter().for_each(|item| add(item, commands)),
        Expr::ListComp(comprehension) => add(&comprehension.elt, commands),
        Expr::Generator(comprehension) => add(&comprehension.elt, commands),
        Expr::If(ternary) => {
            collect_commands(&ternary.body, commands);
            collect_commands(&ternary.orelse, commands);
        },
        Expr::BoolOp(operation) => operation.values.iter().for_each(|value| collect_commands(value, commands)),
        Expr::Named(named) => collect_commands(&named.value, commands),
        Expr::BinOp(operation) if operation.op == Operator::Add => {
            collect_commands(&operation.left, commands);
            collect_commands(&operation.right, commands);
        },
        _ => {},
    }
}

/// The values of the record of a command: `(0, 0, values)`, `(1, id, values)`, `Command.create(values)`,
/// `Command.update(id, values)`.
pub(crate) fn command_values(command: &Expr) -> Option<&Expr> {
    match command {
        Expr::Tuple(tuple) => match tuple.elts.as_slice() {
            [Expr::NumberLiteral(code), _, values] if matches!(&code.value, ruff_python_ast::Number::Int(int) if matches!(int.as_u8(), Some(0 | 1))) => Some(values),
            _ => None,
        },
        Expr::Call(call) if AstUtils::is_command(call) => match call.arguments.args.last() {
            Some(values) => Some(values),
            None => call.arguments.keywords.iter().find(|keyword| keyword.arg.as_ref().is_some_and(|arg| arg.as_str() == "values")).map(|keyword| &keyword.value),
        },
        _ => None,
    }
}

/// The relational field classes, taking a comodel.
const RELATIONAL_FIELDS: &[&str] = &["Many2one", "One2many", "Many2many"];

/// The methods taking a domain on the model they are called on.
const DOMAIN_METHODS: &[&str] = &[
    "search",
    "search_count",
    "search_fetch",
    "search_read",
    "_search",
    "_name_search",
    "name_search",
    "filtered_domain",
    "read_group",
    "_read_group",
    "_where_calc",
];

/// The methods the `web` module adds to all the models, taking a domain on the model they are
/// called on.
const WEB_DOMAIN_METHODS: &[&str] = &[
    "web_search_read",
    "web_name_search",
    "web_read_group",
    "formatted_read_group",
    "read_progress_bar",
];

/// The search methods taking an order (`_name_search` up to 17.x).
const SEARCH_METHODS: &[&str] = &[
    "search",
    "search_fetch",
    "search_read",
    "_search",
    "_name_search",
];

/// The special parameters, each with its owner, as the same name can mean different things.
const SPECIAL_PARAMS: &[SpecialParam] = &[
    model_methods(DOMAIN_METHODS, "domain", Domain),
    web_base_methods(WEB_DOMAIN_METHODS, "domain", Domain),
    // `name_search` names its domain `args` up to 18.x, `_name_search` in 16.0
    model_methods(&["name_search", "_name_search"], "args", Domain),
    // Not the group methods: their order also takes aggregates, e.g. `amount:sum desc`
    model_methods(SEARCH_METHODS, "order", Order),
    web_base_methods(&["web_search_read"], "order", Order),
    model_methods(&["create"], "vals_list", RecordValuesList),
    model_methods(&["write"], "vals", RecordValues),
    model_methods(&["update", "new"], "values", RecordValues),
    model_methods(&["copy", "copy_data"], "default", RecordValues),
    field_classes(RELATIONAL_FIELDS, "comodel_name", Field(Comodel)),
    field_classes(RELATIONAL_FIELDS, "domain", Field(ComodelDomain)),
    field_classes(&["One2many"], "inverse_name", Field(InverseField)),
    field_classes(&["Monetary"], "currency_field", Field(ModelField)),
    field_classes(&["Many2oneReference"], "model_field", Field(ModelField)),
    // `parent_id.definition_field`
    field_classes(&["Properties"], "definition", Field(Related)),
    field_classes(&["Selection", "Reference"], "selection", Field(ModelMethod)),
    any_field_class("related", Field(Related)),
    any_field_class("depends", Field(Depends)),
    any_field_class("compute", Field(ModelMethod)),
    any_field_class("group_expand", Field(ModelMethod)),
    any_field_class("inverse", Field(ModelMethod)),
    any_field_class("search", Field(ModelMethod)),
    any_field_class("compute_sql", Field(ModelMethod)).since(19, 1),
    any_field_class("init_storage", Field(ModelMethod)).since(20, 0),
];

/// Returns the special parameters named `name` in `version`, whatever their owner.
pub(super) fn special_params_named(
    version: OdooVersion,
    name: &str,
) -> impl Iterator<Item = &'static SpecialParam> {
    SPECIAL_PARAMS
        .iter()
        .filter(move |special_param| special_param.name == name && version >= special_param.since)
}

/// A parameter with a special meaning in odoo context, for its owner only.
/// e.g. the `domain` of `BaseModel.search`, not of an override or of another method.
pub(super) struct SpecialParam {
    owner: ParamOwner,
    name: &'static str,
    /// The first Odoo version taking it
    since: (u32, u32),
    pub(super) kind: SpecialArg,
}

impl SpecialParam {
    const fn new(owner: ParamOwner, name: &'static str, kind: SpecialArg) -> Self {
        SpecialParam {
            owner,
            name,
            since: (0, 0),
            kind,
        }
    }

    const fn since(self, major: u32, minor: u32) -> Self {
        SpecialParam {
            since: (major, minor),
            ..self
        }
    }
}

/// Returns the special parameter `name` of the `BaseModel` methods in `methods`.
const fn model_methods(
    methods: &'static [&'static str],
    name: &'static str,
    kind: SpecialArg,
) -> SpecialParam {
    SpecialParam::new(ParamOwner::ModelMethods(methods), name, kind)
}

/// Returns the special parameter `name` of the methods in `methods` that the `web` module adds to
/// all the models.
const fn web_base_methods(
    methods: &'static [&'static str],
    name: &'static str,
    kind: SpecialArg,
) -> SpecialParam {
    SpecialParam::new(ParamOwner::WebBaseMethods(methods), name, kind)
}

/// Returns the special parameter `name` of the field classes in `classes`.
const fn field_classes(
    classes: &'static [&'static str],
    name: &'static str,
    kind: SpecialArg,
) -> SpecialParam {
    SpecialParam::new(ParamOwner::FieldClasses(classes), name, kind)
}

/// Returns the special parameter `name` of all the field classes.
const fn any_field_class(name: &'static str, kind: SpecialArg) -> SpecialParam {
    SpecialParam::new(ParamOwner::AnyFieldClass, name, kind)
}

/// What owns a special parameter: the function declaring it, or the class taking it in `**kwargs`.
#[derive(Clone, Copy)]
enum ParamOwner {
    /// Methods of Odoo's `BaseModel`, not their overrides, e.g. `search`
    ModelMethods(&'static [&'static str]),
    /// Methods the `web` module adds to all the models (its `Base`), not their overrides,
    /// e.g. `web_search_read`
    WebBaseMethods(&'static [&'static str]),
    /// Some field classes, e.g. `Selection`
    FieldClasses(&'static [&'static str]),
    /// All the field classes, e.g. for the parameters in `**kwargs`
    AnyFieldClass,
}

impl ParamOwner {
    /// Whether the given `owner` matches this `ParamOwner`.
    fn matches(self, session: &SessionInfo, owner: SymbolKey) -> bool {
        match self {
            ParamOwner::ModelMethods(methods) => is_base_model_method(session, owner, methods),
            ParamOwner::WebBaseMethods(methods) => {
                let web_models: &[&str] = &["odoo", "addons", "web", "models", "models"];
                is_method_of(session, owner, methods, web_models, "Base")
            }
            ParamOwner::FieldClasses(classes) => owner_class(session, owner).is_some_and(|class| {
                SymbolTable::is_specific_field_class(session, class.into(), classes)
            }),
            ParamOwner::AnyFieldClass => owner_class(session, owner)
                .is_some_and(|class| SymbolTable::is_field_class(session, class.into())),
        }
    }
}

/// Whether `owner` is one of the `methods` of Odoo's `BaseModel`, not an override.
pub(super) fn is_base_model_method(session: &SessionInfo, owner: SymbolKey, methods: &[&str]) -> bool {
    let models: &[&str] = if session.sync_odoo.version >= (18, 1) {
        &["odoo", "orm", "models"]
    } else {
        &["odoo", "models"]
    };
    is_method_of(session, owner, methods, models, "BaseModel")
}

/// Whether `owner` is one of the `methods` of `class` in `module`, not an override.
fn is_method_of(
    session: &SessionInfo,
    owner: SymbolKey,
    methods: &[&str],
    module: &[&str],
    class: &str,
) -> bool {
    let SymbolKey::Function(function) = owner else {
        return false;
    };
    let method = session.st()[function].name.as_str();
    // The tree excludes the overrides
    methods.contains(&method)
        && session.sync_odoo.get_main_entry_tree(function) == (module, [class, method].as_slice())
}

/// Returns `owner` if it is a class, or its class if it is a constructor.
fn owner_class(session: &SessionInfo, owner: SymbolKey) -> Option<ClassKey> {
    match owner {
        SymbolKey::Class(class) => Some(class),
        SymbolKey::Function(function) if session.st()[function].name.as_str() == "__init__" => {
            match session.st()[function].parent() {
                FileContentParent::Class(class) => Some(class),
                _ => None,
            }
        }
        _ => None,
    }
}
