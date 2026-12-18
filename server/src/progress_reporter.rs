//! LSP work-done progress reporting.
//!
//! The client shows one progress at a time, "Odoo: Indexing":
//!
//! - the loading of Odoo is one progress, whatever the number of rebuilds it is made of
//!   ([`begin_scope`] / [`end_scope`]);
//! - after it, a rebuild shows a progress only once it lasts ([`PROGRESS_DELAY`]): the rebuild
//!   that follows an edit is over before;
//! - a rebuild that stops with work left (a request interrupts it) keeps its progress open, the
//!   rebuild that resumes it reports in it ([`rebuild_stopped`]).
//!
//! A reporter sends nothing by itself when it is dropped: the progress belongs to the server.

use std::time::{Duration, Instant};
use lsp_types::notification::{Notification, Progress};
use lsp_types::{ProgressParams, ProgressParamsValue, ProgressToken, WorkDoneProgress, WorkDoneProgressBegin, WorkDoneProgressCreateParams, WorkDoneProgressEnd, WorkDoneProgressReport};
use lsp_types::request::{Request, WorkDoneProgressCreate};

use crate::threads::SessionInfo;

/// Minimum delay between two consecutive report notifications.
const PROGRESS_REPORT_THROTTLE: Duration = Duration::from_millis(200);
/// How long a rebuild lasts before its progress is shown.
const PROGRESS_DELAY: Duration = Duration::from_millis(500);
const TITLE: &str = "Odoo: Indexing";

/// The progress the client shows, kept by the server (`SyncOdoo::progress`).
#[derive(Debug, Clone, Default)]
pub struct ProgressState {
    /// The token of the progress that is open.
    open: Option<i32>,
    /// Odoo is loading: the progress stays open from a rebuild to the next.
    scope: bool,
}

/// The client supports work-done progress (`window.workDoneProgress`). Without it no progress is
/// created or sent: `window/workDoneProgress/create` would wait for a response that never comes
/// and, in `--parse` mode, take the oldest message of the channel instead.
fn enabled(session: &SessionInfo) -> bool {
    session.sync_odoo.capabilities.window.as_ref().and_then(|window| window.work_done_progress).unwrap_or(false)
}

fn send(session: &SessionInfo, token: i32, progress: WorkDoneProgress) {
    session.send_notification(Progress::METHOD, ProgressParams {
        token: ProgressToken::Number(token),
        value: ProgressParamsValue::WorkDone(progress),
    });
}

/// The token of the open progress, opened if there is none.
fn open(session: &mut SessionInfo) -> Option<i32> {
    if !enabled(session) {
        return None;
    }
    if let Some(token) = session.sync_odoo.progress.open {
        return Some(token);
    }
    session.sync_odoo.progress_token += 1;
    let token = session.sync_odoo.progress_token;
    let _ = session.send_request::<WorkDoneProgressCreateParams, ()>(WorkDoneProgressCreate::METHOD, WorkDoneProgressCreateParams {
        token: ProgressToken::Number(token)
    });
    send(session, token, WorkDoneProgress::Begin(WorkDoneProgressBegin {
        title: TITLE.to_string(),
        cancellable: Some(false),
        message: None,
        percentage: None,
    }));
    session.sync_odoo.progress.open = Some(token);
    Some(token)
}

fn close(session: &mut SessionInfo) {
    if let Some(token) = session.sync_odoo.progress.open.take() {
        send(session, token, WorkDoneProgress::End(WorkDoneProgressEnd { message: None }));
    }
}

/// Odoo starts loading: one progress until [`end_scope`].
pub fn begin_scope(session: &mut SessionInfo) {
    session.sync_odoo.progress.scope = true;
    open(session);
}

pub fn end_scope(session: &mut SessionInfo) {
    session.sync_odoo.progress.scope = false;
    close(session);
}

/// A rebuild stopped. With `resumed` (work is left and a rebuild is requested) its progress
/// stays open for the rebuild that follows.
pub fn rebuild_stopped(session: &mut SessionInfo, resumed: bool) {
    if !session.sync_odoo.progress.scope && !resumed {
        close(session);
    }
}

/// Reports in the progress of the server, opened once the work lasts.
struct Reporter {
    started: Instant,
    last_report_time: Instant,
}

impl Reporter {
    fn new() -> Self {
        let now = Instant::now();
        // Far enough in the past that the first throttled report fires.
        Self { started: now, last_report_time: now - PROGRESS_REPORT_THROTTLE }
    }

    fn report(&mut self, session: &mut SessionInfo, message: impl FnOnce() -> String) {
        let now = Instant::now();
        if now - self.last_report_time < PROGRESS_REPORT_THROTTLE {
            return;
        }
        if session.sync_odoo.progress.open.is_none() && now - self.started < PROGRESS_DELAY {
            return;
        }
        let Some(token) = open(session) else { return };
        self.last_report_time = now;
        send(session, token, WorkDoneProgress::Report(WorkDoneProgressReport {
            cancellable: Some(false),
            message: Some(message()),
            percentage: None,
        }));
    }
}

/// Progress reporter that reports progress as a number of remaining items, throttled
pub struct ProgressReporterRemaining {
    reporter: Reporter,
}

impl ProgressReporterRemaining {
    #[must_use]
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self { reporter: Reporter::new() }
    }

    pub fn report_progress(&mut self, session: &mut SessionInfo, remaining: usize) {
        self.reporter.report(session, || format!("{remaining} items remaining"));
    }
}

/// Progress reporter that reports progress as a percentage
pub struct ProgressReporterPercentage {
    reporter: Reporter,
    what: &'static str,
    last_reported_progress: u32,
}

impl ProgressReporterPercentage {
    /// `what`: what the percentage is of ("modules").
    #[must_use]
    pub fn new(what: &'static str) -> Self {
        Self { reporter: Reporter::new(), what, last_reported_progress: 0 }
    }

    pub fn report_progress(&mut self, session: &mut SessionInfo, progress: u32) {
        if progress <= self.last_reported_progress || progress > 100 {
            return;
        }
        let what = self.what;
        self.reporter.report(session, || format!("{what} {progress}%"));
        self.last_reported_progress = progress;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::odoo::SyncOdoo;
    use lsp_types::MessageType;
    use lsp_types::notification::LogMessage;
    use lsp_server::Message;

    /// Without `window.workDoneProgress` (the `--parse` mode, a client that does not support
    /// it) nothing is sent, and no message already in the channel is taken.
    #[test]
    fn no_progress_without_client_support() {
        let mut sync_odoo = SyncOdoo::new();
        let (s, r) = crossbeam_channel::unbounded();
        let mut session = SessionInfo::new_from_custom_channel(s, r.clone(), None, &mut sync_odoo);
        session.log_message(MessageType::INFO, "before".to_string());
        begin_scope(&mut session);
        let mut reporter = ProgressReporterPercentage::new("modules");
        reporter.report_progress(&mut session, 50);
        end_scope(&mut session);
        let messages: Vec<Message> = r.try_iter().collect();
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(matches!(&messages[0], Message::Notification(n) if n.params["message"] == "before"));
    }

    /// A rebuild that stops with work left keeps its progress for the rebuild that resumes it; a short
    /// rebuild shows none; the loading of Odoo is one progress.
    #[test]
    fn one_progress_across_interrupted_rebuilds() {
        let mut sync_odoo = SyncOdoo::new();
        sync_odoo.capabilities.window = Some(lsp_types::WindowClientCapabilities {
            work_done_progress: Some(true),
            ..Default::default()
        });
        let (s, relay_in) = crossbeam_channel::unbounded::<Message>();
        let (out, r) = crossbeam_channel::unbounded::<Message>();
        let (responses, receiver) = crossbeam_channel::unbounded();
        // the client: answers every request by its id (`window/workDoneProgress/create`)
        std::thread::spawn(move || {
            for message in relay_in {
                if let Message::Request(request) = &message {
                    let _ = responses.send(Message::Response(lsp_server::Response { id: request.id.clone(), result: None, error: None }));
                }
                let _ = out.send(message);
            }
        });
        let mut session = SessionInfo::new_from_custom_channel(s, receiver, None, &mut sync_odoo);
        // everything the session sent up to now: it ends with a marker that goes through the same relay
        let kinds = |session: &SessionInfo, r: &crossbeam_channel::Receiver<Message>| -> Vec<(String, i64)> {
            session.log_message(MessageType::INFO, "sync".to_string());
            let mut seen = vec![];
            while let Ok(message) = r.recv_timeout(std::time::Duration::from_secs(10)) {
                match message {
                    Message::Notification(n) if n.method == LogMessage::METHOD && n.params["message"] == "sync" => break,
                    Message::Notification(n) if n.method == Progress::METHOD => {
                        seen.push((n.params["value"]["kind"].as_str().unwrap().to_string(), n.params["token"].as_i64().unwrap()))
                    }
                    Message::Request(r) => seen.push(("create".to_string(), r.params["token"].as_i64().unwrap())),
                    _ => {}
                }
            }
            seen
        };
        // a short rebuild
        let mut reporter = ProgressReporterRemaining::new();
        reporter.report_progress(&mut session, 3);
        rebuild_stopped(&mut session, false);
        assert_eq!(kinds(&session, &r), vec![], "a short rebuild shows no progress");
        // a long rebuild, interrupted with work left, then resumed and finished
        let mut reporter = ProgressReporterRemaining::new();
        std::thread::sleep(PROGRESS_DELAY);
        reporter.report_progress(&mut session, 300);
        rebuild_stopped(&mut session, true);
        let mut reporter = ProgressReporterRemaining::new();
        reporter.report_progress(&mut session, 100);
        rebuild_stopped(&mut session, false);
        let names = |kinds: Vec<(String, i64)>| kinds.into_iter().map(|(kind, token)| format!("{kind} {token}")).collect::<Vec<_>>();
        assert_eq!(names(kinds(&session, &r)), ["create 1", "begin 1", "report 1", "report 1", "end 1"]);
        // the loading: one progress whatever the number of rebuilds; even a short one reports in it
        begin_scope(&mut session);
        for _ in 0..3 {
            let mut reporter = ProgressReporterRemaining::new();
            reporter.report_progress(&mut session, 5);
            rebuild_stopped(&mut session, false);
        }
        end_scope(&mut session);
        assert_eq!(names(kinds(&session, &r)), ["create 2", "begin 2", "report 2", "report 2", "report 2", "end 2"]);
    }
}
