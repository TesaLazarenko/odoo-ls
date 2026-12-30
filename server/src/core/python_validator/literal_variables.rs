//! The literals a local variable holds where it is used: `domain = [("name", "=", "x")]`, then `search(domain)`;
//! `vals = {"name": "x"}`, `vals["note"] = "y"`, then `create(vals)`. The value is read from the statements of the
//! function (or of the class or the file) that can run before the use.

use ruff_python_ast::visitor::{Visitor, walk_expr};
use ruff_python_ast::{Expr, ExprName, ExprStringLiteral, Operator, Stmt};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::core::known_value::ast_of;
use crate::core::symbols::symbol_keys::SourceFileKey;
use crate::threads::SessionInfo;

/// What a variable is made of.
#[derive(Default)]
pub(crate) struct LiteralVariable {
    /// The values assigned to it that may reach the use, and what `+=` or `update` adds.
    pub values: Vec<Expr>,
    /// What `append` adds to the list.
    pub items: Vec<Expr>,
    /// `variable["key"] = value`
    pub set: Vec<(ExprStringLiteral, Expr)>,
    /// The keys that code takes out of the dict.
    pub removed: Vec<String>,
}

/// What the variable `name` holds where it is read. `None` when it is no variable of the innermost function, or when
/// it is bound in another way than by an assignment (a parameter, a loop).
pub(crate) fn literal_variable(session: &mut SessionInfo, file: SourceFileKey, name: &ExprName) -> Option<LiteralVariable> {
    let ast = ast_of(session, file)?;
    let body = innermost_body(ast.get_stmts(), name)?;
    let mut reader = Reader { name: name.id.as_str(), at: name.range.start(), found: LiteralVariable::default(), is_bound: false, is_unknown: false, is_shared: false };
    reader.read(body, true);
    (reader.is_bound && !reader.is_unknown && !reader.is_shared).then_some(reader.found)
}

/// The statements of the innermost function that has the use of `name`. `None` when a parameter, a lambda or a
/// comprehension binds the name there.
fn innermost_body<'a>(statements: &'a [Stmt], name: &ExprName) -> Option<&'a [Stmt]> {
    struct Finder<'a, 'n> {
        name: &'n ExprName,
        body: &'a [Stmt],
        is_hidden: bool,
    }
    impl<'a> Finder<'a, '_> {
        fn has(&self, range: TextRange) -> bool {
            range.contains_range(self.name.range)
        }
    }
    impl<'a> Visitor<'a> for Finder<'a, '_> {
        fn visit_stmt(&mut self, statement: &'a Stmt) {
            if !self.has(statement.range()) {
                return;
            }
            match statement {
                Stmt::FunctionDef(function) => {
                    if function.body.iter().any(|statement| self.has(statement.range())) {
                        self.body = &function.body;
                        self.is_hidden = function.parameters.iter().any(|parameter| parameter.name().id == self.name.id);
                    }
                }
                Stmt::ClassDef(class) if class.body.iter().any(|statement| self.has(statement.range())) => {
                    self.body = &class.body;
                    self.is_hidden = false;
                }
                _ => {}
            }
            ruff_python_ast::visitor::walk_stmt(self, statement);
        }
        fn visit_expr(&mut self, expr: &'a Expr) {
            if !self.has(expr.range()) {
                return;
            }
            let generators = match expr {
                Expr::Lambda(lambda) => {
                    let parameters = lambda.parameters.as_deref();
                    self.is_hidden |= parameters.is_some_and(|all| all.iter().any(|parameter| parameter.name().id == self.name.id));
                    &[][..]
                }
                Expr::ListComp(comprehension) => &comprehension.generators,
                Expr::SetComp(comprehension) => &comprehension.generators,
                Expr::DictComp(comprehension) => &comprehension.generators,
                Expr::Generator(comprehension) => &comprehension.generators,
                _ => &[][..],
            };
            self.is_hidden |= generators.iter().any(|generator| binds(&generator.target, self.name.id.as_str()));
            walk_expr(self, expr);
        }
    }
    let mut finder = Finder { name, body: statements, is_hidden: false };
    statements.iter().for_each(|statement| finder.visit_stmt(statement));
    (!finder.is_hidden).then_some(finder.body)
}

/// Whether assigning to `target` binds `name`.
fn binds(target: &Expr, name: &str) -> bool {
    match target {
        Expr::Name(bound) => bound.id.as_str() == name,
        Expr::Tuple(tuple) => tuple.elts.iter().any(|target| binds(target, name)),
        Expr::List(list) => list.elts.iter().any(|target| binds(target, name)),
        Expr::Starred(starred) => binds(&starred.value, name),
        _ => false,
    }
}

/// Whether `expr` reads or binds (`:=`) `name`.
fn mentions(expr: &Expr, name: &str) -> bool {
    struct Mentions<'n>(&'n str, bool);
    impl<'a> Visitor<'a> for Mentions<'_> {
        fn visit_expr(&mut self, expr: &'a Expr) {
            self.1 |= matches!(expr, Expr::Name(name) if name.id.as_str() == self.0);
            walk_expr(self, expr);
        }
    }
    let mut mentions = Mentions(name, false);
    mentions.visit_expr(expr);
    mentions.1
}

/// Whether `expr` is the value of `name` with more in it: `domain + [...]`, `dict(vals, x=1)`, `{**vals}`, `AND([domain, ...])`.
fn extends(expr: &Expr, name: &str) -> bool {
    // each part that has the name extends it
    let all = |parts: &[&Expr]| parts.iter().all(|part| !mentions(part, name) || extends(part, name));
    match expr {
        Expr::Name(read) => read.id.as_str() == name,
        Expr::BinOp(operation) if matches!(operation.op, Operator::Add | Operator::BitOr | Operator::BitAnd) => {
            all(&[&operation.left, &operation.right])
        }
        Expr::If(ternary) => all(&[&ternary.body, &ternary.orelse]),
        Expr::BoolOp(operation) => all(&operation.values.iter().collect::<Vec<_>>()),
        Expr::Starred(starred) => extends(&starred.value, name),
        Expr::List(list) => all(&list.elts.iter().collect::<Vec<_>>()),
        Expr::Dict(dict) => dict.iter().any(|item| item.key.is_none() && extends(&item.value, name)),
        Expr::Call(call) => {
            let function = match &*call.func {
                Expr::Name(function) => function.id.as_str(),
                Expr::Attribute(method) => method.attr.as_str(),
                _ => return false,
            };
            matches!(function, "dict" | "list" | "Domain" | "AND" | "OR") && all(&call.arguments.args.iter().collect::<Vec<_>>())
        }
        _ => false,
    }
}

/// What the expressions of one statement, without the blocks in it, do to the dict or list `name`.
struct Changes<'n> {
    name: &'n str,
    before: TextSize,
    removed: Vec<String>,
    is_unknown: bool,
}

/// Functions and methods that only read the dict or the list they are given.
const READERS: &[&str] = &[
    "create", "write", "update", "new", "copy", "copy_data", "search", "search_count", "search_read", "search_fetch", "_search",
    "name_search", "read_group", "_read_group", "formatted_read_group", "web_search_read", "filtered_domain", "extend", "append",
    "dict", "list", "tuple", "set", "sorted", "len", "bool", "str", "repr", "print", "isinstance", "any", "all", "AND", "OR",
    "Domain", "Command", "deepcopy", "dumps", "debug", "info", "warning", "error", "exception",
];

impl<'a> Visitor<'a> for Changes<'_> {
    // the blocks are read on their own
    fn visit_body(&mut self, _body: &'a [Stmt]) {}

    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::Call(call) = expr
            && call.end() <= self.before
        {
            let function = match &*call.func {
                Expr::Name(function) => function.id.as_str(),
                Expr::Attribute(method) => method.attr.as_str(),
                _ => "",
            };
            if let Expr::Attribute(method) = &*call.func
                && binds(&method.value, self.name)
            {
                match (function, call.arguments.args.first()) {
                    ("pop", Some(Expr::StringLiteral(key))) => self.removed.push(key.value.to_string()),
                    ("clear" | "pop" | "popitem" | "remove", _) => self.is_unknown = true,
                    _ => {}
                }
            } else if !READERS.contains(&function) {
                // `self._prepare(vals)` may change it
                let mut given = call.arguments.args.iter().chain(call.arguments.keywords.iter().map(|keyword| &keyword.value));
                self.is_unknown |= given.any(|value| binds(value, self.name));
            }
        }
        walk_expr(self, expr);
    }
}

struct Reader<'n> {
    name: &'n str,
    /// Where the variable is read.
    at: TextSize,
    found: LiteralVariable,
    is_bound: bool,
    is_unknown: bool,
    /// `global name`: other code binds it too.
    is_shared: bool,
}

impl Reader<'_> {
    /// Reads the statements that run before the use. `certain`: they run whenever the use does.
    fn read(&mut self, body: &[Stmt], certain: bool) {
        // what leaves the block does not reach the use after it
        let is_left = !certain
            && matches!(body.last(), Some(Stmt::Return(_) | Stmt::Raise(_) | Stmt::Continue(_) | Stmt::Break(_)));
        if is_left {
            return;
        }
        for statement in body {
            if statement.start() > self.at {
                break;
            }
            self.read_statement(statement, certain);
        }
    }

    /// Reads the alternative blocks of a statement: only the one that has the use, if one has.
    fn read_branches(&mut self, branches: &[&[Stmt]], certain: bool) {
        let holds = |branch: &&&[Stmt]| branch.iter().any(|statement| statement.range().contains_inclusive(self.at));
        match branches.iter().find(holds) {
            Some(branch) => self.read(branch, certain),
            None => branches.iter().for_each(|branch| self.read(branch, false)),
        }
    }

    fn read_statement(&mut self, statement: &Stmt, certain: bool) {
        // the statement of the use reads the value before it binds another one
        let is_of_use = statement.range().contains_inclusive(self.at);
        let mut changes = Changes { name: self.name, before: self.at, removed: vec![], is_unknown: false };
        changes.visit_stmt(statement);
        self.found.removed.extend(changes.removed);
        self.is_unknown |= changes.is_unknown;
        match statement {
            Stmt::Assign(assign) if !is_of_use => {
                for target in &assign.targets {
                    self.assigned(target, &assign.value, certain);
                }
            }
            Stmt::AnnAssign(assign) if !is_of_use => {
                if let Some(value) = &assign.value {
                    self.assigned(&assign.target, value, certain);
                }
            }
            Stmt::AugAssign(assign) if !is_of_use && binds(&assign.target, self.name) => match assign.op {
                Operator::Add | Operator::BitOr | Operator::BitAnd => self.found.values.push((*assign.value).clone()),
                _ => self.is_unknown = true,
            },
            Stmt::Expr(expression) if !is_of_use => self.called(&expression.value),
            Stmt::Delete(delete) => {
                for target in &delete.targets {
                    match target {
                        Expr::Subscript(subscript) if binds(&subscript.value, self.name) => match &*subscript.slice {
                            Expr::StringLiteral(key) => self.found.removed.push(key.value.to_string()),
                            _ => self.is_unknown = true,
                        },
                        _ => {}
                    }
                }
            }
            Stmt::If(if_) => {
                let mut branches: Vec<&[Stmt]> = vec![&if_.body];
                branches.extend(if_.elif_else_clauses.iter().map(|clause| &clause.body[..]));
                self.read_branches(&branches, certain);
            }
            Stmt::Match(match_) => {
                let branches: Vec<&[Stmt]> = match_.cases.iter().map(|case| &case.body[..]).collect();
                self.read_branches(&branches, certain);
            }
            Stmt::For(for_) => {
                self.is_unknown |= binds(&for_.target, self.name);
                self.read_branches(&[&for_.body, &for_.orelse], certain);
            }
            Stmt::While(while_) => self.read_branches(&[&while_.body, &while_.orelse], certain),
            Stmt::With(with) => {
                self.is_unknown |= with.items.iter().filter_map(|item| item.optional_vars.as_deref()).any(|target| binds(target, self.name));
                self.read(&with.body, certain);
            }
            Stmt::Try(try_) => {
                self.read(&try_.body, certain);
                let mut branches: Vec<&[Stmt]> = vec![&try_.orelse];
                branches.extend(try_.handlers.iter().map(|handler| {
                    let ruff_python_ast::ExceptHandler::ExceptHandler(handler) = handler;
                    &handler.body[..]
                }));
                self.read_branches(&branches, certain);
                self.read(&try_.finalbody, certain);
            }
            Stmt::Global(global) => self.is_shared |= global.names.iter().any(|name| name.as_str() == self.name),
            Stmt::Nonlocal(nonlocal) => self.is_shared |= nonlocal.names.iter().any(|name| name.as_str() == self.name),
            _ => {}
        }
    }

    fn assigned(&mut self, target: &Expr, value: &Expr, certain: bool) {
        match target {
            Expr::Name(name) if name.id.as_str() == self.name => {
                self.is_bound = true;
                if !mentions(value, self.name) {
                    if certain {
                        self.found = LiteralVariable::default();
                        self.is_unknown = false;
                    }
                } else if !extends(value, self.name) {
                    // `vals = {key: vals[key] for key in ...}`, `domain = self._convert(domain)`
                    self.is_unknown = true;
                    return;
                }
                self.found.values.push(value.clone());
            }
            Expr::Subscript(subscript) if binds(&subscript.value, self.name) => {
                if let Expr::StringLiteral(key) = &*subscript.slice {
                    self.found.set.push((key.clone(), value.clone()));
                }
            }
            _ if binds(target, self.name) => self.is_unknown = true,
            _ => {}
        }
    }

    /// `domain.append(leaf)`, `vals.update({...})`
    fn called(&mut self, expr: &Expr) {
        let Expr::Call(call) = expr else { return };
        let Expr::Attribute(method) = &*call.func else { return };
        if !binds(&method.value, self.name) {
            return;
        }
        match (method.attr.as_str(), &call.arguments.args[..]) {
            ("append", [item]) => self.found.items.push(item.clone()),
            ("extend" | "update", [value]) => self.found.values.push(value.clone()),
            _ => {}
        }
    }
}
