use std::path::Path;

use lsp_types::DiagnosticSeverity;
use odoo_ls_server::{threads::SessionInfo, utils::PathSanitizer};

use crate::common::*;

pub fn test_ols05000_2_3_py_file(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let bikes_py_path = test_addons_path.join("module_for_diagnostics").join("models").join("bike_parts_wheel.py");
    assert!(Path::new(&bikes_py_path).exists(), "Test file does not exist: {}", bikes_py_path.display());
    let bikes_py_path_str = bikes_py_path.sanitize();
    // OLS05078 in the tests of a module only without a runtime check of the module (see `core::test_guards`)
    let tests_py_path_str = test_addons_path.join("module_for_diagnostics").join("tests").join("test_env_ref.py").sanitize();
    let mut diagnostics = get_diagnostics_for_paths(&mut session, &[bikes_py_path_str.clone(), tests_py_path_str.clone()]);
    for path in [&bikes_py_path_str, &tests_py_path_str] {
        let doc_diags = get_diagnostics_test_comments(&mut session, path);
        verify_diagnostics_against_doc(&diagnostics.remove(path).unwrap_or_default(), &doc_diags); // OLS05001/2/3, OLS05051, OLS05078
    }
}

pub fn test_ols05000s_xml_file(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let bikes_xml_path = test_addons_path.join("module_for_diagnostics").join("data").join("bikes.xml");
    assert!(Path::new(&bikes_xml_path).exists(), "Test file does not exist: {}", bikes_xml_path.display());
    let bikes_xml_diagnostics = get_diagnostics_for_path(&mut session, &bikes_xml_path.sanitize());
    let check_xml_diag = |ols_code: &str, line: u32| {
        check_xml_diagnostic(&bikes_xml_diagnostics, ols_code, line, DiagnosticSeverity::ERROR);
    };
    let check_xml_warning = |ols_code: &str, line: u32| {
        check_xml_diagnostic(&bikes_xml_diagnostics, ols_code, line, DiagnosticSeverity::WARNING);
    };
    check_xml_diag("OLS05003", 25);
    check_xml_diag("OLS05001", 29);
    check_xml_diag("OLS05004", 36);
    check_xml_diag("OLS05005", 38);
    check_xml_diag("OLS05006", 39);
    check_xml_diag("OLS05007", 40);
    check_xml_diag("OLS05008", 41);
    check_xml_diag("OLS05009", 43);
    check_xml_diag("OLS05010", 42);
    check_xml_diag("OLS05011", 45);
    check_xml_diag("OLS05012", 48);
    check_xml_diag("OLS05013", 50);
    check_xml_diag("OLS05014", 51);
    check_xml_diag("OLS05015", 53);
    check_xml_diag("OLS05016", 54);
    check_xml_diag("OLS05017", 55);
    check_xml_diag("OLS05018", 56);
    check_xml_diag("OLS05019", 57);
    check_xml_diag("OLS05020", 58);
    check_xml_diag("OLS05021", 59);
    check_xml_diag("OLS05022", 60);
    check_xml_diag("OLS05023", 61);
    check_xml_diag("OLS05024", 62);
    check_xml_diag("OLS05025", 63);
    check_xml_diag("OLS05026", 64);
    check_xml_diag("OLS05027", 65);
    check_xml_diag("OLS05028", 66);
    check_xml_diag("OLS05029", 67);
    check_xml_diag("OLS05030", 68);
    check_xml_diag("OLS05031", 69);
    check_xml_diag("OLS05032", 70);
    check_xml_diag("OLS05036", 71);
    check_xml_diag("OLS05037", 72);
    check_xml_diag("OLS05033", 74);
    check_xml_diag("OLS05034", 75);
    check_xml_diag("OLS05035", 76);
    // OLS05040 - OLS05043 are never used (removed/replaced)
    check_xml_diag("OLS05044", 77);
    check_xml_diag("OLS05044", 78);
    check_xml_diag("OLS05045", 79);
    check_xml_diag("OLS05046", 80);
    check_xml_diag("OLS05047", 81);
    check_xml_diag("OLS05048", 83);
    check_xml_diag("OLS05039", 84);
    check_xml_diag("OLS05051", 85);
    check_xml_diag("OLS05052", 86);
    check_xml_diag("OLS05053", 87);
    check_xml_diag("OLS05054", 88);
    check_xml_diag("OLS05055", 89);
    check_xml_diag("OLS05056", 90);
    check_xml_diag("OLS05057", 91);
    check_xml_diag("OLS05055", 92);
    check_xml_diag("OLS05056", 93);
    check_xml_diag("OLS05058", 94);
    check_xml_diag("OLS05059", 98);
    check_xml_diag("OLS05060", 102);
    check_xml_diag("OLS05061", 107);
    check_xml_diag("OLS05062", 108);
    check_xml_diag("OLS05063", 109);
    check_xml_diag("OLS05064", 112);
    check_xml_diag("OLS05065", 115);
    check_xml_diag("OLS05066", 118);
    check_xml_diag("OLS05067", 119);
    if session.sync_odoo.version >= (18, 2) {
        check_xml_warning("OLS05068", 121);
    } else {
        // no translations of a field before 18.2: `name@nl_WV` is a field the model does not have
        check_xml_diag("OLS05057", 121);
    }
    check_xml_warning("OLS05076", 123);
    // `ref` of another module: the record must exist, in a module installed with this one;
    // `eval="ref('...')"` as `ref` (the module may be omitted)
    check_xml_diag("OLS05001", 128);
    check_xml_diag("OLS05078", 129);
    assert!(diag_on_line(&bikes_xml_diagnostics, 130).is_empty(), "ref('bike_wheel_2') of this module is valid");
    check_xml_diag("OLS05001", 131);
    check_xml_diag("OLS05078", 132);
    // XML ids that exist without a declaration: created by `_update_xmlids`, the parent record of
    // an `_inherits` model, built by the registry
    for line in 133..140 {
        assert!(diag_on_line(&bikes_xml_diagnostics, line).is_empty(), "line {line}: {:?}", diag_on_line(&bikes_xml_diagnostics, line));
    }
    assert!(diag_on_line(&bikes_xml_diagnostics, 126).is_empty());
    assert!(diag_on_line(&bikes_xml_diagnostics, 127).is_empty());
    // Values of numeric fields, as Python `int()` / `float()` read them
    let content = std::fs::read_to_string(&bikes_xml_path).unwrap();
    let line_of = |marker: &str| {
        content
            .lines()
            .position(|line| line.contains(marker))
            .unwrap_or_else(|| panic!("missing fixture marker {marker}")) as u32
    };
    for marker in ["fv_int_bad_text", "fv_int_bad_float", "fv_int_bad_underscore", "fv_float_bad", "fv_float_comma"] {
        check_xml_diag("OLS05085", line_of(marker));
    }
    for marker in ["fv_int_ok", "fv_int_sign", "fv_float_ok", "fv_float_exp", "fv_bool", "fv_placeholder"] {
        let line = line_of(marker);
        assert!(diag_on_line(&bikes_xml_diagnostics, line).is_empty(), "{marker}: {:?}", diag_on_line(&bikes_xml_diagnostics, line));
    }
    // the text beside `eval` is reported as such, not read as a number
    check_xml_diag("OLS05022", line_of("fv_eval_text"));
}

/// The action of a menu may be the parent record Odoo creates for an `_inherits` model (`<id>_ir_actions_server`).
pub fn test_ols05053_inherits_parent(mut session: SessionInfo) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons/module_for_diagnostics/data/cron_menu.xml").sanitize();
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let lines: Vec<(u32, String)> = diagnostics.iter().map(|d| (d.range.start.line, format!("{:?}", d.code))).collect();
    assert_eq!(lines, vec![(9, format!("{:?}", Some(lsp_types::NumberOrString::String("OLS05053".to_string()))))], "{diagnostics:?}");
}

pub fn test_ols05000s_manifest(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let bikes_py_path = test_addons_path.join("module_for_diagnostics").join("__manifest__.py");
    assert!(Path::new(&bikes_py_path).exists(), "Test file does not exist: {}", bikes_py_path.display());
    let bikes_py_diagnostics = get_diagnostics_for_path(&mut session, &bikes_py_path.sanitize());
    let doc_diags = get_diagnostics_test_comments(&mut session, &bikes_py_path.sanitize());
    verify_diagnostics_against_doc(&bikes_py_diagnostics, &doc_diags); // OLS05049 & OLS05050
}
