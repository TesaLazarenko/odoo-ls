use std::env;

use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer as _;

use crate::common;

/// `from X import *` of a module with a name that has no value at its end (only assigned in branches that raise, as
/// `msg` in numpy's `__init__`): the build goes on (it panicked on `evaluations[0]`), the name is imported without a
/// value, and the other names keep theirs.
pub fn test_star_import_of_a_name_without_value(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/star_import/main.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let symbols = |session: &mut SessionInfo, name: &str| session.sync_odoo.get_symbol(path.as_str(), (&[], &[name]), u32::MAX);
    assert!(!symbols(&mut session, "value").is_empty(), "value is imported");
    let msg = symbols(&mut session, "msg");
    assert_eq!(msg.len(), 1, "msg is imported too");
    assert!(session.st().evaluations(msg[0]).is_none_or(|e| e.is_empty()), "without a value");
}

/// PEP 562: a module with a `__getattr__` gives any other name (of a type the server does not know); a module
/// without it does not.
pub fn test_import_from_module_getattr(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/module_getattr/main.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let diagnostics = common::get_diagnostics_for_path(&mut session, &path);
    let found: Vec<(u32, String)> = diagnostics.iter().map(|d| (d.range.start.line, format!("{:?}", d.code))).collect();
    assert_eq!(found.len(), 1, "{diagnostics:?}");
    assert_eq!(found[0].0, 1, "only missing_value of the module without __getattr__: {diagnostics:?}");
    assert!(found[0].1.contains("OLS02001"), "{diagnostics:?}");
}

/// `__all__ += [...]` in a branch the interpreter runs adds to the names of `from X import *`; one in a branch it
/// does not run, not. The attributes of every module (`__path__`) are found.
pub fn test_star_import_of_extended_all(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/module_getattr/star_all.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let symbols = |session: &mut SessionInfo, name: &str| session.sync_odoo.get_symbol(path.as_str(), (&[], &[name]), u32::MAX);
    assert!(!symbols(&mut session, "always").is_empty(), "always is in __all__");
    assert!(!symbols(&mut session, "newer").is_empty(), "newer is added to __all__");
    assert!(symbols(&mut session, "older").is_empty(), "older is added in a branch that does not run");
    let diagnostics = common::get_diagnostics_for_path(&mut session, &path);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}
