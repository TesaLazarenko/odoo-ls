//! The keys `default_<field>` of the contexts in Python: a field of the model that receives the context, the records
//! `with_context` is called on, the `res_model` of an action or the comodel of a field.
//!
//! Only the forms known to make a record of that model are read, any other gives no answer: a method called with the
//! context may create records of any model, a variable may be given to anything.

use itertools::Itertools;
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{Arguments, CmpOp, Expr, ExprContext, Operator, Stmt};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::constants::OYarn;
use crate::core::evaluation::{Evaluation, EvaluationSymbolPtr};
use crate::core::file_mgr::FileInfoKey;
use crate::core::symbols::storage::SymbolTable;
use crate::core::symbols::symbol_keys::{SourceFileKey, SymbolKey};
use crate::features::ast_utils::AstUtils;
use crate::oyarn;
use crate::threads::SessionInfo;
use crate::utils::{HashMap, HashSet, is_name_char, word_around};

use super::model_members;

/// What the key of a context that gives a field its default starts with.
pub const DEFAULT_PREFIX: &str = "default_";

/// The methods that give the same records.
const SAME_RECORDS: &[&str] = &["sudo", "with_user", "with_company", "with_env", "with_context", "browse"];

/// The methods that make a record of the model they are called on, with the defaults of the context. Any other method
/// may create records of another model.
const MAKES_RECORD: &[&str] =
    &["create", "new", "default_get", "name_create", "copy", "load", "onchange", "web_save"];

/// The field that the key `key` of a context gives a default to: `props` of `default_props.color`, a property.
pub fn default_field(key: &str) -> Option<&str> {
    key.strip_prefix(DEFAULT_PREFIX)?.split('.').next().filter(|field| !field.is_empty())
}

/// What receives a context.
#[derive(Clone, Copy)]
enum Receiver<'a> {
    /// The records `with_context` is called on
    Records(&'a Expr),
    /// The `res_model` of an action, the comodel of a field
    Model(&'a str),
}

/// A key `default_<field>` of a context.
pub struct ContextKey<'a> {
    pub field: &'a str,
    /// The range of the field, without `default_`
    pub range: TextRange,
    /// One, or each use of the variable that holds the context
    receivers: Vec<Receiver<'a>>,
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
    To(Receiver<'a>, Holder<'a>),
    /// In a variable of the function
    In(&'a str),
}

/// A place that names a variable.
enum Use<'a> {
    Assigned,
    /// `records.create(...)`
    MakesRecord,
    /// `ctx['lang']`, `ctx.get('lang')`, `'lang' in ctx`
    Item(&'a str),
    /// `ctx.update(...)`, `ctx |= ...`
    Updated,
    Returned,
    /// A context, given to what is known
    Context(Receiver<'a>, Holder<'a>),
    Other,
}

/// What a function does with its variables.
#[derive(Default)]
struct Function<'a> {
    uses: Vec<(&'a str, Use<'a>)>,
    /// The keys of contexts that are in a variable, and whether the key is set there, not only read
    keys: Vec<(&'a str, ContextKey<'a>, bool)>,
    /// The keys of contexts given to what a variable holds
    held: Vec<(ContextKey<'a>, Holder<'a>)>,
}

impl<'a> Function<'a> {
    fn uses_of(&self, variable: &str) -> impl Iterator<Item = &Use<'a>> {
        self.uses.iter().filter(move |(name, _)| *name == variable).map(|(_, used)| used)
    }

    /// Whether what `holder` holds is only used as what it was assigned.
    fn is_known(&self, holder: Holder) -> bool {
        let (Holder::Records(variable) | Holder::Action(variable)) = holder else { return true };
        self.uses_of(variable).filter(|used| matches!(used, Use::Assigned)).count() == 1
            && self.uses_of(variable).any(|used| !matches!(used, Use::Assigned))
            && self.uses_of(variable).all(|used| match (used, holder) {
                (Use::Assigned, _) | (Use::MakesRecord, Holder::Records(_)) | (Use::Returned, Holder::Action(_)) => true,
                (Use::Item(key), Holder::Action(_)) => !matches!(*key, "res_model" | "context"),
                _ => false,
            })
    }

    /// Each receiver of the context in `variable`, `None` when it may have another.
    fn receivers(&self, variable: &str) -> Option<Vec<Receiver<'a>>> {
        let mut receivers = vec![];
        let mut assigned = false;
        for used in self.uses_of(variable) {
            match used {
                Use::Assigned => assigned = true,
                Use::Item(_) | Use::Updated => {}
                Use::Context(receiver, holder) if self.is_known(*holder) => receivers.push(*receiver),
                _ => return None,
            }
        }
        (assigned && !receivers.is_empty()).then_some(receivers)
    }
}

#[derive(Default)]
struct ContextKeys<'a> {
    found: Vec<ContextKey<'a>>,
    functions: Vec<Function<'a>>,
    /// The names whose use is known
    read: HashSet<TextRange>,
    /// The calls of `with_context` and the actions whose use is known
    known: HashMap<TextRange, Option<&'a str>>,
}

impl<'a> ContextKeys<'a> {
    /// The key `name`, written in `expr`, of a context.
    fn key(&mut self, name: &'a str, range: Option<TextRange>, goes: Goes<'a>, set: bool) {
        let Some(field) = default_field(name) else { return };
        let Some(range) = range.filter(|range| range.len().to_usize() == name.len()) else {
            // not written as one word: the other places of the key are not to be renamed without it
            if let Goes::In(variable) = goes {
                self.used(variable, Use::Other);
            }
            return;
        };
        let range = TextRange::at(range.start() + TextSize::of(DEFAULT_PREFIX), TextSize::of(field));
        let mut key = ContextKey { field, range, receivers: vec![] };
        match (goes, self.functions.last_mut()) {
            (Goes::To(receiver, holder), function) => {
                key.receivers.push(receiver);
                match (holder, function) {
                    (Holder::None, _) => self.found.push(key),
                    (_, Some(function)) => function.held.push((key, holder)),
                    _ => {}
                }
            }
            (Goes::In(variable), Some(function)) => function.keys.push((variable, key, set)),
            _ => {}
        }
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
                        Some(_) => {}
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
                Goes::To(receiver, holder) => self.name(value, Use::Context(receiver, holder)),
                // `ctx = dict(ctx, default_x=1)`
                Goes::In(variable) if variable == name.id.as_str() => self.name(value, Use::Updated),
                Goes::In(_) => {}
            },
            _ => {}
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
            Expr::Call(call) => {
                if let Expr::Attribute(method) = call.func.as_ref()
                    && SAME_RECORDS.contains(&method.attr.as_str())
                {
                    self.known.insert(value.range(), variable);
                    self.known(&method.value, variable);
                }
            }
            _ => {}
        }
    }

    /// `records` make a record: `records.sudo().create(...)`, `super(Order, records).create(...)`.
    fn makes_record(&mut self, records: &'a Expr) {
        let mut root = records;
        while let Expr::Call(call) = root {
            root = match call.func.as_ref() {
                Expr::Attribute(method) if SAME_RECORDS.contains(&method.attr.as_str()) => &method.value,
                Expr::Name(name) if name.id == "super" => {
                    if let Some(records) = call.arguments.args.get(1) {
                        self.known(records, None);
                    }
                    return;
                }
                _ => break,
            };
        }
        self.known(records, None);
        self.name(root, Use::MakesRecord);
    }

    /// The use of a variable, when `expr` is one.
    fn name(&mut self, expr: &'a Expr, used: Use<'a>) {
        if let Expr::Name(name) = expr
            && self.read.insert(name.range())
        {
            self.used(name.id.as_str(), used);
        }
    }

    fn used(&mut self, variable: &'a str, used: Use<'a>) {
        if let Some(function) = self.functions.last_mut() {
            function.uses.push((variable, used));
        }
    }

    /// `ctx['x']`, `ctx.get('x')`, `'x' in ctx`: the item `key` of `variable`.
    fn item(&mut self, variable: &'a Expr, key: &'a Expr, set: bool) {
        if let (Expr::Name(name), Expr::StringLiteral(key)) = (variable, key) {
            let item = key.value.to_str();
            self.name(variable, Use::Item(item));
            self.key(item, AstUtils::range_in_file(key, 0, item.len()), Goes::In(name.id.as_str()), set);
        }
    }

    /// The end of a function (`body`), or of a class in it: the keys of the variables it assigns, if each use of them is
    /// known. To the function around it, a variable named inside is used in an unknown way.
    fn leave(&mut self, is_function: bool) {
        let Some(mut function) = self.functions.pop() else { return };
        if is_function {
            let held = std::mem::take(&mut function.held);
            self.found.extend(held.into_iter().filter(|(_, holder)| function.is_known(*holder)).map(|(key, _)| key));
            let keys = std::mem::take(&mut function.keys);
            // a key only read may be one that the context was given with, for another model
            let set: HashSet<(&str, &str)> = keys.iter().filter(|(.., set)| *set).map(|(variable, key, _)| (*variable, key.field)).collect();
            for (variable, mut key, _) in keys {
                if set.contains(&(variable, key.field))
                    && let Some(receivers) = function.receivers(variable)
                {
                    key.receivers = receivers;
                    self.found.push(key);
                }
            }
        }
        for variable in function.uses.iter().map(|(variable, _)| *variable).unique() {
            self.used(variable, Use::Other);
        }
    }
}

impl<'a> Visitor<'a> for ContextKeys<'a> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(function) => {
                // evaluated in the scope around the function
                function.decorator_list.iter().for_each(|decorator| self.visit_decorator(decorator));
                self.visit_parameters(&function.parameters);
                self.functions.push(Function::default());
                self.visit_body(&function.body);
                self.leave(true);
                return;
            }
            Stmt::ClassDef(class) => {
                class.decorator_list.iter().for_each(|decorator| self.visit_decorator(decorator));
                class.arguments.iter().for_each(|arguments| self.visit_arguments(arguments));
                self.functions.push(Function::default());
                self.visit_body(&class.body);
                self.leave(false);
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
                    self.name(target, Use::Assigned);
                    self.known(&assign.value, Some(variable.id.as_str()));
                    self.context(&assign.value, Goes::In(variable.id.as_str()));
                }
            }
            // `ctx |= {'default_x': 1}`
            Stmt::AugAssign(assign) if assign.op == Operator::BitOr => {
                if let Expr::Name(variable) = assign.target.as_ref() {
                    self.name(&assign.target, Use::Updated);
                    self.context(&assign.value, Goes::In(variable.id.as_str()));
                }
            }
            Stmt::Global(global) => global.names.iter().for_each(|name| self.used(name.as_str(), Use::Other)),
            Stmt::Nonlocal(nonlocal) => nonlocal.names.iter().for_each(|name| self.used(name.as_str(), Use::Other)),
            _ => {}
        }
        visitor::walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Lambda(lambda) => {
                lambda.parameters.iter().for_each(|parameters| self.visit_parameters(parameters));
                self.functions.push(Function::default());
                self.visit_expr(&lambda.body);
                self.leave(true);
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
                            self.arguments(&call.arguments, Goes::To(Receiver::Records(records), holder));
                        }
                    }
                    Some((method, records)) if MAKES_RECORD.contains(&method) => self.makes_record(records),
                    Some((method @ ("get" | "pop" | "setdefault"), context)) => {
                        if let Some(key) = call.arguments.args.first() {
                            self.item(context, key, method == "setdefault");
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
                if !is_super && method.is_none_or(|(method, _)| !SAME_RECORDS.contains(&method)) {
                    call.arguments.args.iter().for_each(|argument| self.known(argument, None));
                    call.arguments.keywords.iter().for_each(|keyword| self.known(&keyword.value, None));
                }
                // `fields.One2many('sale.order.line', 'order_id', context={...})`
                if matches!(AstUtils::callee_name(call), "Many2one" | "One2many" | "Many2many")
                    && let Some(context) = call.arguments.find_keyword("context")
                    && let Some(Expr::StringLiteral(model)) = call.arguments.find_argument_value("comodel_name", 0)
                {
                    self.context(&context.value, Goes::To(Receiver::Model(model.value.to_str()), Holder::None));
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
                    && action.items.iter().all(|item| item.key.is_some())
                    && let (Some(context), Some(Expr::StringLiteral(model))) = (value("context"), value("res_model"))
                {
                    let holder = variable.map_or(Holder::None, Holder::Action);
                    self.context(context, Goes::To(Receiver::Model(model.value.to_str()), holder));
                }
            }
            Expr::Name(_) => self.name(expr, Use::Other),
            _ => {}
        }
        visitor::walk_expr(self, expr);
    }
}

/// The keys `default_<field>` of the contexts in `stmts`.
pub fn context_keys(stmts: &[Stmt]) -> Vec<ContextKey<'_>> {
    let mut keys = ContextKeys::default();
    keys.visit_body(stmts);
    keys.found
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
    let models: Option<Vec<OYarn>> = key.receivers.iter().map(|receiver| receiver_model(session, file_symbol, receiver)).collect();
    let Some(Ok(model)) = models.map(|models| models.into_iter().all_equal_value()) else { return vec![] };
    let from_module = session.st().find_module(file_symbol);
    let Some(model) = session.model_mgr().get_model_key(&model) else { return vec![] };
    let Some(class) = session.model_mgr()[model].get_main_symbols(session, from_module).next() else { return vec![] };
    model_members::find_fields(session, class, from_module, key.field)
}

/// The model that receives a context: the one of each evaluation of the records.
fn receiver_model(session: &mut SessionInfo, file_symbol: SourceFileKey, receiver: &Receiver) -> Option<OYarn> {
    let records = match receiver {
        Receiver::Records(records) => records,
        Receiver::Model(model) => return Some(oyarn!("{}", model)),
    };
    // what a branch gives may be left out of the evaluations when it is not known
    if !matches!(records, Expr::Name(_) | Expr::Attribute(_) | Expr::Subscript(_) | Expr::Call(_)) {
        return None;
    }
    let scope = session.st().get_scope_symbol(file_symbol, records.start().to_u32(), false);
    AstUtils::build_scope(session, scope);
    let (evaluations, _) = Evaluation::eval_from_ast(session, records, scope, &records.start(), false, &mut vec![]);
    let mut models = vec![];
    for evaluation in evaluations {
        let symbol = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
        for followed in SymbolTable::follow_ref(&symbol, session, None, false, false, None, None) {
            let (EvaluationSymbolPtr::WEAK(weak) | EvaluationSymbolPtr::SELF(weak)) = &followed else { return None };
            if weak.is_instance() != Some(true) {
                return None;
            }
            let Some(SymbolKey::Class(class)) = followed.upgrade_weak(session.st()) else { return None };
            models.push(session.st()[class]._model.as_ref()?.name.clone());
        }
    }
    models.into_iter().all_equal_value().ok()
}
