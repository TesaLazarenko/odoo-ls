//! The item of a value of several types (`f()[1]`, where `f` returns `tuple[str, int] | tuple[bool, bool]`): that of each
//! of them. Fixture: `expressions/subscript_alternatives.py`; for the calls on such an item
//! `diagnostics/subscript_alternatives.py`.

use crate::common;

use lsp_types::CompletionResponse;
use odoo_ls_server::core::file_mgr::FileInfoKey;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::symbols::symbol_keys::SourceFileKey;
use odoo_ls_server::features::completion::CompletionFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;
use std::env;
use std::path::Path;

fn open_fixture(session: &mut SessionInfo) -> (String, SourceFileKey, FileInfoKey) {
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/subscript_alternatives.py").sanitize();
    common::prepare_custom_entry_point(session, path.as_str());
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).unwrap();
    (std::fs::read_to_string(&path).unwrap(), file_symbol, file_info)
}

/// Checks the whole type that the hover shows for the variables of `check`: `(name, type)`.
fn check(session: &mut SessionInfo, cases: &[(&str, &str)]) {
    let (content, file_symbol, file_info) = open_fixture(session);
    let start = content.lines().position(|l| l.starts_with("def check(")).unwrap();
    let mut failures = vec![];
    for (name, expected) in cases {
        let (line, character) = content
            .lines()
            .enumerate()
            .skip(start)
            .filter_map(|(line, text)| {
                let targets = text.split(" = ").next().filter(|targets| targets.len() < text.len())?;
                let offset = targets.split(", ").position(|target| target.trim().trim_start_matches('*') == *name)?;
                let before: usize = targets.split(", ").take(offset).map(|target| target.len() + 2).sum();
                let indent = if offset == 0 { text.len() - text.trim_start().len() } else { 0 };
                Some((line, before + indent))
            })
            .next()
            .unwrap_or_else(|| panic!("no line assigns `{name}`"));
        let shown = common::get_hover_markdown(session, file_symbol, file_info, line as u32, character as u32 + 1)
            .unwrap_or_default();
        let wanted = format!("(variable) {name}: {expected}");
        if !shown.lines().any(|l| l.trim() == wanted) {
            failures.push(format!("`{wanted}` expected, hover: {shown}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The alternatives of a call, in both orders, by any index; the same through a variable and by unpacking.
pub fn test_index_of_a_call_with_several_types(mut session: SessionInfo) {
    check(&mut session, &[
        ("call", "(tuple[str, int] | tuple[bool, bool])"),
        ("last", "(int | bool)"),
        ("first", "(str | bool)"),
        ("negative", "(int | bool)"),
        ("negative_first", "(str | bool)"),
        ("swapped", "(bool | int)"),
        ("plain", "(int | bool)"),
        ("union", "(int | bool)"),
        ("none", "(int | None)"),
        ("none_swapped", "(None | int)"),
        ("none_item", "(int | None)"),
        ("of_three", "(int | bool | float)"),
        ("inferred", "(int | bool)"),
        ("called", "(int | bool)"),
        ("of_whole", "(int | bool)"),
        ("of_whole_none", "(int | None)"),
        ("unpacked", "(str | bool)"),
        ("unpacked_last", "(int | bool)"),
        ("unpacked_none", "str"),
        ("unpacked_none_last", "int"),
        ("unknown_index", "(str | int | bool)"),
        ("ternary", "(int | bool)"),
        ("either", "(int | bool)"),
    ]);
}

/// An alternative without items, or too short for the index, gives nothing; one with unknown items makes the result
/// unknown too.
pub fn test_index_of_alternatives_without_an_item(mut session: SessionInfo) {
    check(&mut session, &[
        ("out_of_all", "Any"),
        ("of_optional", "int"),
        ("of_none_first", "int"),
        ("of_int", "int"),
        ("of_no_item", "int"),
        ("of_longer", "float"),
        ("of_longer_last", "(int | float)"),
        ("of_longer_first", "float"),
        ("of_bare_list", "int"),
        ("of_bare", "(bool | Any)"),
        ("of_bare_last", "(Item | Any)"),
        ("of_str", "(str | int)"),
        ("of_untyped_getitem", "(int | Any)"),
        ("of_one", "int"),
        ("of_one_last", "(str | int)"),
        ("of_one_inferred", "Item"),
        ("of_any_length", "(str | int)"),
        ("of_any", "(int | Any)"),
        ("sliced", "(tuple[bool, ...] | Any)"),
        ("sliced_item", "(bool | Any)"),
    ]);
}

/// An overload that does not take the arguments of the call gives no item; a type variable without a value gives one
/// that is not known, as the arguments are not.
pub fn test_index_of_overloaded_calls(mut session: SessionInfo) {
    check(&mut session, &[
        ("path_call", "tuple[str, str]"),
        ("path_root", "str"),
        ("path_whole", "str"),
        ("path_unpacked", "str"),
        ("path_extension", "str"),
        ("path_name", "str"),
        ("path_drive", "str"),
        ("path_windows", "str"),
        ("path_raw", "bytes"),
        ("path_unknown", "Any"),
        ("given_unknown", "(Item | Any)"),
        ("given_unknown_last", "(Item | Any)"),
        ("given_parameter", "(Item | Any)"),
        ("given_parameter_last", "(Item | Any)"),
        ("given_known", "(int | Item)"),
        ("overload_unknown", "(Item | Any)"),
        ("overload_of_list", "(Item | Other)"),
        ("of_text", "str"),
        ("of_text_slice", "(str | list[str])"),
        ("of_bytes", "(int | str)"),
        ("in_literal", "(Item | Other)"),
    ]);
}

/// An empty tuple has no items at all, unlike a `tuple` whose items are not known.
pub fn test_index_of_an_empty_tuple(mut session: SessionInfo) {
    check(&mut session, &[
        ("of_empty", "Item"),
        ("of_empty_swapped", "Item"),
        ("of_empty_negative", "Item"),
        ("of_empty_unknown_index", "(int | Item)"),
        ("of_empty_whole", "Item"),
        ("of_empty_literal", "Item"),
        ("of_empty_attribute", "Item"),
        ("of_empty_attribute_last", "Item"),
        ("empty_alone", "Any"),
        ("empty_shown", "tuple"),
        ("filled", "tuple"),
        ("of_filled", "(Item | Any)"),
    ]);
}

/// `None` alone is not told: beside it there may be a value that the server does not know.
pub fn test_index_of_none_beside_an_unknown_value(mut session: SessionInfo) {
    check(&mut session, &[
        ("none_or_unknown", "Any"),
        ("none_or_unknown_last", "Any"),
        ("none_or_unknown_returned", "Any"),
        ("none_or_unknown_unpacked", "Any"),
        ("none_or_known", "(None | int)"),
        ("none_or_unknown_item", "(None | Any)"),
        ("unpacked_unknown", "Any"),
        ("none_or_unknown_call", "Any"),
        ("none_only", "Any"),
    ]);
}

/// Another value that is not known as a whole (`return given`, `return given.compute()`, a class that is not found) makes the
/// items of several types open. One that has no items does not; a single type is shown alone.
pub fn test_index_beside_an_unknown_value(mut session: SessionInfo) {
    check(&mut session, &[
        ("beside_nothing", "(Item | Other)"),
        ("beside_given", "(Item | Other | Any)"),
        ("beside_default", "(Item | Other | Any)"),
        ("beside_computed", "(Item | Other | Any)"),
        ("beside_empty", "(Item | Other)"),
        ("whole_computed", "(tuple[Item, int] | tuple[Other, int])"),
        ("beside_computed_whole", "(Item | Other | Any)"),
        ("beside_missing", "(Item | Other | Any)"),
        ("beside_list", "(Item | Other | Any)"),
        ("beside_none", "(Item | Other)"),
        ("one_beside_computed", "Item"),
        ("beside_ternary", "(Item | Other | Any)"),
        ("none_beside_computed", "(list | None | Any)"),
        ("beside_object", "(object | Item)"),
    ]);
}

/// A key is one of the mapping: a sequence has no item for it.
pub fn test_key_of_a_mapping_or_a_sequence(mut session: SessionInfo) {
    check(&mut session, &[
        ("key_first", "Item"),
        ("key_last", "Item"),
        ("key_bytes", "Item"),
        ("key_sequence", "Item"),
        ("key_number", "(Item | Other)"),
        ("key_slice", "(Item | list[Other])"),
    ]);
}

/// What cannot be `None` or a number is the item of the other types: a loop, an operator, `*x`, `**x`.
pub fn test_use_of_the_item(mut session: SessionInfo) {
    check(&mut session, &[
        ("loop_none", "Item"),
        ("loop_none_first", "Item"),
        ("loop_variable", "Item"),
        ("loop_unpacked", "Item"),
        ("loop_one_type", "Item"),
        ("loop_number", "Item"),
        ("loop_two", "(Item | Other)"),
        ("loop_two_swapped", "(Other | Item)"),
        ("loop_any", "Any"),
        ("loop_pairs", "Item"),
        ("loop_returned", "Item"),
        ("loop_default", "Any"),
        ("loop_default_call", "Any"),
        ("loop_optional", "Any"),
        ("comprehension", "list[Item]"),
        ("dict_comprehension", "dict[Item, int]"),
        // the same class from an item of a call and beside it is one of the types, at most four
        ("several_values_item", "dict[str, bool | int | str]"),
        ("several_values_read", "(bool | int | str)"),
        ("several_items", "list[Item | Other | int]"),
        ("values_empty", "dict[str, tuple | int | str | bool]"),
        ("values_empty_read", "(tuple | int | str | bool)"),
        ("values_given_empty", "dict[str, list | int | str | bool]"),
        ("values_nested", "list[tuple[Item | Other, int] | int | str | bool]"),
        ("too_many_items", "list"),
        ("added", "list[Item]"),
        ("number", "int"),
        ("number_right", "int"),
        ("unpacked_mapping", "dict[str, Item]"),
        ("head", "Item"),
        ("rest", "list[Item]"),
        ("rest_none_first", "list[Item]"),
        ("by_key", "list[Item]"),
    ]);
}

/// Nested tuples and other containers.
pub fn test_index_of_generic_alternatives(mut session: SessionInfo) {
    check(&mut session, &[
        ("of_nested", "(tuple[str, int] | tuple[Item, Other])"),
        ("of_nested_item", "(int | Other)"),
        ("of_nested_same", "int"),
        ("of_lists", "(int | str)"),
        ("of_lists_slice", "(list[int] | list[str])"),
        ("of_list_dict", "(int | Item)"),
        ("of_dicts", "(Item | Other)"),
        ("of_boxes", "(Item | Other)"),
        ("of_variadic", "(int | str)"),
        ("of_named", "(str | Other)"),
        ("of_typed", "(int | Item)"),
    ]);
}

/// An attribute assigned in several places: a declared type says more than a literal, whatever the order.
pub fn test_index_of_an_attribute(mut session: SessionInfo) {
    check(&mut session, &[
        ("empty", "Item"),
        ("empty_last", "Item"),
        ("literal", "Item"),
        ("literal_first", "Item"),
        ("attribute", "(int | bool)"),
        ("prop", "(int | bool)"),
    ]);
}

/// The items of a literal given to a name of a declared type are shown beside those that the type says.
pub fn test_index_of_a_declared_literal(mut session: SessionInfo) {
    check(&mut session, &[
        ("declared_any", "(Item | Any)"),
        ("declared_any_get", "(None | Item | Any)"),
        ("declared_object", "(object | Item)"),
        ("declared_list", "list[Item]"),
        ("declared_list_item", "Item"),
        ("declared_same", "Item"),
        ("declared_dict_get", "(int | None)"),
        ("declared_several", "(Item | Other)"),
        ("declared_nested", "Item"),
        ("declared_dict_item", "Typed"),
        ("declared_dict_field", "int"),
        ("declared_dict_field_get", "(int | None)"),
    ]);
}

/// The special forms are no containers.
pub fn test_special_forms(mut session: SessionInfo) {
    check(&mut session, &[
        ("form_optional", "(Item | None)"),
        ("form_list", "type[list[Item]]"),
        ("form_dict", "type[dict[str, Item]]"),
    ]);
}

/// The members of each type are offered.
pub fn test_completion_on_the_item(mut session: SessionInfo) {
    let (content, file_symbol, file_info) = open_fixture(&mut session);
    let position = common::position_after(&content, "    items()[1].only");
    let labels: Vec<String> =
        match CompletionFeature::autocomplete(&mut session, file_symbol, file_info, None, position.line, position.character) {
            Some(CompletionResponse::Array(items)) => items.into_iter().map(|item| item.label).collect(),
            Some(CompletionResponse::List(list)) => list.items.into_iter().map(|item| item.label).collect(),
            None => vec![],
        };
    for name in ["only_item", "only_other"] {
        assert!(labels.iter().any(|label| label == name), "`{name}` expected, got {labels:?}");
    }
}

/// A call on the item is reported only when its arguments fit none of the types.
pub fn test_calls_on_the_item(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/subscript_alternatives.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let diagnostics = common::get_diagnostics_for_path(&mut session, &path);
    let expected = common::get_diagnostics_test_comments(&mut session, &path);
    common::verify_diagnostics_against_doc_exact(&diagnostics, &expected);
}

/// The classes of the fixture that `test_calls_on_the_item_of_named_classes` takes from another file.
const NAMED_CLASSES: [&str; 14] = [
    "One", "Two", "Third", "Box", "SubOne", "Changed", "OtherChanged", "Movie", "Plain", "Limited", "Other", "Step", "First",
    "Second",
];

/// The same calls where the classes are of another file, whatever leads to them: an import, one through another file, one
/// of two branches, an alias.
pub fn test_calls_on_the_item_of_named_classes(mut session: SessionInfo) {
    use assert_fs::prelude::*;

    let source = std::fs::read_to_string("tests/data/python/diagnostics/subscript_alternatives.py").unwrap();
    let names = NAMED_CLASSES.join(", ");
    let renamed = NAMED_CLASSES.map(|name| format!("{name} as _{name}")).join(", ");
    let aliases = NAMED_CLASSES.map(|name| format!("{name} = _{name}")).join("; ");
    let forms = [
        ("imported", format!("from .defs import {names}\n")),
        ("exported", format!("from .exports import {names}\n")),
        ("branches", format!("try:\n    from .defs import {names}\nexcept ImportError:\n    from .exports import {names}\n")),
        ("aliased", format!("from .defs import {renamed}\n{aliases}\n")),
    ];
    let temp = assert_fs::TempDir::new().unwrap();
    temp.child("exports.py").write_str(&format!("from .defs import {names}\n")).unwrap();
    let is_of_a_call = |code: &str| code.starts_with("OLS010");
    let mut failures = vec![];
    for (form, import) in forms {
        // the classes leave their lines empty, those of the first one take the import: the others keep their numbers
        let (mut user, mut defs) = (String::new(), String::new());
        let mut import = Some(import);
        let mut lines = source.lines().peekable();
        while let Some(line) = lines.next() {
            let is_moved = line
                .strip_prefix("class ")
                .and_then(|rest| rest.split(['(', ':']).next())
                .is_some_and(|name| NAMED_CLASSES.contains(&name));
            if !is_moved {
                if line.starts_with("from typing") || line.starts_with("T = ") {
                    defs += &format!("{line}\n");
                }
                user += &format!("{line}\n");
                continue;
            }
            defs += &format!("{line}\n");
            let mut count = 1;
            while let Some(line) = lines.next_if(|line| line.is_empty() || line.starts_with(' ')) {
                defs += &format!("{line}\n");
                count += 1;
            }
            let import = import.take().unwrap_or_default();
            user += &import;
            user += &"\n".repeat(count - import.lines().count());
        }
        temp.child("defs.py").write_str(&defs).unwrap();
        let file = temp.child(format!("{form}.py"));
        file.write_str(&user).unwrap();
        let path = file.path().sanitize();
        common::prepare_custom_entry_point(&mut session, path.as_str());
        let mut found: Vec<(u32, String)> = common::get_diagnostics_for_path(&mut session, &path)
            .into_iter()
            .filter_map(|diagnostic| match diagnostic.code {
                Some(lsp_types::NumberOrString::String(code)) => Some((diagnostic.range.start.line, code)),
                _ => None,
            })
            .filter(|(_, code)| is_of_a_call(code))
            .collect();
        let mut expected: Vec<(u32, String)> = common::get_diagnostics_test_comments(&mut session, &path)
            .into_iter()
            .flat_map(|(line, codes)| codes.into_iter().map(move |code| (line, code)))
            .filter(|(_, code)| is_of_a_call(code))
            .collect();
        found.sort();
        expected.sort();
        let line = |index: u32| format!("{}: {}", index + 1, user.lines().nth(index as usize).unwrap().trim());
        failures.extend(
            found.iter().filter(|case| !expected.contains(case)).map(|(index, code)| format!("{form}: {code} on {}", line(*index))),
        );
        failures.extend(expected.iter().filter(|case| !found.contains(case)).map(|(index, _)| format!("{form}: none on {}", line(*index))));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
