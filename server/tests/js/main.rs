#[path = "../common/mod.rs"]
mod common;
mod js_owl_helpers;
mod registry_fixture;
mod registry_support;
mod fg_support;

mod test_js_arch_builder;
mod test_js_diagnostics;
mod test_js_orm;
mod test_js_python_keys;
mod test_js_lifecycle;
mod test_js_lint_config;
mod test_js_module_scope;
mod test_js_owl_features;
mod test_js_patches;
mod test_js_registry;
mod test_js_rename;
mod test_js_services;
mod test_js_bridge_survival;
mod test_js_component_tags;
mod test_js_repair;
mod test_js_template_checks;
mod test_owl_templates;
mod test_tsserver_paths;
mod test_typescript_bridge;

use crate::{
    common::{build_once_run_isolated, setup_server},
    test_js_module_scope::{
        test_importable_files_are_scoped_to_manifest_depends, test_importable_prefixes_cover_the_same_closure,
        test_only_importable_files_are_roots, test_out_of_scope_import_is_flagged, test_unresolved_imports_are_flagged,
        test_type_files_are_scoped_to_manifest_depends,
    },
    test_owl_templates::{
        test_goto_definition_from_js_template_to_xml, test_super_class_resolves_through_its_import,
        test_template_and_component_are_linked,
    },
};

#[test]
fn test_js_without_tsserver() {
    let (odoo, config) = setup_server(true);
    build_once_run_isolated(odoo, config, &[
        &|s| test_template_and_component_are_linked(&s),
        &|s| test_super_class_resolves_through_its_import(&s),
        &|mut s| test_goto_definition_from_js_template_to_xml(&mut s),
        &|s| test_type_files_are_scoped_to_manifest_depends(&s),
        &|s| test_importable_files_are_scoped_to_manifest_depends(&s),
        &|s| test_only_importable_files_are_roots(&s),
        &|s| test_importable_prefixes_cover_the_same_closure(&s),
        &|mut s| test_out_of_scope_import_is_flagged(&mut s),
        &|mut s| test_unresolved_imports_are_flagged(&mut s),
        &|s| test_js_lint_config::test_session_lints_with_odoo_profile(&s),
    ]);
}
