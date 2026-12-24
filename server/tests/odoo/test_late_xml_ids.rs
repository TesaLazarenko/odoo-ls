//! An XML id or template of a module built after the file that refers to it (`modules_scope =
//! "all"`, the file validated first): once the id is built, the file is validated again. The
//! waiting file records the id qualified (`module.id`, as `t-call` and CSV give it), and the id is
//! announced qualified too; it was announced without its module, so the file was never validated
//! again and kept OLS05073 (`base` calling `web.html_container` on Odoo) or OLS05001. Also the model
//! of a CSV file named `model-suffix.csv` (Odoo: `filename.split('-')[0]`).

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::NumberOrString;
use odoo_ls_server::S;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::utils::PathSanitizer;

fn write(root: &Path, file: &str, content: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// `tpl`: installed with `base` (`auto_install`), declares a template and a group; `rep`: depends
/// on `base` only, calls the template and refers to the group in the CSV data of its model.
fn pair(ws: &Path, tpl: &str, rep: &str) {
    write(ws, &format!("{tpl}/__manifest__.py"), &format!("{{'name': '{tpl}', 'depends': ['base'], 'auto_install': True, 'data': ['data/templates.xml']}}\n"));
    write(ws, &format!("{tpl}/__init__.py"), "");
    write(ws, &format!("{tpl}/data/templates.xml"), "<odoo>\n    <template id=\"container\"><div/></template>\n    <record id=\"group_x\" model=\"res.groups\"><field name=\"name\">x</field></record>\n</odoo>\n");
    write(ws, &format!("{rep}/__manifest__.py"), &format!("{{'name': '{rep}', 'depends': ['base'], 'data': ['data/{rep}.r.csv', 'data/{rep}.r-translated.csv', 'data/report.xml']}}\n"));
    write(ws, &format!("{rep}/__init__.py"), "from . import models\n");
    write(ws, &format!("{rep}/models.py"), &format!("from odoo import fields, models\n\n\nclass R(models.Model):\n    _name = '{rep}.r'\n    _description = 'r'\n\n    name = fields.Char()\n    group_id = fields.Many2one('res.groups')\n"));
    write(ws, &format!("{rep}/data/report.xml"), &format!("<odoo>\n    <template id=\"report\">\n        <t t-call=\"{tpl}.container\"/>\n    </template>\n</odoo>\n"));
    write(ws, &format!("{rep}/data/{rep}.r.csv"), &format!("id,name,group_id:id\nr_1,r,{tpl}.group_x\n"));
    // the model of a CSV file is its name up to the first `-`, as Odoo reads it
    write(ws, &format!("{rep}/data/{rep}.r-translated.csv"), "id,name,name@fr_FR\nr_2,r,r\n");
}

#[test]
fn test_late_xml_ids() {
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap().join("ws");
    // both orders of the names: the module declaring the id before and after the one using it
    pair(&ws, "aa_tpl", "zz_rep");
    pair(&ws, "zz_tpl", "aa_rep");

    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
    config.set_str(ConfigKey::ModulesScope, S!("all"));
    {
        let file_mgr = &mut odoo.file_mgr;
        let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
        file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
        file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    }
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let files: Vec<String> = ["zz_rep", "aa_rep"].iter()
        .flat_map(|rep| [
            ws.join(rep).join("data").join("report.xml").sanitize(),
            ws.join(rep).join("data").join(format!("{rep}.r.csv")).sanitize(),
            ws.join(rep).join("data").join(format!("{rep}.r-translated.csv")).sanitize(),
            ws.join(rep).join("__manifest__.py").sanitize(),
        ])
        .collect();
    let published = crate::common::get_diagnostics_for_paths(&mut session, &files);
    for file in files.iter() {
        let codes: Vec<String> = published.get(file).into_iter().flatten().filter_map(|d| match &d.code {
            Some(NumberOrString::String(code)) => Some(code.clone()),
            _ => None,
        }).collect();
        assert_eq!(codes, Vec::<String>::new(), "{file}: the template and the group of the auto_install module are found, the model of a `model-suffix.csv` file too");
    }
}

/// Odoo itself: `base` is built and validated before the other modules are loaded; its reports
/// call `web.html_container` and `web.internal_layout` (`web` is installed with `base`,
/// `auto_install`), found once `web` is built.
#[test]
fn test_base_reports_find_web_templates() {
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap().join("ws");
    write(&ws, "ws_mod/__manifest__.py", "{'name': 'ws_mod', 'depends': ['base']}\n");
    write(&ws, "ws_mod/__init__.py", "");
    let (mut odoo, mut config) = crate::common::setup_server(true);
    odoo.load_odoo_addons = true;
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
    config.set_str(ConfigKey::ModulesScope, S!("all"));
    {
        let file_mgr = &mut odoo.file_mgr;
        let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
        file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
        file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    }
    let session = crate::common::create_init_session_full(&mut odoo, config);
    let odoo_path = Path::new(&std::env::var("COMMUNITY_PATH").unwrap()).to_path_buf();
    let report = odoo_path.join("odoo").join("addons").join("base").join("report").join("ir_module_report_templates.xml").sanitize();
    let info = session.file_mgr().get_file_info(&report).expect("the report of base is read");
    let (_, diagnostics, _) = odoo_ls_server::core::file_mgr::FileInfo::lsp_diagnostics(&session, info).unwrap();
    let codes: Vec<String> = diagnostics.iter().filter_map(|d| match &d.code {
        Some(NumberOrString::String(code)) => Some(code.clone()),
        _ => None,
    }).collect();
    assert!(!codes.iter().any(|c| c == "OLS05073"), "{report}: web.html_container and web.internal_layout are found: {codes:?}");
}
