//! Shared vocabulary for the two build phases: ARCH declares the synthetic narrowing symbols,
//! ARCH_EVAL finds them again *by position*, so every anchor must be derived identically by both.

use ruff_python_ast::{BoolOp, Expr, ExprBoolOp, Operator, Stmt, UnaryOp};
use ruff_text_size::{Ranged, TextRange, TextSize};

/// An `isinstance` check on a plain name, or on a chain of attributes of a name (`self.x`, named `self.x`).
pub struct IsinstanceCheck<'a> {
    pub target_name: std::borrow::Cow<'a, str>,
    pub target_range: TextRange,
    /// The checked expression (`self.x`): an attribute is narrowed from its values where it is checked.
    pub target: &'a Expr,
    pub type_exprs: Vec<&'a Expr>,
    /// The check is known to be false here (`else` of `isinstance(x, B)`, after `if isinstance(x, B): return`): the
    /// name is none of `type_exprs`, which are removed from its known types.
    pub exclude: bool,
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
            Some(kept) if kept.exclude && check.exclude => kept.type_exprs.extend(check.type_exprs),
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
        });
    }
}

/// `(negated, check)`
fn match_isinstance_check(test: &Expr) -> Option<(bool, IsinstanceCheck<'_>)> {
    if let Expr::UnaryOp(unary) = test {
        if !matches!(unary.op, UnaryOp::Not) {
            return None;
        }
        return Some((true, match_isinstance_call(&unary.operand)?));
    }
    Some((false, match_isinstance_call(test)?))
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
