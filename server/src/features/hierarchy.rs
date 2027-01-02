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

use std::collections::{HashMap, HashSet};

use lsp_types::{
    CallHierarchyIncomingCall, CallHierarchyIncomingCallsParams, CallHierarchyItem, CallHierarchyOutgoingCall,
    CallHierarchyOutgoingCallsParams, CallHierarchyPrepareParams, GotoDefinitionResponse, Location, Range,
    SymbolKind, TextDocumentPositionParams, TypeHierarchyItem, TypeHierarchyPrepareParams,
    TypeHierarchySubtypesParams, TypeHierarchySupertypesParams,
};
use lsp_types::request::{GotoImplementationParams, GotoImplementationResponse};
use ruff_python_ast::token::TokenKind;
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
use crate::utils::word_indices;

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
    pub(crate) fn location(session: &mut SessionInfo, symbol: SymbolKey) -> Option<(lsp_types::Uri, Range, Range)> {
        let file = session.st().get_file(symbol)?;
        let path = session.st().file_path(file).to_string();
        let range = match symbol {
            SymbolKey::Class(class) => session.st()[class].range,
            SymbolKey::Function(function) => session.st()[function].range,
            other => session.st().range(other),
        };
        let name = session.st().name(symbol).to_string();
        let text = Self::text_of(session, &path)?;
        let name_start = text.get(range.start().to_usize()..range.end().to_usize())
            .and_then(|declaration| {
                let of_definition = match symbol {
                    SymbolKey::Class(_) | SymbolKey::Function(_) => Self::name_of_definition(declaration).filter(|&start| declaration[start..].starts_with(name.as_str())),
                    _ => None,
                };
                of_definition.or_else(|| word_indices(declaration, &name).next())
                    .map(|start| range.start().to_usize() + start)
            })
            .unwrap_or(range.start().to_usize());
        let name_range = TextRange::at(TextSize::new(name_start as u32), TextSize::new(name.len() as u32));
        let full = FileMgr::text_range_to_range(session, &path, range);
        let selection = FileMgr::text_range_to_range(session, &path, name_range);
        Some((FileMgr::pathname2uri(&path), full, selection))
    }

    /// The text of the file at `path`: of its document, or of the disk.
    pub(crate) fn text_of(session: &SessionInfo, path: &str) -> Option<String> {
        session.file_mgr().get_file_info(path)
            .and_then(|info| session.file_mgr()[info].text_document().map(|td| td.contents().to_string()))
            .or_else(|| crate::utils::read_source(path).ok())
    }

    /// The index of the name in a `def` or a `class`, after its decorators.
    fn name_of_definition(declaration: &str) -> Option<usize> {
        if declaration.starts_with('@') {
            // no expression has a `def` nor a `class`: the first one is the statement
            let parsed = ruff_python_parser::parse_unchecked_source(declaration, ruff_python_ast::PySourceType::Python);
            let mut tokens = parsed.tokens().iter().skip_while(|token| !matches!(token.kind(), TokenKind::Def | TokenKind::Class));
            tokens.next()?;
            return tokens.next().map(|token| token.start().to_usize());
        }
        let after = |text: &str, keyword: &str| {
            let rest = text.strip_prefix(keyword)?;
            let name = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '\\');
            (name.len() < rest.len()).then(|| text.len() - name.len())
        };
        let start = after(declaration, "async").unwrap_or(0);
        ["def", "class"].into_iter().find_map(|keyword| after(&declaration[start..], keyword)).map(|index| start + index)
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
        Self::subclasses(session.st(), class, |_| true)
    }

    /// The classes that have `class` as a base, also through others, of those that `keep` accepts: through a class it
    /// refuses, none is reached.
    fn subclasses(st: &SymbolTable, class: ClassKey, keep: impl Fn(ClassKey) -> bool) -> Vec<ClassKey> {
        // all classes are read once, not once per subclass: `models.Model` has thousands
        let mut by_base: HashMap<ClassKey, Vec<ClassKey>> = HashMap::new();
        for candidate in st.iter_all_classes() {
            for base in st[candidate].bases.iter().filter_map(|base| base.upgrade(st)) {
                by_base.entry(base).or_default().push(candidate);
            }
        }
        let mut seen = HashSet::from([class]);
        let mut found = vec![];
        let mut queue = vec![class];
        while let Some(current) = queue.pop() {
            for &candidate in by_base.get(&current).into_iter().flatten() {
                if keep(candidate) && seen.insert(candidate) {
                    found.push(candidate);
                    queue.push(candidate);
                }
            }
        }
        found
    }

    /// The signatures (`@overload`) of `function` and what implements them. Empty when it is not overloaded.
    pub(crate) fn overloads(session: &SessionInfo, function: SymbolKey) -> Vec<SymbolKey> {
        let st = session.st();
        if function.typ() != SymType::FUNCTION {
            return vec![];
        }
        let Some(parent) = st.parent(function) else { return vec![] };
        let name = st.name(function);
        let sections = st.try_as_symbol_mgr(parent).and_then(|scope| scope.symbols().get(name.as_str()));
        let functions: Vec<FunctionKey> = sections.into_iter().flat_map(|sections| sections.values().flatten())
            .filter_map(|&declaration| match declaration {
                SymbolKey::Function(function) => Some(function),
                _ => None,
            })
            .collect();
        if !functions.iter().any(|&function| st[function].is_overloaded) {
            return vec![];
        }
        functions.into_iter().map(SymbolKey::from).collect()
    }

    /// The Python subclasses of `class` that have the member `name` from it.
    pub(crate) fn inheriting_member(session: &SessionInfo, class: ClassKey, name: &str) -> Vec<ClassKey> {
        let st = session.st();
        let redefines = |class: ClassKey| st.try_as_symbol_mgr(class.into()).is_some_and(|scope| scope.symbols().contains_key(name));
        Self::subclasses(st, class, |candidate| !redefines(candidate))
    }

    /// The declarations of the member `symbol` of a class that are the same member: those of its name in the classes of
    /// the model and of the models and Python classes that inherit one another. Not those of `_inherits`, which are
    /// other fields. All the declarations of a class count: the accessors of a property, the signatures of an overloaded
    /// method, the branches of an `if`. With `symbol` itself, also when it is no member, and what else binds the name of
    /// a file.
    pub(crate) fn same_member(session: &SessionInfo, symbol: SymbolKey) -> Vec<SymbolKey> {
        let st = session.st();
        let mut found = vec![symbol];
        if !matches!(symbol.typ(), SymType::FUNCTION | SymType::VARIABLE) {
            return found;
        }
        let Some(parent) = st.parent(symbol) else { return found };
        let name = st.name(symbol).to_string();
        // not the narrowings of a name, nor an import (the name of what it imports)
        let declarations = |scope: SymbolKey| -> Vec<SymbolKey> {
            let sections = st.try_as_symbol_mgr(scope).and_then(|scope| scope.symbols().get(name.as_str()));
            sections.into_iter().flat_map(|sections| sections.values().flatten().copied()).filter(|&declaration| match declaration {
                SymbolKey::Variable(variable) => {
                    let variable = &st[variable];
                    !variable.is_import_variable && !variable.is_type_param && !variable.noop_narrowing && !variable.narrowing_reset && variable.narrowing_check_range.is_none()
                },
                _ => true,
            }).collect()
        };
        let SymbolKey::Class(class) = parent else {
            // the other bindings of a name of a file
            if parent.typ() != SymType::FUNCTION {
                let others = declarations(parent);
                if others.contains(&symbol) {
                    found.extend(others.into_iter().filter(|&other| other != symbol));
                }
            }
            return found;
        };
        let declared = |class: ClassKey| declarations(class.into());
        if !declared(class).contains(&symbol) {
            return found;
        }
        // what each class inherits, and what inherits it
        let mut above: HashMap<ClassKey, Vec<ClassKey>> = HashMap::new();
        let mut below: HashMap<ClassKey, Vec<ClassKey>> = HashMap::new();
        let mut of_model: HashMap<&str, Vec<ClassKey>> = HashMap::new();
        let all: Vec<ClassKey> = st.iter_all_classes().collect();
        for &candidate in all.iter() {
            if let Some(model) = st[candidate]._model.as_ref() {
                of_model.entry(model.name.as_str()).or_default().push(candidate);
            }
        }
        for &candidate in all.iter() {
            let mut parents: Vec<ClassKey> = st[candidate].bases.iter().filter_map(|base| base.upgrade(st)).collect();
            if let Some(model) = st[candidate]._model.as_ref() {
                for parent in model.inherit.iter().chain(std::iter::once(&model.name)) {
                    parents.extend(of_model.get(parent.as_str()).into_iter().flatten().filter(|&&parent| parent != candidate));
                }
            }
            for &parent in parents.iter() {
                below.entry(parent).or_default().push(candidate);
            }
            above.insert(candidate, parents);
        }
        let reached = |from: ClassKey, along: &HashMap<ClassKey, Vec<ClassKey>>| {
            let mut seen = std::collections::HashSet::from([from]);
            let mut queue = vec![from];
            while let Some(current) = queue.pop() {
                for &next in along.get(&current).into_iter().flatten() {
                    if seen.insert(next) {
                        queue.push(next);
                    }
                }
            }
            seen
        };
        let mut classes = std::collections::HashSet::from([class]);
        let mut queue = vec![class];
        while let Some(current) = queue.pop() {
            for other in reached(current, &above).into_iter().chain(reached(current, &below)) {
                if !classes.contains(&other) && !declared(other).is_empty() {
                    classes.insert(other);
                    queue.push(other);
                }
            }
        }
        for class in classes {
            for member in declared(class) {
                if !found.contains(&member) {
                    found.push(member);
                }
            }
        }
        found
    }

    pub fn implementation(session: &mut SessionInfo, params: GotoImplementationParams) -> Option<GotoImplementationResponse> {
        let path = crate::core::file_mgr::FileMgr::uri2pathname(params.text_document_position_params.text_document.uri.as_str());
        if let Some(found) = crate::features::js_nav::implementation(session, &path, params.text_document_position_params.position) {
            return found;
        }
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
        // on a model name, each class of the model brings the others: back to the order of the model
        if let Some(SymbolKey::Class(first)) = implementations.first().copied() {
            let order = Self::model_classes(session, first);
            implementations.sort_by_key(|symbol| match symbol {
                SymbolKey::Class(class) => order.iter().position(|c| c == class).unwrap_or(usize::MAX),
                _ => usize::MAX,
            });
        }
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
            if session.file_mgr()[reference_file.info].file_info_ast.ast.as_py_ast().is_none() {
                continue; // a button of a view, a CSV or a JS file: in no function of Python
            }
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
