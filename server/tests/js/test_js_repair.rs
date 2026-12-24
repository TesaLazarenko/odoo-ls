//! Package B of the JS work (docs/work/js-impl/DESIGN-B.md): what keeps working while a file is being typed.
//!
//! C1: after a syntax error of an XML file the rest of it keeps hover, definition, completion, references,
//! outline and folds, and the expression being typed in an unfinished tag is read too; diagnostics, rename and the
//! ids of data files keep the strict parse.
//! N1: the templates of a component keep working while its JS file does not parse.
//!
//! One server with TypeScript, as `test_js_owl_features` (same gate: `TYPESCRIPT_COMMAND`), but its own test
//! function, so that a red package B does not hide a regression of the cases of package A. The files that
//! the cases change are those of `module_owl` (greeting, tally) and of a module written in a temporary addons
//! root (`module_repair`: a model, a view, a data file, and components of its own).
//!
//! The server is driven the way an editor drives it: `didOpen`, then `didChange` with the whole text and the next
//! version. Every state is followed by a repair (the text of the disk again) after which every answer must be
//! the one of the valid file. A case reports all its failed checks together (`Report`), the later checks run too.

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::Position;
use odoo_ls_server::S;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common;
use crate::common::run_no_fail_fast;
use crate::js_owl_helpers::edit::*;

// — the module written in a temporary addons root —

const MANIFEST: &str = "{
    'name': 'Module Repair',
    'version': '1.0',
    'depends': ['base', 'module_dep'],
    'data': ['views/repair_views.xml', 'data/repair_data.xml'],
    'assets': {
        'web.assets_backend': ['module_repair/static/src/*'],
    },
    'installable': True,
}
";

const MODEL_PY: &str = "from odoo import fields, models


class RepairThing(models.Model):
    _name = 'repair.thing'
    _description = 'Repair thing'

    name = fields.Char()
    partner_id = fields.Many2one('res.partner')
    parent_id = fields.Many2one('repair.thing')
    total = fields.Integer()

    def action_confirm(self):
        return True

    def action_cancel(self):
        return True
";

const VIEWS_XML: &str = r#"<odoo>
    <record id="repair_thing_form" model="ir.ui.view">
        <field name="name">repair.thing.form</field>
        <field name="model">repair.thing</field>
        <field name="arch" type="xml">
            <form>
                <header>
                    <button name="action_confirm" type="object" string="Confirm"/>
                </header>
                <sheet>
                    <field name="name"/>
                    <field name="total"/>
                    <field name="partner_id"/>
                </sheet>
            </form>
        </field>
    </record>
</odoo>
"#;

const DATA_XML: &str = r#"<odoo>
    <record id="repair_first" model="repair.thing">
        <field name="name">First</field>
        <field name="total">1</field>
    </record>
    <record id="repair_second" model="repair.thing">
        <field name="name">Second</field>
        <field name="partner_id" ref="base.partner_root"/>
    </record>
</odoo>
"#;

const LEDGER_JS: &str = r#"/** @odoo-module **/
import { Component } from "@odoo/owl";

export class Ledger extends Component {
    static template = "module_repair.Ledger";

    setup() {
        this.total = 0;
    }

    bump() {
        this.total++;
    }
}

export class LedgerRow extends Component {
    static template = "module_repair.LedgerRow";
    static props = { label: String };

    setup() {
        this.rowLabel = "row";
    }

    again() {
        this.rowLabel = "again";
    }
}

export class LedgerLast extends Component {
    static template = "module_repair.LedgerLast";

    setup() {
        this.lastValue = 1;
    }
}
"#;

/// Its template is typed at the end of `ledger.xml` by a case: the name is in the JS before the template is
const FRESH_JS: &str = r#"/** @odoo-module **/
import { Component } from "@odoo/owl";

export class Fresh extends Component {
    static template = "module_repair.Fresh";

    setup() {
        this.freshValue = 1;
    }
}
"#;

const LEDGER_XML: &str = r#"<templates>
    <t t-name="module_repair.Ledger">
        <div class="o_ledger">
            <span t-out="this.total"/>
            <t t-call="module_repair.LedgerRow"/>
        </div>
    </t>
    <t t-name="module_repair.LedgerRow">
        <div class="o_ledger_row">
            <span t-out="this.rowLabel"/>
            <span t-out="this.props.label"/>
        </div>
    </t>
    <t t-name="module_repair.LedgerAlt">
        <div class="o_ledger_alt">
            <span t-out="this.total + 1"/>
        </div>
    </t>
    <t t-name="module_repair.LedgerLast">
        <div class="o_ledger_last">
            <span t-out="this.lastValue"/>
        </div>
    </t>
</templates>
"#;

/// A class that is not exported
const HIDDEN_JS: &str = r#"/** @odoo-module **/
import { Component } from "@odoo/owl";

class Hidden extends Component {
    static template = "module_repair.Hidden";

    setup() {
        this.secret = "s";
    }

    reveal() {
        this.secret = "r";
    }
}
"#;

const HIDDEN_XML: &str = r#"<templates>
    <t t-name="module_repair.Hidden">
        <div class="o_hidden">
            <span t-out="this.secret"/>
        </div>
    </t>
</templates>
"#;

/// Broken on the disk from the start (`this.` before the `}`)
const CROOKED_JS: &str = r#"/** @odoo-module **/
import { Component } from "@odoo/owl";

export class Crooked extends Component {
    static template = "module_repair.Crooked";

    setup() {
        this.amount = 1;
    }

    bump() {
        this.
    }
}
"#;

const CROOKED_XML: &str = r#"<templates>
    <t t-name="module_repair.Crooked">
        <div class="o_crooked">
            <span t-out="this.amount"/>
        </div>
    </t>
</templates>
"#;

/// Broken on the disk from the start, in an XML file
const SKEWED_XML: &str = r#"<templates>
    <t t-name="module_repair.Skewed">
        <div class="o_skewed">
            <span t-out="this.count"/>
            <t t-call="module_repair.SkewedPart"/>
            <Ch na
        </div>
    </t>
    <t t-name="module_repair.SkewedPart">
        <span class="o_skewed_part"/>
    </t>
</templates>
"#;

const SKEWED_JS: &str = r#"/** @odoo-module **/
import { Component } from "@odoo/owl";

export class Skewed extends Component {
    static template = "module_repair.Skewed";

    setup() {
        this.count = 1;
    }
}
"#;

/// A value of type `any` in a template that has a loop
const ANYLOOP_JS: &str = r#"/** @odoo-module **/
import { Component } from "@odoo/owl";

export class AnyLoop extends Component {
    static template = "module_repair.AnyLoop";

    setup() {
        this.items = [1, 2];
        this.blob = JSON.parse("{}");
    }
}
"#;

const ANYLOOP_XML: &str = r#"<templates>
    <t t-name="module_repair.AnyLoop">
        <div class="o_anyloop">
            <t t-foreach="this.items" t-as="item">
                <i t-out="item"/>
            </t>
            <span t-out="this.blob.x"/>
        </div>
    </t>
</templates>
"#;

fn write_module(root: &Path) {
    for (relative, content) in [
        ("__manifest__.py", MANIFEST),
        ("__init__.py", "from . import models\n"),
        ("models/__init__.py", "from . import repair_thing\n"),
        ("models/repair_thing.py", MODEL_PY),
        ("views/repair_views.xml", VIEWS_XML),
        ("data/repair_data.xml", DATA_XML),
        ("static/src/ledger.js", LEDGER_JS),
        ("static/src/ledger.xml", LEDGER_XML),
        ("static/src/fresh.js", FRESH_JS),
        ("static/src/hidden.js", HIDDEN_JS),
        ("static/src/hidden.xml", HIDDEN_XML),
        ("static/src/crooked.js", CROOKED_JS),
        ("static/src/crooked.xml", CROOKED_XML),
        ("static/src/skewed.js", SKEWED_JS),
        ("static/src/skewed.xml", SKEWED_XML),
        ("static/src/anyloop.js", ANYLOOP_JS),
        ("static/src/anyloop.xml", ANYLOOP_XML),
    ] {
        let path = root.join("module_repair").join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

// — the world of the cases —

struct World {
    greeting_js: Doc,
    greeting_xml: Doc,
    tally_js: Doc,
    tally_xml: Doc,
    ledger_js: Doc,
    ledger_xml: Doc,
    hidden_js: Doc,
    hidden_xml: Doc,
    crooked_js: Doc,
    crooked_xml: Doc,
    model_py: Doc,
    views: Doc,
    data: Doc,
    skewed_js: Doc,
    skewed_xml: Doc,
    anyloop_js: Doc,
    anyloop_xml: Doc,
}

impl World {
    fn all(&mut self) -> [&mut Doc; 17] {
        [
            &mut self.greeting_js, &mut self.greeting_xml, &mut self.tally_js, &mut self.tally_xml, &mut self.ledger_js,
            &mut self.ledger_xml, &mut self.hidden_js, &mut self.hidden_xml, &mut self.crooked_js, &mut self.crooked_xml,
            &mut self.model_py, &mut self.views, &mut self.data, &mut self.skewed_js, &mut self.skewed_xml,
            &mut self.anyloop_js, &mut self.anyloop_xml,
        ]
    }

    /// Every file as the disk has it, open (but crooked.js, which a case opens)
    fn reset(&mut self, session: &mut SessionInfo) {
        for doc in self.all() {
            if !["crooked.js", "skewed.js", "skewed.xml"].iter().any(|late| doc.path.ends_with(late)) {
                doc.reset(session);
            } else if doc.open {
                doc.close(session);
            }
        }
    }
}

fn owl3(session: &SessionInfo) -> bool {
    session.sync_odoo.version.major >= 20
}

#[test]
/// One server with TypeScript for the cases of package B. Requires env var `TYPESCRIPT_COMMAND`, otherwise skipped.
fn test_js_repair() {
    let Some(typescript_command) = common::typescript_command() else {
        eprintln!("skipping test_js_repair: set TYPESCRIPT_COMMAND to the tsc of TypeScript 7 to run it");
        return;
    };
    let temp = TempDir::new().expect("temp addons root");
    let root = fs::canonicalize(temp.path()).unwrap();
    write_module(&root);
    let owl_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");

    let _one_typescript = crate::test_typescript_bridge::one_at_a_time();
    let (mut odoo, mut config) = common::setup_server_with_typescript(true, &typescript_command);
    config.set_string_list(ConfigKey::AddonsPaths, [owl_addons.sanitize(), root.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("repair_addons"), FileMgr::pathname2uri(&root.sanitize()));
    let (mut session, _typescript_events) = common::create_init_session_with_typescript(&mut odoo, config);
    assert!(session.sync_odoo.tsserver_bridge.is_some(), "TypeScript did not start with TYPESCRIPT_COMMAND={typescript_command:?}");
    eprintln!("Odoo version={}", session.sync_odoo.version);

    let owl = |relative: &str| owl_addons.join("module_owl").join("static").join("src").join(relative).sanitize();
    let repair = |relative: &str| root.join("module_repair").join(relative).sanitize();
    let mut world = World {
        greeting_js: Doc::open(&mut session, &owl("greeting/greeting.js")),
        greeting_xml: Doc::open(&mut session, &owl("greeting/greeting.xml")),
        tally_js: Doc::unopened(&owl("tally/tally.js")),
        tally_xml: Doc::open(&mut session, &owl("tally/tally.xml")),
        ledger_js: Doc::open(&mut session, &repair("static/src/ledger.js")),
        ledger_xml: Doc::open(&mut session, &repair("static/src/ledger.xml")),
        hidden_js: Doc::open(&mut session, &repair("static/src/hidden.js")),
        hidden_xml: Doc::open(&mut session, &repair("static/src/hidden.xml")),
        crooked_js: Doc::unopened(&repair("static/src/crooked.js")),
        crooked_xml: Doc::open(&mut session, &repair("static/src/crooked.xml")),
        model_py: Doc::unopened(&repair("models/repair_thing.py")),
        views: Doc::open(&mut session, &repair("views/repair_views.xml")),
        data: Doc::open(&mut session, &repair("data/repair_data.xml")),
        skewed_js: Doc::unopened(&repair("static/src/skewed.js")),
        skewed_xml: Doc::unopened(&repair("static/src/skewed.xml")),
        anyloop_js: Doc::open(&mut session, &repair("static/src/anyloop.js")),
        anyloop_xml: Doc::open(&mut session, &repair("static/src/anyloop.xml")),
    };
    // these are opened by the case that wants them
    world.crooked_js.readonly = false;
    world.skewed_js.readonly = false;
    world.skewed_xml.readonly = false;

    run_no_fail_fast(
        [
            // C1, steps 3 and 4
            test_c1_template_states_of_a_broken_xml,
            test_c1_owl2_bare_names_of_a_broken_xml,
            test_c1_template_names_of_a_broken_open_xml,
            // C1, step 2
            test_c1_views_with_an_unfinished_tag,
            test_c1_data_files_with_an_unfinished_tag,
            test_c1_rename_and_diagnostic_stay_strict,
            // N1, step 5
            test_n1_templates_while_the_js_does_not_parse,
            test_n1_two_classes_and_a_class_that_is_not_exported,
            test_n1_text_added_above_a_broken_class,
            test_n1_repair_with_another_template,
            test_n1_open_broken_and_broken_on_disk,
            test_n1_empty_file_and_close_without_saving,
            // the review of package B
            test_b1_non_ascii_text_before_a_broken_tag,
            test_h1_loop_open_directly_in_a_template,
            test_l1_greater_than_in_an_open_value,
            test_l2_file_broken_on_disk_before_the_start,
            test_l3_rename_of_class_and_template_while_the_js_is_broken,
            test_l4_words_of_a_value_of_type_any,
            test_l5_open_interpolation_and_namespace,
            test_sweep_of_edits_at_every_element,
        ],
        |case| {
            world.reset(&mut session);
            case(&mut session, &mut world);
            world.reset(&mut session);
        },
    );
}

// — what is checked in every state —

/// The error roxmltree finds in `text` is the one the diagnostic OLS05000 carries, at the place it points, and no other
/// diagnostic comes from a file that does not parse. A text that parses has no OLS05000.
#[track_caller]
fn assert_syntax_diagnostic(session: &mut SessionInfo, doc: &Doc) {
    let diagnostics = diagnostics_of(session, &doc.path);
    let listed: Vec<(String, String)> = diagnostics.iter().map(|d| (code_of(d), d.message.clone())).collect();
    match roxmltree::Document::parse(doc.text()) {
        Ok(_) => assert!(!diagnostics.iter().any(|d| code_of(d) == "OLS05000"), "the text parses, diagnostics: {listed:?}"),
        Err(error) => {
            let at = error.pos();
            let line = at.row - 1;
            let line_text = doc.text().lines().nth(line as usize).unwrap_or("");
            let column: u32 = line_text.chars().take(at.col as usize - 1).map(|c| c.len_utf16() as u32).sum();
            assert_eq!(listed.len(), 1, "expected the one OLS05000 of {error}, got {listed:?}");
            assert_eq!(listed[0].0, "OLS05000", "diagnostics: {listed:?}");
            assert!(listed[0].1.contains(&error.to_string()), "message {:?} lacks {:?}", listed[0].1, error.to_string());
            assert_eq!(diagnostics[0].range.start, Position::new(line, column), "place of the diagnostic {listed:?}");
        }
    }
}

/// The lines of two snapshots that differ
fn assert_same(label: &str, before: &[String], after: &[String]) {
    assert_eq!(before.len(), after.len(), "{label}: snapshots of different length");
    let different: Vec<String> = before.iter().zip(after).filter(|(b, a)| b != a).map(|(b, a)| format!("  before: {b}\n  after:  {a}")).collect();
    assert!(different.is_empty(), "{label}: not as before the edit:\n{}", different.join("\n"));
}

fn show<T: std::fmt::Debug>(name: &str, value: T) -> String {
    format!("{name} = {value:?}")
}

/// Hover, definition, completion, references, outline and folds of the template `greeting.xml` (and of its component).
fn snap_greeting(session: &mut SessionInfo, w: &World) -> Vec<String> {
    let xml = &w.greeting_xml;
    vec![
        show("hover punctuation", hover_at(session, xml, xml.at("t-out=\"this.|punctuation\""))),
        show("hover title", hover_at(session, xml, xml.at("t-out=\"this.|title\""))),
        show("hover this", hover_at(session, xml, xml.at("t-out=\"th|is.title\""))),
        show("definition shout", definitions_at(session, xml, xml.at("this.|shout("))),
        show("definition title", definitions_at(session, xml, xml.at("t-out=\"this.|title\""))),
        show("definition t-name", definitions_at(session, xml, xml.at("<t t-name=\"|module_owl.Greeting\">"))),
        show("completion", labels_at(session, xml, xml.at("t-out=\"this.|props.name\""))),
        show("references of the template", references_at(session, xml, xml.at("t-name=\"|module_owl.Greeting\""))),
        show("outline", outline(session, xml)),
        show("folds", folds(session, xml)),
        show("hover in js", hover_at(session, &w.greeting_js, w.greeting_js.at("this.|punctuation.repeat"))),
    ]
}

const GREETING_ANCHOR: &str = "<span t-out=\"this.title\"/>";

/// `orig` with `insertion` and a line break before the `<span t-out="this.title"/>` line
fn insert_before(orig: &str, anchor: &str, insertion: &str) -> String {
    assert!(orig.matches(anchor).count() == 1, "anchor {anchor:?} must occur once");
    let indent = orig[..orig.find(anchor).unwrap()].rsplit('\n').next().unwrap().to_string();
    orig.replacen(anchor, &format!("{insertion}\n{indent}{anchor}"), 1)
}

/// What a state shows beyond what the rest of the file keeps
#[derive(Clone, Copy)]
enum Expect {
    /// The rest only
    Nothing,
    /// the member list of the `this.|` typed in the broken place
    Members,
    /// the same, and the definition of the `title` read at `^`
    MembersAndDefinition,
    /// an empty expression: the scope of the template
    Empty,
    /// `<Ch|`: nothing (no members, no globals)
    NoTag,
    /// `row.|` of a `t-foreach` that is not closed, and `ro^w`
    Foreach,
    /// `shown.|` of a `t-set` whose value holds a raw `&&`
    SetLocal,
}

struct XmlState {
    name: &'static str,
    /// `|` and `^` mark the carets; empty: the file loses its `</templates>`
    insertion: &'static str,
    expect: Expect,
}

use Expect::*;

/// States 1 to 9 of DESIGN-B.md section 4 (the first of them, a valid expression, is the control)
const TEMPLATE_STATES: &[XmlState] = &[
    XmlState { name: "valid control: t-if=this.|", insertion: "<i t-if=\"this.|\"/>", expect: Members },
    // 1
    XmlState { name: "1 `<`", insertion: "<", expect: Nothing },
    XmlState { name: "1 `<Ch`", insertion: "<Ch", expect: Nothing },
    XmlState { name: "1 `<Ch na`", insertion: "<Ch na", expect: Nothing },
    XmlState { name: "1 `<Ch na/>`", insertion: "<Ch na/>", expect: Nothing },
    XmlState { name: "1 `<div>`", insertion: "<div>", expect: Nothing },
    XmlState { name: "1 `</t`", insertion: "</t", expect: Nothing },
    XmlState { name: "1 `</dvi>`", insertion: "</dvi>", expect: Nothing },
    XmlState { name: "1 extra `</div>`", insertion: "</div>", expect: Nothing },
    XmlState { name: "1 `<!--`", insertion: "<!--", expect: Nothing },
    // 2
    XmlState { name: "2 t-if=this.| at the line end", insertion: "<i t-if=\"this.|", expect: Members },
    XmlState { name: "2 t-if=this.| before />", insertion: "<i t-if=\"this.|/>", expect: Members },
    XmlState { name: "2 t-if=this.| before >", insertion: "<i t-if=\"this.|>text</i>", expect: Members },
    XmlState { name: "2 t-if=| at the line end", insertion: "<i t-if=\"|", expect: Empty },
    XmlState { name: "2 t-if=| before />", insertion: "<i t-if=\"|/>", expect: Empty },
    // 3
    XmlState { name: "3 raw && in a closed value", insertion: "<i t-if=\"this.^title && this.|\"/>", expect: MembersAndDefinition },
    XmlState { name: "3 raw < in a closed value", insertion: "<i t-if=\"1 < this.|\"/>", expect: Members },
    // 4
    XmlState { name: "4 t-if=this.| class=\"x\"/>", insertion: "<i t-if=\"this.| class=\"x\"/>", expect: Members },
    // 5
    XmlState {
        name: "5 t-foreach without its closing tag",
        insertion: "<t t-foreach=\"[1, 2, 3]\" t-as=\"row\">\n            <i t-out=\"ro^w.|toFixed(1)\"/>",
        expect: Foreach,
    },
    // 6
    XmlState {
        name: "6 two errors of list 1 and one of list 3",
        insertion: "</t\n            <div>\n            <i t-if=\"this.title && this.|\"/>\n            <Ch na",
        expect: Members,
    },
    // 7
    XmlState { name: "7 `</templates>` missing", insertion: "", expect: Nothing },
    // 8
    XmlState {
        name: "8 non-ASCII before and inside the broken place",
        insertion: "<p>Привіт, 日本語 😀</p> <i class=\"ключ\" t-if=\"'日本 😀' + this.|",
        expect: Members,
    },
    // 9
    XmlState { name: "9 `<Ch|` offers nothing", insertion: "<Ch|", expect: NoTag },
    // the locals read from the original text
    XmlState {
        name: "t-set whose value has a raw &&",
        insertion: "<t t-set=\"shown\" t-value=\"this.title && 'x'\"/>\n            <i t-out=\"shown.|\"/>",
        expect: SetLocal,
    },
];

fn marks_of(insertion: &str) -> Vec<char> {
    ['|', '^'].into_iter().filter(|m| insertion.contains(*m)).collect()
}

/// The text of the state and the positions of its marks
fn state_text(doc: &Doc, anchor: &str, insertion: &str) -> (String, Vec<char>) {
    assert!(!doc.original().contains(['|', '^']), "the fixture has a char used as a mark");
    if insertion.is_empty() {
        let text = doc.original().replacen("</templates>", "", 1);
        assert_ne!(text, doc.original());
        return (text, vec![]);
    }
    (insert_before(doc.original(), anchor, insertion), marks_of(insertion))
}

/// What a broken place of `greeting.xml` leaves: the other expressions keep hover, definition and completion.
fn rest_of_greeting(session: &mut SessionInfo, w: &World, report: &mut Report, label: &str) {
    let xml = &w.greeting_xml;
    report.check(format!("{label}: hover elsewhere"), || {
        expect_hover(session, xml, xml.at("t-out=\"this.|punctuation\""), "punctuation: string");
        expect_hover(session, xml, xml.at("t-out=\"this.|separator\""), "separator: string");
    });
    report.check(format!("{label}: definition elsewhere"), || {
        expect_definition(session, xml, xml.at("this.|shout("), &w.greeting_js, "|shout(count)");
        expect_definition(session, xml, xml.at("t-out=\"this.|punctuation\""), &w.greeting_js, "this.|punctuation = \"!\"");
    });
    report.check(format!("{label}: completion elsewhere"), || {
        expect_labels(session, xml, xml.at("t-out=\"this.|props.name\""), &["title", "shout", "punctuation", "separator", "props"]);
    });
}

fn expect_in_state(session: &mut SessionInfo, w: &World, report: &mut Report, label: &str, expect: Expect, at: &[Position]) {
    let xml = &w.greeting_xml;
    match expect {
        Nothing => {}
        Members => report.check(format!("{label}: members at the broken place"), || {
            expect_labels(session, xml, at[0], &["title", "shout", "punctuation", "separator"]);
        }),
        MembersAndDefinition => {
            report.check(format!("{label}: members at the broken place"), || {
                expect_labels(session, xml, at[0], &["title", "shout", "punctuation", "separator"]);
            });
            report.check(format!("{label}: definition of title in the broken value"), || {
                expect_definition(session, xml, at[1], &w.greeting_js, "get |title()");
            });
        }
        Empty => report.check(format!("{label}: scope of an empty expression"), || {
            // Owl 2 names the members bare, Owl 3 starts from `this`
            let member = if owl3(session) { "this" } else { "title" };
            expect_labels(session, xml, at[0], &[member, "Math"]);
            expect_no_labels(session, xml, at[0], &["__ols_m0", "Greeting", "arguments"]);
        }),
        NoTag => report.check(format!("{label}: nothing for a tag"), || {
            expect_no_labels(session, xml, at[0], &["title", "shout", "punctuation", "this", "Math", "props"]);
        }),
        Foreach => {
            report.check(format!("{label}: row. is typed"), || {
                expect_labels(session, xml, at[0], &["toFixed", "toString"]);
            });
            report.check(format!("{label}: hover of the loop variable"), || {
                expect_hover(session, xml, at[1], "row: number");
            });
        }
        SetLocal => report.check(format!("{label}: the local of a t-set is typed from the original text"), || {
            expect_labels(session, xml, at[0], &["length", "toUpperCase"]);
        }),
    }
}

/// Sets the text of a state; the positions are those of the marks, `|` first and `^` second (the ones present).
fn positions(doc: &mut Doc, session: &mut SessionInfo, text: &str, marks: &[char]) -> Vec<Position> {
    let (clean, at) = unmark(text, marks);
    doc.set_text(session, &clean);
    at
}

// — C1, steps 3 and 4: the templates —

/// DESIGN-B.md section 4, XML states 1 to 9 and the locals of `t-set`, in `greeting.xml`.
fn test_c1_template_states_of_a_broken_xml(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    let before = snap_greeting(session, w);
    for state in TEMPLATE_STATES {
        let label = state.name;
        let (text, marks) = state_text(&w.greeting_xml, GREETING_ANCHOR, state.insertion);
        let at = positions(&mut w.greeting_xml, session, &text, &marks);
        rest_of_greeting(session, w, &mut report, label);
        expect_in_state(session, w, &mut report, label, state.expect, &at);
        report.check(format!("{label}: diagnostic"), || assert_syntax_diagnostic(session, &w.greeting_xml));
        w.greeting_xml.reset(session);
        report.check(format!("{label}: after the repair"), || {
            let after = snap_greeting(session, w);
            assert_same(label, &before, &after);
        });
    }
    report.finish("templates of a broken XML");
}

/// State 10: Owl 2 (Odoo 17-19) names the members bare; its fixture is `tally.xml`. Owl 3 has no bare names.
fn test_c1_owl2_bare_names_of_a_broken_xml(session: &mut SessionInfo, w: &mut World) {
    if owl3(session) {
        eprintln!("Skipping test_c1_owl2_bare_names_of_a_broken_xml: only Owl 2 (before 20.0) has bare names");
        return;
    }
    const ANCHOR: &str = "<span t-esc=\"state.count\"/>";
    let states: &[(&str, &str, bool)] = &[
        ("`<Ch na`", "<Ch na", false),
        ("`</t`", "</t", false),
        ("t-if=state.| at the line end", "<i t-if=\"state.|", true),
        ("t-if=state.| before />", "<i t-if=\"state.|/>", true),
        ("raw && in a closed value", "<i t-if=\"state.count && state.|\"/>", true),
    ];
    let mut report = Report::default();
    let snap = |session: &mut SessionInfo, w: &World| {
        let xml = &w.tally_xml;
        vec![
            show("hover count", hover_at(session, xml, xml.at("t-esc=\"state.|count\""))),
            show("hover name", hover_at(session, xml, xml.at("t-esc=\"record.|name\""))),
            show("definition state", definitions_at(session, xml, xml.at("t-esc=\"sta|te.count\""))),
            show("definition local", definitions_at(session, xml, xml.at("t-esc=\"rec|ord.name\""))),
            show("completion", labels_at(session, xml, xml.at("t-esc=\"state.|count\""))),
            show("outline", outline(session, xml)),
        ]
    };
    let before = snap(session, w);
    for (name, insertion, members) in states {
        let (text, marks) = state_text(&w.tally_xml, ANCHOR, insertion);
        let at = positions(&mut w.tally_xml, session, &text, &marks);
        let xml = &w.tally_xml;
        report.check(format!("{name}: hover and definition elsewhere"), || {
            expect_hover(session, xml, xml.at("t-esc=\"state.|count\""), "count: number");
            expect_hover(session, xml, xml.at("t-esc=\"record.|name\""), "name: string");
            expect_definition(session, xml, xml.at("t-esc=\"sta|te.count\""), &w.tally_js, "this.|state = {");
            expect_definition(session, xml, xml.at("t-esc=\"rec|ord.name\""), xml, "t-as=\"|record\"");
        });
        report.check(format!("{name}: completion elsewhere"), || {
            expect_labels(session, xml, xml.at("t-esc=\"state.|count\""), &["count"]);
        });
        if *members {
            report.check(format!("{name}: bare members at the broken place"), || {
                expect_labels(session, xml, at[0], &["count"]);
            });
        }
        report.check(format!("{name}: diagnostic"), || assert_syntax_diagnostic(session, &w.tally_xml));
        w.tally_xml.reset(session);
        report.check(format!("{name}: after the repair"), || assert_same(name, &before, &snap(session, w)));
    }
    report.finish("bare names of a broken XML (Owl 2)");
}

const LEDGER_ANCHOR: &str = "<span t-out=\"this.total\"/>";

/// Template names, the jumps and the references through them, in `ledger.xml` and `ledger.js`.
fn snap_ledger(session: &mut SessionInfo, w: &World) -> Vec<String> {
    let (xml, js) = (&w.ledger_xml, &w.ledger_js);
    vec![
        show("t-call", definitions_at(session, xml, xml.at("t-call=\"|module_repair.LedgerRow\""))),
        show("static template", definitions_at(session, js, js.at("static template = \"|module_repair.Ledger\""))),
        show("t-name", definitions_at(session, xml, xml.at("t-name=\"|module_repair.Ledger\""))),
        show("references of LedgerRow", references_at(session, xml, xml.at("t-name=\"|module_repair.LedgerRow\""))),
        show("references of Ledger", references_at(session, js, js.at("static template = \"|module_repair.Ledger\""))),
        show("hover total", hover_at(session, xml, xml.at("t-out=\"this.|total\""))),
        show("hover rowLabel", hover_at(session, xml, xml.at("t-out=\"this.|rowLabel\""))),
        show("completion", labels_at(session, xml, xml.at("t-out=\"this.|total\""))),
        show("diagnostics of the js", diagnostics_of(session, &js.path).iter().map(|d| (code_of(d), d.range.start.line)).collect::<Vec<_>>()),
    ]
}

/// The links of the templates of `ledger.xml`, as they must be at the current text of both files.
fn expect_template_links(session: &mut SessionInfo, w: &World) {
    let (xml, js) = (&w.ledger_xml, &w.ledger_js);
    // t-call to a template of the same file
    expect_definition(session, xml, xml.at("t-call=\"|module_repair.LedgerRow\""), xml, "|<t t-name=\"module_repair.LedgerRow\">");
    // the jump from the JS to the template
    expect_definition(session, js, js.at("static template = \"|module_repair.Ledger\""), xml, "|<t t-name=\"module_repair.Ledger\">");
    // references, from both sides
    let row_sites = vec![
        xml.site("t-name=\"|module_repair.LedgerRow\""),
        xml.site("t-call=\"|module_repair.LedgerRow\""),
        js.site("static template = \"|module_repair.LedgerRow\""),
    ];
    let mut expected = row_sites.clone();
    expected.sort();
    assert_eq!(references_at(session, xml, xml.at("t-name=\"|module_repair.LedgerRow\"")), expected, "references of LedgerRow from the template");
    assert_eq!(references_at(session, js, js.at("static template = \"|module_repair.LedgerRow\"")), expected, "references of LedgerRow from the JS");
    let mut ledger = vec![xml.site("t-name=\"|module_repair.Ledger\""), js.site("static template = \"|module_repair.Ledger\"")];
    ledger.sort();
    assert_eq!(references_at(session, js, js.at("static template = \"|module_repair.Ledger\"")), ledger, "references of Ledger from the JS");
}

/// Step 4: the names of the templates of an open XML file that does not parse. Nothing but OLS05000 is said about
/// the XML, and the JS does not lose its templates.
fn test_c1_template_names_of_a_broken_open_xml(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    report.check("the valid file", || expect_template_links(session, w));
    let before = snap_ledger(session, w);
    let states: &[(&str, &str)] = &[
        ("`<`", "<"),
        ("`<Ch na`", "<Ch na"),
        ("`</t`", "</t"),
        ("`<!--`", "<!--"),
        ("t-if=this.| at the line end", "<i t-if=\"this.|"),
        ("raw && in a closed value", "<i t-if=\"this.total && this.|\"/>"),
        ("`</templates>` missing", ""),
    ];
    for (name, insertion) in states {
        let (text, marks) = state_text(&w.ledger_xml, LEDGER_ANCHOR, insertion);
        positions(&mut w.ledger_xml, session, &text, &marks);
        report.check(format!("{name}: t-call, jump from JS, references"), || expect_template_links(session, w));
        report.check(format!("{name}: diagnostic of the XML"), || assert_syntax_diagnostic(session, &w.ledger_xml));
        report.check(format!("{name}: the JS is not told its template is missing"), || {
            let codes: Vec<String> = diagnostics_of(session, &w.ledger_js.path).iter().map(code_of).collect();
            assert!(!codes.contains(&"OLS06000".to_string()), "diagnostics of ledger.js: {codes:?}");
        });
        w.ledger_xml.reset(session);
        report.check(format!("{name}: after the repair"), || assert_same(name, &before, &snap_ledger(session, w)));
    }
    // break, repair, break again, then close: the file is the disk again, and the names with it
    for text in ["<Ch na", "", "<Ch na"] {
        if text.is_empty() {
            w.ledger_xml.reset(session);
        } else {
            let broken = insert_before(w.ledger_xml.original(), LEDGER_ANCHOR, text);
            w.ledger_xml.set_text(session, &broken);
        }
    }
    w.ledger_xml.close(session);
    report.check("closed after a break", || expect_template_links(session, w));
    report.check("closed after a break: as before", || assert_same("closed", &before, &snap_ledger(session, w)));
    report.finish("template names of a broken open XML");
}

// — C1, step 2: views and data files —

struct FileState {
    name: &'static str,
    /// the `|` is the caret of the completion
    insertion: &'static str,
    /// what the completion at the `|` offers, when it has one
    labels: &'static [&'static str],
    /// before the button of the header instead of before the fields of the sheet
    in_header: bool,
}

const FIELD_ANCHOR: &str = "<field name=\"total\"/>";
const BUTTON_ANCHOR: &str = "<button name=\"action_confirm\" type=\"object\" string=\"Confirm\"/>";

const VIEW_STATES: &[FileState] = &[
    FileState { name: "`<`", insertion: "<", labels: &[], in_header: false },
    FileState { name: "`<field`", insertion: "<field", labels: &[], in_header: false },
    FileState { name: "`<field na`", insertion: "<field na", labels: &[], in_header: false },
    FileState { name: "`<div>`", insertion: "<div>", labels: &[], in_header: false },
    FileState { name: "`</sheet`", insertion: "</sheet", labels: &[], in_header: false },
    FileState { name: "<field name=\"par| at the line end", insertion: "<field name=\"par|", labels: &["partner_id", "parent_id"], in_header: false },
    FileState { name: "<field name=\"par| before />", insertion: "<field name=\"par|/>", labels: &["partner_id", "parent_id"], in_header: false },
    FileState { name: "<field name=\"| at the line end", insertion: "<field name=\"|", labels: &["name", "total", "partner_id", "parent_id"], in_header: false },
    FileState { name: "<button name=\"act| at the line end", insertion: "<button name=\"act|", labels: &["action_confirm", "action_cancel"], in_header: true },
    FileState { name: "<button name=\"act| before />", insertion: "<button name=\"act|/>", labels: &["action_confirm", "action_cancel"], in_header: true },
    FileState { name: "`<button`", insertion: "<button", labels: &[], in_header: true },
];

const DATA_STATES: &[FileState] = &[
    FileState { name: "`<`", insertion: "<", labels: &[], in_header: false },
    FileState { name: "`<field`", insertion: "<field", labels: &[], in_header: false },
    FileState { name: "`<field na`", insertion: "<field na", labels: &[], in_header: false },
    FileState { name: "`</record`", insertion: "</record", labels: &[], in_header: false },
    FileState { name: "<field name=\"par| at the line end", insertion: "<field name=\"par|", labels: &["partner_id", "parent_id"], in_header: false },
    FileState { name: "<field name=\"par| before />", insertion: "<field name=\"par|/>", labels: &["partner_id", "parent_id"], in_header: false },
    FileState { name: "<field name=\"| at the line end", insertion: "<field name=\"|", labels: &["name", "total", "partner_id", "parent_id"], in_header: false },
];

/// What the file keeps: hover, definition, completion, outline, folds
fn snap_view(session: &mut SessionInfo, w: &World) -> Vec<String> {
    let v = &w.views;
    vec![
        show("hover partner_id", hover_at(session, v, v.at("<field name=\"|partner_id\"/>"))),
        show("hover button", hover_at(session, v, v.at("<button name=\"|action_confirm\""))),
        show("definition partner_id", definitions_at(session, v, v.at("<field name=\"|partner_id\"/>"))),
        show("definition button", definitions_at(session, v, v.at("<button name=\"|action_confirm\""))),
        show("completion", labels_at(session, v, v.at("<field name=\"part|ner_id\"/>"))),
        show("outline", outline(session, v)),
        show("folds", folds(session, v)),
        show("diagnostics", diagnostics_of(session, &v.path).iter().map(|d| (code_of(d), d.range.start.line)).collect::<Vec<_>>()),
    ]
}

fn snap_data(session: &mut SessionInfo, w: &World) -> Vec<String> {
    let d = &w.data;
    vec![
        show("hover partner_id", hover_at(session, d, d.at("<field name=\"|partner_id\" ref="))),
        show("definition partner_id", definitions_at(session, d, d.at("<field name=\"|partner_id\" ref="))),
        show("definition total", definitions_at(session, d, d.at("<field name=\"|total\">"))),
        show("completion", labels_at(session, d, d.at("<field name=\"tot|al\">"))),
        show("outline", outline(session, d)),
        show("folds", folds(session, d)),
        show("diagnostics", diagnostics_of(session, &d.path).iter().map(|c| (code_of(c), c.range.start.line)).collect::<Vec<_>>()),
    ]
}

/// The outline of the valid file is still there (the broken place may add an entry), the folds too, moved by the
/// lines the edit added.
fn assert_outline_and_folds_stay(session: &mut SessionInfo, doc: &Doc, valid_outline: &[String], valid_folds: &[(u32, u32)], edit_line: u32) {
    let names = outline(session, doc);
    let lost: Vec<&String> = valid_outline.iter().filter(|name| !names.contains(name)).collect();
    assert!(lost.is_empty(), "the outline lost {lost:?}, has {names:?}");
    let added = doc.text().matches('\n').count() as u32 - doc.original().matches('\n').count() as u32;
    let moved = |line: u32| if line >= edit_line { line + added } else { line };
    let now = folds(session, doc);
    let lost: Vec<(u32, u32)> = valid_folds.iter().map(|(s, e)| (moved(*s), moved(*e))).filter(|f| !now.contains(f)).collect();
    assert!(lost.is_empty(), "the folds lost {lost:?}, has {now:?}");
}

fn view_probes(session: &mut SessionInfo, w: &World, report: &mut Report, label: &str, valid: &[String]) {
    let v = &w.views;
    report.check(format!("{label}: hover elsewhere"), || {
        let hover = hover_at(session, v, v.at("<field name=\"|partner_id\"/>"));
        assert!(hover.as_deref().is_some_and(|h| h.contains("partner_id")), "hover of a field: {hover:?}");
        assert_eq!(show("hover partner_id", hover), valid[0], "hover of a field is not the one of the valid file");
    });
    report.check(format!("{label}: definition elsewhere"), || {
        expect_definition(session, v, v.at("<field name=\"|partner_id\"/>"), &w.model_py, "|partner_id = fields");
        expect_definition(session, v, v.at("<button name=\"|action_confirm\""), &w.model_py, "def |action_confirm");
    });
    report.check(format!("{label}: completion elsewhere"), || {
        let labels = show("completion", labels_at(session, v, v.at("<field name=\"part|ner_id\"/>")));
        assert_eq!(labels, valid[4], "completion in a field name is not the one of the valid file");
        expect_labels(session, v, v.at("<field name=\"part|ner_id\"/>"), &["partner_id"]);
    });
}

/// Views (step 2): another tag of the file is unfinished, or the name being typed is.
fn test_c1_views_with_an_unfinished_tag(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    let before = snap_view(session, w);
    let valid_outline = outline(session, &w.views);
    let valid_folds = folds(session, &w.views);
    assert!(!valid_outline.is_empty() && !valid_folds.is_empty(), "the valid view has an outline and folds");
    for state in VIEW_STATES {
        let label = state.name;
        let anchor = if state.in_header { BUTTON_ANCHOR } else { FIELD_ANCHOR };
        let (text, marks) = state_text(&w.views, anchor, state.insertion);
        let edit_line = w.views.original()[..w.views.original().find(anchor).unwrap()].matches('\n').count() as u32;
        let at = positions(&mut w.views, session, &text, &marks);
        view_probes(session, w, &mut report, label, &before);
        if !state.labels.is_empty() {
            report.check(format!("{label}: names listed at the broken place"), || expect_labels(session, &w.views, at[0], state.labels));
        }
        report.check(format!("{label}: outline and folds"), || {
            assert_outline_and_folds_stay(session, &w.views, &valid_outline, &valid_folds, edit_line)
        });
        report.check(format!("{label}: diagnostic"), || assert_syntax_diagnostic(session, &w.views));
        w.views.reset(session);
        report.check(format!("{label}: after the repair"), || assert_same(label, &before, &snap_view(session, w)));
    }
    // the control: the name being typed in a valid file lists the fields, the button the methods
    let (text, marks) = state_text(&w.views, FIELD_ANCHOR, "<field name=\"par|\"/>");
    let at = positions(&mut w.views, session, &text, &marks);
    report.check("valid control: field name", || expect_labels(session, &w.views, at[0], &["partner_id", "parent_id"]));
    let (text, marks) = state_text(&w.views, BUTTON_ANCHOR, "<button name=\"act|\"/>");
    let at = positions(&mut w.views, session, &text, &marks);
    report.check("valid control: button name", || expect_labels(session, &w.views, at[0], &["action_confirm", "action_cancel"]));
    report.finish("views with an unfinished tag");
}

/// Data files (step 2): the same, in records.
fn test_c1_data_files_with_an_unfinished_tag(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    let before = snap_data(session, w);
    let valid_outline = outline(session, &w.data);
    let valid_folds = folds(session, &w.data);
    assert!(!valid_outline.is_empty() && !valid_folds.is_empty(), "the valid data file has an outline and folds");
    let anchor = "<field name=\"total\">1</field>";
    for state in DATA_STATES {
        let label = state.name;
        let (text, marks) = state_text(&w.data, anchor, state.insertion);
        let edit_line = w.data.original()[..w.data.original().find(anchor).unwrap()].matches('\n').count() as u32;
        let at = positions(&mut w.data, session, &text, &marks);
        let d = &w.data;
        report.check(format!("{label}: hover elsewhere"), || {
            let hover = hover_at(session, d, d.at("<field name=\"|partner_id\" ref="));
            assert_eq!(show("hover partner_id", hover), before[0], "hover is not the one of the valid file");
        });
        report.check(format!("{label}: definition elsewhere"), || {
            expect_definition(session, d, d.at("<field name=\"|partner_id\" ref="), &w.model_py, "|partner_id = fields");
            expect_definition(session, d, d.at("<field name=\"|total\">"), &w.model_py, "|total = fields");
        });
        report.check(format!("{label}: completion elsewhere"), || {
            assert_eq!(show("completion", labels_at(session, d, d.at("<field name=\"tot|al\">"))), before[3], "completion is not the one of the valid file");
            expect_labels(session, d, d.at("<field name=\"tot|al\">"), &["total"]);
        });
        if !state.labels.is_empty() {
            report.check(format!("{label}: names listed at the broken place"), || expect_labels(session, d, at[0], state.labels));
        }
        report.check(format!("{label}: outline and folds"), || {
            assert_outline_and_folds_stay(session, d, &valid_outline, &valid_folds, edit_line)
        });
        report.check(format!("{label}: diagnostic"), || assert_syntax_diagnostic(session, d));
        w.data.reset(session);
        report.check(format!("{label}: after the repair"), || assert_same(label, &before, &snap_data(session, w)));
    }
    report.finish("data files with an unfinished tag");
}

/// Rename keeps the strict parse: from a file that does not parse it is refused, from the valid file it works.
/// The diagnostic OLS05000 of the broken file is the one of the strict parse (checked in every state above, and here
/// on a file broken at the end).
fn test_c1_rename_and_diagnostic_stay_strict(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    let field = "<field name=\"par|tner_id\"/>";
    report.check("valid control: rename of a field from the view", || {
        let (prepared, edits) = rename_at(session, &w.views, w.views.at(field), "partner_ref");
        let edits = edits.unwrap_or_default();
        assert!(prepared && edits.iter().any(|(path, _)| path.ends_with("repair_thing.py")) && edits.iter().any(|(path, _)| path.ends_with("repair_views.xml")),
            "prepared {prepared}, edits {edits:?}");
    });
    for (name, insertion) in [("`<field`", "<field"), ("<field name=\"par|", "<field name=\"par|"), ("`</sheet`", "</sheet")] {
        let (text, marks) = state_text(&w.views, FIELD_ANCHOR, insertion);
        positions(&mut w.views, session, &text, &marks);
        report.check(format!("{name}: rename from the broken view is refused"), || {
            let (prepared, edits) = rename_at(session, &w.views, w.views.at(field), "partner_ref");
            assert!(!prepared && edits.is_none(), "prepared {prepared}, edits {edits:?}");
        });
        report.check(format!("{name}: rename from a ref of the broken data file is refused"), || {
            // the data file is broken in the same way
            let (text, marks) = state_text(&w.data, "<field name=\"total\">1</field>", insertion);
            positions(&mut w.data, session, &text, &marks);
            let (prepared, edits) = rename_at(session, &w.data, w.data.at("<field name=\"par|tner_id\" ref="), "partner_ref");
            assert!(!prepared && edits.is_none(), "prepared {prepared}, edits {edits:?}");
            w.data.reset(session);
        });
        report.check(format!("{name}: the other files are not edited by a rename from the model"), || {
            // a rename started from the model of a field, while the view does not parse: the view is not
            // edited with the positions of a repaired tree (it is edited again once it parses)
            let (_, edits) = rename_at(session, &w.model_py, w.model_py.at("|partner_id = fields"), "partner_ref");
            let edits = edits.unwrap_or_default();
            assert!(!edits.iter().any(|(path, _)| path.ends_with("repair_views.xml")), "the broken view is edited: {edits:?}");
        });
        report.check(format!("{name}: diagnostic"), || assert_syntax_diagnostic(session, &w.views));
        w.views.reset(session);
    }
    // text that is not XML at all, and an error at the end of the file
    let tail = w.views.original().replacen("</odoo>", "<record", 1);
    w.views.set_text(session, &tail);
    report.check("an error in the last line: diagnostic", || assert_syntax_diagnostic(session, &w.views));
    report.check("an error in the last line: rename refused", || {
        let (prepared, edits) = rename_at(session, &w.views, w.views.at(field), "partner_ref");
        assert!(!prepared && edits.is_none(), "prepared {prepared}, edits {edits:?}");
    });
    report.finish("rename and diagnostic of a broken XML");
}

// — N1, step 5: the templates while the JS does not parse —

/// Four ways to break a method (DESIGN-B.md section 4, JS states 1 to 8)
const BREAKS: [&str; 4] = ["this.", "const x = ", "foo(", "if ("];

fn broken_ledger(w: &World, junk: &str) -> String {
    let text = w.ledger_js.original().replacen("this.total++;", junk, 1);
    assert_ne!(text, w.ledger_js.original());
    text
}

/// What the templates of `ledger.xml` and `hidden.xml` say from the component
fn expect_component_features(session: &mut SessionInfo, w: &World) {
    let (xml, js) = (&w.ledger_xml, &w.ledger_js);
    expect_hover(session, xml, xml.at("t-out=\"this.|total\""), "total: number");
    expect_labels(session, xml, xml.at("t-out=\"this.|total\""), &["total", "bump"]);
    expect_definition(session, xml, xml.at("t-out=\"this.|total\""), js, "this.|total = 0");
    expect_definition(session, xml, xml.at("<t t-name=\"|module_repair.Ledger\">"), js, "export class |Ledger extends");
}

fn snap_n1(session: &mut SessionInfo, w: &World) -> Vec<String> {
    let mut lines = snap_ledger(session, w);
    let (hx, hj) = (&w.hidden_xml, &w.hidden_js);
    lines.push(show("hover secret", hover_at(session, hx, hx.at("t-out=\"this.|secret\""))));
    lines.push(show("definition secret", definitions_at(session, hx, hx.at("t-out=\"this.|secret\""))));
    lines.push(show("definition Hidden", definitions_at(session, hx, hx.at("<t t-name=\"|module_repair.Hidden\">"))));
    lines.push(show("references of Hidden", references_at(session, hj, hj.at("static template = \"|module_repair.Hidden\""))));
    lines.push(show("outline of the JS", outline(session, &w.ledger_js)));
    lines
}

/// JS states 1 and 2: one method broken in four ways; hover and completion in the template, `t-name` to the class,
/// `static template` to the XML, references of the template name at the right range.
fn test_n1_templates_while_the_js_does_not_parse(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    report.check("the valid file", || expect_component_features(session, w));
    let before = snap_n1(session, w);
    for junk in BREAKS {
        let label = format!("break with {junk:?}");
        let text = broken_ledger(w, junk);
        w.ledger_js.set_text(session, &text);
        report.check(format!("{label}: hover, completion and definition in the template"), || expect_component_features(session, w));
        report.check(format!("{label}: static template and references of the template name"), || expect_template_links(session, w));
        report.check(format!("{label}: the template is not reported as missing"), || {
            let codes: Vec<String> = diagnostics_of(session, &w.ledger_js.path).iter().map(code_of).collect();
            assert!(!codes.contains(&"OLS06000".to_string()), "diagnostics of ledger.js: {codes:?}");
        });
        w.ledger_js.reset(session);
        report.check(format!("{label}: after the repair"), || assert_same(&label, &before, &snap_n1(session, w)));
    }
    report.finish("templates while the JS does not parse");
}

fn expect_second_class(session: &mut SessionInfo, w: &World) {
    let (xml, js) = (&w.ledger_xml, &w.ledger_js);
    expect_hover(session, xml, xml.at("t-out=\"this.|rowLabel\""), "rowLabel: string");
    expect_definition(session, xml, xml.at("t-out=\"this.|rowLabel\""), js, "this.|rowLabel = \"row\"");
    expect_definition(session, xml, xml.at("<t t-name=\"|module_repair.LedgerRow\">"), js, "export class |LedgerRow extends");
}

fn expect_first_class(session: &mut SessionInfo, w: &World) {
    let (xml, js) = (&w.ledger_xml, &w.ledger_js);
    expect_hover(session, xml, xml.at("t-out=\"this.|total\""), "total: number");
    expect_definition(session, xml, xml.at("<t t-name=\"|module_repair.Ledger\">"), js, "export class |Ledger extends");
}

fn expect_hidden_class(session: &mut SessionInfo, w: &World) {
    let (xml, js) = (&w.hidden_xml, &w.hidden_js);
    expect_hover(session, xml, xml.at("t-out=\"this.|secret\""), "secret: string");
    expect_definition(session, xml, xml.at("<t t-name=\"|module_repair.Hidden\">"), js, "class |Hidden extends");
}

/// Owl 2 only: the props of `static props`
fn expect_owl2_props(session: &mut SessionInfo, w: &World) {
    if !owl3(session) {
        let xml = &w.ledger_xml;
        expect_hover(session, xml, xml.at("t-out=\"this.props.|label\""), "label: string");
    }
}

/// JS state 4: two classes in one file keep their own templates; a break in the second class, too.
/// JS state 8: a class that is not exported (the shim), and on Owl 2 the props of `static props`.
fn test_n1_two_classes_and_a_class_that_is_not_exported(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    report.check("the valid files: both classes", || {
        expect_first_class(session, w);
        expect_second_class(session, w);
    });
    report.check("the valid files: a class that is not exported", || expect_hidden_class(session, w));
    report.check("the valid files: Owl 2 props", || expect_owl2_props(session, w));
    let before = snap_n1(session, w);
    for junk in BREAKS {
        let label = format!("break with {junk:?}");
        // the first class is broken: the second keeps its template
        let text = broken_ledger(w, junk);
        w.ledger_js.set_text(session, &text);
        report.check(format!("{label}: the second class keeps its template"), || expect_second_class(session, w));
        report.check(format!("{label}: Owl 2 props of the second class"), || expect_owl2_props(session, w));
        w.ledger_js.reset(session);
        // the second class is broken: the first keeps its template
        let text = w.ledger_js.original().replacen("this.rowLabel = \"again\";", junk, 1);
        w.ledger_js.set_text(session, &text);
        report.check(format!("{label} in the second class: the first keeps its template"), || {
            expect_first_class(session, w);
            expect_second_class(session, w);
        });
        w.ledger_js.reset(session);
        // a class that is not exported
        let text = w.hidden_js.original().replacen("this.secret = \"r\";", junk, 1);
        w.hidden_js.set_text(session, &text);
        report.check(format!("{label}: a class that is not exported"), || expect_hidden_class(session, w));
        w.hidden_js.reset(session);
        report.check(format!("{label}: after the repair"), || assert_same(&label, &before, &snap_n1(session, w)));
    }
    report.finish("two classes, a class that is not exported");
}

/// JS state 3: three lines added above the class while the file is broken, then non-ASCII text: `t-name` still lands
/// on the name of the class, and the references of the template name have the right range.
fn test_n1_text_added_above_a_broken_class(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    let before = snap_n1(session, w);
    for junk in BREAKS {
        let label = format!("break with {junk:?}");
        let broken = broken_ledger(w, junk);
        w.ledger_js.set_text(session, &broken);
        let lines = format!("// one\n// two\n// three\n{broken}");
        w.ledger_js.set_text(session, &lines);
        report.check(format!("{label}: three lines above"), || {
            expect_component_features(session, w);
            expect_template_links(session, w);
        });
        let ascii = format!("// Привіт, 日本語 😀\n// ключ\n{lines}");
        w.ledger_js.set_text(session, &ascii);
        report.check(format!("{label}: non-ASCII lines above"), || {
            expect_component_features(session, w);
            expect_template_links(session, w);
        });
        // non-ASCII text on the line of the class and the template, before the names
        let inline = ascii.replacen("export class Ledger extends", "/* 日本語 😀 */ export class Ledger extends", 1)
            .replacen("static template = \"module_repair.Ledger\"", "/* Привіт */ static template = \"module_repair.Ledger\"", 1);
        w.ledger_js.set_text(session, &inline);
        report.check(format!("{label}: non-ASCII text before the names"), || {
            expect_component_features(session, w);
            expect_template_links(session, w);
        });
        w.ledger_js.reset(session);
        report.check(format!("{label}: after the repair"), || assert_same(&label, &before, &snap_n1(session, w)));
    }
    report.finish("text added above a broken class");
}

/// JS state 5: the repair brings a new template name; the old name is no longer the component's.
fn test_n1_repair_with_another_template(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    for junk in BREAKS {
        let label = format!("break with {junk:?}");
        let broken = broken_ledger(w, junk);
        w.ledger_js.set_text(session, &broken);
        let repaired = w.ledger_js.original().replacen("static template = \"module_repair.Ledger\"", "static template = \"module_repair.LedgerAlt\"", 1);
        w.ledger_js.set_text(session, &repaired);
        report.check(format!("{label}: the new name is used"), || {
            let (xml, js) = (&w.ledger_xml, &w.ledger_js);
            expect_hover(session, xml, xml.at("t-out=\"this.|total + 1\""), "total: number");
            expect_definition(session, xml, xml.at("<t t-name=\"|module_repair.LedgerAlt\">"), js, "export class |Ledger extends");
            expect_definition(session, js, js.at("static template = \"|module_repair.LedgerAlt\""), xml, "|<t t-name=\"module_repair.LedgerAlt\">");
        });
        report.check(format!("{label}: the old name is gone"), || {
            let (xml, js) = (&w.ledger_xml, &w.ledger_js);
            let found = definitions_at(session, xml, xml.at("<t t-name=\"|module_repair.Ledger\">"));
            let class_line = js.at("export class |Ledger extends").line;
            assert!(!found.contains(&(js.path.clone(), class_line)), "the old template still leads to the class: {found:?}");
            let hover = hover_at(session, xml, xml.at("t-out=\"this.|total\""));
            assert!(!hover.as_deref().is_some_and(|h| h.contains("total: number")), "the old template is still typed: {hover:?}");
        });
        w.ledger_js.reset(session);
    }
    report.finish("repair with another template");
}

/// JS state 6: an editor buffer that is broken while the disk is good works; a file broken on the disk gives nothing
/// until it is repaired.
fn test_n1_open_broken_and_broken_on_disk(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    for junk in BREAKS {
        let label = format!("break with {junk:?}");
        let broken = broken_ledger(w, junk);
        w.ledger_js.reopen_text(session, &broken);
        report.check(format!("{label}: opened broken, the disk is good"), || {
            expect_component_features(session, w);
            expect_template_links(session, w);
        });
        w.ledger_js.reset(session);
    }
    // broken on the disk from the start
    let disk = w.crooked_js.original().to_string();
    w.crooked_js.reopen_text(session, &disk);
    report.check("broken on the disk: nothing", || {
        let (xml, js) = (&w.crooked_xml, &w.crooked_js);
        let hover = hover_at(session, xml, xml.at("t-out=\"this.|amount\""));
        assert!(!hover.as_deref().is_some_and(|h| h.contains("amount: number")), "typed by a component that never parsed: {hover:?}");
        let found = definitions_at(session, xml, xml.at("<t t-name=\"|module_repair.Crooked\">"));
        assert!(!found.iter().any(|(path, _)| path == &js.path), "linked to a component that never parsed: {found:?}");
    });
    let repaired = disk.replacen("this.\n", "this.amount++;\n", 1);
    assert_ne!(repaired, disk);
    w.crooked_js.set_text(session, &repaired);
    report.check("broken on the disk, repaired: works", || {
        let (xml, js) = (&w.crooked_xml, &w.crooked_js);
        expect_hover(session, xml, xml.at("t-out=\"this.|amount\""), "amount: number");
        expect_definition(session, xml, xml.at("<t t-name=\"|module_repair.Crooked\">"), js, "export class |Crooked extends");
    });
    // broken again: the repaired state is kept
    w.crooked_js.set_text(session, &disk);
    report.check("repaired, then broken again: kept", || {
        let (xml, js) = (&w.crooked_xml, &w.crooked_js);
        expect_hover(session, xml, xml.at("t-out=\"this.|amount\""), "amount: number");
        expect_definition(session, xml, xml.at("<t t-name=\"|module_repair.Crooked\">"), js, "export class |Crooked extends");
    });
    w.crooked_js.close(session);
    report.finish("open broken, broken on disk");
}

/// JS state 7: an emptied file loses the link, closing it without saving brings it back.
fn test_n1_empty_file_and_close_without_saving(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    let before = snap_n1(session, w);
    for junk in ["this.", ""] {
        let label = format!("{:?}", if junk.is_empty() { "emptied" } else { "broken, then emptied" });
        if !junk.is_empty() {
            let broken = broken_ledger(w, junk);
            w.ledger_js.set_text(session, &broken);
        }
        w.ledger_js.set_text(session, "");
        report.check(format!("{label}: the link is gone"), || {
            let (xml, js) = (&w.ledger_xml, &w.ledger_js);
            let found = definitions_at(session, xml, xml.at("<t t-name=\"|module_repair.Ledger\">"));
            assert!(!found.iter().any(|(path, _)| path == &js.path), "an empty file is still linked: {found:?}");
            let hover = hover_at(session, xml, xml.at("t-out=\"this.|total\""));
            assert!(!hover.as_deref().is_some_and(|h| h.contains("total: number")), "an empty file still types the template: {hover:?}");
        });
        w.ledger_js.close(session);
        report.check(format!("{label}: closed without saving, it is back"), || {
            expect_component_features(session, w);
            expect_template_links(session, w);
        });
        w.ledger_js.reset(session);
        report.check(format!("{label}: as before"), || assert_same(&label, &before, &snap_n1(session, w)));
    }
    report.finish("empty file, close without saving");
}

// — the review of package B (docs/work/js-impl/REVIEW-B.md) —

/// B1: a tag typed in front of non-ASCII text. The server must not die, and what follows the tag keeps its
/// place: the links through the names, the outline and the folds (moved by the lines the edit added).
fn test_b1_non_ascii_text_before_a_broken_tag(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    let template_junk = [
        "<b Привіт</b>", "<b Привіт", "<t t-name=\"module_repair.Sub\" Привіт", "<Ch é=", "<i Привіт</div>",
        "<b 日本語 😀", "<i é", "<i Привіт <b",
    ];
    let (outline_before, folds_before) = (outline(session, &w.ledger_xml), folds(session, &w.ledger_xml));
    let edit_line = w.ledger_xml.original()[..w.ledger_xml.original().find(LEDGER_ANCHOR).unwrap()].matches('\n').count() as u32;
    for junk in template_junk {
        let label = format!("template {junk:?}");
        let text = insert_before(w.ledger_xml.original(), LEDGER_ANCHOR, junk);
        w.ledger_xml.set_text(session, &text);
        report.check(format!("{label}: folds, outline, tokens"), || {
            token_count(session, &w.ledger_xml);
            if junk.contains("</") {
                // a closing tag typed here closes the `div` early: its fold is not the one of the valid file
                folds(session, &w.ledger_xml);
            } else {
                assert_outline_and_folds_stay(session, &w.ledger_xml, &outline_before, &folds_before, edit_line);
            }
        });
        report.check(format!("{label}: definition of the template names, references"), || expect_template_links(session, w));
        report.check(format!("{label}: hover after the tag"), || {
            let xml = &w.ledger_xml;
            expect_hover(session, xml, xml.at("t-out=\"this.|total\""), "total: number");
            expect_hover(session, xml, xml.at("t-out=\"this.|rowLabel\""), "rowLabel: string");
        });
        report.check(format!("{label}: diagnostic"), || assert_syntax_diagnostic(session, &w.ledger_xml));
        w.ledger_xml.reset(session);
    }
    // the same in a template whose component is a greeting
    for junk in ["<b Привіт</b>", "<b Привіт", "<t t-name=\"module_owl.Sub\" Привіт", "<Ch é="] {
        let label = format!("greeting {junk:?}");
        let text = insert_before(w.greeting_xml.original(), GREETING_ANCHOR, junk);
        w.greeting_xml.set_text(session, &text);
        report.check(format!("{label}: folds, outline, tokens"), || {
            token_count(session, &w.greeting_xml);
            folds(session, &w.greeting_xml);
            outline(session, &w.greeting_xml);
        });
        report.check(format!("{label}: hover and definition after the tag"), || {
            let mut inner = Report::default();
            rest_of_greeting(session, w, &mut inner, &label);
            inner.finish("the rest of the file");
        });
        report.check(format!("{label}: definition of the template name"), || {
            let xml = &w.greeting_xml;
            expect_definition(session, xml, xml.at("<t t-name=\"|module_owl.Greeting\">"), &w.greeting_js, "export class |Greeting extends");
        });
        w.greeting_xml.reset(session);
    }
    // views and data files
    let valid_view = snap_view(session, w);
    let valid_outline = outline(session, &w.views);
    let valid_folds = folds(session, &w.views);
    let view_edit_line = w.views.original()[..w.views.original().find(FIELD_ANCHOR).unwrap()].matches('\n').count() as u32;
    for junk in ["<record Опис", "<field Опис", "<b Привіт</b>", "<field é=", "<field name=\"Привіт"] {
        let label = format!("view {junk:?}");
        let text = insert_before(w.views.original(), FIELD_ANCHOR, junk);
        w.views.set_text(session, &text);
        report.check(format!("{label}: folds, outline, tokens"), || {
            token_count(session, &w.views);
            assert_outline_and_folds_stay(session, &w.views, &valid_outline, &valid_folds, view_edit_line);
        });
        report.check(format!("{label}: hover and definition after the tag"), || {
            let v = &w.views;
            expect_definition(session, v, v.at("<field name=\"|partner_id\"/>"), &w.model_py, "|partner_id = fields");
            expect_definition(session, v, v.at("<button name=\"|action_confirm\""), &w.model_py, "def |action_confirm");
            assert_eq!(show("hover partner_id", hover_at(session, v, v.at("<field name=\"|partner_id\"/>"))), valid_view[0]);
        });
        report.check(format!("{label}: diagnostic"), || assert_syntax_diagnostic(session, &w.views));
        w.views.reset(session);
    }
    let valid_data = snap_data(session, w);
    let data_anchor = "<record id=\"repair_second\" model=\"repair.thing\">";
    let data_outline = outline(session, &w.data);
    let data_folds = folds(session, &w.data);
    let data_edit_line = w.data.original()[..w.data.original().find(data_anchor).unwrap()].matches('\n').count() as u32;
    for junk in ["<record Опис", "<record id=\"Привіт", "<b Привіт</b>", "<field é="] {
        let label = format!("data {junk:?}");
        let text = insert_before(w.data.original(), data_anchor, junk);
        w.data.set_text(session, &text);
        report.check(format!("{label}: folds, outline, tokens"), || {
            token_count(session, &w.data);
            assert_outline_and_folds_stay(session, &w.data, &data_outline, &data_folds, data_edit_line);
        });
        report.check(format!("{label}: hover and definition after the tag"), || {
            let d = &w.data;
            expect_definition(session, d, d.at("<field name=\"|partner_id\" ref="), &w.model_py, "|partner_id = fields");
            assert_eq!(show("hover partner_id", hover_at(session, d, d.at("<field name=\"|partner_id\" ref="))), valid_data[0]);
        });
        report.check(format!("{label}: diagnostic"), || assert_syntax_diagnostic(session, &w.data));
        w.data.reset(session);
    }
    report.finish("non-ASCII text before a broken tag (B1)");
}

/// `(place, anchor, has a component)`; the template of LedgerAlt has no class
const LEDGER_TEMPLATES: [(&str, &str, bool); 4] = [
    ("first", "<div class=\"o_ledger\">", true),
    ("middle", "<div class=\"o_ledger_row\">", true),
    ("alt, without a component", "<div class=\"o_ledger_alt\">", false),
    ("last", "<div class=\"o_ledger_last\">", true),
];

/// H1: a loop typed as a direct child of `<t t-name>`, not yet closed, takes down nothing: `row.` is completed, every
/// template of the file keeps its name, and the JS is not told its template is missing. `</templates>` in column 0
/// and indented. Each request is asked of the valid file too (the control).
fn test_h1_loop_open_directly_in_a_template(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    let before = snap_ledger(session, w);
    let names = |session: &mut SessionInfo, w: &World| {
        let xml = &w.ledger_xml;
        for name in ["Ledger", "LedgerRow", "LedgerAlt", "LedgerLast"] {
            let snippet = format!("t-name=\"|module_repair.{name}\"");
            let found = references_at(session, xml, xml.at(&snippet));
            assert!(found.contains(&xml.site(&snippet)), "the template {name} lost its name: {found:?}");
        }
        expect_template_links(session, w);
        expect_hover(session, xml, xml.at("t-out=\"this.|total\""), "total: number");
        expect_hover(session, xml, xml.at("t-out=\"this.|rowLabel\""), "rowLabel: string");
        expect_hover(session, xml, xml.at("t-out=\"this.|lastValue\""), "lastValue: number");
        let codes: Vec<String> = diagnostics_of(session, &w.ledger_js.path).iter().map(code_of).collect();
        assert!(!codes.contains(&"OLS06000".to_string()), "diagnostics of ledger.js: {codes:?}");
    };
    // the controls: the same request in the valid file
    for (which, anchor, component) in LEDGER_TEMPLATES {
        let label = format!("control, closed loop in the {which} template");
        let text = insert_before(w.ledger_xml.original(), anchor, "<t t-foreach=\"[1, 2, 3]\" t-as=\"row\"><i t-out=\"row.|\"/></t>");
        let at = positions(&mut w.ledger_xml, session, &text, &['|']);
        if component {
            report.check(format!("{label}: row. is typed"), || expect_labels(session, &w.ledger_xml, at[0], &["toFixed", "toString"]));
        }
        report.check(format!("{label}: names and links of every template"), || names(session, w));
        w.ledger_xml.reset(session);
    }
    for indented in [false, true] {
        let column = if indented { "indented </templates>" } else { "</templates> in column 0" };
        let close = |text: String| if indented { text.replacen("</templates>", "    </templates>", 1) } else { text };
        for (which, anchor, component) in LEDGER_TEMPLATES {
            let label = format!("loop in the {which} template, {column}");
            let insertion = "<t t-foreach=\"[1, 2, 3]\" t-as=\"row\">\n            <i t-out=\"row.|\"/>";
            let text = close(insert_before(w.ledger_xml.original(), anchor, insertion));
            let at = positions(&mut w.ledger_xml, session, &text, &['|']);
            if component {
                report.check(format!("{label}: row. is typed"), || expect_labels(session, &w.ledger_xml, at[0], &["toFixed", "toString"]));
            }
            report.check(format!("{label}: names and links of every template"), || names(session, w));
            report.check(format!("{label}: diagnostic"), || assert_syntax_diagnostic(session, &w.ledger_xml));
            w.ledger_xml.reset(session);
            report.check(format!("{label}: after the repair"), || assert_same(&label, &before, &snap_ledger(session, w)));
        }
        // a new template at the end of the file, without its `</t>`; its class (fresh.js) names the template already
        for (name, inner, closed, wanted) in [
            ("a loop", "        <t t-foreach=\"[1, 2, 3]\" t-as=\"row\">\n            <i t-out=\"row.|\"/>", "        </t>", &["toFixed", "toString"][..]),
            ("members", "        <span t-out=\"this.|\"/>", "", &["freshValue"][..]),
        ] {
            let original = w.ledger_xml.original().to_string();
            let build = |end: &str| {
                let fresh = format!("    <t t-name=\"module_repair.Fresh\">\n{inner}\n{end}</templates>");
                close(original.replacen("</templates>", &fresh, 1))
            };
            // the control: the template is closed
            let label = format!("control, new template with {name} at the end, {column}");
            let text = build(&format!("{closed}\n    </t>\n"));
            let at = positions(&mut w.ledger_xml, session, &text, &['|']);
            report.check(format!("{label}: members"), || expect_labels(session, &w.ledger_xml, at[0], wanted));
            w.ledger_xml.reset(session);
            let label = format!("new template with {name} at the end, {column}");
            let text = build("");
            let at = positions(&mut w.ledger_xml, session, &text, &['|']);
            report.check(format!("{label}: members"), || expect_labels(session, &w.ledger_xml, at[0], wanted));
            report.check(format!("{label}: names and links of every template"), || {
                names(session, w);
                let xml = &w.ledger_xml;
                let snippet = "t-name=\"|module_repair.Fresh\"";
                assert!(references_at(session, xml, xml.at(snippet)).contains(&xml.site(snippet)), "the new template has no name");
            });
            w.ledger_xml.reset(session);
            report.check(format!("{label}: after the repair"), || assert_same(&label, &before, &snap_ledger(session, w)));
        }
    }
    report.finish("a loop open directly in a template (H1)");
}

/// Runs states of `greeting.xml` the way the first case does: what is left elsewhere, the expectation of the state,
/// the diagnostic, and the repair.
fn run_greeting_states(session: &mut SessionInfo, w: &mut World, report: &mut Report, states: &[XmlState]) {
    let before = snap_greeting(session, w);
    for state in states {
        let label = state.name;
        let (text, marks) = state_text(&w.greeting_xml, GREETING_ANCHOR, state.insertion);
        let at = positions(&mut w.greeting_xml, session, &text, &marks);
        rest_of_greeting(session, w, report, label);
        expect_in_state(session, w, report, label, state.expect, &at);
        report.check(format!("{label}: diagnostic"), || assert_syntax_diagnostic(session, &w.greeting_xml));
        w.greeting_xml.reset(session);
        report.check(format!("{label}: after the repair"), || assert_same(label, &before, &snap_greeting(session, w)));
    }
}

/// L1: a `>` inside an unfinished value does not end it unless a line break, `<` or the end of the file follows.
fn test_l1_greater_than_in_an_open_value(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    let states = [
        XmlState { name: "L1 `1 > this.|` at the line end", insertion: "<i t-if=\"1 > this.|", expect: Members },
        XmlState { name: "L1 arrow function then this.|", insertion: "<i t-if=\"[1].some(x => x) && this.|", expect: Members },
        XmlState { name: "L1 `a >= this.|` before />", insertion: "<i t-if=\"1 >= this.|/>", expect: Members },
        XmlState { name: "L1 control: `1 > this.|` closed", insertion: "<i t-if=\"1 > this.|\"/>", expect: Members },
    ];
    run_greeting_states(session, w, &mut report, &states);
    report.finish("a > inside an unfinished value (L1)");
}

/// L2: a file that is broken on the disk before the server starts has the names of its templates when it is opened,
/// before any edit. `skewed.xml` is such a file.
fn test_l2_file_broken_on_disk_before_the_start(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    w.skewed_xml.reset(session);
    w.skewed_js.reset(session);
    report.check("opened, not edited: t-call to a template of the same file", || {
        let xml = &w.skewed_xml;
        expect_definition(session, xml, xml.at("t-call=\"|module_repair.SkewedPart\""), xml, "|<t t-name=\"module_repair.SkewedPart\">");
    });
    report.check("opened, not edited: the jump from the JS", || {
        let (xml, js) = (&w.skewed_xml, &w.skewed_js);
        expect_definition(session, js, js.at("static template = \"|module_repair.Skewed\""), xml, "|<t t-name=\"module_repair.Skewed\">");
    });
    report.check("opened, not edited: references of a template name", || {
        let xml = &w.skewed_xml;
        let expected = {
            let mut sites = vec![xml.site("t-name=\"|module_repair.SkewedPart\""), xml.site("t-call=\"|module_repair.SkewedPart\"")];
            sites.sort();
            sites
        };
        assert_eq!(references_at(session, xml, xml.at("t-name=\"|module_repair.SkewedPart\"")), expected);
    });
    report.check("opened, not edited: the JS is not told its template is missing", || {
        let codes: Vec<String> = diagnostics_of(session, &w.skewed_js.path).iter().map(code_of).collect();
        assert!(!codes.contains(&"OLS06000".to_string()), "diagnostics of skewed.js: {codes:?}");
    });
    report.check("opened, not edited: the diagnostic of the XML", || assert_syntax_diagnostic(session, &w.skewed_xml));
    report.finish("a file broken on disk before the start (L2)");
}

/// L3: the name of the class or of the template touched while another method is broken, and undone: the link is
/// back. Two classes of one name do not take each other's record.
fn test_l3_rename_of_class_and_template_while_the_js_is_broken(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    let before = snap_n1(session, w);
    for junk in ["this.", "if ("] {
        let broken = broken_ledger(w, junk);
        let renamed_class = broken.replacen("export class Ledger extends", "export class Ledgerx extends", 1);
        let renamed_template = broken.replacen("static template = \"module_repair.Ledger\"", "static template = \"module_repair.Ledgerx\"", 1);
        for (name, edited) in [("class name", &renamed_class), ("template name", &renamed_template)] {
            let label = format!("break {junk:?}, {name} changed and undone");
            w.ledger_js.set_text(session, &broken);
            w.ledger_js.set_text(session, edited);
            w.ledger_js.set_text(session, &broken);
            report.check(format!("{label}: the link is back"), || {
                expect_component_features(session, w);
                expect_template_links(session, w);
            });
            // typed one letter at a time, as an editor does
            let steps: Vec<String> = ["Ledg", "Ledgerxy", "Ledger"].iter()
                .map(|n| broken.replacen("export class Ledger extends", &format!("export class {n} extends"), 1)).collect();
            for step in &steps {
                w.ledger_js.set_text(session, step);
            }
            report.check(format!("{label}: typed in steps, the link is back"), || expect_component_features(session, w));
            w.ledger_js.reset(session);
            report.check(format!("{label}: after the repair"), || assert_same(&label, &before, &snap_n1(session, w)));
        }
        // two classes of one name
        let inner = "\nfunction make() {\n    class Ledger {}\n    return Ledger;\n}\n";
        let after = format!("{broken}{inner}");
        let class_before = broken.replacen("export class Ledger extends", &format!("{inner}export class Ledger extends"), 1);
        for (name, text) in [("after the class", &after), ("before the class", &class_before)] {
            let label = format!("break {junk:?}, a second class of the name {name}");
            w.ledger_js.set_text(session, &broken);
            w.ledger_js.set_text(session, text);
            report.check(format!("{label}: the template stays with the exported class"), || {
                expect_component_features(session, w);
                expect_template_links(session, w);
            });
            w.ledger_js.reset(session);
        }
        // the second class stands inside a function; the exported class, or the inner one, is renamed and undone
        let with_inner = format!("{broken}{inner}");
        let exported_renamed = with_inner.replacen("export class Ledger extends", "export class Ledgerx extends", 1);
        let inner_renamed = with_inner.replacen("    class Ledger {}", "    class Inner {}", 1).replacen("return Ledger;", "return Inner;", 1);
        for (name, edited) in [("the exported class", &exported_renamed), ("the inner class", &inner_renamed)] {
            let label = format!("break {junk:?}, {name} renamed and undone, an inner class of the same name");
            w.ledger_js.set_text(session, &with_inner);
            w.ledger_js.set_text(session, edited);
            w.ledger_js.set_text(session, &with_inner);
            report.check(format!("{label}: t-name leads to the exported class, this. has its members"), || {
                expect_component_features(session, w);
                let (xml, js) = (&w.ledger_xml, &w.ledger_js);
                let found = definitions_at(session, xml, xml.at("<t t-name=\"|module_repair.Ledger\">"));
                assert_eq!(found.iter().filter(|(path, _)| path == &js.path).count(), 1, "t-name leads to {found:?}");
                expect_labels(session, xml, xml.at("t-out=\"this.|total\""), &["total", "bump"]);
                expect_template_links(session, w);
            });
            w.ledger_js.reset(session);
        }
    }
    report.finish("rename of class and template while the JS is broken (L3)");
}

/// L4: the words after a value of type `any` are the words of the file; the names of our own helper types of a loop
/// are not among them.
fn test_l4_words_of_a_value_of_type_any(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    report.check("a value of type any in a template with a loop", || {
        let xml = &w.anyloop_xml;
        let at = xml.at("t-out=\"this.blob.|x\"");
        expect_no_labels(session, xml, at, &["E", "K", "Iterable", "NonNullable", "__ols_m0"]);
    });
    report.finish("words of a value of type any (L4)");
}

/// L5: an unfinished `{{` of a `t-attf-` value is read; an empty `{{ }}` has the scope; a namespace prefix declared on
/// a sibling does not stop the file from being read.
fn test_l5_open_interpolation_and_namespace(session: &mut SessionInfo, w: &mut World) {
    let mut report = Report::default();
    let states = [
        XmlState { name: "L5 control: t-attf-class `{{this.|}}`", insertion: "<i t-attf-class=\"a {{this.|}}\"/>", expect: Members },
        XmlState { name: "L5 t-attf-class `{{this.|` at the line end", insertion: "<i t-attf-class=\"a {{this.|", expect: Members },
        XmlState { name: "L5 t-attf-class `{{this.|` before />", insertion: "<i t-attf-class=\"a {{this.|/>", expect: Members },
        XmlState { name: "L5 control: empty `{{|}}`", insertion: "<i t-attf-class=\"a {{|}}\"/>", expect: Empty },
        XmlState { name: "L5 empty `{{|` at the line end", insertion: "<i t-attf-class=\"a {{|", expect: Empty },
        XmlState {
            name: "L5 a prefix declared on a sibling, used elsewhere, and an unfinished tag",
            insertion: "<a xmlns:p=\"u\"/>\n            <p:b/>\n            <i",
            expect: Nothing,
        },
    ];
    run_greeting_states(session, w, &mut report, &states);
    report.finish("open interpolation and namespace (L5)");
}

/// An unfinished tag, non-ASCII text and open values inserted before every element of the fixture files: the folds,
/// the outline, the tokens, the hover and the completion are asked at the place and after it. The assertion is that
/// nothing panics, and that the file is as before once repaired.
fn test_sweep_of_edits_at_every_element(session: &mut SessionInfo, w: &mut World) {
    let junk = [
        "<", "<b Привіт</b>", "<b Привіт", "Привіт 日本語 😀", "<Ch é=", "<i t-if=\"this.", "<i t-if=\"'日本' + ",
        "<t t-foreach=\"[1]\" t-as=\"row\">", "</t", "<!-- Привіт", "<t t-name=\"module_repair.Sweep\" Привіт",
    ];
    let mut report = Report::default();
    type Pick = fn(&mut World) -> &mut Doc;
    let files: [(&str, Pick); 7] = [
        ("greeting.xml", |w| &mut w.greeting_xml), ("ledger.xml", |w| &mut w.ledger_xml), ("tally.xml", |w| &mut w.tally_xml),
        ("hidden.xml", |w| &mut w.hidden_xml), ("anyloop.xml", |w| &mut w.anyloop_xml), ("repair_views.xml", |w| &mut w.views),
        ("repair_data.xml", |w| &mut w.data),
    ];
    for (name, pick) in files {
        let original = pick(w).original().to_string();
        let starts: Vec<usize> = original.match_indices('<')
            .filter(|(i, _)| original[i + 1..].starts_with(|c: char| c.is_ascii_alphabetic())).map(|(i, _)| i).collect();
        for start in starts {
            for junk in junk {
                let label = format!("{name} at {} with {junk:?}", position_of_offset(&original, start).line + 1);
                let text = format!("{}{junk}\n{}", &original[..start], &original[start..]);
                let doc = pick(w);
                doc.set_text(session, &text);
                let doc = &*doc;
                report.check(label, || {
                    folds(session, doc);
                    outline(session, doc);
                    token_count(session, doc);
                    let end_of_junk = start + junk.len();
                    let moved = end_of_junk + 1;
                    let probes = [start, end_of_junk, moved, moved + 2, text.len()];
                    for offset in probes {
                        let mut offset = offset.min(text.len());
                        while !text.is_char_boundary(offset) {
                            offset -= 1;
                        }
                        let position = position_of_offset(&text, offset);
                        hover_at(session, doc, position);
                        completions_at(session, doc, position);
                    }
                });
            }
        }
        pick(w).reset(session);
        report.check(format!("{name}: valid again"), || {
            let doc = pick(w);
            assert_eq!(doc.text(), doc.original());
        });
    }
    report.finish_grouped("sweep of edits at every element");
}
