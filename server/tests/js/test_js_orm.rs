//! Package F, T8 (docs/work/js-impl/DESIGN-FG.md, steps F-8 and F-9): names in the strings of `orm` calls, and the typed
//! rows of `read` and `searchRead`.
//!
//! * `test_f8_*`: model, method and field names in `this.orm.call("model", "method")`, `read("model", ids, ["field"])`,
//!   `write("model", ids, { field })` and the others: completion (also of a string that is not closed yet, with a text
//!   edit over the string), definition, hover and references; a model that is not a literal and a receiver that is not an
//!   `orm` get no answer;
//! * `test_f9_*`: `const [first] = await this.orm.searchRead("orm.thing", [], ["email"])` types `first.email` as the
//!   field of the Python model (`string | false`), only for a literal model, never with `ts_check` or while a
//!   `// @ts-check` file is open, and again after the model's fields change. Needs TypeScript: skips without it.
//!
//! The addon `module_orm` (depends on `web`) is written into a temporary root. Nothing is written into an Odoo tree.
#![allow(dead_code)]

use lsp_types::{Position, Range};
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::threads::SessionInfo;

use crate::fg_support::*;
use crate::js_owl_helpers::edit::*;
use crate::registry_support::{labels, offered, Offered};

const MODEL_PY: &str = "from odoo import fields, models


class OrmThing(models.Model):
    _name = 'orm.thing'
    _description = 'Orm thing'

    name = fields.Char()
    email = fields.Char()
    amount = fields.Float()
    count = fields.Integer()
    partner_id = fields.Many2one('res.partner')

    def action_confirm(self):
        return True

    def action_cancel(self):
        return True

    def _hidden_method(self):
        return True


class OrmOther(models.Model):
    _name = 'orm.other'
    _description = 'Orm other'

    other_field = fields.Char()
";

const USES_JS: &str = r#"/** @odoo-module **/
import { useService } from "@web/core/utils/hooks";

export class Uses {
    setup() {
        this.orm = useService("orm");
        this.other = useService("notification");
    }

    async load(ids) {
        const rows = await this.orm.read("orm.thing", ids, ["email", "emal"]);
        const found = await this.orm.searchRead("orm.thing", [], ["email"]);
        await this.orm.call("orm.thing", "action_confirm", [ids]);
        await this.orm.call("orm.thing", "action_nope", [ids]);
        await this.orm.write("orm.thing", ids, { email: "x" });
        await this.other.read("orm.thing", ids, ["email"]);
        const model = "orm.thing";
        await this.orm.read(model, ids, ["email"]);
        return [rows, found];
    }
}
"#;

const ROWS_JS: &str = r#"/** @odoo-module **/
import { useService } from "@web/core/utils/hooks";

export class Rows {
    setup() {
        this.orm = useService("orm");
    }

    async load(ids) {
        const [first] = await this.orm.searchRead("orm.thing", [], ["email"]);
        const rows = await this.orm.read("orm.thing", ids, ["name", "amount", "partner_id"]);
        const model = "orm.thing";
        const [dyn] = await this.orm.searchRead(model, [], ["email"]);
        const result = await this.orm.call("orm.thing", "action_confirm", [ids]);
        return [first.email, rows[0].amount, rows[0].partner_id, first.amount, dyn.email, result];
    }

    async loadDynamic(param, ids) {
        const [byParam] = await this.orm.searchRead(param, [], ["email"]);
        let changing = "orm.thing";
        changing = this.pickModel();
        const [byLet] = await this.orm.searchRead(changing, [], ["email"]);
        return [byParam.email, byLet.email];
    }
}
"#;

const CHECKED_JS: &str = "// @ts-check\nexport const checked = 1;\n";

fn scratch_text(body: &str) -> String {
    format!(
        "/** @odoo-module **/
import {{ useService }} from \"@web/core/utils/hooks\";

export class Scratch {{
    setup() {{
        this.orm = useService(\"orm\");
        this.ormService = useService(\"orm\");
        this._orm = useService(\"orm\");
        this.other = useService(\"notification\");
    }}

    async run(orm, ids) {{
{body}
    }}
}}
"
    )
}

fn write_addon(root: &std::path::Path) {
    write_module(root, "module_orm", &["web"], &[]);
    write(root, "module_orm/__init__.py", "from . import models\n");
    write(root, "module_orm/models/__init__.py", "from . import orm_thing\n");
    write(root, "module_orm/models/orm_thing.py", MODEL_PY);
    write(root, "module_orm/static/src/scratch.js", &scratch_text(""));
    write(root, "module_orm/static/src/uses.js", USES_JS);
    write(root, "module_orm/static/src/rows.js", ROWS_JS);
    write(root, "module_orm/static/src/checked.js", CHECKED_JS);
}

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

/// What a completion over the content of a string must carry: a text edit that starts where the content starts and holds the
/// cursor, with the label as its text
#[track_caller]
fn edit_covers(items: &[Offered], label: &str, content_start: Position, cursor: Position) {
    let item = items.iter().find(|i| i.label == label).unwrap_or_else(|| panic!("{label:?} is not offered"));
    let (range, text): &(Range, String) = item.edit.as_ref().unwrap_or_else(|| panic!("{label:?} has no text edit"));
    assert_eq!(range.start, content_start, "edit of {label:?} starts at {:?}, the content starts at {content_start:?}", range.start);
    assert!(range.end.line == cursor.line && range.end.character >= cursor.character, "edit of {label:?} ends at {:?}, before the cursor {cursor:?}", range.end);
    assert_eq!(text, label, "edit text of {label:?}");
}

/// The body of `run` with the caret `|`; the doc holds it, and the items offered at the caret
fn complete(session: &mut SessionInfo, doc: &mut Doc, body: &str) -> (Vec<Offered>, Position) {
    let position = doc.set_marked(session, &scratch_text(body), &['|'])[0];
    (offered(session, doc, position), position)
}

#[test]
/// F-8, completion: model names in the first argument, method names in the second of `call`, field names in the list of
/// `read` and `searchRead` and in the keys of `write` and `create`; with and without the closing quote; for every receiver
/// form (`this.orm`, `this.ormService`, `this._orm`, `orm`, `.silent`, and `.cache(..)` from Odoo 19); nothing for another receiver, a model
/// that is not a literal, a model that does not exist, an argument that is not the one.
fn test_f8_completion_of_orm_strings() {
    let rig = rig(true);
    write_addon(&rig.root);
    fg_start!(rig, odoo, session, events);
    let mut scratch = Doc::open(&mut session, &rig.path("module_orm/static/src/scratch.js"));
    let mut r = Report::default();

    r.check("model names: closed string, edit over the content", || {
        let (items, cursor) = complete(&mut session, &mut scratch, "        await this.orm.searchRead(\"orm.|\", [], [\"name\"]);");
        offers(&items, &["orm.thing", "orm.other"]);
        offers_not(&items, &["name", "email", "action_confirm", "other_field"]);
        let start = Position::new(cursor.line, cursor.character - 4);
        edit_covers(&items, "orm.thing", start, cursor);
    });
    r.check("model names: the string is not closed yet (the file does not parse)", || {
        let (items, cursor) = complete(&mut session, &mut scratch, "        await this.orm.searchRead(\"orm.|");
        offers(&items, &["orm.thing", "orm.other"]);
        edit_covers(&items, "orm.thing", Position::new(cursor.line, cursor.character - 4), cursor);
    });
    r.check("model names of Odoo: `res.` offers res.partner", || {
        let (items, _) = complete(&mut session, &mut scratch, "        await this.orm.read(\"res.|\", ids, [\"name\"]);");
        offers(&items, &["res.partner"]);
    });
    r.check("every receiver form gives the same answer", || {
        for receiver in ["this.orm", "this.ormService", "this._orm", "orm", "this.orm.silent", "orm.silent"] {
            let (items, _) = complete(&mut session, &mut scratch, &format!("        await {receiver}.read(\"orm.|\", ids, [\"name\"]);"));
            offers(&items, &["orm.thing", "orm.other"]);
            let (items, _) = complete(&mut session, &mut scratch, &format!("        await {receiver}.read(\"orm.thing\", ids, [\"em|\"]);"));
            offers(&items, &["email"]);
        }
    });
    r.check("`orm.cache(..)` exists from Odoo 19 only: an ORM call there, not on 17 and 18", || {
        let receiver = "this.orm.cache({ type: \"disk\" })";
        let (items, _) = complete(&mut session, &mut scratch, &format!("        await {receiver}.read(\"orm.|\", ids, [\"name\"]);"));
        if crate::registry_support::odoo_major() >= 19 {
            offers(&items, &["orm.thing", "orm.other"]);
            let (items, _) = complete(&mut session, &mut scratch, &format!("        await {receiver}.read(\"orm.thing\", ids, [\"em|\"]);"));
            offers(&items, &["email"]);
        } else {
            offers_not(&items, &["orm.thing", "orm.other"]);
        }
    });
    r.check("another receiver: no model names, no field names", || {
        let (items, _) = complete(&mut session, &mut scratch, "        await this.other.read(\"orm.|\", ids, [\"name\"]);");
        offers_not(&items, &["orm.thing", "orm.other"]);
        let (items, _) = complete(&mut session, &mut scratch, "        await this.other.read(\"orm.thing\", ids, [\"em|\"]);");
        offers_not(&items, &["email"]);
    });
    r.check("method names: the second argument of `call`, public ones only, no fields", || {
        let (items, cursor) = complete(&mut session, &mut scratch, "        await this.orm.call(\"orm.thing\", \"action_|\", [ids]);");
        offers(&items, &["action_confirm", "action_cancel"]);
        offers_not(&items, &["_hidden_method", "name", "email"]);
        edit_covers(&items, "action_confirm", Position::new(cursor.line, cursor.character - 7), cursor);
        let (items, _) = complete(&mut session, &mut scratch, "        await this.orm.call(\"orm.thing\", \"|\", [ids]);");
        offers(&items, &["action_confirm"]);
        offers_not(&items, &["_hidden_method", "email"]);
    });
    r.check("method names: the string is not closed yet", || {
        let (items, _) = complete(&mut session, &mut scratch, "        await this.orm.call(\"orm.thing\", \"action_|");
        offers(&items, &["action_confirm", "action_cancel"]);
    });
    r.check("method names: not for another model, a model that is not a literal, a model that does not exist", || {
        let (items, _) = complete(&mut session, &mut scratch, "        await this.orm.call(\"orm.other\", \"action_|\", [ids]);");
        offers_not(&items, &["action_confirm", "action_cancel"]);
        let (items, _) = complete(&mut session, &mut scratch, "        const m = \"orm.thing\";\n        await this.orm.call(m, \"action_|\", [ids]);");
        offers_not(&items, &["action_confirm", "action_cancel"]);
        let (items, _) = complete(&mut session, &mut scratch, "        await this.orm.call(\"orm.nope\", \"action_|\", [ids]);");
        offers_not(&items, &["action_confirm", "action_cancel"]);
    });
    r.check("field names: `read` and `searchRead`, argument 2, by prefix, the model's own fields only", || {
        let (items, cursor) = complete(&mut session, &mut scratch, "        await this.orm.read(\"orm.thing\", ids, [\"em|\"]);");
        offers(&items, &["email"]);
        offers_not(&items, &["name", "other_field", "action_confirm"]);
        edit_covers(&items, "email", Position::new(cursor.line, cursor.character - 2), cursor);
        let (items, _) = complete(&mut session, &mut scratch, "        await this.orm.searchRead(\"orm.thing\", [], [\"name\", \"am|\"]);");
        offers(&items, &["amount"]);
        let (items, _) = complete(&mut session, &mut scratch, "        await this.orm.searchRead(\"orm.other\", [], [\"oth|\"]);");
        offers(&items, &["other_field"]);
        offers_not(&items, &["email"]);
    });
    r.check("field names: the list is not closed yet", || {
        let (items, _) = complete(&mut session, &mut scratch, "        await this.orm.read(\"orm.thing\", ids, [\"em|");
        offers(&items, &["email"]);
    });
    r.check("field names: not in the other arguments, not for a model that is not a literal", || {
        let (items, _) = complete(&mut session, &mut scratch, "        await this.orm.read(\"orm.thing\", [\"em|\"]);");
        offers_not(&items, &["email"]);
        let (items, _) = complete(&mut session, &mut scratch, "        const model = \"orm.thing\";\n        await this.orm.read(model, ids, [\"em|\"]);");
        offers_not(&items, &["email"]);
        let (items, _) = complete(&mut session, &mut scratch, "        await this.orm.read(\"orm.nope\", ids, [\"em|\"]);");
        offers_not(&items, &["email"]);
    });
    r.check("field names: the keys of the values of `write` and `create`", || {
        let (items, _) = complete(&mut session, &mut scratch, "        await this.orm.write(\"orm.thing\", ids, { ema| });");
        offers(&items, &["email"]);
        offers_not(&items, &["other_field"]);
        let (items, _) = complete(&mut session, &mut scratch, "        await this.orm.create(\"orm.thing\", [{ ema| }]);");
        offers(&items, &["email"]);
    });
    r.finish("completion of orm strings");
}

#[test]
/// F-8, definition, hover, references: a field name goes to the field of the Python model, a model name to its class, a method
/// name to the method; the keys of the values of `write` too; a name that does not exist, a model that is not a literal and a
/// receiver that is not an `orm` get no answer from this feature.
fn test_f8_definition_hover_references_of_orm_strings() {
    let rig = rig(true);
    write_addon(&rig.root);
    fg_start!(rig, odoo, session, events);
    let uses = Doc::open(&mut session, &rig.path("module_orm/static/src/uses.js"));
    let py = Doc::unopened(&rig.path("module_orm/models/orm_thing.py"));
    let mut r = Report::default();
    let in_py = |found: Vec<(String, u32)>, line: u32| {
        assert!(found.contains(&(py.path.clone(), line)), "definitions {found:?}, expected {}:{line}", py.path);
    };
    r.check("definition of a field name: the field in Python", || {
        let found = definitions_at(&mut session, &uses, uses.at("[\"|email\", \"emal\"]"));
        in_py(found, py.line("email = fields.Char()"));
    });
    r.check("definition of the key of the values of `write`", || {
        let found = definitions_at(&mut session, &uses, uses.at("{ |email: \"x\" }"));
        in_py(found, py.line("email = fields.Char()"));
    });
    r.check("definition of a method name: the method in Python", || {
        let found = definitions_at(&mut session, &uses, uses.at("\"|action_confirm\""));
        in_py(found, py.line("def action_confirm"));
    });
    r.check("definition of a model name: its class in Python", || {
        let found = definitions_at(&mut session, &uses, uses.at("searchRead(\"|orm.thing\""));
        let class_line = py.line("class OrmThing");
        assert!(found.iter().any(|(p, l)| *p == py.path && (class_line..=class_line + 3).contains(l)), "definitions {found:?}, expected the class at line {class_line}");
    });
    r.check("a name that does not exist gets no definition and no hover", || {
        assert!(definitions_at(&mut session, &uses, uses.at("\"|emal\"")).is_empty(), "definition of a field that does not exist");
        assert!(hover_at(&mut session, &uses, uses.at("\"|emal\"")).is_none(), "hover of a field that does not exist");
        assert!(definitions_at(&mut session, &uses, uses.at("\"|action_nope\"")).is_empty(), "definition of a method that does not exist");
        assert!(hover_at(&mut session, &uses, uses.at("\"|action_nope\"")).is_none(), "hover of a method that does not exist");
    });
    r.check("another receiver, a model that is not a literal: no answer", || {
        assert!(definitions_at(&mut session, &uses, uses.at("this.other.read(\"orm.thing\", ids, [\"|email\"]")).is_empty(), "definition for another receiver");
        assert!(definitions_at(&mut session, &uses, uses.at("this.orm.read(model, ids, [\"|email\"]")).is_empty(), "definition for a model that is no literal");
        assert!(hover_at(&mut session, &uses, uses.at("this.orm.read(model, ids, [\"|email\"]")).is_none(), "hover for a model that is no literal");
    });
    r.check("hover: the field, the model, the method", || {
        expect_hover(&mut session, &uses, uses.at("[\"|email\", \"emal\"]"), "email");
        expect_hover(&mut session, &uses, uses.at("[\"|email\", \"emal\"]"), "Char");
        expect_hover(&mut session, &uses, uses.at("searchRead(\"|orm.thing\""), "orm.thing");
        expect_hover(&mut session, &uses, uses.at("\"|action_confirm\""), "action_confirm");
    });
    r.check("references of a field name: the field in Python and the other literal uses, not the ones of another receiver", || {
        let found = references_at(&mut session, &uses, uses.at("[\"|email\", \"emal\"]"));
        let lines: Vec<(String, u32)> = found.iter().map(|(p, l, _)| (p.clone(), *l)).collect();
        let expected = [
            (py.path.clone(), py.line("email = fields.Char()")),
            (uses.path.clone(), uses.line("this.orm.read(\"orm.thing\", ids, [\"email\"")),
            (uses.path.clone(), uses.line("this.orm.searchRead(\"orm.thing\", [], [\"email\"]")),
            (uses.path.clone(), uses.line("{ email: \"x\" }")),
        ];
        for site in &expected {
            assert!(lines.contains(site), "references lack {site:?}: {lines:?}");
        }
        for snippet in ["this.other.read(\"orm.thing\"", "this.orm.read(model"] {
            let line = (uses.path.clone(), uses.line(snippet));
            assert!(!lines.contains(&line), "references hold {snippet:?}: {lines:?}");
        }
        assert!(lines.iter().all(|(p, _)| !p.contains("__ols_")), "a generated document in {lines:?}");
    });
    r.finish("definition, hover and references of orm strings");
}

// ———————————————————————————————————————————————— F-9 ————————————————————————————————————————————————————————————

fn rows_hover(session: &mut SessionInfo, rows: &Doc, snippet: &str) -> String {
    hover_at(session, rows, rows.at(snippet)).unwrap_or_default()
}

#[test]
/// F-9: `read` and `searchRead` with a literal model give rows typed by the Python model, with the fields asked for; a model
/// that is not a literal, a field that was not asked for and the result of `orm.call` stay `any`; with a `// @ts-check` file
/// open nothing is generated, and it comes back when that file is closed; the types follow a change of the model's fields.
fn test_f9_typed_rows() {
    let rig = rig(true);
    if rig.typescript.is_none() {
        eprintln!("skipping test_f9_typed_rows: set TYPESCRIPT_COMMAND");
        return;
    }
    write_addon(&rig.root);
    fg_start!(rig, odoo, session, events);
    let rows = Doc::open(&mut session, &rig.path("module_orm/static/src/rows.js"));
    let mut r = Report::default();
    r.check("a field asked for: the type of the Python field", || {
        let hover = rows_hover(&mut session, &rows, "first.|email");
        assert!(hover.contains("string | false"), "hover of first.email is {hover:?}");
    });
    r.check("`read`: several fields, a float and a many2one", || {
        let hover = rows_hover(&mut session, &rows, "rows[0].|amount");
        assert!(hover.contains("number"), "hover of rows[0].amount is {hover:?}");
        let hover = rows_hover(&mut session, &rows, "rows[0].|partner_id");
        // TypeScript prints a union in an order of its own: the members are what counts
        assert!(hover.contains("[number, string]") && hover.contains("false") && hover.contains('|'), "hover of rows[0].partner_id is {hover:?}");
    });
    r.check("a field that was not asked for is not on the row", || {
        let hover = rows_hover(&mut session, &rows, "first.|amount");
        assert!(!hover.contains("number"), "hover of first.amount is {hover:?}");
    });
    r.check("a `const` string is a literal type to TypeScript: typed like a literal argument", || {
        let hover = rows_hover(&mut session, &rows, "dyn.|email");
        assert!(hover.contains("string | false"), "hover of dyn.email is {hover:?}");
    });
    r.check("a model that is really dynamic (a parameter, a `let` that changes): no types from us", || {
        let hover = rows_hover(&mut session, &rows, "byParam.|email");
        assert!(!hover.contains("string | false"), "hover of byParam.email is {hover:?}");
        let hover = rows_hover(&mut session, &rows, "byLet.|email");
        assert!(!hover.contains("string | false"), "hover of byLet.email is {hover:?}");
    });
    r.check("the result of `orm.call` stays any", || {
        let hover = rows_hover(&mut session, &rows, "const |result =");
        assert!(hover.contains("any"), "hover of result is {hover:?}");
    });
    r.check("a // @ts-check file is open: nothing is generated; closed: it is back", || {
        let mut checked = Doc::open(&mut session, &rig.path("module_orm/static/src/checked.js"));
        let hover = rows_hover(&mut session, &rows, "first.|email");
        assert!(!hover.contains("string | false"), "hover of first.email with a ts-check file open is {hover:?}");
        checked.close(&mut session);
        let hover = rows_hover(&mut session, &rows, "first.|email");
        assert!(hover.contains("string | false"), "hover of first.email after the ts-check file is closed is {hover:?}");
    });
    r.check("the fields of the model change: the types follow, and follow back", || {
        let mut py = Doc::open(&mut session, &rig.path("module_orm/models/orm_thing.py"));
        let changed = py.original().replace("email = fields.Char()", "email = fields.Integer()");
        assert_ne!(changed, py.original());
        py.set_text(&mut session, &changed);
        let hover = rows_hover(&mut session, &rows, "first.|email");
        assert!(hover.contains("number") && !hover.contains("string | false"), "hover of first.email after the change is {hover:?}");
        py.reset(&mut session);
        let hover = rows_hover(&mut session, &rows, "first.|email");
        assert!(hover.contains("string | false"), "hover of first.email after the change is undone is {hover:?}");
    });
    r.check("no definition or hover leads into a generated document", || {
        let found = definitions_at(&mut session, &rows, rows.at("first.|email"));
        assert!(found.iter().all(|(p, _)| !p.contains("__ols_")), "definitions {found:?}");
    });
    r.finish("typed rows");
}

#[test]
/// F-9 with `ts_check = true`: the rows are not typed (the generated types would add errors to what the user asked to
/// check). Green before the code exists on purpose: it is the other half of `test_f9_typed_rows`.
fn test_f9_typed_rows_are_off_with_ts_check() {
    let rig = rig(true);
    if rig.typescript.is_none() {
        eprintln!("skipping test_f9_typed_rows_are_off_with_ts_check: set TYPESCRIPT_COMMAND");
        return;
    }
    write_addon(&rig.root);
    let _one = crate::test_typescript_bridge::one_at_a_time();
    let (mut odoo, mut config) = rig.server(false, &[]);
    config.set_bool(ConfigKey::TsCheck, true);
    let (mut session, _events) = rig.session(&mut odoo, config);
    let rows = Doc::open(&mut session, &rig.path("module_orm/static/src/rows.js"));
    let hover = rows_hover(&mut session, &rows, "first.|email");
    assert!(!hover.contains("string | false"), "hover of first.email with ts_check is {hover:?}");
}
