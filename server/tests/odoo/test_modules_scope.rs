//! `modules_scope = "dependencies"`: only the dependency closure of the workspace modules is
//! loaded at startup, and the other modules of the addons paths are loaded on demand.
//!
//! Fixture (in a temp dir, two addons paths besides Odoo):
//! * `lib/lib_a`, `lib/lib_b`, `lib/lib_c`, `lib/lib_d`: plain modules depending on `base`, each
//!   declaring a model;
//! * `lib/lib_ab`: `auto_install` module depending on `lib_a` and `lib_b`;
//! * `ws/ws_mod` (the workspace): depends on `lib_a`;
//! * `ws2/ws_other` (another folder, added to the workspace later): depends on `lib_c`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use lsp_types::{
    CompletionResponse, CreateFilesParams, DidChangeTextDocumentParams, DidChangeWorkspaceFoldersParams,
    DidOpenTextDocumentParams, FileCreate, TextDocumentContentChangeEvent, TextDocumentItem,
    VersionedTextDocumentIdentifier, WorkspaceFolder,
    WorkspaceFoldersChangeEvent, WorkspaceSymbolResponse,
};
use odoo_ls_server::S;
use odoo_ls_server::constants::BuildSteps;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::config::{ConfigEntry, ConfigKey};
use odoo_ls_server::core::symbols::SymbolTable;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::features::completion::CompletionFeature;
use odoo_ls_server::features::document_highlight::DocumentHighlightFeature;
use odoo_ls_server::features::workspace_symbols::WorkspaceSymbolFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

struct Fixture {
    _temp: TempDir,
    lib: PathBuf,
    ws: PathBuf,
    ws2: PathBuf,
}

fn write_module(root: &Path, name: &str, manifest: &str, models: &str) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("__manifest__.py"), manifest).unwrap();
    fs::write(dir.join("__init__.py"), "from . import models\n").unwrap();
    fs::write(dir.join("models.py"), models).unwrap();
}

fn model(name: &str) -> String {
    format!("from odoo import fields, models\n\n\nclass M(models.Model):\n    _name = '{name}'\n    _description = '{name}'\n\n    name = fields.Char()\n")
}

const WS_MOD_MODELS: &str = "from odoo import models\n\n\nclass W(models.Model):\n    _inherit = 'lib.a'\n\n    def f(self):\n        return self.env['lib.']\n\n    def g(self):\n        return self.env['lib.e']\n";
/// 0-based line of `self.env['lib.e']` in [`WS_MOD_MODELS`].
const LIB_E_LINE: u32 = 10;

fn fixture() -> Fixture {
    let temp = TempDir::new().unwrap();
    // canonical: on macOS the temp dir is behind a symlink
    let root = fs::canonicalize(temp.path()).unwrap();
    let (lib, ws, ws2) = (root.join("lib"), root.join("ws"), root.join("ws2"));
    write_module(&lib, "lib_a", "{'name': 'lib_a', 'depends': ['base']}\n", &model("lib.a"));
    write_module(&lib, "lib_b", "{'name': 'lib_b', 'depends': ['base']}\n", &model("lib.b"));
    write_module(&lib, "lib_c", "{'name': 'lib_c', 'depends': ['base']}\n", &model("lib.c"));
    write_module(&lib, "lib_d", "{'name': 'lib_d', 'depends': ['base']}\n", &model("lib.d"));
    write_module(&lib, "lib_e", "{'name': 'lib_e', 'depends': ['base']}\n", &model("lib.e"));
    write_module(&lib, "lib_ab", "{'name': 'lib_ab', 'depends': ['lib_a', 'lib_b'], 'auto_install': True}\n",
        "from odoo import fields, models\n\n\nclass A(models.Model):\n    _inherit = 'lib.a'\n\n    x_ab = fields.Char()\n");
    write_module(&ws, "ws_mod", "{'name': 'ws_mod', 'depends': ['lib_a']}\n", WS_MOD_MODELS);
    write_module(&ws2, "ws_other", "{'name': 'ws_other', 'depends': ['lib_c']}\n",
        "from odoo import models\n\n\nclass C(models.Model):\n    _inherit = 'lib.c'\n");
    Fixture { _temp: temp, lib, ws, ws2 }
}

/// Server configured with the fixture's addons paths and only `ws` in the workspace.
fn server(fx: &Fixture) -> (SyncOdoo, ConfigEntry) {
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [fx.lib.sanitize(), fx.ws.sanitize(), fx.ws2.sanitize()]);
    config.set_str(ConfigKey::ModulesScope, S!("dependencies"));
    {
        let file_mgr = &mut odoo.file_mgr;
        let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
        file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
        file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&fx.ws.sanitize()));
    }
    (odoo, config)
}

fn loaded(session: &SessionInfo, name: &str) -> bool {
    let addons = session.sync_odoo.addons_namespace().expect("odoo/addons namespace should exist");
    SyncOdoo::is_module_loaded(session, addons, name)
}

fn open(session: &mut SessionInfo, path: &Path, text: &str) {
    Odoo::handle_did_open(session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem {
            uri: FileMgr::pathname2uri(&path.sanitize()),
            language_id: "python".to_string(),
            version: 1,
            text: text.to_string(),
        },
    });
}

#[test]
fn test_modules_scope_dependencies() {
    let fx = fixture();
    let (mut odoo, config) = server(&fx);
    // A file of lib_d is open in the editor before the indexing ends.
    odoo.opened_files.push(fx.lib.join("lib_d").join("models.py").sanitize());
    let mut session = crate::common::create_init_session_full(&mut odoo, config);

    // Startup: the workspace module and its dependencies only, the module of the open file, and
    // the module of a model that the workspace code references.
    assert!(loaded(&session, "ws_mod") && loaded(&session, "lib_a") && loaded(&session, "base"));
    assert!(loaded(&session, "lib_d"), "lib_d has a file open in the editor and should be loaded once indexing is done");
    assert!(loaded(&session, "lib_e"), "lib_e declares lib.e, referenced by ws_mod, and should be loaded");
    for name in ["lib_b", "lib_c", "lib_ab", "ws_other"] {
        assert!(!loaded(&session, name), "{name} is not a dependency of the workspace and should not be loaded");
    }
    // as with "all": a model of a module of the addons paths that is not a dependency
    assert_eq!(lib_e_codes(&mut session, &fx), vec!["OLS03001"]);

    unloaded_models_are_offered(&mut session, &fx);
    opening_a_file_loads_its_module(&mut session, &fx);
    new_dependency_loads_triggered_auto_install(&mut session, &fx);
    added_workspace_folder_loads_its_closure(&mut session, &fx);
    removed_dependency_is_unloaded(&mut session, &fx);
    removed_workspace_folder_unloads_its_modules(&mut session, &fx);
    // The tests never persist the index into the user cache (`setup_server`).
    assert!(session.sync_odoo.module_index.as_ref().is_some_and(|i| i.cache_file().is_none()));
}

/// The codes of the diagnostics on the `self.env['lib.e']` line of ws_mod, as last published.
fn lib_e_codes(session: &mut SessionInfo, fx: &Fixture) -> Vec<String> {
    let path = fx.ws.join("ws_mod").join("models.py").sanitize();
    let diags = crate::common::get_diagnostics_for_paths(session, std::slice::from_ref(&path));
    let diags = diags.get(&path).expect("ws_mod/models.py should have been validated");
    diags.iter().filter(|d| d.range.start.line == LIB_E_LINE).map(|d| match &d.code {
        Some(lsp_types::NumberOrString::String(c)) => c.clone(),
        other => format!("{other:?}"),
    }).collect()
}

/// Workspace symbols and model name completion list the models of the unloaded modules.
fn unloaded_models_are_offered(session: &mut SessionInfo, fx: &Fixture) {
    let response = WorkspaceSymbolFeature::get_workspace_symbols(session, "lib.c".to_string()).unwrap();
    let Some(WorkspaceSymbolResponse::Nested(symbols)) = response else { panic!("expected nested workspace symbols") };
    let lib_c = symbols.iter().find(|s| s.name == "\"lib.c\"").expect("the model of the unloaded lib_c should be listed");
    let lsp_types::OneOf::Left(location) = &lib_c.location else { panic!("expected a full location") };
    assert_eq!(FileMgr::uri2pathname(location.uri.as_str()), fx.lib.join("lib_c").join("models.py").sanitize());
    assert_eq!(location.range.start.line, 3, "line of `class M`");
    assert_eq!(lib_c.container_name.as_deref(), Some("lib_c (module not loaded)"));

    // `self.env['lib.']` in ws_mod: lib.a is loaded, lib.b and lib.c come from the index.
    let path = fx.ws.join("ws_mod").join("models.py");
    open(session, &path, WS_MOD_MODELS);
    let file_info = session.file_mgr().get_file_info(&path.sanitize()).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, &path).expect("ws_mod/models.py should be loaded");
    let response = CompletionFeature::autocomplete(session, file_symbol, file_info, None, 7, 29);
    let items = match response {
        Some(CompletionResponse::Array(items)) => items,
        Some(CompletionResponse::List(list)) => list.items,
        None => vec![],
    };
    let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
    assert!(labels.contains(&"lib.a"), "loaded model expected, got {labels:?}");
    let lib_c = items.iter().find(|i| i.label == "lib.c").unwrap_or_else(|| panic!("unloaded model expected, got {labels:?}"));
    assert_eq!(lib_c.label_details.as_ref().and_then(|d| d.description.as_deref()), Some("require lib_c"));
}

/// Opening a file of a module that is not loaded loads the module, instead of making the file
/// a custom entry point without module context.
fn opening_a_file_loads_its_module(session: &mut SessionInfo, fx: &Fixture) {
    let path = fx.lib.join("lib_c").join("models.py");
    open(session, &path, &model("lib.c"));
    assert!(loaded(session, "lib_c"), "opening a file of lib_c should load lib_c");
    assert!(session.sync_odoo.entry_point_mgr.custom_entry_points().is_empty(), "no custom entry point expected");
    assert!(SyncOdoo::get_symbol_of_opened_file(session, &path).is_some(), "the file should be part of the module");
    assert!(session.model_mgr().get_model_key("lib.c").is_some_and(|model| session.model_mgr()[model].has_symbols(session.st())));
}

/// A new dependency is loaded at once (upstream behavior), and so are the `auto_install`
/// modules it triggers, as Odoo would install them.
fn new_dependency_loads_triggered_auto_install(session: &mut SessionInfo, fx: &Fixture) {
    let manifest = fx.ws.join("ws_mod").join("__manifest__.py");
    let uri = FileMgr::pathname2uri(&manifest.sanitize());
    open(session, &manifest, "{'name': 'ws_mod', 'depends': ['lib_a']}\n");
    Odoo::handle_did_change(session, DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier { uri, version: 2 },
        content_changes: vec![TextDocumentContentChangeEvent {
            range: None, range_length: None, text: "{'name': 'ws_mod', 'depends': ['lib_a', 'lib_b', 'lib_e']}\n".to_string(),
        }],
    });
    assert!(loaded(session, "lib_b"), "the new dependency should be loaded");
    assert!(loaded(session, "lib_ab"), "lib_ab (auto_install on lib_a + lib_b) should be loaded");
    // lib.e is in the dependencies now
    let models = fx.ws.join("ws_mod").join("models.py");
    if let Some(file) = SyncOdoo::get_symbol_of_opened_file(session, &models) {
        crate::common::revalidate(session, file);
    }
    assert!(lib_e_codes(session, fx).is_empty(), "env['lib.e'] should not be reported once lib_e is a dependency");
}

/// The index is persisted in its cache directory and revalidated per module across starts.
#[test]
fn test_modules_scope_persistent_index() {
    use odoo_ls_server::core::module_index::{CacheState, LoadReport};
    let fx = fixture();
    let cache = TempDir::new().unwrap();
    let start = || -> (LoadReport, Option<PathBuf>, usize) {
        let (mut odoo, config) = server(&fx);
        odoo.module_index_cache_dir = Some(cache.path().to_path_buf());
        let session = crate::common::create_init_session(&mut odoo, config);
        let index = session.sync_odoo.module_index.as_ref().expect("modules_scope = dependencies should build the index");
        (index.load_report().clone(), index.cache_file().map(Path::to_path_buf), index.len())
    };
    let (first, file, modules) = start();
    let file = file.expect("the index should be persisted in the given cache directory");
    assert!(file.starts_with(cache.path()) && file.is_file());
    assert_eq!((first.cache, first.scanned, first.written), (CacheState::Missing, modules, true));

    let (second, _, _) = start();
    assert_eq!((second.cache, second.scanned, second.written), (CacheState::Valid, 0, false), "nothing changed: nothing is scanned");

    let models = fx.lib.join("lib_c").join("models.py");
    let mut source = fs::read_to_string(&models).unwrap();
    source.push_str("\n\nclass N(models.Model):\n    _name = 'lib.c2'\n");
    fs::write(&models, source).unwrap();
    let (third, _, _) = start();
    assert_eq!((third.cache, third.scanned, third.written), (CacheState::Valid, 1, true), "only lib_c changed");
}

/// A folder added to the workspace gets its modules and their dependencies loaded.
fn added_workspace_folder_loads_its_closure(session: &mut SessionInfo, fx: &Fixture) {
    assert!(!loaded(session, "ws_other"));
    Odoo::handle_did_change_workspace_folders(session, DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: vec![WorkspaceFolder { uri: FileMgr::pathname2uri(&fx.ws2.sanitize()), name: S!("ws2") }],
            removed: vec![],
        },
    });
    assert!(loaded(session, "ws_other"), "the module of the added workspace folder should be loaded");
}

/// Dependencies removed from the manifest (as the editor has it): what they alone brought is
/// unloaded (`lib_b`, the `auto_install` `lib_ab`); `lib_e`, which the workspace code references,
/// is loaded again, reported as with "all"; modules with a file open stay.
fn removed_dependency_is_unloaded(session: &mut SessionInfo, fx: &Fixture) {
    let manifest = fx.ws.join("ws_mod").join("__manifest__.py");
    Odoo::handle_did_change(session, DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier { uri: FileMgr::pathname2uri(&manifest.sanitize()), version: 3 },
        content_changes: vec![TextDocumentContentChangeEvent {
            range: None, range_length: None, text: "{'name': 'ws_mod', 'depends': ['lib_a']}\n".to_string(),
        }],
    });
    BuildScheduler::process_rebuilds(session, false);
    for name in ["lib_b", "lib_ab"] {
        assert!(!loaded(session, name), "{name} is no longer needed and should be unloaded");
    }
    for name in ["ws_mod", "lib_a", "base", "lib_c", "lib_d", "lib_e"] {
        assert!(loaded(session, name), "{name} should stay loaded");
    }
    assert!(session.model_mgr().get_model_key("lib.b").is_none_or(|model| !session.model_mgr()[model].has_symbols(session.st())), "the model of lib_b is gone");
    assert_eq!(lib_e_codes(session, fx), vec!["OLS03001"], "lib.e is no dependency anymore");
}

/// A workspace folder removed: its modules are unloaded, but those with a file open.
fn removed_workspace_folder_unloads_its_modules(session: &mut SessionInfo, fx: &Fixture) {
    assert!(loaded(session, "ws_other"));
    Odoo::handle_did_change_workspace_folders(session, DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: vec![],
            removed: vec![WorkspaceFolder { uri: FileMgr::pathname2uri(&fx.ws2.sanitize()), name: S!("ws2") }],
        },
    });
    assert!(!loaded(session, "ws_other"), "the module of the removed workspace folder should be unloaded");
    assert!(loaded(session, "lib_c"), "lib_c has a file open");
    assert!(loaded(session, "ws_mod") && loaded(session, "lib_a"));
}

// ---------------------------------------------------------------------------------------------
// Identity: the diagnostics of the workspace files are the same with "dependencies" as with "all"
// ---------------------------------------------------------------------------------------------

/// The files of the identity fixture, relative to its root. Only `base` is needed from Odoo.
/// * `lib/near`: a dependency of the workspace module;
/// * `lib/far`: not a dependency; models, XML ids (group, action, menu, template), a JS module
///   and an OWL template that the workspace references;
/// * `lib/bridge`: `auto_install` on `near` + `far`, adds `bridge_ref` to `near.order`;
/// * `lib/imp`: imported by the workspace without being a dependency;
/// * `lib/unused`: referenced by nothing (must stay unloaded with "dependencies");
/// * `ws/ws_mod`: the workspace module, depends on `near` only.
const IDENTITY_FILES: &[(&str, &str)] = &[
    ("lib/near/__manifest__.py", "{'name': 'near', 'depends': ['base']}\n"),
    ("lib/near/__init__.py", "from . import models\n"),
    ("lib/near/models.py", concat!(
        "from odoo import fields, models\n\n\nclass NearOrder(models.Model):\n    _name = 'near.order'\n    _description = 'near.order'\n\n    name = fields.Char()\n\n",
        // a record of a module outside the closure of `near`: loaded with "all" only
        "    def _far(self):\n        return self.env.ref('far.group_far', raise_if_not_found=False)\n",
    )),
    ("lib/far/__manifest__.py", "{\n    'name': 'far',\n    'depends': ['base'],\n    'data': ['data.xml'],\n    'assets': {'web.assets_backend': ['far/static/src/**/*']},\n}\n"),
    ("lib/far/__init__.py", "from . import models\n"),
    ("lib/far/models.py", concat!(
        "from odoo import fields, models\n\n\n",
        "class FarModel(models.Model):\n    _name = 'far.model'\n    _description = 'far.model'\n\n    name = fields.Char()\n    far_field = fields.Char()\n\n\n",
        "class FarModel2(models.Model):\n    _name = 'far.model2'\n    _description = 'far.model2'\n\n    name = fields.Char()\n\n\n",
        "class FarChain(models.Model):\n    _name = _description = 'far.chain'\n",
    )),
    ("lib/far/data.xml", concat!(
        "<odoo>\n",
        "    <record id=\"group_far\" model=\"res.groups\">\n        <field name=\"name\">Far</field>\n    </record>\n",
        "    <record id=\"action_far\" model=\"ir.actions.act_window\">\n        <field name=\"name\">Far</field>\n        <field name=\"res_model\">far.model</field>\n    </record>\n",
        "    <menuitem id=\"menu_far_root\" name=\"Far\"/>\n",
        "    <template id=\"tmpl_far\"><div/></template>\n",
        "</odoo>\n",
    )),
    ("lib/far/static/src/far.js", "/** @odoo-module **/\nexport class Far {}\n"),
    ("lib/far/static/src/far.xml", "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<templates xml:space=\"preserve\">\n    <t t-name=\"far.FarTemplate\"><div/></t>\n</templates>\n"),
    ("lib/bridge/__manifest__.py", "{'name': 'bridge', 'depends': ['near', 'far'], 'auto_install': True}\n"),
    ("lib/bridge/__init__.py", "from . import models\n"),
    ("lib/bridge/models.py", "from odoo import fields, models\n\n\nclass NearOrder(models.Model):\n    _inherit = 'near.order'\n\n    bridge_ref = fields.Char()\n"),
    ("lib/imp/__manifest__.py", "{'name': 'imp', 'depends': ['base']}\n"),
    ("lib/imp/__init__.py", "from . import models\n"),
    ("lib/imp/models.py", "X = 1\n"),
    ("lib/unused/__manifest__.py", "{'name': 'unused', 'depends': ['base']}\n"),
    ("lib/unused/__init__.py", "from . import models\n"),
    ("lib/unused/models.py", "from odoo import models\n\n\nclass Unused(models.Model):\n    _name = 'unused.model'\n    _description = 'unused'\n"),
    ("ws/ws_mod/__manifest__.py", concat!(
        "{\n    'name': 'ws_mod',\n    'depends': ['near'],\n",
        "    'data': [\n        'data/res.partner.csv',\n        'data/far.model2.csv',\n        'views.xml',\n    ],\n",
        "    'assets': {'web.assets_backend': ['ws_mod/static/src/**/*']},\n}\n",
    )),
    ("ws/ws_mod/__init__.py", "from . import models\nfrom . import helpers\n"),
    ("ws/ws_mod/helpers.py", "FACTOR = 1\n\n\ndef rdep_helper():\n    return FACTOR\n"),
    ("ws/ws_mod/models/__init__.py", "from . import models\n"),
    // not imported: its model is unknown to the server, whatever the scope
    ("ws/ws_mod/models/orphan.py", "from odoo import models\n\n\nclass Orphan(models.Model):\n    _name = 'ws.orphan'\n    _description = 'not imported'\n"),
    ("ws/ws_mod/models/models.py", concat!(
        "from odoo import api, fields, models\n",                              // 0
        "from odoo.addons.imp import models as imp_models\n",                 // 1
        "\n\n",
        "class InhFar(models.Model):\n",                                      // 4
        "    _inherit = 'far.model'\n",                                       // 5
        "\n\n",
        "class WsC(models.Model):\n",                                         // 8
        "    _name = 'ws.c'\n",
        "    _description = 'c'\n",
        "    _inherit = ['far.model']\n",                                     // 11
        "\n",
        "    far_id = fields.Many2one('far.model')\n",                        // 13
        "    secret = fields.Char(groups='far.group_far')\n",                 // 14
        "\n",
        "    @api.returns('far.model2')\n",                                   // 16
        "    def f_returns(self):\n",
        "        return self\n",
        "\n",
        "    def f_env(self):\n",                                             // 20
        "        a = self.env['far.model']\n",                                // 21
        "        b = self.env['far.model2']\n",                               // 22
        "        c = self.env.ref('far.action_far')\n",                       // 23
        "        d = self.env.ref('far.nope')\n",                             // 24
        "        e = self.env['near.order'].browse(1).bridge_ref\n",          // 25
        "        f = self.env['far.chain']\n",                                // 26
        "        g = self.env['ws.orphan']\n",                                // 27
        "        h = self.env['later.model']\n",                              // 28
        "        i = self.env['near.order'].browse(1).twice_ref\n",          // 29
        "        j = self.env['near.order'].browse(1).mixed_ref\n",          // 30
        "        k = self.env['cst.local']\n",                                // 31
        "        l = self.env['cst.cross']\n",                                // 32
        "        return a, b, c, d, e, f, g, h, i, j, k, l, imp_models\n",
        "\n",
        "    rdep_target = fields.Char()\n",                                  // 35
        "\n",
        "    def f_lib_ref(self):\n",                                        // 37
        "        self.env['near.order'].browse(1)._far().write({'no_such_field_x': 1})\n", // 38
    )),
    ("ws/ws_mod/views.xml", concat!(
        "<odoo>\n",                                                           // 0
        "    <record id=\"r_u\" model=\"far.model2\">\n",                      // 1
        "        <field name=\"name\">x</field>\n",
        "    </record>\n",
        "    <record id=\"v_m\" model=\"ir.ui.view\">\n",
        "        <field name=\"name\">v</field>\n",
        "        <field name=\"model\">far.model2</field>\n",                 // 6
        "        <field name=\"arch\" type=\"xml\"><form/></field>\n",
        "    </record>\n",
        "    <record id=\"r_n\" model=\"res.partner\">\n",
        "        <field name=\"name\">p</field>\n",
        "        <field name=\"parent_id\" ref=\"far.nope_ref\"/>\n",          // 11
        "    </record>\n",
        "    <menuitem id=\"m1\" name=\"m1\" parent=\"far.menu_far_root\"/>\n", // 13
        "    <menuitem id=\"m2\" name=\"m2\" action=\"far.action_far\" groups=\"far.group_far\"/>\n", // 14
        "    <template id=\"t1\"><t t-call=\"far.tmpl_far\"/></template>\n",  // 15
        "</odoo>\n",
    )),
    ("ws/ws_mod/data/res.partner.csv", "id,name,parent_id:id\np1,P1,far.nope\n"),
    ("ws/ws_mod/data/far.model2.csv", "id,name\nx1,X\n"),
    ("ws/ws_mod/static/src/ws.js", concat!(
        "/** @odoo-module **/\nimport { Far } from \"@far/far\";\nexport class Ws extends Far {\n    static template = \"far.FarTemplate\";\n}\n",
        "export class Ws2 extends Far {\n    static template = \"near.TplOwl\";\n}\n",          // 6
    )),
    ("ws/ws_mod/static/src/ws.xml", concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<templates xml:space=\"preserve\">\n",
        "    <t t-name=\"ws_mod.WsTemplate\"><t t-call=\"far.FarTemplate\"/></t>\n",        // 2
        "    <t t-name=\"ws_mod.WsTpl2\"><t t-call=\"TplPlain\"/></t>\n",                    // 3
        "    <t t-name=\"ws_mod.WsTpl3\"><t t-call=\"near.TplOwl\"/></t>\n",                 // 4
        "</templates>\n",
    )),
    // the same member added by two modules: `bridge0` (auto_install on near, so installed with
    // ws_mod) and `a_twice`
    ("lib/bridge0/__manifest__.py", "{'name': 'bridge0', 'depends': ['near'], 'auto_install': True}\n"),
    ("lib/bridge0/__init__.py", "from . import models\n"),
    ("lib/bridge0/models.py", "from odoo import fields, models\n\n\nclass NearOrder(models.Model):\n    _inherit = 'near.order'\n\n    twice_ref = fields.Char()\n"),
    ("lib/a_twice/__manifest__.py", "{'name': 'a_twice', 'depends': ['near']}\n"),
    ("lib/a_twice/__init__.py", "from . import models\n"),
    ("lib/a_twice/models.py", "from odoo import fields, models\n\n\nclass NearOrder(models.Model):\n    _inherit = 'near.order'\n\n    twice_ref = fields.Char()\n"),
    // a member of a mixin, which `linkmix` adds to `near.order`
    ("lib/mixmod/__manifest__.py", "{'name': 'mixmod', 'depends': ['base']}\n"),
    ("lib/mixmod/__init__.py", "from . import models\n"),
    ("lib/mixmod/models.py", "from odoo import fields, models\n\n\nclass Mixin(models.AbstractModel):\n    _name = 'mix.mixin'\n    _description = 'mixin'\n\n    mixed_ref = fields.Char()\n"),
    ("lib/linkmix/__manifest__.py", "{'name': 'linkmix', 'depends': ['near', 'mixmod']}\n"),
    ("lib/linkmix/__init__.py", "from . import models\n"),
    ("lib/linkmix/models.py", "from odoo import models\n\n\nclass NearOrder(models.Model):\n    _name = 'near.order'\n    _inherit = ['near.order', 'mix.mixin']\n"),
    // models named by constants: of the same module, and of another one
    ("lib/cst/__manifest__.py", "{'name': 'cst', 'depends': ['base']}\n"),
    ("lib/cst/__init__.py", "from . import models\n"),
    ("lib/cst/models/__init__.py", "from . import models\n"),
    ("lib/cst/models/consts.py", "IMPORTED = 'cst.imported'\nCROSS = 'cst.cross'\n"),
    ("lib/cst/models/models.py", "from odoo import models\nfrom .consts import IMPORTED\n\nLOCAL = 'cst.local'\n\n\nclass Local(models.Model):\n    _name = LOCAL\n    _description = 'local'\n\n\nclass Imported(models.Model):\n    _name = IMPORTED\n    _description = 'imported'\n"),
    ("lib/cst2/__manifest__.py", "{'name': 'cst2', 'depends': ['cst']}\n"),
    ("lib/cst2/__init__.py", "from . import models\n"),
    ("lib/cst2/models.py", "from odoo import models\nfrom odoo.addons.cst.models.consts import CROSS\n\n\nclass Cross(models.Model):\n    _name = CROSS\n    _description = 'cross'\n"),
    // templates without a prefix, or with the prefix of another (loaded) module
    ("lib/tpl/__manifest__.py", "{'name': 'tpl', 'depends': ['base'], 'assets': {'web.assets_backend': ['tpl/static/src/**/*']}}\n"),
    ("lib/tpl/__init__.py", ""),
    ("lib/tpl/static/src/tpl.xml", "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<templates xml:space=\"preserve\">\n    <t t-name=\"near.TplOwl\"><div/></t>\n    <t t-name=\"TplPlain\"><div/></t>\n</templates>\n"),
    // modules that use the workspace module (Find References)
    ("lib/rdep/__manifest__.py", "{'name': 'rdep', 'depends': ['ws_mod']}\n"),
    ("lib/rdep/__init__.py", "from . import models\nfrom . import uses\n"),
    // a use known once the file is validated only
    ("lib/rdep/uses.py", "from odoo import fields, models\n\n\nclass Uses(models.Model):\n    _name = 'rdep.uses'\n    _description = 'uses'\n\n    target_id = fields.Many2one('ws.c')\n\n    def use(self):\n        for record in self:\n            record.display_name = record.target_id.rdep_target\n"),
    ("lib/rdep/models.py", "from odoo import models\n\n\nclass WsC(models.Model):\n    _inherit = 'ws.c'\n\n    def rdep_use(self):\n        return self.rdep_target\n"),
    ("lib/rdepjs/__manifest__.py", "{'name': 'rdepjs', 'depends': ['ws_mod'], 'assets': {'web.assets_backend': ['rdepjs/static/src/**/*']}}\n"),
    ("lib/rdepjs/__init__.py", ""),
    ("lib/rdepjs/static/src/rdep.js", "/** @odoo-module **/\nimport { Ws } from \"@ws_mod/ws\";\nexport class RdepWs extends Ws {}\n"),
    ("lib/rdepjs/static/src/rdep.xml", "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<templates xml:space=\"preserve\">\n    <t t-name=\"rdepjs.Use\"><t t-call=\"ws_mod.WsTemplate\"/></t>\n</templates>\n"),
    ("lib/rnodep/__manifest__.py", "{'name': 'rnodep', 'depends': ['base']}\n"),
    ("lib/rnodep/__init__.py", "from . import models\n"),
    ("lib/rnodep/models.py", "from odoo import models\n\n\nclass Other(models.Model):\n    _name = 'rnodep.other'\n    _description = 'other'\n"),
    // spells the name of the field for a field of its own: nothing leads it to the workspace module
    ("lib/rfar/__manifest__.py", "{'name': 'rfar', 'depends': ['base']}\n"),
    ("lib/rfar/__init__.py", "from . import models\n"),
    ("lib/rfar/models.py", "from odoo import fields, models\n\n\nclass Far(models.Model):\n    _name = 'rfar.m'\n    _description = 'far'\n\n    rdep_target = fields.Char()\n\n    def use(self):\n        return self.rdep_target\n\n\ndef rdep_helper():\n    return 2\n"),
    // reads the field of the workspace model without depending on its module
    ("lib/rloose/__manifest__.py", "{'name': 'rloose', 'depends': ['base']}\n"),
    ("lib/rloose/__init__.py", "from . import models\n"),
    ("lib/rloose/models.py", "from odoo import fields, models\n\n\nclass Loose(models.Model):\n    _name = 'rloose.m'\n    _description = 'loose'\n\n    target_id = fields.Many2one('ws.c')\n\n    def use(self):\n        return self.target_id.rdep_target\n"),
    // imports the class of the workspace module without depending on it
    ("lib/rimport/__manifest__.py", "{'name': 'rimport', 'depends': ['base']}\n"),
    ("lib/rimport/__init__.py", "from . import uses\n"),
    ("lib/rimport/uses.py", "from odoo.addons.ws_mod.helpers import rdep_helper\n\n\ndef use():\n    return rdep_helper()\n"),
];

/// Modules created on disk while a session runs: `later` is referenced by the workspace
/// (`env['later.model']`), `later_unused` is not.
const LATER_FILES: &[(&str, &str)] = &[
    ("lib/later/__manifest__.py", "{'name': 'later', 'depends': ['base']}\n"),
    ("lib/later/__init__.py", "from . import models\n"),
    ("lib/later/models.py", "from odoo import models\n\n\nclass Later(models.Model):\n    _name = 'later.model'\n    _description = 'later'\n"),
    ("lib/later_unused/__manifest__.py", "{'name': 'later_unused', 'depends': ['base']}\n"),
    ("lib/later_unused/__init__.py", "from . import models\n"),
    ("lib/later_unused/models.py", "from odoo import models\n\n\nclass LaterUnused(models.Model):\n    _name = 'later_unused.model'\n    _description = 'later_unused'\n"),
];

/// One expected diagnostic of the identity fixture (`code: None`: none on that line), so that a
/// failure names the case. Lines are 0-based.
struct Row {
    label: &'static str,
    file: &'static str,
    line: u32,
    code: Option<&'static str>,
    /// Only for Odoo versions below this one.
    before: Option<(u32, u32)>,
}

const fn row(label: &'static str, file: &'static str, line: u32, code: Option<&'static str>) -> Row {
    Row { label, file, line, code, before: None }
}

/// What `modules_scope = "all"` reports for the identity fixture (before `later` exists).
const IDENTITY_ROWS: &[Row] = &[
    row("import of a module outside the dependencies", "models/models.py", 1, Some("OLS03003")),
    row("A: _inherit of a model of an unloaded module", "models/models.py", 5, Some("OLS03004")),
    row("B: _name + _inherit of a model of an unloaded module", "models/models.py", 11, Some("OLS03004")),
    row("C: comodel of an unloaded module", "models/models.py", 13, Some("OLS03015")),
    row("D: groups= of an unloaded module", "models/models.py", 14, None),
    Row { before: Some((19, 0)), ..row("@api.returns of a model of an unloaded module", "models/models.py", 16, Some("OLS03001")) },
    row("E: env[] of a model also inherited by the workspace", "models/models.py", 21, Some("OLS03001")),
    row("F: env[] of a model of an unloaded module", "models/models.py", 22, Some("OLS03001")),
    row("H: env.ref() of an existing XML id of an unloaded module", "models/models.py", 23, Some("OLS05078")),
    row("G: env.ref() of an unknown XML id of an unloaded module", "models/models.py", 24, Some("OLS05001")),
    row("env.ref() in a dependency, of an XML id outside its closure: no type", "models/models.py", 38, None),
    row("I: member added by an auto_install module outside the closure", "models/models.py", 25, Some("OLS03028")),
    row("J: model declared with _name = _description = ...", "models/models.py", 26, Some("OLS03001")),
    row("K: model of a file that is not imported", "models/models.py", 27, Some("OLS03002")),
    row("model of no module (yet)", "models/models.py", 28, Some("OLS03002")),
    // bridge0 is `auto_install` on near, a dependency: installed with ws_mod
    row("member added by two modules outside the dependencies, one installed with them", "models/models.py", 29, None),
    row("member of a mixin a module outside the dependencies links", "models/models.py", 30, Some("OLS03028")),
    row("model named by a constant of its file", "models/models.py", 31, Some("OLS03001")),
    row("model named by a constant of another module", "models/models.py", 32, Some("OLS03001")),
    row("U: record of a model of an unloaded module", "views.xml", 1, Some("OLS05055")),
    row("M: view model of an unloaded module", "views.xml", 6, Some("OLS05055")),
    row("N: ref= to an unloaded module, an XML id it does not declare", "views.xml", 11, Some("OLS05001")),
    row("O: menuitem parent= of an unloaded module", "views.xml", 13, None),
    row("P/Q: menuitem action= and groups= of an unloaded module", "views.xml", 14, None),
    row("R: backend t-call of an unloaded module", "views.xml", 15, Some("OLS05074")),
    row("L: CSV XML id of an unloaded module", "data/res.partner.csv", 1, Some("OLS05001")),
    row("S: JS import of an unloaded module", "static/src/ws.js", 1, Some("OLS06001")),
    row("T: OWL template of an unloaded module", "static/src/ws.js", 3, None),
    row("OWL template of an unloaded module, with the prefix of a loaded one", "static/src/ws.js", 6, None),
    row("frontend t-call of an unloaded module", "static/src/ws.xml", 2, Some("OLS05074")),
    row("frontend t-call of a template of an unloaded module, without prefix", "static/src/ws.xml", 3, Some("OLS05074")),
    row("frontend t-call of a template of an unloaded module, with the prefix of a loaded one", "static/src/ws.xml", 4, Some("OLS05074")),
];

/// Per workspace file (relative path): its diagnostics, sorted (range, code, message).
type Diags = BTreeMap<String, Vec<(u32, u32, u32, u32, String, String)>>;

struct IdentityFixture {
    _temp: TempDir,
    root: PathBuf,
}

impl IdentityFixture {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        write_files(&root, IDENTITY_FILES);
        IdentityFixture { _temp: temp, root }
    }
    fn lib(&self) -> PathBuf { self.root.join("lib") }
    fn ws(&self) -> PathBuf { self.root.join("ws") }
    fn workspace_files(&self) -> Vec<PathBuf> {
        let mut files = vec![];
        let mut stack = vec![self.ws()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() { stack.push(path) } else { files.push(path) }
            }
        }
        files.sort();
        files
    }
}

fn write_files(root: &Path, files: &[(&str, &str)]) {
    for (path, content) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

fn identity_server(fx: &IdentityFixture, scope: &str) -> (SyncOdoo, ConfigEntry) {
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [fx.lib().sanitize(), fx.ws().sanitize()]);
    config.set_str(ConfigKey::ModulesScope, S!(scope));
    let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    odoo.file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&fx.ws().sanitize()));
    (odoo, config)
}

/// Update `diags` with the diagnostics published since the last call (the last publication of a
/// file wins; a file not published keeps its previous diagnostics).
fn collect(session: &mut SessionInfo, fx: &IdentityFixture, diags: &mut Diags) {
    let files: Vec<String> = fx.workspace_files().iter().map(|p| p.sanitize()).collect();
    let ws = fx.ws().join("ws_mod").sanitize();
    for (path, published) in crate::common::get_diagnostics_for_paths(session, &files) {
        let mut list: Vec<_> = published.into_iter().map(|d| {
            let code = match d.code {
                Some(lsp_types::NumberOrString::String(c)) => c,
                Some(lsp_types::NumberOrString::Number(n)) => n.to_string(),
                None => String::new(),
            };
            (d.range.start.line, d.range.start.character, d.range.end.line, d.range.end.character, code, d.message)
        }).collect();
        list.sort();
        let relative = path.strip_prefix(&ws).unwrap_or(&path).trim_start_matches('/').to_string();
        diags.insert(relative, list);
    }
    diags.retain(|_, list| !list.is_empty());
}

/// Validate every file of the workspace again, and collect the result.
fn revalidate_workspace(session: &mut SessionInfo, fx: &IdentityFixture, diags: &mut Diags) {
    for path in fx.workspace_files() {
        if let Some(symbol) = SyncOdoo::get_symbol_of_opened_file(session, &path) {
            SymbolTable::invalidate(session, symbol, BuildSteps::VALIDATION);
        }
    }
    BuildScheduler::process_rebuilds(session, false);
    collect(session, fx, diags);
}

/// A fresh session on the fixture: its diagnostics, and what `check` says about the session.
fn run_identity(fx: &IdentityFixture, scope: &str, check: impl FnOnce(&mut SessionInfo)) -> Diags {
    let (mut odoo, config) = identity_server(fx, scope);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let mut diags = Diags::new();
    collect(&mut session, fx, &mut diags);
    check(&mut session);
    diags
}

#[track_caller]
fn assert_same(expected: &Diags, actual: &Diags, what: &str) {
    if expected == actual {
        return;
    }
    let mut report = vec![];
    for file in expected.keys().chain(actual.keys()).collect::<std::collections::BTreeSet<_>>() {
        let (e, a) = (expected.get(file).cloned().unwrap_or_default(), actual.get(file).cloned().unwrap_or_default());
        for d in e.iter().filter(|d| !a.contains(d)) { report.push(format!("  only with \"all\": {file}:{} {} {}", d.0 + 1, d.4, d.5)); }
        for d in a.iter().filter(|d| !e.contains(d)) { report.push(format!("  only with \"dependencies\": {file}:{} {} {}", d.0 + 1, d.4, d.5)); }
    }
    panic!("{what}: the diagnostics of the workspace differ from \"all\":\n{}", report.join("\n"));
}

/// The diagnostics of `all` are those of the rows table (so that the fixture tests what it says).
#[track_caller]
fn assert_rows(diags: &Diags, version: (u32, u32), overrides: &[(&str, Option<&str>)]) {
    let mut errors = vec![];
    let mut expected_lines = vec![];
    for r in IDENTITY_ROWS {
        let applies = r.before.is_none_or(|v| version < v);
        let code = overrides.iter().find(|(label, _)| *label == r.label).map(|(_, c)| *c).unwrap_or(r.code);
        let found: Vec<&str> = diags.get(r.file).into_iter().flatten().filter(|d| d.0 == r.line).map(|d| d.4.as_str()).collect();
        expected_lines.push((r.file, r.line));
        match (applies, code) {
            (true, Some(code)) if found != [code] => errors.push(format!("row \"{}\": expected {code} at {}:{}, found {found:?}", r.label, r.file, r.line + 1)),
            (true, None) | (false, _) if !found.is_empty() => errors.push(format!("row \"{}\": expected nothing at {}:{}, found {found:?}", r.label, r.file, r.line + 1)),
            _ => {},
        }
    }
    for (file, list) in diags {
        for d in list.iter().filter(|d| !expected_lines.contains(&(file.as_str(), d.0))) {
            errors.push(format!("unexpected {} at {file}:{}: {}", d.4, d.0 + 1, d.5));
        }
    }
    assert!(errors.is_empty(), "the diagnostics of \"all\" are not those of the fixture table:\n{}", errors.join("\n"));
}

/// One fixture, two modes: the diagnostics of the workspace files are identical, at startup,
/// after a history of runtime events (a file of an unloaded module opened, modules created on
/// disk outside the scope), and after a restart.
#[test]
fn test_modules_scope_identity() {
    let fx = IdentityFixture::new();
    let mut version = (0, 0);
    let all = run_identity(&fx, "all", |s| {
        version = (s.sync_odoo.version.major, s.sync_odoo.version.minor);
        assert!(loaded(s, "far") && loaded(s, "unused"));
    });
    assert_rows(&all, version, &[]);
    // the module named in OLS03028: the first by name among those adding the member
    let message = |diags: &Diags, line: u32| diags["models/models.py"].iter().find(|d| d.0 == line).map(|d| d.5.clone()).unwrap_or_default();
    // bridge0, installed with ws_mod (auto_install on near), adds it: no OLS03028
    assert!(message(&all, 29).is_empty(), "{}", message(&all, 29));
    assert!(message(&all, 30).contains("mixmod"), "{}", message(&all, 30));

    // "dependencies", then a history of events in the same session
    let (mut odoo, config) = identity_server(&fx, "dependencies");
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let mut deps = Diags::new();
    collect(&mut session, &fx, &mut deps);
    // what the workspace references is loaded, not the rest
    for name in ["near", "far", "bridge", "imp", "mixmod", "linkmix", "cst", "cst2", "tpl"] {
        assert!(loaded(&session, name), "{name} is referenced by the workspace and should be loaded");
    }
    // a_twice adds `twice_ref` too, but bridge0, installed with ws_mod, already gives it
    for name in ["unused", "rdep", "rdepjs", "rnodep", "a_twice"] {
        assert!(!loaded(&session, name), "{name} is referenced by nothing and should not be loaded");
    }
    assert_same(&all, &deps, "startup");

    // a file of an unloaded module is opened: its module is loaded
    let unused = fx.lib().join("unused").join("models.py");
    open(&mut session, &unused, &fs::read_to_string(&unused).unwrap());
    assert!(loaded(&session, "unused"));
    revalidate_workspace(&mut session, &fx, &mut deps);
    assert_same(&all, &deps, "after opening a file of an unloaded module");

    // two modules appear on disk outside the scope: the one the workspace references is loaded
    write_files(&fx.root, LATER_FILES);
    let changes = ["later", "later_unused"].iter().map(|m| lsp_types::FileEvent {
        uri: FileMgr::pathname2uri(&fx.lib().join(m).join("__manifest__.py").sanitize()),
        typ: lsp_types::FileChangeType::CREATED,
    }).collect();
    Odoo::handle_did_change_watched_files(&mut session, lsp_types::DidChangeWatchedFilesParams { changes });
    BuildScheduler::process_rebuilds(&mut session, false);
    assert!(loaded(&session, "later"), "later declares a model the workspace references");
    assert!(!loaded(&session, "later_unused"), "later_unused is outside the scope and referenced by nothing");
    revalidate_workspace(&mut session, &fx, &mut deps);
    drop(session);
    drop(odoo);
    let all_later = run_identity(&fx, "all", |_| {});
    assert_rows(&all_later, version, &[("model of no module (yet)", Some("OLS03001"))]);
    assert_same(&all_later, &deps, "after modules were created on disk");

    // a fresh start on the same files
    let restarted = run_identity(&fx, "dependencies", |s| {
        assert!(loaded(s, "later") && !loaded(s, "later_unused") && !loaded(s, "unused"));
    });
    assert_same(&all_later, &restarted, "after a restart");
}

/// Find References on a field and on a model of the workspace, as `(file relative to the
/// fixture, line, character)`, sorted.
fn workspace_references(fx: &IdentityFixture, scope: &str, line: u32, character: u32, check: impl FnOnce(&mut SessionInfo)) -> Vec<(String, u32, u32)> {
    references_in(fx, scope, &fx.ws().join("ws_mod").join("models").join("models.py"), line, character, check)
}

fn references_in(fx: &IdentityFixture, scope: &str, path: &Path, line: u32, character: u32, check: impl FnOnce(&mut SessionInfo)) -> Vec<(String, u32, u32)> {
    let (mut odoo, config) = identity_server(fx, scope);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let path = path.to_path_buf();
    open(&mut session, &path, &fs::read_to_string(&path).unwrap());
    let params = lsp_types::ReferenceParams {
        text_document_position: lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(&path.sanitize()) },
            position: lsp_types::Position { line, character },
        },
        context: lsp_types::ReferenceContext { include_declaration: true },
        work_done_progress_params: lsp_types::WorkDoneProgressParams::default(),
        partial_result_params: lsp_types::PartialResultParams::default(),
    };
    let locations = Odoo::handle_references(&mut session, params).unwrap().unwrap_or_default();
    check(&mut session);
    let root = fx.root.sanitize();
    let mut found: Vec<(String, u32, u32)> = locations.iter().map(|l| {
        let path = FileMgr::uri2pathname(l.uri.as_str());
        (path.strip_prefix(&root).unwrap_or(&path).trim_start_matches('/').to_string(), l.range.start.line, l.range.start.character)
    }).collect();
    found.sort();
    found
}

/// Find References on a member of a workspace model finds its uses in a module that depends on
/// the workspace module and is not loaded, as with "all"; only the modules spelling the name
/// are loaded for it.
/// Own modules next to Odoo in one workspace folder (here the root, which holds Odoo and the
/// fixture): the own modules are the roots, the modules of Odoo only their dependencies. Before,
/// every module was in the workspace and everything was loaded.
#[test]
fn test_modules_scope_own_modules_next_to_odoo() {
    let fx = fixture();
    let (mut odoo, config) = server(&fx);
    odoo.file_mgr.remove_workspace_folder(S!("ws"), FileMgr::pathname2uri(&fx.ws.sanitize()));
    odoo.file_mgr.add_workspace_folder(S!("all"), FileMgr::pathname2uri("/"));
    let session = crate::common::create_init_session_full(&mut odoo, config);
    for name in ["ws_mod", "ws_other", "lib_a", "lib_b", "lib_c", "lib_d", "lib_e", "lib_ab", "base"] {
        assert!(loaded(&session, name), "{name} is an own module or one of their dependencies");
    }
    for name in ["test_inherit", "test_http"] {
        assert!(!loaded(&session, name), "{name}, a module of Odoo nothing depends on, should not be loaded");
    }
}

#[test]
fn test_modules_scope_references() {
    let fx = IdentityFixture::new();
    // `rdep_target = fields.Char()`, line 35 of the workspace models
    let all = workspace_references(&fx, "all", 35, 4, |_| {});
    assert!(all.iter().any(|r| r.0.ends_with("rdep/models.py")) && all.iter().any(|r| r.0.ends_with("rdep/uses.py")), "\"all\" finds the use in rdep: {all:?}");
    let dependencies = workspace_references(&fx, "dependencies", 35, 4, |s| {
        assert!(loaded(s, "rdep"), "rdep spells the field and is loaded for the references");
        assert!(!loaded(s, "rnodep") && !loaded(s, "unused"), "the modules that do not spell it are not loaded");
        assert!(!loaded(s, "rfar"), "rfar spells the name for a field of its own model, and cannot see the workspace model");
        assert!(!loaded(s, "rloose"), "rloose does not depend on the module of the field: its use is no reference");
    });
    assert!(!all.iter().any(|r| r.0.contains("rloose/") || r.0.contains("rfar/")), "{all:?}");
    assert_eq!(all, dependencies);
}

/// A module that names the field in a key `default_<field>` of a context only is loaded for its references.
#[test]
fn test_modules_scope_references_of_context_keys() {
    let fx = IdentityFixture::new();
    write_files(&fx.root, &[
        ("lib/rctx/__manifest__.py", "{'name': 'rctx', 'depends': ['ws_mod']}\n"),
        ("lib/rctx/__init__.py", "from . import models\n"),
        ("lib/rctx/models.py", "from odoo import models\n\n\nclass WsC(models.Model):\n    _inherit = 'ws.c'\n\n    def rctx_use(self):\n        return self.with_context(default_rdep_target='x')\n"),
    ]);
    let all = workspace_references(&fx, "all", 35, 4, |_| {});
    assert!(all.contains(&("lib/rctx/models.py".to_string(), 7, 41)), "{all:?}");
    let dependencies = workspace_references(&fx, "dependencies", 35, 4, |s| assert!(loaded(s, "rctx"), "rctx names the field"));
    assert_eq!(all, dependencies);
}

/// Find References on a function of a workspace module loads no module: a file out of the
/// workspace folders is not searched for it (with "all" neither), whatever it imports.
#[test]
fn test_modules_scope_references_of_function() {
    let fx = IdentityFixture::new();
    let helpers = fx.ws().join("ws_mod").join("helpers.py");
    let all = references_in(&fx, "all", &helpers, 3, 6, |_| {});
    assert_eq!(all, [("ws/ws_mod/helpers.py".to_string(), 3, 0)]);
    let dependencies = references_in(&fx, "dependencies", &helpers, 3, 6, |s| {
        for name in ["rimport", "rfar", "rdep"] {
            assert!(!loaded(s, name), "{name} is out of the workspace and is not read for a function");
        }
    });
    assert_eq!(all, dependencies);
}

/// Find References on a symbol of Odoo itself (`odoo.fields`), which is in no module, loads no module: a file out of
/// the workspace folders is not searched for it (with "all" neither), and every module spells the name.
#[test]
fn test_modules_scope_references_of_odoo_symbol() {
    let fx = IdentityFixture::new();
    // `fields` of `from odoo import api, fields, models`
    let all = workspace_references(&fx, "all", 0, 23, |_| {});
    // a file in Odoo 18, a package in 19 and 20, for which nothing is searched
    assert!(all.iter().all(|r| !r.0.starts_with("lib/")), "{all:?}");
    let dependencies = workspace_references(&fx, "dependencies", 0, 23, |s| {
        for name in ["rdep", "rfar", "rloose"] {
            assert!(!loaded(s, name), "{name} is out of the workspace and is not read for a symbol of Odoo");
        }
    });
    assert_eq!(all, dependencies);
}

/// Find References in a JS file loads the modules whose JS spells the identifier, so that the
/// files tsserver searches (the roots given by the import graph) are those of "all".
#[test]
fn test_modules_scope_js_references_load_modules() {
    let fx = IdentityFixture::new();
    let js = fx.ws().join("ws_mod").join("static").join("src").join("ws.js");
    let roots = |scope: &str, check: &dyn Fn(&mut SessionInfo)| -> Vec<String> {
        let (mut odoo, config) = identity_server(&fx, scope);
        let mut session = crate::common::create_init_session(&mut odoo, config);
        open(&mut session, &js, &fs::read_to_string(&js).unwrap());
        // `Ws` of `export class Ws extends Far`
        let params = lsp_types::ReferenceParams {
            text_document_position: lsp_types::TextDocumentPositionParams {
                text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(&js.sanitize()) },
                position: lsp_types::Position { line: 2, character: 14 },
            },
            context: lsp_types::ReferenceContext { include_declaration: true },
            work_done_progress_params: lsp_types::WorkDoneProgressParams::default(),
            partial_result_params: lsp_types::PartialResultParams::default(),
        };
        let _ = Odoo::handle_references(&mut session, params);
        check(&mut session);
        let root = fx.root.sanitize();
        let mut roots: Vec<String> = odoo_ls_server::core::js_import_graph::reference_roots(&session, &[js.sanitize()])
            .into_iter()
            .map(|r| r.strip_prefix(&root).unwrap_or(&r).trim_start_matches('/').to_string())
            .collect();
        roots.sort();
        roots
    };
    let all = roots("all", &|_| {});
    assert!(all.iter().any(|r| r == "lib/rdepjs/static/src/rdep.js"), "\"all\" searches rdep.js: {all:?}");
    let dependencies = roots("dependencies", &|s| {
        assert!(loaded(s, "rdepjs"), "rdepjs imports Ws and is loaded for the references");
        assert!(!loaded(s, "rnodep") && !loaded(s, "unused"));
    });
    assert_eq!(all, dependencies, "the files tsserver searches");
}

/// Find References on a template name finds the `t-call` of a module that is not loaded, as
/// with "all" (resolved by the server, not by tsserver).
#[test]
fn test_modules_scope_template_references() {
    let fx = IdentityFixture::new();
    let xml = fx.ws().join("ws_mod").join("static").join("src").join("ws.xml");
    // `ws_mod.WsTemplate` of `<t t-name="ws_mod.WsTemplate">`
    let all = references_in(&fx, "all", &xml, 2, 20, |_| {});
    assert!(all.iter().any(|r| r.0 == "lib/rdepjs/static/src/rdep.xml"), "\"all\" finds the t-call of rdepjs: {all:?}");
    let dependencies = references_in(&fx, "dependencies", &xml, 2, 20, |s| assert!(loaded(s, "rdepjs")));
    assert_eq!(all, dependencies);
}

/// A highlight on a template name loads no module, as Find References does.
#[test]
fn test_modules_scope_template_highlight() {
    let fx = IdentityFixture::new();
    let user = fx.root.join("lib").join("tpl_user");
    fs::create_dir_all(user.join("static").join("src")).unwrap();
    fs::write(user.join("__manifest__.py"), "{'name': 'tpl_user', 'depends': ['base'], 'assets': {'web.assets_backend': ['tpl_user/static/src/**/*']}}\n").unwrap();
    fs::write(user.join("__init__.py"), "").unwrap();
    fs::write(user.join("static").join("src").join("user.xml"),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<templates xml:space=\"preserve\">\n    <t t-name=\"tpl_user.Use\"><t t-call=\"far.FarTemplate\"/></t>\n</templates>\n").unwrap();
    let js = fx.ws().join("ws_mod").join("static").join("src").join("ws.js");
    let (mut odoo, config) = identity_server(&fx, "dependencies");
    let mut session = crate::common::create_init_session(&mut odoo, config);
    open(&mut session, &js, &fs::read_to_string(&js).unwrap());
    // `far.FarTemplate` of `static template = "far.FarTemplate"`
    let at = lsp_types::TextDocumentPositionParams {
        text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(&js.sanitize()) },
        position: lsp_types::Position { line: 3, character: 26 },
    };
    let _ = DocumentHighlightFeature::get(&mut session, lsp_types::DocumentHighlightParams {
        text_document_position_params: at.clone(),
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    });
    assert!(!loaded(&session, "tpl_user"), "a highlight loads nothing");
    let references = Odoo::handle_references(&mut session, lsp_types::ReferenceParams {
        text_document_position: at,
        context: lsp_types::ReferenceContext { include_declaration: true },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    });
    assert!(loaded(&session, "tpl_user"), "Find References loads the module that spells the template: {references:?}");
}

/// A file that its module does not import (a script) is its own entry also when opening it loads the module.
#[test]
fn test_modules_scope_opened_script_of_unloaded_module() {
    let fx = fixture();
    let script = fx.lib.join("lib_c").join("scripts").join("check.py");
    let text = "def one(a):\n    return a\n\n\none()\n";
    fs::create_dir_all(script.parent().unwrap()).unwrap();
    fs::write(&script, text).unwrap();
    let (mut odoo, config) = server(&fx);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    assert!(!loaded(&session, "lib_c"));
    while session._consume_message().is_some() {}

    open(&mut session, &script, text);

    assert!(loaded(&session, "lib_c"), "opening a file of lib_c should load lib_c");
    assert_eq!(session.sync_odoo.entry_point_mgr.custom_entry_points().len(), 1, "the script is its own entry");
    let path = script.sanitize();
    let published = crate::common::get_diagnostics_for_paths(&mut session, std::slice::from_ref(&path));
    let codes: Vec<_> = published.get(&path).into_iter().flatten().filter_map(|d| d.code.clone()).collect();
    assert_eq!(codes, vec![lsp_types::NumberOrString::String(S!("OLS01007"))], "the script is analysed");
}

/// A module that could not be loaded (its folder was away) is asked for again once it is indexed again.
#[test]
fn test_modules_scope_module_back_on_disk() {
    let fx = fixture();
    let (mut odoo, config) = server(&fx);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let lib_b = fx.lib.join("lib_b");
    let away = fx.lib.parent().unwrap().join("away");
    fs::rename(&lib_b, &away).unwrap();
    // ws_mod refers to the model of lib_b while its folder is away
    let models = fx.ws.join("ws_mod").join("models.py");
    open(&mut session, &models, WS_MOD_MODELS);
    Odoo::handle_did_change(&mut session, DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier { uri: FileMgr::pathname2uri(&models.sanitize()), version: 2 },
        content_changes: vec![TextDocumentContentChangeEvent {
            range: None,
            range_length: None,
            text: WS_MOD_MODELS.replace("'lib.e'", "'lib.b'"),
        }],
    });
    BuildScheduler::process_rebuilds(&mut session, false);
    assert!(!loaded(&session, "lib_b"));

    fs::rename(&away, &lib_b).unwrap();
    let uri = FileMgr::pathname2uri(&lib_b.sanitize()).to_string();
    Odoo::handle_did_create(&mut session, CreateFilesParams { files: vec![FileCreate { uri }] });

    assert!(loaded(&session, "lib_b"), "lib_b is back: the model ws_mod refers to loads it");
}

/// The last module of the workspace is removed: none is unneeded, as a start without one loads all of them.
#[test]
fn test_modules_scope_last_workspace_folder_removed() {
    let fx = fixture();
    let (mut odoo, config) = server(&fx);
    let mut session = crate::common::create_init_session(&mut odoo, config);

    Odoo::handle_did_change_workspace_folders(&mut session, DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: vec![],
            removed: vec![WorkspaceFolder { uri: FileMgr::pathname2uri(&fx.ws.sanitize()), name: S!("ws") }],
        },
    });

    for name in ["ws_mod", "lib_a", "lib_e"] {
        assert!(loaded(&session, name), "{name} should stay loaded");
    }
}

/// The XML ids that the code of a module creates go with the module when it is unloaded.
#[test]
fn test_modules_scope_unloaded_xml_ids() {
    let fx = fixture();
    let code = "from odoo import models\n\n\nclass Base(models.AbstractModel):\n    _inherit = 'base'\n\n\
                \x20   def _make(self):\n        self.env['ir.model.data'].create(\n\
                \x20           {'module': 'base', 'name': 'x_dyn', 'model': 'res.partner', 'res_id': 1})\n";
    write_module(&fx.lib, "lib_dyn", "{'name': 'lib_dyn', 'depends': ['base']}\n", code);
    let manifest = fx.ws2.join("ws_other").join("__manifest__.py");
    fs::write(manifest, "{'name': 'ws_other', 'depends': ['lib_c', 'lib_dyn']}\n").unwrap();
    let (mut odoo, config) = server(&fx);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let known = |session: &SessionInfo| {
        let base = session.sync_odoo.modules.get("base").and_then(|m| m.upgrade(session.st())).expect("base is loaded");
        SyncOdoo::xml_id_is_known(session, base, "x_dyn")
    };
    added_workspace_folder_loads_its_closure(&mut session, &fx);
    assert!(loaded(&session, "lib_dyn") && known(&session), "the code of lib_dyn creates base.x_dyn");

    Odoo::handle_did_change_workspace_folders(&mut session, DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: vec![],
            removed: vec![WorkspaceFolder { uri: FileMgr::pathname2uri(&fx.ws2.sanitize()), name: S!("ws2") }],
        },
    });

    assert!(!loaded(&session, "lib_dyn"));
    assert!(!known(&session), "base.x_dyn went with lib_dyn");
}
