use std::env;

use odoo_ls_server::{S, threads::SessionInfo, utils::PathSanitizer};

use crate::common::*;

/// `odoo.tests.common.Form` (OLS03301) is given by the `__getattr__` of `odoo.tests.common` from 17.0 to 19.x; 20.0 has
/// neither, so it is not found. `odoo.tools.ormcache` and `cache` are given by the `__getattr__` of `odoo.tools`
/// since 20.0, deprecated (OLS03304).
pub fn test_ols03301(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/addons/module_2/models/base_test_models.py").sanitize();
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let doc_diags = if session.sync_odoo.version.major >= 20 {
        vec![(1, vec![S!("OLS02001"), S!("OLS02003")]), (22, vec![S!("OLS01001")]), (28, vec![S!("OLS03304")])]
    } else {
        get_diagnostics_test_comments(&mut session, &path)
    };
    verify_diagnostics_against_doc(&diagnostics, &doc_diags);
    if session.sync_odoo.version.major >= 20 {
        let deprecated = diagnostics.iter().filter(|d| d.range.start.line == 28).count();
        assert_eq!(deprecated, 2, "ormcache and cache: {diagnostics:?}");
    }
}
