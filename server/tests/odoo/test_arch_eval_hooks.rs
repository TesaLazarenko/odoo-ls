use std::env;
use std::path::Path;

use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::python_arch_eval_hooks::PythonArchEvalHooks;
use odoo_ls_server::core::symbols::symbol_keys::SymbolKey;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::tree::TreeStrSlice;
use odoo_ls_server::utils::PathSanitizer;
use tracing::warn;
//use tracing::{warn};

use crate::common;

fn names(session: &SessionInfo, syms: &[SymbolKey]) -> Vec<String> {
    syms.iter().map(|&s| session.st().name(s).to_string()).collect()
}

/// `BaseModel.sudo/with_env/with_company/with_context/with_prefetch/filtered/
/// filtered_domain/exists/browse` are all plain Python methods who
/// evaluate to `Self` (see `PythonArchEvalHooks` entries using
/// `Evaluation::new_self`).
pub fn test_self_returning_chain_hooks(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("arch_eval_hooks_model.py").sanitize();
    assert!(Path::new(&test_file).exists(), "Test file does not exist: {}", test_file);

    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file)) else {
        panic!("Failed to get file symbol for {}", test_file);
    };

    let arch_eval_hooks_model = session.st().get_symbol(file_symbol.into(), (&[], &["ArchEvalHooksModel"]), u32::MAX);
    assert_eq!(arch_eval_hooks_model.len(), 1, "Expected to find the `ArchEvalHooksModel` class");
    let arch_eval_hooks_model = arch_eval_hooks_model[0];

    // (line, char) of the assignment target for each `self.<method>(...)` call
    // in `ArchEvalHooksModel.chain_methods`; every one of them should keep
    // resolving to `ArchEvalHooksModel` itself.
    let cases: &[(u32, u32, &str)] = &[
        (11, 8, "sudo"),
        (12, 8, "with_env"),
        (13, 8, "with_company"),
        (14, 8, "with_context"),
        (15, 8, "with_prefetch"),
        (16, 8, "filtered"),
        (17, 8, "filtered_domain"),
        (18, 8, "exists"),
        (19, 8, "browse"),
        (20, 8, "with_user"),
        (21, 8, "create"),
        (22, 8, "search"),
    ];
    for &(line, character, method) in cases {
        let resolved = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, line, character);
        assert!(
            resolved.contains(&arch_eval_hooks_model),
            "`{}()` should keep evaluating to `ArchEvalHooksModel` (self-returning hook). Got: {:?}",
            method,
            names(&session, &resolved)
        );
    }

    // `BaseModel.__iter__`: reuses the pre-existing `for var in self:` loop in
    // module_1/models/base_test_models.py (line 23, 0-indexed 22)
    let base_test_file = test_addons_path.join("module_1").join("models").join("base_test_models.py").sanitize();
    let base_file_info = session.file_mgr().get_file_info(&base_test_file).unwrap();
    let Some(base_file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&base_test_file)) else {
        panic!("Failed to get file symbol for {}", base_test_file);
    };
    let base_test_model = session.st().get_symbol(base_file_symbol.into(), (&[], &["BaseTestModel"]), u32::MAX);
    assert_eq!(base_test_model.len(), 1, "Expected to find the `BaseTestModel` class");
    let base_test_model = base_test_model[0];

    let resolved_iter_var = common::get_resolved_symbols_at_position(&mut session, base_file_symbol, base_file_info, 22, 13);
    assert!(
        resolved_iter_var.contains(&base_test_model),
        "`for var in self:` should type `var` as `BaseTestModel` (BaseModel.__iter__ hook). Got: {:?}",
        names(&session, &resolved_iter_var)
    );
}

//Test self.env.registry hook
pub fn test_registry_hooks(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("arch_eval_hooks_model.py").sanitize();

    let odoo_path = env::var("COMMUNITY_PATH").unwrap();
    let odoo_path = Path::new(&odoo_path).sanitize();
    let partner_class_name = common::PARTNER_CLASS_NAME(session.sync_odoo.version);

    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file)) else {
        panic!("Failed to get file symbol for {}", test_file);
    };

    let partner_class = session.sync_odoo.get_symbol(&odoo_path, (&["odoo", "addons", "base", "models", "res_partner"], &[partner_class_name]), u32::MAX);
    assert_eq!(partner_class.len(), 1, "Expected to find the `{}` model class", partner_class_name);
    let partner_class = partner_class[0];

    let registry_module = common::REGISTRY_MODULE(session.sync_odoo.version);
    let registry_class = session.sync_odoo.get_symbol(&odoo_path, (registry_module, &["Registry"]), u32::MAX);
    assert_eq!(registry_class.len(), 1, "Expected to find the `Registry` class");
    let registry_class = registry_class[0];

    // `registry_getitem_res = self.env.registry["res.partner"]` (line 24, 0-indexed 23)
    let resolved_getitem = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, 26, 8);
    assert!(
        resolved_getitem.contains(&partner_class),
        "`self.env.registry[\"res.partner\"]` should evaluate to the `{}` model class. Got: {:?}",
        partner_class_name,
        names(&session, &resolved_getitem)
    );

    // `registry_prop_res = self.env.registry` (line 25, 0-indexed 24)
    let resolved_prop = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, 27, 8);
    assert!(resolved_prop.len() == 1);
    assert!(
        resolved_prop.contains(&registry_class),
        "`self.env.registry` should evaluate to a `Registry` instance. Got: {:?}",
        names(&session, &resolved_prop)
    );

    // `pool_res = self.pool` (line 219, 0-indexed 218) is the same `Registry` where Odoo annotates it (`pool: Registry` on
    // `BaseModel` from 18.1; Odoo 17 has no such attribute), `models_res = self.env.registry.models` (line 220) is a `dict`: the
    // type of `env.registry` must carry on to its attributes, whichever way the version gets it
    if session.sync_odoo.version >= (18, 1) {
        let resolved_pool = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, 218, 8);
        assert!(
            resolved_pool.contains(&registry_class),
            "`self.pool` should evaluate to a `Registry` instance. Got: {:?}",
            names(&session, &resolved_pool)
        );
    }
    let dict_class = session.sync_odoo.get_symbol("", (&["builtins"], &["dict"]), u32::MAX);
    assert_eq!(dict_class.len(), 1, "Expected to find the `dict` builtin");
    let resolved_models = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, 219, 8);
    assert!(
        resolved_models.contains(&dict_class[0]),
        "`self.env.registry.models` should evaluate to a `dict`. Got: {:?}",
        names(&session, &resolved_models)
    );
}

/// Test hook on BaseModel.id and ids
pub fn test_ids_and_id_field_hooks(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("arch_eval_hooks_model.py").sanitize();

    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file)) else {
        panic!("Failed to get file symbol for {}", test_file);
    };

    let list_type = session.sync_odoo.get_symbol("", (&["builtins"], &["list"]), u32::MAX);
    assert_eq!(list_type.len(), 1, "Expected to find the `list` builtin");
    let list_type = list_type[0];
    let int_type = session.sync_odoo.get_symbol("", (&["builtins"], &["int"]), u32::MAX);
    assert_eq!(int_type.len(), 1, "Expected to find the `int` builtin");
    let int_type = int_type[0];

    // `ids_res = self.ids` (line 32, 0-indexed 30)
    let resolved_ids = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, 31, 8);
    assert!(resolved_ids.len() == 1);
    assert!(
        resolved_ids.contains(&list_type),
        "`self.ids` should evaluate to a `list` (BaseModel.ids hook). Got: {:?}",
        names(&session, &resolved_ids)
    );

    // `id_res = self.id` (line 31, 0-indexed 30)
    let resolved_id = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, 32, 8);
    assert!(
        resolved_id.contains(&int_type),
        "`self.id` should evaluate to `int` (Id.__get__ hook). Got: {:?}",
        names(&session, &resolved_id)
    );
}

/// `odoo/init.py` dynamically assigns `odoo.SUPERUSER_ID`, `odoo.Command`,
/// `odoo._` and `odoo._lt` at runtime (`odoo.SUPERUSER_ID = SUPERUSER_ID`,
/// etc in `odoo/init.py`), which static analysis of `odoo/__init__.py`
/// alone cannot discover. The corresponding file hooks wire the top-level
/// `odoo.<name>` attribute to the real symbol imported in `odoo/init.py`.
pub fn test_odoo_init_symbol_hooks(mut session: SessionInfo) {
    // odoo/init.py
    if common::skip_before(&session, (18, 1), "test_odoo_init_symbol_hooks") {
        return;
    }
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("arch_eval_hooks_model.py").sanitize();

    let odoo_path = env::var("COMMUNITY_PATH").unwrap();
    let odoo_path = Path::new(&odoo_path).sanitize();

    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file)) else {
        panic!("Failed to get file symbol for {}", test_file);
    };

    // (name as bound in `odoo/init.py`, (line, char) of the assignment target, is it called?)
    let cases: &[(&str, u32, u32, bool)] = &[
        ("SUPERUSER_ID", 36, 8, false),
        ("Command", 37, 8, false),
        ("_lt", 38, 8, false),
        ("_", 39, 8, true),
    ];
    for &(init_name, line, character, is_call) in cases {
        let init_sym = session.sync_odoo.get_symbol(&odoo_path, (&["odoo", "init"], &[init_name]), u32::MAX);
        assert_eq!(init_sym.len(), 1, "Expected to find `odoo.init.{}`", init_name);
        let mut expected = common::resolve_symbol_types(&mut session, init_sym[0]);
        if is_call {
            // `init_sym` resolves to the function itself; resolve one more hop to get
            // what calling it returns.
            assert_eq!(expected.len(), 1, "Expected `odoo.init.{}` to resolve to a single function", init_name);
            expected = common::resolve_symbol_types(&mut session, expected[0]);
        }
        assert!(!expected.is_empty(), "Expected `odoo.init.{}` to resolve to a type", init_name);

        let actual = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, line, character);
        assert!(
            expected.iter().any(|sym| actual.contains(sym)),
            "`odoo.{}` usage at {}:{} should evaluate like `odoo.init.{}`. Expected one of {:?}, got {:?}",
            init_name, line, character, init_name,
            names(&session, &expected),
            names(&session, &actual)
        );
    }
}

/// `ir.rule`'s `global` field cannot be declared as a normal class attribute
/// because `global` is a Python keyword: Odoo declares it with
/// `setattr(IrRule, 'global', fields.Boolean(...))` at module level instead
/// (`odoo/addons/base/models/ir_rule.py`).
/// Can only be tested on Odoo versions < 19.4, where the `ir.rule` model was still present.
pub fn test_ir_rule_global_field_hook(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("arch_eval_hooks_model.py").sanitize();
    if session.sync_odoo.version >= (19, 4) {
        warn!("Skipping test ir_rule_global_field_hook because Odoo version is >= 19.4, which is not in the range of the hook.");
        return;
    }

    let odoo_path = env::var("COMMUNITY_PATH").unwrap();
    let odoo_path = Path::new(&odoo_path).sanitize();

    // The synthesized `IrRule.global` member should exist...
    let ir_rule_file = session.sync_odoo.get_symbol(&odoo_path, (&["odoo", "addons", "base", "models", "ir_rule"], &[]), u32::MAX);
    assert_eq!(ir_rule_file.len(), 1, "Expected to find the ir_rule.py file symbol");
    let global_sym = session.st().get_symbol(ir_rule_file[0], (&[], &["IrRule", "global"]), u32::MAX);
    assert_eq!(global_sym.len(), 1, "Expected the arch builder to synthesize a single `IrRule.global` member");

    // ...and the eval hook should have wired its evaluation to the real `Boolean` field class.
    let boolean_module = common::BOOLEAN_FIELD_MODULE(session.sync_odoo.version);
    let boolean_class = session.sync_odoo.get_symbol(&odoo_path, (boolean_module, &["Boolean"]), u32::MAX);
    assert_eq!(boolean_class.len(), 1, "Expected to find the `Boolean` field class");
    let resolved = common::resolve_symbol_types(&mut session, global_sym[0]);
    assert!(
        resolved.contains(&boolean_class[0]),
        "Expected `IrRule.global`'s evaluation to resolve to the `Boolean` field class. Got: {:?}",
        names(&session, &resolved)
    );

    // `self.env["ir.rule"].search([("global", "=", True)])` (line 44, 0-indexed 43)
    // should raise no diagnostic now that `global` is a recognized field.
    let diagnostics = common::get_diagnostics_for_path(&mut session, &test_file);
    let line_diagnostics = common::diag_on_line(&diagnostics, 43);
    assert!(
        line_diagnostics.is_empty(),
        "Expected no diagnostics on the `global` domain search, got: {:?}",
        line_diagnostics
    );
}

/// Test hook on `BaseModel.env`
pub fn test_base_model_env_hook(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("arch_eval_hooks_model.py").sanitize();

    let odoo_path = env::var("COMMUNITY_PATH").unwrap();
    let odoo_path = Path::new(&odoo_path).sanitize();

    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file)) else {
        panic!("Failed to get file symbol for {}", test_file);
    };

    let env_tree: TreeStrSlice = if session.sync_odoo.version >= (18, 1) {
        (&["odoo", "orm", "environments"], &["Environment"])
    } else {
        (&["odoo", "api"], &["Environment"])
    };
    let env_class = session.sync_odoo.get_symbol(&odoo_path, env_tree, u32::MAX);
    assert_eq!(env_class.len(), 1, "Expected to find the `Environment` class");
    let env_class = env_class[0];

    // `env_res = self.env` (line 69, 0-indexed 68)
    let resolved = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, 68, 8);
    assert!(
        resolved.contains(&env_class),
        "`self.env` should evaluate to the `Environment` class (BaseModel.env hook). Got: {:?}",
        names(&session, &resolved)
    );
}

/// Scalar `Field.__get__` hooks (`Boolean`, `Float`, `Monetary`, `Char`, `Text`,
/// `Html`, `Date`, `Datetime`, `Binary`, `Image`, `Selection`, `PropertiesDefinition`) resolve field access to the
/// matching builtin/stdlib type (see `update_get_eval_func_level` calls in `PythonArchEvalHooks`). `Json` and, up to
/// 18, `Properties` hold any value (`Any`); `Properties` gives a `Property` from 19.0.
pub fn test_scalar_field_get_hooks(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("arch_eval_hooks_model.py").sanitize();

    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file)) else {
        panic!("Failed to get file symbol for {}", test_file);
    };

    // (line, char) of the assignment target, field kind, tree of the expected type
    let cases: &[(u32, u32, &str, TreeStrSlice)] = &[
        (72, 8, "Boolean", (&["builtins"], &["bool"])),
        (73, 8, "Float", (&["builtins"], &["float"])),
        (74, 8, "Monetary", (&["builtins"], &["float"])),
        (75, 8, "Char", (&["builtins"], &["str"])),
        (76, 8, "Text", (&["builtins"], &["str"])),
        (77, 8, "Html", (&["markupsafe"], &["Markup"])),
        (78, 8, "Date", (&["datetime"], &["date"])),
        (79, 8, "Datetime", (&["datetime"], &["datetime"])),
        (80, 8, "Binary", (&["builtins"], &["bytes"])),
        (81, 8, "Image", (&["builtins"], &["bytes"])),
        (82, 8, "Selection", (&["builtins"], &["str"])),
        (86, 8, "PropertiesDefinition", (&["builtins"], &["list"])),
    ];
    for &(line, character, field_kind, expected_tree) in cases {
        let expected = session.sync_odoo.get_symbol("", expected_tree, u32::MAX);
        assert_eq!(expected.len(), 1, "Expected to find the `{}` type", expected_tree.1.last().unwrap());
        let expected = expected[0];

        let resolved = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, line, character);
        assert!(
            resolved.contains(&expected),
            "`{}` field access should evaluate to `{}` ({}.__get__ hook). Got: {:?}",
            field_kind, expected_tree.1.last().unwrap(), field_kind,
            names(&session, &resolved)
        );
    }
    let mut any_cases = vec![(84u32, "json_res: Any")];
    if session.sync_odoo.version < (19, 0) {
        any_cases.push((85, "properties_res: Any"));
    } else {
        let odoo_path = Path::new(&env::var("COMMUNITY_PATH").unwrap()).sanitize();
        let property = session.sync_odoo.get_symbol(&odoo_path, (&["odoo", "orm", "fields_properties"], &["Property"]), u32::MAX);
        assert_eq!(property.len(), 1, "Expected to find `Property`");
        let resolved = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, 85, 8);
        assert!(resolved.contains(&property[0]), "`Properties` gives a `Property` from 19.0. Got: {:?}", names(&session, &resolved));
    }
    for (line, expected) in any_cases {
        let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, line, 8).unwrap_or_default();
        assert!(hover.contains(expected), "hover should show `{expected}`, got: {hover:?}");
    }
}

/// The value of a `Reference` is a record of the models its declarations visible from the module select, any record
/// (`BaseModel`) or `None` (`convert_to_record`); a selection that cannot be read leaves `BaseModel | None`.
pub fn test_reference_field_get_hooks(mut session: SessionInfo) {
    let addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let hover_of = |session: &mut SessionInfo, module: &str, file: &str, line_text: &str| -> String {
        let path = addons.join(module).join("models").join(file).sanitize();
        let content = std::fs::read_to_string(&path).unwrap();
        let file_info = session.file_mgr().get_file_info(&path).unwrap();
        let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).unwrap();
        let (line, text) = content.lines().enumerate().find(|(_, l)| l.trim() == line_text)
            .unwrap_or_else(|| panic!("no line `{line_text}`"));
        let character = text.find(line_text).unwrap() + 1;
        common::get_hover_markdown(session, file_symbol, file_info, line as u32, character as u32).unwrap_or_default()
    };
    let cases = [
        ("module_1", "arch_eval_hooks_model.py", "reference_res = self.test_reference", "reference_res: (res.partner | BaseModel | None)"),
        ("module_1", "arch_eval_hooks_model.py", "ref_single = self.test_reference", "ref_single: (res.partner | BaseModel | None)"),
        ("module_1", "arch_eval_hooks_model.py", "ref_two = self.test_reference_two", "ref_two: (res.partner | res.users | BaseModel | None)"),
        ("module_1", "arch_eval_hooks_model.py", "ref_by_method = self.env[\"pygls.tests.display_name_related_model\"].reference", "ref_by_method: (BaseModel | None)"),
        // the `selection_add` of module_2 is not visible from module_1, it is from module_2
        ("module_2", "base_test_models.py", "ref_in_module_2 = self.test_reference", "ref_in_module_2: (res.partner | res.users | BaseModel | None)"),
    ];
    for (module, file, line_text, expected) in cases {
        let hover = hover_of(&mut session, module, file, line_text);
        assert!(hover.contains(expected), "hover on `{line_text}` should show `{expected}`, got: {hover:?}");
    }
    // empty records give `None` (`convert_to_record_multi`): a plain list
    let hover = hover_of(&mut session, "module_1", "arch_eval_hooks_model.py", "ref_mapped = self.mapped(\"test_reference\")");
    assert!(hover.contains("ref_mapped: list") && !hover.contains("ref_mapped: list["), "got: {hover:?}");
    // two fields are not merged into one (`FieldName` is part of the identity)
    let hover = hover_of(&mut session, "module_1", "arch_eval_hooks_model.py", "ref_either = self.test_reference or self.test_reference_two");
    for part in ["res.partner", "res.users", "BaseModel"] {
        assert!(hover.contains(part), "`or` of two references should keep `{part}`, got: {hover:?}");
    }
}

/// Relational `Field.__get__` hooks for `One2many`/`Many2many` resolve to
/// the comodel's class (`eval_relational`, driven by the `ComodelName`
/// context set up by `update_field_init_func_level`).
pub fn test_relational_field_get_hooks(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("arch_eval_hooks_model.py").sanitize();

    let odoo_path = env::var("COMMUNITY_PATH").unwrap();
    let odoo_path = Path::new(&odoo_path).sanitize();
    let partner_class_name = common::PARTNER_CLASS_NAME(session.sync_odoo.version);

    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file)) else {
        panic!("Failed to get file symbol for {}", test_file);
    };

    let arch_eval_hooks_model = session.st().get_symbol(file_symbol.into(), (&[], &["ArchEvalHooksModel"]), u32::MAX);
    assert_eq!(arch_eval_hooks_model.len(), 1, "Expected to find the `ArchEvalHooksModel` class");
    let arch_eval_hooks_model = arch_eval_hooks_model[0];

    let partner_class = session.sync_odoo.get_symbol(&odoo_path, (&["odoo", "addons", "base", "models", "res_partner"], &[partner_class_name]), u32::MAX);
    assert_eq!(partner_class.len(), 1, "Expected to find the `{}` model class", partner_class_name);
    let partner_class = partner_class[0];

    // `child_ids_res = self.child_ids` (line 93, 0-indexed 92): One2many("...ArchEvalHooksModel...", "parent_id")
    let resolved_child_ids = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, 92, 8);
    assert!(
        resolved_child_ids.contains(&arch_eval_hooks_model),
        "`self.child_ids` (One2many) should evaluate to the `ArchEvalHooksModel` comodel class. Got: {:?}",
        names(&session, &resolved_child_ids)
    );

    // `partner_ids_res = self.partner_ids` (line 94, 0-indexed 93): Many2many("res.partner")
    let resolved_partner_ids = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, 93, 8);
    assert!(
        resolved_partner_ids.contains(&partner_class),
        "`self.partner_ids` (Many2many) should evaluate to the `{}` comodel class. Got: {:?}",
        partner_class_name,
        names(&session, &resolved_partner_ids)
    );
}

/// A for loop that unpacks a tuple of relational fields gives its variable the comodel
/// recordsets, as `x = self.child_ids` does, not the field classes.
pub fn test_relational_fields_in_for_unpack(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("arch_eval_hooks_model.py").sanitize();

    let odoo_path = env::var("COMMUNITY_PATH").unwrap();
    let odoo_path = Path::new(&odoo_path).sanitize();
    let partner_class_name = common::PARTNER_CLASS_NAME(session.sync_odoo.version);

    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file)) else {
        panic!("Failed to get file symbol for {}", test_file);
    };

    let arch_eval_hooks_model = session.st().get_symbol(file_symbol.into(), (&[], &["ArchEvalHooksModel"]), u32::MAX)[0];
    let partner_class = session.sync_odoo.get_symbol(&odoo_path, (&["odoo", "addons", "base", "models", "res_partner"], &[partner_class_name]), u32::MAX)[0];

    // `for record, label in ((self.child_ids, ...), (self.partner_ids, ...)):`
    let line = std::fs::read_to_string(&test_file).unwrap().lines()
        .position(|l| l.contains("for record, label in ((self.child_ids")).expect("fixture line") as u32;
    let resolved = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, line, 12);
    let names = names(&session, &resolved);
    assert!(
        resolved.contains(&arch_eval_hooks_model) && resolved.contains(&partner_class),
        "`record` should evaluate to the `ArchEvalHooksModel` and `{}` comodel classes. Got: {:?}",
        partner_class_name, names
    );
    assert!(
        !names.iter().any(|name| name == "One2many" || name == "Many2many"),
        "`record` should not evaluate to the field classes. Got: {:?}",
        names
    );
}

/// Hovering a relational field declaration (`Many2one`/`One2many`/`Many2many`)
/// prefixes the field class with its comodel name between brackets, e.g.
/// `(res.partner) Many2many` (`get_class_type_info`, driven by the `ComodelName`
/// context). Non-relational fields are left untouched.
pub fn test_relational_field_hover_shows_comodel(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("arch_eval_hooks_model.py").sanitize();

    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file)) else {
        panic!("Failed to get file symbol for {}", test_file);
    };

    // (line, char) of the field name in its declaration, expected type in hover
    let cases: &[(u32, u32, &str)] = &[
        (63, 4, "(pygls.tests.arch_eval_hooks_model) Many2one"),
        (64, 4, "(pygls.tests.arch_eval_hooks_model) One2many"),
        (65, 4, "(res.partner) Many2many"),
    ];
    for &(line, character, expected) in cases {
        let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, line, character)
            .unwrap_or_default();
        assert!(
            hover.contains(expected),
            "hover on relational field at line {} should show `{}`, got: {:?}",
            line + 1, expected, hover
        );
    }

    // `test_int = fields.Integer()` (line 9, 0-indexed 8): no comodel prefix
    let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, 8, 4)
        .unwrap_or_default();
    assert!(
        hover.contains("Integer") && !hover.contains(") Integer"),
        "hover on a non-relational field should not show a comodel prefix, got: {:?}",
        hover
    );
}

/// The special parameters of the search methods keep the type they are declared with,
/// e.g. the `domain` of `search`: no hook replaces it.
/// The `order` ones are declared `str | None`, which is not evaluated.
/// Can only be tested on Odoo versions >= 18.1, where these parameters are annotated in `odoo.orm`.
#[test]
fn test_special_params_keep_declared_type() {
    let (mut odoo, config) = common::setup_server(true);
    let mut session = common::create_init_session(&mut odoo, config);
    if session.sync_odoo.version < (18, 1) {
        warn!("Skipping test special_params_keep_declared_type because Odoo version is < 18.1, where the parameters are not annotated.");
        return;
    }

    let odoo_path = env::var("COMMUNITY_PATH").unwrap();
    let odoo_path = Path::new(&odoo_path).sanitize();

    let search = session.sync_odoo.get_symbol(&odoo_path, (&["odoo", "orm", "models"], &["BaseModel", "search"]), u32::MAX);
    assert_eq!(search.len(), 1, "Expected to find `BaseModel.search`");
    let SymbolKey::Function(search) = search[0] else {
        panic!("Expected `BaseModel.search` to be a function");
    };
    let domain = session.st()[search].args.iter()
        .filter_map(|arg| arg.symbol.upgrade(session.st()))
        .find(|&param| session.st().name(param) == "domain");
    let Some(domain) = domain else {
        panic!("Expected `BaseModel.search` to declare `domain`");
    };
    let resolved = common::resolve_symbol_types(&mut session, domain.into());
    // `DomainType = Domain | list[...]`: the alias, or the types it stands for (`Domain` is imported in `types.py`)
    let found = names(&session, &resolved);
    assert!(
        found.iter().any(|name| name == "DomainType")
            || (found.iter().any(|name| name == "Domain") && found.iter().any(|name| name == "list")),
        "`domain` of `BaseModel.search` should keep its declared type `DomainType`. Got: {:?}",
        found
    );
}

/// The records of a model are shown by the model name (`res.partner`), whatever class of the model they come
/// from; a class used as itself, the instances of other classes and the field classes keep the class name.
pub fn test_hover_names_records_by_model(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("arch_eval_hooks_model.py").sanitize();
    let content = std::fs::read_to_string(&test_file).unwrap();

    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file)) else {
        panic!("Failed to get file symbol for {}", test_file);
    };

    const MODEL: &str = "pygls.tests.arch_eval_hooks_model";
    // (text of the line, hovered word, expected in the hover)
    let cases = [
        ("own = self", "own", format!("own: {MODEL}")),
        ("own = self", "self", format!("self: {MODEL}")),
        ("parent = super()", "parent", format!("parent: super[{MODEL}]")),
        ("super().chain_methods()", "()", format!("(super[{MODEL}])")),
        ("kind = ArchEvalHooksModel", "kind", "kind: type[ArchEvalHooksModel]".to_string()),
        ("partner = self.partner_ids", "partner", "partner: res.partner".to_string()),
        ("partner = self.partner_ids", "partner_ids", "partner_ids: res.partner".to_string()),
        ("either = record if self else partner", "either", format!("either: ({MODEL} | res.partner)")),
        ("plain = ArchEvalPlain()", "plain", "plain: ArchEvalPlain".to_string()),
        ("return own, parent, kind, partner, either, plain, records", "records", format!("records: list[{MODEL}]")),
        ("def make_record(self, record: ArchEvalHooksModel):", "make_record", format!("def make_record(self, record: {MODEL}) -> {MODEL}")),
        ("class ArchEvalNaming(models.Model):", "ArchEvalNaming", "(class) ArchEvalNaming".to_string()),
        ("partner_ids = fields.Many2many(\"res.partner\")", "partner_ids", "partner_ids: (res.partner) Many2many".to_string()),
    ];
    for (line_text, word, expected) in cases {
        let (line, text) = content.lines().enumerate().find(|(_, l)| l.trim() == line_text)
            .unwrap_or_else(|| panic!("no line `{line_text}`"));
        let character = text.rfind(line_text).unwrap() + line_text.find(word).unwrap();
        let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, line as u32, character as u32)
            .unwrap_or_default();
        assert!(hover.contains(&expected), "hover on `{word}` in `{line_text}` should show `{expected}`, got: {hover:?}");
    }
}

/// A parameter without annotation of an override of a method of a model: the type declared by
/// another class of the model, or by `BaseModel` above the other overrides.
pub fn test_override_parameters_of_model_methods(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("arch_eval_hooks_model.py").sanitize();
    let content = std::fs::read_to_string(&test_file).unwrap();

    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file)) else {
        panic!("Failed to get file symbol for {}", test_file);
    };

    let mut cases = vec![("taken = payload", "payload: list[pygls.tests.arch_eval_hooks_model]")];
    // `BaseModel.write` declares its values from 18.0
    if session.sync_odoo.version.major >= 18 {
        cases.push(("written = vals", "vals: dict[str, Any]"));
    }
    // `BaseModel.create` declares a list of values from 18.0. Up to 18.0 `@api.model` and
    // `@api.model_create_single` make a `create` take one dict, which the list does not type; from 19.0
    // `@api.model` makes it take the list, and `api.model_create_single` is gone
    let version = session.sync_odoo.version;
    let mut untyped = vec![];
    if version >= (18, 0) {
        cases.push(("multi_vals = vals_list", "vals_list: list["));
    } else {
        untyped.push(("multi_vals = vals_list", "vals_list: Any"));
    }
    if version >= (19, 0) {
        cases.push(("by_model_vals = vals", "vals: list["));
    } else {
        untyped.push(("by_model_vals = vals", "vals: Any"));
        untyped.push(("single_vals = vals", "vals: Any"));
    }
    cases.extend(untyped.iter().copied());
    for (line_text, expected) in cases {
        let (line, text) = content.lines().enumerate().find(|(_, l)| l.trim() == line_text)
            .unwrap_or_else(|| panic!("no line `{line_text}`"));
        let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, line as u32, (text.len() - 1) as u32)
            .unwrap_or_default();
        assert!(hover.contains(expected), "hover at the end of `{line_text}` should show `{expected}`, got: {hover:?}");
        if untyped.iter().any(|&(untyped_line, _)| untyped_line == line_text) {
            assert!(!hover.contains("list["), "hover at the end of `{line_text}` should show no list, got: {hover:?}");
        }
    }
}

/// `_for_xml_id` of an action gives a `dict` (`_get_action_dict()` of the record of the xml id), whether the xml id
/// is a literal or not: the body of the method reads the record with `self.env.ref(full_xml_id)`, which tells nothing.
pub fn test_for_xml_id_gives_a_dict(mut session: SessionInfo) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons")
        .join("module_1").join("models").join("arch_eval_hooks_model.py").sanitize();
    let content = std::fs::read_to_string(&path).unwrap();
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).unwrap();
    for (start, expected) in [("action_by_literal = ", "action_by_literal: dict"), ("action_by_variable = ", "action_by_variable: dict")] {
        let (line, text) = content.lines().enumerate().find(|(_, l)| l.trim().starts_with(start)).unwrap();
        let character = text.find(start).unwrap() + 1;
        let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, line as u32, character as u32).unwrap_or_default();
        assert!(hover.contains(expected), "hover should show `{expected}`, got: {hover:?}");
    }
}

/// Every function the function hooks apply to (with its `@overload` stubs on 19, 20) has evaluations once
/// built, and no hook evaluation has the function itself as base: when the hook gives nothing
/// (`mapped(lambda ...)`, `env.ref(var)`, a signature), the base is what remains, and a function as the
/// result of its own call reads as `def mapped(self, func) -> mapped`.
pub fn test_hooked_functions_invariant(mut session: SessionInfo) {
    let functions = PythonArchEvalHooks::hooked_functions(&mut session);
    assert!(!functions.is_empty(), "the function hooks resolve to no function");
    let mut hooked: Vec<(String, String)> = vec![]; // (class, function) of each definition with a hook evaluation
    let mut stubs: Vec<(String, String, bool)> = vec![]; // (class, function, has a hook evaluation) of each @overload stub
    let mut failures: Vec<String> = vec![];
    for &function in functions.iter() {
        SyncOdoo::ensure_func_evaluations(&mut session, function);
        let st = session.st();
        let name = st.name(function).to_string();
        let parent = st.parent(function).map(|p| st.name(p).to_string()).unwrap_or_default();
        let tree = st.get_tree(function);
        let label = format!(
            "{}{}",
            tree.0.iter().chain(tree.1.iter()).map(|y| y.as_str()).collect::<Vec<_>>().join("."),
            if st[function].is_overloaded { " (overload)" } else { "" }
        );
        let evaluations = &st[function].evaluations;
        if evaluations.is_empty() {
            failures.push(format!("{label}: no evaluation"));
            continue;
        }
        let mut has_hook = false;
        for evaluation in evaluations.iter() {
            let Some(hook) = evaluation.symbol.get_symbol_hook.as_ref() else { continue };
            has_hook = true;
            if evaluation.symbol.get_symbol_ptr().upgrade_weak(st) == Some(SymbolKey::from(function)) {
                failures.push(format!("{label}: the base of hook {:?} is the function itself", hook.name));
            }
        }
        if st[function].is_overloaded {
            stubs.push((parent.clone(), name.clone(), has_hook));
        }
        if has_hook {
            hooked.push((parent, name));
        }
    }
    // not vacuous: the two hooks whose result may be unknown were reached. Exactly one definition of each (the
    // implementation) carries the hook; on 19+ the `@overload` stubs are reached too, keep the evaluations of
    // their annotations (checked above: at least one evaluation) and carry no hook
    for (class, function) in [("BaseModel", "mapped"), ("Environment", "ref")] {
        let count = hooked.iter().filter(|(c, f)| c == class && f == function).count();
        assert_eq!(count, 1, "`{class}.{function}`: definitions with a hook evaluation");
        let of_function: Vec<&(String, String, bool)> = stubs.iter().filter(|(c, f, _)| c == class && f == function).collect();
        if session.sync_odoo.version >= (19, 0) {
            assert!(of_function.len() >= 2, "`{class}.{function}`: the @overload stubs were not reached, got {of_function:?}");
            assert!(of_function.iter().all(|(_, _, has_hook)| !has_hook), "`{class}.{function}`: an @overload stub carries the hook: {of_function:?}");
        } else {
            assert!(of_function.is_empty(), "`{class}.{function}`: no overloads up to 18, got {of_function:?}");
        }
    }
    assert!(failures.is_empty(), "hook invariant broken:\n{}", failures.join("\n"));
}

/// The signature of an override of a model method shows the types its parameters take from the overridden one;
/// the receiver, and the `self` of a lambda of a field, keep their names alone.
pub fn test_override_signatures_of_model_methods(mut session: SessionInfo) {
    let models = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons").join("module_1").join("models");
    let major = session.sync_odoo.version.major;
    const MODEL: &str = "pygls.tests.arch_eval_hooks_model";
    let pick = |typed: bool, yes: &str, no: &str| if typed { yes.to_string() } else { no.to_string() };
    // (file, the line that is exactly this, hover the line above it, hovered word, expected end up to the parameters)
    let cases = [
        ("arch_eval_hooks_model.py", "def declared_payload(self, payload):", false, "declared_payload", format!("def declared_payload(self, payload: list[{MODEL}])")),
        ("arch_eval_hooks_model.py", "written = vals", true, "write", pick(major >= 18, "def write(self, vals: dict[str, Any])", "def write(self, vals)")),
        // `api.model` on `create`: one dict up to 18, `model_create_multi` from 19
        ("arch_eval_hooks_model.py", "by_model_vals = vals", true, "create", pick(major >= 19, "def create(self, vals: list[ValuesType])", "def create(self, vals)")),
        // `api.model_create_single`: one dict up to 18, gone from 19 (the decorator is unknown there)
        ("arch_eval_hooks_model.py", "single_vals = vals", true, "create", pick(major >= 19, "def create(self, vals: list[ValuesType])", "def create(self, vals)")),
        ("arch_eval_hooks_model.py", "multi_vals = vals_list", true, "create", pick(major >= 18, "def create(self, vals_list: list[ValuesType])", "def create(self, vals_list)")),
        // 19+: `field_expr` in BaseModel, `fname` typed by its position
        ("arch_eval_hooks_model.py", "def _field_to_sql(self, alias, fname, query=None):", false, "_field_to_sql", "def _field_to_sql(self, alias: str, fname: str, query: Query | None)".to_string()),
        ("arch_eval_hooks_model.py", "filtered_res = self.filtered(lambda r: r.test_int)", false, "lambda", format!("def <lambda>(r: {MODEL})")),
        ("to_complete.py", "default=lambda self: self.env.company,", false, "lambda", "def <lambda>(self)".to_string()),
    ];
    let mut failures = vec![];
    for (file, probe, above, word, expected) in cases {
        let path = models.join(file).sanitize();
        let content = std::fs::read_to_string(&path).unwrap();
        let file_info = session.file_mgr().get_file_info(&path).unwrap();
        let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).unwrap();
        let lines: Vec<usize> = content.lines().enumerate().filter(|(_, l)| l.trim() == probe).map(|(i, _)| i).collect();
        assert_eq!(lines.len(), 1, "`{probe}` must be on exactly one line of {file}");
        let line = if above { lines[0] - 1 } else { lines[0] };
        let text = content.lines().nth(line).unwrap();
        let character = text.find(word).unwrap() + 1;
        let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, line as u32, character as u32).unwrap_or_default();
        let shown = hover.lines().map(str::trim).find(|l| l.starts_with('(')).unwrap_or_default();
        let shown = shown.split_once(") -> ").map_or_else(|| shown.to_string(), |(p, _)| format!("{p})"));
        if !shown.ends_with(&expected) {
            failures.push(format!("`{probe}` (Odoo {major}): expected `{expected}`, got `{shown}`"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

