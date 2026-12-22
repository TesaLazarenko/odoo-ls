//! Decorators: `@d def f` makes of the name `f` the result of `d(f)`.
//!
//! The decorators of a `def` are applied (from the bottom one up) when its function is built
//! (ARCH_EVAL), in the scope and at the position of the `def`, and the result is classified:
//!
//! - same function (`None`): no decorator but the flags of the builder (`staticmethod`,
//!   `property`...), a decorator giving back its argument (`def d(f: T) -> T`, `return f`,
//!   `Callable[[T], T]`, a callable type with as many positional parameters as `f`), a wrapper
//!   made with `functools.wraps` or passing everything through (`def wrapper(*args, **kwargs)`,
//!   as pyright reads it), or a result that says nothing (unknown, `Any`, `None`). Calls are
//!   checked and typed as before;
//! - `Loose`: an instance (`functools.cache` gives a `_lru_cache_wrapper`) or a callable type
//!   with other parameters (`decorator.decorator` gives `Callable[[Callable], Callable]`). Calls
//!   are not checked, their result is that of the values when it says something, else that of
//!   `f`; attributes are those of the values;
//! - `Wrapper(g)`: another function with parameters of its own. Calls are checked
//!   against `g` (with the flags of `f`), their result is that of `g` when it says something,
//!   else that of `f`.
//!
//! Definition, references and hover still lead to the `def` itself.

use ruff_python_ast::{Expr, StmtFunctionDef};

use crate::constants::BuildSteps;
use crate::core::constructors::{self, ConstructorKind};
use crate::core::evaluation::{Evaluation, EvaluationSymbolPtr};
use crate::core::generics::{self, CallableParams};
use crate::core::odoo::SyncOdoo;
use crate::core::symbols::function_symbol::{ArgumentType, FunctionSymbol};
use crate::core::symbols::symbol_keys::{FunctionKey, SourceFileKey, SymbolKey, Wk};
use crate::core::symbols::SymbolTable;
use crate::threads::SessionInfo;

#[derive(Debug, Clone)]
pub enum Decorated {
    /// A callable type with the parameters of the function (`Callable[P, R]` given it, as
    /// `contextlib.contextmanager`), or an object whose `__call__` passes everything through
    /// (`functools.cache`): calls are checked against the function, their result is that of
    /// the value. The attributes are those of the objects among the values.
    Typed(Vec<EvaluationSymbolPtr>),
    /// An instance or a callable type with other parameters: calls are not checked.
    Loose(Vec<EvaluationSymbolPtr>),
    /// Another function, a wrapper: calls are checked against it.
    Wrapper(Wk<SymbolKey>),
}

/// The decorators read by the builder as flags of the function (`python_arch_builder.rs`).
fn is_flag_decorator(expression: &Expr) -> bool {
    let name = match expression {
        Expr::Name(name) => name.id.as_str(),
        Expr::Attribute(attribute) => attribute.attr.id.as_str(),
        _ => return false,
    };
    matches!(name, "staticmethod" | "classmethod" | "property" | "cached_property" | "lazy_property"
        | "classproperty" | "lazy_classproperty" | "overload")
}

/// Applies the decorators of `func_stmt` to its function `f` and records the result on it.
/// `file_mode`: built with its file (dependencies up to ARCH_EVAL), else on its own (up to VALIDATION).
pub fn apply_decorators(session: &mut SessionInfo, func_stmt: &StmtFunctionDef, f: FunctionKey, file: SourceFileKey, step: BuildSteps, file_mode: bool) {
    session.st_mut()[f].decorated = None;
    session.st_mut()[f].decorated_value = None;
    session.st_mut()[f].is_wrapper = false;
    if func_stmt.decorator_list.is_empty() || session.st()[f].is_property {
        return;
    }
    let parent: SymbolKey = session.st()[f].parent().into();
    let mut value: Vec<EvaluationSymbolPtr> = vec![generics::weak(f, None)];
    let mut is_wrapper = false;
    for decorator in func_stmt.decorator_list.iter().rev() {
        if is_flag_decorator(&decorator.expression) {
            continue;
        }
        let mut deps = if file_mode { vec![vec![], vec![]] } else { vec![vec![], vec![], vec![]] };
        // Its diagnostics are those of the decorator expression, reported elsewhere.
        let (evals, _) = Evaluation::eval_from_ast(session, &decorator.expression, parent, &func_stmt.range.start(), false, &mut deps);
        session.st_mut().insert_dependencies(file, &deps, step);
        let mut callees = vec![];
        for eval in evals.iter() {
            if eval.symbol.get_symbol_hook.is_some() {
                continue;
            }
            let ptr = eval.symbol.get_symbol(session, None, &mut vec![], None);
            callees.extend(SymbolTable::follow_ref(&ptr, session, None, true, false, None, None));
        }
        if callees.iter().any(|callee| is_functools_wrapper(session, callee)) {
            is_wrapper = true;
            continue;
        }
        let result = call_value(session, &callees, &value);
        // A wrapper that keeps the signature of its argument (`functools.wraps`, `(*args,
        // **kwargs)`) keeps its meaning too: `@logged @inject_cursor def m` is the wrapper of
        // `inject_cursor`.
        let keeps_argument = match result.as_slice() {
            [only] => match only.upgrade_weak(session.st()) {
                Some(SymbolKey::Function(g)) => presents_signature_of_wrapped(&session.st()[g]),
                _ => false,
            },
            _ => false,
        };
        // A decorator whose result says nothing leaves the name as it was.
        if !result.is_empty() && !keeps_argument {
            value = result;
        }
    }
    let decorated = classify(session, f, &value);
    let changed = value.iter().any(|ptr| ptr.upgrade_weak(session.st()) != Some(f.into()));
    let func = &mut session.st_mut()[f];
    func.is_wrapper = is_wrapper;
    func.decorated = decorated.map(Box::new);
    func.decorated_value = changed.then(|| value.into_boxed_slice());
}

/// Applies the decorators of the class `class_stmt` (`@d class C` is `C = d(C)`): a result that is the class or a
/// class (`tagged`, `dataclass`, `def register(cls: type[Base]) -> type[Base]`) leaves the class; one that is
/// something else (an instance, a function) is what the name means (`decorated_value`); one that says nothing makes
/// the name uncertain (`uncertain_decorators`).
fn decorator_callee(expr: &ruff_python_ast::Expr) -> (&ruff_python_ast::Expr, Option<&ruff_python_ast::Arguments>) {
    match expr {
        ruff_python_ast::Expr::Call(call) => (call.func.as_ref(), Some(&call.arguments)),
        other => (other, None),
    }
}

fn decorator_terminal_name(expr: &ruff_python_ast::Expr) -> Option<&str> {
    match expr {
        ruff_python_ast::Expr::Name(name) => Some(name.id.as_str()),
        ruff_python_ast::Expr::Attribute(attribute) => Some(attribute.attr.as_str()),
        _ => None,
    }
}

fn decorator_module_name(expr: &ruff_python_ast::Expr) -> Option<&str> {
    match expr {
        ruff_python_ast::Expr::Name(name) => Some(name.id.as_str()),
        ruff_python_ast::Expr::Attribute(attribute) => match attribute.value.as_ref() {
            ruff_python_ast::Expr::Name(module) => Some(module.id.as_str()),
            _ => None,
        },
        _ => None,
    }
}

fn constructor_decorator_kind(session: &SessionInfo, symbol: crate::core::symbols::symbol_keys::SymbolKey) -> Option<ConstructorKind> {
    if session.sync_odoo.match_tree_from_any_entry(symbol, (&["dataclasses"], &["dataclass"])) {
        Some(ConstructorKind::Dataclass)
    } else if matches!(session.st().name(symbol).as_str(), "s" | "attrs" | "define" | "frozen" | "mutable")
        && symbol_in_attr_package(session, symbol)
    {
        Some(ConstructorKind::Attrs { next_gen: !matches!(session.st().name(symbol).as_str(), "s" | "attrs") })
    } else {
        None
    }
}

fn symbol_in_attr_package(session: &SessionInfo, symbol: crate::core::symbols::symbol_keys::SymbolKey) -> bool {
    session.st().get_file(symbol).is_some_and(|file| {
        let path = session.st().file_path(file);
        path.contains("/attr/") || path.contains("/attrs/") || path.ends_with("/attr.py") || path.ends_with("/attrs.py")
    })
}

/// Keeps what the decorator `expression` makes of the constructor (`@dataclass`, attrs).
#[allow(clippy::too_many_arguments)]
fn record_constructor_decorator(
    session: &mut SessionInfo,
    class: crate::core::symbols::symbol_keys::ClassKey,
    expression: &ruff_python_ast::Expr,
    callees: &[EvaluationSymbolPtr],
    alone: bool,
    parent: SymbolKey,
    position: ruff_text_size::TextSize,
    file: SourceFileKey,
    step: BuildSteps,
) {
    let mut kind = None;
    for ptr in callees {
        if let Some(symbol) = ptr.upgrade_weak(session.st())
            && let Some(found) = constructor_decorator_kind(session, symbol)
        {
            kind = Some(found);
        }
    }
    let (callee, arguments) = decorator_callee(expression);
    if kind.is_none() && matches!(expression, ruff_python_ast::Expr::Call(_)) {
        let mut dependencies = vec![vec![], vec![]];
        let (evaluations, _) = Evaluation::eval_from_ast(session, callee, parent, &position, false, &mut dependencies);
        session.st_mut().insert_dependencies(file, &dependencies, step);
        for evaluation in evaluations {
            if evaluation.symbol.get_symbol_hook.is_some() {
                continue;
            }
            let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            for followed in SymbolTable::follow_ref(&ptr, session, None, true, false, None, None) {
                if let Some(symbol) = followed.upgrade_weak(session.st())
                    && let Some(found) = constructor_decorator_kind(session, symbol)
                {
                    kind = Some(found);
                }
            }
        }
    }
    let terminal = decorator_terminal_name(callee);
    let module = decorator_module_name(callee);
    if kind.is_none()
        && let Some(name) = terminal
    {
        match name {
            "dataclass" if module == Some("dataclasses") => kind = Some(ConstructorKind::Dataclass),
            "s" | "attrs" | "define" | "frozen" | "mutable" if matches!(module, Some("attr") | Some("attrs")) => {
                kind = Some(ConstructorKind::Attrs { next_gen: !matches!(name, "s" | "attrs") })
            }
            _ => {}
        }
    }
    if let Some(kind) = kind {
        let mut constructor = constructors::from_decorator(kind, arguments);
        // another decorator beside it may change the class
        constructor.unsure |= !alone;
        session.st_mut()[class].constructor = Some(Box::new(constructor));
    }
}

pub fn apply_class_decorators(session: &mut SessionInfo, class_stmt: &ruff_python_ast::StmtClassDef, class: crate::core::symbols::symbol_keys::ClassKey, file: SourceFileKey, step: BuildSteps, file_mode: bool) {
    session.st_mut()[class].decorated_value = None;
    session.st_mut()[class].uncertain_decorators = false;
    session.st_mut()[class].has_decorators = !class_stmt.decorator_list.is_empty();
    session.st_mut()[class].constructor = None;
    if class_stmt.decorator_list.is_empty() {
        return;
    }
    let parent: SymbolKey = session.st()[class].parent().into();
    let class_key: SymbolKey = class.into();
    let mut value: Vec<EvaluationSymbolPtr> = vec![generics::weak(class_key, Some(false))];
    let mut uncertain = false;
    for decorator in class_stmt.decorator_list.iter().rev() {
        let mut deps = if file_mode { vec![vec![], vec![]] } else { vec![vec![], vec![], vec![]] };
        let (evals, _) = Evaluation::eval_from_ast(session, &decorator.expression, parent, &class_stmt.range.start(), false, &mut deps);
        session.st_mut().insert_dependencies(file, &deps, step);
        let mut callees = vec![];
        for eval in evals.iter() {
            if eval.symbol.get_symbol_hook.is_some() {
                continue;
            }
            let ptr = eval.symbol.get_symbol(session, None, &mut vec![], None);
            callees.extend(SymbolTable::follow_ref(&ptr, session, None, true, false, None, None));
        }
        record_constructor_decorator(
            session,
            class,
            &decorator.expression,
            &callees,
            class_stmt.decorator_list.len() == 1,
            parent,
            class_stmt.range.start(),
            file,
            step,
        );
        if callees.is_empty() {
            continue; // an unresolved decorator: nothing is known of it, as for functions
        }
        let result = call_value(session, &callees, &value);
        if result.is_empty() {
            uncertain = true;
            continue;
        }
        // a class (itself, or `type[Base]`: without narrowing it to its base)
        if result.iter().any(|ptr| ptr.has_weak() && ptr.get_weak().instance == Some(false)
            && matches!(ptr.upgrade_weak(session.st()), Some(SymbolKey::Class(_)))) {
            continue;
        }
        value = result;
        uncertain = false;
    }
    let changed = value.iter().any(|ptr| ptr.upgrade_weak(session.st()) != Some(class_key));
    session.st_mut()[class].decorated_value = changed.then(|| value.into_boxed_slice());
    session.st_mut()[class].uncertain_decorators = uncertain && !changed;
}

/// `functools.update_wrapper` or an instance of `functools._Wrapper` (`wraps(f)`): called with the wrapper, they
/// give it back (`functools.update_wrapper(w, f)` is `w`).
pub fn returns_wrapper(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> bool {
    is_functools_wrapper(session, ptr)
        || ptr.upgrade_weak(session.st()).is_some_and(|sym| matches!(sym, SymbolKey::Function(_))
            && session.sync_odoo.match_tree_from_any_entry(sym, (&["functools"], &["update_wrapper"])))
}

/// `functools.wraps(...)`: an instance of `functools._Wrapper`.
fn is_functools_wrapper(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> bool {
    ptr.has_weak()
        && ptr.get_weak().instance == Some(true)
        && ptr.upgrade_weak(session.st()).is_some_and(|class| {
            matches!(class, SymbolKey::Class(_)) && session.sync_odoo.match_tree_from_any_entry(class, (&["functools"], &["_Wrapper"]))
        })
}

fn positional_count(function: &FunctionSymbol) -> usize {
    function.args.iter().filter(|arg| matches!(arg.arg_type, ArgumentType::POS_ONLY | ArgumentType::ARG)).count()
}

fn classify(session: &mut SessionInfo, f: FunctionKey, value: &[EvaluationSymbolPtr]) -> Option<Decorated> {
    let f_key: SymbolKey = f.into();
    let mut loose = vec![];
    let mut typed = vec![];
    let mut wrappers = vec![];
    for ptr in value {
        let Some(sym) = ptr.upgrade_weak(session.st()) else { continue };
        if sym == f_key {
            return None;
        }
        if let Some(signature) = generics::signature(ptr) {
            match &signature.params {
                CallableParams::Of(function) if *function == Wk::from(f_key) => typed.push(ptr.clone()),
                CallableParams::Positional(params) if params.len() == positional_count(&session.st()[f]) => return None,
                _ => loose.push(ptr.clone()),
            }
            continue;
        }
        match sym {
            SymbolKey::Function(g) => {
                // `functools.wraps`, or a pass-through wrapper (`def wrapper(*args, **kwargs)`, as
                // pyright reads it): the signature of `f`.
                if presents_signature_of_wrapped(&session.st()[g]) {
                    return None;
                }
                // a wrapper that passes on other arguments than it is given (`f(cr, *args, **kwargs)`): which
                // ones `f` takes is not known, calls are not checked
                if session.st()[g].changes_arguments && (is_pass_through(&session.st()[g]) || session.st()[g].is_wrapper) {
                    loose.push(ptr.clone());
                    continue;
                }
                if !wrappers.contains(&sym) {
                    wrappers.push(sym);
                }
            }
            // `functools.cache`: an object known to pass everything through, checked against `f` like a
            // callable type with its parameters.
            _ if has_pass_through_call(session, ptr) => typed.push(ptr.clone()),
            _ => loose.push(ptr.clone()),
        }
    }
    if !loose.is_empty() {
        return Some(Decorated::Loose(loose));
    }
    if !typed.is_empty() {
        return Some(Decorated::Typed(typed));
    }
    // Several different wrappers: which one is called is not known, the function itself.
    match wrappers.as_slice() {
        [g] => Some(Decorated::Wrapper((*g).into())),
        _ => None,
    }
}

/// An instance of a class known to pass its arguments through to the function it holds:
/// `functools._lru_cache_wrapper` (`cache`, `lru_cache`), `functools._SingleDispatchCallable`. Another class
/// with `__call__(self, *args, **kwargs)` may add arguments (`functools.partial`).
fn has_pass_through_call(session: &mut SessionInfo, ptr: &EvaluationSymbolPtr) -> bool {
    if !ptr.has_weak() || ptr.get_weak().instance != Some(true) {
        return false;
    }
    let Some(class @ SymbolKey::Class(_)) = ptr.upgrade_weak(session.st()) else { return false };
    session.sync_odoo.match_tree_from_any_entry(class, (&["functools"], &["_lru_cache_wrapper"]))
        || session.sync_odoo.match_tree_from_any_entry(class, (&["functools"], &["_SingleDispatchCallable"]))
        || session.sync_odoo.match_tree_from_any_entry(class, (&["functools"], &["singledispatchmethod"]))
}

/// A wrapper called with the arguments of the function it wraps: one passing them all through
/// (`def wrapper(*args, **kwargs)` calling `f(*args, **kwargs)`), or a `functools.wraps` one passing on its
/// parameters and `*args` unchanged (`def wrapper(self, *args, **kwargs)`). A `functools.wraps` wrapper
/// without `*args` (`def wrapper(b)`) presents its own parameters.
fn presents_signature_of_wrapped(function: &FunctionSymbol) -> bool {
    (is_pass_through(function) || (function.is_wrapper && has_vararg(function))) && !function.changes_arguments
}

fn has_vararg(function: &FunctionSymbol) -> bool {
    function.args.iter().any(|arg| arg.arg_type == ArgumentType::VARARG)
}

/// `def wrapper(*args, **kwargs)`: no parameter of its own.
fn is_pass_through(function: &FunctionSymbol) -> bool {
    function.args.iter().any(|arg| arg.arg_type == ArgumentType::VARARG)
        && function.args.iter().all(|arg| matches!(arg.arg_type, ArgumentType::VARARG | ArgumentType::KWARG))
}

/// Whether `function` accepts `count` positional arguments.
fn accepts_positional(function: &FunctionSymbol, count: usize) -> bool {
    let (mut required, mut max, mut unbounded) = (0usize, 0usize, false);
    for arg in function.args.iter() {
        match arg.arg_type {
            ArgumentType::VARARG => unbounded = true,
            ArgumentType::POS_ONLY | ArgumentType::ARG => {
                if arg.default_value.is_none() {
                    required += 1;
                }
                max += 1;
            }
            ArgumentType::KWORD_ONLY if arg.default_value.is_none() => return false,
            _ => {}
        }
    }
    required <= count && (unbounded || count <= max)
}

/// The results of calling `callees` with one positional argument, `argument`. Nothing when one
/// of the callees gives nothing or one of the results says nothing (see `is_informative`):
/// the result is then unknown, not the part that is known.
pub fn call_value(session: &mut SessionInfo, callees: &[EvaluationSymbolPtr], argument: &[EvaluationSymbolPtr]) -> Vec<EvaluationSymbolPtr> {
    let positional = vec![argument.to_vec()];
    let mut informative = vec![];
    for callee in callees {
        let results = call_one(session, callee, &positional, true);
        if results.is_empty() {
            return vec![];
        }
        for result in results {
            for ptr in SymbolTable::follow_ref(&result, session, None, true, false, None, None) {
                if !is_informative(session, &ptr) {
                    return vec![];
                }
                if !informative.contains(&ptr) {
                    informative.push(ptr);
                }
            }
        }
    }
    informative
}

/// `results` with the names they are given through followed (`-> Decimal` after `from decimal import Decimal` is the
/// imported name, a variable, before it is the class), as `call_value` does before `is_informative`.
pub fn followed_results(session: &mut SessionInfo, results: Vec<EvaluationSymbolPtr>) -> Vec<EvaluationSymbolPtr> {
    let mut followed = vec![];
    for result in results {
        for ptr in SymbolTable::follow_ref(&result, session, None, true, false, None, None) {
            if !followed.contains(&ptr) {
                followed.push(ptr);
            }
        }
    }
    followed
}

/// The results of calling one decorator, `callee`, with `positional`. `follow_decorated`: for a
/// decorator that is itself decorated (`@decorator def safe(...)`), what its decorators made of
/// it is called instead of its body.
fn call_one(session: &mut SessionInfo, callee: &EvaluationSymbolPtr, positional: &[Vec<EvaluationSymbolPtr>], follow_decorated: bool) -> Vec<EvaluationSymbolPtr> {
    if generics::signature(callee).is_some() {
        return call_callable(session, callee, positional);
    }
    let Some(sym) = callee.upgrade_weak(session.st()) else { return vec![] };
    let mut results = vec![];
    match sym {
        SymbolKey::Function(g) => {
            let is_external = session.st().get_file(sym).is_some_and(|file| session.st().is_external(file.into()));
            let ensure = |session: &mut SessionInfo, function: FunctionKey| if is_external {
                SyncOdoo::ensure_generic_func_evaluations(session, function);
            } else {
                SyncOdoo::ensure_func_evaluations(session, function);
            };
            ensure(session, g);
            if follow_decorated && let Some(values) = session.st()[g].decorated_value.clone() {
                for value in values.iter() {
                    results.extend(call_one(session, value, positional, false));
                }
                return results;
            }
            let overloads = if FunctionSymbol::is_func_overloaded(session.st(), g) {
                let chain = generics::overload_chain(session, g);
                // `@lru_cache` bare: the function is given to the overload whose first parameter is a callable
                // (`maxsize: Callable`), not the one taking `maxsize: int | None`.
                let fitting: Vec<FunctionKey> = chain
                    .iter()
                    .copied()
                    .filter(|overload| !overload_takes_non_callable(session, *overload, positional))
                    .collect();
                if fitting.is_empty() { chain } else { fitting }
            } else {
                vec![g]
            };
            for overload in overloads {
                ensure(session, overload);
                if !accepts_positional(&session.st()[overload], positional.len()) {
                    continue;
                }
                results.extend(call_function(session, overload, positional, false));
            }
        }
        // `@SomeClass`: an instance of the class.
        SymbolKey::Class(_) if callee.get_weak().instance == Some(false) => {
            results.push(generics::weak(sym, Some(true)));
        }
        // `@ormcache(...)`: the instance is called (`__call__`).
        SymbolKey::Class(_) if callee.get_weak().instance == Some(true) => {
            results.extend(call_instance(session, callee, positional));
        }
        _ => {}
    }
    results
}

/// Whether a parameter annotation is clearly a value that is not a function (`int`, `None`, `int | None`).
fn annotation_is_non_callable(expression: &Expr) -> bool {
    match expression {
        Expr::Name(name) => matches!(
            name.id.as_str(),
            "int" | "str" | "float" | "bool" | "bytes" | "list" | "dict" | "tuple" | "set"
        ),
        Expr::NoneLiteral(_) => true,
        Expr::BinOp(operation) if operation.op == ruff_python_ast::Operator::BitOr => {
            annotation_is_non_callable(&operation.left) && annotation_is_non_callable(&operation.right)
        }
        _ => false,
    }
}

/// Whether calling the overloaded `function` with a function argument to a parameter annotated as a plain value
/// (`maxsize: int | None`) is excluded: for `@lru_cache` given a function directly.
fn overload_takes_non_callable(session: &SessionInfo, function: FunctionKey, positional: &[Vec<EvaluationSymbolPtr>]) -> bool {
    let params: Vec<&crate::core::symbols::function_symbol::Argument> = session.st()[function]
        .args
        .iter()
        .filter(|arg| matches!(arg.arg_type, ArgumentType::POS_ONLY | ArgumentType::ARG))
        .collect();
    positional.iter().zip(params).any(|(args, param)| {
        args.iter().any(|arg| {
            let is_callable = matches!(arg.upgrade_weak(session.st()), Some(SymbolKey::Function(_)))
                || generics::signature(arg).is_some();
            is_callable
                && param
                    .annotation
                    .as_deref()
                    .is_some_and(annotation_is_non_callable)
        })
    })
}

/// The results of `function` called with `positional` (`skip_first`: a method called on an
/// object): a returned parameter, also through local variables (`lookup = ...; return lookup`),
/// is the argument given to it, type variables are bound from the arguments.
fn call_function(session: &mut SessionInfo, function: FunctionKey, positional: &[Vec<EvaluationSymbolPtr>], skip_first: bool) -> Vec<EvaluationSymbolPtr> {
    let params: Vec<Option<SymbolKey>> = session.st()[function].args.iter()
        .filter(|arg| matches!(arg.arg_type, ArgumentType::POS_ONLY | ArgumentType::ARG))
        .skip(usize::from(skip_first))
        .map(|arg| arg.symbol.upgrade(session.st()).map(SymbolKey::from))
        .collect();
    let mut results = vec![];
    let evaluations: Vec<EvaluationSymbolPtr> = session.st()[function].evaluations.iter()
        // A hook needs the arguments of a call in the source.
        .filter(|eval| eval.symbol.get_symbol_hook.is_none())
        .map(|eval| eval.symbol.get_symbol_ptr().clone())
        .collect();
    for ptr in evaluations {
        let mut chain = vec![ptr.clone()];
        chain.extend(SymbolTable::follow_ref(&ptr, session, None, true, false, None, None));
        match chain.iter().find_map(|link| link.upgrade_weak(session.st()).and_then(|sym| params.iter().position(|param| *param == Some(sym)))) {
            Some(index) => results.extend(positional.get(index).cloned().unwrap_or_default()),
            None => results.push(ptr),
        }
    }
    // A parameter returned as it is, hidden by its annotation or default in the evaluations.
    let skip = usize::from(skip_first);
    for index in session.st()[function].returned_params.clone() {
        if let Some(argument) = index.checked_sub(skip).and_then(|i| positional.get(i)) {
            results.extend(argument.iter().cloned());
        }
    }
    if results.iter().any(|result| generics::has_type_vars(session, result)) {
        let inferred = generics::infer_decorator_bindings(session, function, positional, skip_first);
        if !inferred.is_empty() {
            results = generics::substitute_all(session, &results, &inferred);
        }
    }
    results
}

/// The results of calling a value of callable type, its type variables bound from the arguments.
pub fn call_callable(session: &mut SessionInfo, callee: &EvaluationSymbolPtr, positional: &[Vec<EvaluationSymbolPtr>]) -> Vec<EvaluationSymbolPtr> {
    let Some(callable) = generics::signature(callee).cloned() else { return vec![] };
    let mut bindings = vec![];
    if let CallableParams::Positional(params) = &callable.params {
        for (param_types, arg_types) in params.iter().zip(positional) {
            for param in param_types {
                for arg in arg_types {
                    generics::bind_param_with_callables(session, param, arg, &mut bindings);
                }
            }
        }
    }
    generics::substitute_all(session, &callable.returns, &bindings)
}

/// The results of the method `name` of the object `object` called without argument, with the
/// type variables of its class (`__enter__`). The receiver of the result (`-> Self`) is replaced by the
/// object itself, also for a method of a stub without type arguments (`with open(...) as fh`).
pub fn member_results(session: &mut SessionInfo, object: &EvaluationSymbolPtr, name: &str) -> Vec<EvaluationSymbolPtr> {
    let Some(class) = object.upgrade_weak(session.st()) else { return vec![] };
    let (members, _) = SymbolTable::get_member_symbol(session, class, name, None, true, false, true, false, false);
    let Some(&SymbolKey::Function(method)) = members.first() else { return vec![] };
    let results = method_results(session, object, class, method, &[]);
    let receiver = generics::weak(class, Some(true));
    results.into_iter().map(|result| match result {
        EvaluationSymbolPtr::SELF(_) => object.clone(),
        other => generics::replace_self_args(other, &receiver),
    }).collect()
}

/// The results of `method` called on `object` of class `class` with `positional`.
pub fn method_results(session: &mut SessionInfo, object: &EvaluationSymbolPtr, class: SymbolKey, method: FunctionKey, positional: &[Vec<EvaluationSymbolPtr>]) -> Vec<EvaluationSymbolPtr> {
    let is_external = session.st().get_file(method.into()).is_some_and(|file| session.st().is_external(file.into()));
    if is_external {
        SyncOdoo::ensure_generic_func_evaluations(session, method);
    } else {
        SyncOdoo::ensure_func_evaluations(session, method);
    }
    let results = call_function(session, method, positional, true);
    let receiver_args = generics::type_args(object).cloned();
    match generics::owner_class(session, method.into()) {
        Some(owner) if generics::may_bind(session, class, owner, receiver_args.is_some()) => {
            let bindings = generics::bindings_for(session, class, receiver_args.as_ref(), owner);
            generics::substitute_all(session, &results, &bindings)
        },
        _ => results,
    }
}

/// The results of calling an object through its `__call__`, with the type variables of its class.
pub fn call_instance(session: &mut SessionInfo, callee: &EvaluationSymbolPtr, positional: &[Vec<EvaluationSymbolPtr>]) -> Vec<EvaluationSymbolPtr> {
    let Some(class) = callee.upgrade_weak(session.st()) else { return vec![] };
    let (members, _) = SymbolTable::get_member_symbol(session, class, "__call__", None, true, false, true, false, false);
    let Some(&SymbolKey::Function(call)) = members.first() else { return vec![] };
    // As for the other methods of stubs (`SyncOdoo::readable_without_bindings`): on an object
    // without type arguments, only a result bound from the arguments (`def __call__(self, f: T) -> T`).
    if generics::type_args(callee).is_none() && !SyncOdoo::readable_without_bindings(session, call) {
        SyncOdoo::ensure_generic_func_evaluations(session, call);
        if !session.st()[call].evaluations.iter().any(|eval| generics::has_type_vars(session, eval.symbol.get_symbol_ptr())) {
            return vec![];
        }
    }
    method_results(session, callee, class, call, positional)
}

/// Whether `ptr` says something about a value: not unknown, `Any`, `None`, unbound, a type
/// variable left unbound or a variable without evaluation.
pub fn is_informative(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> bool {
    let EvaluationSymbolPtr::WEAK(_) = ptr else { return false };
    let Some(sym) = ptr.upgrade_weak(session.st()) else { return false };
    if generics::type_var_of(session, ptr).is_some() {
        return false;
    }
    match sym {
        SymbolKey::Variable(_) => false,
        SymbolKey::Class(_) => {
            let name = session.st().name(sym);
            !((name == "Any" || name == "_SpecialForm")
                && ["typing", "typing_extensions"].iter().any(|module| session.sync_odoo.match_tree_from_any_entry(sym, (&[module], &[name.as_str()]))))
        }
        _ => true,
    }
}
