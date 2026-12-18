//! Packages F and G of the JS work (docs/work/js-impl/DESIGN-FG.md): the seven diagnostics made from the server's own
//! index, F-1 to F-4 and F-10 and G-1 to G-5.
//!
//! * `test_f1_*`: the lookup of a key that no loaded module registers (`modules_scope = "dependencies"`);
//! * `test_f2_*`: OLS05079, OLS05080 in XML, and the silences of section 2;
//! * `test_f3_*`: OLS06004 in JS;
//! * `test_f4_*`: a report appears and disappears when another file changes, the file that holds it untouched;
//! * `test_f10_*`: TypeScript's noise in a `// @ts-check` file;
//! * `test_g1_*` to `test_g5_*`: OLS05081 to OLS05084 and the way props and components are read;
//! * `test_diag_*`: what holds for all seven codes (a code turned off, text that does not parse, files outside the
//!   workspace).
//!
//! The silences matter more than the reports: every condition of "always silent" and of each code has a case. Nothing is
//! reported by TypeScript, so these sessions run without it (one test asks for it, to show that it has no influence).
//! Codes are strings, so the crate compiles before the codes exist; if a code is renumbered, change the constants.
//!
//! The addons are written into temporary roots: `module_dg` (F: views, JS that registers and uses keys), `module_gc`
//! (G: components and their templates), and the modules each case adds. Nothing is written into an Odoo tree.
#![allow(dead_code)]

use std::fs;
use std::path::Path;
use std::time::Duration;

use lsp_types::{
    CreateFilesParams, DeleteFilesParams, DidChangeWatchedFilesParams, FileChangeType, FileCreate, FileDelete, FileEvent,
};
use odoo_ls_server::core::diagnostics::DiagnosticSetting;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common;
use crate::fg_support::*;
use crate::js_owl_helpers::edit::*;
use crate::registry_support::{loaded, span};

// ———————————————————————————————————————————————— the codes ————————————————————————————————————————————————————

const UNKNOWN_WIDGET: &str = "OLS05079";
const UNKNOWN_VIEW_CLASS: &str = "OLS05080";
const UNKNOWN_SERVICE: &str = "OLS06004";
const TAG_NOT_IN_COMPONENTS: &str = "OLS05081";
const UNKNOWN_PROP: &str = "OLS05082";
const MISSING_PROP: &str = "OLS05083";
const UNKNOWN_MEMBER: &str = "OLS05084";

const ALL_CODES: [&str; 7] = [UNKNOWN_WIDGET, UNKNOWN_VIEW_CLASS, UNKNOWN_SERVICE, TAG_NOT_IN_COMPONENTS, UNKNOWN_PROP, MISSING_PROP, UNKNOWN_MEMBER];

fn m_widget(name: &str) -> String {
    format!("Unknown widget '{name}'")
}
fn m_class(name: &str) -> String {
    format!("Unknown view class '{name}' (js_class)")
}
fn m_service(name: &str) -> String {
    format!("Unknown service '{name}'")
}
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

/// OLS05082 is a Warning in Owl 2 and Info in Owl 3
fn prop_severity() -> lsp_types::DiagnosticSeverity {
    if owl3() { INFO } else { WARNING }
}

// ———————————————————————————————————————————————— F: module_dg ————————————————————————————————————————————————————

const DG_MODEL_PY: &str = "from odoo import fields, models


class DgThing(models.Model):
    _name = 'dg.thing'
    _description = 'Dg thing'

    name = fields.Char()
    amount = fields.Float()
    count = fields.Integer()
";

const DG_REGS_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

const field = {};
registry.category("fields").add("dg_badge", field);
registry.category("fields").add("list.dg_listonly", field);
registry.category("fields").add("form.dg_formonly", field);
registry.category("fields").add("dg_view.dg_inview", field);
registry.category("fields").add("kanban.dg_tile", field);
registry.category("fields").add("card.dg_tile", field);
registry.category("formatters").add("dg_money", (value) => String(value));
registry.category("views").add("dg_view", {});
registry.category("view_widgets").add("dg_view_widget", {});
registry.category("services").add("dg_alpha", { start() { return {}; } });
"#;

const DG_TESTS_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("fields").add("dg_test_only", {});
registry.category("services").add("dg_test_svc", { start() { return {}; } });
"#;

const DG_FAR_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("fields").add("dg_far_widget", {});
registry.category("services").add("dg_far_svc", { start() { return {}; } });
"#;

fn dg_views_xml(major: u32) -> String {
    let kanban_template = if major >= 20 { "card" } else { "kanban-box" };
    format!(
        r#"<odoo>
    <record id="dg_form" model="ir.ui.view">
        <field name="name">dg.form</field>
        <field name="model">dg.thing</field>
        <field name="arch" type="xml">
            <form js_class="dg_nope_class">
                <field name="name" string="f1-typo" widget="many2one_avatr"/>
                <field name="name" string="f1-ok" widget="many2one_avatar"/>
                <field name="count" string="f1-empty" widget=""/>
                <field name="name" string="f1-listonly" widget="dg_listonly"/>
                <field name="name" string="f1-inview" widget="dg_inview"/>
                <field name="name" string="f1-far" widget="dg_far_widget"/>
                <field name="name" string="f1-test" widget="dg_test_only"/>
                <field name="name" string="f1-unknown" widget="dg_form_unknown"/>
                <field name="name" string="f1-formonly" widget="dg_formonly"/>
                <widget name="dg_nope_widget"/>
                <widget name="dg_view_widget"/>
                <widget name="dg_badge"/>
                <widget name=""/>
            </form>
        </field>
    </record>

    <record id="dg_form_js" model="ir.ui.view">
        <field name="name">dg.form.js</field>
        <field name="model">dg.thing</field>
        <field name="arch" type="xml">
            <form js_class="dg_view">
                <field name="name" string="f2-inview" widget="dg_inview"/>
                <field name="name" string="f2-formonly" widget="dg_formonly"/>
                <field name="name" string="f2-listonly" widget="dg_listonly"/>
            </form>
        </field>
    </record>

    <record id="dg_form_empty_class" model="ir.ui.view">
        <field name="name">dg.form.empty.class</field>
        <field name="model">dg.thing</field>
        <field name="arch" type="xml">
            <form js_class="">
                <field name="name" string="f3-badge" widget="dg_badge"/>
            </form>
        </field>
    </record>

    <record id="dg_tree" model="ir.ui.view">
        <field name="name">dg.tree</field>
        <field name="model">dg.thing</field>
        <field name="arch" type="xml">
            <tree js_class="dg_tree_nope">
                <field name="name" string="t-listonly" widget="dg_listonly"/>
                <field name="name" string="t-formonly" widget="dg_formonly"/>
                <field name="name" string="t-badge" widget="dg_badge"/>
                <field name="name" string="t-money" widget="dg_money"/>
            </tree>
        </field>
    </record>

    <record id="dg_kanban" model="ir.ui.view">
        <field name="name">dg.kanban</field>
        <field name="model">dg.thing</field>
        <field name="arch" type="xml">
            <kanban>
                <templates>
                    <t t-name="{kanban_template}">
                        <field name="name" string="k-tile" widget="dg_tile"/>
                        <field name="name" string="k-listonly" widget="dg_listonly"/>
                    </t>
                </templates>
            </kanban>
        </field>
    </record>

    <record id="dg_pivot" model="ir.ui.view">
        <field name="name">dg.pivot</field>
        <field name="model">dg.thing</field>
        <field name="arch" type="xml">
            <pivot>
                <field name="amount" string="p-money" widget="dg_money" type="measure"/>
                <field name="count" string="p-badge" widget="dg_badge"/>
            </pivot>
        </field>
    </record>

    <record id="dg_graph" model="ir.ui.view">
        <field name="name">dg.graph</field>
        <field name="model">dg.thing</field>
        <field name="arch" type="xml">
            <graph>
                <field name="amount" string="g-money" widget="dg_money"/>
                <field name="count" string="g-formonly" widget="dg_formonly"/>
            </graph>
        </field>
    </record>

    <record id="dg_action_client" model="ir.actions.client">
        <field name="name">Dg</field>
        <field name="tag">dg_unknown_action</field>
    </record>

    <template id="dg_public_page">
        <owl-component name="DgNoSuchComponent"/>
        <span t-options='{{"widget": "dg_nothing_in_options"}}'/>
    </template>
</odoo>
"#
    )
}

const DG_EXT_XML: &str = r#"<odoo>
    <record id="dg_form_ext" model="ir.ui.view">
        <field name="name">dg.form.ext</field>
        <field name="model">dg.thing</field>
        <field name="inherit_id" ref="dg_form"/>
        <field name="arch" type="xml">
            <xpath expr="//field[@name='amount']" position="after">
                <field name="count" string="x-listonly" widget="dg_listonly"/>
                <field name="count" string="x-formonly" widget="dg_formonly"/>
                <field name="count" string="x-typo" widget="dg_typo_ext"/>
                <field name="count" string="x-empty" widget=""/>
            </xpath>
            <xpath expr="//field[@name='count']" position="attributes">
                <attribute name="widget">dg_attr_nope</attribute>
            </xpath>
            <xpath expr="//field[@name='name']" position="attributes">
                <attribute name="widget">dg_view_widget</attribute>
            </xpath>
            <xpath expr="//field[@name='amount']" position="attributes">
                <attribute name="widget"></attribute>
            </xpath>
            <xpath expr="//form" position="attributes">
                <attribute name="js_class">dg_attr_class_nope</attribute>
            </xpath>
            <xpath expr="//form" position="attributes">
                <attribute name="js_class">dg_view</attribute>
            </xpath>
        </field>
    </record>

    <record id="dg_orphan_ext" model="ir.ui.view">
        <field name="name">dg.orphan.ext</field>
        <field name="model">dg.thing</field>
        <field name="inherit_id" ref="web.dg_no_such_view"/>
        <field name="arch" type="xml">
            <xpath expr="//field[@name='name']" position="after">
                <field name="count" string="o-listonly" widget="dg_listonly"/>
                <field name="count" string="o-formonly" widget="dg_formonly"/>
                <field name="count" string="o-money" widget="dg_money"/>
                <field name="count" string="o-typo" widget="dg_typo_orphan"/>
            </xpath>
        </field>
    </record>
</odoo>
"#;

const DG_USES_JS: &str = r#"/** @odoo-module **/
import { useService } from "@web/core/utils/hooks";

export function useThem(name) {
    this.a = useService("notificaton");
    this.b = useService("notification");
    this.c = useService("dg_alpha");
    this.d = useService("dg_test_svc");
    this.e = useService("dg_far_svc");
    this.f = this.env.services.dg_nope_env;
    this.g = getService("dg_nope_get");
    this.h = useService(name);
    this.i = useService(`dg_${name}`);
    this.j = useService("");
    this.k = useService("dg_nope_service");
}

export const dgConsumer = {
    dependencies: ["dg_alpha", "dg_nope_dep"],
    start(env, deps) {
        return {};
    },
};

export class DgPlugin {
    static dependencies = ["dg_nope_plugin"];
}
"#;

const DG_USES_IN_TESTS_JS: &str = r#"/** @odoo-module **/
import { useService } from "@web/core/utils/hooks";

export function useInTests() {
    return useService("dg_nope_in_tests");
}
"#;

const DG_USES_IN_LIB_JS: &str = r#"/** @odoo-module **/
import { useService } from "@web/core/utils/hooks";

export function useInLib() {
    return useService("dg_nope_in_lib");
}
"#;

const DG_VIEWS_BROKEN_XML: &str = r#"<odoo>
    <record id="dg_broken" model="ir.ui.view">
        <field name="name">dg.broken</field>
        <field name="model">dg.thing</field>
        <field name="arch" type="xml">
            <form js_class="dg_nope_broken">
                <field name="name" string="b-typo" widget="dg_typo_broken"/>
            </form
        </field>
    </record>
</odoo>
"#;

const DG_USES_BROKEN_JS: &str = r#"/** @odoo-module **/
import { useService } from "@web/core/utils/hooks";

export function useBroken() {
    useService("dg_nope_broken");
    foo(
}
"#;

/// `module_dg`, `module_dg_far` (outside its closure)
fn write_f(root: &Path, major: u32) {
    write_module(root, "module_dg", &["web"], &["views/dg_views.xml", "views/dg_ext.xml"]);
    write(root, "module_dg/__init__.py", "from . import models\n");
    write(root, "module_dg/models/__init__.py", "from . import dg_thing\n");
    write(root, "module_dg/models/dg_thing.py", DG_MODEL_PY);
    write(root, "module_dg/views/dg_views.xml", &dg_views_xml(major));
    write(root, "module_dg/views/dg_ext.xml", DG_EXT_XML);
    write(root, "module_dg/static/src/regs.js", DG_REGS_JS);
    write(root, "module_dg/static/src/uses.js", DG_USES_JS);
    write(root, "module_dg/static/tests/regs_tests.js", DG_TESTS_JS);
    write(root, "module_dg/static/tests/uses_tests.js", DG_USES_IN_TESTS_JS);
    write(root, "module_dg/static/lib/uses_lib.js", DG_USES_IN_LIB_JS);
    write_module(root, "module_dg_far", &["web"], &[]);
    write(root, "module_dg_far/static/src/far.js", DG_FAR_JS);
}

fn dg(rig: &crate::registry_support::Rig, relative: &str) -> String {
    rig.path(&format!("module_dg/{relative}"))
}

/// The OLS05079 and OLS05080 reports of `views/dg_views.xml` that the design expects
fn views_wants(doc: &Doc) -> (Vec<Want>, Vec<Want>) {
    let widget = |snippet: &str, name: &str| want(span(doc, snippet), WARNING, m_widget(name));
    let class = |snippet: &str, name: &str| want(span(doc, snippet), WARNING, m_class(name));
    let widgets = vec![
        widget("string=\"f1-typo\" widget=\"|many2one_avatr|\"", "many2one_avatr").suggests("many2one_avatar"),
        widget("string=\"f1-listonly\" widget=\"|dg_listonly|\"", "dg_listonly"),
        widget("string=\"f1-inview\" widget=\"|dg_inview|\"", "dg_inview"),
        widget("string=\"f1-unknown\" widget=\"|dg_form_unknown|\"", "dg_form_unknown"),
        widget("<widget name=\"|dg_nope_widget|\"/>", "dg_nope_widget"),
        widget("<widget name=\"|dg_badge|\"/>", "dg_badge"),
        widget("string=\"f2-listonly\" widget=\"|dg_listonly|\"", "dg_listonly"),
        widget("string=\"t-formonly\" widget=\"|dg_formonly|\"", "dg_formonly"),
        widget("string=\"t-money\" widget=\"|dg_money|\"", "dg_money"),
        widget("string=\"k-listonly\" widget=\"|dg_listonly|\"", "dg_listonly"),
        widget("string=\"p-badge\" widget=\"|dg_badge|\"", "dg_badge"),
        widget("string=\"g-formonly\" widget=\"|dg_formonly|\"", "dg_formonly"),
    ];
    let classes = vec![
        class("<form js_class=\"|dg_nope_class|\">", "dg_nope_class"),
        class("<tree js_class=\"|dg_tree_nope|\">", "dg_tree_nope"),
    ];
    (widgets, classes)
}

/// The same for `views/dg_ext.xml`
fn ext_wants(doc: &Doc) -> (Vec<Want>, Vec<Want>) {
    let widget = |snippet: &str, name: &str| want(span(doc, snippet), WARNING, m_widget(name));
    let widgets = vec![
        // the view it extends is a form: `list.dg_listonly` is no answer for it
        widget("string=\"x-listonly\" widget=\"|dg_listonly|\"", "dg_listonly"),
        widget("string=\"x-typo\" widget=\"|dg_typo_ext|\"", "dg_typo_ext"),
        widget("<attribute name=\"widget\">|dg_attr_nope|</attribute>", "dg_attr_nope"),
        // an extension whose view cannot be found: any prefix counts, only the typo is reported
        widget("string=\"o-typo\" widget=\"|dg_typo_orphan|\"", "dg_typo_orphan"),
    ];
    let classes = vec![want(span(doc, "<attribute name=\"js_class\">|dg_attr_class_nope|</attribute>"), WARNING, m_class("dg_attr_class_nope"))];
    (widgets, classes)
}

// ———————————————————————————————————————————————— F-1 ————————————————————————————————————————————————————————————

const UNL_B_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("fields").add("dg_unl_foo", {});
registry.category("services").add("dg_unl_svc", { start() { return {}; } });
"#;

const UNL_B_TESTS_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("fields").add("dg_unl_test_key", {});
"#;

const UNL_C_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

function makeName() {
    return "dg_unl_made";
}
registry.category("view_widgets").add(makeName(), {});
"#;

const UNL_VIEWS_XML: &str = r#"<odoo>
    <record id="dg_unl_form" model="ir.ui.view">
        <field name="name">dg.unl.form</field>
        <field name="model">dg.unl</field>
        <field name="arch" type="xml">
            <form>
                <field name="name" string="u-foo" widget="dg_unl_foo"/>
                <field name="name" string="u-fooo" widget="dg_unl_fooo"/>
                <field name="name" string="u-test" widget="dg_unl_test_key"/>
                <field name="name" string="u-moved" widget="dg_unl_moved"/>
                <widget name="dg_unl_widget"/>
            </form>
        </field>
    </record>
</odoo>
"#;

const UNL_USES_JS: &str = r#"/** @odoo-module **/
import { useService } from "@web/core/utils/hooks";

export function useUnloaded() {
    useService("dg_unl_svc");
    useService("dg_unl_svc_typo");
}
"#;

#[test]
/// F-1: with `modules_scope = "dependencies"` the key of a module that is not loaded is known (its JS is read once,
/// without loading it), a typo is unknown, a computed `.add(name, ..)` makes the category impossible to judge, and a key
/// that a file of the unloaded module stops registering is unknown after the file event.
fn test_f1_known_keys_of_unloaded_modules() {
    let rig = rig(false);
    write_module(&rig.root, "module_dg_unl", &["web"], &["views/unl_views.xml"]);
    write(&rig.root, "module_dg_unl/__init__.py", "");
    write(&rig.root, "module_dg_unl/views/unl_views.xml", UNL_VIEWS_XML);
    write(&rig.root, "module_dg_unl/static/src/uses.js", UNL_USES_JS);
    let (_far_temp, far) = extra_root();
    write_module(&far, "module_dg_unl_b", &["web"], &[]);
    write(&far, "module_dg_unl_b/static/src/b.js", UNL_B_JS);
    write(&far, "module_dg_unl_b/static/tests/b_tests.js", UNL_B_TESTS_JS);
    write_module(&far, "module_dg_unl_c", &["web"], &[]);
    write(&far, "module_dg_unl_c/static/src/c.js", UNL_C_JS);
    fg_start!(rig, odoo, session, events, true, &[far.as_path()], &[]);
    let views = Doc::unopened(&rig.path("module_dg_unl/views/unl_views.xml"));
    let uses = Doc::unopened(&rig.path("module_dg_unl/static/src/uses.js"));
    let mut r = Report::default();
    r.check("start: the closure of the workspace module only", || {
        assert!(loaded(&session, "module_dg_unl") && loaded(&session, "web"), "the module and web are loaded");
        for name in ["module_dg_unl_b", "module_dg_unl_c"] {
            assert!(!loaded(&session, name), "{name} is loaded at start");
        }
    });
    r.check("a key of a module that is not loaded is known", || {
        expect_reports(&mut session, &views.path, UNKNOWN_WIDGET, &[
            want(span(&views, "string=\"u-fooo\" widget=\"|dg_unl_fooo|\""), WARNING, m_widget("dg_unl_fooo")).suggests("dg_unl_foo"),
            want(span(&views, "string=\"u-moved\" widget=\"|dg_unl_moved|\""), WARNING, m_widget("dg_unl_moved")),
        ]);
    });
    r.check("a key of a test file of that module is known too", || {
        let found = reports(&mut session, &views.path, UNKNOWN_WIDGET);
        assert!(!found.iter().any(|d| d.message == m_widget("dg_unl_test_key")), "dg_unl_test_key is reported: {found:?}");
    });
    r.check("a service of a module that is not loaded is known, a typo is not", || {
        expect_reports(&mut session, &uses.path, UNKNOWN_SERVICE, &[
            want(span(&uses, "useService(\"|dg_unl_svc_typo|\")"), WARNING, m_service("dg_unl_svc_typo")).suggests("dg_unl_svc"),
        ]);
    });
    r.check("a category with a computed key in a module that is not loaded cannot be judged: silent", || {
        expect_silent(&mut session, &views.path, UNKNOWN_VIEW_CLASS);
        let found = reports(&mut session, &views.path, UNKNOWN_WIDGET);
        assert!(!found.iter().any(|d| d.message == m_widget("dg_unl_widget")), "<widget name> of an open category is reported: {found:?}");
    });
    r.check("reading the files loaded no module", || {
        for name in ["module_dg_unl_b", "module_dg_unl_c"] {
            assert!(!loaded(&session, name), "{name} was loaded by the lookup of a key");
        }
    });
    r.check("a file of the unloaded module changes on the disk: its old key is unknown, its new key known", || {
        let path = far.join("module_dg_unl_b/static/src/b.js");
        let moved = UNL_B_JS.replace("dg_unl_foo", "dg_unl_moved");
        fs::write(&path, moved).unwrap();
        Odoo::handle_did_change_watched_files(&mut session, DidChangeWatchedFilesParams {
            changes: vec![FileEvent { uri: FileMgr::pathname2uri(&path.sanitize()), typ: FileChangeType::CHANGED }],
        });
        expect_reports(&mut session, &views.path, UNKNOWN_WIDGET, &[
            want(span(&views, "string=\"u-foo\" widget=\"|dg_unl_foo|\""), WARNING, m_widget("dg_unl_foo")),
            want(span(&views, "string=\"u-fooo\" widget=\"|dg_unl_fooo|\""), WARNING, m_widget("dg_unl_fooo")),
        ]);
        assert!(!loaded(&session, "module_dg_unl_b"), "the file event loaded module_dg_unl_b");
    });
    r.finish("keys of modules that are not loaded");
}

// ———————————————————————————————————————————————— F-2 ————————————————————————————————————————————————————————————

#[test]
/// F-2: OLS05079 on the value of `widget` (and of `<widget name>`), OLS05080 on `js_class`, with the severity, range,
/// message and suggestion of the design; the lookup by view type (`<js_class>.<key>`, `<view>.<key>`, `<key>`;
/// `formatters` for pivot and graph; tree is list; an extension takes the view it extends); a key registered by a test
/// file or by a module outside the closure is known; empty values, client action tags, `t-options` and `owl-component`
/// are left alone.
fn test_f2_unknown_widget_and_view_class() {
    let rig = rig(false);
    write_f(&rig.root, rig.major);
    fg_start!(rig, odoo, session, events);
    let views = Doc::unopened(&dg(&rig, "views/dg_views.xml"));
    let ext = Doc::unopened(&dg(&rig, "views/dg_ext.xml"));
    let mut r = Report::default();
    let (widgets, classes) = views_wants(&views);
    r.check("OLS05079 in the views: exactly these, with severity, range, message and the closest name", || {
        expect_reports(&mut session, &views.path, UNKNOWN_WIDGET, &widgets);
    });
    r.check("OLS05080 in the views: on the value of js_class", || {
        expect_reports(&mut session, &views.path, UNKNOWN_VIEW_CLASS, &classes);
    });
    let (ext_widgets, ext_classes) = ext_wants(&ext);
    r.check("OLS05079 in the extensions: `<attribute name=\"widget\">` too, by the view it extends", || {
        expect_reports(&mut session, &ext.path, UNKNOWN_WIDGET, &ext_widgets);
    });
    r.check("OLS05080 in the extensions: `<attribute name=\"js_class\">`", || {
        expect_reports(&mut session, &ext.path, UNKNOWN_VIEW_CLASS, &ext_classes);
    });
    r.check("silent: a real widget of Odoo, an empty value, a view widget in `<attribute name=\"widget\">`", || {
        let found = reports(&mut session, &views.path, UNKNOWN_WIDGET);
        for name in ["many2one_avatar", ""] {
            assert!(!found.iter().any(|d| d.message == m_widget(name)), "{name:?} is reported");
        }
        let found = reports(&mut session, &ext.path, UNKNOWN_WIDGET);
        assert!(!found.iter().any(|d| d.message == m_widget("dg_view_widget") || d.message == m_widget("")), "reports {found:?}");
    });
    r.check("silent: a key that only a test file registers, a key of a module outside the closure", || {
        let found = reports(&mut session, &views.path, UNKNOWN_WIDGET);
        for name in ["dg_test_only", "dg_far_widget"] {
            assert!(!found.iter().any(|d| d.message == m_widget(name)), "{name} is reported");
        }
    });
    r.check("silent: `<js_class>.<key>`, `form.<key>`, kanban and card tiles, list keys in a tree", || {
        let found = reports(&mut session, &views.path, UNKNOWN_WIDGET);
        for snippet in ["string=\"f2-inview\" widget=\"|dg_inview|\"", "string=\"f2-formonly\" widget=\"|dg_formonly|\"", "string=\"k-tile\" widget=\"|dg_tile|\"", "string=\"t-listonly\" widget=\"|dg_listonly|\"", "string=\"p-money\" widget=\"|dg_money|\"", "string=\"g-money\" widget=\"|dg_money|\""] {
            let range = span(&views, snippet);
            assert!(!found.iter().any(|d| d.range == range), "the value at {snippet:?} is reported");
        }
    });
    r.check("left out by the design: client action tag, t-options, owl-component", || {
        let found = diags(&mut session, &views.path);
        for d in found.iter().filter(|d| code_str(d) == UNKNOWN_WIDGET || code_str(d) == UNKNOWN_VIEW_CLASS) {
            for noise in ["dg_unknown_action", "dg_nothing_in_options", "DgNoSuchComponent"] {
                assert!(!d.message.contains(noise), "{noise} is reported: {}", d.message);
            }
        }
    });
    r.check("OLS05079 is no OLS05080 and the other five codes are not made by these files", || {
        expect_silent_all(&mut session, &views.path, &[UNKNOWN_SERVICE, TAG_NOT_IN_COMPONENTS, UNKNOWN_PROP, MISSING_PROP, UNKNOWN_MEMBER]);
    });
    r.finish("unknown widget and view class");
}

#[test]
/// Section 2, open categories: a computed `.add(name, ..)` outside `static/tests` makes the category impossible to judge, one in
/// `static/tests` does not; the other categories are judged as before.
fn test_f2_open_category_is_silent() {
    let rig = rig(false);
    write_module(&rig.root, "module_dg_open", &["web"], &["views/open_views.xml"]);
    write(&rig.root, "module_dg_open/__init__.py", "");
    write(&rig.root, "module_dg_open/static/src/open.js", UNL_C_JS);
    write(&rig.root, "module_dg_open/static/tests/open_tests.js", r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

function testKey() {
    return "dg_o_test_made";
}
registry.category("fields").add(testKey(), {});
"#);
    write(&rig.root, "module_dg_open/views/open_views.xml", r#"<odoo>
    <record id="dg_open_form" model="ir.ui.view">
        <field name="name">dg.open.form</field>
        <field name="model">dg.thing</field>
        <field name="arch" type="xml">
            <form>
                <field name="name" string="o-field" widget="dg_o_unknown_field"/>
                <widget name="dg_o_unknown_widget"/>
            </form>
        </field>
    </record>
    <record id="dg_open_pivot" model="ir.ui.view">
        <field name="name">dg.open.pivot</field>
        <field name="model">dg.thing</field>
        <field name="arch" type="xml">
            <pivot>
                <field name="amount" string="o-formatter" widget="dg_o_unknown_formatter"/>
            </pivot>
        </field>
    </record>
</odoo>
"#);
    fg_start!(rig, odoo, session, events);
    let views = Doc::unopened(&rig.path("module_dg_open/views/open_views.xml"));
    let mut r = Report::default();
    r.check("the category `view_widgets` has a computed key: `<widget name>` is silent", || {
        let found = reports(&mut session, &views.path, UNKNOWN_WIDGET);
        assert!(!found.iter().any(|d| d.message == m_widget("dg_o_unknown_widget")), "reported: {found:?}");
    });
    r.check("a computed key in static/tests does not open `fields`; `formatters` is closed: both reported", || {
        expect_reports(&mut session, &views.path, UNKNOWN_WIDGET, &[
            want(span(&views, "string=\"o-field\" widget=\"|dg_o_unknown_field|\""), WARNING, m_widget("dg_o_unknown_field")),
            want(span(&views, "string=\"o-formatter\" widget=\"|dg_o_unknown_formatter|\""), WARNING, m_widget("dg_o_unknown_formatter")),
        ]);
    });
    r.finish("open categories");
}

#[test]
/// Section 2 (3): a file of a module outside the workspace is silent until the editor opens it, then it reports.
fn test_diag_outside_workspace_only_when_open() {
    let rig = rig(false);
    write_f(&rig.root, rig.major);
    let (_outside_temp, outside) = extra_root();
    write_module(&outside, "module_dg_out", &["web"], &["views/out_views.xml"]);
    write(&outside, "module_dg_out/__init__.py", "");
    write(&outside, "module_dg_out/views/out_views.xml", r#"<odoo>
    <record id="dg_out_form" model="ir.ui.view">
        <field name="name">dg.out.form</field>
        <field name="model">dg.thing</field>
        <field name="arch" type="xml">
            <form>
                <field name="name" string="out-typo" widget="dg_typo_out"/>
            </form>
        </field>
    </record>
</odoo>
"#);
    write(&outside, "module_dg_out/static/src/out.js", "/** @odoo-module **/
import { useService } from \"@web/core/utils/hooks\";

export function useOut() {
    useService(\"dg_nope_out\");
}
");
    write_module(&rig.root, "module_dg_uses_out", &["module_dg_out"], &[]);
    fg_start!(rig, odoo, session, events, false, &[outside.as_path()], &[]);
    let mut r = Report::default();
    let out_xml = outside.join("module_dg_out/views/out_views.xml").sanitize();
    let out_js = outside.join("module_dg_out/static/src/out.js").sanitize();
    let published = common::get_diagnostics_for_paths(&mut session, &[dg(&rig, "views/dg_views.xml"), out_xml.clone(), out_js.clone()]);
    r.check("control: the file of the workspace is published with its reports", || {
        let list = published.get(&dg(&rig, "views/dg_views.xml")).cloned().unwrap_or_default();
        assert!(list.iter().any(|d| code_str(d) == UNKNOWN_WIDGET), "no OLS05079 was published for the workspace file: {list:?}");
    });
    r.check("not published: files that are neither in the workspace nor open", || {
        for path in [&out_xml, &out_js] {
            let list = published.get(path).cloned().unwrap_or_default();
            assert!(!list.iter().any(|d| ALL_CODES.contains(&code_str(d).as_str())), "published for {path}: {list:?}");
        }
    });
    let xml = Doc::open(&mut session, &out_xml);
    let js = Doc::open(&mut session, &out_js);
    r.check("open in the editor: they report", || {
        expect_reports(&mut session, &xml.path, UNKNOWN_WIDGET, &[want(span(&xml, "string=\"out-typo\" widget=\"|dg_typo_out|\""), WARNING, m_widget("dg_typo_out"))]);
        expect_reports(&mut session, &js.path, UNKNOWN_SERVICE, &[want(span(&js, "useService(\"|dg_nope_out|\")"), WARNING, m_service("dg_nope_out"))]);
    });
    r.finish("files outside the workspace");
}

#[test]
/// Section 2 (5): TypeScript has no influence: the same reports with TypeScript running. Skips without TYPESCRIPT_COMMAND.
fn test_f2_typescript_has_no_influence() {
    let rig = rig(true);
    if rig.typescript.is_none() {
        eprintln!("skipping test_f2_typescript_has_no_influence: set TYPESCRIPT_COMMAND");
        return;
    }
    write_f(&rig.root, rig.major);
    fg_start!(rig, odoo, session, events);
    let views = Doc::unopened(&dg(&rig, "views/dg_views.xml"));
    let uses = Doc::unopened(&dg(&rig, "static/src/uses.js"));
    let (widgets, classes) = views_wants(&views);
    let mut r = Report::default();
    r.check("with TypeScript: the reports of the views", || {
        expect_reports(&mut session, &views.path, UNKNOWN_WIDGET, &widgets);
        expect_reports(&mut session, &views.path, UNKNOWN_VIEW_CLASS, &classes);
    });
    r.check("with TypeScript: the reports of the services", || {
        let found = reports(&mut session, &uses.path, UNKNOWN_SERVICE);
        assert_eq!(found.len(), 3, "reports: {found:?}");
    });
    r.finish("TypeScript has no influence");
}

// ———————————————————————————————————————————————— F-3 ————————————————————————————————————————————————————————————

#[test]
/// F-3: OLS06004 on the string of `useService` and of `dependencies` of an object with `start`; silent for
/// `env.services.x`, `getService`, `static dependencies` of a plugin, a variable, a template string, an empty string, a key that a
/// test file or another module registers, and for files in `static/tests` and `static/lib`.
fn test_f3_unknown_service() {
    let rig = rig(false);
    write_f(&rig.root, rig.major);
    fg_start!(rig, odoo, session, events);
    let uses = Doc::unopened(&dg(&rig, "static/src/uses.js"));
    let mut r = Report::default();
    r.check("exactly the three: useService typo (with its suggestion), useService unknown, dependencies unknown", || {
        expect_reports(&mut session, &uses.path, UNKNOWN_SERVICE, &[
            want(span(&uses, "useService(\"|notificaton|\")"), WARNING, m_service("notificaton")).suggests("notification"),
            want(span(&uses, "useService(\"|dg_nope_service|\")"), WARNING, m_service("dg_nope_service")),
            want(span(&uses, "\"dg_alpha\", \"|dg_nope_dep|\""), WARNING, m_service("dg_nope_dep")),
        ]);
    });
    r.check("silent: a service of Odoo, of this module, of a test file, of a module outside the closure", || {
        let found = reports(&mut session, &uses.path, UNKNOWN_SERVICE);
        for name in ["notification", "dg_alpha", "dg_test_svc", "dg_far_svc"] {
            assert!(!found.iter().any(|d| d.message == m_service(name)), "{name} is reported");
        }
    });
    r.check("silent: env.services.x, getService, static dependencies, a variable, a template string, an empty string", || {
        let found = reports(&mut session, &uses.path, UNKNOWN_SERVICE);
        for name in ["dg_nope_env", "dg_nope_get", "dg_nope_plugin", "", "name"] {
            assert!(!found.iter().any(|d| d.message == m_service(name)), "{name:?} is reported: {found:?}");
        }
    });
    r.check("silent: a file in static/tests and a file in static/lib", || {
        let tests = dg(&rig, "static/tests/uses_tests.js");
        let lib = dg(&rig, "static/lib/uses_lib.js");
        expect_silent(&mut session, &tests, UNKNOWN_SERVICE);
        expect_silent(&mut session, &lib, UNKNOWN_SERVICE);
    });
    r.check("no other code is made by the file", || {
        expect_silent_all(&mut session, &uses.path, &[UNKNOWN_WIDGET, UNKNOWN_VIEW_CLASS, TAG_NOT_IN_COMPONENTS, UNKNOWN_PROP, MISSING_PROP, UNKNOWN_MEMBER]);
    });
    r.finish("unknown service");
}

// ———————————————————————————————————————————————— F-4 ————————————————————————————————————————————————————————————

fn life_reg_js(field: bool, field_missing: bool, service_missing: bool) -> String {
    let mut text = String::from("/** @odoo-module **/\nimport { registry } from \"@web/core/registry\";\n\n");
    if field {
        text.push_str("registry.category(\"fields\").add(\"dg_life_field\", {});\n");
    }
    if field_missing {
        text.push_str("registry.category(\"fields\").add(\"dg_life_missing\", {});\n");
    }
    text.push_str("registry.category(\"services\").add(\"dg_life_svc\", { start() { return {}; } });\n");
    if service_missing {
        text.push_str("registry.category(\"services\").add(\"dg_life_missing_svc\", { start() { return {}; } });\n");
    }
    text
}

const LIFE_USE_JS: &str = r#"/** @odoo-module **/
import { useService } from "@web/core/utils/hooks";

export function useLife() {
    useService("dg_life_svc");
    useService("dg_life_missing_svc");
}
"#;

fn life_views(id: &str, tag: &str) -> String {
    format!(
        r#"<odoo>
    <record id="{id}" model="ir.ui.view">
        <field name="name">{id}</field>
        <field name="model">dg.thing</field>
        <field name="arch" type="xml">
            <form>
                <field name="name" string="{tag}-1" widget="dg_life_field"/>
                <field name="name" string="{tag}-2" widget="dg_life_missing"/>
                <field name="name" string="{tag}-3" widget="dg_life_created"/>
                <field name="name" string="{tag}-4" widget="dg_life_disk"/>
            </form>
        </field>
    </record>
</odoo>
"#
    )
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

const LIFE_CREATED_JS: &str = "/** @odoo-module **/
import { registry } from \"@web/core/registry\";

registry.category(\"fields\").add(\"dg_life_created\", {});
";

const LIFE_DISK_JS: &str = "/** @odoo-module **/
import { registry } from \"@web/core/registry\";

registry.category(\"fields\").add(\"dg_life_disk\", {});
";

#[test]
/// F-4, both directions: a report appears and disappears when another file changes, and the file that holds it is not
/// touched (one XML is open in the editor, one is not; the JS is edited in the editor, created, deleted, changed
/// behind the editor, and broken). The first validation also finds the registrations that load later.
fn test_f4_refresh_both_directions() {
    let rig = rig(false);
    write_module(&rig.root, "module_dg_life", &["web"], &["views/life_a.xml", "views/life_b.xml"]);
    write(&rig.root, "module_dg_life/__init__.py", "from . import models\n");
    write(&rig.root, "module_dg_life/models/__init__.py", "from . import dg_thing\n");
    write(&rig.root, "module_dg_life/models/dg_thing.py", DG_MODEL_PY.replace("dg.thing", "dg.life").as_str());
    write(&rig.root, "module_dg_life/views/life_a.xml", &life_views("dg_life_a", "a").replace("dg.thing", "dg.life"));
    write(&rig.root, "module_dg_life/views/life_b.xml", &life_views("dg_life_b", "b").replace("dg.thing", "dg.life"));
    write(&rig.root, "module_dg_life/static/src/life_reg.js", &life_reg_js(true, false, false));
    write(&rig.root, "module_dg_life/static/src/life_disk.js", LIFE_DISK_JS);
    write(&rig.root, "module_dg_life/static/src/life_use.js", LIFE_USE_JS);
    fg_start!(rig, odoo, session, events);
    let p = |name: &str| rig.path(&format!("module_dg_life/{name}"));
    let a = Doc::unopened(&p("views/life_a.xml"));
    let b = Doc::open(&mut session, &p("views/life_b.xml"));
    let mut reg = Doc::open(&mut session, &p("static/src/life_reg.js"));
    let uses = Doc::unopened(&p("static/src/life_use.js"));
    let mut r = Report::default();
    let widget = |doc: &Doc, tag: &str, name: &str| want(span(doc, &format!("string=\"{tag}-{}\" widget=\"|{name}|\"", match name { "dg_life_field" => 1, "dg_life_missing" => 2, "dg_life_created" => 3, _ => 4 })), WARNING, m_widget(name));
    let service = |name: &str| want(span(&uses, &format!("useService(\"|{name}|\")")), WARNING, m_service(name));
    let state = |session: &mut SessionInfo, a: &Doc, b: &Doc, widgets: &[&str], services: &[&str]| {
        for (doc, tag) in [(a, "a"), (b, "b")] {
            let wants: Vec<Want> = widgets.iter().map(|n| widget(doc, tag, n)).collect();
            expect_reports(session, &doc.path, UNKNOWN_WIDGET, &wants);
        }
        let wants: Vec<Want> = services.iter().map(|n| service(n)).collect();
        expect_reports(session, &uses.path, UNKNOWN_SERVICE, &wants);
    };
    r.check("first validation, after the JS is indexed: only what nobody registers", || {
        state(&mut session, &a, &b, &["dg_life_missing", "dg_life_created"], &["dg_life_missing_svc"]);
    });
    r.check("the key is removed from a JS file: the report appears in both XML files, the XML files untouched", || {
        reg.set_text(&mut session, &life_reg_js(false, false, false));
        state(&mut session, &a, &b, &["dg_life_field", "dg_life_missing", "dg_life_created"], &["dg_life_missing_svc"]);
        assert_eq!(b.text(), b.original(), "the XML was touched");
    });
    r.check("the key is registered again: the report disappears", || {
        reg.set_text(&mut session, &life_reg_js(true, false, false));
        state(&mut session, &a, &b, &["dg_life_missing", "dg_life_created"], &["dg_life_missing_svc"]);
    });
    r.check("the missing keys are registered: their reports disappear, in XML and in JS", || {
        reg.set_text(&mut session, &life_reg_js(true, true, true));
        state(&mut session, &a, &b, &["dg_life_created"], &[]);
    });
    r.check("and removed again: they return", || {
        reg.set_text(&mut session, &life_reg_js(true, false, false));
        state(&mut session, &a, &b, &["dg_life_missing", "dg_life_created"], &["dg_life_missing_svc"]);
    });
    r.check("a file is created with the key: the report disappears; deleted: it returns", || {
        let created = rig.root.join("module_dg_life/static/src/life_created.js");
        fs::write(&created, LIFE_CREATED_JS).unwrap();
        did_create(&mut session, &created.sanitize());
        state(&mut session, &a, &b, &["dg_life_missing"], &["dg_life_missing_svc"]);
        fs::remove_file(&created).unwrap();
        did_delete(&mut session, &created.sanitize());
        state(&mut session, &a, &b, &["dg_life_missing", "dg_life_created"], &["dg_life_missing_svc"]);
    });
    r.check("the disk changes behind the editor (a watched file event): both directions", || {
        let path = rig.root.join("module_dg_life/static/src/life_disk.js");
        fs::write(&path, "/** @odoo-module **/\nexport const nothing = 1;\n").unwrap();
        did_change(&mut session, &path.sanitize());
        state(&mut session, &a, &b, &["dg_life_missing", "dg_life_created", "dg_life_disk"], &["dg_life_missing_svc"]);
        fs::write(&path, LIFE_DISK_JS).unwrap();
        did_change(&mut session, &path.sanitize());
        state(&mut session, &a, &b, &["dg_life_missing", "dg_life_created"], &["dg_life_missing_svc"]);
    });
    r.check("the JS file stops parsing: what it registered stays known (the last good data), nothing new is reported", || {
        reg.set_text(&mut session, &format!("{}foo(\n", life_reg_js(true, false, false)));
        state(&mut session, &a, &b, &["dg_life_missing", "dg_life_created"], &["dg_life_missing_svc"]);
        reg.set_text(&mut session, &life_reg_js(false, false, false));
        state(&mut session, &a, &b, &["dg_life_field", "dg_life_missing", "dg_life_created"], &["dg_life_missing_svc"]);
    });
    r.finish("refresh of the reports of F");
}

// ———————————————————————————————————————————————— F-10 ————————————————————————————————————————————————————————————

const NOISY_JS: &str = r#"// @ts-check
/** @type {number} */
export const sentinel = "text";

export function implicitParam(a) {
    return a;
}

export function destructured({ p }) {
    return p;
}

const table = { known: 1 };
const key = String(Math.random());
export const looked = table[key];

let captured;
export function useCaptured() {
    return () => captured;
}

/** @param {string | null} s */
export function nullable(s) {
    return s.length;
}

/** @param {string | undefined} s */
export function maybe(s) {
    return s.length;
}

/** @param {string | null | undefined} s */
export function either(s) {
    return s.length;
}

/** @param {(() => void) | undefined} cb */
export function callMaybe(cb) {
    cb();
}

/** @param {(() => void) | null} cb */
export function callNull(cb) {
    cb();
}
"#;

/// The codes of the strict family (T11), as the server names TypeScript's
const STRICT_NOISE: [&str; 11] = [
    "tsserver_7005", "tsserver_7006", "tsserver_7031", "tsserver_7034", "tsserver_7053", "tsserver_2721", "tsserver_2722",
    "tsserver_18047", "tsserver_18048", "tsserver_18049", "tsserver_7053",
];

fn f10_codes(session: &mut SessionInfo, path: &str) -> Vec<String> {
    let mut codes: Vec<String> = diags(session, path).iter().map(code_str).collect();
    codes.sort();
    codes.dedup();
    codes
}

#[test]
/// F-10 (T11): in a `// @ts-check` file, "implicit any" and "possibly null" are not reported, unless the nearest `jsconfig.json`
/// of the user sets `strict`, `noImplicitAny` or `strictNullChecks`; other errors of TypeScript stay. Skips without TypeScript.
fn test_f10_strict_noise_of_typescript() {
    let rig = rig(true);
    if rig.typescript.is_none() {
        eprintln!("skipping test_f10_strict_noise_of_typescript: set TYPESCRIPT_COMMAND");
        return;
    }
    for (module, config) in [
        ("module_dg_plain", None),
        ("module_dg_strict", Some("{ \"compilerOptions\": { \"strict\": true, \"checkJs\": true } }")),
        ("module_dg_implicit", Some("{ \"compilerOptions\": { \"noImplicitAny\": true, \"checkJs\": true } }")),
        ("module_dg_nullable", Some("{ \"compilerOptions\": { \"strictNullChecks\": true, \"checkJs\": true } }")),
    ] {
        write_module(&rig.root, module, &["web"], &[]);
        write(&rig.root, &format!("{module}/static/src/noisy.js"), NOISY_JS);
        if let Some(config) = config {
            write(&rig.root, &format!("{module}/jsconfig.json"), config);
        }
    }
    fg_start!(rig, odoo, session, events);
    let mut open = |module: &str| Doc::open(&mut session, &rig.path(&format!("{module}/static/src/noisy.js")));
    let plain = open("module_dg_plain");
    let strict = open("module_dg_strict");
    let implicit = open("module_dg_implicit");
    let nullable = open("module_dg_nullable");
    wait_for_typescript(&mut session, &events, &[plain.path.as_str(), strict.path.as_str(), implicit.path.as_str(), nullable.path.as_str()], "2322");
    pump_until(&mut session, &events, Duration::from_secs(3), |_| false);
    let mut r = Report::default();
    r.check("control: TypeScript answered, an error that is not noise stays (TS2322)", || {
        for doc in [&plain, &strict] {
            assert!(f10_codes(&mut session, &doc.path).contains(&"tsserver_2322".to_string()), "no TS2322 in {}", doc.path);
        }
    });
    r.check("no user config: none of the strict family", || {
        let codes = f10_codes(&mut session, &plain.path);
        let noise: Vec<&String> = codes.iter().filter(|c| STRICT_NOISE.contains(&c.as_str())).collect();
        assert!(noise.is_empty(), "noise reported: {noise:?} of {codes:?}");
    });
    r.check("`strict: true` in the nearest jsconfig: all of them are reported", || {
        let codes = f10_codes(&mut session, &strict.path);
        for code in ["tsserver_7006", "tsserver_7031", "tsserver_7053", "tsserver_18047", "tsserver_18048", "tsserver_18049", "tsserver_2722", "tsserver_2721"] {
            assert!(codes.contains(&code.to_string()), "{code} is missing: {codes:?}");
        }
    });
    r.check("`noImplicitAny: true`: implicit any is reported", || {
        let codes = f10_codes(&mut session, &implicit.path);
        assert!(codes.contains(&"tsserver_7006".to_string()), "TS7006 is missing: {codes:?}");
    });
    r.check("`strictNullChecks: true`: possibly null is reported", || {
        let codes = f10_codes(&mut session, &nullable.path);
        assert!(codes.contains(&"tsserver_18047".to_string()), "TS18047 is missing: {codes:?}");
    });
    r.finish("strict noise of TypeScript");
}

// ———————————————————————————————————————————————— G: module_gc ————————————————————————————————————————————————————

fn imports(owl3: bool, names3: &str) -> String {
    if owl3 {
        format!("import {{ Component, {names3} }} from \"@odoo/owl\";")
    } else {
        "import { Component } from \"@odoo/owl\";".to_string()
    }
}

/// A component file with the body of Owl 2 or Owl 3
fn file(owl3: bool, names3: &str, head: &str, owl2: &str, owl3_body: &str) -> String {
    format!("/** @odoo-module **/\n{}\n{head}\n{}\n", imports(owl3, names3), if owl3 { owl3_body } else { owl2 })
}

/// The files of the components that the templates of `module_gc` use
fn gc_components(owl3: bool) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    let mut add = |name: &str, text: String| out.push((format!("static/src/c/{name}"), text));
    add("child.js", file(owl3, "useProps, t", "// the template reads ghost",
        "export class Child extends Component {
    static template = \"module_gc.Child\";
    static props = {
        label: String,
        count: { type: Number, optional: true },
        onPick: { type: Function, optional: true },
    };
}",
        "export const childProps = {
    label: t.string(),
    count: t.number().optional(),
    onPick: t.function().optional(),
};

export class Child extends Component {
    static template = \"module_gc.Child\";
    props = useProps(childProps);
}"));
    add("kid.js", file(owl3, "", "import { Child } from \"./child\";",
        "export class Kid extends Child {\n    static template = \"module_gc.Kid\";\n}",
        "export class Kid extends Child {\n    static template = \"module_gc.Kid\";\n}"));
    add("bits.js", file(owl3, "t", "",
        "export const sharedBits = { tint: String };\nexport function makeProps() {\n    return {};\n}\nexport function makeDefaults() {\n    return {};\n}",
        "export const sharedBits = { tint: t.string() };\nexport function makeProps() {\n    return {};\n}\nexport function makeDefaults() {\n    return {};\n}"));
    add("spread.js", file(owl3, "useProps, t", if owl3 { "import { childProps } from \"./child\";" } else { "import { Child } from \"./child\";" },
        "export class Spread extends Component {
    static template = \"module_gc.Spread\";
    static props = { ...Child.props, extra: Boolean };
}",
        "export class Spread extends Component {
    static template = \"module_gc.Spread\";
    props = useProps({ ...childProps, extra: t.boolean() });
}"));
    add("shared.js", file(owl3, "useProps, t", "import { sharedBits } from \"./bits\";",
        "export class Shared extends Component {
    static template = \"module_gc.Shared\";
    static props = { ...sharedBits, own: String };
}",
        "export class Shared extends Component {
    static template = \"module_gc.Shared\";
    props = useProps({ ...sharedBits, own: t.string() });
}"));
    add("murky.js", file(owl3, "useProps, t", "import { makeProps } from \"./bits\";",
        "export class Murky extends Component {
    static template = \"module_gc.Murky\";
    static props = { ...makeProps(), known: String };
}",
        "export class Murky extends Component {
    static template = \"module_gc.Murky\";
    props = useProps({ ...makeProps(), known: t.string() });
}"));
    add("altered.js", file(owl3, "", "",
        "export class Altered extends Component {\n    static template = \"module_gc.Altered\";\n}\nObject.assign(Altered, { props: { a: String } });",
        "export class Altered extends Component {\n    static template = \"module_gc.Altered\";\n}\nObject.assign(Altered, { props: { a: String } });"));
    add("listed.js", file(owl3, "useProps", "",
        "export class Listed extends Component {\n    static template = \"module_gc.Listed\";\n    static props = [\"caption\", \"size?\"];\n}",
        "export class Listed extends Component {\n    static template = \"module_gc.Listed\";\n    props = useProps([\"caption\", \"size?\"]);\n}"));
    add("loose.js", file(owl3, "useProps", "",
        "export class Loose extends Component {\n    static template = \"module_gc.Loose\";\n    static props = { \"*\": true, known: Number };\n}",
        "export class Loose extends Component {\n    static template = \"module_gc.Loose\";\n    props = useProps();\n}"));
    add("bare.js", file(owl3, "", "",
        "export class Bare extends Component {\n    static template = \"module_gc.Bare\";\n}",
        "export class Bare extends Component {\n    static template = \"module_gc.Bare\";\n}"));
    add("slotted.js", file(owl3, "useProps, t", "",
        "export class Slotted extends Component {\n    static template = \"module_gc.Slotted\";\n    static props = { slots: Object, title: String };\n}",
        "export class Slotted extends Component {\n    static template = \"module_gc.Slotted\";\n    props = useProps({ slots: t.object(), title: t.string() });\n}"));
    if owl3 {
        add("wild.js", file(owl3, "useProps, t", "const mode = t.string();",
            "", "export class Wild extends Component {\n    static template = \"module_gc.Wild\";\n    props = useProps({ mode, level: t.number() });\n}"));
    } else {
        add("assigned.js", file(owl3, "", "",
            "export class Assigned extends Component {\n    static template = \"module_gc.Assigned\";\n}\nAssigned.props = { amount: Number };", ""));
        add("pushed.js", file(owl3, "", "",
            "export class Pushed extends Component {\n    static template = \"module_gc.Pushed\";\n    static props = [\"a\"];\n}\nPushed.props.push(\"b\");", ""));
        add("defaulted.js", file(owl3, "", "",
            "export class Defaulted extends Component {
    static template = \"module_gc.Defaulted\";
    static props = { size: Number, mode: String };
    static defaultProps = { size: 1 };
}", ""));
        add("murky_defaults.js", file(owl3, "", "import { makeDefaults } from \"./bits\";",
            "export class MurkyDefaults extends Component {
    static template = \"module_gc.MurkyDefaults\";
    static props = { must: String };
    static defaultProps = makeDefaults();
}", ""));
        add("patched.js", file(owl3, "", "",
            "export class Patched extends Component {\n    static template = \"module_gc.Patched\";\n    static props = { base: String };\n}", ""));
    }
    out
}

/// The tags of `forms.xml`, one per line; the owner is `Forms` with the map of all the components above
fn forms_xml(owl3: bool) -> String {
    let mut lines = vec![
        r#"<Child label="'ok'" count="1" onPick.bind="this.pick"/>"#,
        r#"<Child label.translate="Plain" count="2"/>"#,
        r#"<Child label="'a'" nope_lit="1"/>"#,
        r#"<Child count="1"/>"#,
        r#"<Child label="'a'" t-props="this.extras" nope_tp="1"/>"#,
        r#"<Child label="'a'" t-if="this.ok" t-ref="r" t-on-click="this.pick" t-key="1"/>"#,
        r#"<Alias label="'a'" nope_alias="1"/>"#,
        r#"<Kid label="'a'" nope_kid="1"/>"#,
        r#"<Kid count="1"/>"#,
        r#"<Spread label="'a'" extra="true" nope_spread="1"/>"#,
        r#"<Spread label="'a'"/>"#,
        r#"<Shared tint="'r'" own="'o'" nope_shared="1"/>"#,
        r#"<Shared own="'o'"/>"#,
        r#"<Murky nope_murky="1"/>"#,
        r#"<Altered nope_altered="1"/>"#,
        r#"<Listed caption="'c'" nope_listed="1"/>"#,
        r#"<Listed size="1"/>"#,
        r#"<Loose known="1" nope_loose="1"/>"#,
        r#"<Bare nope_bare="1"/>"#,
        r#"<Slotted title="'t'"/>"#,
        r#"<Slotted/>"#,
        r#"<Nowhere nope_nowhere="1"/>"#,
        r#"<Child label="'a'" phantom="1"/>"#,
        r#"<Child label="'a'" ghost="1"/>"#,
        r#"<t t-component="this.dyn" nope_dyn="1"/>"#,
        r#"<div nope_div="1"/>"#,
        r#"<child nope_lower="1"/>"#,
    ];
    if owl3 {
        lines.push(r#"<Wild/>"#);
        lines.push(r#"<Child label.signal="this.sig" count="1"/>"#);
    } else {
        lines.extend([
            r#"<Child label="'a'" class="'x'"/>"#,
            r#"<Assigned amount="1" nope_assigned="1"/>"#,
            r#"<Pushed a="1" nope_pushed="1"/>"#,
            r#"<Defaulted/>"#,
            r#"<MurkyDefaults/>"#,
            r#"<Patched base="'b'" added="'y'" nope_patched="1"/>"#,
            r#"<Patched/>"#,
        ]);
    }
    format!(
        "<templates>\n    <t t-name=\"module_gc.Forms\">\n        <div class=\"o_forms\">\n{}\n        </div>\n    </t>\n</templates>\n",
        lines.iter().map(|l| format!("            {l}")).collect::<Vec<_>>().join("\n")
    )
}

fn forms_js(owl3: bool) -> String {
    let (extra_imports, extra_map) = if owl3 {
        ("import { Wild } from \"./wild\";\n", ", Wild")
    } else {
        (
            "import { Assigned } from \"./assigned\";\nimport { Pushed } from \"./pushed\";\nimport { Defaulted } from \"./defaulted\";\nimport { MurkyDefaults } from \"./murky_defaults\";\nimport { Patched } from \"./patched\";\n",
            ", Assigned, Pushed, Defaulted, MurkyDefaults, Patched",
        )
    };
    format!(
        "/** @odoo-module **/
import {{ Component }} from \"@odoo/owl\";
import {{ Child }} from \"./child\";
import {{ Kid }} from \"./kid\";
import {{ Spread }} from \"./spread\";
import {{ Shared }} from \"./shared\";
import {{ Murky }} from \"./murky\";
import {{ Altered }} from \"./altered\";
import {{ Listed }} from \"./listed\";
import {{ Loose }} from \"./loose\";
import {{ Bare }} from \"./bare\";
import {{ Slotted }} from \"./slotted\";
import {{ Nowhere }} from \"@nowhere/missing\";
{extra_imports}
export class Forms extends Component {{
    static template = \"module_gc.Forms\";
    static components = {{ Child, Alias: Child, Kid, Spread, Shared, Murky, Altered, Listed, Loose, Bare, Slotted, Nowhere{extra_map} }};
    extras = {{ count: 1 }};
    ok = true;

    get dyn() {{
        return Child;
    }}

    pick() {{
        return 1;
    }}
}}
"
    )
}

fn simple_templates(names: &[&str]) -> String {
    let mut text = String::from("<templates>\n");
    for name in names {
        text.push_str(&format!("    <t t-name=\"module_gc.{name}\">\n        <span class=\"o_{name}\"/>\n    </t>\n"));
    }
    text.push_str("</templates>\n");
    text
}

/// The map of the hosts of OLS05081, one class for each rule of the design
const HOSTS_JS: &str = r#"/** @odoo-module **/
import { Component } from "@odoo/owl";
import { patch } from "@web/core/utils/patch";
import { Child } from "./child";
import { Kid } from "./kid";
import { makeProps } from "./bits";

export class Host extends Component {
    static template = "module_gc.Host";
    static components = { Child, Alias: Child };
}

export class HostPlain extends Component {
    static template = "module_gc.HostPlain";
    static components = { Child, Alias: Child };
}

export class HostSame extends Host {
    static template = "module_gc.Host";
    static components = { ...Host.components, FromSame: Kid };
}

export class HostSub extends Host {
    static template = "module_gc.HostSub";
    static components = { ...Host.components, Own: Kid };
}

export class HostInherit extends Host {
    static template = "module_gc.HostInherit";
}

export class HostAssigned extends Component {
    static template = "module_gc.HostAssigned";
}
HostAssigned.components = { Child };
HostAssigned.components.ByKey = Kid;
Object.assign(HostAssigned.components, { ByAssign: Kid });

export class HostMurky extends Component {
    static template = "module_gc.HostMurky";
    static components = { ...makeProps(), Child };
}

export class HostCtor extends Component {
    static template = "module_gc.HostCtor";
    static components = { Child };

    setup() {
        this.known = this.constructor.components;
    }
}

export class HostPatched extends Component {
    static template = "module_gc.HostPatched";
    static components = { Child };
}
patch(HostPatched, {
    components: { ...HostPatched.components, FromPatch: Kid },
});

export class HostOnce extends Component {
    static template = "module_gc.HostOnce";
    static components = { Child };
}

export class HostTwice extends Component {
    static template = "module_gc.HostShared";
}

export class HostTwiceToo extends Component {
    static template = "module_gc.HostShared";
}
"#;

const HOSTS_XML: &str = r#"<templates>
    <t t-name="module_gc.Host">
        <div class="o_host">
            <Child label="'a'"/>
            <Alias label="'a'"/>
            <FromSame label="'a'"/>
        </div>
    </t>
    <t t-name="module_gc.HostPlain">
        <div class="o_host_plain">
            <Child label="'a'"/>
            <Alias label="'a'"/>
            <Ghost label="'a'"/>
            <Chld label="'a'"/>
            <div/>
            <span/>
            <Portal target="'body'"/>
            <Suspense/>
            <ErrorBoundary/>
            <t t-component="this.GhostDynamic"/>
        </div>
    </t>
    <t t-name="module_gc.HostSub">
        <div class="o_host_sub">
            <Child label="'a'"/>
            <Own label="'a'"/>
            <GhostSub label="'a'"/>
        </div>
    </t>
    <t t-name="module_gc.HostInherit">
        <div class="o_host_inherit">
            <Child label="'a'"/>
            <GhostInherit label="'a'"/>
        </div>
    </t>
    <t t-name="module_gc.HostAssigned">
        <div class="o_host_assigned">
            <Child label="'a'"/>
            <ByKey label="'a'"/>
            <ByAssign label="'a'"/>
            <GhostAssigned label="'a'"/>
        </div>
    </t>
    <t t-name="module_gc.HostMurky">
        <div class="o_host_murky">
            <GhostMurky/>
        </div>
    </t>
    <t t-name="module_gc.HostCtor">
        <div class="o_host_ctor">
            <GhostCtor/>
        </div>
    </t>
    <t t-name="module_gc.HostPatched">
        <div class="o_host_patched">
            <FromPatch label="'a'"/>
            <GhostPatched/>
        </div>
    </t>
    <t t-name="module_gc.HostOnce">
        <div class="o_host_once">
            <GhostOnce/>
        </div>
    </t>
    <t t-name="module_gc.HostShared">
        <div class="o_host_shared">
            <GhostShared/>
        </div>
    </t>
    <t t-name="module_gc.NoOwner">
        <div class="o_no_owner">
            <GhostNoOwner/>
        </div>
    </t>
</templates>
"#;

/// The members of OLS05084
fn members_js(owl3: bool) -> String {
    let _ = owl3;
    r#"/** @odoo-module **/
import { Component, useState } from "@odoo/owl";
import { MembersBase } from "./members_base";
import { Unresolved } from "@nowhere/base";

export class Members extends MembersBase {
    static template = "module_gc.Members";

    setup() {
        // commentOnly is spoken of here, nowhere else
        this.state = useState({ n: 1 });
    }

    onClick() {}

    get total() {
        return 1;
    }

    items = [1];
}

export class MembersShared extends Component {
    static template = "module_gc.MembersShared";
}

export class MembersSharedSub extends MembersShared {
    static template = "module_gc.MembersShared";
    fromSub = 2;
}

export class Dynamic extends Component {
    static template = "module_gc.Dynamic";

    setup() {
        Object.assign(this, buildState());
    }
}

export class Orphaned extends Unresolved {
    static template = "module_gc.Orphaned";
}

export class Callee extends Component {
    static template = "module_gc.Callee";
}

export class Caller extends Component {
    static template = "module_gc.Caller";
}

export class Extended extends Component {
    static template = "module_gc.Extended";
    extBase = 1;
}
"#.to_string()
}

const MEMBERS_BASE_JS: &str = r#"/** @odoo-module **/
import { Component } from "@odoo/owl";

export class MembersBase extends Component {
    setup() {
        this.fromBase = 1;
    }
}
"#;

fn members_xml(owl3: bool) -> String {
    let m = |name: &str| if owl3 { format!("this.{name}") } else { name.to_string() };
    let mut xml = String::from("<templates>\n    <t t-name=\"module_gc.Members\">\n        <div class=\"o_members\">\n");
    let mut line = |class: &str, expr: String| xml.push_str(&format!("            <span class=\"{class}\" t-out=\"{expr}\"/>\n"));
    line("typo", m("onClik"));
    line("nowhere", m("nowhereDefined"));
    line("onclick", m("onClick"));
    line("total", m("total"));
    line("items", m("items"));
    line("state", m("state"));
    line("state_deep", format!("{}.nothing", m("state")));
    line("props", format!("{}.label", m("props")));
    line("env", format!("{}.services", m("env")));
    line("render", m("render"));
    line("from_base", m("fromBase"));
    line("patched", m("patchedMember"));
    line("comment_only", m("commentOnly"));
    line("unresolved_patch", m("fromUnresolved"));
    line("math", "Math.max(1, 2)".to_string());
    line("bare", "bareName".to_string());
    xml.push_str(&format!("            <button class=\"handler_typo\" t-on-click=\"{}\"/>\n", m("onClik2")));
    xml.push_str(&format!("            <t t-foreach=\"{}\" t-as=\"item\" t-key=\"item_index\">\n                <span class=\"loop\" t-out=\"item.name\"/>\n            </t>\n", m("items")));
    xml.push_str("            <t t-set=\"setLocal\" t-value=\"1\"/>\n            <span class=\"set_local\" t-out=\"setLocal\"/>\n");
    xml.push_str("        </div>\n    </t>\n");
    xml.push_str(&format!("    <t t-name=\"module_gc.MembersShared\">\n        <span class=\"shared\" t-out=\"{}\"/>\n    </t>\n", m("fromSub")));
    for (name, class) in [("Dynamic", "dynamic"), ("Orphaned", "orphaned")] {
        xml.push_str(&format!("    <t t-name=\"module_gc.{name}\">\n        <span class=\"{class}\" t-out=\"{}\"/>\n    </t>\n", m(&format!("{class}Name"))));
    }
    xml.push_str(&format!("    <t t-name=\"module_gc.Callee\">\n        <span class=\"callee\" t-out=\"{}\"/>\n    </t>\n", m("calleeOnly")));
    xml.push_str("    <t t-name=\"module_gc.Caller\">\n        <t t-call=\"module_gc.Callee\"/>\n    </t>\n");
    xml.push_str(&format!("    <t t-name=\"module_gc.Extended\">\n        <span class=\"extended\" t-out=\"{}\"/>\n    </t>\n", m("extBase")));
    xml.push_str("</templates>\n");
    xml
}

const MEMBERS_EXT_XML: &str = r#"<templates>
    <t t-name="module_gc.ExtendedMore" t-inherit="module_gc.Extended" t-inherit-mode="extension">
        <xpath expr="//span" position="after">
            <span class="ext_name" t-out="extName"/>
        </xpath>
    </t>
</templates>
"#;

fn write_g(root: &Path, owl3: bool) {
    write_module(root, "module_gc", &["web"], &[]);
    for (relative, text) in gc_components(owl3) {
        write(root, &format!("module_gc/{relative}"), &text);
    }
    write(root, "module_gc/static/src/c/forms.js", &forms_js(owl3));
    write(root, "module_gc/static/src/c/forms.xml", &forms_xml(owl3));
    let mut names = vec!["Child", "Kid", "Spread", "Shared", "Murky", "Altered", "Listed", "Loose", "Bare", "Slotted"];
    names.extend(if owl3 { vec!["Wild"] } else { vec!["Assigned", "Pushed", "Defaulted", "MurkyDefaults", "Patched"] });
    write(root, "module_gc/static/src/c/components.xml", &simple_templates(&names));
    write(root, "module_gc/static/src/c/hosts.js", HOSTS_JS);
    write(root, "module_gc/static/src/c/hosts.xml", HOSTS_XML);
    write(root, "module_gc/static/src/c/members.js", &members_js(owl3));
    write(root, "module_gc/static/src/c/members_base.js", MEMBERS_BASE_JS);
    write(root, "module_gc/static/src/c/members.xml", &members_xml(owl3));
    write(root, "module_gc/static/src/c/members_ext.xml", MEMBERS_EXT_XML);
    write(root, "module_gc/static/src/c/members_unresolved.js", "/** @odoo-module **/
import { Thing } from \"@nowhere/thing\";
import { patch } from \"@web/core/utils/patch\";

patch(Thing.prototype, {
    fromUnresolved() {},
});
");
    if !owl3 {
        write(root, "module_gc/static/src/c/patched_props.js", "/** @odoo-module **/
import { patch } from \"@web/core/utils/patch\";
import { Patched } from \"./patched\";

patch(Patched, {
    props: { ...Patched.props, added: String },
});
");
    }
    // a module that patches a member into Members, from outside its closure
    write_module(root, "module_gc_patch", &["module_gc"], &[]);
    write(root, "module_gc_patch/static/src/members_patch.js", "/** @odoo-module **/
import { patch } from \"@web/core/utils/patch\";
import { Members } from \"@module_gc/c/members\";

patch(Members.prototype, {
    patchedMember() {},
});
");
    // files that are never reported
    write(root, "module_gc/static/tests/ghost_tests.js", "/** @odoo-module **/
import { Component } from \"@odoo/owl\";

export class TestsHost extends Component {
    static template = \"module_gc.TestsHost\";
    static components = {};
}
");
    write(root, "module_gc/static/tests/ghost_tests.xml", "<templates>
    <t t-name=\"module_gc.TestsHost\">
        <GhostInTests nope=\"1\"/>
        <span t-out=\"this.nopeMember\"/>
    </t>
</templates>
");
    write(root, "module_gc/static/lib/lib_host.js", "/** @odoo-module **/
import { Component } from \"@odoo/owl\";

export class LibHost extends Component {
    static template = \"module_gc.LibHost\";
    static components = {};
}
");
    write(root, "module_gc/static/lib/lib_host.xml", "<templates>
    <t t-name=\"module_gc.LibHost\">
        <GhostInLib nope=\"1\"/>
        <span t-out=\"this.nopeMember\"/>
    </t>
</templates>
");
}

fn gc(rig: &crate::registry_support::Rig, relative: &str) -> String {
    rig.path(&format!("module_gc/static/src/c/{relative}"))
}

// ———————————————————————————————————————————————— G-1 ————————————————————————————————————————————————————————————

#[test]
/// G-1: the props are read from every form, and anything not understood makes the list incomplete (silent): a literal,
/// an array, `...Other.props`, a spread of an imported constant, an unreadable spread, `X.props = ..`, `Object.assign(X, ..)`,
/// `X.props.push`, `"*"` and empty `useProps()`, no props, `.optional()`, `optional: true`, a patch, `defaultProps`,
/// an unreadable `defaultProps`, a type that is not literally `t.`, `slots`, a class that is not found. Seen through
/// OLS05082 and OLS05083.
fn test_g1_forms_of_props() {
    let rig = rig(false);
    write_g(&rig.root, owl3());
    fg_start!(rig, odoo, session, events);
    let forms = Doc::unopened(&gc(&rig, "forms.xml"));
    let sev = prop_severity();
    let mut r = Report::default();
    let line = |snippet: &str| forms.line(snippet);
    let unknown = |snippet: &str, prop: &str, component: &str| want(span(&forms, snippet), sev, m_prop(prop, component));
    let missing = |snippet: &str, prop: &str, component: &str| want(span(&forms, snippet), WARNING, m_missing(prop, component));

    r.check("literal object: an unknown name is reported on the attribute name, optional ones are not required", || {
        expect_reports_on(&mut session, &forms.path, UNKNOWN_PROP, line("nope_lit"), &[unknown("<Child label=\"'a'\" |nope_lit|=\"1\"/>", "nope_lit", "Child")]);
        expect_reports_on(&mut session, &forms.path, MISSING_PROP, line("<Child count=\"1\"/>"), &[missing("<|Child| count=\"1\"/>", "label", "Child")]);
        expect_silent_line(&mut session, &forms, "<Child label=\"'ok'\" count=\"1\"");
    });
    r.check("`.bind`, `.translate` cut off, `t-` attributes skipped, `t-props` makes the list unknowable", || {
        expect_silent_line(&mut session, &forms, "label.translate=\"Plain\"");
        expect_silent_line(&mut session, &forms, "t-props=\"this.extras\"");
        expect_silent_line(&mut session, &forms, "t-ref=\"r\"");
    });
    r.check("an alias of the map names the class, a subclass inherits the props of its parent", || {
        expect_reports_on(&mut session, &forms.path, UNKNOWN_PROP, line("nope_alias"), &[unknown("<Alias label=\"'a'\" |nope_alias|=\"1\"/>", "nope_alias", "Child")]);
        expect_reports_on(&mut session, &forms.path, UNKNOWN_PROP, line("nope_kid"), &[unknown("<Kid label=\"'a'\" |nope_kid|=\"1\"/>", "nope_kid", "Kid")]);
        expect_reports_on(&mut session, &forms.path, MISSING_PROP, line("<Kid count=\"1\"/>"), &[missing("<|Kid| count=\"1\"/>", "label", "Kid")]);
    });
    r.check("`...Other.props` (Owl 2) or a spread of the props constant (Owl 3): the spread names and the own ones", || {
        expect_reports_on(&mut session, &forms.path, UNKNOWN_PROP, line("nope_spread"), &[unknown("extra=\"true\" |nope_spread|=\"1\"/>", "nope_spread", "Spread")]);
        expect_reports_on(&mut session, &forms.path, MISSING_PROP, line("<Spread label=\"'a'\"/>"), &[missing("<|Spread| label=\"'a'\"/>", "extra", "Spread")]);
    });
    r.check("spread of an imported constant", || {
        expect_reports_on(&mut session, &forms.path, UNKNOWN_PROP, line("nope_shared"), &[unknown("own=\"'o'\" |nope_shared|=\"1\"/>", "nope_shared", "Shared")]);
        expect_reports_on(&mut session, &forms.path, MISSING_PROP, line("<Shared own=\"'o'\"/>"), &[missing("<|Shared| own=\"'o'\"/>", "tint", "Shared")]);
    });
    r.check("a spread that cannot be read: silent, unknown and missing", || {
        expect_silent_line(&mut session, &forms, "nope_murky");
    });
    r.check("`Object.assign(X, { props })`: silent", || {
        expect_silent_line(&mut session, &forms, "nope_altered");
    });
    r.check("array of names: `name?` is optional", || {
        expect_reports_on(&mut session, &forms.path, UNKNOWN_PROP, line("nope_listed"), &[unknown("caption=\"'c'\" |nope_listed|=\"1\"/>", "nope_listed", "Listed")]);
        expect_reports_on(&mut session, &forms.path, MISSING_PROP, line("<Listed size=\"1\"/>"), &[missing("<|Listed| size=\"1\"/>", "caption", "Listed")]);
    });
    r.check("`\"*\"` (Owl 2) or empty `useProps()` (Owl 3), and no props declared: silent", || {
        expect_silent_line(&mut session, &forms, "nope_loose");
        expect_silent_line(&mut session, &forms, "nope_bare");
    });
    r.check("`slots` is never required; the title is", || {
        expect_silent_line(&mut session, &forms, "<Slotted title=");
        expect_reports_on(&mut session, &forms.path, MISSING_PROP, line("<Slotted/>"), &[missing("<|Slotted|/>", "title", "Slotted")]);
    });
    r.check("a child class that is not found (an import that does not resolve): silent", || {
        expect_silent_line(&mut session, &forms, "nope_nowhere");
    });
    r.check("a dynamic component, a plain element, a lower case tag: silent", || {
        expect_silent_line(&mut session, &forms, "nope_dyn");
        expect_silent_line(&mut session, &forms, "nope_div");
        expect_silent_line(&mut session, &forms, "nope_lower");
    });
    r.check("an unknown name that the child's file never spells is reported (Info in Owl 3, Warning in Owl 2)", || {
        expect_reports_on(&mut session, &forms.path, UNKNOWN_PROP, line("phantom"), &[unknown("label=\"'a'\" |phantom|=\"1\"/>", "phantom", "Child")]);
    });
    if owl3() {
        r.check("Owl 3: a name that the child's file spells as a word is silent", || {
            expect_silent_line(&mut session, &forms, "ghost=\"1\"");
        });
        r.check("Owl 3: a type that is not literally `t.` is not required, one that is, is", || {
            expect_reports_on(&mut session, &forms.path, MISSING_PROP, line("<Wild/>"), &[missing("<|Wild|/>", "level", "Wild")]);
        });
        r.check("Owl 3: the `.signal` suffix is cut off", || {
            expect_silent_line(&mut session, &forms, "label.signal=");
        });
    } else {
        r.check("Owl 2: the same name is reported although the file spells it", || {
            expect_reports_on(&mut session, &forms.path, UNKNOWN_PROP, line("ghost=\"1\""), &[unknown("label=\"'a'\" |ghost|=\"1\"/>", "ghost", "Child")]);
        });
        r.check("Owl 2: `class` that the child does not declare is a prop that does not exist", || {
            expect_reports_on(&mut session, &forms.path, UNKNOWN_PROP, line("class=\"'x'\""), &[unknown("label=\"'a'\" |class|=\"'x'\"/>", "class", "Child")]);
        });
        r.check("Owl 2: `X.props = {..}` after the class is read", || {
            expect_reports_on(&mut session, &forms.path, UNKNOWN_PROP, line("nope_assigned"), &[unknown("amount=\"1\" |nope_assigned|=\"1\"/>", "nope_assigned", "Assigned")]);
        });
        r.check("Owl 2: `X.props.push(..)` elsewhere: the list is not complete, silent", || {
            expect_silent_line(&mut session, &forms, "nope_pushed");
        });
        r.check("Owl 2: a prop with a default is not required, one without is", || {
            expect_reports_on(&mut session, &forms.path, MISSING_PROP, line("<Defaulted/>"), &[missing("<|Defaulted|/>", "mode", "Defaulted")]);
        });
        r.check("Owl 2: an unreadable `defaultProps`: nothing is required", || {
            expect_silent_line(&mut session, &forms, "<MurkyDefaults/>");
        });
        r.check("Owl 2: a prop that a patch adds is known and never required", || {
            expect_reports_on(&mut session, &forms.path, UNKNOWN_PROP, line("nope_patched"), &[unknown("added=\"'y'\" |nope_patched|=\"1\"/>", "nope_patched", "Patched")]);
            expect_reports_on(&mut session, &forms.path, MISSING_PROP, line("<Patched/>"), &[missing("<|Patched|/>", "base", "Patched")]);
        });
    }
    r.check("the file reports nothing else", || {
        let unknown_total = count(&mut session, &forms.path, UNKNOWN_PROP);
        let missing_total = count(&mut session, &forms.path, MISSING_PROP);
        // unknown: lit, alias, kid, spread, shared, listed, phantom (+ Owl 2: ghost, class, assigned, patched)
        // missing: Child, Kid, Spread, Shared, Listed, Slotted (+ Owl 2: Defaulted, Patched; Owl 3: Wild)
        let expected_unknown = if owl3() { 7 } else { 11 };
        let expected_missing = if owl3() { 7 } else { 8 };
        assert_eq!(unknown_total, expected_unknown, "OLS05082 in forms.xml");
        assert_eq!(missing_total, expected_missing, "OLS05083 in forms.xml");
        expect_silent_all(&mut session, &forms.path, &[TAG_NOT_IN_COMPONENTS, UNKNOWN_MEMBER, UNKNOWN_WIDGET, UNKNOWN_VIEW_CLASS, UNKNOWN_SERVICE]);
    });
    r.finish("forms of props");
}

/// The line holding `snippet` has no report of OLS05082 or OLS05083
#[track_caller]
fn expect_silent_line(session: &mut SessionInfo, doc: &Doc, snippet: &str) {
    let line = doc.line(snippet);
    for code in [UNKNOWN_PROP, MISSING_PROP, TAG_NOT_IN_COMPONENTS] {
        let found = on_line(session, &doc.path, code, line);
        assert!(found.is_empty(), "{code} on the line of {snippet:?}: {:?}", found.iter().map(|d| d.message.clone()).collect::<Vec<_>>());
    }
}

// ———————————————————————————————————————————————— G-2 ————————————————————————————————————————————————————————————

#[test]
/// G-2: OLS05081 on the tag name when the tag is in no `static components` map the design lists (the owner, its parents, the
/// subclasses that use the same template, the assigned forms `X.components = ..`, `X.components.K = ..`,
/// `Object.assign(X.components, ..)`, a patch); silent for `Portal`, `Suspense`, `ErrorBoundary`, a map with an unreadable part,
/// `this.constructor.components`, a template that no class or several classes own, a dynamic tag, plain elements, and the
/// files in `static/tests` and `static/lib`.
fn test_g2_tag_not_in_static_components() {
    let rig = rig(false);
    write_g(&rig.root, owl3());
    fg_start!(rig, odoo, session, events);
    let hosts = Doc::unopened(&gc(&rig, "hosts.xml"));
    let mut r = Report::default();
    let tag = |snippet: &str, name: &str, owner: &str| want(span(&hosts, snippet), WARNING, m_tag(name, owner));
    r.check("exactly these tags, with the name of the owner in the message and the closest name as the suggestion", || {
        expect_reports(&mut session, &hosts.path, TAG_NOT_IN_COMPONENTS, &[
            tag("<|Ghost| label=\"'a'\"/>", "Ghost", "HostPlain"),
            tag("<|Chld| label=\"'a'\"/>", "Chld", "HostPlain").suggests("Child"),
            tag("<|GhostSub| label=\"'a'\"/>", "GhostSub", "HostSub"),
            tag("<|GhostInherit| label=\"'a'\"/>", "GhostInherit", "HostInherit"),
            tag("<|GhostAssigned| label=\"'a'\"/>", "GhostAssigned", "HostAssigned"),
            tag("<|GhostPatched|/>", "GhostPatched", "HostPatched"),
            tag("<|GhostOnce|/>", "GhostOnce", "HostOnce"),
        ]);
    });
    r.check("silent: the own map, an alias, a map of a subclass with the same template, the spread map, the map of a parent", || {
        // (`Host` and `HostSame` share a template: whatever the owner is, a tag of the subclass's map is never reported)
        let found = reports(&mut session, &hosts.path, TAG_NOT_IN_COMPONENTS);
        for name in ["Child", "Alias", "FromSame", "Own"] {
            assert!(!found.iter().any(|d| d.message.contains(&format!("'{name}'"))), "{name} is reported: {found:?}");
        }
    });
    r.check("silent: `X.components = ..`, `X.components.K = ..`, `Object.assign(X.components, ..)`, a patch", || {
        let found = reports(&mut session, &hosts.path, TAG_NOT_IN_COMPONENTS);
        for name in ["ByKey", "ByAssign", "FromPatch"] {
            assert!(!found.iter().any(|d| d.message.contains(&format!("'{name}'"))), "{name} is reported: {found:?}");
        }
    });
    r.check("silent: Portal, Suspense, ErrorBoundary, plain elements, a dynamic tag", || {
        let found = reports(&mut session, &hosts.path, TAG_NOT_IN_COMPONENTS);
        for name in ["Portal", "Suspense", "ErrorBoundary", "div", "span", "t"] {
            assert!(!found.iter().any(|d| d.message.contains(&format!("'{name}'"))), "{name} is reported: {found:?}");
        }
    });
    r.check("silent: a map with a part that cannot be read, a class that mentions this.constructor.components", || {
        let found = reports(&mut session, &hosts.path, TAG_NOT_IN_COMPONENTS);
        for name in ["GhostMurky", "GhostCtor"] {
            assert!(!found.iter().any(|d| d.message.contains(&format!("'{name}'"))), "{name} is reported: {found:?}");
        }
    });
    r.check("silent: a template that two classes own, a template that no class owns", || {
        let found = reports(&mut session, &hosts.path, TAG_NOT_IN_COMPONENTS);
        for name in ["GhostShared", "GhostNoOwner"] {
            assert!(!found.iter().any(|d| d.message.contains(&format!("'{name}'"))), "{name} is reported: {found:?}");
        }
    });
    r.check("silent: templates in static/tests and in static/lib", || {
        let tests = rig.path("module_gc/static/tests/ghost_tests.xml");
        let lib = rig.path("module_gc/static/lib/lib_host.xml");
        expect_silent_all(&mut session, &tests, &[TAG_NOT_IN_COMPONENTS, UNKNOWN_PROP, MISSING_PROP, UNKNOWN_MEMBER]);
        // the server may not load files of `static/lib` at all: then there is nothing to report
        if session.file_mgr().get_file_info(&lib).is_some() {
            expect_silent_all(&mut session, &lib, &[TAG_NOT_IN_COMPONENTS, UNKNOWN_PROP, MISSING_PROP, UNKNOWN_MEMBER]);
        }
    });
    r.finish("tag not in static components");
}

// ———————————————————————————————————————————————— G-3 ————————————————————————————————————————————————————————————

fn scratch_js(owl3: bool) -> String {
    let typed = if owl3 {
        "export class Typed extends Component {
    static template = \"module_gc.Typed\";
    props = useProps({ mode: t.selection([\"compact\", \"full\"]), size: t.number().optional() });
}"
    } else {
        "export class Typed extends Component {
    static template = \"module_gc.Typed\";
    static props = { mode: String, size: { type: Number, optional: true } };
}"
    };
    format!(
        "/** @odoo-module **/
{}
import {{ Child }} from \"./child\";

{typed}

export class Scratch extends Component {{
    static template = \"module_gc.Scratch\";
    static components = {{ Child, Typed }};
}}
",
        imports(owl3, "useProps, t")
    )
}

fn scratch_xml(body: &str) -> String {
    format!("<templates>\n    <t t-name=\"module_gc.Scratch\">\n        <div class=\"o_scratch\">\n{body}\n        </div>\n    </t>\n    <t t-name=\"module_gc.Typed\">\n        <span/>\n    </t>\n</templates>\n")
}

#[test]
/// G-3: OLS05082 on the attribute name (Warning in Owl 2, Info in Owl 3) and OLS05083 on the tag name (one report per
/// missing prop); `t-` attributes are skipped, `.bind` and `.translate` cut off, `t-props` silences both; the text is
/// edited in the editor and the reports follow.
fn test_g3_unknown_and_missing_props() {
    let rig = rig(false);
    write_g(&rig.root, owl3());
    write(&rig.root, "module_gc/static/src/c/scratch.js", &scratch_js(owl3()));
    write(&rig.root, "module_gc/static/src/c/scratch.xml", &scratch_xml(""));
    fg_start!(rig, odoo, session, events);
    let mut scratch = Doc::open(&mut session, &gc(&rig, "scratch.xml"));
    let sev = prop_severity();
    let mut r = Report::default();
    let body = |session: &mut SessionInfo, scratch: &mut Doc, text: &str| {
        scratch.set_text(session, &scratch_xml(&format!("            {text}")));
    };
    r.check("one unknown prop: code, severity, range of the attribute name, message", || {
        body(&mut session, &mut scratch, "<Child label=\"'a'\" bogus=\"1\"/>");
        expect_reports(&mut session, &scratch.path, UNKNOWN_PROP, &[want(span(&scratch, "label=\"'a'\" |bogus|=\"1\""), sev, m_prop("bogus", "Child"))]);
        expect_silent(&mut session, &scratch.path, MISSING_PROP);
    });
    r.check("a missing prop: the report is on the tag name", || {
        body(&mut session, &mut scratch, "<Typed/>");
        let range = span(&scratch, "<|Typed|/>");
        expect_reports(&mut session, &scratch.path, MISSING_PROP, &[want(range, WARNING, m_missing("mode", "Typed"))]);
        body(&mut session, &mut scratch, "<Child/>");
        let range = span(&scratch, "<|Child|/>");
        expect_reports(&mut session, &scratch.path, MISSING_PROP, &[want(range, WARNING, m_missing("label", "Child"))]);
    });
    r.check("`t-props` on the tag: nothing is reported, unknown or missing", || {
        body(&mut session, &mut scratch, "<Child t-props=\"this.x\" bogus=\"1\"/>");
        expect_silent_all(&mut session, &scratch.path, &[UNKNOWN_PROP, MISSING_PROP]);
    });
    r.check("a prop given with the suffixes `.bind` and `.translate`, and `t-` attributes: the props are given, no report", || {
        body(&mut session, &mut scratch, "<Child label.translate=\"x\" onPick.bind=\"this.pick\" t-if=\"true\" t-key=\"1\" t-on-click=\"this.pick\"/>");
        expect_silent_all(&mut session, &scratch.path, &[UNKNOWN_PROP, MISSING_PROP]);
    });
    r.check("a required prop that is given and an optional one that is left out: nothing", || {
        body(&mut session, &mut scratch, "<Typed mode=\"'full'\"/>");
        expect_silent_all(&mut session, &scratch.path, &[UNKNOWN_PROP, MISSING_PROP]);
    });
    r.check("an unknown and a missing prop on the same tag", || {
        body(&mut session, &mut scratch, "<Typed bogus_two=\"1\"/>");
        expect_reports(&mut session, &scratch.path, UNKNOWN_PROP, &[want(span(&scratch, "<Typed |bogus_two|=\"1\"/>"), sev, m_prop("bogus_two", "Typed"))]);
        expect_reports(&mut session, &scratch.path, MISSING_PROP, &[want(span(&scratch, "<|Typed| bogus_two=\"1\"/>"), WARNING, m_missing("mode", "Typed"))]);
    });
    r.check("the tag is closed by an end tag: the same reports", || {
        body(&mut session, &mut scratch, "<Child bogus_three=\"1\"></Child>");
        expect_reports(&mut session, &scratch.path, UNKNOWN_PROP, &[want(span(&scratch, "<Child |bogus_three|=\"1\">"), sev, m_prop("bogus_three", "Child"))]);
        expect_reports(&mut session, &scratch.path, MISSING_PROP, &[want(span(&scratch, "<|Child| bogus_three=\"1\">"), WARNING, m_missing("label", "Child"))]);
    });
    r.check("after non-ASCII text on the line, the range counts UTF-16 units", || {
        body(&mut session, &mut scratch, "<span title=\"é日本😀\"/><Child label=\"'a'\" bogus_four=\"1\"/>");
        expect_reports(&mut session, &scratch.path, UNKNOWN_PROP, &[want(span(&scratch, "label=\"'a'\" |bogus_four|=\"1\""), sev, m_prop("bogus_four", "Child"))]);
    });
    r.check("the text is fixed: the reports go", || {
        body(&mut session, &mut scratch, "<Child label=\"'a'\"/>");
        expect_silent_all(&mut session, &scratch.path, &[UNKNOWN_PROP, MISSING_PROP]);
    });
    r.finish("unknown and missing props");
}

#[test]
/// The setting `diagnostic_settings = { OLS05082 = "Error" }` is kept in both versions (the Info of Owl 3 is the default
/// only); the other one, `Disabled`, removes the code.
fn test_g3_explicit_severity_of_unknown_prop() {
    let rig = rig(false);
    write_g(&rig.root, owl3());
    fg_start!(rig, odoo, session, events, false, &[], &[(UNKNOWN_PROP, DiagnosticSetting::Error), (MISSING_PROP, DiagnosticSetting::Disabled)]);
    let forms = Doc::unopened(&gc(&rig, "forms.xml"));
    let mut r = Report::default();
    r.check("OLS05082 is an Error with the setting", || {
        expect_reports_on(&mut session, &forms.path, UNKNOWN_PROP, forms.line("nope_lit"), &[want(span(&forms, "<Child label=\"'a'\" |nope_lit|=\"1\"/>"), ERROR, m_prop("nope_lit", "Child"))]);
    });
    r.check("OLS05083 is gone with its setting", || expect_silent(&mut session, &forms.path, MISSING_PROP));
    r.finish("explicit severity");
}

// ———————————————————————————————————————————————— G-4 ————————————————————————————————————————————————————————————

#[test]
/// G-4: OLS05084 (Info) on the identifier. Owl 3 checks `this.x`, Owl 2 the bare names. A name is known when it occurs as a
/// word in the files of the class chain, of subclasses with the same template, of their patches (also of another module, and
/// a patch whose target does not resolve). Silent for `Object.assign(this, ..)`, a class whose parent does not resolve, a
/// template that another owner calls, in Owl 2 an extension template, a local set by `t-set` or `t-as`, the members of the
/// base `Component`, the second name of a chain, JS globals.
fn test_g4_unknown_template_member() {
    let rig = rig(false);
    write_g(&rig.root, owl3());
    fg_start!(rig, odoo, session, events);
    let members = Doc::unopened(&gc(&rig, "members.xml"));
    let ext = Doc::unopened(&gc(&rig, "members_ext.xml"));
    let m_prefix = if owl3() { "this." } else { "" };
    let mut r = Report::default();
    let member = |snippet: &str, name: &str, component: &str| want(span(&members, snippet), INFO, m_member(name, component));
    r.check("exactly these: a typo (with its suggestion), a name defined nowhere, a handler (Owl 2 also the bare `bareName`)", || {
        let mut wants = vec![
            member(&format!("t-out=\"{m_prefix}|onClik|\""), "onClik", "Members").suggests("onClick"),
            member(&format!("t-out=\"{m_prefix}|nowhereDefined|\""), "nowhereDefined", "Members"),
            member(&format!("t-on-click=\"{m_prefix}|onClik2|\""), "onClik2", "Members").suggests("onClick"),
        ];
        if !owl3() {
            wants.push(member("t-out=\"|bareName|\"", "bareName", "Members"));
        }
        expect_reports(&mut session, &members.path, UNKNOWN_MEMBER, &wants);
    });
    r.check("silent: members of the class, a getter, a field, `state`, `props`, `env`, `render` of Component, a deeper name", || {
        let found = reports(&mut session, &members.path, UNKNOWN_MEMBER);
        for name in ["onClick", "total", "items", "state", "props", "env", "render", "nothing"] {
            assert!(!found.iter().any(|d| d.message == m_member(name, "Members")), "{name} is reported: {found:?}");
        }
    });
    r.check("silent: a name that the parent class, a subclass with the same template, or a patch of another module defines", || {
        let found = reports(&mut session, &members.path, UNKNOWN_MEMBER);
        for name in ["fromBase", "patchedMember"] {
            assert!(!found.iter().any(|d| d.message == m_member(name, "Members")), "{name} is reported: {found:?}");
        }
    });
    r.check("silent: a word that only a comment of the class file spells, a patch whose target does not resolve", || {
        let found = reports(&mut session, &members.path, UNKNOWN_MEMBER);
        for name in ["commentOnly", "fromUnresolved"] {
            assert!(!found.iter().any(|d| d.message == m_member(name, "Members")), "{name} is reported: {found:?}");
        }
    });
    r.check("silent: JS globals, locals of `t-foreach`/`t-as` and `t-set`, a bare name in Owl 3", || {
        let found = reports(&mut session, &members.path, UNKNOWN_MEMBER);
        for name in ["Math", "item", "setLocal"] {
            assert!(!found.iter().any(|d| d.message.contains(&format!("'{name}'"))), "{name} is reported: {found:?}");
        }
        if !owl3() {
            // in Owl 2 a bare name is a member: it is checked like `this.name` in Owl 3 (`bareName` is defined nowhere)
        }
    });
    r.check("silent: `Object.assign(this, ..)`, a class whose parent does not resolve, a template that another owner calls", || {
        let found = reports(&mut session, &members.path, UNKNOWN_MEMBER);
        for name in ["dynamicName", "orphanedName", "calleeOnly"] {
            assert!(!found.iter().any(|d| d.message.contains(&format!("'{name}'"))), "{name} is reported: {found:?}");
        }
    });
    if !owl3() {
        r.check("Owl 2: a bare name that nobody defines is a member that is missing", || {
            let found = reports(&mut session, &members.path, UNKNOWN_MEMBER);
            assert!(found.iter().any(|d| d.message == m_member("bareName", "Members")), "bareName is not reported: {found:?}");
        });
    } else {
        r.check("Owl 3: the bare name is no member and is not reported", || {
            let found = reports(&mut session, &members.path, UNKNOWN_MEMBER);
            assert!(!found.iter().any(|d| d.message.contains("bareName")), "{found:?}");
        });
    }
    r.check("an extension template is silent (Owl 2: by its rule; Owl 3: a bare name is no member)", || {
        expect_silent(&mut session, &ext.path, UNKNOWN_MEMBER);
    });
    r.check("the other codes are silent in the file", || {
        expect_silent_all(&mut session, &members.path, &[UNKNOWN_PROP, MISSING_PROP, TAG_NOT_IN_COMPONENTS]);
    });
    r.finish("unknown template member");
}

// ———————————————————————————————————————————————— G-5 ————————————————————————————————————————————————————————————

fn rf_child_js(owl3: bool, bogus: bool, label_optional: bool) -> String {
    let label = if owl3 {
        if label_optional { "t.string().optional()" } else { "t.string()" }
    } else if label_optional {
        "{ type: String, optional: true }"
    } else {
        "String"
    };
    let bogus_line = if bogus {
        if owl3 { "    bogus_rf: t.string().optional(),\n" } else { "    bogus_rf: { type: String, optional: true },\n" }
    } else {
        ""
    };
    if owl3 {
        format!("/** @odoo-module **/
import {{ Component, useProps, t }} from \"@odoo/owl\";

export class RfChild extends Component {{
    static template = \"module_gc_rf.RfChild\";
    props = useProps({{
    label: {label},
{bogus_line}    }});
}}
")
    } else {
        format!("/** @odoo-module **/
import {{ Component }} from \"@odoo/owl\";

export class RfChild extends Component {{
    static template = \"module_gc_rf.RfChild\";
    static props = {{
    label: {label},
{bogus_line}    }};
}}
")
    }
}

fn rf_parent_js(ghost: bool, member: bool) -> String {
    format!("/** @odoo-module **/
import {{ Component }} from \"@odoo/owl\";
import {{ RfChild }} from \"./rf_child\";
import {{ RfGhost }} from \"./rf_ghost\";

export class RfParent extends Component {{
    static template = \"module_gc_rf.RfParent\";
    static components = {{ RfChild{} }};
{}}}

export class RfOther extends Component {{
    static template = \"module_gc_rf.RfOther\";
    static components = {{ RfChild }};
}}
", if ghost { ", RfGhost" } else { "" }, if member { "\n    rfMissing() {}\n" } else { "" })
}

fn rf_templates(owl3: bool) -> (String, String) {
    let m = |name: &str| if owl3 { format!("this.{name}") } else { name.to_string() };
    let parent = format!("<templates>
    <t t-name=\"module_gc_rf.RfParent\">
        <div class=\"o_rf_parent\">
            <RfChild label=\"'x'\" bogus_rf=\"1\"/>
            <RfChild/>
            <RfGhost/>
            <span class=\"rf_member\" t-out=\"{}\"/>
        </div>
    </t>
</templates>
", m("rfMissing"));
    let other = "<templates>
    <t t-name=\"module_gc_rf.RfOther\">
        <div class=\"o_rf_other\">
            <RfChild label=\"'y'\" bogus_rf=\"2\"/>
        </div>
    </t>
    <t t-name=\"module_gc_rf.RfChild\">
        <span/>
    </t>
    <t t-name=\"module_gc_rf.RfGhost\">
        <span/>
    </t>
</templates>
".to_string();
    (parent, other)
}

#[test]
/// G-5, both directions: each XML file is validated again when the props or components of a class it relied on, or the words
/// of its JS, change: in the editor, on the disk (a watched file event), when a JS file is created in another module, and
/// when a JS file stops parsing (silent while it does, the reports return when it is repaired). The XML files are not touched.
fn test_g5_refresh_both_directions() {
    let rig = rig(false);
    let owl3 = owl3();
    write_module(&rig.root, "module_gc_rf", &["web"], &[]);
    let (parent_xml, other_xml) = rf_templates(owl3);
    write(&rig.root, "module_gc_rf/static/src/rf_child.js", &rf_child_js(owl3, false, false));
    write(&rig.root, "module_gc_rf/static/src/rf_ghost.js", "/** @odoo-module **/
import { Component } from \"@odoo/owl\";

export class RfGhost extends Component {
    static template = \"module_gc_rf.RfGhost\";
}
");
    write(&rig.root, "module_gc_rf/static/src/rf_parent.js", &rf_parent_js(false, false));
    write(&rig.root, "module_gc_rf/static/src/rf_parent.xml", &parent_xml);
    write(&rig.root, "module_gc_rf/static/src/rf_other.xml", &other_xml);
    write_module(&rig.root, "module_gc_rf_patch", &["module_gc_rf"], &[]);
    fg_start!(rig, odoo, session, events);
    let p = |name: &str| rig.path(&format!("module_gc_rf/static/src/{name}"));
    let parent_doc = Doc::open(&mut session, &p("rf_parent.xml"));
    let other_doc = Doc::unopened(&p("rf_other.xml"));
    let mut child = Doc::open(&mut session, &p("rf_child.js"));
    let mut parent_js = Doc::open(&mut session, &p("rf_parent.js"));
    let mut r = Report::default();
    let sev = prop_severity();
    // the reports of the parent template for a state of the files: which of the four are present
    let check = |session: &mut SessionInfo, parent_doc: &Doc, bogus_known: bool, label_optional: bool, ghost: bool, member: bool| {
        let mut unknown = vec![];
        if !bogus_known {
            unknown.push(want(span(parent_doc, "<RfChild label=\"'x'\" |bogus_rf|=\"1\"/>"), sev, m_prop("bogus_rf", "RfChild")));
        }
        expect_reports(session, &parent_doc.path, UNKNOWN_PROP, &unknown);
        let mut missing = vec![];
        if !label_optional {
            missing.push(want(span(parent_doc, "<|RfChild|/>"), WARNING, m_missing("label", "RfChild")));
        }
        expect_reports(session, &parent_doc.path, MISSING_PROP, &missing);
        let mut tags = vec![];
        if !ghost {
            tags.push(want(span(parent_doc, "<|RfGhost|/>"), WARNING, m_tag("RfGhost", "RfParent")));
        }
        expect_reports(session, &parent_doc.path, TAG_NOT_IN_COMPONENTS, &tags);
        let mut members = vec![];
        if !member {
            let prefix = if owl3 { "this." } else { "" };
            members.push(want(span(parent_doc, &format!("t-out=\"{prefix}|rfMissing|\"")), INFO, m_member("rfMissing", "RfParent")));
        }
        expect_reports(session, &parent_doc.path, UNKNOWN_MEMBER, &members);
    };
    r.check("start: all four reports", || check(&mut session, &parent_doc, false, false, false, false));
    r.check("a prop is added to the child (its file edited in the editor): OLS05082 disappears in both templates", || {
        child.set_text(&mut session, &rf_child_js(owl3, true, false));
        check(&mut session, &parent_doc, true, false, false, false);
        expect_silent(&mut session, &other_doc.path, UNKNOWN_PROP);
        assert_eq!(parent_doc.text(), parent_doc.original(), "the XML was touched");
    });
    r.check("and removed again: it returns in both", || {
        child.set_text(&mut session, &rf_child_js(owl3, false, false));
        check(&mut session, &parent_doc, false, false, false, false);
        expect_reports(&mut session, &other_doc.path, UNKNOWN_PROP, &[want(span(&other_doc, "<RfChild label=\"'y'\" |bogus_rf|=\"2\"/>"), sev, m_prop("bogus_rf", "RfChild"))]);
    });
    r.check("the required prop becomes optional: OLS05083 disappears; back: it returns", || {
        child.set_text(&mut session, &rf_child_js(owl3, false, true));
        check(&mut session, &parent_doc, false, true, false, false);
        child.set_text(&mut session, &rf_child_js(owl3, false, false));
        check(&mut session, &parent_doc, false, false, false, false);
    });
    r.check("the component is added to the map of the parent class: OLS05081 disappears; removed: it returns", || {
        parent_js.set_text(&mut session, &rf_parent_js(true, false));
        check(&mut session, &parent_doc, false, false, true, false);
        parent_js.set_text(&mut session, &rf_parent_js(false, false));
        check(&mut session, &parent_doc, false, false, false, false);
    });
    r.check("the member is added to the class: OLS05084 disappears; removed: it returns", || {
        parent_js.set_text(&mut session, &rf_parent_js(false, true));
        check(&mut session, &parent_doc, false, false, false, true);
        parent_js.set_text(&mut session, &rf_parent_js(false, false));
        check(&mut session, &parent_doc, false, false, false, false);
    });
    r.check("a patch file created in another module adds the member: OLS05084 disappears; deleted: it returns", || {
        let patch = rig.root.join("module_gc_rf_patch/static/src/rf_patch.js");
        write(&rig.root, "module_gc_rf_patch/static/src/rf_patch.js", "/** @odoo-module **/
import { patch } from \"@web/core/utils/patch\";
import { RfParent } from \"@module_gc_rf/rf_parent\";

patch(RfParent.prototype, {
    rfMissing() {},
});
");
        did_create(&mut session, &patch.sanitize());
        check(&mut session, &parent_doc, false, false, false, true);
        fs::remove_file(&patch).unwrap();
        did_delete(&mut session, &patch.sanitize());
        check(&mut session, &parent_doc, false, false, false, false);
    });
    r.check("the disk changes behind the editor: both directions", || {
        child.close(&mut session);
        let path = rig.root.join("module_gc_rf/static/src/rf_child.js");
        fs::write(&path, rf_child_js(owl3, true, true)).unwrap();
        did_change(&mut session, &path.sanitize());
        check(&mut session, &parent_doc, true, true, false, false);
        fs::write(&path, rf_child_js(owl3, false, false)).unwrap();
        did_change(&mut session, &path.sanitize());
        check(&mut session, &parent_doc, false, false, false, false);
        child = Doc::open(&mut session, &path.sanitize());
    });
    r.check("an edit that changes neither props nor words (a comment) leaves the reports as they are", || {
        child.reset(&mut session);
        let text = format!("// a comment line\n{}", rf_child_js(owl3, false, false));
        child.set_text(&mut session, &text);
        check(&mut session, &parent_doc, false, false, false, false);
        child.set_text(&mut session, &rf_child_js(owl3, false, false));
    });
    r.check("the child's file stops parsing: its tags are silent (the data of the last good parse serves features only)", || {
        child.reset(&mut session);
        let broken = format!("{}foo(\n", rf_child_js(owl3, false, false));
        child.set_text(&mut session, &broken);
        expect_silent_all(&mut session, &parent_doc.path, &[UNKNOWN_PROP, MISSING_PROP]);
        expect_silent_all(&mut session, &other_doc.path, &[UNKNOWN_PROP, MISSING_PROP]);
        expect_reports(&mut session, &parent_doc.path, TAG_NOT_IN_COMPONENTS, &[want(span(&parent_doc, "<|RfGhost|/>"), WARNING, m_tag("RfGhost", "RfParent"))]);
        child.set_text(&mut session, &rf_child_js(owl3, false, false));
        check(&mut session, &parent_doc, false, false, false, false);
    });
    r.check("the parent class's file stops parsing: nothing is reported for its template; repaired: they return", || {
        let broken = format!("{}foo(\n", rf_parent_js(false, false));
        parent_js.set_text(&mut session, &broken);
        expect_silent_all(&mut session, &parent_doc.path, &[TAG_NOT_IN_COMPONENTS, UNKNOWN_MEMBER, UNKNOWN_PROP, MISSING_PROP]);
        parent_js.set_text(&mut session, &rf_parent_js(false, false));
        check(&mut session, &parent_doc, false, false, false, false);
    });
    r.finish("refresh of the reports of G");
}

// ———————————————————————————————————————————— what holds for all codes ————————————————————————————————————————————

#[test]
/// `diagnostic_settings` turns each code off: a first session shows that every code has reports in the fixtures, a second one
/// has the six codes `Disabled` and sees none of them (a code that the server does not define yet fails at the first line).
fn test_diag_settings_disable_each_code() {
    let rig = rig(false);
    write_f(&rig.root, rig.major);
    write_g(&rig.root, owl3());
    let files = |rig: &crate::registry_support::Rig| {
        vec![
            dg(rig, "views/dg_views.xml"), dg(rig, "views/dg_ext.xml"), dg(rig, "static/src/uses.js"),
            gc(rig, "forms.xml"), gc(rig, "hosts.xml"), gc(rig, "members.xml"),
        ]
    };
    let total = |session: &mut SessionInfo, files: &[String], code: &str| -> usize { files.iter().map(|f| count(session, f, code)).sum() };
    let mut r = Report::default();
    {
        fg_start!(rig, odoo, session, events);
        let files = files(&rig);
        r.check("control: every code is reported in the fixtures", || {
            for code in ALL_CODES {
                assert!(total(&mut session, &files, code) > 0, "{code} is not reported anywhere in the fixtures");
            }
        });
    }
    {
        let settings: Vec<(&str, DiagnosticSetting)> = ALL_CODES.iter().map(|c| (*c, DiagnosticSetting::Disabled)).collect();
        fg_start!(rig, odoo, session, events, false, &[], &settings);
        let files = files(&rig);
        r.check("all seven are Disabled: none of them is reported", || {
            for code in ALL_CODES {
                assert_eq!(total(&mut session, &files, code), 0, "{code} is reported although it is Disabled");
            }
        });
    }
    r.finish("settings of the codes");
}

#[test]
/// Nothing is reported while the text does not parse: an XML file with typos that is not well formed (from the start, and
/// when the editor breaks a good file and repairs it), and a JS file with a syntax error. The strict parse keeps its own
/// diagnostic (OLS05000), the new codes are silent.
fn test_diag_nothing_while_the_text_does_not_parse() {
    let rig = rig(false);
    write_f(&rig.root, rig.major);
    write_module(&rig.root, "module_dg_broken", &["web"], &["views/dg_broken.xml"]);
    write(&rig.root, "module_dg_broken/views/dg_broken.xml", DG_VIEWS_BROKEN_XML);
    write(&rig.root, "module_dg_broken/static/src/uses_broken.js", DG_USES_BROKEN_JS);
    fg_start!(rig, odoo, session, events);
    let broken_xml = Doc::unopened(&rig.path("module_dg_broken/views/dg_broken.xml"));
    let broken_js = Doc::unopened(&rig.path("module_dg_broken/static/src/uses_broken.js"));
    let mut views = Doc::open(&mut session, &dg(&rig, "views/dg_views.xml"));
    let mut r = Report::default();
    r.check("a data file that is not well formed: its syntax error, none of the new codes", || {
        let codes = summary(&mut session, &broken_xml.path);
        assert!(codes.iter().any(|(c, _)| c == "OLS05000"), "no syntax diagnostic: {codes:?}");
        expect_silent_all(&mut session, &broken_xml.path, &ALL_CODES);
    });
    r.check("a JS file with a syntax error: none of the new codes", || {
        expect_silent_all(&mut session, &broken_js.path, &ALL_CODES);
    });
    r.check("the editor breaks a good file: the reports go, only OLS05000 remains; repaired, they return", || {
        let good = views.original().to_string();
        assert!(count(&mut session, &views.path, UNKNOWN_WIDGET) > 0, "control: the good file has reports");
        let broken = good.replacen("</form>", "</form", 1);
        views.set_text(&mut session, &broken);
        let codes = summary(&mut session, &views.path);
        assert!(codes.iter().any(|(c, _)| c == "OLS05000"), "no syntax diagnostic: {codes:?}");
        expect_silent_all(&mut session, &views.path, &ALL_CODES);
        views.set_text(&mut session, &good);
        assert!(count(&mut session, &views.path, UNKNOWN_WIDGET) > 0, "the reports did not return");
        expect_silent(&mut session, &views.path, "OLS05000");
    });
    r.finish("text that does not parse");
}
