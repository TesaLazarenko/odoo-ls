//! `cls()`, `type(self)()`, `self.__class__()` and `type(x)` give the class of a value (as a class object) and
//! construct an instance from it. Fixture: `class_calls.py`; every case reads the hover line of a target.

use std::env;
use std::path::Path;

use odoo_ls_server::core::file_mgr::FileInfoKey;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::symbols::symbol_keys::SourceFileKey;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer as _;

use crate::common;

struct Fixture {
    file_info: FileInfoKey,
    file_symbol: SourceFileKey,
    content: String,
}

fn load(session: &mut SessionInfo, name: &str) -> Fixture {
    let path = env::current_dir().unwrap().join("tests/data/python/expressions").join(name).sanitize();
    common::prepare_custom_entry_point(session, path.as_str());
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).unwrap();
    Fixture { file_info, file_symbol, content: std::fs::read_to_string(&path).unwrap() }
}

/// Byte offset of the first whole-word occurrence of `word` in `text`.
fn whole_word(text: &str, word: &str) -> usize {
    text.match_indices(word)
        .find(|(at, _)| {
            let before = text[..*at].chars().next_back();
            let after = text[at + word.len()..].chars().next();
            !before.is_some_and(|c| c.is_alphanumeric() || c == '_') && !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
        })
        .unwrap_or_else(|| panic!("`{word}` in `{text}`"))
        .0
}

/// The hover line of the first whole-word `word` in the line starting (after indentation) with `line_start`.
fn hover(session: &mut SessionInfo, fixture: &Fixture, line_start: &str, word: &str) -> String {
    let (number, text) = fixture.content.lines().enumerate().find(|(_, l)| l.trim_start().starts_with(line_start))
        .unwrap_or_else(|| panic!("a line starting with `{line_start}`"));
    let character = whole_word(text, word) as u32 + 1;
    let markdown = common::get_hover_markdown(session, fixture.file_symbol, fixture.file_info, number as u32, character).unwrap_or_default();
    markdown.lines().map(str::trim).find(|l| l.starts_with('(')).unwrap_or_default().to_string()
}

/// The results of `cls()`, `type(self)()`, `self.__class__()` and `type(x)`.
pub fn test_class_calls_give_the_class(mut session: SessionInfo) {
    let fixture = load(&mut session, "class_calls.py");
    let cases: &[(&str, &str, &str)] = &[
        ("made = cls(1)", "made", "(variable) made: Item"),
        ("by_type = type(self)(2)", "by_type", "(variable) by_type: Item"),
        ("by_class = self.__class__(3)", "by_class", "(variable) by_class: Item"),
        ("return self.__class__", "__class__", "(class) Item"),
        ("return cls.__class__", "__class__", "(class) type"),
        ("kind = type(value)", "kind", "(variable) kind: type[int]"),
        ("constructed = kind()", "constructed", "(variable) constructed: int"),
    ];
    let failures: Vec<String> = cases.iter()
        .map(|(line, word, expected)| (line, word, expected, hover(&mut session, &fixture, line, word)))
        .filter(|(_, _, expected, shown)| shown != *expected)
        .map(|(line, word, expected, shown)| format!("`{word}` in `{line}...`: shows `{shown}`, expected `{expected}`"))
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
