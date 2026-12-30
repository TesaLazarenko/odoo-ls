//! Errors of Python itself in the values of code: an attribute that a value has not (`"abc".uper()`), operands that an
//! operator does not take (`"x" + 5`), an item of what has none, an argument or a returned value of another type than the
//! annotation says. Odoo code is mostly not annotated, and a variable often holds one value or another: an error is
//! reported only when every type the value may have is known, and none of them fits.

use ruff_python_ast::{CmpOp, Expr, ExprAttribute, ExprBinOp, ExprCall, ExprCompare, ExprSubscript, Number, Operator, ExprUnaryOp, Stmt, StmtFunctionDef, UnaryOp};
use ruff_python_ast::visitor::{self, Visitor};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::core::constructors::{ClassParameters, ConstructorField, is_named_tuple, parameters, resolution_order};
use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::evaluation::{Evaluation, EvaluationSymbolPtr, EvaluationValue};
use crate::core::evaluation_context::Context;
use crate::core::generics;
use crate::core::known_value::ast_of;
use crate::core::python_validator::trusted::{are_trusted, is_ignored};
use crate::core::symbols::SymbolTable;
use crate::core::type_narrowing::dotted_path;
use crate::core::symbols::storage::function_symbol::{Argument, ArgumentType};
use crate::core::symbols::symbol_keys::{ClassKey, FunctionKey, SymbolKey};
use crate::threads::SessionInfo;

/// The types whose operators are known here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Builtin {
    Number,
    /// `float` and `complex` have no index.
    Float,
    Str,
    Bytes,
    List,
    Tuple,
    Dict,
    Set,
    Date,
    Datetime,
    Timedelta,
}

/// The class of `types`, instances of classes known with all their bases. `None` when one is something else.
/// `None` values are left out: code often tells them apart in ways that are not followed here.
fn instances(session: &SessionInfo, types: &[EvaluationSymbolPtr]) -> Option<Vec<ClassKey>> {
    let mut classes = vec![];
    for ptr in types {
        if matches!(ptr, EvaluationSymbolPtr::NONE) || generics::is_known_false(ptr) {
            continue;
        }
        if generics::may_be_of_unknown_type(ptr)
            || generics::is_beside_unknown(ptr)
            || generics::is_object(session, ptr)
            || !ptr.has_weak()
            || ptr.get_weak().instance != Some(true)
            || ptr.get_weak().is_super
        {
            return None;
        }
        let Some(SymbolKey::Class(class)) = ptr.upgrade_weak(session.st()) else {
            return None;
        };
        resolution_order(session, class, 0)?;
        match session.st()[class].name.as_str() {
            // `False` stands for no value, as `None`
            "bool" => continue,
            // types that stand for others, and what a `Binary` field gives, which may be anything
            "_Alias" | "function" | "TypeVar" | "bytes" | "tzinfo" | "BaseModel" | "type" | "Reader" | "frozendict" => return None,
            // a value declared as one of these often has more than it says
            "Collection" | "Iterable" | "Sequence" | "Mapping" | "Container" => return None,
            _ => classes.push(class),
        }
    }
    (!classes.is_empty()).then_some(classes)
}

/// The classes of the values of `evals`, when they are all known.
fn classes_of(session: &mut SessionInfo, evals: &[Evaluation], scope: SymbolKey, context: &Context) -> Option<Vec<ClassKey>> {
    if evals.is_empty() {
        return None;
    }
    let types = Evaluation::all_known_types(session, evals, scope, context)?;
    instances(session, &types)
}

/// The values of `expr`, which has been checked already: checking it again in each expression that has it would double
/// the work per level of nested calls.
pub(super) fn values_of_expr(session: &mut SessionInfo, expr: &Expr, scope: SymbolKey) -> Vec<Evaluation> {
    let mut dependencies = vec![vec![], vec![], vec![]];
    let is_nested = std::mem::replace(&mut session.sync_odoo.evaluates_unchecked, true);
    let (evals, _) = Evaluation::eval_from_ast(session, expr, scope, &expr.start(), false, &mut dependencies);
    session.sync_odoo.evaluates_unchecked = is_nested;
    evals
}

/// The classes of the values of the expression `expr`.
fn classes_of_expr(session: &mut SessionInfo, expr: &Expr, scope: SymbolKey, context: &Context) -> Option<Vec<ClassKey>> {
    let evals = values_of_expr(session, expr, scope);
    classes_of(session, &evals, scope, context)
}

/// The classes of the values of `expr`, when they are all known.
pub(super) fn known_classes(session: &mut SessionInfo, expr: &Expr, scope: SymbolKey) -> Option<Vec<ClassKey>> {
    classes_of_expr(session, expr, scope, &Context::default())
}

fn is_named(session: &SessionInfo, class: ClassKey, module: &str, name: &str) -> bool {
    session.st()[class].name == name && session.sync_odoo.match_tree_from_any_entry(class.into(), (&[module], &[name]))
}

/// The built-in type `class` is, not a subclass, which may define the operators itself.
fn builtin(session: &SessionInfo, class: ClassKey) -> Option<Builtin> {
    let (module, type_) = match session.st()[class].name.as_str() {
        "int" | "bool" => ("builtins", Builtin::Number),
        "float" => ("builtins", Builtin::Float),
        "str" => ("builtins", Builtin::Str),
        "bytes" => ("builtins", Builtin::Bytes),
        "list" => ("builtins", Builtin::List),
        "tuple" => ("builtins", Builtin::Tuple),
        "dict" => ("builtins", Builtin::Dict),
        "set" | "frozenset" => ("builtins", Builtin::Set),
        "date" => ("datetime", Builtin::Date),
        "datetime" => ("datetime", Builtin::Datetime),
        "timedelta" => ("datetime", Builtin::Timedelta),
        _ => return None,
    };
    is_named(session, class, module, session.st()[class].name.as_str()).then_some(type_)
}

fn builtins(session: &SessionInfo, classes: &[ClassKey]) -> Option<Vec<Builtin>> {
    classes.iter().map(|&class| builtin(session, class)).collect()
}

/// `'str'`, `'str' or 'int'`
fn describe(session: &SessionInfo, classes: &[ClassKey]) -> String {
    let mut names: Vec<String> = vec![];
    for &class in classes {
        let symbol = &session.st()[class];
        let name = format!("'{}'", symbol._model.as_ref().map_or(symbol.name.as_str(), |model| model.name.as_str()));
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(" or ")
}

/// The diagnostic of `value.name` when no value has the attribute, `bases` being the values.
pub(crate) fn check_attribute(
    session: &mut SessionInfo,
    expr: &ExprAttribute,
    bases: &[Evaluation],
    scope: SymbolKey,
    context: &Context,
) -> Option<Diag> {
    let name = expr.attr.as_str();
    // (an empty name is of a text that is being written; `_Class__name` is a private attribute; Odoo gives `runbot` to the loggers)
    if name.is_empty() || !expr.ctx.is_load() || name.starts_with("__") || (name.starts_with('_') && name.contains("__")) || name == "runbot" {
        return None;
    }
    // `hasattr(value, "name")`
    let is_asked = |session: &SessionInfo| session.st().get_file(scope).is_some_and(|file| names_as_string(session, file, name));
    // (`os.path` is one of two modules)
    let without: Option<Vec<String>> = bases.iter().map(|base| stub_module_without(session, base, name, scope, context)).collect();
    if let Some(module) = without.and_then(|modules| modules.into_iter().next()) {
        if is_asked(session) {
            return None;
        }
        return create_diag(session, DiagnosticCode::OLS01013, &[name, &format!("module '{module}'")], expr.attr.range());
    }
    // `self` may be an object of a subclass that has it
    if matches!(&*expr.value, Expr::Name(value) if matches!(value.id.as_str(), "self" | "cls")) {
        return None;
    }
    let types = Evaluation::all_known_types(session, bases, scope, context)?;
    let is_class_object = types.iter().all(|ptr| ptr.has_weak() && ptr.get_weak().instance == Some(false));
    let classes = match is_class_object {
        true => types
            .iter()
            .map(|ptr| match ptr.upgrade_weak(session.st()) {
                Some(SymbolKey::Class(class)) => {
                    let symbol = &session.st()[class];
                    (symbol.metaclass.is_none() && symbol._model.is_none()).then_some(class)
                }
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?,
        false => instances(session, &types)?,
    };
    for &class in &classes {
        if !surely_lacks(session, class, name, is_class_object) {
            return None;
        }
    }
    if is_asked(session) || !are_trusted(session, &[&expr.value], scope) {
        return None;
    }
    let owner = describe(session, &classes);
    let owner = if is_class_object { format!("class {owner}") } else { owner };
    create_diag(session, DiagnosticCode::OLS01013, &[name, &owner], expr.attr.range())
}

/// The name of the module `base` when it is a stub that does not declare `name`: the stubs tell all of their module.
fn stub_module_without(
    session: &mut SessionInfo,
    base: &Evaluation,
    name: &str,
    scope: SymbolKey,
    context: &Context,
) -> Option<String> {
    let ptr = base.symbol.get_symbol(session, Some(context), &mut vec![], Some(scope));
    if name.starts_with('_') {
        return None;
    }
    let [followed] = &SymbolTable::follow_ref(&ptr, session, Some(context), false, false, None, None)[..] else {
        return None;
    };
    let module = followed.upgrade_weak(session.st())?;
    if !matches!(module, SymbolKey::File(_) | SymbolKey::PythonPackage(_)) {
        return None;
    }
    let file = session.st().get_file(module)?;
    let path = session.st().file_path(file).replace('\\', "/");
    // the others may be stubs of another version than the one installed
    if !path.ends_with(".pyi") || !path.contains("/typeshed/stdlib/") {
        return None;
    }
    for name in [name, "__getattr__"] {
        if !SymbolTable::get_member_symbol(session, module, name, None, false, false, false, true, false).0.is_empty() {
            return None;
        }
    }
    // declared for another platform or version, or a module of the package that is not imported here
    let text = std::fs::read_to_string(&path).ok()?;
    // `logging.RUNBOT = 25`: a level that the project adds
    if session.st().name(module) == "logging" && !name.contains(|c: char| c.is_lowercase()) {
        return None;
    }
    let is_declared = text.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| word == name);
    let folder = path.strip_suffix("/__init__.pyi");
    let is_submodule = folder.is_some_and(|folder| {
        std::path::Path::new(&format!("{folder}/{name}.pyi")).exists() || std::path::Path::new(&format!("{folder}/{name}")).exists()
    });
    (!is_declared && !is_submodule).then(|| session.st().name(module).to_string())
}

/// Whether the objects of `class` (or the class itself) cannot have the attribute `name`.
fn surely_lacks(session: &mut SessionInfo, class: ClassKey, name: &str, is_class_object: bool) -> bool {
    // what a class has of its metaclass (`type`, `ABCMeta`)
    if is_class_object && matches!(name, "mro" | "register") {
        return false;
    }
    let Some(order) = resolution_order(session, class, 0) else {
        return false;
    };
    // (`self.__dict__` is a dict, though that of a class is a `MappingProxyType`; `os.stat` tells
    // more on some systems)
    // an object declared `TestCase` is always of a subclass, and what is private to the stubs is not told entirely
    let own_name = session.st()[class].name.as_str();
    if matches!(own_name, "TestCase" | "MappingProxyType" | "stat_result") || (own_name.starts_with('_') && is_stub(session, class)) {
        return false;
    }
    for &class in &order {
        let symbol = &session.st()[class];
        // the class has the members of its metaclass (`ctypes.c_int.from_address`)
        let metaclass = symbol.metaclass.as_ref().and_then(|metaclass| metaclass.upgrade(session.st()));
        if is_class_object && metaclass.is_some_and(|metaclass| !matches!(session.st().name(metaclass).as_str(), "ABCMeta" | "EnumMeta" | "EnumType")) {
            return false;
        }
        // a model has its own check
        if symbol._model.is_some() || symbol.is_typed_dict || symbol.metaclass.is_some() && !is_stub(session, class) {
            return false;
        }
        // (`@runtime_checkable`, `@final` of the stubs change nothing)
        if (symbol.uncertain_decorators && !is_stub(session, class)) || symbol.decorated_value.is_some() {
            return false;
        }
        for name in [name, "__getattr__", "__getattribute__"] {
            let is_of_object = session.st()[class].name == "object";
            if !(is_of_object && name.starts_with("__"))
                && !session.st().get_symbol(class.into(), (&[] as &[&str], &[name]), u32::MAX).is_empty()
            {
                return false;
            }
        }
        if !is_stub(session, class) {
            let Some(file) = session.st().get_file(class.into()) else {
                return false;
            };
            // a library that is not annotated, or code that adds attributes in its own way
            if session.st().is_external(file.into()) {
                return false;
            }
            let class_name = session.st()[class].name.to_string();
            let body = session.st()[class].range;
            let has_dynamic = text_of(session, file, |text| {
                // an object declared of a base (`cr: BaseCursor`) is of one of its subclasses
                let is_base = text.lines().filter(|line| line.trim_start().starts_with("class ")).any(|line| {
                    line.split_once('(').is_some_and(|(_, bases)| bases.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| word == class_name))
                });
                if is_base {
                    return true;
                }
                // (`self.name = value` in a method that is not evaluated yet)
                let is_of_self = text.match_indices(&format!("self.{name}")).any(|(at, found)| {
                    let rest = &text[at + found.len()..];
                    let next = rest.trim_start_matches(' ');
                    // bound: `self.name = x`, `self.name: int`, `self.name, self.other = x`, `for self.name in x`
                    !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
                        && (next.starts_with([':', ',', ')', '=']) && !next.starts_with("==") || next.starts_with("in "))
                });
                if is_of_self {
                    return true;
                }
                let of_class = text.get(body.start().to_usize()..body.end().to_usize()).unwrap_or(text);
                [format!("'{name}'"), format!("\"{name}\""), format!("setattr({class_name}")].iter().any(|part| text.contains(part))
                    || ["setattr(self", "self.__dict__", "vars(self)", "__setattr__"].iter().any(|part| of_class.contains(part))
            });
            if has_dynamic.unwrap_or(true) {
                return false;
            }
        }
    }
    // what the stubs do not tell of their classes: the private attributes, those of the subclasses
    if is_stub(session, class) && !name.starts_with("__") {
        if name.starts_with('_') {
            return false;
        }
        let of_library = session.st().get_file(class.into()).map(|file| session.st().file_path(file).to_string());
        if !of_library.is_some_and(|path| path.replace('\\', "/").contains("/typeshed/stdlib/")) {
            return false;
        }
    }
    let class: SymbolKey = class.into();
    SymbolTable::get_member_symbol(session, class, name, None, false, false, false, true, false).0.is_empty()
}

fn is_stub(session: &SessionInfo, class: ClassKey) -> bool {
    session.st().get_file(class.into()).is_some_and(|file| session.st().file_path(file).ends_with(".pyi"))
}

/// What `read` tells of the text of `file`, if it is open or loaded.
pub(super) fn text_of<T>(session: &SessionInfo, file: crate::core::symbols::symbol_keys::SourceFileKey, read: impl Fn(&str) -> T) -> Option<T> {
    let path = session.st().file_path(file).to_string();
    let info = session.file_mgr().get_file_info(&path)?;
    let document = session.file_mgr()[info].text_document()?;
    Some(read(document.contents()))
}

/// Whether the code of `file` has the name as a string: `hasattr(value, "name")`
fn names_as_string(session: &SessionInfo, file: crate::core::symbols::symbol_keys::SourceFileKey, name: &str) -> bool {
    text_of(session, file, |text| {
        ["hasattr(", "getattr("].iter().any(|function| {
            text.split(function).skip(1).any(|call| {
                let call = call.split(')').next().unwrap_or_default();
                call.contains(&format!("'{name}'")) || call.contains(&format!("\"{name}\""))
            })
        })
    })
    .unwrap_or(false)
}

/// Whether `left op right` raises for these types.
fn is_refused(left: Builtin, op: Operator, right: Builtin) -> bool {
    use Builtin::*;
    let number = |type_: Builtin| matches!(type_, Number | Float);
    let sequence = |type_: Builtin| matches!(type_, Str | Bytes | List | Tuple);
    let moment = |type_: Builtin| matches!(type_, Date | Datetime);
    let taken = match op {
        Operator::Add => {
            (number(left) && number(right))
                || (sequence(left) && left == right)
                || (moment(left) && right == Timedelta)
                || (left == Timedelta && (moment(right) || right == Timedelta))
        }
        Operator::Sub => {
            (number(left) && number(right))
                || (left == Set && right == Set)
                || (moment(left) && (right == left || right == Timedelta))
                || (left == Timedelta && right == Timedelta)
        }
        Operator::Mult => {
            (number(left) && number(right))
                || (sequence(left) && right == Number)
                || (left == Number && sequence(right))
                || (left == Timedelta && number(right))
                || (number(left) && right == Timedelta)
        }
        Operator::Div | Operator::FloorDiv => {
            (number(left) && number(right)) || (left == Timedelta && (number(right) || right == Timedelta))
        }
        Operator::Mod => {
            matches!(left, Str | Bytes) || (number(left) && number(right)) || (left == Timedelta && right == Timedelta)
        }
        Operator::Pow => number(left) && number(right),
        Operator::BitOr => (left == right && matches!(left, Number | Set | Dict)) || (left == Number && right == Number),
        Operator::BitAnd | Operator::BitXor => left == right && matches!(left, Number | Set),
        Operator::LShift | Operator::RShift => left == Number && right == Number,
        Operator::MatMult => return false,
    };
    !taken
}

/// The diagnostic of `left op right` when the operator takes none of the values.
pub(crate) fn check_operation(
    session: &mut SessionInfo,
    operation: &ExprBinOp,
    left: &[Evaluation],
    right: &[Evaluation],
    scope: SymbolKey,
    context: &Context,
) -> Option<Diag> {
    let left = classes_of(session, left, scope, context)?;
    let right = classes_of(session, right, scope, context)?;
    let (lefts, rights) = (builtins(session, &left)?, builtins(session, &right)?);
    if !lefts.iter().all(|&left| rights.iter().all(|&right| is_refused(left, operation.op, right))) {
        return None;
    }
    if !are_trusted(session, &[&operation.left, &operation.right], scope) {
        return None;
    }
    let shown = [operation.op.as_str(), &describe(session, &left), &describe(session, &right)];
    create_diag(session, DiagnosticCode::OLS01014, &shown, operation.range())
}

/// The diagnostic of `-value` for a value that is no number.
pub(crate) fn check_unary(
    session: &mut SessionInfo,
    operation: &ExprUnaryOp,
    operand: &[Evaluation],
    scope: SymbolKey,
    context: &Context,
) -> Option<Diag> {
    let classes = classes_of(session, operand, scope, context)?;
    let op = operation.op;
    let is_taken = |type_: &Builtin| match op {
        UnaryOp::Not => true,
        UnaryOp::Invert => matches!(type_, Builtin::Number),
        UnaryOp::UAdd | UnaryOp::USub => matches!(type_, Builtin::Number | Builtin::Float | Builtin::Timedelta),
    };
    if builtins(session, &classes)?.iter().any(is_taken) || !are_trusted(session, &[&operation.operand], scope) {
        return None;
    }
    create_diag(session, DiagnosticCode::OLS01015, &[&describe(session, &classes), &format!("the operator '{}'", op.as_str())], operation.range())
}

/// The diagnostics of `a < b` and `a in b` for values that are not compared so. `date < datetime` has its own check.
pub(crate) fn check_compared_types(
    session: &mut SessionInfo,
    compare: &ExprCompare,
    scope: SymbolKey,
    context: &Context,
) -> Vec<Diag> {
    let mut diagnostics = vec![];
    for (index, &op) in compare.ops.iter().enumerate() {
        let is_order = matches!(op, CmpOp::Lt | CmpOp::LtE | CmpOp::Gt | CmpOp::GtE);
        if !is_order && !matches!(op, CmpOp::In | CmpOp::NotIn) {
            continue;
        }
        let operands = &compare.operands;
        let (left, right) = (&operands[index], &operands[index + 1]);
        let Some(rights) = classes_of_expr(session, right, scope, context) else { continue };
        let Some(right_types) = builtins(session, &rights) else { continue };
        if !is_order {
            let has_items = |type_: &Builtin| {
                matches!(type_, Builtin::Str | Builtin::Bytes | Builtin::List | Builtin::Tuple | Builtin::Dict | Builtin::Set)
            };
            if !right_types.iter().any(has_items) && are_trusted(session, &[right], scope) {
                let shown = describe(session, &rights);
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS01015, &[&shown, "the operator 'in'"], right.range()));
            }
            continue;
        }
        let Some(lefts) = classes_of_expr(session, left, scope, context) else { continue };
        let Some(left_types) = builtins(session, &lefts) else { continue };
        let is_refused = |left: Builtin, right: Builtin| {
            let number = |type_: Builtin| matches!(type_, Builtin::Number | Builtin::Float);
            let moment = |type_: Builtin| matches!(type_, Builtin::Date | Builtin::Datetime);
            (left != right && !(number(left) && number(right)) && !(moment(left) && moment(right))) || left == Builtin::Dict
        };
        if left_types.iter().all(|&left| right_types.iter().all(|&right| is_refused(left, right)))
            && are_trusted(session, &[left, right], scope)
        {
            let shown = [op.as_str(), &describe(session, &lefts), &describe(session, &rights)];
            let range = TextRange::new(left.start(), right.end());
            diagnostics.extend(create_diag(session, DiagnosticCode::OLS01014, &shown, range));
        }
    }
    diagnostics
}

/// The integer an index is written as.
fn literal_index(index: &Expr) -> Option<i64> {
    match index {
        Expr::NumberLiteral(number) => match &number.value {
            Number::Int(value) => value.as_i64(),
            _ => None,
        },
        Expr::UnaryOp(operation) if operation.op == UnaryOp::USub => literal_index(&operation.operand).map(|value| -value),
        _ => None,
    }
}

/// Whether `value` is a variable whose annotation, where it is bound, is the class `declared` alone (`row: Row = {...}`).
fn is_annotated_only(session: &mut SessionInfo, value: &Expr, declared: ClassKey, scope: SymbolKey) -> bool {
    let (Expr::Name(name), Some(file)) = (value, session.st().get_file(scope)) else {
        return false;
    };
    let symbols = SymbolTable::infer_name(session.sync_odoo, scope, &name.id, Some(name.start().to_u32())).symbols;
    let [SymbolKey::Variable(variable)] = symbols[..] else {
        return false;
    };
    let start = session.st()[variable].range.start().to_usize();
    let class = session.st()[declared].name.to_string();
    text_of(session, file, |text| {
        let annotation = text
            .get(start..)
            .and_then(|rest| rest.strip_prefix(name.id.as_str()))
            .and_then(|rest| rest.trim_start().strip_prefix(':'))
            .and_then(|rest| rest.split('=').next());
        annotation.is_some_and(|annotation| annotation.trim().trim_matches(['"', '\'']).rsplit('.').next() == Some(class.as_str()))
    })
    .unwrap_or(false)
}

/// The diagnostic of `value[index]` when the value has no items, or none at such an index.
pub(crate) fn check_item(
    session: &mut SessionInfo,
    subscript: &ExprSubscript,
    values: &[Evaluation],
    scope: SymbolKey,
    context: &Context,
) -> Option<Diag> {
    if values.is_empty() {
        return None;
    }
    // a dict takes any key, and records are no built-in type: nothing is said of most of the items, which is told soon
    for value in values {
        let ptr = value.symbol.get_symbol_ptr();
        let told = match ptr.upgrade_weak(session.st()) {
            Some(SymbolKey::Class(class)) => Some(class),
            Some(SymbolKey::Variable(variable)) => match &session.st()[variable].evaluations[..] {
                [] => return None,
                [only] => match only.symbol.get_symbol_ptr().upgrade_weak(session.st()) {
                    Some(SymbolKey::Class(class)) => Some(class),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        if told.is_some_and(|class| session.st()[class]._model.is_some() || matches!(session.st()[class].name.as_str(), "dict" | "defaultdict" | "Environment")) {
            return None;
        }
    }
    // a model may have ids of its own (`account.root`), and an environment gives the models
    if matches!(&*subscript.value, Expr::Attribute(attribute) if matches!(attribute.attr.as_str(), "id" | "env"))
        || !are_trusted(session, &[&subscript.value], scope)
    {
        return None;
    }
    let types = Evaluation::all_known_types(session, values, scope, context)?;
    let mut classes = instances(session, &types)?;
    // `row: Row = {...}`: what is declared, not the dict that is given
    let is_typed_dict = |session: &SessionInfo, class: ClassKey| generics::is_typed_dict(session, class.into());
    if let Some(&declared) = classes.iter().find(|&&class| is_typed_dict(session, class))
        && classes.iter().any(|&class| !is_typed_dict(session, class))
    {
        // `row: Row | dict` may be either
        if !is_annotated_only(session, &subscript.value, declared, scope) {
            return None;
        }
        classes.retain(|&class| is_typed_dict(session, class));
    }
    if let ([class], Expr::StringLiteral(key)) = (&classes[..], &*subscript.slice)
        && resolution_order(session, *class, 0)?.iter().any(|&class| session.st()[class].is_typed_dict)
    {
        let name = key.value.to_str();
        let (keys, _) = SymbolTable::get_member_symbol(session, (*class).into(), name, None, false, false, false, true, false);
        if keys.iter().any(|key| matches!(key, SymbolKey::Variable(_))) {
            return None;
        }
        let shown = describe(session, &classes);
        return create_diag(session, DiagnosticCode::OLS01016, &[&format!("key '{name}'"), &shown], key.range());
    }
    let kinds = builtins(session, &classes)?;
    if !kinds.iter().any(|kind| matches!(kind, Builtin::Str | Builtin::Bytes | Builtin::List | Builtin::Tuple | Builtin::Dict)) {
        let shown = describe(session, &classes);
        return create_diag(session, DiagnosticCode::OLS01015, &[&shown, "an index"], subscript.range());
    }
    // only the statement of a load: `items["x"] = 1` is checked too, as the types are the same
    let index = &*subscript.slice;
    if index.is_string_literal_expr() && kinds.iter().all(|kind| *kind != Builtin::Dict && *kind != Builtin::Set) {
        let shown = describe(session, &classes);
        return create_diag(session, DiagnosticCode::OLS01016, &["item at a string index", &shown], subscript.range());
    }
    if let (Some(index_value), [ptr]) = (literal_index(index), &types[..])
        && kinds[..] == [Builtin::Tuple]
        && let Some(items) = generics::type_args(ptr)
        && items.len() > 1
        && !items.iter().any(|item| item.iter().any(generics::is_unpacked) || generics::is_ellipsis(session, item))
    {
        let length = items.len() as i64;
        if index_value >= length || index_value < -length {
            let shown = format!("'tuple' of {length} items");
            return create_diag(session, DiagnosticCode::OLS01016, &[&format!("item {index_value}"), &shown], subscript.range());
        }
    }
    None
}

/// The diagnostic of `number()` and `for x in number`: `used_as` is what the value is not.
pub(crate) fn check_use(
    session: &mut SessionInfo,
    values: &[Evaluation],
    expr: &Expr,
    method: &str,
    used_as: &str,
    range: TextRange,
    scope: SymbolKey,
    context: &Context,
) -> Option<Diag> {
    let classes = classes_of(session, values, scope, context)?;
    for &class in &classes {
        let other = (method == "__iter__").then_some("__getitem__");
        // a class of the code may get the method in another way
        if !is_stub(session, class) {
            return None;
        }
        for name in [Some(method), other].into_iter().flatten() {
            if !surely_lacks(session, class, name, false) {
                return None;
            }
        }
    }
    if !are_trusted(session, &[expr], scope) {
        return None;
    }
    create_diag(session, DiagnosticCode::OLS01015, &[&describe(session, &classes), used_as], range)
}

/// The diagnostic of `for x in values` when the values are not iterable.
pub(crate) fn check_iterated(session: &mut SessionInfo, values: &Expr, scope: SymbolKey) -> Option<Diag> {
    let evals = values_of_expr(session, values, scope);
    check_use(session, &evals, values, "__iter__", "iteration", values.range(), scope, &Context::default())
}

/// Whether an object of `given` surely is none of the declared types.
fn fits_none(session: &mut SessionInfo, given: ClassKey, declared: &[EvaluationSymbolPtr]) -> bool {
    // `return NotImplemented` of `__eq__` and the like
    !matches!(session.st()[given].name.as_str(), "NotImplementedType" | "_NotImplementedType")
        && !declared.is_empty()
        && declared.iter().all(|ptr| !may_fit(session, given, ptr, 0))
}

fn may_fit(session: &mut SessionInfo, given: ClassKey, declared: &EvaluationSymbolPtr, depth: u32) -> bool {
    if matches!(declared, EvaluationSymbolPtr::NONE) {
        return false;
    }
    if depth > 4 || !declared.has_weak() || generics::is_any(session, declared) || generics::is_object(session, declared) {
        return true;
    }
    // `Callable[...]`: no object of a built-in type is one (the name of a method, as a string, often stands for it)
    if generics::signature(declared).is_some() {
        return builtin(session, given).is_none_or(|kind| kind == Builtin::Str);
    }
    if generics::type_var_of(session, declared).is_some() || generics::is_typing_internal(session, declared) {
        return true;
    }
    let symbol = declared.upgrade_weak(session.st());
    let Some(SymbolKey::Class(class)) = symbol else {
        return true;
    };
    // `type[X]`, a class object
    if declared.get_weak().instance != Some(true) {
        return true;
    }
    let (Some(order), Some(declared_order)) = (resolution_order(session, given, 0), resolution_order(session, class, 0)) else {
        return true;
    };
    // `product_qty: fields.Float` stands for the value of the field
    if declared_order.iter().any(|&class| session.st()[class].name == "Field") {
        return true;
    }
    // one container in place of another works most of the time (a tuple for a list, a set, records)
    let is_container = |session: &mut SessionInfo, class: ClassKey| {
        ["__iter__", "__contains__"].iter().all(|name| !surely_lacks(session, class, name, false))
            && !matches!(builtin(session, class), Some(Builtin::Str | Builtin::Bytes))
    };
    if matches!(session.st()[class].name.as_str(), "bool" | "function" | "_Alias" | "TypeVar" | "bytes" | "InitVar")
        || (is_container(session, given) && is_container(session, class))
    {
        return true;
    }
    if order.contains(&class) || (session.st()[class]._model.is_some() && session.st()[given]._model.is_some()) {
        return true;
    }
    // a file object of the code has the methods that are used, and seldom inherits `IO`
    if matches!(session.st()[class].name.as_str(), "IO" | "TextIO" | "BinaryIO") && !is_stub(session, given) {
        return true;
    }
    if (session.st()[class].uncertain_decorators && !is_stub(session, class)) || session.st()[class].is_typed_dict || session.st()[class].metaclass.is_some() && !is_stub(session, class) {
        return true;
    }
    let promoted = match session.st()[class].name.as_str() {
        "float" | "complex" | "Number" | "Real" | "Decimal" | "Integral" | "Rational" => {
            order.iter().any(|&class| matches!(builtin(session, class), Some(Builtin::Number | Builtin::Float)))
        }
        "int" => builtin(session, given) == Some(Builtin::Float),
        "BaseModel" | "Model" => session.st()[given]._model.is_some(),
        _ => false,
    };
    if promoted {
        return true;
    }
    if !session.st()[class].is_protocol {
        // the abstract classes that register others (`numbers`, `collections.abc`)
        return false;
    }
    // a protocol: what has all its members
    for class in declared_order {
        if !session.st()[class].is_protocol {
            continue;
        }
        let names: Vec<String> = session.st().all_symbols(class.into()).into_iter().map(|symbol| session.st().name(symbol).to_string()).collect();
        for name in names {
            if matches!(name.as_str(), "__slots__" | "__module__" | "__doc__" | "__match_args__" | "__class_getitem__" | "__hash__") {
                continue;
            }
            if surely_lacks(session, given, &name, false) {
                return false;
            }
        }
    }
    true
}

/// The diagnostic of `value`, given to what is declared as `declared` (`what`: the parameter `x`, the returned value).
fn check_declared(
    session: &mut SessionInfo,
    declared: &[EvaluationSymbolPtr],
    value: &Expr,
    what: &str,
    scope: SymbolKey,
    context: &Context,
) -> Option<Diag> {
    if declared.is_empty() {
        return None;
    }
    let mut types = vec![];
    for ptr in declared {
        types.extend(match ptr {
            EvaluationSymbolPtr::NONE => vec![EvaluationSymbolPtr::NONE],
            _ => follow_declared(session, ptr),
        });
    }
    // only `None`: a function that returns nothing
    if types.iter().all(|ptr| matches!(ptr, EvaluationSymbolPtr::NONE)) {
        return None;
    }
    if let Some(item) = refused_item(session, &types, value, scope, context) {
        if !are_trusted(session, &[value, item], scope) {
            return None;
        }
        let given = classes_of_expr(session, item, scope, context)?;
        let shown = [&format!("An item of {}", what.to_lowercase()), &item_types(session, &types), &describe(session, &given)].map(String::clone);
        return create_diag(session, DiagnosticCode::OLS01017, &[&shown[0], &shown[1], &shown[2]], item.range());
    }
    let classes = classes_of_expr(session, value, scope, context)?;
    for &class in &classes {
        if !fits_none(session, class, &types) {
            return None;
        }
    }
    if !are_trusted(session, &[value], scope) {
        return None;
    }
    let expected: Vec<ClassKey> = types
        .iter()
        .filter_map(|ptr| match ptr.upgrade_weak(session.st()) {
            Some(SymbolKey::Class(class)) => Some(class),
            _ => None,
        })
        .collect();
    let shown = [what, &describe(session, &expected), &describe(session, &classes)];
    create_diag(session, DiagnosticCode::OLS01017, &shown, value.range())
}

/// The types a declared type stands for. An alias written as a string (`Json = "int | list[Json]"`) is not read: any type.
fn follow_declared(session: &mut SessionInfo, ptr: &EvaluationSymbolPtr) -> Vec<EvaluationSymbolPtr> {
    if let Some(SymbolKey::Variable(variable)) = ptr.upgrade_weak(session.st())
        && session.st()[variable].evaluations.iter().any(|eval| {
            matches!(&eval.value, Some(EvaluationValue::CONSTANT(value)) if value.is_string_literal_expr())
        })
    {
        return vec![EvaluationSymbolPtr::ANY];
    }
    SymbolTable::follow_ref(ptr, session, None, false, false, None, None)
}

/// The types of the items of the containers `types`, each with one type of items (`list[int]`, `Iterable[str]`).
fn item_ptrs(types: &[EvaluationSymbolPtr]) -> Option<Vec<EvaluationSymbolPtr>> {
    let mut items = vec![];
    for ptr in types.iter().filter(|ptr| !matches!(ptr, EvaluationSymbolPtr::NONE)) {
        let args = generics::type_args(ptr)?;
        let [item] = &args[..] else { return None };
        if item.is_empty() {
            return None;
        }
        items.extend(item.iter().cloned());
    }
    (!items.is_empty()).then_some(items)
}

fn item_types(session: &mut SessionInfo, types: &[EvaluationSymbolPtr]) -> String {
    let mut classes = vec![];
    for item in item_ptrs(types).unwrap_or_default() {
        for ptr in follow_declared(session, &item) {
            if let Some(SymbolKey::Class(class)) = ptr.upgrade_weak(session.st()) {
                classes.push(class);
            }
        }
    }
    describe(session, &classes)
}

/// The first item of the literal `value` (`[1, 2]`) that none of the declared containers `types` holds.
fn refused_item<'a>(
    session: &mut SessionInfo,
    types: &[EvaluationSymbolPtr],
    value: &'a Expr,
    scope: SymbolKey,
    context: &Context,
) -> Option<&'a Expr> {
    let items = match value {
        Expr::List(list) => &list.elts,
        Expr::Set(set) => &set.elts,
        _ => return None,
    };
    let mut declared = vec![];
    for item in item_ptrs(types)? {
        declared.extend(follow_declared(session, &item));
    }
    // literals only: the others may be more than is known
    items.iter().find(|item| {
        matches!(item, Expr::StringLiteral(_) | Expr::NumberLiteral(_) | Expr::Dict(_) | Expr::List(_))
            && classes_of_expr(session, item, scope, context)
                .is_some_and(|classes| classes.iter().all(|&class| fits_none(session, class, &declared)))
    })
}

/// Whether the text tells that `value` is of the type `annotation`, or that nothing is said of it: no type is looked up then.
fn is_plainly_right(annotation: &Expr, value: &Expr) -> bool {
    let names: &[&str] = match value {
        Expr::NoneLiteral(_) | Expr::BooleanLiteral(_) => return true,
        Expr::StringLiteral(_) | Expr::FString(_) => &["str"],
        Expr::NumberLiteral(_) => &["int", "float"],
        Expr::Dict(_) => &["dict"],
        Expr::List(_) => &["list"],
        _ => &[],
    };
    let is_right = |name: &str| matches!(name, "Any" | "object") || (names.contains(&name) && !(name == "int" && is_float(value)));
    match annotation {
        Expr::Name(name) => is_right(name.id.as_str()),
        Expr::Attribute(attribute) => attribute.attr.as_str() == "Any",
        Expr::BinOp(union) => is_plainly_right(&union.left, value) || is_plainly_right(&union.right, value),
        _ => false,
    }
}

fn is_float(value: &Expr) -> bool {
    matches!(value, Expr::NumberLiteral(number) if !number.value.is_int())
}

/// The declared types that the annotation of the parameter tells.
fn declared_types(session: &mut SessionInfo, function: FunctionKey, annotation: &Expr) -> Vec<EvaluationSymbolPtr> {
    let position = session.st()[function].body_range.start();
    let (evals, _) = Evaluation::eval_annotation_of_function(
        session, annotation, function, function, &position, &mut vec![vec![], vec![], vec![]]);
    evals.iter().map(|eval| eval.symbol.get_symbol_ptr().clone()).collect()
}

/// The diagnostics of the positional arguments of a call that no overload of the function takes (`range("5")`), or that
/// the fields of a dataclass do not.
pub(crate) fn check_callee(
    session: &mut SessionInfo,
    call: &ExprCall,
    callee: &[Evaluation],
    scope: SymbolKey,
    context: &Context,
) -> Vec<Diag> {
    let arguments = &call.arguments.args;
    if arguments.is_empty() || arguments.iter().any(Expr::is_starred_expr) {
        return vec![];
    }
    let mut types = vec![];
    for eval in callee {
        let ptr = eval.symbol.get_symbol(session, Some(context), &mut vec![], Some(scope));
        types.extend(SymbolTable::follow_ref(&ptr, session, Some(context), false, false, None, None));
    }
    let mut symbols: Vec<SymbolKey> = types.iter().filter_map(|ptr| ptr.upgrade_weak(session.st())).collect();
    symbols.dedup();
    let (overloads, skipped) = match symbols.last() {
        Some(&SymbolKey::Class(class)) if symbols.len() == 1 && types.iter().all(|ptr| ptr.has_weak() && ptr.get_weak().instance == Some(false)) => {
            if let Some(ClassParameters::Fields(fields)) = parameters(session, class) {
                return check_fields_of(session, class, &fields, call, scope, context);
            }
            if !matches!(session.st()[class].name.as_str(), "int" | "float" | "range") || !is_stub(session, class) {
                return vec![];
            }
            let constructor = ["__new__", "__init__"].iter().find_map(|name| {
                session.st().get_symbol(class.into(), (&[] as &[&str], &[name]), u32::MAX).last().copied()
            });
            let Some(SymbolKey::Function(constructor)) = constructor else { return vec![] };
            (generics::overload_chain(session, constructor), 1)
        }
        Some(&SymbolKey::Function(function)) => {
            let chain = generics::overload_chain(session, function);
            let is_one = symbols.iter().all(|symbol| matches!(symbol, SymbolKey::Function(other) if chain.contains(other)));
            if !is_one || chain.len() < 2 {
                return vec![];
            }
            // a method of an object has `self`
            let is_method = generics::owner_class(session, function.into()).is_some();
            if is_method {
                let Expr::Attribute(attribute) = &*call.func else { return vec![] };
                if session.st()[function].is_static
                    || !matches!(classes_of_expr(session, &attribute.value, scope, context).as_deref(), Some([class]) if builtin(session, *class) == Some(Builtin::Str))
                {
                    return vec![];
                }
            }
            (chain, usize::from(is_method))
        }
        _ => return vec![],
    };
    if !overloads.iter().all(|&function| session.st().get_file(function.into()).is_some_and(|file| session.st().file_path(file).ends_with(".pyi"))) {
        return vec![];
    }
    // those that take this number of arguments
    let is_by_position = call.arguments.keywords.is_empty();
    let overloads: Vec<FunctionKey> = overloads
        .into_iter()
        .filter(|&overload| {
            let required = session.st()[overload]
                .args
                .iter()
                .skip(skipped)
                .filter(|argument| argument.default_value.is_none() && argument.default_range.is_none())
                .filter(|argument| matches!(argument.arg_type, ArgumentType::ARG | ArgumentType::POS_ONLY | ArgumentType::KWORD_ONLY))
                .count();
            let taken = session.st()[overload].args.iter().skip(skipped);
            let takes_more = taken.clone().any(|argument| matches!(argument.arg_type, ArgumentType::VARARG));
            let most = taken.filter(|argument| matches!(argument.arg_type, ArgumentType::ARG | ArgumentType::POS_ONLY)).count();
            !is_by_position || (required <= arguments.len() && (takes_more || arguments.len() <= most))
        })
        .collect();
    // their number is wrong, which has its own report
    if overloads.is_empty() {
        return vec![];
    }
    let mut diagnostics = vec![];
    for (index, value) in arguments.iter().enumerate() {
        // `", ".join([1, 2])`
        if value.is_list_expr() {
            let mut refused = None;
            for &overload in &overloads {
                let Some(annotation) = session.st()[overload].args.get(index + skipped).and_then(|parameter| parameter.annotation.clone()) else {
                    refused = None;
                    break;
                };
                let declared = declared_types(session, overload, &annotation);
                let mut followed = vec![];
                for ptr in &declared {
                    followed.extend(follow_declared(session, ptr));
                }
                let item = refused_item(session, &followed, value, scope, context);
                if item.is_none() {
                    refused = None;
                    break;
                }
                refused = item.map(|item| (item, followed));
            }
            if let Some((item, followed)) = refused {
                if !are_trusted(session, &[value, item], scope) {
                    continue;
                }
                let given = classes_of_expr(session, item, scope, context).unwrap_or_default();
                let what = format!("An item of the argument {}", index + 1);
                let shown = [what, item_types(session, &followed), describe(session, &given)];
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS01017, &[&shown[0], &shown[1], &shown[2]], item.range()));
                continue;
            }
        }
        let Some(classes) = classes_of_expr(session, value, scope, context) else { continue };
        let is_float = is_float(value);
        let mut shown = vec![];
        let mut is_refused = true;
        for &overload in &overloads {
            let parameter = session.st()[overload].args.get(index + skipped);
            // no such parameter: this overload takes fewer arguments
            let Some(parameter) = parameter else { continue };
            let (Some(annotation), true) = (parameter.annotation.clone(), matches!(parameter.arg_type, ArgumentType::ARG | ArgumentType::POS_ONLY)) else {
                is_refused = false;
                break;
            };
            let declared = declared_types(session, overload, &annotation);
            let mut followed = vec![];
            for ptr in &declared {
                followed.extend(follow_declared(session, ptr));
            }
            // `open(5.5)`: a float elsewhere may well be given for an `int`, but not to these functions
            let refuses_float = is_float
                && followed.iter().all(|ptr| match ptr.upgrade_weak(session.st()) {
                    Some(SymbolKey::Class(class)) => {
                        is_stub(session, class) && matches!(session.st()[class].name.as_str(), "int" | "str" | "bytes" | "PathLike")
                    }
                    _ => false,
                });
            if followed.is_empty() || !(refuses_float || classes.iter().all(|&class| fits_none(session, class, &followed))) {
                is_refused = false;
                break;
            }
            shown = followed;
        }
        if !is_refused || shown.is_empty() || !are_trusted(session, &[value], scope) {
            continue;
        }
        let expected: Vec<ClassKey> = shown
            .iter()
            .filter_map(|ptr| match ptr.upgrade_weak(session.st()) {
                Some(SymbolKey::Class(class)) => Some(class),
                _ => None,
            })
            .collect();
        let what = format!("The argument {}", index + 1);
        let shown: [&str; 3] = [&what, &describe(session, &expected), &describe(session, &classes)];
        diagnostics.extend(create_diag(session, DiagnosticCode::OLS01017, &shown, value.range()));
    }
    diagnostics
}

/// The types that `name: annotation` of `class` or of a class it inherits says.
fn declared_attribute(session: &mut SessionInfo, class: ClassKey, name: &str) -> Option<Vec<EvaluationSymbolPtr>> {
    for class in resolution_order(session, class, 0)? {
        let members = session.st().get_symbol(class.into(), (&[] as &[&str], &[name]), u32::MAX);
        let [SymbolKey::Variable(variable)] = members[..] else {
            if members.is_empty() {
                continue;
            }
            return None;
        };
        if session.st().is_external(class.into()) {
            return None;
        }
        let at = session.st()[variable].range.start();
        let file = session.st().get_file(class.into())?;
        let annotation = annotation_at(ast_of(session, file)?.get_stmts(), at)?;
        let (evals, _) = Evaluation::eval_annotation(session, &annotation, SymbolKey::Class(class), &at, &mut vec![vec![], vec![], vec![]]);
        return Some(evals.iter().map(|eval| eval.symbol.get_symbol_ptr().clone()).collect());
    }
    None
}

/// The annotation of the name at `at`, declared in the body of a class.
fn annotation_at(body: &[Stmt], at: TextSize) -> Option<Expr> {
    body.iter().find(|stmt| stmt.range().contains(at)).and_then(|stmt| match stmt {
        Stmt::AnnAssign(assign) if assign.target.start() == at => Some((*assign.annotation).clone()),
        Stmt::ClassDef(class) => annotation_at(&class.body, at),
        Stmt::FunctionDef(function) => annotation_at(&function.body, at),
        _ => None,
    })
}

fn check_fields_of(
    session: &mut SessionInfo,
    class: ClassKey,
    fields: &[ConstructorField],
    call: &ExprCall,
    scope: SymbolKey,
    context: &Context,
) -> Vec<Diag> {
    let positional = fields.iter().filter(|field| !field.kw_only).map(|field| field.name.as_str());
    let mut given: Vec<(&str, &Expr)> = positional.zip(&call.arguments.args).collect();
    given.extend(call.arguments.keywords.iter().filter_map(|keyword| Some((keyword.arg.as_ref()?.as_str(), &keyword.value))));
    let mut diagnostics = vec![];
    for (name, value) in given {
        if let Some(declared) = declared_attribute(session, class, name) {
            diagnostics.extend(check_declared(session, &declared, value, &format!("The argument '{name}'"), scope, context));
        }
    }
    diagnostics
}

/// The diagnostic of a parameter of `method` declared of a type that does not take what the overridden method `base` does.
pub(crate) fn check_overridden_parameter(session: &mut SessionInfo, method: FunctionKey, base: FunctionKey, index: usize) -> Option<Diag> {
    if session.st()[base].is_static != session.st()[method].is_static {
        return None;
    }
    // the same parameter: by position, and by its name for the calls that give it by name
    let names = [base, method].map(|function| {
        let argument = session.st()[function].args.get(index)?;
        let is_by_position = matches!(argument.arg_type, ArgumentType::ARG | ArgumentType::POS_ONLY);
        let symbol = argument.symbol.upgrade(session.st())?;
        is_by_position.then(|| session.st().name(symbol).to_string())
    });
    if names[0].is_none() || names[0] != names[1] {
        return None;
    }
    let annotations = [base, method].map(|function| session.st()[function].args.get(index).and_then(|argument| argument.annotation.clone()));
    let [Some(of_base), Some(own)] = annotations else { return None };
    let mut followed = [vec![], vec![]];
    for ((function, annotation), followed) in [(base, &of_base), (method, &own)].into_iter().zip(&mut followed) {
        for ptr in declared_types(session, function, annotation) {
            followed.extend(follow_declared(session, &ptr));
        }
    }
    let [taken, own_types] = followed;
    let classes = instances(session, &taken)?;
    // plain types only: the others are told apart in ways that are not followed here
    let is_plain = classes.iter().all(|&class| builtin(session, class).is_some());
    if !is_plain || !classes.iter().all(|&class| fits_none(session, class, &own_types)) {
        return None;
    }
    let file = session.st().get_file(method.into())?;
    if is_ignored(session, file, own.end()) {
        return None;
    }
    let own_classes = instances(session, &own_types)?;
    let name = session.st().name(session.st()[method].args[index].symbol.upgrade(session.st())?).to_string();
    let shown = [format!("The parameter '{name}' of the overridden method"), describe(session, &classes), describe(session, &own_classes)];
    create_diag(session, DiagnosticCode::OLS01017, &[&shown[0], &shown[1], &shown[2]], own.range())
}

/// The diagnostic of `target = value`: an attribute declared of another type or that is a property without a setter, or a
/// wrong number of names for a tuple.
pub(crate) fn check_assigned(session: &mut SessionInfo, target: &Expr, value: &Expr, scope: SymbolKey) -> Option<Diag> {
    let context = Context::default();
    match target {
        Expr::Attribute(attribute) => {
            if matches!(&*attribute.value, Expr::Name(name) if matches!(name.id.as_str(), "self" | "cls")) {
                return None;
            }
            let classes = classes_of_expr(session, &attribute.value, scope, &context)?;
            let [class] = classes[..] else { return None };
            // the fields of records have their own check
            if session.st()[class]._model.is_some() || is_stub(session, class) || session.st().is_external(class.into()) {
                return None;
            }
            let name = attribute.attr.as_str();
            let member = session.st().get_symbol(class.into(), (&[] as &[&str], &[name]), u32::MAX);
            if let [SymbolKey::Function(function)] = member[..] {
                let file = session.st().get_file(class.into())?;
                // (a `cached_property` can be assigned)
                let is_read_only = text_of(session, file, |text| {
                    let before = text.find(&format!("def {name}(")).map(|at| text[..at].trim_end());
                    before.is_some_and(|before| before.ends_with("@property"))
                        && !text.contains(&format!("@{name}.setter"))
                        && !text.contains("__setattr__")
                })?;
                if !session.st()[function].is_property || !is_read_only || !are_trusted(session, &[&attribute.value], scope) {
                    return None;
                }
                return create_diag(session, DiagnosticCode::OLS01020, &[name, &describe(session, &classes)], attribute.attr.range());
            }
            let declared = declared_attribute(session, class, name)?;
            if !are_trusted(session, &[&attribute.value], scope) {
                return None;
            }
            check_declared(session, &declared, value, &format!("The attribute '{name}'"), scope, &context)
        }
        Expr::Tuple(names) if !names.iter().any(Expr::is_starred_expr) && !value.is_tuple_expr() && !value.is_list_expr() => {
            let evals = values_of_expr(session, value, scope);
            let types = Evaluation::all_known_types(session, &evals, scope, &context)?;
            let [ptr] = &types[..] else { return None };
            let class = *instances(session, &types)?.first()?;
            let count = if is_named_tuple(session, class) {
                match parameters(session, class)? {
                    ClassParameters::Fields(fields) => fields.len(),
                    _ => return None,
                }
            } else {
                let items = generics::type_args(ptr).filter(|_| builtin(session, class) == Some(Builtin::Tuple))?;
                if items.len() < 2 || items.iter().any(|item| item.iter().any(generics::is_unpacked) || generics::is_ellipsis(session, item)) {
                    return None;
                }
                items.len()
            };
            if count == names.len() || !are_trusted(session, &[value], scope) {
                return None;
            }
            let shown = ["The value", &format!("'tuple' of {count} items"), &format!("{} names", names.len())];
            create_diag(session, DiagnosticCode::OLS01017, &shown, value.range())
        }
        _ => None,
    }
}

/// The diagnostic of `value.name` when the value is declared to be None too. Disabled by default.
pub(crate) fn check_optional(
    session: &mut SessionInfo,
    expr: &ExprAttribute,
    bases: &[Evaluation],
    scope: SymbolKey,
    context: &Context,
) -> Option<Diag> {
    let name = expr.attr.as_str();
    // tells first whether the code is enabled
    let diagnostic = create_diag(session, DiagnosticCode::OLS01021, &[name, "None"], expr.attr.range())?;
    if !expr.ctx.is_load() || name.starts_with("__") {
        return None;
    }
    if may_be_empty(session, &expr.value, scope, context) {
        return create_diag(session, DiagnosticCode::OLS01021, &[name, "False"], expr.attr.range());
    }
    let types = Evaluation::all_known_types(session, bases, scope, context)?;
    let is_none = |ptr: &EvaluationSymbolPtr| matches!(ptr, EvaluationSymbolPtr::NONE);
    if !types.iter().any(is_none) || types.iter().all(is_none) || !are_trusted(session, &[&expr.value], scope) {
        return None;
    }
    Some(diagnostic)
}

/// The diagnostic of the argument `value` given to `parameter` of `function`, when its annotation says another type.
pub(crate) fn check_argument(
    session: &mut SessionInfo,
    function: FunctionKey,
    parameter: &Argument,
    value: &Expr,
    scope: SymbolKey,
) -> Option<Diag> {
    // `browse("x")`: an id is a number
    if value.is_string_literal_expr()
        && session.st()[function].name == "browse"
        && let Some(SymbolKey::Class(owner)) = generics::owner_class(session, function.into())
        && session.st()[owner].name == "BaseModel"
    {
        return create_diag(session, DiagnosticCode::OLS01017, &["The argument 'ids'", "'int'", "'str'"], value.range());
    }
    let annotation = parameter.annotation.clone()?;
    if is_plainly_right(&annotation, value) {
        return None;
    }
    // `Command.set("xml_id")` in the data of a chart template
    if let Some(SymbolKey::Class(owner)) = generics::owner_class(session, function.into())
        && session.st()[owner].name == "Command"
    {
        return None;
    }
    if value.is_starred_expr() || session.st()[function].is_overloaded || session.st()[function].decorated.is_some() || !are_trusted(session, &[value], scope) {
        return None;
    }
    let variable = parameter.symbol.upgrade(session.st())?;
    let position = session.st()[function].body_range.start();
    if generics::refuses_literal(session, &annotation, value, function.into(), position.to_u32()) {
        let name = format!("The argument '{}'", session.st().name(variable));
        let given = match value {
            Expr::StringLiteral(text) => format!("'{}'", text.value.to_str()),
            _ => "another value".to_string(),
        };
        return create_diag(session, DiagnosticCode::OLS01017, &[&name, "'Literal'", &given], value.range());
    }
    let (evals, _) = Evaluation::eval_annotation_of_function(
        session, &annotation, function, function, &position, &mut vec![vec![], vec![], vec![]]);
    let declared: Vec<EvaluationSymbolPtr> = evals.iter().map(|eval| eval.symbol.get_symbol_ptr().clone()).collect();
    let name = session.st().name(variable).to_string();
    check_declared(session, &declared, value, &format!("The argument '{name}'"), scope, &Context::default())
}

/// The diagnostic of `return value` in `function`, when its annotation says another type.
pub(crate) fn check_returned(
    session: &mut SessionInfo,
    function: FunctionKey,
    annotation: &Expr,
    value: &Expr,
) -> Option<Diag> {
    let position = session.st()[function].body_range.start();
    let (evals, _) = Evaluation::eval_annotation_of_function(
        session, annotation, function, function, &position, &mut vec![vec![], vec![], vec![]]);
    let declared: Vec<EvaluationSymbolPtr> = evals.iter().map(|eval| eval.symbol.get_symbol_ptr().clone()).collect();
    check_declared(session, &declared, value, "The returned value", function.into(), &Context::default())
}

/// The diagnostic of `name: annotation = value`, when the annotation says another type.
pub(crate) fn check_annotated(session: &mut SessionInfo, annotation: &Expr, value: &Expr, scope: SymbolKey) -> Option<Diag> {
    let (evals, _) =
        Evaluation::eval_annotation(session, annotation, scope, &annotation.start(), &mut vec![vec![], vec![], vec![]]);
    let declared: Vec<EvaluationSymbolPtr> = evals.iter().map(|eval| eval.symbol.get_symbol_ptr().clone()).collect();
    check_declared(session, &declared, value, "The value", scope, &Context::default())
}

/// The fields that give `False` for no value.
const EMPTY_FIELDS: &[&str] = &["Char", "Text", "Html", "Selection", "Date", "Datetime"];

/// Whether `value` is a field that is not required, and nothing before in the function tests or assigns the same field.
fn may_be_empty(session: &mut SessionInfo, value: &Expr, scope: SymbolKey, context: &Context) -> bool {
    let Expr::Attribute(field) = value else { return false };
    let (Some(_), Some(file)) = (dotted_path(field), session.st().get_file(scope)) else {
        return false;
    };
    let records = values_of_expr(session, &field.value, scope);
    let Some(types) = Evaluation::all_known_types(session, &records, scope, context) else { return false };
    let [ptr] = &types[..] else { return false };
    let Some(SymbolKey::Class(class)) = ptr.upgrade_weak(session.st()) else { return false };
    if session.st()[class]._model.is_none() || !are_trusted(session, &[value], scope) {
        return false;
    }
    let module = session.st().find_module(scope);
    let (members, _) = SymbolTable::get_member_symbol(session, class.into(), &field.attr, module, false, true, false, true, false);
    if members.is_empty() || !members.iter().all(|&member| SymbolTable::is_specific_field(session, member, EMPTY_FIELDS)) {
        return false;
    }
    // required, or given by the code: `required=True`, `default=`, `compute=`
    let is_given = members.iter().any(|&member| {
        let Some(file) = session.st().get_file(member) else { return true };
        let range = session.st().range(member);
        let Some(ast) = ast_of(session, file) else { return true };
        let mut finder = FieldCall { at: range.start(), is_given: true };
        finder.visit_body(ast.get_stmts());
        finder.is_given
    });
    if is_given {
        return false;
    }
    let Some(ast) = ast_of(session, file) else { return false };
    let mut finder = Tested { name: field.attr.to_string(), value: value.range(), until: value.start(), found: false };
    finder.visit_body(ast.get_stmts());
    !finder.found
}

/// Whether the field assigned at `at` has an argument that gives it a value.
struct FieldCall {
    at: TextSize,
    is_given: bool,
}

impl<'a> Visitor<'a> for FieldCall {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if !stmt.range().contains(self.at) {
            return;
        }
        if let Stmt::Assign(assign) = stmt
            && let Expr::Call(call) = &*assign.value
        {
            const GIVING: &[&str] = &["required", "default", "compute", "related"];
            self.is_given = call.arguments.keywords.iter().any(|keyword| keyword.arg.as_ref().is_none_or(|name| GIVING.contains(&name.as_str())));
        }
        visitor::walk_stmt(self, stmt);
    }
}

/// Whether a field `name`, of whatever records, is read alone, as in a condition or an argument, is assigned or is named
/// in a string (`filtered("name")`) before `value` in the function: only `records.name.x` is not. Or `value` is in a `try`.
struct Tested {
    name: String,
    value: TextRange,
    /// What is after this does not count.
    until: TextSize,
    found: bool,
}

impl<'a> Visitor<'a> for Tested {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        let holds = stmt.range().contains_range(self.value);
        self.found |= holds && matches!(stmt, Stmt::Try(_));
        let is_definition = matches!(stmt, Stmt::FunctionDef(_) | Stmt::ClassDef(_));
        if stmt.start() <= self.until && (!is_definition || holds) {
            visitor::walk_stmt(self, stmt);
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        // `self.x.upper() if self.x else ""`, `[line.x.upper() for line in lines if line.x]`
        let is_tested_after = matches!(expr, Expr::If(_) | Expr::ListComp(_) | Expr::SetComp(_) | Expr::DictComp(_) | Expr::Generator(_));
        if is_tested_after && expr.range().contains_range(self.value) {
            self.until = expr.end();
        }
        if expr.start() >= self.until {
            return;
        }
        match expr {
            Expr::Attribute(attribute) if attribute.attr.as_str() == self.name => {
                self.found = true;
                return;
            }
            // `path.x`
            Expr::Attribute(attribute) => {
                if let Expr::Attribute(value) = &*attribute.value
                    && value.attr.as_str() == self.name
                {
                    return self.visit_expr(&value.value);
                }
            }
            Expr::StringLiteral(text) => self.found |= text.value.to_str() == self.name,
            _ => {}
        }
        visitor::walk_expr(self, expr);
    }
}

/// The diagnostics of the parameters of `function` whose default is `None`, which the annotation does not tell.
pub(crate) fn check_defaults(session: &mut SessionInfo, function: FunctionKey, definition: &StmtFunctionDef) -> Vec<Diag> {
    // tells first whether the code is enabled
    if create_diag(session, DiagnosticCode::OLS01022, &["", ""], definition.name.range()).is_none() {
        return vec![];
    }
    let mut diagnostics = vec![];
    for parameter in definition.parameters.iter_non_variadic_params() {
        let (Some(annotation), Some(Expr::NoneLiteral(_))) = (parameter.annotation(), parameter.default.as_deref()) else { continue };
        let mut classes = vec![];
        let mut takes_none = false;
        for ptr in declared_types(session, function, annotation) {
            for ptr in follow_declared(session, &ptr) {
                match ptr.upgrade_weak(session.st()) {
                    Some(SymbolKey::Class(class))
                        if !generics::is_any(session, &ptr)
                            && !generics::is_object(session, &ptr)
                            && !generics::is_typing_internal(session, &ptr)
                            && generics::type_var_of(session, &ptr).is_none()
                            && !session.st()[class].is_protocol
                            && session.st()[class].name != "NoneType" => classes.push(class),
                    _ => takes_none = true,
                }
            }
        }
        if takes_none || classes.is_empty() {
            continue;
        }
        let shown = describe(session, &classes);
        diagnostics.extend(create_diag(session, DiagnosticCode::OLS01022, &[parameter.name().as_str(), &shown], parameter.range()));
    }
    diagnostics
}
