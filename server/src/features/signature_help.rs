//! `textDocument/signatureHelp`: the parameters of the function called around the cursor, the
//! one the argument under the cursor goes to highlighted.

use lsp_types::{
    Documentation, ParameterInformation, ParameterLabel, SignatureHelp, SignatureHelpParams, SignatureInformation,
};
use ruff_python_ast::token::TokenKind;
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{Expr, ExprCall};
use ruff_text_size::{Ranged, TextSize};

use crate::constants::SymType;
use crate::core::evaluation::Evaluation;
use crate::core::generics::{self, Bindings};
use crate::core::symbols::function_symbol::ArgumentType;
use crate::core::symbols::symbol_keys::{FunctionKey, SymbolKey};
use crate::core::symbols::SymbolTable;
use crate::features::ast_utils::AstUtils;
use crate::features::features_utils::argument_presentation;
use crate::features::lsp_requests::opened_file;
use crate::threads::SessionInfo;

pub struct SignatureHelpFeature;

/// The innermost call whose parentheses contain the offset (an unclosed one, which the parser
/// recovers, up to its end).
struct InnermostCall<'t> {
    offset: TextSize,
    text: &'t str,
    found: Option<ExprCall>,
}

impl<'a> Visitor<'a> for InnermostCall<'_> {
    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::Call(call) = expr {
            let arguments = call.arguments.range();
            let closed = self.text.get(..arguments.end().to_usize()).is_some_and(|before| before.ends_with(')'));
            if arguments.start() < self.offset && (self.offset < arguments.end() || (self.offset == arguments.end() && !closed)) {
                self.found = Some(call.clone());
            }
        }
        visitor::walk_expr(self, expr);
    }
}

/// The longest default value shown whole.
const MAX_DEFAULT_CHARS: usize = 80;

/// Python source on one line, without comments: the space between two of its tokens that has a line break is one space,
/// none next to a bracket or before a dot. A string of several lines keeps them.
fn on_one_line(source: &str) -> String {
    let source = source.trim();
    if !source.contains(['\n', '\r']) {
        return source.to_string();
    }
    // in parentheses a line break ends no statement
    let source = format!("({source}\n)");
    let parsed = ruff_python_parser::parse_unchecked_source(&source, ruff_python_ast::PySourceType::Python);
    let mut line = String::new();
    let mut previous_end = 1;
    for token in parsed.tokens() {
        let (start, end) = (token.start().to_usize(), token.end().to_usize());
        if start < previous_end || start == end || end == source.len()
            || matches!(token.kind(), TokenKind::Comment | TokenKind::NonLogicalNewline | TokenKind::Newline) {
            continue;
        }
        let (space, text) = (&source[previous_end..start], &source[start..end]);
        if !space.contains(['\n', '\r']) {
            line += space;
        } else if !line.is_empty() && !line.ends_with(['(', '[', '{']) && !text.starts_with([')', ']', '}', '.']) {
            line.push(' ');
        }
        line += text;
        previous_end = end;
    }
    line
}

/// The source of a default value as the label shows it: on one line, a string of several lines or a long value cut.
fn default_presentation(source: &str) -> String {
    let line = on_one_line(source);
    let shown = line.lines().next().unwrap_or_default();
    match shown.char_indices().nth(MAX_DEFAULT_CHARS) {
        Some((cut, _)) => format!("{}…", shown[..cut].trim_end()),
        None if shown.len() < line.len() => format!("{shown}…"),
        None => line,
    }
}

impl SignatureHelpFeature {
    pub fn get(session: &mut SessionInfo, params: SignatureHelpParams) -> Option<SignatureHelp> {
        let position = params.text_document_position_params.position;
        let path = crate::core::file_mgr::FileMgr::uri2pathname(params.text_document_position_params.text_document.uri.as_str());
        if let Some(help) = crate::features::js_nav::signature_help(session, &path, position, params.context.clone()) {
            return help;
        }
        let file = opened_file(session, &params.text_document_position_params.text_document.uri)?;
        let file_symbol = file.symbol?;
        let ast = session.file_mgr()[file.info].file_info_ast.ast.as_py_ast().cloned()?;
        let offset = TextSize::new(session.file_mgr()[file.info].position_to_offset(position.line, position.character, session.sync_odoo.encoding) as u32);
        let text = session.file_mgr()[file.info].text_document()?.contents().to_string();
        let mut finder = InnermostCall { offset, text: &text, found: None };
        for stmt in ast.get_stmts() {
            finder.visit_stmt(stmt);
        }
        let call = finder.found?;
        let scope = session.st().get_scope_symbol(file_symbol, offset.to_u32(), false);
        AstUtils::build_scope(session, scope);
        let (evals, _) = Evaluation::eval_from_ast(session, &call.func, scope, &call.func.end(), false, &mut vec![]);
        let mut signatures = vec![];
        let mut seen = vec![];
        for eval in evals.iter() {
            let ptr = eval.symbol.get_symbol(session, None, &mut vec![], None);
            for target in SymbolTable::follow_ref(&ptr, session, None, true, false, None, None) {
                let Some(symbol) = target.upgrade_weak(session.st()) else { continue };
                let bound = target.has_weak() && target.get_weak().instance == Some(true)
                    || target.has_weak() && matches!(target.get_weak().context.get(crate::core::evaluation_context::ContextKey::IsAttrOfInstance), Some(crate::core::evaluation_context::ContextValue::BOOLEAN(true)));
                let is_constructor = matches!(symbol, SymbolKey::Class(_));
                let (function, skip_first, bindings) = match symbol {
                    SymbolKey::Function(f) => {
                        let in_class = session.st().get_in_parents(f.into(), &[SymType::CLASS], true).is_some();
                        let func = &session.st()[f];
                        let bindings = target.has_weak().then(|| generics::bindings(&target.get_weak().context).cloned()).flatten();
                        (f, in_class && !func.is_static && (bound || func.is_class_method), bindings)
                    },
                    // a class called: its constructor
                    SymbolKey::Class(_) => match SymbolTable::get_member_symbol(session, symbol, "__init__", None, true, false, true, false, false).0.first() {
                        Some(&SymbolKey::Function(init)) => {
                            let bindings = generics::bindings_for(session, symbol, generics::type_args(&target), symbol);
                            (init, true, (!bindings.is_empty()).then_some(bindings))
                        },
                        _ => continue,
                    },
                    _ => continue,
                };
                if seen.contains(&function) {
                    continue;
                }
                seen.push(function);
                signatures.push(Self::signature(session, function, skip_first, is_constructor, bindings.as_ref()));
            }
        }
        if signatures.is_empty() {
            return None;
        }
        let active_parameter = Self::active_parameter(&signatures, &call, offset);
        Some(SignatureHelp { signatures, active_signature: Some(0), active_parameter })
    }

    /// `name(a: int, b=1, *args, c, **kwargs) -> int`, each parameter with its offsets in the
    /// label; the parameters as hover shows them, the result as written, none for a constructor.
    fn signature(session: &mut SessionInfo, function: FunctionKey, skip_first: bool, constructor: bool, bindings: Option<&Bindings>) -> SignatureInformation {
        let func = &session.st()[function];
        let (func_name, args, returns_range, doc_string) = (func.name.to_string(), func.args.clone(), func.returns_range, func.doc_string.clone());
        let has_vararg = args.iter().any(|a| a.arg_type == ArgumentType::VARARG);
        let file_text = session.st().get_file(function.into())
            .and_then(|file| session.file_mgr().get_file_info(session.st().file_path(file)))
            .and_then(|info| session.file_mgr()[info].text_document().map(|td| td.contents().to_string()));
        let mut label = format!("{func_name}(");
        let mut parameters = vec![];
        let mut keyword_only_marked = false;
        for (index, arg) in args.iter().enumerate() {
            if index == 0 && skip_first {
                continue;
            }
            if arg.symbol.upgrade(session.st()).is_none() {
                continue;
            }
            let mut text = argument_presentation(session, function, index, arg, bindings);
            if arg.default_value.is_some() {
                let default = arg.default_range
                    .and_then(|range| file_text.as_ref()?.get(range.start().to_usize()..range.end().to_usize()))
                    .map(default_presentation)
                    .filter(|text| !text.is_empty());
                match default {
                    Some(default) => text += &format!("={default}"),
                    None => text += "=…",
                }
            }
            if !parameters.is_empty() {
                label += ", ";
            }
            if arg.arg_type == ArgumentType::KWORD_ONLY && !keyword_only_marked && !has_vararg {
                label += "*, ";
                keyword_only_marked = true;
            }
            let start = label.encode_utf16().count() as u32;
            label += &text;
            let end = label.encode_utf16().count() as u32;
            parameters.push(ParameterInformation { label: ParameterLabel::LabelOffsets([start, end]), documentation: None });
        }
        label += ")";
        if !constructor
            && let (Some(returns), Some(file_text)) = (returns_range, &file_text)
            && let Some(returns_text) = file_text.get(returns.start().to_usize()..returns.end().to_usize()) {
                label += &format!(" -> {}", on_one_line(returns_text));
            }
        SignatureInformation {
            label,
            documentation: doc_string.map(Documentation::String),
            parameters: Some(parameters),
            active_parameter: None,
        }
    }

    /// The parameter the argument under the cursor goes to: by its keyword, else by position.
    fn active_parameter(signatures: &[SignatureInformation], call: &ExprCall, offset: TextSize) -> Option<u32> {
        let signature = signatures.first()?;
        let labels: Vec<String> = signature.parameters.iter().flatten().map(|p| match p.label {
            ParameterLabel::LabelOffsets([s, e]) => String::from_utf16_lossy(&signature.label.encode_utf16().collect::<Vec<_>>()[s as usize..e as usize]),
            ParameterLabel::Simple(ref s) => s.clone(),
        }).collect();
        let name_of = |label: &str| label.trim_start_matches('*').split([':', '=']).next().unwrap_or("").trim().to_string();
        if let Some(keyword) = call.arguments.keywords.iter().find(|k| k.range().contains_inclusive(offset))
            && let Some(arg) = &keyword.arg {
                return labels.iter().position(|label| name_of(label) == arg.id.as_str()).map(|i| i as u32);
            }
        // the positional arguments before the cursor
        let position = call.arguments.args.iter().filter(|arg| arg.end() < offset).count();
        // past the positional parameters, `*args` takes the rest
        let positional = labels.iter().take_while(|label| !label.starts_with('*')).count();
        if position < positional {
            Some(position as u32)
        } else {
            labels.iter().position(|label| label.starts_with('*') && !label.starts_with("**")).map(|i| i as u32).or(Some(position as u32))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_DEFAULT_CHARS, default_presentation, on_one_line};

    #[test]
    fn a_default_of_several_lines_is_on_one() {
        for (source, shown) in [
            ("{'a':  1}", "{'a':  1}"),
            ("{\n    'a':  1,  # one (\n    'b': [\n        2,\n    ],\n}", "{'a':  1, 'b': [2,],}"),
            ("{\r\n    'a': 1,\r\n    'b': 2\r\n}", "{'a': 1, 'b': 2}"),
            ("cond_a\n          and b\n      or c", "cond_a and b or c"),
            ("a if b\n        else\n    c", "a if b else c"),
            ("1 + \\\n    2", "1 + 2"),
            ("Foo()\n    .bar(\n        1)", "Foo().bar(1)"),
            ("lambda self: (\n    self.x\n)", "lambda self: (self.x)"),
            ("f'{a}'\n    'é😀'", "f'{a}' 'é😀'"),
            ("'''one\n   two'''", "'''one…"),
            ("[\n    '''one\n   two''',\n]", "['''one…"),
        ] {
            assert_eq!(default_presentation(source), shown, "{source:?}");
        }
    }

    #[test]
    fn a_long_default_is_cut() {
        let longest = "é".repeat(MAX_DEFAULT_CHARS);
        assert_eq!(default_presentation(&longest), longest);
        assert_eq!(default_presentation(&format!("{longest}é")), format!("{longest}…"));
    }

    #[test]
    fn an_annotation_of_several_lines_is_on_one() {
        assert_eq!(on_one_line("dict[\n    str,\n    int,\n]"), "dict[str, int,]");
    }
}
