//! Whether every value that the object of a method call may have is told. An evaluation gives the values that are known
//! and says nothing of the others (`a if x else self.env[name]`). That is right for what is read from the known ones,
//! but not for a caller that relies on there being no other ([`crate::core::test_guards`]: the only method a condition
//! can call).
//!
//! What is told is listed: `self`, an annotated parameter, `self.env['a.model']`, what Odoo itself gives of told records
//! (a field, `sudo()`, `search()`, `|`, an index, a loop over them), a variable whose every value is told, a class or a
//! file by its name. What the code of a module gives is not: a function, a property or an attribute of a class may be
//! decorated, or overridden by another class, and an object of its own may run any `__getitem__` or `__enter__`.

use std::sync::Arc;

use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{Comprehension, Expr, ExprAttribute, ExprCall, ExprName, Operator, Stmt};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::constants::{BuildSteps, COMPREHENSION_NAME};
use crate::core::evaluation::{Evaluation, EvaluationSymbolPtr};
use crate::core::evaluation_context::Context;
use crate::core::file_mgr::FileMgr;
use crate::core::generics;
use crate::core::operators;
use crate::core::python_arch_eval::PythonArchEval;
use crate::core::symbols::symbol_keys::{ClassKey, SourceFileKey, SymbolKey, VariableKey};
use crate::core::symbols::SymbolTable;
use crate::core::test_guards::is_env;
use crate::features::node_index_ast::IndexedModule;
use crate::threads::SessionInfo;
use crate::utils::HashSet;

/// Bound on what is read for one expression.
const MAX_READ: usize = 200;

/// Whether every value that the object of `attribute` (in the file `read_in`) may have is told, and has the attribute
/// or cannot have it: then the attribute is what its evaluation gives, or an error. `file`, which depends on the
/// answer, is validated again when what it was read from changes.
pub fn is_attribute_of_known(session: &mut SessionInfo, file: SourceFileKey, read_in: SourceFileKey, attribute: &ExprAttribute) -> bool {
    let mut reader = Reader { file, read_in, pending: vec![(*attribute.value).clone()], read: HashSet::default(), followed: HashSet::default() };
    reader.members(session, attribute).is_some() && reader.read_all(session)
}

/// All that is read must be told: what is met again (`r = r.sudo()` in a loop) has nothing to add.
struct Reader {
    file: SourceFileKey,
    read_in: SourceFileKey,
    pending: Vec<Expr>,
    read: HashSet<TextRange>,
    /// The bindings of the names.
    followed: HashSet<SymbolKey>,
}

impl Reader {
    fn read_all(&mut self, session: &mut SessionInfo) -> bool {
        while let Some(expr) = self.pending.pop() {
            if self.read.insert(expr.range()) && (self.read.len() > MAX_READ || !self.is_told(session, &expr)) {
                return false;
            }
        }
        true
    }

    /// Whether `expr` is told once what it is made of, added to `pending`, is.
    fn is_told(&mut self, session: &mut SessionInfo, expr: &Expr) -> bool {
        match expr {
            Expr::NoneLiteral(_) | Expr::BooleanLiteral(_) | Expr::NumberLiteral(_) | Expr::StringLiteral(_) => true,
            Expr::If(ternary) => self.add([&*ternary.body, &*ternary.orelse]),
            Expr::BoolOp(operator) => self.add(&operator.values),
            Expr::Named(named) => self.add([&*named.value]),
            Expr::Name(name) => self.is_name_told(session, name),
            Expr::Call(call) if matches!(&*call.func, Expr::Name(function) if function.id == "super") => self.add(call.arguments.args.iter().skip(1)),
            Expr::Attribute(attribute) => self.is_attribute_told(session, attribute),
            // what these give is known by its evaluation, of the told objects
            _ => self.are_records(session, expr, &[]) && match expr {
                Expr::BinOp(operator) => {
                    let (method, reflected) = operators::methods(operator.op);
                    self.are_items_told(session, &operator.left, &[method, reflected]) && self.are_items_told(session, &operator.right, &[method, reflected])
                },
                // the name of a model
                Expr::Subscript(subscript) if is_env(&subscript.value) => self.add([&*subscript.slice]),
                Expr::Subscript(subscript) => self.are_items_told(session, &subscript.value, &["__getitem__"]),
                Expr::Call(call) => self.is_call_told(session, call),
                _ => false,
            },
        }
    }

    /// Always true: `exprs` decide.
    fn add<'a>(&mut self, exprs: impl IntoIterator<Item = &'a Expr>) -> bool {
        self.pending.extend(exprs.into_iter().cloned());
        true
    }

    /// Whether what `methods` of the records `expr` give is told once these are.
    fn are_items_told(&mut self, session: &mut SessionInfo, expr: &Expr, methods: &[&str]) -> bool {
        self.are_records(session, expr, methods) && self.add([expr])
    }

    /// The types of `expr`, when none of those its evaluation gives is unknown.
    fn types(&mut self, session: &mut SessionInfo, expr: &Expr) -> Option<Vec<EvaluationSymbolPtr>> {
        let position = expr.range().start();
        let scope = session.st().get_scope_symbol(self.read_in, position.to_u32(), false);
        let mut deps = vec![vec![], vec![], vec![]];
        let (mut evaluations, _) = Evaluation::eval_from_ast(session, expr, scope, &position, false, &mut deps);
        session.st_mut().insert_dependencies(self.file, &deps, BuildSteps::VALIDATION);
        // a name that is not bound on some way raises there
        evaluations.retain(|evaluation| !matches!(evaluation.symbol.get_symbol_ptr(), EvaluationSymbolPtr::UNBOUND(_)));
        Evaluation::all_known_types(session, &evaluations, scope, &Context::default())
    }

    /// Whether `expr` is only records (or what has no items and no method of a module: `None`, `False`), of models that
    /// leave `methods` to Odoo, in every module that is loaded.
    fn are_records(&mut self, session: &mut SessionInfo, expr: &Expr, methods: &[&str]) -> bool {
        self.types(session, expr).is_some_and(|types| types.into_iter().all(|ptr| {
            if matches!(ptr, EvaluationSymbolPtr::NONE) {
                return true;
            }
            let Some(SymbolKey::Class(class)) = ptr.upgrade_weak(session.st()) else {
                return false;
            };
            is_plain_value(session, class)
                || (PythonArchEval::is_model_class(session, class) && methods.iter().all(|method| {
                    let (found, _) = SymbolTable::get_member_symbol(session, class.into(), method, None, false, false, false, true, false);
                    found.into_iter().all(|symbol| is_library(session, symbol))
                }))
        }))
    }

    /// What `attribute` is in each type of its object, except in those that cannot have it: there it raises.
    fn members(&mut self, session: &mut SessionInfo, attribute: &ExprAttribute) -> Option<Vec<SymbolKey>> {
        let module = session.st().find_module(self.read_in);
        let mut members = vec![];
        for ptr in self.types(session, &attribute.value)? {
            if matches!(ptr, EvaluationSymbolPtr::NONE) {
                continue;
            }
            let object = ptr.upgrade_weak(session.st())?;
            let is_super = ptr.get_weak().is_super;
            let (found, _) = SymbolTable::get_member_symbol(session, object, &attribute.attr, module, false, false, false, true, is_super);
            if found.is_empty() && !matches!(object, SymbolKey::Class(class) if is_plain_value(session, class)) {
                return None;
            }
            members.extend(found);
        }
        Some(members)
    }

    fn is_attribute_told(&mut self, session: &mut SessionInfo, attribute: &ExprAttribute) -> bool {
        // `self.env.company`
        if is_env(&attribute.value) {
            return self.are_records(session, &Expr::Attribute(attribute.clone()), &[]);
        }
        let Some(members) = self.members(session, attribute) else {
            return false;
        };
        self.add([&*attribute.value]);
        // `odoo.addons.a.models`
        if members.iter().all(|&member| is_definition(session, member) && !matches!(session.st().parent(member), Some(SymbolKey::Class(_)))) {
            return true;
        }
        // a relational field
        self.are_records(session, &Expr::Attribute(attribute.clone()), &[]) && members.into_iter().all(|member| SymbolTable::is_field(session, member))
    }

    fn is_call_told(&mut self, session: &mut SessionInfo, call: &ExprCall) -> bool {
        let Expr::Attribute(method) = &*call.func else {
            return false;
        };
        // `self.env.ref('x.y')`
        if is_env(&method.value) {
            return self.add(call.arguments.args.first());
        }
        // `sudo`, `browse`, `create`, `filtered`: records of the same model, also where a model overrides them
        let is_orm = self.members(session, method).is_some_and(|members| members.into_iter().any(|member| {
            matches!(session.st().parent(member), Some(SymbolKey::Class(class)) if matches!(member, SymbolKey::Function(_)) && is_of_orm(session, class))
        }));
        // `mapped` with a function gives what this one does
        is_orm && (method.attr.id != "mapped" || matches!(&*call.arguments.args, [Expr::StringLiteral(_)])) && self.add([&*method.value])
    }

    /// Whether every binding of `name` is told once what is added to `pending` is.
    fn is_name_told(&mut self, session: &mut SessionInfo, name: &ExprName) -> bool {
        let bindings = self.bindings(session, name);
        !bindings.is_empty() && !is_name_bound_at_run_time(session, self.read_in, name)
            && bindings.into_iter().all(|symbol| !self.followed.insert(symbol) || self.is_binding_told(session, symbol))
    }

    /// The bindings of `name` that may be there when it runs: those that reach it in the text, those of the loop around
    /// it, and all of its scope when it is read in another one, a function called later.
    fn bindings(&self, session: &mut SessionInfo, name: &ExprName) -> Vec<SymbolKey> {
        let position = name.range.start();
        let mut loops = OuterLoop { at: position, range: None };
        if let Some(ast) = ast_of(session, self.read_in) {
            loops.visit_body(ast.get_stmts());
        }
        let st = session.st();
        let mut scope = st.get_scope_symbol(self.read_in, position.to_u32(), false);
        let mut queue = SymbolTable::infer_name(session.sync_odoo, scope, &name.id, Some(position.to_u32())).symbols;
        // a comprehension runs where it stands
        while matches!(scope, SymbolKey::Function(function) if st[function].name == COMPREHENSION_NAME) && let Some(parent) = st.parent(scope) {
            scope = parent;
        }
        let mut seen = HashSet::default();
        let mut bindings = vec![];
        while let Some(symbol) = queue.pop() {
            if !seen.insert(symbol) {
                continue;
            }
            let mut binds = !st.is_narrowing_symbol(symbol);
            if let SymbolKey::Variable(variable) = symbol {
                let variable = &st[variable];
                binds = (binds || variable.augmented_from.is_some()) && !variable.annotation_only;
                queue.extend(variable.augmented_from.as_deref().into_iter().chain([&variable.narrowed_from]).flatten().filter_map(|before| before.upgrade(st)));
            }
            if binds {
                bindings.push(symbol);
            }
            let Some(bound_in) = st.parent(symbol) else {
                continue;
            };
            let others = st.try_as_symbol_mgr(bound_in).and_then(|scope| scope.symbols().get(name.id.as_str()));
            queue.extend(others.into_iter().flat_map(|sections| sections.values().flatten().copied())
                .filter(|&other| bound_in != scope || loops.range.is_some_and(|range| range.contains_range(st.range(other)))
                    // left out of the lookup when it seems to change nothing
                    || matches!(other, SymbolKey::Variable(variable) if st[variable].augmented_from.is_some())));
        }
        bindings
    }

    fn is_binding_told(&mut self, session: &mut SessionInfo, symbol: SymbolKey) -> bool {
        let resolved = generics::resolve_imports(session, symbol);
        if let Some(file) = session.st().get_file(resolved) {
            // also where the file asked about names nothing of it
            session.st_mut().add_dependency(self.file, file, BuildSteps::VALIDATION, BuildSteps::ARCH);
        }
        match resolved {
            SymbolKey::Variable(variable) if resolved == symbol && !session.st()[variable].is_import_variable => self.is_variable_told(session, variable),
            _ => is_definition(session, resolved),
        }
    }

    fn is_variable_told(&mut self, session: &mut SessionInfo, variable: VariableKey) -> bool {
        // `from .names import *`: read in another file, not followed
        if session.st().get_file(variable.into()) != Some(self.read_in) {
            return false;
        }
        let Some(ast) = ast_of(session, self.read_in) else {
            return false;
        };
        let symbol = &session.st()[variable];
        let mut finder = Binding { at: symbol.narrowing_check_range.unwrap_or(symbol.range).start(), in_class: false, bound: None };
        finder.visit_body(ast.get_stmts());
        match finder.bound {
            Some(Bound::Value(value)) => self.add([&value]),
            Some(Bound::Item(records)) => self.are_items_told(session, &records, &["__iter__"]),
            // the same model, whatever is added: another one raises (what the records are is told by another binding)
            Some(Bound::Added(records, op)) => self.are_records(session, &records, &[operators::in_place_method(op), operators::methods(op).0]),
            // (a parameter `name: str` tells no name of a model)
            Some(Bound::Typed) => {
                let scope = session.st()[variable].parent().into();
                let given = Evaluation::eval_from_symbol(session.st(), SymbolKey::Variable(variable), None);
                Evaluation::all_known_types(session, &[given], scope, &Context::default())
                    .is_some_and(|types| !types.iter().any(|ptr| matches!(ptr.upgrade_weak(session.st()), Some(SymbolKey::Class(class)) if is_plain_value(session, class))))
            },
            None => false,
        }
    }
}

/// Whether a function of `file` binds the `name` of `scope` with `global name` or `nonlocal name`: when it runs is not
/// known.
pub fn is_bound_at_run_time(session: &SessionInfo, file: SourceFileKey, scope: SymbolKey, name: &str) -> bool {
    let st = session.st();
    // a `nonlocal` is noted in the nearest function, which may be in the one that has the name
    let is_in_scope = |mut inner: SymbolKey| loop {
        if inner == scope {
            return true;
        }
        match st.parent(inner) {
            Some(parent) if matches!(scope, SymbolKey::Function(_)) => inner = parent,
            _ => return false,
        }
    };
    st.runtime_declared_names(file).into_iter().flatten().any(|(&noted, names)| names.contains(name) && is_in_scope(noted))
}

/// The same for a name where it is read, in the file `read_in`.
pub fn is_name_bound_at_run_time(session: &SessionInfo, read_in: SourceFileKey, name: &ExprName) -> bool {
    let position = name.range.start().to_u32();
    let scope = session.st().get_scope_symbol(read_in, position, false);
    let seen = SymbolTable::infer_name(session.sync_odoo, scope, &name.id, Some(position)).symbols;
    // (in the function that says `global name`, its scope is not that of the file)
    session.st().declared_symbols(&seen).into_iter().filter_map(|symbol| session.st().parent(symbol)).chain([read_in.into()])
        .any(|scope| is_bound_at_run_time(session, read_in, scope, &name.id))
}

/// Whether an instance of `class` has no attribute but those the server finds: `False`, `''`. One of any other class may
/// be of a class that inherits it.
fn is_plain_value(session: &SessionInfo, class: ClassKey) -> bool {
    let name = session.st()[class].name.as_str();
    matches!(name, "bool" | "int" | "float" | "str") && session.sync_odoo.match_tree_from_any_entry(class.into(), (&["builtins"], &[name]))
}

/// Whether the name of `symbol` alone tells what it is: a file, a folder, a class that no decorator replaces.
fn is_definition(session: &SessionInfo, symbol: SymbolKey) -> bool {
    match symbol {
        SymbolKey::Class(class) => !session.st()[class].has_decorators,
        SymbolKey::Function(_) | SymbolKey::Variable(_) => false,
        _ => true,
    }
}

/// Whether `symbol` is of Python, a library or Odoo itself: in no module.
fn is_library(session: &SessionInfo, symbol: SymbolKey) -> bool {
    session.st().find_module(symbol).is_none()
}

/// Whether `class` is one of Odoo itself for the models: `BaseModel`.
fn is_of_orm(session: &SessionInfo, class: ClassKey) -> bool {
    is_library(session, class.into()) && session.st().get_file(class.into()).is_some_and(|file| {
        let path = session.st().file_path(file).replace('\\', "/");
        path.ends_with("/odoo/models.py") || path.contains("/odoo/orm/")
    })
}

fn ast_of(session: &mut SessionInfo, file: SourceFileKey) -> Option<Arc<IndexedModule>> {
    let path = session.st().file_path(file).to_string();
    let info = session.file_mgr().get_file_info(&path)?;
    FileMgr::ensure_ast(session, info);
    session.file_mgr()[info].file_info_ast.ast.as_py_ast().cloned()
}

/// What a statement binds a name to.
enum Bound {
    Value(Expr),
    /// One of the records of this.
    Item(Expr),
    /// `records op= ...`
    Added(Expr, Operator),
    /// The object of a method, or a parameter that is annotated: what its type says.
    Typed,
}

/// Finds what is bound to the name at `at`: nothing with a statement that is not told (`with`, `except`, an unpacking).
struct Binding {
    at: TextSize,
    /// The innermost definition around is a class.
    in_class: bool,
    bound: Option<Bound>,
}

impl Binding {
    fn holds(&self, node: &impl Ranged) -> bool {
        node.range().contains(self.at)
    }

    fn is_name(&self, target: &Expr) -> bool {
        matches!(target, Expr::Name(name) if name.range.start() == self.at)
    }
}

impl<'a> Visitor<'a> for Binding {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if !self.holds(stmt) {
            return;
        }
        match stmt {
            Stmt::Assign(assign) if assign.targets.iter().any(|target| self.is_name(target)) => self.bound = Some(Bound::Value((*assign.value).clone())),
            Stmt::AnnAssign(assign) if self.is_name(&assign.target) => self.bound = assign.value.as_deref().cloned().map(Bound::Value),
            Stmt::AugAssign(assign) if self.is_name(&assign.target) =>
                self.bound = Some(Bound::Added((*assign.target).clone(), assign.op)),
            Stmt::For(for_stmt) if self.is_name(&for_stmt.target) => {
                self.bound = (!for_stmt.is_async).then(|| Bound::Item((*for_stmt.iter).clone()));
            },
            Stmt::ClassDef(_) => {
                self.in_class = true;
                visitor::walk_stmt(self, stmt);
            },
            Stmt::FunctionDef(function) => {
                if let Some(index) = function.parameters.iter().position(|parameter| parameter.name().range.start() == self.at) {
                    let is_static = function.decorator_list.iter().any(|decorator| matches!(&decorator.expression, Expr::Name(name) if name.id == "staticmethod"));
                    let is_typed = function.parameters.iter().nth(index).is_some_and(|parameter| {
                        !parameter.is_variadic() && (parameter.annotation().is_some() || (index == 0 && self.in_class && !is_static))
                    });
                    self.bound = is_typed.then_some(Bound::Typed);
                    return;
                }
                self.in_class = false;
                visitor::walk_stmt(self, stmt);
            },
            _ => visitor::walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if !self.holds(expr) {
            return;
        }
        match expr {
            Expr::Named(named) if self.is_name(&named.target) => self.bound = Some(Bound::Value((*named.value).clone())),
            // the parameter of a lambda, which gets its type from a call
            Expr::Call(call) if let Expr::Attribute(called) = &*call.func
                && call.arguments.iter_source_order().filter_map(|argument| argument.value().as_lambda_expr())
                    .any(|lambda| lambda.parameters.as_ref().and_then(|parameters| parameters.iter().next()).is_some_and(|parameter| parameter.name().range.start() == self.at)) =>
            {
                self.bound = match called.attr.as_str() {
                    // `records.filtered(lambda r: ...)`: one of the records
                    "filtered" | "sorted" | "mapped" | "grouped" => Some(Bound::Item((*called.value).clone())),
                    // `fields.Char(default=lambda self: ...)`: the model
                    _ => matches!(&*called.value, Expr::Name(module) if module.id == "fields").then_some(Bound::Typed),
                };
            },
            _ => visitor::walk_expr(self, expr),
        }
    }

    fn visit_comprehension(&mut self, comprehension: &'a Comprehension) {
        if self.is_name(&comprehension.target) {
            self.bound = (!comprehension.is_async).then(|| Bound::Item(comprehension.iter.clone()));
        } else {
            visitor::walk_comprehension(self, comprehension);
        }
    }
}

/// The outermost loop around `at`, in the function that holds it.
struct OuterLoop {
    at: TextSize,
    range: Option<TextRange>,
}

impl<'a> Visitor<'a> for OuterLoop {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if !stmt.range().contains(self.at) {
            return;
        }
        match stmt {
            Stmt::FunctionDef(_) | Stmt::ClassDef(_) => self.range = None,
            // what a `for` iterates over is read once
            Stmt::For(for_stmt) if for_stmt.iter.range().contains(self.at) => {},
            Stmt::For(_) | Stmt::While(_) => self.range = self.range.or(Some(stmt.range())),
            _ => {},
        }
        visitor::walk_stmt(self, stmt);
    }

    // a loop is a statement
    fn visit_expr(&mut self, _: &'a Expr) {}
}
