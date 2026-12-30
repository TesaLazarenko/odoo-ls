use std::cell::OnceCell;
use crate::core::symbols::storage::function_symbol::ArgumentType;
use ruff_python_ast::visitor::{walk_expr, Visitor};
use ruff_python_ast::{Alias, AnyRootNodeRef, ExceptHandler, Expr, ExprAttribute, ExprStringLiteral, Identifier, Pattern, Stmt, StmtAnnAssign, StmtAssert, StmtAssign, StmtAugAssign, StmtClassDef, StmtMatch, StmtRaise, StmtTry, StmtTypeAlias, StmtWith};
use ruff_text_size::{Ranged, TextRange, TextSize};
use lsp_types::DiagnosticTag;
use tracing::{trace, warn};
use std::path::Path;
use crate::core::build_scheduler::BuildScheduler;
use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag, get_severity};
use crate::core::entry_point::EntryPointKey;
use crate::core::evaluation_context::{ContextKey, ContextValue};
use crate::core::file_mgr::FileInfoKey;
use crate::core::model::ModelReader;
use crate::core::symbols::symbol_table_impl::MemberCache;
use crate::core::symbols::storage::SymbolTable;
use crate::core::symbols::storage::xml::xml_field_symbol::XmlFieldName;
use crate::core::odoo::{SyncOdoo, Unloaded};
use crate::core::symbols::symbol_keys::{ClassKey, ModelSymbolKey, ModuleKey, PythonBuildableSymbolKey, SourceFileKey, SymbolKey};
use crate::{constants::*, oyarn};
use crate::core::symbols::{ModuleSymbol};
use crate::features::node_index_ast::IndexedModule;
use crate::features::source_errors::{SourceError, source_errors};
use crate::features::python_scopes::PythonScopes;
use crate::features::unused_names::{ImportsOf, unused_names_of};
use crate::threads::SessionInfo;
use crate::utils::{HashSet, PathSanitizer as _};
use crate::S;

use super::evaluation::{Evaluation, EvaluationSymbolPtr, EvaluationSymbolWeak, EvaluationValue};
use super::file_mgr::{FileInfo, FileMgr};
use super::import_resolver::manual_import;
use super::python_arch_eval::PythonArchEval;
use value_types::ValuesVariables;

mod definitions;
mod format_strings;
mod literal_variables;
mod order;
mod python_types;
mod record_values;
mod recordset_args;
mod selection_values;
mod sql_calls;
mod sql_text;
mod trusted;
mod value_types;
pub(crate) use literal_variables::literal_variable;
pub(crate) use order::{validate_order_arg, validate_sorted_key};
pub(crate) use record_values::{guarded_field, is_checked_other_model, validate_record_values_arg, CallSite};
pub(crate) use python_types::{check_attribute, check_compared_types, check_item, check_argument, check_callee, check_operation, check_optional, check_unary, check_use};
pub(crate) use recordset_args::{validate_recordset_arg, FieldNames};
pub(crate) use selection_values::{check_comparison, check_searched, declared_values, pair_keys};
pub(crate) use value_types::{check_compared_value, is_python_float, is_python_int};

#[derive(Debug)]
pub struct PythonValidator {
    entry_point: EntryPointKey,
    file: SourceFileKey,
    file_mode: bool,
    sym_stack: Vec<SymbolKey>,
    pub diagnostics: Vec<Diag>, //collect diagnostic from arch and arch_eval too from inner functions, but put everything at Validation level
    safe_imports: Vec<bool>,
    current_module: Option<ModuleKey>,
    file_info: Option<FileInfoKey>,
    /// In an override of a method of the ORM, the variables that hold the values it is given.
    values: Option<ValuesVariables>,
    /// The annotation of what the function returns, unless it is a generator.
    returns: Option<Expr>,
    place: format_strings::Place,
}

/// Whether a Python file is one of tests: in a folder `tests` or in a module `test_*`, or named `test_*.py`.
fn is_test_file(symbol_table: &SymbolTable, file: SourceFileKey, module: Option<ModuleKey>) -> bool {
    let paths = symbol_table.paths(file.into());
    let Some(path) = paths.first() else { return false };
    // the folders above the module say nothing
    let inside = match module {
        Some(module) if symbol_table[module].dir_name.starts_with("test_") => return true,
        Some(module) => path.strip_prefix(symbol_table[module].path.as_str()).unwrap_or(path),
        None => path.rmatch_indices('/').nth(1).map_or(path.as_str(), |(index, _)| &path[index..]),
    };
    let mut parts = inside.rsplit('/');
    parts.next().is_some_and(|name| name.starts_with("test_") && name.ends_with(".py")) || parts.any(|folder| folder == "tests")
}

/// Whether the file imports `_` from Odoo: `from odoo import _`, `from odoo.tools.translate import _`.
fn imports_translation(statements: &[Stmt]) -> bool {
    statements.iter().any(|statement| matches!(statement, Stmt::ImportFrom(import)
        if import.module.as_ref().is_some_and(|module| matches!(module.as_str(), "odoo" | "odoo.tools" | "odoo.tools.translate"))
            && import.names.iter().any(|alias| alias.name.as_str() == "_" && alias.asname.is_none())))
}

/// `self.assertRaises(...)`, `pytest.raises(...)`.
pub(crate) fn expects_exception(context: &Expr) -> bool {
    let Expr::Call(call) = context else { return false };
    let name = match call.func.as_ref() {
        Expr::Name(name) => name.id.as_str(),
        Expr::Attribute(attribute) => attribute.attr.as_str(),
        _ => return false,
    };
    matches!(name, "assertRaises" | "assertRaisesRegex" | "raises")
}

/// Whether the type of an `except` clause is or has one of `names`.
fn names_one_of(type_: &Expr, names: &[&str]) -> bool {
    match type_ {
        Expr::Name(name) => names.contains(&name.id.as_str()),
        Expr::Tuple(types) => types.iter().any(|type_| names_one_of(type_, names)),
        _ => false,
    }
}

/* PythonValidator operate on a single Symbol. Unlike other steps, it can be done on symbol containing code (file and functions only. Not class, variable, namespace).
It will validate this node and run a validator on all subsymbol and dependencies.
It will try to inference the return type of functions if it is not annotated; */
impl PythonValidator {
    pub fn new(symbol_table: &SymbolTable, entry_point: EntryPointKey, symbol: PythonBuildableSymbolKey) -> Self {
        let file = symbol_table.get_file(symbol.into()).unwrap();
        let current_module = symbol_table.find_module(symbol);
        Self {
            entry_point,
            file,
            file_mode: true,
            sym_stack: vec![symbol.into()],
            diagnostics: vec![],
            safe_imports: vec![false],
            current_module,
            file_info: None,
            values: None,
            returns: None,
            place: format_strings::Place {
                is_test: is_test_file(symbol_table, file, current_module),
                in_module: current_module.is_some(),
                is_loading: false,
            },
        }
    }

    /* Validate the symbol. The dependencies must be done before any validation. */
    pub fn validate(&mut self, session: &mut SessionInfo) {
        // symbols do not change during the validation (except through builds, that suspend the cache)
        let member_cache = MemberCache::start(session);
        ModelReader::read(session, self.file, |session| self.validate_impl(session));
        MemberCache::end(session, member_cache);
    }

    fn validate_impl(&mut self, session: &mut SessionInfo) {
        let symbol = self.sym_stack[0];
        if !session.st().ready_for_step(symbol.unwrap_buildable_key(), BuildSteps::VALIDATION) {
            return;
        }
        // a copy built for another entry is not validated: the FileInfo of its path belongs to the
        // file's own entry (the copy can be queued again by the invalidation of its dependents)
        if let Some(file) = symbol.as_source_file_key()
            && SyncOdoo::is_entry_copy(session, file)
        {
            session.st_mut().set_build_status(symbol.unwrap_buildable_key(), BuildSteps::VALIDATION, BuildStatus::DONE);
            return;
        }
        let (file_info_key, loaded) = FileMgr::get_or_recreate_file_info(session, self.file);
        if !loaded {
            session.st_mut().set_build_status(symbol.unwrap_buildable_key(), BuildSteps::VALIDATION, BuildStatus::INVALID);
            return;
        }
        self.file_info = Some(file_info_key);
        match symbol {
            SymbolKey::File(_) | SymbolKey::PythonPackage(_) | SymbolKey::Module(_) => {
                let source_file_key = symbol.as_source_file_key().unwrap();
                if DEBUG_STEPS && (!DEBUG_STEPS_ONLY_INTERNAL || !session.st().is_external(symbol)) {
                    trace!("VALIDATION - PYTHON FILE {}", session.st().paths(symbol).first().unwrap_or(&S!("No path found")));
                }
                session.st_mut().set_build_status(symbol.unwrap_buildable_key(), BuildSteps::VALIDATION, BuildStatus::IN_PROGRESS);
                if !session.file_mgr()[file_info_key].file_info_ast.ast.is_built() {
                    FileInfo::prepare_ast(session, file_info_key);
                }
                // a dependency changed, or the file was edited: what is shown is kept if the text cannot be parsed
                let shown_unused = FileInfo::shown_reports(session, file_info_key, &[DiagnosticCode::OLS02003, DiagnosticCode::OLS02004]);
                session.file_mgr_mut()[file_info_key].replace_diagnostics(DiagnosticSource::PY_VALIDATION, vec![]);
                if session.file_mgr()[file_info_key].file_info_ast.text_hash != session.st().get_processed_text_hash(source_file_key) {
                    session.st_mut().set_build_status(symbol.unwrap_buildable_key(), BuildSteps::VALIDATION, BuildStatus::INVALID);
                    return;
                }
                if let Some(py_ast) = session.file_mgr()[file_info_key].file_info_ast.ast.as_py_ast().cloned() {
                    let old_noqa = session.current_noqa.clone();
                    session.current_noqa = session.st().get_noqas(symbol);
                    self.place.is_loading = imports_translation(py_ast.get_stmts());
                    self.validate_body(session, py_ast.get_stmts());
                    let scopes = OnceCell::new();
                    self.report_unused_names(session, file_info_key, &py_ast, shown_unused, &scopes);
                    self.report_source_errors(session, file_info_key, &py_ast, &scopes);
                    session.current_noqa = old_noqa;
                }
                let symbol = self.sym_stack[0];
                if let SymbolKey::Module(m) = symbol {
                    ModuleSymbol::validate_manifest(m, session);
                }
                session.file_mgr_mut()[file_info_key].replace_diagnostics(DiagnosticSource::PY_VALIDATION, self.diagnostics.clone());
                let file_info = &mut session.file_mgr_mut()[file_info_key];
                file_info.validated_hash = Some(file_info.file_info_ast.text_hash);
            },
            SymbolKey::Function(f) => {
                if DEBUG_STEPS && (!DEBUG_STEPS_ONLY_INTERNAL || !session.st().is_external(symbol)) {
                    trace!("VALIDATION - PYTHON FUNCTION: {}", session.st().name(symbol));
                }
                self.file_mode = false;
                let Some(parent_file) = session.st().get_file(symbol) else {
                    panic!("Parent file not found on validating function")
                };
                // Reload an evicted AST first: an evicted file has text_hash 0.
                if !session.file_mgr()[file_info_key].file_info_ast.ast.is_built() {
                    FileInfo::prepare_ast(session, file_info_key);
                }
                let text_hash = session.file_mgr()[file_info_key].file_info_ast.text_hash;
                if text_hash != session.st_mut().get_processed_text_hash(parent_file) {
                    session.st_mut().set_build_status(symbol.unwrap_buildable_key(), BuildSteps::VALIDATION, BuildStatus::INVALID);
                    return;
                }
                if !session.st().ready_for_step(f.into(), BuildSteps::VALIDATION) {
                    return;
                }
                self.diagnostics = vec![];
                session.st_mut().set_build_status(symbol.unwrap_buildable_key(), BuildSteps::VALIDATION, BuildStatus::IN_PROGRESS);
                if let Some(py_ast) = session.file_mgr()[file_info_key].file_info_ast.ast.as_py_ast().cloned() {
                    let func_index = session.st()[f].node_index.load();
                    if func_index.as_u32().is_some() {
                        let stmt = py_ast.get_by_index(func_index);
                        let definition = match stmt {
                            AnyRootNodeRef::Stmt(Stmt::FunctionDef(s)) => s,
                            _ => {panic!("Wrong statement in validation ast extraction {} ", SymType::FUNCTION)}
                        };
                        let body = &definition.body;
                        self.values = value_types::values_variables(session, f, definition, self.file);
                        self.returns = definition.returns.as_deref().filter(|_| !PythonArchEval::body_has_yield(definition)).cloned();
                        let old_noqa = session.current_noqa.clone();
                        session.current_noqa = session.st().get_noqas(symbol);
                        self.validate_body(session, body);
                        if !self.place.is_test && session.st().in_workspace(self.file.into()) {
                            self.diagnostics.extend(sql_text::check(session, f, definition, &py_ast));
                        }
                        // a variable may be given to several calls, with the same error for each
                        let mut reported = HashSet::default();
                        self.diagnostics.retain(|diagnostic| reported.insert((diagnostic.range(), diagnostic.code().to_string(), diagnostic.message().to_string())));
                        session.current_noqa = old_noqa;
                        match stmt {
                            AnyRootNodeRef::Stmt(Stmt::FunctionDef(_)) => {
                                let f = self.sym_stack[0].unwrap_function_key();
                                session.st_mut()[f].diagnostics.insert(BuildSteps::VALIDATION, self.diagnostics.clone());
                            },
                            _ => {panic!("Wrong statement in validation ast extraction {} ", SymType::FUNCTION)}
                        }
                    }
                } else {
                    warn!("no ast found on file info");
                }
            },
            _ => {panic!("Only File, function can be validated")}
        }
        let symbol = self.sym_stack[0];
        session.st_mut().set_build_status(symbol.unwrap_buildable_key(), BuildSteps::VALIDATION, BuildStatus::DONE);
        if matches!(symbol.typ(), SymType::FILE | SymType::PACKAGE(_)) {
            if !session.st().in_workspace(symbol) {
                if !session.st().is_external(symbol) {
                    // shown only while it is open: what a closed one has to publish waits until it is opened. An untitled
                    // file shows its syntax errors only
                    if let Some(file_info_key) = self.file_info
                        && session.file_mgr()[file_info_key].opened
                        && !FileMgr::is_untitled(&session.file_mgr()[file_info_key].uri)
                    {
                        FileInfo::release_diagnostics(session, file_info_key);
                    }
                    return;
                }
                if let Some(file_info_key) = self.file_info
                && FileMgr::delete_entry_by_key(session, file_info_key, false) // out of ws, no need to publish diagnostics
                {
                    self.file_info = None; // Now that the file is deleted, we should drop the key
                }
            } else if let Some(file_info_key) = self.file_info {
                FileInfo::release_diagnostics(session, file_info_key);
            }
            if !session.sync_odoo.config.file_cache() {
                if let SymbolKey::Module(m) = symbol {
                    let manifest_path = Path::new(&session.st()[m].path).join("__manifest__.py");
                    if let Some(manifest_file) = session.file_mgr().get_file_info(&manifest_path.sanitize_cow())
                        && !session.file_mgr()[manifest_file].opened {
                            session.file_mgr_mut()[manifest_file].evict_ast();
                        }
                }
                if let Some(file) = self.file_info
                    && ! session.file_mgr()[file].opened {
                        session.file_mgr_mut()[file].evict_ast();
                    }
            }
        }
    }

    /// What the text of the file alone tells: see `source_errors`. Not of a text that cannot be parsed.
    fn report_source_errors(
        &mut self,
        session: &mut SessionInfo,
        file_info: FileInfoKey,
        ast: &IndexedModule,
        scopes: &OnceCell<PythonScopes>,
    ) {
        let symbol = self.sym_stack[0];
        if !session.st().in_workspace(symbol) || !ast.parsed.errors().is_empty() {
            return;
        }
        let Some(text) = session.file_mgr()[file_info].text_document().map(|text| text.contents().to_string()) else { return };
        let encoding = session.sync_odoo.encoding;
        // `text = str if PY3 else unicode`
        let is_for_python_2 = ["PY2", "PY3", "version_info"].iter().any(|version| text.contains(version));
        for (range, error) in source_errors(ast.get_stmts(), &text, scopes) {
            let (code, arguments) = match error {
                SourceError::Undefined(name) => {
                    if is_builtin_name(session, &name) || (is_for_python_2 && PYTHON_2_NAMES.contains(&name.as_str())) {
                        continue;
                    }
                    (DiagnosticCode::OLS01018, vec![format!("'{name}' is not defined")])
                }
                SourceError::ReadBeforeAssigned(name) => (DiagnosticCode::OLS01018, vec![format!("'{name}' is read before it is assigned")]),
                SourceError::Unreachable => (DiagnosticCode::OLS02005, vec![]),
                SourceError::DefinedAgain(name, at) => {
                    let line = text[..at.to_usize()].matches('\n').count() + 1;
                    (DiagnosticCode::OLS02006, vec![name, line.to_string()])
                }
                SourceError::NotAwaited(name) => (DiagnosticCode::OLS02008, vec![name]),
                SourceError::AlwaysTrue(name) => (DiagnosticCode::OLS02009, vec![name]),
                SourceError::MayEnd(name) => (DiagnosticCode::OLS02010, vec![name]),
                SourceError::FinalAssigned(name) => (DiagnosticCode::OLS02011, vec![name]),
                SourceError::Refused(why) => (DiagnosticCode::OLS01019, vec![why]),
                SourceError::AssertedTuple => (DiagnosticCode::OLS02007, vec![]),
            };
            if session.file_mgr()[file_info].is_silenced_at(range.start(), code, ast.parsed.tokens(), encoding) {
                continue;
            }
            let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
            if let Some(mut report) = create_diag(session, code, &arguments, range) {
                if code == DiagnosticCode::OLS02005 {
                    report.add_tag(DiagnosticTag::UNNECESSARY);
                }
                self.diagnostics.push(report);
            }
        }
    }

    /// OLS02003 and OLS02004. In a text that cannot be parsed the uses may be missing: only what was `shown` already is
    /// reported, if it still looks unused.
    fn report_unused_names(
        &mut self,
        session: &mut SessionInfo,
        file_info: FileInfoKey,
        ast: &IndexedModule,
        shown: Vec<Diag>,
        scopes: &OnceCell<PythonScopes>,
    ) {
        let symbol = self.sym_stack[0];
        if !session.st().in_workspace(symbol) {
            return;
        }
        let module_name;
        let imports = match symbol {
            _ if get_severity(DiagnosticCode::OLS02003, session).is_none() => None,
            SymbolKey::File(_) => Some(ImportsOf::File),
            SymbolKey::Module(_) => {
                module_name = session.st().name(symbol).to_string();
                Some(ImportsOf::OdooModule(&module_name))
            },
            // the `__init__.py` of a package: other files import the names from it
            _ => None,
        };
        let variables = get_severity(DiagnosticCode::OLS02004, session).is_some();
        if imports.is_none() && !variables {
            return;
        }
        let Some(text) = session.file_mgr()[file_info].text_document().map(|text| text.contents().to_string()) else { return };
        let unused = unused_names_of(ast.get_stmts(), ast.parsed.tokens(), &text, imports, variables, scopes);
        let encoding = session.sync_odoo.encoding;
        for (code, mut names) in [(DiagnosticCode::OLS02003, unused.imports), (DiagnosticCode::OLS02004, unused.variables)] {
            let written = code.to_string();
            let file = &session.file_mgr()[file_info];
            names.retain(|name| !file.is_silenced_at(name.range.start(), code, ast.parsed.tokens(), encoding)
                && !file.is_silenced_at(name.statement, code, ast.parsed.tokens(), encoding)
                && !name.definitions.iter().any(|start| file.noqas_blocs.get(&start.to_u32()).is_some_and(|noqa| noqa.silences(&written))));
            if !ast.parsed.errors().is_empty() {
                self.diagnostics.extend(shown.iter()
                    .filter(|report| report.has_code(code) && names.iter().any(|name| name.range == report.range()))
                    .cloned());
                continue;
            }
            for name in names {
                if let Some(mut report) = create_diag(session, code, &[&name.name], name.range) {
                    report.add_tag(DiagnosticTag::UNNECESSARY);
                    self.diagnostics.push(report);
                }
            }
        }
    }

    /// Whether `stmt` never reaches the next statement of its body: `return`, `raise`, a call known never to return,
    /// or an `if` all whose branches do so.
    fn statement_terminates(stmt: &Stmt) -> bool {
        match stmt {
            Stmt::Return(_) | Stmt::Raise(_) => true,
            Stmt::Expr(expr) => matches!(expr.value.as_ref(), Expr::Call(call) if match call.func.as_ref() {
                Expr::Name(name) => matches!(name.id.as_str(), "exit" | "quit" | "assert_never"),
                Expr::Attribute(attribute) => match (attribute.value.as_ref(), attribute.attr.id.as_str()) {
                    (Expr::Name(module), name) => matches!(
                        (module.id.as_str(), name),
                        ("sys", "exit") | ("os", "_exit") | ("os", "abort")
                            | ("typing" | "typing_extensions", "assert_never")
                    ),
                    _ => false,
                },
                _ => false,
            }),
            Stmt::If(if_stmt) => if_stmt.elif_else_clauses.last().is_some_and(|clause| clause.test.is_none())
                && if_stmt.body.first().is_some_and(Self::statement_terminates)
                && if_stmt.elif_else_clauses.iter().all(|clause| clause.body.first().is_some_and(Self::statement_terminates)),
            _ => false,
        }
    }

    fn validate_body(&mut self, session: &mut SessionInfo, vec_ast: &[Stmt]) {
        let mut terminated = false;
        for stmt in vec_ast.iter() {
            if terminated {
                break;
            }
            match stmt {
                Stmt::FunctionDef(f) => {
                    // Decorators and default values are evaluated where the `def` stands.
                    for decorator in f.decorator_list.iter() {
                        self.validate_type_checking_only_expr(session, &decorator.expression, &decorator.expression.start());
                    }
                    for parameter in f.parameters.iter_non_variadic_params() {
                        if let Some(default) = parameter.default() {
                            self.validate_type_checking_only_expr(session, default, &default.start());
                        }
                    }
                    let sym = session.st().get_positioned_symbol(*self.sym_stack.last().unwrap(), &f.name, &f.range);
                    if let Some(sym) = sym {
                        self.check_override(session, sym, f);
                        if let SymbolKey::Function(function) = sym {
                            self.diagnostics.extend(python_types::check_defaults(session, function, f));
                        }
                        // Normally already done by the function queues of the BuildScheduler (see
                        // `BuildScheduler::queue_functions`) - this is a safety net for functions that
                        // were not queued (e.g. validating a single function directly).
                        if session.st().ready_for_step(sym.unwrap_buildable_key(), BuildSteps::ARCH) {
                            BuildScheduler::build_now(session, sym.unwrap_buildable_key(), BuildSteps::ARCH);
                        }
                        if session.st().ready_for_step(sym.unwrap_buildable_key(), BuildSteps::ARCH_EVAL) {
                            BuildScheduler::build_now(session, sym.unwrap_buildable_key(), BuildSteps::ARCH_EVAL);
                        }
                        if session.st().ready_for_step(sym.unwrap_buildable_key(), BuildSteps::VALIDATION) {
                            if let Some(python_buildable) = sym.as_python_buildable() {
                                let mut v = PythonValidator::new(session.st(), self.entry_point, python_buildable);
                                v.validate(session);
                            }
                        } else if session.st().build_status(sym.unwrap_buildable_key(), BuildSteps::VALIDATION) == BuildStatus::IN_PROGRESS {
                            panic!("cyclic validation detected... Aborting");
                        }
                        let f = sym.unwrap_function_key();
                        self.diagnostics.extend(session.st()[f].diagnostics.values().flat_map(|v| v.clone()));
                    }
                },
                Stmt::ClassDef(c) => {
                    self.visit_class_def(session, c);
                },
                Stmt::Try(t) => {
                    self.visit_try(session, t);
                },
                Stmt::Import(i) => {
                    self.resolve_import(session, None, &i.names, None, &i.range);
                },
                Stmt::ImportFrom(i) => {
                    self.resolve_import(session, i.module.as_ref(), &i.names, Some(i.level), &i.range);
                },
                Stmt::Assign(a) => {
                    self.visit_assign(session, a);
                },
                Stmt::AnnAssign(a) => {
                    self.visit_ann_assign(session, a);
                },
                Stmt::Expr(e) => {
                    self.validate_expr(session, &e.value, &e.value.start());
                    self.check_values_call(session, &e.value, e.value.start());
                },
                Stmt::If(i) => {
                    // a branch the interpreter rules out is not run: nothing in it is reported
                    let reachable = crate::core::static_condition::reachable_bodies(i, crate::core::static_condition::StaticTarget::of(session.sync_odoo));
                    self.validate_expr(session, &i.test, &i.test.start());
                    if reachable[0] {
                        self.validate_body(session, &i.body);
                    }
                    for (clause_index, elses) in i.elif_else_clauses.iter().enumerate() {
                        if let  Some(test) = &elses.test {
                            self.validate_expr(session, test, &test.start());
                        }
                        if reachable[clause_index + 1] {
                            self.validate_body(session, &elses.body);
                        }
                    }
                },
                Stmt::Break(_) => {},
                Stmt::Continue(_) => {},
                Stmt::Delete(d) => {
                    for target in d.targets.iter() {
                        match target {
                            // `del x[k]` calls `x.__delitem__(k)`, `x[k]` is not evaluated (`del registry['m']`
                            // of a model the code added)
                            Expr::Subscript(subscript) => {
                                self.validate_expr(session, &subscript.value, &subscript.value.start());
                                self.validate_expr(session, &subscript.slice, &subscript.slice.start());
                            },
                            _ => self.validate_expr(session, target, &target.start()),
                        }
                    }
                },
                Stmt::For(f) => {
                    self.validate_target(session, &f.target);
                    self.validate_expr(session, &f.iter, &f.iter.start());
                    let scope = *self.sym_stack.last().unwrap();
                    if !f.is_async {
                        self.diagnostics.extend(python_types::check_iterated(session, &f.iter, scope));
                    }
                    self.validate_body(session, &f.body);
                    self.validate_body(session, &f.orelse);
                },
                Stmt::While(w) => {
                    self.validate_expr(session, &w.test, &w.test.start());
                    self.validate_body(session, &w.body);
                    self.validate_body(session, &w.orelse);
                },
                Stmt::Return(stmt_return) => self.visit_return_stmt(session, stmt_return),
                Stmt::AugAssign(stmt_aug_assign) => self.visit_aug_assign(session, stmt_aug_assign),
                Stmt::TypeAlias(stmt_type_alias) => self.visit_type_alias(session, stmt_type_alias),
                Stmt::With(stmt_with) => self.visit_with(session, stmt_with),
                Stmt::Match(stmt_match) => self.visit_match(session, stmt_match),
                Stmt::Raise(stmt_raise) => self.visit_raise(session, stmt_raise),
                Stmt::Assert(stmt_assert) => self.visit_assert(session, stmt_assert),
                Stmt::Global(_) => {},
                Stmt::Nonlocal(_) => {},
                Stmt::Pass(_) => {},
                Stmt::IpyEscapeCommand(_) => {},
            }
            terminated = !matches!(stmt, Stmt::If(_)) && Self::statement_terminates(stmt);
        }
    }

    fn visit_class_def(&mut self, session: &mut SessionInfo, c: &StmtClassDef) {
        // Decorators, bases and keywords are evaluated where the `class` stands.
        for decorator in c.decorator_list.iter() {
            self.validate_type_checking_only_expr(session, &decorator.expression, &decorator.expression.start());
        }
        if let Some(arguments) = c.arguments.as_ref() {
            for base in arguments.args.iter() {
                self.validate_type_checking_only_expr(session, base, &base.start());
            }
            for keyword in arguments.keywords.iter() {
                self.validate_type_checking_only_expr(session, &keyword.value, &keyword.value.start());
            }
        }
        let sym = session.st().get_positioned_symbol(*self.sym_stack.last().unwrap(), &c.name, &c.range);
        if let Some(sym) = sym {
            let old_noqa = session.current_noqa.clone();
            // The class's noqa also applies to the checks of the model it defines (e.g. `_order`)
            session.current_noqa = session.st().get_noqas(sym).clone();
            self.check_model(session, sym.unwrap_class_key());
            self.diagnostics.extend(definitions::check_fields(session, sym.unwrap_class_key(), &c.body, self.current_module));
            self.sym_stack.push(sym);
            self.validate_body(session, &c.body);
            self.sym_stack.pop();
            session.current_noqa = old_noqa;
        }
    }

    fn visit_try(&mut self, session: &mut SessionInfo, node: &StmtTry) {
        let mut safe_import = false;
        for handler in node.handlers.iter() {
            let handler = handler.as_except_handler().unwrap();
            if crate::features::ast_utils::AstUtils::catches_import_error(handler.type_.as_deref()) {
                safe_import = true;
            }
        }
        self.safe_imports.push(safe_import);
        let start = self.diagnostics.len();
        self.validate_body(session, &node.body);
        self.safe_imports.pop();
        // code that asks whether the attribute is there
        if node.handlers.iter().flat_map(ExceptHandler::as_except_handler).any(|handler| {
            handler.type_.as_deref().is_none_or(|type_| names_one_of(type_, &["AttributeError", "Exception"]))
        }) {
            let inside = self.diagnostics.split_off(start);
            self.diagnostics.extend(inside.into_iter().filter(|diagnostic| !diagnostic.has_code(DiagnosticCode::OLS01013)));
        }
        for handler in node.handlers.iter().flat_map(ExceptHandler::as_except_handler) {
            if let Some(type_expr) = handler.type_.as_ref() {
                self.validate_expr(session, type_expr, &type_expr.start());
            }
            // the fallback import of `except ImportError:` is as safe as the one it replaces
            let fallback = crate::features::ast_utils::AstUtils::catches_import_error(handler.type_.as_deref());
            if fallback {
                self.safe_imports.push(true);
            }
            self.validate_body(session, &handler.body);
            if fallback {
                self.safe_imports.pop();
            }
        }
        self.validate_body(session, &node.orelse);
        self.validate_body(session, &node.finalbody);
    }

    fn resolve_import(&mut self, session: &mut SessionInfo, from_stmt: Option<&Identifier>, name_aliases: &[Alias], _level: Option<u32>, _range: &TextRange) {
        let file_symbol = session.st().get_file(self.sym_stack[0]).expect("file symbol not found");
        for alias in name_aliases.iter() {
            if alias.name.id == "*" {
                continue;
            }
            let Some(current_module) = self.current_module else {
                continue;
            };
            let var_name = match &alias.asname {
                Some(asname) => asname,
                None => alias.name.split(".").next().unwrap(),
            };
            let variable = session.st().get_positioned_symbol(*self.sym_stack.last().unwrap(), var_name, &alias.range);
            if let Some(variable) = variable {
                let v = variable.unwrap_variable_key();
                for evaluation in session.st()[v].evaluations.clone() {
                    let eval_sym = evaluation.symbol.get_symbol(session, None, &mut self.diagnostics, Some(file_symbol.into()));
                    match eval_sym {
                        EvaluationSymbolPtr::WEAK(w) => {
                            if let Some(symbol) = w.weak.upgrade(session.st()) {
                                self.check_import_module_in_deps(session, current_module, symbol, alias.range);
                            }
                        },
                        _ => {
                            panic!("Internal error: evaluated has invalid evaluationType");
                        }
                    }
                }
            }
            // Check normal deep import statements, e.g. from odoo.addons.<module>
            if from_stmt.is_none() && alias.asname.is_none() && alias.name.contains('.') {
                let deep_results = manual_import(session, file_symbol.into(), None, alias.name.as_str(), Some(S!("_")), 0, None);
                for result in deep_results {
                    for symbol in result.symbols {
                        self.check_import_module_in_deps(session, current_module, symbol, alias.range);
                    }
                }
            }
        }
    }

    fn check_import_module_in_deps(&mut self, session: &mut SessionInfo, current_module: ModuleKey, symbol: SymbolKey, range: TextRange) {
        let Some(module) = session.st().find_module(symbol) else {
            return;
        };
        let dir_name = session.st()[module].dir_name.clone();
        if !ModuleSymbol::is_in_deps(session.st(), current_module, &dir_name) && !self.safe_imports.last().unwrap() {
            self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS03003, &[&dir_name], range));
        }
    }

    fn visit_aug_assign(&mut self, session: &mut SessionInfo, assign: &StmtAugAssign) {
        match assign.target.as_ref() {
            // `Item += 1` reads `Item`: only OLS01012 is reported for the target.
            Expr::Name(_) => self.validate_type_checking_only_expr(session, &assign.target, &assign.target.start()),
            target => self.validate_target(session, target),
        }
        self.validate_expr(session, &assign.value, &assign.range.start());
    }

    fn visit_ann_assign(&mut self, session: &mut SessionInfo, assign: &StmtAnnAssign) {
        self.validate_target(session, &assign.target);
        if let Some(value) = assign.value.as_ref() {
            self.validate_expr(session, value, &assign.range.start());
            self.check_stored_value(session, &assign.target, value, assign.range.start());
            let scope = *self.sym_stack.last().unwrap();
            self.diagnostics.extend(python_types::check_annotated(session, &assign.annotation, value, scope));
            self.check_values_call(session, value, assign.range.start());
        }
    }

    /// The checks of the value `target = value` stores in a field, or sets in values given to the ORM.
    fn check_stored_value(&mut self, session: &mut SessionInfo, target: &Expr, value: &Expr, max_infer: TextSize) {
        let scope = *self.sym_stack.last().unwrap();
        self.diagnostics.extend(value_types::check_attribute_assignment(session, target, value, scope, self.current_module, max_infer));
        if let Some(values) = &self.values {
            self.diagnostics.extend(values.check_assignment(session, target, value, scope, max_infer));
        }
    }

    /// The checks of the values a call sets in values given to the ORM: `vals.update(...)`,
    /// `vals.setdefault(...)`, as a statement, an assigned value or a returned one.
    fn check_values_call(&mut self, session: &mut SessionInfo, expr: &Expr, max_infer: TextSize) {
        if let Some(values) = &self.values {
            let scope = *self.sym_stack.last().unwrap();
            self.diagnostics.extend(values.check_call(session, expr, scope, max_infer));
        }
    }

    /// A method of a model that requires more arguments than the one it overrides: who calls it does not know them.
    fn check_override(&mut self, session: &mut SessionInfo, method: SymbolKey, definition: &ruff_python_ast::StmtFunctionDef) {
        let (SymbolKey::Function(method), SymbolKey::Class(class)) = (method, *self.sym_stack.last().unwrap()) else { return };
        let name = definition.name.as_str();
        if name.starts_with("__") || !definition.decorator_list.is_empty() {
            return;
        }
        let is_model = session.st()[class]._model.is_some();
        if !is_model && (session.st()[class].bases.is_empty() || !definition.parameters.iter_non_variadic_params().any(|parameter| parameter.annotation().is_some())) {
            return;
        }
        let bases = SymbolTable::get_member_symbol(session, class.into(), name, self.current_module, false, false, true, false, true).0;
        let Some(&SymbolKey::Function(base)) = bases.first() else { return };
        // an extension of the model that is loaded later overrides this method, not the other way round
        if let Some(model) = session.st()[class]._model.as_ref().map(|model| model.name.to_string())
            && let Some(SymbolKey::Class(owner)) = crate::core::generics::owner_class(session, base.into())
            && let Some(model) = session.model_mgr().get_model(&model)
        {
            let order = model.classes_in_load_order(session.st());
            let place = |class: ClassKey| order.iter().position(|&other| other == class);
            if place(owner).is_some_and(|owner| place(class).is_some_and(|class| class < owner)) {
                return;
            }
        }
        if base == method || session.st()[base].is_overloaded || session.st()[base].is_property || session.st()[base].decorated.is_some() {
            return;
        }
        for index in 1..session.st()[method].args.len().min(session.st()[base].args.len()) {
            self.diagnostics.extend(python_types::check_overridden_parameter(session, method, base, index));
        }
        if !is_model || self.current_module.is_none() {
            return;
        }
        let of_base = &session.st()[base].args;
        if of_base.iter().any(|argument| matches!(argument.arg_type, ArgumentType::VARARG | ArgumentType::KWARG)) || of_base.is_empty() {
            return;
        }
        let taken = of_base.len();
        let positional = definition.parameters.posonlyargs.iter().chain(&definition.parameters.args);
        if let Some(required) = positional.skip(taken).find(|parameter| parameter.default.is_none()) {
            self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS02012, &[name, required.name().as_str()], required.range()));
        }
    }

    /// `record.name = value` of a name that the model has not: Odoo refuses it. On `self` it declares the attribute here.
    fn check_assigned_member(&mut self, session: &mut SessionInfo, attribute: &ExprAttribute) {
        if matches!(&*attribute.value, Expr::Name(name) if matches!(name.id.as_str(), "self" | "cls")) {
            return;
        }
        let Some(from_module) = self.current_module else { return };
        let scope = *self.sym_stack.last().unwrap();
        let start = attribute.value.start();
        let name = attribute.attr.as_str();
        let Some(models) = value_types::record_models(session, &attribute.value, scope, start) else { return };
        let mut missing = None;
        for model in models {
            let ModelSymbolKey::Class(class) = model else { return };
            let Some(model) = Evaluation::model_missing_member(session, class, name, scope, from_module, start, false) else { return };
            missing.get_or_insert(model);
        }
        if let Some(model) = missing {
            self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS03034, &[name, &model], attribute.attr.range()));
        }
    }

    /// What the target of an assignment evaluates: `x.y` in `x.y.z = 1`, `x` and `k` in `x[k] = 1`.
    fn validate_target(&mut self, session: &mut SessionInfo, target: &Expr) {
        match target {
            Expr::Attribute(attribute) => {
                self.validate_expr(session, &attribute.value, &attribute.value.start());
                self.check_assigned_member(session, attribute);
            },
            Expr::Subscript(subscript) => {
                self.validate_expr(session, &subscript.value, &subscript.value.start());
                self.validate_expr(session, &subscript.slice, &subscript.slice.start());
            },
            Expr::Starred(starred) => self.validate_target(session, &starred.value),
            Expr::Tuple(tuple) => tuple.elts.iter().for_each(|target| self.validate_target(session, target)),
            Expr::List(list) => list.elts.iter().for_each(|target| self.validate_target(session, target)),
            _ => {},
        }
    }

    fn visit_assign(&mut self, session: &mut SessionInfo, assign: &StmtAssign) {
        assign.targets.iter().for_each(|target| self.validate_target(session, target));
        self.validate_expr(session, &assign.value, &assign.range.start());
        for target in assign.targets.iter() {
            self.check_stored_value(session, target, &assign.value, assign.range.start());
            let scope = *self.sym_stack.last().unwrap();
            self.diagnostics.extend(python_types::check_assigned(session, target, &assign.value, scope));
        }
        self.check_values_call(session, &assign.value, assign.range.start());
    }

    fn visit_with(&mut self, session: &mut SessionInfo, stmt_with: &StmtWith) {
        for item in stmt_with.items.iter() {
            self.validate_expr(session, &item.context_expr, &stmt_with.range.start());
            if let Some(target) = item.optional_vars.as_ref() {
                self.validate_target(session, target);
            }
        }
        let start = self.diagnostics.len();
        self.validate_body(session, &stmt_with.body);
        // a test of what the code raises gives wrong values on purpose
        if stmt_with.items.iter().any(|item| expects_exception(&item.context_expr)) {
            let inside = self.diagnostics.split_off(start);
            self.diagnostics.extend(inside.into_iter().filter(|diagnostic| ![
                DiagnosticCode::OLS03031, DiagnosticCode::OLS03035, DiagnosticCode::OLS03037, DiagnosticCode::OLS03038,
                DiagnosticCode::OLS01013, DiagnosticCode::OLS01014, DiagnosticCode::OLS01015, DiagnosticCode::OLS01016,
                DiagnosticCode::OLS01017, DiagnosticCode::OLS03014, DiagnosticCode::OLS03032, DiagnosticCode::OLS03034,
                DiagnosticCode::OLS03036, DiagnosticCode::OLS03047, DiagnosticCode::OLS05054,
            ].iter().any(|&code| diagnostic.has_code(code))));
        }
    }

    fn check_model(&mut self, session: &mut SessionInfo, class: ClassKey) {
        let Some(model_data) = session.st()[class]._model.as_ref() else {
            return;
        };
        let model_name = model_data.name.clone();
        if self.current_module.is_none() {
            return;
        }
        // the classes that extend the model change its members: the file that declares it is validated again, as those
        // that extend it are (see `_check_module_dependency`)
        if session.st().in_workspace(self.file.into())
            && let Some(model_key) = session.model_mgr().get_model_key(&model_name)
        {
            session.model_mgr_mut()[model_key].add_dependent(self.file);
        }
        let maybe_from_module = session.st().find_module(class);
        // Check fields, check related and comodel arguments
        for symbol in session.st().all_symbols(class.into()) {
            let SymbolKey::Variable(v) = symbol else {
                continue;
            };
            let evals = session.st()[v].evaluations.clone();
            for eval in evals.iter() {
                let symbol = eval.symbol.get_symbol(session, None,  &mut vec![], None);
                let eval_weaks = SymbolTable::follow_ref(&symbol, session, None, true, false, None, None);
                for eval_weak in eval_weaks {
                    let Some(symbol) = eval_weak.upgrade_weak(session.st()) else {continue};
                    if !SymbolTable::is_field_class(session, symbol) {
                        continue;
                    }
                    'related_check: {
                        if let Some(related_field_name) = eval_weak.get_weak().context.get(ContextKey::Related).filter(|val| matches!(val, ContextValue::STRING(_))).map(ContextValue::as_str) {
                            let Some(special_arg_range) = eval_weak.get_weak().context.get(ContextKey::RelatedArgRange).map(|ctx_val| ctx_val.as_text_range()) else {
                                break 'related_check;
                            };
                            let syms = PythonArchEval::get_nested_sub_field(session, related_field_name, class, maybe_from_module);
                            if syms.is_empty() {
                                if crate::core::odoo::path_has_added_field(session, class, related_field_name, maybe_from_module) {
                                    break 'related_check;
                                }
                                self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS03014, &[related_field_name, &model_name], special_arg_range));
                                break 'related_check;
                            }
                            let Some(field_type) = SymbolTable::get_member_symbol(session, symbol, "type", None, false, false, false, false, false) .0.first()
                                .and_then(|field_type_var| session.st().evaluations(*field_type_var))
                                .and_then(|evals| evals.first().cloned())
                                .and_then(|eval| eval.value.clone())
                                .and_then(|value| value.as_string_literal().map(|s| s.value.to_string())) else {
                                break 'related_check;
                            };
                            let found_same_type_match = syms.iter().any(|&sym| {
                                let related_eval_weaks = SymbolTable::follow_ref(&EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak::new(
                                    sym,
                                    None,
                                    false,
                                )), session, None, true, true, None, None);
                                related_eval_weaks.iter().any(|related_eval_weak|{
                                    let Some(related_field_class_sym) = related_eval_weak.upgrade_weak(session.st()) else {
                                        return false
                                    };

                                    SymbolTable::get_member_symbol(session, related_field_class_sym, "type", None, false, false, false, false, false)
                                        .0.first()
                                        .and_then(|field_type_var| session.st().evaluations(*field_type_var))
                                        .and_then(|evals| evals.first().cloned())
                                        .and_then(|eval| eval.value.clone())
                                        .map(|value| value.as_string_literal().is_some_and(|s| s.value.to_str() == field_type))
                                        .unwrap_or(false)
                                })
                            });
                            if !found_same_type_match {
                                self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS03017, &[], special_arg_range));
                            }
                        }
                    }
                    'comodel_check: {
                        if let Some(comodel_field_name) = eval_weak.get_weak().context.get(ContextKey::ComodelName).map(ContextValue::as_str) {
                            let Some(special_arg_range) = eval_weak.get_weak().context.get(ContextKey::ComodelNameArgRange).map(|ctx_val| ctx_val.as_text_range()) else {
                                break 'comodel_check;
                            };
                            let Some(file_symbol) = session.st().get_file(class.into()) else {
                                break 'comodel_check;
                            };
                            if let Some(model_key) = session.model_mgr().get_model_key(comodel_field_name)
                                && session.model_mgr()[model_key].has_symbols(session.st())
                            {
                                session.model_mgr_mut()[model_key].add_dependent(file_symbol);
                                let Some(from_module) = maybe_from_module else {break 'comodel_check;};
                                if !session.model_mgr()[model_key].model_in_deps(session, from_module) {
                                    self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS03015, &[comodel_field_name], special_arg_range));
                                } else {
                                    break 'comodel_check;
                                }
                            } else if !SyncOdoo::defer_to_unloaded(session, Unloaded::Model(comodel_field_name), file_symbol, BuildSteps::ARCH_EVAL)
                                && !crate::core::odoo::is_unlisted_model(session, comodel_field_name) {
                                self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS03016, &[comodel_field_name], special_arg_range));
                            }
                            SymbolTable::add_not_found_model(session, file_symbol, oyarn!("{comodel_field_name}"), BuildSteps::ARCH_EVAL);
                        }
                    }
                    if let Some(groups) = eval_weak.get_weak().context.get(ContextKey::Groups).map(ContextValue::as_str)
                        && let Some(groups_range) = eval_weak.get_weak().context.get(ContextKey::GroupsArgRange).map(ContextValue::as_text_range)
                        && let Some(file_symbol) = session.st().get_file(class.into()) {
                        // an entry may be negated with '!', and a lone '.' is odoo.fields.NO_ACCESS
                        let missing_groups = groups.split(',').map(|group| group.trim().trim_start_matches('!'))
                            .filter(|group| !group.is_empty() && *group != "."
                                && !SyncOdoo::defer_xml_id(session, group, file_symbol, BuildSteps::ARCH_EVAL)
                                && !SyncOdoo::is_group_xml_id(session, file_symbol, group, TextRange::default(), &mut vec![]))
                            .collect::<Vec<_>>();
                        if !missing_groups.is_empty()
                            && let Some(diagnostic) = create_diag(session, DiagnosticCode::OLS05054, &[&missing_groups.join(", ")], groups_range) {
                                self.diagnostics.push(diagnostic);
                            }
                    }
                    for (special_fn_field_name, special_fn_field_arg_range) in [
                        (ContextKey::Compute, ContextKey::ComputeArgRange),
                        (ContextKey::ComputeSql, ContextKey::ComputeSqlArgRange),
                        (ContextKey::Inverse, ContextKey::InverseArgRange),
                        (ContextKey::Search, ContextKey::SearchArgRange),
                        (ContextKey::GroupExpand, ContextKey::GroupExpandArgRange),
                        (ContextKey::InitStorage, ContextKey::InitStorageArgRange),
                        (ContextKey::Selection, ContextKey::SelectionArgRange),
                    ]{
                        let Some(method_name) = eval_weak.get_weak().context.get(special_fn_field_name).map(ContextValue::as_str) else {
                            continue;
                        };
                        let Some(module) = maybe_from_module else {
                            continue;
                        };
                        let (symbols, _diagnostics) = SymbolTable::get_member_symbol(session, class.into(),
                            method_name,
                            Some(module),
                            false,
                            false,
                            true,
                            true,
                            false
                        );
                        let method_found = !symbols.is_empty();
                        if !method_found{
                            let Some(arg_range) = eval_weak.get_weak().context.get(special_fn_field_arg_range).map(|ctx_val| ctx_val.as_text_range()) else {
                                continue;
                            };
                            self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS03018, &[method_name], arg_range));
                        }
                    }
                    if let Some(inverse_name) = eval_weak.get_weak().context.get(ContextKey::InverseName).map(ContextValue::as_str) {
                        let Some(comodel_name) = eval_weak.get_weak().context.get(ContextKey::ComodelName).map(ContextValue::as_str) else {
                            continue;
                        };
                        let Some(model) = session.model_mgr().get_model_key(comodel_name) else {
                            continue;
                        };
                        let Some(module) = maybe_from_module else {
                            continue;
                        };
                        let main_syms = session.model_mgr()[model]
                            .get_main_symbols(session, Some(module))
                            .filter_map(|k| k.as_class_key())
                            .collect::<Vec<_>>();
                        let symbols: Vec<_> = main_syms.iter().flat_map(|&main_sym|
                            SymbolTable::get_member_symbol(session, main_sym.into(), inverse_name, Some(module), false, true, false, true, false).0
                        ).collect();
                        let valid_xml_field_found = {
                            // Look for XML field that has name, ttype, and relation set
                            // Whose name matches the inverse name, is many2one and has the relation set to the current model
                            session.model_mgr()[model]
                                .get_xml_model_field_symbols(session.st(), Some(module))
                                .any(|rec_key| {
                                    let name = session.st()[rec_key]
                                        .get_field_text(XmlFieldName::Name, session.st())
                                        .unwrap_or_default();
                                    if name != inverse_name {
                                        return false;
                                    }
                                    let ttype = session.st()[rec_key]
                                        .get_field_text(XmlFieldName::Type, session.st())
                                        .unwrap_or_default();
                                    if ttype == "integer" {
                                        return true; // the id of a res_model/res_id pair
                                    }
                                    if !["many2one", "many2one_reference"].contains(&ttype.as_str())
                                    {
                                        return false;
                                    }
                                    let relation = session.st()[rec_key]
                                        .get_field_text(XmlFieldName::Relation, session.st())
                                        .unwrap_or_default();
                                    relation == comodel_name
                                })
                        };
                        if valid_xml_field_found {
                            continue;
                        }
                        if symbols.is_empty() && !crate::core::odoo::may_be_added_field_of(session, comodel_name, inverse_name) {
                            let Some(arg_range) = eval_weak.get_weak().context.get(ContextKey::InverseNameArgRange).map(|ctx_val| ctx_val.as_text_range()) else {
                                continue;
                            };
                            self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS03021, &[inverse_name, comodel_name], arg_range));
                        }
                        // Odoo also reads the lines of an integer inverse (res_model/res_id pairs, `fields.py`)
                        if symbols.iter().any(|&sym| !SymbolTable::is_specific_field(session, sym, &["Many2one", "Many2oneReference", "Integer"])) {
                            let Some(arg_range) = eval_weak.get_weak().context.get(ContextKey::InverseNameArgRange).map(|ctx_val| ctx_val.as_text_range()) else {
                                continue;
                            };
                            self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS03022, &[], arg_range));
                        } else {
                            // Check if we have a many2one field pointing to the comodel with another name than the current model
                            let mut comodel_eval_weaks = Vec::new();
                            for sym in symbols {
                                let evals = session.st().evaluations(sym).cloned().unwrap();
                                for eval in evals {
                                    let followed = SymbolTable::follow_ref(
                                        &eval.symbol.get_symbol(session, None, &mut vec![], None),
                                        session,
                                        None,
                                        true,
                                        false,
                                        None,
                                        None,
                                    );
                                    comodel_eval_weaks.extend(followed);
                                }
                            }
                            // The inverse field may be declared several times, e.g. when a
                            // model overrides the field of an inherited abstract model to
                            // point to the concrete model instead. As the last declaration
                            // overrides the comodel of the previous ones at runtime, the
                            // inverse field is valid as soon as one declaration points to
                            // the current model.
                            let mut mismatched_model_name = None;
                            for comodel_eval_weak in comodel_eval_weaks {
                                let Some(comodel_name) = comodel_eval_weak.get_weak().context.get(ContextKey::ComodelName).map(ContextValue::as_str) else {
                                    continue;
                                };
                                if model_name == comodel_name { // valid
                                    mismatched_model_name = None;
                                    break;
                                }
                                mismatched_model_name.get_or_insert(comodel_name.to_string());
                            }
                            if let Some(comodel_name) = mismatched_model_name {
                                let Some(arg_range) = eval_weak.get_weak().context.get(ContextKey::InverseNameArgRange).map(|ctx_val| ctx_val.as_text_range()) else {
                                    continue;
                                };
                                self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS03023, &[inverse_name, &model_name, &comodel_name], arg_range));
                            }
                        }
                    }
                }
            }
        }
        //Check inherit field
        let inherit = session.st().get_symbol(class.into(), (&[], &["_inherit"]), u32::MAX);
        if let Some(&inherit) = inherit.last() {
            let inherit_evals = session.st().evaluations(inherit).cloned().unwrap();
            for inherit_eval in inherit_evals {
                let inherit_value = inherit_eval.follow_ref_and_get_value(session, None, &mut vec![]);
                if let Some(inherit_value) = inherit_value {
                    match inherit_value {
                        EvaluationValue::CONSTANT(c) => {
                            if let Expr::StringLiteral(s) = c.as_ref() {
                                self._check_module_dependency(session, class, s.value.to_str(), s.range());
                            }
                        },
                        EvaluationValue::LIST(l) => {
                            for e in l {
                                if let Expr::StringLiteral(s) = e {
                                    self._check_module_dependency(session, class, s.value.to_str(), s.range());
                                }
                            }
                        },
                        EvaluationValue::TUPLE(l) => {
                            for e in l {
                                if let Expr::StringLiteral(s) = e {
                                    self._check_module_dependency(session, class, s.value.to_str(), s.range());
                                }
                            }
                        },
                        _ => {
                            warn!("wrong _inherit value");
                        }
                    }
                }
            }
        }
        self.check_model_order(session, class, maybe_from_module);
        self.check_model_rec_name(session, class, maybe_from_module);
        // Check name for shadowing warning
        let Some(model) = session.model_mgr().get_model_key(&model_name) else {
            return;
        };
        let inherited_model_names = session.st()[class]._model.as_ref().unwrap().inherit.clone();
        if !inherited_model_names.contains(&model_name)
            // Defining it here because it is an expensive call
            && let conflicting_symbols = session.model_mgr()[model]
                .get_main_symbols(session, maybe_from_module)
                .filter(|&main_sym| main_sym != class.into())
                .collect::<Vec<_>>()
            && !conflicting_symbols.is_empty()
        {
            // This a model with a name that already exists in models and in dependencies,
            // and it is not inherited, so it is basically shadowing the existing model.
            let _name = session.st().get_symbol(class.into(), (&[], &["_name"]), u32::MAX);
            if let Some(&_name) = _name.last() {
                let mut range = session.st().range(_name);
                let evals = session.st().evaluations(_name).cloned().unwrap();
                // Try to get the string value range, otherwise stick to _name var range.
                if let Some(eval_range) = evals.iter().find_map(|e|
                    match e.follow_ref_and_get_value(session, None, &mut self.diagnostics) {
                        Some(v) if v.as_string_literal().is_some() => e.range,
                        _ => None,
                    }
                ) {
                    range = TextRange::new(range.start(), eval_range.end());
                }
                let has_xml_model_conflict = conflicting_symbols.iter().any(|key| matches!(key, ModelSymbolKey::XmlRecord(_)));
                let diagnostic_code = if has_xml_model_conflict {
                    DiagnosticCode::OLS03303
                } else {
                    DiagnosticCode::OLS03020
                };
                self.diagnostics.extend(create_diag(session, diagnostic_code, &[&model_name], range));
            }
        }
        // check inherits
        let inherits = session.st().get_symbol(class.into(), (&[], &["_inherits"]), u32::MAX);
        if let Some(&inherits) = inherits.last() {
            let inherits_evals = session.st().evaluations(inherits).cloned().unwrap();
            for inherits_eval in inherits_evals {
                let inherits_value = inherits_eval.follow_ref_and_get_value(session, None, &mut vec![]);
                if let Some(inherits_value) = inherits_value {
                    match inherits_value {
                        EvaluationValue::DICT(d) => {
                            for (key, _value) in d.iter() {
                                if let Expr::StringLiteral(s) = key {
                                    self._check_module_dependency(session, class, s.value.to_str(), s.range());
                                }
                            }
                        },
                        _ => {warn!("wrong _inherits value");}
                    }
                }
            }
        }
    }

    /// Validation for the _order attribute of the model
    fn check_model_order(
        &mut self,
        session: &mut SessionInfo,
        class: ClassKey,
        maybe_from_module: Option<ModuleKey>,
    ) {
        let model_order_syms = session
            .st()
            .get_symbol(class.into(), (&[], &["_order"]), u32::MAX);
        // Normally it is one symbol, take the last to account for shadowing
        let Some(&model_order) = model_order_syms.last() else {
            return;
        };
        let order_string = session
            .st()
            .evaluations(model_order)
            .cloned()
            .into_iter()
            .flatten()
            .flat_map(|eval| eval.value)
            .find_map(|ev| ev.as_string_literal().cloned());

        let Some(order_string) = order_string else {
            return;
        };
        self.diagnostics.extend(order::validate_order(
            session,
            class,
            maybe_from_module,
            &order_string,
        ));
    }

    /// Validation for the _rec_name attribute of the model: Odoo asserts that the field exists
    fn check_model_rec_name(
        &mut self,
        session: &mut SessionInfo,
        class: ClassKey,
        maybe_from_module: Option<ModuleKey>,
    ) {
        let Some(&rec_name) = session.st().get_symbol(class.into(), (&[], &["_rec_name"]), u32::MAX).last() else {
            return;
        };
        let rec_name_string = session
            .st()
            .evaluations(rec_name)
            .cloned()
            .into_iter()
            .flatten()
            .flat_map(|eval| eval.value)
            .find_map(|ev| ev.as_string_literal().cloned());
        let Some(rec_name_string) = rec_name_string else {
            return;
        };
        self.diagnostics.extend(order::validate_rec_name(session, class, maybe_from_module, &rec_name_string));
    }

    fn _check_module_dependency(&mut self, session: &mut SessionInfo, class_key: ClassKey, model_name: &str, range: TextRange) {
        let Some(from) = self.current_module else {
            return; //TODO do we want to raise something?
        };
        if let Some(model_key) = session.model_mgr().get_model_key(model_name)
            && session.model_mgr()[model_key].has_symbols(session.st())
        {
            let file = session.st().get_file(class_key.into()).unwrap();
            session.model_mgr_mut()[model_key].add_dependent(file);
            let mut main_modules = vec![];
            let mut found_one = false;
            for main_sym in session.model_mgr()[model_key].get_main_symbols(session, None).filter_map(|sym| sym.as_class_key()) {
                let main_sym_module = session.st().find_module(main_sym);
                if let Some(main_sym_module) = main_sym_module {
                    let module_name = &session.st()[main_sym_module].dir_name;
                    main_modules.push(module_name.clone());
                    if ModuleSymbol::is_in_deps(session.st(), from, module_name) {
                        found_one = true;
                        break;
                    }
                }
            }
            if !found_one {
                if !main_modules.is_empty() {
                    self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS03004, &[], range));
                } else if !SyncOdoo::defer_to_unloaded(session, Unloaded::Model(model_name), file, BuildSteps::ARCH_EVAL) {
                    self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS03005, &[], range));
                }
            }
        } else {
            let file = session.st().get_file(class_key.into()).unwrap();
            if !SyncOdoo::defer_to_unloaded(session, Unloaded::Model(model_name), file, BuildSteps::ARCH_EVAL) && !crate::core::odoo::is_unlisted_model(session, model_name) {
                self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS03002, &[], range));
            }
            SymbolTable::add_not_found_model(session, file, oyarn!("{}", model_name), BuildSteps::ARCH_EVAL);
        }
    }

    fn validate_expr(&mut self, session: &mut SessionInfo, expr: &Expr, max_infer: &TextSize) {
        // in a function they are evaluated with it, before
        if let Some(&SymbolKey::Class(class)) = self.sym_stack.last() {
            PythonArchEval::eval_class_lambdas(session, self.entry_point, self.file, class, expr);
        }
        let mut deps = vec![vec![], vec![], vec![]];
        let (_, diags) = Evaluation::eval_from_ast(session, expr, *self.sym_stack.last().unwrap(), max_infer, false, &mut deps);
        session.sync_odoo.symbol_table.insert_dependencies(self.file, &deps, BuildSteps::VALIDATION);
        self.diagnostics.extend(diags);
        self.diagnostics.extend(format_strings::check_format_strings(session, expr, self.place));
        self.diagnostics.extend(sql_calls::check_parameters(session, expr, *self.sym_stack.last().unwrap()));
        self.check_asked_groups(session, expr);
    }

    /// The external id of `user.has_group("module.group")`: Odoo answers no for one that does not exist.
    fn check_asked_groups(&mut self, session: &mut SessionInfo, expr: &Expr) {
        let mut asked = AskedGroups::default();
        asked.visit_expr(expr);
        for group in asked.groups {
            let name = group.value.to_str();
            // a group of a module that may not be there is asked for on purpose
            let is_of_dependency = name.split_once('.').is_some_and(|(module, id)| {
                !id.contains('.') && self.current_module.is_some_and(|current| ModuleSymbol::is_in_deps(session.st(), current, &oyarn!("{module}")))
            });
            if is_of_dependency
                && !SyncOdoo::defer_xml_id(session, name, self.file, BuildSteps::ARCH_EVAL)
                && !SyncOdoo::is_group_xml_id(session, self.file, name, TextRange::default(), &mut vec![])
            {
                self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS05054, &[name], group.range()));
            }
        }
    }

    /// Expressions evaluated where a `def`/`class` stands, in a `for` iterable or in a match pattern: only
    /// OLS01012 is reported for them, so that extending the walk to these positions does not change other checks.
    fn validate_type_checking_only_expr(&mut self, session: &mut SessionInfo, expr: &Expr, max_infer: &TextSize) {
        // Without a TYPE_CHECKING-only declaration in this file none of these extra evaluations can report
        // OLS01012. The augmented-assignment target still goes through here (and remains validated) when it can.
        if !session.st().has_type_checking_ranges(self.file) {
            return;
        }
        let mut deps = vec![vec![], vec![], vec![]];
        let (_, diags) = Evaluation::eval_from_ast(session, expr, *self.sym_stack.last().unwrap(), max_infer, false, &mut deps);
        session.sync_odoo.symbol_table.insert_dependencies(self.file, &deps, BuildSteps::VALIDATION);
        self.diagnostics.extend(diags.into_iter().filter(|diag| diag.code() == "OLS01012"));
    }

    fn visit_type_alias(&mut self, session: &mut SessionInfo<'_>, stmt_type_alias: &StmtTypeAlias) {
        self.validate_expr(session, &stmt_type_alias.value, &stmt_type_alias.range.start());
    }

    fn visit_return_stmt(&mut self, session: &mut SessionInfo<'_>, stmt_return: &ruff_python_ast::StmtReturn) {
        if let Some(value) = stmt_return.value.as_ref() {
            self.validate_expr(session, value, &stmt_return.range.start());
            self.check_values_call(session, value, stmt_return.range.start());
            if let Some(&SymbolKey::Function(function)) = self.sym_stack.last()
                && let Some(annotation) = self.returns.clone()
            {
                self.diagnostics.extend(python_types::check_returned(session, function, &annotation, value));
            }
        }
    }

    fn visit_match(&mut self, session: &mut SessionInfo<'_>, stmt_match: &StmtMatch) {
        self.validate_expr(session, &stmt_match.subject, &stmt_match.range.start());
        for case in stmt_match.cases.iter() {
            self.validate_pattern(session, &case.pattern);
            if let Some(guard) = case.guard.as_ref() {
                // after the names the pattern binds
                self.validate_expr(session, guard, &guard.start());
            }
            self.validate_body(session, &case.body);
        }
    }

    /// Expressions written in a pattern (`case Item():`, `case Status.OK:`, mapping keys) are evaluated at run time;
    /// capture names are bindings, not uses.
    fn validate_pattern(&mut self, session: &mut SessionInfo<'_>, pattern: &Pattern) {
        match pattern {
            Pattern::MatchValue(value) => self.validate_type_checking_only_expr(session, &value.value, &value.range.start()),
            Pattern::MatchSingleton(_) | Pattern::MatchStar(_) => {},
            Pattern::MatchSequence(sequence) => {
                for pattern in sequence.patterns.iter() {
                    self.validate_pattern(session, pattern);
                }
            },
            Pattern::MatchMapping(mapping) => {
                for key in mapping.keys.iter() {
                    self.validate_type_checking_only_expr(session, key, &key.start());
                }
                for pattern in mapping.patterns.iter() {
                    self.validate_pattern(session, pattern);
                }
            },
            Pattern::MatchClass(class) => {
                self.validate_type_checking_only_expr(session, &class.cls, &class.cls.start());
                for pattern in class.arguments.patterns.iter() {
                    self.validate_pattern(session, pattern);
                }
                for keyword in class.arguments.keywords.iter() {
                    self.validate_pattern(session, &keyword.pattern);
                }
            },
            Pattern::MatchAs(as_pattern) => {
                if let Some(pattern) = as_pattern.pattern.as_ref() {
                    self.validate_pattern(session, pattern);
                }
            },
            Pattern::MatchOr(or_pattern) => {
                for pattern in or_pattern.patterns.iter() {
                    self.validate_pattern(session, pattern);
                }
            },
        }
    }

    fn visit_raise(&mut self, session: &mut SessionInfo<'_>, stmt_raise: &StmtRaise) {
        if let Some(exc) = stmt_raise.exc.as_ref() {
            self.validate_expr(session, exc, &stmt_raise.range.start());
        }
        if let Some(cause) = stmt_raise.cause.as_ref() {
            self.validate_type_checking_only_expr(session, cause, &stmt_raise.range.start());
        }
    }

    fn visit_assert(&mut self, session: &mut SessionInfo<'_>, stmt_assert: &StmtAssert) {
        self.validate_expr(session, &stmt_assert.test, &stmt_assert.range.start());
        if let Some(msg) = stmt_assert.msg.as_ref() {
            self.validate_expr(session, msg, &stmt_assert.range.start());
        }
    }
}

/// The literals given to `has_group`.
#[derive(Default)]
struct AskedGroups<'a> {
    groups: Vec<&'a ExprStringLiteral>,
}

impl<'a> Visitor<'a> for AskedGroups<'a> {
    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::Call(call) = expr
            && matches!(&*call.func, Expr::Attribute(method) if method.attr.as_str() == "has_group")
            && let [Expr::StringLiteral(group)] = &call.arguments.args[..]
        {
            self.groups.push(group);
        }
        walk_expr(self, expr);
    }
}

/// The names that Python 3 has not any more.
const PYTHON_2_NAMES: &[&str] = &[
    "unicode", "basestring", "long", "xrange", "unichr", "raw_input", "reduce", "file", "cmp", "execfile", "reload", "buffer",
    "StandardError", "apply", "intern", "coerce",
];

/// Whether Python gives the name to every file.
fn is_builtin_name(session: &SessionInfo, name: &str) -> bool {
    const OF_MODULE: &[&str] = &[
        "__name__", "__file__", "__doc__", "__package__", "__path__", "__spec__", "__loader__", "__builtins__", "__class__",
        "__annotations__", "__module__", "__qualname__", "__dict__", "__debug__", "__cached__", "WindowsError", "reveal_type",
    ];
    // (when they are not found, no name is told)
    OF_MODULE.contains(&name)
        || session.sync_odoo.get_symbol("", (&["builtins"], &[]), u32::MAX).first()
            // (the names that the stub of the builtins imports for itself are none)
            .is_none_or(|&builtins| session.st().get_symbol(builtins, (&[] as &[&str], &[name]), u32::MAX).iter().any(|symbol| {
                !matches!(symbol, SymbolKey::Variable(variable) if session.st()[*variable].is_import_variable)
            }))
}
