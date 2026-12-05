use std::env;
use std::path::Path;

use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer as _;

use crate::common;

/// Two functions behind the called name: the result is that of those the arguments fit; when
/// the arguments may fit both (`*x` of unknown length), the results of both.
pub fn test_call_results_follow_the_fitting_candidates(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/call_candidates.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    let mut types_of = |name: &str| {
        let line = content.lines().position(|l| l.starts_with(&format!("{name} ="))).unwrap() as u32;
        let mut names: Vec<String> = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, line, 1)
            .iter().map(|&s| session.st().name(s).to_string()).collect();
        names.sort();
        names
    };
    assert_eq!(types_of("one"), ["str"]);
    assert_eq!(types_of("two"), ["int"]);
    assert_eq!(types_of("both"), ["int", "str"]);
    // `@kind.setter def kind`: the name is still the property, of the getter
    assert_eq!(types_of("prop_value"), ["int"]);
}

/// Which candidates the arguments fit does not depend on what is reported of those they do not fit.
pub fn test_call_results_without_arity_diagnostics(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/call_candidates_noqa.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    let mut types_of = |name: &str| {
        let line = content.lines().position(|l| l.starts_with(&format!("{name} ="))).unwrap() as u32;
        let mut names: Vec<String> = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, line, 1)
            .iter().map(|&s| session.st().name(s).to_string()).collect();
        names.sort();
        names
    };
    assert_eq!(types_of("one"), ["str"]);
    assert_eq!(types_of("two"), ["int"]);
    assert_eq!(types_of("both"), ["int", "str"]);
}
