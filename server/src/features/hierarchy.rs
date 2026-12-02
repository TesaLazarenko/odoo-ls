//! Implementations, type hierarchy and call hierarchy.
//!
//! - `textDocument/implementation`: on a method or a field of a model, all its definitions in the
//!   classes of the model (the overrides of `_inherit`) and in the Python subclasses; on a class,
//!   the classes that extend it.
//! - `typeHierarchy`: the supertypes of a class are its Python bases and the classes of the models
//!   it inherits (`_inherit`, `_inherits`, other than its own); its subtypes, the classes that
//!   have it as a base or inherit its model.
//! - `callHierarchy`: the callers of a function (its references, by enclosing function) and the
//!   functions it calls.
//!
//! The items carry no state: a later request finds their symbol again at their name.

use std::collections::HashMap;

use lsp_types::{
    CallHierarchyIncomingCall, CallHierarchyIncomingCallsParams, CallHierarchyItem, CallHierarchyOutgoingCall,
    CallHierarchyOutgoingCallsParams, CallHierarchyPrepareParams, GotoDefinitionResponse, Location, Range,
    SymbolKind, TextDocumentPositionParams, TypeHierarchyItem, TypeHierarchyPrepareParams,
    TypeHierarchySubtypesParams, TypeHierarchySupertypesParams,
};
use lsp_types::request::{GotoImplementationParams, GotoImplementationResponse};
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{Expr, ExprCall, Stmt};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::constants::{COMPREHENSION_NAME, SymType};
use crate::core::evaluation::Evaluation;
use crate::core::file_mgr::FileMgr;
use crate::core::symbols::symbol_keys::{ClassKey, FunctionKey, ModelSymbolKey, SymbolKey};
use crate::core::symbols::SymbolTable;
use crate::features::goto_utils::GotoSourceType;
use crate::features::lsp_requests::opened_file;
use crate::features::references::ReferenceFeature;
use crate::threads::SessionInfo;

pub struct HierarchyFeature;

impl HierarchyFeature {
    /// The symbols at a position (the definitions it resolves to).
    fn symbols_at(session: &mut SessionInfo, position: &TextDocumentPositionParams) -> Vec<SymbolKey> {
        let Some(file) = opened_file(session, &position.text_document.uri) else { return vec![] };
        let Some(file_symbol) = file.symbol else { return vec![] };
        ReferenceFeature::definition_sources(session, file_symbol, file.info, position.position.line, position.position.character)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|definition| match definition.source {
                GotoSourceType::SymbolKey(symbol) => Some(symbol),
                _ => None,
            })
            .collect()
    }

    /// Where `symbol` is declared: its whole range and that of its name.
    fn location(session: &mut SessionInfo, symbol: SymbolKey) -> Option<(lsp_types::Uri, Range, Range)> {
        let file = session.st().get_file(symbol)?;
        let path = session.st().path(file).to_string();
        let range = match symbol {
            SymbolKey::Class(class) => session.st()[class].range,
            SymbolKey::Function(function) => session.st()[function].range,
            other => session.st().range(other),
        };
        let name = session.st().name(symbol).to_string();
        let text = session.file_mgr().get_file_info(&path)
            .and_then(|info| session.file_mgr()[info].text_document().map(|td| td.contents().to_string()))
            .or_else(|| std::fs::read_to_string(&path).ok())?;
        let name_start = text.get(range.start().to_usize()..range.end().to_usize())
            .and_then(|declaration| {
                // `def name`, `class Name`: after the keyword (decorators come first)
                let after_keyword = ["def ", "class "].iter().filter_map(|k| declaration.find(k).map(|i| i + k.len())).min().unwrap_or(0);
                declaration[after_keyword..].find(name.as_str()).map(|i| range.start().to_usize() + after_keyword + i)
            })
            .unwrap_or(range.start().to_usize());
        let name_range = TextRange::at(TextSize::new(name_start as u32), TextSize::new(name.len() as u32));
        let full = FileMgr::text_range_to_range(session, &path, range);
        let selection = FileMgr::text_range_to_range(session, &path, name_range);
        Some((FileMgr::pathname2uri(&path), full, selection))
    }

    /// The class `symbol` is declared in, or the class itself.
    fn class_of(session: &SessionInfo, symbol: SymbolKey) -> Option<ClassKey> {
        match symbol {
            SymbolKey::Class(class) => Some(class),
            other => match session.st().get_in_parents(other, &[SymType::CLASS], true)? {
                SymbolKey::Class(class) => Some(class),
                _ => None,
            },
        }
    }

    /// The classes of the model of `class`, all modules.
    fn model_classes(session: &SessionInfo, class: ClassKey) -> Vec<ClassKey> {
        let Some(model) = session.st()[class]._model.as_ref().and_then(|m| session.model_mgr().get_model(&m.name)) else { return vec![] };
        model.get_model_symbols(session.st(), None).filter_map(|symbol| match symbol {
            ModelSymbolKey::Class(class) => Some(class),
            _ => None,
        }).collect()
    }

    /// The classes that have `class` as a base, also through others.
    fn python_subclasses(session: &SessionInfo, class: ClassKey) -> Vec<ClassKey> {
        let mut found = vec![];
        let mut queue = vec![class];
        while let Some(current) = queue.pop() {
            for candidate in session.st().iter_all_classes() {
                if found.contains(&candidate) || candidate == class {
                    continue;
                }
                if session.st()[candidate].bases.iter().any(|base| base.upgrade(session.st()) == Some(current)) {
                    found.push(candidate);
                    queue.push(candidate);
                }
            }
        }
        found
    }

    pub fn implementation(session: &mut SessionInfo, params: GotoImplementationParams) -> Option<GotoImplementationResponse> {
        let symbols = Self::symbols_at(session, &params.text_document_position_params);
        let mut implementations: Vec<SymbolKey> = vec![];
        for symbol in symbols {
            let Some(class) = Self::class_of(session, symbol) else { continue };
            let mut classes = Self::model_classes(session, class);
            classes.extend(Self::python_subclasses(session, class));
            if !classes.contains(&class) {
                classes.push(class);
            }
            match symbol {
                // a class: those that extend it (its model, its subclasses)
                SymbolKey::Class(_) => implementations.extend(classes.into_iter().filter(|&c| c != class).map(SymbolKey::from)),
                // a member: its definitions in these classes
                _ => {
                    let name = session.st().name(symbol).to_string();
                    for class in classes {
                        implementations.extend(session.st().get_sub_symbol(class.into(), &name, u32::MAX).symbols);
                    }
                },
            }
        }
        let mut seen = std::collections::HashSet::new();
        implementations.retain(|symbol| seen.insert(*symbol));
        let locations: Vec<Location> = implementations.into_iter()
            .filter_map(|symbol| Self::location(session, symbol).map(|(uri, _, selection)| Location { uri, range: selection }))
            .collect();
        Some(GotoDefinitionResponse::Array(locations))
    }

    fn type_item(session: &mut SessionInfo, class: ClassKey) -> Option<TypeHierarchyItem> {
        let (uri, range, selection_range) = Self::location(session, class.into())?;
        let detail = session.st()[class]._model.as_ref().map(|m| m.name.to_string());
        Some(TypeHierarchyItem { name: session.st()[class].name.to_string(), kind: SymbolKind::CLASS, tags: None, detail, uri, range, selection_range, data: None })
    }

    /// The class of an item, found again at its name.
    fn class_of_item(session: &mut SessionInfo, uri: &lsp_types::Uri, selection_range: Range) -> Option<ClassKey> {
        let position = TextDocumentPositionParams { text_document: lsp_types::TextDocumentIdentifier { uri: uri.clone() }, position: selection_range.start };
        Self::symbols_at(session, &position).into_iter().find_map(|symbol| match symbol {
            SymbolKey::Class(class) => Some(class),
            _ => None,
        })
    }

    pub fn prepare_type_hierarchy(session: &mut SessionInfo, params: TypeHierarchyPrepareParams) -> Option<Vec<TypeHierarchyItem>> {
        let classes: Vec<ClassKey> = Self::symbols_at(session, &params.text_document_position_params).into_iter()
            .filter_map(|symbol| match symbol { SymbolKey::Class(class) => Some(class), _ => None })
            .collect();
        let items: Vec<TypeHierarchyItem> = classes.into_iter().filter_map(|class| Self::type_item(session, class)).collect();
        (!items.is_empty()).then_some(items)
    }

    pub fn supertypes(session: &mut SessionInfo, params: TypeHierarchySupertypesParams) -> Option<Vec<TypeHierarchyItem>> {
        let class = Self::class_of_item(session, &params.item.uri, params.item.selection_range)?;
        let mut supertypes: Vec<ClassKey> = session.st()[class].bases.iter().filter_map(|base| base.upgrade(session.st())).collect();
        if let Some(model) = session.st()[class]._model.clone() {
            let parents = model.inherit.iter().chain(model.inherits.iter().map(|(parent, _)| parent)).filter(|parent| **parent != model.name);
            for parent in parents {
                if let Some(parent_model) = session.model_mgr().get_model(parent) {
                    supertypes.extend(parent_model.get_main_symbols(session, None).filter_map(|symbol| match symbol {
                        ModelSymbolKey::Class(class) => Some(class),
                        _ => None,
                    }));
                }
            }
        }
        supertypes.sort();
        supertypes.dedup();
        Some(supertypes.into_iter().filter_map(|class| Self::type_item(session, class)).collect())
    }

    pub fn subtypes(session: &mut SessionInfo, params: TypeHierarchySubtypesParams) -> Option<Vec<TypeHierarchyItem>> {
        let class = Self::class_of_item(session, &params.item.uri, params.item.selection_range)?;
        let mut subtypes: Vec<ClassKey> = session.st().iter_all_classes()
            .filter(|&candidate| session.st()[candidate].bases.iter().any(|base| base.upgrade(session.st()) == Some(class)))
            .collect();
        if let Some(model) = session.st()[class]._model.as_ref().map(|m| m.name.clone()) {
            let inheriting: Vec<ClassKey> = session.st().iter_all_classes()
                .filter(|&candidate| candidate != class && session.st()[candidate]._model.as_ref().is_some_and(|m| {
                    m.inherit.contains(&model) || m.inherits.iter().any(|(parent, _)| *parent == model)
                }))
                .collect();
            subtypes.extend(inheriting);
        }
        subtypes.sort();
        subtypes.dedup();
        Some(subtypes.into_iter().filter_map(|class| Self::type_item(session, class)).collect())
    }

    fn call_item(session: &mut SessionInfo, function: FunctionKey) -> Option<CallHierarchyItem> {
        let (uri, range, selection_range) = Self::location(session, function.into())?;
        let detail = Self::class_of(session, function.into()).map(|class| session.st()[class].name.to_string());
        let kind = if detail.is_some() { SymbolKind::METHOD } else { SymbolKind::FUNCTION };
        Some(CallHierarchyItem { name: session.st()[function].name.to_string(), kind, tags: None, detail, uri, range, selection_range, data: None })
    }

    fn function_of_item(session: &mut SessionInfo, uri: &lsp_types::Uri, selection_range: Range) -> Option<FunctionKey> {
        let position = TextDocumentPositionParams { text_document: lsp_types::TextDocumentIdentifier { uri: uri.clone() }, position: selection_range.start };
        Self::symbols_at(session, &position).into_iter().find_map(|symbol| match symbol {
            SymbolKey::Function(function) => Some(function),
            _ => None,
        })
    }

    pub fn prepare_call_hierarchy(session: &mut SessionInfo, params: CallHierarchyPrepareParams) -> Option<Vec<CallHierarchyItem>> {
        let functions: Vec<FunctionKey> = Self::symbols_at(session, &params.text_document_position_params).into_iter()
            .filter_map(|symbol| match symbol { SymbolKey::Function(function) => Some(function), _ => None })
            .collect();
        let items: Vec<CallHierarchyItem> = functions.into_iter().filter_map(|function| Self::call_item(session, function)).collect();
        (!items.is_empty()).then_some(items)
    }

    /// The references of the function, by the function they are in.
    pub fn incoming_calls(session: &mut SessionInfo, params: CallHierarchyIncomingCallsParams) -> Option<Vec<CallHierarchyIncomingCall>> {
        let function = Self::function_of_item(session, &params.item.uri, params.item.selection_range)?;
        let (uri, _, selection) = Self::location(session, function.into())?;
        let file = opened_file(session, &uri)?;
        let references = ReferenceFeature::get_references(session, file.symbol?, file.info, selection.start.line, selection.start.character)?;
        let mut by_caller: HashMap<FunctionKey, Vec<Range>> = HashMap::new();
        for reference in references {
            if reference.range == selection && reference.uri == uri {
                continue; // the declaration
            }
            let Some(reference_file) = opened_file(session, &reference.uri) else { continue };
            let Some(file_symbol) = reference_file.symbol else { continue };
            let offset = session.file_mgr()[reference_file.info].position_to_offset(reference.range.start.line, reference.range.start.character, session.sync_odoo.encoding);
            let mut scope = session.st().get_scope_symbol(file_symbol, offset as u32, false);
            // a comprehension is run by the function it is in
            while let SymbolKey::Function(function) = scope && session.st()[function].name == COMPREHENSION_NAME
                && let Some(parent) = session.st().parent(scope) {
                    scope = parent;
                }
            let caller = match scope {
                SymbolKey::Function(caller) => caller,
                other => match session.st().get_in_parents(other, &[SymType::FUNCTION], true) {
                    Some(SymbolKey::Function(caller)) => caller,
                    _ => continue,
                },
            };
            by_caller.entry(caller).or_default().push(reference.range);
        }
        Some(by_caller.into_iter().filter_map(|(caller, from_ranges)| {
            Self::call_item(session, caller).map(|from| CallHierarchyIncomingCall { from, from_ranges })
        }).collect())
    }

    /// The functions the body calls.
    pub fn outgoing_calls(session: &mut SessionInfo, params: CallHierarchyOutgoingCallsParams) -> Option<Vec<CallHierarchyOutgoingCall>> {
        let function = Self::function_of_item(session, &params.item.uri, params.item.selection_range)?;
        let file = opened_file(session, &params.item.uri)?;
        let ast = session.file_mgr()[file.info].file_info_ast.ast.as_py_ast().cloned()?;
        let function_range = session.st()[function].range;
        struct Calls(Vec<ExprCall>, TextRange);
        impl<'a> Visitor<'a> for Calls {
            fn visit_expr(&mut self, expr: &'a Expr) {
                if let Expr::Call(call) = expr && self.1.contains_range(call.range()) {
                    self.0.push(call.clone());
                }
                visitor::walk_expr(self, expr);
            }
            fn visit_stmt(&mut self, stmt: &'a Stmt) {
                if stmt.range().intersect(self.1).is_some() {
                    visitor::walk_stmt(self, stmt);
                }
            }
        }
        let mut calls = Calls(vec![], function_range);
        for stmt in ast.get_stmts() {
            calls.visit_stmt(stmt);
        }
        let mut by_callee: HashMap<FunctionKey, Vec<Range>> = HashMap::new();
        let file_symbol = file.symbol?;
        for call in calls.0 {
            let scope = session.st().get_scope_symbol(file_symbol, call.start().to_u32(), false);
            let (evals, _) = Evaluation::eval_from_ast(session, &call.func, scope, &call.func.end(), false, &mut vec![]);
            let range = session.file_mgr()[file.info].text_range_to_range(call.func.range(), session.sync_odoo.encoding);
            for eval in evals {
                let ptr = eval.symbol.get_symbol(session, None, &mut vec![], None);
                for target in SymbolTable::follow_ref(&ptr, session, None, true, false, None, None) {
                    if let Some(SymbolKey::Function(callee)) = target.upgrade_weak(session.st()) {
                        let ranges = by_callee.entry(callee).or_default();
                        if !ranges.contains(&range) {
                            ranges.push(range);
                        }
                    }
                }
            }
        }
        Some(by_callee.into_iter().filter_map(|(callee, from_ranges)| {
            Self::call_item(session, callee).map(|to| CallHierarchyOutgoingCall { to, from_ranges })
        }).collect())
    }
}
