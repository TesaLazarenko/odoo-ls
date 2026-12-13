// OLS04011 (dict unpacking in a manifest) is reported on the unpacked expression, not on an empty
// range at 0:0.
use std::{env, fs};

use lsp_types::{NumberOrString, Position, Range};
use odoo_ls_server::utils::PathSanitizer;

use crate::common::*;

#[test]
fn test_ols04011_range_is_the_unpacked_expression() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    let path = env::current_dir().unwrap()
        .join("tests/data/addons/manifest_module_04011_unpack/__manifest__.py").sanitize();
    let diagnostics = get_diagnostics_for_paths(&mut session, std::slice::from_ref(&path));
    let source = fs::read_to_string(&path).unwrap();
    let (line, text) = source.lines().enumerate().find(|(_, l)| l.contains("**{")).unwrap();
    let start = text.find('{').unwrap() as u32;
    let end = text.rfind('}').unwrap() as u32 + 1;
    let expected = Range::new(Position::new(line as u32, start), Position::new(line as u32, end));
    let found: Vec<_> = diagnostics[&path].iter()
        .filter(|d| d.code == Some(NumberOrString::String("OLS04011".to_string())))
        .collect();
    assert_eq!(found.len(), 1, "OLS04011 expected once, got {:?}", diagnostics[&path]);
    assert_eq!(found[0].range, expected);
}
