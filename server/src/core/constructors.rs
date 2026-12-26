//! How a class is called: with the parameters of its own `__init__`, or with those made of its fields (`@dataclass`,
//! attrs, `NamedTuple`, `namedtuple`), or with keywords only (pydantic).
//!
//! Each class keeps what its own body and decorator say (`ClassConstructor`). The parameters are put together when a
//! call is checked, from the classes of its method resolution order, so that a base changed in another file counts.
//! A call is checked only when all of it is understood: a base not known, a metaclass, a `__new__`, a decorator of the
//! constructor, an option that is no literal, a field declared under a condition... and nothing is said.

use ruff_python_ast::{Arguments, Expr, ExprCall, Stmt, StmtClassDef};
use ruff_text_size::Ranged;

use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::symbols::symbol_keys::{ClassKey, FunctionKey, SymbolKey};
use crate::threads::SessionInfo;

/// What makes the constructor of a class out of its fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConstructorKind {
    /// Nothing: its `__init__`, own or inherited.
    #[default]
    Plain,
    Dataclass,
    /// `next_gen`: `attrs.define`, `frozen`, `mutable`, which find out themselves whether annotations are fields.
    Attrs { next_gen: bool },
    NamedTuple,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConstructorField {
    pub name: String,
    pub kw_only: bool,
    pub has_default: bool,
    /// False with `field(init=False)`: no parameter, neither for a subclass.
    pub init: bool,
}

impl ConstructorField {
    pub fn positional(name: &str, has_default: bool) -> Self {
        Self { name: name.to_string(), kw_only: false, has_default, init: true }
    }
}

/// What a class says itself about its constructor.
#[derive(Debug, Clone, Default)]
pub struct ClassConstructor {
    pub kind: ConstructorKind,
    pub fields: Vec<ConstructorField>,
    /// Its options or its body are not all understood: calls are not checked.
    pub unsure: bool,
    /// `init=False`.
    pub init_disabled: bool,
    /// `@attr.s(kw_only=True)`, `@dataclass(kw_only=True)`.
    pub kw_only: bool,
    pub auto_attribs: Option<bool>,
}

/// The options of the decorator `arguments` that makes the constructor.
pub fn from_decorator(kind: ConstructorKind, arguments: Option<&Arguments>) -> ClassConstructor {
    let mut constructor = ClassConstructor { kind, ..Default::default() };
    let Some(arguments) = arguments else { return constructor };
    constructor.unsure |= !arguments.args.is_empty();
    for keyword in arguments.keywords.iter() {
        let literal = match &keyword.value {
            Expr::BooleanLiteral(boolean) => Some(boolean.value),
            _ => None,
        };
        match (keyword.arg.as_ref().map(|name| name.id.as_str()), literal) {
            (Some("init"), Some(init)) => constructor.init_disabled = !init,
            (Some("kw_only"), Some(kw_only)) => constructor.kw_only = kw_only,
            (Some("auto_attribs"), Some(auto_attribs)) => constructor.auto_attribs = Some(auto_attribs),
            (None | Some("init" | "kw_only" | "auto_attribs" | "auto_detect" | "these" | "field_transformer"), _) => {
                constructor.unsure = true
            }
            _ => {}
        }
    }
    constructor
}

/// The last name of `annotation`, without its subscript; of a string, that of its text.
fn annotation_name(annotation: &Expr) -> String {
    match annotation {
        Expr::Subscript(subscript) => annotation_name(&subscript.value),
        Expr::Name(name) => name.id.to_string(),
        Expr::Attribute(attribute) => attribute.attr.to_string(),
        Expr::StringLiteral(string) => {
            let text = string.value.to_str().split('[').next().unwrap_or_default().trim();
            text.rsplit('.').next().unwrap_or_default().to_string()
        }
        _ => String::new(),
    }
}

/// The options of a field: `field(default=1, init=False)`, `attr.ib(kw_only=True)`.
#[derive(Default)]
struct FieldOptions {
    has_default: bool,
    init: Option<bool>,
    kw_only: Option<bool>,
    alias: Option<String>,
    unsure: bool,
}

/// The options of `value` when it is a call of one of `names`.
fn field_options(value: &Expr, names: &[&str]) -> Option<FieldOptions> {
    let Expr::Call(call) = value else { return None };
    let name = match call.func.as_ref() {
        Expr::Name(name) => name.id.as_str(),
        Expr::Attribute(attribute) => attribute.attr.as_str(),
        _ => return None,
    };
    if !names.contains(&name) {
        return None;
    }
    let mut options = FieldOptions { has_default: !call.arguments.args.is_empty(), ..Default::default() };
    options.unsure = call.arguments.args.iter().any(|arg| arg.is_starred_expr());
    for keyword in call.arguments.keywords.iter() {
        let literal = match &keyword.value {
            Expr::BooleanLiteral(boolean) => Some(boolean.value),
            _ => None,
        };
        match keyword.arg.as_ref().map(|name| name.id.as_str()) {
            Some("default" | "default_factory" | "factory") => options.has_default = true,
            Some("init") => {
                options.init = literal;
                options.unsure |= literal.is_none();
            }
            Some("kw_only") => {
                options.kw_only = literal;
                options.unsure |= literal.is_none();
            }
            Some("alias") => match &keyword.value {
                Expr::StringLiteral(alias) => options.alias = Some(alias.value.to_str().to_string()),
                _ => options.unsure = true,
            },
            Some(_) => {}
            None => options.unsure = true,
        }
    }
    Some(options)
}

/// Completes `constructor`, made of the decorator, with what the body of the class says.
pub fn read_body(constructor: &mut ClassConstructor, class_stmt: &StmtClassDef) {
    let mut inits = 0;
    let mut assigned: Vec<&str> = vec![];
    let mut kw_only = constructor.kw_only;
    let is_attrs = matches!(constructor.kind, ConstructorKind::Attrs { .. });
    let attrs_names: &[&str] = &["ib", "attrib", "field"];
    let auto_attribs = match constructor.kind {
        ConstructorKind::Attrs { next_gen } => constructor.auto_attribs.unwrap_or_else(|| {
            next_gen
                && !class_stmt.body.iter().any(
                    |stmt| matches!(stmt, Stmt::Assign(assign) if field_options(&assign.value, attrs_names).is_some()),
                )
        }),
        _ => true,
    };
    let mut fields: Vec<ConstructorField> = vec![];
    for stmt in class_stmt.body.iter() {
        let (name, options) = match stmt {
            Stmt::FunctionDef(function) => {
                match function.name.as_str() {
                    "__init__" => {
                        inits += 1;
                        constructor.unsure |= !function.decorator_list.is_empty();
                    }
                    "__new__" => constructor.unsure = true,
                    name => assigned.push(name),
                }
                // `@x.default` of attrs
                for decorator in function.decorator_list.iter() {
                    if let Expr::Attribute(attribute) = &decorator.expression
                        && attribute.attr.as_str() == "default"
                        && let Expr::Name(field) = attribute.value.as_ref()
                    {
                        assigned.push(field.id.as_str());
                    }
                }
                continue;
            }
            Stmt::AnnAssign(annotation) => {
                let Expr::Name(target) = annotation.target.as_ref() else { continue };
                if matches!(target.id.as_str(), "__init__" | "__new__") {
                    constructor.unsure = true;
                }
                if constructor.kind == ConstructorKind::Plain {
                    continue;
                }
                let kind = annotation_name(&annotation.annotation);
                if kind == "ClassVar" {
                    continue;
                }
                if kind == "KW_ONLY" && constructor.kind == ConstructorKind::Dataclass {
                    kw_only = true;
                    continue;
                }
                let names: &[&str] = if is_attrs { attrs_names } else { &["field"] };
                let options = annotation.value.as_deref().and_then(|value| field_options(value, names));
                if !auto_attribs && options.is_none() {
                    continue;
                }
                let options = options.unwrap_or_else(|| FieldOptions {
                    has_default: annotation.value.is_some(),
                    // `x: int = my_field()` may give a field
                    unsure: constructor.kind != ConstructorKind::NamedTuple
                        && annotation.value.as_deref().is_some_and(|value| value.is_call_expr()),
                    ..Default::default()
                });
                (target.id.as_str(), options)
            }
            Stmt::Assign(assign) => {
                for target in assign.targets.iter() {
                    match target {
                        Expr::Name(target) if matches!(target.id.as_str(), "__init__" | "__new__") => {
                            constructor.unsure = true
                        }
                        Expr::Name(target) if !is_attrs || field_options(&assign.value, attrs_names).is_none() => {
                            assigned.push(target.id.as_str())
                        }
                        _ => {}
                    }
                }
                let [Expr::Name(target)] = assign.targets.as_slice() else { continue };
                let Some(options) = is_attrs.then(|| field_options(&assign.value, attrs_names)).flatten() else {
                    continue;
                };
                (target.id.as_str(), options)
            }
            Stmt::ClassDef(_) | Stmt::Expr(_) | Stmt::Pass(_) | Stmt::Import(_) | Stmt::ImportFrom(_) => continue,
            // fields or an `__init__` declared under a condition, in a loop...
            _ => {
                constructor.unsure |=
                    constructor.kind != ConstructorKind::Plain || declares_constructor(std::slice::from_ref(stmt));
                continue;
            }
        };
        constructor.unsure |= options.unsure;
        // `field(kw_only=False)` in a class with `kw_only=True`: attrs changed what it gives
        constructor.unsure |= is_attrs && constructor.kw_only && options.kw_only == Some(false);
        let mut name = name.to_string();
        if is_attrs {
            // a mangled name: `__x` is `_Class__x`
            constructor.unsure |= name.starts_with("__") && options.alias.is_none();
            name = options.alias.unwrap_or_else(|| name.trim_start_matches('_').to_string());
        }
        let field = ConstructorField {
            name,
            kw_only: options.kw_only.unwrap_or(kw_only),
            has_default: options.has_default,
            init: options.init.unwrap_or(true),
        };
        match fields.iter_mut().find(|other| other.name == field.name) {
            Some(other) => *other = field,
            None => fields.push(field),
        }
    }
    for field in fields.iter_mut() {
        field.has_default |= assigned.iter().any(|name| {
            *name == field.name || (is_attrs && name.trim_start_matches('_') == field.name)
        });
    }
    // `attr.s` replaces the `__init__` of the class, `define` keeps it
    constructor.unsure |= inits > 1 || (inits == 1 && is_attrs);
    constructor.fields = fields;
}

/// Whether one of the statements `stmts` binds `__init__` or `__new__`.
fn declares_constructor(stmts: &[Stmt]) -> bool {
    let is_name = |name: &str| matches!(name, "__init__" | "__new__");
    stmts.iter().any(|stmt| match stmt {
        Stmt::FunctionDef(function) => is_name(function.name.as_str()),
        Stmt::Assign(assign) => assign.targets.iter().any(|target| matches!(target, Expr::Name(name) if is_name(&name.id))),
        Stmt::If(stmt) => {
            declares_constructor(&stmt.body) || stmt.elif_else_clauses.iter().any(|clause| declares_constructor(&clause.body))
        }
        Stmt::Try(stmt) => {
            declares_constructor(&stmt.body)
                || declares_constructor(&stmt.orelse)
                || declares_constructor(&stmt.finalbody)
                || stmt.handlers.iter().any(|handler| {
                    handler.as_except_handler().is_some_and(|handler| declares_constructor(&handler.body))
                })
        }
        Stmt::With(stmt) => declares_constructor(&stmt.body),
        Stmt::For(stmt) => declares_constructor(&stmt.body),
        Stmt::While(stmt) => declares_constructor(&stmt.body),
        _ => false,
    })
}

/// The method resolution order of `class` (C3), `None` when a base is not known.
pub fn resolution_order(session: &SessionInfo, class: ClassKey, depth: u32) -> Option<Vec<ClassKey>> {
    let symbol = &session.st()[class];
    if depth > 64 || symbol.unknown_bases || symbol.uncertain_bases || !symbol.other_bases.is_empty() {
        return None;
    }
    let bases = symbol.bases.iter().map(|base| base.upgrade(session.st())).collect::<Option<Vec<_>>>()?;
    let mut lines = bases
        .iter()
        .map(|&base| resolution_order(session, base, depth + 1))
        .collect::<Option<Vec<_>>>()?;
    lines.push(bases);
    let mut order = vec![class];
    loop {
        lines.retain(|line| !line.is_empty());
        if lines.is_empty() {
            return Some(order);
        }
        let next = lines
            .iter()
            .map(|line| line[0])
            .find(|candidate| !lines.iter().any(|line| line[1..].contains(candidate)))?;
        order.push(next);
        for line in lines.iter_mut() {
            if line[0] == next {
                line.remove(0);
            }
        }
    }
}

/// Whether `class` is a named tuple or a subclass of one.
pub fn is_named_tuple(session: &SessionInfo, class: ClassKey) -> bool {
    resolution_order(session, class, 0).is_some_and(|order| {
        order.iter().any(|&class| {
            session.st()[class].constructor.as_ref().is_some_and(|constructor| constructor.kind == ConstructorKind::NamedTuple)
        })
    })
}

/// The parameters of a class called.
pub enum ClassParameters {
    /// Those of its own `__init__`.
    Function(FunctionKey),
    Fields(Vec<ConstructorField>),
    /// Any keyword, nothing by position (`BaseModel.__init__(self, /, **data)`).
    Keywords,
}

/// The parameters `class` is called with, `None` when they are not all known.
pub fn parameters(session: &SessionInfo, class: ClassKey) -> Option<ClassParameters> {
    let st = session.st();
    if st.is_external(SymbolKey::Class(class)) || crate::core::evaluation::Evaluation::is_enum(session, class) {
        return None;
    }
    let order = resolution_order(session, class, 0)?;
    let is_pydantic = |class: ClassKey| {
        st[class].name.as_str() == "BaseModel"
            && st.get_file(SymbolKey::Class(class)).is_some_and(|file| {
                st.file_path(file).replace('\\', "/").ends_with("/pydantic/main.py")
            })
    };
    let own = |class: ClassKey, name: &str| st.get_sub_symbol(SymbolKey::Class(class), name, u32::MAX).symbols;
    let kind = |class: ClassKey| st[class].constructor.as_ref().map(|constructor| constructor.kind).unwrap_or_default();
    if let Some(model) = order.iter().position(|&class| is_pydantic(class)) {
        return order[..model]
            .iter()
            .all(|&class| {
                !st.is_external(SymbolKey::Class(class))
                    && !st[class].constructor.as_ref().is_some_and(|constructor| constructor.unsure)
                    && !st[class].has_decorators
                    && own(class, "__init__").is_empty()
            })
            .then_some(ClassParameters::Keywords);
    }
    for &current in order.iter() {
        let symbol = &st[current];
        let has_metaclass = symbol.metaclass.is_some_and(|metaclass| {
            !metaclass
                .upgrade(st)
                .is_some_and(|metaclass| session.sync_odoo.match_tree_from_any_entry(metaclass, (&["abc"], &["ABCMeta"])))
        });
        if has_metaclass || symbol.is_typed_dict || symbol._model.is_some() {
            return None;
        }
        if st.is_external(SymbolKey::Class(current)) {
            let is_builtin = st.get_file(SymbolKey::Class(current)).is_some_and(|file| {
                let path = st.file_path(file).replace('\\', "/");
                path.ends_with("/builtins.pyi") || path.ends_with("/typing.pyi")
            });
            if !is_builtin && !own(current, "__new__").is_empty() {
                return None;
            }
        } else if symbol.constructor.as_ref().is_some_and(|constructor| constructor.unsure)
            || (symbol.has_decorators && kind(current) == ConstructorKind::Plain)
        {
            return None;
        }
    }
    let inits = own(class, "__init__");
    if !inits.is_empty() {
        let [SymbolKey::Function(init)] = inits.as_slice() else { return None };
        // that of a builder hook (`fields.Char.__init__`...) has no definition of its own
        return (!st[*init].body_range.is_empty() && !st[*init].args.is_empty() && !st[*init].is_overloaded)
            .then_some(ClassParameters::Function(*init));
    }
    let constructor = st[class].constructor.as_ref()?;
    match constructor.kind {
        ConstructorKind::Plain => return None,
        ConstructorKind::NamedTuple => return Some(ClassParameters::Fields(constructor.fields.clone())),
        _ if constructor.init_disabled => return None,
        _ => {}
    }
    let is_attrs = matches!(constructor.kind, ConstructorKind::Attrs { .. });
    let mut fields: Vec<ConstructorField> = vec![];
    for &current in order.iter().rev() {
        let of_kind = match kind(current) {
            ConstructorKind::Plain => {
                // `object`, `Generic[T]`, `Protocol`, `ABC`: no field
                let known = !st.is_external(SymbolKey::Class(current))
                    || matches!(symbol_name(session, current), "object" | "Generic" | "Protocol" | "ABC");
                if !known {
                    return None;
                }
                // a class attribute is the default of a field declared again without one
                fields.iter_mut().filter(|field| !own(current, &field.name).is_empty()).for_each(|field| field.has_default = true);
                continue;
            }
            ConstructorKind::Attrs { .. } => is_attrs,
            ConstructorKind::Dataclass => !is_attrs,
            ConstructorKind::NamedTuple => false,
        };
        if !of_kind || st.is_external(SymbolKey::Class(current)) {
            return None;
        }
        let current = st[current].constructor.as_ref()?;
        if is_attrs && current.kw_only && !fields.is_empty() {
            return None;
        }
        for field in current.fields.iter() {
            let mut field = field.clone();
            match fields.iter().position(|other| other.name == field.name) {
                Some(position) if is_attrs => {
                    fields.remove(position);
                    fields.push(field);
                }
                Some(position) => {
                    field.has_default |= fields[position].has_default;
                    fields[position] = field;
                }
                None => fields.push(field),
            }
        }
    }
    fields.retain(|field| field.init);
    Some(ClassParameters::Fields(fields))
}

fn symbol_name<'s>(session: &'s SessionInfo, class: ClassKey) -> &'s str {
    session.st()[class].name.as_str()
}

/// Checks the arguments of `call` against `fields`: too many, too few, a keyword that is no field.
pub fn check_fields(session: &SessionInfo, fields: &[ConstructorField], any_keyword: bool, call: &ExprCall) -> Vec<Diag> {
    let mut given = 0;
    let mut unknown_count = false;
    for arg in call.arguments.args.iter() {
        match arg {
            Expr::Starred(starred) => match starred.value.as_ref() {
                Expr::Tuple(tuple) if !tuple.elts.iter().any(Expr::is_starred_expr) => given += tuple.elts.len(),
                Expr::List(list) if !list.elts.iter().any(Expr::is_starred_expr) => given += list.elts.len(),
                _ => unknown_count = true,
            },
            _ => given += 1,
        }
    }
    let positional: Vec<&ConstructorField> = fields.iter().filter(|field| !field.kw_only).collect();
    // `self` counts, as for a function
    let count = |given: usize| {
        create_diag(
            session,
            DiagnosticCode::OLS01007,
            &["__init__", &(positional.len() + 1).to_string(), &(given + 1).to_string()],
            call.range(),
        )
    };
    let mut diagnostics = vec![];
    if given > positional.len() {
        diagnostics.extend(count(given));
        return diagnostics;
    }
    let mut keywords: Vec<&str> = vec![];
    for keyword in call.arguments.keywords.iter() {
        let Some(name) = keyword.arg.as_ref() else {
            unknown_count = true;
            continue;
        };
        keywords.push(name.id.as_str());
        if !any_keyword && !fields.iter().any(|field| field.name == name.id.as_str()) {
            diagnostics.extend(create_diag(session, DiagnosticCode::OLS01008, &["__init__", &name.id], call.range()));
        }
    }
    if unknown_count {
        return diagnostics;
    }
    let missing = |field: &&&ConstructorField| !field.has_default && !keywords.contains(&field.name.as_str());
    if positional.iter().skip(given).filter(missing).count() > 0 {
        diagnostics.extend(count(given));
        return diagnostics;
    }
    let missing: Vec<&str> = fields
        .iter()
        .filter(|field| field.kw_only && !field.has_default && !keywords.contains(&field.name.as_str()))
        .map(|field| field.name.as_str())
        .collect();
    if !missing.is_empty() {
        diagnostics.extend(create_diag(session, DiagnosticCode::OLS01010, &[&missing.join(", ")], call.range()));
    }
    diagnostics
}
