//! The reports of a Python file while it is typed: each didChange publishes them once, after the validation, without a
//! list that lacks them in between (a client would show them vanish and come back). The checks compare every publication
//! since the last look, not only the last one. A rebuild is held back with `serving_inline`, not with a delay.

use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use lsp_server::Message;
use lsp_types::notification::{Notification, PublishDiagnostics};
use lsp_types::request::{Request, WorkspaceDiagnosticRefresh};
use lsp_types::{Diagnostic, DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams, DocumentDiagnosticParams, DocumentDiagnosticReport, DocumentDiagnosticReportResult, NumberOrString, PartialResultParams, PublishDiagnosticsParams, TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem, VersionedTextDocumentIdentifier, WorkDoneProgressParams};
use odoo_ls_server::S;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::config::{ConfigEntry, ConfigKey};
use odoo_ls_server::core::diagnostics::{DiagnosticCode, DiagnosticSetting};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::features::pull_diagnostics::PullDiagnosticsFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

const MODEL: &str = "import missing_flick_ols  # noqa: F401
from odoo import models


class Flick(models.Model):
    _name = 'flick.model'
    _description = 'Flick'

    def use(self):
        return self.env['flick.nope']
";
const MANIFEST: &str = "{
    'name': 'flick',
    'name': 'flick',
    'depends': ['base', 'missing_flick_module'],
    'data': ['missing_flick.xml'],
}
";
const SYNTAX: &str = "OLS01000";

/// (line from 0, code) of each report of one publication
type Reports = Vec<(u32, String)>;

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let fixture = Fixture { _temp: temp, root };
        for (file, content) in [
            ("ws/flick/__manifest__.py", MANIFEST),
            ("ws/flick/__init__.py", "from . import model, user\n"),
            ("ws/flick/model.py", MODEL),
            ("ws/flick/user.py", "from .model import Flick  # noqa: F401\nimport missing_user_ols  # noqa: F401\n"),
            ("alone/script.py", "import missing_flick_ols  # noqa: F401\n"),
            ("lib/far/__manifest__.py", "{'name': 'far', 'depends': ['base']}\n"),
            ("lib/far/__init__.py", "from . import model\n"),
            ("lib/far/model.py", MODEL),
        ] {
            fs::create_dir_all(fixture.path(file).parent().unwrap()).unwrap();
            fs::write(fixture.path(file), content).unwrap();
        }
        fixture
    }

    fn path(&self, file: &str) -> PathBuf {
        self.root.join(file)
    }

    fn server(&self) -> (SyncOdoo, ConfigEntry) {
        let (mut odoo, mut config) = crate::common::setup_server(true);
        config.set_string_list(ConfigKey::AddonsPaths, [self.path("ws").sanitize(), self.path("lib").sanitize()]);
        odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&self.path("ws").sanitize()));
        (odoo, config)
    }
}

/// A document of the editor
struct Doc {
    path: String,
    version: i32,
}

impl Doc {
    fn open(session: &mut SessionInfo, path: &Path, text: &str) -> Self {
        Self::open_at(session, path.sanitize(), text)
    }

    fn open_at(session: &mut SessionInfo, path: String, text: &str) -> Self {
        Odoo::handle_did_open(session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&path), language_id: S!("python"), version: 1, text: text.to_string() },
        });
        Doc { path, version: 1 }
    }

    fn edit(&mut self, session: &mut SessionInfo, text: &str) {
        self.version += 1;
        Odoo::handle_did_change(session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: FileMgr::pathname2uri(&self.path), version: self.version },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: text.to_string() }],
        });
    }

    /// An edit whose rebuild does not run yet
    fn edit_held(&mut self, session: &mut SessionInfo, text: &str) {
        session.sync_odoo.serving_inline = true;
        self.edit(session, text);
        session.sync_odoo.serving_inline = false;
    }

    fn close(self, session: &mut SessionInfo) {
        Odoo::handle_did_close(session, DidCloseTextDocumentParams { text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(&self.path) } });
    }

    fn is_awaiting(&self, session: &SessionInfo) -> bool {
        session.file_mgr().get_file_info(&self.path).is_some_and(|info| session.file_mgr().is_awaiting_validation(info))
    }

    /// Every publication of the file since the last call, in order
    fn published(&self, session: &SessionInfo) -> Vec<Reports> {
        std::iter::from_fn(|| session._consume_message()).filter_map(|message| match message {
            Message::Notification(n) if n.method == PublishDiagnostics::METHOD => {
                let params: PublishDiagnosticsParams = serde_json::from_value(n.params).unwrap();
                (FileMgr::uri2pathname(params.uri.as_str()) == self.path).then(|| reports(&params.diagnostics))
            }
            _ => None,
        }).collect()
    }

    fn pulled(&self, session: &mut SessionInfo) -> Vec<Diagnostic> {
        let answer = PullDiagnosticsFeature::get(session, DocumentDiagnosticParams {
            text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(&self.path) },
            identifier: None,
            previous_result_id: None,
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: PartialResultParams::default(),
        });
        let Some(DocumentDiagnosticReportResult::Report(DocumentDiagnosticReport::Full(full))) = answer else { panic!("a full report") };
        full.full_document_diagnostic_report.items
    }
}

fn reports(diagnostics: &[Diagnostic]) -> Reports {
    let mut reports: Reports = diagnostics.iter().map(|d| match &d.code {
        Some(NumberOrString::String(code)) => (d.range.start.line, code.clone()),
        code => panic!("{code:?}"),
    }).collect();
    reports.sort();
    reports
}

fn down(reports: &Reports, lines: u32) -> Reports {
    reports.iter().map(|(line, code)| (line + lines, code.clone())).collect()
}

/// Runs the rebuild that was held: no file waits for its validation after it
fn rebuild(session: &mut SessionInfo) {
    BuildScheduler::process_rebuilds(session, false);
    settled(session);
}

fn settled(session: &SessionInfo) {
    assert!(!session.file_mgr().has_awaiting_validation(), "a file still waits for its validation after a rebuild");
}

/// The model file open, and its reports: one of the import (line 0) and one of the unknown model (line 9)
fn open_model(session: &mut SessionInfo, fixture: &Fixture) -> (Doc, Reports) {
    let mut doc = Doc::open(session, &fixture.path("ws/flick/model.py"), MODEL);
    // whatever was published at start, the whole list is known from an edit
    doc.edit(session, &format!("{MODEL}\n"));
    settled(session);
    let all = doc.published(session).pop().expect("the reports of the model file");
    assert_eq!(all.iter().map(|(line, _)| *line).collect::<Vec<_>>(), [0, 9], "{all:?}");
    doc.edit(session, MODEL);
    assert_eq!(doc.published(session), std::slice::from_ref(&all));
    (doc, all)
}

#[test]
fn test_python_edit_publishes_the_reports_once() {
    let fixture = Fixture::new();
    let (mut odoo, config) = fixture.server();
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let (mut doc, all) = open_model(&mut session, &fixture);
    let user = Doc::open(&mut session, &fixture.path("ws/flick/user.py"), "from .model import Flick  # noqa: F401\nimport missing_user_ols  # noqa: F401\n");
    doc.published(&session);
    for lines in 1..=3 {
        doc.edit(&mut session, &format!("{}{MODEL}", "\n".repeat(lines)));
        assert_eq!(doc.published(&session), [down(&all, lines as u32)], "{lines} lines above");
        settled(&session);
    }
    // the rebuild waits: nothing is published, whatever number of edits
    doc.edit_held(&mut session, &format!("\n{MODEL}"));
    doc.edit_held(&mut session, &format!("\n\n{MODEL}"));
    assert!(doc.is_awaiting(&session));
    assert!(!user.is_awaiting(&session), "a file that imports the edited one was not edited");
    assert_eq!(doc.published(&session), Vec::<Reports>::new(), "held");
    // a request builds without validation: it does not release the file
    BuildScheduler::process_rebuilds(&mut session, true);
    assert_eq!(doc.published(&session), Vec::<Reports>::new(), "built for a request");
    rebuild(&mut session);
    assert_eq!(doc.published(&session), [down(&all, 2)], "held, then built");
    // line ends of Windows; text of several bytes a character before the reports, added and typed in
    let crlf = MODEL.replace('\n', "\r\n");
    for (text, lines) in [(crlf.clone(), 0), (format!("\r\n{crlf}"), 1), (format!("# \u{457}\u{436}\u{430}\u{43a} \u{1f994}\n{MODEL}"), 1), (format!("# \u{457}\u{436}\u{430}\u{43a} \u{1f994}\u{1f994}\n{MODEL}"), 1)] {
        doc.edit(&mut session, &text);
        assert_eq!(doc.published(&session), [down(&all, lines)], "{text:?}");
    }
    // the last reports go: one empty list; a `noqa` hides them as well
    doc.edit(&mut session, "from odoo import models\nmodels\n");
    assert_eq!(doc.published(&session), [Reports::new()], "no report left");
    doc.edit(&mut session, "import missing_flick_ols  # noqa: F401\n");
    assert_eq!(doc.published(&session), [vec![all[0].clone()]]);
    doc.edit(&mut session, "import missing_flick_ols  # noqa\n");
    assert_eq!(doc.published(&session), [Reports::new()], "noqa");
    settled(&session);
}

/// The client waits for the reports of the file it edits: they come before those of the files that depend on it.
#[test]
fn test_edited_file_is_validated_before_its_dependents() {
    let fixture = Fixture::new();
    let names: Vec<String> = (0..8).map(|n| format!("dep_{n}")).collect();
    fs::write(fixture.path("ws/flick/__init__.py"), format!("from . import {}, model\n", names.join(", "))).unwrap();
    for name in &names {
        // uses the model by its name: only its validation depends on the edited file, and is queued at once
        fs::write(fixture.path(&format!("ws/flick/{name}.py")), format!("from odoo import models\nimport missing_user_ols  # noqa: F401\n\n\nclass User(models.Model):\n    _name = 'flick.{name}'\n    _description = 'User'\n\n    def call(self):\n        return self.env['flick.model'].use()\n")).unwrap();
    }
    let (mut odoo, config) = fixture.server();
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let (mut doc, _) = open_model(&mut session, &fixture);
    for file in ["model.py", "__manifest__.py"] {
        let text = if file == "model.py" { format!("\n{MODEL}") } else { format!("\n{MANIFEST}") };
        if file != "model.py" {
            doc = Doc::open(&mut session, &fixture.path("ws/flick").join(file), MANIFEST);
        }
        while session._consume_message().is_some() {}
        doc.edit(&mut session, &text);
        let files: Vec<String> = std::iter::from_fn(|| session._consume_message()).filter_map(|message| match message {
            Message::Notification(n) if n.method == PublishDiagnostics::METHOD => {
                let params: PublishDiagnosticsParams = serde_json::from_value(n.params).unwrap();
                Some(Path::new(&FileMgr::uri2pathname(params.uri.as_str())).file_name().unwrap().to_str().unwrap().to_string())
            }
            _ => None,
        }).collect();
        let first_dependent = files.iter().position(|name| name.starts_with("dep_")).expect("its dependents are validated again");
        assert!(files.iter().position(|name| name == file).is_some_and(|at| at < first_dependent), "{file}: {files:?}");
        settled(&session);
    }
}

#[test]
fn test_python_syntax_error_is_shown_at_once_with_the_other_reports() {
    let fixture = Fixture::new();
    let (mut odoo, config) = fixture.server();
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let (mut doc, all) = open_model(&mut session, &fixture);
    let split = |list: &Reports| -> (usize, Reports) {
        let others: Reports = list.iter().filter(|(_, code)| code != SYNTAX).cloned().collect();
        (list.len() - others.len(), others)
    };
    // the edits after the first one move the reports that it kept
    for lines in 0..=2 {
        doc.edit_held(&mut session, &format!("{}{MODEL}\nvalue = = 1\n", "\n".repeat(lines)));
        let at_once = doc.published(&session);
        assert_eq!(at_once.len(), 1, "{at_once:?}");
        let (errors, others) = split(&at_once[0]);
        assert!(errors > 0, "the syntax error is not shown at once: {at_once:?}");
        assert_eq!(others, down(&all, lines as u32), "the other reports, where they are now");
    }
    rebuild(&mut session);
    let built = doc.published(&session);
    assert_eq!(built.len(), 1, "{built:?}");
    let (errors, others) = split(&built[0]);
    assert!(errors > 0 && others == down(&all, 2), "{built:?}");
    // the error is fixed: the reports without it, at once
    doc.edit_held(&mut session, &format!("\n\n{MODEL}\nvalue = 1\n"));
    assert_eq!(doc.published(&session), [down(&all, 2)], "fixed");
    // the next edit is an ordinary one
    doc.edit_held(&mut session, &format!("\n{MODEL}\nvalue = 1\n"));
    assert_eq!(doc.published(&session), Vec::<Reports>::new(), "held after the fix");
    rebuild(&mut session);
    assert_eq!(doc.published(&session), [down(&all, 1)]);
    doc.edit(&mut session, MODEL);
    assert_eq!(doc.published(&session), std::slice::from_ref(&all));
    // the edit touches the name of the model: its report has no place any more
    doc.edit_held(&mut session, &MODEL.replace("'flick.nope']", "'flick.nope]"));
    let at_once = doc.published(&session);
    assert_eq!(at_once.len(), 1, "{at_once:?}");
    let (errors, others) = split(&at_once[0]);
    assert!(errors > 0 && others == all[..1], "{at_once:?}");
    doc.edit(&mut session, MODEL);
    assert_eq!(doc.published(&session), [all[..1].to_vec(), all], "fixed again: the report of the model needs the validation");
    settled(&session);
}

#[test]
fn test_python_file_closed_or_not_validated_keeps_no_old_report() {
    let fixture = Fixture::new();
    let (mut odoo, config) = fixture.server();
    let mut session = crate::common::create_init_session(&mut odoo, config);
    // saved and closed before the validation: a file of the workspace shows the reports of the new text
    let (mut doc, all) = open_model(&mut session, &fixture);
    let path = doc.path.clone();
    let saved = format!("\n{MODEL}");
    doc.edit_held(&mut session, &saved);
    fs::write(&path, &saved).unwrap();
    let watch = Doc { path: path.clone(), version: 0 };
    doc.close(&mut session);
    rebuild(&mut session);
    assert_eq!(watch.published(&session), [down(&all, 1)], "closed before the validation");

    // the server has to restart (too many files changed): what is known is published, nothing waits
    let mut doc = Doc::open(&mut session, Path::new(&path), &saved);
    doc.published(&session);
    doc.edit_held(&mut session, "import missing_flick_ols  # noqa: F401\n");
    session.sync_odoo.watched_file_updates = u32::MAX;
    assert!(!BuildScheduler::process_rebuilds(&mut session, false));
    settled(&session);
    assert_eq!(doc.published(&session), [Reports::new()], "no rebuild any more");
    session.sync_odoo.watched_file_updates = 0;
    rebuild(&mut session);
    assert_eq!(doc.published(&session), [all[..1].to_vec()], "rebuilt after all");
    // the same when the rebuild finds that it needs a restart
    doc.edit_held(&mut session, "\nimport missing_flick_ols  # noqa: F401\n");
    session.sync_odoo.need_rebuild = true;
    BuildScheduler::process_rebuilds(&mut session, false);
    settled(&session);
    assert_eq!(doc.published(&session), [Reports::new()], "restart needed");
    session.sync_odoo.need_rebuild = false;
    rebuild(&mut session);
    assert_eq!(doc.published(&session), [down(&all[..1].to_vec(), 1)], "rebuilt after all");

    // deleted, then closed
    doc.edit(&mut session, MODEL);
    doc.published(&session);
    doc.edit_held(&mut session, &saved);
    fs::remove_file(&path).unwrap();
    doc.close(&mut session);
    assert_eq!(watch.published(&session), [Reports::new()], "deleted");
    settled(&session);

    // a file of no workspace, that is its own entry while it is open
    let alone = fixture.path("alone/script.py");
    let mut doc = Doc::open(&mut session, &alone, "import missing_flick_ols  # noqa: F401\n");
    assert_eq!(doc.published(&session).last().map(Vec::len), Some(1), "a standalone file");
    doc.edit(&mut session, "\nimport missing_flick_ols  # noqa: F401\n");
    assert_eq!(doc.published(&session), [down(&all[..1].to_vec(), 1)]);
    let saved = "\n\nimport missing_flick_ols  # noqa: F401\n";
    doc.edit_held(&mut session, saved);
    fs::write(&alone, saved).unwrap();
    let watch = Doc { path: doc.path.clone(), version: 0 };
    doc.close(&mut session);
    rebuild(&mut session);
    assert_eq!(watch.published(&session), [Reports::new()], "a standalone file closed before its validation");

    // the comments count from the first text on
    let silent = Doc::open(&mut session, &fixture.path("alone/silent.py"), "import missing_flick_ols  # noqa\n");
    assert!(silent.published(&session).iter().all(Vec::is_empty), "noqa in a standalone file just opened");
    silent.close(&mut session);

    // the files are dropped (a reset)
    let mut doc = Doc::open(&mut session, &alone, saved);
    doc.edit(&mut session, "import missing_flick_ols  # noqa: F401\n");
    assert_eq!(doc.published(&session).last().map(Vec::len), Some(1));
    doc.edit_held(&mut session, saved);
    FileMgr::clear(&mut session);
    settled(&session);
    assert_eq!(doc.published(&session), [Reports::new()], "dropped");
}

#[test]
fn test_manifest_edit_publishes_the_reports_once() {
    let fixture = Fixture::new();
    let (mut odoo, config) = fixture.server();
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let mut doc = Doc::open(&mut session, &fixture.path("ws/flick/__manifest__.py"), MANIFEST);
    doc.edit(&mut session, &format!("{MANIFEST}\n"));
    let all = doc.published(&session).pop().expect("the reports of the manifest");
    // the key, the dependency and the data file come from three steps
    assert_eq!(all.iter().map(|(line, _)| *line).collect::<Vec<_>>(), [2, 3, 4], "{all:?}");
    doc.edit(&mut session, &format!("\n{MANIFEST}"));
    assert_eq!(doc.published(&session), [down(&all, 1)]);
    settled(&session);
    doc.edit_held(&mut session, &format!("\n\n{MANIFEST}"));
    assert_eq!(doc.published(&session), Vec::<Reports>::new(), "held");
    rebuild(&mut session);
    assert_eq!(doc.published(&session), [down(&all, 2)]);
    doc.edit(&mut session, "{\n    'name': 'flick',\n    'depends': ['base'],\n}\n");
    assert_eq!(doc.published(&session), [Reports::new()], "no report left");
    settled(&session);
}

/// A file whose reports do not wait for its validation publishes its syntax errors, and that they are gone, at once.
#[test]
fn test_python_file_that_is_not_validated_publishes_at_once() {
    let fixture = Fixture::new();
    let (mut odoo, mut config) = fixture.server();
    config.set_str(ConfigKey::ModulesScope, S!("dependencies"));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let addons = session.sync_odoo.addons_namespace().unwrap();
    assert!(!SyncOdoo::is_module_loaded(&session, addons, "far"), "no module of the workspace needs it");
    let partner = Path::new(&std::env::var("COMMUNITY_PATH").unwrap()).join("odoo/addons/base/models/res_partner.py");
    let text = fs::read_to_string(&partner).unwrap();
    // with the lines of its reports; those of Odoo itself depend on its version
    let far = fixture.path("lib/far/model.py").sanitize();
    for (path, text, lines) in [(partner.sanitize(), text.as_str(), None), (S!("untitled:Untitled-1"), MODEL, Some(vec![])), (far, MODEL, Some(vec![0, 9]))] {
        let mut doc = Doc::open_at(&mut session, path.clone(), text);
        let opened = doc.published(&session).pop().unwrap_or_default();
        if let Some(lines) = lines {
            assert_eq!(opened.iter().map(|(line, _)| *line).collect::<Vec<_>>(), lines, "{path}");
        }
        doc.edit_held(&mut session, &format!("{text}\nvalue = = 1\n"));
        assert!(!doc.is_awaiting(&session), "{path}");
        let at_once = doc.published(&session);
        assert!(at_once.len() == 1 && !at_once[0].is_empty() && at_once[0].iter().all(|(_, code)| code == SYNTAX), "{path}: {at_once:?}");
        doc.edit_held(&mut session, &format!("{text}\nvalue = 1\n"));
        assert_eq!(doc.published(&session), [Reports::new()], "{path}");
        rebuild(&mut session);
        // the reports it had when it was opened are back
        assert_eq!(doc.published(&session), if opened.is_empty() { vec![] } else { vec![opened] }, "{path}");
        doc.close(&mut session);
        rebuild(&mut session);
    }
}

/// A client that pulls the diagnostics between the edit and its validation gets the reports where they are now.
#[test]
fn test_python_pull_before_the_validation() {
    let fixture = Fixture::new();
    let (mut odoo, config) = fixture.server();
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let (mut doc, all) = open_model(&mut session, &fixture);
    // the requests of the server are read, and none is answered
    let (sender, sent) = crossbeam_channel::unbounded();
    let (_, unanswered) = crossbeam_channel::unbounded();
    let mut session = SessionInfo::new_from_custom_channel(sender, unanswered, None, session.sync_odoo);
    let uri = serde_json::to_value(FileMgr::pathname2uri(&doc.path)).unwrap();
    let refreshes = || {
        let messages: Vec<Message> = sent.try_iter().collect();
        assert!(!messages.iter().any(|m| matches!(m, Message::Notification(n) if n.method == PublishDiagnostics::METHOD && n.params["uri"] == uri)), "an open file is not pushed");
        messages.iter().filter(|m| matches!(m, Message::Request(r) if r.method == WorkspaceDiagnosticRefresh::METHOD)).count()
    };
    session.sync_odoo.pull_diagnostics = true;
    // text of several bytes a character, on the line of a report too
    let text = MODEL.replace("        return", "        '\u{457}\u{436}\u{430}\u{43a} \u{1f994}'; return");
    doc.edit(&mut session, &text);
    refreshes();
    doc.edit_held(&mut session, &format!("# \u{457}\u{436}\u{430}\u{43a} \u{1f994}\n{text}"));
    let before = doc.pulled(&mut session);
    assert_eq!(reports(&before), down(&all, 1), "before the validation");
    assert_eq!(refreshes(), 0, "nothing new to pull yet");
    rebuild(&mut session);
    assert_eq!(refreshes(), 1, "validated");
    let after = doc.pulled(&mut session);
    assert_eq!(reports(&after), down(&all, 1), "after it");
    let ranges = |list: &[Diagnostic]| -> Vec<_> {
        let mut ranges: Vec<_> = list.iter().map(|d| (d.range.start.line, d.range.start.character, d.range.end.character)).collect();
        ranges.sort();
        ranges
    };
    assert_eq!(ranges(&before), ranges(&after), "the reports were moved to their places");
}

/// The mark of an unused import while the file is edited
#[test]
fn test_unused_import_while_typing() {
    let fixture = Fixture::new();
    let (mut odoo, config) = fixture.server();
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let unused = |line: u32| (line, S!("OLS02003"));
    let text = "import os\nimport sys\nsys.path\n";
    let mut doc = Doc::open(&mut session, &fixture.path("ws/flick/user.py"), "x = 1\n");
    doc.edit(&mut session, text);
    assert_eq!(doc.published(&session).pop(), Some(vec![unused(0)]));
    doc.edit(&mut session, &format!("\n{text}"));
    assert_eq!(doc.published(&session), [vec![unused(1)]], "a line above");
    doc.edit(&mut session, &format!("{text}os.getcwd()\n"));
    assert_eq!(doc.published(&session), [Reports::new()], "used");
    doc.edit(&mut session, text);
    assert_eq!(doc.published(&session), [vec![unused(0)]], "unused again");
    // the text cannot be parsed: the mark stays where it was, and there is no new one
    let marks = |session: &SessionInfo, doc: &Doc, what: &str| -> Reports {
        let published = doc.published(session);
        assert!(!published.is_empty(), "{what}");
        let marks: Vec<Reports> = published.into_iter().map(|reports| {
            assert!(reports.iter().any(|(_, code)| code == SYNTAX), "{what}: {reports:?}");
            reports.into_iter().filter(|(_, code)| code != SYNTAX).collect()
        }).collect();
        assert!(marks.iter().all(|reports| *reports == marks[0]), "{what}: {marks:?}");
        marks[0].clone()
    };
    doc.edit(&mut session, "import os\nimport sys\nsys.path.(\n");
    assert_eq!(marks(&session, &doc, "broken"), [unused(0)]);
    doc.edit(&mut session, "\nimport os\nimport sys\nsys.path.(\n");
    assert_eq!(marks(&session, &doc, "a line above, still broken"), [unused(1)]);
    doc.edit(&mut session, "\nimport os\nimport sys\nos.path.(\n");
    let published = doc.published(&session);
    assert!(published.last().unwrap().iter().all(|(_, code)| code == SYNTAX), "used in the broken text: {published:?}");
    doc.edit(&mut session, &format!("\n{text}"));
    assert_eq!(doc.published(&session).pop(), Some(vec![unused(1)]), "fixed");
    settled(&session);

    // a script of the module that nothing imports is looked at once it is open
    let script = fixture.path("ws/flick/migrations/18.0.1.0/pre-x.py");
    fs::create_dir_all(script.parent().unwrap()).unwrap();
    fs::write(&script, "import os\n").unwrap();
    let mut doc = Doc::open(&mut session, &script, "import os\n");
    doc.edit(&mut session, "\nimport os\n");
    assert_eq!(doc.published(&session).pop(), Some(vec![unused(1)]));
}

/// The mark of an unused variable while the file is edited
#[test]
fn test_unused_variable_while_typing() {
    let fixture = Fixture::new();
    let (mut odoo, mut config) = fixture.server();
    config.set_diagnostic_setting(DiagnosticCode::OLS02004, DiagnosticSetting::Hint);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let unused = |line: u32| (line, S!("OLS02004"));
    let text = "import sys\n\n\ndef f():\n    x = 1\n";
    let mut doc = Doc::open(&mut session, &fixture.path("ws/flick/user.py"), "y = 1\n");
    doc.edit(&mut session, &format!("{text}    return sys\n"));
    assert_eq!(doc.published(&session).pop(), Some(vec![unused(4)]));
    doc.edit(&mut session, &format!("{text}    return sys, x\n"));
    assert_eq!(doc.published(&session), [Reports::new()], "used");
    doc.edit(&mut session, &format!("{text}    return sys\n"));
    assert_eq!(doc.published(&session), [vec![unused(4)]], "unused again");
    // the text cannot be parsed: the mark stays where it was, and there is no new one
    for (above, line) in [("", 4), ("\n", 5)] {
        doc.edit(&mut session, &format!("{above}{text}    z = 1\n    sys.\n"));
        let published = doc.published(&session);
        assert!(!published.is_empty());
        for reports in published {
            assert!(reports.iter().any(|(_, code)| code == SYNTAX), "{reports:?}");
            assert_eq!(reports.into_iter().filter(|(_, code)| code != SYNTAX).collect::<Reports>(), [unused(line)]);
        }
    }
    settled(&session);
}
