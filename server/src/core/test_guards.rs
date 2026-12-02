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
//! (`m = env['ir.module.module']._get('x')`, then `if m.state == 'installed'`).
//!
//! - Everywhere: in an `if` (or `while`) on such a check, in the `elif`/`else` of an `if` whose
//!   test proves it when false, after an `if` on it that returns, raises or continues, after
//!   `if <not installed>: <module>.button_immediate_install()` (Odoo swaps the registry of the
//!   environment).
//! - In the tests of a module also: after `ensure_installed('x')`, after a `skipTest`/`raise
//!   SkipTest` (unconditional, or in an `if` on such a check, or in the `except` of a `try` whose
//!   body fails without the module and whose `except` catches that), the same in
//!   `setUp`/`setUpClass` for the whole class, under `skip`, `skipUnless(<check>)`,
//!   `skipIf(<not installed>)`, and inside a `try` with an `except` catching what the code raises
//!   without the module ([`Failure`]).

use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{BoolOp, CmpOp, Decorator, ExceptHandler, Expr, ExprCall, Int, Number, Stmt, UnaryOp};
use ruff_text_size::{Ranged, TextSize};

use crate::core::file_mgr::FileMgr;
use std::path::Path;

use std::cell::RefCell;

use crate::core::symbols::ModuleSymbol;
use crate::core::symbols::symbol_keys::{ModuleKey, SourceFileKey, SymbolKey};
use crate::threads::SessionInfo;
use crate::utils::HashMap;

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
    let path = session.st().path(file).to_string();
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
    let session: &SessionInfo = session;
    let own = session.st()[from_module].dir_name.to_string();
    let proof = Proof { session, own: &own, optional, subject, cache: RefCell::new(HashMap::default()), unknown: false };
    let guards = Guards { proof: &proof, in_tests, failure, assigned: RefCell::new(vec![]) };
    // the operands before the code are read with the variables assigned before its statement
    guards.guarded_in(ast.get_stmts(), offset, false).unwrap_or(false) || guards.guarded_by_operands(ast.get_stmts(), offset)
}

/// Whether the code at `offset` of `file` only runs behind a check of a module or a model the server knows nowhere,
/// neither loaded nor in the module index (Enterprise, outside the addons paths): `ensure_installed('x')`,
/// `env['ir.module.module']._get('x').state == 'installed'`, `'x.y' in self.env`. Such a check guards only what is
/// unknown too (`subject`: a model, a field, an XML id the server finds nowhere); without a module index, nothing.
pub fn is_guarded_by_unknown(session: &mut SessionInfo, file: SourceFileKey, from_module: ModuleKey, offset: TextSize, subject: &str, failure: Failure) -> bool {
    if session.sync_odoo.module_index.is_none() {
        return false;
    }
    let path = session.st().path(file).to_string();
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
    let session: &SessionInfo = session;
    let own = session.st()[from_module].dir_name.to_string();
    let proof = Proof { session, own: &own, optional: "", subject, cache: RefCell::new(HashMap::default()), unknown: true };
    let guards = Guards { proof: &proof, in_tests, failure, assigned: RefCell::new(vec![]) };
    guards.guarded_in(ast.get_stmts(), offset, false).unwrap_or(false) || guards.guarded_by_operands(ast.get_stmts(), offset)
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

/// `self.env`, `cls.env`, `record.env`, `env`.
fn is_env(expr: &Expr) -> bool {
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
}

impl Guards<'_, '_, '_> {
    fn guarded_in(&self, stmts: &[Stmt], offset: TextSize, mut guarded: bool) -> Option<bool> {
        for stmt in stmts {
            if let Stmt::Assign(assign) = stmt
                && let [Expr::Name(target)] = assign.targets.as_slice()
                && !assign.range().contains_inclusive(offset)
            {
                self.assigned.borrow_mut().push((target.id.to_string(), (*assign.value).clone()));
            }
            if stmt.range().contains_inclusive(offset) {
                return Some(match stmt {
                    Stmt::FunctionDef(f) => self.guarded_in(&f.body, offset, guarded || self.skip_decorated(&f.decorator_list))?,
                    Stmt::ClassDef(c) => self.guarded_in(
                        &c.body,
                        offset,
                        guarded || self.skip_decorated(&c.decorator_list) || self.skips_in_setup(&c.body),
                    )?,
                    Stmt::If(i) => {
                        if i.body.iter().any(|s| s.range().contains_inclusive(offset)) {
                            self.guarded_in(&i.body, offset, guarded || self.implies(&i.test, true))?
                        } else {
                            // a clause runs when the tests before it are false
                            let mut before_false = self.implies(&i.test, false);
                            let mut result = None;
                            for clause in i.elif_else_clauses.iter() {
                                if clause.body.iter().any(|s| s.range().contains_inclusive(offset)) {
                                    let check = clause.test.as_ref().is_some_and(|t| self.implies(t, true));
                                    result = self.guarded_in(&clause.body, offset, guarded || before_false || check);
                                }
                                if let Some(test) = clause.test.as_ref() {
                                    before_false = before_false || self.implies(test, false);
                                }
                            }
                            result.unwrap_or(guarded)
                        }
                    }
                    Stmt::Try(t) => {
                        if self.in_tests
                            && t.handlers.iter().any(|h| catches(h, Some(self.failure)))
                            && t.body.iter().any(|s| s.range().contains_inclusive(offset))
                        {
                            true
                        } else {
                            let handlers: Vec<Stmt> = t
                                .handlers
                                .iter()
                                .filter_map(|h| h.as_except_handler())
                                .flat_map(|h| h.body.clone())
                                .collect();
                            self.guarded_in(&t.body, offset, guarded)
                                .or_else(|| self.guarded_in(&handlers, offset, guarded))
                                .or_else(|| self.guarded_in(&t.orelse, offset, guarded))
                                .or_else(|| self.guarded_in(&t.finalbody, offset, guarded))
                                .unwrap_or(guarded)
                        }
                    }
                    Stmt::With(w) => self.guarded_in(&w.body, offset, guarded).unwrap_or(guarded),
                    Stmt::For(f) => self
                        .guarded_in(&f.body, offset, guarded)
                        .or_else(|| self.guarded_in(&f.orelse, offset, guarded))
                        .unwrap_or(guarded),
                    Stmt::While(w) => self
                        .guarded_in(&w.body, offset, guarded || self.implies(&w.test, true))
                        .or_else(|| self.guarded_in(&w.orelse, offset, guarded))
                        .unwrap_or(guarded),
                    _ => guarded,
                });
            }
            guarded |= self.stops_unless_installed(stmt);
        }
        None
    }

    /// Whether the expression at `offset` only runs when the module is installed through the operands evaluated
    /// before it: `<check> and <code>`, `<not installed> or <code>`, `<code> if <check> else ...`,
    /// `... if <not installed> else <code>` (Python evaluates `and`/`or`/`if` lazily).
    fn guarded_by_operands(&self, stmts: &[Stmt], offset: TextSize) -> bool {
        struct Operands<'g, 'p, 's, 'a> {
            guards: &'g Guards<'p, 's, 'a>,
            offset: TextSize,
            found: bool,
        }
        impl<'x> Visitor<'x> for Operands<'_, '_, '_, '_> {
            fn visit_stmt(&mut self, stmt: &'x Stmt) {
                if !self.found && stmt.range().contains_inclusive(self.offset) {
                    visitor::walk_stmt(self, stmt);
                }
            }
            fn visit_expr(&mut self, expr: &'x Expr) {
                if self.found || !expr.range().contains_inclusive(self.offset) {
                    return;
                }
                match expr {
                    Expr::BoolOp(b) => {
                        let Some(index) = b.values.iter().position(|v| v.range().contains_inclusive(self.offset)) else {
                            return;
                        };
                        // `and` runs an operand when the ones before hold, `or` when they do not
                        if b.values[..index].iter().any(|before| self.guards.implies(before, b.op == BoolOp::And)) {
                            self.found = true;
                        } else {
                            self.visit_expr(&b.values[index]);
                        }
                    },
                    Expr::If(i) => {
                        if (i.body.range().contains_inclusive(self.offset) && self.guards.implies(&i.test, true))
                            || (i.orelse.range().contains_inclusive(self.offset) && self.guards.implies(&i.test, false)) {
                            self.found = true;
                        } else {
                            visitor::walk_expr(self, expr);
                        }
                    },
                    _ => visitor::walk_expr(self, expr),
                }
            }
        }
        let mut operands = Operands { guards: self, offset, found: false };
        for stmt in stmts {
            operands.visit_stmt(stmt);
        }
        operands.found
    }

    /// A statement after which the code only runs when the optional module is installed: an `if`
    /// on a check (false) that returns, raises or continues, or that installs the module at once;
    /// in the tests also one that skips, a skip, `ensure_installed` of a module that installs it, a
    /// `try` whose body fails without it and whose `except` catches that and skips.
    fn stops_unless_installed(&self, stmt: &Stmt) -> bool {
        match stmt {
            Stmt::If(i) => {
                let stops = |body: &[Stmt]| match body.last() {
                    Some(Stmt::Return(_) | Stmt::Raise(_) | Stmt::Continue(_)) => true,
                    Some(last) => self.in_tests && is_skip(last),
                    None => false,
                };
                match i.elif_else_clauses.as_slice() {
                    [] => (stops(&i.body) || self.installs_at_once(&i.body)) && self.implies(&i.test, false),
                    // if <check>: ... else: return
                    [clause] if clause.test.is_none() => stops(&clause.body) && !stops(&i.body) && self.implies(&i.test, true),
                    _ => false,
                }
            },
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
    fn implies(&self, test: &Expr, holds: bool) -> bool {
        self.implies_at(test, holds, 0)
    }

    fn implies_at(&self, test: &Expr, holds: bool, depth: u32) -> bool {
        if depth > MAX_DEPTH {
            return false;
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
            other => holds && self.mentions(other, false, depth),
        }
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
fn keeps_records(method: &str) -> bool {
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

/// Whether the code at `offset` of `file` only runs when the model of the records is not `model`: under a check
/// of `<records>._name` (`== 'other'`, `in ('a', 'b')`, `!=`, `not in`) that excludes it, in an `if`, its
/// `elif`/`else`, after an `if` on it that returns, raises or continues, or in the operands after it
/// (`and`/`or`). The records checked are not told apart: any `._name` counts.
pub fn excludes_model(session: &mut SessionInfo, file: SourceFileKey, offset: TextSize, model: &str) -> bool {
    let path = session.st().path(file).to_string();
    let Some(file_info) = session.file_mgr().get_file_info(&path) else {
        return false;
    };
    FileMgr::ensure_ast(session, file_info);
    let Some(ast) = session.file_mgr()[file_info].file_info_ast.ast.as_py_ast().cloned() else {
        return false;
    };
    let names = NameChecks { model };
    names.excluded_in(ast.get_stmts(), offset, false).unwrap_or(false) || names.excluded_by_operands(ast.get_stmts(), offset)
}

struct NameChecks<'m> {
    model: &'m str,
}

impl NameChecks<'_> {
    /// Whether `test` being `holds` proves the model is not `self.model`.
    fn excludes(&self, test: &Expr, holds: bool) -> bool {
        match test {
            Expr::BoolOp(b) if (b.op == BoolOp::And) == holds => b.values.iter().any(|v| self.excludes(v, holds)),
            Expr::BoolOp(b) => !b.values.is_empty() && b.values.iter().all(|v| self.excludes(v, holds)),
            Expr::UnaryOp(u) if u.op == UnaryOp::Not => self.excludes(&u.operand, !holds),
            Expr::Compare(c) if c.ops.len() == 1 => {
                let (left, right) = (c.first_operand(), &c.comparators()[0]);
                if !matches!(left, Expr::Attribute(a) if a.attr.id == "_name") {
                    return false;
                }
                let names: Vec<&str> = match right {
                    Expr::StringLiteral(s) => vec![s.value.to_str()],
                    Expr::Tuple(t) => t.elts.iter().filter_map(|e| e.as_string_literal_expr().map(|s| s.value.to_str())).collect(),
                    Expr::List(l) => l.elts.iter().filter_map(|e| e.as_string_literal_expr().map(|s| s.value.to_str())).collect(),
                    Expr::Set(s) => s.elts.iter().filter_map(|e| e.as_string_literal_expr().map(|s| s.value.to_str())).collect(),
                    _ => return false,
                };
                let positive = match c.ops[0] {
                    CmpOp::Eq | CmpOp::In => true,
                    CmpOp::NotEq | CmpOp::NotIn => false,
                    _ => return false,
                };
                // holds with `==`/`in`: the model is one of `names`; else it is not
                let among = names.contains(&self.model);
                if positive == holds { !among } else { among }
            },
            _ => false,
        }
    }

    fn excluded_in(&self, stmts: &[Stmt], offset: TextSize, mut excluded: bool) -> Option<bool> {
        for stmt in stmts {
            if stmt.range().contains_inclusive(offset) {
                return Some(match stmt {
                    Stmt::FunctionDef(f) => self.excluded_in(&f.body, offset, excluded)?,
                    Stmt::ClassDef(c) => self.excluded_in(&c.body, offset, excluded)?,
                    Stmt::If(i) => {
                        if i.body.iter().any(|s| s.range().contains_inclusive(offset)) {
                            self.excluded_in(&i.body, offset, excluded || self.excludes(&i.test, true))?
                        } else {
                            let mut before_false = self.excludes(&i.test, false);
                            let mut result = None;
                            for clause in i.elif_else_clauses.iter() {
                                if clause.body.iter().any(|s| s.range().contains_inclusive(offset)) {
                                    let check = clause.test.as_ref().is_some_and(|t| self.excludes(t, true));
                                    result = self.excluded_in(&clause.body, offset, excluded || before_false || check);
                                }
                                if let Some(test) = clause.test.as_ref() {
                                    before_false = before_false || self.excludes(test, false);
                                }
                            }
                            result.unwrap_or(excluded)
                        }
                    },
                    Stmt::Try(t) => self.excluded_in(&t.body, offset, excluded)
                        .or_else(|| {
                            let handlers: Vec<Stmt> = t.handlers.iter().filter_map(|h| h.as_except_handler()).flat_map(|h| h.body.clone()).collect();
                            self.excluded_in(&handlers, offset, excluded)
                        })
                        .or_else(|| self.excluded_in(&t.orelse, offset, excluded))
                        .or_else(|| self.excluded_in(&t.finalbody, offset, excluded))
                        .unwrap_or(excluded),
                    Stmt::With(w) => self.excluded_in(&w.body, offset, excluded).unwrap_or(excluded),
                    Stmt::For(f) => self.excluded_in(&f.body, offset, excluded)
                        .or_else(|| self.excluded_in(&f.orelse, offset, excluded))
                        .unwrap_or(excluded),
                    Stmt::While(w) => self.excluded_in(&w.body, offset, excluded || self.excludes(&w.test, true))
                        .or_else(|| self.excluded_in(&w.orelse, offset, excluded))
                        .unwrap_or(excluded),
                    _ => excluded,
                });
            }
            // after `if <check>: return`, the check is false
            if let Stmt::If(i) = stmt
                && i.elif_else_clauses.is_empty()
                && matches!(i.body.last(), Some(Stmt::Return(_) | Stmt::Raise(_) | Stmt::Continue(_)))
            {
                excluded |= self.excludes(&i.test, false);
            }
        }
        None
    }

    fn excluded_by_operands(&self, stmts: &[Stmt], offset: TextSize) -> bool {
        struct Operands<'c, 'm> {
            checks: &'c NameChecks<'m>,
            offset: TextSize,
            found: bool,
        }
        impl<'x> Visitor<'x> for Operands<'_, '_> {
            fn visit_stmt(&mut self, stmt: &'x Stmt) {
                if !self.found && stmt.range().contains_inclusive(self.offset) {
                    visitor::walk_stmt(self, stmt);
                }
            }
            fn visit_expr(&mut self, expr: &'x Expr) {
                if self.found || !expr.range().contains_inclusive(self.offset) {
                    return;
                }
                match expr {
                    Expr::BoolOp(b) => {
                        let Some(index) = b.values.iter().position(|v| v.range().contains_inclusive(self.offset)) else {
                            return;
                        };
                        if b.values[..index].iter().any(|before| self.checks.excludes(before, b.op == BoolOp::And)) {
                            self.found = true;
                        } else {
                            self.visit_expr(&b.values[index]);
                        }
                    },
                    Expr::If(i) => {
                        if (i.body.range().contains_inclusive(self.offset) && self.checks.excludes(&i.test, true))
                            || (i.orelse.range().contains_inclusive(self.offset) && self.checks.excludes(&i.test, false)) {
                            self.found = true;
                        } else {
                            visitor::walk_expr(self, expr);
                        }
                    },
                    _ => visitor::walk_expr(self, expr),
                }
            }
        }
        let mut operands = Operands { checks: self, offset, found: false };
        for stmt in stmts {
            operands.visit_stmt(stmt);
        }
        operands.found
    }
}
