//! Intergration tests of LSP features for JavaScript files and the OWL templates that back them.
//!
//! Most features require TypeScript 7, so the suite is gated on a `TYPESCRIPT_COMMAND` environment
//! variable holding the path of the `tsc` of TypeScript 7 (the server runs it as `tsc --lsp --stdio`):
//!
//! `TYPESCRIPT_COMMAND=/path/to/node_modules/.bin/tsc cargo test --test js test_js_owl_features`
//!
//! Without it the test skips instead of failing, so `cargo test`
//! stays green on a machine with no TypeScript installed. `COMMUNITY_PATH` is required too.

use lsp_types::CompletionItemKind;
use odoo_ls_server::threads::SessionInfo;

use crate::common;
use crate::common::run_no_fail_fast;
use crate::js_owl_helpers::fixture::*;
use crate::js_owl_helpers::requests::*;
use crate::js_owl_helpers::asserts::*;
use crate::js_owl_helpers::edit::*;

#[test]
/// Test suite with a single server setup.
/// Requires env var `TYPESCRIPT_COMMAND`, otherwise skipped.
fn test_js_owl_features() {
    let Some(typescript_command) = common::typescript_command() else {
        eprintln!("skipping test_js_owl_features: set TYPESCRIPT_COMMAND to the tsc of TypeScript 7 to run it");
        return;
    };

    // one TypeScript process of the suites at a time (the tests of test_typescript_bridge look for theirs)
    let _one_typescript = crate::test_typescript_bridge::one_at_a_time();
    let (mut odoo, config) = common::setup_server_with_typescript(true, &typescript_command);
    let (mut session, _typescript_events) = common::create_init_session_with_typescript(&mut odoo, config);

    // Check that TypeScript started successfully
    assert!(
        session.sync_odoo.tsserver_bridge.is_some(),
        "TypeScript did not start with TYPESCRIPT_COMMAND={typescript_command:?}"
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
            test_owl2_props_from_an_array_of_names,
            test_owl2_props_from_an_array_in_other_classes,
            test_owl2_props_from_an_array_in_template,
            test_owl2_props_from_an_array_follow_the_edits,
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

            // Package A of the JS work: C2, C1a, T1, C7
            test_c2_template_in_backticks,
            test_c2_template_assigned_after_the_class,
            test_c2_props_assigned_after_the_class,
            test_c2_not_a_template_of_a_class_of_the_file,
            test_c1a_completion_in_an_empty_expression,
            test_t1_this_in_a_patch,
            test_t1_patch_keeps_overridable_names_and_parameter_types,
            test_c7_event_of_an_inline_handler,
            test_c7_t_foreach_over_an_object_and_a_map,
            test_h1_empty_value_in_a_loop_and_after_t_set,
            test_m1_loop_over_an_empty_object_or_number_keys,
            test_m2_empty_value_owl2_offers_no_undefined_global,
            test_l1_words_after_any_but_not_after_a_typed_value,
            test_l2_no_hover_on_an_empty_value,
            test_l6_loop_over_a_string,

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
        eprintln!("Skipping test_owl2_optional_prop: only Owl 2 (before 20.0) has it");
        return;
    }
    assert_hover(session, tally_card_js, "this.props.onPick(this.props.|total)", "total?: number");
    assert_definition(session, tally_card_js, "this.props.onPick(this.props.|total)", tally_card_js, "|total: { type: Number");
}

/// Owl 2: with `"*": true` the described props keep their type, any other name is `any`.
fn test_owl2_any_prop(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { tally_card_js, .. } = fixtures;
    if session.sync_odoo.version.major >= 20 {
        eprintln!("Skipping test_owl2_any_prop: only Owl 2 (before 20.0) has it");
        return;
    }
    assert_hover(session, tally_card_js, "this.props.|size * ", "size: number");
    assert_hover(session, tally_card_js, "this.props.|width;", "any");
    let found = definitions(session, tally_card_js, "this.props.|width;");
    assert!(found.iter().all(|(path, _)| !path.contains("__ols_")), "an internal path leaked: {found:?}");
}

/// `static props` types a prop only from an object literal: an array of names tells no type, a variable nothing at all.
fn test_owl2_props_not_a_literal(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { tally_card_js, .. } = fixtures;
    for snippet in ["caption() {\n        return this.props.|label;", "legend() {\n        return this.props.|label;"] {
        let hover = hover(session, tally_card_js, snippet);
        assert!(!hover.contains("label: string"), "hover at {snippet:?} is {hover:?}, expected no type from `static props`");
    }
    let shared = hover(session, tally_card_js, "legend() {\n        return this.props.|label;");
    assert!(!shared.contains("label: any"), "a variable names no prop, got {shared:?}");
}

/// A file of `module_owl/static/src/tally`, next to `tally_card.js`.
fn beside_tally_card(fixtures: &Fixtures, name: &str) -> String {
    std::path::Path::new(&fixtures.tally_card_js.path).with_file_name(name).to_str().unwrap().to_string()
}

/// The names that a completion at `snippet` offers as properties (a word of the file is offered too, as a text).
fn offered_props(session: &mut SessionInfo, doc: &Doc, snippet: &str) -> Vec<String> {
    let mut names: Vec<String> = completions_at(session, doc, doc.at(snippet)).into_iter()
        .filter(|item| item.kind == Some(CompletionItemKind::PROPERTY))
        .map(|item| item.label)
        .collect();
    names.sort();
    names
}

/// The declaration at `snippet`, as `(path, line, character)`.
fn declarations(session: &mut SessionInfo, doc: &Doc, snippet: &str) -> Vec<(String, u32, u32)> {
    let response = odoo_ls_server::core::odoo::Odoo::handle_goto_declaration(session, lsp_types::GotoDefinitionParams {
        text_document_position_params: lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: odoo_ls_server::core::file_mgr::FileMgr::pathname2uri(&doc.path) },
            position: doc.at(snippet),
        },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }).expect("declaration request failed");
    match response {
        Some(lsp_types::request::GotoDeclarationResponse::Array(found)) => found.into_iter()
            .map(|l| (odoo_ls_server::core::file_mgr::FileMgr::uri2pathname(l.uri.as_str()), l.range.start.line, l.range.start.character))
            .collect(),
        None => vec![],
        other => panic!("unexpected declaration {other:?}"),
    }
}

/// Owl 2: the names of `static props = ["label", "hint?"]` are the members of `this.props`, of type `any`; the definition of
/// one is its string in the array of its own class. Owl 3 (20) is unchanged.
fn test_owl2_props_from_an_array_of_names(session: &mut SessionInfo, fixtures: &Fixtures) {
    let mut doc = Doc::open(session, &beside_tally_card(fixtures, "listed_card.js"));
    let label = "return this.props.|label + this.props.hint";
    let hint = "this.props.label + this.props.|hint +";
    if session.sync_odoo.version.major >= 20 {
        assert!(!session.sync_odoo.tsserver_bridge.as_ref().unwrap().has_props_doc(&doc.path), "Owl 3: no props doc");
        let hover = hover_at(session, &doc, doc.at(label)).unwrap_or_default();
        assert!(!hover.contains("label: any"), "Owl 3: `static props` names nothing, got {hover:?}");
        doc.close(session);
        return;
    }
    expect_hover(session, &doc, doc.at(label), "(property) label: any");
    expect_hover(session, &doc, doc.at(hint), "(property) hint?: any");
    // the optional ones without their `?`, no `*`, nothing of an array (`length`, `push`)
    assert_eq!(offered_props(session, &doc, label), vec!["data-x", "hint", "label", "readonly"]);
    let string = "[|\"label\", \"hint?\"";
    expect_definition(session, &doc, doc.at(label), &doc, string);
    let (path, line, character) = doc.site(string);
    assert_eq!(declarations(session, &doc, label), vec![(path, line, character + 1)], "the name in the string");
    // a name the array does not have is `any`, without a definition or a diagnostic
    let other = "this.props.hint + this.props.|other.deep()";
    let hover = hover_at(session, &doc, doc.at(other)).unwrap_or_default();
    assert!(hover.contains("any"), "{hover:?}");
    for snippet in [other, "return this.|props.label + this"] {
        assert_eq!(definitions_at(session, &doc, doc.at(snippet)), vec![], "{snippet}: the props doc is internal");
        assert_eq!(declarations(session, &doc, snippet), vec![], "{snippet}: the props doc is internal");
    }
    let reported: Vec<_> = diagnostics_of(session, &doc.path).into_iter().filter(|diagnostic| diagnostic.source.as_deref() != Some("OdooLS")).collect();
    assert!(reported.is_empty(), "{reported:?}");
    // the uses in the class and in the one that inherits the props, the template, and the string
    let found = references_at(session, &doc, doc.at(hint));
    let mut expected = vec![doc.site(hint), doc.site("get plain() {\n        return this.props.|hint"), doc.site("[\"label\", \"|hint?\"")];
    expected.sort();
    assert_eq!(found, expected);
    // a prop is not renamed, nor the key of a pattern, which is the prop too
    let text = doc.original().replace("get caption() {", "get caption() {\n        const { hint: tip } = this.props;");
    doc.set_text(session, &text);
    for snippet in ["this.props.label + this.props.|hint +", "const { |hint: tip }"] {
        let (_, edits) = rename_at(session, &doc, doc.at(snippet), "renamed");
        assert_eq!(edits, None, "{snippet}");
    }
    doc.close(session);
}

/// Owl 2: each class has the names of its own array (`static props`, `Class.props = [...]`), or those it inherits.
fn test_owl2_props_from_an_array_in_other_classes(session: &mut SessionInfo, fixtures: &Fixtures) {
    if session.sync_odoo.version.major >= 20 {
        eprintln!("Skipping test_owl2_props_from_an_array_in_other_classes: only Owl 2 (before 20.0) has it");
        return;
    }
    let mut doc = Doc::open(session, &beside_tally_card(fixtures, "listed_card.js"));
    let second = "get second() {\n        return this.props.|label";
    assert_eq!(offered_props(session, &doc, second), vec!["label"]);
    let expected = (doc.path.clone(), doc.line("[|\"label\"];"));
    assert_eq!(definitions_at(session, &doc, doc.at(second)), vec![expected.clone()], "the string of its own class");
    expect_hover(session, &doc, doc.at("this.props.|tardy"), "(property) tardy: any");
    expect_definition(session, &doc, doc.at("this.props.|tardy"), &doc, "LateCard.props = [|\"tardy\"]");
    let plain = "get plain() {\n        return this.props.|hint";
    assert_eq!(offered_props(session, &doc, plain), vec!["data-x", "hint", "label", "readonly"]);
    expect_definition(session, &doc, doc.at(plain), &doc, "\"label\", |\"hint?\"");
    // the base has `title: String`; Owl reads the array only
    assert_eq!(offered_props(session, &doc, "return this.props.|own +"), vec!["own"]);
    let hover = hover_at(session, &doc, doc.at("this.props.|title")).unwrap_or_default();
    assert!(!hover.contains("title: string"), "{hover:?}");
    assert_eq!(offered_props(session, &doc, "get empty() {\n        return this.props.|label"), Vec::<String>::new());
    // the array with a spread adds no names of its own, and hides none
    let spread = "this.props.added + this.props.|label";
    assert_eq!(offered_props(session, &doc, spread), vec!["label"]);
    assert_eq!(definitions_at(session, &doc, doc.at(spread)), vec![expected]);
    let hover = hover_at(session, &doc, doc.at("return this.props.|added")).unwrap_or_default();
    assert!(hover.contains("any") && !hover.contains("added: any"), "{hover:?}");
    doc.close(session);
}

/// Owl 2: the template of a component sees the names of the array, whether the component's file is open or not.
fn test_owl2_props_from_an_array_in_template(session: &mut SessionInfo, fixtures: &Fixtures) {
    if session.sync_odoo.version.major >= 20 {
        eprintln!("Skipping test_owl2_props_from_an_array_in_template: only Owl 2 (before 20.0) has it");
        return;
    }
    let mut xml = Doc::open(session, &beside_tally_card(fixtures, "listed_card.xml"));
    let mut js = Doc::unopened(&beside_tally_card(fixtures, "listed_card.js"));
    for _ in 0..2 {
        let at = "t-esc=\"props.|label\"";
        expect_hover(session, &xml, xml.at(at), "(property) label: any");
        assert_eq!(definitions_at(session, &xml, xml.at(at)), vec![(js.path.clone(), js.line("[|\"label\", \"hint?\""))]);
        // `data-x` takes `props["data-x"]`, an edit that a template is not given
        assert_eq!(offered_props(session, &xml, at), vec!["hint", "label", "readonly"]);
        if !js.open {
            js = Doc::open(session, &js.path.clone());
        }
    }
    js.close(session);
    xml.close(session);
}

/// Owl 2: the names are those of the text in the editor; a text that does not parse keeps the last ones.
fn test_owl2_props_from_an_array_follow_the_edits(session: &mut SessionInfo, fixtures: &Fixtures) {
    if session.sync_odoo.version.major >= 20 {
        eprintln!("Skipping test_owl2_props_from_an_array_follow_the_edits: only Owl 2 (before 20.0) has it");
        return;
    }
    let mut doc = Doc::open(session, &beside_tally_card(fixtures, "listed_card.js"));
    let second = "get second() {\n        return this.props.|label";
    let edited = format!("// a line more\n{}", doc.original().replace("static props = [\"label\"];", "static props = [\"tone\", \"label\"];"));
    doc.set_text(session, &edited);
    assert_eq!(offered_props(session, &doc, second), vec!["label", "tone"]);
    expect_definition(session, &doc, doc.at(second), &doc, "\"tone\", |\"label\"");
    doc.set_text(session, &format!("{edited}\nexport class Broken {{\n"));
    assert_eq!(offered_props(session, &doc, second), vec!["label", "tone"]);
    // no names while a `// @ts-check` file is open
    doc.set_text(session, &format!("// @ts-check\n{edited}"));
    let hover = hover_at(session, &doc, doc.at(second)).unwrap_or_default();
    assert!(!hover.contains("label: any"), "{hover:?}");
    doc.reset(session);
    assert_eq!(offered_props(session, &doc, second), vec!["label"]);
    doc.close(session);
}

/// Owl 2: a template sees the props of its component, whether the component's file is open
/// (TallyCard) or not (TallyBadge).
fn test_owl2_props_in_template(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { tally_card_xml, .. } = fixtures;
    if session.sync_odoo.version.major >= 20 {
        eprintln!("Skipping test_owl2_props_in_template: only Owl 2 (before 20.0) has it");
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
        "odoo-ls/typings/owl-2.8.3-env/owl.d.ts"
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

// ---- Package A of the JS work (docs/work/js-impl/PLAN.md) ----

/// The hover at the caret, `None` when the server answers nothing.
fn try_hover(session: &mut SessionInfo, file: &FixtureFile, snippet: &str) -> Option<String> {
    let params = lsp_types::HoverParams {
        text_document_position_params: file.position_params(snippet),
        work_done_progress_params: Default::default(),
    };
    match odoo_ls_server::core::odoo::Odoo::handle_hover(session, params).expect("hover request failed")?.contents {
        lsp_types::HoverContents::Markup(markup) => Some(markup.value),
        contents => panic!("unexpected hover contents at {snippet:?}: {contents:?}"),
    }
}

/// C2: `static template = \`module_owl.TickBox\`` (backticks, no substitution) links the template to its class
/// like the quoted form: hover in the template, definition from `t-name`.
fn test_c2_template_in_backticks(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { lab_js, lab_xml, .. } = fixtures;
    assert_hover(session, lab_xml, "t-out=\"this.|ticks\"", "ticks: number");
    assert_definition(session, lab_xml, "t-out=\"this.|ticks\"", lab_js, "|ticks = 3");
    assert_definition(session, lab_xml, "<t t-name=\"|module_owl.TickBox\">", lab_js, "export class |TickBox");
    assert_definition(session, lab_js, "static template = `|module_owl.TickBox`", lab_xml, "|<t t-name=\"module_owl.TickBox\">");
}

/// C2: a top-level `Dial.template = "..."` after the class (the style of Odoo 17) links the template to `Dial`.
fn test_c2_template_assigned_after_the_class(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { lab_js, lab_xml, .. } = fixtures;
    assert_hover(session, lab_xml, "t-out=\"this.|dialLabel\"", "dialLabel: string");
    assert_definition(session, lab_xml, "t-out=\"this.|dialLabel\"", lab_js, "get |dialLabel()");
    assert_definition(session, lab_xml, "<t t-name=\"|module_owl.Dial\">", lab_js, "export class |Dial");
    assert_definition(session, lab_js, "Dial.template = \"|module_owl.Dial\"", lab_xml, "|<t t-name=\"module_owl.Dial\">");
}

/// C2: `Dial.props = {...}` types `this.props.<name>` (Owl 2, Odoo 17-19) in the class and in its template,
/// as `static props` does. Owl 3 (Odoo 20) types props by `useProps` and leaves `static props` alone.
fn test_c2_props_assigned_after_the_class(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { lab_js, lab_xml, .. } = fixtures;
    if owl3(session) {
        let hover = hover(session, lab_js, "this.props.|level +");
        assert!(!hover.contains("level: number"), "Owl 3: `Dial.props` types nothing, got {hover:?}");
        return;
    }
    assert_hover(session, lab_js, "this.props.|level +", "level: number");
    assert_hover(session, lab_js, "this.props.|label.length", "label?: string");
    assert_definition(session, lab_js, "this.props.|level +", lab_js, "|level: Number,");
    assert_completions(session, lab_js, "this.props.|level +", &[
        ("level", CompletionItemKind::PROPERTY),
        ("label", CompletionItemKind::PROPERTY),
    ]);
    assert_hover(session, lab_xml, "t-out=\"this.props.|level\"", "level: number");
    assert_hover(session, lab_xml, "t-out=\"this.props.|label\"", "label?: string");
}

/// C2, negative: nothing links a template that is named by a template literal with a substitution, by an
/// assignment to an object that is no class, or by an assignment to a class this file only imports.
fn test_c2_not_a_template_of_a_class_of_the_file(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { lab_xml, .. } = fixtures;
    let cases = [
        ("t-out=\"this.|dynMember\"", "dynMember", "<t t-name=\"|module_owl.Dyn\">"),
        ("t-out=\"this.|heldMember\"", "heldMember", "<t t-name=\"|module_owl.Held\">"),
        ("t-out=\"this.|doubled\"", "doubled", "<t t-name=\"|module_owl.Counter2\">"),
    ];
    for (member, name, t_name) in cases {
        if let Some(hover) = try_hover(session, lab_xml, member) {
            assert!(!hover.contains(&format!("{name}:")), "the template of {name} is no component's: hover at {member:?} is {hover:?}");
        }
        let found = definitions(session, lab_xml, member);
        assert!(found.is_empty(), "definition at {member:?} is {found:?}, expected nothing");
        let found = definitions(session, lab_xml, t_name);
        assert!(found.iter().all(|(path, _)| !path.ends_with(".js")), "definition of {t_name:?} is {found:?}, expected no `.js`");
    }
}

/// C1a: an empty value of `t-out=""` and `t-on-click=""` is an expression: completion offers what the component has.
fn test_c1a_completion_in_an_empty_expression(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { lab_xml, .. } = fixtures;
    for snippet in ["class=\"empty_out\" t-out=\"|\"", "class=\"empty_click\" t-on-click=\"|\""] {
        let items = completions(session, lab_xml, snippet);
        let labels: Vec<&str> = items.iter().map(|item| item.label.as_str()).collect();
        // Owl 2 names the members bare, Owl 3 starts from `this`
        let member = if owl3(session) { "this" } else { "ticks" };
        assert!(labels.contains(&member), "no {member:?} at {snippet:?}, got {} items", labels.len());
        assert!(labels.contains(&"Math"), "no global `Math` at {snippet:?}");
        for artifact in ["__ols_m0", "TickBox", "arguments"] {
            assert!(!labels.contains(&artifact), "virtual doc artifact {artifact:?} offered at {snippet:?}");
        }
    }
}

/// T1: in a `patch()` that overrides a method, `this` is the patched class and its members have a definition.
/// Odoo 17 and 20 already have it, 18 and 19 lose it to the JSDoc of `patch`.
fn test_t1_this_in_a_patch(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { pad_patch_js, pad_js, .. } = fixtures;
    assert_hover(session, pad_patch_js, "this.|label.length", "label: string");
    assert_definition(session, pad_patch_js, "this.|label.length", pad_js, "|label = \"pad\"");
    assert_completions(session, pad_patch_js, "this.|label.length", &[
        ("label", CompletionItemKind::PROPERTY),
        ("state", CompletionItemKind::PROPERTY),
        ("load", CompletionItemKind::METHOD),
        ("onKey", CompletionItemKind::METHOD),
    ]);
}

/// T1, kept as it is today in 17-20 (the guard against a `patch` declaration that drops it): the names a patch can
/// override are offered in the literal, and an overridden method's parameter has the type of the base method.
fn test_t1_patch_keeps_overridable_names_and_parameter_types(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { pad_patch_js, .. } = fixtures;
    let items = completions(session, pad_patch_js, "patch(Pad.prototype, {|});");
    // `Partial` makes the labels `load?`
    let offered = |name: &str| items.iter().any(|item| item.label == name || item.label == format!("{name}?"));
    for name in ["load", "onKey", "label", "state"] {
        assert!(offered(name), "overridable {name:?} is not offered in the literal of `patch`, got {} items", items.len());
    }
    assert!(items.len() < 200, "the literal of `patch` offers {} items, as if it had no context type", items.len());
    assert_hover(session, pad_patch_js, "return ev.|key;", "key: string");
}

/// C7: `ev` of an inline handler is the event of its `t-on-<name>`.
fn test_c7_event_of_an_inline_handler(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { lab_xml, .. } = fixtures;
    assert_hover(session, lab_xml, "this.onKey(ev.|key)", "key: string");
    assert_hover(session, lab_xml, "this.onKey(ev.|clientX)", "clientX: number");
    assert_completions(session, lab_xml, "this.onKey(ev.|key)", &[("key", CompletionItemKind::PROPERTY)]);
    assert_no_completions(session, lab_xml, "this.onKey(ev.|clientX)", &["key"]);
}

/// C7: `t-foreach` over an object gives the key and its value, over a Map the key and the value of the pair.
fn test_c7_t_foreach_over_an_object_and_a_map(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { lab_xml, .. } = fixtures;
    assert_hover(session, lab_xml, "t-out=\"|slot\"", "slot: string");
    assert_hover(session, lab_xml, "t-out=\"|slot_value\"", "slot_value: number");
    assert_hover(session, lab_xml, "t-out=\"|id\"", "id: number");
    assert_hover(session, lab_xml, "t-out=\"|id_value\"", "id_value: string");
}

// ---- Review of package A (docs/work/js-impl/REVIEW-A.md) ----

use crate::js_owl_helpers::edit::Report;

fn offered_labels(session: &mut SessionInfo, file: &FixtureFile, snippet: &str) -> Vec<String> {
    completions(session, file, snippet).into_iter().map(|item| item.label).collect()
}

/// H1: an empty value inside a `t-foreach` and after a `t-set` offers the loop variables and the set variable,
/// and `Math`, which another expression of the template already uses.
fn test_h1_empty_value_in_a_loop_and_after_t_set(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { lab_xml, .. } = fixtures;
    let mut report = Report::default();
    for (snippet, names) in [
        ("class=\"in_loop\" t-out=\"|\"", &["row", "row_value", "row_index", "shade", "Math"][..]),
        ("class=\"after_set\" t-out=\"|\"", &["shade", "Math"][..]),
    ] {
        report.check(snippet, || {
            let labels = offered_labels(session, lab_xml, snippet);
            let missing: Vec<&&str> = names.iter().filter(|n| !labels.iter().any(|l| l == **n)).collect();
            assert!(missing.is_empty(), "missing {missing:?} ({} items)", labels.len());
        });
    }
    report.finish("H1");
}

/// M1: a loop over a member initialised with `{}`, or over unknown, does not give `never`; number keys give a usable key.
fn test_m1_loop_over_an_empty_object_or_number_keys(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { lab_xml, .. } = fixtures;
    let mut report = Report::default();
    for snippet in [
        "t-out=\"|gk\"", "t-out=\"|gk_value\"", "t-out=\"|lk\"", "t-out=\"|lk_value\"",
        "t-out=\"|dk\"", "t-out=\"|dk_value\"", "t-out=\"|mk\"", "t-out=\"|mk_value\"",
    ] {
        report.check(snippet, || {
            let hover = hover(session, lab_xml, snippet);
            assert!(!hover.contains("never"), "hover is {hover:?}");
        });
    }
    report.check("number keys: key", || {
        let hover = hover(session, lab_xml, "t-out=\"|dk\"");
        assert!(hover.contains("string") || hover.contains("number"), "key of Record<number, Date> is {hover:?}");
    });
    report.check("number keys: value", || assert_hover(session, lab_xml, "t-out=\"|dk_value\"", "dk_value: Date"));
    report.finish("M1");
}

/// M2: Owl 2 (17-19) reads a name outside its reserved words as a member of the component, so an empty value offers
/// no global that is `undefined` in a template, and keeps the ones Owl leaves alone.
fn test_m2_empty_value_owl2_offers_no_undefined_global(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { lab_xml, .. } = fixtures;
    if owl3(session) {
        eprintln!("Skipping test_m2_empty_value_owl2_offers_no_undefined_global: only Owl 2 (before 20.0) has it");
        return;
    }
    let labels = offered_labels(session, lab_xml, "class=\"empty_out\" t-out=\"|\"");
    let mut report = Report::default();
    report.check("undefined in a template", || {
        let offered: Vec<&str> = ["JSON", "document", "parseInt", "setTimeout", "if", "return"]
            .into_iter().filter(|n| labels.iter().any(|l| l == n)).collect();
        assert!(offered.is_empty(), "offers {offered:?} ({} items)", labels.len());
    });
    report.check("left alone by Owl", || {
        let missing: Vec<&str> = ["Math", "Object", "Array", "Date", "console"]
            .into_iter().filter(|n| !labels.iter().any(|l| l == n)).collect();
        assert!(missing.is_empty(), "missing {missing:?}");
    });
    report.finish("M2");
}

/// L1: after a value of type `any` the words of the template are still offered, with no `__ols_` name; after a typed
/// value they are not.
fn test_l1_words_after_any_but_not_after_a_typed_value(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { lab_xml, .. } = fixtures;
    let mut report = Report::default();
    report.check("after any", || {
        let labels = offered_labels(session, lab_xml, "this.anything.|shown");
        assert!(labels.iter().any(|l| l == "zebraMarker"), "the word `zebraMarker` is not offered ({} items)", labels.len());
        let artifacts: Vec<&String> = labels.iter().filter(|l| l.contains("__ols_")).collect();
        assert!(artifacts.is_empty(), "artifacts offered: {artifacts:?}");
    });
    report.check("after a typed value", || {
        let labels = offered_labels(session, lab_xml, "this.beats.|toFixed(1)");
        assert!(labels.iter().any(|l| l == "toFixed"), "`toFixed` is not offered");
        assert!(!labels.iter().any(|l| l == "zebraMarker"), "a word is offered after a number");
        let artifacts: Vec<&String> = labels.iter().filter(|l| l.contains("__ols_")).collect();
        assert!(artifacts.is_empty(), "artifacts offered: {artifacts:?}");
    });
    report.finish("L1");
}

/// L2: an empty value has no hover (the placeholder type `any` is no answer).
fn test_l2_no_hover_on_an_empty_value(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { lab_xml, .. } = fixtures;
    let mut report = Report::default();
    for snippet in ["class=\"empty_out\" t-out=\"|\"", "class=\"empty_click\" t-on-click=\"|\""] {
        report.check(snippet, || {
            let hover = try_hover(session, lab_xml, snippet);
            assert!(!hover.as_deref().is_some_and(|h| h.contains("typescript")), "hover is {hover:?}");
        });
    }
    report.finish("L2");
}

/// L6: a loop over a string gives `string`.
fn test_l6_loop_over_a_string(session: &mut SessionInfo, fixtures: &Fixtures) {
    let Fixtures { lab_xml, .. } = fixtures;
    assert_hover(session, lab_xml, "t-out=\"|ch\"", "ch: string");
}
