use crate::core::diagnostics::{create_diag, Diag, DiagnosticCode};
use crate::core::symbols::SymbolTable;
use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey, SourceFileKey};
use crate::features::features_utils::SpecialArg;
use crate::threads::SessionInfo;
use ruff_python_ast::Expr;
use ruff_text_size::Ranged;

/// Validate the field *key/name* given to `create`, `write` or `update` called on `model`.
/// Each string key of a dict of values must be a field of the model, if the model is known. A
/// field of a module outside the dependencies is not reported behind a runtime check of that
/// module (`test_guards`) in `file`.
pub(crate) fn validate_record_values_arg(
    session: &mut SessionInfo<'_>,
    special_arg: SpecialArg,
    model: Option<ModelSymbolKey>,
    from_module: Option<ModuleKey>,
    value: &Expr,
    file: Option<SourceFileKey>,
) -> Vec<Diag> {
    let Some(model) = model else {
        return vec![];
    };
    let mut diagnostics = vec![];
    for dict in special_arg.values_dicts(value) {
        for key in dict.iter_keys().flatten() {
            let Expr::StringLiteral(field_name) = key else {
                continue;
            };
            let is_empty = SymbolTable::get_member_symbol(
                session,
                model.into(),
                field_name.value.to_str(),
                from_module,
                false,
                true,
                false,
                false,
                false,
            )
            .0
            .is_empty();
            if is_empty
                && !taken_by_override(session, model, from_module, field_name.value.to_str())
                && !guarded_field(session, model, from_module, file, field_name.value.to_str(), field_name.range().start())
                && !crate::core::odoo::is_manual_field(session, model.into(), field_name.value.to_str())
                && let Some(diagnostic) =
                    create_diag(session, DiagnosticCode::OLS03014, &[], field_name.range())
            {
                let fields: Vec<String> = SymbolTable::all_fields(model.into(), session, from_module).into_keys().map(|f| f.to_string()).collect();
                diagnostics.push(diagnostic.with_suggestions(field_name.value.to_str(), fields));
            }
        }
    }
    diagnostics
}

/// Whether a class of `model` overriding `create` or `write` names the key `key` (see `ClassSymbol::values_keys`): it
/// takes it out of the values itself (`account.payment.create`: `vals.pop('write_off_line_vals')`).
fn taken_by_override(session: &mut SessionInfo<'_>, model: ModelSymbolKey, from_module: Option<ModuleKey>, key: &str) -> bool {
    for method in ["create", "write"] {
        let (definitions, _) = SymbolTable::get_member_symbol(session, model.into(), method, from_module, false, false, true, true, false);
        for definition in definitions {
            if let Some(crate::core::symbols::symbol_keys::SymbolKey::Class(class)) = session.st().get_in_parents(definition, &[crate::constants::SymType::CLASS], true)
                && session.st()[class].values_keys.as_ref().is_some_and(|keys| keys.contains(key)) {
                    return true;
                }
        }
    }
    false
}

/// The field `name` of `model` comes from a module outside the dependencies of `from_module`, and
/// the code at `offset` of `file` only runs when that module is installed; or a module that is not
/// loaded may add it (`modules_scope = "dependencies"`): it is loaded and `file` validated again,
/// so that the answer is that of `"all"`.
pub(crate) fn guarded_field(
    session: &mut SessionInfo<'_>,
    model: ModelSymbolKey,
    from_module: Option<ModuleKey>,
    file: Option<SourceFileKey>,
    name: &str,
    offset: ruff_text_size::TextSize,
) -> bool {
    let model_name = model.as_class_key().and_then(|class| session.st()[class]._model.as_ref().map(|m| m.name.clone()));
    // behind a check that the records are of another model (`if records._name == 'other'`)
    if let (Some(file), Some(model_name)) = (file, model_name.as_ref())
        && crate::core::test_guards::excludes_model(session, file, offset, model_name)
    {
        return true;
    }
    let (Some(from_module), Some(file)) = (from_module, file) else {
        return false;
    };
    if let Some(model_name) = model_name
        && crate::core::odoo::SyncOdoo::defer_to_unloaded(session, crate::core::odoo::Unloaded::Member { model: &model_name, name }, file, crate::constants::BuildSteps::ARCH_EVAL)
    {
        return true;
    }
    let anywhere = SymbolTable::get_member_symbol(session, model.into(), name, None, false, true, false, true, false).0;
    let modules: Vec<String> = anywhere.iter()
        .filter_map(|symbol| session.st().find_module(*symbol))
        .map(|module| session.st()[module].dir_name.to_string())
        .collect();
    modules.iter().any(|module| crate::core::test_guards::is_guarded(session, file, from_module, offset, module, name, crate::core::test_guards::Failure::ValueError))
        // a field no module declares, behind a check of a module or a model the server knows nowhere (Enterprise)
        || (modules.is_empty() && crate::core::test_guards::is_guarded_by_unknown(session, file, from_module, offset, name, crate::core::test_guards::Failure::ValueError))
}
