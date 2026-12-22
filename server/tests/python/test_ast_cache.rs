//! An eviction from the AST/text cache (`ast_cache_size`) is not a change of the file: opening it or a
//! file watcher event with the same content does not rebuild it, while a change made on disk during the
//! eviction is still seen.

use std::fs;
use std::path::PathBuf;

use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::core::symbols::symbol_keys::SymbolKey;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

const CONTENT: &str = "class Foo:\n    pass\n\nfoo = Foo()\n";

/// A standalone file that is built (through a hover, as a feature would) but not open in the editor.
fn built_unopened_file(session: &mut SessionInfo, name: &str) -> (PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("odoo_ls_ast_cache_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).expect("Failed to create temp dir");
    let file = dir.join(format!("{name}.py"));
    fs::write(&file, CONTENT).expect("Failed to write python file");
    let path = file.sanitize();
    let result = Odoo::handle_hover(session, lsp_types::HoverParams {
        text_document_position_params: lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(&path) },
            position: lsp_types::Position { line: 3, character: 1 },
        },
        work_done_progress_params: lsp_types::WorkDoneProgressParams::default(),
    });
    assert!(result.is_ok(), "hover on {path} failed: {:?}", result.err());
    assert!(class_symbol(session, &path, "Foo").is_some(), "{path} is expected to be built");
    (dir, path)
}

fn class_symbol(session: &mut SessionInfo, path: &str, name: &str) -> Option<SymbolKey> {
    let file_symbol = odoo_ls_server::core::odoo::SyncOdoo::get_symbol_of_opened_file(session, std::path::Path::new(path))?;
    session.st().get_symbol(file_symbol.into(), (&[], &[name]), u32::MAX).first().copied()
}

fn evict(session: &mut SessionInfo, path: &str) {
    let file_info = session.file_mgr().get_file_info(path).expect("file info");
    assert!(!session.file_mgr()[file_info].opened);
    session.file_mgr_mut()[file_info].evict_ast();
}

fn watcher_event(session: &mut SessionInfo, path: &str) {
    Odoo::handle_did_change_watched_files(session, lsp_types::DidChangeWatchedFilesParams {
        changes: vec![lsp_types::FileEvent { uri: FileMgr::pathname2uri(path), typ: lsp_types::FileChangeType::CHANGED }],
    });
}

/// `didOpen` of an evicted file with the content it was indexed with: no unload and rebuild of its symbols.
pub fn test_did_open_of_evicted_file_is_not_a_change(mut session: SessionInfo) {
    let (dir, path) = built_unopened_file(&mut session, "did_open");
    let foo = class_symbol(&mut session, &path, "Foo");
    evict(&mut session, &path);
    Odoo::handle_did_open(&mut session, lsp_types::DidOpenTextDocumentParams {
        text_document: lsp_types::TextDocumentItem {
            uri: FileMgr::pathname2uri(&path),
            language_id: "python".to_string(),
            version: 1,
            text: CONTENT.to_string(),
        },
    });
    assert_eq!(class_symbol(&mut session, &path, "Foo"), foo, "the symbols of an unchanged file must not be rebuilt");
    let _ = fs::remove_dir_all(dir);
}

/// A file watcher event without change of an evicted file: no rebuild, and it does not count towards the
/// restart after too many updates.
pub fn test_watcher_event_of_unchanged_evicted_file_is_not_a_change(mut session: SessionInfo) {
    let (dir, path) = built_unopened_file(&mut session, "watcher");
    let foo = class_symbol(&mut session, &path, "Foo");
    let updates = session.sync_odoo.watched_file_updates;
    evict(&mut session, &path);
    watcher_event(&mut session, &path);
    assert_eq!(class_symbol(&mut session, &path, "Foo"), foo, "the symbols of an unchanged file must not be rebuilt");
    assert_eq!(session.sync_odoo.watched_file_updates, updates);
    let _ = fs::remove_dir_all(dir);
}

/// A file changed on disk while it was evicted, then reloaded by a feature before the watcher event
/// arrives: the event still rebuilds it.
pub fn test_change_on_disk_during_eviction_is_seen(mut session: SessionInfo) {
    let (dir, path) = built_unopened_file(&mut session, "changed");
    evict(&mut session, &path);
    fs::write(&path, format!("{CONTENT}\nclass Bar:\n    pass\n")).expect("Failed to write python file");
    // a feature reloads the AST (and its text) from disk
    let file_info = session.file_mgr().get_file_info(&path).expect("file info");
    FileMgr::ensure_ast(&mut session, file_info);
    assert!(class_symbol(&mut session, &path, "Bar").is_none(), "nothing rebuilt the symbols yet");
    watcher_event(&mut session, &path);
    assert!(class_symbol(&mut session, &path, "Bar").is_some(), "the change on disk must rebuild the file");
    let _ = fs::remove_dir_all(dir);
}

/// The value of a type alias is kept for each text of its file: an edit that leaves its name where it was is seen by
/// the overloads that use it.
pub fn test_alias_value_follows_the_edit(mut session: SessionInfo) {
    let text = |mode: &str| format!(
        "from typing import Literal, overload\n\nMode = Literal[\"{mode}\"]\n\n\n@overload\ndef read(mode: Mode) -> int: ...\n@overload\n\
         def read(mode: str) -> bytes: ...\ndef read(mode):\n    return mode\n\n\nx = read(\"a\")\n"
    );
    let path = std::env::temp_dir().join(format!("odoo_ls_alias_value_{}.py", std::process::id())).sanitize();
    fs::write(&path, text("a")).expect("Failed to write python file");
    let uri = FileMgr::pathname2uri(&path);
    let line = text("a").lines().position(|line| line.starts_with("x = ")).unwrap() as u32;
    let hover = |session: &mut SessionInfo| {
        let hover = Odoo::handle_hover(session, lsp_types::HoverParams {
            text_document_position_params: lsp_types::TextDocumentPositionParams {
                text_document: lsp_types::TextDocumentIdentifier { uri: uri.clone() },
                position: lsp_types::Position { line, character: 0 },
            },
            work_done_progress_params: lsp_types::WorkDoneProgressParams::default(),
        });
        format!("{:?}", hover.expect("hover").expect("a hover on x").contents)
    };
    Odoo::handle_did_open(&mut session, lsp_types::DidOpenTextDocumentParams {
        text_document: lsp_types::TextDocumentItem { uri: uri.clone(), language_id: "python".to_string(), version: 1, text: text("a") },
    });
    let before = hover(&mut session);
    assert!(before.contains("x: int"), "{before}");
    Odoo::handle_did_change(&mut session, lsp_types::DidChangeTextDocumentParams {
        text_document: lsp_types::VersionedTextDocumentIdentifier { uri: uri.clone(), version: 2 },
        content_changes: vec![lsp_types::TextDocumentContentChangeEvent {
            range: Some(lsp_types::Range::new(lsp_types::Position::new(2, 16), lsp_types::Position::new(2, 17))),
            range_length: None,
            text: "b".to_string(),
        }],
    });
    let after = hover(&mut session);
    let _ = fs::remove_file(&path);
    assert!(after.contains("x: bytes"), "{after}");
}
