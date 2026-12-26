#[path = "../common/mod.rs"]
mod common;

mod test_instance_attributes;
mod test_ext_union_order;
mod test_datetime_replace;
mod test_datetime_replace_guards;
mod test_ast_cache;
mod test_isinstance_narrowing;
mod test_lsp_features;
mod test_basics;
mod test_buildsteps;
mod test_call_candidates;
mod test_cached_property;
mod test_cast;
mod test_class_calls;
mod test_containers;
mod test_decorators;
mod test_completion_trigger_kind;
mod test_completion_class_objects;
mod test_delete_dir_while_open;
mod test_document_symbols;
mod test_follow_ref;
mod test_generics;
mod test_inherited_parameters;
mod test_signatures;
mod test_type_display_gaps;
mod test_none_narrowing;
mod test_truth_narrowing;
mod test_type_hints_dotted;
mod test_lazy_annotations;
mod test_standalone_file_lifecycle;
mod test_star_import;
mod test_static_conditions;
mod test_subscript_alternatives;
mod test_type_hints;
mod test_unicode;
mod test_unpack;
mod test_types_r10;
mod test_untitled;

use crate::{
    common::{build_once_run_isolated, setup_server},
    test_ast_cache::{
        test_alias_value_follows_the_edit, test_change_on_disk_during_eviction_is_seen, test_did_open_of_evicted_file_is_not_a_change,
        test_watcher_event_of_unchanged_evicted_file_is_not_a_change,
    },
    test_basics::{
        test_ann_assign_invalid_target, test_assigns, test_custom_entry_point, test_no_main_entry,
        test_sections, test_star_import_on_disk_dir_does_not_panic,
    },
    test_buildsteps::{
        test_build_now_on_previous_step_is_noop, test_buildsteps_steps, test_invalidate_file_being_built,
        test_invalidate_is_deferred_while_building, test_invalidate_resets_methods,
        test_queue_is_noop_once_step_is_done, test_set_build_status_on_previous_step_to_done_is_noop,
    },
    test_cached_property::test_cached_and_lazy_property_are_properties,
    test_decorators::{test_callable_forward_reference, test_decorated_call_results, test_decorators_have_no_diagnostics, test_descriptor_and_property_call, test_external_self_methods, test_hover_shows_callable_type, test_hover_shows_decorated_value, test_loose_arguments_and_minor_boundaries, test_namedtuple_and_typeddict, test_constructor_arguments, test_constructor_boundaries, test_call_boundaries, test_dynamic_attributes, test_partial_and_partialmethod, test_with_on_stub_object_is_known},
    test_completion_trigger_kind::{
        test_comma_position_invoked_still_completes, test_comma_trigger_char_returns_nothing,
        test_dot_trigger_char_still_completes, test_missing_context_behaves_like_invoked,
    },
    test_delete_dir_while_open::{
        test_delete_open_file_then_close_it_clears_everything, test_delete_open_file_then_edit_it,
        test_delete_open_file_then_recreate_it_keeps_it,
        test_directory_delete_with_nested_open_file_is_not_deferred,
        test_feature_request_on_deleted_open_file_does_not_resurrect_a_phantom_entry,
    },
    test_follow_ref::test_follow_ref,
    test_inherited_parameters::{test_override_parameters_have_the_declared_types, test_override_signatures_show_the_inherited_types},
    test_standalone_file_lifecycle::{
        test_copy_of_an_imported_file_gives_one_definition_level_first,
        test_copy_of_an_imported_file_gives_one_definition_reader_first,
        test_copy_of_an_open_file_does_not_publish_level_first,
        test_copy_of_an_open_file_does_not_publish_reader_first,
        test_did_delete_on_never_opened_standalone_file_is_a_noop,
        test_hover_on_unopened_standalone_file_builds_lazily,
        test_standalone_python_create_open_close_lifecycle,
        test_standalone_python_rename_defers_entry_to_reopen,
    },
    test_type_hints::{test_function_return_type_hint, test_with_statement_type_from_enter},
    test_unicode::test_unicode_file_lifecycle,
    test_unpack::test_unpack,
    test_untitled::test_untitled_file_lifecycle,
};

#[test]
fn test_expressions() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_cached_and_lazy_property_are_properties,
        &test_follow_ref,
        &test_override_parameters_have_the_declared_types,
        &test_override_signatures_show_the_inherited_types,
        &test_function_return_type_hint,
        &test_with_statement_type_from_enter,
        &test_unpack,
        &test_unpack::test_for_unpack_types_by_position,
        &test_unpack::test_for_unpack_first_element_mismatch,
        &test_unpack::test_for_unpack_non_literal_element,
        &test_unpack::test_for_unpack_longer_element_no_panic,
        &test_class_calls::test_class_calls_give_the_class,
    ]);
}

#[test]
fn test_features() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_document_symbols::test_document_symbols_walrus_and_patterns,
        &test_static_conditions::test_platform_and_version_branches,
        &test_star_import::test_star_import_of_a_name_without_value,
        &test_star_import::test_import_from_module_getattr,
        &test_star_import::test_star_import_of_extended_all,
        &test_call_candidates::test_call_results_follow_the_fitting_candidates,
        &test_call_candidates::test_call_results_without_arity_diagnostics,
        &test_lsp_features::test_signature_help,
        &test_lsp_features::test_document_highlight,
        &test_lsp_features::test_folding_ranges,
        &test_lsp_features::test_rename,
        &test_lsp_features::test_subclasses,
        &test_lsp_features::test_attribute_narrowing,
        &test_lsp_features::test_aug_assign,
        &test_lsp_features::test_target_names,
        &test_lsp_features::test_pull_diagnostics,
        &test_lsp_features::test_empty_diagnostics_are_pushed_once,
        &test_lsp_features::test_semantic_tokens_range_and_delta,
        &test_lsp_features::test_formatting,
        &test_lsp_features::test_hover_same_type_keeps_its_value,
        &test_lsp_features::test_string_annotation_navigation_and_tokens,
    ]);
}

#[test]
fn test_cast() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_cast::test_cast_gives_the_type,
        &test_cast::test_cast_aliases_keywords_and_diagnostics,
        &test_cast::test_cast_reexports_self_and_starred_forms,
    ]);
}

#[test]
fn test_generics() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_generics::test_generic_types_resolve,
        &test_generics::test_optional_and_union,
        &test_generics::test_type_of_type_variable,
        &test_generics::test_hover_shows_type_arguments,
        &test_generics::test_unbound_type_variable_is_not_guessed,
        &test_generics::test_generic_bases_have_no_diagnostics,
        &test_generics::test_negative_probes,
        &test_generics::test_analysis_order_does_not_matter,
        &test_generics::test_bounds_literals_and_unions,
        &test_generics::test_bindings_through_callables,
        &test_generics::test_type_var_tuples,
        &test_generics::test_overloads,
        &test_generics::test_maybe_none,
        &test_generics::test_tuple_unions_and_starred_calls,
        &test_generics::test_new_type,
        &test_generics::test_async_await,
        &test_generics::test_unreachable_code,
        &test_generics::test_concatenate_param_spec,
    ]);
}

#[test]
fn test_containers() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_containers::test_comprehensions_keep_the_item_type,
        &test_containers::test_literals_keep_the_item_types,
        &test_containers::test_unpacking_and_alternatives,
        &test_containers::test_union_of_names_is_a_type,
        &test_containers::test_unknown_items_give_no_type_arguments,
        &test_containers::test_literal_items_leave_functions_only_in_a_direct_literal,
        &test_containers::test_annotated_returns_are_not_literal_items,
    ]);
}

#[test]
fn test_subscript_alternatives() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_subscript_alternatives::test_index_of_a_call_with_several_types,
        &test_subscript_alternatives::test_index_of_alternatives_without_an_item,
        &test_subscript_alternatives::test_index_of_overloaded_calls,
        &test_subscript_alternatives::test_index_of_an_empty_tuple,
        &test_subscript_alternatives::test_index_of_none_beside_an_unknown_value,
        &test_subscript_alternatives::test_index_beside_an_unknown_value,
        &test_subscript_alternatives::test_key_of_a_mapping_or_a_sequence,
        &test_subscript_alternatives::test_use_of_the_item,
        &test_subscript_alternatives::test_index_of_generic_alternatives,
        &test_subscript_alternatives::test_index_of_an_attribute,
        &test_subscript_alternatives::test_index_of_a_declared_literal,
        &test_subscript_alternatives::test_special_forms,
        &test_subscript_alternatives::test_completion_on_the_item,
        &test_subscript_alternatives::test_calls_on_the_item,
        &test_subscript_alternatives::test_calls_on_the_item_of_named_classes,
    ]);
}

#[test]
fn test_signatures() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_signatures::test_hover_of_signatures,
        &test_signatures::test_types_of_star_parameters,
        &test_signatures::test_inlay_hints_show_none,
        &test_signatures::test_signature_help_shows_the_result,
        &test_signatures::test_signature_help_of_multi_line_defaults,
        &test_signatures::test_overrides_show_the_inherited_types,
    ]);
}

#[test]
fn test_decorators() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_decorated_call_results,
        &test_hover_shows_callable_type,
        &test_callable_forward_reference,
        &test_hover_shows_decorated_value,
        &test_with_on_stub_object_is_known,
        &test_decorators_have_no_diagnostics,
        &test_descriptor_and_property_call,
        &test_partial_and_partialmethod,
        &test_loose_arguments_and_minor_boundaries,
        &test_external_self_methods,
        &test_namedtuple_and_typeddict,
        &test_constructor_arguments,
        &test_constructor_boundaries,
        &test_call_boundaries,
        &test_dynamic_attributes,
    ]);
}

#[test]
fn test_file_lifecycle() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_unicode_file_lifecycle,
        &test_untitled_file_lifecycle,
        &test_standalone_python_create_open_close_lifecycle,
        &test_standalone_python_rename_defers_entry_to_reopen,
        &test_hover_on_unopened_standalone_file_builds_lazily,
        &test_did_open_of_evicted_file_is_not_a_change,
        &test_watcher_event_of_unchanged_evicted_file_is_not_a_change,
        &test_change_on_disk_during_eviction_is_seen,
        &test_alias_value_follows_the_edit,
        &test_did_delete_on_never_opened_standalone_file_is_a_noop,
        &test_copy_of_an_imported_file_gives_one_definition_level_first,
        &test_copy_of_an_imported_file_gives_one_definition_reader_first,
        &test_copy_of_an_open_file_does_not_publish_level_first,
        &test_copy_of_an_open_file_does_not_publish_reader_first,
    ]);
}

#[test]
fn test_basics() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_no_main_entry,
        &test_custom_entry_point,
        &test_assigns,
        &test_ann_assign_invalid_target,
        &test_sections,
        &test_star_import_on_disk_dir_does_not_panic,
    ]);
}

#[test]
fn test_buildsteps() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_build_now_on_previous_step_is_noop,
        &test_set_build_status_on_previous_step_to_done_is_noop,
        &test_queue_is_noop_once_step_is_done,
        &test_buildsteps_steps,
        &test_invalidate_resets_methods,
        &test_invalidate_is_deferred_while_building,
        &test_invalidate_file_being_built,
    ]);
}

#[test]
fn test_completion_trigger_kind() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_comma_trigger_char_returns_nothing,
        &test_comma_position_invoked_still_completes,
        &test_missing_context_behaves_like_invoked,
        &test_dot_trigger_char_still_completes,
    ]);
}

#[test]
fn test_delete_dir_while_open() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_delete_open_file_then_edit_it,
        &test_delete_open_file_then_close_it_clears_everything,
        &test_feature_request_on_deleted_open_file_does_not_resurrect_a_phantom_entry,
        &test_delete_open_file_then_recreate_it_keeps_it,
        &test_directory_delete_with_nested_open_file_is_not_deferred,
    ]);
}

#[test]
fn test_type_display_gaps() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_type_display_gaps::test_gap_positional_self_parameter,
        &test_type_display_gaps::test_gap_type_of_class_parameter,
        &test_type_display_gaps::test_gap_abstract_result,
        &test_type_display_gaps::test_gap_missing_annotation_result,
        &test_type_display_gaps::test_gap_body_ending_in_if_keeps_none,
        &test_type_display_gaps::test_gap_class_name_hover_unchanged,
        &test_type_display_gaps::test_gap_callable_param_spec,
        &test_type_display_gaps::test_gap_inlay_hint_after_none_narrowing,
    ]);
}

#[test]
fn test_lazy_annotations() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_lazy_annotations::test_lazy_annotations_resolve,
        &test_lazy_annotations::test_class_field_below_does_not_shadow_module_annotation,
        &test_lazy_annotations::test_class_field_above_does_not_shadow_module_annotation,
        &test_lazy_annotations::test_lazy_compound_annotations_and_type_params,
        &test_lazy_annotations::test_class_body_annotation_sees_class_namespace,
        &test_lazy_annotations::test_type_param_precedence_over_local_and_module_names,
        &test_lazy_annotations::test_pep695_bounds_and_type_aliases_are_lazy,
        &test_lazy_annotations::test_lazy_cycles_do_not_hang,
        &test_lazy_annotations::test_pep649_closure_annotations_on_python_314,
        &test_lazy_annotations::test_pep649_method_and_nested_annotations_see_class_namespace,
        &test_lazy_annotations::test_pep695_closure_and_class_scope_bounds,
        &test_lazy_annotations::test_eager_generic_annotations_see_enclosing_class_only,
        &test_lazy_annotations::test_without_future_import_annotation_is_not_lazy,
        &test_lazy_annotations::test_without_future_import_annotation_is_lazy_on_python_314,
    ]);
}

#[test]
fn test_none_narrowing() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_none_narrowing::test_none_if_is_none,
        &test_none_narrowing::test_none_if_is_not_none,
        &test_none_narrowing::test_none_elif,
        &test_none_narrowing::test_none_early_exit,
        &test_none_narrowing::test_none_assign_in_body,
        &test_none_narrowing::test_none_while,
        &test_none_narrowing::test_none_conditional_expression,
        &test_none_narrowing::test_none_and_or,
        &test_none_narrowing::test_none_not,
        &test_none_narrowing::test_none_on_the_left,
        &test_none_narrowing::test_none_assert,
        &test_none_narrowing::test_none_union_with_more_than_none,
        &test_none_narrowing::test_none_optional_parameter,
        &test_none_narrowing::test_none_with_isinstance,
        &test_none_narrowing::test_none_attribute,
        &test_none_narrowing::test_none_not_narrowed_guards,
        &test_none_narrowing::test_none_go_to_definition,
    ]);
}

#[test]
fn test_annotations_without_type() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_type_hints_dotted::test_dotted_self,
        &test_type_hints_dotted::test_annotations_without_type,
    ]);
}

#[test]
fn test_truth_narrowing() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_truth_narrowing::test_truth_if,
        &test_truth_narrowing::test_truth_early_exit,
        &test_truth_narrowing::test_truth_of_a_bound_name,
        &test_truth_narrowing::test_truth_of_operands,
        &test_truth_narrowing::test_truth_of_false,
        &test_truth_narrowing::test_truth_keeps_bool,
        &test_truth_narrowing::test_truth_with_isinstance,
        &test_truth_narrowing::test_truth_of_unknown,
        &test_truth_narrowing::test_truth_of_an_attribute,
        &test_truth_narrowing::test_truth_go_to_definition,
        &test_truth_narrowing::test_truth_then_item,
        &test_truth_narrowing::test_truth_of_all_and_of_a_part,
        &test_truth_narrowing::test_truth_checked_many_times,
        &test_truth_narrowing::test_truth_of_what_may_change,
        &test_truth_narrowing::test_members_are_offered_once,
    ]);
}

#[test]
fn test_completion_class_objects() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_completion_class_objects::test_completion_of_imported_class_shows_the_class_name,
        &test_completion_class_objects::test_completion_of_variable_holding_a_class_follows_hover,
    ]);
}

#[test]
fn test_types_r10() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_types_r10::test_t2_class_objects_in_signatures,
        &test_types_r10::test_t3_starred_targets,
        &test_types_r10::test_s1_star_of_non_literal_tuple,
        &test_types_r10::test_t4_chained_targets,
        &test_types_r10::test_t5_nested_targets,
        &test_types_r10::test_t6_attribute_targets,
        &test_types_r10::test_n1_swap_reads_old_values,
        &test_types_r10::test_n2_starred_and_attribute_in_nested_targets,
        &test_types_r10::test_r2_i1_star_of_list_and_variadic_tuple,
        &test_types_r10::test_r2_n1_nested_target_after_star,
        &test_types_r10::test_r2_i2c_swap_of_undeclared_attributes,
        &test_types_r10::test_t9_narrowing_survives_plain_assignments,
    ]);
}
