#[path = "../common/mod.rs"]
mod common;

use std::path::PathBuf;

use lsp_types::{Diagnostic, NumberOrString};
use odoo_ls_server::{threads::SessionInfo, utils::PathSanitizer};

pub mod manual_names;
pub mod targets;
pub mod for_unpack_bound;
pub mod init_py_unknown_models;
pub mod orm_bases;
pub mod abstract_fields;
pub mod guards;
pub mod selection_values;
pub mod minor_forms;
pub mod view_members;
pub mod inherited_computes;
pub mod retried_attributes;
pub mod safe_imports;
pub mod loop_models;
pub mod instance_functions;
pub mod self_assignment;
pub mod comprehension_scope;
pub mod scopes;
pub mod flow_names;
pub mod type_checking_names;
pub mod forward_refs;
pub mod bool_ops;
pub mod operators;
pub mod subscript_alternatives;
pub mod sure_types;
pub mod iteration;
pub mod field_classes;
pub mod field_lambdas;
pub mod narrowing_types;
pub mod ols01000;
pub mod ols01001;
pub mod ols01002;
pub mod ols01003;
pub mod ols01004;
pub mod ols01005;
pub mod ols01006;
pub mod ols01007;
pub mod ols01008;
pub mod ols01009;
pub mod ols01010;
pub mod reference_values;
pub mod ols01011;
pub mod ols01012;
pub mod ols02001;
pub mod ols02002;
pub mod ols02003;
pub mod ols02004;
pub mod ols03000_1_to_23;
pub mod ols03009_operators;
pub mod ols03018_compute_sql;
pub mod ols03011_search_methods;
pub mod ols03014_record_values;
pub mod ols03025_to_27;
pub mod ols03030;
pub mod ols03031;
pub mod ols03032;
pub mod lost_translations;
pub mod sql_queries;
pub mod sql_text;
pub mod ols03034;
pub mod orm_call_args;
pub mod python_types;
pub mod source_errors;
pub mod ols03028;
pub mod ols03029;
pub mod rec_name;
pub mod setattr_fields;
pub mod werkzeug_urls;
pub mod ols03301;
pub mod ols03302;
pub mod ols04000_1_to_20;
pub mod ols04011_range;
pub mod ols05000s;
pub mod ols05073_74;
pub mod implicit_class_method_no_ols_01007;
pub mod magic_fields_comodel;
pub mod panic_super_arg;
pub mod test_csv_diagnostics;
pub mod test_duplicate_template;

use crate::{
    implicit_class_method_no_ols_01007::implicit_class_method_no_ols_01007,
    magic_fields_comodel::test_magic_fields_comodel,
    ols01000::test_ols01000,
    ols01001::test_ols01001,
    ols01001::test_ols01001_subscripted_base,
    ols01002::test_ols01002,
    ols01003::test_ols01003,
    instance_functions::test_instance_functions,
    self_assignment::test_self_assignment,
    comprehension_scope::test_comprehension_scope,
    scopes::test_scopes,
    flow_names::test_flow_names,
    type_checking_names::test_type_checking_names,
    forward_refs::test_forward_refs,
    bool_ops::test_bool_ops,
    operators::{test_aug_assign, test_leaving_branches, test_operators, test_operators_dispatch, test_attribute_narrowing},
    iteration::test_iteration,
    narrowing_types::test_narrowing_types,
    sure_types::test_sure_types,
    ols01004::test_ols01004,
    ols01005::test_ols01005,
    ols01006::test_ols01006,
    ols01007::{test_ols01007, test_ols01007_decorators},
    ols01008::test_ols01008,
    ols01009::test_ols01009,
    ols01010::test_ols01010,
    ols01011::{test_ols01011, test_ols01011_two_candidates_give_one_diagnostic},
    ols01012::{
        test_ols01012_future_annotations, test_ols01012_runtime_positions_and_scopes, test_ols01012_scopes,
        test_ols01012_shadowed_type_checking, test_ols01012_try_import_fallback, test_ols01012_type_checking_only,
        test_ols01012_typing_imports,
    },
    ols02001::test_ols02001,
    ols02002::test_ols02002,
    ols03000_1_to_23::test_ols03001_23,
    ols03009_operators::test_ols03009_version_operators,
    ols03018_compute_sql::test_ols03018_compute_sql_method,
    ols03025_to_27::test_ols03025_to_27_access_operator,
    ols03028::test_ols03028_indirect_method_inheritance,
    ols03030::test_ols03030_properties_domain,
    ols03301::test_ols03301,
    ols03302::test_ols03302,
    ols04000_1_to_20::test_ols04001_to_20,
    ols05000s::{test_ols05000_2_3_py_file, test_ols05000s_manifest, test_ols05053_inherits_parent, test_ols05000s_xml_file},
    ols05073_74::{test_ols05073_05074_backend_template, test_ols05074_frontend_template},
    panic_super_arg::{
        test_super_first_arg_any_does_not_panic, test_super_first_arg_none_does_not_panic,
        test_super_first_arg_unbound_does_not_panic,
    },
    test_csv_diagnostics::test_csv_diagnostics,
    common::{build_once_run_isolated, create_init_session, diag_on_line, get_diagnostics_for_path, setup_server},
};

#[test]
fn test_diagnostics_with_odoo() {
    let (odoo, config) = setup_server(true);
    build_once_run_isolated(odoo, config, &[
        &test_ols03001_23,
        &test_ols03009_version_operators,
        &test_ols03018_compute_sql_method,
        &test_ols03025_to_27_access_operator,
        &test_ols03028_indirect_method_inheritance,
        &test_ols03030_properties_domain,
        &test_ols03301,
        &test_ols03302,
        &test_ols04001_to_20,
        &test_ols05000_2_3_py_file,
        &test_ols05000s_xml_file,
        &test_ols05000s_manifest,
        &test_ols05053_inherits_parent,
        &test_ols05073_05074_backend_template,
        &test_ols05074_frontend_template,
        &test_magic_fields_comodel,
        &test_csv_diagnostics,
    ]);
}

/// Same as `test_diagnostics_isolated`, on a server built without Odoo.
#[test]
fn test_diagnostics_no_odoo() {
    let (odoo, config) = setup_server(false);
    build_once_run_isolated(odoo, config, &[
        &test_ols01000,
        &test_ols01001,
        &test_ols01001_subscripted_base,
        &test_ols01002,
        &test_ols01003,
        &test_instance_functions,
        &test_self_assignment,
        &test_comprehension_scope,
        &test_scopes,
        &test_flow_names,
        &test_type_checking_names,
        &test_forward_refs,
        &test_bool_ops,
        &test_operators,
        &test_attribute_narrowing,
        &test_aug_assign,
        &test_leaving_branches,
        &test_operators_dispatch,
        &test_sure_types,
        &test_iteration,
        &test_narrowing_types,
        &test_ols01004,
        &test_ols01005,
        &test_ols01006,
        &test_ols01007,
        &test_ols01007_decorators,
        &test_ols01008,
        &test_ols01009,
        &test_ols01010,
        &test_ols01011,
        &test_ols01011_two_candidates_give_one_diagnostic,
        &test_ols01012_type_checking_only,
        &test_ols01012_scopes,
        &test_ols01012_shadowed_type_checking,
        &test_ols01012_runtime_positions_and_scopes,
        &test_ols01012_try_import_fallback,
        &test_ols01012_typing_imports,
        &test_ols01012_future_annotations,
        &test_ols02001,
        &test_ols02002,
        &implicit_class_method_no_ols_01007,
        &test_super_first_arg_any_does_not_panic,
        &test_super_first_arg_none_does_not_panic,
        &test_super_first_arg_unbound_does_not_panic,
    ]);
}

/// `get_diagnostics_for_path` and `get_diagnostics_for_paths` keep the last `publishDiagnostics` of a file:
/// each notification carries the whole file, so an earlier one must not be concatenated with it.
#[test]
fn test_diagnostic_helpers_last_publish_wins() {
    use lsp_types::notification::{Notification as _, PublishDiagnostics};
    use lsp_types::{Position, PublishDiagnosticsParams, Range};

    let (mut odoo, _) = setup_server(false);
    let (sender, receiver) = crossbeam_channel::unbounded();
    let mut session = SessionInfo::new_from_custom_channel(sender.clone(), receiver, None, &mut odoo);
    let path = "/tmp/opencode/diagnostics-last-wins.py".to_string();
    let uri = odoo_ls_server::core::file_mgr::FileMgr::pathname2uri(&path);
    let diagnostic = |line: u32, code: &str| Diagnostic {
        range: Range::new(Position::new(line, 0), Position::new(line, 1)),
        severity: Some(lsp_types::DiagnosticSeverity::WARNING),
        code: Some(NumberOrString::String(code.to_string())),
        message: code.to_string(),
        ..Default::default()
    };
    let publish = |diagnostic: Diagnostic| {
        let params = PublishDiagnosticsParams { uri: uri.clone(), diagnostics: vec![diagnostic], version: Some(1) };
        lsp_server::Message::Notification(lsp_server::Notification {
            method: PublishDiagnostics::METHOD.to_string(),
            params: serde_json::to_value(params).unwrap(),
        })
    };

    let first = diagnostic(0, "OLS01000");
    let second = diagnostic(5, "OLS01001");
    sender.send(publish(first)).unwrap();
    sender.send(publish(second.clone())).unwrap();
    assert_eq!(get_diagnostics_for_path(&mut session, &path), vec![second]);

    let third = diagnostic(2, "OLS01002");
    let fourth = diagnostic(7, "OLS01003");
    sender.send(publish(third)).unwrap();
    sender.send(publish(fourth.clone())).unwrap();
    let by_path = common::get_diagnostics_for_paths(&mut session, std::slice::from_ref(&path));
    assert_eq!(by_path.get(&path), Some(&vec![fourth]));
}

/// `diag_on_line` matches the start line of the diagnostic only: an XML range spanning several lines does not
/// put diagnostics on every line it crosses (XML helpers check overlap separately).
#[test]
fn test_diag_on_line_requires_the_start_line() {
    use lsp_types::{Position, Range};

    let diagnostic = Diagnostic {
        range: Range::new(Position::new(1, 2), Position::new(4, 5)),
        severity: Some(lsp_types::DiagnosticSeverity::ERROR),
        code: Some(NumberOrString::String("OLS01000".to_string())),
        message: "spanning".to_string(),
        ..Default::default()
    };
    let diagnostics = vec![diagnostic];
    assert!(diag_on_line(&diagnostics, 0).is_empty());
    assert_eq!(diag_on_line(&diagnostics, 1).len(), 1);
    assert!(diag_on_line(&diagnostics, 2).is_empty());
    assert!(diag_on_line(&diagnostics, 4).is_empty());
}

/// Returns the failures of `cases` in `file` of `module_for_diagnostics/models`.
/// Each case is a statement as written, found by its line, then the expected code and the text it
/// points at if invalid, as the only Error of that line.
pub(crate) fn case_failures(file: &str, cases: &[(&str, Option<(&str, &str)>)]) -> Vec<String> {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    case_failures_in(&mut session, file, cases)
}

/// `case_failures` in a session of addons.
pub(crate) fn case_failures_in(session: &mut SessionInfo, file: &str, cases: &[(&str, Option<(&str, &str)>)]) -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join("addons")
        .join("module_for_diagnostics")
        .join(if file.contains('/') { "" } else { "models" })
        .join(file)
        .sanitize();
    let diagnostics = get_diagnostics_for_path(session, &path);
    let lines: Vec<String> = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    let mut failures = vec![];
    for &(statement, expected) in cases {
        let Some(line) = lines.iter().position(|text| text.trim() == statement) else {
            failures.push(format!("{statement}: no such line in {file}"));
            continue;
        };
        let text = &lines[line];
        let found = diag_on_line(&diagnostics, line as u32);
        let as_expected = match expected {
            None => found.is_empty(),
            Some((code, pointed)) => matches!(found.as_slice(), [diagnostic]
                if matches!(&diagnostic.code, Some(NumberOrString::String(c)) if c == code)
                && diagnostic.severity.is_some()
                && pointed_text(diagnostic, text) == Some(pointed)),
        };
        if !as_expected {
            let found: Vec<_> = found
                .iter()
                .map(|diagnostic| describe(diagnostic, text))
                .collect();
            failures.push(format!("{statement}: expected {expected:?}, got {found:?}"));
        }
    }
    failures
}

/// The text of `line` under a diagnostic, if the diagnostic is on that line only.
fn pointed_text<'a>(diagnostic: &Diagnostic, line: &'a str) -> Option<&'a str> {
    let range = diagnostic.range;
    if range.start.line != range.end.line {
        return None;
    }
    line.get(range.start.character as usize..range.end.character as usize)
}

fn describe(diagnostic: &Diagnostic, line: &str) -> String {
    let code = match &diagnostic.code {
        Some(NumberOrString::String(code)) => code.clone(),
        other => format!("{other:?}"),
    };
    format!(
        "{code} {:?} on {:?}: {}",
        diagnostic.severity,
        pointed_text(diagnostic, line),
        diagnostic.message
    )
}
