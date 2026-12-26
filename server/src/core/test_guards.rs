//! The runtime checks put before what an optional module provides: an XML id, a model or a
//! member of a module outside the dependencies is used there on purpose when the code only runs
//! once that module is installed.
//!
//! A check counts only when it proves it, with the polarity of the condition (`not`, `!=`,
//! `not in`, `is None`, the `else` of an `if`, `skipIf`): the code must run only when the check
//! holds. A string in a check proves the module installed when it names the optional module, a
//! module that installs it (from the loaded modules, else from the module index: `account_payment`
//! for `account`), as the prefix of an XML id (`env.ref('module.id', raise_if_not_found=False)`); or
//! a model or a member that only modules installing it declare (`'sale.order' in self.env`,
//! `hasattr(partner, 'grade_id')`); or what is used itself. The record of a module
//! (`env['ir.module.module']._get('x')`, `search([('name', '=', 'x')])`, `env.ref('base.module_x')`)
//! proves it only with its state: compared with `installed`/`to upgrade`, or in the domain; Odoo
//! lists the modules that are not installed too. A module the server does not know (not in the
//! addons paths) proves nothing. Variables assigned before are followed
//! (`m = env['ir.module.module']._get('x')`, then `if m.state == 'installed'`). A call of a method or a function that only
//! returns a check of a field (`def _uses_x(self): return 'x' in self.env['m']._fields`) is that check ([`returned_check`]),
//! unless another class overrides it ([`CheckMethods`]) or it may be called on something unknown ([`known_value`]).
//!
//! - Everywhere: in an `if` (or `while`) on such a check, in the `elif`/`else` of an `if` whose
//!   test proves it when false, after an `if` on it that returns, raises or continues, after an `assert` of it, after
//!   `if <not installed>: <module>.button_immediate_install()` (Odoo swaps the registry of the
//!   environment).
//! - In the tests of a module also: after `ensure_installed('x')`, after a `skipTest`/`raise
//!   SkipTest` (unconditional, or in an `if` on such a check, or in the `except` of a `try` whose
//!   body fails without the module and whose `except` catches that), the same in
//!   `setUp`/`setUpClass` for the whole class, under `skip`, `skipUnless(<check>)`,
//!   `skipIf(<not installed>)`, and inside a `try` with an `except` catching what the code raises
//!   without the module ([`Failure`]).

use ruff_python_ast::helpers::Truthiness;
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{BoolOp, CmpOp, Decorator, ExceptHandler, Expr, ExprCall, Int, ModModule, Number, PySourceType, Stmt, StmtFunctionDef, UnaryOp};
use ruff_python_parser::Parsed;
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::constants::{BuildSteps, OYarn};
use crate::core::evaluation::Evaluation;
use crate::core::file_mgr::FileMgr;
use crate::core::flow_checks::{fact_at, leaves, test_after, FlowCheck};
use std::path::Path;

use std::cell::RefCell;
use std::rc::Rc;

use crate::core::generics;
use crate::core::known_value;
use crate::core::odoo::{SyncOdoo, Unloaded};
use crate::core::symbols::{ModuleSymbol, SymbolTable};
use crate::core::symbols::symbol_keys::{ClassKey, FunctionKey, KeyValidator, ModuleKey, SourceFileKey, SymbolKey};
use crate::threads::SessionInfo;
use crate::utils::{HashMap, HashSet};
use crate::weak_collections::WeakSet;

/// The states of a module that mean it is installed, and the others.
const INSTALLED_STATES: [&str; 2] = ["installed", "to upgrade"];
const MODULE_STATES: [&str; 6] = ["installed", "to upgrade", "uninstalled", "to install", "to remove", "uninstallable"];

/// Bound on following variables (`a = b`, `b = a`).
const MAX_DEPTH: u32 = 8;

/// What the code raises in Odoo when the optional module is not installed: a `try` protects it
/// only when one of its `except` catches that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// `env['model']`: the registry has no such model.
    KeyError,
    /// `env.ref('module.id')` (`_xmlid_lookup`), `create`/`write` with a field the model does not have
    /// ("Invalid field").
    ValueError,
    /// A member the class does not have.
    AttributeError,
}

impl Failure {
    fn caught_by(self, name: &str) -> bool {
        matches!(name, "Exception" | "BaseException")
            || match self {
                Failure::KeyError => matches!(name, "KeyError" | "LookupError"),
                Failure::ValueError => name == "ValueError",
                Failure::AttributeError => name == "AttributeError",
            }
    }
}

/// Whether an `except` catches `failure` (`None`: whatever the code raises, so only a bare
/// `except`, `Exception` or `BaseException`).
fn catches(handler: &ExceptHandler, failure: Option<Failure>) -> bool {
    let ExceptHandler::ExceptHandler(handler) = handler;
    let Some(type_) = handler.type_.as_ref() else {
        return true;
    };
    let names: Vec<&Expr> = match &**type_ {
        Expr::Tuple(tuple) => tuple.elts.iter().collect(),
        other => vec![other],
    };
    names.iter().any(|name| {
        let name = match name {
            Expr::Name(n) => n.id.as_str(),
            Expr::Attribute(a) => a.attr.id.as_str(),
            _ => return false,
        };
        match failure {
            Some(failure) => failure.caught_by(name),
            None => matches!(name, "Exception" | "BaseException"),
        }
    })
}

/// Whether the code at `offset` of `file` (of `from_module`) only runs when `optional` is
/// installed, `subject` being what it uses of it (the model, the member, the XML id) and `failure`
/// what it raises without it: see the module documentation.
pub fn is_guarded(
    session: &mut SessionInfo,
    file: SourceFileKey,
    from_module: ModuleKey,
    offset: TextSize,
    optional: &str,
    subject: &str,
    failure: Failure,
) -> bool {
    guarded(session, file, from_module, offset, optional, subject, failure, false)
}

/// Whether the code at `offset` of `file` only runs behind a check of a module or a model the server knows nowhere,
/// neither loaded nor in the module index (Enterprise, outside the addons paths): `ensure_installed('x')`,
/// `env['ir.module.module']._get('x').state == 'installed'`, `'x.y' in self.env`, `'x' in records._fields` of a
/// field known nowhere. Such a check guards only what is unknown too (`subject`: a model, a field, an XML id the server finds nowhere); without a module index, nothing.
pub fn is_guarded_by_unknown(session: &mut SessionInfo, file: SourceFileKey, from_module: ModuleKey, offset: TextSize, subject: &str, failure: Failure) -> bool {
    session.sync_odoo.module_index.is_some() && guarded(session, file, from_module, offset, "", subject, failure, true)
}

#[allow(clippy::too_many_arguments)]
fn guarded(
    session: &mut SessionInfo,
    file: SourceFileKey,
    from_module: ModuleKey,
    offset: TextSize,
    optional: &str,
    subject: &str,
    failure: Failure,
    unknown: bool,
) -> bool {
    let path = session.st().file_path(file).to_string();
    let in_tests = Path::new(&path)
        .strip_prefix(&session.st()[from_module].path)
        .is_ok_and(|relative| relative.starts_with("tests"));
    let Some(file_info) = session.file_mgr().get_file_info(&path) else {
        return false;
    };
    FileMgr::ensure_ast(session, file_info);
    let Some(ast) = session.file_mgr()[file_info].file_info_ast.ast.as_py_ast().cloned() else {
        return false;
    };
    let own = session.st()[from_module].dir_name.to_string();
    let mut callers = HelperCalls { from_module, failure, files: None, known: HashMap::default() };
    let mut calls = CheckCalls::default();
    // what a call returns is only told between two looks at the conditions: they borrow the session
    loop {
        let proof = Proof { session, own: &own, optional, subject, cache: RefCell::new(HashMap::default()), unknown };
        if guarded_in_ast(&proof, &mut callers, &calls, in_tests, ast.get_stmts(), offset) {
            return true;
        }
        if !calls.follow_asked(session, file, &callers) {
            return false;
        }
        // told without the checks found now
        callers.known.clear();
    }
}

/// The check of a field that a method or a function only returns, for the conditions that call it:
/// `def _uses_x(self): return 'x' in self.env['m']._fields`, also with `not`. `None` with another statement than a
/// docstring, a parameter besides `self`, or a decorator that may change the result.
pub fn returned_check(func_def: &StmtFunctionDef, in_class: bool) -> Option<Expr> {
    let is_named = |decorator: &Decorator, name: &str| matches!(&decorator.expression, Expr::Name(n) if n.id == name);
    let keeps_result = |decorator: &Decorator| is_named(decorator, "staticmethod") || is_named(decorator, "classmethod")
        || matches!(&decorator.expression, Expr::Attribute(a) if matches!(a.attr.id.as_str(), "model" | "private" | "readonly")
            && matches!(&*a.value, Expr::Name(n) if n.id == "api"));
    let has_self = in_class && !func_def.decorator_list.iter().any(|d| is_named(d, "staticmethod"));
    let parameters = &func_def.parameters;
    if func_def.is_async
        || !func_def.decorator_list.iter().all(keeps_result)
        || parameters.len() != usize::from(has_self)
        || parameters.posonlyargs.len() + parameters.args.len() != parameters.len()
    {
        return None;
    }
    let returned = match func_def.body.as_slice() {
        [Stmt::Return(returned)] => returned,
        [Stmt::Expr(doc), Stmt::Return(returned)] if doc.value.is_string_literal_expr() => returned,
        _ => return None,
    };
    let value = returned.value.as_deref()?;
    let mut check = value;
    while let Expr::UnaryOp(not) = check
        && not.op == UnaryOp::Not
    {
        check = &not.operand;
    }
    let is_check = matches!(check, Expr::Compare(c) if matches!(&*c.ops, [CmpOp::In | CmpOp::NotIn])
        && c.first_operand().is_string_literal_expr()
        && matches!(&c.comparators()[0], Expr::Attribute(a) if a.attr.id == "_fields"));
    is_check.then(|| value.clone())
}

/// Where a condition is read: in the file asked about (`None`), or in one of the tests of its module
/// (its index in `HelperCalls::files`).
type ReadIn = Option<usize>;

/// The calls without arguments in the conditions, for one check: the check each returns (`returned_check`).
#[derive(Default)]
struct CheckCalls {
    known: HashMap<(ReadIn, TextRange), Option<Expr>>,
    /// Met in a condition and not known yet.
    asked: RefCell<Vec<(ReadIn, ExprCall)>>,
}

impl CheckCalls {
    /// Tells what the calls asked for return; whether one of them returns a check.
    fn follow_asked(&mut self, session: &mut SessionInfo, file: SourceFileKey, callers: &HelperCalls) -> bool {
        // The files whose calls are being followed. The receiver of a call is evaluated, which may ask for the guards
        // of the receiver: in a `setUp`, these are its own conditions again.
        thread_local! {
            static FOLLOWED: RefCell<Vec<SourceFileKey>> = const { RefCell::new(vec![]) };
        }
        if FOLLOWED.with_borrow(|files| files.contains(&file)) {
            return false;
        }
        FOLLOWED.with_borrow_mut(|files| files.push(file));
        let mut found = false;
        for (read_in, call) in self.asked.take() {
            let check = self.known.entry((read_in, call.range())).or_insert_with(|| {
                let called_in = match read_in {
                    None => file,
                    // not loaded (`tests/__init__.py` does not import it): not followed
                    Some(index) => SyncOdoo::symbol_of_file(session, Path::new(&callers.files.as_ref()?[index].path), false)?,
                };
                check_of_call(session, file, called_in, &call)
            });
            found |= check.is_some();
        }
        FOLLOWED.with_borrow_mut(|files| files.pop());
        found
    }
}

/// The check that the only definition `call` (of `called_in`) can call returns. `file`, whose diagnostic depends on it,
/// is validated again when that changes.
fn check_of_call(session: &mut SessionInfo, file: SourceFileKey, called_in: SourceFileKey, call: &ExprCall) -> Option<Expr> {
    let position = call.range().start();
    let scope = session.st().get_scope_symbol(called_in, position.to_u32(), false);
    let mut deps = vec![vec![], vec![], vec![]];
    // its diagnostics are those of the condition, reported there
    let (evaluations, _) = Evaluation::eval_from_ast(session, &call.func, scope, &position, false, &mut deps);
    session.st_mut().insert_dependencies(file, &deps, BuildSteps::VALIDATION);
    let mut called = vec![];
    for evaluation in evaluations {
        let symbol = evaluation.symbol.get_symbol_ptr().upgrade_weak(session.st())?;
        // a file that its package imports is found twice: `package.file.uses_x()`
        let symbol = generics::resolve_imports(session, symbol);
        if !called.contains(&symbol) {
            called.push(symbol);
        }
    }
    // also when it is no check: it may become one (and `CheckMethods` forgets the methods of a file built again)
    for symbol in called.iter().filter(|symbol| matches!(symbol, SymbolKey::Function(_))) {
        if let Some(defined_in) = session.st().get_file(*symbol) {
            session.st_mut().add_dependency(file, defined_in, BuildSteps::VALIDATION, BuildSteps::ARCH);
        }
    }
    let mut checks = match &*call.func {
        Expr::Attribute(method) if let Some(objects) = known_value::classes_of(session, file, called_in, &method.value) => methods_of_all(session, called_in, &objects, &method.attr.id),
        _ => match called[..] {
            [SymbolKey::Function(function)] if !matches!(&*call.func, Expr::Name(name) if !known_value::is_only(session, file, called_in, name, function)) => vec![function],
            _ => vec![],
        },
    };
    checks.retain(|function| session.st()[*function].returned_check.is_some());
    // the evaluation above drops the methods of an object it does not know: `(tool if x else other)._uses_x()`
    if checks.is_empty() || matches!(&*call.func, Expr::Attribute(method) if !known_value::is_attribute_of_known(session, file, called_in, method)) {
        return None;
    }
    let mut heirs = None;
    let mut running = vec![];
    for function in checks {
        let defined_in = session.st().get_file(function.into())?;
        session.st_mut().add_dependency(file, defined_in, BuildSteps::VALIDATION, BuildSteps::ARCH);
        // another function under this name: `global uses_x`, a decorator that replaces the class
        let owner = session.st().parent(function)?;
        if known_value::is_bound_at_run_time(session, defined_in, owner, &session.st()[function].name)
            || matches!(&*call.func, Expr::Name(name) if known_value::is_name_bound_at_run_time(session, called_in, name))
            || matches!(owner, SymbolKey::Class(owner) if session.st()[owner].has_decorators)
        {
            continue;
        }
        let overriding = match session.sync_odoo.check_methods.known(session.st(), function) {
            Some(overriding) => overriding,
            None => {
                let heirs = heirs.get_or_insert_with(|| Heirs::new(session));
                Overriding::of(session, function, heirs)
            },
        };
        session.sync_odoo.check_methods.methods.entry(function)
            .or_insert_with(|| CheckMethod { overriding: overriding.clone(), users: WeakSet::new() })
            .users.insert(file);
        if !overriding.is_overridden {
            running.push((function, overriding));
        }
    }
    // of the methods that an object has, the one that no class overrides runs
    let [(function, overriding)] = &running[..] else {
        return None;
    };
    // by a module that is not loaded: it is loaded, and this file validated again
    if let Some(SymbolKey::Class(owner)) = session.st().parent(*function) {
        let name = session.st()[*function].name.clone();
        for model in &overriding.models {
            SyncOdoo::defer_to_unloaded(session, Unloaded::Override { model, name: &name }, file, BuildSteps::ARCH_EVAL);
        }
        if session.st()[owner]._model.is_none()
            && let Some(module) = session.st().find_module(*function).map(|module| session.st()[module].dir_name.clone())
        {
            SyncOdoo::defer_to_unloaded(session, Unloaded::Subclass { module: &module, name: &name }, file, BuildSteps::ARCH_EVAL);
        }
    }
    session.st()[*function].returned_check.as_deref().cloned()
}

/// The methods `name` that every one of `objects`, read in the file `called_in`, has, its own or inherited: whichever
/// runs there. Without those of a class that defines it twice (`if x: def ... else: def ...`).
fn methods_of_all(session: &SessionInfo, called_in: SourceFileKey, objects: &[ClassKey], name: &str) -> Vec<FunctionKey> {
    let module = session.st().find_module(called_in);
    let mut inherited = objects.iter().map(|object| above(session, model_of(session, *object).into_iter().collect(), vec![*object], module));
    let mut classes = inherited.next().unwrap_or_default();
    classes.retain(|_, is_seen| *is_seen);
    for other in inherited {
        classes.retain(|class, _| other.get(class).is_some_and(|is_seen| *is_seen));
    }
    classes.into_keys().filter_map(|class| match session.st().get_symbol(SymbolKey::Class(class), (&[] as &[&str], &[name]), u32::MAX)[..] {
        [SymbolKey::Function(function)] => Some(function),
        _ => None,
    }).collect()
}

/// `classes` with those they inherit by Python, and the classes that the registry gives `models`: of these models and of
/// their parents. With whether the module `from` sees each; what a class it does not see inherits is left out, as the
/// module of this one may not be installed.
fn above(session: &SessionInfo, mut models: Vec<OYarn>, mut classes: Vec<ClassKey>, from: Option<ModuleKey>) -> HashMap<ClassKey, bool> {
    let mut found: HashMap<ClassKey, bool> = HashMap::default();
    let mut seen_models: HashSet<OYarn> = HashSet::default();
    loop {
        while let Some(class) = classes.pop() {
            if found.insert(class, true) != Some(true) {
                classes.extend(bases_of(session, class));
            }
        }
        let Some(name) = models.pop() else {
            return found;
        };
        let Some(model) = session.model_mgr().get_model(&name).filter(|_| seen_models.insert(name)) else {
            continue;
        };
        for (class, is_seen) in model.classes_seen_from(session.st(), from) {
            if is_seen {
                classes.push(class);
                models.extend(session.st()[class]._model.iter().flat_map(|model| &model.inherit).cloned());
            } else {
                found.entry(class).or_insert(false);
            }
        }
    }
}

fn model_of(session: &SessionInfo, class: ClassKey) -> Option<OYarn> {
    session.st()[class]._model.as_ref().map(|model| model.name.clone())
}

/// What links the loaded classes to those that inherit them, read once for several methods: few of the thousands of
/// classes have something to do with the class of a method, and each edit asks again.
struct Heirs {
    of_model: HashMap<OYarn, Vec<ClassKey>>,
    /// By each name in their `_inherit`.
    by_parent: HashMap<OYarn, Vec<ClassKey>>,
    by_base: HashMap<ClassKey, Vec<ClassKey>>,
}

impl Heirs {
    fn new(session: &SessionInfo) -> Self {
        let mut heirs = Heirs { of_model: HashMap::default(), by_parent: HashMap::default(), by_base: HashMap::default() };
        for class in session.st().iter_all_classes() {
            for base in bases_of(session, class) {
                heirs.by_base.entry(base).or_default().push(class);
            }
            if let Some(model) = &session.st()[class]._model {
                heirs.of_model.entry(model.name.clone()).or_default().push(class);
                for parent in &model.inherit {
                    heirs.by_parent.entry(parent.clone()).or_default().push(class);
                }
            }
        }
        heirs
    }

    /// `classes` with every class that is of the model of one, or inherits it or its model, through any class of the
    /// models between.
    fn of(&self, session: &SessionInfo, classes: Vec<ClassKey>) -> HashSet<ClassKey> {
        let mut seen = HashSet::from_iter(classes.iter().copied());
        let mut queue = classes;
        let mut seen_models: HashSet<OYarn> = HashSet::default();
        while let Some(class) = queue.pop() {
            let model = model_of(session, class).filter(|model| seen_models.insert(model.clone()));
            let linked = [self.by_base.get(&class), model.as_ref().and_then(|model| self.of_model.get(model)), model.as_ref().and_then(|model| self.by_parent.get(model))];
            queue.extend(linked.into_iter().flatten().flatten().filter(|class| seen.insert(**class)));
        }
        seen
    }
}

/// What may give a method another definition.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Overriding {
    /// Whether another loaded class does: one of the same model, of any module, a class or a model that inherits its
    /// class, or a parent that one of these puts first ([`is_put_first`]). Also one that is assigned:
    /// `self._uses_x = ...`, `Model._uses_x = ...`, `helpers.uses_x = ...`.
    is_overridden: bool,
    /// The models that a module which is not loaded may do it in: that of its class, and those that have this class by
    /// Python bases. (Nothing to look for in a method that is overridden.)
    models: Vec<OYarn>,
}

impl Overriding {
    fn of(session: &SessionInfo, function: FunctionKey, heirs: &Heirs) -> Self {
        let name = &session.st()[function].name;
        let owner = session.st().parent(function);
        if owner.is_some_and(|owner| !session.st().get_ext_symbol(owner, name).is_empty()) {
            return Overriding { is_overridden: true, models: vec![] };
        }
        let Some(SymbolKey::Class(owner)) = owner else {
            return Overriding { is_overridden: false, models: vec![] };
        };
        let related = heirs.of(session, vec![owner]);
        if related.iter().any(|class| *class != owner && declares(session.st(), *class, name)) || is_put_first(session, owner, name, heirs, &related) {
            return Overriding { is_overridden: true, models: vec![] };
        }
        let mut models: Vec<OYarn> = related.iter()
            .filter(|class| **class == owner || bases_of(session, **class).iter().any(|base| related.contains(base)))
            .filter_map(|class| model_of(session, *class))
            .collect();
        models.sort();
        models.dedup();
        Overriding { is_overridden: false, models }
    }
}

/// Whether `class` defines `name` itself, or is assigned it from outside.
fn declares(st: &SymbolTable, class: ClassKey, name: &str) -> bool {
    !st.get_symbol(SymbolKey::Class(class), (&[] as &[&str], &[name]), u32::MAX).is_empty()
        || !st.get_ext_symbol(SymbolKey::Class(class), name).is_empty()
}

/// Whether a class that inherits `owner`, or is of a model that does (one of `related`), looks for the member `name` in
/// another class that declares it first, or in a parent that is not known and may have it, because of the order of its
/// parents: `_inherit = ['a.mixin', 'the.model']`, `class Sub(Mixin, Owner)`. Each class is looked at alone: where another
/// one makes Odoo look in `owner` first all the same, this is still true, and the method is no check.
fn is_put_first(session: &SessionInfo, owner: ClassKey, name: &str, heirs: &Heirs, related: &HashSet<ClassKey>) -> bool {
    let own_bases = bases_of(session, owner);
    let mut unknown_models: HashMap<OYarn, bool> = HashMap::default();
    // what inherits something unknown may have the member of it
    let mut is_unsure = |class: ClassKey| {
        let mut unsure = session.st()[class].unsure_base_at.is_some();
        for name in parent_models(session, class) {
            unsure |= *unknown_models.entry(name).or_insert_with_key(|name| is_unknown_model(session, name));
        }
        unsure
    };
    // most classes have one parent, and a base that `owner` has too (`models.Model`), which comes after it
    let has_own_base = |class: ClassKey| session.st()[class].bases.first()
        .is_none_or(|base| base.upgrade(session.st()).is_some_and(|base| own_bases.contains(&base)));
    let classes: Vec<ClassKey> = related.iter().copied()
        .filter(|class| *class != owner && (is_unsure(*class) || parent_models(session, *class).len() > 1 || !has_own_base(*class)))
        .collect();
    if classes.is_empty() {
        return false;
    }
    let mut declaring: Vec<ClassKey> = session.st().iter_all_classes()
        .filter(|class| *class != owner && (declares(session.st(), *class, name) || is_unsure(*class)))
        .collect();
    let is_unknown = |name: &OYarn| unknown_models.get(name).is_some_and(|unknown| *unknown);
    // what `owner` inherits itself comes after it, wherever another class puts it (and `base` after every model)
    let model = model_of(session, owner);
    let own_models: Vec<OYarn> = session.st()[owner]._model.iter().flat_map(|model| &model.inherit).filter(|name| Some(*name) != model.as_ref()).cloned().collect();
    let module = session.st().find_module(owner);
    let own = above(session, own_models.clone(), own_bases, module);
    declaring.retain(|class| !own.contains_key(class));
    let own_python = above(session, vec![], vec![owner], module);
    let others = heirs.of(session, declaring);
    let has_owner = |parent: &[ClassKey]| parent.iter().any(|class| related.contains(class));
    // whether a parent gives the member of another class, and not that of `owner`
    let gives_another = |parent: &[ClassKey]| !has_owner(parent) && parent.iter().any(|class| others.contains(class));
    let classes_of = |model: &OYarn| heirs.of_model.get(model).map_or(&[] as &[ClassKey], Vec::as_slice);
    classes.into_iter().any(|class| {
        let mut before = parent_models(session, class);
        before.truncate(before.iter().rposition(|parent| has_owner(classes_of(parent))).unwrap_or_default());
        // what is named after the model of this class goes to the end, after the parents that the other classes of this
        // model name: `_name = 'the.kid'`, `_inherit = ['the.kid', 'the.model']`
        if let Some(extended) = model_of(session, class).filter(|model| before.contains(model)) {
            before.extend(classes_of(&extended).iter().filter(|other| **other != class)
                .flat_map(|other| parent_models(session, *other)).filter(|parent| *parent != extended));
        }
        if before.iter().any(|parent| (is_unknown(parent) && !own_models.contains(parent)) || gives_another(classes_of(parent))) {
            return true;
        }
        let bases = bases_of(session, class);
        let last = bases.iter().rposition(|base| related.contains(base))
            // a class of a model: the registry puts `owner` after its bases, but before the first they share (`models.Model`)
            .or_else(|| bases.iter().position(|base| own_python.contains_key(base)))
            .unwrap_or(bases.len());
        session.st()[class].unsure_base_at.is_some_and(|unsure| unsure <= last) || bases[..last].iter().any(|base| gives_another(&[*base]))
    })
}

/// Whether no module the server knows declares the model `name`, loaded or not: one outside the addons paths.
fn is_unknown_model(session: &SessionInfo, name: &str) -> bool {
    session.model_mgr().get_model(name).is_none_or(|model| model.get_main_symbols(session, None).next().is_none())
        && session.sync_odoo.module_index.as_ref().is_none_or(|index| index.modules_declaring_model(name).is_empty())
}

/// The names in the `_inherit` of `class`, in order, without the `base` that ends each.
fn parent_models(session: &SessionInfo, class: ClassKey) -> Vec<OYarn> {
    session.st()[class]._model.iter().flat_map(|model| &model.inherit).filter(|name| *name != "base").cloned().collect()
}

fn bases_of(session: &SessionInfo, class: ClassKey) -> Vec<ClassKey> {
    session.st()[class].bases.iter().filter_map(|base| base.upgrade(session.st())).collect()
}

/// The methods followed as a check, with the files whose conditions call them. Nothing else links such a file to a class
/// that starts to override the method, or to inherit its class: it may be of a module outside the dependencies.
#[derive(Debug, Default, Clone)]
pub struct CheckMethods {
    /// `SymbolTable::member_index_drops` when the answers were last looked at.
    seen: u64,
    methods: HashMap<FunctionKey, CheckMethod>,
}

#[derive(Debug, Clone)]
struct CheckMethod {
    /// As its users were told.
    overriding: Overriding,
    users: WeakSet<SourceFileKey>,
}

impl CheckMethods {
    /// What was told, when no class was built since.
    fn known(&self, st: &SymbolTable, function: FunctionKey) -> Option<Overriding> {
        self.methods.get(&function).filter(|_| self.seen == st.member_index_drops).map(|method| method.overriding.clone())
    }

    /// Validates again the files that call a method which is overridden now, or not anymore, or which another model has
    /// now. Whether there are some. To ask once the classes are built, before the validations.
    pub fn revalidate_users(session: &mut SessionInfo) -> bool {
        let built = session.st().member_index_drops;
        if session.sync_odoo.check_methods.methods.is_empty() || session.sync_odoo.check_methods.seen == built {
            return false;
        }
        let heirs = Heirs::new(session);
        let mut methods = std::mem::take(&mut session.sync_odoo.check_methods.methods);
        let mut users = vec![];
        methods.retain(|function, method| {
            // of a file built again: its users are validated again, and ask for the new one
            if !session.st().is_key_valid(*function) {
                return false;
            }
            let overriding = Overriding::of(session, *function, &heirs);
            if overriding != method.overriding {
                method.overriding = overriding;
                users.extend(method.users.iter_valid(session.st()));
            }
            true
        });
        session.sync_odoo.check_methods = CheckMethods { seen: built, methods };
        Self::revalidate(session, users)
    }

    /// The same for the methods that a module which is not loaded may override now: its files changed on disk.
    pub fn revalidate_users_of_unloaded(session: &mut SessionInfo) {
        // it may declare a model that was unknown, with no class built
        session.sync_odoo.check_methods.seen = u64::MAX;
        let users = session.sync_odoo.check_methods.methods.values().flat_map(|method| method.users.iter_valid(session.st())).collect();
        Self::revalidate(session, users);
    }

    fn revalidate(session: &mut SessionInfo, users: Vec<SourceFileKey>) -> bool {
        for file in &users {
            SymbolTable::invalidate(session, *file, BuildSteps::VALIDATION);
        }
        !users.is_empty()
    }
}

/// The calls of the helpers of the tests of a module, for one check.
struct HelperCalls {
    from_module: ModuleKey,
    failure: Failure,
    /// The Python files of its tests, read at the first helper, each parsed once and only when it names a helper.
    files: Option<Vec<TestFile>>,
    /// Whether every call of a helper is guarded; `None` while it is looked at (a helper that calls itself).
    known: HashMap<String, Option<bool>>,
}

struct TestFile {
    path: String,
    text: String,
    parsed: Option<Rc<Parsed<ModModule>>>,
}

/// The direct check at `offset`, else interprocedural: inside a helper method of the tests of a module, when every call
/// of the helper is guarded (a `skipTest`/`ensure_installed` or a check before the call).
fn guarded_in_ast(proof: &Proof, callers: &mut HelperCalls, calls: &CheckCalls, in_tests: bool, stmts: &[Stmt], offset: TextSize) -> bool {
    let guards = Guards { proof, in_tests, failure: callers.failure, assigned: RefCell::new(vec![]), calls: Some((calls, None)) };
    if fact_at(&guards, stmts, offset, false) {
        return true;
    }
    in_tests
        && enclosing_function_name(stmts, offset)
            .is_some_and(|helper| helper_is_guarded(proof, callers, calls, &helper).unwrap_or(false))
}

/// Whether `helper` is called, and only where the check holds. `None` inside itself: that call says nothing.
fn helper_is_guarded(proof: &Proof, callers: &mut HelperCalls, check_calls: &CheckCalls, helper: &str) -> Option<bool> {
    if let Some(known) = callers.known.get(helper) {
        return *known;
    }
    callers.known.insert(helper.to_string(), None);
    let count = callers.test_files(proof.session).len();
    let mut calls = 0usize;
    let mut guarded = true;
    let mut recursive = false;
    'files: for index in 0..count {
        let file = &mut callers.test_files(proof.session)[index];
        if !file.text.contains(helper) {
            continue;
        }
        let parsed = file
            .parsed
            .get_or_insert_with(|| Rc::new(ruff_python_parser::parse_unchecked_source(&file.text, PySourceType::Python)))
            .clone();
        let stmts: &[Stmt] = parsed.suite().as_ref();
        let mut finder = CallFinder { name: helper, calls: vec![] };
        visitor::walk_body(&mut finder, stmts);
        for call in finder.calls {
            let offset = call.range().start();
            let guards = Guards { proof, in_tests: true, failure: callers.failure, assigned: RefCell::new(vec![]), calls: Some((check_calls, Some(index))) };
            let holds = fact_at(&guards, stmts, offset, false).then_some(true).or_else(|| {
                enclosing_function_name(stmts, offset).map_or(Some(false), |caller| helper_is_guarded(proof, callers, check_calls, &caller))
            });
            match holds {
                Some(true) => calls += 1,
                Some(false) => {
                    guarded = false;
                    break 'files;
                }
                None => recursive = true,
            }
        }
    }
    if guarded && calls == 0 && recursive {
        // called only by the helpers being looked at: they decide
        callers.known.remove(helper);
        return None;
    }
    let result = guarded && calls > 0;
    callers.known.insert(helper.to_string(), Some(result));
    Some(result)
}

impl HelperCalls {
    fn test_files(&mut self, session: &SessionInfo) -> &mut Vec<TestFile> {
        self.files.get_or_insert_with(|| {
            let tests_dir = Path::new(&session.st()[self.from_module].path).join("tests");
            if !tests_dir.is_dir() {
                return vec![];
            }
            crate::core::module_index::python_files(&tests_dir)
                .into_iter()
                .filter_map(|path| {
                    let path = path.to_string_lossy().to_string();
                    let text = session
                        .file_mgr()
                        .get_file_info(&path)
                        .and_then(|info| session.file_mgr()[info].text_document().map(|document| document.contents().to_string()))
                        .or_else(|| crate::utils::read_source(&path).ok())?;
                    Some(TestFile { path, text, parsed: None })
                })
                .collect()
        })
    }
}

/// The name of the function whose body contains `offset`.
fn enclosing_function_name(stmts: &[Stmt], offset: TextSize) -> Option<String> {
    for stmt in stmts {
        if !stmt.range().contains_inclusive(offset) {
            continue;
        }
        match stmt {
            Stmt::FunctionDef(f) => return Some(f.name.to_string()),
            Stmt::ClassDef(c) => return enclosing_function_name(&c.body, offset),
            Stmt::If(i) => {
                if let Some(found) = enclosing_function_name(&i.body, offset) {
                    return Some(found);
                }
                if let Some(found) = i.elif_else_clauses.iter().find_map(|clause| enclosing_function_name(&clause.body, offset)) {
                    return Some(found);
                }
            },
            Stmt::For(f) => return enclosing_function_name(&f.body, offset).or_else(|| enclosing_function_name(&f.orelse, offset)),
            Stmt::While(w) => return enclosing_function_name(&w.body, offset).or_else(|| enclosing_function_name(&w.orelse, offset)),
            Stmt::With(w) => return enclosing_function_name(&w.body, offset),
            Stmt::Try(t) => {
                return enclosing_function_name(&t.body, offset)
                    .or_else(|| t.handlers.iter().filter_map(|handler| handler.as_except_handler()).find_map(|handler| enclosing_function_name(&handler.body, offset)))
                    .or_else(|| enclosing_function_name(&t.orelse, offset))
                    .or_else(|| enclosing_function_name(&t.finalbody, offset));
            },
            Stmt::Match(m) => {
                return m.cases.iter().find_map(|case| enclosing_function_name(&case.body, offset));
            },
            _ => {},
        }
    }
    None
}

struct CallFinder<'a> {
    name: &'a str,
    calls: Vec<ExprCall>,
}

impl<'x> Visitor<'x> for CallFinder<'_> {
    fn visit_expr(&mut self, expr: &'x Expr) {
        if let Expr::Call(call) = expr {
            let matches = match &*call.func {
                Expr::Name(name) => name.id == self.name,
                Expr::Attribute(attribute) => attribute.attr.id == self.name,
                _ => false,
            };
            if matches {
                self.calls.push(call.clone());
            }
        }
        visitor::walk_expr(self, expr);
    }
}

/// What proves that `optional` is installed.
struct Proof<'s, 'a> {
    session: &'s SessionInfo<'a>,
    /// The module of the code: the check is made where it is installed.
    own: &'s str,
    optional: &'s str,
    subject: &'s str,
    cache: RefCell<HashMap<String, bool>>,
    /// A check of what the server knows nowhere (a module or a model of Enterprise, outside the addons paths):
    /// see `is_guarded_by_unknown`.
    unknown: bool,
}

impl Proof<'_, '_> {
    /// Whether `module`, installed where the code runs (with the module of the code), installs
    /// `optional`: from the manifests of the loaded modules, else from the module index. False for
    /// a module the server does not know.
    fn installs(&self, module: &str) -> bool {
        if module == self.optional {
            return true;
        }
        if let Some(cached) = self.cache.borrow().get(module) {
            return *cached;
        }
        let st = self.session.st();
        let installs = if self.session.sync_odoo.modules.get(module).and_then(|m| m.upgrade(st)).is_some() {
            ModuleSymbol::installed_with_all(st, &[crate::oyarn!("{}", self.own), crate::oyarn!("{}", module)])
                .contains(&crate::oyarn!("{}", self.optional))
        } else {
            self.session.sync_odoo.module_index.as_ref().is_some_and(|index| {
                index.get(module).is_some()
                    && index.install_closure([self.own, module], self.session.sync_odoo.version >= (18, 0)).contains(self.optional)
            })
        };
        self.cache.borrow_mut().insert(module.to_string(), installs);
        installs
    }

    /// A name of module the server knows nowhere (not loaded, not in the module index).
    fn unknown_module(&self, name: &str) -> bool {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') && !self.is_module(name)
    }

    /// A name of field or method no model of any module declares (`deferred_start_date` without Enterprise).
    fn unknown_member(&self, name: &str) -> bool {
        !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') && self.modules_of_member(name).is_empty()
    }

    /// A name of model no module declares, loaded or in the module index (`google.drive.config`).
    fn unknown_model(&self, name: &str) -> bool {
        name.contains('.')
            && name.split('.').all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
            && self.modules_of_model(name).is_empty()
    }

    fn is_module(&self, name: &str) -> bool {
        self.session.sync_odoo.modules.contains_key(name)
            || self.session.sync_odoo.module_index.as_ref().is_some_and(|index| index.get(name).is_some())
    }

    /// The modules that declare the model `name` (its `_name`), loaded or from the index.
    fn modules_of_model(&self, name: &str) -> Vec<String> {
        let mut modules: Vec<String> = vec![];
        if let Some(model) = self.session.sync_odoo.model_mgr.get_model(name) {
            for symbol in model.get_main_symbols(self.session, None) {
                if let Some(module) = self.session.st().find_module(SymbolKey::from(symbol)) {
                    modules.push(self.session.st()[module].dir_name.to_string());
                }
            }
        }
        if let Some(index) = self.session.sync_odoo.module_index.as_ref() {
            modules.extend(index.modules_declaring_model(name).iter().cloned());
        }
        modules
    }

    /// The modules whose model classes declare a member `name`.
    fn modules_of_member(&self, name: &str) -> Vec<String> {
        let st = self.session.st();
        st.iter_all_classes()
            .filter(|class| st[*class]._model.is_some())
            .filter(|class| !st.get_symbol(SymbolKey::Class(*class), (&[] as &[&str], &[name]), u32::MAX).is_empty())
            .filter_map(|class| st.find_module(SymbolKey::Class(class)))
            .map(|module| st[module].dir_name.to_string())
            .collect()
    }

    /// Whether a string of a check proves that `optional` is installed; `base.module_<name>` only
    /// with the state of the module (`with_state`).
    fn proves(&self, text: &str, with_state: bool) -> bool {
        // any word could name a module known nowhere: only the operand of a lookup does (`checks_unknown_module`)
        if self.unknown || MODULE_STATES.contains(&text) {
            return false;
        }
        if text == self.subject || text == self.optional {
            return true;
        }
        if let Some(module) = text.strip_prefix("base.module_") {
            return with_state && self.installs(module);
        }
        if self.is_module(text) {
            return self.installs(text);
        }
        // an XML id of a module
        if let Some((module, _)) = text.split_once('.')
            && self.is_module(module)
            && self.installs(module)
        {
            return true;
        }
        // a model or a member that only modules installing it declare
        let all_install = |modules: Vec<String>| !modules.is_empty() && modules.iter().all(|m| self.installs(m));
        if text.contains('.') {
            all_install(self.modules_of_model(text))
        } else {
            text.chars().all(|c| c.is_alphanumeric() || c == '_') && all_install(self.modules_of_member(text))
        }
    }
}

/// The operand that `test` compares with `True` or `False` (`x is True`, `False != x`), and its value when `test` holds.
fn compared_with_bool(test: &Expr) -> Option<(&Expr, bool)> {
    let Expr::Compare(c) = test else {
        return None;
    };
    let same = match &*c.ops {
        [CmpOp::Eq | CmpOp::Is] => true,
        [CmpOp::NotEq | CmpOp::IsNot] => false,
        _ => return None,
    };
    match (c.first_operand(), &c.comparators()[0]) {
        (other, Expr::BooleanLiteral(b)) | (Expr::BooleanLiteral(b), other) => Some((other, b.value == same)),
        _ => None,
    }
}

/// `self.env`, `cls.env`, `record.env`, `env`.
pub(crate) fn is_env(expr: &Expr) -> bool {
    match expr {
        Expr::Attribute(a) => a.attr.id == "env",
        Expr::Name(n) => n.id == "env",
        _ => false,
    }
}

/// The record of a module: `env['ir.module.module']._get('x')` (also `search`, `search_count`,
/// `search_read`, `browse`) or `env.ref('base.module_x')`.
fn is_module_lookup(call: &ExprCall) -> bool {
    let Expr::Attribute(attribute) = &*call.func else {
        return false;
    };
    match attribute.attr.id.as_str() {
        "_get" | "search" | "search_count" | "search_read" | "browse" => matches!(
            &*attribute.value,
            Expr::Subscript(s) if is_env(&s.value) && matches!(&*s.slice, Expr::StringLiteral(m) if m.value.to_str() == "ir.module.module")
        ),
        "ref" => matches!(call.arguments.args.first(), Some(Expr::StringLiteral(s)) if s.value.to_str().starts_with("base.module_")),
        _ => false,
    }
}

/// The module states a comparison or a domain compares with.
fn states_in(expr: &Expr) -> Vec<String> {
    struct States(Vec<String>);
    impl<'x> Visitor<'x> for States {
        fn visit_expr(&mut self, expr: &'x Expr) {
            if let Expr::StringLiteral(s) = expr
                && MODULE_STATES.contains(&s.value.to_str())
            {
                self.0.push(s.value.to_str().to_string());
            }
            visitor::walk_expr(self, expr);
        }
    }
    let mut states = States(vec![]);
    states.visit_expr(expr);
    states.0
}

/// Whether `states` all mean installed (`Some(true)`), none does (`Some(false)`), or both (`None`).
fn installed_states(states: &[String]) -> Option<bool> {
    let installed = states.iter().filter(|s| INSTALLED_STATES.contains(&s.as_str())).count();
    if installed == states.len() {
        Some(true)
    } else if installed == 0 {
        Some(false)
    } else {
        None
    }
}

struct Guards<'p, 's, 'a> {
    proof: &'p Proof<'s, 'a>,
    in_tests: bool,
    failure: Failure,
    /// The simple assignments met before the code (`name = value`), for the conditions on a
    /// variable.
    assigned: RefCell<Vec<(String, Expr)>>,
    /// What the calls return, and the file read. `None` in a check that a call returns: its own calls are not followed.
    calls: Option<(&'p CheckCalls, ReadIn)>,
}

/// Whether the module is installed where the code runs.
impl FlowCheck for Guards<'_, '_, '_> {
    type Fact = bool;

    fn implies(&self, test: &Expr, holds: bool) -> bool {
        self.implies_at(test, holds, 0)
    }

    fn both(&self, one: bool, other: bool) -> bool {
        one || other
    }

    fn met(&self, stmt: &Stmt, contains: bool) {
        if let Stmt::Assign(assign) = stmt
            && let [Expr::Name(target)] = assign.targets.as_slice()
            && !contains
        {
            self.assigned.borrow_mut().push((target.id.to_string(), (*assign.value).clone()));
        }
    }

    fn enters(&self, stmt: &Stmt, offset: TextSize, installed: &mut bool) {
        *installed |= match stmt {
            Stmt::FunctionDef(f) => self.skip_decorated(&f.decorator_list),
            Stmt::ClassDef(c) => self.skip_decorated(&c.decorator_list) || self.skips_in_setup(&c.body),
            Stmt::Try(t) => self.in_tests
                && t.handlers.iter().any(|handler| catches(handler, Some(self.failure)))
                && t.body.iter().any(|stmt| stmt.range().contains_inclusive(offset)),
            _ => false,
        };
    }

    fn after(&self, stmt: &Stmt, installed: &mut bool) {
        *installed |= self.stops_unless_installed(stmt);
    }
}

impl Guards<'_, '_, '_> {
    /// A statement after which the code only runs when the optional module is installed: an `if`
    /// on a check (false) that returns, raises or continues, or that installs the module at once, an `assert` of a check;
    /// in the tests also one that skips, a skip, `ensure_installed` of a module that installs it, a
    /// `try` whose body fails without it and whose `except` catches that and skips.
    fn stops_unless_installed(&self, stmt: &Stmt) -> bool {
        match stmt {
            Stmt::If(i) => {
                let stops = |body: &[Stmt]| leaves(body) || body.last().is_some_and(|last| self.in_tests && is_skip(last))
                    || (i.elif_else_clauses.is_empty() && self.installs_at_once(body));
                test_after(i, stops).is_some_and(|holds| self.implies(&i.test, holds))
            },
            Stmt::Assert(assert) => self.implies(&assert.test, true),
            Stmt::Expr(e) if self.in_tests => match &*e.value {
                Expr::Call(call) => match &*call.func {
                    Expr::Attribute(a) if a.attr.id == "skipTest" => true,
                    Expr::Attribute(a) if a.attr.id == "ensure_installed" => {
                        call.arguments.args.iter().any(|arg| matches!(arg, Expr::StringLiteral(s) if
                            if self.proof.unknown { self.proof.unknown_module(s.value.to_str()) } else { self.proof.proves(s.value.to_str(), false) }))
                    },
                    _ => false,
                },
                _ => false,
            },
            Stmt::Raise(_) if self.in_tests => is_skip(stmt),
            Stmt::Try(t) if self.in_tests => {
                let failures = self.failures_without_module(&t.body);
                t.handlers
                    .iter()
                    .filter(|h| h.as_except_handler().is_some_and(|h| h.body.iter().any(is_skip)))
                    .any(|h| failures.iter().any(|f| catches(h, *f)))
            },
            _ => false,
        }
    }

    /// `<module record>.button_immediate_install()`, `<registry>._install_modules(['module'])`: the module is
    /// installed after it.
    fn installs_at_once(&self, body: &[Stmt]) -> bool {
        body.iter().any(|stmt| match stmt {
            Stmt::Expr(e) => matches!(
                &*e.value,
                Expr::Call(call) if matches!(&*call.func, Expr::Attribute(a) if a.attr.id == "button_immediate_install" && self.mentions(&a.value, true, 0))
                    || matches!(&*call.func, Expr::Attribute(a) if a.attr.id == "_install_modules"
                        && call.arguments.args.iter().any(|arg| if self.proof.unknown {
                            self.strings(arg, 0).iter().any(|module| self.proof.unknown_module(module))
                        } else {
                            self.mentions(arg, false, 0)
                        }))
            ),
            _ => false,
        })
    }

    /// What the statements raise without the module, for each string in them that proves it
    /// installed: `env.ref('module.id')` a `ValueError`, `env['model']` or `model._fields['name']` a
    /// `KeyError`, anything else something (`None`). The record of a module is there without it
    /// being installed.
    fn failures_without_module(&self, stmts: &[Stmt]) -> Vec<Option<Failure>> {
        struct Failures<'g, 'p, 's, 'a> {
            guards: &'g Guards<'p, 's, 'a>,
            context: Vec<Option<Failure>>,
            found: Vec<Option<Failure>>,
        }
        impl<'x> Visitor<'x> for Failures<'_, '_, '_, '_> {
            fn visit_expr(&mut self, expr: &'x Expr) {
                match expr {
                    Expr::StringLiteral(s) => {
                        if self.guards.proof.proves(s.value.to_str(), false) {
                            self.found.push(self.context.last().copied().flatten());
                        }
                    },
                    Expr::Call(call) if is_module_lookup(call) => {},
                    Expr::Call(call) if matches!(&*call.func, Expr::Attribute(a) if a.attr.id == "ref") => {
                        let raises = !call.arguments.keywords.iter().any(|k| k.arg.as_ref().is_some_and(|a| a.id == "raise_if_not_found"));
                        self.visit_expr(&call.func);
                        self.context.push(if raises { Some(Failure::ValueError) } else { None });
                        for arg in call.arguments.args.iter() {
                            self.visit_expr(arg);
                        }
                        self.context.pop();
                    },
                    Expr::Subscript(s) => {
                        self.visit_expr(&s.value);
                        self.context.push(Some(Failure::KeyError));
                        self.visit_expr(&s.slice);
                        self.context.pop();
                    },
                    _ => visitor::walk_expr(self, expr),
                }
            }
        }
        let mut failures = Failures { guards: self, context: vec![], found: vec![] };
        for stmt in stmts {
            failures.visit_stmt(stmt);
        }
        failures.found
    }

    /// `skip(...)` (always), `skipUnless(<check>)`, `skipIf(<check that is false>)`,
    /// `skipUnless(False)`, `skipIf(True)` (always).
    fn skip_decorated(&self, decorators: &[Decorator]) -> bool {
        self.in_tests && decorators.iter().any(|d| {
            let (callee, args) = match &d.expression {
                Expr::Call(call) => (&*call.func, Some(&call.arguments)),
                other => (other, None),
            };
            let name = match callee {
                Expr::Name(n) => n.id.as_str(),
                Expr::Attribute(a) => a.attr.id.as_str(),
                _ => return false,
            };
            let condition = args.and_then(|a| a.args.first());
            match name {
                "skip" => true,
                "skipUnless" => condition.is_some_and(|c| matches!(c, Expr::BooleanLiteral(b) if !b.value) || self.implies(c, true)),
                "skipIf" => condition.is_some_and(|c| matches!(c, Expr::BooleanLiteral(b) if b.value) || self.implies(c, false)),
                _ => false,
            }
        })
    }

    /// `setUp`/`setUpClass` that skip the tests of the class unless the module is installed.
    fn skips_in_setup(&self, body: &[Stmt]) -> bool {
        self.in_tests && body.iter().any(|stmt| match stmt {
            Stmt::FunctionDef(f) if f.name.id == "setUp" || f.name.id == "setUpClass" => {
                let saved = self.assigned.borrow().len();
                let mut skips = false;
                for s in f.body.iter() {
                    if let Stmt::Assign(assign) = s
                        && let [Expr::Name(target)] = assign.targets.as_slice()
                    {
                        self.assigned.borrow_mut().push((target.id.to_string(), (*assign.value).clone()));
                    }
                    skips |= self.stops_unless_installed(s);
                }
                self.assigned.borrow_mut().truncate(saved);
                skips
            },
            _ => false,
        })
    }

    fn assigned_value(&self, name: &str) -> Option<Expr> {
        self.assigned.borrow().iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.clone())
    }

    /// Whether the module is installed when `test` is `holds` (true: the condition holds, false:
    /// it does not).
    fn implies_at(&self, test: &Expr, holds: bool, depth: u32) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        // `self._uses_x() is True`, `(not <check>) == False`
        if let Some((condition, value)) = compared_with_bool(test)
            && self.is_bool(condition, depth)
        {
            return self.implies_at(condition, holds == value, depth);
        }
        match test {
            Expr::BoolOp(b) => {
                // `a and b` holds: both hold, one is enough; it does not: one of them does not, all are needed
                if (b.op == BoolOp::And) == holds {
                    b.values.iter().any(|v| self.implies_at(v, holds, depth))
                } else {
                    !b.values.is_empty() && b.values.iter().all(|v| self.implies_at(v, holds, depth))
                }
            },
            Expr::UnaryOp(u) if u.op == UnaryOp::Not => self.implies_at(&u.operand, !holds, depth),
            Expr::Named(n) => self.implies_at(&n.value, holds, depth),
            Expr::Name(n) => self.assigned_value(n.id.as_str()).is_some_and(|value| self.implies_at(&value, holds, depth + 1)),
            // `'x.y' in self.env` of a model known nowhere
            Expr::Compare(c) if self.proof.unknown && c.ops.len() == 1 && matches!(c.ops[0], CmpOp::In | CmpOp::NotIn)
                && is_env(&c.comparators()[0])
                && matches!(c.first_operand(), Expr::StringLiteral(model) if self.proof.unknown_model(model.value.to_str())) => {
                holds != matches!(c.ops[0], CmpOp::NotIn)
            },
            // `'x' in records._fields` of a field known nowhere (Enterprise): the module that declares it is installed
            Expr::Compare(c) if self.proof.unknown && c.ops.len() == 1 && matches!(c.ops[0], CmpOp::In | CmpOp::NotIn)
                && matches!(&c.comparators()[0], Expr::Attribute(a) if a.attr.id == "_fields")
                && matches!(c.first_operand(), Expr::StringLiteral(field) if self.proof.unknown_member(field.value.to_str())) => {
                holds != matches!(c.ops[0], CmpOp::NotIn)
            },
            Expr::Compare(c) if c.ops.len() == 1 => {
                let mut negated = matches!(c.ops[0], CmpOp::NotIn | CmpOp::NotEq | CmpOp::IsNot);
                let operands = [c.first_operand(), &c.comparators()[0]];
                // compared with module states: `state != 'installed'`, `state in ('installed', 'to upgrade')`
                let states: Vec<String> = operands
                    .iter()
                    .filter(|o| matches!(o, Expr::StringLiteral(_) | Expr::Tuple(_) | Expr::List(_) | Expr::Set(_)))
                    .flat_map(|o| states_in(o))
                    .collect();
                let with_state = !states.is_empty();
                if with_state {
                    match installed_states(&states) {
                        Some(true) => {},
                        Some(false) => negated = !negated,
                        None => return false,
                    }
                }
                match c.ops[0] {
                    // `x is None`, `x == False`, `search_count(...) == 0`
                    CmpOp::Eq | CmpOp::NotEq | CmpOp::Is | CmpOp::IsNot => {
                        let falsy = |o: &&Expr| match o {
                            Expr::NoneLiteral(_) => true,
                            Expr::BooleanLiteral(b) => !b.value,
                            Expr::NumberLiteral(n) => n.value == Number::Int(Int::ZERO),
                            _ => false,
                        };
                        if operands.iter().any(falsy) {
                            negated = !negated;
                        }
                    },
                    // `search_count(...) > 0`; `< 1` and the like are not followed
                    CmpOp::Lt | CmpOp::LtE => return false,
                    _ => {},
                }
                holds != negated && self.mentions(test, with_state, depth)
            },
            // `bool(<check>)`
            Expr::Call(call) if matches!((&*call.func, &*call.arguments.args), (Expr::Name(f), [_]) if f.id == "bool")
                && self.implies_at(&call.arguments.args[0], holds, depth) => true,
            Expr::Call(call) if self.returned_by(call).is_some_and(|check| {
                // read where it is returned: a name there is not a variable of here
                Guards { proof: self.proof, in_tests: self.in_tests, failure: self.failure, assigned: RefCell::new(vec![]), calls: None }
                    .implies_at(&check, holds, 0)
            }) => true,
            // one of the two is the value: each that can be `holds` proves it, itself or by when it is chosen
            Expr::If(ternary) => {
                let mut proofs = [(&*ternary.body, true), (&*ternary.orelse, false)].into_iter()
                    .filter(|(value, _)| Truthiness::from_expr(value, |_| false).into_bool() != Some(!holds))
                    .map(|(value, chosen)| self.implies_at(value, holds, depth) || self.implies_at(&ternary.test, chosen, depth))
                    .peekable();
                (proofs.peek().is_some() && proofs.all(|proven| proven)) || (holds && self.mentions(test, false, depth))
            },
            other => holds && self.mentions(other, false, depth),
        }
    }

    /// Whether `expr` is told to be a bool: a condition, a call that returns a check, or a variable assigned one before.
    fn is_bool(&self, expr: &Expr, depth: u32) -> bool {
        match expr {
            Expr::Compare(_) => true,
            Expr::UnaryOp(u) => u.op == UnaryOp::Not,
            Expr::Call(call) => self.returned_by(call).is_some(),
            Expr::Name(n) => depth < MAX_DEPTH && self.assigned_value(n.id.as_str()).is_some_and(|value| self.is_bool(&value, depth + 1)),
            _ => false,
        }
    }

    /// The check that `call` returns, asked for when it is not known yet.
    fn returned_by(&self, call: &ExprCall) -> Option<Expr> {
        let (calls, read_in) = self.calls?;
        if !call.arguments.is_empty() || !matches!(&*call.func, Expr::Name(_) | Expr::Attribute(_)) {
            return None;
        }
        let known = calls.known.get(&(read_in, call.range()));
        if known.is_none() {
            calls.asked.borrow_mut().push((read_in, call.clone()));
        }
        known.cloned().flatten()
    }

    /// Whether an expression holds a string that proves the module installed (also through the
    /// variables it uses, as assigned before); the record of a module only with its state
    /// (`with_state`: the expression is compared with an installed state, or the state is in the
    /// domain).
    fn mentions(&self, expr: &Expr, with_state: bool, depth: u32) -> bool {
        struct Check<'g, 'p, 's, 'a> {
            found: bool,
            guards: &'g Guards<'p, 's, 'a>,
            with_state: bool,
            depth: u32,
        }
        if self.proof.unknown {
            return match expr {
                Expr::Compare(c) => self.checks_unknown_module(c.first_operand(), with_state, depth)
                    || c.comparators().iter().any(|operand| self.checks_unknown_module(operand, with_state, depth)),
                _ => self.checks_unknown_module(expr, with_state, depth),
            };
        }
        impl<'x> Visitor<'x> for Check<'_, '_, '_, '_> {
            fn visit_expr(&mut self, expr: &'x Expr) {
                if self.found {
                    return;
                }
                match expr {
                    Expr::StringLiteral(s) => {
                        if self.guards.proof.proves(s.value.to_str(), self.with_state) {
                            self.found = true;
                        }
                    },
                    Expr::Name(name) => {
                        if self.depth < MAX_DEPTH
                            && let Some(value) = self.guards.assigned_value(name.id.as_str())
                        {
                            self.depth += 1;
                            self.visit_expr(&value);
                            self.depth -= 1;
                        }
                    },
                    Expr::Call(call) if is_module_lookup(call) => {
                        let states = states_in(&Expr::Call(call.clone()));
                        let in_domain = !states.is_empty() && installed_states(&states) == Some(true);
                        if self.with_state || in_domain {
                            let saved = self.with_state;
                            self.with_state = true;
                            visitor::walk_expr(self, expr);
                            self.with_state = saved;
                        }
                    },
                    _ => visitor::walk_expr(self, expr),
                }
            }
        }
        let mut check = Check { found: false, guards: self, with_state, depth };
        check.visit_expr(expr);
        check.found
    }

    /// Whether `expr` is the record of a module known nowhere, with its state (compared with it, or in the domain), or
    /// what is read from it: `env['ir.module.module']._get('x')`, `.search([('name', '=', 'x'), ...])`,
    /// `env.ref('base.module_x')`, through `sudo()` and the like and the variables assigned before. Only the operand
    /// that names the module counts, no other string of the check.
    fn checks_unknown_module(&self, expr: &Expr, with_state: bool, depth: u32) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        match expr {
            Expr::Name(name) => self.assigned_value(name.id.as_str())
                .is_some_and(|value| self.checks_unknown_module(&value, with_state, depth + 1)),
            Expr::Named(named) => self.checks_unknown_module(&named.value, with_state, depth),
            Expr::Attribute(attribute) => self.checks_unknown_module(&attribute.value, with_state, depth),
            Expr::Subscript(subscript) => self.checks_unknown_module(&subscript.value, with_state, depth),
            Expr::Call(call) => match call.func.as_ref() {
                Expr::Name(function) if matches!(function.id.as_str(), "bool" | "len") =>
                    call.arguments.args.first().is_some_and(|arg| self.checks_unknown_module(arg, with_state, depth)),
                Expr::Attribute(attribute) => {
                    let name = attribute.attr.id.as_str();
                    let first = call.arguments.args.first();
                    let modules = match name {
                        "_get" if self.is_module_model(&attribute.value, depth) => first.map(|arg| self.strings(arg, depth)),
                        "search" | "search_count" | "search_read" if self.is_module_model(&attribute.value, depth) => {
                            let domain = first.or_else(|| call.arguments.find_keyword("domain").map(|keyword| &keyword.value));
                            let Some((modules, installed)) = domain.and_then(|domain| self.module_domain(domain, depth)) else {
                                return false;
                            };
                            return (with_state || installed) && self.all_unknown(&modules);
                        },
                        "ref" if is_env(&attribute.value) => first.map(|arg| self.strings(arg, depth).iter()
                            .map(|id| id.strip_prefix("base.module_").unwrap_or_default().to_string()).collect()),
                        _ if keeps_records(name) => return self.checks_unknown_module(&attribute.value, with_state, depth),
                        _ => None,
                    };
                    with_state && modules.is_some_and(|modules| self.all_unknown(&modules))
                },
                _ => false,
            },
            _ => false,
        }
    }

    fn all_unknown(&self, modules: &[String]) -> bool {
        !modules.is_empty() && modules.iter().all(|module| self.proof.unknown_module(module))
    }

    /// `env['ir.module.module']`, through `sudo()` and the like and the variables assigned before.
    fn is_module_model(&self, expr: &Expr, depth: u32) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        match expr {
            Expr::Subscript(s) => is_env(&s.value) && matches!(&*s.slice, Expr::StringLiteral(m) if m.value.to_str() == "ir.module.module"),
            Expr::Name(name) => self.assigned_value(name.id.as_str()).is_some_and(|value| self.is_module_model(&value, depth + 1)),
            Expr::Call(call) => matches!(call.func.as_ref(), Expr::Attribute(a) if keeps_records(a.attr.id.as_str()) && self.is_module_model(&a.value, depth)),
            _ => false,
        }
    }

    /// The modules a domain on `ir.module.module` names, and whether it asks for an installed state. `None` when its
    /// conditions are not all needed (`|`, `!`) or not read.
    fn module_domain(&self, domain: &Expr, depth: u32) -> Option<(Vec<String>, bool)> {
        if depth > MAX_DEPTH {
            return None;
        }
        let leaves = match domain {
            Expr::Name(name) => return self.module_domain(&self.assigned_value(name.id.as_str())?, depth + 1),
            Expr::List(list) => &list.elts,
            Expr::Tuple(tuple) => &tuple.elts,
            _ => return None,
        };
        let mut modules = vec![];
        let mut states = vec![];
        for leaf in leaves {
            let parts = match leaf {
                Expr::StringLiteral(operator) if operator.value.to_str() == "&" => continue,
                Expr::Tuple(tuple) => &tuple.elts,
                Expr::List(list) => &list.elts,
                _ => return None,
            };
            let [Expr::StringLiteral(field), Expr::StringLiteral(operator), value] = parts.as_slice() else { return None };
            if !matches!(operator.value.to_str(), "=" | "in") {
                continue;
            }
            match field.value.to_str() {
                "name" => modules.extend(self.strings(value, depth)),
                "state" => states.extend(self.strings(value, depth)),
                _ => {},
            }
        }
        let installed = !states.is_empty() && installed_states(&states) == Some(true);
        Some((modules, installed))
    }

    /// The strings `expr` is (a string, a list of them, or a variable assigned one before).
    fn strings(&self, expr: &Expr, depth: u32) -> Vec<String> {
        if depth > MAX_DEPTH {
            return vec![];
        }
        let elements = match expr {
            Expr::StringLiteral(string) => return vec![string.value.to_str().to_string()],
            Expr::Name(name) => return self.assigned_value(name.id.as_str()).map(|value| self.strings(&value, depth + 1)).unwrap_or_default(),
            Expr::List(list) => &list.elts,
            Expr::Tuple(tuple) => &tuple.elts,
            Expr::Set(set) => &set.elts,
            _ => return vec![],
        };
        let mut strings = vec![];
        for element in elements {
            let values = self.strings(element, depth + 1);
            if values.is_empty() {
                return vec![];
            }
            strings.extend(values);
        }
        strings
    }
}

/// A method giving the same records.
pub fn keeps_records(method: &str) -> bool {
    matches!(method, "sudo" | "with_context" | "with_company" | "with_env" | "with_user" | "exists")
}

/// `skipTest(...)` or `raise SkipTest(...)`.
fn is_skip(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Expr(e) => matches!(&*e.value, Expr::Call(call) if matches!(&*call.func, Expr::Attribute(a) if a.attr.id == "skipTest")),
        Stmt::Raise(raise) => raise.exc.as_ref().is_some_and(|exc| {
            let callee = match &**exc {
                Expr::Call(call) => &*call.func,
                other => other,
            };
            matches!(callee, Expr::Name(n) if n.id == "SkipTest") || matches!(callee, Expr::Attribute(a) if a.attr.id == "SkipTest")
        }),
        _ => false,
    }
}
