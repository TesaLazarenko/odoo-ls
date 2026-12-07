//! The types of containers built from values: comprehensions and generator expressions keep the type of their element
//! (`list[dict[str, int]]`), literals that of their items, `*rest` is a list of the items it takes, and a union of
//! class names (`int | Item`) is a type. Fixture: `containers.py`.

use crate::common;

use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;
use std::env;
use std::path::Path;

/// The hover of the variable assigned on the line `<name> = ...` (`<name>: ...` for a type alias) of the fixture.
fn hover_of(session: &mut SessionInfo, name: &str) -> String {
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/containers.py").sanitize();
    common::prepare_custom_entry_point(session, path.as_str());
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    let (line, text) = content
        .lines()
        .enumerate()
        .find(|(_, l)| {
            let l = l.trim_start();
            l.starts_with(&format!("{name} = ")) || l.starts_with(&format!("{name}: "))
        })
        .unwrap_or_else(|| panic!("no line assigns `{name}`"));
    let character = (text.find(name).unwrap() + 1) as u32;
    common::get_hover_markdown(session, file_symbol, file_info, line as u32, character).unwrap_or_default()
}

fn check(session: &mut SessionInfo, cases: &[(&str, &str)]) {
    let failures: Vec<String> = cases
        .iter()
        .filter_map(|(name, expected)| {
            let shown = hover_of(session, name);
            let wanted = format!("{name}: {expected}");
            (!shown.contains(&wanted)).then(|| format!("`{wanted}` expected, hover: {shown}"))
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Comprehensions and generator expressions: the container of the type of their element, through nested ones, and
/// what is read from them afterwards.
pub fn test_comprehensions_keep_the_item_type(mut session: SessionInfo) {
    check(&mut session, &[
        ("comp", "list[dict[str, int]]"),
        ("keys", "list[str]"),
        ("vals", "list[int]"),
        ("pairs", "list[tuple[str, int]]"),
        ("dcomp", "dict[str, list[tuple[int, str]]]"),
        ("setc", "set[str]"),
        ("gen", "Generator[Item, None, None]"),
        ("nested", "list[list[int]]"),
        ("names", "list[str]"),
        ("inferred", "list[dict[str, int]]"),
        ("from_comp", "dict[str, int]"),
        ("loop_value", "Item"),
        ("total", "int"),
    ]);
}

/// Literals: the types of their items, nested too.
pub fn test_literals_keep_the_item_types(mut session: SessionInfo) {
    check(&mut session, &[
        ("lit_list", "list[int]"),
        ("lit_mixed", "list[int | str]"),
        ("lit_tuple", "tuple[str, int]"),
        ("lit_dict", "dict[str, int]"),
        ("lit_set", "set[float]"),
        ("lit_nested", "dict[str, dict[str, list[int]]]"),
        ("deep", "int"),
        ("lit_unpacked", "dict[str, int | float]"),
    ]);
}

/// `x or []`, `*rest`, `reversed`: the type arguments are not lost or mixed.
pub fn test_unpacking_and_alternatives(mut session: SessionInfo) {
    check(&mut session, &[
        ("empty_or", "list[dict[str, int]]"),
        ("empty_if", "list[dict[str, int]]"),
        ("as_tuple", "tuple[Item, ...]"),
        ("tuple_item", "Item"),
        ("rest_value", "list[dict[str, int]]"),
        ("rev", "list[Item]"),
    ]);
}

/// A union of class names is a type, with an explicit `TypeAlias` too (not `_SpecialForm`).
pub fn test_union_of_names_is_a_type(mut session: SessionInfo) {
    for name in ["u_value", "a_value"] {
        let shown = hover_of(&mut session, name);
        assert!(shown.contains("int | Item"), "`{name}` should be `int | Item`, hover: {shown}");
    }
}

/// Nothing is guessed: items of an unknown type, or classes, leave the container without type arguments.
pub fn test_unknown_items_give_no_type_arguments(mut session: SessionInfo) {
    for name in ["unknown_items", "classes"] {
        let shown = hover_of(&mut session, name);
        assert!(
            shown.contains(&format!("{name}: list")) && !shown.contains(&format!("{name}: list[")),
            "`{name}` should be a `list` without type arguments, hover: {shown}"
        );
    }
}
