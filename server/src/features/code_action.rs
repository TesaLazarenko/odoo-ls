//! `textDocument/codeAction`: quick fixes for the diagnostics of the server.
//!
//! - A module outside the dependencies (OLS03001, OLS03003, OLS03004, OLS03015, OLS03028,
//!   OLS05055, OLS05078, OLS06001): add it to `depends` in the manifest of the module of the file.
//! - A name that does not exist: the closest existing names. The diagnostic carries them in its
//!   `data` (OLS03002 model, OLS03011/OLS03014 field, OLS05001 XML id), or they are searched here
//!   (OLS03016/OLS05056 model, OLS03021/OLS05057 field).
//! - What is of no use: the `t-name` of a template extension (OLS05077), a module in its own
//!   `depends` (OLS04006); the manifest key `active`, now `auto_install` (OLS03302).
//! - A name imported from a deprecated place: imported from the new one (OLS03304 `ormcache` from
//!   `odoo.api`, OLS03301 `Form` from `odoo.tests`).

use std::collections::HashMap;
use std::path::Path;

use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CodeActionParams, CodeActionResponse,
    Diagnostic, NumberOrString, Position, Range, TextEdit, WorkspaceEdit,
};
use ruff_python_ast::str::Quote;
use ruff_python_ast::visitor::{walk_stmt, Visitor};
use ruff_python_ast::{Expr, Stmt, StmtImportFrom, StringFlags};
use ruff_python_codegen::Stylist;
use ruff_text_size::{Ranged, TextSize};

use crate::core::file_mgr::FileMgr;
use crate::core::symbols::symbol_keys::SymbolKey;
use crate::core::diagnostics::closest_names;
use crate::core::symbols::{ModuleSymbol, SymbolTable};
use crate::features::lsp_requests::opened_file;
use crate::threads::SessionInfo;
use crate::utils::PathSanitizer;
use crate::S;

pub struct CodeActionFeature;

impl CodeActionFeature {
    pub fn get(session: &mut SessionInfo, params: CodeActionParams) -> Option<CodeActionResponse> {
        let file = opened_file(session, &params.text_document.uri)?;
        let text = session.file_mgr()[file.info].text_document()?.contents().to_string();
        let mut actions = vec![];
        for diagnostic in params.context.diagnostics.iter() {
            let Some(NumberOrString::String(code)) = &diagnostic.code else { continue };
            match code.as_str() {
                "OLS03001" | "OLS03003" | "OLS03004" | "OLS03015" | "OLS03028" | "OLS05055" | "OLS05078" | "OLS06001" => {
                    for module in Self::missing_modules(session, code, diagnostic, &text) {
                        if let Some(action) = Self::add_dependency(session, &file.path, &module, diagnostic) {
                            actions.push(CodeActionOrCommand::CodeAction(action));
                        }
                    }
                },
                "OLS03002" | "OLS03011" | "OLS03014" | "OLS03035" | "OLS03036" | "OLS05001" | "OLS05079" | "OLS05080" | "OLS05086" | "OLS05087" | "OLS06004" => {
                    actions.extend(Self::typo_fixes(&params.text_document.uri, diagnostic, &text).into_iter().map(CodeActionOrCommand::CodeAction));
                },
                "OLS03016" | "OLS03021" | "OLS05056" | "OLS05057" => {
                    if let Some((name, suggestions)) = Self::closest(session, &file.path, code, diagnostic, &text) {
                        actions.extend(Self::replacements(&params.text_document.uri, diagnostic, &text, &name, suggestions, true).into_iter().map(CodeActionOrCommand::CodeAction));
                    }
                },
                "OLS03304" | "OLS03301" => {
                    let (name, target) = if code == "OLS03304" { ("ormcache", "odoo.api") } else { ("Form", "odoo.tests") };
                    actions.extend(Self::move_import(&params.text_document.uri, diagnostic, &text, name, target).map(CodeActionOrCommand::CodeAction));
                },
                "OLS05077" | "OLS04006" | "OLS03302" => {
                    actions.extend(Self::cleanup(&params.text_document.uri, code, diagnostic, &text).map(CodeActionOrCommand::CodeAction));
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

    /// The offset of `position` in `text` (positions counted in characters, enough for names).
    fn offset_of(text: &str, position: Position) -> Option<usize> {
        let line_start = text.split_inclusive('\n').take(position.line as usize).map(str::len).sum::<usize>();
        let line = text.get(line_start..)?.lines().next().unwrap_or("");
        Some(line_start + line.char_indices().nth(position.character as usize).map_or(line.len(), |(i, _)| i))
    }

    /// The text of `range` in `text`.
    fn text_at(text: &str, range: Range) -> Option<String> {
        text.get(Self::offset_of(text, range.start)?..Self::offset_of(text, range.end)?).map(str::to_string)
    }

    /// The names of the text of a range: its quoted words, else the text itself.
    fn names_at(text: &str, range: Range) -> Vec<String> {
        let Some(at) = Self::text_at(text, range) else { return vec![] };
        let quoted = Self::quoted(&at.replace('"', "'"));
        if quoted.is_empty() { vec![at.trim().to_string()] } else { quoted }
    }

    /// The modules declaring the model `name`.
    fn modules_of_model(session: &mut SessionInfo, name: &str) -> Vec<String> {
        let Some(model) = session.model_mgr().get_model(name) else { return vec![] };
        model.get_main_symbols(session, None)
            .filter_map(|symbol| session.st().find_module(SymbolKey::from(symbol)))
            .map(|module| session.st()[module].dir_name.to_string())
            .collect()
    }

    /// The wrong name of a diagnostic that carries no suggestion, and the closest existing ones.
    fn closest(session: &mut SessionInfo, path: &str, code: &str, diagnostic: &Diagnostic, text: &str) -> Option<(String, Vec<String>)> {
        let quoted = Self::quoted(&diagnostic.message);
        let models = |session: &SessionInfo| -> Vec<String> { session.model_mgr().iter_models().map(|(name, _)| name.to_string()).collect() };
        let (name, candidates) = match code {
            // the comodel of a field, named at the range
            "OLS03016" => (Self::names_at(text, diagnostic.range).into_iter().next()?, models(session)),
            // "Model '{0}' not found"
            "OLS05056" => (quoted.first()?.clone(), models(session)),
            // "Field '{0}' not found in model '{1}'", "Inverse field {0} does not exist on comodel {1}"
            _ => {
                let (field, model) = if code == "OLS05057" {
                    (quoted.first()?.clone(), quoted.get(1)?.clone())
                } else {
                    let words: Vec<&str> = diagnostic.message.split_whitespace().collect();
                    (words.get(2)?.to_string(), words.last()?.to_string())
                };
                // a path (`partner_id:id` of a CSV header): its first field
                let field = field.split([':', '/', '.']).next()?.to_string();
                let from_module = crate::core::odoo::SyncOdoo::get_symbol_of_opened_file(session, Path::new(path))
                    .and_then(|file| session.st().find_module(SymbolKey::from(file)));
                let class = session.model_mgr().get_model(&model)?.get_main_symbols(session, from_module).next()?;
                let fields = SymbolTable::all_fields(class.into(), session, from_module).into_keys().map(|f| f.to_string()).collect();
                (field, fields)
            },
        };
        let suggestions = closest_names(&name, candidates);
        (!suggestions.is_empty()).then_some((name, suggestions))
    }

    /// One edit that removes or renames what the diagnostic is on.
    fn cleanup(uri: &lsp_types::Uri, code: &str, diagnostic: &Diagnostic, text: &str) -> Option<CodeAction> {
        let (start, end) = (Self::offset_of(text, diagnostic.range.start)?, Self::offset_of(text, diagnostic.range.end)?);
        let at = text.get(start..end)?;
        let (title, from, to, new_text) = match code {
            // ` t-name="..."`: the attribute and the space before it
            "OLS05077" => {
                let from = text[..start].trim_end().len();
                (S!("Remove the t-name of the extension"), from, end, String::new())
            },
            // an item of `depends`, with its comma
            "OLS04006" => {
                let after = &text[end..];
                let before = text[..start].trim_end();
                if let Some(rest) = after.trim_start_matches([' ', '\t']).strip_prefix(',') {
                    // up to the next item of the line, else the comma only
                    let comma = text.len() - rest.len();
                    let spaces = rest.len() - rest.trim_start_matches([' ', '\t']).len();
                    let line_start = text[..start].rfind('\n').map_or(0, |newline| newline + 1);
                    let (from, to) = if !rest[spaces..].starts_with(['\n', '\r']) {
                        (start, comma + spaces)
                    } else if text[line_start..start].trim().is_empty() {
                        // alone on its line: the line
                        let line_end = rest[spaces..].find('\n').map_or(text.len(), |newline| comma + spaces + newline + 1);
                        (line_start, line_end)
                    } else {
                        (start, comma)
                    };
                    (S!("Remove the module from its own dependencies"), from, to, String::new())
                } else if before.ends_with(',') {
                    (S!("Remove the module from its own dependencies"), before.len() - 1, end, String::new())
                } else {
                    (S!("Remove the module from its own dependencies"), start, end, String::new())
                }
            },
            // `'active'`: the key between its quotes
            _ => {
                // Odoo reads `active` only without `auto_install` (`load_information_from_description_file`)
                if text.contains("'auto_install'") || text.contains("\"auto_install\"") {
                    return None;
                }
                let index = at.find("active")?;
                (S!("Replace 'active' by 'auto_install'"), start + index, start + index + "active".len(), S!("auto_install"))
            },
        };
        let range = Range { start: Self::position_of(text, from), end: Self::position_of(text, to) };
        Some(CodeAction {
            title,
            kind: Some(CodeActionKind::QUICKFIX),
            diagnostics: Some(vec![diagnostic.clone()]),
            edit: Some(WorkspaceEdit { changes: Some(HashMap::from([(uri.clone(), vec![TextEdit { range, new_text }])])), document_changes: None, change_annotations: None }),
            command: None,
            is_preferred: Some(true),
            disabled: None,
            data: None,
        })
    }

    fn missing_modules(session: &mut SessionInfo, code: &str, diagnostic: &Diagnostic, text: &str) -> Vec<String> {
        let quoted = Self::quoted(&diagnostic.message);
        match code {
            "OLS05078" | "OLS06001" => quoted.into_iter().take(1).collect(),
            "OLS03028" => quoted.into_iter().nth(1).into_iter().collect(),
            "OLS03003" => diagnostic.message.split_whitespace().next().map(str::to_string).into_iter().collect(),
            // "Model '{0}' not found in module '{1}' or its dependencies"
            "OLS05055" => quoted.first().map(|model| Self::modules_of_model(session, model)).unwrap_or_default(),
            // the modules declaring the models named at the range
            "OLS03001" | "OLS03004" | "OLS03015" => {
                let mut modules: Vec<String> = Self::names_at(text, diagnostic.range).iter()
                    .flat_map(|model| Self::modules_of_model(session, model))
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
        let edits: Vec<TextEdit> = Self::dependency_edit(&manifest_text, module)?.into_iter().map(|(offset, insert)| {
            let position = Self::position_of(&manifest_text, offset);
            TextEdit { range: Range { start: position, end: position }, new_text: insert }
        }).collect();
        let own_name = session.st()[own].dir_name.to_string();
        Some(CodeAction {
            title: format!("Add '{module}' to the dependencies of '{own_name}'"),
            kind: Some(CodeActionKind::QUICKFIX),
            diagnostics: Some(vec![diagnostic.clone()]),
            edit: Some(WorkspaceEdit { changes: Some(HashMap::from([(FileMgr::pathname2uri(&manifest), edits)])), document_changes: None, change_annotations: None }),
            command: None,
            is_preferred: Some(true),
            disabled: None,
            data: None,
        })
    }

    /// Where and what to insert in the text of a manifest to add `module` to its `depends`, in the
    /// style of the manifest: the quote of the last item of the list (of the file for an empty
    /// list or a new key), the indentation and the line ending of the file. An item goes on its
    /// own line when the last one is alone at the start of its line, and then after the comment
    /// of that line, which stays with its item. The insertions come in the order of the text.
    fn dependency_edit(manifest_text: &str, module: &str) -> Option<Vec<(usize, String)>> {
        let parsed = ruff_python_parser::parse_module(manifest_text).ok()?;
        let Some(Stmt::Expr(statement)) = parsed.suite().first() else { return None };
        let Expr::Dict(dict) = &*statement.value else { return None };
        let stylist = Stylist::from_tokens(parsed.tokens(), manifest_text);
        let quoted = |quote: Quote| format!("{quote}{module}{quote}");
        let edits = match dict.items.iter().find(|item| matches!(&item.key, Some(Expr::StringLiteral(k)) if k.value.to_str() == "depends")) {
            Some(item) => match &item.value {
                Expr::List(list) => match list.elts.last() {
                    Some(last) => {
                        let quote = match last {
                            Expr::StringLiteral(string) => string.value.iter().last().map_or(stylist.quote(), |part| part.flags.quote_style()),
                            _ => stylist.quote(),
                        };
                        let start = last.start().to_usize();
                        let line_start = manifest_text[..start].rfind(['\n', '\r']).map_or(0, |newline| newline + 1);
                        let indent = &manifest_text[line_start..start];
                        let own_line = line_start > list.start().to_usize() && indent.chars().all(|c| c == ' ' || c == '\t');
                        let end = last.end().to_usize();
                        let line_end = manifest_text[end..].find(['\n', '\r']).map_or(manifest_text.len(), |newline| end + newline);
                        // what follows the item on its line: a comma, a comment, or the rest of the list
                        let rest = manifest_text[end..line_end].trim_start();
                        let (comma, after_comma) = match rest.strip_prefix(',') {
                            Some(after) => (true, after.trim_start()),
                            None => (false, rest),
                        };
                        let line_ending = stylist.line_ending();
                        let new_line = format!("{}{indent}{}", line_ending.as_str(), quoted(quote));
                        if !own_line {
                            vec![(end, format!(", {}", quoted(quote)))]
                        } else if after_comma.starts_with('#') || (comma && after_comma.is_empty()) {
                            // the line ends with the item: the new one goes after it, with a comma as the item has
                            if comma {
                                vec![(line_end, format!("{new_line},"))]
                            } else {
                                vec![(end, S!(",")), (line_end, new_line)]
                            }
                        } else {
                            // right after the item, before its comma
                            vec![(end, format!(",{new_line}"))]
                        }
                    },
                    None => vec![(list.start().to_usize() + 1, quoted(stylist.quote()))],
                },
                _ => return None,
            },
            None => {
                let quote = stylist.quote();
                let (line_ending, indent) = (stylist.line_ending().as_str(), stylist.indentation().as_str());
                vec![(dict.start().to_usize() + 1, format!("{line_ending}{indent}{quote}depends{quote}: [{}],", quoted(quote)))]
            },
        };
        Some(edits)
    }

    /// The quick fix of a deprecated import: `name`, imported at the diagnostic, is imported from `target`.
    fn move_import(uri: &lsp_types::Uri, diagnostic: &Diagnostic, text: &str, name: &str, target: &str) -> Option<CodeAction> {
        let offset = Self::offset_of(text, diagnostic.range.start)?;
        let edits = Self::move_import_edits(text, offset, name, target)?.into_iter().map(|(from, to, new_text)| {
            TextEdit { range: Range { start: Self::position_of(text, from), end: Self::position_of(text, to) }, new_text }
        }).collect();
        Some(CodeAction {
            title: format!("Import '{name}' from '{target}'"),
            kind: Some(CodeActionKind::QUICKFIX),
            diagnostics: Some(vec![diagnostic.clone()]),
            edit: Some(WorkspaceEdit { changes: Some(HashMap::from([(uri.clone(), edits)])), document_changes: None, change_annotations: None }),
            command: None,
            is_preferred: Some(true),
            disabled: None,
            data: None,
        })
    }

    /// The replacements (from, to, text), in the order of the text, that import `name` from the module `target`
    /// instead of the `from ... import` statement that imports it at `offset`:
    /// - alone in its statement, at any depth: the module of the statement is replaced;
    /// - among other names, in a statement of the module level: it is taken out of the statement and added to a
    ///   `from <target> import` that comes before, else imported on a new line after the statement. A comment of
    ///   its line stays.
    ///
    /// Nothing for another name (`cache` is not in `odoo.api`), a relative import, a statement with several
    /// names that is not at the module level (the new line would need its indentation) or is followed by
    /// another statement on its line.
    fn move_import_edits(text: &str, offset: usize, name: &str, target: &str) -> Option<Vec<(usize, usize, String)>> {
        struct Finder<'a> { offset: TextSize, found: Option<&'a StmtImportFrom> }
        impl<'a> Visitor<'a> for Finder<'a> {
            fn visit_stmt(&mut self, statement: &'a Stmt) {
                if !statement.range().contains_inclusive(self.offset) {
                    return;
                }
                match statement {
                    Stmt::ImportFrom(import) => self.found = Some(import),
                    _ => walk_stmt(self, statement),
                }
            }
        }
        let parsed = ruff_python_parser::parse_module(text).ok()?;
        let mut finder = Finder { offset: TextSize::try_from(offset).ok()?, found: None };
        finder.visit_body(parsed.suite());
        let import = finder.found?;
        let index = import.names.iter().position(|alias| alias.range().contains_inclusive(finder.offset))?;
        let alias = &import.names[index];
        let module = import.module.as_ref()?;
        if import.level != 0 || alias.name.as_str() != name || module.as_str() == target {
            return None;
        }
        if import.names.len() == 1 {
            return Some(vec![(module.start().to_usize(), module.end().to_usize(), target.to_string())]);
        }
        let position = parsed.suite().iter().position(|statement| matches!(statement, Stmt::ImportFrom(other) if std::ptr::eq(other, import)))?;
        let imported = &text[alias.range()];
        // the name out of the list, with one of its commas
        let (start, end) = (alias.start().to_usize(), alias.end().to_usize());
        let removal = match import.names.get(index + 1) {
            Some(next) => {
                let between = &text[end..next.start().to_usize()];
                match (between.find('#'), between.find(',')) {
                    // a comment after the name: it stays, the comma goes
                    (Some(comment), Some(comma)) if comma < comment => (start, end + comma + 1),
                    (Some(_), _) => (start, end),
                    _ => (start, next.start().to_usize()),
                }
            },
            None => (import.names[index - 1].end().to_usize(), end),
        };
        let existing = parsed.suite()[..position].iter().rev().find_map(|statement| match statement {
            Stmt::ImportFrom(other) if other.level == 0
                && other.module.as_ref().is_some_and(|module| module.as_str() == target)
                && !other.names.iter().any(|alias| alias.name.as_str() == "*") => other.names.last(),
            _ => None,
        });
        let addition = match existing {
            Some(last) => (last.end().to_usize(), format!(", {imported}")),
            None => {
                let statement_end = import.end().to_usize();
                let line_end = text[statement_end..].find(['\n', '\r']).map_or(text.len(), |newline| statement_end + newline);
                let rest = text[statement_end..line_end].trim_start();
                if !rest.is_empty() && !rest.starts_with('#') {
                    return None;
                }
                let line_ending = Stylist::from_tokens(parsed.tokens(), text).line_ending();
                (line_end, format!("{}from {target} import {imported}", line_ending.as_str()))
            },
        };
        let mut edits = vec![(removal.0, removal.1, String::new()), (addition.0, addition.0, addition.1)];
        edits.sort_by_key(|edit| edit.0);
        Some(edits)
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
        Self::replacements(uri, diagnostic, text, name, suggestions, false)
    }

    /// One edit for each of `suggestions`, on `name` in the range of the diagnostic: its last
    /// whole-word occurrence there, or with `first`, its first one, between quotes if any (the
    /// range is a whole node of XML, the name is in its attribute, before its text).
    fn replacements(uri: &lsp_types::Uri, diagnostic: &Diagnostic, text: &str, name: &str, suggestions: Vec<String>, first: bool) -> Vec<CodeAction> {
        let Some(at) = Self::text_at(text, diagnostic.range) else { return vec![] };
        let is_name = |c: char| c.is_alphanumeric() || c == '_';
        let mut occurrences = at.match_indices(name).filter(|(index, _)| {
            !at[..*index].chars().next_back().is_some_and(is_name) && !at[index + name.len()..].chars().next().is_some_and(is_name)
        });
        // between quotes before anything else: `<field name="field">`
        let quoted = || ['"', '\''].into_iter().filter_map(|quote| at.find(&format!("{quote}{name}{quote}"))).min().map(|index| index + 1);
        let Some(index) = (if first { quoted().or_else(|| occurrences.next().map(|(index, _)| index)) } else { occurrences.last().map(|(index, _)| index) }) else { return vec![] };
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


#[cfg(test)]
mod tests {
    use super::*;

    fn cleaned(text: &str, code: &str, target: &str) -> String {
        let start = text.find(target).unwrap();
        let range = Range { start: CodeActionFeature::position_of(text, start), end: CodeActionFeature::position_of(text, start + target.len()) };
        let diagnostic = Diagnostic { range, ..Default::default() };
        let uri: lsp_types::Uri = "file:///a".parse().unwrap();
        let action = CodeActionFeature::cleanup(&uri, code, &diagnostic, text).unwrap();
        let edit = action.edit.unwrap().changes.unwrap().into_values().next().unwrap().remove(0);
        let (from, to) = (CodeActionFeature::offset_of(text, edit.range.start).unwrap(), CodeActionFeature::offset_of(text, edit.range.end).unwrap());
        format!("{}{}{}", &text[..from], edit.new_text, &text[to..])
    }

    /// `text` after the quick fix on `name` at its first occurrence after `import`.
    fn moved(text: &str, name: &str, target: &str) -> Option<String> {
        let offset = text.find("import")? + text[text.find("import")?..].find(name)?;
        let mut result = text.to_string();
        let edits = CodeActionFeature::move_import_edits(text, offset, name, target)?;
        assert!(edits.windows(2).all(|pair| pair[0].1 <= pair[1].0), "edits overlap: {edits:?}");
        for (from, to, new_text) in edits.into_iter().rev() {
            result.replace_range(from..to, &new_text);
        }
        assert!(ruff_python_parser::parse_module(&result).is_ok(), "not Python: {result}");
        Some(result)
    }

    #[test]
    fn import_alone_changes_its_module() {
        assert_eq!(moved("from odoo.tools import ormcache\n", "ormcache", "odoo.api").unwrap(), "from odoo.api import ormcache\n");
        assert_eq!(moved("from odoo.tools import ormcache as oc\n", "ormcache", "odoo.api").unwrap(), "from odoo.api import ormcache as oc\n");
        // at any depth
        assert_eq!(
            moved("try:\n    from odoo.tools import ormcache\nexcept ImportError:\n    pass\n", "ormcache", "odoo.api").unwrap(),
            "try:\n    from odoo.api import ormcache\nexcept ImportError:\n    pass\n",
        );
        assert_eq!(moved("from odoo.tests.common import Form\n", "Form", "odoo.tests").unwrap(), "from odoo.tests import Form\n");
    }

    #[test]
    fn import_among_others_moves_to_a_new_line() {
        assert_eq!(
            moved("from odoo.tools import float_round, ormcache\nx = 1\n", "ormcache", "odoo.api").unwrap(),
            "from odoo.tools import float_round\nfrom odoo.api import ormcache\nx = 1\n",
        );
        assert_eq!(
            moved("from odoo.tools import ormcache as oc, float_round  # tools\n", "ormcache", "odoo.api").unwrap(),
            "from odoo.tools import float_round  # tools\nfrom odoo.api import ormcache as oc\n",
        );
        assert_eq!(
            moved("from odoo.tools import float_round, ormcache\r\nx = 1\r\n", "ormcache", "odoo.api").unwrap(),
            "from odoo.tools import float_round\r\nfrom odoo.api import ormcache\r\nx = 1\r\n",
        );
        assert_eq!(
            moved("from odoo.tests.common import Form, TransactionCase\n", "Form", "odoo.tests").unwrap(),
            "from odoo.tests.common import TransactionCase\nfrom odoo.tests import Form\n",
        );
        // the last statement of a file without a final line ending
        assert_eq!(
            moved("from odoo.tools import float_round, ormcache", "ormcache", "odoo.api").unwrap(),
            "from odoo.tools import float_round\nfrom odoo.api import ormcache",
        );
    }

    #[test]
    fn import_in_parentheses_keeps_the_comments() {
        assert_eq!(
            moved("from odoo.tools import (\n    float_round,\n    ormcache,\n)\n", "ormcache", "odoo.api").unwrap(),
            "from odoo.tools import (\n    float_round,\n)\nfrom odoo.api import ormcache\n",
        );
        assert_eq!(
            moved("from odoo.tools import (\n    ormcache,  # the cache\n    float_round,\n)\n", "ormcache", "odoo.api").unwrap(),
            "from odoo.tools import (\n      # the cache\n    float_round,\n)\nfrom odoo.api import ormcache\n",
        );
    }

    #[test]
    fn import_joins_the_one_of_its_new_module() {
        assert_eq!(
            moved("from odoo.api import depends\nfrom odoo.tools import ormcache, float_round\n", "ormcache", "odoo.api").unwrap(),
            "from odoo.api import depends, ormcache\nfrom odoo.tools import float_round\n",
        );
        // one that comes after is not used: the name would be bound later
        assert_eq!(
            moved("from odoo.tools import ormcache, float_round\nfrom odoo.api import depends\n", "ormcache", "odoo.api").unwrap(),
            "from odoo.tools import float_round\nfrom odoo.api import ormcache\nfrom odoo.api import depends\n",
        );
    }

    #[test]
    fn import_not_moved() {
        // `odoo.api` has no `cache`
        assert_eq!(CodeActionFeature::move_import_edits("from odoo.tools import cache\n", 23, "ormcache", "odoo.api"), None);
        // several names in a block: the new line would need the indentation of the block
        assert_eq!(moved("try:\n    from odoo.tools import ormcache, float_round\nexcept ImportError:\n    pass\n", "ormcache", "odoo.api"), None);
        // another statement on the line
        assert_eq!(moved("from odoo.tools import a, ormcache; x = 1\n", "ormcache", "odoo.api"), None);
        // a relative import, an attribute (`common.Form`)
        assert_eq!(moved("from .tools import ormcache, a\n", "ormcache", "odoo.api"), None);
        assert_eq!(CodeActionFeature::move_import_edits("from odoo.tests import common\ncommon.Form(record)\n", 37, "Form", "odoo.tests"), None);
    }

    #[test]
    fn t_name_of_an_extension_is_removed_with_its_space() {
        let text = "<t t-name=\"a.B\" t-inherit=\"a.C\" t-inherit-mode=\"extension\"/>";
        assert_eq!(cleaned(text, "OLS05077", "t-name=\"a.B\""), "<t t-inherit=\"a.C\" t-inherit-mode=\"extension\"/>");
        let text = "<t t-inherit=\"a.C\"\n   t-name=\"a.B\"/>";
        assert_eq!(cleaned(text, "OLS05077", "t-name=\"a.B\""), "<t t-inherit=\"a.C\"/>");
    }

    #[test]
    fn own_module_leaves_depends_with_its_comma() {
        assert_eq!(cleaned("'depends': ['me'],", "OLS04006", "'me'"), "'depends': [],");
        assert_eq!(cleaned("'depends': ['me', 'base'],", "OLS04006", "'me'"), "'depends': ['base'],");
        assert_eq!(cleaned("'depends': ['base', 'me'],", "OLS04006", "'me'"), "'depends': ['base'],");
        assert_eq!(cleaned("[\n    'me',\n    'base',\n]", "OLS04006", "'me'"), "[\n    'base',\n]");
    }

    #[test]
    fn active_becomes_auto_install_between_its_quotes() {
        assert_eq!(cleaned("{\"active\": True}", "OLS03302", "\"active\""), "{\"auto_install\": True}");
    }

    fn with_dependency(text: &str) -> Option<String> {
        let mut result = text.to_string();
        for (offset, insert) in CodeActionFeature::dependency_edit(text, "sale")?.into_iter().rev() {
            result.insert_str(offset, &insert);
        }
        Some(result)
    }

    fn added(text: &str) -> String {
        with_dependency(text).unwrap()
    }

    #[test]
    fn dependency_in_the_quotes_of_the_manifest() {
        assert_eq!(added("{\"name\": \"X\", \"depends\": [\"base\"]}"), "{\"name\": \"X\", \"depends\": [\"base\", \"sale\"]}");
        assert_eq!(added("{\"name\": \"X\", \"depends\": []}"), "{\"name\": \"X\", \"depends\": [\"sale\"]}");
        assert_eq!(added("{\n    'name': 'X',\n    'depends' : [],\n}"), "{\n    'name': 'X',\n    'depends' : ['sale'],\n}");
        assert_eq!(added("{'name': 'X', 'depends': ['base']}"), "{'name': 'X', 'depends': ['base', 'sale']}");
        // the first string of the file is the key, a description in triple quotes is not looked at
        assert_eq!(added("{\n    'description': \"\"\"a\"\"\",\n    'depends': [],\n}"), "{\n    'description': \"\"\"a\"\"\",\n    'depends': ['sale'],\n}");
    }

    #[test]
    fn dependency_in_the_quotes_of_the_last_item() {
        // a non-empty list: its last item, not the first string of the file
        assert_eq!(added("{\"name\": 'X', 'depends': ['a']}"), "{\"name\": 'X', 'depends': ['a', 'sale']}");
        assert_eq!(added("{'name': 'X', 'depends': ['a', \"b\"]}"), "{'name': 'X', 'depends': ['a', \"b\", \"sale\"]}");
        assert_eq!(added("{\"name\": \"X\", \"depends\": [\"a\", 'b']}"), "{\"name\": \"X\", \"depends\": [\"a\", 'b', 'sale']}");
        // an empty list and a last item that is not a string: the first string of the file
        assert_eq!(added("{\"name\": 'X', 'depends': []}"), "{\"name\": 'X', 'depends': [\"sale\"]}");
        assert_eq!(added("{\"name\": 'X', 'depends': ['a', B]}"), "{\"name\": 'X', 'depends': ['a', B, \"sale\"]}");
    }

    #[test]
    fn depends_key_in_the_indentation_of_the_manifest() {
        assert_eq!(added("{\n    \"name\": \"X\",\n}"), "{\n    \"depends\": [\"sale\"],\n    \"name\": \"X\",\n}");
        assert_eq!(added("{\n\t'name': 'X',\n}"), "{\n\t'depends': ['sale'],\n\t'name': 'X',\n}");
        assert_eq!(added("{\n  'name': 'X',\n}"), "{\n  'depends': ['sale'],\n  'name': 'X',\n}");
        assert_eq!(added("# c\n{\n\t\"name\": \"X\",\n}"), "# c\n{\n\t\"depends\": [\"sale\"],\n\t\"name\": \"X\",\n}");
    }

    #[test]
    fn depends_key_with_the_line_ending_of_the_manifest() {
        assert_eq!(added("{\r\n    'name': 'X',\r\n}"), "{\r\n    'depends': ['sale'],\r\n    'name': 'X',\r\n}");
        assert_eq!(added("{\r\n    'depends': [],\r\n}"), "{\r\n    'depends': ['sale'],\r\n}");
    }

    #[test]
    fn dependency_defaults_without_strings() {
        assert_eq!(added("{}\n"), "{\n    \"depends\": [\"sale\"],}\n");
        assert_eq!(added("{'name': 'X'}\n"), "{\n    'depends': ['sale'],'name': 'X'}\n");
    }

    #[test]
    fn dependency_not_added_to_what_is_not_a_list() {
        assert_eq!(with_dependency("{'depends': ('base',)}"), None);
        assert_eq!(with_dependency("{'depends': BASE + ['mail']}"), None);
        assert_eq!(with_dependency("['base']"), None);
        assert_eq!(with_dependency("{'depends': ['base'}"), None);
        assert_eq!(with_dependency(""), None);
    }

    #[test]
    fn dependency_on_its_own_line() {
        // with and without a trailing comma, as the list has it
        assert_eq!(
            added("{\n    'depends': [\n        'base',\n        'mail',\n    ],\n}"),
            "{\n    'depends': [\n        'base',\n        'mail',\n        'sale',\n    ],\n}",
        );
        assert_eq!(added("{\"depends\": [\n    \"base\"\n]}"), "{\"depends\": [\n    \"base\",\n    \"sale\"\n]}");
        // the indentation and the line ending of the last item
        assert_eq!(added("{\n\t'depends': [\n\t\t'base',\n\t],\n}"), "{\n\t'depends': [\n\t\t'base',\n\t\t'sale',\n\t],\n}");
        assert_eq!(added("{\n  'depends': [\n    'base',\n  ],\n}"), "{\n  'depends': [\n    'base',\n    'sale',\n  ],\n}");
        assert_eq!(added("{\r\n    'depends': [\r\n        'base',\r\n    ],\r\n}"), "{\r\n    'depends': [\r\n        'base',\r\n        'sale',\r\n    ],\r\n}");
        // the quote of the last item
        assert_eq!(added("{\n    \"depends\": [\n        \"base\",\n        'mail',\n    ],\n}"), "{\n    \"depends\": [\n        \"base\",\n        'mail',\n        'sale',\n    ],\n}");
    }

    #[test]
    fn dependency_stays_inline_when_the_last_item_shares_its_line() {
        assert_eq!(added("{\n    'depends': ['base', 'mail'],\n}"), "{\n    'depends': ['base', 'mail', 'sale'],\n}");
        assert_eq!(added("{\n    'depends': [\n        'base', 'mail',\n    ],\n}"), "{\n    'depends': [\n        'base', 'mail', 'sale',\n    ],\n}");
        assert_eq!(added("{\n    'depends': ['base',\n                'mail'],\n}"), "{\n    'depends': ['base',\n                'mail',\n                'sale'],\n}");
    }

    #[test]
    fn dependency_leaves_the_comment_with_its_item() {
        // an item on its own line keeps the comment of its line
        assert_eq!(
            added("{\n    'depends': [\n        'base',  # the core\n    ],\n}"),
            "{\n    'depends': [\n        'base',  # the core\n        'sale',\n    ],\n}",
        );
        assert_eq!(
            added("{\n    'depends': [\n        'base'  # the core\n    ],\n}"),
            "{\n    'depends': [\n        'base',  # the core\n        'sale'\n    ],\n}",
        );
        assert_eq!(
            added("{\r\n    'depends': [\r\n        'base',  # the core\r\n    ],\r\n}"),
            "{\r\n    'depends': [\r\n        'base',  # the core\r\n        'sale',\r\n    ],\r\n}",
        );
        // the list closed on the line of the item: before the bracket
        assert_eq!(added("{\n    'depends': [\n        'base', ]\n}"), "{\n    'depends': [\n        'base',\n        'sale', ]\n}");
        // inline, the comment is after the list
        assert_eq!(added("{\n    'depends': ['base'],  # the core\n}"), "{\n    'depends': ['base', 'sale'],  # the core\n}");
    }
}
