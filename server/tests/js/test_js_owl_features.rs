//! Intergration tests of LSP features for JavaScript files and the OWL templates that back them.
//!
//! Most features require tsserver, so the suite is gated on a `TSSERVER` environment
//! variable holding the command that starts one:
//! 
//! `TSSERVER=tsserver cargo test --test js test_js_owl_features`
//! 
//! Without it the test skips instead of failing, so `cargo test`
//! stays green on a machine with no TypeScript installed. `COMMUNITY_PATH` is required too.

use lsp_types::CompletionItemKind;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::threads::SessionInfo;

use crate::common;
use crate::common::run_no_fail_fast;
use crate::js_owl_helpers::fixture::*;
use crate::js_owl_helpers::requests::*;
use crate::js_owl_helpers::asserts::*;

/// The command to start tsserver with, or `None` when the suite should be skipped.
fn tsserver_command() -> Option<String> {
    match std::env::var("TSSERVER") {
        Ok(command) if !command.trim().is_empty() => Some(command),
        _ => None,
    }
}

#[test]
/// Test suite with a single server setup.
/// Requires env var `TSSERVER`, otherwise skipped.
fn test_js_owl_features() {
    let Some(tsserver_command) = tsserver_command() else {
        eprintln!("skipping test_js_owl_features: set TSSERVER to the tsserver command to run it");
        return;
    };

    let (mut odoo, mut config) = common::setup_server(true);
    config.set_str(ConfigKey::TsServerCommand, tsserver_command.clone());
    let (mut session, _tsserver_events) = common::create_init_session_with_tsserver(&mut odoo, config);

    // Check that tsserver started successfully
    assert!(
        session.sync_odoo.tsserver_bridge.is_some(),
        "tsserver did not start with TSSERVER={tsserver_command:?}"
    );
    eprintln!("COMMUNITY_PATH={:?}", std::env::var("COMMUNITY_PATH").expect("setup_server checked it already"));
    eprintln!("Odoo version={}", session.sync_odoo.version);

    let fixtures = Fixtures::init(&mut session);

    run_no_fail_fast(
        [
            // Hover
            test_hover_in_js,
            test_hover_in_template,
            test_hover_in_subclass_template,
            test_bare_names_in_owl2_template,
            test_owl_is_typed,
            test_owl2_props_typed_from_static_props,
            test_owl2_optional_prop,
            test_owl2_any_prop,
            test_owl2_props_not_a_literal,
            test_owl2_props_in_template,
            test_owl2_props_with_a_ts_check_file,

            // Definition
            test_definition_in_js,
            test_definition_in_template,
            test_definition_in_subclass_template,
            test_definition_for_template,
            test_definition_for_template_jump_to_component,
            test_definition_in_js_without_component,

            // Completion
            test_completion_in_js,
            test_completion_in_template,
            test_completion_resolve,
            test_completion_entries_label_details,

            // References
            test_references_from_declaration,
            test_references_with_unopened_files,
            test_references_from_usage,
            test_references_to_template,

            // Import resolution
            test_glob_module_paths,
            test_lib_module_paths,
            test_odoo_scoped_module_paths,

            // Import completions
            test_import_statement_completion,
            test_auto_import,
            test_auto_import_out_of_scope,
            test_auto_import_unregistered_module,
        ],
        |test_case| test_case(&mut session, &fixtures)
    );
}

/// The `Greeting` fixture declares its props with `useProps` of Owl 3 (Odoo 20), which Owl 2 (17-19) does not have:
/// there its props are `any`. The props of Owl 2 are checked by the `test_owl2_*` cases, on `TallyCard`.
fn owl3(session: &SessionInfo) -> bool {
    session.sync_odoo.version.major >= 20
}

/// Hover in the component's own `.js`: a class field, a member assigned in `setup()` (which only
/// resolves because we hand tsserver `.js`, not `.ts`), a prop, and a helper imported from `web`.
fn test_hover_in_js(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js, .. } = fixtures;
    assert_hover(session, js, "|separator = \", \"", "separator: string");
    assert_hover(session, js, "this.|punctuation.repeat", "punctuation: string");
    if owl3(session) {
        assert_hover(session, js, "capitalize(this.props.|name)", "name: string");
    }
    // its parameter is `s` up to Odoo 18, `str` since 19
    let param = if session.sync_odoo.version.major >= 19 { "str" } else { "s" };
    assert_hover(session, js, "return |capitalize(", &format!("capitalize({param}: string): string"));
}

/// Hover in the template, where every expression is typed through the component's virtual doc.
fn test_hover_in_template(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { xml, .. } = fixtures;
    if owl3(session) {
        assert_hover(session, xml, "t-out=\"this.props.|name\"", "name: string");
    }
    assert_hover(session, xml, "t-out=\"this.|title\"", "title: string");
    assert_hover(session, xml, "t-out=\"this.|separator\"", "separator: string");
    assert_hover(session, xml, "t-out=\"this.|punctuation\"", "punctuation: string");
    assert_hover(session, xml, "this.|shout(", "shout(count: any): string");
    if owl3(session) {
        assert_hover(session, xml, "this.shout(this.props.|exclamations)", "exclamations: number");
    }
    assert_hover(session, xml, "t-out=\"th|is.title\"", "this: Greeting");
}

/// Hover in a subclass' template, on members inherited from a base component in another file.
fn test_hover_in_subclass_template(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { sub_xml, .. } = fixtures;
    assert_hover(session, sub_xml, "t-out=\"this.|title\"", "title: string");
    assert_hover(session, sub_xml, "t-out=\"this.|punctuation\"", "punctuation: string");
    if owl3(session) {
        assert_hover(session, sub_xml, "t-out=\"this.props.|name\"", "name: string");
    }
    assert_hover(session, sub_xml, "this.|shout(", "shout(count: any): string");
    assert_hover(session, sub_xml, "this.shout(this.|volume)", "volume: number");
    assert_hover(session, sub_xml, "t-out=\"th|is.title\"", "this: LoudGreeting");
}

/// Owl 2 (Odoo 17–19): a template names the component's members bare (`state.count`), which the virtual doc reads as
/// `this.state.count`; template locals and arrow function parameters stay what they are. Owl 3 (Odoo 20) writes
/// `this.` itself: a bare name is no member there.
fn test_bare_names_in_owl2_template(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { tally_js, tally_xml, .. } = fixtures;
    if session.sync_odoo.version.major >= 20 {
        let found = definitions(session, tally_xml, "t-esc=\"sta|te.count\"");
        assert!(found.is_empty(), "Owl 3: a bare name is no member, got {found:?}");
        return;
    }
    assert_hover(session, tally_xml, "t-esc=\"state.|count\"", "count: number");
    assert_definition(session, tally_xml, "t-esc=\"sta|te.count\"", tally_js, "this.|state = {");
    assert_definition(session, tally_xml, "() => incr|ement(1)", tally_js, "|increment(step) {");
    assert_completions(session, tally_xml, "t-esc=\"state.|count\"", &[("count", CompletionItemKind::PROPERTY)]);
    // A `t-foreach` collection named bare, and the local it binds.
    assert_hover(session, tally_xml, "t-esc=\"record.|name\"", "name: string");
    assert_definition(session, tally_xml, "t-esc=\"rec|ord.name\"", tally_xml, "t-as=\"|record\"");
    // `this.` written out still works.
    assert_hover(session, tally_xml, "t-out=\"this.state.|count\"", "count: number");
}

/// `@odoo/owl` is typed on every Odoo version: by Odoo for Owl 3 (20), by the types of Owl 2 the server maps (17-19).
fn test_owl_is_typed(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js, .. } = fixtures;
    assert_hover(session, js, "export class Greeting extends Comp|onent", "class Component");
}

/// Owl 2 (17-19): `this.props` has the type `static props` describes; a prop's definition is its
/// key there. Owl 3 (20) is unchanged: no props doc, its props are typed by `useProps`.
fn test_owl2_props_typed_from_static_props(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { tally_card_js, .. } = fixtures;
    let has_props_doc = session.sync_odoo.tsserver_bridge.as_ref().is_some_and(|bridge| bridge.has_props_doc(&tally_card_js.path));
    if session.sync_odoo.version.major >= 20 {
        assert!(!has_props_doc, "Owl 3: no props doc");
        let hover = hover(session, tally_card_js, "this.props.|title.toUpperCase()");
        assert!(!hover.contains("title: string"), "Owl 3: `static props` types nothing, got {hover:?}");
        return;
    }
    assert!(has_props_doc, "Owl 2: the open component file has a props doc");
    assert_hover(session, tally_card_js, "this.props.|title.toUpperCase()", "title: string");
    assert_hover(session, tally_card_js, "this.props.|onPick(", "onPick: (...args: any[]) => any");
    assert_definition(session, tally_card_js, "this.props.|title.toUpperCase()", tally_card_js, "|title: String,");
    assert_completions(session, tally_card_js, "this.props.|title.toUpperCase()", &[
        ("title", CompletionItemKind::PROPERTY),
        ("total", CompletionItemKind::PROPERTY),
        ("onPick", CompletionItemKind::PROPERTY),
    ]);
    // `this.props` itself is declared by the props doc, which never reaches the client.
    let found = definitions(session, tally_card_js, "this.|props.onPick(");
    assert!(found.iter().all(|(path, _)| !path.contains("__ols_")), "an internal path leaked: {found:?}");
}

/// Owl 2: a prop with `optional` is optional.
fn test_owl2_optional_prop(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { tally_card_js, .. } = fixtures;
    if session.sync_odoo.version.major >= 20 {
        return;
    }
    assert_hover(session, tally_card_js, "this.props.onPick(this.props.|total)", "total?: number");
    assert_definition(session, tally_card_js, "this.props.onPick(this.props.|total)", tally_card_js, "|total: { type: Number");
}

/// Owl 2: with `"*": true` the described props keep their type, any other name is `any`.
fn test_owl2_any_prop(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { tally_card_js, .. } = fixtures;
    if session.sync_odoo.version.major >= 20 {
        return;
    }
    assert_hover(session, tally_card_js, "this.props.|size * ", "size: number");
    assert_hover(session, tally_card_js, "this.props.|width;", "any");
    let found = definitions(session, tally_card_js, "this.props.|width;");
    assert!(found.iter().all(|(path, _)| !path.contains("__ols_")), "an internal path leaked: {found:?}");
}

/// `static props` that is no object literal (an array of names, a variable) types nothing.
fn test_owl2_props_not_a_literal(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { tally_card_js, .. } = fixtures;
    for snippet in ["caption() {\n        return this.props.|label;", "legend() {\n        return this.props.|label;"] {
        let hover = hover(session, tally_card_js, snippet);
        assert!(!hover.contains("label: string"), "hover at {snippet:?} is {hover:?}, expected no type from `static props`");
    }
}

/// Owl 2: a template sees the props of its component, whether the component's file is open
/// (TallyCard) or not (TallyBadge).
fn test_owl2_props_in_template(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { tally_card_xml, .. } = fixtures;
    if session.sync_odoo.version.major >= 20 {
        return;
    }
    assert_hover(session, tally_card_xml, "t-esc=\"props.|title\"", "title: string");
    assert_hover(session, tally_card_xml, "t-esc=\"props.|count\"", "count: number");
}

/// Definition in the `.js`: imports resolved through the `@web/*` alias map
/// Owl 2: while a `// @ts-check` file is open, no props are typed: it would report what it extends.
fn test_owl2_props_with_a_ts_check_file(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { tally_card_js, .. } = fixtures;
    let checked = std::path::Path::new(&tally_card_js.path).with_file_name("ts_checked.js").to_str().unwrap().to_string();
    let uri = odoo_ls_server::core::file_mgr::FileMgr::pathname2uri(&checked);
    odoo_ls_server::core::odoo::Odoo::handle_did_open(session, lsp_types::DidOpenTextDocumentParams {
        text_document: lsp_types::TextDocumentItem { uri: uri.clone(), language_id: "javascript".to_string(), version: 1, text: "// @ts-check\nexport const x = 1;\n".to_string() },
    });
    let hover_checked = hover(session, tally_card_js, "this.props.|title.toUpperCase()");
    odoo_ls_server::core::odoo::Odoo::handle_did_close(session, lsp_types::DidCloseTextDocumentParams {
        text_document: lsp_types::TextDocumentIdentifier { uri },
    });
    assert!(!hover_checked.contains("title: string"), "not while it is open: {hover_checked:?}");
    if session.sync_odoo.version.major < 20 {
        assert_hover(session, tally_card_js, "this.props.|title.toUpperCase()", "title: string");
    }
}

fn test_definition_in_js(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js, .. } = fixtures;
    assert_definition_in(session, js, "import { |capitalize }", "web/static/src/core/utils/strings.js");
    assert_definition_in(session, js, "|clamp(count, 1, 5)", "web/static/src/core/utils/numbers.js");
}

/// Definition from a template expression back into the component `.js`.
fn test_definition_in_template(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js, xml, .. } = fixtures;
    assert_definition(session, xml, "t-out=\"this.|title\"", js, "get |title()");
    assert_definition(session, xml, "t-out=\"this.|separator\"", js, "|separator = \", \"");
    assert_definition(session, xml, "t-out=\"this.|punctuation\"", js, "this.|punctuation = \"!\"");
    assert_definition(session, xml, "this.|shout(", js, "|shout(count)");
    assert_definition(session, xml, "() => this.|onClick()", js, "|onClick() {");
    // A bare `this` is asked as a *type* definition: `@this` types it but declares nothing.
    assert_definition(session, xml, "t-out=\"th|is.title\"", js, "export class |Greeting");
}

/// Definition from a subclass' template: inherited members land in the base component's file,
/// the subclass' own in its own.
fn test_definition_in_subclass_template(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js, sub_js, sub_xml, .. } = fixtures;
    assert_definition(session, sub_xml, "t-out=\"this.|title\"", js, "get |title()");
    assert_definition(session, sub_xml, "t-out=\"this.|punctuation\"", js, "this.|punctuation = \"!\"");
    assert_definition(session, sub_xml, "this.|shout(", js, "|shout(count)");
    assert_definition(session, sub_xml, "this.shout(this.|volume)", sub_js, "|volume = 3");
    assert_definition(session, sub_xml, "t-out=\"th|is.title\"", sub_js, "export class |LoudGreeting");
}

/// `static template` → `<t t-name>` jump
/// t-call / t-inherit → `<t t-name>` jump
fn test_definition_for_template(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js, xml, ext_xml, .. } = fixtures;
    let target_snippet = "|<t t-name=\"module_owl.Greeting\">";
    assert_definition(session, js, "static template = \"|module_owl.Greeting\"", xml, target_snippet);
    assert_definition(session, ext_xml, "t-call=\"|module_owl.Greeting\"", xml, target_snippet);
    assert_definition(session, ext_xml, "t-inherit=\"|module_owl.Greeting\"", xml, target_snippet);
}

/// Non-LSP behavior: asking for definition of a template at its definition site
/// leads to the matching component
fn test_definition_for_template_jump_to_component(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js, xml, sub_js, sub_xml, .. } = fixtures;
    assert_definition(session, sub_xml, "<t t-name=\"|module_owl.LoudGreeting\">", sub_js, "export class |LoudGreeting extends Greeting");
    // Greeting and ShoutyGreeting both declare this template: the jump takes the base class.
    assert_definition(session, xml, "<t t-name=\"|module_owl.Greeting\">", js, "export class |Greeting extends Component");
}

/// Definition should work in JS files that have no Component definitions
fn test_definition_in_js_without_component(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js_utils, report_js, .. } = fixtures;
    // definition location in same file
    assert_definition(session,
        js_utils, "if (answer < |half_answer)",
        js_utils, "const |half_answer = 21" );
    // definition location in imported file
    assert_definition(session,
        js_utils, "answer === final|_answer()",
        report_js, "export function |final_answer()" );
}

/// Completion after `this.` and `this.props.` in the component's own `.js`.
fn test_completion_in_js(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js, .. } = fixtures;
    assert_completions(session, js, "this.|punctuation.repeat", &[
        ("separator", CompletionItemKind::PROPERTY),
        ("punctuation", CompletionItemKind::PROPERTY),
        ("title", CompletionItemKind::PROPERTY),
        ("shout", CompletionItemKind::METHOD),
        ("onClick", CompletionItemKind::METHOD),
    ]);
    if owl3(session) {
        assert_completions(session, js, "capitalize(this.props.|name)", &[
            ("name", CompletionItemKind::PROPERTY),
            ("exclamations", CompletionItemKind::PROPERTY),
        ]);
    }
}

/// Completion inside template expressions, including the members a subclass inherits
fn test_completion_in_template(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { xml, sub_xml, .. } = fixtures;
    assert_completions(session, xml, "t-out=\"this.|title\"", &[
        ("separator", CompletionItemKind::PROPERTY),
        ("punctuation", CompletionItemKind::PROPERTY),
        ("title", CompletionItemKind::PROPERTY),
        ("shout", CompletionItemKind::METHOD),
    ]);
    if owl3(session) {
        assert_completions(session, xml, "t-out=\"this.props.|name\"", &[
            ("name", CompletionItemKind::PROPERTY),
            ("exclamations", CompletionItemKind::PROPERTY),
        ]);
    }
    assert_completions(session, sub_xml, "t-out=\"this.|title\"", &[
        ("volume", CompletionItemKind::PROPERTY),
        ("punctuation", CompletionItemKind::PROPERTY),
        ("title", CompletionItemKind::PROPERTY),
        ("shout", CompletionItemKind::METHOD),
    ]);
    assert_completions(session, xml, "this.shout(|this.props.exclamations)", &[
        ("Math", CompletionItemKind::VARIABLE)]
    );
    assert_no_completions(session, xml, "this.shout(|this.props.exclamations)", &[
        // virtual doc artifacts
        "__ols_m0",  // fake function for expression evaluation inside it 
        "Greeting", // the class imported for typing `this`
        "arguments" // we see this binding because we evaluate template expression inside fake functions
    ]);
}

/// Assert the signature and docs of a completion, which reach the client only through a
/// `completionItem/resolve` round trip
fn test_completion_resolve(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js, xml, .. } = fixtures;
    let shout = resolved_completion(session, js, "this.|punctuation.repeat", "shout");
    assert_detail(&shout, "shout(count: any): string");
    assert!(shout.documentation.is_some(), "resolve should carry shout's JSDoc, got none");

    let shout = resolved_completion(session, xml, "t-out=\"this.|title\"", "shout");
    assert_detail(&shout, "shout(count: any): string");
    assert!(shout.documentation.is_some(), "resolve should carry shout's JSDoc, got none");
    // Its edits would be in virtual-doc coordinates, which would corrupt the XML if applied.
    assert!(shout.additional_text_edits.is_none(), "a template completion must carry no edits");
}

fn test_completion_entries_label_details(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js_utils, .. } = fixtures;
    assert_completions_label_details(session, js_utils, "const service = useS|", &[
        ("useSpeaker", "@module_dep/core/hooks"),
        ("useSpeakerVolume", "@module_dep/core/hooks"),
    ]);
}

/// Find-references from a member's declaration
fn test_references_from_declaration(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js, xml, sub_xml, .. } = fixtures;
    assert_references(session, js, "this.|punctuation = \"!\"", &[
        (js, "this.|punctuation = \"!\""), // declaration site is a reference too
        (js, "this.|punctuation.repeat"),
        (js, "this.|punctuation = \"?\""),
        (xml, "t-out=\"this.|punctuation\""),
        (sub_xml, "t-out=\"this.|punctuation\""),
    ]);
}

/// Find-references from a member's declarations.
/// Some of the references are in files that the test never opens (nor are
/// imported by the opened files), so they are not part of tsserver's project
/// until the import graph stages them.
fn test_references_with_unopened_files(session: &mut SessionInfo, fixtures:
&Fixtures) {
    let Fixtures { js, xml, sub_xml, quiet_js, report_js, .. } = fixtures;
    assert_references(session, js, "|shout(count) {", &[
        (js, "|shout(count) {"), // declaration site is a reference too
        (xml, "this.|shout("),
        (sub_xml, "this.|shout("),
        // unopened files
        (quiet_js, "this.|shout(1)"),
        (report_js, "greeting.|shout(2)"),
    ]);
}

/// Find-references requested at usage sites (not at declaration)
fn test_references_from_usage(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js, xml, sub_js, sub_xml, quiet_js, report_js, .. } = fixtures;
    assert_references(session, js, "this.|punctuation.repeat", &[
        (js, "this.|punctuation = \"!\""), // declaration site
        (js, "this.|punctuation.repeat"),
        (js, "this.|punctuation = \"?\""),
        (xml, "t-out=\"this.|punctuation\""),
        (sub_xml, "t-out=\"this.|punctuation\""),
    ]);
    assert_references(session, xml, "t-out=\"this.|separator\"", &[
        (js, "|separator = \", \""), // declaration site
        (xml, "t-out=\"this.|separator\""),
        (sub_js, "this.|separator.repeat"),
        (report_js, "greeting.|separator"),
    ]);
    assert_references(session, sub_js, "this.|separator.repeat", &[
        (js, "|separator = \", \""),
        (xml, "t-out=\"this.|separator\""),
        (sub_js, "this.|separator.repeat"),
        (report_js, "greeting.|separator"),
    ]);
    assert_references(session, sub_xml, "this.|shout(", &[
        (js, "|shout(count)"), // declaration site
        (xml, "this.|shout("),
        (sub_xml, "this.|shout("),
        (quiet_js, "this.|shout(1)"),
        (report_js, "greeting.|shout(2)"),
    ]);
}

/// References to a template name.
/// The file carrying the two latter sites is never opened.
fn test_references_to_template(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js, xml, ext_xml, shouty_js, .. } = fixtures;
    let sites: &[(&FixtureFile, &str)] = &[
        (xml, "t-name=\"|module_owl.Greeting\""), // definition site
        (js, "static template = \"|module_owl.Greeting\""),
        (shouty_js, "static template = \"|module_owl.Greeting\""),
        (ext_xml, "t-call=\"|module_owl.Greeting\""),
        (ext_xml, "t-inherit=\"|module_owl.Greeting\""),
    ];
    assert_references(session, js, "static template = \"|module_owl.Greeting\"", sites);
    assert_references(session, xml, "t-name=\"|module_owl.Greeting\"", sites);
}

/// `static/tests` is importable under `@module/../tests/*` 
/// `static/src` is importable under `@module/*`
fn test_glob_module_paths(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js_utils, tests_js, helpers_js, .. } = fixtures;
    assert_import_resolves(session, tests_js, "@module_owl/../tests/helpers", helpers_js);
    assert_import_resolves(session, tests_js, "@module_owl/greeting/utils", js_utils);
}

/// `alias=` gives a `static/lib` file a name of its own
/// `ignore` takes that name away
fn test_lib_module_paths(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { lib_imports, aliased_js, mini_js, .. } = fixtures;
    assert_import_resolves(session, lib_imports, "@module_owl/../lib/mini/mini", mini_js);
    assert_import_resolves(session, lib_imports, "@fixture/aliased", aliased_js);
    assert_import_unresolved(session, lib_imports, "@fixture/opted_out");
}

/// `@odoo/owl` is named by the `.d.ts` that types it: Odoo's, else (Odoo 17) the types of Owl 2 the server maps
/// `@odoo/hoot-mock` is the `alias=` of a real `static/lib` file (Odoo 18 and later)
fn test_odoo_scoped_module_paths(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js, tests_js, .. } = fixtures;
    let community = std::path::PathBuf::from(std::env::var("COMMUNITY_PATH").expect("setup_server checked it already"));
    let owl_types = if community.join("addons/web/static/src/@types/owl.d.ts").is_file() {
        "web/static/src/@types/owl.d.ts"
    } else {
        "odoo-ls/typings/owl-2.8.3/owl.d.ts"
    };
    assert_import_resolves_in(session, js, "@odoo/owl", owl_types);
    // Hoot comes with Odoo 18
    if community.join("addons/web/static/lib/hoot/hoot-mock.js").is_file() {
        assert_import_resolves_in(session, tests_js, "@odoo/hoot-mock", "web/static/lib/hoot/hoot-mock.js");
    } else {
        assert_import_unresolved(session, tests_js, "@odoo/hoot-mock");
    }
}

/// In an unfinished import statement, the completion is the whole statement.
fn test_import_statement_completion(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { import_statements, .. } = fixtures;
    assert_import_completion(session, import_statements, "import { useSpea|", "useSpeaker",
        "import { useSpeaker } from \"@module_dep/core/hooks\";");
}

/// An export of `module_dep`, a declared dependency, is offered and written with its alias.
fn test_auto_import(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { js_utils, .. } = fixtures;
    let caret = "const service = useS|";
    assert_auto_import(session, js_utils, caret, "useSpeaker",
        "import { useSpeaker } from \"@module_dep/core/hooks\";");
    assert_auto_import(session, js_utils, caret, "useSpeakerVolume",
        "import { useSpeakerVolume } from \"@module_dep/core/hooks\";");
    // a `static/lib` file is named one file at a time, and only its header makes it importable
    assert_auto_import(session, js_utils, "const thing = mini_th|", "mini_thing",
        "import { mini_thing } from \"@module_owl/../lib/mini/mini\";");
    // a near target is written relative, which Odoo's transpiler resolves to the same module
    assert_auto_import(session, js_utils, "const sibling = Gree|", "Greeting",
        "import { Greeting } from \"./greeting\";");
}

/// Auto-import candidates stop at the editing module's dependency closure.
fn test_auto_import_out_of_scope(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { import_completions, .. } = fixtures;
    // Prevent false-negative: the specifier resolves, so its file is part of tsserver's program
    assert_import_resolves_in(session, import_completions, "@module_unrelated/tools",
        "module_unrelated/static/src/tools.js");
    // But we don't offer auto-import completions for its exports, as it is no part of the editing module's dependencies
    assert_no_completions(session, import_completions, "const helper = unrelatedH|", &["unrelatedHelper"]);
}

/// Odoo never registers a `static/lib` file with no header, so no name points at it.
/// We don't offer auto-import from a path Odoo's loader rejects.
fn test_auto_import_unregistered_module(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { import_completions, bundle_js, .. } = fixtures;
    // Prevent false-negative: the `@module_owl/*` glob still resolves the climbing name
    assert_import_resolves(session, import_completions, "@module_owl/../lib/bundle/bundle", bundle_js);
    // But we don't offer completion for an import odoo would not resolve at runtime
    assert_no_completions(session, import_completions, "const thing = bundle_th|", &["bundle_thing"]);
}
