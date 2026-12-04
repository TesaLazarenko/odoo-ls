//! `textDocument/codeAction`: quick fixes for the diagnostics of the server.
//!
//! - A module outside the dependencies (OLS03001, OLS03003, OLS03028, OLS05078, OLS06001): add it
//!   to `depends` in the manifest of the module of the file.
//! - A name that does not exist (OLS03002 model, OLS03011/OLS03014 field, OLS05001 XML id): the
//!   closest existing names, which the diagnostic carries in its `data`.

use std::collections::HashMap;
use std::path::Path;

use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CodeActionParams, CodeActionResponse,
    Diagnostic, NumberOrString, Position, Range, TextEdit, WorkspaceEdit,
};
use ruff_python_ast::{Expr, Stmt};
use ruff_text_size::{Ranged, TextSize};

use crate::core::file_mgr::FileMgr;
use crate::core::symbols::symbol_keys::SymbolKey;
use crate::core::symbols::ModuleSymbol;
use crate::features::lsp_requests::opened_file;
use crate::threads::SessionInfo;
use crate::utils::PathSanitizer;

pub struct CodeActionFeature;

impl CodeActionFeature {
    pub fn get(session: &mut SessionInfo, params: CodeActionParams) -> Option<CodeActionResponse> {
        let file = opened_file(session, &params.text_document.uri)?;
        let text = session.file_mgr()[file.info].text_document()?.contents().to_string();
        let mut actions = vec![];
        for diagnostic in params.context.diagnostics.iter() {
            let Some(NumberOrString::String(code)) = &diagnostic.code else { continue };
            match code.as_str() {
                "OLS03001" | "OLS03003" | "OLS03028" | "OLS05078" | "OLS06001" => {
                    for module in Self::missing_modules(session, code, diagnostic, &text) {
                        if let Some(action) = Self::add_dependency(session, &file.path, &module, diagnostic) {
                            actions.push(CodeActionOrCommand::CodeAction(action));
                        }
                    }
                },
                "OLS03002" | "OLS03011" | "OLS03014" | "OLS05001" => {
                    actions.extend(Self::typo_fixes(&params.text_document.uri, diagnostic, &text).into_iter().map(CodeActionOrCommand::CodeAction));
                },
                _ => {},
            }
        }
        Some(actions)
    }

    /// The quoted words of a message, in order.
    fn quoted(message: &str) -> Vec<String> {
        message.split('\'').skip(1).step_by(2).map(str::to_string).collect()
    }

    /// The text of `range` in `text` (positions counted in characters, enough for names).
    fn text_at(text: &str, range: Range) -> Option<String> {
        let offset = |position: Position| -> Option<usize> {
            let line_start = text.split_inclusive('\n').take(position.line as usize).map(str::len).sum::<usize>();
            let line = text.get(line_start..)?.lines().next().unwrap_or("");
            Some(line_start + line.char_indices().nth(position.character as usize).map_or(line.len(), |(i, _)| i))
        };
        text.get(offset(range.start)?..offset(range.end)?).map(str::to_string)
    }

    fn missing_modules(session: &mut SessionInfo, code: &str, diagnostic: &Diagnostic, text: &str) -> Vec<String> {
        let quoted = Self::quoted(&diagnostic.message);
        match code {
            "OLS05078" | "OLS06001" => quoted.into_iter().take(1).collect(),
            "OLS03028" => quoted.into_iter().nth(1).into_iter().collect(),
            "OLS03003" => diagnostic.message.split_whitespace().next().map(str::to_string).into_iter().collect(),
            // the modules declaring the model named at the range
            "OLS03001" => {
                let Some(at) = Self::text_at(text, diagnostic.range) else { return vec![] };
                let Some(model_name) = Self::quoted(&at.replace('"', "'")).into_iter().next().or_else(|| Some(at.trim().to_string())) else { return vec![] };
                let Some(model) = session.model_mgr().get_model(&model_name) else { return vec![] };
                let mut modules: Vec<String> = model.get_main_symbols(session, None)
                    .filter_map(|symbol| session.st().find_module(SymbolKey::from(symbol)))
                    .map(|module| session.st()[module].dir_name.to_string())
                    .collect();
                modules.sort();
                modules.dedup();
                modules
            },
            _ => vec![],
        }
    }

    /// Adds `module` to `depends` in the manifest of the module of `path`.
    fn add_dependency(session: &mut SessionInfo, path: &str, module: &str, diagnostic: &Diagnostic) -> Option<CodeAction> {
        let file_symbol = crate::core::odoo::SyncOdoo::get_symbol_of_opened_file(session, Path::new(path))?;
        let own = session.st().find_module(SymbolKey::from(file_symbol))?;
        if session.st()[own].dir_name.as_str() == module || ModuleSymbol::is_in_deps(session.st(), own, &crate::oyarn!("{}", module)) {
            return None;
        }
        let manifest = Path::new(&session.st()[own].path).join("__manifest__.py").sanitize();
        let manifest_text = session.file_mgr().get_file_info(&manifest)
            .and_then(|info| session.file_mgr()[info].text_document().map(|td| td.contents().to_string()))
            .or_else(|| crate::utils::read_source(&manifest).ok())?;
        let parsed = ruff_python_parser::parse_module(&manifest_text).ok()?;
        let Some(Stmt::Expr(statement)) = parsed.suite().first() else { return None };
        let Expr::Dict(dict) = &*statement.value else { return None };
        let quote = |name: &str| format!("'{name}'");
        let (offset, insert) = match dict.items.iter().find(|item| matches!(&item.key, Some(Expr::StringLiteral(k)) if k.value.to_str() == "depends")) {
            Some(item) => match &item.value {
                Expr::List(list) if !list.elts.is_empty() => (list.elts.last().unwrap().end(), format!(", {}", quote(module))),
                Expr::List(list) => (list.start() + TextSize::new(1), quote(module)),
                _ => return None,
            },
            None => (dict.start() + TextSize::new(1), format!("\n    'depends': [{}],", quote(module))),
        };
        let position = Self::position_of(&manifest_text, offset.to_usize());
        let edit = TextEdit { range: Range { start: position, end: position }, new_text: insert };
        let own_name = session.st()[own].dir_name.to_string();
        Some(CodeAction {
            title: format!("Add '{module}' to the dependencies of '{own_name}'"),
            kind: Some(CodeActionKind::QUICKFIX),
            diagnostics: Some(vec![diagnostic.clone()]),
            edit: Some(WorkspaceEdit { changes: Some(HashMap::from([(FileMgr::pathname2uri(&manifest), vec![edit])])), document_changes: None, change_annotations: None }),
            command: None,
            is_preferred: Some(true),
            disabled: None,
            data: None,
        })
    }

    fn position_of(text: &str, offset: usize) -> Position {
        let before = &text[..offset.min(text.len())];
        let line = before.matches('\n').count() as u32;
        let column = before.rsplit('\n').next().unwrap_or("").encode_utf16().count() as u32;
        Position { line, character: column }
    }

    /// The names closest to the wrong one, which the diagnostic carries (`Diag::with_suggestions`):
    /// one edit each, on the wrong name in the range (its last whole-word occurrence there).
    fn typo_fixes(uri: &lsp_types::Uri, diagnostic: &Diagnostic, text: &str) -> Vec<CodeAction> {
        let Some(data) = &diagnostic.data else { return vec![] };
        let Some(name) = data.get("name").and_then(|n| n.as_str()) else { return vec![] };
        let suggestions: Vec<String> = data.get("suggestions").and_then(|s| s.as_array())
            .map(|s| s.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let Some(at) = Self::text_at(text, diagnostic.range) else { return vec![] };
        let is_name = |c: char| c.is_alphanumeric() || c == '_';
        let Some((index, _)) = at.match_indices(name).filter(|(index, _)| {
            !at[..*index].chars().next_back().is_some_and(is_name) && !at[index + name.len()..].chars().next().is_some_and(is_name)
        }).last() else { return vec![] };
        let before = &at[..index];
        let start = match before.rfind('\n') {
            Some(newline) => Position { line: diagnostic.range.start.line + before.matches('\n').count() as u32, character: before[newline + 1..].encode_utf16().count() as u32 },
            None => Position { line: diagnostic.range.start.line, character: diagnostic.range.start.character + before.encode_utf16().count() as u32 },
        };
        let range = Range { start, end: Position { line: start.line, character: start.character + name.encode_utf16().count() as u32 } };
        suggestions.into_iter().map(|suggestion| CodeAction {
            title: format!("Replace '{name}' by '{suggestion}'"),
            kind: Some(CodeActionKind::QUICKFIX),
            diagnostics: Some(vec![diagnostic.clone()]),
            edit: Some(WorkspaceEdit { changes: Some(HashMap::from([(uri.clone(), vec![TextEdit { range, new_text: suggestion }])])), document_changes: None, change_annotations: None }),
            command: None,
            is_preferred: None,
            disabled: None,
            data: None,
        }).collect()
    }
}

