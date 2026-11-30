//! OLS06000 (template not found) on `static template = "..."`, not on `static template = ""` (an
//! abstract component, never rendered itself: its subclasses set the template, as `FormGroup` in
//! Odoo) nor on a template the file registers at run time (`templates: {...}` given to Odoo's test
//! helpers that mount a component, as `mountWithCleanup(C, { templates })`).

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::NumberOrString;
use odoo_ls_server::S;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::utils::PathSanitizer;

const COMPONENTS: &str = r#"/** @odoo-module **/
import { Component } from "@odoo/owl";

export class Base extends Component {
    static template = "";
}

export class Missing extends Component {
    static template = "ws_owl.Missing";
}

export class Inline extends Component {
    static template = "ws_owl.Inline";
}

export async function mountInline(mountWithCleanup) {
    await mountWithCleanup(Inline, {
        templates: {
            ["ws_owl.Inline"]: /* xml */ `<div/>`,
            "ws_owl.Other": `<span/>`,
        },
    });
}
"#;

#[test]
fn test_js_templates() {
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap().join("ws");
    let module = ws.join("ws_owl");
    fs::create_dir_all(module.join("static").join("src")).unwrap();
    fs::write(module.join("__manifest__.py"), "{'name': 'ws_owl', 'depends': ['base']}\n").unwrap();
    fs::write(module.join("__init__.py"), "").unwrap();
    let js = module.join("static").join("src").join("components.js");
    fs::write(&js, COMPONENTS).unwrap();

    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
    {
        let file_mgr = &mut odoo.file_mgr;
        let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
        file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
        file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    }
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let js = js.sanitize();
    let published = crate::common::get_diagnostics_for_paths(&mut session, std::slice::from_ref(&js));
    let lines: Vec<u32> = published.get(&js).into_iter().flatten()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(code)) if code == "OLS06000"))
        .map(|d| d.range.start.line)
        .collect();
    // 0-based: the line of `static template = "ws_owl.Missing"`
    assert_eq!(lines, [8], "only the missing template: not the empty one, not the one registered in the file");
}
