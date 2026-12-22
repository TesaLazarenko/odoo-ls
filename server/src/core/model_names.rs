//! The checks of the model of some records: `<records>._name == 'x.y'` (also `!=`, `in`, `not in`). Where the code runs
//! only behind one, the records the same path names (`self`, `record.parent_id`, `self.sudo()`) are of the models it
//! tells, whatever their type.

use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{BoolOp, CmpOp, Comprehension, ExceptHandler, Expr, ExprLambda, Parameters, Pattern, Stmt, UnaryOp};
use ruff_text_size::TextSize;

use crate::core::file_mgr::FileMgr;
use crate::core::flow_checks::{fact_at, leaves, test_after, FlowCheck};
use crate::core::symbols::symbol_keys::SourceFileKey;
use crate::core::test_guards::keeps_records;
use crate::core::type_narrowing::{attribute_path, path_root};
use crate::threads::SessionInfo;
use crate::utils::{HashMap, HashSet};

/// The names of models some records may have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelNames {
    OneOf(HashSet<String>),
    NoneOf(HashSet<String>),
}

impl ModelNames {
    /// Both are true.
    fn both(self, other: ModelNames) -> ModelNames {
        use ModelNames::{NoneOf, OneOf};
        match (self, other) {
            (OneOf(a), OneOf(b)) => OneOf(a.intersection(&b).cloned().collect()),
            (OneOf(a), NoneOf(b)) | (NoneOf(b), OneOf(a)) => OneOf(a.difference(&b).cloned().collect()),
            (NoneOf(a), NoneOf(b)) => NoneOf(a.union(&b).cloned().collect()),
        }
    }

    /// One of them is true.
    fn either(self, other: ModelNames) -> ModelNames {
        use ModelNames::{NoneOf, OneOf};
        match (self, other) {
            (OneOf(a), OneOf(b)) => OneOf(a.union(&b).cloned().collect()),
            (OneOf(a), NoneOf(b)) | (NoneOf(b), OneOf(a)) => NoneOf(b.difference(&a).cloned().collect()),
            (NoneOf(a), NoneOf(b)) => NoneOf(a.intersection(&b).cloned().collect()),
        }
    }

    pub fn excludes(&self, model: &str) -> bool {
        match self {
            ModelNames::OneOf(names) => !names.contains(model),
            ModelNames::NoneOf(names) => names.contains(model),
        }
    }
}

/// What the checks before the code at `offset` of `file` tell of the model of `receiver`, the records a method is
/// called on there.
pub fn names_of(session: &mut SessionInfo, file: SourceFileKey, offset: TextSize, receiver: &Expr) -> Option<ModelNames> {
    let path = records_path(receiver)?;
    let file_path = session.st().file_path(file).to_string();
    let file_info = session.file_mgr().get_file_info(&file_path)?;
    FileMgr::ensure_ast(session, file_info);
    let ast = session.file_mgr()[file_info].file_info_ast.ast.as_py_ast().cloned()?;
    fact_at(&NameChecks, ast.get_stmts(), offset, HashMap::default()).remove(&path)
}

/// The path of the name or attribute that holds records of the same model as `expr`: `self` for `self`, `super()`,
/// `self.sudo()`, `self[:1]`, `self.browse(...)`, `self.env[self._name]`.
fn records_path(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Name(_) => attribute_path(expr).map(|path| path.into_owned()),
        Expr::Attribute(attribute) if attribute.attr.id == "_origin" => records_path(&attribute.value),
        Expr::Attribute(attribute) => Some(format!("{}.{}", records_path(&attribute.value)?, attribute.attr.id)),
        Expr::Named(named) => records_path(&named.target),
        Expr::Subscript(subscript) => match &*subscript.slice {
            // `env[records._name]`
            Expr::Attribute(attribute) if attribute.attr.id == "_name" => records_path(&attribute.value),
            Expr::StringLiteral(_) | Expr::FString(_) => None,
            Expr::Slice(_) | Expr::NumberLiteral(_) | Expr::UnaryOp(_) => records_path(&subscript.value),
            _ => None,
        },
        Expr::Call(call) => match call.func.as_ref() {
            Expr::Name(function) if function.id == "super" && call.arguments.is_empty() => Some("self".to_string()),
            Expr::Attribute(method) if keeps_model(method.attr.id.as_str()) => records_path(&method.value),
            _ => None,
        },
        _ => None,
    }
}

/// A method of the ORM giving records of the model it is called on.
pub fn keeps_model(method: &str) -> bool {
    keeps_records(method)
        || matches!(method, "browse" | "search" | "search_fetch" | "filtered" | "filtered_domain" | "sorted" | "create" | "copy" | "new" | "ensure_one")
}

/// The models the checks tell, by the path of the records checked.
struct NameChecks;

type Facts = HashMap<String, ModelNames>;

fn forget(facts: &mut Facts, path: &str) {
    facts.retain(|known, _| known != path && !known.strip_prefix(path).is_some_and(|rest| rest.starts_with('.')));
}

impl FlowCheck for NameChecks {
    type Fact = Facts;

    fn implies(&self, test: &Expr, holds: bool) -> Facts {
        match test {
            Expr::BoolOp(b) => {
                let mut operands = b.values.iter().map(|value| self.implies(value, holds));
                let Some(mut facts) = operands.next() else { return Facts::default() };
                for other in operands {
                    facts = if (b.op == BoolOp::And) == holds { self.both(facts, other) } else { either(facts, other) };
                }
                facts
            },
            Expr::UnaryOp(u) if u.op == UnaryOp::Not => self.implies(&u.operand, !holds),
            Expr::Compare(c) if c.ops.len() == 1 => {
                let (left, right) = (c.first_operand(), &c.comparators()[0]);
                let (records, names) = match (left, right) {
                    (Expr::Attribute(name), names) if name.attr.id == "_name" => (&name.value, names),
                    (names, Expr::Attribute(name)) if name.attr.id == "_name" && matches!(c.ops[0], CmpOp::Eq | CmpOp::NotEq) => (&name.value, names),
                    _ => return Facts::default(),
                };
                let elements = match (names, c.ops[0]) {
                    (Expr::StringLiteral(_), CmpOp::Eq | CmpOp::NotEq) => std::slice::from_ref(names),
                    (Expr::Tuple(t), CmpOp::In | CmpOp::NotIn) => &t.elts,
                    (Expr::List(l), CmpOp::In | CmpOp::NotIn) => &l.elts,
                    (Expr::Set(s), CmpOp::In | CmpOp::NotIn) => &s.elts,
                    _ => return Facts::default(),
                };
                let literals: HashSet<String> = elements.iter()
                    .filter_map(|element| element.as_string_literal_expr().map(|name| name.value.to_str().to_string()))
                    .collect();
                let known = if matches!(c.ops[0], CmpOp::Eq | CmpOp::In) != holds {
                    ModelNames::NoneOf(literals)
                } else if elements.iter().all(|element| element.is_string_literal_expr()) {
                    ModelNames::OneOf(literals)
                } else {
                    return Facts::default();
                };
                records_path(records).map(|path| Facts::from_iter([(path, known)])).unwrap_or_default()
            },
            _ => Facts::default(),
        }
    }

    fn both(&self, mut one: Facts, other: Facts) -> Facts {
        for (path, names) in other {
            let names = match one.remove(&path) {
                Some(known) => known.both(names),
                None => names,
            };
            one.insert(path, names);
        }
        one
    }

    fn enters(&self, stmt: &Stmt, _offset: TextSize, facts: &mut Facts) {
        match stmt {
            Stmt::FunctionDef(f) => forget_parameters(facts, &f.parameters),
            // an iteration runs after the others
            Stmt::For(f) => {
                let iterated = records_path(&f.iter).and_then(|path| facts.get(&path).cloned());
                self.may_have_run(std::slice::from_ref(stmt), facts);
                if let (Expr::Name(target), Some(iterated)) = (&*f.target, iterated) {
                    facts.insert(target.id.to_string(), iterated);
                }
            },
            Stmt::While(_) | Stmt::Match(_) => self.may_have_run(std::slice::from_ref(stmt), facts),
            Stmt::With(w) => {
                for target in w.items.iter().filter_map(|item| item.optional_vars.as_ref()) {
                    forget_target(facts, target);
                }
            },
            _ => {},
        }
    }

    fn after(&self, stmt: &Stmt, facts: &mut Facts) {
        match stmt {
            Stmt::Assign(assign) => {
                let same = records_path(&assign.value).and_then(|path| facts.get(&path).cloned());
                self.may_have_run(std::slice::from_ref(stmt), facts);
                if let Some(same) = same {
                    for target in assign.targets.iter().filter_map(attribute_path) {
                        facts.insert(target.into_owned(), same.clone());
                    }
                }
            },
            Stmt::If(i) => {
                // what a body that leaves assigns is not read after it
                let bodies = std::iter::once(&i.body).chain(i.elif_else_clauses.iter().map(|clause| &clause.body));
                for body in bodies.filter(|body| !leaves(body)) {
                    self.may_have_run(body, facts);
                }
                if let Some(holds) = test_after(i, leaves) {
                    *facts = self.both(std::mem::take(facts), self.implies(&i.test, holds));
                }
            },
            _ => self.may_have_run(std::slice::from_ref(stmt), facts),
        }
    }

    fn may_have_run(&self, stmts: &[Stmt], facts: &mut Facts) {
        if facts.is_empty() {
            return;
        }
        let mut bound = Bound(vec![]);
        for stmt in stmts {
            bound.visit_stmt(stmt);
        }
        for path in bound.0 {
            forget(facts, &path);
        }
    }

    fn iterates(&self, generator: &Comprehension, facts: &mut Facts) {
        let iterated = records_path(&generator.iter).and_then(|path| facts.get(&path).cloned());
        forget_target(facts, &generator.target);
        if let (Expr::Name(target), Some(iterated)) = (&generator.target, iterated) {
            facts.insert(target.id.to_string(), iterated);
        }
    }

    fn enters_lambda(&self, lambda: &ExprLambda, facts: &mut Facts) {
        if let Some(parameters) = lambda.parameters.as_deref() {
            forget_parameters(facts, parameters);
        }
    }
}

/// What both tell of the same records.
fn either(one: Facts, mut other: Facts) -> Facts {
    one.into_iter()
        .filter_map(|(path, names)| other.remove(&path).map(|other| (path, names.either(other))))
        .collect()
}

fn forget_parameters(facts: &mut Facts, parameters: &Parameters) {
    for parameter in parameters.iter() {
        forget(facts, parameter.name().as_str());
    }
}

fn forget_target(facts: &mut Facts, target: &Expr) {
    let mut bound = Bound(vec![]);
    bound.target(target);
    for path in bound.0 {
        forget(facts, &path);
    }
}

/// The names and attributes statements bind, not in the functions and classes they define. `records |= others` keeps
/// the model of `records`.
struct Bound(Vec<String>);

impl Bound {
    fn name(&mut self, name: &str) {
        self.0.push(name.to_string());
    }

    fn target(&mut self, target: &Expr) {
        match target {
            Expr::Name(_) | Expr::Attribute(_) => self.0.extend(attribute_path(target).map(|path| path.into_owned())),
            Expr::Tuple(tuple) => tuple.elts.iter().for_each(|element| self.target(element)),
            Expr::List(list) => list.elts.iter().for_each(|element| self.target(element)),
            Expr::Starred(starred) => self.target(&starred.value),
            _ => {},
        }
    }
}

impl<'x> Visitor<'x> for Bound {
    fn visit_stmt(&mut self, stmt: &'x Stmt) {
        match stmt {
            Stmt::FunctionDef(f) => return self.name(f.name.as_str()),
            Stmt::ClassDef(c) => return self.name(c.name.as_str()),
            Stmt::Assign(assign) => assign.targets.iter().for_each(|target| self.target(target)),
            Stmt::AnnAssign(assign) if assign.value.is_some() => self.target(&assign.target),
            Stmt::Delete(delete) => delete.targets.iter().for_each(|target| self.target(target)),
            Stmt::For(f) => self.target(&f.target),
            Stmt::With(w) => w.items.iter().filter_map(|item| item.optional_vars.as_ref()).for_each(|target| self.target(target)),
            Stmt::Import(import) => import.names.iter().for_each(|alias| {
                let name = alias.asname.as_ref().unwrap_or(&alias.name).as_str();
                self.name(path_root(name));
            }),
            Stmt::ImportFrom(import) => import.names.iter().for_each(|alias| self.name(alias.asname.as_ref().unwrap_or(&alias.name).as_str())),
            _ => {},
        }
        visitor::walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &'x Expr) {
        match expr {
            Expr::Named(named) => self.target(&named.target),
            Expr::Lambda(_) => return,
            _ => {},
        }
        visitor::walk_expr(self, expr);
    }

    fn visit_except_handler(&mut self, handler: &'x ExceptHandler) {
        let ExceptHandler::ExceptHandler(inner) = handler;
        if let Some(name) = inner.name.as_ref() {
            self.name(name.as_str());
        }
        visitor::walk_except_handler(self, handler);
    }

    fn visit_pattern(&mut self, pattern: &'x Pattern) {
        match pattern {
            Pattern::MatchAs(m) => m.name.iter().for_each(|name| self.name(name.as_str())),
            Pattern::MatchStar(m) => m.name.iter().for_each(|name| self.name(name.as_str())),
            Pattern::MatchMapping(m) => m.rest.iter().for_each(|name| self.name(name.as_str())),
            _ => {},
        }
        visitor::walk_pattern(self, pattern);
    }
}
