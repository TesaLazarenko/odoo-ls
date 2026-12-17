// workspace/symbol, T4 of docs/work/ts7-followups/PLAN.md:
//
// * the initials of a name (`ResPartner`, `res.partner`, `res_partner`, `HTMLParser` -> `rp`, `hp`) rank after the
//   exact name and the prefix and before a substring; a one-letter query is a prefix, as before;
// * at the same rank a symbol of a file under a workspace folder comes before one of a file outside them, whatever
//   the order the server visits them in, and a foreign symbol of a better rank still comes first;
// * more than MAX_RESULTS foreign matches of one rank do not push out an own symbol that is visited last.
//
// One fixture, in a temp dir, loaded with `modules_scope = "dependencies"` next to a real Odoo (the models of the
// modules that are not loaded come from the module index, which needs it):
//
//   <root>/ws        workspace folder: the own modules
//   <root>/ws_lib    addons path, NOT a workspace folder, and its name starts with the one of `ws` (`/a/b` does not
//                    own `/a/bc`): the foreign modules
//   <root>/ws_lib/lib_o<i>/models   workspace folders inside a module that is not loaded: its models are own
//   <root>/real_own  addons path (the real directory); the workspace folder is `<root>/link_own`, a symlink to it
//
// Every query below is made of letters that Odoo itself hardly uses, so that only the fixture matches it.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use lsp_types::WorkspaceSymbolResponse;
use odoo_ls_server::S;
use odoo_ls_server::core::config::{ConfigEntry, ConfigKey};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::features::workspace_symbols::{MAX_RESULTS, WorkspaceSymbolFeature};
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common;

const N: usize = 4;
const BULK: usize = MAX_RESULTS + 100;

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn module(root: &Path, name: &str, depends: &[String], python: &str, assets: &[(&str, &str)]) {
    let depends = depends.iter().map(|d| format!("'{d}'")).collect::<Vec<_>>().join(", ");
    let assets_list = assets.iter().map(|(file, _)| format!("'{name}/static/src/{file}'")).collect::<Vec<_>>().join(", ");
    let assets = if assets.is_empty() { String::new() } else { format!(", 'assets': {{'web.assets_backend': [{assets_list}]}}") };
    write(root, &format!("{name}/__manifest__.py"), &format!("{{'name': '{name}', 'depends': ['base', {depends}]{assets}}}\n"));
    write(root, &format!("{name}/__init__.py"), "from . import models\n");
    write(root, &format!("{name}/models.py"), python);
}

fn assets(root: &Path, name: &str, files: &[(&str, &str)]) {
    for (file, text) in files {
        write(root, &format!("{name}/static/src/{file}"), text);
    }
}

fn template_file(names: &[String]) -> String {
    let templates = names.iter().map(|n| format!("    <t t-name=\"{n}\"><div/></t>\n")).collect::<String>();
    format!("<templates>\n{templates}</templates>\n")
}

fn model(class: &str, name: &str) -> String {
    format!("class {class}(models.Model):\n    _name = '{name}'\n    _description = '{name}'\n\n")
}

struct Fixture {
    _temp: TempDir,
    ws: PathBuf,
    lib: PathBuf,
    real_own: PathBuf,
    link_own: PathBuf,
}

fn fixture() -> Fixture {
    let temp = TempDir::new().unwrap();
    // canonical: on macOS the temp dir is behind a symlink
    let root = fs::canonicalize(temp.path()).unwrap();
    let (ws, lib) = (root.join("ws"), root.join("ws_lib"));
    let none: &[String] = &[];

    // --- foreign, loaded (dependencies of ws_main) ---
    let mut ws_main_depends = vec![];
    // own before foreign: classes
    for i in 1..=N {
        let name = format!("lib_c{i}");
        module(&lib, &name, none, &format!("class Zqcfor{i}:\n    pass\n"), &[]);
        ws_main_depends.push(name);
    }
    // own before foreign: OWL templates
    for i in 1..=N {
        let name = format!("lib_t{i}");
        let xml = template_file(&[format!("zqt.for{i}")]);
        module(&lib, &name, none, "", &[("t.xml", &xml)]);
        assets(&lib, &name, &[("t.xml", &xml)]);
        ws_main_depends.push(name);
    }
    // more than MAX_RESULTS foreign matches of one rank
    let bulk = (0..BULK).map(|i| format!("class Zqbulk{i:04}:\n    pass\n")).collect::<Vec<_>>().join("\n");
    module(&lib, "lib_bulk", none, &bulk, &[]);
    ws_main_depends.push(S!("lib_bulk"));
    // a better foreign rank before a worse own one, and the guard on the set of symbols
    let guard_xml = template_file(&[S!("zqg.t")]);
    module(&lib, "lib_g", none, "class Zqgfor:\n    pass\n\n\nclass Zqrfoo:\n    pass\n\n\nclass Xzqrx:\n    pass\n", &[("g.xml", &guard_xml)]);
    assets(&lib, "lib_g", &[("g.xml", &guard_xml)]);
    ws_main_depends.push(S!("lib_g"));

    // --- foreign, not loaded: only the module index knows their models ---
    for i in 1..=N {
        module(&lib, &format!("lib_f{i}"), none, &format!("from odoo import models\n\n\n{}", model("F", &format!("zqm.fa{i}"))), &[]);
    }
    module(&lib, "lib_ug", none, &format!("from odoo import models\n\n\n{}", model("G", "zqg.fm")), &[]);
    // --- not loaded, and with their models in a workspace folder (a subfolder of the module is opened) ---
    for i in 1..=N {
        let name = format!("lib_o{i}");
        write(&lib, &format!("{name}/__manifest__.py"), &format!("{{'name': '{name}', 'depends': ['base']}}\n"));
        write(&lib, &format!("{name}/__init__.py"), "from . import models\n");
        write(&lib, &format!("{name}/models/__init__.py"), "from . import m\n");
        write(&lib, &format!("{name}/models/m.py"), &format!("from odoo import models\n\n\n{}", model("O", &format!("zqm.oa{i}"))));
    }

    // --- own ---
    for i in 1..=N {
        module(&ws, &format!("ws_c{i}"), none, &format!("class Zqcown{i}:\n    pass\n"), &[]);
    }
    let own_xml = template_file(&(1..=N).map(|i| format!("zqt.own{i}")).chain([S!("atqv.x"), S!("qv.vault"), S!("zqg.own")]).collect::<Vec<_>>());
    let own_js = "/** @odoo-module **/\n\nexport class Zqbulkjs {}\n\nexport class Zqgjs {}\n";
    let mut python = S!("from odoo import models\n\n\n");
    // initials: classes, models with dots, names with underscores, an acronym
    for class in ["Q", "Qv", "Qvfoo", "QuickVault", "Aqvb", "AQuick", "XMLQueue", "Axqb", "Zqgown", "Yzqrz", "Zxqxrx"] {
        python.push_str(&format!("class {class}:\n    pass\n\n\n"));
    }
    python.push_str(&model("Mq1", "quick.vault"));
    python.push_str(&model("Mq2", "aqvb.thing"));
    python.push_str("def quick_vault_fn():\n    pass\n\n\ndef aqvb_fn():\n    pass\n");
    module(&ws, "ws_main", &ws_main_depends, &python, &[("own.js", own_js), ("own.xml", &own_xml)]);
    assets(&ws, "ws_main", &[("own.js", own_js), ("own.xml", &own_xml)]);
    // --- own, in a workspace folder that is a symlink to the addons path ---
    let (real_own, link_own) = (root.join("real_own"), root.join("link_own"));
    module(&lib, "lib_ln", none, "class Zqlnkfor1:\n    pass\n\n\nclass Zqlnkfor2:\n    pass\n", &[]);
    module(&real_own, "ln_main", &[S!("lib_ln")], "class Zqlnkown1:\n    pass\n\n\nclass Zqlnkown2:\n    pass\n", &[]);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real_own, &link_own).unwrap();
    Fixture { _temp: temp, ws, lib, real_own, link_own }
}

fn server(fx: &Fixture) -> (SyncOdoo, ConfigEntry) {
    let (mut odoo, mut config) = common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [fx.lib.sanitize(), fx.ws.sanitize(), fx.real_own.sanitize()]);
    config.set_str(ConfigKey::ModulesScope, S!("dependencies"));
    let file_mgr = &mut odoo.file_mgr;
    let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
    file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&fx.ws.sanitize()));
    file_mgr.add_workspace_folder(S!("link_own"), FileMgr::pathname2uri(&fx.link_own.sanitize()));
    for i in 1..=N {
        let own_models = fx.lib.join(format!("lib_o{i}")).join("models");
        file_mgr.add_workspace_folder(format!("own_models_{i}"), FileMgr::pathname2uri(&own_models.sanitize()));
    }
    (odoo, config)
}

fn search(session: &mut SessionInfo, query: &str) -> Vec<String> {
    let response = WorkspaceSymbolFeature::get_workspace_symbols(session, query.to_string()).unwrap();
    let Some(WorkspaceSymbolResponse::Nested(symbols)) = response else { panic!("expected a nested workspace symbol response") };
    symbols.into_iter().map(|symbol| symbol.name).collect()
}

fn position(names: &[String], name: &str) -> Option<usize> {
    names.iter().position(|n| n == name)
}

/// `first` is in the results and `later` is not before it (it may have been cut by the limit).
fn assert_before(names: &[String], first: &str, later: &str, query: &str) {
    let shown = || names.iter().filter(|n| n.to_ascii_lowercase().contains(&query[..1])).take(30).collect::<Vec<_>>();
    let a = position(names, first).unwrap_or_else(|| panic!("`{first}` is not in the results of `{query}`: {:?}", shown()));
    if let Some(b) = position(names, later) {
        assert!(a < b, "`{first}` (at {a}) should come before `{later}` (at {b}) for `{query}`: {:?}", shown());
    }
}

fn assert_all_before(names: &[String], firsts: &[String], laters: &[String], query: &str) {
    let last_first = firsts.iter().map(|n| position(names, n).unwrap_or_else(|| panic!("`{n}` is not in the results of `{query}`: {names:?}"))).max().unwrap();
    let first_later = laters.iter().map(|n| position(names, n).unwrap_or_else(|| panic!("`{n}` is not in the results of `{query}`: {names:?}"))).min().unwrap();
    assert!(last_first < first_later, "own symbols {firsts:?} should all come before foreign ones {laters:?} for `{query}`: {names:?}");
}

fn numbered(prefix: &str, suffix: &str) -> Vec<String> {
    (1..=N).map(|i| format!("{prefix}{i}{suffix}")).collect()
}

// ------------------------------------------------------------------ initials

fn test_initials_of_a_class_come_before_a_substring(session: &mut SessionInfo) {
    let names = search(session, "qv");
    assert_before(&names, "QuickVault", "Aqvb", "qv");
    let names = search(session, "xq");
    assert_before(&names, "XMLQueue", "Axqb", "xq");
}

fn test_initials_of_an_acronym_split_before_a_lower_case_letter(session: &mut SessionInfo) {
    // `XMLQueue`: XML, Queue -> `xq`; the query is also in `Axqb`, inside a word
    let names = search(session, "xq");
    assert_before(&names, "XMLQueue", "Axqb", "xq");
}

fn test_initials_of_a_model_name_with_dots(session: &mut SessionInfo) {
    // `quick.vault` -> `qv`; `aqvb.thing` only contains it
    let names = search(session, "qv");
    assert_before(&names, "\"quick.vault\"", "\"aqvb.thing\"", "qv");
}

fn test_initials_of_a_name_with_underscores(session: &mut SessionInfo) {
    let names = search(session, "qv");
    assert_before(&names, "quick_vault_fn", "aqvb_fn", "qv");
}

fn test_initials_of_a_template_count_its_prefix(session: &mut SessionInfo) {
    // `template.qv.vault` -> `tqv` (the prefix is a word); `template.atqv.x` only contains it
    let names = search(session, "tqv");
    assert_before(&names, "template.qv.vault", "template.atqv.x", "tqv");
}

/// Green before and after: the exact name, the prefix and the substring keep their order.
fn test_exact_and_prefix_stay_before_initials_and_substring(session: &mut SessionInfo) {
    let names = search(session, "qv");
    let exact = position(&names, "Qv").expect("exact match `Qv`");
    let prefix = position(&names, "Qvfoo").expect("prefix match `Qvfoo`");
    let substring = position(&names, "Aqvb");
    assert!(exact < prefix, "exact `Qv` ({exact}) before prefix `Qvfoo` ({prefix})");
    if let Some(substring) = substring {
        assert!(prefix < substring, "prefix `Qvfoo` ({prefix}) before substring `Aqvb` ({substring})");
    }
    if let Some(initials) = position(&names, "QuickVault") {
        assert!(prefix < initials, "prefix `Qvfoo` ({prefix}) before initials `QuickVault` ({initials})");
    }
}

/// Green before and after: one letter is a prefix, not initials; `AQuick` (initials `aq`) only contains `q`.
fn test_one_letter_query_is_a_prefix(session: &mut SessionInfo) {
    let names = search(session, "q");
    let exact = position(&names, "Q").expect("exact match `Q`");
    for prefix in ["Qv", "Qvfoo", "QuickVault"] {
        let at = position(&names, prefix).unwrap_or_else(|| panic!("prefix match `{prefix}` of `q`"));
        assert!(exact < at, "exact `Q` before `{prefix}`");
        for substring in ["Aqvb", "AQuick"] {
            if let Some(later) = position(&names, substring) {
                assert!(at < later, "prefix `{prefix}` ({at}) before substring `{substring}` ({later})");
            }
        }
    }
}

// ------------------------------------------------------- own before foreign

fn test_own_class_comes_before_foreign_of_the_same_rank(session: &mut SessionInfo) {
    let names = search(session, "zqc");
    assert_all_before(&names, &numbered("Zqcown", ""), &numbered("Zqcfor", ""), "zqc");
}

fn test_own_model_of_a_module_not_loaded_comes_before_foreign_of_the_same_rank(session: &mut SessionInfo) {
    let names = search(session, "zqm");
    let own: Vec<String> = (1..=N).map(|i| format!("\"zqm.oa{i}\"")).collect();
    let foreign: Vec<String> = (1..=N).map(|i| format!("\"zqm.fa{i}\"")).collect();
    assert_all_before(&names, &own, &foreign, "zqm");
}

fn test_own_owl_template_comes_before_foreign_of_the_same_rank(session: &mut SessionInfo) {
    let names = search(session, "template.zqt");
    let own: Vec<String> = (1..=N).map(|i| format!("template.zqt.own{i}")).collect();
    let foreign: Vec<String> = (1..=N).map(|i| format!("template.zqt.for{i}")).collect();
    assert_all_before(&names, &own, &foreign, "template.zqt");
}

fn test_own_js_symbol_visited_last_is_kept_among_more_than_the_limit_of_foreign_matches(session: &mut SessionInfo) {
    let names = search(session, "zqbulk");
    assert_eq!(names.len(), MAX_RESULTS, "{BULK} foreign matches and one own: the limit applies");
    assert_eq!(names.first().map(String::as_str), Some("Zqbulkjs"), "the own symbol is first among the same rank, not cut off");
}

/// The workspace folder is a symlink and the addons path is the real directory (the server resolves the latter): the
/// files of the folder are still own.
#[cfg(unix)]
fn test_own_symbols_of_a_workspace_folder_opened_through_a_symlink_come_first(session: &mut SessionInfo) {
    let names = search(session, "zqlnk");
    let own = vec![S!("Zqlnkown1"), S!("Zqlnkown2")];
    let foreign = vec![S!("Zqlnkfor1"), S!("Zqlnkfor2")];
    assert_all_before(&names, &own, &foreign, "zqlnk");
}

// ------------------------------------------------------------------- guards

/// Green before and after: a better foreign rank is not overtaken by a worse own one.
fn test_foreign_of_a_better_rank_stays_before_own_of_a_worse_one(session: &mut SessionInfo) {
    let names = search(session, "zqr");
    let at = |name: &str| position(&names, name).unwrap_or_else(|| panic!("`{name}` is not in the results of `zqr`: {names:?}"));
    // foreign prefix, foreign substring, own substring, own scattered letters
    assert!(at("Zqrfoo") < at("Yzqrz"), "foreign prefix before own substring");
    assert!(at("Xzqrx") < at("Zxqxrx"), "foreign substring before own scattered letters");
    assert!(at("Yzqrz") < at("Zxqxrx"), "own substring before own scattered letters");
}

/// Green before and after: below the limit nothing is dropped, so the set of symbols does not depend on the order.
fn test_below_the_limit_every_match_is_returned_once(session: &mut SessionInfo) {
    let names = search(session, "zqg");
    assert!(names.len() < MAX_RESULTS, "the query must stay below the limit: {}", names.len());
    let found: HashSet<&str> = names.iter().map(String::as_str).collect();
    assert_eq!(found.len(), names.len(), "duplicates in {names:?}");
    for expected in ["Zqgown", "Zqgfor", "Zqgjs", "\"zqg.fm\"", "template.zqg.t", "template.zqg.own"] {
        assert!(found.contains(expected), "`{expected}` is missing from the results of `zqg`: {names:?}");
    }
}

type Case = (&'static str, fn(&mut SessionInfo));

/// One server for all the cases (loading Odoo takes seconds); a failing case does not hide the others, and its
/// panic message above names the assertion.
#[test]
fn test_workspace_symbol_initials_and_own_first() {
    let fx = fixture();
    let (mut odoo, config) = server(&fx);
    let mut session = common::create_init_session(&mut odoo, config);
    let mut cases: Vec<Case> = vec![
        ("test_initials_of_a_class_come_before_a_substring", test_initials_of_a_class_come_before_a_substring),
        ("test_initials_of_an_acronym_split_before_a_lower_case_letter", test_initials_of_an_acronym_split_before_a_lower_case_letter),
        ("test_initials_of_a_model_name_with_dots", test_initials_of_a_model_name_with_dots),
        ("test_initials_of_a_name_with_underscores", test_initials_of_a_name_with_underscores),
        ("test_initials_of_a_template_count_its_prefix", test_initials_of_a_template_count_its_prefix),
        ("test_exact_and_prefix_stay_before_initials_and_substring", test_exact_and_prefix_stay_before_initials_and_substring),
        ("test_one_letter_query_is_a_prefix", test_one_letter_query_is_a_prefix),
        ("test_own_class_comes_before_foreign_of_the_same_rank", test_own_class_comes_before_foreign_of_the_same_rank),
        ("test_own_model_of_a_module_not_loaded_comes_before_foreign_of_the_same_rank", test_own_model_of_a_module_not_loaded_comes_before_foreign_of_the_same_rank),
        ("test_own_owl_template_comes_before_foreign_of_the_same_rank", test_own_owl_template_comes_before_foreign_of_the_same_rank),
        ("test_own_js_symbol_visited_last_is_kept_among_more_than_the_limit_of_foreign_matches", test_own_js_symbol_visited_last_is_kept_among_more_than_the_limit_of_foreign_matches),
        ("test_foreign_of_a_better_rank_stays_before_own_of_a_worse_one", test_foreign_of_a_better_rank_stays_before_own_of_a_worse_one),
        ("test_below_the_limit_every_match_is_returned_once", test_below_the_limit_every_match_is_returned_once),
    ];
    #[cfg(unix)]
    cases.push(("test_own_symbols_of_a_workspace_folder_opened_through_a_symlink_come_first", test_own_symbols_of_a_workspace_folder_opened_through_a_symlink_come_first));
    let mut failed = vec![];
    common::run_no_fail_fast(cases, |(name, case)| {
        eprintln!("--- case {name}");
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| case(&mut session))).is_err() {
            failed.push(name);
        }
    });
    assert!(failed.is_empty(), "failed cases: {failed:?}");
}
