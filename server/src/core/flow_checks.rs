//! The checks that hold where some code runs: its `if`, the `elif`/`else` of a false test, what comes after an `if` that
//! leaves, the operands evaluated before it (`and`, `or`, a conditional expression, the conditions of a comprehension).
//! What a check proves is up to the [`FlowCheck`]: an installed module (`test_guards`), the model of some records
//! (`model_names`).

use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{BoolOp, Comprehension, Expr, ExprLambda, Stmt, StmtIf};
use ruff_text_size::{Ranged, TextSize};

pub trait FlowCheck {
    /// What is proved.
    type Fact: Clone;

    /// What `test` being `holds` proves.
    fn implies(&self, test: &Expr, holds: bool) -> Self::Fact;

    /// Two facts that are both true.
    fn both(&self, one: Self::Fact, other: Self::Fact) -> Self::Fact;

    /// A statement met on the way to the code: it contains it, or is before it in the same block.
    fn met(&self, _stmt: &Stmt, _contains: bool) {}

    /// The code is in the body of `stmt` (a function, a class, a loop, a `with`, a `try`).
    fn enters(&self, _stmt: &Stmt, _offset: TextSize, _fact: &mut Self::Fact) {}

    /// The code is after `stmt`, of the same block.
    fn after(&self, stmt: &Stmt, fact: &mut Self::Fact);

    /// Some of `stmts` may have run (the body of a `try`, for its handlers).
    fn may_have_run(&self, _stmts: &[Stmt], _fact: &mut Self::Fact) {}

    /// The code is in a comprehension, after its `for`.
    fn iterates(&self, _generator: &Comprehension, _fact: &mut Self::Fact) {}

    fn enters_lambda(&self, _lambda: &ExprLambda, _fact: &mut Self::Fact) {}
}

fn contains(stmts: &[Stmt], offset: TextSize) -> bool {
    stmts.iter().any(|stmt| stmt.range().contains_inclusive(offset))
}

/// What is proved where the code at `offset` of `stmts` runs, `fact` being proved before them.
pub fn fact_at<C: FlowCheck>(check: &C, stmts: &[Stmt], offset: TextSize, mut fact: C::Fact) -> C::Fact {
    for stmt in stmts {
        let here = stmt.range().contains_inclusive(offset);
        check.met(stmt, here);
        if here {
            return fact_in(check, stmt, offset, fact);
        }
        check.after(stmt, &mut fact);
    }
    fact
}

fn fact_in<C: FlowCheck>(check: &C, stmt: &Stmt, offset: TextSize, mut fact: C::Fact) -> C::Fact {
    let entered = |body: &[Stmt], mut fact: C::Fact| {
        check.enters(stmt, offset, &mut fact);
        fact_at(check, body, offset, fact)
    };
    match stmt {
        Stmt::FunctionDef(f) if contains(&f.body, offset) => return entered(&f.body, fact),
        Stmt::ClassDef(c) if contains(&c.body, offset) => return entered(&c.body, fact),
        Stmt::With(w) if contains(&w.body, offset) => return entered(&w.body, fact),
        Stmt::Match(m) => {
            if let Some(case) = m.cases.iter().find(|case| contains(&case.body, offset)) {
                return entered(&case.body, fact);
            }
        },
        Stmt::For(f) if contains(&f.body, offset) => return entered(&f.body, fact),
        Stmt::For(f) if contains(&f.orelse, offset) => {
            return fact_at(check, &f.orelse, offset, passed(check, &f.body, fact));
        },
        Stmt::While(w) if contains(&w.body, offset) => {
            check.enters(stmt, offset, &mut fact);
            fact = check.both(fact, check.implies(&w.test, true));
            return fact_at(check, &w.body, offset, fact);
        },
        Stmt::While(w) if contains(&w.orelse, offset) => {
            return fact_at(check, &w.orelse, offset, passed(check, &w.body, fact));
        },
        Stmt::If(i) => {
            if contains(&i.body, offset) {
                fact = check.both(fact, check.implies(&i.test, true));
                return fact_at(check, &i.body, offset, fact);
            }
            // a clause runs when the tests before it are false
            let mut before = &*i.test;
            for clause in i.elif_else_clauses.iter().take_while(|clause| clause.range().start() <= offset) {
                fact = check.both(fact, check.implies(before, false));
                if contains(&clause.body, offset) {
                    if let Some(test) = clause.test.as_ref() {
                        fact = check.both(fact, check.implies(test, true));
                    }
                    return fact_at(check, &clause.body, offset, fact);
                }
                if let Some(test) = clause.test.as_ref() {
                    before = test;
                }
            }
        },
        Stmt::Try(t) => {
            if contains(&t.body, offset) {
                return entered(&t.body, fact);
            }
            // what the body assigns is read by what comes after it
            fact = passed(check, &t.body, fact);
            for handler in t.handlers.iter().filter_map(|handler| handler.as_except_handler()) {
                if contains(&handler.body, offset) {
                    return fact_at(check, &handler.body, offset, fact);
                }
            }
            if contains(&t.orelse, offset) {
                return fact_at(check, &t.orelse, offset, fact);
            }
            fact = passed(check, &t.orelse, fact);
            for handler in t.handlers.iter().filter_map(|handler| handler.as_except_handler()) {
                fact = passed(check, &handler.body, fact);
            }
            if contains(&t.finalbody, offset) {
                return fact_at(check, &t.finalbody, offset, fact);
            }
        },
        _ => {},
    }
    fact_in_operands(check, stmt, offset, fact)
}

/// `stmts` may have run: nothing more is proved, and what they change no longer is.
fn passed<C: FlowCheck>(check: &C, stmts: &[Stmt], mut fact: C::Fact) -> C::Fact {
    for stmt in stmts {
        check.met(stmt, false);
    }
    check.may_have_run(stmts, &mut fact);
    fact
}

/// What the operands evaluated before the expression at `offset` prove: `<check> and <code>`, `<not check> or <code>`,
/// `<code> if <check> else ...` (Python evaluates them lazily).
fn fact_in_operands<C: FlowCheck>(check: &C, stmt: &Stmt, offset: TextSize, fact: C::Fact) -> C::Fact {
    struct Operands<'c, C: FlowCheck> {
        check: &'c C,
        offset: TextSize,
        fact: Option<C::Fact>,
    }
    impl<C: FlowCheck> Operands<'_, C> {
        fn add(&mut self, test: &Expr, holds: bool) {
            let proved = self.check.implies(test, holds);
            self.fact = self.fact.take().map(|fact| self.check.both(fact, proved));
        }

        fn generators(&mut self, generators: &[Comprehension], elements: &[&Expr]) {
            for generator in generators {
                if generator.iter.range().contains_inclusive(self.offset) {
                    return self.visit_expr(&generator.iter);
                }
                if let Some(fact) = self.fact.as_mut() {
                    self.check.iterates(generator, fact);
                }
                for test in generator.ifs.iter() {
                    if test.range().contains_inclusive(self.offset) {
                        return self.visit_expr(test);
                    }
                    self.add(test, true);
                }
            }
            for element in elements {
                self.visit_expr(element);
            }
        }
    }
    impl<'x, C: FlowCheck> Visitor<'x> for Operands<'_, C> {
        fn visit_stmt(&mut self, stmt: &'x Stmt) {
            if stmt.range().contains_inclusive(self.offset) {
                visitor::walk_stmt(self, stmt);
            }
        }
        fn visit_expr(&mut self, expr: &'x Expr) {
            if !expr.range().contains_inclusive(self.offset) {
                return;
            }
            match expr {
                Expr::BoolOp(b) => {
                    // `and` runs an operand when the ones before hold, `or` when they do not
                    for value in b.values.iter() {
                        if value.range().contains_inclusive(self.offset) {
                            return self.visit_expr(value);
                        }
                        self.add(value, b.op == BoolOp::And);
                    }
                },
                Expr::If(i) => {
                    if i.body.range().contains_inclusive(self.offset) {
                        self.add(&i.test, true);
                    } else if i.orelse.range().contains_inclusive(self.offset) {
                        self.add(&i.test, false);
                    }
                    visitor::walk_expr(self, expr);
                },
                Expr::Lambda(lambda) if lambda.body.range().contains_inclusive(self.offset) => {
                    if let Some(fact) = self.fact.as_mut() {
                        self.check.enters_lambda(lambda, fact);
                    }
                    self.visit_expr(&lambda.body);
                },
                Expr::ListComp(c) => self.generators(&c.generators, &[&c.elt]),
                Expr::SetComp(c) => self.generators(&c.generators, &[&c.elt]),
                Expr::Generator(c) => self.generators(&c.generators, &[&c.elt]),
                Expr::DictComp(c) => {
                    let elements: Vec<&Expr> = c.key.as_deref().into_iter().chain(std::iter::once(&*c.value)).collect();
                    self.generators(&c.generators, &elements);
                },
                _ => visitor::walk_expr(self, expr),
            }
        }
    }
    let mut operands = Operands { check, offset, fact: Some(fact) };
    operands.visit_stmt(stmt);
    operands.fact.expect("a fact is always put back")
}

/// Whether the test of `stmt` is false (or true) after it: the body (or the `else`) ends with what `leaves`.
pub fn test_after(stmt: &StmtIf, leaves: impl Fn(&[Stmt]) -> bool) -> Option<bool> {
    match stmt.elif_else_clauses.as_slice() {
        [] if leaves(&stmt.body) => Some(false),
        // if <check>: ... else: return
        [clause] if clause.test.is_none() && leaves(&clause.body) && !leaves(&stmt.body) => Some(true),
        _ => None,
    }
}

/// The body ends with a `return`, a `raise` or a `continue`.
pub fn leaves(body: &[Stmt]) -> bool {
    matches!(body.last(), Some(Stmt::Return(_) | Stmt::Raise(_) | Stmt::Continue(_)))
}
