//! The type of `a + b`: as Python does, the method of the left operand (`__add__`) when it accepts the right one, else
//! the reflected method of the right operand (`__radd__`), tried first when its class is a subclass that overrides it.
//! Where the server is not sure which one runs, or what it gives, the type is unknown.

use ruff_python_ast::{Expr, Operator};

use crate::constants::OYarn;
use crate::core::decorators;
use crate::core::evaluation::{EvaluationSymbolPtr, EvaluationSymbolPtr as Ptr};
use crate::core::generics;
use crate::core::odoo::SyncOdoo;
use crate::core::python_arch_eval::PythonArchEval;
use crate::core::symbols::symbol_keys::{ClassKey, FunctionKey, SymbolKey};
use crate::core::symbols::{ClassSymbol, SymbolTable};
use crate::threads::SessionInfo;

/// Whether an operand is accepted by a parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fit {
    Yes,
    No,
    Undecided,
}

/// What an operator method gives for an operand.
enum Outcome {
    Types(Vec<Ptr>),
    /// It does not accept the operand, or there is none.
    Refused,
    Unknown,
}

/// The method of a binary operator, and its reflected one.
pub(crate) fn methods(op: Operator) -> (&'static str, &'static str) {
    match op {
        Operator::Add => ("__add__", "__radd__"),
        Operator::Sub => ("__sub__", "__rsub__"),
        Operator::Mult => ("__mul__", "__rmul__"),
        Operator::MatMult => ("__matmul__", "__rmatmul__"),
        Operator::Div => ("__truediv__", "__rtruediv__"),
        Operator::Mod => ("__mod__", "__rmod__"),
        Operator::Pow => ("__pow__", "__rpow__"),
        Operator::LShift => ("__lshift__", "__rlshift__"),
        Operator::RShift => ("__rshift__", "__rrshift__"),
        Operator::BitOr => ("__or__", "__ror__"),
        Operator::BitXor => ("__xor__", "__rxor__"),
        Operator::BitAnd => ("__and__", "__rand__"),
        Operator::FloorDiv => ("__floordiv__", "__rfloordiv__"),
    }
}

/// The method of `x op= y`.
pub(crate) fn in_place_method(op: Operator) -> &'static str {
    match op {
        Operator::Add => "__iadd__",
        Operator::Sub => "__isub__",
        Operator::Mult => "__imul__",
        Operator::MatMult => "__imatmul__",
        Operator::Div => "__itruediv__",
        Operator::Mod => "__imod__",
        Operator::Pow => "__ipow__",
        Operator::LShift => "__ilshift__",
        Operator::RShift => "__irshift__",
        Operator::BitOr => "__ior__",
        Operator::BitXor => "__ixor__",
        Operator::BitAnd => "__iand__",
        Operator::FloorDiv => "__ifloordiv__",
    }
}

/// The class `ptr` is an instance of.
fn class_of(session: &SessionInfo, ptr: &Ptr) -> Option<ClassKey> {
    if !ptr.has_weak() || ptr.get_weak().instance != Some(true) {
        return None;
    }
    match ptr.upgrade_weak(session.st()) {
        Some(SymbolKey::Class(class)) => Some(class),
        _ => None,
    }
}

fn is_a(session: &mut SessionInfo, class: ClassKey, base: ClassKey) -> bool {
    class == base || ClassSymbol::inherits(session, class, base, &mut None)
}

/// The member `name` of `class`: a method, something else (`Some(None)`), or nothing.
fn method_of(session: &mut SessionInfo, class: ClassKey, name: &str) -> Option<Option<FunctionKey>> {
    let (members, _) = SymbolTable::get_member_symbol(session, class.into(), name, None, true, false, true, false, false);
    members.first().map(|member| match member {
        SymbolKey::Function(method) => Some(*method),
        _ => None,
    })
}

fn is_external(session: &SessionInfo, method: FunctionKey) -> bool {
    session.st().get_file(method.into()).is_some_and(|file| session.st().is_external(file.into()))
}

fn is_stub(session: &SessionInfo, method: FunctionKey) -> bool {
    session.st().get_file(method.into()).is_some_and(|file| session.st().file_path(file).ends_with(".pyi"))
}

/// The type of `object op <any>`, when it does not depend on the right operand: the operators of a recordset give one of
/// its model (or raise), `str % x` a string.
pub fn result_without_operand(session: &mut SessionInfo, object: &Ptr, op: Operator) -> Option<Ptr> {
    let class = class_of(session, object)?;
    let method = method_of(session, class, methods(op).0)??;
    let owner = generics::owner_class(session, method.into())?;
    let name = session.st().name(owner).clone();
    let is_in = |module: &[&str]| session.sync_odoo.match_tree_from_any_entry(owner, (module, &[name.as_str()]));
    if name == "BaseModel" && matches!(op, Operator::Add | Operator::Sub | Operator::BitAnd | Operator::BitOr)
        && (is_in(&["odoo", "models"]) || is_in(&["odoo", "orm", "models"])) {
            return Some(object.clone());
        }
    if op == Operator::Mod && name == "str" && is_in(&["builtins"]) {
        return Some(generics::weak(owner, Some(true)));
    }
    None
}

/// The types of `left op right`, of known operands. `None` when they are not known for sure.
pub fn results(session: &mut SessionInfo, left: &[Ptr], op: Operator, right: &[Ptr]) -> Option<Vec<Ptr>> {
    let mut types: Vec<Ptr> = vec![];
    for left in left {
        for right in right {
            match apply(session, left, op, right) {
                Outcome::Types(results) => for result in results {
                    if !types.contains(&result) {
                        types.push(result);
                    }
                },
                // `None + b` raises: the value of a `T | None` is not `None` here
                Outcome::Refused if matches!(left, Ptr::NONE) => {},
                Outcome::Refused | Outcome::Unknown => return None,
            }
        }
    }
    Some(types)
}

/// The types of `x` after `x op= y`, of a known `x`. `right`: those of `y`, when known. `None` when they are not known
/// for sure.
pub fn augmented_results(session: &mut SessionInfo, left: &[Ptr], op: Operator, right: Option<&[Ptr]>) -> Option<Vec<Ptr>> {
    let mut types: Vec<Ptr> = vec![];
    for object in left {
        for result in augmented(session, object, op, right)? {
            if !types.contains(&result) {
                types.push(result);
            }
        }
    }
    Some(types)
}

fn augmented(session: &mut SessionInfo, object: &Ptr, op: Operator, right: Option<&[Ptr]>) -> Option<Vec<Ptr>> {
    let name = in_place_method(op);
    if let Some(class) = class_of(session, object) && let Some(method) = method_of(session, class, name) {
        let gives_itself = gives_itself(session, method?, object, class);
        match right {
            // the method says what it gives whatever the operand (`list.__iadd__`)
            None => return gives_itself.then(|| vec![object.clone()]),
            Some(right) => {
                let mut types: Vec<Ptr> = vec![];
                for other in right {
                    let results = match call(session, object, name, other, Some(methods(op).0)) {
                        Outcome::Refused => results(session, std::slice::from_ref(object), op, std::slice::from_ref(other))?,
                        _ if gives_itself => vec![object.clone()],
                        Outcome::Types(results) => results,
                        Outcome::Unknown => return None,
                    };
                    types.extend(results);
                }
                return Some(types);
            },
        }
    }
    if let Some(result) = result_without_operand(session, object, op) {
        return Some(vec![result]);
    }
    results(session, std::slice::from_ref(object), op, right?)
}

/// Whether `method` and its overloads give the object they are called on.
fn gives_itself(session: &mut SessionInfo, method: FunctionKey, object: &Ptr, class: ClassKey) -> bool {
    generics::overload_chain(session, method).into_iter().all(|overload| {
        if is_external(session, overload) {
            SyncOdoo::ensure_generic_func_evaluations(session, overload);
        } else {
            SyncOdoo::ensure_func_evaluations(session, overload);
        }
        if session.st()[overload].decorated.is_some() {
            return false;
        }
        let results = decorators::method_results(session, object, class.into(), overload, &[]);
        !results.is_empty() && results.iter().all(|result| matches!(result, Ptr::SELF(_)) || is_self(session, result) || result == object)
    })
}

fn apply(session: &mut SessionInfo, left: &Ptr, op: Operator, right: &Ptr) -> Outcome {
    let (name, reflected) = methods(op);
    let (left_class, right_class) = (class_of(session, left), class_of(session, right));
    // an object of no class the server knows (a class, a function)
    if (left_class.is_none() && !matches!(left, Ptr::NONE)) || (right_class.is_none() && !matches!(right, Ptr::NONE)) {
        return Outcome::Unknown;
    }
    if let (Some(left_class), Some(right_class)) = (left_class, right_class) {
        // a `date` becomes a `datetime` with the hours of a `relativedelta`
        let dated = |session: &mut SessionInfo, a: ClassKey, b: ClassKey|
            inherits_named(session, a, "date") && !inherits_named(session, a, "datetime") && inherits_named(session, b, "relativedelta");
        if dated(session, left_class, right_class) || dated(session, right_class, left_class) {
            return Outcome::Unknown;
        }
        // the reflected method of a subclass that overrides it runs first
        if left_class != right_class && ClassSymbol::inherits(session, right_class, left_class, &mut None)
            && let Some(method) = method_of(session, right_class, reflected)
            && method_of(session, left_class, reflected) != Some(method) {
                match call(session, right, reflected, left, None) {
                    Outcome::Refused => {},
                    outcome => return outcome,
                }
            }
    }
    if left_class.is_some() {
        match call(session, left, name, right, Some(reflected)) {
            Outcome::Refused => {},
            outcome => return outcome,
        }
    }
    if right_class.is_some() && left_class != right_class {
        match call(session, right, reflected, left, None) {
            // `None` and something else: refused, not unknown
            Outcome::Refused if left_class.is_some() => Outcome::Unknown,
            outcome => outcome,
        }
    } else if left_class.is_none() {
        Outcome::Refused
    } else {
        Outcome::Unknown
    }
}

/// Whether `class` or one of its bases has this name (`date`, of `datetime` or of freezegun).
fn inherits_named(session: &SessionInfo, class: ClassKey, name: &str) -> bool {
    let mut seen: Vec<ClassKey> = vec![];
    let mut queue = vec![class];
    while let Some(class) = queue.pop() {
        if seen.contains(&class) {
            continue;
        }
        seen.push(class);
        if session.st()[class].name == name {
            return true;
        }
        queue.extend(session.st()[class].bases.iter().filter_map(|base| base.upgrade(session.st())));
    }
    false
}

/// `object.name(other)`: the first overload that accepts `other`. `reflected`: the method of `other` that runs when this
/// one refuses it.
fn call(session: &mut SessionInfo, object: &Ptr, name: &str, other: &Ptr, reflected: Option<&str>) -> Outcome {
    let Some(class) = class_of(session, object) else { return Outcome::Unknown };
    let method = match method_of(session, class, name) {
        None => return Outcome::Refused,
        Some(None) => return Outcome::Unknown,
        Some(Some(method)) => method,
    };
    // the types of an object of a generic class without type arguments (`[]`) are not known
    let generic = generics::owner_class(session, method.into()).is_some_and(|owner| generics::has_type_params(session, owner));
    if generic && generics::type_args(object).is_none() && generics::has_type_params(session, class.into()) {
        return Outcome::Unknown;
    }
    let mut overloads = generics::overload_chain(session, method);
    overloads.reverse();
    let several = overloads.len() > 1;
    let mut undecided: Vec<Option<Vec<Ptr>>> = vec![];
    for overload in overloads {
        if is_external(session, overload) {
            SyncOdoo::ensure_generic_func_evaluations(session, overload);
        } else {
            SyncOdoo::ensure_func_evaluations(session, overload);
        }
        if session.st()[overload].decorated.is_some() {
            return Outcome::Unknown;
        }
        let fit = accepts_operand(session, overload, object, class, other, reflected, several);
        if fit == Fit::No {
            continue;
        }
        let types = result_types(session, overload, object, class, other);
        if fit == Fit::Undecided {
            undecided.push(types);
            continue;
        }
        return match types {
            Some(types) if undecided.iter().all(|other| other.as_ref() == Some(&types)) => Outcome::Types(types),
            _ => Outcome::Unknown,
        };
    }
    if undecided.is_empty() { Outcome::Refused } else { Outcome::Unknown }
}

/// The types `method` gives for `object` and `other`; `None` when one is not known.
fn result_types(session: &mut SessionInfo, method: FunctionKey, object: &Ptr, class: ClassKey, other: &Ptr) -> Option<Vec<Ptr>> {
    let mut types: Vec<Ptr> = vec![];
    for result in decorators::method_results(session, object, class.into(), method, &[vec![other.clone()]]) {
        if matches!(result, Ptr::SELF(_)) {
            if !types.contains(object) {
                types.push(object.clone());
            }
            continue;
        }
        if generics::has_type_vars(session, &result) {
            return None;
        }
        for followed in SymbolTable::follow_ref(&result, session, None, false, false, None, None) {
            // `None`: also a method with no known result
            let symbol = followed.upgrade_weak(session.st())?;
            match symbol {
                SymbolKey::Variable(_) => return None,
                SymbolKey::Class(result_class) => {
                    let name: &OYarn = &session.st()[result_class].name;
                    if matches!(name.as_str(), "_NotImplementedType" | "NotImplementedType") {
                        continue;
                    }
                },
                _ => {},
            }
            if !decorators::is_informative(session, &followed) && !matches!(followed, Ptr::SELF(_)) {
                return None;
            }
            let followed = if matches!(followed, Ptr::SELF(_)) { object.clone() } else { followed };
            // `list[A] + list[B]`: the items are either, as of `list[A | B]`
            let followed = match generics::type_args(&followed) {
                Some(args) => {
                    let args = args.iter().map(|types| generics::optional_union(session, types.clone())).collect();
                    generics::with_type_args(followed, args)
                },
                None => followed,
            };
            if !types.contains(&followed) {
                types.push(followed);
            }
        }
    }
    // `-> NoReturn` gives no type
    (!types.is_empty() && types.iter().all(|t| !is_no_return(session, t))).then_some(types)
}

fn is_no_return(session: &SessionInfo, ptr: &Ptr) -> bool {
    ptr.upgrade_weak(session.st()).is_some_and(|symbol| matches!(session.st().name(symbol).as_str(), "NoReturn" | "Never"))
}

/// Whether the parameter after `self` of `method` accepts `other`.
fn accepts_operand(session: &mut SessionInfo, method: FunctionKey, object: &Ptr, class: ClassKey, other: &Ptr, reflected: Option<&str>, several: bool) -> Fit {
    // `def __add__(self: list[int], ...)`: `LiteralString` is `str`
    let Some((_, self_annotation)) = generics::param_types(session, method, 0) else { return Fit::Undecided };
    if self_annotation.is_some_and(|annotation| !names(&annotation, "LiteralString")) {
        return Fit::Undecided;
    }
    let Some((params, annotation)) = generics::param_types(session, method, 1) else { return Fit::Undecided };
    // whatever is given: the method decides when it runs, if something else can run instead
    let accepts_any = |session: &mut SessionInfo| {
        let same_class = class_of(session, other) == Some(class);
        let has_other = match (class_of(session, other), reflected) {
            (Some(other), Some(reflected)) => method_of(session, other, reflected).is_some(),
            _ => false,
        };
        if same_class || !has_other { Fit::Yes } else { Fit::Undecided }
    };
    let Some(annotation) = annotation else { return accepts_any(session) };
    // a value the type of the operand does not tell, its position in the source
    if mentions(&annotation, "Literal") {
        return Fit::Undecided;
    }
    let owner = generics::owner_class(session, method.into());
    let bindings = match owner {
        Some(owner) => generics::bindings_for(session, class.into(), generics::type_args(object), owner),
        None => vec![],
    };
    let params = generics::substitute_all(session, &params, &bindings);
    if params.is_empty() {
        return Fit::Undecided;
    }
    let mut fit = Fit::No;
    for param in params.iter() {
        let param = &resolved(session, param);
        let fits = if generics::is_any(session, param) || is_object(session, param) {
            if is_stub(session, method) { Fit::Yes } else { accepts_any(session) }
        } else if matches!(param, Ptr::SELF(_)) || is_self(session, param) {
            accepts(session, object, other, several, 0)
        } else {
            accepts(session, param, other, several, 0)
        };
        match fits {
            Fit::Yes => return Fit::Yes,
            Fit::Undecided => fit = Fit::Undecided,
            Fit::No => {},
        }
    }
    fit
}

/// Whether `annotation` is the name `name`, also of a module.
fn names(annotation: &Expr, name: &str) -> bool {
    match annotation {
        Expr::Name(n) => n.id.as_str() == name,
        Expr::Attribute(a) => a.attr.id.as_str() == name,
        _ => false,
    }
}

fn mentions(annotation: &Expr, name: &str) -> bool {
    match annotation {
        Expr::Subscript(s) => names(&s.value, name) || mentions(&s.slice, name),
        Expr::BinOp(b) => mentions(&b.left, name) || mentions(&b.right, name),
        Expr::Tuple(t) => t.elts.iter().any(|elt| mentions(elt, name)),
        _ => false,
    }
}

/// `ptr` with the name of an imported class (`from typing import SupportsIndex`) replaced by the class.
fn resolved(session: &mut SessionInfo, ptr: &Ptr) -> Ptr {
    let Some(variable @ SymbolKey::Variable(_)) = ptr.upgrade_weak(session.st()) else { return ptr.clone() };
    let symbol = generics::resolve_imports_building(session, variable);
    if symbol == variable || !ptr.has_weak() {
        return ptr.clone();
    }
    let mut ptr = ptr.clone();
    ptr.get_mut_weak().weak = symbol.into();
    ptr
}

/// `typing.Self`
fn is_self(session: &SessionInfo, ptr: &Ptr) -> bool {
    ptr.upgrade_weak(session.st()).is_some_and(|symbol| session.st().name(symbol) == "Self"
        && ["typing", "typing_extensions"].iter().any(|module| session.sync_odoo.match_tree_from_any_entry(symbol, (&[module], &["Self"]))))
}

fn is_object(session: &SessionInfo, ptr: &Ptr) -> bool {
    ptr.upgrade_weak(session.st()).is_some_and(|symbol| matches!(symbol, SymbolKey::Class(_))
        && session.st().name(symbol) == "object" && session.sync_odoo.match_tree_from_any_entry(symbol, (&["builtins"], &["object"])))
}

/// Whether a value of type `arg` is accepted where `param` is declared. An object declared of a base of `param` may be
/// one: undecided, unless other overloads follow (they are written from the most specific).
fn accepts(session: &mut SessionInfo, param: &EvaluationSymbolPtr, arg: &EvaluationSymbolPtr, several: bool, depth: u32) -> Fit {
    if depth > 4 {
        return Fit::Undecided;
    }
    let param = &resolved(session, param);
    if generics::type_var_of(session, param).is_some() {
        let Some(variable) = param.upgrade_weak(session.st()) else { return Fit::Undecided };
        let SymbolKey::Variable(variable) = generics::resolve_imports(session, variable) else { return Fit::Undecided };
        let bound = session.st()[variable].type_var_bound.clone();
        if bound.is_empty() {
            return Fit::Yes;
        }
        return any_of(bound.iter().map(|alternative| accepts(session, alternative, arg, several, depth + 1)));
    }
    if matches!(param, Ptr::NONE) || matches!(arg, Ptr::NONE) {
        return match (param, arg) {
            (Ptr::NONE, Ptr::NONE) => Fit::Yes,
            (Ptr::NONE, _) => Fit::No,
            _ => match class_of(session, param) {
                Some(class) if session.st()[class].is_protocol || is_object(session, param) => Fit::Undecided,
                Some(_) => Fit::No,
                None => Fit::Undecided,
            },
        };
    }
    if generics::signature(param).is_some() {
        return Fit::Undecided;
    }
    let (Some(param_class), Some(arg_class)) = (class_of(session, param), class_of(session, arg)) else { return Fit::Undecided };
    if generics::is_any(session, param) || is_object(session, param) {
        return Fit::Yes;
    }
    let param_args = generics::type_args(param).cloned().filter(|args| !args.is_empty());
    if is_a(session, arg_class, param_class) {
        let Some(param_args) = param_args else { return Fit::Yes };
        return accepts_args(session, param_class, &param_args, arg_class, arg, depth);
    }
    if session.st()[param_class].is_protocol {
        let inherited = session.st()[param_class].bases.iter().filter_map(|base| base.upgrade(session.st()))
            .any(|base| !matches!(session.st()[base].name.as_str(), "object" | "Protocol" | "Generic" | "_SpecialForm"));
        let plain = !inherited && param_args.is_none();
        return match implements(session, arg_class, param_class) {
            Some(true) if plain && PythonArchEval::implements_protocol(session, arg_class, param_class) => Fit::Yes,
            Some(false) => Fit::No,
            _ => Fit::Undecided,
        };
    }
    // `int` is accepted as a `float`, both as a `complex` (PEP 484)
    let (param_name, arg_names) = (session.st()[param_class].name.clone(), ["int", "float"]);
    if matches!(param_name.as_str(), "float" | "complex")
        && arg_names.iter().any(|name| *name != param_name.as_str() && inherits_named(session, arg_class, name)) {
            return Fit::Yes;
        }
    if !several && ClassSymbol::inherits(session, param_class, arg_class, &mut None) {
        return Fit::Undecided;
    }
    Fit::No
}

fn any_of(fits: impl Iterator<Item = Fit>) -> Fit {
    let mut result = Fit::No;
    for fit in fits {
        match fit {
            Fit::Yes => return Fit::Yes,
            Fit::Undecided => result = Fit::Undecided,
            Fit::No => {},
        }
    }
    result
}

/// `list[A]` given `list[B]`: the type arguments, one by one. Equal ones are accepted, types with nothing in common are
/// not; whether a subclass is depends on the variance.
fn accepts_args(session: &mut SessionInfo, param_class: ClassKey, param_args: &generics::TypeArgs, arg_class: ClassKey, arg: &Ptr, depth: u32) -> Fit {
    let variables = generics::params_of(session, param_class.into());
    let args = generics::type_args(arg).cloned();
    let (mut given, mut wanted): (generics::TypeArgs, generics::TypeArgs) = if generics::is_tuple(session, param_class.into()) {
        match args {
            Some(args) => (args, param_args.clone()),
            None => return Fit::Undecided,
        }
    } else {
        let env = generics::bindings_for(session, arg_class.into(), args.as_ref(), param_class.into());
        let given = variables.iter().map(|variable| env.iter().find(|(v, _)| v == variable).map(|(_, types)| types.clone()).unwrap_or_default()).collect();
        (given, param_args.clone())
    };
    // `tuple[T, ...]` given `tuple[A, B]`
    if generics::is_tuple(session, param_class.into()) {
        if wanted.len() == 2 && generics::is_ellipsis(session, &wanted[1]) {
            let item = wanted[0].clone();
            given.retain(|types| !generics::is_ellipsis(session, types));
            wanted = vec![item; given.len()];
        } else if given.iter().any(|types| generics::is_ellipsis(session, types)) {
            return Fit::Undecided;
        }
    }
    if given.len() != wanted.len() {
        return Fit::Undecided;
    }
    let mut result = Fit::Yes;
    for (wanted, given) in wanted.iter().zip(given.iter()) {
        if wanted.is_empty() || given.is_empty() {
            result = if result == Fit::No { Fit::No } else { Fit::Undecided };
            continue;
        }
        for given in given {
            let fit = any_of(wanted.iter().map(|wanted| {
                if wanted == given {
                    return Fit::Yes;
                }
                match accepts(session, wanted, given, false, depth + 1) {
                    // a type variable, `object`: anything; a subclass: as the variance says
                    Fit::Yes if generics::has_type_vars(session, wanted) || generics::is_any(session, wanted) || is_object(session, wanted) => Fit::Yes,
                    Fit::Yes if class_of(session, wanted) == class_of(session, given) => Fit::Yes,
                    Fit::Yes => Fit::Undecided,
                    fit => fit,
                }
            }));
            match fit {
                Fit::Yes => {},
                Fit::No => result = Fit::No,
                Fit::Undecided if result == Fit::Yes => result = Fit::Undecided,
                Fit::Undecided => {},
            }
        }
    }
    result
}

/// Whether `class` has the special methods of `protocol`; `None` when the protocol has none of its own.
fn implements(session: &mut SessionInfo, class: ClassKey, protocol: ClassKey) -> Option<bool> {
    let names: Vec<String> = session.st().iter_symbols(protocol.into()).map(|(name, _)| name.to_string())
        .filter(|name| name.starts_with("__") && !matches!(name.as_str(), "__slots__" | "__doc__")).collect();
    if names.is_empty() {
        return None;
    }
    Some(names.iter().all(|name| {
        let (members, _) = SymbolTable::get_member_symbol(session, class.into(), name, None, true, false, true, false, false);
        !members.is_empty()
    }))
}
