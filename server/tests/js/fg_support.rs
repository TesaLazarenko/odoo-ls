//! What the tests of packages F and G share (docs/work/js-impl/DESIGN-FG.md): a temporary addons root with its own
//! modules, the session (with TypeScript when `TYPESCRIPT_COMMAND` is set and the test asks for it), the diagnostics of a
//! file compared with what the design says about code, severity, range, message and suggestion, and the settings that
//! turn a code off.
//!
//! Nothing here names a code that the server does not define yet: a code is a string, and `DiagnosticCode` is parsed
//! at run time, so that the crate compiles before the code exists and a missing code shows as a red test.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant};

use assert_fs::TempDir;
use crossbeam_channel::Receiver;
use lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString, Range};
use odoo_ls_server::core::config::ConfigEntry;
use odoo_ls_server::core::diagnostics::{DiagnosticCode, DiagnosticSetting};
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::threads::{SessionInfo, ThreadMessage};

use crate::common;
use crate::js_owl_helpers::edit::*;
use crate::registry_support::{odoo_major, Rig};

pub const WARNING: DiagnosticSeverity = DiagnosticSeverity::WARNING;
pub const INFO: DiagnosticSeverity = DiagnosticSeverity::INFORMATION;
pub const ERROR: DiagnosticSeverity = DiagnosticSeverity::ERROR;

/// `1`: Owl 3 (Odoo 20), `0`: Owl 2 (Odoo 17 to 19)
pub fn owl3() -> bool {
    odoo_major() >= 20
}

pub fn write(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// A temporary addons root, which the test fills with its own modules. With `typescript`, the session starts TypeScript
/// when `TYPESCRIPT_COMMAND` is set.
pub fn rig(typescript: bool) -> Rig {
    let temp = TempDir::new().expect("temp addons root");
    let root = fs::canonicalize(temp.path()).unwrap();
    Rig { _temp: temp, root, major: odoo_major(), typescript: if typescript { common::typescript_command() } else { None } }
}

/// A second addons root (modules that are not in the workspace)
pub fn extra_root() -> (TempDir, PathBuf) {
    let temp = TempDir::new().expect("second addons root");
    let root = fs::canonicalize(temp.path()).unwrap();
    (temp, root)
}

pub fn manifest(name: &str, depends: &[&str], data: &[&str]) -> String {
    let depends: Vec<String> = depends.iter().map(|d| format!("'{d}'")).collect();
    let data: Vec<String> = data.iter().map(|d| format!("'{d}'")).collect();
    format!(
        "{{
    'name': '{name}',
    'version': '1.0',
    'depends': [{}],
    'data': [{}],
    'assets': {{
        'web.assets_backend': ['{name}/static/src/**/*'],
        'web.assets_unit_tests': ['{name}/static/tests/**/*'],
    }},
    'installable': True,
}}
",
        depends.join(", "),
        data.join(", "),
    )
}

/// `__manifest__.py` and `__init__.py` of a module
pub fn write_module(root: &Path, name: &str, depends: &[&str], data: &[&str]) {
    write(root, &format!("{name}/__manifest__.py"), &manifest(name, depends, data));
    write(root, &format!("{name}/__init__.py"), "");
}

/// `diagnostic_settings = { code = setting }`, parsed at run time; a code the server does not define yet fails the test
pub fn set_setting(config: &mut ConfigEntry, code: &str, setting: DiagnosticSetting) {
    let parsed = DiagnosticCode::from_str(code).unwrap_or_else(|_| panic!("the server defines no diagnostic code {code} yet"));
    config.set_diagnostic_setting(parsed, setting);
}

pub fn apply_settings(config: &mut ConfigEntry, settings: &[(&str, DiagnosticSetting)]) {
    for (code, setting) in settings {
        set_setting(config, code, *setting);
    }
}

/// A session without a hand written setup line: `fg_start!(rig, odoo, session, events)` or
/// `fg_start!(rig, odoo, session, events, dependencies, &[extra paths], &[(code, setting)])`
macro_rules! fg_start {
    ($rig:expr, $odoo:ident, $session:ident, $events:ident) => {
        fg_start!($rig, $odoo, $session, $events, false, &[], &[]);
    };
    ($rig:expr, $odoo:ident, $session:ident, $events:ident, $deps:expr, $extra:expr, $settings:expr) => {
        let _one_typescript = $rig.typescript.as_ref().map(|_| crate::test_typescript_bridge::one_at_a_time());
        let (mut $odoo, mut config) = $rig.server($deps, $extra);
        $crate::fg_support::apply_settings(&mut config, $settings);
        #[allow(unused_variables, unused_mut)]
        let (mut $session, $events) = $rig.session(&mut $odoo, config);
    };
}
pub(crate) use fg_start;

// ————————————————————————————————————————————————— diagnostics ————————————————————————————————————————————————————

pub fn code_str(d: &Diagnostic) -> String {
    match &d.code {
        Some(NumberOrString::String(code)) => code.clone(),
        Some(NumberOrString::Number(n)) => n.to_string(),
        None => String::new(),
    }
}

/// The diagnostics of the file as the client gets them; the file must be known to the server, so that "nothing" is not
/// the answer for a file that was never loaded
pub fn diags(session: &mut SessionInfo, path: &str) -> Vec<Diagnostic> {
    assert!(session.file_mgr().get_file_info(path).is_some(), "the server does not know {path}");
    diagnostics_of(session, path)
}

/// `(code, line)` of every diagnostic of the file, for the messages of failures
pub fn summary(session: &mut SessionInfo, path: &str) -> Vec<(String, u32)> {
    diags(session, path).iter().map(|d| (code_str(d), d.range.start.line)).collect()
}

/// What one report must be
#[derive(Clone, Debug)]
pub struct Want {
    pub range: Range,
    pub severity: DiagnosticSeverity,
    pub message: String,
    /// The first name of `data.suggestions` (`Diag::with_suggestions`), when the report offers one
    pub suggestion: Option<String>,
}

pub fn want(range: Range, severity: DiagnosticSeverity, message: impl Into<String>) -> Want {
    Want { range, severity, message: message.into(), suggestion: None }
}

impl Want {
    pub fn suggests(mut self, name: &str) -> Want {
        self.suggestion = Some(name.to_string());
        self
    }
}

pub fn suggestions_of(d: &Diagnostic) -> Vec<String> {
    d.data.as_ref()
        .and_then(|data| data.get("suggestions"))
        .and_then(|s| s.as_array())
        .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

fn show(d: &Diagnostic) -> String {
    format!("{}:{}-{}:{} {:?} {:?} {:?}", d.range.start.line, d.range.start.character, d.range.end.line, d.range.end.character, d.severity, d.message, suggestions_of(d))
}

fn show_want(w: &Want) -> String {
    format!("{}:{}-{}:{} {:?} {:?} {:?}", w.range.start.line, w.range.start.character, w.range.end.line, w.range.end.character, w.severity, w.message, w.suggestion)
}

/// The reports of `code` in the file, sorted by place
pub fn reports(session: &mut SessionInfo, path: &str, code: &str) -> Vec<Diagnostic> {
    let mut found: Vec<Diagnostic> = diags(session, path).into_iter().filter(|d| code_str(d) == code).collect();
    found.sort_by_key(|d| (d.range.start.line, d.range.start.character, d.message.clone()));
    found
}

#[track_caller]
fn compare(found: Vec<Diagnostic>, wants: &[Want], code: &str, path: &str) {
    let mut wants = wants.to_vec();
    wants.sort_by_key(|w| (w.range.start.line, w.range.start.character, w.message.clone()));
    let name = path.rsplit('/').next().unwrap_or(path);
    let listing = || format!("\n  expected {:#?}\n  found    {:#?}", wants.iter().map(show_want).collect::<Vec<_>>(), found.iter().map(show).collect::<Vec<_>>());
    assert_eq!(found.len(), wants.len(), "{code} in {name}: {} reports, expected {}{}", found.len(), wants.len(), listing());
    for (d, w) in found.iter().zip(wants.iter()) {
        assert_eq!(d.range, w.range, "{code} in {name}: range of {:?}{}", d.message, listing());
        assert_eq!(d.severity, Some(w.severity), "{code} in {name}: severity of {:?}{}", d.message, listing());
        assert_eq!(d.message, w.message, "{code} in {name}: message at {:?}{}", d.range, listing());
        if let Some(suggestion) = &w.suggestion {
            let offered = suggestions_of(d);
            assert_eq!(offered.first(), Some(suggestion), "{code} in {name}: suggestions of {:?} are {offered:?}{}", d.message, listing());
        }
    }
}

/// The reports of `code` in the file are exactly `wants`: the code, the severity, the range, the message and, where a
/// suggestion is named, the first suggestion. An empty list is the check that the file is silent about this code.
#[track_caller]
pub fn expect_reports(session: &mut SessionInfo, path: &str, code: &str, wants: &[Want]) {
    let found = reports(session, path, code);
    compare(found, wants, code, path);
}

/// The same for the reports that start on `line`
#[track_caller]
pub fn expect_reports_on(session: &mut SessionInfo, path: &str, code: &str, line: u32, wants: &[Want]) {
    let found = on_line(session, path, code, line);
    compare(found, wants, code, path);
}

/// The file has no report of `code`
#[track_caller]
pub fn expect_silent(session: &mut SessionInfo, path: &str, code: &str) {
    let found = reports(session, path, code);
    assert!(found.is_empty(), "{code} in {}: expected none, found {:?}", path.rsplit('/').next().unwrap_or(path), found.iter().map(show).collect::<Vec<_>>());
}

/// None of `codes` is reported in the file
#[track_caller]
pub fn expect_silent_all(session: &mut SessionInfo, path: &str, codes: &[&str]) {
    for code in codes {
        expect_silent(session, path, code);
    }
}

/// The number of reports of `code` in the file
pub fn count(session: &mut SessionInfo, path: &str, code: &str) -> usize {
    reports(session, path, code).len()
}

/// The reports of `code` whose range starts on `line`
pub fn on_line(session: &mut SessionInfo, path: &str, code: &str, line: u32) -> Vec<Diagnostic> {
    reports(session, path, code).into_iter().filter(|d| d.range.start.line == line).collect()
}

// ————————————————————————————————————————————— TypeScript diagnostics —————————————————————————————————————————————

/// Takes the diagnostics TypeScript pushes off the channel and hands them to the server, until `done` says enough or
/// the time is up. `done` gets the files with a semantic diagnostic of the given code seen so far.
pub fn pump_until(session: &mut SessionInfo, events: &Receiver<ThreadMessage>, timeout: Duration, mut done: impl FnMut(&[(String, Vec<String>)]) -> bool) {
    let deadline = Instant::now() + timeout;
    let mut seen: Vec<(String, Vec<String>)> = vec![];
    while Instant::now() < deadline {
        if done(&seen) {
            break;
        }
        match events.recv_timeout(Duration::from_millis(100)) {
            Ok(ThreadMessage::TsServerDiagnostics(message)) => {
                seen.push((message.file.clone(), message.diagnostics.iter().map(|d| d.code.clone()).collect()));
                Odoo::handle_tsserver_new_diagnostics(session, message);
            }
            Ok(_) | Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        }
    }
}

/// Waits until TypeScript has answered for every one of `paths` with a diagnostic whose code ends with `sentinel`
pub fn wait_for_typescript(session: &mut SessionInfo, events: &Receiver<ThreadMessage>, paths: &[&str], sentinel: &str) {
    pump_until(session, events, Duration::from_secs(60), |seen| {
        paths.iter().all(|path| seen.iter().any(|(file, codes)| file == path && codes.iter().any(|c| c.ends_with(sentinel))))
    });
}
