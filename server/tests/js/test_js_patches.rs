//! Package E of the JS work, steps 3 to 6 (docs/work/js-impl/DESIGN-E.md sections 1 to 4 and 7): the members that
//! `patch(X.prototype, {...})` adds to a class, the answers of the class copy where the real file knows nothing, patches
//! that come from a variable or a function, and the references of an added member.
//!
//! One test function per step, one server with TypeScript each (`TYPESCRIPT_COMMAND`, otherwise the test skips):
//!
//! * `test_patches_members_added`: step 3 (the types and places of added members in JS and templates, the module scope of
//!   completion, what a patch file keeps of today);
//! * `test_patches_ts_check`: step 3, the `@ts-check` row (no new error);
//! * `test_patches_fallback_to_the_copy`: step 4 (`super.`, values of `super.x()`, a broken file, typing sends no copy);
//! * `test_patches_from_variable_or_function`: step 5;
//! * `test_patches_references`: step 6.
//!
//! The addons are written into a temporary root: `module_pt_base` (the class `Parent`), `module_pt_patch` (depends on it:
//! the patch file, `Child extends Parent`, an extension template, a scratch class and template that the cases rewrite) and
//! `module_pt_other` (depends on `module_pt_base` only, patches `Parent` too). Nothing is written into an Odoo tree.
//!
//! A case reports all its failed checks together (`Report`). No location, edit or diagnostic may point into a generated
//! document (`__ols_` in its path).
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use assert_fs::TempDir;
use crossbeam_channel::Receiver;
use lsp_types::{Position, Range};
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::threads::{SessionInfo, ThreadMessage};
use odoo_ls_server::utils::PathSanitizer;

use crate::common;
use crate::js_owl_helpers::edit::*;
use crate::registry_support::{defs, offered, refs, site, span, labels, odoo_major, Offered, Rig};

// ————————————————————————————————————————————————— the addons ——————————————————————————————————————————————————

const BASE_MANIFEST: &str = "{
    'name': 'Module Pt Base',
    'version': '1.0',
    'depends': ['web'],
    'assets': {
        'web.assets_backend': ['module_pt_base/static/src/**/*'],
    },
    'installable': True,
}
";

const PATCH_MANIFEST: &str = "{
    'name': 'Module Pt Patch',
    'version': '1.0',
    'depends': ['module_pt_base'],
    'assets': {
        'web.assets_backend': ['module_pt_patch/static/src/**/*'],
    },
    'installable': True,
}
";

const OTHER_MANIFEST: &str = "{
    'name': 'Module Pt Other',
    'version': '1.0',
    'depends': ['module_pt_base'],
    'assets': {
        'web.assets_backend': ['module_pt_other/static/src/**/*'],
    },
    'installable': True,
}
";

pub(crate) const PARENT_JS: &str = "/** @odoo-module **/
import { Component } from \"@odoo/owl\";

export class Parent extends Component {
    static template = \"module_pt_base.Parent\";
    state = { count: 0 };

    setup() {
        this.base = 1;
    }

    /** @param {{ key: string }} ev */
    onKey(ev) {
        return ev.key;
    }

    async load(id) {
        return { id, ok: true };
    }

    describe() {
        return this.state.count;
    }
}
";

const PARENT_XML: &str = "<templates>
    <t t-name=\"module_pt_base.Parent\">
        <div class=\"o_parent\"><span t-out=\"this.state.count\"/></div>
    </t>
</templates>
";

fn base_scratch_js(body: &str) -> String {
    format!("/** @odoo-module **/
import {{ Parent }} from \"./parent\";

export class BaseScratch extends Parent {{
    peek() {{
{body}
    }}
}}
")
}

pub(crate) const PATCH_JS: &str = "/** @odoo-module **/
import { patch } from \"@web/core/utils/patch\";
import { Parent } from \"@module_pt_base/parent\";

patch(Parent.prototype, {
    setup() {
        super.setup(...arguments);
        this.extraState = { open: true };
    },
    onKey(ev) {
        return super.onKey(ev) ?? ev.key;
    },
    async load(id) {
        const res = await super.load(id);
        return res;
    },
    toggleExtra(x) {
        this.extraState.open = !this.extraState.open;
        return x;
    },
    pair(a, b) {
        return a + b;
    },
    get late() {
        return this.state.count;
    },
});
";

pub(crate) const CHILD_JS: &str = "/** @odoo-module **/
import { Parent } from \"@module_pt_base/parent\";

export class Child extends Parent {
    static template = \"module_pt_patch.Child\";

    setup() {
        super.setup();
    }

    peek() {
        return this.extraState.open;
    }

    again() {
        return this.toggleExtra(2) + this.late;
    }

    foreign() {
        return this.otherOnly();
    }
}
";

const SUB_JS: &str = "/** @odoo-module **/
import { Parent } from \"@module_pt_base/parent\";

export class Sub extends Parent {
    setup() {
        super.setup();
    }
}
";

const CHILD_XML: &str = "<templates>
    <t t-name=\"module_pt_patch.Child\">
        <div class=\"o_child\">
            <span class=\"o_child_state\" t-out=\"this.extraState.open\"/>
            <span class=\"o_child_late\" t-out=\"this.late\"/>
        </div>
    </t>
</templates>
";

const EXT_XML: &str = "<templates>
    <t t-inherit=\"module_pt_base.Parent\" t-inherit-mode=\"extension\">
        <xpath expr=\"//div\" position=\"inside\">
            <span class=\"o_ext\" t-out=\"this.extraState.open\"/>
            <button class=\"o_ext_button\" t-on-click=\"() => this.toggleExtra(1)\"/>
        </xpath>
    </t>
</templates>
";

fn scratch_js(body: &str) -> String {
    format!("/** @odoo-module **/
import {{ Parent }} from \"@module_pt_base/parent\";

export class Scratch extends Parent {{
    static template = \"module_pt_patch.Scratch\";

    peek() {{
{body}
    }}
}}
")
}

fn scratch_xml(body: &str) -> String {
    format!("<templates>\n    <t t-name=\"module_pt_patch.Scratch\">\n        <div class=\"o_scratch\">\n{body}\n        </div>\n    </t>\n</templates>\n")
}

const OTHER_PATCH_JS: &str = "/** @odoo-module **/
import { patch } from \"@web/core/utils/patch\";
import { Parent } from \"@module_pt_base/parent\";

patch(Parent.prototype, {
    otherOnly() {
        return 3;
    },
});
";

/// Step 5: the patch is a variable, or the result of a function of the same file
const VAR_PATCH_JS: &str = "/** @odoo-module **/
import { patch } from \"@web/core/utils/patch\";
import { Parent } from \"@module_pt_base/parent\";

const varPatch = {
    setup() {
        super.setup(...arguments);
        this.varState = { n: 1 };
    },
    varMethod(y) {
        return y;
    },
};
patch(Parent.prototype, varPatch);

function makePatch() {
    return {
        setup() {
            super.setup(...arguments);
            this.fnState = { m: \"s\" };
        },
        fnMethod(z) {
            return z;
        },
    };
}
patch(Parent.prototype, makePatch());
";

const USE_VARS_JS: &str = "/** @odoo-module **/
import { Parent } from \"@module_pt_base/parent\";

export class UseVars extends Parent {
    vars() {
        return this.varState.n + this.fnState.m.length;
    }

    calls() {
        return this.varMethod(1) + this.fnMethod(2);
    }
}
";

const CHECKED_JS: &str = "// @ts-check
import { Parent } from \"@module_pt_base/parent\";

export class Checked extends Parent {
    toggleExtra(x) {
        return x;
    }

    again() {
        return this.extraState;
    }
}
";

pub(crate) fn write_patch_fixture(root: &Path) {
    for (relative, content) in [
        ("module_pt_base/__manifest__.py", BASE_MANIFEST.to_string()),
        ("module_pt_base/__init__.py", String::new()),
        ("module_pt_base/static/src/parent.js", PARENT_JS.to_string()),
        ("module_pt_base/static/src/parent.xml", PARENT_XML.to_string()),
        ("module_pt_base/static/src/base_scratch.js", base_scratch_js("        return 1;")),
        ("module_pt_patch/__manifest__.py", PATCH_MANIFEST.to_string()),
        ("module_pt_patch/__init__.py", String::new()),
        ("module_pt_patch/static/src/parent_patch.js", PATCH_JS.to_string()),
        ("module_pt_patch/static/src/child.js", CHILD_JS.to_string()),
        ("module_pt_patch/static/src/child.xml", CHILD_XML.to_string()),
        ("module_pt_patch/static/src/ext.xml", EXT_XML.to_string()),
        ("module_pt_patch/static/src/sub.js", SUB_JS.to_string()),
        ("module_pt_patch/static/src/var_patch.js", VAR_PATCH_JS.to_string()),
        ("module_pt_patch/static/src/use_vars.js", USE_VARS_JS.to_string()),
        ("module_pt_patch/static/src/checked.js", CHECKED_JS.to_string()),
        ("module_pt_patch/static/src/scratch.js", scratch_js("        return 1;")),
        ("module_pt_patch/static/src/scratch.xml", scratch_xml("            <span/>")),
        ("module_pt_other/__manifest__.py", OTHER_MANIFEST.to_string()),
        ("module_pt_other/__init__.py", String::new()),
        ("module_pt_other/static/src/other_patch.js", OTHER_PATCH_JS.to_string()),
    ] {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

// ————————————————————————————————————————————————— the rig ————————————————————————————————————————————————————

/// The temporary root with the addons above and the TypeScript of `TYPESCRIPT_COMMAND`, or the proxy in front of it
/// that logs what the client sends. `None` (the test skips) without TypeScript.
pub(crate) fn rig(proxy: Option<&Path>) -> Option<Rig> {
    let Some(real) = common::typescript_command() else {
        eprintln!("skipping: set TYPESCRIPT_COMMAND to the tsc of TypeScript 7 to run it");
        return None;
    };
    let temp = TempDir::new().expect("temp addons root");
    let root = fs::canonicalize(temp.path()).unwrap();
    write_patch_fixture(&root);
    let typescript = match proxy {
        Some(dir) => Some(logging_proxy(dir, &real)),
        None => Some(real),
    };
    Some(Rig { _temp: temp, root, major: odoo_major(), typescript })
}

macro_rules! session {
    ($rig:ident, $odoo:ident, $session:ident, $events:ident) => {
        let _one = crate::test_typescript_bridge::one_at_a_time();
        let ($odoo, config) = $rig.server(false, &[]);
        let mut $odoo = $odoo;
        let ($session, $events) = $rig.session(&mut $odoo, config);
        let mut $session = $session;
        let $events: Receiver<ThreadMessage> = $events;
    };
}

/// A `tsc` in front of the real one: it passes everything on and logs each message of the client, one JSON line each,
/// in `received.jsonl` next to it (method, uri of the document, and the texts of the changes).
const PROXY: &str = r#"#!/usr/bin/env python3
import json, os, subprocess, sys, threading
here = os.path.dirname(os.path.abspath(__file__))
real = open(os.path.join(here, "real")).read().strip()
log = open(os.path.join(here, "received.jsonl"), "a", buffering=1)
child = subprocess.Popen([real] + sys.argv[1:], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
def pump():
    while True:
        data = child.stdout.read1(65536)
        if not data:
            break
        sys.stdout.buffer.write(data)
        sys.stdout.buffer.flush()
threading.Thread(target=pump, daemon=True).start()
stdin = sys.stdin.buffer
while True:
    header = b""
    length = None
    while True:
        line = stdin.readline()
        if not line:
            child.stdin.close()
            child.wait()
            sys.exit(0)
        header += line
        if line.strip() == b"":
            break
        key, value = line.split(b":", 1)
        if key.lower() == b"content-length":
            length = int(value)
    body = stdin.read(length)
    try:
        message = json.loads(body)
        params = message.get("params") or {}
        document = params.get("textDocument") or {}
        entry = {"method": message.get("method"), "uri": document.get("uri")}
        if "text" in document:
            entry["text"] = document["text"]
        if "contentChanges" in params:
            entry["changes"] = params["contentChanges"]
        if message.get("method") == "workspace/didChangeWatchedFiles":
            entry["uris"] = [c.get("uri") for c in params.get("changes", [])]
        log.write(json.dumps(entry) + "\n")
    except Exception:
        pass
    child.stdin.write(header + body)
    child.stdin.flush()
"#;

#[cfg(unix)]
fn logging_proxy(dir: &Path, real: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("logging-tsc");
    fs::write(&path, PROXY).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(dir.join("real"), real).unwrap();
    path.sanitize()
}

#[cfg(not(unix))]
fn logging_proxy(_dir: &Path, real: &str) -> String {
    real.to_string()
}

fn log_of(dir: &Path) -> Vec<serde_json::Value> {
    fs::read_to_string(dir.join("received.jsonl")).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// The messages of the client about a document whose uri holds `document`, in order
fn about(log: &[serde_json::Value], document: &str) -> Vec<serde_json::Value> {
    log.iter().filter(|m| m["uri"].as_str().is_some_and(|u| u.contains(document))).cloned().collect()
}

type Tok = (u32, u32, u32, u32);

fn settle() {
    std::thread::sleep(Duration::from_millis(700));
}

// ————————————————————————————————————————————————— the world ——————————————————————————————————————————————————

pub(crate) struct World {
    pub(crate) parent: Doc,
    pub(crate) base_scratch: Doc,
    pub(crate) patch: Doc,
    pub(crate) child: Doc,
    pub(crate) child_xml: Doc,
    pub(crate) ext: Doc,
    pub(crate) scratch: Doc,
    pub(crate) scratch_xml: Doc,
    pub(crate) other: Doc,
    /// never opened
    pub(crate) sub: Doc,
}

impl World {
    pub(crate) fn open(session: &mut SessionInfo, rig: &Rig) -> World {
        let src = |module: &str, name: &str| rig.path(&format!("{module}/static/src/{name}"));
        World {
            parent: Doc::open(session, &src("module_pt_base", "parent.js")),
            base_scratch: Doc::open(session, &src("module_pt_base", "base_scratch.js")),
            patch: Doc::open(session, &src("module_pt_patch", "parent_patch.js")),
            child: Doc::open(session, &src("module_pt_patch", "child.js")),
            child_xml: Doc::open(session, &src("module_pt_patch", "child.xml")),
            ext: Doc::open(session, &src("module_pt_patch", "ext.xml")),
            scratch: Doc::open(session, &src("module_pt_patch", "scratch.js")),
            scratch_xml: Doc::open(session, &src("module_pt_patch", "scratch.xml")),
            other: Doc::open(session, &src("module_pt_other", "other_patch.js")),
            sub: Doc::unopened(&src("module_pt_patch", "sub.js")),
        }
    }
}

// ————————————————————————————————————————————— what every case shares —————————————————————————————————————————

pub(crate) fn has(items: &[Offered], name: &str) -> bool {
    items.iter().any(|i| i.label == name || i.label == format!(".{name}") || i.label == format!("{name}?"))
}

#[track_caller]
pub(crate) fn offers(items: &[Offered], names: &[&str]) {
    let missing: Vec<&&str> = names.iter().filter(|n| !has(items, n)).collect();
    assert!(missing.is_empty(), "completion lacks {missing:?}, offers {} items: {:?}", items.len(), &labels(items)[..items.len().min(40)]);
}

#[track_caller]
pub(crate) fn offers_not(items: &[Offered], names: &[&str]) {
    let offered: Vec<&&str> = names.iter().filter(|n| has(items, n)).collect();
    assert!(offered.is_empty(), "completion offers {offered:?} ({} items)", items.len());
}

/// No name of a generated document in the list
#[track_caller]
pub(crate) fn clean(items: &[Offered]) {
    let artifacts: Vec<&str> = labels(items).into_iter().filter(|l| l.contains("__ols_")).collect();
    assert!(artifacts.is_empty(), "names of a generated document are offered: {artifacts:?}");
}

/// No path of a generated document
#[track_caller]
pub(crate) fn no_generated<T: std::fmt::Debug>(paths: &[String], found: T) {
    let leaked: Vec<&String> = paths.iter().filter(|p| p.contains("__ols_") || p.contains("odoo-ls.members") || p.contains(".d.ts")).collect();
    assert!(leaked.is_empty(), "a generated document leaked: {found:?}");
}

/// Definition lands on the line of `snippet` in `target`, and nowhere in a generated document
#[track_caller]
pub(crate) fn defs_at_line(session: &mut SessionInfo, doc: &Doc, position: Position, target: &Doc, snippet: &str) {
    let found = definitions_at(session, doc, position);
    let paths: Vec<String> = found.iter().map(|(p, _)| p.clone()).collect();
    no_generated(&paths, &found);
    let expected = (target.path.clone(), target.at(snippet).line);
    assert!(found.contains(&expected), "definition at {position:?} of {} is {found:?}, expected {expected:?} ({snippet:?})", doc.path);
}

/// Hover at `position` holds every word of `words`
#[track_caller]
pub(crate) fn hover_has(session: &mut SessionInfo, doc: &Doc, position: Position, words: &[&str]) {
    let hover = hover_at(session, doc, position);
    let text = hover.unwrap_or_else(|| panic!("no hover at {position:?} of {}", doc.path));
    let missing: Vec<&&str> = words.iter().filter(|w| !text.contains(**w)).collect();
    assert!(missing.is_empty(), "hover at {position:?} of {} lacks {missing:?}: {text:?}", doc.path);
    assert!(!text.contains("__ols_"), "hover names a generated document: {text:?}");
}

/// The doc holds `text` (with the caret `|`), the items offered at the caret
fn complete(session: &mut SessionInfo, doc: &mut Doc, text: &str) -> Vec<Offered> {
    let position = doc.set_marked(session, text, &['|'])[0];
    offered(session, doc, position)
}

/// The labels of the entries that TypeScript gave (a method, function, property or field), not the words of the file
fn real_entries(session: &mut SessionInfo, doc: &Doc, position: Position) -> Vec<String> {
    use lsp_types::CompletionItemKind as K;
    completions_at(session, doc, position).into_iter().filter(|i| matches!(i.kind, Some(K::METHOD | K::FUNCTION | K::PROPERTY | K::FIELD))).map(|i| i.label).collect()
}

/// The text of the patch file with `from` replaced by `to` (`from` must occur once)
fn patch_with(from: &str, to: &str) -> String {
    assert_eq!(PATCH_JS.matches(from).count(), 1, "{from:?} must occur once in the patch file");
    PATCH_JS.replacen(from, to, 1)
}

/// The server's own tokens, outline and diagnostics of the patch file, and the diagnostics of TypeScript, as they are
/// today (probed on the base): what a patch file must keep.
const PATCH_OUTLINE: &[&str] = &["setup", "open", "onKey", "load", "res", "toggleExtra", "pair", "late"];
/// `(line, column, type, modifiers)` of the 25 tokens the patch file had before added members were typed (the same file with
/// `ts_check`, where the members document is empty, gives exactly these)
const PATCH_TOKENS_BEFORE: [(u32, u32, u32, u32); 25] = [
    (4, 0, 10, 0), (4, 6, 0, 0), (5, 4, 11, 1), (7, 28, 9, 1), (9, 4, 11, 1), (9, 10, 6, 1), (10, 27, 6, 0), (10, 34, 6, 0),
    (10, 37, 9, 0), (12, 10, 11, 5), (12, 15, 6, 1), (13, 14, 7, 41), (13, 37, 6, 0), (14, 15, 7, 40), (16, 4, 11, 1),
    (16, 16, 6, 1), (18, 15, 6, 0), (20, 4, 11, 1), (20, 9, 6, 1), (20, 12, 6, 1), (21, 15, 6, 0), (21, 19, 6, 0),
    (23, 8, 9, 1), (24, 20, 9, 0), (24, 26, 9, 0),
];
/// The five tokens that are new: `this.extraState` (3) and `.open` of it (2), members the patch adds, now typed: properties
const PATCH_TOKENS_TYPED: [(u32, u32, u32, u32); 5] = [(7, 13, 9, 0), (17, 13, 9, 0), (17, 24, 9, 0), (17, 37, 9, 0), (17, 48, 9, 0)];

/// `(line, column, length, type, modifiers)` of each semantic token of the file, decoded
fn tokens_of(session: &mut SessionInfo, doc: &Doc) -> Vec<(u32, u32, u32, u32, u32)> {
    let uri = odoo_ls_server::core::file_mgr::FileMgr::pathname2uri(&doc.path);
    let answer = Odoo::handle_semantic_tokens(session, lsp_types::SemanticTokensParams {
        text_document: lsp_types::TextDocumentIdentifier { uri },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    });
    let Ok(Some(lsp_types::SemanticTokensResult::Tokens(tokens))) = answer else { return vec![] };
    let (mut line, mut column) = (0, 0);
    tokens.data.iter().map(|t| {
        line += t.delta_line;
        column = if t.delta_line == 0 { column + t.delta_start } else { t.delta_start };
        (line, column, t.length, t.token_type, t.token_modifiers_bitset)
    }).collect()
}

/// The text of a token of `doc`, with its place
fn token_texts(doc: &Doc, tokens: &[(u32, u32, u32, u32, u32)]) -> Vec<String> {
    let lines: Vec<&str> = doc.text().lines().collect();
    tokens.iter().map(|(l, c, n, t, m)| {
        let text: String = lines[*l as usize].encode_utf16().skip(*c as usize).take(*n as usize).collect::<Vec<u16>>().pipe_string();
        format!("{l}:{c} {text} type={t} mods={m}")
    }).collect()
}

trait PipeString {
    fn pipe_string(self) -> String;
}

impl PipeString for Vec<u16> {
    fn pipe_string(self) -> String {
        String::from_utf16_lossy(&self)
    }
}

// ————————————————————————————————————————————— step 3: members added ——————————————————————————————————————————

#[test]
/// Step 3: a member added by `patch()` is typed and has a place in the patch file, in a subclass, in the extension template
/// and the template of the subclass; the third addon's member is offered nowhere outside its own closure, but hover and
/// definition name its module; what a patch file has today stays.
fn test_patches_members_added() {
    let Some(rig) = rig(None) else { return };
    session!(rig, odoo, session, events);
    let mut w = World::open(&mut session, &rig);
    let mut r = Report::default();

    // — types and places —
    r.check("template: this.extraState.open is a boolean", || {
        hover_has(&mut session, &w.ext, w.ext.at("t-out=\"this.extraState.|open|\""), &["boolean"]);
        hover_has(&mut session, &w.ext, w.ext.at("t-out=\"this.|extraState|.open\""), &["open", "boolean"]);
    });
    r.check("template of the subclass: this.extraState.open is a boolean", || {
        hover_has(&mut session, &w.child_xml, w.child_xml.at("t-out=\"this.extraState.|open|\""), &["boolean"]);
    });
    r.check("subclass in JS: this.extraState.open is a boolean", || {
        hover_has(&mut session, &w.child, w.child.at("this.extraState.|open|;"), &["boolean"]);
    });
    r.check("definition of an assigned member is the assignment in the patch file, from the template", || {
        defs_at_line(&mut session, &w.ext, w.ext.at("t-out=\"this.|extraState|.open\""), &w.patch, "this.|extraState = { open: true }");
        defs_at_line(&mut session, &w.child_xml, w.child_xml.at("t-out=\"this.|extraState|.open\""), &w.patch, "this.|extraState = { open: true }");
    });
    r.check("definition of an assigned member is the assignment in the patch file, from the subclass", || {
        defs_at_line(&mut session, &w.child, w.child.at("this.|extraState|.open;"), &w.patch, "this.|extraState = { open: true }");
    });
    r.check("definition of an added method and an added getter is their place in the patch file", || {
        defs_at_line(&mut session, &w.child, w.child.at("this.|toggleExtra|(2)"), &w.patch, "|toggleExtra|(x) {");
        defs_at_line(&mut session, &w.child, w.child.at("this.|late|;"), &w.patch, "get |late|() {");
        defs_at_line(&mut session, &w.ext, w.ext.at("() => this.|toggleExtra|(1)"), &w.patch, "|toggleExtra|(x) {");
        defs_at_line(&mut session, &w.child_xml, w.child_xml.at("t-out=\"this.|late|\""), &w.patch, "get |late|() {");
    });
    r.check("hover of an added member names the module that adds it", || {
        hover_has(&mut session, &w.child, w.child.at("this.|toggleExtra|(2)"), &["toggleExtra", "module_pt_patch"]);
        hover_has(&mut session, &w.child, w.child.at("this.|extraState|.open;"), &["module_pt_patch"]);
    });

    // — completion —
    r.check("this. in the subclass lists what the patch adds, the class has and the base adds nothing of", || {
        let items = complete(&mut session, &mut w.scratch, &scratch_js("        this.|"));
        offers(&items, &["extraState", "toggleExtra", "late", "pair", "state", "base", "onKey", "load", "describe"]);
        clean(&items);
    });
    r.check("this. in the template of the subclass lists the same", || {
        let items = complete(&mut session, &mut w.scratch_xml, &scratch_xml("            <span t-out=\"this.|\"/>"));
        offers(&items, &["extraState", "toggleExtra", "late", "state", "onKey"]);
        clean(&items);
    });
    r.check("a member added by a module outside the closure is not offered", || {
        let items = complete(&mut session, &mut w.scratch, &scratch_js("        this.|"));
        offers_not(&items, &["otherOnly"]);
        let items = complete(&mut session, &mut w.scratch_xml, &scratch_xml("            <span t-out=\"this.|\"/>"));
        offers_not(&items, &["otherOnly"]);
    });
    r.check("members added by modules that depend on the class's module are not offered in its own file", || {
        let items = complete(&mut session, &mut w.base_scratch, &base_scratch_js("        this.|"));
        offers(&items, &["state", "base", "onKey", "load", "describe"]);
        offers_not(&items, &["extraState", "toggleExtra", "late", "pair", "otherOnly"]);
        clean(&items);
    });
    r.check("in the patch file, a new method sees the class and the members the patch adds", || {
        let items = complete(&mut session, &mut w.patch, &patch_with("    pair(a, b) {", "    fresh() {\n        this.|\n    },\n    pair(a, b) {"));
        offers(&items, &["state", "extraState", "toggleExtra", "base"]);
        clean(&items);
        w.patch.reset(&mut session);
    });
    r.check("hover and definition name the module that is outside the closure", || {
        // not offered, but known: the module is named, the place is the patch of that module
        hover_has(&mut session, &w.child, w.child.at("this.|otherOnly|()"), &["otherOnly", "module_pt_other"]);
        defs_at_line(&mut session, &w.child, w.child.at("this.|otherOnly|()"), &w.other, "|otherOnly|() {");
    });

    // — what a patch file has today —
    r.check("the parameter of an overridden method keeps the type of the base method", || {
        w.patch.reset(&mut session);
        hover_has(&mut session, &w.patch, w.patch.at("super.onKey(ev) ?? ev.|key|;"), &["key", "string"]);
    });
    r.check("the names a patch can override are offered in the literal", || {
        let items = complete(&mut session, &mut w.patch, &patch_with("    pair(a, b) {", "    |\n    pair(a, b) {"));
        offers(&items, &["setup", "onKey", "load", "describe"]);
        clean(&items);
        w.patch.reset(&mut session);
    });
    r.check("tokens, outline and diagnostics of the patch file are those of the base", || {
        w.patch.reset(&mut session);
        let tokens = token_count(&mut session, &w.patch);
        let all: Vec<Tok> = tokens_of(&mut session, &w.patch).into_iter().map(|(l, c, _, t, m)| (l, c, t, m)).collect();
        let (typed, kept): (Vec<Tok>, Vec<Tok>) = all.iter().copied().partition(|t| PATCH_TOKENS_TYPED.contains(t));
        assert_eq!(kept, PATCH_TOKENS_BEFORE.to_vec(), "the tokens the patch file had before must be unchanged");
        assert_eq!(typed.len(), PATCH_TOKENS_TYPED.len(), "tokens of added members that became typed: {typed:?}");
        // TypeScript 7.0 lists the names a file imports in its outline, 7.1 does not: compare without them
        let imported: Vec<String> = PATCH_JS.lines().filter(|l| l.starts_with("import {")).flat_map(|l| l.trim_start_matches("import {").split('}').next().unwrap_or("").split(',').map(|n| n.trim().to_string()).collect::<Vec<_>>()).filter(|n| !n.is_empty()).collect();
        let names: Vec<String> = outline(&mut session, &w.patch).into_iter().filter(|n| !imported.contains(n)).collect();
        let ours: Vec<String> = diagnostics_of(&mut session, &w.patch.path).iter().map(code_of).collect();
        eprintln!("BASELINE patch file: tokens={tokens} outline={names:?} diagnostics={ours:?}");
                assert_eq!(names, PATCH_OUTLINE, "outline of the patch file");
        assert!(ours.is_empty(), "diagnostics of the server on the patch file: {ours:?}");
        // the same again after an edit and back: the copy must change nothing the client sees
        w.patch.set_text(&mut session, &format!("{}// typed\n", PATCH_JS));
        w.patch.reset(&mut session);
        assert_eq!(token_count(&mut session, &w.patch), tokens, "tokens changed after an edit and back");
        let again: Vec<String> = outline(&mut session, &w.patch).into_iter().filter(|n| !imported.contains(n)).collect();
        assert_eq!(again, names, "outline changed after an edit and back");
    });
    r.check("nothing of ours, and no generated document, among the diagnostics TypeScript pushes", || {
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut files: Vec<String> = vec![];
        let mut on_patch: Vec<String> = vec![];
        while Instant::now() < deadline {
            if let Ok(ThreadMessage::TsServerDiagnostics(message)) = events.recv_timeout(Duration::from_millis(200)) {
                files.push(message.file.clone());
                if message.file == w.patch.path {
                    // every publish replaces the one before: only the last one is what the client shows
                    on_patch = message.diagnostics.iter().map(|d| format!("{}:{}", d.range.start.line, d.message)).collect();
                }
                Odoo::handle_tsserver_new_diagnostics(&mut session, message);
            }
        }
        no_generated(&files, &files);
        assert!(on_patch.is_empty(), "TypeScript reports on the patch file: {on_patch:?}");
    });
    r.finish("members added by patch()");
}

#[test]
/// Step 3, the `@ts-check` row: with `ts_check` a class that overrides a member the patch adds gets no new error (the
/// members document is empty then).
fn test_patches_ts_check() {
    let Some(rig) = rig(None) else { return };
    let _one = crate::test_typescript_bridge::one_at_a_time();
    let (mut odoo, mut config) = rig.server(false, &[]);
    config.set_bool(ConfigKey::TsCheck, true);
    let (mut session, events) = rig.session(&mut odoo, config);
    let _patch = Doc::open(&mut session, &rig.path("module_pt_patch/static/src/parent_patch.js"));
    let checked = Doc::open(&mut session, &rig.path("module_pt_patch/static/src/checked.js"));
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut found: Vec<(u32, String)> = vec![];
    let mut files: Vec<String> = vec![];
    while Instant::now() < deadline {
        if let Ok(ThreadMessage::TsServerDiagnostics(message)) = events.recv_timeout(Duration::from_millis(200)) {
            files.push(message.file.clone());
            if message.file == checked.path {
                found.extend(message.diagnostics.iter().map(|d| (d.range.start.line, d.message.clone())));
            }
            Odoo::handle_tsserver_new_diagnostics(&mut session, message);
        }
    }
    let mut r = Report::default();
    r.check("no error about the members the patch adds (TS2425, an override of them)", || {
        let about_added: Vec<&(u32, String)> = found.iter().filter(|(_, m)| m.contains("toggleExtra") || m.contains("defines instance member")).collect();
        assert!(about_added.is_empty(), "errors in the ts-check file: {about_added:?}");
    });
    r.check("no diagnostic of a generated document", || no_generated(&files, &files));
    r.finish("ts_check");
}

// ————————————————————————————————————————————— step 4: the copy ——————————————————————————————————————————————

/// `super.` of the setup of the patch file: `after` is the text that follows it
fn with_super(after: &str) -> String {
    patch_with("        super.setup(...arguments);\n        this.extraState = { open: true };\n", &format!("        this.extraState = {{ open: true }};\n        super.{after}\n"))
}

/// The broken file: three lines added above, and the end of the file cut inside the getter
fn broken(patch: &str) -> String {
    let cut = "    get late() {\n        return this.state.count;\n    },\n});\n";
    assert!(patch.contains(cut));
    patch.replace(cut, "    get late() {\n        return this.state.co\n").replacen("import { Parent }", "// one\n// two\n// three\nimport { Parent }", 1)
}

#[test]
/// Step 4: where the real file knows nothing (`super.`, the value of `super.x()`), the copy answers at the same position,
/// also in a broken file with lines added above; typing in a method body sends no copy to TypeScript.
fn test_patches_fallback_to_the_copy() {
    let proxy_dir = TempDir::new().unwrap();
    let Some(rig) = rig(Some(proxy_dir.path())) else { return };
    session!(rig, odoo, session, events);
    let _ = &events;
    let mut w = World::open(&mut session, &rig);
    let dir = proxy_dir.path();
    settle();
    let mut r = Report::default();

    r.check("super.setup goes to the base class", || {
        defs_at_line(&mut session, &w.patch, w.patch.at("super.|setup|(...arguments)"), &w.parent, "    |setup|() {");
    });
    r.check("super.onKey and super.load go to the base class", || {
        defs_at_line(&mut session, &w.patch, w.patch.at("super.|onKey|(ev)"), &w.parent, "    |onKey|(ev) {");
        defs_at_line(&mut session, &w.patch, w.patch.at("await super.|load|(id)"), &w.parent, "    async |load|(id) {");
    });
    r.check("hover of super.setup names the base method", || {
        hover_has(&mut session, &w.patch, w.patch.at("super.|setup|(...arguments)"), &["setup"]);
    });
    r.check("super. lists the methods of the base class, with a semicolon after it", || {
        let items = complete(&mut session, &mut w.patch, &with_super("|;"));
        offers(&items, &["setup", "onKey", "load", "describe"]);
        clean(&items);
    });
    r.check("super. lists the methods of the base class, with nothing after it", || {
        let items = complete(&mut session, &mut w.patch, &with_super("|"));
        offers(&items, &["setup", "onKey", "load", "describe"]);
        clean(&items);
    });
    r.check("the value of an awaited super.load() is typed", || {
        w.patch.reset(&mut session);
        hover_has(&mut session, &w.patch, w.patch.at("const |res| = await super.load(id)"), &["id", "ok"]);
    });
    r.check("res. offers the members of the value", || {
        let items = complete(&mut session, &mut w.patch, &patch_with("        return res;", "        res.|\n        return res;"));
        offers(&items, &["id", "ok"]);
        clean(&items);
        w.patch.reset(&mut session);
    });
    r.check("a broken file with three lines added above: super.setup still goes to the base class", || {
        let text = broken(PATCH_JS);
        w.patch.set_text(&mut session, &text);
        defs_at_line(&mut session, &w.patch, w.patch.at("super.|setup|(...arguments)"), &w.parent, "    |setup|() {");
        defs_at_line(&mut session, &w.patch, w.patch.at("await super.|load|(id)"), &w.parent, "    async |load|(id) {");
    });
    r.check("a broken file with three lines added above: the value of super.load() is still typed", || {
        hover_has(&mut session, &w.patch, w.patch.at("const |res| = await super.load(id)"), &["id", "ok"]);
    });
    r.check("a broken file with three lines added above: super. still lists the methods", || {
        let items = complete(&mut session, &mut w.patch, &broken(&with_super("|")));
        offers(&items, &["setup", "onKey", "load", "describe"]);
        clean(&items);
    });
    r.check("a broken file: this. in the patch still has the members the patch added", || {
        let text = broken(&patch_with("    pair(a, b) {", "    fresh() {\n        this.|\n    },\n    pair(a, b) {"));
        let items = complete(&mut session, &mut w.patch, &text);
        offers(&items, &["state", "extraState", "toggleExtra"]);
        clean(&items);
    });
    w.patch.reset(&mut session);
    settle();

    // typing in a method body: the copy is not sent; the members document is not sent either
    let copies = |dir: &Path| about(&log_of(dir), "__ols_class__").len();
    let members = |dir: &Path| about(&log_of(dir), "odoo-ls.members").len();
    // a request that reads the copy has been answered above: it is on TypeScript's side now
    let (copies_before, members_before) = (copies(dir), members(dir));
    let mut typed: Vec<Position> = vec![];
    for round in 0..4 {
        let text = patch_with("        return x;\n", &format!("        const typed{round} = this.|;\n        return x;\n"));
        typed.push(w.patch.set_marked(&mut session, &text, &['|'])[0]);
        let _ = labels_at(&mut session, &w.patch, typed[round]);
    }
    settle();
    r.check("typing in a method body, with completion on this., sends no class copy", || {
        let sent = about(&log_of(dir), "__ols_class__");
        assert_eq!(sent.len(), copies_before, "messages about the class copy while typing: {:?}", &sent[copies_before.min(sent.len())..]);
    });
    r.check("typing in a method body sends no members document", || {
        let sent = about(&log_of(dir), "odoo-ls.members");
        assert_eq!(sent.len(), members_before, "messages about the members document while typing: {:?}", &sent[members_before.min(sent.len())..]);
    });
    r.check("typing in a method body: this. still has the members of the patch", || {
        let items = offered(&mut session, &w.patch, typed[3]);
        offers(&items, &["state", "extraState"]);
    });
    r.finish("the copy as a fallback");
}

// ————————————————————————————————————————————— step 5: variable and function ————————————————————————————————

#[test]
/// Step 5: `patch(X.prototype, patchVar)` and `patch(X.prototype, makePatch())` in the same file give the class the same
/// members, and `super.` works in them, as in a literal.
fn test_patches_from_variable_or_function() {
    let Some(rig) = rig(None) else { return };
    session!(rig, odoo, session, events);
    let _ = &events;
    let mut w = World::open(&mut session, &rig);
    let var_patch = Doc::open(&mut session, &rig.path("module_pt_patch/static/src/var_patch.js"));
    let use_vars = Doc::open(&mut session, &rig.path("module_pt_patch/static/src/use_vars.js"));
    let mut var_patch = var_patch;
    let mut r = Report::default();

    r.check("a member of a patch that is a variable is typed in a subclass", || {
        hover_has(&mut session, &use_vars, use_vars.at("this.varState.|n|"), &["number"]);
        hover_has(&mut session, &use_vars, use_vars.at("this.|varState|.n"), &["module_pt_patch"]);
    });
    r.check("a member of a patch that is a function result is typed in a subclass", || {
        hover_has(&mut session, &use_vars, use_vars.at("this.fnState.|m|.length"), &["string"]);
    });
    r.check("definitions are the places in the patch file", || {
        defs_at_line(&mut session, &use_vars, use_vars.at("this.|varState|.n"), &var_patch, "this.|varState = { n: 1 }");
        defs_at_line(&mut session, &use_vars, use_vars.at("this.|varMethod|(1)"), &var_patch, "|varMethod|(y) {");
        defs_at_line(&mut session, &use_vars, use_vars.at("this.|fnState|.m"), &var_patch, "this.|fnState = { m: ");
        defs_at_line(&mut session, &use_vars, use_vars.at("this.|fnMethod|(2)"), &var_patch, "|fnMethod|(z) {");
    });
    r.check("this. in a subclass and in the template lists them, not the member of the other module", || {
        let items = complete(&mut session, &mut w.scratch, &scratch_js("        this.|"));
        offers(&items, &["varState", "varMethod", "fnState", "fnMethod", "extraState", "toggleExtra"]);
        offers_not(&items, &["otherOnly"]);
        clean(&items);
        let items = complete(&mut session, &mut w.scratch_xml, &scratch_xml("            <span t-out=\"this.|\"/>"));
        offers(&items, &["varState", "varMethod", "fnState", "fnMethod"]);
        clean(&items);
    });
    r.check("super.setup in both goes to the base class", || {
        defs_at_line(&mut session, &var_patch, var_patch.at("super.|setup|(...arguments);\n        this.varState"), &w.parent, "    |setup|() {");
        defs_at_line(&mut session, &var_patch, var_patch.at("super.|setup|(...arguments);\n            this.fnState"), &w.parent, "    |setup|() {");
    });
    r.check("super. lists the methods of the base class in both", || {
        let text = VAR_PATCH_JS.replacen("        super.setup(...arguments);\n        this.varState", "        super.|\n        this.varState", 1);
        let items = complete(&mut session, &mut var_patch, &text);
        offers(&items, &["setup", "onKey", "load", "describe"]);
        clean(&items);
        let text = VAR_PATCH_JS.replacen("            super.setup(...arguments);\n            this.fnState", "            super.|\n            this.fnState", 1);
        let items = complete(&mut session, &mut var_patch, &text);
        offers(&items, &["setup", "onKey", "load", "describe"]);
        clean(&items);
        var_patch.reset(&mut session);
    });
    r.check("this. in a method of the variable patch sees the class and its own additions", || {
        let text = VAR_PATCH_JS.replacen("    varMethod(y) {", "    fresh() {\n        this.|\n    },\n    varMethod(y) {", 1);
        let items = complete(&mut session, &mut var_patch, &text);
        offers(&items, &["state", "varState", "varMethod"]);
        clean(&items);
        var_patch.reset(&mut session);
    });
    r.check("three lines added above the patch: the places stay right", || {
        let text = VAR_PATCH_JS.replacen("const varPatch", "// one\n// two\n// three\nconst varPatch", 1);
        var_patch.set_text(&mut session, &text);
        defs_at_line(&mut session, &var_patch, var_patch.at("super.|setup|(...arguments);\n        this.varState"), &w.parent, "    |setup|() {");
        defs_at_line(&mut session, &use_vars, use_vars.at("this.|varState|.n"), &var_patch, "this.|varState = { n: 1 }");
        var_patch.reset(&mut session);
    });
    r.finish("patches from a variable or a function");
}

// ————————————————————————————————————————————— step 6: references ———————————————————————————————————————————

#[track_caller]
fn no_generated_refs(found: &[(String, Range)]) {
    let paths: Vec<String> = found.iter().map(|(p, _)| p.clone()).collect();
    no_generated(&paths, found);
}

#[test]
/// Step 6: the references of an added member are the same from its patch, from a subclass and from a template, include
/// the assignment, and point nowhere into a generated document; those of `load` include `super.load`.
fn test_patches_references() {
    let Some(rig) = rig(None) else { return };
    session!(rig, odoo, session, events);
    let _ = &events;
    let w = World::open(&mut session, &rig);
    let mut r = Report::default();

    let checked = Doc::unopened(&rig.path("module_pt_patch/static/src/checked.js"));
    let toggle = vec![
        site(&checked, "|toggleExtra|(x) {"),
        site(&w.patch, "|toggleExtra|(x) {"),
        site(&w.child, "this.|toggleExtra|(2)"),
        site(&w.ext, "() => this.|toggleExtra|(1)"),
    ];
    let state = vec![
        site(&w.patch, "this.|extraState| = { open: true }"),
        site(&w.patch, "this.|extraState|.open = !"),
        site(&w.patch, "!this.|extraState|.open"),
        site(&w.child, "this.|extraState|.open;"),
        site(&w.ext, "t-out=\"this.|extraState|.open\""),
        site(&w.child_xml, "t-out=\"this.|extraState|.open\""),
        site(&checked, "this.|extraState|;"),
    ];
    let late = vec![
        site(&w.patch, "get |late|() {"),
        site(&w.child, "this.|late|;"),
        site(&w.child_xml, "t-out=\"this.|late|\""),
    ];
    for (name, expected, origins) in [
        ("toggleExtra", &toggle, vec![(&w.patch, "|toggleExtra|(x) {"), (&w.child, "this.|toggleExtra|(2)"), (&w.ext, "() => this.|toggleExtra|(1)")]),
        ("extraState", &state, vec![(&w.patch, "this.|extraState| = { open: true }"), (&w.child, "this.|extraState|.open;"), (&w.ext, "t-out=\"this.|extraState|.open\""), (&w.child_xml, "t-out=\"this.|extraState|.open\"")]),
        ("late", &late, vec![(&w.patch, "get |late|() {"), (&w.child, "this.|late|;"), (&w.child_xml, "t-out=\"this.|late|\"")]),
    ] {
        for (doc, snippet) in origins {
            r.check(format!("references of {name} from {}", doc.path.rsplit('/').next().unwrap()), || {
                let position = crate::registry_support::cursor(doc, snippet);
                let found = refs(&mut session, doc, position);
                no_generated_refs(&found);
                let mut expected = expected.to_vec();
                expected.sort_by_key(|(p, range)| (p.clone(), range.start.line, range.start.character));
                assert_eq!(found, expected, "references of {name} from {snippet:?}");
            });
        }
    }
    r.check("the references of load include super.load of the patch and the declaration", || {
        let found = refs(&mut session, &w.parent, crate::registry_support::cursor(&w.parent, "async |load|(id)"));
        no_generated_refs(&found);
        for wanted in [site(&w.parent, "async |load|(id)"), site(&w.patch, "await super.|load|(id)")] {
            assert!(found.contains(&wanted), "references of load lack {wanted:?}: {found:?}");
        }
    });
    r.check("the references of load from super.load are the same", || {
        let found = refs(&mut session, &w.patch, crate::registry_support::cursor(&w.patch, "await super.|load|(id)"));
        no_generated_refs(&found);
        for wanted in [site(&w.parent, "async |load|(id)"), site(&w.patch, "await super.|load|(id)")] {
            assert!(found.contains(&wanted), "references of load from super.load lack {wanted:?}: {found:?}");
        }
    });
    r.check("an added member's text is a range of the real file, not of a copy (same line of the patch file)", || {
        let found = refs(&mut session, &w.child, crate::registry_support::cursor(&w.child, "this.|toggleExtra|(2)"));
        let range = span(&w.patch, "|toggleExtra|(x) {");
        assert!(found.contains(&(w.patch.path.clone(), range)), "the declaration is not at {range:?} of the patch file: {found:?}");
    });
    r.finish("references of added members");
}

// ————————————————————————————————————————————— review E1 ———————————————————————————————————————————————————

fn rv_manifest(name: &str, depends: &str) -> String {
    format!("{{\n    'name': '{name}',\n    'version': '1.0',\n    'depends': ['{depends}'],\n    'assets': {{\n        'web.assets_backend': ['{name}/static/src/**/*'],\n    }},\n    'installable': True,\n}}\n")
}

const RV_HEAD: &str = "/** @odoo-module **/\nimport { patch } from \"@web/core/utils/patch\";\nimport { Parent } from \"@module_pt_base/parent\";\n";

fn rv_a_patch() -> String {
    format!("{RV_HEAD}\npatch(Parent.prototype, {{\n    shared() {{\n        return \"a\";\n    }},\n    action() {{\n        return 1;\n    }},\n    fetchRows() {{\n        return 2;\n    }},\n    fill() {{\n        return 3;\n    }},\n    localOnly() {{\n        return 4;\n    }},\n}});\n")
}

fn rv_b_patch() -> String {
    format!("{RV_HEAD}import {{ Bare }} from \"@module_pt_base/bare\";

patch(Parent.prototype, {{
    shared() {{
        return 1;
    }},
    again() {{
        return this.shared();
    }},
    chained() {{
        return this;
    }},
    get postData() {{
        return 1;
    }},
    setup() {{
        super.setup(...arguments);
        this.mine = 1;
    }},
    get gv() {{
        return 1;
    }},
    set gv(v) {{
        this.fromSetter = 5;
    }},
}});

patch(Bare.prototype, {{
    setup() {{
        super.setup(...arguments);
        this.state = {{ n: 1 }};
    }},
}});
")
}

fn rv_use_b() -> String {
    "/** @odoo-module **/
import { Parent } from \"@module_pt_base/parent\";
import { Bare } from \"@module_pt_base/bare\";

export class UseB extends Parent {
    s() {
        return this.shared();
    }

    c() {
        const self = this.chained();
        return self.mine;
    }

    p() {
        return this.postData + this.gv + this.fromSetter;
    }
}

export class UseBare extends Bare {
    n() {
        return this.state.n;
    }
}
".to_string()
}

fn rv_scratch_b(body: &str) -> String {
    format!("/** @odoo-module **/\nimport {{ Parent }} from \"@module_pt_base/parent\";\n\nexport class ScratchB extends Parent {{\n    peek() {{\n{body}\n    }}\n}}\n")
}

fn rv_victim(body: &str) -> String {
    format!("/** @odoo-module **/\nimport {{ Component }} from \"@odoo/owl\";\n\nexport class Victim extends Component {{\n    action() {{\n        return 1;\n    }}\n\n    fetchRows() {{\n        return 2;\n    }}\n\n    peek() {{\n{body}\n    }}\n}}\n")
}

const RV_TWO: &str = "/** @odoo-module **/
import { patch } from \"@web/core/utils/patch\";
import { Parent } from \"@module_pt_base/parent\";
import { Second } from \"@module_pt_base/second\";

patch(Parent.prototype, {
    dup() {
        return 1;
    },
});
patch(Second.prototype, {
    dup() {
        return 2;
    },
});
";

const RV_USE_TWO: &str = "/** @odoo-module **/
import { Parent } from \"@module_pt_base/parent\";
import { Second } from \"@module_pt_base/second\";

export class P2 extends Parent {
    g() {
        return this.dup();
    }
}

export class S2 extends Second {
    g() {
        return this.dup();
    }
}
";

const RV_P_MIX: &str = "/** @odoo-module **/
import { patch } from \"@web/core/utils/patch\";
import { FromRoot } from \"@module_pt_base/from_root\";
import { FromNs } from \"@module_pt_base/from_ns\";

patch(FromRoot.prototype, {
    base(n) {
        return super.base(n);
    },
});
patch(FromNs.prototype, {
    base2(n) {
        return super.base2(n);
    },
});
";

const RV_USE_ROOT: &str = "/** @odoo-module **/
import { FromRoot } from \"@module_pt_base/from_root\";
import { FromNs } from \"@module_pt_base/from_ns\";

export class UR extends FromRoot {
    g() {
        const r = this.base(1);
        return r;
    }
}

export class UN extends FromNs {
    g() {
        const r2 = this.base2(1);
        return r2;
    }
}
";

fn rv_unres(body: &str) -> String {
    format!("/** @odoo-module **/\nimport {{ patch }} from \"@web/core/utils/patch\";\nimport {{ Missing }} from \"./no_such_file\";\n\npatch(Missing.prototype, {{\n    own() {{\n        return 1;\n    }},\n    _applyReward() {{\n        return 1 + 1;\n    }},\n    other() {{\n{body}\n    }},\n}});\n")
}

fn rv_victim2(body: &str) -> String {
    format!("/** @odoo-module **/\nimport {{ Parent }} from \"@module_pt_base/parent\";\n\nexport class Victim2 extends Parent {{\n    action() {{\n        return 1;\n    }}\n\n    peek() {{\n{body}\n    }}\n}}\n")
}

/// A patch of a module that is not loaded: the folder `loose` is no addon of the project, so its members are not declared
const RV_LOOSE: &str = "/** @odoo-module **/
import { patch } from \"@web/core/utils/patch\";
import { Parent } from \"../../../../module_pt_base/static/src/parent\";

patch(Parent.prototype, {
    _applyReward() {
        return 1 + 1;
    },
    setTable() {
        const total = this._applyReward();
        return total;
    },
    other() {
        return 1;
    },
});
";

const RV_P_MIX2: &str = "/** @odoo-module **/
import { patch } from \"@web/core/utils/patch\";
import { Mixed } from \"@module_pt_base/mixin\";

patch(Mixed.prototype, {
    base(n) {
        return [n];
    },
});
";

const RV_WEIRD: &str = "/** @odoo-module **/
import { patch } from \"@web/core/utils/patch\";
import { Third } from \"@module_pt_base/third\";

patch(Third.prototype, {
    'we\"ird'() {
        return 1;
    },
    \"back\\\\slash\"() {
        return 2;
    },
    \"nl\\nx\"() {
        return 3;
    },
    \"sq\u{b2}\"() {
        return 4;
    },
    normalOne() {
        return 5;
    },
});
";

const RV_USE_THIRD: &str = "/** @odoo-module **/
import { Third } from \"@module_pt_base/third\";

export class UseThird extends Third {
    g() {
        const got = this.normalOne();
        return got;
    }
}
";

fn write_rv(root: &Path) {
    let files: Vec<(String, String)> = vec![
        ("module_pt_base/static/src/bare.js".into(), "/** @odoo-module **/\nimport { Component } from \"@odoo/owl\";\n\nexport class Bare extends Component {}\n".into()),
        ("module_pt_base/static/src/second.js".into(), "/** @odoo-module **/\nimport { Component } from \"@odoo/owl\";\n\nexport class Second extends Component {}\n".into()),
        ("module_pt_base/static/src/root.js".into(), "/** @odoo-module **/\nexport default class Root {\n    base(n) {\n        return \"s\" + n;\n    }\n}\n".into()),
        ("module_pt_base/static/src/from_root.js".into(), "/** @odoo-module **/\nimport Root from \"./root\";\n\nexport class FromRoot extends Root {}\n".into()),
        ("module_pt_base/static/src/root_lib.js".into(), "/** @odoo-module **/\nexport class Base {\n    base2(n) {\n        return \"t\" + n;\n    }\n}\n".into()),
        ("module_pt_base/static/src/from_ns.js".into(), "/** @odoo-module **/\nimport * as lib from \"./root_lib\";\n\nexport class FromNs extends lib.Base {}\n".into()),
        ("module_pt_patch/static/src/victim.js".into(), rv_victim("        return 1;")),
        ("module_pt_patch/static/src/victim2.js".into(), rv_victim2("        return 1;")),
        ("module_pt_base/static/src/mixin.js".into(), "/** @odoo-module **/\nimport Root from \"./root\";\n\nconst Mixin = (B) => class extends B {\n    mixed() {\n        return 1;\n    }\n};\nexport class Mixed extends Mixin(Root) {\n    own() {\n        return 1;\n    }\n}\n".into()),
        ("loose/module_rv_loose/static/src/loose_patch.js".into(), RV_LOOSE.into()),
        ("module_rv_a/__manifest__.py".into(), rv_manifest("module_rv_a", "module_pt_base")),
        ("module_rv_a/__init__.py".into(), String::new()),
        ("module_rv_a/static/src/a_patch.js".into(), rv_a_patch()),
        ("module_rv_b/__manifest__.py".into(), rv_manifest("module_rv_b", "module_pt_base")),
        ("module_rv_b/__init__.py".into(), String::new()),
        ("module_rv_b/static/src/b_patch.js".into(), rv_b_patch()),
        ("module_rv_b/static/src/use_b.js".into(), rv_use_b()),
        ("module_rv_b/static/src/scratch_b.js".into(), rv_scratch_b("        return 1;")),
        ("module_rv_b/static/src/two.js".into(), RV_TWO.into()),
        ("module_rv_b/static/src/use_two.js".into(), RV_USE_TWO.into()),
        ("module_rv_b/static/src/p_mix.js".into(), RV_P_MIX.into()),
        ("module_rv_b/static/src/p_mix2.js".into(), RV_P_MIX2.into()),
        ("module_rv_b/static/src/use_mixed.js".into(), "/** @odoo-module **/\nimport { Mixed } from \"@module_pt_base/mixin\";\n\nexport const mixedBase = new Mixed().base(1);\nexport const mixedOwn = new Mixed().own();\n".into()),
        ("module_rv_b/static/src/use_root.js".into(), RV_USE_ROOT.into()),
        ("module_rv_b/static/src/unres.js".into(), rv_unres("        return 1;")),
        ("module_rv_w/__manifest__.py".into(), rv_manifest("module_rv_w", "module_pt_base")),
        ("module_rv_w/__init__.py".into(), String::new()),
        ("module_rv_w/static/src/weird.js".into(), RV_WEIRD.into()),
        ("module_rv_w/static/src/use_third.js".into(), RV_USE_THIRD.into()),
        ("module_pt_base/static/src/third.js".into(), "/** @odoo-module **/\nimport { Component } from \"@odoo/owl\";\n\nexport class Third extends Component {}\n".into()),
    ];
    for (relative, text) in files {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

/// A word that only a generated document knows: the name of a class copy (`Zz`, `Zy1`) or of the alias of an assigned member
fn is_alias_word(word: &str) -> bool {
    let b = word.as_bytes();
    let class_copy = (2..=3).contains(&b.len()) && b[0] == b'Z' && b[1].is_ascii_lowercase() && (b.len() == 2 || b[2].is_ascii_digit());
    let assigned = ["extraState", "mine", "varState", "fnState", "fromSetter", "state"];
    let alias_of_assigned = assigned.iter().any(|n| word == format!("_{}", &n[1..]) || word == format!("X{}", &n[1..]));
    class_copy || alias_of_assigned || word.contains("__ols_")
}

#[track_caller]
fn assert_no_alias(what: &str, text: &str) {
    let found: Vec<&str> = text.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty() && is_alias_word(w)).collect();
    assert!(found.is_empty(), "{what} holds the generated names {found:?}: {text:?}");
}

#[track_caller]
fn assert_items_no_alias(what: &str, items: &[lsp_types::CompletionItem]) {
    for item in items {
        let mut text = item.label.clone();
        for extra in [item.detail.clone(), item.label_details.as_ref().and_then(|d| d.detail.clone()), item.label_details.as_ref().and_then(|d| d.description.clone())].into_iter().flatten() {
            text.push(' ');
            text.push_str(&extra);
        }
        assert_no_alias(&format!("{what}, item {:?}", item.label), &text);
    }
}

/// The class copies that the client sent to TypeScript from message `from` of the log on
fn copies_since(dir: &Path, from: usize) -> std::collections::BTreeSet<String> {
    log_of(dir).iter().skip(from).filter(|m| matches!(m["method"].as_str(), Some("textDocument/didOpen") | Some("textDocument/didChange")))
        .filter_map(|m| m["uri"].as_str().filter(|u| u.contains("__ols_class__")).map(str::to_string)).collect()
}

#[test]
/// The findings of docs/work/js-impl/REVIEW-E1.md: H1 to H5, M1 to M8, L2, L3 and L7. Each check names its finding.
fn test_patches_review_e1() {
    let proxy_dir = TempDir::new().unwrap();
    let Some(rig) = rig(Some(proxy_dir.path())) else { return };
    write_rv(&rig.root);
    session!(rig, odoo, session, events);
    let mut w = World::open(&mut session, &rig);
    let src = |module: &str, name: &str| rig.path(&format!("{module}/static/src/{name}"));
    let mut a_patch = Doc::open(&mut session, &src("module_rv_a", "a_patch.js"));
    let b_patch = Doc::open(&mut session, &src("module_rv_b", "b_patch.js"));
    let use_b = Doc::open(&mut session, &src("module_rv_b", "use_b.js"));
    let mut scratch_b = Doc::open(&mut session, &src("module_rv_b", "scratch_b.js"));
    let two = Doc::open(&mut session, &src("module_rv_b", "two.js"));
    let use_two = Doc::open(&mut session, &src("module_rv_b", "use_two.js"));
    let p_mix = Doc::open(&mut session, &src("module_rv_b", "p_mix.js"));
    let use_root = Doc::open(&mut session, &src("module_rv_b", "use_root.js"));
    let mut unres = Doc::open(&mut session, &src("module_rv_b", "unres.js"));
    let mut victim = Doc::open(&mut session, &src("module_pt_patch", "victim.js"));
    let root_js = Doc::unopened(&src("module_pt_base", "root.js"));
    let root_lib = Doc::unopened(&src("module_pt_base", "root_lib.js"));
    let dir = proxy_dir.path();
    settle();
    let mut r = Report::default();

    r.check("baseline: the fixture of the other tests works with the review addons present", || {
        hover_has(&mut session, &w.child, w.child.at("this.extraState.|open|;"), &["boolean"]);
    });
    // — H1: an entry is hidden only when it is certain that a patch outside the closure adds it —
    r.check("H1: a class keeps the members whose names a patch of another module adds to another class", || {
        let items = complete(&mut session, &mut victim, &rv_victim("        this.|"));
        offers(&items, &["action", "fetchRows"]);
    });
    r.check("H1: a local keeps its name when a patch outside the closure adds that name", || {
        let items = complete(&mut session, &mut victim, &rv_victim("        const localOnly = 1;\n        return |"));
        offers(&items, &["localOnly"]);
    });
    r.check("H1: a method of Array keeps its name (`fill`)", || {
        let items = complete(&mut session, &mut victim, &rv_victim("        return [1, 2].|"));
        offers(&items, &["fill"]);
    });
    r.check("H1: what is certain stays hidden: a member that only a patch outside the closure adds, on the class that gets it", || {
        let items = complete(&mut session, &mut w.scratch, &scratch_js("        this.|"));
        offers_not(&items, &["fetchRows", "action", "otherOnly", "chained", "postData"]);
    });
    victim.reset(&mut session);
    r.check("H1: a class that declares `action` itself keeps it although a module outside the closure adds `action` to its base", || {
        let mut victim2 = Doc::open(&mut session, &src("module_pt_patch", "victim2.js"));
        let items = complete(&mut session, &mut victim2, &rv_victim2("        this.|"));
        offers(&items, &["action", "peek"]);
        victim2.reset(&mut session);
    });

    // — H2: two modules add one name to one class —
    r.check("H2: a subclass sees both types (a union), not the type of the first path", || {
        hover_has(&mut session, &use_b, use_b.at("this.|shared|()"), &["string", "number"]);
    });
    r.check("H2: both definitions are reachable", || {
        let found = definitions_at(&mut session, &use_b, use_b.at("this.|shared|()"));
        assert!(found.contains(&(a_patch.path.clone(), a_patch.at("|shared|() {").line)), "no definition in a_patch.js: {found:?}");
        assert!(found.contains(&(b_patch.path.clone(), b_patch.at("|shared|() {").line)), "no definition in b_patch.js: {found:?}");
    });
    r.check("H2: inside the patch file the member of that patch answers and is offered", || {
        defs_at_line(&mut session, &b_patch, b_patch.at("return this.|shared|();"), &b_patch, "|shared|() {");
        let items = complete(&mut session, &mut scratch_b, &rv_scratch_b("        this.|"));
        offers(&items, &["shared", "again"]);
        scratch_b.reset(&mut session);
    });

    // — H3, M8: what a key press sends —
    r.check("H3: a changed member name in a patch file: no copy of another file, and no copy on every key press", || {
        let before = log_of(dir).len();
        for word in ["pairA", "pairAb", "pairAbc", "pairAbcd", "pairAbcde"] {
            let text = patch_with("    pair(a, b) {", &format!("    {word}(a, b) {{")).replace("        return x;\n", "        const t = this.|;\n        return x;\n");
            let position = w.patch.set_marked(&mut session, &text, &['|'])[0];
            let _ = labels_at(&mut session, &w.patch, position);
        }
        settle();
        let sent = copies_since(dir, before);
        let seen: Vec<String> = log_of(dir).iter().skip(before).map(|m| format!("{} {}", m["method"], m["uri"].as_str().unwrap_or("").rsplit('/').next().unwrap_or(""))).collect();
        let sent_messages = log_of(dir).iter().skip(before).filter(|m| m["uri"].as_str().is_some_and(|u| u.contains("__ols_class__"))).count();
        assert!(sent.iter().all(|u| u.contains("parent_patch")), "a copy of another file was sent while typing in parent_patch.js: {sent:?}; client messages: {seen:?}");
        assert!(sent_messages < 5, "a copy is sent on every key press ({sent_messages} messages for 5 key presses)");
        w.patch.reset(&mut session);
        settle();
    });
    r.check("H3: a changed member name in a file without a patch sends at most one stale copy in the whole run", || {
        let before = log_of(dir).len();
        for word in ["peekA", "peekAb", "peekAbc"] {
            let text = scratch_js("        return 1;|").replace("    peek() {", &format!("    {word}() {{"));
            let position = w.scratch.set_marked(&mut session, &text, &['|'])[0];
            let _ = labels_at(&mut session, &w.scratch, position);
        }
        settle();
        let sent = copies_since(dir, before);
        let messages = log_of(dir).iter().skip(before).filter(|m| m["uri"].as_str().is_some_and(|u| u.contains("__ols_class__"))).count();
        assert!(messages <= 1, "copies sent while typing in scratch.js: {messages} messages, {sent:?}");
        w.scratch.reset(&mut session);
        settle();
    });
    r.check("M8: completionItem/resolve after each key press sends no copy", || {
        for round in 0..4 {
            let text = patch_with("    pair(a, b) {", &format!("    pairR{round}(a, b) {{")).replace("        return x;\n", "        const t = this.|;\n        return x;\n");
            let position = w.patch.set_marked(&mut session, &text, &['|'])[0];
            let items = completions_at(&mut session, &w.patch, position);
            settle();
            let before = copies_since(dir, 0).len() + log_of(dir).iter().filter(|m| m["uri"].as_str().is_some_and(|u| u.contains("__ols_class__"))).count();
            if let Some(first) = items.into_iter().next() {
                let _ = Odoo::handle_completion_resolve(&mut session, first);
            }
            settle();
            let after = copies_since(dir, 0).len() + log_of(dir).iter().filter(|m| m["uri"].as_str().is_some_and(|u| u.contains("__ols_class__"))).count();
            assert_eq!(before, after, "round {round}: completionItem/resolve sent a class copy");
        }
        w.patch.reset(&mut session);
    });

    // — H4: a broken patch file keeps the members and their lines —
    r.check("H4: a statement typed above `this.extraState =` in setup(): the members stay typed in other files", || {
        w.patch.reset(&mut session);
        let text = patch_with("        super.setup(...arguments);\n", "        const props = this.;\n        super.setup(...arguments);\n");
        w.patch.set_text(&mut session, &text);
        hover_has(&mut session, &w.child, w.child.at("this.extraState.|open|;"), &["boolean"]);
        hover_has(&mut session, &w.child, w.child.at("this.|toggleExtra|(2)"), &["toggleExtra"]);
    });
    r.check("H4: definitions of members below the cursor keep their right lines, also after three more lines", || {
        w.patch.reset(&mut session);
        defs_at_line(&mut session, &w.child, w.child.at("this.|toggleExtra|(2)"), &w.patch, "|toggleExtra|(x) {");
        defs_at_line(&mut session, &w.child, w.child.at("this.|late|;"), &w.patch, "get |late|() {");
        let text = patch_with("        super.setup(...arguments);\n", "        const props = this.;\n        // one\n        // two\n        // three\n        super.setup(...arguments);\n");
        w.patch.set_text(&mut session, &text);
        defs_at_line(&mut session, &w.child, w.child.at("this.|toggleExtra|(2)"), &w.patch, "|toggleExtra|(x) {");
        defs_at_line(&mut session, &w.child, w.child.at("this.|late|;"), &w.patch, "get |late|() {");
        hover_has(&mut session, &w.child, w.child.at("this.extraState.|open|;"), &["boolean"]);
        w.patch.reset(&mut session);
    });

    // — M2: the head of the patch call is broken, and then a second key press —
    r.check("M2: after two edits with a broken `patch(` head, the added members are not `any`", || {
        w.patch.reset(&mut session);
        w.patch.set_text(&mut session, &patch_with("patch(Parent.prototype, {", "patch(Parent.prototyp, {"));
        w.patch.set_text(&mut session, &patch_with("patch(Parent.prototype, {", "patch(Parent.protot, {"));
        hover_has(&mut session, &w.child, w.child.at("this.extraState.|open|;"), &["boolean"]);
        defs_at_line(&mut session, &w.child, w.child.at("this.|toggleExtra|(2)"), &w.patch, "|toggleExtra|(x) {");
        w.patch.reset(&mut session);
    });

    // — H5: a base class that cannot be followed —
    r.check("H5: an override of a method of a default-exported base keeps the type of the base method", || {
        hover_has(&mut session, &use_root, use_root.at("const |r| = this.base(1)"), &["string"]);
        let found = definitions_at(&mut session, &use_root, use_root.at("this.|base|(1)"));
        assert!(found.contains(&(root_js.path.clone(), root_js.at("    |base|(n) {").line)), "definition of base: {found:?}");
        assert!(!found.iter().any(|(p, _)| p == &p_mix.path), "base is a new member of the patch: {found:?}");
    });
    r.check("H5: the same for a base reached through a namespace import", || {
        hover_has(&mut session, &use_root, use_root.at("const |r2| = this.base2(1)"), &["string"]);
        let found = definitions_at(&mut session, &use_root, use_root.at("this.|base2|(1)"));
        assert!(found.contains(&(root_lib.path.clone(), root_lib.at("    |base2|(n) {").line)), "definition of base2: {found:?}");
        assert!(!found.iter().any(|(p, _)| p == &p_mix.path), "base2 is a new member of the patch: {found:?}");
    });

    r.check("H5: a mixin base (`extends Mixin(Root)`): the override is no new member, the base method keeps its definition", || {
        let p_mix2 = Doc::open(&mut session, &src("module_rv_b", "p_mix2.js"));
        let use_mixed = Doc::open(&mut session, &src("module_rv_b", "use_mixed.js"));
        let found = definitions_at(&mut session, &use_mixed, use_mixed.at("new Mixed().|base|(1)"));
        assert!(!found.iter().any(|(p, _)| p == &p_mix2.path), "the definition is the patch: {found:?}");
        let hover = hover_at(&mut session, &use_mixed, use_mixed.at("export const |mixedBase| =")).unwrap_or_default();
        assert!(!hover.contains("any[]") && !hover.contains("number"), "a wrong type from the override: {hover:?}");
        let _ = p_mix2;
    });

    // — M3, M4 —
    r.check("M3: two classes patched in one file with one member name: each definition is its own", || {
        defs_at_line(&mut session, &use_two, use_two.at("class S2 extends Second {\n    g() {\n        return this.|dup|();"), &two, "|dup|() {\n        return 2;");
        defs_at_line(&mut session, &use_two, use_two.at("class P2 extends Parent {\n    g() {\n        return this.|dup|();"), &two, "|dup|() {\n        return 1;");
        let found = definitions_at(&mut session, &use_two, use_two.at("class S2 extends Second {\n    g() {\n        return this.|dup|();"));
        assert_eq!(found.len(), 1, "definitions of Second.dup: {found:?}");
    });
    r.check("M4: the definition of an added method is one location, not the same place twice", || {
        let found = defs(&mut session, &w.child, crate::registry_support::cursor(&w.child, "this.|toggleExtra|(2)"));
        assert_eq!(found.len(), 1, "definitions of toggleExtra: {found:?}");
    });

    // — L2, L3 —
    r.check("L2: `state` that a patch adds to a class without one is typed", || {
        hover_has(&mut session, &use_b, use_b.at("return this.state.|n|;"), &["number"]);
    });
    r.check("L3: `this.x =` in a setter after its getter is a member", || {
        hover_has(&mut session, &use_b, use_b.at("this.|fromSetter|;"), &["number"]);
    });

    // — M5: no generated name anywhere the user looks —
    r.check("M5: no hover, completion label or detail, or definition holds the name of a copy or of an alias", || {
        for (doc, snippet) in [
            (&use_b, "this.|postData| + this.gv"), (&use_b, "this.|gv| + this"), (&use_b, "this.|chained|()"), (&use_b, "const |self| = this.chained()"),
            (&use_b, "self.|mine|;"), (&use_b, "this.|fromSetter|;"), (&use_b, "this.|shared|()"),
            (&b_patch, "get |postData|() {"), (&b_patch, "|chained|() {"), (&b_patch, "this.|mine| = 1"), (&b_patch, "this.|fromSetter| = 5"),
            (&w.child, "this.|extraState|.open;"), (&w.child, "this.|toggleExtra|(2)"), (&w.patch, "this.|extraState| = {"), (&w.patch, "get |late|() {"),
            (&w.ext, "t-out=\"this.|extraState|.open\""),
        ] {
            let position = doc.at(snippet);
            if let Some(text) = hover_at(&mut session, doc, position) {
                assert_no_alias(&format!("hover at {snippet:?} of {}", doc.path), &text);
            }
            let found = definitions_at(&mut session, doc, position);
            let paths: Vec<String> = found.iter().map(|(p, _)| p.clone()).collect();
            no_generated(&paths, &found);
        }
        for body in ["        const self = this.chained();\n        self.|", "        this.|", "        return super.|"] {
            let position = scratch_b.set_marked(&mut session, &rv_scratch_b(body), &['|'])[0];
            let items = completions_at(&mut session, &scratch_b, position);
            assert_items_no_alias(&format!("completion after {body:?}"), &items);
        }
        scratch_b.reset(&mut session);
    });

    // — M7: a patch whose target is not found keeps its own members —
    r.check("M7: in a patch whose class cannot be found, `this.` lists the members of the patch and definition finds them", || {
        let position = unres.set_marked(&mut session, &rv_unres("        this.|"), &['|'])[0];
        let real = real_entries(&mut session, &unres, position);
        for name in ["own", "other", "_applyReward"] {
            assert!(real.iter().any(|n| n == name), "`this.` has no real entry {name} (kind Method, Property, Field or Function from TypeScript); real entries: {real:?}");
        }
        unres.reset(&mut session);
        let items = complete(&mut session, &mut unres, &rv_unres("        const total = this._applyReward();\n        total.|"));
        offers(&items, &["toFixed"]);
        unres.reset(&mut session);
    });

    // — M6: keys that are no plain names, last: it can damage the class for the rest of the run —
    let use_third = Doc::open(&mut session, &src("module_rv_w", "use_third.js"));
    settle();
    r.check("M6: string keys with a quote, a backslash, a line break or a character no identifier has leave the other members of their class alone", || {
        hover_has(&mut session, &use_third, use_third.at("const |got| = this.normalOne()"), &["number"]);
        let position = use_third.at("this.|normalOne|()");
        let found = definitions_at(&mut session, &use_third, position);
        assert!(!found.is_empty(), "no definition of normalOne");
    });
    r.check("M6: and the class Parent keeps its added members (the weird keys are in the patch of another class)", || {
        w.patch.reset(&mut session);
        hover_has(&mut session, &w.child, w.child.at("this.extraState.|open|;"), &["boolean"]);
    });
    drop(use_third);

    // — L7: the copy of a deleted file is emptied, never closed (a didClose ends TypeScript 7.1) —
    r.check("L7: when a patch file is deleted, its copy is emptied and not closed, and nothing answers from it", || {
        let path = a_patch.path.clone();
        a_patch.close(&mut session);
        fs::remove_file(&path).unwrap();
        Odoo::handle_did_delete(&mut session, lsp_types::DeleteFilesParams { files: vec![lsp_types::FileDelete { uri: odoo_ls_server::core::file_mgr::FileMgr::pathname2uri(&path).to_string() }] });
        let _ = labels_at(&mut session, &w.child, w.child.at("this.|toggleExtra|(2)"));
        settle();
        let log = log_of(dir);
        let about_copy = about(&log, "a_patch.__ols_class__");
        assert!(about_copy.iter().all(|m| m["method"] != "textDocument/didClose"), "the copy of a_patch.js was closed");
        let last = about_copy.last().expect("no message about the copy of a_patch.js");
        let text = last["changes"][0]["text"].as_str().unwrap_or("not a full text");
        assert!(last["method"] == "textDocument/didChange" && text.trim().len() < 20, "the last message about the copy is not an emptying: {last:?}");
        let found = definitions_at(&mut session, &use_b, use_b.at("this.|shared|()"));
        assert!(!found.iter().any(|(p, _)| p.contains("a_patch")), "an answer from the deleted a_patch.js: {found:?}");
    });

    r.check("M7: a patch of a module that is not loaded: `this.` offers its own members, and they are typed", || {
        let mut loose = Doc::open(&mut session, &src("loose/module_rv_loose", "loose_patch.js"));
        let text = RV_LOOSE.replace("        return 1;\n    },\n});", "        this.|\n        return 1;\n    },\n});");
        let items = complete(&mut session, &mut loose, &text);
        offers(&items, &["_applyReward", "setTable", "other"]);
        loose.reset(&mut session);
        // the accepted limit: `any` is allowed here, a wrong type is not
        let hover = hover_at(&mut session, &loose, loose.at("const |total| = this._applyReward()")).unwrap_or_default();
        assert!(!hover.contains("number[]") && !hover.contains("class ") && !hover.contains("typeof ") && !hover.contains("Parent"), "a wrong type for total: {hover:?}");
    });

    // — M1: a @ts-check file is open —
    r.check("M1: with a @ts-check file open, the added members stay typed in other files", || {
        let _checked = Doc::open(&mut session, &src("module_pt_patch", "checked.js"));
        settle();
        hover_has(&mut session, &w.child, w.child.at("this.extraState.|open|;"), &["boolean"]);
    });
    r.check("M1: with a @ts-check file open, a copy is not asked after lines were added above in a patch file", || {
        w.patch.reset(&mut session);
        let text = PATCH_JS.replacen("import { Parent }", "// one\n// two\n// three\nimport { Parent }", 1);
        w.patch.set_text(&mut session, &text);
        let hover = hover_at(&mut session, &w.patch, w.patch.at("const |res| = await super.load(id)")).unwrap_or_default();
        assert!(!hover.contains("toggleExtra"), "hover on res is the hover of another place: {hover:?}");
        let found = definitions_at(&mut session, &w.patch, w.patch.at("super.|onKey|(ev)"));
        assert!(found.iter().all(|(p, _)| p != &w.patch.path), "definition of super.onKey is in the patch file itself: {found:?}");
        let items = complete(&mut session, &mut w.patch, &text.replacen("        super.setup(...arguments);\n", "        super.|\n", 1));
        assert!(items.len() < 1000 && !has(&items, "Zz") && !has(&items, "_xtraState"), "completion after super. has {} items, with names of the copy", items.len());
        w.patch.reset(&mut session);
    });

    // — the diagnostics TypeScript pushed in the whole run —
    r.check("M5: no TypeScript diagnostic holds a generated name", || {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut files: Vec<String> = vec![];
        let mut messages: Vec<String> = vec![];
        while Instant::now() < deadline {
            if let Ok(ThreadMessage::TsServerDiagnostics(message)) = events.recv_timeout(Duration::from_millis(200)) {
                files.push(message.file.clone());
                messages.extend(message.diagnostics.iter().map(|d| d.message.clone()));
                Odoo::handle_tsserver_new_diagnostics(&mut session, message);
            }
        }
        no_generated(&files, &files);
        for m in &messages {
            assert_no_alias("a TypeScript diagnostic", m);
        }
    });
    r.finish("review E1");
}

#[allow(dead_code)]
fn unused(_: PathBuf) {}
