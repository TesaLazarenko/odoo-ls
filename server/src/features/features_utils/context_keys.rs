//! The keys `default_<field>` of the contexts in Python: a field of the model that receives the context, the records
//! `with_context` is called on, the `res_model` of an action or the comodel of a field.
//!
//! Only the forms known to make a record of that model are read, any other gives no answer: a method called with the
//! context may create records of any model, a variable may be given to anything.

use itertools::Itertools;
use ruff_python_ast::helpers::any_over_expr;
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{
    Alias, Arguments, CmpOp, Comprehension, ExceptHandler, Expr, ExprContext, Operator, Parameters, Pattern, Stmt, StmtGlobal,
    StmtNonlocal, TypeParam, UnaryOp,
};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::constants::OYarn;
use crate::core::file_mgr::FileInfoKey;
use crate::core::model_names::keeps_model;
use crate::core::symbols::symbol_keys::{ModelSymbolKey, SourceFileKey, SymbolKey};
use crate::features::ast_utils::AstUtils;
use crate::features::xml_ast_utils::XmlAstUtils;
use crate::oyarn;
use crate::threads::SessionInfo;
use crate::utils::{HashMap, HashSet, is_name_char, word_around};

use super::model_members;

/// What the key of a context that gives a field its default starts with.
pub const DEFAULT_PREFIX: &str = "default_";

/// The methods that make a record of the model they are called on, with the defaults of the context. Any other method
/// may create records of another model.
const MAKES_RECORD: &[&str] =
    &["create", "new", "default_get", "name_create", "copy", "load", "onchange", "web_save"];

/// How many variables are followed to what gives the records: a chain of them, each given in several places, is of any
/// size.
const FOLLOWED: usize = 50;

/// The field that the key `key` of a context gives a default to: `props` of `default_props.color`, a property.
pub fn default_field(key: &str) -> Option<&str> {
    key.strip_prefix(DEFAULT_PREFIX)?.split('.').next().filter(|field| !field.is_empty())
}

/// What receives a context.
#[derive(Clone, Copy)]
enum Receiver<'a> {
    /// The records `with_context` is called on, in this scope
    Records(&'a Expr, usize),
    /// The `res_model` of an action, the comodel of a field
    Model(&'a str),
}

/// The records that an expression gives: those that the path `fields` leads to, from `root`.
struct Source<'a> {
    root: Root<'a>,
    fields: Vec<&'a str>,
}

enum Root<'a> {
    Model(&'a str),
    /// The model of the class around this place
    Own(TextSize),
}

/// The names of a function or a class, with what each place gives them: `None` when it is not read.
#[derive(Default)]
struct Scope<'a> {
    outer: Option<usize>,
    names: Vec<(&'a str, Option<&'a Expr>)>,
}

/// A key `default_<field>` of a context.
pub struct ContextKey<'a> {
    pub field: &'a str,
    /// The range of the field, without `default_`
    pub range: TextRange,
    /// What each receiver of the context may be: all of one model
    sources: Vec<Source<'a>>,
}

/// The variable that the records with the context, or the action, are assigned to.
#[derive(Clone, Copy)]
enum Holder<'a> {
    None,
    Records(&'a str),
    Action(&'a str),
}

/// Where the context that an expression gives goes.
#[derive(Clone, Copy)]
enum Goes<'a> {
    /// To what is known: the place in the contexts of the function
    To(usize),
    /// In a variable of the function
    In(&'a str),
}

/// A place that names a variable.
enum Use<'a> {
    Parameter,
    Assigned,
    /// `records.create(...)`
    MakesRecord,
    /// `ctx['lang']`, `ctx.get('lang')`, `'lang' in ctx`
    Item(&'a str),
    /// `ctx.update(...)`, `ctx |= ...`
    Updated,
    /// Given, or updated with, what may have any key: `ctx = dict(self.env.context)`
    Open,
    Returned,
    /// In a context given to what is known: its place in the contexts of the function
    Context(usize),
    Other,
}

/// A key as it is written.
#[derive(Clone, Copy)]
struct Written<'a> {
    field: &'a str,
    range: TextRange,
    /// Whether the key is set there, not only read
    set: bool,
}

/// A context given to what is known.
struct Context<'a> {
    receiver: Receiver<'a>,
    holder: Holder<'a>,
    keys: Vec<Written<'a>>,
    /// The variables that it is made of
    variables: Vec<&'a str>,
    /// Whether it has a key that is written in another way
    doubted: bool,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Kind {
    #[default]
    File,
    Class,
    /// A `def` or a lambda
    Function,
}

/// What a function does with its variables.
#[derive(Default)]
struct Function<'a> {
    kind: Kind,
    scope: usize,
    uses: Vec<(&'a str, Use<'a>)>,
    /// The keys of contexts that are in a variable
    keys: Vec<(&'a str, Written<'a>)>,
    contexts: Vec<Context<'a>>,
}

impl<'a> Function<'a> {
    fn uses_of(&self, variable: &str) -> impl Iterator<Item = &Use<'a>> {
        self.uses.iter().filter(move |(name, _)| *name == variable).map(|(_, used)| used)
    }

    /// Whether what `holder` holds is only used as what it was assigned.
    fn is_known(&self, holder: Holder) -> bool {
        let (Holder::Records(variable) | Holder::Action(variable)) = holder else { return true };
        self.kind == Kind::Function
            && self.uses_of(variable).filter(|used| matches!(used, Use::Assigned)).count() == 1
            && self.uses_of(variable).any(|used| !matches!(used, Use::Assigned | Use::Open))
            && self.uses_of(variable).all(|used| match (used, holder) {
                (Use::Assigned | Use::Open, _) | (Use::MakesRecord, Holder::Records(_)) | (Use::Returned, Holder::Action(_)) => true,
                (Use::Item(key), Holder::Action(_)) => !matches!(*key, "res_model" | "context"),
                _ => false,
            })
    }

    /// Whether `variable` is what the function was called with: no key of it is written here.
    fn is_as_given(&self, variable: &str) -> bool {
        self.uses_of(variable).any(|used| matches!(used, Use::Parameter))
            && self.uses_of(variable).all(|used| match used {
                Use::Parameter | Use::Context(_) => true,
                Use::Item(key) => default_field(key).is_none(),
                _ => false,
            })
    }

    /// Whether all the keys of `context` that are written here are read together: they are its own, or those of one
    /// variable.
    fn is_read(&self, context: &Context) -> bool {
        let variables = context.variables.iter().filter(|variable| !self.is_as_given(variable)).count();
        !context.doubted && self.is_known(context.holder) && variables + usize::from(!context.keys.is_empty()) <= 1
    }

    /// Each receiver of the context in `variable`, `None` when it may have another.
    fn receivers(&self, variable: &str) -> Option<Vec<Receiver<'a>>> {
        let mut receivers = vec![];
        let mut assigned = false;
        for used in self.uses_of(variable) {
            match used {
                Use::Assigned => assigned = true,
                Use::Item(_) | Use::Updated | Use::Open => {}
                Use::Context(context) if self.is_read(&self.contexts[*context]) => receivers.push(self.contexts[*context].receiver),
                _ => return None,
            }
        }
        (assigned && !receivers.is_empty()).then_some(receivers)
    }

    /// Whether the keys of `variable` for `field` are those set here. One that is only read may come from what is not
    /// read, for another model.
    fn is_set(&self, variable: &str, field: &str) -> bool {
        let mut keys = self.keys.iter().filter(|(of, key)| *of == variable && key.field == field).map(|(_, key)| key);
        match self.uses_of(variable).any(|used| matches!(used, Use::Open)) {
            true => keys.all(|key| key.set),
            false => keys.any(|key| key.set),
        }
    }
}

#[derive(Default)]
struct ContextKeys<'a> {
    found: Vec<(Written<'a>, Vec<Receiver<'a>>)>,
    scopes: Vec<Scope<'a>>,
    /// The functions around, from the file
    functions: Vec<Function<'a>>,
    /// The names whose use is known
    read: HashSet<TextRange>,
    /// The calls of `with_context` and the actions whose use is known
    known: HashMap<TextRange, Option<&'a str>>,
}

impl<'a> ContextKeys<'a> {
    fn function(&mut self) -> &mut Function<'a> {
        self.functions.last_mut().expect("the scope of the file is entered first")
    }

    /// The key `name`, written at `range`, of a context.
    fn key(&mut self, name: &'a str, range: Option<TextRange>, goes: Goes<'a>, set: bool) {
        let Some(field) = default_field(name) else { return };
        let Some(range) = range.filter(|range| range.len().to_usize() == name.len()) else {
            // not written as one word: the other places of the key are not to be renamed without it
            return self.doubt(goes);
        };
        let range = TextRange::at(range.start() + TextSize::of(DEFAULT_PREFIX), TextSize::of(field));
        let key = Written { field, range, set };
        match goes {
            Goes::To(context) => self.function().contexts[context].keys.push(key),
            Goes::In(variable) => self.function().keys.push((variable, key)),
        }
    }

    /// The context may have keys that are not read.
    fn doubt(&mut self, goes: Goes<'a>) {
        match goes {
            Goes::To(context) => self.function().contexts[context].doubted = true,
            Goes::In(variable) => self.used(variable, Use::Other),
        }
    }

    /// `receiver` is given a context.
    fn receives(&mut self, receiver: Receiver<'a>, holder: Holder<'a>) -> Goes<'a> {
        let contexts = &mut self.function().contexts;
        contexts.push(Context { receiver, holder, keys: vec![], variables: vec![], doubted: false });
        Goes::To(contexts.len() - 1)
    }

    /// The keys of the context `value`, not those of a context nested in it.
    fn context(&mut self, value: &'a Expr, goes: Goes<'a>) {
        match value {
            Expr::Dict(dict) => {
                for item in dict.items.iter() {
                    match item.key.as_ref() {
                        Some(Expr::StringLiteral(key)) => {
                            let name = key.value.to_str();
                            self.key(name, AstUtils::range_in_file(key, 0, name.len()), goes, true);
                        }
                        Some(_) => self.doubt(goes),
                        None => self.context(&item.value, goes),
                    }
                }
            }
            Expr::Call(call) if matches!(call.func.as_ref(), Expr::Name(name) if name.id == "dict") => {
                self.arguments(&call.arguments, goes)
            }
            Expr::If(ternary) => {
                self.context(&ternary.body, goes);
                self.context(&ternary.orelse, goes);
            }
            Expr::BoolOp(operation) => operation.values.iter().for_each(|value| self.context(value, goes)),
            Expr::BinOp(operation) if operation.op == Operator::BitOr => {
                self.context(&operation.left, goes);
                self.context(&operation.right, goes);
            }
            Expr::Name(name) => match goes {
                Goes::To(context) => {
                    self.function().contexts[context].variables.push(name.id.as_str());
                    self.name(value, Use::Context(context));
                }
                // `ctx = dict(ctx, default_x=1)`
                Goes::In(variable) if variable == name.id.as_str() => {
                    self.name(value, Use::Updated);
                }
                Goes::In(_) => self.doubt(goes),
            },
            Expr::DictComp(_) | Expr::ListComp(_) | Expr::Generator(_) => self.doubt(goes),
            _ if names_default(value) && !self.known.contains_key(&value.range()) => self.doubt(goes),
            _ => {
                if let Goes::In(variable) = goes {
                    self.used(variable, Use::Open);
                }
            }
        }
    }

    /// The arguments of `with_context`, `dict` or `update`: a context, its keys, or both.
    fn arguments(&mut self, arguments: &'a Arguments, goes: Goes<'a>) {
        arguments.args.iter().for_each(|context| self.context(context, goes));
        for keyword in arguments.keywords.iter() {
            match keyword.arg.as_ref() {
                Some(name) => self.key(name.id.as_str(), Some(name.range()), goes, true),
                None => self.context(&keyword.value, goes),
            }
        }
    }

    /// `value` is used as records or as an action, `variable` holds it if it is assigned: the calls of `with_context`
    /// that give the records.
    fn known(&mut self, value: &'a Expr, variable: Option<&'a str>) {
        match value {
            Expr::Dict(_) => {
                self.known.insert(value.range(), variable);
            }
            Expr::Call(call) => match call.func.as_ref() {
                Expr::Attribute(method) if keeps_model(&method.attr) => {
                    self.known.insert(value.range(), variable);
                    self.known(&method.value, variable);
                }
                // `super(Order, records)`
                Expr::Name(name) if name.id == "super" => {
                    if let Some(records) = call.arguments.args.get(1) {
                        self.known(records, variable);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// `records` make a record: `records.sudo().create(...)`, `super(Order, records).create(...)`.
    fn makes_record(&mut self, records: &'a Expr) {
        self.known(records, None);
        self.name(same_model(records), Use::MakesRecord);
    }

    /// The use of a variable, when `expr` is one that was not met yet.
    fn name(&mut self, expr: &'a Expr, used: Use<'a>) -> bool {
        match expr {
            Expr::Name(name) if self.read.insert(name.range()) => {
                self.used(name.id.as_str(), used);
                true
            }
            _ => false,
        }
    }

    fn used(&mut self, variable: &'a str, used: Use<'a>) {
        self.function().uses.push((variable, used));
    }

    /// `name` is given `value`, `None` when it is not read.
    fn give(&mut self, name: &'a str, value: Option<&'a Expr>) {
        let scope = self.function().scope;
        self.scopes[scope].names.push((name, value));
    }

    /// `name` is bound to what is not read.
    fn bind(&mut self, name: &'a str) {
        self.give(name, None);
        self.used(name, Use::Other);
    }

    /// `for target in records`
    fn iterate(&mut self, target: &'a Expr, records: &'a Expr) {
        if let Expr::Name(name) = target {
            self.give(name.id.as_str(), Some(records));
            self.name(target, Use::Other);
        }
    }

    /// The start of a function, or of a class. `is_method`: its parameter `self` is that of the class around.
    fn enter(&mut self, kind: Kind, parameters: Option<&'a Parameters>, is_method: bool) {
        let outer = self.functions.last().map(|function| function.scope);
        self.functions.push(Function { kind, scope: self.scopes.len(), ..Function::default() });
        self.scopes.push(Scope { outer, names: vec![] });
        for parameter in parameters.into_iter().flat_map(|parameters| parameters.iter()) {
            let name = parameter.name().as_str();
            // the keys of `ctx={'default_x': 1}` are not read
            self.used(name, if parameter.default().is_some_and(names_default) { Use::Other } else { Use::Parameter });
            let is_known = name == "env" || is_method && matches!(name, "self" | "cls");
            if !is_known || self.names_of(name, outer).is_some() {
                self.give(name, None);
            }
        }
    }

    /// The scope, from `scope` outwards, that gives `name`.
    fn names_of(&self, name: &str, mut scope: Option<usize>) -> Option<usize> {
        while let Some(index) = scope {
            if self.scopes[index].names.iter().any(|(given, _)| *given == name) {
                return scope;
            }
            scope = self.scopes[index].outer;
        }
        None
    }

    /// What each place that gives `name` in `scope` gives it.
    fn given(&self, name: &str, scope: usize) -> impl Iterator<Item = Option<&'a Expr>> {
        self.scopes[scope].names.iter().filter(move |(given, _)| *given == name).map(|(_, value)| *value)
    }

    /// What `records` may be, `None` when it is not only what is read here: `self`, `env['x']`, their fields, the
    /// methods that give records of the same model, and the variables that are given nothing else. `left` is how many
    /// more variables are followed.
    fn sources(&self, records: &'a Expr, scope: usize, left: &mut usize) -> Option<Vec<Source<'a>>> {
        match records {
            Expr::Name(name) => self.sources_of(name.id.as_str(), records.start(), scope, left),
            Expr::Attribute(field) => {
                let mut sources = self.sources(&field.value, scope, left)?;
                sources.iter_mut().for_each(|source| source.fields.push(field.attr.as_str()));
                Some(sources)
            }
            Expr::Subscript(item) if is_env(&item.value) => {
                let Expr::StringLiteral(name) = item.slice.as_ref() else { return None };
                let env = self.names_of("env", Some(scope));
                // `env = {'x': records}`
                env.is_none_or(|scope| self.given("env", scope).all(|value| value.is_some_and(is_env)))
                    .then(|| vec![Source { root: Root::Model(name.value.to_str()), fields: vec![] }])
            }
            Expr::Call(call) if matches!(call.func.as_ref(), Expr::Name(name) if name.id == "super") => {
                match call.arguments.args.get(1) {
                    Some(records) => self.sources(records, scope, left),
                    None => self.sources_of("self", records.start(), scope, left),
                }
            }
            _ => match same_model(records) {
                same if std::ptr::eq(same, records) => None,
                same => self.sources(same, scope, left),
            },
        }
    }

    /// What the variable `name`, written at `place`, may be.
    fn sources_of(&self, name: &str, place: TextSize, scope: usize, left: &mut usize) -> Option<Vec<Source<'a>>> {
        let mut sources = vec![];
        if matches!(name, "self" | "cls") {
            sources.push(Source { root: Root::Own(place), fields: vec![] });
        }
        if let Some(scope) = self.names_of(name, Some(scope)) {
            *left = left.checked_sub(1)?;
            for value in self.given(name, scope) {
                // `records = records.sudo()`
                match same_model(value?) {
                    Expr::Name(same) if same.id == name => {}
                    value => sources.extend(self.sources(value, scope, left)?),
                }
            }
        }
        (!sources.is_empty()).then_some(sources)
    }

    /// `ctx['x']`, `ctx.get('x')`, `'x' in ctx`: the item `key` of `variable`.
    fn item(&mut self, variable: &'a Expr, key: &'a Expr, set: bool) {
        if let (Expr::Name(name), Expr::StringLiteral(key)) = (variable, key)
            && self.name(variable, Use::Item(key.value.to_str()))
        {
            let item = key.value.to_str();
            self.key(item, AstUtils::range_in_file(key, 0, item.len()), Goes::In(name.id.as_str()), set);
        }
    }

    /// The end of a function, or of a class: the keys of the contexts and of the variables of a function, if each use of
    /// them is known. To the function around it, a variable named inside is used in an unknown way.
    fn leave(&mut self) {
        let Some(function) = self.functions.pop() else { return };
        for context in function.contexts.iter().filter(|context| function.is_read(context)) {
            self.found.extend(context.keys.iter().map(|key| (*key, vec![context.receiver])));
        }
        match function.kind {
            // the functions in a class do not see its names
            Kind::Class => self.scopes[function.scope].names.iter_mut().for_each(|(_, value)| *value = None),
            Kind::Function => {
                for (variable, key) in function.keys.iter().filter(|(variable, key)| function.is_set(variable, key.field)) {
                    self.found.extend(function.receivers(variable).map(|receivers| (*key, receivers)));
                }
            }
            Kind::File => return,
        }
        for variable in function.uses.iter().map(|(variable, _)| *variable).unique() {
            self.used(variable, Use::Other);
        }
    }
}

/// `self.env`, `self.env(user=1)`
fn is_env(expr: &Expr) -> bool {
    match expr {
        Expr::Name(name) => name.id == "env",
        Expr::Attribute(attribute) => attribute.attr.as_str() == "env",
        Expr::Call(call) => is_env(&call.func),
        _ => false,
    }
}

/// What gives `records` by the methods and the positions that keep the model: `x` of `x.sudo().search([])[0]`.
fn same_model(mut records: &Expr) -> &Expr {
    loop {
        records = match records {
            Expr::Call(call) => match call.func.as_ref() {
                Expr::Attribute(method) if keeps_model(&method.attr) => &method.value,
                _ => return records,
            },
            Expr::Subscript(item) if is_position(&item.slice) => &item.value,
            _ => return records,
        }
    }
}

/// `0`, `-1`, `:5`: any other item of records may be the value of a field.
fn is_position(item: &Expr) -> bool {
    match item {
        Expr::Slice(_) | Expr::NumberLiteral(_) => true,
        Expr::UnaryOp(operation) => operation.op == UnaryOp::USub && operation.operand.is_number_literal_expr(),
        _ => false,
    }
}

/// Whether a string or a keyword of `expr` is a key `default_<field>`.
fn names_default(expr: &Expr) -> bool {
    let is_key = |name: &str| name.starts_with(DEFAULT_PREFIX);
    any_over_expr(expr, |expr| match expr {
        Expr::StringLiteral(string) => is_key(string.value.to_str()),
        Expr::Call(call) => call.arguments.keywords.iter().any(|keyword| keyword.arg.as_ref().is_some_and(|name| is_key(name))),
        _ => false,
    })
}

impl<'a> Visitor<'a> for ContextKeys<'a> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(function) => {
                // evaluated in the scope around the function
                function.decorator_list.iter().for_each(|decorator| self.visit_decorator(decorator));
                self.visit_parameters(&function.parameters);
                self.bind(function.name.as_str());
                let is_static = function.decorator_list.iter()
                    .any(|decorator| matches!(&decorator.expression, Expr::Name(name) if name.id == "staticmethod"));
                let is_method = self.function().kind == Kind::Class && !is_static;
                self.enter(Kind::Function, Some(&function.parameters), is_method);
                function.type_params.iter().for_each(|parameters| self.visit_type_params(parameters));
                self.visit_body(&function.body);
                self.leave();
                return;
            }
            Stmt::ClassDef(class) => {
                class.decorator_list.iter().for_each(|decorator| self.visit_decorator(decorator));
                class.arguments.iter().for_each(|arguments| self.visit_arguments(arguments));
                self.bind(class.name.as_str());
                self.enter(Kind::Class, None, false);
                class.type_params.iter().for_each(|parameters| self.visit_type_params(parameters));
                self.visit_body(&class.body);
                self.leave();
                return;
            }
            Stmt::Return(returned) => {
                if let Some(value) = returned.value.as_deref() {
                    self.known(value, None);
                    self.name(value, Use::Returned);
                }
            }
            Stmt::Assign(assign) => {
                if let [target @ Expr::Name(variable)] = assign.targets.as_slice() {
                    self.give(variable.id.as_str(), Some(&assign.value));
                    self.name(target, Use::Assigned);
                    self.known(&assign.value, Some(variable.id.as_str()));
                    self.context(&assign.value, Goes::In(variable.id.as_str()));
                }
            }
            Stmt::AugAssign(assign) => match assign.target.as_ref() {
                // `ctx |= {'default_x': 1}`
                Expr::Name(variable) if assign.op == Operator::BitOr => {
                    self.give(variable.id.as_str(), None);
                    self.name(&assign.target, Use::Updated);
                    self.context(&assign.value, Goes::In(variable.id.as_str()));
                }
                // `ctx['default_x'] += 1`
                Expr::Subscript(item) => self.item(&item.value, &item.slice, false),
                _ => {}
            },
            Stmt::For(each) => self.iterate(&each.target, &each.iter),
            // given by the function to those around it, or to the file
            Stmt::Global(StmtGlobal { names, .. }) | Stmt::Nonlocal(StmtNonlocal { names, .. }) => {
                for name in names.iter() {
                    self.used(name.as_str(), Use::Other);
                    self.scopes.iter_mut().for_each(|scope| scope.names.push((name.as_str(), None)));
                }
            }
            _ => {}
        }
        visitor::walk_stmt(self, stmt);
    }

    fn visit_comprehension(&mut self, comprehension: &'a Comprehension) {
        self.iterate(&comprehension.target, &comprehension.iter);
        visitor::walk_comprehension(self, comprehension);
    }

    fn visit_except_handler(&mut self, handler: &'a ExceptHandler) {
        let ExceptHandler::ExceptHandler(except) = handler;
        except.name.iter().for_each(|name| self.bind(name.as_str()));
        visitor::walk_except_handler(self, handler);
    }

    fn visit_alias(&mut self, alias: &'a Alias) {
        let name = alias.asname.as_ref().unwrap_or(&alias.name).as_str();
        self.bind(name.split('.').next().unwrap_or(name));
    }

    fn visit_type_param(&mut self, parameter: &'a TypeParam) {
        self.bind(parameter.name().as_str());
        visitor::walk_type_param(self, parameter);
    }

    fn visit_pattern(&mut self, pattern: &'a Pattern) {
        let name = match pattern {
            Pattern::MatchAs(pattern) => pattern.name.as_ref(),
            Pattern::MatchStar(pattern) => pattern.name.as_ref(),
            Pattern::MatchMapping(pattern) => pattern.rest.as_ref(),
            _ => None,
        };
        name.iter().for_each(|name| self.bind(name.as_str()));
        visitor::walk_pattern(self, pattern);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Lambda(lambda) => {
                lambda.parameters.iter().for_each(|parameters| self.visit_parameters(parameters));
                // `default=lambda self: ...`, not `records.mapped(lambda self: ...)`
                let is_method = self.function().kind == Kind::Class;
                self.enter(Kind::Function, lambda.parameters.as_deref(), is_method);
                self.visit_expr(&lambda.body);
                self.leave();
                return;
            }
            Expr::Subscript(item) => self.item(&item.value, &item.slice, item.ctx == ExprContext::Store),
            Expr::Compare(compare) => {
                if let ([CmpOp::In | CmpOp::NotIn], [key, context]) = (&*compare.ops, &*compare.operands) {
                    self.item(context, key, false);
                }
            }
            Expr::Call(call) => {
                let method = match call.func.as_ref() {
                    Expr::Attribute(method) => Some((method.attr.as_str(), method.value.as_ref())),
                    _ => None,
                };
                match method {
                    Some(("with_context", records)) => {
                        if let Some(variable) = self.known.get(&call.range()).copied() {
                            let holder = variable.map_or(Holder::None, Holder::Records);
                            let receiver = Receiver::Records(records, self.function().scope);
                            let goes = self.receives(receiver, holder);
                            self.arguments(&call.arguments, goes);
                        }
                    }
                    Some((method, records)) if MAKES_RECORD.contains(&method) => self.makes_record(records),
                    Some(("get" | "pop" | "setdefault", context)) => {
                        if let Some(key) = call.arguments.args.first() {
                            self.item(context, key, false);
                        }
                    }
                    Some(("update", context @ Expr::Name(variable))) => {
                        self.name(context, Use::Updated);
                        self.arguments(&call.arguments, Goes::In(variable.id.as_str()));
                    }
                    _ => {}
                }
                // `Form(self.env['sale.order'].with_context(default_x=1))`
                let is_super = matches!(call.func.as_ref(), Expr::Name(name) if name.id == "super");
                if !is_super && method.is_none_or(|(method, _)| !keeps_model(method)) {
                    let arguments = call.arguments.args.iter().chain(call.arguments.keywords.iter().map(|keyword| &keyword.value));
                    arguments.filter(|argument| argument.is_call_expr()).for_each(|argument| self.known(argument, None));
                }
                // `fields.One2many('sale.order.line', 'order_id', context={...})`
                if matches!(AstUtils::callee_name(call), "Many2one" | "One2many" | "Many2many")
                    && let Some(context) = call.arguments.find_keyword("context")
                    && let Some(Expr::StringLiteral(model)) = call.arguments.find_argument_value("comodel_name", 0)
                {
                    let goes = self.receives(Receiver::Model(model.value.to_str()), Holder::None);
                    self.context(&context.value, goes);
                }
            }
            // `{'res_model': 'sale.order', 'context': {...}}`
            Expr::Dict(action) => {
                let value = |name: &str| {
                    action.items.iter()
                        .filter(|item| matches!(&item.key, Some(Expr::StringLiteral(key)) if key.value.to_str() == name))
                        .map(|item| &item.value)
                        .exactly_one()
                        .ok()
                };
                if let Some(variable) = self.known.get(&expr.range()).copied()
                    && action.items.iter().all(|item| matches!(item.key, Some(Expr::StringLiteral(_))))
                    && let (Some(context), Some(Expr::StringLiteral(model))) = (value("context"), value("res_model"))
                {
                    let holder = variable.map_or(Holder::None, Holder::Action);
                    let goes = self.receives(Receiver::Model(model.value.to_str()), holder);
                    self.context(context, goes);
                }
            }
            Expr::Name(name) if !self.read.contains(&name.range()) => {
                if name.ctx != ExprContext::Load {
                    self.give(name.id.as_str(), None);
                }
                self.name(expr, Use::Other);
            }
            _ => {}
        }
        visitor::walk_expr(self, expr);
    }
}

/// The keys `default_<field>` of the contexts in `stmts`.
pub fn context_keys(stmts: &[Stmt]) -> Vec<ContextKey<'_>> {
    let mut keys = ContextKeys::default();
    keys.enter(Kind::File, None, false);
    keys.visit_body(stmts);
    keys.leave();
    keys.found
        .iter()
        .filter_map(|(key, receivers)| {
            let sources: Option<Vec<Vec<Source>>> = receivers
                .iter()
                .map(|receiver| match *receiver {
                    Receiver::Records(records, scope) => keys.sources(records, scope, &mut { FOLLOWED }),
                    Receiver::Model(name) => Some(vec![Source { root: Root::Model(name), fields: vec![] }]),
                })
                .collect();
            Some(ContextKey { field: key.field, range: key.range, sources: sources?.into_iter().flatten().collect() })
        })
        .collect()
}

/// The key of a context at `offset` of a Python file: the fields it names and the range of their name. `None` when no
/// such key is there, or its fields are not known.
pub fn context_key_at(
    session: &mut SessionInfo,
    file_symbol: SourceFileKey,
    file_info: FileInfoKey,
    offset: usize,
) -> Option<(Vec<SymbolKey>, TextRange)> {
    let file = &session.file_mgr()[file_info];
    let text = file.text_document()?.contents();
    let (start, end) = word_around(text, offset, is_name_char);
    default_field(text.get(start..end)?)?;
    let ast = file.file_info_ast.ast.as_py_ast().cloned()?;
    let key = context_keys(ast.get_stmts()).into_iter().find(|key| key.range.end().to_usize() == end)?;
    let fields = context_key_fields(session, file_symbol, &key);
    (!fields.is_empty()).then_some((fields, key.range))
}

/// The fields that `key` names, on the one model that receives the context.
pub fn context_key_fields(session: &mut SessionInfo, file_symbol: SourceFileKey, key: &ContextKey) -> Vec<SymbolKey> {
    let models: Option<Vec<OYarn>> = key.sources.iter().map(|source| source_model(session, file_symbol, source)).collect();
    let Some(Ok(model)) = models.map(|models| models.into_iter().all_equal_value()) else { return vec![] };
    let from_module = session.st().find_module(file_symbol);
    let Some(model) = session.model_mgr().get_model_key(&model) else { return vec![] };
    let Some(class) = session.model_mgr()[model].get_main_symbols(session, from_module).next() else { return vec![] };
    model_members::find_fields(session, class, from_module, key.field)
}

fn source_model(session: &mut SessionInfo, file_symbol: SourceFileKey, source: &Source) -> Option<OYarn> {
    let mut model = match source.root {
        Root::Model(name) => oyarn!("{}", name),
        Root::Own(place) => {
            let scope = session.st().get_scope_symbol(file_symbol, place.to_u32(), false);
            let ModelSymbolKey::Class(class) = model_members::enclosing_model(session, scope)? else { return None };
            session.st()[class]._model.as_ref()?.name.clone()
        }
    };
    for field in &source.fields {
        let comodel = XmlAstUtils::field_comodel(session, &model, field)?;
        model = session.model_mgr()[comodel].name().clone();
    }
    Some(model)
}
