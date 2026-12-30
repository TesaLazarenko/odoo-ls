use std::collections::HashMap;
use std::path::{Path, PathBuf};

use lsp_types::{NumberOrString, TextDocumentContentChangeEvent};
use odoo_ls_server::core::file_mgr::{FileInfo, FileMgr};
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use super::case_failures_in;
use crate::common::{create_init_session, diag_on_line, get_diagnostics_for_path, setup_server};

/// The expected reports of `sql_text.py`, by the mark in the text of each query: every query that is not here says nothing.
const REPORTED: &[(&str, &str)] = &[
    ("i1", "name"), ("i3", "name"), ("i4", "note"), ("i5", "page"), ("i6", "name"), ("i7", "name"), ("i10", "name"),
    ("i11", "name"), ("i12", "name"), ("i14", "name"), ("i15", "partner_name"), ("i16", "name"), ("i17", "name"),
    ("i19", "name"), ("i20", "name"), ("i21", "name"), ("i24", "partner_id.name"), ("i25", "name"),
    ("n3", "name"), ("n4", "model_title"), ("n6", "field_description"),
    ("s2", "name"), ("SQL(self.name)", "name"), ("s5", "name"),
    ("v1", "name"), ("v2", "name"), ("v3", "name"), ("v4", "note"), ("v7", "name"), ("v9", "name"), ("v11", "name"),
    ("v13", "name"), ("v14", "name"), ("v15", "name"),
    ("c3", "name"), ("c6", "name"),
    ("b1", "q"), ("b3", "kw"), ("b4", "kw"), ("b5", "q"), ("b8", "q"), ("cr.execute(q)", "q"), ("b11", "q"), ("b13", "page"),
    ("b14", "request.params"), ("b15", "request.httprequest.args"), ("b16", "request.httprequest.get_data()"),
    ("b17", "request.get_json_data()"), ("b20", "request.httprequest.headers"),
    ("r2", "text"), ("r4", "name"),
    ("k5", "d"), ("k6", "e"), ("k9", "h"),
    ("f2", "b"), ("f5", "d"), ("f6", "d"),
    ("o2", "text"),
    ("d4", "name"), ("d6", "name"), ("d8", "name"), ("d10", "name"), ("d13", "name"), ("d14", "name"), ("d17", "name"), ("d18", "name"),
    ("g3", "page"), ("g8", "kw"), ("g9", "kw"), ("g11", "text"), ("g14", "kw"),
];

/// Queries whose text is in a variable, by the line of the call.
const IN_VARIABLES: &[(&str, &str)] =
    &[("v1", "cr.execute(query)"), ("v2", "cr.execute(\" AND \".join(parts))"), ("v3", "cr.execute(text)"), ("v4", "cr.execute(where)")];

/// OLS03048 and OLS03049: each query of the file, reported or not.
#[test]
fn test_sql_text() {
    let source = include_str!("../data/addons/module_for_diagnostics/models/sql_text.py");
    let mut expected: HashMap<&str, &str> = REPORTED.iter().copied().collect();
    let mut shown_names = vec![];
    let mut cases: Vec<(&str, Option<(&str, &str)>)> = vec![];
    for line in source.lines().map(str::trim) {
        let statement = line.split("  #").next().unwrap_or(line);
        if !["execute(", "executemany(", "mogrify(", "SQL("].iter().any(|call| statement.contains(call)) || statement.starts_with('#') {
            continue;
        }
        let mark = match IN_VARIABLES.iter().find(|(_, call)| *call == statement) {
            Some((mark, _)) => mark,
            None => match statement.find(['"', '\'']) {
                Some(at) => statement[at + 1..].split([' ', '"', '\'']).next().unwrap_or_default(),
                None => statement,
            },
        };
        let wrong = expected.remove(mark).map(|shown| {
            let is_browser = "bkfrog".contains(&mark[..1]) && mark != "r4" || mark == "cr.execute(q)";
            let pointed = statement.split("(").next().unwrap_or_default();
            shown_names.push((line, shown));
            (if is_browser { "OLS03049" } else { "OLS03048" }, pointed)
        });
        cases.push((line, wrong));
    }
    assert!(expected.is_empty(), "no such queries: {expected:?}");
    assert!(cases.len() > 100, "{}", cases.len());
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    let mut failures = case_failures_in(&mut session, "sql_text.py", &cases);
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons/module_for_diagnostics/models/sql_text.py").sanitize();
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    for (line, shown) in shown_names {
        let at = source.lines().position(|other| other.trim() == line).unwrap() as u32;
        if diag_on_line(&diagnostics, at).iter().any(|diagnostic| !diagnostic.message.contains(&format!("'{shown}'"))) {
            failures.push(format!("{line}: {shown} is not named"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Replaces the text of an open file, as the editor does.
fn edit(session: &mut SessionInfo, path: &str, text: String, version: i32) {
    let event = [TextDocumentContentChangeEvent { range: None, range_length: None, text }];
    FileMgr::update_file_info(session, path, Some(event.as_slice()), Some(version), false);
    Odoo::update_file_index(session, Path::new(path), "py", false, false);
}

/// The reports follow edits of the field and of the route in another file, and of a comment.
#[test]
fn test_sql_text_after_edits() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons/module_for_diagnostics/models");
    let base = folder.join("sql_text_base.py").sanitize();
    let used = folder.join("sql_text_edited.py").sanitize();
    let base_text = std::fs::read_to_string(&base).unwrap();
    let used_text = std::fs::read_to_string(&used).unwrap();
    let check = |session: &mut SessionInfo, what: &str, expected: &[&str]| {
        // what the server publishes, without another build of the file
        let info = session.file_mgr().get_file_info(&used).unwrap();
        let diagnostics = FileInfo::lsp_diagnostics(session, info).map(|(_, diagnostics, _)| diagnostics).unwrap_or_default();
        let mut codes: Vec<String> = diagnostics.into_iter().filter_map(|diagnostic| match diagnostic.code {
            Some(NumberOrString::String(code)) => Some(code),
            _ => None,
        }).collect();
        codes.retain(|code| code.starts_with("OLS0304"));
        codes.sort();
        assert_eq!(codes, expected, "{what}");
    };
    let _ = get_diagnostics_for_path(&mut session, &base);
    let _ = get_diagnostics_for_path(&mut session, &used);
    check(&mut session, "as written", &["OLS03048"]);
    edit(&mut session, &base, base_text.replace("fields.Char", "fields.Integer"), 2);
    check(&mut session, "a number", &[]);
    edit(&mut session, &base, base_text.replace("<int:number>", "<string:number>"), 3);
    check(&mut session, "a text in the route", &["OLS03048", "OLS03049"]);
    // through the class of a third file, that does not have the method
    edit(&mut session, &used, used_text.replace("(SqlBaseController)", "(SqlMiddleController)"), 2);
    check(&mut session, "through a third file", &["OLS03048", "OLS03049"]);
    edit(&mut session, &base, base_text.replace("<int:number>", "<float:number>"), 4);
    check(&mut session, "a number through a third file", &["OLS03048"]);
    edit(&mut session, &base, base_text.replace("<int:number>", "<string:number>"), 5);
    check(&mut session, "a text through a third file", &["OLS03048", "OLS03049"]);
    edit(&mut session, &base, base_text.clone(), 6);
    check(&mut session, "as written again", &["OLS03048"]);
    edit(&mut session, &used, used_text.replace("'{self.title}'\")", "'{self.title}'\")  # pylint: disable=sql-injection"), 3);
    check(&mut session, "with a comment", &[]);
    edit(&mut session, &used, used_text.clone(), 4);
    check(&mut session, "without the comment", &["OLS03048"]);
}
