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

use crate::constants::SymType;
use crate::core::evaluation::{Evaluation, EvaluationSymbolPtr, EvaluationSymbolWeak};
use crate::core::evaluation_context::{Context, ContextKey, ContextValue};
use crate::core::odoo::SyncOdoo;
use crate::core::symbols::SymbolTable;
use crate::core::symbols::function_symbol::{Argument, ArgumentType};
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
            && let Some(file) = session.st().get_file(current) {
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

/// The item at index `index` (an integer literal, negative from the end) of a tuple of
/// several types (`tuple[A, B]`): its alternatives, empty when unknown. `None` when `class` is
/// not such a tuple or `index` not such a literal.
pub fn tuple_item(session: &SessionInfo, class: SymbolKey, args: Option<&TypeArgs>, index: &ruff_python_ast::Expr) -> Option<Vec<EvaluationSymbolPtr>> {
    use ruff_python_ast::{Expr, UnaryOp};
    let args = args?;
    if args.len() < 2 || !is_tuple(session, class) || (args.len() == 2 && is_ellipsis(session, &args[1])) {
        return None;
    }
    let literal = |expr: &Expr| match expr {
        Expr::NumberLiteral(number) => number.value.as_int()?.as_i64(),
        _ => None,
    };
    let index = match index {
        Expr::UnaryOp(unary) if unary.op == UnaryOp::USub => -literal(&unary.operand)?,
        other => literal(other)?,
    };
    let index = if index < 0 { args.len() as i64 + index } else { index };
    let Some(alternatives) = usize::try_from(index).ok().and_then(|i| args.get(i)) else { return Some(vec![]) };
    Some(alternatives.iter().filter(|p| p.has_weak() && type_var_of(session, p).is_none()).cloned().collect())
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
            return vec![];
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
    let first = bind_args(session, receiver, params_of(receiver), args.cloned().unwrap_or_default());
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
                    _ => callable.params.clone(),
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
        let (evals, _) = Evaluation::eval_from_ast(session, expression, f, &position, true, &mut vec![vec![], vec![]]);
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

/// The overloads of `f` that accept the arguments of `call` (`skip_first`: the first
/// parameter is bound, `self` or `cls`): positional arguments by position, keyword arguments
/// by name, every parameter without default given once. All of them when none does.
pub fn select_call_overloads(session: &SessionInfo, f: FunctionKey, call: &ruff_python_ast::Arguments, skip_first: bool) -> Vec<FunctionKey> {
    let chain = overload_chain(session, f);
    if chain.len() < 2 {
        return chain;
    }
    // `f(*xs)`, `f(**kw)`: the arguments cannot be matched to the parameters.
    if call.args.iter().any(|arg| arg.is_starred_expr()) || call.keywords.iter().any(|k| k.arg.is_none()) {
        return chain;
    }
    let is_none = |e: &ruff_python_ast::Expr| matches!(e, ruff_python_ast::Expr::NoneLiteral(_));
    // `def get(self, key, default: None = None)`: only when that argument is None.
    let none_only = |p: &Argument| matches!(p.annotation.as_deref(), Some(ruff_python_ast::Expr::NoneLiteral(_)));
    let accepts = |candidate: &FunctionKey| {
        let func = &session.st()[*candidate];
        let params: Vec<&Argument> = func.args.iter().skip(usize::from(skip_first)).collect();
        let has = |t: ArgumentType| params.iter().any(|p| p.arg_type == t);
        let positional: Vec<usize> = (0..params.len())
            .filter(|&i| matches!(params[i].arg_type, ArgumentType::POS_ONLY | ArgumentType::ARG))
            .collect();
        if call.args.len() > positional.len() && !has(ArgumentType::VARARG) {
            return false;
        }
        let mut given: Vec<usize> = positional.iter().copied().take(call.args.len()).collect();
        if given.iter().zip(call.args.iter()).any(|(&i, value)| none_only(params[i]) && !is_none(value)) {
            return false;
        }
        for keyword in call.keywords.iter() {
            let Some(name) = keyword.arg.as_ref() else { return false };
            let param = (0..params.len()).find(|&i| {
                matches!(params[i].arg_type, ArgumentType::ARG | ArgumentType::KWORD_ONLY)
                    && params[i].symbol.upgrade(session.st()).is_some_and(|v| session.st().name(v) == name.id.as_str())
            });
            match param {
                Some(i) if given.contains(&i) => return false,
                Some(i) if none_only(params[i]) && !is_none(&keyword.value) => return false,
                Some(i) => given.push(i),
                None if has(ArgumentType::KWARG) => {}
                None => return false,
            }
        }
        (0..params.len()).all(|i| {
            matches!(params[i].arg_type, ArgumentType::VARARG | ArgumentType::KWARG)
                || params[i].default_value.is_some()
                || given.contains(&i)
        })
    };
    // Stubs list the overloads from the most specific: keep their order.
    let selected: Vec<FunctionKey> = chain.iter().rev().copied().filter(accepts).collect();
    if selected.is_empty() { chain } else { selected }
}

/// The possible types of a call or an item from several overloads or a substituted union,
/// as `optional_union` keeps those of an annotation: duplicates are removed; a type variable
/// left unbound, or several different types (`None` aside), say nothing.
pub fn merge_alternatives(session: &SessionInfo, alternatives: Vec<EvaluationSymbolPtr>) -> Vec<EvaluationSymbolPtr> {
    let same = |a: &EvaluationSymbolPtr, b: &EvaluationSymbolPtr| match (a, b) {
        (EvaluationSymbolPtr::WEAK(x), EvaluationSymbolPtr::WEAK(y)) => {
            x.weak == y.weak && x.instance == y.instance && x.is_super == y.is_super && x.context.identity_view() == y.context.identity_view()
        }
        _ => a == b,
    };
    let mut unique: Vec<EvaluationSymbolPtr> = vec![];
    for alternative in alternatives {
        if type_var_of(session, &alternative).is_some() {
            return vec![];
        }
        match unique.iter_mut().find(|u| same(u, &alternative)) {
            // a duplicate from a literal marks the one kept, so the result does not depend on the order
            Some(kept) => if is_literal_item(&alternative) && kept.has_weak() {
                kept.get_mut_weak().context.insert(ContextKey::LiteralItem, ContextValue::BOOLEAN(true));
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
/// anything, and a call on it is not reported.
pub fn union_of(session: &SessionInfo, alternatives: Vec<EvaluationSymbolPtr>) -> Vec<EvaluationSymbolPtr> {
    let open = alternatives.iter().any(|ptr| is_any(session, ptr));
    alternatives.into_iter().map(|mut ptr| {
        if ptr.has_weak() {
            ptr.get_mut_weak().context.insert(ContextKey::UnionAlternative, ContextValue::BOOLEAN(!open));
        }
        ptr
    }).collect()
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

/// Whether `ptr` is one type of a union with `Any` (see `union_of`).
pub fn is_open_union_alternative(ptr: &EvaluationSymbolPtr) -> bool {
    ptr.has_weak() && matches!(ptr.get_weak().context.get(ContextKey::UnionAlternative), Some(ContextValue::BOOLEAN(false)))
}

/// Whether `ptr` is an item type of a literal (see `Evaluation::literal_type_args`).
pub fn is_literal_item(ptr: &EvaluationSymbolPtr) -> bool {
    ptr.has_weak() && matches!(ptr.get_weak().context.get(ContextKey::LiteralItem), Some(ContextValue::BOOLEAN(true)))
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
        if !types.contains(alternative) {
            types.push(alternative.clone());
        }
    }
    if types.len() > 1 {
        return union_of(session, alternatives);
    }
    alternatives
}

/// Whether `ptr` is or contains a type variable.
pub fn has_type_vars(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> bool {
    type_var_of(session, ptr).is_some()
        || type_args(ptr).is_some_and(|args| args.iter().flatten().any(|arg| has_type_vars(session, arg)))
        || signature(ptr).is_some_and(|callable| {
            callable.returns.iter().any(|r| has_type_vars(session, r))
                || match &callable.params {
                    CallableParams::Positional(params) => params.iter().flatten().any(|p| has_type_vars(session, p)),
                    CallableParams::ParamSpec(_) => true,
                    _ => false,
                }
        })
}

fn push_binding(bindings: &mut Bindings, var: Wk<SymbolKey>, value: EvaluationSymbolPtr) {
    match bindings.iter_mut().find(|(v, _)| *v == var) {
        Some((_, values)) => {
            if !values.contains(&value) {
                values.push(value);
            }
        }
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
        if let CallableParams::ParamSpec(var) = &callable.params {
            push_binding(out, *var, arg.clone());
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
            let (evals, _) = Evaluation::eval_from_ast(session, &annotation, scope, &position, true, &mut vec![vec![], vec![]]);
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
        let (evals, _) = Evaluation::of_star_parameter(session, annotation, scope, position, false, &mut vec![vec![], vec![]]);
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
        CallableParams::Any => "...".to_string(),
    };
    format!("Callable[{params}, {}]", display_alternatives(session, &callable.returns, depth + 1))
}
