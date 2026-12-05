//! A parameter without annotation of an override has the type the overridden method declares, see
//! `core::inherited_parameters`. Fixture: `inherited_parameters.py`.

use crate::common;

use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;
use std::env;
use std::path::Path;

pub fn test_override_parameters_have_the_declared_types(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/inherited_parameters.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    // (the only line of the fixture that is exactly this, expected in the hover of its end, why)
    let cases = [
        ("return values", "values: dict[str, int]", "renamed, through an override that declares nothing"),
        ("found = values.keys", "keys", "the members of the declared type"),
        ("moved = item", "item: Item", "the declared class"),
        ("twin = other", "other: Leaf", "`Self` is the class of the override"),
        ("kept = value", "value: int", "`object` says nothing: the default"),
        ("text = value", "value: str", "`Any` says nothing: the default"),
        ("plain = value", "value: Any", "a type variable of the overridden method"),
        ("counted = count", "count: Item", "the declared type goes before the default"),
        ("fixed = item", "item: Item", "a static method"),
        ("bare = value", "value: Any", "nothing is declared"),
        ("by_name_flag = flag", "flag: Any", "of the same name as a keyword-only parameter: not that at its position"),
        ("by_name_item = item", "item: Item", "found by its name at another position"),
        ("new_one = added", "added: None", "a parameter the override adds"),
        ("picked = key", "key: Any", "one of several overloads"),
        ("wrapped = record", "record: Any", "a constructor with other parameters"),
        ("kept_level = level", "level: int", "a constructor, the same name"),
    ];
    let mut failures = vec![];
    for (probe, expected, why) in cases {
        let lines: Vec<(usize, &str)> = content.lines().enumerate().filter(|(_, line)| line.trim() == probe).collect();
        assert_eq!(lines.len(), 1, "probe `{probe}` must be on exactly one line of the fixture");
        let (line, text) = lines[0];
        let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, line as u32, (text.len() - 1) as u32).unwrap_or_default();
        if !hover.contains(expected) {
            failures.push(format!("`{probe}` ({why}): expected `{expected}`, got {hover:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
