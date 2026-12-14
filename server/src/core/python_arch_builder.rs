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
use crate::core::static_condition::StaticTarget;
use crate::core::symbols::ClassSymbol;
use crate::core::symbols::symbol_keys::ClassKey;
use crate::core::symbols::symbol_table_impl::MemberCache;
use crate::core::symbols::storage::variable_symbol::VariableSymbol;
use crate::utils::{HashMap, HashSet};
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
            self.visit_node(session, ast);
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
                            let variable_key = session.st_mut().add_new_variable(*self.sym_stack.last().unwrap(), &name, import_result.range);
                            let variable = &mut session.st_mut()[variable_key];
                            variable.is_import_variable = true;
                            variable.evaluations = evaluations;
                        }
                    }
                }
            } else {
                let var_name = if let Some(asname) = &import_name.asname {
                    asname.as_str()
                } else {
                    import_name.name.split(".").next().unwrap()
                };
                let variable_key = session.st_mut().add_new_variable(*self.sym_stack.last().unwrap(), var_name, import_name.range);
                session.st_mut()[variable_key].is_import_variable = true;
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
                }
                Stmt::Delete(stmt_delete) => {
                    stmt_delete.targets.iter().for_each(|del_target_expr| self.visit_expr(session, del_target_expr));
                },
                Stmt::TypeAlias(stmt_type_alias) => {
                    // its type parameters are names of the statement only (`type Pair[T] = tuple[T, T]`)
                    if let Some(type_params) = stmt_type_alias.type_params.as_deref() {
                        let scope = *self.sym_stack.last().unwrap();
                        for name in crate::features::ast_utils::AstUtils::type_param_identifiers(type_params) {
                            let variable = session.st_mut().add_new_variable(scope, name.as_str(), name.range);
                            session.st_mut()[variable].is_type_param = true;
                            session.st_mut()[variable].visibility_mut().until = Some(stmt_type_alias.range.end());
                        }
                    }
                    self.visit_expr(session, &stmt_type_alias.value);
                    // `type Name = value` binds the name, as `Name = value` would
                    if let Expr::Name(name) = stmt_type_alias.name.as_ref() {
                        let variable =
                            session
                                .st_mut()
                                .add_new_variable(*self.sym_stack.last().unwrap(), &name.id, name.range);
                        session.st_mut()[variable].bound_at = Some(stmt_type_alias.range.end());
                    }
                },
                Stmt::Raise(stmt_raise) => {
                    if let Some(stmt_exc) = stmt_raise.exc.as_ref() { self.visit_expr(session, stmt_exc) }
                    if let Some(stmt_cause) = stmt_raise.cause.as_ref() { self.visit_expr(session, stmt_cause) }
                    self.leave_try(session, |leaving| &mut leaving.raises);
                },
                Stmt::Global(_stmt_global) => {},
                Stmt::Nonlocal(_stmt_nonlocal) => {},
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
        let checks = match_narrowing_checks(last, want_negated);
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
        if matches!(bool_op_expr.op, BoolOp::And) { last_operand_section } else { None }
    }

    /// `A if C else B` evaluates C first but reads A, C, B, and sections go in source order. So
    /// the test chains from before the ternary, not from the body that precedes it in the text.
    fn visit_ternary(&mut self, session: &mut SessionInfo, if_expr: &ExprIf) {
        let scope = *self.sym_stack.last().unwrap();
        let prefix_index = session.st().as_symbol_mgr(scope).get_last_index();
        let prefix_section = SectionIndex::INDEX(prefix_index);

        let narrow_body = self.declare_narrowing_at(session, scope, &if_expr.test, if_expr.body.range().start(), Some(prefix_section.clone()), false);
        session.st_mut().as_mut_symbol_mgr(scope).add_section(if_expr.body.range().start(), narrow_body);
        self.end_narrowings_of_tests(session, &[&if_expr.test], false, if_expr.body.range().start());
        self.visit_expr(session, &if_expr.body);
        let body_section = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());

        session.st_mut().as_mut_symbol_mgr(scope).add_section(if_expr.test.range().start(), Some(prefix_section));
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
                self.sym_stack.push(function_key.into());
                self.visit_expr(session, &lambda_expr.body);
                self.end_narrowings(session, || type_narrowing::expr_endings(&lambda_expr.body));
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
                    let variable_key = session.sync_odoo.symbol_table.add_new_variable(
                        *self.sym_stack.last().unwrap(),
                        &name_expr.id,
                        name_expr.range,
                    );
                    session.st_mut()[variable_key].bound_at = Some(ann_assign_stmt.range.end());
                },
                AssignTargetType::Attribute(ref _attr_expr) => {
                }
            }
        }
    }

    fn _visit_assign(&mut self, session: &mut SessionInfo, assign_stmt: &StmtAssign) {
        let assigns = python_utils::unpack_assign(&assign_stmt.targets, None, Some(&assign_stmt.value));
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
                    let variable_key = session.st_mut().add_new_variable(*self.sym_stack.last().unwrap(), &name_expr.id, name_expr.range);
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
        self.sym_stack.push(comprehension.into());
        for element in elements {
            self.visit_expr(session, element);
            self.end_narrowings(session, || type_narrowing::expr_endings(element));
        }
        for (index, generator) in generators.iter().enumerate() {
            if index == 0 {
                // evaluated in the enclosing scope
                self.sym_stack.pop();
                self.visit_expr(session, &generator.iter);
                self.sym_stack.push(comprehension.into());
            } else {
                self.visit_expr(session, &generator.iter);
            }
            for condition in generator.ifs.iter() {
                self.visit_expr(session, condition);
            }
        }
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
                default = Some(Evaluation::new_none()); //TODO evaluate default? actually only used to know if there is a default or not
            }
            session.st_mut()[function_key].args.push(Argument {
                symbol: param.into(),
                default_value: default,
                arg_type: ArgumentType::POS_ONLY,
                annotation: arg.parameter.annotation.clone(),
            });
        }
        for arg in parameters.args.iter() {
            let param = session.st_mut().add_new_variable(function_key, &arg.parameter.name.id, arg.range);
            session.st_mut()[param].is_parameter = true;
            let mut default = None;
            if arg.default.is_some() {
                default = Some(Evaluation::new_none()); //TODO evaluate default? actually only used to know if there is a default or not
            }
            session.st_mut()[function_key].args.push(Argument {
                symbol: param.into(),
                default_value: default,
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
                arg_type: ArgumentType::KWARG,
                annotation: arg.annotation.clone(),
            });
        }
    }

    fn visit_func_def(&mut self, session: &mut SessionInfo, func_def: &StmtFunctionDef) {
        if func_def.body.is_empty() {
            return; //if body is empty, it usually means that the ast of the class is invalid. Skip it
        }
        python_utils::expressions_of_def(func_def).for_each(|expression| self.visit_expr(session, expression));
        let function_key = session.st_mut().add_new_function(*self.sym_stack.last().unwrap(),
            &func_def.name.id, func_def.range, func_def.body.first().unwrap().range().start());
        let func_sym = &mut session.st_mut()[function_key];
        func_sym.node_index.set(func_def.node_index.load());
        func_sym.returns_range = func_def.returns.as_ref().map(|returns| returns.range());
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
            session.st_mut()[function_key].set_build_status(BuildSteps::ARCH, BuildStatus::IN_PROGRESS);
            self.sym_stack.push(function_key.into());
            self.visit_node(session, &func_def.body);
            self.sym_stack.pop();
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
        python_utils::expressions_of_class(class_def).for_each(|expression| self.visit_expr(session, expression));
        let parent = *self.sym_stack.last().unwrap();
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
        self.visit_node(session, &class_def.body);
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
        let checks: Vec<_> = match_narrowing_checks(test, want_negated).into_iter()
            .filter_map(|check| Self::infer_narrowed_name(session, scope, &check, test_start).map(|shadowed| (check, shadowed)))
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

    /// What `check.target_name` resolves to at `test_start`, or `None` if it resolves to nothing.
    fn infer_narrowed_name(session: &SessionInfo, scope: SymbolKey, check: &IsinstanceCheck, test_start: TextSize) -> Option<Vec<Wk<SymbolKey>>> {
        // an attribute (`self.x`) is narrowed from its values where it is checked, known at ARCH_EVAL
        if check.is_attribute() {
            return Some(vec![]);
        }
        let shadowed = SymbolTable::infer_name(session.sync_odoo, scope, &check.target_name, Some(test_start.to_u32()));
        if shadowed.symbols.is_empty() {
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
        match call.func.as_ref() {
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

    fn visit_if(&mut self, session: &mut SessionInfo, if_stmt: &StmtIf) {
        // a branch the version or the platform of the interpreter rules out is not built
        let reachable = crate::core::static_condition::reachable_bodies(if_stmt, StaticTarget::of(session.sync_odoo));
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
        let mut tests: Vec<&Expr> = vec![&if_stmt.test];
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
                self.visit_node(session, &if_stmt.body);
                if self.body_always_exits(session, &if_stmt.body) {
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
            // An `and`-chain's last operand section, so the body sees what earlier ones bound
            let mut test_prev = None;
            match elif_else_clause.test {
                Some(ref test_clause) => {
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
                },
                None => else_clause_exists = true
            }
            if elif_else_clause.body.is_empty() {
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
            self.visit_node(session, &elif_else_clause.body);
            if !self.body_always_exits(session, &elif_else_clause.body) {
                stmt_sections.push(SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index()));
            }
        }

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
            && crate::core::static_condition::type_checking_branch(&if_stmt.test) == Some(true)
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
        // every name of the target, nested and starred ones too (`for i, (k, *x) in ...`)
        let mut names = vec![];
        python_utils::target_names(&for_stmt.target, &mut names);
        for name in names {
            if binds {
                self.replace_named_exprs(session, &name.id, for_stmt.iter.range(), for_stmt.iter.range().end());
            }
            session.st_mut().add_new_variable(scope, &name.id, name.range);
        }
        let scope_as_sym_mgr = session.st_mut().as_mut_symbol_mgr(scope);
        let previous_section = SectionIndex::INDEX(scope_as_sym_mgr.get_last_index());
        if let Some(first_body_stmt) = for_stmt.body.first() {
            scope_as_sym_mgr.add_section(
                first_body_stmt.range().start(),
                None
            );
        }

        let (breaks, continues) = self.visit_loop_body(session, &for_stmt.body);
        let body_section = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());
        // `break` leaves the loop early and skips `else`; every other exit is normal completion (no items left),
        // after the last iteration or a `continue` of it
        let mut stmt_sections = breaks;
        let mut normal_exit = vec![previous_section.clone(), body_section];
        normal_exit.extend(continues);

        if !for_stmt.orelse.is_empty(){
            // `else` runs on normal completion: empty iterable (zero iterations) or after the last iteration, as in `while`
            session.st_mut().as_mut_symbol_mgr(scope).add_section(
                for_stmt.orelse[0].range().start(),
                Some(SectionIndex::OR(normal_exit))
            );
            self.visit_node(session, &for_stmt.orelse);
            // an `else` that leaves: only a `break` reaches the code after the loop
            if !self.body_always_exits(session, &for_stmt.orelse) || stmt_sections.is_empty() {
                stmt_sections.push(SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index()));
            }
        } else {
            stmt_sections.push(SectionIndex::OR(normal_exit));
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
        let leaving = [&self.break_sections, &self.continue_sections]
            .map(|sections| sections.last().map_or(0, |(_, sections)| sections.len()));
        let LeaveSections {
            raises, mut returns, ..
        } = self.visit_leaving(session, scope, |builder, session| {
            builder.visit_node(session, &try_stmt.body)
        });
        // the ways that leave the statement, through its `finally`
        let mut left_raises = vec![];
        let mut after_finally = None;
        if try_stmt.handlers.is_empty() {
            left_raises = raises.clone();
        } else {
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
                        }
                        // the body may have left anywhere, before what it checks
                        self.end_narrowings(session, || type_narrowing::any_ending(h.body[0].range().start()));
                        let mut leaving =
                            self.visit_leaving(session, scope, |builder, session| builder.visit_node(session, &h.body));
                        left_raises.append(&mut leaving.raises);
                        returns.append(&mut leaving.returns);
                        let section = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());
                        if !self.body_always_exits(session, &h.body) {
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
                session.st_mut().as_mut_symbol_mgr(scope).add_section(
                    try_stmt.orelse[0].range().start(),
                    Some(previous_section.clone())
                );
                let mut leaving = self.visit_leaving(session, scope, |builder, session| {
                    builder.visit_node(session, &try_stmt.orelse)
                });
                left_raises.append(&mut leaving.raises);
                returns.append(&mut leaving.returns);
                let section = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());
                if !body_exits && !self.body_always_exits(session, &try_stmt.orelse) {
                    after_sections.push(section.clone());
                }
                stmt_sections.push(section);
            }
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
        fn traverse_match(pattern: &Pattern, symbol_table: &mut SymbolTable, scope: SymbolKey){
            match pattern {
                Pattern::MatchValue(_) => {},
                Pattern::MatchSingleton(_) => {},
                Pattern::MatchSequence(match_sequence) => {
                    match_sequence.patterns.iter().for_each(|sequence_pattern| traverse_match(sequence_pattern, symbol_table, scope));
                },
                Pattern::MatchMapping(match_mapping) => {
                    match_mapping.patterns.iter().for_each(|mapping_value_pattern| traverse_match(mapping_value_pattern, symbol_table, scope));
                    if let Some(rest) = &match_mapping.rest {
                        symbol_table.add_new_variable(scope, rest, rest.range);
                    }
                },
                Pattern::MatchClass(match_class) => {
                    match_class.arguments.patterns.iter().for_each(|class_arg_pattern| traverse_match(class_arg_pattern, symbol_table, scope));
                    match_class
                        .arguments
                        .keywords
                        .iter()
                        .for_each(|keyword| traverse_match(&keyword.pattern, symbol_table, scope));
                },
                Pattern::MatchStar(pattern_match_star) => {
                    if let Some(name) = &pattern_match_star.name { //if name is None, this is a wildcard pattern (*_)
                        symbol_table.add_new_variable(scope, name, name.range);
                    }
                },
                Pattern::MatchAs(pattern_match_as) => {
                    if let Some(pattern) = &pattern_match_as.pattern {
                        traverse_match(pattern, symbol_table, scope);
                    }
                    if let Some(name) = &pattern_match_as.name { //if name is None, this is a wildcard pattern (_)
                        symbol_table.add_new_variable(scope, name, name.range);
                    }
                },
                Pattern::MatchOr(match_or) => {
                    match_or.patterns.iter().for_each(|pattern| traverse_match(pattern, symbol_table, scope));
                },
            }
        }

        let scope = *self.sym_stack.last().unwrap();
        self.visit_expr(session, &match_stmt.subject);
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
            if Self::matches_anything(case) && previous_remains {
                stmt_sections.remove(0); // When we have a wildcard pattern, previous section is shadowed
                previous_remains = false;
            }
            session.st_mut().as_mut_symbol_mgr(scope).add_section(
                case.range().start(),
                Some(previous_section.clone())
            );
            traverse_match(&case.pattern, session.st_mut(), scope);
            self.end_narrowings(session, || type_narrowing::pattern_endings(&case.pattern));
            if let Some(test_clause) = case.guard.as_ref() { self.visit_expr(session, test_clause) }
            self.visit_node(session, &case.body);
            let section = SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index());
            if !self.body_always_exits(session, &case.body) {
                stmt_sections.push(section.clone());
            }
            ends.push(section);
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
        if let Some(first_body_stmt) = while_stmt.body.first() {
            let narrow_section = self.declare_narrowing_at(session, scope, &while_stmt.test, first_body_stmt.range().start(), None, false);
            session.st_mut().as_mut_symbol_mgr(scope).add_section(
                first_body_stmt.range().start(),
                narrow_section
            );
            self.end_narrowings_of_tests(session, &[&while_stmt.test], false, first_body_stmt.range().start());
        }
        let (breaks, continues) = self.visit_loop_body(session, &while_stmt.body);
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

        if !while_stmt.orelse.is_empty(){
            session.st_mut().as_mut_symbol_mgr(scope).add_section(
                while_stmt.orelse[0].range().start(),
                Some(false_branch_section)
            );
            self.end_narrowings_of_tests(session, &[&while_stmt.test], true, while_stmt.orelse[0].range().start());
            self.visit_node(session, &while_stmt.orelse);
            // an `else` that leaves: only a `break` reaches the code after the loop
            if !self.body_always_exits(session, &while_stmt.orelse) || stmt_sections.is_empty() {
                stmt_sections.push(SectionIndex::INDEX(session.st().as_symbol_mgr(scope).get_last_index()));
            }
        } else {
            stmt_sections.push(false_branch_section);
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

#[cfg(test)]
mod tests {
    use super::clean_doc;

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
}
