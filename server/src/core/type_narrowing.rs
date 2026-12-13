//! Shared vocabulary for the two build phases: ARCH declares the synthetic narrowing symbols,
//! ARCH_EVAL finds them again *by position*, so every anchor must be derived identically by both.

use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{BoolOp, CmpOp, Comprehension, ExceptHandler, Expr, ExprAttribute, ExprBoolOp, ExprCall, ExprCompare, Operator, Parameters, Pattern, Stmt, StmtFor, StmtImport, StmtImportFrom, StmtWhile, UnaryOp};
use ruff_text_size::{Ranged, TextRange, TextSize};

/// An `isinstance` check on a plain name, or on a chain of attributes of a name (`self.x`, named `self.x`).
/// It also stands for `x is None` (see `none`): the check of the name against `NoneType`.
pub struct IsinstanceCheck<'a> {
    pub target_name: std::borrow::Cow<'a, str>,
    pub target_range: TextRange,
    /// The checked expression (`self.x`): an attribute is narrowed from its values where it is checked.
    pub target: &'a Expr,
    pub type_exprs: Vec<&'a Expr>,
    /// The check is known to be false here (`else` of `isinstance(x, B)`, after `if isinstance(x, B): return`): the
    /// name is none of `type_exprs`, which are removed from its known types.
    pub exclude: bool,
    /// `None` is one of the checked types: `x is None`
    pub none: bool,
}

impl IsinstanceCheck<'_> {
    /// `isinstance(self.x, T)`, not `isinstance(x, T)`
    pub fn is_attribute(&self) -> bool {
        self.target_name.contains('.')
    }
}

/// Empty range for a synthetic narrowed re-declaration, at `pos`.
pub fn narrowing_range(pos: TextSize) -> TextRange {
    TextRange::new(pos, pos)
}

/// Anchor for a narrowing covering everything after a statement, in the dead space past it.
pub fn narrowing_anchor_after(stmt_end: TextSize) -> TextSize {
    stmt_end + TextSize::new(1)
}

/// Anchor for a loop's normal exit: before `orelse` if there is one, else past the loop.
pub fn loop_exit_anchor(orelse: &[Stmt], loop_end: TextSize) -> TextSize {
    orelse.first().map_or_else(|| narrowing_anchor_after(loop_end), |stmt| stmt.range().start())
}

/// The checks that hold when `test` evaluated to `!want_negated`.
pub fn match_narrowing_checks(test: &Expr, want_negated: bool) -> Vec<IsinstanceCheck<'_>> {
    let mut checks = Vec::new();
    collect_narrowing_checks(test, want_negated, &mut checks);
    // Two declarations at one position are indistinguishable to the lookup, so one name keeps
    // only its last check. Leaves `deduped` in reverse source order.
    // Several false checks of a name (`not (isinstance(x, A) or isinstance(x, B))`) exclude all their types.
    let mut deduped: Vec<IsinstanceCheck<'_>> = Vec::new();
    for check in checks.into_iter().rev() {
        match deduped.iter_mut().find(|kept| kept.target_name == check.target_name) {
            Some(kept) if kept.exclude && check.exclude => {
                kept.type_exprs.extend(check.type_exprs);
                kept.none |= check.none;
            },
            // `isinstance(x, A) and x is not None`: the isinstance check wins over the exclusion of `None`
            Some(kept) if kept.exclude && kept.none && !check.exclude && !check.none && !check.type_exprs.is_empty() => {
                *kept = check;
            },
            Some(_) => {},
            None => deduped.push(check),
        }
    }
    deduped
}

fn collect_narrowing_checks<'a>(test: &'a Expr, want_negated: bool, out: &mut Vec<IsinstanceCheck<'a>>) {
    if let Expr::BoolOp(bool_op) = test {
        if matches!(bool_op.op, BoolOp::And) == !want_negated {
            // A true `and` or a false `or`: every operand's outcome is known.
            for value in bool_op.values.iter() {
                collect_narrowing_checks(value, want_negated, out);
            }
        } else {
            intersect_operand_checks(bool_op, want_negated, out);
        }
        return;
    }
    if let Some((negated, check)) = match_isinstance_check(test) {
        out.push(IsinstanceCheck { exclude: negated != want_negated, ..check });
    }
}

/// A true `or` or a false `and` says only that *some* operand decided it. Any of them could
/// have, so a name is narrowed only if every operand narrows it, to the union of what they allow:
/// `isinstance(a, Dog) or isinstance(a, Cat)` gives `Dog | Cat`, `or flag` gives nothing.
fn intersect_operand_checks<'a>(bool_op: &'a ExprBoolOp, want_negated: bool, out: &mut Vec<IsinstanceCheck<'a>>) {
    let per_operand: Vec<Vec<IsinstanceCheck<'a>>> = bool_op.values.iter().map(|value| {
        let mut checks = Vec::new();
        collect_narrowing_checks(value, want_negated, &mut checks);
        checks
    }).collect();
    // only the checks known to hold: one that may be false in some operand excludes nothing for sure
    let Some((first, rest)) = per_operand.split_first() else { return };
    for check in first.iter().filter(|check| !check.exclude) {
        let Some(same_name) = rest.iter()
            .map(|operand| operand.iter().find(|other| !other.exclude && other.target_name == check.target_name))
            .collect::<Option<Vec<_>>>() else { continue };
        out.push(IsinstanceCheck {
            target_name: check.target_name.clone(),
            target_range: check.target_range,
            target: check.target,
            type_exprs: check.type_exprs.iter()
                .chain(same_name.iter().flat_map(|other| other.type_exprs.iter()))
                .copied().collect(),
            exclude: false,
            none: check.none || same_name.iter().any(|other| other.none),
        });
    }
}

/// `(negated, check)`
fn match_isinstance_check(test: &Expr) -> Option<(bool, IsinstanceCheck<'_>)> {
    if let Expr::UnaryOp(unary) = test {
        if !matches!(unary.op, UnaryOp::Not) {
            return None;
        }
        let (negated, check) = match_atomic_check(&unary.operand)?;
        return Some((!negated, check));
    }
    match_atomic_check(test)
}

fn match_atomic_check(expr: &Expr) -> Option<(bool, IsinstanceCheck<'_>)> {
    if let Expr::Compare(compare) = expr {
        return match_none_compare(compare);
    }
    Some((false, match_isinstance_call(expr)?))
}

/// `x is None`, `None is x`, `x is not None`, `self.a.b is None`: exactly one operator.
fn match_none_compare(compare: &ExprCompare) -> Option<(bool, IsinstanceCheck<'_>)> {
    let ([op], [left, right]) = (compare.ops.as_ref(), compare.operands.as_ref()) else { return None };
    let negated = match op {
        CmpOp::Is => false,
        CmpOp::IsNot => true,
        _ => return None,
    };
    let target = match (left, right) {
        (target, Expr::NoneLiteral(_)) | (Expr::NoneLiteral(_), target) => target,
        _ => return None,
    };
    let target_name = attribute_path(target)?;
    Some((negated, IsinstanceCheck {
        target_name,
        target_range: target.range(),
        target,
        type_exprs: Vec::new(),
        exclude: false,
        none: true,
    }))
}

fn match_isinstance_call(expr: &Expr) -> Option<IsinstanceCheck<'_>> {
    let Expr::Call(call) = expr else { return None };
    let Expr::Name(func_name) = call.func.as_ref() else { return None };
    if func_name.id.as_str() != "isinstance" {
        return None;
    }
    if call.arguments.args.len() != 2 || !call.arguments.keywords.is_empty() {
        return None;
    }
    let target = &call.arguments.args[0];
    let target_name = attribute_path(target)?;
    let mut type_exprs = Vec::new();
    collect_type_exprs(&call.arguments.args[1], &mut type_exprs);
    Some(IsinstanceCheck {
        target_name,
        target_range: target.range(),
        target,
        type_exprs,
        exclude: false,
        none: false,
    })
}

/// The name of a plain name (`x`), or the path of a chain of attributes of a name (`self.a.b`).
pub fn attribute_path(expr: &Expr) -> Option<std::borrow::Cow<'_, str>> {
    match expr {
        Expr::Name(name) => Some(std::borrow::Cow::Borrowed(name.id.as_str())),
        Expr::Attribute(attribute) => {
            let base = attribute_path(&attribute.value)?;
            Some(std::borrow::Cow::Owned(format!("{base}.{}", attribute.attr.id)))
        },
        _ => None,
    }
}

/// `attribute_path` of an attribute.
pub fn dotted_path(attribute: &ExprAttribute) -> Option<String> {
    Some(format!("{}.{}", attribute_path(&attribute.value)?, attribute.attr.id))
}

/// The types `isinstance` will accept: a tuple or a `X | Y` union, nested either way.
fn collect_type_exprs<'a>(expr: &'a Expr, out: &mut Vec<&'a Expr>) {
    match expr {
        Expr::Tuple(tuple) => tuple.elts.iter().for_each(|elt| collect_type_exprs(elt, out)),
        Expr::BinOp(bin_op) if matches!(bin_op.op, Operator::BitOr) => {
            collect_type_exprs(&bin_op.left, out);
            collect_type_exprs(&bin_op.right, out);
        },
        other => out.push(other),
    }
}

/// What may change the value of a narrowed attribute (`self.x` after `isinstance(self.x, T)`), and so ends its
/// narrowing. Only what surely leaves it alone does not: see [`Ending::ends`].
#[derive(Clone, Copy)]
enum Effect<'a> {
    /// `await`, `yield`, `with`, a decorator, a generator (run later), a class statement: any code may run
    Any,
    Call(&'a ExprCall),
    /// `<any>.name = ...`, `del <any>.name`
    Attribute(&'a str),
    /// `<any>[...] = ...` (`record['x'] = ...`)
    Subscript,
    /// a binding of the name
    Name(&'a str),
}

/// An [`Effect`] and the position from which it is done.
pub struct Ending<'a> {
    pub at: TextSize,
    effect: Effect<'a>,
}

impl Ending<'_> {
    /// Whether the narrowing of the attribute `path` (`self.a.b`) ends here. A call ends it, except `isinstance(...)`
    /// and one of the attribute itself (`self.a.b.run(1)`) that is not given what holds it (`self`, `self.a`).
    pub fn ends(&self, path: &str) -> bool {
        let root = path_root(path);
        match &self.effect {
            Effect::Any | Effect::Subscript => true,
            Effect::Attribute(name) => path.split('.').skip(1).any(|part| part == *name),
            Effect::Name(name) => *name == root,
            Effect::Call(call) => {
                if matches!(call.func.as_ref(), Expr::Name(name) if name.id.as_str() == "isinstance") {
                    return false;
                }
                let own = is_in_path(&call.func, path);
                !own || call.arguments.args.iter().any(|arg| mentions_holder(arg, path))
                    || call.arguments.keywords.iter().any(|keyword| mentions_holder(&keyword.value, path))
            },
        }
    }
}

impl<'a> Ending<'a> {
    pub fn moved_to(self, at: TextSize) -> Ending<'a> {
        Ending { at, ..self }
    }
}

/// `self` of `self.a.b`
pub fn path_root(path: &str) -> &str {
    path.split('.').next().unwrap_or(path)
}

/// Whether `expr` is the attribute `path`, or an attribute of it.
fn is_in_path(expr: &Expr, path: &str) -> bool {
    attribute_path(expr).is_some_and(|own| own == path
        || own.strip_prefix(path).is_some_and(|rest| rest.starts_with('.')))
}

/// Whether `expr` mentions the name at the root of `path`, other than in `path` itself.
fn mentions_holder(expr: &Expr, path: &str) -> bool {
    struct Mentions<'p> {
        path: &'p str,
        found: bool,
    }
    impl<'a> Visitor<'a> for Mentions<'_> {
        fn visit_expr(&mut self, expr: &'a Expr) {
            if is_in_path(expr, self.path) {
                return;
            }
            if matches!(expr, Expr::Name(name) if name.id.as_str() == path_root(self.path)) {
                self.found = true;
            }
            visitor::walk_expr(self, expr);
        }
    }
    let mut mentions = Mentions { path, found: false };
    mentions.visit_expr(expr);
    mentions.found
}

/// The endings of an expression.
pub fn expr_endings(expr: &Expr) -> Vec<Ending<'_>> {
    let mut endings = Endings(vec![]);
    endings.visit_expr(expr);
    endings.0
}

/// The endings of a statement, of the statements in it too.
pub fn stmt_endings(stmt: &Stmt) -> Vec<Ending<'_>> {
    let mut endings = Endings(vec![]);
    endings.visit_stmt(stmt);
    endings.0
}

/// The endings of an iteration of a `for` loop.
pub fn for_endings(for_stmt: &StmtFor) -> Vec<Ending<'_>> {
    let mut endings = Endings(vec![]);
    endings.for_iteration(for_stmt);
    endings.0
}

/// The endings of an iteration of a `while` loop.
pub fn while_endings(while_stmt: &StmtWhile) -> Vec<Ending<'_>> {
    let mut endings = Endings(vec![]);
    endings.visit_expr(&while_stmt.test);
    endings.visit_body(&while_stmt.body);
    endings.0
}

/// The names bound by a `case`.
pub fn pattern_endings(pattern: &Pattern) -> Vec<Ending<'_>> {
    let mut endings = Endings(vec![]);
    endings.visit_pattern(pattern);
    endings.0
}

/// Whether `stmts` bind a name.
pub fn binds_names(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|stmt| stmt_endings(stmt).iter().any(|ending| matches!(ending.effect, Effect::Name(_))))
}

/// Whether `expr` has several ways through it, or binds a name (`:=`), in its own scope.
pub fn branches(expr: &Expr) -> bool {
    struct Branches(bool);
    impl<'a> Visitor<'a> for Branches {
        fn visit_expr(&mut self, expr: &'a Expr) {
            match expr {
                Expr::Named(_) | Expr::If(_) | Expr::BoolOp(_) => self.0 = true,
                Expr::Lambda(_) => {},
                _ if !self.0 => visitor::walk_expr(self, expr),
                _ => {},
            }
        }
    }
    let mut branches = Branches(false);
    branches.visit_expr(expr);
    branches.0
}

/// Any code may run at `at`.
pub fn any_ending(at: TextSize) -> Vec<Ending<'static>> {
    vec![Ending { at, effect: Effect::Any }]
}

/// Collects the endings of what runs in a scope: not the bodies of its functions and lambdas, which run when called.
struct Endings<'a>(Vec<Ending<'a>>);

impl<'a> Endings<'a> {
    fn push(&mut self, at: TextSize, effect: Effect<'a>) {
        self.0.push(Ending { at, effect });
    }

    /// The stores of an assignment target, done at `at`.
    fn target(&mut self, target: &'a Expr, at: TextSize) {
        match target {
            Expr::Name(name) => self.push(at, Effect::Name(name.id.as_str())),
            Expr::Attribute(attribute) => {
                self.visit_expr(&attribute.value);
                self.push(at, Effect::Attribute(attribute.attr.id.as_str()));
            },
            Expr::Subscript(subscript) => {
                self.visit_expr(&subscript.value);
                self.visit_expr(&subscript.slice);
                self.push(at, Effect::Subscript);
            },
            Expr::Tuple(tuple) => tuple.elts.iter().for_each(|elt| self.target(elt, at)),
            Expr::List(list) => list.elts.iter().for_each(|elt| self.target(elt, at)),
            Expr::Starred(starred) => self.target(&starred.value, at),
            _ => {},
        }
    }

    fn for_iteration(&mut self, for_stmt: &'a StmtFor) {
        let at = for_stmt.iter.range().end();
        if for_stmt.is_async {
            self.push(at, Effect::Any);
        }
        self.target(&for_stmt.target, at);
        self.visit_body(&for_stmt.body);
    }

    /// The elements of a comprehension are read before what they run after (the conditions, the other elements): all
    /// its endings are at its start.
    fn comprehension(&mut self, range: TextRange, generators: &'a [Comprehension], elements: &[&'a Expr]) {
        let mut inner = Endings(vec![]);
        for generator in generators {
            if generator.is_async {
                inner.push(range.start(), Effect::Any);
            }
            inner.visit_expr(&generator.iter);
            generator.ifs.iter().for_each(|condition| inner.visit_expr(condition));
            // its names are its own
            let mut targets = Endings(vec![]);
            targets.target(&generator.target, range.start());
            inner.0.extend(targets.0.into_iter().filter(|ending| !matches!(ending.effect, Effect::Name(_))));
        }
        elements.iter().for_each(|element| inner.visit_expr(element));
        self.0.extend(inner.0.into_iter().map(|ending| Ending { at: range.start(), effect: ending.effect }));
    }

    fn defaults(&mut self, parameters: &'a Parameters) {
        for parameter in parameters.iter_non_variadic_params() {
            if let Some(default) = parameter.default.as_deref() {
                self.visit_expr(default);
            }
        }
    }
}

impl<'a> Visitor<'a> for Endings<'a> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(function) => {
                if !function.decorator_list.is_empty() {
                    self.push(function.range.start(), Effect::Any);
                }
                self.defaults(&function.parameters);
                self.push(function.range.start(), Effect::Name(function.name.id.as_str()));
            },
            // its body runs here
            Stmt::ClassDef(class) => {
                self.push(class.range.start(), Effect::Any);
                self.push(class.range.start(), Effect::Name(class.name.id.as_str()));
            },
            Stmt::Assign(assign) => {
                let first = self.0.len();
                self.visit_expr(&assign.value);
                // the targets are read after the value, though written before it
                if assign.targets.iter().any(|target| !target.is_name_expr()) {
                    let effects: Vec<Effect<'a>> = self.0[first..].iter().map(|ending| ending.effect).collect();
                    effects.into_iter().for_each(|effect| self.push(assign.range.start(), effect));
                }
                assign.targets.iter().for_each(|target| self.target(target, assign.range.end()));
            },
            Stmt::AnnAssign(assign) => {
                if let Some(value) = assign.value.as_deref() {
                    self.visit_expr(value);
                    self.target(&assign.target, assign.range.end());
                }
            },
            Stmt::AugAssign(assign) => {
                self.visit_expr(&assign.value);
                self.target(&assign.target, assign.range.end());
            },
            Stmt::Delete(delete) => delete.targets.iter().for_each(|target| self.target(target, delete.range.end())),
            Stmt::TypeAlias(alias) => self.target(&alias.name, alias.range.end()),
            Stmt::Import(StmtImport { names, range, .. }) | Stmt::ImportFrom(StmtImportFrom { names, range, .. }) => {
                for alias in names {
                    let name = alias.asname.as_ref().unwrap_or(&alias.name).id.as_str();
                    self.push(range.end(), Effect::Name(path_root(name)));
                }
            },
            Stmt::For(for_stmt) => {
                self.visit_expr(&for_stmt.iter);
                self.for_iteration(for_stmt);
                self.visit_body(&for_stmt.orelse);
            },
            Stmt::With(with) => {
                self.push(with.range.start(), Effect::Any);
                for target in with.items.iter().filter_map(|item| item.optional_vars.as_deref()) {
                    self.target(target, with.range.start());
                }
                self.visit_body(&with.body);
            },
            _ => visitor::walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Lambda(lambda) => {
                if let Some(parameters) = lambda.parameters.as_deref() {
                    self.defaults(parameters);
                }
            },
            Expr::Generator(generator) => self.push(generator.range.start(), Effect::Any),
            Expr::ListComp(comp) => self.comprehension(comp.range, &comp.generators, &[&comp.elt]),
            Expr::SetComp(comp) => self.comprehension(comp.range, &comp.generators, &[&comp.elt]),
            Expr::DictComp(comp) => {
                let mut elements: Vec<&Expr> = comp.key.iter().map(|key| key.as_ref()).collect();
                elements.push(&comp.value);
                self.comprehension(comp.range, &comp.generators, &elements);
            },
            Expr::Named(named) => {
                self.visit_expr(&named.value);
                self.target(&named.target, named.range.end());
            },
            Expr::Call(call) => {
                visitor::walk_expr(self, expr);
                self.push(call.range().end(), Effect::Call(call));
            },
            Expr::Await(_) | Expr::Yield(_) | Expr::YieldFrom(_) => {
                visitor::walk_expr(self, expr);
                self.push(expr.range().end(), Effect::Any);
            },
            _ => visitor::walk_expr(self, expr),
        }
    }

    fn visit_except_handler(&mut self, handler: &'a ExceptHandler) {
        let ExceptHandler::ExceptHandler(h) = handler;
        if let Some(name) = h.name.as_ref() {
            self.push(h.range.start(), Effect::Name(name.id.as_str()));
        }
        visitor::walk_except_handler(self, handler);
    }

    fn visit_pattern(&mut self, pattern: &'a Pattern) {
        let name = match pattern {
            Pattern::MatchAs(p) => p.name.as_ref(),
            Pattern::MatchStar(p) => p.name.as_ref(),
            Pattern::MatchMapping(p) => p.rest.as_ref(),
            _ => None,
        };
        if let Some(name) = name {
            self.push(pattern.range().end(), Effect::Name(name.id.as_str()));
        }
        visitor::walk_pattern(self, pattern);
    }
}
