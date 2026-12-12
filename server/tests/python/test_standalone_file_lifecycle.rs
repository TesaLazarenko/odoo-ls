use std::fs;

use odoo_ls_server::core::file_mgr::{FileInfo, FileMgr};
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

fn make_py_open_params(uri: lsp_types::Uri, content: &str) -> lsp_types::DidOpenTextDocumentParams {
    lsp_types::DidOpenTextDocumentParams {
        text_document: lsp_types::TextDocumentItem {
            uri,
            language_id: "python".to_string(),
            version: 1,
            text: content.to_string(),
        },
    }
}

fn make_py_close_params(uri: lsp_types::Uri) -> lsp_types::DidCloseTextDocumentParams {
    lsp_types::DidCloseTextDocumentParams {
        text_document: lsp_types::TextDocumentIdentifier { uri },
    }
}

fn has_custom_entry(session: &odoo_ls_server::threads::SessionInfo, needle: &str) -> bool {
    session.sync_odoo.entry_point_mgr.custom_entry_points().iter()
        .any(|&ep| session.ep_mgr()[ep].path().contains(needle))
}

/// Standalone (non-module) Python file: `did_create` must not eagerly build it;
/// `did_open`/`did_close` remain the source of truth for the custom entry point.
pub fn test_standalone_python_create_open_close_lifecycle(mut session: SessionInfo) {
    let temp_dir = std::env::temp_dir().join(format!("odoo_ls_standalone_test_{}", std::process::id()));
    fs::create_dir_all(&temp_dir).expect("Failed to create temp dir");

    let py_file = temp_dir.join("standalone_script.py");
    let content = "class Foo:\n    pass\n\nfoo = Foo()\n";
    fs::write(&py_file, content).expect("Failed to write python file");

    let py_path = py_file.sanitize();
    let py_uri = FileMgr::pathname2uri(&py_path);

    // — create —
    Odoo::handle_did_create(
        &mut session,
        lsp_types::CreateFilesParams {
            files: vec![lsp_types::FileCreate { uri: py_uri.to_string() }],
        },
    );

    assert!(
        !has_custom_entry(&session, "standalone_script"),
        "did_create must not eagerly create a custom entry point"
    );

    // — open —
    Odoo::handle_did_open(&mut session, make_py_open_params(py_uri.clone(), content));

    assert!(
        has_custom_entry(&session, "standalone_script"),
        "did_open should create the custom entry point"
    );
    let file_info = session.file_mgr().get_file_info(&py_path)
        .expect("FileInfo should exist after open");
    assert!(
        session.file_mgr()[file_info].file_info_ast.ast.is_built(),
        "ast should be built after open"
    );

    // — close —
    Odoo::handle_did_close(&mut session, make_py_close_params(py_uri.clone()));

    assert!(
        !has_custom_entry(&session, "standalone_script"),
        "did_close should remove the custom entry point"
    );

    fs::remove_dir_all(&temp_dir).ok();
}

/// Renaming a standalone file must not eagerly (re)create its entry point either —
/// only a subsequent did_open (or a lazy feature-request fallback) should.
pub fn test_standalone_python_rename_defers_entry_to_reopen(mut session: SessionInfo) {
    let temp_dir = std::env::temp_dir().join(format!("odoo_ls_standalone_rename_test_{}", std::process::id()));
    fs::create_dir_all(&temp_dir).expect("Failed to create temp dir");

    let py_file = temp_dir.join("rename_me.py");
    let content = "value = 1\n";
    fs::write(&py_file, content).expect("Failed to write python file");

    let py_path = py_file.sanitize();
    let py_uri = FileMgr::pathname2uri(&py_path);

    Odoo::handle_did_open(&mut session, make_py_open_params(py_uri.clone(), content));
    assert!(has_custom_entry(&session, "rename_me"), "entry should exist while open");

    Odoo::handle_did_close(&mut session, make_py_close_params(py_uri.clone()));

    let new_py_file = temp_dir.join("renamed.py");
    fs::rename(&py_file, &new_py_file).expect("Failed to rename file on disk");
    let new_py_path = new_py_file.sanitize();
    let new_py_uri = FileMgr::pathname2uri(&new_py_path);

    Odoo::handle_did_rename(
        &mut session,
        lsp_types::RenameFilesParams {
            files: vec![lsp_types::FileRename {
                old_uri: py_uri.to_string(),
                new_uri: new_py_uri.to_string(),
            }],
        },
    );

    assert!(
        !has_custom_entry(&session, "renamed"),
        "did_rename must not eagerly create a custom entry point for the new path"
    );

    Odoo::handle_did_open(&mut session, make_py_open_params(new_py_uri.clone(), content));

    assert!(
        has_custom_entry(&session, "renamed"),
        "did_open on the renamed path should create the entry"
    );

    fs::remove_dir_all(&temp_dir).ok();
}

/// A file created but never opened has no entry point (per the fix above), so any
/// feature request against it must lazily build it on demand instead of panicking.
pub fn test_hover_on_unopened_standalone_file_builds_lazily(mut session: SessionInfo) {
    let temp_dir = std::env::temp_dir().join(format!("odoo_ls_standalone_hover_test_{}", std::process::id()));
    fs::create_dir_all(&temp_dir).expect("Failed to create temp dir");

    let py_file = temp_dir.join("never_opened.py");
    let content = "class Foo:\n    pass\n\nfoo = Foo()\n";
    fs::write(&py_file, content).expect("Failed to write python file");

    let py_path = py_file.sanitize();
    let py_uri = FileMgr::pathname2uri(&py_path);

    Odoo::handle_did_create(
        &mut session,
        lsp_types::CreateFilesParams {
            files: vec![lsp_types::FileCreate { uri: py_uri.to_string() }],
        },
    );
    assert!(
        !has_custom_entry(&session, "never_opened"),
        "sanity check: did_create should not have created an entry"
    );

    // Hover on "foo" in "foo = Foo()" (line 3), without ever sending did_open.
    let result = Odoo::handle_hover(
        &mut session,
        lsp_types::HoverParams {
            text_document_position_params: lsp_types::TextDocumentPositionParams {
                text_document: lsp_types::TextDocumentIdentifier { uri: py_uri.clone() },
                position: lsp_types::Position { line: 3, character: 1 },
            },
            work_done_progress_params: lsp_types::WorkDoneProgressParams::default(),
        },
    );

    assert!(
        result.is_ok(),
        "hover on an unopened standalone file must not error/panic: {:?}",
        result.err()
    );
    assert!(
        has_custom_entry(&session, "never_opened"),
        "hover should lazily create the custom entry point on demand"
    );
    let file_info = session.file_mgr().get_file_info(&py_path)
        .expect("FileInfo should exist after hover");
    assert!(
        session.file_mgr()[file_info].file_info_ast.ast.is_built(),
        "ast should be built lazily by the hover request"
    );

    fs::remove_dir_all(&temp_dir).ok();
}

/// Deleting a standalone file that was created but never opened (so it never got an
/// entry point) must be a clean no-op, not a panic on missing state.
pub fn test_did_delete_on_never_opened_standalone_file_is_a_noop(mut session: SessionInfo) {
    let temp_dir = std::env::temp_dir().join(format!("odoo_ls_standalone_delete_test_{}", std::process::id()));
    fs::create_dir_all(&temp_dir).expect("Failed to create temp dir");

    let py_file = temp_dir.join("create_then_delete.py");
    fs::write(&py_file, "value = 1\n").expect("Failed to write python file");

    let py_path = py_file.sanitize();
    let py_uri = FileMgr::pathname2uri(&py_path);

    Odoo::handle_did_create(
        &mut session,
        lsp_types::CreateFilesParams {
            files: vec![lsp_types::FileCreate { uri: py_uri.to_string() }],
        },
    );

    fs::remove_file(&py_file).ok();
    Odoo::handle_did_delete(
        &mut session,
        lsp_types::DeleteFilesParams {
            files: vec![lsp_types::FileDelete { uri: py_uri.to_string() }],
        },
    );

    assert!(
        !has_custom_entry(&session, "create_then_delete"),
        "no entry should exist after create+delete without ever opening"
    );

    fs::remove_dir_all(&temp_dir).ok();
}

/// Two files out of the workspace: `level.py` injects `custom` into `json`, `reader.py` imports `level.py` and
/// reads `json.custom`. Each open file gets its own entry, and the entry of `reader.py` builds a copy of `level.py`,
/// so `json` gets `custom` from two File symbols of one path at one place. Go to Definition and Go to Declaration
/// give one location, from either file, in both open orders and once `level.py` is closed.
fn check_one_injected_name_per_place(mut session: SessionInfo, level_first: bool, tag: &str) {
    use odoo_ls_server::core::odoo::SyncOdoo;
    use odoo_ls_server::features::declaration::DeclarationFeature;
    use odoo_ls_server::features::definition::DefinitionFeature;

    let temp_dir = std::env::temp_dir().join(format!("odoo_ls_standalone_copy_{tag}_{}", std::process::id()));
    fs::create_dir_all(&temp_dir).expect("Failed to create temp dir");
    let level_content = "import json\n\njson.custom = 1\njson.custom\n";
    let reader_content = "import json\nfrom . import level\n\nvalue = json.custom\n";
    let level_file = temp_dir.join("level.py");
    let reader_file = temp_dir.join("reader.py");
    fs::write(&level_file, level_content).expect("Failed to write level.py");
    fs::write(&reader_file, reader_content).expect("Failed to write reader.py");
    let level_path = level_file.sanitize();
    let reader_path = reader_file.sanitize();
    let level_uri = FileMgr::pathname2uri(&level_path);
    let reader_uri = FileMgr::pathname2uri(&reader_path);

    let opens = [(level_uri.clone(), level_content), (reader_uri.clone(), reader_content)];
    let order: Vec<_> = if level_first { opens.iter().collect() } else { opens.iter().rev().collect() };
    for (uri, content) in order {
        Odoo::handle_did_open(&mut session, make_py_open_params(uri.clone(), content));
    }

    // the links of Go to Definition and Go to Declaration at a position of an open file
    let links_at = |session: &mut SessionInfo, path: &str, line: u32, character: u32| {
        let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, std::path::Path::new(path)).expect("open file symbol");
        let file_info = session.file_mgr().get_file_info(path).expect("open file info");
        let definitions = match DefinitionFeature::get_location(session, file_symbol, file_info, line, character) {
            Some(lsp_types::GotoDefinitionResponse::Link(links)) => links,
            other => panic!("{tag}: unexpected definition response {other:?}"),
        };
        let declarations = match DeclarationFeature::get_location(session, file_symbol, file_info, line, character) {
            Some(lsp_types::request::GotoDeclarationResponse::Link(links)) => links,
            other => panic!("{tag}: unexpected declaration response {other:?}"),
        };
        (definitions, declarations)
    };
    let assert_one_link_to_level = |links: &[lsp_types::LocationLink], what: &str| {
        assert_eq!(links.len(), 1, "{tag}: {what} gives {} locations: {links:?}", links.len());
        assert_eq!(links[0].target_uri, level_uri, "{tag}: {what} goes to another file");
        assert_eq!(links[0].target_selection_range.start.line, 2, "{tag}: {what} goes to another line");
    };
    let custom_symbols = |session: &SessionInfo| session.sync_odoo.get_symbol("", (&["json"], &["custom"]), u32::MAX).len();

    assert_eq!(custom_symbols(&session), 1, "{tag}: json.custom is more than one symbol");
    let (definitions, declarations) = links_at(&mut session, &reader_path, 3, 14);
    assert_one_link_to_level(&definitions, "definition from reader.py");
    assert_one_link_to_level(&declarations, "declaration from reader.py");
    let (definitions, declarations) = links_at(&mut session, &level_path, 3, 5);
    assert_one_link_to_level(&definitions, "definition from level.py");
    assert_one_link_to_level(&declarations, "declaration from level.py");

    // only the copy built for reader.py is left
    Odoo::handle_did_close(&mut session, make_py_close_params(level_uri.clone()));
    assert_eq!(custom_symbols(&session), 1, "{tag}: json.custom is not one symbol once level.py is closed");
    let (definitions, declarations) = links_at(&mut session, &reader_path, 3, 14);
    assert_one_link_to_level(&definitions, "definition from reader.py once level.py is closed");
    assert_one_link_to_level(&declarations, "declaration from reader.py once level.py is closed");

    Odoo::handle_did_close(&mut session, make_py_close_params(reader_uri.clone()));
    fs::remove_dir_all(&temp_dir).ok();
}

pub fn test_copy_of_an_imported_file_gives_one_definition_level_first(session: SessionInfo) {
    check_one_injected_name_per_place(session, true, "level_first");
}

pub fn test_copy_of_an_imported_file_gives_one_definition_reader_first(session: SessionInfo) {
    check_one_injected_name_per_place(session, false, "reader_first");
}

/// `level.py` (with a diagnostic) and `reader.py` (which imports it) are open in push mode. The entry of
/// `reader.py` builds a copy of `level.py` that shares its FileInfo: the copy must not write or publish the
/// diagnostics of `level.py`. Opening `reader.py` after `level.py` publishes nothing for `level.py`, an edit of
/// `level.py` publishes what it publishes when `level.py` is open alone (the clear of the edit, then its own
/// entry's diagnostics), and the diagnostics of `level.py` stay those it has when open alone.
fn check_copy_does_not_publish(mut session: SessionInfo, level_first: bool, tag: &str) {
    use lsp_server::Message;
    use lsp_types::notification::{Notification, PublishDiagnostics};

    let temp_dir = std::env::temp_dir().join(format!("odoo_ls_standalone_copy_diags_{tag}_{}", std::process::id()));
    fs::create_dir_all(&temp_dir).expect("Failed to create temp dir");
    let level_content = "import json\nimport missing_module_ols\n\njson.custom = 1\njson.custom\n\ndef f(a):\n    return a\n\nf(1, 2)\n";
    let reader_content = "import json\nfrom . import level\n\nvalue = json.custom\n";
    let level_file = temp_dir.join("level.py");
    let reader_file = temp_dir.join("reader.py");
    fs::write(&level_file, level_content).expect("Failed to write level.py");
    fs::write(&reader_file, reader_content).expect("Failed to write reader.py");
    let level_path = level_file.sanitize();
    let reader_path = reader_file.sanitize();
    let level_uri = FileMgr::pathname2uri(&level_path);
    let reader_uri = FileMgr::pathname2uri(&reader_path);

    // the lengths of the diagnostic lists published for level.py since the last call
    let published_for_level = |session: &mut SessionInfo| -> Vec<usize> {
        std::iter::from_fn(|| session._consume_message()).filter_map(|message| match message {
            Message::Notification(n) if n.method == PublishDiagnostics::METHOD => {
                let params: lsp_types::PublishDiagnosticsParams = serde_json::from_value(n.params).unwrap();
                (params.uri == level_uri).then_some(params.diagnostics.len())
            },
            _ => None,
        }).collect()
    };
    // the code and range of each diagnostic of level.py, as it would be published
    let level_diagnostics = |session: &SessionInfo| -> Vec<(String, lsp_types::Range)> {
        let info = session.file_mgr().get_file_info(&level_path).expect("level.py file info");
        let (_, diagnostics, _) = FileInfo::lsp_diagnostics(session, info).expect("level.py diagnostics");
        let mut diagnostics: Vec<_> = diagnostics.into_iter().map(|d| (format!("{:?}", d.code), d.range)).collect();
        diagnostics.sort_by_key(|(code, range)| (range.start.line, range.start.character, code.clone()));
        diagnostics
    };

    // an edit of level.py that keeps its diagnostics (and their ranges)
    let edited_content = format!("{level_content}\n");
    let edit_level = |session: &mut SessionInfo, version: i32, text: &str| {
        Odoo::handle_did_change(session, lsp_types::DidChangeTextDocumentParams {
            text_document: lsp_types::VersionedTextDocumentIdentifier { uri: level_uri.clone(), version },
            content_changes: vec![lsp_types::TextDocumentContentChangeEvent { range: None, range_length: None, text: text.to_string() }],
        });
    };

    // level.py open alone: its diagnostics, and what an edit publishes for it
    Odoo::handle_did_open(&mut session, make_py_open_params(level_uri.clone(), level_content));
    let alone = level_diagnostics(&session);
    assert!(!alone.is_empty(), "{tag}: level.py has no diagnostic");
    published_for_level(&mut session);
    edit_level(&mut session, 2, &edited_content);
    let alone_edit = published_for_level(&mut session);
    assert_eq!(alone_edit.last(), Some(&alone.len()), "{tag}: an edit of level.py open alone publishes {alone_edit:?}");
    assert_eq!(level_diagnostics(&session), alone, "{tag}: the edit changes the diagnostics of level.py");

    // then both files open; level.py is edited back to its first text
    let next_text = if level_first {
        Odoo::handle_did_open(&mut session, make_py_open_params(reader_uri.clone(), reader_content));
        assert_eq!(published_for_level(&mut session), Vec::<usize>::new(), "{tag}: opening reader.py publishes for level.py");
        level_content.to_string()
    } else {
        Odoo::handle_did_close(&mut session, make_py_close_params(level_uri.clone()));
        Odoo::handle_did_open(&mut session, make_py_open_params(reader_uri.clone(), reader_content));
        Odoo::handle_did_open(&mut session, make_py_open_params(level_uri.clone(), level_content));
        published_for_level(&mut session);
        edited_content.clone()
    };
    assert_eq!(level_diagnostics(&session), alone, "{tag}: the diagnostics of level.py change once reader.py is open");

    // the edit publishes for level.py what it publishes when level.py is open alone: only its own entry publishes
    edit_level(&mut session, 3, &next_text);
    let published = published_for_level(&mut session);
    assert_eq!(published, alone_edit, "{tag}: an edit of level.py with reader.py open publishes {published:?}");
    assert_eq!(level_diagnostics(&session), alone, "{tag}: the diagnostics of level.py change after the edit");

    Odoo::handle_did_close(&mut session, make_py_close_params(level_uri.clone()));
    Odoo::handle_did_close(&mut session, make_py_close_params(reader_uri.clone()));
    fs::remove_dir_all(&temp_dir).ok();
}

pub fn test_copy_of_an_open_file_does_not_publish_level_first(session: SessionInfo) {
    check_copy_does_not_publish(session, true, "level_first");
}

pub fn test_copy_of_an_open_file_does_not_publish_reader_first(session: SessionInfo) {
    check_copy_does_not_publish(session, false, "reader_first");
}
