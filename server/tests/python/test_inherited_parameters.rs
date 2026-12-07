//! A parameter without annotation of an override has the type the overridden method declares, see
//! `core::inherited_parameters`. Fixture: `inherited_parameters.py`.

use crate::common;

use odoo_ls_server::core::file_mgr::FileInfoKey;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::symbols::symbol_keys::SourceFileKey;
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

/// The hover of `word` in the only line of the fixture that is exactly `probe`: its line that starts with `(`,
/// up to the end of the parameters.
fn signature_at(session: &mut SessionInfo, file_symbol: SourceFileKey, file_info: FileInfoKey, content: &str, probe: &str, word: &str) -> String {
    let lines: Vec<(usize, &str)> = content.lines().enumerate().filter(|(_, line)| line.trim() == probe).collect();
    assert_eq!(lines.len(), 1, "probe `{probe}` must be on exactly one line of the fixture");
    let (line, text) = lines[0];
    let character = text.find(probe).unwrap() + probe.find(word).unwrap() + 1;
    let hover = common::get_hover_markdown(session, file_symbol, file_info, line as u32, character as u32).unwrap_or_default();
    let shown = hover.lines().map(str::trim).find(|l| l.starts_with('(')).unwrap_or_default();
    shown.split_once(") -> ").map_or_else(|| shown.to_string(), |(parameters, _)| format!("{parameters})"))
}

/// The signature of an override shows the types its parameters take from the overridden method; the receiver,
/// a parameter typed only by its default and one that takes nothing keep their names alone.
pub fn test_override_signatures_show_the_inherited_types(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/inherited_parameters.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    // (the only line that is exactly this, hovered word, end of the hover up to the parameters, why)
    let cases = [
        ("def write(self, values):", "write", "def write(self, values: dict[str, int])", "renamed: by position, through an override that declares nothing"),
        ("def move(self, item, *rest, flag=None, **options):", "move", "def move(self, item: Item, *rest, flag, **options)", "keyword-only with only a default, star parameters: bare"),
        ("def same(self, other):", "same", "def same(self, other: Leaf)", "`Self` is the class of the override"),
        ("def generic(self, value):", "generic", "def generic(self, value)", "a type variable"),
        ("def pick(self, key):", "pick", "def pick(self, key)", "one of several overloads"),
        ("def defaulted(self, count=None):", "defaulted", "def defaulted(self, count: Item)", "declared goes before the default"),
        ("def static(item):", "static", "def static(item: Item)", "first parameter of a static method is not a receiver"),
        ("def move(self, flag, item, added=None):", "move", "def move(self, flag, item: Item, added)", "by name; an added parameter with a default"),
        ("def __init__(self, record, level=None):", "__init__", "def __init__(self, record, level: int)", "constructor: same name only"),
        ("def write(self, vals):  # copied in the body", "write", "def write(self, vals: dict[str, int])", "`vals = dict(vals)` is another variable"),
        ("return sorted(items, key=lambda it: id(it))", "lambda", "def <lambda>(it: Item)", "a lambda in a method: its first parameter is no receiver"),
        ("def helper(vals, count=1):", "helper", "def helper(vals, count)", "a module function: nothing typed"),
    ];
    let mut failures = vec![];
    for (probe, word, expected, why) in cases {
        let shown = signature_at(&mut session, file_symbol, file_info, &content, probe, word);
        if !shown.ends_with(expected) {
            failures.push(format!("`{probe}` ({why}): expected `{expected}`, got `{shown}`"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

