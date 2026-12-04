//! The keys of values a class overriding `create`, `write`, `copy`, `copy_data` or `new` takes out of them itself, so
//! that they need not be fields: `account.payment.create` does `vals.pop('write_off_line_vals')`.

use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{CmpOp, Comprehension, Expr, ExprContext, Stmt, StmtClassDef, StmtFunctionDef};

use crate::constants::OYarn;
use crate::oyarn;
use crate::utils::HashSet;

/// The keys a class takes, see [`of_class`].
#[derive(Clone, Debug, Default)]
pub struct ValuesKeys {
    /// Read by the body of `create`.
    pub create: HashSet<OYarn>,
    /// Read by the body of `write`.
    pub write: HashSet<OYarn>,
    /// Read by the bodies of `copy` and `copy_data` (`default`), which give it to `create`.
    pub copy: HashSet<OYarn>,
    /// Read by the body of `new`.
    pub new: HashSet<OYarn>,
    /// The strings of the lists of the class that `create` or `write` uses
    /// (`ALIAS_WRITEABLE_FIELDS = ['alias_contact', ...]`): the code they are given to does the reading, for both.
    pub lists: HashSet<OYarn>,
}

/// The keys a class overriding `create`, `write`, `copy`, `copy_data` or `new` reads itself: in each body `vals.pop('k')`, `vals.get('k')`,
/// `vals['k']`, `del vals['k']` and `'k' in vals`, `vals` being the parameter, one of its items or a copy; and the
/// strings of the lists of the class it uses. `None` for a class that overrides neither, or takes nothing.
pub fn of_class(class_def: &StmtClassDef) -> Option<ValuesKeys> {
    let mut keys = ValuesKeys::default();
    let mut used = HashSet::default();
    let mut overrides = false;
    for stmt in class_def.body.iter() {
        let Stmt::FunctionDef(function) = stmt else { continue };
        let read = match function.name.id.as_str() {
            "create" => &mut keys.create,
            "write" => &mut keys.write,
            "copy" | "copy_data" => &mut keys.copy,
            "new" => &mut keys.new,
            _ => continue,
        };
        overrides = true;
        let mut reads = Reads::new(function);
        reads.visit_body(&function.body);
        read.extend(reads.keys);
        used.extend(reads.used);
    }
    if !overrides {
        return None;
    }
    for stmt in class_def.body.iter() {
        let Stmt::Assign(assign) = stmt else { continue };
        if !assign.targets.iter().any(|target| matches!(target, Expr::Name(name) if used.contains(name.id.as_str()))) {
            continue;
        }
        let elements = match assign.value.as_ref() {
            Expr::List(list) => &list.elts,
            Expr::Tuple(tuple) => &tuple.elts,
            Expr::Set(set) => &set.elts,
            _ => continue,
        };
        keys.lists.extend(elements.iter().filter_map(|element| element.as_string_literal_expr().map(|key| oyarn!("{}", key.value.to_str()))));
    }
    let read = [&keys.create, &keys.write, &keys.copy, &keys.new, &keys.lists];
    read.iter().any(|keys| !keys.is_empty()).then_some(keys)
}

/// The reads of the values given to a `create` or a `write`.
struct Reads {
    /// The names holding the values, their items or copies of them.
    values: HashSet<String>,
    keys: HashSet<OYarn>,
    /// The names and attributes used.
    used: HashSet<String>,
}

impl Reads {
    fn new(function: &StmtFunctionDef) -> Reads {
        let parameters = &function.parameters;
        let values = parameters.posonlyargs.iter().chain(parameters.args.iter()).nth(1)
            .map(|parameter| parameter.parameter.name.to_string());
        let mut reads = Reads { values: values.into_iter().collect(), keys: HashSet::default(), used: HashSet::default() };
        // the names assigned the values, whatever the order (`for vals in vals_list`, `vals = dict(vals)`)
        loop {
            let known = reads.values.len();
            let mut names = Names(&mut reads.values);
            names.visit_body(&function.body);
            if reads.values.len() == known {
                return reads;
            }
        }
    }

    fn add(&mut self, key: &Expr) {
        if let Expr::StringLiteral(key) = key {
            self.keys.insert(oyarn!("{}", key.value.to_str()));
        }
    }
}

impl<'a> Visitor<'a> for Reads {
    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Call(call) => {
                if let Expr::Attribute(method) = call.func.as_ref()
                    && matches!(method.attr.as_str(), "pop" | "get")
                    && is_values(&method.value, &self.values)
                    && let Some(key) = call.arguments.args.first()
                {
                    self.add(key);
                }
            },
            Expr::Subscript(subscript) if subscript.ctx != ExprContext::Store && is_values(&subscript.value, &self.values) => {
                self.add(&subscript.slice);
            },
            Expr::Compare(compare) if matches!(compare.ops.first(), Some(CmpOp::In | CmpOp::NotIn))
                && is_values(&compare.comparators()[0], &self.values) => {
                self.add(compare.first_operand());
            },
            Expr::Name(name) => {
                self.used.insert(name.id.to_string());
            },
            Expr::Attribute(attribute) => {
                self.used.insert(attribute.attr.to_string());
            },
            _ => {},
        }
        visitor::walk_expr(self, expr);
    }
}

/// Adds the names assigned the values.
struct Names<'v>(&'v mut HashSet<String>);

impl Names<'_> {
    fn assign(&mut self, target: &Expr, value: &Expr) {
        match (target, value) {
            (Expr::Name(name), _) if is_values(value, self.0) => {
                self.0.insert(name.id.to_string());
            },
            (Expr::Tuple(targets), Expr::Tuple(values)) if targets.elts.len() == values.elts.len() => {
                targets.elts.iter().zip(values.elts.iter()).for_each(|(target, value)| self.assign(target, value));
            },
            _ => {},
        }
    }

    /// `for target in iter`: the items of the values are values, also through `enumerate` and `zip`.
    fn iterate(&mut self, target: &Expr, iter: &Expr) {
        if let Expr::Call(call) = iter
            && let Expr::Name(function) = call.func.as_ref()
            && let Expr::Tuple(targets) = target
        {
            let args = &call.arguments.args;
            match function.id.as_str() {
                "enumerate" if targets.elts.len() == 2 && !args.is_empty() => return self.iterate(&targets.elts[1], &args[0]),
                "zip" => return targets.elts.iter().zip(args.iter()).for_each(|(target, arg)| self.iterate(target, arg)),
                _ => {},
            }
        }
        self.assign(target, iter);
    }

    fn generators(&mut self, generators: &[Comprehension]) {
        generators.iter().for_each(|generator| self.iterate(&generator.target, &generator.iter));
    }
}

impl<'a> Visitor<'a> for Names<'_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::Assign(assign) => assign.targets.iter().for_each(|target| self.assign(target, &assign.value)),
            Stmt::AnnAssign(assign) => assign.value.iter().for_each(|value| self.assign(&assign.target, value)),
            Stmt::For(f) => self.iterate(&f.target, &f.iter),
            _ => {},
        }
        visitor::walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Named(named) => self.assign(&named.target, &named.value),
            Expr::ListComp(c) => self.generators(&c.generators),
            Expr::SetComp(c) => self.generators(&c.generators),
            Expr::Generator(c) => self.generators(&c.generators),
            Expr::DictComp(c) => self.generators(&c.generators),
            _ => {},
        }
        visitor::walk_expr(self, expr);
    }
}

/// Whether `expr` is the values held by the names `values`, an item of them or a copy: `vals`, `vals_list[0]`,
/// `[vals]`, `dict(vals)`, `{**vals, ...}`, `vals.copy()`, `vals if isinstance(vals, list) else [vals]`.
fn is_values(expr: &Expr, values: &HashSet<String>) -> bool {
    let is = |expr: &Expr| is_values(expr, values);
    match expr {
        Expr::Name(name) => values.contains(name.id.as_str()),
        Expr::Named(named) => is(&named.value),
        Expr::Starred(starred) => is(&starred.value),
        Expr::List(list) => list.elts.iter().any(is),
        Expr::Tuple(tuple) => tuple.elts.iter().any(is),
        Expr::ListComp(c) => is(&c.elt),
        Expr::Generator(c) => is(&c.elt),
        Expr::If(i) => is(&i.body) || is(&i.orelse),
        Expr::BoolOp(b) => b.values.iter().any(is),
        Expr::BinOp(b) => is(&b.left) || is(&b.right),
        // `{**vals}`
        Expr::Dict(dict) => dict.items.iter().any(|item| item.key.is_none() && is(&item.value)),
        // `vals_list[0]`, not `vals['line_ids']`
        Expr::Subscript(subscript) => !subscript.slice.is_string_literal_expr() && is(&subscript.value),
        // `{k: v for k, v in vals.items()}`
        Expr::DictComp(c) => c.generators.iter().any(|generator| match &generator.iter {
            Expr::Call(call) => matches!(call.func.as_ref(), Expr::Attribute(method) if method.attr.as_str() == "items" && is(&method.value)),
            iter => is(iter),
        }),
        Expr::Call(call) => match call.func.as_ref() {
            Expr::Attribute(method) if method.attr.as_str() == "copy" && call.arguments.is_empty() => is(&method.value),
            Expr::Name(function) if matches!(function.id.as_str(), "dict" | "list" | "tuple" | "reversed" | "copy" | "deepcopy" | "frozendict" | "defaultdict") =>
                call.arguments.args.iter().any(is),
            Expr::Attribute(function) if matches!(function.attr.as_str(), "copy" | "deepcopy") => call.arguments.args.iter().any(is),
            _ => false,
        },
        _ => false,
    }
}
