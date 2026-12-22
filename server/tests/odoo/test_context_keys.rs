//! The keys `default_<field>` of contexts name a field of the model that receives the context: definition, hover,
//! references, highlights and rename in `context_cases.py` and `context_cases.xml` of `module_xml_lsp`.

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::{
    DidChangeTextDocumentParams, DidOpenTextDocumentParams, HoverContents, Position, Range, TextDocumentContentChangeEvent,
    TextDocumentItem, VersionedTextDocumentIdentifier,
};
use odoo_ls_server::S;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::features::hover::HoverFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::test_xml_lsp::{assert_not_renamed, definition_targets, module_file, references, renamed_files, spots};
use crate::test_xml_lsp_references::{highlights, utf16_position};

const PYTHON: &str = "models/context_cases.py";
const VIEWS: &str = "views/context_cases.xml";
const ACTION: &str = "views/context_cases_action.xml";
const KEY: &str = "default_ctx_amount";

/// The numbers after the keys that name the field of the order: each key of a file has its own. Those from 100 on name
/// no field that is known.
const PYTHON_KEYS: [u32; 33] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38,
];
const VIEW_KEYS: [u32; 14] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 13, 14, 15];
const ACTION_KEYS: [u32; 1] = [11];
/// The keys of the line.
const PYTHON_LINE_KEYS: [u32; 1] = [50];
const VIEW_LINE_KEYS: [u32; 5] = [21, 23, 24, 26, 27];

fn read(relative: &str) -> (String, String) {
    let path = module_file(relative);
    let content = fs::read_to_string(&path).unwrap();
    (path, content)
}

/// The first number after the text at `at`, on its line.
fn number_after(content: &str, at: usize) -> Option<u32> {
    let rest = content[at..].lines().next()?;
    let digits = &rest[rest.find(|c: char| c.is_ascii_digit())?..];
    digits[..digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len())].parse().ok()
}

/// The position of the key before `number`, `delta` characters after its start.
fn key_position(content: &str, number: u32, delta: u32) -> Position {
    let nth = content.match_indices(KEY)
        .position(|(at, _)| number_after(content, at + KEY.len()) == Some(number) && !content[..at].ends_with("search_"))
        .unwrap_or_else(|| panic!("no key {number}"));
    utf16_position(content, KEY, nth, delta)
}

/// Every number from 100 on after a key: the keys that name no field that is known.
fn unknown_keys(content: &str) -> Vec<u32> {
    let numbers: Vec<u32> = content.match_indices(KEY)
        .filter(|(at, _)| !content[..*at].ends_with("search_"))
        .filter_map(|(at, _)| number_after(content, at + KEY.len()))
        // the value of a field named as the key, and the argument of a method
        .filter(|number| *number >= 100 && !matches!(number, 106 | 400))
        .collect();
    assert!(!numbers.is_empty());
    numbers
}

/// Each form leads to the field of its model, from `default_` too; a model that is not known, to nothing.
pub fn test_definition_of_context_keys(mut session: SessionInfo) {
    let (python, python_content) = read(PYTHON);
    let (views, views_content) = read(VIEWS);
    let (action, action_content) = read(ACTION);
    let target = |needle: &str, nth: usize| vec![("context_cases.py".to_string(), utf16_position(&python_content, needle, nth, 0).line)];
    let of_order = target("    ctx_amount = fields", 0);
    let of_line = target("    ctx_amount = fields", 1);
    let of_key_name = target("    default_ctx_amount = fields", 0);
    let nothing = vec![];
    let end = KEY.len() as u32;
    // the file, the position, what is there, the targets
    type Case<'a> = (&'a str, Position, String, Vec<(String, u32)>);
    let mut failures = vec![];
    let mut cases: Vec<Case> = vec![];
    for (path, content, numbers, expected) in [
        (&python, &python_content, &PYTHON_KEYS[..], &of_order),
        (&python, &python_content, &PYTHON_LINE_KEYS[..], &of_line),
        (&views, &views_content, &VIEW_KEYS[..], &of_order),
        (&views, &views_content, &VIEW_LINE_KEYS[..], &of_line),
        (&action, &action_content, &ACTION_KEYS[..], &of_order),
    ] {
        for &number in numbers {
            for delta in [0, 10, end] {
                cases.push((path, key_position(content, number, delta), format!("{number} + {delta}"), expected.clone()));
            }
        }
    }
    // the other fields: of a mixin, of `_inherits`, of the model of the key and not of the value
    for (path, content) in [(&python, &python_content), (&views, &views_content)] {
        for number in unknown_keys(content) {
            for delta in [0, 10] {
                cases.push((path, key_position(content, number, delta), format!("{number} + {delta}"), nothing.clone()));
            }
            // the end of a keyword argument is on the call, so that of a key may lead to its class, but to no field
            let targets = definition_targets(&mut session, path, key_position(content, number, end));
            if [&of_order, &of_line, &of_key_name].iter().any(|field| targets.contains(&field[0])) {
                failures.push(format!("{path} {number}, its end: {targets:?}"));
            }
        }
        for (needle, expected) in [
            ("default_ctx_mixed", target("    ctx_mixed = fields", 0)),
            ("default_ctx_code", target("    ctx_code = fields", 0)),
            ("default_res_model", target("    res_model = fields", 0)),
            ("default_ctx_only_line", nothing.clone()),
            // a filter, not a field
            ("search_default_ctx_amount", nothing.clone()),
            // not written as one word
            ("'default_' 'ctx_amount'", nothing.clone()),
        ] {
            cases.push((path, utf16_position(content, needle, 0, 16), needle.to_string(), expected));
        }
    }
    let value = utf16_position(&python_content, "'default_res_model': 'xml_lsp.ctx.line'", 0, 24);
    cases.push((&python, value, "the value of default_res_model".to_string(), target("class XmlLspCtxLine", 0)));
    // the field named as the key, out of a context and in a key of its own
    cases.push((&python, key_position(&python_content, 400, 12), "a value of create".to_string(), of_key_name.clone()));
    cases.push((&python, key_position(&python_content, 60, 12), "default_default_".to_string(), of_key_name.clone()));
    for (path, position, what, expected) in cases {
        let targets = definition_targets(&mut session, path, position);
        if targets != expected {
            failures.push(format!("{path} {what}: {targets:?}, expected {expected:?}"));
        }
    }
    assert!(failures.is_empty(), "definition failures:\n{}", failures.join("\n"));
}

/// The places of a field: its declaration, then the part after `default_` of its keys.
type Places<'a> = Vec<(&'a str, Position)>;

fn places<'a>(contents: &[(&'a str, &str)], declaration: (&str, usize), keys: [&[u32]; 3]) -> Places<'a> {
    let mut places = vec![(contents[0].0, utf16_position(contents[0].1, declaration.0, declaration.1, 4))];
    for ((path, content), numbers) in contents.iter().zip(keys) {
        places.extend(numbers.iter().map(|&number| (*path, key_position(content, number, 8))));
    }
    places
}

fn spots_of(places: &Places) -> Vec<(String, u32, u32)> {
    let mut spots: Vec<_> = places.iter()
        .map(|(path, position)| (path.rsplit('/').next().unwrap().to_string(), position.line, position.character))
        .collect();
    spots.sort();
    spots
}

/// The references of the field hold the part of the keys after `default_`, with the index of the file and without.
pub fn test_references_of_context_keys(mut session: SessionInfo) {
    let (python, python_content) = read(PYTHON);
    let (views, views_content) = read(VIEWS);
    let (action, action_content) = read(ACTION);
    let contents = [(python.as_str(), python_content.as_str()), (&views, &views_content), (&action, &action_content)];
    let of_order = places(&contents, ("    ctx_amount = fields", 0), [&PYTHON_KEYS, &VIEW_KEYS, &ACTION_KEYS]);
    let of_line = places(&contents, ("    ctx_amount = fields", 1), [&PYTHON_LINE_KEYS, &VIEW_LINE_KEYS, &[]]);
    let mut of_key_name = places(&contents, ("    default_ctx_amount = fields", 0), [&[], &[], &[]]);
    // the value of `create`, the key `default_default_ctx_amount`
    of_key_name.extend([400, 60].map(|number| (python.as_str(), key_position(&python_content, number, 0))));
    for (places, from) in [
        (&of_order, vec![of_order[0], (&python, key_position(&python_content, 1, 10)), (&python, key_position(&python_content, 22, 0)), (&views, key_position(&views_content, 7, 10))]),
        (&of_line, vec![of_line[0], (&python, key_position(&python_content, 50, 10)), (&views, key_position(&views_content, 21, 10))]),
        (&of_key_name, vec![of_key_name[0], (&python, key_position(&python_content, 60, 10))]),
    ] {
        let expected = spots_of(places);
        for (path, position) in from {
            for index in [true, true, false] {
                session.sync_odoo.reference_index = index;
                assert_eq!(spots(&references(&mut session, path, position)), expected, "{path} {position:?}, index {index}");
            }
            session.sync_odoo.reference_index = true;
        }
    }
    for (path, content) in [(&python, &python_content), (&views, &views_content)] {
        let expected: Vec<(u32, u32)> = spots_of(&of_order.iter().filter(|(of, _)| of == path).copied().collect())
            .iter().map(|(_, line, character)| (*line, *character)).collect();
        assert_eq!(highlights(&mut session, path, key_position(content, 1, 10)), expected);
    }
}

/// The lines of the files that differ after the rename at `position`: `file:line: text`.
#[track_caller]
fn renamed_at(session: &mut SessionInfo, path: &str, position: Position, new_name: &str) -> Vec<String> {
    renamed_files(session, path, position, new_name).iter()
        .flat_map(|(path, (old, new))| {
            assert_eq!(old.split('\n').count(), new.split('\n').count());
            old.split('\n').zip(new.split('\n')).enumerate()
                .filter(|(_, (old, new))| old != new)
                .map(|(line, (_, new))| format!("{}:{}: {new}", path.rsplit('/').next().unwrap(), line + 1))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The lines of `places`, with `old` replaced by `new` there: what the rename gives.
fn replaced(places: &Places, old: &str, new: &str) -> Vec<String> {
    let mut places = places.clone();
    places.sort_by_key(|(path, position)| (*path, position.line, std::cmp::Reverse(position.character)));
    let mut lines: Vec<String> = vec![];
    for of_line in places.chunk_by(|a, b| a.0 == b.0 && a.1.line == b.1.line) {
        let (path, Position { line, .. }) = of_line[0];
        let content = fs::read_to_string(path).unwrap();
        let mut units: Vec<u16> = content.split('\n').nth(line as usize).unwrap().encode_utf16().collect();
        for (_, position) in of_line {
            let start = position.character as usize;
            let removed: Vec<u16> = units.splice(start..start + old.len(), new.encode_utf16()).collect();
            assert_eq!(String::from_utf16(&removed).unwrap(), old, "{path} {position:?}");
        }
        lines.push(format!("{}:{}: {}", path.rsplit('/').next().unwrap(), line + 1, String::from_utf16(&units).unwrap()));
    }
    lines
}

/// The rename of a field, from its declaration or a key, changes the part after `default_` alone: all the lines that it
/// changes are compared.
pub fn test_rename_of_context_keys(mut session: SessionInfo) {
    let (python, python_content) = read(PYTHON);
    let (views, views_content) = read(VIEWS);
    let (action, action_content) = read(ACTION);
    let contents = [(python.as_str(), python_content.as_str()), (&views, &views_content), (&action, &action_content)];
    let end = KEY.len() as u32;
    let of_order = places(&contents, ("    ctx_amount = fields", 0), [&PYTHON_KEYS, &VIEW_KEYS, &ACTION_KEYS]);
    let expected = replaced(&of_order, "ctx_amount", "total");
    for line in [
        "        order.with_context({**ctx, 'default_total': 4}).create({'default_ctx_amount': 400})",
        "        order.with_context({'default_total.color': 10}).name_create('x')",
        "        order.with_context(lang='їжак €𝄞', default_total=18).create({})",
        "                <button name=\"%(ctx_order_action)d\" type=\"action\" context=\"{&apos;default_total&apos;: 13}\"/>",
        "                <button name=\"%(ctx_order_action)d\" type=\"action\" context=\"{'lang': 'їжак €𝄞', 'default_total': 14}\"/>",
        "                    'default_total': 15,",
    ] {
        assert_eq!(expected.iter().filter(|renamed| renamed.ends_with(&format!(": {line}"))).count(), 1, "{line} in {expected:#?}");
    }
    for (path, position) in [
        of_order[0],
        (&python, key_position(&python_content, 1, 10)),
        (&python, key_position(&python_content, 1, 0)),
        (&python, key_position(&python_content, 2, end)),
        (&python, key_position(&python_content, 10, 12)),
        (&python, key_position(&python_content, 18, 12)),
        (&python, key_position(&python_content, 24, 12)),
        (&views, key_position(&views_content, 7, 3)),
        (&views, key_position(&views_content, 5, end)),
        (&views, key_position(&views_content, 14, 12)),
        (&views, key_position(&views_content, 15, 12)),
    ] {
        assert_eq!(renamed_at(&mut session, path, position, "total"), expected, "rename from {path} {position:?}");
    }
    let of_line = places(&contents, ("    ctx_amount = fields", 1), [&PYTHON_LINE_KEYS, &VIEW_LINE_KEYS, &[]]);
    for (path, position) in [of_line[0], (&python, key_position(&python_content, 50, 10)), (&views, key_position(&views_content, 26, 10))] {
        assert_eq!(renamed_at(&mut session, path, position, "total"), replaced(&of_line, "ctx_amount", "total"), "rename of the line from {path} {position:?}");
    }
    // the field of `_inherits`, that of the key `default_res_model` whose value is a model
    for (name, declaration) in [("ctx_code", "    ctx_code = fields"), ("res_model", "    res_model = fields")] {
        let key = format!("default_{name}");
        let places = vec![
            (python.as_str(), utf16_position(&python_content, declaration, 0, 4)),
            (python.as_str(), utf16_position(&python_content, &key, 0, 8)),
            (views.as_str(), utf16_position(&views_content, &key, 0, 8)),
        ];
        for (path, position) in places.clone() {
            assert_eq!(renamed_at(&mut session, path, position, "other"), replaced(&places, name, "other"), "rename of {name} from {path} {position:?}");
        }
    }
    // the field that has the name of the key
    let mut of_key_name = places(&contents, ("    default_ctx_amount = fields", 0), [&[], &[], &[]]);
    of_key_name.extend([400, 60].map(|number| (python.as_str(), key_position(&python_content, number, 0))));
    for (path, position) in of_key_name.clone() {
        assert_eq!(renamed_at(&mut session, path, position, "other"), replaced(&of_key_name, KEY, "other"), "rename from {position:?}");
    }
    // the parameter of a plain method
    let parameter = vec![
        (python.as_str(), key_position(&python_content, 106, 0)),
        (python.as_str(), utf16_position(&python_content, "def plain(self, default_ctx_amount", 0, 16)),
        (python.as_str(), utf16_position(&python_content, "return default_ctx_amount", 0, 7)),
    ];
    assert_eq!(renamed_at(&mut session, &python, key_position(&python_content, 106, 2), "other"), replaced(&parameter, KEY, "other"));
    for (path, content) in [(&python, &python_content), (&views, &views_content)] {
        for number in unknown_keys(content) {
            assert_not_renamed(&mut session, path, key_position(content, number, 10), &format!("the key {number}"));
        }
        assert_not_renamed(&mut session, path, utf16_position(content, "'default_' 'ctx_amount'", 0, 14), "a key in two strings");
    }
}

pub fn test_hover_of_context_keys(mut session: SessionInfo) {
    for (file, known, unknown, hover_at) in [
        (PYTHON, &[1, 2, 18, 20][..], &[102, 110][..], HoverFeature::hover_python as fn(&mut SessionInfo, _, _, _, _) -> _),
        (VIEWS, &[1, 7, 14], &[122, 125], HoverFeature::hover_xml),
    ] {
        let (path, content) = read(file);
        let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).expect("file symbol");
        let file_info = session.file_mgr().get_file_info(&path).expect("file info");
        let mut hover = |number: u32| -> Option<(String, Option<Range>)> {
            let position = key_position(&content, number, 10);
            let hover: Option<lsp_types::Hover> = hover_at(&mut session, file_symbol, file_info, position.line, position.character);
            hover.map(|hover| match hover.contents {
                HoverContents::Markup(markup) => (markup.value, hover.range),
                other => panic!("{other:?}"),
            })
        };
        for &number in known {
            let (value, range) = hover(number).unwrap_or_else(|| panic!("no hover of the key {number} of {file}"));
            assert!(value.contains("(variable) ctx_amount: "), "hover of the key {number} of {file}: {value}");
            assert_eq!(range, Some(Range::new(key_position(&content, number, 8), key_position(&content, number, KEY.len() as u32))), "{file} {number}");
        }
        for &number in unknown {
            let value = hover(number).map(|(value, _)| value).unwrap_or_default();
            assert!(!value.contains("ctx_amount: "), "hover of the key {number} of {file}: {value}");
        }
    }
}

const EDITED_MODELS: &str = "from odoo import fields, models


class A(models.Model):
    _name = 'ws.ctx.a'
    _description = 'a'

    x_val = fields.Integer()


class B(models.Model):
    _name = 'ws.ctx.b'
    _description = 'b'

    x_val = fields.Integer()
";

const EDITED_USES: &str = "from odoo import fields, models


class Uses(models.Model):
    _name = 'ws.ctx.uses'
    _description = 'uses'

    order_id = fields.Many2one('ws.ctx.a')

    def run(self):
        self.order_id.with_context(
            lang='en_US',
            default_x_val=1,
        ).create({})
";

const EDITED_VIEWS: &str = "<odoo>
    <record id=\"ws_ctx_form\" model=\"ir.ui.view\">
        <field name=\"name\">ws.ctx.form</field>
        <field name=\"model\">ws.ctx.uses</field>
        <field name=\"arch\" type=\"xml\">
            <form>
                <field name=\"order_id\" context=\"{
                    'lang': 'en_US',
                    'default_x_val': 1}\"/>
            </form>
        </field>
    </record>
</odoo>
";

/// The keys in files with CRLF line ends, then after an edit that changes the comodel of the field they are read through.
#[test]
fn test_context_keys_of_edited_files() {
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap();
    let module = ws.join("ws_ctx");
    fs::create_dir_all(&module).unwrap();
    for (file, content) in [
        ("__manifest__.py", "{'name': 'ws_ctx', 'depends': ['base'], 'data': ['views.xml']}\n"),
        ("__init__.py", "from . import models\nfrom . import uses\n"),
        ("models.py", EDITED_MODELS), ("uses.py", EDITED_USES), ("views.xml", EDITED_VIEWS),
    ] {
        fs::write(module.join(file), content.replace('\n', "\r\n")).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let [models, uses, views] = ["models.py", "uses.py", "views.xml"].map(|file| module.join(file).sanitize());
    let of_a = utf16_position(EDITED_MODELS, "x_val = fields", 0, 0);
    let of_b = utf16_position(EDITED_MODELS, "x_val = fields", 1, 0);
    let in_uses = utf16_position(EDITED_USES, "default_x_val", 0, 8);
    let in_views = utf16_position(EDITED_VIEWS, "default_x_val", 0, 8);
    let places = vec![(models.as_str(), of_a), (&uses, in_uses), (&views, in_views)];
    for (path, position) in places.clone() {
        assert_eq!(renamed_at(&mut session, path, position, "total"), replaced(&places, "x_val", "total"), "rename from {path}");
    }

    let uri = FileMgr::pathname2uri(&uses);
    let text = EDITED_USES.replace('\n', "\r\n");
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: text.clone() },
    });
    let keys = vec![(uses.as_str(), in_uses), (views.as_str(), in_views)];
    let check = |session: &mut SessionInfo, of_a_keys: &Places, of_b_keys: &Places, what: &str| {
        for (declaration, keys) in [(of_a, of_a_keys), (of_b, of_b_keys)] {
            let expected = spots_of(&[vec![(models.as_str(), declaration)], keys.clone()].concat());
            // the first search with the index reads what the searches before the edit left
            for index in [true, true, false] {
                session.sync_odoo.reference_index = index;
                assert_eq!(spots(&references(session, &models, declaration)), expected, "{what}, index {index}");
            }
            session.sync_odoo.reference_index = true;
        }
    };
    check(&mut session, &keys, &vec![], "before the edit");
    for (version, text, of_a_keys, of_b_keys) in [
        (2, text.replace("Many2one('ws.ctx.a')", "Many2one('ws.ctx.b')"), vec![], keys.clone()),
        (3, text.clone(), keys.clone(), vec![]),
    ] {
        Odoo::handle_did_change(&mut session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: uri.clone(), version },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text }],
        });
        check(&mut session, &of_a_keys, &of_b_keys, &format!("version {version}"));
    }
}
