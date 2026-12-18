//! Package E of the JS work, steps 7 to 10 (docs/work/js-impl/DESIGN-E.md sections 5 to 7): signature help and
//! implementation in JS and templates, the rename of a file, the rename of a symbol and the insertion of a missing
//! component. One test function per step, one server with TypeScript each (`TYPESCRIPT_COMMAND`, otherwise the test skips):
//!
//! * `test_rename_signature_help_and_implementation`: step 7 (the fixture of `test_js_patches.rs`, and a small Python
//!   module to show that Python keeps its answers);
//! * `test_rename_file`: step 8 (`workspace/willRenameFiles`);
//! * `test_rename_symbol`: step 9 (`textDocument/prepareRename` and `textDocument/rename`: every success with the whole
//!   files compared, one case for each refusal of section 5, and the references of the new name);
//! * `test_rename_missing_component`: step 10 (the completion item, the command `odooLs.addComponent`, and the edit that
//!   the server sends with `workspace/applyEdit`).
//!
//! The requests that have no function of their own to call (`workspace/willRenameFiles`, `workspace/executeCommand`,
//! and the others, so that the signature of a handler may change) go through `features::lsp_requests::dispatch`, the one
//! door of the main thread: the cases fail with "no handler" until the server answers them there. The edits that a
//! client would apply are applied here to the texts, with UTF-16 positions, and the whole files are compared.
//!
//! Every addon is written into a temporary root. Nothing is written into an Odoo tree.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

use assert_fs::TempDir;
use lsp_server::{Message, RequestId, Response, ResponseError};
use lsp_types::{
    ApplyWorkspaceEditParams, CompletionItem, DocumentChanges, ExecuteCommandParams, FileRename, GotoDefinitionResponse, OneOf,
    Position, RenameFilesParams, RenameParams, SignatureHelp, SignatureHelpParams, TextDocumentIdentifier, TextDocumentPositionParams,
    TextEdit, WorkspaceClientCapabilities, WorkspaceEdit, WorkspaceFileOperationsClientCapabilities,
};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::features::lsp_requests::dispatch;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;
use serde_json::{json, Value};

use crate::common;
use crate::js_owl_helpers::edit::*;
use crate::registry_support::{odoo_major, refs, Rig};
use crate::test_js_patches::{defs_at_line, no_generated, PARENT_JS};

// ————————————————————————————————————————————— what every case shares —————————————————————————————————————————

/// The answer of the main thread to a request: the result (`null` for none) and the error
fn lsp(session: &mut SessionInfo, method: &str, params: impl serde::Serialize) -> (Value, Option<ResponseError>) {
    let value = serde_json::to_value(params).unwrap();
    match dispatch(session, method, value) {
        Some((result, error)) => (result.unwrap_or(Value::Null), error),
        None => panic!("the server has no handler for {method:?} in features::lsp_requests::dispatch"),
    }
}

fn position_params(doc: &Doc, position: Position) -> TextDocumentPositionParams {
    TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(&doc.path) }, position }
}

/// The byte offset of a position (UTF-16 columns) of `text`
fn offset_of(text: &str, position: Position) -> usize {
    let mut offset = 0;
    for (index, line) in text.split_inclusive('\n').enumerate() {
        if index as u32 == position.line {
            let mut units = 0;
            for (byte, c) in line.char_indices() {
                if units >= position.character {
                    return offset + byte;
                }
                units += c.len_utf16() as u32;
            }
            return offset + line.len();
        }
        offset += line.len();
    }
    text.len()
}

/// The text after the edits of a client (none overlaps another)
fn apply_edits(text: &str, edits: &[TextEdit]) -> String {
    let mut ordered: Vec<(usize, usize, &str)> = edits.iter()
        .map(|e| (offset_of(text, e.range.start), offset_of(text, e.range.end), e.new_text.as_str()))
        .collect();
    ordered.sort_by_key(|(start, end, _)| (*start, *end));
    let mut out = text.to_string();
    for (start, end, new) in ordered.into_iter().rev() {
        out.replace_range(start..end, new);
    }
    out
}

/// `path -> edits` of a workspace edit, in `changes` or in `documentChanges`
fn changes_of(edit: &WorkspaceEdit) -> BTreeMap<String, Vec<TextEdit>> {
    let mut out: BTreeMap<String, Vec<TextEdit>> = BTreeMap::new();
    for (uri, edits) in edit.changes.clone().unwrap_or_default() {
        out.entry(FileMgr::uri2pathname(uri.as_str())).or_default().extend(edits);
    }
    if let Some(DocumentChanges::Edits(documents)) = edit.document_changes.clone() {
        for document in documents {
            let path = FileMgr::uri2pathname(document.text_document.uri.as_str());
            for e in document.edits {
                out.entry(path.clone()).or_default().push(match e {
                    OneOf::Left(edit) => edit,
                    OneOf::Right(annotated) => annotated.text_edit,
                });
            }
        }
    }
    out.retain(|_, edits| !edits.is_empty());
    out
}

fn edit_of(value: &Value) -> BTreeMap<String, Vec<TextEdit>> {
    if value.is_null() {
        return BTreeMap::new();
    }
    let edit: WorkspaceEdit = serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("not a workspace edit: {e}: {value}"));
    changes_of(&edit)
}

/// `(relative path, text)` of the files of a fixture, and what each must be after the edit: `(relative path, [(from, to)])`
type Files = Vec<(String, String)>;

fn first_difference(got: &str, want: &str) -> String {
    for (index, (g, w)) in got.lines().zip(want.lines()).enumerate() {
        if g != w {
            return format!("line {index}: got {g:?}, expected {w:?}");
        }
    }
    format!("lengths differ: got {} lines, expected {}", got.lines().count(), want.lines().count())
}

/// The whole files after `edit` are the expected ones (the original with the `(from, to)` replacements; every `from`
/// must be in the file, so that the expectation cannot rot); an edit in a file that is no file of the fixture fails
#[track_caller]
fn assert_files_after(root: &Path, files: &Files, edit: &BTreeMap<String, Vec<TextEdit>>, expected: &[(&str, &[(&str, &str)])]) {
    let abs = |relative: &str| root.join(relative).sanitize();
    let known: Vec<String> = files.iter().map(|(relative, _)| abs(relative)).collect();
    let stray: Vec<&String> = edit.keys().filter(|p| !known.contains(p)).collect();
    assert!(stray.is_empty(), "edits in files that are no part of the project: {stray:?}");
    let leaked: Vec<String> = edit.keys().cloned().collect();
    no_generated(&leaked, &leaked);
    let mut wrong: Vec<String> = vec![];
    for (relative, original) in files {
        let want = match expected.iter().find(|(r, _)| r == relative) {
            Some((_, replacements)) => {
                let mut text = original.clone();
                for (from, to) in *replacements {
                    assert!(text.contains(from), "the expectation is wrong: {from:?} is not in {relative}");
                    text = text.replace(from, to);
                }
                text
            }
            None => original.clone(),
        };
        let got = match edit.get(&abs(relative)) {
            Some(edits) => apply_edits(original, edits),
            None => original.clone(),
        };
        if got != want {
            wrong.push(format!("{relative}: {}", first_difference(&got, &want)));
        }
    }
    assert!(wrong.is_empty(), "the files after the edit are not the expected ones:\n  {}", wrong.join("\n  "));
}

fn root_rig(write: fn(&Path)) -> Option<Rig> {
    let Some(typescript) = common::typescript_command() else {
        eprintln!("skipping: set TYPESCRIPT_COMMAND to the tsc of TypeScript 7 to run it");
        return None;
    };
    let temp = TempDir::new().expect("temp addons root");
    let root = fs::canonicalize(temp.path()).unwrap();
    write(&root);
    Some(Rig { _temp: temp, root, major: odoo_major(), typescript: Some(typescript) })
}

fn put(root: &Path, files: &Files) {
    for (relative, text) in files {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

/// The server on the rig, with the capabilities of a client that applies edits (or not) and renames files
fn client(rig: &Rig, apply_edit: bool) -> (SyncOdoo, odoo_ls_server::core::config::ConfigEntry) {
    let (mut odoo, config) = rig.server(false, &[]);
    odoo.capabilities.workspace = Some(WorkspaceClientCapabilities {
        apply_edit: Some(apply_edit),
        file_operations: Some(WorkspaceFileOperationsClientCapabilities { will_rename: Some(true), ..Default::default() }),
        ..Default::default()
    });
    (odoo, config)
}

/// A session of the rig whose messages to the client are kept: `$outbox` is `(sender, receiver)` of its channel
macro_rules! session {
    ($rig:ident, $odoo:ident, $session:ident, $outbox:ident, $apply:expr) => {
        let _one = crate::test_typescript_bridge::one_at_a_time();
        let ($odoo, config) = client(&$rig, $apply);
        let mut $odoo = $odoo;
        let (sender, receiver) = crossbeam_channel::unbounded::<Message>();
        let (to_main, _events) = crossbeam_channel::unbounded();
        let mut $session = SessionInfo::new_from_custom_channel(sender.clone(), receiver.clone(), Some(to_main), &mut $odoo);
        $session.sync_odoo.test_mode = true;
        SyncOdoo::init(&mut $session, config);
        assert!($session.sync_odoo.tsserver_bridge.is_some(), "TypeScript did not start with TYPESCRIPT_COMMAND");
        while receiver.try_recv().is_ok() {}
        let $outbox = (sender, receiver);
    };
}

fn settle() {
    std::thread::sleep(Duration::from_millis(300));
}

// ————————————————————————————————————————————— step 7: signature help, implementation ——————————————————————————

const PY_MANIFEST: &str = "{
    'name': 'Module Pt Py',
    'version': '1.0',
    'depends': ['base'],
    'installable': True,
}
";

const CALC_PY: &str = "def add(a, b):
    return a + b


class Base:
    def run(self):
        return 1


class Derived(Base):
    def run(self):
        return 2


def use():
    return add(1, 2)
";

fn write_signature_fixture(root: &Path) {
    crate::test_js_patches::write_patch_fixture(root);
    put(root, &vec![
        ("module_pt_py/__manifest__.py".to_string(), PY_MANIFEST.to_string()),
        ("module_pt_py/__init__.py".to_string(), "from . import calc\n".to_string()),
        ("module_pt_py/calc.py".to_string(), CALC_PY.to_string()),
    ]);
}

fn signature(session: &mut SessionInfo, doc: &Doc, position: Position) -> Option<SignatureHelp> {
    let (value, error) = lsp(session, "textDocument/signatureHelp", SignatureHelpParams {
        context: None,
        text_document_position_params: position_params(doc, position),
        work_done_progress_params: Default::default(),
    });
    assert!(error.is_none(), "signature help at {position:?} of {}: {error:?}", doc.path);
    serde_json::from_value(value).unwrap()
}

/// The signature help holds `words` in its label, and its active parameter is `active`
#[track_caller]
fn expect_signature(session: &mut SessionInfo, doc: &Doc, position: Position, words: &[&str], active: u32) {
    let help = signature(session, doc, position).unwrap_or_else(|| panic!("no signature help at {position:?} of {}", doc.path));
    let label = help.signatures.first().map(|s| s.label.clone()).unwrap_or_default();
    let missing: Vec<&&str> = words.iter().filter(|w| !label.contains(**w)).collect();
    assert!(missing.is_empty(), "signature at {position:?} of {} is {label:?}, lacks {missing:?}", doc.path);
    assert!(!label.contains("__ols_"), "the signature names a generated document: {label:?}");
    let got = help.signatures.first().and_then(|s| s.active_parameter).or(help.active_parameter).unwrap_or(0);
    assert_eq!(got, active, "active parameter of {label:?} at {position:?} of {}", doc.path);
}

fn implementations(session: &mut SessionInfo, doc: &Doc, position: Position) -> Vec<(String, u32)> {
    let (value, error) = lsp(session, "textDocument/implementation", lsp_types::request::GotoImplementationParams {
        text_document_position_params: position_params(doc, position),
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    });
    assert!(error.is_none(), "implementation at {position:?} of {}: {error:?}", doc.path);
    let found: Option<GotoDefinitionResponse> = serde_json::from_value(value).unwrap();
    let targets: Vec<(lsp_types::Uri, lsp_types::Range)> = match found {
        None => vec![],
        Some(GotoDefinitionResponse::Scalar(l)) => vec![(l.uri, l.range)],
        Some(GotoDefinitionResponse::Array(ls)) => ls.into_iter().map(|l| (l.uri, l.range)).collect(),
        Some(GotoDefinitionResponse::Link(ls)) => ls.into_iter().map(|l| (l.target_uri, l.target_selection_range)).collect(),
    };
    let mut out: Vec<(String, u32)> = targets.into_iter().map(|(uri, range)| (FileMgr::uri2pathname(uri.as_str()), range.start.line)).collect();
    out.sort();
    let all = out.len();
    out.dedup();
    assert_eq!(out.len(), all, "the same implementation twice");
    out
}

#[track_caller]
fn expect_implementations(session: &mut SessionInfo, doc: &Doc, position: Position, expected: &[(&Doc, &str)]) {
    let found = implementations(session, doc, position);
    let paths: Vec<String> = found.iter().map(|(p, _)| p.clone()).collect();
    no_generated(&paths, &found);
    for (target, snippet) in expected {
        let wanted = (target.path.clone(), target.at(snippet).line);
        assert!(found.contains(&wanted), "implementations at {position:?} of {} are {found:?}, expected {wanted:?} ({snippet:?})", doc.path);
    }
}

#[test]
/// Step 7: signature help of an added member and of `super.x(` in JS and in a template, the second parameter after a comma,
/// the implementations of a method (the subclass, the patch, a subclass that is not open), and Python as before.
fn test_rename_signature_help_and_implementation() {
    let Some(rig) = root_rig(write_signature_fixture) else { return };
    session!(rig, odoo, session, outbox, false);
    let _ = &outbox;
    let mut w = crate::test_js_patches::World::open(&mut session, &rig);
    let mut calc = Doc::open(&mut session, &rig.path("module_pt_py/calc.py"));
    let mut r = Report::default();

    let js = |body: &str| format!("/** @odoo-module **/\nimport {{ Parent }} from \"@module_pt_base/parent\";\n\nexport class Scratch extends Parent {{\n    static template = \"module_pt_patch.Scratch\";\n\n    peek() {{\n{body}\n    }}\n}}\n");
    let xml = |body: &str| format!("<templates>\n    <t t-name=\"module_pt_patch.Scratch\">\n        <div class=\"o_scratch\">\n{body}\n        </div>\n    </t>\n</templates>\n");

    r.check("signature help of an added method, in JS", || {
        let position = w.scratch.set_marked(&mut session, &js("        return this.toggleExtra(|);"), &['|'])[0];
        expect_signature(&mut session, &w.scratch, position, &["toggleExtra", "x"], 0);
    });
    r.check("signature help of an added method, in a template", || {
        let position = w.scratch_xml.set_marked(&mut session, &xml("            <button t-on-click=\"() => this.toggleExtra(|)\"/>"), &['|'])[0];
        expect_signature(&mut session, &w.scratch_xml, position, &["toggleExtra", "x"], 0);
    });
    r.check("the second parameter after a comma, in JS and in a template", || {
        let position = w.scratch.set_marked(&mut session, &js("        return this.pair(1, |);"), &['|'])[0];
        expect_signature(&mut session, &w.scratch, position, &["pair", "a", "b"], 1);
        let position = w.scratch_xml.set_marked(&mut session, &xml("            <button t-on-click=\"() => this.pair(1, |)\"/>"), &['|'])[0];
        expect_signature(&mut session, &w.scratch_xml, position, &["pair", "a", "b"], 1);
    });
    r.check("signature help of a method of the class itself, in a template", || {
        let position = w.scratch_xml.set_marked(&mut session, &xml("            <button t-on-click=\"() => this.load(|)\"/>"), &['|'])[0];
        expect_signature(&mut session, &w.scratch_xml, position, &["load", "id"], 0);
    });
    r.check("super.load( in the patch is the base method, not the load of the browser", || {
        let text = PATCH_TEXT.replacen("await super.load(id)", "await super.load(|)", 1);
        let position = w.patch.set_marked(&mut session, &text, &['|'])[0];
        expect_signature(&mut session, &w.patch, position, &["load", "id"], 0);
        let help = signature(&mut session, &w.patch, position).unwrap();
        let label = help.signatures[0].label.to_lowercase();
        assert!(!label.contains("fontface") && !label.contains("font"), "the signature is the one of the browser: {label:?}");
        w.patch.reset(&mut session);
    });
    r.check("signature help in the patch file of a method of the base class (this.onKey()", || {
        let text = PATCH_TEXT.replacen("        return x;\n", "        return this.onKey(|);\n", 1);
        let position = w.patch.set_marked(&mut session, &text, &['|'])[0];
        expect_signature(&mut session, &w.patch, position, &["onKey", "ev"], 0);
        w.patch.reset(&mut session);
    });

    r.check("implementations of Parent.setup: the subclass, the patch and a subclass that is not open", || {
        let position = w.parent.at("    |setup|() {");
        expect_implementations(&mut session, &w.parent, position, &[(&w.child, "    |setup|() {"), (&w.patch, "    |setup|() {"), (&w.sub, "    |setup|() {")]);
    });
    r.check("implementations of the class Parent: the subclasses, also the one that is not open", || {
        let position = w.parent.at("export class |Parent| extends");
        expect_implementations(&mut session, &w.parent, position, &[(&w.child, "export class |Child|"), (&w.sub, "export class |Sub|")]);
    });
    r.check("implementations of an added method, from a template", || {
        let position = w.ext.at("() => this.|toggleExtra|(1)");
        let found = implementations(&mut session, &w.ext, position);
        let paths: Vec<String> = found.iter().map(|(p, _)| p.clone()).collect();
        no_generated(&paths, &found);
        assert!(found.contains(&(w.patch.path.clone(), w.patch.at("|toggleExtra|(x) {").line)), "implementations: {found:?}");
    });

    r.check("Python keeps its signature help", || {
        let position = calc.set_marked(&mut session, &CALC_PY.replace("add(1, 2)", "add(1, |2)"), &['|'])[0];
        expect_signature(&mut session, &calc, position, &["add", "a", "b"], 1);
        calc.reset(&mut session);
    });
    r.check("Python keeps its implementations", || {
        let position = calc.at("class Base:\n    def |run|(self)");
        let found = implementations(&mut session, &calc, position);
        assert!(found.contains(&(calc.path.clone(), calc.at("class Derived(Base):\n    def |run|(self)").line)), "implementations: {found:?}");
    });
    // `defs_at_line` is the check of step 3: no answer of the real file is lost to the new requests
    r.check("definitions are as before", || {
        defs_at_line(&mut session, &w.child, w.child.at("this.|toggleExtra|(2)"), &w.patch, "|toggleExtra|(x) {");
    });
    r.finish("signature help and implementation");
}

/// The text of the patch file of the fixture of step 3
const PATCH_TEXT: &str = crate::test_js_patches::PATCH_JS;

// ————————————————————————————————————————————— step 8: file rename ———————————————————————————————————————————

fn fr_files() -> Files {
    let manifest = |name: &str, depends: &str, extra: &str| format!("{{
    'name': '{name}',
    'version': '1.0',
    'depends': ['{depends}'],
    'assets': {{
        'web.assets_backend': [{extra}'{name_}/static/src/**/*'],
    }},
    'installable': True,
}}
", name_ = name.to_lowercase().replace(' ', "_"));
    vec![
        ("module_fr1/__manifest__.py".into(), manifest("Module Fr1", "web", "'module_fr1/static/src/item.js', ")),
        ("module_fr1/__init__.py".into(), String::new()),
        ("module_fr1/jsconfig.json".into(), "{\n    \"compilerOptions\": { \"module\": \"esnext\" },\n    \"files\": [\"static/src/item.js\"],\n    \"include\": [\"static/src/**/*\"]\n}\n".into()),
        ("module_fr1/static/src/item.js".into(), "/** @odoo-module **/\nimport { util } from \"./util\";\nimport { Shared } from \"@module_fr1/widgets/shared\";\n\nexport class Item {\n    run() {\n        return util() + new Shared().n;\n    }\n}\n".into()),
        ("module_fr1/static/src/util.js".into(), "/** @odoo-module **/\nexport function util() {\n    return 1;\n}\n".into()),
        ("module_fr1/static/src/lonely.js".into(), "/** @odoo-module **/\nexport const lonely = 1;\n".into()),
        ("module_fr1/static/src/user_a.js".into(), "/** @odoo-module **/\nimport { Item } from \"./item\";\n\nexport const a = new Item();\n".into()),
        ("module_fr1/static/src/user_b.js".into(), "/** @odoo-module **/\nimport { Item } from \"@module_fr1/item\";\n\nexport const b = new Item();\n".into()),
        ("module_fr1/static/src/widgets/shared.js".into(), "/** @odoo-module **/\nexport class Shared {\n    n = 2;\n}\n".into()),
        ("module_fr1/static/src/widgets/uses_shared.js".into(), "/** @odoo-module **/\nimport { Shared } from \"./shared\";\nimport { util } from \"../util\";\n\nexport const s = new Shared();\nexport const u = util();\n".into()),
        ("module_fr2/__manifest__.py".into(), manifest("Module Fr2", "module_fr1", "")),
        ("module_fr2/__init__.py".into(), String::new()),
        ("module_fr2/static/src/uses_fr1.js".into(), "/** @odoo-module **/\nimport { Item } from \"@module_fr1/item\";\n\nexport const c = new Item();\n".into()),
    ]
}

fn write_fr(root: &Path) {
    put(root, &fr_files());
}

fn will_rename(session: &mut SessionInfo, rig: &Rig, renames: &[(&str, &str)]) -> BTreeMap<String, Vec<TextEdit>> {
    let (value, error) = lsp(session, "workspace/willRenameFiles", RenameFilesParams {
        files: renames.iter().map(|(old, new)| FileRename {
            old_uri: FileMgr::pathname2uri(&rig.path(old)).to_string(),
            new_uri: FileMgr::pathname2uri(&rig.path(new)).to_string(),
        }).collect(),
    });
    assert!(error.is_none(), "willRenameFiles {renames:?}: {error:?}");
    edit_of(&value)
}

/// No edit in a configuration file, in a Python file (the manifest), or outside the root
#[track_caller]
fn assert_only_js_edits(rig: &Rig, edit: &BTreeMap<String, Vec<TextEdit>>) {
    for path in edit.keys() {
        assert!(path.starts_with(&rig.root.sanitize()), "an edit outside the project: {path}");
        assert!(path.ends_with(".js"), "an edit in a file that is no JS file: {path}");
    }
}

#[test]
/// Step 8: `workspace/willRenameFiles` answers with the imports of the project: importers also when not open, the relative
/// imports of the moved file itself, a move to another module (its `@module/...` name), a folder; never an edit in a
/// configuration file, a manifest or an Odoo file.
fn test_rename_file() {
    let Some(rig) = root_rig(write_fr) else { return };
    session!(rig, odoo, session, outbox, false);
    let _ = &outbox;
    let files = fr_files();
    let _open = Doc::open(&mut session, &rig.path("module_fr1/static/src/user_a.js"));
    let _open_item = Doc::open(&mut session, &rig.path("module_fr1/static/src/item.js"));
    settle();
    let mut r = Report::default();

    r.check("a file renamed in its folder: the importers change, open or not, also in another module", || {
        let edit = will_rename(&mut session, &rig, &[("module_fr1/static/src/item.js", "module_fr1/static/src/item2.js")]);
        assert_only_js_edits(&rig, &edit);
        assert_files_after(&rig.root, &files, &edit, &[
            ("module_fr1/static/src/user_a.js", &[("\"./item\"", "\"./item2\"")]),
            ("module_fr1/static/src/user_b.js", &[("\"@module_fr1/item\"", "\"@module_fr1/item2\"")]),
            ("module_fr2/static/src/uses_fr1.js", &[("\"@module_fr1/item\"", "\"@module_fr1/item2\"")]),
        ]);
    });
    r.check("a file moved to a folder: its own relative imports change, the importers get the new place", || {
        let edit = will_rename(&mut session, &rig, &[("module_fr1/static/src/item.js", "module_fr1/static/src/widgets/item.js")]);
        assert_only_js_edits(&rig, &edit);
        assert_files_after(&rig.root, &files, &edit, &[
            ("module_fr1/static/src/item.js", &[("\"./util\"", "\"../util\"")]),
            ("module_fr1/static/src/user_a.js", &[("\"./item\"", "\"./widgets/item\"")]),
            ("module_fr1/static/src/user_b.js", &[("\"@module_fr1/item\"", "\"@module_fr1/widgets/item\"")]),
            ("module_fr2/static/src/uses_fr1.js", &[("\"@module_fr1/item\"", "\"@module_fr1/widgets/item\"")]),
        ]);
    });
    r.check("a file moved to another module gets the name of that module", || {
        let edit = will_rename(&mut session, &rig, &[("module_fr1/static/src/item.js", "module_fr2/static/src/moved/item.js")]);
        assert_only_js_edits(&rig, &edit);
        assert_files_after(&rig.root, &files, &edit, &[
            ("module_fr1/static/src/item.js", &[("\"./util\"", "\"@module_fr1/util\"")]),
            ("module_fr1/static/src/user_a.js", &[("\"./item\"", "\"@module_fr2/moved/item\"")]),
            ("module_fr1/static/src/user_b.js", &[("\"@module_fr1/item\"", "\"@module_fr2/moved/item\"")]),
            ("module_fr2/static/src/uses_fr1.js", &[("\"@module_fr1/item\"", "\"@module_fr2/moved/item\"")]),
        ]);
    });
    r.check("a folder renamed: the imports of the files that stay change, those inside it do not", || {
        let edit = will_rename(&mut session, &rig, &[("module_fr1/static/src/widgets", "module_fr1/static/src/gadgets")]);
        assert_only_js_edits(&rig, &edit);
        assert_files_after(&rig.root, &files, &edit, &[
            ("module_fr1/static/src/item.js", &[("\"@module_fr1/widgets/shared\"", "\"@module_fr1/gadgets/shared\"")]),
        ]);
    });
    r.check("a file that nobody imports: no edit", || {
        let edit = will_rename(&mut session, &rig, &[("module_fr1/static/src/lonely.js", "module_fr1/static/src/alone.js")]);
        assert!(edit.is_empty(), "edits for a file nobody imports: {edit:?}");
    });
    r.check("the configuration file and the manifest name the file and are not edited", || {
        let edit = will_rename(&mut session, &rig, &[("module_fr1/static/src/item.js", "module_fr1/static/src/item3.js")]);
        let bad: Vec<&String> = edit.keys().filter(|p| p.ends_with(".json") || p.ends_with(".py")).collect();
        assert!(bad.is_empty(), "edits in {bad:?}");
    });
    r.finish("rename of a file");
}

// ————————————————————————————————————————————— step 9: rename of a symbol ——————————————————————————————————————

fn rn_files(major: u32) -> Files {
    let bare = major < 20;
    let m = |name: &str| if bare { name.to_string() } else { format!("this.{name}") };
    let owl_import = if bare { "import { Component } from \"@odoo/owl\";" } else { "import { Component, useProps, t } from \"@odoo/owl\";" };
    let panel_props = if bare { "    static props = { size: Number };" } else { "    props = useProps({ size: t.number() });" };
    let info = if bare { "{ label }".to_string() } else { "{ label: this.label }".to_string() };
    vec![
        ("module_rn/__manifest__.py".into(), "{\n    'name': 'Module Rn',\n    'version': '1.0',\n    'depends': ['web'],\n    'assets': {\n        'web.assets_backend': ['module_rn/static/src/**/*'],\n    },\n    'installable': True,\n}\n".into()),
        ("module_rn/__init__.py".into(), String::new()),
        ("module_rn/static/src/item.js".into(), "/** @odoo-module **/
import { Component } from \"@odoo/owl\";
import { Panel } from \"./panel\";

export class Item extends Component {
    static template = \"module_rn.Item\";
    static components = { Panel };

    setup() {
        this.label = \"é日本😀 text\";
        this.picked = 0;
        this.rows = [1, 2];
    }

    flip() {
        const { label } = this;
        this.picked += label.length;
        return label;
    }

    get shown() {
        return this.label + \"!\";
    }

    refresh() {
        this.render();
    }
}

export function helper(item) {
    return item.flip();
}
".into()),
        ("module_rn/static/src/item.xml".into(), format!("<templates>
    <t t-name=\"module_rn.Item\">
        <div class=\"o_item\" t-on-click=\"{flip}\" t-att-title=\"{label}\">
            <span title=\"é日本😀\" t-out=\"{shown}\"/>
            <t t-set=\"info\" t-value=\"{info}\"/>
            <t t-foreach=\"{rows}\" t-as=\"row\" t-key=\"row_index\">
                <span t-out=\"row_value\"/>
            </t>
            <button class=\"o_bump\" t-on-click=\"() => {bump}(1)\"/>
            <Panel size=\"2\"/>
        </div>
    </t>
</templates>
", flip = m("flip"), label = m("label"), shown = m("shown"), rows = m("rows"), bump = m("bump"))),
        ("module_rn/static/src/item_patch.js".into(), "/** @odoo-module **/
import { patch } from \"@web/core/utils/patch\";
import { Item } from \"./item\";

patch(Item.prototype, {
    bump(n) {
        this.picked += n;
    },
});
".into()),
        ("module_rn/static/src/panel.js".into(), format!("/** @odoo-module **/
{owl_import}

export class Panel extends Component {{
    static template = \"module_rn.Panel\";
{panel_props}

    get doubled() {{
        return this.props.size * 2;
    }}
}}
")),
        ("module_rn/static/src/panel.xml".into(), format!("<templates>
    <t t-name=\"module_rn.Panel\">
        <span t-out=\"{doubled}\"/>
        <span t-out=\"{size}\"/>
    </t>
</templates>
", doubled = m("doubled"), size = if bare { "props.size".to_string() } else { "this.props.size".to_string() })),
        ("module_rn/static/src/user.js".into(), "/** @odoo-module **/
import { Item, helper } from \"./item\";

export function run() {
    return helper(new Item());
}
".into()),
        ("module_rn/static/src/host.js".into(), "/** @odoo-module **/
import { Component } from \"@odoo/owl\";
import { Item } from \"./item\";

export class Host extends Component {
    static template = \"module_rn.Host\";
    static components = { Item };
}
".into()),
        ("module_rn/static/src/host.xml".into(), "<templates>\n    <t t-name=\"module_rn.Host\">\n        <div><Item/></div>\n    </t>\n</templates>\n".into()),
        ("module_rn/static/src/sub.js".into(), "/** @odoo-module **/
import { Item } from \"./item\";

export class SubItem extends Item {
    extra() {
        return 1;
    }
}
".into()),
        ("module_rn/static/src/svc.js".into(), "/** @odoo-module **/
import { registry } from \"@web/core/registry\";

export const ticker = {
    start() {
        return { tick() { return 1; } };
    },
};
registry.category(\"services\").add(\"ticker\", ticker);
".into()),
        ("module_rn/static/src/ticker_use.js".into(), "/** @odoo-module **/
import { ticker } from \"./svc\";

export const again = ticker;
".into()),
        ("module_rn/static/src/svc_use.js".into(), "/** @odoo-module **/
import { Component } from \"@odoo/owl\";
import { useService } from \"@web/core/utils/hooks\";

export class SvcUse extends Component {
    setup() {
        this.service = this.env.services.ticker;
        this.second = useService(\"ticker\");
    }
}
".into()),
        ("module_rn/static/src/broken.js".into(), "/** @odoo-module **/
import { Component } from \"@odoo/owl\";

export class Broken extends Component {
    static template = \"module_rn.Broken\";

    scale() {
        return 1;
    }
}
".into()),
        ("module_rn/static/src/broken.xml".into(), format!("<templates>\n    <t t-name=\"module_rn.Broken\">\n        <div>\n            <span t-out=\"{scale}\"/>\n    </t>\n</templates>\n", scale = m("scale"))),
        ("module_rn/static/src/part.xml".into(), format!("<templates>\n    <t t-name=\"module_rn.Part\">\n        <span t-out=\"{note}\"/>\n    </t>\n</templates>\n", note = m("note"))),
        ("module_rn/static/src/caller_a.js".into(), "/** @odoo-module **/
import { Component } from \"@odoo/owl\";

export class CallerA extends Component {
    static template = \"module_rn.CallerA\";

    setup() {
        this.note = 1;
    }
}
".into()),
        ("module_rn/static/src/caller_b.js".into(), "/** @odoo-module **/
import { Component } from \"@odoo/owl\";

export class CallerB extends Component {
    static template = \"module_rn.CallerB\";

    setup() {
        this.note = 2;
    }
}
".into()),
        ("module_rn/static/src/callers.xml".into(), "<templates>
    <t t-name=\"module_rn.CallerA\"><div><t t-call=\"module_rn.Part\"/></div></t>
    <t t-name=\"module_rn.CallerB\"><div><t t-call=\"module_rn.Part\"/></div></t>
</templates>
".into()),
        ("module_rn/static/src/inline.js".into(), "/** @odoo-module **/
import { Component, xml } from \"@odoo/owl\";

export class Inline extends Component {
    static template = xml`<span t-out=\"INLINE\"/>`;

    setup() {
        this.inl = 1;
    }
}
".replace("INLINE", &m("inl"))),
    ]
}

fn write_rn_with(root: &Path) {
    put(root, &rn_files(odoo_major()));
}

/// The rename the server answers: the edits by file, or the error of a refusal
fn rename(session: &mut SessionInfo, doc: &Doc, position: Position, new_name: &str) -> Result<BTreeMap<String, Vec<TextEdit>>, String> {
    let (value, error) = lsp(session, "textDocument/rename", RenameParams {
        text_document_position: position_params(doc, position),
        new_name: new_name.to_string(),
        work_done_progress_params: Default::default(),
    });
    match error {
        Some(error) => {
            assert!(value.is_null(), "an error and an edit together: {value}");
            Err(error.message)
        }
        None if value.is_null() => Err(String::new()),
        None => Ok(edit_of(&value)),
    }
}

#[track_caller]
fn rename_ok(session: &mut SessionInfo, doc: &Doc, position: Position, new_name: &str) -> BTreeMap<String, Vec<TextEdit>> {
    match rename(session, doc, position, new_name) {
        Ok(edit) if !edit.is_empty() => edit,
        Ok(_) => panic!("rename of {:?} in {} gives no edit", new_name, doc.path),
        Err(message) => panic!("rename to {new_name:?} at {position:?} of {} is refused: {message:?}", doc.path),
    }
}

/// The rename is refused with a message and gives no edit at all
#[track_caller]
fn refused(session: &mut SessionInfo, doc: &Doc, position: Position, new_name: &str) {
    match rename(session, doc, position, new_name) {
        Err(message) => assert!(!message.trim().is_empty(), "the refusal at {position:?} of {} has no message", doc.path),
        Ok(edit) => panic!("rename to {new_name:?} at {position:?} of {} gives edits instead of a refusal: {edit:?}", doc.path),
    }
}

fn prepare(session: &mut SessionInfo, doc: &Doc, position: Position) -> Value {
    let (value, error) = lsp(session, "textDocument/prepareRename", position_params(doc, position));
    let _ = error;
    value
}

fn rn_edit_check(session: &mut SessionInfo, rig: &Rig, files: &Files, doc: &Doc, snippet: &str, new_name: &str, expected: &[(&str, &[(&str, &str)])]) {
    let edit = rename_ok(session, doc, doc.at(snippet), new_name);
    assert_files_after(&rig.root, files, &edit, expected);
}

#[test]
/// Step 9: every success compared as whole files (a method, a getter, a member of `setup`, a member added by a patch, an
/// exported function, a class, a registered object), the Owl 2 shorthand `{ label }`, non-ASCII text; one case for each
/// refusal, with no partial edit; the references of the new name are those of the old one.
fn test_rename_symbol() {
    let Some(rig) = root_rig(write_rn_with) else { return };
    session!(rig, odoo, session, outbox, false);
    let _ = &outbox;
    let major = rig.major;
    let bare = major < 20;
    let files = rn_files(major);
    let m = |name: &str| if bare { name.to_string() } else { format!("this.{name}") };
    let src = |name: &str| rig.path(&format!("module_rn/static/src/{name}"));
    let rel = |name: &str| format!("module_rn/static/src/{name}");
    let item = Doc::open(&mut session, &src("item.js"));
    let item_xml = Doc::open(&mut session, &src("item.xml"));
    let item_patch = Doc::open(&mut session, &src("item_patch.js"));
    let panel = Doc::open(&mut session, &src("panel.js"));
    let panel_xml = Doc::open(&mut session, &src("panel.xml"));
    let svc = Doc::open(&mut session, &src("svc.js"));
    let svc_use = Doc::open(&mut session, &src("svc_use.js"));
    let broken = Doc::open(&mut session, &src("broken.js"));
    let caller_a = Doc::open(&mut session, &src("caller_a.js"));
    let inline = Doc::open(&mut session, &src("inline.js"));
    // not opened: user.js, host.js, host.xml, sub.js, ticker_use.js, callers.xml, part.xml
    settle();
    let mut r = Report::default();

    // — successes, the whole files compared —
    r.check("a method: JS, the template and the importers", || {
        rn_edit_check(&mut session, &rig, &files, &item, "    |flip|() {", "turn", &[
            (&rel("item.js"), &[("    flip() {", "    turn() {"), ("item.flip()", "item.turn()")]),
            (&rel("item.xml"), &[(&format!("t-on-click=\"{}\"", m("flip")), &format!("t-on-click=\"{}\"", m("turn")))]),
        ]);
    });
    r.check("a method, from its use in the template", || {
        rn_edit_check(&mut session, &rig, &files, &item_xml, &format!("t-on-click=\"{}\" t-att-title", if bare { "|flip|" } else { "this.|flip|" }), "turn", &[
            (&rel("item.js"), &[("    flip() {", "    turn() {"), ("item.flip()", "item.turn()")]),
            (&rel("item.xml"), &[(&format!("t-on-click=\"{}\"", m("flip")), &format!("t-on-click=\"{}\"", m("turn")))]),
        ]);
    });
    r.check("a getter", || {
        rn_edit_check(&mut session, &rig, &files, &item, "get |shown|() {", "visible", &[
            (&rel("item.js"), &[("get shown() {", "get visible() {")]),
            (&rel("item.xml"), &[(&format!("t-out=\"{}\"", m("shown")), &format!("t-out=\"{}\"", m("visible")))]),
        ]);
    });
    r.check("a member assigned in setup: `const { label } = this`, the shorthand of the template, text of the template", || {
        let template: Vec<(String, String)> = if bare {
            vec![("t-att-title=\"label\"".into(), "t-att-title=\"caption\"".into()), ("{ label }".into(), "{ label: caption }".into())]
        } else {
            vec![("t-att-title=\"this.label\"".into(), "t-att-title=\"this.caption\"".into()), ("{ label: this.label }".into(), "{ label: this.caption }".into())]
        };
        let template: Vec<(&str, &str)> = template.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        rn_edit_check(&mut session, &rig, &files, &item, "this.|label| = \"é日本😀 text\"", "caption", &[
            (&rel("item.js"), &[
                ("this.label = \"é日本😀 text\"", "this.caption = \"é日本😀 text\""),
                ("const { label } = this;", "const { caption: label } = this;"),
                ("return this.label + \"!\"", "return this.caption + \"!\""),
            ]),
            (&rel("item.xml"), &template),
        ]);
    });
    r.check("a member added by a patch: the patch file and the template", || {
        rn_edit_check(&mut session, &rig, &files, &item_patch, "    |bump|(n) {", "nudge", &[
            (&rel("item_patch.js"), &[("    bump(n) {", "    nudge(n) {")]),
            (&rel("item.xml"), &[(&format!("() => {}(1)", m("bump")), &format!("() => {}(1)", m("nudge")))]),
        ]);
    });
    r.check("an exported function, with the importers that are not open", || {
        rn_edit_check(&mut session, &rig, &files, &item, "export function |helper|(item)", "assist", &[
            (&rel("item.js"), &[("export function helper(item)", "export function assist(item)")]),
            (&rel("user.js"), &[("import { Item, helper }", "import { Item, assist }"), ("return helper(new Item())", "return assist(new Item())")]),
        ]);
    });
    r.check("a class: the imports, the uses; the key of `components` stays and so do the tags", || {
        rn_edit_check(&mut session, &rig, &files, &item, "export class |Item| extends", "Thing", &[
            (&rel("item.js"), &[("export class Item extends", "export class Thing extends")]),
            (&rel("user.js"), &[("import { Item, helper }", "import { Thing, helper }"), ("new Item()", "new Thing()")]),
            (&rel("host.js"), &[("import { Item } from", "import { Thing } from"), ("static components = { Item };", "static components = { Item: Thing };")]),
            (&rel("item_patch.js"), &[("import { Item } from", "import { Thing } from"), ("patch(Item.prototype", "patch(Thing.prototype")]),
            (&rel("sub.js"), &[("import { Item } from", "import { Thing } from"), ("extends Item {", "extends Thing {")]),
        ]);
    });
    r.check("a registered object: the identifier changes, the key string never does", || {
        rn_edit_check(&mut session, &rig, &files, &svc, "export const |ticker| = {", "clock", &[
            (&rel("svc.js"), &[("export const ticker = {", "export const clock = {"), ("add(\"ticker\", ticker)", "add(\"ticker\", clock)")]),
            (&rel("ticker_use.js"), &[("import { ticker } from", "import { clock } from"), ("= ticker;", "= clock;")]),
        ]);
    });

    // — refusals: one case each, and no edit at all —
    r.check("refused: the cursor is in a string", || {
        refused(&mut session, &item, item.at("static template = \"module_rn.|Item|\""), "Other");
        assert!(prepare(&mut session, &item, item.at("static template = \"module_rn.|Item|\"")).is_null(), "prepareRename offers a string");
    });
    r.check("refused: the name of a template", || {
        refused(&mut session, &item_xml, item_xml.at("t-name=\"module_rn.|Item|\""), "Other");
        assert!(prepare(&mut session, &item_xml, item_xml.at("t-name=\"module_rn.|Item|\"")).is_null(), "prepareRename offers a template name");
    });
    r.check("refused: a tag", || {
        refused(&mut session, &item_xml, item_xml.at("<|Panel| size"), "Other");
        assert!(prepare(&mut session, &item_xml, item_xml.at("<|Panel| size")).is_null(), "prepareRename offers a tag");
    });
    r.check("refused: the name of a prop on a tag", || {
        refused(&mut session, &item_xml, item_xml.at("<Panel |size|=\"2\"/>"), "extent");
        assert!(prepare(&mut session, &item_xml, item_xml.at("<Panel |size|=\"2\"/>")).is_null(), "prepareRename offers a prop name");
    });
    r.check("refused: the name of an event", || {
        refused(&mut session, &item_xml, item_xml.at("t-on-|click|=\"() =>"), "press");
    });
    r.check("refused: a prop where it is declared", || {
        let snippet = if bare { "static props = { |size|: Number }" } else { "props = useProps({ |size|: t.number() })" };
        refused(&mut session, &panel, panel.at(snippet), "extent");
    });
    r.check("refused: a prop where the component reads it", || {
        refused(&mut session, &panel, panel.at("this.props.|size| * 2"), "extent");
        refused(&mut session, &panel_xml, panel_xml.at(&format!("t-out=\"{}\"/>\n    </t>", if bare { "props.|size|" } else { "this.props.|size|" })), "extent");
    });
    r.check("refused: a local of a template (t-as)", || {
        refused(&mut session, &item_xml, item_xml.at("t-out=\"|row_value|\""), "other_value");
        refused(&mut session, &item_xml, item_xml.at("t-as=\"|row|\""), "line");
    });
    r.check("refused: a registry key", || {
        refused(&mut session, &svc, svc.at("add(\"|ticker|\", ticker)"), "clock");
        refused(&mut session, &svc_use, svc_use.at("useService(\"|ticker|\")"), "clock");
    });
    r.check("refused: a symbol that the declarations of the registries give (env.services.x)", || {
        refused(&mut session, &svc_use, svc_use.at("this.env.services.|ticker|;"), "clock");
    });
    r.check("refused: a symbol of Odoo, and one of the library", || {
        refused(&mut session, &svc_use, svc_use.at("= |useService|(\"ticker\")"), "useThing");
        refused(&mut session, &item, item.at("this.|render|();"), "draw");
        refused(&mut session, &item, item.at("extends |Component| {"), "Base");
    });
    r.check("refused: the template of the class does not parse", || {
        refused(&mut session, &broken, broken.at("    |scale|() {"), "grow");
    });
    r.check("refused: the old name is in a template with two unrelated owners", || {
        refused(&mut session, &caller_a, caller_a.at("this.|note| = 1"), "remark");
    });
    r.check("refused: the old name is in an xml`...` string of the class", || {
        refused(&mut session, &inline, inline.at("this.|inl| = 1"), "inner");
    });
    r.check("refused: the new name is no identifier", || {
        for bad in ["1bad", "a b", "a-b", "", "class"] {
            refused(&mut session, &item, item.at("    |flip|() {"), bad);
        }
    });
    r.check("refused: the new name is a member of the class, of a subclass or of a patch", || {
        refused(&mut session, &item, item.at("    |flip|() {"), "shown");
        refused(&mut session, &item, item.at("    |flip|() {"), "extra");
        refused(&mut session, &item, item.at("    |flip|() {"), "bump");
    });
    r.check("refused: the cursor is on no identifier", || {
        refused(&mut session, &item, item.at("export class Item extends Component |{"), "Other");
        refused(&mut session, &item_xml, item_xml.at("|<|templates>"), "Other");
        assert!(prepare(&mut session, &item, item.at("export class Item extends Component |{")).is_null(), "prepareRename offers a brace");
    });
    r.check("nothing was written by the refusals: the first success is still the same", || {
        rn_edit_check(&mut session, &rig, &files, &item, "    |flip|() {", "turn", &[
            (&rel("item.js"), &[("    flip() {", "    turn() {"), ("item.flip()", "item.turn()")]),
            (&rel("item.xml"), &[(&format!("t-on-click=\"{}\"", m("flip")), &format!("t-on-click=\"{}\"", m("turn")))]),
        ]);
    });

    // — after the rename the references of the new name are those of the old one (the last case: it changes the files) —
    let before = refs(&mut session, &item, crate::registry_support::cursor(&item, "    |flip|() {"));
    let mut item = item;
    let mut item_xml = item_xml;
    r.check("after the rename, the references of the new name are those of the old name", || {
        let edit = rename_ok(&mut session, &item, item.at("    |flip|() {"), "turn");
        let apply = |path: &str, original: &str| apply_edits(original, edit.get(path).map(|e| e.as_slice()).unwrap_or_default());
        let (js_text, xml_text) = (apply(&item.path, item.text()), apply(&item_xml.path, item_xml.text()));
        item.set_text(&mut session, &js_text);
        item_xml.set_text(&mut session, &xml_text);
        let after = refs(&mut session, &item, crate::registry_support::cursor(&item, "    |turn|() {"));
        assert_eq!(after, before, "references of turn are not those of flip");
    });
    r.finish("rename of a symbol");
}

// ————————————————————————————————————————————— step 10: a missing component ————————————————————————————————————

type Form = (&'static str, &'static str, &'static [(&'static str, &'static str)]);

fn mc_files() -> Files {
    let manifest = "{\n    'name': 'Module Mc',\n    'version': '1.0',\n    'depends': ['web'],\n    'assets': {\n        'web.assets_backend': ['module_mc/static/src/**/*'],\n        'web.assets_unit_tests': ['module_mc/static/tests/**/*'],\n    },\n    'installable': True,\n}\n";
    let host = |class: &str, imports: &str, body: &str, tail: &str| format!("/** @odoo-module **/\nimport {{ Component }} from \"@odoo/owl\";\n{imports}\nexport class {class} extends Component {{\n    static template = \"module_mc.{class}\";\n{body}}}\n{tail}");
    let xml = |class: &str| format!("<templates>\n    <t t-name=\"module_mc.{class}\">\n        <div class=\"o_mc\"><Existing/></div>\n    </t>\n</templates>\n");
    let existing = "import { Existing } from \"./existing\";";
    let mut files: Files = vec![
        ("module_mc/__manifest__.py".into(), manifest.into()),
        ("module_mc/__init__.py".into(), String::new()),
        ("module_mc/static/src/existing.js".into(), "/** @odoo-module **/\nimport { Component } from \"@odoo/owl\";\n\nexport class Existing extends Component {\n    static template = \"module_mc.Existing\";\n    static components = {};\n}\n".into()),
        ("module_mc/static/src/child/child_one.js".into(), "/** @odoo-module **/\nimport { Component } from \"@odoo/owl\";\n\nexport class ChildOne extends Component {\n    static template = \"module_mc.ChildOne\";\n}\n\nexport class ChildTwo extends Component {\n    static template = \"module_mc.ChildTwo\";\n}\n".into()),
        ("module_mc/static/src/child/child_three.js".into(), "/** @odoo-module **/\nimport { ChildOne } from \"./child_one\";\n\nexport class ChildThree extends ChildOne {\n    static template = \"module_mc.ChildThree\";\n}\n".into()),
        ("module_mc/static/src/child/hidden.js".into(), "/** @odoo-module **/\nimport { Component } from \"@odoo/owl\";\n\nclass ChildHidden extends Component {\n    static template = \"module_mc.ChildHidden\";\n}\n".into()),
        ("module_mc/static/src/child/helper.js".into(), "/** @odoo-module **/\nexport class ChildHelper {\n    run() {\n        return 1;\n    }\n}\n".into()),
        ("module_mc/static/tests/child_only_test.js".into(), "/** @odoo-module **/\nimport { Component } from \"@odoo/owl\";\n\nexport class ChildTestOnly extends Component {\n    static template = \"module_mc.ChildTestOnly\";\n}\n".into()),
        ("module_mc/static/src/host_base.js".into(), "/** @odoo-module **/\nimport { Component } from \"@odoo/owl\";\n\nexport class HostBase extends Component {\n    static template = \"module_mc.HostBase\";\n    static components = {};\n}\n".into()),
        ("module_mc/static/src/shared_map.js".into(), "/** @odoo-module **/\nexport const sharedMap = {};\n".into()),
        ("module_mc/static/src/ext_dialog.xml".into(), "<templates>\n    <t t-inherit=\"web.Dialog\" t-inherit-mode=\"extension\">\n        <xpath expr=\"//div\" position=\"inside\">\n            <span/>\n        </xpath>\n    </t>\n</templates>\n".into()),
    ];
    let mut add = |class: &str, file: &str, js: String| {
        files.push((format!("module_mc/static/src/{file}.js"), js));
        files.push((format!("module_mc/static/src/{file}.xml"), xml(class)));
    };
    add("HostA", "host_a", host("HostA", existing, "    static components = { Existing };\n", ""));
    add("HostB", "host_b", host("HostB", existing, "    static components = {};\n", ""));
    add("HostC", "host_c", host("HostC", existing, "", ""));
    add("HostD", "host_d", host("HostD", &format!("{existing}\nimport {{ HostBase }} from \"./host_base\";"), "    static components = { ...HostBase.components };\n", ""));
    add("HostE", "host_e", host("HostE", &format!("{existing}\nimport {{ ChildTwo }} from \"@module_mc/child/child_one\";"), "    static components = { ChildTwo };\n", ""));
    add("HostF", "host_f", host("HostF", existing, "", "HostF.components = { Existing };\n"));
    add("HostG", "host_g", host("HostG", &format!("{existing}\nimport {{ sharedMap }} from \"./shared_map\";"), "    static components = sharedMap;\n", ""));
    add("HostH", "host_h", host("HostH", &format!("{existing}\nconst ChildTwo = 5;\n"), "    static components = { Existing };\n", ""));
    files
}

fn write_mc(root: &Path) {
    put(root, &mc_files());
}

fn mc_xml(class: &str, body: &str) -> String {
    format!("<templates>\n    <t t-name=\"module_mc.{class}\">\n        <div class=\"o_mc\">\n            {body}\n        </div>\n    </t>\n</templates>\n")
}

type Outbox = (crossbeam_channel::Sender<Message>, crossbeam_channel::Receiver<Message>);

/// What the server sent to the client since the last call: the requests, `(method, params)`
fn sent(outbox: &Outbox) -> Vec<(String, Value)> {
    let mut out = vec![];
    while let Ok(message) = outbox.1.try_recv() {
        if let Message::Request(request) = message {
            out.push((request.method, request.params));
        }
    }
    out
}

/// A client that answers every request of the server with success: the answers wait in the channel the server reads from
fn answer_all(outbox: &Outbox) {
    for _ in 0..8 {
        outbox.0.send(Message::Response(Response { id: RequestId::from(0), result: Some(json!({ "applied": true })), error: None })).unwrap();
    }
}

fn offered_components(session: &mut SessionInfo, doc: &mut Doc, class: &str, body: &str) -> (Vec<CompletionItem>, Position) {
    let position = doc.set_marked(session, &mc_xml(class, body), &['|'])[0];
    (completions_at(session, doc, position), position)
}

fn item_named<'a>(items: &'a [CompletionItem], label: &str) -> Option<&'a CompletionItem> {
    items.iter().find(|i| i.label == label)
}

/// The edit of the item (what the client inserts), as a text edit of the template
fn item_edit(item: &CompletionItem) -> Option<TextEdit> {
    match item.text_edit.clone() {
        Some(lsp_types::CompletionTextEdit::Edit(edit)) => Some(edit),
        _ => None,
    }
}

/// Runs the command of the item; the edits of the `workspace/applyEdit` that the server sends, by file
fn run_command(session: &mut SessionInfo, outbox: &Outbox, item: &CompletionItem) -> BTreeMap<String, Vec<TextEdit>> {
    let command = item.command.clone().unwrap_or_else(|| panic!("{:?} has no command", item.label));
    assert_eq!(command.command, "odooLs.addComponent", "the command of {:?}", item.label);
    let _ = sent(outbox);
    answer_all(outbox);
    let (_, error) = lsp(session, "workspace/executeCommand", ExecuteCommandParams {
        command: command.command.clone(),
        arguments: command.arguments.clone().unwrap_or_default(),
        work_done_progress_params: Default::default(),
    });
    assert!(error.is_none(), "the command failed: {error:?}");
    let requests = sent(outbox);
    let apply: Vec<&(String, Value)> = requests.iter().filter(|(method, _)| method == "workspace/applyEdit").collect();
    assert_eq!(apply.len(), 1, "requests of the server to the client after the command: {:?}", requests.iter().map(|(m, _)| m).collect::<Vec<_>>());
    let params: ApplyWorkspaceEditParams = serde_json::from_value(apply[0].1.clone()).unwrap();
    changes_of(&params.edit)
}

#[test]
/// Step 10: `<Chi|` offers the exported components of the closure that the template does not know; accepting one inserts the
/// tag and the command `odooLs.addComponent` makes the server send the edit of the JS file (the import and the entry of
/// `components`), in every form of the file; some places and some clients get no item.
fn test_rename_missing_component() {
    let Some(rig) = root_rig(write_mc) else { return };
    session!(rig, odoo, session, outbox, true);
    let files = mc_files();
    let src = |name: &str| rig.path(&format!("module_mc/static/src/{name}"));
    let rel = |name: &str| format!("module_mc/static/src/{name}");
    let mut hosts: Vec<(&str, Doc, Doc)> = ["a", "b", "c", "d", "e", "f", "g", "h"].into_iter()
        .map(|k| (k, Doc::open(&mut session, &src(&format!("host_{k}.js"))), Doc::open(&mut session, &src(&format!("host_{k}.xml")))))
        .collect();
    let mut ext = Doc::open(&mut session, &src("ext_dialog.xml"));
    settle();
    let mut r = Report::default();

    let host = |hosts: &mut Vec<(&str, Doc, Doc)>, k: &str| -> usize { hosts.iter().position(|(key, _, _)| *key == k).unwrap() };

    r.check("<Chi offers the exported components that the template does not know, and the item has the command", || {
        let i = host(&mut hosts, "a");
        let (items, _) = offered_components(&mut session, &mut hosts[i].2, "HostA", "<Existing/><Chi|");
        for wanted in ["ChildOne", "ChildTwo", "ChildThree"] {
            assert!(item_named(&items, wanted).is_some(), "{wanted:?} is not offered: {:?}", items.iter().map(|i| &i.label).collect::<Vec<_>>());
        }
        for unwanted in ["ChildHidden", "ChildHelper", "ChildTestOnly", "Existing"] {
            assert!(item_named(&items, unwanted).is_none(), "{unwanted:?} is offered");
        }
        let item = item_named(&items, "ChildOne").unwrap();
        assert_eq!(item.command.as_ref().map(|c| c.command.as_str()), Some("odooLs.addComponent"), "the command of the item");
        assert!(items.iter().filter(|i| i.command.is_some()).count() <= 50, "more than 50 items to add");
        assert!(item_edit(item).is_some_and(|e| e.new_text.starts_with("ChildOne")), "the item inserts the tag: {:?}", item.text_edit);
    });
    r.check("the items to add come last", || {
        let i = host(&mut hosts, "a");
        let (items, _) = offered_components(&mut session, &mut hosts[i].2, "HostA", "<Existing/><|");
        let sort = |label: &str| item_named(&items, label).map(|i| i.sort_text.clone().unwrap_or_else(|| i.label.clone())).unwrap_or_else(|| panic!("{label:?} is not offered"));
        assert!(sort("ChildOne") > sort("Existing"), "ChildOne {:?} is not after Existing {:?}", sort("ChildOne"), sort("Existing"));
    });
    r.check("not offered in the template of an Odoo class (an extension template)", || {
        let position = ext.set_marked(&mut session, "<templates>\n    <t t-inherit=\"web.Dialog\" t-inherit-mode=\"extension\">\n        <xpath expr=\"//div\" position=\"inside\">\n            <Chi|\n        </xpath>\n    </t>\n</templates>\n", &['|'])[0];
        let items = completions_at(&mut session, &ext, position);
        let added: Vec<&String> = items.iter().filter(|i| i.command.is_some()).map(|i| &i.label).collect();
        assert!(added.is_empty(), "components offered in an extension template: {added:?}");
    });
    r.check("not offered when the map is no object literal", || {
        let i = host(&mut hosts, "g");
        let (items, _) = offered_components(&mut session, &mut hosts[i].2, "HostG", "<Existing/><Chi|");
        assert!(item_named(&items, "ChildOne").is_none_or(|i| i.command.is_none()), "ChildOne is offered for a map that is a variable");
    });
    r.check("a name used in the JS file for something else is not offered, the others are", || {
        let i = host(&mut hosts, "h");
        let (items, _) = offered_components(&mut session, &mut hosts[i].2, "HostH", "<Existing/><Chi|");
        assert!(item_named(&items, "ChildTwo").is_none_or(|i| i.command.is_none()), "ChildTwo is offered, the file has another ChildTwo");
        assert!(item_named(&items, "ChildOne").is_some(), "ChildOne is not offered");
    });

    // — the edit of the command, whole files compared —
    let forms: [Form; 6] = [
        ("a", "an existing map of one entry: the import after the last import, the entry at the end", &[
            ("import { Existing } from \"./existing\";", "import { Existing } from \"./existing\";\nimport { ChildOne } from \"@module_mc/child/child_one\";"),
            ("static components = { Existing };", "static components = { Existing, ChildOne };"),
        ]),
        ("b", "an empty map", &[
            ("import { Existing } from \"./existing\";", "import { Existing } from \"./existing\";\nimport { ChildOne } from \"@module_mc/child/child_one\";"),
            ("static components = {};", "static components = { ChildOne };"),
        ]),
        ("c", "no map: the static field is added after the template", &[
            ("import { Existing } from \"./existing\";", "import { Existing } from \"./existing\";\nimport { ChildOne } from \"@module_mc/child/child_one\";"),
            ("    static template = \"module_mc.HostC\";\n", "    static template = \"module_mc.HostC\";\n    static components = { ChildOne };\n"),
        ]),
        ("d", "a map that spreads another", &[
            ("import { HostBase } from \"./host_base\";", "import { HostBase } from \"./host_base\";\nimport { ChildOne } from \"@module_mc/child/child_one\";"),
            ("static components = { ...HostBase.components };", "static components = { ...HostBase.components, ChildOne };"),
        ]),
        ("e", "a file that is already imported: its import gets the name, no second import", &[
            ("import { ChildTwo } from \"@module_mc/child/child_one\";", "import { ChildTwo, ChildOne } from \"@module_mc/child/child_one\";"),
            ("static components = { ChildTwo };", "static components = { ChildTwo, ChildOne };"),
        ]),
        ("f", "X.components = {...} after the class", &[
            ("import { Existing } from \"./existing\";", "import { Existing } from \"./existing\";\nimport { ChildOne } from \"@module_mc/child/child_one\";"),
            ("HostF.components = { Existing };", "HostF.components = { Existing, ChildOne };"),
        ]),
    ];
    for (k, label, replacements) in forms {
        r.check(format!("the command: {label}"), || {
            let i = host(&mut hosts, k);
            let class = format!("Host{}", k.to_uppercase());
            let (items, _) = offered_components(&mut session, &mut hosts[i].2, &class, "<Existing/><Chi|");
            let item = item_named(&items, "ChildOne").unwrap_or_else(|| panic!("ChildOne is not offered")).clone();
            let edit = run_command(&mut session, &outbox, &item);
            assert_files_after(&rig.root, &files, &edit, &[(&rel(&format!("host_{k}.js")), replacements)]);
        });
    }
    r.check("the server answers the command once more with the same edit (the text of the file has not changed)", || {
        let i = host(&mut hosts, "a");
        let (items, _) = offered_components(&mut session, &mut hosts[i].2, "HostA", "<Existing/><Chi|");
        let item = item_named(&items, "ChildOne").unwrap().clone();
        let first = run_command(&mut session, &outbox, &item);
        let second = run_command(&mut session, &outbox, &item);
        assert_eq!(first, second);
    });
    r.check("after the edit is applied the tag has a hover and a definition", || {
        let i = host(&mut hosts, "a");
        let (items, position) = offered_components(&mut session, &mut hosts[i].2, "HostA", "<Existing/><Chi|");
        let item = item_named(&items, "ChildOne").unwrap().clone();
        let edit = run_command(&mut session, &outbox, &item);
        let js_path = src("host_a.js");
        let js_text = apply_edits(hosts[i].1.text(), edit.get(&js_path).unwrap_or_else(|| panic!("no edit of {js_path}: {edit:?}")));
        hosts[i].1.set_text(&mut session, &js_text);
        let tag = item_edit(&item).unwrap_or_else(|| panic!("the item has no text edit"));
        let xml_text = apply_edits(hosts[i].2.text(), &[tag]);
        hosts[i].2.set_text(&mut session, &xml_text);
        let _ = position;
        let at = hosts[i].2.at("<|ChildOne");
        let hover = hover_at(&mut session, &hosts[i].2, at);
        assert!(hover.as_deref().is_some_and(|h| h.contains("ChildOne")), "hover on the new tag is {hover:?}");
        let found = definitions_at(&mut session, &hosts[i].2, at);
        assert!(found.iter().any(|(p, _)| p.ends_with("child/child_one.js")), "definition of the new tag: {found:?}");
        // and the component is no longer offered
        let (items, _) = offered_components(&mut session, &mut hosts[i].2, "HostA", "<Existing/><ChildOne/><Chi|");
        assert!(item_named(&items, "ChildOne").is_none_or(|i| i.command.is_none()), "ChildOne is offered again");
    });
    r.check("a client without workspace/applyEdit is not offered the items", || {
        session.sync_odoo.capabilities.workspace.as_mut().expect("capabilities").apply_edit = Some(false);
        let i = host(&mut hosts, "a");
        let (items, _) = offered_components(&mut session, &mut hosts[i].2, "HostA", "<Existing/><Chi|");
        let added: Vec<&String> = items.iter().filter(|i| i.command.as_ref().is_some_and(|c| c.command == "odooLs.addComponent")).map(|i| &i.label).collect();
        assert!(added.is_empty(), "a client without workspace/applyEdit is offered the command in {added:?}");
    });
    r.finish("missing component");
}

#[allow(dead_code)]
fn unused() {
    let _ = PARENT_JS;
}
