use std::env;

use lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString};
use odoo_ls_server::{threads::SessionInfo, utils::PathSanitizer};

use crate::common::*;

fn assert_ols01012_is_warning(diagnostics: &[Diagnostic]) {
    for diagnostic in diagnostics {
        if matches!(&diagnostic.code, Some(NumberOrString::String(code)) if code == "OLS01012") {
            assert_eq!(
                diagnostic.severity,
                Some(DiagnosticSeverity::WARNING),
                "OLS01012 must be a warning: {diagnostic:?}"
            );
        }
    }
}

fn diagnostics_with_code(diagnostics: &[Diagnostic], code: &str) -> usize {
    diagnostics
        .iter()
        .filter(|diagnostic| matches!(&diagnostic.code, Some(NumberOrString::String(found)) if found == code))
        .count()
}

fn verify_fixture_path(session: &mut SessionInfo, path: &str) -> Vec<Diagnostic> {
    prepare_custom_entry_point(session, path);
    let diagnostics = get_diagnostics_for_path(session, path);
    let doc_diags = get_diagnostics_test_comments(session, path);
    verify_diagnostics_against_doc_exact(&diagnostics, &doc_diags);
    let expected = doc_diags
        .iter()
        .flat_map(|(_, codes)| codes.iter())
        .filter(|code| code.as_str() == "OLS01012")
        .count();
    assert_eq!(
        diagnostics_with_code(&diagnostics, "OLS01012"),
        expected,
        "the number of OLS01012 diagnostics must match the fixture comments for {path}: {diagnostics:?}"
    );
    assert_ols01012_is_warning(&diagnostics);
    diagnostics
}

fn verify_fixture(session: &mut SessionInfo, name: &str) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics").join(name).sanitize();
    verify_fixture_path(session, &path);
}

fn assert_ols01012_at(diagnostics: &[Diagnostic], path: &str, line_text: &str, expected_name: &str) {
    let content = std::fs::read_to_string(path).expect("fixture content");
    let lines: Vec<&str> = content.lines().collect();
    let matching: Vec<usize> = lines.iter().enumerate().filter(|(_, line)| line.trim() == line_text).map(|(index, _)| index).collect();
    assert_eq!(matching.len(), 1, "probe `{line_text}` must be on exactly one line of {path}");
    let line = matching[0];
    let column = lines[line].find(expected_name).expect("the reported name on the line") as u32;
    let diagnostic = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.range.start.line == line as u32)
        .unwrap_or_else(|| panic!("no diagnostic on line {} of {path}: {diagnostics:?}", line + 1));
    assert_eq!(
        &diagnostic.code,
        &Some(NumberOrString::String(String::from("OLS01012"))),
        "diagnostic code on `{line_text}`"
    );
    assert_eq!(diagnostic.range.start.character, column, "OLS01012 must point at `{expected_name}`: {diagnostic:?}");
    assert_eq!(diagnostic.range.end.character, column + expected_name.len() as u32, "OLS01012 range: {diagnostic:?}");
}

/// OLS01012: a name used at run time that is defined only under `if TYPE_CHECKING:`. Annotations, lazy contexts
/// (PEP 695 bounds, `type` aliases), `cast("Item", x)`, code inside `if TYPE_CHECKING:` and names the runtime
/// defines in an `else` branch are not reported. Runtime type arguments of subscripts (`Optional[Item]`,
/// `Annotated[Item, "meta"]`, ...) and class bases (`class C(list[Item])`) are evaluated at run time, as is the
/// target of an augmented assignment (`Item += 1`): each reports OLS01012 once.
pub fn test_ols01012_type_checking_only(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/runtime_type_checking.py").sanitize();
    let diagnostics = verify_fixture_path(&mut session, &path);
    assert_ols01012_at(&diagnostics, &path, "a = Item()  # OLS01012", "Item");
    assert_ols01012_at(&diagnostics, &path, "Item += 1  # OLS01012", "Item");
}

/// OLS01012 with aliases of `typing`/`TYPE_CHECKING`, runtime statement positions (defaults, decorators, bases,
/// keywords, `for` iterables, match patterns, exception causes), class/method scopes, closure/local `TYPE_CHECKING`
/// bindings, `global`/`nonlocal` and annotation-only declarations.
pub fn test_ols01012_scopes(mut session: SessionInfo) {
    verify_fixture(&mut session, "runtime_type_checking_scopes.py");
}

/// `TYPE_CHECKING = True` is a runtime variable, not `typing.TYPE_CHECKING`: its branch is not TYPE_CHECKING-only.
pub fn test_ols01012_shadowed_type_checking(mut session: SessionInfo) {
    verify_fixture(&mut session, "runtime_type_checking_shadow.py");
}

/// Mapping keys, match class/guard/mapping/sequence patterns, `raise ... from ...`, closure locals, nested class
/// shadowing, lambda walrus local bindings, local walrus/`del` bindings and annotation-only declarations.
pub fn test_ols01012_runtime_positions_and_scopes(mut session: SessionInfo) {
    verify_fixture(&mut session, "runtime_type_checking_more.py");
}

/// `try: from typing import TYPE_CHECKING except ImportError: TYPE_CHECKING = False` keeps the normal branch a
/// typing-only condition; `if not TYPE_CHECKING: ... elif True:` puts the `elif` body in the typing-only branch.
pub fn test_ols01012_try_import_fallback(mut session: SessionInfo) {
    verify_fixture(&mut session, "runtime_type_checking_fallback.py");
}

/// `TYPE_CHECKING` imported from another module is the typing constant only when that module re-exports it:
/// a compatibility module's re-export (also through `import *`) and an aliased re-export keep the type-checking-only
/// branch, while a module that shadows `TYPE_CHECKING` makes the branch an ordinary runtime branch.
pub fn test_ols01012_typing_imports(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/typing_compat/main.py").sanitize();
    verify_fixture_path(&mut session, &path);
}

/// `from __future__ import annotations` makes annotations and `type` aliases lazy, but runtime positions still
/// report OLS01012 when they use a TYPE_CHECKING-only name.
pub fn test_ols01012_future_annotations(mut session: SessionInfo) {
    verify_fixture(&mut session, "runtime_type_checking_future.py");
}

fn has_ols01012_at(diagnostics: &[Diagnostic], line: u32) -> bool {
    diagnostics.iter().any(|diagnostic| {
        diagnostic.range.start.line == line
            && matches!(&diagnostic.code, Some(NumberOrString::String(code)) if code == "OLS01012")
    })
}

fn check_typing_import_edit_invalidation(
    main_file: &str,
    source_file: &str,
    main: &str,
    source: &str,
    use_line: u32,
    label: &str,
) {
    use std::fs;
    use lsp_types::{DidChangeTextDocumentParams, TextDocumentContentChangeEvent, VersionedTextDocumentIdentifier};
    use odoo_ls_server::core::file_mgr::FileMgr;
    use odoo_ls_server::core::odoo::Odoo;

    let temp = assert_fs::TempDir::new().unwrap();
    let dir = temp.path();
    for (file, content) in [(main_file, main), (source_file, source)] {
        fs::write(dir.join(file), content).unwrap();
    }
    let (mut odoo, config) = setup_server(false);
    let mut session = create_init_session(&mut odoo, config);
    let path = dir.join(main_file).sanitize();
    prepare_custom_entry_point(&mut session, &path);

    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    assert!(has_ols01012_at(&diagnostics, use_line), "{label}: initial re-export: {diagnostics:?}");

    let edit = |session: &mut SessionInfo, version: i32, text: &str| {
        let uri = FileMgr::pathname2uri(&dir.join(source_file).sanitize());
        Odoo::handle_did_change(session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri, version },
            content_changes: vec![TextDocumentContentChangeEvent {
                range: None,
                range_length: None,
                text: text.to_string(),
            }],
        });
    };
    edit(&mut session, 2, "TYPE_CHECKING = False\n");
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    assert!(!has_ols01012_at(&diagnostics, use_line), "{label}: shadowed re-export: {diagnostics:?}");

    edit(&mut session, 3, "from typing import TYPE_CHECKING\n");
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    assert!(has_ols01012_at(&diagnostics, use_line), "{label}: restored re-export: {diagnostics:?}");
}

/// A source module that did not bind `TYPE_CHECKING` yet and gains a re-export or a shadow later also rebuilds
/// the importer's ARCH: the dependency on the source exists even when the imported name was missing at first.
fn check_typing_import_source_edit(
    main_file: &str,
    source_file: &str,
    main: &str,
    initial_source: &str,
    edited_source: &str,
    initial_has: bool,
    edited_has: bool,
    use_line: u32,
    label: &str,
) {
    use std::fs;
    use lsp_types::{DidChangeTextDocumentParams, TextDocumentContentChangeEvent, VersionedTextDocumentIdentifier};
    use odoo_ls_server::core::file_mgr::FileMgr;
    use odoo_ls_server::core::odoo::Odoo;

    let temp = assert_fs::TempDir::new().unwrap();
    let dir = temp.path();
    fs::write(dir.join(main_file), main).unwrap();
    fs::write(dir.join(source_file), initial_source).unwrap();
    let (mut odoo, config) = setup_server(false);
    let mut session = create_init_session(&mut odoo, config);
    let path = dir.join(main_file).sanitize();
    prepare_custom_entry_point(&mut session, &path);

    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    assert_eq!(
        has_ols01012_at(&diagnostics, use_line),
        initial_has,
        "{label}: initial source: {diagnostics:?}"
    );
    let uri = FileMgr::pathname2uri(&dir.join(source_file).sanitize());
    Odoo::handle_did_change(&mut session, DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier { uri, version: 2 },
        content_changes: vec![TextDocumentContentChangeEvent {
            range: None,
            range_length: None,
            text: edited_source.to_string(),
        }],
    });
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    assert_eq!(
        has_ols01012_at(&diagnostics, use_line),
        edited_has,
        "{label}: edited source: {diagnostics:?}"
    );
}

/// Editing the source module that re-exports (or shadows) `TYPE_CHECKING` reclassifies the dependent files'
/// `if TYPE_CHECKING:` branches: a named import re-export and a star import re-export both rebuild their ARCH
/// through the source file, while no import was resolved or built from the static alias lookup itself.
#[test]
fn test_ols01012_typing_import_edit_invalidation() {
    let named_main = "from .source import TYPE_CHECKING as TC\n\n\nif TC:\n    class Item:\n        pass\n\n\ndef use():\n    return Item()\n";
    let named_use_line = named_main.lines().position(|line| line.trim() == "return Item()").unwrap() as u32;
    check_typing_import_edit_invalidation(
        "main.py",
        "source.py",
        named_main,
        "from typing import TYPE_CHECKING\n",
        named_use_line,
        "named re-export",
    );
    check_typing_import_source_edit(
        "main.py",
        "source.py",
        named_main,
        "X = 1\n",
        "from typing import TYPE_CHECKING\n",
        false,
        true,
        named_use_line,
        "named re-export",
    );
    let star_main = "from .star_source import *\n\n\nif TYPE_CHECKING:\n    class StarItem:\n        pass\n\n\ndef use_star():\n    return StarItem()\n";
    let star_use_line = star_main.lines().position(|line| line.trim() == "return StarItem()").unwrap() as u32;
    check_typing_import_edit_invalidation(
        "main.py",
        "star_source.py",
        star_main,
        "from typing import TYPE_CHECKING\n",
        star_use_line,
        "star re-export",
    );
    check_typing_import_source_edit(
        "main.py",
        "star_source.py",
        star_main,
        "X = 1\n",
        "TYPE_CHECKING = False\n",
        true,
        false,
        star_use_line,
        "star shadow",
    );
}
