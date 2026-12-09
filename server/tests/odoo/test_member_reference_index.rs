//! The index of the references of fields and methods (`SymbolTable::member_index`): a search that reads it finds
//! what a search without it finds, also after the file, the file of the member or what it depends on was edited.
//! After an edit the search with the index runs first: it reads what the searches before left.

use std::fs;

use assert_fs::TempDir;
use lsp_types::{
    DidChangeTextDocumentParams, DidOpenTextDocumentParams, Location, PartialResultParams, Position, TextDocumentContentChangeEvent,
    TextDocumentItem, VersionedTextDocumentIdentifier, WorkDoneProgressParams,
};
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;
use odoo_ls_server::S;

const A: &str = "from odoo import api, fields, models


class MemA(models.Model):
    _name = 'ws.mem.a'
    _description = 'a'

    x_val = fields.Char()
    x_total = fields.Integer(compute='_compute_total')
    b_id = fields.Many2one('ws.mem.b')
    b_val = fields.Char(related='b_id.x_val')

    @api.depends('x_val')
    def _compute_total(self):
        for record in self:
            record.x_total = len(record.x_val or '')

    def run(self):
        found = self.search([('x_val', '=', 'a')])
        names = found.mapped('x_val')
        self.write({'x_val': 'b'})
        other = self.env['ws.mem.b'].search([('x_val', '!=', False)])
        return names, other.x_val, self.b_id.x_val

    def act(self):
        self._compute_total()
        call = self.act
        return call()
";

const B: &str = "from odoo import fields, models


class MemB(models.Model):
    _name = 'ws.mem.b'
    _description = 'b'

    x_val = fields.Char()

    def act(self):
        return self.x_val

    def x_total(self):
        return self.x_total()


class MemA2(models.Model):
    _inherit = 'ws.mem.a'

    def act(self):
        return super().act()

    def total(self):
        return self.x_total
";

/// A file whose only statement spelling the method is one call.
const C: &str = "from odoo import models


class MemC(models.Model):
    _name = 'ws.mem.c'
    _description = 'c'

    def unrelated(self):
        return self.env['ws.mem.a'].search([])

    def once(self):
        return self.env['ws.mem.b'].act()

    def through(self):
        first = self.env['ws.mem.a'].search([], limit=1)
        return first.b_id.x_val, [line.b_id.x_val for line in self.env['ws.mem.a'].search([])]
";

/// A module out of the workspace: nothing validates its files, so nothing makes one a dependent of the files it
/// uses; an edited file of it is unloaded and loaded again, with new symbols.
const OUTSIDE: &str = "from odoo import fields, models


class MemOutside(models.Model):
    _name = 'ws.mem.outside'
    _description = 'outside'

    o_val = fields.Char()

    def own(self):
        return self.o_val
";

const OUTSIDE_LINE: &str = "from odoo import fields, models


class MemOutsideLine(models.Model):
    _name = 'ws.mem.outside.line'
    _description = 'line'

    outside_id = fields.Many2one('ws.mem.outside')
";

/// It reaches the field of `OUTSIDE` through a record of another model, in the body of a method only: what a
/// search alone evaluates.
const OUTSIDE_USE: &str = "from odoo import models


class MemOutsideUse(models.Model):
    _name = 'ws.mem.outside.use'
    _description = 'use'

    def through(self):
        first = self.env['ws.mem.outside.line'].search([], limit=1)
        return first.outside_id.o_val, [line.outside_id.o_val for line in self.env['ws.mem.outside.line'].search([])]
";

const VIEWS: &str = "<odoo>
    <record id=\"ws_mem_a_form\" model=\"ir.ui.view\">
        <field name=\"name\">ws.mem.a.form</field>
        <field name=\"model\">ws.mem.a</field>
        <field name=\"arch\" type=\"xml\">
            <form>
                <field name=\"x_val\"/>
                <button name=\"act\" type=\"object\" string=\"Act\"/>
            </form>
        </field>
    </record>
</odoo>
";

type Places = Vec<(String, u32, u32, u32, u32)>;

/// The position inside the first `needle` of `text`, `offset` characters after its start.
fn at(text: &str, needle: &str, offset: u32) -> Position {
    let index = text.find(needle).unwrap_or_else(|| panic!("no `{needle}`"));
    let line = text[..index].matches('\n').count() as u32;
    let character = (index - text[..index].rfind('\n').map_or(0, |start| start + 1)) as u32;
    Position::new(line, character + offset)
}

fn references(session: &mut SessionInfo, uri: &lsp_types::Uri, position: Position) -> Places {
    let found = Odoo::handle_references(session, lsp_types::ReferenceParams {
        text_document_position: lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: uri.clone() },
            position,
        },
        context: lsp_types::ReferenceContext { include_declaration: true },
        work_done_progress_params: WorkDoneProgressParams::default(),
        partial_result_params: PartialResultParams::default(),
    }).unwrap().unwrap_or_default();
    let mut found: Vec<_> = found.into_iter().map(|Location { uri, range }| {
        (uri.as_str().rsplit('/').next().unwrap().to_string(), range.start.line, range.start.character, range.end.line, range.end.character)
    }).collect();
    found.sort();
    found
}

/// With the index twice, then without it: the first search reads the index as the searches and the edits before
/// left it, the second as the first left it.
fn same_with_index(session: &mut SessionInfo, uri: &lsp_types::Uri, position: Position, what: &str) -> Places {
    session.sync_odoo.reference_index = true;
    let first = references(session, uri, position);
    let second = references(session, uri, position);
    session.sync_odoo.reference_index = false;
    let plain = references(session, uri, position);
    session.sync_odoo.reference_index = true;
    assert_eq!(first, plain, "{what}: the first search with the index");
    assert_eq!(second, plain, "{what}: the index is read");
    plain
}

fn in_file(found: &Places, file: &str) -> usize {
    found.iter().filter(|place| place.0 == file).count()
}

#[test]
fn test_member_reference_index_follows_edits() {
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap();
    let module = ws.join("ws_m");
    fs::create_dir_all(&module).unwrap();
    for (file, content) in [
        ("__manifest__.py", "{'name': 'ws_m', 'depends': ['base', 'ws_o'], 'data': ['views.xml']}\n"),
        ("__init__.py", "from . import a\nfrom . import b\nfrom . import c\n"),
        ("a.py", A), ("b.py", B), ("c.py", C), ("views.xml", VIEWS),
    ] {
        fs::write(module.join(file), content).unwrap();
    }
    let other_temp = TempDir::new().unwrap();
    let other = fs::canonicalize(other_temp.path()).unwrap();
    let outside = other.join("ws_o");
    fs::create_dir_all(&outside).unwrap();
    for (file, content) in [
        ("__manifest__.py", "{'name': 'ws_o', 'depends': ['base']}\n"),
        ("__init__.py", "from . import outside\nfrom . import outside_line\nfrom . import outside_use\n"),
        ("outside.py", OUTSIDE), ("outside_line.py", OUTSIDE_LINE), ("outside_use.py", OUTSIDE_USE),
    ] {
        fs::write(outside.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize(), other.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let a = FileMgr::pathname2uri(&module.join("a.py").sanitize());
    let b = FileMgr::pathname2uri(&module.join("b.py").sanitize());
    for (uri, text) in [(&a, A), (&b, B)] {
        Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: S!(text) },
        });
    }
    let mut version = 1;
    let mut change = |session: &mut SessionInfo, uri: &lsp_types::Uri, text: &str| {
        version += 1;
        Odoo::handle_did_change(session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: uri.clone(), version },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: S!(text) }],
        });
    };
    let a_x_val = at(A, "x_val = fields", 1);
    let b_x_val = at(B, "x_val = fields", 1);
    let a_x_total = at(A, "x_total = fields", 1);
    let b_x_total = at(B, "def x_total", 5);
    let a_act = at(A, "def act", 5);
    let b_act = at(B, "def act", 5);
    let a_compute = at(A, "def _compute_total", 5);

    // a field: read, written, in `@api.depends`, a domain, `mapped`, the values of `write`, a view
    let of_a = same_with_index(&mut session, &a, a_x_val, "the field of a");
    assert!(!session.sync_odoo.symbol_table.member_index.is_empty(), "the search made an index");
    for needle in ["@api.depends('x_val')", "len(record.x_val", "[('x_val', '=', 'a')]", "mapped('x_val')", "{'x_val': 'b'}"] {
        let line = at(A, needle, 0).line;
        assert!(of_a.iter().any(|place| place.0 == "a.py" && place.1 == line), "`{needle}`: {of_a:?}");
    }
    assert_eq!(in_file(&of_a, "views.xml"), 1, "{of_a:?}");
    assert_eq!(in_file(&of_a, "b.py"), 0, "{of_a:?}");
    // the field of this name of another model reads the index the first search made: its own places only
    let of_b = same_with_index(&mut session, &b, b_x_val, "the field of b");
    for needle in ["related='b_id.x_val'", "[('x_val', '!=', False)]", "return names, other.x_val"] {
        let line = at(A, needle, 0).line;
        assert!(of_b.iter().any(|place| place.0 == "a.py" && place.1 == line), "`{needle}`: {of_b:?}");
        assert!(needle.starts_with("return") || !of_a.iter().any(|place| place.0 == "a.py" && place.1 == line), "`{needle}`: {of_a:?}");
    }
    assert_eq!(in_file(&of_b, "views.xml"), 0, "{of_b:?}");
    assert_eq!(in_file(&of_b, "b.py"), 2, "{of_b:?}");
    // reached through a record of another model, in a file that names neither the model nor its file
    assert_eq!(in_file(&of_b, "c.py"), 2, "{of_b:?}");

    // methods: calls, `super()`, `compute='...'`, a button, a file that calls it once
    let act_a = same_with_index(&mut session, &a, a_act, "the method of a");
    assert_eq!(in_file(&act_a, "views.xml"), 1, "{act_a:?}");
    assert_eq!(in_file(&act_a, "b.py"), 1, "`super().act()`: {act_a:?}");
    assert_eq!(in_file(&act_a, "c.py"), 0, "{act_a:?}");
    let act_b = same_with_index(&mut session, &b, b_act, "the method of b");
    assert_eq!(in_file(&act_b, "c.py"), 1, "{act_b:?}");
    let compute = same_with_index(&mut session, &a, a_compute, "the compute method");
    assert_eq!(in_file(&compute, "a.py"), 3, "{compute:?}");

    // a field and a method of one name, in both orders: the index of the field passes over statements
    let field_total = same_with_index(&mut session, &a, a_x_total, "the field named as a method");
    let method_total = same_with_index(&mut session, &b, b_x_total, "the method named as a field");
    assert_ne!(field_total, method_total);
    assert_eq!(same_with_index(&mut session, &a, a_x_total, "the field, after the method"), field_total);

    // the file of the references edited: a use more
    let more = A.replace("        return names, other.x_val, self.b_id.x_val\n", "        extra = self.x_val\n        return names, other.x_val, self.b_id.x_val, extra\n");
    assert_ne!(more, A);
    change(&mut session, &a, &more);
    let a_x_val_more = at(&more, "x_val = fields", 1);
    let of_a_more = same_with_index(&mut session, &a, a_x_val_more, "a use added");
    assert_eq!(of_a_more.len(), of_a.len() + 1, "{of_a_more:?}");
    let of_b_more = same_with_index(&mut session, &b, b_x_val, "a use added, the field of b");
    assert_eq!(of_b_more.len(), of_b.len(), "{of_b_more:?}");
    change(&mut session, &a, A);
    assert_eq!(same_with_index(&mut session, &a, a_x_val, "the use removed"), of_a);

    // the file of the member edited, the member left as it is: the file gets new symbols, the places of the files
    // that reach it through another record are found all the same
    let unrelated = B.replace("    def act(self):\n        return self.x_val\n", "    def added(self):\n        return 1\n\n    def act(self):\n        return self.x_val\n");
    assert_ne!(unrelated, B);
    change(&mut session, &b, &unrelated);
    let of_b_unrelated = same_with_index(&mut session, &b, b_x_val, "a method added to the file of the member");
    assert_eq!(in_file(&of_b_unrelated, "c.py"), 2, "{of_b_unrelated:?}");
    assert_eq!(in_file(&of_b_unrelated, "a.py"), in_file(&of_b, "a.py"), "{of_b_unrelated:?}");
    assert_eq!(of_b_unrelated.len(), of_b.len(), "{of_b_unrelated:?}");
    change(&mut session, &b, B);
    assert_eq!(same_with_index(&mut session, &b, b_x_val, "the method removed"), of_b);

    // the same in a module out of the workspace, whose files are no dependents of each other
    let o = FileMgr::pathname2uri(&outside.join("outside.py").sanitize());
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: o.clone(), language_id: S!("python"), version: 1, text: S!(OUTSIDE) },
    });
    let o_val = at(OUTSIDE, "o_val = fields", 1);
    let of_o = same_with_index(&mut session, &o, o_val, "the field of the module out of the workspace");
    assert_eq!(in_file(&of_o, "outside_use.py"), 2, "{of_o:?}");
    let o_edited = OUTSIDE.replace("    def own(self):\n", "    def added(self):\n        return 1\n\n    def own(self):\n");
    assert_ne!(o_edited, OUTSIDE);
    change(&mut session, &o, &o_edited);
    let of_o_edited = same_with_index(&mut session, &o, o_val, "a method added to the file out of the workspace");
    assert_eq!(in_file(&of_o_edited, "outside_use.py"), 2, "{of_o_edited:?}");
    assert_eq!(of_o_edited.len(), of_o.len(), "{of_o_edited:?}");

    // the field of b is gone, `other.x_val` and `b_id.x_val` name nothing
    let resets = session.sync_odoo.symbol_table.reference_index_resets;
    let renamed = B.replace("    x_val = fields.Char()\n", "    x_other = fields.Char()\n").replace("return self.x_val", "return self.x_other");
    change(&mut session, &b, &renamed);
    assert!(session.sync_odoo.symbol_table.reference_index_resets > resets, "the edit dropped the index of the file");
    let of_a_alone = same_with_index(&mut session, &a, a_x_val, "the field of b renamed");
    assert_eq!(in_file(&of_a_alone, "b.py"), 0, "{of_a_alone:?}");
    let other = same_with_index(&mut session, &b, at(&renamed, "x_other = fields", 1), "the renamed field");
    assert_eq!(in_file(&other, "b.py"), 2, "{other:?}");
    // and declared again, lines moved: the places of before are found again
    let moved = B.replace("    x_val = fields.Char()\n", "    x_first = fields.Char()\n    x_val = fields.Char()\n");
    change(&mut session, &b, &moved);
    let of_b_moved = same_with_index(&mut session, &b, at(&moved, "x_val = fields", 1), "the field of b declared again");
    assert_eq!(in_file(&of_b_moved, "a.py"), in_file(&of_b, "a.py"), "{of_b_moved:?}");
    assert_eq!(same_with_index(&mut session, &a, a_x_val, "the field of a, b declared again"), of_a);

    // a field of the name on one more model, in the file of b: the other searches keep their places
    let third = format!("{B}\n\nclass MemD(models.Model):\n    _name = 'ws.mem.d'\n    _description = 'd'\n\n    x_val = fields.Char()\n\n    def use(self):\n        return self.x_val, self.env['ws.mem.a'].x_val\n");
    change(&mut session, &b, &third);
    let of_d = same_with_index(&mut session, &b, at(&third, "x_val = fields.Char()\n\n    def use", 1), "the field of a third model");
    assert_eq!(in_file(&of_d, "b.py"), 2, "{of_d:?}");
    assert_eq!(in_file(&of_d, "a.py"), 0, "{of_d:?}");
    let of_a_third = same_with_index(&mut session, &a, a_x_val, "the field of a, a third model");
    assert_eq!(of_a_third.len(), of_a.len() + 1, "{of_a_third:?}");

    // and back
    change(&mut session, &b, B);
    assert_eq!(same_with_index(&mut session, &a, a_x_val, "the file restored, a"), of_a);
    assert_eq!(same_with_index(&mut session, &b, b_x_val, "the file restored, b"), of_b);
    assert_eq!(same_with_index(&mut session, &a, a_act, "the file restored, the method of a"), act_a);
    assert_eq!(same_with_index(&mut session, &b, b_act, "the file restored, the method of b"), act_b);
}
