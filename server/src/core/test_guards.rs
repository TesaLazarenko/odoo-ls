//! The runtime checks the tests of a module put before what an optional module provides: an
//! XML id, a model or a member of a module outside its dependencies is used there on purpose,
//! behind `skipTest`, `ensure_installed`, a check of `ir.module.module`, `try`...

use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{CmpOp, Decorator, Expr, Stmt};
use ruff_text_size::{Ranged, TextSize};

use crate::core::file_mgr::FileMgr;
use std::path::Path;

use crate::core::symbols::symbol_keys::{ModuleKey, SourceFileKey};
use crate::threads::SessionInfo;

/// Whether `file` is a test of `from_module` (in its `tests` folder) and the code at `offset`
/// only runs when `optional` is installed: after `skipTest`/`ensure_installed`/`raise SkipTest`
/// (also in `setUp`/`setUpClass` for the whole class), in an `if` that checks it
/// (`ir.module.module`, `'model' in self.env`, `hasattr`, `ref(..., raise_if_not_found=False)`,
/// a string naming the module or one of its XML ids), in a `try`, under a `skip...` decorator.
pub fn is_guarded_in_tests(
    session: &mut SessionInfo,
    file: SourceFileKey,
    from_module: ModuleKey,
    offset: TextSize,
    optional: &str,
) -> bool {
    let path = session.st().path(file).to_string();
    let in_tests = Path::new(&path)
        .strip_prefix(&session.st()[from_module].path)
        .is_ok_and(|relative| relative.starts_with("tests"));
    if !in_tests {
        return false;
    }
    let Some(file_info) = session.file_mgr().get_file_info(&path) else {
        return false;
    };
    FileMgr::ensure_ast(session, file_info);
    let Some(ast) = session.file_mgr()[file_info].file_info_ast.ast.as_py_ast().cloned() else {
        return false;
    };
    Guards { optional }.guarded_in(ast.get_stmts(), offset, false).unwrap_or(false)
}

struct Guards<'o> {
    optional: &'o str,
}

impl Guards<'_> {
    fn guarded_in(&self, stmts: &[Stmt], offset: TextSize, mut guarded: bool) -> Option<bool> {
        for stmt in stmts {
            if stmt.range().contains_inclusive(offset) {
                return Some(match stmt {
                    Stmt::FunctionDef(f) => self.guarded_in(&f.body, offset, guarded || skip_decorated(&f.decorator_list))?,
                    Stmt::ClassDef(c) => self.guarded_in(
                        &c.body,
                        offset,
                        guarded || skip_decorated(&c.decorator_list) || skips_in_setup(&c.body),
                    )?,
                    Stmt::If(i) => {
                        if i.body.iter().any(|s| s.range().contains_inclusive(offset)) {
                            self.guarded_in(&i.body, offset, guarded || self.is_check(&i.test))?
                        } else {
                            let mut result = None;
                            for clause in i.elif_else_clauses.iter() {
                                if clause.body.iter().any(|s| s.range().contains_inclusive(offset)) {
                                    let check = clause.test.as_ref().is_some_and(|t| self.is_check(t));
                                    result = self.guarded_in(&clause.body, offset, guarded || check);
                                }
                            }
                            result.unwrap_or(guarded)
                        }
                    }
                    Stmt::Try(t) => {
                        if !t.handlers.is_empty() && t.body.iter().any(|s| s.range().contains_inclusive(offset)) {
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
                        .guarded_in(&w.body, offset, guarded)
                        .or_else(|| self.guarded_in(&w.orelse, offset, guarded))
                        .unwrap_or(guarded),
                    _ => guarded,
                });
            }
            guarded |= skips(stmt);
        }
        None
    }
}

fn skip_decorated(decorators: &[Decorator]) -> bool {
    decorators.iter().any(|d| {
        let callee = match &d.expression {
            Expr::Call(call) => &*call.func,
            other => other,
        };
        match callee {
            Expr::Name(n) => n.id.starts_with("skip"),
            Expr::Attribute(a) => a.attr.id.starts_with("skip"),
            _ => false,
        }
    })
}

/// A statement that stops the test when the optional module is missing.
fn skips(stmt: &Stmt) -> bool {
    #[derive(Default)]
    struct Skips(bool);
    impl<'a> Visitor<'a> for Skips {
        fn visit_stmt(&mut self, stmt: &'a Stmt) {
            // another function or class: its own checks
            if matches!(stmt, Stmt::FunctionDef(_) | Stmt::ClassDef(_)) {
                return;
            }
            if let Stmt::Raise(raise) = stmt
                && raise.exc.as_ref().is_some_and(|exc| {
                    let callee = match &**exc {
                        Expr::Call(call) => &*call.func,
                        other => other,
                    };
                    matches!(callee, Expr::Name(n) if n.id == "SkipTest") || matches!(callee, Expr::Attribute(a) if a.attr.id == "SkipTest")
                })
            {
                self.0 = true;
            }
            visitor::walk_stmt(self, stmt);
        }
        fn visit_expr(&mut self, expr: &'a Expr) {
            if let Expr::Call(call) = expr
                && let Expr::Attribute(attribute) = &*call.func
                && matches!(attribute.attr.id.as_str(), "skipTest" | "ensure_installed")
            {
                self.0 = true;
            }
            visitor::walk_expr(self, expr);
        }
    }
    let mut found = Skips::default();
    found.visit_stmt(stmt);
    found.0
}

impl Guards<'_> {
    /// A condition that checks that a module or what it provides is there.
    fn is_check(&self, test: &Expr) -> bool {
        struct Check<'o>(bool, &'o str);
        impl<'a> Visitor<'a> for Check<'_> {
            fn visit_expr(&mut self, expr: &'a Expr) {
                match expr {
                    Expr::StringLiteral(s) => {
                        let text = s.value.to_str();
                        if text == "ir.module.module"
                            || text == self.1
                            || text.strip_prefix(self.1).is_some_and(|rest| rest.starts_with('.'))
                        {
                            self.0 = true;
                        }
                    }
                    // hasattr(record, 'field')
                    Expr::Call(call) if matches!(&*call.func, Expr::Name(n) if n.id == "hasattr") => self.0 = true,
                    // 'model' in self.env, 'module' in self.env.registry._init_modules
                    Expr::Compare(compare) if compare.ops.iter().any(|op| matches!(op, CmpOp::In | CmpOp::NotIn)) => {
                        if compare
                            .comparators()
                            .iter()
                            .any(|c| matches!(c, Expr::Attribute(_) | Expr::Name(_)))
                        {
                            self.0 = true;
                        }
                    }
                    // ref(..., raise_if_not_found=False), ref(..., False)
                    Expr::Call(call) if matches!(&*call.func, Expr::Attribute(a) if a.attr.id == "ref") => {
                        let quiet = call
                            .arguments
                            .keywords
                            .iter()
                            .any(|k| k.arg.as_ref().is_some_and(|a| a.id == "raise_if_not_found"))
                            || call
                                .arguments
                                .args
                                .get(1)
                                .is_some_and(|a| matches!(a, Expr::BooleanLiteral(b) if !b.value));
                        if quiet {
                            self.0 = true;
                        }
                    }
                    _ => {}
                }
                visitor::walk_expr(self, expr);
            }
        }
        let mut check = Check(false, self.optional);
        check.visit_expr(test);
        check.0
    }
}

/// `setUp`/`setUpClass` that skip the tests of the class.
fn skips_in_setup(body: &[Stmt]) -> bool {
    body.iter()
        .any(|stmt| matches!(stmt, Stmt::FunctionDef(f) if (f.name.id == "setUp" || f.name.id == "setUpClass") && f.body.iter().any(skips)))
}
