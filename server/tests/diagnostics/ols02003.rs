//! OLS02003: the imports a file never uses. The rules are tested in `features::unused_imports`; here is what the server
//! makes of them: the report itself, `noqa`, the setting, and which files are looked at.

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::{Diagnostic, DiagnosticSeverity, DiagnosticTag, NumberOrString};
use odoo_ls_server::S;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::diagnostics::{DiagnosticCode, DiagnosticSetting};
use odoo_ls_server::core::file_mgr::{FileInfo, FileMgr};
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common::{create_init_session, prepare_custom_entry_point, setup_server};

const CODE: &str = "OLS02003";

fn has_code(diagnostic: &Diagnostic, code: &str) -> bool {
    diagnostic.code == Some(NumberOrString::String(code.to_string()))
}

fn diagnostics(session: &mut SessionInfo, path: &Path) -> Vec<Diagnostic> {
    let info = session.file_mgr().get_file_info(&path.sanitize()).unwrap_or_else(|| panic!("{path:?} is not loaded"));
    let mut found = FileInfo::lsp_diagnostics(session, info).unwrap().1;
    found.sort_by_key(|d| (d.range.start.line, d.range.start.character));
    found
}

/// What the unused imports of the file are called in their messages
fn unused(session: &mut SessionInfo, path: &Path) -> Vec<String> {
    diagnostics(session, path).iter().filter(|d| has_code(d, CODE)).map(|d| d.message.split('\'').nth(1).unwrap().to_string()).collect()
}

/// The diagnostics of a file of this text, as an entry of its own
fn of_text(session: &mut SessionInfo, dir: &Path, name: &str, text: &str) -> Vec<Diagnostic> {
    let path = dir.join(name);
    fs::write(&path, text).unwrap();
    prepare_custom_entry_point(session, &path.sanitize());
    diagnostics(session, &path)
}

#[test]
fn test_ols02003_report_and_noqa() {
    let temp = TempDir::new().unwrap();
    let dir = fs::canonicalize(temp.path()).unwrap();
    let (mut odoo, config) = setup_server(false);
    let mut session = create_init_session(&mut odoo, config);
    let found = of_text(&mut session, &dir, "report.py", "import os\nfrom re import sub, match as m\n");
    let seen: Vec<_> = found.iter().map(|d| (d.range.start.line, d.range.start.character, d.range.end.character, d.message.as_str())).collect();
    assert_eq!(seen, [
        (0, 7, 9, "'os' is imported but never used in this file"),
        (1, 15, 18, "'sub' is imported but never used in this file"),
        (1, 20, 30, "'m' is imported but never used in this file"),
    ]);
    for report in &found {
        assert!(has_code(report, CODE) && report.severity == Some(DiagnosticSeverity::HINT) && report.tags.as_deref() == Some(&[DiagnosticTag::UNNECESSARY]), "{report:?}");
    }
    let cases = [
        ("import ast  # noqa\nimport os  # noqa: F401\nimport re  # noqa: OLS02003\nimport json  # noqa: E501\nimport abc  # noqa: E501, F401 - reason\nimport csv  # type: ignore # NOQA:F401\n", "json"),
        ("from re import (  # noqa: F401\n    sub,\n    match,\n)\n", ""),
        ("from re import (\n    sub,\n    match,  # noqa: F401\n)\n", "sub"),
        ("from re import (\n    sub,\n)  # noqa: F401\n", "sub"),
        ("from re import sub, \\\n    match  # noqa: F401\n", ""),
        ("from re import sub, \\\n    match\nx = 1  # noqa: F401\n", "sub match"),
        ("# ruff: noqa: E402, F401\nimport os\n", ""),
        ("import os\n# flake8: noqa\n", ""),
        ("# ruff: noqa: E402\nimport os\n", "os"),
        ("# noqa: F401\nimport os\n", ""),
        ("x = 1\n# noqa: F401\ndef f():\n    import os\ndef g():\n    import re\n", "re"),
        ("x = 1\n# noqa: F401\n@staticmethod\ndef f():\n    import os\n", ""),
        ("x = 1\n# noqa: F401\nclass C:\n    def f(self):\n        import os\n", ""),
    ];
    for (number, (text, expected)) in cases.iter().enumerate() {
        let name = format!("noqa_{number}.py");
        of_text(&mut session, &dir, &name, text);
        assert_eq!(unused(&mut session, &dir.join(name)).join(" "), *expected, "{text}");
    }
    // the code of other linters is about their check only
    let found = of_text(&mut session, &dir, "missing.py", "import missing_a, missing_b  # noqa: F401\n");
    assert!(found.len() == 2 && found.iter().all(|d| has_code(d, "OLS02001")), "{found:?}");
    // a file opened with an error: its uses may be missing
    let found = of_text(&mut session, &dir, "broken.py", "import os\ndef f(:\n");
    assert!(!found.is_empty() && found.iter().all(|d| has_code(d, "OLS01000")), "{found:?}");
}

#[test]
fn test_ols02003_setting() {
    let temp = TempDir::new().unwrap();
    let dir = fs::canonicalize(temp.path()).unwrap();
    for (setting, severity) in [(DiagnosticSetting::Disabled, None), (DiagnosticSetting::Warning, Some(DiagnosticSeverity::WARNING))] {
        let (mut odoo, mut config) = setup_server(false);
        config.set_diagnostic_setting(DiagnosticCode::OLS02003, setting);
        let mut session = create_init_session(&mut odoo, config);
        let found = of_text(&mut session, &dir, "setting.py", "import os\n");
        assert_eq!(found.first().and_then(|d| d.severity), severity, "{found:?}");
        assert!(found.iter().all(|d| d.tags.as_deref() == Some(&[DiagnosticTag::UNNECESSARY])), "{found:?}");
    }
}

#[test]
fn test_ols02003_files_of_modules() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    for (file, text) in [
        ("ws/own/__manifest__.py", "{'name': 'own', 'depends': ['base']}\n"),
        ("ws/own/__init__.py", "from . import models, tests\nfrom odoo.addons import own\nfrom odoo import api, SUPERUSER_ID\n\n\ndef hook(env):\n    return api\n"),
        ("ws/own/models/__init__.py", "import os\nfrom . import thing\n"),
        ("ws/own/models/thing.py", "from odoo import api, fields, models\n\n\nclass Thing(models.Model):\n    _name = 'own.thing'\n    _description = 'Thing'\n\n    name = fields.Char()\n"),
        ("ws/own/tests/__init__.py", "from . import common\n"),
        ("ws/own/tests/common.py", "from odoo.tests import tagged, TransactionCase\n\n\nclass Common(TransactionCase):\n    pass\n"),
        ("lib/far/__manifest__.py", "{'name': 'far', 'depends': ['base']}\n"),
        ("lib/far/__init__.py", "from . import far\nfrom odoo import api\n"),
        ("lib/far/far.py", "import os\n"),
    ] {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let (mut odoo, mut config) = setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ws").sanitize(), root.join("lib").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = create_init_session(&mut odoo, config);
    for (file, expected) in [
        ("ws/own/__init__.py", &["SUPERUSER_ID"][..]),
        ("ws/own/models/__init__.py", &[]),
        ("ws/own/models/thing.py", &["api"]),
        ("ws/own/tests/common.py", &["tagged"]),
    ] {
        assert_eq!(unused(&mut session, &root.join(file)), expected, "{file}");
    }
    // out of the workspace
    for file in ["lib/far/__init__.py", "lib/far/far.py"] {
        if session.file_mgr().get_file_info(&root.join(file).sanitize()).is_some() {
            assert_eq!(unused(&mut session, &root.join(file)), Vec::<String>::new(), "{file}");
        }
    }
}
