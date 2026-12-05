//! `textDocument/inlayHint`: the type of a variable after the name it is assigned to, when the
//! value does not show it (`partners = self.env['res.partner']` shows `: res.partner`,
//! `for line in order.order_line:` shows `: sale.order.line`).

use lsp_types::{InlayHint, InlayHintKind, InlayHintLabel, InlayHintParams};
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{Expr, ExprName, Stmt};
use ruff_text_size::{Ranged, TextSize};

use crate::core::evaluation::EvaluationSymbolPtr;
use crate::core::symbols::symbol_keys::SymbolKey;
use crate::core::symbols::SymbolTable;
use crate::features::ast_utils::AstUtils;
use crate::features::lsp_requests::opened_file;
use crate::threads::SessionInfo;

pub struct InlayHintFeature;

/// The names assigned from a value that does not show its type, in a range.
struct Targets {
    start: TextSize,
    end: TextSize,
    found: Vec<ExprName>,
}

impl Targets {
    /// A value whose type is written in it: a literal, a constructor call, a comprehension.
    fn shows_type(value: &Expr) -> bool {
        match value {
            Expr::StringLiteral(_) | Expr::BytesLiteral(_) | Expr::NumberLiteral(_) | Expr::BooleanLiteral(_) | Expr::NoneLiteral(_)
            | Expr::FString(_) | Expr::List(_) | Expr::Dict(_) | Expr::Set(_) | Expr::Tuple(_) | Expr::ListComp(_)
            | Expr::DictComp(_) | Expr::SetComp(_) | Expr::Lambda(_) => true,
            // `Item()`, `Item.create(...)`: a class name (capitalized) called
            Expr::Call(call) => matches!(&*call.func, Expr::Name(name) if name.id.chars().next().is_some_and(char::is_uppercase)),
            _ => false,
        }
    }

    fn push(&mut self, target: &Expr) {
        if let Expr::Name(name) = target
            && name.start() >= self.start && name.end() <= self.end {
                self.found.push(name.clone());
            }
    }
}

impl<'a> Visitor<'a> for Targets {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::Assign(assign) if assign.targets.len() == 1 && !Self::shows_type(&assign.value) => self.push(&assign.targets[0]),
            Stmt::For(for_stmt) => self.push(&for_stmt.target),
            _ => {},
        }
        visitor::walk_stmt(self, stmt);
    }
}

impl InlayHintFeature {
    pub fn get(session: &mut SessionInfo, params: InlayHintParams) -> Option<Vec<InlayHint>> {
        let file = opened_file(session, &params.text_document.uri)?;
        let file_symbol = file.symbol?;
        let ast = session.file_mgr()[file.info].file_info_ast.ast.as_py_ast().cloned()?;
        let offset = |position: lsp_types::Position| TextSize::new(session.file_mgr()[file.info].position_to_offset(position.line, position.character, session.sync_odoo.encoding) as u32);
        let mut targets = Targets { start: offset(params.range.start), end: offset(params.range.end), found: vec![] };
        for stmt in ast.get_stmts() {
            targets.visit_stmt(stmt);
        }
        let mut hints = vec![];
        for name in targets.found {
            let scope = session.st().get_scope_symbol(file_symbol, name.start().to_u32(), false);
            AstUtils::build_scope(session, scope);
            let Some(variable) = session.st().get_positioned_symbol(scope, &name.id, &name.range) else { continue };
            let Some(label) = Self::type_label(session, variable) else { continue };
            hints.push(InlayHint {
                position: session.file_mgr()[file.info].offset_to_position(name.end().to_u32(), session.sync_odoo.encoding),
                label: InlayHintLabel::String(format!(": {label}")),
                kind: Some(InlayHintKind::TYPE),
                text_edits: None,
                tooltip: None,
                padding_left: Some(false),
                padding_right: Some(false),
                data: None,
            });
        }
        Some(hints)
    }

    /// The model (or the class) of the instances the variable holds, when it is one or two,
    /// with `None` when it may also be that.
    fn type_label(session: &mut SessionInfo, variable: SymbolKey) -> Option<String> {
        let evaluations = session.st().evaluations(variable)?.clone();
        let mut labels: Vec<String> = vec![];
        let mut optional = false;
        for evaluation in evaluations.iter() {
            let ptr = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            for target in SymbolTable::follow_ref(&ptr, session, None, false, false, None, None) {
                if matches!(target, EvaluationSymbolPtr::NONE) {
                    optional = true;
                    continue;
                }
                let (EvaluationSymbolPtr::WEAK(weak) | EvaluationSymbolPtr::SELF(weak)) = &target else { return None };
                if weak.instance != Some(true) {
                    return None;
                }
                let label = match weak.weak.upgrade(session.st()) {
                    Some(SymbolKey::Class(class)) => crate::core::generics::display_with_type_args(session, session.st()[class].shown_name(true), &weak.context),
                    _ => return None,
                };
                if !labels.contains(&label) {
                    labels.push(label);
                }
            }
        }
        if labels.is_empty() || labels.len() > 2 {
            return None;
        }
        if optional {
            labels.push("None".to_string());
        }
        Some(labels.join(" | "))
    }
}
