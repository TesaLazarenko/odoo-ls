use std::fmt::Display;

use itertools::Itertools;
use ruff_python_ast::Expr;
use ruff_text_size::{Ranged, TextRange, TextSize};
use crate::core::generics::{self, Bindings};
use crate::core::symbols::function_symbol::{Argument, ArgumentType};
use crate::core::symbols::storage::xml::xml_field_symbol::XmlFieldName;
use crate::core::symbols::symbol_keys::{ClassKey, FunctionKey, SymbolKey, Wk};
use crate::core::symbols::storage::SymbolTable;

use crate::constants::SymType;
use crate::core::evaluation::{Evaluation, EvaluationSymbolPtr, EvaluationSymbolWeak};
use crate::core::evaluation_context::ContextKey::ComodelName;
use crate::core::evaluation_context::{Context, ContextKey, ContextValue};
use crate::threads::SessionInfo;
use crate::S;

#[derive(Clone, Eq, PartialEq, Hash)]
pub struct CallableSignature {
    pub arguments: String,
    pub return_types: String,
}
#[derive(Clone, Eq, PartialEq, Hash)]
pub enum TypeInfo {
    CALLABLE(CallableSignature),
    VALUE(String),
}

impl Display for TypeInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let value = match self {
            TypeInfo::CALLABLE(CallableSignature { arguments, return_types }) => format!("(({}) -> {})", arguments, return_types),
            TypeInfo::VALUE(value) => value.clone(),
        };
        write!(f, "{}", value)
    }
}

/// What a signature shows for `ptr`: the class with its type arguments (`list[str]`),
/// `Callable[[int], str]`, `None`, or a type variable by its name unless `bindings` (those of
/// the object the function is a member of) give its types. `None` for a type that is not known.
fn signature_types(
    session: &mut SessionInfo,
    ptr: &EvaluationSymbolPtr,
    context: Option<&Context>,
    bindings: Option<&Bindings>,
) -> Vec<Option<String>> {
    let substituted = match bindings {
        Some(bindings) => generics::substitute(session, ptr, bindings),
        None => vec![ptr.clone()],
    };
    let mut names = vec![];
    for ptr in substituted {
        if let Some(variable) = generics::type_var_of(session, &ptr).and_then(|var| var.upgrade(session.st())) {
            let name = session.st().name(variable).to_string();
            let star = if generics::is_unpacked(&ptr) { "*" } else { "" };
            names.push(Some(if ptr.get_weak().instance == Some(false) { format!("type[{name}]") } else { format!("{star}{name}") }));
            continue;
        }
        for target in SymbolTable::follow_ref(&ptr, session, context, false, false, None, None) {
            names.push(signature_type(session, &target));
        }
    }
    names
}

/// Whether a type argument or callable signature of `ptr` holds an unresolved alternative (which would be
/// printed as `Any`): the written annotation is shown instead of pretending the type is `list[Any]`.
fn has_unknown_type_part(ptr: &EvaluationSymbolPtr, depth: u32) -> bool {
    if depth > 8 {
        return false;
    }
    let alternatives_unknown = |alternatives: &[EvaluationSymbolPtr]| {
        alternatives.is_empty()
            || alternatives.iter().any(|ptr| has_unknown_type_part(ptr, depth + 1))
    };
    if let Some(args) = generics::type_args(ptr)
        && args.iter().any(|alternatives| alternatives_unknown(alternatives))
    {
        return true;
    }
    if let Some(callable) = generics::signature(ptr) {
        if alternatives_unknown(&callable.returns) {
            return true;
        }
        match &callable.params {
            generics::CallableParams::Positional(params) => {
                if params.iter().any(|alternatives| alternatives_unknown(alternatives)) {
                    return true;
                }
            },
            generics::CallableParams::Concatenate(prefix, _) => {
                if prefix.iter().any(|alternatives| alternatives_unknown(alternatives)) {
                    return true;
                }
            },
            generics::CallableParams::ParamSpec(_) | generics::CallableParams::Of(_) | generics::CallableParams::Any => {},
        }
    }
    false
}

fn signature_type(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> Option<String> {
    if matches!(ptr, EvaluationSymbolPtr::NONE) {
        return Some(S!("None"));
    }
    match ptr.upgrade_weak(session.st()) {
        Some(SymbolKey::Class(_)) if !generics::is_typing_internal(session, ptr) => {
            (!has_unknown_type_part(ptr, 0))
                .then(|| generics::display_values(session, std::slice::from_ref(ptr)))
        },
        Some(SymbolKey::Class(_)) | None => None,
        // a variable here is one nothing is known of
        Some(symbol) if symbol.typ() == SymType::VARIABLE => None,
        Some(symbol) => Some(session.st().repr(symbol).to_string()),
    }
}

/// The annotation at `range` of the file of `symbol` as it is written, for a type that is not
/// understood (`Self`, an alias, a name that is not found).
fn annotation_text(session: &SessionInfo, symbol: SymbolKey, range: TextRange) -> Option<String> {
    let file = session.st().get_file(symbol)?;
    let info = session.file_mgr().get_file_info(session.st().file_path(file))?;
    let text = session.file_mgr()[info].text_document()?.contents().get(range.start().to_usize()..range.end().to_usize())?.to_string();
    // a forward reference: without its quotes (single, double or triple)
    let unquoted = if let Some(inner) = text.strip_prefix("\"\"\"").and_then(|text| text.strip_suffix("\"\"\"")) {
        inner
    } else if let Some(inner) = text.strip_prefix("\'\'\'").and_then(|text| text.strip_suffix("\'\'\'")) {
        inner
    } else {
        ['"', '\''].iter().find_map(|&quote| text.strip_prefix(quote)?.strip_suffix(quote).filter(|inner| !inner.contains(quote))).unwrap_or(&text)
    };
    Some(normalize_annotation_text(unquoted))
}

/// Collapse whitespace outside string literals only, so `Literal["a  b"]` keeps the spaces of its value.
fn normalize_annotation_text(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut pending_space = false;
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            pending_space = !result.is_empty();
            continue;
        }
        if pending_space {
            result.push(' ');
            pending_space = false;
        }
        if c == '"' || c == '\'' {
            let triple = chars.clone().take(2).collect::<String>() == format!("{c}{c}");
            let quote = if triple { format!("{c}{c}{c}") } else { c.to_string() };
            result.push_str(&quote);
            if triple {
                chars.next();
                chars.next();
            }
            let mut escaped = false;
            let mut closing = 0usize;
            for next in chars.by_ref() {
                result.push(next);
                if escaped {
                    escaped = false;
                    continue;
                }
                if next == '\\' {
                    escaped = true;
                    continue;
                }
                if !triple && next == c {
                    break;
                }
                if triple {
                    if next == c {
                        closing += 1;
                        if closing == 3 {
                            break;
                        }
                    } else {
                        closing = 0;
                    }
                    // the loop consumed characters of the closing quote; the count above covers them
                }
            }
        } else {
            result.push(c);
        }
    }
    result.trim().to_string()
}

fn annotations_are_lazy(session: &SessionInfo, scope: SymbolKey) -> bool {
    if let Some(file) = session.st().get_file(scope) {
        if session.st().future_annotations(file) {
            return true;
        }
        if session.st().file_path(file).ends_with(".pyi") {
            return true;
        }
    }
    let version = &session.sync_odoo.python_version;
    version.first().copied().unwrap_or(0) > 3
        || (version.first() == Some(&3) && version.get(1).copied().unwrap_or(0) >= 14)
}

fn annotation_is_quoted(session: &SessionInfo, symbol: SymbolKey, range: TextRange) -> bool {
    session.st().get_file(symbol)
        .and_then(|file| session.file_mgr().get_file_info(session.st().file_path(file)))
        .and_then(|info| session.file_mgr()[info].text_document().map(|text| {
            let text = text.contents();
            let slice = text.get(range.start().to_usize()..range.end().to_usize()).unwrap_or("");
            let slice = slice.trim_start();
            slice.starts_with('"') || slice.starts_with('\'')
        }))
        .unwrap_or(false)
}

/// The simple alias name an annotation spells: `UserId`, or `"UserId"` / `"UserId"`.
fn annotation_alias_name(annotation: &Expr) -> Option<String> {
    match annotation {
        Expr::Name(name) => Some(name.id.to_string()),
        Expr::StringLiteral(string) => {
            let name = string.value.to_str().trim();
            let name = if let Some(inner) = name.strip_prefix("\"\"\"").and_then(|text| text.strip_suffix("\"\"\"")) {
                inner
            } else if let Some(inner) = name.strip_prefix("\'\'\'").and_then(|text| text.strip_suffix("\'\'\'")) {
                inner
            } else {
                ['"', '\''].iter().find_map(|&quote| name.strip_prefix(quote)?.strip_suffix(quote)).unwrap_or(name)
            };
            (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')).then(|| name.to_string())
        },
        _ => None,
    }
}

/// `Explicit: TypeAlias = int | str`, `UserId = NewType(...)`: an annotation that is the name of a type alias is
/// shown by that name, as pyright does, not by the types it stands for. A type variable is not an alias.
fn names_type_alias(session: &SessionInfo, scope: SymbolKey, name: &str, position: u32, late: bool) -> bool {
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return false;
    }
    let is_alias = |found: Vec<SymbolKey>| {
        !found.is_empty() && found.iter().all(|&symbol| {
            let resolved = generics::resolve_imports(session, symbol);
            matches!(resolved, SymbolKey::Variable(v) if !session.st()[v].is_import_variable) && !generics::is_type_var(session, resolved)
        })
    };
    let mut found = SymbolTable::infer_name(session.sync_odoo, scope, name, Some(position)).symbols;
    if !is_alias(found.clone()) && (late || annotations_are_lazy(session, scope)) {
        found = SymbolTable::infer_name(session.sync_odoo, scope, name, Some(u32::MAX)).symbols;
    }
    is_alias(found)
}

/// `*x: *tuple[int, str]`, `**kw: Unpack[Movie]`: the types of several arguments at once.
fn is_unpacked_annotation(annotation: &Expr) -> bool {
    match annotation {
        Expr::Starred(_) => true,
        Expr::Subscript(subscript) => match &*subscript.value {
            Expr::Name(name) => name.id.as_str() == "Unpack",
            Expr::Attribute(attribute) => attribute.attr.as_str() == "Unpack",
            _ => false,
        },
        _ => false,
    }
}

/// `name: type` for an annotated parameter (`*name: type`, `**name: type` for the starred
/// ones, with the type of one argument), and for one that took its type from the method it overrides
/// or from the call of a lambda; the name alone for another. A type that is not understood is shown as
/// the annotation is written. `index` is that of `arg` in the parameters of `function_key`. Hover,
/// completion and signature help show parameters with it.
pub fn argument_presentation(session: &mut SessionInfo, function_key: FunctionKey, index: usize, arg: &Argument, bindings: Option<&Bindings>) -> String {
    let variable = arg.symbol.upgrade(session.st()).unwrap();
    let name = &session.st()[variable].name;
    let (name, item) = match arg.arg_type {
        ArgumentType::VARARG => (format!("*{name}"), Some(0)),
        ArgumentType::KWARG => (format!("**{name}"), Some(1)),
        _ => (name.to_string(), None),
    };
    let Some(annotation) = arg.annotation.as_deref() else {
        return match unwritten_type(session, function_key, index, arg, bindings) {
            Some(types) => format!("{name}: {types}"),
            None => name,
        };
    };
    let function = session.st()[variable].parent();
    let written = |session: &SessionInfo| match annotation_text(session, function.into(), annotation.range()) {
        Some(text) => format!("{name}: {text}"),
        None => name.clone(),
    };
    if item.is_some() && is_unpacked_annotation(annotation) {
        return written(session);
    }
    if let Some(alias) = annotation_alias_name(annotation)
        && names_type_alias(
            session,
            function.into(),
            &alias,
            annotation.range().start().to_u32(),
            annotations_are_lazy(session, function.into()) || annotation_is_quoted(session, function.into(), annotation.range()),
        )
    {
        return written(session);
    }
    let mut evaluations = session.st()[variable].evaluations.clone();
    if evaluations.is_empty() {
        // the function has not been evaluated yet: use its definition-time scope and position, as arch evaluation does
        let function_symbol = &session.st()[function_key];
        let has_type_params = session.st().iter_symbols(function_key.into()).any(|(_, sections)| {
            sections.values().flatten().any(|symbol| matches!(symbol, SymbolKey::Variable(v) if session.st()[*v].is_type_param))
        });
        let (scope, position): (SymbolKey, TextSize) = if has_type_params {
            (function_key.into(), annotation.range().start())
        } else {
            let parent: SymbolKey = session.st().parent(function_key).unwrap_or_else(|| function_key.into());
            (parent, TextSize::new(function_symbol.range.start().to_u32()))
        };
        let mut dependencies = vec![vec![], vec![]];
        evaluations = match item {
            Some(item) => Evaluation::of_star_parameter_for_function(session, annotation, function_key, function, &position, item == 1, &mut dependencies).0,
            None => Evaluation::eval_annotation_of_function(session, annotation, function_key, scope, &position, &mut dependencies).0,
        };
    }
    let mut types = vec![];
    for evaluation in evaluations {
        let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
        let Some(item) = item else {
            types.extend(signature_types(session, &ptr, None, bindings));
            continue;
        };
        // `*args: int` is a `tuple[int, ...]`, `**kwargs: str` a `dict[str, str]`
        let Some(alternatives) = generics::type_args(&ptr).and_then(|args| args.get(item)).cloned() else { continue };
        for alternative in alternatives {
            if matches!(alternative, EvaluationSymbolPtr::SELF(_)) {
                return written(session);
            }
            types.extend(signature_types(session, &alternative, None, bindings));
        }
    }
    match types.into_iter().collect::<Option<Vec<_>>>() {
        Some(types) if !types.is_empty() => format!("{name}: {}", types.into_iter().unique().join(" | ")),
        _ => written(session),
    }
}

/// The type of a parameter without annotation that is not that of its default alone: taken from the method
/// it overrides (`core::inherited_parameters`) or from the call of a lambda (`filtered(lambda line: ...)`).
/// `None` for the receiver, a keyword or starred parameter, nothing known, or a type not fully known.
fn unwritten_type(session: &mut SessionInfo, function_key: FunctionKey, index: usize, arg: &Argument, bindings: Option<&Bindings>) -> Option<String> {
    // inherited and lambda types go to positional parameters only
    if !matches!(arg.arg_type, ArgumentType::POS_ONLY | ArgumentType::ARG) {
        return None;
    }
    // `self` and `cls` of a method, and `self` of a lambda in a class body: the class itself
    let function = &session.st()[function_key];
    let receiver = index == 0 && !function.is_static
        && matches!(SymbolKey::from(function.parent()), SymbolKey::Class(_));
    let variable = arg.symbol.upgrade(session.st())?;
    let parameter = &session.st()[variable];
    if receiver || parameter.is_default_only || parameter.evaluations.is_empty() {
        return None;
    }
    let mut types = vec![];
    for evaluation in parameter.evaluations.clone() {
        let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
        types.extend(signature_types(session, &ptr, None, bindings));
    }
    let types: Vec<String> = types.into_iter().collect::<Option<Vec<_>>>()?.into_iter().unique().collect();
    // `None` alone says nothing of what is given
    (!types.is_empty() && types.iter().any(|t| t != "None")).then(|| types.join(" | "))
}

/// What a signature shows after `->`. A result that is not understood is shown as the
/// annotation is written, `Any` without one.
fn return_presentation(
    session: &mut SessionInfo,
    function_key: FunctionKey,
    context: Option<&Context>,
    bindings: Option<&Bindings>,
) -> String {
    let written = session.st()[function_key].returns_range
        .and_then(|range| Some((range, annotation_text(session, function_key.into(), range)?)));
    if let Some((range, text)) = &written
        && names_type_alias(
            session,
            function_key.into(),
            text,
            range.start().to_u32(),
            annotations_are_lazy(session, function_key.into()) || annotation_is_quoted(session, function_key.into(), *range),
        )
    {
        return text.clone();
    }
    let mut types = vec![];
    for eval in session.st()[function_key].evaluations.clone() {
        let eval_symbol = eval.symbol.get_symbol_weak_transformed(session, context, &mut vec![], None);
        types.extend(signature_types(session, &eval_symbol, context, bindings));
    }
    let function = &session.st()[function_key];
    // nothing, or the `None` that stands for an unknown result
    let unknown = types.is_empty() || (function.none_may_be_unknown && types.iter().all(|name| name.as_deref() == Some("None")));
    if unknown || types.contains(&None) {
        if let Some(text) = function.returns_range.and_then(|range| annotation_text(session, function_key.into(), range)) {
            return text;
        }
        if unknown {
            return S!("Any");
        }
    }
    represent_return_types(types.into_iter().map(|name| name.unwrap_or_else(|| S!("Any"))).unique().collect())
}

/// Return type information for a function symbol.
///
/// Calculates the type information for the given function symbol based on its evaluation and context.
/// e.g. in the form of (_arg: _arg_type, ...) -> (_result_type)
///
/// # Arguments
/// * `session` - The current session information.
/// * `eval_weak` - The weak evaluation symbol.
/// * `result_sym_key` - The symbol key of the result.
/// * `context` - Optional context for type inference.
/// * `function_key` - The function key of the function symbol.
///
/// # Returns
/// * `TypeInfo` - The inferred type information for the given function symbol.
fn get_function_type_info(
    session: &mut SessionInfo,
    eval_weak: &EvaluationSymbolWeak,
    result_sym_key: SymbolKey,
    context: Option<&Context>,
    function_key: FunctionKey
) -> TypeInfo {
    let base_attr_ctx_ref = eval_weak.context.get(ContextKey::BaseAttr).or(context.and_then(|ctx| ctx.get(ContextKey::BaseAttr)));
    let call_parent = match base_attr_ctx_ref {
        Some(ContextValue::SYMBOL(s)) => *s,
        _ => {
            let parent_option = session.st().parent(result_sym_key);
            if let Some(parent) = parent_option && parent.typ() == SymType::CLASS {
                Wk::from(parent)
            } else {
                Wk::null()
            }
        }
    };
    let mut ctx = context.cloned();
    if let Some(ctx) = ctx.as_mut() {
        ctx.insert(ContextKey::BaseCall, ContextValue::SYMBOL(call_parent));
    }
    // reached through a parameterized object (`Box[int]().get`): its types for the type variables
    let bindings = generics::bindings(&eval_weak.context).or_else(|| context.and_then(generics::bindings)).cloned();
    let return_type = return_presentation(session, function_key, ctx.as_ref(), bindings.as_ref());
    let args = session.st()[function_key].args.clone();
    let argument_names = args.iter().enumerate()
        .map(|(index, arg)| argument_presentation(session, function_key, index, arg, bindings.as_ref()))
        .join(", ");
    TypeInfo::CALLABLE(CallableSignature { arguments: argument_names, return_types: return_type })
}

/// Return type information for a class symbol.
///
/// Returns the type information for the given class symbol, marked as `super` if applicable.
/// If the class represents a relational field, the return type will include the comodel name in parentheses.
///
/// # Arguments
/// * `session` - The current session information.
/// * `eval_weak` - The weak evaluation symbol.
/// * `class_key` - The class key of the class symbol.
///
/// # Returns
/// * `TypeInfo` - The inferred type information for the given class symbol.
fn get_class_type_info(
    session: &mut SessionInfo,
    eval_weak: &EvaluationSymbolWeak,
    result_sym_key: SymbolKey,
    class_key: ClassKey,
    show_class_objects: bool,
) -> TypeInfo {
    let is_relational = SymbolTable::is_specific_field_class(session, result_sym_key, &["Many2one", "One2many", "Many2many"]);
    if is_relational
        && let Some(comodel_name) = eval_weak.context.get(ComodelName)
    {
        let comodel_name = comodel_name.as_str();
        return TypeInfo::VALUE(format!("({comodel_name}) {}", session.st()[class_key].name));
    }
    let name = session.st()[class_key].shown_name(eval_weak.instance == Some(true));
    TypeInfo::VALUE(if eval_weak.is_super {
        format!("super[{name}]")
    } else if show_class_objects && eval_weak.instance == Some(false) {
        // a class object (`kind: type[Item]`), not an object of the class
        format!("type[{}]", generics::display_with_type_args(session, name, &eval_weak.context))
    } else {
        generics::display_with_type_args(session, name, &eval_weak.context)
    })
}

/// Return type information for EvaluationSymbolWeak
///
/// Dispatches to function or class methods that calcualtes their type information.
/// Otherwise, it returns a generic type information based on the symbol kind.
///
/// # Arguments
/// * `session` - The current session information.
/// * `eval_weak` - The weak evaluation symbol.
/// * `result_sym_key` - The symbol key of the result.
/// * `context` - Optional context for type inference.
///
/// # Returns
/// * `TypeInfo` - The inferred type information for the given evaluation symbol.
fn get_weak_type_info(
    session: &mut SessionInfo,
    eval_weak: &EvaluationSymbolWeak,
    result_sym_key: SymbolKey,
    context: Option<&Context>,
    show_class_objects: bool,
) -> TypeInfo {
    match result_sym_key {
        SymbolKey::Function(function_key) if !session.st()[function_key].is_property => get_function_type_info(session, eval_weak, result_sym_key, context, function_key),
        SymbolKey::File(_) => TypeInfo::VALUE(S!("File")),
        SymbolKey::PythonPackage(_) | SymbolKey::Module(_) => TypeInfo::VALUE(S!("Module")),
        SymbolKey::Namespace(_) => TypeInfo::VALUE(S!("Namespace")),
        SymbolKey::Class(class_key) => get_class_type_info(session, eval_weak, result_sym_key, class_key, show_class_objects), // TODO: Maybe do something special if it is a descriptor
        // a PEP 695 type parameter (`T` of `def f[T](x: T)`, `class C[T]`) or a legacy TypeVar/ParamSpec: shown by its name
        SymbolKey::Variable(variable_key)
            if session.st()[variable_key].is_type_param
                || generics::is_type_var(session, result_sym_key)
                || generics::is_param_spec(session, result_sym_key) =>
        {
            let name = session.st()[variable_key].name.to_string();
            TypeInfo::VALUE(if eval_weak.instance == Some(false) { format!("type[{name}]") } else { name })
        }
        SymbolKey::XmlRecord(xml_field_record_key) => {
            let xml_record = &session.st()[xml_field_record_key];
            match xml_record.get_field_text(XmlFieldName::Type, session.st()) {
                Some(type_name) => TypeInfo::VALUE(type_name),
                None => TypeInfo::VALUE(S!("Any"))
            }
        },
        _ => TypeInfo::VALUE(S!("Any"))
    }
}

/// Return return type representation of evaluation
/// for a function evaluation it is typically (_arg: _arg_type, ...) -> (_result_type)
/// for variable it just shows the type, or Any if it fails to find it
/// `show_class_objects` is false for the name of an import, which shows the class, not `type[...]`.
pub fn get_inferred_types_shown(
    session: &mut SessionInfo,
    eval: &EvaluationSymbolPtr,
    context: Option<&Context>,
    symbol_type: SymType,
    show_class_objects: bool,
) -> TypeInfo {
    if symbol_type == SymType::CLASS {
        return TypeInfo::VALUE(S!(""));
    }
    match eval {
        EvaluationSymbolPtr::WEAK(eval_weak) | EvaluationSymbolPtr::SELF(eval_weak) => {
            match eval.upgrade_weak(session.st()) {
                Some(result_sym_key) => {
                    get_weak_type_info(session, eval_weak, result_sym_key, context, show_class_objects)
                }
                None => TypeInfo::VALUE(S!("Any")),
            }
        }
        EvaluationSymbolPtr::ANY => TypeInfo::VALUE(S!("Any")),
        EvaluationSymbolPtr::NONE => TypeInfo::VALUE(S!("None")),
        _ => TypeInfo::VALUE(S!("Any")),
    }
}

/// Given a list of return types from evaluations
/// Combine them into one string, surround with parenthesis
///   if there is more than one type.
/// Puts Any at the end and keeps the order of the other types,
///   e.g. [Any, int, dict] -> `(int | dict | Any)`
pub(super) fn represent_return_types(mut return_types: Vec<String>) -> String {
    if let Some(pos) = return_types.iter().position(|n| n == "Any") {
        let any = return_types.remove(pos);
        return_types.push(any);
    }
    let return_types_string = return_types.iter().join(" | ");
    if return_types.len() > 1 {
        format!("({})", return_types_string)
    } else {
        return_types_string
    }

}
