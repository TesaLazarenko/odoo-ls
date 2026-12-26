//! Shared vocabulary for the two build phases: ARCH declares the synthetic narrowing symbols,
//! ARCH_EVAL finds them again *by position*, so every anchor must be derived identically by both.

use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{BoolOp, CmpOp, Comprehension, ExceptHandler, Expr, ExprAttribute, ExprBoolOp, ExprCall, ExprCompare, Operator, Parameters, Pattern, Stmt, StmtFor, StmtImport, StmtImportFrom, StmtWhile, UnaryOp};
use ruff_text_size::{Ranged, TextRange, TextSize};
use crate::core::symbols::SymbolTable;
use crate::core::symbols::symbol_keys::{FunctionKey, SymbolKey};
use crate::core::generics;
use ruff_python_ast::AnyRootNodeRef;
use crate::threads::SessionInfo;
use crate::utils::HashSet;

/// `TypeGuard[T]` narrows the positive branch only; `TypeIs[T]` both branches (PEP 647, PEP 742).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GuardKind {
    TypeGuard,
    TypeIs,
}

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
    /// The name is true here (`if x:`, after `if not x: return`): with `exclude` and `none`, it is not `False` either.
    pub truthy: bool,
    /// A `TypeGuard`/`TypeIs` function call: the type narrowed to is its return annotation.
    pub guard: Option<GuardKind>,
    /// The callee of a `TypeGuard`/`TypeIs` call.
    pub guard_func: Option<&'a Expr>,
}

impl<'a> IsinstanceCheck<'a> {
    /// A check of `operand` that says nothing yet: of a name, of a chain of attributes, of the name that `x := value` binds.
    fn of(operand: &'a Expr) -> Option<Self> {
        let target = match operand {
            Expr::Named(named) => named.target.as_ref(),
            _ => operand,
        };
        Some(IsinstanceCheck {
            target_name: attribute_path(target)?,
            target_range: target.range(),
            target,
            type_exprs: Vec::new(),
            exclude: false,
            none: false,
            truthy: false,
            guard: None,
            guard_func: None,
        })
    }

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

type GuardLookup<'a> = Option<&'a dyn Fn(&ExprCall) -> Option<GuardKind>>;

/// The checks that hold when `test` evaluated to `!want_negated`.
pub fn match_narrowing_checks<'a>(
    test: &'a Expr,
    want_negated: bool,
    guard: GuardLookup<'_>,
) -> Vec<IsinstanceCheck<'a>> {
    let mut checks = Vec::new();
    collect_narrowing_checks(test, want_negated, guard, &mut checks);
    // Two declarations at one position are indistinguishable to the lookup, so one name keeps
    // only its last check. Leaves `deduped` in reverse source order.
    // Several false checks of a name (`not (isinstance(x, A) or isinstance(x, B))`) exclude all their types.
    let mut deduped: Vec<IsinstanceCheck<'_>> = Vec::new();
    for check in checks.into_iter().rev() {
        match deduped.iter_mut().find(|kept| kept.target_name == check.target_name) {
            Some(kept) if kept.exclude && check.exclude => {
                kept.type_exprs.extend(check.type_exprs);
                kept.none |= check.none;
                kept.truthy |= check.truthy;
            },
            // `isinstance(x, A) and x is not None`, `is_a(x) and x`: the check of the type wins over the exclusion of `None`
            Some(kept) if kept.exclude && kept.none && !check.exclude && (!check.type_exprs.is_empty() || check.guard.is_some()) => {
                *kept = IsinstanceCheck { none: false, ..check };
            },
            Some(_) => {},
            None => deduped.push(check),
        }
    }
    deduped
}

fn collect_narrowing_checks<'a>(test: &'a Expr, want_negated: bool, guard: GuardLookup<'_>, out: &mut Vec<IsinstanceCheck<'a>>) {
    if let Expr::UnaryOp(unary) = test && unary.op == UnaryOp::Not {
        collect_narrowing_checks(&unary.operand, !want_negated, guard, out);
        return;
    }
    if let Expr::BoolOp(bool_op) = test {
        if matches!(bool_op.op, BoolOp::And) == !want_negated {
            // A true `and` or a false `or`: every operand's outcome is known.
            for value in bool_op.values.iter() {
                collect_narrowing_checks(value, want_negated, guard, out);
            }
        } else {
            intersect_operand_checks(bool_op, want_negated, guard, out);
        }
        return;
    }
    if let Some((negated, check)) = match_atomic_check(test, guard) {
        // PEP 647: `TypeGuard` only narrows when the call was true.
        if check.guard == Some(GuardKind::TypeGuard) && negated != want_negated {
            return;
        }
        let exclude = negated != want_negated;
        // `type(x) is C` is false for an object of a subclass of `C` too: `x` may still be a `C`.
        if exclude && is_exact_type_compare(test) {
            return;
        }
        out.push(IsinstanceCheck { exclude, ..check });
    } else if !want_negated
        && let Some(check) = IsinstanceCheck::of(test)
        && !check.is_attribute()
    {
        // `x`, `x := value`: true here. A false one tells no type: a number, a string, a list are false too. An attribute
        // is left out, its value may be known by its default only.
        out.push(IsinstanceCheck { exclude: true, none: true, truthy: true, ..check });
    }
}

/// A true `or` or a false `and` says only that *some* operand decided it. Any of them could
/// have, so a name is narrowed only if every operand narrows it, to the union of what they allow:
/// `isinstance(a, Dog) or isinstance(a, Cat)` gives `Dog | Cat`, `or flag` gives nothing.
fn intersect_operand_checks<'a>(bool_op: &'a ExprBoolOp, want_negated: bool, guard: GuardLookup<'_>, out: &mut Vec<IsinstanceCheck<'a>>) {
    let per_operand: Vec<Vec<IsinstanceCheck<'a>>> = bool_op.values.iter().map(|value| {
        let mut checks = Vec::new();
        collect_narrowing_checks(value, want_negated, guard, &mut checks);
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
            truthy: false,
            guard: check.guard,
            guard_func: check.guard_func,
        });
    }
}

/// `type(x) is C`: a comparison of the class itself, not of the classes it inherits.
fn is_exact_type_compare(test: &Expr) -> bool {
    matches!(test, Expr::Compare(compare) if match_none_compare(compare).is_none())
}

/// `(negated, check)`
fn match_atomic_check<'a>(expr: &'a Expr, guard: GuardLookup<'_>) -> Option<(bool, IsinstanceCheck<'a>)> {
    if let Expr::Compare(compare) = expr {
        if let Some(check) = match_none_compare(compare) {
            return Some(check);
        }
        return match_type_compare(compare);
    }
    if let Some(check) = match_isinstance_call(expr) {
        return Some((false, check));
    }
    let Expr::Call(call) = expr else { return None };
    let kind = guard?(call)?;
    let check = IsinstanceCheck::of(call.arguments.args.first()?)?;
    Some((false, IsinstanceCheck { guard: Some(kind), guard_func: Some(&call.func), ..check }))
}

/// `type(x) is C`, `type(x) == C` (and `is not`/`!=`): the checked object is the single argument of `type()`.
fn match_type_compare(compare: &ExprCompare) -> Option<(bool, IsinstanceCheck<'_>)> {
    let ([op], [left, right]) = (compare.ops.as_ref(), compare.operands.as_ref()) else { return None };
    let negated = match op {
        CmpOp::Is | CmpOp::Eq => false,
        CmpOp::IsNot | CmpOp::NotEq => true,
        _ => return None,
    };
    fn type_call_target(expr: &Expr) -> Option<&Expr> {
        let Expr::Call(call) = expr else { return None };
        let Expr::Name(func) = call.func.as_ref() else { return None };
        if func.id.as_str() != "type" || call.arguments.args.len() != 1 || !call.arguments.keywords.is_empty() {
            return None;
        }
        Some(&call.arguments.args[0])
    }
    let (target, type_expr) = if let Some(target) = type_call_target(left) {
        (target, right)
    } else {
        (type_call_target(right)?, left)
    };
    let mut check = IsinstanceCheck::of(target)?;
    collect_type_exprs(type_expr, &mut check.type_exprs);
    Some((negated, check))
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
    Some((negated, IsinstanceCheck { none: true, ..IsinstanceCheck::of(target)? }))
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
    let mut check = IsinstanceCheck::of(&call.arguments.args[0])?;
    collect_type_exprs(&call.arguments.args[1], &mut check.type_exprs);
    Some(check)
}

/// The class expressions a pattern checks its subject against (`case A():`, `case A() as y:`, the alternatives of
/// `case A() | B():`), and whether `None` is one of its alternatives. `None` when it matches something else too
/// (`case A() | "auto":`, `case A() | _:`) or no class: it says nothing of the type of the subject then. Class
/// patterns nested in the attributes of a subject (`case Point(x=A()):`) do not check the subject itself.
pub fn pattern_class_exprs(pattern: &Pattern) -> Option<(Vec<&Expr>, bool)> {
    fn collect<'a>(pattern: &'a Pattern, classes: &mut Vec<&'a Expr>, none: &mut bool) -> bool {
        match pattern {
            Pattern::MatchClass(class) => {
                classes.push(&class.cls);
                true
            }
            Pattern::MatchSingleton(singleton) if matches!(singleton.value, ruff_python_ast::Singleton::None) => {
                *none = true;
                true
            }
            Pattern::MatchAs(as_pattern) => {
                as_pattern.pattern.as_deref().is_some_and(|inner| collect(inner, classes, none))
            }
            Pattern::MatchOr(or_pattern) => {
                or_pattern.patterns.iter().all(|alternative| collect(alternative, classes, none))
            }
            _ => false,
        }
    }
    let (mut classes, mut none) = (vec![], false);
    (collect(pattern, &mut classes, &mut none) && !classes.is_empty()).then_some((classes, none))
}

/// `match x: case A():` narrows `x` to `A` (and its `case A() as y` capture to an `A`). The check of the subject.
pub fn match_pattern_check<'a>(subject: &'a Expr, pattern: &'a Pattern) -> Option<IsinstanceCheck<'a>> {
    let (type_exprs, none) = pattern_class_exprs(pattern)?;
    Some(IsinstanceCheck { type_exprs, none, ..IsinstanceCheck::of(subject)? })
}

/// Whether a `:=` in `test` binds `name`.
pub fn binds_in_test(test: &Expr, name: &str) -> bool {
    struct Finder<'a>(&'a str, bool);
    impl<'a> Visitor<'a> for Finder<'_> {
        fn visit_expr(&mut self, expr: &'a Expr) {
            match expr {
                Expr::Named(named) if named.target.as_name_expr().is_some_and(|target| target.id == self.0) => self.1 = true,
                Expr::Lambda(_) => {},
                _ if !self.1 => visitor::walk_expr(self, expr),
                _ => {},
            }
        }
    }
    let mut finder = Finder(name, false);
    finder.visit_expr(test);
    finder.1
}

/// The function a call expression names, when it is a function of the scope. One imported from another file is not
/// found while the file is built: imports are resolved later.
pub fn callable_function(session: &SessionInfo, scope: SymbolKey, func: &Expr, position: u32) -> Option<FunctionKey> {
    let name = match func {
        Expr::Name(name) => name.id.as_str(),
        _ => return None,
    };
    let inferred = SymbolTable::infer_name(session.sync_odoo, scope, name, Some(position));
    inferred.symbols.into_iter().rev().find_map(|symbol| {
        match generics::resolve_imports(session, symbol) {
            SymbolKey::Function(function) => Some(function),
            _ => None,
        }
    })
}

/// The definition AST of `function`.
fn function_definition<'a>(session: &'a SessionInfo<'_>, function: FunctionKey) -> Option<&'a ruff_python_ast::StmtFunctionDef> {
    let file = session.st().get_file(function.into())?;
    let path = session.st().file_path(file);
    let file_info = session.file_mgr().get_file_info(path)?;
    let ast = session.file_mgr()[file_info].file_info_ast.ast.as_py_ast()?;
    let node_index = session.st()[function].node_index.load();
    // A lambda or a function built on the fly has no AST node in the file.
    let _ = node_index.as_u32()?;
    match ast.get_by_index(node_index) {
        AnyRootNodeRef::Stmt(Stmt::FunctionDef(definition)) => Some(definition),
        _ => None,
    }
}

/// The return annotation of `function`, as written.
pub fn function_return_annotation(session: &SessionInfo, function: FunctionKey) -> Option<Expr> {
    function_definition(session, function).and_then(|definition| definition.returns.as_deref().cloned())
}

/// The names `function` declares with `global` (anywhere in its body, not in nested functions or classes).
pub fn function_globals(session: &SessionInfo, function: FunctionKey) -> HashSet<String> {
    struct Globals(HashSet<String>);
    impl<'a> Visitor<'a> for Globals {
        fn visit_stmt(&mut self, stmt: &'a Stmt) {
            match stmt {
                Stmt::Global(global) => self.0.extend(global.names.iter().map(|name| name.id.to_string())),
                Stmt::FunctionDef(_) | Stmt::ClassDef(_) => {}
                _ => visitor::walk_stmt(self, stmt),
            }
        }
        // a `global` is a statement
        fn visit_expr(&mut self, _: &'a Expr) {}
    }
    let mut globals = Globals(HashSet::default());
    if let Some(definition) = function_definition(session, function) {
        definition.body.iter().for_each(|stmt| globals.visit_stmt(stmt));
    }
    globals.0
}

/// Whether the return annotation is `TypeGuard[...]` or `TypeIs[...]`; the slice expression of the type.
pub fn guard_annotation_payload(annotation: &Expr) -> Option<(GuardKind, Expr)> {
    let Expr::Subscript(subscript) = annotation else { return None };
    let name = match subscript.value.as_ref() {
        Expr::Name(name) => name.id.as_str(),
        Expr::Attribute(attribute) => attribute.attr.id.as_str(),
        _ => return None,
    };
    let kind = match name {
        "TypeGuard" => GuardKind::TypeGuard,
        "TypeIs" => GuardKind::TypeIs,
        _ => return None,
    };
    Some((kind, subscript.slice.as_ref().clone()))
}

/// Whether the call of `func` never returns: every function the name may be here is annotated `NoReturn` or `Never`
/// (`if A: def fail() -> None` / `else: def fail() -> NoReturn` may return).
pub fn call_never_returns(session: &SessionInfo, scope: SymbolKey, func: &Expr, position: u32) -> bool {
    let Expr::Name(name) = func else { return false };
    let symbols = SymbolTable::infer_name(session.sync_odoo, scope, name.id.as_str(), Some(position)).symbols;
    !symbols.is_empty()
        && symbols.into_iter().all(|symbol| {
            matches!(generics::resolve_imports(session, symbol), SymbolKey::Function(function) if returns_no_return(session, function))
        })
}

/// Whether the return annotation names `NoReturn` or `Never`; not of an `async def`, whose call gives a coroutine.
fn returns_no_return(session: &SessionInfo, function: FunctionKey) -> bool {
    let Some(definition) = function_definition(session, function).filter(|definition| !definition.is_async) else { return false };
    let Some(annotation) = definition.returns.as_deref() else { return false };
    match annotation {
        Expr::Name(name) => matches!(name.id.as_str(), "NoReturn" | "Never"),
        Expr::Attribute(attribute) => matches!(attribute.attr.id.as_str(), "NoReturn" | "Never"),
        Expr::StringLiteral(string) => matches!(string.value.to_str(), "NoReturn" | "Never"),
        _ => false,
    }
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
