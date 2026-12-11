use lsp_types::CompletionResponse;
use odoo_ls_server::constants::BuildSteps;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::file_mgr::FileInfoKey;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::symbols::SymbolTable;
use odoo_ls_server::core::symbols::symbol_keys::KeyValidator;
use odoo_ls_server::features::completion::CompletionFeature;
use odoo_ls_server::utils::PathSanitizer;
use std::env;
use std::path::Path;

fn labels(response: Option<CompletionResponse>) -> Vec<String> {
    let items = match response {
        Some(CompletionResponse::Array(items)) => items,
        Some(CompletionResponse::List(list)) => list.items,
        None => vec![],
    };
    items.into_iter().map(|i| i.label).collect()
}

/// `base.x = ...` injects `x` into the classes `base` evaluates to (`self` in a method, or any
/// instance), as an ext symbol created in ARCH_EVAL: it must be completed and evaluated on the class instances.
#[test]
fn test_instance_attributes() {
    let (mut odoo, config) = crate::common::setup_server(false);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let path = env::current_dir()
        .unwrap()
        .join("tests/data/python/expressions/instance_attributes.py")
        .sanitize();
    crate::common::prepare_custom_entry_point(&mut session, path.as_str());

    let file_info = session.sync_odoo.file_mgr.get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path))
        .expect("Failed to get file symbol");

    // `        self.` in `Test.__init__`, where the attributes are assigned
    let completions = labels(CompletionFeature::autocomplete(&mut session, file_symbol, file_info, None, 5, 13));
    assert!(completions.iter().any(|l| l == "value"), "Expected 'value' after 'self.', got: {:?}", completions);
    assert!(completions.iter().any(|l| l == "count"), "Expected 'count' after 'self.', got: {:?}", completions);

    // `        return self.cou` in another method of the class
    let completions = labels(CompletionFeature::autocomplete(&mut session, file_symbol, file_info, None, 8, 23));
    assert!(completions.iter().any(|l| l == "count"), "Expected 'count' in another method, got: {:?}", completions);

    // `t.count` at module level is evaluated from the assignment in `__init__`
    let hover = crate::common::get_hover_markdown(&mut session, file_symbol, file_info, 21, 3).unwrap_or_default();
    assert!(hover.contains("count") && hover.contains("int"), "hover on t.count should show an int, got: {hover:?}");

    // a declared class attribute takes precedence over the instance attribute
    let hover = crate::common::get_hover_markdown(&mut session, file_symbol, file_info, 18, 21).unwrap_or_default();
    assert!(hover.contains("str") && !hover.contains("int"), "hover on self.label should show the class attribute, got: {hover:?}");

    // `t.extra` at module level is injected by the module-level `t.extra = "b"` (file ARCH_EVAL)
    let hover = crate::common::get_hover_markdown(&mut session, file_symbol, file_info, 24, 3).unwrap_or_default();
    assert!(hover.contains("extra") && hover.contains("str"), "hover on t.extra should show a str, got: {hover:?}");
}

/// Invalidating a file retires the ext symbols injected by its methods when the invalidation is
/// applied, between two builds: not while something is being built, as the build may use them.
/// They are not found any more, and the one injected again is the same symbol: what references it
/// and is not built again still finds it.
#[test]
fn test_ext_symbols_removed_between_builds() {
    let (mut odoo, config) = crate::common::setup_server(false);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let path = env::current_dir()
        .unwrap()
        .join("tests/data/python/expressions/instance_attributes.py")
        .sanitize();
    crate::common::prepare_custom_entry_point(&mut session, path.as_str());

    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path))
        .expect("Failed to get file symbol");
    let test_class = session.st().get_symbol(file_symbol.into(), (&[], &["Test"]), u32::MAX)[0];
    let count = session.st().get_ext_symbol(test_class, "count");
    assert_eq!(count.len(), 1, "`self.count` should be injected into Test");

    BuildScheduler::defer_invalidations(&mut session, |session| {
        SymbolTable::invalidate(session, file_symbol, BuildSteps::VALIDATION);
        assert_eq!(session.st().get_ext_symbol(test_class, "count"), count, "kept while something is being built");
    });
    SymbolTable::apply_pending_invalidations(&mut session);
    assert!(session.st().get_ext_symbol(test_class, "count").is_empty());
    assert!(session.st().is_key_valid(count[0]), "kept aside until it is injected again");

    BuildScheduler::process_rebuilds(&mut session, false);
    assert_eq!(session.st().get_ext_symbol(test_class, "count"), count, "`self.count` should be injected again, as the same symbol");
}

/// `base.x = ...` also injects `x` into the functions, files and packages `base` evaluates to,
/// not only into classes (like `odoo._ = _` in `odoo/init.py`, on the `odoo` namespace).
#[test]
fn test_ext_symbols_on_non_class_targets() {
    let (mut odoo, config) = crate::common::setup_server(false);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let path = env::current_dir()
        .unwrap()
        .join("tests/data/python/expressions/ext_targets.py")
        .sanitize();
    crate::common::prepare_custom_entry_point(&mut session, path.as_str());

    let file_info = session.sync_odoo.file_mgr.get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path))
        .expect("Failed to get file symbol");

    // `func.flag` is injected into the function
    let hover = crate::common::get_hover_markdown(&mut session, file_symbol, file_info, 7, 6).unwrap_or_default();
    assert!(hover.contains("flag") && hover.contains("int"), "hover on func.flag should show an int, got: {hover:?}");

    // `json.custom` is injected into the (external) package
    let hover = crate::common::get_hover_markdown(&mut session, file_symbol, file_info, 10, 7).unwrap_or_default();
    assert!(hover.contains("custom") && hover.contains("str"), "hover on json.custom should show a str, got: {hover:?}");
}

/// A symbol looked for by its tree from no path is kept (`SyncOdoo::get_symbol`). A name injected into a package
/// by a method (`json.patched = 1`) is not found by it any more once its owner is evaluated again, though its key stays valid,
/// and is found again when it is injected again.
#[test]
fn test_symbol_by_tree_follows_injected_names() {
    let (mut odoo, config) = crate::common::setup_server(false);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let path = env::current_dir()
        .unwrap()
        .join("tests/data/python/expressions/ext_targets.py")
        .sanitize();
    crate::common::prepare_custom_entry_point(&mut session, path.as_str());
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path))
        .expect("Failed to get file symbol");

    let tree: (&[&str], &[&str]) = (&["json"], &["patched"]);
    let patched = session.sync_odoo.get_symbol("", tree, u32::MAX);
    assert_eq!(patched.len(), 1, "`json.patched` should be found by its tree");
    assert_eq!(session.sync_odoo.get_symbol("", tree, u32::MAX), patched);

    BuildScheduler::defer_invalidations(&mut session, |session| {
        SymbolTable::invalidate(session, file_symbol, BuildSteps::VALIDATION);
    });
    SymbolTable::apply_pending_invalidations(&mut session);
    assert!(session.st().is_key_valid(patched[0]), "kept aside until it is injected again");
    assert!(session.sync_odoo.get_symbol("", tree, u32::MAX).is_empty(), "not injected any more: not found by its tree");

    BuildScheduler::process_rebuilds(&mut session, false);
    assert_eq!(session.sync_odoo.get_symbol("", tree, u32::MAX), patched, "injected again: found again");
}

/// A name injected by a function of the file (not a method) is owned by the function, as one injected by a method: the
/// reset of the function retires it. Owned by the file, with which the body is evaluated the first time, it stayed
/// while the function, evaluated alone after its reset, injected a second one: two definitions of `box.size`.
#[test]
fn test_function_of_file_owns_what_it_injects() {
    let (mut odoo, config) = crate::common::setup_server(false);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let path = env::current_dir()
        .unwrap()
        .join("tests/data/python/expressions/ext_targets.py")
        .sanitize();
    crate::common::prepare_custom_entry_point(&mut session, path.as_str());
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path))
        .expect("Failed to get file symbol");
    let file_info = session.file_mgr().get_file_info(&path).unwrap();

    let tree: (&[&str], &[&str]) = (&["json"], &["filled"]);
    let filled = session.sync_odoo.get_symbol("", tree, u32::MAX);
    assert_eq!(filled.len(), 1, "`json.filled` should be found by its tree");
    // injected by a method
    let method_tree: (&[&str], &[&str]) = (&["json"], &["patched"]);
    let patched = session.sync_odoo.get_symbol("", method_tree, u32::MAX);
    assert_eq!(patched.len(), 1);
    // `return box.size` leads to `box.size = 1`
    assert_eq!(definition_lines(&mut session, file_symbol, file_info, 28, 16), vec![("ext_targets.py".to_string(), 23)]);

    // ARCH: the functions are removed with the content of the file, that keeps aside what they injected
    for step in [BuildSteps::VALIDATION, BuildSteps::ARCH_EVAL, BuildSteps::VALIDATION, BuildSteps::ARCH, BuildSteps::VALIDATION] {
        BuildScheduler::defer_invalidations(&mut session, |session| {
            SymbolTable::invalidate(session, file_symbol, step);
        });
        SymbolTable::apply_pending_invalidations(&mut session);
        assert!(session.sync_odoo.get_symbol("", tree, u32::MAX).is_empty(), "{step:?}: the function is reset, what it injected is not found");
        BuildScheduler::process_rebuilds(&mut session, false);
        assert_eq!(session.sync_odoo.get_symbol("", tree, u32::MAX), filled, "{step:?}: injected again once, with the same key");
        assert_eq!(session.sync_odoo.get_symbol("", method_tree, u32::MAX), patched, "{step:?}: the name of the method keeps its key");
        assert_eq!(definition_lines(&mut session, file_symbol, file_info, 28, 16), vec![("ext_targets.py".to_string(), 23)], "{step:?}");
    }
}

/// A name injected at the level of a file (`json.custom = "a"`) is evaluated with the file (ARCH_EVAL): a new
/// validation keeps it, a reset of the evaluation of the file takes it away and gives it back with its key, and an
/// edit of the file leaves as many names as the file has assignments, where they are.
#[test]
fn test_file_level_injection_follows_the_file() {
    use assert_fs::prelude::*;
    use odoo_ls_server::core::file_mgr::FileMgr;
    use odoo_ls_server::core::odoo::Odoo;
    let (mut odoo, config) = crate::common::setup_server(false);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let temp = assert_fs::TempDir::new().unwrap();
    let file = temp.child("level.py");
    let text = "import json\n\njson.custom = \"a\"\njson.custom\n";
    file.write_str(text).unwrap();
    let path = file.path().sanitize();
    let uri = FileMgr::pathname2uri(&path);
    Odoo::handle_did_open(&mut session, lsp_types::DidOpenTextDocumentParams {
        text_document: lsp_types::TextDocumentItem { uri: uri.clone(), language_id: "python".into(), version: 1, text: text.into() },
    });
    BuildScheduler::process_rebuilds(&mut session, false);
    let tree: (&[&str], &[&str]) = (&["json"], &["custom"]);
    // the places Go to Definition gives for the read of `json.custom` on `line`
    let definitions = |session: &mut odoo_ls_server::threads::SessionInfo, line: u32| {
        let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).unwrap();
        let file_info = session.file_mgr().get_file_info(&path).unwrap();
        definition_lines(session, file_symbol, file_info, line, 6)
    };
    let custom = session.sync_odoo.get_symbol("", tree, u32::MAX);
    assert_eq!(custom.len(), 1);
    assert_eq!(definitions(&mut session, 3), vec![("level.py".to_string(), 2)]);

    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).unwrap();
    for (step, kept) in [(BuildSteps::VALIDATION, true), (BuildSteps::ARCH_EVAL, false), (BuildSteps::ARCH, false)] {
        BuildScheduler::defer_invalidations(&mut session, |session| SymbolTable::invalidate(session, file_symbol, step));
        SymbolTable::apply_pending_invalidations(&mut session);
        assert_eq!(!session.sync_odoo.get_symbol("", tree, u32::MAX).is_empty(), kept, "{step:?}: reset");
        BuildScheduler::process_rebuilds(&mut session, false);
        assert_eq!(session.sync_odoo.get_symbol("", tree, u32::MAX), custom, "{step:?}: given back with its key");
    }

    // (text, line of the read, lines of the assignments)
    let edits: [(&str, u32, Vec<u32>); 4] = [
        ("import json\n\n\njson.custom\n", 3, vec![]),
        ("import json\n\n\njson.custom = \"a\"\njson.custom\n", 4, vec![3]),
        ("import json\n\n\njson.custom = \"a\"\njson.custom = \"b\"\njson.custom\n", 5, vec![3, 4]),
        ("import json\n\n\njson.custom = \"a\"\n\njson.custom\n", 5, vec![3]),
    ];
    for (version, (text, read, assigned)) in edits.into_iter().enumerate() {
        Odoo::handle_did_change(&mut session, lsp_types::DidChangeTextDocumentParams {
            text_document: lsp_types::VersionedTextDocumentIdentifier { uri: uri.clone(), version: version as i32 + 2 },
            content_changes: vec![lsp_types::TextDocumentContentChangeEvent { range: None, range_length: None, text: text.into() }],
        });
        BuildScheduler::process_rebuilds(&mut session, false);
        assert_eq!(session.sync_odoo.get_symbol("", tree, u32::MAX).len(), assigned.len(), "{text:?}");
        let expected: Vec<(String, u32)> = assigned.iter().map(|&line| ("level.py".to_string(), line)).collect();
        assert_eq!(definitions(&mut session, read), expected, "{text:?}");
    }
}

fn definition_lines(session: &mut odoo_ls_server::threads::SessionInfo, file_symbol: odoo_ls_server::core::symbols::symbol_keys::SourceFileKey,
    file_info: FileInfoKey, line: u32, character: u32) -> Vec<(String, u32)> {
    let mut result: Vec<(String, u32)> = crate::common::get_definition_locs(session, file_symbol, file_info, line, character)
        .into_iter()
        .map(|l| (l.target_uri.path().as_str().rsplit('/').next().unwrap().to_string(), l.target_range.start.line))
        .collect();
    result.sort();
    result
}

/// Go to definition on an instance attribute leads to all its assignments, even when they are in
/// methods that were not evaluated yet (here in the base addon, that is not validated).
#[test]
fn test_instance_attributes_definition() {
    let (mut odoo, config) = crate::common::setup_server(true);
    let test_file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/addons/module_1/models/instance_attr_probe.py")
        .sanitize();
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let file_info = session.sync_odoo.file_mgr.get_file_info(&test_file).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file))
        .expect("Failed to get file symbol");

    // `paths.memo`: assigned in `AssetPaths.__init__`. Invalidating the validation of its file puts its
    // methods back as never evaluated (with their ext symbols removed), as the rebuild done before a
    // request has to evaluate them.
    let odoo_path = Path::new(&env::var("COMMUNITY_PATH").unwrap()).sanitize();
    let asset_paths = session.sync_odoo.get_symbol(&odoo_path, (&["odoo", "addons", "base", "models", "ir_asset"], &["AssetPaths"]), u32::MAX);
    assert_eq!(asset_paths.len(), 1, "AssetPaths not found");
    let asset_paths = asset_paths[0];
    let ir_asset_file = session.st().get_file(asset_paths).unwrap();
    SymbolTable::invalidate(&mut session, ir_asset_file, BuildSteps::VALIDATION);
    assert!(session.st().get_ext_symbol(asset_paths, "memo").is_empty());
    // as done before a goto definition request
    BuildScheduler::process_rebuilds(&mut session, true);
    let ir_asset = std::fs::read_to_string(Path::new(&env::var("COMMUNITY_PATH").unwrap()).join("odoo/addons/base/models/ir_asset.py")).unwrap();
    let class_start = ir_asset.lines().position(|l| l.starts_with("class AssetPaths")).unwrap();
    let class_end = class_start + 1 + ir_asset.lines().skip(class_start + 1).position(|l| l.starts_with("class ")).unwrap_or(usize::MAX - class_start - 1);
    let expected: Vec<(String, u32)> = ir_asset.lines().enumerate()
        .filter(|(i, l)| (class_start..class_end).contains(i) && l.trim_start().starts_with("self.memo ="))
        .map(|(i, _)| ("ir_asset.py".to_string(), i as u32))
        .collect();
    assert!(!expected.is_empty(), "the test expects an assignment of AssetPaths.memo");
    assert_eq!(definition_lines(&mut session, file_symbol, file_info, 9, 16), expected);

    // `self.cache` in another method of the model
    assert_eq!(definition_lines(&mut session, file_symbol, file_info, 13, 22), vec![("instance_attr_probe.py".to_string(), 10)]);
    // on the assignment itself
    assert_eq!(definition_lines(&mut session, file_symbol, file_info, 10, 14), vec![("instance_attr_probe.py".to_string(), 10)]);
}

/// The PEP 695 type parameters of a class or of a `type X[T] = ...` statement are seen by the
/// scope's names only: `C.T` is no attribute, so completion does not offer them as members.
#[test]
fn test_type_params_are_no_members() {
    let (mut odoo, config) = crate::common::setup_server(false);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let path = env::current_dir()
        .unwrap()
        .join("tests/data/python/expressions/type_params_members.py")
        .sanitize();
    crate::common::prepare_custom_entry_point(&mut session, path.as_str());

    let file_info = session.sync_odoo.file_mgr.get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path))
        .expect("Failed to get file symbol");

    for (line, character, member, type_param) in [(7, 13, "m", "V"), (12, 20, "n", "T"), (15, 2, "m", "V")] {
        let completions = labels(CompletionFeature::autocomplete(&mut session, file_symbol, file_info, None, line, character));
        assert!(completions.iter().any(|l| l == member), "Expected '{member}' at {line}:{character}, got: {completions:?}");
        assert!(!completions.iter().any(|l| l == type_param), "No '{type_param}' expected at {line}:{character}, got: {completions:?}");
    }
    // the alias itself is an attribute of the class
    let completions = labels(CompletionFeature::autocomplete(&mut session, file_symbol, file_info, None, 15, 2));
    assert!(completions.iter().any(|l| l == "Inner"), "Expected 'Inner' after 'C.', got: {completions:?}");
}
