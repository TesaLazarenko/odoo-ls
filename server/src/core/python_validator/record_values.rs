use crate::constants::{BuildSteps, OYarn, SymType};
use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::evaluation_utils::DeepFieldEvalWalker;
use crate::core::model_names::{self, ModelNames};
use crate::core::odoo::{SyncOdoo, Unloaded, may_be_added_field};
use crate::core::python_arch_eval_hooks::get_base_model_symbol;
use crate::core::python_validator::literal_variables::literal_variable;
use crate::core::python_validator::recordset_args::depend_on;
use crate::core::python_validator::value_types::{Access, check_field_value};
use crate::core::symbols::SymbolTable;
use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey, SourceFileKey, SymbolKey};
use crate::core::test_guards::{self, Failure};
use crate::features::features_utils::{SpecialArg, command_values, commands_of};
use crate::threads::SessionInfo;
use ruff_python_ast::{Expr, ExprNumberLiteral, ExprStringLiteral, Number, Operator};
use ruff_text_size::{Ranged, TextSize};

/// Where a method of the ORM is called: its file, for the checks before the call, the scope its arguments are
/// evaluated in, and the records it is called on.
#[derive(Clone, Copy)]
pub(crate) struct CallSite<'a> {
    pub file: Option<SourceFileKey>,
    pub scope: Option<SymbolKey>,
    pub receiver: Option<&'a Expr>,
    /// Whether the records are searched in the database (`search`), not in a loop over them (`filtered_domain`).
    pub searches: bool,
}

/// Validate the field *key/name* given to `create`, `write`, `update`, `new`, `copy` or `copy_data` called on `model`.
/// Each string key of a dict of values must be a field of the model, if the model is known, and the field must take
/// its value (`check_field_value`). A key that is no field is not reported when an override of the method takes it
/// out of the values itself (`taken_by_override`), when the code only runs where the field exists (`guarded_field`),
/// or for a manual field (`x_name`). The values may be in a local variable (`literal_variable`), and those of the records
/// of commands (`{"line_ids": [Command.create({...})]}`) are of the comodel.
pub(crate) fn validate_record_values_arg(
    session: &mut SessionInfo<'_>,
    special_arg: SpecialArg,
    model: Option<ModelSymbolKey>,
    from_module: Option<ModuleKey>,
    method: &str,
    value: &Expr,
    call: CallSite,
) -> Vec<Diag> {
    let Some(model) = model else {
        return vec![];
    };
    let place = ValuesPlace { from_module, call };
    let mut given = GivenValues::default();
    given.add(session, call.file, value, special_arg == SpecialArg::RecordValuesList, MAX_VARIABLES);
    let mut diagnostics = vec![];
    for (key, value) in given.items {
        if !given.removed.iter().any(|removed| removed == key.value.to_str()) {
            place.check_item(session, model, method, &key, &value, &mut diagnostics);
        }
    }
    diagnostics
}

/// How many variables are followed from one to another.
const MAX_VARIABLES: usize = 3;

/// The items of the dicts of values given to a method.
#[derive(Default)]
struct GivenValues {
    items: Vec<(ExprStringLiteral, Expr)>,
    removed: Vec<String>,
}

impl GivenValues {
    /// Adds the values of `value`, the values of one record, or of a `list` of them.
    fn add(&mut self, session: &mut SessionInfo<'_>, file: Option<SourceFileKey>, value: &Expr, list: bool, follow: usize) {
        match value {
            Expr::Dict(dict) => {
                for item in dict.iter() {
                    match item.key.as_ref() {
                        Some(Expr::StringLiteral(key)) => self.items.push((key.clone(), item.value.clone())),
                        Some(_) => {}
                        None => self.add(session, file, &item.value, false, follow),
                    }
                }
            }
            Expr::If(ternary) => {
                self.add(session, file, &ternary.body, list, follow);
                self.add(session, file, &ternary.orelse, list, follow);
            }
            Expr::BoolOp(operation) => {
                operation.values.iter().for_each(|value| self.add(session, file, value, list, follow));
            }
            Expr::Named(named) => self.add(session, file, &named.value, list, follow),
            Expr::BinOp(operation)
                if matches!((operation.op, list), (Operator::BitOr, _) | (Operator::Add, true)) =>
            {
                self.add(session, file, &operation.left, list, follow);
                self.add(session, file, &operation.right, list, follow);
            }
            Expr::List(items) if list => {
                for item in &items.elts {
                    match item {
                        Expr::Starred(starred) => self.add(session, file, &starred.value, true, follow),
                        _ => self.add(session, file, item, false, follow),
                    }
                }
            }
            Expr::ListComp(comprehension) if list => self.add(session, file, &comprehension.elt, false, follow),
            // `dict(vals, name="x")`
            Expr::Call(call) if matches!(&*call.func, Expr::Name(function) if function.id == "dict") => {
                call.arguments.args.iter().for_each(|value| self.add(session, file, value, false, follow));
            }
            Expr::Name(name) if follow > 0 => {
                let Some(variable) = file.and_then(|file| literal_variable(session, file, name)) else {
                    return;
                };
                for value in &variable.values {
                    self.add(session, file, value, list, follow - 1);
                }
                for item in variable.items.iter().filter(|_| list) {
                    self.add(session, file, item, false, follow - 1);
                }
                self.items.extend(variable.set);
                self.removed.extend(variable.removed);
            }
            _ => {}
        }
    }
}

/// Where values are given, for the checks of them.
#[derive(Clone, Copy)]
struct ValuesPlace<'a> {
    from_module: Option<ModuleKey>,
    call: CallSite<'a>,
}

impl ValuesPlace<'_> {
    /// Adds the diagnostics of `{key: value}` given to `method` of `model`.
    fn check_item(
        &self,
        session: &mut SessionInfo<'_>,
        model: ModelSymbolKey,
        method: &str,
        key: &ExprStringLiteral,
        value: &Expr,
        diagnostics: &mut Vec<Diag>,
    ) {
        let (from_module, call) = (self.from_module, self.call);
        let name = key.value.to_str();
        let symbols =
            SymbolTable::get_member_symbol(session, model.into(), name, from_module, false, true, false, false, false).0;
        if !symbols.is_empty() {
            if let Some(scope) = call.scope {
                let access = Access::of_method(method);
                let start = value.start();
                diagnostics.extend(check_field_value(session, model, from_module, name, value, scope, start, access));
            }
            self.check_commands(session, model, name, value, diagnostics);
            return;
        }
        let offset = key.range().start();
        if !taken_by_override(session, model, from_module, method, name)
            && !guarded_field(session, model, from_module, call, Some(method), name, offset)
            && !may_be_added_field(session, model.into(), name)
            && let Some(diagnostic) = create_diag(session, DiagnosticCode::OLS03014, &[], key.range())
        {
            let fields = SymbolTable::all_fields(model.into(), session, from_module).into_keys().map(|f| f.to_string());
            diagnostics.push(diagnostic.with_suggestions(name, fields));
        }
    }

    /// Adds the diagnostics of the commands `value` given to the relational field `name` of `model`.
    fn check_commands(
        &self,
        session: &mut SessionInfo<'_>,
        model: ModelSymbolKey,
        name: &str,
        value: &Expr,
        diagnostics: &mut Vec<Diag>,
    ) {
        let commands = commands_of(value);
        if commands.is_empty() {
            return;
        }
        let mut walker = DeepFieldEvalWalker::new(model.into(), self.from_module);
        walker.get_model_fields(session, model.into(), name);
        if !walker.last_field_has_type(session, &["many2many", "one2many"], &["One2many", "Many2many"]) {
            return;
        }
        let comodel = walker.get_model_symbol(session).and_then(|comodel| comodel.as_model_symbol_key());
        depend_on(session, self.call.file, comodel);
        // the checks of the records the method is called on tell nothing of those of the comodel
        let place = ValuesPlace { call: CallSite { receiver: None, ..self.call }, ..*self };
        for command in commands {
            if let Some(code) = wrong_command_code(command) {
                let shown = format!("({code}, ...)");
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS03038, &[&shown, name], command.range()));
                continue;
            }
            let (Some(comodel), Some((method, values))) = (comodel, values_of_command(command)) else {
                continue;
            };
            let mut given = GivenValues::default();
            given.add(session, place.call.file, values, false, MAX_VARIABLES);
            for (key, value) in given.items {
                if !given.removed.iter().any(|removed| removed == key.value.to_str()) {
                    place.check_item(session, comodel, method, &key, &value, diagnostics);
                }
            }
        }
    }
}

/// The code of the command `(code, ...)` when it is a number that is none of `Command`.
fn wrong_command_code(command: &Expr) -> Option<String> {
    let Expr::Tuple(tuple) = command else {
        return None;
    };
    match tuple.elts.first()? {
        Expr::NumberLiteral(ExprNumberLiteral { value: Number::Int(code), .. }) if code.as_u8().is_none_or(|code| code > 6) => {
            Some(code.to_string())
        }
        _ => None,
    }
}

/// The method that a command calls on the comodel, with the values it gives.
fn values_of_command(command: &Expr) -> Option<(&'static str, &Expr)> {
    let values = command_values(command)?;
    let updates = match command {
        Expr::Tuple(tuple) => matches!(
            tuple.elts.first(),
            Some(Expr::NumberLiteral(ExprNumberLiteral { value: Number::Int(code), .. })) if code.as_u8() == Some(1)
        ),
        Expr::Call(call) => matches!(&*call.func, Expr::Attribute(method) if method.attr.as_str() == "update"),
        _ => false,
    };
    Some((if updates { "write" } else { "create" }, values))
}

/// Whether an override of `method` of `model` takes the key `key` out of the values itself (`account.payment.create`:
/// `vals.pop('write_off_line_vals')`), see `values_keys`. What `copy` and `copy_data` are given goes to `create`.
fn taken_by_override(
    session: &mut SessionInfo<'_>,
    model: ModelSymbolKey,
    from_module: Option<ModuleKey>,
    method: &str,
    key: &str,
) -> bool {
    let overridden_methods: &[&str] = match method {
        "create" => &["create"],
        "write" => &["write"],
        "copy" => &["copy", "copy_data", "create"],
        "copy_data" => &["copy_data", "create"],
        "new" => &["new"],
        _ => return false,
    };
    let base_model = get_base_model_symbol(session.sync_odoo);
    for &overridden in overridden_methods {
        let (definitions, _) = SymbolTable::get_member_symbol(
            session,
            model.into(),
            overridden,
            from_module,
            false,
            false,
            true,
            true,
            false,
        );
        for definition in definitions {
            let Some(SymbolKey::Class(class)) = session.st().get_in_parents(definition, &[SymType::CLASS], true) else {
                continue;
            };
            // the ORM itself reads the keys of its own data
            if base_model == Some(class.into()) {
                continue;
            }
            let keys = session.st()[class].values_keys.as_ref();
            if keys
                .and_then(|keys| keys.read_by(overridden))
                .is_some_and(|read| read.contains(key))
            {
                return true;
            }
        }
    }
    false
}

/// The name of `model`: the `_name` of a model of a Python class, or the model an XML record declares.
pub(super) fn model_name_of(session: &SessionInfo<'_>, model: ModelSymbolKey) -> Option<OYarn> {
    match model {
        ModelSymbolKey::Class(class) => session.st()[class]._model.as_ref().map(|data| data.name.clone()),
        ModelSymbolKey::XmlRecord(record) => session.st().get_declared_model(record).cloned(),
    }
}

/// What a check before the code at `offset` (`if records._name == 'other'`) tells of the model of the records `call` is
/// on, with the file of the call: `None` when no check excludes the model named `model`.
fn check_excluding(
    session: &mut SessionInfo<'_>,
    model: &str,
    call: CallSite,
    offset: TextSize,
) -> Option<(SourceFileKey, ModelNames)> {
    let (file, receiver) = (call.file?, call.receiver?);
    let names = model_names::names_of(session, file, offset, receiver)?;
    names.excludes(model).then_some((file, names))
}

/// Whether a module that is not loaded may add the member `name` to the model named `model`
/// (`modules_scope = "dependencies"`): it is loaded and `file` validated again.
fn defer_member(session: &mut SessionInfo<'_>, model: &str, name: &str, file: SourceFileKey) -> bool {
    SyncOdoo::defer_to_unloaded(session, Unloaded::Member { model, name }, file, BuildSteps::ARCH_EVAL)
}

/// Where the code at `offset` is behind a check of the model of the records (`if records._name == 'other'`) that
/// excludes `model`: whether `name` may be a field of a model the check tells, or a key its `method` takes, both from
/// any module, as the model itself. `None` when no check excludes `model`.
fn field_of_checked_model(
    session: &mut SessionInfo<'_>,
    model: &str,
    call: CallSite,
    method: Option<&str>,
    name: &str,
    offset: TextSize,
) -> Option<bool> {
    let (file, names) = check_excluding(session, model, call, offset)?;
    let ModelNames::OneOf(names) = names else {
        return Some(true);
    };
    Some(
        names.is_empty()
            || names.iter().any(|checked| {
                let Some(key) = session.model_mgr().get_model_key(checked) else {
                    return true;
                };
                session.model_mgr_mut()[key].add_dependent(file);
                let Some(symbol) = session.model_mgr()[key].get_main_symbols(session, None).next() else {
                    return true;
                };
                !SymbolTable::get_member_symbol(session, symbol.into(), name, None, false, true, false, false, false)
                    .0
                    .is_empty()
                    || method.is_some_and(|method| taken_by_override(session, symbol, None, method, name))
                    || defer_member(session, checked, name, file)
            }),
    )
}

/// Whether the code at `offset` is behind a check that the records are not of `model`.
pub(crate) fn is_checked_other_model(
    session: &mut SessionInfo<'_>,
    model: ModelSymbolKey,
    call: CallSite,
    offset: TextSize,
) -> bool {
    model_name_of(session, model).is_some_and(|name| check_excluding(session, &name, call, offset).is_some())
}

/// Whether the field `name`, which `model` lacks, may be there when the code at `offset` runs: a check before the call
/// tells that the records are of another model, which has it (`field_of_checked_model`); or a module that is not
/// loaded may add it (`modules_scope = "dependencies"`): it is loaded and the file validated again, so that the
/// answer is that of `"all"`; or it comes from a module outside the dependencies of `from_module`, and the code only
/// runs when that module is installed (`test_guards`).
pub(crate) fn guarded_field(
    session: &mut SessionInfo<'_>,
    model: ModelSymbolKey,
    from_module: Option<ModuleKey>,
    call: CallSite,
    method: Option<&str>,
    name: &str,
    offset: TextSize,
) -> bool {
    let model_name = model_name_of(session, model);
    if let Some(model_name) = &model_name
        && field_of_checked_model(session, model_name, call, method, name, offset) == Some(true)
    {
        return true;
    }
    let (Some(from_module), Some(file)) = (from_module, call.file) else {
        return false;
    };
    if let Some(model_name) = &model_name
        && defer_member(session, model_name, name, file)
    {
        return true;
    }
    let anywhere = SymbolTable::get_member_symbol(session, model.into(), name, None, false, true, false, true, false).0;
    let modules: Vec<String> = anywhere
        .iter()
        .filter_map(|symbol| session.st().find_module(*symbol))
        .map(|module| session.st()[module].dir_name.to_string())
        .collect();
    if modules.is_empty() {
        // a field no module declares, behind a check of a module or a model the server knows nowhere (Enterprise)
        return test_guards::is_guarded_by_unknown(session, file, from_module, offset, name, Failure::ValueError);
    }
    modules
        .iter()
        .any(|module| test_guards::is_guarded(session, file, from_module, offset, module, name, Failure::ValueError))
}
