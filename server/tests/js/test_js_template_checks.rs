//! Package G of the JS work (docs/work/js-impl/DESIGN-FG.md, section G): the checks of the templates of components,
//! OLS05081 to OLS05084, and the reading of props and components that they rest on.
//!
//! * `test_g1_*`: props and components are read from every form (observed through the reports, the only place where they show);
//! * `test_g2_*`: OLS05081, a tag that is not in the `static components` of the owner;
//! * `test_g3_*`: OLS05082 and OLS05083, props that do not exist and props that are missing, `t-` attributes and suffixes skipped;
//! * `test_g4_*`: OLS05084, a name that the template uses and the component does not have;
//! * `test_g5_*`: the reports of a template follow a component file that it relied on, in both directions, while the template
//!   itself is not touched;
//! * `test_real_*`: real components and templates of Odoo (`web` of 17.0, 18.0 or 20.0): the props of `Pager` and `CheckBox` read
//!   from the sources of Odoo, and no report in any template of `web`.
//!
//! Owl 2 (Odoo 17 to 19) and Owl 3 (Odoo 20) have different shapes (`static props = {..}` and bare names against
//! `props = useProps({..})` and `this.x`): each fixture is written in the shape of the version under test.
//!
//! Silences come first: every condition of "stays silent" of section 2 of the design has a case. Codes are strings, so the
//! crate compiles before the codes exist. Nothing is written into an Odoo tree; the addon `module_tc` is written into a
//! temporary root.
#![allow(dead_code)]

use std::fs;
use std::path::Path;

use lsp_types::{
    CreateFilesParams, DeleteFilesParams, DidChangeWatchedFilesParams, FileChangeType, FileCreate, FileDelete, FileEvent,
};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::fg_support::*;
use crate::js_owl_helpers::edit::*;
use crate::registry_support::{span, Rig};

const TAG_NOT_IN_COMPONENTS: &str = "OLS05081";
const UNKNOWN_PROP: &str = "OLS05082";
const MISSING_PROP: &str = "OLS05083";
const UNKNOWN_MEMBER: &str = "OLS05084";
const TEMPLATE_CODES: [&str; 4] = [TAG_NOT_IN_COMPONENTS, UNKNOWN_PROP, MISSING_PROP, UNKNOWN_MEMBER];

fn m_tag(tag: &str, owner: &str) -> String {
    format!("Component '{tag}' is not in the static components of '{owner}'")
}
fn m_prop(prop: &str, component: &str) -> String {
    format!("'{prop}' is not a prop of component '{component}'")
}
fn m_missing(prop: &str, component: &str) -> String {
    format!("Component '{component}' requires the prop '{prop}'")
}
fn m_member(name: &str, component: &str) -> String {
    format!("'{name}' is not a member of component '{component}'")
}

/// OLS05082 is a Warning in Owl 2 and an Info in Owl 3
fn prop_severity() -> lsp_types::DiagnosticSeverity {
    if owl3() { INFO } else { WARNING }
}

/// How the template of this version names a member of the component: `this.x` in Owl 3, `x` in Owl 2
fn m(name: &str) -> String {
    if owl3() { format!("this.{name}") } else { name.to_string() }
}

fn did_create(session: &mut SessionInfo, path: &str) {
    Odoo::handle_did_create(session, CreateFilesParams { files: vec![FileCreate { uri: FileMgr::pathname2uri(path).to_string() }] });
}

fn did_delete(session: &mut SessionInfo, path: &str) {
    Odoo::handle_did_delete(session, DeleteFilesParams { files: vec![FileDelete { uri: FileMgr::pathname2uri(path).to_string() }] });
}

fn did_change(session: &mut SessionInfo, path: &str) {
    Odoo::handle_did_change_watched_files(session, DidChangeWatchedFilesParams {
        changes: vec![FileEvent { uri: FileMgr::pathname2uri(path), typ: FileChangeType::CHANGED }],
    });
}

fn tc(rig: &Rig, relative: &str) -> String {
    rig.path(&format!("module_tc/static/src/t/{relative}"))
}

// ———————————————————————————————————————————————— the components ——————————————————————————————————————————————————

fn header(owl3: bool, extra_owl: &str) -> String {
    let owl = if owl3 && !extra_owl.is_empty() { format!("Component, {extra_owl}") } else { "Component".to_string() };
    format!("/** @odoo-module **/\nimport {{ {owl} }} from \"@odoo/owl\";\n")
}

/// A component whose class, template and props are given in the shape of the version
fn component(owl3: bool, name: &str, imports: &str, extra_owl: &str, body: &str) -> String {
    format!(
        "{}{imports}\nexport class {name} extends Component {{\n    static template = \"module_tc.{name}\";\n{body}}}\n",
        header(owl3, extra_owl)
    )
}

/// `(file, text)` of the components that the templates below use as children
fn components(owl3: bool) -> Vec<(&'static str, String)> {
    let mut all = vec![];
    // Card: one required prop, two optional ones; its props are exported so that another component can spread them
    all.push(("card.js", if owl3 {
        component(true, "Card", "", "t, useProps", "    props = useProps(cardProps);\n").replace(
            "\nexport class Card",
            "\nexport const cardProps = { label: t.string(), size: t.number().optional(), slots: t.object().optional() };\n\nexport class Card",
        )
    } else {
        component(false, "Card", "", "", "    static props = {\n        label: String,\n        size: { type: Number, optional: true },\n        slots: { type: Object, optional: true },\n    };\n")
    }));
    // Tagged: the props as an array, `name?` is optional
    all.push(("tagged.js", if owl3 {
        component(true, "Tagged", "", "useProps", "    props = useProps([\"title\", \"level?\"]);\n")
    } else {
        component(false, "Tagged", "", "", "    static props = [\"title\", \"level?\"];\n")
    }));
    // Derived: the props of Card and one of its own
    all.push(("derived.js", if owl3 {
        component(true, "Derived", "import { cardProps } from \"./card\";\n", "t, useProps", "    props = useProps({ ...cardProps, extra: t.boolean().optional() });\n")
    } else {
        component(false, "Derived", "import { Card } from \"./card\";\n", "", "    static props = { ...Card.props, extra: { type: Boolean, optional: true } };\n")
    }));
    // Defaulted: a prop with a default is not required
    all.push(("defaulted.js", if owl3 {
        component(true, "Defaulted", "", "t, useProps", "    props = useProps({ mode: t.string().optional(\"a\") });\n")
    } else {
        component(false, "Defaulted", "", "", "    static props = { mode: String };\n    static defaultProps = { mode: \"a\" };\n")
    }));
    // Opaque: the props come from a call, which cannot be read: the list is incomplete and nothing is reported
    all.push(("opaque.js", if owl3 {
        component(true, "Opaque", "import { makeProps } from \"./bits\";\n", "t, useProps", "    props = useProps({ ...makeProps(), known: t.string() });\n")
    } else {
        component(false, "Opaque", "import { makeProps } from \"./bits\";\n", "", "    static props = { ...makeProps(), known: String };\n")
    }));
    // NoProps: nothing declared
    all.push(("no_props.js", component(owl3, "NoProps", "", "", "")));
    all.push(("bits.js", "/** @odoo-module **/\nexport function makeProps() {\n    return {};\n}\n".to_string()));
    all.push(("extra.js", component(owl3, "Extra", "", "", "")));
    all
}

fn simple_templates(names: &[&str]) -> String {
    let mut text = String::from("<templates>\n");
    for name in names {
        text.push_str(&format!("    <t t-name=\"module_tc.{name}\">\n        <span class=\"o_{name}\"/>\n    </t>\n"));
    }
    text.push_str("</templates>\n");
    text
}

/// The module with every component, the owners of the templates, and the files that the checks never look at
fn write_module_tc(root: &Path, owl3: bool) {
    write_module(root, "module_tc", &["web"], &[]);
    for (file, text) in components(owl3) {
        write(root, &format!("module_tc/static/src/t/{file}"), &text);
    }
    write(root, "module_tc/static/src/t/components.xml", &simple_templates(&["Card", "Tagged", "Derived", "Defaulted", "Opaque", "NoProps", "Extra"]));
    write(root, "module_tc/static/src/t/host.js", &host_js());
    write(root, "module_tc/static/src/t/host.xml", &host_xml());
    write(root, "module_tc/static/src/t/props.js", &props_js());
    write(root, "module_tc/static/src/t/props.xml", &props_xml());
    write(root, "module_tc/static/src/t/members.js", &members_js(owl3));
    write(root, "module_tc/static/src/t/members.xml", &members_xml());
    // a file of tests and a library: never reported, whatever they hold
    write(root, "module_tc/static/tests/t_tests.js", "/** @odoo-module **/\nimport { Component } from \"@odoo/owl\";\n\nexport class TestsHost extends Component {\n    static template = \"module_tc.TestsHost\";\n    static components = {};\n}\n");
    write(root, "module_tc/static/tests/t_tests.xml", &format!("<templates>\n    <t t-name=\"module_tc.TestsHost\">\n        <NotThere nope=\"1\"/>\n        <span t-out=\"{}\"/>\n    </t>\n</templates>\n", m("nopeInTests")));
    write(root, "module_tc/static/lib/t_lib.js", "/** @odoo-module **/\nimport { Component } from \"@odoo/owl\";\n\nexport class LibHost extends Component {\n    static template = \"module_tc.LibHost\";\n    static components = {};\n}\n");
    write(root, "module_tc/static/lib/t_lib.xml", &format!("<templates>\n    <t t-name=\"module_tc.LibHost\">\n        <NotThere nope=\"1\"/>\n        <span t-out=\"{}\"/>\n    </t>\n</templates>\n", m("nopeInLib")));
}

// ———————————————————————————————————————————————— G-2: the tags —————————————————————————————————————————————————

fn host_js() -> String {
    "/** @odoo-module **/
import { Component } from \"@odoo/owl\";
import { Card } from \"./card\";
import { Extra } from \"./extra\";
import { Tagged } from \"./tagged\";
import { Nowhere } from \"@nowhere/missing\";
import { makeProps } from \"./bits\";

export class Host extends Component {
    static template = \"module_tc.Host\";
    static components = { Card, Alias: Card, Tagged, Nowhere };
}

export class HostSub extends Host {
    static template = \"module_tc.HostSub\";
    static components = { ...Host.components, Extra };
}

export class HostInherit extends Host {
    static template = \"module_tc.HostInherit\";
}

export class HostMurky extends Component {
    static template = \"module_tc.HostMurky\";
    static components = { ...makeProps(), Card };
}

export class HostAssigned extends Component {
    static template = \"module_tc.HostAssigned\";
}
HostAssigned.components = { Card };
HostAssigned.components.ByKey = Extra;
"
    .to_string()
}

fn host_xml() -> String {
    "<templates>
    <t t-name=\"module_tc.Host\">
        <div class=\"o_host\">
            <Card label=\"'a'\"/>
            <Alias label=\"'a'\"/>
            <Tagged title=\"'t'\"/>
            <Nowhere/>
            <Missing1 a=\"1\"/>
            <Extra/>
            <t t-component=\"this.dyn\" a=\"1\"/>
            <t t-call=\"module_tc.Other\"/>
            <t t-slot=\"default\"/>
            <t t-set=\"x\" t-value=\"1\"/>
            <card/>
            <span/>
            <Dotted.Name/>
        </div>
    </t>
    <t t-name=\"module_tc.HostSub\">
        <div class=\"o_host_sub\">
            <Card label=\"'a'\"/>
            <Extra/>
            <Missing2/>
        </div>
    </t>
    <t t-name=\"module_tc.HostInherit\">
        <div class=\"o_host_inherit\">
            <Card label=\"'a'\"/>
            <Missing3/>
        </div>
    </t>
    <t t-name=\"module_tc.HostMurky\">
        <div>
            <Anything/>
            <Card label=\"'a'\"/>
        </div>
    </t>
    <t t-name=\"module_tc.HostAssigned\">
        <div>
            <Card label=\"'a'\"/>
            <ByKey/>
            <Missing4/>
        </div>
    </t>
</templates>
"
    .to_string()
}

#[test]
/// G-1 and G-2: the map of `static components` is read from a literal, an alias (`Alias: Card`), the spread of the parent's
/// map in a subclass, a subclass that does not redeclare it, `X.components = {..}` and `X.components.key = ..` after the
/// class. A tag is reported, on the tag name, when it is in none of them (the owner named in the message, the closest name as
/// the suggestion). Silent: HTML tags, `<t>`, `t-component`, `t-call`, `t-slot`, a name imported from a module that does not
/// resolve, a map with an unreadable spread, a name that has a dot, the tag of a child that the map does hold.
fn test_g2_tag_not_in_static_components() {
    let rig = rig(false);
    write_module_tc(&rig.root, owl3());
    fg_start!(rig, odoo, session, events);
    let host = Doc::open(&mut session, &tc(&rig, "host.xml"));
    let mut r = Report::default();
    r.check("Host: exactly the tags that are in no map, with the owner and the suggestion", || {
        expect_reports_on(&mut session, &host.path, TAG_NOT_IN_COMPONENTS, host.line("<Missing1"), &[
            want(span(&host, "<|Missing1| a=\"1\"/>"), WARNING, m_tag("Missing1", "Host")),
        ]);
        // `<Extra/>` is in the template of HostSub too: anchor it to the one that follows `<Missing1`
        expect_reports_on(&mut session, &host.path, TAG_NOT_IN_COMPONENTS, host.line("<Missing1") + 1, &[
            want(span(&host, "<Missing1 a=\"1\"/>\n            <|Extra|/>"), WARNING, m_tag("Extra", "Host")),
        ]);
        let all = reports(&mut session, &host.path, TAG_NOT_IN_COMPONENTS);
        let host_reports: Vec<_> = all.iter().filter(|d| d.message.ends_with("of 'Host'")).collect();
        assert_eq!(host_reports.len(), 2, "tags reported for Host: {host_reports:?}");
    });
    r.check("a subclass with the parent's map spread and one more name", || {
        let line = host.line("<Missing2/>");
        expect_reports_on(&mut session, &host.path, TAG_NOT_IN_COMPONENTS, line, &[want(span(&host, "<|Missing2|/>"), WARNING, m_tag("Missing2", "HostSub"))]);
        assert!(on_line(&mut session, &host.path, TAG_NOT_IN_COMPONENTS, host.line("module_tc.HostSub\">") + 2).is_empty(), "`Extra` is in the map of HostSub");
    });
    r.check("a subclass that does not redeclare the map inherits it", || {
        expect_reports_on(&mut session, &host.path, TAG_NOT_IN_COMPONENTS, host.line("<Missing3/>"), &[want(span(&host, "<|Missing3|/>"), WARNING, m_tag("Missing3", "HostInherit"))]);
        assert!(on_line(&mut session, &host.path, TAG_NOT_IN_COMPONENTS, host.line("module_tc.HostInherit\">") + 2).is_empty(), "`Card` is inherited by HostInherit");
    });
    r.check("`X.components = {..}` and `X.components.key = ..` after the class: both read", || {
        expect_reports_on(&mut session, &host.path, TAG_NOT_IN_COMPONENTS, host.line("<Missing4/>"), &[want(span(&host, "<|Missing4|/>"), WARNING, m_tag("Missing4", "HostAssigned"))]);
        assert!(on_line(&mut session, &host.path, TAG_NOT_IN_COMPONENTS, host.line("<ByKey/>")).is_empty(), "`ByKey` is added after the class");
    });
    r.check("a map with a spread that cannot be read is incomplete: silent", || {
        assert!(on_line(&mut session, &host.path, TAG_NOT_IN_COMPONENTS, host.line("<Anything/>")).is_empty(), "HostMurky reported its tag");
    });
    r.check("silent: names of the map, an alias, an import that does not resolve, HTML, `t` tags, a dotted name", || {
        for snippet in ["<Alias label", "<Tagged title", "<Nowhere/>", "<card/>", "<span/>", "<Dotted.Name/>", "t-component=", "t-call=", "t-slot=", "t-set="] {
            let line = host.line(snippet);
            assert!(on_line(&mut session, &host.path, TAG_NOT_IN_COMPONENTS, line).is_empty(), "a report on the line of {snippet:?}");
        }
    });
    r.check("the suggestion of a tag that is close to a name of the map", || {
        let text = host.text().replace("<Missing1 a=\"1\"/>", "<Cards label=\"'a'\"/>");
        let mut edited = Doc::open(&mut session, &host.path);
        edited.set_text(&mut session, &text);
        let found = reports(&mut session, &edited.path, TAG_NOT_IN_COMPONENTS);
        let cards = found.iter().find(|d| d.message == m_tag("Cards", "Host")).unwrap_or_else(|| panic!("no report for Cards: {found:?}"));
        assert_eq!(suggestions_of(cards).first().map(String::as_str), Some("Card"), "suggestions of {cards:?}");
        edited.reset(&mut session);
    });
    r.check("files of tests and a library: silent (all four codes)", || {
        let tests = rig.path("module_tc/static/tests/t_tests.xml");
        if session.file_mgr().get_file_info(&tests).is_some() {
            expect_silent_all(&mut session, &tests, &TEMPLATE_CODES);
        }
        let lib = rig.path("module_tc/static/lib/t_lib.xml");
        if session.file_mgr().get_file_info(&lib).is_some() {
            expect_silent_all(&mut session, &lib, &TEMPLATE_CODES);
        }
    });
    r.finish("tag not in static components");
}

// ———————————————————————————————————————————— G-1 and G-3: the props ——————————————————————————————————————————————

fn props_js() -> String {
    "/** @odoo-module **/
import { Component } from \"@odoo/owl\";
import { Card } from \"./card\";
import { Tagged } from \"./tagged\";
import { Derived } from \"./derived\";
import { Defaulted } from \"./defaulted\";
import { Opaque } from \"./opaque\";
import { NoProps } from \"./no_props\";

export class Props extends Component {
    static template = \"module_tc.Props\";
    static components = { Card, Tagged, Derived, Defaulted, Opaque, NoProps };

    pick() {}
}
"
    .to_string()
}

fn props_xml() -> String {
    let pick = m("pick");
    let lines = [
        r#"<Card label="'a'" bogus_lit="1"/>"#.to_string(),
        r#"<Card/>"#.to_string(),
        r#"<Card label.translate="'x'"/>"#.to_string(),
        format!(r#"<Card label="'a'" size.bind="{pick}"/>"#),
        format!(r#"<Card label="'a'" bogus_bind.bind="{pick}"/>"#),
        r#"<Card label="'a'" bogus_tr.translate="'x'"/>"#.to_string(),
        format!(r#"<Card label="'a'" t-if="true" t-key="1" t-att-title="'x'" t-attf-name="a-{{{{ 1 }}}}" t-on-click="{pick}" t-ref="card"/>"#),
        r#"<Card t-props="{}" bogus_tprops="1"/>"#.to_string(),
        r#"<Card label="'a'" size="1" slots="{}"/>"#.to_string(),
        r#"<Card label="'a'"><span>body</span></Card>"#.to_string(),
        r#"<Tagged title="'x'" level="1"/>"#.to_string(),
        r#"<Tagged/>"#.to_string(),
        r#"<Tagged title="'x'" bogus_array="1"/>"#.to_string(),
        r#"<Derived label="'a'" extra="true"/>"#.to_string(),
        r#"<Derived label="'a'" bogus_derived="1"/>"#.to_string(),
        r#"<Defaulted/>"#.to_string(),
        r#"<Defaulted bogus_defaulted="1"/>"#.to_string(),
        r#"<Opaque bogus_opaque="1"/>"#.to_string(),
        r#"<NoProps anything="1"/>"#.to_string(),
        r#"<div bogus_html="1"/>"#.to_string(),
    ];
    format!(
        "<templates>\n    <t t-name=\"module_tc.Props\">\n        <div class=\"o_props\">\n{}\n        </div>\n    </t>\n</templates>\n",
        lines.iter().map(|l| format!("            {l}")).collect::<Vec<_>>().join("\n")
    )
}

#[test]
/// G-1 and G-3: the props are read from a literal object, an array (`"name?"` is optional), a spread of another component's
/// props, a default (`defaultProps` in Owl 2, `.optional(value)` in Owl 3). OLS05082 sits on the attribute name, OLS05083 on
/// the tag name, one report per missing prop. Silent: `t-` attributes of any kind, a suffix on a given prop (`.translate`),
/// `t-props`, a component whose props cannot be read or are not declared, `slots` when the body has content, HTML tags.
fn test_g3_props_of_components() {
    let rig = rig(false);
    write_module_tc(&rig.root, owl3());
    fg_start!(rig, odoo, session, events);
    let props = Doc::open(&mut session, &tc(&rig, "props.xml"));
    let sev = prop_severity();
    let mut r = Report::default();
    r.check("exactly these unknown props, on the attribute name, with severity and message", || {
        expect_reports(&mut session, &props.path, UNKNOWN_PROP, &[
            want(span(&props, "label=\"'a'\" |bogus_lit|=\"1\""), sev, m_prop("bogus_lit", "Card")),
            want(span(&props, "title=\"'x'\" |bogus_array|=\"1\""), sev, m_prop("bogus_array", "Tagged")),
            want(span(&props, "label=\"'a'\" |bogus_derived|=\"1\""), sev, m_prop("bogus_derived", "Derived")),
            want(span(&props, "<Defaulted |bogus_defaulted|=\"1\"/>"), sev, m_prop("bogus_defaulted", "Defaulted")),
            // an unknown prop with a suffix is reported on the name, without the suffix
            want(span(&props, "label=\"'a'\" |bogus_bind|.bind="), sev, m_prop("bogus_bind", "Card")),
            want(span(&props, "label=\"'a'\" |bogus_tr|.translate="), sev, m_prop("bogus_tr", "Card")),
        ]);
    });
    r.check("exactly these missing props, on the tag name", || {
        expect_reports(&mut session, &props.path, MISSING_PROP, &[
            want(span(&props, "<|Card|/>"), WARNING, m_missing("label", "Card")),
            want(span(&props, "<|Tagged|/>"), WARNING, m_missing("title", "Tagged")),
        ]);
    });
    r.check("silent: `t-` attributes, a suffix on a given prop, `t-props`, a slot body, a default, optional ones", || {
        for snippet in [
            "t-att-title=", "<Card label.translate=", "size.bind=", "t-props=\"{}\"", "<span>body</span>", "size=\"1\" slots=", "level=\"1\"",
            "extra=\"true\"", "<Defaulted/>",
        ] {
            let line = props.line(snippet);
            for code in [UNKNOWN_PROP, MISSING_PROP] {
                let found = on_line(&mut session, &props.path, code, line);
                assert!(found.is_empty(), "{code} on the line of {snippet:?}: {found:?}");
            }
        }
    });
    r.check("silent: unreadable props, no props, an HTML tag with an unknown attribute", || {
        for snippet in ["bogus_opaque", "<NoProps anything", "bogus_html"] {
            let line = props.line(snippet);
            for code in [UNKNOWN_PROP, MISSING_PROP] {
                let found = on_line(&mut session, &props.path, code, line);
                assert!(found.is_empty(), "{code} on the line of {snippet:?}: {found:?}");
            }
        }
    });
    r.check("the file reports nothing of the other two codes", || {
        expect_silent_all(&mut session, &props.path, &[TAG_NOT_IN_COMPONENTS, UNKNOWN_MEMBER]);
    });
    r.finish("props of components");
}

#[test]
/// G-3: unknown and missing props in a template that is edited, on the exact range: after non-ASCII text on the line, with
/// an end tag, and both on one tag; fixing the text takes the reports away.
fn test_g3_ranges_in_an_edited_template() {
    let rig = rig(false);
    write_module_tc(&rig.root, owl3());
    write(&rig.root, "module_tc/static/src/t/scratch.js", "/** @odoo-module **/
import { Component } from \"@odoo/owl\";
import { Card } from \"./card\";
import { Tagged } from \"./tagged\";

export class Scratch extends Component {
    static template = \"module_tc.Scratch\";
    static components = { Card, Tagged };
}
");
    let scratch_xml = |body: &str| format!("<templates>\n    <t t-name=\"module_tc.Scratch\">\n        <div>\n            {body}\n        </div>\n    </t>\n</templates>\n");
    write(&rig.root, "module_tc/static/src/t/scratch.xml", &scratch_xml("<span/>"));
    fg_start!(rig, odoo, session, events);
    let mut doc = Doc::open(&mut session, &tc(&rig, "scratch.xml"));
    let sev = prop_severity();
    let mut r = Report::default();
    r.check("after non-ASCII text on the line, ranges count UTF-16 units", || {
        doc.set_text(&mut session, &scratch_xml("<span title=\"é日本😀\"/><Card label=\"'a'\" bogus_u=\"1\"/>"));
        expect_reports(&mut session, &doc.path, UNKNOWN_PROP, &[want(span(&doc, "label=\"'a'\" |bogus_u|=\"1\""), sev, m_prop("bogus_u", "Card"))]);
    });
    r.check("an end tag instead of `/>`: the same reports", || {
        doc.set_text(&mut session, &scratch_xml("<Tagged bogus_e=\"1\"></Tagged>"));
        expect_reports(&mut session, &doc.path, UNKNOWN_PROP, &[want(span(&doc, "<Tagged |bogus_e|=\"1\">"), sev, m_prop("bogus_e", "Tagged"))]);
        expect_reports(&mut session, &doc.path, MISSING_PROP, &[want(span(&doc, "<|Tagged| bogus_e=\"1\">"), WARNING, m_missing("title", "Tagged"))]);
    });
    r.check("the text does not parse (an unclosed tag): nothing is reported; repaired, the reports return", || {
        doc.set_text(&mut session, &scratch_xml("<Card label=\"'a'\" bogus_b=\"1\""));
        expect_silent_all(&mut session, &doc.path, &TEMPLATE_CODES);
        doc.set_text(&mut session, &scratch_xml("<Card label=\"'a'\" bogus_b=\"1\"/>"));
        expect_reports(&mut session, &doc.path, UNKNOWN_PROP, &[want(span(&doc, "label=\"'a'\" |bogus_b|=\"1\""), sev, m_prop("bogus_b", "Card"))]);
    });
    r.check("fixed: the reports go", || {
        doc.set_text(&mut session, &scratch_xml("<Card label=\"'a'\"/>"));
        expect_silent_all(&mut session, &doc.path, &TEMPLATE_CODES);
    });
    r.finish("ranges of the reports of props");
}

#[test]
/// `diagnostic_settings` keeps working for the four codes: OLS05082 can be raised to Error, the other three can be disabled.
fn test_g3_settings_of_the_template_codes() {
    let rig = rig(false);
    write_module_tc(&rig.root, owl3());
    fg_start!(rig, odoo, session, events, false, &[], &[
        (UNKNOWN_PROP, odoo_ls_server::core::diagnostics::DiagnosticSetting::Error),
        (MISSING_PROP, odoo_ls_server::core::diagnostics::DiagnosticSetting::Disabled),
        (TAG_NOT_IN_COMPONENTS, odoo_ls_server::core::diagnostics::DiagnosticSetting::Disabled),
        (UNKNOWN_MEMBER, odoo_ls_server::core::diagnostics::DiagnosticSetting::Disabled),
    ]);
    let props = Doc::open(&mut session, &tc(&rig, "props.xml"));
    let host = Doc::open(&mut session, &tc(&rig, "host.xml"));
    let members = Doc::open(&mut session, &tc(&rig, "members.xml"));
    let mut r = Report::default();
    r.check("OLS05082 is an Error with its setting", || {
        expect_reports_on(&mut session, &props.path, UNKNOWN_PROP, props.line("bogus_lit"), &[want(span(&props, "label=\"'a'\" |bogus_lit|=\"1\""), ERROR, m_prop("bogus_lit", "Card"))]);
    });
    r.check("the other three are gone", || {
        expect_silent(&mut session, &props.path, MISSING_PROP);
        expect_silent(&mut session, &host.path, TAG_NOT_IN_COMPONENTS);
        expect_silent(&mut session, &members.path, UNKNOWN_MEMBER);
    });
    r.finish("settings of the template codes");
}

// ———————————————————————————————————————————— G-4: the members ————————————————————————————————————————————————————

fn members_js(owl3: bool) -> String {
    let props = if owl3 { "    props = useProps({ label: t.string().optional() });\n" } else { "    static props = { label: { type: String, optional: true } };\n" };
    let owl_import = if owl3 { "import { Component, t, useProps } from \"@odoo/owl\";" } else { "import { Component } from \"@odoo/owl\";" };
    format!(
        "/** @odoo-module **/
{owl_import}
import {{ patch }} from \"@web/core/utils/patch\";
import {{ Base }} from \"./members_base\";
import {{ Unresolved }} from \"@nowhere/thing\";

export class Members extends Base {{
    static template = \"module_tc.Members\";
{props}    titleText = \"x\";
    items = [];

    get computedValue() {{
        return 1;
    }}

    pick() {{}}
}}

patch(Members.prototype, {{
    patchedMember() {{}},
}});

export class MembersDynamic extends Component {{
    static template = \"module_tc.MembersDynamic\";

    setup() {{
        Object.assign(this, buildState());
    }}
}}

export class MembersUnresolved extends Unresolved {{
    static template = \"module_tc.MembersUnresolved\";
}}

export class MembersShared extends Component {{
    static template = \"module_tc.MembersShared\";
}}

export class MembersSharedSub extends MembersShared {{
    static template = \"module_tc.MembersShared\";

    fromSubclass() {{}}
}}
"
    )
}

fn members_xml() -> String {
    let mm = |n: &str| m(n);
    format!(
        "<templates>
    <t t-name=\"module_tc.Members\">
        <div class=\"o_members\">
            <span t-out=\"{title}\"/>
            <span t-out=\"{typo}\"/>
            <span t-out=\"{nowhere}\"/>
            <span t-out=\"{computed}\"/>
            <span t-out=\"{inherited}\"/>
            <span t-out=\"{patched}\"/>
            <button t-on-click=\"{pick}\">go</button>
            <button t-on-click=\"{bad_handler}\">bad</button>
            <t t-foreach=\"{items}\" t-as=\"item\" t-key=\"item_index\">
                <span t-out=\"item.name\"/>
                <span t-out=\"item_index\"/>
            </t>
            <t t-set=\"local\" t-value=\"1\"/>
            <span t-out=\"local\"/>
            <span t-out=\"props.label\"/>
            <span t-out=\"{env}\"/>
            <span t-out=\"Math.max(1, 2)\"/>
        </div>
    </t>
    <t t-name=\"module_tc.MembersDynamic\">
        <span t-out=\"{dyn}\"/>
    </t>
    <t t-name=\"module_tc.MembersUnresolved\">
        <span t-out=\"{unres}\"/>
    </t>
    <t t-name=\"module_tc.MembersShared\">
        <span t-out=\"{from_sub}\"/>
    </t>
</templates>
",
        title = mm("titleText"),
        typo = mm("titleTxt"),
        nowhere = mm("definedNowhere"),
        computed = mm("computedValue"),
        inherited = mm("baseMember"),
        patched = mm("patchedMember"),
        pick = mm("pick"),
        bad_handler = mm("noSuchHandler"),
        items = mm("items"),
        env = mm("env"),
        from_sub = mm("fromSubclass"),
        dyn = mm("anythingAtAll"),
        unres = mm("whatever"),
    )
}

const MEMBERS_BASE_JS: &str = "/** @odoo-module **/
import { Component } from \"@odoo/owl\";

export class Base extends Component {
    baseMember = 1;
}
";

#[test]
/// G-4: OLS05084 (Info, on the identifier). A name is known when it occurs as a word in the files of the class chain, of a
/// subclass that shares the template, and of the patches of the class (also of another module). Silent for `Object.assign(this,
/// ..)`, a class whose parent does not resolve, the locals of `t-set` and `t-foreach`/`t-as`, `props`, `env`, JS globals.
fn test_g4_unknown_template_member() {
    let rig = rig(false);
    write_module_tc(&rig.root, owl3());
    write(&rig.root, "module_tc/static/src/t/members_base.js", MEMBERS_BASE_JS);
    fg_start!(rig, odoo, session, events);
    let doc = Doc::open(&mut session, &tc(&rig, "members.xml"));
    let mut r = Report::default();
    let info = |snippet: &str, name: &str, owner: &str| want(span(&doc, snippet), INFO, m_member(name, owner));
    r.check("Members: a typo (with its suggestion), a name defined nowhere, a handler that does not exist", || {
        let prefix = if owl3() { "this." } else { "" };
        let at = |name: &str| format!("t-out=\"{prefix}|{name}|\"");
        let on_click = format!("t-on-click=\"{prefix}|noSuchHandler|\"");
        let wants = [
            info(&at("titleTxt"), "titleTxt", "Members").suggests("titleText"),
            info(&at("definedNowhere"), "definedNowhere", "Members"),
            info(&on_click, "noSuchHandler", "Members"),
        ];
        let found: Vec<_> = reports(&mut session, &doc.path, UNKNOWN_MEMBER).into_iter().filter(|d| d.range.start.line < doc.line("module_tc.MembersDynamic")).collect();
        assert_eq!(found.len(), wants.len(), "members reported for Members: {:?}", found.iter().map(|d| (d.message.clone(), d.range.start.line)).collect::<Vec<_>>());
        expect_reports_on(&mut session, &doc.path, UNKNOWN_MEMBER, doc.line("titleTxt"), &wants[0..1]);
        expect_reports_on(&mut session, &doc.path, UNKNOWN_MEMBER, doc.line("definedNowhere"), &wants[1..2]);
        expect_reports_on(&mut session, &doc.path, UNKNOWN_MEMBER, doc.line("noSuchHandler"), &wants[2..3]);
    });
    r.check("known: own state, a getter, a method, an inherited member, a patched one, a handler", || {
        for snippet in ["titleText\"", "computedValue", "baseMember", "patchedMember", "pick\">go"] {
            let line = doc.line(snippet);
            assert!(on_line(&mut session, &doc.path, UNKNOWN_MEMBER, line).is_empty(), "a report on the line of {snippet:?}");
        }
    });
    r.check("known: `t-foreach`/`t-as` locals, `t-set`, `props`, `env`, JS globals", || {
        for snippet in ["item.name", "item_index\"/>", "t-out=\"local\"", "props.label", "Math.max"] {
            let line = doc.line(snippet);
            assert!(on_line(&mut session, &doc.path, UNKNOWN_MEMBER, line).is_empty(), "a report on the line of {snippet:?}");
        }
        let env_line = doc.line(&format!("t-out=\"{}\"", m("env")));
        assert!(on_line(&mut session, &doc.path, UNKNOWN_MEMBER, env_line).is_empty(), "`env` is reported");
    });
    r.check("silent: `Object.assign(this, ..)`, a parent that does not resolve", || {
        for owner in ["MembersDynamic", "MembersUnresolved"] {
            let start = doc.line(&format!("module_tc.{owner}\""));
            assert!(on_line(&mut session, &doc.path, UNKNOWN_MEMBER, start + 1).is_empty(), "{owner} reported a member");
        }
    });
    r.check("a subclass that shares the template: its members count", || {
        let start = doc.line("module_tc.MembersShared\"");
        assert!(on_line(&mut session, &doc.path, UNKNOWN_MEMBER, start + 1).is_empty(), "`fromSubclass` is a member of a subclass with the same template");
    });
    r.check("the file reports nothing of the other three codes", || {
        expect_silent_all(&mut session, &doc.path, &[TAG_NOT_IN_COMPONENTS, UNKNOWN_PROP, MISSING_PROP]);
    });
    r.finish("unknown template member");
}

// ———————————————————————————————————————————— G-5: the refresh ————————————————————————————————————————————————————

fn rf_card_js(owl3: bool, bogus: bool, label_optional: bool) -> String {
    let label = match (owl3, label_optional) {
        (true, false) => "t.string()",
        (true, true) => "t.string().optional()",
        (false, false) => "String",
        (false, true) => "{ type: String, optional: true }",
    };
    let bogus_line = match (owl3, bogus) {
        (_, false) => "",
        (true, true) => "        bogus_rf: t.string().optional(),\n",
        (false, true) => "        bogus_rf: { type: String, optional: true },\n",
    };
    if owl3 {
        format!("/** @odoo-module **/\nimport {{ Component, t, useProps }} from \"@odoo/owl\";\n\nexport class RfCard extends Component {{\n    static template = \"module_tc.RfCard\";\n    props = useProps({{\n        label: {label},\n{bogus_line}    }});\n}}\n")
    } else {
        format!("/** @odoo-module **/\nimport {{ Component }} from \"@odoo/owl\";\n\nexport class RfCard extends Component {{\n    static template = \"module_tc.RfCard\";\n    static props = {{\n        label: {label},\n{bogus_line}    }};\n}}\n")
    }
}

fn rf_host_js(with_extra: bool, with_member: bool) -> String {
    format!(
        "/** @odoo-module **/
import {{ Component }} from \"@odoo/owl\";
import {{ RfCard }} from \"./rf_card\";
import {{ RfExtra }} from \"./rf_extra\";

export class RfHost extends Component {{
    static template = \"module_tc.RfHost\";
    static components = {{ RfCard{} }};
{}}}
",
        if with_extra { ", RfExtra" } else { "" },
        if with_member { "    rfMissing() {}\n" } else { "" }
    )
}

fn rf_host_xml() -> String {
    format!(
        "<templates>
    <t t-name=\"module_tc.RfHost\">
        <div class=\"o_rf\">
            <RfCard label=\"'x'\" bogus_rf=\"1\"/>
            <RfCard/>
            <RfExtra/>
            <span t-out=\"{}\"/>
        </div>
    </t>
</templates>
",
        m("rfMissing")
    )
}

#[test]
/// G-5: the reports of a template follow the files it relied on, the template itself is never touched: a prop added to or
/// removed from the child, a required prop made optional, a component added to or removed from the map of the owner, a member
/// added to the class, a patch file created in another module and deleted again, and the disk changing behind an open editor.
/// A file that stops parsing silences the reports that rest on it, and they come back when it is repaired.
fn test_g5_refresh_when_a_component_file_changes() {
    let rig = rig(false);
    let owl3 = owl3();
    write_module_tc(&rig.root, owl3);
    write(&rig.root, "module_tc/static/src/t/rf_card.js", &rf_card_js(owl3, false, false));
    write(&rig.root, "module_tc/static/src/t/rf_extra.js", &component(owl3, "RfExtra", "", "", ""));
    write(&rig.root, "module_tc/static/src/t/rf_host.js", &rf_host_js(false, false));
    write(&rig.root, "module_tc/static/src/t/rf_host.xml", &rf_host_xml());
    write_module(&rig.root, "module_tc_patch", &["module_tc"], &[]);
    fg_start!(rig, odoo, session, events);
    let host_xml = Doc::open(&mut session, &tc(&rig, "rf_host.xml"));
    let mut card = Doc::open(&mut session, &tc(&rig, "rf_card.js"));
    let mut host_js = Doc::open(&mut session, &tc(&rig, "rf_host.js"));
    let sev = prop_severity();
    let mut r = Report::default();
    // which reports the template has for a state of the files
    let check = |session: &mut SessionInfo, bogus_known: bool, label_optional: bool, extra: bool, member: bool| {
        let mut unknown = vec![];
        if !bogus_known {
            unknown.push(want(span(&host_xml, "<RfCard label=\"'x'\" |bogus_rf|=\"1\"/>"), sev, m_prop("bogus_rf", "RfCard")));
        }
        expect_reports(session, &host_xml.path, UNKNOWN_PROP, &unknown);
        let mut missing = vec![];
        if !label_optional {
            missing.push(want(span(&host_xml, "<|RfCard|/>"), WARNING, m_missing("label", "RfCard")));
        }
        expect_reports(session, &host_xml.path, MISSING_PROP, &missing);
        let mut tags = vec![];
        if !extra {
            tags.push(want(span(&host_xml, "<|RfExtra|/>"), WARNING, m_tag("RfExtra", "RfHost")));
        }
        expect_reports(session, &host_xml.path, TAG_NOT_IN_COMPONENTS, &tags);
        let mut members = vec![];
        if !member {
            members.push(want(span(&host_xml, &format!("t-out=\"{}|rfMissing|\"", if owl3 { "this." } else { "" })), INFO, m_member("rfMissing", "RfHost")));
        }
        expect_reports(session, &host_xml.path, UNKNOWN_MEMBER, &members);
    };
    r.check("start: all four reports", || check(&mut session, false, false, false, false));
    r.check("a prop is added to the child (edited in the editor): OLS05082 goes; removed: it returns", || {
        card.set_text(&mut session, &rf_card_js(owl3, true, false));
        check(&mut session, true, false, false, false);
        assert_eq!(host_xml.text(), host_xml.original(), "the template was touched");
        card.set_text(&mut session, &rf_card_js(owl3, false, false));
        check(&mut session, false, false, false, false);
    });
    r.check("the required prop becomes optional: OLS05083 goes; back: it returns", || {
        card.set_text(&mut session, &rf_card_js(owl3, false, true));
        check(&mut session, false, true, false, false);
        card.set_text(&mut session, &rf_card_js(owl3, false, false));
        check(&mut session, false, false, false, false);
    });
    r.check("the component is added to the map of the owner: OLS05081 goes; removed: it returns", || {
        host_js.set_text(&mut session, &rf_host_js(true, false));
        check(&mut session, false, false, true, false);
        host_js.set_text(&mut session, &rf_host_js(false, false));
        check(&mut session, false, false, false, false);
    });
    r.check("the member is added to the class: OLS05084 goes; removed: it returns", || {
        host_js.set_text(&mut session, &rf_host_js(false, true));
        check(&mut session, false, false, false, true);
        host_js.set_text(&mut session, &rf_host_js(false, false));
        check(&mut session, false, false, false, false);
    });
    r.check("a patch file created in another module adds the member: OLS05084 goes; deleted: it returns", || {
        let patch = rig.root.join("module_tc_patch/static/src/rf_patch.js");
        write(&rig.root, "module_tc_patch/static/src/rf_patch.js", "/** @odoo-module **/
import { patch } from \"@web/core/utils/patch\";
import { RfHost } from \"@module_tc/t/rf_host\";

patch(RfHost.prototype, {
    rfMissing() {},
});
");
        did_create(&mut session, &patch.sanitize());
        check(&mut session, false, false, false, true);
        fs::remove_file(&patch).unwrap();
        did_delete(&mut session, &patch.sanitize());
        check(&mut session, false, false, false, false);
    });
    r.check("the disk changes behind the editor: both directions", || {
        card.close(&mut session);
        let path = rig.root.join("module_tc/static/src/t/rf_card.js");
        fs::write(&path, rf_card_js(owl3, true, true)).unwrap();
        did_change(&mut session, &path.sanitize());
        check(&mut session, true, true, false, false);
        fs::write(&path, rf_card_js(owl3, false, false)).unwrap();
        did_change(&mut session, &path.sanitize());
        check(&mut session, false, false, false, false);
        card = Doc::open(&mut session, &path.sanitize());
    });
    r.check("an edit of a comment in the child changes nothing", || {
        card.reset(&mut session);
        card.set_text(&mut session, &format!("// a comment line\n{}", rf_card_js(owl3, false, false)));
        check(&mut session, false, false, false, false);
        card.set_text(&mut session, &rf_card_js(owl3, false, false));
    });
    r.check("the child stops parsing: its props are not judged; repaired: they return", || {
        card.set_text(&mut session, &format!("{}foo(\n", rf_card_js(owl3, false, false)));
        expect_silent_all(&mut session, &host_xml.path, &[UNKNOWN_PROP, MISSING_PROP]);
        card.set_text(&mut session, &rf_card_js(owl3, false, false));
        check(&mut session, false, false, false, false);
    });
    r.check("the owner stops parsing: nothing is reported for its template; repaired: the reports return", || {
        host_js.set_text(&mut session, &format!("{}foo(\n", rf_host_js(false, false)));
        expect_silent_all(&mut session, &host_xml.path, &[TAG_NOT_IN_COMPONENTS, UNKNOWN_MEMBER]);
        host_js.set_text(&mut session, &rf_host_js(false, false));
        check(&mut session, false, false, false, false);
    });
    r.finish("refresh of the template checks");
}

// ———————————————————————————————————————————— real Odoo ——————————————————————————————————————————————————————————

const REAL_JS: &str = "/** @odoo-module **/
import { Component } from \"@odoo/owl\";
import { Pager } from \"@web/core/pager/pager\";
import { CheckBox } from \"@web/core/checkbox/checkbox\";

export class Real extends Component {
    static template = \"module_tc.Real\";
    static components = { Pager, CheckBox };

    update() {}
}
";

fn real_xml() -> String {
    let update = m("update");
    format!(
        "<templates>
    <t t-name=\"module_tc.Real\">
        <div class=\"o_real\">
            <Pager offset=\"0\" limit=\"80\" total=\"10\" onUpdate=\"{update}\" bogus_real=\"1\"/>
            <Pager offset=\"0\" limit=\"80\"/>
            <Pager offset=\"0\" limit=\"80\" total=\"10\" onUpdate=\"{update}\" isEditable=\"true\" withAccessKey=\"false\"/>
            <CheckBox value=\"true\" disabled=\"false\" onChange=\"{update}\" className=\"'a'\" name=\"'n'\" id=\"'i'\"/>
            <CheckBox bogus_check=\"1\"/>
            <CheckBox t-if=\"true\" t-key=\"1\" t-on-click=\"{update}\">label</CheckBox>
        </div>
    </t>
</templates>
"
    )
}

#[test]
/// The props of real components, read from the sources of Odoo of the version under test (`Pager.props = {..}` in 17.0,
/// `static props` in 18.0, `useProps` in 20.0): the required ones of `Pager` are reported when left out, the optional
/// ones and the ones with a default are not; `CheckBox` has only optional props.
fn test_real_props_of_pager_and_checkbox() {
    let rig = rig(false);
    write_module(&rig.root, "module_tc", &["web"], &[]);
    write(&rig.root, "module_tc/static/src/t/real.js", REAL_JS);
    write(&rig.root, "module_tc/static/src/t/real.xml", &real_xml());
    fg_start!(rig, odoo, session, events);
    let doc = Doc::open(&mut session, &tc(&rig, "real.xml"));
    let sev = prop_severity();
    let mut r = Report::default();
    r.check("an unknown prop of Pager and of CheckBox", || {
        expect_reports(&mut session, &doc.path, UNKNOWN_PROP, &[
            want(span(&doc, &format!("onUpdate=\"{}\" |bogus_real|=\"1\"", m("update"))), sev, m_prop("bogus_real", "Pager")),
            want(span(&doc, "<CheckBox |bogus_check|=\"1\"/>"), sev, m_prop("bogus_check", "CheckBox")),
        ]);
    });
    r.check("the required props of Pager that are left out: one report each, on the tag name", || {
        let line = doc.line("<Pager offset=\"0\" limit=\"80\"/>");
        expect_reports_on(&mut session, &doc.path, MISSING_PROP, line, &[
            want(span(&doc, "<|Pager| offset=\"0\" limit=\"80\"/>"), WARNING, m_missing("total", "Pager")),
            want(span(&doc, "<|Pager| offset=\"0\" limit=\"80\"/>"), WARNING, m_missing("onUpdate", "Pager")),
        ]);
        expect_reports(&mut session, &doc.path, MISSING_PROP, &[
            want(span(&doc, "<|Pager| offset=\"0\" limit=\"80\"/>"), WARNING, m_missing("total", "Pager")),
            want(span(&doc, "<|Pager| offset=\"0\" limit=\"80\"/>"), WARNING, m_missing("onUpdate", "Pager")),
        ]);
    });
    r.check("silent: all props given, the optional ones, `t-` attributes and a body on CheckBox", || {
        for snippet in ["isEditable=", "className=", "t-key=\"1\""] {
            let line = doc.line(snippet);
            for code in [UNKNOWN_PROP, MISSING_PROP, TAG_NOT_IN_COMPONENTS] {
                assert!(on_line(&mut session, &doc.path, code, line).is_empty(), "{code} on the line of {snippet:?}");
            }
        }
        expect_silent_all(&mut session, &doc.path, &[TAG_NOT_IN_COMPONENTS, UNKNOWN_MEMBER]);
    });
    r.finish("real props");
}

/// The templates of `web` (the module itself, of the version under test), outside tests and libraries
fn web_templates() -> Vec<String> {
    let community = std::env::var("COMMUNITY_PATH").expect("COMMUNITY_PATH");
    let root = Path::new(&community).join("addons/web/static/src");
    let mut found = vec![];
    let mut pending = vec![root];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
            if path.is_dir() {
                if name != "tests" && name != "lib" {
                    pending.push(path);
                }
            } else if name.ends_with(".xml") {
                found.push(path.sanitize());
            }
        }
    }
    found.sort();
    found
}

#[test]
/// No false positive in the real templates of `web` (17.0, 18.0 or 20.0): none of the four codes is reported in any of them.
/// A control with a wrong prop in the same session shows that the checks are on at all.
fn test_real_no_report_in_the_templates_of_web() {
    let rig = rig(false);
    write_module(&rig.root, "module_tc", &["web"], &[]);
    write(&rig.root, "module_tc/static/src/t/real.js", REAL_JS);
    write(&rig.root, "module_tc/static/src/t/real.xml", &real_xml());
    fg_start!(rig, odoo, session, events);
    let control = Doc::open(&mut session, &tc(&rig, "real.xml"));
    let templates = web_templates();
    assert!(templates.len() > 100, "only {} templates found in web", templates.len());
    let mut r = Report::default();
    r.check("control: the wrong prop of Pager is reported", || {
        assert_eq!(count(&mut session, &control.path, UNKNOWN_PROP), 2, "the checks are not on");
    });
    r.check("the only reports in the templates of web are the known defects of Odoo of this version", || {
        let known = known_web_reports();
        let mut unexpected: Vec<String> = vec![];
        let mut seen: Vec<String> = vec![];
        let mut found_known: Vec<(&str, &str)> = vec![];
        for path in &templates {
            let doc = Doc::open(&mut session, path);
            for d in diags(&mut session, &doc.path) {
                let code = code_str(&d);
                if !TEMPLATE_CODES.contains(&code.as_str()) {
                    continue;
                }
                let file = path.rsplit("web/static/src/").next().unwrap_or(path).to_string();
                let line = format!("{file}:{} {code} {}", d.range.start.line + 1, d.message);
                seen.push(line.clone());
                let entry = known.iter().find(|(f, name)| *f == file && code == UNKNOWN_MEMBER && d.message.starts_with(&format!("'{name}' is not a member")));
                match entry {
                    Some(entry) => found_known.push(*entry),
                    None => unexpected.push(line),
                }
            }
        }
        assert!(unexpected.is_empty(), "{} reports in the templates of web that are not known defects (all {} reports: {:#?}):\n{}", unexpected.len(), seen.len(), seen, unexpected.join("\n"));
        // two-sided: a known report that is no longer made is a check that was lost
        let lost: Vec<_> = known.iter().filter(|entry| !found_known.contains(entry)).collect();
        assert!(lost.is_empty(), "known reports that are no longer made (a lost check, or a defect that Odoo fixed): {lost:?}");
    });
    r.finish("real templates of web");
}

/// `(file under web/static/src, name)` of the OLS05084 reports that Odoo's own templates of this version deserve: names that
/// no JS of the repository defines. A reviewer checks that each is a real defect of Odoo; one that is not leaves the list.
fn known_web_reports() -> Vec<(&'static str, &'static str)> {
    match crate::registry_support::odoo_major() {
        17 | 18 => vec![
            ("core/commands/command_palette.xml", "isFuzzySearch"),
            ("views/kanban/kanban_header.xml", "tooltip_last"),
        ],
        20 => vec![
            ("core/commands/command_palette.xml", "isFuzzySearch"),
            ("core/tree_editor/tree_editor.xml", "addPadding"),
            ("search/search_bar/offline_search_bar.xml", "onCompositionEnd"),
            ("views/action_helper.xml", "title"),
            ("views/action_helper.xml", "description"),
            ("views/kanban/kanban_header.xml", "tooltip_last"),
        ],
        19 => vec![
            ("core/commands/command_palette.xml", "isFuzzySearch"),
            ("views/action_helper.xml", "title"),
            ("views/action_helper.xml", "description"),
            ("views/kanban/kanban_header.xml", "tooltip_last"),
        ],
        other => panic!("no list of the known reports of web for Odoo {other}"),
    }
}

// ———————————————————————————————————————————— H8 review, finding L1 ————————————————————————————————————————————————

#[test]
/// A static XML file with one template that has no owner component (`t-name="x"`) and owned templates whose `t-name` is written
/// in a valid but unusual way (`t-name = "x"`, or a line break after `=`), and no readable template that has an owner, still gets the reports of the owned ones (OLS05084
/// here), as it did before the scan of template names ran ahead of the parse (docs/work/js-impl/REVIEW-H8.md, L1).
fn test_g4_owned_template_with_spaces_around_t_name_beside_an_ownerless_one() {
    let rig = rig(false);
    write_module(&rig.root, "module_tcl1", &["web"], &[]);
    write(&rig.root, "module_tcl1/static/src/spaced.js", "/** @odoo-module **/
import { Component } from \"@odoo/owl\";

export class Spaced extends Component {
    static template = \"module_tcl1.Spaced\";
}

export class Broken extends Component {
    static template = \"module_tcl1.Broken\";
}
");
    write(&rig.root, "module_tcl1/static/src/spaced.xml", &format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<templates xml:space=\"preserve\">
    <t t-name=\"module_tcl1.Orphan\"><span/></t>
    <t t-name = \"module_tcl1.Spaced\"><span t-esc=\"{}\"/></t>
    <t t-name=
        \"module_tcl1.Broken\"><span t-esc=\"{}\"/></t>
</templates>
", m("nope_spaced"), m("nope_broken")));
    fg_start!(rig, odoo, session, events);
    let doc = Doc::open(&mut session, &rig.path("module_tcl1/static/src/spaced.xml"));
    let mut r = Report::default();
    r.check("each owned template has its OLS05084, whatever the form of its `t-name`", || {
        let prefix = if owl3() { "this." } else { "" };
        let at = |name: &str| format!("t-esc=\"{prefix}|{name}|\"");
        expect_reports(&mut session, &doc.path, UNKNOWN_MEMBER, &[
            want(span(&doc, &at("nope_spaced")), INFO, m_member("nope_spaced", "Spaced")),
            want(span(&doc, &at("nope_broken")), INFO, m_member("nope_broken", "Broken")),
        ]);
    });
    r.finish("owned templates beside an ownerless one");
}

// ————————————— OLS05084 in the template of a subclass: a read of a member in the JS does not define it ——————————————

fn sp_parent_js() -> String {
    component(owl3(), "SpParent", "", "", "")
}

fn sp_patch_js(member: &str) -> String {
    format!("/** @odoo-module **/
import {{ patch }} from \"@web/core/utils/patch\";
import {{ SpParent }} from \"@module_tc/t/sp_parent\";

patch(SpParent.prototype, {{
    {member}() {{}},
}});
")
}

/// The subclass reads `spMember` (`this.spMember()`), assigns `spAssigned`, has a getter `spGetter`, and only reads `spRead`
fn sp_sub_js() -> String {
    format!("{}import {{ SpParent }} from \"./sp_parent\";

export class SpSub extends SpParent {{
    static template = \"module_tc.SpSub\";
    setup() {{
        this.spAssigned = 1;
        this.spMember();
        this.spRead();
        if (this.spRead) {{
            this.spRead.x = 1;
        }}
    }}
    get spGetter() {{
        return 1;
    }}
}}
", header(owl3(), ""))
}

fn sp_xml() -> String {
    let t = |name: &str| format!("t-out=\"{}\"", m(name));
    format!(
        "<templates>
    <t t-name=\"module_tc.SpParent\">
        <div>
            <span class=\"p_member\" {}/>
        </div>
    </t>
    <t t-name=\"module_tc.SpSub\">
        <div>
            <span class=\"s_member\" {}/>
            <span class=\"s_assigned\" {}/>
            <span class=\"s_getter\" {}/>
            <span class=\"s_read\" {}/>
        </div>
    </t>
</templates>
",
        t("spMember"), t("spMember"), t("spAssigned"), t("spGetter"), t("spRead")
    )
}

#[test]
/// OLS05084 in the template of a subclass that has its own template: a read of the member in the JS of the subclass
/// (`this.spMember()`, `this.spRead.x`) does not make it known, a place that may define it does (`this.spAssigned = ..`,
/// `get spGetter`, a patch of the parent). The patch of the parent is edited: the member goes from it and both templates are
/// reported, it comes back and both reports go.
fn test_g4_member_read_in_the_subclass_is_not_defined_by_the_read() {
    let rig = rig(false);
    let owl3 = owl3();
    write_module_tc(&rig.root, owl3);
    write(&rig.root, "module_tc/static/src/t/sp_parent.js", &sp_parent_js());
    write(&rig.root, "module_tc/static/src/t/sp_patch.js", &sp_patch_js("spMember"));
    write(&rig.root, "module_tc/static/src/t/sp_sub.js", &sp_sub_js());
    write(&rig.root, "module_tc/static/src/t/sp.xml", &sp_xml());
    fg_start!(rig, odoo, session, events);
    let xml = Doc::open(&mut session, &tc(&rig, "sp.xml"));
    let mut patch = Doc::open(&mut session, &tc(&rig, "sp_patch.js"));
    let prefix = if owl3 { "this." } else { "" };
    let at = |class: &str, name: &str| want(span(&xml, &format!("class=\"{class}\" t-out=\"{prefix}|{name}|\"")), INFO, m_member(name, if class == "p_member" { "SpParent" } else { "SpSub" }));
    let mut r = Report::default();
    // the reports of the four lines of the subclass, and of the line of the parent
    let check = |session: &mut SessionInfo, member_known: bool| {
        let on = |session: &mut SessionInfo, class: &str, wants: &[Want]| expect_reports_on(session, &xml.path, UNKNOWN_MEMBER, xml.line(class), wants);
        on(session, "p_member", &if member_known { vec![] } else { vec![at("p_member", "spMember")] });
        on(session, "s_member", &if member_known { vec![] } else { vec![at("s_member", "spMember")] });
        on(session, "s_assigned", &[]);
        on(session, "s_getter", &[]);
        // only read in the JS, defined nowhere: reported whatever the patch holds
        on(session, "s_read", &[at("s_read", "spRead")]);
    };
    r.check("the patch defines the member: it is known to both templates", || check(&mut session, true));
    r.check("the member goes from the patch: the template of the subclass is reported like the one of the parent", || {
        patch.set_text(&mut session, &sp_patch_js("spOther"));
        check(&mut session, false);
        assert_eq!(xml.text(), xml.original(), "the template was touched");
    });
    r.check("the member comes back: both reports go", || {
        patch.set_text(&mut session, &sp_patch_js("spMember"));
        check(&mut session, true);
    });
    r.finish("OLS05084 in the template of a subclass");
}

// ——————————— the reports of an XML file are kept while it is typed (no empty publication in between) ————————————————

fn sx_host_js() -> String {
    component(owl3(), "SxHost", "", "", "")
}

fn sx_xml() -> String {
    format!(
        "<templates>
    <t t-name=\"module_tc.SxHost\">
        <div>
            <span class=\"sx_missing\" t-out=\"{}\"/>
        </div>
    </t>
</templates>
",
        m("sxMissing")
    )
}

/// The codes of every publication of the file since the last call, in order
fn published(session: &mut SessionInfo, path: &str) -> Vec<Vec<String>> {
    use lsp_server::Message;
    use lsp_types::notification::{Notification, PublishDiagnostics};
    use lsp_types::PublishDiagnosticsParams;
    let mut all = vec![];
    while let Some(message) = session._consume_message() {
        if let Message::Notification(n) = message && n.method == PublishDiagnostics::METHOD {
            let params: PublishDiagnosticsParams = serde_json::from_value(n.params).unwrap();
            if FileMgr::uri2pathname(params.uri.as_str()) == path {
                all.push(params.diagnostics.iter().map(code_str).collect());
            }
        }
    }
    all
}

#[test]
/// Each didChange of a template that has an OLS05084 publishes the report again without a publication of `[]` between: a
/// client would show it vanish and come back. A syntax error shows only the syntax error (OLS05000), and the repair brings the
/// report back; an empty file shows nothing, and the text again brings it back.
fn test_xml_reports_are_kept_while_the_file_is_typed() {
    let rig = rig(false);
    write_module_tc(&rig.root, owl3());
    write(&rig.root, "module_tc/static/src/t/sx_host.js", &sx_host_js());
    write(&rig.root, "module_tc/static/src/t/sx_host.xml", &sx_xml());
    fg_start!(rig, odoo, session, events);
    let path = tc(&rig, "sx_host.xml");
    let mut doc = Doc::open(&mut session, &path);
    let original = sx_xml();
    let mut r = Report::default();
    let has = |codes: &Vec<String>, code: &str| codes.iter().any(|c| c == code);
    r.check("at start the report is there", || {
        published(&mut session, &path);
        assert_eq!(count(&mut session, &path, UNKNOWN_MEMBER), 1);
    });
    r.check("edits that change nothing but the place: every publication still has the report", || {
        for round in 1..=4 {
            // `round` blank lines after the opening tag move the report
            doc.set_text(&mut session, &original.replacen("<templates>\n", &format!("<templates>\n{}", "\n".repeat(round)), 1));
            let pubs = published(&mut session, &path);
            assert!(!pubs.is_empty(), "round {round}: nothing was published for a moved report");
            for codes in &pubs {
                assert!(has(codes, UNKNOWN_MEMBER), "round {round}: a publication without the report: {pubs:?}");
            }
            assert_eq!(count(&mut session, &path, UNKNOWN_MEMBER), 1, "round {round}");
        }
    });
    r.check("a syntax error: only the syntax error is shown, no report of the last text", || {
        doc.set_text(&mut session, &original.replacen("</div>", "", 1));
        let pubs = published(&mut session, &path);
        assert!(!pubs.is_empty(), "the syntax error was not published");
        for codes in &pubs {
            assert!(!has(codes, UNKNOWN_MEMBER), "a stale template report beside the syntax error: {pubs:?}");
        }
        assert_eq!(pubs.last().unwrap(), &vec!["OLS05000".to_string()], "the last publication: {pubs:?}");
        let now: Vec<String> = diags(&mut session, &path).iter().map(code_str).collect();
        assert_eq!(now, ["OLS05000"]);
    });
    r.check("the syntax error is fixed: the report is back and the syntax error is gone", || {
        doc.set_text(&mut session, &original);
        let pubs = published(&mut session, &path);
        assert!(!pubs.is_empty(), "the repair was not published");
        let last = pubs.last().unwrap();
        assert!(has(last, UNKNOWN_MEMBER) && !has(last, "OLS05000"), "the last publication: {pubs:?}");
        assert_eq!(count(&mut session, &path, UNKNOWN_MEMBER), 1);
    });
    r.check("an empty file shows nothing; the text again brings the report back", || {
        doc.set_text(&mut session, "");
        let pubs = published(&mut session, &path);
        for codes in &pubs {
            assert!(!has(codes, UNKNOWN_MEMBER), "a stale template report for an empty file: {pubs:?}");
        }
        assert!(diags(&mut session, &path).is_empty(), "an empty file has reports");
        doc.set_text(&mut session, &original);
        let pubs = published(&mut session, &path);
        assert!(pubs.last().is_some_and(|codes| has(codes, UNKNOWN_MEMBER)), "{pubs:?}");
    });
    r.finish("the reports of an XML file while it is typed");
}

// ———————— OLS05084: destructuring targets and a method after a comment that ends with a period are definitions ————————

const SD_DEFINED: [&str; 5] = ["sdArr1", "sdArr2", "sdObj", "sdLeaf", "sdComment"];
const SD_READ: [&str; 4] = ["sdReadCall", "sdReadArray", "sdReadObject", "sdReadTemplate"];

fn sd_sub_js() -> String {
    format!("{}import {{ SpParent }} from \"./sp_parent\";

export class SdSub extends SpParent {{
    static template = \"module_tc.SdSub\";
    async setup() {{
        [this.sdArr1, this.sdArr2] = await this.load();
        ({{ k: this.sdObj, j: this.sdNest.sdLeaf }} = await this.load());
        this.show(this.sdReadCall, 1);
        return [this.sdReadArray];
    }}
    other() {{
        const a = {{ a: this.sdReadObject }};
        return a + `${{this.sdReadTemplate}}`;
    }}
    // Some sentence.
    sdComment() {{}}
}}
", header(owl3(), ""))
}

fn sd_xml() -> String {
    let rows: String = SD_DEFINED.iter().chain(SD_READ.iter())
        .map(|n| format!("            <span class=\"{n}_c\" t-out=\"{}\"/>\n", m(n))).collect();
    format!("<templates>\n    <t t-name=\"module_tc.SdSub\">\n        <div>\n{rows}        </div>\n    </t>\n</templates>\n")
}

#[test]
/// A member that the JS of the subclass assigns through a destructuring pattern (`[this.m, this.n] = ..`,
/// `({ k: this.m, j: this.x.y } = ..)`) or defines as a method after a comment line that ends with a period is known: its
/// template is silent. A member that the JS only reads (`foo(this.m, x)`, `return [this.m]`, `{ a: this.m }`, a template
/// literal) is reported.
fn test_g4_destructuring_targets_define_members_and_reads_do_not() {
    let rig = rig(false);
    write_module_tc(&rig.root, owl3());
    write(&rig.root, "module_tc/static/src/t/sp_parent.js", &sp_parent_js());
    write(&rig.root, "module_tc/static/src/t/sd_sub.js", &sd_sub_js());
    write(&rig.root, "module_tc/static/src/t/sd.xml", &sd_xml());
    fg_start!(rig, odoo, session, events);
    let xml = Doc::open(&mut session, &tc(&rig, "sd.xml"));
    let prefix = if owl3() { "this." } else { "" };
    let mut r = Report::default();
    for name in SD_DEFINED {
        r.check(format!("{name} is defined: silent"), || {
            expect_reports_on(&mut session, &xml.path, UNKNOWN_MEMBER, xml.line(&format!("{name}_c")), &[]);
        });
    }
    for name in SD_READ {
        r.check(format!("{name} is only read: reported"), || {
            let wants = [want(span(&xml, &format!("class=\"{name}_c\" t-out=\"{prefix}|{name}|\"")), INFO, m_member(name, "SdSub"))];
            expect_reports_on(&mut session, &xml.path, UNKNOWN_MEMBER, xml.line(&format!("{name}_c")), &wants);
        });
    }
    r.finish("definitions and reads of members in the subclass");
}
