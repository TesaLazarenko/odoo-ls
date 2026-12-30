use crate::core::build_scheduler::BuildScheduler;
use crate::core::evaluation_utils::DeepFieldEvalWalker;
use std::vec;

use ruff_text_size::{Ranged, TextRange, TextSize};
use ruff_python_stdlib::sys::is_known_standard_library;
use ruff_python_ast::{Alias, AnyRootNodeRef, BoolOp, ExceptHandler, Expr, ExprAttribute, ExprNamed, FStringPartRef, Identifier, Stmt, StmtAnnAssign, StmtAssign, StmtClassDef, StmtExpr, StmtFor, StmtFunctionDef, StmtIf, StmtReturn, StmtTry, StmtWhile, StmtWith};
use tracing::{debug, trace, warn};

use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::entry_point::{EntryPointKey, EntryPointType};
use crate::core::model::{ModelKey, ModelReader};
use crate::core::symbols::function_symbol::ArgumentType;
use crate::core::symbols::symbol_table_impl::MemberCache;
use crate::core::symbols::{ClassSymbol, ModuleSymbol, SymbolMgr};
use crate::core::symbols::storage::SymbolTable;
use crate::core::symbols::storage::variable_symbol::AttributeNarrowing;
use crate::core::symbols::symbol_keys::{BuildableSymbolKey, ClassKey, FunctionKey, ModuleKey, PythonBuildableSymbolKey, SourceFileKey, SymbolKey, VariableKey, Wk};
use crate::core::{decorators, generics};
use crate::{constants::*, oyarn};
use crate::core::import_resolver::resolve_import_stmt;
use crate::core::odoo::SyncOdoo;
use crate::core::evaluation::{Evaluation};
use crate::core::evaluation_context::{Context, ContextKey, ContextValue};
use crate::core::python_utils;
use crate::core::static_condition::StaticTarget;
use crate::utils::HashSet;
use crate::core::type_narrowing::{loop_exit_anchor, match_narrowing_checks, narrowing_anchor_after, narrowing_range, IsinstanceCheck};
use crate::features::ast_utils::AstUtils;
use crate::threads::SessionInfo;

use super::config::DiagMissingImportsMode;
use super::evaluation::{EvaluationSymbolPtr, EvaluationSymbolWeak};
use super::file_mgr::{FileInfo, FileMgr};
use super::import_resolver::ImportResult;
use super::python_arch_eval_hooks::PythonArchEvalHooks;
use super::constructors::{self, ConstructorKind};
use super::python_odoo_builder::PythonOdooBuilder;
use super::python_utils::{Assign, AssignTargetType};
use super::symbols::function_symbol::FunctionSymbol;

/// An attribute assignment `base.x = value` evaluated, its ext symbols not yet created.
struct PendingExtSymbol {
    targets: Vec<SymbolKey>,
    owner: SymbolKey,
    evaluations: Vec<Evaluation>,
    is_instance_attribute: bool,
}

/// What a type expression of an `isinstance` check gives.
#[derive(Default)]
struct CheckedType {
    /// The classes it names.
    classes: Vec<ClassKey>,
    /// It also gives something else: a tuple constant, an instance, an unresolved import, a compiled symbol...
    other: bool,
    /// It also gives a value that is no symbol.
    unresolved: bool,
}

impl CheckedType {
    /// The class it names for sure: one, and nothing else.
    fn sure_class(&self) -> Option<ClassKey> {
        match self.classes[..] {
            [class] if !self.other && !self.unresolved => Some(class),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PythonArchEval {
    entry_point: EntryPointKey,
    file: SourceFileKey,
    file_mode: bool,
    current_step: BuildSteps,
    sym_stack: Vec<SymbolKey>,
    diagnostics: Vec<Diag>,
    safe_import: Vec<bool>,
    /// The names declared `global` in the function last asked for, see `declares_global`.
    globals: Option<(FunctionKey, HashSet<String>)>,
    /// A class of the file has a base read from a file that was still being evaluated: the file is evaluated again.
    bases_in_progress: bool,
}

impl PythonArchEval {
    pub fn new(symbol_table: &SymbolTable, entry_point: EntryPointKey, symbol: PythonBuildableSymbolKey) -> Option<Self> {
        let file = symbol_table.get_file(symbol.into()).unwrap();
        let file_mode = SymbolKey::from(symbol) == SymbolKey::from(file);
        Some(PythonArchEval {
            entry_point,
            file,
            file_mode,
            current_step: if file_mode {BuildSteps::ARCH_EVAL} else {BuildSteps::VALIDATION},
            sym_stack: vec![symbol.into()],
            diagnostics: Vec::new(),
            safe_import: vec![false],
            globals: None,
            bases_in_progress: false,
        })
    }

    /// The lambdas in an expression of a class body (`default=lambda self: self.z_ids.filtered(lambda z: ...)`) are evaluated
    /// again: the parameters of those inside, the names bound there, what they return. The first time (ARCH_EVAL of the class
    /// body) the models of later files were not registered, and a model that changes only asks for the validation of the file.
    /// Called there, when every model is registered. What the class body itself binds is left as it is.
    pub(crate) fn eval_class_lambdas(session: &mut SessionInfo, entry_point: EntryPointKey, file: SourceFileKey, class: ClassKey, expr: &Expr) {
        use ruff_python_ast::visitor::{self, Visitor};
        struct Lambdas<'s, 'a, 'b> {
            session: &'s mut SessionInfo<'a>,
            eval: &'b mut PythonArchEval,
        }
        impl<'ast> Visitor<'ast> for Lambdas<'_, '_, '_> {
            fn visit_expr(&mut self, expr: &'ast Expr) {
                match expr {
                    Expr::Lambda(lambda) => {
                        let scope = self.eval.sym_stack[0];
                        let Some(SymbolKey::Function(function)) = self.session.st().get_positioned_symbol(scope, LAMBDA_NAME, &lambda.range) else { return };
                        let inner = self.session.st().iter_inner_functions(function.into());
                        for function in std::iter::once(function).chain(inner) {
                            if self.session.st().name(function) == LAMBDA_NAME {
                                SymbolTable::reset_function(self.session, function);
                            }
                        }
                        self.eval.visit_expr(self.session, expr);
                    },
                    Expr::Call(call) => {
                        self.visit_expr(&call.func);
                        self.eval.type_lambda_parameters(self.session, call);
                        self.visit_arguments(&call.arguments);
                    },
                    _ => visitor::walk_expr(self, expr),
                }
            }
        }
        // the diagnostics are those of the validation
        let mut eval = PythonArchEval {
            entry_point,
            file,
            file_mode: false,
            current_step: BuildSteps::VALIDATION,
            sym_stack: vec![SymbolKey::Class(class)],
            diagnostics: Vec::new(),
            safe_import: vec![false],
            globals: None,
            bases_in_progress: false,
        };
        Lambdas { session, eval: &mut eval }.visit_expr(expr);
    }

    pub fn eval_arch(&mut self, session: &mut SessionInfo) {
        // symbols change during the build: member lookups can not be cached
        let member_cache = MemberCache::suspend(session);
        ModelReader::read(session, self.file, |session| self.eval_arch_impl(session));
        MemberCache::resume(session, member_cache);
    }

    fn eval_arch_impl(&mut self, session: &mut SessionInfo) {
        let symbol = self.sym_stack[0];
        if !session.st().ready_for_step(self.sym_stack[0].unwrap_buildable_key(), BuildSteps::ARCH_EVAL) {
            return;
        }
        if DEBUG_STEPS && (!DEBUG_STEPS_ONLY_INTERNAL || !session.st().is_external(symbol)) {
            trace!("ARCH_EVAL  - PYTHON {} - {}", session.st().path(self.file), session.st().name(symbol));
        }
        session.st_mut().set_build_status(symbol.unwrap_buildable_key(), BuildSteps::ARCH_EVAL, BuildStatus::IN_PROGRESS);
        let (py_ast, text_hash) = {
            let (file_info_key, _) = FileMgr::get_or_recreate_file_info(session, self.file);
            if !session.file_mgr()[file_info_key].file_info_ast.ast.is_built() {
                FileInfo::prepare_ast(session, file_info_key);
            }
            (
                session.file_mgr()[file_info_key].file_info_ast.ast.as_py_ast().cloned(),
                session.file_mgr()[file_info_key].file_info_ast.text_hash,
            )
        };
        if let SymbolKey::Module(m) = symbol  {
            ModuleSymbol::load_data(m, session);
            ModuleSymbol::load_assets(m, session);
        }
        if let Some(py_ast) = py_ast {
            //  If the file has been re-parsed since, those indexes address another tree.
            if text_hash != session.st().get_processed_text_hash(self.file) {
                session.st_mut().set_build_status(symbol.unwrap_buildable_key(), BuildSteps::ARCH_EVAL, BuildStatus::INVALID);
                return;
            }
            let old_noqa = session.current_noqa.clone();
            session.current_noqa = session.st().get_noqas(symbol);
            let (ast, maybe_func_stmt) = match self.file_mode {
                true => (py_ast.get_stmts(), None),
                false => {
                    let f = self.sym_stack[0].unwrap_function_key();
                    let fun_index = session.st()[f].node_index.load();
                    if fun_index.as_u32().is_none() { // uninitialized node index
                        // Function has no body or is dynamically created from a hook
                        (Default::default(), None) // essentially skip evaluation
                    } else {
                        let func_stmt = py_ast.get_by_index(fun_index);
                        match func_stmt {
                            AnyRootNodeRef::Stmt(Stmt::FunctionDef(func_stmt)) => {
                                (func_stmt.body.as_slice(), Some(func_stmt))
                            },
                            _ => panic!("Expected function definition")
                        }
                    }
                }
            };
            self.visit_sub_stmts(session, ast);
            if !self.file_mode && let Some(func_stmt) = maybe_func_stmt {
                let f = self.sym_stack[0].unwrap_function_key();
                self.diagnostics.extend(
                    PythonArchEvalHooks::handle_func_decorators(session, func_stmt, f, self.file, self.current_step)
                );
                PythonArchEval::handle_function_returns(session, func_stmt, f, &ast.last().unwrap().range().end(), &mut self.diagnostics);
                if func_stmt.returns.is_none() {
                    self.handle_generator(session, func_stmt, f);
                }
                PythonArchEval::handle_func_evaluations(&mut session.sync_odoo.symbol_table, ast, f);
                self.handle_async_function(session, func_stmt, f);
                decorators::apply_decorators(session, func_stmt, f, self.file, self.current_step, self.file_mode);
            }
            session.current_noqa = old_noqa;
        }
        let file_path = self.file_path(session);
        // one URI has one publisher, its own entry: a copy built for another entry neither writes the
        // diagnostics of its path nor is validated
        let is_copy = self.file_mode && SyncOdoo::is_entry_copy(session, self.file);
        if self.file_mode {
            if !is_copy && let Some(file_info_key) = session.file_mgr().get_file_info(&file_path) {
                session.file_mgr_mut()[file_info_key].replace_diagnostics(DiagnosticSource::PY_ARCH_EVAL, self.diagnostics.clone());
            }
            PythonArchEvalHooks::on_file_eval(session, self.entry_point, self.file);
        } else {
            //then Symbol must be a function
            let f = symbol.unwrap_function_key();
            session.st_mut()[f].replace_diagnostics(BuildSteps::ARCH_EVAL, self.diagnostics.clone());
            PythonArchEvalHooks::on_function_eval(session, self.entry_point, f);
        }
        session.st_mut().set_build_status(self.sym_stack[0].unwrap_buildable_key(), BuildSteps::ARCH_EVAL, BuildStatus::DONE);
        if !self.file_mode {
            return;
        }
        if self.bases_in_progress {
            // applied once the builds in progress are done
            SymbolTable::invalidate(session, self.file, BuildSteps::ARCH_EVAL);
        }
        if session.st().is_external(self.sym_stack[0])
        && let Some(file_info_key) = session.file_mgr().get_file_info(&file_path)
        && FileMgr::delete_entry_by_key(session, file_info_key, !is_copy && SyncOdoo::is_in_workspace_or_entry(session, &file_path))
        {
            // File is external, and deleted, early exit
            return;
        }
        if is_copy {
            // an open copy is not validated, as a closed one whose FileInfo was deleted above
            return;
        }
        if session.file_mgr().contains_path(&file_path) {
            BuildScheduler::queue(session, self.sym_stack[0].unwrap_buildable_key());
        }
    }

    fn file_path(&self, session: &SessionInfo) -> String {
        session.st().file_path(self.file).to_string()
    }

    fn visit_stmt(&mut self, session: &mut SessionInfo, stmt: &Stmt) {
        match stmt {
            Stmt::Import(import_stmt) => {
                self.eval_symbols_from_import_stmt(session, None, &import_stmt.names, 0, &import_stmt.range)
            },
            Stmt::ImportFrom(import_from_stmt) => {
                self.eval_symbols_from_import_stmt(session, import_from_stmt.module.as_ref(), &import_from_stmt.names, import_from_stmt.level, &import_from_stmt.range)
            },
            Stmt::ClassDef(class_stmt) => {
                self.visit_class_def(session, class_stmt);
            },
            Stmt::FunctionDef(func_stmt) => {
                self.visit_func_def(session, func_stmt);
            },
            Stmt::AnnAssign(ann_assign_stmt) => {
                self._visit_ann_assign(session, ann_assign_stmt);
            },
            Stmt::Assign(assign_stmt) => {
                self._visit_assign(session, assign_stmt);
            },
            Stmt::If(if_stmt) => {
                self._visit_if(session, if_stmt);
            },
            Stmt::Try(try_stmt) => {
                self._visit_try(session, try_stmt);
            },
            Stmt::For(for_stmt) => {
                self._visit_for(session, for_stmt);
            },
            Stmt::With(with_stmt) => {
                self.visit_with(session, with_stmt);
            },
            Stmt::Return(return_stmt) => {
                self._visit_return(session, return_stmt);
            },
            Stmt::Match(match_stmt) => {
                self._visit_match(session, match_stmt);
            },
            Stmt::While(while_stmt) => {
                self.visit_while(session, while_stmt);
            },
            Stmt::Expr(stmt_expression) => {
                self.visit_expr(session, &stmt_expression.value);
            },
            Stmt::Assert(assert_stmt) => {
                self.visit_expr(session, &assert_stmt.test);
                if let Some(message) = assert_stmt.msg.as_ref() {
                    self.visit_expr(session, message);
                }
                self.resolve_narrowing_at(session, &assert_stmt.test, narrowing_anchor_after(assert_stmt.range().end()), false);
            }
            Stmt::AugAssign(aug_assign_stmt) => {
                self.visit_expr(session, &aug_assign_stmt.target);
                self.visit_expr(session, &aug_assign_stmt.value);
                self.resolve_augmented(session, aug_assign_stmt);
            }
            Stmt::Delete(stmt_delete) => {
                stmt_delete.targets.iter().for_each(|del_target_expr| self.visit_expr(session, del_target_expr));
            },
            Stmt::TypeAlias(stmt_type_alias) => {
                let scope = *self.sym_stack.last().unwrap();
                self.eval_pep695_bounds(session, scope, stmt_type_alias.type_params.as_deref(), false);
                self.visit_expr(session, &stmt_type_alias.value);
                // the name is what the value is, as for `Name = value`
                let assigns =
                    python_utils::unpack_assign(&[*stmt_type_alias.name.clone()], None, Some(&stmt_type_alias.value));
                self.handle_assigns(session, assigns, &stmt_type_alias.range, true);
            },
            Stmt::Raise(stmt_raise) => {
                if let Some(stmt_exc) = stmt_raise.exc.as_ref() { self.visit_expr(session, stmt_exc) }
                if let Some(stmt_cause) = stmt_raise.cause.as_ref() { self.visit_expr(session, stmt_cause) }
            },
            Stmt::Global(_stmt_global) => {},
            Stmt::Nonlocal(_stmt_nonlocal) => {},
            Stmt::Break(_) => {},
            Stmt::Continue(_) => {},
            Stmt::Pass(_) => {},
            Stmt::IpyEscapeCommand(_) => {},
        }
    }

    fn visit_expr(&mut self, session: &mut SessionInfo, expr: &Expr){
        match expr {
            Expr::Named(named_expr) => {
                self.visit_named_expr(session, named_expr);
            },
            Expr::BoolOp(bool_op_expr) => {
                let operand_negated = matches!(bool_op_expr.op, BoolOp::Or);
                let mut prev_operand: Option<&Expr> = None;
                for expr in bool_op_expr.values.iter() {
                    if let Some(prev) = prev_operand {
                        self.resolve_narrowing_at(session, prev, expr.range().start(), operand_negated);
                    }
                    self.visit_expr(session, expr);
                    prev_operand = Some(expr);
                }
            },
            Expr::BinOp(bin_op_expr) => {
                self.visit_expr(session, &bin_op_expr.left);
                self.visit_expr(session, &bin_op_expr.right);
            },
            Expr::UnaryOp(unary_op_expr) => {
                self.visit_expr(session, &unary_op_expr.operand);
            },
            Expr::If(if_expr) => {
                // Same order as `visit_ternary` in the ARCH phase
                self.resolve_narrowing_at(session, &if_expr.test, if_expr.body.range().start(), false);
                self.visit_expr(session, &if_expr.body);
                self.visit_expr(session, &if_expr.test);
                self.resolve_narrowing_at(session, &if_expr.test, if_expr.orelse.range().start(), true);
                self.visit_expr(session, &if_expr.orelse);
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
                let ruff_python_ast::ExprListComp { range, generators, elt, .. } = expr_list_comp;
                self.visit_in_comprehension(session, *range, generators, &[elt]);
            },
            Expr::SetComp(expr_set_comp) => {
                let ruff_python_ast::ExprSetComp { range, generators, elt, .. } = expr_set_comp;
                self.visit_in_comprehension(session, *range, generators, &[elt]);
            },
            Expr::DictComp(expr_dict_comp) => {
                let mut elements: Vec<&Expr> = expr_dict_comp.key.iter().map(|key| key.as_ref()).collect();
                elements.push(&expr_dict_comp.value);
                self.visit_in_comprehension(session, expr_dict_comp.range, &expr_dict_comp.generators, &elements);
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
                // before the arguments: the bodies of the lambdas are evaluated with their parameters typed
                self.type_lambda_parameters(session, expr_call);
                self.type_field_lambdas(session, expr_call);
                expr_call.arguments.args.iter().for_each(|arg_expr| self.visit_expr(session, arg_expr));
                expr_call.arguments.keywords.iter().for_each(|keyword| self.visit_expr(session, &keyword.value));
            },
            Expr::FString(expr_fstring) => {
                expr_fstring.value.iter().for_each(|fstring_part|{
                    match fstring_part{
                        FStringPartRef::FString(fstr) => {
                            for expression in python_utils::interpolated(&fstr.elements) {
                                self.visit_expr(session, expression);
                            }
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
                let Some(lambda_sym) = session.st().get_positioned_symbol(*self.sym_stack.last().unwrap(), LAMBDA_NAME, &lambda_expr.range) else {
                    return; // can be not found if AST is incomplete
                };
                let function_key = lambda_sym.unwrap_function_key();
                if session.st().ready_for_step(function_key.into(), BuildSteps::ARCH_EVAL){
                    session.st_mut().set_build_status(BuildableSymbolKey::Function(function_key), BuildSteps::ARCH_EVAL, BuildStatus::IN_PROGRESS);
                    self.sym_stack.push(lambda_sym);
                    self.visit_expr(session, &lambda_expr.body);
                    let mut deps = vec![vec![], vec![]];
                    let (eval, diags) = Evaluation::eval_from_ast(session, &lambda_expr.body, lambda_sym, &lambda_expr.body.range().start(), false, &mut deps);
                    self.diagnostics.extend(diags);
                    session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                    FunctionSymbol::add_return_evaluations(function_key, session, eval, Self::is_direct_display(&lambda_expr.body));
                    self.sym_stack.pop();
                    session.st_mut().set_build_status(BuildableSymbolKey::Function(function_key), BuildSteps::ARCH_EVAL, BuildStatus::DONE);
                }
            },
            Expr::Generator(generator_expr) => {
                let ruff_python_ast::ExprGenerator { range, generators, elt, .. } = generator_expr;
                self.visit_in_comprehension(session, *range, generators, &[elt]);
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

    /// The records are the parameter of the functions given to a field in the body of a class
    /// (`default=lambda self: self._get_default()`): Odoo calls them with the model as `self`.
    fn type_field_lambdas(&mut self, session: &mut SessionInfo, call: &ruff_python_ast::ExprCall) {
        let Some(&SymbolKey::Class(class)) = self.sym_stack.last() else {
            return;
        };
        let Expr::Attribute(field) = call.func.as_ref() else {
            return;
        };
        if !matches!(field.value.as_ref(), Expr::Name(module) if module.id == "fields") {
            return;
        }
        let selection = call
            .arguments
            .args
            .first()
            .filter(|_| matches!(field.attr.as_str(), "Selection" | "Reference"));
        let functions = call
            .arguments
            .keywords
            .iter()
            .filter(|keyword| {
                keyword.arg.as_ref().is_some_and(|arg| {
                    matches!(
                        arg.as_str(),
                        "default" | "domain" | "selection" | "compute" | "inverse" | "search" | "group_expand"
                    )
                })
            })
            .map(|keyword| &keyword.value)
            .chain(selection);
        for function in functions {
            let Expr::Lambda(lambda) = function else { continue };
            let Some(SymbolKey::Function(function)) =
                session
                    .st()
                    .get_positioned_symbol(class.into(), LAMBDA_NAME, &lambda.range)
            else {
                continue;
            };
            let parameter = session.st()[function]
                .args
                .first()
                .filter(|arg| matches!(arg.arg_type, ArgumentType::POS_ONLY | ArgumentType::ARG))
                .and_then(|arg| arg.symbol.upgrade(session.st()));
            if let Some(parameter) = parameter {
                session.st_mut()[parameter].evaluations = vec![Evaluation::new_self(class, Some(true))];
            }
        }
    }

    /// Empty dependencies of an evaluation of the step in progress, for `insert_dependencies`: a function has a level
    /// more than a file.
    fn new_deps(&self) -> Vec<Vec<SourceFileKey>> {
        let mut deps = vec![vec![], vec![]];
        if !self.file_mode {
            deps.push(vec![]);
        }
        deps
    }

    fn _match_diag_config(&self, odoo: &mut SyncOdoo, symbol: SymbolKey) -> bool {
        let import_diag_level = &odoo.config.diag_missing_imports();
        if *import_diag_level == DiagMissingImportsMode::None {
            return false
        }
        if *import_diag_level == DiagMissingImportsMode::All {
            return true
        }
        if *import_diag_level == DiagMissingImportsMode::OnlyOdoo {
            let tree = odoo.symbol_table.get_tree(symbol);
            if !tree.0.is_empty() && tree.0[0] == "odoo" {
                return true;
            }
        }
        false
    }

    /// Follow the evaluations of sym_ref and return true if the end evaluation contains from_sym
    fn check_for_cyclic_evaluation(&mut self, session: &mut SessionInfo, sym_ref: SymbolKey, from_sym: VariableKey) -> bool {
        let syms_followed = SymbolTable::follow_ref(&EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak::new(
            sym_ref, None, false
        )), session, None, false, false, None, None);
        for sym in syms_followed {
            let Some(sym) = sym.upgrade_weak(session.st()) else { continue };
            if sym == from_sym {
                return true;
            }
        }
        false
    }

    /// What is imported through other imports (`from .b import x` where b imports x): its value changes with the
    /// files it is imported through, so the validation of the current file depends on them.
    fn add_import_chain_dependencies(&mut self, session: &mut SessionInfo, import_sym: SymbolKey) {
        let mut through = vec![import_sym];
        let mut next = 0;
        while let Some(&symbol) = through.get(next)
            && next < 8
        {
            next += 1;
            let SymbolKey::Variable(variable) = symbol else {
                continue;
            };
            if !session.st()[variable].is_import_variable {
                continue;
            }
            if let Some(file) = session.st().get_file(symbol)
                && file != self.file
            {
                session
                    .st_mut()
                    .add_dependency(self.file, file, BuildSteps::VALIDATION, BuildSteps::ARCH_EVAL);
            }
            let found: Vec<SymbolKey> = session.st()[variable]
                .evaluations
                .iter()
                .filter_map(|evaluation| evaluation.symbol.get_symbol_ptr().upgrade_weak(session.st()))
                .filter(|found| !through.contains(found))
                .collect();
            through.extend(found);
        }
    }

    fn eval_symbols_from_import_stmt(&mut self, session: &mut SessionInfo, from_stmt: Option<&Identifier>, name_aliases: &[Alias], level: u32, _range: &TextRange) {
        if name_aliases.len() == 1 && name_aliases[0].name.as_str() == "*" {
            // the names it gave (made by the ARCH step at the range of `*`)
            let range = name_aliases[0].range;
            let st = session.st();
            let variables: Vec<VariableKey> = st
                .iter_symbols(*self.sym_stack.last().unwrap())
                .flat_map(|(_, sections)| sections.values().flatten().copied())
                .filter_map(|symbol| match symbol {
                    SymbolKey::Variable(variable) if st[variable].is_import_variable && st[variable].range == range => {
                        Some(variable)
                    }
                    _ => None,
                })
                .collect();
            for variable in variables {
                let imported: Vec<SymbolKey> = session.st()[variable]
                    .evaluations
                    .iter()
                    .filter_map(|evaluation| evaluation.symbol.get_symbol_ptr().upgrade_weak(session.st()))
                    .collect();
                for symbol in imported {
                    self.add_import_chain_dependencies(session, symbol);
                }
            }
            return;
        }
        let is_typing_from = level == 0
            && from_stmt.is_some_and(|module| matches!(module.as_str(), "typing" | "typing_extensions"));
        let affects_typing_aliases = !is_typing_from
            && name_aliases.iter().any(|alias| alias.name.as_str() == "TYPE_CHECKING");
        let import_results: Vec<ImportResult> = resolve_import_stmt(
            session,
            self.file.into(),
            from_stmt,
            name_aliases,
            level,
            Some(&mut self.diagnostics));

        for import_result in import_results.iter() {
            // A `TYPE_CHECKING` re-exported by another file decides whether an `if TYPE_CHECKING:` branch is
            // typing-only in this file's ARCH: rebuild this file's ARCH when the source file changes, also when
            // the source does not bind the name yet and gains it later.
            if affects_typing_aliases {
                let imported_files: Vec<SourceFileKey> = import_result
                    .symbols
                    .iter()
                    .filter_map(|symbol| session.st().get_file(*symbol))
                    .collect();
                for import_file in imported_files {
                    // A cyclic `from ... import TYPE_CHECKING` must not add an ARCH dependency on the file that is
                    // still building this import: it would form a cycle and change the build order.
                    let source_building = SymbolKey::from(import_file)
                        .as_buildable_symbol_key()
                        .is_some_and(|buildable| session.st().build_status(buildable, BuildSteps::ARCH) == BuildStatus::IN_PROGRESS);
                    if !source_building {
                        session.st_mut().add_dependency(self.file, import_file, BuildSteps::ARCH, BuildSteps::ARCH);
                    }
                }
            }
            let variable = session.st().get_positioned_symbol(*self.sym_stack.last().unwrap(), &import_result.var_name, &import_result.range);
            let Some(SymbolKey::Variable(variable_key)) = variable else {
                continue;
            };
            if import_result.found {
                session.st_mut()[variable_key].evaluations = vec![];
                for &import_sym in import_result.symbols.iter() {
                    let has_loop = self.check_for_cyclic_evaluation(session, import_sym, variable_key);
                    if !has_loop { //anti-loop. We want to be sure we are not evaluating to the same sym
                        let instance = match import_sym {
                            SymbolKey::Class(_) => Some(false),
                            _ => None
                        };
                        let evaluation = Evaluation::eval_from_symbol(session.st(), import_sym, instance);
                        session.st_mut()[variable_key].evaluations.push(evaluation);
                        let file_of_import_symbol = session.st().get_file(import_sym);
                        if let Some(import_file) = file_of_import_symbol
                            && self.file != import_file {
                                session.st_mut().add_dependency(self.file, import_file, self.current_step, BuildSteps::ARCH);
                            }
                        self.add_import_chain_dependencies(session, import_sym);
                    } else {
                        let mut file_tree = import_result.file_tree.clone();
                        file_tree.extend(import_result.name.split(".").map(|s| oyarn!("{}", s)));
                        session.st_mut().not_found_paths_mut(self.file).push((self.current_step, file_tree.clone()));
                        session.ep_mgr_mut()[self.entry_point].not_found_symbols.insert(self.file);
                        if self._match_diag_config(session.sync_odoo, import_sym) {
                            self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS02002, &[&file_tree.clone().join(".")], import_result.range));
                        }
                    }
                }

            } else {
                let mut file_tree = import_result.file_tree.clone();
                file_tree.extend(import_result.name.split(".").map(|s| oyarn!("{}", s)));
                if session.sync_odoo.config.diag_missing_imports() != DiagMissingImportsMode::All && is_stdlib_module(StaticTarget::of(session.sync_odoo).version, file_tree[0].as_str()) {
                    continue;
                }
                // the deepest symbol found is rebuilt when the missing name is added to it
                for &import_sym in import_result.symbols.iter() {
                    if let Some(import_file) = session.st().get_file(import_sym)
                        && self.file != import_file {
                            session.st_mut().add_dependency(self.file, import_file, self.current_step, BuildSteps::ARCH);
                        }
                }
                if !self.safe_import.last().unwrap() {
                    session.st_mut().not_found_paths_mut(self.file).push((self.current_step, file_tree.clone()));
                    session.ep_mgr_mut()[self.entry_point].not_found_symbols.insert(self.file);
                    for &import_sym in import_result.symbols.iter() {
                        if self._match_diag_config(session.sync_odoo, import_sym) {
                            self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS02001, &[&file_tree.clone().join(".")], import_result.range));
                        }
                    }
                }
            }
        }
    }

    /// The elements of a comprehension, in its scope (see `PythonArchBuilder::visit_comprehension`).
    fn visit_in_comprehension(
        &mut self,
        session: &mut SessionInfo,
        range: TextRange,
        generators: &[ruff_python_ast::Comprehension],
        elements: &[&Expr],
    ) {
        let scope = *self.sym_stack.last().unwrap();
        let comprehension = session
            .st()
            .get_positioned_symbol(scope, crate::constants::COMPREHENSION_NAME, &range);
        if let Some(comprehension) = comprehension {
            // the targets of each `for`: the items of its iterable, as in a `for` statement (the first iterable is
            // evaluated in the enclosing scope, the others in the comprehension)
            for (index, generator) in generators.iter().enumerate() {
                let (iter_scope, position) = if index == 0 {
                    (scope, range.start())
                } else {
                    (comprehension, generator.iter.range().start())
                };
                // what the iterable binds and its own scopes, as in the ARCH phase
                self.sym_stack.push(iter_scope);
                self.visit_expr(session, &generator.iter);
                self.sym_stack.pop();
                let mut deps = self.new_deps();
                let (evals, _) =
                    Evaluation::eval_from_ast(session, &generator.iter, iter_scope, &position, false, &mut deps);
                session
                    .st_mut()
                    .insert_dependencies(self.file, &deps, self.current_step);
                let items = Self::items_of(session, &evals, iter_scope).unwrap_or_default();
                self.assign_items(session, comprehension, &generator.target, &items);
                self.sym_stack.push(comprehension);
                for condition in generator.ifs.iter() {
                    self.visit_expr(session, condition);
                }
                self.sym_stack.pop();
            }
            self.sym_stack.push(comprehension);
        }
        for element in elements {
            self.visit_expr(session, element);
        }
        if comprehension.is_some() {
            self.sym_stack.pop();
        }
    }

    /// `name = property(fget, ...)` in a class body: the getter function, whose result is the value of the
    /// attribute when it is read.
    fn property_assignment_getter(
        &self,
        session: &mut SessionInfo,
        value: Option<&Expr>,
        evaluations: &[Evaluation],
        parent: SymbolKey,
        position: &TextSize,
    ) -> Option<Wk<SymbolKey>> {
        let value = value?;
        let Expr::Call(call) = value else { return None };
        // the call gives an instance of `builtins.property`
        let is_property = evaluations.iter().any(|evaluation| {
            evaluation
                .symbol
                .get_symbol_ptr()
                .upgrade_weak(session.st())
                .is_some_and(|symbol| matches!(symbol, SymbolKey::Class(_))
                    && session.sync_odoo.match_tree_from_any_entry(symbol, (&["builtins"], &["property"])))
        });
        if !is_property {
            return None;
        }
        let fget = call.arguments.args.first().or_else(|| {
            call.arguments
                .keywords
                .iter()
                .find(|keyword| keyword.arg.as_ref().is_some_and(|arg| arg.id == "fget"))
                .map(|keyword| &keyword.value)
        })?;
        let mut deps = vec![vec![], vec![]];
        if !self.file_mode {
            deps.push(vec![]);
        }
        let (evals, _) = Evaluation::eval_from_ast(session, fget, parent, position, false, &mut deps);
        session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
        evals.iter().find_map(|evaluation| {
            let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            SymbolTable::follow_ref(&ptr, session, None, false, false, None, None)
                .into_iter()
                .find_map(|followed| match followed.upgrade_weak(session.st()) {
                    Some(SymbolKey::Function(function)) => Some(Wk::from(SymbolKey::Function(function))),
                    _ => None,
                })
        })
    }

    fn handle_assigns(&mut self, session: &mut SessionInfo, assigns: Vec<Assign>, range: &TextRange, value_is_type_alias: bool){
        // the values of the attribute targets are all evaluated before any symbol is created
        let mut pending_ext: Vec<Option<PendingExtSymbol>> = assigns
            .iter()
            .map(|assign| match assign.target {
                AssignTargetType::Attribute(ref attr_expr) => self.eval_attribute_ext_symbol(session, assign, attr_expr, range),
                _ => None,
            })
            .collect();
        // the symbols created by this statement with a value that resolved to nothing when it was evaluated
        let mut retry_ext: Vec<usize> = vec![];
        // the symbols created by every attribute target of the statement (retried only with two or more of them)
        let several_pending = pending_ext.iter().flatten().count() >= 2;
        let mut created_by_statement: Vec<(usize, VariableKey)> = vec![];
        for (assign_index, assign) in assigns.iter().enumerate() {
            match assign.target {
                AssignTargetType::Name(ref name_expr) => {
                    // a `:=` in a comprehension binds in the enclosing scope (PEP 572)
                    let scope = crate::core::python_arch_builder::comprehension_free_scope(session, &self.sym_stack);
                    let variable = session
                        .st()
                        .get_positioned_symbol(scope, &name_expr.id, &name_expr.range);
                    if let Some(SymbolKey::Variable(variable_key)) = variable {
                        let parent = session.st()[variable_key].parent();
                        if assign.annotation.is_none() && assign.value.is_none() {
                            panic!("either value or annotation should exists");
                        }
                        let mut deps = vec![vec![], vec![]];
                        if !self.file_mode {
                            deps.push(vec![]);
                        }
                        // `Alias: TypeAlias = int | str` is the value: `TypeAlias` is no type of it, nor is a bare `Final`
                        let annotation = assign.annotation.as_ref().filter(|annotation| !Self::is_annotation_without_type(annotation));
                        if annotation.is_none() && assign.value.is_none() {
                            continue;
                        }
                        let mut ann_evaluations = annotation.map(|annotation| Evaluation::eval_annotation(session, annotation, parent, &range.start(), &mut deps));
                        session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                        // an annotation naming a function or a module (`guess: callable`) is no type: nothing is known
                        if let Some((evaluations, _)) = ann_evaluations.as_mut() {
                            let st = session.st();
                            evaluations.retain(|evaluation| {
                                let ptr = evaluation.symbol.get_symbol_ptr();
                                !(ptr.has_weak()
                                    && matches!(
                                        ptr.get_weak().weak.upgrade(st),
                                        Some(
                                            SymbolKey::Function(_)
                                                | SymbolKey::File(_)
                                                | SymbolKey::PythonPackage(_)
                                                | SymbolKey::Namespace(_)
                                                | SymbolKey::Module(_)
                                        )
                                    ))
                            });
                        }
                        deps = vec![vec![], vec![]];
                        if !self.file_mode {
                            deps.push(vec![]);
                        }
                        // the value of a `:=` is evaluated where it stands, in the comprehension
                        let current = *self.sym_stack.last().unwrap();
                        let value_scope = if scope == current { parent.into() } else { current };
                        let value_evaluations = assign.value.as_ref().map(|value| {
                            if value_is_type_alias {
                                Evaluation::eval_lazy_annotation_in_scope(
                                    session,
                                    value,
                                    value_scope,
                                    &range.start(),
                                    &mut deps,
                                    false,
                                )
                            } else {
                                Evaluation::eval_from_ast(session, value, value_scope, &range.start(), false, &mut deps)
                            }
                        });
                        session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                        let mut take_value = false;
                        if let Some((val_eval, _diags)) = &value_evaluations {
                            if val_eval.len() == 1 {
                                let evaluation = &val_eval[0];
                                let sym_weak = evaluation.symbol.get_symbol_as_weak(session, None, &mut vec![], Some(parent.into()));
                                if let Some(sym_key) = sym_weak.weak.upgrade(session.st())
                                    && SymbolTable::is_field_class(session, sym_key) {
                                        take_value = true;
                                    }
                            }
                            if !take_value{
                                take_value = ann_evaluations.is_none();
                            }
                        }
                        let (eval, diags) = if take_value {
                            value_evaluations.unwrap()
                        } else {
                            if let Some((mut val_eval, _diags)) = value_evaluations {
                                let declared = &mut ann_evaluations.as_mut().unwrap().0;
                                let mut types: Vec<EvaluationSymbolPtr> = vec![];
                                for eval in declared.iter() {
                                    let ptr = eval.symbol.get_symbol_ptr();
                                    // `Rows = list[Any]`, `rows: Rows = [...]`: the type that the name stands for
                                    match ptr.upgrade_weak(session.st()) {
                                        Some(SymbolKey::Variable(_)) => {
                                            types.extend(SymbolTable::follow_ref(ptr, session, None, false, false, None, None));
                                        }
                                        _ => types.push(ptr.clone()),
                                    }
                                }
                                // `movie: Movie = {"title": "x"}` too: its other fields are of other types
                                if generics::are_typed_dicts(session, &types)
                                    || types.iter().any(|ptr| generics::type_args(ptr).is_some())
                                {
                                    for eval in val_eval.iter_mut() {
                                        generics::fit_declared_items(session, &types, eval.symbol.get_mut_symbol_ptr());
                                    }
                                }
                                declared.extend(val_eval);
                            }
                            ann_evaluations.unwrap()
                        };
                        // `a, b = <value>`: the element of the value at the index of the target
                        let eval = assign.outer.iter().fold(eval, |eval, &(i, l, a)| Self::unpacked_items_at(session, &eval, i, l, a));
                        let eval = match (assign.index, assign.unpacked_len) {
                            (None, _) => eval,
                            (Some(index), Some(len)) if assign.starred => {
                                Self::starred_items(session, &eval, index, len, parent.into(), *range)
                            }
                            (Some(index), Some(len)) => Self::unpacked_items_at(session, &eval, index, len, assign.after_star),
                            (Some(_), None) => vec![],
                        };
                        // `RED = 1` in the body of an `Enum`: a member, an instance of the class (not the value)
                        let enum_class =
                            Self::enum_member_of(session, scope, &name_expr.id, assign.value.as_ref(), &eval);
                        session.st_mut()[variable_key].is_enum_member = enum_class.is_some();
                        let eval = match enum_class {
                            Some(class) => vec![Evaluation::eval_from_symbol(
                                session.st(),
                                SymbolKey::Class(class),
                                Some(true),
                            )],
                            None => eval,
                        };
                        // a `Reference` field declared here (`ref = fields.Reference(...)`): its value looks for the
                        // other declarations of the field by name (`PythonArchEvalHooks::reference_values`)
                        let mut eval = eval;
                        for evaluation in eval.iter_mut() {
                            if let EvaluationSymbolPtr::WEAK(weak) = evaluation.symbol.get_mut_symbol_ptr()
                                && weak.context.get(ContextKey::FieldParent).is_some()
                                && weak.weak.upgrade(session.st()).is_some_and(|class| {
                                    SymbolTable::is_specific_field_class(session, class, &["Reference"])
                                    // `parent_id = fields.Many2one(tracking=3)`: the comodel is the one of another
                                    // declaration of the field (`PythonArchEvalHooks::eval_relational`)
                                    || (weak.context.get(ContextKey::ComodelName).is_none()
                                        && weak.context.get(ContextKey::Related).is_none()
                                        && SymbolTable::is_specific_field_class(session, class, &["Many2one", "One2many", "Many2many"]))
                                }) {
                                    weak.context.insert(ContextKey::FieldName, ContextValue::STRING(name_expr.id.to_string()));
                                }
                        }
                        // A `global name` assignment in a function writes the module variable: its value is one
                        // of the possible values of the module name (`G = A()` at module level, `G = B()` here).
                        if let crate::core::symbols::storage::parents::FileContentParent::Function(function) = parent
                            && self.declares_global(session, function, name_expr.id.as_str())
                        {
                            let file = session.st().get_file(variable_key.into());
                            if let Some(file) = file {
                                let file_scope = SymbolKey::from(file);
                                let symbols = session
                                    .st()
                                    .get_content_symbol(file_scope, name_expr.id.as_str(), name_expr.range.start().to_u32())
                                    .symbols;
                                for symbol in symbols {
                                    let SymbolKey::Variable(target) = symbol else { continue };
                                    let target_parent = session.st()[target].parent();
                                    if target != variable_key
                                        && !matches!(
                                            target_parent,
                                            crate::core::symbols::storage::parents::FileContentParent::Function(_)
                                                | crate::core::symbols::storage::parents::FileContentParent::Class(_)
                                        )
                                    {
                                        let mut evaluations = session.st()[target].evaluations.clone();
                                        for evaluation in eval.iter() {
                                            if !evaluations.contains(evaluation) {
                                                evaluations.push(evaluation.clone());
                                            }
                                        }
                                        session.st_mut()[target].evaluations = evaluations;
                                    }
                                }
                            }
                        }
                        let property_getter = if matches!(
                            parent,
                            crate::core::symbols::storage::FileContentParent::Class(_)
                        ) {
                            self.property_assignment_getter(
                                session,
                                assign.value.as_ref(),
                                &eval,
                                parent.into(),
                                &range.start(),
                            )
                        } else {
                            None
                        };
                        let v_mut = &mut session.st_mut()[variable_key];
                        v_mut.evaluations = eval;
                        v_mut.property_getter = property_getter;
                        self.diagnostics.extend(diags);
                        let var_name = v_mut.name.clone();
                        let evaluations = v_mut.evaluations.clone();
                        let mut dep_to_add = vec![];
                        let mut to_remove = vec![];
                        for (ix, evaluation) in evaluations.iter().enumerate() {
                            if let Some(sym) = evaluation.symbol.get_symbol_as_weak(session, None, &mut self.diagnostics, None).weak.upgrade(session.st()) {
                                if sym == variable_key {
                                    // TODO: investigate deps, and fix cyclic evals
                                    let file_path = session.st().get_file(parent.into()).map(|file| session.st().path(file));
                                    warn!("Found cyclic evaluation symbol: {}, parent: {}, file: {}", var_name, session.st().name(parent), file_path.unwrap_or("N/A"));
                                    to_remove.push(ix);
                                    continue;
                                }
                                if let Some(file) = session.st().get_file(sym)
                                    && self.file != file {
                                        dep_to_add.push(file);
                                    }
                            }
                        }
                        let v_mut = &mut session.st_mut()[variable_key];
                        for ix in to_remove.into_iter().rev() {
                            v_mut.evaluations.remove(ix);
                        }
                        for dep in dep_to_add {
                            session.st_mut().add_dependency(self.file, dep, self.current_step, BuildSteps::ARCH);
                        }
                        // `T = TypeVar("T", bound=B)`, `TypeVar("T", A, B)`: what a value of type T is
                        let bound_exprs: Vec<Expr> = match &assign.value {
                            Some(Expr::Call(call))
                                if assign.index.is_none() && generics::is_type_var(session, variable_key.into()) =>
                            {
                                let bound: Vec<Expr> = call
                                    .arguments
                                    .keywords
                                    .iter()
                                    .filter(|k| k.arg.as_ref().is_some_and(|a| a.id == "bound"))
                                    .map(|k| k.value.clone())
                                    .collect();
                                if bound.is_empty() {
                                    call.arguments.args.iter().skip(1).cloned().collect()
                                } else {
                                    bound
                                }
                            }
                            _ => vec![],
                        };
                        let bound = Self::eval_type_var_bound(
                            session,
                            &bound_exprs,
                            parent.into(),
                            self.file,
                            self.current_step,
                            false,
                            false,
                        );
                        session.st_mut()[variable_key].type_var_bound = bound;
                    } else {
                        debug!("Symbol not found");
                    }
                },
                AssignTargetType::Attribute(ref attr_expr) => {
                    if let Some(pending) = pending_ext[assign_index].take() {
                        let unresolved = pending.evaluations.is_empty();
                        let created = Self::inject_attribute_ext_symbol(session, pending, attr_expr);
                        if several_pending {
                            if unresolved {
                                retry_ext.push(assign_index);
                            }
                            created_by_statement.extend(created.into_iter().map(|variable| (assign_index, variable)));
                        }
                    }
                    // Validation for compute methods, only in function mode
                    if self.file_mode {
                        continue;
                    }
                    // Checks if we are in a class method, and if the attribute is a field of the model
                    let Some(parent_class) = session.st().get_in_parents(self.sym_stack[0], &[SymType::CLASS], true) else {
                        continue;
                    };

                    // let parent_class = parent_class.borrow();
                    let c = parent_class.unwrap_class_key();
                    let Some(model_data) = session.st()[c]._model.as_ref() else {
                        continue;
                    };
                    let model_name = model_data.name.clone();
                    let Some(model) = session.model_mgr().get_model_key(&model_name) else {
                        continue;
                    };
                    let fn_name = session.st().name(self.sym_stack[0]).clone();
                    let module = session.st().find_module(parent_class);
                    // walks the model and its parents: only once a target is known to be a field
                    let mut allowed_fields: Option<HashSet<OYarn>> = None;

                    let mut expr = Expr::Attribute(attr_expr.clone());
                    let mut invalid_field = false;
                    let mut valid_field = false;
                    // Check the  whole attribute chain, to see if we are in a field of the model that is valid
                    // so for z.a.b.c, checks, z.a, z.a.b, z.a.b.c, if one of them is valid it is okay
                    'while_block: while matches!(expr, Expr::Attribute(_)){
                        let assignee = Evaluation::eval_from_ast(session, &expr, *self.sym_stack.last().unwrap(), &attr_expr.range.start(), false, &mut vec![]);
                        for evaluation in assignee.0 {
                            let evaluation_symbol_ptr = evaluation.symbol.get_symbol_weak_transformed(session, None, &mut vec![], None);
                            let Some(sym_key) = evaluation_symbol_ptr.upgrade_weak(session.st()) else {
                                continue;
                            };
                            if !SymbolTable::is_field(session, sym_key) {
                                continue;
                            }
                            // a field of a record of another model (`line = env['x.line'].new(); line.y = ...`)
                            let field_model =
                                session
                                    .st()
                                    .get_in_parents(sym_key, &[SymType::CLASS], true)
                                    .and_then(|class| {
                                        session.st()[class.unwrap_class_key()]
                                            ._model
                                            .as_ref()
                                            .map(|m| m.name.clone())
                                    });
                            if let Some(field_model) = field_model
                                && field_model != model_name
                                && !(self.is_inherited_model(session, model, &field_model)
                                    && self.is_record_of(
                                        session,
                                        &expr.as_attribute_expr().unwrap().value,
                                        &attr_expr.range.start(),
                                        &model_name,
                                    ))
                            {
                                continue;
                            }
                            let field_name = session.st().name(sym_key).clone();
                            let allowed = allowed_fields.get_or_insert_with(|| {
                                session.model_mgr()[model].get_method_computed_field_names(session, module, &fn_name)
                            });
                            if allowed.is_empty() {
                                break 'while_block;
                            }
                            if allowed.contains(&field_name){
                                valid_field = true;
                                break 'while_block;
                            }
                            invalid_field = true;
                        }
                        expr = *expr.as_attribute_expr().unwrap().value.clone();
                    }

                    // If there is some modified fields in the method, that are not the correct ones, show diagnostic
                    if !valid_field && invalid_field {
                        self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS03019, &[], attr_expr.range));
                    }
                }
            }
        }
        // A target takes no symbol created by itself or by an earlier target of the statement: only a later one, so that
        // `self.x, self.y = self.y, self.x` has no cycle.
        // `self.x, self.y = self.y, 1`: `self.y` is declared by this very statement, so it resolves once the symbols exist
        for assign_index in retry_ext {
            let AssignTargetType::Attribute(ref attr_expr) = assigns[assign_index].target else { continue };
            // the diagnostics of the value were published by the first evaluation
            let diagnostics_len = self.diagnostics.len();
            let late = self.eval_attribute_ext_symbol(session, &assigns[assign_index], attr_expr, range);
            self.diagnostics.truncate(diagnostics_len);
            let Some(late) = late else { continue };
            // only the symbols of this target get the late value
            let created: Vec<VariableKey> =
                created_by_statement.iter().filter(|(i, _)| *i == assign_index).map(|(_, v)| *v).collect();
            let evaluations: Vec<Evaluation> = late
                .evaluations
                .into_iter()
                .filter(|evaluation| {
                    let symbol = evaluation.symbol.get_symbol_ptr().upgrade_weak(session.st());
                    !symbol.is_some_and(|symbol| created_by_statement.iter().any(|(i, variable)| *i <= assign_index && SymbolKey::Variable(*variable) == symbol))
                })
                .collect();
            for variable in created {
                session.st_mut()[variable].evaluations = evaluations.clone();
            }
        }
    }

    /// `base.x = ...`: inject `x` into each symbol `base` evaluates to (`self` in a method, an instance
    /// or a class anywhere, but also a namespace, a package, a file or a function, like `odoo._ = _`),
    /// as an ext symbol owned by the function whose body holds the assignment, else by the file.
    ///
    /// Split in two: this evaluates the targets and the value, `inject_attribute_ext_symbol` creates the symbols. All
    /// the values of a statement are evaluated first (`self.x, self.y = self.y, self.x` reads the old `x`).
    fn eval_attribute_ext_symbol(&mut self, session: &mut SessionInfo, assign: &Assign, attr_expr: &ExprAttribute, range: &TextRange) -> Option<PendingExtSymbol> {
        // The body of a function of the file is evaluated with the file the first time, and alone once the function
        // is reset (`SymbolTable::invalidate_sub_functions`): the function owns the symbol in both cases, so that its
        // reset retires the symbol. Owned by the file, the symbol stayed and the function injected a second one.
        let owner = self.sym_stack.iter().copied()
            .find(|symbol| matches!(symbol, SymbolKey::Function(_)))
            .unwrap_or(self.sym_stack[0]);
        let scope = *self.sym_stack.last().unwrap();
        let mut deps = vec![vec![], vec![]];
        if !self.file_mode {
            deps.push(vec![]);
        }
        let (base_evaluations, _) = Evaluation::eval_from_ast(session, &attr_expr.value, scope, &attr_expr.range.start(), false, &mut deps);
        let mut targets = SymbolTable::evaluated_ext_targets(session, &base_evaluations);
        // `form.product_id = product` sets the field of the record, not an attribute that every `Form` would have
        // `t = object.__new__(cls); t.name = ...`: the object is of a class we do not know; on `object` every class would
        // have the attribute
        targets.retain(|target| {
            !matches!(target, SymbolKey::Class(class) if Evaluation::is_form_class(session, *class))
                && !session.sync_odoo.match_tree_from_any_entry(*target, (&["builtins"], &["object"]))
        });
        if !targets.is_empty() {
            let of_all_models = self.classes_of_all_models(session, &base_evaluations);
            targets.retain(|target| !of_all_models.contains(target));
        }
        self.replaces_constructor(session, attr_expr, &targets, scope);
        if targets.is_empty() {
            return None;
        }
        // evaluate the value before creating the symbols, so that `self.x = self.x + 1` can't evaluate to itself
        let evaluations = if let (Some(index), Some(len), Some(value)) = (assign.index, assign.unpacked_len, assign.value.as_ref()) {
            let (value_evaluations, diags) = Evaluation::eval_from_ast(session, value, scope, &range.start(), false, &mut deps);
            self.diagnostics.extend(diags);
            let value_evaluations = assign.outer.iter().fold(value_evaluations, |eval, &(i, l, a)| Self::unpacked_items_at(session, &eval, i, l, a));
            Self::unpacked_items_at(session, &value_evaluations, index, len, assign.after_star)
        } else if assign.index.is_some() { //the value is the indexed element of an iterable, so its evaluation would be wrong
            vec![]
        } else if let Some(annotation) = assign.annotation.as_ref().filter(|annotation| !Self::is_annotation_without_type(annotation)) {
            let (evaluations, diags) = Evaluation::eval_annotation(session, annotation, scope, &range.start(), &mut deps);
            self.diagnostics.extend(diags);
            evaluations
        } else if let Some(value) = assign.value.as_ref() {
            let (evaluations, diags) = Evaluation::eval_from_ast(session, value, scope, &range.start(), false, &mut deps);
            self.diagnostics.extend(diags);
            evaluations
        } else {
            vec![]
        };
        session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
        // plain functions stored on an instance are not bound to it (a bound method `other.m` keeps its binding)
        let through_instance = base_evaluations.iter().any(|evaluation| {
            let symbol = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            SymbolTable::follow_ref(&symbol, session, None, false, false, None, None)
                .iter()
                .any(|followed| followed.has_weak() && followed.get_weak().instance == Some(true))
        });
        // the other values (`is_alive or (lambda: True)`: a callable value, None) are never bound either
        // also through a name (`self.fn = fn`, a parameter with a function as default)
        // Followed only when it matters: following the value of `odoo._ = _` builds the files it leads to, and those
        // that import `_` from `odoo` would be evaluated before it exists.
        let on_instance = through_instance && targets.iter().any(|target| matches!(target, SymbolKey::Class(_)));
        let followed: Vec<EvaluationSymbolPtr> = evaluations
            .iter()
            .filter(|_| on_instance)
            .flat_map(|evaluation| {
                let symbol = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
                SymbolTable::follow_ref(&symbol, session, None, false, false, None, None)
            })
            .collect();
        let functions: Vec<&EvaluationSymbolPtr> = followed
            .iter()
            .filter(|ptr| {
                ptr.has_weak() && matches!(ptr.get_weak().weak.upgrade(session.st()), Some(SymbolKey::Function(_)))
            })
            .collect();
        let plain_functions = !functions.is_empty()
            && functions.iter().all(|ptr| {
                !matches!(
                    ptr.get_weak().context.get(ContextKey::IsAttrOfInstance),
                    Some(ContextValue::BOOLEAN(true))
                )
            });
        Some(PendingExtSymbol {
            targets,
            owner,
            evaluations,
            is_instance_attribute: on_instance && plain_functions,
        })
    }

    /// The classes among the records of `evaluations` that every model inherits: `BaseModel`, for records whose model is
    /// not known (`for company, taxes in self.grouped('company_id').items(): taxes.group_id = ...`), and the model `base`.
    /// The assignment sets a field of the model that the records have, and gives no name to the others: the classes of
    /// models have `__slots__`, so a record takes no new attribute. Only the ORM sets its slots, in the file of `BaseModel`.
    fn classes_of_all_models(&self, session: &mut SessionInfo, evaluations: &[Evaluation]) -> Vec<SymbolKey> {
        if session.sync_odoo.config.odoo_path().is_none() {
            return vec![];
        }
        let Some(base_model) = crate::core::python_arch_eval_hooks::get_base_model_symbol(session.sync_odoo) else {
            return vec![];
        };
        if session.st().get_file(base_model) == Some(self.file) {
            return vec![];
        }
        let mut found = vec![];
        for evaluation in evaluations {
            let symbol = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            for followed in SymbolTable::follow_ref(&symbol, session, None, false, false, None, None) {
                if followed.has_weak()
                    && followed.get_weak().instance == Some(true)
                    && let Some(SymbolKey::Class(class)) = followed.upgrade_weak(session.st())
                    && match session.st()[class]._model.as_ref() {
                        Some(model) => model.name == "base",
                        None => base_model == SymbolKey::Class(class) || Self::is_model_class(session, class),
                    }
                {
                    found.push(SymbolKey::Class(class));
                }
            }
        }
        found
    }

    /// `X.__init__ = f`, `X.__new__.__defaults__ = (None,) * 2`: the calls of `X` are not checked any more.
    fn replaces_constructor(&self, session: &mut SessionInfo, attr_expr: &ExprAttribute, targets: &[SymbolKey], scope: SymbolKey) {
        let is_constructor = |name: &str| matches!(name, "__init__" | "__new__");
        let classes: Vec<SymbolKey> = if is_constructor(attr_expr.attr.as_str()) {
            targets.to_vec()
        } else if matches!(attr_expr.attr.as_str(), "__defaults__" | "__kwdefaults__" | "__code__")
            && let Expr::Attribute(method) = attr_expr.value.as_ref()
            && is_constructor(method.attr.as_str())
        {
            let (evaluations, _) = Evaluation::eval_from_ast(session, &method.value, scope, &attr_expr.range.start(), false, &mut vec![vec![], vec![]]);
            SymbolTable::evaluated_ext_targets(session, &evaluations)
        } else {
            return;
        };
        for class in classes {
            if let SymbolKey::Class(class) = class {
                session.st_mut()[class].constructor.get_or_insert_default().unsure = true;
            }
        }
    }

    /// The symbols of an attribute assignment evaluated by `eval_attribute_ext_symbol`.
    fn inject_attribute_ext_symbol(session: &mut SessionInfo, pending: PendingExtSymbol, attr_expr: &ExprAttribute) -> Vec<VariableKey> {
        let mut created = vec![];
        for target in pending.targets {
            let variable = session.st_mut().add_new_ext_symbol(target, &attr_expr.attr.id, attr_expr.attr.range, pending.owner);
            session.st_mut()[variable].evaluations = pending.evaluations.clone();
            session.st_mut()[variable].is_instance_attribute =
                pending.is_instance_attribute && matches!(target, SymbolKey::Class(_));
            created.push(variable);
        }
        created
    }

fn  _visit_ann_assign(&mut self, session: &mut SessionInfo, ann_assign_stmt: &StmtAnnAssign) {
        self.visit_expr(session, &ann_assign_stmt.target);
        if let Some(value) = ann_assign_stmt.value.as_ref() {
            self.visit_expr(session, value);
        }
        let assigns = match ann_assign_stmt.value.as_ref() {
            Some(value) => python_utils::unpack_assign(&[*ann_assign_stmt.target.clone()], Some(&ann_assign_stmt.annotation), Some(value)),
            None => python_utils::unpack_assign(&[*ann_assign_stmt.target.clone()], Some(&ann_assign_stmt.annotation), None)
        };
        self.handle_assigns(session, assigns, &ann_assign_stmt.range, false);
    }

    fn _visit_assign(&mut self, session: &mut SessionInfo, assign_stmt: &StmtAssign) {
        for target in assign_stmt.targets.iter() {
            self.visit_expr(session, target);
        }
        self.visit_expr(session, &assign_stmt.value);
        let assigns = python_utils::unpack_assign(&assign_stmt.targets, None, Some(&assign_stmt.value));
        self.handle_assigns(session, assigns, &assign_stmt.range, false);
    }

    fn visit_named_expr(&mut self, session: &mut SessionInfo, named_expr: &ExprNamed) {
        self.visit_expr(session, &named_expr.value);
        let assigns = python_utils::unpack_assign(&[*named_expr.target.clone()], None, Some(&named_expr.value));
        self.handle_assigns(session, assigns, &named_expr.range, false);
    }

    /// Whether the base `base` is `typing.Protocol` or `Protocol[...]`.
    fn names_protocol(&mut self, session: &mut SessionInfo, base: &Expr, position: TextSize) -> bool {
        let named = match base {
            Expr::Subscript(sub) => sub.value.as_ref(),
            other => other,
        };
        let is_protocol_name = match named {
            Expr::Name(name) => name.id.as_str() == "Protocol",
            Expr::Attribute(attribute) => attribute.attr.as_str() == "Protocol",
            _ => false,
        };
        if !is_protocol_name {
            return false;
        }
        let mut deps = vec![vec![], vec![]];
        let (evals, _) = Evaluation::eval_from_ast(
            session,
            named,
            *self.sym_stack.last().unwrap(),
            &position,
            false,
            &mut deps,
        );
        session
            .st_mut()
            .insert_dependencies(self.file, &deps, BuildSteps::ARCH_EVAL);
        evals.iter().any(|eval| {
            eval.symbol
                .get_symbol_ptr()
                .upgrade_weak(session.st())
                .is_some_and(|symbol| {
                    generics::special_form(session, generics::resolve_imports(session, symbol))
                        == Some(generics::SpecialForm::Protocol)
                })
        })
    }

    /// The type variables of a `Generic[...]` or `Protocol[...]` base, `None` for another base.
    fn declared_type_params(
        &mut self,
        session: &mut SessionInfo,
        base: &Expr,
        position: TextSize,
    ) -> Option<Vec<Wk<SymbolKey>>> {
        let Expr::Subscript(sub) = base else { return None };
        let mut deps = vec![vec![], vec![]];
        let (left, _) = Evaluation::eval_from_ast(
            session,
            &sub.value,
            *self.sym_stack.last().unwrap(),
            &position,
            false,
            &mut deps,
        );
        session
            .st_mut()
            .insert_dependencies(self.file, &deps, BuildSteps::ARCH_EVAL);
        let [left] = left.as_slice() else { return None };
        let left = left.symbol.get_symbol_ptr().upgrade_weak(session.st())?;
        let form = generics::special_form(session, generics::resolve_imports(session, left))?;
        if !matches!(form, generics::SpecialForm::Generic | generics::SpecialForm::Protocol) {
            return None;
        }
        let elements: Vec<&Expr> = match sub.slice.as_ref() {
            Expr::Tuple(tuple) => tuple.elts.iter().collect(),
            other => vec![other],
        };
        let mut params = vec![];
        for element in elements {
            let mut deps = vec![vec![], vec![]];
            let (evals, _) = Evaluation::eval_from_ast(
                session,
                element,
                *self.sym_stack.last().unwrap(),
                &position,
                true,
                &mut deps,
            );
            session
                .st_mut()
                .insert_dependencies(self.file, &deps, BuildSteps::ARCH_EVAL);
            params.extend(
                evals
                    .iter()
                    .filter_map(|eval| generics::type_var_of(session, eval.symbol.get_symbol_ptr())),
            );
        }
        Some(params)
    }

    /// The type variables in these type arguments, in order of first appearance.
    fn collect_type_vars(session: &SessionInfo, args: &generics::TypeArgs, out: &mut Vec<Wk<SymbolKey>>) {
        for ptr in args.iter().flatten() {
            if let Some(var) = generics::type_var_of(session, ptr) {
                if !out.contains(&var) {
                    out.push(var);
                }
            } else if let Some(nested) = generics::type_args(ptr) {
                Self::collect_type_vars(session, nested, out);
            }
        }
    }

    /// The items of an iteration whose `__iter__` returns `eval_iter`: what the `__next__` of
    /// that iterator returns, substituted. `None` when `__iter__` is a hook or returns `Self`
    /// (recordsets), or the iterator has no typed `__next__`.
    fn iteration_items(
        session: &mut SessionInfo,
        eval_iter: &Evaluation,
        iter_bindings: &generics::Bindings,
        iterable: &EvaluationSymbolPtr,
        next: &str,
    ) -> Option<Vec<Evaluation>> {
        if eval_iter.symbol.get_symbol_hook.is_some() {
            return None;
        }
        let iterator = match eval_iter.symbol.get_symbol_ptr() {
            // `def __iter__(self) -> Self` (`enumerate`, `zip`...): the iterable is its own iterator.
            EvaluationSymbolPtr::SELF(_) if generics::type_args(iterable).is_some() => iterable.clone(),
            EvaluationSymbolPtr::WEAK(_) => {
                let [iterator] = generics::substitute(session, eval_iter.symbol.get_symbol_ptr(), iter_bindings)
                    .try_into()
                    .ok()?;
                iterator
            }
            _ => return None,
        };
        let iterator_class = iterator
            .upgrade_weak(session.st())
            .filter(|class| matches!(class, SymbolKey::Class(_)))?;
        let is_async = next == "__anext__";
        let (nexts, _) =
            SymbolTable::get_member_symbol(session, iterator_class, next, None, true, false, false, false, false);
        let [SymbolKey::Function(next)] = nexts.as_slice() else {
            return None;
        };
        let next = *next;
        let next_bindings = generics::owner_class(session, next.into())
            .map(|owner| generics::bindings_for(session, iterator_class, generics::type_args(&iterator), owner))
            .unwrap_or_default();
        if !SyncOdoo::ensure_evaluations_for_use(session, next, !next_bindings.is_empty()) {
            return None;
        }
        let substituted: Vec<EvaluationSymbolPtr> = session.st()[next]
            .evaluations
            .clone()
            .iter()
            .flat_map(|eval| generics::substitute(session, eval.symbol.get_symbol_ptr(), &next_bindings))
            .collect();
        let mut items: Vec<Evaluation> = vec![];
        for item in substituted {
            // only `__anext__` gives what is awaited: a plain `for` over awaitables gives the awaitables
            let awaited = if is_async { Self::awaited(session, item) } else { vec![item] };
            for item in awaited {
                if item.has_weak() && generics::type_var_of(session, &item).is_none() {
                    items.push(Evaluation::eval_from_ptr(&item));
                }
            }
        }
        (!items.is_empty()).then_some(items)
    }

    /// What `await value` gives: for an `Awaitable[T]` or `Coroutine[S, R, T]` either `T`, or the last type argument
    /// of what the `__await__` method of its class returns (a `Task[T]`, `Future[T]`); else the value itself.
    pub(crate) fn awaited(session: &mut SessionInfo, value: EvaluationSymbolPtr) -> Vec<EvaluationSymbolPtr> {
        let Some(class) = value.upgrade_weak(session.st()) else {
            return vec![value];
        };
        let is_awaitable = ["Awaitable", "Coroutine"].into_iter().any(|name| {
            session.sync_odoo.match_tree_from_any_entry(class, (&["typing"], &[name]))
        });
        if is_awaitable {
            return generics::type_args(&value)
                .and_then(|args| args.last().cloned())
                .unwrap_or_default();
        }
        let (members, _) = SymbolTable::get_member_symbol(session, class, "__await__", None, true, false, true, false, false);
        let Some(&SymbolKey::Function(method)) = members.first() else {
            return vec![value];
        };
        let results = decorators::method_results(session, &value, class, method, &[]);
        let mut awaited: Vec<EvaluationSymbolPtr> = vec![];
        for result in results {
            if let Some(args) = generics::type_args(&result)
                && args.len() >= 3
                && let Some(last) = args.last()
            {
                awaited.extend(last.iter().filter(|ptr| generics::type_var_of(session, ptr).is_none()).cloned());
            }
        }
        if awaited.is_empty() {
            vec![value]
        } else {
            awaited
        }
    }

    /// The method that gives the iterator of `class`, and that of the iterator that gives its items: those of `async
    /// for` for a class with no others.
    fn iteration_methods(session: &mut SessionInfo, class: SymbolKey) -> Option<(FunctionKey, &'static str)> {
        for (iter, next) in [("__iter__", "__next__"), ("__aiter__", "__anext__")] {
            let (iters, _) =
                SymbolTable::get_member_symbol(session, class, iter, None, true, false, false, false, false);
            match iters.as_slice() {
                [SymbolKey::Function(iter)] => return Some((*iter, next)),
                [] => {}
                _ => return None,
            }
        }
        None
    }

    /// The element `index` of `len` targets unpacked from a value of these evaluations (`a, b = pair()`): of a tuple
    /// with typed elements (`tuple[int, Item]`, `tuple[Item, ...]`), else an item of iterating over it (records,
    /// `list[X]`). A target after a `*name` (`after_star`) counts from the end of a tuple of fixed length.
    fn unpacked_items_at(
        session: &mut SessionInfo,
        evaluations: &[Evaluation],
        index: usize,
        len: usize,
        after_star: bool,
    ) -> Vec<Evaluation> {
        let mut result: Vec<Evaluation> = vec![];
        let mut is_open = false;
        let mut is_sure = true;
        for evaluation in evaluations {
            let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            for followed in SymbolTable::follow_ref(&ptr, session, None, false, false, None, None) {
                if !followed.has_weak() || followed.get_weak().instance != Some(true) {
                    continue;
                }
                is_open |= generics::is_open_union_alternative(&followed);
                is_sure &= generics::are_sure(std::slice::from_ref(&followed));
                let tuple_args = followed
                    .upgrade_weak(session.st())
                    .and_then(|class| generics::tuple_type_args(session, class, generics::type_args(&followed)));
                let (index, len) = match tuple_args.as_ref() {
                    // only a tuple of fixed length counts from the end (a list, `tuple[X, ...]` and other iterables
                    // keep the position)
                    Some(args)
                        if after_star
                            && args.len() + 1 >= len
                            && !(args.len() == 2
                                && args[1].iter().all(|a| {
                                    a.upgrade_weak(session.st())
                                        == session.sync_odoo.get_ts_ellipsis().upgrade(session.st())
                                })) =>
                    {
                        (args.len() + index - len, args.len())
                    }
                    // a target before a `*name`: the length of the tuple is not the number of targets
                    Some(args) if args.len() > len && index + 1 < len => (index, args.len()),
                    _ => (index, len),
                };
                let elements = Self::tuple_element(session, &Evaluation::eval_from_ptr(&followed), index, len);
                if !elements.is_empty() {
                    result.extend(elements);
                    continue;
                }
                let is_tuple =
                    followed.upgrade_weak(session.st()) == session.sync_odoo.get_ts_tuple().upgrade(session.st());
                if !is_tuple && let Some(items) = Self::iterable_items(session, &followed) {
                    result.extend(items);
                }
            }
        }
        // several types are those of a union, as those of an index (`pair()[0]`)
        if result.len() > 1 {
            return Self::union_of_evaluations(session, &result, is_open, is_sure);
        }
        result
    }

    /// `items`, given by the types of a union, as one: see `generics::union_of_items`.
    fn union_of_evaluations(session: &SessionInfo, items: &[Evaluation], is_open: bool, is_sure: bool) -> Vec<Evaluation> {
        let items = items.iter().map(|eval| eval.symbol.get_symbol_ptr().clone()).collect();
        generics::union_of_items(session, items, is_open, is_sure).iter().map(Evaluation::eval_from_ptr).collect()
    }

    /// Whether `annotation` says nothing of the type, which is that of the value: `TypeAlias`, `Final` and `ClassVar`
    /// without `[...]`.
    fn is_annotation_without_type(annotation: &Expr) -> bool {
        matches!(Self::annotation_name(annotation), Some("TypeAlias" | "Final" | "ClassVar"))
    }

    fn annotation_name(annotation: &Expr) -> Option<&str> {
        match annotation {
            Expr::Name(name) => Some(name.id.as_str()),
            Expr::Attribute(attribute) => Some(attribute.attr.as_str()),
            _ => None,
        }
    }

    /// The value of the `*name` at `index` of `len` targets unpacking `evaluations` (`head, *rest = items`): a list
    /// of the items it takes, those of the positions it covers in a tuple of known elements, else the items of the
    /// iterable; a list of unknown items when they are not all known.
    fn starred_items(
        session: &mut SessionInfo,
        evaluations: &[Evaluation],
        index: usize,
        len: usize,
        parent: SymbolKey,
        range: TextRange,
    ) -> Vec<Evaluation> {
        let mut items: Vec<Evaluation> = vec![];
        let mut known = !evaluations.is_empty();
        let ellipsis = session.sync_odoo.get_ts_ellipsis();
        let mut types = vec![];
        for evaluation in evaluations {
            let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            types.extend(SymbolTable::follow_ref(&ptr, session, None, false, false, None, None));
        }
        for followed in generics::without_none(types) {
            if !followed.has_weak() || followed.get_weak().instance != Some(true) {
                known = false;
                continue;
            }
            let args = followed
                .upgrade_weak(session.st())
                .and_then(|class| generics::tuple_type_args(session, class, generics::type_args(&followed)));
            match args {
                Some(args) => {
                    let is_ellipsis = |alternatives: &Vec<EvaluationSymbolPtr>| {
                        alternatives.iter().all(|a| a.upgrade_weak(session.st()) == ellipsis.upgrade(session.st()))
                    };
                    // `tuple[X, ...]`: all are X; `tuple[A, B, C]`: those between the targets before and after
                    let taken: Vec<EvaluationSymbolPtr> = if args.len() == 2 && is_ellipsis(&args[1]) {
                        args[0].clone()
                    } else if args.len() + 1 >= len {
                        args[index..args.len() + 1 + index - len].iter().flatten().cloned().collect()
                    } else {
                        known = false;
                        continue;
                    };
                    items.extend(taken.iter().map(Evaluation::eval_from_ptr));
                }
                _ => match Self::iterable_items(session, &followed) {
                    Some(found) if !found.is_empty() => items.extend(found),
                    _ => known = false,
                },
            }
        }
        let args = if known && !items.is_empty() {
            Evaluation::item_types(session, &[items], parent).map(|types| vec![types])
        } else {
            None
        };
        vec![Evaluation::new_list(session.sync_odoo, None, range).with_type_args(args)]
    }

    /// `target` (a name, or a tuple or a list of targets `k, v`) of `scope` gets the items `items`: each of them, or
    /// for a tuple its typed elements (`tuple[str, Item]`, `tuple[Item, ...]`).
    fn assign_items(&mut self, session: &mut SessionInfo, scope: SymbolKey, target: &Expr, items: &[Evaluation]) {
        match target {
            Expr::Name(name) => {
                if let Some(SymbolKey::Variable(variable)) =
                    session.st().get_positioned_symbol(scope, &name.id, &name.range)
                {
                    session.st_mut()[variable].evaluations = items.to_vec();
                }
            }
            Expr::Tuple(ruff_python_ast::ExprTuple { elts, .. }) | Expr::List(ruff_python_ast::ExprList { elts, .. })
                if !elts.iter().any(Expr::is_starred_expr) =>
            {
                let len = elts.len();
                for (index, elt) in elts.iter().enumerate() {
                    let mut elements: Vec<Evaluation> = items
                        .iter()
                        .flat_map(|item| Self::tuple_element(session, item, index, len))
                        .collect();
                    if elements.len() > 1 {
                        let is_open = items.iter().any(|item| generics::is_open_union_alternative(item.symbol.get_symbol_ptr()));
                        let is_sure = items.iter().all(|item| generics::are_sure(std::slice::from_ref(item.symbol.get_symbol_ptr())));
                        elements = Self::union_of_evaluations(session, &elements, is_open, is_sure);
                    }
                    self.assign_items(session, scope, elt, &elements);
                }
            }
            _ => {}
        }
    }

    /// The items of iterating over the value of an expression, when it is one value or that of a union: see
    /// `iterable_items`.
    fn items_of(session: &mut SessionInfo, evaluations: &[Evaluation], scope: SymbolKey) -> Option<Vec<Evaluation>> {
        let mut iterables = vec![];
        for evaluation in evaluations {
            let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            if ptr.is_expired_if_weak(session.st()) {
                return None;
            }
            iterables.extend(SymbolTable::follow_ref(&ptr, session, None, false, false, None, None));
        }
        if evaluations.len() == 1 && let [iterable] = iterables.as_slice() {
            return Self::iterable_items(session, iterable);
        }
        if !iterables.iter().any(generics::is_union_alternative) {
            return None;
        }
        let types = Evaluation::all_known_types(session, evaluations, scope, &Context::default())?;
        Self::items_of_union(session, types)
    }

    /// The items of iterating over a value of one of `types`, those of a union (`f()[0]`, where `f` returns
    /// `tuple[list[A], int] | tuple[list[B], int]`), as a union again. `None` when those of one type are not known.
    fn items_of_union(session: &mut SessionInfo, types: Vec<EvaluationSymbolPtr>) -> Option<Vec<Evaluation>> {
        let is_open = types.iter().any(generics::is_open_union_alternative);
        let is_sure = generics::are_sure(&types);
        // a number is not iterable: the code has made sure that the value is none (`return False, False`)
        let numbers = [
            session.sync_odoo.get_ts_boolean(),
            session.sync_odoo.get_ts_int(),
            session.sync_odoo.get_ts_float(),
        ];
        let mut items = vec![];
        for iterable in generics::without_none(types) {
            if iterable.has_weak() && iterable.get_weak().instance == Some(true) && numbers.contains(&iterable.get_weak().weak) {
                continue;
            }
            let found = Self::iterable_items(session, &iterable).filter(|found| !found.is_empty())?;
            items.extend(found);
        }
        Some(Self::union_of_evaluations(session, &items, is_open, is_sure))
    }

    /// The items of iterating over `iterable` (an evaluated, followed value), as a `for` gives them: through its
    /// `__iter__` (hooks of Odoo's records, `Iterator[X]` with the type arguments of the object). `Some(vec![])`: an
    /// iterator whose items are unknown (`list` without type arguments), `None`: nothing is known.
    pub(crate) fn iterable_items(session: &mut SessionInfo, iterable: &EvaluationSymbolPtr) -> Option<Vec<Evaluation>> {
        let symbol_type = iterable
            .upgrade_weak(session.st())
            .filter(|symbol| matches!(symbol, SymbolKey::Class(_)))?;
        let iterable_args = generics::type_args(iterable).cloned();
        let tuple_args = generics::tuple_type_args(session, symbol_type, iterable_args.as_ref());
        // `for x in pair()` on a mixed `tuple[A, B]`: x is the union of the element types.
        if let Some(args) = tuple_args.as_ref()
            && !args.is_empty()
            && !(args.len() == 2 && generics::is_ellipsis(session, &args[1]))
        {
            let mut alternatives: Vec<EvaluationSymbolPtr> = vec![];
            for position in args.iter() {
                for alternative in position.iter() {
                    if alternative.has_weak()
                        && generics::type_var_of(session, alternative).is_none()
                        && !alternatives.contains(alternative)
                    {
                        alternatives.push(alternative.clone());
                    }
                }
            }
            return Some(generics::merge_alternatives(session, alternatives).iter().map(Evaluation::eval_from_ptr).collect());
        }
        let (iter, next) = Self::iteration_methods(session, symbol_type)?;
        let iter_bindings = generics::owner_class(session, iter.into())
            .filter(|&owner| generics::may_bind(session, symbol_type, owner, iterable_args.is_some()))
            .map(|owner| generics::bindings_for(session, symbol_type, iterable_args.as_ref(), owner))
            .unwrap_or_default();
        // A method of a stub without type arguments says nothing (see `ensure_evaluations_for_use`), but that of a
        // class without type parameters does (`range.__iter__ -> Iterator[int]`).
        let is_plain =
            generics::owner_class(session, iter.into()).is_some_and(|owner| !generics::has_type_params(session, owner));
        if !SyncOdoo::ensure_evaluations_for_use(session, iter, !iter_bindings.is_empty() || is_plain) {
            return None;
        }
        let [eval_iter] = session.st()[iter].evaluations.clone().try_into().ok()?;
        // An iterator (`Iterator[Item]`): the items are what its `__next__` returns.
        if let Some(items) = Self::iteration_items(session, &eval_iter, &iter_bindings, iterable, next) {
            return Some(items);
        }
        // (`reversed` of the stubs, which is its own iterator)
        let is_own_iterator = matches!(eval_iter.symbol.get_symbol_ptr(), EvaluationSymbolPtr::SELF(_))
            && eval_iter.symbol.get_symbol_hook.is_none()
            && !matches!(symbol_type, SymbolKey::Class(class) if session.st()[class]._model.is_some())
            && !SymbolTable::get_member_symbol(session, symbol_type, next, None, true, false, false, false, false).0.is_empty();
        if next == "__anext__" || is_own_iterator || Self::returns_iterator(session, &eval_iter) {
            // An iterator whose items are unknown (`[]`, `list` without type arguments): the iterator is not the item.
            return Some(vec![]);
        }
        let symbol = eval_iter.symbol.get_symbol_as_weak(
            session,
            Some(&Context::from_iter([(
                ContextKey::ParentFor,
                ContextValue::SYMBOL(symbol_type.into()),
            )])),
            &mut vec![],
            None,
        );
        Some(vec![Evaluation::eval_from_symbol(
            session.st(),
            symbol.weak,
            symbol.instance,
        )])
    }

    /// Element `index` of `item` when it is a tuple of `len` typed elements (`tuple[int, Item]`),
    /// or of any length with one type (`tuple[Item, ...]`).
    fn tuple_element(session: &mut SessionInfo, item: &Evaluation, index: usize, len: usize) -> Vec<Evaluation> {
        let ptr = item.symbol.get_symbol_ptr();
        let Some(class) = ptr.upgrade_weak(session.st()) else {
            return vec![];
        };
        let Some(args) = generics::tuple_type_args(session, class, generics::type_args(ptr)) else {
            return vec![];
        };
        let ellipsis = session.sync_odoo.get_ts_ellipsis();
        let is_ellipsis = |alternatives: &Vec<EvaluationSymbolPtr>| {
            alternatives
                .iter()
                .all(|a| a.upgrade_weak(session.st()) == ellipsis.upgrade(session.st()))
        };
        // `tuple[X, ...]` first: it is of any length, also of two
        let element = if args.len() == 2 && is_ellipsis(&args[1]) {
            &args[0]
        } else if args.len() == len {
            &args[index]
        } else {
            return vec![];
        };
        element
            .iter()
            .filter(|ptr| ptr.has_weak() && generics::type_var_of(session, ptr).is_none())
            .map(Evaluation::eval_from_ptr)
            .collect()
    }

    /// The types of the bound or constraints of a type variable, as instances. A forward reference
    /// (`bound="Model"`) is read as the expression it holds, anywhere in the file.
    fn eval_type_var_bound(
        session: &mut SessionInfo,
        exprs: &[Expr],
        scope: SymbolKey,
        file: SourceFileKey,
        step: BuildSteps,
        lazy: bool,
        skip_start: bool,
    ) -> Vec<EvaluationSymbolPtr> {
        let mut bound = vec![];
        for expr in exprs {
            let mut deps = vec![vec![], vec![]];
            let (evals, _) = if lazy {
                Evaluation::eval_lazy_annotation_in_scope(session, expr, scope, &TextSize::new(u32::MAX), &mut deps, skip_start)
            } else {
                Evaluation::eval_from_ast(session, expr, scope, &TextSize::new(u32::MAX), true, &mut deps)
            };
            session.st_mut().insert_dependencies(file, &deps, step);
            for eval in evals {
                let ptr = eval.symbol.get_symbol_ptr().clone();
                if ptr.has_weak() && generics::type_var_of(session, &ptr).is_none() && !bound.contains(&ptr) {
                    bound.push(ptr);
                }
            }
        }
        bound
    }

    /// The bounds of the PEP 695 type parameters `[T: B]`, `[T: (A, B)]` of `scope`.
    fn eval_pep695_bounds(
        &mut self,
        session: &mut SessionInfo,
        scope: SymbolKey,
        type_params: Option<&ruff_python_ast::TypeParams>,
        skip_start: bool,
    ) {
        let Some(type_params) = type_params else { return };
        for type_param in type_params.type_params.iter() {
            let ruff_python_ast::TypeParam::TypeVar(t) = type_param else {
                continue;
            };
            let Some(SymbolKey::Variable(variable)) =
                session.st().get_positioned_symbol(scope, t.name.as_str(), &t.range)
            else {
                continue;
            };
            let exprs: Vec<Expr> = match t.bound.as_deref() {
                Some(Expr::Tuple(tuple)) => tuple.elts.clone(),
                Some(bound) => vec![bound.clone()],
                None => vec![],
            };
            let bound = Self::eval_type_var_bound(session, &exprs, scope, self.file, self.current_step, true, skip_start);
            session.st_mut()[variable].type_var_bound = bound;
        }
    }

    /// The PEP 695 type parameters of a class or function, and the position after them.
    fn pep695_type_params(
        session: &SessionInfo,
        scope: SymbolKey,
        type_params: Option<&ruff_python_ast::TypeParams>,
    ) -> Option<(Vec<Wk<SymbolKey>>, TextSize)> {
        let type_params = type_params?;
        let params = type_params
            .type_params
            .iter()
            .filter_map(|type_param| {
                let (name, range) = match type_param {
                    ruff_python_ast::TypeParam::TypeVar(t) => (&t.name, t.range),
                    ruff_python_ast::TypeParam::ParamSpec(p) => (&p.name, p.range),
                    ruff_python_ast::TypeParam::TypeVarTuple(t) => (&t.name, t.range),
                };
                session
                    .st()
                    .get_positioned_symbol(scope, name.as_str(), &range)
                    .map(Wk::from)
            })
            .collect();
        Some((params, type_params.range.end()))
    }

    /// Whether `__iter__` returns another object than itself, an iterator with a `__next__`.
    fn returns_iterator(session: &mut SessionInfo, eval_iter: &Evaluation) -> bool {
        if eval_iter.symbol.get_symbol_hook.is_some()
            || !matches!(eval_iter.symbol.get_symbol_ptr(), EvaluationSymbolPtr::WEAK(_))
        {
            return false;
        }
        let Some(class) = eval_iter
            .symbol
            .get_symbol_ptr()
            .upgrade_weak(session.st())
            .filter(|c| matches!(c, SymbolKey::Class(_)))
        else {
            return false;
        };
        !SymbolTable::get_member_symbol(session, class, "__next__", None, true, false, false, false, false)
            .0
            .is_empty()
    }

    /// Whether an annotation is `ClassVar[...]` (a class attribute of a `NamedTuple`, not a field).
    fn is_class_var_annotation(annotation: &Expr) -> bool {
        match annotation {
            Expr::Subscript(subscript) => Self::is_class_var_annotation(&subscript.value),
            Expr::Name(name) => name.id == "ClassVar",
            Expr::Attribute(attribute) => attribute.attr.as_str() == "ClassVar",
            _ => false,
        }
    }

    /// Whether an ancestor of `class` is in a file that is still being evaluated and has no base yet: a type needed
    /// inside a function of `odoo/orm/models.py` led here, and `Model` is not known to inherit `BaseModel`.
    fn has_ancestor_in_progress(&self, session: &SessionInfo, class: ClassKey) -> bool {
        if session.st().is_external(SymbolKey::Class(class)) {
            return false;
        }
        let mut seen: HashSet<ClassKey> = HashSet::default();
        let mut todo = vec![class];
        while let Some(current) = todo.pop() {
            if !seen.insert(current) {
                continue;
            }
            let bases = &session.st()[current].bases;
            if bases.is_empty()
                && session.st().get_file(SymbolKey::Class(current)).is_some_and(|file| {
                    file != self.file && session.st().build_status(file.into(), BuildSteps::ARCH_EVAL) == BuildStatus::IN_PROGRESS
                })
            {
                return true;
            }
            todo.extend(bases.iter().filter_map(|base| base.upgrade(session.st())));
        }
        false
    }

    fn load_base_classes(&mut self, session: &mut SessionInfo, loc_sym: ClassKey, class_stmt: &StmtClassDef) {
        session.st_mut()[loc_sym].bases.clear();
        session.st_mut()[loc_sym].uncertain_bases = false;
        session.st_mut()[loc_sym].unknown_bases = false;
        session.st_mut()[loc_sym].unsure_base_at = None;
        session.st_mut()[loc_sym].other_bases.clear();
        session.st_mut()[loc_sym].is_protocol = false;
        session.st_mut()[loc_sym].is_typed_dict = false;
        session.st_mut()[loc_sym].is_named_tuple = false;
        session.st_mut()[loc_sym].metaclass = None;
        session.st_mut()[loc_sym].generics = None;
        // `class C[T](Base[T])`: the bases see the type parameters, declared in the class.
        let pep695 = Self::pep695_type_params(session, loc_sym.into(), class_stmt.type_params.as_deref());
        self.eval_pep695_bounds(session, loc_sym.into(), class_stmt.type_params.as_deref(), true);
        if pep695.is_some() {
            self.sym_stack.push(loc_sym.into());
        }
        let base_position = pep695
            .as_ref()
            .map(|(_, end)| *end)
            .unwrap_or(class_stmt.range().start());
        let mut declared_params: Option<Vec<Wk<SymbolKey>>> = pep695.as_ref().map(|(params, _)| params.clone());
        let mut base_args: Vec<(Wk<SymbolKey>, generics::TypeArgs)> = vec![];
        let mut is_named_tuple = false;
        for base in class_stmt.bases() {
            if self.names_protocol(session, base, base_position) {
                session.st_mut()[loc_sym].is_protocol = true;
            }
            // `Generic[T]`, `Protocol[T]`: type parameters, not a base to look members up in.
            if let Some(params) = self.declared_type_params(session, base, base_position) {
                declared_params.get_or_insert_with(Vec::new).extend(params);
                continue;
            }
            let mut deps = vec![vec![], vec![]];
            let scope = *self.sym_stack.last().unwrap();
            let eval_base = Evaluation::eval_from_ast(session, base, scope, &base_position, false, &mut deps);
            session.st_mut().insert_dependencies(self.file, &deps, BuildSteps::ARCH_EVAL);
            self.diagnostics.extend(eval_base.1);
            let eval_base = eval_base.0;
            // `class Movie(TypedDict)`: a dict with typed keys, not a class whose base is the `_SpecialForm` object.
            if let Some(module) = eval_base.first().and_then(|eval| {
                generics::imported_symbol_module(
                    session,
                    eval.symbol.get_symbol_ptr(),
                    "TypedDict",
                    &["typing", "typing_extensions"],
                )
            }) && eval_base.iter().all(|eval| {
                generics::imported_symbol_module(
                    session,
                    eval.symbol.get_symbol_ptr(),
                    "TypedDict",
                    &["typing", "typing_extensions"],
                )
                .is_some()
            })
            {
                let typed_dict = session
                    .sync_odoo
                    .get_symbol("", (&[module], &["_TypedDict"]), u32::MAX)
                    .into_iter()
                    .find_map(|symbol| match symbol {
                        SymbolKey::Class(class) => Some(class),
                        _ => None,
                    });
                if let Some(class) = typed_dict {
                    if let Some(file) = session.st().get_file(class.into()) {
                        if session.st().build_status(file.into(), BuildSteps::ARCH_EVAL) != BuildStatus::DONE {
                            BuildScheduler::build_now(session, file, BuildSteps::ARCH_EVAL);
                        }
                        if self.file != file {
                            session.st_mut().add_dependency(self.file, file, self.current_step, BuildSteps::ARCH_EVAL);
                        }
                    }
                    session.st_mut()[loc_sym].bases.push(class.into());
                    session.st_mut()[loc_sym].is_typed_dict = true;
                } else {
                    session.st_mut()[loc_sym].unknown_bases = true;
                    session.st_mut()[loc_sym].next_base_is_unsure();
                }
                continue;
            }
            if eval_base.iter().any(|eval| {
                generics::imported_symbol_module(
                    session,
                    eval.symbol.get_symbol_ptr(),
                    "NamedTuple",
                    &["typing", "typing_extensions"],
                )
                .is_some()
            }) {
                is_named_tuple = true;
                session.st_mut()[loc_sym].is_named_tuple = true;
            }
            if eval_base.is_empty() {
                // A base made by a call whose result is unknown (`type.__new__(...)`, `TypedDict(...)`): the class
                // has unknown bases, not a misspelled one.
                if matches!(base, Expr::Call(_)) {
                    session.st_mut()[loc_sym].unknown_bases = true;
                    session.st_mut()[loc_sym].next_base_is_unsure();
                    continue;
                }
                //TODO build tree for not_found_path
                self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS01001, &[&AstUtils::flatten_expr(base)], base.range()));
                session.st_mut()[loc_sym].unknown_bases = true;
                session.st_mut()[loc_sym].next_base_is_unsure();
                continue;
            }
            // Several definitions of the base (`try: from a import X` / `except ImportError: from b import X`,
            // `if`/`else`): one runs. The same class under several names is one base; of different classes, the
            // first definition is taken (the `try` or `if` branch). What is not a class matters only without any.
            let mut chosen: Option<(SymbolKey, Option<generics::TypeArgs>)> = None;
            let mut not_class: Option<SymbolKey> = None;
            for eval in eval_base.iter() {
                let eval_symbol = eval.symbol.get_symbol(session, None, &mut vec![], None);
                let eval_type_args = generics::type_args(&eval_symbol).cloned();
                for weak in SymbolTable::follow_ref(&eval_symbol, session, None, false, true, None, None) {
                    let Some(symbol) = weak.upgrade_weak(session.st()) else {
                        continue;
                    };
                    if matches!(symbol, SymbolKey::Class(_) | SymbolKey::Compiled(_)) {
                        match &chosen {
                            None => chosen = Some((symbol, eval_type_args.clone())),
                            Some((first, _)) if *first != symbol => {
                                session.st_mut()[loc_sym].uncertain_bases = true;
                                session.st_mut()[loc_sym].next_base_is_unsure();
                                session.st_mut()[loc_sym].other_bases.push(symbol.into());
                            }
                            Some(_) => {}
                        }
                    } else {
                        not_class.get_or_insert(symbol);
                    }
                }
            }
            let (symbol, eval_type_args) = match (chosen, not_class) {
                (Some(chosen), not_class) => {
                    if not_class.is_some() {
                        session.st_mut()[loc_sym].next_base_is_unsure();
                    }
                    chosen
                }
                (None, Some(symbol)) => (symbol, None),
                (None, None) => {
                    session.st_mut()[loc_sym].unknown_bases = true;
                    session.st_mut()[loc_sym].next_base_is_unsure();
                    continue;
                }
            };
            if !matches!(symbol, SymbolKey::Class(_)) {
                session.st_mut()[loc_sym].unknown_bases = true;
                session.st_mut()[loc_sym].next_base_is_unsure();
                // `models.Model` read while `odoo/models/__init__.py` is still being evaluated (a type needed inside
                // a function led here): the base is known once that is done
                self.bases_in_progress |= session.st().get_file(symbol).is_some_and(|file| {
                    file != self.file && session.st().build_status(file.into(), BuildSteps::ARCH_EVAL) == BuildStatus::IN_PROGRESS
                });
            }
            if matches!(symbol, SymbolKey::Compiled(_)) {
                continue; //Compiled classes do not have their bases loaded
            }
            if let SymbolKey::Class(c) = symbol {
                //Even if this is a valid class, we have to be sure that its own bases should have been loaded already
                let sym_file = session.st().get_file(symbol);
                if let Some(file) = sym_file {
                    if session.st().build_status(file.into(), BuildSteps::ARCH_EVAL) != BuildStatus::DONE {
                        BuildScheduler::build_now(session, file, BuildSteps::ARCH_EVAL);
                    }
                    if self.file != file {
                        session.st_mut().add_dependency(self.file, file, self.current_step, BuildSteps::ARCH_EVAL);
                    }
                }
                session.st_mut()[loc_sym].bases.push(c.into());
                if let Some(args) = eval_type_args {
                    base_args.push((symbol.into(), args));
                }
            } else if !matches!(symbol, SymbolKey::Variable(_)) || session.st()[symbol.unwrap_variable_key()].is_value() { // if it's a variable and not a value, it means we can't evaluate it, let's skip diagnostic
                self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS01002, &[&AstUtils::flatten_expr(base)], base.range()));
            }
        }
        if pep695.is_some() {
            self.sym_stack.pop();
        }
        // `class WithMeta(metaclass=Meta)`: a custom metaclass can decide how the class is called.
        if let Some(arguments) = &class_stmt.arguments
            && let Some(keyword) = arguments
                .keywords
                .iter()
                .find(|keyword| keyword.arg.as_ref().is_some_and(|arg| arg.id == "metaclass"))
        {
            let mut deps = vec![vec![], vec![]];
            if !self.file_mode {
                deps.push(vec![]);
            }
            let scope = *self.sym_stack.last().unwrap();
            let (evaluations, _) = Evaluation::eval_from_ast(
                session,
                &keyword.value,
                scope,
                &base_position,
                false,
                &mut deps,
            );
            session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
            let mut metaclass: Option<Wk<SymbolKey>> = None;
            'metaclass: for evaluation in evaluations.iter() {
                let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
                for followed in SymbolTable::follow_ref(&ptr, session, None, true, false, None, None) {
                    if let Some(SymbolKey::Class(meta)) = followed.upgrade_weak(session.st()) {
                        let symbol = SymbolKey::Class(meta);
                        if !session.sync_odoo.match_tree_from_any_entry(symbol, (&["builtins"], &["type"])) {
                            metaclass = Some(Wk::from(symbol));
                            break 'metaclass;
                        }
                    }
                }
            }
            session.st_mut()[loc_sym].metaclass = metaclass;
        }
        // `class Pair(NamedTuple): a: int; b: Probe` is a `tuple[int, Probe]` with the field names: its annotated
        // fields become the type arguments of `tuple`.
        if is_named_tuple {
            let mut field_args: generics::TypeArgs = vec![];
            for stmt in class_stmt.body.iter() {
                let Stmt::AnnAssign(annotation) = stmt else { continue };
                let Expr::Name(_) = annotation.target.as_ref() else { continue };
                if Self::is_class_var_annotation(&annotation.annotation) {
                    continue;
                }
                let mut deps = vec![vec![], vec![]];
                if !self.file_mode {
                    deps.push(vec![]);
                }
                let (evaluations, _) = Evaluation::eval_annotation(
                    session,
                    &annotation.annotation,
                    SymbolKey::Class(loc_sym),
                    &annotation.range.start(),
                    &mut deps,
                );
                session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                let types = evaluations.iter().map(|eval| eval.symbol.get_symbol_ptr().clone()).collect();
                field_args.push(generics::annotated_union(session, types));
            }
            if !field_args.is_empty() {
                let tuple = session.sync_odoo.get_ts_tuple();
                base_args.push((tuple, field_args));
            }
        }
        // PEP 484: without `Generic[...]`, the type variables of the bases' arguments, in order.
        let params = declared_params.unwrap_or_else(|| {
            let mut params = vec![];
            for (_, args) in base_args.iter() {
                Self::collect_type_vars(session, args, &mut params);
            }
            params
        });
        if !params.is_empty() || !base_args.is_empty() {
            session.st_mut()[loc_sym].generics = Some(Box::new(generics::ClassGenerics { params, base_args }));
        }
    }

    /// Whether `model` inherits from the model `inherited` (a mixin).
    fn is_inherited_model(&self, session: &SessionInfo, model: ModelKey, inherited: &str) -> bool {
        session
            .model_mgr()
            .get_model_key(inherited)
            .is_some_and(|inherited| session.model_mgr()[model].inherits_from(session, inherited))
    }

    /// Whether `expr` is a record of the model `model_name`.
    fn is_record_of(&self, session: &mut SessionInfo, expr: &Expr, max_infer: &TextSize, model_name: &str) -> bool {
        let (evaluations, _) = Evaluation::eval_from_ast(
            session,
            expr,
            *self.sym_stack.last().unwrap(),
            max_infer,
            false,
            &mut vec![],
        );
        evaluations.into_iter().any(|evaluation| {
            let ptr = evaluation
                .symbol
                .get_symbol_weak_transformed(session, None, &mut vec![], None);
            SymbolTable::follow_ref(&ptr, session, None, false, false, None, None)
                .into_iter()
                .any(|ptr| {
                    matches!(ptr.upgrade_weak(session.st()), Some(SymbolKey::Class(class))
                    if session.st()[class]._model.as_ref().is_some_and(|model| model.name == model_name))
                })
        })
    }

    fn visit_sub_stmts(&mut self, session: &mut SessionInfo, stmts: &[Stmt]){
        stmts.iter().for_each(|stmt| self.visit_stmt(session, stmt));
    }

    fn visit_class_def(&mut self, session: &mut SessionInfo, class_stmt: &StmtClassDef) {
        let Some(class_key) = session.st().get_positioned_symbol(*self.sym_stack.last().unwrap(), &class_stmt.name, &class_stmt.range) else {
            return;
        };
        let c = class_key.unwrap_class_key();
        python_utils::expressions_of_class(class_stmt).for_each(|expression| self.visit_expr(session, expression));
        self.load_base_classes(session, c, class_stmt);
        self.bases_in_progress |= self.has_ancestor_in_progress(session, c);
        let old_noqa = session.current_noqa.clone();
        session.current_noqa = session.st().get_noqas(class_key);
        self.sym_stack.push(class_key);
        self.visit_sub_stmts(session, &class_stmt.body);
        self.sym_stack.pop();
        crate::core::decorators::apply_class_decorators(
            session, class_stmt, c, self.file, self.current_step, self.file_mode);
        if !session.st().is_external(class_key) {
            let mut constructor = session.st_mut()[c].constructor.take().map(|constructor| *constructor).unwrap_or_default();
            if session.st()[c].is_named_tuple {
                constructor.kind = ConstructorKind::NamedTuple;
            }
            constructors::read_body(&mut constructor, class_stmt);
            // a metaclass that could not be told
            constructor.unsure |= session.st()[c].metaclass.is_none()
                && class_stmt.arguments.as_ref().is_some_and(|arguments| {
                    arguments.keywords.iter().any(|keyword| keyword.arg.as_ref().is_none_or(|arg| arg.id == "metaclass"))
                });
            if constructor.unsure || constructor.kind != ConstructorKind::Plain {
                session.st_mut()[c].constructor = Some(Box::new(constructor));
            }
        }
        if !session.st().is_external(self.sym_stack[0]) && session.ep_mgr()[session.st().get_entry(self.sym_stack[0])].typ() == EntryPointType::MAIN {
            if session.st().get_in_parents(class_key, &[SymType::FUNCTION], true).is_some() {
                // only a model is not supported in a function, any other class is
                let is_model = crate::core::python_arch_eval_hooks::get_base_model_symbol(session.sync_odoo)
                    .is_some_and(|base_model| {
                        matches!(base_model, SymbolKey::Class(base_model)
                            if c == base_model || ClassSymbol::inherits(session, c, base_model, &mut None))
                    });
                if is_model {
                    self.diagnostics.extend(create_diag(
                        session,
                        DiagnosticCode::OLS03024,
                        &[],
                        class_stmt.name.range,
                    ));
                }
            } else {
                let odoo_builder_diags = PythonOdooBuilder::new(c).load(session);
                self.diagnostics.extend(odoo_builder_diags);
            }
        }
        // once the model is registered: the overrides of its other classes are known
        if !session.st().is_external(self.sym_stack[0]) {
            crate::core::inherited_parameters::inherit_parameter_types(session, c, class_stmt, self.file, self.current_step);
        }
        session.current_noqa = old_noqa;
    }

    /// `other: Self` of a parameter is an object of the class around, as for `*others: Self` and a return annotation.
    /// Outside a class `Self` stays as evaluated.
    fn self_as_class(session: &mut SessionInfo, scope: SymbolKey, evals: Vec<Evaluation>) -> Vec<Evaluation> {
        let Some(class) = session.st().get_in_parents(scope, &[SymType::CLASS], true) else {
            return evals;
        };
        evals.into_iter().map(|eval| {
            if Evaluation::names_typing_self(session, &eval) { Evaluation::new_self(class, Some(true)) } else { eval }
        }).collect()
    }

    fn visit_func_def(&mut self, session: &mut SessionInfo, func_stmt: &StmtFunctionDef) {
        let scope = *self.sym_stack.last().unwrap();
        let function_sym = session.st().get_positioned_symbol(scope, &func_stmt.name, &func_stmt.range);
        let Some(function_sym_key) = function_sym else {
            return; // can be not found if AST is incomplete
        };
        let f = function_sym_key.unwrap_function_key();
        python_utils::expressions_of_def(func_stmt).for_each(|expression| self.visit_expr(session, expression));
        // `def f[T](x: T) -> T`: the annotations see the type parameters, declared in the function.
        self.eval_pep695_bounds(session, f.into(), func_stmt.type_params.as_deref(), true);
        let (annotation_scope, annotation_position) =
            match Self::pep695_type_params(session, f.into(), func_stmt.type_params.as_deref()) {
                Some((_, end)) => (SymbolKey::from(f), end),
                None => (scope, func_stmt.range.start()),
            };
        let func = &session.st()[f];
        let is_static = func.is_static;
        if func.can_be_in_class() || !matches!(scope, SymbolKey::Class(_)) {
            let mut is_first = true;
            for arg in func_stmt.parameters.posonlyargs.iter().chain(&func_stmt.parameters.args) {
                if is_first && !is_static && matches!(scope, SymbolKey::Class(_)) {
                    let is_class_method = session.st()[f].is_class_method;
                    let arg_name = arg.parameter.name.id.as_str();
                    let arg_sym = session.st()[f].symbols().get(arg_name).unwrap().get(&0).unwrap()[0]; //get first declaration
                    let v = arg_sym.unwrap_variable_key();
                    let evaluation = Evaluation::new_self(scope, Some(!is_class_method));
                    session.st_mut()[v].evaluations = vec![evaluation];
                    is_first = false;
                    continue;
                }
                is_first = false;
                if let Some(annotation) = &arg.parameter.annotation {
                    let mut deps = vec![vec![], vec![]];
                    if !self.file_mode {
                        deps.push(vec![]);
                    }
                    let (eval, diags) = Evaluation::eval_annotation_of_function(session,
                                                annotation,
                                                f,
                                                annotation_scope,
                                                &annotation_position,
                                                &mut deps);
                    session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                    let arg_name = arg.parameter.name.id.as_str();
                    let arg_sym = session.st()[f].symbols().get(arg_name).unwrap().get(&0).unwrap()[0];
                    let v = arg_sym.unwrap_variable_key();
                    session.st_mut()[v].evaluations = Self::self_as_class(session, scope, eval);
                    self.diagnostics.extend(diags);
                } else if let Some(default) = &arg.default {
                    let mut deps = vec![vec![], vec![]];
                    if !self.file_mode {
                        deps.push(vec![]);
                    }
                    let (eval, diags) = Evaluation::eval_from_ast(session,
                                                default,
                                                scope,
                                                &func_stmt.range.start(),
                                                false,
                                                &mut deps);
                    session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                    let arg_name = arg.parameter.name.id.as_str();
                    let arg_sym = session.st()[f].symbols().get(arg_name).unwrap().get(&0).unwrap()[0];
                    let v = arg_sym.unwrap_variable_key();
                    session.st_mut()[v].evaluations = Self::of_default(eval);
                    session.st_mut()[v].is_default_only = true;
                    self.diagnostics.extend(diags);
                }
            }
            // the keyword-only parameters, none of which is `self`
            for arg in func_stmt.parameters.kwonlyargs.iter() {
                let (typed_by, typed_in, position, annotated) = match (&arg.parameter.annotation, &arg.default) {
                    (Some(annotation), _) => (annotation, annotation_scope, annotation_position, true),
                    (None, Some(default)) => (default, scope, func_stmt.range.start(), false),
                    (None, None) => continue,
                };
                let mut deps = self.new_deps();
                let (eval, diags) = if annotated {
                    Evaluation::eval_annotation_of_function(session, typed_by, f, typed_in, &position, &mut deps)
                } else {
                    Evaluation::eval_from_ast(session, typed_by, typed_in, &position, false, &mut deps)
                };
                session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                let arg_name = arg.parameter.name.id.as_str();
                let arg_sym = session.st()[f].symbols().get(arg_name).unwrap().get(&0).unwrap()[0];
                let v = arg_sym.unwrap_variable_key();
                session.st_mut()[v].evaluations =
                    if annotated { Self::self_as_class(session, scope, eval) } else { Self::of_default(eval) };
                session.st_mut()[v].is_default_only = !annotated;
                self.diagnostics.extend(diags);
            }
        } else if !is_static {
            self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS01004, &[], func_stmt.name.range()));
        }
        let star_parameters = [
            (func_stmt.parameters.vararg.as_deref(), false),
            (func_stmt.parameters.kwarg.as_deref(), true),
        ];
        for (parameter, keywords) in star_parameters {
            let Some(parameter) = parameter else { continue };
            let Some(annotation) = parameter.annotation.as_deref() else { continue };
            let mut deps = self.new_deps();
            let (eval, diags) = Evaluation::of_star_parameter_for_function(
                session, annotation, f, annotation_scope, &annotation_position, keywords, &mut deps);
            session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
            let arg_sym = session.st()[f].symbols().get(parameter.name.id.as_str()).unwrap().get(&0).unwrap()[0];
            let v = arg_sym.unwrap_variable_key();
            session.st_mut()[v].evaluations = eval;
            self.diagnostics.extend(diags);
        }
        if (!self.file_mode || session.st().get_in_parents(function_sym_key, &[SymType::CLASS], true).is_none())
        && session.st().build_status(BuildableSymbolKey::Function(f), BuildSteps::ARCH_EVAL) ==  BuildStatus::PENDING 
        {
            session.st_mut().set_build_status(BuildableSymbolKey::Function(f), BuildSteps::ARCH_EVAL, BuildStatus::IN_PROGRESS);
            let old_noqa = session.current_noqa.clone();
            session.current_noqa = session.st().get_noqas(function_sym_key);
            self.sym_stack.push(function_sym_key);
            self.visit_sub_stmts(session, &func_stmt.body);
            self.sym_stack.pop();
            session.current_noqa = old_noqa;
            PythonArchEval::handle_function_returns(session, func_stmt, f, &func_stmt.range.end(), &mut self.diagnostics);
            if func_stmt.returns.is_none() {
                self.handle_generator(session, func_stmt, f);
            }
            PythonArchEval::handle_func_evaluations(&mut session.sync_odoo.symbol_table, &func_stmt.body, f);
            self.handle_async_function(session, func_stmt, f);
            session.st_mut().set_build_status(BuildableSymbolKey::Function(f), BuildSteps::ARCH_EVAL, BuildStatus::DONE);
            decorators::apply_decorators(session, func_stmt, f, self.file, self.current_step, self.file_mode);
        }
    }

    fn _visit_if(&mut self, session: &mut SessionInfo, if_stmt: &StmtIf) {
        // as in the builder, a branch the interpreter rules out is not evaluated
        let reachable = crate::core::static_condition::reachable_bodies(
            if_stmt,
            crate::core::static_condition::StaticTarget::of(session.sync_odoo),
        );
        self.visit_expr(session, &if_stmt.test);
        if let Some(first_stmt) = if_stmt.body.first() {
            self.resolve_narrowing_at(session, &if_stmt.test, first_stmt.range().start(), false);
        }
        if reachable[0] {
            self.visit_sub_stmts(session, &if_stmt.body);
        }
        let mut last_test: &Expr = if_stmt.test.as_ref();
        let mut else_clause_exists = false;
        for (clause_index, elif_clause) in if_stmt.elif_else_clauses.iter().enumerate() {
            if let Some(test_clause) = elif_clause.test.as_ref() {
                self.resolve_narrowing_at(session, last_test, test_clause.range().start(), true);
                self.visit_expr(session, test_clause);
                if let Some(first_stmt) = elif_clause.body.first() {
                    self.resolve_narrowing_at(session, test_clause, first_stmt.range().start(), false);
                }
                last_test = test_clause;
            } else {
                else_clause_exists = true;
                if let Some(first_stmt) = elif_clause.body.first() {
                    self.resolve_narrowing_at(session, last_test, first_stmt.range().start(), true);
                }
            }
            if reachable[clause_index + 1] {
                self.visit_sub_stmts(session, &elif_clause.body);
            }
        }
        if !else_clause_exists {
            self.resolve_narrowing_at(session, last_test, narrowing_anchor_after(if_stmt.range().end()), true);
        }
    }

    /// The types an `IsinstanceCheck` checks: the expressions of `isinstance(x, T)`, `type(x) is T`, a class pattern,
    /// or the return annotation of a `TypeGuard`/`TypeIs` function call.
    fn checked_types_for(
        &mut self,
        session: &mut SessionInfo,
        check: &IsinstanceCheck,
        scope: SymbolKey,
        body_start: TextSize,
    ) -> Vec<CheckedType> {
        if let Some(guard_func) = check.guard_func {
            let Some(function) =
                crate::core::type_narrowing::callable_function(session, scope, guard_func, body_start.to_u32())
            else {
                return vec![];
            };
            let Some(annotation) = crate::core::type_narrowing::function_return_annotation(session, function) else {
                return vec![];
            };
            let Some((_, payload)) = crate::core::type_narrowing::guard_annotation_payload(&annotation) else {
                return vec![];
            };
            let annotation_scope = session.st().parent(SymbolKey::Function(function)).unwrap_or(scope);
            let annotation_position = session.st()[function].range.start();
            let (types, _) = self.checked_type(session, &payload, annotation_scope, annotation_position);
            return vec![types];
        }
        let mut checked = vec![];
        for type_expr in &check.type_exprs {
            let (types, diags) = self.checked_type(session, type_expr, scope, body_start);
            self.diagnostics.extend(diags);
            checked.push(types);
        }
        checked
    }

    /// Whether `function` declares `name` with `global`. The body is read once for all its assignments.
    fn declares_global(&mut self, session: &SessionInfo, function: FunctionKey, name: &str) -> bool {
        if self.globals.as_ref().is_none_or(|(known, _)| *known != function) {
            self.globals = Some((function, crate::core::type_narrowing::function_globals(session, function)));
        }
        self.globals.as_ref().is_some_and(|(_, names)| names.contains(name))
    }

    /// The classes of the objects `evaluations` give, and whether that is all they may be (`None` aside).
    fn instance_classes(session: &mut SessionInfo, evaluations: &[Evaluation]) -> (Vec<ClassKey>, bool) {
        let mut classes = vec![];
        let mut complete = !evaluations.is_empty();
        for evaluation in evaluations {
            let symbol = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            for followed in SymbolTable::follow_ref(&symbol, session, None, false, false, None, None) {
                if matches!(followed, EvaluationSymbolPtr::NONE) {
                    continue;
                }
                if followed.has_weak()
                    && followed.get_weak().instance == Some(true)
                    && let Some(SymbolKey::Class(class)) = followed.upgrade_weak(session.st())
                {
                    complete &= !generics::is_any(session, &followed) && !generics::is_open_union_alternative(&followed);
                    if !classes.contains(&class) {
                        classes.push(class);
                    }
                } else {
                    complete = false;
                }
            }
        }
        (classes, complete)
    }

    /// What an object of one of the classes `known` is once checked to be of one of `checked`: a known class that is a
    /// subclass of a checked one is kept (typing spec, pyright). `complete`: the object is of no other class than
    /// `known`; when each of them passes the check, the other checked classes say nothing.
    fn checked_classes(session: &mut SessionInfo, known: &[ClassKey], complete: bool, checked: &[ClassKey]) -> Vec<ClassKey> {
        let mut kept: Vec<Vec<ClassKey>> = vec![];
        for &check in checked {
            let mut passing = vec![];
            for &class in known {
                if class == check || ClassSymbol::inherits(session, class, check, &mut None) {
                    passing.push(class);
                }
            }
            kept.push(passing);
        }
        let only_known =
            complete && !known.is_empty() && known.iter().all(|class| kept.iter().any(|passing| passing.contains(class)));
        let mut result = vec![];
        for (&check, passing) in checked.iter().zip(kept) {
            let narrowed = if passing.is_empty() && !only_known { vec![check] } else { passing };
            for class in narrowed {
                if !result.contains(&class) {
                    result.push(class);
                }
            }
        }
        result
    }

    /// Fills in the narrowed type for the symbol `declare_narrowing_for_check` declared.
    fn resolve_narrowing_for_check(&mut self, session: &mut SessionInfo, check: &IsinstanceCheck, body_start: TextSize) {
        let scope = *self.sym_stack.last().unwrap();
        let range = narrowing_range(body_start);
        let Some(variable_key) =
            session
                .st()
                .get_narrowed_variable(scope, &check.target_name, &range, check.target_range)
        else {
            return;
        };
        let parent = session.st()[variable_key].parent();
        if check.is_attribute() {
            self.resolve_attribute_narrowing(session, check, variable_key, body_start);
            return;
        }
        if check.none && check.type_exprs.is_empty() && !check.exclude {
            // `x is None` holds: whatever `x` was declared as, it is `None` here
            session.st_mut()[variable_key].evaluations = vec![Evaluation::new_none()];
            return;
        }
        if check.exclude && check.type_exprs.is_empty() && check.guard.is_none() {
            // `x is not None`, a true `x`: no class is checked
            self.resolve_exclusion(session, check, variable_key, parent, body_start);
            return;
        }
        // the classes the name had before the check (a recordset of `res.partner`, a `Sub`)
        let mut shadowed_classes: Vec<ClassKey> = vec![];
        let mut shadowed_complete = true;
        let narrowed_from = session.st()[variable_key].narrowed_from.clone();
        for shadowed in Self::effective_shadowed(session, &narrowed_from) {
            let SymbolKey::Variable(shadowed) = shadowed else {
                shadowed_complete = false;
                continue;
            };
            let evaluations = session.st()[shadowed].evaluations.clone();
            let (classes, complete) = Self::instance_classes(session, &evaluations);
            shadowed_complete &= complete;
            for class in classes {
                if !shadowed_classes.contains(&class) {
                    shadowed_classes.push(class);
                }
            }
        }
        let mut deps = vec![vec![], vec![]];
        for &class in shadowed_classes.iter() {
            ClassSymbol::ensure_bases(session, class, self.file, &mut deps);
        }
        session
            .st_mut()
            .insert_dependencies(self.file, &deps, self.current_step);
        if check.exclude {
            self.resolve_exclusion(session, check, variable_key, parent, body_start);
            return;
        }
        let checked = self.checked_types_for(session, check, parent.into(), body_start);
        let evaluations = if checked.iter().all(|types| types.classes.is_empty() && !types.other) {
            // Unresolved checked type (unimported, TYPE_CHECKING-only, a typo): point at the
            // shadowed declarations, so the narrowing is a no-op instead of erasing the type.
            Self::effective_shadowed(session, &narrowed_from)
                .into_iter()
                .map(|shadowed| Evaluation::eval_from_symbol(session.st(), shadowed, None))
                .collect()
        } else if checked
            .iter()
            .all(|types| !types.classes.is_empty() && !types.other && !types.unresolved)
        {
            let classes: Vec<ClassKey> = checked.iter().flat_map(|types| types.classes.iter().copied()).collect();
            let mut evaluations: Vec<Evaluation> =
                Self::checked_classes(session, &shadowed_classes, shadowed_complete, &classes)
                    .into_iter()
                    .map(|class| Evaluation::eval_from_symbol(session.st(), SymbolKey::Class(class), Some(true)))
                    .collect();
            if check.none {
                evaluations.push(Evaluation::new_none());
            }
            evaluations
        } else {
            // `isinstance(x, TYPES)`, `(A, Unknown)`: what `x` is then is not known
            vec![]
        };
        session.st_mut()[variable_key].evaluations = evaluations;
    }

    /// The classes named by `type_expr`, a type of an `isinstance` check evaluated in `scope` at `position`, and what
    /// else it gives, with the diagnostics of the expression.
    fn checked_type(
        &mut self,
        session: &mut SessionInfo,
        type_expr: &Expr,
        scope: SymbolKey,
        position: TextSize,
    ) -> (CheckedType, Vec<Diag>) {
        let mut deps = self.new_deps();
        let (type_evals, mut diags) =
            Evaluation::eval_from_ast(session, type_expr, scope, &position, false, &mut deps);
        session
            .st_mut()
            .insert_dependencies(self.file, &deps, self.current_step);
        let mut checked = CheckedType::default();
        for type_eval in &type_evals {
            let eval_symbol = type_eval.symbol.get_symbol(session, None, &mut diags, None);
            for followed in SymbolTable::follow_ref(&eval_symbol, session, None, false, true, None, None) {
                match followed.upgrade_weak(session.st()) {
                    Some(SymbolKey::Class(class)) if followed.get_weak().instance != Some(true) => {
                        if !checked.classes.contains(&class) {
                            checked.classes.push(class);
                        }
                    }
                    Some(_) => checked.other = true,
                    None => checked.unresolved = true,
                }
            }
        }
        (checked, diags)
    }

    /// The class of which `name = value` in the body of `scope` declares a member: `scope` is a class inheriting
    /// `enum.Enum`, the name is not `__private`, `_sunder_` or `__dunder__`, the value is no function, lambda, class,
    /// descriptor or `nonmember(...)` (the enum HOWTO).
    fn enum_member_of(
        session: &mut SessionInfo,
        scope: SymbolKey,
        name: &str,
        value: Option<&Expr>,
        evaluations: &[Evaluation],
    ) -> Option<ClassKey> {
        let SymbolKey::Class(class) = scope else { return None };
        let value = value?;
        let is_special = name.starts_with("__") || (name.len() > 2 && name.starts_with('_') && name.ends_with('_'));
        if is_special || matches!(value, Expr::Lambda(_)) {
            return None;
        }
        if let Expr::Call(call) = value
            && match call.func.as_ref() {
                Expr::Name(n) => n.id.as_str() == "nonmember",
                Expr::Attribute(a) => a.attr.as_str() == "nonmember",
                _ => false,
            }
        {
            return None;
        }
        if !Evaluation::is_enum(session, class) {
            return None;
        }
        for evaluation in evaluations {
            let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            for followed in SymbolTable::follow_ref(&ptr, session, None, false, false, None, None) {
                match followed.upgrade_weak(session.st()) {
                    Some(SymbolKey::Function(_)) => return None,
                    Some(SymbolKey::Class(_)) if followed.get_weak().instance != Some(true) => return None,
                    Some(SymbolKey::Class(value_class)) => {
                        // a descriptor (`property(...)`) is no member
                        let (getters, _) = SymbolTable::get_member_symbol(
                            session,
                            value_class.into(),
                            "__get__",
                            None,
                            true,
                            false,
                            true,
                            false,
                            false,
                        );
                        if !getters.is_empty() {
                            return None;
                        }
                    }
                    _ => {}
                }
            }
        }
        Some(class)
    }

    /// The types of the narrowing of an attribute (`isinstance(self.x, T)`). It is applied where the attribute is read
    /// (`Evaluation::narrowed_attribute`), to the values it has there. When it narrows to a type not known for sure,
    /// the lookup skips it.
    fn resolve_attribute_narrowing(
        &mut self,
        session: &mut SessionInfo,
        check: &IsinstanceCheck,
        variable_key: VariableKey,
        body_start: TextSize,
    ) {
        let scope = *self.sym_stack.last().unwrap();
        let checked: Vec<Option<ClassKey>> = check
            .type_exprs
            .iter()
            .map(|type_expr| self.checked_type(session, type_expr, scope, body_start).0.sure_class())
            .collect();
        // an unknown type excludes nothing
        let known: Vec<ClassKey> = checked.iter().copied().flatten().collect();
        let sure = if check.exclude {
            !known.is_empty() || check.none
        } else {
            known.len() == checked.len() && (!known.is_empty() || check.none)
        };
        let mut deps = self.new_deps();
        for &class in known.iter() {
            ClassSymbol::ensure_bases(session, class, self.file, &mut deps);
        }
        session
            .st_mut()
            .insert_dependencies(self.file, &deps, self.current_step);
        let types = sure.then(|| {
            Box::new(AttributeNarrowing {
                types: known.into_iter().map(Wk::from).collect(),
                exclude: check.exclude,
                none: check.none,
            })
        });
        let variable = &mut session.st_mut()[variable_key];
        variable.noop_narrowing = types.is_none();
        variable.attribute_narrowing = types;
    }

    /// The values of a parameter known by its default: `flag=False` may be given `True`.
    fn of_default(mut evaluations: Vec<Evaluation>) -> Vec<Evaluation> {
        for evaluation in evaluations.iter_mut() {
            let ptr = evaluation.symbol.get_mut_symbol_ptr();
            *ptr = generics::without_false(ptr);
        }
        evaluations
    }

    /// `narrowed_from` with the narrowings that change nothing replaced by what they shadow, recursively.
    fn effective_shadowed(session: &SessionInfo, narrowed_from: &[Wk<SymbolKey>]) -> Vec<SymbolKey> {
        let mut result = vec![];
        let mut queue: Vec<SymbolKey> = narrowed_from
            .iter()
            .filter_map(|shadowed| shadowed.upgrade(session.st()))
            .collect();
        let mut seen = HashSet::default();
        while let Some(symbol) = queue.pop() {
            if !seen.insert(symbol) {
                continue;
            }
            match symbol {
                SymbolKey::Variable(variable) if session.st()[variable].noop_narrowing => {
                    let before = session.st()[variable]
                        .augmented_from
                        .as_deref()
                        .unwrap_or(&session.st()[variable].narrowed_from);
                    queue.extend(before.iter().filter_map(|shadowed| shadowed.upgrade(session.st())));
                }
                _ => result.push(symbol),
            }
        }
        result
    }

    /// A false `isinstance(x, B)`: the values `x` had before, without those of a class that is `B` or a subclass of it; for a
    /// true `x`, without `None` and `False`. When none would remain, or none is removed, the narrowing is a no-op.
    fn resolve_exclusion(
        &mut self,
        session: &mut SessionInfo,
        check: &IsinstanceCheck,
        variable_key: VariableKey,
        parent: impl Into<SymbolKey> + Copy,
        body_start: TextSize,
    ) {
        // an unknown type excludes nothing
        let checked: Vec<ClassKey> = self
            .checked_types_for(session, check, parent.into(), body_start)
            .iter()
            .filter_map(|types| types.sure_class())
            .collect();
        // the members of a protocol are read too
        let mut deps = vec![vec![], vec![]];
        for &class in checked.iter() {
            ClassSymbol::ensure_bases(session, class, self.file, &mut deps);
        }
        session
            .st_mut()
            .insert_dependencies(self.file, &deps, self.current_step);
        let narrowed_from = session.st()[variable_key].narrowed_from.clone();
        let mut kept = vec![];
        let mut removed = false;
        let shadowed_symbols = Self::effective_shadowed(session, &narrowed_from);
        for shadowed in shadowed_symbols {
            let SymbolKey::Variable(shadowed_variable) = shadowed else {
                kept.push(Evaluation::eval_from_symbol(session.st(), shadowed, None));
                continue;
            };
            let evaluations = session.st()[shadowed_variable].evaluations.clone();
            if evaluations.is_empty() {
                // of an unknown type, not of none
                kept.push(Evaluation::eval_from_symbol(session.st(), shadowed, None));
            }
            for evaluation in evaluations {
                if check.truthy && generics::is_known_false(evaluation.symbol.get_symbol_ptr()) {
                    removed = true;
                    continue;
                }
                let symbol = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
                let followed = SymbolTable::follow_ref(&symbol, session, None, false, false, None, None);
                let mut remaining = vec![];
                for value in followed.iter() {
                    let is_checked = (check.none && matches!(value, EvaluationSymbolPtr::NONE))
                        || value.has_weak()
                        && value.get_weak().instance == Some(true)
                        && matches!(value.upgrade_weak(session.st()), Some(SymbolKey::Class(class))
                            if checked.iter().any(|&b| class == b || ClassSymbol::inherits(session, class, b, &mut None)
                                || Self::implements_protocol(session, class, b)));
                    if !is_checked {
                        remaining.push(value);
                    }
                }
                if remaining.len() == followed.len() {
                    kept.push(evaluation);
                    continue;
                }
                removed = true;
                // some of the values that an attribute may have
                kept.extend(remaining.into_iter().map(Evaluation::eval_from_ptr));
            }
        }
        // found in several branches
        let mut unique: Vec<Evaluation> = vec![];
        for evaluation in kept {
            if !unique.contains(&evaluation) {
                unique.push(evaluation);
            }
        }
        let kept = unique;
        let changed = removed && !kept.is_empty();
        session.st_mut()[variable_key].noop_narrowing = !changed;
        session.st_mut()[variable_key].evaluations = if changed { kept } else { vec![] };
    }

    /// Whether `class` has every member `protocol` and the protocols it inherits declare, when `protocol` is a
    /// `typing.Protocol` (`isinstance(x, Buffer)` is true for `bytes`, which has `__buffer__`, as for a
    /// `runtime_checkable` protocol at run time).
    pub(crate) fn implements_protocol(session: &mut SessionInfo, class: ClassKey, protocol: ClassKey) -> bool {
        if !session.st()[protocol].is_protocol {
            return false;
        }
        // what a protocol class may define without it being a member of the protocol
        const NO_MEMBERS: [&str; 10] = [
            "__init__",
            "__new__",
            "__slots__",
            "__doc__",
            "__module__",
            "__dict__",
            "__match_args__",
            "__class_getitem__",
            "__init_subclass__",
            "__subclasshook__",
        ];
        let mut members: crate::utils::HashMap<OYarn, bool> = Default::default();
        let mut queue = vec![protocol];
        let mut seen: HashSet<ClassKey> = HashSet::default();
        while let Some(protocol) = queue.pop() {
            if !seen.insert(protocol) || !session.st()[protocol].is_protocol {
                continue;
            }
            if session.st()[protocol].uncertain_bases {
                return false;
            }
            queue.extend(
                session.st()[protocol]
                    .bases
                    .iter()
                    .filter_map(|base| base.upgrade(session.st())),
            );
            let names: Vec<OYarn> = session.st()[protocol].symbols().keys().cloned().collect();
            for name in names.into_iter().filter(|name| !NO_MEMBERS.contains(&name.as_str())) {
                let symbols = session
                    .st()
                    .get_content_symbol(protocol.into(), &name, u32::MAX)
                    .symbols;
                // a property is an attribute, read only
                let is_method = symbols
                    .iter()
                    .any(|symbol| matches!(symbol, SymbolKey::Function(f) if !session.st()[*f].is_property));
                let is_data = symbols
                    .iter()
                    .any(|symbol| matches!(symbol, SymbolKey::Variable(v) if !session.st()[*v].is_type_param));
                if is_method || is_data {
                    members.entry(name).or_insert(is_method);
                }
            }
        }
        !members.is_empty() && members.into_iter().all(|(name, is_method)| {
            let (found, _) = SymbolTable::get_member_symbol(
                session, class.into(), &name, None, true, false, false, false, false);
            if !is_method || found.is_empty() {
                return !found.is_empty();
            }
            // `__hash__ = None`: not hashable, whatever `object` has
            let is_none = matches!(found.first(), Some(SymbolKey::Variable(v))
                if !session.st()[*v].evaluations.is_empty()
                    && session.st()[*v]
                        .evaluations
                        .iter()
                        .all(|eval| matches!(eval.symbol.get_symbol_ptr(), EvaluationSymbolPtr::NONE)));
            if is_none {
                return false;
            }
            let (methods, _) = SymbolTable::get_member_symbol(
                session, class.into(), &name, None, true, false, true, false, false);
            !methods.is_empty() || found.into_iter().any(|symbol| Self::is_callable_attribute(session, symbol))
        })
    }

    /// Whether the attribute `symbol` of a class holds a function (`keys: Callable[[], list]`).
    fn is_callable_attribute(session: &mut SessionInfo, symbol: SymbolKey) -> bool {
        let SymbolKey::Variable(variable) = symbol else {
            return false;
        };
        for evaluation in session.st()[variable].evaluations.clone() {
            let value = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            for followed in SymbolTable::follow_ref(&value, session, None, false, false, None, None) {
                match followed.upgrade_weak(session.st()) {
                    Some(SymbolKey::Function(_)) => return true,
                    // `Callable` with parameters, or without (a special form)
                    Some(class @ SymbolKey::Class(_))
                        if matches!(session.st().name(class).as_str(), "function" | "_SpecialForm")
                            && session.st().is_external(class) =>
                    {
                        return true;
                    }
                    _ => {}
                }
            }
        }
        false
    }

    /// Counterpart of `declare_narrowing_at`: resolves what it declared at `anchor`.
    fn resolve_narrowing_at(&mut self, session: &mut SessionInfo, test: &Expr, anchor: TextSize, want_negated: bool) {
        let scope = *self.sym_stack.last().unwrap();
        let position = test.range().start().to_u32();
        let guard = |call: &ruff_python_ast::ExprCall| -> Option<crate::core::type_narrowing::GuardKind> {
            let function = crate::core::type_narrowing::callable_function(session, scope, &call.func, position)?;
            let annotation = crate::core::type_narrowing::function_return_annotation(session, function)?;
            crate::core::type_narrowing::guard_annotation_payload(&annotation).map(|(kind, _)| kind)
        };
        for check in match_narrowing_checks(test, want_negated, Some(&guard)) {
            self.resolve_narrowing_for_check(session, &check, anchor);
        }
    }

    /// `evaluations`, as one when all give the same type (`r = []` and `r = r + [1]` in a branch).
    fn one_type(session: &mut SessionInfo, mut evaluations: Vec<Evaluation>, parent: SymbolKey) -> Vec<Evaluation> {
        if evaluations.len() > 1
            && let Some(types) = Evaluation::all_known_types(session, &evaluations, parent, &Context::default())
            && types.len() == 1
        {
            evaluations.truncate(1);
        }
        evaluations
    }

    /// The type of `x` after `x += y`, declared by the builder (`declare_augmented`).
    fn resolve_augmented(&mut self, session: &mut SessionInfo, aug_assign: &ruff_python_ast::StmtAugAssign) {
        let Expr::Name(name) = aug_assign.target.as_ref() else {
            return;
        };
        let scope = *self.sym_stack.last().unwrap();
        let anchor = narrowing_range(narrowing_anchor_after(aug_assign.range.end()));
        let Some(variable) = session.st().get_narrowed_variable(scope, &name.id, &anchor, name.range) else {
            return;
        };
        let parent = session.st()[variable].parent();
        let mut deps = self.new_deps();
        let evaluations = Evaluation::eval_augmented(session, aug_assign, parent.into(), &mut deps);
        session
            .st_mut()
            .insert_dependencies(self.file, &deps, self.current_step);
        // it stays what it was: the lookup skips it, as a narrowing that changes nothing
        session.st_mut()[variable].noop_narrowing = evaluations.is_none();
        session.st_mut()[variable].evaluations = evaluations.unwrap_or_default();
    }

    fn _visit_for(&mut self, session: &mut SessionInfo, for_stmt: &StmtFor) {
        self.visit_expr(session, &for_stmt.target);
        self.visit_expr(session, &for_stmt.iter);
        if matches!(for_stmt.iter.as_ref(), Expr::Tuple(_) | Expr::List(_) | Expr::Set(_)) {
            self.assign_literal_iteration(session, for_stmt);
        } else {
            self.assign_iteration(session, for_stmt);
        }
        self.visit_sub_stmts(session, &for_stmt.body);
        //TODO split evaluation
        self.visit_sub_stmts(session, &for_stmt.orelse);
    }

    /// The names of the target of a `for` over a literal (`for a, b in [(1, 2), (3, 4)]`): what each of its elements
    /// gives them.
    fn assign_literal_iteration(&mut self, session: &mut SessionInfo, for_stmt: &StmtFor) {
        let scope = *self.sym_stack.last().unwrap();
        let mut deps = vec![vec![], vec![]];
        if !self.file_mode {
            deps.push(vec![]);
        }
        let rows = python_utils::unpack_iter_assign(&[*for_stmt.target.clone()], None, Some(&for_stmt.iter));
        let mut names = vec![];
        python_utils::target_names(&for_stmt.target, &mut names);
        for name in names {
            let Some(SymbolKey::Variable(variable)) = session.st().get_positioned_symbol(scope, &name.id, &name.range)
            else {
                continue;
            };
            session.st_mut()[variable].evaluations = vec![];
            for row in rows.iter() {
                // an element gives nothing to a name it can't be linked to (`(3,)` for `a, b`, a `*name`)
                let Some(assign) = row.iter().find(|assign| {
                    matches!(&assign.target, AssignTargetType::Name(target) if target.range == name.range)
                }) else {
                    continue;
                };
                let Some(value) = &assign.value else { continue };
                if assign.index.is_some() && assign.unpacked_len.is_none() {
                    continue;
                }
                let (eval_iter_node, diags) = Evaluation::eval_from_ast(
                    session,
                    value,
                    scope,
                    &for_stmt.target.range().start(),
                    false,
                    &mut deps,
                );
                session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                self.diagnostics.extend(diags);
                // `for a, b in [pair, other]`: the elements of a value that is no literal
                if let (Some(index), Some(len)) = (assign.index, assign.unpacked_len) {
                    let eval_iter_node = assign.outer.iter().fold(eval_iter_node, |eval, &(i, l, a)| Self::unpacked_items_at(session, &eval, i, l, a));
                    let items = if assign.starred {
                        Self::starred_items(session, &eval_iter_node, index, len, scope, for_stmt.target.range())
                    } else {
                        Self::unpacked_items_at(session, &eval_iter_node, index, len, assign.after_star)
                    };
                    session.st_mut()[variable].evaluations.extend(items);
                    continue;
                }
                for eval_iter in eval_iter_node.iter() {
                    let eval_symbol = eval_iter.symbol.get_symbol(session, None, &mut vec![], None);
                    let symbol_eval =
                        SymbolTable::follow_ref(&eval_symbol, session, None, false, false, None, None);
                    if symbol_eval.is_empty() { //usually we expect follow_ref to return something, but that's not the case right now. This guard prevents crashes.
                        continue;
                    }
                    let Some(symbol_type) = symbol_eval[0].upgrade_weak(session.st()) else {continue};
                    let parent_for = ContextValue::SYMBOL(symbol_type.into());
                    let context = Context::from_iter([(ContextKey::ParentFor, parent_for)]);
                    let symbol = eval_iter.symbol.get_symbol_as_weak(session, Some(&context), &mut vec![], None);
                    // as resolved, with its context (`BaseAttr`, `IsAttrOfInstance`)
                    session.st_mut()[variable].evaluations.push(Evaluation::eval_from_ptr(&EvaluationSymbolPtr::WEAK(symbol)));
                }
            }
        }
    }

    /// The target of a `for` over a value: the items of iterating over it (`for i, (k, x) in enumerate(pairs())`).
    fn assign_iteration(&mut self, session: &mut SessionInfo, for_stmt: &StmtFor) {
        let scope = *self.sym_stack.last().unwrap();
        let mut deps = self.new_deps();
        let (evaluations, diags) = Evaluation::eval_from_ast(
            session,
            &for_stmt.iter,
            scope,
            &for_stmt.target.range().start(),
            false,
            &mut deps,
        );
        session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
        self.diagnostics.extend(diags);
        let evaluations = Self::one_type(session, evaluations, scope);
        // of a function that is evaluated again, the target still has its former values: those of an unknown one go too
        let items = Self::items_of(session, &evaluations, scope).unwrap_or_default();
        self.assign_items(session, scope, &for_stmt.target, &items);
    }

    fn _visit_try(&mut self, session: &mut SessionInfo, try_stmt: &StmtTry) {
        let mut safe_import = false;
        for handler in try_stmt.handlers.iter() {
            let handler = handler.as_except_handler().unwrap();
            if crate::features::ast_utils::AstUtils::catches_import_error(handler.type_.as_deref()) {
                safe_import = true;
            }
        }
        self.safe_import.push(safe_import);
        self.visit_sub_stmts(session, &try_stmt.body);
        self.safe_import.pop();
        self.visit_sub_stmts(session, &try_stmt.orelse);
        self.visit_sub_stmts(session, &try_stmt.finalbody);
        for except_handler in try_stmt
            .handlers
            .iter()
            .flat_map(ExceptHandler::as_except_handler)
        {
            //Prevent import error in catch clause of ImportError too
            let mut added_safe_import = false;
            if crate::features::ast_utils::AstUtils::catches_import_error(except_handler.type_.as_deref()) {
                added_safe_import = true;
                self.safe_import.push(true);
            }
            if let Some(test_clause) = except_handler.type_.as_ref() {
                self.visit_expr(session, test_clause)
            }
            if !try_stmt.is_star {
                self.eval_except_name(session, except_handler);
            }
            self.visit_sub_stmts(session, &except_handler.body);
            if added_safe_import {
                self.safe_import.pop();
            }
        }
    }

    /// The name of `except E as e` is an instance of `E`, of one of the classes of `except (A, B) as e`. When one of
    /// them is not known to be a class, nothing is known of it.
    fn eval_except_name(&mut self, session: &mut SessionInfo, handler: &ruff_python_ast::ExceptHandlerExceptHandler) {
        let (Some(name), Some(type_expr)) = (handler.name.as_ref(), handler.type_.as_ref()) else {
            return;
        };
        let scope = *self.sym_stack.last().unwrap();
        let Some(SymbolKey::Variable(variable)) = session.st().get_positioned_symbol(scope, &name.id, &name.range)
        else {
            return;
        };
        let classes: Vec<&Expr> = match type_expr.as_ref() {
            Expr::Tuple(tuple) => tuple.elts.iter().collect(),
            other => vec![other],
        };
        let mut deps = self.new_deps();
        let mut evaluations = vec![];
        let mut all_classes = true;
        'classes: for class in classes {
            let (class_evals, _) =
                Evaluation::eval_from_ast(session, class, scope, &handler.range.start(), true, &mut deps);
            all_classes = !class_evals.is_empty();
            if !all_classes {
                break;
            }
            for eval in class_evals {
                let symbol = eval.symbol.get_symbol_as_weak(session, None, &mut vec![], None);
                // an imported class is behind its import; no other name is followed (`except ERRORS`, a tuple)
                let ends = if symbol.instance == Some(true) {
                    SymbolTable::follow_imported_ref(&EvaluationSymbolPtr::WEAK(symbol), session, None)
                } else {
                    vec![]
                };
                all_classes = !ends.is_empty();
                for end in ends {
                    match end.upgrade_weak(session.st()) {
                        Some(class @ SymbolKey::Class(_)) => {
                            evaluations.push(Evaluation::eval_from_symbol(session.st(), class, Some(true)));
                        }
                        _ => all_classes = false,
                    }
                }
                if !all_classes {
                    break 'classes;
                }
            }
        }
        session
            .st_mut()
            .insert_dependencies(self.file, &deps, self.current_step);
        // of a function that is evaluated again, the name still has its former classes: they go too
        session.st_mut()[variable].evaluations = if all_classes { evaluations } else { vec![] };
    }

    fn _visit_return(&mut self, session: &mut SessionInfo, return_stmt: &StmtReturn) {
        if let Some(value) = return_stmt.value.as_ref() {
            self.visit_expr(session, value);
        }
        let func = *self.sym_stack.last().unwrap();
        if let SymbolKey::Function(f) = func {
            if let Some(value) = return_stmt.value.as_ref() {
                let mut deps = vec![vec![], vec![]];
                if !self.file_mode {
                    deps.push(vec![]);
                }
                let (mut eval, diags) = Evaluation::eval_from_ast(session, value, func, &return_stmt.range.start(), false, &mut deps);
                session.sync_odoo.symbol_table.insert_dependencies(self.file, &deps, self.current_step);
                // `return []`: nothing in the function puts items there
                if Evaluation::is_empty_container(value) {
                    for empty in eval.iter_mut() {
                        let ptr = empty.symbol.get_mut_symbol_ptr();
                        *ptr = generics::as_empty(std::mem::take(ptr));
                    }
                }
                self.diagnostics.extend(diags);
                if !value.is_none_literal_expr() {
                    session.st_mut()[f].none_may_be_unknown = true;
                }
                FunctionSymbol::add_return_evaluations(f, session, eval, Self::is_direct_display(value));
            } else {
                FunctionSymbol::add_return_evaluations(f, session, vec![Evaluation::new_none()], false);
            }
        }
    }

    fn visit_with(&mut self, session: &mut SessionInfo, with_stmt: &StmtWith) {
        for item in with_stmt.items.iter() {
            self.visit_expr(session, &item.context_expr);
            if let Some(var) = item.optional_vars.as_ref() {
                self.visit_expr(session, var);
                match var.as_ref() {
                    Expr::Name(expr_name) => {
                        let variable = session.st().get_positioned_symbol(*self.sym_stack.last().unwrap(), &expr_name.id, &expr_name.range());
                        if let Some(SymbolKey::Variable(variable_key)) = variable {
                            let parent = session.st()[variable_key].parent();
                            let mut deps = vec![vec![], vec![]];
                            if !self.file_mode {
                                deps.push(vec![]);
                            }
                            let (context_mgr_evals, diags) = Evaluation::eval_from_ast(session, &item.context_expr, parent, &with_stmt.range.start(), false, &mut deps);
                            session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                            // The expression name in with <> [as <name>], is the result of __enter__.
                            let mut enter_evals = vec![];
                            for context_mgr_eval in context_mgr_evals.iter() {
                                let symbol = context_mgr_eval.symbol.get_symbol_as_weak(session, None, &mut self.diagnostics, Some(session.st().parent_file_or_function(variable_key.into()).unwrap()));
                                // The context manager may be a variable, a type alias (`with open(...) as fh`: the
                                // imports of the stubs), or several alternatives.
                                let manager = EvaluationSymbolPtr::WEAK(symbol.clone());
                                let mut managers = SymbolTable::follow_ref(&manager, session, None, false, false, None, None);
                                if managers.is_empty() {
                                    managers.push(manager);
                                }
                                for manager in managers {
                                    let Some(symbol_key) = manager.upgrade_weak(session.st()) else { continue };
                                    let instance = manager.has_weak() && manager.get_weak().instance == Some(true);
                                    // `with open(...) as fh`: the receiver of `-> Self`, also in a stub without type arguments.
                                    let receiver = if manager.has_weak() {
                                        EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak {
                                            weak: manager.get_weak().weak,
                                            context: manager.get_weak().context.clone(),
                                            instance: Some(true),
                                            is_super: false,
                                        })
                                    } else {
                                        EvaluationSymbolPtr::ANY
                                    };
                                    let normalize = |ptr: EvaluationSymbolPtr| match ptr {
                                        EvaluationSymbolPtr::SELF(_) => receiver.clone(),
                                        other => generics::replace_self_args(other, &receiver),
                                    };
                                    let method_name = if with_stmt.is_async { "__aenter__" } else { "__enter__" };
                                    let _enter_ = session.st().get_symbol(symbol_key, (&[], &[method_name]), u32::MAX);
                                    let mut push_enter = |session: &mut SessionInfo, ptr: EvaluationSymbolPtr| {
                                        let ptr = normalize(ptr);
                                        if with_stmt.is_async {
                                            for awaited in PythonArchEval::awaited(session, ptr) {
                                                enter_evals.push(Evaluation::eval_from_ptr(&normalize(awaited)));
                                            }
                                        } else {
                                            enter_evals.push(Evaluation::eval_from_ptr(&ptr));
                                        }
                                    };
                                    if let Some(&SymbolKey::Function(_enter_)) = _enter_.last() {
                                        SyncOdoo::ensure_generic_func_evaluations(session, _enter_);
                                        let evaluations = session.st()[_enter_].evaluations.clone();
                                        for eval in evaluations.iter() {
                                            push_enter(session, eval.symbol.get_symbol_ptr().clone());
                                        }
                                    } else if matches!(symbol_key, SymbolKey::Class(_)) && instance
                                    {
                                        // An inherited `__enter__` (`@contextmanager` gives a
                                        // `_GeneratorContextManager[T]`), with the type arguments of the object.
                                        let results: Vec<_> = decorators::member_results(session, &manager, method_name)
                                            .into_iter()
                                            .filter(|result| generics::type_var_of(session, result).is_none())
                                            .collect();
                                        for result in results {
                                            push_enter(session, result);
                                        }
                                    }
                                }
                            }
                            session.st_mut()[variable_key].evaluations = enter_evals;
                            self.diagnostics.extend(diags);
                        }
                    },
                    Expr::Tuple(_) => {continue;},
                    Expr::List(_) => {continue;},
                    _ => {continue;}
                }
            }

        }
        self.visit_sub_stmts(session, &with_stmt.body);
    }

    fn _visit_match(&mut self, session: &mut SessionInfo<'_>, match_stmt: &ruff_python_ast::StmtMatch) {
        self.visit_expr(session, &match_stmt.subject);
        let scope = *self.sym_stack.last().unwrap();
        for case in match_stmt.cases.iter() {
            if let Some(check) = crate::core::type_narrowing::match_pattern_check(&match_stmt.subject, &case.pattern) {
                self.resolve_narrowing_for_check(session, &check, case.range().start());
            }
            self.bind_match_captures(session, scope, &match_stmt.subject, &case.pattern);
            if let Some(test_clause) = case.guard.as_deref() {
                self.visit_expr(session, test_clause);
                if let Some(first_stmt) = case.body.first() {
                    self.resolve_narrowing_at(session, test_clause, first_stmt.range().start(), false);
                }
            }
            self.visit_sub_stmts(session, &case.body)
        }
    }

    fn deps_to_file(&mut self, session: &mut SessionInfo, deps: Vec<Vec<crate::core::symbols::symbol_keys::SourceFileKey>>) {
        session
            .st_mut()
            .insert_dependencies(self.file, &deps, self.current_step);
    }

    /// The type of a captured name of a pattern (`case y:`, `case A() as y`), before its guard and body.
    fn bind_match_captures(
        &mut self,
        session: &mut SessionInfo,
        scope: SymbolKey,
        subject: &Expr,
        pattern: &ruff_python_ast::Pattern,
    ) {
        let mut deps = self.new_deps();
        let subject_evals = Evaluation::eval_from_ast(session, subject, scope, &subject.range().start(), false, &mut deps).0;
        self.deps_to_file(session, deps);
        fn bind(session: &mut SessionInfo, scope: SymbolKey, name: &ruff_python_ast::Identifier, evals: Vec<Evaluation>) {
            if let Some(SymbolKey::Variable(variable)) = session.st().get_positioned_symbol(scope, name.id.as_str(), &name.range) {
                session.st_mut()[variable].evaluations = evals;
            }
        }
        fn capture_type(
            eval: &mut PythonArchEval,
            session: &mut SessionInfo,
            scope: SymbolKey,
            pattern: &ruff_python_ast::Pattern,
            subject_evals: &[Evaluation],
            position: TextSize,
        ) -> Vec<Evaluation> {
            // a pattern that matches something else than objects of known classes leaves the type of the subject
            let Some((class_exprs, none)) = crate::core::type_narrowing::pattern_class_exprs(pattern) else {
                return subject_evals.to_vec();
            };
            let mut checked = vec![];
            for class_expr in class_exprs {
                match eval.checked_type(session, class_expr, scope, position).0 {
                    types if types.classes.is_empty() || types.other || types.unresolved => return subject_evals.to_vec(),
                    types => checked.extend(types.classes),
                }
            }
            let (known, complete) = PythonArchEval::instance_classes(session, subject_evals);
            let mut deps = eval.new_deps();
            for &class in known.iter() {
                ClassSymbol::ensure_bases(session, class, eval.file, &mut deps);
            }
            eval.deps_to_file(session, deps);
            let mut instances: Vec<Evaluation> = PythonArchEval::checked_classes(session, &known, complete, &checked)
                .into_iter()
                .map(|class| Evaluation::eval_from_symbol(session.st(), SymbolKey::Class(class), Some(true)))
                .collect();
            if none {
                instances.push(Evaluation::new_none());
            }
            instances
        }
        fn walk(
            eval: &mut PythonArchEval,
            session: &mut SessionInfo,
            scope: SymbolKey,
            pattern: &ruff_python_ast::Pattern,
            subject_evals: &[Evaluation],
            position: TextSize,
        ) {
            match pattern {
                ruff_python_ast::Pattern::MatchAs(as_pattern) => {
                    if let Some(name) = as_pattern.name.as_ref() {
                        let evals = match as_pattern.pattern.as_deref() {
                            Some(inner) => capture_type(eval, session, scope, inner, subject_evals, position),
                            None => subject_evals.to_vec(),
                        };
                        bind(session, scope, name, evals);
                    }
                    if let Some(inner) = as_pattern.pattern.as_deref()
                        && matches!(inner, ruff_python_ast::Pattern::MatchAs(_) | ruff_python_ast::Pattern::MatchOr(_))
                    {
                        walk(eval, session, scope, inner, subject_evals, position);
                    }
                }
                ruff_python_ast::Pattern::MatchOr(or_pattern) => {
                    for alternative in or_pattern.patterns.iter() {
                        walk(eval, session, scope, alternative, subject_evals, position);
                    }
                }
                _ => {}
            }
        }
        walk(self, session, scope, pattern, &subject_evals, pattern.range().start());
    }

    fn visit_while(&mut self, session: &mut SessionInfo, while_stmt: &StmtWhile) {
        self.visit_expr(session, &while_stmt.test);
        if let Some(first_stmt) = while_stmt.body.first() {
            self.resolve_narrowing_at(session, &while_stmt.test, first_stmt.range().start(), false);
        }
        self.visit_sub_stmts(session, &while_stmt.body);
        self.resolve_narrowing_at(session, &while_stmt.test, loop_exit_anchor(&while_stmt.orelse, while_stmt.range().end()), true);
        self.visit_sub_stmts(session, &while_stmt.orelse);
    }

    // Handle function return annotation
    // Evaluate return annotation and add it to function evaluations
    fn handle_function_returns(
        session: &mut SessionInfo,
        func_stmt: &StmtFunctionDef,
        func_sym: FunctionKey,
        max_infer: &TextSize,
        diagnostics: &mut Vec<Diag>,
    ) {

        if let Some(returns_ann) = func_stmt.returns.as_ref() {
            // the annotation says what the body returns
            session.st_mut()[func_sym].none_may_be_unknown = false;
            session.st_mut()[func_sym].has_unknown_exit = false;
            session.st_mut()[func_sym].has_unresolved_exit = false;
            let mut deps = vec![vec![], vec![]];
            let parent: SymbolKey = session.st()[func_sym].parent().into();
            // `def f[T](...) -> T`: the type parameters are declared in the function.
            let type_params = func_stmt.type_params.as_deref();
            let (scope, max_infer) = match Self::pep695_type_params(session, func_sym.into(), type_params) {
                Some((_, end)) => (SymbolKey::from(func_sym), end),
                None => (parent, *max_infer),
            };
            let (mut evaluations, diags) = Evaluation::eval_annotation_of_function(
                session,
                returns_ann,
                func_sym,
                scope,
                &max_infer,
                &mut deps,
            );
            // an annotation that is not found: the `None` that stands for no result says nothing
            session.st_mut()[func_sym].none_may_be_unknown = evaluations.is_empty();
            // Check for type annotation `typing.Self`, if so, return a `self` evaluation
            // And give it priority over other evaluations
            if evaluations.iter().any(|evaluation| Evaluation::names_typing_self(session, evaluation)) {
                if let Some(base) = session.st().get_in_parents(func_sym.into(), &[SymType::CLASS], true) {
                    let is_class_method = session.st()[func_sym].is_class_method;
                    session.st_mut()[func_sym].evaluations = vec![Evaluation::new_self(base, Some(!is_class_method))];
                }
                return;
            }
            for eval in evaluations.iter_mut() { //as this is an evaluation, we need to set the instance to true
                // ...except for `-> type[X]`, which returns the class X itself.
                if let EvaluationSymbolPtr::WEAK(sym_weak) = eval.symbol.get_mut_symbol_ptr()
                    && sym_weak.instance != Some(false)
                {
                    sym_weak.instance = Some(true);
                }
            }
            if let Some(file_sym) = session.st().get_file(func_sym.into()) {
                session.st_mut().insert_dependencies(file_sym, &deps, BuildSteps::ARCH_EVAL);
            }
            diagnostics.extend(diags);
            session.st_mut()[func_sym].evaluations = evaluations;
        }
    }

    /// Whether `class` inherits `BaseModel`. No Odoo, no model.
    pub(crate) fn is_model_class(session: &mut SessionInfo, class: ClassKey) -> bool {
        if session.sync_odoo.config.odoo_path().is_none() {
            return false;
        }
        matches!(crate::core::python_arch_eval_hooks::get_base_model_symbol(session.sync_odoo),
            Some(SymbolKey::Class(base_model)) if ClassSymbol::inherits(session, class, base_model, &mut None))
    }

    /// The first parameter of a lambda given to a call gets its type from the call (contextual typing), before the
    /// body of the lambda is evaluated:
    /// - `records.filtered(lambda r: ...)`, `sorted`, `mapped`, `grouped` on records: the records of the model;
    /// - `sorted(items, key=lambda x: ...)`, `max`, `min`: an item of `items`; `filter(lambda x: ..., items)`, `map`:
    ///   an item of `items`.
    fn type_lambda_parameters(&mut self, session: &mut SessionInfo, call: &ruff_python_ast::ExprCall) {
        let lambda_args: Vec<&ruff_python_ast::ExprLambda> = call
            .arguments
            .args
            .iter()
            .chain(call.arguments.keywords.iter().map(|keyword| &keyword.value))
            .filter_map(|arg| arg.as_lambda_expr())
            .collect();
        if lambda_args.is_empty() {
            return;
        }
        let scope = *self.sym_stack.last().unwrap();
        let position = call.range().start();
        let mut deps = self.new_deps();
        let mut followed_values = |session: &mut SessionInfo, expr: &Expr| -> Vec<EvaluationSymbolPtr> {
            let (evals, _) = Evaluation::eval_from_ast(session, expr, scope, &position, false, &mut deps);
            let mut ptrs = vec![];
            for eval in evals {
                let ptr = eval.symbol.get_symbol(session, None, &mut vec![], None);
                for followed in SymbolTable::follow_ref(&ptr, session, None, false, false, None, None) {
                    if followed.has_weak() && followed.get_weak().instance == Some(true) && !ptrs.contains(&followed) {
                        ptrs.push(followed);
                    }
                }
            }
            ptrs
        };
        let (lambda, types): (Option<&ruff_python_ast::ExprLambda>, Vec<Evaluation>) = match call.func.as_ref() {
            Expr::Attribute(attribute)
                if matches!(attribute.attr.as_str(), "filtered" | "sorted" | "mapped" | "grouped") =>
            {
                // the records of one model only: a receiver of several (`self[field_name]`) says nothing sure
                let values = followed_values(session, &attribute.value);
                // the model, or the class itself for a model class whose body is in evaluation: its model is
                // only registered after its body
                let mut models: Vec<Result<OYarn, ClassKey>> = vec![];
                for ptr in &values {
                    let Some(SymbolKey::Class(class)) = ptr.upgrade_weak(session.st()) else { continue };
                    if let Some(model) = session.st()[class]._model.as_ref() {
                        models.push(Ok(model.name.clone()));
                    } else if self.sym_stack.contains(&SymbolKey::Class(class)) && Self::is_model_class(session, class) {
                        models.push(Err(class));
                    }
                }
                let one_model = models.len() == values.len() && models.windows(2).all(|pair| pair[0] == pair[1]);
                // or those of a union (`f()[0]`)
                let of_union = models.len() == values.len() && values.iter().all(generics::is_union_alternative);
                let records = if one_model || of_union { values } else { vec![] };
                (
                    lambda_args.first().copied(),
                    records.iter().map(Evaluation::eval_from_ptr).collect(),
                )
            }
            Expr::Name(name)
                if matches!(name.id.as_str(), "sorted" | "max" | "min" | "filter" | "map")
                    && Self::is_builtin(session, scope, &name.id, position) =>
            {
                let (lambda, items_arg) = if matches!(name.id.as_str(), "filter" | "map") {
                    (
                        call.arguments.args.first().and_then(|arg| arg.as_lambda_expr()),
                        call.arguments.args.get(1),
                    )
                } else {
                    // `max(a, b)` compares its arguments, not their items
                    (
                        call.arguments
                            .find_keyword("key")
                            .and_then(|keyword| keyword.value.as_lambda_expr()),
                        call.arguments.args.first().filter(|_| call.arguments.args.len() == 1),
                    )
                };
                let items_arg = items_arg.filter(|arg| !arg.is_starred_expr());
                let mut items = vec![];
                if let Some(items_arg) = items_arg {
                    let values = followed_values(session, items_arg);
                    if let [iterable] = values.as_slice() {
                        items = Self::iterable_items(session, iterable).unwrap_or_default();
                    } else if values.iter().any(generics::is_union_alternative) {
                        items = Self::items_of_union(session, values).unwrap_or_default();
                    }
                }
                (lambda, items)
            }
            _ => (None, vec![]),
        };
        session
            .st_mut()
            .insert_dependencies(self.file, &deps, self.current_step);
        let Some(lambda) = lambda else { return };
        let Some(first) = Self::lambda_first_parameter(session, scope, lambda) else { return };
        // when it is evaluated again, the parameter still has its former type: that of an unknown receiver goes too
        session.st_mut()[first].evaluations = types;
    }

    /// The symbol of the first parameter of a lambda (not `lambda *items: ...`).
    fn lambda_first_parameter(session: &SessionInfo, scope: SymbolKey, lambda: &ruff_python_ast::ExprLambda) -> Option<VariableKey> {
        let Some(SymbolKey::Function(lambda_function)) =
            session.st().get_positioned_symbol(scope, LAMBDA_NAME, &lambda.range)
        else {
            return None;
        };
        session.st()[lambda_function]
            .args
            .first()
            .filter(|arg| matches!(arg.arg_type, ArgumentType::ARG | ArgumentType::POS_ONLY))
            .and_then(|arg| arg.symbol.upgrade(session.st()))
    }

    /// Whether `name` is that of a builtin there, not of a parameter or a function of the code.
    fn is_builtin(session: &SessionInfo, scope: SymbolKey, name: &str, position: TextSize) -> bool {
        let found = SymbolTable::infer_name(session.sync_odoo, scope, name, Some(position.to_u32())).symbols;
        !found.is_empty()
            && found.into_iter().all(|symbol| {
                session
                    .sync_odoo
                    .match_tree_from_any_entry(symbol, (&["builtins"], &[name]))
            })
    }

    /// A function with `yield` in its own body (not in nested functions) gives a generator, `Generator[Y, Any, R]`:
    /// (`AsyncGenerator[Y, Any]` for an `async def`), `Y` the values of its `yield` (`None` for a bare one; unknown
    /// with `yield from`, or when one is), `R` those of its `return`.
    /// A list, set or dict written in a `return`, `yield` or lambda body itself (`return {'a': 1}`): its own item types
    /// are what the code shows, so they leave the function (`generics::drop_literal_items`). Not with `*x`/`**x`,
    /// which copy the types of another container, nor when an item reads a local container (`vals['id']`,
    /// `vals.get('id')`, `pop`, `setdefault`), whose types may have changed.
    fn is_direct_display(expr: &Expr) -> bool {
        use ruff_python_ast::visitor::{self, Visitor};
        struct ReadsContainer(bool);
        impl<'a> Visitor<'a> for ReadsContainer {
            fn visit_expr(&mut self, expr: &'a Expr) {
                match expr {
                    Expr::Subscript(subscript) if matches!(&*subscript.value, Expr::Name(_)) => self.0 = true,
                    Expr::Call(call) => {
                        if let Expr::Attribute(attribute) = &*call.func
                            && matches!(attribute.attr.as_str(), "get" | "pop" | "setdefault")
                            && matches!(&*attribute.value, Expr::Name(_)) {
                            self.0 = true;
                        }
                    }
                    Expr::Lambda(_) => return,
                    _ => {}
                }
                if !self.0 {
                    visitor::walk_expr(self, expr);
                }
            }
        }
        let items: Vec<&Expr> = match expr {
            Expr::List(list) if !list.elts.iter().any(Expr::is_starred_expr) => list.elts.iter().collect(),
            Expr::Set(set) if !set.elts.iter().any(Expr::is_starred_expr) => set.elts.iter().collect(),
            Expr::Dict(dict) if dict.iter().all(|item| item.key.is_some()) => {
                dict.iter().flat_map(|item| item.key.iter().chain(std::iter::once(&item.value))).collect()
            }
            _ => return false,
        };
        let mut reads = ReadsContainer(false);
        for item in items {
            reads.visit_expr(item);
        }
        !reads.0
    }

    /// `return x` is not the result of a call (PEP 255): `gen().one()` is no method of `x`.
    fn handle_generator(&mut self, session: &mut SessionInfo, func_stmt: &StmtFunctionDef, f: FunctionKey) {
        use ruff_python_ast::visitor::{self, Visitor};
        struct Yields<'a> {
            values: Vec<Option<&'a Expr>>,
            from: bool,
        }
        impl<'a> Visitor<'a> for Yields<'a> {
            fn visit_stmt(&mut self, stmt: &'a Stmt) {
                if !matches!(stmt, Stmt::FunctionDef(_) | Stmt::ClassDef(_)) {
                    visitor::walk_stmt(self, stmt);
                }
            }
            fn visit_expr(&mut self, expr: &'a Expr) {
                match expr {
                    Expr::Yield(yield_expr) => self.values.push(yield_expr.value.as_deref()),
                    Expr::YieldFrom(_) => self.from = true,
                    Expr::Lambda(_) => return,
                    _ => {}
                }
                visitor::walk_expr(self, expr);
            }
        }
        let mut yields = Yields {
            values: vec![],
            from: false,
        };
        for stmt in func_stmt.body.iter() {
            yields.visit_stmt(stmt);
        }
        if yields.values.is_empty() && !yields.from {
            return;
        }
        let name = if func_stmt.is_async {
            "AsyncGenerator"
        } else {
            "Generator"
        };
        let Some(&SymbolKey::Class(generator)) = session
            .sync_odoo
            .get_symbol("", (&["typing"], &[name]), u32::MAX)
            .last()
        else {
            return;
        };
        let mut yielded: Vec<EvaluationSymbolPtr> = vec![];
        if !yields.from {
            'values: for value in yields.values {
                match value {
                    None => yielded.push(EvaluationSymbolPtr::NONE),
                    Some(value) => {
                        let direct = Self::is_direct_display(value);
                        let mut deps = self.new_deps();
                        let (evals, _) =
                            Evaluation::eval_from_ast(session, value, f, &value.range().start(), false, &mut deps);
                        session
                            .st_mut()
                            .insert_dependencies(self.file, &deps, self.current_step);
                        // one of an unknown type: the items may be of any
                        if Evaluation::all_known_types(session, &evals, f.into(), &Context::default()).is_none() {
                            yielded.clear();
                            break;
                        }
                        for eval in evals {
                            let ptr = eval.symbol.get_symbol(session, None, &mut vec![], None);
                            // the type of the value, not the variable that holds it
                            for mut target in SymbolTable::follow_ref(&ptr, session, None, false, false, None, None) {
                                // a yield leaves the function too: item types of local literals are dropped, and an
                                // item itself (`yield vals['id']`) is of an unknown type
                                if generics::drop_literal_items(&mut target, direct) && !direct {
                                    yielded.clear();
                                    break 'values;
                                }
                                if (target.has_weak() || matches!(target, EvaluationSymbolPtr::NONE)) && !yielded.contains(&target) {
                                    yielded.push(target);
                                }
                            }
                        }
                    }
                }
            }
        }
        let results: Vec<EvaluationSymbolPtr> =
            session.st()[f].evaluations.iter().map(|eval| eval.symbol.get_symbol_ptr().clone()).collect();
        let mut returned: Vec<EvaluationSymbolPtr> = vec![];
        for ptr in results {
            for target in SymbolTable::follow_ref(&ptr, session, None, false, false, None, None) {
                if (target.has_weak() || matches!(target, EvaluationSymbolPtr::NONE)) && !returned.contains(&target) {
                    returned.push(target);
                }
            }
        }
        let returned = if returned.is_empty() {
            vec![EvaluationSymbolPtr::NONE]
        } else {
            returned
        };
        let args = if func_stmt.is_async {
            vec![yielded, vec![EvaluationSymbolPtr::ANY]]
        } else {
            vec![yielded, vec![EvaluationSymbolPtr::ANY], returned]
        };
        let ptr = generics::with_type_args(generics::weak(generator, Some(true)), args);
        session.st_mut()[f].evaluations = vec![Evaluation::eval_from_ptr(&ptr)];
    }

    /// Whether the body of `func_stmt` yields (not in a nested function, lambda or class).
    pub(crate) fn body_has_yield(func_stmt: &StmtFunctionDef) -> bool {
        use ruff_python_ast::visitor::{self, Visitor};
        struct Yields(bool);
        impl<'a> Visitor<'a> for Yields {
            fn visit_stmt(&mut self, stmt: &'a Stmt) {
                if !matches!(stmt, Stmt::FunctionDef(_) | Stmt::ClassDef(_)) {
                    visitor::walk_stmt(self, stmt);
                }
            }
            fn visit_expr(&mut self, expr: &'a Expr) {
                match expr {
                    Expr::Yield(_) | Expr::YieldFrom(_) => self.0 = true,
                    Expr::Lambda(_) => return,
                    _ => {}
                }
                visitor::walk_expr(self, expr);
            }
        }
        let mut yields = Yields(false);
        for stmt in func_stmt.body.iter() {
            yields.visit_stmt(stmt);
        }
        yields.0
    }

    /// An `async def` that is not an async generator returns `Coroutine[Any, Any, R]`: calling it does not run the
    /// body (`fetch()` has no `ping`), `await fetch()` gives `R`.
    fn handle_async_function(&mut self, session: &mut SessionInfo, func_stmt: &StmtFunctionDef, f: FunctionKey) {
        if !func_stmt.is_async || Self::body_has_yield(func_stmt) {
            return;
        }
        let Some(&SymbolKey::Class(coroutine)) = session
            .sync_odoo
            .get_symbol("", (&["typing"], &["Coroutine"]), u32::MAX)
            .last()
        else {
            return;
        };
        let Some(&SymbolKey::Class(any)) = session
            .sync_odoo
            .get_symbol("", (&["typing"], &["Any"]), u32::MAX)
            .last()
        else {
            return;
        };
        let any = generics::weak(any, Some(true));
        let results: Vec<EvaluationSymbolPtr> = session.st()[f]
            .evaluations
            .iter()
            .map(|eval| eval.symbol.get_symbol_ptr().clone())
            .collect();
        let args = vec![vec![any.clone()], vec![any], results];
        let ptr = generics::with_type_args(generics::weak(coroutine, Some(true)), args);
        session.st_mut()[f].evaluations = vec![Evaluation::eval_from_ptr(&ptr)];
    }

    // Handle function evaluation if traversing the body did not get any evaluations
    // First we check if it is a function signature with no body ( like in stubs ) like def func():...
    // If so we give it an Any evaluation because it is undetermined, otherwise we give it None, because that means
    // we have a body but no return statement, which defaults to return None at the end
    fn handle_func_evaluations(
        symbol_table: &mut SymbolTable,
        func_body: &[Stmt],
        func_sym: FunctionKey,
    ){
        let func_mut = &mut symbol_table[func_sym];
        if func_mut.evaluations.is_empty() {
            let has_implementation = !matches!(
                func_body.first(),
                Some(Stmt::Expr(StmtExpr { range: _, value:  x, node_index: _})) if matches!(**x, Expr::EllipsisLiteral(_))
            );
            // a body that ends by raising (an abstract method) returns nothing, which is not `None`: decided before
            // the flag is read, so that the result is `Any` as the signature shows
            if matches!(func_body.last(), Some(Stmt::Raise(_))) {
                func_mut.none_may_be_unknown = true;
            }
            // `return f(x)` with a result that is not known: not the `None` of a body without `return`
            let returns_unknown = func_mut.none_may_be_unknown;
            func_mut.evaluations  = vec![
                if has_implementation && !returns_unknown {
                    Evaluation::new_none()
                } else {
                    Evaluation::new_any()
                }
            ];
        }
        // what the values that are known do not tell; only an item of theirs reads it
        if func_mut.has_unresolved_exit {
            func_mut.evaluations.iter_mut().for_each(|evaluation| generics::mark_with_unknown_exit(evaluation.symbol.get_mut_symbol_ptr()));
        }
        if func_mut.has_unknown_exit {
            let is_several = func_mut.evaluations.len() > 1;
            for evaluation in func_mut.evaluations.iter_mut() {
                let ptr = evaluation.symbol.get_mut_symbol_ptr();
                if is_several || generics::type_args(ptr).is_some() {
                    generics::mark_beside_unknown_value(ptr);
                } else {
                    generics::mark_with_unknown_exit(ptr);
                }
            }
        }
    }

    pub fn get_nested_sub_field(
        session: &mut SessionInfo,
        field_name: &str,
        class_sym: ClassKey,
        from_module: Option<ModuleKey>,
    ) -> Vec<SymbolKey>{
        let mut syms = vec![];
        let mut deep_field_walker = DeepFieldEvalWalker::new(class_sym.into(), from_module);
        for sub_field_name in field_name.split(".") {
            let Some(base_symbol) = deep_field_walker.get_model_symbol(session) else {
                break;
            };
            syms = deep_field_walker.get_model_fields(session, base_symbol, sub_field_name);
        }
        syms
    }
}

/// Whether `module` (the first name of an import) is a module of the standard library of the
/// Python `version` (`sys.version_info[:3]` of the configured interpreter).
fn is_stdlib_module(version: Option<&[u64]>, module: &str) -> bool {
    // real modules, that the list of Ruff does not have
    if matches!(module, "__future__" | "__main__") {
        return true;
    }
    let minor = match version {
        Some(&[3, minor, ..]) => u8::try_from(minor).ok(),
        _ => None,
    };
    match minor {
        Some(minor) => is_known_standard_library(minor, module),
        // Unknown version: a module of any version. These are all the minor versions the list
        // of Ruff tells apart (`ruff_python_stdlib/src/sys/known_stdlib.rs`); extend the range
        // when an update of Ruff adds one.
        None => (7..=15).any(|minor| is_known_standard_library(minor, module)),
    }
}

#[cfg(test)]
mod tests {
    use super::is_stdlib_module;

    const PY310: Option<&[u64]> = Some(&[3, 10, 12]);
    const PY311: Option<&[u64]> = Some(&[3, 11, 0]);
    const PY312: Option<&[u64]> = Some(&[3, 12, 3]);
    const VERSIONS: [Option<&[u64]>; 4] = [PY310, PY311, PY312, None];

    #[test]
    fn stdlib_module_of_every_version() {
        for version in VERSIONS {
            for module in ["os", "sys", "typing", "_io", "posixpath", "cProfile", "encodings"] {
                assert!(is_stdlib_module(version, module), "{module} {version:?}");
            }
        }
    }

    #[test]
    fn stdlib_module_follows_the_version() {
        assert!(is_stdlib_module(PY311, "distutils"));
        assert!(!is_stdlib_module(PY312, "distutils"));
        assert!(is_stdlib_module(None, "distutils"));
        assert!(!is_stdlib_module(PY310, "tomllib"));
        assert!(is_stdlib_module(PY311, "tomllib"));
        assert!(is_stdlib_module(PY312, "tomllib"));
        assert!(is_stdlib_module(None, "tomllib"));
        assert!(is_stdlib_module(PY311, "asyncore"));
        assert!(!is_stdlib_module(PY312, "asyncore"));
        assert!(is_stdlib_module(None, "zoneinfo"));
        assert!(is_stdlib_module(None, "graphlib"));
    }

    #[test]
    fn future_and_main_are_stdlib_modules() {
        for version in VERSIONS {
            assert!(is_stdlib_module(version, "__future__"), "{version:?}");
            assert!(is_stdlib_module(version, "__main__"), "{version:?}");
        }
    }

    #[test]
    fn not_a_stdlib_module() {
        for version in VERSIONS {
            for module in ["test", "IDLE", "2to3", "odoo", "requests", ""] {
                assert!(!is_stdlib_module(version, module), "{module:?} {version:?}");
            }
        }
    }

    #[test]
    fn version_that_is_no_python_3_minor_counts_as_unknown() {
        // as an unknown version: the modules of all versions
        for version in [Some(&[2u64, 7, 18][..]), Some(&[3, 300, 0][..]), Some(&[3][..]), Some(&[][..])] {
            assert!(is_stdlib_module(version, "tomllib"), "{version:?}");
            assert!(is_stdlib_module(version, "distutils"), "{version:?}");
            assert!(!is_stdlib_module(version, "test"), "{version:?}");
        }
    }
}
