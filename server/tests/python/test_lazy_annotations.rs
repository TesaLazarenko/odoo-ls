//! Lazy annotations: `from __future__ import annotations` (PEP 563), and Python 3.14+ (PEP 649/749).
//! An annotation that names a class declared below it in its module (`def f(x) -> Later` before `class Later`,
//! in a parameter, a return, a variable or an attribute) is evaluated at the end of the module. The fallback is in
//! the module, never in an enclosing class: a class field `date` below the method does not shadow the global
//! `date` of `-> date`. Fixtures: `lazy_annotations.py` and `lazy_annotations_no_future.py`.

use std::env;
use std::path::Path;

use odoo_ls_server::core::file_mgr::FileInfoKey;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::symbols::storage::SymbolTable;
use odoo_ls_server::core::symbols::symbol_keys::{SourceFileKey, SymbolKey};
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common;

struct Fixture {
    path: String,
    file_info: FileInfoKey,
    file_symbol: SourceFileKey,
    content: String,
}

fn load(session: &mut SessionInfo, name: &str) -> Fixture {
    let path = env::current_dir().unwrap().join("tests/data/python/expressions").join(name).sanitize();
    common::prepare_custom_entry_point(session, path.as_str());
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    Fixture { path, file_info, file_symbol, content }
}

fn hover_at(session: &mut SessionInfo, fixture: &Fixture, line: u32, character: u32) -> String {
    common::get_hover_markdown(session, fixture.file_symbol, fixture.file_info, line, character).unwrap_or_default()
}

fn line_of(fixture: &Fixture, probe: &str) -> (u32, String) {
    let lines: Vec<(usize, &str)> = fixture.content.lines().enumerate().filter(|(_, line)| line.trim() == probe).collect();
    assert_eq!(lines.len(), 1, "probe `{probe}` must be on exactly one line of {}", fixture.path);
    (lines[0].0 as u32, lines[0].1.to_string())
}

fn word_column(text: &str, word: &str) -> u32 {
    text.find(word).unwrap_or_else(|| panic!("no `{word}` in `{text}`")) as u32
}

/// Whether a hover line ends with `expected`: the type is exact, not a union or an alias.
fn hover_line_ends_with(shown: &str, expected: &str) -> bool {
    shown.lines().any(|line| {
        let line = line.trim_end();
        let line = line.strip_suffix("```").unwrap_or(line).trim_end();
        line.ends_with(expected)
    })
}

fn resolved_names_at(
    session: &mut SessionInfo,
    fixture: &Fixture,
    line: u32,
    character: u32,
) -> Vec<String> {
    let mut names: Vec<String> = common::get_resolved_symbols_at_position(session, fixture.file_symbol, fixture.file_info, line, character)
        .into_iter()
        .map(|symbol| session.st().name(symbol).to_string())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// With `from __future__ import annotations`, annotations that name `Later` (defined below) resolve in parameters
/// (positional, keyword-only, `*args`, `**kwargs`), returns, variable and attribute annotations (also quoted), and
/// a class method `-> date` keeps the module's `date` despite the class field `date` declared below it.
/// Every marked line expects exactly OLS01007, and no other line has a diagnostic.
pub fn test_lazy_annotations_resolve(mut session: SessionInfo) {
    let fixture = load(&mut session, "lazy_annotations.py");
    let diagnostics = common::get_diagnostics_for_path(&mut session, &fixture.path);
    let doc_diags = common::get_diagnostics_test_comments(&mut session, &fixture.path);
    common::verify_diagnostics_against_doc_exact(&diagnostics, &doc_diags);
}

/// The result of `holder.when()` is `datetime.date`, not the class field `Marker` assigned to `date` below the method.
pub fn test_class_field_below_does_not_shadow_module_annotation(mut session: SessionInfo) {
    let fixture = load(&mut session, "lazy_annotations.py");
    let (line, _) = line_of(&fixture, "when_value");
    let names: Vec<String> = common::get_resolved_symbols_at_position(&mut session, fixture.file_symbol, fixture.file_info, line, 1)
        .into_iter()
        .map(|symbol| session.st().name(symbol).to_string())
        .collect();
    assert_eq!(names, ["date"], "`-> date` in a method must resolve to the module's `date`");
    let shown = hover_at(&mut session, &fixture, line, 1);
    assert!(hover_line_ends_with(&shown, "when_value: date"), "hover of `when_value`: {shown}");
    assert!(!shown.contains("| None"), "hover of `when_value` must be the exact `date`: {shown}");
    assert!(!shown.contains("Marker"), "the class field `date` shadowed the module's `date`: {shown}");
}

/// A class field declared above a method does not shadow the module's type in a lazy annotation either.
pub fn test_class_field_above_does_not_shadow_module_annotation(mut session: SessionInfo) {
    let fixture = load(&mut session, "lazy_annotations.py");
    for (probe, expected_name, expected_type) in [
        ("when_above", "date", "when_above: date"),
        ("when_above_list", "list", "when_above_list: list[date]"),
    ] {
        let (line, _) = line_of(&fixture, probe);
        let names: Vec<String> = common::get_resolved_symbols_at_position(&mut session, fixture.file_symbol, fixture.file_info, line, 1)
            .into_iter()
            .map(|symbol| session.st().name(symbol).to_string())
            .collect();
        assert_eq!(names, [expected_name], "`-> {probe}` must resolve the module's `date`: {names:?}");
        let shown = hover_at(&mut session, &fixture, line, 1);
        assert!(hover_line_ends_with(&shown, expected_type), "hover of `{probe}`: {shown}");
        assert!(!shown.contains("| None"), "hover of `{probe}` must be exact: {shown}");
        assert!(!shown.contains("Marker"), "the class field `date` shadowed the module's `date` in `{probe}`: {shown}");
    }
}

/// Compound lazy annotations resolve their nested names (`list[Later]`, `Callable[..., Later]`, unions...) and keep
/// PEP 695 type parameters bound while resolving the later module class.
pub fn test_lazy_compound_annotations_and_type_params(mut session: SessionInfo) {
    let fixture = load(&mut session, "lazy_annotations.py");
    let cases: &[(&str, &str)] = &[
        ("list_result", "list_result: list[Later]"),
        ("dict_result", "dict_result: dict[str, Later]"),
        ("tuple_result", "tuple_result: tuple[int, Later]"),
        ("callable_result", "callable_result: Callable[..., Later]"),
        ("union_result", "union_result: (list[Later] | None)"),
        ("annotated_result", "annotated_result: Later"),
        ("typing_list_result", "typing_list_result: list[Later]"),
    ];
    let mut failures = vec![];
    for (probe, expected) in cases {
        let (line, _) = line_of(&fixture, probe);
        let shown = hover_at(&mut session, &fixture, line, 1);
        if !hover_line_ends_with(&shown, expected) {
            failures.push(format!("`{probe}` should show `{expected}`: {shown}"));
        }
    }
    let (pair_line, _) = line_of(&fixture, "pair = x[0]");
    let pair_hover = hover_at(&mut session, &fixture, pair_line, 4);
    if !hover_line_ends_with(&pair_hover, "pair: tuple[T, Later]") {
        failures.push(format!("`pair` should keep the type parameter `T` and resolve `Later`: {pair_hover}"));
    }
    let (def_line, _) = line_of(&fixture, "def f_type_param[T](x: list[tuple[T, Later]]) -> tuple[T, Later]:");
    let definition_hover = hover_at(&mut session, &fixture, def_line, 5);
    if !definition_hover.contains("x: list[tuple[T, Later]]") || !hover_line_ends_with(&definition_hover, "-> tuple[T, Later]") {
        failures.push(format!("`f_type_param` signature: {definition_hover}"));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A class-body annotation resolves names in its own class namespace before the module namespace: the class field
/// `Alias = int` wins over the module `Alias = str`, while a method's `-> Alias` never sees the class fields.
pub fn test_class_body_annotation_sees_class_namespace(mut session: SessionInfo) {
    let fixture = load(&mut session, "lazy_annotations.py");

    let (alias_line, alias_text) = line_of(&fixture, "value: Alias");
    let alias_value_hover = hover_at(&mut session, &fixture, alias_line, word_column(&alias_text, "value"));
    assert!(
        hover_line_ends_with(&alias_value_hover, "value: int"),
        "class body `value: Alias` must resolve the class field `Alias = int`: {alias_value_hover}"
    );
    assert!(
        !alias_value_hover.contains("value: str") && !alias_value_hover.contains("| None") && !alias_value_hover.contains("Alias"),
        "the module `Alias = str` leaked into the class body annotation: {alias_value_hover}"
    );
    let (inner_line, inner_text) = line_of(&fixture, "value: Inner");
    let inner_hover = hover_at(&mut session, &fixture, inner_line, word_column(&inner_text, "value"));
    assert!(
        hover_line_ends_with(&inner_hover, "value: Inner") && !inner_hover.contains("Any"),
        "class body annotation must resolve the class declared below it in the same class: {inner_hover}"
    );
    let (method_line, method_text) = line_of(&fixture, "def module_alias_method(self) -> Alias:");
    let method_hover = hover_at(
        &mut session,
        &fixture,
        method_line,
        word_column(&method_text, "module_alias_method"),
    );
    assert!(
        hover_line_ends_with(&method_hover, "-> Alias"),
        "the method annotation keeps its alias name: {method_hover}"
    );
    assert!(
        !method_hover.contains("-> int"),
        "the class field `Alias = int` shadowed the module annotation of a method: {method_hover}"
    );
    // the call result proves the method annotation resolved the module `Alias = str`, not the class field `int`
    let (value_line, value_text) = line_of(&fixture, "module_alias_value = ClassOwnAlias().module_alias_method()");
    let value_hover = hover_at(&mut session, &fixture, value_line, word_column(&value_text, "module_alias_value"));
    assert!(
        hover_line_ends_with(&value_hover, "module_alias_value: str"),
        "a method annotation must see the module `Alias = str`, not the class field `Alias = int`: {value_hover}"
    );
}

/// A PEP 695 type parameter has precedence over a module name of the same name (`T = str`) and over a local
/// assignment in the annotated function's body (`T = int`): the signature and the body parameter keep the type
/// parameter `T`.
pub fn test_type_param_precedence_over_local_and_module_names(mut session: SessionInfo) {
    let fixture = load(&mut session, "lazy_annotations.py");
    let (def_line, def_text) = line_of(&fixture, "def f_type_param_precedence[T](x: T) -> T:");
    let definition_hover = hover_at(
        &mut session,
        &fixture,
        def_line,
        word_column(&def_text, "f_type_param_precedence"),
    );
    assert!(
        definition_hover.lines().any(|line| line.contains("x: T)")) && hover_line_ends_with(&definition_hover, "-> T"),
        "the signature must keep the PEP 695 type parameter `T`: {definition_hover}"
    );
    for wrong in ["x: str", "x: int", "-> str", "-> int"] {
        assert!(
            !definition_hover.contains(wrong),
            "the module `T = str` or the body local `T = int` replaced the type parameter ({wrong}): {definition_hover}"
        );
    }
    let (return_line, return_text) = line_of(&fixture, "return x");
    let x_hover = hover_at(&mut session, &fixture, return_line, word_column(&return_text, "x"));
    assert!(
        hover_line_ends_with(&x_hover, "x: T") && !x_hover.contains("str") && !x_hover.contains("int"),
        "the parameter `x` in the body keeps the type parameter `T`: {x_hover}"
    );
}

fn bound_names(session: &mut SessionInfo, fixture: &Fixture, class_name: &str) -> Vec<String> {
    let classes = session.st().get_symbol(fixture.file_symbol.into(), (&[], &[class_name]), u32::MAX);
    assert_eq!(classes.len(), 1, "class `{class_name}` must be a single symbol");
    let type_params = session.st().get_symbol(classes[0], (&[], &["T"]), u32::MAX);
    let variable = type_params
        .iter()
        .find_map(|symbol| match symbol {
            SymbolKey::Variable(variable) => Some(*variable),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the PEP 695 type parameter `T` of `{class_name}`"));
    let bound = session.st()[variable].type_var_bound.clone();
    let mut names = vec![];
    for pointer in bound.iter() {
        for resolved in SymbolTable::follow_ref(pointer, session, None, false, false, None, None) {
            if let Some(symbol) = resolved.upgrade_weak(session.st()) {
                names.push(session.st().name(symbol).to_string());
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

/// PEP 695 bounds and `type` alias values are lazy even without `from __future__ import annotations` (and before
/// Python 3.14): a bound or alias naming `Later` declared below resolves the module class, not a class field
/// `Later = int`.
pub fn test_pep695_bounds_and_type_aliases_are_lazy(mut session: SessionInfo) {
    session.sync_odoo.python_version = vec![3, 13, 0];
    let fixture = load(&mut session, "lazy_annotations_pep695.py");
    let diagnostics = common::get_diagnostics_for_path(&mut session, &fixture.path);
    let doc_diags = common::get_diagnostics_test_comments(&mut session, &fixture.path);
    common::verify_diagnostics_against_doc_exact(&diagnostics, &doc_diags);

    let (alias_line, alias_text) = line_of(&fixture, "type Alias = Later");
    let later_column = word_column(&alias_text, "Later");
    let names = resolved_names_at(&mut session, &fixture, alias_line, later_column);
    assert_eq!(names, ["Later"], "`type Alias = Later` must resolve the module class `Later`, not the class field `int`");
    let shown = hover_at(&mut session, &fixture, alias_line, later_column);
    assert!(
        hover_line_ends_with(&shown, "Later") && shown.contains("(class)") && !shown.contains("int"),
        "hover of `Later` in a type alias: {shown}"
    );

    for class_name in ["BoundOwner", "C"] {
        let names = bound_names(&mut session, &fixture, class_name);
        assert_eq!(
            names, ["Later"],
            "the PEP 695 bound of `{class_name}` must resolve the module class `Later`, not a class field"
        );
    }
}

/// Mutually recursive lazy annotations (`class A: b: B` / `class B: a: A`) and type aliases (`type X = Y` /
/// `type Y = X`) terminate and still point at their counterparts.
pub fn test_lazy_cycles_do_not_hang(mut session: SessionInfo) {
    let fixture = load(&mut session, "lazy_annotations.py");
    for (probe, expected, opposite) in [
        ("b: MutualB", "b: MutualB", "class MutualB:"),
        ("a: MutualA", "a: MutualA", "class MutualA:"),
    ] {
        let (line, text) = line_of(&fixture, probe);
        let name = probe.split(':').next().unwrap().trim();
        let shown = hover_at(&mut session, &fixture, line, word_column(&text, name));
        assert!(hover_line_ends_with(&shown, expected), "hover of `{probe}` in a mutual class annotation: {shown}");
        let (opposite_line, _) = line_of(&fixture, opposite);
        let annotation_name = probe.split(':').nth(1).unwrap().trim();
        let annotation_column = word_column(&text, annotation_name);
        let annotation_locations = common::get_definition_locs(&mut session, fixture.file_symbol, fixture.file_info, line, annotation_column);
        assert!(
            !annotation_locations.is_empty()
                && annotation_locations.iter().all(|location| location.target_selection_range.start.line == opposite_line),
            "annotation `{annotation_name}` of `{probe}` must resolve `{opposite}`: {annotation_locations:?}"
        );
    }
    for (probe, target_word, target_probe) in [
        ("type CycleX = CycleY", "CycleY", "type CycleY = CycleX"),
        ("type CycleY = CycleX", "CycleX", "type CycleX = CycleY"),
    ] {
        let (line, text) = line_of(&fixture, probe);
        let (target_line, _) = line_of(&fixture, target_probe);
        let character = word_column(&text, target_word);
        let shown = hover_at(&mut session, &fixture, line, character);
        assert!(
            shown.contains(target_word) && !shown.contains("Any"),
            "hover of `{target_word}` in `{probe}` must name the alias: {shown}"
        );
        let locations = common::get_definition_locs(&mut session, fixture.file_symbol, fixture.file_info, line, character);
        assert!(
            !locations.is_empty() && locations.iter().all(|location| location.target_selection_range.start.line == target_line),
            "definition of `{target_word}` in `{probe}` must be `{target_probe}`: {locations:?}"
        );
    }
}

/// Python 3.14 (PEP 649/749) evaluates annotations lazily even without `from __future__ import annotations`: the
/// closure local `Alias = int` is visible to the nested function's parameter and return annotations, the module
/// `Alias = str` below does not replace the closure local, and a class declared after the nested function in the
/// enclosing function is visible to its annotation.
pub fn test_pep649_closure_annotations_on_python_314(mut session: SessionInfo) {
    session.sync_odoo.python_version = vec![3, 14, 0];
    let fixture = load(&mut session, "lazy_annotations_py314.py");
    let diagnostics = common::get_diagnostics_for_path(&mut session, &fixture.path);
    let doc_diags = common::get_diagnostics_test_comments(&mut session, &fixture.path);
    common::verify_diagnostics_against_doc_exact(&diagnostics, &doc_diags);

    let (def_line, def_text) = line_of(&fixture, "def f(x: Alias) -> Alias:");
    let definition_hover = hover_at(&mut session, &fixture, def_line, (def_text.find("def ").unwrap() + 4) as u32);
    assert!(
        definition_hover.contains("x: Alias") && hover_line_ends_with(&definition_hover, "-> Alias"),
        "the closure annotation keeps its alias name in the signature: {definition_hover}"
    );
    assert!(
        !definition_hover.contains("str"),
        "the closure alias resolved the module `Alias = str`: {definition_hover}"
    );
    let return_line = def_line + 1;
    let return_text = fixture.content.lines().nth(return_line as usize).expect("the return line");
    assert_eq!(return_text.trim(), "return x", "the line after `def f` of lazy_annotations_py314.py");
    let x_hover = hover_at(&mut session, &fixture, return_line, word_column(return_text, "x"));
    assert!(hover_line_ends_with(&x_hover, "x: int"), "the parameter typed through the closure alias: {x_hover}");
    let (result_line, result_text) = line_of(&fixture, "result = outer()(1)");
    let result_hover = hover_at(&mut session, &fixture, result_line, word_column(&result_text, "result"));
    assert!(
        hover_line_ends_with(&result_hover, "result: int"),
        "the return annotation typed through the closure alias: {result_hover}"
    );
    let (forward_line, forward_text) = line_of(&fixture, "forward_result = outer_forward()(None)");
    let forward_hover = hover_at(&mut session, &fixture, forward_line, word_column(&forward_text, "forward_result"));
    assert!(
        hover_line_ends_with(&forward_hover, "forward_result: ForwardAlias"),
        "PEP 649 annotations see the enclosing closure's later class: {forward_hover}"
    );
    let (forward_def_line, forward_def_text) = line_of(&fixture, "def f(x: ForwardAlias) -> ForwardAlias:");
    let annotation_column = word_column(&forward_def_text, "ForwardAlias");
    let locations = common::get_definition_locs(&mut session, fixture.file_symbol, fixture.file_info, forward_def_line, annotation_column);
    let class_line = line_of(&fixture, "class ForwardAlias:").0;
    assert!(
        !locations.is_empty() && locations.iter().all(|location| location.target_selection_range.start.line == class_line),
        "a PEP 649 nested annotation resolves the later class of the enclosing function: {locations:?}"
    );
}

/// Without the future import on Python 3.13, `-> Later` before `class Later` is evaluated at the function and
/// remains unknown; it does not name the class declared below.
pub fn test_without_future_import_annotation_is_not_lazy(mut session: SessionInfo) {
    session.sync_odoo.python_version = vec![3, 13, 0];
    let fixture = load(&mut session, "lazy_annotations_no_future.py");
    let diagnostics = common::get_diagnostics_for_path(&mut session, &fixture.path);
    assert!(
        diagnostics.is_empty(),
        "without the future import on Python 3.13, `-> Later` is unknown and the fixture has no diagnostic: {diagnostics:?}"
    );
    let (call_line, call_text) = line_of(&fixture, "later_result.need()  # OLS01007");
    let codes: Vec<String> = common::diag_on_line(&diagnostics, call_line)
        .into_iter()
        .filter_map(|diag| match &diag.code {
            Some(lsp_types::NumberOrString::String(code)) => Some(code.clone()),
            _ => None,
        })
        .collect();
    assert!(codes.is_empty(), "without the future import on Python 3.13, `-> Later` is unknown: {codes:?}");
    let shown = common::get_hover_markdown(&mut session, fixture.file_symbol, fixture.file_info, call_line, word_column(&call_text, "later_result"));
    let shown = shown.expect("hover of later_result must exist");
    assert!(!shown.trim().is_empty(), "hover of later_result must not be empty");
    assert!(!shown.contains("Later"), "`later_result` must not be typed `Later` on Python 3.13 without future: {shown}");
}

/// On Python 3.14+ annotations stay lazy without `from __future__ import annotations`: `-> Later` before
/// `class Later` resolves the class declared below.
pub fn test_without_future_import_annotation_is_lazy_on_python_314(mut session: SessionInfo) {
    session.sync_odoo.python_version = vec![3, 14, 0];
    let fixture = load(&mut session, "lazy_annotations_no_future.py");
    let diagnostics = common::get_diagnostics_for_path(&mut session, &fixture.path);
    let doc_diags = common::get_diagnostics_test_comments(&mut session, &fixture.path);
    common::verify_diagnostics_against_doc_exact(&diagnostics, &doc_diags);
    let (call_line, call_text) = line_of(&fixture, "later_result.need()  # OLS01007");
    let codes: Vec<String> = common::diag_on_line(&diagnostics, call_line)
        .into_iter()
        .filter_map(|diag| match &diag.code {
            Some(lsp_types::NumberOrString::String(code)) => Some(code.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(codes, ["OLS01007"], "on Python 3.14+ annotations are lazy without the future import: {codes:?}");
    let shown = hover_at(&mut session, &fixture, call_line, word_column(&call_text, "later_result"));
    assert!(hover_line_ends_with(&shown, "later_result: Later"), "`later_result` must be typed `Later` on Python 3.14+: {shown}");
}

/// Python 3.14 PEP 649 annotations of a class and its methods see the class namespace (the class field
/// `Alias = int`), while annotations of a nested function inside a method do not see that class namespace: they
/// resolve the module's `Alias = str`/`Kind = str`. A class-body annotation sees a class declared below it.
pub fn test_pep649_method_and_nested_annotations_see_class_namespace(mut session: SessionInfo) {
    session.sync_odoo.python_version = vec![3, 14, 0];
    let fixture = load(&mut session, "lazy_annotations_py314_semantics.py");
    let diagnostics = common::get_diagnostics_for_path(&mut session, &fixture.path);
    let doc_diags = common::get_diagnostics_test_comments(&mut session, &fixture.path);
    common::verify_diagnostics_against_doc_exact(&diagnostics, &doc_diags);

    let (field_line, field_text) = line_of(&fixture, "field: Alias");
    let field_hover = hover_at(&mut session, &fixture, field_line, word_column(&field_text, "field"));
    assert!(hover_line_ends_with(&field_hover, "field: int"), "class body annotation sees the class `Alias = int`: {field_hover}");

    let (result_line, result_text) = line_of(&fixture, "method_result = MethodScope().method(1)");
    let result_hover = hover_at(&mut session, &fixture, result_line, word_column(&result_text, "method_result"));
    assert!(
        hover_line_ends_with(&result_hover, "method_result: int"),
        "a PEP 649 method return annotation sees the enclosing class namespace `Alias = int`: {result_hover}"
    );
    let (generic_line, generic_text) = line_of(&fixture, "generic_result = MethodScope().eager_generic(1)");
    let generic_hover = hover_at(&mut session, &fixture, generic_line, word_column(&generic_text, "generic_result"));
    assert!(
        hover_line_ends_with(&generic_hover, "generic_result: bool"),
        "an eager PEP 695 method annotation sees the enclosing class namespace `Kind = bool`: {generic_hover}"
    );

    let class_alias_line = line_of(&fixture, "Alias = int").0;
    let module_alias_line = line_of(&fixture, "Alias = str").0;
    let class_kind_line = line_of(&fixture, "Kind = bool").0;
    let module_kind_line = line_of(&fixture, "Kind = str").0;
    for (probe, annotation, expected_line) in [
        ("def method(self, value: Alias) -> Alias:", "Alias", class_alias_line),
        ("def inner(value: Alias) -> Alias:", "Alias", module_alias_line),
        ("def eager_generic[Q](self, value: Kind) -> Kind:", "Kind", class_kind_line),
        ("def inner[Q](value: Kind) -> Kind:", "Kind", module_kind_line),
    ] {
        let (line, text) = line_of(&fixture, probe);
        let column = word_column(&text, annotation);
        let locations = common::get_definition_locs(&mut session, fixture.file_symbol, fixture.file_info, line, column);
        assert!(
            !locations.is_empty() && locations.iter().all(|location| location.target_selection_range.start.line == expected_line),
            "annotation `{annotation}` in `{probe}` resolves the wrong line (expected {expected_line}): {locations:?}"
        );
    }
    // the return annotation of the method is the second `Alias` on its line
    let (method_line, method_text) = line_of(&fixture, "def method(self, value: Alias) -> Alias:");
    let return_column = method_text.rfind("Alias").unwrap() as u32;
    let locations = common::get_definition_locs(&mut session, fixture.file_symbol, fixture.file_info, method_line, return_column);
    assert!(
        !locations.is_empty() && locations.iter().all(|location| location.target_selection_range.start.line == class_alias_line),
        "the method return annotation resolves the class `Alias = int`: {locations:?}"
    );
    let (reference_line, reference_text) = line_of(&fixture, "reference: Below");
    let reference_column = word_column(&reference_text, "Below");
    let locations = common::get_definition_locs(&mut session, fixture.file_symbol, fixture.file_info, reference_line, reference_column);
    let below_line = line_of(&fixture, "class Below:").0;
    assert!(
        !locations.is_empty() && locations.iter().all(|location| location.target_selection_range.start.line == below_line),
        "a class-body annotation resolves the class declared below it: {locations:?}"
    );
}

/// PEP 695 bounds and `type` aliases are always lazy: they see closure locals in a function, and the enclosing
/// class namespace in a class, while a class's own type parameters' bounds hide the body of that class.
pub fn test_pep695_closure_and_class_scope_bounds(mut session: SessionInfo) {
    session.sync_odoo.python_version = vec![3, 13, 0];
    let fixture = load(&mut session, "lazy_annotations_pep695_scopes.py");
    let cases: &[(&str, &str, &[&str])] = &[
        ("class Inner[T: Bound]:", "Bound", &["OuterBound"]),
        ("type Local[T: Bound] = list[T]", "Bound", &["OuterBound"]),
        ("class Generic[T: LocalBound]:", "LocalBound", &["ClosureBound"]),
        ("type Alias[T: LocalBound] = list[T]", "LocalBound", &["ClosureBound"]),
    ];
    let mut failures = vec![];
    for (probe, annotation, expected) in cases {
        let (line, text) = line_of(&fixture, probe);
        let names = resolved_names_at(&mut session, &fixture, line, word_column(&text, annotation));
        if names != *expected {
            failures.push(format!("`{annotation}` in `{probe}` resolved {names:?}, expected {expected:?}"));
        }
    }
    let (local_line, local_text) = line_of(&fixture, "class Generic[T: LocalBound]:");
    let locations = common::get_definition_locs(
        &mut session,
        fixture.file_symbol,
        fixture.file_info,
        local_line,
        word_column(&local_text, "LocalBound"),
    );
    let closure_line = line_of(&fixture, "LocalBound = ClosureBound").0;
    if locations.is_empty()
        || !locations.iter().all(|location| location.target_selection_range.start.line == closure_line)
    {
        failures.push(format!("the closure bound definition line should be {closure_line}: {locations:?}"));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// An eager runtime annotation of a PEP 695 function (`class Eager: Kind = int; def run[Q](value: Kind)`) is
/// evaluated in the immediately enclosing class body and sees its `Kind`; a nested function annotation inside a
/// method does not see that class namespace and resolves the module's `Kind`.
pub fn test_eager_generic_annotations_see_enclosing_class_only(mut session: SessionInfo) {
    session.sync_odoo.python_version = vec![3, 13, 0];
    let fixture = load(&mut session, "eager_annotations_class.py");
    let diagnostics = common::get_diagnostics_for_path(&mut session, &fixture.path);
    let doc_diags = common::get_diagnostics_test_comments(&mut session, &fixture.path);
    common::verify_diagnostics_against_doc_exact(&diagnostics, &doc_diags);
    let class_line = line_of(&fixture, "Kind = int").0;
    let module_line = line_of(&fixture, "Kind = str").0;
    for (probe, expected_line) in [
        ("def run[Q](self, value: Kind) -> Kind:", class_line),
        ("def nested[Q](value: Kind) -> Kind:", module_line),
    ] {
        let (line, text) = line_of(&fixture, probe);
        for match_index in text.match_indices("Kind") {
            let column = match_index.0 as u32;
            let locations = common::get_definition_locs(&mut session, fixture.file_symbol, fixture.file_info, line, column);
            assert!(
                !locations.is_empty() && locations.iter().all(|location| location.target_selection_range.start.line == expected_line),
                "`Kind` at column {column} of `{probe}` resolves the wrong line (expected {expected_line}): {locations:?}"
            );
        }
    }
}

/// Editing a file to remove `from __future__ import annotations` clears its lazy flag: `-> Later` before the class
/// is unknown again after the rebuild.
#[test]
pub fn test_removing_future_import_resets_the_flag() {
    use assert_fs::prelude::*;
    use odoo_ls_server::core::build_scheduler::BuildScheduler;
    use odoo_ls_server::core::file_mgr::FileMgr;
    use odoo_ls_server::core::odoo::Odoo;

    let (mut odoo, config) = common::setup_server(false);
    let mut session = common::create_init_session(&mut odoo, config);
    let temp = assert_fs::TempDir::new().unwrap();
    let file = temp.child("lazy_reset.py");
    let body = "def f(x) -> Later:\n    ...\n\nclass Later:\n    def need(self, a): ...\n\nf(None).need()\n";
    let with_future = format!("from __future__ import annotations\n\n{body}");
    let call_line_of = |text: &str| {
        text.lines()
            .position(|line| line.trim() == "f(None).need()")
            .expect("the call line") as u32
    };
    let lazy_call_line = call_line_of(&with_future);
    let changed_call_line = call_line_of(body);
    file.write_str(&with_future).unwrap();
    let path = file.path().sanitize();
    let uri = FileMgr::pathname2uri(&path);
    Odoo::handle_did_open(&mut session, lsp_types::DidOpenTextDocumentParams {
        text_document: lsp_types::TextDocumentItem {
            uri: uri.clone(),
            language_id: "python".to_string(),
            version: 1,
            text: with_future,
        },
    });
    BuildScheduler::process_rebuilds(&mut session, false);
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).unwrap();
    assert!(session.st().future_annotations(file_symbol), "the future import must set the flag");
    let has_arity_error = |session: &mut SessionInfo, line: u32| {
        let file_info = session.file_mgr().get_file_info(&path).unwrap();
        let (_, diagnostics, _) = odoo_ls_server::core::file_mgr::FileInfo::lsp_diagnostics(session, file_info)
            .expect("diagnostics");
        common::diag_on_line(&diagnostics, line)
            .into_iter()
            .any(|diag| matches!(&diag.code, Some(lsp_types::NumberOrString::String(code)) if code == "OLS01007"))
    };
    assert!(has_arity_error(&mut session, lazy_call_line), "with lazy annotations `f(None)` returns `Later`");
    Odoo::handle_did_change(&mut session, lsp_types::DidChangeTextDocumentParams {
        text_document: lsp_types::VersionedTextDocumentIdentifier { uri, version: 2 },
        content_changes: vec![lsp_types::TextDocumentContentChangeEvent { range: None, range_length: None, text: body.to_string() }],
    });
    BuildScheduler::process_rebuilds(&mut session, false);
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).unwrap();
    assert!(!session.st().future_annotations(file_symbol), "removing the future import must reset the flag");
    let version = &session.sync_odoo.python_version;
    let python_lazy = version.first().copied().unwrap_or(0) > 3
        || (version.first() == Some(&3) && version.get(1).copied().unwrap_or(0) >= 14);
    if python_lazy {
        assert!(
            has_arity_error(&mut session, changed_call_line),
            "on Python 3.14+ annotations stay lazy without the future import, so `-> Later` still resolves"
        );
    } else {
        assert!(
            !has_arity_error(&mut session, changed_call_line),
            "without the future import `-> Later` before the class is unknown"
        );
    }
}
