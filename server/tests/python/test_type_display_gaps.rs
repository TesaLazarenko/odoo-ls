//! The older type-display gaps of rc33 (docs/work/rc57-next/TASK.md, item C). Each test pins the text that hover
//! and inlay hints must show. Fixture: `type_display_gaps.py`.

use std::env;
use std::path::Path;

use lsp_types::{InlayHintLabel, InlayHintParams, Position, Range, TextDocumentIdentifier, WorkDoneProgressParams};
use odoo_ls_server::core::file_mgr::{FileInfoKey, FileMgr};
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::symbols::symbol_keys::SourceFileKey;
use odoo_ls_server::features::inlay_hints::InlayHintFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer as _;

use crate::common;

struct Fixture {
    path: String,
    file_info: FileInfoKey,
    file_symbol: SourceFileKey,
    content: String,
}

fn load(session: &mut SessionInfo) -> Fixture {
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/type_display_gaps.py").sanitize();
    common::prepare_custom_entry_point(session, path.as_str());
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    Fixture { path, file_info, file_symbol, content }
}

/// The hover line (`(variable) name: ...`) of the `occurrence`-th (0-based) occurrence of `word` in the first line
/// containing `line`.
fn hover_at(session: &mut SessionInfo, fixture: &Fixture, line: &str, word: &str, occurrence: usize) -> String {
    let (number, text) = fixture.content.lines().enumerate().find(|(_, l)| l.contains(line)).unwrap();
    let character = text.match_indices(word).nth(occurrence).unwrap().0 as u32 + 1;
    let markdown = common::get_hover_markdown(session, fixture.file_symbol, fixture.file_info, number as u32, character).unwrap_or_default();
    markdown.lines().map(str::trim).find(|l| l.starts_with('(')).unwrap_or_default().to_string()
}

fn check(cases: Vec<(String, String, String)>) {
    let failures: Vec<String> = cases.into_iter().filter(|(_, shown, expected)| shown != expected)
        .map(|(what, shown, expected)| format!("{what}: shows `{shown}`, expected `{expected}`")).collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// C1: `other: Self` is the class itself inside the body, not `_SpecialForm`.
pub fn test_gap_positional_self_parameter(mut session: SessionInfo) {
    let fixture = load(&mut session);
    check(vec![
        ("usage of `other` in the body".into(), hover_at(&mut session, &fixture, "return shown_other is other", "other", 1), "(parameter) other: Gaps".into()),
        ("`shown_other`".into(), hover_at(&mut session, &fixture, "shown_other = other", "shown_other", 0), "(variable) shown_other: Gaps".into()),
        // the keyword-only form (after `*`) follows the same rule
        ("usage of keyword-only `other` in the body".into(), hover_at(&mut session, &fixture, "return shown_kw_other is other", "other", 1), "(parameter) other: Gaps".into()),
        ("`shown_kw_other`".into(), hover_at(&mut session, &fixture, "shown_kw_other = other", "shown_kw_other", 0), "(variable) shown_kw_other: Gaps".into()),
    ]);
}

/// C2: `kind: type[Item]` is the class object, shown as `type[Item]`, not as the instance `Item`.
pub fn test_gap_type_of_class_parameter(mut session: SessionInfo) {
    let fixture = load(&mut session);
    check(vec![
        ("usage of `kind` in the body".into(), hover_at(&mut session, &fixture, "shown_kind = kind", "kind", 1), "(parameter) kind: type[Item]".into()),
        ("`shown_kind`".into(), hover_at(&mut session, &fixture, "shown_kind = kind", "shown_kind", 0), "(variable) shown_kind: type[Item]".into()),
    ]);
}

/// C3a: the result of an abstract method (only `raise NotImplementedError()`) is not `None`: the method never
/// returns None. Expected: `Any` (unknown).
pub fn test_gap_abstract_result(mut session: SessionInfo) {
    let fixture = load(&mut session);
    check(vec![
        ("`from_abstract`".into(), hover_at(&mut session, &fixture, "from_abstract = self.abstract()", "from_abstract", 0), "(variable) from_abstract: Any".into()),
    ]);
}

/// C3 guard: a function without `return` whose last statement is an `if` that raises may still return normally:
/// its result stays `None` (only a body that ends by `raise` becomes `Any`).
pub fn test_gap_body_ending_in_if_keeps_none(mut session: SessionInfo) {
    let fixture = load(&mut session);
    check(vec![
        ("`from_ends_in_if`".into(), hover_at(&mut session, &fixture, "from_ends_in_if = self.ends_in_if(condition)", "from_ends_in_if", 0), "(variable) from_ends_in_if: None".into()),
    ]);
}

/// C2 guard (GREEN): a class name in a base list is not a class object value: the hover text of the class
/// name (local and imported) must not become `type[...]`. Current behaviour, recorded on 1f9d69cc.
pub fn test_gap_class_name_hover_unchanged(mut session: SessionInfo) {
    let fixture = load(&mut session);
    check(vec![
        ("local class in a base list".into(), hover_at(&mut session, &fixture, "class Derived(", "Gaps", 0), "(class) Gaps".into()),
        ("imported class in a base list".into(), hover_at(&mut session, &fixture, "class Derived(", "OrderedDict", 0), "(import) OrderedDict: OrderedDict".into()),
        ("class definition".into(), hover_at(&mut session, &fixture, "class Item:", "Item", 0), "(class) Item".into()),
    ]);
}

/// C3b (GREEN GUARD, already fixed at 1f9d69cc): the result of a `-> Missing` function (annotation names nothing
/// known) is `Any`, not `None`.
pub fn test_gap_missing_annotation_result(mut session: SessionInfo) {
    let fixture = load(&mut session);
    check(vec![
        ("`from_missing`".into(), hover_at(&mut session, &fixture, "from_missing = missing_result()", "from_missing", 0), "(variable) from_missing: Any".into()),
    ]);
}

/// C4: `Callable[P, R]` keeps its ParamSpec.
pub fn test_gap_callable_param_spec(mut session: SessionInfo) {
    let fixture = load(&mut session);
    check(vec![
        ("`shown_function`".into(), hover_at(&mut session, &fixture, "shown_function = function", "shown_function", 0), "(variable) shown_function: Callable[P, R]".into()),
        ("def wraps".into(), hover_at(&mut session, &fixture, "def wraps(", "wraps", 0), "(method) def wraps(self, function: Callable[P, R]) -> Callable[P, R]".into()),
    ]);
}

/// C5: after `if before is None: return` the inlay hint of `after` has no `| None`.
pub fn test_gap_inlay_hint_after_none_narrowing(mut session: SessionInfo) {
    let fixture = load(&mut session);
    let lines = fixture.content.lines().count() as u32;
    let hints = InlayHintFeature::get(&mut session, InlayHintParams {
        text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(&fixture.path) },
        range: Range { start: Position { line: 0, character: 0 }, end: Position { line: lines, character: 0 } },
        work_done_progress_params: WorkDoneProgressParams::default(),
    }).expect("inlay hints");
    let labels_of = |name: &str| {
        let line = fixture.content.lines().position(|l| l.trim_start().starts_with(&format!("{name} = "))).unwrap() as u32;
        hints.iter().filter(|hint| hint.position.line == line).filter_map(|hint| match &hint.label {
            InlayHintLabel::String(label) => Some(label.clone()),
            _ => None,
        }).collect::<Vec<_>>()
    };
    let mut cases = vec![];
    // guard: the unnarrowed value shows its None
    cases.push(("hint of `before`".to_string(), labels_of("before").join("|"), ": Item | None".to_string()));
    cases.push(("hint of `after`".to_string(), labels_of("after").join("|"), ": Item".to_string()));
    cases.push(("hover of `after`".to_string(), hover_at(&mut session, &fixture, "after = before", "after", 0), "(variable) after: Item".to_string()));
    check(cases);
}
