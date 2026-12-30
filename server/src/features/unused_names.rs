//! The names of a Python file that nothing in the file reads: imports (`OLS02003`) and variables of functions (`OLS02004`).
//!
//! The names and their scopes are those of [`PythonScopes`]; here is what it does not know: which statement binds a
//! name and where it stands, and the uses that are not written as a name (`__all__`, `locals()`, a doctest). Where it
//! is not known whether a name is used, nothing is reported.

use std::cell::OnceCell;
use std::cell::LazyCell;

use ruff_python_ast::token::{TokenKind, Tokens};
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{Alias, ExceptHandler, Expr, ExprCall, ExprContext, Parameters, Stmt};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::features::ast_utils::AstUtils;
use crate::features::python_scopes::{PythonScopes, ScopeKind};
use crate::utils::HashSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnusedName {
    /// `c`, `c as d` or `a.b` in an import, the name of a variable
    pub range: TextRange,
    /// the name as the file would use it: the alias, else what is imported
    pub name: String,
    /// where the import statement starts; of a variable, where its name does
    pub statement: TextSize,
    /// where the functions and classes around it start, for the `noqa` above them
    pub definitions: Vec<TextSize>,
}

/// The unused names of a file, each list in the order of the text.
#[derive(Debug, Default)]
pub struct UnusedNames {
    pub imports: Vec<UnusedName>,
    /// The names assigned in a function, and those of `except ... as name` anywhere, that nothing reads: one item for each
    /// assignment. It is about the name, not about each value it gets.
    pub variables: Vec<UnusedName>,
}

/// What kind of file the imports are of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportsOf<'a> {
    File,
    /// The `__init__.py` of the Odoo module of this name. An import of its own files loads them, whether or not the
    /// name is used, so only the names that come from elsewhere are looked at.
    OdooModule(&'a str),
}

/// `imports`: what kind of file the imports are of, `None` when they are not looked at. `variables`: whether the variables are.
pub fn unused_names(stmts: &[Stmt], tokens: &Tokens, text: &str, imports: Option<ImportsOf>, variables: bool) -> UnusedNames {
    unused_names_of(stmts, tokens, text, imports, variables, &OnceCell::new())
}

/// `unused_names`, with the scopes of the file, which another check may have made or may use after it.
pub fn unused_names_of(
    stmts: &[Stmt],
    tokens: &Tokens,
    text: &str,
    imports: Option<ImportsOf>,
    variables: bool,
    scopes: &OnceCell<PythonScopes>,
) -> UnusedNames {
    let mut uses = Uses { with_variables: variables, ..Default::default() };
    uses.visit_body_with_docstring(stmts);
    let is_checked = |import: &&Import| !import.expected_to_fail && !import.is_reexport() && imports.is_some_and(|of| import.is_of_interest(of));
    if uses.assigned.is_empty() && !uses.imports.iter().any(|import| is_checked(&import)) {
        return UnusedNames::default();
    }
    let scopes = scopes.get_or_init(|| PythonScopes::names_of(stmts, text));
    let mut read = scopes.read_names(&uses.also_read, &uses.declared);
    read.extend(uses.read_by_super.iter().filter_map(|start| scopes.at(*start))
        .filter_map(|parameter| Some((scopes.binding(parameter)?, parameter.name.as_str()))));
    let mut dynamic: HashSet<usize> = HashSet::default();
    for look in uses.namespace_looks.iter() {
        let Some(callee) = scopes.at(look.callee) else { continue };
        if scopes.binding(callee).is_some() {
            continue; // a function of the file or an import of that name, not the builtin
        }
        if look.local {
            dynamic.insert(scopes.body_scope(callee));
        }
        if look.global {
            dynamic.insert(PythonScopes::MODULE);
        }
    }
    if uses.dynamic_all {
        dynamic.insert(PythonScopes::MODULE);
    }
    let is_read = |import: &Import, scope: usize| -> bool {
        let name = import.bound();
        read.contains(&(scope, name)) || uses.in_strings.contains(name) || (scope == PythonScopes::MODULE && uses.exported.contains(name))
    };
    let scope_of = |import: &Import| scopes.at(import.bound_start()).and_then(|occurrence| scopes.binding(occurrence));
    // the modules imported under another name that is read: `import json as j` gives `j.tool` after `import json.tool`
    // and so does `from xml import etree` after `import xml.etree.ElementTree`
    let read_modules: Vec<String> = uses.imports.iter()
        .filter(|import| !import.is_module || import.alias.asname.is_some())
        .filter(|import| scope_of(import).is_some_and(|scope| is_read(import, scope)))
        .filter_map(|import| match import.from {
            None => Some(import.alias.name.to_string()),
            Some((0, module)) => Some(format!("{module}.{}", import.alias.name)),
            Some(_) => None,
        })
        .collect();
    let imports: Vec<UnusedName> = uses.imports.iter()
        .filter(is_checked)
        .filter(|import| {
            let Some(scope) = scope_of(import) else { return false };
            // an import in the body of a class is an attribute of the class
            scopes.kind(scope) != ScopeKind::Class
                && !dynamic.contains(&scope)
                && !is_read(import, scope)
                && !(import.is_module && import.alias.asname.is_none() && read_modules.iter().any(|module| {
                    import.alias.name.as_str().strip_prefix(module.as_str()).is_some_and(|rest| rest.starts_with('.'))
                }))
        })
        .map(|import| UnusedName {
            range: import.alias.range(),
            name: import.alias.asname.as_ref().unwrap_or(&import.alias.name).to_string(),
            statement: import.statement,
            definitions: uses.definitions_from(import.definition),
        })
        .collect();
    let mut unused = UnusedNames { imports, variables: vec![] };
    if !uses.assigned.is_empty() {
        // what `nonlocal` shares with a function inside; a `global` name is of the module and never looked at
        let shared: HashSet<(usize, &str)> = uses.declared.iter()
            .filter_map(|start| scopes.at(*start))
            .filter_map(|occurrence| Some((scopes.binding(occurrence)?, occurrence.name.as_str())))
            .collect();
        // costs time, and few files have an `except ... as name` that is not read
        let read_elsewhere = LazyCell::new(|| scopes.names_read_through_a_function(&uses.also_read, &uses.declared));
        unused.variables = uses.assigned.iter()
            .filter(|variable| {
                let Some(occurrence) = scopes.at(variable.range.start()) else { return false };
                let Some(scope) = scopes.binding(occurrence) else { return false };
                let of_handler = scopes.kind(scope) == ScopeKind::Handler;
                (of_handler || scopes.kind(scope) == ScopeKind::Function)
                    // the name of a handler is one of the function around it for `locals()`
                    && !dynamic.contains(&scopes.body_scope(occurrence))
                    && !read.contains(&(scope, variable.name))
                    && !shared.contains(&(scope, variable.name))
                    && !uses.in_strings.contains(variable.name)
                    && !(of_handler && read_elsewhere.contains(variable.name))
            })
            .map(|variable| UnusedName {
                range: variable.range,
                name: variable.name.to_string(),
                statement: variable.range.start(),
                definitions: uses.definitions_from(variable.definition),
            })
            .collect();
    }
    if !unused.imports.is_empty() || !unused.variables.is_empty() {
        let commented = names_in_type_comments(tokens, text);
        unused.imports.retain(|import| !commented.contains(import.name.split('.').next().unwrap_or_default()));
        unused.variables.retain(|variable| !commented.contains(variable.name.as_str()));
    }
    unused
}

struct Import<'a> {
    alias: &'a Alias,
    /// `import a`, not `from a import b`
    is_module: bool,
    /// the module of `from module import`, with its level
    from: Option<(u32, &'a str)>,
    statement: TextSize,
    /// the innermost function or class around it, in `Uses::definitions`
    definition: Option<usize>,
    /// in a `try` that handles that the module is missing: the import itself is the check
    expected_to_fail: bool,
}

impl Import<'_> {
    /// The name the import binds.
    fn bound(&self) -> &str {
        match self.alias.asname.as_ref() {
            Some(asname) => asname.as_str(),
            None if self.is_module => self.alias.name.split('.').next().unwrap_or_default(),
            None => self.alias.name.as_str(),
        }
    }

    fn bound_start(&self) -> TextSize {
        self.alias.asname.as_ref().map_or(self.alias.name.start(), |asname| asname.start())
    }

    /// `from m import x as x`: the convention to export a name
    fn is_reexport(&self) -> bool {
        self.alias.asname.as_ref().is_some_and(|asname| asname.as_str() == self.alias.name.as_str())
    }

    fn is_of_interest(&self, of: ImportsOf) -> bool {
        let ImportsOf::OdooModule(own) = of else { return true };
        let module = match self.from {
            Some((0, module)) => module,
            Some(_) => return false,
            None => self.alias.name.as_str(),
        };
        // `from odoo.addons import sale` in `sale`
        if module == "odoo.addons" && self.alias.name.as_str() == own {
            return false;
        }
        let module = module.strip_prefix("odoo.addons.").unwrap_or(module);
        module.split('.').next() != Some(own)
    }
}

/// A name that is assigned where it may be a variable of a function.
struct Assigned<'a> {
    name: &'a str,
    range: TextRange,
    /// as in `Import`
    definition: Option<usize>,
}

/// A function or a class.
struct Definition {
    start: TextSize,
    /// the innermost one around it
    around: Option<usize>,
}

/// A call of a builtin that gives the names of a scope: `locals()`, `eval(code)`.
struct NamespaceLook {
    callee: TextSize,
    local: bool,
    global: bool,
}

#[derive(Default)]
struct Uses<'a> {
    imports: Vec<Import<'a>>,
    /// `n += 1` and `del n`: names that are bound and read
    also_read: HashSet<TextSize>,
    /// the names of `global` and `nonlocal`
    declared: HashSet<TextSize>,
    namespace_looks: Vec<NamespaceLook>,
    /// the names of `__all__`
    exported: HashSet<String>,
    /// `__all__` has something that is not written there
    dynamic_all: bool,
    /// names read in types written as strings outside annotations, and in doctests
    in_strings: HashSet<String>,
    /// all functions and classes of the file
    definitions: Vec<Definition>,
    /// the innermost one around the code here
    definition: Option<usize>,
    expected_to_fail: bool,
    /// the first parameter of the function here, and those that a `super()` without arguments reads
    first_parameter: Option<TextSize>,
    read_by_super: HashSet<TextSize>,
    /// whether `assigned` is collected
    with_variables: bool,
    assigned: Vec<Assigned<'a>>,
    /// the code here runs in a function or a `lambda`, not in the body of a class or of the module
    in_function: bool,
}

impl<'a> Uses<'a> {
    fn add_imports(&mut self, names: &'a [Alias], from: Option<(u32, &'a str)>, statement: TextSize) {
        for alias in names.iter().filter(|alias| alias.name.as_str() != "*") {
            self.imports.push(Import {
                alias,
                is_module: from.is_none(),
                from,
                statement,
                definition: self.definition,
                expected_to_fail: self.expected_to_fail,
            });
        }
    }

    /// The starts of the function or class `innermost` and of those around it, the outermost first.
    fn definitions_from(&self, innermost: Option<usize>) -> Vec<TextSize> {
        let mut starts: Vec<TextSize> = std::iter::successors(innermost, |index| self.definitions[*index].around)
            .map(|index| self.definitions[index].start)
            .collect();
        starts.reverse();
        starts
    }

    /// `parameters`: those of a function, `None` for a class.
    fn visit_definition(&mut self, start: TextSize, parameters: Option<&'a Parameters>, body: &'a [Stmt]) {
        self.definitions.push(Definition { start, around: self.definition });
        let around = self.definition.replace(self.definitions.len() - 1);
        self.visit_in_scope(parameters, parameters.is_some(), |uses| uses.visit_body_with_docstring(body));
        self.definition = around;
    }

    fn visit_in_scope(&mut self, parameters: Option<&'a Parameters>, is_function: bool, visit: impl FnOnce(&mut Self)) {
        let first = parameters.and_then(|parameters| parameters.posonlyargs.first().or(parameters.args.first()));
        let first_parameter = std::mem::replace(&mut self.first_parameter, first.map(|first| first.parameter.name.start()));
        let in_function = std::mem::replace(&mut self.in_function, is_function);
        visit(self);
        self.in_function = in_function;
        self.first_parameter = first_parameter;
    }

    fn assign(&mut self, name: &'a str, range: TextRange) {
        // Odoo looks for the language of a translation in the variable `context` of the function that translates
        if self.with_variables && !name.starts_with('_') && name != "context" {
            self.assigned.push(Assigned { name, range, definition: self.definition });
        }
    }

    /// `target` gets a value by itself: a name unpacked from several is often there only for its neighbours.
    fn assign_target(&mut self, target: &'a Expr) {
        if self.in_function && let Expr::Name(name) = target {
            self.assign(name.id.as_str(), name.range());
        }
    }

    fn visit_body_with_docstring(&mut self, body: &'a [Stmt]) {
        if let Some(Stmt::Expr(statement)) = body.first() && let Expr::StringLiteral(docstring) = statement.value.as_ref() {
            self.add_doctests(docstring.value.to_str());
        }
        self.visit_body(body);
    }

    /// The names in the examples of a docstring, which run with the names of the module. What an example imports is its own.
    fn add_doctests(&mut self, docstring: &str) {
        let mut in_example = false;
        for line in docstring.lines().map(str::trim_start) {
            let code = match line.strip_prefix(">>>") {
                Some(code) => Some(code),
                None if in_example => line.strip_prefix("..."),
                None => None,
            };
            in_example = code.is_some();
            let statements = code.into_iter().flat_map(|code| code.split(';')).map(str::trim_start);
            for code in statements.filter(|code| !code.starts_with("import ") && !code.starts_with("from ")) {
                self.in_strings.extend(identifiers(code).map(str::to_string));
            }
        }
    }

    fn visit_expecting_failure(&mut self, body: &'a [Stmt], expected: bool) {
        let previous = self.expected_to_fail;
        self.expected_to_fail |= expected;
        self.visit_body(body);
        self.expected_to_fail = previous;
    }

    /// `__all__` at the level of the module
    fn is_all(&self, expr: &Expr) -> bool {
        self.definition.is_none() && matches!(expr, Expr::Name(name) if name.id == "__all__")
    }

    fn export(&mut self, value: &Expr) {
        match value {
            Expr::List(list) => list.elts.iter().for_each(|element| self.export_element(element)),
            Expr::Tuple(tuple) => tuple.elts.iter().for_each(|element| self.export_element(element)),
            Expr::Set(set) => set.elts.iter().for_each(|element| self.export_element(element)),
            Expr::BinOp(operation) if operation.op == ruff_python_ast::Operator::Add => {
                self.export(&operation.left);
                self.export(&operation.right);
            },
            _ => self.dynamic_all = true,
        }
    }

    fn export_element(&mut self, element: &Expr) {
        match element {
            Expr::StringLiteral(string) => {
                self.exported.insert(string.value.to_str().to_string());
            },
            _ => self.dynamic_all = true,
        }
    }

    fn visit_call(&mut self, call: &'a ExprCall) {
        let arguments = &call.arguments;
        match call.func.as_ref() {
            Expr::Name(name) => {
                let (local, global) = match name.id.as_str() {
                    "locals" => (true, false),
                    "globals" => (false, true),
                    "vars" | "dir" => (arguments.is_empty(), false),
                    // a namespace of their own hides the names here; `None` is not one, and without one of globals the
                    // names of the module are seen whatever the one of locals is
                    "eval" | "exec" => {
                        let is_here = |name, position| arguments.find_argument_value(name, position).is_none_or(|value| value.is_none_literal_expr());
                        let global = !arguments.is_empty() && is_here("globals", 1);
                        (global && is_here("locals", 2), global)
                    },
                    _ => (false, false),
                };
                if name.id == "super" && arguments.is_empty() {
                    self.read_by_super.extend(self.first_parameter);
                }
                if local || global {
                    self.namespace_looks.push(NamespaceLook { callee: name.start(), local, global });
                }
            },
            Expr::Attribute(attribute) if self.is_all(&attribute.value) => {
                for argument in arguments.args.iter() {
                    match attribute.attr.as_str() {
                        "extend" => self.export(argument),
                        "append" => self.export_element(argument),
                        "remove" => {},
                        _ => self.dynamic_all = true,
                    }
                }
            },
            _ => {},
        }
        // `NamedTuple('Point', [('x', 'Thing')])`, `TypedDict('Point', {'x': 'Thing'})`
        let fields = arguments.find_argument_value("fields", 1);
        match last_name(&call.func) {
            Some("TypeAliasType") => {
                if let Some(value) = arguments.find_argument_value("value", 1) {
                    self.add_type_strings(value);
                }
            },
            Some("NamedTuple") => {
                let fields = match fields {
                    Some(Expr::List(list)) => list.elts.as_slice(),
                    Some(Expr::Tuple(tuple)) => tuple.elts.as_slice(),
                    _ => &[],
                };
                for field in fields.iter() {
                    if let Expr::Tuple(field) = field && let Some(type_) = field.elts.get(1) {
                        self.add_type_strings(type_);
                    }
                }
            },
            Some("TypedDict") => {
                if let Some(Expr::Dict(dict)) = fields {
                    dict.items.iter().for_each(|item| self.add_type_strings(&item.value));
                }
            },
            _ => {},
        }
    }

    fn add_type_strings(&mut self, type_: &Expr) {
        struct Strings<'s>(&'s mut HashSet<String>);
        impl<'e> Visitor<'e> for Strings<'_> {
            fn visit_expr(&mut self, expr: &'e Expr) {
                if let Expr::Subscript(subscript) = expr && last_name(&subscript.value) == Some("Literal") {
                    return;
                }
                if let Expr::StringLiteral(string) = expr {
                    self.0.extend(identifiers(string.value.to_str()).map(str::to_string));
                }
                visitor::walk_expr(self, expr);
            }
        }
        Strings(&mut self.in_strings).visit_expr(type_);
    }
}

impl<'a> Visitor<'a> for Uses<'a> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::Import(import) => self.add_imports(&import.names, None, import.start()),
            Stmt::ImportFrom(import) => {
                let module = import.module.as_ref().map_or("", |module| module.as_str());
                if import.level != 0 || module != "__future__" {
                    self.add_imports(&import.names, Some((import.level, module)), import.start());
                }
            },
            Stmt::FunctionDef(def) => {
                for decorator in def.decorator_list.iter() {
                    self.visit_decorator(decorator);
                }
                self.visit_parameters(&def.parameters);
                if let Some(returns) = def.returns.as_ref() {
                    self.visit_expr(returns);
                }
                // it runs later, when nothing handles a missing module any more
                let expected_to_fail = std::mem::take(&mut self.expected_to_fail);
                self.visit_definition(def.start(), Some(&def.parameters), &def.body);
                self.expected_to_fail = expected_to_fail;
            },
            Stmt::ClassDef(def) => {
                for decorator in def.decorator_list.iter() {
                    self.visit_decorator(decorator);
                }
                if let Some(arguments) = def.arguments.as_ref() {
                    self.visit_arguments(arguments);
                }
                self.visit_definition(def.start(), None, &def.body);
            },
            Stmt::Try(statement) => {
                let handled = statement.handlers.iter().any(|ExceptHandler::ExceptHandler(handler)| AstUtils::catches_import_error(handler.type_.as_deref()));
                self.visit_expecting_failure(&statement.body, handled);
                for ExceptHandler::ExceptHandler(handler) in statement.handlers.iter() {
                    if let Some(type_) = handler.type_.as_ref() {
                        self.visit_expr(type_);
                    }
                    // Python deletes the name at the end of the block, so no other file reads it even from a module or a class
                    if let Some(name) = handler.name.as_ref() {
                        self.assign(name.as_str(), name.range());
                    }
                    self.visit_expecting_failure(&handler.body, AstUtils::catches_import_error(handler.type_.as_deref()));
                }
                self.visit_body(&statement.orelse);
                self.visit_body(&statement.finalbody);
            },
            Stmt::With(statement) => {
                for item in statement.items.iter() {
                    self.visit_with_item(item);
                    if let Some(target) = item.optional_vars.as_deref() {
                        self.assign_target(target);
                    }
                }
                // `with suppress(ImportError):`
                let handled = statement.items.iter().any(|item| matches!(&item.context_expr, Expr::Call(call)
                    if last_name(&call.func) == Some("suppress") && call.arguments.args.iter().any(|type_| AstUtils::catches_import_error(Some(type_)))));
                self.visit_expecting_failure(&statement.body, handled);
            },
            Stmt::Global(global) => self.declared.extend(global.names.iter().map(|name| name.start())),
            Stmt::Nonlocal(nonlocal) => self.declared.extend(nonlocal.names.iter().map(|name| name.start())),
            _ => {
                match stmt {
                    Stmt::Assign(assign) => assign.targets.iter().for_each(|target| self.assign_target(target)),
                    Stmt::AnnAssign(assign) if assign.value.is_some() => self.assign_target(&assign.target),
                    _ => {},
                }
                match stmt {
                    Stmt::Assign(assign) if assign.targets.iter().any(|target| matches!(target, Expr::Subscript(part) if self.is_all(&part.value))) => {
                        self.dynamic_all = true;
                    },
                    Stmt::Assign(assign) if assign.targets.iter().any(|target| self.is_all(target)) => self.export(&assign.value),
                    Stmt::AnnAssign(assign) if self.is_all(&assign.target) => {
                        if let Some(value) = assign.value.as_ref() {
                            self.export(value);
                        }
                    },
                    // `Things: 'TypeAlias' = 'Thing'`
                    Stmt::AnnAssign(assign) if matches!(assign.annotation.as_ref(), Expr::StringLiteral(type_) if type_.value.to_str().ends_with("TypeAlias")) => {
                        if let Some(value) = assign.value.as_ref() {
                            self.add_type_strings(value);
                        }
                    },
                    Stmt::AugAssign(assign) => {
                        if self.is_all(&assign.target) {
                            self.export(&assign.value);
                        }
                        if let Expr::Name(name) = assign.target.as_ref() {
                            self.also_read.insert(name.start());
                        }
                    },
                    _ => {},
                }
                visitor::walk_stmt(self, stmt);
            },
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Name(name) if name.ctx == ExprContext::Del => {
                self.also_read.insert(name.start());
            },
            Expr::Call(call) => self.visit_call(call),
            Expr::Named(named) => self.assign_target(&named.target),
            Expr::Lambda(lambda) => {
                // the defaults are evaluated outside
                if let Some(parameters) = lambda.parameters.as_deref() {
                    self.visit_parameters(parameters);
                }
                self.visit_in_scope(lambda.parameters.as_deref(), true, |uses| uses.visit_expr(&lambda.body));
                return;
            },
            // `Things = list['Thing']`
            Expr::Subscript(subscript) if last_name(&subscript.value).is_some_and(is_generic) => self.add_type_strings(&subscript.slice),
            _ => {},
        }
        visitor::walk_expr(self, expr);
    }
}

/// `c` of `c` and of `a.b.c`
fn last_name(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Name(name) => Some(name.id.as_str()),
        Expr::Attribute(attribute) => Some(attribute.attr.as_str()),
        _ => None,
    }
}

/// The builtin classes and those of `typing` and `collections.abc` that take types in brackets.
fn is_generic(name: &str) -> bool {
    matches!(name, "list" | "dict" | "set" | "frozenset" | "tuple" | "type"
        | "List" | "Dict" | "Set" | "FrozenSet" | "Tuple" | "Type" | "DefaultDict" | "OrderedDict" | "Counter" | "ChainMap" | "Deque" | "defaultdict" | "deque"
        | "Callable" | "Iterable" | "Iterator" | "Generator" | "Collection" | "Container" | "Sequence" | "MutableSequence" | "Mapping"
        | "MutableMapping" | "AbstractSet" | "MutableSet" | "Awaitable" | "Coroutine" | "AsyncIterable" | "AsyncIterator" | "AsyncGenerator"
        | "KeysView" | "ItemsView" | "ValuesView" | "MappingView" | "Reversible" | "Pattern" | "Match" | "Unpack" | "Generic" | "Protocol"
        | "ContextManager" | "AsyncContextManager" | "Concatenate" | "TypeGuard" | "TypeIs" | "Final" | "Required" | "NotRequired" | "ReadOnly")
}

fn identifiers(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|word| word.starts_with(|c: char| c.is_alphabetic() || c == '_'))
}

/// The names of the comments that give a type: `x = f()  # type: Thing`.
fn names_in_type_comments<'t>(tokens: &Tokens, text: &'t str) -> HashSet<&'t str> {
    tokens.iter()
        .filter(|token| token.kind() == TokenKind::Comment)
        .filter_map(|token| text[token.range()].trim_start_matches('#').trim_start().strip_prefix("type:"))
        .map(str::trim_start)
        .filter(|type_| !type_.starts_with("ignore"))
        .flat_map(identifiers)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(text: &str, of: ImportsOf) -> Vec<UnusedName> {
        let parsed = ruff_python_parser::parse_module(text).unwrap_or_else(|error| panic!("{error}: {text}"));
        let found = unused_names(parsed.suite(), parsed.tokens(), text, Some(of), true);
        assert_eq!(unused_names(parsed.suite(), parsed.tokens(), text, Some(of), false).imports, found.imports, "{text}");
        found.imports
    }

    /// As `check`, for the variables
    fn check_variables(cases: &[(&str, &str)]) {
        let failures: Vec<String> = cases.iter().filter_map(|(text, expected)| {
            let parsed = ruff_python_parser::parse_module(text).unwrap_or_else(|error| panic!("{error}: {text}"));
            let found = unused_names(parsed.suite(), parsed.tokens(), text, None, true);
            assert!(found.imports.is_empty());
            let found: Vec<String> = found.variables.into_iter().map(|variable| variable.name).collect();
            (found.join(" ") != *expected).then(|| format!("{found:?} instead of [{expected}] in\n{text}"))
        }).collect();
        assert!(failures.is_empty(), "{}", failures.join("\n---\n"));
    }

    /// `(code, the names expected, separated by a space)`
    fn check(cases: &[(&str, &str)]) {
        let failures: Vec<String> = cases.iter().filter_map(|(text, expected)| {
            let found: Vec<String> = find(text, ImportsOf::File).into_iter().map(|import| import.name).collect();
            (found.join(" ") != *expected).then(|| format!("{found:?} instead of [{expected}] in\n{text}"))
        }).collect();
        assert!(failures.is_empty(), "{}", failures.join("\n---\n"));
    }

    #[test]
    fn test_names_and_scopes() {
        check(&[
            ("import os", "os"),
            ("from odoo import _, api, fields, models\nclass P(models.Model):\n    note = fields.Char()", "_ api"),
            ("from a import b, c as d\nb", "d"),
            ("import os.path", "os.path"),
            ("import a.b\nimport a.c\na.b", ""),
            ("import a.b\nimport a.c", "a.b a.c"),
            ("def f():\n    import copy", "copy"),
            ("import os\ndef f(os): return os", "os"),
            ("import os\n[os for os in x]", "os"),
            ("import os\ndef f():\n    import os\n    return os", "os"),
            ("def f():\n    import os\n    def g(): return os", ""),
            ("from datetime import date\nclass A:\n    date: date = None", ""),
            ("from a import k\nclass U:\n    k = staticmethod(k)", ""),
            ("from a import k\nclass U:\n    class V:\n        k = staticmethod(k)", ""),
            ("class A:\n    import os", ""),
            ("from a import n\nn += 1", ""),
            ("import os\ndel os", ""),
            ("import os\ndef f():\n    global os\n    os = 1", "os"),
            ("import os\ndef f():\n    global os\n    return os", ""),
            ("def f():\n    import os\n    def g():\n        nonlocal os\n        os = 1", "os"),
            ("if c:\n    from a import X\nelse:\n    from b import X", "X X"),
            ("if c:\n    from a import X\nelse:\n    from b import X\nX", ""),
            ("import e\ntry:\n    x()\nexcept OSError as e:\n    print(e)", "e"),
            ("import a\nf = lambda x=a: x", ""),
            ("import a\nf'{a}'", ""),
            ("import a\n@a.b\ndef f(): ...", ""),
            ("import a\nmatch x:\n    case a.B: pass", ""),
            ("from a import *\nfrom b import c", "c"),
            ("from __future__ import annotations", ""),
            ("import re as re\nfrom m import x as x", ""),
            ("import json as j\nimport json.tool\nj.tool", ""),
            ("import json as j\nimport json.tool", "j json.tool"),
            ("from xml import etree\nimport xml.etree.ElementTree\netree.ElementTree", ""),
            ("from a import k\ndef f():\n    k = 1\n    class U:\n        k = staticmethod(k)", ""),
            ("import json as j\nimport jsonx.tool\nj.tool", "jsonx.tool"),
            // the name is read, whichever object it is by then
            ("import os\nos = 1\nprint(os)", ""),
            // `nonlocal` passes over a function that does not bind the name
            ("def f():\n    import json\n    def g():\n        def h():\n            nonlocal json\n            json = 2\n        h()\n        return json\n    return g()", ""),
            // `global` in a class does not reach its methods
            ("def f():\n    import string\n    class A:\n        global string\n        def m(self): return string\n    return A", ""),
            // `None` as a namespace means the names here
            ("def f():\n    import copy\n    return eval('copy', None)", ""),
            ("def f():\n    import copy\n    exec(code, None, None)", ""),
            ("def f():\n    import copy\n    return eval('copy', {})", "copy"),
            ("def f():\n    import copy\n    return eval('copy', None, {})", "copy"),
            ("import copy\ndef f():\n    return eval('copy', None, {})", ""),
            ("import copy\ndef f():\n    return eval('copy', locals={})", ""),
            ("import copy\ndef f():\n    return eval('copy', {}, None)", "copy"),
        ]);
    }

    #[test]
    fn test_types() {
        check(&[
            ("from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from a import X, Y\ndef f(x: X): ...", "Y"),
            ("from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    import X\ndef f(x: 'list[X]'): ...", ""),
            ("import typing\nif not typing.TYPE_CHECKING:\n    X = 1\nelse:\n    from a import X, Y\nX", "Y"),
            ("from typing import TypeVar, cast, Optional\nfrom a import A, B, D\nT = TypeVar('T', bound='B')\ncast('A', x)\nOptional['D']", ""),
            ("from a import A, E\ndef f[T: A](x: T): ...\ntype Y[E] = E", "E"),
            ("from typing import NamedTuple, TypedDict\nfrom a import A, B, C, D\nN = NamedTuple('N', [('C', 'A')])\nM = TypedDict('M', {'D': 'list[B]'})", "C D"),
            ("from a import A, B, C\nL = list['A']\nM = dict[str, 'B']\nx['C']", "C"),
            ("from a import A\ntry:\n    from typing import cast\nexcept ImportError:\n    cast = f\ncast('A', x)", ""),
            ("from a import A\nif c:\n    from typing import cast\nelse:\n    import cast\ncast('A', x)", ""),
            ("from a import A, B, C\nN = NamedTuple('N', fields=[('x', 'A')])\nT = TypeAliasType('T', 'B')\nX = defaultdict[str, 'C']", ""),
            ("from a import A\nThings: 'TypeAlias' = 'A'", ""),
            ("import json\nfrom typing import Literal\nL = list[Literal['json']]", "json"),
            ("from a import A, B\nx = f()  # type: A\ny = g()  # type: ignore[B]", "B"),
        ]);
    }

    #[test]
    fn test_all_and_strings() {
        check(&[
            ("from a import A, B, C, D\n__all__ = ['A']\n__all__ += ['D']\n__all__.append('B')", "C"),
            ("from a import A, B, C\n__all__ = ('A',) + ('B',)\n__all__.extend(['C'])", ""),
            // the names are not written there
            ("from a import A\n__all__ = 'A B'.split()", ""),
            ("from a import A\nfrom . import b\n__all__ = b.__all__\ndef f():\n    import c", "c"),
            ("def f():\n    from a import A\n    __all__ = names()", "A"),
            ("from a import A\n__all__ = []\n__all__[:] = ['A']", ""),
            ("import os, re\ndef f():\n    \"\"\"\n    >>> import re; os.sep\n    \"\"\"", "re"),
            // a string is no use of the name
            ("from odoo import http\n@mute_logger('odoo.http')\ndef f(): pass", "http"),
            ("import json\n@route('/x', type='json')\ndef f(): pass", "json"),
            ("import os, sys\ndef f():\n    \"\"\"Uses sys.\n    >>> os.sep\n    '/'\n    \"\"\"", "sys"),
            ("import os\ndef f():\n    \"\"\"\n    >>> import os\n    \"\"\"", "os"),
        ]);
    }

    #[test]
    fn test_namespaces() {
        check(&[
            ("import a\ndef f():\n    import b\n    return locals()", "a"),
            ("import a\ndef f():\n    import b\n    return globals()", "b"),
            ("import a\ndef f():\n    import b\n    return eval(code)", ""),
            ("import a\ndef f():\n    import b\n    return eval(code, {})", "a b"),
            ("import a\ndef f():\n    import b\n    return vars(x), dir(x)", "a b"),
            ("import a\nfrom safe import eval\ndef f():\n    return eval(code)", "a"),
            ("def f():\n    import b\n    return [locals() for x in y]", ""),
        ]);
    }

    #[test]
    fn test_expected_failures() {
        check(&[
            ("try:\n    import foo\n    H = True\nexcept ImportError:\n    H = False", ""),
            ("try:\n    import foo\nexcept:\n    pass", ""),
            ("try:\n    x()\nexcept ImportError:\n    import foo", ""),
            ("try:\n    import foo\nexcept ValueError:\n    pass", "foo"),
            ("try:\n    import foo\nfinally:\n    pass", "foo"),
            ("try:\n    x()\nexcept ImportError:\n    pass\nelse:\n    import foo", "foo"),
            ("try:\n    def f():\n        import foo\nexcept ImportError:\n    pass", "foo"),
            ("try:\n    try:\n        import foo\n    except ValueError:\n        pass\nexcept ImportError:\n    pass", ""),
            ("from contextlib import suppress\nwith suppress(ImportError):\n    import foo", ""),
            ("import contextlib\nwith contextlib.suppress(KeyError):\n    import foo", "foo"),
        ]);
    }

    #[test]
    fn test_variables() {
        check_variables(&[
            ("def f():\n    x = 1", "x"),
            ("def f():\n    x = 1\n    return x", ""),
            ("def f():\n    x = 1\n    x = 2", "x x"),
            ("def f():\n    x = y = 1\n    return y", "x"),
            ("def f():\n    x: int = 1", "x"),
            ("def f():\n    x: int", ""),
            ("def f(p):\n    with open(p) as g: pass", "g"),
            ("def f(p):\n    with p as (a, b): pass", ""),
            ("def f():\n    if (n := g()): pass", "n"),
            ("def f():\n    return [n := 1 for i in z]", "n"),
            ("def f():\n    a, b = g()", ""),
            ("def f():\n    for i in z: pass", ""),
            ("def f(p):\n    match p:\n        case {'k': v}: pass", ""),
            ("def f(a, *b, c=1, **d): pass", ""),
            ("def f(p):\n    p = 1", "p"),
            ("def f():\n    _ = g()\n    _lock = g()\n    __tracebackhide__ = True", ""),
            ("x = 1\nclass A:\n    y = 1", ""),
            ("def f():\n    class A:\n        y = 1", ""),
            ("def f():\n    def g(): pass", ""),
            ("def f():\n    import os", ""),
            ("def f():\n    x = 1\n    def g(): return x", ""),
            ("def f():\n    x = 1\n    def g(x): return x", "x"),
            ("def f():\n    x = 1\n    return [x for x in z]", "x"),
            ("def f():\n    x = 1\n    class A:\n        y = x", ""),
            ("def f():\n    x = 1\n    class A:\n        x = x", ""),
            ("def f():\n    x = []\n    x += [1]", ""),
            ("def f():\n    x = 1\n    del x", ""),
            ("def f():\n    x = 1\n    def g():\n        nonlocal x\n        x = 2", ""),
            ("def f():\n    global x\n    x = 1", ""),
            ("def f():\n    x = 1\n    return f'{x}'", ""),
            ("async def f(a):\n    x = await a\n    async with a as b: pass", "x b"),
            ("def f():\n    x = 1\n    class A:\n        global x\n        def g(self): return x", ""),
            ("def f():\n    x = 1\n    def g():\n        global x\n        return x", "x"),
            ("def f():\n    d = {}\n    [0 for d['k'] in z]", ""),
            ("f = lambda: (x := 1)", "x"),
            ("def f():\n    x = None\n    for x in z: g(x)", ""),
            ("def f(p):\n    k = p\n    k.a = 1\n    k.a += 1", ""),
            ("def f():\n    (x): int = 1", "x"),
            ("def f():\n    x = yield", "x"),
            ("def f(p):\n    x = 1\n    match p:\n        case A(b=x.c): pass", ""),
            ("def f():\n    w = 5\n    return f'{1:{w}}'", ""),
            ("def f():\n    x = 1\n    def g(a=x): return a", ""),
            ("def f():\n    x = 1\n    class A:\n        x = 2\n        def g(self): return x", ""),
            ("def f():\n    x = 1\n    def g():\n        def h():\n            nonlocal x\n            x = 2", ""),
            ("def f():\n    x = 1\n    def g():\n        def h():\n            nonlocal x\n            x = 2\n        h()\n        return x\n    return g()", ""),
        ]);
    }

    #[test]
    fn test_variables_of_handlers() {
        check_variables(&[
            ("def f():\n    try: g()\n    except E as e: pass", "e"),
            ("def f():\n    try: g()\n    except E as e: log(e)", ""),
            ("def f():\n    try: g()\n    except E as e: pass\n    try: g()\n    except E as e: log(e)", "e"),
            ("try: g()\nexcept E as e: pass", "e"),
            ("def f():\n    e = 1\n    try: g()\n    except E as e: log(e)", "e"),
            ("def f():\n    def log(): return e\n    try: g()\n    except E as e: log()", ""),
            ("def log(): return e\ntry: g()\nexcept E as e: log()", ""),
            ("def f():\n    try: g()\n    except E as e:\n        e = str(e)\n        return e", ""),
            ("def f():\n    try: g()\n    except E as e:\n        global x\n        x = str(e)", ""),
            ("def f():\n    x = 1\n    def g():\n        try: h()\n        except E as e:\n            nonlocal x\n            x = str(e)\n    return x", ""),
            ("def f():\n    try: g()\n    except E as e: return '%(e)s' % locals()", ""),
            ("try: g()\nexcept E as e: exec(code)", ""),
            ("try: g()\nexcept E as e: print(globals())", ""),
            ("def f():\n    global e\n    try: g()\n    except E as e: pass", ""),
            ("def f():\n    last = None\n    try: g()\n    except E as last: pass\n    return last", "last"),
            ("def f():\n    try: g()\n    except* E as e: pass", "e"),
            ("def f():\n    try: g()\n    except E as e: pass\n    return locals()", ""),
            ("def g():\n    class A:\n        z = e\ntry: h()\nexcept E as e: g()", ""),
            ("try: g()\nexcept E as e: pass\nprint(e)", "e"),
        ]);
    }

    #[test]
    fn test_variables_seen_without_their_name() {
        check_variables(&[
            ("def f():\n    x = 1\n    return '%(x)s' % locals()", ""),
            ("def f():\n    x = 1\n    def g(): return locals()", "x"),
            ("def f():\n    x = 1\n    return eval('x')", ""),
            ("def f():\n    x = 1\n    return eval('x', {})", "x"),
            ("def f(self, lang):\n    context = {'lang': lang}\n    return _('Hello')", ""),
            ("def f(self, lang):\n    context = {'lang': lang}\n    return str(LABEL)", ""),
            ("def f(self):\n    total = 1\n    return _('Hello')", "total"),
            ("def f(self):\n    user = 1\n    return self.env._('Hello')", "user"),
            ("def f():\n    T = int\n    def g(a: 'T'): pass", ""),
            ("def f():\n    x = 1\n    return eval('x', None)", ""),
            ("def f():\n    x = 1\n    return [eval('x') for i in z]", ""),
            ("def f():\n    x = 1\n    return lambda: eval('x')", "x"),
            ("def f():\n    T = int\n    def g[U: T](a: U): pass", ""),
            ("def f():\n    T = int\n    class A[U: T]: pass", ""),
            ("def f():\n    T = int\n    def g[T](a: T): pass", "T"),
            ("def f():\n    T = int\n    type X = list[T]", ""),
            ("import typing\ndef f():\n    T = int\n    return typing.cast('T', y)", ""),
            ("def f():\n    a = 1\n    def g(p: Literal['a']): pass", "a"),
            ("def eval(c): pass\ndef f():\n    x = 1\n    return eval(1)", "x"),
        ]);
    }

    #[test]
    fn test_ranges() {
        let text = "from a import b, c as d\nimport e.f\nclass A:\n    @x\n    def g(self):\n        from h import (\n            i,\n        )\n";
        let found = find(text, ImportsOf::File);
        let written: Vec<&str> = found.iter().map(|import| &text[import.range]).collect();
        assert_eq!(written, ["b", "c as d", "e.f", "i"]);
        let last = found.last().unwrap();
        assert!(text[last.statement.to_usize()..].starts_with("from h"));
        assert_eq!(last.definitions.iter().map(|start| &text[start.to_usize()..][..2]).collect::<Vec<_>>(), ["cl", "@x"]);
    }

    #[test]
    fn test_init_of_a_module() {
        let text = "from . import models\nimport sale.report\nfrom odoo.addons import sale\nfrom odoo.addons.sale.tools import x\nfrom odoo.addons.sale_stock import y\nfrom odoo import api, SUPERUSER_ID\nimport csv\ndef hook(env):\n    api.x()\n";
        let found: Vec<String> = find(text, ImportsOf::OdooModule("sale")).into_iter().map(|import| import.name).collect();
        assert_eq!(found, ["y", "SUPERUSER_ID", "csv"]);
    }

    #[test]
    fn test_variables_read_later() {
        check_variables(&[
            // `super()` reads the first parameter
            ("class A(B):\n    def f(self, other):\n        self = other\n        return super().f()", ""),
            ("class A(B):\n    def f(self, other):\n        self = other\n        return super(A, other).f()", "self"),
            ("class A(B):\n    def f(self, other):\n        other = 1\n        return super().f()", "other"),
            ("class A(B):\n    def f(self, other):\n        self = other\n        return lambda: super().f()", "self"),
            // a generator runs when it is asked
            ("names = (repr(e) for _ in z)\ntry: g()\nexcept E as e: print(list(names))", ""),
            // `nonlocal` of the name of a handler
            ("def f():\n    try: g()\n    except E as e: pass\n    def h():\n        nonlocal e\n        e = 1\n    h()\n    return e", "e"),
        ]);
    }

    #[test]
    fn test_places_of_variables() {
        let text = "class A:\n    @x\n    def g(self):\n        with a as b, (c := d) as e:\n            f: int = 1\n        def h():\n            i = j = 2\n";
        let parsed = ruff_python_parser::parse_module(text).unwrap();
        let found = unused_names(parsed.suite(), parsed.tokens(), text, Some(ImportsOf::File), true).variables;
        let written: Vec<&str> = found.iter().map(|variable| &text[variable.range]).collect();
        assert_eq!(written, ["b", "c", "e", "f", "i", "j"]);
        let around = |variable: &UnusedName| variable.definitions.iter().map(|start| &text[start.to_usize()..][..5]).collect::<Vec<_>>();
        assert_eq!(around(&found[0]), ["class", "@x\n  "]);
        assert_eq!(around(&found[5]), ["class", "@x\n  ", "def h"]);
        assert!(found.iter().all(|variable| variable.statement == variable.range.start()));
        assert!(unused_names(parsed.suite(), parsed.tokens(), text, Some(ImportsOf::File), false).variables.is_empty());
    }

    /// Compares with other tools: prints `code path line start end name` of each unused name below the folder `UNUSED_ROOT`,
    /// and the least time of `UNUSED_ROUNDS` rounds, without the variables and with them.
    #[test]
    #[ignore = "needs UNUSED_ROOT"]
    fn unused_names_of_a_folder() {
        fn walk(dir: &std::path::Path, files: &mut Vec<std::path::PathBuf>) {
            let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|entry| entry.path()).collect();
            entries.sort();
            for path in entries {
                if path.is_dir() && !path.is_symlink() && !path.ends_with(".git") && !path.ends_with("node_modules") {
                    walk(&path, files);
                } else if path.extension().is_some_and(|extension| extension == "py") {
                    files.push(path);
                }
            }
        }
        let mut files = vec![];
        walk(std::path::Path::new(&std::env::var("UNUSED_ROOT").unwrap()), &mut files);
        let rounds: usize = std::env::var("UNUSED_ROUNDS").map_or(1, |rounds| rounds.parse().unwrap());
        let mut totals = vec![[std::time::Duration::ZERO; 2]; rounds];
        for path in files.iter() {
            let Ok(text) = std::fs::read_to_string(path) else { continue };
            let Ok(parsed) = ruff_python_parser::parse_module(&text) else { continue };
            let module = path.parent().filter(|dir| dir.join("__manifest__.py").is_file()).and_then(|dir| dir.file_name()?.to_str());
            let of = match (path.ends_with("__init__.py"), module) {
                (false, _) => Some(ImportsOf::File),
                (true, module) => module.map(ImportsOf::OdooModule),
            };
            let mut found = UnusedNames::default();
            for (round, total) in totals.iter_mut().enumerate() {
                // each goes first in turn: the second finds the file in the cache of the processor
                for variables in [round % 2 == 1, round % 2 == 0] {
                    let start = std::time::Instant::now();
                    let names = unused_names(parsed.suite(), parsed.tokens(), &text, of, variables);
                    total[variables as usize] += start.elapsed();
                    if variables {
                        found = names;
                    }
                }
            }
            for (code, name) in found.imports.iter().map(|name| ("OLS02003", name)).chain(found.variables.iter().map(|name| ("OLS02004", name))) {
                let before = &text[..name.range.start().to_usize()];
                let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
                println!("UNUSED\t{code}\t{}\t{}\t{column}\t{}\t{}", path.display(), before.matches('\n').count() + 1,
                    column + text[name.range].chars().count(), name.name);
            }
        }
        let least = |variables: usize| totals.iter().map(|total| total[variables]).min().unwrap();
        println!("TIME\t{} files\timports {:?}\twith variables {:?}", files.len(), least(0), least(1));
    }
}
