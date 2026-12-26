//! C5 (docs/work/rc57-next/SPEC.md, Item C): a name or an attribute path checked with `is None` / `is not None`
//! is narrowed in every form `isinstance` narrowing has. One function per form (the 17 cases of the SPEC table),
//! so that a failure names its form. Fixture: `none_narrowing.py`.
//!
//! The value of a name at a point is read from the hover of a probe variable (`c1_body = thing`: the hover of
//! `c1_body` shows the type of `thing` there), or from the hover of the usage itself.

use std::env;
use std::path::Path;

use odoo_ls_server::core::file_mgr::FileInfoKey;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::symbols::symbol_keys::SourceFileKey;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer as _;

use crate::common;

pub(crate) struct Fixture {
    pub(crate) file_info: FileInfoKey,
    pub(crate) file_symbol: SourceFileKey,
    pub(crate) content: String,
}

fn load(session: &mut SessionInfo) -> Fixture {
    load_file(session, "none_narrowing.py")
}

pub(crate) fn load_file(session: &mut SessionInfo, name: &str) -> Fixture {
    let path = env::current_dir().unwrap().join("tests/data/python/expressions").join(name).sanitize();
    common::prepare_custom_entry_point(session, path.as_str());
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    Fixture { file_info, file_symbol, content }
}

/// The type part of the hover line (`(variable) name: Type`) at a position; a union hover is parenthesised
/// (`(Item | None)`), the parentheses are dropped.
pub(crate) fn hover_type(session: &mut SessionInfo, fixture: &Fixture, line: u32, character: u32) -> String {
    let markdown = common::get_hover_markdown(session, fixture.file_symbol, fixture.file_info, line, character).unwrap_or_default();
    let shown = markdown.lines().map(str::trim).find(|l| l.starts_with('(')).unwrap_or_default().to_string();
    let Some((_, ty)) = shown.split_once(": ") else { return shown };
    let ty = ty.trim();
    match ty.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        Some(inner) if ty.contains(" | ") && !inner.contains('(') => inner.to_string(),
        _ => ty.to_string(),
    }
}

/// The type of the probe variable `probe` (`probe = ...`): what the checked name is where it is read.
pub(crate) fn probe(session: &mut SessionInfo, fixture: &Fixture, probe: &str) -> String {
    let prefix = format!("{probe} = ");
    let line = fixture.content.lines().position(|l| l.trim_start().starts_with(&prefix))
        .unwrap_or_else(|| panic!("`{prefix}` in the fixture"));
    let character = fixture.content.lines().nth(line).unwrap().find(probe).unwrap() as u32 + 1;
    hover_type(session, fixture, line as u32, character)
}

/// The type shown by the hover of the `occurrence`-th (0-based) `word` of the first line containing `line`.
fn usage(session: &mut SessionInfo, fixture: &Fixture, line: &str, word: &str, occurrence: usize) -> String {
    let (number, text) = fixture.content.lines().enumerate().find(|(_, l)| l.contains(line))
        .unwrap_or_else(|| panic!("`{line}` in the fixture"));
    let character = text.match_indices(word).nth(occurrence).unwrap().0 as u32 + 1;
    hover_type(session, fixture, number as u32, character)
}

/// Fails with the form and every probe of it that shows another type than expected.
pub(crate) fn check(form: &str, cases: Vec<(&str, String, &str)>) {
    let failures: Vec<String> = cases.into_iter().filter(|(_, shown, expected)| shown != expected)
        .map(|(what, shown, expected)| format!("{form}: {what}: shows `{shown}`, expected `{expected}`")).collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Probes (variable, expected type) of one form.
fn check_probes(session: &mut SessionInfo, form: &str, expectations: &[(&str, &str)]) {
    let fixture = load(session);
    let cases = expectations.iter().map(|(name, expected)| (*name, probe(session, &fixture, name), *expected)).collect();
    check(form, cases);
}

/// 1: `if x is None:` body / `else`.
pub fn test_none_if_is_none(mut session: SessionInfo) {
    check_probes(&mut session, "1 if x is None", &[("c1_body", "None"), ("c1_else", "Item")]);
}

/// 2: `if x is not None:` body / `else`.
pub fn test_none_if_is_not_none(mut session: SessionInfo) {
    check_probes(&mut session, "2 if x is not None", &[("c2_body", "Item"), ("c2_else", "None")]);
}

/// 3: `elif x is None:` body / `else`.
pub fn test_none_elif(mut session: SessionInfo) {
    check_probes(&mut session, "3 elif x is None", &[("c3_body", "None"), ("c3_else", "Item")]);
}

/// 4: after `if x is None:` with `return`, `raise`, `continue` (in a `for`), `break` (in a `while True`).
pub fn test_none_early_exit(mut session: SessionInfo) {
    check_probes(&mut session, "4 early exit", &[
        ("c4_return", "Item"), ("c4_raise", "Item"), ("c4_continue", "Item"), ("c4_break", "Item"),
    ]);
}

/// 5: `if x is None: x = Item()`, then after the `if`.
pub fn test_none_assign_in_body(mut session: SessionInfo) {
    check_probes(&mut session, "5 assignment in the body", &[("c5_after", "Item")]);
}

/// 6: `while x is not None:` body / after the loop (no `break`).
pub fn test_none_while(mut session: SessionInfo) {
    check_probes(&mut session, "6 while", &[("c6_body", "Item"), ("c6_after", "None")]);
}

/// 7: conditional expression, and the hover of `x` itself in its body.
pub fn test_none_conditional_expression(mut session: SessionInfo) {
    let fixture = load(&mut session);
    let value = probe(&mut session, &fixture, "c7_value");
    let in_body = usage(&mut session, &fixture, "c7_run = thing.run() if", "thing", 0);
    check("7 conditional expression", vec![
        ("`thing if thing is not None else Item()`", value, "Item"),
        ("hover of `thing` in `thing.run() if thing is not None else None`", in_body, "Item"),
    ]);
}

/// 8: `and` / `or`.
pub fn test_none_and_or(mut session: SessionInfo) {
    let fixture = load(&mut session);
    let and_body = probe(&mut session, &fixture, "c8_and");
    let second = usage(&mut session, &fixture, "if thing is not None and thing.flag:", "thing", 1);
    let thing = probe(&mut session, &fixture, "c8_thing");
    let other = probe(&mut session, &fixture, "c8_other");
    let with_isinstance = probe(&mut session, &fixture, "c8_isinstance");
    check("8 and / or", vec![
        ("body of `x is not None and x.flag`", and_body, "Item"),
        ("hover of the second `x` of `x is not None and x.flag`", second, "Item"),
        ("`x` after `if x is None or y is None: return`", thing, "Item"),
        ("`y` after `if x is None or y is None: return`", other, "Item"),
        ("body of `x is None or isinstance(x, Sub)`", with_isinstance, "Sub | None"),
    ]);
}

/// 9: `if not x is None:` and `if not (x is None):`.
pub fn test_none_not(mut session: SessionInfo) {
    check_probes(&mut session, "9 not", &[("c9_not_is", "Item"), ("c9_not_parenthesized", "Item")]);
}

/// 10: `if None is not x:`.
pub fn test_none_on_the_left(mut session: SessionInfo) {
    check_probes(&mut session, "10 None on the left", &[("c10_left", "Item")]);
}

/// 11: `assert x is not None`, then `x`.
pub fn test_none_assert(mut session: SessionInfo) {
    check_probes(&mut session, "11 assert", &[("c11_assert", "Item")]);
}

/// 12: a union with more than `None`: `Item | int | None` after the early return is `Item | int`.
pub fn test_none_union_with_more_than_none(mut session: SessionInfo) {
    check_probes(&mut session, "12 union", &[("c12_mixed", "Item | int")]);
}

/// 13: `x: Optional[Item] = None` after `if x is None: return`.
pub fn test_none_optional_parameter(mut session: SessionInfo) {
    check_probes(&mut session, "13 Optional parameter", &[("c13_parameter", "Item")]);
}

/// 14: `isinstance` and `None` in one condition: `isinstance` wins over a `None` exclusion.
pub fn test_none_with_isinstance(mut session: SessionInfo) {
    check_probes(&mut session, "14 isinstance and None", &[
        ("c14_isinstance_first", "Sub"), ("c14_none_first", "Sub"), ("c14_not_isinstance", "Item"),
    ]);
}

/// 15: attribute paths: `self.item`; a call on `self` ends the narrowing.
pub fn test_none_attribute(mut session: SessionInfo) {
    check_probes(&mut session, "15 attribute", &[("c15_after", "Item"), ("c15_call", "Item | None")]);
}

/// 16: GUARDS, current behaviour (recorded on 1f9d69cc), not necessarily right. `x == None`, a parameter whose only
/// known value is `None`, a name with no `None` declared, a name that is only `None` are not narrowed by this feature.
/// Truthiness is: see `test_truth_narrowing`.
pub fn test_none_not_narrowed_guards(mut session: SessionInfo) {
    check_probes(&mut session, "16 guards", &[
        ("c16_equal", "Item | None"),
        ("c16_truthiness", "Item"),
        ("c16_default_only", "None"),
        ("c16_no_none_declared", "Item"),
        ("c16_only_none", "None"),
    ]);
}

/// 17: go to definition on `x` after `if x is None: return` reaches the assignment `x = maybe()`.
pub fn test_none_go_to_definition(mut session: SessionInfo) {
    let fixture = load(&mut session);
    let (line, text) = fixture.content.lines().enumerate().find(|(_, l)| l.trim_start().starts_with("c17_definition = thing")).unwrap();
    let character = text.find("thing").unwrap() as u32 + 1;
    let links = common::get_definition_locs(&mut session, fixture.file_symbol, fixture.file_info, line as u32, character);
    // the definition of `thing` in `case_17`: `thing = maybe()` of the function that holds this probe
    let function = fixture.content.lines().position(|l| l.starts_with("def case_17")).unwrap();
    let assignment = fixture.content.lines().enumerate().skip(function).find(|(_, l)| l.trim_start().starts_with("thing = maybe()")).unwrap().0 as u32;
    let lines: Vec<u32> = links.iter().map(|l| l.target_selection_range.start.line).collect();
    assert!(lines == vec![assignment], "17 go to definition: reaches lines {lines:?}, expected only the assignment at line {assignment}");
}
