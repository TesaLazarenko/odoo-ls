// workspace/symbol used to return every symbol of every loaded module for a query that matches nearly
// everything: 37 MB for the 145 000 symbols of Odoo 18. It returns the best MAX_RESULTS, best first.

use lsp_types::WorkspaceSymbolResponse;
use odoo_ls_server::features::workspace_symbols::{MAX_RESULTS, WorkspaceSymbolFeature};

use crate::common;

fn names(response: Option<WorkspaceSymbolResponse>) -> Vec<String> {
    let Some(WorkspaceSymbolResponse::Nested(symbols)) = response else {
        panic!("Expected a nested workspace symbol response");
    };
    symbols.into_iter().map(|symbol| symbol.name).collect()
}

#[test]
fn test_workspace_symbol_is_limited_and_best_first() {
    let (mut odoo, config) = common::setup_server(true);
    let mut session = common::create_init_session(&mut odoo, config);

    let all = names(WorkspaceSymbolFeature::get_workspace_symbols(&mut session, String::new()).unwrap());
    assert_eq!(all.len(), MAX_RESULTS, "an empty query matches far more symbols than the limit");

    let one_letter = names(WorkspaceSymbolFeature::get_workspace_symbols(&mut session, "e".to_string()).unwrap());
    assert_eq!(one_letter.len(), MAX_RESULTS);

    // the exact matches come first, then the prefixes, the substrings, the scattered letters
    let found = names(WorkspaceSymbolFeature::get_workspace_symbols(&mut session, "model".to_string()).unwrap());
    assert!(found.len() > 10 && found.len() <= MAX_RESULTS);
    let rank = |name: &str| {
        let name = name.trim_matches('"').to_ascii_lowercase();
        if name == "model" { 0 } else if name.starts_with("model") { 1 } else if name.contains("model") { 2 } else { 3 }
    };
    let ranks: Vec<_> = found.iter().map(|name| rank(name)).collect();
    assert!(ranks.windows(2).all(|pair| pair[0] <= pair[1]), "results are not ordered by match: {:?}", &found[..20]);
    assert_eq!(ranks[0], 0, "no exact match for `model` among the results: {:?}", &found[..20]);

    // a precise query still finds its symbol, first
    let precise = names(WorkspaceSymbolFeature::get_workspace_symbols(&mut session, "Module2CustomModel".to_string()).unwrap());
    assert_eq!(precise.first().map(String::as_str), Some("Module2CustomModel"));
}
