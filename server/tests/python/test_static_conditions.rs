use std::env;

use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer as _;

use crate::common;

/// Branches ruled out by the platform or the version of the interpreter are not built, in the
/// file itself and in the stubs: on Linux `os.startfile` (declared for win32 only) is unknown.
pub fn test_platform_and_version_branches(mut session: SessionInfo) {
    assert_eq!(session.sync_odoo.python_platform.as_deref(), Some("linux"), "the tests run a Linux interpreter");
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/static_conditions.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let found = |session: &mut SessionInfo, name: &str| !session.sync_odoo.get_symbol(path.as_str(), (&[], &[name]), u32::MAX).is_empty();
    assert!(found(&mut session, "only_linux"));
    assert!(!found(&mut session, "only_windows"), "win32 branch is not built on Linux");
    assert!(!found(&mut session, "only_other"), "a branch after a true test is not built");
    assert!(found(&mut session, "present"));
    assert!(!found(&mut session, "future"), "sys.version_info >= (3, 99) is false");
    assert!(!found(&mut session, "past"));
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, std::path::Path::new(&path)).unwrap();
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    let line_of = |needle: &str| content.lines().position(|l| l.starts_with(needle)).unwrap() as u32;
    odoo_ls_server::core::file_mgr::FileMgr::ensure_ast(&mut session, file_info);
    let offset = session.file_mgr()[file_info].position_to_offset(line_of("startfile"), 16, session.sync_odoo.encoding);
    let py_ast = session.file_mgr()[file_info].file_info_ast.ast.as_py_ast().cloned().unwrap();
    let startfile = odoo_ls_server::features::ast_utils::AstUtils::get_symbols(&mut session, &py_ast, file_symbol, offset as u32).0.evaluations;
    assert!(startfile.is_empty(), "os.startfile does not exist on Linux, got {} evaluations", startfile.len());
    let getuid = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, line_of("getuid"), 13);
    assert!(!getuid.is_empty(), "os.getuid exists on Linux");
}
