#[path = "../common/mod.rs"]
mod common;

mod test_modules_scope;
mod test_refs_opened_text;
mod test_refs_stop_inputs;
mod test_refs_guards;
mod test_inherits_of_mixin;
mod test_object_members;
mod test_xml_id_completion;
mod self_propagation_tests;
mod test_arch_eval_hooks;
mod test_ast_cache;
mod test_code_actions;
mod test_completion;
mod test_controller;
mod test_env_attributes;
mod test_env_subscript;
mod test_get_symbol;
mod test_hierarchy;
mod test_hooks;
mod test_language;
mod test_ls;
mod test_manifest_keys;
mod test_module_lifecycle;
mod test_references;
mod test_semantic_tokens;
mod test_converted_xml_ids;
mod test_core_imports;
mod test_external_edit;
mod test_env_class_edit;
mod test_shadowed_modules;
mod test_auto_install_deps;
mod test_operand_guards;
mod test_guard_methods;
mod test_init_file_models;
mod test_model_prefix_edit;
mod test_model_declaration_edit;
mod test_inherited_parameters_edit;
mod test_model_load_order;
mod test_reference_index;
mod test_shared_core;
mod test_member_reference_index;
mod test_single_create_edit;
mod test_narrowing_edit;
mod test_late_xml_ids;
mod test_js_templates;
mod test_start_server;
mod test_xml_fields;
mod test_xml_lsp;
mod test_xml_lsp_references;
mod test_context_keys;

use crate::{
    common::{build_once_run_isolated, setup_server},
    self_propagation_tests::test_self_propagation,
    test_arch_eval_hooks::{
        test_base_model_env_hook, test_ids_and_id_field_hooks, test_ir_rule_global_field_hook,
        test_odoo_init_symbol_hooks, test_registry_hooks, test_relational_field_get_hooks, test_reference_field_get_hooks,
        test_hover_names_records_by_model, test_override_parameters_of_model_methods, test_hooked_functions_invariant, test_for_xml_id_gives_a_dict, test_override_signatures_of_model_methods, test_relational_field_hover_shows_comodel, test_relational_fields_in_for_unpack, test_scalar_field_get_hooks, test_self_returning_chain_hooks,
    },
    test_completion::{
        test_compute_sql_kwarg_method_completion, test_depends_kwarg_nested_field_completion,
        test_domain_operator_completion, test_import_completion_with_normalized_name,
        test_init_storage_kwarg_method_completion, test_lambda_is_not_a_member, test_list_element_completion,
        test_magic_field_comodel_completion, test_selection_field_method_completion,
        test_ext_symbols_completion, test_call_argument_completion, test_order_completion_with_escape, test_order_completion_by_word, test_order_kwarg_completion, test_order_completion_annotated, test_order_completion_outside_model, test_object_members_completion, test_rec_name_completion_and_fallback,
    },
    test_controller::{test_request_env_definition, test_request_env_subscript, test_request_type_hover},
    test_env_attributes::{test_env_attributes_resolve, test_env_ref_resolves_record_model, test_field_through_class_is_descriptor, test_mapped_gives_the_comodel, test_unknown_hook_results, test_overload_fallback_of_unknown_hook_results, test_xml_id_gives_an_id_or_false, test_read_rows_are_plain_dicts, test_manifest_document_links, test_rename_field_and_model, test_env_user_through_variable_resolves},
    test_env_subscript::test_env_subscript_after_getitem_invalidation,
    test_get_symbol::{
        test_csv_quoted_commas, test_csv_ranges_quoted_crlf, test_csv_ranges_quoted_lf, test_csv_ranges_unquoted_crlf,
        test_csv_ranges_unquoted_lf, test_definition, test_definition_csv,
        test_hover_inverse_name_o2m, test_hover_on_model_field_and_method, test_hover_on_namespace_and_module,
        test_lambda_parameter_scoping, test_model_subscription, test_xml_definition, test_xml_hover,
    },
    test_hooks::test_search_eval_hook,
    test_manifest_keys::test_manifest_key_definitions,
    test_language::{
        test_config_additional_languages_updates_diagnostics, test_language_validation,
        test_no_false_positives_from_res_lang_csv,
    },
    test_ls::{test_import_found_again_after_rename, test_imports_after_dependency_edit, test_structure},
    test_xml_fields::{test_xml_fields_def_hover_completion, test_xml_fields_diagnostics, test_xml_model_magic_fields},
    test_references::test_references,
    test_ast_cache::{test_references_to_symbol_of_evicted_file, test_workspace_symbols_of_evicted_file},
    test_semantic_tokens::test_semantic_tokens_python,
};

#[test]
fn test_arch_eval_hooks() {
    let (odoo, config) = setup_server(true);
    build_once_run_isolated(odoo, config, &[
        &test_self_returning_chain_hooks,
        &test_registry_hooks,
        &test_ids_and_id_field_hooks,
        &test_odoo_init_symbol_hooks,
        &test_ir_rule_global_field_hook,
        &test_base_model_env_hook,
        &test_scalar_field_get_hooks,
        &test_reference_field_get_hooks,
        &test_relational_field_get_hooks,
        &test_relational_field_hover_shows_comodel,
        &test_relational_fields_in_for_unpack,
        &test_hover_names_records_by_model,
        &test_override_parameters_of_model_methods,
        &test_hooked_functions_invariant,
        &test_for_xml_id_gives_a_dict,
        &test_override_signatures_of_model_methods,
        &test_search_eval_hook,
        &test_env_attributes_resolve,
        &test_env_user_through_variable_resolves,
        &test_env_ref_resolves_record_model,
        &test_field_through_class_is_descriptor,
        &test_mapped_gives_the_comodel,
        &test_unknown_hook_results,
        &test_overload_fallback_of_unknown_hook_results,
        &test_xml_id_gives_an_id_or_false,
        &test_read_rows_are_plain_dicts,
        &test_manifest_document_links,
        &test_rename_field_and_model,
        &test_code_actions::test_code_action_typo,
        &test_code_actions::test_code_action_add_dependency,
        &test_code_actions::test_code_action_dependency_of_models,
        &test_code_actions::test_code_action_closest_names,
        &test_code_actions::test_code_action_manifest_key,
        &test_env_attributes::test_document_links_of_python_and_xml,
        &test_env_attributes::test_document_symbols_select_names,
        &test_hierarchy::test_implementation_and_type_hierarchy,
        &test_hierarchy::test_call_hierarchy,
        &test_hierarchy::test_incoming_calls_of_button_method,
        &test_hierarchy::test_inlay_hints,
        &test_hierarchy::test_code_lens,
        &|mut s| test_request_type_hover(&mut s),
        &|mut s| test_request_env_definition(&mut s),
        &|mut s| test_request_env_subscript(&mut s),
        &test_env_subscript_after_getitem_invalidation,
    ]);
}

#[test]
fn test_get_symbol() {
    let (odoo, config) = setup_server(true);
    build_once_run_isolated(odoo, config, &[
        &test_structure,
        &test_imports_after_dependency_edit,
        &test_import_found_again_after_rename,
        &test_hover_on_model_field_and_method,
        &test_hover_inverse_name_o2m,
        &test_get_symbol::test_hover_range_in_chain,
        &test_get_symbol::test_hover_relational_field_redeclared_without_comodel,
        &test_hover_on_namespace_and_module,
        &test_definition_csv,
        &test_get_symbol::test_hover_csv,
        &test_get_symbol::test_csv_outline_highlight_and_completion,
        &test_model_subscription,
        &test_self_propagation,
        &test_lambda_parameter_scoping,
        &test_csv_quoted_commas,
        &|mut s| test_csv_ranges_unquoted_lf(&mut s),
        &|mut s| test_csv_ranges_quoted_lf(&mut s),
        &|mut s| test_csv_ranges_unquoted_crlf(&mut s),
        &|mut s| test_csv_ranges_quoted_crlf(&mut s),
        &test_xml_hover,
        &test_xml_definition,
        &test_definition,
    ]);
}

#[test]
fn test_xml() {
    let (odoo, config) = setup_server(true);
    build_once_run_isolated(odoo, config, &[
        // languages for validation in xml
        &test_no_false_positives_from_res_lang_csv,
        &test_config_additional_languages_updates_diagnostics,
        &test_language_validation,
        // xml fields
        &test_xml_fields_diagnostics,
        &test_xml_fields_def_hover_completion,
        &test_xml_model_magic_fields,
    ]);
}
    
#[test]
fn test_features() {
    let (odoo, config) = setup_server(true);
    build_once_run_isolated(odoo, config, &[
        &test_references,
        &test_manifest_key_definitions,
        &test_manifest_keys::test_manifest_completion,
        &test_manifest_keys::test_manifest_data_rename,
        &test_references_to_symbol_of_evicted_file,
        &test_workspace_symbols_of_evicted_file,
        &test_semantic_tokens_python,
        // completion
        &|mut s| test_depends_kwarg_nested_field_completion(&mut s),
        &|mut s| test_list_element_completion(&mut s),
        &|mut s| test_selection_field_method_completion(&mut s),
        &|mut s| test_magic_field_comodel_completion(&mut s),
        &|mut s| test_import_completion_with_normalized_name(&mut s),
        &|mut s| test_compute_sql_kwarg_method_completion(&mut s),
        &|mut s| test_rec_name_completion_and_fallback(&mut s),
        &|mut s| test_domain_operator_completion(&mut s),
        &|mut s| test_init_storage_kwarg_method_completion(&mut s),
        &|mut s| test_lambda_is_not_a_member(&mut s),
        &|mut s| test_ext_symbols_completion(&mut s),
        &|mut s| test_call_argument_completion(&mut s),
        &|mut s| test_order_completion_with_escape(&mut s),
        &|mut s| test_order_completion_by_word(&mut s),
        &|mut s| test_order_kwarg_completion(&mut s),
        &|mut s| test_order_completion_annotated(&mut s),
        &|mut s| test_order_completion_outside_model(&mut s),
        &|mut s| test_object_members_completion(&mut s),
    ]);
}

#[test]
fn test_po_navigation_only() {
    let (odoo, config) = setup_server(true);
    build_once_run_isolated(odoo, config, &[&test_xml_lsp::test_po_navigation, &test_xml_lsp::test_rename_in_gettext]);
}

#[test]
fn test_xml_lsp() {
    let (odoo, config) = setup_server(true);
    build_once_run_isolated(odoo, config, &[
        &test_xml_lsp::test_xml_lsp_module_is_valid,
        &test_xml_lsp::test_with_item_completion,
        &test_xml_lsp::test_menuitem_and_template_ids,
        &test_xml_lsp::test_eval_ref,
        &test_xml_lsp::test_groups,
        &test_xml_lsp::test_recordset_method_strings,
        &test_xml_lsp::test_rename_model_xml_ids,
        &test_xml_lsp::test_po_navigation,
        &test_xml_lsp::test_rename_in_gettext,
        &test_xml_lsp::test_rename_positions,
        &test_xml_lsp::test_rename_in_views,
        &test_xml_lsp::test_rename_of_the_name_only,
        &test_xml_lsp::test_rename_of_members,
        &test_xml_lsp::test_rename_of_scopes,
        &test_xml_lsp::test_rename_of_references,
        &test_xml_lsp::test_rename_of_values,
        &test_xml_lsp::test_rename_of_names,
        &test_xml_lsp::test_rename_of_places,
        &test_xml_lsp::test_rename_of_view_places,
        &test_xml_lsp::test_rename_of_view_specs,
        &test_xml_lsp::test_rename_of_aliases,
        &test_xml_lsp::test_references_everywhere,
        &test_xml_lsp::test_expressions_of_attributes,
        &test_xml_lsp::test_lambdas_and_comprehensions,
        &test_xml_lsp::test_xml_completion,
        &test_xml_lsp::test_view_expressions,
        &test_xml_lsp::test_view_without_model,
        &test_xml_lsp::test_search_view_extension,
        &test_xml_lsp_references::test_references_of_non_ascii_names,
        &test_xml_lsp_references::test_rename_through_partial,
        &test_xml_lsp_references::test_rename_of_arguments_of_two_callees,
        &test_xml_lsp_references::test_rename_of_models_with_csv_files,
        &test_xml_lsp_references::test_rename_from_another_declaration_of_a_field,
        &test_xml_lsp_references::test_rename_of_a_dataclass_field_assigned_again,
        &test_xml_lsp_references::test_rename_of_an_alias_of_a_class_body,
        &test_xml_lsp_references::test_rename_after_a_comment,
        &test_xml_lsp_references::test_highlights_of_csv_files,
        &test_xml_lsp_references::test_references_of_an_alias_outside_of_ascii,
    ]);
}

#[test]
fn test_context_keys() {
    let (odoo, config) = setup_server(true);
    build_once_run_isolated(odoo, config, &[
        &test_context_keys::test_definition_of_context_keys,
        &test_context_keys::test_references_of_context_keys,
        &test_context_keys::test_rename_of_context_keys,
        &test_context_keys::test_hover_of_context_keys,
    ]);
}
mod test_lambda_param_types;
mod test_form_probe;
mod test_python_flicker;
mod test_setattr_fields_edit;
mod test_inherited_model_edit;
