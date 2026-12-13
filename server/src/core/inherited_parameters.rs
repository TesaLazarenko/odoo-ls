//! A parameter without annotation of a method that overrides another one has the type the overridden
//! method declares for it: `def write(self, vals)` in a model has `vals: dict[str, Any]`, as the
//! `write` of `BaseModel` says.
//!
//! The type is that of the nearest overridden method that annotates the parameter: first those
//! `super()` finds, then those above them. It goes before the type of a default value. An annotation that
//! says nothing about an override (`object`, `Any`, a type variable of the overridden method) is
//! not taken, nor that of one of several `@overload`. Up to Odoo 18.0, a `create` decorated with
//! `@api.model` or `@api.model_create_single` takes one dict of values, not the list `BaseModel.create`
//! declares: its parameter takes nothing.

use std::collections::VecDeque;

use ruff_python_ast::{ExceptHandler, Stmt, StmtClassDef, StmtFunctionDef};

use crate::constants::BuildSteps;
use crate::core::build_scheduler::BuildScheduler;
use crate::core::evaluation::{Evaluation, EvaluationSymbolPtr};
use crate::core::symbols::function_symbol::{Argument, ArgumentType};
use crate::core::symbols::storage::symbol_mgr::iter_symbol_keys;
use crate::core::symbols::symbol_keys::{ClassKey, FunctionKey, ModuleKey, SourceFileKey, SymbolKey};
use crate::core::symbols::SymbolTable;
use crate::core::python_arch_eval_hooks::{MODEL_CREATE_SINGLE, PythonArchEvalHooks};
use crate::core::{decorators, generics};
use crate::threads::SessionInfo;
use crate::utils::HashSet;

/// Types the parameters of the methods of `class` from the methods they override. For a class whose
/// body is evaluated and whose model, when it is one, is registered; `class_stmt` is its definition.
pub fn inherit_parameter_types(session: &mut SessionInfo, class: ClassKey, class_stmt: &StmtClassDef, file: SourceFileKey, step: BuildSteps) {
    let methods: Vec<FunctionKey> = iter_symbol_keys(&session.st()[class])
        .filter_map(|&symbol| match symbol {
            SymbolKey::Function(method) => Some(method),
            _ => None,
        })
        .collect();
    let from_module = session.st().find_module(class);
    for method in methods {
        type_parameters_of(session, class, class_stmt, method, from_module, file, step);
    }
}

fn type_parameters_of(session: &mut SessionInfo, class: ClassKey, class_stmt: &StmtClassDef, method: FunctionKey, from_module: Option<ModuleKey>, file: SourceFileKey, step: BuildSteps) {
    let single = is_single_create(session, class_stmt, method, file, step);
    let function = &session.st()[method];
    // not the object or the class a method is called on
    let receivers = usize::from(!function.is_static);
    let untyped: Vec<usize> = function.args.iter().enumerate().skip(receivers)
        .filter(|(_, parameter)| parameter.annotation.is_none() && is_positional(parameter))
        .map(|(index, _)| index)
        .collect();
    for index in untyped {
        // a single create: a list that an earlier build took goes too
        let declared = if single { None } else {
            find_declaration(session, class, method, index, from_module)
                .and_then(|(base, base_index)| declared_type(session, class, base, base_index, file, step))
        };
        let argument = &session.st()[method].args[index];
        // without a default, nothing else types the parameter: what an earlier build took from a
        // method that no longer declares it goes
        if declared.is_none() && argument.default_value.is_some() {
            continue;
        }
        let Some(parameter) = argument.symbol.upgrade(session.st()) else { continue };
        let parameter = &mut session.st_mut()[parameter];
        parameter.evaluations = declared.unwrap_or_default();
        parameter.is_default_only = false;
    }
}

/// Whether `method`, of the class `class_stmt` defines, is a `create` that takes one dict of values.
fn is_single_create(session: &mut SessionInfo, class_stmt: &StmtClassDef, method: FunctionKey, file: SourceFileKey, step: BuildSteps) -> bool {
    // the table bounds the versions, this only spares the search
    if session.st()[method].name != "create" || session.sync_odoo.version >= (19, 0) {
        return false;
    }
    let Some(definition) = definition_of(session.st(), method, &class_stmt.body) else {
        return false;
    };
    takes_one_dict(session, method, definition, file, step)
}

/// Whether `method`, defined by `definition`, is a `create` decorated so that it takes one dict of values.
pub(crate) fn takes_one_dict(session: &mut SessionInfo, method: FunctionKey, definition: &StmtFunctionDef, file: SourceFileKey, step: BuildSteps) -> bool {
    if definition.name.as_str() != "create" || definition.decorator_list.is_empty() || session.sync_odoo.version >= (19, 0) {
        return false;
    }
    let scope = SymbolKey::from(session.st()[method].parent());
    PythonArchEvalHooks::is_decorated_with(session, definition, scope, file, step, MODEL_CREATE_SINGLE)
}

/// The `def` of `method` in `body`, the body of its class, under `if`, `try` and `with` too: the one
/// that starts where the symbol does, as `get_positioned_symbol` finds it.
fn definition_of<'a>(st: &SymbolTable, method: FunctionKey, body: &'a [Stmt]) -> Option<&'a StmtFunctionDef> {
    let start = st.range(method.into()).start();
    let in_body = |body: &'a [Stmt]| definition_of(st, method, body);
    body.iter().find_map(|statement| match statement {
        Stmt::FunctionDef(definition) => (definition.range.start() == start).then_some(definition),
        Stmt::If(statement) => in_body(&statement.body)
            .or_else(|| statement.elif_else_clauses.iter().find_map(|clause| in_body(&clause.body))),
        Stmt::Try(statement) => [&statement.body, &statement.orelse, &statement.finalbody].into_iter().find_map(|body| in_body(body))
            .or_else(|| statement.handlers.iter().find_map(|ExceptHandler::ExceptHandler(handler)| in_body(&handler.body))),
        Stmt::With(statement) => in_body(&statement.body),
        _ => None,
    })
}

/// The nearest method that `method` of `class` overrides and that annotates the parameter `index`,
/// with the index of the parameter there.
pub(crate) fn find_declaration(session: &mut SessionInfo, class: ClassKey, method: FunctionKey, index: usize, from_module: Option<ModuleKey>) -> Option<(FunctionKey, usize)> {
    let name = session.st()[method].name.clone();
    let declares = |st: &SymbolTable, base: FunctionKey| {
        let base_index = corresponding_parameter(st, method, index, base)?;
        st[base].args[base_index].annotation.is_some().then_some((base, base_index))
    };
    // what `super()` finds: for a model, in its other classes too
    let mut classes = VecDeque::from([class]);
    for base in definitions(session, class, &name, from_module, true) {
        if base == method {
            continue;
        }
        if let Some(declaration) = declares(session.st(), base) {
            return Some(declaration);
        }
        if let SymbolKey::Class(owner) = SymbolKey::from(session.st()[base].parent()) {
            classes.push_back(owner);
        }
    }
    // that lookup stops at the first definitions: go on above them, to the Python bases
    let mut visited: HashSet<ClassKey> = classes.iter().copied().collect();
    while let Some(current) = classes.pop_front() {
        let bases: Vec<ClassKey> = session.st()[current].bases.iter().filter_map(|base| base.upgrade(session.st())).collect();
        for base_class in bases {
            if !visited.insert(base_class) {
                continue;
            }
            for base in definitions(session, base_class, &name, from_module, false) {
                if let Some(declaration) = declares(session.st(), base) {
                    return Some(declaration);
                }
            }
            classes.push_back(base_class);
        }
    }
    None
}

fn definitions(session: &mut SessionInfo, class: ClassKey, name: &str, from_module: Option<ModuleKey>, is_super: bool) -> Vec<FunctionKey> {
    SymbolTable::get_member_symbol(session, class.into(), name, from_module, !is_super, false, true, true, is_super).0
        .into_iter()
        .filter_map(|symbol| match symbol {
            SymbolKey::Function(function) => Some(function),
            _ => None,
        })
        .collect()
}

fn is_positional(parameter: &Argument) -> bool {
    matches!(parameter.arg_type, ArgumentType::POS_ONLY | ArgumentType::ARG)
}

/// The parameter of `base` that the positional parameter `index` of its override `method` stands for:
/// the one of the same name, else, when it was renamed, the one at the same position. A constructor
/// need not take the arguments of the one it overrides: only the same name there.
fn corresponding_parameter(st: &SymbolTable, method: FunctionKey, index: usize, base: FunctionKey) -> Option<usize> {
    let name_of = |parameter: &Argument| parameter.symbol.upgrade(st).map(|variable| &st[variable].name);
    let named = |function: FunctionKey, name| st[function].args.iter().position(|parameter| is_positional(parameter) && name_of(parameter) == name);
    if let Some(found) = named(base, name_of(&st[method].args[index])) {
        return Some(found);
    }
    if matches!(st[method].name.as_str(), "__init__" | "__new__") {
        return None;
    }
    let there = st[base].args.get(index).filter(|parameter| is_positional(parameter))?;
    // a parameter the override has elsewhere is not renamed here
    (st[method].is_static == st[base].is_static && named(method, name_of(there)).is_none()).then_some(index)
}

/// The type the annotation of the parameter `index` of `base` gives to the same parameter in `class`.
fn declared_type(session: &mut SessionInfo, class: ClassKey, base: FunctionKey, index: usize, file: SourceFileKey, step: BuildSteps) -> Option<Vec<Evaluation>> {
    // one signature among several, without the implementation that takes them all
    if session.st()[base].is_overloaded {
        return None;
    }
    let base_file = session.st().get_file(base.into())?;
    let variable = session.st()[base].args[index].symbol;
    if base_file != file {
        BuildScheduler::build_now(session, base_file, BuildSteps::ARCH_EVAL);
        session.st_mut().insert_dependencies(file, &[vec![], vec![base_file]], step);
    }
    let variable = variable.upgrade(session.st())?;
    let mut evaluations = session.st()[variable].evaluations.clone();
    let mut says_something = false;
    for evaluation in evaluations.iter_mut() {
        // `other: Self` is of the class of the override
        // (the base stores it as the class around: a `SELF` pointer, or still `typing.Self` outside a class)
        if matches!(evaluation.symbol.get_symbol_ptr(), EvaluationSymbolPtr::SELF(_)) || Evaluation::names_typing_self(session, evaluation) {
            *evaluation = Evaluation::new_self(class, Some(true));
            says_something = true;
            continue;
        }
        evaluation.range = None;
        let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
        for target in SymbolTable::follow_ref(&ptr, session, None, false, false, None, None) {
            if generics::has_type_vars(session, &ptr) || generics::has_type_vars(session, &target) {
                return None;
            }
            says_something |= matches!(target, EvaluationSymbolPtr::SELF(_))
                || decorators::is_informative(session, &target) && !is_object(session, &target);
        }
    }
    says_something.then_some(evaluations)
}

fn is_object(session: &mut SessionInfo, ptr: &EvaluationSymbolPtr) -> bool {
    let object = session.sync_odoo.get_ts_object().upgrade(session.st());
    ptr.upgrade_weak(session.st()).is_some_and(|symbol| Some(symbol) == object)
}
