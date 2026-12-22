use lsp_types::{DocumentSymbol, DocumentSymbolResponse, Range, SymbolKind};
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{Expr, ExprName, Identifier, Pattern, Stmt, StmtAnnAssign, StmtAssign, StmtAugAssign, StmtClassDef, StmtFor, StmtFunctionDef, StmtGlobal, StmtIf, StmtImport, StmtImportFrom, StmtMatch, StmtNonlocal, StmtTry, StmtTypeAlias, StmtWhile, StmtWith};
use ruff_text_size::{Ranged, TextRange, TextSize};
use std::path::Path;

use crate::features::csv_ast_utils::{CsvFieldIter, CsvRecordIter};
use crate::utils::csv_model_name;

use crate::{S, core::{file_mgr::{Ast, FileInfoKey}, python_utils::{Assign, AssignTargetType, unpack_assign}}, threads::SessionInfo};


pub struct DocumentSymbolFeature;

impl DocumentSymbolFeature {

    pub fn get_symbols(session: &mut SessionInfo, file_info: FileInfoKey) -> Option<DocumentSymbolResponse> {
        crate::core::file_mgr::FileMgr::ensure_ast(session, file_info);
        let mut results = vec![];

        // JS/TS: delegate to TypeScript (textDocument/documentSymbol).
        let is_js = matches!(
            session.file_mgr()[file_info].file_info_ast.ast,
            Ast::JsAst(_)
        );
        if is_js {
            let uri = session.file_mgr()[file_info].uri.clone();
            if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
                results = bridge.get_nav_tree(&uri);
            }
            return if results.is_empty() { None } else { Some(DocumentSymbolResponse::Nested(results)) };
        }

        let file_info_bw = &session.file_mgr()[file_info];
        let file_info_ast = &file_info_bw.file_info_ast;
        if let Some(py_ast) = file_info_ast.ast.as_py_ast() {
            let ast = py_ast.get_stmts();
            for stmt in ast.iter() {
                DocumentSymbolFeature::visit_stmt(session, stmt, &mut results, file_info);
            }
        } else if file_info_bw.uri.ends_with(".xml") {
            let data = file_info_bw.text_document()?.contents();
            // the outline of a file that does not parse is the one of its repair
            let mut buffer = String::new();
            if let Some(tree) = crate::features::xml_repair::parse(data, &mut buffer) {
                DocumentSymbolFeature::visit_xml_document(session, tree.document, &mut results, file_info);
            }
        } else if file_info_bw.uri.ends_with(".csv") {
            let data = file_info_bw.text_document()?.contents();
            results = DocumentSymbolFeature::csv_records(session, file_info, data);
        }
        if results.is_empty() {
            return None;
        }
        Some(DocumentSymbolResponse::Nested(results))
    }

    /// The outline of a CSV data file: each record, named by its `id`.
    fn csv_records(session: &SessionInfo, file_info: FileInfoKey, data: &str) -> Vec<DocumentSymbol> {
        let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(data.as_bytes());
        let Ok(header) = reader.headers().cloned() else { return vec![] };
        let Some(id_column) = header.iter().position(|name| name == "id") else { return vec![] };
        let file = &session.file_mgr()[file_info];
        let model = Path::new(&file.uri).file_stem().and_then(|stem| stem.to_str()).map(|stem| csv_model_name(stem).to_string());
        let to_range = |range: TextRange| file.text_range_to_range(range, session.sync_odoo.encoding);
        let mut records = vec![];
        for (range, record) in CsvRecordIter::new(&mut reader, data) {
            let Ok(record) = record else { continue };
            let Some(mut cells) = CsvFieldIter::new(&record, data) else { continue };
            let Some((cell, id)) = cells.nth(id_column) else { continue };
            let name = id.trim();
            if name.is_empty() {
                continue;
            }
            // the record without the line end that closes it, the id without its quotes
            let end = range.start().to_usize() + data[range].trim_end_matches(['\r', '\n']).len();
            let raw = &data[cell];
            let selection = if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
                TextRange::new(cell.start() + TextSize::new(1), cell.end() - TextSize::new(1))
            } else {
                cell
            };
            records.push(DocumentSymbol {
                name: name.to_string(),
                detail: model.clone(),
                kind: SymbolKind::OBJECT,
                tags: None,
                #[allow(deprecated)]
                deprecated: None,
                range: to_range(TextRange::new(range.start(), TextSize::new(end as u32))),
                selection_range: to_range(selection),
                children: None,
            });
        }
        records
    }

    fn visit_stmt(session: &SessionInfo, stmt: &Stmt, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey) {
        // the compound statements take the names bound in their own expressions in order, clause by clause
        if !matches!(stmt, Stmt::For(_) | Stmt::While(_) | Stmt::If(_) | Stmt::With(_) | Stmt::Match(_) | Stmt::Try(_)) {
            let mut bound = BoundNames::default();
            visitor::walk_stmt(&mut bound, stmt);
            DocumentSymbolFeature::push_names(session, results, file_info, bound.names);
        }
        match stmt {
            Stmt::FunctionDef(stmt_function_def) => {DocumentSymbolFeature::visit_function(session, results, file_info, stmt_function_def)},
            Stmt::ClassDef(stmt_class_def) => {DocumentSymbolFeature::visit_class(session, results, file_info, stmt_class_def)},
            Stmt::Assign(stmt_assign) => {DocumentSymbolFeature::visit_assign(session, results, file_info, stmt_assign)},
            Stmt::AugAssign(stmt_aug_assign) => {DocumentSymbolFeature::visit_aug_assign(session, results, file_info, stmt_aug_assign)},
            Stmt::AnnAssign(stmt_ann_assign) => {DocumentSymbolFeature::visit_ann_assign(session, results, file_info, stmt_ann_assign)},
            Stmt::TypeAlias(stmt_type_alias) => {DocumentSymbolFeature::visit_type_alias(session, results, file_info, stmt_type_alias)},
            Stmt::For(stmt_for) => {DocumentSymbolFeature::visit_for(session, results, file_info, stmt_for)},
            Stmt::While(stmt_while) => {DocumentSymbolFeature::visit_while(session, results, file_info, stmt_while)},
            Stmt::If(stmt_if) => {DocumentSymbolFeature::visit_if(session, results, file_info, stmt_if)},
            Stmt::With(stmt_with) => {DocumentSymbolFeature::visit_with(session, results, file_info, stmt_with)},
            Stmt::Match(stmt_match) => {DocumentSymbolFeature::visit_match(session, results, file_info, stmt_match)},
            Stmt::Try(stmt_try) => {DocumentSymbolFeature::visit_try(session, results, file_info, stmt_try)},
            Stmt::Import(stmt_import) => {DocumentSymbolFeature::visit_import(session, results, file_info, stmt_import)},
            Stmt::ImportFrom(stmt_import_from) => {DocumentSymbolFeature::visit_import_from(session, results, file_info, stmt_import_from)},
            Stmt::Global(stmt_global) => {DocumentSymbolFeature::visit_global(session, results, file_info, stmt_global)},
            Stmt::Nonlocal(stmt_nonlocal) => {DocumentSymbolFeature::visit_nonlocal(session, results, file_info, stmt_nonlocal)},
            _ => {}
        }
    }

    fn visit_function(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, stmt_function_def: &StmtFunctionDef) {
        if stmt_function_def.name.to_string().is_empty() {
            return;
        }
        let mut children_symbols: Vec<DocumentSymbol> = vec![];
        for arg in stmt_function_def.parameters.posonlyargs.iter().map(|x| &x.parameter)
            .chain(stmt_function_def.parameters.args.iter().map(|x| &x.parameter))
            .chain(stmt_function_def.parameters.vararg.iter().map(|x| &**x))
            .chain(stmt_function_def.parameters.kwonlyargs.iter().map(|x| &x.parameter))
            .chain(stmt_function_def.parameters.kwarg.iter().map(|x| &**x)) {
                children_symbols.push(DocumentSymbol{
                name: arg.name.id.to_string(),
                detail: None,
                kind: SymbolKind::VARIABLE,
                tags: None,
                #[allow(deprecated)]
                deprecated: None,
                range: session.file_mgr()[file_info].text_range_to_range(arg.range, session.sync_odoo.encoding),
                selection_range: session.file_mgr()[file_info].text_range_to_range(arg.range, session.sync_odoo.encoding),
                children: None
            });
        }
        for child in stmt_function_def.body.iter() {
            DocumentSymbolFeature::visit_stmt(session, child, &mut children_symbols, file_info);
        }
        results.push(DocumentSymbol{
            name: stmt_function_def.name.to_string(),
            detail: None,
            kind: SymbolKind::FUNCTION,
            tags: None,
            #[allow(deprecated)]
            deprecated: None,
            range: session.file_mgr()[file_info].text_range_to_range(stmt_function_def.range(), session.sync_odoo.encoding),
            selection_range: session.file_mgr()[file_info].text_range_to_range(stmt_function_def.name.range(), session.sync_odoo.encoding),
            children: Some(children_symbols)
        });
    }

    fn visit_class(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, stmt_class_def: &StmtClassDef) {
        if stmt_class_def.name.to_string().is_empty() {
            return;
        }
        let mut children_symbols: Vec<DocumentSymbol> = vec![];
        for child in stmt_class_def.body.iter() {
            DocumentSymbolFeature::visit_stmt(session, child, &mut children_symbols, file_info);
        }
        results.push(DocumentSymbol{
            name: stmt_class_def.name.to_string(),
            detail: None,
            kind: SymbolKind::CLASS,
            tags: None,
            #[allow(deprecated)]
            deprecated: None,
            range: session.file_mgr()[file_info].text_range_to_range(stmt_class_def.range(), session.sync_odoo.encoding),
            selection_range: session.file_mgr()[file_info].text_range_to_range(stmt_class_def.name.range(), session.sync_odoo.encoding),
            children: Some(children_symbols)
        });
    }

    fn visit_assign(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, stmt_assign: &StmtAssign) {
        let assigns = unpack_assign(&stmt_assign.targets, None, None);
        DocumentSymbolFeature::build_assign_results(session, results, file_info, assigns);
    }

    fn visit_aug_assign(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, stmt_aug_assign: &StmtAugAssign) {
        let assigns = unpack_assign(&[*stmt_aug_assign.target.clone()], None, None);
        DocumentSymbolFeature::build_assign_results(session, results, file_info, assigns);
    }

    fn visit_ann_assign(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, stmt_ann_assign: &StmtAnnAssign) {
        let assigns = unpack_assign(&[*stmt_ann_assign.target.clone()], None, None);
        DocumentSymbolFeature::build_assign_results(session, results, file_info, assigns);
    }

    fn build_assign_results(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, assigns: Vec<Assign>) {
        for assign in assigns.iter() {
            match assign.target {
                AssignTargetType::Name(ref target_name) => {
                    results.push(DocumentSymbol{
                        name: target_name.id.to_string(),
                        detail: None,
                        kind: SymbolKind::VARIABLE,
                        tags: None,
                        #[allow(deprecated)]
                        deprecated: None,
                        range: session.file_mgr()[file_info].text_range_to_range(target_name.range, session.sync_odoo.encoding),
                        selection_range: session.file_mgr()[file_info].text_range_to_range(target_name.range, session.sync_odoo.encoding),
                        children: None,
                    });
                },
                AssignTargetType::Attribute(_) => {

                }
            }
        }
    }

    fn visit_type_alias(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, stmt_type_alias: &StmtTypeAlias) {
        let name = match *stmt_type_alias.name {
            Expr::Name(ref name) => name.clone(),
            _ => {return;}
        };
        results.push(DocumentSymbol{
            name: name.id.to_string(),
            detail: None,
            kind: SymbolKind::VARIABLE,
            tags: None,
            #[allow(deprecated)]
            deprecated: None,
            range: session.file_mgr()[file_info].text_range_to_range(stmt_type_alias.range(), session.sync_odoo.encoding),
            selection_range: session.file_mgr()[file_info].text_range_to_range(name.range, session.sync_odoo.encoding),
            children: None
        });
    }

    /// Variables for names bound in an expression or a pattern (`(x := f())`, `case Point(x=a)`).
    fn push_names(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, names: Vec<(String, TextRange)>) {
        for (name, range) in names {
            let range = session.file_mgr()[file_info].text_range_to_range(range, session.sync_odoo.encoding);
            results.push(DocumentSymbol{
                name,
                detail: None,
                kind: SymbolKind::VARIABLE,
                tags: None,
                #[allow(deprecated)]
                deprecated: None,
                range,
                selection_range: range,
                children: None
            });
        }
    }

    fn push_expr_names(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, expr: &Expr) {
        let mut bound = BoundNames::default();
        bound.visit_expr(expr);
        DocumentSymbolFeature::push_names(session, results, file_info, bound.names);
    }

    fn visit_for(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, stmt_for: &StmtFor) {
        DocumentSymbolFeature::push_expr_names(session, results, file_info, &stmt_for.iter);
        let unpacked = unpack_assign(&[*stmt_for.target.clone()], None, None);
        DocumentSymbolFeature::build_assign_results(session, results, file_info, unpacked);
        DocumentSymbolFeature::push_branch_symbols(session, results, file_info, stmt_for.body.iter().chain(stmt_for.orelse.iter()));
    }

    fn visit_while(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, stmt_while: &StmtWhile) {
        DocumentSymbolFeature::push_expr_names(session, results, file_info, &stmt_while.test);
        DocumentSymbolFeature::push_branch_symbols(session, results, file_info, stmt_while.body.iter().chain(stmt_while.orelse.iter()));
    }

    fn visit_if(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, stmt_if: &StmtIf) {
        DocumentSymbolFeature::push_expr_names(session, results, file_info, &stmt_if.test);
        // a name bound by several branches is listed once: the first branch that binds it
        let mut branch_symbols = vec![];
        for child in stmt_if.body.iter() {
            DocumentSymbolFeature::visit_stmt(session, child, &mut branch_symbols, file_info);
        }
        for _else in stmt_if.elif_else_clauses.iter() {
            if let Some(test) = &_else.test {
                DocumentSymbolFeature::push_expr_names(session, &mut branch_symbols, file_info, test);
            }
            for child in _else.body.iter() {
                DocumentSymbolFeature::visit_stmt(session, child, &mut branch_symbols, file_info);
            }
        }
        let mut seen = std::collections::HashSet::new();
        for symbol in branch_symbols {
            if seen.insert(symbol.name.clone()) {
                results.push(symbol);
            }
        }
    }

    /// The symbols of the statements of several branches, a name bound in several listed once (the first).
    fn push_branch_symbols<'a>(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, branches: impl Iterator<Item = &'a Stmt>) {
        let mut symbols = vec![];
        for child in branches {
            DocumentSymbolFeature::visit_stmt(session, child, &mut symbols, file_info);
        }
        let mut seen = std::collections::HashSet::new();
        for symbol in symbols {
            if seen.insert(symbol.name.clone()) {
                results.push(symbol);
            }
        }
    }

    fn visit_with(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, stmt_with: &StmtWith) {
        for item in stmt_with.items.iter() {
            DocumentSymbolFeature::push_expr_names(session, results, file_info, &item.context_expr);
            if let Some(var) = &item.optional_vars {
                let name = match **var {
                    Expr::Name(ref name) => name.clone(),
                    _ => {continue;}
                };
                results.push(DocumentSymbol{
                    name: name.id.to_string(),
                    detail: None,
                    kind: SymbolKind::VARIABLE,
                    tags: None,
                    #[allow(deprecated)]
                    deprecated: None,
                    range: session.file_mgr()[file_info].text_range_to_range(var.range(), session.sync_odoo.encoding),
                    selection_range: session.file_mgr()[file_info].text_range_to_range(var.range(), session.sync_odoo.encoding),
                    children: None
                });
            }
        }
        for child in stmt_with.body.iter() {
            DocumentSymbolFeature::visit_stmt(session, child, results, file_info);
        }
    }

    fn visit_match(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, stmt_match: &StmtMatch) {
        DocumentSymbolFeature::push_expr_names(session, results, file_info, &stmt_match.subject);
        for case in stmt_match.cases.iter() {
            let mut bound = BoundNames::default();
            bound.visit_pattern(&case.pattern);
            if let Some(guard) = &case.guard {
                bound.visit_expr(guard);
            }
            DocumentSymbolFeature::push_names(session, results, file_info, bound.names);
            for child in case.body.iter() {
                DocumentSymbolFeature::visit_stmt(session, child, results, file_info);
            }
        }
    }

    fn visit_try(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, stmt_match: &StmtTry) {
        for child in stmt_match.body.iter() {
            DocumentSymbolFeature::visit_stmt(session, child, results, file_info);
        }
        for handler in stmt_match.handlers.iter() {
            if let Some(handler) = handler.as_except_handler() {
                if let Some(name) = &handler.name {
                    results.push(DocumentSymbol{
                        name: name.id.to_string(),
                        detail: None,
                        kind: SymbolKind::VARIABLE,
                        tags: None,
                        #[allow(deprecated)]
                        deprecated: None,
                        range: session.file_mgr()[file_info].text_range_to_range(name.range(), session.sync_odoo.encoding),
                        selection_range: session.file_mgr()[file_info].text_range_to_range(name.range(), session.sync_odoo.encoding),
                        children: None
                    });
                }
                for child in handler.body.iter() {
                    DocumentSymbolFeature::visit_stmt(session, child, results, file_info);
                }
            }
        }
        for child in stmt_match.orelse.iter() {
            DocumentSymbolFeature::visit_stmt(session, child, results, file_info);
        }
        for child in stmt_match.finalbody.iter() {
            DocumentSymbolFeature::visit_stmt(session, child, results, file_info);
        }
    }

    fn visit_import(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, stmt_import: &StmtImport) {
        for name in stmt_import.names.iter() {
            results.push(DocumentSymbol{
                name: name.name.to_string(),
                detail: None,
                kind: SymbolKind::VARIABLE,
                tags: None,
                #[allow(deprecated)]
                deprecated: None,
                range: session.file_mgr()[file_info].text_range_to_range(name.range, session.sync_odoo.encoding),
                selection_range: session.file_mgr()[file_info].text_range_to_range(name.range, session.sync_odoo.encoding),
                children: None
            });
        }
    }

    fn visit_import_from(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, stmt_import_from: &StmtImportFrom) {
        for name in stmt_import_from.names.iter() {
            results.push(DocumentSymbol{
                name: name.name.to_string(),
                detail: None,
                kind: SymbolKind::VARIABLE,
                tags: None,
                #[allow(deprecated)]
                deprecated: None,
                range: session.file_mgr()[file_info].text_range_to_range(name.range, session.sync_odoo.encoding),
                selection_range: session.file_mgr()[file_info].text_range_to_range(name.range, session.sync_odoo.encoding),
                children: None
            });
        }
    }

    fn visit_global(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, stmt_global: &StmtGlobal) {
        for name in stmt_global.names.iter() {
            results.push(DocumentSymbol{
                name: name.id.to_string(),
                detail: None,
                kind: SymbolKind::VARIABLE,
                tags: None,
                #[allow(deprecated)]
                deprecated: None,
                range: session.file_mgr()[file_info].text_range_to_range(name.range, session.sync_odoo.encoding),
                selection_range: session.file_mgr()[file_info].text_range_to_range(name.range, session.sync_odoo.encoding),
                children: None
            });
        }
    }

    fn visit_nonlocal(session: &SessionInfo, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey, stmt_nonlocal: &StmtNonlocal) {
        for name in stmt_nonlocal.names.iter() {
            results.push(DocumentSymbol{
                name: name.id.to_string(),
                detail: None,
                kind: SymbolKind::VARIABLE,
                tags: None,
                #[allow(deprecated)]
                deprecated: None,
                range: session.file_mgr()[file_info].text_range_to_range(name.range, session.sync_odoo.encoding),
                selection_range: session.file_mgr()[file_info].text_range_to_range(name.range, session.sync_odoo.encoding),
                children: None
            });
        }
    }

///////////////////////////////////////////////
// XML
///////////////////////////////////////////////

    fn visit_xml_document(session: &SessionInfo, document: roxmltree::Document, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey) {
        let mut children = vec![];
        for node in document.root_element().children() {
            if node.is_element() {
                DocumentSymbolFeature::visit_xml_node(session, &node, &mut children, file_info);
            }
        }
        let range = Range {
            start: session.file_mgr()[file_info].offset_to_position(document.root_element().range().start as u32, session.sync_odoo.encoding),
            end: session.file_mgr()[file_info].offset_to_position(document.root_element().range().end as u32, session.sync_odoo.encoding),
        };
        results.push(DocumentSymbol {
            name: document.root_element().tag_name().name().to_string(),
            detail: None,
            kind: SymbolKind::STRUCT,
            tags: None,
            #[allow(deprecated)]
            deprecated: None,
            range,
            selection_range: DocumentSymbolFeature::xml_name_range(session, &document.root_element(), file_info),
            children: Some(children),
        });
    }

    /// What names an element in the outline: the value of the attribute its name is taken from
    /// (`id`, `name` or `model`), else the name of its tag.
    fn xml_name_range(session: &SessionInfo, node: &roxmltree::Node, file_info: FileInfoKey) -> Range {
        let attribute = match node.tag_name().name() {
            "record" | "menuitem" | "template" | "act_window" => Some("id"),
            "value" | "function" | "report" | "field" => Some("name"),
            "delete" => Some("model"),
            _ => None,
        };
        let named = attribute.and_then(|name| node.attribute_node(name)).map(|a| a.range_value()).filter(|r| !r.is_empty());
        // `<tag`: the name starts after the bracket (a prefix included)
        let tag = || {
            let start = node.range().start + 1;
            let prefix = node.tag_name().namespace().and_then(|ns| node.lookup_prefix(ns)).filter(|p| !p.is_empty()).map_or(0, |p| p.len() + 1);
            start..start + prefix + node.tag_name().name().len()
        };
        let range = named.unwrap_or_else(tag);
        Range {
            start: session.file_mgr()[file_info].offset_to_position(range.start as u32, session.sync_odoo.encoding),
            end: session.file_mgr()[file_info].offset_to_position(range.end as u32, session.sync_odoo.encoding),
        }
    }

    fn visit_xml_node(session: &SessionInfo, node: &roxmltree::Node, results: &mut Vec<DocumentSymbol>, file_info: FileInfoKey) {
        let range = Range {
            start: session.file_mgr()[file_info].offset_to_position(node.range().start as u32, session.sync_odoo.encoding),
            end: session.file_mgr()[file_info].offset_to_position(node.range().end as u32, session.sync_odoo.encoding),
        };
        let mut children = vec![];
        for child in node.children() {
            if child.is_element() {
                DocumentSymbolFeature::visit_xml_node(session, &child, &mut children, file_info);
            }
        }
        let kind = match node.tag_name().name() {
            "record" => SymbolKind::CLASS,
            "menuitem" => SymbolKind::CLASS,
            "value" => SymbolKind::TYPE_PARAMETER,
            "function" => SymbolKind::FUNCTION,
            "report" => SymbolKind::PACKAGE,
            "field" => SymbolKind::FIELD,
            "template" => SymbolKind::INTERFACE,
            "delete" => SymbolKind::CONSTRUCTOR,
            "act_window" => SymbolKind::METHOD,
            _ => SymbolKind::VARIABLE
        };
        let name = match node.tag_name().name() {
            "record" => S!("[record] ") + node.attribute("id").map_or_else(|| "".to_string(), |id| id.to_string()).as_str(),
            "menuitem" => S!("[menuitem] ") + node.attribute("id").map_or_else(|| "??".to_string(), |id| id.to_string()).as_str(),
            "value" => S!("[value] ") + node.attribute("name").map_or_else(|| "".to_string(), |id| id.to_string()).as_str(),
            "function" => S!("[function] ") + node.attribute("name").map_or_else(|| "??".to_string(), |id| id.to_string()).as_str(),
            "report" => S!("[report] ") + node.attribute("name").map_or_else(|| "??".to_string(), |id| id.to_string()).as_str(),
            "field" => S!("[field] ") + node.attribute("name").map_or_else(|| "??".to_string(), |id| id.to_string()).as_str(),
            "template" => S!("[template] ") + node.attribute("id").map_or_else(|| "".to_string(), |id| id.to_string()).as_str(),
            "delete" => S!("[delete] ") + node.attribute("model").map_or_else(|| "??".to_string(), |id| id.to_string()).as_str(),
            "act_window" => S!("[act_window] ") + node.attribute("id").map_or_else(|| "??".to_string(), |id| id.to_string()).as_str(),
            _ => node.tag_name().name().to_string(),
        };
        results.push(DocumentSymbol {
            name,
            detail: None,
            kind,
            tags: None,
            #[allow(deprecated)]
            deprecated: None,
            range,
            selection_range: DocumentSymbolFeature::xml_name_range(session, node, file_info),
            children: Some(children),
        });
    }

}

/// The names an expression or a pattern binds in the enclosing scope: targets of `:=` (also inside
/// comprehensions, PEP 572), captures of `case` patterns. Nested statements and lambdas, which have
/// their own scope, are not entered.
#[derive(Default)]
struct BoundNames {
    names: Vec<(String, TextRange)>,
}

impl BoundNames {
    fn push(&mut self, name: &Identifier) {
        self.names.push((name.id.to_string(), name.range()));
    }
}

impl<'a> Visitor<'a> for BoundNames {
    fn visit_stmt(&mut self, _stmt: &'a Stmt) {}

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Lambda(_) => {},
            Expr::Named(named) => {
                if let Expr::Name(ExprName { id, range, .. }) = &*named.target {
                    self.names.push((id.to_string(), *range));
                }
                self.visit_expr(&named.value);
            },
            _ => visitor::walk_expr(self, expr),
        }
    }

    fn visit_pattern(&mut self, pattern: &'a Pattern) {
        visitor::walk_pattern(self, pattern);
        match pattern {
            Pattern::MatchAs(p) => if let Some(name) = &p.name { self.push(name) },
            Pattern::MatchStar(p) => if let Some(name) = &p.name { self.push(name) },
            Pattern::MatchMapping(p) => if let Some(rest) = &p.rest { self.push(rest) },
            _ => {},
        }
    }
}
