//! Package F, steps F-5 to F-7 (docs/work/js-impl/DESIGN-FG.md): registry keys in workspace symbols, tour names in Python
//! (`self.start_tour("/odoo", "name")`), and the client action `tag` in a Python dict.
//!
//! * `test_f5_*`: the keys of the registries in workspace symbols (container = category, test files left out, nothing
//!   scanned for a module that is not loaded);
//! * `test_f6_*`: definition, hover, completion and references of the tour name of `start_tour`, argument 1 or the keyword
//!   `tour_name`, also for tours that a helper registers (`registerWebsitePreviewTour`, `registerThemeHomepageTour`,
//!   `registerBackendAndFrontendTour`);
//! * `test_f7_*`: the same for the value of `"tag"` in a dict that also has `"type": "ir.actions.client"`.
//!
//! The addon `module_pk` (depends on `web`) is written into a temporary root; the keys of `web` are Odoo's own, read from
//! `COMMUNITY_PATH`. Nothing is written into an Odoo tree.
#![allow(dead_code)]

use std::fs;
use std::path::Path;

use lsp_types::{Location, OneOf, Position, WorkspaceSymbolResponse};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::features::workspace_symbols::WorkspaceSymbolFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::fg_support::*;
use crate::js_owl_helpers::edit::*;
use crate::registry_support::{labels, loaded, offered, Offered};

const TOUR_UTILS_JS: &str = r#"/** @odoo-module **/
export function registerWebsitePreviewTour(name, options, steps) {}
export function registerThemeHomepageTour(name, steps) {}
export function registerBackendAndFrontendTour(name, options, steps) {}
export function registerOtherTour(name, steps) {}
"#;

const SRC_TOUR_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("web_tour.tours").add("pk_src_tour", {
    url: "/odoo",
    steps: () => [],
});
"#;

const TOURS_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("web_tour.tours").add("pk_tour", {
    url: "/odoo",
    steps: () => [],
});
registry.category("web_tour.tours").add("pk_second_tour", {
    url: "/odoo",
    steps: () => [],
});
registry.category("web_tour.tours").add("pk_url_tour", {
    url: "/odoo",
    steps: () => [],
});
"#;

const HELPER_TOURS_JS: &str = r#"/** @odoo-module **/
import { registerWebsitePreviewTour, registerThemeHomepageTour, registerBackendAndFrontendTour, registerOtherTour } from "@module_pk/tours/tour_utils";

registerWebsitePreviewTour("pk_preview_tour", { url: "/" }, () => []);
registerThemeHomepageTour("pk_theme_tour", () => []);
registerBackendAndFrontendTour("pk_both_tour", {}, () => []);
registerOtherTour("pk_other_helper_tour", () => []);
registerWebsitePreviewTour(computeName(), { url: "/" }, () => []);
"#;

const NOT_TOURS_JS: &str = r#"/** @odoo-module **/
function registerThemeHomepageTour(name, steps) {}

registerThemeHomepageTour("pk_local_not_a_tour", () => []);

export function later(registerWebsitePreviewTour) {
    registerWebsitePreviewTour("pk_nested_tour", { url: "/" }, () => []);
}
"#;

const ACTIONS_JS: &str = r#"/** @odoo-module **/
import { Component } from "@odoo/owl";
import { registry } from "@web/core/registry";

class PkClientAction extends Component {}
registry.category("actions").add("pk_client_action", PkClientAction);
"#;

const FIELDS_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("fields").add("pk_sym_field", {});
registry.category("services").add("pk_sym_svc", { start() { return {}; } });
"#;

const SYM_TESTS_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("fields").add("pk_sym_test_only", {});
"#;

const TOURS_PY: &str = r#"from odoo.tests import HttpCase


class PkTours(HttpCase):
    def test_plain(self):
        self.start_tour("/odoo", "pk_tour")

    def test_keyword(self):
        self.start_tour("/odoo", tour_name="pk_second_tour")

    def test_helper(self):
        self.start_tour("/odoo", "pk_preview_tour", login="admin")

    def test_theme(self):
        self.start_tour("/odoo", "pk_theme_tour")

    def test_both(self):
        self.start_tour("/odoo", "pk_both_tour")

    def test_src(self):
        self.start_tour("/odoo", "pk_src_tour")

    def test_missing(self):
        self.start_tour("/odoo", "pk_nonexistent_tour")

    def test_url_position(self):
        self.start_tour("pk_url_tour", "pk_second_tour")

    def test_other_method(self):
        self.other_method("/odoo", "pk_tour")

    def test_variable(self):
        name = "pk_tour"
        self.start_tour("/odoo", name)

    def test_local_helper(self):
        self.start_tour("/odoo", "pk_local_not_a_tour")

    def test_nested(self):
        self.start_tour("/odoo", "pk_nested_tour")

    def test_other_helper(self):
        self.start_tour("/odoo", "pk_other_helper_tour")
"#;

const ACTIONS_PY: &str = r#"from odoo import models


class PkActions(models.Model):
    _name = 'pk.actions'
    _description = 'Pk actions'

    def action_notify(self):
        return {"type": "ir.actions.client", "tag": "display_notification", "params": {"message": "x"}}

    def action_own(self):
        return {'type': 'ir.actions.client', 'tag': 'pk_client_action'}

    def action_reversed(self):
        return {"tag": "pk_client_action", "type": "ir.actions.client"}

    def action_unknown(self):
        return {"type": "ir.actions.client", "tag": "pk_unknown_action"}

    def action_window(self):
        return {"type": "ir.actions.act_window", "tag": "display_notification"}

    def action_no_type(self):
        return {"tag": "display_notification"}
"#;

fn scratch_py(body: &str) -> String {
    format!(
        "from odoo import models
from odoo.tests import HttpCase


class PkScratch(HttpCase):
    def run_it(self):
{body}
"
    )
}

fn write_addon(root: &Path) {
    write_module(root, "module_pk", &["web"], &[]);
    write(root, "module_pk/__init__.py", "from . import models\n");
    write(root, "module_pk/models/__init__.py", "from . import pk_tours\nfrom . import pk_actions\nfrom . import pk_scratch\n");
    write(root, "module_pk/models/pk_tours.py", TOURS_PY);
    write(root, "module_pk/models/pk_actions.py", ACTIONS_PY);
    write(root, "module_pk/models/pk_scratch.py", &scratch_py("        pass"));
    write(root, "module_pk/static/src/tours/tour_utils.js", TOUR_UTILS_JS);
    write(root, "module_pk/static/src/js/pk_src_tour.js", SRC_TOUR_JS);
    write(root, "module_pk/static/src/client_actions.js", ACTIONS_JS);
    write(root, "module_pk/static/src/fields.js", FIELDS_JS);
    write(root, "module_pk/static/tests/tours/pk_tour.js", TOURS_JS);
    write(root, "module_pk/static/tests/tours/helper_tours.js", HELPER_TOURS_JS);
    write(root, "module_pk/static/tests/tours/not_tours.js", NOT_TOURS_JS);
    write(root, "module_pk/static/tests/sym_tests.js", SYM_TESTS_JS);
}

fn pk(rig: &crate::registry_support::Rig, relative: &str) -> String {
    rig.path(&format!("module_pk/{relative}"))
}

/// `(path, line)` of the line of `needle` in a file of the `web` module of Odoo
fn web_line(relative: &str, needle: &str) -> (String, u32) {
    let community = std::env::var("COMMUNITY_PATH").expect("COMMUNITY_PATH");
    let path = Path::new(&community).join("addons/web/static/src").join(relative);
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let offset = text.find(needle).unwrap_or_else(|| panic!("{needle:?} not found in {}", path.display()));
    (path.sanitize(), position_of_offset(&text, offset).line)
}

fn at_line(doc: &Doc, snippet: &str) -> (String, u32) {
    (doc.path.clone(), doc.line(snippet))
}

// ———————————————————————————————————————————————— F-5 ————————————————————————————————————————————————————————————

fn symbols(session: &mut SessionInfo, query: &str) -> Vec<(String, Option<String>, String, Option<u32>)> {
    let response = WorkspaceSymbolFeature::get_workspace_symbols(session, query.to_string()).ok().flatten();
    let Some(WorkspaceSymbolResponse::Nested(found)) = response else { return vec![] };
    found.into_iter().map(|s| {
        let (path, line) = match s.location {
            OneOf::Left(Location { uri, range }) => (FileMgr::uri2pathname(uri.as_str()), Some(range.start.line)),
            OneOf::Right(location) => (FileMgr::uri2pathname(location.uri.as_str()), None),
        };
        (s.name, s.container_name, path, line)
    }).collect()
}

#[test]
/// F-5: workspace symbols list the keys of the registries: the symbol is named by the key, its container is the category, it
/// opens the `.add` line; the keys of test files are not listed; Odoo's own keys are (`many2one_avatar`, `fields`).
fn test_f5_registry_keys_in_workspace_symbols() {
    let rig = rig(false);
    write_addon(&rig.root);
    fg_start!(rig, odoo, session, events);
    let fields_js = Doc::unopened(&pk(&rig, "static/src/fields.js"));
    let mut r = Report::default();
    r.check("a key of the module: category as container, the line of the `.add`", || {
        let found = symbols(&mut session, "pk_sym_field");
        let hit = found.iter().find(|(name, ..)| name.contains("pk_sym_field")).unwrap_or_else(|| panic!("no symbol for pk_sym_field in {found:?}"));
        assert_eq!(hit.1.as_deref(), Some("fields"), "container of {hit:?}");
        assert_eq!(hit.2, fields_js.path, "file of {hit:?}");
        if let Some(line) = hit.3 {
            assert_eq!(line, fields_js.line("add(\"pk_sym_field\""), "line of {hit:?}");
        }
    });
    r.check("a service: container `services`", || {
        let found = symbols(&mut session, "pk_sym_svc");
        let hit = found.iter().find(|(name, ..)| name.contains("pk_sym_svc")).unwrap_or_else(|| panic!("no symbol for pk_sym_svc in {found:?}"));
        assert_eq!(hit.1.as_deref(), Some("services"), "container of {hit:?}");
    });
    r.check("the key of a test file is not listed", || {
        let found = symbols(&mut session, "pk_sym_test_only");
        assert!(!found.iter().any(|(name, ..)| name.contains("pk_sym_test_only")), "listed: {found:?}");
    });
    r.check("a key of Odoo: `many2one_avatar` in `fields`, at its `.add` line", || {
        let (path, line) = web_line("views/fields/many2one_avatar/many2one_avatar_field.js", "registry.category(\"fields\").add(\"many2one_avatar\"");
        let found = symbols(&mut session, "many2one_avatar");
        let hit = found.iter().find(|(name, container, file, _)| name.contains("many2one_avatar") && !name.contains("many2one_avatar_") && container.as_deref() == Some("fields") && *file == path)
            .unwrap_or_else(|| panic!("no symbol of `fields` in {path} among {} symbols: {:?}", found.len(), &found[..found.len().min(10)]));
        if let Some(l) = hit.3 {
            assert_eq!(l, line, "line of {hit:?}");
        }
    });
    r.finish("registry keys in workspace symbols");
}

#[test]
/// F-5: a query does not start the scan of the modules that are not loaded (F-1): a key that only an unloaded module
/// registers is not listed, and the module stays unloaded.
fn test_f5_workspace_symbols_do_not_scan_unloaded_modules() {
    let rig = rig(false);
    write_addon(&rig.root);
    let (_far_temp, far) = extra_root();
    write_module(&far, "module_pk_unl", &["web"], &[]);
    write(&far, "module_pk_unl/static/src/unl.js", "/** @odoo-module **/
import { registry } from \"@web/core/registry\";

registry.category(\"fields\").add(\"pk_unl_key\", {});
");
    fg_start!(rig, odoo, session, events, true, &[far.as_path()], &[]);
    let mut r = Report::default();
    r.check("the key of the loaded module is listed", || {
        let found = symbols(&mut session, "pk_sym_field");
        assert!(found.iter().any(|(name, ..)| name.contains("pk_sym_field")), "no symbol for pk_sym_field: {found:?}");
    });
    r.check("the key of the unloaded module is not, and its module stays unloaded", || {
        let found = symbols(&mut session, "pk_unl_key");
        assert!(!found.iter().any(|(name, ..)| name.contains("pk_unl_key")), "listed: {found:?}");
        assert!(!loaded(&session, "module_pk_unl"), "the query loaded module_pk_unl");
    });
    r.finish("workspace symbols and unloaded modules");
}

// ———————————————————————————————————————————————— F-6 ————————————————————————————————————————————————————————————

fn has(items: &[Offered], name: &str) -> bool {
    items.iter().any(|i| i.label == name)
}

#[track_caller]
fn offers(items: &[Offered], names: &[&str]) {
    let missing: Vec<&&str> = names.iter().filter(|n| !has(items, n)).collect();
    assert!(missing.is_empty(), "completion lacks {missing:?}, offers {} items: {:?}", items.len(), &labels(items)[..items.len().min(30)]);
}

#[track_caller]
fn offers_not(items: &[Offered], names: &[&str]) {
    let offered: Vec<&&str> = names.iter().filter(|n| has(items, n)).collect();
    assert!(offered.is_empty(), "completion offers {offered:?} ({} items)", items.len());
}

#[track_caller]
fn goes_to(session: &mut SessionInfo, doc: &Doc, position: Position, target: (String, u32)) {
    let found = definitions_at(session, doc, position);
    assert!(found.contains(&target), "definitions at {position:?} of {} are {found:?}, expected {target:?}", doc.path);
}

/// No definition, and no hover that speaks of a registry (Python's own hover of a string literal, `str`, stays)
#[track_caller]
fn goes_nowhere(session: &mut SessionInfo, doc: &Doc, position: Position) {
    let found = definitions_at(session, doc, position);
    assert!(found.is_empty(), "definitions at {position:?} of {} are {found:?}, expected none", doc.path);
    if let Some(hover) = hover_at(session, doc, position) {
        for word in ["web_tour", "actions", "registry", "module_pk"] {
            assert!(!hover.contains(word), "hover at {position:?} of {} speaks of {word:?}: {hover:?}", doc.path);
        }
    }
}

#[test]
/// F-6, definition and hover: the tour name of `start_tour`, argument 1 or the keyword `tour_name`, goes to the
/// `registry.category("web_tour.tours").add("name"` line, or to the call of the helper that registers it; nothing for a url
/// (argument 0), another method, a variable, a name no one registers, a function of that name that is not imported, a helper
/// call that is not at the top level, or a helper that is not one of the three.
fn test_f6_tour_names_definition_and_hover() {
    let rig = rig(true);
    write_addon(&rig.root);
    fg_start!(rig, odoo, session, events);
    let py = Doc::open(&mut session, &pk(&rig, "models/pk_tours.py"));
    let tours = Doc::unopened(&pk(&rig, "static/tests/tours/pk_tour.js"));
    let helpers = Doc::unopened(&pk(&rig, "static/tests/tours/helper_tours.js"));
    let src_tour = Doc::unopened(&pk(&rig, "static/src/js/pk_src_tour.js"));
    let mut r = Report::default();
    r.check("argument 1: the `.add` of the tour", || {
        goes_to(&mut session, &py, py.at("self.start_tour(\"/odoo\", \"pk_|tour\")"), at_line(&tours, "add(\"pk_tour\""));
    });
    r.check("the keyword `tour_name`", || {
        goes_to(&mut session, &py, py.at("tour_name=\"pk_|second_tour\""), at_line(&tours, "add(\"pk_second_tour\""));
    });
    r.check("a tour in `static/src`", || {
        goes_to(&mut session, &py, py.at("\"pk_|src_tour\""), at_line(&src_tour, "add(\"pk_src_tour\""));
    });
    r.check("the three helpers: the line of the call that registers the tour", || {
        goes_to(&mut session, &py, py.at("\"pk_|preview_tour\""), at_line(&helpers, "registerWebsitePreviewTour(\"pk_preview_tour\""));
        goes_to(&mut session, &py, py.at("\"pk_|theme_tour\""), at_line(&helpers, "registerThemeHomepageTour(\"pk_theme_tour\""));
        goes_to(&mut session, &py, py.at("\"pk_|both_tour\""), at_line(&helpers, "registerBackendAndFrontendTour(\"pk_both_tour\""));
    });
    r.check("hover: the key and its category", || {
        expect_hover(&mut session, &py, py.at("self.start_tour(\"/odoo\", \"pk_|tour\")"), "pk_tour");
        expect_hover(&mut session, &py, py.at("self.start_tour(\"/odoo\", \"pk_|tour\")"), "web_tour.tours");
        expect_hover(&mut session, &py, py.at("\"pk_|preview_tour\""), "pk_preview_tour");
    });
    r.check("no answer: argument 0 (the url), another method, a variable", || {
        goes_nowhere(&mut session, &py, py.at("self.start_tour(\"pk_|url_tour\""));
        goes_nowhere(&mut session, &py, py.at("self.other_method(\"/odoo\", \"pk_|tour\")"));
        goes_nowhere(&mut session, &py, py.at("name = \"pk_|tour\""));
    });
    r.check("no answer: a tour that no one registers", || {
        goes_nowhere(&mut session, &py, py.at("\"pk_non|existent_tour\""));
    });
    r.check("no answer: a local function of the name of a helper, a call that is not at the top level, another helper", || {
        goes_nowhere(&mut session, &py, py.at("\"pk_local|_not_a_tour\""));
        goes_nowhere(&mut session, &py, py.at("\"pk_nested|_tour\""));
        goes_nowhere(&mut session, &py, py.at("\"pk_other_helper|_tour\""));
    });
    r.finish("tour names, definition and hover");
}

#[test]
/// F-6, completion: `start_tour("/odoo", "pk_|")` and `tour_name="pk_|"` list the tours (also the ones that helpers register), with
/// a text edit over the string; not for the url, another method, or a tour that no one registers; not the keys of other
/// categories.
fn test_f6_tour_names_completion() {
    let rig = rig(true);
    write_addon(&rig.root);
    fg_start!(rig, odoo, session, events);
    let mut scratch = Doc::open(&mut session, &pk(&rig, "models/pk_scratch.py"));
    let mut r = Report::default();
    let complete = |session: &mut SessionInfo, scratch: &mut Doc, body: &str| -> (Vec<Offered>, Position) {
        let position = scratch.set_marked(session, &scratch_py(body), &['|'])[0];
        (offered(session, scratch, position), position)
    };
    r.check("argument 1: the tours of the module, of its helpers, in `static/src` and in tests", || {
        let (items, cursor) = complete(&mut session, &mut scratch, "        self.start_tour(\"/odoo\", \"pk_|\")");
        offers(&items, &["pk_tour", "pk_second_tour", "pk_url_tour", "pk_src_tour", "pk_preview_tour", "pk_theme_tour", "pk_both_tour"]);
        offers_not(&items, &["pk_local_not_a_tour", "pk_nested_tour", "pk_other_helper_tour", "pk_sym_field", "pk_client_action", "orm", "notification"]);
        let item = items.iter().find(|i| i.label == "pk_tour").unwrap();
        let (range, text) = item.edit.as_ref().expect("a text edit over the string");
        assert_eq!(range.start, Position::new(cursor.line, cursor.character - 3), "the edit starts where the string content starts");
        assert!(range.end.line == cursor.line && range.end.character >= cursor.character, "the edit ends before the cursor: {range:?}");
        assert_eq!(text, "pk_tour");
    });
    r.check("the keyword `tour_name`", || {
        let (items, _) = complete(&mut session, &mut scratch, "        self.start_tour(\"/odoo\", tour_name=\"pk_|\")");
        offers(&items, &["pk_tour", "pk_preview_tour"]);
    });
    r.check("an empty string offers the tours too", || {
        let (items, _) = complete(&mut session, &mut scratch, "        self.start_tour(\"/odoo\", \"|\")");
        offers(&items, &["pk_tour", "pk_second_tour"]);
    });
    r.check("not at argument 0 (the url), not for another method", || {
        let (items, _) = complete(&mut session, &mut scratch, "        self.start_tour(\"pk_|\", \"x\")");
        offers_not(&items, &["pk_tour", "pk_second_tour", "pk_preview_tour"]);
        let (items, _) = complete(&mut session, &mut scratch, "        self.other_method(\"/odoo\", \"pk_|\")");
        offers_not(&items, &["pk_tour", "pk_second_tour", "pk_preview_tour"]);
    });
    r.finish("tour names, completion");
}

#[test]
/// F-6, references: from the `.add` of a tour (JS) the call of `start_tour` is listed, and from the call the `.add` and the
/// other calls; the url argument, another method and a variable are not uses.
fn test_f6_tour_names_references() {
    let rig = rig(true);
    write_addon(&rig.root);
    fg_start!(rig, odoo, session, events);
    let py = Doc::open(&mut session, &pk(&rig, "models/pk_tours.py"));
    let tours = Doc::open(&mut session, &pk(&rig, "static/tests/tours/pk_tour.js"));
    let mut r = Report::default();
    let lines = |found: Vec<(String, u32, u32)>| -> Vec<(String, u32)> { found.into_iter().map(|(p, l, _)| (p, l)).collect() };
    r.check("from the JS side: the add and the call, not the lookalikes", || {
        let found = lines(references_at(&mut session, &tours, tours.at("add(\"|pk_tour\"")));
        for site in [at_line(&tours, "add(\"pk_tour\""), at_line(&py, "self.start_tour(\"/odoo\", \"pk_tour\")")] {
            assert!(found.contains(&site), "references lack {site:?}: {found:?}");
        }
        for snippet in ["self.other_method(\"/odoo\", \"pk_tour\")", "name = \"pk_tour\"", "self.start_tour(\"pk_url_tour\""] {
            let site = at_line(&py, snippet);
            assert!(!found.contains(&site), "references hold {snippet:?}: {found:?}");
        }
    });
    r.check("from the Python side: the add, the call itself", || {
        let found = lines(references_at(&mut session, &py, py.at("self.start_tour(\"/odoo\", \"pk_|tour\")")));
        for site in [at_line(&tours, "add(\"pk_tour\""), at_line(&py, "self.start_tour(\"/odoo\", \"pk_tour\")")] {
            assert!(found.contains(&site), "references lack {site:?}: {found:?}");
        }
    });
    r.check("a tour that two calls use: both calls are listed, the one that has the url argument is not a use of the url", || {
        let found = lines(references_at(&mut session, &tours, tours.at("add(\"|pk_second_tour\"")));
        for site in [at_line(&py, "tour_name=\"pk_second_tour\""), at_line(&py, "self.start_tour(\"pk_url_tour\", \"pk_second_tour\")")] {
            assert!(found.contains(&site), "references lack {site:?}: {found:?}");
        }
        let found = lines(references_at(&mut session, &tours, tours.at("add(\"|pk_url_tour\"")));
        let site = at_line(&py, "self.start_tour(\"pk_url_tour\"");
        assert!(!found.contains(&site), "the url argument is listed as a use: {found:?}");
    });
    r.check("a helper tour: the call of the helper and the call of `start_tour`", || {
        let helpers = Doc::unopened(&pk(&rig, "static/tests/tours/helper_tours.js"));
        let found = lines(references_at(&mut session, &py, py.at("\"pk_|preview_tour\"")));
        for site in [at_line(&helpers, "registerWebsitePreviewTour(\"pk_preview_tour\""), at_line(&py, "\"pk_preview_tour\", login=")] {
            assert!(found.contains(&site), "references lack {site:?}: {found:?}");
        }
    });
    r.finish("tour names, references");
}

// ———————————————————————————————————————————————— F-7 ————————————————————————————————————————————————————————————

#[test]
/// F-7: the value of `"tag"` in a dict that also has `"type": "ir.actions.client"` (either order, either quotes) goes to the
/// `.add` of the `actions` registry, in `web` or in the module; completion lists the keys of `actions`; a dict without that type, a
/// tag that no one registers are left alone.
fn test_f7_client_action_tag_in_python() {
    let rig = rig(true);
    write_addon(&rig.root);
    fg_start!(rig, odoo, session, events);
    let py = Doc::open(&mut session, &pk(&rig, "models/pk_actions.py"));
    let own = Doc::unopened(&pk(&rig, "static/src/client_actions.js"));
    let mut scratch = Doc::open(&mut session, &pk(&rig, "models/pk_scratch.py"));
    let mut r = Report::default();
    r.check("a tag of `web`: definition and hover", || {
        let target = web_line("webclient/actions/client_actions.js", "registry.category(\"actions\").add(\"display_notification\"");
        goes_to(&mut session, &py, py.at("\"tag\": \"display_|notification\", \"params\""), target);
        expect_hover(&mut session, &py, py.at("\"tag\": \"display_|notification\", \"params\""), "display_notification");
    });
    r.check("a tag of the module, single quotes, and the tag before the type", || {
        goes_to(&mut session, &py, py.at("'tag': 'pk_|client_action'"), at_line(&own, "add(\"pk_client_action\""));
        goes_to(&mut session, &py, py.at("{\"tag\": \"pk_|client_action\", \"type\""), at_line(&own, "add(\"pk_client_action\""));
    });
    r.check("a tag that no one registers: nothing", || {
        goes_nowhere(&mut session, &py, py.at("\"pk_unknown|_action\""));
    });
    r.check("a dict of another type, a dict without a type: left alone", || {
        goes_nowhere(&mut session, &py, py.at("\"ir.actions.act_window\", \"tag\": \"display_|notification\""));
        goes_nowhere(&mut session, &py, py.at("return {\"tag\": \"display_|notification\"}"));
    });
    r.check("completion lists the keys of `actions`, with an edit over the string", || {
        let position = scratch.set_marked(&mut session, &scratch_py("        return {\"type\": \"ir.actions.client\", \"tag\": \"display_|\"}"), &['|'])[0];
        let items = offered(&mut session, &scratch, position);
        offers(&items, &["display_notification"]);
        let item = items.iter().find(|i| i.label == "display_notification").unwrap();
        let (range, _) = item.edit.as_ref().expect("a text edit over the string");
        assert_eq!(range.start, Position::new(position.line, position.character - 8), "the edit starts where the string content starts");
        let position = scratch.set_marked(&mut session, &scratch_py("        return {\"type\": \"ir.actions.client\", \"tag\": \"|\"}"), &['|'])[0];
        let items = offered(&mut session, &scratch, position);
        offers(&items, &["display_notification", "pk_client_action"]);
        offers_not(&items, &["orm", "notification", "pk_tour", "many2one_avatar"]);
    });
    r.check("completion in a dict without that type offers nothing of `actions`", || {
        let position = scratch.set_marked(&mut session, &scratch_py("        return {\"type\": \"ir.actions.act_window\", \"tag\": \"|\"}"), &['|'])[0];
        let items = offered(&mut session, &scratch, position);
        offers_not(&items, &["display_notification", "pk_client_action"]);
        let position = scratch.set_marked(&mut session, &scratch_py("        return {\"tag\": \"|\"}"), &['|'])[0];
        let items = offered(&mut session, &scratch, position);
        offers_not(&items, &["display_notification", "pk_client_action"]);
    });
    r.check("references of the registered tag: the Python uses are listed", || {
        let found = references_at(&mut session, &own, own.at("add(\"|pk_client_action\""));
        let lines: Vec<(String, u32)> = found.into_iter().map(|(p, l, _)| (p, l)).collect();
        for site in [at_line(&py, "'tag': 'pk_client_action'"), at_line(&py, "{\"tag\": \"pk_client_action\", \"type\"")] {
            assert!(lines.contains(&site), "references lack {site:?}: {lines:?}");
        }
    });
    r.finish("client action tag in Python");
}

