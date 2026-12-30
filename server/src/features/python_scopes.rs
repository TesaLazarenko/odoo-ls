//! The names of a Python file and the scope that binds each of them, as the compiler sees them: what is assigned
//! anywhere in a function is a local of it everywhere in it. Nothing is evaluated.

use std::sync::Arc;

use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{
    Alias, Comprehension, ExceptHandler, Expr, ExprContext, ExprStringLiteral, Parameters, Pattern, Stmt, StringFlags, TypeParam, TypeParams,
};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::features::ast_utils::{AstUtils, ParsedStringAnnotation};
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
    /// the attribute of an `Attribute` expression in an annotation: it names a member, not a variable
    attribute: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypingSpecialForm {
    Literal,
    Annotated,
    Union,
    Optional,
    ClassVar,
}

impl TypingSpecialForm {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "Literal" => Some(Self::Literal),
            "Annotated" => Some(Self::Annotated),
            "Union" => Some(Self::Union),
            "Optional" => Some(Self::Optional),
            "ClassVar" => Some(Self::ClassVar),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TypingBinding {
    /// `typing.cast` / `typing_extensions.cast`, directly or through an import or a simple assignment
    Cast,
    /// `cast` imported from another module, or a star-import fallback: compatible re-export, not definite
    CompatCast,
    /// the `typing` / `typing_extensions` module, directly or through an import or a simple assignment
    Module,
    /// a special form of `typing` / `typing_extensions` (`Literal`, `Annotated`, ...), directly or through an alias
    SpecialForm(TypingSpecialForm),
    /// `TYPE_CHECKING` from `typing`/`typing_extensions` or a compatible re-export
    TypeChecking,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TypingResolution {
    Binding(TypingBinding),
    /// a binding of the scope that is not a typing alias
    Shadowed,
    /// an import of a module that is not `typing`: an attribute of it may be resolved by evaluation
    ImportedModule,
    /// nothing of the file binds the name
    Unknown,
}

#[derive(Clone, Debug, Default)]
struct ModuleTypingState {
    typing_bindings: HashMap<String, TypingBinding>,
    bound: HashSet<String>,
    non_typing_modules: HashSet<String>,
    star_import: bool,
}

#[derive(Debug)]
struct Scope {
    kind: ScopeKind,
    parent: Option<usize>,
    /// the name of the `def` or `class`
    owner: Option<TextRange>,
    /// every name the scope binds, in any branch: `bound` forgets those of a branch that does not run
    /// (`if TYPE_CHECKING:`), which are still names of the scope
    names: HashSet<String>,
    bound: HashSet<String>,
    /// names whose only binding here is a module/class annotation without a value: they are declarations of
    /// this scope for symbols, but do not assign a runtime value (so they do not shadow outer typing state)
    annotation_only: HashSet<String>,
    globals: HashSet<String>,
    nonlocals: HashSet<String>,
    /// the names this scope binds to `typing.cast`, a typing module or a typing special form
    typing_bindings: HashMap<String, TypingBinding>,
    /// names bound by an `import` of a module that is not a typing module
    non_typing_modules: HashSet<String>,
    /// whether a `from m import *` has run in this (module) scope at this point
    star_import: bool,
    /// names a function binds anywhere (assigned, `def`, parameter, import): they shadow outer names everywhere
    prospective_bindings: HashSet<String>,
    /// the names of `except ... as name` in a function. Each has the scope of its handler, but `nonlocal` finds it here
    handler_names: HashSet<String>,
}

#[derive(Debug)]
struct AnnotationString {
    /// the range of the string literal expression in the file
    literal_range: TextRange,
    /// the expression it holds, with ranges in the file
    expr: Arc<Expr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BranchTypingResolution {
    Binding(TypingBinding),
    ImportedModule,
    Other,
}

#[derive(Clone, Debug)]
struct ScopeTypingSnapshot {
    scope: usize,
    typing_bindings: HashMap<String, TypingBinding>,
    non_typing_modules: HashSet<String>,
    star_import: bool,
    bound: HashSet<String>,
    annotation_only: HashSet<String>,
}

#[derive(Clone, Debug)]
struct TypingSnapshot {
    scopes: Vec<ScopeTypingSnapshot>,
}

#[derive(Debug)]
pub struct PythonScopes {
    scopes: Vec<Scope>,
    occurrences: Vec<Occurrence>,
    starts: HashMap<TextSize, usize>,
    /// the annotations written as strings, with ranges in the file
    string_annotations: Vec<AnnotationString>,
    /// whether the file has a `from m import *`
    star_import: bool,
    /// Calls of the file that name `cast`, `typing.cast` or a known cast alias, by their range.
    /// `true`: the callee is definitely `typing.cast` / `typing_extensions.cast` or a definite alias of it.
    /// `false`: the callee names `cast` or a known (ever-cast) alias whose binding definitively shadows / is not
    /// `typing.cast`; references consumers use this to exclude the first argument from annotations.
    /// Absent: unresolved, an import of another module, a module attribute or a compatible re-export that evaluation
    /// may resolve; references consumers treat a callee named `cast` (or a compat alias) as a potential cast.
    cast_calls: HashMap<TextRange, bool>,
    /// The subscripts of typing special forms (`Literal[...]`, `Annotated[...]`, ...) by range, including aliases.
    /// Includes direct and string-parsed annotations; a subscript that resolves to no special form has no entry.
    typing_subscripts: HashMap<TextRange, TypingSpecialForm>,
}

impl PythonScopes {
    pub const MODULE: usize = 0;

    pub fn new(stmts: &[Stmt], text: &str) -> Self {
        Self::built(Builder::new(text, None), stmts)
    }

    /// The names and their scopes, for a caller that does not ask how the names of `typing` are used: much faster on a
    /// large file. A string that is an annotation in some branch counts as one.
    pub fn names_of(stmts: &[Stmt], text: &str) -> Self {
        let mut builder = Builder::new(text, None);
        builder.names_only = true;
        Self::built(builder, stmts)
    }

    fn built(mut builder: Builder, stmts: &[Stmt]) -> Self {
        // The final module-level typing aliases and shadows, as they are once the whole module has run: the body of
        // a function or a lambda executes then, so it sees those and not the state at its `def` in the file.
        let text = builder.text;
        let mut prepass = Builder::new(text, None);
        prepass.names_only = builder.names_only;
        for stmt in stmts {
            prepass.visit_stmt_for_bindings(stmt);
        }
        let module = &prepass.scopes[Self::MODULE];
        builder.module_final = Some(ModuleTypingState {
            typing_bindings: module.typing_bindings.clone(),
            bound: module.bound.iter().filter(|name| !module.annotation_only.contains(*name)).cloned().collect(),
            non_typing_modules: module.non_typing_modules.clone(),
            star_import: module.star_import,
        });
        builder.cast_alias_names.extend(prepass.cast_alias_names.iter().cloned());
        for stmt in stmts {
            builder.visit_stmt(stmt);
        }
        let Builder { scopes, occurrences, string_annotations, star_import, cast_calls, typing_subscripts, .. } = builder;
        let starts = occurrences.iter().enumerate().map(|(index, occurrence)| (occurrence.range.start(), index)).collect();
        Self { scopes, occurrences, starts, string_annotations, star_import, cast_calls, typing_subscripts }
    }

    /// The expression of the annotation written as a string at `offset`. Only what stands there is read.
    pub fn string_annotation_at(stmts: &[Stmt], text: &str, offset: TextSize) -> Option<Expr> {
        let scopes = Self::built(Builder::new(text, Some(offset)), stmts);
        // the innermost one: `"Optional['Thing']"`
        scopes.string_annotations(text).filter(|expr| expr.range().contains_inclusive(offset)).last().cloned()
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

    /// The innermost name whose range contains `offset` (a range of a name in an annotation written as a string may
    /// span several string parts or an escape).
    pub fn occurrence_containing(&self, offset: TextSize) -> Option<&Occurrence> {
        self.occurrences
            .iter()
            .filter(|occurrence| !occurrence.binds && occurrence.range.contains_inclusive(offset))
            .min_by_key(|occurrence| occurrence.range.len().to_usize())
    }

    /// Every name written in the file.
    pub fn occurrences(&self) -> impl Iterator<Item = &Occurrence> {
        self.occurrences.iter()
    }

    /// Whether the name is written in the scope `scope` itself, not in one inside.
    pub fn is_directly_in(&self, occurrence: &Occurrence, scope: usize) -> bool {
        occurrence.scope == scope
    }

    /// The names read that nothing of the file binds: builtins, or errors. None is told of a file with a star import.
    pub fn undefined_names(&self) -> impl Iterator<Item = &Occurrence> {
        self.occurrences.iter().filter(|occurrence| {
            !self.star_import && !occurrence.binds && !occurrence.attribute && occurrence.kind == NameKind::Plain && self.binding(occurrence).is_none()
        })
    }

    /// The scope that binds the name. `None` for a name that nothing of the file binds (a builtin, a star import).
    pub fn binding(&self, occurrence: &Occurrence) -> Option<usize> {
        if occurrence.attribute {
            return None;
        }
        self.lookup(occurrence.scope, &occurrence.name, true)
    }

    /// The scope that binds `name` for code of the scope `current`. `sees_class`: whether that code sees the names of
    /// a class it stands in, which are those of its own body only.
    fn lookup(&self, mut current: usize, name: &str, mut sees_class: bool) -> Option<usize> {
        loop {
            let scope = &self.scopes[current];
            // `global` in the body of a class does not reach its methods
            if scope.globals.contains(name) && (scope.kind != ScopeKind::Class || sees_class) {
                return Some(Self::MODULE);
            }
            if scope.names.contains(name) && !scope.nonlocals.contains(name) && (scope.kind != ScopeKind::Class || sees_class) {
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

    /// The names that are read, each with the scope that binds it. `also` are the starts of names that are read although
    /// they are bound (`n += 1`, `del n`), `declared` of those that are not read although they do not bind (`global n`).
    pub fn read_names(&self, also: &HashSet<TextSize>, declared: &HashSet<TextSize>) -> HashSet<(usize, &str)> {
        let mut read = HashSet::default();
        for occurrence in self.occurrences.iter().filter(|occurrence| !occurrence.attribute) {
            let start = occurrence.range.start();
            if (occurrence.binds && !also.contains(&start)) || declared.contains(&start) {
                continue;
            }
            let name = occurrence.name.as_str();
            let Some(scope) = self.binding(occurrence) else { continue };
            read.insert((scope, name));
            // the body of a class reads the name of outside until it has bound its own (`k = staticmethod(k)`): that of the
            // module, whatever the functions around the class bind
            if self.scopes[scope].kind == ScopeKind::Class
                && let Some(parent) = self.scopes[scope].parent
                && let Some(outside) = self.lookup(parent, name, false)
            {
                read.insert((outside, name));
                if self.scopes[Self::MODULE].names.contains(name) {
                    read.insert((Self::MODULE, name));
                }
            }
        }
        read
    }

    /// The names read from inside a function or a comprehension that does not bind them itself: they may be read while an `except ... as name`
    /// elsewhere holds them. `also` and `declared` as in `read_names`.
    pub fn names_read_through_a_function(&self, also: &HashSet<TextSize>, declared: &HashSet<TextSize>) -> HashSet<&str> {
        self.occurrences.iter()
            .filter(|occurrence| !occurrence.attribute && (!occurrence.binds || also.contains(&occurrence.range.start())) && !declared.contains(&occurrence.range.start()))
            .filter(|occurrence| {
                let binding = self.binding(occurrence);
                let mut current = Some(occurrence.scope);
                while let Some(scope) = current && Some(scope) != binding {
                    // a generator too runs later
                    if matches!(self.scopes[scope].kind, ScopeKind::Function | ScopeKind::Comprehension) {
                        return true;
                    }
                    current = self.scopes[scope].parent;
                }
                false
            })
            .map(|occurrence| occurrence.name.as_str())
            .collect()
    }

    /// The function, class or module whose body runs the code where the name is written.
    pub fn body_scope(&self, occurrence: &Occurrence) -> usize {
        let mut scope = occurrence.scope;
        while matches!(self.scopes[scope].kind, ScopeKind::Handler | ScopeKind::Comprehension | ScopeKind::TypeParams)
            && let Some(parent) = self.scopes[scope].parent
        {
            scope = parent;
        }
        scope
    }

    /// Whether a name the file binds may be one of a `from m import *` too.
    pub fn may_be_star_imported(&self, scope: usize, name: &str) -> bool {
        scope == Self::MODULE && self.star_import && !name.starts_with('_')
    }

    /// The expressions of the annotations written as strings, where they are in `text`.
    pub fn string_annotations<'s>(&'s self, _text: &'s str) -> impl Iterator<Item = &'s Expr> + 's {
        self.string_annotations.iter().map(|annotation| annotation.expr.as_ref())
    }

    /// The expressions of the annotations written as strings, with the range of the literal each is written in.
    pub fn string_annotation_exprs<'s>(&'s self, _text: &'s str) -> impl Iterator<Item = (TextRange, &'s Expr)> + 's {
        self.string_annotations.iter().map(|annotation| (annotation.literal_range, annotation.expr.as_ref()))
    }

    /// The calls of `typing.cast` / `typing_extensions.cast` (or an import/assignment alias of it) of the file,
    /// and the shadowed calls that name it, by their range: `true` is definite, `false` is a definitively shadowed
    /// or non-cast binding of a known cast name, and an absent call is unresolved or may resolve when evaluated.
    pub fn cast_calls(&self) -> &HashMap<TextRange, bool> {
        &self.cast_calls
    }

    /// The typing special form a subscript names (`Literal[...]`, `Annotated[...]`, ...), also through an import or
    /// assignment alias, and not through a shadowing name.
    pub fn typing_subscript(&self, range: TextRange) -> Option<TypingSpecialForm> {
        self.typing_subscripts.get(&range).copied()
    }

    /// The typing special forms of the subscripts of the file, by range.
    pub fn typing_subscripts(&self) -> &HashMap<TextRange, TypingSpecialForm> {
        &self.typing_subscripts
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
    /// only the names and their scopes are asked for: the state of the typing names is not followed through each branch,
    /// which copies all the names known so far; a name that was one of `typing` in some branch stays one
    names_only: bool,
    scopes: Vec<Scope>,
    occurrences: Vec<Occurrence>,
    current: usize,
    in_annotation: bool,
    /// Count of enclosing non-type value contexts (a `Literal` value, `Annotated` metadata): a nested
    /// `Annotated`/`Literal` there is a value too, not a type alias
    value_context: usize,
    /// > 0 while visiting the expression parsed from a string annotation
    annotation_depth: usize,
    /// the string annotations nested in the parsed expression being visited, by their literal range
    pending_nested: HashMap<TextRange, ParsedStringAnnotation>,
    string_annotations: Vec<AnnotationString>,
    /// whether a module-level `from m import *` was seen
    star_import: bool,
    cast_calls: HashMap<TextRange, bool>,
    typing_subscripts: HashMap<TextRange, TypingSpecialForm>,
    /// module-level typing bindings and shadows once the module has run
    module_final: Option<ModuleTypingState>,
    /// collecting the bindings of an expression or statement that `only` passes over
    bindings_pass: bool,
    /// whether the code being visited runs after the module has loaded (function/lambda bodies, string annotations,
    /// type alias values); eager contexts see the module state at their source position instead
    deferred: bool,
    /// names ever bound to a cast (or compatible cast), to classify their later shadowing
    cast_alias_names: HashSet<String>,
}

impl<'t> Builder<'t> {
    fn new(text: &'t str, only: Option<TextSize>) -> Self {
        let mut builder = Builder {
            text,
            only,
            names_only: false,
            scopes: vec![],
            occurrences: vec![],
            current: 0,
            in_annotation: false,
            value_context: 0,
            annotation_depth: 0,
            pending_nested: HashMap::default(),
            string_annotations: vec![],
            star_import: false,
            cast_calls: HashMap::default(),
            typing_subscripts: HashMap::default(),
            module_final: None,
            bindings_pass: false,
            deferred: false,
            cast_alias_names: HashSet::default(),
        };
        builder.push(ScopeKind::Module, None);
        builder
    }
}

impl Builder<'_> {
    fn passes_over(&self, range: TextRange) -> bool {
        self.only.is_some_and(|offset| !range.contains_inclusive(offset))
    }

    /// Whether an observable occurrence or annotation at `range` belongs to a scoped build.
    fn records_range(&self, range: TextRange) -> bool {
        self.only.is_none_or(|offset| range.contains_inclusive(offset))
    }

    /// A new scope in the current one, that becomes the current one. Gives the previous one back.
    fn push(&mut self, kind: ScopeKind, owner: Option<TextRange>) -> usize {
        let previous = self.current;
        self.scopes.push(Scope {
            kind,
            parent: (!self.scopes.is_empty()).then_some(previous),
            owner,
            names: HashSet::default(),
            bound: HashSet::default(),
            annotation_only: HashSet::default(),
            globals: HashSet::default(),
            nonlocals: HashSet::default(),
            typing_bindings: HashMap::default(),
            non_typing_modules: HashSet::default(),
            star_import: false,
            prospective_bindings: HashSet::default(),
            handler_names: HashSet::default(),
        });
        self.current = self.scopes.len() - 1;
        previous
    }

    /// The scope of the statements here (handlers are transparent for the statements they contain).
    fn body(&self) -> usize {
        let mut body = self.current;
        while self.scopes[body].kind == ScopeKind::Handler && let Some(parent) = self.scopes[body].parent {
            body = parent;
        }
        body
    }

    /// The enclosing function scope a `nonlocal` declaration of `name` in `from` targets: the nearest that binds it. While
    /// none does (Python refuses that) it is the nearest one, and not a name of the module.
    fn nonlocal_target(&self, from: usize, name: &str) -> Option<usize> {
        let mut nearest = None;
        let mut current = self.scopes[from].parent;
        while let Some(scope) = current {
            let current_scope = &self.scopes[scope];
            // classes, comprehensions, type parameter scopes and handlers are skipped by `nonlocal`
            if current_scope.kind == ScopeKind::Function {
                if current_scope.globals.contains(name) {
                    break;
                }
                if !current_scope.nonlocals.contains(name) {
                    if [&current_scope.names, &current_scope.prospective_bindings, &current_scope.handler_names].iter().any(|names| names.contains(name)) {
                        return Some(scope);
                    }
                    nearest = nearest.or(Some(scope));
                }
            }
            current = current_scope.parent;
        }
        nearest
    }

    /// The scope a binding of `name` writes: `global` goes to the module, `nonlocal` to its enclosing function,
    /// and transparent handler scopes are skipped unless the handler itself binds the name.
    fn mutation_scope_for(&self, name: &str) -> usize {
        let body = self.body();
        if self.scopes[body].globals.contains(name) {
            return PythonScopes::MODULE;
        }
        if self.scopes[body].nonlocals.contains(name)
            && let Some(target) = self.nonlocal_target(body, name)
        {
            return target;
        }
        let mut scope = self.current;
        while self.scopes[scope].kind == ScopeKind::Handler {
            if self.scopes[scope].bound.contains(name) {
                return scope;
            }
            match self.scopes[scope].parent {
                Some(parent) => scope = parent,
                None => break,
            }
        }
        scope
    }

    fn add(&mut self, name: &str, range: TextRange, kind: NameKind, binds: bool) {
        if binds {
            let binding = self.mutation_scope_for(name);
            self.scopes[binding].names.insert(name.to_string());
            self.scopes[binding].bound.insert(name.to_string());
            self.scopes[binding].annotation_only.remove(name);
            // a binding that is not set again as a typing alias below shadows an earlier one of the same name
            if !self.names_only {
                self.scopes[binding].typing_bindings.remove(name);
                self.scopes[binding].non_typing_modules.remove(name);
            }
        }
        if !self.bindings_pass && self.records_range(range) {
            let scope = self.current;
            self.occurrences.push(Occurrence { name: name.to_string(), range, kind, binds, scope, attribute: false });
        }
    }

    fn add_attribute(&mut self, attribute: &ruff_python_ast::ExprAttribute) {
        if self.bindings_pass || !self.records_range(attribute.attr.range()) {
            return;
        }
        let scope = self.current;
        self.occurrences.push(Occurrence {
            name: attribute.attr.as_str().to_string(),
            range: attribute.attr.range(),
            kind: NameKind::Plain,
            binds: false,
            scope,
            attribute: true,
        });
    }

    fn set_typing_binding(&mut self, name: &str, binding: Option<TypingBinding>) {
        if matches!(binding, Some(TypingBinding::Cast | TypingBinding::CompatCast)) {
            self.cast_alias_names.insert(name.to_string());
        }
        let scope = self.mutation_scope_for(name);
        match binding {
            Some(binding) => {
                self.scopes[scope].typing_bindings.insert(name.to_string(), binding);
                self.scopes[scope].non_typing_modules.remove(name);
                self.scopes[scope].annotation_only.remove(name);
            },
            None => {
                self.scopes[scope].typing_bindings.remove(name);
            },
        }
    }

    fn set_module_import(&mut self, name: &str) {
        let scope = self.mutation_scope_for(name);
        if self.names_only && self.scopes[scope].typing_bindings.contains_key(name) {
            return;
        }
        self.scopes[scope].non_typing_modules.insert(name.to_string());
        self.scopes[scope].typing_bindings.remove(name);
        self.scopes[scope].annotation_only.remove(name);
    }

    /// Restore the full typing state a name had before an annotation-only assignment target, keeping its runtime
    /// binding in the target scope.
    fn restore_typing_resolution_target(&mut self, name: &str, resolution: TypingResolution) {
        let scope = self.mutation_scope_for(name);
        match resolution {
            TypingResolution::Binding(binding) => {
                self.scopes[scope].typing_bindings.insert(name.to_string(), binding);
                self.scopes[scope].non_typing_modules.remove(name);
            },
            TypingResolution::ImportedModule => {
                self.scopes[scope].non_typing_modules.insert(name.to_string());
                self.scopes[scope].typing_bindings.remove(name);
            },
            TypingResolution::Shadowed | TypingResolution::Unknown => {
                self.scopes[scope].typing_bindings.remove(name);
                self.scopes[scope].non_typing_modules.remove(name);
            },
        }
    }

    fn snapshot_typing(&self) -> TypingSnapshot {
        let mut scopes = vec![];
        if self.names_only {
            return TypingSnapshot { scopes };
        }
        let mut current = Some(self.current);
        while let Some(index) = current {
            let scope = &self.scopes[index];
            scopes.push(ScopeTypingSnapshot {
                scope: index,
                typing_bindings: scope.typing_bindings.clone(),
                non_typing_modules: scope.non_typing_modules.clone(),
                star_import: scope.star_import,
                bound: scope.bound.clone(),
                annotation_only: scope.annotation_only.clone(),
            });
            current = scope.parent;
        }
        TypingSnapshot { scopes }
    }

    fn restore_typing_snapshot(&mut self, snapshot: &TypingSnapshot) {
        for entry in snapshot.scopes.iter() {
            let scope = &mut self.scopes[entry.scope];
            scope.typing_bindings = entry.typing_bindings.clone();
            scope.non_typing_modules = entry.non_typing_modules.clone();
            scope.star_import = entry.star_import;
            scope.bound = entry.bound.clone();
            scope.annotation_only = entry.annotation_only.clone();
        }
    }

    fn snapshot_bound(&self) -> Vec<(usize, HashSet<String>)> {
        let mut bound = vec![];
        if self.names_only {
            return bound;
        }
        let mut current = Some(self.current);
        while let Some(index) = current {
            let scope = &self.scopes[index];
            bound.push((index, scope.bound.clone()));
            current = scope.parent;
        }
        bound
    }

    fn restore_bound(&mut self, snapshot: &[(usize, HashSet<String>)]) {
        for (scope, names) in snapshot.iter() {
            self.scopes[*scope].bound = names.clone();
        }
    }

    fn resolve_in_scope_state(&self, scope: usize, name: &str) -> TypingResolution {
        let scope = &self.scopes[scope];
        if let Some(binding) = scope.typing_bindings.get(name) {
            return TypingResolution::Binding(*binding);
        }
        if scope.non_typing_modules.contains(name) {
            return TypingResolution::ImportedModule;
        }
        if scope.prospective_bindings.contains(name) || (scope.bound.contains(name) && !scope.annotation_only.contains(name)) {
            return TypingResolution::Shadowed;
        }
        TypingResolution::Unknown
    }

    fn resolve_module_final(&self, name: &str) -> TypingResolution {
        if let Some(module) = self.module_final.as_ref() {
            if let Some(binding) = module.typing_bindings.get(name) {
                return TypingResolution::Binding(*binding);
            }
            if module.non_typing_modules.contains(name) {
                return TypingResolution::ImportedModule;
            }
            if module.bound.contains(name) {
                return TypingResolution::Shadowed;
            }
            return TypingResolution::Unknown;
        }
        self.resolve_in_scope_state(PythonScopes::MODULE, name)
    }

    /// The module state `name` resolves in: the final one for code that runs after module load, the one at the
    /// source position for eager code.
    fn resolve_module_state(&self, name: &str) -> TypingResolution {
        if self.deferred {
            self.resolve_module_final(name)
        } else {
            self.resolve_in_scope_state(PythonScopes::MODULE, name)
        }
    }

    /// What `name` is in the scope at the call: a typing alias, or something else that shadows one.
    fn resolve_typing_name(&self, name: &str) -> TypingResolution {
        let mut current = self.current;
        let mut sees_class = true;
        loop {
            let scope = &self.scopes[current];
            if scope.globals.contains(name) {
                return self.resolve_module_state(name);
            }
            if !scope.nonlocals.contains(name) && (scope.kind != ScopeKind::Class || sees_class) {
                let state = if current == PythonScopes::MODULE {
                    self.resolve_module_state(name)
                } else {
                    self.resolve_in_scope_state(current, name)
                };
                if !matches!(state, TypingResolution::Unknown) {
                    return state;
                }
            }
            sees_class &= matches!(scope.kind, ScopeKind::TypeParams | ScopeKind::Handler);
            match scope.parent {
                Some(parent) => current = parent,
                None => return TypingResolution::Unknown,
            }
        }
    }

    fn star_import_active(&self) -> bool {
        if self.deferred {
            self.module_final.as_ref().map_or(self.scopes[PythonScopes::MODULE].star_import, |module| module.star_import)
        } else {
            self.scopes[PythonScopes::MODULE].star_import
        }
    }

    fn resolve_attribute_root(&self, expr: &Expr) -> Option<TypingResolution> {
        match expr {
            Expr::Name(name) => Some(self.resolve_typing_name(&name.id)),
            Expr::Attribute(attribute) => self.resolve_attribute_root(&attribute.value),
            _ => None,
        }
    }

    fn typing_binding_of_expr(&self, expr: &Expr) -> Option<TypingBinding> {
        match expr {
            Expr::Name(name) => match self.resolve_typing_name(&name.id) {
                TypingResolution::Binding(binding) => Some(binding),
                TypingResolution::Unknown => {
                    if name.id.as_str() == "cast" && self.star_import_active() {
                        Some(TypingBinding::CompatCast)
                    } else {
                        TypingSpecialForm::from_name(name.id.as_str()).map(TypingBinding::SpecialForm)
                    }
                },
                TypingResolution::Shadowed | TypingResolution::ImportedModule => None,
            },
            Expr::Attribute(attribute) => {
                let attr = attribute.attr.as_str();
                if attr == "cast" {
                    return match attribute.value.as_ref() {
                        Expr::Name(module) => match self.resolve_typing_name(&module.id) {
                            TypingResolution::Binding(TypingBinding::Module) => Some(TypingBinding::Cast),
                            _ => None,
                        },
                        _ => None,
                    };
                }
                if attr == "TYPE_CHECKING" {
                    return match attribute.value.as_ref() {
                        Expr::Name(module) => match self.resolve_typing_name(&module.id) {
                            TypingResolution::Binding(TypingBinding::Module) => Some(TypingBinding::TypeChecking),
                            _ => None,
                        },
                        _ => None,
                    };
                }
                let form = TypingSpecialForm::from_name(attr)?;
                match attribute.value.as_ref() {
                    Expr::Name(module) => match self.resolve_typing_name(&module.id) {
                        TypingResolution::Binding(TypingBinding::Module) => Some(TypingBinding::SpecialForm(form)),
                        TypingResolution::Binding(_) | TypingResolution::Shadowed => None,
                        // `Literal[...]` unresolved and `compat.Literal[...]`: conservative, not a reference
                        TypingResolution::ImportedModule | TypingResolution::Unknown => Some(TypingBinding::SpecialForm(form)),
                    },
                    value => {
                        // A chained attribute (`obj.sub.Literal`): resolve its root, never unconditionally special.
                        match self.resolve_attribute_root(value) {
                            Some(TypingResolution::ImportedModule) => Some(TypingBinding::SpecialForm(form)),
                            _ => None,
                        }
                    },
                }
            },
            _ => None,
        }
    }

    /// Whether `expr` is a name bound by an import of a module that is not `typing`/`typing_extensions` (or an
    /// alias of one): assigning it keeps that module alias for attribute resolution and cast classification.
    fn is_imported_module_expr(&self, expr: &Expr) -> bool {
        matches!(expr, Expr::Name(name) if matches!(self.resolve_typing_name(&name.id), TypingResolution::ImportedModule))
    }

    fn special_form_of_expr(&self, expr: &Expr) -> Option<TypingSpecialForm> {
        match self.typing_binding_of_expr(expr) {
            Some(TypingBinding::SpecialForm(form)) => Some(form),
            _ => None,
        }
    }

    /// Whether `func` is a `cast` call: `Some(true)` definitively `typing.cast` / `typing_extensions.cast` (or a
    /// definite import/assignment alias); `Some(false)` for a shadowing/non-cast binding of `cast` or of a name
    /// that is a known cast alias; `None` when unresolved, a compatible re-export, an imported module or a module
    /// attribute may still resolve to it by evaluation.
    fn classify_cast_call(&self, func: &Expr) -> Option<bool> {
        match func {
            Expr::Name(name) => {
                let id = name.id.as_str();
                if id != "cast" {
                    return match self.resolve_typing_name(id) {
                        TypingResolution::Binding(TypingBinding::Cast) => Some(true),
                        TypingResolution::Binding(TypingBinding::CompatCast)
                        | TypingResolution::ImportedModule
                        | TypingResolution::Unknown => None,
                        TypingResolution::Binding(_) | TypingResolution::Shadowed => {
                            self.cast_alias_names.contains(id).then_some(false)
                        },
                    };
                }
                match self.resolve_typing_name("cast") {
                    TypingResolution::Binding(TypingBinding::Cast) => Some(true),
                    TypingResolution::Binding(TypingBinding::CompatCast)
                    | TypingResolution::ImportedModule
                    | TypingResolution::Unknown => None,
                    TypingResolution::Binding(_) | TypingResolution::Shadowed => Some(false),
                }
            },
            Expr::Attribute(attribute) if attribute.attr.as_str() == "cast" => match attribute.value.as_ref() {
                Expr::Name(module) => match self.resolve_typing_name(&module.id) {
                    TypingResolution::Binding(TypingBinding::Module) => Some(true),
                    TypingResolution::Binding(_) | TypingResolution::Shadowed => Some(false),
                    TypingResolution::ImportedModule | TypingResolution::Unknown => None,
                },
                _ => None,
            },
            _ => None,
        }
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
        if self.bindings_pass {
            return;
        }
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
    fn visit_parsed_annotation(&mut self, parsed: ParsedStringAnnotation) {
        if self.bindings_pass {
            return;
        }
        let ParsedStringAnnotation { literal_range, expr, nested } = parsed;
        let inserted: Vec<TextRange> = nested.iter().map(|nested| nested.literal_range).collect();
        for nested in nested {
            self.pending_nested.insert(nested.literal_range, nested);
        }
        let expr = Arc::new(expr);
        if self.records_range(literal_range) {
            self.string_annotations.push(AnnotationString { literal_range, expr: expr.clone() });
        }
        let previous_depth = self.annotation_depth;
        let previous_deferred = self.deferred;
        self.annotation_depth += 1;
        // string annotations are evaluated late, after the module has loaded
        self.deferred = true;
        self.visit_expr(expr.as_ref());
        self.annotation_depth = previous_depth;
        self.deferred = previous_deferred;
        for range in inserted {
            self.pending_nested.remove(&range);
        }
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

    /// Enters the scope of the type parameters, if any. Its bounds and defaults are lazy PEP 695 annotation
    /// scope values, evaluated after the module has loaded.
    fn push_type_params(&mut self, type_params: Option<&TypeParams>) {
        let Some(type_params) = type_params else { return };
        self.push(ScopeKind::TypeParams, None);
        let previous_deferred = self.deferred;
        self.deferred = true;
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
        self.deferred = previous_deferred;
    }

    fn visit_generators(&mut self, generators: &[Comprehension], elements: &[&Expr]) {
        if let Some(first) = generators.first() {
            self.visit_expr(&first.iter);
        }
        let previous = self.current;
        let scopes_len = self.scopes.len();
        self.push(ScopeKind::Comprehension, None);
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
        if self.bindings_pass {
            self.scopes.truncate(scopes_len);
        }
    }

    fn is_all(&self, expr: &Expr) -> bool {
        self.body() == PythonScopes::MODULE && matches!(expr, Expr::Name(name) if name.id == "__all__")
    }

    fn visit_expr_for_bindings(&mut self, expr: &Expr) {
        let previous = self.bindings_pass;
        self.bindings_pass = true;
        self.visit_expr(expr);
        self.bindings_pass = previous;
    }

    fn bind_import_aliases(&mut self, aliases: &[Alias]) {
        for alias in aliases.iter() {
            let module = alias.name.id.as_str();
            if let Some(asname) = alias.asname.as_ref() {
                self.add(&asname.id, asname.range(), NameKind::ImportAlias, true);
                if matches!(module, "typing" | "typing_extensions") {
                    self.set_typing_binding(&asname.id, Some(TypingBinding::Module));
                } else {
                    self.set_module_import(&asname.id);
                }
                continue;
            }
            let first = alias.name.id.split('.').next().unwrap_or_default().to_string();
            let kind = if first.len() == alias.name.id.len() { NameKind::Import } else { NameKind::ImportDotted };
            self.add(&first, TextRange::at(alias.name.start(), TextSize::of(first.as_str())), kind, true);
            if matches!(first.as_str(), "typing" | "typing_extensions") {
                self.set_typing_binding(&first, Some(TypingBinding::Module));
            } else {
                self.set_module_import(&first);
            }
        }
    }

    fn bind_import_from_aliases(&mut self, from_typing: bool, aliases: &[Alias]) {
        for Alias { name, asname, .. } in aliases.iter() {
            if name.id == "*" {
                self.handle_star_import(from_typing);
                continue;
            }
            let bound = asname.as_ref().map(|asname| asname.id.as_str()).unwrap_or(name.id.as_str());
            let kind = match asname {
                Some(_) => NameKind::ImportAlias,
                None => NameKind::ImportFrom,
            };
            match asname {
                Some(asname) => self.add(&asname.id, asname.range(), kind, true),
                None => self.add(&name.id, name.range(), kind, true),
            }
            let imported = name.id.as_str();
            let mut typing_bound = false;
            if imported == "cast" {
                // only typing/typing_extensions is definite; another module is a compatible re-export
                let binding = if from_typing { TypingBinding::Cast } else { TypingBinding::CompatCast };
                self.set_typing_binding(bound, Some(binding));
                typing_bound = true;
            } else if imported == "TYPE_CHECKING" {
                self.set_typing_binding(bound, Some(TypingBinding::TypeChecking));
                typing_bound = true;
            } else if let Some(form) = TypingSpecialForm::from_name(imported)
                && (from_typing || asname.is_none())
            {
                self.set_typing_binding(bound, Some(TypingBinding::SpecialForm(form)));
                typing_bound = true;
            }
            if !typing_bound {
                self.set_module_import(bound);
            }
        }
    }

    fn handle_star_import(&mut self, from_typing: bool) {
        let body = self.body();
        if self.scopes[body].kind != ScopeKind::Module {
            return;
        }
        self.star_import = true;
        self.scopes[PythonScopes::MODULE].star_import = true;
        if !from_typing {
            return;
        }
        // `from typing import *` exports these known names; it overrides earlier explicit bindings of them,
        // while a later explicit binding still overrides the star import.
        const TYPING_STAR: [(&str, TypingBinding); 7] = [
            ("cast", TypingBinding::Cast),
            ("TYPE_CHECKING", TypingBinding::TypeChecking),
            ("Literal", TypingBinding::SpecialForm(TypingSpecialForm::Literal)),
            ("Annotated", TypingBinding::SpecialForm(TypingSpecialForm::Annotated)),
            ("Union", TypingBinding::SpecialForm(TypingSpecialForm::Union)),
            ("Optional", TypingBinding::SpecialForm(TypingSpecialForm::Optional)),
            ("ClassVar", TypingBinding::SpecialForm(TypingSpecialForm::ClassVar)),
        ];
        self.cast_alias_names.insert("cast".to_string());
        let module = &mut self.scopes[PythonScopes::MODULE];
        for (name, binding) in TYPING_STAR.iter() {
            module.names.insert((*name).to_string());
            module.bound.insert((*name).to_string());
            module.annotation_only.remove(*name);
            module.typing_bindings.insert((*name).to_string(), *binding);
            module.non_typing_modules.remove(*name);
        }
    }

    /// Updates the bindings of a statement that does not contain the offset of a scoped build (`only`): imports,
    /// aliases, assignments, named expressions, pattern captures and handlers are still needed to know the names
    /// and the annotation contexts of what stands at the offset. In the prepass this visits the whole file without
    /// recording observable occurrences, strings, casts or special forms.
    fn visit_stmt_for_bindings(&mut self, stmt: &Stmt) {
        let previous_bindings_pass = self.bindings_pass;
        self.bindings_pass = true;
        match stmt {
            Stmt::FunctionDef(def) => {
                for decorator in def.decorator_list.iter() {
                    self.visit_expr(&decorator.expression);
                }
                self.visit_defaults(&def.parameters);
                let saved_scopes_len = self.scopes.len();
                let saved_current = self.current;
                let saved_deferred = self.deferred;
                let outer = self.current;
                let annotation_scope = if def.type_params.is_some() {
                    self.push_type_params(def.type_params.as_deref());
                    self.current
                } else {
                    outer
                };
                self.visit_parameter_annotations(&def.parameters);
                if let Some(returns) = def.returns.as_ref() {
                    self.visit_in_annotation(returns, true);
                }
                // the def name is bound in the outer scope after its header expressions
                self.current = outer;
                self.add(&def.name.id, def.name.range(), NameKind::Plain, true);
                self.current = annotation_scope;
                self.push(ScopeKind::Function, Some(def.name.range()));
                let function_scope = self.current;
                let (globals, nonlocals) = scope_declarations(&def.body);
                self.scopes[function_scope].globals.extend(globals);
                self.scopes[function_scope].nonlocals.extend(nonlocals);
                self.collect_prospective(&def.body);
                self.bind_parameters(&def.parameters);
                self.deferred = true;
                for stmt in def.body.iter() {
                    self.visit_stmt_for_bindings(stmt);
                }
                self.current = saved_current;
                self.deferred = saved_deferred;
                self.scopes.truncate(saved_scopes_len);
            },
            Stmt::ClassDef(def) => {
                for decorator in def.decorator_list.iter() {
                    self.visit_expr(&decorator.expression);
                }
                let saved_scopes_len = self.scopes.len();
                let saved_current = self.current;
                let saved_deferred = self.deferred;
                let outer = self.current;
                let annotation_scope = if def.type_params.is_some() {
                    self.push_type_params(def.type_params.as_deref());
                    self.current
                } else {
                    outer
                };
                if let Some(arguments) = def.arguments.as_ref() {
                    for base in arguments.args.iter() {
                        self.visit_in_annotation(base, base.is_subscript_expr());
                    }
                    for keyword in arguments.keywords.iter() {
                        self.visit_in_annotation(&keyword.value, false);
                    }
                }
                self.current = outer;
                self.add(&def.name.id, def.name.range(), NameKind::Plain, true);
                self.current = annotation_scope;
                self.push(ScopeKind::Class, Some(def.name.range()));
                let class_scope = self.current;
                let (globals, nonlocals) = scope_declarations(&def.body);
                self.scopes[class_scope].globals.extend(globals);
                self.scopes[class_scope].nonlocals.extend(nonlocals);
                for stmt in def.body.iter() {
                    self.visit_stmt_for_bindings(stmt);
                }
                self.current = saved_current;
                self.deferred = saved_deferred;
                self.scopes.truncate(saved_scopes_len);
            },
            Stmt::TypeAlias(alias) => {
                self.visit_expr(&alias.name);
                let saved_scopes_len = self.scopes.len();
                let saved_deferred = self.deferred;
                let outer = self.current;
                // PEP 695 type alias values (and their annotation scope) are lazy
                self.deferred = true;
                if alias.type_params.is_some() {
                    self.push_type_params(alias.type_params.as_deref());
                }
                self.visit_in_annotation(&alias.value, true);
                self.current = outer;
                self.deferred = saved_deferred;
                self.scopes.truncate(saved_scopes_len);
            },
            Stmt::Global(global) => {
                for name in global.names.iter() {
                    let scope = self.body();
                    self.scopes[scope].globals.insert(name.id.to_string());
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
            Stmt::Import(import) => self.bind_import_aliases(&import.names),
            Stmt::ImportFrom(import) => {
                let from_typing = import.level == 0
                    && import.module.as_ref().is_some_and(|module| matches!(module.id.as_str(), "typing" | "typing_extensions"));
                self.bind_import_from_aliases(from_typing, &import.names);
            },
            Stmt::Assign(assign) => {
                let alias = self.typing_binding_of_expr(&assign.value);
                let imported_module = alias.is_none() && self.is_imported_module_expr(&assign.value);
                self.visit_expr(&assign.value);
                for target in assign.targets.iter() {
                    self.visit_expr(target);
                }
                if let Some(binding) = alias {
                    for target in assign.targets.iter() {
                        if let Expr::Name(name) = target {
                            self.set_typing_binding(&name.id, Some(binding));
                        }
                    }
                } else if imported_module {
                    for target in assign.targets.iter() {
                        if let Expr::Name(name) = target {
                            self.set_module_import(&name.id);
                        }
                    }
                }
            },
            Stmt::AnnAssign(assign) if assign.value.is_some()
                && (matches!(assign.annotation.as_ref(), Expr::Name(name) if name.id == "TypeAlias")
                    || matches!(assign.annotation.as_ref(), Expr::Attribute(attribute) if attribute.attr.as_str() == "TypeAlias")) => {
                self.visit_expr(&assign.annotation);
                self.visit_expr(&assign.target);
                if let Some(value) = assign.value.as_deref() {
                    self.visit_in_annotation(value, true);
                }
            },
            Stmt::AnnAssign(assign) => {
                let annotation_only = assign.value.is_none();
                let alias = assign.value.as_deref().and_then(|value| self.typing_binding_of_expr(value));
                let imported_module = alias.is_none()
                    && assign.value.as_deref().is_some_and(|value| self.is_imported_module_expr(value));
                let target_name = match assign.target.as_ref() {
                    Expr::Name(name) => Some(name),
                    _ => None,
                };
                if let Some(value) = assign.value.as_deref() {
                    self.visit_expr(value);
                }
                self.visit_in_annotation(&assign.annotation, true);
                let previous_resolution = if annotation_only {
                    target_name.map(|name| self.resolve_typing_name(&name.id))
                } else {
                    None
                };
                let annotation_declaration = if annotation_only {
                    target_name.map(|name| {
                        let scope = self.mutation_scope_for(&name.id);
                        let declaration_only = matches!(self.scopes[scope].kind, ScopeKind::Module | ScopeKind::Class)
                            && (!self.scopes[scope].bound.contains(name.id.as_str()) || self.scopes[scope].annotation_only.contains(name.id.as_str()));
                        (scope, declaration_only)
                    })
                } else {
                    None
                };
                self.visit_expr(&assign.target);
                if let Some(name) = target_name {
                    if assign.value.is_some() {
                        if let Some(binding) = alias {
                            self.set_typing_binding(&name.id, Some(binding));
                        } else if imported_module {
                            self.set_module_import(&name.id);
                        }
                    } else if let Some(resolution) = previous_resolution {
                        self.restore_typing_resolution_target(&name.id, resolution);
                    }
                    if let Some((scope, true)) = annotation_declaration {
                        self.scopes[scope].annotation_only.insert(name.id.to_string());
                    }
                }
            },
            Stmt::AugAssign(assign) => {
                self.visit_expr(&assign.value);
                self.visit_expr(&assign.target);
            },
            Stmt::Delete(delete) => {
                for target in delete.targets.iter() {
                    self.visit_expr(target);
                }
            },
            Stmt::Expr(expr) => self.visit_expr(&expr.value),
            Stmt::Return(stmt) => {
                if let Some(value) = stmt.value.as_deref() {
                    self.visit_expr(value);
                }
            },
            Stmt::Raise(stmt) => {
                if let Some(exc) = stmt.exc.as_deref() {
                    self.visit_expr(exc);
                }
                if let Some(cause) = stmt.cause.as_deref() {
                    self.visit_expr(cause);
                }
            },
            Stmt::Assert(stmt) => {
                self.visit_expr(&stmt.test);
                if let Some(msg) = stmt.msg.as_deref() {
                    self.visit_expr(msg);
                }
            },
            Stmt::For(stmt) => {
                self.visit_expr(&stmt.iter);
                let base = self.snapshot_typing();
                self.restore_typing_snapshot(&base);
                self.visit_expr(&stmt.target);
                for stmt in stmt.body.iter() {
                    self.visit_stmt_for_bindings(stmt);
                }
                let mut states = vec![base.clone(), self.snapshot_typing()];
                if !stmt.orelse.is_empty() {
                    self.restore_typing_snapshot(&base);
                    for stmt in stmt.orelse.iter() {
                        self.visit_stmt_for_bindings(stmt);
                    }
                    states.push(self.snapshot_typing());
                }
                let merged = if states.len() == 1 {
                    states.pop().unwrap()
                } else {
                    let refs: Vec<&TypingSnapshot> = states.iter().collect();
                    merge_typing_snapshots(&refs)
                };
                self.restore_typing_snapshot(&merged);
            },
            Stmt::While(stmt) => {
                self.visit_expr(&stmt.test);
                let base = self.snapshot_typing();
                self.restore_typing_snapshot(&base);
                for stmt in stmt.body.iter() {
                    self.visit_stmt_for_bindings(stmt);
                }
                let mut states = vec![base.clone(), self.snapshot_typing()];
                if !stmt.orelse.is_empty() {
                    self.restore_typing_snapshot(&base);
                    for stmt in stmt.orelse.iter() {
                        self.visit_stmt_for_bindings(stmt);
                    }
                    states.push(self.snapshot_typing());
                }
                let merged = if states.len() == 1 {
                    states.pop().unwrap()
                } else {
                    let refs: Vec<&TypingSnapshot> = states.iter().collect();
                    merge_typing_snapshots(&refs)
                };
                self.restore_typing_snapshot(&merged);
            },
            Stmt::If(stmt) => {
                let initial_branch = self.type_checking_branch(&stmt.test);
                self.visit_expr(&stmt.test);
                let after_test = self.snapshot_typing();
                let mut tests_chain_state = after_test.clone();
                let mut runtime_reaches_test = true;
                let mut runtime_states: Vec<TypingSnapshot> = vec![];
                let runtime_body = {
                    let reaches = runtime_reaches_test && initial_branch != Some(true);
                    runtime_reaches_test = runtime_reaches_test && initial_branch != Some(false);
                    reaches
                };
                self.restore_typing_snapshot(&tests_chain_state);
                let bound_before = (!runtime_body).then(|| self.snapshot_bound());
                for stmt in stmt.body.iter() {
                    self.visit_stmt_for_bindings(stmt);
                }
                if let Some(bound) = bound_before {
                    self.restore_bound(&bound);
                }
                if runtime_body {
                    runtime_states.push(self.snapshot_typing());
                }
                let mut has_else = false;
                for clause in stmt.elif_else_clauses.iter() {
                    self.restore_typing_snapshot(&tests_chain_state);
                    if let Some(test) = clause.test.as_ref() {
                        let branch = self.type_checking_branch(test);
                        let runtime_body = {
                            let reaches = runtime_reaches_test && branch != Some(true);
                            runtime_reaches_test = runtime_reaches_test && branch != Some(false);
                            reaches
                        };
                        self.visit_expr(test);
                        tests_chain_state = self.snapshot_typing();
                        let bound_before = (!runtime_body).then(|| self.snapshot_bound());
                        for stmt in clause.body.iter() {
                            self.visit_stmt_for_bindings(stmt);
                        }
                        if let Some(bound) = bound_before {
                            self.restore_bound(&bound);
                        }
                        if runtime_body {
                            runtime_states.push(self.snapshot_typing());
                        }
                    } else {
                        has_else = true;
                        let runtime_body = runtime_reaches_test;
                        let bound_before = (!runtime_body).then(|| self.snapshot_bound());
                        for stmt in clause.body.iter() {
                            self.visit_stmt_for_bindings(stmt);
                        }
                        if let Some(bound) = bound_before {
                            self.restore_bound(&bound);
                        }
                        if runtime_body {
                            runtime_states.push(self.snapshot_typing());
                        }
                    }
                }
                if !has_else && runtime_reaches_test {
                    runtime_states.push(tests_chain_state.clone());
                }
                let merged = if runtime_states.is_empty() {
                    after_test
                } else if runtime_states.len() == 1 {
                    runtime_states.pop().unwrap()
                } else {
                    let refs: Vec<&TypingSnapshot> = runtime_states.iter().collect();
                    merge_typing_snapshots(&refs)
                };
                self.restore_typing_snapshot(&merged);
            },
            Stmt::With(stmt) => {
                for item in stmt.items.iter() {
                    self.visit_expr(&item.context_expr);
                    if let Some(vars) = item.optional_vars.as_deref() {
                        self.visit_expr(vars);
                    }
                }
                for stmt in stmt.body.iter() {
                    self.visit_stmt_for_bindings(stmt);
                }
            },
            Stmt::Try(stmt) => {
                let before = self.snapshot_typing();
                for stmt in stmt.body.iter() {
                    self.visit_stmt_for_bindings(stmt);
                }
                let mut chain_state = self.snapshot_typing();
                if !stmt.orelse.is_empty() {
                    for stmt in stmt.orelse.iter() {
                        self.visit_stmt_for_bindings(stmt);
                    }
                    chain_state = self.snapshot_typing();
                }
                let mut handler_states: Vec<TypingSnapshot> = vec![];
                for handler in stmt.handlers.iter() {
                    let ExceptHandler::ExceptHandler(handler) = handler;
                    self.restore_typing_snapshot(&before);
                    if let Some(type_) = handler.type_.as_ref() {
                        self.visit_expr(type_);
                    }
                    let previous = self.current;
                    let scopes_len = self.scopes.len();
                    if let Some(name) = handler.name.as_ref() {
                        let body = self.body();
                        if !self.scopes[body].globals.contains(name.id.as_str())
                            && !self.scopes[body].nonlocals.contains(name.id.as_str())
                        {
                            self.push(ScopeKind::Handler, None);
                            let scope = self.current;
                            self.scopes[scope].names.insert(name.id.to_string());
                            self.scopes[scope].bound.insert(name.id.to_string());
                        }
                        self.add(&name.id, name.range(), NameKind::Plain, true);
                    }
                    for stmt in handler.body.iter() {
                        self.visit_stmt_for_bindings(stmt);
                    }
                    self.current = previous;
                    self.scopes.truncate(scopes_len);
                    handler_states.push(self.snapshot_typing());
                }
                let merged = merge_try_typing_snapshots(&chain_state, &handler_states);
                self.restore_typing_snapshot(&merged);
                for stmt in stmt.finalbody.iter() {
                    self.visit_stmt_for_bindings(stmt);
                }
            },
            Stmt::Match(stmt) => {
                self.visit_expr(&stmt.subject);
                let base = self.snapshot_typing();
                let mut states: Vec<TypingSnapshot> = vec![];
                let mut irrefutable = false;
                for case in stmt.cases.iter() {
                    if pattern_irrefutable(&case.pattern) && case.guard.is_none() {
                        irrefutable = true;
                    }
                    self.restore_typing_snapshot(&base);
                    self.visit_pattern(&case.pattern);
                    if let Some(guard) = case.guard.as_deref() {
                        self.visit_expr(guard);
                    }
                    for stmt in case.body.iter() {
                        self.visit_stmt_for_bindings(stmt);
                    }
                    states.push(self.snapshot_typing());
                }
                if !irrefutable {
                    states.push(base.clone());
                }
                let merged = if states.is_empty() {
                    base
                } else if states.len() == 1 {
                    states.pop().unwrap()
                } else {
                    let refs: Vec<&TypingSnapshot> = states.iter().collect();
                    merge_typing_snapshots(&refs)
                };
                self.restore_typing_snapshot(&merged);
            },
            _ => {},
        }
        self.bindings_pass = previous_bindings_pass;
    }

    /// Marks the names a function binds anywhere as shadowing outer names even before their statement.
    fn collect_prospective(&mut self, stmts: &[Stmt]) {
        fn target(expr: &Expr, names: &mut HashSet<String>) {
            match expr {
                Expr::Name(name) => {
                    names.insert(name.id.to_string());
                },
                Expr::Tuple(tuple) => tuple.elts.iter().for_each(|elt| target(elt, names)),
                Expr::List(list) => list.elts.iter().for_each(|elt| target(elt, names)),
                Expr::Starred(starred) => target(&starred.value, names),
                _ => {},
            }
        }
        fn pattern_names(pattern: &Pattern, names: &mut HashSet<String>) {
            match pattern {
                Pattern::MatchMapping(mapping) => {
                    if let Some(rest) = mapping.rest.as_ref() {
                        names.insert(rest.id.to_string());
                    }
                    for pattern in mapping.patterns.iter() {
                        pattern_names(pattern, names);
                    }
                },
                Pattern::MatchStar(star) => {
                    if let Some(name) = star.name.as_ref() {
                        names.insert(name.id.to_string());
                    }
                },
                Pattern::MatchAs(as_pattern) => {
                    if let Some(pattern) = as_pattern.pattern.as_deref() {
                        pattern_names(pattern, names);
                    }
                    if let Some(name) = as_pattern.name.as_ref() {
                        names.insert(name.id.to_string());
                    }
                },
                Pattern::MatchSequence(sequence) => {
                    for pattern in sequence.patterns.iter() {
                        pattern_names(pattern, names);
                    }
                },
                Pattern::MatchClass(class) => {
                    for pattern in class.arguments.patterns.iter() {
                        pattern_names(pattern, names);
                    }
                    for keyword in class.arguments.keywords.iter() {
                        pattern_names(&keyword.pattern, names);
                    }
                },
                Pattern::MatchOr(or) => {
                    for pattern in or.patterns.iter() {
                        pattern_names(pattern, names);
                    }
                },
                _ => {},
            }
        }
        fn expr_names(expr: &Expr, names: &mut HashSet<String>) {
            let mut visitor = NamedBindings { names };
            visitor.visit_expr(expr);
        }
        fn walk(stmts: &[Stmt], names: &mut HashSet<String>, handlers: &mut HashSet<String>) {
            for stmt in stmts {
                match stmt {
                    Stmt::FunctionDef(def) => {
                        names.insert(def.name.id.to_string());
                        for decorator in def.decorator_list.iter() {
                            expr_names(&decorator.expression, names);
                        }
                        for default in def.parameters.iter().filter_map(|parameter| parameter.default()) {
                            expr_names(default, names);
                        }
                        if def.type_params.is_none() {
                            for annotation in def.parameters.iter().filter_map(|parameter| parameter.annotation()) {
                                expr_names(annotation, names);
                            }
                            if let Some(returns) = def.returns.as_deref() {
                                expr_names(returns, names);
                            }
                        }
                    },
                    Stmt::ClassDef(def) => {
                        names.insert(def.name.id.to_string());
                        for decorator in def.decorator_list.iter() {
                            expr_names(&decorator.expression, names);
                        }
                        if def.type_params.is_none()
                            && let Some(arguments) = def.arguments.as_ref()
                        {
                            for base in arguments.args.iter() {
                                expr_names(base, names);
                            }
                            for keyword in arguments.keywords.iter() {
                                expr_names(&keyword.value, names);
                            }
                        }
                    },
                    Stmt::TypeAlias(alias) => {
                        if let Expr::Name(name) = alias.name.as_ref() {
                            names.insert(name.id.to_string());
                        }
                        if alias.type_params.is_none() {
                            expr_names(&alias.value, names);
                        }
                    },
                    Stmt::Assign(assign) => {
                        for expr in assign.targets.iter() {
                            target(expr, names);
                            expr_names(expr, names);
                        }
                        expr_names(&assign.value, names);
                    },
                    Stmt::AnnAssign(assign) => {
                        target(&assign.target, names);
                        expr_names(&assign.target, names);
                        expr_names(&assign.annotation, names);
                        if let Some(value) = assign.value.as_deref() {
                            expr_names(value, names);
                        }
                    },
                    Stmt::AugAssign(assign) => {
                        target(&assign.target, names);
                        expr_names(&assign.target, names);
                        expr_names(&assign.value, names);
                    },
                    Stmt::Delete(delete) => {
                        for expr in delete.targets.iter() {
                            target(expr, names);
                            expr_names(expr, names);
                        }
                    },
                    Stmt::Expr(expr) => expr_names(&expr.value, names),
                    Stmt::Return(stmt) => {
                        if let Some(value) = stmt.value.as_deref() {
                            expr_names(value, names);
                        }
                    },
                    Stmt::Raise(stmt) => {
                        if let Some(exc) = stmt.exc.as_deref() {
                            expr_names(exc, names);
                        }
                        if let Some(cause) = stmt.cause.as_deref() {
                            expr_names(cause, names);
                        }
                    },
                    Stmt::Assert(stmt) => {
                        expr_names(&stmt.test, names);
                        if let Some(msg) = stmt.msg.as_deref() {
                            expr_names(msg, names);
                        }
                    },
                    Stmt::For(stmt) => {
                        expr_names(&stmt.iter, names);
                        target(&stmt.target, names);
                        expr_names(&stmt.target, names);
                        walk(&stmt.body, names, handlers);
                        walk(&stmt.orelse, names, handlers);
                    },
                    Stmt::While(stmt) => {
                        expr_names(&stmt.test, names);
                        walk(&stmt.body, names, handlers);
                        walk(&stmt.orelse, names, handlers);
                    },
                    Stmt::If(stmt) => {
                        expr_names(&stmt.test, names);
                        walk(&stmt.body, names, handlers);
                        for clause in stmt.elif_else_clauses.iter() {
                            if let Some(test) = clause.test.as_ref() {
                                expr_names(test, names);
                            }
                            walk(&clause.body, names, handlers);
                        }
                    },
                    Stmt::With(stmt) => {
                        for item in stmt.items.iter() {
                            expr_names(&item.context_expr, names);
                            if let Some(vars) = item.optional_vars.as_deref() {
                                target(vars, names);
                                expr_names(vars, names);
                            }
                        }
                        walk(&stmt.body, names, handlers);
                    },
                    Stmt::Try(stmt) => {
                        walk(&stmt.body, names, handlers);
                        for handler in stmt.handlers.iter() {
                            let ExceptHandler::ExceptHandler(handler) = handler;
                            if let Some(type_) = handler.type_.as_ref() {
                                expr_names(type_, names);
                            }
                            let mut handler_names: HashSet<String> = HashSet::default();
                            walk(&handler.body, &mut handler_names, handlers);
                            if let Some(name) = handler.name.as_ref() {
                                // the exception name is bound by the handler scope, not the function
                                handler_names.remove(name.id.as_str());
                                handlers.insert(name.id.to_string());
                            }
                            names.extend(handler_names);
                        }
                        walk(&stmt.orelse, names, handlers);
                        walk(&stmt.finalbody, names, handlers);
                    },
                    Stmt::Match(stmt) => {
                        expr_names(&stmt.subject, names);
                        for case in stmt.cases.iter() {
                            pattern_names(&case.pattern, names);
                            if let Some(guard) = case.guard.as_deref() {
                                expr_names(guard, names);
                            }
                            walk(&case.body, names, handlers);
                        }
                    },
                    Stmt::Import(import) => {
                        for alias in import.names.iter() {
                            if let Some(asname) = alias.asname.as_ref() {
                                names.insert(asname.id.to_string());
                            } else if let Some(first) = alias.name.id.split('.').next() {
                                names.insert(first.to_string());
                            }
                        }
                    },
                    Stmt::ImportFrom(import) => {
                        for alias in import.names.iter() {
                            if alias.name.id == "*" {
                                continue;
                            }
                            let bound = alias.asname.as_ref().unwrap_or(&alias.name);
                            names.insert(bound.id.to_string());
                        }
                    },
                    _ => {},
                }
            }
        }
        let mut names = HashSet::default();
        let mut handlers = HashSet::default();
        walk(stmts, &mut names, &mut handlers);
        let scope = self.current;
        for name in self.scopes[scope].globals.iter() {
            names.remove(name);
        }
        for name in self.scopes[scope].nonlocals.iter() {
            names.remove(name);
        }
        self.scopes[scope].prospective_bindings.extend(names);
        self.scopes[scope].handler_names.extend(handlers);
    }

    /// Whether `test` is a statically known `TYPE_CHECKING` branch at the current position.
    fn type_checking_branch(&self, test: &Expr) -> Option<bool> {
        match test {
            Expr::Name(name) => match self.resolve_typing_name(&name.id) {
                TypingResolution::Binding(TypingBinding::TypeChecking) => Some(true),
                TypingResolution::Unknown if name.id.as_str() == "TYPE_CHECKING" => Some(true),
                _ => None,
            },
            Expr::Attribute(attribute) if attribute.attr.as_str() == "TYPE_CHECKING" => match attribute.value.as_ref() {
                Expr::Name(module) => match self.resolve_typing_name(&module.id) {
                    TypingResolution::Binding(TypingBinding::Module) => Some(true),
                    TypingResolution::Unknown if matches!(module.id.as_str(), "typing" | "typing_extensions") => Some(true),
                    _ => None,
                },
                _ => None,
            },
            Expr::UnaryOp(unary) if unary.op == ruff_python_ast::UnaryOp::Not => {
                self.type_checking_branch(&unary.operand).map(|branch| !branch)
            },
            _ => None,
        }
    }
}

fn pattern_irrefutable(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::MatchAs(as_pattern) => as_pattern.pattern.as_deref().is_none_or(pattern_irrefutable),
        Pattern::MatchOr(or_pattern) => or_pattern.patterns.iter().any(pattern_irrefutable),
        _ => false,
    }
}

/// The names declared `global` / `nonlocal` directly in a scope body (not in nested `def`/`class` scopes).
fn scope_declarations(stmts: &[Stmt]) -> (HashSet<String>, HashSet<String>) {
    fn walk(stmts: &[Stmt], globals: &mut HashSet<String>, nonlocals: &mut HashSet<String>) {
        for stmt in stmts {
            match stmt {
                Stmt::Global(global) => {
                    for name in global.names.iter() {
                        globals.insert(name.id.to_string());
                    }
                },
                Stmt::Nonlocal(nonlocal) => {
                    for name in nonlocal.names.iter() {
                        nonlocals.insert(name.id.to_string());
                    }
                },
                Stmt::For(stmt) => {
                    walk(&stmt.body, globals, nonlocals);
                    walk(&stmt.orelse, globals, nonlocals);
                },
                Stmt::While(stmt) => {
                    walk(&stmt.body, globals, nonlocals);
                    walk(&stmt.orelse, globals, nonlocals);
                },
                Stmt::If(stmt) => {
                    walk(&stmt.body, globals, nonlocals);
                    for clause in stmt.elif_else_clauses.iter() {
                        walk(&clause.body, globals, nonlocals);
                    }
                },
                Stmt::With(stmt) => walk(&stmt.body, globals, nonlocals),
                Stmt::Try(stmt) => {
                    walk(&stmt.body, globals, nonlocals);
                    for handler in stmt.handlers.iter() {
                        let ExceptHandler::ExceptHandler(handler) = handler;
                        walk(&handler.body, globals, nonlocals);
                    }
                    walk(&stmt.orelse, globals, nonlocals);
                    walk(&stmt.finalbody, globals, nonlocals);
                },
                Stmt::Match(stmt) => {
                    for case in stmt.cases.iter() {
                        walk(&case.body, globals, nonlocals);
                    }
                },
                _ => {},
            }
        }
    }
    let mut globals = HashSet::default();
    let mut nonlocals = HashSet::default();
    walk(stmts, &mut globals, &mut nonlocals);
    (globals, nonlocals)
}

fn merge_typing_snapshots(states: &[&TypingSnapshot]) -> TypingSnapshot {
    if states.is_empty() {
        return TypingSnapshot { scopes: vec![] };
    }
    if states.len() == 1 {
        return states[0].clone();
    }
    let first = &states[0].scopes;
    let mut result_scopes = Vec::with_capacity(first.len());
    for (index, entry) in first.iter().enumerate() {
        let entries: Vec<&ScopeTypingSnapshot> = states
            .iter()
            .filter_map(|state| state.scopes.get(index).filter(|other| other.scope == entry.scope))
            .collect();
        if entries.is_empty() {
            continue;
        }
        let mut names: HashSet<String> = HashSet::default();
        for state in entries.iter() {
            for name in state.typing_bindings.keys() {
                names.insert(name.clone());
            }
            for name in state.non_typing_modules.iter() {
                names.insert(name.clone());
            }
        }
        let mut typing_bindings = HashMap::default();
        let mut non_typing_modules = HashSet::default();
        let mut bound: HashSet<String> = HashSet::default();
        for state in entries.iter() {
            for name in state.bound.iter() {
                bound.insert(name.clone());
            }
        }
        let annotation_only: HashSet<String> = bound
            .iter()
            .filter(|name| {
                let mut any_bound = false;
                for state in entries.iter() {
                    if state.bound.contains(*name) {
                        any_bound = true;
                        if !state.annotation_only.contains(*name) {
                            return false;
                        }
                    }
                }
                any_bound
            })
            .cloned()
            .collect();
        for name in names {
            let mut resolutions: Vec<BranchTypingResolution> = Vec::with_capacity(entries.len());
            for state in entries.iter() {
                if let Some(binding) = state.typing_bindings.get(&name) {
                    resolutions.push(BranchTypingResolution::Binding(*binding));
                } else if state.non_typing_modules.contains(&name) {
                    resolutions.push(BranchTypingResolution::ImportedModule);
                } else {
                    resolutions.push(BranchTypingResolution::Other);
                }
            }
            let first_resolution = resolutions[0];
            if resolutions.iter().all(|resolution| *resolution == first_resolution) {
                match first_resolution {
                    BranchTypingResolution::Binding(binding) => {
                        typing_bindings.insert(name, binding);
                    },
                    BranchTypingResolution::ImportedModule => {
                        non_typing_modules.insert(name);
                    },
                    BranchTypingResolution::Other => {},
                }
            }
        }
        let star_import = entries.iter().all(|state| state.star_import);
        result_scopes.push(ScopeTypingSnapshot {
            scope: entry.scope,
            typing_bindings,
            non_typing_modules,
            star_import,
            bound,
            annotation_only,
        });
    }
    TypingSnapshot { scopes: result_scopes }
}

fn merge_try_typing_snapshots(primary: &TypingSnapshot, alternatives: &[TypingSnapshot]) -> TypingSnapshot {
    if alternatives.is_empty() {
        return primary.clone();
    }
    let mut refs: Vec<&TypingSnapshot> = Vec::with_capacity(alternatives.len() + 1);
    refs.push(primary);
    for alternative in alternatives.iter() {
        refs.push(alternative);
    }
    let mut merged = merge_typing_snapshots(&refs);
    for (index, primary_entry) in primary.scopes.iter().enumerate() {
        let Some(merged_entry) = merged.scopes.get_mut(index) else { continue };
        if merged_entry.scope != primary_entry.scope {
            continue;
        }
        let mut names: HashSet<String> = HashSet::default();
        for state in refs.iter() {
            if let Some(entry) = state.scopes.get(index)
                && entry.scope == primary_entry.scope
            {
                for name in entry.typing_bindings.keys() {
                    names.insert(name.clone());
                }
                for name in entry.non_typing_modules.iter() {
                    names.insert(name.clone());
                }
            }
        }
        for name in names {
            if let Some(binding) = primary_entry.typing_bindings.get(&name).copied() {
                merged_entry.non_typing_modules.remove(&name);
                merged_entry.typing_bindings.insert(name, binding);
            } else if primary_entry.non_typing_modules.contains(&name) {
                merged_entry.typing_bindings.remove(&name);
                merged_entry.non_typing_modules.insert(name);
            }
        }
    }
    merged
}

/// The names bound by assignment expressions in an expression (`x` of `(x := value)`), outside lambdas (their body
/// is another scope) and inside comprehensions (a named expression there binds the enclosing scope).
struct NamedBindings<'a> {
    names: &'a mut HashSet<String>,
}

impl<'a> Visitor<'a> for NamedBindings<'_> {
    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Named(named) => {
                if let Expr::Name(name) = named.target.as_ref() {
                    self.names.insert(name.id.to_string());
                }
                self.visit_expr(&named.value);
            },
            Expr::Lambda(lambda) => {
                if let Some(parameters) = lambda.parameters.as_ref() {
                    for default in parameters.iter().filter_map(|parameter| parameter.default()) {
                        self.visit_expr(default);
                    }
                }
            },
            _ => visitor::walk_expr(self, expr),
        }
    }
}

impl<'a> Visitor<'a> for Builder<'_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if self.passes_over(stmt.range()) {
            if self.only.is_some() {
                self.visit_stmt_for_bindings(stmt);
            }
            return;
        }
        match stmt {
            Stmt::FunctionDef(def) => {
                for decorator in def.decorator_list.iter() {
                    self.visit_decorator(decorator);
                }
                self.visit_defaults(&def.parameters);
                let outer = self.current;
                let annotation_scope = if def.type_params.is_some() {
                    self.push_type_params(def.type_params.as_deref());
                    self.current
                } else {
                    outer
                };
                self.visit_parameter_annotations(&def.parameters);
                if let Some(returns) = def.returns.as_ref() {
                    self.visit_in_annotation(returns, true);
                }
                // the def name is bound in the outer scope after its header expressions
                self.current = outer;
                self.add(&def.name.id, def.name.range(), NameKind::Plain, true);
                self.current = annotation_scope;
                let previous_deferred = self.deferred;
                self.push(ScopeKind::Function, Some(def.name.range()));
                let function_scope = self.current;
                let (globals, nonlocals) = scope_declarations(&def.body);
                self.scopes[function_scope].globals.extend(globals);
                self.scopes[function_scope].nonlocals.extend(nonlocals);
                self.collect_prospective(&def.body);
                self.bind_parameters(&def.parameters);
                for decorator in def.decorator_list.iter() {
                    self.visit_routes(&decorator.expression);
                }
                // function bodies execute after the module has loaded
                self.deferred = true;
                self.visit_body(&def.body);
                self.current = outer;
                self.deferred = previous_deferred;
            },
            Stmt::ClassDef(def) => {
                for decorator in def.decorator_list.iter() {
                    self.visit_decorator(decorator);
                }
                let outer = self.current;
                let annotation_scope = if def.type_params.is_some() {
                    self.push_type_params(def.type_params.as_deref());
                    self.current
                } else {
                    outer
                };
                if let Some(arguments) = def.arguments.as_ref() {
                    // a generic base names types: its strings are forward references (`Base["Thing"]`)
                    for base in arguments.args.iter() {
                        self.visit_in_annotation(base, base.is_subscript_expr());
                    }
                    for keyword in arguments.keywords.iter() {
                        self.visit_in_annotation(&keyword.value, false);
                    }
                }
                // the class name is bound in the outer scope after its header expressions
                self.current = outer;
                self.add(&def.name.id, def.name.range(), NameKind::Plain, true);
                self.current = annotation_scope;
                let previous_deferred = self.deferred;
                self.push(ScopeKind::Class, Some(def.name.range()));
                let class_scope = self.current;
                let (globals, nonlocals) = scope_declarations(&def.body);
                self.scopes[class_scope].globals.extend(globals);
                self.scopes[class_scope].nonlocals.extend(nonlocals);
                self.visit_body(&def.body);
                self.current = outer;
                self.deferred = previous_deferred;
            },
            Stmt::TypeAlias(alias) => {
                self.visit_expr(&alias.name);
                let outer = self.current;
                let previous_deferred = self.deferred;
                // PEP 695 type alias values (and their annotation scope) are lazy
                self.deferred = true;
                if alias.type_params.is_some() {
                    self.push_type_params(alias.type_params.as_deref());
                }
                self.visit_in_annotation(&alias.value, true);
                self.current = outer;
                self.deferred = previous_deferred;
            },
            Stmt::Global(global) => {
                for name in global.names.iter() {
                    let scope = self.body();
                    self.scopes[scope].globals.insert(name.id.to_string());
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
            Stmt::Import(import) => self.bind_import_aliases(&import.names),
            Stmt::ImportFrom(import) => {
                let from_typing = import.level == 0
                    && import.module.as_ref().is_some_and(|module| matches!(module.id.as_str(), "typing" | "typing_extensions"));
                self.bind_import_from_aliases(from_typing, &import.names);
            },
            // `Things: TypeAlias = "Thing | None"`
            Stmt::AnnAssign(assign) if assign.value.is_some()
                && (matches!(assign.annotation.as_ref(), Expr::Name(name) if name.id == "TypeAlias")
                    || matches!(assign.annotation.as_ref(), Expr::Attribute(attribute) if attribute.attr.as_str() == "TypeAlias")) => {
                        self.visit_expr(&assign.annotation);
                        self.visit_expr(&assign.target);
                        if let Some(value) = assign.value.as_deref() {
                            self.visit_in_annotation(value, true);
                        }
                    },
            Stmt::Assign(assign) => {
                if assign.targets.iter().any(|target| self.is_all(target)) {
                    self.visit_all(&assign.value);
                }
                let alias = self.typing_binding_of_expr(&assign.value);
                let imported_module = alias.is_none() && self.is_imported_module_expr(&assign.value);
                visitor::walk_stmt(self, stmt);
                if let Some(binding) = alias {
                    for target in assign.targets.iter() {
                        if let Expr::Name(name) = target {
                            self.set_typing_binding(&name.id, Some(binding));
                        }
                    }
                } else if imported_module {
                    for target in assign.targets.iter() {
                        if let Expr::Name(name) = target {
                            self.set_module_import(&name.id);
                        }
                    }
                }
            },
            Stmt::AnnAssign(assign) => {
                if self.is_all(&assign.target)
                    && let Some(value) = assign.value.as_ref()
                {
                    self.visit_all(value);
                }
                let annotation_only = assign.value.is_none();
                let alias = assign.value.as_deref().and_then(|value| self.typing_binding_of_expr(value));
                let imported_module = alias.is_none()
                    && assign.value.as_deref().is_some_and(|value| self.is_imported_module_expr(value));
                let target_name = match assign.target.as_ref() {
                    Expr::Name(name) => Some(name),
                    _ => None,
                };
                if let Some(value) = assign.value.as_deref() {
                    self.visit_expr(value);
                }
                self.visit_in_annotation(&assign.annotation, true);
                let previous_resolution = if annotation_only {
                    target_name.map(|name| self.resolve_typing_name(&name.id))
                } else {
                    None
                };
                let annotation_declaration = if annotation_only {
                    target_name.map(|name| {
                        let scope = self.mutation_scope_for(&name.id);
                        let declaration_only = matches!(self.scopes[scope].kind, ScopeKind::Module | ScopeKind::Class)
                            && (!self.scopes[scope].bound.contains(name.id.as_str()) || self.scopes[scope].annotation_only.contains(name.id.as_str()));
                        (scope, declaration_only)
                    })
                } else {
                    None
                };
                self.visit_expr(&assign.target);
                if let Some(name) = target_name {
                    if assign.value.is_some() {
                        if let Some(binding) = alias {
                            self.set_typing_binding(&name.id, Some(binding));
                        } else if imported_module {
                            self.set_module_import(&name.id);
                        }
                    } else if let Some(resolution) = previous_resolution {
                        self.restore_typing_resolution_target(&name.id, resolution);
                    }
                    if let Some((scope, true)) = annotation_declaration {
                        self.scopes[scope].annotation_only.insert(name.id.to_string());
                    }
                }
            },
            Stmt::For(stmt) => {
                self.visit_expr(&stmt.iter);
                let base = self.snapshot_typing();
                self.restore_typing_snapshot(&base);
                self.visit_expr(&stmt.target);
                self.visit_body(&stmt.body);
                let mut states = vec![base.clone(), self.snapshot_typing()];
                if !stmt.orelse.is_empty() {
                    self.restore_typing_snapshot(&base);
                    self.visit_body(&stmt.orelse);
                    states.push(self.snapshot_typing());
                }
                let merged = if states.len() == 1 {
                    states.pop().unwrap()
                } else {
                    let refs: Vec<&TypingSnapshot> = states.iter().collect();
                    merge_typing_snapshots(&refs)
                };
                self.restore_typing_snapshot(&merged);
            },
            Stmt::While(stmt) => {
                self.visit_expr(&stmt.test);
                let base = self.snapshot_typing();
                self.restore_typing_snapshot(&base);
                self.visit_body(&stmt.body);
                let mut states = vec![base.clone(), self.snapshot_typing()];
                if !stmt.orelse.is_empty() {
                    self.restore_typing_snapshot(&base);
                    self.visit_body(&stmt.orelse);
                    states.push(self.snapshot_typing());
                }
                let merged = if states.len() == 1 {
                    states.pop().unwrap()
                } else {
                    let refs: Vec<&TypingSnapshot> = states.iter().collect();
                    merge_typing_snapshots(&refs)
                };
                self.restore_typing_snapshot(&merged);
            },
            Stmt::If(stmt) => {
                let initial_branch = self.type_checking_branch(&stmt.test);
                self.visit_expr(&stmt.test);
                let after_test = self.snapshot_typing();
                let mut tests_chain_state = after_test.clone();
                let mut runtime_reaches_test = true;
                let mut runtime_states: Vec<TypingSnapshot> = vec![];
                let runtime_body = {
                    let reaches = runtime_reaches_test && initial_branch != Some(true);
                    runtime_reaches_test = runtime_reaches_test && initial_branch != Some(false);
                    reaches
                };
                self.restore_typing_snapshot(&tests_chain_state);
                let bound_before = (!runtime_body).then(|| self.snapshot_bound());
                self.visit_body(&stmt.body);
                if let Some(bound) = bound_before {
                    self.restore_bound(&bound);
                }
                if runtime_body {
                    runtime_states.push(self.snapshot_typing());
                }
                let mut has_else = false;
                for clause in stmt.elif_else_clauses.iter() {
                    self.restore_typing_snapshot(&tests_chain_state);
                    if let Some(test) = clause.test.as_ref() {
                        let branch = self.type_checking_branch(test);
                        let runtime_body = {
                            let reaches = runtime_reaches_test && branch != Some(true);
                            runtime_reaches_test = runtime_reaches_test && branch != Some(false);
                            reaches
                        };
                        self.visit_expr(test);
                        tests_chain_state = self.snapshot_typing();
                        let bound_before = (!runtime_body).then(|| self.snapshot_bound());
                        self.visit_body(&clause.body);
                        if let Some(bound) = bound_before {
                            self.restore_bound(&bound);
                        }
                        if runtime_body {
                            runtime_states.push(self.snapshot_typing());
                        }
                    } else {
                        has_else = true;
                        let runtime_body = runtime_reaches_test;
                        let bound_before = (!runtime_body).then(|| self.snapshot_bound());
                        self.visit_body(&clause.body);
                        if let Some(bound) = bound_before {
                            self.restore_bound(&bound);
                        }
                        if runtime_body {
                            runtime_states.push(self.snapshot_typing());
                        }
                    }
                }
                if !has_else && runtime_reaches_test {
                    runtime_states.push(tests_chain_state.clone());
                }
                let merged = if runtime_states.is_empty() {
                    after_test
                } else if runtime_states.len() == 1 {
                    runtime_states.pop().unwrap()
                } else {
                    let refs: Vec<&TypingSnapshot> = runtime_states.iter().collect();
                    merge_typing_snapshots(&refs)
                };
                self.restore_typing_snapshot(&merged);
            },
            Stmt::Try(stmt) => {
                let before = self.snapshot_typing();
                self.visit_body(&stmt.body);
                let mut chain_state = self.snapshot_typing();
                if !stmt.orelse.is_empty() {
                    self.visit_body(&stmt.orelse);
                    chain_state = self.snapshot_typing();
                }
                let mut handler_states: Vec<TypingSnapshot> = vec![];
                for handler in stmt.handlers.iter() {
                    let ExceptHandler::ExceptHandler(handler) = handler;
                    self.restore_typing_snapshot(&before);
                    if let Some(type_) = handler.type_.as_ref() {
                        self.visit_expr(type_);
                    }
                    let previous = self.current;
                    if let Some(name) = handler.name.as_ref() {
                        let body = self.body();
                        if !self.scopes[body].globals.contains(name.id.as_str())
                            && !self.scopes[body].nonlocals.contains(name.id.as_str())
                        {
                            self.push(ScopeKind::Handler, None);
                            let scope = self.current;
                            self.scopes[scope].names.insert(name.id.to_string());
                            self.scopes[scope].bound.insert(name.id.to_string());
                        }
                        self.add(&name.id, name.range(), NameKind::Plain, true);
                    }
                    self.visit_body(&handler.body);
                    self.current = previous;
                    handler_states.push(self.snapshot_typing());
                }
                let merged = merge_try_typing_snapshots(&chain_state, &handler_states);
                self.restore_typing_snapshot(&merged);
                self.visit_body(&stmt.finalbody);
            },
            Stmt::Match(stmt) => {
                self.visit_expr(&stmt.subject);
                let base = self.snapshot_typing();
                let mut states: Vec<TypingSnapshot> = vec![];
                let mut irrefutable = false;
                for case in stmt.cases.iter() {
                    if pattern_irrefutable(&case.pattern) && case.guard.is_none() {
                        irrefutable = true;
                    }
                    self.restore_typing_snapshot(&base);
                    self.visit_pattern(&case.pattern);
                    if let Some(guard) = case.guard.as_deref() {
                        self.visit_expr(guard);
                    }
                    self.visit_body(&case.body);
                    states.push(self.snapshot_typing());
                }
                if !irrefutable {
                    states.push(base.clone());
                }
                let merged = if states.is_empty() {
                    base
                } else if states.len() == 1 {
                    states.pop().unwrap()
                } else {
                    let refs: Vec<&TypingSnapshot> = states.iter().collect();
                    merge_typing_snapshots(&refs)
                };
                self.restore_typing_snapshot(&merged);
            },
            _ => {
                match stmt {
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
        if !self.bindings_pass && self.passes_over(expr.range()) {
            if self.only.is_some() {
                self.visit_expr_for_bindings(expr);
            }
            return;
        }
        match expr {
            Expr::Name(name) => self.add(&name.id, name.range(), NameKind::Plain, !matches!(name.ctx, ExprContext::Load)),
            Expr::Attribute(attribute) => {
                if self.in_annotation {
                    self.add_attribute(attribute);
                }
                self.visit_expr(&attribute.value);
            },
            Expr::Named(named) => {
                let alias = self.typing_binding_of_expr(&named.value);
                let imported_module = alias.is_none() && self.is_imported_module_expr(&named.value);
                self.visit_expr(&named.value);
                // bound outside the comprehensions
                let previous = self.current;
                while self.scopes[self.current].kind == ScopeKind::Comprehension && let Some(parent) = self.scopes[self.current].parent {
                    self.current = parent;
                }
                self.visit_expr(&named.target);
                if let Expr::Name(name) = named.target.as_ref() {
                    if let Some(binding) = alias {
                        self.set_typing_binding(&name.id, Some(binding));
                    } else if imported_module {
                        self.set_module_import(&name.id);
                    }
                }
                self.current = previous;
            },
            Expr::Lambda(lambda) => {
                if let Some(parameters) = lambda.parameters.as_ref() {
                    self.visit_defaults(parameters);
                }
                if self.bindings_pass {
                    return;
                }
                let previous = self.current;
                let previous_deferred = self.deferred;
                self.push(ScopeKind::Function, None);
                let mut names = HashSet::default();
                {
                    let mut collector = NamedBindings { names: &mut names };
                    collector.visit_expr(&lambda.body);
                }
                self.scopes[self.current].prospective_bindings.extend(names);
                if let Some(parameters) = lambda.parameters.as_ref() {
                    self.bind_parameters(parameters);
                }
                self.deferred = true;
                self.visit_in_annotation(&lambda.body, false);
                self.current = previous;
                self.deferred = previous_deferred;
            },
            Expr::ListComp(comp) => self.visit_generators(&comp.generators, &[&comp.elt]),
            Expr::SetComp(comp) => self.visit_generators(&comp.generators, &[&comp.elt]),
            Expr::Generator(comp) => self.visit_generators(&comp.generators, &[&comp.elt]),
            Expr::DictComp(comp) => {
                let elements: Vec<&Expr> = comp.key.as_deref().into_iter().chain(std::iter::once(comp.value.as_ref())).collect();
                self.visit_generators(&comp.generators, &elements);
            },
            Expr::StringLiteral(string) if self.in_annotation => {
                if self.bindings_pass {
                    return;
                }
                if self.annotation_depth > 0 {
                    // a string inside an annotation written as a string (`"list['Item']"`): its value was parsed
                    // with the outer string, its ranges are already in the file
                    if let Some(parsed) = self.pending_nested.remove(&string.range) {
                        self.visit_parsed_annotation(parsed);
                    }
                } else if let Some(parsed) = crate::features::ast_utils::parse_annotation_string(string, self.text) {
                    self.visit_parsed_annotation(parsed);
                }
            },
            Expr::Subscript(subscript) => {
                let form = self.special_form_of_expr(&subscript.value);
                if !self.bindings_pass && self.records_range(subscript.range()) && let Some(form) = form {
                    self.typing_subscripts.insert(subscript.range(), form);
                }
                self.visit_expr(&subscript.value);
                let slice = subscript.slice.as_ref();
                // outside a type expression (`Things = Annotated[...]`) a `typing` subscript is a type alias
                let in_type_expression = self.in_annotation || self.value_context == 0;
                match form {
                    Some(TypingSpecialForm::Literal) => {
                        // the values of `Literal[...]` are never annotations
                        self.value_context += 1;
                        self.visit_in_annotation(slice, false);
                        self.value_context -= 1;
                    },
                    Some(TypingSpecialForm::Annotated) if in_type_expression => {
                        if let Expr::Tuple(tuple) = slice {
                            for (index, elt) in tuple.elts.iter().enumerate() {
                                if index == 0 {
                                    self.visit_in_annotation(elt, true);
                                } else {
                                    // only the first argument is the annotation; the metadata is a value
                                    self.value_context += 1;
                                    self.visit_in_annotation(elt, false);
                                    self.value_context -= 1;
                                }
                            }
                        } else {
                            self.visit_in_annotation(slice, true);
                        }
                    },
                    Some(TypingSpecialForm::Annotated) => {
                        self.visit_in_annotation(slice, false);
                    },
                    Some(TypingSpecialForm::Union | TypingSpecialForm::Optional | TypingSpecialForm::ClassVar) => {
                        if in_type_expression {
                            // a type alias: `Things = Union['Thing', None]`
                            self.visit_in_annotation(slice, true);
                        } else {
                            self.visit_in_annotation(slice, false);
                        }
                    },
                    None => {
                        if self.in_annotation {
                            self.visit_expr(slice);
                        } else {
                            self.visit_in_annotation(slice, false);
                        }
                    },
                }
            },
            Expr::Call(call) => {
                self.visit_in_annotation(&call.func, false);
                let typing_binding = self.typing_binding_of_expr(&call.func);
                let is_cast = matches!(typing_binding, Some(TypingBinding::Cast | TypingBinding::CompatCast));
                let classification = self.classify_cast_call(&call.func);
                // `true` definitely typing.cast, `false` a definitively shadowed/non-cast binding of `cast` or a
                // known cast alias; absent when evaluation may resolve an unresolved/imported callee.
                if !self.bindings_pass && self.records_range(call.range()) && let Some(is_cast) = classification {
                    self.cast_calls.insert(call.range(), is_cast);
                }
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
                    let is_cast_type = is_cast && keyword.arg.as_ref().is_some_and(|arg| arg.as_str() == "typ");
                    self.visit_in_annotation(&keyword.value, is_type || is_cast_type);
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
        let scopes_len = self.scopes.len();
        if !self.scopes[body].globals.contains(name.id.as_str()) && !self.scopes[body].nonlocals.contains(name.id.as_str()) {
            self.push(ScopeKind::Handler, None);
            let scope = self.current;
            self.scopes[scope].names.insert(name.id.to_string());
            self.scopes[scope].bound.insert(name.id.to_string());
        }
        self.add(&name.id, name.range(), NameKind::Plain, true);
        self.visit_body(&handler.body);
        self.current = previous;
        if self.bindings_pass {
            self.scopes.truncate(scopes_len);
        }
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

    /// `nonlocal` means the nearest enclosing function that binds the name, not one that only reads it.
    #[test]
    fn test_nonlocal_through_a_function() {
        let text = "def f():\n    import json\n    def g():\n        def h():\n            nonlocal json\n            json = 2\n        h()\n        return json\n    return g()\n";
        for nth in 0..4 {
            assert_eq!(same(text, "json", nth), ["2:11", "5:21", "6:12", "8:15"]);
        }
        // the function between binds the name, further down
        let text = "def f():\n    x = 0\n    def g():\n        def h():\n            nonlocal x\n            x = 2\n        x = 1\n    return x\n";
        assert_eq!(same(text, "x = 0", 0), ["2:4", "8:11"]);
        assert_eq!(same(text, "x = 2", 0), ["5:21", "6:12", "7:8"]);
        // the function binds it only by a handler
        let text = "e = 5\ndef f():\n    try: g()\n    except E as e: pass\n    def h():\n        nonlocal e\n        e = 1\n    h()\n    return e\n";
        assert_eq!(same(text, "e = 5", 0), ["1:0"]);
        assert_eq!(same(text, "e = 1", 0), ["6:17", "7:8", "9:11"]);
        // no function binds it
        let text = "x = 5\ndef f():\n    def h():\n        nonlocal x\n        x = 1\n";
        assert_eq!(same(text, "x = 5", 0), ["1:0"]);
    }

    /// `global` in the body of a class is about that body only: its methods see the name of the function around.
    #[test]
    fn test_global_in_a_class() {
        let text = "string = 0\ndef f():\n    import string\n    class A:\n        global string\n        string = 2\n        def m(self): return string\n    return A\n";
        assert_eq!(same(text, "string", 0), ["1:0", "5:15", "6:8"]);
        assert_eq!(same(text, "string", 1), ["3:11", "7:28"]);
        assert_eq!(same(text, "string", 4), ["3:11", "7:28"]);
    }

    #[test]
    fn test_classes_and_globals() {
        let text = "y = 1\nclass C:\n    y = y\n    z = [y for _ in y]\n    def m(self, p: 'C') -> \"list[C]\":\n        global y\n        y = 2\n        return y\n";
        assert_eq!(same(text, "y", 0), ["1:0", "4:9", "6:15", "7:8", "8:15"]);
        assert_eq!(same(text, "y = y", 0), ["3:4", "3:8", "4:20"]);
        assert_eq!(same(text, "C:", 0), ["2:6", "5:20", "5:33"]);
    }

    #[test]
    fn test_type_checking_branch() {
        let text = "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from a import X as Y\nelse:\n    Z = 1\ndef f(y: 'Y', z: Y): return Z\n";
        let expected = ["3:23", "6:10", "6:17"];
        for nth in 0..3 {
            let start = ["Y\n", "Y'", "Y)"][nth];
            assert_eq!(same(text, start, 0), expected, "{start:?}");
        }
        assert_eq!(same(text, "Z =", 0), ["5:4", "6:28"]);
        // in a function
        let text = "import typing\ndef g():\n    if typing.TYPE_CHECKING:\n        from a import X\n    x: 'X' = 1\n";
        assert_eq!(same(text, "X\n", 0), ["4:22", "5:8"]);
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
        // `cast` is not imported: its first argument is not an annotation context (nor is the `Literal` value or the
        // `Annotated` metadata)
        assert_eq!(same(text, "A[", 0), ["1:12", "3:6", "4:35", "5:21", "6:37"]);
        assert_eq!(same(text, "B[", 0), ["1:17", "5:5"]);
        assert_eq!(same(text, "f(x", 0), ["2:13", "6:4"]);
    }

    /// The identifiers of the expressions parsed from the string annotations of `text`.
    fn annotation_names(text: &str) -> Vec<String> {
        let scopes = PythonScopes::of_text(text);
        let mut names = vec![];
        struct Names<'a>(&'a mut Vec<String>);
        impl<'b> Visitor<'b> for Names<'_> {
            fn visit_expr(&mut self, expr: &'b Expr) {
                if let Expr::Name(name) = expr {
                    self.0.push(name.id.to_string());
                }
                visitor::walk_expr(self, expr);
            }
        }
        for expr in scopes.string_annotations(text) {
            Names(&mut names).visit_expr(expr);
        }
        names
    }

    /// Checks that every positive annotation name appears exactly once and no negative one appears.
    fn assert_annotation_items(text: &str, positive: &[&str], negative: &[&str]) {
        let names = annotation_names(text);
        for expected in positive {
            assert_eq!(
                names.iter().filter(|name| name.as_str() == *expected).count(),
                1,
                "expected {expected} once in {names:?}"
            );
        }
        for unexpected in negative {
            assert!(!names.iter().any(|name| name == unexpected), "unexpected {unexpected} in {names:?}");
        }
    }

    #[test]
    fn test_cast_annotation_contexts() {
        let text = r#"import typing
import typing_extensions
import typing_extensions as te
from typing import cast
from typing import cast as alias
te_alias = cast
mod_alias = te

def f(x):
    a = typing.cast('T1', x)
    b = typing_extensions.cast('T2', x)
    c = te.cast('T3', x)
    d = cast('T4', x)
    e = alias('T5', x)
    f = te_alias('T6', x)
    g = mod_alias.cast('T7', x)
    h = typing.cast("list['T8']", x)
    i = typing.cast('T9', 'not_type')
    j = typing.cast("Literal['T10']", x)
    k = typing.cast("Annotated['T11', 'T12']", x)
    return a, b, c, d, e, f, g, h, i, j, k

def shadowed(x):
    cast = x
    return cast('N1', x)

def prospective(x):
    y = cast('N2', x)
    cast = x
    return y

def parameter(cast, x):
    return cast('N3', x)

def local_alias(x):
    short = typing.cast
    return short('T13', x)

def shadowed_module(x):
    typing = x
    return typing.cast('N4', x)
"#;
        let names = annotation_names(text);
        for expected in ["T1", "T2", "T3", "T4", "T5", "T6", "T7", "T8", "T9", "T11", "T13"] {
            assert!(names.iter().any(|name| name == expected), "missing {expected} in {names:?}");
        }
        for negative in ["N1", "N2", "N3", "N4", "T10", "T12", "not_type"] {
            assert!(!names.iter().any(|name| name == negative), "unexpected {negative} in {names:?}");
        }
    }

    /// The expression parsed from the string annotation at `offset`.
    fn string_annotation_at_text(text: &str, offset: usize) -> Option<Expr> {
        let parsed = ruff_python_parser::parse_unchecked_source(text, ruff_python_ast::PySourceType::Python);
        PythonScopes::string_annotation_at(&parsed.syntax().body, text, TextSize::new(offset as u32))
    }

    #[test]
    fn test_cast_keyword_typ_annotation() {
        let text = r#"from typing import cast
import typing

def f(x):
    a = cast(typ="KwItem", val=x)
    b = typing.cast("PosItem", val=x)
    c = cast(typ="KwItem2", val="NotType")
    d = typing.cast("PosItem2", "NotType2")
    return a, b, c, d
"#;
        let names = annotation_names(text);
        for expected in ["KwItem", "PosItem", "KwItem2", "PosItem2"] {
            assert!(names.iter().any(|name| name == expected), "missing {expected} in {names:?}");
        }
        for negative in ["NotType", "NotType2"] {
            assert!(!names.iter().any(|name| name == negative), "unexpected {negative} in {names:?}");
        }
    }

    #[test]
    fn test_cast_reexport_star_and_shadows() {
        let reexport = r#"from .compat import cast
from compat import cast as c

def f(x):
    return cast("Reexport", x), c("ReexportAlias", x)
"#;
        let names = annotation_names(reexport);
        assert_eq!(names, ["Reexport", "ReexportAlias"], "re-exported cast annotations");

        let star = r#"from typing import *

def f(x):
    return cast("StarItem", x)
"#;
        assert_eq!(annotation_names(star), ["StarItem"]);

        let late_star = r#"def f(x):
    return cast("LateStar", x)
from x import *
"#;
        assert_eq!(annotation_names(late_star), ["LateStar"]);

        let shadows = r#"from x import something_else as cast
from typing import cast as assigned
from typing import cast as kept
assigned = lambda t, v: v

def f(cast, x):
    return cast("ShadowParam", x), assigned("ShadowAssigned", x), kept("KeptControl", x)
"#;
        let names = annotation_names(shadows);
        assert_eq!(names, ["KeptControl"], "only the unshadowed imported cast is an annotation context");
        for negative in ["ShadowParam", "ShadowAssigned"] {
            assert!(!names.iter().any(|name| name == negative), "unexpected {negative} in {names:?}");
        }

        // an unresolved name or module attribute is not entered as `false`: evaluation can still resolve it
        let resolved = PythonScopes::of_text("from typing import cast\ndef f(x):\n    return cast('ResolvedControl', x)\n");
        assert_eq!(resolved.cast_calls().len(), 1);
        assert_eq!(resolved.cast_calls().values().copied().collect::<Vec<_>>(), [true]);
        assert!(PythonScopes::of_text("def f(x):\n    return cast('T', x)\n").cast_calls().is_empty());
        assert!(PythonScopes::of_text("import compat\ndef f(x):\n    return compat.cast('T', x)\n").cast_calls().is_empty());
    }

    #[test]
    fn test_cast_module_order_for_function_bodies() {
        let late = r#"def f(x):
    return cast("LateItem", x)
from typing import cast
"#;
        assert_eq!(annotation_names(late), ["LateItem"]);
        assert_eq!(cast_call_status_at(late, "cast(\"LateItem\""), Some(true));
        let expr = string_annotation_at_text(late, late.find("LateItem").unwrap()).unwrap();
        assert!(matches!(&expr, Expr::Name(name) if name.id.as_str() == "LateItem"), "{expr:?}");

        let shadowed_later = r#"from typing import cast
from typing import cast as kept
def f(x):
    return cast("ShadowedItem", x), kept("KeptItem", x)
def cast(t, v):
    return v
"#;
        assert_eq!(annotation_names(shadowed_later), ["KeptItem"]);
        assert_eq!(cast_call_status_at(shadowed_later, "cast(\"ShadowedItem\""), Some(false));
        assert_eq!(cast_call_status_at(shadowed_later, "kept(\"KeptItem\""), Some(true));
        assert!(string_annotation_at_text(shadowed_later, shadowed_later.find("ShadowedItem").unwrap()).is_none());

        // module-level expressions keep text order: the import after them is not seen
        let top_before = r#"x = cast("TopBefore", y)
from typing import cast
def f(x):
    return cast("AfterImport", x)
"#;
        assert_eq!(annotation_names(top_before), ["AfterImport"]);
        assert_eq!(cast_call_status_at(top_before, "cast(\"TopBefore\""), None);
        assert_eq!(cast_call_status_at(top_before, "cast(\"AfterImport\""), Some(true));
    }

    #[test]
    fn test_literal_annotated_aliases_and_shadowing() {
        let text = r#"from typing import Annotated as A, ClassVar as C, Literal as L, Optional as O, Union as U
import typing as t
LiteralAlias = L
OptAlias = O
AliasUnion = U["TypeAliasUnion"]

def f():
    a: L["NotLit1"]
    b: A["AnnotatedItem", "NotMetadata"]
    c: LiteralAlias["NotLit2"]
    d: t.Literal["NotLit3"]
    e: "L['NotLit4']"
    f: U["UnionItem"]
    g: C["ClassVarItem"]
    h: OptAlias["OptionalItem"]
    i: t.Annotated["TypingAnnotatedItem", "NotTypingMetadata"]
"#;
        let names = annotation_names(text);
        for expected in ["TypeAliasUnion", "AnnotatedItem", "UnionItem", "ClassVarItem", "OptionalItem", "TypingAnnotatedItem"] {
            assert!(names.iter().any(|name| name == expected), "missing {expected} in {names:?}");
        }
        for negative in ["NotLit1", "NotMetadata", "NotLit2", "NotLit3", "NotLit4", "NotTypingMetadata"] {
            assert!(!names.iter().any(|name| name == negative), "unexpected {negative} in {names:?}");
        }

        let shadowed = r#"from typing import Annotated as A, Literal as L
Bad = L
Bad = int
L = int
A = tuple

def f():
    a: Bad["ShadowedAlias"]
    b: L["ShadowedL"]
    c: A["ShadowedA", "ShadowedMeta"]
"#;
        let names = annotation_names(shadowed);
        for expected in ["ShadowedAlias", "ShadowedL", "ShadowedA", "ShadowedMeta"] {
            assert!(names.iter().any(|name| name == expected), "missing {expected} in {names:?}");
        }

        let text = "from typing import Literal as L\nclass H:\n    x: \"L['Item']\"\n";
        let expr = string_annotation_at_text(text, text.find("Item").unwrap()).unwrap();
        assert!(matches!(&expr, Expr::Subscript(_)), "{expr:?}");
    }

    #[test]
    fn test_scoped_and_full_match_walrus_handler() {
        let matched = r#"from typing import cast
match x:
    case cast:
        pass
class C:
    y: "cast('MatchItem', x)"
"#;
        assert!(!annotation_names(matched).iter().any(|name| name == "MatchItem"));
        let expr = string_annotation_at_text(matched, matched.find("MatchItem").unwrap()).unwrap();
        assert!(matches!(&expr, Expr::Call(_)), "{expr:?}");

        let walrus = r#"from typing import cast
if (cast := lambda t, v: v):
    pass
class C:
    y: "cast('WalrusItem', x)"
"#;
        assert!(!annotation_names(walrus).iter().any(|name| name == "WalrusItem"));
        let expr = string_annotation_at_text(walrus, walrus.find("WalrusItem").unwrap()).unwrap();
        assert!(matches!(&expr, Expr::Call(_)), "{expr:?}");

        let handler = r#"from typing import cast
try:
    pass
except Exception as cast:
    pass
class C:
    y: "cast('HandlerItem', x)"
"#;
        assert!(annotation_names(handler).iter().any(|name| name == "HandlerItem"));
        let expr = string_annotation_at_text(handler, handler.find("HandlerItem").unwrap()).unwrap();
        assert!(matches!(&expr, Expr::Name(name) if name.id.as_str() == "HandlerItem"), "{expr:?}");

        let handler_text = "def f():\n    try: pass\n    except E as e:\n        e\n";
        let scopes = PythonScopes::of_text(handler_text);
        let start = handler_text.find("as e").unwrap() + 3;
        let occurrence = scopes.at(TextSize::new(start as u32)).unwrap();
        assert_eq!(occurrence.name, "e");
        let scope = scopes.binding(occurrence).unwrap();
        assert_eq!(scopes.kind(scope), ScopeKind::Handler);
    }

    #[test]
    fn test_attribute_occurrence_in_string_annotation() {
        let text = "class Outer:\n    class Inner:\n        pass\nx: \"Outer.\\u0049nner\"\ny: \"Outer.\" \"Inner\"\n";
        let scopes = PythonScopes::of_text(text);
        let escaped = text.find("\\u0049nner").unwrap();
        let occurrence = scopes.occurrence_containing(TextSize::new((escaped + 2) as u32)).unwrap();
        assert_eq!(occurrence.name, "Inner");
        assert_eq!(
            occurrence.range,
            TextRange::new(TextSize::new(escaped as u32), TextSize::new((escaped + "\\u0049nner".len()) as u32))
        );
        assert_eq!(scopes.binding(occurrence), None);

        let concat_start = text.find("\"Inner\"").unwrap() + 1;
        let occurrence = scopes.occurrence_containing(TextSize::new((concat_start + 1) as u32)).unwrap();
        assert_eq!(occurrence.name, "Inner");
        assert_eq!(
            occurrence.range,
            TextRange::new(TextSize::new(concat_start as u32), TextSize::new((concat_start + 5) as u32))
        );
    }
    /// The status recorded for the `cast` call starting at the first `needle`, if any.
    fn cast_call_status_at(text: &str, needle: &str) -> Option<bool> {
        let scopes = PythonScopes::of_text(text);
        let start = TextSize::new(text.find(needle).expect("needle") as u32);
        scopes.cast_calls().iter().find_map(|(range, status)| range.contains_inclusive(start).then_some(*status))
    }

    #[test]
    fn test_deferred_and_eager_typing_contexts() {
        let text = r#"type LazyAlias = cast("TypeAliasLazy", int)
def generic[T: cast("TypeParamLazy", int)]():
    pass
def eager[T](x: cast("EagerAnnotation", int)):
    pass
class Eager:
    value = cast("ClassEager", int)
    late: "cast('ClassLateString', int)"
x = cast("EagerTop", y)
from typing import cast
"#;
        assert_annotation_items(
            text,
            &["TypeAliasLazy", "TypeParamLazy", "ClassLateString"],
            &["EagerAnnotation", "ClassEager", "EagerTop"],
        );
    }

    #[test]
    fn test_branch_typing_state_merges() {
        let if_shadow = r#"from typing import cast
from typing import cast as kept
if cond:
    cast = int
class C:
    value = cast("IfShadowed", y)
    late: "cast('IfShadowedLate', y)"
    control: "kept('IfKept', y)"
"#;
        assert_annotation_items(if_shadow, &["IfKept"], &["IfShadowed", "IfShadowedLate"]);

        let type_checking = r#"from typing import cast
if TYPE_CHECKING:
    cast = int
class C:
    late: "cast('TypeCheckingKept', y)"
"#;
        assert_annotation_items(type_checking, &["TypeCheckingKept"], &[]);

        let type_checking_alias = r#"from typing import TYPE_CHECKING as TC
from typing import cast
if TC:
    cast = int
class C:
    late: "cast('TypeCheckingAliasKept', y)"
"#;
        assert_annotation_items(type_checking_alias, &["TypeCheckingAliasKept"], &[]);

        let not_type_checking = r#"from typing import cast
from typing import cast as kept
if not TYPE_CHECKING:
    cast = int
class C:
    late: "cast('NotTypeCheckingShadowed', y)"
    control: "kept('NotTypeCheckingKept', y)"
"#;
        assert_annotation_items(not_type_checking, &["NotTypeCheckingKept"], &["NotTypeCheckingShadowed"]);

        let try_normal = r#"from typing import cast
try:
    pass
except Exception:
    cast = int
class C:
    late: "cast('TryNormalKept', y)"
"#;
        assert_annotation_items(try_normal, &["TryNormalKept"], &[]);

        let loop_conservative = r#"from typing import cast
from typing import cast as kept
for _ in ():
    alias = cast
class C:
    late: "alias('LoopAliasConservative', y)"
    control: "kept('LoopConservativeControl', y)"
"#;
        assert_annotation_items(loop_conservative, &["LoopConservativeControl"], &["LoopAliasConservative"]);

        let loop_unchanged = r#"from typing import cast
for _ in ():
    pass
class C:
    late: "cast('LoopUnchangedKept', y)"
"#;
        assert_annotation_items(loop_unchanged, &["LoopUnchangedKept"], &[]);

        let match_shadow = r#"from typing import cast
from typing import cast as kept
match value:
    case 1:
        cast = int
class C:
    late: "cast('MatchShadowed', y)"
    control: "kept('MatchControlKept', y)"
"#;
        assert_annotation_items(match_shadow, &["MatchControlKept"], &["MatchShadowed"]);
    }

    #[test]
    fn test_star_import_and_annotation_only_state() {
        let star_override = r#"from compat import cast
from typing import *
class C:
    late: "cast('StarTypingWins', y)"
"#;
        assert!(annotation_names(star_override).iter().any(|name| name == "StarTypingWins"));

        let explicit_shadow = r#"from typing import *
cast = int
class C:
    late: "cast('ExplicitAfterStar', y)"
"#;
        assert!(!annotation_names(explicit_shadow).iter().any(|name| name == "ExplicitAfterStar"));

        let annotation_then_star = r#"cast: int
from x import *
def f(x):
    return cast("AnnotationThenStar", x)
"#;
        assert!(annotation_names(annotation_then_star).iter().any(|name| name == "AnnotationThenStar"));
        assert_eq!(cast_call_status_at(annotation_then_star, "cast(\"AnnotationThenStar\""), None);

        let module_annotated = r#"from typing import cast
cast: int
class C:
    late: "cast('ModuleAnnotationKept', y)"
"#;
        assert!(annotation_names(module_annotated).iter().any(|name| name == "ModuleAnnotationKept"));

        let class_annotated = r#"from typing import cast
class C:
    cast: int
    late: "cast('ClassAnnotationKept', y)"
"#;
        assert!(annotation_names(class_annotated).iter().any(|name| name == "ClassAnnotationKept"));

        let module_import_annotated = r#"import compat
compat: int
class C:
    late: "compat.Annotated['ModuleCompatItem', 'ModuleCompatMeta']"
"#;
        let names = annotation_names(module_import_annotated);
        assert!(names.iter().any(|name| name == "ModuleCompatItem"));
        assert!(!names.iter().any(|name| name == "ModuleCompatMeta"));

        let class_import_annotated = r#"import compat
class C:
    compat: int
    late: "compat.Annotated['ClassCompatItem', 'ClassCompatMeta']"
"#;
        let names = annotation_names(class_import_annotated);
        assert!(names.iter().any(|name| name == "ClassCompatItem"));
        assert!(!names.iter().any(|name| name == "ClassCompatMeta"));

        let declaration_only = "module_field: int\nclass C:\n    class_field: int\n";
        let scopes = PythonScopes::of_text(declaration_only);
        let module_start = TextSize::new(declaration_only.find("module_field").unwrap() as u32);
        let module_occurrence = scopes.at(module_start).unwrap();
        assert_eq!(scopes.binding(module_occurrence), Some(PythonScopes::MODULE));
        let class_start = TextSize::new(declaration_only.find("class_field").unwrap() as u32);
        let class_occurrence = scopes.at(class_start).unwrap();
        let class_scope = scopes.binding(class_occurrence).expect("class field binding");
        assert_eq!(scopes.kind(class_scope), ScopeKind::Class);
    }

    #[test]
    fn test_global_and_nonlocal_typing_state() {
        let bare = "def f():\n    global x\nx\n";
        let scopes = PythonScopes::of_text(bare);
        let start = TextSize::new(bare.rfind('x').unwrap() as u32);
        assert_eq!(scopes.binding(scopes.at(start).unwrap()), None);

        let bare_unresolved = r#"from typing import cast as kept
def f():
    global cast
def g(x):
    return cast("BareGlobalUnresolved", x), kept("BareGlobalControl", x)
"#;
        assert_eq!(cast_call_status_at(bare_unresolved, "cast(\"BareGlobalUnresolved\""), None);
        assert_eq!(cast_call_status_at(bare_unresolved, "kept(\"BareGlobalControl\""), Some(true));
        assert_annotation_items(bare_unresolved, &["BareGlobalControl"], &["BareGlobalUnresolved"]);

        let bare_cast = r#"from typing import cast
def f():
    global cast
class C:
    late: "cast('BareGlobalKept', y)"
"#;
        assert_annotation_items(bare_cast, &["BareGlobalKept"], &[]);

        let assigned_global = r#"from typing import cast
from typing import cast as kept
def f():
    global cast
    cast = int
class C:
    late: "cast('GlobalAssigned', y)"
    control: "kept('GlobalAssignedControl', y)"
"#;
        assert_annotation_items(assigned_global, &["GlobalAssignedControl"], &["GlobalAssigned"]);

        let deleted_global = r#"from typing import cast
from typing import cast as kept
def f():
    global cast
    del cast
class C:
    late: "cast('GlobalDeleted', y)"
    control: "kept('GlobalDeletedControl', y)"
"#;
        assert_annotation_items(deleted_global, &["GlobalDeletedControl"], &["GlobalDeleted"]);

        let nonlocal_alias = r#"from typing import cast
def outer():
    c = None
    def inner():
        nonlocal c
        c = cast
    late: "c('NonlocalAliasItem', y)"
"#;
        assert_annotation_items(nonlocal_alias, &["NonlocalAliasItem"], &[]);

        let nonlocal_shadow = r#"from typing import cast
from typing import cast as kept
def outer():
    c = cast
    def inner():
        nonlocal c
        c = int
    late: "c('NonlocalShadowedItem', y)"
    control: "kept('NonlocalControl', y)"
"#;
        assert_annotation_items(nonlocal_shadow, &["NonlocalControl"], &["NonlocalShadowedItem"]);
    }

    #[test]
    fn test_nested_global_and_nonlocal_declarations_cover_the_whole_scope() {
        // `global`/`nonlocal` nested in a control-flow block applies to the whole function or class body,
        // even when it appears after an earlier block; a declaration in a nested function is its own.
        let nested_global = r#"from typing import cast
from typing import cast as kept
def f(cond):
    if cond:
        pass
    if cond:
        global cast
    cast = int
class C:
    late: "cast('NestedGlobalShadowed', y)"
    control: "kept('NestedGlobalControl', y)"
"#;
        assert_annotation_items(nested_global, &["NestedGlobalControl"], &["NestedGlobalShadowed"]);

        let nested_nonlocal = r#"from typing import cast
from typing import cast as kept
def outer(cond):
    c = cast
    def inner():
        if cond:
            pass
        if cond:
            nonlocal c
        c = int
    late: "c('NestedNonlocalShadowed', y)"
    control: "kept('NestedNonlocalControl', y)"
"#;
        assert_annotation_items(nested_nonlocal, &["NestedNonlocalControl"], &["NestedNonlocalShadowed"]);

        let nested_function_global = r#"from typing import cast
def outer():
    def inner():
        global cast
    cast = int
class C:
    late: "cast('NestedFunctionGlobal', y)"
"#;
        // `outer` binds its own `cast`; `inner`'s global declaration does not make `outer`'s binding global.
        assert_annotation_items(nested_function_global, &["NestedFunctionGlobal"], &[]);
    }

    #[test]
    fn test_cast_classification_edges() {
        let shadowed_alias = r#"from typing import cast as c
def f(x):
    c = int
    return c("ShadowAlias", x)
"#;
        assert!(!annotation_names(shadowed_alias).iter().any(|name| name == "ShadowAlias"));
        assert_eq!(cast_call_status_at(shadowed_alias, "c(\"ShadowAlias\""), Some(false));

        let compat_alias = r#"from compat import cast as c
def f(x):
    return c("CompatAlias", x)
"#;
        assert!(annotation_names(compat_alias).iter().any(|name| name == "CompatAlias"));
        assert_eq!(cast_call_status_at(compat_alias, "c(\"CompatAlias\""), None);

        let imported_module_alias = r#"import compat
compat_alias = compat
def f(x):
    return compat_alias.cast("ModuleAliasCast", x)
"#;
        assert_eq!(cast_call_status_at(imported_module_alias, "compat_alias.cast(\"ModuleAliasCast\""), None);
        assert!(!annotation_names(imported_module_alias).iter().any(|name| name == "ModuleAliasCast"));

        let imported_as_cast = r#"import compat as cast
def f(x):
    return cast("ImportedAsCast", x)
"#;
        assert!(!annotation_names(imported_as_cast).iter().any(|name| name == "ImportedAsCast"));
        assert_eq!(cast_call_status_at(imported_as_cast, "cast(\"ImportedAsCast\""), None);

        let unresolved = "def f(x):\n    return cast('UnresolvedCast', x)\n";
        assert_eq!(cast_call_status_at(unresolved, "cast('UnresolvedCast'"), None);
        assert!(!annotation_names(unresolved).iter().any(|name| name == "UnresolvedCast"));

        let definite_alias = r#"from typing_extensions import cast as tc
alias_chain = tc
def f(x):
    return alias_chain("DefiniteAlias", x)
"#;
        assert_eq!(cast_call_status_at(definite_alias, "alias_chain(\"DefiniteAlias\""), Some(true));
        assert!(annotation_names(definite_alias).iter().any(|name| name == "DefiniteAlias"));

        let module_attribute = r#"import typing as t
def f(x):
    return t.cast("ModuleAttribute", x)
"#;
        assert_eq!(cast_call_status_at(module_attribute, "t.cast(\"ModuleAttribute\""), Some(true));
        assert!(annotation_names(module_attribute).iter().any(|name| name == "ModuleAttribute"));

        let shadowed_module = r#"import typing as t
def f(t, x):
    return t.cast("ShadowedModuleAttribute", x)
"#;
        assert!(!annotation_names(shadowed_module).iter().any(|name| name == "ShadowedModuleAttribute"));
        assert_eq!(cast_call_status_at(shadowed_module, "t.cast(\"ShadowedModuleAttribute\""), Some(false));
    }

    #[test]
    fn test_typing_subscripts_and_nested_string_rules() {
        let text = r#"from typing import Literal, Annotated
a: Literal['x']
b: "Literal['y']"
c: Annotated['Item', 'meta']
d: "Annotated['Item2', 'meta2']"
"#;
        let scopes = PythonScopes::of_text(text);
        let forms: Vec<TypingSpecialForm> = scopes.typing_subscripts().values().copied().collect();
        assert_eq!(forms.iter().filter(|form| **form == TypingSpecialForm::Literal).count(), 2);
        assert_eq!(forms.iter().filter(|form| **form == TypingSpecialForm::Annotated).count(), 2);
        let names = annotation_names(text);
        for expected in ["Item", "Item2"] {
            assert!(names.iter().any(|name| name == expected), "missing {expected} in {names:?}");
        }
        for negative in ["x", "y", "meta", "meta2"] {
            assert!(!names.iter().any(|name| name == negative), "unexpected {negative} in {names:?}");
        }

        let nested = r#"from typing import Annotated, Literal
x: Annotated[int, Annotated["NestedMetaItem", "NestedMetaMeta"]]
y: Literal[Annotated["LiteralNested", "LiteralMeta"]]
Alias = Annotated["AliasItem", Annotated["AliasMetaItem", "AliasMetaMeta"]]
"#;
        let names = annotation_names(nested);
        assert!(names.iter().any(|name| name == "AliasItem"));
        for negative in [
            "NestedMetaItem",
            "NestedMetaMeta",
            "LiteralNested",
            "LiteralMeta",
            "AliasMetaItem",
            "AliasMetaMeta",
        ] {
            assert!(!names.iter().any(|name| name == negative), "unexpected {negative} in {names:?}");
        }

        let shadowed = r#"from typing import Literal as L
L = int
direct: L["DirectShadow"]
string: "L['StringShadow']"
"#;
        let names = annotation_names(shadowed);
        for expected in ["DirectShadow", "StringShadow"] {
            assert!(names.iter().any(|name| name == expected), "missing {expected} in {names:?}");
        }

        let compat = r#"import compat
x: compat.Literal["Value"]
y: compat.Annotated["Item", "meta"]
"#;
        let names = annotation_names(compat);
        assert!(names.iter().any(|name| name == "Item"));
        for negative in ["Value", "meta"] {
            assert!(!names.iter().any(|name| name == negative), "unexpected {negative} in {names:?}");
        }

        let attributes = r#"x: Annotated[obj.Item, "meta"]
y: Annotated["Item2", meta.other]
z: "Annotated['Item3', obj.meta]"
"#;
        let scopes = PythonScopes::of_text(attributes);
        let item_start = TextSize::new((attributes.find("obj.Item").unwrap() + "obj.".len()) as u32);
        assert!(scopes.at(item_start).is_some());
        let other_start = TextSize::new((attributes.find("meta.other").unwrap() + "meta.".len()) as u32);
        assert!(scopes.at(other_start).is_none());
        let string_meta_start = TextSize::new((attributes.find("obj.meta").unwrap() + "obj.".len()) as u32);
        assert!(scopes.at(string_meta_start).is_none());
    }

    #[test]
    fn test_scoped_build_does_not_record_passed_over_statements() {
        let text = "x = 1\ny: \"Item\"\nz = cast(\"T\", w)\nfrom typing import cast\n";
        let parsed = ruff_python_parser::parse_unchecked_source(text, ruff_python_ast::PySourceType::Python);
        let offset = TextSize::new(text.find('x').unwrap() as u32);
        let scopes = PythonScopes::built(Builder::new(text, Some(offset)), &parsed.syntax().body);
        assert!(!scopes.occurrences.is_empty());
        assert!(scopes.occurrences.iter().all(|occurrence| occurrence.range.contains_inclusive(offset)));
        assert!(scopes.string_annotations.is_empty());
        assert!(scopes.cast_calls.is_empty());
        assert!(scopes.typing_subscripts.is_empty());
    }

    #[test]
    fn test_def_class_names_bound_after_headers() {
        let text = r#"from typing import cast
def cast(t: cast("DefParamItem", "int")) -> "cast('DefReturnItem', int)":
    return t
"#;
        let names = annotation_names(text);
        assert!(names.iter().any(|name| name == "DefParamItem"));
        assert!(!names.iter().any(|name| name == "DefReturnItem"));

        let class_text = r#"from typing import cast
class cast(cast("ClassBaseItem", object)):
    pass
"#;
        assert!(annotation_names(class_text).iter().any(|name| name == "ClassBaseItem"));
    }

    #[test]
    fn test_handler_exception_not_prospective_in_function() {
        let text = r#"from typing import cast
def f(x):
    try:
        pass
    except Exception as cast:
        pass
    return cast("FunctionHandlerKept", x)
"#;
        assert!(annotation_names(text).iter().any(|name| name == "FunctionHandlerKept"));

        let assigned = r#"from typing import cast
def f(x):
    try:
        pass
    except Exception as cast:
        cast = int
    return cast("HandlerAssignKept", x)
"#;
        assert!(annotation_names(assigned).iter().any(|name| name == "HandlerAssignKept"));
    }

}
