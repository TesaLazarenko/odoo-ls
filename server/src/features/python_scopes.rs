//! The names of a Python file and the scope that binds each of them, as the compiler sees them: what is assigned
//! anywhere in a function is a local of it everywhere in it. Nothing is evaluated.

use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{
    Alias, Comprehension, ExceptHandler, Expr, ExprContext, ExprStringLiteral, Parameters, Pattern, Stmt, StringFlags, StringLiteral, TypeParam, TypeParams,
};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::features::ast_utils::AstUtils;
use crate::utils::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeKind {
    Module,
    Class,
    /// a `def` or a `lambda`
    Function,
    Comprehension,
    /// the type parameters of a `def`, a `class` or a `type`
    TypeParams,
    /// an `except ... as name`: the name is deleted at its end. It binds nothing else
    Handler,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameKind {
    /// a use, an assignment, a `def`, ...
    Plain,
    Parameter {
        /// whether a call can name it
        keyword: bool,
    },
    /// `from m import name`: also the name of what is imported
    ImportFrom,
    /// `import name`
    Import,
    /// the first name of `import name.other`
    ImportDotted,
    /// `as name` of an import
    ImportAlias,
    /// an element of `__all__`
    All,
    /// A parameter named in a route of an HTTP controller (`@http.route('/thing/<int:name>')`).
    Route,
}

impl NameKind {
    /// Whether the name is also that of what is imported.
    pub fn is_unaliased_import(self) -> bool {
        matches!(self, NameKind::ImportFrom | NameKind::Import | NameKind::ImportDotted)
    }
}

#[derive(Clone, Debug)]
pub struct Occurrence {
    pub name: String,
    pub range: TextRange,
    pub kind: NameKind,
    pub binds: bool,
    /// where the name is written
    scope: usize,
}

#[derive(Debug)]
struct Scope {
    kind: ScopeKind,
    parent: Option<usize>,
    /// the name of the `def` or `class`
    owner: Option<TextRange>,
    bound: HashSet<String>,
    globals: HashSet<String>,
    nonlocals: HashSet<String>,
}

#[derive(Debug)]
pub struct PythonScopes {
    scopes: Vec<Scope>,
    occurrences: Vec<Occurrence>,
    starts: HashMap<TextSize, usize>,
    /// the annotations written as strings
    string_annotations: Vec<StringLiteral>,
    /// whether the file has a `from m import *`
    star_import: bool,
}

impl PythonScopes {
    pub const MODULE: usize = 0;

    pub fn new(stmts: &[Stmt], text: &str) -> Self {
        Self::built(Builder::new(text, None), stmts)
    }

    fn built(mut builder: Builder, stmts: &[Stmt]) -> Self {
        for stmt in stmts {
            builder.visit_stmt(stmt);
        }
        let Builder { scopes, occurrences, string_annotations, star_import, .. } = builder;
        let starts = occurrences.iter().enumerate().map(|(index, occurrence)| (occurrence.range.start(), index)).collect();
        Self { scopes, occurrences, starts, string_annotations, star_import }
    }

    /// The expression of the annotation written as a string at `offset`. Only what stands there is read.
    pub fn string_annotation_at(stmts: &[Stmt], text: &str, offset: TextSize) -> Option<Expr> {
        let scopes = Self::built(Builder::new(text, Some(offset)), stmts);
        // the innermost one: `"Optional['Thing']"`
        scopes.string_annotations(text).filter(|expr| expr.range().contains_inclusive(offset)).last()
    }

    /// The names of `text`, also when it has syntax errors.
    pub fn of_text(text: &str) -> Self {
        let parsed = ruff_python_parser::parse_unchecked_source(text, ruff_python_ast::PySourceType::Python);
        Self::new(&parsed.syntax().body, text)
    }

    /// The name written at `start`.
    pub fn at(&self, start: TextSize) -> Option<&Occurrence> {
        self.starts.get(&start).map(|&index| &self.occurrences[index])
    }

    /// The scope that binds the name. `None` for a name that nothing of the file binds (a builtin, a star import).
    pub fn binding(&self, occurrence: &Occurrence) -> Option<usize> {
        let name = occurrence.name.as_str();
        let mut current = occurrence.scope;
        // the names of a class are those of its own body
        let mut sees_class = true;
        loop {
            let scope = &self.scopes[current];
            if scope.globals.contains(name) {
                return Some(Self::MODULE);
            }
            if scope.bound.contains(name) && !scope.nonlocals.contains(name) && (scope.kind != ScopeKind::Class || sees_class) {
                return Some(current);
            }
            sees_class &= matches!(scope.kind, ScopeKind::TypeParams | ScopeKind::Handler);
            current = scope.parent?;
        }
    }

    /// A name of the file written in a function (`global name`): where the file itself binds it.
    pub fn declaration_of_global(&self, occurrence: &Occurrence) -> Option<TextRange> {
        if occurrence.scope == Self::MODULE || self.binding(occurrence) != Some(Self::MODULE) {
            return None;
        }
        self.occurrences.iter()
            .find(|other| other.scope == Self::MODULE && other.binds && other.name == occurrence.name && !other.kind.is_unaliased_import())
            .map(|other| other.range)
    }

    /// Whether the name is read in the body of the class that binds it: until it is bound there, it is that of outside.
    /// An import of the body before it has bound it (`from .b import cal`, then `cal = staticmethod(cal)`).
    pub fn is_read_in_class(&self, occurrence: &Occurrence) -> bool {
        let mut body = occurrence.scope;
        while self.scopes[body].kind == ScopeKind::Handler && let Some(parent) = self.scopes[body].parent {
            body = parent;
        }
        !occurrence.binds && self.scopes[body].kind == ScopeKind::Class && self.binding(occurrence) == Some(body)
            && !self.bound_to(body, &occurrence.name).any(|other| other.binds
                && matches!(other.kind, NameKind::ImportFrom | NameKind::Import | NameKind::ImportAlias)
                && other.range.end() <= occurrence.range.start())
    }

    /// Whether a name the file binds may be one of a `from m import *` too.
    pub fn may_be_star_imported(&self, scope: usize, name: &str) -> bool {
        scope == Self::MODULE && self.star_import && !name.starts_with('_')
    }

    /// The expressions of the annotations written as strings, where they are in `text`.
    pub fn string_annotations<'s>(&'s self, text: &'s str) -> impl Iterator<Item = Expr> + 's {
        self.string_annotations.iter().filter_map(move |literal| ruff_python_parser::parse_string_annotation(text, literal).ok().map(|parsed| parsed.into_expr()))
    }

    pub fn kind(&self, scope: usize) -> ScopeKind {
        self.scopes[scope].kind
    }

    /// The name of the `def` or `class` the scope is the body of.
    pub fn owner(&self, scope: usize) -> Option<TextRange> {
        self.scopes[scope].owner
    }

    /// The body of the `def` or `class` whose name is at `name`.
    pub fn body_of(&self, name: TextRange) -> Option<usize> {
        self.scopes.iter().position(|scope| scope.owner == Some(name))
    }

    /// The name of the `def` or `class` `name` in `range`.
    pub fn definition_in(&self, name: &str, range: TextRange) -> Option<TextRange> {
        self.occurrences.iter()
            .filter(|occurrence| occurrence.binds && occurrence.name == name && range.contains_range(occurrence.range))
            .map(|occurrence| occurrence.range)
            .min_by_key(|range| range.start())
    }

    /// The first parameter of the function.
    pub fn first_parameter(&self, scope: usize) -> Option<TextRange> {
        self.occurrences.iter().filter(|occurrence| occurrence.scope == scope && matches!(occurrence.kind, NameKind::Parameter { .. }))
            .map(|occurrence| occurrence.range).min_by_key(|range| range.start())
    }

    /// The class the `def` of the scope is a method of.
    pub fn class_of_method(&self, scope: usize) -> Option<usize> {
        let mut parent = self.scopes[scope].parent?;
        while matches!(self.scopes[parent].kind, ScopeKind::TypeParams | ScopeKind::Handler) {
            parent = self.scopes[parent].parent?;
        }
        (self.scopes[parent].kind == ScopeKind::Class).then_some(parent)
    }

    /// The occurrences of `name` that `scope` binds.
    pub fn bound_to(&self, scope: usize, name: &str) -> impl Iterator<Item = &Occurrence> {
        self.occurrences.iter().filter(move |occurrence| occurrence.name == name && self.binding(occurrence) == Some(scope))
    }

    /// The names `name` given by `as` in the imports of the file, with the scope that binds each.
    pub fn aliases(&self, name: &str) -> impl Iterator<Item = (TextRange, usize)> {
        self.occurrences.iter().filter(move |occurrence| occurrence.kind == NameKind::ImportAlias && occurrence.name == name)
            .filter_map(|occurrence| Some((occurrence.range, self.binding(occurrence)?)))
    }

    /// Where `scope` binds `name`, other than by an unaliased import.
    pub fn binding_of(&self, scope: usize, name: &str) -> Option<&Occurrence> {
        self.bound_to(scope, name).find(|occurrence| occurrence.binds && !occurrence.kind.is_unaliased_import())
    }

    /// The scope of the first binding of `name` inside `range` (the declaration of a symbol).
    pub fn declaration_scope(&self, name: &str, range: TextRange) -> Option<usize> {
        let start = self.definition_in(name, range)?.start();
        self.binding(self.at(start)?)
    }
}

struct Builder<'t> {
    text: &'t str,
    /// what is not there is passed over
    only: Option<TextSize>,
    scopes: Vec<Scope>,
    occurrences: Vec<Occurrence>,
    current: usize,
    in_annotation: bool,
    string_annotations: Vec<StringLiteral>,
    star_import: bool,
}

impl<'t> Builder<'t> {
    fn new(text: &'t str, only: Option<TextSize>) -> Self {
        let mut builder = Builder {
            text,
            only,
            scopes: vec![],
            occurrences: vec![],
            current: 0,
            in_annotation: false,
            string_annotations: vec![],
            star_import: false,
        };
        builder.push(ScopeKind::Module, None);
        builder
    }
}

impl Builder<'_> {
    fn passes_over(&self, range: TextRange) -> bool {
        self.only.is_some_and(|offset| !range.contains_inclusive(offset))
    }

    /// A new scope in the current one, that becomes the current one. Gives the previous one back.
    fn push(&mut self, kind: ScopeKind, owner: Option<TextRange>) -> usize {
        let previous = self.current;
        self.scopes.push(Scope {
            kind,
            parent: (!self.scopes.is_empty()).then_some(previous),
            owner,
            bound: HashSet::default(),
            globals: HashSet::default(),
            nonlocals: HashSet::default(),
        });
        self.current = self.scopes.len() - 1;
        previous
    }

    fn add(&mut self, name: &str, range: TextRange, kind: NameKind, binds: bool) {
        let scope = self.current;
        if binds {
            let mut binding = scope;
            while self.scopes[binding].kind == ScopeKind::Handler && !self.scopes[binding].bound.contains(name) && let Some(parent) = self.scopes[binding].parent {
                binding = parent;
            }
            self.scopes[binding].bound.insert(name.to_string());
        }
        self.occurrences.push(Occurrence { name: name.to_string(), range, kind, binds, scope });
    }

    fn visit_all(&mut self, value: &Expr) {
        match value {
            Expr::List(ruff_python_ast::ExprList { elts, .. }) | Expr::Tuple(ruff_python_ast::ExprTuple { elts, .. }) => {
                for elt in elts {
                    self.add_all_element(elt);
                }
            },
            // `['a'] + ['b'] + module.__all__`
            Expr::BinOp(operation) if operation.op == ruff_python_ast::Operator::Add => {
                self.visit_all(&operation.left);
                self.visit_all(&operation.right);
            },
            _ => {},
        }
    }

    fn add_all_element(&mut self, elt: &Expr) {
        if let Expr::StringLiteral(string) = elt
            && let [part] = string.value.as_slice() {
                let inner = part.range().add_start(part.flags.opener_len()).sub_end(part.flags.closer_len());
                if self.text.get(inner.start().to_usize()..inner.end().to_usize()) == Some(&*part.value) {
                    self.add(&part.value, inner, NameKind::All, false);
                }
            }
    }

    /// The parameters of the current function that the routes of its decorator name.
    fn visit_routes(&mut self, decorator: &Expr) {
        let Expr::Call(call) = decorator else { return };
        let is_route = match call.func.as_ref() {
            Expr::Name(name) => name.id == "route",
            Expr::Attribute(attribute) => attribute.attr.as_str() == "route",
            _ => false,
        };
        if !is_route {
            return;
        }
        let routes = call.arguments.find_argument_value("route", 0);
        let strings: Vec<&ExprStringLiteral> = match routes {
            Some(Expr::StringLiteral(route)) => vec![route],
            Some(Expr::List(list)) => list.elts.iter().filter_map(Expr::as_string_literal_expr).collect(),
            Some(Expr::Tuple(tuple)) => tuple.elts.iter().filter_map(Expr::as_string_literal_expr).collect(),
            _ => vec![],
        };
        for string in strings {
            let route = string.value.to_str();
            for (open, _) in route.match_indices('<') {
                let Some(close) = route[open..].find('>').map(|close| open + close) else { break };
                // `<name>`, `<converter:name>`, `<model("res.partner"):name>`
                let start = route[open + 1..close].rfind(':').map_or(open + 1, |colon| open + 1 + colon + 1);
                let name = &route[start..close];
                if self.scopes[self.current].bound.contains(name) && let Some(range) = AstUtils::range_in_file(string, start, close) {
                    self.add(name, range, NameKind::Route, false);
                }
            }
        }
    }

    /// The names of an annotation written as a string.
    fn visit_string_annotation(&mut self, literal: &StringLiteral) {
        let Ok(parsed) = ruff_python_parser::parse_string_annotation(self.text, literal) else { return };
        let expr = parsed.into_expr();
        self.string_annotations.push(literal.clone());
        self.visit_expr(&expr);
    }

    fn visit_in_annotation(&mut self, expr: &Expr, in_annotation: bool) {
        let previous = std::mem::replace(&mut self.in_annotation, in_annotation);
        self.visit_expr(expr);
        self.in_annotation = previous;
    }

    fn visit_defaults(&mut self, parameters: &Parameters) {
        for default in parameters.iter().filter_map(|parameter| parameter.default()) {
            self.visit_in_annotation(default, false);
        }
    }

    fn visit_parameter_annotations(&mut self, parameters: &Parameters) {
        for annotation in parameters.iter().filter_map(|parameter| parameter.annotation()) {
            self.visit_in_annotation(annotation, true);
        }
    }

    fn bind_parameters(&mut self, parameters: &Parameters) {
        let names = parameters.posonlyargs.iter().map(|p| (&p.parameter.name, false))
            .chain(parameters.args.iter().chain(parameters.kwonlyargs.iter()).map(|p| (&p.parameter.name, true)))
            .chain(parameters.vararg.iter().chain(parameters.kwarg.iter()).map(|p| (&p.name, false)));
        for (name, keyword) in names {
            self.add(&name.id, name.range(), NameKind::Parameter { keyword }, true);
        }
    }

    /// The scope of the type parameters, if any: the previous scope to come back to.
    fn push_type_params(&mut self, type_params: Option<&TypeParams>) -> Option<usize> {
        let type_params = type_params?;
        let previous = self.push(ScopeKind::TypeParams, None);
        for type_param in type_params.type_params.iter() {
            let (name, exprs) = match type_param {
                TypeParam::TypeVar(t) => (&t.name, vec![t.bound.as_deref(), t.default.as_deref()]),
                TypeParam::ParamSpec(t) => (&t.name, vec![t.default.as_deref()]),
                TypeParam::TypeVarTuple(t) => (&t.name, vec![t.default.as_deref()]),
            };
            self.add(&name.id, name.range(), NameKind::Plain, true);
            for expr in exprs.into_iter().flatten() {
                self.visit_in_annotation(expr, true);
            }
        }
        Some(previous)
    }

    fn visit_generators(&mut self, generators: &[Comprehension], elements: &[&Expr]) {
        if let Some(first) = generators.first() {
            self.visit_expr(&first.iter);
        }
        let previous = self.push(ScopeKind::Comprehension, None);
        for (index, generator) in generators.iter().enumerate() {
            if index > 0 {
                self.visit_expr(&generator.iter);
            }
            self.visit_expr(&generator.target);
            for condition in generator.ifs.iter() {
                self.visit_expr(condition);
            }
        }
        for element in elements {
            self.visit_expr(element);
        }
        self.current = previous;
    }

    /// The scope of the statements here.
    fn body(&self) -> usize {
        let mut body = self.current;
        while self.scopes[body].kind == ScopeKind::Handler && let Some(parent) = self.scopes[body].parent {
            body = parent;
        }
        body
    }

    fn is_all(&self, expr: &Expr) -> bool {
        self.body() == PythonScopes::MODULE && matches!(expr, Expr::Name(name) if name.id == "__all__")
    }
}

impl<'a> Visitor<'a> for Builder<'_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if self.passes_over(stmt.range()) {
            return;
        }
        match stmt {
            Stmt::FunctionDef(def) => {
                for decorator in def.decorator_list.iter() {
                    self.visit_decorator(decorator);
                }
                self.add(&def.name.id, def.name.range(), NameKind::Plain, true);
                self.visit_defaults(&def.parameters);
                let outside = self.push_type_params(def.type_params.as_deref());
                self.visit_parameter_annotations(&def.parameters);
                if let Some(returns) = def.returns.as_ref() {
                    self.visit_in_annotation(returns, true);
                }
                let previous = self.push(ScopeKind::Function, Some(def.name.range()));
                self.bind_parameters(&def.parameters);
                for decorator in def.decorator_list.iter() {
                    self.visit_routes(&decorator.expression);
                }
                self.visit_body(&def.body);
                self.current = outside.unwrap_or(previous);
            },
            Stmt::ClassDef(def) => {
                for decorator in def.decorator_list.iter() {
                    self.visit_decorator(decorator);
                }
                self.add(&def.name.id, def.name.range(), NameKind::Plain, true);
                let outside = self.push_type_params(def.type_params.as_deref());
                if let Some(arguments) = def.arguments.as_ref() {
                    // a generic base names types: its strings are forward references (`Base["Thing"]`)
                    for base in arguments.args.iter() {
                        self.visit_in_annotation(base, base.is_subscript_expr());
                    }
                    for keyword in arguments.keywords.iter() {
                        self.visit_in_annotation(&keyword.value, false);
                    }
                }
                let previous = self.push(ScopeKind::Class, Some(def.name.range()));
                self.visit_body(&def.body);
                self.current = outside.unwrap_or(previous);
            },
            Stmt::TypeAlias(alias) => {
                self.visit_expr(&alias.name);
                let outside = self.push_type_params(alias.type_params.as_deref());
                self.visit_in_annotation(&alias.value, true);
                if let Some(outside) = outside {
                    self.current = outside;
                }
            },
            Stmt::Global(global) => {
                for name in global.names.iter() {
                    let scope = self.body();
                    self.scopes[scope].globals.insert(name.id.to_string());
                    self.scopes[PythonScopes::MODULE].bound.insert(name.id.to_string());
                    self.add(&name.id, name.range(), NameKind::Plain, false);
                }
            },
            Stmt::Nonlocal(nonlocal) => {
                for name in nonlocal.names.iter() {
                    let scope = self.body();
                    self.scopes[scope].nonlocals.insert(name.id.to_string());
                    self.add(&name.id, name.range(), NameKind::Plain, false);
                }
            },
            Stmt::Import(import) => {
                for alias in import.names.iter() {
                    if let Some(asname) = alias.asname.as_ref() {
                        self.add(&asname.id, asname.range(), NameKind::ImportAlias, true);
                        continue;
                    }
                    let first = alias.name.id.split('.').next().unwrap_or_default().to_string();
                    let kind = if first.len() == alias.name.id.len() { NameKind::Import } else { NameKind::ImportDotted };
                    self.add(&first, TextRange::at(alias.name.start(), TextSize::of(first.as_str())), kind, true);
                }
            },
            Stmt::ImportFrom(import) => {
                for Alias { name, asname, .. } in import.names.iter() {
                    match asname {
                        Some(asname) => self.add(&asname.id, asname.range(), NameKind::ImportAlias, true),
                        None if name.id == "*" => self.star_import = true,
                        None => self.add(&name.id, name.range(), NameKind::ImportFrom, true),
                    }
                }
            },
            // `Things: TypeAlias = "Thing | None"`
            Stmt::AnnAssign(assign) if let Some(value) = assign.value.as_ref()
                && matches!(assign.annotation.as_ref(), Expr::Name(name) if name.id == "TypeAlias")
                    | matches!(assign.annotation.as_ref(), Expr::Attribute(attribute) if attribute.attr.as_str() == "TypeAlias") => {
                        self.visit_expr(&assign.annotation);
                        self.visit_expr(&assign.target);
                        self.visit_in_annotation(value, true);
                    },
            _ => {
                match stmt {
                    Stmt::Assign(assign) if assign.targets.iter().any(|target| self.is_all(target)) => self.visit_all(&assign.value),
                    Stmt::AnnAssign(assign) if self.is_all(&assign.target) => {
                        if let Some(value) = assign.value.as_ref() {
                            self.visit_all(value);
                        }
                    },
                    Stmt::AugAssign(assign) if self.is_all(&assign.target) => self.visit_all(&assign.value),
                    Stmt::Expr(expr) if let Expr::Call(call) = expr.value.as_ref()
                        && let Expr::Attribute(attribute) = call.func.as_ref()
                        && self.is_all(&attribute.value) => {
                            for argument in call.arguments.args.iter() {
                                match attribute.attr.as_str() {
                                    "extend" => self.visit_all(argument),
                                    "append" | "remove" => self.add_all_element(argument),
                                    _ => {},
                                }
                            }
                        },
                    _ => {},
                }
                visitor::walk_stmt(self, stmt);
            },
        }
    }

    fn visit_annotation(&mut self, expr: &'a Expr) {
        self.visit_in_annotation(expr, true);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if self.passes_over(expr.range()) {
            return;
        }
        match expr {
            Expr::Name(name) => self.add(&name.id, name.range(), NameKind::Plain, !matches!(name.ctx, ExprContext::Load)),
            Expr::Named(named) => {
                self.visit_expr(&named.value);
                // bound outside the comprehensions
                let previous = self.current;
                while self.scopes[self.current].kind == ScopeKind::Comprehension && let Some(parent) = self.scopes[self.current].parent {
                    self.current = parent;
                }
                self.visit_expr(&named.target);
                self.current = previous;
            },
            Expr::Lambda(lambda) => {
                if let Some(parameters) = lambda.parameters.as_ref() {
                    self.visit_defaults(parameters);
                }
                let previous = self.push(ScopeKind::Function, None);
                if let Some(parameters) = lambda.parameters.as_ref() {
                    self.bind_parameters(parameters);
                }
                self.visit_in_annotation(&lambda.body, false);
                self.current = previous;
            },
            Expr::ListComp(comp) => self.visit_generators(&comp.generators, &[&comp.elt]),
            Expr::SetComp(comp) => self.visit_generators(&comp.generators, &[&comp.elt]),
            Expr::Generator(comp) => self.visit_generators(&comp.generators, &[&comp.elt]),
            Expr::DictComp(comp) => {
                let elements: Vec<&Expr> = comp.key.as_deref().into_iter().chain(std::iter::once(comp.value.as_ref())).collect();
                self.visit_generators(&comp.generators, &elements);
            },
            Expr::StringLiteral(string) if self.in_annotation => {
                if let [literal] = string.value.as_slice() {
                    self.visit_string_annotation(literal);
                }
            },
            Expr::Subscript(subscript) => {
                let name = match subscript.value.as_ref() {
                    Expr::Name(name) => name.id.as_str(),
                    Expr::Attribute(attribute) => attribute.attr.as_str(),
                    _ => "",
                };
                self.visit_expr(&subscript.value);
                if !self.in_annotation {
                    // a type alias: `Things = Union['Thing', None]`
                    return self.visit_in_annotation(&subscript.slice, matches!(name, "Union" | "Optional" | "ClassVar"));
                }
                match (name, subscript.slice.as_ref()) {
                    ("Literal", slice) => self.visit_in_annotation(slice, false),
                    ("Annotated", Expr::Tuple(tuple)) => {
                        for (index, elt) in tuple.elts.iter().enumerate() {
                            self.visit_in_annotation(elt, index == 0);
                        }
                    },
                    (_, slice) => self.visit_expr(slice),
                }
            },
            Expr::Call(call) => {
                self.visit_in_annotation(&call.func, false);
                let is_cast = match call.func.as_ref() {
                    Expr::Name(name) => name.id == "cast",
                    Expr::Attribute(attribute) => attribute.attr.as_str() == "cast" && matches!(attribute.value.as_ref(), Expr::Name(name) if matches!(name.id.as_str(), "typing" | "t")),
                    _ => false,
                };
                // `TypeVar('T', 'A', bound='B')`, `NewType('N', 'A')`
                let is_declaration = match call.func.as_ref() {
                    Expr::Name(name) => matches!(name.id.as_str(), "TypeVar" | "NewType"),
                    Expr::Attribute(attribute) => matches!(attribute.attr.as_str(), "TypeVar" | "NewType"),
                    _ => false,
                };
                for (index, argument) in call.arguments.args.iter().enumerate() {
                    self.visit_in_annotation(argument, (is_cast && index == 0) || (is_declaration && index > 0));
                }
                for keyword in call.arguments.keywords.iter() {
                    let is_type = is_declaration && keyword.arg.as_ref().is_some_and(|arg| matches!(arg.as_str(), "bound" | "default" | "tp"));
                    self.visit_in_annotation(&keyword.value, is_type);
                }
            },
            _ => visitor::walk_expr(self, expr),
        }
    }

    fn visit_except_handler(&mut self, except_handler: &'a ExceptHandler) {
        let ExceptHandler::ExceptHandler(handler) = except_handler;
        let Some(name) = handler.name.as_ref() else {
            visitor::walk_except_handler(self, except_handler);
            return;
        };
        if let Some(type_) = handler.type_.as_ref() {
            self.visit_expr(type_);
        }
        let body = self.body();
        let previous = self.current;
        if !self.scopes[body].globals.contains(name.id.as_str()) && !self.scopes[body].nonlocals.contains(name.id.as_str()) {
            self.push(ScopeKind::Handler, None);
            let scope = self.current;
            self.scopes[scope].bound.insert(name.id.to_string());
        }
        self.add(&name.id, name.range(), NameKind::Plain, true);
        self.visit_body(&handler.body);
        self.current = previous;
    }

    fn visit_pattern(&mut self, pattern: &'a Pattern) {
        let name = match pattern {
            Pattern::MatchMapping(mapping) => mapping.rest.as_ref(),
            Pattern::MatchStar(star) => star.name.as_ref(),
            Pattern::MatchAs(as_pattern) => as_pattern.name.as_ref(),
            _ => None,
        };
        if let Some(name) = name {
            self.add(&name.id, name.range(), NameKind::Plain, true);
        }
        visitor::walk_pattern(self, pattern);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The occurrences of the name at the `nth` `needle`, as `line:column`.
    fn same(text: &str, needle: &str, nth: usize) -> Vec<String> {
        let scopes = PythonScopes::of_text(text);
        let start = text.match_indices(needle).nth(nth).unwrap().0;
        let occurrence = scopes.at(TextSize::new(start as u32)).unwrap();
        let name = occurrence.name.clone();
        let Some(scope) = scopes.binding(occurrence) else { return vec![] };
        let mut found: Vec<String> = scopes.bound_to(scope, &name).map(|o| {
            let before = &text[..o.range.start().to_usize()];
            format!("{}:{}", before.matches('\n').count() + 1, o.range.start().to_usize() - before.rfind('\n').map_or(0, |i| i + 1))
        }).collect();
        found.sort_by_key(|s| s.split(':').map(|n| n.parse::<usize>().unwrap()).collect::<Vec<_>>());
        found
    }

    #[test]
    fn test_locals() {
        let text = "x = 0\ndef f(a, b=x):\n    x = a\n    x = [x for x in x if a]\n    def g():\n        nonlocal x\n        x += 1\n    return lambda a: (a, x)\nprint(x)\n";
        assert_eq!(same(text, "x", 0), ["1:0", "2:11", "9:6"]);
        assert_eq!(same(text, "x = a", 0), ["3:4", "4:4", "4:20", "6:17", "7:8", "8:25"]);
        assert_eq!(same(text, "x for", 0), ["4:9", "4:15"]);
        assert_eq!(same(text, "a, b", 0), ["2:6", "3:8", "4:25"]);
        assert_eq!(same(text, "a: (", 0), ["8:18", "8:22"]);
    }

    #[test]
    fn test_classes_and_globals() {
        let text = "y = 1\nclass C:\n    y = y\n    z = [y for _ in y]\n    def m(self, p: 'C') -> \"list[C]\":\n        global y\n        y = 2\n        return y\n";
        assert_eq!(same(text, "y", 0), ["1:0", "4:9", "6:15", "7:8", "8:15"]);
        assert_eq!(same(text, "y = y", 0), ["3:4", "3:8", "4:20"]);
        assert_eq!(same(text, "C:", 0), ["2:6", "5:20", "5:33"]);
    }

    #[test]
    fn test_other_bindings() {
        let text = "def f(v, *r, **k):\n    try:\n        import os.path\n    except E as e:\n        e\n    with o as w: w\n    match v:\n        case {'a': p, **q}: p, q\n        case [s, *t] as u: s, t, u\n    if any((n := i) for i in r): n\n    del w\n    for j in k: j\n";
        for (needle, expected) in [("e:", vec!["4:16", "5:8"]), ("w:", vec!["6:14", "6:17", "11:8"]), ("p,", vec!["8:19", "8:28"]), ("q}", vec!["8:24", "8:31"]),
            ("t]", vec!["9:18", "9:30"]), ("u:", vec!["9:24", "9:33"]), ("n :=", vec!["10:12", "10:33"]), ("i)", vec!["10:17", "10:24"]), ("j in", vec!["12:8", "12:16"])] {
            assert_eq!(same(text, needle, 0), expected, "{needle}");
        }
        let scopes = PythonScopes::of_text(text);
        assert_eq!(scopes.at(TextSize::new(text.find("os.path").unwrap() as u32)).unwrap().kind, NameKind::ImportDotted);
        // a builtin
        assert_eq!(scopes.binding(scopes.at(TextSize::new(text.find("any").unwrap() as u32)).unwrap()), None);
    }

    #[test]
    fn test_handlers() {
        let text = "def f():\n    e = 1\n    try:\n        e\n    except A as e:\n        x = e\n        def g(): return e, x\n    except B as e:\n        e = 2\n    return e, x\n";
        assert_eq!(same(text, "e = 1", 0), ["2:4", "4:8", "10:11"]);
        assert_eq!(same(text, "e:", 0), ["5:16", "6:12", "7:24"]);
        assert_eq!(same(text, "e:", 1), ["8:16", "9:8"]);
        assert_eq!(same(text, "x = e", 0), ["6:8", "7:27", "10:14"]);
        let text = "def f():\n    global e\n    try: pass\n    except A as e: e\ne\n";
        assert_eq!(same(text, "e\n", 1), ["2:11", "4:16", "4:19", "5:0"]);
    }

    #[test]
    fn test_type_params_and_all() {
        let text = "__all__ = ['A', \"B\"]\n__all__ += ['f']\nclass A[T]:\n    def f[U](self, x: T, y: 'U', z=A) -> 'T': ...\ntype B[V] = dict[V, 'A']\ndef f(x: Literal['A'], y: Annotated['A', 'B'], z=cast('A', 'B')): ...\n";
        assert_eq!(same(text, "T]", 0), ["3:8", "4:22", "4:42"]);
        assert_eq!(same(text, "U]", 0), ["4:10", "4:29"]);
        assert_eq!(same(text, "V]", 0), ["5:7", "5:17"]);
        assert_eq!(same(text, "A[", 0), ["1:12", "3:6", "4:35", "5:21", "6:37", "6:55"]);
        assert_eq!(same(text, "B[", 0), ["1:17", "5:5"]);
        assert_eq!(same(text, "f(x", 0), ["2:13", "6:4"]);
    }
}
