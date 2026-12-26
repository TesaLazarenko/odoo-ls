use crate::core::entry_point::EntryPointKey;
use crate::core::diagnostics::Diag;
use crate::core::diagnostics::create_diag;
use crate::core::evaluation_context::ContextKey;
use crate::core::evaluation::HookName;
use crate::core::model::ModelKey;
use crate::utils::HashMap;
use std::sync::LazyLock;
use ruff_python_ast::Arguments;
use ruff_python_ast::Expr;
use ruff_python_ast::StmtFunctionDef;
use ruff_text_size::Ranged;
use ruff_text_size::TextRange;
use crate::core::diagnostics::DiagnosticCode;
use crate::core::evaluation::GetSymbolHook;
use crate::core::evaluation::GetSymbolHookCallable;
use crate::core::odoo::{SyncOdoo, Unloaded};
use crate::core::evaluation_context::Context;
use crate::constants::*;
use crate::tree::OYarnExt;
use crate::tree::Tree;
use crate::core::symbols::ModuleSymbol;
use crate::core::symbols::symbol_keys::FunctionKey;
use crate::core::symbols::symbol_keys::SourceFileKey;
use crate::core::symbols::symbol_keys::SymbolKey;
use crate::core::symbols::symbol_keys::Wk;
use crate::core::symbols::symbol_keys::XmlId;
use crate::core::symbols::storage::SymbolTable;
use crate::oyarn;
use crate::odoo_version::OdooVersion;
use crate::threads::SessionInfo;
use crate::Sy;
use crate::S;
use crate::tree::TreeStrSlice;

use super::evaluation::{Evaluation, EvaluationSymbolPtr, EvaluationSymbol, EvaluationSymbolWeak};
use super::evaluation_context::ContextValue;
use super::python_arch_eval::PythonArchEval;

type PythonArchEvalHookFile = fn (odoo: &mut SyncOdoo, entry: EntryPointKey, file_symbol: SourceFileKey, symbol: SymbolKey);
pub(crate) type Version = (u32, u32); // (major, minor)

/// The `Environment` class and its file, looked up where it is defined: `odoo/api.py` before 18.1,
/// `odoo/orm/environments.py` from 18.1 (`odoo.api` only re-exports it there, and a dependency on the
/// re-exporting package would miss the rebuild of the class).
fn get_environment_class(odoo: &mut SyncOdoo) -> Option<(SourceFileKey, SymbolKey)> {
    let tree: TreeStrSlice = if odoo.version >= (18, 1) {
        (&["odoo", "orm", "environments"], &["Environment"])
    } else {
        (&["odoo", "api"], &["Environment"])
    };
    let class = odoo.get_symbol(odoo.config.odoo_path().as_ref().unwrap(), tree, u32::MAX).last().copied()?;
    let file = odoo.symbol_table.get_file(class)?;
    Some((file, class))
}

pub fn get_base_model_symbol(odoo: &mut SyncOdoo) -> Option<SymbolKey> {
    let base_model_tree: TreeStrSlice = if odoo.version >= (18, 1) {
        (&["odoo", "orm", "models"], &["BaseModel"])
    } else {
        (&["odoo", "models"], &["BaseModel"])
    };
    let base_model_symbol = odoo.get_symbol(odoo.config.odoo_path().as_ref().unwrap(), base_model_tree, u32::MAX);
    base_model_symbol.first().copied()
}

pub struct PythonArchEvalFileHook {
    pub odoo_entry: bool,
    pub trees: Vec<(Version, Version, TreeStrSlice<'static>)>, //if tree content is set, will provide symbol in file content instead of the file symbol to func
    pub if_exist_only: bool,
    pub func: PythonArchEvalHookFile
}

#[allow(non_upper_case_globals)]
static arch_eval_file_hooks: LazyLock<Vec<PythonArchEvalFileHook>> = LazyLock::new(|| {vec![
    PythonArchEvalFileHook {odoo_entry: true,
                        trees: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "env"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "env"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry: EntryPointKey, file_symbol: SourceFileKey, symbol: SymbolKey| {
        let Some((env_file, env_class)) = get_environment_class(odoo) else {
            return;
        };
        let env = &mut odoo.symbol_table[symbol.unwrap_variable_key()];
        let context = Context::default();
        env.evaluations = vec![Evaluation {
            symbol: EvaluationSymbol::new_with_symbol(
                env_class.into(),
                Some(true),
                context,
                None,
            ),
            value: None,
            range: None,
        }];
        env.doc_string = Some(S!(""));
        odoo.symbol_table.add_dependency(file_symbol, env_file, BuildSteps::ARCH_EVAL, BuildSteps::ARCH);
    }},
    PythonArchEvalFileHook {odoo_entry: true,
                        trees: vec![((0, 0), (15, 3), (&["odoo", "http"], &["request"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry: EntryPointKey, file_symbol: SourceFileKey, symbol: SymbolKey| {
        // --------- request: WebRequest (before 15.3) ---------
        let web_request_class_syms = odoo.symbol_table.get_symbol(file_symbol.into(), (&[], &["WebRequest"]), u32::MAX);
        let Some(&web_request_class) = web_request_class_syms.last() else {
            return;
        };
        let evaluations = vec![Evaluation::eval_from_symbol(&odoo.symbol_table, web_request_class, Some(true))];
        odoo.symbol_table.set_evaluations(symbol, evaluations);
    }},
    PythonArchEvalFileHook {odoo_entry: true,
                        trees: vec![
                            ((15, 3), (19, 2), (&["odoo", "http"], &["request"])),
                            ((19, 2), (999, 0), (&["odoo", "http", "requestlib"], &["request"])),
                            // Since the http package declares it (`request: Request` for the type checkers,
                            // a LocalProxy at runtime), as the attributes assigned on `request` are injected
                            // into each class it evaluates to
                            ((19, 2), (999, 0), (&["odoo", "http"], &["request"]))
                        ],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry: EntryPointKey, file_symbol: SourceFileKey, symbol: SymbolKey| {
        // --------- request: Request (15.3+) ---------
        let request_class_syms = odoo.symbol_table.get_symbol(file_symbol.into(), (&[], &["Request"]), u32::MAX);
        let Some(&request_class) = request_class_syms.last() else {
            return;
        };
        let evaluations = vec![Evaluation::eval_from_symbol(&odoo.symbol_table, request_class, Some(true))];
        odoo.symbol_table.set_evaluations(symbol, evaluations);
    }},
    PythonArchEvalFileHook {odoo_entry: true,
                        trees: vec![
                            ((0, 0), (15, 3), (&["odoo", "http"], &["WebRequest", "env"])),
                            ((15, 3), (19, 2), (&["odoo", "http"], &["Request", "env"])),
                            ((19, 2), (999, 0), (&["odoo", "http", "requestlib"], &["Request", "env"]))
                        ],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry: EntryPointKey, file_symbol: SourceFileKey, symbol: SymbolKey| {
        // --------- (Web)Request.env: Environment | None ---------
        let Some((env_file, env_class)) = get_environment_class(odoo) else {
            return;
        };
        // env is a property (function) before 15.3, and an instance variable in 15.3+.
        // In both cases the evaluation is Environment | None.
        odoo.symbol_table.set_evaluations(symbol, vec![
            Evaluation::eval_from_symbol(&odoo.symbol_table, env_class, Some(true)),
            Evaluation::new_none()
        ]);
        odoo.symbol_table.add_dependency(file_symbol, env_file, BuildSteps::ARCH_EVAL, BuildSteps::ARCH);
    }},
    PythonArchEvalFileHook {odoo_entry: true,
                        trees: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "ids"])),
                            ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "ids"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry: EntryPointKey, _file_symbol: SourceFileKey, symbol: SymbolKey| {
        let values: Vec<ruff_python_ast::Expr> = Vec::new();
        let range = odoo.symbol_table.range(symbol);
        let evaluations = vec![Evaluation::new_list(odoo, Some(values), range)];
        odoo.symbol_table.set_evaluations(symbol, evaluations);
    }},
    /*PythonArchEvalFileHook {file_tree: vec![Sy!("odoo"), Sy!("models")],
                        content_tree: vec![Sy!("BaseModel"), Sy!("search_count")],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _file_symbol: SymbolKey, symbol: SymbolKey| {
        let values: Vec<ruff_python_ast::Expr> = Vec::new();
        let mut id = symbol.borrow_mut();
        let range = id.range().clone();
        id.set_evaluations(vec![Evaluation::eval_from_symbol(odoo, values, range.clone())]);
    }},*/
    PythonArchEvalFileHook {odoo_entry: true,
                            // from 18.1 `def registry(self) -> Registry` (`odoo/orm/environments.py`) gives the type
                            trees: vec![((0, 0), (18, 1), (&["odoo", "api"], &["Environment", "registry"]))],
                            if_exist_only: true,
                            func: |odoo: &mut SyncOdoo, _entry: EntryPointKey, _file_symbol: SourceFileKey, symbol: SymbolKey| {
        let registry_sym = odoo.get_symbol(odoo.config.odoo_path().as_ref().unwrap(), (&["odoo", "modules", "registry"], &["Registry"]), u32::MAX);
        if !registry_sym.is_empty() {
            odoo.symbol_table.set_evaluations(symbol, vec![Evaluation {
                symbol: EvaluationSymbol::new_with_symbol(
                    (*registry_sym.last().unwrap()).into(),
                    Some(true),
                    Context::default(),
                    None
                ),
                value: None,
                range: None,
            }]);
        }
    }},
    PythonArchEvalFileHook {odoo_entry: true,
                            trees: vec![((15, 0), (19, 4), (&["odoo", "addons", "base", "models", "ir_rule"], &["IrRule", "global"]))],
                            if_exist_only: true,
                            func: |odoo: &mut SyncOdoo, _entry: EntryPointKey, file_symbol: SourceFileKey, symbol: SymbolKey| {
        let file_path = odoo.symbol_table.path(file_symbol);
        let boolean_field = if odoo.version >= (18, 1) {
            odoo.get_symbol(file_path, (&["odoo", "orm", "fields_misc"], &["Boolean"]), u32::MAX)
        } else {
            odoo.get_symbol(file_path, (&["odoo", "fields"], &["Boolean"]), u32::MAX)
        };
        if let Some(&boolean) = boolean_field.first() {
            let mut eval = Evaluation::eval_from_symbol(&odoo.symbol_table, boolean, Some(true));
            let weak = eval.symbol.get_mut_symbol_ptr().get_mut_weak();
            weak.context.insert(ContextKey::Compute, ContextValue::STRING(S!("_compute_global")));
            odoo.symbol_table.set_evaluations(symbol, vec![eval]);
        }
    }},
    PythonArchEvalFileHook {odoo_entry: true,
                            trees: vec![((0, 0), (19, 0), (&["odoo", "_monkeypatches", "werkzeug_urls"], &["URL"])),
                                   ((19, 0), (999, 0), (&["odoo", "_monkeypatches", "werkzeug"], &["URL"]))],
                            if_exist_only: true,
                            func: |odoo: &mut SyncOdoo, _entry: EntryPointKey, file_symbol: SourceFileKey, symbol: SymbolKey| {
        let file_path = odoo.symbol_table.path(file_symbol).to_string();
        let werkzeug_url = odoo.get_symbol(&file_path, (&["werkzeug", "urls"], &["URL"]), u32::MAX);
        if let Some(&werkzeug_url) = werkzeug_url.first()
            && let SymbolKey::Variable(v) = werkzeug_url { //if not variable, no need to patch it
                odoo.symbol_table[v].evaluations = vec![
                    Evaluation::eval_from_symbol(&odoo.symbol_table, symbol, Some(false))
                ];
            }
    }},
]});

type PythonArchEvalHookFunc = fn (odoo: &mut SyncOdoo, entry_point: EntryPointKey, function: FunctionKey);

pub struct PythonArchEvalFunctionHook {
    pub odoo_entry: bool,
    pub tree: Vec<(Version, Version, TreeStrSlice<'static>)>, //min_version, max_version, tree
    pub if_exist_only: bool,
    pub func: PythonArchEvalHookFunc
}

#[allow(non_upper_case_globals)]
static arch_eval_function_hooks: LazyLock<Vec<PythonArchEvalFunctionHook>> = LazyLock::new(|| {vec![
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "api"], &["Environment", "__getitem__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "environments"], &["Environment", "__getitem__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
       odoo.symbol_table[symbol].evaluations = vec![Evaluation {
            symbol: EvaluationSymbol::new_with_symbol(Wk::null(),
                Some(true),
                Context::default(),
                Some(GetSymbolHook{callable: PythonArchEvalHooks::eval_env_get_item, name: HookName::EvalEnvGetItem})
            ),
            value: None,
            range: None
        }];
    }},
    /* Environment.user/company/companies are annotated with the generic BaseModel, and are refined
       to their model (res.users / res.company) through a get_symbol_hook, as the model classes are
       not loaded yet when the Environment file is built. Function hooks, unlike file hooks, are
       applied after the annotation of the function, and so can override it. */
    PythonArchEvalFunctionHook {odoo_entry: true,
        tree: vec![((0, 0), (18, 1), (&["odoo", "api"], &["Environment", "user"])),
        ((18, 1), (999, 0), (&["odoo", "orm", "environments"], &["Environment", "user"]))],
        if_exist_only: true,
        func: |odoo, _entry_point, symbol| {
            PythonArchEvalHooks::set_hook_evaluation(odoo, symbol, PythonArchEvalHooks::eval_env_user, HookName::EvalEnvUser);
        }
    },
    PythonArchEvalFunctionHook {odoo_entry: true,
        tree: vec![((0, 0), (18, 1), (&["odoo", "api"], &["Environment", "company"])),
        ((18, 1), (999, 0), (&["odoo", "orm", "environments"], &["Environment", "company"]))],
        if_exist_only: true,
        func: |odoo, _entry_point, symbol| {
            PythonArchEvalHooks::set_hook_evaluation(odoo, symbol, PythonArchEvalHooks::eval_env_company, HookName::EvalEnvCompany);
        }
    },
    PythonArchEvalFunctionHook {odoo_entry: true,
        tree: vec![((0, 0), (18, 1), (&["odoo", "api"], &["Environment", "companies"])),
        ((18, 1), (999, 0), (&["odoo", "orm", "environments"], &["Environment", "companies"]))],
        if_exist_only: true,
        func: |odoo, _entry_point, symbol| {
            PythonArchEvalHooks::set_hook_evaluation(odoo, symbol, PythonArchEvalHooks::eval_env_company, HookName::EvalEnvCompany);
        }
    },
    // lang is typed str | None and does not depend on any model, so we resolve it eagerly.
    PythonArchEvalFunctionHook {odoo_entry: true,
        tree: vec![((0, 0), (18, 1), (&["odoo", "api"], &["Environment", "lang"])),
        ((18, 1), (999, 0), (&["odoo", "orm", "environments"], &["Environment", "lang"]))],
        if_exist_only: true,
        func: |odoo, _entry_point, symbol| {
            let str_sym = odoo.get_symbol(odoo.config.odoo_path().as_ref().unwrap(), (&["builtins"], &["str"]), u32::MAX);
            if let Some(&str_sym) = str_sym.last() {
                odoo.symbol_table[symbol].evaluations = vec![
                    Evaluation::eval_from_symbol(&odoo.symbol_table, str_sym, Some(true)),
                    Evaluation::new_none(),
                ];
            }
        }
    },
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "modules", "registry"], &["Registry", "__getitem__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "registry"], &["Registry", "__getitem__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        odoo.symbol_table[symbol].evaluations = vec![Evaluation {
            symbol: EvaluationSymbol::new_with_symbol(Wk::null(),
                Some(true),
                Context::default(),
                Some(GetSymbolHook{callable: PythonArchEvalHooks::eval_registry_get_item, name: HookName::EvalRegistryGetItem})
            ),
            value: None,
            range: None
        }];
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "__iter__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "__iter__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        let base_model = get_base_model_symbol(odoo);
        odoo.symbol_table[symbol].evaluations = vec![Evaluation::new_self(base_model.unwrap(), Some(true))];
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "__getitem__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "__getitem__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        let base_model = get_base_model_symbol(odoo);
        odoo.symbol_table[symbol].evaluations = vec![Evaluation::new_self(base_model.unwrap(), Some(true))];
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "with_env"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "with_env"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        let base_model = get_base_model_symbol(odoo);
        odoo.symbol_table[symbol].evaluations = vec![Evaluation::new_self(base_model.unwrap(), Some(true))];
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "sudo"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "sudo"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        let base_model = get_base_model_symbol(odoo);
        odoo.symbol_table[symbol].evaluations = vec![Evaluation::new_self(base_model.unwrap(), Some(true))];
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "create"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "create"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        let base_model = get_base_model_symbol(odoo);
        odoo.symbol_table[symbol].evaluations = vec![Evaluation::new_self(base_model.unwrap(), Some(true))];
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "filtered"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "filtered"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        let base_model = get_base_model_symbol(odoo);
        odoo.symbol_table[symbol].evaluations = vec![Evaluation::new_self(base_model.unwrap(), Some(true))];
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "filtered_domain"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "filtered_domain"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        let base_model = get_base_model_symbol(odoo);
        odoo.symbol_table[symbol].evaluations = vec![Evaluation::new_self(base_model.unwrap(), Some(true))];
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "search"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "search"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        let base_model = get_base_model_symbol(odoo);
        odoo.symbol_table[symbol].evaluations = vec![Evaluation::new_self(base_model.unwrap(), Some(true))];
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "browse"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "browse"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        let base_model = get_base_model_symbol(odoo);
        odoo.symbol_table[symbol].evaluations = vec![Evaluation::new_self(base_model.unwrap(), Some(true))];
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "with_company"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "with_company"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        let base_model = get_base_model_symbol(odoo);
        odoo.symbol_table[symbol].evaluations = vec![Evaluation::new_self(base_model.unwrap(), Some(true))];
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "with_context"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "with_context"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        let base_model = get_base_model_symbol(odoo);
        odoo.symbol_table[symbol].evaluations = vec![Evaluation::new_self(base_model.unwrap(), Some(true))];
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "with_prefetch"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "with_prefetch"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        let base_model = get_base_model_symbol(odoo);
        odoo.symbol_table[symbol].evaluations = vec![Evaluation::new_self(base_model.unwrap(), Some(true))];
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "with_user"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "with_user"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        let base_model = get_base_model_symbol(odoo);
        odoo.symbol_table[symbol].evaluations = vec![Evaluation::new_self(base_model.unwrap(), Some(true))];
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "exists"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "exists"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        let base_model = get_base_model_symbol(odoo);
        odoo.symbol_table[symbol].evaluations = vec![Evaluation::new_self(base_model.unwrap(), Some(true))];
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Id", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_misc"], &["Id", "__get__"]))], //We have to put it at function level hook to remove evaluation from existing code
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_level(odoo, entry_point, symbol, (&["builtins"], &["int"]));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["One2many", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_relational"], &["One2many", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_relational(&mut odoo.symbol_table, symbol);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "models"], &["BaseModel", "mapped"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "models"], &["BaseModel", "mapped"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        // an `@overload` stub keeps the evaluations of its annotation: a call falls back to them when the hook below gives nothing
        if odoo.symbol_table[symbol].is_overloaded {
            return;
        }
        // based on nothing: a result the hook cannot tell (`mapped(lambda ...)`) is unknown, not the function
        PythonArchEvalHooks::set_hook_evaluation(odoo, symbol, PythonArchEvalHooks::eval_mapped, HookName::EvalMapped);
    }},
    PythonArchEvalFunctionHook {
                        odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "api"], &["Environment", "ref"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "environments"], &["Environment", "ref"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        // an `@overload` stub keeps the evaluations of its annotation: a call falls back to them when the hook below gives nothing
        if odoo.symbol_table[symbol].is_overloaded {
            return;
        }
        // based on nothing: a result the hook cannot tell (`env.ref(xml_id)`) is unknown, not the function
        PythonArchEvalHooks::set_hook_evaluation(odoo, symbol, PythonArchEvalHooks::eval_env_ref, HookName::EvalEnvRef);
    }},
    // `ir.actions.actions._for_xml_id`: the class is `IrActions` up to Odoo 18, `IrActionsActions` after
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (999, 0), (&["odoo", "addons", "base", "models", "ir_actions"], &["IrActions", "_for_xml_id"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::set_hook_evaluation(odoo, symbol, PythonArchEvalHooks::eval_for_xml_id, HookName::EvalForXmlId);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (999, 0), (&["odoo", "addons", "base", "models", "ir_actions"], &["IrActionsActions", "_for_xml_id"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::set_hook_evaluation(odoo, symbol, PythonArchEvalHooks::eval_for_xml_id, HookName::EvalForXmlId);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Field", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields"], &["Field", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        let Some(fields_class_sym) = odoo.symbol_table.get_in_parents(symbol.into(), &[SymType::CLASS], true) else {
            return;
        };
        odoo.symbol_table[symbol].evaluations = vec![Evaluation {
            symbol: EvaluationSymbol::new_with_symbol(
                fields_class_sym.into(),
                Some(true),
                Context::default(),
                Some(GetSymbolHook{callable: PythonArchEvalHooks::eval_init, name: HookName::EvalInit})
            ),
            value: None,
            range: None,
        }];
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Boolean", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_misc"], &["Boolean", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, None);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Integer", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_numeric"], &["Integer", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, None);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Float", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_numeric"], &["Float", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, None);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Monetary", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_numeric"], &["Monetary", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, None);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Char", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_textual"], &["Char", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, None);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Text", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_textual"], &["Text", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, None);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Html", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_textual"], &["Html", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, None);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Date", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_temporal"], &["Date", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, None);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Datetime", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_temporal"], &["Datetime", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, None);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Binary", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_binary"], &["Binary", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, None);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Image", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_binary"], &["Image", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, None);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Selection", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_selection"], &["Selection", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, None);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Reference", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_reference"], &["Reference", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, None);
        PythonArchEvalHooks::inherit_selection_init_args(odoo, symbol);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Json", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_misc"], &["Json", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, None);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Properties", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_properties"], &["Properties", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, None);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["PropertiesDefinition", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_properties"], &["PropertiesDefinition", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, None);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Many2one", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_relational"], &["Many2one", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, Some(oyarn!("Many2one")));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["One2many", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_relational"], &["One2many", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, Some(oyarn!("One2many")));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Many2many", "__init__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_relational"], &["Many2many", "__init__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_field_init_func_level(&mut odoo.symbol_table, symbol, Some(oyarn!("Many2many")));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Many2one", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_relational"], &["Many2one", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_relational(&mut odoo.symbol_table, symbol);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Many2many", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_relational"], &["Many2many", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_relational(&mut odoo.symbol_table, symbol);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Boolean", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_misc"], &["Boolean", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_level(odoo, entry_point, symbol, (&["builtins"], &["bool"]));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Integer", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_numeric"], &["Integer", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_level(odoo, entry_point, symbol, (&["builtins"], &["int"]));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Float", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_numeric"], &["Float", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_level(odoo, entry_point, symbol, (&["builtins"], &["float"]));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Monetary", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_numeric"], &["Monetary", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_level(odoo, entry_point, symbol, (&["builtins"], &["float"]));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Char", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_textual"], &["Char", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_level(odoo, entry_point, symbol, (&["builtins"], &["str"]));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Text", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_textual"], &["Text", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_level(odoo, entry_point, symbol, (&["builtins"], &["str"]));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Html", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_textual"], &["Html", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_level(odoo, entry_point, symbol, (&["markupsafe"], &["Markup"]));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Date", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_temporal"], &["Date", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_level(odoo, entry_point, symbol, (&["datetime"], &["date"]));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Datetime", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_temporal"], &["Datetime", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_level(odoo, entry_point, symbol, (&["datetime"], &["datetime"]));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Binary", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_binary"], &["Binary", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_level(odoo, entry_point, symbol, (&["builtins"], &["bytes"]));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Image", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_binary"], &["Image", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_level(odoo, entry_point, symbol, (&["builtins"], &["bytes"]));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Selection", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_selection"], &["Selection", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_level(odoo, entry_point, symbol, (&["builtins"], &["str"]));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Reference", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_reference"], &["Reference", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_reference(odoo, symbol);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Json", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_misc"], &["Json", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_level(odoo, entry_point, symbol, (&["typing"], &["Any"]));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["Properties", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_properties"], &["Properties", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, entry_point: EntryPointKey, symbol: FunctionKey| {
        // a dict or `False` up to 18.0, a `Property` mapping from 19.0
        let tree: TreeStrSlice<'static> = if odoo.version < (19, 0) {
            (&["typing"], &["Any"])
        } else {
            (&["odoo", "orm", "fields_properties"], &["Property"])
        };
        PythonArchEvalHooks::update_get_eval_func_level(odoo, entry_point, symbol, tree);
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (18, 1), (&["odoo", "fields"], &["PropertiesDefinition", "__get__"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "fields_properties"], &["PropertiesDefinition", "__get__"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::update_get_eval_func_level(odoo, entry_point, symbol, (&["builtins"], &["list"]));
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (19, 0), (&["odoo", "_monkeypatches", "werkzeug_urls"], &["url_decode"])),
                                  ((19, 0), (999, 0), (&["odoo", "_monkeypatches", "werkzeug"], &["url_decode"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::patch_werkzeug_url_function(odoo, symbol, "url_decode");
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (19, 0), (&["odoo", "_monkeypatches", "werkzeug_urls"], &["url_encode"])),
                                  ((19, 0), (999, 0), (&["odoo", "_monkeypatches", "werkzeug"], &["url_encode"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::patch_werkzeug_url_function(odoo, symbol, "url_encode");
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (19, 0), (&["odoo", "_monkeypatches", "werkzeug_urls"], &["url_join"])),
                                  ((19, 0), (999, 0), (&["odoo", "_monkeypatches", "werkzeug"], &["url_join"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::patch_werkzeug_url_function(odoo, symbol, "url_join");
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (19, 0), (&["odoo", "_monkeypatches", "werkzeug_urls"], &["url_parse"])),
                                  ((19, 0), (999, 0), (&["odoo", "_monkeypatches", "werkzeug"], &["url_parse"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::patch_werkzeug_url_function(odoo, symbol, "url_parse");
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (19, 0), (&["odoo", "_monkeypatches", "werkzeug_urls"], &["url_quote"])),
                                  ((19, 0), (999, 0), (&["odoo", "_monkeypatches", "werkzeug"], &["url_quote"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::patch_werkzeug_url_function(odoo, symbol, "url_quote");
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (19, 0), (&["odoo", "_monkeypatches", "werkzeug_urls"], &["url_unquote"])),
                                  ((19, 0), (999, 0), (&["odoo", "_monkeypatches", "werkzeug"], &["url_unquote"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::patch_werkzeug_url_function(odoo, symbol, "url_unquote");
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (19, 0), (&["odoo", "_monkeypatches", "werkzeug_urls"], &["url_quote_plus"])),
                                  ((19, 0), (999, 0), (&["odoo", "_monkeypatches", "werkzeug"], &["url_quote_plus"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::patch_werkzeug_url_function(odoo, symbol, "url_quote_plus");
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (19, 0), (&["odoo", "_monkeypatches", "werkzeug_urls"], &["url_unquote_plus"])),
                                  ((19, 0), (999, 0), (&["odoo", "_monkeypatches", "werkzeug"], &["url_unquote_plus"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::patch_werkzeug_url_function(odoo, symbol, "url_unquote_plus");
    }},
    PythonArchEvalFunctionHook {odoo_entry: true,
                        tree: vec![((0, 0), (19, 0), (&["odoo", "_monkeypatches", "werkzeug_urls"], &["url_unparse"])),
                                  ((19, 0), (999, 0), (&["odoo", "_monkeypatches", "werkzeug"], &["url_unparse"]))],
                        if_exist_only: true,
                        func: |odoo: &mut SyncOdoo, _entry_point: EntryPointKey, symbol: FunctionKey| {
        PythonArchEvalHooks::patch_werkzeug_url_function(odoo, symbol, "url_unparse");
    }},
]});


type PythonArchEvalHookDecorator = fn (session: &mut SessionInfo, func_sym: FunctionKey, arguments: &Arguments) -> Vec<Diag>;

pub struct PythonArchEvalDecoratorHook {
    pub trees: Vec<(Version, Version, TreeStrSlice<'static>)>, //min_version, max_version, tree
    pub func: PythonArchEvalHookDecorator
}

#[allow(non_upper_case_globals)]
static arch_eval_decorator_hooks: LazyLock<Vec<PythonArchEvalDecoratorHook>> = LazyLock::new(|| {vec![
    PythonArchEvalDecoratorHook {trees: vec![((0, 0), (18, 1), (&["odoo", "api"], &["returns"]))], //disappear in 18.1
                        func: |session: &mut SessionInfo, func_sym: FunctionKey, arguments: &Arguments| {
                            PythonArchEvalHooks::handle_api_returns_decorator(session, func_sym, arguments)
    }},
    PythonArchEvalDecoratorHook {trees: vec![((0, 0), (18, 1), (&["odoo", "api"], &["onchange"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "decorators"], &["onchange"]))],
                        func: |session: &mut SessionInfo, func_sym: FunctionKey, arguments: &Arguments| {
                            PythonArchEvalHooks::handle_api_simple_field_decorator(session, func_sym, arguments)
    }},
    PythonArchEvalDecoratorHook {trees: vec![((0, 0), (18, 1), (&["odoo", "api"], &["constrains"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "decorators"], &["constrains"]))],
                        func: |session: &mut SessionInfo, func_sym: FunctionKey, arguments: &Arguments| {
                            PythonArchEvalHooks::handle_api_simple_field_decorator(session, func_sym, arguments)
    }},
    PythonArchEvalDecoratorHook {trees: vec![((0, 0), (18, 1), (&["odoo", "api"], &["depends"])),
                        ((18, 1), (999, 0), (&["odoo", "orm", "decorators"], &["depends"]))],
                        func: |session: &mut SessionInfo, func_sym: FunctionKey, arguments: &Arguments| {
                            PythonArchEvalHooks::handle_api_nested_field_decorator(session, func_sym, arguments)
    }},
]});

/// The decorators that make a `create` take one dict of values: `@api.model` on a `create` gives
/// `model_create_single` up to 18.0 (18.0 `odoo/api.py:430-431`); from 19.0 it gives
/// `model_create_multi` and `model_create_single` is gone. Not known for saas 18.1 to 18.4, where the
/// decorators moved to `odoo/orm/decorators.py`: nothing matches there.
pub(crate) static MODEL_CREATE_SINGLE: &[(Version, Version, TreeStrSlice<'static>)] = &[
    ((0, 0), (18, 1), (&["odoo", "api"], &["model"])),
    ((0, 0), (18, 1), (&["odoo", "api"], &["model_create_single"])),
];
pub struct PythonArchEvalHooks {
}

impl PythonArchEvalHooks {

    pub fn on_file_eval(session: &mut SessionInfo, entry_point: EntryPointKey, symbol: SourceFileKey) {
        let has_main_entry = session.sync_odoo.has_main_entry();
        let mut lazy_tree: Option<Tree> = None;
        let mut lazy_odoo_tree: Option<Tree> = None;
        let name = session.st().name(symbol).clone();
        for hook in arch_eval_file_hooks.iter() {
            if hook.odoo_entry && !has_main_entry {
                continue;
            }
            for (min_version, max_version, hook_tree) in hook.trees.iter() {
                if !name.eq(hook_tree.0.last().unwrap()) {
                    continue; // skip if file name not matched
                }
                if session.sync_odoo.version < *min_version || session.sync_odoo.version >= *max_version {
                    continue; //skip if version not in range
                }
                let file_tree_matches = if hook.odoo_entry {
                    let odoo_tree = lazy_odoo_tree.get_or_insert_with(|| session.sync_odoo.get_main_entry_tree(symbol));
                    odoo_tree.0 == hook_tree.0
                } else {
                    let tree = lazy_tree.get_or_insert_with(|| session.st().get_tree(symbol));
                    tree.0 == hook_tree.0
                };
                if !file_tree_matches {
                    continue;
                }
                // a hook may change the values of names of other files
                session.st_mut().drop_import_closure();
                if hook_tree.1.is_empty() {
                    (hook.func)(session.sync_odoo, entry_point, symbol, symbol.into());
                } else {
                    let sub_symbol = session.st().get_symbol(symbol.into(), (&[], hook_tree.1), u32::MAX);
                    if !sub_symbol.is_empty() {
                        (hook.func)(session.sync_odoo, entry_point, symbol, *sub_symbol.last().unwrap());
                    }
                }
            }
        }
    }

    pub fn on_function_eval(session: &mut SessionInfo, entry_point: EntryPointKey, function: FunctionKey) {
        let symbol_key: SymbolKey = function.into();
        let has_main_entry = session.sync_odoo.has_main_entry();
        let mut lazy_tree: Option<Tree> = None;
        let mut lazy_odoo_tree: Option<Tree> = None;
        let name = session.st().name(symbol_key).clone();
        for hook in arch_eval_function_hooks.iter() {
            if hook.odoo_entry && !has_main_entry {
                continue;
            }
            for (min_version, max_version, hook_tree) in hook.tree.iter() {
                if !name.eq(hook_tree.1.last().unwrap()) {
                    continue; // skip if function name not matched
                }
                if session.sync_odoo.version < *min_version || session.sync_odoo.version >= *max_version {
                    continue; //skip if version not in range
                }
                let tree = if hook.odoo_entry {
                    lazy_odoo_tree.get_or_insert_with(|| session.sync_odoo.get_main_entry_tree(symbol_key))
                } else {
                    lazy_tree.get_or_insert_with(|| session.st().get_tree(symbol_key))
                };
                if tree == hook_tree {
                    // a hook may change the values of names of other files
                    session.st_mut().drop_import_closure();
                    (hook.func)(session.sync_odoo, entry_point, function);
                }
            }
        }
    }

    /// Read function decorators and set evaluations where applicable
    /// - api.returns -> self -> Self, string -> model name if exists + validate
    /// - validates api.depends/onchange/constrains
    pub fn handle_func_decorators(
        session: &mut SessionInfo,
        func_stmt: &StmtFunctionDef,
        func_sym: FunctionKey,
        file: SourceFileKey,
        current_step: BuildSteps,
    ) -> Vec<Diag>{

        let mut diagnostics = vec![];
        for decorator in func_stmt.decorator_list.iter() {
            let (decorator_base, decorator_args) = match &decorator.expression {
                Expr::Call(call_expr) => {
                    (&call_expr.func, &call_expr.arguments)
                },
                _ => {continue;}
            };
            if decorator_args.args.is_empty(){
                continue; // All the decorators we handle have at least one arg for now
            }
            let parent = session.st()[func_sym].parent();
            let mut deps = vec![vec![], vec![], vec![]];
            let (dec_evals, diags) = Evaluation::eval_from_ast(session, decorator_base, parent, &func_stmt.range.start(), false, &mut deps);
            session.st_mut().insert_dependencies(file, &deps, current_step);
            diagnostics.extend(diags);
            let mut followed_evals = vec![];
            for eval in dec_evals {
                followed_evals.extend(SymbolTable::follow_ref(&eval.symbol.get_symbol(session, None, &mut vec![], None), session, None, true, false, None, None));
            }
            for decorator_eval in followed_evals {
                let EvaluationSymbolPtr::WEAK(decorator_eval_sym_weak) = decorator_eval else {
                    continue;
                };
                let Some(dec_sym) = decorator_eval_sym_weak.weak.upgrade(session.st()) else {
                    continue;
                };
                let dec_sym_tree = session.st().get_tree(dec_sym);
                for hook in arch_eval_decorator_hooks.iter() {
                    if Self::matches_trees(session, &dec_sym_tree, &hook.trees) {
                        diagnostics.extend((hook.func)(session, func_sym, decorator_args));
                    }
                }
            }
        }
        diagnostics
    }

    /// Whether `tree`, the tree of a symbol of Odoo itself, is one of `trees` for the version of the session.
    pub(crate) fn matches_trees(session: &mut SessionInfo, tree: &Tree, trees: &[(Version, Version, TreeStrSlice<'static>)]) -> bool {
        let version = session.sync_odoo.version;
        trees.iter().any(|(min_version, max_version, hook_tree)|
            version >= *min_version && version < *max_version
            && tree.0.ends_with_strs(hook_tree.0) && tree.1.ends_with_strs(hook_tree.1))
        && SyncOdoo::is_in_main_entry(session, &tree.0)
    }

    /// Whether a decorator of `func_stmt`, bare (`@api.model`) or called, is a symbol of `trees`. The
    /// decorators are evaluated at the def, in `scope`, the scope of the def: when a file builds its
    /// classes, those of their methods are not applied yet.
    pub(crate) fn is_decorated_with(
        session: &mut SessionInfo,
        func_stmt: &StmtFunctionDef,
        scope: SymbolKey,
        file: SourceFileKey,
        step: BuildSteps,
        trees: &[(Version, Version, TreeStrSlice<'static>)],
    ) -> bool {
        for decorator in func_stmt.decorator_list.iter() {
            let base = match &decorator.expression {
                Expr::Call(call) => call.func.as_ref(),
                expression => expression,
            };
            // a level of dependencies per step up to this one: a deeper one cannot be added at this step
            let mut deps = vec![vec![]; step as usize + 1];
            let (evaluations, _) = Evaluation::eval_from_ast(session, base, scope, &func_stmt.range.start(), false, &mut deps);
            session.st_mut().insert_dependencies(file, &deps, step);
            for evaluation in evaluations {
                let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
                for target in SymbolTable::follow_ref(&ptr, session, None, true, false, None, None) {
                    let EvaluationSymbolPtr::WEAK(weak) = target else { continue };
                    let Some(symbol) = weak.weak.upgrade(session.st()) else { continue };
                    let tree = session.st().get_tree(symbol);
                    if Self::matches_trees(session, &tree, trees) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// The functions the function hooks apply to in this session: the symbol each tree of
    /// `arch_eval_function_hooks` names for the version of the session, with the other definitions of
    /// its name in the same scope (`@overload` stubs, which `on_function_eval` matches by the same tree;
    /// the hooks of `mapped` and `ref` skip the stubs, which keep the evaluations of their annotations).
    pub fn hooked_functions(session: &mut SessionInfo) -> Vec<FunctionKey> {
        let mut functions: Vec<FunctionKey> = vec![];
        let has_main_entry = session.sync_odoo.has_main_entry();
        let Some(odoo_path) = session.sync_odoo.config.odoo_path() else {
            return functions;
        };
        for hook in arch_eval_function_hooks.iter() {
            if hook.odoo_entry && !has_main_entry {
                continue;
            }
            for (min_version, max_version, hook_tree) in hook.tree.iter() {
                if session.sync_odoo.version < *min_version || session.sync_odoo.version >= *max_version {
                    continue;
                }
                for symbol in session.sync_odoo.get_symbol(&odoo_path, *hook_tree, u32::MAX) {
                    if !matches!(symbol, SymbolKey::Function(_)) {
                        continue;
                    }
                    let st = session.st();
                    let name = st.name(symbol).clone();
                    let Some(parent) = st.parent(symbol) else { continue };
                    let Some((_, sections)) = st.iter_symbols(parent).find(|(n, _)| **n == name) else { continue };
                    for key in sections.values().flatten() {
                        if let SymbolKey::Function(function) = *key && !functions.contains(&function) {
                            functions.push(function);
                        }
                    }
                }
            }
        }
        functions
    }

    /// Set the evaluation of a function to a single hook, resolving its symbol at evaluation time.
    fn set_hook_evaluation(odoo: &mut SyncOdoo, symbol: FunctionKey, callable: GetSymbolHookCallable, name: HookName) {
        odoo.symbol_table[symbol].evaluations = vec![Evaluation {
            symbol: EvaluationSymbol::new_with_symbol(Wk::null(),
                Some(true),
                Context::default(),
                Some(GetSymbolHook{callable, name})
            ),
            value: None,
            range: None
        }];
    }

    /// Make the file of `scope` depend on the definitions of `model`, unless it is an orm file
    /// itself, as that would create a self-dependency.
    fn add_model_dependencies_outside_orm(session: &mut SessionInfo, scope: Option<SymbolKey>, model: ModelKey) {
        let Some(scope_file) = scope.and_then(|s| session.st().get_file(s)) else {
            return;
        };
        let is_orm_file = if session.sync_odoo.version < (18, 1) {
            let env_files = session.sync_odoo.get_symbol(session.sync_odoo.config.odoo_path().as_ref().unwrap(), (&["odoo", "api"], &[]), u32::MAX);
            env_files.last().is_some_and(|&env_file| env_file == scope_file)
        } else {
            session.sync_odoo.get_main_entry_tree(scope_file).0.starts_with_strs(&["odoo", "orm"])
        };
        if !is_orm_file {
            session.model_mgr_mut()[model].add_dependent(scope_file);
        }
    }

    /// Resolve a fixed model name to its main class instance at evaluation time, mirroring the
    /// model-index lookup and dependency handling of `eval_env_get_item`. Used by the Environment
    /// attribute hooks (user/company/companies) whose model classes cannot be known when the
    /// Environment file is built.
    fn eval_env_model(session: &mut SessionInfo, model_name: &str, context: Option<&Context>, scope: Option<SymbolKey>) -> Option<EvaluationSymbolPtr>
    {
        let res = Some(EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak::new(Wk::null(), Some(true), false)));
        let Some(model_key) = session.model_mgr().get_model_key(model_name) else {
            return res;
        };
        let model_exists = session.model_mgr()[model_key].has_symbols(session.st());
        if !model_exists {
            return res;
        }
        let from_module = if let Some(ContextValue::MODULE(m)) = context.and_then(|c| c.get(ContextKey::Module)) {
            m.upgrade(session.st())
        } else {
            None
        };
        PythonArchEvalHooks::add_model_dependencies_outside_orm(session, scope, model_key);
        let model = &session.model_mgr()[model_key];
        let mut symbols = model.get_main_symbols(session, from_module);
        if let Some(first_class) = symbols.next() {
            return Some(EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak::new(first_class, Some(true), false)));
        }
        // model exists but not in the current dependencies: retry ignoring the module
        drop(symbols);
        if let Some(first_class) = model.get_main_symbols(session, None).next() {
            return Some(EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak::new(first_class, Some(true), false)));
        }
        res
    }

    pub fn eval_env_user(session: &mut SessionInfo, _evaluation_sym: &EvaluationSymbol, context: Option<&Context>, _diagnostics: &mut Vec<Diag>, scope: Option<SymbolKey>) -> Option<EvaluationSymbolPtr>
    {
        PythonArchEvalHooks::eval_env_model(session, "res.users", context, scope)
    }

    pub fn eval_env_company(session: &mut SessionInfo, _evaluation_sym: &EvaluationSymbol, context: Option<&Context>, _diagnostics: &mut Vec<Diag>, scope: Option<SymbolKey>) -> Option<EvaluationSymbolPtr>
    {
        PythonArchEvalHooks::eval_env_model(session, "res.company", context, scope)
    }

    pub fn eval_env_get_item(session: &mut SessionInfo, _evaluation_sym: &EvaluationSymbol, context: Option<&Context>, diagnostics: &mut Vec<Diag>, scope: Option<SymbolKey>) -> Option<EvaluationSymbolPtr>
    {
        let res = Some(EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak::new(Wk::null(), Some(true), false)));
        let Some(context) = context else {
            return res
        };
        let in_validation = context.get(ContextKey::IsInValidation).unwrap_or(&ContextValue::BOOLEAN(false)).as_bool();
        let Some(ContextValue::STRING(s)) = context.get(ContextKey::Args) else {
            return res
        };

        let has_class_in_parents = scope.as_ref().map(|&scope| session.st().get_in_parents(scope, &[SymType::CLASS], true).is_some()).unwrap_or(false);
        if let Some(model_key) = session.model_mgr().get_model_key(s)
            && session.model_mgr()[model_key].has_symbols(session.st())
        {
            let module = context.get(ContextKey::Module);
            let from_module = if let Some(ContextValue::MODULE(m)) = module {
                m.upgrade(session.st())
            } else {
                None
            };
            PythonArchEvalHooks::add_model_dependencies_outside_orm(session, scope, model_key);
            let model = &session.model_mgr()[model_key];
            let mut symbols = model.get_main_symbols(session, from_module);
            if let Some(first_class) = symbols.next() {
                return Some(EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak::new(first_class, Some(true), false)));
            }
            drop(symbols);
            if in_validation && has_class_in_parents //we don't want to show error for functions outside of a model body
                // declared by a module that is not loaded: it is loaded, and this file validated again
                && !scope.and_then(|scope| session.st().get_file(scope))
                    .is_some_and(|file| SyncOdoo::defer_to_unloaded(session, Unloaded::Model(s), file, BuildSteps::ARCH_EVAL)) {
                let model = &session.model_mgr()[model_key];
                if from_module.is_some() {
                    //retry without from_module to see if model exists elsewhere
                    let symbols = model.get_main_symbols(session, None).collect::<Vec<_>>();
                    if symbols.is_empty() {
                        // Model exists, but has no main symbols
                        let range = context.get(ContextKey::Range).unwrap().as_text_range();
                        diagnostics.extend(create_diag(session, DiagnosticCode::OLS03005, &[], range));
                    } else {
                        // Model exists but not in dependencies
                        let valid_modules: Vec<OYarn> = symbols.iter().map(|&s| match session.st().find_module(s) {
                            Some(sym) => session.st().name(sym).clone(),
                            None => Sy!("Unknown")
                        }).collect();
                        let range = context.get(ContextKey::Range).unwrap().as_text_range();
                        // in the tests of the module, behind a check that a module declaring it is installed
                        let guarded = match (scope.and_then(|scope| session.st().get_file(scope)), from_module) {
                            (Some(file), Some(from_module)) => valid_modules.iter()
                                .any(|module| crate::core::test_guards::is_guarded(session, file, from_module, range.start(), module, s, crate::core::test_guards::Failure::KeyError)),
                            _ => false,
                        };
                        if !guarded {
                            diagnostics.extend(create_diag(session, DiagnosticCode::OLS03001, &[&format!("{:?}", valid_modules)], range));
                        }
                    }
                } else {
                    // Model exists, but has no main symbols
                    let range = context.get(ContextKey::Range).unwrap().as_text_range();
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS03005, &[], range));
                }
            }
        } else if in_validation && has_class_in_parents {
            let Some(file_symbol) = scope.and_then(|scope| session.st().get_file(scope)) else {
              return res
            };
            // Model Unknown, unless declared by a module that is not loaded: loaded, then validated again
            let range = context.get(ContextKey::Range).unwrap().as_text_range();
            // behind a check of a module or a model the server knows nowhere (Enterprise)
            let from_module = match context.get(ContextKey::Module) {
                Some(ContextValue::MODULE(m)) => m.upgrade(session.st()),
                _ => None,
            };
            let behind_unknown = from_module.is_some_and(|from_module| crate::core::test_guards::is_guarded_by_unknown(session, file_symbol, from_module, range.start(), s, crate::core::test_guards::Failure::KeyError));
            if !SyncOdoo::defer_to_unloaded(session, Unloaded::Model(s), file_symbol, BuildSteps::ARCH_EVAL) && !crate::core::odoo::is_unlisted_model(session, s) && !behind_unknown {
                let models: Vec<String> = session.model_mgr().iter_models().map(|(name, _)| name.to_string()).collect();
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS03002, &[], range).map(|d| d.with_suggestions(s, models)));
            }
            SymbolTable::add_not_found_model(session, file_symbol, Sy!(s.clone()), BuildSteps::VALIDATION);
        } else if in_validation && !matches!(context.get(ContextKey::Module), Some(ContextValue::MODULE(_)))
            && let Some(file_symbol) = scope.and_then(|scope| session.st().get_file(scope)) {
            // a file of no module (a script): "all" resolves the model there too, so its module is
            // loaded (no diagnostic, as with "all" outside a class)
            SyncOdoo::defer_to_unloaded(session, Unloaded::Model(s), file_symbol, BuildSteps::ARCH_EVAL);
        }
        res
    }

    pub fn eval_registry_get_item(session: &mut SessionInfo, evaluation_sym: &EvaluationSymbol, context: Option<&Context>, diagnostics: &mut Vec<Diag>, scope: Option<SymbolKey>) -> Option<EvaluationSymbolPtr>
    {
        let mut result = PythonArchEvalHooks::eval_env_get_item(session, evaluation_sym, context, diagnostics, scope);
        if let EvaluationSymbolPtr::WEAK(weak) = result.as_mut().unwrap() {
            weak.instance = Some(false);
        }
        result
    }

    /// The value of a field read on a record. Read on the class (`ContextKey::ParentInstance` is
    /// `false`), `__get__` gives the field itself: `follow_ref` stops on the descriptor before
    /// calling this hook (`next_refs_class`), so here there is no value to give.
    fn eval_get(_session: &mut SessionInfo, evaluation_sym: &EvaluationSymbol, context: Option<&Context>, _diagnostics: &mut Vec<Diag>, _scope: Option<SymbolKey>) -> Option<EvaluationSymbolPtr>
    {
        if let Some(context) = context
            && let Some(ContextValue::BOOLEAN(false)) = context.get(ContextKey::ParentInstance)
        {
            return None;
        }
        Some(EvaluationSymbolPtr::WEAK(evaluation_sym.get_weak().clone()))
    }

    fn patch_werkzeug_url_function(odoo: &mut SyncOdoo, function: FunctionKey, name: &str) {
        let file = odoo.symbol_table.get_file(function.into()).unwrap();
        let file_path = odoo.symbol_table.path(file).to_string();
        let werkzeug_target = odoo.get_symbol(&file_path, (&["werkzeug", "urls"], &[name]), u32::MAX);
        if let Some(&werkzeug_target) = werkzeug_target.first()
        && let SymbolKey::Variable(v) = werkzeug_target { //if not variable, no need to patch it: installed werkzeug already provides it
            odoo.symbol_table[v].evaluations = vec![
                Evaluation::eval_from_symbol(&odoo.symbol_table, function, Some(false))
            ];
        }
    }

    fn update_get_eval_func_level(odoo: &mut SyncOdoo, entry_point: EntryPointKey, function: FunctionKey, tree: TreeStrSlice<'static>) {
        let return_sym = odoo.get_symbol(odoo.config.odoo_path().as_ref().unwrap(), tree, u32::MAX);
        let Some(&return_sym) = return_sym.last() else {
            let file = odoo.symbol_table.get_file(function.into()).unwrap();
            odoo.symbol_table.not_found_paths_mut(file).push((BuildSteps::ARCH_EVAL, Tree::from(tree).flatten()));
            odoo.entry_point_mgr[entry_point].not_found_symbols.insert(file);
            return;
        };
        odoo.symbol_table[function].evaluations = vec![Evaluation {
            symbol: EvaluationSymbol::new_with_symbol(
                return_sym.into(),
                Some(true),
                Context::default(),
                Some(GetSymbolHook{callable: PythonArchEvalHooks::eval_get, name: HookName::EvalGet})
            ),
            value: None,
            range: None
        }];
        Self::copy_field_get_args(odoo, function);
    }

    /// The parameters of `Field.__get__`, for the `__get__` of a field class that the hooks replace.
    fn copy_field_get_args(odoo: &mut SyncOdoo, function: FunctionKey) {
        let field_get_tree: TreeStrSlice = if odoo.version < (18, 1) {
            (&["odoo", "fields"], &["Field", "__get__"])
        } else {
            (&["odoo", "orm", "fields"], &["Field", "__get__"])
        };
        let Some(SymbolKey::Function(field_get)) = odoo.get_symbol(odoo.config.odoo_path().as_ref().unwrap(), field_get_tree, u32::MAX).first().copied()
        else {
            return;
        };
        let field_get_args = odoo.symbol_table[field_get].args.clone();
        odoo.symbol_table[function].args = field_get_args;
    }

    /// `Reference.__get__`: a record of models the declarations of the field name, of any other model (`BaseModel`),
    /// or `None`. `SymbolTable::next_refs_class` gives these values (`reference_values`) for a field read on a
    /// record; without the field the value is the base, a `BaseModel` record.
    fn update_get_eval_reference(odoo: &mut SyncOdoo, function: FunctionKey) {
        let Some(base_model) = get_base_model_symbol(odoo) else {
            return;
        };
        odoo.symbol_table[function].evaluations = vec![Evaluation {
            symbol: EvaluationSymbol::new_with_symbol(
                base_model.into(),
                Some(true),
                Context::default(),
                Some(GetSymbolHook{callable: PythonArchEvalHooks::eval_reference, name: HookName::EvalReference})
            ),
            value: None,
            range: None
        }];
        Self::copy_field_get_args(odoo, function);
    }

    /// Without the field at hand: the base, a `BaseModel` record (see `update_get_eval_reference`).
    fn eval_reference(_session: &mut SessionInfo, _evaluation_sym: &EvaluationSymbol, _context: Option<&Context>, _diagnostics: &mut Vec<Diag>, _scope: Option<SymbolKey>) -> Option<EvaluationSymbolPtr> {
        None
    }

    /// The values of a `Reference` field read on a record (`context`: that of the field, see
    /// `SymbolTable::next_refs_class`): records of the models its declarations visible from the module name
    /// (`ContextKey::ReferenceModels`), then any other model (`BaseModel`: `selection_add` of other modules, values
    /// written without a check), then `None` (an empty value). A declaration whose models cannot be read leaves only
    /// `BaseModel` and `None`. The alternatives are closed (`generics::union_of`).
    pub fn reference_values(session: &mut SessionInfo, context: &Context) -> Vec<EvaluationSymbolPtr> {
        let mut alternatives = vec![];
        let field_parent = match context.get(ContextKey::FieldParent) {
            Some(ContextValue::SYMBOL(weak)) => weak.upgrade(session.st()),
            _ => None,
        };
        let from_module = match context.get(ContextKey::Module) {
            Some(ContextValue::MODULE(module)) => module.upgrade(session.st()),
            _ => None,
        }.or_else(|| field_parent.and_then(|parent| session.st().find_module(parent)));
        if let (Some(parent), Some(ContextValue::STRING(field_name))) = (field_parent, context.get(ContextKey::FieldName)) {
            let mut walker = crate::core::evaluation_utils::DeepFieldEvalWalker::new(parent, from_module);
            // the most derived first: the base declaration (`selection`) and its `selection_add` in the order of Odoo
            let mut declarations = walker.get_model_fields(session, parent, field_name);
            declarations.reverse();
            let mut names: Vec<String> = vec![];
            let mut open = false;
            'declarations: for declaration in declarations {
                let SymbolKey::Variable(variable) = declaration else { continue };
                for evaluation in session.st()[variable].evaluations.iter() {
                    let ptr = evaluation.symbol.get_symbol_ptr();
                    if !ptr.has_weak() {
                        continue;
                    }
                    match ptr.get_weak().context.get(ContextKey::ReferenceModels) {
                        Some(ContextValue::STRING(models)) if models.as_str() == "*" => {
                            open = true;
                            break 'declarations;
                        }
                        Some(ContextValue::STRING(models)) => {
                            for model in models.split(',').filter(|model| !model.is_empty()) {
                                if !names.iter().any(|known| known == model) {
                                    names.push(model.to_string());
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            if !open {
                for name in &names {
                    let Some(model) = session.model_mgr().get_model_key(name) else { continue };
                    if let Some(main) = session.model_mgr()[model].get_main_symbols(session, from_module).next() {
                        alternatives.push(EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak { weak: main.into(), context: Context::default(), instance: Some(true), is_super: false }));
                    }
                }
            }
        }
        if let Some(base_model) = get_base_model_symbol(session.sync_odoo) {
            alternatives.push(EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak { weak: base_model.into(), context: Context::default(), instance: Some(true), is_super: false }));
        }
        alternatives.push(EvaluationSymbolPtr::NONE);
        crate::core::generics::union_of(session, alternatives)
    }

    /// Copy the parameters of `Selection.__init__` to the `__init__` the arch builder hooks add to `Reference`.
    /// In Odoo, `Reference` inherits them, but the added `__init__` hides them.
    /// Skipped if `Reference.__init__` already has parameters.
    fn inherit_selection_init_args(odoo: &mut SyncOdoo, function: FunctionKey) {
        if !odoo.symbol_table[function].args.is_empty() {
            return;
        }
        let selection_init_tree: TreeStrSlice = if odoo.version < (18, 1) {
            (&["odoo", "fields"], &["Selection", "__init__"])
        } else {
            (
                &["odoo", "orm", "fields_selection"],
                &["Selection", "__init__"],
            )
        };
        let Some(SymbolKey::Function(selection_init)) = odoo
            .get_symbol(
                odoo.config.odoo_path().as_ref().unwrap(),
                selection_init_tree,
                u32::MAX,
            )
            .first()
            .copied()
        else {
            return;
        };
        let selection_init_args = odoo.symbol_table[selection_init].args.clone();
        odoo.symbol_table[function].args = selection_init_args;
    }

    fn update_field_init_func_level(symbol_table: &mut SymbolTable, function: FunctionKey, relational: Option<OYarn>) {
        let Some(class_sym) = symbol_table.get_in_parents(function.into(), &[SymType::CLASS], true) else {
            return;
        };
        symbol_table[function].evaluations = vec![Evaluation {
            symbol: EvaluationSymbol::new_with_symbol(
                Wk::from(class_sym), //use the weak to keep reference to the class for the hook.
                Some(true),
                Context::default(),
                Some(match relational {
                    Some(oyarn) if oyarn == oyarn!("One2many") => GetSymbolHook{callable: PythonArchEvalHooks::eval_init_relational_one2many, name: HookName::EvalInitRelationalOne2many},
                    Some(_) => GetSymbolHook{callable: PythonArchEvalHooks::eval_init_relational, name: HookName::EvalInitRelational},
                    None => GetSymbolHook{callable: PythonArchEvalHooks::eval_init, name: HookName::EvalInit},
                })
            ),
            value: None,
            range: None,
        }];
    }

    fn eval_relational_with_related(session: &mut SessionInfo, related_field: &ContextValue, context: &Context) -> Option<EvaluationSymbolPtr>{
        let Some(ContextValue::SYMBOL(class_sym_weak)) = context.get(ContextKey::FieldParent) else {return None};
        let Some(SymbolKey::Class(class_sym)) = class_sym_weak.upgrade(session.st()) else {return None};
        let related_field_name = related_field.as_str();
        let from_module = session.st().find_module(class_sym);
        let syms = PythonArchEval::get_nested_sub_field(session, related_field_name, class_sym, from_module);
        if let Some(&symbol) = syms.first() {
            return Some(EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak{weak: symbol.into(), context: Context::default(), instance: Some(true), is_super: false}))
        }
        None
    }

    fn eval_relational_with_comodel(session: &mut SessionInfo, comodel: &ContextValue, context: &Context, scope: Option<SymbolKey>) -> Option<EvaluationSymbolPtr>{
        let comodel = comodel.as_str();
        let maybe_comodel = session.model_mgr().get_model_key(comodel);
        if let Some(comodel_key) = maybe_comodel {
            // Add dependency
            if let Some(scope) = scope.and_then(|s| session.st().get_file(s)) {
                session.model_mgr_mut()[comodel_key].add_dependent(scope);
            }
            let module = context.get(ContextKey::Module);
            let mut from_module = None;
            if let Some(ContextValue::MODULE(m)) = module
                && let Some(m) = m.upgrade(session.st())
            {
                from_module = Some(m);
            }
            let mut main_symbol = session.model_mgr()[comodel_key].get_main_symbols(session, from_module);
            if let Some(key) = main_symbol.next() {
                return Some(EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak{weak: key.into(), context: Context::default(), instance: Some(true), is_super: false}))
            }
        }
        Some(EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak{weak: Wk::null(), context: Context::default(), instance: Some(true), is_super: false}))
    }

    fn eval_relational(session: &mut SessionInfo, _evaluation_sym: &EvaluationSymbol, context: Option<&Context>, _diagnostics: &mut Vec<Diag>, scope: Option<SymbolKey>) -> Option<EvaluationSymbolPtr>
    {
        let context = context?;
        if let Some(comodel) = context.get(ContextKey::ComodelName) {
            return PythonArchEvalHooks::eval_relational_with_comodel(session, comodel, context, scope);
        }
        if let Some(related_field) = context.get(ContextKey::Related) {
            return PythonArchEvalHooks::eval_relational_with_related(session, related_field, context);
        }
        PythonArchEvalHooks::eval_relational_of_other_declaration(session, context, scope)
    }

    /// `parent_id = fields.Many2one(tracking=3)` names no comodel: the records are those of another declaration of the
    /// field in the model, found by name (`ContextKey::FieldName`).
    fn eval_relational_of_other_declaration(session: &mut SessionInfo, context: &Context, scope: Option<SymbolKey>) -> Option<EvaluationSymbolPtr> {
        let Some(ContextValue::SYMBOL(parent)) = context.get(ContextKey::FieldParent) else { return None };
        let Some(ContextValue::STRING(field_name)) = context.get(ContextKey::FieldName) else { return None };
        let parent = parent.upgrade(session.st())?;
        let from_module = match context.get(ContextKey::Module) {
            Some(ContextValue::MODULE(module)) => module.upgrade(session.st()),
            _ => None,
        }.or_else(|| session.st().find_module(parent));
        let mut walker = crate::core::evaluation_utils::DeepFieldEvalWalker::new(parent, from_module);
        for declaration in walker.get_model_fields(session, parent, field_name) {
            let SymbolKey::Variable(variable) = declaration else { continue };
            let other = session.st()[variable].evaluations.iter()
                .map(|evaluation| evaluation.symbol.get_symbol_ptr())
                .filter(|ptr| ptr.has_weak())
                .map(|ptr| ptr.get_weak().context.clone())
                .find(|other| other.get(ContextKey::ComodelName).is_some() || other.get(ContextKey::Related).is_some());
            let Some(other) = other else { continue };
            if let Some(comodel) = other.get(ContextKey::ComodelName) {
                return PythonArchEvalHooks::eval_relational_with_comodel(session, comodel, context, scope);
            }
            if let Some(related_field) = other.get(ContextKey::Related) {
                return PythonArchEvalHooks::eval_relational_with_related(session, related_field, &other);
            }
        }
        None
    }

    fn update_get_eval_func_relational(symbol_table: &mut SymbolTable, get_symbol: FunctionKey) {
        symbol_table[get_symbol].evaluations = vec![Evaluation {
            symbol: EvaluationSymbol::new_with_symbol(
                Wk::null(),
                Some(true),
                Context::default(),
                Some(GetSymbolHook{callable: PythonArchEvalHooks::eval_relational, name: HookName::EvalRelational})
            ),
            value: None,
            range: None,
        }];
    }

    fn find_special_arguments<'a>(parameters: &'a Arguments, arg_name: &str) -> Option<(&'a Expr, TextRange)> {
        parameters.keywords.iter().find_map(|keyword| {
            keyword.arg
                .as_ref().filter(|kw_arg| kw_arg.id == arg_name)
                .map(|_| (&keyword.value, keyword.range()))
        })
    }

    /// The models of one `Reference` declaration (`ContextKey::ReferenceModels`): the names of the 2-tuples of
    /// `selection` (first positional or keyword) and `selection_add`, joined by ','; `*` with `related`, `**` or a
    /// selection that is not a literal list of pairs (a method, a lambda, a name); `None` when none is given.
    /// 1-tuples of `selection_add` only reorder, and are skipped.
    fn reference_models(parameters: &Arguments) -> Option<String> {
        if parameters.keywords.iter().any(|keyword| keyword.arg.is_none()) || parameters.find_keyword("related").is_some() {
            return Some("*".to_string());
        }
        let selections: Vec<&Expr> = parameters.args.first().into_iter()
            .chain(["selection", "selection_add"].into_iter().filter_map(|name| parameters.find_keyword(name).map(|keyword| &keyword.value)))
            .collect();
        if selections.is_empty() {
            return None;
        }
        let mut models: Vec<String> = vec![];
        for selection in selections {
            let Expr::List(list) = selection else { return Some("*".to_string()) };
            for item in list.elts.iter() {
                let elts = match item {
                    Expr::Tuple(tuple) => &tuple.elts,
                    Expr::List(pair) => &pair.elts,
                    _ => return Some("*".to_string()),
                };
                match elts.as_slice() {
                    [_] => {}
                    [Expr::StringLiteral(name), _] => {
                        let name = name.value.to_str().to_string();
                        if !models.contains(&name) {
                            models.push(name);
                        }
                    }
                    _ => return Some("*".to_string()),
                }
            }
        }
        Some(models.join(","))
    }

    /// Whether the arguments of a field surely leave it a column: a computed or related field has one only
    /// with `store=True`, a sparse one never, nor does a company dependent one before 18.0. What else is
    /// given `inverse` or `company_dependent` needs `store=True` too, and `**` may give anything.
    fn surely_has_column(parameters: &Arguments, version: OdooVersion) -> bool {
        let given = |name: &str| parameters.find_keyword(name).is_some();
        if parameters.keywords.iter().any(|keyword| keyword.arg.is_none())
            || given("sparse")
            || (version < (18, 0) && given("company_dependent"))
        {
            return false;
        }
        match parameters.find_keyword("store") {
            Some(store) => matches!(&store.value, Expr::BooleanLiteral(boolean) if boolean.value),
            None => !["compute", "inverse", "related", "company_dependent"].into_iter().any(given),
        }
    }

    fn eval_init_common(session: &mut SessionInfo, evaluation_sym: &EvaluationSymbol, maybe_context: Option<&Context>, _diagnostics: &mut Vec<Diag>, file_symbol: Option<SymbolKey>, relational: bool, one2many: bool) -> Option<EvaluationSymbolPtr>
    {
        let context = maybe_context?;

        let parameters = context.get(ContextKey::Parameters).map(|ps| ps.as_arguments())?;

        let parent = session.st().get_scope_symbol(
            file_symbol.unwrap(),
            context.get(ContextKey::Range).unwrap().as_text_range().start().to_u32(),
            false
        );
        let mut result_context = Context::default();

        let mut contexts_to_add = HashMap::default();
        if relational {
            if let Some(first_param) = parameters.args.first() {
                contexts_to_add.insert(ContextKey::ComodelName, (first_param, first_param.range(), "str", ContextKey::ComodelNameArgRange));
            }
            if one2many
                && let Some(second_param) = parameters.args.get(1) {
                    contexts_to_add.insert(ContextKey::InverseName, (second_param, second_param.range(), "str", ContextKey::InverseNameArgRange));
                }
        }
        let field_class = evaluation_sym.get_weak().weak.upgrade(session.st());
        let selection_field = field_class.is_some_and(|class| SymbolTable::is_specific_field_class(session, class, &["Selection", "Reference"]));
        let reference_field = field_class.is_some_and(|class| SymbolTable::is_specific_field_class(session, class, &["Reference"]));
        if selection_field && let Some(first_param) = parameters.args.first() {
            contexts_to_add.insert(ContextKey::Selection, (first_param, first_param.range(), "str", ContextKey::SelectionArgRange));
        }

        // Keyword Arguments for fields that we would like to keep in the context
        let mut context_arguments = vec![
            ("comodel_name", "str", ContextKey::ComodelName, ContextKey::ComodelNameArgRange),
            ("related", "str", ContextKey::Related, ContextKey::RelatedArgRange),
            ("groups", "str", ContextKey::Groups, ContextKey::GroupsArgRange),
            ("compute", "str", ContextKey::Compute, ContextKey::ComputeArgRange),
            ("inverse", "str", ContextKey::Inverse, ContextKey::InverseArgRange),
            ("search", "str", ContextKey::Search, ContextKey::SearchArgRange),
            ("group_expand", "str", ContextKey::GroupExpand, ContextKey::GroupExpandArgRange),
            ("inverse_name", "str", ContextKey::InverseName, ContextKey::InverseNameArgRange),
            ("delegate", "bool", ContextKey::Delegate, ContextKey::EMPTY), // No arg range
            ("required", "bool", ContextKey::Required, ContextKey::EMPTY),
            ("default", "bool", ContextKey::Default, ContextKey::EMPTY),
        ];
        // only the selection fields accept a selection
        if selection_field {
            context_arguments.push((
                "selection",
                "str",
                ContextKey::Selection,
                ContextKey::SelectionArgRange,
            ));
        }
        // fields only accept compute_sql from 19.1 on
        if session.sync_odoo.version >= (19, 1) {
            context_arguments.push(("compute_sql", "str", ContextKey::ComputeSql, ContextKey::ComputeSqlArgRange));
        }
        // fields only accept init_storage from 20.0 on
        if session.sync_odoo.version >= (20, 0) {
            context_arguments.push(("init_storage", "str", ContextKey::InitStorage, ContextKey::InitStorageArgRange));
        }
        contexts_to_add.extend(
            context_arguments.into_iter()
            .filter_map(|(arg_name_str, only_str, arg_name_key, arg_range_key)|
                PythonArchEvalHooks::find_special_arguments(&parameters, arg_name_str)
                .map(|(field_name_expr, arg_range)| (arg_name_key, (field_name_expr, arg_range, only_str, arg_range_key)))
            )
        );

        for (arg_name, (field_name_expr, arg_range, bool_or_str, arg_range_key)) in contexts_to_add {
            match bool_or_str {
                "str" => if let Some(related_string) = Evaluation::expr_to_str(session, field_name_expr, parent, &parameters.range.start(), false, &mut vec![]).0 {
                    result_context.insert(arg_name, ContextValue::STRING(related_string.to_string()));
                    result_context.insert(arg_range_key, ContextValue::RANGE(arg_range));
                },
                "bool" => {
                    let maybe_boolean = Evaluation::expr_to_bool(session, field_name_expr, parent, &parameters.range.start(), false, &mut vec![]).0;
                    if let Some(boolean) = maybe_boolean {
                        result_context.insert(arg_name, ContextValue::BOOLEAN(boolean));
                    }
                    if arg_name == ContextKey::Default {
                        result_context.insert(ContextKey::Default, ContextValue::BOOLEAN(true)); //set to True as the value is not really useful for now, but we want the key in context if one default is set
                    }
                },
                _ => {}
            }
        }

        if reference_field && let Some(models) = PythonArchEvalHooks::reference_models(&parameters) {
            result_context.insert(ContextKey::ReferenceModels, ContextValue::STRING(models));
        }
        if selection_field && !reference_field
            && let Some((values, source)) = crate::core::python_validator::declared_values(session, &parameters, parent)
        {
            result_context.insert(ContextKey::SelectionValues, ContextValue::STRING(values));
            if let Some(source) = source {
                result_context.insert(ContextKey::SelectionSource, ContextValue::SYMBOL(SymbolKey::from(source).into()));
            }
        }
        result_context.insert(ContextKey::FieldParent, ContextValue::SYMBOL(parent.into()));
        if !PythonArchEvalHooks::surely_has_column(&parameters, session.sync_odoo.version) {
            result_context.insert(ContextKey::ColumnUnsure, ContextValue::BOOLEAN(true));
        }
        let weak_eval = match context.get(ContextKey::ConstructingClass) {
            Some(ContextValue::SYMBOL(weak)) if !weak.is_expired(session.st()) => *weak,
            _ => evaluation_sym.get_weak().weak,
        };
        Some(EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak {
            weak: weak_eval,
            context: result_context,
            instance: Some(true),
            is_super: false
        }))
    }

    fn eval_init(session: &mut SessionInfo, evaluation_sym: &EvaluationSymbol, maybe_context: Option<&Context>, diagnostics: &mut Vec<Diag>, file_symbol: Option<SymbolKey>) -> Option<EvaluationSymbolPtr> {
        PythonArchEvalHooks::eval_init_common(session, evaluation_sym, maybe_context, diagnostics, file_symbol, false, false)
    }

    fn eval_init_relational(session: &mut SessionInfo, evaluation_sym: &EvaluationSymbol, maybe_context: Option<&Context>, diagnostics: &mut Vec<Diag>, file_symbol: Option<SymbolKey>) -> Option<EvaluationSymbolPtr> {
        PythonArchEvalHooks::eval_init_common(session, evaluation_sym, maybe_context, diagnostics, file_symbol, true, false)
    }

    fn eval_init_relational_one2many(session: &mut SessionInfo, evaluation_sym: &EvaluationSymbol, maybe_context: Option<&Context>, diagnostics: &mut Vec<Diag>, file_symbol: Option<SymbolKey>) -> Option<EvaluationSymbolPtr> {
        PythonArchEvalHooks::eval_init_common(session, evaluation_sym, maybe_context, diagnostics, file_symbol, true, true)
    }

    /// For @api.returns decorator, which can take a string or self
    /// - self: self
    /// - string: model name if exists + validate
    ///   Adds evaluation to the function symbol
    ///   Returns a vector of diagnostics if the model is not found or not in the dependencies of the module
    fn handle_api_returns_decorator(session: &mut SessionInfo, func_sym: FunctionKey, arguments: &Arguments) -> Vec<Diag>{
        let mut diagnostics = vec![];
        let Some(Expr::StringLiteral(expr)) = arguments.args.first() else {return diagnostics};
        let returns_str = expr.value.to_str();
        if returns_str == "self" {
            if let Some(base) = session.st().get_in_parents(func_sym.into(), &[SymType::CLASS], true) {
                let is_class_method = session.st()[func_sym].is_class_method;
                session.st_mut()[func_sym].evaluations = vec![Evaluation::new_self(base, Some(!is_class_method))];
            }
            return diagnostics;
        }
        let Some(model) = session.model_mgr().get_model_key(returns_str) else {
            if !session.st().get_file(func_sym.into())
                .is_some_and(|file| SyncOdoo::defer_to_unloaded(session, Unloaded::Model(returns_str), file, BuildSteps::ARCH_EVAL))
                && !crate::core::odoo::is_unlisted_model(session, returns_str) {
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS03002, &[], expr.range()));
            }
            return diagnostics;
        };
        let Some(main_model_sym) = session.model_mgr()[model]
            .get_main_symbols(session, session.st().find_module(func_sym))
            .next()
        else {
            diagnostics.extend(create_diag(session, DiagnosticCode::OLS03001, &[], expr.range()));
            return diagnostics
        };
        session.st_mut()[func_sym].evaluations = vec![Evaluation::eval_from_symbol(session.st(), main_model_sym, Some(true))];
        diagnostics
    }

    /// For @api.constrains and @api.onchange, both can only take a simple field name
    fn handle_api_simple_field_decorator(session: &mut SessionInfo, func_sym: FunctionKey, arguments: &Arguments) -> Vec<Diag>{
        let mut diagnostics = vec![];
        let from_module = session.st().find_module(func_sym);

        let Some(class_sym) = session.st().get_in_parents(func_sym.into(), &[SymType::CLASS], true) else {
            return diagnostics;
        };

        let class_key = class_sym.unwrap_class_key();
        let Some(model_name) = session.st()[class_key]._model.as_ref().map(|model| &model.name).cloned() else {
            return diagnostics;
        };

        for arg in arguments.args.iter() {
            let Expr::StringLiteral(expr) = arg else {return diagnostics};
            let field_name = expr.value.to_str();
            let (syms, _) = SymbolTable::get_member_symbol(session, class_sym, field_name, from_module, false, true, false, true, false);
            if syms.is_empty() && !crate::core::odoo::may_be_added_field(session, class_sym, field_name) {
                let fields: Vec<String> = SymbolTable::all_fields(class_sym, session, from_module).into_keys().map(|f| f.to_string()).collect();
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS03014, &[field_name, &model_name], expr.range()).map(|d| d.with_suggestions(field_name, fields)));
            }
        }
        diagnostics
    }

    /// For @api.depends, which can take a nested simple field name
    fn handle_api_nested_field_decorator(session: &mut SessionInfo, func_sym: FunctionKey, arguments: &Arguments) -> Vec<Diag>{
        let mut diagnostics = vec![];
        let from_module = session.st().find_module(func_sym);

        let Some(class_sym) = session.st().get_in_parents(func_sym.into(), &[SymType::CLASS], true) else {
            return diagnostics;
        };

        let class_key = class_sym.unwrap_class_key();
        let Some(model_name) = session.st()[class_key]._model.as_ref().map(|model| &model.name).cloned() else {
            return diagnostics;
        };

        for arg in arguments.args.iter() {
            let Expr::StringLiteral(expr) = arg else {return diagnostics};
            let field_name = expr.value.to_str();
            let syms = PythonArchEval::get_nested_sub_field(session, field_name, class_key, from_module);
            if syms.is_empty() && !crate::core::odoo::path_has_added_field(session, class_key, field_name, from_module)
                && !crate::core::odoo::is_field_of_some_model(session, class_key.into(), field_name.split('.').next().unwrap_or_default()) {
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS03014, &[field_name, &model_name], expr.range()));
            }
        }
        diagnostics
    }

    fn eval_env_ref(session: &mut SessionInfo, _evaluation_sym: &EvaluationSymbol, context: Option<&Context>, diagnostics: &mut Vec<Diag>, scope: Option<SymbolKey>) -> Option<EvaluationSymbolPtr> {
        let context = context?;
        let in_validation = context.get(ContextKey::IsInValidation).unwrap_or(&ContextValue::BOOLEAN(false)).as_bool();
        let parameters = context.get(ContextKey::Parameters).map(|ps| ps.as_arguments())?;
        if parameters.args.is_empty() {
            return None; // No arguments to process
        }
        if !parameters.args[0].is_string_literal_expr() {
            return None;
        }
        // with raise_if_not_found=False a missing xml_id is expected: the type, but no diagnostic
        let report = in_validation && !parameters.find_argument_value("raise_if_not_found", 1)
            .and_then(Expr::as_boolean_literal_expr).is_some_and(|literal| !literal.value);
        let xml_id_expr = parameters.args[0].as_string_literal_expr().unwrap();
        let xml_id_str = xml_id_expr.value.to_str();
        let mut xml_id_split = xml_id_str.split('.');
        let module_name = xml_id_split.next().unwrap();
        let xml_id = xml_id_split.collect::<Vec<&str>>().join(".");
        if report && xml_id.contains(".") { // invalid xml_id format, should not contain any dots, i.e. module.xml_id
            diagnostics.extend(create_diag(session, DiagnosticCode::OLS05051, &[], xml_id_expr.range()));
        }
        let module = session.sync_odoo.modules.get(module_name);
        if module.is_none() {
            // a module of the addons paths that is not loaded: loaded, then this file validated again
            let behind_unknown = match (context.get(ContextKey::Module), scope.and_then(|scope| session.st().get_file(scope))) {
                (Some(ContextValue::MODULE(m)), Some(file)) => m.upgrade(session.st()).is_some_and(|from_module|
                    crate::core::test_guards::is_guarded_by_unknown(session, file, from_module, xml_id_expr.range().start(), xml_id_str, crate::core::test_guards::Failure::ValueError)),
                _ => false,
            };
            if report && !behind_unknown && !crate::core::odoo::is_data_pseudo_module(module_name) && !scope.and_then(|scope| session.st().get_file(scope))
                .is_some_and(|file| SyncOdoo::defer_to_unloaded(session, Unloaded::Module(module_name), file, BuildSteps::ARCH_EVAL)) {
                if xml_id.is_empty() {
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS05002, &[], xml_id_expr.range()));
                } else {
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS05003, &[], xml_id_expr.range()));
                }
            }
            return None;
        }
        let module_key = module.unwrap().upgrade(session.st())?;
        // `module.xml_id`: other forms have their own diagnostics (OLS05002, OLS05051)
        let well_formed = !xml_id.is_empty() && !xml_id.contains('.');
        let records = if well_formed {
            ModuleSymbol::get_xml_id(session.st(), module_key, &xml_id)
        } else {
            None
        };
        let is_unknown = well_formed && !SyncOdoo::xml_id_is_known(session, module_key, &xml_id);
        if report && is_unknown && let Some(diagnostic) = create_diag(session, DiagnosticCode::OLS05001, &[], xml_id_expr.range()) {
            let ids: Vec<String> = session.st()[module_key].xml_ids.keys().map(|id| id.to_string()).collect();
            diagnostics.push(diagnostic.with_suggestions(&xml_id, ids));
        }
        // validated again when the id appears, or is no longer there
        if well_formed && let Some(file) = scope.and_then(|scope| session.st().get_file(scope)) {
            SyncOdoo::depend_on_xml_id(session, file, module_key, &xml_id, !is_unknown);
        }
        if let Some(scope) = scope && let Some(file) = session.st_mut().get_file(scope)
            && file != module_key.into() {
                session.st_mut().add_dependency(file, module_key.into(), BuildSteps::VALIDATION, BuildSteps::ARCH);
            }
        let from_module = match context.get(ContextKey::Module) {
            Some(ContextValue::MODULE(m)) => m.upgrade(session.st()),
            _ => None,
        };
        // the module of the xml_id is installed with the current one: its own, or one of its dependencies
        let in_deps = from_module.is_some_and(|from_module| from_module == module_key
            || ModuleSymbol::is_in_deps(session.st(), from_module, &session.st()[module_key].dir_name));
        // else the record may be missing, as for env['model']. Not reported for an unknown or
        // malformed xml_id (their own diagnostic), nor in the tests of the module behind a runtime
        // check of the optional module (`skipTest`, `ensure_installed`, `try`...)
        if report && well_formed && !is_unknown && !in_deps && let Some(from_module) = from_module {
            let guarded = scope.and_then(|scope| session.st().get_file(scope))
                .is_some_and(|file| crate::core::test_guards::is_guarded(session, file, from_module, xml_id_expr.range().start(), module_name, &format!("{module_name}.{xml_id}"), crate::core::test_guards::Failure::ValueError));
            if !guarded {
                let from_name = session.st()[from_module].dir_name.clone();
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS05078, &[module_name, &from_name], xml_id_expr.range()));
            }
        }
        // the type of a record outside the dependencies is not given: whether its module is loaded
        // depends on `modules_scope`
        if !in_deps {
            return None;
        }
        // the record is an instance of the model the xml_id is declared for, else of the model of the ir.model.data
        // entries the registry builds at install time (`constraint_<table>_<name>`...)
        let mut model_names = records.iter().flat_map(|xml_ids| xml_ids.iter_valid(session.st()))
            .filter_map(|xml_id| PythonArchEvalHooks::xml_id_model(session.st(), xml_id));
        let model_name = match model_names.next() {
            Some(model_name) if model_names.any(|other| other != model_name) => return None, // not one model: unknown
            Some(model_name) => model_name,
            None => oyarn!("{}", SyncOdoo::generated_xml_id_model(session, module_name, &xml_id)?),
        };
        match PythonArchEvalHooks::eval_env_model(session, &model_name, Some(context), scope) {
            Some(EvaluationSymbolPtr::WEAK(weak)) if weak.weak.upgrade(session.st()).is_some() => Some(EvaluationSymbolPtr::WEAK(weak)),
            _ => None,
        }
    }

    /// The model of the records an xml_id names: `None` for a deletion.
    fn xml_id_model(st: &SymbolTable, xml_id: XmlId) -> Option<OYarn> {
        match xml_id {
            XmlId::XmlRecord(record) => Some(st[record].model.0.clone()),
            XmlId::PythonClass(_) => Some(oyarn!("ir.model")),
            XmlId::XmlMenuItem(_) => Some(oyarn!("ir.ui.menu")),
            XmlId::XmlTemplate(_) => Some(oyarn!("ir.ui.view")),
            XmlId::XmlAsset(_) => Some(oyarn!("ir.asset")),
            XmlId::XmlDelete(_) => None,
        }
    }

    /// `records.mapped('a.b')`: the records of the comodel of the last field when it is
    /// relational, else a list (`BaseModel._mapped_func` and `mapped` in Odoo). With a function
    /// the result depends on what it returns: unknown.
    /// `_for_xml_id(xml_id)` of an action gives the `dict` of `_get_action_dict()` of the record of
    /// the xml id: the record is not known from the body of the method (`self.env.ref(full_xml_id)`),
    /// the `dict` is the same for every action.
    fn eval_for_xml_id(session: &mut SessionInfo, _evaluation_sym: &EvaluationSymbol, _context: Option<&Context>, _diagnostics: &mut Vec<Diag>, _scope: Option<SymbolKey>) -> Option<EvaluationSymbolPtr> {
        let &dict = session.sync_odoo.get_symbol("", (&["builtins"], &["dict"]), u32::MAX).last()?;
        Some(EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak::new(Wk::from(dict), Some(true), false)))
    }

    fn eval_mapped(session: &mut SessionInfo, _evaluation_sym: &EvaluationSymbol, context: Option<&Context>, _diagnostics: &mut Vec<Diag>, _scope: Option<SymbolKey>) -> Option<EvaluationSymbolPtr> {
        let context = context?;
        let parameters = context.get(ContextKey::Parameters).map(|ps| ps.as_arguments())?;
        let path = parameters.find_argument_value("func", 0).and_then(Expr::as_string_literal_expr)?.value.to_str().to_string();
        let receiver = context.get(ContextKey::BaseCall)?.as_symbol().upgrade(session.st())?;
        let model = receiver.as_model_symbol_key()?;
        let from_module = match context.get(ContextKey::Module) {
            Some(ContextValue::MODULE(module)) => module.upgrade(session.st()),
            _ => None,
        };
        let mut walker = crate::core::evaluation_utils::DeepFieldEvalWalker::new(model.into(), from_module);
        let mut fields = vec![];
        for name in path.split('.') {
            let base = walker.get_model_symbol(session)?;
            fields = walker.get_model_fields(session, base, name);
            if fields.is_empty() {
                return None;
            }
        }
        if walker.last_field_is_relational(session) {
            let comodel = walker.get_model_symbol(session)?;
            return Some(EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak::new(Wk::from(comodel), Some(true), false)));
        }
        let &list = session.sync_odoo.get_symbol("", (&["builtins"], &["list"]), u32::MAX).last()?;
        let list = EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak::new(Wk::from(list), Some(true), false));
        // `list[str]` for a `Char`: the values of the field
        Some(match PythonArchEvalHooks::field_value_type(session, &fields) {
            Some(value) => crate::core::generics::with_type_args(list, vec![vec![value]]),
            None => list,
        })
    }

    /// The type of the value of the Python fields `fields` (the definitions of one field) read on a record (`str` for a
    /// `Char`): what the `__get__` of their class gives, when it is a class and the same for all.
    fn field_value_type(session: &mut SessionInfo, fields: &[SymbolKey]) -> Option<EvaluationSymbolPtr> {
        let mut found: Option<EvaluationSymbolPtr> = None;
        for &field in fields {
            let SymbolKey::Variable(variable) = field else { return None };
            let [evaluation] = session.st()[variable].evaluations.clone().try_into().ok()?;
            let class = evaluation.symbol.get_symbol_ptr().upgrade_weak(session.st())?;
            // a `Reference` is a record of several models or `None` for an empty one (`convert_to_record_multi`)
            if !matches!(class, SymbolKey::Class(_)) || SymbolTable::is_specific_field_class(session, class, &["Reference"]) {
                return None;
            }
            let (getters, _) = SymbolTable::get_member_symbol(session, class, "__get__", None, true, false, false, false, false);
            let &SymbolKey::Function(getter) = getters.first()? else { return None };
            let [returned] = session.st()[getter].evaluations.clone().try_into().ok()?;
            let value = returned.symbol.get_symbol(session, None, &mut vec![], None);
            let is_object = value.has_weak()
                && value.get_weak().instance == Some(true)
                && matches!(value.upgrade_weak(session.st()), Some(SymbolKey::Class(_)))
                && crate::core::generics::type_var_of(session, &value).is_none();
            if !is_object || found.as_ref().is_some_and(|found| *found != value) {
                return None;
            }
            found = Some(value);
        }
        found
    }

}

