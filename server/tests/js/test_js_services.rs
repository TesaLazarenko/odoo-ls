//! Package C of the JS work, steps 7 to 9 (docs/work/js-impl/DESIGN-C.md section 5 and 7): the declarations that the
//! server writes from the registry index, so that TypeScript types the services, the categories and `env`.
//! They need the real TypeScript (`TYPESCRIPT_COMMAND`): without it a test skips.
//!
//! * `test_js_services_types`: own services (exported, not exported, imported, async), Odoo's own, categories, `env`,
//!   the scope of the declarations, and that no answer ever points into a document of ours;
//! * `test_js_services_editing`: a service added, renamed, removed, changed; a file created and deleted;
//! * `test_js_services_sends`: how many times the declarations go to TypeScript, counted by a logging proxy in front
//!   of the real `tsc`;
//! * `test_js_services_odoo20`: the wrapper rule (`orm`, `ui`) and `getService` (only where the files exist);
//! * `test_js_services_ts_check`: `env` with `ts_check` on.
//!
//! The documents of ours are `odoo-ls.registries.d.ts` and `odoo-ls.helpers.d.ts` at the root of the file system.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use assert_fs::TempDir;
use crossbeam_channel::Receiver;
use lsp_types::{CreateFilesParams, DeleteFilesParams, FileCreate, FileDelete, Position, WorkspaceSymbolParams};
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::threads::{SessionInfo, ThreadMessage};
use odoo_ls_server::utils::PathSanitizer;

use crate::common::{self, run_no_fail_fast};
use crate::js_owl_helpers::edit::*;
use crate::registry_support::*;

const REGISTRIES: &str = "odoo-ls.registries.d.ts";
const HELPERS: &str = "odoo-ls.helpers.d.ts";

// — the addon —

const MANIFEST: &str = "{
    'name': 'Module Svc',
    'version': '1.0',
    'depends': ['web'],
    'assets': {
        'web.assets_backend': ['module_svc/static/src/**/*'],
        'web.assets_unit_tests': ['module_svc/static/tests/**/*'],
    },
    'installable': True,
}
";

const SERVICES_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

export const svcCounter = {
    start() {
        let count = 0;
        return {
            inc() {
                count++;
                return count;
            },
            get total() {
                return count;
            },
            label: "counter",
        };
    },
};
registry.category("services").add("svc_counter", svcCounter);

const svcHidden = {
    start() {
        return { reveal() { return "r"; }, secret: 1 };
    },
};
registry.category("services").add("svc_hidden", svcHidden);

export const svcAsync = {
    async start() {
        return { fetchAll() { return [1, 2]; }, ready: true };
    },
};
registry.category("services").add("svc_async", svcAsync);

export const svcFakeNotification = {
    start() {
        return { bogusMember() {} };
    },
};
registry.category("services").add("notification", svcFakeNotification);
"#;

const IMPL_JS: &str = r#"/** @odoo-module **/
export const svcImpl = {
    start() {
        return {
            compute(a, b) {
                return a + b;
            },
            version: "1",
        };
    },
};
"#;

const REGISTRATIONS_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";
import { svcImpl } from "@module_svc/svc/impl";

registry.category("services").add("svc_imported", svcImpl);
registry.category("svc_cat").add("svc_cat_item", 1);
"#;

const PLUGIN_JS: &str = r#"/** @odoo-module **/
export class SvcPlugin {
    ping() {
        return 1;
    }
}
"#;

const USE_JS: &str = r#"/** @odoo-module **/
import { Component, useState } from "@odoo/owl";
import { registry } from "@web/core/registry";
import { useService } from "@web/core/utils/hooks";

export class SvcUser extends Component {
    setup() {
        const counter = useService("svc_counter");
        counter.inc();
        const hidden = useService("svc_hidden");
        const asyncSvc = useService("svc_async");
        const imported = useService("svc_imported");
        imported.compute(1, 2);
        const orm = useService("orm");
        const notification = useService("notification");
        const rpc = useService("rpc");
        const unknown = useService("svc_nothing");
        const farOnly = useService("keys_far_only");
        const testsOnly = useService("svc_in_tests");
        const added = useService("svc_added");
        const renamed = useService("svc_renamed");
        const created = useService("svc_created");
        const state = useState({ amount: 1 });
        const undeclared = registry.category("svc_cat");
        const declared = registry.category("fields");
        const viaEnv = this.env.services.svc_counter;
        const unknownEnv = this.env.services.svc_nothing;
        const envKey = this.env.svc_other;
    }
}
"#;

const SCRATCH_HEAD: &str = "/** @odoo-module **/
import { Component, useState } from \"@odoo/owl\";
import { registry } from \"@web/core/registry\";
import { useService } from \"@web/core/utils/hooks\";

";

const TESTS_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("services").add("svc_in_tests", {
    start() {
        return { onlyInTests() {} };
    },
});
"#;

const GET_SERVICE_TESTS_JS: &str = r#"/** @odoo-module **/
import { getService } from "@web/../tests/web_test_helpers";
import { SvcPlugin } from "@module_svc/svc/plugin";

export function checkGetService() {
    const byName = getService("svc_counter");
    const byOrm = getService("orm");
    const byClass = getService(SvcPlugin);
    const unknown = getService("svc_nothing");
}
"#;

const CHECKED_JS: &str = r#"// @ts-check
import { Component } from "@odoo/owl";

export class SvcChecked extends Component {
    setup() {
        this.counter = this.env.services.svc_counter.inc();
        this.bus = this.env.bus;
        this.other = this.env.svc_other;
        this.unknown = this.env.services.svc_nothing;
    }
}
"#;

const CREATED_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

export const svcCreated = {
    start() {
        return { createdMember() {} };
    },
};
registry.category("services").add("svc_created", svcCreated);
"#;

fn write_addon(root: &Path) {
    for (relative, content) in [
        ("module_svc/__manifest__.py", MANIFEST),
        ("module_svc/__init__.py", ""),
        ("module_svc/static/src/svc/services.js", SERVICES_JS),
        ("module_svc/static/src/svc/impl.js", IMPL_JS),
        ("module_svc/static/src/svc/registrations.js", REGISTRATIONS_JS),
        ("module_svc/static/src/svc/plugin.js", PLUGIN_JS),
        ("module_svc/static/src/svc/use.js", USE_JS),
        ("module_svc/static/src/svc/scratch.js", &format!("{SCRATCH_HEAD}export function scratch() {{\n}}\n")),
        ("module_svc/static/src/svc/checked.js", CHECKED_JS),
        ("module_svc/static/tests/svc_tests.js", TESTS_JS),
        ("module_svc/static/tests/get_service_tests.js", GET_SERVICE_TESTS_JS),
    ] {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    // outside the closure of module_svc
    crate::registry_fixture::write_far(root, "'web'", false);
}

// — the rig —

fn rig(proxy: Option<&Path>) -> Option<Rig> {
    let Some(real) = common::typescript_command() else {
        eprintln!("skipping: set TYPESCRIPT_COMMAND to the tsc of TypeScript 7 to run it");
        return None;
    };
    let temp = TempDir::new().expect("temp addons root");
    let root = fs::canonicalize(temp.path()).unwrap();
    write_addon(&root);
    let typescript = match proxy {
        Some(dir) => Some(logging_proxy(dir, &real)),
        None => Some(real),
    };
    Some(Rig { _temp: temp, root, major: odoo_major(), typescript })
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

/// The messages of the client about one of our documents, in order
fn about(log: &[serde_json::Value], document: &str) -> Vec<serde_json::Value> {
    log.iter().filter(|m| {
        m["uri"].as_str().is_some_and(|u| u.contains(document))
            || m["uris"].as_array().is_some_and(|us| us.iter().any(|u| u.as_str().is_some_and(|u| u.contains(document))))
    }).cloned().collect()
}

/// The text that TypeScript holds for the document: the last full text the client sent
fn text_of(log: &[serde_json::Value], document: &str) -> Option<String> {
    let mut text = None;
    for m in about(log, document) {
        if let Some(t) = m["text"].as_str() {
            text = Some(t.to_string());
        }
        for change in m["changes"].as_array().into_iter().flatten() {
            if change.get("range").is_none_or(|r| r.is_null()) {
                text = change["text"].as_str().map(str::to_string);
            }
        }
    }
    text
}

fn settle() {
    std::thread::sleep(Duration::from_millis(700));
}

// — the world —

struct World {
    root: std::path::PathBuf,
    major: u32,
    use_js: Doc,
    services: Doc,
    scratch: Doc,
    tests: Doc,
    far: Doc,
}

impl World {
    fn open(session: &mut SessionInfo, rig: &Rig) -> World {
        let src = |name: &str| rig.path(&format!("module_svc/static/src/svc/{name}"));
        World {
            root: rig.root.clone(),
            major: rig.major,
            use_js: Doc::open(session, &src("use.js")),
            services: Doc::open(session, &src("services.js")),
            scratch: Doc::open(session, &src("scratch.js")),
            tests: Doc::unopened(&rig.path("module_svc/static/tests/svc_tests.js")),
            far: Doc::unopened(&rig.path("module_keys_far/static/src/far.js")),
        }
    }

    fn reset(&mut self, session: &mut SessionInfo) {
        for doc in [&mut self.use_js, &mut self.services, &mut self.scratch] {
            doc.reset(session);
        }
    }

    fn path(&self, relative: &str) -> String {
        self.root.join(relative).sanitize()
    }

    /// Hover on the variable declared by `const |name =` of use.js
    fn var(&self, session: &mut SessionInfo, name: &str) -> Option<String> {
        hover_at(session, &self.use_js, self.use_js.at(&format!("const |{name} =")))
    }
}

fn scratch_text(body: &str) -> String {
    format!("{SCRATCH_HEAD}export function scratch() {{\n{body}\n}}\n")
}

fn complete(session: &mut SessionInfo, doc: &mut Doc, marked: &str) -> Vec<String> {
    let position = doc.set_marked(session, marked, &['|'])[0];
    labels_at(session, doc, position)
}

#[track_caller]
fn expect_type_has(hover: Option<String>, what: &str, words: &[&str]) {
    let Some(text) = hover else { panic!("{what}: no hover") };
    let missing: Vec<&&str> = words.iter().filter(|w| !text.contains(**w)).collect();
    assert!(missing.is_empty(), "{what}: the hover lacks {missing:?}: {text:?}");
}

#[track_caller]
fn expect_type_lacks(hover: Option<String>, what: &str, words: &[&str]) {
    let text = hover.unwrap_or_default();
    let found: Vec<&&str> = words.iter().filter(|w| text.contains(**w)).collect();
    assert!(found.is_empty(), "{what}: the hover holds {found:?}: {text:?}");
}

#[track_caller]
fn expect_in_file(found: &[(String, Range)], path_end: &str, line: u32, what: &str) {
    assert!(found.iter().any(|(p, r)| p.ends_with(path_end) && r.start.line == line), "{what}: definitions {found:?}, expected {path_end}:{line}");
}

use lsp_types::Range;

type Case = fn(&mut SessionInfo, &mut World);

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

// ————————————————————————————————————————— types —————————————————————————————————————————

#[test]
fn test_js_services_types() {
    let Some(rig) = rig(None) else { return };
    session!(rig, odoo, session, events);
    let _ = &events;
    let mut w = World::open(&mut session, &rig);
    let cases: [Case; 6] = [case_own_services, case_odoo_services, case_categories, case_env, case_scope, case_nothing_points_into_ours];
    run_no_fail_fast(cases, |case| {
        w.reset(&mut session);
        case(&mut session, &mut w);
        w.reset(&mut session);
    });
}

fn case_own_services(session: &mut SessionInfo, w: &mut World) {
    let mut r = Report::default();
    r.check("exported service: its members are typed", || {
        expect_type_has(w.var(session, "counter"), "counter", &["inc", "total", "label"]);
    });
    r.check("exported service: completion of its members", || {
        let labels = complete(session, &mut w.scratch, &scratch_text("    const c = useService(\"svc_counter\");\n    c.|"));
        for wanted in ["inc", "total", "label"] {
            assert!(labels.iter().any(|l| l == wanted), "completion lacks {wanted:?}: {:?}", &labels[..labels.len().min(20)]);
        }
    });
    r.check("exported service: definition of a member reaches its file", || {
        let found = defs(session, &w.use_js, w.use_js.at("counter.|inc()"));
        let line = w.services.at("|inc() {").line;
        expect_in_file(&found, "svc/services.js", line, "counter.inc");
    });
    r.check("async start: the awaited members", || {
        expect_type_has(w.var(session, "asyncSvc"), "asyncSvc", &["fetchAll", "ready"]);
        expect_type_lacks(w.var(session, "asyncSvc"), "asyncSvc", &["Promise"]);
    });
    r.check("imported from another file: followed to its file", || {
        expect_type_has(w.var(session, "imported"), "imported", &["compute", "version"]);
        let found = defs(session, &w.use_js, w.use_js.at("imported.|compute(1, 2)"));
        assert!(found.iter().any(|(p, _)| p.ends_with("svc/impl.js")), "definitions {found:?}");
    });
    r.check("not exported: any, no invented members", || {
        expect_type_has(w.var(session, "hidden"), "hidden", &["any"]);
        expect_type_lacks(w.var(session, "hidden"), "hidden", &["reveal", "secret"]);
    });
    r.check("unknown service: any", || {
        expect_type_lacks(w.var(session, "unknown"), "unknown", &["inc", "compute"]);
    });
    r.finish("own services");
}

fn case_odoo_services(session: &mut SessionInfo, w: &mut World) {
    let mut r = Report::default();
    r.check("orm keeps Odoo's type: completion and definition into web", || {
        let labels = complete(session, &mut w.scratch, &scratch_text("    const o = useService(\"orm\");\n    o.|"));
        for wanted in ["searchRead", "read", "call"] {
            assert!(labels.iter().any(|l| l == wanted), "completion of orm lacks {wanted:?}: {:?}", &labels[..labels.len().min(20)]);
        }
        let found = defs(session, &w.use_js, w.use_js.at("const orm = useService(\"|orm\")"));
        assert!(found.iter().all(|(p, _)| !p.contains(REGISTRIES) && !p.contains(HELPERS)), "definitions {found:?}");
    });
    r.check("a service that Odoo declares keeps Odoo's type even if a module registers the name", || {
        // Odoo 20 types it as a plugin instance
        let word = if w.major >= 20 { "NotificationPlugin" } else { "add" };
        expect_type_has(w.var(session, "notification"), "notification", &[word]);
        expect_type_lacks(w.var(session, "notification"), "notification", &["bogusMember"]);
    });
    if w.major == 17 {
        r.check("17: rpc from web's own services.d.ts", || {
            expect_type_has(w.var(session, "rpc"), "rpc", &["route"]);
        });
        r.check("17: orm from web's own services.d.ts", || {
            let labels = complete(session, &mut w.scratch, &scratch_text("    const o = useService(\"orm\");\n    o.|"));
            assert!(labels.iter().any(|l| l == "searchRead"), "completion of orm: {:?}", &labels[..labels.len().min(20)]);
        });
    }
    r.check("the Owl types are still there", || {
        if w.major < 20 {
            expect_type_has(w.var(session, "state"), "state", &["amount", "number"]);
            let labels = complete(session, &mut w.scratch, &scratch_text("    const s = useState({ amount: 1 });\n    s.|"));
            assert!(labels.iter().any(|l| l == "amount"), "completion of the state: {:?}", &labels[..labels.len().min(20)]);
        } else {
            // Owl 3 has no useState: a signal has `set`
            let text = scratch_text("    const sig = signal(1);\n    sig.|").replace("{ Component, useState }", "{ Component, signal }");
            let labels = complete(session, &mut w.scratch, &text);
            assert!(labels.iter().any(|l| l == "set"), "completion of a signal: {:?}", &labels[..labels.len().min(20)]);
        }
        let labels = complete(session, &mut w.scratch, &scratch_text("    class K extends Component {\n        setup() { this.| }\n    }"));
        // Owl 3: a component has no `props` member, only `__owl__` and `setup`
        let wanted: &[&str] = if w.major < 20 { &["props", "env"] } else { &["__owl__", "setup"] };
        assert!(wanted.iter().all(|m| labels.iter().any(|l| l == m)), "members of a component: {:?}", &labels[..labels.len().min(20)]);
    });
    r.finish("services of Odoo");
}

/// 18 and later: Odoo types its categories. An undeclared name is `any`, a declared one keeps its type.
fn case_categories(session: &mut SessionInfo, w: &mut World) {
    if w.major < 18 {
        eprintln!("Skipping case_categories: Odoo types its categories from 18.0");
        return;
    }
    let mut r = Report::default();
    r.check("a category nobody declares is any", || {
        expect_type_has(w.var(session, "undeclared"), "undeclared", &["Registry<any>"]);
    });
    r.check("a declared category keeps Odoo's type", || {
        expect_type_has(w.var(session, "declared"), "declared", &["Registry"]);
    });
    r.finish("categories");
}

fn case_env(session: &mut SessionInfo, w: &mut World) {
    let mut r = Report::default();
    r.check("this.env.services.x is typed", || {
        expect_type_has(w.var(session, "viaEnv"), "viaEnv", &["inc", "total"]);
    });
    r.check("this.env.services.<name>: completion lists the services", || {
        let labels = complete(session, &mut w.scratch, &scratch_text("    class K extends Component {\n        setup() { this.env.services.| }\n    }"));
        for wanted in ["svc_counter", "svc_async", "orm"] {
            assert!(labels.iter().any(|l| l == wanted), "completion lacks {wanted:?}: {:?}", &labels[..labels.len().min(20)]);
        }
    });
    r.check("an unknown service of env stays any", || expect_type_has(w.var(session, "unknownEnv"), "unknownEnv", &["any"]));
    r.check("an unknown key of env stays any", || expect_type_has(w.var(session, "envKey"), "envKey", &["any"]));
    r.finish("env");
}

/// Services registered in `static/tests` or by a module outside the closure are not declared
fn case_scope(session: &mut SessionInfo, w: &mut World) {
    let mut r = Report::default();
    r.check("a service of static/tests", || {
        expect_type_lacks(w.var(session, "testsOnly"), "testsOnly", &["onlyInTests"]);
        let labels = complete(session, &mut w.scratch, &scratch_text("    class K extends Component {\n        setup() { this.env.services.| }\n    }"));
        assert!(!labels.iter().any(|l| l == "svc_in_tests" || l == "keys_far_only"), "completion of env.services offers a service out of scope");
    });
    r.check("a service of a module outside the closure", || {
        let hover = w.var(session, "farOnly").unwrap_or_default();
        assert!(!hover.contains("{}"), "farOnly is typed: {hover:?}");
    });
    let _ = (&w.tests, &w.far);
    r.finish("scope of the declarations");
}

fn case_nothing_points_into_ours(session: &mut SessionInfo, w: &mut World) {
    let mut r = Report::default();
    let clean = |what: &str, shown: String| {
        assert!(!shown.contains(REGISTRIES) && !shown.contains(HELPERS), "{what} points into a document of ours: {shown}");
    };
    r.check("definitions", || {
        for from in ["counter.|inc()", "const counter = useService(\"|svc_counter\")", "const orm = useService(\"|orm\")", "const |viaEnv ="] {
            clean(from, format!("{:?}", defs(session, &w.use_js, w.use_js.at(from))));
        }
    });
    r.check("references", || {
        for from in ["counter.|inc()", "const |counter =", "imported.|compute(1, 2)"] {
            clean(from, format!("{:?}", refs(session, &w.use_js, w.use_js.at(from))));
        }
        clean("services.js", format!("{:?}", refs(session, &w.services, w.services.at("|inc() {"))));
    });
    r.check("workspace symbols", || {
        for query in ["svc_counter", "Services", "svc", "odoo-ls", "GlobalRegistryCategories", "OdooLsEnv"] {
            let found = Odoo::handle_workspace_symbols(session, WorkspaceSymbolParams { query: query.to_string(), work_done_progress_params: Default::default(), partial_result_params: Default::default() });
            clean(query, format!("{found:?}"));
        }
    });
    r.check("diagnostics", || {
        for path in [&w.use_js.path, &w.services.path, &w.scratch.path] {
            clean(path, format!("{:?}", diagnostics_of(session, path)));
        }
    });
    r.finish("documents of ours");
}

// ————————————————————————————————————————— editing —————————————————————————————————————————

fn did_create(session: &mut SessionInfo, path: &str) {
    Odoo::handle_did_create(session, CreateFilesParams { files: vec![FileCreate { uri: FileMgr::pathname2uri(path).to_string() }] });
}

fn did_delete(session: &mut SessionInfo, path: &str) {
    Odoo::handle_did_delete(session, DeleteFilesParams { files: vec![FileDelete { uri: FileMgr::pathname2uri(path).to_string() }] });
}

const ADDED_SERVICE: &str = "export const svcAdded = {
    start() {
        return { addedMember() {} };
    },
};
registry.category(\"services\").add(\"svc_added\", svcAdded);
";

#[test]
fn test_js_services_editing() {
    let Some(rig) = rig(None) else { return };
    session!(rig, odoo, session, events);
    let _ = &events;
    let mut w = World::open(&mut session, &rig);
    let cases: [Case; 7] = [case_added, case_renamed, case_removed, case_changed, case_file_created, case_file_deleted, case_broken_file_key_edited];
    run_no_fail_fast(cases, |case| {
        w.reset(&mut session);
        case(&mut session, &mut w);
        w.reset(&mut session);
    });
}

fn case_added(session: &mut SessionInfo, w: &mut World) {
    let mut r = Report::default();
    r.check("before: not typed", || expect_type_lacks(w.var(session, "added"), "added", &["addedMember"]));
    let text = format!("{}{ADDED_SERVICE}", w.services.original());
    w.services.set_text(session, &text);
    r.check("a service added in the editor is usable at once", || expect_type_has(w.var(session, "added"), "added", &["addedMember"]));
    r.check("and offered by completion of its members", || {
        let labels = complete(session, &mut w.scratch, &scratch_text("    const c = useService(\"svc_added\");\n    c.|"));
        assert!(labels.iter().any(|l| l == "addedMember"), "completion {:?}", &labels[..labels.len().min(20)]);
    });
    w.services.reset(session);
    r.check("after the edit is undone: gone", || expect_type_lacks(w.var(session, "added"), "added", &["addedMember"]));
    r.finish("a service added");
}

fn case_renamed(session: &mut SessionInfo, w: &mut World) {
    let mut r = Report::default();
    let text = w.services.original().replace("add(\"svc_counter\"", "add(\"svc_renamed\"");
    w.services.set_text(session, &text);
    r.check("the new name is typed", || expect_type_has(w.var(session, "renamed"), "renamed", &["inc", "total"]));
    r.check("the old name is not", || expect_type_lacks(w.var(session, "counter"), "counter", &["inc", "total"]));
    r.finish("a service renamed");
}

fn case_removed(session: &mut SessionInfo, w: &mut World) {
    let mut r = Report::default();
    let text = w.services.original().replace("registry.category(\"services\").add(\"svc_counter\", svcCounter);\n", "");
    assert_ne!(text, w.services.original());
    w.services.set_text(session, &text);
    r.check("a removed service is gone", || expect_type_lacks(w.var(session, "counter"), "counter", &["inc", "total"]));
    r.check("the other services stay", || expect_type_has(w.var(session, "asyncSvc"), "asyncSvc", &["fetchAll"]));
    w.services.reset(session);
    r.check("and is back with the text", || expect_type_has(w.var(session, "counter"), "counter", &["inc"]));
    r.finish("a service removed");
}

fn case_changed(session: &mut SessionInfo, w: &mut World) {
    let mut r = Report::default();
    let text = w.services.original().replace("label: \"counter\",", "label: \"counter\",\n            dec() {\n                count--;\n            },").replace("            inc() {\n                count++;\n                return count;\n            },\n", "");
    w.services.set_text(session, &text);
    r.check("a member added, a member removed", || {
        expect_type_has(w.var(session, "counter"), "counter", &["dec", "total"]);
        expect_type_lacks(w.var(session, "counter"), "counter", &["inc"]);
        let labels = complete(session, &mut w.scratch, &scratch_text("    const c = useService(\"svc_counter\");\n    c.|"));
        assert!(labels.iter().any(|l| l == "dec") && !labels.iter().any(|l| l == "inc"), "completion {:?}", &labels[..labels.len().min(20)]);
    });
    r.finish("a service changed");
}

/// L7 of docs/work/js-impl/REVIEW-C1.md: the file is open and does not parse while its key is edited
fn case_broken_file_key_edited(session: &mut SessionInfo, w: &mut World) {
    let mut r = Report::default();
    let broken = format!("{}foo(\n", w.services.original());
    w.services.set_text(session, &broken);
    r.check("the broken file keeps the type of its service", || expect_type_has(w.var(session, "counter"), "counter", &["inc", "total"]));
    w.services.set_text(session, &broken.replace("add(\"svc_counter\"", "add(\"svc_counte\""));
    w.services.set_text(session, &broken);
    r.check("the key deleted by a letter and typed again: typed as before", || expect_type_has(w.var(session, "counter"), "counter", &["inc", "total"]));
    let renamed = broken.replace("add(\"svc_counter\"", "add(\"svc_renamed\"");
    w.services.set_text(session, &renamed);
    w.services.set_text(session, &renamed.replace("foo(\n", ""));
    r.check("the new key is typed once the file parses", || expect_type_has(w.var(session, "renamed"), "renamed", &["inc", "total"]));
    r.check("and the old key is not", || expect_type_lacks(w.var(session, "counter"), "counter", &["inc", "total"]));
    r.finish("a key edited in a broken file");
}

fn case_file_created(session: &mut SessionInfo, w: &mut World) {
    let mut r = Report::default();
    let path = w.path("module_svc/static/src/svc/svc_new.js");
    r.check("before the file exists", || expect_type_lacks(w.var(session, "created"), "created", &["createdMember"]));
    fs::write(&path, CREATED_JS).unwrap();
    did_create(session, &path);
    r.check("created: typed", || expect_type_has(w.var(session, "created"), "created", &["createdMember"]));
    fs::remove_file(&path).unwrap();
    did_delete(session, &path);
    r.check("deleted: gone", || expect_type_lacks(w.var(session, "created"), "created", &["createdMember"]));
    r.finish("a file created and deleted");
}

/// A file that is deleted while its service is typed
fn case_file_deleted(session: &mut SessionInfo, w: &mut World) {
    let mut r = Report::default();
    let path = w.path("module_svc/static/src/svc/impl.js");
    let registrations = w.path("module_svc/static/src/svc/registrations.js");
    r.check("before", || expect_type_has(w.var(session, "imported"), "imported", &["compute"]));
    fs::remove_file(&path).unwrap();
    did_delete(session, &path);
    r.check("the file of the value is deleted: the service is no longer typed by it", || {
        expect_type_lacks(w.var(session, "imported"), "imported", &["compute", "version"]);
    });
    fs::write(&path, IMPL_JS).unwrap();
    did_create(session, &path);
    let _ = registrations;
    r.check("created again", || expect_type_has(w.var(session, "imported"), "imported", &["compute"]));
    r.finish("the file of an imported service is deleted");
}

// ————————————————————————————————————————— sends —————————————————————————————————————————

#[cfg(unix)]
#[test]
fn test_js_services_sends() {
    let proxy_dir = TempDir::new().unwrap();
    let Some(rig) = rig(Some(proxy_dir.path())) else { return };
    session!(rig, odoo, session, events);
    let _ = &events;
    let mut w = World::open(&mut session, &rig);
    settle();
    let dir = proxy_dir.path();
    let mut r = Report::default();
    r.check("the declarations reach TypeScript, with the services of the scope only", || {
        let log = log_of(dir);
        let text = text_of(&log, REGISTRIES).unwrap_or_else(|| panic!("TypeScript never got {REGISTRIES}"));
        for wanted in ["svc_counter", "svc_async", "svc_imported"] {
            assert!(text.contains(wanted), "{REGISTRIES} lacks {wanted:?}");
        }
        for unwanted in ["svc_in_tests", "keys_far_only"] {
            assert!(!text.contains(unwanted), "{REGISTRIES} names {unwanted:?}, which is out of scope");
        }
    });
    let before = about(&log_of(dir), REGISTRIES).len() + about(&log_of(dir), HELPERS).len();
    // typing elsewhere: code of a service, a call, a comment, other files
    for round in 0..4 {
        let text = w.use_js.original().replace("counter.inc();", &format!("counter.inc(); // typed {round}"));
        w.use_js.set_text(session_ref(&mut session), &text);
        let text = w.services.original().replace("count++;", &format!("count++; // typed {round}"));
        w.services.set_text(session_ref(&mut session), &text);
        let text = scratch_text(&format!("    const typed{round} = 1;"));
        w.scratch.set_text(session_ref(&mut session), &text);
    }
    settle();
    r.check("typing elsewhere sends nothing of the declarations", || {
        let log = log_of(dir);
        let after = about(&log, REGISTRIES).len() + about(&log, HELPERS).len();
        assert_eq!(after, before, "messages about our documents while typing: {:?}", &about(&log, REGISTRIES)[before.min(about(&log, REGISTRIES).len())..]);
    });
    let changes_before = about(&log_of(dir), REGISTRIES).len();
    let text = format!("{}{ADDED_SERVICE}", w.services.original());
    w.services.set_text(&mut session, &text);
    settle();
    r.check("a new service is one update of one document", || {
        let log = log_of(dir);
        let sent = about(&log, REGISTRIES);
        let new: Vec<&serde_json::Value> = sent.iter().skip(changes_before).collect();
        assert_eq!(new.len(), 1, "messages about {REGISTRIES}: {new:?}");
        assert_eq!(new[0]["method"], "textDocument/didChange", "{:?}", new[0]);
        assert!(text_of(&log, REGISTRIES).unwrap_or_default().contains("svc_added"));
        assert!(about(&log, HELPERS).len() <= about(&log_of(dir), HELPERS).len());
    });
    let again = about(&log_of(dir), REGISTRIES).len();
    let same = format!("{}{ADDED_SERVICE}// a comment\n", w.services.original());
    w.services.set_text(&mut session, &same);
    settle();
    r.check("an edit that changes no declaring fact sends nothing", || {
        assert_eq!(about(&log_of(dir), REGISTRIES).len(), again);
    });
    r.finish("sends of the declarations");
}

/// `Doc::set_text` wants the session by `&mut`; the loop above reborrows it
fn session_ref<'a, 'b>(session: &'a mut SessionInfo<'b>) -> &'a mut SessionInfo<'b> {
    session
}

// ————————————————————————————————————————— Odoo 20 —————————————————————————————————————————

fn web_file(rig: &Rig, relative: &str) -> bool {
    let community = std::env::var("COMMUNITY_PATH").unwrap_or_default();
    Path::new(&community).join("addons/web").join(relative).exists() && rig.major >= 20
}

#[test]
fn test_js_services_odoo20() {
    let Some(rig) = rig(None) else { return };
    if !web_file(&rig, "static/src/core/ui/ui_plugin.js") {
        eprintln!("skipping test_js_services_odoo20: not Odoo 20");
        return;
    }
    session!(rig, odoo, session, events);
    let _ = &events;
    let mut w = World::open(&mut session, &rig);
    let mut tests = Doc::open(&mut session, &rig.path("module_svc/static/tests/get_service_tests.js"));
    let mut r = Report::default();
    r.check("orm. completes", || {
        let labels = complete(&mut session, &mut w.scratch, &scratch_text("    const o = useService(\"orm\");\n    o.|"));
        for wanted in ["searchRead", "read", "call"] {
            assert!(labels.iter().any(|l| l == wanted), "completion of orm lacks {wanted:?}: {:?}", &labels[..labels.len().min(20)]);
        }
    });
    r.check("definition of an orm method reaches the plugin", || {
        w.scratch.set_text(&mut session, &scratch_text("    const o = useService(\"orm\");\n    o.searchRead();"));
        let found = defs(&mut session, &w.scratch, w.scratch.at("o.|searchRead()"));
        assert!(found.iter().any(|(p, _)| p.ends_with("core/orm_plugin.js")), "definitions {found:?}");
    });
    r.check("ui.isSmall is not a function type", || {
        w.scratch.set_text(&mut session, &scratch_text("    const ui = useService(\"ui\");\n    const small = ui.isSmall;"));
        let hover = hover_at(&mut session, &w.scratch, w.scratch.at("ui.|isSmall"));
        expect_type_lacks(hover, "ui.isSmall", &["isSmall(", "=>", "Signal"]);
    });
    r.check("ui keeps the other members of the plugin", || {
        let labels = complete(&mut session, &mut w.scratch, &scratch_text("    const ui = useService(\"ui\");\n    ui.|"));
        assert!(labels.iter().any(|l| l == "isSmall") && labels.iter().any(|l| l == "activateElement"), "completion of ui: {:?}", &labels[..labels.len().min(30)]);
    });
    r.check("getService(\"x\") is typed", || {
        expect_type_has(hover_at(&mut session, &tests, tests.at("const |byName =")), "byName", &["inc", "total"]);
        // TypeScript prints the first ten members of a type only: a member of the first ten in the hover, the rest by completion
        let hover = hover_at(&mut session, &tests, tests.at("const |byOrm =")).unwrap_or_default();
        assert!(hover.contains("ORM") || hover.contains("call"), "byOrm is neither the class ORM nor has call: {hover:?}");
    });
    r.check("getService(\"orm\"): searchRead by completion and by definition", || {
        let text = tests.original().replace("    const unknown", "    byOrm.|\n    const unknown");
        let position = tests.set_marked(&mut session, &text, &['|'])[0];
        let labels = labels_at(&mut session, &tests, position);
        assert!(labels.iter().any(|l| l == "searchRead"), "completion of byOrm: {:?}", &labels[..labels.len().min(20)]);
        let text = tests.original().replace("    const unknown", "    byOrm.searchRead();\n    const unknown");
        tests.set_text(&mut session, &text);
        let found = defs(&mut session, &tests, tests.at("byOrm.|searchRead()"));
        assert!(found.iter().any(|(p, _)| p.ends_with("core/orm_plugin.js")), "definitions {found:?}");
        tests.reset(&mut session);
    });
    r.check("getService(PluginClass) is the instance", || {
        expect_type_has(hover_at(&mut session, &tests, tests.at("const |byClass =")), "byClass", &["SvcPlugin"]);
    });
    r.check("getService of an unknown name is not typed", || {
        expect_type_lacks(hover_at(&mut session, &tests, tests.at("const |unknown =")), "unknown", &["inc", "SvcPlugin"]);
    });
    r.finish("Odoo 20");
}

// ————————————————————————————————————————— ts_check —————————————————————————————————————————

#[test]
fn test_js_services_ts_check() {
    let Some(rig) = rig(None) else { return };
    let _one = crate::test_typescript_bridge::one_at_a_time();
    let (mut odoo, mut config) = rig.server(false, &[]);
    config.set_bool(ConfigKey::TsCheck, true);
    let (mut session, events) = rig.session(&mut odoo, config);
    let checked = Doc::open(&mut session, &rig.path("module_svc/static/src/svc/checked.js"));
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut found: Vec<(u32, String)> = vec![];
    while Instant::now() < deadline {
        if let Ok(ThreadMessage::TsServerDiagnostics(message)) = events.recv_timeout(Duration::from_millis(200)) {
            if message.file == checked.path {
                found.extend(message.diagnostics.iter().map(|d| (d.range.start.line, d.message.clone())));
            }
            Odoo::handle_tsserver_new_diagnostics(&mut session, message);
        }
    }
    let env_lines: Vec<u32> = (0..checked.text().lines().count() as u32).filter(|l| checked.text().lines().nth(*l as usize).is_some_and(|t| t.contains("this.env"))).collect();
    let mut r = Report::default();
    r.check("with ts_check on, the lines that use env report no error of ours", || {
        let on_env: Vec<&(u32, String)> = found.iter()
            // what the base says in Odoo 20, where Component has no `env` for TypeScript: not ours to change
            .filter(|(line, message)| env_lines.contains(line) && !message.contains("Property 'env' does not exist"))
            .collect();
        assert!(on_env.is_empty(), "errors on lines that use env: {on_env:?}");
    });
    r.finish("env with ts_check");
}

// ————————————————— REVIEW-C2: H1, M1, M2, L1, L3, L4, L5, L6 (docs/work/js-impl/REVIEW-C2.md) —————————————————
//
// Own addons: `module_c2` (depends on `web`), `module_c2b` (depends on `module_c2`), `module_c2d` (depends on `web`),
// `module_c2e` (depends on `module_c2` and `module_c2d`). One session with `ts_check` on.

fn c2_manifest(name: &str, depends: &str) -> String {
    format!("{{
    'name': '{name}',
    'version': '1.0',
    'depends': [{depends}],
    'assets': {{
        'web.assets_backend': ['{name}/static/src/**/*'],
    }},
    'installable': True,
}}
")
}

const C2_OWN_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

registry.category("c2_cat").add("c2_item", { value: 1 });
export const ownC2Svc = { start() { return { svcMember: 1 }; } };
registry.category("services").add("c2_svc", ownC2Svc);
export const ownC2Ov = { start() { return { fromA: 1 }; } };
registry.category("services").add("c2_ov", ownC2Ov);
export const ownC2Dep = { start() { return { fromA2: 1 }; } };
registry.category("services").add("c2_dep", ownC2Dep);
export const ownC2Amb = { start() { return { fromC2: 1 }; } };
registry.category("services").add("c2_amb", ownC2Amb);
export const ownC2Empty = { start() { return {}; } };
registry.category("services").add("c2_empty", ownC2Empty);
export const ownC2Dts = { start() { return { ours: 1 }; } };
registry.category("services").add("c2_dts", ownC2Dts);
"#;

const C2_WRAP_JS: &str = r#"/** @odoo-module **/
import { usePlugin } from "@odoo/owl";
import { registry } from "@web/core/registry";
import { UIPlugin } from "@web/core/ui/ui_plugin";

export const c2Wrapped = {
    start() {
        const plugin = usePlugin(UIPlugin);
        const service = Object.create(plugin);
        Object.defineProperty(service, "isSmall", {
            get() {
                return 1;
            },
        });
        return service;
    },
};
registry.category("services").add("c2_wrapped", c2Wrapped);

export const c2Other = {
    start() {
        return { otherMember: 1 };
    },
};
registry.category("services").add("c2_other", c2Other);
"#;

const C2_CONSUME_A_JS: &str = r#"/** @odoo-module **/
import { useService } from "@web/core/utils/hooks";

export function consumeA() {
    const svc = useService("c2_svc");
    const dts = useService("c2_dts");
    const other = useService("c2_other");
    const wrapped = useService("c2_wrapped");
}
"#;

const C2_CHECKED_JS: &str = r#"// @ts-check
import { useService } from "@web/core/utils/hooks";

export function checkedC2() {
    const empty = useService("c2_empty");
    empty.later = 1;
    return empty.later;
}
"#;

const C2_TPL_XML: &str = r#"<templates xml:space="preserve">
    <t t-name="module_c2.Tpl">
        <div t-if="env.services.c2_svc">c2</div>
    </t>
</templates>
"#;

const C2_SCRATCH_JS: &str = "/** @odoo-module **/
import { registry } from \"@web/core/registry\";
import { useService } from \"@web/core/utils/hooks\";

export function c2Scratch() {
}
";

const C2_REG_B_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

export const regBC2Ov = { start() { return { fromB: 1 }; } };
registry.category("services").add("c2_ov", regBC2Ov, { force: true });
export const regBC2Dep = { start() { return { fromB2: 1 }; } };
registry.category("services").add("c2_dep", regBC2Dep);
"#;

const C2_CONSUME_B_JS: &str = r#"/** @odoo-module **/
import { useService } from "@web/core/utils/hooks";

export function consumeB() {
    const ovB = useService("c2_ov");
    const depB = useService("c2_dep");
}
"#;

const C2_REG_D_JS: &str = r#"/** @odoo-module **/
import { registry } from "@web/core/registry";

export const regDC2Amb = { start() { return { fromD: 1 }; } };
registry.category("services").add("c2_amb", regDC2Amb);
"#;

const C2_CONSUME_E_JS: &str = r#"/** @odoo-module **/
import { useService } from "@web/core/utils/hooks";

export function consumeE() {
    const ovE = useService("c2_ov");
    const ambE = useService("c2_amb");
}
"#;

fn write_c2(root: &Path) {
    for (relative, content) in [
        ("module_c2/__manifest__.py", c2_manifest("module_c2", "'web'")),
        ("module_c2/__init__.py", String::new()),
        ("module_c2/static/src/own.js", C2_OWN_JS.to_string()),
        ("module_c2/static/src/wrap.js", C2_WRAP_JS.to_string()),
        ("module_c2/static/src/consume_a.js", C2_CONSUME_A_JS.to_string()),
        ("module_c2/static/src/checked_c2.js", C2_CHECKED_JS.to_string()),
        ("module_c2/static/src/c2_tpl.xml", C2_TPL_XML.to_string()),
        ("module_c2/static/src/scratch_c2.js", C2_SCRATCH_JS.to_string()),
        ("module_c2b/__manifest__.py", c2_manifest("module_c2b", "'module_c2'")),
        ("module_c2b/__init__.py", String::new()),
        ("module_c2b/static/src/reg_b.js", C2_REG_B_JS.to_string()),
        ("module_c2b/static/src/consume_b.js", C2_CONSUME_B_JS.to_string()),
        ("module_c2d/__manifest__.py", c2_manifest("module_c2d", "'web'")),
        ("module_c2d/__init__.py", String::new()),
        ("module_c2d/static/src/reg_d.js", C2_REG_D_JS.to_string()),
        ("module_c2e/__manifest__.py", c2_manifest("module_c2e", "'module_c2', 'module_c2d'")),
        ("module_c2e/__init__.py", String::new()),
        ("module_c2e/static/src/consume_e.js", C2_CONSUME_E_JS.to_string()),
    ] {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

struct C2World {
    root: std::path::PathBuf,
    major: u32,
    events: Receiver<ThreadMessage>,
    own: Doc,
    consume_a: Doc,
    consume_b: Doc,
    consume_e: Doc,
    checked: Doc,
    tpl: Doc,
    scratch: Doc,
}

impl C2World {
    fn reset(&mut self, session: &mut SessionInfo) {
        for doc in [&mut self.own, &mut self.consume_a, &mut self.consume_b, &mut self.consume_e, &mut self.checked, &mut self.tpl, &mut self.scratch] {
            doc.reset(session);
        }
    }

    /// Hover on the variable `name` of `doc`
    fn var(session: &mut SessionInfo, doc: &Doc, name: &str) -> Option<String> {
        hover_at(session, doc, doc.at(&format!("const |{name} =")))
    }
}

/// The hover on a variable, asked again for up to `seconds` until it holds `word`
fn hover_until(session: &mut SessionInfo, doc: &Doc, name: &str, word: &str, seconds: u64) -> Option<String> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        let hover = C2World::var(session, doc, name);
        if hover.as_deref().is_some_and(|h| h.contains(word)) || Instant::now() > deadline {
            return hover;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn c2_scratch(body: &str) -> String {
    format!("{}{body}\n}}\n", C2_SCRATCH_JS.trim_end_matches("}\n"))
}

type C2Case = fn(&mut SessionInfo, &mut C2World);

#[test]
/// The findings of REVIEW-C2.md. Requires `COMMUNITY_PATH` and `TYPESCRIPT_COMMAND`.
fn test_js_services_review_c2() {
    let Some(rig) = rig(None) else { return };
    write_c2(&rig.root);
    let _one = crate::test_typescript_bridge::one_at_a_time();
    let (mut odoo, mut config) = rig.server(false, &[]);
    config.set_bool(ConfigKey::TsCheck, true);
    let (mut session, events) = rig.session(&mut odoo, config);
    let p = |relative: &str| rig.path(relative);
    let mut w = C2World {
        root: rig.root.clone(),
        major: rig.major,
        events,
        own: Doc::open(&mut session, &p("module_c2/static/src/own.js")),
        consume_a: Doc::open(&mut session, &p("module_c2/static/src/consume_a.js")),
        consume_b: Doc::open(&mut session, &p("module_c2b/static/src/consume_b.js")),
        consume_e: Doc::open(&mut session, &p("module_c2e/static/src/consume_e.js")),
        checked: Doc::open(&mut session, &p("module_c2/static/src/checked_c2.js")),
        tpl: Doc::open(&mut session, &p("module_c2/static/src/c2_tpl.xml")),
        scratch: Doc::open(&mut session, &p("module_c2/static/src/scratch_c2.js")),
    };
    let cases: [C2Case; 8] = [
        case_c2_h1_methods_of_registries,
        case_c2_m1_wrapper_and_normal_service,
        case_c2_m2_two_registrations,
        case_c2_l1_empty_service_under_ts_check,
        case_c2_l3_parameter_named_registry,
        case_c2_l4_template_with_unsaved_changes,
        case_c2_l5_close_without_saving,
        case_c2_l6_new_d_ts_on_disk,
    ];
    run_no_fail_fast(cases, |case| {
        w.reset(&mut session);
        case(&mut session, &mut w);
        w.reset(&mut session);
    });
}

/// H1: `.add`, `.get`, `.getEntries` of a registry whose category Odoo does not type keep the answers of `Registry`
fn case_c2_h1_methods_of_registries(session: &mut SessionInfo, w: &mut C2World) {
    let mut r = Report::default();
    for (kind, category) in [("a category of the user's own", "c2_cat"), ("a category nobody knows", "c2_unknown")] {
        for (method, args) in [("add", "\"c2_k\", 1"), ("get", "\"c2_item\""), ("getEntries", "")] {
            let text = c2_scratch(&format!("    registry.category(\"{category}\").{method}({args});"));
            w.scratch.set_text(session, &text);
            let at = w.scratch.at(&format!(".|{method}("));
            r.check(format!("{kind}, .{method}: definition in registry.js"), || {
                let found = defs(session, &w.scratch, at);
                assert!(found.iter().any(|(path, _)| path.ends_with("core/registry.js")), "definitions {found:?}");
            });
            r.check(format!("{kind}, .{method}: hover is the method, not any"), || {
                let hover = hover_at(session, &w.scratch, at);
                expect_type_has(hover, method, &[&format!("{method}(")]);
            });
        }
        r.check(format!("{kind}: completion after the dot offers the methods"), || {
            let labels = complete(session, &mut w.scratch, &c2_scratch(&format!("    registry.category(\"{category}\").|")));
            for wanted in ["add", "get", "getEntries", "contains"] {
                assert!(labels.iter().any(|l| l == wanted), "completion lacks {wanted:?}: {:?}", &labels[..labels.len().min(20)]);
            }
        });
    }
    r.finish("C2 H1: the methods of registries");
}

/// M1: a file that registers a wrapper service and a normal one: each has its own type
fn case_c2_m1_wrapper_and_normal_service(session: &mut SessionInfo, w: &mut C2World) {
    let mut r = Report::default();
    r.check("the normal service keeps its own type", || {
        let labels = complete(session, &mut w.scratch, &c2_scratch("    const o = useService(\"c2_other\");\n    o.|"));
        assert!(labels.iter().any(|l| l == "otherMember"), "completion {:?}", &labels[..labels.len().min(20)]);
        assert!(!labels.iter().any(|l| l == "activateElement" || l == "isSmall"), "members of the wrapper on the other service: {:?}", &labels[..labels.len().min(20)]);
    });
    r.check("the normal service: hover has its member", || {
        expect_type_has(C2World::var(session, &w.consume_a, "other"), "other", &["otherMember"]);
    });
    if w.major >= 20 {
        r.check("Odoo 20: the wrapper service is the plugin", || {
            let labels = complete(session, &mut w.scratch, &c2_scratch("    const o = useService(\"c2_wrapped\");\n    o.|"));
            assert!(labels.iter().any(|l| l == "activateElement"), "completion {:?}", &labels[..labels.len().min(20)]);
            assert!(!labels.iter().any(|l| l == "otherMember"), "member of the other service on the wrapper");
        });
    }
    r.finish("C2 M1: wrapper and normal service in one file");
}

/// M2: two registrations of a service: `force` wins, then the module that depends on the other; else no wrong type
fn case_c2_m2_two_registrations(session: &mut SessionInfo, w: &mut C2World) {
    let mut r = Report::default();
    r.check("force: true wins over the module it overrides", || {
        let hover = C2World::var(session, &w.consume_b, "ovB");
        expect_type_has(hover.clone(), "ovB", &["fromB"]);
        expect_type_lacks(hover, "ovB", &["fromA"]);
    });
    r.check("no force: the module that depends on the other wins", || {
        let hover = C2World::var(session, &w.consume_b, "depB");
        expect_type_has(hover.clone(), "depB", &["fromB2"]);
        expect_type_lacks(hover, "depB", &["fromA2"]);
    });
    r.check("neither can be told: no wrong type", || {
        expect_type_lacks(C2World::var(session, &w.consume_e, "ambE"), "ambE", &["fromC2", "fromD"]);
    });
    r.finish("C2 M2: two registrations of one service");
}

/// L1: a service whose start returns `{}` gives no false error under ts_check
fn case_c2_l1_empty_service_under_ts_check(session: &mut SessionInfo, w: &mut C2World) {
    let mut r = Report::default();
    r.check("no error on the lines that use the empty service", || {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut found: Vec<(u32, String)> = vec![];
        while Instant::now() < deadline {
            if let Ok(ThreadMessage::TsServerDiagnostics(message)) = w.events.recv_timeout(Duration::from_millis(200)) {
                if message.file == w.checked.path {
                    found.extend(message.diagnostics.iter().map(|d| (d.range.start.line, d.message.clone())));
                }
                Odoo::handle_tsserver_new_diagnostics(session, message);
            }
        }
        let on_empty: Vec<&(u32, String)> = found.iter().filter(|(_, m)| m.contains("does not exist on type '{}'")).collect();
        assert!(on_empty.is_empty(), "false errors: {on_empty:?}");
    });
    r.finish("C2 L1: an empty service under ts_check");
}

/// L3: after a function with a parameter named `registry` the completion works, inside it it does not
fn case_c2_l3_parameter_named_registry(session: &mut SessionInfo, w: &mut C2World) {
    let mut r = Report::default();
    let head = "    const o = { start(env, registry) { registry.category(\"fields\").get(\"|\"); return {}; } };\n";
    r.check("inside the function: no key offered", || {
        let labels = complete(session, &mut w.scratch, &c2_scratch(head));
        assert!(!labels.iter().any(|l| l == "char"), "offers the fields: {} items", labels.len());
    });
    r.check("after the function: the keys of the fields", || {
        let body = format!("{}    registry.category(\"fields\").get(\"|\");", head.replace("get(\"|\")", "get(\"\")"));
        let labels = complete(session, &mut w.scratch, &c2_scratch(&body));
        assert!(labels.iter().any(|l| l == "char"), "completion after the function: {} items", labels.len());
    });
    r.finish("C2 L3: a parameter named registry");
}

/// L4: references in a template read the open text, not the disk
fn case_c2_l4_template_with_unsaved_changes(session: &mut SessionInfo, w: &mut C2World) {
    let mut r = Report::default();
    let at = cursor(&w.own, "add(\"|c2_svc|\"");
    r.check("three lines added in the editor: the use is at its new line", || {
        let text = format!("\n\n\n{}", w.tpl.original());
        w.tpl.set_text(session, &text);
        let used = site(&w.tpl, "env.services.|c2_svc|\"");
        let found = refs(session, &w.own, at);
        assert!(found.contains(&used), "references {found:?}, expected {used:?}");
    });
    r.check("the key replaced in the editor: the use is not listed", || {
        let text = w.tpl.original().replace("c2_svc", "c2_gone");
        w.tpl.set_text(session, &text);
        let found = refs(session, &w.own, at);
        assert!(!found.iter().any(|(path, _)| *path == w.tpl.path), "references {found:?}");
    });
    r.finish("C2 L4: a template with unsaved changes");
}

/// L5: closing a file without saving restores the types
fn case_c2_l5_close_without_saving(session: &mut SessionInfo, w: &mut C2World) {
    let mut r = Report::default();
    r.check("the service is typed again at once after the close", || {
        let renamed = w.own.original().replace("add(\"c2_svc\"", "add(\"c2_svc_renamed\"");
        w.own.set_text(session, &renamed);
        expect_type_lacks(C2World::var(session, &w.consume_a, "svc"), "svc, edited", &["svcMember"]);
        w.own.close(session);
        let hover = hover_until(session, &w.consume_a, "svc", "svcMember", 2);
        expect_type_has(hover, "svc, after the close", &["svcMember"]);
    });
    r.finish("C2 L5: close without saving");
}

/// L6: a new `.d.ts` file on disk, never opened, declares a service
fn case_c2_l6_new_d_ts_on_disk(session: &mut SessionInfo, w: &mut C2World) {
    let mut r = Report::default();
    let path = w.root.join("module_c2/static/src/@types/c2_extra.d.ts");
    r.check("before: the type of ours", || expect_type_has(C2World::var(session, &w.consume_a, "dts"), "dts", &["ours"]));
    r.check("the file is created on disk: its type is used", || {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let service = if w.major >= 18 { "{ start(): { dtsMember: number } }" } else { "{ dtsMember: number }" };
        fs::write(&path, format!("declare module \"services\" {{\n    export interface Services {{\n        c2_dts: {service};\n    }}\n}}\n")).unwrap();
        did_create(session, &path.sanitize());
        let hover = hover_until(session, &w.consume_a, "dts", "dtsMember", 3);
        expect_type_has(hover, "dts, after the file", &["dtsMember"]);
    });
    let _ = fs::remove_file(&path);
    r.finish("C2 L6: a new .d.ts on disk");
}

#[allow(dead_code)]
fn unused(_: Position) {}
