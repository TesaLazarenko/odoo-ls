//! What is put into the text of an SQL query: a text field of a record (OLS03048) or what the browser sent (OLS03049). Such
//! a value belongs to the parameters, where a quote in it does no harm.
//!
//! One pass over a function follows what each variable may hold, joining the branches. The type of a field is asked only for
//! what does reach the text of a query.

use std::ops::ControlFlow;

use ruff_python_ast::token::TokenKind;
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{
    AnyRootNodeRef, BoolOp, CmpOp, Comprehension, Decorator, ExceptHandler, Expr, ExprCall, InterpolatedStringElement, Operator, Pattern, Stmt,
    StmtFunctionDef, UnaryOp,
};
use ruff_text_size::{Ranged, TextRange, TextSize};

use super::sql_calls::{is_query_name, query_call, QueryCall};
use super::value_types::record_models;
use super::PythonValidator;
use crate::core::diagnostics::{create_diag, Diag, DiagnosticCode};
use crate::core::evaluation_context::{ContextKey, ContextValue};
use crate::core::generics::owner_class;
use crate::core::known_value::ast_of;
use crate::core::python_arch_eval::PythonArchEval;
use crate::core::static_condition::{reachable_bodies, StaticTarget};
use crate::core::symbols::symbol_keys::{ClassKey, FunctionKey, ModelSymbolKey, SourceFileKey, SymbolKey};
use crate::core::symbols::SymbolTable;
use crate::features::node_index_ast::IndexedModule;
use crate::threads::SessionInfo;
use crate::utils::{HashMap, HashSet};

/// The fields that hold a text of the user.
const TEXT_FIELDS: &[&str] = &["Char", "Text", "Html"];

/// Text fields whose values Odoo checks: technical names and the code of a language.
const CHECKED_FIELDS: &[(&str, &[&str])] = &[
    ("ir.model", &["model"]),
    ("ir.model.fields", &["name", "model", "relation", "relation_table"]),
    ("res.lang", &["code"]),
];

/// How many `related` fields are followed.
const MAX_RELATED: usize = 8;

/// How many loops inside each other are read twice.
const MAX_LOOPS: usize = 5;

#[derive(Clone, PartialEq, Debug)]
enum Origin<'a> {
    /// What the browser sent, as it is called in the code.
    Browser(String),
    /// The value of `path` (`name`, `partner_id.name`) on the records `base`, if it is a text field.
    Field(&'a Expr, String),
}

/// A part of a value that may be unsafe in the text of a query.
#[derive(Clone, PartialEq, Debug)]
struct Source<'a> {
    origin: Origin<'a>,
    /// Put into another text. The whole value of a field may be meant as a query (`cr.execute(report.query)`).
    is_inserted: bool,
}

type Sources<'a> = Vec<Source<'a>>;

/// The variables, and the paths of them that the code sets or checks (`self.name`, `kw["q"]`). No sources: safe. Of a dict with
/// items of its own here the variable has the keys, `x[*]` the values whose keys are not known.
type State<'a> = HashMap<String, Sources<'a>>;

fn add<'a>(into: &mut Sources<'a>, from: Sources<'a>) {
    for source in from {
        if !into.contains(&source) {
            into.push(source);
        }
    }
}

fn inserted(mut sources: Sources) -> Sources {
    sources.iter_mut().for_each(|source| source.is_inserted = true);
    sources
}

/// What holds after either of two branches.
fn join<'a>(one: State<'a>, mut other: State<'a>) -> State<'a> {
    let mut joined = State::default();
    let is_path = |key: &str| key.contains(['.', '[']);
    for (key, mut sources) in one {
        match other.remove(&key) {
            Some(more) => add(&mut sources, more),
            // checked in one branch only: what it is without the check
            None if sources.is_empty() && is_path(&key) => continue,
            None => {}
        }
        joined.insert(key, sources);
    }
    joined.extend(other.into_iter().filter(|(key, sources)| !sources.is_empty() || !is_path(key)));
    joined
}

fn join_all<'a>(states: impl IntoIterator<Item = State<'a>>) -> Option<State<'a>> {
    states.into_iter().reduce(join)
}

/// The name of a variable or of a path from it: `q`, `self.name`, `kw["q"]`, also for `kw.get("q")`.
fn key_of(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Name(name) => Some(name.id.to_string()),
        Expr::Attribute(attribute) => Some(format!("{}.{}", key_of(&attribute.value)?, attribute.attr)),
        Expr::Subscript(subscript) => Some(item_key(&key_of(&subscript.value)?, subscript.slice.as_string_literal_expr()?.value.to_str())),
        Expr::Call(call) => {
            let method = call.func.as_attribute_expr().filter(|method| method.attr.as_str() == "get")?;
            Some(item_key(&key_of(&method.value)?, call.arguments.args.first()?.as_string_literal_expr()?.value.to_str()))
        }
        _ => None,
    }
}

fn item_key(base: &str, item: &str) -> String {
    format!("{base}[{item}]")
}

/// The values of a dict whose keys are not known.
const ANY_ITEM: &str = "*";

fn called_name(call: &ExprCall) -> Option<&str> {
    match &*call.func {
        Expr::Name(name) => Some(name.id.as_str()),
        Expr::Attribute(attribute) => Some(attribute.attr.as_str()),
        _ => None,
    }
}

fn is_name(expr: &Expr, expected: &str) -> bool {
    matches!(expr, Expr::Name(name) if name.id.as_str() == expected)
}

/// How `expr` is called if it is what the browser sent: `request.params`, `request.httprequest.args`...
fn browser_data(expr: &Expr) -> Option<String> {
    let (attribute, is_call) = match expr {
        Expr::Attribute(attribute) => (attribute, false),
        Expr::Call(call) => (call.func.as_attribute_expr()?, true),
        _ => return None,
    };
    let name = attribute.attr.as_str();
    let of_request = is_name(&attribute.value, "request");
    let of_http_request = matches!(&*attribute.value, Expr::Attribute(inner) if inner.attr.as_str() == "httprequest" && is_name(&inner.value, "request"));
    let is_data = match is_call {
        false => {
            (of_request && name == "params")
                || (of_http_request && matches!(name, "args" | "form" | "values" | "data" | "json" | "files" | "headers" | "cookies"))
        }
        true => {
            (of_request && matches!(name, "get_json_data" | "get_http_params")) || (of_http_request && matches!(name, "get_data" | "get_json"))
        }
    };
    let owner = if of_http_request { "request.httprequest" } else { "request" };
    is_data.then(|| format!("{owner}.{name}{}", if is_call { "()" } else { "" }))
}

/// The key and the letter of each `%` placeholder of `text`.
fn conversions(text: &str) -> Vec<(Option<&str>, char)> {
    let mut found = vec![];
    let mut rest = text;
    while let Some(at) = rest.find('%') {
        rest = &rest[at + 1..];
        let mut key = None;
        if let Some(named) = rest.strip_prefix('(')
            && let Some(end) = named.find(')')
        {
            key = Some(&named[..end]);
            rest = &named[end + 1..];
        }
        let Some(letter) = rest.find(|letter: char| !matches!(letter, '#' | '0'..='9' | '-' | '+' | ' ' | '.' | '*')) else { break };
        let conversion = rest[letter..].chars().next().unwrap_or('%');
        rest = &rest[letter + conversion.len_utf8()..];
        if conversion != '%' {
            found.push((key, conversion));
        }
    }
    found
}

fn is_number_letter(letter: char) -> bool {
    matches!(letter, 'd' | 'i' | 'u' | 'f' | 'F' | 'e' | 'E' | 'g' | 'G' | 'x' | 'X' | 'o')
}

/// `request.env`, `Model._fields`: the names of the models or the fields, which the code declares.
fn is_registry(expr: &Expr) -> bool {
    matches!(expr, Expr::Attribute(attribute) if matches!(attribute.attr.as_str(), "env" | "_fields" | "registry" | "pool"))
}

/// What a parameter of a route is, by its converter.
#[derive(Clone, PartialEq, Debug)]
enum RouteParameter {
    Number,
    /// `<model("res.partner"):partner>`
    Records(String),
    Text,
}

fn is_route(decorator: &Decorator) -> bool {
    matches!(&decorator.expression, Expr::Call(call) if called_name(call) == Some("route"))
}

/// The parameters of a route.
#[derive(Default)]
struct Route {
    /// Those that its addresses name.
    named: HashMap<String, RouteParameter>,
    /// An address is not written there: the types of the other parameters are not known.
    is_unread: bool,
}

/// The written parts of the addresses in `expr`: `f"{API}/<int:number>"`, `API + "/<int:number>"`. False when one has none.
fn read_addresses(expr: &Expr, addresses: &mut Vec<String>) -> bool {
    match expr {
        Expr::StringLiteral(address) => addresses.push(address.value.to_string()),
        Expr::FString(address) => {
            let literals = address.value.elements().filter_map(|element| Some(&*element.as_literal()?.value));
            addresses.push(literals.collect::<Vec<_>>().join(" "));
        }
        Expr::BinOp(operation) if operation.op == Operator::Add => {
            let left = read_addresses(&operation.left, addresses);
            return read_addresses(&operation.right, addresses) || left;
        }
        Expr::List(_) | Expr::Tuple(_) => {
            let unread = items(expr).unwrap_or_default().iter().filter(|address| !read_addresses(address, addresses)).count();
            return unread == 0;
        }
        _ => return false,
    }
    true
}

/// The route that `definition` declares. `None` when it is that of the method it overrides.
fn declared_route(definition: &StmtFunctionDef) -> Option<Route> {
    let call = definition.decorator_list.iter().find(|decorator| is_route(decorator))?.expression.as_call_expr()?;
    let mut addresses = vec![];
    let is_unread = !read_addresses(call.arguments.find_argument_value("route", 0)?, &mut addresses);
    let mut parameters: HashMap<String, RouteParameter> = HashMap::default();
    for part in addresses.iter().flat_map(|address| address.split('<').skip(1)) {
        let Some((inside, _)) = part.split_once('>') else { continue };
        let (converter, name) = inside.rsplit_once(':').unwrap_or(("", inside));
        let (converter, arguments) = converter.split_once('(').unwrap_or((converter, ""));
        let parameter = match converter.trim() {
            "int" | "float" => RouteParameter::Number,
            "model" | "models" => RouteParameter::Records(arguments.split(['"', '\'']).nth(1).unwrap_or_default().to_string()),
            _ => RouteParameter::Text,
        };
        // of several addresses, one that lets any text through decides
        match parameters.get(name) {
            Some(before) if *before != parameter => parameters.insert(name.to_string(), RouteParameter::Text),
            _ => parameters.insert(name.to_string(), parameter),
        };
    }
    Some(Route { named: parameters, is_unread })
}

/// The parameters of the route that `function` overrides with `@route()`.
fn inherited_route(session: &mut SessionInfo, function: FunctionKey) -> Option<Route> {
    let mut current = function;
    let mut visited = HashSet::default();
    while visited.insert(current) {
        let SymbolKey::Class(class) = owner_class(session, current.into())? else { return None };
        let name = session.st()[current].name.to_string();
        let module = session.st().find_module(current);
        let bases = SymbolTable::get_member_symbol(session, class.into(), &name, module, false, false, true, false, true).0;
        let &SymbolKey::Function(base) = bases.first()? else { return None };
        let file = session.st().get_file(base.into())?;
        let ast = ast_of(session, file)?;
        let index = session.st()[base].node_index.load();
        index.as_u32()?;
        let AnyRootNodeRef::Stmt(Stmt::FunctionDef(definition)) = ast.get_by_index(index) else { return None };
        if let Some(route) = declared_route(definition) {
            return Some(route);
        }
        current = base;
    }
    None
}

/// Whether the function has a call that may be a query.
fn has_query(definition: &StmtFunctionDef) -> bool {
    struct Finder(bool);
    impl<'a> Visitor<'a> for Finder {
        fn visit_expr(&mut self, expr: &'a Expr) {
            self.0 = self.0 || matches!(expr, Expr::Call(call) if called_name(call).is_some_and(is_query_name));
            if !self.0 {
                visitor::walk_expr(self, expr);
            }
        }
    }
    let mut finder = Finder(false);
    finder.visit_body(&definition.body);
    finder.0
}

/// OLS03048 and OLS03049 for the queries of a function.
pub(super) fn check(session: &mut SessionInfo, function: FunctionKey, definition: &StmtFunctionDef, ast: &IndexedModule) -> Vec<Diag> {
    if !has_query(definition) {
        return vec![];
    }
    let Some(file) = session.st().get_file(function.into()) else { return vec![] };
    let mut state = State::default();
    let mut route_models = HashMap::default();
    let parameters = &definition.parameters;
    if definition.decorator_list.iter().any(is_route) {
        let route = declared_route(definition).or_else(|| inherited_route(session, function)).unwrap_or_default();
        let is_rest = |name: &str| parameters.kwarg.as_ref().is_some_and(|rest| rest.name.as_str() == name);
        let named = parameters.iter_non_variadic_params().map(|parameter| parameter.name().as_str());
        let variadic = parameters.vararg.iter().chain(&parameters.kwarg).map(|parameter| parameter.name.as_str());
        for name in named.chain(variadic).filter(|&name| name != "self") {
            match route.named.get(name) {
                Some(RouteParameter::Number) => {}
                None if route.is_unread && !is_rest(name) => {}
                Some(RouteParameter::Records(model)) => {
                    route_models.insert(name.to_string(), model.clone());
                }
                _ => {
                    state.insert(name.to_string(), vec![Source { origin: Origin::Browser(name.to_string()), is_inserted: false }]);
                }
            }
        }
    }
    let given = parameters.iter().map(|parameter| parameter.name().to_string()).filter(|name| !matches!(name.as_str(), "self" | "cls")).collect();
    let mut pass = Pass { session, file, ast, state, given, route_models, loops: vec![], reported: HashSet::default(), diagnostics: vec![] };
    let _ = pass.body(&definition.body);
    pass.diagnostics
}

/// What holds at each `break` and at each `continue` of a loop.
#[derive(Default)]
struct Exits<'a> {
    breaks: Vec<State<'a>>,
    continues: Vec<State<'a>>,
}

struct Pass<'a, 's, 'o> {
    session: &'s mut SessionInfo<'o>,
    file: SourceFileKey,
    ast: &'a IndexedModule,
    state: State<'a>,
    /// The parameters of the function: what they hold is known only once they are assigned.
    given: HashSet<String>,
    /// The records that the route gives, by the parameter.
    route_models: HashMap<String, String>,
    /// The loops around.
    loops: Vec<Exits<'a>>,
    /// The body of a loop is read twice.
    reported: HashSet<TextSize>,
    diagnostics: Vec<Diag>,
}

/// `Break`: what follows in the block does not run.
type Flow = ControlFlow<()>;

impl<'a> Pass<'a, '_, '_> {
    fn body(&mut self, body: &'a [Stmt]) -> Flow {
        body.iter().try_for_each(|statement| self.statement(statement))
    }

    /// Reads `run` on a copy of the state; the state after it, if its end is reached.
    fn branch(&mut self, before: State<'a>, run: impl FnOnce(&mut Self) -> Flow) -> Option<State<'a>> {
        let around = std::mem::replace(&mut self.state, before);
        let flow = run(self);
        let after = std::mem::replace(&mut self.state, around);
        flow.is_continue().then_some(after)
    }

    /// Goes on with what the branches leave.
    fn go_on(&mut self, branches: Vec<Option<State<'a>>>) -> Flow {
        match join_all(branches.into_iter().flatten()) {
            Some(state) => {
                self.state = state;
                Flow::Continue(())
            }
            None => Flow::Break(()),
        }
    }

    fn statement(&mut self, statement: &'a Stmt) -> Flow {
        match statement {
            Stmt::Expr(expression) => {
                self.eval(&expression.value);
            }
            Stmt::Assign(assign) => {
                let value = self.eval(&assign.value);
                for target in &assign.targets {
                    self.assign(target, Some(&assign.value), value.clone());
                }
            }
            Stmt::AnnAssign(assign) => {
                if let Some(given) = &assign.value {
                    let value = self.eval(given);
                    self.assign(&assign.target, Some(given), value);
                }
            }
            Stmt::AugAssign(assign) => {
                let mut value = self.eval(&assign.target);
                add(&mut value, self.eval(&assign.value));
                if matches!(assign.op, Operator::Add | Operator::Mod)
                    && let Some(key) = key_of(&assign.target)
                {
                    self.state.insert(key, inserted(value));
                }
            }
            Stmt::Return(return_) => {
                if let Some(value) = &return_.value {
                    self.eval(value);
                }
                return Flow::Break(());
            }
            Stmt::Raise(raise) => {
                for value in raise.exc.iter().chain(&raise.cause) {
                    self.eval(value);
                }
                return Flow::Break(());
            }
            Stmt::Break(_) | Stmt::Continue(_) => {
                let state = self.state.clone();
                if let Some(exits) = self.loops.last_mut() {
                    if statement.is_break_stmt() { exits.breaks.push(state) } else { exits.continues.push(state) }
                }
                return Flow::Break(());
            }
            Stmt::Assert(assert) => {
                self.eval(&assert.test);
                self.checked(&assert.test, true);
            }
            Stmt::Delete(delete) => {
                for target in &delete.targets {
                    if let Some(key) = key_of(target) {
                        self.state.remove(&key);
                    }
                }
            }
            Stmt::If(if_) => {
                let reachable = reachable_bodies(if_, StaticTarget::of(self.session.sync_odoo));
                let clauses = if_.elif_else_clauses.iter().map(|clause| (clause.test.as_ref(), &clause.body));
                let mut ends = vec![];
                let mut has_else = false;
                for ((test, body), reachable) in std::iter::once((Some(&*if_.test), &if_.body)).chain(clauses).zip(reachable) {
                    has_else |= test.is_none();
                    if let Some(test) = test {
                        self.eval(test);
                    }
                    if reachable {
                        let end = self.branch(self.state.clone(), |pass| {
                            if let Some(test) = test {
                                pass.checked(test, true);
                            }
                            pass.body(body)
                        });
                        ends.push(end);
                    }
                    if let Some(test) = test {
                        self.checked(test, false);
                    }
                }
                if !has_else {
                    ends.push(Some(self.state.clone()));
                }
                return self.go_on(ends);
            }
            Stmt::For(for_) => {
                self.eval(&for_.iter);
                return self.repeated(&for_.body, &for_.orelse, None, |pass| pass.assign_items(&for_.target, &for_.iter));
            }
            Stmt::While(while_) => {
                return self.repeated(&while_.body, &while_.orelse, Some(&while_.test), |pass| pass.checked(&while_.test, true));
            }
            Stmt::With(with) => {
                for item in &with.items {
                    self.eval(&item.context_expr);
                    if let Some(target) = &item.optional_vars {
                        self.assign(target, None, vec![]);
                    }
                }
                return self.body(&with.body);
            }
            Stmt::Try(try_) => {
                let before = self.state.clone();
                let after = self.branch(before.clone(), |pass| pass.body(&try_.body));
                // the body may stop anywhere: before it, or after what it does
                let stopped = after.iter().cloned().fold(before, join);
                let mut ends = vec![after.and_then(|after| self.branch(after, |pass| pass.body(&try_.orelse)))];
                for handler in &try_.handlers {
                    let ExceptHandler::ExceptHandler(handler) = handler;
                    ends.push(self.branch(stopped.clone(), |pass| pass.body(&handler.body)));
                }
                let flow = self.go_on(ends);
                if flow.is_break() {
                    self.state = stopped;
                }
                let last = self.body(&try_.finalbody);
                return if flow.is_break() { flow } else { last };
            }
            Stmt::Match(match_) => {
                self.eval(&match_.subject);
                let subject = key_of(&match_.subject);
                let mut ends = vec![];
                let mut has_default = false;
                for case in &match_.cases {
                    has_default |= case.guard.is_none() && case.pattern.is_irrefutable();
                    let end = self.branch(self.state.clone(), |pass| {
                        if let Some(key) = &subject
                            && is_literal_pattern(&case.pattern)
                        {
                            pass.state.insert(key.clone(), vec![]);
                        }
                        if let Some(guard) = &case.guard {
                            pass.eval(guard);
                            pass.checked(guard, true);
                        }
                        pass.body(&case.body)
                    });
                    ends.push(end);
                }
                if !has_default {
                    ends.push(Some(self.state.clone()));
                }
                return self.go_on(ends);
            }
            // another function is read on its own
            _ => {}
        }
        if PythonValidator::statement_terminates(statement) { Flow::Break(()) } else { Flow::Continue(()) }
    }

    /// The body of a loop, twice: what the first turn leaves reaches the second. `test`: of a `while`.
    fn repeated(&mut self, body: &'a [Stmt], orelse: &'a [Stmt], test: Option<&'a Expr>, start: impl Fn(&mut Self)) -> Flow {
        let mut breaks = vec![];
        // a second turn at each level of deep loops would take long
        let turns = if self.loops.len() < MAX_LOOPS { 2 } else { 1 };
        for _ in 0..turns {
            if let Some(test) = test {
                self.eval(test);
            }
            self.loops.push(Exits::default());
            let end = self.branch(self.state.clone(), |pass| {
                start(pass);
                pass.body(body)
            });
            let exits = self.loops.pop().unwrap_or_default();
            breaks.extend(exits.breaks);
            let before = std::mem::take(&mut self.state);
            self.state = exits.continues.into_iter().chain(end).fold(before, join);
        }
        if let Some(test) = test {
            self.checked(test, false);
        }
        let end = self.branch(self.state.clone(), |pass| pass.body(orelse));
        self.go_on(breaks.into_iter().map(Some).chain([end]).collect())
    }

    /// `given`: the expression of the value, when it is written there.
    fn assign(&mut self, target: &'a Expr, given: Option<&'a Expr>, value: Sources<'a>) {
        match target {
            Expr::Tuple(_) | Expr::List(_) => {
                let targets = items(target).unwrap_or_default();
                let values = given.and_then(items).filter(|values| values.len() == targets.len() && !values.iter().chain(targets).any(Expr::is_starred_expr));
                // all the values first: `a, b = b, a`
                let parts: Vec<_> = match values {
                    Some(values) => values.iter().map(|given| (Some(given), self.eval(given))).collect(),
                    None => targets.iter().map(|_| (None, value.clone())).collect(),
                };
                for (target, (given, value)) in targets.iter().zip(parts) {
                    self.assign(target, given, value);
                }
            }
            Expr::Starred(starred) => self.assign(&starred.value, None, value),
            _ => {
                let Some(key) = key_of(target) else {
                    // `parts[field] = value`
                    if let Expr::Subscript(subscript) = target
                        && let Some(base) = key_of(&subscript.value)
                    {
                        let keys = self.eval(&subscript.slice);
                        add(self.state.entry(item_key(&base, ANY_ITEM)).or_default(), value);
                        add(self.state.entry(base).or_default(), keys);
                    }
                    return;
                };
                // the value may be read from what it replaces: `vals = dict(vals)`
                let items = given.and_then(|given| self.dict_items(given));
                self.state.retain(|other, _| !other.strip_prefix(key.as_str()).is_some_and(|rest| rest.starts_with(['.', '['])));
                match items {
                    Some((keys, items)) => {
                        for (item, value) in items {
                            self.state.insert(item_key(&key, &item), value);
                        }
                        self.state.insert(key, keys);
                    }
                    None => {
                        self.state.insert(key, value);
                    }
                }
            }
        }
    }

    /// The keys and the items of a dict: written there, or a copy of a variable with known items.
    fn dict_items(&mut self, given: &'a Expr) -> Option<(Sources<'a>, Vec<(String, Sources<'a>)>)> {
        let copied = match given {
            Expr::Dict(dict) => {
                let mut keys = vec![];
                let mut items = vec![(ANY_ITEM.to_string(), vec![])];
                for item in &dict.items {
                    let value = self.eval(&item.value);
                    match (&item.key, item.key.as_ref().and_then(Expr::as_string_literal_expr)) {
                        (_, Some(name)) => items.push((name.value.to_string(), value)),
                        (Some(key), None) => {
                            add(&mut keys, self.eval(key));
                            add(&mut items[0].1, value);
                        }
                        // `**others`
                        (None, None) => {
                            add(&mut keys, self.iterated(&item.value));
                            add(&mut items[0].1, value);
                        }
                    }
                }
                return Some((keys, items));
            }
            Expr::Call(call) => match (&*call.func, &*call.arguments.args) {
                (Expr::Attribute(method), []) if method.attr.as_str() == "copy" => &*method.value,
                (Expr::Name(function), [copied]) if function.id.as_str() == "dict" && call.arguments.keywords.is_empty() => copied,
                _ => return None,
            },
            _ => given,
        };
        let name = copied.as_name_expr()?.id.as_str();
        if !self.has_items(name) {
            return None;
        }
        let items = self.state.iter().filter_map(|(key, value)| {
            let item = key.strip_prefix(name)?.strip_prefix('[')?.strip_suffix(']')?;
            Some((item.to_string(), value.clone()))
        });
        let items = items.collect();
        Some((self.state.get(name).cloned().unwrap_or_default(), items))
    }

    /// Whether the variable is a dict whose items are followed.
    fn has_items(&self, name: &str) -> bool {
        self.state.contains_key(&item_key(name, ANY_ITEM))
    }

    /// What a loop over `expr` gives, or `", ".join(expr)`: the keys of a dict.
    fn iterated(&mut self, expr: &'a Expr) -> Sources<'a> {
        match expr {
            Expr::Name(name) if self.has_items(name.id.as_str()) => self.state.get(name.id.as_str()).cloned().unwrap_or_default(),
            Expr::Dict(_) => self.dict_items(expr).map(|(keys, _)| keys).unwrap_or_default(),
            Expr::Call(call) => match (&*call.func, &*call.arguments.args) {
                (Expr::Attribute(method), []) if method.attr.as_str() == "keys" => self.iterated(&method.value),
                (Expr::Name(function), [of]) if is_copy_of_items(function.id.as_str()) => self.iterated(of),
                _ => self.eval(expr),
            },
            _ => self.eval(expr),
        }
    }

    /// Binds the target of a loop over `iter`, each name to its own part: `for index, (key, value) in enumerate(vals.items())`.
    fn assign_items(&mut self, target: &'a Expr, iter: &'a Expr) {
        if let Some(targets) = items(target).filter(|targets| !targets.iter().any(Expr::is_starred_expr)) {
            match iter {
                Expr::Call(call) => match (&*call.func, &*call.arguments.args, targets) {
                    (Expr::Attribute(method), [], [key, value]) if method.attr.as_str() == "items" => {
                        let keys = self.iterated(&method.value);
                        let values = self.eval(&method.value);
                        self.assign(key, None, keys);
                        return self.assign(value, None, values);
                    }
                    (Expr::Name(function), [of, ..], [index, value]) if function.id.as_str() == "enumerate" => {
                        self.assign_items(value, of);
                        return self.assign(index, None, vec![]);
                    }
                    (Expr::Name(function), of, _) if function.id.as_str() == "zip" && of.len() == targets.len() => {
                        return targets.iter().zip(of).for_each(|(target, of)| self.assign_items(target, of));
                    }
                    (Expr::Name(function), [of], _) if is_copy_of_items(function.id.as_str()) => return self.assign_items(target, of),
                    _ => {}
                },
                // `[("name", name), ("city", city)]`
                Expr::List(_) | Expr::Tuple(_) => {
                    let rows: Option<Vec<&'a [Expr]>> = items(iter).unwrap_or_default().iter().map(|row| items(row).filter(|row| row.len() == targets.len())).collect();
                    if let Some(rows) = rows {
                        let columns: Vec<Sources> = (0..targets.len()).map(|column| self.eval_all(rows.iter().map(|row| &row[column]))).collect();
                        return targets.iter().zip(columns).for_each(|(target, column)| self.assign(target, None, column));
                    }
                }
                _ => {}
            }
        }
        let values = self.iterated(iter);
        self.assign(target, None, values);
    }

    /// Marks what is safe when `test` is `truth`.
    fn checked(&mut self, test: &Expr, truth: bool) {
        for key in self.safe_if(test, truth) {
            self.state.insert(key, vec![]);
        }
    }

    /// The variables that `test` finds among constants, or plain, when it is `truth`.
    fn safe_if(&self, test: &Expr, truth: bool) -> Vec<String> {
        match test {
            // an empty value does no harm: `if order and order not in (...): raise`
            Expr::Name(_) | Expr::Attribute(_) | Expr::Subscript(_) if !truth => key_of(test).into_iter().collect(),
            Expr::UnaryOp(not) if not.op == UnaryOp::Not => self.safe_if(&not.operand, !truth),
            Expr::BoolOp(operation) => {
                let mut parts = operation.values.iter().map(|value| self.safe_if(value, truth));
                // every part of an `and` that is true is true, of one that is false any may be
                if (operation.op == BoolOp::And) == truth {
                    return parts.flatten().collect();
                }
                let first = parts.next().unwrap_or_default();
                parts.fold(first, |kept, part| kept.into_iter().filter(|key| part.contains(key)).collect())
            }
            Expr::Named(named) => self.safe_if(&named.value, truth),
            Expr::Compare(compare) => {
                let ([operator], [value, other]) = (&*compare.ops, &*compare.operands) else { return vec![] };
                let is_among = match operator {
                    CmpOp::In | CmpOp::Eq => truth,
                    CmpOp::NotIn | CmpOp::NotEq => !truth,
                    CmpOp::Is if other.is_none_literal_expr() => truth,
                    CmpOp::IsNot if other.is_none_literal_expr() => !truth,
                    _ => false,
                };
                if !is_among {
                    return vec![];
                }
                let is_equality = matches!(operator, CmpOp::Eq | CmpOp::NotEq);
                // `"asc" == q`
                let sides = if is_equality { vec![(value, other), (other, value)] } else { vec![(value, other)] };
                sides.into_iter().filter(|(_, among)| (!is_equality && is_registry(among)) || self.is_known(among)).filter_map(|(value, _)| key_of(value)).collect()
            }
            Expr::Call(call) if truth => {
                let first = call.arguments.args.first();
                let value = match (&*call.func, called_name(call)) {
                    (Expr::Attribute(method), Some("isdigit" | "isdecimal" | "isnumeric" | "isidentifier" | "isalnum" | "isalpha")) => Some(&*method.value),
                    (Expr::Name(_), Some("isinstance")) => match call.arguments.args.get(1) {
                        Some(Expr::Name(type_)) if matches!(type_.id.as_str(), "int" | "float" | "bool") => first,
                        _ => None,
                    },
                    // a pattern that the code checks the value by: `re.match(pattern, q, flags)`, `PATTERN.match(q)`
                    (Expr::Name(_), Some("match" | "fullmatch")) => call.arguments.args.get(1),
                    (Expr::Attribute(method), Some("match" | "fullmatch")) => {
                        call.arguments.args.get(usize::from(is_name(&method.value, "re")))
                    }
                    _ => None,
                };
                value.and_then(key_of).into_iter().collect()
            }
            _ => vec![],
        }
    }

    /// Whether nothing unsafe is in `expr`, which values are compared with.
    fn is_known(&self, expr: &Expr) -> bool {
        struct Unsafe<'p, 'a>(&'p State<'a>, &'p HashSet<String>, bool);
        impl<'e> Visitor<'e> for Unsafe<'_, '_> {
            fn visit_expr(&mut self, expr: &'e Expr) {
                self.2 |= browser_data(expr).is_some()
                    || matches!(expr, Expr::Name(name) if self.1.contains(name.id.as_str()) && !self.0.contains_key(name.id.as_str()))
                    || key_of(expr).is_some_and(|key| self.0.get(&key).is_some_and(|sources| !sources.is_empty()));
                visitor::walk_expr(self, expr);
            }
        }
        // the value of a field is known only as one of a list: `q in self._fields`, not `q == self.name`
        if let Expr::Attribute(attribute) = expr
            && !attribute.attr.starts_with(|letter: char| letter == '_' || letter.is_ascii_uppercase())
        {
            return false;
        }
        let mut finder = Unsafe(&self.state, &self.given, false);
        finder.visit_expr(expr);
        !finder.2
    }

    /// The unsafe parts of a variable, with those of its items.
    fn whole(&self, name: &str) -> Sources<'a> {
        let mut sources = self.state.get(name).cloned().unwrap_or_default();
        for (key, more) in &self.state {
            if !more.is_empty() && key.strip_prefix(name).is_some_and(|rest| rest.starts_with('[')) {
                add(&mut sources, more.clone());
            }
        }
        sources
    }

    /// The value `base` itself, not that of its items.
    fn container(&mut self, base: &'a Expr) -> Sources<'a> {
        match base {
            Expr::Name(name) if self.has_items(name.id.as_str()) => {
                self.state.get(&item_key(name.id.as_str(), ANY_ITEM)).cloned().unwrap_or_default()
            }
            Expr::Name(name) => self.state.get(name.id.as_str()).cloned().unwrap_or_default(),
            _ => self.eval(base),
        }
    }

    fn eval_all(&mut self, exprs: impl IntoIterator<Item = &'a Expr>) -> Sources<'a> {
        let mut sources = vec![];
        for expr in exprs {
            add(&mut sources, self.eval(expr));
        }
        sources
    }

    /// What of the value of `expr` may be unsafe. Reports the queries in it.
    fn eval(&mut self, expr: &'a Expr) -> Sources<'a> {
        if let Some(shown) = browser_data(expr) {
            let known = key_of(expr).and_then(|key| self.state.get(&key).cloned());
            return known.unwrap_or_else(|| vec![Source { origin: Origin::Browser(shown), is_inserted: false }]);
        }
        match expr {
            Expr::Name(name) => self.whole(name.id.as_str()),
            Expr::Attribute(attribute) => {
                let base = self.eval(&attribute.value);
                if let Some(known) = key_of(expr).and_then(|key| self.state.get(&key).cloned()) {
                    return known;
                }
                let name = attribute.attr.as_str();
                if name.starts_with('_') || matches!(name, "id" | "ids" | "env" | "cr") {
                    return vec![];
                }
                let sent: Sources = base.into_iter().filter(|source| matches!(source.origin, Origin::Browser(_))).collect();
                if !sent.is_empty() {
                    return sent;
                }
                vec![Source { origin: Origin::Field(&attribute.value, name.to_string()), is_inserted: false }]
            }
            Expr::Subscript(subscript) => {
                let known = key_of(expr).and_then(|key| self.state.get(&key).cloned());
                let base = self.container(&subscript.value);
                self.eval(&subscript.slice);
                if let Some(known) = known {
                    return known;
                }
                // `record["name"]`
                if base.is_empty()
                    && let Some(name) = subscript.slice.as_string_literal_expr()
                {
                    return vec![Source { origin: Origin::Field(&subscript.value, name.value.to_string()), is_inserted: false }];
                }
                base
            }
            Expr::FString(text) => {
                let mut sources = vec![];
                for element in text.value.elements() {
                    let InterpolatedStringElement::Interpolation(interpolation) = element else { continue };
                    let value = self.eval(&interpolation.expression);
                    let is_number = interpolation.format_spec.as_ref().is_some_and(|spec| {
                        matches!(spec.elements.last(), Some(InterpolatedStringElement::Literal(literal)) if literal.value.ends_with(is_number_letter))
                    });
                    if !is_number {
                        add(&mut sources, inserted(value));
                    }
                }
                sources
            }
            Expr::BinOp(operation) => {
                let mut sources = self.eval(&operation.left);
                if operation.op == Operator::Mod {
                    let given = self.formatted(&operation.left, &operation.right);
                    add(&mut sources, inserted(given));
                    return sources;
                }
                add(&mut sources, self.eval(&operation.right));
                // a text has no such operators: `(page - 1) * 20`
                let is_number = match operation.op {
                    Operator::Sub => operation.left.is_number_literal_expr() || operation.right.is_number_literal_expr(),
                    Operator::Div | Operator::FloorDiv | Operator::Pow | Operator::LShift | Operator::RShift => true,
                    _ => false,
                };
                if is_number {
                    return vec![];
                }
                if operation.op == Operator::Add { inserted(sources) } else { sources }
            }
            Expr::BoolOp(operation) => {
                let around = self.state.clone();
                let mut sources = vec![];
                let mut last = vec![];
                for value in &operation.values {
                    last = self.eval(value);
                    add(&mut sources, last.clone());
                    self.checked(value, operation.op == BoolOp::And);
                }
                self.state = around;
                // what is not the last of an `and` is given only when it is empty
                if operation.op == BoolOp::And { last } else { sources }
            }
            Expr::If(ternary) => {
                self.eval(&ternary.test);
                let around = self.state.clone();
                self.checked(&ternary.test, true);
                let mut sources = self.eval(&ternary.body);
                self.state = around.clone();
                self.checked(&ternary.test, false);
                add(&mut sources, self.eval(&ternary.orelse));
                self.state = around;
                sources
            }
            Expr::Call(call) => self.call(call),
            Expr::Tuple(tuple) => self.eval_all(&tuple.elts),
            Expr::List(list) => self.eval_all(&list.elts),
            Expr::Set(set) => self.eval_all(&set.elts),
            Expr::Dict(dict) => {
                self.eval_all(dict.iter_keys().flatten());
                self.eval_all(dict.iter_values())
            }
            Expr::Starred(starred) => self.eval(&starred.value),
            Expr::Await(await_) => self.eval(&await_.value),
            Expr::Named(named) => {
                let value = self.eval(&named.value);
                self.assign(&named.target, Some(&named.value), value.clone());
                value
            }
            Expr::ListComp(comprehension) => self.comprehension(&comprehension.generators, &[&comprehension.elt]),
            Expr::SetComp(comprehension) => self.comprehension(&comprehension.generators, &[&comprehension.elt]),
            Expr::Generator(comprehension) => self.comprehension(&comprehension.generators, &[&comprehension.elt]),
            Expr::DictComp(comprehension) => {
                let parts: Vec<&'a Expr> = comprehension.key.iter().map(|key| &**key).chain([&*comprehension.value]).collect();
                self.comprehension(&comprehension.generators, &parts)
            }
            Expr::Lambda(lambda) => {
                let around = self.state.clone();
                for parameter in lambda.parameters.iter().flat_map(|parameters| parameters.iter()) {
                    self.state.insert(parameter.name().to_string(), vec![]);
                }
                let value = self.eval(&lambda.body);
                self.state = around;
                value
            }
            Expr::Compare(compare) => {
                self.eval_all(&compare.operands);
                vec![]
            }
            Expr::UnaryOp(operation) => {
                self.eval(&operation.operand);
                vec![]
            }
            Expr::Yield(yield_) => {
                if let Some(value) = &yield_.value {
                    self.eval(value);
                }
                vec![]
            }
            Expr::YieldFrom(yield_) => {
                self.eval(&yield_.value);
                vec![]
            }
            _ => vec![],
        }
    }

    fn comprehension(&mut self, generators: &'a [Comprehension], parts: &[&'a Expr]) -> Sources<'a> {
        let around = self.state.clone();
        for generator in generators {
            self.assign_items(&generator.target, &generator.iter);
            for test in &generator.ifs {
                self.eval(test);
                self.checked(test, true);
            }
        }
        let sources = self.eval_all(parts.iter().copied());
        self.state = around;
        sources
    }

    /// The values that `text % values` puts into the text as they are, not as a number.
    fn formatted(&mut self, text: &Expr, values: &'a Expr) -> Sources<'a> {
        let letters = text.as_string_literal_expr().map(|text| conversions(text.value.to_str()));
        let Some(letters) = letters else { return self.eval(values) };
        let is_number = |found: Option<&(Option<&str>, char)>| found.is_some_and(|&(_, letter)| is_number_letter(letter));
        let mut sources = vec![];
        match values {
            Expr::Tuple(tuple) if !tuple.elts.iter().any(Expr::is_starred_expr) => {
                for (index, value) in tuple.elts.iter().enumerate() {
                    let value = self.eval(value);
                    if !is_number(letters.get(index)) {
                        add(&mut sources, value);
                    }
                }
            }
            Expr::Dict(dict) => {
                for item in &dict.items {
                    let value = self.eval(&item.value);
                    let name = item.key.as_ref().and_then(Expr::as_string_literal_expr).map(|name| name.value.to_str());
                    let mut uses = letters.iter().filter(|(key, _)| key.is_some() && *key == name).peekable();
                    if name.is_none() || (uses.peek().is_some() && !uses.all(|found| is_number(Some(found)))) {
                        add(&mut sources, value);
                    }
                }
            }
            Expr::Name(name) if letters.iter().any(|(key, _)| key.is_some()) => {
                for (key, letter) in &letters {
                    let item = key.and_then(|key| self.state.get(&item_key(name.id.as_str(), key)).cloned());
                    if !is_number_letter(*letter) {
                        let value = item.unwrap_or_else(|| self.container(values));
                        add(&mut sources, value);
                    }
                }
            }
            _ => {
                let value = self.eval(values);
                if !(letters.len() == 1 && is_number(letters.first())) {
                    sources = value;
                }
            }
        }
        sources
    }

    fn call(&mut self, call: &'a ExprCall) -> Sources<'a> {
        let name = called_name(call).unwrap_or_default();
        let arguments = &call.arguments;
        let receiver = match &*call.func {
            Expr::Attribute(method) => Some(&*method.value),
            Expr::Name(_) => None,
            func => {
                self.eval(func);
                None
            }
        };
        // `kw.get("q")` reads one item
        if let (Some(receiver), "get") = (receiver, name) {
            let known = key_of(&call.func).and_then(|_| {
                let item = arguments.args.first()?.as_string_literal_expr()?;
                self.state.get(&item_key(&key_of(receiver)?, item.value.to_str())).cloned()
            });
            let mut sources = self.container(receiver);
            self.eval_all(arguments.args.first());
            let default = self.eval_all(arguments.args.iter().skip(1).chain(arguments.keywords.iter().map(|keyword| &keyword.value)));
            if let Some(known) = known {
                sources = known;
            }
            add(&mut sources, default);
            return sources;
        }
        let of_receiver = receiver.map(|receiver| self.eval(receiver)).unwrap_or_default();
        let takes_items = name == "join" || (receiver.is_none() && is_copy_of_items(name));
        let given: Vec<Sources> = arguments.args.iter().map(|argument| if takes_items { self.iterated(argument) } else { self.eval(argument) }).collect();
        let named: Vec<Sources> = arguments.keywords.iter().map(|keyword| self.eval(&keyword.value)).collect();
        if is_query_name(name) {
            self.check_query(call, &given, &named);
            return vec![];
        }
        let all = |mut sources: Sources<'a>| {
            given.iter().chain(&named).for_each(|value| add(&mut sources, value.clone()));
            sources
        };
        let Some(receiver) = receiver else {
            return match name {
                "str" | "repr" | "list" | "tuple" | "set" | "frozenset" | "sorted" | "reversed" | "dict" | "next" | "iter" | "min" | "max"
                | "zip" | "enumerate" | "ustr" | "loads" | "dumps" | "unquote" | "unquote_plus" | "format" => all(vec![]),
                "filter" => given.get(1).cloned().unwrap_or_default(),
                // `map(int, ids)` gives numbers, and of another function nothing is known
                "map" if arguments.args.first().is_some_and(|function| is_name(function, "str") || is_name(function, "repr")) => {
                    given.get(1).cloned().unwrap_or_default()
                }
                _ => vec![],
            };
        };
        match name {
            "format" | "join" => inserted(all(of_receiver)),
            "mapped" => match arguments.args.first() {
                Some(Expr::StringLiteral(path)) => {
                    vec![Source { origin: Origin::Field(receiver, path.value.to_string()), is_inserted: false }]
                }
                Some(Expr::Lambda(_)) => given.into_iter().next().unwrap_or_default(),
                _ => vec![],
            },
            "strip" | "lstrip" | "rstrip" | "lower" | "upper" | "title" | "capitalize" | "casefold" | "swapcase" | "split" | "rsplit"
            | "splitlines" | "partition" | "rpartition" | "encode" | "decode" | "removeprefix" | "removesuffix" | "ljust" | "rjust" | "center"
            | "zfill" | "copy" | "pop" | "popitem" | "values" | "items" | "read" | "getlist" | "to_dict" => of_receiver,
            "keys" => self.iterated(receiver),
            "replace" | "setdefault" => all(of_receiver),
            "loads" | "dumps" | "unquote" | "unquote_plus" | "ustr" => all(vec![]),
            "append" | "appendleft" | "add" | "insert" | "extend" | "update" => {
                if let Some(key) = key_of(receiver) {
                    let more = all(vec![]);
                    // `vals.update(name=name)`, `vals.update({"name": name})`
                    if name == "update" && self.has_items(&key) {
                        for argument in &arguments.args {
                            let keys = self.iterated(argument);
                            add(self.state.entry(key.clone()).or_default(), keys);
                        }
                        add(self.state.entry(item_key(&key, ANY_ITEM)).or_default(), more);
                        return vec![];
                    }
                    add(self.state.entry(key).or_default(), more);
                }
                vec![]
            }
            _ => vec![],
        }
    }

    fn check_query(&mut self, call: &'a ExprCall, given: &[Sources<'a>], named: &[Sources<'a>]) {
        if given.iter().chain(named).all(Vec::is_empty) || self.reported.contains(&call.start()) {
            return;
        }
        let scope = self.scope_at(call.start());
        let Some((kind, index)) = query_call(self.session, call, scope) else { return };
        let by_name = || {
            let at = call.arguments.keywords.iter().position(|keyword| {
                keyword.arg.as_ref().is_some_and(|name| matches!(name.as_str(), "query" | "code" | "sql"))
            })?;
            named.get(at)
        };
        let Some(text) = given.get(index).or_else(by_name).cloned() else { return };
        // a part of a query made of a field: `SQL(self.name)`
        let is_part = matches!(kind, QueryCall::Sql | QueryCall::PsycopgSql);
        let mut found = text.iter().find_map(|source| match &source.origin {
            Origin::Browser(shown) => Some((DiagnosticCode::OLS03049, shown.clone())),
            Origin::Field(..) => None,
        });
        if found.is_none() {
            found = text.iter().filter(|source| source.is_inserted || is_part).find_map(|source| match &source.origin {
                Origin::Field(base, path) => self.is_text_field(base, path).then(|| (DiagnosticCode::OLS03048, path.clone())),
                Origin::Browser(_) => None,
            });
        }
        let Some((code, shown)) = found else { return };
        self.reported.insert(call.start());
        if !is_silenced(self.session, self.file, self.ast, call.range()) {
            self.diagnostics.extend(create_diag(self.session, code, &[&shown], call.func.range()));
        }
    }

    /// The scope of the code at `at`, which may be that of a lambda or a comprehension.
    fn scope_at(&self, at: TextSize) -> SymbolKey {
        self.session.st().get_scope_symbol(self.file, at.to_u32(), false)
    }

    /// Whether `path` on the records `base` is surely a text that Odoo does not check.
    fn is_text_field(&mut self, base: &'a Expr, path: &str) -> bool {
        let of_route = base.as_name_expr().and_then(|name| self.route_models.get(name.id.as_str())).cloned();
        let scope = self.scope_at(base.start());
        let classes: Vec<ClassKey> = match of_route {
            Some(model) => {
                let module = self.session.st().find_module(scope);
                let Some(model) = self.session.model_mgr().get_model(&model) else { return false };
                model.get_main_symbols(self.session, module).filter_map(class_of).take(1).collect()
            }
            None => {
                let Some(models) = record_models(self.session, base, scope, base.start()) else { return false };
                let count = models.len();
                let classes: Vec<ClassKey> = models.into_iter().filter_map(class_of).collect();
                if classes.len() != count {
                    return false;
                }
                classes
            }
        };
        !classes.is_empty() && classes.into_iter().all(|class| is_unchecked_text(self.session, class, path, scope, MAX_RELATED))
    }
}

fn class_of(model: ModelSymbolKey) -> Option<ClassKey> {
    match model {
        ModelSymbolKey::Class(class) => Some(class),
        _ => None,
    }
}

/// The functions that give the items of what they are given.
fn is_copy_of_items(function: &str) -> bool {
    matches!(function, "list" | "tuple" | "set" | "frozenset" | "sorted" | "reversed" | "iter")
}

fn items(expr: &Expr) -> Option<&[Expr]> {
    match expr {
        Expr::Tuple(tuple) => Some(&tuple.elts),
        Expr::List(list) => Some(&list.elts),
        _ => None,
    }
}

/// `case "asc":`, `case "asc" | "desc":`
fn is_literal_pattern(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::MatchValue(_) | Pattern::MatchSingleton(_) => true,
        Pattern::MatchOr(or) => or.patterns.iter().all(is_literal_pattern),
        Pattern::MatchAs(as_) => as_.pattern.as_deref().is_some_and(is_literal_pattern),
        _ => false,
    }
}

/// Whether the field `path` of `class` is a text field, or a `related` of one, that Odoo does not check.
fn is_unchecked_text(session: &mut SessionInfo, class: ClassKey, path: &str, scope: SymbolKey, depth: usize) -> bool {
    let Some(depth) = depth.checked_sub(1) else { return false };
    let module = session.st().find_module(scope);
    let fields = PythonArchEval::get_nested_sub_field(session, path, class, module);
    if fields.is_empty() {
        return false;
    }
    let name = path.rsplit('.').next().unwrap_or(path);
    fields.into_iter().all(|field| {
        if !SymbolTable::is_specific_field(session, field, TEXT_FIELDS) {
            return false;
        }
        let Some(SymbolKey::Class(owner)) = owner_class(session, field) else { return false };
        let model = session.st()[owner]._model.as_ref().map(|model| model.name.to_string()).unwrap_or_default();
        if CHECKED_FIELDS.iter().any(|(checked, names)| *checked == model && names.contains(&name)) {
            return false;
        }
        match related_path(session, field) {
            Some(related) => is_unchecked_text(session, owner, &related, scope, depth),
            None => true,
        }
    })
}

/// The `related=` of a field.
fn related_path(session: &mut SessionInfo, field: SymbolKey) -> Option<String> {
    let SymbolKey::Variable(variable) = field else { return None };
    let evaluations = session.st()[variable].evaluations.clone();
    evaluations.iter().find_map(|evaluation| {
        let value = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
        SymbolTable::follow_ref(&value, session, None, true, false, None, None).iter().find_map(|target| {
            if !target.has_weak() {
                return None;
            }
            match target.get_weak().context.get(ContextKey::Related) {
                Some(related @ ContextValue::STRING(_)) => Some(related.as_str().to_string()),
                _ => None,
            }
        })
    })
}

/// Whether a comment is about the SQL checks of other linters: `# pylint: disable=sql-injection`, `# noqa: S608`.
fn silences_sql(comment: &str) -> bool {
    comment.split('#').any(|part| {
        let part = part.trim().to_ascii_lowercase();
        let words = |text: &str, names: &[&str]| text.split(|letter: char| !letter.is_alphanumeric() && letter != '-').any(|word| names.contains(&word));
        if let Some(rest) = part.strip_prefix("pylint:") {
            return rest.trim_start().strip_prefix("disable").is_some_and(|rest| words(rest, &["sql-injection", "e8501", "e8103"]));
        }
        let part = part.strip_prefix("ruff:").map_or(part.as_str(), str::trim_start);
        part.strip_prefix("noqa").is_some_and(|rest| words(rest, &["s608"]))
    })
}

/// Whether a comment turns the checks of SQL off for the call at `call`: one at the end of its lines, or one on a line of its
/// own before it, which is for the rest of its block.
fn is_silenced(session: &SessionInfo, file: SourceFileKey, ast: &IndexedModule, call: TextRange) -> bool {
    super::python_types::text_of(session, file, |text| {
        let line_start = |at: TextSize| text[..at.to_usize()].rfind('\n').map_or(0, |end| end + 1);
        let line_end = |at: TextSize| text[at.to_usize()..].find('\n').map_or(text.len(), |end| at.to_usize() + end);
        let tokens = ast.parsed.tokens();
        tokens.iter().enumerate().any(|(index, token)| {
            if token.kind() != TokenKind::Comment || !silences_sql(&text[token.range()]) {
                return false;
            }
            let at = token.start().to_usize();
            let start = line_start(token.start());
            if !text[start..at].trim().is_empty() {
                return at >= line_start(call.start()) && at <= line_end(call.end());
            }
            // the block ends at the first statement that is less indented
            let indent = at - start;
            let mut starts_line = true;
            let next = tokens[index + 1..].iter().find(|token| match token.kind() {
                TokenKind::Newline => {
                    starts_line = true;
                    false
                }
                TokenKind::Comment | TokenKind::NonLogicalNewline | TokenKind::Indent | TokenKind::Dedent => false,
                _ => std::mem::replace(&mut starts_line, false) && token.start().to_usize() - line_start(token.start()) < indent,
            });
            token.end() <= call.start() && next.is_none_or(|end| call.start() < end.start())
        })
    })
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_of_a_format() {
        assert_eq!(conversions("a = %s AND 100%% AND %(b)05.2f"), vec![(None, 's'), (Some("b"), 'f')]);
        assert_eq!(conversions("%"), vec![]);
        assert_eq!(conversions("%(open"), vec![(None, '(')]);
    }

    #[test]
    fn comments_about_sql() {
        for comment in ["# pylint: disable=sql-injection", "#pylint: disable=E8501,x", "# noqa: E501, S608", "# why # noqa: S608", "# ruff: noqa: S608"] {
            assert!(silences_sql(comment), "{comment}");
        }
        for comment in ["# pylint: disable=no-member", "# noqa: E501", "# sql-injection", "# pylint: enable=sql-injection"] {
            assert!(!silences_sql(comment), "{comment}");
        }
    }
}
