use std::path::PathBuf;

use odoo_ls_server::utils::PathSanitizer;

use crate::common::*;

/// Checks of `records._name` tell the model of the same records only; a key `create` or `write` takes out of its values
/// is accepted by that method only; a name used in an abstract model must be a field of some model; a prefix of names of
/// models is that of a model class; a compute method must not set another field of its model, declared by a mixin or not;
/// the definitions of two receivers do not override each other.
#[test]
fn test_guards() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/addons/module_for_diagnostics/models/guards.py")
        .sanitize();
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let expected = get_diagnostics_test_comments(&mut session, &path);
    verify_diagnostics_against_doc(&diagnostics, &expected);
}
