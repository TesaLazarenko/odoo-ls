use ruff_python_ast::{
    Alias, AnyRootNodeRef, BoolOp, Expr, ExprBoolOp, ExprIf, ExprNamed, FStringPartRef, Identifier, Parameters,
    Pattern, Stmt, StmtAnnAssign, StmtAssign, StmtClassDef, StmtFor, StmtFunctionDef, StmtIf,
    StmtMatch, StmtTry, StmtWhile, StmtWith,
};
use ruff_python_trivia::{textwrap::dedent, PythonWhitespace};
use ruff_text_size::{Ranged, TextRange, TextSize};
use slotmap::Key;
use std::collections::BTreeSet;
use std::vec;
use tracing::{trace, warn};

use crate::core::converted_files;
use crate::core::dynamic_xml_ids::{DynamicSource, DynamicXmlIds};
use crate::constants::{
    BuildStatus, BuildSteps, COMPREHENSION_NAME, DEBUG_STEPS, DEBUG_STEPS_ONLY_INTERNAL, DiagnosticSource, LAMBDA_NAME, OYarn, SymType
};
use crate::core::build_scheduler::BuildScheduler;
use crate::core::entry_point::EntryPointKey;
use crate::core::diagnostics::Diag;
use crate::core::evaluation::{Evaluation, EvaluationValue};
use crate::core::file_mgr::FileInfoKey;
use crate::core::import_resolver::resolve_import_stmt;
use crate::core::python_arch_builder_hooks::PythonArchBuilderHooks;
use crate::core::python_utils;
use crate::core::static_condition::{
    StaticTarget, TypingAliasKind, TypingAliases, TypingLocalBinding, TypingScope, TypingScopeKind,
    type_checking_branch_resolved,
};
use crate::core::symbols::ClassSymbol;
use crate::core::symbols::symbol_keys::ClassKey;
use crate::core::symbols::symbol_table_impl::MemberCache;
use crate::core::symbols::storage::variable_symbol::VariableSymbol;
use crate::utils::{HashMap, HashSet};
use crate::core::test_guards;
use crate::core::type_narrowing::{self, loop_exit_anchor, match_narrowing_checks, narrowing_anchor_after, narrowing_range, Ending, IsinstanceCheck};
use crate::core::symbols::Buildable;
use crate::core::symbols::symbol_keys::{FunctionKey, PythonBuildableSymbolKey, SourceFileKey, SymbolKey, Wk, VariableKey};
use crate::core::symbols::storage::SymbolTable;
use crate::threads::SessionInfo;
use crate::oyarn;

use super::evaluation::{EvaluationSymbolPtr, EvaluationSymbolWeak};
use super::file_mgr::{combine_noqa_info, FileInfo, FileMgr};
use super::import_resolver::ImportResult;
use super::odoo::SyncOdoo;
use super::python_utils::AssignTargetType;
use super::symbols::function_symbol::{Argument, ArgumentType};
use super::symbols::ModuleSymbol;
use super::symbols::symbol_mgr::SectionIndex;

#[derive(Debug)]
pub struct PythonArchBuilder {
    entry_point: EntryPointKey,
    file: SourceFileKey,
    file_mode: bool,
    current_step: BuildSteps,
    sym_stack: Vec<SymbolKey>,
    __all_symbols_to_add: Vec<(String, TextRange)>,
    diagnostics: Vec<Diag>,
    file_info: FileInfoKey,
    /// Per enclosing loop, its scope and the sections a `break` leaves it from
    break_sections: Vec<(SymbolKey, Vec<SectionIndex>)>,
    /// The attributes narrowed in each scope so far (`self.x` after `isinstance(self.x, T)`)
    narrowed_paths: HashMap<SymbolKey, Vec<String>>,
    /// The sections a `continue` leaves from, for each loop being built: they reach the next iteration, and so the
    /// normal exit of the loop, as its last section does.
    continue_sections: Vec<(SymbolKey, Vec<SectionIndex>)>,
    /// The sections that leave each `try` being built.
    leave_sections: Vec<LeaveSections>,
    /// How many `:=` were visited.
    named_exprs: usize,
    /// How many narrowing variables (a check, a reset, an augmented assignment) were created.
    narrowings: std::cell::Cell<usize>,
    /// The target of an assignment is visited.
    in_target: bool,
    /// Imports and shadows of `typing`/`typing_extensions` and `TYPE_CHECKING` in nested scopes. The module scope is
    /// stored on the file symbol.
    typing_scopes: Vec<TypingScope>,
    /// The module's final typing aliases, used by the bodies of functions (which run after the module is loaded).
    module_final_typing_aliases: Option<TypingAliases>,
    /// Nesting depth of `if TYPE_CHECKING:` branches: bindings there are not runtime declarations.
    type_checking_depth: usize,
    /// `global` names declared in each function being built.
    declared_globals: HashMap<SymbolKey, HashSet<String>>,
    /// `nonlocal` names declared in each function being built.
    declared_nonlocals: HashMap<SymbolKey, HashSet<String>>,
}

/// The typing-alias state of the file and of the lexical scopes being built.
#[derive(Clone, Debug)]
struct TypingState {
    aliases: TypingAliases,
    scopes: Vec<TypingScope>,
}

/// The sections a `raise` and a `return` leave a part of a `try` from.
#[derive(Debug)]
struct LeaveSections {
    scope: SymbolKey,
    raises: Vec<SectionIndex>,
    returns: Vec<SectionIndex>,
}

impl PythonArchBuilder {
    pub fn new(symbol_table: &SymbolTable, entry_point: EntryPointKey, symbol: PythonBuildableSymbolKey) -> Option<Self> {
        let file = symbol_table.get_file(symbol.into()).unwrap();
        let file_mode = SymbolKey::from(symbol) == SymbolKey::from(file);

        Some(PythonArchBuilder {
            entry_point,
            file,
            file_mode,
            current_step: if file_mode {BuildSteps::ARCH} else {BuildSteps::VALIDATION},
            sym_stack: vec![symbol.into()],
            __all_symbols_to_add: Vec::new(),
            diagnostics: vec![],
            // It always gets set during the load_arch call
            file_info: FileInfoKey::null(),
            break_sections: vec![],
            narrowed_paths: HashMap::default(),
            continue_sections: vec![],
            leave_sections: vec![],
            named_exprs: 0,
            narrowings: std::cell::Cell::new(0),
            in_target: false,
            typing_scopes: vec![],
            module_final_typing_aliases: None,
            type_checking_depth: 0,
            declared_globals: HashMap::default(),
            declared_nonlocals: HashMap::default(),
        })
    }

    pub fn load_arch(&mut self, session: &mut SessionInfo) {
        // symbols change during the build: member lookups can not be cached
        let member_cache = MemberCache::suspend(session);
        self.load_arch_impl(session);
        MemberCache::resume(session, member_cache);
    }

    fn load_arch_impl(&mut self, session: &mut SessionInfo) {
        let symbol = self.sym_stack[0];
        if !session.st().ready_for_step(symbol.unwrap_buildable_key(), BuildSteps::ARCH) {
            return;
        }
        if DEBUG_STEPS && (!DEBUG_STEPS_ONLY_INTERNAL || !session.st().is_external(symbol)) {
            trace!("ARCH       - PYTHON {} - {}", session.st().path(self.file), session.st().name(symbol));
        }
        session.st_mut().set_build_status(symbol.unwrap_buildable_key(), BuildSteps::ARCH, BuildStatus::IN_PROGRESS);
        let path = session.st().file_path(self.file).to_string();
        if self.file_mode {
            session.st_mut().note_arch_order(&path);
            SymbolTable::unload_content(session, symbol);
            session.st_mut().runtime_fields.clear_calls(self.file);
            let in_workspace = session.st().parent(self.file)
                .is_some_and(|parent| session.st().in_workspace(parent)) ||
                SyncOdoo::is_in_workspace_or_entry(session, &path);
            session.st_mut().set_in_workspace(self.file.into(), in_workspace);
        }
        if let SymbolKey::Module(m) = symbol  {
            let odoo_addons = session.st()[m].parent();
            ModuleSymbol::load_module_arch(m, session, odoo_addons);
        }
        let (file_info_key, _) = FileMgr::get_or_recreate_file_info(session, self.file);
        // Also for a function (not file mode): its body is read from the file's AST,
        // which may have been evicted from the AST cache.
        if !session.file_mgr()[file_info_key].file_info_ast.ast.is_built() {
            FileInfo::prepare_ast(session, file_info_key);
        }
        self.file_info = file_info_key;
        // a copy built for another entry shares the FileInfo of its path: only the file's own entry writes it
        let is_copy = self.file_mode && SyncOdoo::is_entry_copy(session, self.file);
        if self.file_mode && !is_copy {
            //diagnostics for functions are stored directly on funcs
            session.file_mgr_mut()[file_info_key].replace_diagnostics(DiagnosticSource::PY_ARCH, self.diagnostics.clone());
        }
        let file_noqa = if self.file_mode {
             session.file_mgr()[file_info_key].noqas_blocs.get(&0).cloned()
        } else {
            None
        };
        if let Some(py_ast) = session.file_mgr()[file_info_key].file_info_ast.ast.as_py_ast().cloned() {
            let initial_text_hash = session.file_mgr()[file_info_key].file_info_ast.text_hash;
            let ast = if self.file_mode {
                py_ast.get_stmts()
            } else {
                //  If the file has been re-parsed since, those indexes address another tree.
                if initial_text_hash != session.st().get_processed_text_hash(self.file) {
                    session.st_mut().set_build_status(symbol.unwrap_buildable_key(), BuildSteps::ARCH, BuildStatus::INVALID);
                    return;
                }
                let f = self.sym_stack[0].unwrap_function_key();
                let ast_index = session.st()[f].node_index.load();
                if ast_index.as_u32().is_some() {
                    let func = py_ast.get_by_index(ast_index);
                    match func {
                        AnyRootNodeRef::Stmt(Stmt::FunctionDef(func_stmt)) => {
                            func_stmt.body.as_slice()
                        },
                        _ => panic!("Expected function definition")
                    }
                } else {
                    //if ast_index is empty, this is because the function has been added manually and do not belong to the ast. Skip it's building
                    &[]
                }
            };
            if self.file_mode {
                let future_annotations = ast.iter().any(|stmt| {
                    matches!(
                        stmt,
                        Stmt::ImportFrom(import_from)
                            if import_from.level == 0
                                && import_from.module.as_ref().is_some_and(|module| module.as_str() == "__future__")
                                && import_from.names.iter().any(|alias| alias.name.as_str() == "annotations")
                    )
                });
                session.st_mut().set_future_annotations(self.file, future_annotations);
                let source = DynamicSource {
                    own: PythonArchBuilder::created_xml_ids(session, self.file, ast),
                    files: PythonArchBuilder::converted_files(session, self.file, ast),
                };
                let path = session.st().file_path(self.file).to_string();
                DynamicXmlIds::set(session, &path, source);
            }
            let old_stack_noqa = session.noqas_stack.clone();
            session.noqas_stack.clear();
            let old_noqa = if self.file_mode {
                if let Some(file_noqa) = file_noqa {
                    session.noqas_stack.push(file_noqa);
                }
                let new_noqa = combine_noqa_info(&session.noqas_stack);
                session.st_mut().set_noqas(symbol, new_noqa.clone()); //only set for file, functions are set in visit_func_def
                let old = session.current_noqa.clone();
                session.current_noqa = new_noqa;
                session.st_mut().set_processed_text_hash(self.file, initial_text_hash);
                old
            } else {
                let noqas = session.st().get_noqas(symbol);
                session.noqas_stack.push(noqas.clone());
                let old = session.current_noqa.clone();
                session.current_noqa = noqas;
                old
            };
            let standalone_module_aliases = if self.file_mode { None } else { session.st().typing_aliases(self.file).cloned() };
            let function_for_typing_scope = if self.file_mode {
                // Functions run after the module is loaded: their bodies see the final module aliases, while
                // top-level code (and classes defined there) sees the aliases as the statements are reached.
                // Imported `TYPE_CHECKING` re-exports are resolved statically from the source AST: no import is
                // resolved or built while computing the aliases.
                let file_path = session.st().file_path(self.file).to_string();
                let resolver = StaticTypingResolver::new(&*session);
                self.module_final_typing_aliases = Some(collect_module_typing_aliases_with_resolver(
                    ast,
                    StaticTarget::of(session.sync_odoo),
                    Some(file_path),
                    Some(&resolver),
                ));
                None
            } else {
                let f = self.sym_stack[0].unwrap_function_key();
                // Methods rebuilt alone recover the lexical scopes of the functions enclosing their class.
                self.module_final_typing_aliases = standalone_module_aliases.clone();
                self.typing_scopes = enclosing_typing_scopes(session.st(), f);
                self.type_checking_depth = usize::from(is_in_type_checking_only_scope(session.st(), SymbolKey::Function(f)));
                let table = session.st();
                let parameters: Vec<String> = table[f]
                    .args
                    .iter()
                    .filter_map(|arg| arg.symbol.upgrade(table))
                    .map(|variable| table[variable].name.to_string())
                    .collect();
                self.push_typing_scope_for_function(session, f, parameters, ast);
                Some(f)
            };
            self.visit_node(session, ast);
            if let Some(f) = function_for_typing_scope {
                self.pop_typing_scope_for_function(session, f);
                // Building a function alone must not change the module aliases stored for the file.
                if let Some(aliases) = standalone_module_aliases {
                    session.st_mut().set_typing_aliases(self.file, aliases);
                }
            }
            session.current_noqa = old_noqa;
            session.noqas_stack = old_stack_noqa;
            self._resolve_all_symbols(session);
            session.st_mut().set_build_status(self.sym_stack[0].unwrap_buildable_key(), BuildSteps::ARCH, BuildStatus::DONE);
            if self.file_mode {
                BuildScheduler::queue(session, self.sym_stack[0].unwrap_buildable_key());
            }
        } else if self.file_mode {
            session.st_mut().set_build_status(self.sym_stack[0].unwrap_buildable_key(), BuildSteps::ARCH, BuildStatus::DONE);
            if matches!(symbol, SymbolKey::Module(_)) {
                //even if there is no __init__.py, we need to go to rebuild_arch and validation to validate the manifest
                BuildScheduler::queue(session, self.sym_stack[0].unwrap_buildable_key());
            } else if !is_copy {
                FileInfo::publish_diagnostics(session, file_info_key);
            }
        } else {
            session.st_mut().set_build_status(self.sym_stack[0].unwrap_buildable_key(), BuildSteps::ARCH, BuildStatus::INVALID)
        }
        if self.file_mode {
            PythonArchBuilderHooks::on_file_done(session, self.file);
        }
    }

    /// A file of a module that creates XML ids itself: those of the records of `ir.model.data` it creates, and with
    /// `ir.model.data._update_xmlids` (as the demo data of `point_of_sale` does) the XML ids of the module it spells
    /// (`'module.id'`). They may exist once the module is installed, without being declared in its data.
    fn created_xml_ids(session: &SessionInfo, file: SourceFileKey, stmts: &[Stmt]) -> HashSet<OYarn> {
        use ruff_python_ast::visitor::{self, Visitor};
        let Some(module) = session.st().find_module(SymbolKey::from(file)) else {
            return HashSet::default();
        };
        let path = session.st().file_path(file).to_string();
        let (updates, creates) = session
            .file_mgr()
            .get_file_info(&path)
            .and_then(|info| {
                session.file_mgr()[info].text_document().map(|td| {
                    (
                        td.contents().contains("_update_xmlids"),
                        td.contents().contains("ir.model.data"),
                    )
                })
            })
            .unwrap_or_default();
        if !updates && !creates {
            return HashSet::default();
        }
        struct Ids {
            /// Of the module, when its spelled ids are taken.
            prefix: Option<String>,
            ids: Vec<String>,
        }
        impl Ids {
            fn add(&mut self, values: &Expr) {
                match values {
                    Expr::List(list) => list.elts.iter().for_each(|values| self.add(values)),
                    Expr::Dict(dict) => {
                        let value = |name: &str| {
                            dict.items
                                .iter()
                                .find_map(|item| match (item.key.as_ref(), &item.value) {
                                    (Some(Expr::StringLiteral(key)), Expr::StringLiteral(value))
                                        if key.value.to_str() == name =>
                                    {
                                        Some(value.value.to_str())
                                    }
                                    _ => None,
                                })
                        };
                        if let (Some(module), Some(name)) = (value("module"), value("name"))
                            && !module.is_empty()
                        {
                            self.ids.push(format!("{module}.{name}"));
                        }
                    }
                    _ => {}
                }
            }
        }
        impl<'a> Visitor<'a> for Ids {
            fn visit_expr(&mut self, expr: &'a Expr) {
                if let Expr::StringLiteral(s) = expr
                    && let Some(prefix) = self.prefix.as_ref()
                {
                    let text = s.value.to_str();
                    if let Some(id) = text.strip_prefix(prefix.as_str())
                        && !id.is_empty()
                        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    {
                        self.ids.push(text.to_string());
                    }
                }
                if let Expr::Call(call) = expr
                    && let Expr::Attribute(attribute) = call.func.as_ref()
                    && attribute.attr.as_str() == "create"
                    && PythonArchBuilder::is_of_model_data(&attribute.value)
                {
                    call.arguments.args.iter().for_each(|values| self.add(values));
                }
                visitor::walk_expr(self, expr);
            }
        }
        let mut ids = Ids {
            prefix: updates.then(|| format!("{}.", session.st()[module].dir_name)),
            ids: vec![],
        };
        for stmt in stmts {
            ids.visit_stmt(stmt);
        }
        ids.ids.iter().map(|id| oyarn!("{}", id)).collect()
    }

    /// `self.env['ir.model.data']`, also followed by `.sudo()` and the like.
    fn is_of_model_data(expr: &Expr) -> bool {
        match expr {
            Expr::Subscript(subscript) => {
                matches!(
                    subscript.slice.as_ref(),
                    Expr::StringLiteral(model) if model.value.to_str() == "ir.model.data"
                )
            }
            Expr::Call(call) => {
                matches!(
                    call.func.as_ref(),
                    Expr::Attribute(attribute) if PythonArchBuilder::is_of_model_data(&attribute.value)
                )
            }
            _ => false,
        }
    }

    /// The data files the code of `file` loads itself (`convert_file`, see `converted_files`): their XML ids exist once
    /// the code ran, without being in the data of the module. Each with the module that names its ids.
    fn converted_files(session: &SessionInfo, file: SourceFileKey, stmts: &[Stmt]) -> Vec<(String, String)> {
        let path = session.st().file_path(file).to_string();
        let converts = session
            .file_mgr()
            .get_file_info(&path)
            .and_then(|info| {
                session.file_mgr()[info]
                    .text_document()
                    .map(|td| td.contents().contains("convert_file"))
            })
            .unwrap_or(false);
        if !converts {
            return vec![];
        }
        converted_files::converted_files(stmts)
            .into_iter()
            .filter_map(|converted| {
                // of the module itself, or from the root of the addons
                let (holder, filename) = match converted.path.split_once('/') {
                    Some((holder, filename)) if converted.rooted || holder == converted.module => (holder, filename),
                    _ if converted.rooted => return None,
                    _ => (converted.module.as_str(), converted.path.as_str()),
                };
                let holder = session
                    .sync_odoo
                    .modules
                    .get(holder)
                    .and_then(|module| module.upgrade(session.st()))?;
                let path = DynamicXmlIds::file_of_module(&session.st()[holder].path, filename);
                Some((converted.module, path))
            })
            .collect()
    }

    fn create_local_symbols_from_import_stmt(&mut self, session: &mut SessionInfo, from_stmt: Option<&Identifier>, name_aliases: &[Alias], level: u32, _range: &TextRange) {
        for import_name in name_aliases {
            if import_name.name.as_str() == "*" {
                // only a module may import it (the body of a method is built with the method alone in the stack)
                if self.sym_stack.len() != 1 || !matches!(self.sym_stack[0].typ(), SymType::FILE | SymType::PACKAGE(_))
                {
                    continue;
                }
                let import_result: ImportResult = resolve_import_stmt(
                    session,
                    *self.sym_stack.last().unwrap(),
                    from_stmt,
                    name_aliases,
                    level,
                    None).remove(0); //we don't need the vector with this call as there will be 1 result.
                if !import_result.found {
                    session.ep_mgr_mut()[self.entry_point].not_found_symbols.insert(self.file);
                    session.st_mut().not_found_paths_mut(self.file).push((self.current_step, import_result.file_tree.clone()));
                    continue;
                }
                let mut all_name_allowed = true;
                let mut name_filter: Vec<OYarn> = vec![];
                for import_symbol in import_result.symbols {
                    // a file loaded again waits in the queue: its names are those of its build, run as Python runs it
                    if let Some(buildable) = import_symbol.as_buildable_symbol_key()
                        && session.st().build_status(buildable, BuildSteps::ARCH) == BuildStatus::PENDING {
                            BuildScheduler::build_arch_in_import_order(session, buildable);
                        }
                    if let Some(all) = session.st().get_content_symbol(import_symbol, "__all__", u32::MAX).symbols.first().copied() {
                        let all_value = SymbolTable::follow_ref(&EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak::new(
                            all, None, false
                        )), session, None, false, true, None, None);
                        if let Some(all_value_first) = all_value.first() {
                            if !all_value_first.is_expired_if_weak(session.st()) {
                                let all_upgraded = all_value_first.upgrade_weak(session.st());
                                if let Some(all_upgraded_unwrapped) = all_upgraded {
                                    let evaluations = session.st().evaluations(all_upgraded_unwrapped);
                                    if let Some(evals) = evaluations && evals.len() == 1 {
                                        let value = &evals[0].value;
                                        if value.is_some() {
                                            let (nf, parse_error) = self.extract_all_symbol_eval_values(&value.as_ref());
                                            if parse_error {
                                                warn!("error during parsing __all__ import in file {}", session.st().paths(import_symbol)[0] )
                                            }
                                            name_filter = nf;
                                            all_name_allowed = false;
                                        } else {
                                            warn!("invalid __all__ import in file {} - no value found", session.st().paths(import_symbol)[0])
                                        }
                                    } else {
                                        warn!("invalid __all__ import in file {} - multiple evaluation found", session.st().paths(import_symbol)[0])
                                    }
                                } else {
                                    warn!("invalid __all__ import in file {} - localizedSymbol not found", session.st().paths(import_symbol)[0])
                                }
                            } else {
                                warn!("invalid __all__ import in file {} - expired symbol", session.st().paths(import_symbol)[0])
                            }
                        } else {
                            warn!("invalid __all__ import in file {} - no symbol found", session.st().paths(import_symbol)[0])
                        }
                    }
                    if !matches!(import_symbol, SymbolKey::Compiled(_) | SymbolKey::DiskDir(_) | SymbolKey::Root(_) | SymbolKey::Namespace(_)) // DISK_DIR does not have iter_symbols and is a symptom of unresolved dirs in custom EPs
                    && *self.sym_stack.last().unwrap() != import_symbol { /*We have to check that the imported symbol is not the current one. It can
                        happen for example in a .pyi that is importing the .pyd file with the same name. As both exists, odools will try to import the pyi a second time in the same file,
                        and so create a borrow error here
                        */
                        let from_typing_star = level == 0
                            && from_stmt.is_some_and(|module| matches!(module.as_str(), "typing" | "typing_extensions"));
                        let source_typing_aliases = if from_typing_star {
                            None
                        } else {
                            let source_file = session.st().get_file(import_symbol);
                            if let Some(source_file) = source_file {
                                // What a star import binds as a typing alias depends on the source module's final
                                // aliases: rebuild this file's ARCH when they can change. Not while the source is
                                // being built by this import (`a` and `b` importing each other with `*`): an ARCH
                                // dependency would form a cycle and change the import order of the rebuild.
                                let source_building = SymbolKey::from(source_file)
                                    .as_buildable_symbol_key()
                                    .is_some_and(|buildable| session.st().build_status(buildable, BuildSteps::ARCH) == BuildStatus::IN_PROGRESS);
                                if !source_building {
                                    session.st_mut().add_dependency(self.file, source_file, BuildSteps::ARCH, BuildSteps::ARCH);
                                }
                            }
                            source_file.and_then(|file| session.st().typing_aliases(file).cloned())
                        };
                        let mut import_variables_to_create = vec![];
                        for (name, loc_syms) in session.st().iter_symbols(import_symbol) {
                            // the type parameters of a `type` statement are no names of the module
                            let st = session.st();
                            if loc_syms
                                .values()
                                .flatten()
                                .all(|symbol| matches!(symbol, SymbolKey::Variable(v) if st[*v].is_type_param))
                            {
                                continue;
                            }
                            if (all_name_allowed && !name.contains('.')) || name_filter.contains(name) {
                                let evaluations = Evaluation::from_sections(session.st(), import_symbol, loc_syms);
                                import_variables_to_create.push((name.clone(), evaluations));
                            }
                        }
                        for (name, evaluations) in import_variables_to_create {
                            // the first value gives the file the current one depends on; a name with no value at the
                            // end of the module (only assigned in branches that raise, as `msg` in numpy's
                            // `__init__`) has none, and is still a name of the module: its variable is made empty
                            if let Some(first) = evaluations.first() {
                                let evaluated_type = first
                                    .symbol
                                    .get_symbol_as_weak(session, None, &mut self.diagnostics, None)
                                    .weak;
                                if let Some(evaluated_type) = evaluated_type.upgrade(session.st()) {
                                    let evaluated_type_file = session.st().get_file(evaluated_type).unwrap();
                                    if !(self.file == evaluated_type_file) {
                                        session.st_mut().add_dependency(
                                            self.file,
                                            evaluated_type_file,
                                            self.current_step,
                                            BuildSteps::ARCH,
                                        );
                                    }
                                }
                            }
                            let scope = *self.sym_stack.last().unwrap();
                            let variable_key = session.st_mut().add_new_variable(scope, &name, import_result.range);
                            let variable = &mut session.st_mut()[variable_key];
                            variable.is_import_variable = true;
                            variable.evaluations = evaluations;
                            let typing_kind = if from_typing_star {
                                (name.as_str() == "TYPE_CHECKING").then_some(TypingAliasKind::TypeChecking)
                            } else if let Some(aliases) = source_typing_aliases.as_ref() {
                                aliases.imported_kind(name.as_str())
                            } else {
                                ((from_stmt.is_some() || level > 0) && name.as_str() == "TYPE_CHECKING")
                                    .then_some(TypingAliasKind::TypeChecking)
                            };
                            self.on_binding(session, scope, &name, typing_kind);
                        }
                    }
                }
            } else {
                let var_name = if let Some(asname) = &import_name.asname {
                    asname.as_str()
                } else {
                    import_name.name.split(".").next().unwrap()
                };
                let scope = *self.sym_stack.last().unwrap();
                let variable_key = session.st_mut().add_new_variable(scope, var_name, import_name.range);
                session.st_mut()[variable_key].is_import_variable = true;
                let typing_kind = typing_import_kind_for_alias(session, self.file, from_stmt, level, import_name);
                self.on_binding(session, scope, var_name, typing_kind);
            }
        }
    }

    fn visit_node(&mut self, session: &mut SessionInfo, nodes: &[Stmt]) {
        for stmt in nodes.iter() {
            match stmt {
                Stmt::Import(import_stmt) => {
                    self.create_local_symbols_from_import_stmt(session, None, &import_stmt.names, 0, &import_stmt.range);
                },
                Stmt::ImportFrom(import_from_stmt) => {
                    if import_from_stmt.module.is_none() && import_from_stmt.level == 0 {
                        continue;
                    }
                    self.create_local_symbols_from_import_stmt(session, import_from_stmt.module.as_ref(), &import_from_stmt.names, import_from_stmt.level, &import_from_stmt.range)
                },
                Stmt::AnnAssign(ann_assign_stmt) => {
                    self._visit_ann_assign(session, ann_assign_stmt);
                },
                Stmt::Assign(assign_stmt) => {
                    self._visit_assign(session, assign_stmt);
                },
                Stmt::FunctionDef(function_def_stmt) => {
                    self.visit_func_def(session, function_def_stmt);
                },
                Stmt::ClassDef(class_def_stmt) => {
                    self.visit_class_def(session, class_def_stmt);
                },
                Stmt::If(if_stmt) => {
                    self.visit_if(session, if_stmt);
                },
                Stmt::Try(try_stmt) => {
                    self.visit_try(session, try_stmt);
                },
                Stmt::For(for_stmt) => {
                    self.visit_for(session, for_stmt);
                },
                Stmt::With(with_stmt) => {
                    self.visit_with(session, with_stmt);
                },
                Stmt::Match(match_stmt) => {
                    self.visit_match(session, match_stmt);
                },
                Stmt::While(while_stmt) => {
                    self.visit_while(session, while_stmt);
                },
                Stmt::Expr(stmt_expression) => {
                    if self.file_mode && let Expr::Call(call) = stmt_expression.value.as_ref() {
                        session.st_mut().runtime_fields.note_call(self.file, &self.sym_stack, call);
                    }
                    self.visit_expr(session, &stmt_expression.value);
                },
                Stmt::Return(return_stmt) => {
                    if let Some(value) = return_stmt.value.as_ref() {
                        self.visit_expr(session, value);
                    }
                    self.leave_try(session, |leaving| &mut leaving.returns);
                },
                Stmt::Assert(assert_stmt) => {
                    self.visit_expr(session, &assert_stmt.test);
                    if let Some(message) = assert_stmt.msg.as_ref() {
                        // evaluated when the code after it is not reached
                        let scope = *self.sym_stack.last().unwrap();
                        let before = session.st().as_symbol_mgr(scope).get_last_index();
                        let branches = type_narrowing::branches(message);
                        if branches {
                            session
                                .st_mut()
                                .as_mut_symbol_mgr(scope)
                                .add_section(message.range().start(), Some(SectionIndex::INDEX(before)));
                        }
                        self.visit_expr(session, message);
                        if branches {
                            self.end_narrowings(session, || type_narrowing::expr_endings(message));
                            session.st_mut().as_mut_symbol_mgr(scope).add_section(
                                narrowing_anchor_after(assert_stmt.range().end()),
                                Some(SectionIndex::INDEX(before)),
                            );
                        }
                    }
                    // `assert isinstance(x, T)` narrows the rest of the current block
                    let scope = *self.sym_stack.last().unwrap();
                    let anchor = narrowing_anchor_after(assert_stmt.range().end());
                    self.end_narrowings(session, || type_narrowing::expr_endings(&assert_stmt.test));
                    self.declare_narrowing_at(session, scope, &assert_stmt.test, anchor, None, false);
                    self.end_narrowings_of_tests(session, &[&assert_stmt.test], false, anchor);
                },
                Stmt::AugAssign(aug_assign_stmt) => {
                    self.in_target = true;
                    self.visit_expr(session, &aug_assign_stmt.target);
                    self.in_target = false;
                    self.visit_expr(session, &aug_assign_stmt.value);
                    self.extend_all(session, aug_assign_stmt);
                    self.declare_augmented(session, aug_assign_stmt);
                    if let Expr::Name(name) = aug_assign_stmt.target.as_ref() {
                        let scope = *self.sym_stack.last().unwrap();
                        // An augmented assignment reads the binding before replacing it: it shadows a typing alias
                        // but does not define a runtime declaration for a `global`/`nonlocal` name.
                        self.bind_typing_name(session, scope, &name.id, None);
                    }
                }
                Stmt::Delete(stmt_delete) => {
                    let scope = *self.sym_stack.last().unwrap();
                    for del_target_expr in stmt_delete.targets.iter() {
                        self.visit_expr(session, del_target_expr);
                        let mut names = vec![];
                        python_utils::target_names(del_target_expr, &mut names);
                        for name in names {
                            self.bind_typing_name(session, scope, &name.id, None);
                        }
                    }
                },
                Stmt::TypeAlias(stmt_type_alias) => {
                    // both the bounds and the value of a type alias are evaluated lazily (PEP 695)
                    session.st_mut().add_lazy_type_range(self.file, stmt_type_alias.value.range());
                    if let Some(type_params) = stmt_type_alias.type_params.as_deref() {
                        session.st_mut().add_lazy_type_range(self.file, type_params.range());
                    }
                    // its type parameters are names of the statement only (`type Pair[T] = tuple[T, T]`)
                    if let Some(type_params) = stmt_type_alias.type_params.as_deref() {
                        let scope = *self.sym_stack.last().unwrap();
                        for name in crate::features::ast_utils::AstUtils::type_param_identifiers(type_params) {
                            let variable = session.st_mut().add_new_variable(scope, name.as_str(), name.range);
                            session.st_mut()[variable].is_type_param = true;
                            let visibility = session.st_mut()[variable].visibility_mut();
                            visibility.from = Some(stmt_type_alias.range.start());
                            visibility.until = Some(stmt_type_alias.range.end());
                        }
                    }
                    self.visit_expr(session, &stmt_type_alias.value);
                    // `type Name = value` binds the name, as `Name = value` would
                    if let Expr::Name(name) = stmt_type_alias.name.as_ref() {
                        let scope = *self.sym_stack.last().unwrap();
                        let variable =
                            session
                                .st_mut()
                                .add_new_variable(scope, &name.id, name.range);
                        session.st_mut()[variable].bound_at = Some(stmt_type_alias.range.end());
                        self.on_binding(session, scope, &name.id, None);
                    }
                },
                Stmt::Raise(stmt_raise) => {
                    if let Some(stmt_exc) = stmt_raise.exc.as_ref() { self.visit_expr(session, stmt_exc) }
                    if let Some(stmt_cause) = stmt_raise.cause.as_ref() { self.visit_expr(session, stmt_cause) }
                    self.leave_try(session, |leaving| &mut leaving.raises);
                },
                Stmt::Global(stmt_global) => {
                    let scope = *self.sym_stack.last().unwrap();
                    let names = self.declared_globals.entry(scope).or_default();
                    for name in stmt_global.names.iter() {
                        names.insert(name.id.to_string());
                    }
                    let declared: Vec<String> = stmt_global.names.iter().map(|name| name.id.to_string()).collect();
                    self.declare_in_typing_scope(scope, &declared, true);
                },
                Stmt::Nonlocal(stmt_nonlocal) => {
                    let scope = *self.sym_stack.last().unwrap();
                    let names = self.declared_nonlocals.entry(scope).or_default();
                    for name in stmt_nonlocal.names.iter() {
                        names.insert(name.id.to_string());
                    }
                    let declared: Vec<String> = stmt_nonlocal.names.iter().map(|name| name.id.to_string()).collect();
                    self.declare_in_typing_scope(scope, &declared, false);
                },
                Stmt::Break(_) => {
                    // A `break` in a nested scope is invalid Python, and its sections would not
                    // be the loop's to merge
                    let scope = *self.sym_stack.last().unwrap();
                    let section = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());
                    if let Some((loop_scope, breaks)) = self.break_sections.last_mut()
                        && *loop_scope == scope {
                            breaks.push(section);
                        }
                },
                Stmt::Continue(_) => {
                    let scope = *self.sym_stack.last().unwrap();
                    let section = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());
                    if let Some((loop_scope, continues)) = self.continue_sections.last_mut()
                        && *loop_scope == scope {
                            continues.push(section);
                        }
                },
                Stmt::Pass(_) => {},
                Stmt::IpyEscapeCommand(_) => {},
            }
            // the other statements do it where they are visited, part by part
            if !matches!(
                stmt,
                Stmt::If(_)
                    | Stmt::Try(_)
                    | Stmt::For(_)
                    | Stmt::With(_)
                    | Stmt::Match(_)
                    | Stmt::While(_)
                    | Stmt::Assert(_)
            ) {
                self.end_narrowings(session, || type_narrowing::stmt_endings(stmt));
            }
        }
    }

    /// Ends the narrowings of attributes (`self.x`) of the current scope that `endings` end, each at its position.
    fn end_narrowings<'e>(&self, session: &mut SessionInfo, endings: impl FnOnce() -> Vec<Ending<'e>>) {
        let scope = *self.sym_stack.last().unwrap();
        let Some(paths) = self.narrowed_paths.get(&scope) else {
            return;
        };
        let endings = endings();
        for path in paths {
            let positions: BTreeSet<TextSize> = endings
                .iter()
                .filter(|ending| ending.ends(path))
                .map(|ending| ending.at)
                .collect();
            for at in positions {
                self.end_narrowing(session, scope, path, at);
            }
        }
    }

    /// Like `end_narrowings`, all at `anchor`: the start of a loop, the end of a `with`.
    fn end_narrowings_at<'e>(
        &self,
        session: &mut SessionInfo,
        anchor: TextSize,
        endings: impl FnOnce() -> Vec<Ending<'e>>,
    ) {
        self.end_narrowings(session, || {
            endings().into_iter().map(|ending| ending.moved_to(anchor)).collect()
        });
    }

    /// Where a branch of `tests` starts (the last one evaluated to `!want_negated`): the narrowings they end, unless
    /// the last test checks the attribute after that. Their own sections do not all lead here.
    fn end_narrowings_of_tests(
        &self,
        session: &mut SessionInfo,
        tests: &[&Expr],
        want_negated: bool,
        anchor: TextSize,
    ) {
        let scope = *self.sym_stack.last().unwrap();
        let Some(paths) = self.narrowed_paths.get(&scope) else {
            return;
        };
        let Some(last) = tests.last() else { return };
        let position = last.range().start().to_u32();
        let guard = |call: &ruff_python_ast::ExprCall| -> Option<type_narrowing::GuardKind> {
            let function = type_narrowing::callable_function(session, scope, &call.func, position)?;
            let annotation = type_narrowing::function_return_annotation(session, function)?;
            type_narrowing::guard_annotation_payload(&annotation).map(|(kind, _)| kind)
        };
        let checks = match_narrowing_checks(last, want_negated, Some(&guard));
        let endings: Vec<Ending> = tests
            .iter()
            .flat_map(|test| type_narrowing::expr_endings(test))
            .collect();
        for path in paths {
            let mut ends = endings.iter().filter(|ending| ending.ends(path)).peekable();
            if ends.peek().is_none() {
                continue;
            }
            let checked = checks.iter().find(|check| check.target_name == path.as_str());
            // the types of several false checks are excluded together
            if checked.is_some_and(|check| !check.exclude && ends.all(|ending| ending.at <= check.target_range.start()))
            {
                continue;
            }
            self.end_narrowing(session, scope, path, anchor);
        }
    }

    fn end_narrowing(&self, session: &mut SessionInfo, scope: SymbolKey, path: &str, at: TextSize) {
        self.narrowings.set(self.narrowings.get() + 1);
        let reset = session.st_mut().add_new_variable(scope, path, narrowing_range(at));
        session.st_mut()[reset].narrowing_reset = true;
    }

    /// One section per operand, since each is a short-circuit boundary, plus a merge for what
    /// follows. Returns an `and`-chain's last operand section, see `visit_condition`.
    fn visit_bool_op(&mut self, session: &mut SessionInfo, bool_op_expr: &ExprBoolOp) -> Option<SectionIndex> {
        let scope = *self.sym_stack.last().unwrap();
        let mut prev_section = session.st().as_symbol_mgr(scope).get_last_index();
        let mut prev_operand: Option<&Expr> = None;
        let mut last_operand_section = None;
        let mut operand_typing_states: Vec<TypingState> = vec![];
        let operand_negated = matches!(bool_op_expr.op, BoolOp::Or);
        let cond_sections = bool_op_expr.values.iter().map(|expr|{
            // B is only reached once A's outcome is known, so what A implies applies to B
            let narrow_section = prev_operand.and_then(|prev|
                self.declare_narrowing_at(session, scope, prev, expr.range().start(), Some(SectionIndex::INDEX(prev_section)), operand_negated)
            );
            session.st_mut().as_mut_symbol_mgr(scope).add_section(
                expr.range().start(),
                Some(narrow_section.unwrap_or(SectionIndex::INDEX(prev_section)))
            );
            if let Some(prev) = prev_operand {
                self.end_narrowings_of_tests(session, &[prev], operand_negated, expr.range().start());
            }
            self.visit_expr(session, expr);
            operand_typing_states.push(self.snapshot_typing_state(session));
            prev_section = session.st().as_symbol_mgr(scope).get_last_index();
            prev_operand = Some(expr);
            let section = SectionIndex::INDEX(prev_section);
            last_operand_section = Some(section.clone());
            section
        }).collect::<Vec<_>>();
        session.st_mut().as_mut_symbol_mgr(scope).add_section(
            bool_op_expr.range().end() + TextSize::new(1),
            Some(SectionIndex::OR(cond_sections))
        );
        if operand_typing_states.len() > 1 {
            let after = merge_typing_states(&operand_typing_states);
            self.restore_typing_state(session, &after);
        }
        if matches!(bool_op_expr.op, BoolOp::And) { last_operand_section } else { None }
    }

    /// `A if C else B` evaluates C first but reads A, C, B, and sections go in source order. So
    /// the test chains from before the ternary, not from the body that precedes it in the text.
    fn visit_ternary(&mut self, session: &mut SessionInfo, if_expr: &ExprIf) {
        let scope = *self.sym_stack.last().unwrap();
        let prefix_index = session.st().as_symbol_mgr(scope).get_last_index();
        let prefix_section = SectionIndex::INDEX(prefix_index);
        let typing_before = self.snapshot_typing_state(session);
        // The test runs before either branch at run time, though its source comes after the body.
        let mut body_typing_start = typing_before.clone();
        self.shadow_expression_bindings_in_state(session, &if_expr.test, &mut body_typing_start);
        self.restore_typing_state(session, &body_typing_start);

        let narrow_body = self.declare_narrowing_at(session, scope, &if_expr.test, if_expr.body.range().start(), Some(prefix_section.clone()), false);
        session.st_mut().as_mut_symbol_mgr(scope).add_section(if_expr.body.range().start(), narrow_body);
        self.end_narrowings_of_tests(session, &[&if_expr.test], false, if_expr.body.range().start());
        self.visit_expr(session, &if_expr.body);
        let body_section = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());
        let body_typing = self.snapshot_typing_state(session);

        session.st_mut().as_mut_symbol_mgr(scope).add_section(if_expr.test.range().start(), Some(prefix_section));
        self.restore_typing_state(session, &typing_before);
        let visited = self.named_exprs;
        let condition_section = self.visit_condition(session, &if_expr.test);
        // what a `:=` of the test binds is bound in the body
        let bound = if visited < self.named_exprs {
            self.named_exprs_in(session, if_expr.test.range())
        } else {
            vec![]
        };
        if !bound.is_empty() {
            let test_section = condition_section
                .unwrap_or_else(|| SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index()));
            session
                .st_mut()
                .as_mut_symbol_mgr(scope)
                .set_previous_indexes(prefix_index + 1, test_section);
            for symbol in bound {
                session.st_mut()[symbol]
                    .visibility_mut()
                    .also_in
                    .push(if_expr.body.range());
            }
        }

        let narrow_orelse = self.declare_narrowing_at(session, scope, &if_expr.test, if_expr.orelse.range().start(), None, true);
        session.st_mut().as_mut_symbol_mgr(scope).add_section(if_expr.orelse.range().start(), narrow_orelse);
        self.end_narrowings_of_tests(session, &[&if_expr.test], true, if_expr.orelse.range().start());
        self.visit_expr(session, &if_expr.orelse);
        let orelse_section = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());
        let orelse_typing = self.snapshot_typing_state(session);
        let after_typing = merge_typing_states(&[body_typing, orelse_typing]);
        self.restore_typing_state(session, &after_typing);

        session.st_mut().as_mut_symbol_mgr(scope).add_section(
            if_expr.range().end() + TextSize::new(1),
            Some(SectionIndex::OR(vec![body_section, orelse_section]))
        );
    }

    fn visit_expr(&mut self, session: &mut SessionInfo, expr: &Expr){
        match expr {
            Expr::Named(named_expr) =>{
                self.visit_named_expr(session, named_expr);
            },
            Expr::BoolOp(bool_op_expr) => {
                self.visit_bool_op(session, bool_op_expr);
            },
            Expr::BinOp(bin_op_expr) => {
                self.visit_expr(session, &bin_op_expr.left);
                self.visit_expr(session, &bin_op_expr.right);
            },
            Expr::UnaryOp(unary_op_expr) => {
                self.visit_expr(session, &unary_op_expr.operand);
            },
            Expr::If(if_expr) => {
                self.visit_ternary(session, if_expr);
            },
            Expr::Dict(dict_expr) => {
                dict_expr.iter().for_each(
                    |dict_item| {
                        if let Some(dict_key_expr) = dict_item.key.as_ref() { self.visit_expr(session, dict_key_expr) }
                        self.visit_expr(session, &dict_item.value);
                    }
                );
            },
            Expr::Set(expr_set) => {
                expr_set.iter().for_each(
                    |set_el_expr| {
                        self.visit_expr(session, set_el_expr);
                    }
                );
            },
            Expr::ListComp(expr_list_comp) => {
                self.visit_comprehension(
                    session,
                    expr_list_comp.range,
                    &expr_list_comp.generators,
                    &[&expr_list_comp.elt],
                );
            },
            Expr::SetComp(expr_set_comp) => {
                self.visit_comprehension(
                    session,
                    expr_set_comp.range,
                    &expr_set_comp.generators,
                    &[&expr_set_comp.elt],
                );
            },
            Expr::DictComp(expr_dict_comp) => {
                let mut elements: Vec<&Expr> = expr_dict_comp.key.iter().map(|key| key.as_ref()).collect();
                elements.push(&expr_dict_comp.value);
                self.visit_comprehension(session, expr_dict_comp.range, &expr_dict_comp.generators, &elements);
            },
            Expr::Await(expr_await) => {
                self.visit_expr(session, &expr_await.value);
            },
            Expr::Yield(expr_yield) => {
                if let Some(yield_value) = expr_yield.value.as_ref() { self.visit_expr(session, yield_value) }
            },
            Expr::YieldFrom(expr_yield_from) => {
                self.visit_expr(session, &expr_yield_from.value);
            },
            Expr::Compare(expr_compare) => {
                // the left operand too: `(m := f()) is not None` binds `m`
                expr_compare.operands.iter().for_each(|operand| self.visit_expr(session, operand));
            },
            Expr::Call(expr_call) => {
                self.visit_expr(session, &expr_call.func);
                expr_call.arguments.args.iter().for_each(|arg_expr| self.visit_expr(session, arg_expr));
                expr_call.arguments.keywords.iter().for_each(|keyword| self.visit_expr(session, &keyword.value));
            },
            Expr::FString(expr_fstring) => {
                expr_fstring.value.iter().for_each(|fstring_part|{
                    match fstring_part{
                        FStringPartRef::FString(fstr) => {
                            python_utils::interpolated(&fstr.elements)
                                .into_iter()
                                .for_each(|expression| self.visit_expr(session, expression))
                        }
                        FStringPartRef::Literal(_) => {},
                    }
                });
            },
            Expr::TString(expr_tstring) => {
                expr_tstring.value.iter().for_each(|tstring_part|{
                    python_utils::interpolated(&tstring_part.elements).into_iter().for_each(
                        |expression| self.visit_expr(session, expression)
                    );
                });
            },
            Expr::Subscript(expr_subscript) => {
                self.visit_expr(session, &expr_subscript.value);
                self.visit_expr(session, &expr_subscript.slice);
            },
            Expr::List(expr_list) => {
                expr_list.elts.iter().for_each(|elt_expr| self.visit_expr(session, elt_expr));
            },
            Expr::Tuple(expr_tuple) => {
                expr_tuple.elts.iter().for_each(|elt_expr| self.visit_expr(session, elt_expr));
            },
            Expr::Slice(expr_slice) => {
                for bound in [&expr_slice.lower, &expr_slice.upper, &expr_slice.step]
                    .into_iter()
                    .flatten()
                {
                    self.visit_expr(session, bound);
                }
            },
            // Expressions that cannot contained a named expressions are not traversed
            Expr::Lambda(lambda_expr) => {
                for default in lambda_expr
                    .parameters
                    .iter()
                    .flat_map(|parameters| parameters.iter())
                    .filter_map(|parameter| parameter.default())
                {
                    self.visit_expr(session, default);
                }
                let function_key = session.st_mut().add_new_function(
                    *self.sym_stack.last().unwrap(), LAMBDA_NAME, lambda_expr.range, lambda_expr.body.range().start()
                );
                session.st_mut()[function_key].in_target = self.in_target;
                //arch is considered done on the fly
                session.st_mut().set_build_status(function_key.into(), BuildSteps::ARCH, BuildStatus::DONE);
                if let Some(parameters) = &lambda_expr.parameters {
                    PythonArchBuilder::handle_func_args(function_key, session, parameters);
                }
                let mut parameters = lambda_expr.parameters.as_deref().map(parameter_names).unwrap_or_default();
                let mut locals = HashSet::default();
                collect_named_expr_bindings(&lambda_expr.body, &mut locals);
                parameters.extend(locals);
                let scope = self.new_typing_scope(session, TypingScopeKind::Function, SymbolKey::Function(function_key), parameters, HashSet::default(), HashSet::default());
                self.sym_stack.push(function_key.into());
                self.typing_scopes.push(scope);
                self.visit_expr(session, &lambda_expr.body);
                self.end_narrowings(session, || type_narrowing::expr_endings(&lambda_expr.body));
                self.typing_scopes.pop();
                self.sym_stack.pop();
            },
            Expr::Generator(generator_expr) => {
                // lazily evaluated, but its targets are its own names as in the other comprehensions
                self.visit_comprehension(
                    session,
                    generator_expr.range,
                    &generator_expr.generators,
                    &[&generator_expr.elt],
                );
            },
            Expr::StringLiteral(_expr_string_literal) => {},
            Expr::BytesLiteral(_expr_bytes_literal) => {},
            Expr::NumberLiteral(_expr_number_literal) => {},
            Expr::BooleanLiteral(_expr_boolean_literal) => {},
            Expr::NoneLiteral(_expr_none_literal) => {},
            Expr::EllipsisLiteral(_expr_ellipsis_literal) => {},
            Expr::Attribute(expr_attribute) => self.visit_expr(session, &expr_attribute.value),
            Expr::Starred(expr_starred) => self.visit_expr(session, &expr_starred.value),
            Expr::IpyEscapeCommand(_expr_ipy_escape_command) => {},
            Expr::Name(_expr_name) => {},
        }
    }

    fn extract_all_symbol_eval_values(&self, value: &Option<&EvaluationValue>) -> (Vec<OYarn>, bool) {
        let mut parse_error = false;
        let vec: Vec<OYarn> = match value {
            Some(eval) => {
                match eval {
                    EvaluationValue::ANY() => {
                        parse_error = true;
                        vec![]
                    }
                    EvaluationValue::CONSTANT(c) => {
                        match &**c {
                            Expr::StringLiteral(s) => {
                                vec![oyarn!("{}", s.value)]
                            },
                            _ => {parse_error = true; vec![]}
                        }
                    },
                    EvaluationValue::DICT(_d) => {
                        parse_error = true; vec![]
                    },
                    EvaluationValue::LIST(l) => {
                        let mut res = vec![];
                        for v in l.iter() {
                            match v {
                                Expr::StringLiteral(s) => {
                                    res.push(oyarn!("{}", s.value));
                                }
                                _ => {parse_error = true; }
                            }
                        }
                        res
                    },
                    EvaluationValue::TUPLE(t) => {
                        let mut res = vec![];
                        for v in t.iter() {
                            match v {
                                Expr::StringLiteral(s) => {
                                    res.push(oyarn!("{}", s.value));
                                }
                                _ => {parse_error = true; }
                            }
                        }
                        res
                    }
                }
            },
            None => {parse_error = true; vec![]}
        };
        (vec, parse_error)
    }

    fn _visit_ann_assign(&mut self, session: &mut SessionInfo, ann_assign_stmt: &StmtAnnAssign) {
        session.st_mut().add_annotation_range(self.file, ann_assign_stmt.annotation.range());
        let assigns = match ann_assign_stmt.value.as_ref() {
            Some(value) => python_utils::unpack_assign(&[*ann_assign_stmt.target.clone()], Some(&ann_assign_stmt.annotation), Some(value)),
            None => python_utils::unpack_assign(&[*ann_assign_stmt.target.clone()], Some(&ann_assign_stmt.annotation), None)
        };
        // in the order of the text, as sections are
        self.visit_expr(session, &ann_assign_stmt.target);
        let visited = self.named_exprs;
        let narrowed = self.narrowings.get();
        if let Some(value) = ann_assign_stmt.value.as_ref() {
            self.visit_expr(session, value);
        }
        for assign in assigns.iter() { //should only be one
            match assign.target {
                AssignTargetType::Name(ref name_expr) => {
                    if let Some(value) = ann_assign_stmt.value.as_ref() {
                        if visited < self.named_exprs {
                            self.replace_named_exprs(
                                session,
                                &name_expr.id,
                                value.range(),
                                ann_assign_stmt.range.end(),
                            );
                        }
                        // only the narrowings created inside the value lie in its range
                        if narrowed < self.narrowings.get() {
                            self.replace_narrowings(session, &name_expr.id, value.range(), ann_assign_stmt.range.end());
                        }
                    }
                    let scope = *self.sym_stack.last().unwrap();
                    let variable_key = session.sync_odoo.symbol_table.add_new_variable(
                        scope,
                        &name_expr.id,
                        name_expr.range,
                    );
                    session.st_mut()[variable_key].bound_at = Some(ann_assign_stmt.range.end());
                    session.st_mut()[variable_key].annotation_only = ann_assign_stmt.value.is_none();
                    if ann_assign_stmt.value.is_some() {
                        self.on_binding(session, scope, &name_expr.id, None);
                    }
                },
                AssignTargetType::Attribute(ref _attr_expr) => {
                }
            }
        }
    }

    fn _visit_assign(&mut self, session: &mut SessionInfo, assign_stmt: &StmtAssign) {
        let assigns = python_utils::unpack_assign(&assign_stmt.targets, None, Some(&assign_stmt.value));
        let scope = *self.sym_stack.last().unwrap();
        session.st_mut().runtime_fields.note_assignment(self.file, scope, assign_stmt);
        // the scopes of a target (`data[max(len(x) for x in data)] = 1`), in the order of the text, as sections are
        for target in assign_stmt.targets.iter() {
            let visited = self.named_exprs;
            self.in_target = true;
            self.visit_expr(session, target);
            self.in_target = false;
            // the value is evaluated first
            if visited < self.named_exprs {
                for symbol in self.named_exprs_in(session, target.range()) {
                    session.st_mut()[symbol].bound_at = Some(assign_stmt.range.end());
                }
            }
        }
        let visited = self.named_exprs;
        let narrowed = self.narrowings.get();
        self.visit_expr(session, &assign_stmt.value);
        let binds = visited < self.named_exprs;
        // only the narrowings created inside the value lie in its range
        let narrows = narrowed < self.narrowings.get();
        for assign in assigns.iter() {
            match assign.target {
                AssignTargetType::Name(ref name_expr) => {
                    if binds {
                        self.replace_named_exprs(
                            session,
                            &name_expr.id,
                            assign_stmt.value.range(),
                            assign_stmt.range.end(),
                        );
                    }
                    if narrows {
                        self.replace_narrowings(session, &name_expr.id, assign_stmt.value.range(), assign_stmt.range.end());
                    }
                    let scope = *self.sym_stack.last().unwrap();
                    let variable_key = session.st_mut().add_new_variable(scope, &name_expr.id, name_expr.range);
                    // the value is evaluated before the name is bound (`d = Bar() if d is None else d`)
                    session.st_mut()[variable_key].bound_at = Some(assign_stmt.range.end());
                    let variable = &session.st()[variable_key];
                    if self.file_mode && variable.name == "__all__"
                        && let Some(value) = &assign.value
                    {
                        let mut deps = vec![vec![]]; //only arch level
                        let eval = Evaluation::eval_from_ast(session, value, variable.parent(), &assign_stmt.range.start(), false, &mut deps);
                        session.st_mut().insert_dependencies(self.file, &deps, BuildSteps::ARCH);
                        session.st_mut()[variable_key].evaluations = eval.0;
                        self.diagnostics.extend(eval.1);
                        if let Some(evaluation) = session.st()[variable_key].evaluations.first()
                            && session.st().is_external(*self.sym_stack.last().unwrap()) {
                                // external packages often import symbols from compiled files
                                // or with meta programmation like globals["var"] = __get_func().
                                // we don't want to handle that, so just declare __all__ content
                                // as symbols to not raise any error.
                                if let Some(EvaluationValue::LIST(list)) = &evaluation.value {
                                    for item in list.iter() {
                                        if let Expr::StringLiteral(s) = item {
                                            self.__all_symbols_to_add.push((s.value.to_string(), evaluation.range.unwrap()));
                                        }
                                    }
                                }
                            }
                    }
                    self.on_binding(session, scope, &name_expr.id, None);
                },
                AssignTargetType::Attribute(ref _attr_expr) => {
                }
            }
        }
    }

    /// What the `:=` of `range` bind, in the scope.
    fn named_exprs_in(&self, session: &SessionInfo, range: TextRange) -> Vec<VariableKey> {
        let scope = comprehension_free_scope(session, &self.sym_stack);
        session
            .st()
            .all_symbols(scope)
            .into_iter()
            .filter_map(|symbol| match symbol {
                SymbolKey::Variable(v)
                    if session.st()[v].is_named_expr && range.contains_range(session.st()[v].range) =>
                {
                    Some(v)
                }
                _ => None,
            })
            .collect()
    }

    /// The narrowings of `name` by the tests of the ternaries of `value` (`x = x.a if isinstance(x, A) else b`) end
    /// with the assignment of `name` at `end`: they hold in their branches only.
    fn replace_narrowings(&self, session: &mut SessionInfo, name: &str, value: TextRange, end: TextSize) {
        let scope = *self.sym_stack.last().unwrap();
        end_bindings(session, scope, name, value, end, |variable| {
            variable.narrowing_check_range.is_some() || variable.narrowing_reset
        });
    }

    /// A `:=` of `value` that binds `name` does so until the statement binds it, at `end`
    /// (`v = a if (v := b) else c`): they are of other sections, the ways through which lead to it first.
    fn replace_named_exprs(&self, session: &mut SessionInfo, name: &str, value: TextRange, end: TextSize) {
        let scope = comprehension_free_scope(session, &self.sym_stack);
        end_bindings(session, scope, name, value, end, |variable| variable.is_named_expr);
    }

    fn visit_named_expr(&mut self, session: &mut SessionInfo, named_expr: &ExprNamed) {
        let visited = self.named_exprs;
        self.visit_expr(session, &named_expr.value);
        let binds = visited < self.named_exprs;
        self.named_exprs += 1;
        if let Some(name_expr) = named_expr.target.as_name_expr() { // Only handle valid named expressions
            // PEP 572: a `:=` in a comprehension binds in the enclosing scope
            let scope = comprehension_free_scope(session, &self.sym_stack);
            if binds {
                self.replace_named_exprs(session, &name_expr.id, named_expr.value.range(), named_expr.range.end());
            }
            let variable = session
                .st_mut()
                .add_new_variable(scope, &name_expr.id, named_expr.target.range());
            // its value sees the previous binding, what follows in the same statement sees this one
            session.st_mut()[variable].bound_at = Some(named_expr.range.end());
            session.st_mut()[variable].is_named_expr = true;
            self.on_binding(session, scope, &name_expr.id, None);
        }
    }

    /// The scope of a comprehension (or a generator expression): a function `<comprehension>` holding the names of
    /// its `for` targets, in which its elements are built.
    fn visit_comprehension(
        &mut self,
        session: &mut SessionInfo,
        range: TextRange,
        generators: &[ruff_python_ast::Comprehension],
        elements: &[&Expr],
    ) {
        let comprehension = session.st_mut().add_new_function(
            *self.sym_stack.last().unwrap(),
            COMPREHENSION_NAME,
            range,
            range.start(),
        );
        // nothing to build of its own: its names are evaluated by the evaluation of the comprehension
        for step in [BuildSteps::ARCH, BuildSteps::ARCH_EVAL, BuildSteps::VALIDATION] {
            session
                .st_mut()
                .set_build_status(comprehension.into(), step, BuildStatus::DONE);
        }
        let mut names = vec![];
        for generator in generators.iter() {
            python_utils::target_names(&generator.target, &mut names);
        }
        let elements_end = generators.first().map(|generator| generator.target.range().start());
        let target_names: Vec<String> = names.iter().map(|name| name.id.to_string()).collect();
        for name in names {
            let target = session
                .st_mut()
                .add_new_variable(SymbolKey::Function(comprehension), &name.id, name.range);
            if let Some(end) = elements_end {
                session.st_mut()[target]
                    .visibility_mut()
                    .also_in
                    .push(TextRange::up_to(end));
            }
        }
        session.st_mut()[comprehension].enclosing_range = generators.first().map(|generator| generator.iter.range());
        let typing_scope = self.new_typing_scope(session, TypingScopeKind::Function, SymbolKey::Function(comprehension), target_names.clone(), HashSet::default(), HashSet::default());
        self.sym_stack.push(comprehension.into());
        self.typing_scopes.push(typing_scope);
        for element in elements {
            self.visit_expr(session, element);
            self.end_narrowings(session, || type_narrowing::expr_endings(element));
        }
        for (index, generator) in generators.iter().enumerate() {
            if index == 0 {
                // evaluated in the enclosing scope
                self.sym_stack.pop();
                self.typing_scopes.pop();
                self.visit_expr(session, &generator.iter);
                self.sym_stack.push(comprehension.into());
                let typing_scope = self.new_typing_scope(session, TypingScopeKind::Function, SymbolKey::Function(comprehension), target_names.clone(), HashSet::default(), HashSet::default());
                self.typing_scopes.push(typing_scope);
            } else {
                self.visit_expr(session, &generator.iter);
            }
            for condition in generator.ifs.iter() {
                self.visit_expr(session, condition);
            }
        }
        self.typing_scopes.pop();
        self.sym_stack.pop();
    }

    /// PEP 695 type parameters (`class C[T]`, `def f[T]`): type variables of the class or
    /// function, visible to its bases, annotations and body.
    fn add_type_params(session: &mut SessionInfo, scope: SymbolKey, type_params: Option<&ruff_python_ast::TypeParams>) {
        let Some(type_params) = type_params else { return };
        for type_param in type_params.type_params.iter() {
            let name = match type_param {
                ruff_python_ast::TypeParam::TypeVar(t) => &t.name,
                ruff_python_ast::TypeParam::ParamSpec(p) => &p.name,
                ruff_python_ast::TypeParam::TypeVarTuple(t) => &t.name,
            };
            // the name: `T` of `T: Bound`
            let variable = session.st_mut().add_new_variable(scope, name.as_str(), name.range);
            session.st_mut()[variable].is_type_param = true;
        }
    }

    fn handle_func_args(function_key: FunctionKey, session: &mut SessionInfo, parameters: &Parameters) {
        for arg in parameters.posonlyargs.iter() {
            let param = session.st_mut().add_new_variable(function_key, &arg.parameter.name.id, arg.range);
            session.st_mut()[param].is_parameter = true;
            let mut default = None;
            if arg.default.is_some() {
                default = Some(Evaluation::new_none());
            }
            session.st_mut()[function_key].args.push(Argument {
                symbol: param.into(),
                default_value: default,
                default_range: arg.default.as_ref().map(|default| default.range()),
                arg_type: ArgumentType::POS_ONLY,
                annotation: arg.parameter.annotation.clone(),
            });
        }
        for arg in parameters.args.iter() {
            let param = session.st_mut().add_new_variable(function_key, &arg.parameter.name.id, arg.range);
            session.st_mut()[param].is_parameter = true;
            let mut default = None;
            if arg.default.is_some() {
                default = Some(Evaluation::new_none());
            }
            session.st_mut()[function_key].args.push(Argument {
                symbol: param.into(),
                default_value: default,
                default_range: arg.default.as_ref().map(|default| default.range()),
                arg_type: ArgumentType::ARG,
                annotation: arg.parameter.annotation.clone(),
            });
        }
        if let Some(arg) = &parameters.vararg {
            let param = session.st_mut().add_new_variable(function_key, &arg.name.id, arg.range);
            session.st_mut()[param].is_parameter = true;
            session.st_mut()[function_key].args.push(Argument {
                symbol: param.into(),
                default_value: None,
                default_range: None,
                arg_type: ArgumentType::VARARG,
                annotation: arg.annotation.clone(),
            });
        }
        for arg in parameters.kwonlyargs.iter() {
            let param = session.st_mut().add_new_variable(function_key, &arg.parameter.name.id, arg.range);
            session.st_mut()[param].is_parameter = true;
            session.st_mut()[function_key].args.push(Argument {
                symbol: param.into(),
                default_value: arg.default.as_ref().map(|_default| Evaluation::new_none()),
                default_range: arg.default.as_ref().map(|default| default.range()),
                arg_type: ArgumentType::KWORD_ONLY,
                annotation: arg.parameter.annotation.clone(),
            });
        }
        if let Some(arg) = &parameters.kwarg {
            let param = session.st_mut().add_new_variable(function_key, &arg.name.id, arg.range);
            session.st_mut()[param].is_parameter = true;
            session.st_mut()[function_key].args.push(Argument {
                symbol: param.into(),
                default_value: None,
                default_range: None,
                arg_type: ArgumentType::KWARG,
                annotation: arg.annotation.clone(),
            });
        }
    }

    fn visit_func_def(&mut self, session: &mut SessionInfo, func_def: &StmtFunctionDef) {
        if func_def.body.is_empty() {
            return; //if body is empty, it usually means that the ast of the class is invalid. Skip it
        }
        if let Some(type_params) = func_def.type_params.as_deref() {
            session.st_mut().add_lazy_type_range(self.file, type_params.range());
        }
        for annotation in func_def.parameters.posonlyargs.iter()
            .chain(func_def.parameters.args.iter())
            .chain(func_def.parameters.kwonlyargs.iter())
            .filter_map(|arg| arg.parameter.annotation.as_deref())
            .chain(func_def.parameters.vararg.iter().filter_map(|arg| arg.annotation.as_deref()))
            .chain(func_def.parameters.kwarg.iter().filter_map(|arg| arg.annotation.as_deref()))
            .chain(func_def.returns.iter().map(|returns| returns.as_ref()))
        {
            session.st_mut().add_annotation_range(self.file, annotation.range());
        }
        python_utils::expressions_of_def(func_def).for_each(|expression| self.visit_expr(session, expression));
        let enclosing_scope = *self.sym_stack.last().unwrap();
        self.on_binding(session, enclosing_scope, &func_def.name.id, None);
        let function_key = session.st_mut().add_new_function(enclosing_scope,
            &func_def.name.id, func_def.range, func_def.body.first().unwrap().range().start());
        let func_sym = &mut session.st_mut()[function_key];
        func_sym.node_index.set(func_def.node_index.load());
        func_sym.returns_range = func_def.returns.as_ref().map(|returns| returns.range());
        func_sym.returned_check = test_guards::returned_check(func_def, matches!(enclosing_scope, SymbolKey::Class(_))).map(Box::new);
        for decorator in func_def.decorator_list.iter() {
            if let Some(name) = decorator.expression.as_name_expr() {
                match name.id.as_str() {
                    "staticmethod" => func_sym.is_static = true,
                    "property" | "cached_property" | "lazy_property" => func_sym.is_property = true,
                    "overload" => func_sym.is_overloaded = true,
                    "classmethod" => func_sym.is_class_method = true,
                    "classproperty" | "lazy_classproperty" => {
                        func_sym.is_property = true;
                        func_sym.is_class_method = true;
                    },
                    _ => {}
                }
            }
            // decorators can also be reached through their module, e.g. functools.cached_property,
            // tools.lazy_property, and typing.overload as odoo's orm uses it
            else if let Some(attr) = decorator.expression.as_attribute_expr() {
                match attr.attr.id.as_str() {
                    "cached_property" | "lazy_property" => func_sym.is_property = true,
                    "overload" => func_sym.is_overloaded = true,
                    // `@x.setter def x`: `x` is still the property, of the getter
                    "setter" | "deleter" if attr.value.as_name_expr().is_some_and(|n| n.id == func_def.name.id) => {
                        func_sym.is_property_accessor = true
                    }
                    _ => {}
                }
            }
        }
        // __init_subclass__ and __class_getitem__ are always classmethods
        // see https://docs.python.org/3/reference/datamodel.html
        if ["__init_subclass__", "__class_getitem__"].contains(&func_sym.name.as_str()) {
            func_sym.is_class_method = true;
        }
        if func_def.body[0].is_expr_stmt() {
            let expr: &ruff_python_ast::StmtExpr = func_def.body[0].as_expr_stmt().unwrap();
            if let Some(s) = expr.value.as_string_literal_expr() {
                func_sym.doc_string = Some(clean_doc(s.value.to_str()))
            }
        }
        // the function a wrapper wraps is a parameter of the function it is defined in
        let wrapped: Vec<OYarn> = match session.st().parent(SymbolKey::Function(function_key)) {
            Some(SymbolKey::Function(outer)) => session.st()[outer].args.iter()
                .filter(|arg| matches!(arg.arg_type, ArgumentType::POS_ONLY | ArgumentType::ARG))
                .filter_map(|arg| arg.symbol.upgrade(session.st()))
                .map(|param| session.st().name(param).clone())
                .collect(),
            _ => vec![],
        };
        session.st_mut()[function_key].changes_arguments = changes_arguments(func_def, &wrapped);
        //add params
        PythonArchBuilder::add_type_params(session, function_key.into(), func_def.type_params.as_deref());
        PythonArchBuilder::handle_func_args(function_key, session, &func_def.parameters);
        let mut add_noqa = false;
        if let Some(noqa_bloc) = session.file_mgr()[self.file_info].noqas_blocs.get(&func_def.range.start().to_u32()) {
            session.noqas_stack.push(noqa_bloc.clone());
            add_noqa = true;
        }
        let noqa = combine_noqa_info(&session.noqas_stack);
        session.st_mut()[function_key].noqas = noqa.clone();
        session.current_noqa = noqa;
        //visit body
        if !self.file_mode || session.st().get_in_parents(function_key.into(), &[SymType::CLASS], true).is_none() {
            let outer_typing_scopes = self.typing_scopes.clone();
            let outer_module_aliases = session.st().typing_aliases(self.file).cloned();
            session.st_mut()[function_key].set_build_status(BuildSteps::ARCH, BuildStatus::IN_PROGRESS);
            self.sym_stack.push(function_key.into());
            let parameter_names = parameter_names(&func_def.parameters);
            self.push_typing_scope_for_function(session, function_key, parameter_names, &func_def.body);
            self.visit_node(session, &func_def.body);
            self.pop_typing_scope_for_function(session, function_key);
            self.sym_stack.pop();
            // bindings of a deferred nested function (`nonlocal`, a class body `global`) do not change the outer
            // scope or the module while the outer code is visited
            self.typing_scopes = outer_typing_scopes;
            if let Some(aliases) = outer_module_aliases {
                session.st_mut().set_typing_aliases(self.file, aliases);
            }
            session.st_mut().set_build_status(function_key.into(), BuildSteps::ARCH, BuildStatus::DONE);
        }
        if add_noqa {
            session.noqas_stack.pop();
        }
    }

    fn visit_class_def(&mut self, session: &mut SessionInfo, class_def: &StmtClassDef) {
        if class_def.body.is_empty() {
            return; //if body is empty, it usually means that the ast of the class is invalid. Skip it
        }
        if let Some(type_params) = class_def.type_params.as_deref() {
            session.st_mut().add_lazy_type_range(self.file, type_params.range());
        }
        python_utils::expressions_of_class(class_def).for_each(|expression| self.visit_expr(session, expression));
        let parent = *self.sym_stack.last().unwrap();
        self.on_binding(session, parent, &class_def.name.id, None);
        let class_key = session.st_mut().add_new_class(
            parent, class_def.name.id.as_str(), class_def.range, class_def.body.first().unwrap().range().start());
        PythonArchBuilder::add_type_params(session, class_key.into(), class_def.type_params.as_deref());
        session.st_mut()[class_key].values_keys = crate::core::values_keys::of_class(class_def).map(Box::new);
        if let Some(prefix) = dynamic_name_prefix(class_def) {
            session.st_mut().add_dynamic_model_prefix(class_key, prefix);
        }

        if !class_def.body.is_empty() && class_def.body[0].is_expr_stmt() {
            let expr = class_def.body[0].as_expr_stmt().unwrap();
            if expr.value.is_literal_expr() {
                let const_expr = expr.value.as_literal_expr().unwrap();
                if let Some(s) = const_expr.as_string_literal() {
                    session.sync_odoo.symbol_table[class_key].doc_string = Some(clean_doc(s.value.to_str()));
                }
            }
        }
        let mut add_noqa = false;
        if let Some(noqa_bloc) = session.file_mgr()[self.file_info].noqas_blocs.get(&class_def.range.start().to_u32()) {
            session.noqas_stack.push(noqa_bloc.clone());
            add_noqa = true;
        }
        let noqas = combine_noqa_info(&session.noqas_stack);
        session.sync_odoo.symbol_table[class_key].noqas = noqas.clone();
        session.current_noqa = noqas;
        self.sym_stack.push(class_key.into());
        self.typing_scopes.push(TypingScope::new(TypingScopeKind::Class, Some(class_key.into())));
        self.visit_node(session, &class_def.body);
        self.typing_scopes.pop();
        self.sym_stack.pop();
        if add_noqa {
            session.noqas_stack.pop();
        }
        PythonArchBuilderHooks::on_class_def(session, class_key);
    }

    fn _resolve_all_symbols(&mut self, session: &mut SessionInfo) {
        let parent = *self.sym_stack.last().unwrap();
        for (symbol_name, range) in self.__all_symbols_to_add.drain(..) {
            if session.st().get_content_symbol(parent, &symbol_name, u32::MAX).symbols.is_empty() {
                session.st_mut().add_new_variable(parent, &symbol_name, range);
            }
        }
    }

    /// Declares what `test` implies when it evaluated to `!want_negated`, in a section of its
    /// own. Returns it to chain what follows from, or `None` when there is nothing to narrow.
    fn declare_narrowing_at(
        &mut self,
        session: &mut SessionInfo,
        scope: SymbolKey,
        test: &Expr,
        anchor: TextSize,
        parent: Option<SectionIndex>,
        want_negated: bool,
    ) -> Option<SectionIndex> {
        let test_start = test.range().start();
        let guard = |call: &ruff_python_ast::ExprCall| -> Option<type_narrowing::GuardKind> {
            let function = type_narrowing::callable_function(session, scope, &call.func, test_start.to_u32())?;
            let annotation = type_narrowing::function_return_annotation(session, function)?;
            type_narrowing::guard_annotation_payload(&annotation).map(|(kind, _)| kind)
        };
        let checks: Vec<_> = match_narrowing_checks(test, want_negated, Some(&guard)).into_iter()
            .filter_map(|check| Self::infer_narrowed_name(session, scope, &check, test).map(|shadowed| (check, shadowed)))
            .collect();
        if checks.is_empty() {
            return None;
        }
        let section = session.st_mut().as_mut_symbol_mgr(scope).add_section(anchor, parent).index;
        for (check, shadowed) in checks.iter() {
            self.declare_narrowing_for_check(session, scope, check, shadowed, anchor);
        }
        Some(SectionIndex::INDEX(section))
    }

    /// What `check.target_name` resolves to before `test`, or `None` if it resolves to nothing.
    fn infer_narrowed_name(session: &SessionInfo, scope: SymbolKey, check: &IsinstanceCheck, test: &Expr) -> Option<Vec<Wk<SymbolKey>>> {
        // an attribute (`self.x`) is narrowed from its values where it is checked, known at ARCH_EVAL
        if check.is_attribute() {
            return Some(vec![]);
        }
        // `(x := f()) and x.y`: the name that the test itself binds, not the one it had before
        let is_bound_in_test = type_narrowing::binds_in_test(test, &check.target_name);
        let position = if is_bound_in_test { check.target_range.end() } else { test.range().start() };
        let shadowed = SymbolTable::infer_name(session.sync_odoo, scope, &check.target_name, Some(position.to_u32()));
        if shadowed.symbols.is_empty() {
            return None;
        }
        // the body of `x.y if (x := f()) else z` is built before its test
        if is_bound_in_test && !shadowed.symbols.iter().all(|&symbol| test.range().contains_range(session.st().range(symbol))) {
            return None;
        }
        Some(shadowed.symbols.into_iter().map(Wk::from).collect())
    }

    /// `narrowed_from` lets go-to-definition and find-references see the real declaration.
    fn declare_narrowing_for_check(
        &mut self,
        session: &mut SessionInfo,
        scope: SymbolKey,
        check: &IsinstanceCheck,
        shadowed: &[Wk<SymbolKey>],
        anchor: TextSize,
    ) {
        let variable_key = session
            .st_mut()
            .add_new_variable(scope, &check.target_name, narrowing_range(anchor));
        self.narrowings.set(self.narrowings.get() + 1);
        session.st_mut()[variable_key].narrowed_from = shadowed.to_vec();
        session.st_mut()[variable_key].narrowing_check_range = Some(check.target_range);
        session.st_mut()[variable_key].is_exclusion = check.exclude;
        if check.is_attribute() {
            let paths = self.narrowed_paths.entry(scope).or_default();
            if !paths.iter().any(|path| check.target_name == path.as_str()) {
                paths.push(check.target_name.to_string());
            }
        }
    }

    /// Collects the sections any `break` in `body` leaves from, so the code after the loop can
    /// continue from them as well as from the normal exit, and the sections any `continue` leaves
    /// from, which reach the normal exit too.
    fn visit_loop_body(&mut self, session: &mut SessionInfo, body: &[Stmt]) -> (Vec<SectionIndex>, Vec<SectionIndex>) {
        let scope = *self.sym_stack.last().unwrap();
        self.break_sections.push((scope, vec![]));
        self.continue_sections.push((scope, vec![]));
        self.visit_node(session, body);
        (
            self.break_sections.pop().unwrap().1,
            self.continue_sections.pop().unwrap().1,
        )
    }

    /// Whether `body` never reaches the statement after it: it returns, raises, leaves the loop
    /// (`break`, `continue`: their sections are merged where the loop goes on), calls what never
    /// returns (`sys.exit()`, `self.skipTest()`, `NoReturn` in typeshed), or ends with a statement
    /// all whose branches do so.
    fn body_always_exits(&self, session: &mut SessionInfo, body: &[Stmt]) -> bool {
        self.exits(session, body, true)
    }

    /// `raising`: an exception leaves too. Not in a `with`, which may stop it (`contextlib.suppress`, `assertRaises`,
    /// `subTest`).
    fn exits(&self, session: &mut SessionInfo, body: &[Stmt], raising: bool) -> bool {
        match body.last() {
            Some(Stmt::Return(_) | Stmt::Break(_) | Stmt::Continue(_)) => true,
            Some(Stmt::Raise(_)) => raising,
            Some(Stmt::Assert(a)) => raising && matches!(a.test.as_ref(), Expr::BooleanLiteral(b) if !b.value),
            Some(Stmt::Expr(e)) => raising && self.never_returns(session, &e.value),
            Some(Stmt::If(i)) => {
                i.elif_else_clauses.last().is_some_and(|clause| clause.test.is_none())
                    && self.exits(session, &i.body, raising)
                    && i.elif_else_clauses
                        .iter()
                        .all(|clause| self.exits(session, &clause.body, raising))
            }
            Some(Stmt::With(w)) => !Self::swallows_exceptions(w) && self.exits(session, &w.body, false),
            Some(Stmt::Try(t)) => {
                self.exits(session, &t.finalbody, raising)
                    || ((self.exits(session, &t.body, raising) || self.exits(session, &t.orelse, raising))
                        && t.handlers.iter().all(|h| {
                            h.as_except_handler()
                                .is_some_and(|h| self.exits(session, &h.body, raising))
                        }))
            }
            Some(Stmt::Match(m)) => {
                m.cases.last().is_some_and(Self::matches_anything)
                    && m.cases.iter().all(|case| self.exits(session, &case.body, raising))
            }
            Some(Stmt::While(w)) => {
                !Self::breaks_out(&w.body)
                    && (Self::is_always_true(&w.test)
                        || (!w.orelse.is_empty() && self.exits(session, &w.orelse, raising)))
            }
            // without `break`, the `else` of a loop always runs at its end
            Some(Stmt::For(f)) => {
                !f.orelse.is_empty() && !Self::breaks_out(&f.body) && self.exits(session, &f.orelse, raising)
            }
            _ => false,
        }
    }

    /// `case _:`, `case name:`, `case _ as name:`, `case int() | _:`: a case that always matches.
    fn matches_anything(case: &ruff_python_ast::MatchCase) -> bool {
        fn irrefutable(pattern: &Pattern) -> bool {
            match pattern {
                Pattern::MatchAs(p) => p.pattern.as_deref().is_none_or(irrefutable),
                Pattern::MatchOr(p) => p.patterns.iter().any(irrefutable),
                _ => false,
            }
        }
        case.guard.is_none() && irrefutable(&case.pattern)
    }

    /// A `with` that goes on after an exception of its body: what its body leaves with may not be reached.
    fn swallows_exceptions(with: &StmtWith) -> bool {
        with.items.iter().any(|item| {
            matches!(&item.context_expr, Expr::Call(call) if {
                let name = match call.func.as_ref() {
                    Expr::Name(name) => name.id.as_str(),
                    Expr::Attribute(attribute) => attribute.attr.as_str(),
                    _ => "",
                };
                matches!(name, "suppress" | "subTest" | "raises") || name.starts_with("assertRaises")
            })
        })
    }

    /// A call that never returns (`NoReturn`/`Never` in typeshed): `sys.exit()`, `os._exit()`, `os.abort()`,
    /// `exit()`, `quit()`, `assert_never()`, and `self.skipTest()`/`self.fail()` of a test case.
    fn never_returns(&self, session: &mut SessionInfo, expr: &Expr) -> bool {
        let Expr::Call(call) = expr else { return false };
        let known = match call.func.as_ref() {
            Expr::Name(name) => matches!(name.id.as_str(), "exit" | "quit" | "assert_never"),
            Expr::Attribute(attribute) => match (attribute.value.as_ref(), attribute.attr.id.as_str()) {
                (Expr::Name(object), "skipTest" | "fail") if matches!(object.id.as_str(), "self" | "cls") => {
                    self.is_in_test_case(session)
                }
                (Expr::Name(module), name) => matches!(
                    (module.id.as_str(), name),
                    ("sys", "exit")
                        | ("os", "_exit")
                        | ("os", "abort")
                        | ("typing" | "typing_extensions", "assert_never")
                ),
                _ => false,
            },
            _ => false,
        };
        known || {
            let scope = *self.sym_stack.last().unwrap();
            type_narrowing::call_never_returns(session, scope, &call.func, call.range().start().to_u32())
        }
    }

    /// Whether the code is in a method of a `unittest.TestCase`.
    fn is_in_test_case(&self, session: &mut SessionInfo) -> bool {
        let Some(SymbolKey::Class(class)) =
            session
                .st()
                .get_in_parents(*self.sym_stack.last().unwrap(), &[SymType::CLASS], true)
        else {
            return false;
        };
        ClassSymbol::ensure_bases(session, class, self.file, &mut []);
        let mut queue = vec![class];
        let mut seen: HashSet<ClassKey> = HashSet::default();
        while let Some(class) = queue.pop() {
            if session.st()[class].name == "TestCase" {
                return true;
            }
            if seen.insert(class) {
                queue.extend(
                    session.st()[class]
                        .bases
                        .iter()
                        .filter_map(|base| base.upgrade(session.st())),
                );
            }
        }
        false
    }

    /// `True` or a non-zero number: a `while` on it only ends with a `break`.
    fn is_always_true(test: &Expr) -> bool {
        match test {
            Expr::BooleanLiteral(b) => b.value,
            Expr::NumberLiteral(n) => {
                matches!(&n.value, ruff_python_ast::Number::Int(i) if *i != ruff_python_ast::Int::ZERO)
            }
            _ => false,
        }
    }

    /// Whether `body` has a `break` of its own loop (not of a nested loop, but in its `else`, nor of a function).
    fn breaks_out(body: &[Stmt]) -> bool {
        body.iter().any(|stmt| match stmt {
            Stmt::Break(_) => true,
            Stmt::If(i) => {
                Self::breaks_out(&i.body) || i.elif_else_clauses.iter().any(|clause| Self::breaks_out(&clause.body))
            }
            Stmt::With(w) => Self::breaks_out(&w.body),
            Stmt::Try(t) => {
                Self::breaks_out(&t.body)
                    || Self::breaks_out(&t.orelse)
                    || Self::breaks_out(&t.finalbody)
                    || t.handlers
                        .iter()
                        .any(|h| h.as_except_handler().is_some_and(|h| Self::breaks_out(&h.body)))
            }
            Stmt::Match(m) => m.cases.iter().any(|case| Self::breaks_out(&case.body)),
            Stmt::For(f) => Self::breaks_out(&f.orelse),
            Stmt::While(w) => Self::breaks_out(&w.orelse),
            _ => false,
        })
    }

    /// `visit_expr` for a condition, returning the section a body guarded by it should chain
    /// from. Only an `and`-chain returns one: its *last* operand's. Its merge would not do, as
    /// that also covers the short-circuit exits.
    fn visit_condition(&mut self, session: &mut SessionInfo, test: &Expr) -> Option<SectionIndex> {
        if let Expr::BoolOp(bool_op_expr) = test {
            self.visit_bool_op(session, bool_op_expr)
        } else {
            self.visit_expr(session, test);
            None
        }
    }

    /// `x += y`: what `x` is after it, declared as a narrowing of the name is (the declarations of `x` remain those
    /// before). Its type is known at ARCH_EVAL. Not where the scope does not bind the name itself (`global x`), nor in
    /// the body of a class, whose attributes the hooks read by their values (`_inherit`).
    fn declare_augmented(&mut self, session: &mut SessionInfo, aug_assign: &ruff_python_ast::StmtAugAssign) {
        let Expr::Name(name) = aug_assign.target.as_ref() else {
            return;
        };
        let scope = *self.sym_stack.last().unwrap();
        let start = aug_assign.range.start().to_u32();
        if matches!(scope, SymbolKey::Class(_))
            || name.id.as_str() == "__all__"
            || session
                .st()
                .get_content_symbol(scope, &name.id, start)
                .symbols
                .is_empty()
        {
            return;
        }
        let shadowed = SymbolTable::infer_name(session.sync_odoo, scope, &name.id, Some(start));
        // the declarations themselves: each `if a: x += 1` would double the ways to them
        let mut declared: Vec<SymbolKey> = session.st().declared_symbols(&shadowed.symbols).into_iter().collect();
        declared.sort_by_key(|&symbol| session.st().range(symbol).start());
        let anchor = narrowing_anchor_after(aug_assign.range.end());
        let variable = session
            .st_mut()
            .add_new_variable(scope, &name.id, narrowing_range(anchor));
        self.narrowings.set(self.narrowings.get() + 1);
        session.st_mut()[variable].narrowed_from = declared.into_iter().map(Wk::from).collect();
        session.st_mut()[variable].augmented_from =
            Some(Box::new(shadowed.symbols.into_iter().map(Wk::from).collect()));
        session.st_mut()[variable].narrowing_check_range = Some(name.range);
    }

    /// `__all__ += [...]` of a module (`if sys.version_info >= (3, 12): __all__ += ["Buffer"]` in typeshed, in a
    /// branch the interpreter runs): the names are added to the value of `__all__` read by the star imports.
    fn extend_all(&mut self, session: &mut SessionInfo, aug_assign: &ruff_python_ast::StmtAugAssign) {
        if !self.file_mode
            || aug_assign.op != ruff_python_ast::Operator::Add
            || !matches!(aug_assign.target.as_ref(), Expr::Name(name) if name.id.as_str() == "__all__")
        {
            return;
        }
        let added = match aug_assign.value.as_ref() {
            Expr::List(list) => &list.elts,
            Expr::Tuple(tuple) => &tuple.elts,
            _ => return,
        };
        let scope = *self.sym_stack.last().unwrap();
        let Some(&SymbolKey::Variable(all)) = session.st().get_symbol(scope, (&[], &["__all__"]), u32::MAX).last()
        else {
            return;
        };
        if let Some(evaluation) = session.st_mut()[all].evaluations.first_mut()
            && let Some(EvaluationValue::LIST(names) | EvaluationValue::TUPLE(names)) = evaluation.value.as_mut()
        {
            names.extend(added.iter().cloned());
        }
    }

    /// Declarations made directly in `scope` by the type-checking branch `body`, and the range of that body.
    fn mark_type_checking_body(&mut self, session: &mut SessionInfo, scope: SymbolKey, body: &[Stmt]) {
        let (Some(first), Some(last)) = (body.first(), body.last()) else { return };
        let body_range = TextRange::new(first.range().start(), last.range().end());
        session.st_mut().add_type_checking_range(self.file, body_range);
        let symbols: Vec<SymbolKey> = session
            .st()
            .iter_symbols(scope)
            .flat_map(|(_, sections)| sections.values().flatten().copied())
            .filter(|&key| {
                let st = session.st();
                if st.is_type_checking_only(key) {
                    return false;
                }
                match key {
                    SymbolKey::Variable(v) => {
                        let variable = &st[v];
                        let synthetic = variable.narrowing_check_range.is_some()
                            || variable.narrowing_reset
                            || variable.noop_narrowing
                            || variable.is_type_param;
                        !synthetic && body_range.contains_range(variable.range)
                    }
                    SymbolKey::Class(c) => body_range.contains_range(st[c].range),
                    SymbolKey::Function(f) => body_range.contains_range(st[f].range),
                    _ => false,
                }
            })
            .collect();
        for key in symbols {
            session.st_mut().set_type_checking_only(key);
        }
    }

    fn is_typing_name_relevant(&self, session: &SessionInfo, name: &str) -> bool {
        if matches!(name, "typing" | "typing_extensions" | "TYPE_CHECKING") {
            return true;
        }
        if self.typing_scopes.iter().any(|scope| scope.is_tracked_name(name)) {
            return true;
        }
        if session.st().typing_aliases(self.file).is_some_and(|aliases| aliases.is_tracked_name(name)) {
            return true;
        }
        self.module_final_typing_aliases.as_ref().is_some_and(|aliases| aliases.is_tracked_name(name))
    }

    fn new_typing_scope(
        &self,
        _session: &SessionInfo,
        kind: TypingScopeKind,
        symbol: SymbolKey,
        local_names: Vec<String>,
        globals: HashSet<String>,
        nonlocals: HashSet<String>,
    ) -> TypingScope {
        let mut scope = TypingScope::new(kind, Some(symbol));
        // Every local name shadows outer aliases from the start of the scope, whether or not it is a typing name
        // today: it may become one (`import typing as local` later) and a scope is not revisited.
        for name in local_names {
            if !globals.contains(&name) && !nonlocals.contains(&name) {
                scope.shadowed.insert(name);
            }
        }
        scope.globals = globals;
        scope.nonlocals = nonlocals;
        scope
    }

    fn declare_in_typing_scope(&mut self, scope: SymbolKey, names: &[String], is_global: bool) {
        if let Some(typing_scope) = self.typing_scopes.iter_mut().rev().find(|typing_scope| typing_scope.symbol == Some(scope)) {
            for name in names {
                typing_scope.set_local_binding(name, TypingLocalBinding::Unbound);
                if is_global {
                    typing_scope.globals.insert(name.clone());
                    typing_scope.nonlocals.remove(name);
                } else {
                    typing_scope.nonlocals.insert(name.clone());
                    typing_scope.globals.remove(name);
                }
            }
        }
    }

    fn bind_typing_name(&mut self, session: &mut SessionInfo, target_scope: SymbolKey, name: &str, kind: Option<TypingAliasKind>) {
        if matches!(target_scope, SymbolKey::File(_) | SymbolKey::Module(_) | SymbolKey::PythonPackage(_)) {
            session.st_mut().set_typing_alias(self.file, name, kind);
            return;
        }
        let Some(index) = self.typing_scopes.iter().rposition(|scope| scope.symbol == Some(target_scope)) else {
            if self.typing_scopes.is_empty() {
                session.st_mut().set_typing_alias(self.file, name, kind);
            }
            return;
        };
        let relevant = self.is_typing_name_relevant(session, name);
        let is_global = self.typing_scopes[index].globals.contains(name);
        let is_nonlocal = self.typing_scopes[index].nonlocals.contains(name);
        let scope_kind = self.typing_scopes[index].kind;
        if is_global {
            // A class body runs while the module is loaded and writes the module namespace; inside a function it
            // changes the module alias for the enclosing function's analysis (nearest function scope). A function
            // body runs later, so its assignment only overrides the module's alias for itself.
            if scope_kind == TypingScopeKind::Class {
                self.typing_scopes[index].bind(name, kind, relevant);
                if let Some(function_index) = self.typing_scopes[..index]
                    .iter()
                    .rposition(|scope| scope.kind == TypingScopeKind::Function)
                {
                    if self.typing_scopes[function_index].local_binding(name) == TypingLocalBinding::Unbound
                        && !self.typing_scopes[function_index].nonlocals.contains(name)
                    {
                        self.typing_scopes[function_index].bind(name, kind, relevant);
                    }
                } else {
                    session.st_mut().set_typing_alias(self.file, name, kind);
                }
            } else {
                self.typing_scopes[index].bind(name, kind, relevant);
            }
            return;
        }
        if is_nonlocal {
            if let Some(outer_index) = self.typing_scopes[..index].iter().rposition(|scope| scope.kind == TypingScopeKind::Function) {
                self.typing_scopes[outer_index].bind(name, kind, relevant);
            }
            return;
        }
        self.typing_scopes[index].bind(name, kind, relevant);
    }

    fn note_runtime_binding(&mut self, session: &mut SessionInfo, scope: SymbolKey, name: &str) {
        if self.type_checking_depth > 0 {
            return;
        }
        let is_global = self.declared_globals.get(&scope).is_some_and(|names| names.contains(name));
        let is_nonlocal = self.declared_nonlocals.get(&scope).is_some_and(|names| names.contains(name));
        let target_scope = if is_global {
            Some(SymbolKey::from(self.file))
        } else if is_nonlocal {
            let mut parent = session.st().parent(scope);
            let mut target = None;
            while let Some(current) = parent {
                match current {
                    SymbolKey::Function(_) => {
                        target = Some(current);
                        break;
                    },
                    SymbolKey::Class(_) => parent = session.st().parent(current),
                    _ => break,
                }
            }
            target
        } else {
            None
        };
        if let Some(target_scope) = target_scope {
            session.st_mut().add_runtime_declared_name(self.file, target_scope, name);
        }
    }

    /// A runtime binding of `name` in `scope`: it shadows a typing alias and may fulfill a `global`/`nonlocal`
    /// declaration.
    fn on_binding(&mut self, session: &mut SessionInfo, scope: SymbolKey, name: &str, kind: Option<TypingAliasKind>) {
        self.bind_typing_name(session, scope, name, kind);
        self.note_runtime_binding(session, scope, name);
    }

    fn resolve_module_typing_alias(&self, session: &SessionInfo, name: &str, inside_function: bool) -> Option<TypingAliasKind> {
        if inside_function
            && let Some(aliases) = self.module_final_typing_aliases.as_ref()
        {
            return aliases.resolve(name);
        }
        session.st().typing_aliases(self.file).and_then(|aliases| aliases.resolve(name))
    }

    fn resolve_typing_alias(&self, session: &SessionInfo, name: &str) -> Option<TypingAliasKind> {
        let inside_function = self.typing_scopes.iter().any(|scope| scope.kind == TypingScopeKind::Function);
        let len = self.typing_scopes.len();
        for (index, scope) in self.typing_scopes.iter().enumerate().rev() {
            // A class namespace is only visible to its own immediate body, not to nested classes or methods.
            if scope.kind == TypingScopeKind::Class && index + 1 != len {
                continue;
            }
            if scope.nonlocals.contains(name) {
                continue;
            }
            match scope.local_binding(name) {
                TypingLocalBinding::Module => return Some(TypingAliasKind::Module),
                TypingLocalBinding::TypeChecking => return Some(TypingAliasKind::TypeChecking),
                TypingLocalBinding::Shadowed => return None,
                TypingLocalBinding::Unbound => {
                    if scope.globals.contains(name) {
                        return self.resolve_module_typing_alias(session, name, inside_function);
                    }
                },
            }
        }
        self.resolve_module_typing_alias(session, name, inside_function)
    }

    fn type_checking_branch(&self, session: &SessionInfo, test: &Expr) -> Option<bool> {
        type_checking_branch_resolved(test, &|name| self.resolve_typing_alias(session, name))
    }

    fn push_typing_scope_for_function(&mut self, session: &SessionInfo, function: FunctionKey, parameters: Vec<String>, body: &[Stmt]) {
        let bindings = collect_scope_bindings(body);
        let mut locals: Vec<String> = parameters;
        locals.extend(bindings.locals.iter().cloned());
        let scope = self.new_typing_scope(
            session,
            TypingScopeKind::Function,
            SymbolKey::Function(function),
            locals,
            bindings.globals.clone(),
            bindings.nonlocals.clone(),
        );
        self.declared_globals.insert(SymbolKey::Function(function), bindings.globals);
        self.declared_nonlocals.insert(SymbolKey::Function(function), bindings.nonlocals);
        self.typing_scopes.push(scope);
    }

    fn pop_typing_scope_for_function(&mut self, session: &mut SessionInfo, function: FunctionKey) {
        let scope = self.typing_scopes.pop();
        session.st_mut()[function].typing_scope = scope.filter(|scope| !scope.is_empty()).map(Box::new);
        self.declared_globals.remove(&SymbolKey::Function(function));
        self.declared_nonlocals.remove(&SymbolKey::Function(function));
    }

    fn snapshot_typing_state(&self, session: &SessionInfo) -> TypingState {
        TypingState {
            aliases: session.st().typing_aliases(self.file).cloned().unwrap_or_default(),
            scopes: self.typing_scopes.clone(),
        }
    }

    fn restore_typing_state(&mut self, session: &mut SessionInfo, state: &TypingState) {
        session.st_mut().set_typing_aliases(self.file, state.aliases.clone());
        self.typing_scopes = state.scopes.clone();
    }

    /// The typing-alias state after the `:=` bindings of `expr` are evaluated, without building its symbols.
    fn shadow_expression_bindings_in_state(&self, session: &SessionInfo, expr: &Expr, state: &mut TypingState) {
        let mut names = HashSet::default();
        collect_named_expr_bindings(expr, &mut names);
        if names.is_empty() {
            return;
        }
        let target_scope = comprehension_free_scope(session, &self.sym_stack);
        if matches!(target_scope, SymbolKey::File(_) | SymbolKey::Module(_) | SymbolKey::PythonPackage(_)) {
            for name in names {
                state.aliases.set(&name, None);
            }
        } else if let Some(frame) = state.scopes.iter_mut().rev().find(|scope| scope.symbol == Some(target_scope)) {
            for name in names {
                frame.bind(&name, None, true);
            }
        }
    }

    fn visit_if(&mut self, session: &mut SessionInfo, if_stmt: &StmtIf) {
        // a branch the version or the platform of the interpreter rules out is not built
        let reachable = crate::core::static_condition::reachable_bodies(if_stmt, StaticTarget::of(session.sync_odoo));
        let if_test_type_checking = self.type_checking_branch(session, &if_stmt.test);
        let mut runtime_reaches_test = true;
        let mut typecheck_reaches_test = true;
        let mut runtime_typing_states: Vec<TypingState> = vec![];
        let scope = *self.sym_stack.last().unwrap();
        let scope_as_sym_mgr = session.st_mut().as_mut_symbol_mgr(scope);
        let prefix_section = scope_as_sym_mgr.get_last_index();
        let test_section = scope_as_sym_mgr.add_section(
            if_stmt.test.range().start(),
            None // Take preceding section (before if stmt)
        );
        let mut last_test_section = test_section.index;
        let mut last_test: &Expr = if_stmt.test.as_ref();

        let body_prev = self.visit_condition(session, if_stmt.test.as_ref());
        self.end_narrowings(session, || type_narrowing::expr_endings(&if_stmt.test));
        let typing_after_initial_test = self.snapshot_typing_state(session);
        let mut tests_chain_typing = typing_after_initial_test.clone();
        let mut tests: Vec<&Expr> = vec![&if_stmt.test];

        let runtime_body = runtime_reaches_test && test_can_be_true_in_runtime(if_test_type_checking);
        let typecheck_body = typecheck_reaches_test && test_can_be_true_in_typecheck(if_test_type_checking);
        let body_is_type_checking = typecheck_body && !runtime_body;
        runtime_reaches_test = runtime_reaches_test && test_can_be_false_in_runtime(if_test_type_checking);
        typecheck_reaches_test = typecheck_reaches_test && test_can_be_false_in_typecheck(if_test_type_checking);

        let mut stmt_sections = if if_stmt.body.is_empty() {
            vec![]
        } else {
            let narrow_section = self.declare_narrowing_at(session, scope, &if_stmt.test, if_stmt.body[0].range().start(), body_prev.clone(), false);
            session.st_mut().as_mut_symbol_mgr(scope).add_section( // first body section
                if_stmt.body[0].range().start(),
                narrow_section.or(body_prev)
            );
            self.end_narrowings_of_tests(session, &tests, false, if_stmt.body[0].range().start());
            if reachable[0] {
                if body_is_type_checking {
                    self.type_checking_depth += 1;
                }
                self.visit_node(session, &if_stmt.body);
                if body_is_type_checking {
                    self.type_checking_depth -= 1;
                    self.mark_type_checking_body(session, scope, &if_stmt.body);
                }
                let exits = self.body_always_exits(session, &if_stmt.body);
                if runtime_body && !exits {
                    runtime_typing_states.push(self.snapshot_typing_state(session));
                }
                if exits {
                    vec![]
                } else {
                    vec![ SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index())]
                }
            } else {
                vec![]
            }
        };

        let body_sections = stmt_sections.len();
        let mut else_clause_exists = false;

        for (clause_index, elif_else_clause) in if_stmt.elif_else_clauses.iter().enumerate() {
            // Typing aliases of a branch body do not leak into the tests or bodies of the other branches.
            self.restore_typing_state(session, &tests_chain_typing);
            // An `and`-chain's last operand section, so the body sees what earlier ones bound
            let mut test_prev = None;
            let (is_type_checking_body, runtime_body) = match elif_else_clause.test {
                Some(ref test_clause) => {
                    let clause_branch = self.type_checking_branch(session, test_clause);
                    let runtime_body = runtime_reaches_test && test_can_be_true_in_runtime(clause_branch);
                    let typecheck_body = typecheck_reaches_test && test_can_be_true_in_typecheck(clause_branch);
                    runtime_reaches_test = runtime_reaches_test && test_can_be_false_in_runtime(clause_branch);
                    typecheck_reaches_test = typecheck_reaches_test && test_can_be_false_in_typecheck(clause_branch);
                    // Reaching this test means the previous one was false; narrowing it here
                    // rather than at the fallthrough propagates it to everything after
                    let prev_section = SectionIndex::INDEX(last_test_section);
                    let narrow_section = self.declare_narrowing_at(session, scope, last_test, test_clause.range().start(), Some(prev_section.clone()), true);
                    last_test_section = session.st_mut().as_mut_symbol_mgr(scope).add_section(
                        test_clause.range().start(),
                        Some(narrow_section.unwrap_or(prev_section))
                    ).index;
                    self.end_narrowings_of_tests(session, &tests, true, test_clause.range().start());
                    test_prev = self.visit_condition(session, test_clause);
                    self.end_narrowings(session, || type_narrowing::expr_endings(test_clause));
                    tests.push(test_clause);
                    last_test = test_clause;
                    tests_chain_typing = self.snapshot_typing_state(session);
                    (typecheck_body && !runtime_body, runtime_body)
                },
                None => {
                    else_clause_exists = true;
                    // `if not TYPE_CHECKING: ... else:` and everything after an `if not TYPE_CHECKING:` test are
                    // type-checking branches.
                    let is_type_checking_body = typecheck_reaches_test && !runtime_reaches_test;
                    (is_type_checking_body, runtime_reaches_test)
                }
            };
            if elif_else_clause.body.is_empty() {
                if runtime_body && reachable[clause_index + 1] {
                    runtime_typing_states.push(tests_chain_typing.clone());
                }
                continue;
            }
            let clause_body_prev = test_prev.unwrap_or(SectionIndex::INDEX(last_test_section));
            // An elif narrows its own check, `else` the last test's negation
            let body_anchor = elif_else_clause.body[0].range().start();
            let narrow_section = match &elif_else_clause.test {
                Some(test_clause) => self.declare_narrowing_at(session, scope, test_clause, body_anchor, Some(clause_body_prev.clone()), false),
                None => self.declare_narrowing_at(session, scope, last_test, body_anchor, Some(clause_body_prev.clone()), true),
            };
            session.st_mut().as_mut_symbol_mgr(scope).add_section(
                elif_else_clause.body[0].range().start(),
                Some(narrow_section.unwrap_or(clause_body_prev))
            );
            self.end_narrowings_of_tests(session, &tests, elif_else_clause.test.is_none(), body_anchor);
            if !reachable[clause_index + 1] {
                continue;
            }
            if is_type_checking_body {
                self.type_checking_depth += 1;
            }
            self.visit_node(session, &elif_else_clause.body);
            if is_type_checking_body {
                self.type_checking_depth -= 1;
                self.mark_type_checking_body(session, scope, &elif_else_clause.body);
            }
            let exits = self.body_always_exits(session, &elif_else_clause.body);
            if runtime_body && !exits {
                runtime_typing_states.push(self.snapshot_typing_state(session));
            }
            if !exits {
                stmt_sections.push(SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index()));
            }
        }

        // The implicit `else` of an `if` without one: when no test can be statically true, the runtime path skips
        // every body.
        if !else_clause_exists && runtime_reaches_test {
            let static_target = StaticTarget::of(session.sync_odoo);
            let static_taken = std::iter::once(&*if_stmt.test)
                .chain(if_stmt.elif_else_clauses.iter().filter_map(|clause| clause.test.as_ref()))
                .any(|test| crate::core::static_condition::evaluate(test, static_target) == Some(true));
            if !static_taken {
                runtime_typing_states.push(tests_chain_typing.clone());
            }
        }
        let typing_after = if runtime_typing_states.is_empty() {
            typing_after_initial_test
        } else if runtime_typing_states.len() == 1 {
            runtime_typing_states.pop().unwrap()
        } else {
            merge_typing_states(&runtime_typing_states)
        };
        self.restore_typing_state(session, &typing_after);

        // The implicit-else narrowing shares this position: the merge is added last so it wins
        // position lookups, and the narrowing is reached through its `OR`.
        let after_if = narrowing_anchor_after(if_stmt.range().end());
        if !else_clause_exists{
            let prev = SectionIndex::INDEX(last_test_section);
            let narrow_section = self.declare_narrowing_at(session, scope, last_test, after_if, Some(prev.clone()), true);
            stmt_sections.push(narrow_section.unwrap_or(prev));
        }
        // `if TYPE_CHECKING:` without `elif`/`else`: for the types, the code after it follows the body (PEP 484), so
        // the names it imports are always defined (`Item | None` keeps `Item`). With an `else`, both branches stay:
        // the code runs the other one (`super()` of a base of the `else` is not checked against the checked one).
        if if_stmt.elif_else_clauses.is_empty()
            && if_test_type_checking == Some(true)
            && body_sections > 0
        {
            stmt_sections.truncate(body_sections);
        }
        if stmt_sections.is_empty(){
            // If there are no valid bodies or tests, point to the section before the if-stmt
            stmt_sections.push(SectionIndex::INDEX(prefix_section));
        }
        session.st_mut().as_mut_symbol_mgr(scope).add_section(
            after_if,
            Some(SectionIndex::OR(stmt_sections))
        );
        if !else_clause_exists {
            self.end_narrowings_of_tests(session, &tests, true, after_if);
        }
    }

    fn visit_for(&mut self, session: &mut SessionInfo, for_stmt: &StmtFor) {
        let scope = *self.sym_stack.last().unwrap();
        self.visit_expr(session, &for_stmt.target);
        // the iterable is evaluated before the loop: its lambdas and `:=` targets
        let visited = self.named_exprs;
        self.visit_expr(session, &for_stmt.iter);
        let binds = visited < self.named_exprs;
        self.end_narrowings(session, || type_narrowing::expr_endings(&for_stmt.iter));
        // what an iteration ends is ended in the next ones, before the body
        self.end_narrowings_at(session, for_stmt.iter.range().end(), || {
            type_narrowing::for_endings(for_stmt)
        });
        let typing_after_iter = self.snapshot_typing_state(session);
        let scope_as_sym_mgr = session.st_mut().as_mut_symbol_mgr(scope);
        let previous_section = SectionIndex::INDEX(scope_as_sym_mgr.get_last_index());
        // The target belongs to the loop body: after the loop it is one of the ways the loop can end (zero
        // iterations keep the previous value), so the previous binding is not overwritten. The section starts at
        // the target, and the target is visible only once the body starts (not in the iterable).
        let body_start = for_stmt.body.first().map(|stmt| TextSize::new(stmt.range().start().to_u32().saturating_sub(1)));
        scope_as_sym_mgr.add_section(for_stmt.target.range().start(), None);
        // every name of the target, nested and starred ones too (`for i, (k, *x) in ...`)
        let mut names = vec![];
        python_utils::target_names(&for_stmt.target, &mut names);
        for name in names {
            if binds {
                self.replace_named_exprs(session, &name.id, for_stmt.iter.range(), for_stmt.iter.range().end());
            }
            let variable = session.st_mut().add_new_variable(scope, &name.id, name.range);
            session.st_mut()[variable].bound_at = body_start;
            self.on_binding(session, scope, &name.id, None);
        }

        let (breaks, continues) = self.visit_loop_body(session, &for_stmt.body);
        let body_typing = self.snapshot_typing_state(session);
        let body_section = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());
        // `break` leaves the loop early and skips `else`; every other exit is normal completion (no items left),
        // after the last iteration or a `continue` of it
        let mut stmt_sections = breaks;
        let mut normal_exit = vec![previous_section.clone(), body_section];
        normal_exit.extend(continues);

        let loop_normal_typing = merge_typing_states(&[typing_after_iter, body_typing.clone()]);
        if !for_stmt.orelse.is_empty(){
            // `else` runs on normal completion: empty iterable (zero iterations) or after the last iteration, as in `while`
            session.st_mut().as_mut_symbol_mgr(scope).add_section(
                for_stmt.orelse[0].range().start(),
                Some(SectionIndex::OR(normal_exit))
            );
            self.restore_typing_state(session, &loop_normal_typing);
            self.visit_node(session, &for_stmt.orelse);
            let orelse_typing = self.snapshot_typing_state(session);
            let orelse_exits = self.body_always_exits(session, &for_stmt.orelse);
            // an `else` that leaves: only a `break` reaches the code after the loop
            if !orelse_exits || stmt_sections.is_empty() {
                stmt_sections.push(SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index()));
            }
            let after_typing = if orelse_exits { body_typing } else { orelse_typing };
            self.restore_typing_state(session, &after_typing);
        } else {
            stmt_sections.push(SectionIndex::OR(normal_exit));
            self.restore_typing_state(session, &loop_normal_typing);
        }

        session.st_mut().as_mut_symbol_mgr(scope).add_section(
            for_stmt.range().end() + TextSize::new(1),
            Some(SectionIndex::OR(stmt_sections))
        );
    }

    /// The current section leaves the `try` being built.
    fn leave_try(&mut self, session: &SessionInfo, kind: impl Fn(&mut LeaveSections) -> &mut Vec<SectionIndex>) {
        let scope = *self.sym_stack.last().unwrap();
        if let Some(leaving) = self.leave_sections.last_mut()
            && leaving.scope == scope
        {
            kind(leaving).push(SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index()));
        }
    }

    /// Visits a part of a `try` with `visit`: the sections that leave it.
    fn visit_leaving(
        &mut self,
        session: &mut SessionInfo,
        scope: SymbolKey,
        visit: impl FnOnce(&mut Self, &mut SessionInfo),
    ) -> LeaveSections {
        self.leave_sections.push(LeaveSections {
            scope,
            raises: vec![],
            returns: vec![],
        });
        visit(self, session);
        self.leave_sections.pop().unwrap()
    }

    fn visit_try(&mut self, session: &mut SessionInfo, try_stmt: &StmtTry) {
        // Try sections:
        // try block is always executed, so it has the same section as the one preceding it.
        // Finally is always executed if it exists, so it belongs to the lower section
        let scope = *self.sym_stack.last().unwrap();
        let typing_before_try = self.snapshot_typing_state(session);
        let leaving = [&self.break_sections, &self.continue_sections]
            .map(|sections| sections.last().map_or(0, |(_, sections)| sections.len()));
        let LeaveSections {
            raises, mut returns, ..
        } = self.visit_leaving(session, scope, |builder, session| {
            builder.visit_node(session, &try_stmt.body)
        });
        let typing_after_try_body = self.snapshot_typing_state(session);
        let mut typing_after_try = typing_after_try_body.clone();
        // the ways that leave the statement, through its `finally`
        let mut left_raises = vec![];
        let mut after_finally = None;
        if try_stmt.handlers.is_empty() {
            left_raises = raises.clone();
        } else {
            let mut handler_typing_states: Vec<TypingState> = vec![];
            let mut try_chain_typing = typing_after_try_body.clone();
            let mut orelse_exits = false;
            // Branching around except _T, except, and else act similar to if-elif-else
            // The direct link (eq. to empty section) to previous scope is always there
            // Unless both catch-all except and else clauses exist.
            let previous_section = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());
            let has_finally = !try_stmt.finalbody.is_empty();
            let body_exits = self.body_always_exits(session, &try_stmt.body);
            // the ways to the `finally`, also those that leave after it
            let mut stmt_sections = vec![previous_section.clone()];
            // the ways to the code after the statement: without an exception, the `else` runs after the body
            let mut after_sections = if body_exits || !try_stmt.orelse.is_empty() {
                vec![]
            } else {
                vec![previous_section.clone()]
            };
            let mut catch_all_except_exists = false;
            // what reaches a handler: the body may have left at a `raise`, too
            let handler_section = if raises.is_empty() || raises == [previous_section.clone()] {
                previous_section.clone()
            } else {
                SectionIndex::OR(
                    std::iter::once(previous_section.clone())
                        .chain(raises.iter().cloned())
                        .collect(),
                )
            };
            for handler in try_stmt.handlers.iter() {
                match handler {
                    ruff_python_ast::ExceptHandler::ExceptHandler(h) => {
                        if !catch_all_except_exists { catch_all_except_exists = h.type_.is_none()};
                        if h.body.is_empty() {
                            continue;
                        }
                        // Each handler is its own path: its bindings/aliases don't leak to the other branches.
                        self.restore_typing_state(session, &typing_before_try);
                        if let Some(type_) = h.type_.as_ref() {
                            self.visit_expr(session, type_);
                        }
                        // `except E as e`: a name of the handler, whose section starts at it, not of the code before it
                        session.st_mut().as_mut_symbol_mgr(scope).add_section(
                            h.name
                                .as_ref()
                                .map_or(h.body[0].range().start(), |name| name.range.start()),
                            Some(handler_section.clone()),
                        );
                        if let Some(name) = h.name.as_ref() {
                            session.st_mut().add_new_variable(scope, &name.id, name.range);
                            self.on_binding(session, scope, &name.id, None);
                        }
                        // the body may have left anywhere, before what it checks
                        self.end_narrowings(session, || type_narrowing::any_ending(h.body[0].range().start()));
                        let mut leaving =
                            self.visit_leaving(session, scope, |builder, session| builder.visit_node(session, &h.body));
                        left_raises.append(&mut leaving.raises);
                        returns.append(&mut leaving.returns);
                        let section = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());
                        let exits = self.body_always_exits(session, &h.body);
                        if !exits {
                            handler_typing_states.push(self.snapshot_typing_state(session));
                            after_sections.push(section.clone());
                        }
                        stmt_sections.push(section);
                    }
                }
            }
            if !try_stmt.orelse.is_empty(){
                if catch_all_except_exists{
                    stmt_sections.remove(0);
                }
                self.restore_typing_state(session, &typing_after_try_body);
                session.st_mut().as_mut_symbol_mgr(scope).add_section(
                    try_stmt.orelse[0].range().start(),
                    Some(previous_section.clone())
                );
                let mut leaving = self.visit_leaving(session, scope, |builder, session| {
                    builder.visit_node(session, &try_stmt.orelse)
                });
                left_raises.append(&mut leaving.raises);
                returns.append(&mut leaving.returns);
                try_chain_typing = self.snapshot_typing_state(session);
                orelse_exits = self.body_always_exits(session, &try_stmt.orelse);
                let section = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());
                if !body_exits && !orelse_exits {
                    after_sections.push(section.clone());
                }
                stmt_sections.push(section);
            }
            let normal_reaches_after = !body_exits && (try_stmt.orelse.is_empty() || !orelse_exits);
            typing_after_try = if normal_reaches_after {
                merge_try_typing_states(&try_chain_typing, &handler_typing_states)
            } else if handler_typing_states.len() == 1 {
                handler_typing_states.pop().unwrap()
            } else if !handler_typing_states.is_empty() {
                merge_typing_states(&handler_typing_states)
            } else {
                typing_before_try.clone()
            };
            // nothing reaches the code after it
            if after_sections.is_empty() {
                after_sections = stmt_sections.clone();
            }
            if !has_finally {
                stmt_sections = after_sections;
            } else if after_sections.len() < stmt_sections.len() {
                after_finally = Some(after_sections);
            }
            // Next section is either the start of the finally block, or right after the try block if finally does not exist
            let next_section_start = try_stmt.finalbody.first().map(|stmt| stmt.range().start()).unwrap_or(try_stmt.range().end() + TextSize::new(1));
            session.st_mut().as_mut_symbol_mgr(scope).add_section(
                next_section_start,
                Some(SectionIndex::OR(stmt_sections))
            );
        }
        // an outer `try` is left too
        let uncaught = !try_stmt
            .handlers
            .iter()
            .any(|h| h.as_except_handler().is_some_and(|h| h.type_.is_none()));
        if let Some(outer) = self.leave_sections.last_mut().filter(|outer| outer.scope == scope) {
            outer.returns.extend(returns.iter().cloned());
            outer.raises.extend(left_raises.iter().cloned());
            if uncaught && !try_stmt.handlers.is_empty() {
                outer.raises.extend(raises.iter().cloned());
            }
        }
        self.restore_typing_state(session, &typing_after_try);
        let Some(first) = try_stmt.finalbody.first() else {
            return;
        };
        // a `return` or a `raise` of the `try` runs the `finally`, not the code after it
        if uncaught && !try_stmt.handlers.is_empty() {
            left_raises.extend(raises);
        }
        let reached_index = session.st().as_symbol_mgr(scope).get_last_index();
        let reached = SectionIndex::INDEX(reached_index);
        // a `break` or a `continue` of the `try` runs the `finally` first
        let mut left: Vec<SectionIndex> = vec![];
        for (sections, before) in [&self.break_sections, &self.continue_sections].into_iter().zip(leaving) {
            if let Some((loop_scope, sections)) = sections.last()
                && *loop_scope == scope
            {
                left.extend(sections.iter().skip(before).cloned());
            }
        }
        let mut paths: Vec<SectionIndex> = vec![];
        for section in returns.into_iter().chain(left_raises).chain(left.iter().cloned()) {
            if section != reached && !paths.contains(&section) {
                paths.push(section);
            }
        }
        // the `finally` sees what the ways that leave through it bound
        let start = match paths.is_empty() {
            true => reached_index,
            false => {
                session
                    .st_mut()
                    .as_mut_symbol_mgr(scope)
                    .add_section(
                        first.range().start(),
                        Some(SectionIndex::OR(
                            std::iter::once(reached.clone()).chain(paths.iter().cloned()).collect(),
                        )),
                    )
                    .index
            }
        };
        self.end_narrowings(session, || type_narrowing::any_ending(first.range().start()));
        self.visit_node(session, &try_stmt.finalbody);
        let end = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());
        // a `break` or a `continue` goes on after the `finally` with what its own way bound, not what the others did
        if !left.is_empty() {
            for (sections, before) in [&mut self.break_sections, &mut self.continue_sections]
                .into_iter()
                .zip(leaving)
            {
                if let Some((loop_scope, sections)) = sections.last_mut()
                    && *loop_scope == scope
                {
                    sections.iter_mut().skip(before).for_each(|section| {
                        *section = SectionIndex::THROUGH(Box::new(end.clone()), start, Box::new(section.clone()));
                    });
                }
            }
        }
        // the code after it: what the `finally` binds, else what was bound on the ways that go on
        let normal = after_finally.or_else(|| (!paths.is_empty()).then(|| vec![reached]));
        if let Some(normal) = normal {
            let after = narrowing_anchor_after(try_stmt.range().end());
            let before = if normal.len() == 1 {
                normal[0].clone()
            } else {
                SectionIndex::OR(normal)
            };
            session.st_mut().as_mut_symbol_mgr(scope).add_section(
                after,
                Some(SectionIndex::THROUGH(Box::new(end), start, Box::new(before))),
            );
            self.end_narrowings(session, || type_narrowing::any_ending(after));
        }
    }

    fn visit_with(&mut self, session: &mut SessionInfo, with_stmt: &StmtWith) {
        for item in with_stmt.items.iter() {
            self.visit_expr(session, &item.context_expr);
            if let Some(var) = item.optional_vars.as_ref() {
                self.visit_expr(session, var);
                // `as (a, b)`, `as [a, *rest]`: names too
                let mut found = vec![];
                python_utils::target_names(var, &mut found);
                let parent = *self.sym_stack.last().unwrap();
                for name in found {
                    session
                        .sync_odoo
                        .symbol_table
                        .add_new_variable(parent, &name.id, name.range());
                    self.on_binding(session, parent, &name.id, None);
                }
            }
        }
        if let Some(item) = with_stmt.items.last() {
            self.end_narrowings(session, || type_narrowing::any_ending(item.range().end()));
        }
        self.visit_node(session, &with_stmt.body);
        self.end_narrowings(session, || {
            type_narrowing::any_ending(narrowing_anchor_after(with_stmt.range().end()))
        });
    }

    fn visit_match(&mut self, session: &mut SessionInfo, match_stmt: &StmtMatch) {
        // the names a pattern binds, at the names (`*rest`, `**rest`, `... as name`, `A(x=name)`)
        fn traverse_match(pattern: &Pattern, names: &mut Vec<(String, TextRange)>) {
            match pattern {
                Pattern::MatchValue(_) => {},
                Pattern::MatchSingleton(_) => {},
                Pattern::MatchSequence(match_sequence) => {
                    match_sequence.patterns.iter().for_each(|sequence_pattern| traverse_match(sequence_pattern, names));
                },
                Pattern::MatchMapping(match_mapping) => {
                    match_mapping.patterns.iter().for_each(|mapping_value_pattern| traverse_match(mapping_value_pattern, names));
                    if let Some(rest) = &match_mapping.rest {
                        names.push((rest.id.to_string(), rest.range));
                    }
                },
                Pattern::MatchClass(match_class) => {
                    match_class.arguments.patterns.iter().for_each(|class_arg_pattern| traverse_match(class_arg_pattern, names));
                    match_class
                        .arguments
                        .keywords
                        .iter()
                        .for_each(|keyword| traverse_match(&keyword.pattern, names));
                },
                Pattern::MatchStar(pattern_match_star) => {
                    if let Some(name) = &pattern_match_star.name { //if name is None, this is a wildcard pattern (*_)
                        names.push((name.id.to_string(), name.range));
                    }
                },
                Pattern::MatchAs(pattern_match_as) => {
                    if let Some(pattern) = &pattern_match_as.pattern {
                        traverse_match(pattern, names);
                    }
                    if let Some(name) = &pattern_match_as.name { //if name is None, this is a wildcard pattern (_)
                        names.push((name.id.to_string(), name.range));
                    }
                },
                Pattern::MatchOr(match_or) => {
                    match_or.patterns.iter().for_each(|pattern| traverse_match(pattern, names));
                },
            }
        }

        let scope = *self.sym_stack.last().unwrap();
        self.visit_expr(session, &match_stmt.subject);
        let typing_base = self.snapshot_typing_state(session);
        let mut runtime_typing_states: Vec<TypingState> = vec![];
        let mut irrefutable_case = false;
        let previous_section = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());
        let mut stmt_sections = vec![previous_section.clone()];
        let mut previous_remains = true;
        let mut ends = vec![];
        let subject_end = match_stmt.subject.range().end();
        self.end_narrowings(session, || type_narrowing::expr_endings(&match_stmt.subject));
        // the guard of a case that does not match runs before the next ones
        self.end_narrowings_at(session, subject_end, || {
            match_stmt
                .cases
                .iter()
                .filter_map(|case| case.guard.as_deref())
                .flat_map(type_narrowing::expr_endings)
                .collect()
        });
        for case in match_stmt.cases.iter() {
            self.restore_typing_state(session, &typing_base);
            if Self::matches_anything(case) {
                irrefutable_case = true;
            }
            if Self::matches_anything(case) && previous_remains {
                stmt_sections.remove(0); // When we have a wildcard pattern, previous section is shadowed
                previous_remains = false;
            }
            session.st_mut().as_mut_symbol_mgr(scope).add_section(
                case.range().start(),
                Some(previous_section.clone())
            );
            if let Some(check) = type_narrowing::match_pattern_check(&match_stmt.subject, &case.pattern)
                && let Some(shadowed) = Self::infer_narrowed_name(session, scope, &check, &match_stmt.subject)
            {
                self.declare_narrowing_for_check(session, scope, &check, &shadowed, case.range().start());
            }
            let mut pattern_names = vec![];
            traverse_match(&case.pattern, &mut pattern_names);
            for (name, range) in pattern_names {
                session.st_mut().add_new_variable(scope, &name, range);
                self.on_binding(session, scope, &name, None);
            }
            self.end_narrowings(session, || type_narrowing::pattern_endings(&case.pattern));
            if let Some(test_clause) = case.guard.as_deref() {
                self.visit_expr(session, test_clause);
                // `case A() as y if isinstance(y, B):`
                if let Some(first_stmt) = case.body.first() {
                    let section = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());
                    self.declare_narrowing_at(session, scope, test_clause, first_stmt.range().start(), Some(section), false);
                }
            }
            self.visit_node(session, &case.body);
            let section = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());
            let exits = self.body_always_exits(session, &case.body);
            if !exits {
                runtime_typing_states.push(self.snapshot_typing_state(session));
                stmt_sections.push(section.clone());
            }
            ends.push(section);
        }
        if !irrefutable_case {
            runtime_typing_states.push(typing_base.clone());
        }
        if runtime_typing_states.is_empty() {
            // every case leaves; keep the state at the match
            self.restore_typing_state(session, &typing_base);
        } else if runtime_typing_states.len() == 1 {
            let state = runtime_typing_states.pop().unwrap();
            self.restore_typing_state(session, &state);
        } else {
            let state = merge_typing_states(&runtime_typing_states);
            self.restore_typing_state(session, &state);
        }
        // nothing reaches the code after it
        if stmt_sections.is_empty() {
            stmt_sections = ends;
        }
        session.st_mut().as_mut_symbol_mgr(scope).add_section(
            match_stmt.range().end() + TextSize::new(1),
            Some(SectionIndex::OR(stmt_sections))
        );
    }

    fn visit_while(&mut self, session: &mut SessionInfo, while_stmt: &StmtWhile) {
        let scope = *self.sym_stack.last().unwrap();
        let scope_as_sym_mgr = session.st_mut().as_mut_symbol_mgr(scope);
        let previous_section = SectionIndex::INDEX(scope_as_sym_mgr.get_last_index());
        // what an iteration ends is ended in the next ones, before the test
        self.end_narrowings_at(session, while_stmt.test.range().start(), || {
            type_narrowing::while_endings(while_stmt)
        });
        // The test runs before the body and its sections start earlier, so visit it first
        self.visit_expr(session, &while_stmt.test);
        self.end_narrowings(session, || type_narrowing::expr_endings(&while_stmt.test));
        let typing_after_test = self.snapshot_typing_state(session);
        if let Some(first_body_stmt) = while_stmt.body.first() {
            let narrow_section = self.declare_narrowing_at(session, scope, &while_stmt.test, first_body_stmt.range().start(), None, false);
            session.st_mut().as_mut_symbol_mgr(scope).add_section(
                first_body_stmt.range().start(),
                narrow_section
            );
            self.end_narrowings_of_tests(session, &[&while_stmt.test], false, first_body_stmt.range().start());
        }
        let (breaks, continues) = self.visit_loop_body(session, &while_stmt.body);
        let body_typing = self.snapshot_typing_state(session);
        let scope_as_sym_mgr = session.st_mut().as_mut_symbol_mgr(scope);
        let body_section = SectionIndex::INDEX(scope_as_sym_mgr.get_last_index());
        // `while True:` ends only with a `break`: the code after it continues from them alone
        if Self::is_always_true(&while_stmt.test) && !breaks.is_empty() {
            session.st_mut().as_mut_symbol_mgr(scope).add_section(
                while_stmt.range().end() + TextSize::new(1),
                Some(SectionIndex::OR(breaks)),
            );
            return;
        }
        // Only a `break` reaches the code after the loop without the test having failed
        let mut stmt_sections = breaks;

        // The test fails before the first iteration or after some (the last one, or one a `continue` ends), so the
        // exit continues from all of them - otherwise what the body bound is invisible in `orelse`.
        let mut normal_exit = vec![previous_section, body_section];
        normal_exit.extend(continues);
        let exit_prev = SectionIndex::OR(normal_exit);
        // A normal (non-`break`) exit means the test was false. The narrowing sits between
        // `orelse` and the merge on purpose: it re-declares the checked name, shadowing the
        // body's binding of it, while other names still arrive through the merge.
        let false_branch_start = loop_exit_anchor(&while_stmt.orelse, while_stmt.range().end());
        let narrow_section = self.declare_narrowing_at(session, scope, &while_stmt.test, false_branch_start, Some(exit_prev.clone()), true);
        let false_branch_section = narrow_section.unwrap_or(exit_prev);

        let loop_normal_typing = merge_typing_states(&[typing_after_test, body_typing.clone()]);
        if !while_stmt.orelse.is_empty(){
            session.st_mut().as_mut_symbol_mgr(scope).add_section(
                while_stmt.orelse[0].range().start(),
                Some(false_branch_section)
            );
            self.end_narrowings_of_tests(session, &[&while_stmt.test], true, while_stmt.orelse[0].range().start());
            self.restore_typing_state(session, &loop_normal_typing);
            self.visit_node(session, &while_stmt.orelse);
            let orelse_typing = self.snapshot_typing_state(session);
            let orelse_exits = self.body_always_exits(session, &while_stmt.orelse);
            // an `else` that leaves: only a `break` reaches the code after the loop
            if !orelse_exits || stmt_sections.is_empty() {
                stmt_sections.push(SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index()));
            }
            let after_typing = if orelse_exits { body_typing } else { orelse_typing };
            self.restore_typing_state(session, &after_typing);
        } else {
            stmt_sections.push(false_branch_section);
            self.restore_typing_state(session, &loop_normal_typing);
        }

        let after_while = narrowing_anchor_after(while_stmt.range().end());
        session.st_mut().as_mut_symbol_mgr(scope).add_section(
            after_while,
            Some(SectionIndex::OR(stmt_sections))
        );
        if while_stmt.orelse.is_empty() {
            self.end_narrowings_of_tests(session, &[&while_stmt.test], true, after_while);
        }
    }
}

/// The literal prefix of the f-string `_name` of a class with bases (`_name = f'export.{name}'`).
fn dynamic_name_prefix(class_def: &StmtClassDef) -> Option<OYarn> {
    class_def
        .arguments
        .as_ref()
        .filter(|arguments| !arguments.args.is_empty())?;
    class_def
        .body
        .iter()
        .find_map(|stmt| {
            let Stmt::Assign(assign) = stmt else { return None };
            let Expr::FString(fstring) = assign.value.as_ref() else {
                return None;
            };
            assign
                .targets
                .iter()
                .any(|target| matches!(target, Expr::Name(name) if name.id == "_name"))
                .then(|| fstring_literal_prefix(fstring))
                .flatten()
        })
        .map(|prefix| oyarn!("{}", prefix))
}

/// The literal text of an f-string before its first interpolation (`'export.'` for `f'export.{name}'`), if any.
fn fstring_literal_prefix(fstring: &ruff_python_ast::ExprFString) -> Option<String> {
    let mut prefix = String::new();
    for part in fstring.value.iter() {
        match part {
            FStringPartRef::Literal(literal) => prefix.push_str(&literal.value),
            FStringPartRef::FString(fstr) => {
                for element in fstr.elements.iter() {
                    match element {
                        ruff_python_ast::InterpolatedStringElement::Literal(literal) => prefix.push_str(&literal.value),
                        ruff_python_ast::InterpolatedStringElement::Interpolation(_) => {
                            return (!prefix.is_empty()).then_some(prefix);
                        }
                    }
                }
            }
        }
    }
    None // no interpolation: the server evaluates it
}

/// Whether `func_def` passes other arguments on than its `*args` as given. `wrapped`: the parameters of the
/// function it is defined in, of which one is the function it wraps. It does when:
/// - `args` is bound again or deleted (`args = (cr,) + args`); reading it changes nothing (`len(args)`);
/// - a call passes `*args` on otherwise than last, after its own parameters in order: other positional
///   arguments (`f(cr, *args, **kwargs)`; `f(self, *args)` in `def wrapper(self, *args)` passes them on
///   unchanged), a part of them (`f(*args[1:])`);
/// - a call of one of `wrapped` is not this form (`f(cr)`, `f(first, cr, *rest)`), or adds a named keyword
///   (`f(*args, cr=cr, **kwargs)`).
///
/// `**kwargs` is not followed. Nested functions aside. False without `*args`.
fn changes_arguments(func_def: &StmtFunctionDef, wrapped: &[OYarn]) -> bool {
    use ruff_python_ast::visitor::{self, Visitor};
    let Some(vararg) = func_def
        .parameters
        .vararg
        .as_ref()
        .map(|vararg| vararg.name.id.as_str())
    else {
        return false;
    };
    let own: Vec<&str> = func_def
        .parameters
        .posonlyargs
        .iter()
        .chain(func_def.parameters.args.iter())
        .map(|param| param.parameter.name.id.as_str())
        .collect();
    struct Calls<'v> {
        vararg: &'v str,
        own: Vec<&'v str>,
        wrapped: &'v [OYarn],
        changes: bool,
    }
    impl<'a> Visitor<'a> for Calls<'_> {
        fn visit_stmt(&mut self, stmt: &'a Stmt) {
            if !matches!(stmt, Stmt::FunctionDef(_) | Stmt::ClassDef(_)) {
                visitor::walk_stmt(self, stmt);
            }
        }
        fn visit_expr(&mut self, expr: &'a Expr) {
            if let Expr::Call(call) = expr {
                let mentions = |e: &Expr| {
                    let mut names = NameFinder {
                        name: self.vararg,
                        found: false,
                    };
                    names.visit_expr(e);
                    names.found
                };
                let forwards = call
                    .arguments
                    .args
                    .iter()
                    .any(|arg| matches!(arg, Expr::Starred(starred) if mentions(&starred.value)));
                // its own parameters in order, then `*args`, last
                let is_vararg = |expr: &Expr| matches!(expr, Expr::Name(n) if n.id.as_str() == self.vararg);
                let unchanged = matches!(call.arguments.args.split_last(), Some((Expr::Starred(starred), before))
                    if is_vararg(&starred.value)
                        && before.len() == self.own.len()
                        && before
                            .iter()
                            .zip(self.own.iter())
                            .all(|(arg, own)| matches!(arg, Expr::Name(n) if n.id.as_str() == *own)));
                let of_wrapped = matches!(call.func.as_ref(), Expr::Name(n) if self.wrapped.iter().any(|name| name.as_str() == n.id.as_str()));
                if forwards && !unchanged
                    || of_wrapped && !(unchanged && call.arguments.keywords.iter().all(|keyword| keyword.arg.is_none()))
                {
                    self.changes = true;
                }
            }
            if matches!(expr, Expr::Name(n) if n.id.as_str() == self.vararg && !n.ctx.is_load()) {
                self.changes = true;
            }
            visitor::walk_expr(self, expr);
        }
    }
    struct NameFinder<'v> {
        name: &'v str,
        found: bool,
    }
    impl<'a> Visitor<'a> for NameFinder<'_> {
        fn visit_expr(&mut self, expr: &'a Expr) {
            if matches!(expr, Expr::Name(n) if n.id.as_str() == self.name) {
                self.found = true;
            }
            visitor::walk_expr(self, expr);
        }
    }
    let mut calls = Calls {
        vararg,
        own,
        wrapped,
        changes: false,
    };
    for stmt in func_def.body.iter() {
        calls.visit_stmt(stmt);
    }
    calls.changes
}

/// The innermost scope of `sym_stack` that is not a comprehension: where a `:=` binds (PEP 572).
pub fn comprehension_free_scope(session: &SessionInfo, sym_stack: &[SymbolKey]) -> SymbolKey {
    *sym_stack
        .iter()
        .rev()
        .find(|scope| !matches!(scope, SymbolKey::Function(f) if session.st()[*f].name == COMPREHENSION_NAME))
        .unwrap_or_else(|| sym_stack.last().unwrap())
}

/// The bindings of `name` in `scope` that lie in `value` and that `ends` accepts hold until `end`.
fn end_bindings(
    session: &mut SessionInfo,
    scope: SymbolKey,
    name: &str,
    value: TextRange,
    end: TextSize,
    ends: impl Fn(&VariableSymbol) -> bool,
) {
    let Some(sections) = session.st().as_symbol_mgr(scope).symbols().get(name) else {
        return;
    };
    let ended: Vec<VariableKey> = sections
        .values()
        .flatten()
        .filter_map(|&symbol| match symbol {
            SymbolKey::Variable(v) if value.contains_range(session.st()[v].range) && ends(&session.st()[v]) => Some(v),
            _ => None,
        })
        .collect();
    for variable in ended {
        session.st_mut()[variable].visibility_mut().until = Some(end);
    }
}

/// A docstring without the indentation of its source, as hover and signature help show it: the first line loses its
/// leading whitespace, the other lines their common indentation, and the blank lines at both ends go. What
/// `inspect.cleandoc` does, except that a tab counts as one character of indentation (no `expandtabs`) and that a
/// line of whitespace becomes empty.
pub(crate) fn clean_doc(doc: &str) -> String {
    let Some(first_end) = doc.find(['\n', '\r']) else {
        return doc.trim_whitespace_start().to_string();
    };
    // `rest` starts with the end of the first line: its first line is empty and does not count in the indentation
    let (first, rest) = doc.split_at(first_end);
    let first = first.trim_whitespace_start();
    if rest.trim().is_empty() {
        // `dedent` leaves a text of blank lines as it is
        return first.to_string();
    }
    let cleaned = format!("{first}{}", dedent(rest));
    cleaned.trim_matches(['\n', '\r']).to_string()
}

fn typing_import_kind(from_stmt: Option<&Identifier>, level: u32, alias: &Alias) -> Option<TypingAliasKind> {
    if from_stmt.is_none() && level == 0 {
        let module = alias.name.as_str();
        let first = module.split('.').next().unwrap_or("");
        let is_typing = if alias.asname.is_some() {
            matches!(module, "typing" | "typing_extensions")
        } else {
            matches!(first, "typing" | "typing_extensions")
        };
        is_typing.then_some(TypingAliasKind::Module)
    } else {
        // `from compat import TYPE_CHECKING` (or `from . import TYPE_CHECKING`) re-exports the typing constant;
        // this optimistic convention is only the fallback when the source module cannot be read statically.
        (alias.name.as_str() == "TYPE_CHECKING").then_some(TypingAliasKind::TypeChecking)
    }
}

/// Resolves imported typing aliases from the source AST, without resolving imports through the symbol table or
/// triggering a build: an import read while a file is being built must not build another file.
trait TypingImportResolver {
    fn imported_module_aliases(
        &self,
        current_path: &str,
        from_stmt: Option<&Identifier>,
        level: u32,
    ) -> Option<TypingAliases>;
}

fn static_file_text(session: &SessionInfo, path: &str) -> Option<String> {
    if let Some(file_info) = session.file_mgr().get_file_info(path)
        && let Some(document) = session.file_mgr()[file_info].text_document()
    {
        return Some(document.contents().to_string());
    }
    std::fs::read_to_string(path).ok()
}

fn push_module_file_candidates(candidates: &mut Vec<String>, target: &std::path::Path) {
    for file in [
        target.join("__init__.py"),
        target.join("__init__.pyi"),
        target.with_extension("py"),
        target.with_extension("pyi"),
    ] {
        if file.is_file() {
            let path = file.to_string_lossy().into_owned();
            if !candidates.contains(&path) {
                candidates.push(path);
            }
        }
    }
}

/// The source files an import may name, found on disk without building or mutating any symbol. Packages come
/// before modules, as in Python's import system.
fn static_import_module_paths(
    session: &SessionInfo,
    current_path: &str,
    from_stmt: Option<&Identifier>,
    level: u32,
) -> Vec<String> {
    let mut candidates = vec![];
    if level > 0 {
        let Some(mut directory) = std::path::Path::new(current_path).parent().map(std::path::Path::to_path_buf) else {
            return candidates;
        };
        for _ in 1..level {
            let Some(parent) = directory.parent().map(std::path::Path::to_path_buf) else {
                return candidates;
            };
            if parent == directory {
                return candidates;
            }
            directory = parent;
        }
        if let Some(module) = from_stmt {
            let mut target = directory;
            for part in module.as_str().split('.') {
                if part.is_empty() {
                    return candidates;
                }
                target.push(part);
            }
            push_module_file_candidates(&mut candidates, &target);
        } else {
            // `from . import name`: the name comes from the package's `__init__`.
            push_module_file_candidates(&mut candidates, &directory);
        }
        return candidates;
    }
    let Some(module) = from_stmt else {
        return candidates;
    };
    if module.as_str().is_empty() || module.as_str() == "typing" || module.as_str() == "typing_extensions" {
        return candidates;
    }
    let parts: Vec<&str> = module.as_str().split('.').collect();
    if parts.iter().any(|part| part.is_empty()) {
        return candidates;
    }
    // `odoo.addons.<addon>...` maps to the addon entry point's directory.
    for &entry in session.ep_mgr().addons_entry_points() {
        let Some(prefix) = session.ep_mgr()[entry].addon_to_odoo_tree() else {
            continue;
        };
        if prefix.len() <= parts.len()
            && prefix.iter().map(|part| part.as_str()).eq(parts[..prefix.len()].iter().copied())
        {
            let mut target = std::path::PathBuf::from(session.ep_mgr()[entry].path());
            for part in &parts[prefix.len()..] {
                target.push(part);
            }
            push_module_file_candidates(&mut candidates, &target);
        }
    }
    let mut roots: Vec<std::path::PathBuf> = vec![];
    if let Some(parent) = std::path::Path::new(current_path).parent() {
        roots.push(parent.to_path_buf());
    }
    if let Some(entry) = session.ep_mgr().main_entry_point() {
        roots.push(std::path::PathBuf::from(session.ep_mgr()[entry].path()));
    }
    if let Some(odoo_path) = session.sync_odoo.config.odoo_path() {
        roots.push(std::path::PathBuf::from(odoo_path));
    }
    for addons_path in session.sync_odoo.config.addons_paths() {
        roots.push(std::path::PathBuf::from(addons_path));
    }
    for &entry in session
        .ep_mgr()
        .builtins_entry_points()
        .iter()
        .chain(session.ep_mgr().public_entry_points().iter())
    {
        roots.push(std::path::PathBuf::from(session.ep_mgr()[entry].path()));
    }
    for &entry in session.ep_mgr().custom_entry_points() {
        let path = std::path::Path::new(session.ep_mgr()[entry].path());
        if path.is_dir() {
            roots.push(path.to_path_buf());
        } else if let Some(parent) = path.parent() {
            roots.push(parent.to_path_buf());
        }
    }
    let mut seen_roots = HashSet::default();
    for root in roots {
        if !seen_roots.insert(root.clone()) {
            continue;
        }
        let mut target = root;
        for part in &parts {
            target.push(part);
        }
        push_module_file_candidates(&mut candidates, &target);
    }
    candidates
}

const MAX_STATIC_IMPORT_DEPTH: usize = 64;

struct StaticTypingResolver<'s, 'a> {
    session: &'s SessionInfo<'a>,
    target: StaticTarget<'s>,
    cache: std::cell::RefCell<HashMap<String, Option<TypingAliases>>>,
    visiting: std::cell::RefCell<HashSet<String>>,
}

impl<'s, 'a> StaticTypingResolver<'s, 'a> {
    fn new(session: &'s SessionInfo<'a>) -> Self {
        Self {
            session,
            target: StaticTarget::of(session.sync_odoo),
            cache: std::cell::RefCell::new(HashMap::default()),
            visiting: std::cell::RefCell::new(HashSet::default()),
        }
    }

    fn module_aliases_for_path(&self, path: &str) -> Option<TypingAliases> {
        if let Some(cached) = self.cache.borrow().get(path) {
            return cached.clone();
        }
        if self.visiting.borrow().len() >= MAX_STATIC_IMPORT_DEPTH
            || !self.visiting.borrow_mut().insert(path.to_string())
        {
            return None;
        }
        let result = static_file_text(self.session, path).map(|text| {
            let parsed = ruff_python_parser::parse_unchecked_source(
                &text,
                ruff_python_ast::PySourceType::Python,
            );
            let suite = parsed.into_suite();
            collect_module_typing_aliases_with_resolver(
                suite.as_slice(),
                self.target,
                Some(path.to_string()),
                Some(self),
            )
        });
        self.visiting.borrow_mut().remove(path);
        self.cache.borrow_mut().insert(path.to_string(), result.clone());
        result
    }

    fn resolve_import_module(
        &self,
        current_path: &str,
        from_stmt: Option<&Identifier>,
        level: u32,
    ) -> Option<(String, TypingAliases)> {
        for path in static_import_module_paths(self.session, current_path, from_stmt, level) {
            if let Some(aliases) = self.module_aliases_for_path(&path) {
                return Some((path, aliases));
            }
        }
        None
    }
}

impl<'s, 'a> TypingImportResolver for StaticTypingResolver<'s, 'a> {
    fn imported_module_aliases(
        &self,
        current_path: &str,
        from_stmt: Option<&Identifier>,
        level: u32,
    ) -> Option<TypingAliases> {
        self.resolve_import_module(current_path, from_stmt, level)
            .map(|(_, aliases)| aliases)
    }
}

/// What a `from module import name` binds as a typing alias, reading the source module's final aliases from its
/// AST for a `TYPE_CHECKING` re-export. `None` when the source module cannot be resolved statically, so the
/// optimistic convention applies; `Some(None)` when the source shadows or does not bind the name.
fn static_import_typing_kind(
    session: &SessionInfo,
    source_file: SourceFileKey,
    from_stmt: Option<&Identifier>,
    level: u32,
    alias: &Alias,
) -> Option<Option<TypingAliasKind>> {
    let is_typing_from = level == 0
        && from_stmt.is_some_and(|module| matches!(module.as_str(), "typing" | "typing_extensions"));
    if is_typing_from || (from_stmt.is_none() && level == 0) || alias.name.as_str() != "TYPE_CHECKING" {
        return None;
    }
    let current_path = session.st().file_path(source_file);
    let resolver = StaticTypingResolver::new(session);
    let (_, aliases) = resolver.resolve_import_module(current_path, from_stmt, level)?;
    Some(aliases.imported_kind(alias.name.as_str()))
}

/// What an import binds as a typing alias, inspecting the source module's static aliases for a re-exported
/// `TYPE_CHECKING` (`from .compat import TYPE_CHECKING`), and falling back to the optimistic convention when
/// the source cannot be read.
fn typing_import_kind_for_alias(
    session: &SessionInfo,
    source_file: SourceFileKey,
    from_stmt: Option<&Identifier>,
    level: u32,
    alias: &Alias,
) -> Option<TypingAliasKind> {
    if let Some(kind) = static_import_typing_kind(session, source_file, from_stmt, level, alias) {
        return kind;
    }
    typing_import_kind(from_stmt, level, alias)
}

fn parameter_names(parameters: &Parameters) -> Vec<String> {
    let mut names = vec![];
    for parameter in parameters.posonlyargs.iter().chain(parameters.args.iter()).chain(parameters.kwonlyargs.iter()) {
        names.push(parameter.parameter.name.id.to_string());
    }
    if let Some(argument) = parameters.vararg.as_deref() {
        names.push(argument.name.id.to_string());
    }
    if let Some(argument) = parameters.kwarg.as_deref() {
        names.push(argument.name.id.to_string());
    }
    names
}

#[derive(Debug, Default)]
struct ScopeBindings {
    locals: HashSet<String>,
    globals: HashSet<String>,
    nonlocals: HashSet<String>,
}

fn collect_target_names_into(target: &Expr, names: &mut HashSet<String>) {
    match target {
        Expr::Name(name) => {
            names.insert(name.id.to_string());
        },
        Expr::Tuple(tuple) => tuple.elts.iter().for_each(|element| collect_target_names_into(element, names)),
        Expr::List(list) => list.elts.iter().for_each(|element| collect_target_names_into(element, names)),
        Expr::Starred(starred) => collect_target_names_into(&starred.value, names),
        _ => {},
    }
}

fn collect_pattern_bindings(pattern: &Pattern, names: &mut HashSet<String>) {
    match pattern {
        Pattern::MatchValue(_) | Pattern::MatchSingleton(_) => {},
        Pattern::MatchSequence(sequence) => sequence.patterns.iter().for_each(|pattern| collect_pattern_bindings(pattern, names)),
        Pattern::MatchMapping(mapping) => {
            mapping.patterns.iter().for_each(|pattern| collect_pattern_bindings(pattern, names));
            if let Some(rest) = mapping.rest.as_ref() {
                names.insert(rest.id.to_string());
            }
        },
        Pattern::MatchClass(class) => {
            class.arguments.patterns.iter().for_each(|pattern| collect_pattern_bindings(pattern, names));
            class.arguments.keywords.iter().for_each(|keyword| collect_pattern_bindings(&keyword.pattern, names));
        },
        Pattern::MatchStar(star) => {
            if let Some(name) = star.name.as_ref() {
                names.insert(name.id.to_string());
            }
        },
        Pattern::MatchAs(as_pattern) => {
            if let Some(pattern) = as_pattern.pattern.as_ref() {
                collect_pattern_bindings(pattern, names);
            }
            if let Some(name) = as_pattern.name.as_ref() {
                names.insert(name.id.to_string());
            }
        },
        Pattern::MatchOr(or_pattern) => or_pattern.patterns.iter().for_each(|pattern| collect_pattern_bindings(pattern, names)),
    }
}

/// Names bound by `:=` in `expr` that belong to the scope of `expr` (PEP 572: a walrus in a comprehension binds
/// in the enclosing non-comprehension scope; a lambda's body is its own scope, its defaults belong to the enclosing
/// one).
fn collect_named_expr_bindings(expr: &Expr, names: &mut HashSet<String>) {
    use ruff_python_ast::visitor::{self, Visitor};
    struct Collector<'n> {
        names: &'n mut HashSet<String>,
    }
    impl<'a> Visitor<'a> for Collector<'_> {
        fn visit_expr(&mut self, expr: &'a Expr) {
            match expr {
                Expr::Named(named) => {
                    collect_target_names_into(&named.target, self.names);
                    self.visit_expr(&named.value);
                },
                Expr::Lambda(lambda) => {
                    if let Some(parameters) = lambda.parameters.as_deref() {
                        for parameter in parameters.iter() {
                            if let Some(default) = parameter.default() {
                                self.visit_expr(default);
                            }
                        }
                    }
                },
                _ => visitor::walk_expr(self, expr),
            }
        }
    }
    let mut collector = Collector { names };
    collector.visit_expr(expr);
}

fn parameter_annotations(parameters: &Parameters) -> impl Iterator<Item = &Expr> {
    parameters
        .posonlyargs
        .iter()
        .chain(parameters.args.iter())
        .chain(parameters.kwonlyargs.iter())
        .filter_map(|arg| arg.parameter.annotation.as_deref())
        .chain(parameters.vararg.iter().filter_map(|arg| arg.annotation.as_deref()))
        .chain(parameters.kwarg.iter().filter_map(|arg| arg.annotation.as_deref()))
}

fn collect_scope_bindings(stmts: &[Stmt]) -> ScopeBindings {
    fn bind_expr(expr: &Expr, bindings: &mut ScopeBindings) {
        collect_named_expr_bindings(expr, &mut bindings.locals);
    }
    fn collect_stmt(stmt: &Stmt, bindings: &mut ScopeBindings) {
        match stmt {
            Stmt::FunctionDef(function) => {
                bindings.locals.insert(function.name.id.to_string());
                // decorators and defaults are evaluated in the enclosing scope
                for expression in python_utils::expressions_of_def(function) {
                    bind_expr(expression, bindings);
                }
                for annotation in parameter_annotations(&function.parameters).chain(function.returns.as_deref()) {
                    bind_expr(annotation, bindings);
                }
            },
            Stmt::ClassDef(class) => {
                bindings.locals.insert(class.name.id.to_string());
                for expression in python_utils::expressions_of_class(class) {
                    bind_expr(expression, bindings);
                }
            },
            Stmt::Assign(assign) => {
                for target in assign.targets.iter() {
                    collect_target_names_into(target, &mut bindings.locals);
                    bind_expr(target, bindings);
                }
                bind_expr(&assign.value, bindings);
            },
            Stmt::AnnAssign(assign) => {
                collect_target_names_into(&assign.target, &mut bindings.locals);
                bind_expr(&assign.target, bindings);
                bind_expr(&assign.annotation, bindings);
                if let Some(value) = assign.value.as_ref() {
                    bind_expr(value, bindings);
                }
            },
            Stmt::AugAssign(assign) => {
                collect_target_names_into(&assign.target, &mut bindings.locals);
                bind_expr(&assign.target, bindings);
                bind_expr(&assign.value, bindings);
            },
            Stmt::Delete(delete) => {
                for target in delete.targets.iter() {
                    collect_target_names_into(target, &mut bindings.locals);
                    bind_expr(target, bindings);
                }
            },
            Stmt::Expr(expr) => bind_expr(&expr.value, bindings),
            Stmt::Return(stmt) => {
                if let Some(value) = stmt.value.as_ref() {
                    bind_expr(value, bindings);
                }
            },
            Stmt::Raise(stmt) => {
                if let Some(exc) = stmt.exc.as_ref() {
                    bind_expr(exc, bindings);
                }
                if let Some(cause) = stmt.cause.as_ref() {
                    bind_expr(cause, bindings);
                }
            },
            Stmt::Assert(stmt) => {
                bind_expr(&stmt.test, bindings);
                if let Some(msg) = stmt.msg.as_ref() {
                    bind_expr(msg, bindings);
                }
            },
            Stmt::For(for_stmt) => {
                collect_target_names_into(&for_stmt.target, &mut bindings.locals);
                bind_expr(&for_stmt.target, bindings);
                bind_expr(&for_stmt.iter, bindings);
                for stmt in for_stmt.body.iter().chain(for_stmt.orelse.iter()) {
                    collect_stmt(stmt, bindings);
                }
            },
            Stmt::While(while_stmt) => {
                bind_expr(&while_stmt.test, bindings);
                for stmt in while_stmt.body.iter().chain(while_stmt.orelse.iter()) {
                    collect_stmt(stmt, bindings);
                }
            },
            Stmt::If(if_stmt) => {
                bind_expr(&if_stmt.test, bindings);
                for stmt in if_stmt.body.iter() {
                    collect_stmt(stmt, bindings);
                }
                for clause in if_stmt.elif_else_clauses.iter() {
                    if let Some(test) = clause.test.as_ref() {
                        bind_expr(test, bindings);
                    }
                    for stmt in clause.body.iter() {
                        collect_stmt(stmt, bindings);
                    }
                }
            },
            Stmt::With(with_stmt) => {
                for item in with_stmt.items.iter() {
                    bind_expr(&item.context_expr, bindings);
                    if let Some(vars) = item.optional_vars.as_ref() {
                        collect_target_names_into(vars, &mut bindings.locals);
                        bind_expr(vars, bindings);
                    }
                }
                for stmt in with_stmt.body.iter() {
                    collect_stmt(stmt, bindings);
                }
            },
            Stmt::Try(try_stmt) => {
                for stmt in try_stmt.body.iter().chain(try_stmt.orelse.iter()).chain(try_stmt.finalbody.iter()) {
                    collect_stmt(stmt, bindings);
                }
                for handler in try_stmt.handlers.iter() {
                    let ruff_python_ast::ExceptHandler::ExceptHandler(handler) = handler;
                    if let Some(type_) = handler.type_.as_ref() {
                        bind_expr(type_, bindings);
                    }
                    if let Some(name) = handler.name.as_ref() {
                        bindings.locals.insert(name.id.to_string());
                    }
                    for stmt in handler.body.iter() {
                        collect_stmt(stmt, bindings);
                    }
                }
            },
            Stmt::Match(match_stmt) => {
                bind_expr(&match_stmt.subject, bindings);
                for case in match_stmt.cases.iter() {
                    collect_pattern_bindings(&case.pattern, &mut bindings.locals);
                    if let Some(guard) = case.guard.as_ref() {
                        bind_expr(guard, bindings);
                    }
                    for stmt in case.body.iter() {
                        collect_stmt(stmt, bindings);
                    }
                }
            },
            Stmt::Import(import_stmt) => {
                for alias in import_stmt.names.iter() {
                    let bound = alias.asname.as_ref().map(|name| name.id.as_str()).unwrap_or_else(|| alias.name.as_str().split('.').next().unwrap_or(""));
                    bindings.locals.insert(bound.to_string());
                }
            },
            Stmt::ImportFrom(import_stmt) => {
                for alias in import_stmt.names.iter() {
                    if alias.name.as_str() == "*" {
                        continue;
                    }
                    let bound = alias.asname.as_ref().map(|name| name.id.as_str()).unwrap_or_else(|| alias.name.as_str());
                    bindings.locals.insert(bound.to_string());
                }
            },
            Stmt::TypeAlias(alias) => {
                if let Expr::Name(name) = alias.name.as_ref() {
                    bindings.locals.insert(name.id.to_string());
                }
                bind_expr(&alias.value, bindings);
            },
            Stmt::Global(global) => {
                for name in global.names.iter() {
                    bindings.globals.insert(name.id.to_string());
                }
            },
            Stmt::Nonlocal(nonlocal) => {
                for name in nonlocal.names.iter() {
                    bindings.nonlocals.insert(name.id.to_string());
                }
            },
            _ => {},
        }
    }
    let mut bindings = ScopeBindings::default();
    for stmt in stmts.iter() {
        collect_stmt(stmt, &mut bindings);
    }
    for name in bindings.globals.iter().chain(bindings.nonlocals.iter()) {
        bindings.locals.remove(name);
    }
    bindings
}

fn enclosing_typing_scopes(table: &SymbolTable, function: FunctionKey) -> Vec<TypingScope> {
    let mut functions = vec![];
    let mut current = table.parent(SymbolKey::Function(function));
    while let Some(parent) = current {
        match parent {
            SymbolKey::Function(f) => {
                functions.push(f);
                current = table.parent(parent);
            },
            // Methods do not see the namespaces of enclosing classes.
            SymbolKey::Class(_) => current = table.parent(parent),
            _ => break,
        }
    }
    functions
        .into_iter()
        .rev()
        .map(|f| {
            table[f]
                .typing_scope
                .as_deref()
                .cloned()
                .unwrap_or_else(|| TypingScope::new(TypingScopeKind::Function, Some(SymbolKey::Function(f))))
        })
        .collect()
}

fn is_in_type_checking_only_scope(table: &SymbolTable, symbol: SymbolKey) -> bool {
    let mut current = Some(symbol);
    while let Some(key) = current {
        if table.is_type_checking_only(key) {
            return true;
        }
        if matches!(key, SymbolKey::File(_) | SymbolKey::Module(_) | SymbolKey::PythonPackage(_)) {
            break;
        }
        current = table.parent(key);
    }
    false
}

/// Whether a test whose typing-branch resolution is `branch` can be true at run time (`TYPE_CHECKING` is false).
fn test_can_be_true_in_runtime(branch: Option<bool>) -> bool {
    branch != Some(true)
}

/// Whether a test whose typing-branch resolution is `branch` can be false at run time.
fn test_can_be_false_in_runtime(branch: Option<bool>) -> bool {
    branch != Some(false)
}

fn test_can_be_true_in_typecheck(branch: Option<bool>) -> bool {
    branch != Some(false)
}

fn test_can_be_false_in_typecheck(branch: Option<bool>) -> bool {
    branch != Some(true)
}

fn merge_typing_aliases(states: &[&TypingAliases]) -> TypingAliases {
    if states.is_empty() {
        return TypingAliases::default();
    }
    if states.len() == 1 {
        return states[0].clone();
    }
    let mut names: HashSet<String> = HashSet::default();
    for state in states {
        names.extend(state.typing_modules.iter().cloned());
        names.extend(state.type_checking_names.iter().cloned());
        names.extend(state.shadowed_names.iter().cloned());
    }
    let mut result = TypingAliases::default();
    for name in names {
        let mut resolved = states.iter().map(|state| state.resolve(&name));
        let first = resolved.next().unwrap();
        if resolved.all(|kind| kind == first) {
            match first {
                Some(kind) => result.set(&name, Some(kind)),
                None => result.shadow(&name),
            }
        } else {
            // One branch may bind something else: conservatively shadow it.
            result.shadow(&name);
        }
    }
    result
}

fn merge_typing_scopes(states: &[&[TypingScope]]) -> Vec<TypingScope> {
    if states.is_empty() {
        return vec![];
    }
    let len = states[0].len();
    if states.iter().any(|state| state.len() != len) {
        return states[0].to_vec();
    }
    let mut result = Vec::with_capacity(len);
    for (index, first_frame) in states[0].iter().enumerate() {
        let mut scope = first_frame.clone();
        scope.modules.clear();
        scope.checks.clear();
        scope.shadowed.clear();
        for state in states.iter().skip(1) {
            scope.globals.extend(state[index].globals.iter().cloned());
            scope.nonlocals.extend(state[index].nonlocals.iter().cloned());
        }
        let mut names: HashSet<String> = HashSet::default();
        for state in states {
            let frame = &state[index];
            names.extend(frame.modules.iter().cloned());
            names.extend(frame.checks.iter().cloned());
            names.extend(frame.shadowed.iter().cloned());
        }
        for name in names {
            let bindings: Vec<TypingLocalBinding> = states.iter().map(|state| state[index].local_binding(&name)).collect();
            let binding = if bindings.iter().all(|binding| *binding == bindings[0]) {
                bindings[0]
            } else {
                TypingLocalBinding::Shadowed
            };
            scope.set_local_binding(&name, binding);
        }
        result.push(scope);
    }
    result
}

fn merge_typing_states(states: &[TypingState]) -> TypingState {
    if states.is_empty() {
        return TypingState { aliases: TypingAliases::default(), scopes: vec![] };
    }
    if states.len() == 1 {
        return states[0].clone();
    }
    let alias_states: Vec<&TypingAliases> = states.iter().map(|state| &state.aliases).collect();
    let aliases = merge_typing_aliases(&alias_states);
    let scope_states: Vec<&[TypingScope]> = states.iter().map(|state| state.scopes.as_slice()).collect();
    let scopes = merge_typing_scopes(&scope_states);
    TypingState { aliases, scopes }
}

fn merge_try_typing_aliases(priority: &TypingAliases, alternatives: &[TypingAliases]) -> TypingAliases {
    if alternatives.is_empty() {
        return priority.clone();
    }
    let mut refs: Vec<&TypingAliases> = vec![priority];
    refs.extend(alternatives.iter());
    let mut merged = merge_typing_aliases(&refs);
    let mut names: HashSet<String> = HashSet::default();
    for state in refs {
        names.extend(state.typing_modules.iter().cloned());
        names.extend(state.type_checking_names.iter().cloned());
        names.extend(state.shadowed_names.iter().cloned());
    }
    names.extend(["typing", "typing_extensions", "TYPE_CHECKING"].into_iter().map(|name| name.to_string()));
    for name in names {
        if let Some(kind) = priority.resolve(&name) {
            // The normal path of a `try` keeps its typing alias over an `except` fallback assignment.
            merged.set(&name, Some(kind));
        }
    }
    merged
}

fn merge_try_typing_states(priority: &TypingState, alternatives: &[TypingState]) -> TypingState {
    if alternatives.is_empty() {
        return priority.clone();
    }
    let mut states: Vec<&TypingState> = vec![priority];
    states.extend(alternatives.iter());
    let alternative_aliases: Vec<TypingAliases> = alternatives.iter().map(|state| &state.aliases).cloned().collect();
    let scope_states: Vec<&[TypingScope]> = states.iter().map(|state| state.scopes.as_slice()).collect();
    let mut merged = TypingState {
        aliases: merge_try_typing_aliases(&priority.aliases, &alternative_aliases),
        scopes: merge_typing_scopes(&scope_states),
    };
    if priority.scopes.len() == merged.scopes.len() {
        for (priority_scope, merged_scope) in priority.scopes.iter().zip(merged.scopes.iter_mut()) {
            let mut names: HashSet<String> = HashSet::default();
            names.extend(priority_scope.modules.iter().cloned());
            names.extend(priority_scope.checks.iter().cloned());
            for name in names {
                let binding = priority_scope.local_binding(&name);
                if matches!(binding, TypingLocalBinding::Module | TypingLocalBinding::TypeChecking) {
                    merged_scope.set_local_binding(&name, binding);
                }
            }
        }
    }
    merged
}

fn apply_expression_shadowing(expr: &Expr, aliases: &mut TypingAliases) {
    let mut names = HashSet::default();
    collect_named_expr_bindings(expr, &mut names);
    for name in names {
        aliases.set(&name, None);
    }
}

fn merge_owned_aliases(states: Vec<TypingAliases>) -> TypingAliases {
    match states.len() {
        0 => TypingAliases::default(),
        1 => states.into_iter().next().unwrap(),
        _ => {
            let refs: Vec<&TypingAliases> = states.iter().collect();
            merge_typing_aliases(&refs)
        },
    }
}

#[derive(Clone, Debug)]
enum ModuleSimulationMode {
    /// Top-level module code: every binding and expression belongs to the module namespace.
    Module,
    /// A class body: only names declared `global` write to the module namespace; its own namespace is local.
    Class { globals: HashSet<String> },
}

impl ModuleSimulationMode {
    fn updates_module(&self, name: &str) -> bool {
        match self {
            Self::Module => true,
            Self::Class { globals } => globals.contains(name),
        }
    }

    fn expressions_affect_module(&self) -> bool {
        matches!(self, Self::Module)
    }
}

struct ModuleTypingSimulator<'t, 'r> {
    target: StaticTarget<'t>,
    file_path: Option<String>,
    resolver: Option<&'r dyn TypingImportResolver>,
}

impl<'t, 'r> ModuleTypingSimulator<'t, 'r> {
    fn import_kind(&mut self, from_stmt: Option<&Identifier>, level: u32, alias: &Alias) -> Option<TypingAliasKind> {
        let is_typing_from = level == 0
            && from_stmt.is_some_and(|module| matches!(module.as_str(), "typing" | "typing_extensions"));
        if !is_typing_from
            && alias.name.as_str() == "TYPE_CHECKING"
            && let (Some(path), Some(resolver)) = (self.file_path.as_deref(), self.resolver)
            && let Some(aliases) = resolver.imported_module_aliases(path, from_stmt, level)
        {
            return aliases.imported_kind(alias.name.as_str());
        }
        typing_import_kind(from_stmt, level, alias)
    }

    fn star_import_bindings(
        &mut self,
        from_stmt: Option<&Identifier>,
        level: u32,
        _alias: &Alias,
    ) -> Vec<(String, Option<TypingAliasKind>)> {
        if level == 0 && from_stmt.is_some_and(|module| matches!(module.as_str(), "typing" | "typing_extensions")) {
            return vec![(String::from("TYPE_CHECKING"), Some(TypingAliasKind::TypeChecking))];
        }
        if let (Some(path), Some(resolver)) = (self.file_path.as_deref(), self.resolver)
            && let Some(aliases) = resolver.imported_module_aliases(path, from_stmt, level)
        {
            return aliases.explicit_bindings();
        }
        vec![]
    }

    fn shadow_expr(&self, expr: &Expr, aliases: &mut TypingAliases, mode: &ModuleSimulationMode) {
        if mode.expressions_affect_module() {
            apply_expression_shadowing(expr, aliases);
        }
    }

    fn shadow_target(&self, target: &Expr, aliases: &mut TypingAliases, mode: &ModuleSimulationMode) {
        self.shadow_expr(target, aliases, mode);
        let mut names = HashSet::default();
        collect_target_names_into(target, &mut names);
        for name in names {
            if mode.updates_module(&name) {
                aliases.set(&name, None);
            }
        }
    }

    fn simulate_stmts(&mut self, stmts: &[Stmt], aliases: &mut TypingAliases, mode: &ModuleSimulationMode) -> bool {
        let mut reaches = true;
        for stmt in stmts {
            if !reaches {
                break;
            }
            reaches = self.simulate_stmt(stmt, aliases, mode);
        }
        reaches
    }

    fn simulate_stmt(&mut self, stmt: &Stmt, aliases: &mut TypingAliases, mode: &ModuleSimulationMode) -> bool {
        match stmt {
            Stmt::Import(import_stmt) => {
                for alias in import_stmt.names.iter() {
                    let bound = alias
                        .asname
                        .as_ref()
                        .map(|name| name.id.as_str())
                        .unwrap_or_else(|| alias.name.as_str().split('.').next().unwrap_or(""));
                    if mode.updates_module(bound) {
                        let kind = self.import_kind(None, 0, alias);
                        aliases.set(bound, kind);
                    }
                }
            },
            Stmt::ImportFrom(import_from_stmt) => {
                if import_from_stmt.module.is_none() && import_from_stmt.level == 0 {
                    return true;
                }
                for alias in import_from_stmt.names.iter() {
                    if alias.name.as_str() == "*" {
                        let bindings = self.star_import_bindings(
                            import_from_stmt.module.as_ref(),
                            import_from_stmt.level,
                            alias,
                        );
                        for (name, kind) in bindings {
                            if mode.updates_module(&name) {
                                aliases.set(&name, kind);
                            }
                        }
                        continue;
                    }
                    let bound = alias
                        .asname
                        .as_ref()
                        .map(|name| name.id.as_str())
                        .unwrap_or_else(|| alias.name.as_str());
                    if mode.updates_module(bound) {
                        let kind = self.import_kind(import_from_stmt.module.as_ref(), import_from_stmt.level, alias);
                        aliases.set(bound, kind);
                    }
                }
            },
            Stmt::Assign(assign) => {
                for target_expr in assign.targets.iter() {
                    self.shadow_target(target_expr, aliases, mode);
                }
                self.shadow_expr(&assign.value, aliases, mode);
            },
            Stmt::AnnAssign(assign) => {
                self.shadow_expr(&assign.target, aliases, mode);
                if let Some(value) = assign.value.as_ref() {
                    self.shadow_expr(value, aliases, mode);
                    let mut names = HashSet::default();
                    collect_target_names_into(&assign.target, &mut names);
                    for name in names {
                        if mode.updates_module(&name) {
                            aliases.set(&name, None);
                        }
                    }
                }
            },
            Stmt::AugAssign(assign) => {
                self.shadow_target(&assign.target, aliases, mode);
                self.shadow_expr(&assign.value, aliases, mode);
            },
            Stmt::Delete(delete) => {
                for target in delete.targets.iter() {
                    self.shadow_target(target, aliases, mode);
                }
            },
            Stmt::Expr(expr) => self.shadow_expr(&expr.value, aliases, mode),
            Stmt::Return(stmt) => {
                if let Some(value) = stmt.value.as_ref() {
                    self.shadow_expr(value, aliases, mode);
                }
                return false;
            },
            Stmt::Raise(stmt) => {
                if let Some(exc) = stmt.exc.as_ref() {
                    self.shadow_expr(exc, aliases, mode);
                }
                if let Some(cause) = stmt.cause.as_ref() {
                    self.shadow_expr(cause, aliases, mode);
                }
                return false;
            },
            Stmt::Assert(stmt) => {
                self.shadow_expr(&stmt.test, aliases, mode);
                if let Some(msg) = stmt.msg.as_ref() {
                    self.shadow_expr(msg, aliases, mode);
                }
            },
            Stmt::FunctionDef(function) => {
                if mode.expressions_affect_module() {
                    for expression in python_utils::expressions_of_def(function) {
                        apply_expression_shadowing(expression, aliases);
                    }
                }
                if mode.updates_module(function.name.id.as_str()) {
                    aliases.set(function.name.id.as_str(), None);
                }
            },
            Stmt::ClassDef(class) => return self.simulate_class_def(class, aliases, mode),
            Stmt::TypeAlias(alias) => {
                self.shadow_expr(&alias.value, aliases, mode);
                if let Expr::Name(name) = alias.name.as_ref()
                    && mode.updates_module(name.id.as_str())
                {
                    aliases.set(name.id.as_str(), None);
                }
            },
            Stmt::If(if_stmt) => return self.simulate_if(if_stmt, aliases, mode),
            Stmt::Try(try_stmt) => return self.simulate_try(try_stmt, aliases, mode),
            Stmt::For(for_stmt) => return self.simulate_for(for_stmt, aliases, mode),
            Stmt::While(while_stmt) => return self.simulate_while(while_stmt, aliases, mode),
            Stmt::With(with_stmt) => {
                for item in with_stmt.items.iter() {
                    self.shadow_expr(&item.context_expr, aliases, mode);
                    if let Some(vars) = item.optional_vars.as_ref() {
                        self.shadow_target(vars, aliases, mode);
                    }
                }
                return self.simulate_stmts(&with_stmt.body, aliases, mode);
            },
            Stmt::Match(match_stmt) => return self.simulate_match(match_stmt, aliases, mode),
            Stmt::Break(_) | Stmt::Continue(_) => return false,
            Stmt::Global(_) | Stmt::Nonlocal(_) | Stmt::Pass(_) | Stmt::IpyEscapeCommand(_) => {},
        }
        true
    }

    fn simulate_class_def(&mut self, class: &StmtClassDef, aliases: &mut TypingAliases, mode: &ModuleSimulationMode) -> bool {
        if mode.expressions_affect_module() {
            for expression in python_utils::expressions_of_class(class) {
                apply_expression_shadowing(expression, aliases);
            }
        }
        let globals = collect_scope_bindings(&class.body).globals;
        let class_mode = ModuleSimulationMode::Class { globals };
        let body_reaches = self.simulate_stmts(&class.body, aliases, &class_mode);
        if body_reaches && mode.updates_module(class.name.id.as_str()) {
            aliases.set(class.name.id.as_str(), None);
        }
        body_reaches
    }

    fn simulate_if(&mut self, if_stmt: &StmtIf, aliases: &mut TypingAliases, mode: &ModuleSimulationMode) -> bool {
        let reachable = crate::core::static_condition::reachable_bodies(if_stmt, self.target);
        let initial_state = aliases.clone();
        let initial_branch = type_checking_branch_resolved(&if_stmt.test, &|name| initial_state.resolve(name));
        let mut runtime_reaches_test = true;
        let runtime_body = runtime_reaches_test && test_can_be_true_in_runtime(initial_branch);
        runtime_reaches_test = runtime_reaches_test && test_can_be_false_in_runtime(initial_branch);
        let mut after_initial_test = initial_state.clone();
        self.shadow_expr(&if_stmt.test, &mut after_initial_test, mode);
        let typing_after_initial_test = after_initial_test.clone();
        let mut tests_chain_state = after_initial_test;
        let mut states = vec![];
        if reachable.first() == Some(&true) && runtime_body {
            let mut state = tests_chain_state.clone();
            if self.simulate_stmts(&if_stmt.body, &mut state, mode) {
                states.push(state);
            }
        }
        for (clause_index, clause) in if_stmt.elif_else_clauses.iter().enumerate() {
            if let Some(test) = clause.test.as_ref() {
                let branch = type_checking_branch_resolved(test, &|name| tests_chain_state.resolve(name));
                let runtime_body = runtime_reaches_test && test_can_be_true_in_runtime(branch);
                runtime_reaches_test = runtime_reaches_test && test_can_be_false_in_runtime(branch);
                self.shadow_expr(test, &mut tests_chain_state, mode);
                if reachable.get(clause_index + 1) == Some(&true) && runtime_body {
                    let mut state = tests_chain_state.clone();
                    if self.simulate_stmts(&clause.body, &mut state, mode) {
                        states.push(state);
                    }
                }
            } else if reachable.get(clause_index + 1) == Some(&true) && runtime_reaches_test {
                let mut state = tests_chain_state.clone();
                if self.simulate_stmts(&clause.body, &mut state, mode) {
                    states.push(state);
                }
            }
        }
        let has_else = if_stmt.elif_else_clauses.last().is_some_and(|clause| clause.test.is_none());
        if !has_else && runtime_reaches_test {
            let static_taken = std::iter::once(&*if_stmt.test)
                .chain(if_stmt.elif_else_clauses.iter().filter_map(|clause| clause.test.as_ref()))
                .any(|test| crate::core::static_condition::evaluate(test, self.target) == Some(true));
            if !static_taken {
                states.push(tests_chain_state);
            }
        }
        if states.is_empty() {
            *aliases = typing_after_initial_test;
            return false;
        }
        *aliases = merge_owned_aliases(states);
        true
    }

    fn simulate_try(&mut self, try_stmt: &StmtTry, aliases: &mut TypingAliases, mode: &ModuleSimulationMode) -> bool {
        let before = aliases.clone();
        let mut try_state = before.clone();
        let body_reaches = self.simulate_stmts(&try_stmt.body, &mut try_state, mode);
        let has_orelse = !try_stmt.orelse.is_empty();
        let mut chain_state = try_state.clone();
        let mut orelse_reaches = true;
        if has_orelse {
            if body_reaches {
                orelse_reaches = self.simulate_stmts(&try_stmt.orelse, &mut chain_state, mode);
            } else {
                orelse_reaches = false;
            }
        }
        let normal_reaches = body_reaches && (!has_orelse || orelse_reaches);
        let mut handler_states = vec![];
        for handler in try_stmt.handlers.iter() {
            let ruff_python_ast::ExceptHandler::ExceptHandler(handler) = handler;
            let mut state = before.clone();
            if let Some(type_) = handler.type_.as_ref() {
                self.shadow_expr(type_, &mut state, mode);
            }
            if let Some(name) = handler.name.as_ref()
                && mode.updates_module(name.id.as_str())
            {
                state.set(name.id.as_str(), None);
            }
            if self.simulate_stmts(&handler.body, &mut state, mode) {
                handler_states.push(state);
            }
        }
        if !normal_reaches && handler_states.is_empty() {
            return false;
        }
        let mut merged = if normal_reaches {
            merge_try_typing_aliases(&chain_state, &handler_states)
        } else {
            merge_owned_aliases(handler_states)
        };
        if !try_stmt.finalbody.is_empty() && !self.simulate_stmts(&try_stmt.finalbody, &mut merged, mode) {
            return false;
        }
        *aliases = merged;
        true
    }

    fn simulate_for(&mut self, for_stmt: &StmtFor, aliases: &mut TypingAliases, mode: &ModuleSimulationMode) -> bool {
        self.shadow_expr(&for_stmt.iter, aliases, mode);
        let after_iter = aliases.clone();
        let mut body_state = after_iter.clone();
        self.shadow_target(&for_stmt.target, &mut body_state, mode);
        let body_reaches = self.simulate_stmts(&for_stmt.body, &mut body_state, mode);
        let body_breaks = PythonArchBuilder::breaks_out(&for_stmt.body);
        let mut normal_states: Vec<&TypingAliases> = vec![&after_iter];
        if body_reaches {
            normal_states.push(&body_state);
        }
        let normal_state = merge_typing_aliases(&normal_states);
        if for_stmt.orelse.is_empty() {
            *aliases = if body_breaks { merge_typing_aliases(&[&normal_state, &body_state]) } else { normal_state };
            return true;
        }
        let mut orelse_state = normal_state;
        let orelse_reaches = self.simulate_stmts(&for_stmt.orelse, &mut orelse_state, mode);
        if orelse_reaches {
            *aliases = if body_breaks { merge_typing_aliases(&[&orelse_state, &body_state]) } else { orelse_state };
            true
        } else if body_breaks {
            *aliases = body_state;
            true
        } else {
            false
        }
    }

    fn simulate_while(&mut self, while_stmt: &StmtWhile, aliases: &mut TypingAliases, mode: &ModuleSimulationMode) -> bool {
        self.shadow_expr(&while_stmt.test, aliases, mode);
        let after_test = aliases.clone();
        let mut body_state = after_test.clone();
        let body_reaches = self.simulate_stmts(&while_stmt.body, &mut body_state, mode);
        let body_breaks = PythonArchBuilder::breaks_out(&while_stmt.body);
        if PythonArchBuilder::is_always_true(&while_stmt.test) {
            if !body_breaks {
                return false;
            }
            *aliases = body_state;
            return true;
        }
        let mut normal_states: Vec<&TypingAliases> = vec![&after_test];
        if body_reaches {
            normal_states.push(&body_state);
        }
        let normal_state = merge_typing_aliases(&normal_states);
        if while_stmt.orelse.is_empty() {
            *aliases = if body_breaks { merge_typing_aliases(&[&normal_state, &body_state]) } else { normal_state };
            return true;
        }
        let mut orelse_state = normal_state;
        let orelse_reaches = self.simulate_stmts(&while_stmt.orelse, &mut orelse_state, mode);
        if orelse_reaches {
            *aliases = if body_breaks { merge_typing_aliases(&[&orelse_state, &body_state]) } else { orelse_state };
            true
        } else if body_breaks {
            *aliases = body_state;
            true
        } else {
            false
        }
    }

    fn simulate_match(&mut self, match_stmt: &StmtMatch, aliases: &mut TypingAliases, mode: &ModuleSimulationMode) -> bool {
        self.shadow_expr(&match_stmt.subject, aliases, mode);
        let base = aliases.clone();
        let mut states = vec![];
        let mut irrefutable_case = false;
        for case in match_stmt.cases.iter() {
            if PythonArchBuilder::matches_anything(case) {
                irrefutable_case = true;
            }
            let mut state = base.clone();
            let mut names = HashSet::default();
            collect_pattern_bindings(&case.pattern, &mut names);
            for name in names {
                if mode.updates_module(&name) {
                    state.set(&name, None);
                }
            }
            if let Some(guard) = case.guard.as_ref() {
                self.shadow_expr(guard, &mut state, mode);
            }
            if self.simulate_stmts(&case.body, &mut state, mode) {
                states.push(state);
            }
        }
        if !irrefutable_case {
            states.push(base);
        }
        if states.is_empty() {
            return false;
        }
        *aliases = merge_owned_aliases(states);
        true
    }
}

fn collect_module_typing_aliases_with_resolver<'t, 'r>(
    stmts: &[Stmt],
    target: StaticTarget<'t>,
    file_path: Option<String>,
    resolver: Option<&'r dyn TypingImportResolver>,
) -> TypingAliases {
    let mut simulator = ModuleTypingSimulator { target, file_path, resolver };
    let mut aliases = TypingAliases::default();
    simulator.simulate_stmts(stmts, &mut aliases, &ModuleSimulationMode::Module);
    aliases
}

#[cfg(test)]
fn collect_module_typing_aliases(stmts: &[Stmt], target: StaticTarget) -> TypingAliases {
    collect_module_typing_aliases_with_resolver(stmts, target, None, None)
}


#[cfg(test)]
mod tests {
    use super::*;
    use ruff_python_ast::Stmt;
    use ruff_python_parser::parse_module;

    #[test]
    fn clean_doc_matches_cleandoc() {
        for (raw, clean) in [
            ("Summary.\n\n    Body line.\n      deeper\n    ", "Summary.\n\nBody line.\n  deeper"),
            ("\n    Summary.\n\n    Body.\n    ", "Summary.\n\nBody."),
            ("  Summary.\n    Body.\n", "Summary.\nBody."),
            ("A\n    b\n  c\n", "A\n  b\nc"),
            ("  Greets.  ", "Greets.  "),
            ("Greets.", "Greets."),
            ("", ""),
            (" Search records.\n\n        :param domain: a domain,\n            continued\n        Example::\n\n            self.search([])\n        ",
             "Search records.\n\n:param domain: a domain,\n    continued\nExample::\n\n    self.search([])"),
        ] {
            assert_eq!(clean_doc(raw), clean, "{raw:?}");
        }
    }

    /// Where the result is not the one of `inspect.cleandoc` (given in the comment).
    #[test]
    fn clean_doc_tabs_and_blank_lines() {
        for (raw, clean) in [
            // 'A\nb\n    \n\nc'
            ("A\n    b\n        \n  \n    c\n", "A\nb\n\n\nc"),
            // 'A\nb\n        c'
            ("A\n\t\tb\n\t\t\tc\n", "A\nb\n\tc"),
            // 'A\nb\nc'
            ("A\n\tb\n        c\n", "A\nb\n       c"),
            // 'A\n    b\nc'
            ("A\n    \tb\n    c\n", "A\n\tb\nc"),
            // 'A\nb   c'
            ("A\n    b\tc\n", "A\nb\tc"),
            // 'A\r\nb\r'
            ("A\r\n    b\r\n    ", "A\r\nb"),
            // 'Summary.\n    '
            ("Summary.\n    ", "Summary."),
            ("\n    \n", ""),
        ] {
            assert_eq!(clean_doc(raw), clean, "{raw:?}");
        }
    }

    #[test]
    fn collect_scope_bindings_includes_walrus_and_delete_but_not_nested_scopes() {
        let source = r#"
def outer():
    nl = 0
    def f(x):
        if (a := 1):
            pass
        b = (c := 2)
        del d
        def inner(y=(p := 3)):
            pass
        g = lambda z=(e := 4): (hidden := 5)
        h = [w := v for v in range(3)]
        global gl
        nonlocal nl
        gl = 1
        nl = 2
    return f
"#;
        let suite = parse_module(source).unwrap().into_suite();
        let stmts = suite.as_slice();
        let Stmt::FunctionDef(outer) = &stmts[0] else { panic!("expected outer function") };
        let Stmt::FunctionDef(f) = &outer.body[1] else { panic!("expected nested function") };
        let bindings = collect_scope_bindings(&f.body);
        for name in ["a", "b", "c", "d", "p", "e", "g", "h", "w"] {
            assert!(bindings.locals.contains(name), "missing binding {name}");
        }
        for name in ["hidden", "v", "gl", "nl"] {
            assert!(!bindings.locals.contains(name), "unexpected binding {name}");
        }
        assert!(bindings.globals.contains("gl"));
        assert!(bindings.nonlocals.contains("nl"));
    }

    #[test]
    fn module_final_typing_aliases() {
        let final_aliases = |source: &str| {
            let suite = parse_module(source).unwrap().into_suite();
            let stmts = suite.as_slice();
            let version = [3, 12, 0];
            collect_module_typing_aliases(stmts, StaticTarget { version: Some(&version), platform: Some("linux") })
        };
        assert_eq!(
            final_aliases("TYPE_CHECKING = True\n").resolve("TYPE_CHECKING"),
            None
        );
        assert_eq!(
            final_aliases("from typing import TYPE_CHECKING\n").resolve("TYPE_CHECKING"),
            Some(TypingAliasKind::TypeChecking)
        );
        let alias = final_aliases("from typing import TYPE_CHECKING as TC\n");
        assert_eq!(alias.resolve("TC"), Some(TypingAliasKind::TypeChecking));
        assert_eq!(
            final_aliases("from .compat import TYPE_CHECKING\n").resolve("TYPE_CHECKING"),
            Some(TypingAliasKind::TypeChecking)
        );
        // The normal path of try/except keeps the typing import over the fallback assignment.
        let fallback = final_aliases(
            "try:\n    from typing import TYPE_CHECKING\nexcept ImportError:\n    TYPE_CHECKING = False\n",
        );
        assert_eq!(fallback.resolve("TYPE_CHECKING"), Some(TypingAliasKind::TypeChecking));

        // Type-checking-only branches do not change the runtime module state.
        let type_checking_only = final_aliases(
            "if TYPE_CHECKING:\n    from typing import TYPE_CHECKING as TC\n",
        );
        assert_eq!(type_checking_only.resolve("TC"), None);
        let runtime_branch = final_aliases(
            "if not TYPE_CHECKING:\n    from typing import TYPE_CHECKING as TC\n",
        );
        assert_eq!(runtime_branch.resolve("TC"), Some(TypingAliasKind::TypeChecking));

        // Conflicting runtime branches are merged conservatively.
        let conflicting = final_aliases(
            "if cond:\n    from typing import TYPE_CHECKING as TC\nelse:\n    TC = False\n",
        );
        assert_eq!(conflicting.resolve("TC"), None);
        let agreeing = final_aliases(
            "if cond:\n    from typing import TYPE_CHECKING as TC\nelse:\n    from typing import TYPE_CHECKING as TC\n",
        );
        assert_eq!(agreeing.resolve("TC"), Some(TypingAliasKind::TypeChecking));
        let unknown_name = final_aliases("from other import cast\n");
        assert!(!unknown_name.shadowed_names.contains("cast"));
    }
}
