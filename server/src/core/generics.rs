//! Generic types.
//!
//! - A parameterized type keeps its type arguments in the context of its evaluation
//!   (`ContextKey::TypeArgs`): `list[Item]` is the class `list` with `[[Item]]`.
//! - A generic class records its type parameters and the type arguments it gives to its
//!   bases (`ClassGenerics`, filled when its bases are loaded).
//! - A member found on a generic class gets the values of that class's type variables
//!   (`ContextKey::TypeBindings`), computed along the bases from the class of the receiver;
//!   the results of the member (return of a method, item of `__getitem__`...) are then
//!   substituted with them.
//! - The special forms of `typing` (`Optional`, `Union`, `List`, `Type`...) are recognized
//!   by name in `typing`/`typing_extensions`.

use std::sync::Arc;

use itertools::Itertools;

use crate::constants::{BuildStatus, SymType};
use crate::core::evaluation::{Evaluation, EvaluationSymbolPtr, EvaluationSymbolWeak};
use crate::core::evaluation_context::{Context, ContextKey, ContextValue};
use crate::core::odoo::SyncOdoo;
use crate::core::import_resolver::resolve_import_stmt;
use ruff_python_ast::{Alias, ExceptHandler, Expr, Identifier, Stmt};
use ruff_python_ast::comparable::ComparableExpr;
use ruff_python_ast::visitor::{self, Visitor};
use ruff_text_size::{Ranged, TextRange};
use crate::core::symbols::{ClassSymbol, SymbolTable};
use crate::core::symbols::function_symbol::{Argument, ArgumentType, FunctionSymbol};
use crate::core::symbols::symbol_keys::{FunctionKey, SymbolKey, VariableKey, Wk};
use crate::threads::SessionInfo;
use crate::utils::HashSet;

pub type TypeArgs = Vec<Vec<EvaluationSymbolPtr>>;
pub type Bindings = Vec<(Wk<SymbolKey>, Vec<EvaluationSymbolPtr>)>;

/// Type parameters of a generic class and the type arguments it gives to its bases.
#[derive(Debug, Clone, Default)]
pub struct ClassGenerics {
    /// Its type variables, in order.
    pub params: Vec<Wk<SymbolKey>>,
    /// `class C(Base[X, T])`: (Base, [[X], [T]]).
    pub base_args: Vec<(Wk<SymbolKey>, TypeArgs)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecialForm {
    /// `Optional[X]`: X or None.
    Optional,
    /// `Union[A, B]`: A or B.
    Union,
    /// `Annotated[X, ...]`, `ClassVar[X]`, `Final[X]`...: X.
    Unwrap,
    /// `type[X]`, `Type[X]`: the class X itself.
    Type,
    /// `List[X]`, `Dict[K, V]`...: the class of `builtins` or `collections`.
    Alias(&'static str, &'static str),
    /// `Generic[T, ...]`: declares type parameters.
    Generic,
    /// `Protocol[T, ...]`: declares type parameters of a protocol.
    Protocol,
    /// `Callable[[A, B], R]`, `Callable[..., R]`: an instance of `builtins.function` with its
    /// signature (`ContextKey::Signature`).
    Callable,
    /// `Literal["a", 1]`: the types of its values (`str | int`).
    Literal,
    /// `Unpack[Ts]`: `*Ts`, a TypeVarTuple unpacked.
    Unpack,
    /// `Concatenate[...]`, `TypeGuard[...]`...: not modeled, evaluates to nothing as before.
    Opaque,
}

/// The parameters of a callable type.
#[derive(Debug, Clone, PartialEq)]
pub enum CallableParams {
    /// `...`, `Concatenate[...]`: any parameters.
    Any,
    /// `[A, B]`: one list of possible types per positional parameter.
    Positional(Vec<Vec<EvaluationSymbolPtr>>),
    /// `P`: a `ParamSpec`.
    ParamSpec(Wk<SymbolKey>),
    /// Those of this function (a `ParamSpec` bound to it).
    Of(Wk<SymbolKey>),
    /// `Concatenate[X, Y, P]`: the fixed leading parameters of the wrapped function before its `ParamSpec`.
    Concatenate(Vec<Vec<EvaluationSymbolPtr>>, Wk<SymbolKey>),
}

/// The signature of a callable type (`Callable[[A, B], R]`).
#[derive(Debug, Clone, PartialEq)]
pub struct CallableSignature {
    pub params: CallableParams,
    /// Possible types of the result.
    pub returns: Vec<EvaluationSymbolPtr>,
}

/// Whether `sym` is a `ParamSpec`: `P = ParamSpec("P")`.
pub fn is_param_spec(session: &SessionInfo, sym: SymbolKey) -> bool {
    let SymbolKey::Variable(v) = resolve_imports(session, sym) else { return false };
    session.st()[v].evaluations.iter().any(|eval| {
        let ptr = eval.symbol.get_symbol_ptr();
        if !(ptr.has_weak() && ptr.get_weak().instance == Some(true)) {
            return false;
        }
        ptr.upgrade_weak(session.st()).is_some_and(|class| {
            if !matches!(class, SymbolKey::Class(_)) {
                return false;
            }
            if session.st().name(class) != "ParamSpec" {
                return false;
            }
            TYPING_MODULES
                .iter()
                .any(|module| session.sync_odoo.match_tree_from_any_entry(class, (&[module], &["ParamSpec"])))
        })
    })
}

/// `ptr`, an instance of a callable type, with this signature.
fn with_signature(mut ptr: EvaluationSymbolPtr, signature: CallableSignature) -> EvaluationSymbolPtr {
    if !ptr.has_weak() {
        return ptr;
    }
    let context = &mut ptr.get_mut_weak().context;
    let signature = Arc::new(signature);
    context.insert(ContextKey::Signature, ContextValue::Signature(signature));
    ptr
}

/// The signature of the callable type `ptr` is an instance of, if any.
pub fn signature(ptr: &EvaluationSymbolPtr) -> Option<&CallableSignature> {
    if !ptr.has_weak() {
        return None;
    }
    match ptr.get_weak().context.get(ContextKey::Signature) {
        Some(ContextValue::Signature(signature)) => Some(signature),
        _ => None,
    }
}

/// An instance of `builtins.function` with this signature (`instance` as for the other types:
/// `true` in an annotation).
pub fn callable_type(session: &SessionInfo, signature: CallableSignature, instance: Option<bool>) -> Option<EvaluationSymbolPtr> {
    let &function = session.sync_odoo.get_symbol("", (&["builtins"], &["function"]), u32::MAX).last()?;
    let mut ptr = weak(function, instance);
    ptr.get_mut_weak().context.insert(ContextKey::Signature, ContextValue::Signature(Arc::new(signature)));
    Some(ptr)
}

const TYPING_MODULES: [&str; 2] = ["typing", "typing_extensions"];

/// The special form `sym` is, if any. `sym` must have been resolved through imports.
pub fn special_form(session: &SessionInfo, sym: SymbolKey) -> Option<SpecialForm> {
    let name = session.st().name(sym).to_string();
    if name == "type" {
        return session.sync_odoo.match_tree_from_any_entry(sym, (&["builtins"], &["type"])).then_some(SpecialForm::Type);
    }
    let form = match name.as_str() {
        "Optional" => SpecialForm::Optional,
        "Union" => SpecialForm::Union,
        "Annotated" | "ClassVar" | "Final" | "Required" | "NotRequired" | "ReadOnly" => SpecialForm::Unwrap,
        "Type" => SpecialForm::Type,
        "List" => SpecialForm::Alias("builtins", "list"),
        "Dict" => SpecialForm::Alias("builtins", "dict"),
        "Set" => SpecialForm::Alias("builtins", "set"),
        "FrozenSet" => SpecialForm::Alias("builtins", "frozenset"),
        "Tuple" => SpecialForm::Alias("builtins", "tuple"),
        "DefaultDict" => SpecialForm::Alias("collections", "defaultdict"),
        "OrderedDict" => SpecialForm::Alias("collections", "OrderedDict"),
        "Counter" => SpecialForm::Alias("collections", "Counter"),
        "Deque" => SpecialForm::Alias("collections", "deque"),
        "ChainMap" => SpecialForm::Alias("collections", "ChainMap"),
        "Generic" => SpecialForm::Generic,
        "Protocol" => SpecialForm::Protocol,
        "Callable" => SpecialForm::Callable,
        "Literal" => SpecialForm::Literal,
        "Unpack" => SpecialForm::Unpack,
        "Concatenate" | "TypeGuard" | "TypeIs" => SpecialForm::Opaque,
        _ => return None,
    };
    TYPING_MODULES
        .iter()
        .any(|module| session.sync_odoo.match_tree_from_any_entry(sym, (&[module], &[name.as_str()])))
        .then_some(form)
}

/// The `typing.cast` or `typing_extensions.cast` function `sym` names, through import aliases, modules
/// (`typing_extensions.cast`) and single-valued assignment aliases (`alias = cast`), also through an alias
/// declared after a function of the same module (which runs once the module is loaded). A variable with several
/// possible values is an alias only when every branch is a typing.cast. A re-export variable resolves to a
/// cast function for call validation.
pub fn cast_target(session: &mut SessionInfo, sym: SymbolKey) -> Option<SymbolKey> {
    if !matches!(sym, SymbolKey::Variable(_)) {
        return is_typing_cast_symbol(session, sym).then(|| normalize_cast_target(session, sym));
    }
    const MAX_ALIAS_DEPTH: usize = 32;
    let mut seen: Vec<SymbolKey> = Vec::new();
    cast_target_inner(session, sym, &mut seen, MAX_ALIAS_DEPTH)
}

fn is_typing_cast_symbol(session: &mut SessionInfo, symbol: SymbolKey) -> bool {
    session.st().name(symbol) == "cast"
        && TYPING_MODULES
            .iter()
            .any(|module| session.sync_odoo.match_tree_from_any_entry(symbol, (&[module], &["cast"])))
}

fn normalize_cast_target(session: &mut SessionInfo, target: SymbolKey) -> SymbolKey {
    if matches!(target, SymbolKey::Function(_)) {
        return target;
    }
    let SymbolKey::Variable(variable) = target else { return target };
    if let Some(function) = session.st()[variable]
        .evaluations
        .iter()
        .find_map(|evaluation| {
            evaluation
                .symbol
                .get_symbol_ptr()
                .upgrade_weak(session.st())
                .filter(|symbol| matches!(symbol, SymbolKey::Function(_)))
        })
    {
        return function;
    }
    for module in TYPING_MODULES {
        if let Some(function) = session
            .sync_odoo
            .get_symbol("", (&[module], &["cast"]), u32::MAX)
            .into_iter()
            .find(|symbol| matches!(symbol, SymbolKey::Function(_)))
        {
            return function;
        }
    }
    target
}

fn cast_target_inner(
    session: &mut SessionInfo,
    sym: SymbolKey,
    seen: &mut Vec<SymbolKey>,
    depth: usize,
) -> Option<SymbolKey> {
    if depth == 0 || seen.contains(&sym) {
        return None;
    }
    seen.push(sym);
    let result = cast_target_step(session, sym, seen, depth);
    seen.pop();
    result
}

fn cast_target_from_module_definition(
    session: &mut SessionInfo,
    file: crate::core::symbols::symbol_keys::SourceFileKey,
    definition: ModuleAliasDefinition,
    parent: SymbolKey,
    seen: &mut Vec<SymbolKey>,
    depth: usize,
) -> Option<SymbolKey> {
    match definition {
        ModuleAliasDefinition::Import { module, level, alias } => {
            let results = resolve_import_stmt(
                session,
                file.into(),
                module.as_ref(),
                std::slice::from_ref(&alias),
                level,
                None,
            );
            let mut candidates = results.into_iter().flat_map(|result| result.symbols);
            let first = candidates.next()?;
            let target = cast_target_inner(session, first, seen, depth - 1)?;
            for candidate in candidates {
                cast_target_inner(session, candidate, seen, depth - 1)?;
            }
            Some(target)
        }
        ModuleAliasDefinition::Value(value) => {
            let mut deps = vec![vec![], vec![], vec![]];
            let (evaluations, _) = Evaluation::eval_from_ast(
                session,
                &value,
                parent,
                &value.range().start(),
                false,
                &mut deps,
            );
            let mut target = None;
            for evaluation in evaluations {
                let candidate = evaluation.symbol.get_symbol_ptr().upgrade_weak(session.st())?;
                let candidate_target = cast_target_inner(session, candidate, seen, depth - 1)?;
                if target.is_none() {
                    target = Some(candidate_target);
                }
            }
            target
        }
    }
}

fn cast_target_step(
    session: &mut SessionInfo,
    sym: SymbolKey,
    seen: &mut Vec<SymbolKey>,
    depth: usize,
) -> Option<SymbolKey> {
    let current = sym;
    if matches!(current, SymbolKey::Variable(_)) {
        let resolved = resolve_imports_building(session, current);
        if resolved != current {
            if seen.contains(&resolved) {
                return None;
            }
            return cast_target_inner(session, resolved, seen, depth - 1);
        }
    }
    if is_typing_cast_symbol(session, current) {
        return Some(normalize_cast_target(session, current));
    }
    let SymbolKey::Variable(variable) = current else { return None };
    if session.st()[variable].evaluations.is_empty() {
        let file = session.st().get_file(current)?;
        let parent: SymbolKey = session.st()[variable].parent().into();
        let module_level = matches!(parent.typ(), SymType::FILE | SymType::PACKAGE(_) | SymType::CLASS);
        if module_level {
            let variable_range = session.st()[variable].range;
            // A module/class alias is often read before its own statement runs (from a function defined above it):
            // read the definition from the AST first, without cloning the AST or building the file when the
            // matched definition already settles whether it is a cast alias.
            if let Some(definition) = find_module_alias_definition(session, file, variable_range) {
                return cast_target_from_module_definition(session, file, definition, parent, seen, depth);
            }
            if session.st().build_status(file.into(), crate::constants::BuildSteps::ARCH_EVAL)
                != BuildStatus::IN_PROGRESS
            {
                crate::core::build_scheduler::BuildScheduler::build_now(
                    session,
                    file,
                    crate::constants::BuildSteps::ARCH_EVAL,
                );
            }
        }
    }
    let next_symbols: Vec<SymbolKey> = {
        let evaluations = &session.st()[variable].evaluations;
        if evaluations.is_empty() {
            return None;
        }
        let mut next_symbols = Vec::with_capacity(evaluations.len());
        for evaluation in evaluations {
            let ptr = evaluation.symbol.get_symbol_ptr();
            let next = ptr.upgrade_weak(session.st())?;
            // An annotated assignment stores its annotation's type evaluation beside the value's
            // (`alias: Any = cast`): a type instantiation is not an alternative callee.
            if matches!(next, SymbolKey::Variable(_) | SymbolKey::Class(_))
                && ptr.has_weak()
                && ptr.get_weak().instance == Some(true)
                && !matches!(ptr, EvaluationSymbolPtr::SELF(_))
            {
                continue;
            }
            if next == current {
                return None;
            }
            next_symbols.push(next);
        }
        next_symbols
    };
    let mut target = None;
    for next in next_symbols {
        let next_target = cast_target_inner(session, next, seen, depth - 1)?;
        if target.is_none() {
            target = Some(next_target);
        }
    }
    target
}

enum ModuleAliasDefinition {
    Import {
        module: Option<Identifier>,
        level: u32,
        alias: Alias,
    },
    Value(Expr),
}

enum TargetValue<'a> {
    NoMatch,
    Found(&'a Expr),
    Unselectable,
}

fn target_contains_range(expr: &Expr, range: TextRange) -> bool {
    match expr {
        Expr::Name(name) => name.range == range,
        Expr::Tuple(tuple) => tuple.elts.iter().any(|elt| target_contains_range(elt, range)),
        Expr::List(list) => list.elts.iter().any(|elt| target_contains_range(elt, range)),
        Expr::Starred(starred) => target_contains_range(&starred.value, range),
        _ => false,
    }
}

fn select_elements_value<'a>(elts: &[Expr], value: Option<&'a Expr>, range: TextRange) -> TargetValue<'a> {
    for (index, elt) in elts.iter().enumerate() {
        if !target_contains_range(elt, range) {
            continue;
        }
        if matches!(elt, Expr::Starred(_))
            || elts[..index].iter().any(|previous| matches!(previous, Expr::Starred(_)))
        {
            return TargetValue::Unselectable;
        }
        let rhs_elts: &[Expr] = match value {
            Some(Expr::Tuple(tuple)) => &tuple.elts,
            Some(Expr::List(list)) => &list.elts,
            _ => return TargetValue::Unselectable,
        };
        let Some(rhs_value) = rhs_elts.get(index) else {
            return TargetValue::Unselectable;
        };
        return select_target_value(elt, Some(rhs_value), range);
    }
    TargetValue::NoMatch
}

fn select_target_value<'a>(target: &Expr, value: Option<&'a Expr>, range: TextRange) -> TargetValue<'a> {
    match target {
        Expr::Name(name) if name.range == range => match value {
            Some(value) => TargetValue::Found(value),
            None => TargetValue::Unselectable,
        },
        Expr::Name(_) => TargetValue::NoMatch,
        Expr::Tuple(tuple) => select_elements_value(&tuple.elts, value, range),
        Expr::List(list) => select_elements_value(&list.elts, value, range),
        Expr::Starred(_) | Expr::Named(_) => {
            if target_contains_range(target, range) {
                TargetValue::Unselectable
            } else {
                TargetValue::NoMatch
            }
        }
        _ => TargetValue::NoMatch,
    }
}

struct NamedAliasVisitor<'a> {
    range: TextRange,
    value: Option<&'a Expr>,
}

impl<'a> Visitor<'a> for NamedAliasVisitor<'a> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if !matches!(stmt, Stmt::FunctionDef(_) | Stmt::ClassDef(_)) {
            visitor::walk_stmt(self, stmt);
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if self.value.is_some() {
            return;
        }
        match expr {
            Expr::Named(named)
                if matches!(named.target.as_ref(), Expr::Name(name) if name.range == self.range) =>
            {
                let value: &'a Expr = named.value.as_ref();
                self.value = Some(value);
            }
            Expr::Lambda(_) => {}
            _ => visitor::walk_expr(self, expr),
        }
    }
}

/// The module or class statement that binds the name at `range` (`alias = cast`, `from typing import cast`,
/// `late, _ = cast, None`, `alias := cast`), for a variable that has not been evaluated yet because its function is
/// evaluated before the statement.
fn find_module_alias_definition(session: &mut SessionInfo, file: crate::core::symbols::symbol_keys::SourceFileKey, range: TextRange) -> Option<ModuleAliasDefinition> {
    let path = session.st().file_path(file).to_string();
    let file_info = session.file_mgr().get_file_info(&path)?;
    let py_ast = session.file_mgr()[file_info].file_info_ast.ast.as_py_ast()?;
    fn walk(stmts: &[Stmt], range: TextRange) -> Option<ModuleAliasDefinition> {
        for stmt in stmts {
            match stmt {
                Stmt::Import(import) => {
                    if let Some(alias) = import.names.iter().find(|alias| alias.range == range) {
                        return Some(ModuleAliasDefinition::Import { module: None, level: 0, alias: alias.clone() });
                    }
                }
                Stmt::ImportFrom(import) => {
                    if let Some(alias) = import.names.iter().find(|alias| alias.range == range) {
                        return Some(ModuleAliasDefinition::Import {
                            module: import.module.clone(),
                            level: import.level,
                            alias: alias.clone(),
                        });
                    }
                }
                Stmt::Assign(assign) => {
                    let assign_value: &Expr = &assign.value;
                    for target in assign.targets.iter() {
                        match select_target_value(target, Some(assign_value), range) {
                            TargetValue::Found(value) => return Some(ModuleAliasDefinition::Value(value.clone())),
                            TargetValue::Unselectable => return None,
                            TargetValue::NoMatch => {}
                        }
                    }
                }
                Stmt::AnnAssign(assign) => {
                    match select_target_value(&assign.target, assign.value.as_deref(), range) {
                        TargetValue::Found(value) => return Some(ModuleAliasDefinition::Value(value.clone())),
                        TargetValue::Unselectable => return None,
                        TargetValue::NoMatch => {}
                    }
                }
                Stmt::If(if_stmt) => {
                    if let Some(found) = walk(&if_stmt.body, range) {
                        return Some(found);
                    }
                    for clause in if_stmt.elif_else_clauses.iter() {
                        if let Some(found) = walk(&clause.body, range) {
                            return Some(found);
                        }
                    }
                }
                Stmt::Try(try_stmt) => {
                    if let Some(found) = walk(&try_stmt.body, range)
                        .or_else(|| walk(&try_stmt.orelse, range))
                        .or_else(|| walk(&try_stmt.finalbody, range))
                    {
                        return Some(found);
                    }
                    for handler in try_stmt.handlers.iter() {
                        let ExceptHandler::ExceptHandler(handler) = handler;
                        if let Some(found) = walk(&handler.body, range) {
                            return Some(found);
                        }
                    }
                }
                Stmt::With(with_stmt) => {
                    if let Some(found) = walk(&with_stmt.body, range) {
                        return Some(found);
                    }
                }
                Stmt::For(for_stmt) => {
                    if let Some(found) = walk(&for_stmt.body, range).or_else(|| walk(&for_stmt.orelse, range)) {
                        return Some(found);
                    }
                }
                Stmt::While(while_stmt) => {
                    if let Some(found) = walk(&while_stmt.body, range).or_else(|| walk(&while_stmt.orelse, range)) {
                        return Some(found);
                    }
                }
                Stmt::Match(match_stmt) => {
                    for case in match_stmt.cases.iter() {
                        if let Some(found) = walk(&case.body, range) {
                            return Some(found);
                        }
                    }
                }
                Stmt::FunctionDef(_) | Stmt::ClassDef(_) => {},
                _ => {},
            }
            let mut named = NamedAliasVisitor { range, value: None };
            named.visit_stmt(stmt);
            if let Some(value) = named.value {
                return Some(ModuleAliasDefinition::Value(value.clone()));
            }
        }
        None
    }
    walk(py_ast.get_stmts(), range)
}

/// `typing.cast` or `typing_extensions.cast` (`sym` may be an alias or an import through another module).
pub fn is_cast(session: &mut SessionInfo, sym: SymbolKey) -> bool {
    cast_target(session, sym).is_some()
}

/// `typing.LiteralString` (PEP 675): a subtype of `str`, for the server `str` itself, so that the overloads of the
/// methods of `str` (`(self: LiteralString) -> LiteralString` and `(self) -> str`) give the same type.
pub fn is_literal_string(session: &SessionInfo, sym: SymbolKey) -> bool {
    let sym = resolve_imports(session, sym);
    session.st().name(sym) == "LiteralString"
        && TYPING_MODULES.iter().any(|module| session.sync_odoo.match_tree_from_any_entry(sym, (&[module], &["LiteralString"])))
}

/// Follows import variables (`from typing import Optional`) to the symbol they import.
pub fn resolve_imports(session: &SessionInfo, sym: SymbolKey) -> SymbolKey {
    let mut current = sym;
    for _ in 0..16 {
        let SymbolKey::Variable(v) = current else { break };
        let var = &session.st()[v];
        if !var.is_import_variable || var.evaluations.len() != 1 {
            break;
        }
        match var.evaluations[0].symbol.get_symbol_ptr().upgrade_weak(session.st()) {
            Some(next) if next != current => current = next,
            _ => break,
        }
    }
    current
}

/// `resolve_imports`, evaluating on the way an import that is not yet: in a cycle of imports
/// between stubs (`typing_extensions`, `collections.abc`, `_typeshed`...), a file may be
/// evaluated before the files it imports from, and a special form (`Callable` re-exported by
/// `collections.abc`) would not be recognized.
pub fn resolve_imports_building(session: &mut SessionInfo, sym: SymbolKey) -> SymbolKey {
    let mut current = sym;
    for _ in 0..16 {
        let SymbolKey::Variable(v) = current else { break };
        if !session.st()[v].is_import_variable {
            break;
        }
        if session.st()[v].evaluations.is_empty()
            && let Some(file) = session.st().get_file(current)
            && session.st().build_status(file.into(), crate::constants::BuildSteps::ARCH_EVAL) != BuildStatus::IN_PROGRESS
        {
            crate::core::build_scheduler::BuildScheduler::build_now(session, file, crate::constants::BuildSteps::ARCH_EVAL);
        }
        let var = &session.st()[v];
        if var.evaluations.len() != 1 {
            break;
        }
        match var.evaluations[0].symbol.get_symbol_ptr().upgrade_weak(session.st()) {
            Some(next) if next != current => current = next,
            _ => break,
        }
    }
    current
}

/// Whether `sym` is a type variable: `T = TypeVar("T")`, or a PEP 695 type parameter.
pub fn is_type_var(session: &SessionInfo, sym: SymbolKey) -> bool {
    let SymbolKey::Variable(v) = resolve_imports(session, sym) else { return false };
    let var = &session.st()[v];
    if var.is_type_param {
        return true;
    }
    var.evaluations.iter().any(|eval| {
        let ptr = eval.symbol.get_symbol_ptr();
        if !(ptr.has_weak() && ptr.get_weak().instance == Some(true)) {
            return false;
        }
        ptr.upgrade_weak(session.st()).is_some_and(|class| {
            if !matches!(class, SymbolKey::Class(_)) {
                return false;
            }
            // a TypeVarTuple is bound as a whole, to the types of several arguments (see `unpacked`)
            let name = session.st().name(class).to_string();
            if name != "TypeVar" && name != "TypeVarTuple" {
                return false;
            }
            TYPING_MODULES
                .iter()
                .any(|module| session.sync_odoo.match_tree_from_any_entry(class, (&[module], &[name.as_str()])))
        })
    })
}

/// The type variable `ptr` points to, normalized through imports.
pub fn type_var_of(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> Option<Wk<SymbolKey>> {
    let sym = ptr.upgrade_weak(session.st())?;
    is_type_var(session, sym).then(|| resolve_imports(session, sym).into())
}

pub fn type_args(ptr: &EvaluationSymbolPtr) -> Option<&TypeArgs> {
    if !ptr.has_weak() {
        return None;
    }
    match ptr.get_weak().context.get(ContextKey::TypeArgs) {
        Some(ContextValue::TypeArgs(args)) => Some(args),
        _ => None,
    }
}

pub fn bindings(context: &Context) -> Option<&Bindings> {
    match context.get(ContextKey::TypeBindings) {
        Some(ContextValue::TypeBindings(bindings)) => Some(bindings),
        _ => None,
    }
}

/// `ptr` with these type arguments.
pub fn with_type_args(mut ptr: EvaluationSymbolPtr, args: TypeArgs) -> EvaluationSymbolPtr {
    if ptr.has_weak() && !args.is_empty() {
        ptr.get_mut_weak().context.insert(ContextKey::TypeArgs, ContextValue::TypeArgs(args));
    }
    ptr
}

/// `ptr` with `Self` in its type arguments (`list[Self]`, `dict[str, Self]`, nested) replaced by `receiver`.
pub fn replace_self_args(ptr: EvaluationSymbolPtr, receiver: &EvaluationSymbolPtr) -> EvaluationSymbolPtr {
    fn contains_self(ptr: &EvaluationSymbolPtr) -> bool {
        matches!(ptr, EvaluationSymbolPtr::SELF(_)) || type_args(ptr).is_some_and(|args| args.iter().flatten().any(contains_self))
    }
    let Some(args) = type_args(&ptr).cloned() else { return ptr };
    if !args.iter().flatten().any(contains_self) {
        return ptr;
    }
    let replaced: TypeArgs = args.into_iter().map(|alternatives| alternatives.into_iter().map(|alternative| match alternative {
        EvaluationSymbolPtr::SELF(_) => receiver.clone(),
        other => replace_self_args(other, receiver),
    }).collect()).collect();
    with_type_args(ptr, replaced)
}

fn generics_of<'a>(session: &'a SessionInfo, class: SymbolKey) -> Option<&'a ClassGenerics> {
    let SymbolKey::Class(c) = class else { return None };
    session.st()[c].generics.as_deref()
}

/// Whether `class` declares type parameters (`class Box(Generic[T])`, `class Box[T]`): `str`, which only gives
/// arguments to its bases (`Sequence[str]`), does not.
pub fn has_type_params(session: &SessionInfo, class: SymbolKey) -> bool {
    generics_of(session, class).is_some_and(|generics| !generics.params.is_empty())
}

/// Whether a member found on `owner` of an object of class `receiver` may depend on type
/// variables: one of them is generic, or the object has type arguments.
pub fn may_bind(session: &SessionInfo, receiver: SymbolKey, owner: SymbolKey, has_args: bool) -> bool {
    has_args || generics_of(session, receiver).is_some() || generics_of(session, owner).is_some()
}

/// The module among `modules` whose symbol named `name` (a special form, a class or a function, reached through
/// `from ... import ... as ...` aliases) `ptr` is.
pub fn imported_symbol_module(session: &mut SessionInfo, ptr: &EvaluationSymbolPtr, name: &str, modules: &[&'static str]) -> Option<&'static str> {
    // a class or a function is what it is: only a variable (an import, an alias) leads elsewhere
    if let Some(symbol @ (SymbolKey::Class(_) | SymbolKey::Function(_))) = ptr.upgrade_weak(session.st())
        && session.st().name(symbol) != name
    {
        return None;
    }
    let followed = SymbolTable::follow_imported_ref(ptr, session, None);
    for followed in followed {
        let Some(symbol) = followed.upgrade_weak(session.st()) else { continue };
        if session.st().name(symbol) != name {
            continue;
        }
        for &module in modules {
            if session.sync_odoo.match_tree_from_any_entry(symbol, (&[module], &[name])) {
                return Some(module);
            }
        }
    }
    None
}

/// Whether `class` is `builtins.tuple`.
pub fn is_tuple(session: &SessionInfo, class: SymbolKey) -> bool {
    matches!(class, SymbolKey::Class(_))
        && session.st().name(class) == "tuple"
        && session.sync_odoo.match_tree_from_any_entry(class, (&["builtins"], &["tuple"]))
}

/// Whether `ptr` is an object of the machinery of `typing`: what `Self`, a bare `Callable`,
/// an explicit `TypeAlias` or a `NewType` evaluate to where they are not understood.
pub fn is_typing_internal(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> bool {
    ptr.upgrade_weak(session.st()).is_some_and(|symbol| {
        matches!(symbol, SymbolKey::Class(_))
            && ["_SpecialForm", "NewType"].iter().any(|name| {
                session.st().name(symbol) == name && session.sync_odoo.match_tree_from_any_entry(symbol, (&["typing"], &[name]))
            })
    })
}

/// Whether these alternatives are `...` (the second type argument of `tuple[X, ...]`).
pub fn is_ellipsis(session: &SessionInfo, alternatives: &[EvaluationSymbolPtr]) -> bool {
    !alternatives.is_empty()
        && alternatives.iter().all(|a| {
            a.upgrade_weak(session.st())
                .is_some_and(|s| session.sync_odoo.match_tree_from_any_entry(s, (&["builtins"], &["Ellipsis"])))
        })
}

/// Whether `class` is a `TypedDict` class (a class whose base was `TypedDict`, directly or through a base, or a
/// functional `TypedDict(...)`).
pub fn is_typed_dict(session: &SessionInfo, class: SymbolKey) -> bool {
    fn check(session: &SessionInfo, class: SymbolKey, seen: &mut HashSet<SymbolKey>) -> bool {
        let SymbolKey::Class(c) = class else { return false };
        if !seen.insert(class) { return false; }
        if session.st()[c].is_typed_dict { return true; }
        session.st()[c].bases.iter().filter_map(|b| b.upgrade(session.st())).any(|b| check(session, b.into(), seen))
    }
    check(session, class, &mut HashSet::default())
}

/// Whether `target` is a base of `class`, at any depth: told without binding the type variables on the way.
fn reaches_base(session: &SessionInfo, class: SymbolKey, target: SymbolKey) -> bool {
    let mut stack = vec![class];
    let mut visited = HashSet::default();
    while let Some(class) = stack.pop() {
        if class == target {
            return true;
        }
        let SymbolKey::Class(c) = class else { continue };
        if !visited.insert(class) {
            continue;
        }
        if let Some(generics) = generics_of(session, class) {
            stack.extend(generics.base_args.iter().filter_map(|(base, _)| base.upgrade(session.st())));
        }
        stack.extend(session.st()[c].bases.iter().filter_map(|base| base.upgrade(session.st())).map(SymbolKey::from));
    }
    false
}

/// The type arguments `receiver` with `args` gives to its base `target`, through the bases and their type
/// arguments (`class Pair(NamedTuple)` gives `tuple[int, Probe]` to `tuple`).
pub fn type_args_for_base(session: &SessionInfo, receiver: SymbolKey, args: Option<&TypeArgs>, target: SymbolKey) -> Option<TypeArgs> {
    let params_of = |class: SymbolKey| generics_of(session, class).map(|g| g.params.clone()).unwrap_or_default();
    let receiver_args = args.cloned().unwrap_or_default();
    if receiver == target {
        return Some(receiver_args);
    }
    if !reaches_base(session, receiver, target) {
        return None;
    }
    let first = bind_args(session, receiver, params_of(receiver), receiver_args.clone());
    let mut queue = std::collections::VecDeque::from([(receiver, receiver_args, first)]);
    let mut visited = HashSet::default();
    while let Some((class, class_args, env)) = queue.pop_front() {
        if class == target {
            return Some(class_args);
        }
        if !visited.insert(class) {
            continue;
        }
        let SymbolKey::Class(c) = class else { continue };
        let mut with_args = HashSet::default();
        if let Some(generics) = generics_of(session, class) {
            for (base, base_args) in generics.base_args.iter() {
                let Some(base) = base.upgrade(session.st()) else { continue };
                with_args.insert(base);
                let substituted: TypeArgs = base_args.iter().map(|alts| substitute_all(session, alts, &env)).collect();
                let base_env = bind_args(session, base, params_of(base), substituted.clone());
                queue.push_back((base, substituted, base_env));
            }
        }
        for base in session.st()[c].bases.iter().filter_map(|b| b.upgrade(session.st())) {
            let base: SymbolKey = base.into();
            if !with_args.contains(&base) {
                let base_env = bind_args(session, base, params_of(base), vec![]);
                queue.push_back((base, vec![], base_env));
            }
        }
    }
    None
}

/// The type arguments of `tuple` for an object of `class` with `args`: `tuple[A, B]` itself, or a `NamedTuple`
/// class that gives its fields to `tuple`.
pub fn tuple_type_args(session: &mut SessionInfo, class: SymbolKey, args: Option<&TypeArgs>) -> Option<TypeArgs> {
    if is_tuple(session, class) {
        return args.cloned();
    }
    let tuple = session.sync_odoo.get_ts_tuple().upgrade(session.st())?;
    if class == tuple {
        return args.cloned();
    }
    let result = type_args_for_base(session, class, args, tuple)?;
    // a subclass with its own `__iter__` or `__getitem__` decides what its items are
    for method in ["__iter__", "__getitem__"] {
        let (members, _) = SymbolTable::get_member_symbol(session, class, method, None, true, false, true, false, false);
        if members.first().is_some_and(|&member| owner_class(session, member) != Some(tuple)) {
            return None;
        }
    }
    Some(result)
}

/// `1` or `-1` written as a literal.
fn literal_index(index: &ruff_python_ast::Expr) -> Option<i64> {
    use ruff_python_ast::{Expr, UnaryOp};
    match index {
        Expr::NumberLiteral(number) => number.value.as_int()?.as_i64(),
        Expr::UnaryOp(unary) if unary.op == UnaryOp::USub => literal_index(&unary.operand).map(|value| -value),
        _ => None,
    }
}

/// `ptr`, a container, marked as empty (`ContextKey::KnownEmpty`).
pub fn as_empty(mut ptr: EvaluationSymbolPtr) -> EvaluationSymbolPtr {
    if ptr.has_weak() {
        ptr.get_mut_weak().context.insert(ContextKey::KnownEmpty, ContextValue::BOOLEAN(true));
    }
    ptr
}

pub fn is_known_empty(ptr: &EvaluationSymbolPtr) -> bool {
    ptr.has_weak() && ptr.get_weak().context.contains_key(&ContextKey::KnownEmpty)
}

/// `ptr`, a `bool`, marked as the literal `False` (`ContextKey::KnownFalse`).
pub fn as_false(mut ptr: EvaluationSymbolPtr) -> EvaluationSymbolPtr {
    if ptr.has_weak() {
        ptr.get_mut_weak().context.insert(ContextKey::KnownFalse, ContextValue::BOOLEAN(true));
    }
    ptr
}

pub fn is_known_false(ptr: &EvaluationSymbolPtr) -> bool {
    ptr.has_weak() && ptr.get_weak().context.contains_key(&ContextKey::KnownFalse)
}

/// Whether `ptr` or a type in its arguments is marked as `False`, in the order of the text.
fn false_marks(ptr: &EvaluationSymbolPtr, marks: &mut Vec<bool>) {
    marks.push(is_known_false(ptr));
    type_args(ptr).into_iter().flatten().flatten().for_each(|arg| false_marks(arg, marks));
}

/// `ptr` with a plain `bool` for each `False`, in its type arguments too.
pub fn without_false(ptr: &EvaluationSymbolPtr) -> EvaluationSymbolPtr {
    fn has_false(ptr: &EvaluationSymbolPtr) -> bool {
        is_known_false(ptr) || type_args(ptr).is_some_and(|args| args.iter().flatten().any(has_false))
    }
    let mut ptr = ptr.clone();
    if has_false(&ptr) {
        ptr.get_mut_weak().context.remove(ContextKey::KnownFalse);
        if let Some(args) = type_args(&ptr) {
            let args = args.iter().map(|types| types.iter().map(without_false).collect()).collect();
            ptr = with_type_args(ptr, args);
        }
    }
    ptr
}

/// `known`, which is of the same type as `other`, for the values of both: `False` beside `True` is a plain `bool`.
fn merge_false(known: &mut EvaluationSymbolPtr, other: &EvaluationSymbolPtr) {
    let (mut marks, mut others) = (vec![], vec![]);
    false_marks(known, &mut marks);
    if !marks.contains(&true) {
        return;
    }
    false_marks(other, &mut others);
    if marks != others {
        *known = without_false(known);
    }
}

/// Adds `ptr` to `types` unless it is there; `False` and `True` are one type, `bool` (`tuple[bool, int]` of `(False, 1)` and
/// `(True, 2)`).
pub fn add_type(types: &mut Vec<EvaluationSymbolPtr>, ptr: EvaluationSymbolPtr) {
    if !types.iter_mut().any(|known| merge_equal(known, &ptr)) {
        types.push(ptr);
    }
}

/// Whether `known` and `ptr` are equal but for what is known to be `False`; `known` then stands for both.
pub fn merge_equal(known: &mut EvaluationSymbolPtr, ptr: &EvaluationSymbolPtr) -> bool {
    if known == ptr {
        return true;
    }
    let is_same_symbol = known.has_weak() && ptr.has_weak() && known.get_weak().weak == ptr.get_weak().weak;
    let is_equal = is_same_symbol && without_false(known) == without_false(ptr);
    if is_equal {
        merge_false(known, ptr);
    }
    is_equal
}

/// Marks `ptr` as a value that may be of a type that is not known (`ContextKey::BesideUnknownValue`).
pub fn mark_beside_unknown_value(ptr: &mut EvaluationSymbolPtr) {
    if ptr.has_weak() {
        ptr.get_mut_weak().context.insert(ContextKey::BesideUnknownValue, ContextValue::BOOLEAN(true));
    }
}

pub fn is_beside_unknown_value(ptr: &EvaluationSymbolPtr) -> bool {
    ptr.has_weak() && matches!(ptr.get_weak().context.get(ContextKey::BesideUnknownValue), Some(ContextValue::BOOLEAN(true)))
}

/// Whether `ptr` tells no type: `Any`, or the result of a call that its hook does not know (`mapped(func)`).
pub fn is_nothing(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> bool {
    match ptr {
        EvaluationSymbolPtr::ANY => true,
        EvaluationSymbolPtr::WEAK(weak) => weak.weak.upgrade(session.st()).is_none(),
        _ => false,
    }
}

/// Marks `ptr`, the only type known of what a function returns, when another `return` of it gave nothing: its items stay
/// known, but a member that it has not may be one of the other type.
pub fn mark_with_unknown_exit(ptr: &mut EvaluationSymbolPtr) {
    if ptr.has_weak() && !is_beside_unknown_value(ptr) {
        ptr.get_mut_weak().context.insert(ContextKey::BesideUnknownValue, ContextValue::BOOLEAN(false));
    }
}

/// Whether the value may be of a type that is not known, beside that of `ptr`.
pub fn may_be_of_unknown_type(ptr: &EvaluationSymbolPtr) -> bool {
    is_open_union_alternative(ptr) || (ptr.has_weak() && ptr.get_weak().context.contains_key(&ContextKey::BesideUnknownValue))
}

/// `object`: a value of this declared type may be of any.
pub fn is_object(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> bool {
    ptr.upgrade_weak(session.st()).is_some_and(|symbol| matches!(symbol, SymbolKey::Class(_))
        && session.st().name(symbol) == "object" && session.sync_odoo.match_tree_from_any_entry(symbol, (&["builtins"], &["object"])))
}

/// Whether an object of `ptr`, one type of a union without a known member (`__getitem__`), may have it: that of a name that is
/// not found or a type variable, of `object`, of a class with a base that is not known.
pub fn may_have_any_member(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> bool {
    match ptr.upgrade_weak(session.st()) {
        Some(SymbolKey::Variable(_)) => true,
        Some(SymbolKey::Class(class)) => {
            is_object(session, ptr) || crate::core::constructors::resolution_order(session, class, 0).is_none()
        }
        _ => false,
    }
}

/// The sequences that are subscripted with a number or a slice only. Not their subclasses: one may take a key too.
const SEQUENCES: [(&str, &str); 6] = [
    ("builtins", "list"),
    ("builtins", "bytes"),
    ("builtins", "bytearray"),
    ("builtins", "range"),
    ("typing", "Sequence"),
    ("typing", "MutableSequence"),
];

/// Whether `ptr`, one type of a union, surely has no item at `index`: the item is that of another type. An empty
/// container, a tuple of one item at another index, a sequence or a string with the key of a mapping (`x["key"]`).
pub fn lacks_item(session: &mut SessionInfo, ptr: &EvaluationSymbolPtr, index: &ruff_python_ast::Expr) -> bool {
    let Some(class) = ptr.upgrade_weak(session.st()) else { return false };
    if is_known_empty(ptr) {
        return true;
    }
    if index.is_string_literal_expr() {
        return is_tuple(session, class)
            || session.sync_odoo.get_ts_string().upgrade(session.st()) == Some(class)
            || SEQUENCES.iter().any(|&(module, name)| {
                session.st().name(class) == name && session.sync_odoo.match_tree_from_any_entry(class, (&[module], &[name]))
            });
    }
    match type_args(ptr).map(Vec::as_slice) {
        Some([only]) if is_tuple(session, class) && !only.iter().any(is_unpacked) =>
            literal_index(index).is_some_and(|index| !matches!(index, 0 | -1)),
        _ => false,
    }
}

/// The item at index `index` (an integer literal, negative from the end; any other expression is the union
/// of the element types) of a tuple of several types (`tuple[A, B]`): its alternatives, empty when out of range,
/// `EvaluationSymbolPtr::ANY` when the type at this index is unknown. `None` when `args` is not such a tuple or
/// `index` is a slice.
pub fn tuple_item(session: &SessionInfo, args: Option<&TypeArgs>, index: &ruff_python_ast::Expr) -> Option<Vec<EvaluationSymbolPtr>> {
    let args = args?;
    if args.len() < 2 || (args.len() == 2 && is_ellipsis(session, &args[1])) {
        return None;
    }
    if index.is_slice_expr() {
        return None;
    }
    let Some(index) = literal_index(index) else {
        // A non-literal index: the value may be the item of any position.
        let mut alternatives: Vec<EvaluationSymbolPtr> = vec![];
        for position in args.iter() {
            for alternative in position.iter() {
                if is_item_type(session, alternative) && !alternatives.contains(alternative) {
                    alternatives.push(alternative.clone());
                }
            }
        }
        return Some(merge_alternatives(session, alternatives));
    };
    let index = if index < 0 { args.len() as i64 + index } else { index };
    let Some(alternatives) = usize::try_from(index).ok().and_then(|i| args.get(i)) else { return Some(vec![]) };
    let known: Vec<EvaluationSymbolPtr> = alternatives.iter().filter(|p| is_item_type(session, p)).cloned().collect();
    Some(if known.is_empty() { vec![EvaluationSymbolPtr::ANY] } else { known })
}

/// Whether `ptr`, a type argument of a tuple, says what the item is: a type or `None`, no unbound type variable.
pub fn is_item_type(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> bool {
    matches!(ptr, EvaluationSymbolPtr::NONE) || (ptr.has_weak() && type_var_of(session, ptr).is_none())
}

/// The type parameters `params` of `class` bound to its type arguments `args`, by position.
/// `tuple` has one parameter for its items: `tuple[X]`, `tuple[X, ...]` and `tuple[X, X]`
/// bind it to X; a tuple of different types (`tuple[A, B]`) binds nothing (its items are
/// known only by unpacking). More arguments than parameters bind nothing.
fn bind_args(session: &SessionInfo, class: SymbolKey, params: Vec<Wk<SymbolKey>>, mut args: TypeArgs) -> Bindings {
    if args.len() > 1 && is_tuple(session, class) {
        if (args.len() == 2 && is_ellipsis(session, &args[1])) || args.iter().all(|a| *a == args[0]) {
            args.truncate(1);
        } else {
            // `(False, True)`: of one type, `bool`
            args = args.iter().map(|types| types.iter().map(without_false).collect()).collect();
            if !args.iter().all(|a| *a == args[0]) {
                return vec![];
            }
            args.truncate(1);
        }
    }
    if args.len() > params.len() {
        return vec![];
    }
    params.into_iter().zip(args).filter(|(_, types)| !types.is_empty()).collect()
}

/// The values of the type variables of `owner`, for an object of class `receiver` with
/// type arguments `args`. Walks the bases from `receiver`, substituting the type
/// arguments each class gives to its bases; each class gets its own bindings, as stubs
/// reuse the same type variable in unrelated classes.
pub fn bindings_for(session: &SessionInfo, receiver: SymbolKey, args: Option<&TypeArgs>, owner: SymbolKey) -> Bindings {
    let params_of = |class: SymbolKey| generics_of(session, class).map(|g| g.params.clone()).unwrap_or_default();
    // a `False` that a tuple holds stays there, another may take its place in a list or a dict
    let args = args.map(|args| match is_tuple(session, receiver) {
        true => args.clone(),
        false => args.iter().map(|types| types.iter().map(without_false).collect()).collect(),
    });
    let first = bind_args(session, receiver, params_of(receiver), args.unwrap_or_default());
    let mut queue = std::collections::VecDeque::from([(receiver, first)]);
    let mut visited = HashSet::default();
    while let Some((class, env)) = queue.pop_front() {
        if class == owner {
            return env;
        }
        if !visited.insert(class) {
            continue;
        }
        let SymbolKey::Class(c) = class else { continue };
        let mut with_args = HashSet::default();
        if let Some(generics) = generics_of(session, class) {
            for (base, base_args) in generics.base_args.iter() {
                let Some(base) = base.upgrade(session.st()) else { continue };
                with_args.insert(base);
                let substituted = base_args.iter().map(|alts| substitute_all(session, alts, &env)).collect();
                queue.push_back((base, bind_args(session, base, params_of(base), substituted)));
            }
        }
        for base in session.st()[c].bases.iter().filter_map(|b| b.upgrade(session.st())) {
            let base: SymbolKey = base.into();
            if !with_args.contains(&base) {
                queue.push_back((base, vec![]));
            }
        }
    }
    vec![]
}

/// The number of parameters of `f` when each of them is positional and required: a list of types says all of its
/// signature then. `None` with a default value, `*args`, `**kwargs` or a keyword-only parameter.
fn required_positional_count(session: &SessionInfo, f: FunctionKey) -> Option<usize> {
    let args = &session.st()[f].args;
    args.iter()
        .all(|arg| matches!(arg.arg_type, ArgumentType::POS_ONLY | ArgumentType::ARG) && arg.default_value.is_none())
        .then_some(args.len())
}

pub fn substitute_all(session: &SessionInfo, ptrs: &[EvaluationSymbolPtr], bindings: &Bindings) -> Vec<EvaluationSymbolPtr> {
    ptrs.iter().flat_map(|ptr| substitute(session, ptr, bindings)).collect()
}

/// `ptr` with its type variables replaced by their values: a type variable becomes its
/// possible types, type arguments are substituted recursively.
pub fn substitute(session: &SessionInfo, ptr: &EvaluationSymbolPtr, bindings: &Bindings) -> Vec<EvaluationSymbolPtr> {
    if bindings.is_empty() {
        return vec![ptr.clone()];
    }
    // `Callable[P, R]`: its parameters and result; a `ParamSpec` bound to a function gives its parameters.
    if let Some(callable) = signature(ptr) {
        let params = match &callable.params {
            CallableParams::Positional(params) => {
                CallableParams::Positional(params.iter().map(|alts| substitute_all(session, alts, bindings)).collect())
            },
            CallableParams::ParamSpec(var) => {
                match bindings.iter().find(|(v, _)| v == var).and_then(|(_, values)| values.first()) {
                    Some(function) if matches!(function.upgrade_weak(session.st()), Some(SymbolKey::Function(_))) => CallableParams::Of(function.get_weak().weak),
                    Some(bound) if let Some(signature) = signature(bound) => signature.params.clone(),
                    _ => callable.params.clone(),
                }
            },
            CallableParams::Concatenate(prefix, var) => {
                let mut params: Vec<Vec<EvaluationSymbolPtr>> = prefix
                    .iter()
                    .map(|alternatives| substitute_all(session, alternatives, bindings))
                    .collect();
                match bindings.iter().find(|(v, _)| v == var).and_then(|(_, values)| values.first()) {
                    Some(function) if matches!(function.upgrade_weak(session.st()), Some(SymbolKey::Function(_))) => {
                        match function.upgrade_weak(session.st()) {
                            Some(SymbolKey::Function(function)) if let Some(count) = required_positional_count(session, function) => {
                                params.extend((0..count).map(|_| vec![]));
                                CallableParams::Positional(params)
                            }
                            _ => CallableParams::Any,
                        }
                    },
                    Some(bound) if let Some(signature) = signature(bound) => {
                        match &signature.params {
                            CallableParams::Positional(tail) => {
                                params.extend(tail.iter().cloned());
                                CallableParams::Positional(params)
                            }
                            _ => CallableParams::Any,
                        }
                    },
                    _ => CallableParams::Concatenate(prefix.clone(), *var),
                }
            },
            other => other.clone(),
        };
        let returns = substitute_all(session, &callable.returns, bindings);
        return vec![with_signature(ptr.clone(), CallableSignature { params, returns })];
    }
    if let Some(var) = type_var_of(session, ptr) {
        return match bindings.iter().find(|(v, _)| *v == var) {
            // `-> type[T]`: the class itself.
            Some((_, types)) if ptr.get_weak().instance == Some(false) => types.iter().cloned().map(|mut t| {
                if t.has_weak() {
                    t.get_mut_weak().instance = Some(false);
                }
                t
            }).collect(),
            Some((_, types)) => types.clone(),
            None => vec![ptr.clone()],
        };
    }
    match type_args(ptr) {
        Some(args) => {
            let mut substituted: TypeArgs = vec![];
            for alts in args.iter() {
                // `tuple[*Ts]` with `Ts` bound to the types of several arguments: those types
                if let [only] = alts.as_slice()
                    && is_unpacked(only)
                    && let Some(var) = type_var_of(session, only)
                    && let Some((_, packs)) = bindings.iter().find(|(v, _)| *v == var)
                    && let [pack] = packs.as_slice()
                    && let Some(items) = type_args(pack) {
                        substituted.extend(items.iter().cloned());
                        continue;
                    }
                substituted.push(substitute_all(session, alts, bindings));
            }
            vec![with_type_args(ptr.clone(), substituted)]
        }
        None => vec![ptr.clone()],
    }
}

/// `ptr` as `*ptr` in a type (`tuple[*Ts]`, `*args: *Ts`).
pub fn unpacked(mut ptr: EvaluationSymbolPtr) -> EvaluationSymbolPtr {
    if ptr.has_weak() {
        ptr.get_mut_weak().context.insert(ContextKey::Unpacked, ContextValue::BOOLEAN(true));
    }
    ptr
}

/// Whether `ptr` is unpacked in a type (see `unpacked`).
pub fn is_unpacked(ptr: &EvaluationSymbolPtr) -> bool {
    ptr.has_weak() && ptr.get_weak().context.get(ContextKey::Unpacked).is_some()
}

/// The class `member` is defined in.
/// The type parameters of `class`.
pub fn params_of(session: &SessionInfo, class: SymbolKey) -> Vec<Wk<SymbolKey>> {
    generics_of(session, class).map(|g| g.params.clone()).unwrap_or_default()
}

/// The declared types of the parameter `index` of `f` (the first is `self`), as instances, and its annotation.
pub fn param_types(session: &mut SessionInfo, f: FunctionKey, index: usize) -> Option<(Vec<EvaluationSymbolPtr>, Option<Box<ruff_python_ast::Expr>>)> {
    let func = &session.st()[f];
    let arg = func.args.iter().filter(|arg| matches!(arg.arg_type, ArgumentType::POS_ONLY | ArgumentType::ARG)).nth(index)?;
    let (variable, annotation, position) = (arg.symbol.upgrade(session.st())?, arg.annotation.clone(), func.body_range.start());
    let Some(expression) = annotation.as_deref() else { return Some((vec![], None)) };
    if session.st()[variable].evaluations.is_empty() {
        let (evals, _) = Evaluation::eval_annotation_of_function(session, expression, f, f, &position, &mut vec![vec![], vec![]]);
        session.st_mut()[variable].evaluations = evals;
    }
    let types = session.st()[variable].evaluations.iter().map(|eval| eval.symbol.get_symbol_ptr().clone()).collect();
    Some((types, annotation))
}

pub fn owner_class(session: &SessionInfo, member: SymbolKey) -> Option<SymbolKey> {
    session.st().get_in_parents(member, &[SymType::CLASS], true)
}

/// `f` and the `@overload` definitions before it, last first.
pub fn overload_chain(session: &SessionInfo, f: FunctionKey) -> Vec<FunctionKey> {
    let mut chain = vec![f];
    let mut current = f;
    loop {
        let func = &session.st()[current];
        let previous = session.st().get_content_symbol(func.parent().into(), &func.name, func.range.start().to_u32()).symbols;
        match previous.last() {
            Some(&SymbolKey::Function(p)) if p != current && session.st()[p].is_overloaded && !chain.contains(&p) => {
                chain.push(p);
                current = p;
            }
            _ => break,
        }
    }
    chain
}

/// `Literal[...]` values of a literal expression (`"rb"`, `1`, `True`, `None`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum LiteralValue {
    None,
    Bool(bool),
    Int(i64),
    Str(String),
}

fn literal_value(expr: &Expr) -> Option<LiteralValue> {
    match expr {
        Expr::StringLiteral(string) => Some(LiteralValue::Str(string.value.to_str().to_string())),
        Expr::NumberLiteral(number) => number.value.as_int()?.as_i64().map(LiteralValue::Int),
        Expr::BooleanLiteral(boolean) => Some(LiteralValue::Bool(boolean.value)),
        Expr::NoneLiteral(_) => Some(LiteralValue::None),
        Expr::UnaryOp(unary) if unary.op == ruff_python_ast::UnaryOp::USub => {
            match &*unary.operand {
                Expr::NumberLiteral(number) => Some(LiteralValue::Int(-number.value.as_int()?.as_i64()?)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Finds the value of an assignment or `type` statement whose target is `range`.
fn alias_value_in_stmts(stmts: &[Stmt], range: TextRange) -> Option<Expr> {
    for stmt in stmts {
        let value = match stmt {
            Stmt::AnnAssign(assign) => match assign.target.as_ref() {
                Expr::Name(name) if name.range == range || name.range.contains_range(range) || range.contains_range(name.range) => {
                    assign.value.as_deref().cloned()
                }
                _ => None,
            },
            Stmt::Assign(assign) => assign.targets.iter().find_map(|target| match target {
                Expr::Name(name) if name.range == range || name.range.contains_range(range) || range.contains_range(name.range) => {
                    Some(assign.value.as_ref().clone())
                }
                _ => None,
            }),
            Stmt::TypeAlias(alias) => match alias.name.as_ref() {
                Expr::Name(name) if name.range == range || name.range.contains_range(range) || range.contains_range(name.range) => {
                    Some(alias.value.as_ref().clone())
                }
                _ => None,
            },
            _ => None,
        };
        if value.is_some() {
            return value;
        }
        let nested: Option<Expr> = match stmt {
            Stmt::ClassDef(class) => alias_value_in_stmts(&class.body, range),
            Stmt::If(branch) => alias_value_in_stmts(&branch.body, range)
                .or_else(|| branch.elif_else_clauses.iter().find_map(|clause| alias_value_in_stmts(&clause.body, range))),
            Stmt::Try(try_stmt) => alias_value_in_stmts(&try_stmt.body, range)
                .or_else(|| try_stmt.handlers.iter().find_map(|handler| match handler {
                    ExceptHandler::ExceptHandler(except) => alias_value_in_stmts(&except.body, range),
                }))
                .or_else(|| alias_value_in_stmts(&try_stmt.orelse, range))
                .or_else(|| alias_value_in_stmts(&try_stmt.finalbody, range)),
            Stmt::With(with_stmt) => alias_value_in_stmts(&with_stmt.body, range),
            _ => None,
        };
        if nested.is_some() {
            return nested;
        }
    }
    None
}

/// The symbol a name in an annotation of `scope` at `position` names, walking up the scopes.
fn annotation_name_symbol(session: &SessionInfo, mut scope: SymbolKey, name: &str, position: u32) -> Option<SymbolKey> {
    for _ in 0..8 {
        if matches!(scope, SymbolKey::Class(_) | SymbolKey::File(_) | SymbolKey::PythonPackage(_) | SymbolKey::Module(_))
            && let Some(&symbol) = session.st().get_sub_symbol(scope, name, position).symbols.last()
        {
            return Some(symbol);
        }
        scope = session.st().parent(scope)?;
    }
    None
}

/// Whether `annotation`, read in `scope` at `position`, accepts literals only, and not the literal `value`.
pub fn refuses_literal(session: &SessionInfo, annotation: &Expr, value: &Expr, scope: SymbolKey, position: u32) -> bool {
    literal_value(value).is_some_and(|given| {
        // `None` for a parameter that does not say it takes it is common
        given != LiteralValue::None
            && annotation_literals(session, annotation, scope, position, &mut vec![], 0).is_some_and(|allowed| {
                // `None` alone is a name that stands for a class that is not installed (`Bar = None`)
                !allowed.contains(&given) && allowed.iter().any(|value| *value != LiteralValue::None)
            })
    })
}

/// The `Literal[...]` values `annotation` accepts, `None` when it accepts more than literals (or is not known).
fn annotation_literals(
    session: &SessionInfo,
    annotation: &Expr,
    scope: SymbolKey,
    position: u32,
    seen: &mut Vec<SymbolKey>,
    depth: u32,
) -> Option<HashSet<LiteralValue>> {
    if depth > 16 {
        return None;
    }

    let union = |parts: Vec<Option<HashSet<LiteralValue>>>| {
        let mut values = HashSet::default();
        for part in parts {
            values.extend(part?);
        }
        Some(values)
    };
    match annotation {
        Expr::Subscript(subscript) => {
            let name = match subscript.value.as_ref() {
                Expr::Name(name) => Some(name.id.as_str()),
                Expr::Attribute(attribute) => Some(attribute.attr.as_str()),
                _ => None,
            };
            match name {
                Some("Literal") => {
                    let elements: Vec<&Expr> = match subscript.slice.as_ref() {
                        Expr::Tuple(tuple) => tuple.elts.iter().collect(),
                        other => vec![other],
                    };
                    let mut values = HashSet::default();
                    for element in elements {
                        values.insert(literal_value(element)?);
                    }
                    Some(values)
                }
                Some("Union") => {
                    let elements: Vec<&Expr> = match subscript.slice.as_ref() {
                        Expr::Tuple(tuple) => tuple.elts.iter().collect(),
                        other => vec![other],
                    };
                    union(elements.into_iter().map(|element| annotation_literals(session, element, scope, position, seen, depth + 1)).collect())
                }
                Some("Annotated" | "Final" | "ClassVar" | "Required" | "NotRequired" | "ReadOnly") => {
                    match subscript.slice.as_ref() {
                        Expr::Tuple(tuple) => tuple.elts.first().and_then(|first| annotation_literals(session, first, scope, position, seen, depth + 1)),
                        other => annotation_literals(session, other, scope, position, seen, depth + 1),
                    }
                }
                _ => None,
            }
        }
        Expr::BinOp(binop) if binop.op == ruff_python_ast::Operator::BitOr => {
            union(vec![
                annotation_literals(session, &binop.left, scope, position, seen, depth + 1),
                annotation_literals(session, &binop.right, scope, position, seen, depth + 1),
            ])
        }
        Expr::NoneLiteral(_) => Some(HashSet::from_iter([LiteralValue::None])),
        Expr::Name(name) => {
            let mut symbol = annotation_name_symbol(session, scope, name.id.as_str(), position)?;
            symbol = resolve_imports(session, symbol);
            if seen.contains(&symbol) {
                return None;
            }
            let SymbolKey::Variable(variable) = symbol else { return None };
            let (range, scope) = {
                let var = &session.st()[variable];
                let scope = session.st().parent(symbol)?;
                (var.range, scope)
            };
            let file = session.st().get_file(symbol)?;
            let path = session.st().file_path(file);
            let parsed_value = || {
                let text = crate::utils::read_source(path).ok()?;
                let source_type = if path.ends_with(".pyi") { ruff_python_ast::PySourceType::Stub } else { ruff_python_ast::PySourceType::Python };
                alias_value_in_stmts(ruff_python_parser::parse_unchecked_source(&text, source_type).suite(), range)
            };
            let value = match session.file_mgr().get_file_info(path) {
                Some(file_info) => session.file_mgr()[file_info].alias_value(range, |file_info| match file_info.file_info_ast.ast.as_py_ast() {
                    Some(ast) => alias_value_in_stmts(ast.get_stmts(), range),
                    None => parsed_value(),
                }),
                None => parsed_value(),
            };
            let value = value?;
            seen.push(symbol);
            let result = annotation_literals(session, &value, scope, range.start().to_u32(), seen, depth + 1);
            seen.pop();
            result
        }
        _ => None,
    }
}

fn overload_stubs(session: &SessionInfo, f: FunctionKey) -> Vec<FunctionKey> {
    let chain = overload_chain(session, f);
    if chain.len() < 2 {
        return chain;
    }
    if chain.iter().any(|&func| session.st()[func].is_overloaded) {
        let stubs = chain.into_iter().filter(|&func| session.st()[func].is_overloaded).collect::<Vec<_>>();
        if !stubs.is_empty() {
            return stubs;
        }
        vec![f]
    } else {
        chain
    }
}

/// The overloads of `f` that accept the arguments of `call`, `None` when the arguments cannot be matched
/// (`f(*xs)`, `f(**kw)`).
fn accepting_overloads(session: &SessionInfo, f: FunctionKey, call: &ruff_python_ast::Arguments, skip_first: bool) -> Option<Vec<FunctionKey>> {
    if !FunctionSymbol::is_func_overloaded(session.st(), f) {
        return None;
    }
    let chain = overload_stubs(session, f);
    // `f(*xs)`, `f(**kw)`: the arguments cannot be matched to the parameters.
    if call.args.iter().any(|arg| arg.is_starred_expr()) || call.keywords.iter().any(|k| k.arg.is_none()) {
        return None;
    }
    /// The annotation of the parameter `value` is given to, `None` when it surely fits: `None` or a literal it names.
    fn unsure_annotation<'a>(
        session: &SessionInfo,
        param: Option<&'a Argument>,
        value: &Expr,
        scope: SymbolKey,
        position: u32,
    ) -> Option<ComparableExpr<'a>> {
        let annotation = param?.annotation.as_deref()?;
        let fits = matches!(value, Expr::NoneLiteral(_))
            || literal_value(value).is_some_and(|actual| {
                annotation_literals(session, annotation, scope, position, &mut vec![], 0)
                    .is_some_and(|allowed| allowed.contains(&actual))
            });
        (!fits).then(|| ComparableExpr::from(annotation))
    }
    let is_none = |e: &ruff_python_ast::Expr| matches!(e, ruff_python_ast::Expr::NoneLiteral(_));
    // `def get(self, key, default: None = None)`: only when that argument is None.
    let none_only = |p: &Argument| matches!(p.annotation.as_deref(), Some(ruff_python_ast::Expr::NoneLiteral(_)));
    // A `None` argument fits a parameter only when its annotation may be `None` (`Optional`, `X | None`,
    // `Any`, a type variable); not `Callable[..., T]` (`lru_cache(maxsize=...)`).
    fn annotation_accepts_none(annotation: Option<&ruff_python_ast::Expr>) -> bool {
        use ruff_python_ast::{Expr, Operator};
        match annotation {
            None => true,
            Some(Expr::NoneLiteral(_)) => true,
            Some(Expr::Name(name)) => !matches!(name.id.as_str(), "int" | "str" | "float" | "bool" | "bytes"),
            Some(Expr::BinOp(operation)) if operation.op == Operator::BitOr => {
                annotation_accepts_none(Some(&operation.left)) || annotation_accepts_none(Some(&operation.right))
            }
            Some(Expr::Subscript(subscript)) => {
                let name = match subscript.value.as_ref() {
                    Expr::Name(name) => Some(name.id.as_str()),
                    Expr::Attribute(attribute) => Some(attribute.attr.as_str()),
                    _ => None,
                };
                match name {
                    Some("Callable" | "type") => false,
                    Some("Optional") => true,
                    Some("Union" | "Literal") => {
                        let elements: Vec<&ruff_python_ast::Expr> = match subscript.slice.as_ref() {
                            Expr::Tuple(tuple) => tuple.elts.iter().collect(),
                            other => vec![other],
                        };
                        elements.iter().any(|element| {
                            matches!(element, Expr::NoneLiteral(_)) || annotation_accepts_none(Some(element))
                        })
                    }
                    _ => true,
                }
            }
            _ => true,
        }
    }
    let none_fits = |param: &Argument, value: &ruff_python_ast::Expr| {
        !is_none(value) || annotation_accepts_none(param.annotation.as_deref())
    };
    // Returns the number of arguments whose literal value matched a `Literal[...]` parameter: overloads with
    // literal constraints that match are preferred over a broad parameter (`mode: str` of `open`).
    let specificity = |candidate: &FunctionKey| -> Option<usize> {
        let func = &session.st()[*candidate];
        let scope = session.st().parent(SymbolKey::Function(*candidate)).unwrap_or(SymbolKey::Function(*candidate));
        let position = func.range.start().to_u32();
        let mut matched_literals = 0usize;
        let mut literal_fits = |param: &Argument, value: &Expr| {
            let Some(annotation) = param.annotation.as_deref() else { return true };
            let Some(actual) = literal_value(value) else { return true };
            let mut seen = vec![];
            match annotation_literals(session, annotation, scope, position, &mut seen, 0) {
                Some(allowed) if allowed.contains(&actual) => {
                    matched_literals += 1;
                    true
                }
                Some(_) => false,
                None => true,
            }
        };
        let params: Vec<&Argument> = func.args.iter().skip(usize::from(skip_first)).collect();
        let has = |t: ArgumentType| params.iter().any(|p| p.arg_type == t);
        let positional: Vec<usize> = (0..params.len())
            .filter(|&i| matches!(params[i].arg_type, ArgumentType::POS_ONLY | ArgumentType::ARG))
            .collect();
        if call.args.len() > positional.len() && !has(ArgumentType::VARARG) {
            return None;
        }
        let mut given: Vec<usize> = positional.iter().copied().take(call.args.len()).collect();
        if given.iter().zip(call.args.iter()).any(|(&i, value)| {
            (none_only(params[i]) && !is_none(value)) || !none_fits(params[i], value) || !literal_fits(params[i], value)
        }) {
            return None;
        }
        for keyword in call.keywords.iter() {
            let name = keyword.arg.as_ref()?;
            let param = (0..params.len()).find(|&i| {
                matches!(params[i].arg_type, ArgumentType::ARG | ArgumentType::KWORD_ONLY)
                    && params[i].symbol.upgrade(session.st()).is_some_and(|v| session.st().name(v) == name.id.as_str())
            });
            match param {
                Some(i) if given.contains(&i) => return None,
                Some(i) if (none_only(params[i]) && !is_none(&keyword.value)) || !none_fits(params[i], &keyword.value) || !literal_fits(params[i], &keyword.value) => return None,
                Some(i) => given.push(i),
                None if has(ArgumentType::KWARG) => {}
                None => return None,
            }
        }
        let complete = (0..params.len()).all(|i| {
            matches!(params[i].arg_type, ArgumentType::VARARG | ArgumentType::KWARG)
                || params[i].default_value.is_some()
                || given.contains(&i)
        });
        complete.then_some(matched_literals)
    };
    let accepted: Vec<(FunctionKey, usize)> =
        chain.into_iter().filter_map(|candidate| specificity(&candidate).map(|score| (candidate, score))).collect();
    let best = accepted.iter().map(|(_, score)| *score).max().unwrap_or(0);
    if accepted.iter().all(|(_, score)| *score == best) {
        return Some(accepted.into_iter().map(|(candidate, _)| candidate).collect());
    }
    // The annotation each argument is given to, `None` for one that surely fits it (a matched literal, `None`).
    let given_annotations = |candidate: FunctionKey| -> Vec<Option<ComparableExpr>> {
        let func = &session.st()[candidate];
        let scope = session.st().parent(SymbolKey::Function(candidate)).unwrap_or(SymbolKey::Function(candidate));
        let position = func.range.start().to_u32();
        let params: Vec<&Argument> = func.args.iter().skip(usize::from(skip_first)).collect();
        let positional: Vec<&Argument> =
            params.iter().copied().filter(|param| matches!(param.arg_type, ArgumentType::POS_ONLY | ArgumentType::ARG)).collect();
        let mut annotations: Vec<Option<ComparableExpr>> = call
            .args
            .iter()
            .enumerate()
            .map(|(index, value)| unsure_annotation(session, positional.get(index).copied(), value, scope, position))
            .collect();
        annotations.extend(call.keywords.iter().map(|keyword| {
            let param = params.iter().find(|param| {
                keyword.arg.as_ref().is_some_and(|name| {
                    param.symbol.upgrade(session.st()).is_some_and(|v| session.st().name(v) == name.id.as_str())
                })
            });
            unsure_annotation(session, param.copied(), &keyword.value, scope, position)
        }));
        annotations
    };
    let accepted: Vec<(FunctionKey, usize, Vec<Option<ComparableExpr>>)> =
        accepted.into_iter().map(|(candidate, score)| (candidate, score, given_annotations(candidate))).collect();
    // An overload with fewer matched literals gives way to one with more only when the other arguments fit both alike:
    // `rd("csv", [1])` is not `def rd(kind: Literal["csv"], src: str)` but `def rd(kind: str, src: list)`.
    let gives_way = |annotations: &[Option<ComparableExpr>]| {
        accepted.iter().any(|(_, score, others)| {
            *score == best
                && others.iter().zip(annotations).all(|(other, annotation)| other.is_none() || other == annotation)
        })
    };
    Some(
        accepted
            .iter()
            .filter(|(_, score, annotations)| *score == best || !gives_way(annotations))
            .map(|(candidate, _, _)| *candidate)
            .collect(),
    )
}

/// Whether no overload of `f` can take `call`, whatever the types: too many positional arguments for each of them, a
/// keyword none of them has, or a required parameter missing in each. A call that only mixes the parameters of
/// several overloads may be fine at run time (`etree.tostring(node, method="c14n", strip_text=False)`).
pub fn overloads_surely_reject(session: &SessionInfo, f: FunctionKey, call: &ruff_python_ast::Arguments, skip_first: bool) -> bool {
    let chain = overload_stubs(session, f);
    let params = |&f: &FunctionKey| session.st()[f].args.iter().skip(usize::from(skip_first)).collect::<Vec<_>>();
    let is_positional = |arg: &Argument| matches!(arg.arg_type, ArgumentType::POS_ONLY | ArgumentType::ARG);
    let too_many = chain.iter().all(|f| {
        let params = params(f);
        !params.iter().any(|arg| arg.arg_type == ArgumentType::VARARG)
            && params.iter().filter(|arg| is_positional(arg)).count() < call.args.len()
    });
    let unknown_keyword = call
        .keywords
        .iter()
        .filter_map(|keyword| keyword.arg.as_ref())
        .any(|name| !overloads_have_keyword(session, f, name.id.as_str()));
    let missing = chain.iter().all(|f| {
        let params = params(f);
        let positional = params.iter().filter(|arg| is_positional(arg)).take(call.args.len()).map(|arg| arg.symbol).collect::<Vec<_>>();
        params.iter().any(|arg| {
            !matches!(arg.arg_type, ArgumentType::VARARG | ArgumentType::KWARG)
                && arg.default_value.is_none()
                && !positional.contains(&arg.symbol)
                && !call.keywords.iter().any(|keyword| {
                    keyword.arg.as_ref().is_some_and(|name| {
                        arg.symbol.upgrade(session.st()).is_some_and(|v| session.st().name(v) == name.id.as_str())
                    })
                })
        })
    });
    // a keyword for a parameter already given by position
    let given_twice = !call.args.iter().any(|arg| arg.is_starred_expr())
        && chain.iter().all(|f| {
            params(f).iter().filter(|arg| is_positional(arg)).take(call.args.len()).any(|arg| {
                call.keywords.iter().any(|keyword| {
                    keyword.arg.as_ref().is_some_and(|name| {
                        arg.symbol.upgrade(session.st()).is_some_and(|v| session.st().name(v) == name.id.as_str())
                    })
                })
            })
        });
    too_many || unknown_keyword || missing || given_twice
}

/// Whether some overload of `f` has a parameter `name` that a keyword argument may give, or `**kwargs`.
pub fn overloads_have_keyword(session: &SessionInfo, f: FunctionKey, name: &str) -> bool {
    overload_stubs(session, f).into_iter().any(|f| {
        session.st()[f].args.iter().any(|arg| match arg.arg_type {
            ArgumentType::KWARG => true,
            ArgumentType::ARG | ArgumentType::KWORD_ONLY => {
                arg.symbol.upgrade(session.st()).is_some_and(|v| session.st().name(v) == name)
            }
            _ => false,
        })
    })
}

/// The overloads of `f` that accept the arguments of `call` (`skip_first`: the first
/// parameter is bound, `self` or `cls`): positional arguments by position, keyword arguments
/// by name, every parameter without default given once, literal values against `Literal[...]`.
/// All of them when none does.
pub fn select_call_overloads(session: &SessionInfo, f: FunctionKey, call: &ruff_python_ast::Arguments, skip_first: bool) -> Vec<FunctionKey> {
    if !FunctionSymbol::is_func_overloaded(session.st(), f) {
        return overload_stubs(session, f);
    }
    let chain = overload_stubs(session, f);
    let Some(selected) = accepting_overloads(session, f, call, skip_first) else { return chain };
    if selected.is_empty() { chain } else { selected }
}

/// Whether some overload of `f` accepts the arguments of `call`, `None` when it cannot be judged.
pub fn overload_accepts_call(session: &SessionInfo, f: FunctionKey, call: &ruff_python_ast::Arguments, skip_first: bool) -> Option<bool> {
    accepting_overloads(session, f, call, skip_first).map(|accepted| !accepted.is_empty())
}

/// Whether `a` and `b` are the same type, whatever they are marked with (`ContextKey::UnionAlternative`) and whatever
/// name they give it: that of an import, an alias, `module.Class`.
pub fn is_same_type(session: &SessionInfo, a: &EvaluationSymbolPtr, b: &EvaluationSymbolPtr) -> bool {
    let (EvaluationSymbolPtr::WEAK(x), EvaluationSymbolPtr::WEAK(y)) = (a, b) else { return a == b };
    if x.instance != y.instance || x.is_super != y.is_super {
        return false;
    }
    if x.weak == y.weak && x.context.identity_view() == y.context.identity_view() {
        return true;
    }
    let (Some((class, _)), Some((other, _))) = (class_and_instance(session, a), class_and_instance(session, b)) else {
        return false;
    };
    let arguments_are_same = || match (type_args(a), type_args(b)) {
        (Some(args), Some(others)) => {
            args.len() == others.len() && args.iter().zip(others).all(|(types, others)| are_same_types(session, types, others))
        }
        (None, None) => true,
        _ => false,
    };
    class == other && own_context(session, &x.context) == own_context(session, &y.context) && arguments_are_same()
}

/// How many different types `types` has whatever they are marked with, at any depth: `list[One]` declared and of a literal is one, and so
/// are `()` and a tuple whose items are not known.
pub fn count_types(session: &SessionInfo, types: &[EvaluationSymbolPtr]) -> usize {
    fn unmarked(ptr: &EvaluationSymbolPtr) -> EvaluationSymbolPtr {
        let mut ptr = ptr.clone();
        if ptr.has_weak() {
            let context = &mut ptr.get_mut_weak().context;
            for key in [
                ContextKey::UnionAlternative,
                ContextKey::SureAlternative,
                ContextKey::LiteralItem,
                ContextKey::KnownEmpty,
                ContextKey::KnownFalse,
                ContextKey::BesideUnknownValue,
            ] {
                context.remove(key);
            }
            if let Some(args) = type_args(&ptr) {
                let args = args.iter().map(|types| types.iter().map(unmarked).collect()).collect();
                ptr = with_type_args(ptr, args);
            }
        }
        ptr
    }
    let mut different: Vec<EvaluationSymbolPtr> = vec![];
    for ptr in types.iter().map(unmarked) {
        if !different.iter().any(|kept| is_same_type(session, kept, &ptr)) {
            different.push(ptr);
        }
    }
    different.len()
}

/// Whether `types` and `others`, those of one type argument, are the same with the same marks: `list[One]` and what
/// `[One()]` is are two types, more may be put in a literal.
fn are_same_types(session: &SessionInfo, types: &[EvaluationSymbolPtr], others: &[EvaluationSymbolPtr]) -> bool {
    let mark = |ptr: &EvaluationSymbolPtr, key: ContextKey| ptr.has_weak().then(|| ptr.get_weak().context.get(key).cloned()).flatten();
    let is_in = |ptr: &EvaluationSymbolPtr, others: &[EvaluationSymbolPtr]| {
        others.iter().any(|other| {
            [ContextKey::UnionAlternative, ContextKey::SureAlternative, ContextKey::LiteralItem]
                .into_iter()
                .all(|key| mark(ptr, key) == mark(other, key))
                && is_same_type(session, ptr, other)
        })
    };
    types == others || (types.iter().all(|ptr| is_in(ptr, others)) && others.iter().all(|ptr| is_in(ptr, types)))
}

/// What `context` says of a type besides its arguments, without the module that it was read in (`module.Class`).
fn own_context(session: &SessionInfo, context: &Context) -> Context {
    let mut context = context.identity_view();
    context.remove(ContextKey::TypeArgs);
    context.remove(ContextKey::KnownFalse);
    let is_of_class = matches!(context.get(ContextKey::BaseAttr),
        Some(ContextValue::SYMBOL(base)) if matches!(base.upgrade(session.st()), Some(SymbolKey::Class(_))));
    if !is_of_class {
        for key in [ContextKey::BaseAttr, ContextKey::BaseIsSelf, ContextKey::IsAttrOfInstance] {
            context.remove(key);
        }
    }
    context
}

/// The possible types of a call or an item from several overloads or a substituted union,
/// as `optional_union` keeps those of an annotation: duplicates are removed; a type variable
/// left unbound, or several different types (`None` aside), say nothing.
pub fn merge_alternatives(session: &SessionInfo, alternatives: Vec<EvaluationSymbolPtr>) -> Vec<EvaluationSymbolPtr> {
    let mut unique: Vec<EvaluationSymbolPtr> = vec![];
    for alternative in alternatives {
        if type_var_of(session, &alternative).is_some() {
            return vec![];
        }
        match unique.iter_mut().find(|u| is_same_type(session, u, &alternative)) {
            // a duplicate from a literal or an open union marks the one kept, so the result does not depend on the order
            Some(kept) => {
                if is_literal_item(&alternative) && kept.has_weak() {
                    kept.get_mut_weak().context.insert(ContextKey::LiteralItem, ContextValue::BOOLEAN(true));
                }
                merge_false(kept, &alternative);
                open_as(kept, &alternative);
            },
            None => unique.push(alternative),
        }
    }
    // `items or []`: a class without type arguments (`list`, its items unknown) says nothing more than the same class
    // with them (`list[Item]`)
    let parameterized: Vec<(Wk<SymbolKey>, Option<bool>)> = unique
        .iter()
        .filter(|u| type_args(u).is_some())
        .map(|u| (u.get_weak().weak, u.get_weak().instance))
        .collect();
    if !parameterized.is_empty() {
        unique.retain(|u| {
            !(u.has_weak() && type_args(u).is_none() && parameterized.contains(&(u.get_weak().weak, u.get_weak().instance)))
        });
    }
    if unique.iter().filter(|u| !matches!(u, EvaluationSymbolPtr::NONE)).count() > 1 {
        return union_of(session, unique);
    }
    unique
}

/// The types of a union (`A | B`, several overloads giving different types), each marked as one
/// alternative (`ContextKey::UnionAlternative`): a call on such a value is reported only when its
/// arguments fit none of them, as without the narrowing that `isinstance`/`match` give at run
/// time the value may be of any.
/// A union with `Any` (`X | Any`, typeshed's `X | MaybeNone`) is open: the value may be
/// anything, and a call on it is not reported. So is one with a type that is of an open union already (the item of a
/// literal: `Evaluation::literal_type_args`).
pub fn union_of(session: &SessionInfo, mut alternatives: Vec<EvaluationSymbolPtr>) -> Vec<EvaluationSymbolPtr> {
    let has_unknown = alternatives.iter().any(|ptr| is_any(session, ptr) || is_beside_unknown(ptr));
    let is_open = has_unknown || alternatives.iter().any(is_open_union_alternative);
    for ptr in alternatives.iter_mut().filter(|ptr| ptr.has_weak()) {
        if is_open {
            mark_open(ptr, !has_unknown);
        } else {
            ptr.get_mut_weak().context.insert(ContextKey::UnionAlternative, ContextValue::BOOLEAN(true));
        }
    }
    alternatives
}

/// Marks `ptr` as one type of an open union. `is_known`: open only as other values may be put in the literal it is from,
/// not for a type that is unknown; see `ContextKey::SureAlternative`.
pub fn mark_open(ptr: &mut EvaluationSymbolPtr, is_known: bool) {
    if !ptr.has_weak() {
        return;
    }
    let context = &mut ptr.get_mut_weak().context;
    context.insert(ContextKey::UnionAlternative, ContextValue::BOOLEAN(false));
    if is_known {
        context.insert(ContextKey::SureAlternative, ContextValue::BOOLEAN(true));
    } else {
        context.remove(ContextKey::SureAlternative);
    }
}

/// Takes the mark `ContextKey::SureAlternative` from `ptr`, a member of one type of a closed union: another type of it may
/// have the member too.
pub fn mark_unsure(ptr: &mut EvaluationSymbolPtr) {
    if is_union_alternative(ptr) && !is_open_union_alternative(ptr) {
        ptr.get_mut_weak().context.remove(ContextKey::SureAlternative);
    }
}

/// Marks `ptr` as open when `other`, the same type from another value, is.
pub fn open_as(ptr: &mut EvaluationSymbolPtr, other: &EvaluationSymbolPtr) {
    if is_open_union_alternative(other) {
        let is_known = !is_beside_unknown(other) && !is_beside_unknown(ptr);
        mark_open(ptr, is_known);
    }
}

/// Marks `ptr`, a declared type of what is in a literal (the field of a `TypedDict` in `movies: list[Movie] = [{...}]`), as
/// open with the items it holds (`list[X]`), as the literal is: an object of a subclass may be put there later.
pub fn open_held(ptr: &mut EvaluationSymbolPtr, is_known: bool) {
    let is_unknown = is_beside_unknown(ptr);
    mark_open(ptr, is_known && !is_unknown);
    open_items(ptr, is_known);
}

/// `open_held` for the items of `ptr` alone.
pub fn open_items(ptr: &mut EvaluationSymbolPtr, is_known: bool) {
    if let Some(mut args) = type_args(ptr).cloned() {
        for item in args.iter_mut().flatten() {
            open_held(item, is_known);
        }
        ptr.get_mut_weak().context.insert(ContextKey::TypeArgs, ContextValue::TypeArgs(args));
    }
}

/// The items that the types of a union give for one index (`f()[1]`, where `f` returns
/// `tuple[str, int] | tuple[bool, bool]`), as a union again (see `merge_alternatives`). It is open with `is_open`,
/// or when one of the items is open already (that of a literal), or an `object`, which says nothing of the value. A type
/// beside `None` is marked too, for `without_none`.
/// `is_sure`: the types that give the items are (`are_sure`); see `ContextKey::SureAlternative`.
pub fn union_of_items(session: &SessionInfo, items: Vec<EvaluationSymbolPtr>, is_open: bool, is_sure: bool) -> Vec<EvaluationSymbolPtr> {
    let is_sure = is_sure && are_sure(&items);
    let mut items = merge_alternatives(session, items);
    let is_union = items.len() > 1;
    let has_object = is_union && items.iter().any(|item| is_object(session, item));
    let has_unknown = (is_open && !is_sure) || has_object || items.iter().any(is_beside_unknown);
    let is_open = is_open || has_object || items.iter().any(is_open_union_alternative);
    for item in items.iter_mut().filter(|item| item.has_weak()) {
        if is_open {
            mark_open(item, !has_unknown);
        } else if is_union {
            let context = &mut item.get_mut_weak().context;
            context.insert(ContextKey::UnionAlternative, ContextValue::BOOLEAN(true));
            if is_sure {
                context.insert(ContextKey::SureAlternative, ContextValue::BOOLEAN(true));
            }
        }
    }
    items
}

/// Whether each type of `types` that is one of a union is marked with `ContextKey::SureAlternative`.
pub fn are_sure(types: &[EvaluationSymbolPtr]) -> bool {
    types
        .iter()
        .filter(|ptr| is_union_alternative(ptr))
        .all(|ptr| ptr.get_weak().context.contains_key(&ContextKey::SureAlternative))
}

/// Marks `ptr`, that one type of a union leads to (a member of it, the class that a name of it stands for), as that type is
/// marked in `from`. One of a union itself is only opened, where that type is of an open union.
pub fn copy_alternative(from: &Context, ptr: &mut EvaluationSymbolPtr) {
    if !ptr.has_weak() {
        return;
    }
    if is_union_alternative(ptr) {
        if is_open(from) {
            let is_known = from.contains_key(&ContextKey::SureAlternative) && !is_beside_unknown(ptr);
            mark_open(ptr, is_known);
        }
        return;
    }
    for key in [ContextKey::UnionAlternative, ContextKey::SureAlternative] {
        if let Some(mark) = from.get(key) {
            ptr.get_mut_weak().context.insert(key, mark.clone());
        }
    }
}

/// `copy_alternative` for the value that a method or a field of a type of a union gives (`f()[0].sudo()`,
/// `f()[0].partner_id`). That of an item of a literal is not in the literal: the union is not open for it.
pub fn copy_alternative_to_value(from: &Context, ptr: &mut EvaluationSymbolPtr) {
    let is_of_literal = is_open(from) && from.contains_key(&ContextKey::SureAlternative);
    if is_of_literal && is_union_alternative(ptr) {
        return;
    }
    copy_alternative(from, ptr);
    if is_of_literal && ptr.has_weak() {
        ptr.get_mut_weak().context.insert(ContextKey::UnionAlternative, ContextValue::BOOLEAN(true));
    }
}

/// Whether `context` is that of one type of an open union (see `union_of`).
fn is_open(context: &Context) -> bool {
    matches!(context.get(ContextKey::UnionAlternative), Some(ContextValue::BOOLEAN(false)))
}

/// The types of a value that is used as `None` cannot be (`for x in value`, `value + 1`, `{**value}`): those of a union
/// without `None`, as the code has made sure of it (`f()[0]`, where `f` returns `tuple[X, int] | tuple[None, None]`).
/// `None` beside a type that is not marked as one of a union may be all that is known of the value (the default of a
/// parameter): it stays.
pub fn without_none(mut types: Vec<EvaluationSymbolPtr>) -> Vec<EvaluationSymbolPtr> {
    if types.iter().any(is_union_alternative) {
        types.retain(|ptr| !matches!(ptr, EvaluationSymbolPtr::NONE));
    }
    types
}

/// `union_of` for the types of an annotation, when they are several (`None` aside).
pub fn annotated_union(session: &SessionInfo, types: Vec<EvaluationSymbolPtr>) -> Vec<EvaluationSymbolPtr> {
    if types.iter().filter(|ptr| !matches!(ptr, EvaluationSymbolPtr::NONE)).count() > 1 {
        return declared_union_of(session, types);
    }
    types
}

/// `union_of` for the types of an annotation: each of them is known by itself (`ContextKey::SureAlternative`), unless one is
/// `object`, a type variable, or a name that leads to no class.
fn declared_union_of(session: &SessionInfo, types: Vec<EvaluationSymbolPtr>) -> Vec<EvaluationSymbolPtr> {
    let mut types = union_of(session, types);
    let is_known = |ptr: &EvaluationSymbolPtr| {
        matches!(ptr, EvaluationSymbolPtr::NONE)
            || (!is_open_union_alternative(ptr) && !is_object(session, ptr) && class_and_instance(session, ptr).is_some())
    };
    if types.iter().all(is_known) {
        for ptr in types.iter_mut().filter(|ptr| ptr.has_weak()) {
            ptr.get_mut_weak().context.insert(ContextKey::SureAlternative, ContextValue::BOOLEAN(true));
        }
    }
    types
}

/// `typing.NewType` or `typing_extensions.NewType`.
pub fn is_new_type_class(session: &SessionInfo, symbol: SymbolKey) -> bool {
    matches!(symbol, SymbolKey::Class(_))
        && session.st().name(symbol) == "NewType"
        && ["typing", "typing_extensions"]
            .iter()
            .any(|module| session.sync_odoo.match_tree_from_any_entry(symbol, (&[module], &["NewType"])))
}

/// typeshed's `_typeshed.MaybeNone` (an alias of `Any` for a value that may be `None`): `X | MaybeNone` is
/// `X | None`, not the open `Any`.
pub fn is_maybe_none_symbol(session: &SessionInfo, symbol: SymbolKey) -> bool {
    let resolved = resolve_imports(session, symbol);
    let SymbolKey::Variable(variable) = resolved else { return false };
    session.st()[variable].name == "MaybeNone"
        && session.st().get_file(resolved).is_some_and(|file| {
            session.st().file_path(file).ends_with("/_typeshed/__init__.pyi")
        })
}

/// `typing.Any`
pub fn is_any(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> bool {
    ptr.upgrade_weak(session.st()).map(|sym| resolve_imports(session, sym)).is_some_and(|sym| {
        matches!(sym, SymbolKey::Class(_)) && session.st().name(sym) == "Any"
            && TYPING_MODULES.iter().any(|module| session.sync_odoo.match_tree_from_any_entry(sym, (&[module], &["Any"])))
    })
}

/// Whether `ptr` is one type of a union (see `union_of`).
pub fn is_union_alternative(ptr: &EvaluationSymbolPtr) -> bool {
    ptr.has_weak() && ptr.get_weak().context.get(ContextKey::UnionAlternative).is_some()
}

/// Whether `ptr` is one type of an open union (see `union_of`).
pub fn is_open_union_alternative(ptr: &EvaluationSymbolPtr) -> bool {
    ptr.has_weak() && is_open(&ptr.get_weak().context)
}

/// Whether `ptr` is one type of a union that is open for a type that is not known (`X | Any`).
pub fn is_beside_unknown(ptr: &EvaluationSymbolPtr) -> bool {
    is_open_union_alternative(ptr) && !ptr.get_weak().context.contains_key(&ContextKey::SureAlternative)
}

/// Whether `ptr` is an item type of a literal (see `Evaluation::literal_type_args`).
pub fn is_literal_item(ptr: &EvaluationSymbolPtr) -> bool {
    ptr.has_weak() && matches!(ptr.get_weak().context.get(ContextKey::LiteralItem), Some(ContextValue::BOOLEAN(true)))
}

/// Whether `ptr` is a container whose item types come from a literal (`{"a": 1}`).
pub fn has_literal_items(ptr: &EvaluationSymbolPtr) -> bool {
    type_args(ptr).is_some_and(|args| args.iter().flatten().any(is_literal_item))
}

/// Whether a container of type `declared` may hold all that `literal` does: each item type of it is one of
/// `declared`, or a subclass (`dict[str, Base]` for `{"a": Sub()}`).
pub fn covers_literal(session: &mut SessionInfo, declared: &EvaluationSymbolPtr, literal: &EvaluationSymbolPtr) -> bool {
    if matches!((declared, literal), (EvaluationSymbolPtr::NONE, EvaluationSymbolPtr::NONE)) {
        return true;
    }
    let (Some((SymbolKey::Class(class), _)), Some((SymbolKey::Class(value), _))) =
        (class_and_instance(session, declared), class_and_instance(session, literal))
    else {
        return false;
    };
    if class != value && !ClassSymbol::inherits(session, value, class, &mut None) {
        return false;
    }
    match (type_args(declared).cloned(), type_args(literal).cloned()) {
        (None, _) => true,
        (Some(types), Some(items)) => {
            types.len() == items.len()
                && items.iter().zip(&types).all(|(items, types)| {
                    items.iter().all(|item| types.iter().any(|declared| covers_literal(session, declared, item)))
                })
        }
        (Some(_), None) => false,
    }
}

/// Whether each type of `types`, `None` aside, is a `TypedDict`: a dict written for them is one, with the types that its
/// fields declare.
pub fn are_typed_dicts(session: &SessionInfo, types: &[EvaluationSymbolPtr]) -> bool {
    let mut types = types.iter().filter(|ptr| !matches!(ptr, EvaluationSymbolPtr::NONE)).peekable();
    types.peek().is_some()
        && types.all(|ptr| {
            matches!(class_and_instance(session, ptr), Some((class, Some(true))) if is_typed_dict(session, class))
        })
}

/// Whether `ptr` is an object of the class `dict`.
pub fn is_dict_object(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> bool {
    ptr.has_weak()
        && ptr.get_weak().instance == Some(true)
        && ptr.upgrade_weak(session.st()).is_some_and(|class| {
            session.st().name(class) == "dict"
                && session.sync_odoo.match_tree_from_any_entry(class, (&["builtins"], &["dict"]))
        })
}

/// The items of `value`, given to a name of the types `declared` (`x: dict[str, Base] = {"a": Sub()}`): what is put in it
/// later is of the declared type. Where that says the same types as `value`, they stay open (`mark_open`) as those of any
/// literal: an object of a subclass may be put there, and an index is not narrowed. Else (`Any`, a `list` of anything, a
/// base class, a type that is not found) those of `value` are only what it holds at first, beside a type that is not
/// known: shown, but nothing is reported for them.
pub fn fit_declared_items(session: &mut SessionInfo, declared: &[EvaluationSymbolPtr], value: &mut EvaluationSymbolPtr) {
    fit_items(session, declared, value, true);
}

/// `is_fixed`: no other object can take the place of `value` (the item of a tuple, not of a list).
fn fit_items(session: &mut SessionInfo, declared: &[EvaluationSymbolPtr], value: &mut EvaluationSymbolPtr, is_fixed: bool) {
    let Some(mut args) = type_args(value).cloned() else { return };
    let Some(class) = value.upgrade_weak(session.st()) else { return };
    let is_fixed = is_fixed && is_tuple(session, class);
    let types = declared_items(session, declared, class, args.len());
    for (index, items) in args.iter_mut().enumerate() {
        let types: &[EvaluationSymbolPtr] = types.as_ref().map_or(&[], |types| &types[index]);
        // a dict written for a `TypedDict` is one, its fields say more than the dict does: open as the items of a literal
        if are_typed_dicts(session, types) && items.iter().all(|item| is_dict_object(session, item)) {
            *items = types.to_vec();
            for item in items.iter_mut() {
                mark_open(item, true);
            }
            continue;
        }
        let is_same = are_same_classes(session, types, items);
        for item in items.iter_mut().filter(|item| item.has_weak()) {
            if !is_same && !is_fixed {
                mark_open(item, false);
            }
            fit_items(session, types, item, is_fixed);
        }
    }
    value.get_mut_weak().context.insert(ContextKey::TypeArgs, ContextValue::TypeArgs(args));
}

/// The item types that `declared` says for a container of `count` of them and of the class `class`: those of each
/// declared type that is this class or a base of it. Nothing when one of them does not say it (`list`, `Any`).
fn declared_items(
    session: &mut SessionInfo,
    declared: &[EvaluationSymbolPtr],
    class: SymbolKey,
    count: usize,
) -> Option<TypeArgs> {
    let SymbolKey::Class(class) = class else { return None };
    let mut result: Option<TypeArgs> = None;
    for ptr in declared.iter().filter(|ptr| !matches!(ptr, EvaluationSymbolPtr::NONE)) {
        let (SymbolKey::Class(container), _) = class_and_instance(session, ptr)? else { return None };
        if container != class && !ClassSymbol::inherits(session, class, container, &mut None) {
            // another type of a union (`list[X]` for a dict), unless a dict may be of it
            if is_typed_dict(session, container.into()) {
                return None;
            }
            continue;
        }
        let args = type_args(ptr).filter(|args| args.len() == count)?;
        for (types, more) in result.get_or_insert_with(|| vec![vec![]; count]).iter_mut().zip(args) {
            // a type that is not known among several
            if more.is_empty() {
                return None;
            }
            types.extend(more.iter().cloned());
        }
    }
    result
}

/// Whether `types` and `items`, `None` aside, are of the same classes, all of them known.
fn are_same_classes(session: &SessionInfo, types: &[EvaluationSymbolPtr], items: &[EvaluationSymbolPtr]) -> bool {
    let classes = |ptrs: &[EvaluationSymbolPtr]| -> Option<Vec<(SymbolKey, Option<bool>)>> {
        ptrs.iter()
            .filter(|ptr| !matches!(ptr, EvaluationSymbolPtr::NONE))
            .map(|ptr| class_and_instance(session, ptr))
            .collect()
    };
    let (Some(declared), Some(held)) = (classes(types), classes(items)) else { return false };
    !held.is_empty()
        && !types.iter().any(is_open_union_alternative)
        && declared.iter().all(|class| held.contains(class))
        && held.iter().all(|class| declared.contains(class))
}

/// The class of `ptr`, through the imports and the aliases (`Alias = Item`) that lead to it, and whether it is an object of it
/// or the class itself; nothing for `Any`, a type variable, a name that is not found, an alias of anything but a class.
fn class_and_instance(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> Option<(SymbolKey, Option<bool>)> {
    let mut symbol = ptr.upgrade_weak(session.st())?;
    // a cycle of names leads to no class
    for _ in 0..16 {
        symbol = resolve_imports(session, symbol);
        let SymbolKey::Variable(variable) = symbol else { break };
        let [value] = session.st()[variable].evaluations.as_slice() else { return None };
        let EvaluationSymbolPtr::WEAK(value) = value.symbol.get_symbol_ptr() else { return None };
        // an object is no alias, one with type arguments (`Items = list[Item]`) is more than the class
        if value.instance == Some(true) || value.context.contains_key(&ContextKey::TypeArgs) {
            return None;
        }
        symbol = value.weak.upgrade(session.st())?;
    }
    let is_class = matches!(symbol, SymbolKey::Class(_)) && !is_any(session, &weak(symbol, None));
    is_class.then(|| (symbol, ptr.get_weak().instance))
}

/// Removes and returns the `LiteralItem` mark of `ptr`.
fn take_literal_mark(ptr: &mut EvaluationSymbolPtr) -> bool {
    ptr.has_weak() && matches!(ptr.get_mut_weak().context.remove(ContextKey::LiteralItem), Some(ContextValue::BOOLEAN(true)))
}

/// `ptr` leaving a function (`return`, `yield`, the body of a lambda): item types taken from literals are dropped
/// from its type arguments, recursively, as the code may have changed the literal (`vals[name] = ...`). A set of
/// alternatives that lost one says nothing, so the container loses all its type arguments (`dict[str, int]` ->
/// `dict`): a narrower set would be wrong (`[vals.get(k) for k in ks]` is not `list[None]`).
/// `direct`: `ptr` is a literal written in the `return` itself, its own type arguments are kept, those below them
/// are still dropped. Returns whether `ptr` itself is a marked item (`return vals['id']`): the caller then gives
/// `EvaluationSymbolPtr::ANY` for the whole value. Marks are removed from what is kept. Only `TypeArgs` are walked,
/// not `TypeBindings` or `ReceiverTypeArgs`.
pub fn drop_literal_items(ptr: &mut EvaluationSymbolPtr, direct: bool) -> bool {
    if !ptr.has_weak() {
        return false;
    }
    let marked = take_literal_mark(ptr);
    if marked && !direct {
        return true;
    }
    drop_nested_literal_items(ptr, direct);
    marked
}

fn drop_nested_literal_items(ptr: &mut EvaluationSymbolPtr, keep_own: bool) {
    if !ptr.has_weak() {
        return;
    }
    let context = &mut ptr.get_mut_weak().context;
    let Some(ContextValue::TypeArgs(mut args)) = context.remove(ContextKey::TypeArgs) else { return };
    for alternatives in args.iter_mut() {
        let before = alternatives.len();
        alternatives.retain_mut(|alternative| {
            if take_literal_mark(alternative) && !keep_own {
                return false;
            }
            // an alternative that lost its own arguments is wider, not lost (`dict[str, int]` -> `dict`)
            drop_nested_literal_items(alternative, false);
            true
        });
        if alternatives.len() < before {
            return;
        }
    }
    context.insert(ContextKey::TypeArgs, ContextValue::TypeArgs(args));
}

/// Whether the call binds the first parameter of `f`, from the `context` of its evaluation as
/// an attribute: `self` on an object, `cls` of a classmethod on an object or a class.
pub fn binds_first_param(session: &SessionInfo, f: FunctionKey, context: &Context) -> bool {
    let func = &session.st()[f];
    match context.get(ContextKey::IsAttrOfInstance) {
        Some(ContextValue::BOOLEAN(true)) => !func.is_static,
        Some(ContextValue::BOOLEAN(false)) => func.is_class_method,
        _ => false,
    }
}

/// A weak evaluation of `sym`.
pub fn weak(sym: impl Into<Wk<SymbolKey>>, instance: Option<bool>) -> EvaluationSymbolPtr {
    EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak::new(sym, instance, false))
}

/// The alternatives of a union: `X | None` is X or None; several types are each a marked
/// alternative (see `union_of`). Type variables are kept: they are substituted later
/// (`def get(...) -> _VT | _T`).
pub fn optional_union(session: &SessionInfo, alternatives: Vec<EvaluationSymbolPtr>) -> Vec<EvaluationSymbolPtr> {
    let mut types: Vec<EvaluationSymbolPtr> = vec![];
    for alternative in alternatives.iter().filter(|a| !matches!(a, EvaluationSymbolPtr::NONE) && type_var_of(session, a).is_none()) {
        add_type(&mut types, alternative.clone());
    }
    if types.len() > 1 {
        return declared_union_of(session, alternatives);
    }
    alternatives
}

/// The type variables appearing in these type arguments, in order of first appearance.
pub fn type_vars_in_args(session: &SessionInfo, args: &TypeArgs) -> Vec<Wk<SymbolKey>> {
    fn collect(session: &SessionInfo, ptr: &EvaluationSymbolPtr, out: &mut Vec<Wk<SymbolKey>>) {
        if let Some(var) = type_var_of(session, ptr) {
            if !out.contains(&var) {
                out.push(var);
            }
            return;
        }
        if let Some(args) = type_args(ptr) {
            for alternatives in args {
                for arg in alternatives {
                    collect(session, arg, out);
                }
            }
        }
        if let Some(callable) = signature(ptr) {
            for result in callable.returns.iter() {
                collect(session, result, out);
            }
            if let CallableParams::Positional(params) = &callable.params {
                for alternatives in params {
                    for param in alternatives {
                        collect(session, param, out);
                    }
                }
            }
        }
    }
    let mut vars = vec![];
    for alternatives in args {
        for arg in alternatives {
            collect(session, arg, &mut vars);
        }
    }
    vars
}

/// Whether `ptr` is or contains a type variable.
pub fn has_type_vars(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> bool {
    type_var_of(session, ptr).is_some()
        || type_args(ptr).is_some_and(|args| args.iter().flatten().any(|arg| has_type_vars(session, arg)))
        || signature(ptr).is_some_and(|callable| {
            callable.returns.iter().any(|r| has_type_vars(session, r))
                || match &callable.params {
                    CallableParams::Positional(params) => params.iter().flatten().any(|p| has_type_vars(session, p)),
                    CallableParams::ParamSpec(_) | CallableParams::Concatenate(_, _) => true,
                    _ => false,
                }
        })
}

fn push_binding(bindings: &mut Bindings, var: Wk<SymbolKey>, value: EvaluationSymbolPtr) {
    match bindings.iter_mut().find(|(v, _)| *v == var) {
        Some((_, values)) => add_type(values, value),
        None => bindings.push((var, vec![value])),
    }
}

/// Whether the `__iter__` of `protocol` gives items of its type variable `param` (`Iterator[T]`).
fn iterates_over(session: &mut SessionInfo, protocol: SymbolKey, param: &Wk<SymbolKey>) -> bool {
    let (iters, _) = SymbolTable::get_member_symbol(session, protocol, "__iter__", None, true, false, true, false, false);
    let Some(&SymbolKey::Function(iter)) = iters.first() else { return false };
    SyncOdoo::ensure_generic_func_evaluations(session, iter);
    session.st()[iter].evaluations.iter().any(|eval| type_args(eval.symbol.get_symbol_ptr())
        .is_some_and(|args| args.iter().flatten().any(|arg| type_var_of(session, arg).as_ref() == Some(param))))
}

/// Members whose return type can tie a protocol's type variable to a class structurally
/// (`SupportsNext[T].__next__ -> T`).
const STRUCTURAL_MEMBERS: [&str; 5] = ["__next__", "__iter__", "__getitem__", "__enter__", "__call__"];

/// The values of the type variables of `protocol` for an object of class `class` that does
/// not inherit it: for each member of `protocol` returning one of its type variables, what
/// the same member of `class` returns.
fn structural_bindings(session: &mut SessionInfo, class: SymbolKey, args: Option<&TypeArgs>, protocol: SymbolKey) -> Bindings {
    let mut out = vec![];
    let params = generics_of(session, protocol).map(|g| g.params.clone()).unwrap_or_default();
    if params.is_empty() {
        return out;
    }
    // The class must have every member of the protocol and of those it inherits (`list` is not a
    // `SupportsKeysAndGetItem`: it has `__getitem__` but no `keys`).
    if let (SymbolKey::Class(class), SymbolKey::Class(protocol)) = (class, protocol)
        && session.st()[protocol].is_protocol
        && !crate::core::python_arch_eval::PythonArchEval::implements_protocol(session, class, protocol) {
            return out;
        }
    let methods: Vec<String> = session.st().iter_symbols(protocol)
        .filter(|(_, section)| section.values().flat_map(|keys| keys.iter()).any(|s| matches!(s, SymbolKey::Function(_))))
        .map(|(name, _)| name.to_string())
        .filter(|name| !matches!(name.as_str(), "__init__" | "__new__" | "__slots__" | "__class_getitem__" | "__subclasshook__"))
        .collect();
    for method in methods.iter() {
        if SymbolTable::get_member_symbol(session, class, method, None, true, false, false, false, false).0.is_empty() {
            return out;
        }
    }
    // `Iterable[T]`, `Iterator[T]`, `Reversible[T]`: `T` is an item of iterating over the object, as a `for` gives it
    // (records of Odoo, through their `__iter__`; `__iter__ -> Iterator[X]` gives `X`, not the type variable).
    if let [param] = params.as_slice()
        && methods.iter().any(|method| method == "__iter__")
        && iterates_over(session, protocol, param) {
            let object = match args {
                Some(args) => with_type_args(weak(class, Some(true)), args.clone()),
                None => weak(class, Some(true)),
            };
            if let Some(items) = crate::core::python_arch_eval::PythonArchEval::iterable_items(session, &object) {
                for item in items {
                    let ptr = item.symbol.get_symbol_ptr().clone();
                    if ptr.has_weak() && type_var_of(session, &ptr).is_none() {
                        push_binding(&mut out, *param, ptr);
                    }
                }
                if !out.is_empty() {
                    return out;
                }
            }
        }
    for name in STRUCTURAL_MEMBERS {
        let (protocol_members, _) = SymbolTable::get_member_symbol(session, protocol, name, None, true, false, false, false, false);
        let Some(&SymbolKey::Function(protocol_member)) = protocol_members.first() else { continue };
        SyncOdoo::ensure_generic_func_evaluations(session, protocol_member);
        let returned: Vec<Wk<SymbolKey>> = session.st()[protocol_member].evaluations.iter()
            .filter_map(|eval| type_var_of(session, eval.symbol.get_symbol_ptr()))
            .filter(|var| params.contains(var))
            .collect();
        if returned.is_empty() {
            continue;
        }
        let (class_members, _) = SymbolTable::get_member_symbol(session, class, name, None, true, false, false, false, false);
        let Some(&SymbolKey::Function(class_member)) = class_members.first() else { continue };
        let member_bindings = owner_class(session, class_member.into())
            .map(|owner| bindings_for(session, class, args, owner))
            .unwrap_or_default();
        // `__getitem__(k: int) -> T` of the protocol is the item of an index, not of a slice: of `list.__getitem__`
        // only the overloads that take no `slice` (`list[T]` is not an item)
        let mut overloads = overload_chain(session, class_member);
        if name == "__getitem__" && overloads.len() > 1 {
            let slice = session.sync_odoo.get_symbol("", (&["builtins"], &["slice"]), u32::MAX).last().copied();
            overloads.retain(|&overload| {
                let takes_slice = param_types(session, overload, 1).is_some_and(|(types, _)| {
                    types.iter().any(|ptr| ptr.upgrade_weak(session.st()).map(|sym| resolve_imports(session, sym)) == slice)
                });
                !takes_slice
            });
        } else {
            overloads = vec![class_member];
        }
        let mut evaluations = vec![];
        for overload in overloads {
            SyncOdoo::ensure_generic_func_evaluations(session, overload);
            evaluations.extend(session.st()[overload].evaluations.clone());
        }
        let values: Vec<EvaluationSymbolPtr> = evaluations.iter()
            .flat_map(|eval| substitute(session, eval.symbol.get_symbol_ptr(), &member_bindings))
            .filter(|value| type_var_of(session, value).is_none())
            .collect();
        for var in returned {
            for value in values.iter() {
                push_binding(&mut out, var, value.clone());
            }
        }
    }
    out
}

/// Binds the type variables of `param` (the declared type of a parameter) from `arg` (the
/// type of the argument given to it): `T` <- arg; `Iterable[T]` <- `list[Item]` through the
/// bases of `list`, or structurally for a protocol.
pub fn bind_param(session: &mut SessionInfo, param: &EvaluationSymbolPtr, arg: &EvaluationSymbolPtr, out: &mut Bindings, depth: u32) {
    bind_param_impl(session, param, arg, out, depth, false);
}

/// `bind_param`, also through the parameters of callable type (`Callable[P, R]` given a
/// function binds `P` and `R`). Used to apply decorators only: in other calls (`sorted(key=...)`,
/// `defaultdict(lambda: ...)`) the types it gives change what follows, see `docs/decorators.md`.
pub fn bind_param_with_callables(session: &mut SessionInfo, param: &EvaluationSymbolPtr, arg: &EvaluationSymbolPtr, out: &mut Bindings) {
    bind_param_impl(session, param, arg, out, 0, true);
}

fn bind_param_impl(session: &mut SessionInfo, param: &EvaluationSymbolPtr, arg: &EvaluationSymbolPtr, out: &mut Bindings, depth: u32, callables: bool) {
    if depth > 8 {
        return;
    }
    if let Some(var) = type_var_of(session, param) {
        let mut value = arg.clone();
        // `type_: type[T]` given the class X: T is an instance of X.
        if param.get_weak().instance == Some(false) {
            if !(value.has_weak() && value.get_weak().instance == Some(false)) {
                return;
            }
            value.get_mut_weak().instance = Some(true);
        }
        if value.has_weak() || matches!(value, EvaluationSymbolPtr::NONE) {
            push_binding(out, var, value);
        }
        return;
    }
    if let Some(callable) = signature(param).cloned() {
        if callables {
            bind_callable(session, &callable, arg, out, depth);
        }
        return;
    }
    let Some(param_args) = type_args(param).cloned() else { return };
    let (Some(param_class), Some(arg_class)) = (param.upgrade_weak(session.st()), arg.upgrade_weak(session.st())) else { return };
    if !matches!(arg_class, SymbolKey::Class(_)) {
        return;
    }
    let arg_args = type_args(arg).cloned();
    // `tuple[_KT, _VT]` given `tuple[str, Item]`: item by item.
    if let Some(arg_args) = &arg_args
        && param_args.len() > 1
        && param_args.len() == arg_args.len()
        && is_tuple(session, param_class)
        && is_tuple(session, arg_class)
        && !is_ellipsis(session, &param_args[1])
        && !is_ellipsis(session, &arg_args[1])
    {
        for (alternatives, values) in param_args.iter().zip(arg_args) {
            for alternative in alternatives {
                for value in values {
                    bind_param_impl(session, alternative, value, out, depth + 1, callables);
                }
            }
        }
        return;
    }
    let mut env = bindings_for(session, arg_class, arg_args.as_ref(), param_class);
    if env.is_empty() {
        env = structural_bindings(session, arg_class, arg_args.as_ref(), param_class);
    }
    let params = generics_of(session, param_class).map(|g| g.params.clone()).unwrap_or_default();
    for (index, var) in params.iter().enumerate() {
        let (Some((_, values)), Some(alternatives)) = (env.iter().find(|(v, _)| v == var).cloned(), param_args.get(index)) else { continue };
        for alternative in alternatives {
            for value in values.iter() {
                bind_param_impl(session, alternative, value, out, depth + 1, callables);
            }
        }
    }
}

/// The type variables of function `f` bound from the types of the positional arguments of a
/// call (`skip_first`: the first parameter is bound, `self` or `cls`).
/// A parameter of callable type `callable` given `arg`: a function (its parameters for a
/// `ParamSpec`, its results for the result type) or a value of callable type.
fn bind_callable(session: &mut SessionInfo, callable: &CallableSignature, arg: &EvaluationSymbolPtr, out: &mut Bindings, depth: u32) {
    let (arg_params, arg_returns): (Option<Vec<Vec<EvaluationSymbolPtr>>>, Vec<EvaluationSymbolPtr>) = if let Some(arg_callable) = signature(arg) {
        let params = match &arg_callable.params {
            CallableParams::Positional(params) => Some(params.clone()),
            _ => None,
        };
        (params, arg_callable.returns.clone())
    } else if let Some(SymbolKey::Function(f)) = arg.upgrade_weak(session.st()) {
        SyncOdoo::ensure_func_evaluations(session, f);
        match &callable.params {
            CallableParams::ParamSpec(var) => push_binding(out, *var, arg.clone()),
            CallableParams::Concatenate(prefix, var) => {
                // `Callable[Concatenate[int, P], R]` given a function: P is its parameters after the injected
                // leading `prefix.len()` ones (PEP 612).
                let params = match required_positional_count(session, f) {
                    Some(count) => CallableParams::Positional(vec![vec![]; count.saturating_sub(prefix.len())]),
                    None => CallableParams::Any,
                };
                let signature = CallableSignature { params, returns: vec![] };
                if let Some(callable) = callable_type(session, signature, None) {
                    push_binding(out, *var, callable);
                }
            }
            _ => {}
        }
        // Its results as they are: they are not forced here.
        (None, session.st()[f].evaluations.iter().filter(|eval| eval.symbol.get_symbol_hook.is_none()).map(|eval| eval.symbol.get_symbol_ptr().clone()).collect())
    } else {
        return;
    };
    if let (CallableParams::Positional(params), Some(arg_params)) = (&callable.params, arg_params) {
        for (param_types, arg_types) in params.iter().zip(arg_params.iter()) {
            for param in param_types {
                for arg in arg_types {
                    bind_param_impl(session, param, arg, out, depth + 1, true);
                }
            }
        }
    }
    for param in callable.returns.iter() {
        for result in arg_returns.iter() {
            bind_param_impl(session, param, result, out, depth + 1, true);
        }
    }
}

/// The values of the type variables of `f` bound from the types of the arguments of a call:
/// `positional` by position (`skip_first`: the first parameter is bound, `self` or `cls`) and
/// `keywords` by name, also through parameters of callable type (`map(f, xs)`: the result of `f`).
pub fn infer_call_bindings(
    session: &mut SessionInfo,
    func: FunctionKey,
    positional: &[Vec<EvaluationSymbolPtr>],
    keywords: &[(String, Vec<EvaluationSymbolPtr>)],
    skip_first: bool,
) -> Bindings {
    infer_call_bindings_impl(session, func, positional, keywords, skip_first, true)
}

/// `infer_call_bindings` for a decorator, also through its parameters of callable type.
pub fn infer_decorator_bindings(session: &mut SessionInfo, func: FunctionKey, positional: &[Vec<EvaluationSymbolPtr>], skip_first: bool) -> Bindings {
    infer_call_bindings_impl(session, func, positional, &[], skip_first, true)
}

fn infer_call_bindings_impl(
    session: &mut SessionInfo,
    func: FunctionKey,
    positional: &[Vec<EvaluationSymbolPtr>],
    keywords: &[(String, Vec<EvaluationSymbolPtr>)],
    skip_first: bool,
    callables: bool,
) -> Bindings {
    let mut out = vec![];
    let func_key = func;
    let func = &session.st()[func];
    let skip = usize::from(skip_first);
    type Param = (Option<VariableKey>, Option<Box<ruff_python_ast::Expr>>);
    let as_param = |arg: &Argument| -> Param { (arg.symbol.upgrade(session.st()), arg.annotation.clone()) };
    let positional_params: Vec<Param> = func.args.iter()
        .skip(skip)
        .filter(|arg| matches!(arg.arg_type, ArgumentType::POS_ONLY | ArgumentType::ARG))
        .map(as_param)
        .collect();
    let keyword_params: Vec<(Param, Vec<EvaluationSymbolPtr>)> = keywords.iter().filter_map(|(name, types)| {
        let arg = func.args.iter().skip(skip).find(|arg| matches!(arg.arg_type, ArgumentType::ARG | ArgumentType::KWORD_ONLY)
            && arg.symbol.upgrade(session.st()).is_some_and(|v| session.st().name(v) == name.as_str()))?;
        Some((as_param(arg), types.clone()))
    }).collect();
    // in the function, before its body: its PEP 695 type parameters (`def f[T](x: T)`) are declared there
    let scope: SymbolKey = func_key.into();
    let position = func.body_range.start();
    let param_types = |session: &mut SessionInfo, (variable, annotation): Param| -> Vec<EvaluationSymbolPtr> {
        let Some(variable) = variable else { return vec![] };
        // A stub evaluated before the modules it imports from (`builtins` and `collections.abc`)
        // may have left an annotation unevaluated: evaluate it now, once.
        if session.st()[variable].evaluations.is_empty() && let Some(annotation) = annotation {
            let (evals, _) = Evaluation::eval_annotation_of_function(session, &annotation, func_key, scope, &position, &mut vec![vec![], vec![]]);
            session.st_mut()[variable].evaluations = evals;
        }
        session.st()[variable].evaluations.iter().map(|eval| eval.symbol.get_symbol_ptr().clone()).collect()
    };
    let positional_count = positional_params.len();
    let vararg = func.args.iter().skip(skip).find(|arg| arg.arg_type == ArgumentType::VARARG).map(as_param);
    let mut pairs: Vec<(Vec<EvaluationSymbolPtr>, Vec<EvaluationSymbolPtr>)> = vec![];
    for (param, arg_types) in positional_params.into_iter().zip(positional) {
        pairs.push((param_types(session, param), arg_types.clone()));
    }
    // `*args: *Ts`: Ts is the types of the other positional arguments, in order
    if let Some((Some(variable), Some(annotation))) = vararg
        && let [pack_var] = vararg_types(session, variable, &annotation, scope, &position).as_slice()
        && is_unpacked(pack_var)
        && let Some(var) = type_var_of(session, pack_var)
        && let Some(&tuple) = session.sync_odoo.get_symbol("", (&["builtins"], &["tuple"]), u32::MAX).last() {
            let items: TypeArgs = positional.iter().skip(positional_count).cloned().collect();
            if items.iter().all(|types| !types.is_empty()) {
                push_binding(&mut out, var, with_type_args(weak(tuple, Some(true)), items));
            }
        }
    for (param, arg_types) in keyword_params {
        pairs.push((param_types(session, param), arg_types));
    }
    for (param_types, arg_types) in pairs.iter() {
        for param in param_types {
            for arg in arg_types {
                bind_param_impl(session, param, arg, &mut out, 0, callables);
            }
        }
    }
    out
}

/// The declared types of one argument taken by `*args`, held by the variable as a tuple.
fn vararg_types(
    session: &mut SessionInfo,
    variable: VariableKey,
    annotation: &ruff_python_ast::Expr,
    scope: SymbolKey,
    position: &ruff_text_size::TextSize,
) -> Vec<EvaluationSymbolPtr> {
    // as for the other parameters of a stub: evaluate now what was left unevaluated
    if session.st()[variable].evaluations.is_empty() {
        let (evals, _) = match scope {
            SymbolKey::Function(function) => Evaluation::of_star_parameter_for_function(
                session, annotation, function, scope, position, false, &mut vec![vec![], vec![]]
            ),
            _ => Evaluation::of_star_parameter(session, annotation, scope, position, false, &mut vec![vec![], vec![]]),
        };
        session.st_mut()[variable].evaluations = evals;
    }
    let held = session.st()[variable].evaluations.first().map(|eval| eval.symbol.get_symbol_ptr().clone());
    held.as_ref().and_then(type_args).and_then(|args| args.first()).cloned().unwrap_or_default()
}

/// `list[Item]`, `dict[str, Item | None]`: the type arguments of `context` after `name`.
pub fn display_with_type_args(session: &SessionInfo, name: &str, context: &Context) -> String {
    if let Some(ContextValue::Signature(callable)) = context.get(ContextKey::Signature) {
        return display_signature(session, callable, 0);
    }
    let Some(ContextValue::TypeArgs(args)) = context.get(ContextKey::TypeArgs) else {
        return name.to_string();
    };
    format!("{name}[{}]", args.iter().map(|alternatives| display_alternatives(session, alternatives, 0)).collect::<Vec<_>>().join(", "))
}

/// `Callable[[int], str]`, `Box[Item] | None`: possible values, as hover shows them.
pub fn display_values(session: &SessionInfo, values: &[EvaluationSymbolPtr]) -> String {
    display_alternatives(session, values, 0)
}

fn display_alternatives(session: &SessionInfo, alternatives: &[EvaluationSymbolPtr], depth: u32) -> String {
    if alternatives.is_empty() {
        return "Any".to_string();
    }
    // the classes of one model show the same name, wherever they stand
    alternatives.iter().map(|ptr| display_ptr(session, ptr, depth)).unique().collect::<Vec<_>>().join(" | ")
}

/// `int, str | None`: lists of possible values (type arguments, parameters), separated by commas.
fn display_list(session: &SessionInfo, lists: &[Vec<EvaluationSymbolPtr>], depth: u32) -> String {
    lists.iter().map(|alternatives| display_alternatives(session, alternatives, depth)).collect::<Vec<_>>().join(", ")
}

fn display_ptr(session: &SessionInfo, ptr: &EvaluationSymbolPtr, depth: u32) -> String {
    match ptr {
        EvaluationSymbolPtr::NONE => "None".to_string(),
        EvaluationSymbolPtr::WEAK(w) | EvaluationSymbolPtr::SELF(w) => {
            if let Some(callable) = signature(ptr) && depth < 4 {
                return display_signature(session, callable, depth);
            }
            let Some(sym) = w.weak.upgrade(session.st()) else { return "Any".to_string() };
            let name = match sym {
                SymbolKey::Class(class) => session.st()[class].shown_name(w.instance == Some(true)),
                _ => session.st().name(sym),
            }.to_string();
            // `...` is held as the `Ellipsis` of builtins
            let name = if name == "ellipsis" || is_ellipsis(session, std::slice::from_ref(ptr)) { "...".to_string() } else { name };
            let star = if is_unpacked(ptr) { "*" } else { "" };
            let shown = match type_args(ptr) {
                Some(args) if depth < 4 => format!("{star}{name}[{}]", display_list(session, args, depth + 1)),
                _ => format!("{star}{name}"),
            };
            if matches!(sym, SymbolKey::Class(_)) && w.instance == Some(false) { format!("type[{shown}]") } else { shown }
        }
        _ => "Any".to_string(),
    }
}

/// `Callable[[A, B], R]`, `Callable[..., R]`.
fn display_signature(session: &SessionInfo, callable: &CallableSignature, depth: u32) -> String {
    let params = match &callable.params {
        CallableParams::Positional(params) => format!("[{}]", display_list(session, params, depth + 1)),
        CallableParams::Of(function) => match function.upgrade(session.st()) {
            Some(function) => format!("<parameters of {}>", session.st().name(function)),
            None => "...".to_string(),
        },
        // the ParamSpec variable of `Callable[P, R]`, `...` if it is gone
        CallableParams::ParamSpec(var) => match var.upgrade(session.st()) {
            Some(var) => session.st().name(var).to_string(),
            None => "...".to_string(),
        },
        CallableParams::Concatenate(prefix, var) => {
            let mut parts: Vec<String> = prefix.iter().map(|alts| display_alternatives(session, alts, depth + 1)).collect();
            parts.push(match var.upgrade(session.st()) {
                Some(var) => session.st().name(var).to_string(),
                None => "...".to_string(),
            });
            format!("Concatenate[{}]", parts.join(", "))
        },
        CallableParams::Any => "...".to_string(),
    };
    format!("Callable[{params}, {}]", display_alternatives(session, &callable.returns, depth + 1))
}
