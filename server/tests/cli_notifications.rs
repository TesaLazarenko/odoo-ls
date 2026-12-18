//! What `--parse` makes of the notifications the server sends (`CliBackend::notification_event`, docs/work/lsp-reports/PLAN.md,
//! lsp3): the log and the diagnostics are events of `output.json`, the notifications that only an editor reads give none, and
//! none of them is an error.
use lsp_server::Notification;
use lsp_types::notification::{LogMessage, Notification as _, Progress, PublishDiagnostics, ShowMessage};
use lsp_types::{Diagnostic, DiagnosticSeverity, LogMessageParams, MessageType, Position, PublishDiagnosticsParams, Range, ShowMessageParams, Uri};
use odoo_ls_server::cli_backend::CliBackend;
use odoo_ls_server::core::odoo::OdooNotification;
use serde_json::{json, Value};

fn notification(method: &str, params: Value) -> Notification {
    Notification { method: method.to_string(), params }
}

#[test]
/// `$Odoo/loadingStatusUpdate` (and the other `$Odoo/...` notifications) give no event
fn editor_only_notifications_give_no_event() {
    let loading = notification(OdooNotification::LoadingStatusUpdate.as_str(), json!({"status": "loading", "percent": 50}));
    assert_eq!(CliBackend::notification_event(loading), None);
    for method in [
        OdooNotification::JsLsStatus, OdooNotification::InvalidPythonPath, OdooNotification::DiagnosticConfig,
        OdooNotification::RestartNeeded, OdooNotification::SetConfiguration,
    ] {
        assert_eq!(CliBackend::notification_event(notification(method.as_str(), json!({}))), None, "{}", method.as_str());
    }
    // a method of the editors that this server has no name for yet: still no event
    assert_eq!(CliBackend::notification_event(notification("$Odoo/somethingNew", json!(null))), None);
}

#[test]
/// `window/logMessage` is a `log` event with its severity and its text, as before
fn log_message_is_a_log_event() {
    let params = serde_json::to_value(LogMessageParams { typ: MessageType::WARNING, message: "a warning".to_string() }).unwrap();
    let event = CliBackend::notification_event(notification(LogMessage::METHOD, params)).expect("a log event");
    assert_eq!(event, json!({"type": "log", "severity": 2, "message": "a warning"}));
}

#[test]
/// `textDocument/publishDiagnostics` is a `diagnostic` event with the uri, the version and the diagnostics, as before
fn publish_diagnostics_is_a_diagnostic_event() {
    let uri: Uri = "file:///tmp/a.py".parse().unwrap();
    let diagnostic = Diagnostic {
        range: Range::new(Position::new(1, 2), Position::new(1, 5)),
        severity: Some(DiagnosticSeverity::WARNING),
        code: Some(lsp_types::NumberOrString::String("OLS01000".to_string())),
        message: "text".to_string(),
        ..Default::default()
    };
    let params = serde_json::to_value(PublishDiagnosticsParams { uri, diagnostics: vec![diagnostic.clone()], version: Some(3) }).unwrap();
    let event = CliBackend::notification_event(notification(PublishDiagnostics::METHOD, params)).expect("a diagnostic event");
    assert_eq!(event["type"], "diagnostic");
    assert_eq!(event["uri"], "file:///tmp/a.py");
    assert_eq!(event["version"], 3);
    assert_eq!(event["diagnostics"], json!([serde_json::to_value(&diagnostic).unwrap()]));
    // nothing else is in the event
    assert_eq!(event.as_object().unwrap().len(), 4, "{event}");
}

#[test]
/// A notification that the editors only show (`window/showMessage`, `$/progress`) is left out: `notify_user` sends its text
/// as a log message as well
fn editor_only_standard_notifications_give_no_event() {
    let show = serde_json::to_value(ShowMessageParams { typ: MessageType::INFO, message: "text".to_string() }).unwrap();
    assert_eq!(CliBackend::notification_event(notification(ShowMessage::METHOD, show)), None);
    assert_eq!(CliBackend::notification_event(notification(Progress::METHOD, json!({"token": "t", "value": {"kind": "end"}}))), None);
}

#[test]
/// A notification that nothing knows is no event either, and it does not panic
fn unknown_notification_gives_no_event() {
    assert_eq!(CliBackend::notification_event(notification("custom/unknown", json!({"a": 1}))), None);
}

#[test]
/// Parameters that do not parse give no event instead of a panic
fn malformed_parameters_give_no_event() {
    assert_eq!(CliBackend::notification_event(notification(LogMessage::METHOD, json!({"nonsense": true}))), None);
    assert_eq!(CliBackend::notification_event(notification(PublishDiagnostics::METHOD, json!(1))), None);
}
