//! `replace(tzinfo=...)` on a datetime must not be reported as OLS01009 when the datetime is, or may be, a
//! subclass of both `datetime` and a `date` subclass (freezegun's `FakeDatetime` is one, and replaces
//! `datetime.datetime` once started). A wrong call must still be reported (OLS01007 for too many arguments,
//! OLS01008 for an unknown keyword, OLS01009 when the arguments fit some definitions only).
use lsp_types::Diagnostic;
use odoo_ls_server::utils::PathSanitizer;
use std::env;

/// The diagnostics of one file of `tests/data/python/expressions`, opened as the entry point of a new server,
/// and its lines.
fn diagnostics_of(name: &str) -> (Vec<Diagnostic>, Vec<String>) {
    let (mut odoo, config) = crate::common::setup_server(false);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let path = env::current_dir().unwrap().join("tests/data/python/expressions").join(name).sanitize();
    crate::common::prepare_custom_entry_point(&mut session, path.as_str());
    let diagnostics = crate::common::get_diagnostics_for_path(&mut session, &path);
    let lines = std::fs::read_to_string(&path).unwrap().lines().map(str::to_string).collect();
    (diagnostics, lines)
}

fn code(diagnostic: &Diagnostic) -> String {
    match &diagnostic.code {
        Some(lsp_types::NumberOrString::String(c)) => c.clone(),
        other => format!("{other:?}"),
    }
}

/// The diagnostics on the lines that end with `marker`, as `"<line> <code>"`.
fn on_marked(diagnostics: &[Diagnostic], lines: &[String], marker: &str) -> Vec<String> {
    let mut found = vec![];
    for (index, text) in lines.iter().enumerate().filter(|(_, text)| text.ends_with(marker)) {
        for diagnostic in crate::common::diag_on_line(diagnostics, index as u32) {
            found.push(format!("{} {} ({})", index + 1, code(diagnostic), text.trim()));
        }
    }
    found
}

/// No call marked `# valid` has a diagnostic.
fn check_valid_calls(name: &str) {
    let (diagnostics, lines) = diagnostics_of(name);
    let reported = on_marked(&diagnostics, &lines, "# valid");
    assert!(reported.is_empty(), "a valid call is reported: {reported:#?}");
}

/// Every call marked `# wrong` keeps a diagnostic of the call checks.
fn check_wrong_calls(name: &str) {
    let (diagnostics, lines) = diagnostics_of(name);
    let mut checked = 0;
    for (index, text) in lines.iter().enumerate().filter(|(_, text)| text.ends_with("# wrong")) {
        let codes = crate::common::diag_on_line(&diagnostics, index as u32).into_iter().map(code).collect::<Vec<_>>();
        assert!(codes.iter().any(|c| c == "OLS01007" || c == "OLS01008" || c == "OLS01009"),
            "line {}: a wrong call is not reported, got {codes:?} for {:?}", index + 1, text.trim());
        checked += 1;
    }
    assert!(checked > 0, "no call marked `# wrong` in {name}");
}

/// Freezegun's shape plus `datetime.datetime = FakeDatetime`: the four calls of one real project (hover shows the
/// receivers as `datetime | FakeDatetime`).
#[test]
fn test_datetime_replace_with_fake_datetime_assigned() {
    check_valid_calls("datetime_replace_ext.py");
}

#[test]
fn test_datetime_replace_wrong_calls_with_fake_datetime_assigned() {
    check_wrong_calls("datetime_replace_ext.py");
}

/// Without the assignment: a receiver that is a `datetime` and `date` subclass.
#[test]
fn test_datetime_replace_on_datetime_and_date_subclass() {
    check_valid_calls("datetime_replace_subclass.py");
}

#[test]
fn test_datetime_replace_wrong_calls_on_datetime_and_date_subclass() {
    check_wrong_calls("datetime_replace_subclass.py");
}
