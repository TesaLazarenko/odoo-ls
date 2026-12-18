//! Package C of the JS work (docs/work/js-impl/DESIGN-C.md, steps 2 to 6): registry keys named as strings in JS
//! (`useService("orm")`, `registry.category("fields").get("char")`) and in XML (`widget="char"`) answer definition,
//! hover, completion and references from the index of what the JS files register.
//!
//! These features need no TypeScript answer, and must give the same answers while TypeScript runs: with
//! `TYPESCRIPT_COMMAND` set every session starts it, without it none does. A key string that no registration
//! names must fall through to what the server answers today: nothing.
//!
//! One test function per area, one session each; the cases of an area report every failed check together:
//! * `test_js_registry_keys_in_js`: steps 2, 3, 4 (definition, hover, completion, references in JS);
//! * `test_js_registry_keys_in_xml`: steps 5, 6 (each row of section 4);
//! * `test_js_registry_keys_lifecycle`: edits, a file that stops parsing and is repaired, a file created, renamed,
//!   deleted, the disk changed behind the editor;
//! * `test_js_registry_keys_unloaded_modules`: `modules_scope = "dependencies"`.
//!
//! The addons are those of `registry_fixture.rs`, written into a temporary addons root.

use std::fs;

use assert_fs::TempDir;
use lsp_types::{
    CreateFilesParams, DeleteFilesParams, DidChangeWatchedFilesParams, FileChangeType, FileCreate, FileDelete, FileEvent, FileRename,
    Position, Range, RenameFilesParams,
};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common::run_no_fail_fast;
use crate::js_owl_helpers::edit::*;
use crate::registry_fixture as fixture;
use crate::registry_support::*;

type Sites = Vec<(String, Range)>;

const SCRATCH_HEAD: &str = "/** @odoo-module **/
import { registry } from \"@web/core/registry\";
import { useService } from \"@web/core/utils/hooks\";
import { keysRegistry } from \"@module_keys/core/categories\";

const servicesRegistry = registry.category(\"services\");
";

const SCRATCH_TESTS_HEAD: &str = "/** @odoo-module **/
import { useService } from \"@web/core/utils/hooks\";

";

/// The scratch file with `body` in the function of the case
fn scratch(body: &str) -> String {
    format!("{SCRATCH_HEAD}export function scratch() {{\n{body}\n}}\n")
}

fn scratch_tests(body: &str) -> String {
    format!("{SCRATCH_TESTS_HEAD}export function scratchTests() {{\n{body}\n}}\n")
}

/// The place of the `|` in `marked`, which the doc then holds without it, and what is offered there
fn complete(session: &mut SessionInfo, doc: &mut Doc, marked: &str) -> (Vec<Offered>, Position) {
    let position = doc.set_marked(session, marked, &['|'])[0];
    (offered(session, doc, position), position)
}

#[track_caller]
fn assert_offers(items: &[Offered], wanted: &[&str]) {
    let all = labels(items);
    let missing: Vec<&&str> = wanted.iter().filter(|w| !all.contains(*w)).collect();
    assert!(missing.is_empty(), "completion lacks {missing:?}, offers {} items: {:?}", all.len(), &all[..all.len().min(30)]);
}

#[track_caller]
fn assert_not_offered(items: &[Offered], unwanted: &[&str]) {
    let all = labels(items);
    let offered: Vec<&&str> = unwanted.iter().filter(|u| all.contains(*u)).collect();
    assert!(offered.is_empty(), "completion offers {offered:?} ({} items)", all.len());
}

#[track_caller]
fn assert_once(items: &[Offered], label: &str) {
    let count = items.iter().filter(|i| i.label == label).count();
    assert_eq!(count, 1, "{label:?} is offered {count} times");
}

/// The text edit of the item `label`: its range and its new text
fn edit_of<'a>(items: &'a [Offered], label: &str) -> &'a (Range, String) {
    items.iter().find(|i| i.label == label).unwrap_or_else(|| panic!("{label:?} is not offered"))
        .edit.as_ref().unwrap_or_else(|| panic!("{label:?} has no text edit"))
}

fn on_line(position: Position, from: u32, to: u32) -> Range {
    Range::new(Position::new(position.line, from), Position::new(position.line, to))
}

macro_rules! def {
    ($r:expr, $s:expr, $label:expr, $doc:expr, $from:expr, $to:expr) => {
        $r.check($label, || expect_defs($s, $doc, cursor($doc, $from), &$to))
    };
}

macro_rules! nothing {
    ($r:expr, $s:expr, $label:expr, $doc:expr, $from:expr) => {
        $r.check($label, || expect_nothing($s, $doc, cursor($doc, $from)))
    };
}

// ————————————————————————————————————————————— JS: steps 2, 3, 4 —————————————————————————————————————————————

struct JsWorld {
    reg: Doc,
    cons: Doc,
    scratch: Doc,
    scratch_tests: Doc,
    tests: Doc,
    far: Doc,
}

impl JsWorld {
    fn reset(&mut self, session: &mut SessionInfo) {
        for doc in [&mut self.reg, &mut self.cons, &mut self.scratch, &mut self.scratch_tests] {
            doc.reset(session);
        }
    }
}

type JsCase = fn(&mut SessionInfo, &mut JsWorld);

#[test]
/// Steps 2, 3 and 4. Requires `COMMUNITY_PATH`; uses TypeScript when `TYPESCRIPT_COMMAND` is set.
fn test_js_registry_keys_in_js() {
    let rig = Rig::new(true);
    let _one_typescript = rig.typescript.as_ref().map(|_| crate::test_typescript_bridge::one_at_a_time());
    let (mut odoo, config) = rig.server(false, &[]);
    let (mut session, _events) = rig.session(&mut odoo, config);
    let src = |name: &str| rig.path(&format!("module_keys/static/src/{name}"));
    let mut w = JsWorld {
        reg: Doc::open(&mut session, &src("registrations.js")),
        cons: Doc::open(&mut session, &src("consumers.js")),
        scratch: Doc::open(&mut session, &src("scratch.js")),
        scratch_tests: Doc::open(&mut session, &rig.path("module_keys/static/tests/scratch_tests.js")),
        tests: Doc::unopened(&rig.path("module_keys/static/tests/keys_tests.js")),
        far: Doc::unopened(&rig.path("module_keys_far/static/src/far.js")),
    };
    let cases: [JsCase; 12] = [
        case_js_definition_of_every_form,
        case_js_definition_of_the_ignored_forms,
        case_js_definition_with_several_registrations,
        case_js_definition_and_scope,
        case_js_definition_after_non_ascii_text,
        case_js_hover,
        case_js_completion_of_services,
        case_js_completion_of_other_categories,
        case_js_completion_text_edits,
        case_js_completion_where_no_key_is_offered,
        case_js_references,
        case_js_references_of_other_keys,
    ];
    run_no_fail_fast(cases, |case| {
        w.reset(&mut session);
        case(&mut session, &mut w);
        w.reset(&mut session);
    });
}

fn case_js_definition_of_every_form(session: &mut SessionInfo, w: &mut JsWorld) {
    let (g, c) = (&w.reg, &w.cons);
    let mut r = Report::default();
    let alpha = [site(g, "add(\"|keys_alpha|\", keysAlpha)")];
    def!(r, session, "useService", c, "useService(\"|keys_alpha|\")", alpha);
    r.check("useService, caret before the first and after the last letter", || {
        expect_defs(session, c, c.at("useService(\"|keys_alpha\")"), &alpha);
        expect_defs(session, c, c.at("useService(\"keys_alpha|\")"), &alpha);
    });
    r.check("key with a dot, caret on both sides of the dot", || {
        let target = vec![site(g, "add(\"|keys.dotted|\", keysBeta)")];
        expect_defs(session, c, c.at("useService(\"keys.|dotted\")"), &target);
        expect_defs(session, c, c.at("useService(\"keys|.dotted\")"), &target);
    });
    def!(r, session, "key with a dash", c, "useService(\"keys-|dashed|\")", [site(g, "add(\"|keys-dashed|\", keysBeta)")]);
    def!(r, session, "key in backticks", c, "useService(\"|keys_tick|\")", [site(g, "add(`|keys_tick|`, keysBeta)")]);
    r.check("key that is a constant string of the file", || {
        let found = defs(session, c, cursor(c, "useService(\"|keys_const|\")"));
        let string_of_constant = site(g, "KEY_NAME = \"|keys_const|\"");
        let name_at_the_call = site(g, "add(|KEY_NAME|, keysBeta)");
        assert!(
            found == [string_of_constant.clone()] || found == [name_at_the_call.clone()],
            "definitions {found:?}, expected the string {string_of_constant:?} or the name {name_at_the_call:?}"
        );
    });
    def!(r, session, "category through a module constant", c, "useService(\"|keys_via_const|\")", [site(g, "servicesRegistry.add(\"|keys_via_const|\"")]);
    def!(r, session, "category through a local constant", c, "useService(\"|keys_local_const|\")", [site(g, "local.add(\"|keys_local_const|\"")]);
    def!(r, session, "chained add, first", c, "useService(\"|keys_chain_a|\")", [site(g, "add(\"|keys_chain_a|\", keysBeta)")]);
    def!(r, session, "chained add, second", c, "useService(\"|keys_chain_b|\")", [site(g, "add(\"|keys_chain_b|\", keysBeta)")]);
    def!(r, session, "env.services.x", c, "this.env.services.|keys_alpha|;", alpha);
    def!(r, session, "env.services[\"x\"]", c, "env.services[\"|keys_alpha|\"]", alpha);
    def!(r, session, "this.services.x", c, "this.services.|keys_alpha|;", alpha);
    def!(r, session, "dependencies of an object that has start", c, "dependencies: [\"|keys_alpha|\", \"orm\"]", alpha);
    def!(r, session, "static services", c, "static services = [\"|keys_static|\"]", [site(g, "add(\"|keys_static|\"")]);
    def!(r, session, "X.services = [...]", c, "KeysConsumer.services = [\"|keys_xprop|\"]", [site(g, "add(\"|keys_xprop|\"")]);
    def!(r, session, "services: [...]", c, "services: [\"|keys_listed|\"]", [site(g, "add(\"|keys_listed|\"")]);
    def!(r, session, "get", c, "category(\"services\").get(\"|keys_alpha|\")", alpha);
    def!(r, session, "contains", c, "category(\"services\").contains(\"|keys_alpha|\")", alpha);
    def!(r, session, "remove", c, "remove(\"|keys_alpha|\")", alpha);
    def!(r, session, "get of another category", c, "category(\"fields\").get(\"|keys_badge|\")", [site(g, "add(\"|keys_badge|\", keysBadgeField)")]);
    def!(r, session, "category through an imported constant", c, "keysRegistry.get(\"|keys_imported|\")", [site(g, "keysRegistry.add(\"|keys_imported|\"")]);
    def!(r, session, "nested category", c, "category(\"sub\").get(\"|keys_deep|\")", [site(g, "add(\"|keys_deep|\"")]);
    def!(r, session, "from the string of the add itself", g, "add(\"|keys_alpha|\", keysAlpha)", alpha);
    r.check("a service of web", || {
        let orm = web_site(&["core/orm_service.js", "core/orm_plugin.js"], "add(\"orm\"");
        let found = defs(session, c, cursor(c, "useService(\"|orm|\")"));
        assert!(found.contains(&orm), "definitions {found:?}, expected {orm:?}");
        let found = defs(session, c, cursor(c, "dependencies: [\"keys_alpha\", \"|orm|\"]"));
        assert!(found.contains(&orm), "definitions of the dependency {found:?}, expected {orm:?}");
    });
    r.finish("definition of every form");
}

/// Forms that DESIGN-C section 2 ignores on purpose, and keys that no registration names: today's answer (nothing)
fn case_js_definition_of_the_ignored_forms(session: &mut SessionInfo, w: &mut JsWorld) {
    let (g, c) = (&w.reg, &w.cons);
    let mut r = Report::default();
    nothing!(r, session, "key nothing registers", c, "useService(\"|keys_unknown_service|\")");
    nothing!(r, session, "key of another category", c, "category(\"fields\").get(\"|keys_alpha|\")");
    nothing!(r, session, "a plain string equal to a key", c, "this.label = \"|keys_alpha|\"");
    nothing!(r, session, "dependencies of an object without start", c, "static dependencies = [\"|keys_alpha|\"]");
    nothing!(r, session, "computed key", c, "useService(\"|keys_computed|\")");
    nothing!(r, session, "key added in a loop", c, "useService(\"|keys_loop_a|\")");
    nothing!(r, session, "category from a call", c, "useService(\"|keys_var_category|\")");
    nothing!(r, session, "own Registry object", c, "useService(\"|keys_own_registry|\")");
    nothing!(r, session, "helper function of a tour", c, "useService(\"|keys_tour_x|\")");
    nothing!(r, session, "parameter hiding the category constant", c, "useService(\"|keys_param_hidden|\")");
    r.check("a destructured service does not reach a registration", || {
        for from in ["start(env, { |keys_alpha|, orm })", "const { |keys_alpha|: copy } = env.services"] {
            let found = defs(session, c, c.at(from));
            assert!(found.iter().all(|(path, _)| *path != g.path), "{from:?} reaches {found:?}");
        }
    });
    r.finish("ignored forms and unknown keys");
}

fn case_js_definition_with_several_registrations(session: &mut SessionInfo, w: &mut JsWorld) {
    let (g, c) = (&w.reg, &w.cons);
    let mut r = Report::default();
    let forced_first = [site(g, "add(\"|keys_forced|\", keysAlpha, { force: true })"), site(g, "add(\"|keys_forced|\", keysBeta)")];
    def!(r, session, "force: the forced one first, then the other", c, "useService(\"|keys_forced|\")", forced_first);
    def!(r, session, "force: from the plain add", g, "add(\"|keys_forced|\", keysBeta)", forced_first);
    def!(r, session, "force: from the forced add", g, "add(\"|keys_forced|\", keysAlpha, { force: true })", forced_first);
    r.finish("several registrations of a key");
}

/// Registrations of the dependency closure win; outside it only when the closure has none; `static/tests` too
fn case_js_definition_and_scope(session: &mut SessionInfo, w: &mut JsWorld) {
    let c = &w.cons;
    let mut r = Report::default();
    def!(r, session, "key registered by a module outside the closure only", c, "useService(\"|keys_far_only|\")", [site(&w.far, "add(\"|keys_far_only|\"")]);
    def!(r, session, "key registered inside and outside the closure: inside", c, "useService(\"|keys_shared|\")", [site(&w.reg, "add(\"|keys_shared|\"")]);
    def!(r, session, "key registered in static/tests", c, "useService(\"|keys_test_only|\")", [site(&w.tests, "add(\"|keys_test_only|\"")]);
    r.finish("definition and module scope");
}

fn case_js_definition_after_non_ascii_text(session: &mut SessionInfo, w: &mut JsWorld) {
    let (g, c) = (&w.reg, &w.cons);
    let mut r = Report::default();
    def!(r, session, "after two astral characters on the line of the use", c, "useService(\"|keys_after_emoji|\")", [site(g, "add(\"|keys_after_emoji|\"")]);
    def!(r, session, "after accents and CJK on both lines", c, "useService(\"|keys_unicode|\")", [site(g, "add(\"|keys_unicode|\"")]);
    r.check("the astral characters count two units", || {
        let (_, range) = site(g, "add(\"|keys_after_emoji|\"");
        assert_eq!(range.end.character - range.start.character, "keys_after_emoji".len() as u32);
        let before = "/* 😀😀 */ registry.category(\"services\").add(\"";
        assert_eq!(range.start.character, before.encode_utf16().count() as u32, "an astral character counts two units");
    });
    r.finish("positions after non-ASCII text");
}

fn case_js_hover(session: &mut SessionInfo, w: &mut JsWorld) {
    let (g, c) = (&w.reg, &w.cons);
    let mut r = Report::default();
    r.check("a service: category, key, module, file, value", || {
        expect_hover_words(session, c, cursor(c, "useService(\"|keys_alpha|\")"), &["services", "keys_alpha", "module_keys", "registrations.js", "keysAlpha"]);
    });
    r.check("from the string of the add", || {
        expect_hover_words(session, g, cursor(g, "add(\"|keys_alpha|\", keysAlpha)"), &["services", "keys_alpha", "module_keys"]);
    });
    r.check("a key with a dot", || expect_hover_words(session, c, cursor(c, "useService(\"|keys.dotted|\")"), &["keys.dotted", "services"]));
    r.check("a field: component and supported types", || {
        expect_hover_words(session, c, cursor(c, "category(\"fields\").get(\"|keys_badge|\")"), &["fields", "keys_badge", "KeysBadge", "char"]);
    });
    r.check("forced key: says force", || expect_hover_words(session, c, cursor(c, "useService(\"|keys_forced|\")"), &["keys_forced", "force"]));
    r.check("a key of web", || expect_hover_words(session, c, cursor(c, "useService(\"|orm|\")"), &["orm", "services", "web"]));
    r.check("env.services.x", || expect_hover_words(session, c, cursor(c, "this.env.services.|keys_alpha|;"), &["services", "keys_alpha"]));
    r.check("category through an imported constant", || {
        expect_hover_words(session, c, cursor(c, "keysRegistry.get(\"|keys_imported|\")"), &["keys_cat", "keys_imported"]);
    });
    r.check("no hover on keys that nothing registers", || {
        for from in ["useService(\"|keys_unknown_service|\")", "useService(\"|keys_computed|\")", "category(\"fields\").get(\"|keys_alpha|\")"] {
            let hover = hover_at(session, c, cursor(c, from));
            assert!(hover.is_none(), "hover at {from:?}: {hover:?}");
        }
    });
    r.finish("hover on keys");
}

const SERVICES_OF_THE_CLOSURE: [&str; 18] = [
    "keys_alpha", "keys.dotted", "keys-dashed", "keys_tick", "keys_const", "keys_via_const", "keys_chain_a", "keys_chain_b",
    "keys_forced", "keys_local_const", "keys_alpha_extra", "keys_after_emoji", "keys_unicode", "keys_shared", "orm", "notification", "ui",
    "keys_life_a",
];
const NOT_SERVICES: [&str; 17] = [
    "keys_badge", "list.keys_badge", "keys_view", "keys_action", "keys_widget", "keys_money", "keys_imported", "keys_deep", "char",
    "keys_computed", "keys_loop_a", "keys_var_category", "keys_own_registry", "keys_param_hidden", "keys_tour_x", "keys_unknown_service",
    "keys_life_crooked",
];

fn case_js_completion_of_services(session: &mut SessionInfo, w: &mut JsWorld) {
    let mut r = Report::default();
    r.check("useService(\", the quote not closed", || {
        let (items, _) = complete(session, &mut w.scratch, &scratch("    const x = useService(\"|"));
        assert_offers(&items, &SERVICES_OF_THE_CLOSURE);
        assert_not_offered(&items, &NOT_SERVICES);
        assert_not_offered(&items, &["keys_far_only", "keys_test_only"]);
        assert_once(&items, "keys_shared");
    });
    r.check("useService(\", the quote closed", || {
        let (items, _) = complete(session, &mut w.scratch, &scratch("    const x = useService(\"|\");"));
        assert_offers(&items, &SERVICES_OF_THE_CLOSURE);
        assert_not_offered(&items, &NOT_SERVICES);
        assert_not_offered(&items, &["keys_far_only", "keys_test_only"]);
    });
    r.check("useService(', single quotes", || {
        let (items, _) = complete(session, &mut w.scratch, &scratch("    const x = useService('|');"));
        assert_offers(&items, &SERVICES_OF_THE_CLOSURE);
    });
    r.check("getService(\"", || {
        let (items, _) = complete(session, &mut w.scratch, &scratch("    const x = getService(\"|"));
        assert_offers(&items, &SERVICES_OF_THE_CLOSURE);
        assert_not_offered(&items, &NOT_SERVICES);
    });
    r.check("dependencies of an object that has start, over several lines", || {
        let (items, _) = complete(session, &mut w.scratch, &scratch("    const svc = {\n        dependencies: [\n            \"keys_alpha\",\n            \"|\",\n        ],\n        start() {},\n    };"));
        assert_offers(&items, &SERVICES_OF_THE_CLOSURE);
        assert_not_offered(&items, &NOT_SERVICES);
    });
    r.check("dependencies, the string not closed and more lines below", || {
        let (items, _) = complete(session, &mut w.scratch, &scratch("    const svc = {\n        dependencies: [\n            \"|\n        ],\n        start() {},\n    };"));
        assert_offers(&items, &SERVICES_OF_THE_CLOSURE);
    });
    r.check("a file of static/tests is offered the keys of static/tests, and the others", || {
        let (items, _) = complete(session, &mut w.scratch_tests, &scratch_tests("    const x = useService(\"|\");"));
        assert_offers(&items, &["keys_test_only", "keys_alpha", "orm"]);
        assert_not_offered(&items, &["keys_far_only"]);
    });
    r.check("a file of static/src is not offered the keys of static/tests", || {
        let (items, _) = complete(session, &mut w.scratch, &scratch("    const x = useService(\"|\");"));
        assert_not_offered(&items, &["keys_test_only"]);
    });
    r.finish("completion of services");
}

fn case_js_completion_of_other_categories(session: &mut SessionInfo, w: &mut JsWorld) {
    let mut r = Report::default();
    let services = &mut w.scratch;
    r.check(".get(\" of the services", || {
        let (items, _) = complete(session, services, &scratch("    registry.category(\"services\").get(\"|\");"));
        assert_offers(&items, &["keys_alpha", "orm"]);
        assert_not_offered(&items, &NOT_SERVICES);
    });
    r.check(".get(\" of the fields: whole keys, with their prefix", || {
        let (items, _) = complete(session, services, &scratch("    registry.category(\"fields\").get(\"|\");"));
        assert_offers(&items, &["keys_badge", "list.keys_badge", "keys_view.keys_badge", "form.keys_formonly", "keys_numeric", "char"]);
        assert_not_offered(&items, &["keys_alpha", "orm", "keys_money", "keys_view"]);
    });
    r.check(".contains(\" through a constant of the file", || {
        let (items, _) = complete(session, services, &scratch("    servicesRegistry.contains(\"|\");"));
        assert_offers(&items, &["keys_alpha", "orm"]);
        assert_not_offered(&items, &NOT_SERVICES);
    });
    r.check(".remove(\", the quote not closed", || {
        let (items, _) = complete(session, services, &scratch("    servicesRegistry.remove(\"|"));
        assert_offers(&items, &["keys_alpha", "orm"]);
        assert_not_offered(&items, &NOT_SERVICES);
    });
    r.check(".get(\" through an imported constant: its category only", || {
        let (items, _) = complete(session, services, &scratch("    keysRegistry.get(\"|\");"));
        assert_offers(&items, &["keys_imported", "keys_imported_second"]);
        assert_not_offered(&items, &["keys_deep", "keys_alpha", "keys_badge"]);
    });
    r.check(".get(\" of a nested category", || {
        let (items, _) = complete(session, services, &scratch("    registry.category(\"keys_cat\").category(\"sub\").get(\"|\");"));
        assert_offers(&items, &["keys_deep"]);
        assert_not_offered(&items, &["keys_imported", "keys_alpha"]);
    });
    r.check(".get(\" of a category nothing registers in", || {
        let (items, _) = complete(session, services, &scratch("    registry.category(\"keys_nothing\").get(\"|\");"));
        assert_not_offered(&items, &["keys_alpha", "keys_badge", "keys_imported", "orm", "char"]);
    });
    r.check(".category(\"", || {
        let (items, _) = complete(session, services, &scratch("    registry.category(\"|\");"));
        assert_offers(&items, &["services", "fields", "views", "actions", "formatters", "view_widgets", "kanban_examples", "public_components", "keys_cat"]);
        assert_not_offered(&items, &["keys_alpha", "keys_badge", "orm"]);
    });
    r.finish("completion of other categories");
}

/// Every item replaces the string content, as keys hold `.` and `-`
fn case_js_completion_text_edits(session: &mut SessionInfo, w: &mut JsWorld) {
    let mut r = Report::default();
    let doc = &mut w.scratch;
    r.check("a dotted key, typed up to the dot, quote closed", || {
        let (items, at) = complete(session, doc, &scratch("    useService(\"keys.|\");"));
        assert_eq!(edit_of(&items, "keys.dotted"), &(on_line(at, at.character - 5, at.character), "keys.dotted".to_string()));
        assert_eq!(edit_of(&items, "keys_alpha").1, "keys_alpha");
    });
    r.check("a dotted key, typed up to the dot, quote not closed", || {
        let (items, at) = complete(session, doc, &scratch("    useService(\"keys.|"));
        assert_eq!(edit_of(&items, "keys.dotted"), &(on_line(at, at.character - 5, at.character), "keys.dotted".to_string()));
    });
    r.check("a dashed key replaces what was typed", || {
        let (items, at) = complete(session, doc, &scratch("    useService(\"keys-|\");"));
        assert_eq!(edit_of(&items, "keys-dashed"), &(on_line(at, at.character - 5, at.character), "keys-dashed".to_string()));
    });
    r.check("the caret inside a word: the whole string is replaced", || {
        let (items, at) = complete(session, doc, &scratch("    useService(\"keys.d|ottedx\");"));
        assert_eq!(edit_of(&items, "keys.dotted"), &(on_line(at, at.character - 6, at.character + 6), "keys.dotted".to_string()));
    });
    r.check("an empty string", || {
        let (items, at) = complete(session, doc, &scratch("    useService(\"|\");"));
        assert_eq!(edit_of(&items, "keys-dashed"), &(on_line(at, at.character, at.character), "keys-dashed".to_string()));
    });
    r.check("dependencies: the edit is on the line of the caret", || {
        let (items, at) = complete(session, doc, &scratch("    const svc = {\n        dependencies: [\n            \"keys.|\",\n        ],\n        start() {},\n    };"));
        assert_eq!(edit_of(&items, "keys.dotted"), &(on_line(at, at.character - 5, at.character), "keys.dotted".to_string()));
    });
    r.check("the key of another category, with its prefix", || {
        let (items, at) = complete(session, doc, &scratch("    registry.category(\"fields\").get(\"list.|\");"));
        assert_eq!(edit_of(&items, "list.keys_badge"), &(on_line(at, at.character - 5, at.character), "list.keys_badge".to_string()));
    });
    r.finish("text edits of key completion");
}

fn case_js_completion_where_no_key_is_offered(session: &mut SessionInfo, w: &mut JsWorld) {
    let mut r = Report::default();
    let doc = &mut w.scratch;
    r.check(".add(\" is a new name", || {
        let (items, _) = complete(session, doc, &scratch("    registry.category(\"services\").add(\"|\", {});"));
        assert_not_offered(&items, &["keys_alpha", "orm", "keys_badge"]);
    });
    r.check("a plain string", || {
        let (items, _) = complete(session, doc, &scratch("    const s = \"|\";"));
        assert_not_offered(&items, &["keys_alpha", "orm", "keys_badge"]);
    });
    r.check("useService with the first argument closed, the caret in the second", || {
        let (items, _) = complete(session, doc, &scratch("    useService(\"orm\", \"|\");"));
        assert_not_offered(&items, &["keys_alpha", "keys_badge"]);
    });
    r.finish("completion where no key is offered");
}

fn case_js_references(session: &mut SessionInfo, w: &mut JsWorld) {
    let (g, c, f) = (&w.reg, &w.cons, &w.far);
    let mut r = Report::default();
    let alpha: Sites = vec![
        site(g, "add(\"|keys_alpha|\", keysAlpha)"),
        site(c, "useService(\"|keys_alpha|\")"),
        site(c, "this.env.services.|keys_alpha|;"),
        site(c, "env.services[\"|keys_alpha|\"]"),
        site(c, "this.services.|keys_alpha|;"),
        site(c, "category(\"services\").contains(\"|keys_alpha|\")"),
        site(c, "category(\"services\").get(\"|keys_alpha|\")"),
        site(c, "dependencies: [\"|keys_alpha|\", \"orm\"]"),
        site(c, "remove(\"|keys_alpha|\")"),
        site(f, "useService(\"|keys_alpha|\")"),
    ];
    // not in it: the plain string, the key of another category, the plugin's static dependencies, the destructured names,
    // `keys_alpha_extra`
    r.check("from a useService", || expect_refs(session, c, cursor(c, "useService(\"|keys_alpha|\")"), &alpha));
    r.check("from the string of the add", || expect_refs(session, g, cursor(g, "add(\"|keys_alpha|\", keysAlpha)"), &alpha));
    r.check("from env.services.x", || expect_refs(session, c, cursor(c, "this.env.services.|keys_alpha|;"), &alpha));
    r.check("from a dependency", || expect_refs(session, c, cursor(c, "dependencies: [\"|keys_alpha|\", \"orm\"]"), &alpha));
    r.check("from the use in a module outside the closure", || expect_refs(session, f, cursor(f, "useService(\"|keys_alpha|\")"), &alpha));
    r.check("the highlight stays in the file", || {
        let expected: Vec<Range> = alpha.iter().filter(|(p, _)| *p == c.path).map(|(_, r)| *r).collect();
        let mut expected = expected;
        expected.sort_by_key(|r| (r.start.line, r.start.character));
        assert_eq!(highlights(session, c, cursor(c, "useService(\"|keys_alpha|\")")), expected);
        assert_eq!(highlights(session, g, cursor(g, "add(\"|keys_alpha|\", keysAlpha)")), vec![alpha[0].1]);
    });
    r.check("a key nothing registers: as before, at most the string itself", || {
        let own = site(c, "useService(\"|keys_unknown_service|\")");
        let found = refs(session, c, cursor(c, "useService(\"|keys_unknown_service|\")"));
        assert!(found.iter().all(|f| *f == own), "references {found:?}");
    });
    r.finish("references of a service in JS");
}

fn case_js_references_of_other_keys(session: &mut SessionInfo, w: &mut JsWorld) {
    let (g, c) = (&w.reg, &w.cons);
    let mut r = Report::default();
    let forced: Sites = vec![
        site(g, "add(\"|keys_forced|\", keysBeta)"),
        site(g, "add(\"|keys_forced|\", keysAlpha, { force: true })"),
        site(c, "useService(\"|keys_forced|\")"),
    ];
    r.check("a key with two registrations", || expect_refs(session, c, cursor(c, "useService(\"|keys_forced|\")"), &forced));
    let imported: Sites = vec![site(g, "keysRegistry.add(\"|keys_imported|\""), site(c, "keysRegistry.get(\"|keys_imported|\")")];
    r.check("a key of a category reached through an imported constant", || expect_refs(session, g, cursor(g, "keysRegistry.add(\"|keys_imported|\""), &imported));
    let deep: Sites = vec![site(g, "add(\"|keys_deep|\""), site(c, "category(\"sub\").get(\"|keys_deep|\")")];
    r.check("a key of a nested category", || expect_refs(session, c, cursor(c, "category(\"sub\").get(\"|keys_deep|\")"), &deep));
    let dotted: Sites = vec![site(g, "add(\"|keys.dotted|\""), site(c, "useService(\"|keys.dotted|\")")];
    r.check("a key with a dot", || expect_refs(session, c, cursor(c, "useService(\"|keys.dotted|\")"), &dotted));
    r.check("a key of web: the uses here are among them", || {
        let found = refs(session, c, cursor(c, "useService(\"|orm|\")"));
        for wanted in [site(c, "useService(\"|orm|\")"), site(c, "dependencies: [\"keys_alpha\", \"|orm|\"]")] {
            assert!(found.contains(&wanted), "references lack {wanted:?}");
        }
        let destructured = site(c, "start(env, { keys_alpha, |orm| })");
        assert!(!found.contains(&destructured), "a destructured name is a reference: {destructured:?}");
        let web = web_site(&["core/orm_service.js", "core/orm_plugin.js"], "add(\"orm\"");
        assert!(found.contains(&web), "references lack the registration {web:?}");
    });
    r.finish("references of other keys in JS");
}

// ————————————————————————————————————————————— XML: steps 5, 6 —————————————————————————————————————————————

struct XmlWorld {
    views: Doc,
    cons_xml: Doc,
    reg: Doc,
    cons: Doc,
    far: Doc,
    major: u32,
}

impl XmlWorld {
    fn reset(&mut self, session: &mut SessionInfo) {
        self.views.reset(session);
        self.cons_xml.reset(session);
    }

    /// `(path, range)` of a key between the `|` in registrations.js
    fn reg(&self, snippet: &str) -> (String, Range) {
        site(&self.reg, snippet)
    }

    /// Where `<field widget>` of a kanban card goes: Odoo 20 names its view type `card`
    fn tile(&self) -> (String, Range) {
        if self.major >= 20 { self.reg("add(\"|card.keys_tile|\"") } else { self.reg("add(\"|kanban.keys_tile|\"") }
    }
}

type XmlCase = fn(&mut SessionInfo, &mut XmlWorld);

#[test]
/// Steps 5 and 6. Requires `COMMUNITY_PATH`; uses TypeScript when `TYPESCRIPT_COMMAND` is set.
fn test_js_registry_keys_in_xml() {
    let rig = Rig::new(true);
    let _one_typescript = rig.typescript.as_ref().map(|_| crate::test_typescript_bridge::one_at_a_time());
    let (mut odoo, config) = rig.server(false, &[]);
    let (mut session, _events) = rig.session(&mut odoo, config);
    let mut w = XmlWorld {
        views: Doc::open(&mut session, &rig.path("module_keys/views/keys_views.xml")),
        cons_xml: Doc::open(&mut session, &rig.path("module_keys/static/src/consumers.xml")),
        reg: Doc::unopened(&rig.path("module_keys/static/src/registrations.js")),
        cons: Doc::unopened(&rig.path("module_keys/static/src/consumers.js")),
        far: Doc::unopened(&rig.path("module_keys_far/static/src/far.js")),
        major: rig.major,
    };
    let cases: [XmlCase; 8] = [
        case_xml_definition_of_every_row,
        case_xml_nothing_where_no_key_is_named,
        case_xml_hover,
        case_xml_completion_by_view_type,
        case_xml_completion_of_other_places,
        case_xml_completion_order_and_edits,
        case_xml_references,
        case_xml_references_keep_the_template_names,
    ];
    run_no_fail_fast(cases, |case| {
        w.reset(&mut session);
        case(&mut session, &mut w);
        w.reset(&mut session);
    });
}

fn case_xml_definition_of_every_row(session: &mut SessionInfo, w: &mut XmlWorld) {
    let v = &w.views;
    let mut r = Report::default();
    let mut rows: Vec<(&str, String, (String, Range))> = vec![
        ("field widget in a form with js_class: <js_class>.<key> first", "string=\"formjs-badge\" widget=\"|keys_badge|\"".into(), w.reg("add(\"|keys_view.keys_badge|\"")),
        ("field widget in a form with js_class: <view type>.<key> next", "string=\"formjs-only\" widget=\"|keys_formonly|\"".into(), w.reg("add(\"|form.keys_formonly|\"")),
        ("field widget in a form: the plain key", "string=\"form-badge\" widget=\"|keys_badge|\"".into(), w.reg("add(\"|keys_badge|\", keysBadgeField)")),
        ("field widget in a list (tree): list.<key>", "string=\"list-badge\" widget=\"|keys_badge|\"".into(), w.reg("add(\"|list.keys_badge|\"")),
        ("field widget in a kanban card", "string=\"kanban-tile\" widget=\"|keys_tile|\"".into(), w.tile()),
        ("field widget in a pivot: formatters", "string=\"pivot-money\" widget=\"|keys_money|\"".into(), w.reg("add(\"|keys_money|\", formatMoney)")),
        ("field widget in a graph: formatters", "string=\"graph-money\" widget=\"|keys_money|\"".into(), w.reg("add(\"|keys_money|\", formatMoney)")),
        ("<widget name>: view_widgets", "<widget name=\"|keys_widget|\"/>".into(), w.reg("add(\"|keys_widget|\", keysWidget)")),
        ("js_class on a view element: views", "<form js_class=\"|keys_view|\">".into(), w.reg("add(\"|keys_view|\", keysView)")),
        ("field of an extension view: the type of the base view", "string=\"ext-list-badge\" widget=\"|keys_badge|\"".into(), w.reg("add(\"|list.keys_badge|\"")),
        ("<attribute name=\"widget\"> of an extension view", "<attribute name=\"widget\">|keys_badge|</attribute>".into(), w.reg("add(\"|list.keys_badge|\"")),
        ("<attribute name=\"js_class\"> of an extension view", "<attribute name=\"js_class\">|keys_view|</attribute>".into(), w.reg("add(\"|keys_view|\", keysView)")),
        ("extension of an unknown view: any <prefix>.key", "string=\"orphan-formonly\" widget=\"|keys_formonly|\"".into(), w.reg("add(\"|form.keys_formonly|\"")),
        ("extension of an unknown view: formatters last", "string=\"orphan-money\" widget=\"|keys_money|\"".into(), w.reg("add(\"|keys_money|\", formatMoney)")),
        ("extension of an unknown view: the plain key first", "string=\"orphan-badge\" widget=\"|keys_badge|\"".into(), w.reg("add(\"|keys_badge|\", keysBadgeField)")),
        ("client action tag", "<field name=\"tag\">|keys_action|</field>".into(), w.reg("add(\"|keys_action|\", KeysAction)")),
        ("kanban examples", "examples=\"|keys_examples|\"".into(), w.reg("add(\"|keys_examples|\", keysExamples)")),
        ("<owl-component name>", "<owl-component name=\"|KeysPublic|\"/>".into(), w.reg("add(\"|KeysPublic|\", KeysPublic)")),
    ];
    if w.major >= 18 {
        rows.push(("field widget in a <list> with js_class", "string=\"listjs-badge\" widget=\"|keys_badge|\"".into(), w.reg("add(\"|keys_view.keys_badge|\"")));
        rows.push(("js_class on a <list>", "<list js_class=\"|keys_view|\">".into(), w.reg("add(\"|keys_view|\", keysView)")));
    }
    for (label, from, target) in rows {
        r.check(label, || expect_defs(session, v, cursor(v, &from), &[target]));
    }
    r.check("the caret at the ends of the value", || {
        let target = [w.reg("add(\"|keys_badge|\", keysBadgeField)")];
        expect_defs(session, v, v.at("string=\"form-badge\" widget=\"|keys_badge\""), &target);
        expect_defs(session, v, v.at("string=\"form-badge\" widget=\"keys_badge|\""), &target);
    });
    r.finish("definition from XML, every row of section 4");
}

/// The places that name no key of that category: today's answer, nothing
fn case_xml_nothing_where_no_key_is_named(session: &mut SessionInfo, w: &mut XmlWorld) {
    let (v, x) = (&w.views, &w.cons_xml);
    let mut r = Report::default();
    nothing!(r, session, "a widget no registry has", v, "string=\"form-unknown\" widget=\"|keys_nothing|\"");
    nothing!(r, session, "a form-only widget in a list", v, "string=\"list-formonly\" widget=\"|keys_formonly|\"");
    nothing!(r, session, "a formatter in a list", v, "string=\"list-money\" widget=\"|keys_money|\"");
    nothing!(r, session, "a field widget in a pivot: only formatters", v, "string=\"pivot-badge\" widget=\"|keys_badge|\"");
    nothing!(r, session, "t-options in a view template", v, "\"widget\": \"|keys_badge|\"");
    nothing!(r, session, "t-options in a static template", x, "\"widget\": \"|keys_badge|\"");
    nothing!(r, session, "the tag of a client action that nothing registers", v, "<field name=\"tag\">|keys_unknown_action|</field>");
    nothing!(r, session, "the tag of another model", v, "<field name=\"tag\">|keys_action_other|</field>");
    r.finish("XML places that name no key");
}

fn case_xml_hover(session: &mut SessionInfo, w: &mut XmlWorld) {
    let v = &w.views;
    let mut r = Report::default();
    r.check("a field with js_class", || {
        expect_hover_words(session, v, cursor(v, "string=\"formjs-badge\" widget=\"|keys_badge|\""), &["fields", "keys_view.keys_badge", "module_keys", "registrations.js", "KeysBadge", "char"]);
    });
    r.check("a field in a list", || expect_hover_words(session, v, cursor(v, "string=\"list-badge\" widget=\"|keys_badge|\""), &["fields", "list.keys_badge", "KeysBadge"]));
    r.check("a formatter", || expect_hover_words(session, v, cursor(v, "string=\"pivot-money\" widget=\"|keys_money|\""), &["formatters", "keys_money", "module_keys"]));
    r.check("a view widget", || expect_hover_words(session, v, cursor(v, "<widget name=\"|keys_widget|\"/>"), &["view_widgets", "keys_widget"]));
    r.check("a js_class", || expect_hover_words(session, v, cursor(v, "<form js_class=\"|keys_view|\">"), &["views", "keys_view"]));
    r.check("a client action", || expect_hover_words(session, v, cursor(v, "<field name=\"tag\">|keys_action|</field>"), &["actions", "keys_action", "KeysAction"]));
    r.check("kanban examples", || expect_hover_words(session, v, cursor(v, "examples=\"|keys_examples|\""), &["kanban_examples", "keys_examples"]));
    r.check("a public component", || expect_hover_words(session, v, cursor(v, "<owl-component name=\"|KeysPublic|\"/>"), &["public_components", "KeysPublic"]));
    r.finish("hover from XML");
}

const FIELDS_OF_A_FORM: [&str; 4] = ["keys_badge", "keys_formonly", "keys_numeric", "char"];

fn case_xml_completion_by_view_type(session: &mut SessionInfo, w: &mut XmlWorld) {
    let v = &w.views;
    let mut r = Report::default();
    r.check("a form without js_class: plain keys and form.<key> as <key>", || {
        let items = offered(session, v, v.at("string=\"empty-char\" widget=\"|\""));
        assert_offers(&items, &FIELDS_OF_A_FORM);
        assert_once(&items, "keys_badge");
        assert_not_offered(&items, &["list.keys_badge", "keys_view.keys_badge", "form.keys_formonly", "keys_money", "keys_widget", "keys_view", "keys_alpha"]);
    });
    r.check("a form with js_class: its own keys once", || {
        let items = offered(session, v, v.at("string=\"formjs-empty\" widget=\"|\""));
        assert_offers(&items, &FIELDS_OF_A_FORM);
        assert_once(&items, "keys_badge");
        assert_once(&items, "keys_formonly");
        assert_not_offered(&items, &["keys_view.keys_badge", "form.keys_formonly", "list.keys_badge"]);
    });
    r.check("a list: list.<key> as <key>, once", || {
        let items = offered(session, v, v.at("string=\"list-empty\" widget=\"|\""));
        assert_offers(&items, &["keys_badge", "keys_numeric", "char"]);
        assert_once(&items, "keys_badge");
        assert_not_offered(&items, &["list.keys_badge", "form.keys_formonly", "keys_formonly", "keys_money"]);
    });
    r.check("a pivot: the formatters", || {
        let items = offered(session, v, v.at("string=\"pivot-empty\" widget=\"|\""));
        assert_offers(&items, &["keys_money", "char"]);
        assert_not_offered(&items, &["keys_badge", "keys_formonly"]);
    });
    r.check("the value of <attribute name=\"widget\"> in an extension of a list", || {
        let items = offered(session, v, v.at("<attribute name=\"widget\">|</attribute>"));
        assert_offers(&items, &["keys_badge", "keys_numeric"]);
        assert_once(&items, "keys_badge");
        assert_not_offered(&items, &["list.keys_badge", "keys_money", "keys_widget"]);
    });
    r.finish("completion of widget by view type");
}

fn case_xml_completion_of_other_places(session: &mut SessionInfo, w: &mut XmlWorld) {
    let v = &w.views;
    let mut r = Report::default();
    r.check("<widget name=\"\">", || {
        let items = offered(session, v, v.at("<widget name=\"|\"/>"));
        assert_offers(&items, &["keys_widget"]);
        assert_not_offered(&items, &["keys_badge", "keys_view", "keys_money"]);
    });
    r.check("js_class=\"\"", || {
        let items = offered(session, v, v.at("<form js_class=\"|\">"));
        assert_offers(&items, &["keys_view"]);
        assert_not_offered(&items, &["keys_badge", "keys_widget", "keys_action"]);
    });
    r.check("examples=\"\"", || {
        let items = offered(session, v, v.at("<kanban examples=\"|\">"));
        assert_offers(&items, &["keys_examples"]);
        assert_not_offered(&items, &["keys_badge", "keys_view"]);
    });
    r.check("<owl-component name=\"\">", || {
        let items = offered(session, v, v.at("<owl-component name=\"|\"/>"));
        assert_offers(&items, &["KeysPublic"]);
        assert_not_offered(&items, &["keys_badge", "keys_view"]);
    });
    r.check("the text of <field name=\"tag\"> of a client action", || {
        let items = offered(session, v, v.at("<field name=\"tag\">|</field>"));
        assert_offers(&items, &["keys_action", "keys_action_other"]);
        assert_not_offered(&items, &["keys_alpha", "keys_badge", "keys_view"]);
    });
    r.finish("completion of the other places of section 4");
}

/// A widget whose `supportedTypes` exclude the type of the field goes last, not hidden; each item is a text edit
fn case_xml_completion_order_and_edits(session: &mut SessionInfo, w: &mut XmlWorld) {
    let v = &w.views;
    let mut r = Report::default();
    let rank = |items: &[Offered], label: &str| -> String {
        items.iter().find(|i| i.label == label).unwrap_or_else(|| panic!("{label:?} is not offered")).sort.clone()
    };
    r.check("a char field: keys_badge (char) before keys_numeric (float, integer)", || {
        let items = offered(session, v, v.at("string=\"empty-char\" widget=\"|\""));
        assert!(rank(&items, "keys_badge") < rank(&items, "keys_numeric"), "sort texts: {:?} and {:?}", rank(&items, "keys_badge"), rank(&items, "keys_numeric"));
    });
    r.check("a float field: keys_numeric before keys_badge", || {
        let items = offered(session, v, v.at("string=\"empty-float\" widget=\"|\""));
        assert!(rank(&items, "keys_numeric") < rank(&items, "keys_badge"), "sort texts: {:?} and {:?}", rank(&items, "keys_numeric"), rank(&items, "keys_badge"));
        assert_offers(&items, &["keys_badge"]);
    });
    r.check("the edit replaces the empty value", || {
        let at = v.at("string=\"empty-char\" widget=\"|\"");
        let items = offered(session, v, at);
        assert_eq!(edit_of(&items, "keys_badge"), &(Range::new(at, at), "keys_badge".to_string()));
    });
    r.check("the edit of a stripped prefix is the stripped key", || {
        let at = v.at("string=\"list-empty\" widget=\"|\"");
        let items = offered(session, v, at);
        assert_eq!(edit_of(&items, "keys_badge"), &(Range::new(at, at), "keys_badge".to_string()));
    });
    r.finish("completion order and text edits in XML");
}

fn case_xml_references(session: &mut SessionInfo, w: &mut XmlWorld) {
    let (v, g, c, f) = (&w.views, &w.reg, &w.cons, &w.far);
    let mut r = Report::default();
    let plain: Sites = vec![
        site(g, "add(\"|keys_badge|\", keysBadgeField)"),
        site(c, "category(\"fields\").get(\"|keys_badge|\")"),
        site(f, "category(\"fields\").get(\"|keys_badge|\")"),
        site(v, "string=\"form-badge\" widget=\"|keys_badge|\""),
        site(v, "string=\"orphan-badge\" widget=\"|keys_badge|\""),
    ];
    // not in it: the list, js_class, pivot and kanban uses, `t-options`
    r.check("the plain key, from XML", || expect_refs(session, v, cursor(v, "string=\"form-badge\" widget=\"|keys_badge|\""), &plain));
    r.check("the plain key, from the add", || expect_refs(session, g, cursor(g, "add(\"|keys_badge|\", keysBadgeField)"), &plain));
    r.check("the plain key, from the JS get", || expect_refs(session, c, cursor(c, "category(\"fields\").get(\"|keys_badge|\")"), &plain));
    let list: Sites = vec![
        site(g, "add(\"|list.keys_badge|\""),
        site(v, "string=\"list-badge\" widget=\"|keys_badge|\""),
        site(v, "string=\"ext-list-badge\" widget=\"|keys_badge|\""),
        site(v, "<attribute name=\"widget\">|keys_badge|</attribute>"),
    ];
    r.check("list.<key> against <key>, from XML", || expect_refs(session, v, cursor(v, "string=\"list-badge\" widget=\"|keys_badge|\""), &list));
    r.check("list.<key> against <key>, from the add", || expect_refs(session, g, cursor(g, "add(\"|list.keys_badge|\""), &list));
    let mut with_js_class: Sites = vec![site(g, "add(\"|keys_view.keys_badge|\""), site(v, "string=\"formjs-badge\" widget=\"|keys_badge|\"")];
    if w.major >= 18 {
        with_js_class.push(site(v, "string=\"listjs-badge\" widget=\"|keys_badge|\""));
    }
    r.check("<js_class>.<key>", || expect_refs(session, v, cursor(v, "string=\"formjs-badge\" widget=\"|keys_badge|\""), &with_js_class));
    let mut views: Sites = vec![
        site(g, "add(\"|keys_view|\", keysView)"),
        site(v, "<form js_class=\"|keys_view|\">"),
        site(v, "<attribute name=\"js_class\">|keys_view|</attribute>"),
    ];
    if w.major >= 18 {
        views.push(site(v, "<list js_class=\"|keys_view|\">"));
    }
    r.check("js_class, from the add", || expect_refs(session, g, cursor(g, "add(\"|keys_view|\", keysView)"), &views));
    r.check("js_class, from XML", || expect_refs(session, v, cursor(v, "<form js_class=\"|keys_view|\">"), &views));
    let money: Sites = vec![
        site(g, "add(\"|keys_money|\", formatMoney)"),
        site(v, "string=\"pivot-money\" widget=\"|keys_money|\""),
        site(v, "string=\"graph-money\" widget=\"|keys_money|\""),
        site(v, "string=\"orphan-money\" widget=\"|keys_money|\""),
    ];
    r.check("a formatter: pivot and graph uses, not the list's", || expect_refs(session, v, cursor(v, "string=\"pivot-money\" widget=\"|keys_money|\""), &money));
    let action: Sites = vec![site(g, "add(\"|keys_action|\", KeysAction)"), site(v, "<field name=\"tag\">|keys_action|</field>")];
    r.check("the tag of a client action, not the tag of a window action", || expect_refs(session, v, cursor(v, "<field name=\"tag\">|keys_action|</field>"), &action));
    r.check("a view widget", || {
        expect_refs(session, v, cursor(v, "<widget name=\"|keys_widget|\"/>"), &[site(g, "add(\"|keys_widget|\", keysWidget)"), site(v, "<widget name=\"|keys_widget|\"/>")]);
    });
    r.check("kanban examples", || {
        expect_refs(session, g, cursor(g, "add(\"|keys_examples|\", keysExamples)"), &[site(g, "add(\"|keys_examples|\", keysExamples)"), site(v, "examples=\"|keys_examples|\"")]);
    });
    r.check("a public component", || {
        expect_refs(session, v, cursor(v, "<owl-component name=\"|KeysPublic|\"/>"), &[site(g, "add(\"|KeysPublic|\", KeysPublic)"), site(v, "<owl-component name=\"|KeysPublic|\"/>")]);
    });
    r.check("the highlight of a JS key does not search XML", || {
        assert_eq!(highlights(session, c, cursor(c, "category(\"fields\").get(\"|keys_badge|\")")), vec![site(c, "category(\"fields\").get(\"|keys_badge|\")").1]);
    });
    r.finish("references from and to XML");
}

/// The references of a template name are those of today
fn case_xml_references_keep_the_template_names(session: &mut SessionInfo, w: &mut XmlWorld) {
    let (x, c) = (&w.cons_xml, &w.cons);
    let found: Vec<(String, u32)> = refs(session, x, cursor(x, "t-name=\"|module_keys.KeysConsumer|\"")).into_iter().map(|(p, r)| (p, r.start.line)).collect();
    let wanted = [(x.path.clone(), span(x, "t-name=\"|module_keys.KeysConsumer|\"").start.line), (c.path.clone(), span(c, "static template = \"|module_keys.KeysConsumer|\"").start.line)];
    let mut r = Report::default();
    for wanted in wanted {
        r.check(format!("the template name is referenced at {wanted:?}"), || assert!(found.contains(&wanted), "references {found:?}"));
    }
    r.finish("references of a template name");
}

// ————————————————————————————————————————————— lifecycle —————————————————————————————————————————————

struct LifeWorld {
    root: std::path::PathBuf,
    reg: Doc,
    uses: Doc,
    fields: Doc,
    xml: Doc,
}

impl LifeWorld {
    fn reset(&mut self, session: &mut SessionInfo) {
        for doc in [&mut self.reg, &mut self.uses, &mut self.fields, &mut self.xml] {
            doc.reset(session);
        }
    }

    fn path(&self, relative: &str) -> String {
        self.root.join(relative).sanitize()
    }

    /// `registrations of life_reg.js` at `snippet`
    fn a(&self) -> (String, Range) {
        site(&self.reg, "add(\"|keys_life_a|\"")
    }
}

type LifeCase = fn(&mut SessionInfo, &mut LifeWorld);

const LIFE_BROKEN_TAIL: &str = "foo(\n";

#[test]
/// Edits, a file that stops parsing, creation, rename and deletion of files. Uses TypeScript when `TYPESCRIPT_COMMAND` is set.
fn test_js_registry_keys_lifecycle() {
    let rig = Rig::new(false);
    let _one_typescript = rig.typescript.as_ref().map(|_| crate::test_typescript_bridge::one_at_a_time());
    let (mut odoo, config) = rig.server(false, &[]);
    let (mut session, _events) = rig.session(&mut odoo, config);
    let mut w = LifeWorld {
        root: rig.root.clone(),
        reg: Doc::open(&mut session, &rig.path("module_keys/static/src/life_reg.js")),
        uses: Doc::open(&mut session, &rig.path("module_keys/static/src/life_use.js")),
        fields: Doc::open(&mut session, &rig.path("module_keys/static/src/life_fields.js")),
        xml: Doc::open(&mut session, &rig.path("module_keys/views/life_views.xml")),
    };
    let cases: [LifeCase; 9] = [
        case_life_edit_moves_the_keys,
        case_life_edit_adds_and_renames_keys,
        case_life_broken_file_keeps_its_keys,
        case_life_lines_added_to_a_broken_file,
        case_life_broken_file_repaired,
        case_life_file_broken_from_the_start,
        case_life_created_renamed_deleted,
        case_life_open_file_deleted,
        case_life_xml_follows_js,
    ];
    run_no_fail_fast(cases, |case| {
        w.reset(&mut session);
        case(&mut session, &mut w);
        w.reset(&mut session);
    });
}

fn use_site(w: &LifeWorld, key: &str) -> Position {
    cursor(&w.uses, &format!("useService(\"|{key}|\")"))
}

fn life_def(w: &LifeWorld, session: &mut SessionInfo, key: &str) -> Sites {
    defs(session, &w.uses, use_site(w, key))
}

/// Lines added above the registrations: every key is where its text now is
fn case_life_edit_moves_the_keys(session: &mut SessionInfo, w: &mut LifeWorld) {
    let mut r = Report::default();
    r.check("the keys of the disk", || {
        assert_eq!(life_def(w, session, "keys_life_a"), vec![w.a()]);
        assert_eq!(life_def(w, session, "keys_life_b"), vec![site(&w.reg, "add(\"|keys_life_b|\"")]);
    });
    let text = fixture::LIFE_REG_JS.replacen("registry.category(\"services\").add(\"keys_life_a\"", "const note = \"日本😀\";\n\n/* 😀 */ registry.category(\"services\").add(\"keys_life_a\"", 1);
    w.reg.set_text(session, &text);
    r.check("after lines and non-ASCII text added above and before", || {
        assert_eq!(w.a().1.start.line, 5);
        assert_eq!(life_def(w, session, "keys_life_a"), vec![w.a()]);
        assert_eq!(life_def(w, session, "keys_life_b"), vec![site(&w.reg, "add(\"|keys_life_b|\"")]);
        expect_hover_words(session, &w.uses, use_site(w, "keys_life_a"), &["keys_life_a", "services"]);
    });
    w.reg.reset(session);
    r.check("after the edit is undone", || assert_eq!(life_def(w, session, "keys_life_a"), vec![w.a()]));
    r.finish("an edit moves the keys");
}

fn case_life_edit_adds_and_renames_keys(session: &mut SessionInfo, w: &mut LifeWorld) {
    let mut r = Report::default();
    r.check("a key used before it is registered: nothing", || assert!(life_def(w, session, "keys_life_c").is_empty()));
    let text = fixture::LIFE_REG_JS.replacen("keys_life_a", "keys_life_c", 1);
    w.reg.set_text(session, &text);
    r.check("renamed in the registration: the new key is found, the old is gone", || {
        assert_eq!(life_def(w, session, "keys_life_c"), vec![site(&w.reg, "add(\"|keys_life_c|\"")]);
        assert!(life_def(w, session, "keys_life_a").is_empty(), "the old name still resolves");
        assert!(hover_at(session, &w.uses, use_site(w, "keys_life_a")).is_none(), "the old name still has a hover");
        assert_eq!(life_def(w, session, "keys_life_b"), vec![site(&w.reg, "add(\"|keys_life_b|\"")]);
    });
    r.check("completion offers exactly the new keys", || {
        let (items, _) = complete(session, &mut w.uses, &fixture::LIFE_USE_JS.replacen("    useService(\"keys_life_crooked\");", "    useService(\"|\");", 1));
        assert_offers(&items, &["keys_life_c", "keys_life_b"]);
        assert_not_offered(&items, &["keys_life_a"]);
    });
    w.uses.reset(session);
    w.reg.reset(session);
    r.check("registered again by the disk text", || assert_eq!(life_def(w, session, "keys_life_a"), vec![w.a()]));
    r.finish("an edit adds and renames keys");
}

/// A file that does not parse keeps the keys of its last good text
fn case_life_broken_file_keeps_its_keys(session: &mut SessionInfo, w: &mut LifeWorld) {
    let mut r = Report::default();
    let broken = format!("{}{LIFE_BROKEN_TAIL}", fixture::LIFE_REG_JS);
    w.reg.set_text(session, &broken);
    r.check("both keys resolve at their lines", || {
        assert_eq!(life_def(w, session, "keys_life_a"), vec![w.a()]);
        assert_eq!(life_def(w, session, "keys_life_b"), vec![site(&w.reg, "add(\"|keys_life_b|\"")]);
        expect_hover_words(session, &w.uses, use_site(w, "keys_life_b"), &["keys_life_b", "services"]);
    });
    r.check("completion still offers them", || {
        let (items, _) = complete(session, &mut w.uses, &fixture::LIFE_USE_JS.replacen("    useService(\"keys_life_crooked\");", "    useService(\"|\");", 1));
        assert_offers(&items, &["keys_life_a", "keys_life_b"]);
    });
    w.uses.reset(session);
    r.finish("a broken file keeps its keys");
}

/// Lines added above the keys of a file that does not parse: the kept offsets move with the text
fn case_life_lines_added_to_a_broken_file(session: &mut SessionInfo, w: &mut LifeWorld) {
    let mut r = Report::default();
    w.reg.set_text(session, &format!("{}{LIFE_BROKEN_TAIL}", fixture::LIFE_REG_JS));
    let two_lines = fixture::LIFE_REG_JS.replacen("registry.category(\"services\").add(\"keys_life_a\"", "const one = 1;\nconst two = 2;\nregistry.category(\"services\").add(\"keys_life_a\"", 1);
    w.reg.set_text(session, &format!("{two_lines}{LIFE_BROKEN_TAIL}"));
    r.check("two lines added above the first key", || {
        assert_eq!(w.a().1.start.line, 5);
        assert_eq!(life_def(w, session, "keys_life_a"), vec![w.a()]);
        assert_eq!(life_def(w, session, "keys_life_b"), vec![site(&w.reg, "add(\"|keys_life_b|\"")]);
    });
    let accents = two_lines.replacen("const one = 1;", "const one = \"日本😀 naïve\";", 1).replacen("registry.category(\"services\").add(\"keys_life_a\"", "/* 😀 ï */ registry.category(\"services\").add(\"keys_life_a\"", 1);
    w.reg.set_text(session, &format!("{accents}{LIFE_BROKEN_TAIL}"));
    r.check("non-ASCII text added above and on the line of the key", || {
        assert_eq!(life_def(w, session, "keys_life_a"), vec![w.a()]);
        assert_eq!(life_def(w, session, "keys_life_b"), vec![site(&w.reg, "add(\"|keys_life_b|\"")]);
    });
    let shorter = fixture::LIFE_REG_JS.replacen("import { registry } from \"@web/core/registry\";\n", "", 1);
    w.reg.set_text(session, &format!("{shorter}{LIFE_BROKEN_TAIL}"));
    r.check("a line removed above the keys", || {
        assert_eq!(life_def(w, session, "keys_life_a"), vec![w.a()]);
        assert_eq!(life_def(w, session, "keys_life_b"), vec![site(&w.reg, "add(\"|keys_life_b|\"")]);
    });
    r.finish("lines added to a broken file");
}

/// The repaired file has its new keys: the old ones that it dropped are gone
fn case_life_broken_file_repaired(session: &mut SessionInfo, w: &mut LifeWorld) {
    let mut r = Report::default();
    w.reg.set_text(session, &format!("{}{LIFE_BROKEN_TAIL}", fixture::LIFE_REG_JS));
    let repaired = "/** @odoo-module **/
import { registry } from \"@web/core/registry\";

registry.category(\"services\").add(\"keys_life_b\", { start() { return {}; } });
registry.category(\"services\").add(\"keys_life_c\", { start() { return {}; } });
";
    w.reg.set_text(session, repaired);
    r.check("the repaired text: new key, kept key, dropped key", || {
        assert_eq!(life_def(w, session, "keys_life_c"), vec![site(&w.reg, "add(\"|keys_life_c|\"")]);
        assert_eq!(life_def(w, session, "keys_life_b"), vec![site(&w.reg, "add(\"|keys_life_b|\"")]);
        assert!(life_def(w, session, "keys_life_a").is_empty(), "a key the repaired text no longer registers resolves");
    });
    w.reg.set_text(session, &format!("{repaired}{LIFE_BROKEN_TAIL}"));
    r.check("broken again: the repaired keys are the kept ones", || {
        assert_eq!(life_def(w, session, "keys_life_c"), vec![site(&w.reg, "add(\"|keys_life_c|\"")]);
        assert!(life_def(w, session, "keys_life_a").is_empty());
    });
    w.reg.reset(session);
    r.check("the disk text again", || {
        assert_eq!(life_def(w, session, "keys_life_a"), vec![w.a()]);
        assert!(life_def(w, session, "keys_life_c").is_empty());
    });
    r.finish("a broken file is repaired");
}

/// Broken on the disk from the start: its keys are read when it parses; once read, they are kept
fn case_life_file_broken_from_the_start(session: &mut SessionInfo, w: &mut LifeWorld) {
    let mut r = Report::default();
    r.check("nothing before the file parses", || assert!(life_def(w, session, "keys_life_crooked").is_empty()));
    let path = w.path("module_keys/static/src/life_crooked.js");
    let mut crooked = Doc::open_text(session, &path, &fixture::LIFE_CROOKED_JS.replace("foo(\n", ""));
    r.check("the file as an editor repairs it", || {
        assert_eq!(life_def(w, session, "keys_life_crooked"), vec![site(&crooked, "add(\"|keys_life_crooked|\"")]);
    });
    crooked.set_text(session, fixture::LIFE_CROOKED_JS);
    r.check("broken again: kept", || {
        assert_eq!(life_def(w, session, "keys_life_crooked"), vec![site(&crooked, "add(\"|keys_life_crooked|\"")]);
    });
    crooked.close(session);
    r.finish("a file broken from the start");
}

fn did_create(session: &mut SessionInfo, path: &str) {
    Odoo::handle_did_create(session, CreateFilesParams { files: vec![FileCreate { uri: FileMgr::pathname2uri(path).to_string() }] });
}

fn did_delete(session: &mut SessionInfo, path: &str) {
    Odoo::handle_did_delete(session, DeleteFilesParams { files: vec![FileDelete { uri: FileMgr::pathname2uri(path).to_string() }] });
}

fn did_rename(session: &mut SessionInfo, from: &str, to: &str) {
    Odoo::handle_did_rename(session, RenameFilesParams {
        files: vec![FileRename { old_uri: FileMgr::pathname2uri(from).to_string(), new_uri: FileMgr::pathname2uri(to).to_string() }],
    });
}

const LIFE_NEW_JS: &str = "/** @odoo-module **/
import { registry } from \"@web/core/registry\";

registry.category(\"services\").add(\"keys_life_new\", { start() { return {}; } });
";

fn case_life_created_renamed_deleted(session: &mut SessionInfo, w: &mut LifeWorld) {
    let mut r = Report::default();
    let created = w.path("module_keys/static/src/life_new.js");
    let moved = w.path("module_keys/static/src/life_moved.js");
    r.check("before the file exists", || assert!(life_def(w, session, "keys_life_new").is_empty()));
    fs::write(&created, LIFE_NEW_JS).unwrap();
    did_create(session, &created);
    r.check("created: found at its place", || {
        let file = Doc::unopened(&created);
        assert_eq!(life_def(w, session, "keys_life_new"), vec![site(&file, "add(\"|keys_life_new|\"")]);
        expect_hover_words(session, &w.uses, use_site(w, "keys_life_new"), &["keys_life_new", "life_new.js"]);
    });
    r.check("created: offered", || {
        let (items, _) = complete(session, &mut w.uses, &fixture::LIFE_USE_JS.replacen("    useService(\"keys_life_crooked\");", "    useService(\"|\");", 1));
        assert_offers(&items, &["keys_life_new"]);
    });
    w.uses.reset(session);
    fs::rename(&created, &moved).unwrap();
    did_rename(session, &created, &moved);
    r.check("renamed: found in the new file, not in the old", || {
        let file = Doc::unopened(&moved);
        assert_eq!(life_def(w, session, "keys_life_new"), vec![site(&file, "add(\"|keys_life_new|\"")]);
    });
    fs::remove_file(&moved).unwrap();
    did_delete(session, &moved);
    r.check("deleted: gone, not offered", || {
        assert!(life_def(w, session, "keys_life_new").is_empty(), "a deleted file's key resolves");
        assert!(hover_at(session, &w.uses, use_site(w, "keys_life_new")).is_none());
        let (items, _) = complete(session, &mut w.uses, &fixture::LIFE_USE_JS.replacen("    useService(\"keys_life_crooked\");", "    useService(\"|\");", 1));
        assert_not_offered(&items, &["keys_life_new"]);
    });
    w.uses.reset(session);
    r.finish("a file created, renamed and deleted");
}

/// The disk changes behind the editor, then a file open in the editor is deleted: it stays until `didClose`
fn case_life_open_file_deleted(session: &mut SessionInfo, w: &mut LifeWorld) {
    let mut r = Report::default();
    let path = w.path("module_keys/static/src/life_fields.js");
    let on_disk = fixture::LIFE_FIELDS_JS.replace("keys_life_field", "keys_life_field_disk");
    w.fields.close(session);
    fs::write(&path, &on_disk).unwrap();
    Odoo::handle_did_change_watched_files(session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri: FileMgr::pathname2uri(&path), typ: FileChangeType::CHANGED }] });
    r.check("changed on the disk: the new key, not the old", || {
        let found = defs(session, &w.xml, cursor(&w.xml, "string=\"life-field\" widget=\"|keys_life_field|\""));
        assert!(found.is_empty(), "the old key resolves: {found:?}");
        let text = fixture::LIFE_USE_JS
            .replacen("import { useService }", "import { registry } from \"@web/core/registry\";\nimport { useService }", 1)
            .replacen("    useService(\"keys_life_crooked\");", "    registry.category(\"fields\").get(\"|\");", 1);
        let (items, _) = complete(session, &mut w.uses, &text);
        assert_offers(&items, &["keys_life_field_disk"]);
        assert_not_offered(&items, &["keys_life_field"]);
    });
    w.uses.reset(session);
    fs::write(&path, fixture::LIFE_FIELDS_JS).unwrap();
    Odoo::handle_did_change_watched_files(session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri: FileMgr::pathname2uri(&path), typ: FileChangeType::CHANGED }] });
    w.fields.reset(session);
    r.check("changed back", || {
        let found = defs(session, &w.xml, cursor(&w.xml, "string=\"life-field\" widget=\"|keys_life_field|\""));
        assert_eq!(found, vec![site(&w.fields, "add(\"|keys_life_field|\"")]);
    });
    // an open file that is deleted stays indexed until the editor closes it
    fs::remove_file(&path).unwrap();
    did_delete(session, &path);
    r.check("deleted while open: still there", || {
        let found = defs(session, &w.xml, cursor(&w.xml, "string=\"life-field\" widget=\"|keys_life_field|\""));
        assert_eq!(found, vec![site(&w.fields, "add(\"|keys_life_field|\"")]);
    });
    w.fields.close(session);
    r.check("closed after the delete: gone", || {
        let found = defs(session, &w.xml, cursor(&w.xml, "string=\"life-field\" widget=\"|keys_life_field|\""));
        assert!(found.is_empty(), "the deleted file's key resolves: {found:?}");
    });
    fs::write(&path, fixture::LIFE_FIELDS_JS).unwrap();
    did_create(session, &path);
    w.fields.reset(session);
    r.finish("the disk changes and an open file is deleted");
}

fn case_life_xml_follows_js(session: &mut SessionInfo, w: &mut LifeWorld) {
    let mut r = Report::default();
    let at = |w: &LifeWorld| cursor(&w.xml, "string=\"life-field\" widget=\"|keys_life_field|\"");
    r.check("a key of a JS file used in XML", || {
        assert_eq!(defs(session, &w.xml, at(w)), vec![site(&w.fields, "add(\"|keys_life_field|\"")]);
        expect_hover_words(session, &w.xml, at(w), &["fields", "keys_life_field", "module_keys"]);
        expect_refs(session, &w.xml, at(w), &[site(&w.fields, "add(\"|keys_life_field|\""), site(&w.xml, "string=\"life-field\" widget=\"|keys_life_field|\"")]);
    });
    w.fields.set_text(session, &fixture::LIFE_FIELDS_JS.replace("keys_life_field", "keys_life_renamed"));
    r.check("renamed in the JS: the XML use resolves to nothing", || {
        let found = defs(session, &w.xml, at(w));
        assert!(found.is_empty(), "definitions {found:?}");
        assert!(hover_at(session, &w.xml, at(w)).is_none());
    });
    w.fields.reset(session);
    w.fields.set_text(session, &format!("{}{LIFE_BROKEN_TAIL}", fixture::LIFE_FIELDS_JS));
    r.check("the JS stops parsing: the last good key stays", || {
        assert_eq!(defs(session, &w.xml, at(w)), vec![site(&w.fields, "add(\"|keys_life_field|\"")]);
    });
    w.fields.reset(session);
    r.check("the disk text again", || assert_eq!(defs(session, &w.xml, at(w)), vec![site(&w.fields, "add(\"|keys_life_field|\"")]));
    r.finish("XML follows the JS files");
}

// ————————————————————————————————————————————— modules_scope = "dependencies" —————————————————————————————————————————————

#[test]
/// `modules_scope = "dependencies"`: hover, definition and completion never load a module; references load the modules that
/// spell the key quoted, and no other. Uses TypeScript when `TYPESCRIPT_COMMAND` is set.
fn test_js_registry_keys_unloaded_modules() {
    let rig = Rig::new(false);
    let far_root = TempDir::new().expect("second addons root");
    let far_path = std::fs::canonicalize(far_root.path()).unwrap();
    fixture::write_far(&far_path, "'module_keys'", true);
    fixture::write_decoy(&far_path);
    let _one_typescript = rig.typescript.as_ref().map(|_| crate::test_typescript_bridge::one_at_a_time());
    let (mut odoo, config) = rig.server(true, &[&far_path]);
    let (mut session, _events) = rig.session(&mut odoo, config);
    let mut r = Report::default();
    r.check("start: the closure of the workspace module only", || {
        for name in ["module_keys", "web", "base"] {
            assert!(loaded(&session, name), "{name} is not loaded");
        }
        for name in ["module_keys_far", "module_keys_decoy"] {
            assert!(!loaded(&session, name), "{name} is loaded at start");
        }
    });
    let src = |name: &str| rig.path(&format!("module_keys/static/src/{name}"));
    let mut cons = Doc::open(&mut session, &src("consumers.js"));
    let reg = Doc::open(&mut session, &src("registrations.js"));
    let mut scratch_doc = Doc::open(&mut session, &src("scratch.js"));
    let views = Doc::open(&mut session, &rig.path("module_keys/views/keys_views.xml"));
    let far_js = far_path.join("module_keys_far/static/src/far.js").sanitize();
    let far_xml = far_path.join("module_keys_far/views/far_views.xml").sanitize();
    r.check("the keys of the closure resolve", || {
        expect_defs(&mut session, &cons, cursor(&cons, "useService(\"|keys_alpha|\")"), &[site(&reg, "add(\"|keys_alpha|\", keysAlpha)")]);
        expect_defs(&mut session, &views, cursor(&views, "string=\"form-badge\" widget=\"|keys_badge|\""), &[site(&reg, "add(\"|keys_badge|\", keysBadgeField)")]);
    });
    r.check("definition and hover of a key of an unloaded module: as before, and nothing is loaded", || {
        expect_nothing(&mut session, &cons, cursor(&cons, "useService(\"|keys_far_only|\")"));
        assert!(!loaded(&session, "module_keys_far"), "a definition loaded module_keys_far");
    });
    r.check("completion offers the closure, loads nothing", || {
        let (items, _) = complete(&mut session, &mut scratch_doc, &scratch("    const x = useService(\"|\");"));
        assert_offers(&items, &["keys_alpha", "orm"]);
        assert_not_offered(&items, &["keys_far_only"]);
        assert!(!loaded(&session, "module_keys_far") && !loaded(&session, "module_keys_decoy"), "a completion loaded a module");
    });
    r.check("XML completion loads nothing either", || {
        let items = offered(&mut session, &views, views.at("string=\"empty-char\" widget=\"|\""));
        assert_offers(&items, &["keys_badge"]);
        assert!(!loaded(&session, "module_keys_far"), "a completion loaded module_keys_far");
    });
    let alpha_here: Sites = vec![
        site(&reg, "add(\"|keys_alpha|\", keysAlpha)"),
        site(&cons, "useService(\"|keys_alpha|\")"),
        site(&cons, "this.env.services.|keys_alpha|;"),
        site(&cons, "env.services[\"|keys_alpha|\"]"),
        site(&cons, "this.services.|keys_alpha|;"),
        site(&cons, "category(\"services\").contains(\"|keys_alpha|\")"),
        site(&cons, "category(\"services\").get(\"|keys_alpha|\")"),
        site(&cons, "dependencies: [\"|keys_alpha|\", \"orm\"]"),
        site(&cons, "remove(\"|keys_alpha|\")"),
    ];
    let far = Doc::unopened(&far_js);
    let at = cursor(&cons, "useService(\"|keys_alpha|\")");
    let found = refs(&mut session, &cons, at);
    r.check("references of a service load the module that names it quoted", || {
        assert!(loaded(&session, "module_keys_far"), "references did not load module_keys_far, which uses \"keys_alpha\"");
    });
    r.check("references of a service do not load a module that only spells the letters", || {
        assert!(!loaded(&session, "module_keys_decoy"), "references loaded module_keys_decoy");
    });
    r.check("references of a service: all uses, exactly", || {
        let mut expected = alpha_here.clone();
        expected.push(site(&far, "useService(\"|keys_alpha|\")"));
        expected.sort_by_key(|(p, r)| (p.clone(), r.start.line, r.start.character));
        assert_eq!(found, expected, "references of keys_alpha");
    });
    r.check("after the load the key of that module resolves", || {
        expect_defs(&mut session, &cons, cursor(&cons, "useService(\"|keys_far_only|\")"), &[site(&far, "add(\"|keys_far_only|\"")]);
    });
    r.check("references of an XML key load the module with the view", || {
        let far_view = Doc::unopened(&far_xml);
        let mut expected: Sites = vec![
            site(&reg, "add(\"|keys_badge|\", keysBadgeField)"),
            site(&cons, "category(\"fields\").get(\"|keys_badge|\")"),
            site(&views, "string=\"form-badge\" widget=\"|keys_badge|\""),
            site(&views, "string=\"orphan-badge\" widget=\"|keys_badge|\""),
            site(&far, "category(\"fields\").get(\"|keys_badge|\")"),
            site(&far_view, "string=\"far-badge\" widget=\"|keys_badge|\""),
        ];
        expected.sort_by_key(|(p, r)| (p.clone(), r.start.line, r.start.character));
        let found = refs(&mut session, &views, cursor(&views, "string=\"form-badge\" widget=\"|keys_badge|\""));
        assert_eq!(found, expected, "references of keys_badge");
        assert!(!loaded(&session, "module_keys_decoy"), "references loaded module_keys_decoy");
    });
    cons.close(&mut session);
    r.finish("modules_scope = \"dependencies\"");
}

// ————————————————— The review of steps 1 to 6 (docs/work/js-impl/REVIEW-C1.md): H1, M1, M2, L1 to L7, N2 —————————————————
//
// One more addon, `module_rev` (depends on `web`), written into the same root as the others. One session; the cases
// report their failed checks together. They are red until the findings are fixed, except the checks that say so.

const REV_MANIFEST: &str = "{
    'name': 'Module Rev',
    'version': '1.0',
    'depends': ['web'],
    'data': ['views/rev_views.xml', 'views/rev_tag.xml', 'views/rev_scratch.xml'],
    'assets': {
        'web.assets_backend': ['module_rev/static/src/**/*'],
        'web.assets_unit_tests': ['module_rev/static/tests/**/*'],
    },
    'installable': True,
}
";

const REV_MODEL_PY: &str = "from odoo import fields, models


class RevThing(models.Model):
    _name = 'rev.thing'
    _description = 'Rev thing'

    name = fields.Char()
    line_ids = fields.One2many('rev.line', 'thing_id')


class RevLine(models.Model):
    _name = 'rev.line'
    _description = 'Rev line'

    name = fields.Char()
    thing_id = fields.Many2one('rev.thing')
";

const REV_REG_JS: &str = r#"/** @odoo-module **/
import { Component } from "@odoo/owl";
import { registry } from "@web/core/registry";

class RevComp extends Component {}
class RevAction extends Component {}
const REV_DUAL = "rev_dual";

registry.category("services").add("rev_svc", { start() { return {}; } });
registry.category("services").add("rev_mocked", { start() { return {}; } });
registry.category("services").add(REV_DUAL, { start() { return {}; } });
registry.category("fields").add(REV_DUAL, { component: RevComp });
registry.category("fields").add("rev_field", { component: RevComp });
registry.category("fields").add("rev_w", { component: RevComp });
registry.category("fields").add("list.rev_w", { component: RevComp });
registry.category("actions").add("rev_action", RevAction);
"#;

const REV_USE_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";
import { useService } from "@web/core/utils/hooks";

export function useRev() {
    useService("rev_mocked");
    useService("rev_test_only");
    useService("action");
    useService("rev_svc");
    useService("rev_dual");
    registry.category("fields").get("rev_dual");
}
"#;

const REV_TESTS_USE_JS: &str = r#"/** @odoo-module **/
import { useService } from "@web/core/utils/hooks";

export function useRevInTests() {
    useService("rev_mocked");
}
"#;

const REV_MOCKS_A_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("services").add("rev_mocked", { start() { return { a: 1 }; } }, { force: true });
registry.category("services").add("rev_test_only", { start() { return { a: 1 }; } }, { force: true });
"#;

const REV_MOCKS_B_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("services").add("rev_mocked", { start() { return { b: 1 }; } }, { force: true });
registry.category("services").add("rev_test_only", { start() { return { b: 1 }; } }, { force: true });
"#;

const REV_LIFE_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("services").add("rev_life_a", { start() { return {}; } });
"#;

const REV_LIFE_USE_JS: &str = r#"/** @odoo-module **/
import { useService } from "@web/core/utils/hooks";

export function useRevLife() {
    useService("rev_life_a");
}
"#;

const REV_SCRATCH_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

export function revScratch() {
}
"#;

const REV_TPL_XML: &str = r#"<templates xml:space="preserve">
    <t t-name="module_rev.RevTpl">
        <div t-if="env.services.rev_svc">rev</div>
    </t>
</templates>
"#;

const REV_TAG_XML: &str = r#"<odoo>
    <record id="rev_action_client" model="ir.actions.client">
        <field name="name">Rev</field>
        <field name="tag">
            rev_action
        </field>
    </record>
</odoo>
"#;

const REV_SCRATCH_XML: &str = r#"<odoo>
    <record id="rev_scratch_view" model="ir.ui.view">
        <field name="name">rev.scratch.form</field>
        <field name="model">rev.thing</field>
        <field name="arch" type="xml">
            <form>
                <field name="name"/>
            </form>
        </field>
    </record>
</odoo>
"#;

fn rev_views_xml(major: u32) -> String {
    let list = if major >= 18 { "list" } else { "tree" };
    format!(
        r#"<odoo>
    <record id="rev_thing_form" model="ir.ui.view">
        <field name="name">rev.thing.form</field>
        <field name="model">rev.thing</field>
        <field name="arch" type="xml">
            <form>
                <field name="name" string="root-w" widget="rev_w"/>
                <field name="line_ids">
                    <{list}>
                        <field name="name"/>
                    </{list}>
                </field>
            </form>
        </field>
    </record>

    <record id="rev_thing_form_ext" model="ir.ui.view">
        <field name="name">rev.thing.form.ext</field>
        <field name="model">rev.thing</field>
        <field name="inherit_id" ref="rev_thing_form"/>
        <field name="arch" type="xml">
            <xpath expr="//field[@name='line_ids']/{list}/field[@name='name']" position="after">
                <field name="name" string="ext-sub-after" widget="rev_w"/>
            </xpath>
            <xpath expr="//field[@name='line_ids']/{list}/field[@name='name']" position="attributes">
                <attribute name="widget">rev_w</attribute>
            </xpath>
        </field>
    </record>
</odoo>
"#
    )
}

fn write_review_addon(root: &std::path::Path, major: u32) {
    for (relative, content) in [
        ("module_rev/__manifest__.py", REV_MANIFEST.to_string()),
        ("module_rev/__init__.py", "from . import models\n".to_string()),
        ("module_rev/models/__init__.py", "from . import rev\n".to_string()),
        ("module_rev/models/rev.py", REV_MODEL_PY.to_string()),
        ("module_rev/views/rev_views.xml", rev_views_xml(major)),
        ("module_rev/views/rev_tag.xml", REV_TAG_XML.to_string()),
        ("module_rev/views/rev_scratch.xml", REV_SCRATCH_XML.to_string()),
        ("module_rev/static/src/rev_reg.js", REV_REG_JS.to_string()),
        ("module_rev/static/src/rev_use.js", REV_USE_JS.to_string()),
        ("module_rev/static/src/rev_life.js", REV_LIFE_JS.to_string()),
        ("module_rev/static/src/rev_life_use.js", REV_LIFE_USE_JS.to_string()),
        ("module_rev/static/src/rev_scratch.js", REV_SCRATCH_JS.to_string()),
        ("module_rev/static/src/rev_tpl.xml", REV_TPL_XML.to_string()),
        ("module_rev/static/tests/rev_tests_use.js", REV_TESTS_USE_JS.to_string()),
        ("module_rev/static/tests/rev_mocks_a.js", REV_MOCKS_A_JS.to_string()),
        ("module_rev/static/tests/rev_mocks_b.js", REV_MOCKS_B_JS.to_string()),
    ] {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

struct RevWorld {
    reg: Doc,
    uses: Doc,
    tests_use: Doc,
    mocks_a: Doc,
    mocks_b: Doc,
    life: Doc,
    life_use: Doc,
    scratch: Doc,
    views: Doc,
    tag: Doc,
    scratch_xml: Doc,
    tpl: Doc,
    major: u32,
    typescript: bool,
}

impl RevWorld {
    fn reset(&mut self, session: &mut SessionInfo) {
        for doc in [&mut self.uses, &mut self.tests_use, &mut self.life, &mut self.life_use, &mut self.scratch, &mut self.views, &mut self.tag, &mut self.scratch_xml] {
            doc.reset(session);
        }
    }
}

type RevCase = fn(&mut SessionInfo, &mut RevWorld);

fn rev_scratch(body: &str) -> String {
    format!("/** @odoo-module **/\nimport {{ registry, Registry }} from \"@web/core/registry\";\n\nexport function revScratch() {{\n{body}\n}}\n")
}

/// `text` with the edit applied (ASCII text only)
fn apply_edit(text: &str, range: Range, new_text: &str) -> String {
    let offset = |p: Position| {
        let mut start = 0;
        for _ in 0..p.line {
            start += text[start..].find('\n').expect("line of the edit") + 1;
        }
        start + p.character as usize
    };
    format!("{}{new_text}{}", &text[..offset(range.start)], &text[offset(range.end)..])
}

fn sorted(mut sites: Sites) -> Sites {
    sites.sort_by_key(|(path, r)| (path.clone(), r.start.line, r.start.character));
    sites
}

#[test]
/// The findings of REVIEW-C1.md. Requires `COMMUNITY_PATH`; uses TypeScript when `TYPESCRIPT_COMMAND` is set.
fn test_js_registry_review_c1() {
    let rig = Rig::new(false);
    write_review_addon(&rig.root, rig.major);
    let _one_typescript = rig.typescript.as_ref().map(|_| crate::test_typescript_bridge::one_at_a_time());
    let (mut odoo, config) = rig.server(false, &[]);
    let (mut session, _events) = rig.session(&mut odoo, config);
    let p = |relative: &str| rig.path(&format!("module_rev/{relative}"));
    let mut w = RevWorld {
        reg: Doc::unopened(&p("static/src/rev_reg.js")),
        uses: Doc::open(&mut session, &p("static/src/rev_use.js")),
        tests_use: Doc::open(&mut session, &p("static/tests/rev_tests_use.js")),
        mocks_a: Doc::unopened(&p("static/tests/rev_mocks_a.js")),
        mocks_b: Doc::unopened(&p("static/tests/rev_mocks_b.js")),
        life: Doc::open(&mut session, &p("static/src/rev_life.js")),
        life_use: Doc::open(&mut session, &p("static/src/rev_life_use.js")),
        scratch: Doc::open(&mut session, &p("static/src/rev_scratch.js")),
        views: Doc::open(&mut session, &p("views/rev_views.xml")),
        tag: Doc::open(&mut session, &p("views/rev_tag.xml")),
        scratch_xml: Doc::open(&mut session, &p("views/rev_scratch.xml")),
        tpl: Doc::unopened(&p("static/src/rev_tpl.xml")),
        major: rig.major,
        typescript: rig.typescript.is_some(),
    };
    let cases: [RevCase; 11] = [
        case_rev_h1_tests_come_last,
        case_rev_m1_dependencies_of_plugins,
        case_rev_m2_this_services,
        case_rev_l1_extension_of_a_subview,
        case_rev_l2_scopes,
        case_rev_l3_unfinished_widget,
        case_rev_l4_tag_on_its_own_line,
        case_rev_l5_constant_in_two_categories,
        case_rev_l6_unfinished_string_in_a_list,
        case_rev_l7_key_edited_in_a_broken_file,
        case_rev_n2_services_in_templates,
    ];
    run_no_fail_fast(cases, |case| {
        w.reset(&mut session);
        case(&mut session, &mut w);
        w.reset(&mut session);
    });
}

/// H1: the registrations of `static/tests` (mocks, `force: true`) do not lead the way from ordinary code
fn case_rev_h1_tests_come_last(session: &mut SessionInfo, w: &mut RevWorld) {
    let mut r = Report::default();
    let real = site(&w.reg, "add(\"|rev_mocked|\"");
    let mock_a = site(&w.mocks_a, "add(\"|rev_mocked|\"");
    let mock_b = site(&w.mocks_b, "add(\"|rev_mocked|\"");
    let (u, t) = (&w.uses, &w.tests_use);
    r.check("definition from code outside the tests: the real registration only", || {
        expect_defs(session, u, cursor(u, "useService(\"|rev_mocked|\")"), std::slice::from_ref(&real));
    });
    r.check("a key that only tests register, from code outside the tests: those", || {
        let found = sorted(defs(session, u, cursor(u, "useService(\"|rev_test_only|\")")));
        let expected = sorted(vec![site(&w.mocks_a, "add(\"|rev_test_only|\""), site(&w.mocks_b, "add(\"|rev_test_only|\"")]);
        assert_eq!(found, expected);
    });
    r.check("definition from a file in static/tests: the real one first, the mocks after it", || {
        let found = defs(session, t, cursor(t, "useService(\"|rev_mocked|\")"));
        assert_eq!(found.first(), Some(&real), "targets {found:?}");
        assert_eq!(sorted(found[1.min(found.len())..].to_vec()), sorted(vec![mock_a.clone(), mock_b.clone()]), "the mocks after the real one");
    });
    r.check("hover from code outside the tests: the real one, no mock", || {
        let text = hover_at(session, u, cursor(u, "useService(\"|rev_mocked|\")")).expect("hover");
        assert!(text.contains("rev_reg.js"), "hover {text:?}");
        assert!(!text.contains("rev_mocks_a.js") && !text.contains("rev_mocks_b.js"), "hover lists the mocks: {text:?}");
    });
    r.check("hover of a key that only tests register: the tests", || {
        let text = hover_at(session, u, cursor(u, "useService(\"|rev_test_only|\")")).expect("hover");
        assert!(text.contains("rev_mocks_a.js") && text.contains("rev_mocks_b.js"), "hover {text:?}");
    });
    r.check("hover from a file in static/tests: the real one before the mocks", || {
        let text = hover_at(session, t, cursor(t, "useService(\"|rev_mocked|\")")).expect("hover");
        let (at_real, at_a, at_b) = (text.find("rev_reg.js"), text.find("rev_mocks_a.js"), text.find("rev_mocks_b.js"));
        assert!(at_real.is_some() && at_a.is_some() && at_b.is_some(), "hover {text:?}");
        assert!(at_real < at_a && at_real < at_b, "hover {text:?}");
    });
    r.check("references list all of them (as before)", || {
        let expected = vec![real.clone(), mock_a.clone(), mock_b.clone(), site(u, "useService(\"|rev_mocked|\")"), site(t, "useService(\"|rev_mocked|\")")];
        expect_refs(session, u, cursor(u, "useService(\"|rev_mocked|\")"), &expected);
    });
    r.check("a real key of Odoo that its tests mock many times: exactly one target in web", || {
        let expected = web_site(&["webclient/actions/action_service.js", "webclient/actions/action_plugin.js"], "add(\"action\"");
        expect_defs(session, u, cursor(u, "useService(\"|action|\")"), &[expected]);
    });
    r.finish("H1: the mocks of the tests");
}

/// M1: `static dependencies` of a class that is no service consumer names something else (editor plugins)
fn case_rev_m1_dependencies_of_plugins(session: &mut SessionInfo, w: &mut RevWorld) {
    let mut r = Report::default();
    let doc = &mut w.scratch;
    r.check("static dependencies of an editor plugin, second string: no service name", || {
        let (items, _) = complete(session, doc, &rev_scratch("}\nexport class RevPlugin {\n    static dependencies = [\"history\", \"|\"];"));
        assert_not_offered(&items, &["orm", "rev_svc", "action", "ui"]);
    });
    r.check("static dependencies of an editor plugin, only string: no service name", || {
        let (items, _) = complete(session, doc, &rev_scratch("}\nexport class RevPlugin {\n    static dependencies = [\"|\"];"));
        assert_not_offered(&items, &["orm", "rev_svc", "action", "ui"]);
    });
    r.check("dependencies of a service object: service names (as before)", || {
        let (items, _) = complete(session, doc, &rev_scratch("}\nexport const revService = {\n    dependencies: [\"history\", \"|\"],\n    start() {},\n};"));
        assert_offers(&items, &["orm", "rev_svc"]);
    });
    r.check("static services of a component: service names (as before)", || {
        let (items, _) = complete(session, doc, &rev_scratch("}\nexport class RevComponent {\n    static services = [\"|\"];"));
        assert_offers(&items, &["orm", "rev_svc"]);
    });
    r.finish("M1: dependencies of editor plugins");
}

/// M2: `this.services.x` keeps the answer of TypeScript; a property of a class that is called `services` is no service list
fn case_rev_m2_this_services(session: &mut SessionInfo, w: &mut RevWorld) {
    let mut r = Report::default();
    let doc = &mut w.scratch;
    r.check("a class's own services property: no answer of the service ui", || {
        doc.set_text(session, &rev_scratch("}\nclass Own {\n    constructor() {\n        this.services = { orm: 1, ui: 2 };\n        this.services.ui;\n    }"));
        let at = cursor(doc, "this.services.|ui|;");
        let found = defs(session, doc, at);
        assert!(found.iter().all(|(path, _)| *path == doc.path), "definition leaves the file: {found:?}");
        if let Some(text) = hover_at(session, doc, at) {
            assert!(!text.contains("ui_service") && !text.contains("services"), "hover of the service: {text:?}");
        }
        let places = refs(session, doc, at);
        assert!(places.iter().all(|(path, _)| *path == doc.path), "{} references, outside the file: {:?}", places.len(), places.iter().find(|(p, _)| *p != doc.path));
    });
    if w.major >= 20 && w.typescript {
        let interaction = "/** @odoo-module **/\nimport { Interaction } from \"@web/public/interaction\";\n\nexport class RevInteraction extends Interaction {\n    start() {\n        this.services.notification;\n        this.services[\"public.interactions\"];\n    }\n}\n";
        r.check("Odoo 20, this.services.notification: the type of TypeScript, and the facts of the key", || {
            doc.set_text(session, interaction);
            let text = hover_at(session, doc, cursor(doc, "this.services.|notification|;")).expect("hover");
            for word in ["NotificationPlugin", "services", "web"] {
                assert!(text.contains(word), "hover lacks {word:?}: {text:?}");
            }
        });
        r.check("Odoo 20, this.services[\"public.interactions\"]: the type of TypeScript, and the facts of the key", || {
            doc.set_text(session, interaction);
            let text = hover_at(session, doc, cursor(doc, "this.services[\"|public.interactions|\"]")).expect("hover");
            for word in ["InteractionService", "services", "web"] {
                assert!(text.contains(word), "hover lacks {word:?}: {text:?}");
            }
        });
    }
    r.finish("M2: this.services");
}

/// L1: the view type of a field is that of the element it stands in (a list of a one2many), not the root view
fn case_rev_l1_extension_of_a_subview(session: &mut SessionInfo, w: &mut RevWorld) {
    let mut r = Report::default();
    let v = &w.views;
    let list_key = site(&w.reg, "add(\"|list.rev_w|\"");
    let plain_key = site(&w.reg, "add(\"|rev_w|\"");
    let sub_field = "string=\"ext-sub-after\" widget=\"|rev_w|\"";
    let sub_attribute = "<attribute name=\"widget\">|rev_w|</attribute>";
    r.check("the root view: the plain key (as before)", || expect_defs(session, v, cursor(v, "string=\"root-w\" widget=\"|rev_w|\""), std::slice::from_ref(&plain_key)));
    r.check("a field added into the list of a one2many: list.<key>", || expect_defs(session, v, cursor(v, sub_field), std::slice::from_ref(&list_key)));
    r.check("<attribute name=\"widget\"> of a field in that list: list.<key>", || expect_defs(session, v, cursor(v, sub_attribute), std::slice::from_ref(&list_key)));
    r.check("the hover states list.rev_w", || expect_hover_words(session, v, cursor(v, sub_field), &["list.rev_w"]));
    r.check("references of list.rev_w hold both places", || {
        let found = refs(session, &w.reg, cursor(&w.reg, "add(\"|list.rev_w|\""));
        let wanted = [site(v, sub_field), site(v, sub_attribute)];
        let missing: Vec<&(String, Range)> = wanted.iter().filter(|s| !found.contains(s)).collect();
        assert!(missing.is_empty(), "missing {missing:?} of {} references", found.len());
    });
    r.check("references of the plain rev_w hold the root field and neither place", || {
        let found = refs(session, &w.reg, cursor(&w.reg, "add(\"|rev_w|\""));
        assert!(found.contains(&site(v, "string=\"root-w\" widget=\"|rev_w|\"")), "the root field is missing: {found:?}");
        assert!(!found.contains(&site(v, sub_field)) && !found.contains(&site(v, sub_attribute)), "the list places are in the references of the plain key");
    });
    r.finish("L1: extension of a subview");
}

/// L2: names are scoped by block, and completion follows the scopes
fn case_rev_l2_scopes(session: &mut SessionInfo, w: &mut RevWorld) {
    let mut r = Report::default();
    let doc = &mut w.scratch;
    r.check("a block constant that hides the registry: nothing at its keys", || {
        doc.set_text(session, &rev_scratch("}\nconst fieldRegistry = registry.category(\"fields\");\n{\n    const fieldRegistry = new Map();\n    fieldRegistry.get(\"rev_field\");\n}\nexport function other() {"));
        expect_nothing(session, doc, cursor(doc, "get(\"|rev_field|\")"));
    });
    r.check("a for-of variable that hides the registry: nothing at its keys", || {
        doc.set_text(session, &rev_scratch("}\nconst revRegistry = registry.category(\"fields\");\nfor (const revRegistry of [new Map()]) {\n    revRegistry.get(\"rev_field\");\n}\nexport function other() {"));
        expect_nothing(session, doc, cursor(doc, "get(\"|rev_field|\")"));
    });
    r.check("a parameter that hides the registry: no key offered", || {
        let (items, _) = complete(session, doc, &rev_scratch("}\nconst fieldRegistry = registry.category(\"fields\");\nfunction g(fieldRegistry) {\n    fieldRegistry.get(\"|\");\n}\nexport function other() {"));
        assert_not_offered(&items, &["rev_field", "rev_w", "char"]);
    });
    r.check("a local registry that hides the import: no category offered", || {
        let (items, _) = complete(session, doc, &rev_scratch("    const registry = new Registry();\n    registry.category(\"|\");"));
        assert_not_offered(&items, &["fields", "services", "actions"]);
    });
    r.finish("L2: scopes");
}

fn xml_scratch(form_body: &str) -> String {
    REV_SCRATCH_XML.replacen("                <field name=\"name\"/>\n            </form>\n        </field>\n    </record>\n</odoo>\n", form_body, 1)
}

/// L3: a `widget="` that is not closed yet
fn case_rev_l3_unfinished_widget(session: &mut SessionInfo, w: &mut RevWorld) {
    let mut r = Report::default();
    let doc = &mut w.scratch_xml;
    let tail = "\n            </form>\n        </field>\n    </record>\n</odoo>\n";
    r.check("widget=\" without the closing quote: the keys of a form", || {
        let (items, _) = complete(session, doc, &xml_scratch(&format!("                <field name=\"name\" widget=\"|{tail}")));
        assert_offers(&items, &["rev_field", "rev_w"]);
    });
    r.check("widget=\"rev_ without the closing quote: the typed part is replaced", || {
        let (items, at) = complete(session, doc, &xml_scratch(&format!("                <field name=\"name\" widget=\"rev_|{tail}")));
        assert_offers(&items, &["rev_field", "rev_w"]);
        assert_eq!(edit_of(&items, "rev_field"), &(on_line(at, at.character - 4, at.character), "rev_field".to_string()));
    });
    r.finish("L3: an unfinished widget");
}

/// L4: a tag whose text stands on a line of its own
fn case_rev_l4_tag_on_its_own_line(session: &mut SessionInfo, w: &mut RevWorld) {
    let mut r = Report::default();
    let t = &mut w.tag;
    let key = site(&w.reg, "add(\"|rev_action|\"");
    let name = "|rev_action|\n        </field>";
    r.check("definition", || expect_defs(session, t, cursor(t, name), std::slice::from_ref(&key)));
    r.check("hover", || expect_hover_words(session, t, cursor(t, name), &["rev_action", "actions"]));
    r.check("references hold the place (as before)", || {
        let found = refs(session, &w.reg, cursor(&w.reg, "add(\"|rev_action|\""));
        assert!(found.contains(&site(t, name)), "references {found:?}");
    });
    r.check("completion of a typed part", || {
        let (items, _) = complete(session, t, &REV_TAG_XML.replacen("            rev_action\n", "            rev_a|\n", 1));
        assert_offers(&items, &["rev_action"]);
    });
    r.finish("L4: a tag on its own line");
}

/// L5: a constant that names a key in two categories
fn case_rev_l5_constant_in_two_categories(session: &mut SessionInfo, w: &mut RevWorld) {
    let mut r = Report::default();
    let (g, u) = (&w.reg, &w.uses);
    let literal = "REV_DUAL = \"|rev_dual|\"";
    let service_use = site(u, "useService(\"|rev_dual|\")");
    let field_use = site(u, "category(\"fields\").get(\"|rev_dual|\")");
    r.check("references of the string: the places of both categories, or none of them", || {
        let found = refs(session, g, cursor(g, literal));
        let (has_service, has_field) = (found.contains(&service_use), found.contains(&field_use));
        assert_eq!(has_service, has_field, "the service use is {has_service}, the field use is {has_field}: {} references", found.len());
    });
    r.check("hover of the string: both categories, or nothing", || {
        if let Some(text) = hover_at(session, g, cursor(g, literal)) {
            assert!(text.contains("services") && text.contains("fields"), "hover {text:?}");
        }
    });
    r.finish("L5: a constant in two categories");
}

/// L6: accepting an item of an unfinished string in a list leaves a valid list
fn case_rev_l6_unfinished_string_in_a_list(session: &mut SessionInfo, w: &mut RevWorld) {
    let mut r = Report::default();
    let doc = &mut w.scratch;
    r.check("[\"orm\", \"|, \"ui\"]: the edit leaves [\"orm\", \"hotkey\", \"ui\"]", || {
        let marked = rev_scratch("    const svc = {\n        dependencies: [\"orm\", \"|, \"ui\"],\n        start() {},\n    };");
        let (items, _) = complete(session, doc, &marked);
        let (range, new_text) = edit_of(&items, "hotkey").clone();
        let text = apply_edit(doc.text(), range, &new_text);
        assert!(text.contains("dependencies: [\"orm\", \"hotkey\", \"ui\"],"), "the text after the edit: {text:?}");
    });
    r.check("[\"orm\", \"|\"]: the edit leaves a closed string (as before)", || {
        let marked = rev_scratch("    const svc = {\n        dependencies: [\"orm\", \"|\"],\n        start() {},\n    };");
        let (items, _) = complete(session, doc, &marked);
        let (range, new_text) = edit_of(&items, "hotkey").clone();
        let text = apply_edit(doc.text(), range, &new_text);
        assert!(text.contains("dependencies: [\"orm\", \"hotkey\"],"), "the text after the edit: {text:?}");
    });
    r.finish("L6: an unfinished string in a list");
}

/// L7: a key edited while its file does not parse
fn case_rev_l7_key_edited_in_a_broken_file(session: &mut SessionInfo, w: &mut RevWorld) {
    let mut r = Report::default();
    let broken = format!("{REV_LIFE_JS}foo(\n");
    let shortened = broken.replacen("\"rev_life_a\"", "\"rev_life_\"", 1);
    r.check("the key typed again in a broken file: definition", || {
        w.life.set_text(session, &broken);
        w.life.set_text(session, &shortened);
        w.life.set_text(session, &broken);
        let found = defs(session, &w.life_use, cursor(&w.life_use, "useService(\"|rev_life_a|\")"));
        assert_eq!(found, vec![site(&w.life, "add(\"|rev_life_a|\"")]);
    });
    r.check("the key typed again in a broken file: completion", || {
        w.life.set_text(session, &broken);
        w.life.set_text(session, &shortened);
        w.life.set_text(session, &broken);
        let (items, _) = complete(session, &mut w.life_use, &REV_LIFE_USE_JS.replacen("useService(\"rev_life_a\")", "useService(\"|\")", 1));
        assert_offers(&items, &["rev_life_a"]);
        w.life_use.reset(session);
    });
    r.check("the key is gone from the file once it parses without it", || {
        w.life_use.reset(session);
        w.life.set_text(session, &shortened.replace("foo(\n", ""));
        let found = defs(session, &w.life_use, cursor(&w.life_use, "useService(\"|rev_life_a|\")"));
        assert!(found.is_empty(), "{found:?}");
    });
    r.finish("L7: a key edited in a broken file");
}

/// N2: `env.services.x` in an OWL template is a use of the service
fn case_rev_n2_services_in_templates(session: &mut SessionInfo, w: &mut RevWorld) {
    let mut r = Report::default();
    r.check("references of a service hold its use in a template", || {
        let found = refs(session, &w.reg, cursor(&w.reg, "add(\"|rev_svc|\""));
        let used = site(&w.tpl, "env.services.|rev_svc|\"");
        assert!(found.contains(&used), "references {found:?}");
    });
    r.finish("N2: services in templates");
}
