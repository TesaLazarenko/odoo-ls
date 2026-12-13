use lsp_types::CompletionResponse;
use odoo_ls_server::core::file_mgr::FileInfoKey;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::symbols::symbol_keys::SourceFileKey;
use odoo_ls_server::features::completion::CompletionFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;
use std::env;
use std::path::Path;

/// Loads one file of `tests/data/python/expressions` as the entry point of a new server and runs `check` on it.
fn with_file(name: &str, check: impl FnOnce(&mut SessionInfo, SourceFileKey, FileInfoKey)) {
    let (mut odoo, config) = crate::common::setup_server(false);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let path = env::current_dir().unwrap().join("tests/data/python/expressions").join(name).sanitize();
    crate::common::prepare_custom_entry_point(&mut session, path.as_str());
    let file_info = session.sync_odoo.file_mgr.get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).expect("Failed to get file symbol");
    check(&mut session, file_symbol, file_info);
}

/// The hover on `datetime.datetime` (line 19) and on `imported` (line 24), from `from datetime import datetime`.
fn check_datetime_hovers(session: &mut SessionInfo, file_symbol: SourceFileKey, file_info: FileInfoKey) {
    let hover = crate::common::get_hover_markdown(session, file_symbol, file_info, 19, 20).unwrap_or_default();
    assert!(hover.contains("(class) datetime"), "the declared class keeps its block, got: {hover:?}");
    assert!(hover.contains("(variable) datetime: (type[datetime] | type[FakeDatetime])"),
        "what `datetime.datetime` is declared as comes before what other code assigns to it, got: {hover:?}");
    assert!(!hover.contains("type[FakeDatetime] | type[datetime]"), "got: {hover:?}");

    let hover = crate::common::get_hover_markdown(session, file_symbol, file_info, 24, 12).unwrap_or_default();
    assert!(hover.contains("(import) imported: (datetime | FakeDatetime)"), "got: {hover:?}");
}

/// `datetime.datetime = FakeDatetime` and `datetime.datetime = real_datetime` in two functions (like freezegun's
/// start and stop): the hover on `datetime.datetime` shows the declared class first, then the assigned ones.
#[test]
fn test_ext_union_declared_first() {
    with_file("ext_union_order.py", |session, file_symbol, file_info| {
        check_datetime_hovers(session, file_symbol, file_info);

        // the definitions stay: the declared class, then the assignments in source order
        let locations = crate::common::get_definition_locs(session, file_symbol, file_info, 19, 20);
        let targets = locations.iter()
            .map(|l| (l.target_uri.path().as_str().rsplit('/').next().unwrap().to_string(), l.target_range.start.line))
            .collect::<Vec<_>>();
        assert_eq!(targets, vec![
            ("datetime.pyi".to_string(), targets.first().map(|t| t.1).unwrap_or_default()),
            ("ext_union_order.py".to_string(), 11),
            ("ext_union_order.py".to_string(), 15),
        ], "got: {targets:?}");

        // the completion of `datetime.datet` offers `datetime`
        let items = match CompletionFeature::autocomplete(session, file_symbol, file_info, None, 28, 18) {
            Some(CompletionResponse::Array(items)) => items,
            Some(CompletionResponse::List(list)) => list.items,
            None => vec![],
        };
        assert!(items.iter().any(|item| item.label == "datetime"), "got: {:?}", items.iter().map(|i| &i.label).collect::<Vec<_>>());
    });
}

/// The same with `stop` before `start` in the source: the hovers do not change.
#[test]
fn test_ext_union_declared_first_any_source_order() {
    with_file("ext_union_order_reversed.py", check_datetime_hovers);
}

/// With no declared alternative among them, the assigned types keep their source order, `None` included.
#[test]
fn test_ext_union_injected_only_keeps_order() {
    with_file("ext_union_injected_only.py", |session, file_symbol, file_info| {
        let hover = crate::common::get_hover_markdown(session, file_symbol, file_info, 28, 17).unwrap_or_default();
        assert!(hover.contains("(variable) holder: (First | Second)"), "got: {hover:?}");
        let hover = crate::common::get_hover_markdown(session, file_symbol, file_info, 28, 30).unwrap_or_default();
        assert!(hover.contains("(variable) maybe: (None | int)"), "got: {hover:?}");
    });
}
