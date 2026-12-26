//! The fields that code adds to a class once it exists, as Odoo itself does for `ir.rule`: `setattr(Demo, 'title', field)`
//! with `field.__set_name__(Demo, 'title')`. The class body does not show them, so a name that is no field of the model
//! may still be one: it is not reported. No symbol is created for them.
//!
//! Both calls are needed. Odoo collects the fields that `Field.__set_name__` notes on the class, which Python calls for
//! a class body and not for `setattr`: that one alone adds no field. `__set_name__` alone leaves the class without the
//! attribute, which fails when the field is read, related or inherited.
//!
//! The two calls are looked for in the body of a file, and in that of a function (`def add(cls, name): ...`) which the
//! body of a file calls. The calls are kept when the ARCH is built, and read once everything is evaluated: the result
//! does not depend on the order in which the files are built.
//!
//! `locals()[name] = fields.Char()` in the body of a class adds a field too: Python calls `__set_name__` for it. So does
//! `locals().update(...)`, whose names are not read.

use ruff_python_ast::comparable::ComparableExpr;
use ruff_python_ast::{Expr, ExprCall, StmtAssign};
use ruff_text_size::{Ranged, TextSize};

use crate::constants::{BuildSteps, OYarn};
use crate::core::build_scheduler::BuildScheduler;
use crate::core::evaluation::{Evaluation, EvaluationSymbolPtr};
use crate::core::model::{Model, ModelClassesWalker, ModelKey};
use crate::core::symbols::SymbolTable;
use crate::core::symbols::storage::function_symbol::ArgumentType;
use crate::core::symbols::symbol_keys::{ClassKey, KeyValidator, SourceFileKey, SymbolKey};
use crate::oyarn;
use crate::threads::SessionInfo;
use crate::utils::{HashMap, HashSet};

const SETATTR: &str = "setattr";
const SET_NAME: &str = "__set_name__";

/// A field added to a class of `model`: the one named `name`, or `None` when the name is not known, which may be any.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RuntimeField {
    model: OYarn,
    name: Option<OYarn>,
}

/// `setattr(Demo, name, field)` and `field.__set_name__(Demo, name)`, in the same body, in any order.
#[derive(Debug, Clone)]
struct FieldAdder {
    setattr: ExprCall,
    set_name: ExprCall,
}

/// The calls that are statements of a file, with the file or the function whose body they are in: `setattr` and
/// `__set_name__`, and in the body of the file all the others, that may call a function which has these two.
#[derive(Debug, Clone, Default)]
struct FileCalls {
    calls: Vec<(SymbolKey, ExprCall)>,
    /// What the body of a class adds with `locals()`.
    in_class_bodies: Vec<AddedInClassBody>,
    /// The fields they add, as last read.
    added: HashSet<RuntimeField>,
    /// A file out of the workspace is read once: it is not evaluated again when the file of the class is, and does not
    /// find the class any more.
    is_read: bool,
}

/// `locals()[name] = value` in the body of a class. No name nor value for `locals().update(...)`: any.
#[derive(Debug, Clone)]
struct AddedInClassBody {
    class: ClassKey,
    item: Option<(Expr, Expr)>,
}

#[derive(Debug, Clone, Default)]
pub struct RuntimeFields {
    files: HashMap<SourceFileKey, FileCalls>,
    /// The fields added by all the files, as the validation knows them.
    added: HashSet<RuntimeField>,
    /// A file was built or removed since the calls were read: they may lead to something else, in any file.
    outdated: bool,
}

/// The name a call is made by: `add(...)`, `tools.add(...)`.
fn called_name(call: &ExprCall) -> Option<&str> {
    match call.func.as_ref() {
        Expr::Name(name) => Some(name.id.as_str()),
        Expr::Attribute(attribute) => Some(attribute.attr.as_str()),
        _ => None,
    }
}

/// `locals()` or `vars()`: the names of the body it is called in.
fn is_own_names(expr: &Expr) -> bool {
    matches!(expr, Expr::Call(call) if call.arguments.is_empty()
        && matches!(call.func.as_ref(), Expr::Name(function) if matches!(function.id.as_str(), "locals" | "vars")))
}

impl RuntimeFields {
    /// The ARCH of `file` is built: a call that is a statement, in the body of the innermost of `scopes`.
    pub fn note_call(&mut self, file: SourceFileKey, scopes: &[SymbolKey], call: &ExprCall) {
        let Some(name) = called_name(call) else { return };
        if let Some(SymbolKey::Class(class)) = scopes.last()
            && let Expr::Attribute(method) = call.func.as_ref()
            && name == "update"
            && is_own_names(&method.value)
        {
            self.files.entry(file).or_default().in_class_bodies.push(AddedInClassBody { class: *class, item: None });
            return;
        }
        let scope = match scopes {
            [scope] => *scope,
            [_, scope @ SymbolKey::Function(_)] if matches!(name, SETATTR | SET_NAME) => *scope,
            _ => return,
        };
        self.files.entry(file).or_default().calls.push((scope, call.clone()));
    }

    /// The ARCH of `file` is built: `locals()[name] = value` in the body of the class `scope`.
    pub fn note_assignment(&mut self, file: SourceFileKey, scope: SymbolKey, assign: &StmtAssign) {
        let SymbolKey::Class(class) = scope else { return };
        for target in assign.targets.iter() {
            if let Expr::Subscript(subscript) = target
                && is_own_names(&subscript.value)
            {
                let item = Some(((*subscript.slice).clone(), (*assign.value).clone()));
                self.files.entry(file).or_default().in_class_bodies.push(AddedInClassBody { class, item });
            }
        }
    }

    /// Whether a file has `setattr(..., 'name', ...)`, that adds a method to a class. Whatever the class: nothing is
    /// reported when it is not certain.
    pub fn may_set(&self, name: &str) -> bool {
        self.files.values().flat_map(|own| &own.calls).any(|(_, call)| {
            called_name(call) == Some(SETATTR) && call.arguments.args.get(1).and_then(literal_name) == Some(name)
        })
    }

    /// The ARCH of `file` is to be built again.
    pub fn clear_calls(&mut self, file: SourceFileKey) {
        if let Some(own) = self.files.get_mut(&file) {
            own.calls.clear();
            own.in_class_bodies.clear();
        }
        self.read_again(file);
    }

    /// `file` is evaluated again.
    pub fn read_again(&mut self, file: SourceFileKey) {
        self.outdated = true;
        if let Some(own) = self.files.get_mut(&file) {
            own.is_read = false;
        }
    }

    /// `file` is removed.
    pub fn remove(&mut self, file: SourceFileKey) {
        self.outdated = true;
        self.files.remove(&file);
    }

    /// The pairs of calls that may add a field, by the file or the function whose body they are in.
    fn adders(&self) -> HashMap<SymbolKey, Vec<FieldAdder>> {
        let mut adders: HashMap<SymbolKey, Vec<FieldAdder>> = HashMap::default();
        for own in self.files.values() {
            for (scope, set_name) in own.calls.iter() {
                let Expr::Attribute(method) = set_name.func.as_ref() else { continue };
                let Some([class, name]) = plain_arguments(set_name).filter(|_| method.attr.as_str() == SET_NAME) else { continue };
                for (_, setattr) in own.calls.iter().filter(|(other, _)| other == scope) {
                    if matches!(setattr.func.as_ref(), Expr::Name(function) if function.id.as_str() == SETATTR)
                        && let Some([set_class, set_name_of, value]) = plain_arguments(setattr)
                        && ComparableExpr::from(set_class) == ComparableExpr::from(class)
                        && ComparableExpr::from(value) == ComparableExpr::from(&method.value)
                        && common_name(literal_name(set_name_of), literal_name(name)).is_some()
                    {
                        adders.entry(*scope).or_default().push(FieldAdder { setattr: setattr.clone(), set_name: set_name.clone() });
                    }
                }
            }
        }
        adders
    }

    /// Reads the calls of the files.
    fn read_calls(session: &mut SessionInfo) {
        let adders = session.st().runtime_fields.adders();
        let functions: HashSet<OYarn> = adders.keys()
            .filter_map(|scope| match scope {
                SymbolKey::Function(function) if session.st().is_key_valid(*function) => Some(session.st()[*function].name.clone()),
                _ => None,
            })
            .collect();
        // told by the name alone: a function under another name (`from .tools import add as plus`) is not read
        let files: Vec<(SourceFileKey, Vec<ExprCall>, Vec<AddedInClassBody>)> = session.st().runtime_fields.files.iter()
            .filter(|(file, own)| !own.is_read || session.st().in_workspace((**file).into()))
            .map(|(file, own)| {
                let calls = own.calls.iter()
                    .filter(|(scope, call)| *scope == SymbolKey::from(*file) && called_name(call).is_some_and(|name| functions.contains(name)))
                    .map(|(_, call)| call.clone())
                    .collect();
                (*file, calls, own.in_class_bodies.clone())
            })
            .collect();
        for (file, calls, in_class_bodies) in files {
            let mut added = HashSet::default();
            added.extend(in_class_bodies.iter().filter_map(|own| field_in_class_body(session, own)));
            for adder in adders.get(&file.into()).into_iter().flatten() {
                added.extend(adder.fields(session, file.into(), None));
            }
            for call in calls {
                for called in evaluate(session, &call.func, file.into(), call.start()) {
                    let Some(SymbolKey::Function(function)) = called.upgrade_weak(session.st()) else { continue };
                    let Some(own) = adders.get(&function.into()) else { continue };
                    for step in [BuildSteps::ARCH, BuildSteps::ARCH_EVAL] {
                        BuildScheduler::build_now(session, function, step);
                    }
                    for adder in own {
                        added.extend(adder.fields(session, function.into(), Some((&call, file))));
                    }
                }
            }
            if let Some(own) = session.st_mut().runtime_fields.files.get_mut(&file) {
                own.added = added;
                own.is_read = true;
            }
        }
    }

    /// Everything is evaluated and the validation begins: when the fields added are not those the last validation knew,
    /// what uses the models that have them is validated again. True if something is.
    pub fn settle(session: &mut SessionInfo) -> bool {
        if !std::mem::take(&mut session.st_mut().runtime_fields.outdated) {
            return false;
        }
        RuntimeFields::read_calls(session);
        let fields = &mut session.st_mut().runtime_fields;
        let now: HashSet<RuntimeField> = fields.files.values().flat_map(|own| &own.added).cloned().collect();
        let before = std::mem::replace(&mut fields.added, now);
        let changed: HashSet<OYarn> =
            before.symmetric_difference(&fields.added).map(|field| field.model.clone()).collect();
        if changed.is_empty() {
            return false;
        }
        let models: Vec<ModelKey> = session.model_mgr().iter_models().map(|(_, model)| *model).collect();
        for model in models {
            if !RuntimeFields::reaches(session, Some(model), vec![], |name| changed.contains(name)) {
                continue;
            }
            // on the first load, the files of the model are not its dependents yet
            for class in session.model_mgr()[model].get_python_symbols(session.st()) {
                if let Some(file) = session.st().get_file(class.into())
                    && session.st().in_workspace(file.into())
                {
                    SymbolTable::invalidate(session, file, BuildSteps::VALIDATION);
                }
            }
            Model::add_dependents_to_validation(session, model, None, None);
        }
        true
    }

    /// Whether code may add a field `name` to the model of `class`, or to one it has the fields of.
    pub fn may_give(session: &SessionInfo, class: ClassKey, name: &str) -> bool {
        let model = session.st()[class]._model.as_ref().and_then(|model| session.model_mgr().get_model_key(&model.name));
        RuntimeFields::gives(session, model, vec![class], name)
    }

    /// Whether code may add a field `name` to the model `model`, or to one it has the fields of.
    pub fn may_give_to_model(session: &SessionInfo, model: ModelKey, name: &str) -> bool {
        RuntimeFields::gives(session, Some(model), vec![], name)
    }

    fn gives(session: &SessionInfo, model: Option<ModelKey>, classes: Vec<ClassKey>, name: &str) -> bool {
        let models: Vec<&OYarn> = session.st().runtime_fields.added.iter()
            .filter(|field| field.name.as_ref().is_none_or(|own| own.as_str() == name))
            .map(|field| &field.model)
            .collect();
        !models.is_empty() && RuntimeFields::reaches(session, model, classes, |name| models.contains(&name))
    }

    /// Whether `is_searched` is true for the model of one of the classes `model` has the fields of (`_inherit`,
    /// `_inherits`, `base`), of `classes`, or of a base of these. Whatever the module: nothing is reported when it is not
    /// certain.
    fn reaches(session: &SessionInfo, model: Option<ModelKey>, classes: Vec<ClassKey>, is_searched: impl Fn(&OYarn) -> bool) -> bool {
        let st = session.st();
        let mut pending = classes;
        if let Some(model) = model {
            let mut walker = ModelClassesWalker::new(model);
            while let Some((classes, _)) = walker.next_model(session, None) {
                pending.extend(classes.into_iter().map(|(class, _)| class));
            }
            // every model inherits `base`
            if let Some(base) = session.model_mgr().get_model("base") {
                pending.extend(base.get_python_symbols(st));
            }
        }
        let mut seen: HashSet<ClassKey> = HashSet::default();
        while let Some(class) = pending.pop() {
            if !seen.insert(class) {
                continue;
            }
            if st[class]._model.as_ref().is_some_and(|model| is_searched(&model.name)) {
                return true;
            }
            pending.extend(st[class].bases.iter().filter_map(|base| base.upgrade(st)));
        }
        false
    }
}

impl FieldAdder {
    /// The fields the calls add, in the body of `scope`: that of a file, or that of a function with a call of it and the
    /// file of this call. Nothing when it is not certain that there is a field and of what class.
    fn fields(&self, session: &mut SessionInfo, scope: SymbolKey, called: Option<(&ExprCall, SourceFileKey)>) -> Vec<RuntimeField> {
        let ([set_class, set_name, _], [_, name], Expr::Attribute(method)) =
            (&self.setattr.arguments.args[..], &self.set_name.arguments.args[..], self.set_name.func.as_ref()) else { return vec![] };
        let is_setattr = evaluate(session, &self.setattr.func, scope, self.setattr.start()).iter().any(|function| {
            function.upgrade_weak(session.st()).is_some_and(|function|
                session.sync_odoo.match_tree_from_any_entry(function, (&["builtins"], &[SETATTR])))
        });
        if !is_setattr {
            return vec![];
        }
        let at = self.set_name.start();
        let own = Operand { expr: set_class, scope, at };
        let given = |session: &SessionInfo, expr| Operand { expr, ..own }.given(session, called);
        let set_name = given(session, set_name).and_then(|name| literal_name(name.expr));
        let name = given(session, name).and_then(|name| literal_name(name.expr));
        let Some(name) = common_name(set_name, name) else { return vec![] };
        // made in the body, or given to the function
        if !is_field(session, Operand { expr: &method.value, ..own }) {
            match given(session, &method.value) {
                Some(field) if is_field(session, field) => {}
                _ => return vec![],
            }
        }
        let Some(class) = given(session, set_class) else { return vec![] };
        models_of(session, class).into_iter()
            .map(|model| RuntimeField { model, name: name.map(|name| oyarn!("{}", name)) })
            .collect()
    }
}

/// The field that `locals()[name] = value` in the body of a class adds. A value of unknown type may be one.
fn field_in_class_body(session: &mut SessionInfo, added: &AddedInClassBody) -> Option<RuntimeField> {
    let class = added.class;
    if !session.st().is_key_valid(class) {
        return None;
    }
    let model = session.st()[class]._model.as_ref()?.name.clone();
    let Some((name, value)) = &added.item else {
        return Some(RuntimeField { model, name: None });
    };
    let value = Operand { expr: value, scope: class.into(), at: value.start() };
    if !is_field(session, value) && !evaluate(session, value.expr, value.scope, value.at).is_empty() {
        return None;
    }
    Some(RuntimeField { model, name: literal_name(name).map(|name| oyarn!("{}", name)) })
}

/// An operand of the calls, and where it is read.
#[derive(Clone, Copy)]
struct Operand<'a> {
    expr: &'a Expr,
    scope: SymbolKey,
    at: TextSize,
}

impl<'a> Operand<'a> {
    /// The argument of the call when the operand is a parameter of the function `scope`, else the operand itself. `None`
    /// when it is not known: no such argument, or a name that the function also binds itself. The annotation of the
    /// parameter does not tell what it is given: `def add_field(model_cls: type[BaseModel], ...)` of the ORM.
    fn given(self, session: &SessionInfo, called: Option<(&'a ExprCall, SourceFileKey)>) -> Option<Operand<'a>> {
        let (Some((call, file)), SymbolKey::Function(function), Expr::Name(name)) = (called, self.scope, self.expr) else {
            return Some(self);
        };
        let st = session.st();
        let Some(position) = st[function].args.iter()
            .position(|argument| argument.symbol.upgrade(st).is_some_and(|own| st[own].name.as_str() == name.id.as_str()))
        else {
            return Some(self);
        };
        let argument = &st[function].args[position];
        let position = match argument.arg_type {
            ArgumentType::VARARG | ArgumentType::KWARG => return None,
            ArgumentType::KWORD_ONLY => usize::MAX,
            ArgumentType::POS_ONLY | ArgumentType::ARG => position,
        };
        // narrowed by a check (`if cls:`) or not
        let bound = SymbolTable::infer_name(session.sync_odoo, self.scope, name.id.as_str(), Some(self.at.to_u32())).symbols;
        if !st.declared_symbols(&bound).into_iter().eq(argument.symbol.upgrade(st).map(SymbolKey::from)) {
            return None;
        }
        call.arguments.find_argument_value(name.id.as_str(), position)
            .map(|expr| Operand { expr, scope: file.into(), at: call.start() })
    }
}

/// The arguments of a call that has `N`, all of them positional.
fn plain_arguments<const N: usize>(call: &ExprCall) -> Option<&[Expr; N]> {
    let arguments: &[Expr; N] = call.arguments.args.as_ref().try_into().ok()?;
    (call.arguments.keywords.is_empty() && !arguments.iter().any(Expr::is_starred_expr)).then_some(arguments)
}

fn literal_name(name: &Expr) -> Option<&str> {
    name.as_string_literal_expr().map(|name| name.value.to_str())
}

/// The name both calls are for: `Some(None)` if it is not known, `None` if they are for two different names.
fn common_name<'a>(first: Option<&'a str>, second: Option<&'a str>) -> Option<Option<&'a str>> {
    match (first, second) {
        (Some(first), Some(second)) if first != second => None,
        _ => Some(second.or(first)),
    }
}

/// What `expr` leads to, a class for an instance of it. No dependency is kept: all is read again after any build.
fn evaluate(session: &mut SessionInfo, expr: &Expr, scope: SymbolKey, at: TextSize) -> Vec<EvaluationSymbolPtr> {
    let mut values = vec![];
    for evaluation in Evaluation::eval_from_ast(session, expr, scope, &at, false, &mut vec![vec![], vec![]]).0 {
        let symbol = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
        values.extend(SymbolTable::follow_ref(&symbol, session, None, true, false, None, None));
    }
    values
}

/// Whether the value may be a field: `fields.Char()`, or a name bound to it. `fields.Char` is none.
fn is_field(session: &mut SessionInfo, value: Operand) -> bool {
    evaluate(session, value.expr, value.scope, value.at).iter().any(|value| {
        value.upgrade_weak(session.st()).is_some_and(|class| SymbolTable::is_field_class(session, class))
            && value.get_weak().instance == Some(true)
    })
}

/// The models of the classes the value is, when all it may be is known. A class that is no model (`BaseModel`, a mixin of
/// Python) has none: Odoo refuses the field, or gives it to every model.
fn models_of(session: &mut SessionInfo, value: Operand) -> Vec<OYarn> {
    let values = evaluate(session, value.expr, value.scope, value.at);
    let models: Option<Vec<OYarn>> = values.iter().map(|value| match value.upgrade_weak(session.st()) {
        Some(SymbolKey::Class(class)) if value.get_weak().instance != Some(true) =>
            session.st()[class]._model.as_ref().map(|model| model.name.clone()),
        _ => None,
    }).collect();
    models.unwrap_or_default()
}
