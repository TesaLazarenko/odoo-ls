//! Package D of the JS work (docs/work/js-impl/DESIGN-D.md, steps 1 to 8): the record of a field widget, the props of a
//! component tag in an XML template, the names of tags, the references of a class and the templates that no component
//! names but that another template calls.
//!
//! One test function per step or pair of steps, one server with TypeScript each (same gate as the other suites:
//! `TYPESCRIPT_COMMAND`, otherwise the test skips). The addons are written into a temporary root (`module_tags`,
//! which depends on `web`), so that the cases may rewrite their files and nobody else's fixture changes. The real
//! components of Odoo (`CharField`, `Dialog`, `Dropdown`) are used where the design names them: the first prototype
//! worked on small classes and missed a defect that only they show.
//!
//! * `test_tags_record_of_field_props`: steps 1, 2 (T3: `props.record`, 17 to 19 and 20 through the overlay);
//! * `test_tags_props_hover_definition_values`: step 3;
//! * `test_tags_prop_name_completion`: steps 4, 5;
//! * `test_tags_tag_name_completion`: step 6;
//! * `test_tags_references_of_a_class`: step 7;
//! * `test_tags_templates_reached_by_a_call`: step 8.
//!
//! A case reports all its failed checks together (`Report`). For every completion the cases also say what must not
//! be offered: globals, `__ols_` names, `slots`, `t-` names, `*`. No location may be in a generated document.
//!
//! The forms of the props follow the Odoo version: `static props = {...}` of Owl 2 (17 to 19), `useProps(...)` of
//! Owl 3 (20), so the expectations name the same members in both and the files differ.

use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use lsp_types::{CompletionItemKind, Position, Range};
use odoo_ls_server::S;
use odoo_ls_server::core::config::{ConfigEntry, ConfigKey};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common;
use crate::js_owl_helpers::edit::*;
use crate::registry_support::{labels, odoo_major, offered, Offered};

// ————————————————————————————————————————————————— the module ——————————————————————————————————————————————————

const MANIFEST: &str = "{
    'name': 'Module Tags',
    'version': '1.0',
    'depends': ['web'],
    'assets': {
        'web.assets_backend': ['module_tags/static/src/**/*'],
    },
    'installable': True,
}
";

fn owl_import(owl3: bool, names3: &str) -> String {
    if owl3 {
        format!("import {{ Component, {names3} }} from \"@odoo/owl\";")
    } else {
        "import { Component } from \"@odoo/owl\";".to_string()
    }
}

/// A component file: `owl2` is the class body of 17 to 19, `owl3` the one of 20
fn component(owl3: bool, imports: &str, names3: &str, head: &str, owl2: &str, owl3_body: &str, tail: &str) -> String {
    let body = if owl3 { owl3_body } else { owl2 };
    format!("/** @odoo-module **/\n{}\n{imports}\n{head}\n{body}\n{tail}", owl_import(owl3, names3))
}

/// The components of the map of `Host` and `Scratch`
const MAP: &str = "{ Child, Alias: Child, Kid, Spread, Old, Shared, Listed, Typed, Loose, Bare, CharField, Dialog, Dropdown }";

const MAP_IMPORTS: &str = "import { Child } from \"./child\";
import { Kid } from \"./kid\";
import { Spread } from \"./spread\";
import { Old } from \"./old\";
import { Shared } from \"./shared\";
import { Listed } from \"./listed\";
import { Typed } from \"./typed\";
import { Loose } from \"./loose\";
import { Bare } from \"./bare\";
import { CharField } from \"@web/views/fields/char/char_field\";
import { Dialog } from \"@web/core/dialog/dialog\";
import { Dropdown } from \"@web/core/dropdown/dropdown\";";

fn files(major: u32) -> Vec<(String, String)> {
    let owl3 = major >= 20;
    let mut out: Vec<(String, String)> = vec![];
    let mut add = |name: &str, text: String| out.push((format!("static/src/{name}"), text));

    // — T3: field widgets —
    add("fields.js", if owl3 {
        "/** @odoo-module **/
import { Component, useProps, t } from \"@odoo/owl\";
import { standardFieldProps } from \"@web/views/fields/standard_field_props\";
import { charFieldProps } from \"@web/views/fields/char/char_field\";

export class MyField extends Component {
    static template = \"module_tags.MyField\";
    props = useProps({ ...standardFieldProps, extra: t.string().optional() });

    get shown() {
        return this.props.record.resId;
    }
}

export class MyChar extends Component {
    static template = \"module_tags.MyChar\";
    props = useProps(charFieldProps);

    get chars() {
        return this.props.record.data;
    }
}

export class PlainRecord extends Component {
    static template = \"module_tags.PlainRecord\";
    props = useProps({ record: t.object() });

    get plain() {
        return this.props.record; // plain
    }
}

export class OwnRecord extends Component {
    static template = \"module_tags.OwnRecord\";
    props = useProps({ record: t.string() });

    get own() {
        return this.props.record; // own
    }
}
".to_string()
    } else {
        "/** @odoo-module **/
import { Component } from \"@odoo/owl\";
import { standardFieldProps } from \"@web/views/fields/standard_field_props\";
import { CharField } from \"@web/views/fields/char/char_field\";

export class MyField extends Component {
    static template = \"module_tags.MyField\";
    static props = { ...standardFieldProps, extra: { type: String, optional: true } };

    get shown() {
        return this.props.record.resId;
    }
}

export class MyChar extends Component {
    static template = \"module_tags.MyChar\";
    static props = { ...CharField.props };

    get chars() {
        return this.props.record.data;
    }
}

export class PlainRecord extends Component {
    static template = \"module_tags.PlainRecord\";
    static props = { record: Object };

    get plain() {
        return this.props.record; // plain
    }
}

/** @extends {Component<{ record: string }>} */
export class OwnRecord extends Component {
    static template = \"module_tags.OwnRecord\";
    static props = { record: String };

    get own() {
        return this.props.record; // own
    }
}
".to_string()
    });
    add("fields.xml", "<templates>
    <t t-name=\"module_tags.MyField\">
        <span class=\"f_shown\" t-out=\"this.props.record.resId\"/>
    </t>
    <t t-name=\"module_tags.MyChar\">
        <span class=\"f_chars\" t-out=\"this.props.record.data\"/>
    </t>
    <t t-name=\"module_tags.PlainRecord\">
        <span class=\"f_plain\" t-out=\"this.props.record\"/>
    </t>
</templates>
".to_string());

    // — the components of the tags —
    add("child.js", component(owl3, "", "useProps, t", "",
        "export class Child extends Component {
    static template = \"module_tags.Child\";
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
    static template = \"module_tags.Child\";
    props = useProps(childProps);
}", ""));
    add("kid.js", component(owl3, "import { Child } from \"./child\";", "", "",
        "export class Kid extends Child {\n    static template = \"module_tags.Kid\";\n}",
        "export class Kid extends Child {\n    static template = \"module_tags.Kid\";\n}", ""));
    add("spread.js", component(owl3, if owl3 { "import { childProps } from \"./child\";" } else { "import { Child } from \"./child\";" }, "useProps, t", "",
        "export class Spread extends Component {
    static template = \"module_tags.Spread\";
    static props = { ...Child.props, extra: Boolean };
}",
        "export class Spread extends Component {
    static template = \"module_tags.Spread\";
    props = useProps({ ...childProps, extra: t.boolean() });
}", ""));
    add("old.js", component(owl3, "", "useProps, t", "",
        "export class Old extends Component {
    static template = \"module_tags.Old\";
}
Old.props = { legacy: Number };",
        "export class Old extends Component {
    static template = \"module_tags.Old\";
    props = useProps({ legacy: t.number() });
}", ""));
    add("shared.js", component(owl3, "", "useProps, t", "",
        "const sharedProps = { tint: String };

export class Shared extends Component {
    static template = \"module_tags.Shared\";
    static props = sharedProps;
}",
        "const sharedProps = { tint: t.string() };

export class Shared extends Component {
    static template = \"module_tags.Shared\";
    props = useProps(sharedProps);
}", ""));
    add("listed.js", component(owl3, "", "useProps", "",
        "export class Listed extends Component {
    static template = \"module_tags.Listed\";
    static props = [\"caption\", \"size?\", \"*\"];
}",
        "export class Listed extends Component {
    static template = \"module_tags.Listed\";
    props = useProps([\"caption\", \"size?\"]);
}", ""));
    add("typed.js", component(owl3, "", "useProps, t", "",
        "/** @extends {Component<{ mode: \"compact\" | \"full\", size?: number }>} */
export class Typed extends Component {
    static template = \"module_tags.Typed\";
    static props = { mode: String, size: { type: Number, optional: true } };
}",
        "export class Typed extends Component {
    static template = \"module_tags.Typed\";
    props = useProps({ mode: t.selection([\"compact\", \"full\"]), size: t.number().optional() });
}", ""));
    add("loose.js", component(owl3, "", "useProps", "",
        "export class Loose extends Component {
    static template = \"module_tags.Loose\";
    static props = { \"*\": true, known: Number };
}",
        "export class Loose extends Component {
    static template = \"module_tags.Loose\";
    props = useProps();
}", ""));
    add("bare.js", component(owl3, "", "", "",
        "export class Bare extends Component {\n    static template = \"module_tags.Bare\";\n}",
        "export class Bare extends Component {\n    static template = \"module_tags.Bare\";\n}", ""));
    if owl3 {
        add("statics.js", "/** @odoo-module **/
import { Component, useProps, t } from \"@odoo/owl\";

export class Statics extends Component {
    static template = \"module_tags.Statics\";
    props = useProps({ shade: t.string() });
    flagging = useProps.static(\"flag\", t.boolean().optional());
}
".to_string());
    }

    // — the host of the tags, and the scratch component whose text the cases rewrite —
    for (file, class, template) in [("host", "Host", "module_tags.Host"), ("scratch", "Scratch", "module_tags.Scratch")] {
        let statics = if owl3 { "import { Statics } from \"./statics\";\n" } else { "" };
        let map = if owl3 { MAP.replace("Bare,", "Bare, Statics,") } else { MAP.to_string() };
        add(&format!("{file}.js"), format!("/** @odoo-module **/
import {{ Component }} from \"@odoo/owl\";
{MAP_IMPORTS}
{statics}
export class {class} extends Component {{
    static template = \"{template}\";
    static components = {map};

    extras = {{ count: 1 }};
    rec = null;

    get dyn() {{
        return Child;
    }}

    pick() {{
        return 1;
    }}
}}
"));
    }
    add("host.xml", "<templates>
    <t t-name=\"module_tags.Host\">
        <div class=\"o_host\">
            <span title=\"é日本😀\"/><Child label=\"'after_emoji'\" count=\"1\"/>
            <Child label=\"'plain'\" count=\"3\" onPick=\"this.pick\"/>
            <Child label=\"'bound'\" onPick.bind=\"this.pick\"/>
            <Child label.translate=\"Plain text\" count=\"2\"/>
            <Child t-props=\"this.extras\" label=\"'tp'\"/>
            <Child bogus=\"1\" label=\"'bg'\"/>
            <Alias label=\"'alias'\"/>
            <Kid label=\"'kid'\"/>
            <Spread label=\"'spread'\" extra=\"true\"/>
            <Old legacy=\"1\"/>
            <Shared tint=\"'red'\"/>
            <Typed mode=\"'compact'\" size=\"2\"/>
            <Loose known=\"1\" other=\"2\"/>
            <CharField name=\"'f'\" record=\"this.rec\" placeholder=\"'ph'\"/>
            <Dialog title=\"'T'\" size=\"'lg'\"/>
            <Dropdown disabled=\"false\"/>
            <t t-component=\"this.dyn\" label=\"'dyn'\"/>
        </div>
    </t>
</templates>
".to_string());
    add("scratch.xml", scratch_xml(""));

    // — the names of tags —
    add("pool.js", "/** @odoo-module **/
import { Component } from \"@odoo/owl\";
import { Child } from \"./child\";
import { Kid } from \"./kid\";
import { CharField } from \"@web/views/fields/char/char_field\";

const extraComponents = { Spreaded: Child };

export class Pool extends Component {
    static template = \"module_tags.Pool\";
    static components = { Child, Alias: Child, ...extraComponents, CharField };
}

export class PoolSub extends Pool {
    static template = \"module_tags.PoolSub\";
    static components = { ...Pool.components, SubOnly: Kid };
}

export class PoolGrand extends PoolSub {
    static template = \"module_tags.PoolGrand\";
}

export class PoolAssigned extends Component {
    static template = \"module_tags.PoolAssigned\";
}
PoolAssigned.components = { AssignedOnly: Child };
".to_string());
    add("pool.xml", pool_xml("module_tags.Pool", ""));

    // — references of a class —
    add("uses_a.js", "/** @odoo-module **/
import { Component } from \"@odoo/owl\";
import { Child } from \"./child\";
import { Dialog } from \"@web/core/dialog/dialog\";

export class UsesA extends Component {
    static template = \"module_tags.UsesA\";
    static components = { Child, Dialog };
}
".to_string());
    add("uses_a.xml", "<templates>
    <t t-name=\"module_tags.UsesA\">
        <div>
            <span t-out=\"'é日本😀'\"/><Child label=\"'ua1'\"/>
            <Child label=\"'ua2'\"/>
            <Dialog title=\"'ud'\"/>
        </div>
    </t>
</templates>
".to_string());
    add("uses_b.js", "/** @odoo-module **/
import { Component } from \"@odoo/owl\";
import { Child as Renamed } from \"./child\";

export class UsesB extends Component {
    static template = \"module_tags.UsesB\";
    static components = { Alias: Renamed };
}
".to_string());
    add("uses_b.xml", "<templates>
    <t t-name=\"module_tags.UsesB\">
        <Alias label=\"'ub1'\"/>
    </t>
</templates>
".to_string());
    add("uses_sub.js", "/** @odoo-module **/
import { Component } from \"@odoo/owl\";
import { UsesA } from \"./uses_a\";
import { Kid } from \"./kid\";

export class UsesSub extends UsesA {
    static template = \"module_tags.UsesSub\";
    static components = { ...UsesA.components, Kid };
}

export class UsesInherit extends UsesA {
    static template = \"module_tags.UsesInherit\";
}
".to_string());
    add("uses_sub.xml", "<templates>
    <t t-name=\"module_tags.UsesSub\">
        <Child label=\"'us1'\"/>
    </t>
    <t t-name=\"module_tags.UsesInherit\">
        <Child label=\"'ui1'\"/>
    </t>
</templates>
".to_string());
    add("uses_hidden.js", "/** @odoo-module **/
import { Component } from \"@odoo/owl\";
import { Child } from \"./child\";

class UsesHidden extends Component {
    static template = \"module_tags.UsesHidden\";
    static components = { Child };
}
".to_string());
    add("uses_hidden.xml", "<templates>
    <t t-name=\"module_tags.UsesHidden\">
        <Child label=\"'uh1'\"/>
    </t>
</templates>
".to_string());
    add("decoy.js", "/** @odoo-module **/
import { Component } from \"@odoo/owl\";

/** Another class that is named Child */
export class Child extends Component {
    static template = \"module_tags.DecoyChild\";
}

export class DecoyHost extends Component {
    static template = \"module_tags.DecoyHost\";
    static components = { Child };
}
".to_string());
    add("decoy.xml", "<templates>
    <t t-name=\"module_tags.DecoyChild\">
        <span/>
    </t>
    <t t-name=\"module_tags.DecoyHost\">
        <Child label=\"'dc1'\"/>
    </t>
</templates>
".to_string());

    // — templates that a call reaches —
    add("callers.js", "/** @odoo-module **/
import { Component } from \"@odoo/owl\";

export class Caller extends Component {
    static template = \"module_tags.Caller\";

    setup() {
        this.callerValue = 1;
        this.ctxMember = 4;
        this.rows = [{ label: \"a\" }];
    }
}

export class Twice extends Component {
    static template = \"module_tags.Twice\";

    setup() {
        this.twiceValue = 5;
    }
}

export class Strung extends Component {
    static template = \"module_tags.Strung\";
    static rowsTemplate = \"module_tags.PartStr\";

    setup() {
        this.strungValue = 2;
    }
}

export class Base extends Component {
    static template = \"module_tags.Base\";

    setup() {
        this.kinValue = 3;
    }
}

export class Derived extends Base {
    static template = \"module_tags.Derived\";
}

export class ProngA extends Component {
    static template = \"module_tags.ProngA\";

    setup() {
        this.prongValue = 6;
    }
}

export class ProngB extends Component {
    static template = \"module_tags.ProngB\";

    setup() {
        this.prongValue = 7;
    }
}

export class Swapper extends Component {
    static template = \"module_tags.Swapper\";

    setup() {
        this.swapValue = 8;
    }
}
".to_string());
    add("callers.xml", "<templates>
    <t t-name=\"module_tags.Caller\">
        <t t-call=\"module_tags.PartOne\"/>
        <t t-foreach=\"this.rows\" t-as=\"row\" t-key=\"row_index\">
            <t t-call=\"module_tags.PartRow\"/>
        </t>
        <t t-call=\"module_tags.PartSet\">
            <t t-set=\"setItem\" t-value=\"this.rows[0]\"/>
        </t>
        <t t-call=\"module_tags.PartAttr\" attrItem=\"this.rows[0]\"/>
        <t t-call=\"module_tags.PartCtx\" t-call-context=\"{ other: 1 }\"/>
    </t>
    <t t-name=\"module_tags.Twice\">
        <t t-call=\"module_tags.PartTwice\"/>
        <t t-call=\"module_tags.PartTwice\"/>
    </t>
    <t t-name=\"module_tags.Strung\">
        <span/>
    </t>
    <t t-name=\"module_tags.Base\">
        <t t-call=\"module_tags.PartKin\"/>
    </t>
    <t t-name=\"module_tags.Derived\">
        <t t-call=\"module_tags.PartKin\"/>
    </t>
    <t t-name=\"module_tags.ProngA\">
        <t t-call=\"module_tags.PartProng\"/>
    </t>
    <t t-name=\"module_tags.ProngB\">
        <t t-call=\"module_tags.PartProng\"/>
    </t>
    <t t-name=\"module_tags.Swapper\">
        <t t-call=\"module_tags.SwapA\"/>
    </t>
</templates>
".to_string());
    add("parts.xml", "<templates>
    <t t-name=\"module_tags.PartOne\">
        <span class=\"p_one\" t-out=\"this.callerValue\"/>
    </t>
    <t t-name=\"module_tags.PartRow\">
        <span class=\"p_row\" t-out=\"row.label\"/>
    </t>
    <t t-name=\"module_tags.PartSet\">
        <span class=\"p_set\" t-out=\"setItem.label\"/>
    </t>
    <t t-name=\"module_tags.PartAttr\">
        <span class=\"p_attr\" t-out=\"attrItem.label\"/>
    </t>
    <t t-name=\"module_tags.PartCtx\">
        <span class=\"p_ctx\" t-out=\"this.ctxMember\"/>
    </t>
    <t t-name=\"module_tags.PartTwice\">
        <span class=\"p_twice\" t-out=\"this.twiceValue\"/>
    </t>
    <t t-name=\"module_tags.PartStr\">
        <span class=\"p_str\" t-out=\"this.strungValue\"/>
    </t>
    <t t-name=\"module_tags.PartKin\">
        <span class=\"p_kin\" t-out=\"this.kinValue\"/>
    </t>
    <t t-name=\"module_tags.PartProng\">
        <span class=\"p_prong\" t-out=\"this.prongValue\"/>
    </t>
    <t t-name=\"module_tags.SwapA\">
        <span class=\"p_swap_a\" t-out=\"this.swapValue\"/>
    </t>
    <t t-name=\"module_tags.SwapB\">
        <span class=\"p_swap_b\" t-out=\"this.swapValue\"/>
    </t>
</templates>
".to_string());
    out
}

/// The scratch template with `body` in its `div`
fn scratch_xml(body: &str) -> String {
    format!("<templates>\n    <t t-name=\"module_tags.Scratch\">\n        <div class=\"o_scratch\">\n{body}\n        </div>\n    </t>\n</templates>\n")
}

fn pool_xml(template: &str, body: &str) -> String {
    format!("<templates>\n    <t t-name=\"{template}\">\n        <div class=\"o_pool\">\n{body}\n        </div>\n    </t>\n</templates>\n")
}

fn write_module(root: &Path, major: u32, review: bool) {
    let module = root.join("module_tags");
    fs::create_dir_all(&module).unwrap();
    fs::write(module.join("__manifest__.py"), MANIFEST).unwrap();
    fs::write(module.join("__init__.py"), "").unwrap();
    let mut all = files(major);
    if review {
        all.extend(review_files(major));
    }
    for (relative, text) in all {
        let path = module.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

fn server(root: &Path, command: &str) -> (SyncOdoo, ConfigEntry) {
    server_with(root, command, false)
}

fn server_with(root: &Path, command: &str, ts_check: bool) -> (SyncOdoo, ConfigEntry) {
    let (mut odoo, mut config) = common::setup_server_with_typescript(true, command);
    if ts_check {
        config.set_bool(ConfigKey::TsCheck, true);
    }
    let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let community = std::env::var("COMMUNITY_PATH").expect("COMMUNITY_PATH");
    config.set_string_list(ConfigKey::AddonsPaths, vec![Path::new(&community).join("addons").sanitize(), root.sanitize()]);
    odoo.file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
    odoo.file_mgr.add_workspace_folder(S!("tags_addons"), FileMgr::pathname2uri(&root.sanitize()));
    (odoo, config)
}

/// The temporary addons root, the server and its session. Skips the test when no TypeScript is given.
macro_rules! boot {
    ($name:expr, $root:ident, $major:ident, $session:ident) => {
        let Some(typescript_command) = common::typescript_command() else {
            eprintln!("skipping {}: set TYPESCRIPT_COMMAND to the tsc of TypeScript 7 to run it", $name);
            return;
        };
        let temp = TempDir::new().expect("temp addons root");
        let $root: PathBuf = fs::canonicalize(temp.path()).unwrap();
        let $major = odoo_major();
        write_module(&$root, $major, false);
        let _one_typescript = crate::test_typescript_bridge::one_at_a_time();
        let (mut odoo, config) = server(&$root, &typescript_command);
        let (mut $session, _typescript_events) = common::create_init_session_with_typescript(&mut odoo, config);
        assert!($session.sync_odoo.tsserver_bridge.is_some(), "TypeScript did not start with TYPESCRIPT_COMMAND={typescript_command:?}");
        assert_eq!($session.sync_odoo.version.major, $major, "ODOO_VERSION and the Odoo of COMMUNITY_PATH differ");
        eprintln!("Odoo version={}", $session.sync_odoo.version);
    };
}

/// `boot!` with the files of the review of package D (`review_files`), and `ts_check` as given; also the events of TypeScript
macro_rules! boot_review {
    ($name:expr, $root:ident, $major:ident, $session:ident, $events:ident, $ts_check:expr) => {
        let Some(typescript_command) = common::typescript_command() else {
            eprintln!("skipping {}: set TYPESCRIPT_COMMAND to the tsc of TypeScript 7 to run it", $name);
            return;
        };
        let temp = TempDir::new().expect("temp addons root");
        let $root: PathBuf = fs::canonicalize(temp.path()).unwrap();
        let $major = odoo_major();
        write_module(&$root, $major, true);
        let _one_typescript = crate::test_typescript_bridge::one_at_a_time();
        let (mut odoo, config) = server_with(&$root, &typescript_command, $ts_check);
        let (mut $session, $events) = common::create_init_session_with_typescript(&mut odoo, config);
        assert!($session.sync_odoo.tsserver_bridge.is_some(), "TypeScript did not start with TYPESCRIPT_COMMAND={typescript_command:?}");
        assert_eq!($session.sync_odoo.version.major, $major, "ODOO_VERSION and the Odoo of COMMUNITY_PATH differ");
        eprintln!("Odoo version={}", $session.sync_odoo.version);
    };
}

fn src(root: &Path, name: &str) -> String {
    root.join("module_tags/static/src").join(name).sanitize()
}

fn odoo_file(relative: &str) -> String {
    let community = std::env::var("COMMUNITY_PATH").expect("COMMUNITY_PATH");
    Path::new(&community).join("addons/web/static/src").join(relative).sanitize()
}

// ————————————————————————————————————————————— what every case shares ——————————————————————————————————————————

/// Names that no completion of a tag offers: the `slots` prop, `*`, directives, globals, names of the virtual document
const NEVER: &[&str] = &[
    "slots", "*", "t-if", "t-foreach", "t-as", "t-key", "t-out", "t-esc", "t-props", "t-ref", "t-component", "t-call", "t-on-click",
    "Math", "JSON", "document", "window", "parseInt", "setTimeout", "this", "arguments", "undefined",
];

fn has(items: &[Offered], name: &str) -> bool {
    items.iter().any(|i| i.label == name || i.label == format!(".{name}"))
}

#[track_caller]
fn offers(items: &[Offered], names: &[&str]) {
    let missing: Vec<&&str> = names.iter().filter(|n| !has(items, n)).collect();
    assert!(missing.is_empty(), "completion lacks {missing:?}, offers {} items: {:?}", items.len(), &labels(items)[..items.len().min(40)]);
}

#[track_caller]
fn offers_not(items: &[Offered], names: &[&str]) {
    let offered: Vec<&&str> = names.iter().filter(|n| has(items, n)).collect();
    assert!(offered.is_empty(), "completion offers {offered:?} ({} items)", items.len());
}

/// Nothing of `NEVER`, no `__ols_` name
#[track_caller]
fn clean(items: &[Offered]) {
    offers_not(items, NEVER);
    let artifacts: Vec<&str> = labels(items).into_iter().filter(|l| l.contains("__ols_")).collect();
    assert!(artifacts.is_empty(), "names of the virtual document are offered: {artifacts:?}");
}

/// No path of a generated document
#[track_caller]
fn no_generated<T: std::fmt::Debug>(paths: &[String], found: T) {
    let leaked: Vec<&String> = paths.iter().filter(|p| p.contains("__ols_")).collect();
    assert!(leaked.is_empty(), "a generated document leaked: {found:?}");
}

/// The text of `body` with the caret `|`; the doc holds the scratch with it, and the items offered at the caret
fn complete(session: &mut SessionInfo, doc: &mut Doc, body: &str) -> (Vec<Offered>, Position) {
    let position = doc.set_marked(session, &scratch_xml(body), &['|'])[0];
    (offered(session, doc, position), position)
}

fn on_line(position: Position, from: u32, to: u32) -> Range {
    Range::new(Position::new(position.line, from), Position::new(position.line, to))
}

#[track_caller]
fn edit_over(items: &[Offered], label: &str, expected: Range) {
    let item = items.iter().find(|i| i.label == label).unwrap_or_else(|| panic!("{label:?} is not offered"));
    let (range, text) = item.edit.as_ref().unwrap_or_else(|| panic!("{label:?} has no text edit"));
    assert_eq!(*range, expected, "edit range of {label:?}");
    assert!(text.starts_with(label), "edit text of {label:?} is {text:?}");
}

/// Hover at `position` holds every word of `words`
#[track_caller]
fn hover_has(session: &mut SessionInfo, doc: &Doc, position: Position, words: &[&str]) {
    let hover = hover_at(session, doc, position);
    let text = hover.unwrap_or_else(|| panic!("no hover at {position:?} of {}", doc.path));
    let missing: Vec<&&str> = words.iter().filter(|w| !text.contains(**w)).collect();
    assert!(missing.is_empty(), "hover at {position:?} of {} lacks {missing:?}: {text:?}", doc.path);
}

#[track_caller]
fn defs_end_in(session: &mut SessionInfo, doc: &Doc, position: Position, suffix: &str) {
    let found = definitions_at(session, doc, position);
    let paths: Vec<String> = found.iter().map(|(p, _)| p.clone()).collect();
    no_generated(&paths, &found);
    assert!(found.iter().any(|(p, _)| p.ends_with(suffix)), "definition at {position:?} of {} is {found:?}, expected a target in {suffix:?}", doc.path);
}

/// Definition lands on the line of `snippet` in `target`, and nowhere in a generated document
#[track_caller]
fn defs_at_line(session: &mut SessionInfo, doc: &Doc, position: Position, target: &Doc, snippet: &str) {
    let found = definitions_at(session, doc, position);
    let paths: Vec<String> = found.iter().map(|(p, _)| p.clone()).collect();
    no_generated(&paths, &found);
    let expected = (target.path.clone(), target.at(snippet).line);
    assert!(found.contains(&expected), "definition at {position:?} of {} is {found:?}, expected {expected:?} ({snippet:?})", doc.path);
}

#[track_caller]
fn defs_none(session: &mut SessionInfo, doc: &Doc, position: Position) {
    let found = definitions_at(session, doc, position);
    assert!(found.is_empty(), "definition at {position:?} of {} is {found:?}, expected none", doc.path);
}

// ——————————————————————————————————————————————— steps 1, 2: T3 ————————————————————————————————————————————————

/// The hover names the `Record` class of Odoo: Owl 3's `t.object()` is `Record<string, any>`, which is no answer
#[track_caller]
fn record_hover(session: &mut SessionInfo, doc: &Doc, position: Position) {
    let text = hover_at(session, doc, position).unwrap_or_else(|| panic!("no hover at {position:?} of {}", doc.path));
    assert!(text.contains("record") && text.replace("Record<", "").contains("Record"), "hover at {position:?} of {} is {text:?}, expected the Record class", doc.path);
}

#[test]
/// Steps 1 and 2: `props.record` of a field widget is the `Record` of Odoo (17 to 19 in the shared props types, 20
/// through an overlay of `standard_field_props.js`, which the user may open, edit and close again).
fn test_tags_record_of_field_props() {
    boot!("test_tags_record_of_field_props", root, _major, session);
    let fields_js = Doc::open(&mut session, &src(&root, "fields.js"));
    let fields_xml = Doc::open(&mut session, &src(&root, "fields.xml"));
    let mut r = Report::default();

    for (label, snippet) in [
        ("class with ...standardFieldProps, in JS", "return this.props.|record.resId"),
        ("class with ...CharField.props / charFieldProps, in JS", "return this.props.|record.data"),
    ] {
        r.check(label, || record_hover(&mut session, &fields_js, fields_js.at(snippet)));
    }
    r.check("members of the Record, in JS", || {
        let items = offered(&mut session, &fields_js, fields_js.at("this.props.record.|resId"));
        offers(&items, &["data", "update", "resId"]);
        offers_not(&items, &["__ols_m0"]);
        clean(&items);
    });
    r.check("members of the Record of a CharField, in JS", || {
        let items = offered(&mut session, &fields_js, fields_js.at("this.props.record.|data"));
        offers(&items, &["data", "update", "resId"]);
    });
    r.check("in the template of the widget", || {
        record_hover(&mut session, &fields_xml, fields_xml.at("t-out=\"this.props.|record.resId\""));
        let items = offered(&mut session, &fields_xml, fields_xml.at("this.props.record.|resId"));
        offers(&items, &["data", "update", "resId"]);
        clean(&items);
    });
    r.check("in the template of a CharField widget", || {
        record_hover(&mut session, &fields_xml, fields_xml.at("t-out=\"this.props.|record.data\""));
    });
    r.check("a record that is a plain Object stays any", || {
        let hover = hover_at(&mut session, &fields_js, fields_js.at("return this.props.|record; // plain")).unwrap_or_default();
        assert!(!hover.replace("Record<", "").contains("Record") && !hover.contains("resId"), "hover is {hover:?}, expected no Record");
        let hover = hover_at(&mut session, &fields_xml, fields_xml.at("class=\"f_plain\" t-out=\"this.props.|record\"")).unwrap_or_default();
        assert!(!hover.replace("Record<", "").contains("Record") && !hover.contains("resId"), "hover in the template is {hover:?}, expected no Record");
    });
    r.check("a class with its own type for record wins", || {
        hover_has(&mut session, &fields_js, fields_js.at("return this.props.|record; // own"), &["string"]);
        let hover = hover_at(&mut session, &fields_js, fields_js.at("return this.props.|record; // own")).unwrap_or_default();
        assert!(!hover.contains("Record"), "hover is {hover:?}");
    });
    r.check("definition of record is its key in standard_field_props.js", || {
        let position = fields_js.at("return this.props.|record.resId");
        defs_end_in(&mut session, &fields_js, position, "views/fields/standard_field_props.js");
    });

    // step 2: the file of Odoo that the overlay stands for is opened, edited, closed again
    r.check("the Odoo file opened, edited and closed again: typed again, no diagnostic in it", || {
        let path = odoo_file("views/fields/standard_field_props.js");
        assert!(diagnostics_of(&mut session, &path).is_empty(), "diagnostics before the file is opened");
        let mut odoo_doc = Doc::open(&mut session, &path);
        let edited = format!("{}\n// edited by the user\n", odoo_doc.original());
        odoo_doc.set_text(&mut session, &edited);
        odoo_doc.close(&mut session);
        record_hover(&mut session, &fields_js, fields_js.at("return this.props.|record.resId"));
        let items = offered(&mut session, &fields_js, fields_js.at("this.props.record.|resId"));
        offers(&items, &["data", "update", "resId"]);
        assert!(diagnostics_of(&mut session, &path).is_empty(), "the overlay left a diagnostic in {path}");
    });
    r.finish("T3");
}

// ——————————————————————————————————————— step 3: props on a tag ——————————————————————————————————————————————————

#[test]
/// Step 3: hover, definition and literal values of the props on a component tag, for every form of `static props` and
/// `useProps`, and for the components of Odoo.
fn test_tags_props_hover_definition_values() {
    boot!("test_tags_props_hover_definition_values", root, major, session);
    let owl3 = major >= 20;
    let host = Doc::open(&mut session, &src(&root, "host.xml"));
    let _host_js = Doc::open(&mut session, &src(&root, "host.js"));
    let child = Doc::unopened(&src(&root, "child.js"));
    let spread = Doc::unopened(&src(&root, "spread.js"));
    let old = Doc::unopened(&src(&root, "old.js"));
    let shared = Doc::unopened(&src(&root, "shared.js"));
    let typed = Doc::unopened(&src(&root, "typed.js"));
    let mut scratch = Doc::open(&mut session, &src(&root, "scratch.xml"));
    let _scratch_js = Doc::open(&mut session, &src(&root, "scratch.js"));
    let mut r = Report::default();

    r.check("literal props: required, optional, function", || {
        hover_has(&mut session, &host, host.at("<Child la|bel=\"'plain'\""), &["label", "string"]);
        hover_has(&mut session, &host, host.at("<Child label=\"'plain'\" cou|nt=\"3\""), &["count", "number"]);
        let hover = hover_at(&mut session, &host, host.at("on|Pick=\"this.pick\"")).unwrap_or_default();
        assert!(hover.contains("onPick") && (hover.contains("=>") || hover.contains("Function")), "hover is {hover:?}");
        defs_at_line(&mut session, &host, host.at("<Child la|bel=\"'plain'\""), &child, "|label: ");
        defs_at_line(&mut session, &host, host.at("<Child label=\"'plain'\" cou|nt=\"3\""), &child, "|count: ");
        defs_at_line(&mut session, &host, host.at("on|Pick=\"this.pick\""), &child, "|onPick: ");
    });
    r.check("the value of a prop is still an expression", || {
        hover_has(&mut session, &host, host.at("onPick=\"this.|pick\"/>"), &["pick"]);
        defs_end_in(&mut session, &host, host.at("onPick=\"this.|pick\"/>"), "host.js");
    });
    r.check("after non-ASCII text on the line", || {
        hover_has(&mut session, &host, host.at("<Child la|bel=\"'after_emoji'\""), &["label", "string"]);
        defs_at_line(&mut session, &host, host.at("<Child la|bel=\"'after_emoji'\""), &child, "|label: ");
    });
    r.check(".bind: the answers of the key", || {
        hover_has(&mut session, &host, host.at("onPick.bi|nd=\"this.pick\""), &["onPick"]);
        defs_at_line(&mut session, &host, host.at("onPick.bi|nd=\"this.pick\""), &child, "|onPick: ");
        defs_at_line(&mut session, &host, host.at("on|Pick.bind=\"this.pick\""), &child, "|onPick: ");
    });
    r.check(".translate: the key only, the value is plain text", || {
        hover_has(&mut session, &host, host.at("<Child la|bel.translate=\"Plain text\""), &["label"]);
        defs_at_line(&mut session, &host, host.at("<Child la|bel.translate=\"Plain text\""), &child, "|label: ");
    });
    r.check("t-props and a prop on the same tag", || {
        hover_has(&mut session, &host, host.at("t-props=\"this.|extras\""), &["extras"]);
        hover_has(&mut session, &host, host.at("<Child t-props=\"this.extras\" la|bel=\"'tp'\""), &["label", "string"]);
    });
    r.check("an unknown prop has no definition and no hover of ours", || {
        defs_none(&mut session, &host, host.at("<Child bo|gus=\"1\""));
        let hover = hover_at(&mut session, &host, host.at("<Child bo|gus=\"1\"")).unwrap_or_default();
        assert!(!hover.contains("__ols_") && !hover.contains("bogus: "), "hover is {hover:?}");
        // the known prop of the same tag still works
        hover_has(&mut session, &host, host.at("bogus=\"1\" la|bel=\"'bg'\""), &["label"]);
    });
    r.check("alias of the class", || {
        hover_has(&mut session, &host, host.at("<Alias la|bel=\"'alias'\""), &["label", "string"]);
        defs_at_line(&mut session, &host, host.at("<Alias la|bel=\"'alias'\""), &child, "|label: ");
    });
    r.check("subclass without props of its own", || {
        hover_has(&mut session, &host, host.at("<Kid la|bel=\"'kid'\""), &["label", "string"]);
        defs_at_line(&mut session, &host, host.at("<Kid la|bel=\"'kid'\""), &child, "|label: ");
    });
    r.check("spread: own key and the key of the spread", || {
        hover_has(&mut session, &host, host.at("<Spread label=\"'spread'\" ex|tra=\"true\""), &["extra"]);
        defs_at_line(&mut session, &host, host.at("<Spread label=\"'spread'\" ex|tra=\"true\""), &spread, "|extra: ");
        defs_at_line(&mut session, &host, host.at("<Spread la|bel=\"'spread'\""), &child, "|label: ");
    });
    r.check("props assigned after the class (17 to 19) or a plain useProps (20)", || {
        hover_has(&mut session, &host, host.at("<Old le|gacy=\"1\""), &["legacy", "number"]);
        defs_at_line(&mut session, &host, host.at("<Old le|gacy=\"1\""), &old, "|legacy");
    });
    r.check("props in a variable", || {
        hover_has(&mut session, &host, host.at("<Shared ti|nt=\"'red'\""), &["tint"]);
        defs_at_line(&mut session, &host, host.at("<Shared ti|nt=\"'red'\""), &shared, "|tint: ");
    });
    r.check("a class that declares its props type", || {
        hover_has(&mut session, &host, host.at("<Typed mo|de=\"'compact'\""), &["mode"]);
        let mode_site = if owl3 { "useProps({ |mode: " } else { "static props = { |mode: " };
        defs_at_line(&mut session, &host, host.at("<Typed mo|de=\"'compact'\""), &typed, mode_site);
        hover_has(&mut session, &host, host.at("mode=\"'compact'\" si|ze=\"2\""), &["size", "number"]);
    });
    r.check("\"*\" or no description: the named props only, no definition for the others", || {
        defs_none(&mut session, &host, host.at("<Loose known=\"1\" ot|her=\"2\""));
        if !owl3 {
            hover_has(&mut session, &host, host.at("<Loose kn|own=\"1\""), &["known", "number"]);
        }
    });
    r.check("t-component: the class the expression has", || {
        hover_has(&mut session, &host, host.at("t-component=\"this.dyn\" la|bel=\"'dyn'\""), &["label", "string"]);
        defs_at_line(&mut session, &host, host.at("t-component=\"this.dyn\" la|bel=\"'dyn'\""), &child, "|label: ");
    });
    r.check("CharField: own prop, prop of standardFieldProps", || {
        hover_has(&mut session, &host, host.at("<CharField name=\"'f'\" record=\"this.rec\" pla|ceholder=\"'ph'\""), &["placeholder", "string"]);
        defs_end_in(&mut session, &host, host.at("pla|ceholder=\"'ph'\""), "views/fields/char/char_field.js");
        defs_end_in(&mut session, &host, host.at("<CharField na|me=\"'f'\""), "views/fields/standard_field_props.js");
        defs_end_in(&mut session, &host, host.at("re|cord=\"this.rec\""), "views/fields/standard_field_props.js");
        hover_has(&mut session, &host, host.at("<CharField na|me=\"'f'\""), &["name", "string"]);
    });
    r.check("Dialog: prop of the class (17 to 19) or of dialogProps (20)", || {
        hover_has(&mut session, &host, host.at("<Dialog ti|tle=\"'T'\""), &["title", "string"]);
        defs_end_in(&mut session, &host, host.at("<Dialog ti|tle=\"'T'\""), "core/dialog/dialog.js");
        defs_end_in(&mut session, &host, host.at("si|ze=\"'lg'\""), "core/dialog/dialog.js");
    });
    r.check("Dropdown", || {
        hover_has(&mut session, &host, host.at("<Dropdown dis|abled=\"false\""), &["disabled", "boolean"]);
        defs_end_in(&mut session, &host, host.at("<Dropdown dis|abled=\"false\""), "core/dropdown/dropdown.js");
    });
    r.check("literal values: a value that is a union of strings", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Typed mode=\"'|'\"/>");
        let labels: Vec<&str> = labels(&items);
        for word in ["compact", "full"] {
            assert!(labels.iter().any(|l| l.contains(word)), "no value {word:?} offered, got {} items: {:?}", labels.len(), &labels[..labels.len().min(20)]);
        }
        assert!(!labels.iter().any(|l| l.contains("__ols_")), "names of the virtual document are offered");
    });
    r.finish("props on a tag");
}

// ——————————————————————————————————— steps 4, 5: completion of prop names —————————————————————————————————————————

#[test]
/// Steps 4 and 5: the names of the props at the cursor of a tag, finished, unfinished or broken; required first, the
/// used ones absent, an edit over the word; the names only the index knows (arrays, `useProps.static`).
fn test_tags_prop_name_completion() {
    boot!("test_tags_prop_name_completion", root, major, session);
    let owl3 = major >= 20;
    let mut scratch = Doc::open(&mut session, &src(&root, "scratch.xml"));
    let _scratch_js = Doc::open(&mut session, &src(&root, "scratch.js"));
    let mut listed_js = Doc::open(&mut session, &src(&root, "listed.js"));
    let mut r = Report::default();
    let child_props = ["label", "count", "onPick"];

    r.check("after the name, a space, `/>`", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Child |/>");
        offers(&items, &child_props);
        clean(&items);
    });
    r.check("after the name, a space, `>` and a closing tag", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Child |>\n            </Child>");
        offers(&items, &child_props);
        clean(&items);
    });
    r.check("a word typed, edit over the word", || {
        let (items, p) = complete(&mut session, &mut scratch, "            <Child cou|/>");
        offers(&items, &["count"]);
        edit_over(&items, "count", on_line(p, p.character - 3, p.character));
        clean(&items);
    });
    r.check("an unfinished tag at the end of the line, more tags after it", || {
        let (items, p) = complete(&mut session, &mut scratch, "            <Child cou|\n            <Child label=\"'later'\"/>");
        offers(&items, &["count"]);
        edit_over(&items, "count", on_line(p, p.character - 3, p.character));
        clean(&items);
    });
    r.check("an unfinished tag, the file ends", || {
        scratch.set_text(&mut session, "<templates>\n    <t t-name=\"module_tags.Scratch\">\n        <Child la");
        let p = scratch.at("<Child la|");
        let items = offered(&mut session, &scratch, p);
        offers(&items, &["label"]);
        clean(&items);
    });
    r.check("a prop with a value before the cursor: it is used, so absent; the others are there", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Child label=\"'x'\" |");
        offers(&items, &["count", "onPick"]);
        offers_not(&items, &["label"]);
        clean(&items);
    });
    r.check("the used ones absent after the cursor too, the one under the cursor still offered", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Child | count=\"1\" label=\"'x'\"/>");
        offers(&items, &["onPick"]);
        offers_not(&items, &["count", "label"]);
        let (items, _) = complete(&mut session, &mut scratch, "            <Child la|bel=\"'x'\" count=\"1\"/>");
        offers(&items, &["label", "onPick"]);
        offers_not(&items, &["count"]);
        clean(&items);
    });
    r.check("the tag on several lines", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Child\n                |\n            />");
        offers(&items, &child_props);
        clean(&items);
        let (items, _) = complete(&mut session, &mut scratch, "            <Child\n                label=\"'x'\"\n                |\n            />");
        offers(&items, &["count", "onPick"]);
        offers_not(&items, &["label"]);
    });
    r.check("required props come first", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Child |/>");
        let sort = |name: &str| items.iter().find(|i| i.label == name).unwrap_or_else(|| panic!("{name} not offered")).sort.clone();
        assert!(sort("label") < sort("count"), "label {:?} should sort before count {:?}", sort("label"), sort("count"));
        assert!(sort("label") < sort("onPick"), "label should sort before onPick");
        let (items, _) = complete(&mut session, &mut scratch, "            <CharField |/>");
        let sort = |name: &str| items.iter().find(|i| i.label == name).unwrap_or_else(|| panic!("{name} not offered")).sort.clone();
        assert!(sort("name") < sort("placeholder") && sort("record") < sort("placeholder"), "name and record are required, placeholder is not");
    });
    r.check("after non-ASCII text on the line, the edit range counts UTF-16 units", || {
        let (items, p) = complete(&mut session, &mut scratch, "            <span title=\"é日本😀\"/><Child cou|/>");
        offers(&items, &["count"]);
        edit_over(&items, "count", on_line(p, p.character - 3, p.character));
        let (items, _) = complete(&mut session, &mut scratch, "            <span title=\"é日本😀\"/><Child |/>");
        offers(&items, &child_props);
    });
    r.check("suffixes after `name.`", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Child onPick.|/>");
        offers(&items, &["bind", "alike", "translate"]);
        if owl3 {
            offers(&items, &["signal"]);
        } else {
            offers_not(&items, &["signal"]);
        }
        clean(&items);
    });
    r.check("alias, subclass, spread, assigned, variable", || {
        for (tag, names) in [
            ("Alias", &["label", "count"][..]),
            ("Kid", &["label", "count", "onPick"][..]),
            ("Spread", &["label", "extra"][..]),
            ("Old", &["legacy"][..]),
            ("Shared", &["tint"][..]),
            ("Typed", &["mode", "size"][..]),
        ] {
            let (items, _) = complete(&mut session, &mut scratch, &format!("            <{tag} |/>"));
            offers(&items, names);
            clean(&items);
        }
    });
    r.check("`*` or no description: the named ones, not `*`; none for a class without props", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Loose |/>");
        if !owl3 {
            offers(&items, &["known"]);
        }
        clean(&items);
        let (items, _) = complete(&mut session, &mut scratch, "            <Bare |/>");
        offers_not(&items, &["label", "count", "known"]);
        clean(&items);
    });
    r.check("t-component: the props of the class the expression has", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <t t-component=\"this.dyn\" |/>");
        offers(&items, &child_props);
        clean(&items);
    });
    r.check("real Odoo: CharField", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <CharField |/>");
        offers(&items, &["name", "record", "readonly", "placeholder", "isPassword"]);
        clean(&items);
    });
    r.check("real Odoo: Dialog (no `slots`)", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Dialog |/>");
        offers(&items, &["title", "size", "contentClass", "footer", "modalRef"]);
        clean(&items);
        let (items, _) = complete(&mut session, &mut scratch, "            <Dialog ti|>\n                text\n            </Dialog>");
        offers(&items, &["title"]);
        clean(&items);
    });
    r.check("real Odoo: Dropdown (no `slots`)", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Dropdown |/>");
        offers(&items, &["disabled"]);
        clean(&items);
    });
    r.check("an element that is no component of the template", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <div |/>");
        offers_not(&items, &child_props);
        clean(&items);
        let (items, _) = complete(&mut session, &mut scratch, "            <Unknown |/>");
        offers_not(&items, &child_props);
        clean(&items);
        let (items, _) = complete(&mut session, &mut scratch, "            <child |/>");
        offers_not(&items, &child_props);
    });
    r.check("inside a value, no prop names; the value is an expression as before", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Child label=\"this.|\"/>");
        offers_not(&items, &["count", "onPick"]);
    });

    // step 5: names that only the index knows
    r.check("array of names: both names, the optional one without its `?`", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Listed |/>");
        offers(&items, &["caption", "size"]);
        offers_not(&items, &["size?", "*"]);
        clean(&items);
    });
    r.check("array of names: definition goes to the string", || {
        scratch.set_text(&mut session, &scratch_xml("            <Listed caption=\"'x'\" size=\"1\"/>"));
        let at = scratch.at("<Listed cap|tion=");
        let listed = Doc::unopened(&src(&root, "listed.js"));
        defs_at_line(&mut session, &scratch, at, &listed, "|\"caption\"");
        hover_has(&mut session, &scratch, at, &["caption"]);
    });
    if owl3 {
        r.check("useProps.static: the name of the call and the others", || {
            let (items, _) = complete(&mut session, &mut scratch, "            <Statics |/>");
            offers(&items, &["shade", "flag"]);
            clean(&items);
            scratch.set_text(&mut session, &scratch_xml("            <Statics flag=\"true\" shade=\"'x'\"/>"));
            let at = scratch.at("<Statics fl|ag=");
            let statics = Doc::unopened(&src(&root, "statics.js"));
            defs_at_line(&mut session, &scratch, at, &statics, "useProps.static(|\"flag\"");
            scratch.set_text(&mut session, &scratch_xml("            <Statics fl=\"true\"/>"));
            defs_none(&mut session, &scratch, scratch.at("<Statics fl|="));
        });
    }
    r.check("index names: right positions after lines were added to a file that does not parse", || {
        let original = listed_js.original().to_string();
        let broken = format!("// one\n// two\n// three\n{original}\nexport class Broken {{\n    this.\n");
        listed_js.set_text(&mut session, &broken);
        let (items, _) = complete(&mut session, &mut scratch, "            <Listed |/>");
        offers(&items, &["caption", "size"]);
        scratch.set_text(&mut session, &scratch_xml("            <Listed caption=\"'x'\"/>"));
        let at = scratch.at("<Listed cap|tion=");
        let found = definitions_at(&mut session, &scratch, at);
        let expected_line = listed_js.at("|\"caption\"").line;
        assert!(found.contains(&(listed_js.path.clone(), expected_line)), "definition {found:?}, expected line {expected_line} of the edited listed.js");
        scratch.set_text(&mut session, &scratch_xml("            <Listed cap=\"'x'\"/>"));
        defs_none(&mut session, &scratch, scratch.at("<Listed ca|p="));
        listed_js.set_text(&mut session, &original);
    });
    r.finish("completion of prop names");
}

// ————————————————————————————————————————— step 6: names of tags ———————————————————————————————————————————————

#[test]
/// Step 6: `<Ch|` completes the keys of the component map of the template's class (own, inherited, spread, assigned),
/// nothing else; the closing tag answers like the opening one.
fn test_tags_tag_name_completion() {
    boot!("test_tags_tag_name_completion", root, _major, session);
    let mut pool = Doc::open(&mut session, &src(&root, "pool.xml"));
    let _pool_js = Doc::open(&mut session, &src(&root, "pool.js"));
    let child = Doc::unopened(&src(&root, "child.js"));
    let mut r = Report::default();

    let at = |session: &mut SessionInfo, pool: &mut Doc, template: &str, body: &str| -> Vec<(String, Option<CompletionItemKind>)> {
        let position = pool.set_marked(session, &pool_xml(template, body), &['|'])[0];
        completions_at(session, pool, position).into_iter().map(|i| (i.label, i.kind)).collect()
    };
    let keys = |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };

    for (label, template, expected) in [
        ("own map: plain, alias, spread, a key of a variable", "module_tags.Pool", keys(&["Child", "Alias", "Spreaded", "CharField"])),
        ("own map with a spread of the base map", "module_tags.PoolSub", keys(&["Child", "Alias", "Spreaded", "CharField", "SubOnly"])),
        ("a map inherited from two levels", "module_tags.PoolGrand", keys(&["Child", "Alias", "Spreaded", "CharField", "SubOnly"])),
        ("X.components = {...} after the class", "module_tags.PoolAssigned", keys(&["AssignedOnly"])),
    ] {
        r.check(format!("<| : {label}"), || {
            let found = at(&mut session, &mut pool, template, "            <|");
            let names: Vec<&str> = found.iter().map(|(l, _)| l.as_str()).collect();
            for key in &expected {
                assert!(names.contains(&key.as_str()), "{key:?} not offered, got {names:?}");
            }
            let foreign: Vec<&&str> = names.iter().filter(|n| !expected.iter().any(|e| e.as_str() == **n)).collect();
            assert!(foreign.is_empty(), "offers {foreign:?} besides the keys of the map");
            let not_class: Vec<&(String, Option<CompletionItemKind>)> = found.iter().filter(|(_, k)| *k != Some(CompletionItemKind::CLASS)).collect();
            assert!(not_class.is_empty(), "kind is not CLASS for {not_class:?}");
        });
        r.check(format!("<Ch| : {label}"), || {
            let found = at(&mut session, &mut pool, template, "            <Ch|");
            let names: Vec<&str> = found.iter().map(|(l, _)| l.as_str()).collect();
            let foreign: Vec<&&str> = names.iter().filter(|n| !expected.iter().any(|e| e.as_str() == **n)).collect();
            assert!(foreign.is_empty(), "offers {foreign:?} besides the keys of the map");
            assert!(names.iter().all(|n| !n.contains("__ols_")), "names of the virtual document: {names:?}");
            if expected.iter().any(|e| e == "Child") {
                assert!(names.contains(&"Child"), "`Child` is not offered after `<Ch`, got {names:?}");
            }
        });
    }
    r.check("not the classes the file imports without a map, not globals, not directives, not the component itself", || {
        let found = at(&mut session, &mut pool, "module_tags.Pool", "            <|");
        let names: Vec<&str> = found.iter().map(|(l, _)| l.as_str()).collect();
        for unwanted in ["Kid", "Dialog", "Component", "Pool", "PoolSub", "Math", "JSON", "document", "this", "t", "slots", "t-if", "t-foreach", "__ols_m0"] {
            assert!(!names.contains(&unwanted), "{unwanted:?} is offered, got {names:?}");
        }
    });
    r.check("a self-closing tag, text after the caret", || {
        let found = at(&mut session, &mut pool, "module_tags.Pool", "            <Ch|/>");
        let names: Vec<&str> = found.iter().map(|(l, _)| l.as_str()).collect();
        assert!(names.contains(&"Child") && names.contains(&"CharField"), "got {names:?}");
    });
    r.check("a tag before another tag, the file does not parse", || {
        let found = at(&mut session, &mut pool, "module_tags.Pool", "            <|\n            <Child label=\"'x'\"/>");
        let names: Vec<&str> = found.iter().map(|(l, _)| l.as_str()).collect();
        for key in ["Child", "Alias", "Spreaded", "CharField"] {
            assert!(names.contains(&key), "{key:?} not offered, got {names:?}");
        }
    });
    r.check("after non-ASCII text", || {
        let found = at(&mut session, &mut pool, "module_tags.Pool", "            <span title=\"é日本😀\"/><Ch|");
        let names: Vec<&str> = found.iter().map(|(l, _)| l.as_str()).collect();
        assert!(names.contains(&"Child"), "got {names:?}");
    });
    r.check("in a template that no component names: no component tag", || {
        let found = at(&mut session, &mut pool, "module_tags.NoComponent", "            <Ch|");
        let names: Vec<&str> = found.iter().map(|(l, _)| l.as_str()).collect();
        for unwanted in ["Child", "CharField", "Alias", "Kid"] {
            assert!(!names.contains(&unwanted), "{unwanted:?} is offered in a template without a component, got {names:?}");
        }
    });
    r.check("the closing tag: hover and definition as for the opening tag", || {
        let position = pool.set_marked(&mut session, &pool_xml("module_tags.Pool", "            <Child label=\"'x'\"></Chi|ld>"), &['|'])[0];
        hover_has(&mut session, &pool, position, &["Child"]);
        defs_at_line(&mut session, &pool, position, &child, "export class |Child");
        let opening = pool.at("<Chi|ld label=");
        defs_at_line(&mut session, &pool, opening, &child, "export class |Child");
    });
    r.check("the closing tag of an alias", || {
        let position = pool.set_marked(&mut session, &pool_xml("module_tags.Pool", "            <Alias label=\"'x'\"></Ali|as>"), &['|'])[0];
        defs_at_line(&mut session, &pool, position, &child, "export class |Child");
    });
    r.finish("tag names");
}

// ——————————————————————————————————————— step 7: references of a class ———————————————————————————————————————————

#[test]
/// Step 7: the references of a component class are its JS uses and every tag with its name in a template, also in files
/// that are not open, through aliases, subclasses and maps that spread another map; a class with the same name
/// elsewhere is not listed.
fn test_tags_references_of_a_class() {
    boot!("test_tags_references_of_a_class", root, _major, session);
    let mut child = Doc::unopened(&src(&root, "child.js"));
    let uses_a_xml = Doc::unopened(&src(&root, "uses_a.xml"));
    let uses_b_xml = Doc::unopened(&src(&root, "uses_b.xml"));
    let uses_sub_xml = Doc::unopened(&src(&root, "uses_sub.xml"));
    let uses_hidden_xml = Doc::unopened(&src(&root, "uses_hidden.xml"));
    let uses_a_js = Doc::unopened(&src(&root, "uses_a.js"));
    let decoy_xml = Doc::unopened(&src(&root, "decoy.xml"));
    let decoy_js = Doc::unopened(&src(&root, "decoy.js"));
    let dialog = Doc::unopened(&odoo_file("core/dialog/dialog.js"));
    let mut r = Report::default();

    let sites_of_child = |uses_a_xml: &Doc| -> Vec<(String, u32, u32)> {
        vec![
            uses_a_xml.site("<|Child label=\"'ua1'\""),
            uses_a_xml.site("<|Child label=\"'ua2'\""),
            uses_b_xml.site("<|Alias label=\"'ub1'\""),
            uses_sub_xml.site("<|Child label=\"'us1'\""),
            uses_sub_xml.site("<|Child label=\"'ui1'\""),
            uses_hidden_xml.site("<|Child label=\"'uh1'\""),
        ]
    };
    let check = |found: &[(String, u32, u32)], expected: &[(String, u32, u32)]| {
        let paths: Vec<String> = found.iter().map(|(p, ..)| p.clone()).collect();
        no_generated(&paths, found);
        let missing: Vec<&(String, u32, u32)> = expected.iter().filter(|e| !found.contains(e)).collect();
        assert!(missing.is_empty(), "references lack {missing:?}; found {} locations: {found:?}", found.len());
        let in_decoy: Vec<&(String, u32, u32)> = found.iter().filter(|(p, ..)| p == &decoy_xml.path || p == &decoy_js.path).collect();
        assert!(in_decoy.is_empty(), "references of another class named Child: {in_decoy:?}");
        let dupes = { let mut s = found.to_vec(); s.sort(); s.dedup(); found.len() - s.len() };
        assert_eq!(dupes, 0, "references repeat a location: {found:?}");
    };

    r.check("from the class: its tags in files that are not open, aliases, subclasses, non-exported classes", || {
        let found = references_at(&mut session, &child, child.at("export class |Child"));
        check(&found, &sites_of_child(&uses_a_xml));
        assert!(found.contains(&child.site("export class |Child")), "the declaration is not listed: {found:?}");
        assert!(found.contains(&uses_a_js.site("static components = { |Child")), "the entry of the map is not listed: {found:?}");
    });
    r.check("the position after non-ASCII text is exact", || {
        let found = references_at(&mut session, &child, child.at("export class |Child"));
        let expected = uses_a_xml.site("<|Child label=\"'ua1'\"");
        assert!(found.contains(&expected), "expected {expected:?} in {found:?}");
    });
    r.check("from a tag in an open template", || {
        let mut open = Doc::open(&mut session, &uses_a_xml.path);
        let found = references_at(&mut session, &open, open.at("<Chi|ld label=\"'ua1'\""));
        check(&found, &sites_of_child(&uses_a_xml));
        open.close(&mut session);
    });
    r.check("from an alias tag", || {
        let mut open = Doc::open(&mut session, &uses_b_xml.path);
        let found = references_at(&mut session, &open, open.at("<Ali|as label=\"'ub1'\""));
        check(&found, &sites_of_child(&uses_a_xml));
        open.close(&mut session);
    });
    r.check("the tags of a class of Odoo that lives in a file nobody opened", || {
        let found = references_at(&mut session, &dialog, dialog.at("export class |Dialog"));
        let paths: Vec<String> = found.iter().map(|(p, ..)| p.clone()).collect();
        no_generated(&paths, &found);
        let expected = uses_a_xml.site("<|Dialog title=\"'ud'\"");
        assert!(found.contains(&expected), "expected {expected:?} in {} locations", found.len());
    });
    r.check("the other class named Child has its own references", || {
        let found = references_at(&mut session, &decoy_js, decoy_js.at("export class |Child"));
        let expected = decoy_xml.site("<|Child label=\"'dc1'\"");
        assert!(found.contains(&expected), "expected {expected:?} in {found:?}");
        let foreign: Vec<&(String, u32, u32)> = found.iter().filter(|(p, ..)| p.ends_with("uses_a.xml") || p.ends_with("uses_b.xml")).collect();
        assert!(foreign.is_empty(), "tags of the other Child are listed: {foreign:?}");
    });
    r.check("after the class is edited, the answers follow", || {
        child.close(&mut session);
        let mut open = Doc::open(&mut session, &child.path);
        let text = format!("// added above\n{}", open.original());
        open.set_text(&mut session, &text);
        let found = references_at(&mut session, &open, open.at("export class |Child"));
        let paths: Vec<String> = found.iter().map(|(p, ..)| p.clone()).collect();
        no_generated(&paths, &found);
        assert!(found.contains(&open.site("export class |Child")), "the declaration moved down by one line: {found:?}");
        assert!(found.contains(&uses_a_xml.site("<|Child label=\"'ua1'\"")), "the tags are still listed");
        open.close(&mut session);
    });
    r.finish("references of a class");
}

// ————————————————————————————————————————— step 8: templates reached by a call —————————————————————————————————

#[test]
/// Step 8 (C6): a template no component names is typed by the component that calls it (one caller, two calls, two
/// related callers: the base; two unrelated callers or a `t-call-context`: nothing), also by a static string; the
/// variables of the caller are typed (Odoo 17 to 19: `t-set` in the body; 20: attributes of the call).
fn test_tags_templates_reached_by_a_call() {
    boot!("test_tags_templates_reached_by_a_call", root, major, session);
    let owl3 = major >= 20;
    let callers_js = Doc::unopened(&src(&root, "callers.js"));
    let parts = Doc::open(&mut session, &src(&root, "parts.xml"));
    let mut callers_xml = Doc::open(&mut session, &src(&root, "callers.xml"));
    let _callers_js_open = Doc::open(&mut session, &callers_js.path);
    let mut r = Report::default();

    r.check("one caller, in another file: hover, definition, completion", || {
        hover_has(&mut session, &parts, parts.at("t-out=\"this.|callerValue\""), &["callerValue", "number"]);
        defs_at_line(&mut session, &parts, parts.at("t-out=\"this.|callerValue\""), &callers_js, "this.|callerValue = 1");
        let items = offered(&mut session, &parts, parts.at("t-out=\"this.|callerValue\""));
        offers(&items, &["callerValue", "rows"]);
        clean(&items);
    });
    r.check("one caller with two calls", || {
        hover_has(&mut session, &parts, parts.at("t-out=\"this.|twiceValue\""), &["twiceValue", "number"]);
        defs_at_line(&mut session, &parts, parts.at("t-out=\"this.|twiceValue\""), &callers_js, "this.|twiceValue = 5");
    });
    r.check("a component that names the template by a static string", || {
        hover_has(&mut session, &parts, parts.at("t-out=\"this.|strungValue\""), &["strungValue", "number"]);
        defs_at_line(&mut session, &parts, parts.at("t-out=\"this.|strungValue\""), &callers_js, "this.|strungValue = 2");
    });
    r.check("two related callers: the base class", || {
        hover_has(&mut session, &parts, parts.at("t-out=\"this.|kinValue\""), &["kinValue", "number"]);
        defs_at_line(&mut session, &parts, parts.at("t-out=\"this.|kinValue\""), &callers_js, "this.|kinValue = 3");
    });
    r.check("two unrelated callers: nothing (no hover of a member, no definition, no member completion)", || {
        let position = parts.at("t-out=\"this.|prongValue\"");
        let hover = hover_at(&mut session, &parts, position).unwrap_or_default();
        assert!(!hover.contains("prongValue: number"), "hover is {hover:?}, expected no member");
        defs_none(&mut session, &parts, position);
        let items = offered(&mut session, &parts, position);
        offers_not(&items, &["prongValue"]);
        clean(&items);
    });
    r.check("t-call-context: `this` is another object, so nothing", || {
        let position = parts.at("t-out=\"this.|ctxMember\"");
        let hover = hover_at(&mut session, &parts, position).unwrap_or_default();
        assert!(!hover.contains("ctxMember: number"), "hover is {hover:?}, expected no member");
        defs_none(&mut session, &parts, position);
        offers_not(&offered(&mut session, &parts, position), &["ctxMember"]);
    });
    r.check("a t-foreach variable around the call is typed", || {
        hover_has(&mut session, &parts, parts.at("t-out=\"row.|label\""), &["label", "string"]);
        defs_at_line(&mut session, &parts, parts.at("t-out=\"row.|label\""), &callers_js, "|label: ");
    });
    if !owl3 {
        r.check("Odoo 17 to 19: a t-set in the body of the call is seen", || {
            hover_has(&mut session, &parts, parts.at("t-out=\"setItem.|label\""), &["label", "string"]);
        });
        r.check("Odoo 17 to 19: an attribute of the call is no variable", || {
            let hover = hover_at(&mut session, &parts, parts.at("t-out=\"attrItem.|label\"")).unwrap_or_default();
            assert!(!hover.contains("label: string"), "hover is {hover:?}");
        });
    } else {
        r.check("Odoo 20: the body of the call is lazy, its t-set is not seen", || {
            let hover = hover_at(&mut session, &parts, parts.at("t-out=\"setItem.|label\"")).unwrap_or_default();
            assert!(!hover.contains("label: string"), "hover is {hover:?}");
        });
        r.check("Odoo 20: an attribute of the call is a variable, an expression with its own features", || {
            hover_has(&mut session, &parts, parts.at("t-out=\"attrItem.|label\""), &["label", "string"]);
            hover_has(&mut session, &callers_xml, callers_xml.at("attrItem=\"this.|rows[0]\""), &["rows"]);
            defs_at_line(&mut session, &callers_xml, callers_xml.at("attrItem=\"this.|rows[0]\""), &callers_js, "this.|rows = ");
        });
    }
    r.check("references from the JS include the called template", || {
        let found = references_at(&mut session, &callers_js, callers_js.at("this.|callerValue = 1"));
        let paths: Vec<String> = found.iter().map(|(p, ..)| p.clone()).collect();
        no_generated(&paths, &found);
        let expected = parts.site("t-out=\"this.|callerValue\"");
        assert!(found.contains(&expected), "expected {expected:?} in {found:?}");
    });
    r.check("the template that the caller names changes: the answer follows at once", || {
        hover_has(&mut session, &parts, parts.at("p_swap_a\" t-out=\"this.|swapValue\""), &["swapValue", "number"]);
        let before = callers_xml.text().to_string();
        let edited = before.replace("<t t-call=\"module_tags.SwapA\"/>", "<t t-call=\"module_tags.SwapB\"/>");
        assert_ne!(before, edited);
        callers_xml.set_text(&mut session, &edited);
        hover_has(&mut session, &parts, parts.at("p_swap_b\" t-out=\"this.|swapValue\""), &["swapValue", "number"]);
        let hover = hover_at(&mut session, &parts, parts.at("p_swap_a\" t-out=\"this.|swapValue\"")).unwrap_or_default();
        assert!(!hover.contains("swapValue: number"), "SwapA is no longer called, hover is {hover:?}");
        callers_xml.set_text(&mut session, &before);
    });
    r.finish("templates reached by a call");
}

// ——————————————————————————————————————— review of package D (REVIEW-D.md) ———————————————————————————————————————
//
// The fixtures of the review (`Rv` names, so no case of the tests above changes) are written only for the tests that name
// `boot_review!`. M7 (docs built twice) has no case: see the end of the file.

fn review_files(major: u32) -> Vec<(String, String)> {
    let owl3 = major >= 20;
    let mut out: Vec<(String, String)> = vec![];
    let mut add = |name: &str, text: &str| out.push((format!("static/src/{name}"), text.to_string()));

    // M4: components added to a map in another file, in the three forms of Odoo
    add("rv_added.js", r#"/** @odoo-module **/
import { Component } from "@odoo/owl";

export class RvAdded extends Component {
    static template = "module_tags.RvAdded";
}

export class RvAddedB extends Component {
    static template = "module_tags.RvAddedB";
}

export class RvAddedC extends Component {
    static template = "module_tags.RvAddedC";
}
"#);
    add("rv_base.js", r#"/** @odoo-module **/
import { Component } from "@odoo/owl";

export class RvBase extends Component {
    static template = "module_tags.RvBase";
    static components = {};
}
"#);
    add("rv_patch_a.js", r#"/** @odoo-module **/
import { patch } from "@web/core/utils/patch";
import { RvBase } from "./rv_base";
import { RvAdded } from "./rv_added";

patch(RvBase, {
    components: { ...RvBase.components, RvAdded },
});
"#);
    add("rv_patch_b.js", r#"/** @odoo-module **/
import { RvBase } from "./rv_base";
import { RvAddedB } from "./rv_added";

Object.assign(RvBase.components, { RvAddedB });
"#);
    add("rv_patch_c.js", r#"/** @odoo-module **/
import { RvBase } from "./rv_base";
import { RvAddedC } from "./rv_added";

RvBase.components = { ...RvBase.components, RvAddedC };
"#);

    // M5: a template named by a static string that is not `template`, and the template that one calls
    add("rv_static.js", r#"/** @odoo-module **/
import { Component } from "@odoo/owl";
import { Child } from "./child";

export class RvStatic extends Component {
    static template = "module_tags.RvStatic";
    static recordRowTemplate = "module_tags.RvStaticRow";
    static components = { Child };
}
"#);

    // M6: the loop variable `row` of an outer call, and a member `row` of the class
    add("rv_z.js", r#"/** @odoo-module **/
import { Component } from "@odoo/owl";

export class RvZ extends Component {
    static template = "module_tags.RvZ";
    row = 1;
    rows = [{ label: "a" }];
}
"#);

    // L6: a template that calls itself, with another value
    add("rv_rec.js", r#"/** @odoo-module **/
import { Component } from "@odoo/owl";

export class RvRec extends Component {
    static template = "module_tags.RvRec";
    rows = [{ label: "a" }];
}
"#);
    let self_call = if owl3 {
        r#"<t t-call="module_tags.RvRecNode" node="'text'"/>"#
    } else {
        r#"<t t-call="module_tags.RvRecNode"><t t-set="node" t-value="'text'"/></t>"#
    };

    // L6: a template called from nine files, one more than the bound of files read
    add("rv_bound.js", r#"/** @odoo-module **/
import { Component } from "@odoo/owl";

export class RvBound extends Component {
    static template = "module_tags.RvBTop";
    rows = [{ label: "a" }];
    numbers = [1, 2];
}
"#);
    let mut top = String::from("<templates>\n    <t t-name=\"module_tags.RvBTop\">\n");
    for i in 0..9 {
        top.push_str(&format!("        <t t-call=\"module_tags.RvBMid{i}\"/>\n"));
    }
    top.push_str("    </t>\n    <t t-name=\"module_tags.RvBLeaf\">\n        <span class=\"rv_leaf\" t-out=\"item.label\"/>\n    </t>\n</templates>\n");
    add("rv_bound.xml", &top);
    for i in 0..9 {
        let list = if i == 8 { "this.numbers" } else { "this.rows" };
        add(&format!("rv_bound_{i}.xml"), &format!("<templates>\n    <t t-name=\"module_tags.RvBMid{i}\">\n        <t t-foreach=\"{list}\" t-as=\"item\" t-key=\"item_index\">\n            <t t-call=\"module_tags.RvBLeaf\"/>\n        </t>\n    </t>\n</templates>\n"));
    }

    // L1: attributes of a call: a `.translate` suffix and a reserved word
    add("rv_l1.js", r#"/** @odoo-module **/
import { Component } from "@odoo/owl";

export class RvL1 extends Component {
    static template = "module_tags.RvL1";
}
"#);

    // L2: two classes of one name, the third spreads the second
    add("rv_l2_a.js", r#"/** @odoo-module **/
import { Component } from "@odoo/owl";

export class TwinA extends Component {
    static template = "module_tags.RvTwinA";
}

export class Base1 extends Component {
    static template = "module_tags.RvBase1A";
    static components = { Twin: TwinA };
}
"#);
    add("rv_l2_b.js", r#"/** @odoo-module **/
import { Component } from "@odoo/owl";

export class TwinB extends Component {
    static template = "module_tags.RvTwinB";
}

export class Base1 extends Component {
    static template = "module_tags.RvBase1B";
    static components = { Twin: TwinB };
}
"#);
    add("rv_l2_c.js", r#"/** @odoo-module **/
import { Component } from "@odoo/owl";
import { Base1 } from "./rv_l2_b";

export class RvThird extends Component {
    static template = "module_tags.RvThird";
    static components = { ...Base1.components };
}
"#);

    // M3: a value of type `any` in a template that has a tag
    add("rv_any.js", r#"/** @odoo-module **/
import { Component } from "@odoo/owl";
import { Child } from "./child";

export class RvAny extends Component {
    static template = "module_tags.RvAny";
    static components = { Child };
    loose = JSON.parse("{}");
}
"#);
    add("rv_any.xml", "<templates>\n    <t t-name=\"module_tags.RvAny\">\n        <Child label=\"'x'\"/>\n    </t>\n</templates>\n");

    // H2: Odoo 20 code that uses `record` the way Odoo does
    if owl3 {
        add("rv_checked.js", r#"/** @odoo-module **/
import { Component, useProps } from "@odoo/owl";
import { standardFieldProps } from "@web/views/fields/standard_field_props";

export class RvChecked extends Component {
    static template = "module_tags.RvChecked";
    props = useProps({ ...standardFieldProps });

    async persist() {
        await this.props.record.save();
        this.props.record.model.root.load();
        return this.props.record.fields[this.props.name].required;
    }
}
"#);
    }

    add("rv.xml", &format!(r#"<templates>
    <t t-name="module_tags.RvBase">
        <div class="rv_base">
            <RvAdded label="'m4a'"/>
            <RvAddedB label="'m4b'"/>
            <RvAddedC label="'m4c'"/>
        </div>
    </t>
    <t t-name="module_tags.RvAdded"><span/></t>
    <t t-name="module_tags.RvAddedB"><span/></t>
    <t t-name="module_tags.RvAddedC"><span/></t>
    <t t-name="module_tags.RvStatic"><span class="rv_static"/></t>
    <t t-name="module_tags.RvStaticRow">
        <Child label="'rvs1'"/>
        <t t-call="module_tags.RvStaticInner"/>
    </t>
    <t t-name="module_tags.RvStaticInner">
        <Child label="'rvs2'"/>
    </t>
    <t t-name="module_tags.RvZ">
        <t t-foreach="this.rows" t-as="row" t-key="row_index">
            <t t-call="module_tags.RvZ1"/>
        </t>
    </t>
    <t t-name="module_tags.RvZ1">
        <t t-call="module_tags.RvZ2"/>
    </t>
    <t t-name="module_tags.RvZ2">
        <span class="rv_z" t-out="row.label"/>
    </t>
    <t t-name="module_tags.RvRec">
        <t t-foreach="this.rows" t-as="node" t-key="node_index">
            <t t-call="module_tags.RvRecNode"/>
        </t>
    </t>
    <t t-name="module_tags.RvRecNode">
        <span class="rv_rec" t-out="node.label"/>
        {self_call}
    </t>
    <t t-name="module_tags.RvL1">
        <t t-call="module_tags.RvL1Part" class="rv_cls" btnText.translate="Hello"/>
    </t>
    <t t-name="module_tags.RvL1Part">
        <span class="rv_l1" t-out="btnText"/>
    </t>
    <t t-name="module_tags.RvTwinA"><span/></t>
    <t t-name="module_tags.RvTwinB"><span/></t>
    <t t-name="module_tags.RvBase1A">
        <Twin a="1"/>
    </t>
    <t t-name="module_tags.RvBase1B">
        <Twin b="2"/>
    </t>
    <t t-name="module_tags.RvThird">
        <Twin c="3"/>
    </t>
    <t t-name="module_tags.RvChecked">
        <span class="rv_checked"/>
    </t>
</templates>
"#));
    out
}

/// `text` with `new` over `range` (one line, ASCII)
fn apply(text: &str, range: Range, new: &str) -> String {
    let offset = |p: Position| -> usize {
        let mut start = 0;
        for _ in 0..p.line {
            start += text[start..].find('\n').expect("a line of the range") + 1;
        }
        start + p.character as usize
    };
    format!("{}{}{}", &text[..offset(range.start)], new, &text[offset(range.end)..])
}

/// The text of the open document after the item `label` is accepted
#[track_caller]
fn accept(doc: &Doc, items: &[Offered], label: &str) -> String {
    let item = items.iter().find(|i| i.label == label).unwrap_or_else(|| panic!("{label:?} is not offered, got {:?}", &labels(items)[..items.len().min(40)]));
    let (range, text) = item.edit.as_ref().unwrap_or_else(|| panic!("{label:?} has no text edit"));
    apply(doc.text(), *range, text)
}

/// The text after accepting holds `expected`; the line of the tag is shown otherwise
#[track_caller]
fn accepted_gives(doc: &Doc, items: &[Offered], label: &str, expected: &[&str]) {
    let after = accept(doc, items, label);
    let missing: Vec<&&str> = expected.iter().filter(|e| !after.contains(**e)).collect();
    let tag_line = after.lines().find(|l| l.contains("<Child") || l.contains("<Char") || l.contains("<span")).unwrap_or_default();
    assert!(missing.is_empty(), "after accepting {label:?} the line is {:?}, it lacks {missing:?}", tag_line.trim());
}

/// Names of our own types of the header of a document and of TypeScript's global types: no list of a template holds them
#[track_caller]
fn no_own_names(items: &[Offered]) {
    const OURS: &[&str] = &[
        "ArrayConstructor", "BooleanConstructor", "DateConstructor", "NumberConstructor", "StringConstructor", "ObjectConstructor",
        "Exclude", "C", "K", "GetPropsWithOptionals", "ResolveProps",
    ];
    let found: Vec<&str> = labels(items).into_iter().filter(|l| l.starts_with("__Ols") || l.starts_with("__ols") || OURS.contains(l)).collect();
    assert!(found.is_empty(), "the list holds names of our own types: {found:?} ({} items)", items.len());
}

#[track_caller]
fn refs_have(found: &[(String, u32, u32)], expected: &[(String, u32, u32)]) {
    let paths: Vec<String> = found.iter().map(|(p, ..)| p.clone()).collect();
    no_generated(&paths, found);
    let missing: Vec<&(String, u32, u32)> = expected.iter().filter(|e| !found.contains(e)).collect();
    assert!(missing.is_empty(), "references lack {missing:?}; found {} locations: {found:?}", found.len());
}

#[test]
/// REVIEW-D: M1, M2, M3, M4, M5, M6, L1, L2, L4, L6, L7 and the completion right after a closing quote (H2 is
/// `test_tags_review_d_ts_check`). M7 has no case, see the end of the file.
fn test_tags_review_d() {
    boot_review!("test_tags_review_d", root, major, session, _events, false);
    let owl3 = major >= 20;
    let mut scratch = Doc::open(&mut session, &src(&root, "scratch.xml"));
    let _scratch_js = Doc::open(&mut session, &src(&root, "scratch.js"));
    let mut any_xml = Doc::open(&mut session, &src(&root, "rv_any.xml"));
    let _any_js = Doc::open(&mut session, &src(&root, "rv_any.js"));
    let child_js = Doc::unopened(&src(&root, "child.js"));
    let rv_xml = Doc::unopened(&src(&root, "rv.xml"));
    let mut r = Report::default();

    // — M1: accepting a prop —
    r.check("M1: `on|Pick.bind` accepting onPick keeps `.bind`", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Child on|Pick.bind=\"pick\"/>");
        accepted_gives(&scratch, &items, "onPick", &["<Child onPick.bind=\"pick\"/>"]);
    });
    r.check("M1: `lab|.translate` accepting label keeps `.translate` and the text", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Child lab|.translate=\"Foo\"/>");
        accepted_gives(&scratch, &items, "label", &["<Child label.translate=\"Foo\"/>"]);
    });
    r.check("M1: the cursor before `label=`, accepting count: the existing prop stays", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Child |label=\"'x'\"/>");
        accepted_gives(&scratch, &items, "count", &["label=\"'x'\"", "count"]);
    });
    r.check("M1: the cursor before `t-if=`: nothing replaces the condition", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Child |t-if=\"1\" label=\"'x'\"/>");
        if has(&items, "count") {
            accepted_gives(&scratch, &items, "count", &["t-if=\"1\"", "label=\"'x'\""]);
        }
        let on_directive: Vec<&str> = labels(&items).into_iter().filter(|l| l.starts_with("t-")).collect();
        assert!(on_directive.is_empty(), "directives are offered: {on_directive:?}");
    });
    r.check("completion right after a closing quote: the new name is separated by a space", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Child label=\"'x'\"|/>");
        accepted_gives(&scratch, &items, "count", &["label=\"'x'\" count"]);
    });

    // — M2: accepting a tag name inside a name —
    r.check("M2: `<Ch|ild` accepting Child", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <Ch|ild label=\"'x'\"/>");
        accepted_gives(&scratch, &items, "Child", &["<Child label=\"'x'\"/>"]);
        assert!(!accept(&scratch, &items, "Child").contains("Childild"));
    });
    r.check("M2: `<C|hild` accepting CharField", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <C|hild label=\"'x'\"/>");
        accepted_gives(&scratch, &items, "CharField", &["<CharField label=\"'x'\"/>"]);
    });

    // — M3: no names of our own types —
    r.check("M3: after a dot of a value of type any", || {
        let position = any_xml.set_marked(&mut session, "<templates>\n    <t t-name=\"module_tags.RvAny\">\n        <Child label=\"'x'\"/>\n        <span t-out=\"this.loose.|\"/>\n    </t>\n</templates>\n", &['|'])[0];
        let items = offered(&mut session, &any_xml, position);
        no_own_names(&items);
    });
    r.check("M3: after a dot, in the value of a prop of a tag", || {
        let position = any_xml.set_marked(&mut session, "<templates>\n    <t t-name=\"module_tags.RvAny\">\n        <Child label=\"this.loose.|\"/>\n    </t>\n</templates>\n", &['|'])[0];
        no_own_names(&offered(&mut session, &any_xml, position));
    });
    r.check("M3: the members of this, the names of a tag, the props of a tag", || {
        let position = any_xml.set_marked(&mut session, "<templates>\n    <t t-name=\"module_tags.RvAny\">\n        <Child label=\"'x'\"/>\n        <span t-out=\"this.|\"/>\n    </t>\n</templates>\n", &['|'])[0];
        no_own_names(&offered(&mut session, &any_xml, position));
        let position = any_xml.set_marked(&mut session, "<templates>\n    <t t-name=\"module_tags.RvAny\">\n        <|\n    </t>\n</templates>\n", &['|'])[0];
        no_own_names(&offered(&mut session, &any_xml, position));
        let position = any_xml.set_marked(&mut session, "<templates>\n    <t t-name=\"module_tags.RvAny\">\n        <Child |/>\n    </t>\n</templates>\n", &['|'])[0];
        no_own_names(&offered(&mut session, &any_xml, position));
    });

    // — M4, M5, L2: references —
    for (name, snippet, tag) in [
        ("patch(X, { components })", "export class |RvAdded extends", "<|RvAdded label=\"'m4a'\""),
        ("Object.assign(X.components, ...)", "export class |RvAddedB extends", "<|RvAddedB label=\"'m4b'\""),
        ("X.components = ...", "export class |RvAddedC extends", "<|RvAddedC label=\"'m4c'\""),
    ] {
        r.check(format!("M4: the tag of a component added by {name}, in another file"), || {
            let js = Doc::unopened(&src(&root, "rv_added.js"));
            let found = references_at(&mut session, &js, js.at(snippet));
            refs_have(&found, &[rv_xml.site(tag)]);
        });
    }
    r.check("M5: tags of a template named by a static string, and of the template that one calls", || {
        let found = references_at(&mut session, &child_js, child_js.at("export class |Child"));
        refs_have(&found, &[rv_xml.site("<|Child label=\"'rvs1'\""), rv_xml.site("<|Child label=\"'rvs2'\"")]);
    });
    r.check("L2: a spread of the second of two classes of one name is not a tag of the first one's component", || {
        let a = Doc::unopened(&src(&root, "rv_l2_a.js"));
        let b = Doc::unopened(&src(&root, "rv_l2_b.js"));
        let of_a = references_at(&mut session, &a, a.at("export class |TwinA extends"));
        refs_have(&of_a, &[rv_xml.site("<|Twin a=\"1\"")]);
        let third = rv_xml.site("<|Twin c=\"3\"");
        assert!(!of_a.contains(&third), "the tag of the class that spreads the other Base1 is listed for TwinA: {of_a:?}");
        let of_b = references_at(&mut session, &b, b.at("export class |TwinB extends"));
        refs_have(&of_b, &[rv_xml.site("<|Twin b=\"2\""), third]);
    });

    // — M6, L6: the variables of calls —
    if !owl3 {
        r.check("M6 (17-19): `row` of an outer call is not the member `row` of the class", || {
            let mut z = Doc::open(&mut session, &src(&root, "rv.xml"));
            let position = z.at("t-out=\"|row.label\"");
            let hover = hover_at(&mut session, &z, position).unwrap_or_default();
            assert!(!hover.contains("number") && !hover.contains("RvZ.row"), "hover is {hover:?}, the member of the class");
            defs_none_in(&mut session, &z, position, "rv_z.js");
            z.close(&mut session);
        });
    }
    r.check("L6: a template that calls itself with another value: the name is any", || {
        let mut rec = Doc::open(&mut session, &src(&root, "rv.xml"));
        hover_has(&mut session, &rec, rec.at("class=\"rv_rec\" t-out=\"|node.label\""), &["node", "any"]);
        rec.close(&mut session);
    });
    r.check("L6: a call in a ninth file, over the bound of files read: the name is any", || {
        let mut leaf = Doc::open(&mut session, &src(&root, "rv_bound.xml"));
        let hover = hover_at(&mut session, &leaf, leaf.at("t-out=\"|item.label\"")).unwrap_or_default();
        assert!(hover.contains("any"), "hover is {hover:?}, expected any: eight callers agree, the ninth was not read");
        leaf.close(&mut session);
    });

    // — L1: attributes of a call (20) —
    if owl3 {
        r.check("L1 (20): `btnText.translate=\"Hello\"` and `class=` on a call: btnText is a string, no stray words", || {
            let mut part = Doc::open(&mut session, &src(&root, "rv.xml"));
            hover_has(&mut session, &part, part.at("t-out=\"|btnText\""), &["btnText", "string"]);
            let items = offered(&mut session, &part, part.at("t-out=\"|btnText\""));
            offers(&items, &["btnText"]);
            offers_not(&items, &["Hello", "translate", "class"]);
            part.close(&mut session);
        });
    }

    // — L4: references of `t` in the standard props (20) —
    if owl3 {
        r.check("L4 (20): references of `t` and `t.object` in standard_field_props.js are inside the lines", || {
            let mut props = Doc::open(&mut session, &odoo_file("views/fields/standard_field_props.js"));
            for snippet in ["record: |t.object()", "record: t.|object()"] {
                let found = references_at(&mut session, &props, props.at(snippet));
                let paths: Vec<String> = found.iter().map(|(p, ..)| p.clone()).collect();
                no_generated(&paths, &found);
                let outside: Vec<&(String, u32, u32)> = found.iter().filter(|(path, line, column)| {
                    let Ok(text) = fs::read_to_string(path) else { return false };
                    text.lines().nth(*line as usize).is_none_or(|l| *column as usize > l.encode_utf16().count())
                }).collect();
                assert!(outside.is_empty(), "references of {snippet:?} point outside their lines: {outside:?}");
            }
            props.close(&mut session);
        });
    }

    // — L7: `<` in a value —
    r.check("L7: `<` inside an attribute value offers no tag", || {
        let (items, _) = complete(&mut session, &mut scratch, "            <span t-if=\"1 <|\"/>");
        offers_not(&items, &["Child", "Kid", "Alias", "CharField", "Dialog", "Dropdown"]);
    });
    r.finish("review of package D");
}

/// The definition at `position` does not land in a file that ends with `suffix`
#[track_caller]
fn defs_none_in(session: &mut SessionInfo, doc: &Doc, position: Position, suffix: &str) {
    let found = definitions_at(session, doc, position);
    assert!(found.iter().all(|(p, _)| !p.ends_with(suffix)), "definition at {position:?} of {} is {found:?}, it lands in {suffix:?}", doc.path);
}

#[test]
/// H2 (20): with `ts_check` on, the overlay of the standard props adds no error on the lines that use `record`
fn test_tags_review_d_ts_check() {
    boot_review!("test_tags_review_d_ts_check", root, major, session, events, true);
    if major < 20 {
        eprintln!("skipping: the overlay of `record` exists on Odoo 20 only");
        return;
    }
    let checked = Doc::open(&mut session, &src(&root, "rv_checked.js"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut found: Vec<(u32, String)> = vec![];
    while std::time::Instant::now() < deadline {
        if let Ok(odoo_ls_server::threads::ThreadMessage::TsServerDiagnostics(message)) = events.recv_timeout(std::time::Duration::from_millis(200)) {
            if message.file == checked.path {
                found.extend(message.diagnostics.iter().map(|d| (d.range.start.line, d.message.clone())));
            }
            odoo_ls_server::core::odoo::Odoo::handle_tsserver_new_diagnostics(&mut session, message);
        }
    }
    let record_lines: Vec<u32> = checked.text().lines().enumerate().filter(|(_, l)| l.contains("props.record")).map(|(i, _)| i as u32).collect();
    assert!(record_lines.len() >= 3, "the fixture lost its lines");
    let on_record: Vec<&(u32, String)> = found.iter()
        // what the base says in Odoo 20 about `props` itself is not the overlay's
        .filter(|(line, message)| record_lines.contains(line) && !message.contains("Property 'props'"))
        .collect();
    assert!(on_record.is_empty(), "errors on the lines that use `record` with ts_check on: {on_record:?} (all: {found:?})");
}

// M7 (the documents of a file are built twice per completion, `called_by` scans all templates) has no case here: the tests
// can see no count of documents built or sent, and a time is not asked for. The seam: a public counter next to
// `build_virtual_docs` (for instance `odoo_ls_server::features::owl_virtual::docs_built() -> usize`, an AtomicUsize that
// `build_virtual_docs` increments), then one completion request is one build and one token request is one build.
