use std::collections::BTreeMap;
use std::path::PathBuf;

use lsp_types::NumberOrString;
use odoo_ls_server::utils::PathSanitizer;

use crate::common::*;

/// OLS05086 (a field) and OLS05087 (a method): the names a view gives that its model does not have. The lines with a
/// comment `<!-- OLS... -->` of `data/view_members.xml` are the expected ones, and the only ones.
#[test]
fn test_view_members() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/addons/module_for_diagnostics/data/view_members.xml")
        .sanitize();
    let text = std::fs::read_to_string(&path).unwrap();
    let expected: BTreeMap<usize, String> = text
        .lines()
        .enumerate()
        .filter_map(|(line, text)| {
            let code = text.split_once("<!-- OLS")?.1.split_once(" -->")?.0;
            Some((line + 1, format!("OLS{code}")))
        })
        .collect();
    let mut found = BTreeMap::new();
    for diagnostic in get_diagnostics_for_path(&mut session, &path) {
        if let Some(NumberOrString::String(code)) = diagnostic.code {
            found.insert(diagnostic.range.start.line as usize + 1, code);
        }
    }
    assert_eq!(found, expected);
}
