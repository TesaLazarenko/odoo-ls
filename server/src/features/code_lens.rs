//! `textDocument/codeLens`: above a method of a model, how many other classes of the model (and
//! subclasses) define it too; it shows them (`editor.action.showReferences`).

use lsp_types::{CodeLens, CodeLensParams, Command, Location};
use ruff_python_ast::Stmt;
use ruff_text_size::Ranged;

use crate::core::symbols::symbol_keys::{ModelSymbolKey, SymbolKey};
use crate::features::lsp_requests::opened_file;
use crate::threads::SessionInfo;

pub struct CodeLensFeature;

impl CodeLensFeature {
    pub fn get(session: &mut SessionInfo, params: CodeLensParams) -> Option<Vec<CodeLens>> {
        let file = opened_file(session, &params.text_document.uri)?;
        let file_symbol = file.symbol?;
        let ast = session.file_mgr()[file.info].file_info_ast.ast.as_py_ast().cloned()?;
        let mut lenses = vec![];
        for stmt in ast.get_stmts() {
            let Stmt::ClassDef(class_def) = stmt else { continue };
            let Some(SymbolKey::Class(class)) = session.st().get_positioned_symbol(file_symbol.into(), &class_def.name.id, &class_def.range) else { continue };
            let Some(model) = session.st()[class]._model.as_ref().and_then(|m| session.model_mgr().get_model(&m.name)) else { continue };
            let others: Vec<_> = model.get_model_symbols(session.st(), None).filter_map(|symbol| match symbol {
                ModelSymbolKey::Class(other) if other != class => Some(other),
                _ => None,
            }).collect();
            for body_stmt in class_def.body.iter() {
                let Stmt::FunctionDef(function) = body_stmt else { continue };
                let definitions: Vec<SymbolKey> = others.iter()
                    .flat_map(|&other| session.st().get_sub_symbol(other.into(), &function.name.id, u32::MAX).symbols)
                    .filter(|symbol| matches!(symbol, SymbolKey::Function(_)))
                    .collect();
                if definitions.is_empty() {
                    continue;
                }
                let locations: Vec<Location> = definitions.iter().filter_map(|&definition| {
                    let file = session.st().get_file(definition)?;
                    let path = session.st().file_path(file).to_string();
                    let range = match definition { SymbolKey::Function(f) => session.st()[f].range, other => session.st().range(other) };
                    Some(Location { uri: crate::core::file_mgr::FileMgr::pathname2uri(&path), range: crate::core::file_mgr::FileMgr::text_range_to_range(session, &path, range) })
                }).collect();
                let range = session.file_mgr()[file.info].text_range_to_range(function.name.range(), session.sync_odoo.encoding);
                let count = locations.len();
                lenses.push(CodeLens {
                    range,
                    command: Some(Command {
                        title: if count == 1 { "1 other definition in the model".to_string() } else { format!("{count} other definitions in the model") },
                        command: "editor.action.showReferences".to_string(),
                        arguments: Some(vec![
                            serde_json::json!(params.text_document.uri),
                            serde_json::json!(range.start),
                            serde_json::json!(locations),
                        ]),
                    }),
                    data: None,
                });
            }
        }
        Some(lenses)
    }
}
