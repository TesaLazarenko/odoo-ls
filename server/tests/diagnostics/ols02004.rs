//! OLS02004: the variables of functions that nothing reads. The rules are tested in `features::unused_names`; here is what
//! the server makes of them: the setting, the report itself, `noqa`, and which files are looked at.

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::{Diagnostic, DiagnosticSeverity, DiagnosticTag, NumberOrString};
use odoo_ls_server::S;
use odoo_ls_server::core::config::{ConfigEntry, ConfigKey};
use odoo_ls_server::core::diagnostics::{DiagnosticCode, DiagnosticSetting};
use odoo_ls_server::core::file_mgr::{FileInfo, FileMgr};
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common::{create_init_session, prepare_custom_entry_point, setup_server};

fn enable(config: &mut ConfigEntry) {
    config.set_diagnostic_setting(DiagnosticCode::OLS02004, DiagnosticSetting::Hint);
}

fn diagnostics(session: &mut SessionInfo, path: &Path) -> Vec<Diagnostic> {
    let info = session.file_mgr().get_file_info(&path.sanitize()).unwrap_or_else(|| panic!("{path:?} is not loaded"));
    let mut found = FileInfo::lsp_diagnostics(session, info).unwrap().1;
    found.sort_by_key(|d| (d.range.start.line, d.range.start.character));
    found
}

/// The unused names of the file as `code name`, the code without `OLS0200`; other codes as they are
fn marks(session: &mut SessionInfo, path: &Path) -> String {
    let marks: Vec<String> = diagnostics(session, path).iter().map(|d| {
        let Some(NumberOrString::String(code)) = d.code.as_ref() else { panic!("{d:?}") };
        match code.as_str() {
            "OLS02003" | "OLS02004" => format!("{} {}", &code[7..], d.message.split('\'').nth(1).unwrap()),
            code => code.to_string(),
        }
    }).collect();
    marks.join(", ")
}

/// Loads a file of this text as an entry of its own
fn load(session: &mut SessionInfo, dir: &Path, name: &str, text: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    fs::write(&path, text).unwrap();
    prepare_custom_entry_point(session, &path.sanitize());
    path
}

#[test]
fn test_ols02004_setting() {
    let temp = TempDir::new().unwrap();
    let dir = fs::canonicalize(temp.path()).unwrap();
    let text = "import os\ndef f():\n    x = 1\n";
    for (settings, expected) in [
        (&[][..], "3 os"),
        (&[(DiagnosticCode::OLS02004, DiagnosticSetting::Hint)], "3 os, 4 x"),
        (&[(DiagnosticCode::OLS02004, DiagnosticSetting::Hint), (DiagnosticCode::OLS02003, DiagnosticSetting::Disabled)], "4 x"),
    ] {
        let (mut odoo, mut config) = setup_server(false);
        for (code, setting) in settings {
            config.set_diagnostic_setting(*code, *setting);
        }
        let mut session = create_init_session(&mut odoo, config);
        let path = load(&mut session, &dir, "setting.py", text);
        assert_eq!(marks(&mut session, &path), expected);
        if let Some(report) = diagnostics(&mut session, &path).iter().find(|d| d.message.contains("'x'")) {
            assert_eq!(report.message, "'x' is assigned but never used");
            assert_eq!((report.range.start.line, report.range.start.character, report.range.end.line, report.range.end.character), (2, 4, 2, 5));
            assert_eq!((report.severity, report.tags.as_deref()), (Some(DiagnosticSeverity::HINT), Some(&[DiagnosticTag::UNNECESSARY][..])));
        }
    }
}

#[test]
fn test_ols02004_noqa() {
    let temp = TempDir::new().unwrap();
    let dir = fs::canonicalize(temp.path()).unwrap();
    let (mut odoo, mut config) = setup_server(false);
    enable(&mut config);
    let mut session = create_init_session(&mut odoo, config);
    for (number, (text, expected)) in [
        ("def f():\n    a = 1  # noqa\n    b = 1  # noqa: F841\n    c = 1  # noqa: OLS02004\n    d = 1  # noqa: F401\n", "4 d"),
        ("import os  # noqa: F841\n", "3 os"),
        ("x = 1\n# noqa: F841\ndef f():\n    a = 1\ndef g():\n    b = 1\n", "4 b"),
        ("x = 1\n# noqa: F841\nclass C:\n    def f(self):\n        a = 1\n", ""),
        // after a string of several lines, the first place for a comment
        ("def f(g):\n    a = \"\"\"\n    1\n    \"\"\"  # noqa: F841\n    b = f\"\"\"\n    {g}\n    \"\"\"  # noqa: F841\n    c = g(\"\"\"\n    \"\"\")  # noqa: F841\n", ""),
        ("def f(g):\n    a = \"\"\"\"\"\"\n    b = \"\"\"\n    \"\"\"\n    g()  # noqa: F841\n    c = g(\n        1)  # noqa: F841\n", "4 a, 4 b, 4 c"),
        // of the whole file, and only about the checks of the other linters
        ("# ruff: noqa: F841\nimport os, missing\ndef f():\n    a = 1\n", "3 os, 3 missing, OLS02001"),
        ("# ruff: noqa\nimport os, missing\ndef f():\n    a = 1\n", "OLS02001"),
        ("# ruff: noqa: F401\nimport os\ndef f():\n    a = 1\n", "4 a"),
        // a name of both kinds
        ("def f():\n    import os\n    os = 1\n", "3 os, 4 os"),
        // a file opened with an error: its uses may be missing
        ("def f():\n    a = 1\n    b.\n", "OLS01000"),
    ].iter().enumerate() {
        let path = load(&mut session, &dir, &format!("noqa_{number}.py"), text);
        let (mut found, mut expected): (Vec<_>, Vec<_>) = (marks(&mut session, &path).split(", ").map(str::to_string).collect(), expected.split(", ").collect());
        found.sort();
        expected.sort();
        assert_eq!(found, expected, "{text}");
    }
}

#[test]
fn test_ols02004_files_of_modules() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let function = "\n\ndef f():\n    x = 1\n";
    for (file, text) in [
        ("ws/own/__manifest__.py", "{'name': 'own', 'depends': ['far']}\n"),
        ("ws/own/__init__.py", "from . import models\n"),
        ("ws/own/models/__init__.py", "import os\nfrom . import thing\n"),
        ("ws/own/models/thing.py", "from odoo.addons.far.far import value\nother = value\n"),
        ("lib/far/__manifest__.py", "{'name': 'far', 'depends': ['base']}\n"),
        ("lib/far/__init__.py", "from . import far\n"),
        ("lib/far/far.py", "value = 1\n"),
    ] {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, if file.ends_with("__manifest__.py") { text.to_string() } else { format!("{text}{function}") }).unwrap();
    }
    let (mut odoo, mut config) = setup_server(true);
    enable(&mut config);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ws").sanitize(), root.join("lib").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = create_init_session(&mut odoo, config);
    // the imports of the package stay unreported
    for file in ["ws/own/__init__.py", "ws/own/models/__init__.py", "ws/own/models/thing.py"] {
        assert_eq!(marks(&mut session, &root.join(file)), "4 x", "{file}");
    }
    // out of the workspace
    for file in ["lib/far/__init__.py", "lib/far/far.py"] {
        assert_eq!(marks(&mut session, &root.join(file)), "", "{file}");
    }
}
