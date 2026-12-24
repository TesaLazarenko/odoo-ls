//! The imports of a Python file whose name nothing in the file reads (`OLS02003`).
//!
//! The names and their scopes are those of [`PythonScopes`]; here is what it does not know: which statement imports a
//! name and where it stands, and the uses that are not written as a name (`__all__`, `locals()`, a doctest). Where it
//! is not known whether a name is used, nothing is reported.

use ruff_python_ast::token::{TokenKind, Tokens};
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{Alias, ExceptHandler, Expr, ExprCall, ExprContext, Stmt};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::features::ast_utils::AstUtils;
use crate::features::python_scopes::{PythonScopes, ScopeKind};
use crate::utils::HashSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnusedImport {
    /// `c`, `c as d` or `a.b` in the import
    pub range: TextRange,
    /// the name as the file would use it: the alias, else what is imported
    pub name: String,
    /// where the import statement starts
    pub statement: TextSize,
    /// where the functions and classes around it start, for the `noqa` above them
    pub definitions: Vec<TextSize>,
}

/// What kind of file the imports are of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportsOf<'a> {
    File,
    /// The `__init__.py` of the Odoo module of this name. An import of its own files loads them, whether or not the
    /// name is used, so only the names that come from elsewhere are looked at.
    OdooModule(&'a str),
}

/// The unused imports of a file, in the order of the text.
pub fn unused_imports(stmts: &[Stmt], tokens: &Tokens, text: &str, of: ImportsOf) -> Vec<UnusedImport> {
    let mut uses = Uses::default();
    uses.visit_body_with_docstring(stmts);
    let is_checked = |import: &&Import| !import.expected_to_fail && !import.is_reexport() && import.is_of_interest(of);
    if !uses.imports.iter().any(|import| is_checked(&import)) {
        return vec![];
    }
    let scopes = PythonScopes::names_of(stmts, text);
    let read = scopes.read_names(&uses.also_read, &uses.declared);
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
    let mut unused: Vec<UnusedImport> = uses.imports.iter()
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
        .map(|import| UnusedImport {
            range: import.alias.range(),
            name: import.alias.asname.as_ref().unwrap_or(&import.alias.name).to_string(),
            statement: import.statement,
            definitions: import.definitions.clone(),
        })
        .collect();
    if !unused.is_empty() {
        let commented = names_in_type_comments(tokens, text);
        unused.retain(|import| !commented.contains(import.name.split('.').next().unwrap_or_default()));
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
    definitions: Vec<TextSize>,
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
    definitions: Vec<TextSize>,
    expected_to_fail: bool,
}

impl<'a> Uses<'a> {
    fn add_imports(&mut self, names: &'a [Alias], from: Option<(u32, &'a str)>, statement: TextSize) {
        for alias in names.iter().filter(|alias| alias.name.as_str() != "*") {
            self.imports.push(Import {
                alias,
                is_module: from.is_none(),
                from,
                statement,
                definitions: self.definitions.clone(),
                expected_to_fail: self.expected_to_fail,
            });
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
        self.definitions.is_empty() && matches!(expr, Expr::Name(name) if name.id == "__all__")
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
                    // with their own namespace they do not see the names here
                    "eval" | "exec" => (arguments.len() == 1, arguments.len() == 1),
                    _ => (false, false),
                };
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
                self.definitions.push(def.start());
                self.visit_body_with_docstring(&def.body);
                self.definitions.pop();
                self.expected_to_fail = expected_to_fail;
            },
            Stmt::ClassDef(def) => {
                for decorator in def.decorator_list.iter() {
                    self.visit_decorator(decorator);
                }
                if let Some(arguments) = def.arguments.as_ref() {
                    self.visit_arguments(arguments);
                }
                self.definitions.push(def.start());
                self.visit_body_with_docstring(&def.body);
                self.definitions.pop();
            },
            Stmt::Try(statement) => {
                let handled = statement.handlers.iter().any(|ExceptHandler::ExceptHandler(handler)| AstUtils::catches_import_error(handler.type_.as_deref()));
                self.visit_expecting_failure(&statement.body, handled);
                for ExceptHandler::ExceptHandler(handler) in statement.handlers.iter() {
                    if let Some(type_) = handler.type_.as_ref() {
                        self.visit_expr(type_);
                    }
                    self.visit_expecting_failure(&handler.body, AstUtils::catches_import_error(handler.type_.as_deref()));
                }
                self.visit_body(&statement.orelse);
                self.visit_body(&statement.finalbody);
            },
            Stmt::With(statement) => {
                statement.items.iter().for_each(|item| self.visit_with_item(item));
                // `with suppress(ImportError):`
                let handled = statement.items.iter().any(|item| matches!(&item.context_expr, Expr::Call(call)
                    if last_name(&call.func) == Some("suppress") && call.arguments.args.iter().any(|type_| AstUtils::catches_import_error(Some(type_)))));
                self.visit_expecting_failure(&statement.body, handled);
            },
            Stmt::Global(global) => self.declared.extend(global.names.iter().map(|name| name.start())),
            Stmt::Nonlocal(nonlocal) => self.declared.extend(nonlocal.names.iter().map(|name| name.start())),
            _ => {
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

    fn find(text: &str, of: ImportsOf) -> Vec<UnusedImport> {
        let parsed = ruff_python_parser::parse_module(text).unwrap_or_else(|error| panic!("{error}: {text}"));
        unused_imports(parsed.suite(), parsed.tokens(), text, of)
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

    /// Compares with `ruff`: prints `path line start end name` of each unused import below the folder `UNUSED_ROOT`, and
    /// the time it took. See `docs/work/unused-imports/compare.py`.
    #[test]
    #[ignore = "needs UNUSED_ROOT"]
    fn unused_imports_of_a_folder() {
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
        let (mut total, mut most) = (std::time::Duration::ZERO, (std::time::Duration::ZERO, String::new()));
        for path in files.iter() {
            let Ok(text) = std::fs::read_to_string(path) else { continue };
            let Ok(parsed) = ruff_python_parser::parse_module(&text) else { continue };
            let module = path.parent().filter(|dir| dir.join("__manifest__.py").is_file()).and_then(|dir| dir.file_name()?.to_str());
            let of = match (path.ends_with("__init__.py"), module) {
                (false, _) => ImportsOf::File,
                (true, Some(module)) => ImportsOf::OdooModule(module),
                (true, None) => continue,
            };
            let start = std::time::Instant::now();
            let found = unused_imports(parsed.suite(), parsed.tokens(), &text, of);
            let took = start.elapsed();
            total += took;
            if took > most.0 {
                most = (took, path.display().to_string());
            }
            for import in found {
                let before = &text[..import.range.start().to_usize()];
                let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
                println!("UNUSED\t{}\t{}\t{column}\t{}\t{}", path.display(), before.matches('\n').count() + 1,
                    column + text[import.range].chars().count(), import.name);
            }
        }
        println!("TIME\t{} files\t{total:?}\tmost {:?} {}", files.len(), most.0, most.1);
    }
}
