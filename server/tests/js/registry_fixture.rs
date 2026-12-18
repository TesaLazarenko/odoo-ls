//! The addons of the registry key tests (docs/work/js-impl/DESIGN-C.md), written into a temporary addons root:
//!
//! * `module_keys` depends on `web`. It registers keys of every form of section 2, uses them in JS and in XML (every
//!   row of section 4), and holds scratch files that the cases rewrite.
//! * `module_keys_far` depends on `web` only, so it is outside the dependency closure of `module_keys`.
//! * `module_keys_decoy` (the unloaded-modules case) spells the key only in ways a quoted search must not match.
//!
//! Every snippet a case looks for occurs once in its file.
#![allow(dead_code)]

use std::fs;
use std::path::Path;

pub const MANIFEST: &str = "{
    'name': 'Module Keys',
    'version': '1.0',
    'depends': ['web'],
    'data': ['views/keys_views.xml', 'views/life_views.xml'],
    'assets': {
        'web.assets_backend': ['module_keys/static/src/**/*'],
        'web.assets_unit_tests': ['module_keys/static/tests/**/*'],
    },
    'installable': True,
}
";

pub const MODEL_PY: &str = "from odoo import fields, models


class KeysThing(models.Model):
    _name = 'keys.thing'
    _description = 'Keys thing'

    name = fields.Char()
    amount = fields.Float()
    count = fields.Integer()
    partner_id = fields.Many2one('res.partner')
";

pub const CATEGORIES_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

export const keysRegistry = registry.category("keys_cat");
"#;

/// Every form of registration. The ignored forms are at the end.
pub const REGISTRATIONS_JS: &str = r#"/** @odoo-module **/
import { Component } from "@odoo/owl";
import { Registry, registry } from "@web/core/registry";
import { keysRegistry } from "@module_keys/core/categories";

const KEY_NAME = "keys_const";
const servicesRegistry = registry.category("services");

export class KeysBadge extends Component {}
export class KeysNumeric extends Component {}
export class KeysPublic extends Component {}
export class KeysAction extends Component {}

export const keysBadgeField = {
    component: KeysBadge,
    supportedTypes: ["char"],
};
export const keysNumericField = {
    component: KeysNumeric,
    supportedTypes: ["float", "integer"],
};
export const keysAlpha = {
    start() {
        return { ping() {} };
    },
};
export const keysBeta = {
    start() {
        return {};
    },
};
const keysView = {};
const keysWidget = {};
const keysExamples = [];
function formatMoney(value) {
    return String(value);
}
function computeKey() {
    return "keys_computed";
}
function categoryName() {
    return "services";
}
function registerKeysTour(name) {}

registry.category("services").add("keys_alpha", keysAlpha);
registry.category("services").add("keys.dotted", keysBeta);
registry.category("services").add("keys-dashed", keysBeta);
registry.category("services").add(`keys_tick`, keysBeta);
registry.category("services").add(KEY_NAME, keysBeta);
servicesRegistry.add("keys_via_const", keysBeta);
registry.category("services").add("keys_chain_a", keysBeta).add("keys_chain_b", keysBeta);
registry.category("services").add("keys_forced", keysBeta);
registry.category("services").add("keys_forced", keysAlpha, { force: true });
registry.category("services").add("keys_static", keysBeta);
registry.category("services").add("keys_xprop", keysBeta);
registry.category("services").add("keys_listed", keysBeta);
registry.category("services").add("keys_shared", keysBeta);
registry.category("services").add("keys_alpha_extra", keysBeta);
/* 😀😀 */ registry.category("services").add("keys_after_emoji", keysBeta);
const accents = "naïve 日本 😀"; registry.category("services").add("keys_unicode", keysBeta);
function addLocal() {
    const local = registry.category("services");
    local.add("keys_local_const", keysBeta);
}
registry.category("keys_cat").category("sub").add("keys_deep", keysBeta);
keysRegistry.add("keys_imported", keysBeta);
keysRegistry.add("keys_imported_second", keysBeta);

registry.category("fields").add("keys_badge", keysBadgeField);
registry.category("fields").add("list.keys_badge", keysBadgeField);
registry.category("fields").add("keys_view.keys_badge", keysBadgeField);
registry.category("fields").add("form.keys_formonly", keysBadgeField);
registry.category("fields").add("kanban.keys_tile", keysBadgeField);
registry.category("fields").add("card.keys_tile", keysBadgeField);
registry.category("fields").add("keys_numeric", keysNumericField);
registry.category("views").add("keys_view", keysView);
registry.category("actions").add("keys_action", KeysAction);
registry.category("actions").add("keys_action_other", KeysAction);
registry.category("view_widgets").add("keys_widget", keysWidget);
registry.category("formatters").add("keys_money", formatMoney);
registry.category("kanban_examples").add("keys_examples", keysExamples);
registry.category("public_components").add("KeysPublic", KeysPublic);

// Ignored forms: nothing of these is a key
registry.category("services").add(computeKey(), keysBeta);
for (const name of ["keys_loop_a", "keys_loop_b"]) {
    registry.category("services").add(name, keysBeta);
}
registry.category(categoryName()).add("keys_var_category", keysBeta);
function addHidden(servicesRegistry) {
    servicesRegistry.add("keys_param_hidden", keysBeta);
}
const ownRegistry = new Registry();
ownRegistry.add("keys_own_registry", keysBeta);
registerKeysTour("keys_tour_x");
"#;

pub const CONSUMERS_JS: &str = r#"/** @odoo-module **/
import { Component } from "@odoo/owl";
import { registry } from "@web/core/registry";
import { useService } from "@web/core/utils/hooks";
import { keysRegistry } from "@module_keys/core/categories";

export class KeysConsumer extends Component {
    static template = "module_keys.KeysConsumer";
    static services = ["keys_static"];

    setup() {
        this.alpha = useService("keys_alpha");
        this.dotted = useService("keys.dotted");
        this.dashed = useService("keys-dashed");
        this.ticked = useService("keys_tick");
        this.constant = useService("keys_const");
        this.viaConst = useService("keys_via_const");
        this.chainA = useService("keys_chain_a");
        this.chainB = useService("keys_chain_b");
        this.forced = useService("keys_forced");
        this.localConst = useService("keys_local_const");
        this.orm = useService("orm");
        this.testOnly = useService("keys_test_only");
        this.farOnly = useService("keys_far_only");
        this.shared = useService("keys_shared");
        this.unknown = useService("keys_unknown_service");
        this.extra = useService("keys_alpha_extra");
        const emoji = "😀😀"; this.afterEmoji = useService("keys_after_emoji");
        const accents = "naïve 日本"; this.afterAccents = useService("keys_unicode");
        this.viaEnv = this.env.services.keys_alpha;
        this.viaIndex = this.env.services["keys_alpha"];
        this.viaThis = this.services.keys_alpha;
        this.label = "keys_alpha";
        this.computed = useService("keys_computed");
        this.looped = useService("keys_loop_a");
        this.variable = useService("keys_var_category");
        this.own = useService("keys_own_registry");
        this.tour = useService("keys_tour_x");
        this.hidden = useService("keys_param_hidden");
        this.has = registry.category("services").contains("keys_alpha");
        this.fetched = registry.category("services").get("keys_alpha");
        this.badge = registry.category("fields").get("keys_badge");
        this.imported = keysRegistry.get("keys_imported");
        this.deep = registry.category("keys_cat").category("sub").get("keys_deep");
        this.wrongCategory = registry.category("fields").get("keys_alpha");
    }
}
KeysConsumer.services = ["keys_xprop"];

export const keysConsumerService = {
    dependencies: ["keys_alpha", "orm"],
    start(env, { keys_alpha, orm }) {
        const { keys_alpha: copy } = env.services;
        return {};
    },
};
export const keysEnvOptions = { services: ["keys_listed"] };
export class KeysPlugin {
    static dependencies = ["keys_alpha"];
}
registry.category("services").remove("keys_alpha");
"#;

pub const CONSUMERS_XML: &str = r#"<templates xml:space="preserve">
    <t t-name="module_keys.KeysConsumer">
        <div class="o_keys">
            <span t-out="this.alpha" t-options='{"widget": "keys_badge"}'/>
        </div>
    </t>
</templates>
"#;

pub const TESTS_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("services").add("keys_test_only", { start() { return {}; } });
"#;

/// The file that the completion cases rewrite
pub const SCRATCH_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";
import { useService } from "@web/core/utils/hooks";
import { keysRegistry } from "@module_keys/core/categories";

const servicesRegistry = registry.category("services");
export function scratch() {
}
"#;

pub const SCRATCH_TESTS_JS: &str = r#"/** @odoo-module **/
import { useService } from "@web/core/utils/hooks";

export function scratchTests() {
}
"#;

pub const LIFE_REG_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("services").add("keys_life_a", { start() { return {}; } });
registry.category("services").add("keys_life_b", { start() { return {}; } });
"#;

pub const LIFE_FIELDS_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("fields").add("keys_life_field", {});
"#;

pub const LIFE_USE_JS: &str = r#"/** @odoo-module **/
import { useService } from "@web/core/utils/hooks";

export function useLife() {
    useService("keys_life_a");
    useService("keys_life_b");
    useService("keys_life_c");
    useService("keys_life_new");
    useService("keys_life_crooked");
}
"#;

/// Does not parse from the start (an unclosed call). The key it registers is read only after a repair.
pub const LIFE_CROOKED_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("services").add("keys_life_crooked", { start() { return {}; } });
foo(
"#;

pub const LIFE_VIEWS_XML: &str = r#"<odoo>
    <record id="keys_life_view" model="ir.ui.view">
        <field name="name">keys.life.form</field>
        <field name="model">keys.thing</field>
        <field name="arch" type="xml">
            <form>
                <field name="name" string="life-field" widget="keys_life_field"/>
            </form>
        </field>
    </record>
</odoo>
"#;

/// The views of every row of DESIGN-C section 4. The element that holds each snippet carries a `string` of its own.
pub fn views_xml(major: u32) -> String {
    let kanban_template = if major >= 20 { "card" } else { "kanban-box" };
    let list_js = if major >= 18 {
        r#"
    <record id="keys_thing_list_js" model="ir.ui.view">
        <field name="name">keys.thing.list.js</field>
        <field name="model">keys.thing</field>
        <field name="arch" type="xml">
            <list js_class="keys_view">
                <field name="name" string="listjs-badge" widget="keys_badge"/>
            </list>
        </field>
    </record>
"#
    } else {
        ""
    };
    format!(
        r#"<odoo>
    <record id="keys_thing_form_js" model="ir.ui.view">
        <field name="name">keys.thing.form.js</field>
        <field name="model">keys.thing</field>
        <field name="arch" type="xml">
            <form js_class="keys_view">
                <field name="name" string="formjs-badge" widget="keys_badge"/>
                <field name="amount" string="formjs-only" widget="keys_formonly"/>
                <field name="count" string="formjs-empty" widget=""/>
                <widget name="keys_widget"/>
                <widget name=""/>
            </form>
        </field>
    </record>

    <record id="keys_thing_form" model="ir.ui.view">
        <field name="name">keys.thing.form</field>
        <field name="model">keys.thing</field>
        <field name="arch" type="xml">
            <form js_class="">
                <field name="name" string="form-badge" widget="keys_badge"/>
                <field name="amount" string="form-unknown" widget="keys_nothing"/>
                <field name="name" string="empty-char" widget=""/>
                <field name="amount" string="empty-float" widget=""/>
            </form>
        </field>
    </record>

    <record id="keys_thing_tree" model="ir.ui.view">
        <field name="name">keys.thing.tree</field>
        <field name="model">keys.thing</field>
        <field name="arch" type="xml">
            <tree>
                <field name="name" string="list-badge" widget="keys_badge"/>
                <field name="amount" string="list-formonly" widget="keys_formonly"/>
                <field name="amount" string="list-money" widget="keys_money"/>
                <field name="name" string="list-empty" widget=""/>
            </tree>
        </field>
    </record>
{list_js}
    <record id="keys_thing_kanban" model="ir.ui.view">
        <field name="name">keys.thing.kanban</field>
        <field name="model">keys.thing</field>
        <field name="arch" type="xml">
            <kanban examples="keys_examples">
                <templates>
                    <t t-name="{kanban_template}">
                        <field name="name" string="kanban-tile" widget="keys_tile"/>
                    </t>
                </templates>
            </kanban>
        </field>
    </record>

    <record id="keys_thing_kanban_empty" model="ir.ui.view">
        <field name="name">keys.thing.kanban.empty</field>
        <field name="model">keys.thing</field>
        <field name="arch" type="xml">
            <kanban examples="">
                <templates>
                    <t t-name="{kanban_template}"/>
                </templates>
            </kanban>
        </field>
    </record>

    <record id="keys_thing_pivot" model="ir.ui.view">
        <field name="name">keys.thing.pivot</field>
        <field name="model">keys.thing</field>
        <field name="arch" type="xml">
            <pivot>
                <field name="amount" string="pivot-money" widget="keys_money" type="measure"/>
                <field name="count" string="pivot-badge" widget="keys_badge"/>
                <field name="count" string="pivot-empty" widget=""/>
            </pivot>
        </field>
    </record>

    <record id="keys_thing_graph" model="ir.ui.view">
        <field name="name">keys.thing.graph</field>
        <field name="model">keys.thing</field>
        <field name="arch" type="xml">
            <graph>
                <field name="amount" string="graph-money" widget="keys_money"/>
            </graph>
        </field>
    </record>

    <record id="keys_thing_tree_ext" model="ir.ui.view">
        <field name="name">keys.thing.tree.ext</field>
        <field name="model">keys.thing</field>
        <field name="inherit_id" ref="keys_thing_tree"/>
        <field name="arch" type="xml">
            <xpath expr="//field[@name='name']" position="after">
                <field name="count" string="ext-list-badge" widget="keys_badge"/>
            </xpath>
            <xpath expr="//field[@name='name']" position="attributes">
                <attribute name="widget">keys_badge</attribute>
            </xpath>
            <xpath expr="//tree" position="attributes">
                <attribute name="js_class">keys_view</attribute>
            </xpath>
            <xpath expr="//field[@name='amount']" position="attributes">
                <attribute name="widget"></attribute>
            </xpath>
        </field>
    </record>

    <record id="keys_thing_orphan_ext" model="ir.ui.view">
        <field name="name">keys.thing.orphan.ext</field>
        <field name="model">keys.thing</field>
        <field name="inherit_id" ref="web.keys_no_such_view"/>
        <field name="arch" type="xml">
            <xpath expr="//field[@name='name']" position="after">
                <field name="count" string="orphan-formonly" widget="keys_formonly"/>
                <field name="count" string="orphan-money" widget="keys_money"/>
                <field name="count" string="orphan-badge" widget="keys_badge"/>
            </xpath>
        </field>
    </record>

    <template id="keys_public_page">
        <owl-component name="KeysPublic"/>
        <owl-component name=""/>
        <span t-options='{{"widget": "keys_badge"}}'/>
    </template>

    <record id="keys_action_client" model="ir.actions.client">
        <field name="name">Keys</field>
        <field name="tag">keys_action</field>
    </record>
    <record id="keys_action_client_unknown" model="ir.actions.client">
        <field name="name">Keys unknown</field>
        <field name="tag">keys_unknown_action</field>
    </record>
    <record id="keys_action_client_empty" model="ir.actions.client">
        <field name="name">Keys empty</field>
        <field name="tag"></field>
    </record>
    <record id="keys_action_window_tag" model="ir.actions.act_window">
        <field name="name">Keys window</field>
        <field name="res_model">keys.thing</field>
        <field name="tag">keys_action_other</field>
    </record>
</odoo>
"#
    )
}

/// `module_keys_far`: outside the dependency closure of `module_keys`. `depends` is its manifest list.
pub fn write_far(root: &Path, depends: &str, with_views: bool) {
    let manifest = format!(
        "{{
    'name': 'Module Keys Far',
    'version': '1.0',
    'depends': [{depends}],
    'data': [{data}],
    'assets': {{
        'web.assets_backend': ['module_keys_far/static/src/**/*'],
    }},
    'installable': True,
}}
",
        data = if with_views { "'views/far_views.xml'" } else { "" },
    );
    write(root, "module_keys_far/__manifest__.py", &manifest);
    write(root, "module_keys_far/__init__.py", "");
    write(root, "module_keys_far/static/src/far.js", FAR_JS);
    if with_views {
        write(root, "module_keys_far/views/far_views.xml", FAR_VIEWS_XML);
    }
}

pub const FAR_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";
import { useService } from "@web/core/utils/hooks";

registry.category("services").add("keys_far_only", { start() { return {}; } });
registry.category("services").add("keys_shared", { start() { return {}; } });

export function useFar() {
    useService("keys_alpha");
    registry.category("fields").get("keys_badge");
}
"#;

pub const FAR_VIEWS_XML: &str = r#"<odoo>
    <record id="keys_far_form" model="ir.ui.view">
        <field name="name">keys.far.form</field>
        <field name="model">keys.thing</field>
        <field name="arch" type="xml">
            <form>
                <field name="name" string="far-badge" widget="keys_badge"/>
            </form>
        </field>
    </record>
</odoo>
"#;

/// A module that never uses the keys, though it spells their letters
pub fn write_decoy(root: &Path) {
    write(root, "module_keys_decoy/__manifest__.py", "{
    'name': 'Module Keys Decoy',
    'version': '1.0',
    'depends': ['web'],
    'assets': {
        'web.assets_backend': ['module_keys_decoy/static/src/**/*'],
    },
    'installable': True,
}
");
    write(root, "module_keys_decoy/__init__.py", "");
    write(root, "module_keys_decoy/static/src/decoy.js", r#"/** @odoo-module **/
const keys_alpha = 1;
const keys_badge = 2;
const other = "keys_alpha_extra";
export const decoy = keys_alpha + keys_badge + other.length;
"#);
}

fn write(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// `module_keys`; `with_far` adds `module_keys_far` (depending on `web` only) to the same root.
pub fn write_all(root: &Path, major: u32, with_far: bool) {
    for (relative, content) in [
        ("module_keys/__manifest__.py", MANIFEST.to_string()),
        ("module_keys/__init__.py", "from . import models\n".to_string()),
        ("module_keys/models/__init__.py", "from . import keys_thing\n".to_string()),
        ("module_keys/models/keys_thing.py", MODEL_PY.to_string()),
        ("module_keys/views/keys_views.xml", views_xml(major)),
        ("module_keys/views/life_views.xml", LIFE_VIEWS_XML.to_string()),
        ("module_keys/static/src/core/categories.js", CATEGORIES_JS.to_string()),
        ("module_keys/static/src/registrations.js", REGISTRATIONS_JS.to_string()),
        ("module_keys/static/src/consumers.js", CONSUMERS_JS.to_string()),
        ("module_keys/static/src/consumers.xml", CONSUMERS_XML.to_string()),
        ("module_keys/static/src/scratch.js", SCRATCH_JS.to_string()),
        ("module_keys/static/src/life_reg.js", LIFE_REG_JS.to_string()),
        ("module_keys/static/src/life_fields.js", LIFE_FIELDS_JS.to_string()),
        ("module_keys/static/src/life_use.js", LIFE_USE_JS.to_string()),
        ("module_keys/static/src/life_crooked.js", LIFE_CROOKED_JS.to_string()),
        ("module_keys/static/tests/keys_tests.js", TESTS_JS.to_string()),
        ("module_keys/static/tests/scratch_tests.js", SCRATCH_TESTS_JS.to_string()),
    ] {
        write(root, relative, &content);
    }
    if with_far {
        write_far(root, "'web'", false);
    }
}
