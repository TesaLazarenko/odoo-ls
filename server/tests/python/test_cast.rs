//! `typing.cast(T, v)`: the value has the type T (a name or a string annotation), for typing, typing_extensions
//! and `typing.cast`. Fixture: `cast_types.py`.

use crate::common;

use odoo_ls_server::core::file_mgr::FileInfoKey;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::symbols::symbol_keys::SourceFileKey;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;
use std::env;
use std::path::Path;

struct Fixture {
    path: String,
    file_info: FileInfoKey,
    file_symbol: SourceFileKey,
    content: String,
}

fn load(session: &mut SessionInfo) -> Fixture {
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/cast_types.py").sanitize();
    common::prepare_custom_entry_point(session, path.as_str());
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).unwrap();
    Fixture { path: path.clone(), file_info, file_symbol, content: std::fs::read_to_string(&path).unwrap() }
}

fn probe_position(fixture: &Fixture, probe: &str) -> (u32, u32) {
    let lines: Vec<(usize, &str)> = fixture.content.lines().enumerate().filter(|(_, l)| l.trim() == probe).collect();
    assert_eq!(lines.len(), 1, "probe `{probe}` must be on exactly one line of cast_types.py");
    let (line, text) = lines[0];
    (line as u32, (text.len() - 1) as u32)
}

fn hover(session: &mut SessionInfo, fixture: &Fixture, probe: &str) -> String {
    let (line, character) = probe_position(fixture, probe);
    common::get_hover_markdown(session, fixture.file_symbol, fixture.file_info, line, character).unwrap_or_default()
}

/// Whether a hover line ends with the exact expected declaration and type, not a union or another type.
fn hover_line_ends_with(shown: &str, expected: &str) -> bool {
    shown.lines().any(|line| {
        let line = line.trim_end();
        let line = line.strip_suffix("```").unwrap_or(line).trim_end();
        line.ends_with(expected)
    })
}

pub fn test_cast_gives_the_type(mut session: SessionInfo) {
    let fixture = load(&mut session);
    let cases: &[(&str, &str)] = &[
        ("cast_item", "cast_item: Item"),
        ("cast_str", "cast_str: Item"),
        ("cast_typing", "cast_typing: Item"),
        ("cast_ext", "cast_ext: Item"),
        ("cast_union", "cast_union: (Item | None)"),
        ("cast_list", "cast_list: list[Item]"),
        ("cast_box", "cast_box: Box"),
        ("cast_unknown", "cast_unknown: Any"),
    ];
    let mut failures = vec![];
    for (probe, expected) in cases {
        let shown = hover(&mut session, &fixture, probe);
        if !hover_line_ends_with(&shown, expected) {
            failures.push(format!("`{probe}` should show `{expected}`: {shown}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Import aliases, module aliases, assignment/annotated aliases and their chains (also declared after a top-level
/// function) all give the cast type; keyword and mixed positional/keyword calls work; malformed shapes get the normal
/// argument diagnostics; dynamic spreads stay `Any` while a literal starred tuple and a `typ=` keyword give the type.
pub fn test_cast_aliases_keywords_and_diagnostics(mut session: SessionInfo) {
    let fixture = load(&mut session);
    let diagnostics = common::get_diagnostics_for_path(&mut session, &fixture.path);
    let doc_diags = common::get_diagnostics_test_comments(&mut session, &fixture.path);
    common::verify_diagnostics_against_doc_exact(&diagnostics, &doc_diags);

    let cases: &[(&str, &str)] = &[
        ("cast_kw", "cast_kw: Item"),
        ("cast_mixed", "cast_mixed: Item"),
        ("cast_typing_kw", "cast_typing_kw: Item"),
        ("cast_alias", "cast_alias: Item"),
        ("cast_t", "cast_t: Item"),
        ("cast_te", "cast_te: Item"),
        ("cast_assigned", "cast_assigned: Item"),
        ("cast_te_alias", "cast_te_alias: Item"),
        ("cast_alias_chain", "cast_alias_chain: Item"),
        ("cast_t_alias", "cast_t_alias: Item"),
        ("cast_ext_alias", "cast_ext_alias: Item"),
        ("cast_ext_import_alias", "cast_ext_import_alias: Item"),
        ("cast_ext_reexport", "cast_ext_reexport: Item"),
        ("cast_local_alias", "cast_local_alias: Item"),
        ("cast_annot_alias", "cast_annot_alias: Item"),
        ("late_alias_value", "late_alias_value: Item"),
        ("late_import_value", "late_import_value: Item"),
        ("cast_star", "cast_star: Any"),
        ("cast_star_kwargs", "cast_star_kwargs: Any"),
        ("cast_tuple_star", "cast_tuple_star: Item"),
        ("cast_star_typ", "cast_star_typ: Item"),
    ];
    let mut failures = vec![];
    for (probe, expected) in cases {
        let shown = hover(&mut session, &fixture, probe);
        if !hover_line_ends_with(&shown, expected) {
            failures.push(format!("`{probe}` should show `{expected}`: {shown}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `cast` re-exported by local modules (named imports, star imports, module aliases), `Self` and `"Self"` in
/// methods, and starred arguments: a literal list/tuple star and a leading empty star keep the cast result, while
/// the string argument of a re-exported cast is still an annotation for navigation.
pub fn test_cast_reexports_self_and_starred_forms(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/cast_compat/main.py").sanitize();
    common::prepare_custom_entry_point(&mut session, &path);
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).unwrap();
    let fixture = Fixture {
        path,
        file_info,
        file_symbol,
        content: std::fs::read_to_string(env::current_dir().unwrap().join("tests/data/python/cast_compat/main.py")).unwrap(),
    };
    let diagnostics = common::get_diagnostics_for_path(&mut session, &fixture.path);
    let doc_diags = common::get_diagnostics_test_comments(&mut session, &fixture.path);
    common::verify_diagnostics_against_doc_exact(&diagnostics, &doc_diags);

    let cases: &[(&str, &str)] = &[
        ("cast_self", "cast_self: Box"),
        ("cast_self_text", "cast_self_text: Box"),
        ("cast_typing_self", "cast_typing_self: Box"),
        ("cast_ext_self", "cast_ext_self: Box"),
        ("cast_compat_import", "cast_compat_import: Item"),
        ("cast_compat_ext", "cast_compat_ext: Item"),
        ("cast_compat_module", "cast_compat_module: Item"),
        ("cast_star", "cast_star: Item"),
        ("cast_star_explicit", "cast_star_explicit: Item"),
        ("cast_empty_tuple_star", "cast_empty_tuple_star: Item"),
        ("cast_empty_list_star", "cast_empty_list_star: Item"),
        ("cast_list_star", "cast_list_star: Item"),
        ("cast_star_typ_val", "cast_star_typ_val: Item"),
    ];
    let mut failures = vec![];
    for (probe, expected) in cases {
        let shown = hover(&mut session, &fixture, probe);
        if !hover_line_ends_with(&shown, expected) {
            failures.push(format!("`{probe}` should show `{expected}`: {shown}"));
        }
    }
    // The string type argument of the re-exported cast is an annotation context: its `Item` navigates to the class.
    let item_decl_line = fixture.content.lines().position(|line| line.trim() == "class Item:").unwrap() as u32;
    for (probe, annotation) in [
        ("cast_compat_import = compat_cast(\"Item\", x)", "\"Item\""),
        ("cast_star = cast(\"Item\", x)", "\"Item\""),
    ] {
        let (line, text) = fixture.content.lines().enumerate().find(|(_, l)| l.trim() == probe).unwrap();
        let column = text.find(annotation).unwrap() as u32 + 1;
        let locations = common::get_definition_locs(&mut session, fixture.file_symbol, fixture.file_info, line as u32, column);
        if locations.len() != 1 || locations[0].target_selection_range.start.line != item_decl_line {
            failures.push(format!("the re-exported cast type string `{annotation}` in `{probe}` should navigate to Item: {locations:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
