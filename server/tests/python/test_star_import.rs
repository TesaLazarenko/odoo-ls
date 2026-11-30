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
